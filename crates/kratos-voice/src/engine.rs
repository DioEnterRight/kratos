//! The real-time voice engine.
//!
//! One `kratos-voice` thread owns the microphone ([`CaptureHandle`]) and the
//! speaker ([`StreamingPlayer`]) and runs a small state machine fed by a single
//! message channel:
//!
//! * **Gemini Live route** — microphone audio is downsampled (anti-aliased) to
//!   16 kHz PCM16 and streamed to a Live session running on its own
//!   `kratos-live` thread: a current-thread tokio runtime whose websocket is
//!   split into a sink and a stream inside one `tokio::select!`. Model audio
//!   comes back, gets the J.A.R.V.I.S. treatment and plays while transcripts
//!   become live captions; function calls execute through
//!   [`VoiceHost::tool_call`] on a blocking worker while audio keeps flowing.
//!   A half-duplex echo guard sends silence while KRATOS talks unless the user
//!   clearly barges in.
//! * **Local STT route** — an energy VAD segments utterances, a Whisper-
//!   compatible endpoint transcribes them, [`VoiceHost::handle_utterance`]
//!   answers and the reply is spoken.
//! * **Speech** — text is split into sentence chunks and synthesized by the
//!   first healthy backend (Gemini TTS, OpenAI-compatible TTS, then the host's
//!   local synthesizer) on a `kratos-voice-tts` thread. Every chunk carries a
//!   generation number, so an interruption silences KRATOS mid-word.
//! * **Typed turns** — [`VoiceCommand::SendText`] puts a typed directive into
//!   the open Live session as a complete client turn; the model answers aloud
//!   (and runs tools) exactly as for speech. Without an open session the
//!   host answers it instead.
//! * **Spectra** — the microphone (as captured) and speech (as the output
//!   device plays it, read from a lock-free tap) are analysed into
//!   [`SPECTRUM_BINS`] bands at ~60 Hz and published through
//!   `bus.levels.set_input_spectrum/set_output_spectrum`, decaying to zero
//!   when idle. The FFT runs here, never on an audio callback.
//!
//! The engine never blocks forever and never panics when no microphone or
//! speaker exists: missing hardware becomes a feed entry and a status error.

use crate::audio::{self, CaptureHandle, StreamingPlayer};
use crate::dsp::{self, Downsampler, JarvisFx, VadEvent, VoiceActivityDetector, VoicePreset, REPLY_RATE, STREAM_RATE};
use crate::link::{self, LiveSink};
use crate::models::{self, ModelHealth};
use crate::omni;
use crate::realtime::{self, LiveConfig, LiveEvent, TranscriptSource, VoiceRoute};
use crate::speaker::Verdict;
use crate::spectrum::{SpectrumAnalyzer, FFT_SIZE};
use crate::speech;
use crate::uplink_lock::{UplinkLock, VoiceLockConfig};
use kratos_core::presence::{Issue, IssueSource};
use kratos_core::task::{ActiveTask, TaskStatus};
use kratos_core::{
    AssistantMode, EventBus, FeedKind, KratosConfig, KratosEvent, SafetyGate, SafetyMode, Secrets, Speaker, ToastLevel, SPECTRUM_BINS,
};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[path = "engine_wake.rs"]
mod wake_glue;
pub use wake_glue::WakeConfig;

/// 20 ms of 16 kHz audio: the unit of VAD, echo gating and streaming.
const FRAME: usize = (STREAM_RATE / 50) as usize;
/// Frames per `realtimeInput` message (20 ms: sent the moment it is captured).
const LIVE_SEND_FRAMES: usize = 1;
/// Push-to-talk gives up when nobody speaks for this long.
const NO_SPEECH_TIMEOUT: Duration = Duration::from_secs(12);
/// A finished push-to-talk session stays connected this long: the next
/// Alt+Space answers instantly and does not use up another of the day's
/// sessions. No microphone audio is sent meanwhile.
const WARM_SESSION: Duration = Duration::from_secs(10 * 60);
/// The service allows one session at a time: a new one waits this long after
/// the old one was closed.
const SESSION_GAP: Duration = Duration::from_millis(400);
/// Gemini Live closes a connection after about ten minutes; an idle session
/// is replaced a little before that.
const LIVE_RECYCLE_AGE: Duration = Duration::from_secs(9 * 60);
/// The output stream closes after this much silence (it costs a wakeup every
/// few milliseconds while open).
const PLAYER_IDLE_CLOSE: Duration = Duration::from_secs(20);
const PLAYER_RETRY: Duration = Duration::from_secs(10);
const PLAYER_STALL: Duration = Duration::from_millis(2_500);
const MIC_SILENT_DEVICE: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the engine waits for a reply after the microphone closed.
const REPLY_WAIT: Duration = Duration::from_secs(30);
/// Microphone audio buffered while a Live session is still being set up.
const KEEPALIVE_EVERY: Duration = Duration::from_secs(15);
/// A task with nothing happening this long is nudged, this many times at most.
const WATCHDOG_IDLE: Duration = Duration::from_secs(20);
const MAX_WATCHDOG_NUDGES: u8 = 3;
/// Recaps sent for one task since its last step that worked.
const MAX_RECAPS: u8 = 5;
/// How long the service keeps a session resumable.
const HANDLE_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const WATCHDOG_NOTE: &str = "(KRATOS system note: the task below is not finished and nothing is happening. Carry on now with the next \
tool call. If it is finished, say what was done in one sentence; if you need something from the user, ask.)";
const GAVE_UP: &str = "I could not finish that. Say carry on and I will try again.";
/// A close this soon after setup counts against the model, twice and it goes last.
const MODEL_STRIKE_WINDOW: Duration = Duration::from_secs(120);
const PREBUFFER_BYTES: usize = STREAM_RATE as usize * 2 * 4;
const TTS_COOLDOWN: Duration = Duration::from_secs(90);
/// A cloud voice that keeps failing is left alone for longer each time, up to this.
const TTS_COOLDOWN_MAX: Duration = Duration::from_secs(15 * 60);
const TTS_STUCK: Duration = Duration::from_secs(45);
/// A streamed stop word that may still become a command ("stop" … "the music")
/// is acted on after this long without new words.
const STOP_SETTLE: Duration = Duration::from_millis(350);
/// After the talk key is released the recognizer gets this long to finish the sentence.
const SYSTEM_DRAIN: Duration = Duration::from_millis(1_500);
/// Hands-free: how long a spoken request may stay unanswered.
const SPOKEN_REPLY_WAIT: Duration = Duration::from_secs(15);
/// Hands-free: an utterance with no transcript after this long was noise.
const UNHEARD_WAIT: Duration = Duration::from_secs(4);
/// Pauses between attempts to get a lost microphone back.
const MIC_RETRY: [Duration; 4] = [Duration::from_millis(500), Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(5)];
/// Audio flowing this long means the microphone is healthy again.
const MIC_HEALTHY: Duration = Duration::from_secs(5);
/// How long a new engine lets the old one finish its turn.
const HANDOVER_MAX: Duration = Duration::from_secs(20);
/// The word a waiting Whisper server is announced with.
const WHISPER_WAITING: &str = "Waiting for your Whisper server";
const ERROR_REPEAT_WINDOW: Duration = Duration::from_secs(10);
const MAX_RECONNECTS: u32 = 4;
/// Spectrum publishing period (~60 Hz).
const SPECTRUM_PERIOD: Duration = Duration::from_millis(15);
/// Loop period while the microphone is open (two per spectrum frame).
const CAPTURE_TICK: Duration = Duration::from_millis(8);
/// Loop period while speech plays or a spectrum is still settling.
const ANIMATION_TICK: Duration = Duration::from_millis(16);
/// A microphone spectrum with no new samples for this long releases to zero.
const SPECTRUM_STALE: Duration = Duration::from_millis(120);
const DIDNT_CATCH: &str = "Didn't catch that.";
const LINK_OFFLINE: &str = "Voice link down.";
const LINK_REFUSED: &str = "The voice service refused the connection. Check the Gemini key and quota in Settings.";
/// A session that stayed up this long was healthy: its drop is not a failure streak.
const HEALTHY_SESSION: Duration = Duration::from_secs(60);
/// The first words of the error when every candidate model was turned down.
const ALL_REFUSED: &str = "no live model accepted the session";

/// Whether trying again cannot help: the key or the account. A used-up limit
/// belongs to one model only ([`models::limit_used_up`]).
fn link_error_is_fatal(error: &str, failures: u32) -> bool {
    let e = error.to_ascii_lowercase();
    let account =
        ["api key", "api_key", "permission denied", "permission_denied", "unauthenticated", "401 unauthorized", "403 forbidden", "billing"];
    account.iter().any(|needle| e.contains(needle)) || (failures >= 2 && e.starts_with(ALL_REFUSED))
}

/// The models a session is opened with, the ones that keep failing last.
fn model_order(preferred: Option<&str>, configured: &str, demoted: &[String]) -> Vec<String> {
    let mut models = realtime::live_model_candidates(preferred, configured);
    models.sort_by_key(|m| demoted.contains(m));
    models
}
const OPENAI_TRANSCRIPTIONS_URL: &str = "https://api.openai.com/v1/audio/transcriptions";

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// What the voice engine needs from the application.
pub trait VoiceHost: Send + Sync + 'static {
    /// Run one agent turn for a transcribed utterance and return the reply
    /// text. The host emits the user/KRATOS captions for these turns.
    fn handle_utterance(&self, text: &str) -> String;
    /// Execute a Gemini Live function call and return its JSON result.
    fn tool_call(&self, name: &str, args: &Value) -> Value;
    /// A JPEG of the screen that belongs to the call that just ended. It travels
    /// inside the call's result, so the model answers with both in hand.
    fn take_picture(&self) -> Option<Vec<u8>> {
        None
    }
    /// What KRATOS watches the screen for between the turns. `None`: nothing.
    fn watching(&self) -> Option<String> {
        None
    }
    /// Start (`Some`: what for) or end the watch. False: it is not on.
    fn watch(&self, _what: Option<&str>) -> bool {
        false
    }
    /// Wait until the watched window shows something the model has not seen:
    /// the turn to wake it with and a JPEG. `None` once `over` says so.
    fn next_change(&self, _over: &dyn Fn() -> bool) -> Option<(String, Vec<u8>)> {
        None
    }
    /// The last change could not be shown to the model.
    fn missed_change(&self) {}
    /// Gemini `functionDeclarations` offered to the Live model.
    fn tool_declarations(&self) -> Vec<Value>;
    fn system_prompt(&self) -> String;
    /// Native speech synthesis (SAPI on Windows): mono samples and their rate.
    fn synthesize_local(&self, text: &str) -> Result<(Vec<f32>, u32), String>;
    /// Voice-matrix preset for the J.A.R.V.I.S. treatment; may change at runtime.
    fn dsp_preset(&self) -> String {
        "executive".into()
    }
    /// Called after every completed Gemini Live exchange with the final
    /// transcripts, so the host can log the turn (the Live route answers
    /// without going through `handle_utterance`).
    fn on_live_turn(&self, _user: &str, _reply: &str) {}

    /// A live tool call is about to run for the request `_asked` (the task it belongs to).
    fn tool_turn(&self, _asked: &str) {}
    /// The task the Live route is working on changed (`None`: finished or
    /// stopped). The host keeps it so a restart can tell the user about it.
    fn task_changed(&self, _task: Option<&ActiveTask>) {}
    /// The unfinished task the user can ask to carry on.
    fn stored_task(&self) -> Option<ActiveTask> {
        None
    }
    /// The user said to forget the unfinished task.
    fn drop_task(&self) {}
    /// Answer a typed directive that was sent to the voice link when no Live
    /// session could take it (the session closed first, or never opened).
    /// The reply is spoken. Hosts should treat the text as typed input.
    fn handle_typed(&self, text: &str) -> String {
        self.handle_utterance(text)
    }
    /// Start the platform speech recognizer for the [`VoiceRoute::SystemStt`]
    /// route. It must return quickly (do the work on its own thread) and report
    /// partial hypotheses, final utterances and failures through `events`.
    /// Dropping the returned guard stops recognition. Hosts without one keep
    /// this default.
    fn start_system_stt(&self, language: &str, events: SystemSttSink) -> Result<SystemSttGuard, String> {
        let _ = (language, events);
        Err("this platform has no built-in speech recognizer".into())
    }
    /// The user said a stop word (`heard`). The voice engine has already
    /// silenced speech and dropped the Live session; the host cancels the
    /// agent turn in flight (`hard` = latch the hard stop instead). Must
    /// return quickly and never consult a model.
    fn stop_now(&self, heard: &str, hard: bool) {
        let _ = (heard, hard);
    }
    /// Asked before a Gemini Live function call runs, with the user's words
    /// for the current turn. `Some(result)` answers the call without running
    /// it (feedback turns, refusals).
    fn tool_policy(&self, user_turn: &str, name: &str, args: &Value) -> Option<Value> {
        let _ = (user_turn, name, args);
        None
    }
    /// Local fast path for the Live route: when `text` (the finished
    /// transcript) is a direct command the host runs without a model, return
    /// what it covers. The engine then runs it through `handle_utterance` at
    /// once and answers the model's own call for it from that result.
    fn fast_path_claim(&self, text: &str) -> Option<FastClaim> {
        let _ = text;
        None
    }
    /// Speculative start: `partial` is what the user has said so far (still
    /// speaking). The host may pre-warm what that command would need (resolve
    /// a launch target, open the brain connection) but must never act on it;
    /// the command runs only from the final transcript. Must return at once.
    fn speculate(&self, partial: &str) {
        let _ = partial;
    }
}

/// What a local fast-path run covers: the capability and its arguments (as
/// lower-case text) so the Live model's duplicate call is answered, not rerun.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastClaim {
    pub id: String,
    pub target: String,
}

/// Capabilities that open things; one claim covers the family.
const WEB_FAMILY: &[&str] = &["open_app", "browser_control", "youtube_video", "web_search"];

/// The capability a Live function call runs and its target text.
fn call_capability(name: &str, args: &Value) -> (String, String) {
    match name {
        "capability" => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let inner = args.get("args").cloned().unwrap_or_else(|| args.clone());
            let target = ["app", "url", "query", "name", "page"].iter().find_map(|k| inner.get(*k).and_then(Value::as_str)).unwrap_or("");
            (id, target.to_lowercase())
        }
        "desktop_action" => {
            // flat fields, or one object in `action`
            let action = args.get("action").filter(|a| a.is_object()).unwrap_or(args);
            let id = if action.get("type").and_then(Value::as_str) == Some("open_app") { "open_app" } else { "desktop_control" };
            (id.to_string(), action.get("app").and_then(Value::as_str).unwrap_or("").to_lowercase())
        }
        other => (other.to_string(), String::new()),
    }
}

/// Whether a local fast-path run already covers this Live function call.
pub fn claim_covers(claim: &FastClaim, name: &str, args: &Value) -> bool {
    let (id, target) = call_capability(name, args);
    let family = WEB_FAMILY.contains(&id.as_str()) && WEB_FAMILY.contains(&claim.id.as_str());
    if id != claim.id && !family {
        return false;
    }
    let tokens: Vec<&str> = target
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 3 && !matches!(*t, "https" | "http" | "www" | "com" | "open" | "the"))
        .collect();
    tokens.is_empty() || tokens.iter().any(|t| claim.target.contains(t))
}

/// Reply to a Live function call the user cancelled.
fn cancelled_payload() -> Value {
    json!({ "ok": false, "cancelled": true, "summary": "The user said stop. Nothing was run. Do not retry; wait for a new request." })
}

/// Reply to a call an earlier session received but never got an answer for.
fn interrupted_payload() -> Value {
    json!({ "ok": false, "summary": "The voice link dropped while this step ran. Check whether it happened before doing it again." })
}

/// State the voice thread shares with its Live sessions.
#[derive(Default)]
struct LinkShared {
    /// Function call ids seen, with their response once sent: a call id runs
    /// at most once, a repeated id gets the same answer back.
    ledger: HashMap<String, Option<Value>>,
    order: VecDeque<String>,
    /// The local fast path running or done for the current turn.
    fast: Option<(FastClaim, Instant, Option<String>)>,
    /// Side effects that worked for the task in progress: call, what it did.
    done: Vec<(String, String)>,
    /// A session was recapped: an effect already done is not repeated.
    guard_repeats: bool,
    /// Calls the model made in the current turn: the fast path does not run them again.
    turn_calls: Vec<(String, Value)>,
    /// A stop word that may still turn into a command: nothing starts meanwhile.
    stop_open: Option<Instant>,
}

/// How long a fast-path claim answers the model's duplicate call.
const FAST_CLAIM_TTL: Duration = Duration::from_secs(15);
/// Function call ids remembered for idempotency.
const LEDGER_SIZE: usize = 512;

impl LinkShared {
    /// Record a new call id; false when it was seen before.
    fn admit(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return true;
        }
        if self.ledger.contains_key(id) {
            return false;
        }
        self.ledger.insert(id.to_string(), None);
        self.order.push_back(id.to_string());
        while self.order.len() > LEDGER_SIZE {
            if let Some(old) = self.order.pop_front() {
                self.ledger.remove(&old);
            }
        }
        true
    }

    fn answered(&mut self, id: &str, response: &Value) {
        if let Some(slot) = self.ledger.get_mut(id) {
            *slot = Some(response.clone());
        }
    }

    fn record_effect(&mut self, key: String, what: String) {
        self.done.push((key, what));
        if self.done.len() > kratos_core::task::MAX_TASK_STEPS {
            self.done.remove(0);
        }
    }

    /// The answer for a recapped session that asks for an effect again. Each
    /// effect is refused once: a task may well need the same call later on.
    fn repeat_of(&mut self, key: &str) -> Option<Value> {
        let at = self.done.iter().position(|(k, _)| self.guard_repeats && k == key)?;
        let (_, what) = self.done.remove(at);
        Some(
            json!({ "ok": true, "duplicate": true, "summary": format!("Already done before the link dropped: {what}. Do not call it again.") }),
        )
    }

    /// Whether tool calls wait for the end of a possible stop word (it expires by itself).
    fn stop_unsure(&self) -> bool {
        self.stop_open.is_some_and(|at| at.elapsed() < STOP_SETTLE * 2)
    }

    /// The local run's answer for a call it covers; otherwise the call belongs
    /// to the model and the fast path keeps away from it.
    fn claim_call(&mut self, name: &str, args: &Value, now: Instant) -> Option<Value> {
        let answer = self.fast_answer(name, args, now);
        if answer.is_none() && self.turn_calls.len() < 64 {
            self.turn_calls.push((name.to_string(), args.clone()));
        }
        answer
    }

    /// Take a command for the local fast path; false when the model already called it.
    fn claim_fast(&mut self, claim: FastClaim, now: Instant) -> bool {
        if self.turn_calls.iter().any(|(name, args)| claim_covers(&claim, name, args)) {
            return false;
        }
        self.fast = Some((claim, now, None));
        true
    }

    fn new_task(&mut self) {
        self.done.clear();
        self.guard_repeats = false;
    }

    /// The cached answer of a repeated id (`Some(None)` = still running).
    fn cached(&self, id: &str) -> Option<Option<Value>> {
        self.ledger.get(id).cloned()
    }

    fn fast_answer(&self, name: &str, args: &Value, now: Instant) -> Option<Value> {
        let (claim, at, result) = self.fast.as_ref()?;
        if now.duration_since(*at) > FAST_CLAIM_TTL || !claim_covers(claim, name, args) {
            return None;
        }
        let done = result.clone().unwrap_or_else(|| "running now".into());
        Some(
            json!({ "ok": true, "duplicate": true, "summary": format!("Already done locally: {done}. Do not call it again. Reply in two words.") }),
        )
    }
}

/// What the platform recognizer reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemSttEvent {
    /// The recognizer is listening (the session started).
    Ready,
    /// A partial hypothesis of the utterance in progress.
    Partial(String),
    /// A finished utterance.
    Final(String),
    /// Recognition ended for a reason that passes (network, device, silence).
    Lost(String),
    /// Recognition cannot run until the user changes something (an actionable message).
    Failed(String),
}

/// Callback the platform recognizer reports through (any thread).
pub type SystemSttSink = Box<dyn Fn(SystemSttEvent) + Send + Sync + 'static>;
/// Keeps a platform recognition session alive; dropping it stops listening, and
/// the words already heard are still reported.
pub type SystemSttGuard = Box<dyn Send + 'static>;

/// What the host found out about the machine before choosing a route.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RouteProbe {
    /// The configured Whisper endpoint answered a TCP connect (remote endpoints count as reachable).
    pub whisper_reachable: bool,
    /// Route label of the platform recognizer when the platform has one (`windows_speech`).
    pub system_stt: Option<String>,
}

/// Whether a Whisper URL points at this machine (only those are probed).
pub fn is_local_url(url: &str) -> bool {
    is_loopback_url(url)
}

/// `host:port` of an http(s) URL (default ports 80 / 443).
pub fn url_host_port(url: &str) -> Option<(String, u16)> {
    let url = url.trim();
    let (rest, default_port) = match url.strip_prefix("http://") {
        Some(r) => (r, 80),
        None => (url.strip_prefix("https://")?, 443),
    };
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    if authority.is_empty() {
        return None;
    }
    if let Some(v6) = authority.strip_prefix('[') {
        let (host, tail) = v6.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None => default_port,
        };
        return Some((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => Some((host.to_string(), port.parse().ok()?)),
        None => Some((authority.to_string(), default_port)),
    }
}

/// TCP-connect to the Whisper endpoint with `timeout`. Remote (non-loopback)
/// URLs are not probed and count as reachable; an empty or malformed URL is not.
pub fn whisper_reachable(url: &str, timeout: Duration) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Some((host, port)) = url_host_port(url) else { return false };
    if !is_loopback_url(url) {
        return true;
    }
    let host = if host.eq_ignore_ascii_case("localhost") || host == "0.0.0.0" { "127.0.0.1".to_string() } else { host };
    let Ok(addrs) = (host.as_str(), port).to_socket_addrs() else { return false };
    addrs.into_iter().any(|addr| TcpStream::connect_timeout(&addr, timeout).is_ok())
}

/// The route for the configuration plus what the host probed, in priority order:
/// `windows_speech` when asked for and available → a configured Whisper server
/// when `stt_provider` asks for it (`whisper` keeps speech on this PC, so it
/// never gives way to a cloud route: the engine waits for the server instead)
/// → Gemini Live with a key → a reachable Whisper server → the platform
/// recognizer → an unreachable Whisper server (it may come up later) → unavailable.
pub fn select_route_probed(
    enabled: bool,
    stt_provider: &str,
    gemini_key: Option<&str>,
    live_model: &str,
    live_voice: &str,
    whisper_url: &str,
    probe: &RouteProbe,
) -> VoiceRoute {
    if !enabled {
        return realtime::choose_route(None, live_model, live_voice, None, false);
    }
    let stt = stt_provider.trim().to_ascii_lowercase();
    let url = whisper_url.trim();
    let local = (!url.is_empty()).then_some(url);
    let system = probe.system_stt.clone();
    if stt == "windows_speech" {
        if let Some(engine) = system.clone() {
            return VoiceRoute::SystemStt { engine };
        }
    }
    let whisper_up = local.is_some() && probe.whisper_reachable;
    if stt == "whisper" {
        return whisper_route(local);
    }
    if stt == "openai_stt" && whisper_up {
        return realtime::choose_route(None, live_model, live_voice, local, true);
    }
    if gemini_key.is_some_and(|k| !k.trim().is_empty()) {
        return realtime::choose_route(gemini_key, live_model, live_voice, None, true);
    }
    if whisper_up {
        return realtime::choose_route(None, live_model, live_voice, local, true);
    }
    if let Some(engine) = system {
        return VoiceRoute::SystemStt { engine };
    }
    realtime::choose_route(None, live_model, live_voice, local, true)
}

/// Everything the engine needs to know, resolved from `kratos.toml` and the
/// secret store by [`VoiceSettings::from_config`].
#[derive(Clone)]
pub struct VoiceSettings {
    pub enabled: bool,
    pub route: VoiceRoute,
    /// `[voice].stt_provider`, lower-cased.
    pub stt_provider: String,
    pub gemini_key: Option<String>,
    pub live_model: String,
    pub live_voice: String,
    pub live_endpoint: String,
    pub language: String,
    pub whisper_url: String,
    pub whisper_model: String,
    pub whisper_key: String,
    pub tts_provider: String,
    pub tts_url: String,
    pub tts_model: String,
    pub tts_voice: String,
    pub openai_key: Option<String>,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub continuous: bool,
    pub barge_in: bool,
    pub jarvis_fx: bool,
    pub fx_amount: f32,
    /// Voice lock (`None` = off or no voiceprint); filled in by the host, which owns the voiceprint file.
    pub voice_lock: Option<VoiceLockConfig>,
    /// Wake word mode (`None` = off or no wake word enrolled); filled in by the host.
    pub wake: Option<WakeConfig>,
    /// `[voice].patience_ms`: the pause that ends a spoken sentence (local VAD and Gemini Live).
    pub patience_ms: u32,
    /// The Whisper server on this PC did not answer: probe it until it does.
    pub whisper_waiting: bool,
    /// Where to listen when the Whisper server goes away (never set when the
    /// owner chose Whisper).
    pub fallback_route: Option<VoiceRoute>,
    /// Refuse to open the default device in place of a configured one that is missing.
    pub strict_devices: bool,
    /// Which live models are used up or keep refusing.
    pub health: Arc<ModelHealth>,
    /// Model Studio (Qwen): the key and the address of the workspace (empty = no workspace id).
    pub qwen_key: Option<String>,
    pub qwen_endpoint: String,
}

fn redacted(value: &Option<String>) -> &'static str {
    if value.as_deref().is_some_and(|v| !v.is_empty()) {
        "<set>"
    } else {
        "<unset>"
    }
}

/// Secrets are redacted so settings can be logged safely.
impl std::fmt::Debug for VoiceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceSettings")
            .field("enabled", &self.enabled)
            .field("route", &self.route)
            .field("stt_provider", &self.stt_provider)
            .field("gemini_key", &redacted(&self.gemini_key))
            .field("qwen_key", &redacted(&self.qwen_key))
            .field("live_model", &self.live_model)
            .field("live_voice", &self.live_voice)
            .field("live_endpoint", &self.live_endpoint)
            .field("language", &self.language)
            .field("whisper_url", &self.whisper_url)
            .field("whisper_model", &self.whisper_model)
            .field("whisper_key", &if self.whisper_key.is_empty() { "<unset>" } else { "<set>" })
            .field("tts_provider", &self.tts_provider)
            .field("tts_url", &self.tts_url)
            .field("tts_model", &self.tts_model)
            .field("tts_voice", &self.tts_voice)
            .field("openai_key", &redacted(&self.openai_key))
            .field("input_device", &self.input_device)
            .field("output_device", &self.output_device)
            .field("continuous", &self.continuous)
            .field("wake", &self.wake)
            .field("barge_in", &self.barge_in)
            .field("jarvis_fx", &self.jarvis_fx)
            .field("fx_amount", &self.fx_amount)
            .field("voice_lock", &self.voice_lock)
            .field("patience_ms", &self.patience_ms)
            .finish()
    }
}

/// The route of an explicit Whisper choice: that server or nothing.
fn whisper_route(url: Option<&str>) -> VoiceRoute {
    match url {
        Some(url) => VoiceRoute::LocalStt { url: url.trim_end_matches('/').to_string() },
        None => VoiceRoute::Unavailable { reason: "Whisper is chosen for speech but [voice].whisper_url is empty".into() },
    }
}

fn is_loopback_url(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("://127.") || u.contains("://localhost") || u.contains("://[::1]") || u.contains("://0.0.0.0")
}

/// Pick the route for `[voice].stt_provider`: `whisper` is always the
/// configured server, `openai_stt` prefers the transcription endpoint;
/// everything else prefers Gemini Live and falls back to the local endpoint.
pub fn select_route(
    enabled: bool,
    stt_provider: &str,
    gemini_key: Option<&str>,
    live_model: &str,
    live_voice: &str,
    whisper_url: &str,
) -> VoiceRoute {
    let url = whisper_url.trim();
    let local = (!url.is_empty()).then_some(url);
    match stt_provider.trim().to_ascii_lowercase().as_str() {
        "whisper" if enabled => whisper_route(local),
        "openai_stt" if local.is_some() => realtime::choose_route(None, live_model, live_voice, local, enabled),
        _ => realtime::choose_route(gemini_key, live_model, live_voice, local, enabled),
    }
}

impl VoiceSettings {
    pub fn from_config(cfg: &KratosConfig, secrets: &Secrets) -> Self {
        let v = &cfg.voice;
        let lookup = |names: &[&str]| names.iter().find_map(|n| secrets.get(n)).map(str::to_string);
        let gemini_key = lookup(&[v.gemini_key_env.as_str(), "GEMINI_API_KEY", "GOOGLE_API_KEY"]);
        let openai_key = lookup(&[v.tts_api_key_env.as_str(), "OPENAI_API_KEY"]);
        let stt = v.stt_provider.trim().to_ascii_lowercase();
        let mut whisper_url = v.whisper_url.trim().to_string();
        let mut whisper_key = lookup(&[v.whisper_api_key_env.as_str()]).unwrap_or_default();
        if stt == "openai_stt" {
            if whisper_url.is_empty() || is_loopback_url(&whisper_url) {
                whisper_url = OPENAI_TRANSCRIPTIONS_URL.to_string();
            }
            if whisper_key.is_empty() {
                whisper_key = openai_key.clone().unwrap_or_default();
            }
        }
        let live_voice = if v.gemini_voice.trim().is_empty() { "Charon".to_string() } else { v.gemini_voice.trim().to_string() };
        let qwen_key = lookup(&[kratos_core::config::DASHSCOPE_KEY]).filter(|k| !k.trim().is_empty());
        let qwen_endpoint =
            kratos_core::config::qwen_host(&v.qwen_workspace).map(|h| format!("wss://{h}/api-ws/v1/realtime")).unwrap_or_default();
        let no_gemini = gemini_key.as_deref().is_none_or(|k| k.trim().is_empty());
        let live_model = if stt == "qwen_live" || (no_gemini && qwen_key.is_some() && !qwen_endpoint.is_empty()) {
            omni::MODEL.to_string()
        } else {
            kratos_core::config::effective_live_model(&v.gemini_model)
        };
        let device = |d: &Option<String>| d.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(str::to_string);
        let mut settings = Self {
            enabled: v.enabled,
            route: VoiceRoute::Unavailable { reason: String::new() },
            stt_provider: stt,
            gemini_key,
            live_model,
            live_voice,
            live_endpoint: v.gemini_endpoint.clone(),
            language: cfg.general.language.clone(),
            whisper_url,
            whisper_model: v.whisper_model.clone(),
            whisper_key,
            tts_provider: v.tts_provider.clone(),
            tts_url: v.tts_url.clone(),
            tts_model: v.tts_model.clone(),
            tts_voice: v.tts_voice.clone(),
            openai_key,
            input_device: device(&v.input_device),
            output_device: device(&v.output_device),
            continuous: matches!(v.voice_mode.trim().to_ascii_lowercase().as_str(), "continuous" | "auto"),
            barge_in: v.barge_in,
            jarvis_fx: v.jarvis_fx,
            fx_amount: v.fx_amount.clamp(0.0, 1.0),
            patience_ms: v.patience_ms.clamp(kratos_core::config::PATIENCE_MIN_MS, kratos_core::config::PATIENCE_MAX_MS),
            voice_lock: None,
            wake: None,
            whisper_waiting: false,
            fallback_route: None,
            strict_devices: false,
            health: ModelHealth::of_process(),
            qwen_key,
            qwen_endpoint,
        };
        settings.route = select_route(
            v.enabled,
            &settings.stt_provider,
            settings.live_key(),
            &settings.live_model,
            &settings.live_voice,
            &settings.whisper_url,
        );
        settings
    }
}

impl VoiceSettings {
    /// The route label a [`VoiceEngine`] started with these settings reports
    /// (`gemini_live · Charon`, `local_stt · …`, `unavailable · reason`).
    pub fn route_label(&self) -> String {
        describe_route(&effective_route(self))
    }

    fn has_gemini(&self) -> bool {
        self.gemini_key.as_deref().is_some_and(|k| !k.trim().is_empty())
    }

    /// What Qwen live voice still needs, in plain words. `None`: it is ready.
    pub fn qwen_missing(&self) -> Option<&'static str> {
        match (self.qwen_key.is_some(), !self.qwen_endpoint.is_empty()) {
            (true, true) => None,
            (true, false) => Some("Qwen needs the workspace id of your Model Studio account ([voice] qwen_workspace)"),
            (false, true) => Some("Qwen needs a Model Studio key (DASHSCOPE_API_KEY)"),
            (false, false) => Some("Qwen needs a Model Studio key (DASHSCOPE_API_KEY) and the workspace id ([voice] qwen_workspace)"),
        }
    }

    /// The key that opens the live route. With Qwen chosen only its own counts:
    /// what is said then never goes to Google because something is missing.
    pub fn live_key(&self) -> Option<&str> {
        let qwen = self.qwen_key.as_deref().filter(|_| self.qwen_missing().is_none());
        if self.stt_provider == "qwen_live" {
            return qwen;
        }
        self.gemini_key.as_deref().filter(|k| !k.trim().is_empty()).or(qwen)
    }

    /// Live models that have a key, in the order of `models`; Qwen comes last
    /// unless it was chosen.
    fn with_key(&self, mut models: Vec<String>) -> Vec<String> {
        if !models.iter().any(|m| m == omni::MODEL) {
            models.push(omni::MODEL.to_string());
        }
        models.retain(|m| match models::protocol(m) {
            models::Protocol::Omni => self.qwen_missing().is_none(),
            _ => self.has_gemini(),
        });
        models
    }

    /// The live models a session is tried with, best first.
    pub fn live_order(&self) -> Vec<String> {
        self.with_key(model_order(None, &self.live_model, &[]))
    }

    /// A session with `model`: its key, voice and endpoint. `Err` says what is missing.
    pub fn live_config(&self, model: &str) -> Result<LiveConfig, String> {
        let omni = models::protocol(model) == models::Protocol::Omni;
        if let Some(missing) = self.qwen_missing().filter(|_| omni) {
            return Err(missing.into());
        }
        let key = if omni { self.qwen_key.clone() } else { self.gemini_key.clone().filter(|k| !k.trim().is_empty()) };
        let mut cfg = LiveConfig::new(key.ok_or("no Gemini key is stored")?, model, self.live_voice.clone());
        cfg.language = self.language.clone();
        cfg.endpoint_base = self.live_endpoint.clone();
        cfg.silence_ms = self.patience_ms;
        if omni {
            cfg.voice = omni::VOICE.into();
            cfg.endpoint_base = self.qwen_endpoint.clone();
        }
        Ok(cfg)
    }

    /// Re-pick the route with what the host probed (Whisper reachability, the
    /// platform recognizer); see [`select_route_probed`].
    pub fn apply_probe(&mut self, probe: &RouteProbe) {
        let pick = |probe: &RouteProbe| {
            select_route_probed(
                self.enabled,
                &self.stt_provider,
                self.live_key(),
                &self.live_model,
                &self.live_voice,
                &self.whisper_url,
                probe,
            )
        };
        let route = pick(probe);
        let without = pick(&RouteProbe { whisper_reachable: false, ..probe.clone() });
        let whisper = matches!(route, VoiceRoute::LocalStt { .. }) && is_local_url(&self.whisper_url);
        self.whisper_waiting = whisper && !probe.whisper_reachable;
        self.fallback_route = (whisper && !matches!(without, VoiceRoute::LocalStt { .. })).then_some(without);
        self.route = route;
    }
}

impl Default for VoiceSettings {
    /// Settings from the default configuration with no credentials.
    fn default() -> Self {
        Self::from_config(&KratosConfig::default(), &Secrets::default())
    }
}

/// Commands accepted by [`VoiceEngine::send`].
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceCommand {
    /// Open the microphone (push-to-talk: one turn; continuous: until stopped).
    Listen,
    /// Close the microphone; a half-spoken utterance is still answered.
    StopListening,
    Toggle,
    /// Speak text through the synthesis chain (interruptible).
    Speak(String),
    /// Stop talking immediately (the microphone stays as it is).
    Interrupt,
    /// A typed directive for the open Gemini Live session: sent as a complete
    /// client turn and answered aloud like speech (talking over KRATOS cuts
    /// the current answer off). Without an open session the host answers it
    /// through [`VoiceHost::handle_typed`] and the reply is spoken.
    SendText(String),
    /// Something the open Gemini Live session has to know (a card was
    /// approved or declined). Not the owner's words; dropped without a session.
    Note(String),
    /// Soft stop from another surface (typed "stop"): silence speech, drop
    /// the Live session and its pending function calls. The caller already
    /// cancelled the agent turn.
    Stop,
    /// Wake word mode: pause (`true`) or resume the on-device spotter (wake word enrollment owns the microphone).
    WakeHold(bool),
    Shutdown,
}

/// Live state shared with the HUD and the CLI.
#[derive(Default)]
pub struct VoiceStatus {
    /// The microphone is open.
    pub listening: AtomicBool,
    /// Speech is being synthesized or played.
    pub speaking: AtomicBool,
    pub route: Mutex<String>,
    pub last_error: Mutex<String>,
    /// An utterance is being transcribed or answered, or a Live turn is
    /// waiting for the model / running tools.
    pub thinking: AtomicBool,
    /// Completed voice exchanges (answered utterances, Live turns, typed turns).
    pub turns: AtomicU64,
    /// A Gemini Live session is connected and set up.
    pub live: AtomicBool,
    /// Last measured end-of-speech → first reply audio (ms, 0 = none yet).
    pub last_latency_ms: AtomicU64,
    accepted: AtomicU64,
    /// Someone is talking, being answered or waiting for an answer.
    mid_turn: AtomicBool,
    /// The microphone stays open between turns.
    hands_free: AtomicBool,
}

impl VoiceStatus {
    pub fn is_busy(&self) -> bool {
        self.listening.load(Ordering::SeqCst) || self.speaking.load(Ordering::SeqCst) || self.thinking.load(Ordering::SeqCst)
    }

    pub fn route(&self) -> String {
        self.route.lock().map(|r| r.clone()).unwrap_or_default()
    }

    pub fn last_error(&self) -> String {
        self.last_error.lock().map(|e| e.clone()).unwrap_or_default()
    }
}

/// Human-readable route label for the HUD chrome and `kratos voice route`.
pub fn describe_route(route: &VoiceRoute) -> String {
    match route {
        VoiceRoute::GeminiLive { model, .. } if models::protocol(model) == models::Protocol::Omni => format!("qwen_live · {}", omni::VOICE),
        VoiceRoute::GeminiLive { voice, .. } => format!("gemini_live · {voice}"),
        VoiceRoute::LocalStt { url } => format!("local_stt · {url}"),
        VoiceRoute::SystemStt { engine } => engine.clone(),
        VoiceRoute::Unavailable { reason } => format!("unavailable · {reason}"),
    }
}

/// Handle to the running voice subsystem. Dropping it shuts the threads down.
pub struct VoiceEngine {
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
    status: Arc<VoiceStatus>,
    sent: AtomicU64,
}

impl VoiceEngine {
    /// Spawn the voice thread. Never fails: without hardware or credentials
    /// the engine still runs and reports what is missing.
    pub fn start(settings: VoiceSettings, host: Arc<dyn VoiceHost>, bus: EventBus, gate: Arc<SafetyGate>) -> Self {
        Self::start_after(None, settings, host, bus, gate)
    }

    /// [`Self::start`] in place of `previous` (a setting changed): the turn in
    /// progress is finished by the old engine first, and hands-free listening
    /// goes on in the new one. Any command, or a hard stop, ends the wait.
    pub fn start_after(
        previous: Option<Arc<VoiceEngine>>,
        settings: VoiceSettings,
        host: Arc<dyn VoiceHost>,
        bus: EventBus,
        gate: Arc<SafetyGate>,
    ) -> Self {
        let status = Arc::new(VoiceStatus::default());
        let route = effective_route(&settings);
        if let Ok(mut r) = status.route.lock() {
            *r = describe_route(&route);
        }
        let (tx, rx) = mpsc::channel();
        let worker_tx = tx.clone();
        let worker_status = status.clone();
        let thread = std::thread::Builder::new().name("kratos-voice".into()).spawn(move || {
            let mut worker = Worker::new(settings, route, host, bus, gate, worker_status, worker_tx);
            let (held, listening) = previous.map(|old| worker.hand_over(old, &rx)).unwrap_or_default();
            worker.run(rx, held, listening);
        });
        let thread = match thread {
            Ok(handle) => Some(handle),
            Err(e) => {
                if let Ok(mut err) = status.last_error.lock() {
                    *err = format!("cannot start the voice thread: {e}");
                }
                None
            }
        };
        Self { tx, thread, status, sent: AtomicU64::new(0) }
    }

    pub fn send(&self, cmd: VoiceCommand) {
        if self.tx.send(Msg::Cmd(cmd)).is_ok() {
            self.sent.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn speak(&self, text: &str) {
        self.send(VoiceCommand::Speak(text.to_string()));
    }

    /// Type into the voice link (see [`VoiceCommand::SendText`]).
    pub fn send_text(&self, text: &str) {
        self.send(VoiceCommand::SendText(text.to_string()));
    }

    /// True while a Gemini Live session is connected and a live exchange is
    /// under way (microphone open or KRATOS speaking): typed directives then
    /// belong in the session rather than in a separate text turn.
    pub fn live_exchange_active(&self) -> bool {
        self.status.live.load(Ordering::SeqCst)
            && (self.status.listening.load(Ordering::SeqCst) || self.status.speaking.load(Ordering::SeqCst))
    }

    pub fn status(&self) -> Arc<VoiceStatus> {
        self.status.clone()
    }

    pub fn route_label(&self) -> String {
        self.status.route()
    }

    /// Block until every command sent so far has been handled and the engine
    /// is neither listening, thinking nor speaking. Returns false on timeout
    /// (or immediately when the voice thread is not running).
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let caught_up = self.status.accepted.load(Ordering::SeqCst) >= self.sent.load(Ordering::SeqCst);
            if caught_up && !self.status.is_busy() {
                return true;
            }
            let alive = self.thread.as_ref().is_some_and(|t| !t.is_finished());
            if !alive || Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Cmd(VoiceCommand::Shutdown));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn effective_route(settings: &VoiceSettings) -> VoiceRoute {
    if settings.enabled {
        settings.route.clone()
    } else {
        VoiceRoute::Unavailable { reason: "voice input is disabled ([voice].enabled = false)".into() }
    }
}

// ---------------------------------------------------------------------------
// Pure decision logic (unit-tested without devices)
// ---------------------------------------------------------------------------

/// A speech synthesis backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TtsBackend {
    Gemini,
    OpenAi,
    Local,
}

impl TtsBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Gemini => "gemini_tts",
            Self::OpenAi => "openai_tts",
            Self::Local => "local_tts",
        }
    }

    pub fn is_cloud(self) -> bool {
        !matches!(self, Self::Local)
    }
}

/// Synthesis order for `[voice].tts_provider` and the credentials at hand.
/// The local synthesizer always closes the chain.
pub fn tts_order(provider: &str, has_gemini_key: bool, has_openai_key: bool) -> Vec<TtsBackend> {
    let mut order = Vec::new();
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai_tts" => {
            if has_openai_key {
                order.push(TtsBackend::OpenAi);
            }
        }
        "windows_sapi" | "sapi" | "local" => {}
        "auto" => {
            if has_gemini_key {
                order.push(TtsBackend::Gemini);
            }
            if has_openai_key {
                order.push(TtsBackend::OpenAi);
            }
        }
        _ => {
            if has_gemini_key {
                order.push(TtsBackend::Gemini);
            }
        }
    }
    order.push(TtsBackend::Local);
    order
}

/// The synthesis chain with per-backend cooldowns: a cloud backend that
/// failed (quota, network) is skipped for a while instead of adding its
/// timeout to every sentence.
#[derive(Debug, Clone)]
pub struct TtsChain {
    order: Vec<TtsBackend>,
    cooling: HashMap<TtsBackend, Instant>,
    /// Failures in a row per backend: each doubles its pause.
    failures: HashMap<TtsBackend, u32>,
    cooldown: Duration,
}

impl TtsChain {
    pub fn new(order: Vec<TtsBackend>, cooldown: Duration) -> Self {
        Self { order, cooling: HashMap::new(), failures: HashMap::new(), cooldown }
    }

    /// Backends to try now, in order. Cooling cloud backends are skipped; the
    /// local synthesizer never is. `preferred` (the backend that voiced the
    /// previous chunk of the same utterance) moves to the front so one reply
    /// keeps one voice.
    pub fn plan(&self, now: Instant, preferred: Option<TtsBackend>) -> Vec<TtsBackend> {
        let mut plan: Vec<TtsBackend> =
            self.order.iter().copied().filter(|b| !b.is_cloud() || self.cooling.get(b).is_none_or(|until| now >= *until)).collect();
        if let Some(p) = preferred {
            if let Some(pos) = plan.iter().position(|b| *b == p) {
                let b = plan.remove(pos);
                plan.insert(0, b);
            }
        }
        plan
    }

    pub fn failed(&mut self, backend: TtsBackend, now: Instant) {
        if backend.is_cloud() {
            let failures = self.failures.entry(backend).or_insert(0);
            let pause = self.cooldown.saturating_mul(1 << (*failures).min(8)).min(TTS_COOLDOWN_MAX.max(self.cooldown));
            *failures += 1;
            self.cooling.insert(backend, now + pause);
        }
    }

    pub fn succeeded(&mut self, backend: TtsBackend) {
        self.cooling.remove(&backend);
        self.failures.remove(&backend);
    }
}

/// How synthesized speech is treated.
#[derive(Debug, Clone, Copy)]
pub struct FxSettings {
    pub enabled: bool,
    pub amount: f32,
    pub preset: VoicePreset,
}

/// Synthesize one utterance chunk by chunk through `chain`, resampling every
/// chunk to [`REPLY_RATE`], trimming synthesizer padding, inserting short
/// sentence pauses and applying one continuous J.A.R.V.I.S. effect across the
/// utterance (its tail is flushed at the end). Stops as soon as `current` no
/// longer equals `gen` (an interruption). Returns whether any audio was
/// produced and the error that stopped synthesis, if any.
pub fn run_tts_job<S, E>(
    text: &str,
    gen: u64,
    current: &AtomicU64,
    chain: &mut TtsChain,
    fx: FxSettings,
    mut synth: S,
    mut emit: E,
) -> (bool, Option<String>)
where
    S: FnMut(TtsBackend, &str) -> Result<(Vec<f32>, u32), String>,
    E: FnMut(Vec<f32>, u32),
{
    let cancelled = || current.load(Ordering::SeqCst) != gen;
    let clean = realtime::speakable(text);
    if clean.is_empty() || cancelled() {
        return (false, None);
    }
    let cloud_first = chain.plan(Instant::now(), None).first().is_some_and(|b| b.is_cloud());
    let chunks = if cloud_first { dsp::speech_chunks(&clean, 160, 420) } else { dsp::speech_chunks(&clean, 120, 240) };
    let mut preferred = None;
    let mut produced = false;
    let mut last_error = None;
    let mut effect: Option<JarvisFx> = None;
    for (i, chunk) in chunks.iter().enumerate() {
        if cancelled() {
            return (produced, None);
        }
        let mut voiced: Option<Vec<f32>> = None;
        for backend in chain.plan(Instant::now(), preferred) {
            match synth(backend, chunk) {
                Ok((samples, rate)) if !samples.is_empty() && rate > 0 => {
                    chain.succeeded(backend);
                    preferred = Some(backend);
                    let trimmed = dsp::trim_silence(&samples, rate, -52.0, 70);
                    let source = if trimmed.is_empty() { &samples[..] } else { trimmed };
                    voiced = Some(Downsampler::new(rate, REPLY_RATE).process(source));
                    break;
                }
                Ok(_) => {
                    chain.failed(backend, Instant::now());
                    last_error = Some(format!("{} returned no audio", backend.label()));
                }
                Err(e) => {
                    chain.failed(backend, Instant::now());
                    last_error = Some(format!("{}: {e}", backend.label()));
                }
            }
            if cancelled() {
                return (produced, None);
            }
        }
        let Some(mut out) = voiced else {
            return (produced, last_error);
        };
        if cancelled() {
            return (produced, None);
        }
        if i + 1 < chunks.len() {
            out.extend(std::iter::repeat_n(0.0f32, REPLY_RATE as usize / 8));
        }
        if fx.enabled && fx.amount > 0.0 {
            effect.get_or_insert_with(|| JarvisFx::with_preset(REPLY_RATE, fx.amount, fx.preset)).process(&mut out);
        }
        emit(out, REPLY_RATE);
        produced = true;
    }
    if let Some(mut f) = effect {
        if !cancelled() && f.tail_samples() > 0 {
            let mut tail = vec![0.0f32; f.tail_samples()];
            f.process(&mut tail);
            emit(tail, REPLY_RATE);
        }
    }
    (produced, None)
}

/// What to do with one microphone frame while KRATOS may be talking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EchoDecision {
    /// Forward the frame.
    Pass,
    /// Replace the frame with silence (it is most likely our own voice).
    Mute,
    /// The user is clearly talking over KRATOS: forward and interrupt.
    BargeIn,
}

/// Half-duplex echo guard. While speech plays, microphone frames are muted
/// unless barge-in is enabled and the microphone stays well above the level
/// the speaker can plausibly leak into it for several consecutive frames.
/// What leaks is measured while KRATOS talks: with a headset (or a quiet
/// speaker) almost nothing does, and a normal voice is then enough.
#[derive(Debug, Clone)]
pub struct EchoGuard {
    barge_in: bool,
    loud_run: u32,
    open: bool,
    /// Microphone level relative to what plays, at its highest in this speech
    /// (frames that were not a barge-in; slowly forgotten).
    leak: f32,
    /// The output level with its pauses bridged: the room echoes a little longer.
    playing: f32,
    /// Audible frames measured in this speech.
    measured: u32,
}

impl EchoGuard {
    /// Minimum microphone meter (0..1 ≈ −60..0 dBFS) that can count as a barge-in.
    pub const BARGE_FLOOR: f32 = 0.6;
    /// Consecutive loud frames required (60 ms).
    pub const ONSET_FRAMES: u32 = 3;
    /// The leak is trusted after this many audible frames (half a second).
    pub const MEASURE_FRAMES: u32 = 25;
    /// Lowest meter a barge-in can have however little leaks (−36 dBFS).
    pub const QUIET_FLOOR: f32 = 0.4;
    /// Only frames with at least this much output (−30 dBFS) say what leaks;
    /// in quieter ones the room's own noise would be measured.
    pub const MEASURE_LEVEL: f32 = 0.5;
    /// How far above the expected leak the user must be (9 dB).
    pub const LEAK_MARGIN: f32 = 0.15;
    /// Loud frames required when only the measured bar was passed (100 ms).
    pub const MEASURED_ONSET: u32 = 5;

    pub fn new(barge_in: bool) -> Self {
        Self { barge_in, loud_run: 0, open: false, leak: -1.0, playing: 0.0, measured: 0 }
    }

    /// The user took the floor and still has it.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `mic` and `output` are meter values (0..1) of the microphone frame and
    /// of what the speaker is playing.
    pub fn admit(&mut self, speaking: bool, mic: f32, output: f32) -> EchoDecision {
        if !speaking {
            self.loud_run = 0;
            self.open = false;
            self.leak = -1.0;
            self.playing = 0.0;
            self.measured = 0;
            return EchoDecision::Pass;
        }
        if self.open {
            return EchoDecision::Pass;
        }
        if !self.barge_in {
            return EchoDecision::Mute;
        }
        self.playing = output.max(self.playing - 0.02);
        let strict = Self::BARGE_FLOOR.max(output * 0.9 + 0.08);
        let bar = if self.measured >= Self::MEASURE_FRAMES {
            strict.min(Self::QUIET_FLOOR.max(self.playing + self.leak + Self::LEAK_MARGIN))
        } else {
            strict
        };
        if mic >= bar {
            self.loud_run += 1;
            let needed = if mic >= strict { Self::ONSET_FRAMES } else { Self::MEASURED_ONSET };
            if self.loud_run >= needed {
                self.loud_run = 0;
                self.open = true;
                return EchoDecision::BargeIn;
            }
        } else {
            self.loud_run = 0;
            if output >= Self::MEASURE_LEVEL {
                self.leak = (mic - self.playing).max(self.leak - 0.001);
                self.measured = self.measured.saturating_add(1);
            }
        }
        EchoDecision::Mute
    }
}

/// Meter value (0..1) of a linear RMS level, matching [`audio::meter`].
pub fn rms_meter(rms: f32) -> f32 {
    ((dsp::to_db(rms) + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Output of [`UtteranceSegmenter::push`].
#[derive(Debug, Clone, PartialEq)]
pub enum SegmentEvent {
    SpeechStarted,
    /// A complete utterance (with pre-roll), ready for transcription.
    Utterance(Vec<f32>),
}

/// Turns a continuous 16 kHz stream into utterances: an adaptive energy VAD
/// opens on speech, 300 ms of pre-roll keep the first syllable, ~600 ms of
/// silence closes the utterance, clicks shorter than 240 ms are discarded
/// and monologues are cut at 15 s.
#[derive(Debug, Clone)]
pub struct UtteranceSegmenter {
    vad: VoiceActivityDetector,
    frame: usize,
    pending: Vec<f32>,
    preroll: VecDeque<f32>,
    preroll_max: usize,
    speech: Vec<f32>,
    active: bool,
    voiced_frames: usize,
    min_voiced_frames: usize,
    max_samples: usize,
}

impl UtteranceSegmenter {
    pub fn new(rate: u32) -> Self {
        Self::with_patience(rate, kratos_core::config::PATIENCE_DEFAULT_MS)
    }

    /// A segmenter that closes an utterance after `patience_ms` of quiet.
    pub fn with_patience(rate: u32, patience_ms: u32) -> Self {
        let rate = rate.max(8_000) as usize;
        let mut vad = VoiceActivityDetector::new();
        vad.hangover_frames = crate::dsp::hangover_for(patience_ms);
        Self {
            vad,
            frame: rate / 50,
            pending: Vec::new(),
            preroll: VecDeque::new(),
            preroll_max: rate * 3 / 10,
            speech: Vec::new(),
            active: false,
            voiced_frames: 0,
            min_voiced_frames: 12,
            max_samples: rate * 15,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn reset(&mut self) {
        self.vad.reset();
        self.pending.clear();
        self.preroll.clear();
        self.speech.clear();
        self.active = false;
        self.voiced_frames = 0;
    }

    fn loud(&self, frame: &[f32]) -> bool {
        let threshold = self.vad.start_db.max(self.vad.noise_floor_db() + self.vad.floor_margin_db);
        dsp::to_db(dsp::rms(frame)) > threshold
    }

    fn take_utterance(&mut self) -> Option<Vec<f32>> {
        let enough = self.voiced_frames >= self.min_voiced_frames;
        self.active = false;
        self.voiced_frames = 0;
        self.vad.reset();
        let speech = std::mem::take(&mut self.speech);
        enough.then_some(speech)
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<SegmentEvent> {
        self.pending.extend_from_slice(samples);
        let mut events = Vec::new();
        while self.pending.len() >= self.frame {
            let frame: Vec<f32> = self.pending.drain(..self.frame).collect();
            let event = self.vad.push(&frame);
            let loud = self.loud(&frame);
            match event {
                VadEvent::SpeechStart => {
                    self.active = true;
                    self.speech.clear();
                    self.speech.extend(self.preroll.drain(..));
                    self.speech.extend_from_slice(&frame);
                    self.voiced_frames = 2;
                    events.push(SegmentEvent::SpeechStarted);
                }
                VadEvent::Speech if self.active => {
                    self.speech.extend_from_slice(&frame);
                    if loud {
                        self.voiced_frames += 1;
                    }
                    if self.speech.len() >= self.max_samples {
                        if let Some(u) = self.take_utterance() {
                            events.push(SegmentEvent::Utterance(u));
                        }
                    }
                }
                VadEvent::SpeechEnd if self.active => {
                    self.speech.extend_from_slice(&frame);
                    if let Some(u) = self.take_utterance() {
                        events.push(SegmentEvent::Utterance(u));
                    }
                }
                _ => {
                    self.preroll.extend(frame.iter().copied());
                    while self.preroll.len() > self.preroll_max {
                        self.preroll.pop_front();
                    }
                }
            }
        }
        events
    }

    /// End the utterance in progress now (the microphone was closed).
    pub fn flush(&mut self) -> Option<Vec<f32>> {
        if !self.active {
            self.reset();
            return None;
        }
        let tail = std::mem::take(&mut self.pending);
        self.speech.extend_from_slice(&tail);
        let out = self.take_utterance();
        self.reset();
        out
    }
}

fn tidy_caption(text: &str) -> String {
    let mut out = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for p in [" .", " ,", " !", " ?", " ;", " :"] {
        while out.contains(p) {
            out = out.replace(p, &p[1..]);
        }
    }
    out
}

/// Assembles streamed transcription fragments into live captions.
#[derive(Debug, Clone, Default)]
pub struct CaptionAssembler {
    user: String,
    model: String,
}

impl CaptionAssembler {
    /// Append a fragment; returns the updated caption when it changed.
    pub fn push(&mut self, who: TranscriptSource, fragment: &str) -> Option<String> {
        let buf = match who {
            TranscriptSource::User => &mut self.user,
            TranscriptSource::Model => &mut self.model,
        };
        // reasoning that slips into the transcript is held back as it streams
        let shown = |raw: &str| match who {
            TranscriptSource::User => tidy_caption(raw),
            TranscriptSource::Model => tidy_caption(&kratos_core::reasoning::visible_partial(raw)),
        };
        let before = shown(buf);
        buf.push_str(fragment);
        let after = shown(buf);
        (after != before && !after.is_empty()).then_some(after)
    }

    pub fn user_text(&self) -> String {
        tidy_caption(&self.user)
    }

    /// What KRATOS said (never its reasoning).
    pub fn model_text(&self) -> String {
        tidy_caption(&kratos_core::reasoning::clean(&self.model))
    }

    pub fn is_empty(&self) -> bool {
        self.user_text().is_empty() && self.model_text().is_empty()
    }

    /// Final (user, model) captions; the assembler starts over.
    pub fn take(&mut self) -> (String, String) {
        let out = (self.user_text(), self.model_text());
        self.user.clear();
        self.model.clear();
        out
    }
}

/// Clean a Whisper transcript: drop annotations such as `[BLANK_AUDIO]`,
/// `(silence)` or `*coughs*` and return `None` when no words remain.
pub fn clean_transcript(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut starred = false;
    for ch in text.chars() {
        match ch {
            '[' | '(' | '{' | '<' => depth += 1,
            ']' | ')' | '}' | '>' => depth = depth.saturating_sub(1),
            '*' => starred = !starred,
            _ if depth == 0 && !starred => out.push(ch),
            _ => {}
        }
    }
    let tidy = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let tidy = tidy.trim_matches(|c: char| c == '-' || c == '"' || c == '\'' || c.is_whitespace()).to_string();
    tidy.chars().any(char::is_alphanumeric).then_some(tidy)
}

/// Gemini expects every function response to be a JSON object.
pub fn tool_response_payload(result: Value) -> Value {
    match result {
        Value::Object(_) => result,
        other => json!({ "result": other }),
    }
}

/// The Live system instruction: the host's prompt plus spoken-delivery rules.
pub fn live_instruction(base: &str) -> String {
    let style = "VOICE LINK: you are speaking aloud through KRATOS's real-time voice channel. Answer in one to three short spoken sentences, lead with the result, never read out markdown, code, URLs, file paths or JSON (summarise them instead), and use your tools for every action on this PC.";
    if base.trim().is_empty() {
        style.to_string()
    } else {
        format!("{}\n\n{style}", base.trim_end())
    }
}

/// Reconnect delays: 1, 2, 4, 8, 15, then 30 s.
#[derive(Debug, Clone, Default)]
pub struct Backoff {
    failures: u32,
}

impl Backoff {
    pub fn next_delay(&mut self) -> Duration {
        const STEPS: [u64; 6] = [1, 2, 4, 8, 15, 30];
        let step = STEPS[(self.failures as usize).min(STEPS.len() - 1)];
        self.failures = self.failures.saturating_add(1);
        Duration::from_secs(step)
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

fn pcm16le_bytes(samples: &[f32]) -> Vec<u8> {
    dsp::f32_to_pcm16(samples).into_iter().flat_map(i16::to_le_bytes).collect()
}

fn pcm16le_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32_768.0).collect()
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn short_model(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}

fn mic_hint(err: String) -> String {
    let e = err.to_ascii_lowercase();
    if cfg!(windows) && (e.contains("denied") || e.contains("access") || e.contains("no default")) {
        format!("{err} — check that a microphone is connected and allowed under Settings › Privacy & security › Microphone")
    } else {
        err
    }
}

fn stt_hint(err: &str, url: &str) -> String {
    let e = err.to_ascii_lowercase();
    let unreachable = e.contains("connect") || e.contains("refused") || e.contains("error sending request") || e.contains("timed out");
    if unreachable && is_loopback_url(url) {
        format!("{err} — start a local Whisper-compatible server (whisper.cpp server, faster-whisper) at {url}, or set GEMINI_API_KEY for Gemini Live")
    } else {
        err.to_string()
    }
}

// ---------------------------------------------------------------------------
// Worker plumbing
// ---------------------------------------------------------------------------

#[cfg(test)]
const TEST_MIC: &str = "kratos-test-mic";

#[cfg(test)]
fn is_test_mic(name: Option<&str>) -> bool {
    name == Some(TEST_MIC)
}

#[cfg(not(test))]
fn is_test_mic(_name: Option<&str>) -> bool {
    false
}

enum Msg {
    /// A tool call that finished after its session was gone.
    LateStep {
        name: String,
        /// What it did; `None` when it never ran.
        outcome: Option<(String, bool)>,
    },
    Cmd(VoiceCommand),
    Speech(SpeechOut),
    Live {
        session: u64,
        event: LiveOut,
    },
    Transcribed {
        id: u64,
        result: Result<String, String>,
    },
    Answered {
        id: u64,
        reply: String,
    },
    /// The host answered a typed directive the voice link could not take.
    TypedAnswered {
        gen: u64,
        reply: String,
    },
    /// The platform recognizer of listening session `session` reported.
    System {
        session: u64,
        event: SystemSttEvent,
    },
    /// The screen watch `id` saw something new, or ended without it.
    Change {
        id: u64,
        change: Option<(String, Vec<u8>)>,
    },
    /// Whether the Whisper server on this PC answers now.
    WhisperProbe(bool),
    /// Test-only microphone: 16 kHz samples fed as if captured.
    #[cfg(test)]
    TestMic(Vec<f32>),
}

struct TtsJob {
    gen: u64,
    text: String,
}

enum SpeechOut {
    Chunk {
        gen: u64,
        samples: Vec<f32>,
        rate: u32,
    },
    /// `worker` is the synthesis thread that finished a job.
    Done {
        worker: u64,
        error: Option<String>,
    },
}

enum LinkIn {
    Audio(Vec<u8>),
    /// A typed client turn (`clientContent` with `turnComplete`).
    Text(String),
    /// A turn KRATOS itself writes (a nudge, a recap). Held back while a tool
    /// call is pending: any text sent then cancels the call, and the model
    /// asks for it again.
    Note(String),
    /// A turn KRATOS writes, with a JPEG of the screen.
    Shown(String, Vec<u8>),
    StreamEnd,
    /// The session will not be carried on: the service can forget it.
    Finish,
    /// Answer every running function call as cancelled (the user said stop).
    CancelTools,
    Close,
}

#[derive(Debug)]
enum LiveOut {
    Ready {
        model: String,
        resumed: bool,
    },
    /// A newer handle to resume this session with.
    Resumption {
        handle: String,
    },
    /// The server would not resume; a fresh session is being opened.
    ResumeRefused,
    /// A tool call started running.
    Run {
        name: String,
    },
    /// A tool call finished (whether or not the session still wanted it).
    Step {
        name: String,
        what: String,
        ok: bool,
        waiting: bool,
    },
    Fallback {
        model: String,
        error: String,
    },
    Audio {
        samples: Vec<f32>,
        rate: u32,
    },
    Transcript {
        who: TranscriptSource,
        text: String,
    },
    TurnComplete,
    Interrupted,
    ToolStarted {
        name: String,
    },
    ToolFinished {
        name: String,
        ok: bool,
    },
    GoAway,
    Closed {
        error: Option<String>,
    },
}

#[derive(Clone)]
struct LinkPlan {
    /// The Gemini key (empty: only Qwen has one).
    key: String,
    /// Key and workspace address of the Qwen model, tried after the others.
    qwen: Option<(String, String)>,
    configured_model: String,
    preferred_model: Option<String>,
    /// Models the server kept closing mid-task: tried last.
    demoted: Vec<String>,
    /// Models that are used up, keep refusing or do not take the text to send.
    skip: Vec<String>,
    /// How long to wait for the previous session to be gone.
    settle: Duration,
    voice: String,
    language: String,
    endpoint: String,
    /// Gemini Live end-of-speech silence (the patience).
    silence_ms: u32,
    /// The session to carry on: its model and resumption handle.
    resume: Option<(String, String)>,
}

struct LiveLink {
    id: u64,
    tx: tokio::sync::mpsc::UnboundedSender<LinkIn>,
    ready: bool,
    going_away: bool,
    /// Set when the session is dropped: calls not yet started never run.
    cancelled: Arc<AtomicBool>,
}

fn tts_worker(
    worker: u64,
    rx: Receiver<TtsJob>,
    out: Sender<Msg>,
    host: Arc<dyn VoiceHost>,
    settings: VoiceSettings,
    current: Arc<AtomicU64>,
) {
    let mut chain =
        TtsChain::new(tts_order(&settings.tts_provider, settings.gemini_key.is_some(), settings.openai_key.is_some()), TTS_COOLDOWN);
    while let Ok(job) = rx.recv() {
        if job.gen != current.load(Ordering::SeqCst) {
            let _ = out.send(Msg::Speech(SpeechOut::Done { worker, error: None }));
            continue;
        }
        let preset = if settings.jarvis_fx { VoicePreset::parse(&host.dsp_preset()).unwrap_or_default() } else { VoicePreset::Bypass };
        let fx = FxSettings { enabled: settings.jarvis_fx && preset != VoicePreset::Bypass, amount: settings.fx_amount, preset };
        let gemini_key = settings.gemini_key.clone().unwrap_or_default();
        let openai_key = settings.openai_key.clone().unwrap_or_default();
        let synth = |backend: TtsBackend, text: &str| -> Result<(Vec<f32>, u32), String> {
            match backend {
                TtsBackend::Gemini => speech::gemini_tts(text, &gemini_key, &settings.live_voice),
                TtsBackend::OpenAi => speech::openai_tts(text, &settings.tts_url, &settings.tts_model, &settings.tts_voice, &openai_key),
                TtsBackend::Local => host.synthesize_local(text),
            }
        };
        let gen = job.gen;
        let emit = |samples: Vec<f32>, rate: u32| {
            let _ = out.send(Msg::Speech(SpeechOut::Chunk { gen, samples, rate }));
        };
        let (_, error) = run_tts_job(&job.text, gen, &current, &mut chain, fx, synth, emit);
        let _ = out.send(Msg::Speech(SpeechOut::Done { worker, error }));
    }
}

fn buffer_input(pending: &mut VecDeque<LinkIn>, bytes: &mut usize, msg: LinkIn) {
    if let LinkIn::Audio(pcm) = &msg {
        *bytes += pcm.len();
    }
    pending.push_back(msg);
    // Keep the most recent audio when setup is slow; markers always stay.
    while *bytes > PREBUFFER_BYTES {
        match pending.iter().position(|m| matches!(m, LinkIn::Audio(_))) {
            Some(i) => {
                if let Some(LinkIn::Audio(old)) = pending.remove(i) {
                    *bytes = bytes.saturating_sub(old.len());
                }
            }
            None => break,
        }
    }
}

async fn forward(sink: &mut LiveSink, msg: LinkIn) -> Result<(), String> {
    match msg {
        LinkIn::Audio(pcm) => sink.send_audio(&pcm, STREAM_RATE).await,
        LinkIn::Text(text) | LinkIn::Note(text) => sink.send_text(&text).await,
        LinkIn::Shown(text, jpeg) => sink.send_shown(&text, &jpeg).await,
        LinkIn::StreamEnd => sink.end_audio_stream().await,
        LinkIn::Finish => sink.finish().await,
        LinkIn::CancelTools | LinkIn::Close => Ok(()),
    }
}

/// Spawn the `kratos-live` thread for one Live session.
fn spawn_live_link(
    id: u64,
    plan: LinkPlan,
    host: Arc<dyn VoiceHost>,
    out: Sender<Msg>,
    shared: Arc<Mutex<LinkShared>>,
) -> Result<LiveLink, String> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let link_cancelled = cancelled.clone();
    std::thread::Builder::new()
        .name("kratos-live".into())
        .spawn(move || {
            let system_prompt = live_instruction(&host.system_prompt());
            let tools = host.tool_declarations();
            let result = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => {
                    let link = LinkCtx { id, host, shared, cancelled: link_cancelled };
                    let result = rt.block_on(live_link_main(link, plan, system_prompt, tools, &out, rx));
                    // Never wait for a tool call still running on the blocking pool.
                    rt.shutdown_background();
                    result
                }
                Err(e) => Err(format!("cannot start the live voice runtime: {e}")),
            };
            let _ = out.send(Msg::Live { session: id, event: LiveOut::Closed { error: result.err() } });
        })
        .map_err(|e| format!("cannot start the live voice thread: {e}"))?;
    Ok(LiveLink { id, tx, ready: false, going_away: false, cancelled })
}

/// What one Live session thread owns besides its channels.
struct LinkCtx {
    id: u64,
    host: Arc<dyn VoiceHost>,
    shared: Arc<Mutex<LinkShared>>,
    cancelled: Arc<AtomicBool>,
}

/// The Live session: connect (walking the model fallback list), wait for
/// setup while buffering microphone audio, then pump both directions until
/// either side closes.
async fn live_link_main(
    link: LinkCtx,
    plan: LinkPlan,
    system_prompt: String,
    tools: Vec<Value>,
    out: &Sender<Msg>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<LinkIn>,
) -> Result<(), String> {
    let LinkCtx { id, host, shared, cancelled } = link;
    let send = |event: LiveOut| {
        let _ = out.send(Msg::Live { session: id, event });
    };
    let mut pending: VecDeque<LinkIn> = VecDeque::new();
    let mut pending_bytes = 0usize;
    let mut last_error = String::from("no live model answered");
    let mut session = None;
    let mut candidates = model_order(plan.preferred_model.as_deref(), &plan.configured_model, &plan.demoted);
    if plan.qwen.is_some() && !candidates.iter().any(|m| m == omni::MODEL) {
        candidates.push(omni::MODEL.to_string());
    }
    candidates.retain(|m| !plan.skip.contains(m));
    if !plan.settle.is_zero() {
        tokio::time::sleep(plan.settle).await;
    }
    // the model that holds the session is first tried with its handle, then fresh
    let mut attempts: Vec<(String, Option<String>)> = Vec::new();
    for model in candidates {
        if let Some((_, handle)) = plan.resume.as_ref().filter(|(held, _)| *held == model) {
            attempts.push((model.clone(), Some(handle.clone())));
        }
        attempts.push((model, None));
    }
    let mut resumed = false;
    // the service refused the key: its other models would too
    let mut key_refused = false;
    for (model, handle) in attempts {
        let resuming = handle.is_some();
        let omni = models::protocol(&model) == models::Protocol::Omni;
        if key_refused && !omni {
            continue;
        }
        // the duplex protocol is young: whatever goes wrong with it, the next model is tried
        let go_on = |error: &str| {
            models::protocol(&model) != models::Protocol::Bidi
                || models::limit_used_up(error)
                || realtime::setup_error_is_model_specific(error)
        };
        let mut cfg = LiveConfig::new(plan.key.clone(), model.clone(), plan.voice.clone());
        cfg.system_prompt = system_prompt.clone();
        cfg.tools = tools.clone();
        cfg.language = plan.language.clone();
        cfg.endpoint_base = plan.endpoint.clone();
        cfg.silence_ms = plan.silence_ms;
        cfg.resume = handle;
        if let Some((key, endpoint)) = plan.qwen.as_ref().filter(|_| omni) {
            cfg.api_key.clone_from(key);
            cfg.endpoint_base.clone_from(endpoint);
            cfg.voice = omni::VOICE.into();
        }

        let connect = tokio::time::timeout(CONNECT_TIMEOUT, link::connect_split(&cfg));
        tokio::pin!(connect);
        let connected = loop {
            tokio::select! {
                res = &mut connect => break res.unwrap_or_else(|_| Err("timed out connecting to the live endpoint".to_string())),
                msg = rx.recv() => match msg {
                    None | Some(LinkIn::Close) => return Ok(()),
                    Some(m) => buffer_input(&mut pending, &mut pending_bytes, m),
                },
            }
        };
        let (mut sink, mut stream) = match connected {
            Ok(halves) => halves,
            Err(e) => {
                last_error = realtime::redact_key(&e, &plan.key);
                if go_on(&last_error) {
                    send(if resuming { LiveOut::ResumeRefused } else { LiveOut::Fallback { model, error: last_error.clone() } });
                    continue;
                }
                if plan.qwen.is_some() && link_error_is_fatal(&last_error, 0) {
                    tracing::warn!("voice link: {last_error}");
                    key_refused = true;
                    continue;
                }
                return Err(last_error);
            }
        };

        let deadline = tokio::time::sleep(SETUP_TIMEOUT);
        tokio::pin!(deadline);
        let setup: Result<(), String> = loop {
            tokio::select! {
                _ = &mut deadline => break Err("timed out waiting for live session setup".to_string()),
                msg = rx.recv() => match msg {
                    None | Some(LinkIn::Close) => {
                        sink.close().await;
                        return Ok(());
                    }
                    Some(m) => buffer_input(&mut pending, &mut pending_bytes, m),
                },
                events = stream.next_events() => match events {
                    Ok(events) => {
                        if events.contains(&LiveEvent::SetupComplete) {
                            break Ok(());
                        }
                        if events.contains(&LiveEvent::Closed) {
                            break Err("live session closed before setup completed".to_string());
                        }
                    }
                    Err(e) => break Err(e),
                },
            }
        };
        match setup {
            Ok(()) => {
                resumed = resuming;
                session = Some((sink, stream, model));
                break;
            }
            Err(e) => {
                sink.close().await;
                last_error = realtime::redact_key(&e, &plan.key);
                if go_on(&last_error) {
                    send(if resuming { LiveOut::ResumeRefused } else { LiveOut::Fallback { model, error: last_error.clone() } });
                    continue;
                }
                if plan.qwen.is_some() && link_error_is_fatal(&last_error, 0) {
                    tracing::warn!("voice link: {last_error}");
                    key_refused = true;
                    continue;
                }
                return Err(last_error);
            }
        }
    }
    let Some((mut sink, mut stream, model)) = session else {
        return Err(format!("{ALL_REFUSED}: {last_error}"));
    };
    if let Ok(mut s) = shared.lock() {
        s.turn_calls.clear();
    }
    send(LiveOut::Ready { model, resumed });
    while let Some(msg) = pending.pop_front() {
        forward(&mut sink, msg).await?;
    }

    let (tool_tx, mut tool_rx) = tokio::sync::mpsc::unbounded_channel::<(String, Value)>();
    // Reads overlap, side effects run one by one in arrival order.
    let lanes = Arc::new(crate::lanes::ToolLanes::new());
    let mut calls = SessionCalls::default();
    // Notes waiting for the pending calls to be answered.
    let mut held: VecDeque<String> = VecDeque::new();
    // The user's words in the current turn (input transcription).
    let mut turn_user = String::new();
    let mut keepalive = tokio::time::interval(KEEPALIVE_EVERY);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    loop {
        tokio::select! {
            _ = keepalive.tick() => sink.ping().await?,
            msg = rx.recv() => match msg {
                None | Some(LinkIn::Close) => {
                    sink.close().await;
                    // results already in the channel: the next session must know
                    while let Ok((started_as, response)) = tool_rx.try_recv() {
                        if let Some(call) = calls.running.remove(&started_as) {
                            let outcome = Some((step_line(&call.name, &response), succeeded(&response)));
                            let _ = out.send(Msg::LateStep { name: call.name, outcome });
                        }
                    }
                    return Ok(());
                }
                Some(LinkIn::CancelTools) => {
                    cancelled.store(true, Ordering::SeqCst);
                    held.clear();
                    calls.finished.clear();
                    for (_, call) in calls.running.drain() {
                        let Some(call_id) = call.reply_to else { continue };
                        let response = cancelled_payload();
                        if let Ok(mut s) = shared.lock() {
                            s.answered(&call_id, &response);
                        }
                        sink.send_tool_responses(&[(call_id, call.name.clone(), response)], None).await?;
                        send(LiveOut::ToolFinished { name: call.name, ok: false });
                    }
                }
                Some(LinkIn::Note(text)) if calls.pending() => held.push_back(text),
                Some(m) => forward(&mut sink, m).await?,
            },
            Some((started_as, response)) = tool_rx.recv() => {
                if let Some(call) = calls.running.remove(&started_as) {
                    let ok = succeeded(&response);
                    let waiting = call.name == "ask_user" || response.get("needs_confirmation").and_then(Value::as_bool) == Some(true);
                    send(LiveOut::Step { name: call.name.clone(), what: step_line(&call.name, &response), ok, waiting });
                    match call.reply_to {
                        Some(call_id) => {
                            if let Ok(mut s) = shared.lock() {
                                s.answered(&call_id, &response);
                            }
                            let picture = host.take_picture();
                            sink.send_tool_responses(&[(call_id, call.name.clone(), response)], picture.as_deref()).await?;
                            send(LiveOut::ToolFinished { name: call.name, ok });
                            if !calls.pending() {
                                while let Some(text) = held.pop_front() {
                                    sink.send_text(&text).await?;
                                }
                            }
                        }
                        // the server cancelled it, but it ran: keep the answer for when it asks again
                        None => calls.finished.push((call.key, response, Instant::now())),
                    }
                }
            },
            events = stream.next_events() => {
                for event in events? {
                    let rate = realtime::event_rate(&event);
                    match event {
                        LiveEvent::ToolCall { id: call_id, name, args } => {
                            // Idempotency: a call id runs at most once; a repeat gets the same answer.
                            let fresh = shared.lock().map(|mut s| s.admit(&call_id)).unwrap_or(true);
                            if !fresh {
                                match shared.lock().ok().and_then(|s| s.cached(&call_id)) {
                                    Some(Some(cached)) => sink.send_tool_responses(&[(call_id, name, cached)], None).await?,
                                    // seen by an earlier session and never answered: the model
                                    // would wait for this one forever
                                    _ if !calls.expects(&call_id) => {
                                        sink.send_tool_responses(&[(call_id, name, interrupted_payload())], None).await?;
                                    }
                                    _ => {}
                                }
                                continue;
                            }
                            let stop_said = matches!(kratos_core::stop_partial(&turn_user), Some((_, true)));
                            let answer = if cancelled.load(Ordering::SeqCst) || stop_said {
                                Some(cancelled_payload())
                            } else {
                                shared
                                    .lock()
                                    .ok()
                                    .and_then(|mut s| s.claim_call(&name, &args, Instant::now()))
                                    .or_else(|| host.tool_policy(&turn_user, &name, &args))
                            };
                            let key = format!("{name} {args}");
                            let answer = answer
                                .or_else(|| calls.take_finished(&key))
                                .or_else(|| shared.lock().ok().and_then(|mut s| s.repeat_of(&key)));
                            if let Some(response) = answer {
                                if let Ok(mut s) = shared.lock() {
                                    s.answered(&call_id, &response);
                                }
                                sink.send_tool_responses(&[(call_id, name, response)], None).await?;
                                continue;
                            }
                            send(LiveOut::ToolStarted { name: name.clone() });
                            // asked again after the server cancelled it: the run in progress answers it
                            if calls.adopt(&key, &call_id) {
                                continue;
                            }
                            calls.running.insert(call_id.clone(), PendingCall { name: name.clone(), key, reply_to: Some(call_id.clone()) });
                            if !turn_user.trim().is_empty() {
                                host.tool_turn(turn_user.trim());
                            }
                            let host = host.clone();
                            let tx = tool_tx.clone();
                            let gone = cancelled.clone();
                            let lanes = lanes.clone();
                            let late = out.clone();
                            let ledger = shared.clone();
                            let slot = lanes.admit(kratos_core::tool_lane::lane(&name, &args));
                            send(LiveOut::Run { name: name.clone() });
                            tokio::task::spawn_blocking(move || {
                                let _turn = lanes.enter(slot, &|| gone.load(Ordering::SeqCst));
                                // "stop…" is being said: start only once it is clear that it was a command
                                while !gone.load(Ordering::SeqCst) && ledger.lock().is_ok_and(|s| s.stop_unsure()) {
                                    std::thread::sleep(Duration::from_millis(10));
                                }
                                let effect = kratos_core::tool_lane::lane(&name, &args) == kratos_core::tool_lane::Lane::Effect;
                                // A session dropped before the call started never runs it.
                                let ran = !gone.load(Ordering::SeqCst);
                                let result = if ran { host.tool_call(&name, &args) } else { cancelled_payload() };
                                let response = tool_response_payload(result);
                                if ran && effect && succeeded(&response) {
                                    if let Ok(mut s) = ledger.lock() {
                                        s.record_effect(format!("{name} {args}"), step_line(&name, &response));
                                    }
                                }
                                // the session is gone but the action happened: the next one must know
                                if let Err(lost) = tx.send((call_id, response)) {
                                    let outcome = ran.then(|| (step_line(&name, &lost.0 .1), succeeded(&lost.0 .1)));
                                    let _ = late.send(Msg::LateStep { name, outcome });
                                }
                            });
                        }
                        LiveEvent::ToolCancel { ids } => {
                            for call in calls.running.values_mut() {
                                if call.reply_to.as_ref().is_some_and(|id| ids.contains(id)) {
                                    call.reply_to = None;
                                    send(LiveOut::ToolFinished { name: format!("{} (cancelled)", call.name), ok: false });
                                }
                            }
                            // nothing is waited for any more: the held notes can go
                            if !calls.pending() {
                                while let Some(text) = held.pop_front() {
                                    sink.send_text(&text).await?;
                                }
                            }
                        }
                        LiveEvent::Audio { pcm16le, .. } => send(LiveOut::Audio { samples: pcm16le_to_f32(&pcm16le), rate }),
                        LiveEvent::Transcript { who, text } => {
                            if who == TranscriptSource::User {
                                turn_user.push_str(&text);
                                // Calls queued but not started are dropped (or wait) before the voice thread acts.
                                match kratos_core::stop_partial(&turn_user) {
                                    Some((_, true)) => cancelled.store(true, Ordering::SeqCst),
                                    open => {
                                        if let Ok(mut s) = shared.lock() {
                                            s.stop_open = open.map(|_| Instant::now());
                                        }
                                    }
                                }
                            }
                            send(LiveOut::Transcript { who, text });
                        }
                        LiveEvent::TurnComplete => {
                            turn_user.clear();
                            if let Ok(mut s) = shared.lock() {
                                s.turn_calls.clear();
                            }
                            send(LiveOut::TurnComplete);
                        }
                        LiveEvent::Interrupted => {
                            if let Ok(mut s) = shared.lock() {
                                s.turn_calls.clear();
                            }
                            send(LiveOut::Interrupted);
                        }
                        LiveEvent::GoAway => send(LiveOut::GoAway),
                        LiveEvent::Resumption { handle } => send(LiveOut::Resumption { handle }),
                        LiveEvent::Closed => return Ok(()),
                        LiveEvent::SetupComplete => {}
                    }
                }
            },
        }
    }
}

fn succeeded(response: &Value) -> bool {
    response.get("error").is_none_or(Value::is_null) && response.get("ok").and_then(Value::as_bool) != Some(false)
}

/// One line about a finished call, for the task recap.
fn step_line(name: &str, response: &Value) -> String {
    match response.get("summary").and_then(Value::as_str) {
        Some(summary) if !summary.trim().is_empty() => format!("{name}: {}", summary.trim()),
        _ => name.to_string(),
    }
}

/// How long the result of a cancelled call still answers the same request.
const REISSUE_WINDOW: Duration = Duration::from_secs(60);

/// A tool call running for one session.
struct PendingCall {
    name: String,
    /// The call itself (name and arguments), to recognise it when asked again.
    key: String,
    /// The id the answer goes to; `None` once the server cancelled it.
    reply_to: Option<String>,
}

/// The tool calls one session issued. A reply only ever goes back to the
/// session that asked (each session has its own channel).
#[derive(Default)]
struct SessionCalls {
    /// Running, by the id each was started under.
    running: HashMap<String, PendingCall>,
    /// Finished after being cancelled: key, answer, when.
    finished: Vec<(String, Value, Instant)>,
}

impl SessionCalls {
    /// Whether the model is waiting for an answer.
    fn pending(&self) -> bool {
        self.running.values().any(|c| c.reply_to.is_some())
    }

    fn expects(&self, id: &str) -> bool {
        self.running.values().any(|c| c.reply_to.as_deref() == Some(id))
    }

    /// Give a cancelled call that is still running its new id.
    fn adopt(&mut self, key: &str, id: &str) -> bool {
        match self.running.values_mut().find(|c| c.reply_to.is_none() && c.key == key) {
            Some(call) => {
                call.reply_to = Some(id.to_string());
                true
            }
            None => false,
        }
    }

    fn take_finished(&mut self, key: &str) -> Option<Value> {
        self.finished.retain(|(_, _, at)| at.elapsed() < REISSUE_WINDOW);
        let at = self.finished.iter().position(|(k, _, _)| k == key)?;
        Some(self.finished.remove(at).1)
    }
}

// ---------------------------------------------------------------------------
// The voice thread
// ---------------------------------------------------------------------------

/// How long a tool call that outlived its session still holds the task's recap.
const LATE_TOOL_WAIT: Duration = Duration::from_secs(120);

/// The request the Live route is working on, across sessions.
struct LiveTask {
    task: ActiveTask,
    /// Watchdog nudges since the last step that worked.
    nudges: u8,
    /// Recaps since the last step that worked.
    recaps: u8,
    /// The model asked the user something in the current turn.
    asked: bool,
    /// The session that worked on it is gone: the next one needs a recap.
    lost: bool,
    /// The user started talking about something else: leave it alone.
    parked: bool,
    /// Tool calls still running for it.
    in_flight: Vec<String>,
    /// The last sign of life from the model or a tool.
    seen: Instant,
}

impl LiveTask {
    fn new(request: &str) -> Self {
        Self::resumed(ActiveTask::new(request))
    }

    fn resumed(mut task: ActiveTask) -> Self {
        task.status = TaskStatus::Running;
        Self { task, nudges: 0, recaps: 0, asked: false, lost: false, parked: false, in_flight: Vec::new(), seen: Instant::now() }
    }

    fn running(&self) -> bool {
        self.task.status == TaskStatus::Running && !self.parked
    }

    /// The same utterance, possibly still growing.
    fn is_about(&self, request: &str) -> bool {
        let asked = ActiveTask::new(request).request;
        asked.starts_with(&self.task.request) || self.task.request.starts_with(&asked)
    }

    /// The request, what already ran and what may have.
    fn recap(&self) -> String {
        let mut text = self.task.recap();
        if !self.in_flight.is_empty() {
            text.push_str(&format!("\nStill running or possibly done (check before repeating): {}", self.in_flight.join(", ")));
        }
        text
    }
}

struct ListenState {
    started: Instant,
    heard_speech: bool,
    /// Push-to-talk: the microphone closes after one exchange.
    one_turn: bool,
    vad: VoiceActivityDetector,
    live_frames: Vec<f32>,
    /// Continuous mode: the last moment real speech was detected (VAD, segmenter
    /// or recognizer hypotheses). The HUD/orb show LISTENING only around it.
    last_speech: Option<Instant>,
    /// Continuous Live mode: audio kept from before the VAD opened (first syllable).
    preroll: VecDeque<f32>,
    /// Talking over KRATOS opened the link until then (the VAD is not fed while it speaks).
    barge_until: Option<Instant>,
    /// Opened by the wake word: the turn ends when the user stops talking.
    wake: bool,
}

impl ListenState {
    fn new(one_turn: bool, patience_ms: u32) -> Self {
        let mut vad = VoiceActivityDetector::new();
        vad.hangover_frames = crate::dsp::hangover_for(patience_ms);
        Self {
            started: Instant::now(),
            heard_speech: false,
            one_turn,
            vad,
            live_frames: Vec::with_capacity(FRAME * LIVE_SEND_FRAMES),
            last_speech: None,
            preroll: VecDeque::new(),
            barge_until: None,
            wake: false,
        }
    }

    /// Whether the user is (or just was) speaking: always true in push-to-talk.
    fn hearing(&self, now: Instant) -> bool {
        self.one_turn
            || self.vad.is_active()
            || self.barge_until.is_some_and(|t| now < t)
            || self.last_speech.is_some_and(|t| now.duration_since(t) < HEARING_HOLD)
    }
}

/// Continuous mode keeps LISTENING on screen this long after the last speech.
const HEARING_HOLD: Duration = Duration::from_millis(900);
/// Muted audio kept for the start of an interruption.
const BARGE_PREROLL: usize = STREAM_RATE as usize / 5;
/// Continuous Live mode: pre-roll sent when the VAD opens.
const LIVE_PREROLL: usize = STREAM_RATE as usize * 3 / 10;

#[derive(Default)]
struct LiveTurn {
    captions: CaptionAssembler,
    /// The directive was typed (its caption and feed line are already out).
    typed: Option<String>,
    fx: Option<JarvisFx>,
    fx_rate: u32,
    /// Model audio arrived (or is arriving) in this turn.
    responding: bool,
    /// An interruption: drop the rest of this turn's model audio.
    muted: bool,
    tools_running: usize,
    /// A tool ran in this turn (so its reply is not an announce-only promise).
    tool_used: bool,
    /// One of them was more than a look at the screen.
    acted: bool,
    /// A change on the screen started this turn, not the owner.
    woken: bool,
    awaiting_reply: bool,
    reply_deadline: Option<Instant>,
    /// Hands-free: no transcript of the utterance yet; by then it was noise.
    unheard_until: Option<Instant>,
    /// The user's utterance ended (local VAD or push-to-talk release).
    speech_end: Option<Instant>,
    /// The last input-transcription fragment of this turn.
    last_user_at: Option<Instant>,
    /// The local fast path was tried for this turn.
    fast_tried: bool,
    /// End-of-speech → first-audio latency was logged for this turn.
    latency_logged: bool,
}

/// The transcript must rest this long after the end of speech before the
/// local fast path reads it (late fragments would change its meaning).
const FAST_SETTLE: Duration = Duration::from_millis(180);

impl LiveTurn {
    fn in_progress(&self) -> bool {
        self.responding || self.awaiting_reply || self.tools_running > 0 || !self.captions.is_empty()
    }
}

#[derive(Clone, Copy)]
struct UtteranceJob {
    id: u64,
    gen: u64,
    /// The words are known and the host is answering them.
    answering: bool,
}

/// A streamed stop word waiting for a possible object.
struct StopHold {
    text: String,
    hard: bool,
    at: Instant,
}

/// What a streamed transcript means for the stop reflex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopStep {
    /// It was a stop word and everything was stopped.
    Stopped,
    /// Speech is silenced; the next words decide.
    Held,
    /// Not a stop word.
    Clear,
}

/// The microphone closed on the platform recognizer mid-sentence: its last
/// result is still welcome.
struct SystemDrain {
    until: Instant,
    /// The latest hypothesis, used when no result comes.
    partial: String,
    /// The voice lock's verdict when the microphone closed.
    owner: bool,
    /// The user held the key long enough to have said something.
    tell: bool,
}

/// Watching a Whisper server on this PC that does not answer.
struct WhisperWatch {
    waiting: bool,
    probing: bool,
    next: Instant,
    tries: u32,
    /// Failed transcriptions in a row.
    failures: u32,
    /// The Whisper route while the engine listens another way.
    home: Option<VoiceRoute>,
}

/// The two live spectra (microphone as captured, speech as played) and the
/// scratch buffer the playback tap is read into.
struct Spectra {
    input: SpectrumAnalyzer,
    output: SpectrumAnalyzer,
    tap: Vec<f32>,
    tap_total: usize,
    last_frame: Instant,
    last_input: Instant,
}

impl Spectra {
    fn new(now: Instant) -> Self {
        Self {
            input: SpectrumAnalyzer::new(STREAM_RATE),
            output: SpectrumAnalyzer::new(REPLY_RATE),
            tap: vec![0.0; FFT_SIZE],
            tap_total: 0,
            last_frame: now,
            last_input: now,
        }
    }

    /// Captured microphone audio at its native rate.
    fn capture(&mut self, rate: u32, samples: &[f32], now: Instant) {
        self.input.set_rate(rate);
        self.input.push(samples);
        self.last_input = now;
    }

    /// Either spectrum is still showing something.
    fn animating(&self) -> bool {
        !self.input.is_resting() || !self.output.is_resting()
    }
}

struct Worker {
    s: VoiceSettings,
    route: VoiceRoute,
    route_label: String,
    host: Arc<dyn VoiceHost>,
    bus: EventBus,
    gate: Arc<SafetyGate>,
    status: Arc<VoiceStatus>,
    tx: Sender<Msg>,
    // microphone
    capture: Option<CaptureHandle>,
    downsampler: Option<Downsampler>,
    capture_failures: u32,
    last_chunk_at: Instant,
    frame_buf: Vec<f32>,
    listen: Option<ListenState>,
    echo: EchoGuard,
    segmenter: UtteranceSegmenter,
    // speaker
    player: Option<StreamingPlayer>,
    player_retry_at: Option<Instant>,
    player_idle_since: Option<Instant>,
    player_progress: (usize, Instant),
    speech_started: bool,
    // synthesis
    gen: Arc<AtomicU64>,
    tts_tx: Option<Sender<TtsJob>>,
    tts_inflight: usize,
    tts_activity: Instant,
    // local STT pipeline
    next_utterance: u64,
    utterance: Option<UtteranceJob>,
    utterance_queue: VecDeque<Vec<f32>>,
    /// Recognized utterances waiting for the turn in progress (platform recognizer).
    transcript_queue: VecDeque<String>,
    // platform speech recognizer
    system_stt: Option<SystemSttGuard>,
    system_session: u64,
    // Gemini Live
    live: Option<LiveLink>,
    next_session: u64,
    /// The open session (or the one being opened) only listens: it takes no text.
    listens_only: bool,
    /// The next session has to take text: it is told something first.
    text_next: bool,
    /// Models that refused since the last session opened.
    missed: Vec<String>,
    /// When KRATOS itself closed a session last.
    link_closed: Option<Instant>,
    /// The model of the open session and when it became ready.
    ready_model: Option<(String, Instant)>,
    /// Server closes per model that struck during tool work.
    strikes: HashMap<String, u8>,
    /// Models already reported as unavailable since the last good turn.
    fallback_told: std::collections::HashSet<String>,
    /// Speech captured while no session exists, sent to the next one.
    gap_audio: VecDeque<LinkIn>,
    gap_bytes: usize,
    turn: LiveTurn,
    warm_until: Option<Instant>,
    /// When the current Live session opened (recycled before the server's
    /// connection limit while idle).
    live_opened: Option<Instant>,
    reconnect: Backoff,
    reconnect_at: Option<Instant>,
    /// Typed directives waiting for the answer they talked over to end.
    pending_typed: VecDeque<String>,
    /// Announce-only Live replies in a row ("on it" with no tool call) that were pushed to act.
    live_nudges: u8,
    /// The task being worked on.
    task: Option<LiveTask>,
    /// The latest thing the user asked, spoken or typed.
    request: String,
    /// How to resume the last session: its model, the handle, when it came.
    resume: Option<(String, String, Instant)>,
    /// The open session carried on an earlier one.
    resumed_session: bool,
    /// When the last Live tool call finished (a reply right after one is a result, not a promise).
    last_tool_at: Option<Instant>,
    /// Typed directives the host is answering (no session could take them).
    typed_inflight: usize,
    /// The screen watch between the turns.
    vigil: vigil::Vigil,
    // live spectra
    spectra: Spectra,
    // bookkeeping
    last_mode: Option<AssistantMode>,
    halt_latched: bool,
    recent_errors: HashMap<String, Instant>,
    /// Function-call ledger and fast-path claim shared with Live sessions.
    shared: Arc<Mutex<LinkShared>>,
    /// Voice lock: owner verification before anything is sent on.
    voice_lock: Option<UplinkLock>,
    /// Wake word mode: the on-device spotter that opens turns.
    wake: Option<wake_glue::WakeArm>,
    stop_hold: Option<StopHold>,
    system_drain: Option<SystemDrain>,
    /// The latest hypothesis of the platform recognizer (until its result).
    system_partial: String,
    system_ready_at: Option<Instant>,
    /// Hands-free: when to try the lost microphone again.
    mic_retry: Option<Instant>,
    mic_tries: u32,
    capture_since: Instant,
    /// Muted microphone audio just before a barge-in (its first syllable).
    echo_roll: VecDeque<f32>,
    /// The audio playing came from the synthesis chain, not from the Live session.
    synth_audio: bool,
    ducked: bool,
    /// Someone started talking: have the speaker open for the answer.
    want_player: bool,
    player_lost_at: Option<Instant>,
    /// Missing devices already reported.
    device_told: std::collections::HashSet<String>,
    /// The synthesis thread whose reports count.
    tts_worker: u64,
    /// Transcriptions made while another utterance is being answered.
    side_transcripts: std::collections::HashSet<u64>,
    whisper: WhisperWatch,
}

impl Worker {
    fn new(
        s: VoiceSettings,
        route: VoiceRoute,
        host: Arc<dyn VoiceHost>,
        bus: EventBus,
        gate: Arc<SafetyGate>,
        status: Arc<VoiceStatus>,
        tx: Sender<Msg>,
    ) -> Self {
        let now = Instant::now();
        let segmenter = UtteranceSegmenter::with_patience(STREAM_RATE, s.patience_ms);
        Self {
            route_label: describe_route(&route),
            voice_lock: s.voice_lock.as_ref().map(UplinkLock::new),
            wake: s.wake.as_ref().map(wake_glue::WakeArm::new),
            echo: EchoGuard::new(s.barge_in),
            whisper: WhisperWatch { waiting: s.whisper_waiting, probing: false, next: now, tries: 0, failures: 0, home: None },
            stop_hold: None,
            system_drain: None,
            system_partial: String::new(),
            system_ready_at: None,
            mic_retry: None,
            mic_tries: 0,
            capture_since: now,
            echo_roll: VecDeque::new(),
            synth_audio: false,
            ducked: false,
            want_player: false,
            player_lost_at: None,
            device_told: Default::default(),
            tts_worker: 0,
            side_transcripts: Default::default(),
            s,
            route,
            host,
            bus,
            gate,
            status,
            tx,
            capture: None,
            downsampler: None,
            capture_failures: 0,
            last_chunk_at: now,
            frame_buf: Vec::new(),
            listen: None,
            segmenter,
            player: None,
            player_retry_at: None,
            player_idle_since: None,
            player_progress: (0, now),
            speech_started: false,
            gen: Arc::new(AtomicU64::new(1)),
            tts_tx: None,
            tts_inflight: 0,
            tts_activity: now,
            next_utterance: 0,
            utterance: None,
            utterance_queue: VecDeque::new(),
            transcript_queue: VecDeque::new(),
            system_stt: None,
            system_session: 0,
            live: None,
            next_session: 0,
            listens_only: false,
            text_next: false,
            missed: Vec::new(),
            link_closed: None,
            ready_model: None,
            strikes: HashMap::new(),
            fallback_told: Default::default(),
            gap_audio: VecDeque::new(),
            gap_bytes: 0,
            turn: LiveTurn::default(),
            warm_until: None,
            live_opened: None,
            reconnect: Backoff::default(),
            reconnect_at: None,
            pending_typed: VecDeque::new(),
            live_nudges: 0,
            task: None,
            request: String::new(),
            resume: None,
            resumed_session: false,
            last_tool_at: None,
            typed_inflight: 0,
            vigil: vigil::Vigil::default(),
            spectra: Spectra::new(now),
            last_mode: Some(AssistantMode::Idle),
            halt_latched: false,
            recent_errors: HashMap::new(),
            shared: Arc::new(Mutex::new(LinkShared::default())),
        }
    }

    /// Wait for the engine this one replaces to finish its turn, then close it.
    /// Returns the messages that came in meanwhile and whether to go on listening.
    fn hand_over(&mut self, old: Arc<VoiceEngine>, rx: &Receiver<Msg>) -> (VecDeque<Msg>, bool) {
        let deadline = Instant::now() + HANDOVER_MAX;
        let mut held = VecDeque::new();
        let mut quiet = 0u32;
        let mut take_over = false;
        while !take_over && quiet < 4 && Instant::now() < deadline && self.gate.mode() != SafetyMode::Stopped {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(msg) => {
                    // speech can wait for the old engine's sentence, the user cannot
                    take_over = !matches!(msg, Msg::Cmd(VoiceCommand::Speak(_)));
                    held.push_back(msg);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => take_over = true,
            }
            let caught_up = old.status.accepted.load(Ordering::SeqCst) >= old.sent.load(Ordering::SeqCst);
            let busy = !caught_up || old.status.mid_turn.load(Ordering::SeqCst);
            // until then this engine's status is the old one's
            for (mine, theirs) in [
                (&self.status.listening, &old.status.listening),
                (&self.status.speaking, &old.status.speaking),
                (&self.status.thinking, &old.status.thinking),
                (&self.status.mid_turn, &old.status.mid_turn),
                (&self.status.hands_free, &old.status.hands_free),
            ] {
                mine.store(theirs.load(Ordering::SeqCst), Ordering::SeqCst);
            }
            quiet = if busy { 0 } else { quiet + 1 };
        }
        let listening = self.s.continuous && !take_over && old.status.hands_free.load(Ordering::SeqCst);
        old.send(VoiceCommand::Shutdown);
        let closing = Instant::now() + Duration::from_secs(2);
        while old.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < closing {
            std::thread::sleep(Duration::from_millis(5));
        }
        (held, listening)
    }

    fn run(mut self, rx: Receiver<Msg>, mut held: VecDeque<Msg>, listening: bool) {
        let detail = match &self.route {
            VoiceRoute::Unavailable { reason } => reason.clone(),
            _ => "ready".to_string(),
        };
        self.voice_event(detail);
        if listening {
            self.listen_start();
        }
        loop {
            let message = held.pop_front().map_or_else(|| rx.recv_timeout(self.tick()), Ok);
            let mut was_command = false;
            match message {
                Ok(Msg::Cmd(VoiceCommand::Shutdown)) => {
                    self.status.accepted.fetch_add(1, Ordering::SeqCst);
                    break;
                }
                Ok(msg) => {
                    was_command = matches!(msg, Msg::Cmd(_));
                    self.handle(msg);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.pump();
            if was_command {
                self.status.accepted.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.teardown();
    }

    /// Poll fast only while audio (or a spectrum on screen) is moving.
    fn tick(&self) -> Duration {
        if self.capture.is_some() && self.wake_listening() && !self.audio_active() {
            // only the wake word spotter listens: nothing on screen moves with it
            Duration::from_millis(40)
        } else if self.capture.is_some() {
            CAPTURE_TICK
        } else if self.audio_active() || self.spectra.animating() {
            ANIMATION_TICK
        } else if self.tts_inflight > 0 || self.typed_inflight > 0 || self.stop_hold.is_some() || self.system_drain.is_some() {
            Duration::from_millis(30)
        } else if self.listen.is_some() || self.live.is_some() || self.player.is_some() || self.utterance.is_some() {
            Duration::from_millis(200)
        } else {
            Duration::from_millis(1_000)
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(cmd) => self.command(cmd),
            Msg::LateStep { name, outcome } => {
                let done = outcome.as_ref().map(|(what, ok)| (what.as_str(), *ok));
                self.step_done(&name, done, false);
            }
            Msg::Speech(out) => self.on_speech(out),
            Msg::Live { session, event } => {
                if self.live.as_ref().is_some_and(|l| l.id == session) {
                    self.on_live(event);
                }
            }
            Msg::Transcribed { id, result } => self.on_transcribed(id, result),
            Msg::Answered { id, reply } => self.on_answered(id, reply),
            Msg::TypedAnswered { gen, reply } => self.on_typed_answered(gen, reply),
            Msg::System { session, event } => {
                if session == self.system_session {
                    if self.system_stt.is_some() {
                        self.on_system(event);
                    } else if self.system_drain.is_some() {
                        self.on_drained(event);
                    }
                }
            }
            Msg::WhisperProbe(up) => self.on_whisper_probe(up),
            Msg::Change { id, change } => self.on_change(id, change),
            #[cfg(test)]
            Msg::TestMic(samples) => {
                if self.listen.is_some() || self.wake_listening() {
                    self.bus.levels.set_input(audio::meter(&samples));
                    self.spectra.capture(STREAM_RATE, &samples, Instant::now());
                    self.frame_buf.extend_from_slice(&samples);
                    self.process_frames();
                }
            }
        }
    }

    fn command(&mut self, cmd: VoiceCommand) {
        match cmd {
            VoiceCommand::Listen => self.listen_start(),
            VoiceCommand::StopListening => self.listen_stop(),
            VoiceCommand::Toggle => {
                if self.listen.is_some() {
                    self.listen_stop();
                } else {
                    self.listen_start();
                }
            }
            VoiceCommand::Speak(text) => self.enqueue_speech(text),
            VoiceCommand::Interrupt => self.interrupt_speech(),
            VoiceCommand::SendText(text) => self.live_text(text),
            VoiceCommand::Note(text) => self.live_send(LinkIn::Note(text)),
            VoiceCommand::Stop => self.local_stop("", false, false),
            VoiceCommand::WakeHold(on) => self.wake_hold(on),
            VoiceCommand::Shutdown => {}
        }
    }

    // ----- status and events -------------------------------------------------

    fn voice_event(&self, detail: String) {
        self.bus.emit(KratosEvent::Voice { active: self.listen.is_some(), route: self.route_label.clone(), detail });
    }

    fn report_error(&mut self, title: &str, detail: impl Into<String>) {
        let detail = detail.into();
        if let Ok(mut e) = self.status.last_error.lock() {
            *e = format!("{title}: {detail}");
        }
        let now = Instant::now();
        let key = format!("{title}|{detail}");
        if self.recent_errors.get(&key).is_some_and(|at| now.duration_since(*at) < ERROR_REPEAT_WINDOW) {
            return;
        }
        if self.recent_errors.len() > 32 {
            self.recent_errors.retain(|_, at| now.duration_since(*at) < ERROR_REPEAT_WINDOW);
        }
        self.recent_errors.insert(key, now);
        self.bus.feed(FeedKind::Voice, title, detail.clone(), Some(false), None);
        self.voice_event(format!("{title}: {detail}"));
    }

    fn audio_active(&self) -> bool {
        let busy = self.player.as_ref().is_some_and(|p| !p.is_idle());
        busy || (self.speech_started && (self.tts_inflight > 0 || self.turn.responding))
    }

    fn sync_status(&self) {
        self.status.listening.store(self.listen.is_some(), Ordering::SeqCst);
        self.status.speaking.store(self.audio_active() || self.tts_inflight > 0, Ordering::SeqCst);
        let thinking = self.utterance.is_some()
            || !self.utterance_queue.is_empty()
            || !self.transcript_queue.is_empty()
            || !self.side_transcripts.is_empty()
            || self.system_drain.is_some()
            || self.typed_inflight > 0
            || self.turn.awaiting_reply
            || self.turn.tools_running > 0;
        self.status.thinking.store(thinking, Ordering::SeqCst);
        self.status.live.store(self.live.as_ref().is_some_and(|l| l.ready), Ordering::SeqCst);
        let hearing = self.listen.as_ref().is_some_and(|l| l.hearing(Instant::now()));
        let mid_turn = thinking || hearing || self.turn.in_progress() || self.audio_active() || self.tts_inflight > 0;
        self.status.mid_turn.store(mid_turn, Ordering::SeqCst);
        self.status.hands_free.store(self.listen.as_ref().is_some_and(|l| !l.one_turn), Ordering::SeqCst);
    }

    /// Emit the engine's mode when it changes. The HUD keeps HALTED while
    /// the hard stop is latched, and a pending synthesis holds the current
    /// mode so the reactor does not flicker before the first word.
    fn sync_mode(&mut self) {
        if self.gate.mode() == SafetyMode::Stopped {
            return;
        }
        let desired = if self.audio_active() {
            AssistantMode::Speaking
        } else if self.turn.tools_running > 0 {
            AssistantMode::Executing
        } else if self.listen.as_ref().is_some_and(|l| l.hearing(Instant::now())) && !self.turn.awaiting_reply {
            // continuous mode: LISTENING only while the user actually speaks
            AssistantMode::Listening
        } else if self.utterance.is_some() || self.typed_inflight > 0 || self.turn.awaiting_reply || self.system_drain.is_some() {
            AssistantMode::Thinking
        } else if self.tts_inflight > 0 {
            return;
        } else if matches!(self.gate.mode(), SafetyMode::Running | SafetyMode::AwaitingConfirmation) {
            AssistantMode::Executing
        } else {
            AssistantMode::Idle
        };
        if self.last_mode != Some(desired) {
            self.last_mode = Some(desired);
            self.bus.mode(desired);
        }
    }

    // ----- the periodic pump -------------------------------------------------

    fn pump(&mut self) {
        let now = Instant::now();
        self.check_halt();
        self.check_stop_hold(now);
        self.check_drain(now);
        self.wake_pump(now);
        self.drain_capture(now);
        self.check_listen(now);
        self.check_mic_retry(now);
        self.check_whisper(now);
        if std::mem::take(&mut self.want_player) {
            self.warm_player();
        }
        self.wake_check_turn(now);
        self.check_player(now);
        self.check_live(now);
        self.check_fast(now);
        self.check_tts(now);
        let out = match &self.player {
            Some(p) if !p.is_idle() => (p.level() * 4.0).min(1.0),
            _ => 0.0,
        };
        self.bus.levels.set_output(out);
        if self.listen.is_none() {
            self.bus.levels.set_input(0.0);
        }
        self.update_spectra(now);
        if self.speech_started && !self.player.as_ref().is_some_and(|p| !p.is_idle()) && self.tts_inflight == 0 && !self.turn.responding {
            self.speech_started = false;
        }
        self.synth_audio &= self.speech_started;
        self.sync_status();
        self.sync_mode();
    }

    /// Esc Esc: cut the microphone, the speaker and the Live session the
    /// moment the gate latches. Speech requested afterwards (the "hard stop
    /// engaged" confirmation) still plays.
    fn check_halt(&mut self) {
        let stopped = self.gate.mode() == SafetyMode::Stopped;
        if !stopped {
            self.halt_latched = false;
            return;
        }
        if self.halt_latched {
            return;
        }
        self.halt_latched = true;
        self.end_task();
        self.resume = None;
        self.request.clear();
        let active =
            self.listen.is_some() || self.live.is_some() || self.audio_active() || self.tts_inflight > 0 || self.utterance.is_some();
        self.stop_capture();
        self.listen = None;
        self.forget_pending();
        self.interrupt_speech();
        self.close_live();
        self.drop_gap_audio();
        self.turn = LiveTurn::default();
        self.pending_typed.clear();
        self.utterance = None;
        self.utterance_queue.clear();
        self.transcript_queue.clear();
        self.reconnect_at = None;
        if active {
            self.bus.feed(
                FeedKind::Voice,
                "Voice link cut",
                "Hard stop: microphone closed, speech silenced, live session ended.",
                Some(true),
                None,
            );
            self.voice_event("hard stop".into());
        }
    }

    /// Drop everything that waits for more words, a result or a device.
    fn forget_pending(&mut self) {
        self.release_stop_hold();
        self.system_drain = None;
        self.system_partial.clear();
        self.side_transcripts.clear();
        self.mic_retry = None;
        self.echo_roll.clear();
        if let Some(lock) = self.voice_lock.as_mut() {
            lock.reset();
        }
    }

    /// The words after a possible stop word made it a command: work goes on.
    fn release_stop_hold(&mut self) {
        self.stop_hold = None;
        if let Ok(mut s) = self.shared.lock() {
            s.stop_open = None;
        }
    }

    /// The stop reflex for a transcript that is still arriving. A bare "stop"
    /// silences KRATOS and holds new tool calls at once; the rest follows when
    /// the words are settled ([`STOP_SETTLE`]). While something runs there is
    /// no waiting: it stops at the first word.
    fn stop_streaming(&mut self, text: &str) -> StopStep {
        let busy = self.turn.tools_running > 0 || self.gate.mode() == SafetyMode::Running;
        match kratos_core::stop_partial(text) {
            Some((word, settled)) if settled || busy => {
                self.local_stop(text.trim(), word == kratos_core::StopWord::Hard, true);
                StopStep::Stopped
            }
            Some((word, _)) => {
                if self.stop_hold.is_none() {
                    self.interrupt_speech();
                }
                let at = Instant::now();
                if let Ok(mut s) = self.shared.lock() {
                    s.stop_open = Some(at);
                }
                self.stop_hold = Some(StopHold { text: text.trim().to_string(), hard: word == kratos_core::StopWord::Hard, at });
                StopStep::Held
            }
            None => {
                if self.stop_hold.is_some() {
                    self.release_stop_hold();
                }
                StopStep::Clear
            }
        }
    }

    /// Nothing followed the stop word: it was one.
    fn check_stop_hold(&mut self, now: Instant) {
        if self.stop_hold.as_ref().is_some_and(|h| now.duration_since(h.at) >= STOP_SETTLE) {
            if let Some(h) = self.stop_hold.take() {
                self.local_stop(&h.text, h.hard, true);
            }
        }
    }

    /// A stop word: silence KRATOS, answer pending Live calls as cancelled,
    /// drop the session (a fresh one opens if the microphone stays open) and
    /// every queued turn, then let the host cancel the agent turn. Never
    /// consults a model; the word itself is never sent on as a request.
    fn local_stop(&mut self, heard: &str, hard: bool, notify_host: bool) {
        let t0 = Instant::now();
        self.interrupt_speech();
        if let Some(p) = &self.player {
            p.clear();
        }
        self.live_send(LinkIn::CancelTools);
        self.resume = None;
        self.close_live();
        self.forget_pending();
        if let Some(l) = self.listen.as_mut() {
            // what is left of the stop word is not the start of a request
            l.barge_until = None;
            l.vad.reset();
            l.preroll.clear();
            l.live_frames.clear();
        }
        self.turn = LiveTurn::default();
        self.pending_typed.clear();
        self.end_task();
        self.host.watch(None);
        self.request.clear();
        self.drop_gap_audio();
        self.utterance = None;
        self.utterance_queue.clear();
        self.transcript_queue.clear();
        if let Ok(mut s) = self.shared.lock() {
            s.fast = None;
            s.turn_calls.clear();
        }
        if notify_host {
            self.host.stop_now(heard, hard);
        }
        if !hard {
            self.bus.caption(Speaker::Kratos, "Stopped.", false);
        }
        if self.listen.as_ref().is_some_and(|l| l.one_turn) {
            self.stop_listening_now("stopped");
        } else if self.listen.is_some() {
            // continuous mode: reconnect shortly with a clean session
            self.reconnect_at = Some(Instant::now() + Duration::from_millis(250));
        }
        tracing::info!("stop reflex handled in {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
        self.voice_event("stopped".into());
    }

    /// Run the stop reflex when `text` is a stop word. True when it fired.
    fn stop_reflex(&mut self, text: &str) -> bool {
        match kratos_core::stop_command(text) {
            Some(word) => {
                self.local_stop(text.trim(), word == kratos_core::StopWord::Hard, true);
                true
            }
            None => false,
        }
    }

    /// Live route: once the utterance ended and its transcript settled, a
    /// direct command runs locally at once; the model's own call for it is
    /// answered from that run instead of running twice.
    fn check_fast(&mut self, now: Instant) {
        if !matches!(self.route, VoiceRoute::GeminiLive { .. }) || self.live.is_none() || self.turn.fast_tried || self.turn.typed.is_some()
        {
            return;
        }
        if self.turn.tool_used || self.turn.tools_running > 0 {
            // the model is already on it: a second "play/pause" would undo the first
            self.turn.fast_tried = true;
            return;
        }
        if self.stop_hold.is_some() {
            return;
        }
        let (Some(end), Some(last)) = (self.turn.speech_end, self.turn.last_user_at) else { return };
        if now.duration_since(last) < FAST_SETTLE {
            return;
        }
        self.turn.fast_tried = true;
        let text = self.turn.captions.user_text().trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(claim) = self.host.fast_path_claim(&text) else { return };
        // decided under one lock with the session thread: the call runs there or here
        if !self.shared.lock().is_ok_and(|mut s| s.claim_fast(claim, now)) {
            return;
        }
        let heard_ms = now.duration_since(end).as_secs_f64() * 1000.0;
        tracing::info!("fast path: action started {heard_ms:.0} ms after end of speech: {text}");
        let host = self.host.clone();
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new().name("kratos-fast-path".into()).spawn(move || {
            let reply = host.handle_utterance(&text);
            if let Ok(mut s) = shared.lock() {
                if let Some((_, _, result)) = s.fast.as_mut() {
                    *result = Some(reply);
                }
            }
        });
        if let Err(e) = spawned {
            if let Ok(mut s) = self.shared.lock() {
                s.fast = None;
            }
            self.report_error("Fast path failed", format!("cannot start the fast-path thread: {e}"));
        }
    }

    fn check_listen(&mut self, now: Instant) {
        // A microphone that opened but never delivers audio.
        if self.capture.is_some() && now.duration_since(self.last_chunk_at) > MIC_SILENT_DEVICE {
            self.capture = None;
            self.capture_failures += 1;
            let reopened = self.capture_failures <= 2 && self.open_capture().is_ok();
            if !reopened {
                self.mic_lost("Microphone silent", "the microphone stopped delivering audio".into());
                return;
            }
        }
        let Some(l) = &self.listen else { return };
        if l.one_turn && !l.heard_speech && !self.turn.in_progress() && now.duration_since(l.started) >= NO_SPEECH_TIMEOUT {
            self.stop_listening_now("standby · no speech heard");
            self.bus.caption(Speaker::Kratos, DIDNT_CATCH, false);
            self.enqueue_speech(DIDNT_CATCH.into());
        }
    }

    fn check_player(&mut self, now: Instant) {
        if let Some(p) = self.player.take_if(|p| p.has_failed()) {
            let why = p.failure();
            let (rest, rate) = p.into_unplayed();
            self.player_retry_at = None;
            let again = self.player_lost_at.replace(now).is_some_and(|t| now.duration_since(t) < Duration::from_secs(3));
            // the user switched devices: go on where the sound goes now
            if !again && self.open_speaker().is_ok() {
                tracing::info!("speaker changed ({why}); going on with the new one");
                if let Some(p) = self.player.as_ref().filter(|_| !rest.is_empty()) {
                    p.push(&rest, rate);
                    self.player_idle_since = None;
                }
                return;
            }
            self.report_error("Speaker lost", why);
            return;
        }
        let listen = self.listen.as_ref();
        let floor = listen.is_some_and(|l| l.vad.is_active() || l.barge_until.is_some_and(|t| now < t));
        let Some(p) = &self.player else { return };
        if self.ducked && !floor {
            // nobody took the floor after all
            p.duck(false);
            self.ducked = false;
        }
        let played = p.played();
        if !p.is_idle() {
            self.player_idle_since = None;
            if played != self.player_progress.0 {
                self.player_progress = (played, now);
            } else if now.duration_since(self.player_progress.1) > PLAYER_STALL {
                self.player = None;
                self.player_retry_at = None;
                self.report_error("Speaker stalled", "the output device stopped consuming audio; reopening it");
            }
            return;
        }
        self.player_progress = (played, now);
        let idle_since = *self.player_idle_since.get_or_insert(now);
        // hands-free: the speaker opens again when someone starts to talk
        let resting = listen.is_none_or(|l| !l.hearing(now));
        if now.duration_since(idle_since) > PLAYER_IDLE_CLOSE && self.tts_inflight == 0 && !self.turn.in_progress() && resting {
            self.player = None;
            self.player_idle_since = None;
        }
    }

    fn check_live(&mut self, now: Instant) {
        let live_route = matches!(self.route, VoiceRoute::GeminiLive { .. });
        let stopped = self.gate.mode() == SafetyMode::Stopped;
        let wanted = self.listen.is_some() || (!stopped && self.task_running() && self.reconnect_at.is_some());
        if live_route && wanted && self.live.is_none() && self.reconnect_at.is_none_or(|at| now >= at) {
            self.reconnect_at = None;
            self.open_live();
        }
        // Keep the warm session fresh: replace it while idle before the
        // server's connection limit closes it under the next utterance.
        if live_route
            && self.listen.is_some()
            && self.live.as_ref().is_some_and(|l| l.ready && !l.going_away)
            && !self.turn.in_progress()
            && !self.audio_active()
            && self.live_opened.is_some_and(|t| now.duration_since(t) >= LIVE_RECYCLE_AGE)
        {
            tracing::info!("voice link: recycling the idle Live session before its connection limit");
            self.recycle_live();
        }
        self.watch_task(now);
        self.keep_watch(now);
        if self.listen.is_none()
            && self.live.is_some()
            && !self.task_running()
            && !self.turn.in_progress()
            && !self.audio_active()
            && self.warm_until.is_none_or(|t| now >= t)
        {
            self.close_live();
            self.warm_until = None;
        }
        if self.turn.awaiting_reply && self.turn.unheard_until.is_some_and(|t| now >= t) {
            // a door or a cough: no words came of it, so no answer will
            self.turn.awaiting_reply = false;
            self.turn.reply_deadline = None;
            self.turn.unheard_until = None;
        }
        if self.turn.awaiting_reply && self.turn.reply_deadline.is_some_and(|d| now >= d) {
            self.turn.awaiting_reply = false;
            self.turn.reply_deadline = None;
            if std::mem::take(&mut self.turn.woken) {
                // nobody spoke: the screen is simply shown again
                self.host.missed_change();
            // with a task open the watchdog asks again instead
            } else if self.turn.tools_running == 0 && !self.turn.responding && !self.task_running() {
                self.report_error("No reply", "the voice model did not answer in time");
                self.bus.caption(Speaker::System, "No answer. Say it again.", false);
            }
        }
    }

    fn check_tts(&mut self, now: Instant) {
        if self.tts_inflight > 0 && now.duration_since(self.tts_activity) > TTS_STUCK {
            self.tts_inflight = 0;
            self.tts_tx = None;
            // whatever the stuck thread still delivers is too late to be spoken
            self.gen.fetch_add(1, Ordering::SeqCst);
            self.report_error("Speech synthesis stalled", "no audio came back; the synthesizer was restarted");
        }
    }

    // ----- live spectra --------------------------------------------------------

    /// Publish both spectra at ~60 Hz while audio moves and let them release
    /// to zero afterwards; a resting spectrum costs nothing per tick.
    fn update_spectra(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.spectra.last_frame);
        if elapsed < SPECTRUM_PERIOD {
            return;
        }
        self.spectra.last_frame = now;
        let dt = elapsed.as_secs_f32();
        let hearing = self.listen.is_some() && now.duration_since(self.spectra.last_input) < SPECTRUM_STALE;
        if let Some(bands) = self.spectra.input.frame(hearing, dt) {
            self.bus.levels.set_input_spectrum(bands);
        }
        // Speech is analysed as the device plays it (the lock-free tap), not
        // as it is queued, so the bars move with the voice the user hears.
        let speaking = self.audio_active();
        let playing = match self.player.as_ref().filter(|_| speaking) {
            Some(player) => {
                self.spectra.output.set_rate(player.sample_rate);
                let total = player.recent(&mut self.spectra.tap);
                if total != self.spectra.tap_total {
                    self.spectra.tap_total = total;
                    self.spectra.output.push(&self.spectra.tap);
                }
                true
            }
            None => false,
        };
        if let Some(bands) = self.spectra.output.frame(playing, dt) {
            self.bus.levels.set_output_spectrum(bands);
        }
    }

    // ----- typed turns ---------------------------------------------------------

    /// Put a typed directive into the open Live session, or let the host
    /// answer it when no session can take it.
    fn live_text(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() || self.stop_reflex(&text) {
            return;
        }
        let session = matches!(self.route, VoiceRoute::GeminiLive { .. }) && self.live.is_some() && self.gate.mode() != SafetyMode::Stopped;
        if !session {
            self.answer_typed(text);
            return;
        }
        if self.listens_only {
            // the model in this session only listens: the host answers, aloud
            self.interrupt_speech();
            self.answer_typed(text);
            return;
        }
        // Typing over KRATOS cuts the current answer off, like a spoken barge-in.
        let talked_over = self.turn.responding;
        self.interrupt_speech();
        if talked_over {
            // The server closes the answer in progress (`interrupted` or
            // `turnComplete`) before it answers the typed turn.
            self.pending_typed.push_back(text.clone());
        } else {
            self.begin_typed_turn(text.clone());
            // "carry on": the model needs what the task was, not those two words
            if self.resume_stored_task() {
                return;
            }
        }
        self.live_send(LinkIn::Text(text));
    }

    /// A typed Live turn: caption and log it now (no transcription will echo
    /// it back) and wait for the model's answer.
    fn begin_typed_turn(&mut self, text: String) {
        self.turn.captions.push(TranscriptSource::User, &format!(" {text}"));
        self.bus.caption(Speaker::User, text.clone(), false);
        self.bus.feed(FeedKind::Command, "LIVE", truncate(&text, 200), None, None);
        self.heard(text.clone());
        self.turn.typed = Some(text);
        self.turn.awaiting_reply = true;
        self.turn.reply_deadline = Some(Instant::now() + REPLY_WAIT);
        self.voice_event("typed into the voice link".into());
    }

    /// Answer a typed directive through the host (spoken when it returns).
    fn answer_typed(&mut self, text: String) {
        let host = self.host.clone();
        let tx = self.tx.clone();
        let gen = self.gen.load(Ordering::SeqCst);
        let spawned = std::thread::Builder::new().name("kratos-voice-turn".into()).spawn(move || {
            let reply = host.handle_typed(&text);
            let _ = tx.send(Msg::TypedAnswered { gen, reply });
        });
        match spawned {
            Ok(_) => self.typed_inflight += 1,
            Err(e) => self.report_error("Voice turn failed", format!("cannot start the turn thread: {e}")),
        }
    }

    fn on_typed_answered(&mut self, gen: u64, reply: String) {
        self.typed_inflight = self.typed_inflight.saturating_sub(1);
        self.status.turns.fetch_add(1, Ordering::SeqCst);
        if gen == self.gen.load(Ordering::SeqCst) && !reply.trim().is_empty() {
            // replies are spoken short whatever the model wrote; the HUD keeps the full text
            self.enqueue_speech(kratos_core::persona::spoken(&reply));
        }
    }

    // ----- microphone ----------------------------------------------------------

    fn open_capture(&mut self) -> Result<(), String> {
        self.frame_buf.clear();
        self.last_chunk_at = Instant::now();
        if is_test_mic(self.s.input_device.as_deref()) {
            return Ok(());
        }
        let capture = audio::open_capture(self.s.input_device.as_deref(), self.s.strict_devices).map_err(mic_hint)?;
        self.capture_since = Instant::now();
        self.device_note("microphone", capture.missing.clone());
        self.downsampler = Some(Downsampler::new(capture.sample_rate, STREAM_RATE));
        self.capture = Some(capture);
        Ok(())
    }

    /// Say once that a configured device is not there; it is used again as
    /// soon as a stream opens while it is connected.
    fn device_note(&mut self, kind: &str, missing: Option<String>) {
        let Some(name) = missing else {
            self.device_told.retain(|k| !k.starts_with(kind));
            return;
        };
        if self.device_told.insert(format!("{kind}|{name}")) {
            self.bus.toast(ToastLevel::Info, format!("{name} is not connected. Using the default {kind}."));
        }
    }

    /// The microphone (or the recognizer) went away. A push-to-talk turn ends
    /// with the reason; hands-free listening stays on and tries again.
    fn mic_lost(&mut self, title: &str, why: String) {
        if self.listen.as_ref().is_none_or(|l| l.one_turn) {
            self.report_error(title, why);
            self.bus.health(IssueSource::Voice, vec![Issue::MicBlocked]);
            self.stop_listening_now("microphone lost");
            return;
        }
        self.capture = None;
        self.frame_buf.clear();
        self.bus.levels.set_input(0.0);
        let pause = MIC_RETRY[(self.mic_tries as usize).min(MIC_RETRY.len() - 1)];
        self.mic_tries = self.mic_tries.saturating_add(1);
        self.mic_retry = Some(Instant::now() + pause);
        // a blip is over before anyone notices; say so when it is not
        if self.mic_tries == 2 {
            self.report_error("Waiting for the microphone", why);
            self.bus.health(IssueSource::Voice, vec![Issue::MicBlocked]);
        } else {
            tracing::warn!("{title} ({why}); trying again in {} ms", pause.as_millis());
            self.voice_event("waiting for the microphone".into());
        }
    }

    fn check_mic_retry(&mut self, now: Instant) {
        if self.mic_retry.is_none_or(|at| now < at) {
            return;
        }
        self.mic_retry = None;
        if self.listen.is_none() {
            return;
        }
        let opened = if self.capture.is_some() { Ok(()) } else { self.open_capture() };
        if matches!(self.route, VoiceRoute::SystemStt { .. }) {
            // the recognizer opens the microphone itself; the capture only drives the meters
            if self.system_stt.is_none() && !self.start_system_stt() {
                self.stop_listening_now("speech recognition unavailable");
            }
            return;
        }
        match opened {
            Ok(()) => {
                self.capture_failures = 0;
                self.bus.health(IssueSource::Voice, Vec::new());
                self.voice_event("listening".into());
            }
            Err(e) => self.mic_lost("Microphone lost", e),
        }
    }

    fn stop_capture(&mut self) {
        self.capture = None;
        // dropping the guard stops the platform recognizer
        self.system_stt = None;
        self.frame_buf.clear();
        self.bus.levels.set_input(0.0);
    }

    fn drain_capture(&mut self, now: Instant) {
        let Some(capture) = &self.capture else { return };
        if capture.has_failed() {
            let why = capture.failure();
            self.capture = None;
            self.capture_failures += 1;
            if self.capture_failures <= 2 && self.open_capture().is_ok() {
                return;
            }
            if matches!(self.route, VoiceRoute::SystemStt { .. }) && self.system_stt.is_some() {
                // only the meters are lost
                self.mic_retry = Some(now + MIC_RETRY[3]);
            } else {
                self.mic_lost("Microphone lost", why);
            }
            return;
        }
        let mut chunks = Vec::new();
        while chunks.len() < 64 {
            match capture.try_next_chunk() {
                Some(chunk) => chunks.push(chunk),
                None => break,
            }
        }
        if chunks.is_empty() {
            return;
        }
        self.last_chunk_at = now;
        if self.capture_failures > 0 && now.duration_since(self.capture_since) >= MIC_HEALTHY {
            self.capture_failures = 0;
            self.mic_tries = 0;
        }
        for (rate, data) in chunks {
            self.bus.levels.set_input(audio::meter(&data));
            self.spectra.capture(rate, &data, now);
            if self.downsampler.as_ref().is_none_or(|ds| ds.from_rate() != rate) {
                self.downsampler = Some(Downsampler::new(rate, STREAM_RATE));
            }
            let resampled = match self.downsampler.as_mut() {
                Some(ds) => ds.process(&data),
                None => data,
            };
            self.frame_buf.extend_from_slice(&resampled);
        }
        self.process_frames();
    }

    fn process_frames(&mut self) {
        while self.frame_buf.len() >= FRAME && self.listen.is_some() {
            let frame: Vec<f32> = self.frame_buf.drain(..FRAME).collect();
            self.on_frame(frame);
        }
        if self.listen.is_none() {
            if self.wake_listening() {
                self.wake_feed();
            } else {
                self.frame_buf.clear();
            }
        }
    }

    fn on_frame(&mut self, frame: Vec<f32>) {
        let speaking = self.audio_active();
        let mic = audio::meter(&frame);
        let output = self.player.as_ref().map(|p| rms_meter(p.level())).unwrap_or(0.0);
        let decision = self.echo.admit(speaking, mic, output);
        if decision == EchoDecision::Mute {
            // the first syllable of an interruption is muted before it is recognised as one
            self.echo_roll.extend(frame.iter().copied());
            let excess = self.echo_roll.len().saturating_sub(BARGE_PREROLL);
            self.echo_roll.drain(..excess);
        }
        let roll: Vec<f32> = if decision == EchoDecision::Mute { Vec::new() } else { self.echo_roll.drain(..).collect() };
        match self.route {
            VoiceRoute::GeminiLive { .. } => {
                let now = Instant::now();
                if decision == EchoDecision::BargeIn {
                    self.barged_in();
                }
                // once the user has the floor the detector follows them, so the
                // interruption ends like any other utterance
                let follow = !speaking || self.echo.is_open();
                let Some(l) = self.listen.as_mut() else { return };
                let event = if follow { l.vad.push(&frame) } else { VadEvent::Silence };
                let mut turn_over = false;
                match event {
                    VadEvent::SpeechStart | VadEvent::Speech => {
                        l.heard_speech = true;
                        l.last_speech = Some(now);
                        if event == VadEvent::SpeechStart && !l.one_turn {
                            self.want_player = true;
                            if !self.turn.tool_used && self.turn.tools_running == 0 {
                                // still talking: the last pause was not the end of the request
                                self.turn.awaiting_reply = false;
                                self.turn.reply_deadline = None;
                                self.turn.unheard_until = None;
                            }
                            if let Some(lock) = self.voice_lock.as_mut().filter(|_| l.barge_until.is_none()) {
                                lock.reset();
                            }
                        }
                    }
                    VadEvent::SpeechEnd => {
                        turn_over = !l.one_turn;
                        l.barge_until = None;
                    }
                    VadEvent::Silence => {}
                }
                if decision == EchoDecision::BargeIn || (speaking && decision == EchoDecision::Pass && l.barge_until.is_some()) {
                    l.heard_speech = true;
                    l.last_speech = Some(now);
                    l.barge_until = Some(now + HEARING_HOLD);
                }
                if l.barge_until.is_some_and(|t| now >= t) {
                    // too short for the detector to have opened: it ends with its window
                    l.barge_until = None;
                    turn_over |= !l.one_turn && !l.vad.is_active();
                }
                if decision == EchoDecision::BargeIn && !l.one_turn {
                    l.preroll.clear();
                    l.preroll.extend(roll);
                }
                let muted = decision == EchoDecision::Mute;
                // Continuous mode sends audio only around real speech: silence and
                // background noise never reach the model.
                let open = l.one_turn || l.vad.is_active() || turn_over || l.barge_until.is_some_and(|t| now < t);
                if !open {
                    if !muted {
                        l.preroll.extend(frame.iter().copied());
                        let excess = l.preroll.len().saturating_sub(LIVE_PREROLL);
                        l.preroll.drain(..excess);
                    }
                    return;
                }
                if let Some(lock) = self.voice_lock.as_mut().filter(|g| g.applies(l.one_turn)) {
                    // voice lock: held here until the owner is verified, dropped otherwise
                    let mut incoming: Vec<f32> = l.preroll.drain(..).collect();
                    if muted {
                        incoming.extend(std::iter::repeat_n(0.0f32, frame.len()));
                    } else {
                        incoming.extend_from_slice(&frame);
                    }
                    let mut verdict = lock.admit(&incoming, &mut l.live_frames);
                    if turn_over {
                        verdict = lock.end(&mut l.live_frames);
                    }
                    if verdict == Verdict::Reject {
                        lock.notice(&self.bus);
                    }
                    if verdict != Verdict::Accept {
                        return;
                    }
                } else {
                    if !l.preroll.is_empty() {
                        let preroll: Vec<f32> = l.preroll.drain(..).collect();
                        l.live_frames.extend(preroll);
                    }
                    if muted {
                        l.live_frames.extend(std::iter::repeat_n(0.0f32, frame.len()));
                    } else {
                        l.live_frames.extend_from_slice(&frame);
                    }
                }
                if l.live_frames.len() >= FRAME * LIVE_SEND_FRAMES || turn_over {
                    let pcm = pcm16le_bytes(&l.live_frames);
                    l.live_frames.clear();
                    self.live_send(LinkIn::Audio(pcm));
                }
                if turn_over {
                    // the utterance ended: tell the model the stream paused so it answers now
                    self.live_send(LinkIn::StreamEnd);
                    self.turn.speech_end = Some(now);
                    kratos_core::latency::heard(now);
                    self.turn.latency_logged = false;
                    // an answer is due; without a transcript it was only noise
                    self.turn.awaiting_reply = true;
                    self.turn.reply_deadline = Some(now + SPOKEN_REPLY_WAIT);
                    self.turn.unheard_until = self.turn.last_user_at.is_none().then(|| now + UNHEARD_WAIT);
                }
            }
            VoiceRoute::LocalStt { .. } => {
                match decision {
                    EchoDecision::Mute => return,
                    EchoDecision::BargeIn => self.interrupt_speech(),
                    EchoDecision::Pass => {}
                }
                let mut heard = if decision == EchoDecision::BargeIn { roll } else { Vec::new() };
                heard.extend_from_slice(&frame);
                for event in self.segmenter.push(&heard) {
                    match event {
                        SegmentEvent::SpeechStarted => {
                            self.want_player = true;
                            if let Some(l) = self.listen.as_mut() {
                                l.heard_speech = true;
                            }
                            self.voice_event("hearing you".into());
                        }
                        SegmentEvent::Utterance(samples) => {
                            if self.owner_spoke(&samples) {
                                self.on_utterance(samples);
                            }
                        }
                    }
                }
                if self.segmenter.is_active() {
                    if let Some(l) = self.listen.as_mut() {
                        l.last_speech = Some(Instant::now());
                    }
                }
            }
            VoiceRoute::SystemStt { .. } => {
                // the platform recognizer listens on its own; the capture only drives the
                // meters, lets the user talk over KRATOS and tells the voice lock who spoke
                if let Some(lock) = self.voice_lock.as_mut().filter(|_| decision != EchoDecision::Mute) {
                    lock.observe(&frame, Instant::now());
                }
                if decision == EchoDecision::BargeIn {
                    self.interrupt_speech();
                }
            }
            VoiceRoute::Unavailable { .. } => {}
        }
    }

    /// The user talks over KRATOS on the Live route. Speech from the synthesis
    /// chain stops here (the service does not know about it, so it will never
    /// report an interruption); a Live answer goes quiet until it does.
    fn barged_in(&mut self) {
        if let Some(lock) = self.voice_lock.as_mut().filter(|_| self.listen.as_ref().is_some_and(|l| !l.one_turn)) {
            // an interruption is a new utterance: the last verdict does not cover it
            lock.reset();
        }
        if self.tts_inflight > 0 || self.synth_audio {
            self.gen.fetch_add(1, Ordering::SeqCst);
            if let Some(p) = &self.player {
                p.clear();
            }
            self.synth_audio = false;
            self.speech_started = self.turn.responding && !self.turn.muted;
        } else if let Some(p) = &self.player {
            p.duck(true);
            self.ducked = true;
        }
    }

    fn listen_start(&mut self) {
        if self.gate.mode() == SafetyMode::Stopped {
            self.report_error("Voice input blocked", "the hard stop is on; press Resume, or type resume");
            return;
        }
        if let VoiceRoute::Unavailable { reason } = &self.route {
            let reason = reason.clone();
            self.report_error("Voice input unavailable", reason);
            return;
        }
        if let Some(l) = self.listen.as_mut() {
            l.started = Instant::now();
            return;
        }
        // Talking over KRATOS cuts it off.
        self.interrupt_speech();
        if let Some(d) = self.system_drain.take() {
            // pressed again before the last sentence was finished
            self.submit_drained(d.partial, d.owner);
        }
        let system = matches!(self.route, VoiceRoute::SystemStt { .. });
        // the wake word spotter's microphone stays open for the turn it started
        let opened = if self.capture.is_some() { Ok(()) } else { self.open_capture() };
        if let Err(e) = opened {
            if !system {
                self.report_error("Microphone unavailable", e);
                self.bus.health(IssueSource::Voice, vec![Issue::MicBlocked]);
                return;
            }
            // the platform recognizer opens the microphone itself; only the meters are lost
            self.capture = None;
        }
        if system && !self.start_system_stt() {
            self.stop_capture();
            return;
        }
        self.capture_failures = 0;
        self.bus.health(IssueSource::Voice, Vec::new());
        self.mic_tries = 0;
        self.mic_retry = None;
        self.echo_roll.clear();
        self.warm_player();
        if let Some(lock) = self.voice_lock.as_mut() {
            lock.reset();
        }
        self.listen = Some(ListenState::new(!self.s.continuous, self.s.patience_ms));
        self.echo = EchoGuard::new(self.s.barge_in);
        self.segmenter.reset();
        self.warm_until = None;
        if matches!(self.route, VoiceRoute::GeminiLive { .. }) && self.live.as_ref().is_none_or(|l| l.going_away) {
            self.close_live();
            self.reconnect.reset();
            self.reconnect_at = None;
            self.open_live();
        }
        self.voice_event("listening".into());
    }

    fn listen_stop(&mut self) {
        let Some(mut l) = self.listen.take() else { return };
        match self.route {
            VoiceRoute::GeminiLive { .. } => {
                if let Some(lock) = self.voice_lock.as_mut().filter(|g| g.applies(l.one_turn)) {
                    // settle the utterance in progress: verified audio still held goes out now
                    if lock.end(&mut l.live_frames) == Verdict::Reject && l.heard_speech {
                        l.heard_speech = false;
                        lock.notice(&self.bus);
                    }
                }
                if !l.live_frames.is_empty() {
                    let pcm = pcm16le_bytes(&l.live_frames);
                    l.live_frames.clear();
                    self.live_send(LinkIn::Audio(pcm));
                }
                if l.heard_speech && self.live.is_some() && !self.turn.responding {
                    self.live_send(LinkIn::StreamEnd);
                    self.turn.speech_end = Some(Instant::now());
                    kratos_core::latency::heard(Instant::now());
                    self.turn.awaiting_reply = true;
                    self.turn.reply_deadline = Some(Instant::now() + REPLY_WAIT);
                } else if l.heard_speech && self.live.is_none() {
                    // released between two sessions: nobody can answer it
                    self.bus.caption(Speaker::Kratos, DIDNT_CATCH, false);
                }
            }
            VoiceRoute::LocalStt { .. } => {
                if let Some(samples) = self.segmenter.flush() {
                    let one_turn = l.one_turn;
                    if self.owner_spoke_in(&samples, one_turn) {
                        self.submit_utterance(samples);
                    }
                }
            }
            VoiceRoute::SystemStt { .. } => {
                // the recognizer reports a sentence only after a pause: wait for it, or use what it had so far
                let now = Instant::now();
                let mut owner = true;
                if let Some(lock) = self.voice_lock.as_mut().filter(|g| g.applies(l.one_turn)) {
                    lock.settle(now);
                    owner = lock.recognized_ok(now) && (self.capture.is_some() || is_test_mic(self.s.input_device.as_deref()));
                }
                let partial = std::mem::take(&mut self.system_partial);
                let tell = l.one_turn && now.duration_since(l.started) > Duration::from_millis(600);
                let drain = self.system_stt.is_some().then(|| SystemDrain { until: now + SYSTEM_DRAIN, partial, owner, tell });
                self.stop_listening_now("standby");
                self.system_drain = drain;
                return;
            }
            VoiceRoute::Unavailable { .. } => {}
        }
        self.stop_listening_now("standby");
    }

    /// Close the microphone (no route-specific flushing).
    fn stop_listening_now(&mut self, detail: &str) {
        let was_listening = self.listen.take().is_some();
        self.stop_capture();
        self.mic_retry = None;
        self.segmenter.reset();
        self.drop_gap_audio();
        if self.live.is_some() {
            self.warm_until = Some(Instant::now() + WARM_SESSION);
        }
        self.reconnect_at = None;
        if was_listening || detail != "standby" {
            self.voice_event(detail.to_string());
        }
    }

    // ----- local STT ---------------------------------------------------------

    // ----- voice lock ----------------------------------------------------------

    /// Voice lock check for a finished utterance on the listening session in progress.
    fn owner_spoke(&mut self, samples: &[f32]) -> bool {
        let one_turn = self.listen.as_ref().is_some_and(|l| l.one_turn);
        self.owner_spoke_in(samples, one_turn)
    }

    /// Voice lock check for a finished utterance (`true` when the lock is off or exempt).
    fn owner_spoke_in(&mut self, samples: &[f32], one_turn: bool) -> bool {
        let Some(lock) = self.voice_lock.as_mut().filter(|g| g.applies(one_turn)) else { return true };
        if lock.verify(samples) == Verdict::Accept {
            return true;
        }
        lock.notice(&self.bus);
        false
    }

    /// Voice lock check for a phrase from the platform recognizer (`final_text`
    /// = a finished phrase, which is refused with a notice; partials are just hidden).
    fn recognizer_owner(&mut self, final_text: bool) -> bool {
        let one_turn = self.listen.as_ref().is_some_and(|l| l.one_turn);
        let Some(lock) = self.voice_lock.as_mut().filter(|g| g.applies(one_turn)) else { return true };
        if !final_text {
            return lock.partial_ok();
        }
        // without the microphone stream nothing can be verified: fail closed
        if lock.recognized_ok(Instant::now()) && (self.capture.is_some() || is_test_mic(self.s.input_device.as_deref())) {
            return true;
        }
        lock.notice(&self.bus);
        false
    }

    fn on_utterance(&mut self, samples: Vec<f32>) {
        let one_turn = self.listen.as_ref().is_some_and(|l| l.one_turn);
        self.submit_utterance(samples);
        if one_turn {
            self.stop_listening_now("transcribing");
        }
    }

    fn submit_utterance(&mut self, samples: Vec<f32>) {
        kratos_core::latency::heard(Instant::now());
        if let Some(job) = self.utterance {
            if job.answering && self.side_transcripts.len() < 2 {
                // read it now although its turn comes later: it may be "stop"
                self.next_utterance += 1;
                if self.transcribe(self.next_utterance, samples) {
                    self.side_transcripts.insert(self.next_utterance);
                }
                return;
            }
            if self.utterance_queue.len() >= 2 {
                self.utterance_queue.pop_front();
            }
            self.utterance_queue.push_back(samples);
            return;
        }
        self.next_utterance += 1;
        let id = self.next_utterance;
        self.utterance = Some(UtteranceJob { id, gen: self.gen.load(Ordering::SeqCst), answering: false });
        if !self.transcribe(id, samples) {
            self.utterance = None;
        }
    }

    /// Transcribe on a thread of its own. False when it could not start (reported).
    fn transcribe(&mut self, id: u64, samples: Vec<f32>) -> bool {
        let (url, model, key) = (self.s.whisper_url.clone(), self.s.whisper_model.clone(), self.s.whisper_key.clone());
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new().name("kratos-stt".into()).spawn(move || {
            let wav = dsp::encode_wav(&samples, STREAM_RATE);
            let result = speech::whisper_transcribe(wav, &url, &model, &key);
            let _ = tx.send(Msg::Transcribed { id, result });
        });
        if let Err(e) = spawned {
            self.report_error("Transcription unavailable", format!("cannot start the transcription thread: {e}"));
            return false;
        }
        true
    }

    // ----- waiting for a Whisper server on this PC -------------------------------

    /// Ask the server whether it is there, only while it is not.
    fn check_whisper(&mut self, now: Instant) {
        if !self.whisper.waiting || self.whisper.probing || now < self.whisper.next {
            return;
        }
        let (url, tx) = (self.s.whisper_url.clone(), self.tx.clone());
        let spawned = std::thread::Builder::new().name("kratos-stt-probe".into()).spawn(move || {
            let _ = tx.send(Msg::WhisperProbe(whisper_reachable(&url, Duration::from_millis(300))));
        });
        self.whisper.probing = spawned.is_ok();
        self.whisper.next = now + Duration::from_secs(5);
    }

    fn on_whisper_probe(&mut self, up: bool) {
        let now = Instant::now();
        self.whisper.probing = false;
        if !self.whisper.waiting {
            return;
        }
        if self.listen.as_ref().is_some_and(|l| l.one_turn) {
            // never change the route under someone who is talking
            self.whisper.next = now + Duration::from_secs(1);
            return;
        }
        if up {
            self.whisper.waiting = false;
            self.whisper.tries = 0;
            self.whisper.failures = 0;
            if let Some(home) = self.whisper.home.take() {
                self.switch_route(home);
            }
            self.bus.feed(FeedKind::Voice, "Whisper server is up", "Speech is transcribed on this PC.", Some(true), None);
            self.voice_event("ready".into());
            return;
        }
        self.whisper.tries = self.whisper.tries.saturating_add(1);
        self.whisper.next = now + Duration::from_secs(5 * u64::from(self.whisper.tries.min(6)));
        if self.whisper.tries > 1 {
            return;
        }
        match self.s.fallback_route.clone() {
            Some(other) if self.whisper.home.is_none() => {
                self.whisper.home = Some(self.route.clone());
                let detail = format!("nothing answers at {}; listening with {} until it does", self.s.whisper_url, describe_route(&other));
                self.switch_route(other);
                self.report_error("Whisper server is down", detail);
            }
            _ => {
                let detail =
                    format!("nothing answers at {}. Speech stays on this PC and works as soon as the server runs", self.s.whisper_url);
                self.bus.toast(ToastLevel::Warning, format!("{WHISPER_WAITING}."));
                self.report_error(WHISPER_WAITING, detail);
            }
        }
    }

    /// Two transcriptions in a row failed: see whether the server is gone.
    fn whisper_failed(&mut self) {
        self.whisper.failures += 1;
        if self.whisper.failures >= 2 && !self.whisper.waiting && is_local_url(&self.s.whisper_url) {
            self.whisper.waiting = true;
            self.whisper.tries = 0;
            self.whisper.next = Instant::now();
        }
    }

    fn switch_route(&mut self, route: VoiceRoute) {
        let hands_free = self.listen.as_ref().is_some_and(|l| !l.one_turn);
        if self.listen.is_some() {
            self.stop_listening_now("switching the speech route");
        }
        self.route_label = describe_route(&route);
        self.route = route;
        if let Ok(mut label) = self.status.route.lock() {
            label.clone_from(&self.route_label);
        }
        if hands_free {
            self.listen_start();
        }
    }

    fn next_queued_utterance(&mut self) {
        if self.utterance.is_none() {
            if let Some(samples) = self.utterance_queue.pop_front() {
                self.submit_utterance(samples);
            } else if let Some(text) = self.transcript_queue.pop_front() {
                self.submit_transcript(text);
            }
        }
    }

    /// Run the agent turn for transcribed text on its own thread.
    fn answer_text(&mut self, job: UtteranceJob, text: String) {
        if let Some(current) = self.utterance.as_mut() {
            current.answering = true;
        }
        let host = self.host.clone();
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new().name("kratos-voice-turn".into()).spawn(move || {
            let reply = host.handle_utterance(&text);
            let _ = tx.send(Msg::Answered { id: job.id, reply });
        });
        if let Err(e) = spawned {
            self.utterance = None;
            self.report_error("Voice turn failed", format!("cannot start the turn thread: {e}"));
            self.next_queued_utterance();
        }
    }

    // ----- platform speech recognizer -------------------------------------------

    /// Start a recognition session for this listening session. False when the
    /// platform refused (the reason was reported).
    fn start_system_stt(&mut self) -> bool {
        self.system_session += 1;
        self.system_partial.clear();
        self.system_ready_at = None;
        let session = self.system_session;
        let tx = self.tx.clone();
        let sink: SystemSttSink = Box::new(move |event| {
            let _ = tx.send(Msg::System { session, event });
        });
        match self.host.start_system_stt(&self.s.language, sink) {
            Ok(guard) => {
                self.system_stt = Some(guard);
                true
            }
            Err(e) => {
                self.system_failed(e);
                false
            }
        }
    }

    fn system_failed(&mut self, detail: String) {
        self.bus.toast(ToastLevel::Warning, detail.clone());
        self.report_error("Speech recognition unavailable", detail);
    }

    /// A recognized utterance: answer it now, or after the turn in progress.
    fn submit_transcript(&mut self, text: String) {
        if self.utterance.is_some() {
            if self.transcript_queue.len() >= 2 {
                self.transcript_queue.pop_front();
            }
            self.transcript_queue.push_back(text);
            return;
        }
        self.next_utterance += 1;
        let job = UtteranceJob { id: self.next_utterance, gen: self.gen.load(Ordering::SeqCst), answering: true };
        self.utterance = Some(job);
        self.answer_text(job, text);
    }

    fn on_system(&mut self, event: SystemSttEvent) {
        match event {
            SystemSttEvent::Ready => {
                let now = Instant::now();
                self.system_ready_at = Some(now);
                if let Some(l) = self.listen.as_mut().filter(|l| l.wake) {
                    // the recognizer could not hear what came right after the wake word
                    l.started = now;
                    self.bus.caption(Speaker::System, "Go ahead.", true);
                }
                self.voice_event("listening".into());
            }
            SystemSttEvent::Partial(text) => {
                // KRATOS's own voice coming back through the speakers is not the user
                if self.audio_active() || text.trim().is_empty() {
                    return;
                }
                self.mic_tries = 0;
                self.system_partial.clone_from(&text);
                if !self.recognizer_owner(false) {
                    return;
                }
                match self.stop_streaming(&text) {
                    StopStep::Stopped => return,
                    StopStep::Held => {}
                    StopStep::Clear => self.host.speculate(&text),
                }
                if let Some(l) = self.listen.as_mut() {
                    l.heard_speech = true;
                    l.last_speech = Some(Instant::now());
                }
                self.bus.caption(Speaker::User, tidy_caption(&text), true);
            }
            SystemSttEvent::Final(text) => {
                self.mic_tries = 0;
                self.system_partial.clear();
                if self.stop_reflex(&text) || self.audio_active() {
                    return;
                }
                self.release_stop_hold();
                kratos_core::latency::heard(Instant::now());
                let Some(text) = clean_transcript(&text) else { return };
                if !self.recognizer_owner(true) {
                    return;
                }
                let one_turn = match self.listen.as_mut() {
                    Some(l) => {
                        l.heard_speech = true;
                        l.one_turn
                    }
                    None => return,
                };
                self.submit_transcript(text);
                if one_turn {
                    self.stop_listening_now("thinking");
                }
            }
            SystemSttEvent::Lost(why) if self.listen.as_ref().is_some_and(|l| !l.one_turn) => {
                // hands-free: a passing problem never ends listening
                self.system_stt = None;
                if self.system_ready_at.is_some_and(|at| at.elapsed() > Duration::from_secs(10)) {
                    self.mic_tries = 0;
                }
                self.mic_lost("Speech recognition stopped", why);
            }
            SystemSttEvent::Lost(detail) | SystemSttEvent::Failed(detail) => {
                self.system_failed(detail);
                self.stop_listening_now("speech recognition unavailable");
            }
        }
    }

    /// The recognizer finishes the sentence the key was released on.
    fn on_drained(&mut self, event: SystemSttEvent) {
        match event {
            SystemSttEvent::Ready => {}
            SystemSttEvent::Partial(text) => {
                if !text.trim().is_empty() && self.stop_streaming(&text) != StopStep::Stopped {
                    if let Some(d) = self.system_drain.as_mut() {
                        d.partial = text;
                    }
                }
            }
            SystemSttEvent::Final(text) => {
                if let Some(d) = self.system_drain.take() {
                    self.submit_drained(text, d.owner);
                }
            }
            SystemSttEvent::Lost(_) | SystemSttEvent::Failed(_) => self.end_drain(),
        }
    }

    fn check_drain(&mut self, now: Instant) {
        if self.system_drain.as_ref().is_some_and(|d| now >= d.until) {
            self.end_drain();
        }
    }

    /// No result came: the last hypothesis is the sentence.
    fn end_drain(&mut self) {
        let Some(d) = self.system_drain.take() else { return };
        if d.partial.trim().is_empty() {
            if d.tell {
                self.bus.caption(Speaker::Kratos, DIDNT_CATCH, false);
            }
            return;
        }
        self.submit_drained(d.partial, d.owner);
    }

    fn submit_drained(&mut self, text: String, owner: bool) {
        if self.stop_reflex(&text) {
            return;
        }
        self.release_stop_hold();
        let Some(text) = clean_transcript(&text) else { return };
        if !owner {
            if let Some(lock) = self.voice_lock.as_mut() {
                lock.notice(&self.bus);
            }
            return;
        }
        kratos_core::latency::heard(Instant::now());
        self.submit_transcript(text);
    }

    fn on_transcribed(&mut self, id: u64, result: Result<String, String>) {
        match &result {
            Ok(_) => self.whisper.failures = 0,
            Err(_) => self.whisper_failed(),
        }
        if self.side_transcripts.remove(&id) {
            match result.map(|t| clean_transcript(&t)) {
                Ok(Some(text)) => {
                    if !self.stop_reflex(&text) {
                        self.submit_transcript(text);
                    }
                }
                Ok(None) => {}
                Err(e) => self.report_error("Transcription failed", stt_hint(&e, &self.s.whisper_url)),
            }
            return;
        }
        let Some(job) = self.utterance.filter(|j| j.id == id) else { return };
        match result.map(|t| clean_transcript(&t)) {
            Ok(Some(text)) if kratos_core::stop_command(&text).is_some() => {
                self.utterance = None;
                self.stop_reflex(&text);
                self.next_queued_utterance();
            }
            Ok(Some(text)) => self.answer_text(job, text),
            Ok(None) => {
                self.utterance = None;
                if !self.s.continuous {
                    self.bus.caption(Speaker::Kratos, DIDNT_CATCH, false);
                    self.enqueue_speech(DIDNT_CATCH.into());
                }
                self.next_queued_utterance();
            }
            Err(e) => {
                self.utterance = None;
                let detail = stt_hint(&e, &self.s.whisper_url);
                self.report_error("Transcription failed", detail);
                self.next_queued_utterance();
            }
        }
    }

    fn on_answered(&mut self, id: u64, reply: String) {
        let Some(job) = self.utterance.take_if(|j| j.id == id) else { return };
        self.status.turns.fetch_add(1, Ordering::SeqCst);
        if job.gen == self.gen.load(Ordering::SeqCst) && !reply.trim().is_empty() {
            self.enqueue_speech(kratos_core::persona::spoken(&reply));
        }
        self.next_queued_utterance();
    }

    // ----- speech ------------------------------------------------------------

    fn ensure_tts(&mut self) -> Option<Sender<TtsJob>> {
        if self.tts_tx.is_none() {
            let (tx, rx) = mpsc::channel::<TtsJob>();
            let out = self.tx.clone();
            let host = self.host.clone();
            let settings = self.s.clone();
            let gen = self.gen.clone();
            self.tts_worker += 1;
            let id = self.tts_worker;
            match std::thread::Builder::new().name("kratos-voice-tts".into()).spawn(move || tts_worker(id, rx, out, host, settings, gen)) {
                Ok(_) => self.tts_tx = Some(tx),
                Err(e) => self.report_error("Speech synthesis unavailable", format!("cannot start the speech thread: {e}")),
            }
        }
        self.tts_tx.clone()
    }

    fn enqueue_speech(&mut self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let mut job = TtsJob { gen: self.gen.load(Ordering::SeqCst), text };
        for _ in 0..2 {
            let Some(tx) = self.ensure_tts() else { return };
            match tx.send(job) {
                Ok(()) => {
                    self.tts_inflight += 1;
                    self.tts_activity = Instant::now();
                    return;
                }
                Err(mpsc::SendError(back)) => {
                    // The synthesis thread died: start a fresh one and retry once.
                    job = back;
                    self.tts_tx = None;
                    self.tts_inflight = 0;
                }
            }
        }
    }

    fn on_speech(&mut self, out: SpeechOut) {
        match out {
            SpeechOut::Chunk { gen, samples, rate } => {
                if gen == self.gen.load(Ordering::SeqCst) {
                    self.tts_activity = Instant::now();
                    self.play(&samples, rate);
                    self.synth_audio = self.speech_started;
                }
            }
            SpeechOut::Done { worker, error } => {
                if worker != self.tts_worker {
                    return;
                }
                self.tts_activity = Instant::now();
                self.tts_inflight = self.tts_inflight.saturating_sub(1);
                if let Some(e) = error {
                    self.report_error("Speech synthesis failed", e);
                }
            }
        }
    }

    /// Stop talking now: newer generation, empty queue, and the rest of the
    /// current Live answer is dropped.
    fn interrupt_speech(&mut self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        if let Some(p) = &self.player {
            p.clear();
        }
        if self.turn.responding {
            self.turn.muted = true;
            self.turn.fx = None;
        }
        self.speech_started = false;
        self.synth_audio = false;
        self.ducked = false;
    }

    /// Open the speaker before the first reply and keep it running (it
    /// plays silence while idle), so the first syllable is never lost to a
    /// cold output device. Failures stay quiet here; playback reports them.
    fn warm_player(&mut self) {
        if self.player.is_some() || self.player_retry_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        if self.open_speaker().is_err() {
            self.player_retry_at = Some(Instant::now() + PLAYER_RETRY);
        }
    }

    fn open_speaker(&mut self) -> Result<(), String> {
        let p = audio::open_player(self.s.output_device.as_deref(), self.s.strict_devices)?;
        self.device_note("speaker", p.missing.clone());
        self.player_progress = (p.played(), Instant::now());
        self.player_idle_since = Some(Instant::now());
        self.player = Some(p);
        self.player_retry_at = None;
        self.ducked = false;
        Ok(())
    }

    fn ensure_player(&mut self) -> bool {
        if self.player.as_ref().is_some_and(|p| p.has_failed()) {
            self.check_player(Instant::now());
        }
        if self.player.is_some() {
            return true;
        }
        if self.player_retry_at.is_some_and(|at| Instant::now() < at) {
            return false;
        }
        match self.open_speaker() {
            Ok(()) => true,
            Err(e) => {
                self.player_retry_at = Some(Instant::now() + PLAYER_RETRY);
                self.report_error("Speaker unavailable", e);
                false
            }
        }
    }

    fn play(&mut self, samples: &[f32], rate: u32) {
        if samples.is_empty() || !self.ensure_player() {
            return;
        }
        if let Some(p) = &self.player {
            if p.is_idle() {
                self.player_progress = (p.played(), Instant::now());
            }
            p.push(samples, rate);
            self.speech_started = true;
            self.player_idle_since = None;
        }
    }

    // ----- Gemini Live -------------------------------------------------------

    fn open_live(&mut self) {
        let VoiceRoute::GeminiLive { model, voice } = self.route.clone() else { return };
        if self.s.live_key().is_none() {
            self.report_error("Voice link unavailable", "GEMINI_API_KEY is not set");
            self.stop_listening_now("voice link offline");
            return;
        }
        // a task to carry on is told in words: that takes a model that reads
        let told = std::mem::take(&mut self.text_next) || self.task.as_ref().is_some_and(|t| t.lost && t.running());
        let mut every = self.model_order(&model);
        every.push(omni::MODEL.to_string());
        let usable: Vec<String> =
            self.session_models(&model).iter().filter(|m| self.s.health.usable(m, chrono::Utc::now())).cloned().collect();
        let reads = told && usable.iter().any(|m| models::takes_text(m));
        let Some(first) = usable.iter().find(|m| !reads || models::takes_text(m)) else {
            self.refuse_used_up();
            return;
        };
        self.listens_only = !models::takes_text(first);
        let gap = self.link_closed.map_or(SESSION_GAP, |at| at.elapsed());
        self.next_session += 1;
        let id = self.next_session;
        let plan = LinkPlan {
            key: self.s.gemini_key.clone().unwrap_or_default(),
            qwen: self.s.qwen_key.clone().filter(|_| self.s.qwen_missing().is_none()).map(|k| (k, self.s.qwen_endpoint.clone())),
            configured_model: model,
            preferred_model: self.held_session().map(|(m, _)| m),
            demoted: self.demoted(),
            skip: every.iter().filter(|m| !usable.contains(m) || (reads && !models::takes_text(m))).cloned().collect(),
            settle: if self.listens_only { SESSION_GAP.saturating_sub(gap) } else { Duration::ZERO },
            voice,
            language: self.s.language.clone(),
            endpoint: self.s.live_endpoint.clone(),
            silence_ms: self.s.patience_ms,
            resume: self.held_session(),
        };
        match spawn_live_link(id, plan, self.host.clone(), self.tx.clone(), self.shared.clone()) {
            Ok(link) => {
                while let Some(msg) = self.gap_audio.pop_front() {
                    let _ = link.tx.send(msg);
                }
                self.gap_bytes = 0;
                self.live = Some(link);
                self.live_opened = Some(Instant::now());
                if self.listen.is_none() {
                    self.warm_until = Some(Instant::now() + WARM_SESSION);
                }
                self.voice_event("connecting voice link".into());
            }
            Err(e) => {
                self.report_error("Voice link failed", e);
                self.stop_listening_now("voice link offline");
            }
        }
    }

    fn close_live(&mut self) {
        if let Some(link) = self.live.take() {
            link.cancelled.store(true, Ordering::SeqCst);
            if self.listens_only && self.resume.is_none() {
                // nobody will join it again
                let _ = link.tx.send(LinkIn::Finish);
            }
            let _ = link.tx.send(LinkIn::Close);
            self.link_closed = Some(Instant::now());
        }
    }

    /// The model and handle of the last session while it can be carried on.
    fn held_session(&self) -> Option<(String, String)> {
        let (model, handle, at) = self.resume.as_ref()?;
        let VoiceRoute::GeminiLive { model: configured, .. } = &self.route else { return None };
        // a stand-in is left for the first choice once its talk is over
        let now = chrono::Utc::now();
        let first = self.s.with_key(model_order(None, configured, &self.demoted())).into_iter().find(|m| self.s.health.usable(m, now));
        let keep = if first.is_none_or(|f| f == *model) { HANDLE_TTL } else { WARM_SESSION };
        (at.elapsed() < keep).then(|| (model.clone(), handle.clone()))
    }

    fn demoted(&self) -> Vec<String> {
        self.strikes.iter().filter(|(_, n)| **n >= 2).map(|(m, _)| m.clone()).collect()
    }

    fn model_order(&self, configured: &str) -> Vec<String> {
        model_order(self.held_session().as_ref().map(|(m, _)| m.as_str()), configured, &self.demoted())
    }

    /// Every model a session could be opened with, best first.
    fn session_models(&self, configured: &str) -> Vec<String> {
        self.s.with_key(self.model_order(configured))
    }

    fn model_left(&self) -> bool {
        let VoiceRoute::GeminiLive { model, .. } = &self.route else { return false };
        self.session_models(model).iter().any(|m| self.s.health.usable(m, chrono::Utc::now()))
    }

    /// Every live model is used up: say so once, and when it is back. The task
    /// stays stored for "carry on".
    fn refuse_used_up(&mut self) {
        let VoiceRoute::GeminiLive { model, .. } = &self.route else { return };
        let back = self.s.health.back_at(&self.session_models(model), chrono::Utc::now());
        let line = models::used_up_line(back);
        self.shelve_task();
        self.report_error("Live voice is used up", line.clone());
        let issue = back.map(|at| Issue::Quota { until_unix: Some(at.timestamp()) });
        self.bus.health(IssueSource::Voice, issue.into_iter().collect());
        self.stop_listening_now("voice link offline");
        self.bus.caption(Speaker::Kratos, line.clone(), false);
        self.enqueue_speech(line);
    }

    /// The model in this session only listens, and it has to be told something
    /// (a nudge, an approval, the task to carry on): the task moves to a
    /// session with a model that reads. Without a task the note is dropped.
    fn move_task(&mut self, note: String) {
        let VoiceRoute::GeminiLive { model, .. } = self.route.clone() else { return };
        let reads = self.session_models(&model).iter().any(|m| models::takes_text(m) && self.s.health.usable(m, chrono::Utc::now()));
        let Some(t) = self.task.as_mut().filter(|t| reads && t.in_flight.is_empty() && t.recaps < MAX_RECAPS) else {
            tracing::info!("voice link: a note was dropped, this session takes no text");
            return;
        };
        t.recaps += 1;
        t.lost = false;
        t.seen = Instant::now();
        let recap = t.recap();
        let text = if note.contains(&recap) {
            note
        } else {
            format!("(KRATOS system note: you take this task over from a session you do not remember. Finish it now; do not repeat what is done.)\n{recap}\n{note}")
        };
        if let Ok(mut s) = self.shared.lock() {
            s.guard_repeats = true;
        }
        tracing::info!("voice link: the task moves to a model that takes text");
        self.resume = None;
        self.close_live();
        self.text_next = true;
        self.open_live();
        if let Some(link) = &self.live {
            let _ = link.tx.send(LinkIn::Note(text));
        }
    }

    fn live_send(&mut self, msg: LinkIn) {
        let msg = match msg {
            LinkIn::Note(text) if self.listens_only && self.live.is_some() => return self.move_task(text),
            other => other,
        };
        if let Some(link) = &self.live {
            // A send error means the thread is exiting; its Closed event follows.
            let _ = link.tx.send(msg);
        } else if self.listen.is_some() && matches!(msg, LinkIn::Audio(_) | LinkIn::StreamEnd) {
            // between sessions: the last few seconds wait for the next one
            buffer_input(&mut self.gap_audio, &mut self.gap_bytes, msg);
        }
    }

    /// Speech held for the next session is not wanted any more.
    fn drop_gap_audio(&mut self) {
        self.gap_audio.clear();
        self.gap_bytes = 0;
    }

    fn on_live(&mut self, event: LiveOut) {
        match event {
            LiveOut::Ready { model, resumed } => {
                if let Some(link) = self.live.as_mut() {
                    link.ready = true;
                }
                self.reconnect_at = None;
                self.bus.health(IssueSource::Voice, Vec::new());
                self.voice_event(format!("live · {}", short_model(&model)));
                tracing::info!("voice link ready on {model}");
                for refused in self.missed.drain(..) {
                    self.s.health.missed(&refused);
                }
                self.s.health.answered(&model);
                self.listens_only = !models::takes_text(&model);
                self.ready_model = Some((model, Instant::now()));
                self.resumed_session = resumed;
                self.recap_lost_task(resumed);
            }
            LiveOut::Resumption { handle } => {
                if let Some((model, _)) = &self.ready_model {
                    self.resume = Some((model.clone(), handle, Instant::now()));
                }
            }
            LiveOut::ResumeRefused => self.resume = None,
            LiveOut::Run { name } => {
                if let Some(t) = self.task.as_mut() {
                    t.in_flight.push(name);
                }
            }
            LiveOut::Step { name, what, ok, waiting } => self.step_done(&name, Some((&what, ok)), waiting),
            LiveOut::Fallback { model, error } => {
                tracing::info!("voice link: {} is not available ({}); trying the next model", short_model(&model), truncate(&error, 300));
                if models::limit_used_up(&error) {
                    self.s.health.used_up(&model, &error, chrono::Utc::now());
                    return;
                }
                self.missed.push(model.clone());
                if models::protocol(&model) == models::Protocol::Duplex {
                    return;
                }
                if !self.fallback_told.insert(model.clone()) {
                    return;
                }
                self.bus.feed(
                    FeedKind::Voice,
                    "Live model fallback",
                    format!("{} unavailable ({}); trying the next model", short_model(&model), truncate(&error, 160)),
                    None,
                    None,
                );
            }
            LiveOut::Audio { mut samples, rate } => {
                if self.turn.muted || samples.is_empty() {
                    return;
                }
                self.turn.responding = true;
                self.turn.awaiting_reply = false;
                self.touch_task();
                if let (Some(end), false) = (self.turn.speech_end, self.turn.latency_logged) {
                    self.turn.latency_logged = true;
                    let ms = end.elapsed().as_millis() as u64;
                    self.status.last_latency_ms.store(ms.max(1), Ordering::SeqCst);
                    tracing::info!("voice latency: end of speech → first reply audio {ms} ms");
                }
                if let Some(l) = self.listen.as_mut() {
                    l.heard_speech = true;
                }
                if self.s.jarvis_fx {
                    if self.turn.fx.is_none() || self.turn.fx_rate != rate {
                        let preset = VoicePreset::parse(&self.host.dsp_preset()).unwrap_or_default();
                        self.turn.fx = Some(JarvisFx::with_preset(rate, self.s.fx_amount, preset));
                        self.turn.fx_rate = rate;
                    }
                    if let Some(fx) = self.turn.fx.as_mut() {
                        fx.process(&mut samples);
                    }
                }
                self.play(&samples, rate);
            }
            LiveOut::Transcript { who, text } => {
                if who == TranscriptSource::Model && self.turn.muted {
                    return;
                }
                match who {
                    TranscriptSource::User => {
                        self.turn.unheard_until = None;
                        if let Some(h) = self.stop_hold.as_ref().filter(|_| self.turn.captions.user_text().is_empty()) {
                            // the interrupted turn closed between "stop" and its object
                            self.turn.captions.push(TranscriptSource::User, &h.text);
                        }
                        let so_far = format!("{}{text}", self.turn.captions.user_text());
                        match self.stop_streaming(&so_far) {
                            StopStep::Stopped => return,
                            StopStep::Held => {}
                            StopStep::Clear => self.host.speculate(&so_far),
                        }
                        self.turn.last_user_at = Some(Instant::now());
                        if let Some(l) = self.listen.as_mut() {
                            l.heard_speech = true;
                        }
                    }
                    TranscriptSource::Model => {
                        self.turn.responding = true;
                        self.turn.awaiting_reply = false;
                    }
                }
                self.touch_task();
                let partial = self.turn.captions.push(who, &text);
                if who == TranscriptSource::User {
                    let heard = self.turn.captions.user_text();
                    self.heard(heard);
                }
                if let Some(partial) = partial {
                    let speaker = if who == TranscriptSource::User { Speaker::User } else { Speaker::Kratos };
                    self.bus.caption(speaker, partial, true);
                }
            }
            LiveOut::ToolStarted { name } => {
                self.turn.tools_running += 1;
                self.turn.tool_used = true;
                self.turn.acted |= !matches!(name.as_str(), "watch_screen" | "look");
                self.turn.awaiting_reply = false;
                self.ensure_task();
                self.voice_event(format!("executing {name}"));
            }
            LiveOut::ToolFinished { name, ok } => {
                self.turn.tools_running = self.turn.tools_running.saturating_sub(1);
                self.touch_task();
                self.last_tool_at = Some(Instant::now());
                self.voice_event(if ok { format!("{name} done") } else { format!("{name} failed") });
                if self.turn.tools_running == 0 && ok {
                    self.turn.awaiting_reply = true;
                    self.turn.reply_deadline = Some(Instant::now() + REPLY_WAIT);
                }
            }
            LiveOut::TurnComplete => self.finish_live_turn(false),
            LiveOut::Interrupted => {
                if let Some(p) = &self.player {
                    p.clear();
                }
                self.ducked = false;
                self.speech_started = false;
                self.finish_live_turn(true);
            }
            LiveOut::GoAway => {
                if let Some(link) = self.live.as_mut() {
                    link.going_away = true;
                }
                if !self.turn.in_progress() {
                    self.recycle_live();
                }
            }
            LiveOut::Closed { error } => self.on_live_closed(error),
        }
    }

    fn task_running(&self) -> bool {
        self.task.as_ref().is_some_and(LiveTask::running)
    }

    fn publish_task(&self) {
        self.host.task_changed(self.task.as_ref().map(|t| &t.task));
    }

    /// The user said or typed `request` (it grows while they speak).
    fn heard(&mut self, request: String) {
        if let Some(t) = self.task.as_mut() {
            if t.running() && !t.is_about(&request) {
                t.parked = true;
            }
        }
        self.request = request;
    }

    /// A tool is about to run (or an action was promised) for the latest request.
    fn ensure_task(&mut self) {
        if self.request.is_empty() || self.resume_stored_task() {
            return;
        }
        match self.task.as_mut() {
            // KRATOS asked something: this is the answer, the same task goes on
            Some(t) if t.task.status == TaskStatus::Waiting => {
                if !t.is_about(&self.request) {
                    t.task.record(&format!("the user answered: {}", self.request), true);
                }
                t.task.status = TaskStatus::Running;
                t.parked = false;
                t.nudges = 0;
                t.seen = Instant::now();
            }
            Some(t) if t.is_about(&self.request) => {
                t.parked = false;
                t.seen = Instant::now();
                return;
            }
            previous => {
                if previous.is_some() {
                    self.forget_effects();
                }
                self.task = Some(LiveTask::new(&self.request));
            }
        }
        self.publish_task();
    }

    /// "Carry on": pick the unfinished task up and tell the model what it was.
    fn resume_stored_task(&mut self) -> bool {
        if !kratos_core::task::is_resume_request(&self.request) || self.task_running() {
            return false;
        }
        let held = self.task.take().map(|t| t.task);
        let Some(task) = held.or_else(|| self.host.stored_task()) else { return false };
        let t = LiveTask::resumed(task);
        let text = format!(
            "(KRATOS system note: the user asks you to carry on this unfinished task. Do what is left now; do not repeat what is done.)\n{}",
            t.recap()
        );
        self.request.clone_from(&t.task.request);
        self.task = Some(t);
        self.publish_task();
        self.live_send(LinkIn::Note(text));
        self.expect_reply();
        true
    }

    fn touch_task(&mut self) {
        if let Some(t) = self.task.as_mut() {
            t.seen = Instant::now();
        }
    }

    /// A call ended: `done` is what it did, `None` if it never ran.
    fn step_done(&mut self, name: &str, done: Option<(&str, bool)>, waiting: bool) {
        let Some(t) = self.task.as_mut() else { return };
        t.seen = Instant::now();
        if let Some(at) = t.in_flight.iter().position(|n| n == name) {
            t.in_flight.remove(at);
        }
        if let Some((what, ok)) = done {
            t.task.record(what, ok);
            if ok {
                t.nudges = 0;
                t.recaps = 0;
            }
            if waiting {
                t.task.status = TaskStatus::Waiting;
                t.asked = true;
            }
            self.publish_task();
        }
        if self.live.as_ref().is_some_and(|l| l.ready) {
            self.recap_lost_task(self.resumed_session);
        }
    }

    /// The model finished a turn with `reply` and nothing is running.
    fn settle_task(&mut self, reply: &str) {
        let Some(t) = self.task.as_mut().filter(|t| !t.parked) else { return };
        if std::mem::take(&mut t.asked) || reply.trim_end().ends_with('?') {
            t.task.status = TaskStatus::Waiting;
            self.publish_task();
        } else if !kratos_core::announce::promises_action(reply) {
            self.end_task();
        }
    }

    /// The next request may do again what this task did.
    fn forget_effects(&mut self) {
        if let Ok(mut s) = self.shared.lock() {
            s.new_task();
        }
    }

    fn end_task(&mut self) {
        self.forget_effects();
        if self.task.take().is_some() {
            self.publish_task();
        }
    }

    /// Stop working on the task but keep it stored as stuck. False: there was none.
    fn shelve_task(&mut self) -> bool {
        let Some(mut t) = self.task.take() else { return false };
        t.task.status = TaskStatus::Stuck;
        self.host.task_changed(Some(&t.task));
        self.forget_effects();
        true
    }

    /// Out of retries: say so instead of going quiet. The task stays stored,
    /// so "carry on" picks it up.
    fn give_up_task(&mut self) {
        if !self.shelve_task() {
            return;
        }
        self.reconnect_at = None;
        self.bus.caption(Speaker::Kratos, GAVE_UP, false);
        self.enqueue_speech(GAVE_UP.into());
    }

    /// Tell a new session about the task the previous one was working on.
    fn recap_lost_task(&mut self, resumed: bool) {
        // a call still running would be repeated: the recap follows its result
        let Some(t) = self.task.as_mut().filter(|t| t.lost && t.running() && t.in_flight.is_empty()) else { return };
        t.lost = false;
        if t.recaps >= MAX_RECAPS {
            self.give_up_task();
            return;
        }
        t.recaps += 1;
        t.seen = Instant::now();
        let lead = if resumed {
            "The voice link dropped for a moment. Carry on with the task in progress and finish it, without asking again."
        } else {
            "The voice link was reset and you remember nothing from before. Finish this task now without asking again, and do not repeat what is already done."
        };
        let text = format!("(KRATOS system note: {lead})\n{}", t.recap());
        if let Ok(mut s) = self.shared.lock() {
            s.guard_repeats = true;
        }
        tracing::info!("voice link back: carrying on the task in progress");
        self.live_send(LinkIn::Note(text));
        self.expect_reply();
    }

    /// The task watchdog: a running task with nothing happening is nudged,
    /// silently, a few times; then it ends with a sentence.
    fn watch_task(&mut self, now: Instant) {
        let speaking = self.turn.responding || self.tts_inflight > 0 || self.player.as_ref().is_some_and(|p| !p.is_idle());
        let busy = speaking || self.turn.awaiting_reply || self.turn.tools_running > 0 || self.gate.mode() == SafetyMode::Stopped;
        if busy || !self.live.as_ref().is_some_and(|l| l.ready) {
            return;
        }
        let Some(t) = self.task.as_mut().filter(|t| t.running()) else { return };
        let quiet = now.saturating_duration_since(t.seen);
        if quiet < WATCHDOG_IDLE || (!t.in_flight.is_empty() && quiet < LATE_TOOL_WAIT) {
            return;
        }
        if t.nudges >= MAX_WATCHDOG_NUDGES {
            self.give_up_task();
            return;
        }
        t.nudges += 1;
        t.seen = now;
        t.lost = false;
        let text = format!("{WATCHDOG_NOTE}\n{}", t.recap());
        tracing::info!("voice link: the task stalled, nudging the model");
        self.live_send(LinkIn::Note(text));
        self.expect_reply();
    }

    fn expect_reply(&mut self) {
        self.turn.awaiting_reply = true;
        self.turn.reply_deadline = Some(Instant::now() + REPLY_WAIT);
    }

    /// Close a session the server is retiring and, while listening, open a
    /// fresh one right away.
    fn recycle_live(&mut self) {
        self.close_live();
        if let Some(t) = self.task.as_mut() {
            t.lost = true;
        }
        if self.listen.is_some() || self.task_running() {
            self.reconnect_at = Some(Instant::now());
        }
    }

    fn finish_live_turn(&mut self, interrupted: bool) {
        let cut = interrupted || self.turn.muted;
        if let Some(mut fx) = self.turn.fx.take() {
            if !cut && fx.tail_samples() > 0 {
                let mut tail = vec![0.0f32; fx.tail_samples()];
                fx.process(&mut tail);
                let rate = self.turn.fx_rate;
                self.play(&tail, rate);
            }
        }
        let typed = self.turn.typed.take();
        let (user, reply) = self.turn.captions.take();
        self.bus.task_finish(cut);
        // "make the text yellow" changes the HUD even when the live model answers it
        if typed.is_none() {
            if let Some(change) = kratos_core::appearance::parse(&user) {
                self.bus.emit(KratosEvent::Appearance { change });
            }
        }
        if !user.is_empty() && typed.is_none() {
            self.bus.caption(Speaker::User, user.clone(), false);
        }
        if !reply.is_empty() {
            let shown = if cut { format!("{reply}…") } else { reply.clone() };
            self.bus.caption(Speaker::Kratos, shown, false);
        }
        let exchanged = !user.is_empty() || !reply.is_empty();
        if exchanged {
            self.status.turns.fetch_add(1, Ordering::SeqCst);
            if !user.is_empty() && typed.is_none() {
                self.bus.feed(FeedKind::Command, "VOICE", truncate(&user, 200), None, None);
            }
            self.host.on_live_turn(&user, &reply);
        }
        self.mind_watch(&user, &reply, cut);
        let watching = self.host.watching().is_some();
        // "On it" with no tool call is a promise, not a result: push the model to act (twice at most)
        let tool_just_ran = self.last_tool_at.is_some_and(|t| t.elapsed() < Duration::from_secs(20));
        let nudge = !cut
            && !self.turn.tool_used
            && !tool_just_ran
            && !watching
            && self.turn.tools_running == 0
            && self.live_nudges < 2
            && kratos_core::announce::promises_action(&reply);
        self.live_nudges = if nudge { self.live_nudges + 1 } else { 0 };
        if !cut && self.turn.tools_running == 0 {
            if watching && !reply.trim_end().ends_with('?') {
                // what is left to do waits for the screen, not for a nudge
                self.end_task();
            } else if !reply.is_empty() {
                self.settle_task(&reply);
            }
        }
        let carry_on = !cut && !self.turn.tool_used && kratos_core::task::is_resume_request(&user);
        if kratos_core::task::is_drop_request(&user) {
            self.end_task();
            self.host.drop_task();
        }
        if !cut {
            // a whole turn went through: the link works
            self.reconnect.reset();
            self.fallback_told.clear();
        }
        if !cut && self.turn.tool_used {
            if let Some((model, _)) = &self.ready_model {
                self.strikes.remove(model);
            }
        }
        // a turn can end while calls still run (cancelled and re-asked, or a model that does not wait)
        let running = self.turn.tools_running;
        self.turn = LiveTurn { tools_running: running, ..LiveTurn::default() };
        if nudge {
            self.ensure_task();
            self.live_send(LinkIn::Note(kratos_core::announce::NUDGE.into()));
            self.turn.awaiting_reply = true;
            self.turn.reply_deadline = Some(Instant::now() + REPLY_WAIT);
            return;
        }
        if carry_on && self.resume_stored_task() {
            return;
        }
        // A directive typed over the answer that just ended is next.
        if let Some(text) = self.pending_typed.pop_front() {
            self.begin_typed_turn(text);
        }
        if interrupted {
            return;
        }
        let close_mic = self.listen.as_ref().is_some_and(|l| l.one_turn && (l.heard_speech || exchanged));
        if close_mic {
            self.stop_listening_now("standby");
        }
        if self.live.as_ref().is_some_and(|l| l.going_away) && !self.turn.in_progress() {
            self.recycle_live();
        }
    }

    /// A protocol close (1008/1007) right after setup, twice, means this model
    /// cannot carry the task: stop preferring it.
    fn strike_model(&mut self, error: Option<&str>) {
        let Some((model, ready)) = self.ready_model.take() else { return };
        if !error.is_some_and(|e| e.contains("(1008)") || e.contains("(1007)")) || ready.elapsed() > MODEL_STRIKE_WINDOW {
            return;
        }
        let strikes = self.strikes.entry(model.clone()).or_insert(0);
        *strikes = strikes.saturating_add(1);
        if *strikes >= 2 {
            tracing::warn!("voice link: {model} keeps closing the session; trying it last from now on");
            self.resume = None;
        }
    }

    fn on_live_closed(&mut self, error: Option<String>) {
        self.wake_lost();
        let was_ready = self.live.as_ref().is_some_and(|l| l.ready);
        if let Some(link) = self.live.take() {
            // calls it had queued must not run behind a Stop's back
            link.cancelled.store(true, Ordering::SeqCst);
        }
        // a handle that leads straight into a protocol close is not used again
        let refused = error.as_deref().is_some_and(|e| e.contains("(1008)") || e.contains("(1007)"));
        if refused && self.resumed_session && self.ready_model.as_ref().is_some_and(|(_, at)| at.elapsed() < MODEL_STRIKE_WINDOW) {
            self.resume = None;
        }
        if self.ready_model.as_ref().is_some_and(|(_, at)| at.elapsed() >= HEALTHY_SESSION) {
            self.reconnect.reset();
        }
        self.missed.clear();
        if let (true, Some((model, _)), Some(e)) = (was_ready, &self.ready_model, error.as_deref().filter(|e| models::limit_used_up(e))) {
            self.s.health.used_up(model, e, chrono::Utc::now());
        }
        self.strike_model(error.as_deref());
        // Typed directives the link never got to answer go to the host.
        let mut unanswered = Vec::new();
        if !self.turn.responding && !self.turn.tool_used {
            if let Some(text) = self.turn.typed.take() {
                self.turn.captions.take();
                self.turn.awaiting_reply = false;
                self.turn.reply_deadline = None;
                unanswered.push(text);
            }
        }
        unanswered.extend(self.pending_typed.drain(..));
        let mid_turn = self.turn.in_progress();
        if mid_turn {
            // a dropped link never ends the task: the next session carries it on
            let still_wanted = self.turn.tool_used || self.listen.is_some();
            if error.is_some() && still_wanted && !self.turn.captions.user_text().is_empty() {
                self.ensure_task();
            }
            self.turn.tools_running = 0;
            self.finish_live_turn(true);
        }
        if let Some(t) = self.task.as_mut() {
            t.lost = true;
        }
        // the dead session's calls are no longer this turn's business
        self.turn.tools_running = 0;
        for text in unanswered {
            self.answer_typed(text);
        }
        if error.is_some() && (self.listen.is_some() || mid_turn || self.task_running()) && !self.model_left() {
            self.refuse_used_up();
            return;
        }
        if error.as_deref().is_some_and(|e| link_error_is_fatal(e, self.reconnect.failures())) {
            self.refuse_link(error.unwrap_or_default());
            return;
        }
        let Some(l) = &self.listen else {
            if self.task_running() {
                // the microphone is closed but the work is not finished
                if self.reconnect.failures() >= MAX_RECONNECTS {
                    self.give_up_task();
                } else {
                    let delay = self.reconnect.next_delay().min(Duration::from_secs(10));
                    self.reconnect_at = Some(Instant::now() + delay);
                }
            } else if let (Some(err), true) = (error, mid_turn) {
                self.report_error("Voice link dropped", err);
            }
            return;
        };
        let one_turn = l.one_turn;
        match error {
            // a blip: reconnect once quietly before telling anyone the link dropped
            Some(err) if self.reconnect.failures() == 0 => {
                tracing::warn!("voice link blip ({err}); reconnecting quietly");
                let delay = self.reconnect.next_delay().min(Duration::from_millis(400));
                self.reconnect_at = Some(Instant::now() + delay);
            }
            Some(err) if one_turn && !was_ready && self.reconnect.failures() >= 3 => {
                self.report_error("Voice link failed", err);
                // nothing is reconnecting any more
                self.bus.health(IssueSource::Voice, Vec::new());
                self.stop_listening_now("voice link offline");
                self.bus.caption(Speaker::Kratos, LINK_OFFLINE, false);
                self.enqueue_speech(LINK_OFFLINE.into());
            }
            Some(err) => {
                // never give up on the link while the mic is open: back off, capped at 10 s
                let delay = self.reconnect.next_delay().min(Duration::from_secs(10));
                self.reconnect_at = Some(Instant::now() + delay);
                self.bus.health(IssueSource::Voice, vec![Issue::VoiceReconnecting]);
                if self.reconnect.failures() == MAX_RECONNECTS {
                    self.report_error("Voice link unstable", format!("{err}; still reconnecting every {} s", delay.as_secs()));
                } else {
                    tracing::warn!("voice link dropped ({err}); reconnecting in {} s", delay.as_secs());
                }
            }
            // closed without a reason: quick once, then backed off, never a busy loop
            None => {
                let first = self.reconnect.failures() == 0;
                let delay = self.reconnect.next_delay().min(if first { Duration::from_millis(400) } else { Duration::from_secs(10) });
                self.reconnect_at = Some(Instant::now() + delay);
            }
        }
    }

    /// Stop retrying: say why, once. The task stays stored for "carry on".
    fn refuse_link(&mut self, error: String) {
        self.shelve_task();
        self.reconnect_at = None;
        let lower = error.to_ascii_lowercase();
        let says = |marks: &[&str]| marks.iter().any(|m| lower.contains(m));
        // only what the service said: a refusal without a reason names no cause
        let issue = if says(&["quota", "exhausted"]) {
            Some(Issue::Quota { until_unix: None })
        } else if says(&["api key", "api_key", "unauthenticated", "401 unauthorized", "403 forbidden", "permission"]) {
            Some(Issue::BadKey)
        } else {
            None
        };
        self.report_error("Voice link refused", error);
        self.bus.health(IssueSource::Voice, issue.into_iter().collect());
        self.stop_listening_now("voice link offline");
        self.bus.caption(Speaker::Kratos, LINK_REFUSED, false);
        self.enqueue_speech(LINK_REFUSED.into());
    }

    fn teardown(&mut self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        self.stop_capture();
        self.listen = None;
        self.forget_pending();
        if let Some(p) = self.player.take() {
            p.clear();
        }
        self.close_live();
        self.drop_gap_audio();
        self.tts_tx = None;
        self.tts_inflight = 0;
        self.utterance = None;
        self.utterance_queue.clear();
        self.transcript_queue.clear();
        self.turn = LiveTurn::default();
        self.pending_typed.clear();
        self.speech_started = false;
        self.bus.levels.set_input(0.0);
        self.bus.levels.set_output(0.0);
        self.spectra.input.reset();
        self.spectra.output.reset();
        self.bus.levels.set_input_spectrum(&[0.0; SPECTRUM_BINS]);
        self.bus.levels.set_output_spectrum(&[0.0; SPECTRUM_BINS]);
        self.sync_status();
        self.voice_event("voice offline".into());
    }
}

#[path = "engine_vigil.rs"]
mod vigil;

#[cfg(test)]
#[path = "engine_flow_tests.rs"]
mod flow_tests;
#[cfg(test)]
#[path = "engine_model_tests.rs"]
mod model_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::AtomicUsize;

    fn sine(freq: f32, rate: u32, seconds: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n).map(|i| (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin() * amp).collect()
    }

    #[derive(Default)]
    pub(super) struct MockHost {
        pub(super) synth_calls: AtomicUsize,
        pub(super) synth_delay_ms: u64,
        pub(super) utterances: Mutex<Vec<String>>,
        pub(super) tools: Mutex<Vec<(String, Value)>>,
        pub(super) live_turns: Mutex<Vec<(String, String)>>,
        /// How long a tool call takes.
        pub(super) tool_delay_ms: u64,
        /// An unfinished task from an earlier run.
        pub(super) stored: Option<ActiveTask>,
        /// Scripted platform recognizer: `None` = the platform has none.
        pub(super) system_script: Option<Vec<SystemSttEvent>>,
        pub(super) system_starts: AtomicUsize,
        pub(super) stops: Mutex<Vec<(String, bool)>>,
        /// The picture of the next tool call.
        pub(super) picture: Mutex<Option<Vec<u8>>>,
        /// What is watched, and what the next looks will see.
        pub(super) watched: Mutex<Option<String>>,
        pub(super) changes: Mutex<VecDeque<(String, Vec<u8>)>>,
        pub(super) missed: AtomicUsize,
    }

    impl VoiceHost for MockHost {
        fn take_picture(&self) -> Option<Vec<u8>> {
            self.picture.lock().unwrap().take()
        }
        fn watching(&self) -> Option<String> {
            self.watched.lock().unwrap().clone()
        }
        fn watch(&self, what: Option<&str>) -> bool {
            *self.watched.lock().unwrap() = what.map(str::to_string);
            what.is_some()
        }
        fn next_change(&self, over: &dyn Fn() -> bool) -> Option<(String, Vec<u8>)> {
            while !over() {
                if let Some(change) = self.changes.lock().unwrap().pop_front() {
                    return Some(change);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        }
        fn missed_change(&self) {
            self.missed.fetch_add(1, Ordering::SeqCst);
        }
        fn handle_utterance(&self, text: &str) -> String {
            self.utterances.lock().unwrap().push(text.to_string());
            format!("You said {text}.")
        }
        fn tool_call(&self, name: &str, args: &Value) -> Value {
            self.tools.lock().unwrap().push((name.to_string(), args.clone()));
            std::thread::sleep(Duration::from_millis(self.tool_delay_ms));
            json!({ "ok": true, "summary": "CPU 12%, memory 41%" })
        }
        fn tool_declarations(&self) -> Vec<Value> {
            vec![
                json!({ "name": "capability", "description": "Run a KRATOS capability", "parameters": { "type": "object", "properties": { "id": { "type": "string" } } } }),
            ]
        }
        fn system_prompt(&self) -> String {
            "You are KRATOS.".into()
        }
        fn stored_task(&self) -> Option<ActiveTask> {
            self.stored.clone()
        }
        fn on_live_turn(&self, user: &str, reply: &str) {
            self.live_turns.lock().unwrap().push((user.to_string(), reply.to_string()));
        }
        fn stop_now(&self, heard: &str, hard: bool) {
            self.stops.lock().unwrap().push((heard.to_string(), hard));
        }
        fn fast_path_claim(&self, text: &str) -> Option<FastClaim> {
            (text.to_lowercase() == "open chrome")
                .then(|| FastClaim { id: "open_app".into(), target: "{\"app\":\"chrome\",\"op\":\"open\"}".into() })
        }
        fn synthesize_local(&self, text: &str) -> Result<(Vec<f32>, u32), String> {
            self.synth_calls.fetch_add(1, Ordering::SeqCst);
            if self.synth_delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.synth_delay_ms));
            }
            let seconds = (text.len() as f32 * 0.01).clamp(0.05, 0.4);
            Ok((sine(220.0, 16_000, seconds, 0.3), 16_000))
        }
        fn start_system_stt(&self, language: &str, events: SystemSttSink) -> Result<SystemSttGuard, String> {
            assert!(!language.is_empty());
            self.system_starts.fetch_add(1, Ordering::SeqCst);
            let Some(script) = self.system_script.clone() else {
                return Err("turn on Settings › Privacy & security › Speech › Online speech recognition".into());
            };
            std::thread::spawn(move || {
                for event in script {
                    std::thread::sleep(Duration::from_millis(30));
                    events(event);
                }
            });
            Ok(Box::new(()))
        }
    }

    pub(super) fn gate() -> Arc<SafetyGate> {
        Arc::new(SafetyGate::new(4.0, Duration::from_millis(450), Duration::from_secs(30)))
    }

    pub(super) fn offline_settings() -> VoiceSettings {
        VoiceSettings {
            input_device: Some("definitely-not-a-real-microphone-xyz".into()),
            output_device: Some("definitely-not-a-real-speaker-xyz".into()),
            strict_devices: true,
            // nothing listens there: a test never reaches the real service
            live_endpoint: "ws://127.0.0.1:9/ws".into(),
            ..VoiceSettings::default()
        }
    }

    pub(super) fn drain(rx: &Receiver<KratosEvent>) -> Vec<KratosEvent> {
        rx.try_iter().collect()
    }

    // ----- settings and routing ---------------------------------------------

    #[test]
    fn routes_are_labelled_for_the_hud() {
        assert_eq!(describe_route(&VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() }), "gemini_live · Charon");
        assert_eq!(describe_route(&VoiceRoute::LocalStt { url: "http://127.0.0.1:8080".into() }), "local_stt · http://127.0.0.1:8080");
        assert_eq!(describe_route(&VoiceRoute::Unavailable { reason: "no mic".into() }), "unavailable · no mic");
    }

    #[test]
    fn settings_resolve_routes_keys_and_modes() {
        let mut cfg = KratosConfig::default();
        let none = Secrets::default();
        let s = VoiceSettings::from_config(&cfg, &none);
        assert!(matches!(s.route, VoiceRoute::LocalStt { .. }), "default whisper url is the fallback route: {:?}", s.route);
        assert!(!s.continuous);
        assert_eq!(s.live_voice, "Charon");
        assert!(s.gemini_key.is_none() && s.openai_key.is_none());

        let mut secrets = Secrets::default();
        secrets.insert_for_test("GEMINI_API_KEY", "g-key");
        secrets.insert_for_test("OPENAI_API_KEY", "o-key");
        cfg.voice.voice_mode = "continuous".into();
        cfg.general.language = "en-IN".into();
        let s = VoiceSettings::from_config(&cfg, &secrets);
        assert_eq!(s.route, VoiceRoute::GeminiLive { model: cfg.voice.gemini_model.clone(), voice: "Charon".into() });
        // KRATOS wrote the old default there; only another name is the owner's choice
        cfg.voice.gemini_model = "models/gemini-3.8-live".into();
        assert_eq!(VoiceSettings::from_config(&cfg, &secrets).live_model, kratos_core::config::DEFAULT_LIVE_MODEL);
        cfg.voice.gemini_model = "models/gemini-live-1".into();
        assert_eq!(VoiceSettings::from_config(&cfg, &secrets).live_model, "models/gemini-live-1");
        cfg.voice.gemini_model = kratos_core::config::DEFAULT_LIVE_MODEL.into();
        assert!(s.continuous);
        assert_eq!(s.language, "en-IN");
        assert_eq!(s.gemini_key.as_deref(), Some("g-key"));
        assert_eq!(s.openai_key.as_deref(), Some("o-key"));
        let debug = format!("{s:?}");
        assert!(!debug.contains("g-key") && !debug.contains("o-key"), "keys must never reach logs: {debug}");
        assert!(debug.contains("<set>"));

        cfg.voice.stt_provider = "whisper".into();
        let s = VoiceSettings::from_config(&cfg, &secrets);
        assert!(matches!(s.route, VoiceRoute::LocalStt { .. }), "explicit whisper wins over the live key");

        cfg.voice.stt_provider = "openai_stt".into();
        let s = VoiceSettings::from_config(&cfg, &secrets);
        assert_eq!(s.route, VoiceRoute::LocalStt { url: OPENAI_TRANSCRIPTIONS_URL.into() });
        assert_eq!(s.whisper_key, "o-key");

        cfg.voice.stt_provider = "whisper".into();
        cfg.voice.whisper_url = String::new();
        let s = VoiceSettings::from_config(&cfg, &secrets);
        assert!(matches!(s.route, VoiceRoute::Unavailable { .. }), "whisper without an endpoint never sends speech to the cloud");

        cfg.voice.enabled = false;
        let s = VoiceSettings::from_config(&cfg, &secrets);
        assert!(matches!(s.route, VoiceRoute::Unavailable { .. }));
        assert!(matches!(effective_route(&s), VoiceRoute::Unavailable { .. }));

        let s = VoiceSettings {
            route: VoiceRoute::GeminiLive { model: "m".into(), voice: "Puck".into() },
            enabled: false,
            ..VoiceSettings::default()
        };
        assert!(matches!(effective_route(&s), VoiceRoute::Unavailable { reason } if reason.contains("disabled")));
    }

    // ----- synthesis ----------------------------------------------------------

    #[test]
    fn tts_order_follows_provider_and_keys() {
        use TtsBackend::*;
        assert_eq!(tts_order("gemini_live", true, true), vec![Gemini, Local]);
        assert_eq!(tts_order("gemini_live", false, true), vec![Local]);
        assert_eq!(tts_order("openai_tts", true, true), vec![OpenAi, Local]);
        assert_eq!(tts_order("openai_tts", true, false), vec![Local]);
        assert_eq!(tts_order("windows_sapi", true, true), vec![Local]);
        assert_eq!(tts_order("auto", true, true), vec![Gemini, OpenAi, Local]);
        assert_eq!(tts_order("auto", false, true), vec![OpenAi, Local]);
        assert!(Gemini.is_cloud() && OpenAi.is_cloud() && !Local.is_cloud());
        assert_eq!(Local.label(), "local_tts");
    }

    #[test]
    fn tts_chain_cools_failed_cloud_backends() {
        use TtsBackend::*;
        let now = Instant::now();
        let mut chain = TtsChain::new(vec![Gemini, OpenAi, Local], Duration::from_secs(90));
        assert_eq!(chain.plan(now, None), vec![Gemini, OpenAi, Local]);
        chain.failed(Gemini, now);
        assert_eq!(chain.plan(now, None), vec![OpenAi, Local]);
        assert_eq!(chain.plan(now + Duration::from_secs(91), None), vec![Gemini, OpenAi, Local]);
        chain.failed(Local, now);
        assert!(chain.plan(now, None).contains(&Local), "the local synthesizer is never benched");
        assert_eq!(chain.plan(now, Some(Local)), vec![Local, OpenAi]);
        chain.succeeded(Gemini);
        assert_eq!(chain.plan(now, None)[0], Gemini);
    }

    fn no_fx() -> FxSettings {
        FxSettings { enabled: false, amount: 0.0, preset: VoicePreset::Bypass }
    }

    #[test]
    fn tts_job_falls_back_and_keeps_one_voice() {
        use TtsBackend::*;
        let current = AtomicU64::new(7);
        let mut chain = TtsChain::new(vec![Gemini, Local], Duration::from_secs(90));
        let mut calls = Vec::new();
        let mut emitted = Vec::new();
        let (produced, error) = run_tts_job(
            "Good evening. Systems are nominal and the reactor is stable.",
            7,
            &current,
            &mut chain,
            no_fx(),
            |b, text| {
                calls.push((b, text.to_string()));
                match b {
                    Gemini => Err("HTTP 429".into()),
                    _ => Ok((sine(200.0, 16_000, 0.2, 0.4), 16_000)),
                }
            },
            |samples, rate| emitted.push((samples.len(), rate)),
        );
        assert!(produced);
        assert!(error.is_none());
        // Gemini failed once, then was cooled: every later chunk goes straight to local.
        assert_eq!(calls.iter().filter(|(b, _)| *b == Gemini).count(), 1, "{calls:?}");
        assert_eq!(emitted.len(), calls.iter().filter(|(b, _)| *b == Local).count());
        assert!(emitted.iter().all(|(_, rate)| *rate == REPLY_RATE));
        // 0.2 s at 16 kHz resampled to 24 kHz plus the sentence pause on all but the last chunk.
        let last = emitted.last().map(|(n, _)| *n).unwrap_or(0);
        assert!((last as i64 - 4_800).abs() < 40, "last chunk length {last}");
    }

    #[test]
    fn tts_job_stops_when_interrupted() {
        let current = AtomicU64::new(1);
        let mut chain = TtsChain::new(vec![TtsBackend::Local], Duration::from_secs(90));
        let mut calls = 0;
        let mut emitted = 0;
        let text = "First sentence is here. Second sentence follows. Third sentence now. Fourth one too. Fifth and final.";
        let (produced, error) = run_tts_job(
            text,
            1,
            &current,
            &mut chain,
            no_fx(),
            |_, _| {
                calls += 1;
                if calls == 2 {
                    current.store(2, Ordering::SeqCst);
                }
                Ok((sine(300.0, 24_000, 0.1, 0.3), 24_000))
            },
            |_, _| emitted += 1,
        );
        assert!(produced);
        assert!(error.is_none(), "an interruption is not an error");
        assert_eq!(calls, 2);
        assert_eq!(emitted, 1, "the chunk synthesized after the interruption must not play");
        // A stale generation never synthesizes at all.
        let mut stale_calls = 0;
        let (produced, _) = run_tts_job(
            "Hello there.",
            1,
            &current,
            &mut chain,
            no_fx(),
            |_, _| {
                stale_calls += 1;
                Ok((vec![0.1; 10], 16_000))
            },
            |_, _| {},
        );
        assert!(!produced);
        assert_eq!(stale_calls, 0);
    }

    #[test]
    fn tts_job_reports_when_nothing_can_speak() {
        let current = AtomicU64::new(1);
        let mut chain = TtsChain::new(vec![TtsBackend::Local], Duration::from_secs(90));
        let (produced, error) =
            run_tts_job("Status report.", 1, &current, &mut chain, no_fx(), |_, _| Err("SAPI missing".into()), |_, _| {});
        assert!(!produced);
        assert!(error.is_some_and(|e| e.contains("local_tts") && e.contains("SAPI missing")));
        let (produced, error) =
            run_tts_job("```\ncode only\n```", 1, &current, &mut chain, no_fx(), |_, _| Ok((vec![0.5; 100], 16_000)), |_, _| {});
        assert!(!produced && error.is_none(), "nothing speakable is not an error");
        let (produced, error) = run_tts_job("Silence.", 1, &current, &mut chain, no_fx(), |_, _| Ok((Vec::new(), 16_000)), |_, _| {});
        assert!(!produced);
        assert!(error.is_some_and(|e| e.contains("no audio")));
    }

    #[test]
    fn tts_job_applies_fx_with_a_tail() {
        let current = AtomicU64::new(1);
        let mut chain = TtsChain::new(vec![TtsBackend::Local], Duration::from_secs(90));
        let mut chunks: Vec<Vec<f32>> = Vec::new();
        let fx = FxSettings { enabled: true, amount: 0.6, preset: VoicePreset::Executive };
        let (produced, _) = run_tts_job(
            "Reactor online.",
            1,
            &current,
            &mut chain,
            fx,
            |_, _| Ok((sine(250.0, 24_000, 0.2, 0.4), 24_000)),
            |s, _| chunks.push(s),
        );
        assert!(produced);
        assert_eq!(chunks.len(), 2, "one voiced chunk plus the reverb tail");
        assert!(dsp::rms(&chunks[1]) > 1e-5, "the tail carries the room");
        assert!(chunks.iter().all(|c| dsp::peak(c) <= 1.0 + 1e-4));
    }

    // ----- echo guard, segmentation, captions -------------------------------

    #[test]
    fn echo_guard_mutes_our_voice_and_admits_barge_in() {
        let mut guard = EchoGuard::new(true);
        assert_eq!(guard.admit(false, 0.9, 0.0), EchoDecision::Pass);
        // Echo-level input while speaking stays muted.
        for _ in 0..10 {
            assert_eq!(guard.admit(true, 0.55, 0.5), EchoDecision::Mute);
        }
        // Loud speech must persist for the onset window.
        assert_eq!(guard.admit(true, 0.8, 0.5), EchoDecision::Mute);
        assert_eq!(guard.admit(true, 0.8, 0.5), EchoDecision::Mute);
        assert_eq!(guard.admit(true, 0.8, 0.5), EchoDecision::BargeIn);
        assert_eq!(guard.admit(true, 0.3, 0.5), EchoDecision::Pass, "once barged in the user keeps the floor");
        assert_eq!(guard.admit(false, 0.3, 0.0), EchoDecision::Pass);
        // A single loud spike resets.
        assert_eq!(guard.admit(true, 0.9, 0.2), EchoDecision::Mute);
        assert_eq!(guard.admit(true, 0.1, 0.2), EchoDecision::Mute);
        assert_eq!(guard.admit(true, 0.9, 0.2), EchoDecision::Mute);
        // A loud speaker raises the bar.
        let mut loud_room = EchoGuard::new(true);
        for _ in 0..5 {
            assert_eq!(loud_room.admit(true, 0.85, 0.95), EchoDecision::Mute);
        }
        let mut no_barge = EchoGuard::new(false);
        for _ in 0..10 {
            assert_eq!(no_barge.admit(true, 1.0, 0.1), EchoDecision::Mute);
        }
        assert!((rms_meter(1.0) - 1.0).abs() < 1e-6 && rms_meter(0.0) == 0.0);
    }

    pub(super) fn quiet(seconds: f32) -> Vec<f32> {
        (0..(16_000.0 * seconds) as usize).map(|i| if i % 2 == 0 { 0.0005 } else { -0.0005 }).collect()
    }

    #[test]
    fn segmenter_cuts_utterances_with_preroll() {
        let mut seg = UtteranceSegmenter::new(16_000);
        assert!(seg.push(&quiet(1.0)).is_empty());
        let mut events = seg.push(&sine(300.0, 16_000, 0.6, 0.3));
        assert_eq!(events.first(), Some(&SegmentEvent::SpeechStarted));
        assert!(seg.is_active());
        events.extend(seg.push(&quiet(1.3)));
        let utterances: Vec<&Vec<f32>> =
            events.iter().filter_map(|e| if let SegmentEvent::Utterance(u) = e { Some(u) } else { None }).collect();
        assert_eq!(utterances.len(), 1, "{events:?}");
        let len = utterances[0].len();
        // pre-roll (≤ 300 ms) + 600 ms speech + 1 s patience.
        assert!(len > 24_000 && len < 32_000, "utterance length {len}");
        assert!(!seg.is_active());
    }

    #[test]
    fn segmenter_waits_out_a_pause_shorter_than_the_patience() {
        let mut seg = UtteranceSegmenter::with_patience(16_000, 1_200);
        seg.push(&quiet(1.0));
        let mut events = seg.push(&sine(300.0, 16_000, 0.5, 0.3));
        events.extend(seg.push(&quiet(0.9)));
        assert!(!events.iter().any(|e| matches!(e, SegmentEvent::Utterance(_))), "a 0.9 s pause is mid-sentence: {events:?}");
        events.extend(seg.push(&sine(300.0, 16_000, 0.5, 0.3)));
        events.extend(seg.push(&quiet(1.5)));
        let cuts = events.iter().filter(|e| matches!(e, SegmentEvent::Utterance(_))).count();
        assert_eq!(cuts, 1, "both halves arrive as one sentence: {events:?}");
        assert_eq!(crate::dsp::hangover_for(1_000), 50);
        assert_eq!(crate::dsp::hangover_for(1_010), 51, "never closes early");
    }

    #[test]
    fn segmenter_ignores_clicks_and_caps_monologues() {
        let mut seg = UtteranceSegmenter::new(16_000);
        seg.push(&quiet(0.5));
        let mut events = seg.push(&sine(300.0, 16_000, 0.06, 0.5));
        events.extend(seg.push(&quiet(1.2)));
        assert!(!events.iter().any(|e| matches!(e, SegmentEvent::Utterance(_))), "a 60 ms click is not speech: {events:?}");

        let mut seg = UtteranceSegmenter::new(16_000);
        seg.push(&quiet(0.5));
        let events = seg.push(&sine(250.0, 16_000, 16.0, 0.3));
        let cut = events.iter().find_map(|e| if let SegmentEvent::Utterance(u) = e { Some(u.len()) } else { None });
        assert!(cut.is_some_and(|n| n >= 16_000 * 15), "monologue cut at 15 s: {cut:?}");

        let mut seg = UtteranceSegmenter::new(16_000);
        seg.push(&quiet(0.5));
        seg.push(&sine(300.0, 16_000, 0.5, 0.3));
        let flushed = seg.flush();
        assert!(flushed.is_some_and(|u| u.len() >= 8_000), "releasing push-to-talk keeps the words");
        assert!(seg.flush().is_none());
    }

    #[test]
    fn captions_assemble_fragments() {
        let mut cap = CaptionAssembler::default();
        assert!(cap.is_empty());
        assert_eq!(cap.push(TranscriptSource::User, "open"), Some("open".into()));
        assert_eq!(cap.push(TranscriptSource::User, " chrome"), Some("open chrome".into()));
        assert_eq!(cap.push(TranscriptSource::User, " "), None, "whitespace alone does not re-render");
        assert_eq!(cap.push(TranscriptSource::Model, "Opening Chrome"), Some("Opening Chrome".into()));
        assert_eq!(cap.push(TranscriptSource::Model, " ,  sir ."), Some("Opening Chrome, sir.".into()));
        assert_eq!(cap.take(), ("open chrome".to_string(), "Opening Chrome, sir.".to_string()));
        assert!(cap.is_empty());
    }

    #[test]
    fn transcripts_tool_payloads_and_prompts() {
        assert_eq!(clean_transcript("  open the  terminal "), Some("open the terminal".into()));
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), None);
        assert_eq!(clean_transcript("(silence) *coughs*"), None);
        assert_eq!(clean_transcript("[Music] play music"), Some("play music".into()));
        assert_eq!(clean_transcript(" - \"..\" "), None);

        assert_eq!(tool_response_payload(json!({ "ok": true })), json!({ "ok": true }));
        assert_eq!(tool_response_payload(json!("done")), json!({ "result": "done" }));
        assert_eq!(tool_response_payload(json!([1, 2])), json!({ "result": [1, 2] }));

        let p = live_instruction("You are KRATOS.\n");
        assert!(p.starts_with("You are KRATOS.\n\nVOICE LINK"));
        assert!(live_instruction("  ").starts_with("VOICE LINK"));

        let mut b = Backoff::default();
        let delays: Vec<u64> = (0..8).map(|_| b.next_delay().as_secs()).collect();
        assert_eq!(delays, vec![1, 2, 4, 8, 15, 30, 30, 30]);
        assert_eq!(b.failures(), 8);
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_secs(1));

        let pcm = pcm16le_bytes(&[0.5, -0.5]);
        let back = pcm16le_to_f32(&pcm);
        assert!((back[0] - 0.5).abs() < 1e-3 && (back[1] + 0.5).abs() < 1e-3);
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(short_model("models/gemini-x"), "gemini-x");
        assert!(stt_hint("error sending request: connection refused", "http://127.0.0.1:8080/v1/audio/transcriptions")
            .contains("Whisper-compatible server"));
        assert_eq!(stt_hint("HTTP 500", "http://127.0.0.1:8080"), "HTTP 500");
    }

    // ----- the engine with a mock host ---------------------------------------

    #[test]
    fn disabled_engine_refuses_listening_but_still_speaks() {
        let (bus, rx) = EventBus::channel();
        let host = Arc::new(MockHost::default());
        let mut settings = offline_settings();
        settings.enabled = false;
        let engine = VoiceEngine::start(settings, host.clone(), bus, gate());
        assert!(engine.route_label().starts_with("unavailable · "), "{}", engine.route_label());
        engine.send(VoiceCommand::Listen);
        assert!(engine.wait_idle(Duration::from_secs(5)));
        assert!(!engine.status().listening.load(Ordering::SeqCst));
        let events = drain(&rx);
        assert!(events.iter().any(|e| matches!(e, KratosEvent::Feed { entry } if entry.kind == FeedKind::Voice && entry.ok == Some(false) && entry.detail.contains("disabled"))), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, KratosEvent::Voice { active: false, .. })));

        engine.speak("Hello there. This is KRATOS speaking.");
        assert!(engine.wait_idle(Duration::from_secs(10)), "speech must finish even without a speaker");
        assert!(host.synth_calls.load(Ordering::SeqCst) >= 1);
        assert!(!engine.status().speaking.load(Ordering::SeqCst));
        assert!(engine.status().last_error().contains("Speaker"), "{}", engine.status().last_error());

        let started = Instant::now();
        drop(engine);
        assert!(started.elapsed() < Duration::from_secs(3), "drop must join promptly");
    }

    #[test]
    fn hard_stop_blocks_the_microphone() {
        let (bus, rx) = EventBus::channel();
        let gate = gate();
        gate.hard_stop();
        let engine = VoiceEngine::start(offline_settings(), Arc::new(MockHost::default()), bus, gate.clone());
        engine.send(VoiceCommand::Toggle);
        assert!(engine.wait_idle(Duration::from_secs(5)));
        let events = drain(&rx);
        assert!(events.iter().any(|e| matches!(e, KratosEvent::Feed { entry } if entry.detail.contains("hard stop"))), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, KratosEvent::Mode { .. })), "the engine never overrides HALTED");
        assert!(gate.clear_stop_locally());
    }

    #[test]
    fn missing_microphone_is_reported_without_hanging() {
        let (bus, rx) = EventBus::channel();
        let mut settings = offline_settings();
        settings.route = VoiceRoute::LocalStt { url: "http://127.0.0.1:9/v1/audio/transcriptions".into() };
        settings.whisper_url = "http://127.0.0.1:9/v1/audio/transcriptions".into();
        let engine = VoiceEngine::start(settings, Arc::new(MockHost::default()), bus, gate());
        engine.send(VoiceCommand::Listen);
        assert!(engine.wait_idle(Duration::from_secs(5)));
        assert!(!engine.status().listening.load(Ordering::SeqCst));
        assert!(engine.status().last_error().contains("Microphone unavailable"), "{}", engine.status().last_error());
        let events = drain(&rx);
        assert!(events.iter().any(|e| matches!(e, KratosEvent::Feed { entry } if entry.title == "Microphone unavailable")));
        engine.send(VoiceCommand::StopListening);
        engine.send(VoiceCommand::Interrupt);
        assert!(engine.wait_idle(Duration::from_secs(5)));
    }

    #[test]
    fn interrupt_cuts_a_long_reply_short() {
        let (bus, _rx) = EventBus::channel();
        let host = Arc::new(MockHost { synth_delay_ms: 150, ..MockHost::default() });
        let mut settings = offline_settings();
        settings.tts_provider = "windows_sapi".into();
        let engine = VoiceEngine::start(settings, host.clone(), bus, gate());
        let text = (1..=12)
            .map(|i| format!("This is sentence number {i} of a deliberately long status report for the interrupt test."))
            .collect::<Vec<_>>()
            .join(" ");
        let total = dsp::speech_chunks(&text, 120, 240).len();
        assert!(total >= 5, "the reply spans several synthesis chunks ({total})");
        engine.speak(&text);
        std::thread::sleep(Duration::from_millis(220));
        engine.send(VoiceCommand::Interrupt);
        assert!(engine.wait_idle(Duration::from_secs(10)));
        let calls = host.synth_calls.load(Ordering::SeqCst);
        assert!(calls < total, "interrupt must stop synthesis early: {calls} of {total} chunks synthesized");
    }

    #[test]
    fn local_stt_utterance_reaches_the_host_and_is_answered() {
        // A tiny Whisper-compatible endpoint on loopback.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            // Read headers + body until the multipart terminator arrives.
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf);
                        if text.contains("RIFF") && text.trim_end().ends_with("--") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let body = r#"{"text":" open the pod bay doors "}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            String::from_utf8_lossy(&buf).contains("name=\"model\"")
        });

        let (bus, rx) = EventBus::channel();
        let host = Arc::new(MockHost::default());
        let mut settings = offline_settings();
        let url = format!("http://{addr}/v1/audio/transcriptions");
        settings.route = VoiceRoute::LocalStt { url: url.clone() };
        settings.whisper_url = url;
        settings.input_device = Some(TEST_MIC.into());
        settings.tts_provider = "windows_sapi".into();
        let engine = VoiceEngine::start(settings, host.clone(), bus, gate());
        engine.send(VoiceCommand::Listen);
        let opened = Instant::now();
        while !engine.status().listening.load(Ordering::SeqCst) && opened.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(engine.status().listening.load(Ordering::SeqCst), "the test microphone opens: {}", engine.status().last_error());
        engine.tx.send(Msg::TestMic(quiet(0.4))).unwrap();
        engine.tx.send(Msg::TestMic(sine(280.0, 16_000, 0.7, 0.3))).unwrap();
        engine.tx.send(Msg::TestMic(quiet(1.0))).unwrap();
        assert!(engine.wait_idle(Duration::from_secs(15)), "turn must complete: {}", engine.status().last_error());
        assert!(server.join().unwrap(), "the multipart form carries the model");
        assert_eq!(host.utterances.lock().unwrap().as_slice(), ["open the pod bay doors".to_string()]);
        assert_eq!(engine.status().turns.load(Ordering::SeqCst), 1);
        assert!(host.synth_calls.load(Ordering::SeqCst) >= 1, "the reply is spoken");
        let events = drain(&rx);
        let modes: Vec<AssistantMode> =
            events.iter().filter_map(|e| if let KratosEvent::Mode { mode } = e { Some(*mode) } else { None }).collect();
        assert_eq!(modes.first(), Some(&AssistantMode::Listening), "{modes:?}");
        assert!(modes.contains(&AssistantMode::Thinking), "{modes:?}");
        assert_eq!(modes.last(), Some(&AssistantMode::Idle), "{modes:?}");
    }

    // ----- Gemini Live against a local mock server ----------------------------

    /// Minimal Gemini Live server: rejects `models/bad-model` during setup like
    /// the real service, then answers the first audio frame with transcripts,
    /// a function call (waiting for its response), model audio and turnComplete.
    fn mock_live_server() -> (String, std::thread::JoinHandle<Vec<Value>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let mut seen: Vec<Value> = Vec::new();
                loop {
                    let accepted = tokio::time::timeout(Duration::from_secs(20), listener.accept()).await;
                    let Ok(Ok((tcp, _))) = accepted else { break };
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { continue };
                    let Some(Ok(first)) = ws.next().await else { continue };
                    let setup: Value = serde_json::from_str(first.to_text().unwrap_or("{}")).unwrap_or(Value::Null);
                    let model = setup.pointer("/setup/model").and_then(Value::as_str).unwrap_or("").to_string();
                    seen.push(setup.clone());
                    if model == "models/bad-model" {
                        let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
                            code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy,
                            reason: "models/bad-model is not found for API version v1beta, or is not supported for bidiGenerateContent".into(),
                        };
                        let _ = ws.send(tokio_tungstenite::tungstenite::Message::Close(Some(frame))).await;
                        continue;
                    }
                    let send = |v: Value| tokio_tungstenite::tungstenite::Message::Text(v.to_string().into());
                    let _ = ws.send(send(json!({ "setupComplete": {} }))).await;
                    let mut answered = false;
                    let mut resent = false;
                    while let Some(Ok(msg)) = ws.next().await {
                        if msg.is_close() {
                            break;
                        }
                        let Ok(text) = msg.to_text() else { continue };
                        let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
                        if v.pointer("/realtimeInput/audio/data").is_some() && !answered {
                            answered = true;
                            let _ = ws.send(send(json!({ "serverContent": { "inputTranscription": { "text": "status" } } }))).await;
                            let _ = ws.send(send(json!({ "serverContent": { "inputTranscription": { "text": " report" } } }))).await;
                            let _ = ws.send(send(json!({ "toolCall": { "functionCalls": [{ "id": "call-1", "name": "capability", "args": { "id": "system_monitor" } }] } }))).await;
                        } else if v.get("toolResponse").is_some() {
                            seen.push(v.clone());
                            if !resent {
                                // The server repeats the same function call id once (the v0.2.3 incident shape).
                                resent = true;
                                let _ = ws.send(send(json!({ "toolCall": { "functionCalls": [{ "id": "call-1", "name": "capability", "args": { "id": "system_monitor" } }] } }))).await;
                                continue;
                            }
                            let audio = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pcm16le_bytes(&sine(180.0, 24_000, 0.2, 0.3)));
                            let _ = ws.send(send(json!({ "serverContent": { "modelTurn": { "parts": [{ "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio } }] } } }))).await;
                            let _ = ws.send(send(json!({ "serverContent": { "outputTranscription": { "text": "All systems" } } }))).await;
                            let _ = ws.send(send(json!({ "serverContent": { "outputTranscription": { "text": " nominal." } } }))).await;
                            let _ = ws.send(send(json!({ "serverContent": { "turnComplete": true } }))).await;
                        } else if v.pointer("/realtimeInput/audioStreamEnd").is_some() {
                            seen.push(v.clone());
                        } else if let Some(typed) = v.pointer("/clientContent/turns/0/parts/0/text").and_then(Value::as_str) {
                            seen.push(v.clone());
                            let reply = format!("Typed: {typed}.");
                            let audio = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pcm16le_bytes(&sine(220.0, 24_000, 0.1, 0.3)));
                            let _ = ws.send(send(json!({ "serverContent": { "modelTurn": { "parts": [{ "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio } }] } } }))).await;
                            let _ = ws.send(send(json!({ "serverContent": { "outputTranscription": { "text": reply } } }))).await;
                            let _ = ws.send(send(json!({ "serverContent": { "turnComplete": true } }))).await;
                        }
                    }
                    break;
                }
                seen
            })
        });
        (format!("ws://{addr}/ws"), handle)
    }

    #[test]
    fn live_link_falls_back_runs_tools_and_streams_the_answer() {
        let (endpoint, server) = mock_live_server();
        let host = Arc::new(MockHost::default());
        *host.picture.lock().unwrap() = Some(vec![0xff, 0xd8, 0xff]);
        let (tx, rx) = mpsc::channel::<Msg>();
        let plan = LinkPlan {
            key: "test-key".into(),
            qwen: None,
            configured_model: "bad-model".into(),
            preferred_model: None,
            demoted: Vec::new(),
            skip: Vec::new(),
            settle: Duration::ZERO,
            resume: None,
            voice: "Charon".into(),
            language: "auto".into(),
            endpoint,
            silence_ms: 1_000,
        };
        let link = spawn_live_link(1, plan, host.clone(), tx, Arc::new(Mutex::new(LinkShared::default()))).expect("link thread");
        link.tx.send(LinkIn::Audio(pcm16le_bytes(&sine(300.0, 16_000, 0.04, 0.3)))).unwrap();
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Msg::Live { session, event }) => {
                    assert_eq!(session, 1);
                    let done = matches!(event, LiveOut::TurnComplete | LiveOut::Closed { .. });
                    events.push(event);
                    if done {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        link.tx.send(LinkIn::Close).unwrap();
        let closed = rx.recv_timeout(Duration::from_secs(5));
        assert!(matches!(closed, Ok(Msg::Live { event: LiveOut::Closed { error: None }, .. })), "clean close after Close");

        assert!(
            matches!(&events[0], LiveOut::Fallback { model, error } if model == "models/bad-model" && error.contains("not found")),
            "{events:?}"
        );
        assert!(events.iter().any(|e| matches!(e, LiveOut::Ready { model, .. } if model == "models/gemini-4-live")), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, LiveOut::ToolStarted { name } if name == "capability")));
        assert!(events.iter().any(|e| matches!(e, LiveOut::ToolFinished { ok: true, .. })));
        assert!(events.iter().any(|e| matches!(e, LiveOut::Audio { samples, rate: 24_000 } if samples.len() == 4_800)));
        assert!(events.iter().any(|e| matches!(e, LiveOut::Transcript { who: TranscriptSource::Model, text } if text == " nominal.")));
        assert!(matches!(events.last(), Some(LiveOut::TurnComplete)), "{events:?}");
        assert_eq!(
            host.tools.lock().unwrap().as_slice(),
            [("capability".to_string(), json!({ "id": "system_monitor" }))],
            "a repeated call id runs once"
        );

        let seen = server.join().unwrap();
        let responses: Vec<&Value> = seen.iter().filter(|v| v.get("toolResponse").is_some()).collect();
        assert_eq!(responses.len(), 2, "the repeated id is answered again from the ledger");
        // the picture of what the step did arrives once, inside its result
        let answer = |i: usize| &responses[i]["toolResponse"]["functionResponses"][0];
        assert_eq!(answer(0)["parts"], json!([{ "inlineData": { "mimeType": "image/jpeg", "data": "/9j/" } }]));
        assert!(answer(1).get("parts").is_none());
        assert_eq!(answer(0)["response"], answer(1)["response"]);
        assert_eq!(seen[0]["setup"]["model"], "models/bad-model");
        assert_eq!(seen[1]["setup"]["model"], "models/gemini-4-live", "this server does not know the duplex protocol");
        assert_eq!(seen[1]["setup"]["tools"][0]["functionDeclarations"][0]["name"], "capability");
        assert!(seen[1]["setup"]["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("You are KRATOS.") && t.contains("VOICE LINK")));
        let response = seen.iter().find(|v| v.get("toolResponse").is_some()).expect("tool response reached the server");
        assert_eq!(response["toolResponse"]["functionResponses"][0]["id"], "call-1");
        assert_eq!(response["toolResponse"]["functionResponses"][0]["response"]["ok"], true);
    }

    #[test]
    fn live_route_end_to_end_through_the_engine() {
        let (endpoint, server) = mock_live_server();
        let (bus, rx) = EventBus::channel();
        let host = Arc::new(MockHost::default());
        let mut settings = offline_settings();
        settings.route = VoiceRoute::GeminiLive { model: "bad-model".into(), voice: "Charon".into() };
        settings.gemini_key = Some("test-key".into());
        settings.live_endpoint = endpoint;
        settings.input_device = Some(TEST_MIC.into());
        settings.tts_provider = "windows_sapi".into();
        let engine = VoiceEngine::start(settings, host.clone(), bus, gate());
        assert_eq!(engine.route_label(), "gemini_live · Charon");
        engine.send(VoiceCommand::Listen);
        // Speak for half a second; frames are streamed while the session sets up.
        for _ in 0..10 {
            engine.tx.send(Msg::TestMic(sine(300.0, 16_000, 0.05, 0.3))).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while engine.status().turns.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(engine.status().turns.load(Ordering::SeqCst), 1, "live turn completes: {}", engine.status().last_error());
        assert!(engine.wait_idle(Duration::from_secs(10)), "push-to-talk closes after one exchange");
        assert_eq!(host.live_turns.lock().unwrap().as_slice(), [("status report".to_string(), "All systems nominal.".to_string())]);
        assert_eq!(host.tools.lock().unwrap().len(), 1);
        let events = drain(&rx);
        let captions: Vec<(Speaker, String, bool)> = events
            .iter()
            .filter_map(|e| if let KratosEvent::Caption { who, text, partial } = e { Some((*who, text.clone(), *partial)) } else { None })
            .collect();
        assert!(captions.contains(&(Speaker::User, "status".into(), true)), "{captions:?}");
        assert!(captions.contains(&(Speaker::User, "status report".into(), false)), "{captions:?}");
        assert!(captions.contains(&(Speaker::Kratos, "All systems nominal.".into(), false)), "{captions:?}");
        let modes: Vec<AssistantMode> =
            events.iter().filter_map(|e| if let KratosEvent::Mode { mode } = e { Some(*mode) } else { None }).collect();
        assert_eq!(modes.first(), Some(&AssistantMode::Listening), "{modes:?}");
        assert!(modes.contains(&AssistantMode::Executing), "tool calls show as executing: {modes:?}");
        assert_eq!(modes.last(), Some(&AssistantMode::Idle), "{modes:?}");
        assert!(events
            .iter()
            .any(|e| matches!(e, KratosEvent::Feed { entry } if entry.kind == FeedKind::Command && entry.detail == "status report")));
        assert!(events.iter().any(|e| matches!(e, KratosEvent::Voice { detail, .. } if detail.starts_with("live · "))));
        assert!(!engine.status().listening.load(Ordering::SeqCst));
        drop(engine);
        let seen = server.join().unwrap();
        assert!(seen.iter().any(|v| v.get("toolResponse").is_some()));
    }

    // ----- typed turns -------------------------------------------------------

    #[test]
    fn typed_text_goes_into_the_live_session_and_is_answered_aloud() {
        let (endpoint, server) = mock_live_server();
        let (bus, rx) = EventBus::channel();
        let host = Arc::new(MockHost::default());
        let mut settings = offline_settings();
        settings.route = VoiceRoute::GeminiLive { model: "test-live-model".into(), voice: "Charon".into() };
        settings.gemini_key = Some("test-key".into());
        settings.live_endpoint = endpoint;
        settings.input_device = Some(TEST_MIC.into());
        settings.tts_provider = "windows_sapi".into();
        let engine = VoiceEngine::start(settings, host.clone(), bus, gate());
        assert!(!engine.live_exchange_active(), "no session before listening");
        engine.send(VoiceCommand::Listen);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine.live_exchange_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(engine.live_exchange_active(), "the live session opens: {}", engine.status().last_error());
        engine.send_text("  what is my cpu doing  ");
        let deadline = Instant::now() + Duration::from_secs(10);
        while engine.status().turns.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            host.live_turns.lock().unwrap().as_slice(),
            [("what is my cpu doing".to_string(), "Typed: what is my cpu doing.".to_string())],
            "{}",
            engine.status().last_error()
        );
        assert!(host.utterances.lock().unwrap().is_empty(), "the session answered, not the host");
        assert!(engine.wait_idle(Duration::from_secs(10)), "push-to-talk closes after the typed exchange");
        let events = drain(&rx);
        let user: Vec<(String, bool)> = events
            .iter()
            .filter_map(|e| match e {
                KratosEvent::Caption { who: Speaker::User, text, partial } => Some((text.clone(), *partial)),
                _ => None,
            })
            .collect();
        assert_eq!(user, [("what is my cpu doing".to_string(), false)], "the typed line is captioned exactly once");
        assert!(events.iter().any(
            |e| matches!(e, KratosEvent::Caption { who: Speaker::Kratos, text, partial: false } if text == "Typed: what is my cpu doing.")
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, KratosEvent::Feed { entry } if entry.title == "LIVE" && entry.detail == "what is my cpu doing")));
        assert!(!events.iter().any(|e| matches!(e, KratosEvent::Feed { entry } if entry.title == "VOICE")));
        let modes: Vec<AssistantMode> =
            events.iter().filter_map(|e| if let KratosEvent::Mode { mode } = e { Some(*mode) } else { None }).collect();
        assert!(modes.contains(&AssistantMode::Thinking), "waiting for the answer shows as thinking: {modes:?}");
        assert_eq!(modes.last(), Some(&AssistantMode::Idle), "{modes:?}");
        drop(engine);
        let seen = server.join().unwrap();
        let turn = seen.iter().find(|v| v.get("clientContent").is_some()).expect("the typed turn reached the server");
        assert_eq!(turn["clientContent"]["turns"][0]["role"], "user");
        assert_eq!(turn["clientContent"]["turns"][0]["parts"][0]["text"], "what is my cpu doing");
        assert_eq!(turn["clientContent"]["turnComplete"], true);
    }

    #[test]
    fn typed_text_without_a_session_is_answered_by_the_host_and_spoken() {
        let (bus, _rx) = EventBus::channel();
        let host = Arc::new(MockHost::default());
        let mut settings = offline_settings();
        settings.route = VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() };
        settings.gemini_key = Some("k".into());
        settings.tts_provider = "windows_sapi".into();
        let engine = VoiceEngine::start(settings, host.clone(), bus, gate());
        engine.send_text("   ");
        engine.send_text("open the pod bay doors");
        assert!(engine.wait_idle(Duration::from_secs(10)), "{}", engine.status().last_error());
        assert_eq!(host.utterances.lock().unwrap().as_slice(), ["open the pod bay doors".to_string()], "blank text is ignored");
        assert_eq!(engine.status().turns.load(Ordering::SeqCst), 1);
        assert!(host.synth_calls.load(Ordering::SeqCst) >= 1, "the host's reply is spoken");
        assert!(host.live_turns.lock().unwrap().is_empty());
    }

    pub(super) type LinkedWorker = (Worker, Receiver<Msg>, tokio::sync::mpsc::UnboundedReceiver<LinkIn>, Receiver<KratosEvent>);

    /// A worker whose Live session is a channel the test reads.
    pub(super) fn worker_with_link(host: Arc<MockHost>) -> LinkedWorker {
        let (bus, events) = EventBus::channel();
        let (tx, msgs) = mpsc::channel();
        let mut settings = offline_settings();
        settings.route = VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() };
        settings.gemini_key = Some("k".into());
        let route = settings.route.clone();
        let mut worker = Worker::new(settings, route, host, bus, gate(), Arc::new(VoiceStatus::default()), tx);
        let (link_tx, link_rx) = tokio::sync::mpsc::unbounded_channel();
        worker.live = Some(LiveLink { id: 1, tx: link_tx, ready: true, going_away: false, cancelled: Arc::new(AtomicBool::new(false)) });
        (worker, msgs, link_rx, events)
    }

    #[test]
    fn typing_over_an_answer_waits_for_it_to_close_then_takes_the_floor() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, events) = worker_with_link(host.clone());
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "The forecast for".into() });
        assert!(w.turn.responding);
        w.live_text("never mind, what's my cpu".into());
        assert!(w.turn.muted, "the rest of the old answer is dropped");
        assert_eq!(w.pending_typed.len(), 1, "the typed turn waits for the old answer to close");
        assert!(matches!(link.try_recv(), Ok(LinkIn::Text(t)) if t == "never mind, what's my cpu"));
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: " tomorrow".into() });
        w.on_live(LiveOut::Interrupted);
        assert!(w.pending_typed.is_empty());
        assert_eq!(w.turn.typed.as_deref(), Some("never mind, what's my cpu"));
        assert!(w.turn.awaiting_reply && !w.turn.muted);
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "CPU is at 12%.".into() });
        w.on_live(LiveOut::TurnComplete);
        assert_eq!(
            host.live_turns.lock().unwrap().as_slice(),
            [(String::new(), "The forecast for".to_string()), ("never mind, what's my cpu".to_string(), "CPU is at 12%.".to_string())]
        );
        assert!(!w.turn.in_progress());
        let captions: Vec<(Speaker, String, bool)> = events
            .try_iter()
            .filter_map(|e| if let KratosEvent::Caption { who, text, partial } = e { Some((who, text, partial)) } else { None })
            .collect();
        assert!(captions.contains(&(Speaker::Kratos, "The forecast for…".into(), false)), "{captions:?}");
        assert!(!captions.iter().any(|(_, t, _)| t.contains("tomorrow")), "muted words never reach the HUD: {captions:?}");
        assert_eq!(captions.iter().filter(|(w, _, _)| *w == Speaker::User).count(), 1, "{captions:?}");
        assert!(captions.contains(&(Speaker::Kratos, "CPU is at 12%.".into(), false)), "{captions:?}");
    }

    #[test]
    fn typed_turns_the_link_never_answered_fall_back_to_the_host() {
        let host = Arc::new(MockHost::default());
        let (mut w, msgs, mut link, _events) = worker_with_link(host.clone());
        w.live_text("status report".into());
        assert!(matches!(link.try_recv(), Ok(LinkIn::Text(t)) if t == "status report"));
        assert!(w.turn.awaiting_reply);
        w.on_live_closed(Some("socket reset".into()));
        assert!(w.turn.typed.is_none() && !w.turn.in_progress());
        assert_eq!(w.typed_inflight, 1, "the host is answering instead");
        let answered = msgs.recv_timeout(Duration::from_secs(5));
        assert!(matches!(&answered, Ok(Msg::TypedAnswered { reply, .. }) if reply == "You said status report."));
        assert!(host.live_turns.lock().unwrap().is_empty(), "no half turn is logged");
        assert_eq!(host.utterances.lock().unwrap().as_slice(), ["status report".to_string()]);
        // A hard stop forgets typed turns queued for the session.
        let (mut halted, _m, _l, _e) = worker_with_link(Arc::new(MockHost::default()));
        halted.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "Working".into() });
        halted.live_text("and then?".into());
        assert_eq!(halted.pending_typed.len(), 1);
        halted.gate.hard_stop();
        halted.check_halt();
        assert!(halted.pending_typed.is_empty() && halted.live.is_none());
    }

    // ----- wake word mode --------------------------------------------------------

    #[test]
    fn wake_word_mode_sends_nothing_until_the_phrase_then_keeps_the_command() {
        use crate::speaker::tests::SPEAKER_A;
        use crate::wake::tests::{say, trained, KEYWORD};
        let host = Arc::new(MockHost::default());
        let (bus, events) = EventBus::channel();
        let (tx, _msgs) = mpsc::channel();
        let mut settings = offline_settings();
        settings.input_device = Some(TEST_MIC.into());
        settings.route = VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() };
        settings.gemini_key = Some("k".into());
        settings.wake = Some(WakeConfig { model: trained(), sensitivity: crate::wake::WakeSensitivity::Normal });
        let route = settings.route.clone();
        let mut w = Worker::new(settings, route, host.clone(), bus, gate(), Arc::new(VoiceStatus::default()), tx);
        w.pump();
        assert!(w.wake_listening(), "idle in wake mode: the spotter listens");
        assert!(w.listen.is_none());
        // a warm session is open: still, nothing may reach it while idle
        let (link_tx, mut link) = tokio::sync::mpsc::unbounded_channel();
        w.live = Some(LiveLink { id: 7, tx: link_tx, ready: true, going_away: false, cancelled: Arc::default() });
        let mut idle = say(SPEAKER_A, &[1, 2, 3, 1], 77, 1.0);
        idle.extend(say(SPEAKER_A, &[2, 4, 3, 3], 78, 1.0));
        idle.extend(sine(440.0, 16_000, 1.0, 0.3));
        for chunk in idle.chunks(320) {
            w.handle(Msg::TestMic(chunk.to_vec()));
        }
        let sent = link_messages(&mut link);
        assert!(
            !sent.iter().any(|m| matches!(m, LinkIn::Audio(_) | LinkIn::Text(_) | LinkIn::StreamEnd)),
            "audio reached the model while idle: {} messages",
            sent.len()
        );
        assert!(w.listen.is_none() && host.utterances.lock().unwrap().is_empty() && host.system_starts.load(Ordering::SeqCst) == 0);
        assert!(!drain(&events).iter().any(|e| matches!(e, KratosEvent::Wake { .. })));
        // "KRATOS <command>" in one breath: wakes, and the command audio goes out
        let kw = say(SPEAKER_A, &KEYWORD, 79, 1.0);
        let cmd = say(SPEAKER_A, &[0, 1, 1, 4], 80, 1.0);
        let mut breath = kw[..kw.len() - 4_000].to_vec();
        breath.extend_from_slice(&cmd[4_000..]);
        for chunk in breath.chunks(320) {
            w.handle(Msg::TestMic(chunk.to_vec()));
        }
        assert!(w.listen.as_ref().is_some_and(|l| l.wake && l.one_turn), "the phrase opened one turn");
        assert!(!w.wake_listening(), "the spotter rests during the turn");
        let audio: usize = link_messages(&mut link).iter().map(|m| if let LinkIn::Audio(pcm) = m { pcm.len() / 2 } else { 0 }).sum();
        assert!(audio > 8_000, "the command said after the phrase was streamed ({audio} samples)");
        assert!(drain(&events).iter().any(|e| matches!(e, KratosEvent::Wake { source: kratos_core::WakeSource::WakeWord })));
    }

    // ----- stop reflex, fast path, VAD-gated uplink ---------------------------

    pub(super) fn link_messages(link: &mut tokio::sync::mpsc::UnboundedReceiver<LinkIn>) -> Vec<LinkIn> {
        let mut out = Vec::new();
        while let Ok(m) = link.try_recv() {
            out.push(m);
        }
        out
    }

    #[test]
    fn a_spoken_stop_in_the_live_transcript_cuts_everything_at_once() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, events) = worker_with_link(host.clone());
        w.on_live(LiveOut::ToolStarted { name: "capability".into() });
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "Opening Chrome again".into() });
        let cancelled = w.live.as_ref().unwrap().cancelled.clone();
        let t0 = Instant::now();
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: " Stop!".into() });
        assert!(t0.elapsed() < Duration::from_millis(100), "the stop reflex is local and instant");
        let sent = link_messages(&mut link);
        assert!(matches!(sent.as_slice(), [LinkIn::CancelTools, LinkIn::Close]), "pending calls answered as cancelled, session dropped");
        assert!(cancelled.load(Ordering::SeqCst), "calls not yet started never run");
        assert!(w.live.is_none() && !w.turn.in_progress());
        assert_eq!(host.stops.lock().unwrap().as_slice(), [("Stop!".to_string(), false)], "the host cancels the agent turn");
        let captions: Vec<String> =
            events.try_iter().filter_map(|e| if let KratosEvent::Caption { text, .. } = e { Some(text) } else { None }).collect();
        assert!(captions.contains(&"Stopped.".to_string()), "{captions:?}");
        // Hindi works, a hard word latches through the host
        let host = Arc::new(MockHost::default());
        let (mut w, _m, _l, _e) = worker_with_link(host.clone());
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: "Ruko".into() });
        w.live = Some(LiveLink {
            id: 2,
            tx: tokio::sync::mpsc::unbounded_channel().0,
            ready: true,
            going_away: false,
            cancelled: Arc::default(),
        });
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: "halt".into() });
        assert_eq!(host.stops.lock().unwrap().as_slice(), [("Ruko".to_string(), false), ("halt".to_string(), true)]);
    }

    #[test]
    fn a_stop_that_goes_on_is_a_command_and_one_that_does_not_stops() {
        let user = |t: &str| LiveOut::Transcript { who: TranscriptSource::User, text: t.into() };
        let later = || Instant::now() + STOP_SETTLE;
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, _events) = worker_with_link(host.clone());
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "Playing".into() });
        w.on_live(user("Stop"));
        assert!(w.turn.muted, "KRATOS is silent at the first word");
        assert!(host.stops.lock().unwrap().is_empty());
        w.check_stop_hold(Instant::now());
        w.on_live(user(" the"));
        w.on_live(user(" music"));
        w.check_stop_hold(later());
        assert!(host.stops.lock().unwrap().is_empty() && w.live.is_some(), "the request goes on");
        assert!(link_messages(&mut link).is_empty());
        assert_eq!(w.turn.captions.user_text().trim(), "Stop the music");
        // nothing follows
        let (mut w, _msgs, _link, _events) = worker_with_link(host.clone());
        w.on_live(user("Stop"));
        w.check_stop_hold(later());
        assert!(w.live.is_none());
        assert_eq!(host.stops.lock().unwrap().as_slice(), [("Stop".to_string(), false)]);
        // while something runs there is no waiting
        let (mut w, _msgs, _link, _events) = worker_with_link(host.clone());
        w.on_live(LiveOut::ToolStarted { name: "capability".into() });
        w.on_live(user("Stop"));
        assert!(w.live.is_none());
        assert_eq!(host.stops.lock().unwrap().len(), 2);
    }

    #[test]
    fn typed_stop_is_never_sent_to_the_model() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, _events) = worker_with_link(host.clone());
        w.live_text("bas".into());
        let sent = link_messages(&mut link);
        assert!(!sent.iter().any(|m| matches!(m, LinkIn::Text(_))), "the word never reaches the model");
        assert!(matches!(sent.as_slice(), [LinkIn::CancelTools, LinkIn::Close]));
        assert_eq!(host.stops.lock().unwrap().len(), 1);
        // "stop the music" is a command, not a safety word
        let (mut w, _m, mut link, _e) = worker_with_link(Arc::new(MockHost::default()));
        w.live_text("stop the music".into());
        assert!(matches!(link_messages(&mut link).as_slice(), [LinkIn::Text(t)] if t == "stop the music"));
    }

    #[test]
    fn the_live_fast_path_runs_locally_and_answers_the_models_duplicate_call() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, _link, _events) = worker_with_link(host.clone());
        let now = Instant::now();
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: "Open Chrome".into() });
        w.turn.speech_end = Some(now);
        w.check_fast(now);
        assert!(!w.turn.fast_tried, "waits for the transcript to settle");
        let later = Instant::now() + FAST_SETTLE;
        w.check_fast(later);
        assert!(w.turn.fast_tried);
        let deadline = Instant::now() + Duration::from_secs(5);
        while host.utterances.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(host.utterances.lock().unwrap().as_slice(), ["Open Chrome".to_string()], "run locally, no model round-trip");
        let shared = w.shared.lock().unwrap();
        let chrome = json!({ "id": "open_app", "args": { "op": "open", "app": "chrome" } });
        let dup = shared.fast_answer("capability", &chrome, later).expect("the model's own call is answered from the local run");
        assert_eq!(dup["duplicate"], true);
        let raw = json!({ "action": { "type": "open_app", "app": "Google Chrome" } });
        assert!(shared.fast_answer("desktop_action", &raw, later).is_some());
        assert!(shared.fast_answer("capability", &json!({ "id": "system_monitor" }), later).is_none(), "other calls still run");
        assert!(shared.fast_answer("capability", &json!({ "id": "open_app", "args": { "app": "notepad" } }), later).is_none());
        assert!(shared.fast_answer("capability", &chrome, later + FAST_CLAIM_TTL + Duration::from_secs(1)).is_none());
    }

    #[test]
    fn call_ids_run_once_and_repeat_the_same_answer() {
        let mut shared = LinkShared::default();
        assert!(shared.admit("fc-1"));
        assert!(!shared.admit("fc-1"), "a repeated id is not admitted again");
        assert_eq!(shared.cached("fc-1"), Some(None), "still running");
        shared.answered("fc-1", &json!({ "ok": true }));
        assert_eq!(shared.cached("fc-1"), Some(Some(json!({ "ok": true }))));
        for i in 0..LEDGER_SIZE + 10 {
            shared.admit(&format!("x{i}"));
        }
        assert!(shared.ledger.len() <= LEDGER_SIZE, "the ledger is bounded");
    }

    /// Deterministic noise for the fan test.
    pub(super) fn noise(seed: &mut u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((*seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    /// A vowel-like burst: 140 Hz voice with harmonics, 16 kHz.
    pub(super) fn voice(n: usize, offset: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = (i + offset) as f32 / 16_000.0;
                (1..=12).map(|h| (2.0 * std::f32::consts::PI * 140.0 * h as f32 * t).sin() * 0.25 / h as f32).sum::<f32>()
            })
            .collect()
    }

    #[test]
    fn auto_mode_sends_audio_only_while_the_user_speaks_and_opens_fast() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, _events) = worker_with_link(host);
        w.listen = Some(ListenState::new(false, 1_000));
        let mut seed = 7u32;
        // 2 s of fan noise and hum: nothing goes to Gemini
        for i in 0..100 {
            let mut frame = noise(&mut seed, FRAME, 0.004);
            for (k, v) in frame.iter_mut().enumerate() {
                *v += 0.01 * (2.0 * std::f32::consts::PI * 100.0 * (i * FRAME + k) as f32 / 16_000.0).sin();
            }
            w.on_frame(frame);
        }
        assert!(link_messages(&mut link).is_empty(), "silence and fan noise never reach the model");
        assert!(!w.listen.as_ref().unwrap().hearing(Instant::now()), "the orb stays idle on noise");
        // speech: the first audio leaves within three 20 ms frames, with pre-roll
        let mut onset = None;
        for i in 0..25 {
            let mut frame = voice(FRAME, i * FRAME);
            for (v, n) in frame.iter_mut().zip(noise(&mut seed, FRAME, 0.004)) {
                *v += n;
            }
            w.on_frame(frame);
            let sent = link_messages(&mut link);
            if onset.is_none() {
                if let Some(LinkIn::Audio(pcm)) = sent.first() {
                    onset = Some(i + 1);
                    assert!(pcm.len() >= LIVE_PREROLL * 2, "the pre-roll keeps the first syllable ({} bytes)", pcm.len());
                }
            } else {
                assert!(sent.iter().all(|m| matches!(m, LinkIn::Audio(p) if p.len() == FRAME * 2)), "20 ms chunks sent at once");
            }
        }
        let onset = onset.expect("speech opened the uplink");
        assert!(onset * 20 <= 60, "speech onset detected in {} ms", onset * 20);
        assert!(w.listen.as_ref().unwrap().hearing(Instant::now()), "LISTENING only on detected speech");
        // a 700 ms breath mid-sentence does not end the turn (the old 360 ms hangover cut him off here)
        for _ in 0..35 {
            w.on_frame(noise(&mut seed, FRAME, 0.004));
            assert!(
                !link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::StreamEnd)),
                "a thinking pause shorter than the patience never ends the turn"
            );
        }
        for i in 0..10 {
            let mut frame = voice(FRAME, (25 + i) * FRAME);
            for (v, n) in frame.iter_mut().zip(noise(&mut seed, FRAME, 0.004)) {
                *v += n;
            }
            w.on_frame(frame);
        }
        assert!(link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::Audio(_))), "the rest of the sentence still streams");
        // silence: the utterance closes once the patience (1 s) has passed and audioStreamEnd follows
        let mut ended = None;
        for i in 0..100 {
            w.on_frame(noise(&mut seed, FRAME, 0.004));
            if link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::StreamEnd)) {
                ended = Some(i + 1);
                break;
            }
        }
        let ended = ended.expect("end of utterance sent");
        assert!((1_000..=1_200).contains(&(ended * 20)), "end of utterance after {} ms, patience is 1000 ms", ended * 20);
        assert!(w.turn.speech_end.is_some());
        for _ in 0..50 {
            w.on_frame(noise(&mut seed, FRAME, 0.004));
        }
        assert!(link_messages(&mut link).is_empty(), "nothing is sent after the utterance");
    }

    // ----- live spectra ------------------------------------------------------

    #[test]
    fn microphone_spectrum_is_published_while_listening_and_rests_at_zero_after() {
        let (bus, _rx) = EventBus::channel();
        let levels = bus.levels.clone();
        let mut settings = offline_settings();
        settings.route = VoiceRoute::LocalStt { url: "http://127.0.0.1:9/v1/audio/transcriptions".into() };
        settings.whisper_url = "http://127.0.0.1:9/v1/audio/transcriptions".into();
        settings.input_device = Some(TEST_MIC.into());
        let engine = VoiceEngine::start(settings, Arc::new(MockHost::default()), bus, gate());
        engine.send(VoiceCommand::Listen);
        let opened = Instant::now();
        while !engine.status().listening.load(Ordering::SeqCst) && opened.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.status().listening.load(Ordering::SeqCst));
        assert_eq!(levels.input_spectrum(), [0.0; SPECTRUM_BINS], "nothing heard yet");
        let band = crate::spectrum::band_of(1_000.0).unwrap();
        let mut lit = 0.0f32;
        // 200 ms of a 1 kHz tone (shorter than an utterance, so nothing is transcribed).
        for _ in 0..4 {
            engine.tx.send(Msg::TestMic(sine(1_000.0, 16_000, 0.05, 0.3))).unwrap();
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(5));
                let bins = levels.input_spectrum();
                let peak = bins.iter().enumerate().fold(0, |best, (i, v)| if *v > bins[best] { i } else { best });
                if peak.abs_diff(band) <= 1 {
                    lit = lit.max(bins[peak]);
                }
            }
        }
        assert!(lit > 0.3, "the 1 kHz band lights up while listening: {lit}");
        assert!(levels.input_spectrum().iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        engine.send(VoiceCommand::StopListening);
        let stopped = Instant::now();
        while levels.input_spectrum() != [0.0; SPECTRUM_BINS] && stopped.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(levels.input_spectrum(), [0.0; SPECTRUM_BINS], "the spectrum releases to exactly zero");
        assert_eq!(levels.output_spectrum(), [0.0; SPECTRUM_BINS], "nothing was played");
    }

    // ----- platform speech recognizer -------------------------------------------

    #[test]
    fn probed_routes_follow_the_priority_order() {
        let url = "http://127.0.0.1:8080/v1/audio/transcriptions";
        let sys = RouteProbe { whisper_reachable: false, system_stt: Some("windows_speech".into()) };
        let up = RouteProbe { whisper_reachable: true, system_stt: Some("windows_speech".into()) };
        let bare = RouteProbe::default();
        let pick = |stt: &str, key: Option<&str>, probe: &RouteProbe| select_route_probed(true, stt, key, "m", "Charon", url, probe);
        // no key, no server → Windows speech
        assert_eq!(pick("gemini_live", None, &sys), VoiceRoute::SystemStt { engine: "windows_speech".into() });
        // a key wins over everything but an explicit, reachable whisper choice
        assert!(matches!(pick("gemini_live", Some("k"), &up), VoiceRoute::GeminiLive { .. }));
        assert!(matches!(pick("whisper", Some("k"), &up), VoiceRoute::LocalStt { .. }));
        assert!(
            matches!(pick("whisper", Some("k"), &sys), VoiceRoute::LocalStt { .. }),
            "a chosen local server never gives way to the cloud"
        );
        assert!(matches!(pick("openai_stt", Some("k"), &sys), VoiceRoute::GeminiLive { .. }));
        // a reachable server beats the platform recognizer
        assert!(matches!(pick("auto", None, &up), VoiceRoute::LocalStt { .. }));
        // asking for windows_speech gets it even with a key
        assert_eq!(pick("windows_speech", Some("k"), &up), VoiceRoute::SystemStt { engine: "windows_speech".into() });
        // nothing on the machine: keep the configured (unreachable) server
        assert!(matches!(pick("gemini_live", None, &bare), VoiceRoute::LocalStt { .. }));
        assert!(matches!(select_route_probed(true, "auto", None, "m", "C", "", &bare), VoiceRoute::Unavailable { .. }));
        assert!(matches!(select_route_probed(false, "auto", Some("k"), "m", "C", url, &up), VoiceRoute::Unavailable { .. }));
        assert_eq!(describe_route(&VoiceRoute::SystemStt { engine: "windows_speech".into() }), "windows_speech");
    }

    #[test]
    fn settings_apply_the_probe() {
        let mut s = VoiceSettings::default();
        assert!(matches!(s.route, VoiceRoute::LocalStt { .. }));
        s.apply_probe(&RouteProbe { whisper_reachable: false, system_stt: Some("windows_speech".into()) });
        assert_eq!(s.route_label(), "windows_speech");
    }

    #[test]
    fn whisper_probe_detects_a_closed_port_and_parses_urls() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let open = format!("http://127.0.0.1:{port}/v1/audio/transcriptions");
        assert!(whisper_reachable(&open, Duration::from_millis(300)));
        drop(listener);
        assert!(!whisper_reachable(&open, Duration::from_millis(300)), "nothing listens on {open} any more");
        assert!(!whisper_reachable("", Duration::from_millis(300)));
        assert!(
            whisper_reachable("https://api.openai.com/v1/audio/transcriptions", Duration::from_millis(1)),
            "remote endpoints are not probed"
        );
        assert_eq!(url_host_port("http://localhost:8080/v1"), Some(("localhost".into(), 8080)));
        assert_eq!(url_host_port("https://example.com"), Some(("example.com".into(), 443)));
        assert_eq!(url_host_port("http://[::1]:9000/x"), Some(("::1".into(), 9000)));
        assert_eq!(url_host_port("ftp://x"), None);
        assert!(is_local_url("http://127.0.0.1:8080"));
    }

    fn system_settings() -> VoiceSettings {
        let mut settings = offline_settings();
        settings.route = VoiceRoute::SystemStt { engine: "windows_speech".into() };
        settings.tts_provider = "windows_sapi".into();
        settings
    }

    #[test]
    fn system_recognizer_utterances_reach_the_agent_with_partial_captions() {
        let (bus, rx) = EventBus::channel();
        let host = Arc::new(MockHost {
            system_script: Some(vec![
                SystemSttEvent::Ready,
                SystemSttEvent::Partial("what time".into()),
                SystemSttEvent::Final("what time is it".into()),
            ]),
            ..MockHost::default()
        });
        let engine = VoiceEngine::start(system_settings(), host.clone(), bus, gate());
        assert_eq!(engine.route_label(), "windows_speech");
        engine.send(VoiceCommand::Listen);
        let deadline = Instant::now() + Duration::from_secs(5);
        while host.utterances.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(host.utterances.lock().unwrap().as_slice(), ["what time is it".to_string()]);
        assert!(engine.wait_idle(Duration::from_secs(10)));
        assert!(!engine.status().listening.load(Ordering::SeqCst), "push-to-talk closes after one utterance");
        let events = drain(&rx);
        assert!(
            events.iter().any(|e| matches!(e, KratosEvent::Caption { who: Speaker::User, text, partial: true } if text == "what time")),
            "{events:?}"
        );
        assert_eq!(host.system_starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unavailable_system_recognizer_is_explained() {
        let (bus, rx) = EventBus::channel();
        let host = Arc::new(MockHost::default());
        let engine = VoiceEngine::start(system_settings(), host.clone(), bus, gate());
        engine.send(VoiceCommand::Listen);
        assert!(engine.wait_idle(Duration::from_secs(5)));
        assert!(!engine.status().listening.load(Ordering::SeqCst));
        let events = drain(&rx);
        assert!(
            events.iter().any(|e| matches!(e, KratosEvent::Toast { text, .. } if text.contains("Privacy & security › Speech"))),
            "{events:?}"
        );
    }

    /// A Live server driven by `script(connection, message)`; returns everything
    /// it was sent once `connections` sessions ended.
    pub(super) fn scripted_server(
        connections: usize,
        script: impl Fn(usize, &Value) -> Vec<Value> + Send + 'static,
    ) -> (String, std::thread::JoinHandle<Vec<(usize, Value)>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let mut seen = Vec::new();
                for connection in 0..connections {
                    let accepted = tokio::time::timeout(Duration::from_secs(15), listener.accept()).await;
                    let Ok(Ok((tcp, _))) = accepted else { break };
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { continue };
                    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
                        if msg.is_close() {
                            break;
                        }
                        let Ok(text) = msg.to_text() else { continue };
                        let Ok(value) = serde_json::from_str::<Value>(text) else { continue };
                        seen.push((connection, value.clone()));
                        for reply in script(connection, &value) {
                            if let Some(reason) = reply.get("close").and_then(Value::as_str) {
                                let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
                                    code: 1008.into(),
                                    reason: reason.to_string().into(),
                                };
                                let _ = ws.send(tokio_tungstenite::tungstenite::Message::Close(Some(frame))).await;
                                break;
                            }
                            let _ = ws.send(tokio_tungstenite::tungstenite::Message::Text(reply.to_string().into())).await;
                        }
                    }
                }
                seen
            })
        });
        (format!("ws://{addr}/ws"), handle)
    }

    pub(super) fn call_frame(id: &str) -> Value {
        json!({ "toolCall": { "functionCalls": [{ "id": id, "name": "capability", "args": { "id": "system_monitor" } }] } })
    }

    pub(super) fn live_plan(endpoint: String) -> LinkPlan {
        LinkPlan {
            key: "test-key".into(),
            qwen: None,
            configured_model: "test-live-model".into(),
            preferred_model: None,
            demoted: Vec::new(),
            skip: Vec::new(),
            settle: Duration::ZERO,
            resume: None,
            voice: "Charon".into(),
            language: "auto".into(),
            endpoint,
            silence_ms: 1_000,
        }
    }

    /// Read the link thread's events until `done` says so.
    pub(super) fn events_until(rx: &Receiver<Msg>, done: impl Fn(&LiveOut) -> bool) -> Vec<LiveOut> {
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Msg::Live { event, .. }) = rx.recv_timeout(Duration::from_millis(100)) {
                let stop = done(&event);
                events.push(event);
                if stop {
                    break;
                }
            }
        }
        events
    }

    #[test]
    fn a_note_waits_for_the_pending_call_to_be_answered() {
        let (endpoint, server) = scripted_server(1, |_, msg| {
            if msg.get("setup").is_some() {
                vec![json!({ "setupComplete": {} }), call_frame("call-1")]
            } else if msg.get("clientContent").is_some() {
                vec![json!({ "serverContent": { "turnComplete": true } })]
            } else {
                Vec::new()
            }
        });
        let host = Arc::new(MockHost { tool_delay_ms: 300, ..MockHost::default() });
        let (tx, rx) = mpsc::channel::<Msg>();
        let link = spawn_live_link(1, live_plan(endpoint), host, tx, Arc::default()).expect("link thread");
        events_until(&rx, |e| matches!(e, LiveOut::ToolStarted { .. }));
        link.tx.send(LinkIn::Note("carry on".into())).unwrap();
        events_until(&rx, |e| matches!(e, LiveOut::TurnComplete));
        link.tx.send(LinkIn::Close).unwrap();
        let seen = server.join().unwrap();
        let order: Vec<&str> =
            seen.iter().filter_map(|(_, v)| ["toolResponse", "clientContent"].into_iter().find(|k| v.get(*k).is_some())).collect();
        assert_eq!(order, ["toolResponse", "clientContent"], "text during a call cancels it: {seen:?}");
    }

    #[test]
    fn a_cancelled_call_the_model_asks_for_again_runs_once() {
        let (endpoint, server) = scripted_server(1, |_, msg| {
            if msg.get("setup").is_some() {
                // what the service does when text arrives during a call
                vec![
                    json!({ "setupComplete": {} }),
                    call_frame("call-1"),
                    json!({ "toolCallCancellation": { "ids": ["call-1"] } }),
                    call_frame("call-2"),
                ]
            } else if msg.get("toolResponse").is_some() {
                vec![json!({ "serverContent": { "turnComplete": true } })]
            } else {
                Vec::new()
            }
        });
        let host = Arc::new(MockHost { tool_delay_ms: 300, ..MockHost::default() });
        let (tx, rx) = mpsc::channel::<Msg>();
        let link = spawn_live_link(1, live_plan(endpoint), host.clone(), tx, Arc::default()).expect("link thread");
        events_until(&rx, |e| matches!(e, LiveOut::TurnComplete));
        link.tx.send(LinkIn::Close).unwrap();
        let seen = server.join().unwrap();
        assert_eq!(host.tools.lock().unwrap().len(), 1, "the action is not repeated");
        let ids: Vec<&str> = seen.iter().filter_map(|(_, v)| v.pointer("/toolResponse/functionResponses/0/id")?.as_str()).collect();
        assert_eq!(ids, ["call-2"], "only the live id is answered");
    }

    #[test]
    fn an_id_from_an_earlier_session_is_never_left_unanswered() {
        let shared = Arc::new(Mutex::new(LinkShared::default()));
        shared.lock().unwrap().admit("call-1"); // an earlier session took it and dropped
        let (endpoint, server) = scripted_server(1, |_, msg| {
            if msg.get("setup").is_some() {
                vec![json!({ "setupComplete": {} }), call_frame("call-1")]
            } else if msg.get("toolResponse").is_some() {
                vec![json!({ "serverContent": { "turnComplete": true } })]
            } else {
                Vec::new()
            }
        });
        let host = Arc::new(MockHost::default());
        let (tx, rx) = mpsc::channel::<Msg>();
        let link = spawn_live_link(1, live_plan(endpoint), host.clone(), tx, shared).expect("link thread");
        events_until(&rx, |e| matches!(e, LiveOut::TurnComplete));
        link.tx.send(LinkIn::Close).unwrap();
        let seen = server.join().unwrap();
        assert!(host.tools.lock().unwrap().is_empty(), "not run a second time");
        assert_eq!(seen[1].1.pointer("/toolResponse/functionResponses/0/response/ok"), Some(&json!(false)), "{seen:?}");
    }

    #[test]
    fn a_thought_summary_in_the_transcription_is_neither_captioned_nor_logged() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, _link, events) = worker_with_link(host.clone());
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: "open whatsapp".into() });
        for text in
            ["Opening WhatsApp. ", "**Verifying app launch status** \\n\\nSince my last attempt ", "yielded a null trace, I will check."]
        {
            w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: text.into() });
        }
        w.on_live(LiveOut::TurnComplete);
        assert_eq!(host.live_turns.lock().unwrap().as_slice(), [("open whatsapp".to_string(), "Opening WhatsApp.".to_string())]);
        for event in events.try_iter() {
            if let KratosEvent::Caption { text, .. } = event {
                assert!(!text.contains("Verifying") && !text.contains("null trace"), "{text}");
            }
        }
    }

    #[test]
    fn a_model_the_server_keeps_closing_is_tried_last() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, _link, _events) = worker_with_link(host);
        let closed = || Some("live session closed by server: Requested entity was not found. (1008)".to_string());
        for _ in 0..2 {
            w.on_live(LiveOut::Ready { model: "models/shaky".into(), resumed: false });
            w.on_live_closed(closed());
        }
        assert_eq!(w.strikes.get("models/shaky"), Some(&2));
        assert_eq!(w.session_models("models/shaky").last().map(String::as_str), Some("models/shaky"));
        assert!(w.held_session().is_none(), "nor is its session carried on");
    }

    fn notes(sent: &[LinkIn]) -> Vec<String> {
        sent.iter().filter_map(|m| if let LinkIn::Note(text) = m { Some(text.clone()) } else { None }).collect()
    }

    /// A worker that just started running a tool for `request`.
    fn working_on(host: Arc<MockHost>, request: &str) -> LinkedWorker {
        let (mut w, msgs, link, events) = worker_with_link(host);
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: request.into() });
        w.on_live(LiveOut::ToolStarted { name: "capability".into() });
        w.on_live(LiveOut::Run { name: "capability".into() });
        (w, msgs, link, events)
    }

    fn reconnect(w: &mut Worker) -> tokio::sync::mpsc::UnboundedReceiver<LinkIn> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        w.live = Some(LiveLink { id: 2, tx, ready: false, going_away: false, cancelled: Arc::default() });
        w.on_live(LiveOut::Ready { model: "m".into(), resumed: false });
        rx
    }

    #[test]
    fn a_dropped_link_recaps_the_task_after_the_running_call_finished() {
        let (mut w, _m, _link, _e) = working_on(Arc::new(MockHost::default()), "open notepad and write a note");
        w.on_live_closed(Some("socket reset".into()));
        assert_eq!(w.turn.tools_running, 0, "the dead session's call no longer counts");
        let mut link = reconnect(&mut w);
        assert!(notes(&link_messages(&mut link)).is_empty(), "not while the call may still land");
        w.step_done("capability", Some(("capability: Notepad is open", true)), false);
        let sent = notes(&link_messages(&mut link));
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("open notepad and write a note") && sent[0].contains("Notepad is open"), "{}", sent[0]);
    }

    #[test]
    fn a_stalled_task_is_nudged_three_times_then_says_so() {
        let (mut w, _m, mut link, events) = working_on(Arc::new(MockHost::default()), "send the report");
        w.on_live(LiveOut::ToolFinished { name: "capability".into(), ok: true });
        w.step_done("capability", Some(("capability: draft ready", true)), false);
        w.turn = LiveTurn::default();
        link_messages(&mut link);
        let mut now = Instant::now();
        w.watch_task(now);
        assert!(notes(&link_messages(&mut link)).is_empty(), "not before the idle time");
        for nudge in 1..=MAX_WATCHDOG_NUDGES {
            now += WATCHDOG_IDLE + Duration::from_secs(1);
            w.watch_task(now);
            assert_eq!(notes(&link_messages(&mut link)).len(), 1, "nudge {nudge}");
            w.turn = LiveTurn::default();
        }
        now += WATCHDOG_IDLE + Duration::from_secs(1);
        w.watch_task(now);
        assert!(w.task.is_none());
        assert!(events.try_iter().any(|e| matches!(e, KratosEvent::Caption { text, .. } if text == GAVE_UP)));
    }

    #[test]
    fn a_question_or_new_talk_is_not_nudged_and_a_hard_stop_ends_the_task() {
        let (mut w, _m, mut link, _e) = working_on(Arc::new(MockHost::default()), "send the report");
        w.on_live(LiveOut::ToolFinished { name: "capability".into(), ok: true });
        w.step_done("capability", Some(("capability: two files found", true)), false);
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "Which file should I send?".into() });
        w.on_live(LiveOut::TurnComplete);
        link_messages(&mut link);
        w.watch_task(Instant::now() + WATCHDOG_IDLE * 2);
        assert!(notes(&link_messages(&mut link)).is_empty(), "waiting on the user");
        // the answer re-arms the same task
        w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: "the second one".into() });
        w.on_live(LiveOut::ToolStarted { name: "capability".into() });
        let task = &w.task.as_ref().unwrap().task;
        assert_eq!(task.request, "send the report");
        assert!(task.recap().contains("the user answered: the second one"), "{}", task.recap());
        w.gate.hard_stop();
        w.check_halt();
        assert!(w.task.is_none() && w.resume.is_none());
    }

    #[test]
    fn carry_on_sends_the_stored_task_to_the_model() {
        let mut stored = ActiveTask::new("tidy the downloads folder");
        stored.record("files: listed 40 files", true);
        let host = Arc::new(MockHost { stored: Some(stored), ..MockHost::default() });
        let (mut w, _m, mut link, _e) = worker_with_link(host);
        w.live_text("carry on".into());
        let sent = link_messages(&mut link);
        assert!(!sent.iter().any(|m| matches!(m, LinkIn::Text(_))), "the two words alone tell the model nothing");
        let sent = notes(&sent);
        assert!(sent[0].contains("tidy the downloads folder") && sent[0].contains("listed 40 files"), "{}", sent[0]);
    }

    #[test]
    fn a_refused_resume_handle_falls_back_to_a_fresh_session() {
        let (endpoint, server) = scripted_server(2, |connection, msg| match msg.get("setup") {
            Some(_) if connection == 0 => vec![json!({ "close": "BidiGenerateContent session not found" })],
            Some(_) => {
                vec![json!({ "setupComplete": {} }), json!({ "sessionResumptionUpdate": { "newHandle": "h-2", "resumable": true } })]
            }
            None => Vec::new(),
        });
        let (tx, rx) = mpsc::channel::<Msg>();
        let mut plan = live_plan(endpoint);
        plan.resume = Some(("models/test-live-model".into(), "h-1".into()));
        let link = spawn_live_link(1, plan, Arc::new(MockHost::default()), tx, Arc::default()).expect("link thread");
        let events = events_until(&rx, |e| matches!(e, LiveOut::Resumption { .. }));
        link.tx.send(LinkIn::Close).unwrap();
        let seen = server.join().unwrap();
        assert!(matches!(events[0], LiveOut::ResumeRefused), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, LiveOut::Ready { resumed: false, .. })), "{events:?}");
        assert!(matches!(events.last(), Some(LiveOut::Resumption { handle }) if handle == "h-2"), "{events:?}");
        assert_eq!(seen[0].1.pointer("/setup/sessionResumption/handle"), Some(&json!("h-1")));
        assert_eq!(seen[1].1.pointer("/setup/sessionResumption"), Some(&json!({})));
    }

    #[test]
    fn a_recapped_session_cannot_repeat_an_effect_that_already_worked() {
        let shared = Arc::new(Mutex::new(LinkShared::default()));
        let play = json!({ "id": "media_control", "args": { "op": "next" } });
        let key = format!("capability {play}");
        shared.lock().unwrap().record_effect(key.clone(), "capability: skipped".into());
        assert!(shared.lock().unwrap().repeat_of(&key).is_none(), "an ordinary session may repeat");
        shared.lock().unwrap().guard_repeats = true;
        let call = json!({ "toolCall": { "functionCalls": [{ "id": "again", "name": "capability", "args": play }] } });
        let (endpoint, server) = scripted_server(1, move |_, msg| {
            if msg.get("setup").is_some() {
                vec![json!({ "setupComplete": {} }), call.clone()]
            } else if msg.get("toolResponse").is_some() {
                vec![json!({ "serverContent": { "turnComplete": true } })]
            } else {
                Vec::new()
            }
        });
        let host = Arc::new(MockHost::default());
        let (tx, rx) = mpsc::channel::<Msg>();
        let link = spawn_live_link(1, live_plan(endpoint), host.clone(), tx, shared.clone()).expect("link thread");
        events_until(&rx, |e| matches!(e, LiveOut::TurnComplete));
        link.tx.send(LinkIn::Close).unwrap();
        let seen = server.join().unwrap();
        assert!(host.tools.lock().unwrap().is_empty(), "not run again");
        assert!(shared.lock().unwrap().repeat_of(&key).is_none(), "refused once; a later step may need it");
        assert_eq!(seen[1].1.pointer("/toolResponse/functionResponses/0/response/duplicate"), Some(&json!(true)), "{seen:?}");
    }

    #[test]
    fn a_dropped_session_never_runs_its_queued_calls_or_reruns_a_typed_turn() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, _events) = worker_with_link(host.clone());
        w.live_text("delete the old logs".into());
        w.on_live(LiveOut::ToolStarted { name: "capability".into() });
        link_messages(&mut link);
        let cancelled = w.live.as_ref().unwrap().cancelled.clone();
        w.on_live_closed(Some("socket reset".into()));
        assert!(cancelled.load(Ordering::SeqCst));
        assert_eq!((w.turn.tools_running, w.typed_inflight), (0, 0), "the tools ran: the recap carries it, the host does not");
        assert!(w.task.is_some());
    }

    #[test]
    fn reconnecting_backs_off_until_a_turn_works_and_stops_on_a_bad_key() {
        let host = Arc::new(MockHost::default());
        let (mut w, _msgs, mut link, events) = worker_with_link(host);
        w.listen = Some(ListenState::new(false, 1_000));
        for _ in 0..3 {
            w.on_live(LiveOut::Ready { model: "m".into(), resumed: false });
            w.on_live_closed(Some("live session closed by server: Requested entity was not found. (1008)".into()));
        }
        assert!(w.reconnect.failures() >= 3, "setting up again is not success");
        for n in 4..7 {
            w.on_live(LiveOut::Ready { model: "m".into(), resumed: false });
            w.on_live_closed(None);
            assert_eq!(w.reconnect.failures(), n, "a close without a reason counts too");
            assert!(w.reconnect_at.unwrap() > Instant::now() + Duration::from_secs(5));
        }
        // speech in the gap reaches the next session
        w.live_send(LinkIn::Audio(vec![1, 2]));
        assert_eq!(w.gap_audio.len(), 1);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        w.live = Some(LiveLink { id: 9, tx, ready: true, going_away: false, cancelled: Arc::default() });
        w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "Done.".into() });
        w.on_live(LiveOut::TurnComplete);
        assert_eq!(w.reconnect.failures(), 0, "a whole turn is");
        w.stop_listening_now("standby");
        assert_eq!((w.gap_audio.len(), w.gap_bytes), (0, 0), "a closed microphone leaves nothing for a later session");
        w.listen = Some(ListenState::new(false, 1_000));
        w.request = "play the next song".into();
        w.ensure_task();
        {
            let mut s = w.shared.lock().unwrap();
            s.record_effect("k".into(), "skipped".into());
            s.guard_repeats = true;
        }
        w.on_live_closed(Some("live session closed by server: API key not valid. (1007)".into()));
        assert!(w.reconnect_at.is_none() && w.listen.is_none() && w.task.is_none());
        assert!(w.shared.lock().unwrap().repeat_of("k").is_none(), "the next request may do it again");
        assert!(events.try_iter().any(|e| matches!(e, KratosEvent::Caption { text, .. } if text == LINK_REFUSED)));
        link_messages(&mut link);
    }

    #[test]
    fn models_that_keep_failing_are_tried_last() {
        let demoted = vec![realtime::FALLBACK_LIVE_MODELS[0].to_string()];
        let order = model_order(None, realtime::FALLBACK_LIVE_MODELS[0], &demoted);
        assert_eq!(order.len(), realtime::FALLBACK_LIVE_MODELS.len());
        assert_eq!(order[0], realtime::FALLBACK_LIVE_MODELS[1]);
        assert_eq!(order.last(), Some(&demoted[0]));
        assert!(link_error_is_fatal("no live model accepted the session: gone", 2));
        assert!(!link_error_is_fatal("no live model accepted the session: gone", 0));
        assert!(!link_error_is_fatal("live voice read failed: connection reset", 9));
    }
}

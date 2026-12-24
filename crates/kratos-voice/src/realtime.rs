//! Streaming voice session against the Gemini Live API over a secure
//! WebSocket, plus the small routing table that decides whether a turn uses
//! the live model, a local Whisper-compatible server, or nothing at all.
//!
//! Nothing here spawns threads or touches devices; the app drives the session
//! and feeds PCM16 chunks produced by [`crate::audio`].

use base64::Engine as _;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

const LIVE_ENDPOINT: &str =
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// Live models tried in order after the configured one when a model is used up
/// for the day, was renamed or retired, or is not enabled for the key's
/// project: the quickest to act first, the legacy preview last. The duplex
/// model is used only when it was chosen: it answers fast but acts late.
pub const FALLBACK_LIVE_MODELS: [&str; 4] =
    ["models/gemini-4-live", "models/gemini-live-1", "models/gemini-3.8-live", "models/gemini-3.1-flash-live-preview"];

/// Models that keep talking while a tool call runs unless told to wait. The
/// engine answers calls in order, so these are told to block. The extended
/// thinking and duplex variants only work without blocking.
fn async_tools_by_default(model: &str) -> bool {
    let name = model.trim_start_matches("models/");
    ["gemini-live-1", "gemini-4-live", "gemini-3.8-live"].iter().any(|family| name.starts_with(family))
        && !["extended-thinking", "translate"].iter().any(|variant| name.contains(variant))
}

/// `gemini-2.5-flash` → `models/gemini-2.5-flash`; already-prefixed names and
/// surrounding whitespace are normalised.
pub fn normalize_model_name(model: &str) -> String {
    let m = model.trim();
    if m.is_empty() || m.starts_with("models/") || m.starts_with("tunedModels/") {
        m.to_string()
    } else {
        format!("models/{m}")
    }
}

/// The order in which live models are tried: the preferred (last known good)
/// model, the configured model, then [`FALLBACK_LIVE_MODELS`], without
/// duplicates.
pub fn live_model_candidates(preferred: Option<&str>, configured: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let all = preferred.into_iter().chain(std::iter::once(configured)).chain(FALLBACK_LIVE_MODELS.iter().copied());
    for model in all {
        let mut m = crate::models::full_name(model);
        if kratos_core::config::is_retired_live_model(&m) {
            m = FALLBACK_LIVE_MODELS[0].to_string();
        }
        if !m.is_empty() && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// Decide whether a failed session setup is worth retrying with another
/// model. Authentication failures and an unreachable network fail the same
/// way for every model, so they stop the fallback walk.
pub fn setup_error_is_model_specific(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    let auth = ["api key", "api_key", "permission_denied", "permission denied", "unauthenticated", "401", "403", "billing"];
    if auth.iter().any(|needle| e.contains(needle)) {
        return false;
    }
    let network =
        ["connect failed", "dns", "timed out", "connection refused", "network is unreachable", "no route to host", "tls", "certificate"];
    if network.iter().any(|needle| e.contains(needle)) {
        return false;
    }
    true
}

/// A client turn that carries no content: the Live API treats any client
/// content message as an interruption of the generation in progress, and
/// `turnComplete: false` keeps the model from starting a new answer.
pub fn interrupt_message() -> Value {
    json!({ "clientContent": { "turns": [], "turnComplete": false } })
}

/// Settings for one live voice session.
#[derive(Clone, PartialEq)]
pub struct LiveConfig {
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub system_prompt: String,
    pub input_rate: u32,
    pub output_rate: u32,
    pub language: String,
    /// Gemini function declarations offered to the live model.
    pub tools: Vec<Value>,
    /// WebSocket endpoint without the key (defaults to the public endpoint).
    pub endpoint_base: String,
    /// End-of-speech silence in ms (`[voice].patience_ms`).
    pub silence_ms: u32,
    /// Handle of the session to carry on (`sessionResumptionUpdate.newHandle`).
    pub resume: Option<String>,
}

impl LiveConfig {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>, voice: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            model: model.into(),
            voice: voice.into(),
            system_prompt: String::new(),
            input_rate: crate::dsp::STREAM_RATE,
            output_rate: crate::dsp::REPLY_RATE,
            language: String::new(),
            tools: Vec::new(),
            endpoint_base: LIVE_ENDPOINT.to_string(),
            silence_ms: kratos_core::config::PATIENCE_DEFAULT_MS,
            resume: None,
        }
    }

    /// The key-bearing endpoint. Never log the result: it contains the key.
    pub fn endpoint(&self) -> String {
        let base = if self.endpoint_base.trim().is_empty() { LIVE_ENDPOINT } else { self.endpoint_base.trim() };
        format!("{base}?key={}", self.api_key)
    }

    /// Normalise model names such as `gemini-2.5-flash` into `models/...`.
    pub fn model_path(&self) -> String {
        if self.model.starts_with("models/") {
            self.model.clone()
        } else {
            format!("models/{}", self.model)
        }
    }
}

/// The first frame the server expects after the socket opens.
pub fn setup_message(cfg: &LiveConfig) -> Value {
    let mut speech = json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": cfg.voice } } });
    if !cfg.language.trim().is_empty() && cfg.language != "auto" {
        speech["languageCode"] = json!(cfg.language);
    }
    let mut setup = json!({
        "model": cfg.model_path(),
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": speech
        },
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
        "contextWindowCompression": { "slidingWindow": {} },
        "realtimeInputConfig": {
            "automaticActivityDetection": {
                "disabled": false,
                "prefixPaddingMs": 40,
                // patience: a mid-sentence pause is not the end of the turn
                "silenceDurationMs": cfg.silence_ms,
                "endOfSpeechSensitivity": "END_SENSITIVITY_LOW"
            }
        }
    });
    // asking for resumption makes the server send handles
    setup["sessionResumption"] = match &cfg.resume {
        Some(handle) => json!({ "handle": handle }),
        None => json!({}),
    };
    if !cfg.system_prompt.trim().is_empty() {
        setup["systemInstruction"] = json!({ "parts": [{ "text": cfg.system_prompt }] });
    }
    if !cfg.tools.is_empty() {
        let mut tools = cfg.tools.clone();
        if async_tools_by_default(&cfg.model) {
            for tool in &mut tools {
                tool["behavior"] = json!("BLOCKING");
            }
        }
        setup["tools"] = json!([{ "functionDeclarations": tools }]);
    }
    json!({ "setup": setup })
}

/// Reply to one or more `toolCall` function calls.
///
/// `picture` (a JPEG) goes inside the last result. A frame sent as
/// `realtimeInput.video` right before the result never reaches the answer: the
/// service counts no picture for that turn and the model makes one up.
pub fn tool_response_message(responses: &[(String, String, Value)], picture: Option<&[u8]>) -> Value {
    let mut all: Vec<Value> =
        responses.iter().map(|(id, name, response)| json!({ "id": id, "name": name, "response": response })).collect();
    if let (Some(last), Some(jpeg)) = (all.last_mut(), picture.filter(|p| !p.is_empty())) {
        let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
        last["parts"] = json!([{ "inlineData": { "mimeType": "image/jpeg", "data": data } }]);
    }
    json!({ "toolResponse": { "functionResponses": all } })
}

/// One 16-bit little-endian PCM chunk for the live session.
pub fn audio_chunk_message(pcm16le: &[u8], rate: u32) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(pcm16le);
    json!({
        "realtimeInput": {
            "audio": {
                "data": data,
                "mimeType": format!("audio/pcm;rate={rate}")
            }
        }
    })
}

/// A turn KRATOS writes itself, with a JPEG of the screen in it.
pub fn shown_turn_message(text: &str, jpeg: &[u8]) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
    json!({
        "clientContent": {
            "turns": [{ "role": "user", "parts": [{ "inlineData": { "mimeType": "image/jpeg", "data": data } }, { "text": text }] }],
            "turnComplete": true
        }
    })
}

/// Tells the server the user finished speaking so it can answer immediately.
pub fn audio_stream_end_message() -> Value {
    json!({ "realtimeInput": { "audioStreamEnd": true } })
}

/// A text turn typed into the live session.
pub fn text_turn_message(text: &str) -> Value {
    json!({
        "clientContent": {
            "turns": [{ "role": "user", "parts": [{ "text": text }] }],
            "turnComplete": true
        }
    })
}

/// Events decoded from server frames.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    /// The model wants a function executed.
    ToolCall {
        id: String,
        name: String,
        args: Value,
    },
    /// Previously requested calls were cancelled (the user barged in).
    ToolCancel {
        ids: Vec<String>,
    },
    SetupComplete,
    /// Model audio as little-endian PCM16; usually 24 kHz mono.
    Audio {
        pcm16le: Vec<u8>,
        mime: Option<String>,
    },
    /// Transcribed speech (user input or model output).
    Transcript {
        who: TranscriptSource,
        text: String,
    },
    TurnComplete,
    /// The user barged in; discard queued model audio.
    Interrupted,
    /// The server will close soon; reconnect before the deadline.
    GoAway,
    /// A handle a later session can resume this one with.
    Resumption {
        handle: String,
    },
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptSource {
    User,
    Model,
}

fn mime_rate(mime: &str) -> Option<u32> {
    let (_, rate) = mime.split_once("rate=")?;
    rate.trim().parse::<u32>().ok()
}

/// Decode one server frame into zero or more events.
pub fn parse_server_message(value: &Value) -> Vec<LiveEvent> {
    if let Some(usage) = value.get("usageMetadata") {
        crate::link::step(|| format!("usage: {}", usage.get("promptTokensDetails").unwrap_or(usage)));
    }
    let mut events = Vec::new();
    if value.get("setupComplete").is_some() {
        events.push(LiveEvent::SetupComplete);
    }
    if let Some(feedback) = value.pointer("/serverContent/inputTranscription") {
        if let Some(text) = feedback.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                events.push(LiveEvent::Transcript { who: TranscriptSource::User, text: text.to_string() });
            }
        }
    }
    if let Some(feedback) = value.pointer("/serverContent/outputTranscription") {
        if let Some(text) = feedback.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                events.push(LiveEvent::Transcript { who: TranscriptSource::Model, text: text.to_string() });
            }
        }
    }
    if let Some(parts) = value.pointer("/serverContent/modelTurn/parts").and_then(Value::as_array) {
        for part in parts {
            if let Some(inline) = part.get("inlineData") {
                let mime = inline.get("mimeType").and_then(Value::as_str).map(str::to_string);
                let data = inline.get("data").and_then(Value::as_str).unwrap_or("");
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                    if !bytes.is_empty() {
                        events.push(LiveEvent::Audio { pcm16le: bytes, mime });
                    }
                }
            }
            // Text parts are never speech here (sessions are audio): they carry
            // the model's reasoning. What was said is `outputTranscription`.
        }
    }
    if value.pointer("/serverContent/interrupted").and_then(Value::as_bool) == Some(true) {
        events.push(LiveEvent::Interrupted);
    }
    if value.pointer("/serverContent/turnComplete").and_then(Value::as_bool) == Some(true) {
        events.push(LiveEvent::TurnComplete);
    }
    if let Some(calls) = value.pointer("/toolCall/functionCalls").and_then(Value::as_array) {
        for c in calls {
            events.push(LiveEvent::ToolCall {
                id: c.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                name: c.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                args: c.get("args").cloned().unwrap_or_else(|| json!({})),
            });
        }
    }
    if let Some(ids) = value.pointer("/toolCallCancellation/ids").and_then(Value::as_array) {
        events.push(LiveEvent::ToolCancel { ids: ids.iter().filter_map(|v| v.as_str().map(str::to_string)).collect() });
    }
    if let Some(update) = value.get("sessionResumptionUpdate") {
        let handle = update.get("newHandle").and_then(Value::as_str).unwrap_or("");
        if update.get("resumable").and_then(Value::as_bool) == Some(true) && !handle.is_empty() {
            events.push(LiveEvent::Resumption { handle: handle.to_string() });
        }
    }
    if value.get("goAway").is_some() {
        events.push(LiveEvent::GoAway);
    }
    events
}

/// Sample rate advertised by an audio event, defaulting to 24 kHz.
pub fn event_rate(event: &LiveEvent) -> u32 {
    match event {
        LiveEvent::Audio { mime: Some(mime), .. } => mime_rate(mime).unwrap_or(crate::dsp::REPLY_RATE),
        _ => crate::dsp::REPLY_RATE,
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// What one websocket frame meant for the session.
enum Frame {
    Events(Vec<LiveEvent>),
    Skip,
    Closed(Option<String>),
}

fn decode_frame(message: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>) -> Result<Frame, String> {
    match message {
        Some(Ok(Message::Text(text))) => {
            let value: Value = serde_json::from_str(&text).map_err(|e| format!("bad live frame: {e}"))?;
            Ok(Frame::Events(parse_server_message(&value)))
        }
        Some(Ok(Message::Binary(bytes))) => {
            let value: Value = serde_json::from_slice(&bytes).map_err(|e| format!("bad live frame: {e}"))?;
            Ok(Frame::Events(parse_server_message(&value)))
        }
        Some(Ok(Message::Close(frame))) => {
            let reason = frame
                .filter(|f| !f.reason.is_empty())
                .map(|f| format!("live session closed by server: {} ({})", f.reason, u16::from(f.code)));
            Ok(Frame::Closed(reason))
        }
        None => Ok(Frame::Closed(None)),
        Some(Ok(_)) => Ok(Frame::Skip),
        Some(Err(e)) => Err(format!("live voice read failed: {e}")),
    }
}

/// A connected live voice session.
pub struct LiveSession {
    socket: Socket,
    closed: bool,
}

impl LiveSession {
    /// Connect and immediately send the setup frame. Setup completion arrives
    /// as the first [`LiveEvent::SetupComplete`].
    pub async fn connect(cfg: &LiveConfig) -> Result<Self, String> {
        if cfg.api_key.trim().is_empty() {
            return Err("Gemini API key is missing: set GEMINI_API_KEY".into());
        }
        let (mut socket, _) = connect_async(cfg.endpoint())
            .await
            .map_err(|e| format!("live voice connect failed: {}", redact_key(&e.to_string(), &cfg.api_key)))?;
        let setup = setup_message(cfg).to_string();
        socket.send(Message::Text(setup.into())).await.map_err(|e| format!("live voice setup send failed: {e}"))?;
        Ok(Self { socket, closed: false })
    }

    /// Split into independently usable halves so one branch of a
    /// `tokio::select!` can stream microphone audio while another awaits
    /// server frames.
    pub fn split(self) -> (LiveSink, LiveStream) {
        let closed = self.closed;
        let (sink, stream) = self.socket.split();
        (LiveSink { sink, closed }, LiveStream { stream, closed })
    }

    pub async fn send_json(&mut self, value: Value) -> Result<(), String> {
        if self.closed {
            return Err("live voice session is closed".into());
        }
        self.socket.send(Message::Text(value.to_string().into())).await.map_err(|e| format!("live voice send failed: {e}"))
    }

    pub async fn send_audio(&mut self, pcm16le: &[u8], rate: u32) -> Result<(), String> {
        self.send_json(audio_chunk_message(pcm16le, rate)).await
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_json(text_turn_message(text)).await
    }

    pub async fn send_tool_responses(&mut self, responses: &[(String, String, Value)], picture: Option<&[u8]>) -> Result<(), String> {
        self.send_json(tool_response_message(responses, picture)).await
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Cut the model off mid-answer (see [`interrupt_message`]).
    pub async fn interrupt(&mut self) -> Result<(), String> {
        self.send_json(interrupt_message()).await
    }

    /// Await the next server frame and decode its events. Returns an empty
    /// vector for frames that carry nothing useful (pings, unknown payloads).
    pub async fn next_events(&mut self) -> Result<Vec<LiveEvent>, String> {
        if self.closed {
            return Ok(vec![LiveEvent::Closed]);
        }
        loop {
            match decode_frame(self.socket.next().await) {
                Ok(Frame::Events(events)) => return Ok(events),
                Ok(Frame::Skip) => continue,
                Ok(Frame::Closed(reason)) => {
                    self.closed = true;
                    return match reason {
                        Some(r) => Err(r),
                        None => Ok(vec![LiveEvent::Closed]),
                    };
                }
                Err(e) => {
                    self.closed = true;
                    return Err(e);
                }
            }
        }
    }

    pub async fn close(mut self) {
        self.closed = true;
        let _ = self.socket.close(None).await;
    }
}

/// Write half of a split [`LiveSession`].
pub struct LiveSink {
    sink: SplitSink<Socket, Message>,
    closed: bool,
}

impl LiveSink {
    pub async fn send_json(&mut self, value: Value) -> Result<(), String> {
        if self.closed {
            return Err("live voice session is closed".into());
        }
        let result = self.sink.send(Message::Text(value.to_string().into())).await;
        if result.is_err() {
            self.closed = true;
        }
        result.map_err(|e| format!("live voice send failed: {e}"))
    }

    pub async fn send_audio(&mut self, pcm16le: &[u8], rate: u32) -> Result<(), String> {
        self.send_json(audio_chunk_message(pcm16le, rate)).await
    }

    /// A WebSocket ping: keeps an idle session (and the NAT on the way) open.
    pub async fn ping(&mut self) -> Result<(), String> {
        if self.closed {
            return Err("live voice session is closed".into());
        }
        let result = self.sink.send(Message::Ping(Vec::new().into())).await;
        if result.is_err() {
            self.closed = true;
        }
        result.map_err(|e| format!("live voice ping failed: {e}"))
    }

    /// Tell the server's activity detector the microphone closed so it
    /// answers right away.
    pub async fn end_audio_stream(&mut self) -> Result<(), String> {
        self.send_json(audio_stream_end_message()).await
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_json(text_turn_message(text)).await
    }

    pub async fn send_tool_responses(&mut self, responses: &[(String, String, Value)], picture: Option<&[u8]>) -> Result<(), String> {
        self.send_json(tool_response_message(responses, picture)).await
    }

    /// Cut the model off mid-answer (see [`interrupt_message`]).
    pub async fn interrupt(&mut self) -> Result<(), String> {
        self.send_json(interrupt_message()).await
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Send a close frame (best effort) and stop accepting writes.
    pub async fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.sink.send(Message::Close(None)).await;
            let _ = self.sink.close().await;
        }
    }
}

/// Read half of a split [`LiveSession`].
pub struct LiveStream {
    stream: SplitStream<Socket>,
    closed: bool,
}

impl LiveStream {
    /// Await the next meaningful server frame. Cancel-safe: dropping the
    /// future between frames loses nothing, so it can sit in `tokio::select!`.
    pub async fn next_events(&mut self) -> Result<Vec<LiveEvent>, String> {
        if self.closed {
            return Ok(vec![LiveEvent::Closed]);
        }
        loop {
            match decode_frame(self.stream.next().await) {
                Ok(Frame::Events(events)) => return Ok(events),
                Ok(Frame::Skip) => continue,
                Ok(Frame::Closed(reason)) => {
                    self.closed = true;
                    return match reason {
                        Some(r) => Err(r),
                        None => Ok(vec![LiveEvent::Closed]),
                    };
                }
                Err(e) => {
                    self.closed = true;
                    return Err(e);
                }
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

/// Connect, send setup and split the socket in one step.
pub async fn connect_split(cfg: &LiveConfig) -> Result<(LiveSink, LiveStream), String> {
    Ok(LiveSession::connect(cfg).await?.split())
}

/// Remove an API key from an error message before it is shown or logged.
pub fn redact_key(message: &str, key: &str) -> String {
    if key.trim().is_empty() {
        message.to_string()
    } else {
        message.replace(key, "<redacted>")
    }
}

/// Send one complete recorded utterance and collect the reply audio.
///
/// Returns `(reply_pcm16le, reply_rate, transcripts)`. Stops on turn complete,
/// socket close, or when `max_wait` elapses.
pub async fn run_live_turn(
    cfg: &LiveConfig,
    utterance_pcm16le: &[u8],
    input_rate: u32,
    max_wait: Duration,
) -> Result<(Vec<u8>, u32, Vec<String>), String> {
    let mut session = LiveSession::connect(cfg).await?;
    let deadline = tokio::time::Instant::now() + max_wait;
    // Wait for setupComplete before streaming, but do not fail if the server
    // answers directly.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = session.next_events().await?;
            if events.contains(&LiveEvent::Closed) {
                return Err("live session closed before setup completed".to_string());
            }
            if events.contains(&LiveEvent::SetupComplete) {
                return Ok(());
            }
        }
    })
    .await
    .map_err(|_| "timed out waiting for live session setup".to_string())??;

    let chunk_bytes = input_rate as usize / 1000 * 2 * 40; // 40 ms of PCM16
    for chunk in utterance_pcm16le.chunks(chunk_bytes.max(320)) {
        session.send_audio(chunk, input_rate).await?;
    }
    session.send_json(audio_stream_end_message()).await?;

    let mut reply = Vec::new();
    let mut reply_rate = cfg.output_rate;
    let mut transcripts = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let events = match tokio::time::timeout(remaining, session.next_events()).await {
            Ok(Ok(events)) => events,
            Ok(Err(e)) => return Err(e),
            Err(_) => break,
        };
        let mut done = false;
        for event in events {
            match event {
                LiveEvent::Audio { pcm16le, mime } => {
                    if let Some(m) = mime.as_deref().and_then(mime_rate) {
                        reply_rate = m;
                    }
                    reply.extend_from_slice(&pcm16le);
                }
                LiveEvent::Transcript { who: TranscriptSource::Model, text } => transcripts.push(text),
                LiveEvent::TurnComplete | LiveEvent::Closed => done = true,
                LiveEvent::Interrupted => transcript_marker(&mut transcripts),
                _ => {}
            }
        }
        if done || session.is_closed() {
            break;
        }
    }
    session.close().await;
    Ok((reply, reply_rate, transcripts))
}

fn transcript_marker(transcripts: &mut Vec<String>) {
    if transcripts.last().map(|t| t.as_str()) != Some("[interrupted]") {
        transcripts.push("[interrupted]".into());
    }
}

/// How a spoken turn should be handled on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceRoute {
    /// Full duplex speech-to-speech with the Gemini Live model.
    GeminiLive { model: String, voice: String },
    /// Record, transcribe through a local Whisper-compatible HTTP server,
    /// answer through the text brain and speak with native TTS.
    LocalStt { url: String },
    /// The host platform's own speech recognizer (Windows: `Windows.Media.SpeechRecognition`
    /// continuous dictation, see [`crate::engine::VoiceHost::start_system_stt`]) transcribes;
    /// the text brain answers and native TTS speaks. `engine` is the route label.
    SystemStt { engine: String },
    /// Text-only mode.
    Unavailable { reason: String },
}

/// Pick the best available route from configuration and credentials.
pub fn choose_route(
    gemini_key: Option<&str>,
    live_model: &str,
    live_voice: &str,
    local_stt_url: Option<&str>,
    voice_enabled: bool,
) -> VoiceRoute {
    if !voice_enabled {
        return VoiceRoute::Unavailable { reason: "voice is disabled in [voice].enabled".into() };
    }
    if let Some(key) = gemini_key.filter(|k| !k.trim().is_empty()) {
        let _ = key;
        return VoiceRoute::GeminiLive { model: live_model.to_string(), voice: live_voice.to_string() };
    }
    if let Some(url) = local_stt_url.filter(|u| !u.trim().is_empty()) {
        return VoiceRoute::LocalStt { url: url.trim_end_matches('/').to_string() };
    }
    VoiceRoute::Unavailable { reason: "no GEMINI_API_KEY and no [voice].stt_url configured".into() }
}

/// Strip markdown and code fences so speech synthesis reads naturally.
pub fn speakable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut clean = String::with_capacity(trimmed.len());
        for ch in trimmed.chars() {
            match ch {
                '*' | '`' | '#' | '_' | '>' => {}
                _ => clean.push(ch),
            }
        }
        let clean = clean.trim().trim_start_matches(['-', '•']).trim();
        if clean.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(clean);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> LiveConfig {
        let mut c = LiveConfig::new("test-key", "gemini-2.5-flash-native-audio-preview", "Charon");
        c.system_prompt = "You are Kratos.".into();
        c
    }

    #[test]
    fn setup_frame_has_model_and_voice() {
        let msg = setup_message(&cfg());
        assert_eq!(msg["setup"]["model"], "models/gemini-2.5-flash-native-audio-preview");
        assert_eq!(msg["setup"]["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(msg["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Charon");
        assert_eq!(msg["setup"]["systemInstruction"]["parts"][0]["text"], "You are Kratos.");
        assert!(msg["setup"].get("inputAudioTranscription").is_some());
        let vad = &msg["setup"]["realtimeInputConfig"]["automaticActivityDetection"];
        assert_eq!(vad["silenceDurationMs"], 1_000, "default patience");
        assert_eq!(vad["endOfSpeechSensitivity"], "END_SENSITIVITY_LOW", "a pause is not the end of a sentence");
        let mut patient = cfg();
        patient.silence_ms = 1_400;
        assert_eq!(setup_message(&patient)["setup"]["realtimeInputConfig"]["automaticActivityDetection"]["silenceDurationMs"], 1_400);
    }

    #[test]
    fn setup_frame_omits_empty_system_instruction() {
        let mut c = cfg();
        c.system_prompt.clear();
        assert!(setup_message(&c)["setup"].get("systemInstruction").is_none());
        c.model = "models/already-prefixed".into();
        assert_eq!(setup_message(&c)["setup"]["model"], "models/already-prefixed");
    }

    #[test]
    fn endpoint_contains_key_and_config_is_comparable() {
        let c = cfg();
        assert!(c.endpoint().contains("key=test-key"));
        assert!(c.clone() == c);
    }

    #[test]
    fn audio_chunk_is_base64_with_rate() {
        let msg = audio_chunk_message(&[1, 2, 3, 4], 16_000);
        assert_eq!(msg["realtimeInput"]["audio"]["data"], "AQIDBA==");
        assert_eq!(msg["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
        assert_eq!(audio_stream_end_message()["realtimeInput"]["audioStreamEnd"], true);
    }

    #[test]
    fn text_turn_is_a_complete_client_turn() {
        let msg = text_turn_message("status report");
        assert_eq!(msg["clientContent"]["turns"][0]["parts"][0]["text"], "status report");
        assert_eq!(msg["clientContent"]["turnComplete"], true);
    }

    #[test]
    fn parses_setup_audio_and_turn_complete() {
        let audio = base64::engine::general_purpose::STANDARD.encode([9u8, 8, 7, 6]);
        let frame = json!({
            "serverContent": {
                "modelTurn": { "parts": [
                    { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio } },
                    { "text": "Systems nominal." }
                ]},
                "outputTranscription": { "text": "Systems nominal." },
                "turnComplete": true
            }
        });
        let events = parse_server_message(&frame);
        // Transcription events may be emitted before the audio part, so look for
        // the audio event rather than assuming a position.
        assert!(events
            .iter()
            .any(|e| matches!(e, LiveEvent::Audio { pcm16le, mime: Some(m) } if pcm16le == &[9, 8, 7, 6] && m == "audio/pcm;rate=24000")));
        assert!(events.contains(&LiveEvent::Transcript { who: TranscriptSource::Model, text: "Systems nominal.".into() }));
        assert!(events.contains(&LiveEvent::TurnComplete));
    }

    #[test]
    fn parses_setup_complete_interrupt_and_go_away() {
        assert_eq!(parse_server_message(&json!({ "setupComplete": {} })), vec![LiveEvent::SetupComplete]);
        assert_eq!(parse_server_message(&json!({ "serverContent": { "interrupted": true } })), vec![LiveEvent::Interrupted]);
        assert_eq!(parse_server_message(&json!({ "goAway": { "timeLeft": "5s" } })), vec![LiveEvent::GoAway]);
        assert!(parse_server_message(&json!({ "unknown": 1 })).is_empty());
    }

    #[test]
    fn input_transcription_is_attributed_to_user() {
        let events = parse_server_message(&json!({ "serverContent": { "inputTranscription": { "text": "open chrome" } } }));
        assert_eq!(events, vec![LiveEvent::Transcript { who: TranscriptSource::User, text: "open chrome".into() }]);
    }

    #[test]
    fn tool_calls_and_responses_roundtrip() {
        let events = parse_server_message(
            &json!({ "toolCall": { "functionCalls": [{ "id": "fc1", "name": "capability", "args": { "id": "system_monitor" } }] } }),
        );
        assert_eq!(
            events,
            vec![LiveEvent::ToolCall { id: "fc1".into(), name: "capability".into(), args: json!({ "id": "system_monitor" }) }]
        );
        let cancel = parse_server_message(&json!({ "toolCallCancellation": { "ids": ["fc1"] } }));
        assert_eq!(cancel, vec![LiveEvent::ToolCancel { ids: vec!["fc1".into()] }]);
        let result = [("fc1".to_string(), "capability".to_string(), json!({ "ok": true }))];
        let msg = tool_response_message(&result, Some(&[0xff, 0xd8, 0xff]));
        let picture = json!([{ "inlineData": { "mimeType": "image/jpeg", "data": "/9j/" } }]);
        assert_eq!(msg["toolResponse"]["functionResponses"][0]["parts"], picture, "the model sees what the step did");
        let msg = tool_response_message(&result, Some(&[]));
        assert!(msg["toolResponse"]["functionResponses"][0].get("parts").is_none(), "an empty picture ends the session");
        assert_eq!(msg["toolResponse"]["functionResponses"][0]["id"], "fc1");
        assert_eq!(msg["toolResponse"]["functionResponses"][0]["response"]["ok"], true);
    }

    #[test]
    fn setup_carries_tools_and_optional_language() {
        let mut c = cfg();
        c.tools = vec![json!({ "name": "capability", "description": "x", "parameters": { "type": "object", "properties": {} } })];
        let msg = setup_message(&c);
        assert_eq!(msg["setup"]["tools"][0]["functionDeclarations"][0]["name"], "capability");
        assert!(msg["setup"]["generationConfig"]["speechConfig"].get("languageCode").is_none());
        c.language = "en-IN".into();
        assert_eq!(setup_message(&c)["setup"]["generationConfig"]["speechConfig"]["languageCode"], "en-IN");
        c.endpoint_base = "wss://example.test/live".into();
        assert!(c.endpoint().starts_with("wss://example.test/live?key="));
    }

    #[test]
    fn audio_event_rate_reads_mime() {
        let ev = LiveEvent::Audio { pcm16le: vec![], mime: Some("audio/pcm;rate=16000".into()) };
        assert_eq!(event_rate(&ev), 16_000);
        let ev = LiveEvent::Audio { pcm16le: vec![], mime: None };
        assert_eq!(event_rate(&ev), 24_000);
    }

    #[test]
    fn routing_prefers_live_then_local_then_off() {
        assert_eq!(
            choose_route(Some("k"), "m", "Charon", Some("http://localhost:9000"), true),
            VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() }
        );
        assert_eq!(
            choose_route(None, "m", "Charon", Some("http://localhost:9000/"), true),
            VoiceRoute::LocalStt { url: "http://localhost:9000".into() }
        );
        assert!(matches!(choose_route(None, "m", "Charon", None, true), VoiceRoute::Unavailable { .. }));
        assert!(matches!(choose_route(Some("k"), "m", "Charon", None, false), VoiceRoute::Unavailable { .. }));
    }

    #[tokio::test]
    async fn connecting_without_key_fails_fast() {
        let mut c = cfg();
        c.api_key.clear();
        match LiveSession::connect(&c).await {
            Ok(_) => panic!("a session without an API key must be rejected before connecting"),
            Err(err) => assert!(err.contains("GEMINI_API_KEY"), "unexpected error: {err}"),
        }
    }

    #[test]
    fn tools_block_on_the_models_that_would_keep_talking() {
        let behavior = |model: &str| {
            let mut cfg = LiveConfig::new("k", model, "Charon");
            cfg.tools = vec![json!({ "name": "capability" })];
            setup_message(&cfg)["setup"]["tools"][0]["functionDeclarations"][0]["behavior"].clone()
        };
        for model in ["gemini-live-1", "models/gemini-4-live", "gemini-3.8-live"] {
            assert_eq!(behavior(model), json!("BLOCKING"), "{model}");
        }
        for model in ["gemini-3.1-flash-live-preview", "gemini-3.8-live-extended-thinking", "gemini-live-duplex-1"] {
            assert_eq!(behavior(model), Value::Null, "{model}");
        }
    }

    #[test]
    fn model_candidates_dedupe_and_prefer_last_good() {
        let c = live_model_candidates(None, "gemini-2.5-flash-native-audio-preview-12-2025");
        assert_eq!(c[0], kratos_core::config::DEFAULT_LIVE_MODEL, "a retired default is replaced: it breaks on tool calls");
        assert!(c.iter().all(|m| !m.contains("native-audio")), "{c:?}");
        let old = "[voice]\ngemini_model = \"gemini-2.5-flash-native-audio-preview-09-2025\"\n";
        assert_eq!(kratos_core::KratosConfig::from_toml(old).unwrap().voice.gemini_model, FALLBACK_LIVE_MODELS[0]);
        assert_eq!(c.len(), FALLBACK_LIVE_MODELS.len(), "configured model already in the list must not repeat: {c:?}");
        let c = live_model_candidates(Some("models/gemini-live-2.5-flash-preview"), "my-custom-live");
        assert_eq!(c[0], "models/gemini-live-2.5-flash-preview");
        assert_eq!(c[1], "models/my-custom-live");
        assert_eq!(c.len(), FALLBACK_LIVE_MODELS.len() + 2);
        assert_eq!(c.last().map(String::as_str), FALLBACK_LIVE_MODELS.last().copied());
        assert_eq!(normalize_model_name("  tunedModels/x "), "tunedModels/x");
        assert!(live_model_candidates(Some(""), "").iter().all(|m| !m.is_empty()));
    }

    #[test]
    fn model_reasoning_is_never_a_transcript() {
        // the shape of a real leaked frame
        let frame = json!({ "serverContent": {
            "modelTurn": { "parts": [
                { "text": "**Inspecting current screen state** \\n\\nI must avoid repeating the action.", "thought": true },
                { "text": "Since my last attempt yielded a null trace, I will check." }
            ] },
            "outputTranscription": { "text": "Opening WhatsApp." }
        } });
        assert_eq!(
            parse_server_message(&frame),
            [LiveEvent::Transcript { who: TranscriptSource::Model, text: "Opening WhatsApp.".into() }]
        );
    }

    #[test]
    fn setup_errors_are_classified_for_fallback() {
        assert!(setup_error_is_model_specific("live session closed by server: models/gemini-x is not found for API version v1beta, or is not supported for bidiGenerateContent (1008)"));
        assert!(setup_error_is_model_specific("live session closed before setup completed"));
        assert!(setup_error_is_model_specific("live session closed by server: You exceeded your current quota (1011)"));
        assert!(!setup_error_is_model_specific("live session closed by server: API key not valid. Please pass a valid API key. (1007)"));
        assert!(!setup_error_is_model_specific("live voice connect failed: IO error: dns error: failed to lookup address"));
        assert!(!setup_error_is_model_specific("live voice connect failed: HTTP error: 403 Forbidden"));
        assert!(!setup_error_is_model_specific("timed out connecting to the live endpoint"));
    }

    #[test]
    fn interrupt_is_an_empty_incomplete_client_turn() {
        let msg = interrupt_message();
        assert_eq!(msg["clientContent"]["turnComplete"], false);
        assert!(msg["clientContent"]["turns"].as_array().is_some_and(|t| t.is_empty()));
        assert!(msg["clientContent"].get("interrupt").is_none(), "unknown fields make the server drop the session");
    }

    #[test]
    fn keys_are_redacted_from_errors() {
        assert_eq!(redact_key("wss://x?key=abc123 failed", "abc123"), "wss://x?key=<redacted> failed");
        assert_eq!(redact_key("plain", ""), "plain");
    }

    #[test]
    fn speakable_strips_markdown_and_code() {
        let text = "## Status\n**All systems** nominal.\n```rust\nlet x = 1;\n```\n- `cargo` check running";
        assert_eq!(speakable(text), "Status All systems nominal. cargo check running");
    }
}

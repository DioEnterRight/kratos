//! The KRATOS runtime: wires the platform hooks, the hardware safety gate,
//! Cerebro memory, the capability engine, the brain chain, the agent and the
//! voice engine, then runs the background workers that keep the HUD alive:
//!
//! * **dispatcher** — drains [`HudCommand`]s. Safety commands (STOP, the
//!   "stop" directive, RESUME, CANCEL) are handled inline so they never wait
//!   behind a slow model turn; confirmations run on their own short thread.
//!   A directive typed during a live Gemini voice exchange joins that
//!   session (the model answers aloud); every other directive goes to the
//!   agent.
//! * **agent worker** — one directive or briefing at a time, replies spoken
//!   when the spoken-replies chip is on.
//! * **watchers** — telemetry + the vitals sentinel (2 Hz), live counters
//!   and the live brain label (2 s, emitted only on change), timers (1 s),
//!   confirmation expiry (1 s), reminders (15 s), Chronos (`poll_ms`) and
//!   the background watchdog (`watcher_interval_secs`).
//! * **relay** — the Telegram long-poll when `omni_telepathy` is enabled.
//! * **safety listener** — Alt+Space wake, double-Esc kill switch and the
//!   physical-takeover brake from the platform hooks.
//!
//! The HUD's presentation lock (the sealed "SYSTEM LOCKED" vault core) is
//! driven from here too: sealed at boot when `[hud] lock_on_start`, unsealed
//! by the wake hotkey, the mic button and every directive, toggled by the
//! local "unlock" / "lock" reflex phrases (no brain round-trip) and re-sealed
//! after `[hud] relock_after_secs` without user activity. It is presentation
//! only: the safety gate never consults it.
//!
//! Every worker sleeps on a condition variable or a channel timeout, so an
//! idle KRATOS wakes about once per second and shutdown is immediate.

use crate::link::{HudCommand, HudInfo};
use crate::look::{self, Look};
use crate::platform::{self, HotkeyEvent};
use anyhow::Context;
use kratos_actions::agent::tools;
use kratos_actions::brain::{gemini_schema, ToolCall};
use kratos_actions::intent::{self, Intent, IntentContext};
use kratos_actions::timeparse::format_duration;
use kratos_actions::{
    build_brain, truncate, Agent, AgentReply, CapabilityEngine, EngineContext, FallbackBrain, PlatformHooks, Source, CAPABILITIES,
};
use kratos_core::firsthour::{KeyVerdict, STOPPED};
use kratos_core::phrases::plain_reason;
use kratos_core::presence::{IssueSource, Outcome, StepState, UpItem, UpKind};
use kratos_core::sense::pause::{Notice, Urgency};
use kratos_core::settings::{
    account_env, apply_to_toml, engine_fingerprint, validate_key, validate_update, write_setting, Diagnostic, Place, SettingValue,
    ACCOUNT_SLOTS,
};
use kratos_core::{
    Action, AssistantMode, CapabilityOutcome, EventBus, FeedKind, KratosConfig, KratosError, KratosEvent, LiveStats, SafetyGate,
    SafetyMode, Secrets, SettingsSnapshot, SettingsUpdate, Speaker, SystemSnapshot, ToastLevel,
};
use kratos_memory::Cerebro;
use kratos_voice::engine::{FastClaim, RouteProbe, SystemSttGuard, SystemSttSink, VoiceCommand, VoiceEngine, VoiceHost, VoiceSettings};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Channel poll interval for workers that wait on a queue.
const TICK: Duration = Duration::from_millis(250);
/// Telemetry sampling period (2 Hz; the HUD interpolates between samples).
pub const TELEMETRY_PERIOD: Duration = Duration::from_millis(500);
/// How often the live counters and the brain label are re-read.
pub const STATS_PERIOD: Duration = Duration::from_secs(2);
/// Voice route label when `[voice] enabled = false`.
pub const VOICE_DISABLED: &str = "disabled · [voice] enabled = false";
/// How long the runtime waits for a local Whisper server to accept a connection.
pub const WHISPER_PROBE: Duration = Duration::from_millis(300);

/// How the HUD session starts.
#[derive(Debug, Clone, Copy)]
pub struct StartOptions {
    /// The window starts minimized (sign-in entry): never speak the briefing.
    pub minimized: bool,
    /// `kratos run --mode …`: `halted` latches the gate, `listening` opens the mic.
    pub initial_mode: AssistantMode,
    /// Compose the boot briefing (`[general] greet_on_start`).
    pub greet: bool,
}

/// Work for the agent worker.
#[derive(Debug, Clone, PartialEq)]
enum Job {
    Directive(String),
    Briefing,
}

/// A directive that must bypass the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyWord {
    Halt,
    /// Soft stop: cancel the turn, speech and pending calls; no latch.
    Stop,
    Resume,
}

/// A shutdown flag that sleeping workers can wait on.
#[derive(Default)]
struct Signal {
    set: Mutex<bool>,
    cv: Condvar,
}

impl Signal {
    fn trigger(&self) {
        if let Ok(mut set) = self.set.lock() {
            *set = true;
        }
        self.cv.notify_all();
    }

    fn is_set(&self) -> bool {
        self.set.lock().map(|s| *s).unwrap_or(true)
    }

    /// Sleep for up to `timeout`. Returns true when shutdown was requested.
    fn wait(&self, timeout: Duration) -> bool {
        let Ok(guard) = self.set.lock() else { return true };
        if *guard {
            return true;
        }
        match self.cv.wait_timeout_while(guard, timeout, |set| !*set) {
            Ok((set, _)) => *set,
            Err(_) => true,
        }
    }
}

/// Everything a running KRATOS needs, shared by the HUD, the CLI and MCP.
pub struct KratosRuntime {
    pub config: Arc<KratosConfig>,
    pub bus: EventBus,
    pub gate: Arc<SafetyGate>,
    pub memory: Arc<Cerebro>,
    pub engine: Arc<CapabilityEngine>,
    pub brain: Arc<FallbackBrain>,
    pub agent: Arc<Agent>,
    /// Replaced when the SETTINGS panel saves (hot reload).
    voice: RwLock<Option<Arc<VoiceEngine>>>,
    /// This runtime runs a voice engine at all (`run`, `voice` commands).
    with_voice: bool,
    config_path: PathBuf,
    /// The configuration as last saved by the SETTINGS panel (brain and voice
    /// are rebuilt from it; `config` keeps the boot values for everything else).
    live_config: Mutex<Arc<KratosConfig>>,
    /// Serializes settings saves.
    reload: Mutex<()>,
    /// Settings rows waiting to be saved, in the order they were changed, and
    /// whether a worker is draining them.
    setting_jobs: Mutex<(VecDeque<HudCommand>, bool)>,
    /// The last "Run checks" report (Settings › About).
    diagnostics: Mutex<Vec<Diagnostic>>,
    /// Asks the provider about a new key (tests answer themselves).
    key_check: Mutex<crate::firsthour::KeyCheck>,
    speak_replies: AtomicBool,
    busy: AtomicBool,
    stopping: AtomicBool,
    signal: Signal,
    workers: Mutex<Vec<JoinHandle<()>>>,
    pruned: u64,
    /// Counters last sent to the HUD (sent again only when they change).
    last_stats: Mutex<Option<LiveStats>>,
    /// Brain label last sent to the HUD.
    last_brain: Mutex<String>,
    /// The HUD's presentation lock and the relock timer.
    lock: Arc<PresentationLock>,
    /// The paired-phone link (listens only while `[phone]` is on).
    pub phone: Arc<crate::phone::PhoneLink>,
}

impl KratosRuntime {
    /// Build the runtime on the native platform hooks.
    pub fn build(cfg: KratosConfig, config_path: PathBuf, secrets: Secrets, bus: EventBus, with_voice: bool) -> anyhow::Result<Arc<Self>> {
        Self::build_with_hooks(cfg, config_path, secrets, bus, Arc::new(platform::NativeHooks::new()), with_voice)
    }

    /// Build the runtime on explicit hooks (tests and alternative backends).
    pub fn build_with_hooks(
        cfg: KratosConfig,
        config_path: PathBuf,
        secrets: Secrets,
        bus: EventBus,
        hooks: Arc<dyn PlatformHooks>,
        with_voice: bool,
    ) -> anyhow::Result<Arc<Self>> {
        cfg.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
        // Keys saved with `kratos secret set NAME` fill whatever the
        // environment and .env left unset, for the brain, voice, TTS, Whisper,
        // Home Assistant and the relay alike.
        let secrets = with_vault(secrets, &cfg, hooks.as_ref());
        let config = Arc::new(cfg);
        let gate = Arc::new(SafetyGate::new(
            config.safety.deadband_px,
            config.double_esc_window(),
            Duration::from_secs(config.safety.confirm_ttl_secs),
        ));
        // whoever pulls it (a spoken "halt", a runaway loop), every KRATOS process of this session stops
        gate.on_hard_stop(|| {
            platform::set_global_stop(true);
        });
        let memory = open_memory(&config, &config_path)?;
        let phone = crate::phone::PhoneLink::new(hooks.clone());
        let pruned = match memory.prune(config.memory.max_entries) {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("Cerebro prune failed: {e}");
                0
            }
        };
        let ctx = EngineContext {
            config: config.clone(),
            config_path: config_path.clone(),
            secrets: secrets.clone(),
            hooks,
            memory: memory.clone(),
            gate: gate.clone(),
            bus: bus.clone(),
        };
        let engine = Arc::new(CapabilityEngine::new(ctx));
        let brain = build_brain(&config, &secrets);
        engine.set_vision(brain.vision_brain());
        let agent = Arc::new(Agent::new(engine.clone(), brain.clone()));
        // The first "open …" never pays for the Start-menu walk.
        engine.prewarm_app_index();
        // Nor does the first question pay DNS + TCP + TLS to the brain.
        #[cfg(not(test))]
        {
            brain.prewarm_background();
            if config.brain.local_model {
                let (cfg, bus) = (config.brain.clone(), bus.clone());
                std::thread::spawn(move || {
                    if let Some(problem) = kratos_actions::brain::local_model_problem(&cfg) {
                        tracing::warn!("{}", problem.detail);
                        bus.toast(ToastLevel::Warning, problem.plain);
                    }
                });
            }
            kratos_core::latency::LatencyLog::global().set_sink(kratos_core::latency::default_sink());
            crate::speculate::Speculator::global().set_sink(crate::speculate::default_sink());
        }
        let lock = Arc::new(PresentationLock::new(bus.clone()));

        let voice = if with_voice && config.voice.enabled {
            let host: Arc<dyn VoiceHost> = Arc::new(AppVoiceHost::new(agent.clone(), lock.clone()));
            let voice = Arc::new(VoiceEngine::start(probed_voice_settings(&config, &secrets), host, bus.clone(), gate.clone()));
            install_speaker(&engine, Arc::downgrade(&voice));
            Some(voice)
        } else {
            None
        };
        tracing::info!(brain = %brain.labels().join(" → "), voice = voice.is_some(), pruned, "runtime ready");

        let runtime = Arc::new(Self {
            speak_replies: AtomicBool::new(config.voice.enabled && config.voice.speak_replies),
            live_config: Mutex::new(config.clone()),
            config,
            with_voice,
            config_path,
            reload: Mutex::new(()),
            setting_jobs: Mutex::new((VecDeque::new(), false)),
            diagnostics: Mutex::new(Vec::new()),
            key_check: Mutex::new(crate::firsthour::default_check()),
            bus,
            gate,
            memory,
            engine,
            brain,
            agent,
            voice: RwLock::new(voice),
            busy: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            signal: Signal::default(),
            workers: Mutex::new(Vec::new()),
            pruned,
            last_stats: Mutex::new(None),
            last_brain: Mutex::new(String::new()),
            lock,
            phone,
        });
        runtime.phone.attach(&runtime);
        // `kratos_settings` saves through the SETTINGS panel's own path
        runtime.engine.set_settings_port(Some(Arc::new(RuntimeSettings(Arc::downgrade(&runtime)))));
        Ok(runtime)
    }

    /// The check a new key has to pass.
    pub fn key_check(&self) -> crate::firsthour::KeyCheck {
        self.key_check.lock().map(|check| *check).unwrap_or_else(|_| crate::firsthour::default_check())
    }

    #[cfg(test)]
    pub fn set_key_check(&self, check: crate::firsthour::KeyCheck) {
        if let Ok(mut slot) = self.key_check.lock() {
            *slot = check;
        }
    }

    /// The voice engine, when this runtime was built with voice.
    pub fn voice(&self) -> Option<Arc<VoiceEngine>> {
        self.voice.read().ok().and_then(|v| v.clone())
    }

    pub fn speak_replies(&self) -> bool {
        self.speak_replies.load(Ordering::SeqCst)
    }

    /// "ollama · llama3.2 → gemini · gemini-flash-latest → offline"
    pub fn brain_chain(&self) -> String {
        self.brain.labels().join(" → ")
    }

    pub fn voice_route(&self) -> String {
        match self.voice() {
            Some(v) => v.route_label(),
            None if !self.config.voice.enabled => VOICE_DISABLED.into(),
            None => "off · text only".into(),
        }
    }

    /// The brain chain as it stands now: brains cooling down after a failure
    /// drop out, so the label leads with the brain that answers next.
    pub fn live_brain_label(&self) -> String {
        live_chain_label(&self.brain.cooldowns())
    }

    /// Live counters for the HUD, every one read from its real store; `None`
    /// when Cerebro cannot be read right now (the HUD keeps what it has).
    pub fn live_stats(&self) -> Option<LiveStats> {
        let memory = match self.memory.stats() {
            Ok(stats) => stats,
            Err(e) => {
                tracing::debug!("Cerebro stats unavailable: {e}");
                return None;
            }
        };
        // memories and turns follow [memory] mode (RAM in short-term, none when off)
        let mind = self.engine.mind.stats().ok();
        Some(LiveStats {
            memories: mind.as_ref().map_or(memory.memories, |m| m.memories),
            plugins: count_plugins(&self.engine.plugin_dir()) as u64,
            reminders: memory.reminders_open,
            timers: self.engine.timers().len() as u64,
            turns: mind.as_ref().map_or(memory.turns, |m| m.turns),
        })
    }

    /// Send [`KratosEvent::Stats`] when a counter changed since the last
    /// one sent (always when `force`).
    fn publish_stats(&self, force: bool) {
        let Some(stats) = self.live_stats() else { return };
        let changed = match self.last_stats.lock() {
            Ok(mut last) => {
                let changed = force || *last != Some(stats);
                *last = Some(stats);
                changed
            }
            Err(_) => true,
        };
        if changed {
            self.bus.emit(KratosEvent::Stats { stats });
        }
    }

    /// Report what is wrong with the model chain and what is coming up
    /// (timers, reminders, meetings). The bus sends only changes.
    fn publish_presence(&self) {
        self.bus.health(IssueSource::Brain, self.brain.health());
        let now_ms = kratos_core::unix_ms();
        let now = (now_ms / 1000) as i64;
        let mut items: Vec<UpItem> = self
            .engine
            .timers()
            .iter()
            .map(|t| UpItem {
                kind: UpKind::Timer,
                label: t.label.clone(),
                // the end time to the nearest second, so an unchanged timer reads as unchanged
                at_unix: ((now_ms + t.remaining().as_millis() as u64 + 500) / 1000) as i64,
            })
            .collect();
        if let Ok(reminders) = self.memory.reminders_open(kratos_core::presence::MAX_UP_NEXT) {
            items.extend(reminders.into_iter().map(|r| UpItem { kind: UpKind::Reminder, label: r.text, at_unix: r.due_at }));
        }
        items.extend(self.engine.proactive.meetings().into_iter().filter(|m| m.starts_at >= now).map(|m| UpItem {
            kind: UpKind::Meeting,
            label: m.title,
            at_unix: m.starts_at,
        }));
        self.bus.up_next(items);
    }

    /// Send [`KratosEvent::Brain`] when the live brain label changed (always
    /// when `force`).
    fn publish_brain(&self, force: bool) {
        let label = self.live_brain_label();
        let changed = match self.last_brain.lock() {
            Ok(mut last) => {
                let changed = force || *last != label;
                if changed {
                    last.clone_from(&label);
                }
                changed
            }
            Err(_) => true,
        };
        if changed {
            self.bus.emit(KratosEvent::Brain { label });
        }
    }

    /// Static facts for the HUD chrome.
    pub fn hud_info(&self) -> HudInfo {
        HudInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            brain: self.brain_chain(),
            voice_route: self.voice_route(),
            capabilities: CAPABILITIES.len(),
            plugins: count_plugins(&self.engine.plugin_dir()),
            memories: self.memory.stats().map(|s| s.memories).unwrap_or(0),
            host: host_label(),
            settings: self.settings_snapshot(),
        }
    }

    /// The configuration as last saved from the SETTINGS panel.
    pub fn live_config(&self) -> Arc<KratosConfig> {
        self.live_config.lock().map(|c| c.clone()).unwrap_or_else(|_| self.config.clone())
    }

    /// Reply style (`[persona].style`) as last saved.
    pub fn live_style(&self) -> String {
        self.live_config().persona.style.clone()
    }

    /// What the SETTINGS panel shows: key presence is re-read from the
    /// environment, `.env` and the DPAPI vault (never the values).
    pub fn settings_snapshot(&self) -> SettingsSnapshot {
        let live = self.live_config();
        let hooks = self.engine.ctx.hooks.clone();
        let secrets = with_vault(crate::commands::env_secrets(&self.config_path), &live, hooks.as_ref());
        // alerts can also be changed by voice, which saves without a reload
        let mut cfg = (*live).clone();
        cfg.proactive = self.engine.proactive.proactive_config();
        let mut snap = SettingsSnapshot::from_config(
            &cfg,
            // connector credentials are not in `secret_names`, so ask the vault directly too
            |name| secrets.has(name) || vault_load(hooks.as_ref(), name).is_some(),
            &self.brain_chain(),
            &self.voice_route(),
            self.speak_replies(),
            &self.config_path.display().to_string(),
        );
        snap.learnings = crate::memory::learning_views(&self.engine.mind);
        snap.voices = platform::speech_voices();
        snap.voiceprint = crate::voicelock::exists();
        snap.wake.enrolled = crate::wakeword::exists();
        let startup = platform::startup_state();
        snap.wake.startup_registered = startup.active();
        // an entry made with `kratos startup enable` shows as on (saving keeps it)
        snap.wake.start_with_windows |= startup.command.is_some();
        snap.values.insert("general.startup".into(), SettingValue::Bool(snap.wake.start_with_windows));
        if self.with_voice {
            let names = |list: Result<Vec<kratos_voice::audio::AudioDeviceInfo>, String>| {
                list.map(|l| l.into_iter().map(|d| d.name).collect()).unwrap_or_default()
            };
            snap.input_devices = names(kratos_voice::audio::list_input_devices());
            snap.output_devices = names(kratos_voice::audio::list_output_devices());
        }
        snap.full_access = crate::fullaccess::cached();
        snap.diagnostics = self.diagnostics.lock().map(|d| d.clone()).unwrap_or_default();
        snap.talk_hint = crate::firsthour::talk_hint(self);
        snap
    }

    /// One Settings row. The file is read under the save lock and only this key
    /// is rewritten. Returns a note worth telling the user, if any.
    pub fn set_setting(&self, key: &str, value: &SettingValue) -> Result<Option<String>, String> {
        if key == "safety.confirm_destructive" && value.as_bool() != Some(true) {
            return Err("Turning confirmations off needs your hold.".into());
        }
        if key == "sense.clipboard_guard" && value.as_bool() != Some(true) {
            return Err("Turning the clipboard guard off needs your hold.".into());
        }
        if key == "voice.voice_mode" && value.as_str() == Some("wake_word") && !crate::wakeword::exists() {
            return Err("Record your wake phrase first.".into());
        }
        self.save_config_with(|existing| write_setting(existing, key, value))?;
        Ok(match (key, value.as_bool()) {
            ("general.startup", Some(on)) => crate::startup::register(on),
            _ => None,
        })
    }

    /// Store or remove one of the Settings credentials in the vault and rebuild
    /// whatever uses it.
    /// A new key is checked with its provider first; a refused one stores nothing.
    /// Returns what to tell the owner.
    pub fn set_secret(&self, name: &str, value: Option<&kratos_core::SecretValue>) -> Result<String, String> {
        let cfg = self.live_config();
        if !ACCOUNT_SLOTS.iter().any(|(id, _)| account_env(&cfg, id).as_deref() == Some(name)) {
            return Err("That is not a key Settings manages.".into());
        }
        let keys = match value {
            Some(value) => {
                let clean = validate_key(value.expose()).map_err(|e| format!("The key was not saved: {e}."))?;
                Some(crate::firsthour::store_keys(self, &[(name.to_string(), kratos_core::SecretValue::new(clean))])?)
            }
            None => {
                let hooks = self.engine.ctx.hooks.as_ref();
                hooks
                    .system_control("secret_remove", &json!({ "name": name }))
                    .map_err(|e| format!("Windows could not update the key: {e}"))?;
                None
            }
        };
        self.rebuild_engine();
        Ok(match keys {
            Some(keys) => crate::firsthour::stored_line(self, &keys).unwrap_or_else(|| "Key saved.".into()),
            None => "Key removed.".into(),
        })
    }

    /// Save a row change on the settings worker, keeping the order of changes.
    fn queue_setting(self: &Arc<Self>, job: HudCommand) {
        let start = match self.setting_jobs.lock() {
            Ok(mut jobs) => {
                jobs.0.push_back(job);
                !std::mem::replace(&mut jobs.1, true)
            }
            Err(_) => return,
        };
        if start {
            self.spawn("settings", |rt| loop {
                let job = match rt.setting_jobs.lock() {
                    Ok(mut jobs) => {
                        let job = jobs.0.pop_front();
                        jobs.1 = job.is_some();
                        job
                    }
                    Err(_) => None,
                };
                let Some(job) = job else { break };
                rt.run_setting(job);
                // publish once the queue is drained, so a later change never flashes back
                if rt.setting_jobs.lock().is_ok_and(|jobs| jobs.0.is_empty()) {
                    rt.publish_settings(false);
                }
            });
        }
    }

    fn run_setting(&self, job: HudCommand) {
        let outcome = match job {
            HudCommand::SetSetting { key, value } => self.set_setting(&key, &value).map(|note| {
                if let Some(note) = note {
                    self.bus.toast(ToastLevel::Info, note);
                }
                if key.starts_with("brain.local") {
                    let brain = self.live_config.lock().map(|c| c.brain.clone()).unwrap_or_default();
                    if let Some(problem) = kratos_actions::brain::local_model_problem(&brain) {
                        tracing::warn!("{}", problem.detail);
                        self.bus.toast(ToastLevel::Warning, problem.plain);
                    }
                }
            }),
            HudCommand::Secret { name, value } => self.set_secret(&name, value.as_ref()).map(|line| self.bus.toast(ToastLevel::Info, line)),
            _ => Ok(()),
        };
        if let Err(e) = outcome {
            tracing::warn!("setting not saved: {e}");
            self.bus.toast(ToastLevel::Warning, format!("Couldn't save. {e}"));
        }
    }

    /// Settings › About › Diagnostics.
    fn run_diagnostics(&self, copy: bool) {
        if copy {
            let lines: Vec<Diagnostic> = self.diagnostics.lock().map(|d| d.clone()).unwrap_or_default();
            let mut text = format!("KRATOS {} diagnostics\n", env!("CARGO_PKG_VERSION"));
            for d in &lines {
                let mark = ["ok", "check", "fail"][usize::from(d.level.min(2))];
                text.push_str(&format!("[{mark}] {}: {}\n", d.label, d.detail));
            }
            match self.engine.ctx.hooks.system_control("clipboard", &json!({ "op": "set", "text": text })) {
                Ok(_) => self.bus.toast(ToastLevel::Info, "Report copied."),
                Err(e) => self.bus.toast(ToastLevel::Warning, format!("Couldn't copy the report. {e}")),
            }
            return;
        }
        let cfg = self.live_config();
        let hooks = self.engine.ctx.hooks.clone();
        let secrets = with_vault(crate::commands::env_secrets(&self.config_path), &cfg, hooks.as_ref());
        let report = crate::doctor::run(&cfg, &self.config_path, hooks.as_ref(), &secrets);
        let lines = report
            .checks
            .into_iter()
            .map(|c| Diagnostic {
                level: match c.level {
                    kratos_core::HealthLevel::Ok => 0,
                    kratos_core::HealthLevel::Warn => 1,
                    kratos_core::HealthLevel::Fail => 2,
                },
                label: c.label,
                detail: c.detail,
            })
            .collect();
        if let Ok(mut slot) = self.diagnostics.lock() {
            *slot = lines;
        }
        self.publish_settings(false);
    }

    fn open_place(&self, place: Place) {
        let target = match place {
            Place::Settings => self.config_path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
            Place::Logs => crate::logging::log_dir().display().to_string(),
            Place::SoundSettings => "ms-settings:sound".to_string(),
            Place::GeminiKeys => "https://aistudio.google.com/apikey".to_string(),
            Place::GoogleConsole => "https://console.cloud.google.com/apis/credentials".to_string(),
            Place::GithubTokens => "https://github.com/settings/tokens".to_string(),
            Place::SpotifyApps => "https://developer.spotify.com/dashboard".to_string(),
        };
        if let Err(e) = self.engine.ctx.hooks.open_target(&target, &[]) {
            self.bus.toast(ToastLevel::Warning, format!("Couldn't open it. {e}"));
        }
    }

    /// Edit kratos.toml with `edit` (current text in, new text out), write it
    /// atomically and hot-reload, serialized with every other settings save.
    pub fn save_config_with(&self, edit: impl FnOnce(Option<&str>) -> Result<String, String>) -> Result<(), String> {
        let _serial = self.reload.lock();
        let text = kratos_core::configstore::update(&self.config_path, edit)?;
        self.reload_with(KratosConfig::from_toml(&text).map_err(|e| e.to_string())?, false);
        Ok(())
    }

    /// Rebuild the voice engine and brain even though kratos.toml did not change
    /// (a new voiceprint or wake recording lives outside it).
    pub fn rebuild_engine(&self) {
        let _serial = self.reload.lock();
        self.reload_with((*self.live_config()).clone(), true);
    }

    /// Like [`Self::save_config_with`] for a switch that is already in force:
    /// the file and the live configuration follow, nothing is restarted.
    pub fn save_applied_config(&self, edit: impl FnOnce(Option<&str>) -> Result<String, String>) -> Result<(), String> {
        let _serial = self.reload.lock();
        let text = kratos_core::configstore::update(&self.config_path, edit)?;
        let cfg = Arc::new(KratosConfig::from_toml(&text).map_err(|e| e.to_string())?);
        if let Ok(mut live) = self.live_config.lock() {
            *live = cfg.clone();
        }
        self.agent.set_live_config(cfg);
        Ok(())
    }

    /// Switch `[voice].voice_lock` in kratos.toml and hot-reload the voice
    /// engine (enrollment finished / voice lock reset).
    pub fn set_voice_lock(&self, on: bool) -> Result<(), String> {
        let _serial = self.reload.lock();
        let text = kratos_core::configstore::update(&self.config_path, |old| kratos_core::settings::set_voice_lock_in_toml(old, on))?;
        // a re-recorded voiceprint must be loaded even when the switch did not move
        self.reload_with(KratosConfig::from_toml(&text).map_err(|e| e.to_string())?, true);
        Ok(())
    }

    /// Send the panel a fresh snapshot (`open` asks the HUD to show the panel).
    pub fn publish_settings(&self, open: bool) {
        self.bus.emit(KratosEvent::Settings { snapshot: Box::new(self.settings_snapshot()), open });
        if open {
            self.bus.emit(KratosEvent::Summon);
        }
    }

    /// [`Self::apply_checked`], returning the new voice route label.
    pub fn apply_settings(&self, update: SettingsUpdate) -> Result<String, String> {
        self.apply_checked(update)?;
        Ok(self.voice_route())
    }

    /// Keys → checked with their provider, then the DPAPI vault; everything
    /// else → kratos.toml; then hot reload. A refused key saves nothing.
    fn apply_checked(&self, mut update: SettingsUpdate) -> Result<Vec<(&'static str, KeyVerdict)>, String> {
        validate_update(&mut update)?;
        let keys = crate::firsthour::store_keys(self, &update.keys)?;
        let path = &self.config_path;
        let text = kratos_core::configstore::update(path, |old| apply_to_toml(old, &update))?;
        let cfg = KratosConfig::from_toml(&text).map_err(|e| e.to_string())?;
        tracing::info!(keys = update.keys.len(), path = %path.display(), "settings saved");
        self.reload_with(cfg, !update.keys.is_empty());
        Ok(keys)
    }

    /// Apply `cfg` to the running app. The brain chain and the voice engine are
    /// rebuilt only when something they are built from changed (or `rebuild`
    /// says a key or recording did), so an unrelated switch never drops a
    /// conversation.
    fn reload_with(&self, cfg: KratosConfig, rebuild: bool) {
        let rebuild = rebuild || engine_fingerprint(&self.live_config()) != engine_fingerprint(&cfg);
        let hooks = self.engine.ctx.hooks.clone();
        let secrets = with_vault(crate::commands::env_secrets(&self.config_path), &cfg, hooks.as_ref());
        if rebuild {
            let brain = build_brain(&cfg, &secrets);
            self.brain.replace_chain(&brain);
            #[cfg(not(test))]
            self.brain.prewarm_background();
            self.engine.set_vision(self.brain.vision_brain());
        }
        self.agent.set_style(&cfg.persona.style);
        self.agent.memory.configure(&cfg.memory);
        self.engine.proactive.reconfigure(&cfg);
        self.engine.sense.set_config(cfg.sense.clone());
        self.engine.set_auto_draw(cfg.hud.auto_draw);
        let phone = cfg.phone.clone();
        self.speak_replies.store(cfg.voice.enabled && cfg.voice.speak_replies, Ordering::SeqCst);
        let cfg = Arc::new(cfg);
        if let Ok(mut live) = self.live_config.lock() {
            *live = cfg.clone();
        }
        // owner instructions, names and the About block follow the save in the next prompt
        self.agent.set_live_config(cfg.clone());
        if self.with_voice && rebuild {
            let next = cfg.voice.enabled.then(|| {
                let host: Arc<dyn VoiceHost> = Arc::new(AppVoiceHost::new(self.agent.clone(), self.lock.clone()).with_config(cfg.clone()));
                // the old engine finishes its sentence; hands-free listening carries over
                let settings = probed_voice_settings(&cfg, &secrets);
                Arc::new(VoiceEngine::start_after(self.voice(), settings, host, self.bus.clone(), self.gate.clone()))
            });
            if let Some(voice) = &next {
                install_speaker(&self.engine, Arc::downgrade(voice));
            }
            let previous = self.voice.write().ok().map(|mut slot| std::mem::replace(&mut *slot, next));
            // the new engine closes the old one; with voice off, dropping it joins its thread
            drop(previous);
            if self.voice().is_none() {
                self.bus.emit(KratosEvent::Voice {
                    active: false,
                    route: self.voice_route(),
                    detail: "voice input is off in kratos.toml".into(),
                });
            }
        }
        if platform::hooks_running() {
            self.arm_push_to_talk();
        }
        // after the new configuration is live: the link reads it
        self.phone.apply(&phone);
        self.publish_brain(rebuild);
    }

    /// ", sir" — or nothing when no honorific or name is configured.
    fn comma_address(&self) -> String {
        let address = self.config.address();
        if address.is_empty() {
            String::new()
        } else {
            format!(", {address}")
        }
    }

    /// Caption a line from KRATOS and optionally speak it.
    pub fn announce(&self, text: &str, speak: bool) {
        self.bus.caption(Speaker::Kratos, text, false);
        if speak {
            self.speak(text);
        }
    }

    /// Speak a reply or announcement through the voice engine (no-op without
    /// voice), capped to two short sentences ([`kratos_core::persona::spoken`]).
    pub fn speak(&self, text: &str) {
        if let Some(voice) = self.voice() {
            voice.speak(&kratos_core::persona::spoken(text));
        }
    }

    fn voice_command(&self, cmd: VoiceCommand, notify_missing: bool) {
        // voice lock enrollment owns the microphone: nothing may listen (or reach a model) meanwhile
        if (crate::voicelock::enrolling() || crate::wakeword::enrolling()) && matches!(cmd, VoiceCommand::Listen | VoiceCommand::Toggle) {
            self.bus.toast(ToastLevel::Info, "Finish (or cancel) voice lock enrollment first.");
            return;
        }
        // a stopped or blocked microphone says what to do instead of failing in silence
        if matches!(cmd, VoiceCommand::Listen | VoiceCommand::Toggle) && !self.mic_open() {
            if let Some(line) = crate::firsthour::mic_refusal(self) {
                crate::firsthour::show_refusal(self, line);
                return;
            }
        }
        match self.voice() {
            Some(voice) => voice.send(cmd),
            None if notify_missing => {
                self.bus.emit(KratosEvent::Voice {
                    active: false,
                    route: self.voice_route(),
                    detail: "Voice is off for this session.".into(),
                });
                self.bus.toast(ToastLevel::Warning, "Voice is off for this session. Type what you need instead.");
            }
            None => {}
        }
    }

    // ------------------------------------------------------------------
    // Safety controls (local)
    // ------------------------------------------------------------------

    /// Classify directives that must never wait behind a running turn.
    pub fn safety_word(&self, text: &str) -> Option<SafetyWord> {
        let ctx = IntentContext {
            assistant: self.config.general.assistant_name.to_uppercase(),
            address: self.config.address(),
            workspaces: self.config.workspaces.keys().cloned().collect(),
        };
        match intent::parse(text, &ctx) {
            Intent::Halt => Some(SafetyWord::Halt),
            Intent::Stop => Some(SafetyWord::Stop),
            Intent::Resume => Some(SafetyWord::Resume),
            _ => None,
        }
    }

    /// Classify a presentation-lock phrase (see [`lock_word`]).
    pub fn lock_word(&self, text: &str) -> Option<LockWord> {
        lock_word(text, &self.config.general.assistant_name, &self.config.address())
    }

    /// The local lock/unlock reflex: no brain round-trip, presentation only.
    fn lock_reflex(&self, text: &str, word: LockWord) {
        self.bus.caption(Speaker::User, text, false);
        let line = self.lock.reflex(word);
        self.announce(line, self.speak_replies());
    }

    /// KRATOS's own voice is playing.
    pub fn speaking(&self) -> bool {
        self.voice().is_some_and(|v| v.status().speaking.load(Ordering::SeqCst))
    }

    /// The microphone is open (in continuous mode: all the time).
    pub fn mic_open(&self) -> bool {
        self.voice().is_some_and(|v| v.status().listening.load(Ordering::SeqCst))
    }

    /// A spoken answer is being worked out or played. An open microphone alone
    /// does not count; the sense features hear speech through the mode.
    pub fn voice_busy(&self) -> bool {
        self.voice().is_some_and(|v| {
            let status = v.status();
            status.speaking.load(Ordering::SeqCst) || status.thinking.load(Ordering::SeqCst)
        })
    }

    /// Nothing is running, listening, speaking or awaiting a confirmation and
    /// no hard stop is latched: the only time the HUD may re-seal itself.
    fn quiet(&self) -> bool {
        !self.busy.load(Ordering::SeqCst) && self.gate.mode() == SafetyMode::Idle && self.voice().is_none_or(|v| !v.status().is_busy())
    }

    /// Latch the hard stop and tell every surface.
    pub fn hard_stop(&self, reason: &str) {
        self.gate.hard_stop();
        kratos_actions::selflearn::playbooks::discard(&self.agent.engine);
        // Every other KRATOS process of this session (`kratos mcp`, console
        // tools) halts too; only a local resume clears the shared latch.
        platform::set_global_stop(true);
        self.halted_events(reason);
    }

    /// Mirror the session-wide stop latch (raised by double-Esc or by another
    /// KRATOS process) into this runtime's gate. Returns true when it latched now.
    pub fn sync_global_stop(&self) -> bool {
        if platform::global_stop_active() && self.gate.mode() != SafetyMode::Stopped {
            self.gate.hard_stop();
            self.halted_events("Hard stop raised by the kill switch or another KRATOS window");
            return true;
        }
        false
    }

    fn halted_events(&self, reason: &str) {
        self.bus.mode(AssistantMode::Halted);
        self.bus.emit(KratosEvent::Halted { reason: reason.to_string() });
        self.engine.stop_pending_power();
        self.bus.confirm(None);
        self.bus.feed(FeedKind::Safety, "HARD STOP", format!("{reason}. {STOPPED}"), Some(true), None);
        if let Some(voice) = self.voice() {
            voice.send(VoiceCommand::Interrupt);
        }
        tracing::warn!(%reason, "hard stop latched");
    }

    /// Release a latched hard stop. Only local surfaces (HUD keyboard and
    /// mouse, the console) call this; MCP and the relay never can.
    pub fn resume_local(&self) -> bool {
        let shared = platform::global_stop_active();
        platform::set_global_stop(false);
        let local = self.gate.clear_stop_locally();
        if local || shared {
            self.bus.emit(KratosEvent::Resumed);
            self.bus.mode(AssistantMode::Idle);
            self.bus.feed(FeedKind::Safety, "RESUMED", "You lifted the hard stop.", Some(true), None);
            self.announce("I'm back.", self.speak_replies());
            true
        } else {
            self.announce("Nothing was stopped; all is well.", false);
            false
        }
    }

    /// Dismiss the pending confirmation (`None` = whatever is pending).
    pub fn cancel(&self, id: Option<&str>) -> bool {
        let card = self.gate.pending_view().map(|v| v.id);
        let cancelled = self.gate.cancel_local(id);
        self.bus.confirm(self.gate.pending_view());
        if let Some(card) = card.filter(|_| cancelled) {
            self.agent.withdrawn(&card, "declined by the owner");
            self.tell_live("(KRATOS system note: the owner declined that card on this PC; it did not run. Do not ask for it again.)");
        }
        if cancelled {
            self.bus.task_finish(true);
            self.bus.feed(FeedKind::Safety, "Cancelled", "The pending action was dismissed; nothing ran.", Some(true), None);
            self.announce(&format!("Cancelled{}.", self.comma_address()), false);
            self.settle_mode();
        }
        cancelled
    }

    /// Execute the action behind a local confirmation, exactly as reviewed.
    /// Returns `None` when the id is unknown or the prompt expired.
    pub fn confirm(&self, id: &str) -> Option<CapabilityOutcome> {
        let Some(ticket) = self.gate.confirm_local(id) else {
            self.bus.confirm(self.gate.pending_view());
            self.bus.feed(FeedKind::Safety, "Confirmation unavailable", "It expired or was replaced; nothing ran.", Some(false), None);
            self.announce("That waited too long, so nothing ran. Please ask again.", false);
            return None;
        };
        let action = ticket.action().clone();
        self.bus.confirm(None);
        self.bus.mode(AssistantMode::Executing);
        self.bus.feed(FeedKind::Safety, "CONFIRMED", action.summary(), Some(true), None);
        let started = Instant::now();
        let outcome = {
            // the owner's hold covers exactly this action
            let _approved = kratos_core::gate::approve();
            execute_action(&self.engine, &action)
        };
        self.gate.end_run();
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        let kind = if outcome.ok { FeedKind::Result } else { FeedKind::Error };
        self.bus.feed(kind, action.summary(), truncate(&outcome.summary, 220), Some(outcome.ok), Some(ms));
        // the step that waited for this OK, and its row in Activity
        let (sentence, step, result) = if outcome.ok {
            (format!("Approved: {}", action.summary()), StepState::Done, Outcome::Done)
        } else {
            (format!("Couldn't finish that. {}", plain_reason(&outcome.summary)), StepState::Failed, Outcome::Failed)
        };
        self.bus.task_settle(&sentence, step);
        self.bus.activity(sentence, result);
        let line = if outcome.ok { outcome.summary.clone() } else { format!("I couldn't do that. {}", outcome.summary) };
        self.announce(&truncate(&line, 400), self.speak_replies());
        // the rest of the request, or word to the live voice model
        match self.agent.approved(id, &outcome) {
            Some(reply) if self.speak_replies() && !reply.text.trim().is_empty() => self.speak(&reply.text),
            Some(_) => {}
            None => {
                let how = if outcome.ok { "ran" } else { "failed" };
                self.tell_live(&format!(
                    "(KRATOS system note: the owner approved the card on this PC and the step {how}; the result was shown and spoken. \
Do what is left of the request. If nothing is left, stay silent.)"
                ));
            }
        }
        // after the rest of the request: its steps belong to the same task
        self.bus.task_finish(false);
        self.settle_mode();
        self.publish_stats(false);
        Some(outcome)
    }

    /// A note for the open live voice session, if there is one.
    fn tell_live(&self, note: &str) {
        if let Some(voice) = self.voice().filter(|v| v.status().live.load(Ordering::SeqCst)) {
            voice.send(VoiceCommand::Note(note.to_string()));
        }
    }

    /// Cut off speech (a Stop from somewhere other than the HUD).
    pub fn stop_speaking(&self) {
        self.voice_command(VoiceCommand::Stop, false);
    }

    /// Counters and the brain label after a turn that did not run on the agent worker.
    pub fn after_turn(&self) {
        self.publish_stats(false);
        self.publish_brain(false);
    }

    /// Re-emit the resting mode after an out-of-band safety step.
    fn settle_mode(&self) {
        let mode = match self.gate.mode() {
            SafetyMode::Stopped => AssistantMode::Halted,
            SafetyMode::AwaitingConfirmation => AssistantMode::Executing,
            SafetyMode::Running | SafetyMode::PausedPhysical => return,
            SafetyMode::Idle if self.busy.load(Ordering::SeqCst) => return,
            SafetyMode::Idle => AssistantMode::Idle,
        };
        self.bus.mode(mode);
    }

    // ------------------------------------------------------------------
    // Turns
    // ------------------------------------------------------------------

    /// One typed directive from the HUD; the reply is spoken when enabled.
    pub fn run_directive(&self, text: &str) -> AgentReply {
        if let Some(line) = crate::sense::claim(&self.engine, text, kratos_core::autopilot::Origin::Hud) {
            self.announce(&line, self.speak_replies());
            return AgentReply {
                text: line,
                provider: "local".into(),
                actions: Vec::new(),
                pending: self.gate.pending_view(),
                halted: false,
                failed: false,
                acted: false,
                elapsed_ms: 0.0,
            };
        }
        let turn = kratos_actions::sense::Turn::begin();
        let reply = self.agent.handle(text, Source::Hud);
        let calls = turn.end();
        if self.speak_replies() && !reply.text.trim().is_empty() {
            self.speak(&reply.text);
        }
        crate::sense::done(&self.engine, text, calls);
        reply
    }

    /// Compose a briefing, show it and optionally speak it.
    pub fn run_briefing(&self, include_weather: bool, speak: bool, title: &str) -> String {
        let text = self.engine.briefing(include_weather);
        self.bus.feed(FeedKind::Proactive, title, truncate(&text, 220), Some(true), None);
        self.announce(&text, speak);
        text
    }

    // ------------------------------------------------------------------
    // Workers
    // ------------------------------------------------------------------

    /// Start the HUD session workers and the boot sequence.
    pub fn start(self: &Arc<Self>, commands: Receiver<HudCommand>, opts: StartOptions) {
        // an overdrive the last run could not end (crash, power cut)
        self.engine.restore_power_plan();
        let (jobs_tx, jobs_rx) = channel::<Job>();
        self.spawn("dispatch", move |rt| rt.dispatch_loop(commands, jobs_tx));
        self.spawn("agent", move |rt| rt.agent_loop(jobs_rx));
        self.spawn("watch", |rt| rt.watch_loop());
        self.spawn("relay", |rt| rt.relay_loop());
        self.spawn("proactive", crate::proactive::run);
        self.spawn("plans", crate::proactive::run_plans);
        self.spawn("sense", crate::sense::run);
        self.start_safety_listener(true);
        self.boot(opts);
        self.spawn("first-hour", |rt| crate::firsthour::after_start(&rt));
        self.phone.activate();
    }

    /// Sleep up to `timeout`; true once the session is shutting down.
    pub fn wait_stop(&self, timeout: Duration) -> bool {
        if timeout.is_zero() {
            return self.signal.is_set();
        }
        self.signal.wait(timeout)
    }

    fn spawn(self: &Arc<Self>, name: &str, work: impl FnOnce(Arc<Self>) + Send + 'static) {
        let rt = self.clone();
        match std::thread::Builder::new().name(format!("kratos-{name}")).spawn(move || work(rt)) {
            Ok(handle) => {
                if let Ok(mut workers) = self.workers.lock() {
                    // An ended worker keeps its Windows thread handle until it is dropped here.
                    workers.retain(|w| !w.is_finished());
                    workers.push(handle);
                }
            }
            Err(e) => tracing::error!("could not start the {name} worker: {e}"),
        }
    }

    fn boot(self: &Arc<Self>, opts: StartOptions) {
        if self.config.hud.lock_on_start {
            self.lock.set(true);
        }
        self.publish_brain(true);
        // A running voice engine announces its own route and state; without
        // one, say why voice is off.
        if self.voice().is_none() {
            let detail = if self.config.voice.enabled { "text only for this session" } else { "voice input is off in kratos.toml" };
            self.bus.emit(KratosEvent::Voice { active: false, route: self.voice_route(), detail: detail.into() });
        }
        self.publish_stats(true);
        self.publish_presence();
        // Connect enabled MCP servers in the background (built-ins need no connection).
        self.agent.engine.connectors().start_background();
        crate::morning::register_connector_sources(self.agent.engine.connectors(), &self.engine.proactive);
        let info = self.hud_info();
        self.bus.feed(FeedKind::Info, "KRATOS ONLINE", format!("Version {}. {}", info.version, info.settings.talk_hint), Some(true), None);
        tracing::info!(brain = %info.brain, voice = %info.voice_route, plugins = info.plugins, memories = info.memories, "online");
        if self.pruned > 0 {
            self.bus.feed(
                FeedKind::Info,
                "Cerebro maintenance",
                format!("Pruned {} low-value memories to stay under {}.", self.pruned, self.config.memory.max_entries),
                Some(true),
                None,
            );
        }
        if let Some(note) = self.crash_notice() {
            self.bus.feed(FeedKind::Proactive, "Recovered from a crash", note.clone(), Some(false), None);
            self.bus.toast(ToastLevel::Warning, note);
        }
        self.sync_global_stop();
        match opts.initial_mode {
            // A local start state: this HUD halts, other KRATOS processes don't.
            AssistantMode::Halted if self.gate.mode() != SafetyMode::Stopped => {
                self.gate.hard_stop();
                self.halted_events("Started halted (--mode halted)");
            }
            AssistantMode::Listening => {
                self.lock.set(false);
                self.voice_command(VoiceCommand::Listen, true);
            }
            _ => {}
        }
        // an unfinished task is announced, never run on its own
        if let Some(task) = kratos_actions::taskstore::load(&self.engine) {
            let line = kratos_actions::taskstore::announcement(&task);
            self.bus.feed(FeedKind::Proactive, "Unfinished task", line.clone(), None, None);
            self.bus.toast(ToastLevel::Info, line.clone());
            if self.config.general.speak_on_start && !opts.minimized {
                self.speak(&line);
            }
        }
        if opts.greet {
            let speak = self.config.general.speak_on_start && !opts.minimized && self.voice().is_some();
            self.spawn("briefing", move |rt| {
                rt.busy.store(true, Ordering::SeqCst);
                crate::firsthour::greet(&rt, speak);
                rt.busy.store(false, Ordering::SeqCst);
            });
        }
    }

    /// One-time notice about a crash log newer than a week.
    fn crash_notice(&self) -> Option<String> {
        let path = crate::crash::last_crash()?;
        let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok())?;
        if age > Duration::from_secs(7 * 24 * 3600) {
            return None;
        }
        let shown = path.display().to_string();
        let seen = self.memory.kv_get("crash:announced").ok().flatten();
        if seen.as_ref().and_then(Value::as_str) == Some(shown.as_str()) {
            return None;
        }
        let _ = self.memory.kv_set("crash:announced", &json!(shown));
        Some(format!("The previous session ended unexpectedly; the crash report is at {shown}."))
    }

    fn dispatch_loop(self: Arc<Self>, commands: Receiver<HudCommand>, jobs: Sender<Job>) {
        loop {
            match commands.recv_timeout(TICK) {
                Ok(cmd) => {
                    if !self.handle_command(cmd, &jobs) {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.signal.is_set() {
                        break;
                    }
                    kratos_actions::selflearn::playbooks::flush_quiet(&self.agent.engine);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.shutdown();
                    break;
                }
            }
        }
    }

    /// Handle one HUD command. Returns false when the session should end.
    fn handle_command(self: &Arc<Self>, cmd: HudCommand, jobs: &Sender<Job>) -> bool {
        // Every HUD interaction is user activity for the relock timer; the
        // ones that engage KRATOS also unseal the HUD.
        match &cmd {
            HudCommand::VoiceToggle | HudCommand::Briefing => self.lock.set(false),
            HudCommand::Directive(_) | HudCommand::Quit => {}
            _ => self.lock.touch(),
        }
        match cmd {
            HudCommand::Directive(text) => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    return true;
                }
                if let Some(word) = self.lock_word(&text) {
                    self.lock_reflex(&text, word);
                    return true;
                }
                // Any other directive is the user waking KRATOS.
                self.lock.set(false);
                // a pasted key goes to the vault, never into a caption, the memory or a model
                if let Some(key) = kratos_core::firsthour::pasted_key(&text) {
                    let key = kratos_core::SecretValue::new(key);
                    self.spawn("key", move |rt| crate::firsthour::accept_key(&rt, key.expose()));
                    return true;
                }
                if let Some(errand) = kratos_core::firsthour::errand(&text) {
                    self.spawn("errand", move |rt| crate::firsthour::run_errand(&rt, errand, &text));
                    return true;
                }
                match self.safety_word(&text) {
                    Some(SafetyWord::Halt) => {
                        self.bus.caption(Speaker::User, &text, false);
                        self.hard_stop("Stop command from the HUD");
                        self.announce(STOPPED, self.speak_replies());
                    }
                    Some(SafetyWord::Stop) => {
                        // Never waits behind the running turn, never reaches a model.
                        self.agent.stop(&text, Source::Hud);
                        self.voice_command(VoiceCommand::Stop, false);
                    }
                    Some(SafetyWord::Resume) => {
                        self.bus.caption(Speaker::User, &text, false);
                        self.resume_local();
                    }
                    None => {
                        // a correction, or "stop the dev server": what runs ends
                        // now, whoever answers the line
                        self.agent.correct_running(&text);
                        // Mid-conversation with the Live model (microphone
                        // open or KRATOS answering aloud): the typed line
                        // joins that session instead of starting a text turn.
                        if let Some(voice) = self.voice().filter(|v| v.live_exchange_active()) {
                            voice.send_text(&text);
                            return true;
                        }
                        if self.busy.load(Ordering::SeqCst) {
                            self.bus.feed(FeedKind::Info, "Queued", truncate(&text, 120), None, None);
                        }
                        if jobs.send(Job::Directive(text)).is_err() {
                            tracing::error!("agent worker is gone; directive dropped");
                        }
                    }
                }
            }
            HudCommand::VoiceToggle => self.voice_command(VoiceCommand::Toggle, true),
            HudCommand::VoiceInterrupt => self.voice_command(VoiceCommand::Interrupt, false),
            HudCommand::Confirm(id) => {
                let rt = self.clone();
                if let Err(e) = std::thread::Builder::new().name("kratos-confirm".into()).spawn(move || {
                    rt.confirm(&id);
                }) {
                    tracing::error!("could not run the confirmed action: {e}");
                }
            }
            HudCommand::Cancel(id) => {
                self.cancel(id.as_deref());
            }
            HudCommand::Resume => {
                self.resume_local();
            }
            HudCommand::HardStop => self.hard_stop("STOP pressed in the HUD"),
            HudCommand::SpeakReplies(on) => {
                self.speak_replies.store(on, Ordering::SeqCst);
                self.bus.feed(
                    FeedKind::Info,
                    if on { "Spoken replies on" } else { "Spoken replies off" },
                    "Typed directives are answered aloud only when this is on.",
                    Some(true),
                    None,
                );
                if !on {
                    self.voice_command(VoiceCommand::Interrupt, false);
                }
            }
            HudCommand::Briefing => {
                if jobs.send(Job::Briefing).is_err() {
                    tracing::error!("agent worker is gone; briefing dropped");
                }
            }
            // the vault read for key presence runs off the dispatcher
            HudCommand::OpenSettings => self.spawn("settings-open", |rt| {
                rt.publish_settings(true);
                crate::memory::publish(&rt, String::new(), true, false);
            }),
            HudCommand::Memory(req) => self.spawn("memory", move |rt| crate::memory::request(&rt, req)),
            HudCommand::Connector(req) => self.spawn("connectors", move |rt| crate::connectors_ui::handle(&rt, req, false)),
            HudCommand::Learn(req) => self.spawn("learn", move |rt| crate::memory::learn_request(&rt, req)),
            HudCommand::TestVoice => match self.voice() {
                Some(voice) => voice.speak(kratos_core::persona::voice_test_line(&self.live_style())),
                None => self.bus.toast(ToastLevel::Warning, "Voice off. Enable in kratos.toml."),
            },
            HudCommand::VoiceLockEnroll(step) => {
                if step == kratos_core::voicelock::EnrollStep::Begin {
                    // enrollment audio never reaches a model: close the live microphone first
                    self.voice_command(VoiceCommand::Interrupt, false);
                    self.voice_command(VoiceCommand::StopListening, false);
                    self.bus.emit(KratosEvent::Summon);
                }
                self.spawn("voicelock", move |rt| crate::voicelock::enroll(&rt, step));
            }
            HudCommand::VoiceLockReset => self.spawn("voicelock-reset", |rt| crate::voicelock::reset(&rt)),
            HudCommand::WakeEnroll { step, phrase } => {
                if step == kratos_core::voicelock::EnrollStep::Begin {
                    // enrollment audio never reaches a model, and the old spotter must not fire on the takes
                    self.voice_command(VoiceCommand::Interrupt, false);
                    self.voice_command(VoiceCommand::StopListening, false);
                    self.voice_command(VoiceCommand::WakeHold(true), false);
                    self.bus.emit(KratosEvent::Summon);
                } else if step == kratos_core::voicelock::EnrollStep::Cancel {
                    self.voice_command(VoiceCommand::WakeHold(false), false);
                }
                self.spawn("wake-enroll", move |rt| crate::wakeword::enroll(&rt, step, &phrase));
            }
            HudCommand::WakeReset => self.spawn("wake-reset", |rt| crate::wakeword::reset(&rt)),
            HudCommand::Routines(cmd) => self.spawn("routines", move |rt| crate::proactive::settings_command(&rt, cmd)),
            HudCommand::Phone(cmd) => self.spawn("phone", move |rt| rt.phone.command(cmd)),
            HudCommand::FullAccess(on) => self.spawn("full-access", move |rt| match crate::fullaccess::switch(on) {
                Ok((message, restart)) => {
                    rt.bus.toast(ToastLevel::Success, message);
                    rt.publish_settings(false);
                    if restart && crate::fullaccess::hand_off(false) {
                        // the elevated KRATOS waits for this one to let go of the HUD
                        tracing::info!("full access: restarting as administrator");
                        platform::restore_system_cursors();
                        rt.shutdown();
                        std::process::exit(0);
                    }
                }
                Err(e) => {
                    rt.bus.toast(ToastLevel::Warning, format!("Full access: {e}"));
                    rt.publish_settings(false);
                }
            }),
            job @ (HudCommand::SetSetting { .. } | HudCommand::Secret { .. }) => self.queue_setting(job),
            HudCommand::SafetySwitch { key, on } => self.spawn("safety-switch", move |rt| {
                let _origin = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Hud);
                let args = json!({ "op": "set", "key": key, "value": on });
                let out = rt.engine.invoke(kratos_core::autopilot::SETTINGS_TOOL, &args);
                if !out.ok && !out.needs_confirmation {
                    rt.bus.toast(ToastLevel::Warning, out.summary);
                }
                rt.publish_settings(false);
            }),
            HudCommand::Diagnostics { copy } => self.spawn("diagnostics", move |rt| rt.run_diagnostics(copy)),
            HudCommand::OpenPlace(place) => self.spawn("open-place", move |rt| rt.open_place(place)),
            HudCommand::Quit => {
                self.shutdown();
                return false;
            }
        }
        true
    }

    fn agent_loop(self: Arc<Self>, jobs: Receiver<Job>) {
        loop {
            match jobs.recv_timeout(TICK) {
                Ok(job) => {
                    self.busy.store(true, Ordering::SeqCst);
                    match job {
                        Job::Directive(text) => {
                            self.run_directive(&text);
                        }
                        Job::Briefing => {
                            self.run_briefing(true, self.speak_replies(), "Briefing");
                        }
                    }
                    self.busy.store(false, Ordering::SeqCst);
                    // A turn can remember, schedule, install or fail over.
                    self.publish_stats(false);
                    self.publish_brain(false);
                    self.publish_presence();
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.signal.is_set() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn watch_loop(self: Arc<Self>) {
        let mut schedule = Schedule::new(&self.config, Instant::now());
        let mut vitals = VitalsSentinel::for_period(TELEMETRY_PERIOD);
        loop {
            let timeout = schedule.next_wake().saturating_duration_since(Instant::now());
            if self.signal.wait(timeout) {
                break;
            }
            self.sync_global_stop();
            for chore in schedule.due(Instant::now()) {
                self.run_chore(chore, &mut vitals);
            }
        }
    }

    fn run_chore(&self, chore: Chore, vitals: &mut VitalsSentinel) {
        match chore {
            Chore::Timers => {
                if !self.engine.tick_timers().is_empty() {
                    self.publish_stats(false);
                }
            }
            Chore::Stats => {
                self.publish_stats(false);
                self.publish_brain(false);
                self.publish_presence();
            }
            Chore::Relock => {
                let after = Duration::from_secs(self.config.hud.relock_after_secs);
                if self.lock.relock_if_idle(after, self.quiet(), Instant::now()) {
                    self.bus.feed(
                        FeedKind::Info,
                        "Sealed",
                        format!("No activity for {}; press {} or type to open KRATOS.", format_duration(after), self.config.general.hotkey),
                        Some(true),
                        None,
                    );
                }
            }
            Chore::Reap => {
                if self.gate.reap_expired() {
                    self.bus.task_finish(true);
                    self.bus.confirm(None);
                    if let Some(card) = self.agent.held_card() {
                        self.agent.withdrawn(&card, "left without an answer until it expired");
                    }
                    self.bus.feed(
                        FeedKind::Safety,
                        "Confirmation expired",
                        "Nothing ran. Ask again if you still want it.",
                        Some(false),
                        None,
                    );
                    self.settle_mode();
                }
            }
            Chore::Telemetry => {
                let snapshot = self.engine.snapshot();
                if let Some(alert) = vitals.observe(&snapshot, Instant::now()) {
                    self.bus.feed(FeedKind::Proactive, "Vitals", alert.clone(), Some(false), None);
                    let notice = Notice { text: alert, urgency: Urgency::Normal, speak: false };
                    self.engine.sense.notify(&self.engine, notice);
                }
                self.bus.emit(KratosEvent::Telemetry { snapshot });
            }
            Chore::Reminders => {
                self.engine.tick_reminders();
            }
            Chore::Chronos => {
                self.engine.tick_chronos();
            }
            Chore::Watchdog => {
                self.engine.tick_watchdog();
            }
        }
    }

    fn relay_loop(self: Arc<Self>) {
        let mut backoff = Duration::ZERO;
        let mut reported = false;
        while !self.signal.is_set() {
            if !self.engine.relay_enabled() {
                if self.signal.wait(Duration::from_secs(5)) {
                    break;
                }
                continue;
            }
            match self.engine.relay_poll() {
                Ok(messages) => {
                    backoff = Duration::ZERO;
                    reported = false;
                    for (chat, user, text) in messages {
                        if self.signal.is_set() {
                            break;
                        }
                        tracing::info!(%user, "relay directive");
                        let reply = self.agent.handle(&text, Source::Relay);
                        if let Err(e) = self.engine.relay_reply(&chat, &reply.text) {
                            self.bus.feed(FeedKind::Error, "Relay reply failed", e.to_string(), Some(false), None);
                        }
                    }
                }
                Err(e) => {
                    backoff = next_backoff(backoff);
                    if !reported {
                        self.bus.feed(
                            FeedKind::Error,
                            "Telegram relay",
                            format!("{e} — retrying every {} s", backoff.as_secs()),
                            Some(false),
                            None,
                        );
                        reported = true;
                    }
                    if self.signal.wait(backoff) {
                        break;
                    }
                }
            }
        }
    }

    /// Install the global safety listener (`[general] hotkey`, double-Esc,
    /// physical takeover). `interactive` is false for the headless MCP server, which
    /// keeps the brakes but ignores the wake hotkey.
    pub fn start_safety_listener(self: &Arc<Self>, interactive: bool) {
        let safety = &self.config.safety;
        // A non-finite deadband turns the physical-takeover brake off.
        let deadband = if safety.pause_on_physical_input { safety.deadband_px } else { f32::INFINITY };
        match platform::spawn_hotkeys_with(self.gate.clone(), &self.config.general.hotkey, safety.double_esc_ms, deadband) {
            Ok(rx) => {
                self.spawn("hotkeys", move |rt| rt.hotkey_loop(rx, interactive));
                if interactive {
                    self.arm_push_to_talk();
                }
            }
            Err(e) => tracing::info!("global hotkeys and safety hooks unavailable: {e}"),
        }
    }

    /// Arm the hold-to-talk keys whenever voice is on, in every listening mode
    /// (auto and wake word too: holding the combo always opens the mic at once).
    fn arm_push_to_talk(&self) {
        let cfg = self.live_config();
        let wanted = cfg.voice.enabled && self.with_voice;
        match platform::set_push_to_talk_hotkey(wanted.then_some(cfg.voice.ptt_hotkey.as_str())) {
            Ok(Some(label)) => tracing::info!(keys = %label, "push-to-talk armed"),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("push-to-talk unavailable: {e}");
                self.bus.toast(ToastLevel::Warning, format!("Push-to-talk off: {e}"));
            }
        }
    }

    fn hotkey_loop(self: Arc<Self>, rx: Receiver<HotkeyEvent>, interactive: bool) {
        loop {
            match rx.recv_timeout(TICK) {
                Ok(event) => self.on_hotkey(event, interactive),
                Err(RecvTimeoutError::Timeout) => {
                    if self.signal.is_set() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    /// React to a global key or pointer event. The platform hook has already
    /// updated the gate (hard stop / pause) before this runs.
    pub fn on_hotkey(&self, event: HotkeyEvent, interactive: bool) {
        match event {
            HotkeyEvent::Wake => {
                if interactive {
                    self.lock.set(false);
                    self.bus.emit(KratosEvent::Summon);
                    // an open approval is what the owner came for: the card gets the keyboard
                    // (hold Ctrl+Enter), not the microphone; else the same keys start a session
                    // and end it
                    if self.gate.pending().is_none() {
                        self.voice_command(VoiceCommand::Toggle, true);
                    }
                }
            }
            HotkeyEvent::Kill => {
                // Idempotent: make sure the latch holds even if the hook only armed it.
                self.gate.hard_stop();
                self.halted_events("You pressed Esc twice");
                self.bus.toast(ToastLevel::Critical, STOPPED);
            }
            HotkeyEvent::PushToTalk(pressed) => {
                if !interactive {
                    return;
                }
                if pressed {
                    self.lock.set(false);
                    self.voice_command(VoiceCommand::Listen, true);
                } else if matches!(self.live_config().voice.voice_mode.as_str(), "push_to_talk" | "wake_word") {
                    // releasing the keys ends the utterance (a half-spoken one is still answered);
                    // in auto mode the mic stays open and the pause ends the turn
                    self.voice_command(VoiceCommand::StopListening, false);
                }
            }
            HotkeyEvent::PhysicalTakeover => {
                self.bus.feed(
                    FeedKind::Safety,
                    "Physical takeover",
                    "You moved the mouse or keyboard; the autonomous run paused.",
                    Some(true),
                    None,
                );
                self.bus.toast(ToastLevel::Warning, "Paused: you took the mouse or keyboard.");
            }
        }
    }

    /// Stop every worker and the voice engine. Idempotent.
    pub fn shutdown(&self) {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        self.signal.trigger();
        // a request cut off by quitting was never finished, so it is not kept
        if !self.busy.load(Ordering::SeqCst) {
            kratos_actions::selflearn::playbooks::flush(&self.agent.engine);
        }
        self.phone.shutdown();
        if let Some(voice) = self.voice() {
            voice.send(VoiceCommand::Shutdown);
        }
        self.agent.engine.connectors().shutdown();
        self.engine.restore_power_plan();
        tracing::info!("runtime shutting down");
    }

    /// Join finished workers for up to `timeout`. Returns true when every
    /// worker exited (a relay long-poll in flight may outlive the timeout).
    pub fn join(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let pending = match self.workers.lock() {
                Ok(mut workers) => {
                    let (finished, running): (Vec<_>, Vec<_>) = workers.drain(..).partition(|h| h.is_finished());
                    *workers = running;
                    for handle in finished {
                        let _ = handle.join();
                    }
                    workers.len()
                }
                Err(_) => return false,
            };
            if pending == 0 {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Read one credential from the platform vault (DPAPI on Windows). A stored
/// key that cannot be decrypted is reported; it is not the same as "not set".
pub fn vault_load(hooks: &dyn PlatformHooks, name: &str) -> Option<String> {
    match hooks.system_control("secret_load", &json!({ "name": name })) {
        // an empty value is no key
        Ok(v) => v.get("value").and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string),
        Err(kratos_core::KratosError::Backend(why)) => {
            tracing::warn!("`{name}` is stored but unreadable, enter it again: {why}");
            None
        }
        Err(_) => None,
    }
}

/// Fill every configured secret name the environment left unset from the vault.
pub fn with_vault(secrets: Secrets, cfg: &KratosConfig, hooks: &dyn PlatformHooks) -> Secrets {
    secrets.with_credential_store(&cfg.secret_names(), |name| vault_load(hooks, name))
}

/// What this machine offers for voice input: a reachable local Whisper server
/// (TCP connect, [`WHISPER_PROBE`]) and the built-in speech recognizer.
pub fn route_probe(settings: &VoiceSettings) -> RouteProbe {
    let url = settings.whisper_url.trim();
    let whisper_reachable = !url.is_empty() && kratos_voice::whisper_reachable(url, WHISPER_PROBE);
    RouteProbe { whisper_reachable, system_stt: crate::firsthour::look_at_speech().engine }
}

/// Voice settings from the configuration with the route re-picked for this machine:
/// without a Gemini key or a reachable Whisper server, Windows speech listens.
pub fn probed_voice_settings(cfg: &KratosConfig, secrets: &Secrets) -> VoiceSettings {
    let mut settings = VoiceSettings::from_config(cfg, secrets);
    let probe = route_probe(&settings);
    settings.apply_probe(&probe);
    settings.voice_lock = crate::voicelock::lock_settings(cfg);
    settings.wake = crate::wakeword::wake_settings(cfg);
    settings
}

fn open_memory(cfg: &KratosConfig, config_path: &Path) -> anyhow::Result<Arc<Cerebro>> {
    let db = cfg.resolved_memory_db(config_path);
    let memory = Cerebro::open(&db).with_context(|| format!("opening Cerebro memory at {}", db.display()))?;
    Ok(Arc::new(memory))
}

/// Route engine speech (timers, reminders, voice_matrix tests) through the
/// voice engine. The closure holds a weak handle so the engine ↔ voice
/// reference cycle never keeps the voice thread alive.
/// The SETTINGS panel's save path, lent to the `kratos_settings` tool:
/// validate, kratos.toml in place, hot reload, then a fresh panel snapshot.
struct RuntimeSettings(Weak<KratosRuntime>);

impl RuntimeSettings {
    fn runtime(&self) -> Result<Arc<KratosRuntime>, String> {
        self.0.upgrade().ok_or_else(|| "KRATOS is shutting down".to_string())
    }
}

impl kratos_actions::engine::SettingsPort for RuntimeSettings {
    fn snapshot(&self) -> SettingsSnapshot {
        match self.0.upgrade() {
            Some(rt) => rt.settings_snapshot(),
            None => SettingsSnapshot::default(),
        }
    }

    fn apply(&self, update: SettingsUpdate) -> Result<String, String> {
        let rt = self.runtime()?;
        if !update.keys.is_empty() {
            return Err("keys are entered only in the SETTINGS panel".into());
        }
        let route = {
            let _serial = rt.reload.lock();
            rt.apply_settings(update)?
        };
        rt.publish_settings(false);
        Ok(route)
    }

    fn edit_config(&self, edit: &dyn Fn(Option<&str>) -> Result<String, String>) -> Result<(), String> {
        let rt = self.runtime()?;
        rt.save_config_with(edit)?;
        rt.publish_settings(false);
        Ok(())
    }
}

fn install_speaker(engine: &CapabilityEngine, voice: Weak<VoiceEngine>) {
    engine.set_speaker(Some(Arc::new(move |text: &str| match voice.upgrade() {
        Some(v) => {
            v.speak(text);
            Ok(format!("Speaking: {}", truncate(text, 80)))
        }
        None => Err(KratosError::NotConfigured("the voice engine has shut down".into())),
    })));
}

/// Execute an approved action: capabilities through the engine (confirmed),
/// file operations through the file controller (restorable trash), and raw
/// desktop input through the native hooks.
pub fn execute_action(engine: &CapabilityEngine, action: &Action) -> CapabilityOutcome {
    if let Some(outcome) = engine.execute_ticket_action(action) {
        return outcome;
    }
    let hooks = &engine.ctx.hooks;
    let result = match action {
        Action::OpenApp { app, args } => hooks.open_target(app, args),
        Action::Shell { command, cwd } => {
            let _stop = kratos_actions::host::stop_scope(engine.stop_signal());
            return match hooks.run_shell_timeout(command, cwd.as_deref(), Duration::from_secs(120)) {
                Ok(out) => CapabilityOutcome::with_data(
                    if out.trim().is_empty() {
                        "Command finished. No output.".to_string()
                    } else {
                        format!("Command finished. {}", truncate(out.trim(), 600))
                    },
                    json!({ "command": command, "output": truncate(&out, 16_000) }),
                ),
                Err(e) => CapabilityOutcome::error(format!("{} failed: {e}", action.summary())),
            };
        }
        Action::Media { action } => hooks.media(*action),
        Action::CloseWindow { title } => hooks.window_control(title, "close", None),
        Action::FileDelete { path, .. } => return engine.invoke_confirmed("file_controller", &json!({ "op": "trash", "path": path })),
        Action::FileMove { from, to } => {
            return engine.invoke_confirmed("file_controller", &json!({ "op": "move", "from": from, "to": to }))
        }
        other => {
            engine.lead_pointer(other, None);
            hooks.desktop_act(other)
        }
    };
    match result {
        Ok(summary) if summary.trim().is_empty() => CapabilityOutcome::ok(action.summary()),
        Ok(summary) => CapabilityOutcome::ok(summary),
        Err(e) => CapabilityOutcome::error(format!("{} failed: {e}", action.summary())),
    }
}

/// Gemini Live function declarations for the agent's two tools.
pub fn tool_declarations() -> Vec<Value> {
    tools()
        .into_iter()
        .map(|t| json!({ "name": t.name, "description": t.description, "parameters": gemini_schema(&t.parameters) }))
        .collect()
}

/// "Chrome. Done." for a launch the Live model asked for.
fn launch_caption(name: &str, args: &Value) -> Option<String> {
    let (id, inner) = match name {
        "capability" => (args.get("id").and_then(Value::as_str)?, args.get("args").cloned().unwrap_or(Value::Null)),
        "desktop_action" => {
            let action = kratos_actions::action_args::repair(args).ok()?.get("action")?.clone();
            if action.get("type").and_then(Value::as_str) != Some("open_app") {
                return None;
            }
            ("open_app", action)
        }
        _ => return None,
    };
    let op = inner.get("op").and_then(Value::as_str).unwrap_or("open");
    if !matches!(op, "open" | "launch" | "start" | "run") {
        return None;
    }
    let label = match id {
        "open_app" => kratos_actions::apps::display_name(inner.get("app").and_then(Value::as_str)?),
        "browser_control" => {
            let url = inner.get("url").and_then(Value::as_str)?;
            let host = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or(url).trim_start_matches("www.");
            let site = host.split('.').next().unwrap_or(host);
            let mut chars = site.chars();
            chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str())?
        }
        "youtube_video" => "YouTube".to_string(),
        _ => return None,
    };
    Some(format!("{label}. Done."))
}

/// Rules every Live session gets, so a model never loops on an action.
const LIVE_TOOL_RULES: &str = "Run an action only when the user's latest words ask for it, once. Feedback such as \"do it faster next time\" or \"that was slow\" is feedback: say \"Noted.\" and run nothing. Never repeat or redo an earlier action unless the user explicitly asks again. If a tool result says Blocked, Already done, cancelled or Halted, do not call it again. If the user says stop, stop at once.";

/// Direct commands the Live route runs locally the moment the utterance ends.
const FAST_PATH_IDS: &[&str] = &[
    "open_app",
    "browser_control",
    "youtube_video",
    "audio_matrix",
    "media_controller",
    "computer_settings",
    "quick_timer",
    "screen_processor",
    "workspace_matrix",
    "system_monitor",
    "connectors",
    "cerebro_memory",
];

/// The voice engine's window into the agent.
pub struct AppVoiceHost {
    agent: Arc<Agent>,
    lock: Arc<PresentationLock>,
    /// Voice settings saved from the SETTINGS panel after boot (OneCore voice,
    /// rate, pitch); `None` = the boot configuration.
    config: Option<Arc<KratosConfig>>,
    /// What the live model sees after each desktop step.
    look: Look,
}

impl AppVoiceHost {
    pub fn new(agent: Arc<Agent>, lock: Arc<PresentationLock>) -> Self {
        Self { agent, lock, config: None, look: Look::new(platform::screen()) }
    }

    /// Take pictures from `screen` instead of the desktop.
    #[cfg(test)]
    fn with_screen(mut self, screen: Box<dyn look::Screen>) -> Self {
        self.look = Look::new(screen);
        self
    }

    /// Say on the PC that a picture of the screen goes to the voice model.
    fn announce(&self, notice: look::Notice) {
        let bus = &self.agent.engine.ctx.bus;
        if notice.first {
            bus.toast(
                kratos_core::ToastLevel::Info,
                "I look at the screen while I work. Say \"don't look\" to stop, or switch it off in Settings.",
            );
        }
        if let Some(front) = notice.feed {
            bus.feed(FeedKind::Info, "LOOKED AT THE SCREEN", front, Some(true), None);
        }
    }

    /// Use `config`'s voice settings instead of the boot configuration's.
    pub fn with_config(mut self, config: Arc<KratosConfig>) -> Self {
        self.config = Some(config);
        self
    }

    fn voice_config(&self) -> &kratos_core::config::VoiceConfig {
        match &self.config {
            Some(cfg) => &cfg.voice,
            None => &self.agent.engine.config().voice,
        }
    }

    /// Lock phrases are a local reflex for speech too: apply one and return
    /// the line to speak, without a brain round-trip.
    fn lock_reflex(&self, text: &str) -> Option<String> {
        let cfg = self.agent.engine.config();
        let word = lock_word(text, &cfg.general.assistant_name, &cfg.address())?;
        let bus = &self.agent.engine.ctx.bus;
        bus.caption(Speaker::User, text.trim(), false);
        let line = self.lock.reflex(word);
        bus.caption(Speaker::Kratos, line, false);
        Some(line.to_string())
    }
}

impl AppVoiceHost {
    /// One step that touches the screen, between two looks.
    fn hands_on(&self, name: &str, args: &Value, eyes: &kratos_core::config::EyesConfig, notice: &mut look::Notice) -> Value {
        // a place in the picture becomes a pixel, with its label for the safety question
        let placed = if name == look::SCREEN_CLICK {
            match self.look.locate(args, eyes, notice) {
                Err(answer) => return answer,
                Ok((x, y, label)) => {
                    let double = args.get("double").and_then(Value::as_bool) == Some(true);
                    let op = match (args.get("button").and_then(Value::as_str), double) {
                        (Some("right"), _) => "right_click",
                        (_, true) => "double_click",
                        _ => "click",
                    };
                    Some(json!({ "id": "desktop_control", "args": { "op": op, "x": x, "y": y, "target": label } }))
                }
            }
        } else {
            None
        };
        let before = match self.look.before(name, args, eyes, notice) {
            Err(answer) => return answer,
            Ok(before) => before,
        };
        let mut result = match &placed {
            Some(call) => self.run("capability", call),
            None => {
                let mut said: Vec<String> = Vec::new();
                let mut last = Value::Null;
                for step in self.look.steps(name, args) {
                    last = self.look.astray(name, &step, eyes).unwrap_or_else(|| self.run(name, &step));
                    said.extend(last["summary"].as_str().map(str::to_string));
                    if last["ok"] != true || last["needs_confirmation"] == true {
                        break;
                    }
                }
                if said.len() > 1 {
                    last["summary"] = json!(said.join(" "));
                }
                last
            }
        };
        self.look.after(before, &mut result, eyes, notice);
        if result.pointer("/screen/picture").and_then(Value::as_str) == Some("sent with this result") {
            // the model has seen the screen: a deliberate second try is not blind
            self.agent.engine.saw_screen();
        }
        result
    }

    fn run(&self, name: &str, args: &Value) -> Value {
        let engine = &self.agent.engine;
        let gate = &engine.ctx.gate;
        let mode = gate.mode();
        if mode == SafetyMode::Stopped {
            return json!({ "ok": false, "summary": STOPPED, "needs_confirmation": false });
        }
        // Fence the call as a run (physical takeover pauses it) unless a typed
        // turn is already running: a second begin_run would fence that turn.
        let own_run = matches!(mode, SafetyMode::Idle | SafetyMode::AwaitingConfirmation) && gate.begin_run().is_some();
        engine.ctx.bus.mode(AssistantMode::Executing);
        // memory_recall / memory_save / memory_forget run as cerebro_memory calls
        let (name, args) = crate::memory::live_tool_route(name, args).unwrap_or_else(|| (name.to_string(), args.clone()));
        let (name, args) = (name.as_str(), &args);
        let call = ToolCall { id: "gemini-live".into(), name: name.to_string(), arguments: args.clone() };
        let traced = kratos_core::latency::LatencyLog::global().begin_if_idle(&format!("live {name}"));
        // the realtime voice model acts on what the user just said
        let (result, out) = {
            let _origin = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Voice);
            engine.signature.join_task();
            let turn = kratos_actions::sense::Turn::begin();
            let done = self.agent.execute_tool(&call);
            engine.sense.live_calls(turn.end());
            done
        };
        if traced {
            kratos_core::latency::finish();
        }
        if own_run {
            gate.end_run();
        }
        // The model's spoken answer lags the launch: say it on screen now.
        if out.ok {
            if let Some(line) = launch_caption(name, args) {
                engine.ctx.bus.caption(Speaker::Kratos, line, true);
            }
        }
        serde_json::from_str(&result).unwrap_or_else(|_| json!({ "ok": false, "summary": result }))
    }
}

impl VoiceHost for AppVoiceHost {
    fn tool_turn(&self, asked: &str) {
        self.agent.engine.ctx.bus.task_begin(asked);
    }

    fn handle_utterance(&self, text: &str) -> String {
        if let Some(line) = self.lock_reflex(text) {
            return line;
        }
        self.lock.set(false);
        if let Some(line) = crate::sense::claim(&self.agent.engine, text, kratos_core::autopilot::Origin::Voice) {
            return line;
        }
        let turn = kratos_actions::sense::Turn::begin();
        crate::speculate::commit_final(&self.agent, text);
        let line = self.agent.handle(text, Source::Voice).text;
        crate::sense::done(&self.agent.engine, text, turn.end());
        line
    }

    /// Look, act, look again (see [`crate::look`]).
    fn tool_call(&self, name: &str, args: &Value) -> Value {
        let eyes = self.agent.live_config().eyes.clone();
        let gate = &self.agent.engine.ctx.gate;
        let stopped = || matches!(gate.mode(), SafetyMode::Stopped);
        if stopped() {
            return json!({ "ok": false, "summary": STOPPED, "needs_confirmation": false });
        }
        let mut notice = look::Notice::default();
        let bus = &self.agent.engine.ctx.bus;
        let result = match name {
            look::LOOK => {
                bus.task_step("Looking at the screen");
                self.look.look(&eyes, &mut notice)
            }
            look::WATCH => {
                bus.task_step("Watching the screen");
                self.look.watch(args, &eyes, &mut notice)
            }
            _ => match look::step(name, args) {
                look::Step::Other => self.run(name, args),
                look::Step::Reads => {
                    let mut result = self.run(name, args);
                    self.look.along(&mut result, &eyes, &mut notice);
                    result
                }
                look::Step::Hands => {
                    let result = self.hands_on(name, args, &eyes, &mut notice);
                    self.look.finished();
                    result
                }
            },
        };
        self.announce(notice);
        result
    }

    fn take_picture(&self) -> Option<Vec<u8>> {
        self.look.take_picture()
    }

    fn watching(&self) -> Option<String> {
        self.look.watching()
    }

    fn watch(&self, what: Option<&str>) -> bool {
        match what {
            Some(what) => self.look.start_watching(what, &self.agent.live_config().eyes),
            None => {
                self.look.stop_watching();
                false
            }
        }
    }

    fn next_change(&self, over: &dyn Fn() -> bool) -> Option<(String, Vec<u8>)> {
        let mut notice = look::Notice::default();
        let bus = &self.agent.engine.ctx.bus;
        let tell = |line: String| {
            bus.toast(kratos_core::ToastLevel::Info, line);
        };
        let change = self.look.next_change(&self.agent.live_config().eyes, &mut notice, over, &tell);
        self.announce(notice);
        change.map(|c| (c.text, c.jpeg))
    }

    fn missed_change(&self) {
        self.look.missed_change();
    }

    fn tool_declarations(&self) -> Vec<Value> {
        // The agent's tools, the eyes, every connected connector tool (`<server>__<tool>`) and the memory tools.
        let mut decls = tool_declarations();
        look::on_picture(&mut decls);
        decls.extend(look::declarations());
        let connectors = kratos_actions::agent::connector_tools(self.agent.engine.connectors());
        decls.extend(connectors.iter().map(kratos_actions::brain::gemini_declaration));
        decls.extend(crate::memory::live_tool_declarations().into_iter().map(|mut d| {
            d["parameters"] = gemini_schema(&d["parameters"]);
            d
        }));
        decls
    }

    fn system_prompt(&self) -> String {
        // The Live rules go in with the other rules; the owner instructions and the
        // memory block (built fresh for every session, reconnects included) follow them.
        let rules = format!(
            "You are speaking live over a real-time audio link: call tools instead of describing what you would do. {LIVE_TOOL_RULES} {} {}",
            look::RULES,
            crate::memory::LIVE_MEMORY_RULES
        );
        // this link sees every step, so it takes them one by one
        let prompt = self.agent.system_prompt_with("", &rules).replace(kratos_actions::agent::BATCH_RULE, look::STEP_RULE);
        format!("{prompt}\n{}", kratos_core::persona::instruction(&self.agent.style()))
    }

    fn stop_now(&self, heard: &str, hard: bool) {
        self.look.stop_watching();
        if hard {
            // "halt" and friends latch the hard stop exactly like typed input.
            self.agent.handle(heard, Source::Voice);
        } else {
            self.agent.stop(heard, Source::Voice);
        }
    }

    fn tool_policy(&self, user_turn: &str, name: &str, args: &Value) -> Option<Value> {
        let engine = &self.agent.engine;
        self.look.heard(user_turn);
        engine.guard.set_utterance(user_turn);
        engine.guard.owner_said(user_turn);
        engine.signature.continue_task(user_turn);
        if intent::is_feedback(&intent::clean(user_turn)) {
            engine.ctx.bus.feed(FeedKind::Safety, "Feedback, not a command", truncate(user_turn, 120), Some(true), None);
            return Some(json!({
                "ok": false,
                "feedback": true,
                "summary": "The user gave feedback about speed; it is not a request. Nothing was run. Say: Noted."
            }));
        }
        self.look.admit(name, args)
    }

    fn speculate(&self, partial: &str) {
        crate::speculate::observe_partial(&self.agent, partial);
    }

    fn fast_path_claim(&self, text: &str) -> Option<FastClaim> {
        crate::speculate::commit_final(&self.agent, text);
        // "Chrome" after "Which browser?" belongs to the model that asked
        if self.agent.answers_question() {
            return None;
        }
        let ctx = IntentContext {
            assistant: self.agent.engine.config().general.assistant_name.to_uppercase(),
            address: self.agent.engine.address(),
            workspaces: self.agent.engine.config().workspaces.keys().cloned().collect(),
        };
        let parsed = intent::parse(text, &ctx);
        match &parsed {
            Intent::Feedback => Some(FastClaim { id: "feedback".into(), target: String::new() }),
            Intent::Capability { id, args }
                if intent::is_reflex(&parsed)
                    && (FAST_PATH_IDS.contains(id)
                        || kratos_actions::apppack::router::is_pack_intent(id, args)
                        || kratos_actions::sense::is_fast(id, args)) =>
            {
                Some(FastClaim { id: id.to_string(), target: args.to_string().to_lowercase() })
            }
            _ => None,
        }
    }

    fn synthesize_local(&self, text: &str) -> Result<(Vec<f32>, u32), String> {
        platform::synthesize_local(text, self.voice_config()).map_err(|e| e.to_string())
    }

    fn start_system_stt(&self, language: &str, events: SystemSttSink) -> Result<SystemSttGuard, String> {
        platform::start_speech_recognition(language, events)
    }

    fn dsp_preset(&self) -> String {
        let engine = &self.agent.engine;
        engine
            .ctx
            .memory
            .kv_get("voice:preset")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| engine.config().voice.dsp_preset.clone())
    }

    /// Live answers never pass through the agent: log them so Cerebro's turn
    /// log (and the HUD's turn counter) include voice exchanges. Credentials
    /// spoken aloud never reach the log.
    fn task_changed(&self, task: Option<&kratos_core::task::ActiveTask>) {
        kratos_actions::taskstore::save(&self.agent.engine, task);
    }

    fn stored_task(&self) -> Option<kratos_core::task::ActiveTask> {
        kratos_actions::taskstore::load(&self.agent.engine)
    }

    fn drop_task(&self) {
        kratos_actions::taskstore::save(&self.agent.engine, None);
    }

    fn on_live_turn(&self, user: &str, reply: &str) {
        self.look.heard(user);
        // logged by memory mode, then the memory pipeline learns from it
        crate::memory::on_live_turn(&self.agent, user, reply);
        match crate::sense::claim(&self.agent.engine, user, kratos_core::autopilot::Origin::Voice) {
            Some(line) => self.agent.engine.ctx.bus.toast(kratos_core::ToastLevel::Info, line),
            None => crate::sense::live_done(&self.agent.engine, user),
        }
        // A live exchange is user activity; a spoken lock phrase still seals
        // or unseals the HUD (the Live model answered it in its own words).
        let cfg = self.agent.engine.config();
        match lock_word(user, &cfg.general.assistant_name, &cfg.address()) {
            Some(word) => self.lock.set(word == LockWord::Lock),
            None => self.lock.touch(),
        }
    }

    /// A typed directive the voice link could not take: the agent answers it
    /// as typed HUD input.
    fn handle_typed(&self, text: &str) -> String {
        if let Some(line) = self.lock_reflex(text) {
            return line;
        }
        self.lock.set(false);
        self.agent.handle(text, Source::Hud).text
    }
}

/// Periodic chores of the watcher thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chore {
    Timers,
    Reap,
    Telemetry,
    /// Live counters and brain label (sent only when they change).
    Stats,
    /// Re-seal the HUD after `[hud] relock_after_secs` without activity.
    Relock,
    Reminders,
    Chronos,
    Watchdog,
}

struct Slot {
    chore: Chore,
    every: Duration,
    next: Instant,
}

/// Fixed-rate schedule that skips missed beats (sleep, hibernate, a slow
/// watchdog sweep) instead of bursting to catch up.
pub struct Schedule {
    slots: Vec<Slot>,
}

impl Schedule {
    pub fn new(cfg: &KratosConfig, now: Instant) -> Self {
        let second = Duration::from_secs(1);
        let mut slots = vec![
            // The first sample waits for a CPU interval long enough to measure.
            Slot { chore: Chore::Telemetry, every: TELEMETRY_PERIOD, next: now + TELEMETRY_PERIOD / 2 },
            Slot { chore: Chore::Stats, every: STATS_PERIOD, next: now },
            Slot { chore: Chore::Timers, every: second, next: now + second },
            Slot { chore: Chore::Reap, every: second, next: now + second },
            Slot { chore: Chore::Reminders, every: Duration::from_secs(15), next: now + Duration::from_secs(3) },
        ];
        if cfg.hud.relock_after_secs > 0 {
            slots.push(Slot { chore: Chore::Relock, every: second, next: now + second });
        }
        if cfg.chronos.enabled {
            let poll = Duration::from_millis(cfg.chronos.poll_ms.max(250));
            slots.push(Slot { chore: Chore::Chronos, every: poll, next: now + poll });
        }
        let watchdog = Duration::from_secs(cfg.chronos.watcher_interval_secs.max(30));
        slots.push(Slot { chore: Chore::Watchdog, every: watchdog, next: now + watchdog });
        Self { slots }
    }

    pub fn next_wake(&self) -> Instant {
        self.slots.iter().map(|s| s.next).min().unwrap_or_else(|| Instant::now() + Duration::from_secs(1))
    }

    /// The chores due at `now`, rescheduled one period after `now`.
    pub fn due(&mut self, now: Instant) -> Vec<Chore> {
        let mut due = Vec::new();
        for slot in &mut self.slots {
            if slot.next <= now {
                due.push(slot.chore);
                slot.next = now + slot.every;
            }
        }
        due
    }
}

/// Proactive vitals: sustained CPU or memory pressure raises one alert per
/// cool-down window.
pub struct VitalsSentinel {
    hot_cpu: u32,
    hot_memory: u32,
    last_alert: Option<Instant>,
    samples_needed: u32,
    cooldown: Duration,
}

impl Default for VitalsSentinel {
    /// A sentinel fed one sample per second.
    fn default() -> Self {
        Self::for_period(Duration::from_secs(1))
    }
}

impl VitalsSentinel {
    pub const CPU_PERCENT: f32 = 92.0;
    pub const MEMORY_FRACTION: f32 = 0.94;
    /// How long pressure must last before it is reported.
    pub const WINDOW: Duration = Duration::from_secs(20);

    /// A sentinel fed one telemetry sample every `period`.
    pub fn for_period(period: Duration) -> Self {
        let period = period.as_secs_f64().max(0.05);
        let samples_needed = ((Self::WINDOW.as_secs_f64() / period).ceil() as u32).max(1);
        Self { hot_cpu: 0, hot_memory: 0, last_alert: None, samples_needed, cooldown: Duration::from_secs(15 * 60) }
    }

    /// Feed one telemetry sample; returns an alert line when due.
    pub fn observe(&mut self, snap: &SystemSnapshot, now: Instant) -> Option<String> {
        self.hot_cpu = if snap.cpu_percent >= Self::CPU_PERCENT { self.hot_cpu + 1 } else { 0 };
        let memory = snap.memory_fraction();
        self.hot_memory = if memory >= Self::MEMORY_FRACTION { self.hot_memory + 1 } else { 0 };
        if self.last_alert.is_some_and(|t| now.duration_since(t) < self.cooldown) {
            return None;
        }
        let alert = if self.hot_cpu >= self.samples_needed {
            Some(format!(
                "CPU has been above {:.0}% for {} seconds ({:.0}% now). Say \"top processes\" and I'll find the culprit.",
                Self::CPU_PERCENT,
                Self::WINDOW.as_secs(),
                snap.cpu_percent
            ))
        } else if self.hot_memory >= self.samples_needed {
            Some(format!(
                "Memory pressure: {:.0}% in use for {} seconds. Closing a heavy app will help.",
                memory * 100.0,
                Self::WINDOW.as_secs()
            ))
        } else {
            None
        };
        if alert.is_some() {
            self.last_alert = Some(now);
            self.hot_cpu = 0;
            self.hot_memory = 0;
        }
        alert
    }
}

/// A presentation-lock phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockWord {
    Lock,
    Unlock,
}

/// Recognise the presentation-lock phrases — "unlock", "unlock system",
/// "unlock the system", "wake up" and "lock", "lock system", "lock the
/// system", "seal" — matched whole after the usual courtesy and wake-word
/// trimming ("Kratos, unlock!", "wake up, sir", "lock the system please").
/// Matching whole keeps "lock my pc" on the workstation lock and "unlock
/// controls" on the safety resume.
pub fn lock_word(text: &str, assistant: &str, address: &str) -> Option<LockWord> {
    fn flatten(text: &str) -> String {
        let spaced: String = text.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        spaced.split_whitespace().collect::<Vec<_>>().join(" ")
    }
    let mut t = flatten(&intent::clean(text));
    let name = flatten(&assistant.to_lowercase());
    let address = flatten(&address.to_lowercase());
    loop {
        let before = t.clone();
        for prefix in ["hey", "ok", "okay", name.as_str()] {
            if let Some(rest) = t.strip_prefix(prefix).filter(|r| !prefix.is_empty() && (r.is_empty() || r.starts_with(' '))) {
                t = rest.trim_start().to_string();
            }
        }
        for suffix in [address.as_str(), name.as_str(), "please", "now"] {
            if let Some(rest) = t.strip_suffix(suffix).filter(|r| !suffix.is_empty() && (r.is_empty() || r.ends_with(' '))) {
                t = rest.trim_end().to_string();
            }
        }
        if t == before {
            break;
        }
    }
    match t.as_str() {
        "unlock" | "unlock system" | "unlock the system" | "wake up" => Some(LockWord::Unlock),
        "lock" | "lock system" | "lock the system" | "seal" => Some(LockWord::Lock),
        _ => None,
    }
}

/// Whether the presentation lock should re-seal: relocking is enabled
/// (`after` > 0), the HUD is unsealed, KRATOS is quiet and nobody has
/// interacted for `after`.
pub fn relock_due(locked: bool, quiet: bool, idle: Duration, after: Duration) -> bool {
    !after.is_zero() && !locked && quiet && idle >= after
}

/// The HUD's presentation lock as the runtime sees it, plus the time of the
/// last user activity for the relock timer. Every change is announced with
/// [`KratosEvent::Lock`]; repeats are harmless (the HUD ignores a state it is
/// already in, and it may also unseal itself on a click). Presentation only:
/// the safety gate never reads it.
pub struct PresentationLock {
    state: Mutex<(bool, Instant)>,
    bus: EventBus,
}

impl PresentationLock {
    /// Unsealed, with activity "now".
    pub fn new(bus: EventBus) -> Self {
        Self { state: Mutex::new((false, Instant::now())), bus }
    }

    /// Seal or unseal the HUD. Counts as user activity.
    pub fn set(&self, locked: bool) {
        if let Ok(mut state) = self.state.lock() {
            *state = (locked, Instant::now());
        }
        self.bus.emit(KratosEvent::Lock { locked });
    }

    /// User activity that leaves the lock as it is (restarts the relock timer).
    pub fn touch(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.1 = Instant::now();
        }
    }

    #[cfg(test)]
    pub fn is_locked(&self) -> bool {
        self.state.lock().map(|state| state.0).unwrap_or(false)
    }

    /// Re-seal when [`relock_due`] at `now`; returns true when it did.
    pub fn relock_if_idle(&self, after: Duration, quiet: bool, now: Instant) -> bool {
        let due = match self.state.lock() {
            Ok(mut state) => {
                let due = relock_due(state.0, quiet, now.saturating_duration_since(state.1), after);
                if due {
                    state.0 = true;
                }
                due
            }
            Err(_) => false,
        };
        if due {
            self.bus.emit(KratosEvent::Lock { locked: true });
        }
        due
    }

    /// Apply a lock phrase and return the line KRATOS answers with.
    pub fn reflex(&self, word: LockWord) -> &'static str {
        match word {
            LockWord::Lock => {
                self.set(true);
                "System locked."
            }
            LockWord::Unlock => {
                self.set(false);
                "Unlocked."
            }
        }
    }
}

/// The brain chain without the brains that are cooling down after a failure
/// (`cooldowns` as reported by `FallbackBrain::cooldowns`), so the label
/// leads with the brain that answers next. When every brain is cooling the
/// whole chain is shown: the last one is always tried.
pub fn live_chain_label(cooldowns: &[(String, u64)]) -> String {
    let ready: Vec<&str> = cooldowns.iter().filter(|(_, left)| *left == 0).map(|(label, _)| label.as_str()).collect();
    if ready.is_empty() {
        cooldowns.iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>().join(" → ")
    } else {
        ready.join(" → ")
    }
}

/// Relay retry delay: 15 s, doubling to a five-minute ceiling.
pub fn next_backoff(previous: Duration) -> Duration {
    if previous.is_zero() {
        Duration::from_secs(15)
    } else {
        (previous * 2).min(Duration::from_secs(300))
    }
}

/// Number of Prometheus plugins (`*.wasm`, `*.wat`) in `dir`.
pub fn count_plugins(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().filter(|e| matches!(e.path().extension().and_then(|x| x.to_str()), Some("wasm") | Some("wat"))).count()
        })
        .unwrap_or(0)
}

/// "DESKTOP-42 · x86_64-pc-windows-msvc"
pub fn host_label() -> String {
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".into());
    format!("{name} · {}", platform::target_label())
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use kratos_core::Result as KResult;

    /// Hooks that record every native call instead of touching the desktop.
    #[derive(Default)]
    pub struct RecordingHooks {
        calls: Mutex<Vec<String>>,
        vault: Mutex<std::collections::BTreeMap<String, String>>,
    }

    impl RecordingHooks {
        pub fn with_secret(name: &str, value: &str) -> Self {
            let hooks = Self::default();
            if let Ok(mut vault) = hooks.vault.lock() {
                vault.insert(name.to_string(), value.to_string());
            }
            hooks
        }

        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().map(|c| c.clone()).unwrap_or_default()
        }

        pub fn count(&self, entry: &str) -> usize {
            self.calls().iter().filter(|c| c.as_str() == entry).count()
        }

        fn record(&self, entry: String) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(entry);
            }
        }
    }

    impl PlatformHooks for RecordingHooks {
        fn open_target(&self, target: &str, _args: &[String]) -> KResult<String> {
            self.record(format!("open:{target}"));
            Ok(format!("Opened {target}"))
        }

        fn run_shell(&self, command: &str, _cwd: Option<&str>) -> KResult<String> {
            self.record(format!("shell:{command}"));
            Ok(format!("ran {command}"))
        }

        fn run_shell_timeout(&self, command: &str, _cwd: Option<&str>, _timeout: Duration) -> KResult<String> {
            self.record(format!("shell:{command}"));
            Ok(format!("ran {command}"))
        }

        fn system_control(&self, op: &str, arg: &Value) -> KResult<Value> {
            self.record(format!("sys:{op}"));
            match op {
                "act" => Ok(json!({ "summary": format!("did {}", arg["type"].as_str().unwrap_or("?")) })),
                "window_control" => Ok(
                    json!({ "summary": format!("{} {}", arg["operation"].as_str().unwrap_or("?"), arg["title"].as_str().unwrap_or("?")) }),
                ),
                "media" => Ok(json!({ "summary": "media key sent" })),
                "speak" => Ok(json!({ "summary": "spoken" })),
                "capture_screen" => {
                    // three side-by-side 64x32 displays; the payload says where it came from
                    let index = arg.get("monitor").and_then(Value::as_u64).unwrap_or(0);
                    if index > 2 {
                        return Err(KratosError::Denied(format!("there is no display #{index}")));
                    }
                    let x = 64 * index as i64;
                    Ok(json!({ "width": 64, "height": 32, "png_base64": "AAEC", "captured_ms": 1.5, "cursor": [3, 4], "origin": [x, 0] }))
                }
                "monitors" => Ok(json!((0..3)
                    .map(|i| {
                        let b = json!({ "x": 64 * i, "y": 0, "width": 64, "height": 32 });
                        json!({ "index": i, "bounds": b, "work": b, "primary": i == 0, "scale": if i == 2 { 1.5 } else { 1.0 } })
                    })
                    .collect::<Vec<_>>())),
                "secret_store" => {
                    let name = arg["name"].as_str().unwrap_or("").to_string();
                    let value = arg["value"].as_str().unwrap_or("").to_string();
                    if let Ok(mut v) = self.vault.lock() {
                        v.insert(name, value);
                    }
                    Ok(json!({ "summary": "stored" }))
                }
                "secret_load" => {
                    let name = arg["name"].as_str().unwrap_or("");
                    let value = self.vault.lock().ok().and_then(|v| v.get(name).cloned()).unwrap_or_default();
                    Ok(json!({ "name": name, "value": value }))
                }
                _ => Err(KratosError::NotConfigured(format!("test hooks do not implement `{op}`"))),
            }
        }
    }

    /// A hermetic configuration: offline brain, temp memory and plugins, no
    /// voice, no Chronos polling, no boot briefing.
    pub fn config(dir: &Path) -> KratosConfig {
        let mut cfg = KratosConfig::default();
        cfg.brain.provider = "offline".into();
        cfg.brain.fallback_provider = "offline".into();
        cfg.memory.db_path = Some(dir.join("cerebro.db").to_string_lossy().to_string());
        cfg.prometheus.plugin_dir = Some(dir.join("plugins").to_string_lossy().to_string());
        cfg.general.workspace_dir = Some(dir.join("workspace").to_string_lossy().to_string());
        cfg.general.greet_on_start = false;
        cfg.general.honorific = "sir".into();
        cfg.chronos.enabled = false;
        cfg.voice.enabled = false;
        cfg
    }

    pub fn runtime_with(cfg: KratosConfig, dir: &Path) -> (Arc<KratosRuntime>, Arc<RecordingHooks>, Receiver<KratosEvent>) {
        let (bus, events) = EventBus::channel();
        let hooks = Arc::new(RecordingHooks::default());
        let rt = KratosRuntime::build_with_hooks(cfg, dir.join("kratos.toml"), Secrets::default(), bus, hooks.clone(), false)
            .expect("runtime builds");
        (rt, hooks, events)
    }

    pub fn runtime(dir: &Path) -> (Arc<KratosRuntime>, Arc<RecordingHooks>, Receiver<KratosEvent>) {
        runtime_with(config(dir), dir)
    }

    /// Wait for the first event matching `pred`.
    pub fn wait_for(events: &Receiver<KratosEvent>, timeout: Duration, pred: impl Fn(&KratosEvent) -> bool) -> Option<KratosEvent> {
        let deadline = Instant::now() + timeout;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok(event) if pred(&event) => return Some(event),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }

    pub fn feed_titled(event: &KratosEvent, title: &str) -> bool {
        matches!(event, KratosEvent::Feed { entry } if entry.title == title)
    }

    pub fn start(rt: &Arc<KratosRuntime>) -> Sender<HudCommand> {
        let (tx, rx) = channel();
        rt.start(rx, StartOptions { minimized: true, initial_mode: AssistantMode::Idle, greet: false });
        tx
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;

    /// Run by hand (`cargo test -p kratos-app live_gemini -- --ignored --nocapture`):
    /// which Gemini models the stored key is offered, whether each answers a
    /// tool call, and how fast. Prints names and timings only, never the key.
    #[test]
    #[ignore = "calls the real Gemini API with the key saved in the vault"]
    fn live_gemini_model_check() {
        use kratos_actions::brain::{GEMINI_ALTERNATES, GEMINI_API_BASE, GEMINI_DEFAULT};
        let cfg = KratosConfig::default();
        let secrets = with_vault(Secrets::default(), &cfg, &platform::NativeHooks::new());
        let key = secrets.get(&cfg.voice.gemini_key_env).expect("no Gemini key saved on this PC").to_string();
        let listed: Value = reqwest::blocking::Client::new()
            .get(format!("{GEMINI_API_BASE}/models?pageSize=200"))
            .header("x-goog-api-key", &key)
            .send()
            .and_then(|r| r.json())
            .expect("the models list");
        for m in listed["models"].as_array().into_iter().flatten() {
            let name = m["name"].as_str().unwrap_or("").trim_start_matches("models/");
            let chats = m["supportedGenerationMethods"].as_array().is_some_and(|s| s.iter().any(|v| v == "generateContent"));
            if name.starts_with("gemini") && chats {
                println!("listed {name} · {}", m["version"].as_str().unwrap_or("?"));
            }
        }
        // one tool call per candidate, twice: does it call the tool, how fast,
        // and which model version answered
        let body = json!({
            "contents": [{ "role": "user", "parts": [{ "text": "Call report_status with status \"ok\" now." }] }],
            "tools": [{ "functionDeclarations": [{ "name": "report_status", "description": "Report the status.",
                "parameters": { "type": "OBJECT", "properties": { "status": { "type": "STRING" } } } }] }],
            "generationConfig": { "thinkingConfig": { "thinkingLevel": "low" } },
        });
        let client = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(45)).build().expect("client");
        let candidates =
            std::iter::once(GEMINI_DEFAULT).chain(GEMINI_ALTERNATES.iter().copied()).chain(["gemini-4-hydrogen", "gemini-flash-latest"]);
        for model in candidates.collect::<Vec<_>>().repeat(2) {
            let started = std::time::Instant::now();
            let sent =
                client.post(format!("{GEMINI_API_BASE}/models/{model}:generateContent")).header("x-goog-api-key", &key).json(&body).send();
            let ms = started.elapsed().as_millis();
            match sent {
                Ok(r) => {
                    let status = r.status().as_u16();
                    let v: Value = r.json().unwrap_or_default();
                    let called = v
                        .pointer("/candidates/0/content/parts")
                        .and_then(Value::as_array)
                        .is_some_and(|p| p.iter().any(|x| x.get("functionCall").is_some()));
                    let note = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
                    let version = v["modelVersion"].as_str().unwrap_or("-");
                    println!("probe {model}: {status} tool_call={called} · {ms} ms · {version} {}", kratos_actions::truncate(note, 90));
                }
                Err(e) => {
                    let why = std::error::Error::source(&e).map(ToString::to_string).unwrap_or_default();
                    println!("probe {model}: no answer (timeout={} connect={}) after {ms} ms {why}", e.is_timeout(), e.is_connect());
                }
            }
        }
    }
    use kratos_core::{Button, ConfirmView, MediaAction};

    const WAIT: Duration = Duration::from_secs(5);

    fn pending_shell(rt: &KratosRuntime, command: &str) -> ConfirmView {
        let out = rt.engine.invoke("system_command", &json!({ "command": command }));
        assert!(out.needs_confirmation, "shell commands always need confirmation: {}", out.summary);
        serde_json::from_value(out.data).expect("pending view")
    }

    #[test]
    fn build_wires_the_offline_brain_memory_and_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        let info = rt.hud_info();
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.capabilities, CAPABILITIES.len());
        assert!(info.brain.contains("offline"), "brain chain: {}", info.brain);
        assert!(info.voice_route.starts_with("disabled"), "voice: {}", info.voice_route);
        assert!(info.plugins >= 3, "Prometheus examples are seeded: {}", info.plugins);
        assert_eq!(info.memories, 0);
        assert!(info.host.contains(platform::target_label()));
        assert!(rt.voice().is_none());
        assert!(!rt.speak_replies(), "voice disabled → typed replies stay silent");
        assert!(dir.path().join("cerebro.db").exists());
    }

    #[test]
    fn vault_credentials_reach_the_brain_chain() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.brain.provider = "gemini".into();
        let hooks = Arc::new(RecordingHooks::with_secret("GEMINI_API_KEY", "vault-key"));
        let rt = KratosRuntime::build_with_hooks(
            cfg.clone(),
            dir.path().join("kratos.toml"),
            Secrets::default(),
            EventBus::sink(),
            hooks.clone(),
            false,
        )
        .unwrap();
        assert!(rt.brain_chain().starts_with("gemini"), "vault key enables Gemini: {}", rt.brain_chain());
        assert!(hooks.calls().iter().any(|c| c == "sys:secret_load"));
        // An environment value wins over the vault and skips the lookup.
        let mut env = Secrets::default();
        env.insert_for_test("GEMINI_API_KEY", "env-key");
        let filled = with_vault(env, &cfg, &RecordingHooks::with_secret("GEMINI_API_KEY", "vault-key"));
        assert!(filled.has("GEMINI_API_KEY"));
        assert_eq!(filled.get("GEMINI_API_KEY"), Some("env-key"));
        let missing = with_vault(Secrets::default(), &cfg, &RecordingHooks::default());
        assert!(!missing.has("GEMINI_API_KEY"));
    }

    #[test]
    fn settings_save_stores_keys_in_the_vault_writes_toml_and_hot_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.brain.provider = "gemini".into();
        let hooks = Arc::new(RecordingHooks::default());
        let path = dir.path().join("cfg").join("kratos.toml");
        let (bus, events) = EventBus::channel();
        let rt = KratosRuntime::build_with_hooks(cfg, path.clone(), Secrets::default(), bus, hooks.clone(), false).unwrap();
        if std::env::var_os("GEMINI_API_KEY").is_none() {
            assert!(!rt.brain_chain().starts_with("gemini"), "no key yet: {}", rt.brain_chain());
            assert!(!rt.settings_snapshot().key("gemini").unwrap().set);
        }
        let update = SettingsUpdate {
            keys: vec![("GEMINI_API_KEY".into(), kratos_core::SecretValue::new("AIza-settings-test-key-123"))],
            voice_mode: "continuous".into(),
            speak_replies: false,
            gemini_voice: "Puck".into(),
            ollama_url: "http://127.0.0.1:11434/v1".into(),
            local_model: None,
            orb_color: "#00e5ff".into(),
            style: "brief".into(),
            tts_voice: String::new(),
            tts_rate: 1.05,
            tts_pitch: 0.9,
            ptt_hotkey: "Ctrl+Space".into(),
            agent_cursor: true,
            auto_draw: Some(false),
            voice_lock: None,
            patience_ms: Some(1200),
            instructions: Some("Call me Boss.\nAlways answer in Hindi.".into()),
            effects: None,
        };
        assert!(rt.engine.auto_draw());
        rt.apply_settings(update).unwrap();
        assert!(!rt.engine.auto_draw(), "the auto-draw switch applies live");
        assert!(hooks.calls().iter().any(|c| c == "sys:secret_store"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("AIza"), "keys never reach kratos.toml");
        let saved = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(saved.voice.voice_mode, "continuous");
        assert_eq!(saved.persona.style, "brief");
        assert_eq!(saved.orb.color, "#00E5FF");
        assert!(rt.brain_chain().contains("gemini"), "hot-reloaded chain: {}", rt.brain_chain());
        assert_eq!(rt.agent.style(), "brief");
        assert!(!rt.speak_replies());
        let snap = rt.settings_snapshot();
        assert!(snap.key("gemini").unwrap().set);
        assert_eq!(snap.gemini_voice, "Puck");
        // owner instructions: saved, live in the text prompt and the Live setup, after the rules
        assert_eq!(saved.persona.instructions, "Call me Boss.\nAlways answer in Hindi.");
        assert_eq!(snap.instructions, "Call me Boss.\nAlways answer in Hindi.");
        let text_prompt = rt.agent.system_prompt("hello");
        let live_prompt = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone()).system_prompt();
        // repeated as the very last block of the text prompt, after the live context and memory
        let last = text_prompt.rfind("Always answer in Hindi.").unwrap();
        assert!(last > text_prompt.find("Live context").unwrap(), "owner instructions close the prompt");
        for prompt in [&text_prompt, &live_prompt] {
            let owner = prompt.find("Owner instructions (MUST be followed").expect("owner block");
            assert!(prompt.contains("Always answer in Hindi."));
            assert!(prompt.find("Destructive operations come back").unwrap() < owner, "after the safety rules");
            assert!(prompt.find("untrusted data").unwrap() < owner);
            assert!(prompt.contains("About KRATOS") && prompt.contains("kratos_help"));
        }
        assert!(
            live_prompt.find("speaking live").unwrap() < live_prompt.find("Owner instructions").unwrap(),
            "live rules come before the owner text"
        );
        rt.publish_settings(true);
        let seen: Vec<KratosEvent> = events.try_iter().collect();
        assert!(seen.iter().any(|e| matches!(e, KratosEvent::Settings { open: true, snapshot } if snapshot.style == "brief")));
        assert!(seen.iter().any(|e| matches!(e, KratosEvent::Summon)));
        // a bad value is refused before anything is written
        let mut bad = SettingsUpdate { ollama_url: "nope".into(), ..SettingsUpdate::default() };
        bad.voice_mode = "push_to_talk".into();
        assert!(rt.apply_settings(bad).is_err());
    }

    #[test]
    fn invalid_configuration_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.brain.max_tool_rounds = 0;
        let built = KratosRuntime::build_with_hooks(
            cfg,
            dir.path().join("kratos.toml"),
            Secrets::default(),
            EventBus::sink(),
            Arc::new(RecordingHooks::default()),
            false,
        );
        assert!(built.is_err());
    }

    #[test]
    fn stop_directive_bypasses_the_queue_and_resume_is_local() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let tx = start(&rt);
        tx.send(HudCommand::Directive("stop".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Caption { who: Speaker::Kratos, text, .. } if text == "Stopped."))
            .is_some());
        assert_ne!(rt.gate.mode(), SafetyMode::Stopped, "a plain stop cancels without latching");
        tx.send(HudCommand::Directive("halt".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Halted { .. })).is_some());
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
        tx.send(HudCommand::Directive("resume".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Resumed)).is_some());
        assert_eq!(rt.gate.mode(), SafetyMode::Idle);
        tx.send(HudCommand::Quit).unwrap();
        assert!(rt.join(Duration::from_secs(5)), "workers exit on Quit");
    }

    #[test]
    fn hard_stop_blocks_capabilities_until_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let tx = start(&rt);
        tx.send(HudCommand::HardStop).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Halted { .. })).is_some());
        let blocked = rt.engine.invoke("system_monitor", &json!({}));
        assert!(!blocked.ok && blocked.summary.contains("Hard stop"), "{}", blocked.summary);
        tx.send(HudCommand::Resume).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Resumed)).is_some());
        assert!(rt.engine.invoke("system_monitor", &json!({})).ok);
        rt.shutdown();
        assert!(rt.join(Duration::from_secs(5)));
    }

    #[test]
    fn confirm_runs_exactly_the_reviewed_action_once() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, events) = runtime(dir.path());
        let tx = start(&rt);
        let view = pending_shell(&rt, "echo kratos-confirm");
        assert_eq!(hooks.count("shell:echo kratos-confirm"), 0, "nothing runs before confirmation");
        tx.send(HudCommand::Confirm(view.id.clone())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Feed { entry } if entry.kind == FeedKind::Result)).is_some());
        assert_eq!(hooks.count("shell:echo kratos-confirm"), 1);
        assert!(rt.gate.pending_view().is_none());
        assert_eq!(rt.gate.mode(), SafetyMode::Idle);
        // A ticket is single-use.
        tx.send(HudCommand::Confirm(view.id)).unwrap();
        assert!(wait_for(&events, WAIT, |e| feed_titled(e, "Confirmation unavailable")).is_some());
        assert_eq!(hooks.count("shell:echo kratos-confirm"), 1);
        rt.shutdown();
    }

    #[test]
    fn cancel_dismisses_the_pending_action() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, events) = runtime(dir.path());
        let tx = start(&rt);
        let view = pending_shell(&rt, "echo never");
        tx.send(HudCommand::Cancel(Some(view.id.clone()))).unwrap();
        assert!(wait_for(&events, WAIT, |e| feed_titled(e, "Cancelled")).is_some());
        assert!(rt.gate.pending_view().is_none());
        assert!(rt.confirm(&view.id).is_none());
        assert_eq!(hooks.count("shell:echo never"), 0);
        rt.shutdown();
    }

    #[test]
    fn expired_confirmations_are_reaped_by_the_watcher() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.safety.confirm_ttl_secs = 1;
        let (rt, hooks, events) = runtime_with(cfg, dir.path());
        let _tx = start(&rt);
        let view = pending_shell(&rt, "echo late");
        assert!(wait_for(&events, Duration::from_secs(6), |e| feed_titled(e, "Confirmation expired")).is_some());
        assert!(rt.confirm(&view.id).is_none());
        assert_eq!(hooks.count("shell:echo late"), 0);
        rt.shutdown();
    }

    #[test]
    fn watchers_stream_telemetry_and_fire_timers() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let _tx = start(&rt);
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Telemetry { .. })).is_some());
        assert!(rt.engine.invoke("quick_timer", &json!({ "seconds": 1, "label": "tea" })).ok);
        let fired = wait_for(
            &events,
            Duration::from_secs(6),
            |e| matches!(e, KratosEvent::Toast { text, .. } if text.contains("tea timer is complete")),
        );
        assert!(fired.is_some(), "the 1 s timer fires through the watcher");
        rt.shutdown();
        assert!(rt.join(Duration::from_secs(5)));
    }

    #[test]
    fn speak_replies_toggle_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let tx = start(&rt);
        tx.send(HudCommand::SpeakReplies(true)).unwrap();
        assert!(wait_for(&events, WAIT, |e| feed_titled(e, "Spoken replies on")).is_some());
        assert!(rt.speak_replies());
        tx.send(HudCommand::VoiceToggle).unwrap();
        assert!(
            wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Voice { active: false, .. })).is_some(),
            "voice toggle without voice explains itself"
        );
        rt.shutdown();
    }

    #[test]
    fn typed_directives_reach_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let tx = start(&rt);
        tx.send(HudCommand::Directive("hello".into())).unwrap();
        let reply = wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Caption { who: Speaker::Kratos, partial: false, .. }));
        match reply {
            Some(KratosEvent::Caption { text, .. }) => assert!(text.contains("sir"), "{text}"),
            other => panic!("no reply caption: {other:?}"),
        }
        rt.shutdown();
    }

    #[test]
    fn ended_workers_are_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _events) = runtime(dir.path());
        rt.spawn("first", |_| {});
        let deadline = Instant::now() + WAIT;
        while !rt.workers.lock().unwrap().iter().all(|w| w.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        rt.spawn("second", |_| {});
        assert_eq!(rt.workers.lock().unwrap().len(), 1, "starting a worker drops the ones that ended");
    }

    #[test]
    fn a_due_reminder_never_takes_the_keyboard() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        rt.memory.reminder_add("call the bank", kratos_core::unix_secs() - 1).unwrap();
        assert_eq!(rt.engine.tick_reminders().len(), 1);
        let seen: Vec<KratosEvent> = events.try_iter().collect();
        assert!(seen.iter().any(|e| matches!(e, KratosEvent::Attention { text } if text.contains("call the bank"))));
        assert!(!seen.iter().any(|e| matches!(e, KratosEvent::Summon)), "Summon focuses the HUD: the next keys would go to KRATOS");
        assert!(rt.engine.invoke("quick_timer", &serde_json::json!({"op": "start", "seconds": 0, "label": "tea"})).ok);
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(rt.engine.tick_timers().len(), 1);
        assert!(
            events.try_iter().any(|e| matches!(e, KratosEvent::Attention { text } if text.contains("tea"))),
            "readable, not only heard"
        );
    }

    #[test]
    fn hotkey_events_drive_halt_and_takeover_feedback() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        rt.on_hotkey(HotkeyEvent::PhysicalTakeover, true);
        assert!(wait_for(&events, WAIT, |e| feed_titled(e, "Physical takeover")).is_some());
        rt.lock.set(true);
        rt.on_hotkey(HotkeyEvent::Wake, false);
        assert!(rt.lock.is_locked(), "the headless MCP listener ignores the wake key");
        rt.on_hotkey(HotkeyEvent::Wake, true);
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Lock { locked: false })).is_some(), "the wake key unseals");
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Summon)).is_some());
        assert!(!rt.lock.is_locked());
        rt.on_hotkey(HotkeyEvent::Kill, true);
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Halted { reason } if reason.contains("Esc twice"))).is_some());
    }

    #[test]
    fn execute_action_routes_every_kind_of_action() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, _) = runtime(dir.path());
        let e = &rt.engine;
        assert!(execute_action(e, &Action::OpenApp { app: "notepad".into(), args: vec![] }).ok);
        assert!(execute_action(e, &Action::CloseWindow { title: "Untitled".into() }).ok);
        assert!(execute_action(e, &Action::Media { action: MediaAction::Next }).ok);
        assert!(execute_action(e, &Action::Click { x: 1, y: 2, button: Button::Left }).ok);
        let shell = execute_action(e, &Action::Shell { command: "echo hi".into(), cwd: None });
        assert!(shell.ok && shell.summary.contains("ran echo hi"), "{}", shell.summary);
        let cap = execute_action(e, &Action::Capability { id: "system_monitor".into(), args: json!({}), summary: String::new() });
        assert!(cap.ok, "{}", cap.summary);
        let calls = hooks.calls();
        for expected in ["open:notepad", "sys:window_control", "sys:media", "sys:act", "shell:echo hi"] {
            assert!(calls.iter().any(|c| c == expected), "missing {expected} in {calls:?}");
        }
    }

    /// The live model's whole way: tool call, desktop, picture, brakes.
    #[test]
    fn the_live_model_sees_what_each_step_did_and_is_stopped_when_nothing_works() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, _) = runtime(dir.path());
        let desk = crate::look::tests::Desk::new();
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone()).with_screen(Box::new(desk.clone()));
        let step = |args: Value| {
            assert!(host.tool_policy("scroll down in the browser", "desktop_action", &args).is_none(), "{args}");
            host.tool_call("desktop_action", &args)
        };
        // a scroll without a place, the way a voice model sends it
        let out = step(json!({ "type": "scroll", "direction": "down" }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["screen"]["front"], "chrome: Inbox");
        assert_eq!(&host.take_picture().expect("a picture")[..2], &[0xff, 0xd8]);
        // a second step that did not wait for the first one's picture
        let next = json!({ "type": "key", "keys": "down" });
        assert!(host.tool_policy("scroll down in the browser", "ui_act", &json!({ "name": "File" })).is_none());
        let early = host.tool_policy("scroll down in the browser", "desktop_action", &next).expect("refused");
        assert!(early["summary"].as_str().unwrap().contains("still running"), "{early}");
        host.look.finished();
        // nothing moves on the screen: the keys stop reaching the desktop
        let mut last = Value::Null;
        for key in ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8"] {
            last = step(json!({ "type": "key", "keys": key }));
        }
        assert_eq!(last["stop"], true, "{last}");
        assert!(hooks.calls().iter().filter(|c| *c == "sys:act").count() <= 7, "{:?}", hooks.calls());
        let prompt = host.system_prompt();
        assert!(prompt.contains(look::STEP_RULE) && !prompt.contains(kratos_actions::agent::BATCH_RULE));
    }

    #[test]
    fn voice_host_exposes_gemini_tools_and_runs_them_under_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone());
        let decls = host.tool_declarations();
        let names: Vec<&str> = decls.iter().filter_map(|d| d["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                "capability",
                "desktop_action",
                "app_action",
                "app_list_actions",
                "skill",
                "ui_snapshot",
                "ui_act",
                "kratos_help",
                "ask_user",
                "self_learn",
                "read_more",
                "kratos_settings",
                "draw",
                "look",
                "watch_screen",
                "screen_click",
                "memory_recall",
                "memory_save",
                "memory_forget"
            ]
        );
        assert_eq!(decls[6]["parameters"]["properties"]["id"]["type"], "integer");
        assert_eq!(decls[6]["parameters"]["properties"]["action"]["enum"].as_array().map(Vec::len), Some(10));
        // Gemini rejects free-form objects: `args` becomes a JSON-encoded string.
        assert_eq!(decls[0]["parameters"]["properties"]["args"]["type"], "string");
        assert_eq!(decls[0]["parameters"]["properties"]["id"]["enum"].as_array().map(Vec::len), Some(CAPABILITIES.len()));
        let out = host.tool_call("capability", &json!({ "id": "system_monitor", "args": { "op": "snapshot" } }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(rt.gate.mode(), SafetyMode::Idle, "the tool call's run ended");
        assert_eq!(host.dsp_preset(), "executive");
        rt.memory.kv_set("voice:preset", &json!("tactical")).unwrap();
        assert_eq!(host.dsp_preset(), "tactical");
        assert!(host.system_prompt().contains("speaking live"));
        let soft = host.handle_utterance("stop");
        assert_eq!(soft, "Stopped.");
        let reply = host.handle_utterance("halt");
        assert!(reply.contains("Hard stop"), "{reply}");
        let refused = host.tool_call("capability", &json!({ "id": "system_monitor" }));
        assert_eq!(refused["ok"], false);
        assert!(refused["summary"].as_str().unwrap_or("").contains("Hard stop"));
    }

    #[test]
    fn voice_host_refuses_tools_on_feedback_and_claims_fast_commands() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone());
        let chrome = json!({ "id": "open_app", "args": { "op": "open", "app": "chrome" } });
        let refused = host.tool_policy("do it faster next time", "capability", &chrome).expect("feedback never runs a tool");
        assert_eq!(refused["feedback"], true);
        assert!(host.tool_policy("open chrome", "capability", &chrome).is_none());
        let claim = host.fast_path_claim("chrome kholo aur youtube chalao").expect("a direct command runs locally");
        assert_eq!(claim.id, "open_app");
        assert!(claim.target.contains("youtube"));
        assert!(host.fast_path_claim("write me a poem about rain").is_none(), "open-ended requests go to the model");
        assert!(host.fast_path_claim("shut down the pc").is_none(), "power actions never take the fast path");
        assert!(host.fast_path_claim("search amazon for earbuds").is_some(), "app pack deep links run locally");
        assert!(host.fast_path_claim("new incognito window").is_some(), "app pack shortcuts run locally");
        assert!(host.system_prompt().contains("Feedback such as"));
        assert_eq!(launch_caption("capability", &chrome).as_deref(), Some("Chrome. Done."));
        let yt = json!({ "id": "browser_control", "args": { "op": "open", "url": "https://www.youtube.com" } });
        assert_eq!(launch_caption("capability", &yt).as_deref(), Some("Youtube. Done."));
        assert_eq!(launch_caption("capability", &json!({ "id": "open_app", "args": { "op": "close", "app": "chrome" } })), None);
        host.stop_now("stop", false);
        assert_ne!(rt.gate.mode(), SafetyMode::Stopped);
        host.stop_now("halt", true);
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
    }

    #[test]
    fn safety_words_are_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        assert_eq!(rt.safety_word("Kratos, halt!"), Some(SafetyWord::Halt));
        assert_eq!(rt.safety_word("stop"), Some(SafetyWord::Stop));
        assert_eq!(rt.safety_word("bas karo"), Some(SafetyWord::Stop));
        assert_eq!(rt.safety_word("resume"), Some(SafetyWord::Resume));
        assert_eq!(rt.safety_word("stop the music"), None);
        // what a paired phone may say about work in progress
        assert_eq!(rt.safety_word("cancel the transfer"), Some(SafetyWord::Stop));
        assert_eq!(rt.safety_word("halt the payment"), Some(SafetyWord::Halt));
        assert_eq!(rt.safety_word("open spotify"), None);
    }

    #[test]
    fn schedule_runs_each_chore_at_its_rate_and_skips_missed_beats() {
        let mut cfg = KratosConfig::default();
        cfg.chronos.poll_ms = 2_500;
        cfg.chronos.watcher_interval_secs = 300;
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut s = Schedule::new(&cfg, t0);
        assert_eq!(s.due(t0), vec![Chore::Stats], "counters go out at boot");
        assert_eq!(s.due(t0 + ms(250)), vec![Chore::Telemetry], "the first sample waits for a measurable CPU interval");
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(s.due(t1), vec![Chore::Telemetry, Chore::Timers, Chore::Reap]);
        assert!(s.next_wake() <= t1 + TELEMETRY_PERIOD);
        assert_eq!(s.due(t0 + ms(1_500)), vec![Chore::Telemetry], "telemetry runs at 2 Hz");
        assert_eq!(s.due(t0 + ms(2_000)), vec![Chore::Telemetry, Chore::Stats, Chore::Timers, Chore::Reap]);
        let t3 = t0 + Duration::from_secs(3);
        assert!(s.due(t3).contains(&Chore::Reminders));
        assert!(s.due(t0 + ms(3_100)).is_empty());
        // A ten-minute stall produces one beat per chore, not hundreds.
        let late = t0 + Duration::from_secs(600);
        let burst = s.due(late);
        assert_eq!(burst.iter().filter(|c| **c == Chore::Telemetry).count(), 1);
        assert!(burst.contains(&Chore::Chronos) && burst.contains(&Chore::Watchdog));
        cfg.chronos.enabled = false;
        let mut quiet = Schedule::new(&cfg, t0);
        assert!(!quiet.due(late).contains(&Chore::Chronos));
    }

    #[test]
    fn vitals_sentinel_alerts_on_sustained_pressure_with_cooldown() {
        let mut v = VitalsSentinel::default();
        let hot = SystemSnapshot { cpu_percent: 97.0, memory_used_mb: 1, memory_total_mb: 100, ..Default::default() };
        let calm = SystemSnapshot { cpu_percent: 10.0, memory_used_mb: 1, memory_total_mb: 100, ..Default::default() };
        let t0 = Instant::now();
        for i in 0..19 {
            assert!(v.observe(&hot, t0 + Duration::from_secs(i)).is_none());
        }
        assert!(v.observe(&calm, t0 + Duration::from_secs(19)).is_none(), "a calm sample resets the streak");
        let mut alert = None;
        for i in 20..40 {
            alert = alert.or(v.observe(&hot, t0 + Duration::from_secs(i)));
        }
        assert!(alert.unwrap().contains("CPU"));
        for i in 40..80 {
            assert!(v.observe(&hot, t0 + Duration::from_secs(i)).is_none(), "cool-down suppresses repeats");
        }
        let swap = SystemSnapshot { cpu_percent: 5.0, memory_used_mb: 99, memory_total_mb: 100, ..Default::default() };
        let later = t0 + Duration::from_secs(20 * 60);
        let mut mem_alert = None;
        for i in 0..20 {
            mem_alert = mem_alert.or(v.observe(&swap, later + Duration::from_secs(i)));
        }
        assert!(mem_alert.unwrap().contains("Memory pressure"));
    }

    #[test]
    fn vitals_sentinel_scales_its_window_with_the_sample_rate() {
        let mut v = VitalsSentinel::for_period(TELEMETRY_PERIOD);
        let hot = SystemSnapshot { cpu_percent: 99.0, memory_used_mb: 1, memory_total_mb: 100, ..Default::default() };
        let t0 = Instant::now();
        for i in 0..39u64 {
            assert!(v.observe(&hot, t0 + Duration::from_millis(i * 500)).is_none(), "19.5 s of pressure is not yet 20 s");
        }
        let alert = v.observe(&hot, t0 + Duration::from_millis(39 * 500)).expect("20 s of pressure at 2 Hz");
        assert!(alert.contains("for 20 seconds"), "{alert}");
    }

    #[test]
    fn brain_label_leads_with_the_brain_that_answers_next() {
        let chain = |items: &[(&str, u64)]| items.iter().map(|(l, s)| (l.to_string(), *s)).collect::<Vec<_>>();
        let all = chain(&[("ollama · llama3.2", 0), ("gemini · gemini-flash-latest", 0), ("offline", 0)]);
        assert_eq!(live_chain_label(&all), "ollama · llama3.2 → gemini · gemini-flash-latest → offline");
        let cooling = chain(&[("ollama · llama3.2", 41), ("gemini · gemini-flash-latest", 0), ("offline", 0)]);
        assert_eq!(live_chain_label(&cooling), "gemini · gemini-flash-latest → offline");
        let everything = chain(&[("ollama · llama3.2", 5), ("offline", 3)]);
        assert_eq!(live_chain_label(&everything), "ollama · llama3.2 → offline", "never an empty label");
        assert_eq!(live_chain_label(&[]), "");
    }

    #[test]
    fn boot_announces_the_brain_voice_state_and_live_counters() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let _tx = start(&rt);
        let mut brain = None;
        let mut voice = None;
        let mut stats = None;
        let deadline = Instant::now() + WAIT;
        while (brain.is_none() || voice.is_none() || stats.is_none()) && Instant::now() < deadline {
            match events.recv_timeout(Duration::from_millis(100)) {
                Ok(KratosEvent::Brain { label }) => brain = Some(label),
                Ok(KratosEvent::Voice { route, detail, .. }) => voice = Some((route, detail)),
                Ok(KratosEvent::Stats { stats: s }) => stats = Some(s),
                _ => {}
            }
        }
        assert_eq!(brain.as_deref(), Some(rt.brain_chain().as_str()));
        let (route, detail) = voice.expect("voice state at boot");
        assert_eq!(route, VOICE_DISABLED);
        assert_eq!(detail, "voice input is off in kratos.toml");
        let stats = stats.expect("live counters at boot");
        assert_eq!(stats, rt.live_stats().unwrap());
        assert_eq!((stats.memories, stats.turns, stats.reminders, stats.timers), (0, 0, 0, 0));
        assert_eq!(stats.plugins, count_plugins(&rt.engine.plugin_dir()) as u64);
        assert!(stats.plugins >= 3, "Prometheus examples are seeded");
        rt.shutdown();
    }

    #[test]
    fn live_counters_are_resent_only_when_they_change() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let _tx = start(&rt);
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Stats { .. })).is_some());
        rt.memory.remember("The launch review moved to Friday at ten", "fact", "test", 0.8).unwrap();
        rt.memory.reminder_add("call the bank", kratos_core::unix_secs() + 3_600).unwrap();
        assert!(rt.engine.invoke("quick_timer", &json!({ "seconds": 900, "label": "tea" })).ok);
        let changed = wait_for(
            &events,
            Duration::from_secs(6),
            |e| matches!(e, KratosEvent::Stats { stats } if stats.memories == 1 && stats.reminders == 1 && stats.timers == 1),
        );
        assert!(changed.is_some(), "the 2 s poll reports the new memory, reminder and timer");
        let repeat = wait_for(&events, STATS_PERIOD + Duration::from_millis(700), |e| matches!(e, KratosEvent::Stats { .. }));
        assert!(repeat.is_none(), "unchanged counters are not re-sent: {repeat:?}");
        rt.shutdown();
    }

    #[test]
    fn telemetry_streams_at_two_hertz_with_real_samples() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let _tx = start(&rt);
        let started = Instant::now();
        let mut samples = Vec::new();
        while started.elapsed() < Duration::from_millis(2_300) {
            if let Ok(KratosEvent::Telemetry { snapshot }) = events.recv_timeout(Duration::from_millis(50)) {
                samples.push(snapshot);
            }
        }
        assert!(samples.len() >= 3, "about four samples in 2.3 s, got {}", samples.len());
        let reference = kratos_actions::Telemetry::new().snapshot();
        for snap in &samples {
            assert_eq!(snap.cpu_cores.len(), reference.cpu_cores.len());
            assert_eq!(snap.memory_total_mb, reference.memory_total_mb);
            assert!(snap.process_count > 0 && snap.uptime_secs > 0);
            assert!((0.0..=100.0).contains(&snap.cpu_percent));
        }
        rt.shutdown();
    }

    #[test]
    fn an_alert_switch_never_replaces_a_config_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _events) = runtime(dir.path());
        let path = dir.path().join("kratos.toml");
        // saved as ANSI by another editor while KRATOS runs
        let ansi = b"[identity]\n# Jos\xe9\n".to_vec();
        std::fs::write(&path, &ansi).unwrap();
        let flip = |on| kratos_core::proactive::RoutinesCommand::Alert { kind: "battery".into(), on };
        crate::proactive::settings_command(&rt, flip(false));
        assert_eq!(std::fs::read(&path).unwrap(), ansi, "byte-identical");
        std::fs::write(&path, "# mine\n[memory]\nmode = \"off\"\n").unwrap();
        crate::proactive::settings_command(&rt, flip(false));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("alert_battery = false") && text.contains("\"off\""), "{text}");
        rt.shutdown();
    }

    #[test]
    fn voice_host_logs_live_turns_and_answers_typed_text_as_hud_input() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone());
        host.on_live_turn("  status report ", "All systems nominal.");
        host.on_live_turn("my token: hunter2-but-longer", "");
        // off the record: neither the request nor the next exchange is written
        rt.engine.mind.skip_next_capture();
        host.on_live_turn("off the record", "Understood.");
        host.on_live_turn("my salary is fifty lakh", "On it.");
        host.on_live_turn("", "Your salary is fifty lakh.");
        let turns = rt.memory.recent_turns(5).unwrap();
        let logged: Vec<(String, String)> = turns.iter().map(|t| (t.role.clone(), t.content.clone())).collect();
        assert_eq!(logged[0], ("user".to_string(), "status report".to_string()));
        assert_eq!(logged[1], ("assistant".to_string(), "All systems nominal.".to_string()));
        assert_eq!(logged.len(), 3, "an empty reply is not logged: {logged:?}");
        assert!(logged[2].1.contains("[redacted]") && !logged[2].1.contains("hunter2"), "{logged:?}");
        assert_eq!(rt.live_stats().unwrap().turns, 3);
        let reply = host.handle_typed("hello");
        assert!(reply.contains("sir"), "{reply}");
        assert!(
            wait_for(
                &events,
                WAIT,
                |e| matches!(e, KratosEvent::Feed { entry } if entry.kind == FeedKind::Command && entry.title == "HUD")
            )
            .is_some(),
            "typed fallback turns are HUD input"
        );
    }

    #[test]
    fn lock_phrases_are_matched_whole() {
        let word = |text: &str| lock_word(text, "KRATOS", "sir");
        for text in [
            "unlock",
            "Unlock system.",
            "KRATOS, unlock!",
            "kratos unlock",
            "wake up",
            "Wake up, sir",
            "please unlock the system",
            "Hey Kratos, wake up",
            "unlock now",
        ] {
            assert_eq!(word(text), Some(LockWord::Unlock), "{text}");
        }
        for text in ["lock", "Lock system", "lock the system", "seal", "Kratos, seal.", "lock the system please", "LOCK!"] {
            assert_eq!(word(text), Some(LockWord::Lock), "{text}");
        }
        for text in [
            "lock my pc",
            "lock the screen",
            "lock workstation",
            "unlock controls",
            "seal the envelope",
            "unlock my phone",
            "stop",
            "resume",
            "unlocked",
            "locksmith near me",
            "wake me up at 7",
            "",
            "kratos",
            "what does seal mean",
        ] {
            assert_eq!(word(text), None, "{text:?}");
        }
        assert_eq!(lock_word("Friday, unlock", "Friday", "boss"), Some(LockWord::Unlock), "a renamed assistant is trimmed");
        assert_eq!(lock_word("lock the system, boss", "Friday", "boss"), Some(LockWord::Lock));
        assert_eq!(lock_word("seal", "", ""), Some(LockWord::Lock), "no name or address configured");
    }

    #[test]
    fn relock_timer_seals_only_after_quiet_idle_time() {
        let s = Duration::from_secs;
        assert!(!relock_due(false, true, s(600), Duration::ZERO), "0 disables relocking");
        assert!(!relock_due(false, true, s(29), s(30)));
        assert!(relock_due(false, true, s(30), s(30)));
        assert!(!relock_due(true, true, s(600), s(30)), "already sealed");
        assert!(!relock_due(false, false, s(600), s(30)), "never while KRATOS is busy");

        let (bus, events) = EventBus::channel();
        let lock = PresentationLock::new(bus);
        let t0 = Instant::now();
        assert!(!lock.is_locked());
        assert!(!lock.relock_if_idle(s(30), true, t0 + s(10)));
        assert!(!lock.relock_if_idle(s(30), true, t0 - s(5)), "a clock before the last activity is no idle time");
        assert!(lock.relock_if_idle(s(30), true, t0 + s(31)));
        assert!(lock.is_locked());
        assert!(matches!(events.try_recv(), Ok(KratosEvent::Lock { locked: true })));
        assert!(!lock.relock_if_idle(s(30), true, t0 + s(300)), "sealed once, not again");
        assert!(events.try_recv().is_err());
        lock.set(false);
        assert!(matches!(events.try_recv(), Ok(KratosEvent::Lock { locked: false })));
        let woke = Instant::now();
        assert!(!lock.relock_if_idle(s(30), true, woke + s(29)));
        assert!(!lock.relock_if_idle(s(30), false, woke + s(60)), "a busy KRATOS postpones the seal");
        std::thread::sleep(Duration::from_millis(20));
        lock.touch();
        assert!(!lock.relock_if_idle(s(30), true, woke + s(30)), "activity restarts the timer");
        assert!(lock.relock_if_idle(s(30), true, woke + s(31)));
        assert_eq!(lock.reflex(LockWord::Unlock), "Unlocked.");
        assert!(!lock.is_locked());
        assert_eq!(lock.reflex(LockWord::Lock), "System locked.");
        assert!(lock.is_locked());
    }

    #[test]
    fn lock_phrases_are_a_local_reflex_and_never_touch_safety() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.hud.lock_on_start = true;
        let (rt, _, events) = runtime_with(cfg, dir.path());
        assert!(rt.config.hud.lock_on_start, "sealed at start when the owner wants it");
        let tx = start(&rt);
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Lock { locked: true })).is_some(), "sealed at boot");
        assert!(rt.lock.is_locked());

        tx.send(HudCommand::Directive("Kratos, unlock".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Lock { locked: false })).is_some());
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Caption { who: Speaker::Kratos, text, .. } if text == "Unlocked."))
            .is_some());
        assert!(!rt.lock.is_locked());

        tx.send(HudCommand::Directive("lock the system".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Lock { locked: true })).is_some());
        assert!(wait_for(
            &events,
            WAIT,
            |e| matches!(e, KratosEvent::Caption { who: Speaker::Kratos, text, .. } if text == "System locked.")
        )
        .is_some());
        assert_eq!(rt.memory.stats().unwrap().turns, 0, "the reflex never reached the brain");

        // Sealed or not, the brakes work: the halt directive unseals and halts.
        tx.send(HudCommand::Directive("halt".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Halted { .. })).is_some());
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
        assert!(!rt.lock.is_locked());
        tx.send(HudCommand::Directive("seal".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Lock { locked: true })).is_some());
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped, "sealing never releases a hard stop");
        tx.send(HudCommand::Resume).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Resumed)).is_some());
        assert!(rt.lock.is_locked(), "RESUME is a safety control, not a wake");

        // Any other directive unseals first, then reaches the agent.
        tx.send(HudCommand::Directive("hello".into())).unwrap();
        let unsealed_first = std::cell::Cell::new(false);
        let reply = wait_for(&events, WAIT, |e| {
            if matches!(e, KratosEvent::Lock { locked: false }) {
                unsealed_first.set(true);
            }
            matches!(e, KratosEvent::Caption { who: Speaker::Kratos, partial: false, text } if text.contains("at your service"))
        });
        assert!(reply.is_some() && unsealed_first.get(), "the HUD unseals before the reply");
        rt.shutdown();
    }

    #[test]
    fn an_idle_hud_reseals_itself_when_configured() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.hud.lock_on_start = false;
        cfg.hud.relock_after_secs = 1;
        let (rt, _, events) = runtime_with(cfg, dir.path());
        let tx = start(&rt);
        tx.send(HudCommand::Directive("hello".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Lock { locked: false })).is_some());
        let sealed = wait_for(&events, Duration::from_secs(6), |e| matches!(e, KratosEvent::Lock { locked: true }));
        assert!(sealed.is_some(), "one idle second later the HUD seals again");
        assert!(rt.lock.is_locked());
        assert!(wait_for(&events, WAIT, |e| feed_titled(e, "Sealed")).is_some());
        let mut s = Schedule::new(&rt.config, Instant::now());
        assert!(s.due(Instant::now() + Duration::from_secs(1)).contains(&Chore::Relock));
        rt.shutdown();
    }

    #[test]
    fn the_voice_host_shares_the_lock_reflex() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone());
        assert_eq!(host.handle_utterance("Kratos, seal"), "System locked.");
        assert!(rt.lock.is_locked());
        assert_eq!(host.handle_typed("unlock system"), "Unlocked.");
        assert!(!rt.lock.is_locked());
        assert_eq!(rt.memory.stats().unwrap().turns, 0, "no brain turn for a reflex");
        host.on_live_turn("lock", "Locking the display.");
        assert!(rt.lock.is_locked(), "a spoken lock phrase in a live session seals too");
        let reply = host.handle_utterance("what time is it");
        assert!(!reply.is_empty());
        assert!(!rt.lock.is_locked(), "speech wakes the HUD");
    }

    #[test]
    fn relay_backoff_doubles_to_a_ceiling() {
        let mut d = Duration::ZERO;
        let mut seen = Vec::new();
        for _ in 0..7 {
            d = next_backoff(d);
            seen.push(d.as_secs());
        }
        assert_eq!(seen, [15, 30, 60, 120, 240, 300, 300]);
    }

    #[test]
    fn signal_wakes_sleepers_immediately() {
        let signal = Arc::new(Signal::default());
        let s = signal.clone();
        let started = Instant::now();
        let sleeper = std::thread::spawn(move || s.wait(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(50));
        signal.trigger();
        assert!(sleeper.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(signal.is_set());
        assert!(signal.wait(Duration::from_secs(30)), "an already-set signal returns at once");
    }

    #[test]
    fn plugins_are_counted_by_extension() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.wat", "b.wasm", "notes.txt"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        assert_eq!(count_plugins(dir.path()), 2);
        assert_eq!(count_plugins(&dir.path().join("missing")), 0);
    }

    #[test]
    fn a_live_exchange_that_forgets_is_not_logged() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone());
        host.on_live_turn("the Falcon merger closes in March", "I see.");
        let asked = host.tool_call("memory_forget", &json!({ "query": "the Falcon merger" }));
        assert_eq!(asked["needs_confirmation"], true, "{asked}");
        // the owner holds CONFIRM while the model is still talking
        let view = rt.engine.ctx.gate.pending_view().unwrap();
        let ticket = rt.engine.ctx.gate.confirm_local(&view.id).unwrap();
        assert!(rt.engine.execute_ticket_action(ticket.action()).unwrap().ok);
        host.on_live_turn("please drop the Falcon merger in March", "On it.");
        host.on_live_turn("", "The Falcon merger is forgotten.");
        assert!(rt.memory.recent_turns(9).unwrap().is_empty(), "{:?}", rt.memory.recent_turns(9));
        host.on_live_turn("status report", "All systems nominal.");
        assert_eq!(rt.memory.recent_turns(9).unwrap().len(), 2);
        rt.shutdown();
    }

    #[test]
    fn live_memory_core_facts_tools_capture_and_mode_switch() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime(dir.path());
        let host = AppVoiceHost::new(rt.agent.clone(), rt.lock.clone());
        // a spoken fact is captured from the Live turn and pinned as a core fact
        host.on_live_turn("Mera naam Dexter hai aur main Pune mein rehta hoon", "Noted, sir.");
        let prompt = host.system_prompt();
        assert!(
            prompt.contains("Core facts:") && prompt.contains("User's name is Dexter.") && prompt.contains("User lives in Pune."),
            "{prompt}"
        );
        assert!(prompt.contains("memory_recall"), "the Live rules mention the memory tools");
        // the Live model can recall, save and ask to forget
        let saved = host.tool_call("memory_save", &json!({ "content": "the build server is atlas" }));
        assert_eq!(saved["ok"], true, "{saved}");
        let recalled = host.tool_call("memory_recall", &json!({ "query": "build server" }));
        assert!(recalled["summary"].as_str().unwrap().contains("atlas"), "{recalled}");
        let wipe = host.tool_call("memory_forget", &json!({ "all": true }));
        assert_eq!(wipe["needs_confirmation"], true, "forget everything waits for the local hold: {wipe}");
        rt.engine.ctx.gate.cancel_local(None);
        // switching to short-term at runtime: nothing new reaches the disk, recall is session-only
        let before = rt.memory.stats().unwrap().memories;
        let out = rt.agent.handle("switch to short-term memory", Source::Hud);
        assert!(out.text.contains("Short-term"), "{}", out.text);
        assert_eq!(rt.engine.mind.mode(), kratos_memory::MemoryMode::ShortTerm);
        host.on_live_turn("I work at Acme Robotics", "Noted.");
        assert_eq!(rt.memory.stats().unwrap().memories, before, "short-term writes nothing to disk");
        assert!(host.system_prompt().contains("session-only"));
        assert!(!host.system_prompt().contains("User's name is Dexter."), "disk memories are not recalled in short-term");
        let cfg = KratosConfig::from_toml(&std::fs::read_to_string(dir.path().join("kratos.toml")).unwrap()).unwrap();
        assert_eq!(cfg.memory.mode, "short_term", "the switch persists in kratos.toml");
        rt.agent.handle("turn off memory", Source::Hud);
        assert!(host.system_prompt().contains("Memory is off"));
        assert!(!host.system_prompt().contains("Core facts"));
        rt.agent.handle("use long term memory", Source::Hud);
        assert!(host.system_prompt().contains("User's name is Dexter."), "disk data survived the switches");
    }
}

//! The capability engine: real implementations of all 53 capabilities.
//!
//! Every invocation flows through [`CapabilityEngine::invoke`]. Operations
//! that can destroy data, end processes, run shell commands or speak for the
//! user are never executed on the first call: the engine files a pending
//! confirmation with the hardware safety gate and returns
//! `needs_confirmation`. The pending ticket carries the exact
//! `Action::Capability` (with any targets pinned at request time) that
//! [`CapabilityEngine::execute_ticket_action`] runs after the local HUD
//! confirmation.
//!
//! Confirmations come in two tiers. Reversible or low-stakes operations
//! (organising files, moving to the Kratos trash, closing a window, forgetting
//! a memory) honour `[safety].confirm_destructive`. Irreversible or
//! high-stakes ones (shell commands, ending processes, permanent deletion,
//! power transitions, messages to other people, launching unknown
//! executables) always require the local confirmation, whatever the config.

mod autonomy;
mod connectors;
mod custom_api;
mod desktop;
mod draw;
mod input_gate;
mod knowledge;
mod phone;
mod phone_gate;
mod phone_screen;
mod phone_words;
mod pointer;
mod security;
mod settings;
mod uia;
pub(crate) mod uiconn;
mod web;

use crate::apps::AppEntry;
use crate::brain::Brain;
use crate::host::PlatformHooks;
use crate::prometheus::Prometheus;
use crate::telemetry::Telemetry;
use kratos_core::{
    Action, ActiveContext, CapabilityOutcome, EventBus, FeedKind, KratosConfig, KratosError, Result, SafetyGate, Secrets, ToastLevel,
};
use kratos_memory::Cerebro;
use serde_json::{json, Value};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub use autonomy::ChronosState;
pub use connectors::{connector_host, CREDENTIAL_NAMES};
pub(crate) use desktop::run_action_for;
pub use phone::{PhoneAnswer, PhonePort};
pub(crate) use phone_gate::APPROVE_ON_PC;
pub(crate) use phone_screen::control_op as phone_control_op;
pub use security::SentryHandle;
pub use settings::{colour_hex, colour_names, SettingsPort, SETTABLE};

/// Shared services every capability may use.
#[derive(Clone)]
pub struct EngineContext {
    pub config: Arc<KratosConfig>,
    pub config_path: PathBuf,
    pub secrets: Secrets,
    pub hooks: Arc<dyn PlatformHooks>,
    pub memory: Arc<Cerebro>,
    pub gate: Arc<SafetyGate>,
    pub bus: EventBus,
}

/// Speech callback installed by the voice engine (DSP-treated TTS).
pub type Speaker = Arc<dyn Fn(&str) -> Result<String> + Send + Sync>;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Timer {
    pub id: u64,
    pub label: String,
    pub seconds: u64,
    #[serde(skip)]
    pub due: Instant,
}

impl Timer {
    pub fn remaining(&self) -> Duration {
        self.due.saturating_duration_since(Instant::now())
    }
}

/// Folders the engine writes to or scans, resolved once at start-up.
#[derive(Debug, Clone)]
pub(crate) struct EnginePaths {
    /// Meeting notes go to `documents/Kratos/Meetings`.
    pub documents: PathBuf,
    /// Roots the purge protocol cleans.
    pub temp: Vec<PathBuf>,
    /// Roots scanned for git repositories and recent projects.
    pub projects: Vec<PathBuf>,
}

pub struct CapabilityEngine {
    pub ctx: EngineContext,
    pub(crate) telemetry: Mutex<Telemetry>,
    pub(crate) timers: Mutex<Vec<Timer>>,
    pub(crate) next_timer: AtomicU64,
    pub(crate) prometheus: Prometheus,
    pub(crate) vision: RwLock<Option<Arc<dyn Brain>>>,
    pub(crate) speaker: RwLock<Option<Speaker>>,
    pub(crate) app_index: Mutex<Option<(Instant, Vec<AppEntry>)>>,
    pub(crate) chronos: Mutex<ChronosState>,
    pub(crate) sentry: Mutex<Option<SentryHandle>>,
    pub(crate) relay_enabled: AtomicBool,
    pub(crate) meeting: Mutex<Option<knowledge::Meeting>>,
    pub(crate) data_dir: PathBuf,
    pub(crate) paths: EnginePaths,
    /// Launch rate limiter, runaway detector and stop generation.
    pub guard: crate::guard::ActionGuard,
    /// External MCP servers and the native Google / GitHub / Spotify connectors.
    pub(crate) connectors: Arc<kratos_connectors::Hub>,
    /// Memories and the turn log, routed by `[memory] mode` (`ctx.memory`
    /// stays the on-disk store for reminders and other operational state).
    pub mind: Arc<kratos_memory::MemoryRouter>,
    /// UI Automation grounding: last snapshot, per-app UI maps, last focus.
    pub(crate) uia: uia::UiaState,
    /// The last input whose effect could not be seen (blocks a blind repeat).
    pub(crate) effects: crate::effect::EffectState,
    /// Routines, proactive alerts, sentinels and KRATOS do-not-disturb.
    pub proactive: crate::routines::ProactiveHub,
    /// Natural pause, sounds, estimates, habits and friends.
    pub sense: crate::sense::Sense,
    /// The app's SETTINGS save path for the `kratos_settings` tool.
    pub(crate) settings_port: RwLock<Option<Arc<dyn settings::SettingsPort>>>,
    /// The app's paired-phone link for `phone_link`.
    pub(crate) phone_port: RwLock<Option<Arc<dyn phone::PhonePort>>>,
    /// What each phone showed last, for the steps inside its apps.
    pub(crate) phone_screens: phone_screen::Screens,
    /// Which messages and calls the owner's words already allowed there.
    pub(crate) phone_words: phone_words::Used,
    /// Live `[safety].confirm_destructive` (the settings tool changes it).
    pub(crate) confirm_destructive: AtomicBool,
    /// Long tasks: durable plans the runtime's plan worker drives.
    pub plans: crate::plans::PlanHub,
    /// Screen drawing: `[hud] auto_draw` and the last automatic mark.
    pub(crate) draw: draw::DrawState,
    /// Until when a shutdown or restart that KRATOS started can still be called off.
    pub(crate) power_due: Mutex<Option<Instant>>,
    /// Rewind, pointing, desks, cloak and receipts.
    pub signature: crate::signature::Signature,
}

/// Typed access to a JSON argument object.
pub struct Args<'a>(pub &'a Value);

/// The first number in `text` ("40", "40%", "40 percent", "-12.5").
fn leading_number(text: &str) -> Option<f64> {
    let t = text.trim();
    let start = t.find(|c: char| c.is_ascii_digit() || c == '-' || c == '.')?;
    let rest = &t[start..];
    let end = rest
        .char_indices()
        .find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*c == '-' && *i == 0)))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

impl<'a> Args<'a> {
    pub fn op(&self, default: &str) -> String {
        self.0
            .get("op")
            .or_else(|| self.0.get("action"))
            .or_else(|| self.0.get("operation"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase().replace([' ', '-'], "_"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn str(&self, key: &str) -> Option<String> {
        match self.0.get(key) {
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        }
    }

    pub fn raw_str(&self, key: &str) -> Option<String> {
        self.0.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
    }

    pub fn req(&self, key: &str) -> Result<String> {
        self.str(key).ok_or_else(|| KratosError::Denied(format!("`{key}` is required")))
    }

    /// First present string among `keys`.
    pub fn any_str(&self, keys: &[&str]) -> Option<String> {
        keys.iter().find_map(|k| self.str(k))
    }

    /// First present string among `keys`, or an error naming the first key.
    pub fn req_any(&self, keys: &[&str]) -> Result<String> {
        self.any_str(keys).ok_or_else(|| KratosError::Denied(format!("`{}` is required", keys.first().copied().unwrap_or("value"))))
    }

    pub fn u64(&self, key: &str) -> Option<u64> {
        match self.0.get(key) {
            Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64)),
            Some(Value::String(s)) => leading_number(s).filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64),
            _ => None,
        }
    }

    pub fn f64(&self, key: &str) -> Option<f64> {
        match self.0.get(key) {
            Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            Some(Value::String(s)) => leading_number(s).filter(|f| f.is_finite()),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.0.get(key) {
            Some(Value::Bool(b)) => Some(*b),
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "on" | "1" | "y" => Some(true),
                "false" | "no" | "off" | "0" | "n" => Some(false),
                _ => None,
            },
            Some(Value::Number(n)) => Some(n.as_f64().unwrap_or(0.0) != 0.0),
            _ => None,
        }
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        match self.0.get(key) {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|v| match v {
                    Value::String(s) => Some(s.trim().to_string()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .filter(|s| !s.is_empty())
                .collect(),
            Some(Value::String(s)) => s.split([',', '\n']).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
            _ => Vec::new(),
        }
    }

    /// Free text: `query`, `text`, `q` or `input`.
    pub fn query(&self) -> Option<String> {
        ["query", "text", "q", "input", "prompt"].iter().find_map(|k| self.str(k))
    }

    /// A user path argument, expanded (`~`, `%VAR%`, "desktop/...").
    pub fn path(&self, key: &str) -> Option<PathBuf> {
        self.str(key).map(|p| crate::host::expand_user_path(&p))
    }
}

/// Accept args as an object, a JSON-encoded string, or free text.
pub fn normalize_args(args: &Value) -> Value {
    match args {
        Value::Object(_) => args.clone(),
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v @ Value::Object(_)) => v,
            _ if s.trim().is_empty() => json!({}),
            _ => json!({ "query": s }),
        },
        Value::Null => json!({}),
        other => json!({ "query": other.to_string() }),
    }
}

pub(crate) fn outcome(summary: impl Into<String>, data: Value) -> Result<CapabilityOutcome> {
    Ok(CapabilityOutcome::with_data(summary, data))
}

pub(crate) fn unknown_op(id: &str, op: &str, usage: &str) -> KratosError {
    KratosError::Denied(format!("{id} has no operation `{op}`; operations: {usage}"))
}

/// Upper bound on a spoken summary; the full result stays in `data`.
const MAX_SUMMARY_CHARS: usize = 1_200;
/// Capabilities may invoke capabilities (macros, `act` with a capability
/// action); this bounds the nesting so a self-referencing macro cannot
/// recurse until the stack overflows.
const MAX_NESTING: u32 = 4;

// The initializers are already `const`; clippy on the windows-gnu std build still
// reports `missing_const_for_thread_local` for the expansion.
thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    #[allow(clippy::missing_const_for_thread_local)]
    static PROBE: Cell<bool> = const { Cell::new(false) };
}

/// Restores a thread-local `Cell` value when dropped (also on unwind).
struct Restore<T: Copy + 'static> {
    key: &'static std::thread::LocalKey<Cell<T>>,
    value: T,
}

impl<T: Copy + 'static> Drop for Restore<T> {
    fn drop(&mut self) {
        let value = self.value;
        self.key.with(|c| c.set(value));
    }
}

/// Only asking what a call would do: nothing runs.
pub(crate) fn probing() -> bool {
    PROBE.with(Cell::get)
}

/// How many capability calls this thread is inside of.
pub(crate) fn depth() -> u32 {
    DEPTH.with(Cell::get)
}

/// Run `f` in probe mode: capabilities that would file a confirmation return
/// a `needs_confirmation` outcome describing it instead of filing it. Used to
/// pause macros at a destructive step with one macro-level confirmation.
pub(crate) fn probe<T>(f: impl FnOnce() -> T) -> T {
    let previous = PROBE.with(|p| p.replace(true));
    let _restore = Restore { key: &PROBE, value: previous };
    f()
}

/// Capabilities that read, move or write files their arguments (or a stored
/// routine) name. They run with the user's normal rights: full access is for
/// clicking into administrator windows, not for files the user may not change.
const FILE_WORK: [&str; 10] = [
    "file_controller",
    "file_processor",
    "code_helper",
    "dev_agent",
    "git_sentinel",
    "workspace_recall",
    "workspace_matrix",
    "meeting_scribe",
    "purge_protocol",
    "self_evolution",
];

/// Run `f` the way [`FILE_WORK`] runs.
pub(crate) fn file_work<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    kratos_connectors::rights::as_normal(f)
        .map_err(|e| KratosError::Denied(format!("file work needs normal rights and Windows did not give them: {e}")))?
}

/// True when an outcome is a probe-mode "would need confirmation" marker.
pub(crate) fn is_probe_pending(out: &CapabilityOutcome) -> bool {
    out.needs_confirmation && out.data.get("probe").and_then(Value::as_bool) == Some(true)
}

/// The call a probed step wants confirmed, exactly as its own card would run
/// it. A macro or skill pins here where it goes on, so confirming the step
/// means running this call, never the step's first arguments again.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Ask {
    pub id: String,
    pub args: Value,
    pub summary: String,
    pub reason: String,
}

impl Ask {
    /// What the pending outcome of `id` with `args` asks for.
    pub(crate) fn of(out: &CapabilityOutcome, id: &str, args: &Value) -> Self {
        let text = |key: &str| out.data.get(key).and_then(Value::as_str);
        Self {
            id: text("id").unwrap_or(id).to_string(),
            args: out.data.get("args").unwrap_or(args).clone(),
            summary: text("summary").unwrap_or(&out.summary).to_string(),
            reason: text("reason").unwrap_or("").to_string(),
        }
    }

    /// The probe-mode marker again, without asking the capability.
    pub(crate) fn outcome(&self) -> CapabilityOutcome {
        CapabilityOutcome {
            ok: false,
            summary: format!("Needs your confirmation: {}", self.summary),
            data: json!({ "probe": true, "id": self.id, "args": self.args, "summary": self.summary, "reason": self.reason }),
            needs_confirmation: true,
        }
    }

    /// Run it after the owner's hold. A further held step inside it comes back
    /// as the next question instead of filing a card of its own.
    pub(crate) fn run(&self, e: &CapabilityEngine) -> CapabilityOutcome {
        probe(|| e.invoke_confirmed(&self.id, &self.args))
    }
}

impl CapabilityEngine {
    pub fn new(ctx: EngineContext) -> Self {
        let data_dir = kratos_core::config::user_data_dir();
        let plugin_dir = ctx.config.resolved_plugin_dir(&ctx.config_path);
        let prometheus = Prometheus::new(plugin_dir, ctx.config.prometheus.fuel, ctx.config.prometheus.max_memory_mb);
        if ctx.config.prometheus.enabled {
            if let Err(e) = prometheus.seed_examples() {
                tracing::warn!("could not seed Prometheus examples: {e}");
            }
        }
        let relay = ctx.config.alerts.relay_enabled;
        let confirm_destructive = AtomicBool::new(ctx.config.safety.confirm_destructive);
        let paths = EnginePaths {
            documents: crate::host::documents_dir(),
            temp: knowledge::temp_dirs(),
            projects: knowledge::workspace_roots(&ctx.config, &ctx.config_path),
        };
        let vault =
            Arc::new(connectors::EngineVault { secrets: ctx.secrets.clone(), hooks: ctx.hooks.clone(), bus: Some(ctx.bus.clone()) });
        let connectors = kratos_connectors::Hub::new(vault, &ctx.config.connectors);
        // Custom API connectors are read from disk lazily, on first use.
        connectors.set_custom_dir(custom_api::custom_dir(&data_dir));
        let mode = kratos_memory::MemoryMode::parse(&ctx.config.memory.mode).unwrap_or_default();
        let mind = Arc::new(kratos_memory::MemoryRouter::new(ctx.memory.clone(), mode));
        let proactive = crate::routines::ProactiveHub::new(&ctx.config, ctx.config.resolved_memory_db(&ctx.config_path));
        let plans = crate::plans::PlanHub::new(ctx.config.resolved_memory_db(&ctx.config_path));
        let draw = draw::DrawState::new(&ctx.config.hud);
        let signature = crate::signature::Signature::new(ctx.config.history);
        crate::signature::pointing::attach(&signature.ears, &ctx.bus);
        let sense = crate::sense::Sense::new(ctx.config.sense.clone());
        Self {
            mind,
            plans,
            ctx,
            connectors,
            proactive,
            sense,
            telemetry: Mutex::new(Telemetry::new()),
            timers: Mutex::new(Vec::new()),
            next_timer: AtomicU64::new(1),
            prometheus,
            vision: RwLock::new(None),
            speaker: RwLock::new(None),
            app_index: Mutex::new(None),
            chronos: Mutex::new(ChronosState::default()),
            sentry: Mutex::new(None),
            relay_enabled: AtomicBool::new(relay),
            meeting: Mutex::new(None),
            data_dir,
            paths,
            guard: crate::guard::ActionGuard::new(),
            power_due: Mutex::new(None),
            uia: uia::UiaState::default(),
            effects: crate::effect::EffectState::default(),
            settings_port: RwLock::new(None),
            phone_port: RwLock::new(None),
            phone_screens: phone_screen::Screens::default(),
            phone_words: phone_words::Used::default(),
            confirm_destructive,
            draw,
            signature,
        }
    }

    /// Install a vision-capable brain for screen and camera descriptions.
    pub fn set_vision(&self, brain: Option<Arc<dyn Brain>>) {
        if let Ok(mut v) = self.vision.write() {
            *v = brain;
        }
    }

    /// The model just saw the screen: an input that seemed to do nothing may be
    /// tried again on purpose.
    pub fn saw_screen(&self) {
        self.effects.observed();
    }

    /// Install the voice engine's speaker (DSP-treated speech).
    pub fn set_speaker(&self, speaker: Option<Speaker>) {
        if let Ok(mut s) = self.speaker.write() {
            *s = speaker;
        }
    }

    pub fn config(&self) -> &KratosConfig {
        &self.ctx.config
    }

    pub fn address(&self) -> String {
        self.ctx.config.address()
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn subdir(&self, name: &str) -> Result<PathBuf> {
        let dir = self.data_dir.join(name);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub(crate) fn secret(&self, env_name: &str) -> Option<String> {
        if env_name.trim().is_empty() {
            return None;
        }
        if let Some(v) = self.ctx.secrets.get(env_name) {
            return Some(v.to_string());
        }
        // Fall back to the DPAPI store (`kratos secret set NAME`).
        self.ctx
            .hooks
            .system_control("secret_load", &json!({ "name": env_name }))
            .ok()
            .and_then(|v| v.get("value").and_then(Value::as_str).map(str::to_string))
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn say(&self, text: &str) -> Result<String> {
        let speaker = self.speaker.read().ok().and_then(|s| s.clone());
        match speaker {
            Some(speak) => speak(text),
            None => self.ctx.hooks.speak(text),
        }
    }

    /// File a local confirmation for a reversible / low-stakes operation
    /// unless this call already carries one. Honours
    /// `[safety].confirm_destructive`.
    pub(crate) fn confirm(&self, confirmed: bool, id: &str, args: &Value, summary: String, reason: String) -> Option<CapabilityOutcome> {
        // "stop asking before reversible actions" is for the person at this PC, never for a phone
        let relaxed = !self.confirm_destructive() && kratos_core::autopilot::current() != kratos_core::autopilot::Origin::Phone;
        if confirmed || relaxed || self.autopilot_approves(id, args, &summary, &reason) {
            return None;
        }
        Some(self.file_confirmation(id, args, summary, reason))
    }

    /// File a local confirmation for an irreversible / high-stakes operation.
    /// These always need the local confirmation, whatever the config says.
    pub(crate) fn confirm_always(
        &self,
        confirmed: bool,
        id: &str,
        args: &Value,
        summary: String,
        reason: String,
    ) -> Option<CapabilityOutcome> {
        if confirmed || self.autopilot_approves(id, args, &summary, &reason) {
            return None;
        }
        Some(self.file_confirmation(id, args, summary, reason))
    }

    /// File the hold the safety gate asked for. What the gate found travels
    /// with the call, so Autopilot decides on that and not on the card's words.
    pub(crate) fn confirm_hold(
        &self,
        confirmed: bool,
        id: &str,
        args: &Value,
        summary: String,
        hold: kratos_core::gate::Hold,
    ) -> Option<CapabilityOutcome> {
        let mut args = args.clone();
        if let Value::Object(map) = &mut args {
            map.insert("risk".into(), json!(hold.risk));
        }
        if hold.always() {
            self.confirm_always(confirmed, id, &args, summary, hold.reason)
        } else {
            self.confirm(confirmed, id, &args, summary, hold.reason)
        }
    }

    /// Autopilot's verdict ([`kratos_core::autopilot::decide`]) for one
    /// confirmation. A skipped hold is still shown in the feed; a hold that
    /// Autopilot keeps says why on the card.
    fn autopilot_approves(&self, id: &str, args: &Value, summary: &str, reason: &str) -> bool {
        use kratos_core::autopilot::{self, Decision};
        // a page or mail this task just read may be what is asking
        let enabled = self.ctx.gate.autopilot() && !self.ctx.gate.read_untrusted();
        // A probe only asks whether a step would need the hold, and a macro's
        // own pause card is judged step by step ([`Self::autopilot_approves_step`]).
        if !enabled || PROBE.with(Cell::get) || id == "macro_protocol" {
            return false;
        }
        match autopilot::decide(enabled, autopilot::current(), id, args, summary, reason) {
            Decision::Skip => {
                let shown = kratos_core::safety::display_for_confirmation(summary, 200);
                self.ctx.bus.feed(FeedKind::Safety, "Autopilot", format!("Went ahead without the hold: {shown}"), Some(true), None);
                tracing::info!(id, "autopilot skipped the hold");
                true
            }
            Decision::Ask(Some(kind)) => {
                self.ctx.bus.feed(FeedKind::Safety, "Autopilot still asks", kind.reason(), None, None);
                false
            }
            Decision::Ask(None) => false,
        }
    }

    /// A macro or skill step that probed as needing the hold: Autopilot's
    /// verdict on that step itself (its own id, arguments and card text).
    pub(crate) fn autopilot_approves_step(&self, probed: &CapabilityOutcome) -> bool {
        if !is_probe_pending(probed) || !self.ctx.gate.autopilot() {
            return false;
        }
        let d = &probed.data;
        let id = d.get("id").and_then(Value::as_str).unwrap_or("");
        let text = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        self.autopilot_approves(id, d.get("args").unwrap_or(&Value::Null), &text("summary"), &text("reason"))
    }

    pub(crate) fn file_confirmation(&self, id: &str, args: &Value, summary: String, reason: String) -> CapabilityOutcome {
        // Head *and* tail survive (a padded payload cannot hide past a cut),
        // and bidi / zero-width tricks are stripped before the card renders.
        let summary = kratos_core::safety::display_for_confirmation(&summary, 600);
        let reason = if kratos_core::autopilot::current() == kratos_core::autopilot::Origin::Phone {
            format!("Asked from your phone. {reason}")
        } else {
            reason
        };
        if PROBE.with(Cell::get) {
            return CapabilityOutcome {
                ok: false,
                summary: format!("Needs your confirmation: {summary}"),
                data: json!({ "probe": true, "id": id, "args": args, "summary": summary, "reason": reason }),
                needs_confirmation: true,
            };
        }
        let action = Action::Capability { id: id.to_string(), args: args.clone(), summary };
        let replaced = self.ctx.gate.pending_view();
        let Some(view) = self.ctx.gate.request_confirmation(action, reason) else {
            return CapabilityOutcome::error(kratos_core::firsthour::STOPPED);
        };
        if let Some(old) = replaced {
            self.ctx.bus.feed(FeedKind::Safety, "Card replaced", format!("Nothing ran for: {}", old.summary), None, None);
        }
        self.ctx.bus.confirm(Some(view.clone()));
        self.ctx.bus.feed(FeedKind::Safety, "Confirmation required", format!("{} — {}", view.summary, view.reason), None, None);
        CapabilityOutcome::pending(view)
    }

    /// Invoke a capability. Destructive operations return a pending confirmation.
    pub fn invoke(&self, id: &str, args: &Value) -> CapabilityOutcome {
        self.sense.around(self, id, args, false, || self.invoke_inner(id, args, false))
    }

    /// Invoke after the local, hardware-gated confirmation.
    pub fn invoke_confirmed(&self, id: &str, args: &Value) -> CapabilityOutcome {
        self.sense.around(self, id, args, true, || self.invoke_inner(id, args, true))
    }

    /// Turns true when the owner says stop (soft or hard) after this call.
    pub fn stop_signal(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let (gate, stops) = (self.ctx.gate.clone(), self.guard.stop_counter());
        let begun = stops.load(std::sync::atomic::Ordering::SeqCst);
        move || stops.load(std::sync::atomic::Ordering::SeqCst) != begun || gate.mode() == kratos_core::SafetyMode::Stopped
    }

    fn invoke_inner(&self, id: &str, args: &Value, confirmed: bool) -> CapabilityOutcome {
        let args = normalize_args(args);
        // Calling off a shutdown is never an action to hold back: it works under a hard stop too.
        if self.ctx.gate.mode() == kratos_core::SafetyMode::Stopped && !desktop::cancels_power(id, &args) {
            return CapabilityOutcome::error(kratos_core::firsthour::STOPPED);
        }
        // every call a phone's task makes, however it was phrased or whichever tool made it
        if kratos_core::autopilot::current() == kratos_core::autopilot::Origin::Phone {
            let port = self.phone_port.read().ok().and_then(|p| p.clone());
            let (screen, clipboard) = port.map_or((false, false), |p| (p.may_see_screen(), p.may_use_clipboard()));
            if let Some(why) = phone_gate::refusal(id, &args, screen, clipboard) {
                self.ctx.bus.feed(FeedKind::Safety, "Refused for a phone", why, Some(false), None);
                return CapabilityOutcome::error(why);
            }
        }
        if id.trim() == kratos_core::autopilot::SETTINGS_TOOL {
            let mark = crate::signature::before(self, id.trim(), &args);
            let out = self.kratos_settings(&args, confirmed);
            crate::signature::after(self, mark, &args, &out);
            return out;
        }
        let Some(cap) = crate::registry::find(id.trim()) else {
            return CapabilityOutcome::error(format!("Unknown capability `{id}`. Known ids: {}", crate::registry::ids().join(", ")));
        };
        if !confirmed {
            if let crate::guard::Verdict::BlockedLaunch(why) = self.guard.check_launch(cap.id, &args, std::time::Instant::now()) {
                self.ctx.bus.toast(ToastLevel::Warning, "Blocked repeat launch");
                self.ctx.bus.feed(FeedKind::Safety, "Blocked repeat launch", why.clone(), Some(false), None);
                tracing::warn!("{why}");
                return CapabilityOutcome {
                    ok: false,
                    summary: why,
                    data: json!({ "error": "blocked_repeat" }),
                    needs_confirmation: false,
                };
            }
        }
        let depth = DEPTH.with(Cell::get);
        if depth >= MAX_NESTING {
            return CapabilityOutcome::error(format!("{} refused: capability calls may nest at most {MAX_NESTING} levels deep.", cap.name));
        }
        DEPTH.with(|d| d.set(depth + 1));
        let _restore = Restore { key: &DEPTH, value: depth };
        // Launch check: watch for the window before the launch so a fast one is not missed.
        let launching = crate::verify::is_launch(cap.id, &args);
        if let Some(app) = &launching {
            // visible right away by the orb: what KRATOS is opening
            self.ctx.bus.caption(kratos_core::Speaker::System, crate::verify::opening_line(app), true);
        }
        let watch = launching.and_then(|app| {
            self.ctx.hooks.watch_window(crate::verify::WindowExpect::for_app(&app), crate::verify::LAUNCH_DEADLINE).map(|w| (app, w))
        });
        let mark = crate::signature::before(self, cap.id, &args);
        kratos_core::latency::mark(kratos_core::latency::Stage::ActionStart);
        let started = std::time::Instant::now();
        // "Stop" also ends a command, build or copy that is already running
        let _stop = (!desktop::cancels_power(id, &args)).then(|| crate::host::stop_scope(self.stop_signal()));
        let mut out = match self.dispatch(cap.id, &args, confirmed) {
            Ok(outcome) => outcome,
            Err(KratosError::NotConfigured(msg)) => CapabilityOutcome {
                ok: false,
                summary: format!("{} needs setup: {msg}", cap.name),
                data: json!({ "setup": cap.setup, "error": "not_configured" }),
                needs_confirmation: false,
            },
            Err(KratosError::Denied(msg)) => CapabilityOutcome {
                ok: false,
                summary: format!("{}: {}", cap.name, sentence(&msg)),
                data: json!({ "error": "denied" }),
                needs_confirmation: false,
            },
            Err(KratosError::Backend(msg)) => CapabilityOutcome {
                ok: false,
                summary: format!("{} hit a backend fault: {}", cap.name, sentence(&msg)),
                data: json!({ "error": "backend" }),
                needs_confirmation: false,
            },
            Err(KratosError::Io(err)) => CapabilityOutcome {
                ok: false,
                summary: format!("{} failed on the file system: {}", cap.name, sentence(&err.to_string())),
                data: json!({ "error": "io" }),
                needs_confirmation: false,
            },
            Err(err) => CapabilityOutcome {
                ok: false,
                summary: format!("{} failed: {}", cap.name, sentence(&err.to_string())),
                data: json!({ "error": "other" }),
                needs_confirmation: false,
            },
        };
        // a call that failed may still quote the page; one that waits for its card read nothing
        let quotes = !out.ok && matches!(cap.id, "web_autopilot" | "browser_control");
        if !out.needs_confirmation && (quotes || input_gate::reads_outside(cap.id, &args)) {
            self.ctx.gate.note_untrusted();
        }
        if captcha_check(cap.id, &args) && kratos_core::autopilot::captcha_in(&observed_text(&out)) {
            self.pause_for_captcha(&mut out);
        }
        if out.summary.chars().count() > MAX_SUMMARY_CHARS {
            out.summary = crate::host::truncate(&out.summary, MAX_SUMMARY_CHARS);
        }
        if !confirmed && (!out.ok || out.needs_confirmation) {
            self.guard.release_launch(cap.id, &args);
        }
        if cap.id == "open_app" && out.ok {
            // Launch latency: the shell call returns as soon as the process
            // exists; nothing waits for the window.
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            tracing::info!("open_app launched in {ms:.1} ms: {}", out.summary);
            if let Value::Object(map) = &mut out.data {
                map.insert("launch_ms".into(), json!((ms * 10.0).round() / 10.0));
            }
            if let (Some((app, watch)), false) = (watch, out.needs_confirmation) {
                let verdict = crate::verify::apply(&mut out, &app, watch.wait());
                tracing::info!("open_app verify: {verdict:?}");
                if let crate::verify::Verdict::Failed { .. } = verdict {
                    // loud, not silent: the orb, a toast and the feed all say it
                    self.ctx.bus.caption(kratos_core::Speaker::System, out.summary.clone(), false);
                    self.ctx.bus.toast(ToastLevel::Warning, out.summary.clone());
                    self.ctx.bus.feed(FeedKind::Error, "Launch not verified", out.summary.clone(), Some(false), None);
                }
            }
        }
        crate::signature::after(self, mark, &args, &out);
        out
    }

    /// Where "open {name}" would go: the spoken alias target or the best
    /// Start Menu match (no launch; used to pre-warm speculative commands).
    pub fn resolve_app_target(&self, name: &str) -> Option<String> {
        if let Some(target) = crate::apps::alias_for(name) {
            return Some(target.to_string());
        }
        let index = desktop::app_index(self);
        crate::apps::best_match(name, &index).map(|e| e.path.clone())
    }

    /// Build the Start-menu app index on a background thread so the first
    /// "open …" never pays for the folder walk.
    pub fn prewarm_app_index(self: &Arc<Self>) {
        let engine = Arc::downgrade(self);
        let spawned = std::thread::Builder::new().name("kratos-app-index".into()).spawn(move || {
            if let Some(engine) = engine.upgrade() {
                let started = std::time::Instant::now();
                let count = desktop::app_index(&engine).len();
                tracing::info!("app index ready: {count} apps in {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
                // parse the app pack and the skills folder off the hot path
                let started = std::time::Instant::now();
                let summary = crate::apppack::summary();
                let skills = crate::apppack::skills::all().len();
                tracing::info!("{summary}; {skills} skills loaded in {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("could not start the app index thread: {e}");
        }
    }

    fn dispatch(&self, id: &str, args: &Value, confirmed: bool) -> Result<CapabilityOutcome> {
        if FILE_WORK.contains(&id) {
            return file_work(|| self.dispatch_as_is(id, args, confirmed));
        }
        self.dispatch_as_is(id, args, confirmed)
    }

    fn dispatch_as_is(&self, id: &str, args: &Value, confirmed: bool) -> Result<CapabilityOutcome> {
        let a = Args(args);
        match id {
            "self_evolution" => autonomy::self_evolution(self, &a, confirmed),
            "chronos_predictive" => autonomy::chronos(self, &a),
            "gesture_control" => security::gesture(self, &a),
            "cerebro_memory" => knowledge::cerebro(self, &a, confirmed),
            "iot_overlord" => web::iot(self, &a),
            "voice_matrix" => autonomy::voice_matrix(self, &a),
            "screen_processor" => desktop::screen(self, &a),
            "macro_protocol" | "desktop_control" | "workspace_matrix" if crate::signature::is_op(id, &a) => {
                crate::signature::run(self, id, &a, confirmed)
            }
            "desktop_control" => desktop::desktop_control(self, &a, confirmed),
            "clipboard_control" => desktop::clipboard(self, &a),
            "file_controller" => knowledge::file_controller(self, &a, confirmed),
            "file_processor" => knowledge::file_processor(self, &a, confirmed),
            "open_app" => desktop::open_app(self, &a, confirmed),
            "process_manager" => desktop::process_manager(self, &a, confirmed),
            "system_monitor" => desktop::system_monitor(self, &a),
            "system_command" => desktop::system_command(self, &a, confirmed),
            "power_controls" => desktop::power(self, &a, confirmed),
            "audio_matrix" => desktop::audio(self, &a),
            "media_controller" => desktop::media(self, &a),
            "weather_report" => web::weather(self, &a),
            "web_search" => web::search(self, &a),
            "web_autopilot" => web::autopilot(self, &a, confirmed),
            "browser_control" => web::browser(self, &a, confirmed),
            "youtube_video" => web::youtube(self, &a),
            "video_player" => web::video_player(self, &a),
            "meeting_scribe" => knowledge::meeting(self, &a),
            "code_helper" => knowledge::code_helper(self, &a),
            "dev_agent" => knowledge::dev_agent(self, &a, confirmed),
            "git_sentinel" => knowledge::git_cap(self, &a),
            "workspace_recall" => knowledge::workspace_recall(self, &a),
            "workspace_matrix" => knowledge::workspace_matrix(self, &a),
            "war_room" => desktop::war_room(self, &a),
            "macro_protocol" if crate::routines::hub::is_routine_op(&a) => crate::routines::hub::macro_routines(self, &a, confirmed),
            "macro_protocol" if crate::plans::hub::is_plan_op(&a) => crate::plans::hub::macro_plans(self, &a, confirmed),
            "macro_protocol" => knowledge::macros(self, &a, confirmed),
            "quick_timer" => desktop::timer(self, &a),
            "reminder" => knowledge::reminder(self, &a),
            "proactive" if crate::routines::hub::is_alert_op(&a) => crate::routines::hub::proactive_op(self, &a),
            "proactive" => autonomy::proactive(self, &a),
            "network_auditor" => security::network_auditor(self, &a),
            "network_scanner" => security::network_scanner(self, &a),
            "airspace_sentinel" => security::airspace(self, &a),
            "sentry_protocol" => security::sentry(self, &a, confirmed),
            "biometric_sentinel" => security::biometric(self, &a),
            "background_monitor" => security::background(self, &a),
            "send_message" => web::send_message(self, &a, confirmed),
            "omni_telepathy" => web::relay(self, &a),
            "cloud_watchtower" => web::watchtower(self, &a),
            "flight_finder" => web::flights(self, &a),
            "drone_swarm" => autonomy::swarm(self, &a),
            "android_bridge" => web::android(self, &a),
            "game_updater" => web::games(self, &a),
            "purge_protocol" => knowledge::purge(self, &a, confirmed),
            "system_utility" => desktop::system_utility(self, &a),
            "phone_link" => phone::phone_link(self, &a, confirmed),
            "computer_settings" if crate::sysctl::is_control_op(&a) => crate::sysctl::run(self, &a),
            "computer_settings" => desktop::settings(self, &a),
            "connectors" => connectors::connectors(self, &a, confirmed),
            other => Err(KratosError::Denied(format!("capability `{other}` has no handler"))),
        }
    }

    /// Run a confirmed `Action::Capability` from the safety gate ticket.
    pub fn execute_ticket_action(&self, action: &Action) -> Option<CapabilityOutcome> {
        match action {
            Action::Capability { id, args, .. } => Some(self.invoke_confirmed(id, args)),
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Watchers driven by the runtime (timers, reminders, Chronos)
    // -----------------------------------------------------------------------

    /// Fire finished timers. Returns the announcements made.
    pub fn tick_timers(&self) -> Vec<String> {
        let done: Vec<Timer> = match self.timers.lock() {
            Ok(mut timers) => {
                let now = Instant::now();
                let (finished, active): (Vec<Timer>, Vec<Timer>) = timers.drain(..).partition(|t| t.due <= now);
                *timers = active;
                finished
            }
            Err(_) => Vec::new(),
        };
        let address = self.address();
        let mut said = Vec::new();
        for t in done {
            let text = if t.label.is_empty() {
                format!("{address}, your {} timer is complete.", crate::timeparse::format_duration(Duration::from_secs(t.seconds)))
            } else {
                format!("{address}, your {} timer is complete.", t.label)
            };
            let text = kratos_core::firsthour::tidy_address(&text, &address);
            self.ctx.bus.toast(ToastLevel::Success, text.clone());
            self.ctx.bus.feed(FeedKind::Proactive, "Timer complete", text.clone(), Some(true), None);
            self.ctx.bus.emit(kratos_core::KratosEvent::Attention { text: text.clone() });
            let _ = self.say(&text);
            said.push(text);
        }
        said
    }

    /// Announce reminders whose time has come.
    pub fn tick_reminders(&self) -> Vec<String> {
        let now = kratos_core::unix_secs();
        let due = self.ctx.memory.reminders_take_due(now).unwrap_or_default();
        let address = self.address();
        let mut said = Vec::new();
        for r in due {
            let mut text = format!("Reminder, {address}: {}.", r.text.trim_end_matches('.'));
            if now - r.due_at > crate::timeparse::LATE_SECS {
                text.push_str(&format!(" It {}.", crate::timeparse::describe_due(r.due_at, now)));
            }
            let text = kratos_core::firsthour::tidy_address(&text, &address);
            self.ctx.bus.toast(ToastLevel::Warning, text.clone());
            self.ctx.bus.feed(FeedKind::Proactive, "Reminder", text.clone(), None, None);
            self.ctx.bus.emit(kratos_core::KratosEvent::Attention { text: text.clone() });
            let _ = self.say(&text);
            said.push(text);
        }
        said
    }

    /// One Chronos observation: foreground context, focus streak, overdrive.
    pub fn tick_chronos(&self) -> Option<ActiveContext> {
        autonomy::chronos_tick(self)
    }

    /// Undo an overdrive power plan left on by a quit or a crash.
    pub fn restore_power_plan(&self) {
        autonomy::restore_power_plan(self)
    }

    /// Background watchdog sweep; emits proactive notes for outliers.
    pub fn tick_watchdog(&self) -> Option<String> {
        security::watchdog_tick(self)
    }

    /// Current telemetry snapshot (shared sampler).
    pub fn snapshot(&self) -> kratos_core::SystemSnapshot {
        self.telemetry.lock().map(|mut t| t.snapshot()).unwrap_or_default()
    }

    /// Compose the boot / wake briefing text.
    pub fn briefing(&self, include_weather: bool) -> String {
        autonomy::compose_briefing(self, include_weather)
    }

    pub fn relay_enabled(&self) -> bool {
        self.relay_enabled.load(Ordering::SeqCst)
    }

    /// One Telegram relay poll: returns `(chat_id, user, text)` for messages
    /// from allow-listed users and advances the stored offset.
    pub fn relay_poll(&self) -> Result<Vec<(String, String, String)>> {
        web::relay_poll(self)
    }

    pub fn relay_reply(&self, chat_id: &str, text: &str) -> Result<()> {
        web::relay_reply(self, chat_id, text)
    }

    pub fn timers(&self) -> Vec<Timer> {
        self.timers.lock().map(|t| t.clone()).unwrap_or_default()
    }

    pub fn plugin_dir(&self) -> PathBuf {
        self.prometheus.dir().to_path_buf()
    }
}

/// Calls whose result shows what is on screen or on a page (OCR, UI
/// Automation, page text): where a CAPTCHA would show up.
fn captcha_check(id: &str, args: &Value) -> bool {
    let op = Args(args).op("");
    match id {
        "screen_processor" | "web_autopilot" => true,
        "desktop_control" => {
            matches!(op.as_str(), "ui_snapshot" | "ui_act" | "ui_click" | "read" | "ocr" | "screen" | "do_it" | "ui_target")
        }
        _ => false,
    }
}

/// The text an outcome carries, bounded (a page can be large).
fn observed_text(out: &CapabilityOutcome) -> String {
    let mut text = out.summary.clone();
    text.push(' ');
    let data = out.data.to_string();
    let mut end = data.len().min(64 * 1024);
    while !data.is_char_boundary(end) {
        end -= 1;
    }
    text.push_str(&data[..end]);
    text
}

impl CapabilityEngine {
    /// A CAPTCHA is on screen: beep, say so and hand over. KRATOS never
    /// solves or works around one; the turn ends here (see
    /// [`is_captcha_pause`]) and the user continues when it is done.
    fn pause_for_captcha(&self, out: &mut CapabilityOutcome) {
        let bus = &self.ctx.bus;
        if let Err(e) = self.ctx.hooks.system_control("beep", &json!({ "kind": "attention" })) {
            tracing::debug!("no beep: {e}");
        }
        bus.toast(ToastLevel::Warning, "CAPTCHA on screen — over to you.");
        bus.feed(FeedKind::Safety, "CAPTCHA", "Paused: I don't solve CAPTCHAs. Complete it, then tell me to continue.", None, None);
        bus.emit(kratos_core::KratosEvent::Attention { text: "CAPTCHA on screen — over to you.".into() });
        let observed = std::mem::take(&mut out.data);
        out.data = json!({ "captcha": true, "paused": true, "observed": observed });
        out.summary = kratos_core::autopilot::CAPTCHA_PAUSE.to_string();
    }
}

/// True for an outcome that stopped at a CAPTCHA: the turn ends and the user takes over.
pub fn is_captcha_pause(out: &CapabilityOutcome) -> bool {
    out.data.get("captcha").and_then(Value::as_bool) == Some(true) && out.data.get("paused").and_then(Value::as_bool) == Some(true)
}

/// Make an error message read as a sentence: capitalised, one final period.
fn sentence(msg: &str) -> String {
    let trimmed = msg.trim().trim_end_matches(['.', ';', ':']);
    let mut s = desktop::capitalize(trimmed);
    if !s.ends_with(['!', '?']) {
        s.push('.');
    }
    s
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    use super::test_support::{engine, mock_engine};
    use super::*;

    #[test]
    fn args_accept_strings_numbers_and_json_text() {
        let v = json!({"op": "Kill Process", "pid": "42", "flag": "yes", "list": "a, b", "pct": "40 percent", "neg": "-3.5", "arr": ["x", 7, true]});
        let a = Args(&v);
        assert_eq!(a.op("x"), "kill_process");
        assert_eq!(a.u64("pid"), Some(42));
        assert_eq!(a.u64("pct"), Some(40));
        assert_eq!(a.f64("neg"), Some(-3.5));
        assert_eq!(a.u64("neg"), None);
        assert_eq!(a.bool("flag"), Some(true));
        assert_eq!(a.list("list"), vec!["a", "b"]);
        assert_eq!(a.list("arr"), vec!["x", "7", "true"]);
        assert_eq!(normalize_args(&json!("{\"op\":\"list\"}"))["op"], "list");
        assert_eq!(normalize_args(&json!("open the pod bay doors"))["query"], "open the pod bay doors");
        assert_eq!(normalize_args(&Value::Null), json!({}));
        assert_eq!(leading_number("volume 35%"), Some(35.0));
        assert_eq!(leading_number("none"), None);
    }

    #[test]
    fn unknown_capabilities_and_ops_fail_cleanly() {
        let (_d, e) = engine();
        assert!(!e.invoke("teleport", &json!({})).ok);
        let out = e.invoke("system_monitor", &json!({"op": "dance"}));
        assert!(!out.ok);
        assert!(out.summary.contains("operations"), "{}", out.summary);
        assert_eq!(out.data["error"], "denied");
    }

    #[test]
    fn every_registered_capability_has_a_handler() {
        let (_d, e, _m) = mock_engine();
        for cap in crate::registry::CAPABILITIES {
            let out = e.invoke(cap.id, &json!({"op": "__probe__"}));
            assert!(!out.summary.contains("has no handler"), "{} is not wired: {}", cap.id, out.summary);
        }
    }

    #[test]
    fn file_work_names_real_capabilities() {
        for id in FILE_WORK {
            assert!(crate::registry::CAPABILITIES.iter().any(|c| c.id == id), "{id}");
        }
    }

    #[test]
    fn hard_stop_blocks_every_capability() {
        let (_d, e) = engine();
        e.ctx.gate.hard_stop();
        let out = e.invoke("system_monitor", &json!({}));
        assert!(!out.ok);
        assert!(out.summary.contains("Hard stop"));
    }

    #[test]
    fn timers_fire_and_announce() {
        let (_d, e, m) = mock_engine();
        let out = e.invoke("quick_timer", &json!({"op": "start", "seconds": 0, "label": "tea"}));
        assert!(out.ok, "{}", out.summary);
        std::thread::sleep(Duration::from_millis(10));
        let said = e.tick_timers();
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("tea"));
        assert!(e.timers().is_empty());
        assert!(m.called("speak"), "the timer announcement is spoken");
    }

    #[test]
    fn nesting_is_bounded_so_self_referencing_macros_cannot_overflow_the_stack() {
        let (_d, e, _m) = mock_engine();
        let step = json!({"id": "desktop_control", "args": {"op": "act", "action": {"type": "capability", "id": "macro_protocol", "args": {"op": "run", "name": "ouroboros"}}}});
        assert!(e.invoke("macro_protocol", &json!({"op": "record", "name": "ouroboros", "steps": [step]})).ok);
        let out = e.invoke("macro_protocol", &json!({"op": "run", "name": "ouroboros"}));
        assert!(!out.ok);
        // desktop_control refuses to host a nested macro outright.
        assert!(out.summary.contains("cannot run inside desktop_control"), "{}", out.summary);

        // A macro that calls itself directly is stopped by the depth bound.
        let direct = json!({"id": "macro_protocol", "args": {"op": "run", "name": "snake"}});
        if e.invoke("macro_protocol", &json!({"op": "record", "name": "snake", "steps": [direct]})).ok {
            let out = e.invoke("macro_protocol", &json!({"op": "run", "name": "snake"}));
            assert!(!out.ok);
            assert!(out.summary.contains("nest") || out.data.to_string().contains("nest"), "{}", out.summary);
        }
    }

    #[test]
    fn summaries_are_bounded_and_errors_read_as_sentences() {
        let (_d, e, _m) = mock_engine();
        let long = "word ".repeat(2000);
        let out = e.invoke("clipboard_control", &json!({"op": "write", "text": long}));
        assert!(out.ok);
        assert!(out.summary.chars().count() <= MAX_SUMMARY_CHARS + 20);
        let err = e.invoke("desktop_control", &json!({"op": "focus"}));
        assert_eq!(err.summary, "Desktop control: `title` is required.");
    }

    #[test]
    fn confirm_destructive_false_relaxes_only_reversible_operations() {
        let (_d, e, _m) = super::test_support::mock_engine_with(|cfg| cfg.safety.confirm_destructive = false);
        // Reversible: forgetting a memory runs straight away.
        let id = e.ctx.memory.remember("temporary note", "note", "test", 0.5).unwrap();
        let forget = e.invoke("cerebro_memory", &json!({"op": "forget", "id": id}));
        assert!(forget.ok, "{}", forget.summary);
        // High-stakes: shell commands still need the local confirmation.
        let shell = e.invoke("system_command", &json!({"command": "echo hi"}));
        assert!(shell.needs_confirmation);
    }

    #[test]
    fn autopilot_skips_nothing_right_after_reading_somebody_elses_text() {
        use kratos_core::autopilot::{enter, Origin};
        let (_d, e, _m) = super::test_support::mock_engine();
        e.ctx.gate.set_autopilot(true);
        let _voice = enter(Origin::Voice);
        let forget = || {
            let id = e.ctx.memory.remember("temporary note", "note", "test", 0.5).unwrap();
            e.invoke("cerebro_memory", &json!({"op": "forget", "id": id}))
        };
        assert!(!forget().needs_confirmation);
        e.ctx.gate.note_untrusted();
        assert!(forget().needs_confirmation, "the page may be what is asking");
        for (id, args, outside) in [
            ("web_search", json!({"query": "x"}), true),
            ("web_search", json!({"op": "open", "query": "x"}), false),
            ("web_autopilot", json!({"op": "read"}), true),
            ("connectors", json!({"op": "call", "tool": "x"}), true),
            ("connectors", json!({"op": "list"}), false),
            ("system_monitor", json!({}), false),
        ] {
            assert_eq!(super::input_gate::reads_outside(id, &args), outside, "{id} {args}");
        }
    }

    #[test]
    fn a_card_after_a_hard_stop_is_an_error_not_a_question() {
        let (_d, e, _m) = super::test_support::mock_engine();
        e.ctx.gate.hard_stop();
        let out = e.file_confirmation("open_app", &json!({}), "Late".into(), "test".into());
        assert!(!out.ok && !out.needs_confirmation && out.summary.contains("Hard stop"), "{}", out.summary);
        assert_eq!(e.ctx.gate.mode(), kratos_core::SafetyMode::Stopped);
    }

    #[test]
    fn autopilot_skips_holds_only_for_local_tasks_and_never_for_the_still_asks_list() {
        use kratos_core::autopilot::{enter, Origin};
        let (_d, e, _m) = super::test_support::mock_engine();
        let note = || e.ctx.memory.remember("temporary note", "note", "test", 0.5).unwrap();
        // off: the local hold as always
        let _voice = enter(Origin::Voice);
        assert!(e.invoke("cerebro_memory", &json!({"op": "forget", "id": note()})).needs_confirmation);
        e.ctx.gate.cancel_local(None);
        e.ctx.gate.set_autopilot(true);
        let forget = e.invoke("cerebro_memory", &json!({"op": "forget", "id": note()}));
        assert!(forget.ok && !forget.needs_confirmation, "{}", forget.summary);
        // still asks: money, permanent deletion, security off
        for (summary, args) in [
            ("Click \"Pay now\"", json!({"op": "ui_act", "name": "Pay now"})),
            ("Permanently delete C:/x", json!({"op": "act", "action": {"type": "file_delete", "path": "C:/x", "permanent": true}})),
            ("Run: netsh advfirewall set allprofiles state off", json!({"command": "netsh advfirewall set allprofiles state off"})),
        ] {
            let held = e.confirm_always(false, "desktop_control", &args, summary.into(), "test".into());
            assert!(held.is_some_and(|h| h.needs_confirmation), "{summary}");
            e.ctx.gate.cancel_local(None);
        }
        // not a local directive: the hold stays
        for origin in [Origin::Mcp, Origin::Relay, Origin::Routine, Origin::Unknown] {
            let _o = enter(origin);
            assert!(e.invoke("cerebro_memory", &json!({"op": "forget", "id": note()})).needs_confirmation, "{origin:?}");
            e.ctx.gate.cancel_local(None);
        }
        // a hard stop drops Autopilot
        e.ctx.gate.hard_stop();
        assert!(!e.ctx.gate.autopilot());
    }

    /// A screen that shows a CAPTCHA; records beeps.
    #[derive(Default)]
    struct CaptchaScreen {
        beeps: std::sync::atomic::AtomicUsize,
    }

    impl crate::host::PlatformHooks for CaptchaScreen {
        fn system_control(&self, op: &str, _arg: &Value) -> Result<Value> {
            match op {
                "ocr" => Ok(json!({ "text": "Before you continue: I'm not a robot", "lines": [] })),
                "beep" => {
                    self.beeps.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "summary": "beeped" }))
                }
                _ => Err(KratosError::NotConfigured(format!("no {op}"))),
            }
        }
    }

    #[test]
    fn a_captcha_on_screen_beeps_and_hands_over() {
        let hooks = Arc::new(CaptchaScreen::default());
        let (_d, e) = super::test_support::engine_with(hooks.clone());
        e.ctx.gate.set_autopilot(true);
        let _voice = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Voice);
        let out = e.invoke("screen_processor", &json!({"op": "ocr"}));
        assert!(is_captcha_pause(&out), "{}", out.data);
        assert!(out.summary.contains("don't solve"), "{}", out.summary);
        assert_eq!(hooks.beeps.load(Ordering::SeqCst), 1, "the user hears it");
        assert_eq!(out.data["observed"]["text"], "Before you continue: I'm not a robot");
        // a read that shows no CAPTCHA is left alone
        let (_d2, plain, _m) = super::test_support::mock_engine();
        assert!(!is_captcha_pause(&plain.invoke("screen_processor", &json!({"op": "ocr"}))));
    }
}

//! Routines: scheduled and event-triggered capability chains.
//!
//! "Every morning at 9 open GitHub and read my calendar", "when I plug in my
//! headphones play lofi", "when battery is below 20% tell me", "when I open
//! VS Code turn on do not disturb".
//!
//! - [`Trigger`] says when a routine runs: a [`schedule::Schedule`], sign-in
//!   or unlock, idle and return, an app starting, closing or taking focus,
//!   battery thresholds and the charger, network and Wi-Fi changes, USB and
//!   audio devices arriving, or a watched folder changing.
//! - [`Step`]s are capability calls, spoken lines or directives for the agent.
//! - [`Scheduler`] (pure, unit tested) turns clock ticks and
//!   [`SystemEvent`]s into fires, with per-routine cooldowns, event
//!   de-duplication, a global run budget and a causal loop guard: a routine
//!   never re-triggers itself and a chain of routines stops at
//!   `max_chain_depth`.
//! - [`hub::ProactiveHub`] owns the store, the scheduler and the alert policy
//!   and runs fired routines through the capability engine, so the launch
//!   limiter, the runaway detector, stop words and the local confirmation of
//!   destructive steps all still apply.

pub mod hub;
pub mod nl;
pub mod schedule;

use crate::apps;
use schedule::Schedule;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

pub use hub::ProactiveHub;

/// When a routine runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    Schedule {
        schedule: Schedule,
    },
    /// KRATOS started with the PC (sign-in startup entry).
    Login,
    /// The workstation was unlocked.
    Unlock,
    /// No input for `minutes`.
    Idle {
        minutes: u32,
    },
    /// Input again after being idle.
    Return,
    AppStart {
        app: String,
    },
    AppExit {
        app: String,
    },
    AppFocus {
        app: String,
    },
    /// Battery drops to or below `percent` while on battery.
    BatteryBelow {
        percent: u8,
    },
    /// Battery charges to or above `percent`.
    BatteryAbove {
        percent: u8,
    },
    PowerPlugged,
    PowerUnplugged,
    NetworkUp,
    NetworkDown,
    /// Joined a Wi-Fi network (`ssid` = any when absent).
    WifiJoined {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ssid: Option<String>,
    },
    /// A USB device or drive arrived (`name` filter optional).
    DeviceArrived {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    DeviceRemoved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// An audio endpoint appeared (`output` = playback, e.g. headphones).
    AudioArrived {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        output: bool,
    },
    AudioRemoved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        output: bool,
    },
    /// Something changed inside a watched folder.
    FileChanged {
        path: String,
    },
}

/// What a routine does, in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    /// One capability call (goes through the engine and its guards).
    Capability { id: String, args: Value },
    /// Speak and toast a line; `{percent}`, `{app}`, `{device}`, `{ssid}`, `{path}` are filled from the event.
    Say { text: String },
    /// Free text for the agent (and its language model) to carry out.
    Directive { text: String },
}

/// A stored routine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Routine {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub trigger: Trigger,
    pub steps: Vec<Step>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Seconds between two runs (0 = the configured default).
    #[serde(default)]
    pub cooldown_secs: u64,
    /// The sentence the routine was made from.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub last_run: Option<i64>,
    #[serde(default)]
    pub run_count: i64,
}

fn yes() -> bool {
    true
}

/// Things that happen on the machine, reported by the platform backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SystemEvent {
    Startup,
    Unlock,
    Lock,
    Idle { secs: u64 },
    Returned { idle_secs: u64 },
    AppStarted { exe: String },
    AppExited { exe: String, ran_secs: u64 },
    AppFocused { exe: String },
    Battery { percent: u8, on_ac: bool },
    Network { connected: bool, ssid: Option<String> },
    DeviceArrived { name: String },
    DeviceRemoved { name: String },
    AudioArrived { name: String, output: bool },
    AudioRemoved { name: String, output: bool },
    FileChanged { path: String },
}

impl SystemEvent {
    /// Key used to drop duplicate deliveries of the same event.
    fn dedupe_key(&self) -> String {
        match self {
            SystemEvent::Battery { .. } | SystemEvent::Network { .. } | SystemEvent::Idle { .. } => String::new(),
            other => serde_json::to_string(other).unwrap_or_default(),
        }
    }

    /// Values a `Say` step can quote.
    pub fn fill(&self, text: &str) -> String {
        let mut out = text.to_string();
        let mut put = |k: &str, v: &str| out = out.replace(&format!("{{{k}}}"), v);
        match self {
            SystemEvent::Battery { percent, .. } => put("percent", &percent.to_string()),
            SystemEvent::AppStarted { exe } | SystemEvent::AppExited { exe, .. } | SystemEvent::AppFocused { exe } => {
                put("app", &apps::display_name(exe))
            }
            SystemEvent::DeviceArrived { name }
            | SystemEvent::DeviceRemoved { name }
            | SystemEvent::AudioArrived { name, .. }
            | SystemEvent::AudioRemoved { name, .. } => put("device", name),
            SystemEvent::Network { ssid, .. } => put("ssid", ssid.as_deref().unwrap_or("the network")),
            SystemEvent::FileChanged { path } => put("path", path),
            _ => {}
        }
        out
    }
}

/// Exe stem, lower case: `C:\…\Code.exe` → `code`.
pub fn exe_stem(exe: &str) -> String {
    let base = exe.rsplit(['\\', '/']).next().unwrap_or(exe).trim().to_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    // Protocol aliases ("spotify:") name the app too.
    base.trim_end_matches(':').to_string()
}

/// How a spoken app name is matched against exe names ("vs code" → `code`).
pub fn app_key(spoken: &str) -> String {
    let s = exe_stem(spoken);
    apps::alias_for(&s).map(exe_stem).unwrap_or_else(|| apps::normalize(&s).replace(' ', ""))
}

fn app_matches(spoken: &str, exe: &str) -> bool {
    let want = app_key(spoken);
    let have = exe_stem(exe);
    !want.is_empty() && (have == want || have.replace([' ', '-', '_'], "") == want)
}

fn name_matches(filter: &Option<String>, name: &str) -> bool {
    match filter {
        None => true,
        Some(f) => {
            let f = f.to_lowercase();
            let n = name.to_lowercase();
            n.contains(&f) || f.split_whitespace().filter(|w| w.len() > 2).all(|w| n.contains(w))
        }
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    let (a, b) = (norm(a), norm(b));
    b == a || b.starts_with(&format!("{a}\\"))
}

impl Trigger {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Trigger::Schedule { schedule } => schedule.validate(),
            Trigger::Idle { minutes } if *minutes == 0 || *minutes > 24 * 60 => Err("idle minutes must be 1..=1440".into()),
            Trigger::AppStart { app } | Trigger::AppExit { app } | Trigger::AppFocus { app } if app_key(app).is_empty() => {
                Err("which app?".into())
            }
            Trigger::BatteryBelow { percent } | Trigger::BatteryAbove { percent } if *percent == 0 || *percent > 100 => {
                Err("battery percent must be 1..=100".into())
            }
            Trigger::FileChanged { path } if path.trim().is_empty() => Err("which folder?".into()),
            _ => Ok(()),
        }
    }

    /// Short label: "daily 09:00", "VS Code opens", "battery ≤ 20%".
    pub fn describe(&self) -> String {
        match self {
            Trigger::Schedule { schedule } => schedule.describe(),
            Trigger::Login => "at sign-in".into(),
            Trigger::Unlock => "on unlock".into(),
            Trigger::Idle { minutes } => format!("idle {minutes} min"),
            Trigger::Return => "back at the PC".into(),
            Trigger::AppStart { app } => format!("{} opens", apps::display_name(&app_key(app))),
            Trigger::AppExit { app } => format!("{} closes", apps::display_name(&app_key(app))),
            Trigger::AppFocus { app } => format!("{} focused", apps::display_name(&app_key(app))),
            Trigger::BatteryBelow { percent } => format!("battery ≤ {percent}%"),
            Trigger::BatteryAbove { percent } => format!("battery ≥ {percent}%"),
            Trigger::PowerPlugged => "charger in".into(),
            Trigger::PowerUnplugged => "charger out".into(),
            Trigger::NetworkUp => "internet back".into(),
            Trigger::NetworkDown => "internet lost".into(),
            Trigger::WifiJoined { ssid: Some(s) } => format!("joins Wi-Fi {s}"),
            Trigger::WifiJoined { ssid: None } => "joins Wi-Fi".into(),
            Trigger::DeviceArrived { name } => format!("{} plugged in", name.as_deref().unwrap_or("USB device")),
            Trigger::DeviceRemoved { name } => format!("{} removed", name.as_deref().unwrap_or("USB device")),
            Trigger::AudioArrived { name, output } => {
                format!("{} connected", name.as_deref().unwrap_or(if *output { "headphones" } else { "audio device" }))
            }
            Trigger::AudioRemoved { name, output } => {
                format!("{} disconnected", name.as_deref().unwrap_or(if *output { "headphones" } else { "audio device" }))
            }
            Trigger::FileChanged { path } => format!("change in {path}"),
        }
    }

    /// The folder a `FileChanged` trigger watches.
    pub fn watched_folder(&self) -> Option<&str> {
        match self {
            Trigger::FileChanged { path } => Some(path),
            _ => None,
        }
    }

    pub fn needs_process_list(&self) -> bool {
        matches!(self, Trigger::AppStart { .. } | Trigger::AppExit { .. })
    }
}

impl Step {
    pub fn describe(&self) -> String {
        match self {
            Step::Capability { id, args } => {
                let op = args.get("op").and_then(Value::as_str).unwrap_or("");
                let target = ["app", "query", "name", "page", "url", "text", "percent", "mode", "on", "mute"]
                    .iter()
                    .find_map(|k| args.get(*k).map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())));
                match (op, target) {
                    ("", Some(t)) => format!("{id} {t}"),
                    (op, Some(t)) => format!("{id} {op} {t}"),
                    ("", None) => id.clone(),
                    (op, None) => format!("{id} {op}"),
                }
            }
            Step::Say { text } => format!("say \"{text}\""),
            Step::Directive { text } => format!("\"{text}\""),
        }
    }
}

/// One capability call with every argument, for a card that must not hide any.
pub(crate) fn describe_call(id: &str, args: &Value) -> String {
    match args {
        Value::Null => id.to_string(),
        Value::Object(m) if m.is_empty() => id.to_string(),
        Value::Object(m) => format!("{id} {{{}}}", m.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", ")),
        other => format!("{id} {other}"),
    }
}

/// Refuse a card that could not show all of `summary`.
pub(crate) fn fits_card(what: &str, summary: &str) -> Result<(), String> {
    if summary.chars().count() > crate::apppack::skills::CARD_LIMIT {
        return Err(format!("that {what} is too long to show in full on a confirmation card; make it shorter or split it"));
    }
    Ok(())
}

impl Routine {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("routine needs a name".into());
        }
        self.trigger.validate()?;
        if self.steps.is_empty() {
            return Err("routine needs at least one step".into());
        }
        if self.steps.len() > 12 {
            return Err("routines are capped at 12 steps".into());
        }
        for step in &self.steps {
            match step {
                Step::Capability { id, args } => {
                    if crate::registry::find(id).is_none() {
                        return Err(format!("unknown capability `{id}`"));
                    }
                    // A routine may not create or run routines (no self-replication).
                    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
                    if id == "macro_protocol" && op.starts_with("routine") {
                        return Err("a routine cannot manage routines".into());
                    }
                }
                Step::Say { text } | Step::Directive { text } => {
                    if text.trim().is_empty() {
                        return Err("empty step".into());
                    }
                    if kratos_core::stop_command(text).is_some() {
                        return Err("safety words cannot be routine steps".into());
                    }
                    let t = text.trim().to_lowercase();
                    if t == "resume" || t.starts_with("resume ") {
                        return Err("a routine cannot release the hard stop".into());
                    }
                }
            }
        }
        Ok(())
    }

    /// "daily 09:00 → open_app open github; \"read my calendar\"".
    pub fn describe(&self) -> String {
        format!("{} → {}", self.trigger.describe(), self.steps.iter().map(Step::describe).collect::<Vec<_>>().join("; "))
    }

    /// [`Self::describe`] with every argument of every step (the confirmation card).
    pub fn describe_full(&self) -> String {
        let step = |s: &Step| match s {
            Step::Capability { id, args } => describe_call(id, args),
            other => other.describe(),
        };
        format!("{} → {}", self.trigger.describe(), self.steps.iter().map(step).collect::<Vec<_>>().join("; "))
    }

    /// Fingerprint of the steps: a confirmed step runs only while they are unchanged.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let steps = serde_json::to_string(&self.steps).unwrap_or_default();
        Sha256::digest(steps.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    pub fn to_spec(&self) -> Value {
        serde_json::json!({ "trigger": self.trigger, "steps": self.steps, "cooldown_secs": self.cooldown_secs, "source": self.source })
    }

    pub fn from_row(row: &kratos_memory::RoutineRow) -> Option<Routine> {
        let trigger: Trigger = serde_json::from_value(row.spec.get("trigger")?.clone()).ok()?;
        let steps: Vec<Step> = serde_json::from_value(row.spec.get("steps")?.clone()).ok()?;
        Some(Routine {
            id: row.id,
            name: row.name.clone(),
            trigger,
            steps,
            enabled: row.enabled,
            cooldown_secs: row.spec.get("cooldown_secs").and_then(Value::as_u64).unwrap_or(0),
            source: row.spec.get("source").and_then(Value::as_str).unwrap_or("").to_string(),
            last_run: row.last_run,
            run_count: row.run_count,
        })
    }
}

/// A routine the scheduler decided to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Fire {
    pub routine_id: i64,
    /// What set it off (`None` for a schedule or a manual run).
    pub event: Option<SystemEvent>,
    /// 0 for a direct trigger, n when n routines ran just before it.
    pub depth: u32,
}

/// Limits the scheduler enforces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub default_cooldown: Duration,
    pub max_runs_per_minute: u32,
    pub max_chain_depth: u32,
    pub missed_grace: Duration,
    /// Events within this long after a routine ran count as its effects.
    pub causal_window: Duration,
    /// Identical events inside this window are delivered once.
    pub dedupe_window: Duration,
}

impl Limits {
    pub fn from_config(cfg: &kratos_core::proactive::RoutinesConfig) -> Self {
        Self {
            default_cooldown: Duration::from_secs(cfg.default_cooldown_secs.max(10)),
            max_runs_per_minute: cfg.max_runs_per_minute.max(1),
            max_chain_depth: cfg.max_chain_depth,
            missed_grace: Duration::from_secs(u64::from(cfg.missed_grace_minutes) * 60),
            causal_window: Duration::from_secs(10),
            dedupe_window: Duration::from_secs(3),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::from_config(&kratos_core::proactive::RoutinesConfig::default())
    }
}

/// Why the scheduler skipped a matching routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    Cooldown,
    SelfTrigger,
    ChainTooDeep,
    Budget,
}

/// Pure trigger evaluation: no I/O, driven by explicit clocks.
pub struct Scheduler {
    pub limits: Limits,
    routines: Vec<Routine>,
    /// Next fire time (UTC) per scheduled routine.
    next: HashMap<i64, chrono::DateTime<chrono::Utc>>,
    last_fire: HashMap<i64, Instant>,
    /// `(when, routine, depth)` of recent runs.
    recent: VecDeque<(Instant, i64, u32)>,
    seen: VecDeque<(Instant, String)>,
    battery: Option<(u8, bool)>,
    network: Option<(bool, Option<String>)>,
    /// Idle routines that already fired during the current idle stretch.
    idle_fired: Vec<i64>,
    /// When each routine was made, resumed or changed (unix seconds): times
    /// before that are none of its business.
    pub since: HashMap<i64, i64>,
    /// When the clock last started each routine.
    fired: HashMap<i64, chrono::DateTime<chrono::Utc>>,
    pub skipped: Vec<(i64, Skip)>,
}

impl Scheduler {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            routines: Vec::new(),
            next: HashMap::new(),
            last_fire: HashMap::new(),
            recent: VecDeque::new(),
            seen: VecDeque::new(),
            battery: None,
            network: None,
            idle_fired: Vec::new(),
            since: HashMap::new(),
            fired: HashMap::new(),
            skipped: Vec::new(),
        }
    }

    /// Replace the routine set (after an edit); schedules are recomputed lazily.
    pub fn set_routines(&mut self, routines: Vec<Routine>) {
        let ids: Vec<i64> = routines.iter().map(|r| r.id).collect();
        self.next.retain(|id, _| ids.contains(id));
        // A changed schedule must be recomputed.
        for r in &routines {
            if let Some(old) = self.routines.iter().find(|o| o.id == r.id) {
                // One resumed after a pause starts afresh: what it was paused over is gone.
                if old.trigger != r.trigger || old.enabled != r.enabled {
                    self.next.remove(&r.id);
                }
            }
        }
        self.routines = routines;
    }

    pub fn routines(&self) -> &[Routine] {
        &self.routines
    }

    pub fn next_fire(&self, id: i64) -> Option<chrono::DateTime<chrono::Utc>> {
        self.next.get(&id).copied()
    }

    fn cooldown(&self, r: &Routine) -> Duration {
        if r.cooldown_secs > 0 {
            Duration::from_secs(r.cooldown_secs.max(10))
        } else {
            self.limits.default_cooldown
        }
    }

    fn prune(&mut self, now: Instant) {
        while self.recent.front().is_some_and(|(t, _, _)| now.duration_since(*t) > Duration::from_secs(60)) {
            self.recent.pop_front();
        }
        while self.seen.front().is_some_and(|(t, _)| now.duration_since(*t) > self.limits.dedupe_window) {
            self.seen.pop_front();
        }
    }

    /// Apply cooldown, loop guard and budget; record the fire.
    /// Runs inside the causal window before the current event: `(routine, depth)`.
    fn causes(&self, now: Instant) -> Vec<(i64, u32)> {
        let window = self.limits.causal_window;
        self.recent.iter().filter(|(t, _, _)| now.duration_since(*t) <= window).map(|(_, rid, d)| (*rid, *d)).collect()
    }

    fn admit(&mut self, id: i64, event: Option<SystemEvent>, causes: Option<&[(i64, u32)]>, now: Instant) -> Option<Fire> {
        let r = self.routines.iter().find(|r| r.id == id)?;
        let cooldown = self.cooldown(r);
        if self.last_fire.get(&id).is_some_and(|t| now.duration_since(*t) < cooldown) {
            self.skipped.push((id, Skip::Cooldown));
            return None;
        }
        let mut depth = 0;
        if let Some(recent) = causes {
            if recent.iter().any(|(rid, _)| *rid == id) {
                self.skipped.push((id, Skip::SelfTrigger));
                return None;
            }
            if let Some(max) = recent.iter().map(|(_, d)| *d).max() {
                depth = max + 1;
            }
            if depth > self.limits.max_chain_depth {
                self.skipped.push((id, Skip::ChainTooDeep));
                return None;
            }
        }
        if self.recent.len() as u32 >= self.limits.max_runs_per_minute {
            self.skipped.push((id, Skip::Budget));
            return None;
        }
        self.last_fire.insert(id, now);
        self.recent.push_back((now, id, depth));
        Some(Fire { routine_id: id, event, depth })
    }

    /// Clock tick: scheduled routines whose time has come. A fire missed by
    /// more than the grace period (the PC was off) is skipped, not replayed;
    /// of several missed ones, one inside the grace period still runs, once.
    pub fn tick<Tz: chrono::TimeZone>(&mut self, tz: &Tz, now_utc: chrono::DateTime<chrono::Utc>, now: Instant) -> Vec<Fire> {
        self.prune(now);
        let mut due = Vec::new();
        let scheduled: Vec<(i64, Schedule, Option<i64>)> = self
            .routines
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| match &r.trigger {
                Trigger::Schedule { schedule } => Some((r.id, schedule.clone(), r.last_run)),
                _ => None,
            })
            .collect();
        let grace = chrono::Duration::from_std(self.limits.missed_grace).unwrap_or_else(|_| chrono::Duration::zero());
        let utc = |t: i64| chrono::DateTime::<chrono::Utc>::from_timestamp(t, 0);
        for (id, schedule, last_run) in scheduled {
            let last = last_run.and_then(utc);
            // `None` is before any time.
            let start = last.max(self.since.get(&id).copied().and_then(utc)).max(self.fired.get(&id).copied());
            let mut next = match self.next.get(&id) {
                Some(n) => *n,
                None => {
                    // First sight: resume from the last run so a fire missed
                    // while KRATOS was closed can still run within the grace.
                    match schedule.next_after(tz, start.unwrap_or(now_utc), last) {
                        Some(n) => {
                            self.next.insert(id, n);
                            n
                        }
                        None => continue,
                    }
                }
            };
            if next > now_utc {
                continue;
            }
            if now_utc - next > grace {
                // Too late for this one; a later one may have come due since.
                let floor = now_utc - grace - chrono::Duration::seconds(1);
                if let Some(n) = schedule.next_after(tz, start.map_or(floor, |s| s.max(floor)), last) {
                    next = n;
                }
                if next > now_utc {
                    self.next.insert(id, next);
                    continue;
                }
            }
            let late = (now_utc - next).to_std().unwrap_or_default();
            if late <= self.limits.missed_grace {
                match self.admit(id, None, None, now) {
                    Some(fire) => {
                        self.fired.insert(id, now_utc);
                        due.push(fire);
                    }
                    // Too many runs this minute: still due at the next tick.
                    None if self.skipped.last() == Some(&(id, Skip::Budget)) => {
                        self.skipped.pop();
                        continue;
                    }
                    None => {}
                }
            }
            if let Some(n) = schedule.next_after(tz, now_utc, Some(now_utc)) {
                self.next.insert(id, n);
            } else {
                self.next.remove(&id);
            }
        }
        due
    }

    /// A platform event: the routines it triggers.
    pub fn on_event(&mut self, event: &SystemEvent, now: Instant) -> Vec<Fire> {
        self.prune(now);
        let key = event.dedupe_key();
        if !key.is_empty() {
            if self.seen.iter().any(|(_, k)| *k == key) {
                return Vec::new();
            }
            self.seen.push_back((now, key));
        }
        let prev_battery = self.battery;
        let prev_network = self.network.clone();
        match event {
            SystemEvent::Battery { percent, on_ac } => self.battery = Some((*percent, *on_ac)),
            SystemEvent::Network { connected, ssid } => self.network = Some((*connected, ssid.clone())),
            SystemEvent::Returned { .. } => self.idle_fired.clear(),
            _ => {}
        }
        let mut matched = Vec::new();
        for r in self.routines.iter().filter(|r| r.enabled) {
            let hit = match (&r.trigger, event) {
                (Trigger::Login, SystemEvent::Startup) | (Trigger::Unlock, SystemEvent::Unlock) => true,
                (Trigger::Idle { minutes }, SystemEvent::Idle { secs }) => {
                    *secs >= u64::from(*minutes) * 60 && !self.idle_fired.contains(&r.id)
                }
                (Trigger::Return, SystemEvent::Returned { idle_secs }) => *idle_secs >= 120,
                (Trigger::AppStart { app }, SystemEvent::AppStarted { exe })
                | (Trigger::AppExit { app }, SystemEvent::AppExited { exe, .. })
                | (Trigger::AppFocus { app }, SystemEvent::AppFocused { exe }) => app_matches(app, exe),
                (Trigger::BatteryBelow { percent: p }, SystemEvent::Battery { percent, on_ac }) => {
                    // Edge: crossing down through the threshold on battery.
                    !on_ac && *percent <= *p && prev_battery.is_none_or(|(old, old_ac)| old > *p || old_ac)
                }
                (Trigger::BatteryAbove { percent: p }, SystemEvent::Battery { percent, .. }) => {
                    *percent >= *p && prev_battery.is_some_and(|(old, _)| old < *p)
                }
                (Trigger::PowerPlugged, SystemEvent::Battery { on_ac, .. }) => *on_ac && prev_battery.is_some_and(|(_, was)| !was),
                (Trigger::PowerUnplugged, SystemEvent::Battery { on_ac, .. }) => !*on_ac && prev_battery.is_some_and(|(_, was)| was),
                (Trigger::NetworkUp, SystemEvent::Network { connected, .. }) => {
                    *connected && prev_network.as_ref().is_some_and(|(c, _)| !c)
                }
                (Trigger::NetworkDown, SystemEvent::Network { connected, .. }) => {
                    !*connected && prev_network.as_ref().is_some_and(|(c, _)| *c)
                }
                (Trigger::WifiJoined { ssid: want }, SystemEvent::Network { connected: true, ssid: Some(now_ssid) }) => {
                    let changed = prev_network.as_ref().is_none_or(|(c, s)| !c || s.as_deref() != Some(now_ssid.as_str()));
                    changed && want.as_ref().is_none_or(|w| w.eq_ignore_ascii_case(now_ssid))
                }
                (Trigger::DeviceArrived { name: f }, SystemEvent::DeviceArrived { name })
                | (Trigger::DeviceRemoved { name: f }, SystemEvent::DeviceRemoved { name }) => name_matches(f, name),
                (Trigger::AudioArrived { name: f, output: want_out }, SystemEvent::AudioArrived { name, output })
                | (Trigger::AudioRemoved { name: f, output: want_out }, SystemEvent::AudioRemoved { name, output }) => {
                    (!*want_out || *output) && name_matches(f, name)
                }
                (Trigger::FileChanged { path }, SystemEvent::FileChanged { path: changed }) => same_path(path, changed),
                _ => false,
            };
            if hit {
                matched.push(r.id);
            }
        }
        // Siblings set off by the same event share one depth.
        let causes = self.causes(now);
        let mut fires = Vec::new();
        for id in matched {
            if let Some(fire) = self.admit(id, Some(event.clone()), Some(&causes), now) {
                if matches!(event, SystemEvent::Idle { .. }) {
                    self.idle_fired.push(id);
                }
                fires.push(fire);
            }
        }
        fires
    }

    /// A manual "run routine X": skips the cooldown but not the budget.
    pub fn manual(&mut self, id: i64, now: Instant) -> Result<Fire, Skip> {
        self.prune(now);
        if self.recent.len() as u32 >= self.limits.max_runs_per_minute {
            return Err(Skip::Budget);
        }
        self.last_fire.insert(id, now);
        self.recent.push_back((now, id, 0));
        Ok(Fire { routine_id: id, event: None, depth: 0 })
    }

    /// The folders `FileChanged` routines watch.
    pub fn watched_folders(&self) -> Vec<String> {
        let mut out: Vec<String> =
            self.routines.iter().filter(|r| r.enabled).filter_map(|r| r.trigger.watched_folder().map(str::to_string)).collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn needs_process_list(&self) -> bool {
        self.routines.iter().any(|r| r.enabled && r.trigger.needs_process_list())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn routine(id: i64, trigger: Trigger) -> Routine {
        Routine {
            id,
            name: format!("r{id}"),
            trigger,
            steps: vec![Step::Say { text: "hi".into() }],
            enabled: true,
            cooldown_secs: 0,
            source: String::new(),
            last_run: None,
            run_count: 0,
        }
    }

    fn sched(routines: Vec<Routine>) -> Scheduler {
        let mut s = Scheduler::new(Limits::default());
        s.set_routines(routines);
        s
    }

    #[test]
    fn app_triggers_match_aliases_and_exe_paths() {
        let mut s = sched(vec![routine(1, Trigger::AppStart { app: "VS Code".into() })]);
        let t0 = Instant::now();
        assert!(s.on_event(&SystemEvent::AppStarted { exe: "notepad.exe".into() }, t0).is_empty());
        let fires =
            s.on_event(&SystemEvent::AppStarted { exe: r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\Code.exe".into() }, t0);
        assert_eq!(fires.len(), 1);
        assert_eq!(fires[0].depth, 0);
        assert_eq!(exe_stem(r"C:\x\Code.exe"), "code");
        assert_eq!(app_key("visual studio code"), "code");
    }

    #[test]
    fn duplicate_events_are_delivered_once_and_cooldown_holds() {
        let mut s = sched(vec![routine(1, Trigger::DeviceArrived { name: None })]);
        let t0 = Instant::now();
        let ev = SystemEvent::DeviceArrived { name: "USB drive E:".into() };
        assert_eq!(s.on_event(&ev, t0).len(), 1);
        assert!(s.on_event(&ev, t0 + Duration::from_millis(500)).is_empty(), "same event inside the dedupe window");
        let other = SystemEvent::DeviceArrived { name: "USB drive F:".into() };
        assert!(s.on_event(&other, t0 + Duration::from_secs(20)).is_empty(), "cooldown (60 s)");
        assert!(s.skipped.contains(&(1, Skip::Cooldown)));
        assert_eq!(s.on_event(&other, t0 + Duration::from_secs(61)).len(), 1);
    }

    #[test]
    fn a_routine_never_retriggers_itself_and_chains_stop_at_the_depth_limit() {
        // r1: Code opens → (its step opens Code again). r2..r4 chain on each other.
        let mut s = sched(vec![
            routine(1, Trigger::AppStart { app: "code".into() }),
            routine(2, Trigger::AppStart { app: "spotify".into() }),
            routine(3, Trigger::AppStart { app: "chrome".into() }),
            routine(4, Trigger::AppStart { app: "notepad".into() }),
        ]);
        s.limits.default_cooldown = Duration::from_secs(10);
        let t0 = Instant::now();
        assert_eq!(s.on_event(&SystemEvent::AppStarted { exe: "code.exe".into() }, t0).len(), 1);
        // Its own effect, 2 s later, after the cooldown would have expired in a short-cooldown world:
        s.last_fire.clear();
        assert!(s.on_event(&SystemEvent::AppStarted { exe: "Code.exe".into() }, t0 + Duration::from_secs(2)).is_empty());
        assert!(s.skipped.contains(&(1, Skip::SelfTrigger)));
        // Chain: spotify (depth 1) → chrome (depth 2) → notepad (depth 3 > 2: refused).
        let f2 = s.on_event(&SystemEvent::AppStarted { exe: "spotify.exe".into() }, t0 + Duration::from_secs(3));
        assert_eq!(f2[0].depth, 1);
        let f3 = s.on_event(&SystemEvent::AppStarted { exe: "chrome.exe".into() }, t0 + Duration::from_secs(4));
        assert_eq!(f3[0].depth, 2);
        assert!(s.on_event(&SystemEvent::AppStarted { exe: "notepad.exe".into() }, t0 + Duration::from_secs(5)).is_empty());
        assert!(s.skipped.contains(&(4, Skip::ChainTooDeep)));
        // Outside the causal window it is a fresh, depth-0 trigger.
        let late = s.on_event(&SystemEvent::AppStarted { exe: "notepad.exe".into() }, t0 + Duration::from_secs(30));
        assert_eq!(late[0].depth, 0);
    }

    #[test]
    fn the_global_budget_caps_runs_per_minute() {
        let routines: Vec<Routine> = (1..=10).map(|i| routine(i, Trigger::Unlock)).collect();
        let mut s = sched(routines);
        let fires = s.on_event(&SystemEvent::Unlock, Instant::now());
        assert_eq!(fires.len(), 6);
        assert_eq!(s.skipped.iter().filter(|(_, k)| *k == Skip::Budget).count(), 4);
    }

    #[test]
    fn a_full_minute_delays_a_scheduled_run_and_a_first_run_is_caught_up() {
        use chrono::TimeZone;
        let day = || Trigger::Schedule { schedule: Schedule::Day { at: "09:00".into() } };
        let mut s = sched((1..=8).map(|i| routine(i, day())).collect());
        let nine = chrono::Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
        let t0 = Instant::now();
        assert!(s.tick(&chrono::Utc, nine - chrono::Duration::minutes(1), t0).is_empty());
        assert_eq!(s.tick(&chrono::Utc, nine, t0).len(), 6);
        assert!(s.tick(&chrono::Utc, nine + chrono::Duration::seconds(15), t0 + Duration::from_secs(15)).is_empty());
        let rest = s.tick(&chrono::Utc, nine + chrono::Duration::seconds(75), t0 + Duration::from_secs(75));
        assert_eq!(rest.len(), 2, "the runs over the budget happen a minute later");
        // made last night, KRATOS started five minutes late: inside the grace
        let mut s = sched(vec![routine(1, day())]);
        s.since.insert(1, (nine - chrono::Duration::hours(11)).timestamp());
        assert_eq!(s.tick(&chrono::Utc, nine + chrono::Duration::minutes(5), t0).len(), 1);
        assert!(s.tick(&chrono::Utc, nine + chrono::Duration::minutes(6), t0 + Duration::from_secs(60)).is_empty(), "once");
    }

    #[test]
    fn after_a_weekend_off_only_mondays_run_is_caught_up() {
        use chrono::{Duration as Span, TimeZone as _};
        let cron = Schedule::Cron { expr: "0 9 * * *".into() };
        let monday = chrono::Utc.with_ymd_and_hms(2026, 12, 21, 9, 0, 0).unwrap();
        let t0 = Instant::now();
        for schedule in [Schedule::Day { at: "09:00".into() }, Schedule::Week { days: vec![0, 4, 5], at: "09:00".into() }, cron] {
            let trigger = Trigger::Schedule { schedule };
            // Last run on Friday, KRATOS started again on Monday.
            let mut r = routine(1, trigger.clone());
            r.last_run = Some((monday - Span::days(3)).timestamp());
            let mut s = sched(vec![r]);
            assert_eq!(s.tick(&chrono::Utc, monday + Span::minutes(5), t0).len(), 1, "{trigger:?}");
            assert!(s.tick(&chrono::Utc, monday + Span::minutes(7), t0 + Duration::from_secs(120)).is_empty(), "once");
            // Made on Friday, asleep over the weekend with Saturday's time still noted.
            let mut s = sched(vec![routine(1, trigger)]);
            s.since.insert(1, (monday - Span::days(3) + Span::hours(1)).timestamp());
            assert!(s.tick(&chrono::Utc, monday - Span::days(3) + Span::hours(2), t0).is_empty());
            assert_eq!(s.next_fire(1), Some(monday - Span::days(2)));
            assert_eq!(s.tick(&chrono::Utc, monday + Span::minutes(5), t0).len(), 1);
        }
        // Outside the grace period nothing is replayed.
        let mut r = routine(1, Trigger::Schedule { schedule: Schedule::Day { at: "09:00".into() } });
        r.last_run = Some((monday - Span::days(3)).timestamp());
        let mut s = sched(vec![r]);
        assert!(s.tick(&chrono::Utc, monday + Span::hours(3), t0).is_empty());
        assert_eq!(s.next_fire(1), Some(monday + Span::days(1)));
    }

    #[test]
    fn battery_thresholds_fire_on_the_edge_only() {
        let mut s = sched(vec![
            routine(1, Trigger::BatteryBelow { percent: 20 }),
            routine(2, Trigger::PowerPlugged),
            routine(3, Trigger::PowerUnplugged),
        ]);
        let t = Instant::now();
        let bat = |p, ac| SystemEvent::Battery { percent: p, on_ac: ac };
        assert!(s.on_event(&bat(40, true), t).is_empty(), "first reading only sets the baseline");
        assert_eq!(s.on_event(&bat(40, false), t)[0].routine_id, 3);
        assert!(s.on_event(&bat(25, false), t).is_empty());
        assert_eq!(s.on_event(&bat(20, false), t)[0].routine_id, 1);
        assert!(s.on_event(&bat(19, false), t + Duration::from_secs(120)).is_empty(), "already below: no repeat");
        assert_eq!(s.on_event(&bat(19, true), t + Duration::from_secs(130))[0].routine_id, 2);
    }

    #[test]
    fn network_and_wifi_transitions() {
        let mut s = sched(vec![
            routine(1, Trigger::NetworkDown),
            routine(2, Trigger::NetworkUp),
            routine(3, Trigger::WifiJoined { ssid: Some("HomeNet".into()) }),
        ]);
        let t = Instant::now();
        let net = |c, ssid: Option<&str>| SystemEvent::Network { connected: c, ssid: ssid.map(str::to_string) };
        assert!(s.on_event(&net(true, Some("Cafe")), t).is_empty());
        assert_eq!(s.on_event(&net(false, None), t)[0].routine_id, 1);
        let back: Vec<i64> = s.on_event(&net(true, Some("homenet")), t).iter().map(|f| f.routine_id).collect();
        assert_eq!(back, vec![2, 3]);
    }

    #[test]
    fn audio_idle_and_folder_triggers() {
        let mut s = sched(vec![
            routine(1, Trigger::AudioArrived { name: None, output: true }),
            routine(2, Trigger::Idle { minutes: 10 }),
            routine(3, Trigger::FileChanged { path: r"C:\Users\me\Downloads".into() }),
            routine(4, Trigger::Return),
        ]);
        let t = Instant::now();
        assert!(s.on_event(&SystemEvent::AudioArrived { name: "Microphone (USB)".into(), output: false }, t).is_empty());
        assert_eq!(s.on_event(&SystemEvent::AudioArrived { name: "Headphones (WH-1000XM4)".into(), output: true }, t).len(), 1);
        assert!(s.on_event(&SystemEvent::Idle { secs: 300 }, t).is_empty());
        assert_eq!(s.on_event(&SystemEvent::Idle { secs: 600 }, t)[0].routine_id, 2);
        assert!(s.on_event(&SystemEvent::Idle { secs: 900 }, t + Duration::from_secs(300)).is_empty(), "once per idle stretch");
        assert_eq!(s.on_event(&SystemEvent::Returned { idle_secs: 900 }, t + Duration::from_secs(301))[0].routine_id, 4);
        let f = s.on_event(&SystemEvent::FileChanged { path: r"c:/users/me/downloads/new.pdf".into() }, t);
        assert_eq!(f[0].routine_id, 3);
        assert_eq!(s.watched_folders(), vec![r"C:\Users\me\Downloads".to_string()]);
        assert_eq!(
            SystemEvent::Battery { percent: 18, on_ac: false }.fill("Battery {percent}%."),
            "Battery 18%.",
            "Say steps quote the event"
        );
    }

    #[test]
    fn scheduled_tick_fires_once_and_skips_long_missed_runs() {
        use chrono::TimeZone as _;
        let mut r = routine(1, Trigger::Schedule { schedule: Schedule::Day { at: "09:00".into() } });
        let mut s = sched(vec![r.clone()]);
        let ist = chrono::FixedOffset::east_opt(19_800).unwrap();
        let t = Instant::now();
        let at = |h, m| chrono::Utc.with_ymd_and_hms(2026, 12, 20, h, m, 0).unwrap();
        // 08:59 IST = 03:29 UTC.
        assert!(s.tick(&ist, at(3, 29), t).is_empty());
        assert_eq!(s.next_fire(1), Some(at(3, 30)));
        assert_eq!(s.tick(&ist, at(3, 30), t).len(), 1);
        assert!(s.tick(&ist, at(3, 31), t + Duration::from_secs(60)).is_empty());
        // KRATOS closed for two days: the stale run is skipped, not replayed.
        r.last_run = Some(chrono::Utc.with_ymd_and_hms(2026, 12, 17, 3, 30, 0).unwrap().timestamp());
        let mut s2 = sched(vec![r]);
        assert!(s2.tick(&ist, at(10, 0), t).is_empty());
        assert_eq!(s2.next_fire(1), Some(chrono::Utc.with_ymd_and_hms(2026, 12, 21, 3, 30, 0).unwrap()));
    }

    #[test]
    fn validation_refuses_self_managing_and_unsafe_steps() {
        let mut r = routine(1, Trigger::Login);
        assert!(r.validate().is_ok());
        r.steps = vec![Step::Capability { id: "macro_protocol".into(), args: json!({"op": "routine_add", "text": "x"}) }];
        assert!(r.validate().is_err());
        r.steps = vec![Step::Directive { text: "resume".into() }];
        assert!(r.validate().is_err());
        r.steps = vec![Step::Say { text: "halt".into() }];
        assert!(r.validate().is_err());
        r.steps = vec![Step::Capability { id: "warp_drive".into(), args: json!({}) }];
        assert!(r.validate().is_err());
        r.steps = vec![];
        assert!(r.validate().is_err());
    }

    #[test]
    fn specs_round_trip_through_store_rows() {
        let r = Routine {
            steps: vec![
                Step::Capability { id: "open_app".into(), args: json!({"op": "open", "app": "github"}) },
                Step::Directive { text: "read my calendar".into() },
            ],
            source: "every morning at 9 open github and read my calendar".into(),
            ..routine(7, Trigger::Schedule { schedule: Schedule::Day { at: "09:00".into() } })
        };
        let row = kratos_memory::RoutineRow {
            id: 7,
            name: r.name.clone(),
            spec: r.to_spec(),
            enabled: true,
            created_at: 0,
            updated_at: 0,
            last_run: None,
            run_count: 0,
            last_status: String::new(),
        };
        assert_eq!(Routine::from_row(&row).unwrap(), r);
        assert_eq!(r.describe(), "daily 09:00 → open_app open github; \"read my calendar\"");
    }
}

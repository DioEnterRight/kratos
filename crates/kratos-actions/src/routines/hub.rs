//! The proactive hub inside the capability engine: routine storage and
//! execution, the alert policy, the sentinels and KRATOS do-not-disturb.
//!
//! Capability surface (no new registry ids, so the 51-capability contract
//! holds):
//!
//! - `macro_protocol`: `routine_add {text | trigger, steps, name?}` (parses,
//!   then files a hold-to-confirm card showing the exact routine; nothing is
//!   saved before the local confirmation), `routines`, `routine_run`,
//!   `routine_pause`, `routine_resume`, `routine_delete` `{id | name}`.
//! - `proactive`: `alerts` (status), `alert {kind, on}`, `dnd {on}`,
//!   `watch {pid | name}` (announce when it finishes), `heartbeat` (digest).

use super::nl;
use super::{Fire, Limits, Routine, Scheduler, Skip, Step, SystemEvent};
use crate::engine::{outcome, unknown_op, Args, CapabilityEngine};
use crate::sentinel::{
    self, Alert, AlertPolicy, BatterySentinel, CalendarSource, Delivery, DiskReading, DiskSentinel, HeadsetSentinel, Meeting,
    MeetingSentinel, Moment, NetworkSentinel, ThermalSentinel, WatchedProcess,
};
use kratos_core::proactive::AlertKind;
use kratos_core::sense::pause::{Notice, Urgency};
use kratos_core::{CapabilityOutcome, FeedKind, KratosError, Result};
use kratos_memory::RoutineStore;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

/// Runs a directive step through the agent (installed by the runtime).
pub type DirectiveRunner = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// A routine as the HUD and `routines` op show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoutineView {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub trigger: String,
    pub steps: Vec<String>,
    /// Local `YYYY-MM-DD HH:MM` of the next scheduled run.
    pub next_run: Option<String>,
    pub last_run: Option<i64>,
    pub run_count: i64,
}

/// What one routine run did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunReport {
    pub routine_id: i64,
    pub name: String,
    pub ok: bool,
    pub steps_run: usize,
    pub detail: String,
    pub awaiting_confirmation: bool,
}

#[derive(Default)]
struct Sentinels {
    battery: BatterySentinel,
    disk: DiskSentinel,
    thermal: ThermalSentinel,
    network: NetworkSentinel,
    headset: HeadsetSentinel,
    meeting: MeetingSentinel,
}

/// Previous process table for start/exit diffs: pid → (exe stem, first seen).
#[derive(Default)]
struct ProcTable {
    known: HashMap<u32, (String, Instant)>,
    primed: bool,
}

pub struct ProactiveHub {
    db: PathBuf,
    store: Mutex<Option<Arc<RoutineStore>>>,
    scheduler: Mutex<Scheduler>,
    policy: Mutex<AlertPolicy>,
    sentinels: Mutex<Sentinels>,
    procs: Mutex<ProcTable>,
    watched: Mutex<Vec<WatchedProcess>>,
    running: Mutex<HashSet<i64>>,
    dnd: AtomicBool,
    routines_on: AtomicBool,
    directive: RwLock<Option<DirectiveRunner>>,
    calendar: RwLock<Option<Arc<dyn CalendarSource>>>,
    /// Meetings the last sweep fetched (starting within the alert lead time).
    meetings: Mutex<Vec<Meeting>>,
    loaded: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// How long an alert may wait for a natural break.
fn urgency(alert: &Alert) -> Urgency {
    match alert.kind {
        _ if alert.critical => Urgency::Critical,
        AlertKind::Meeting | AlertKind::Routine | AlertKind::Process => Urgency::High,
        AlertKind::Battery | AlertKind::Network | AlertKind::Thermal => Urgency::Normal,
        AlertKind::Disk | AlertKind::Headset | AlertKind::Heartbeat => Urgency::Low,
    }
}

fn mem_err(e: kratos_memory::MemoryError) -> KratosError {
    KratosError::Backend(format!("routine store: {e}"))
}

impl ProactiveHub {
    pub fn new(cfg: &kratos_core::KratosConfig, db: PathBuf) -> Self {
        Self {
            db,
            store: Mutex::new(None),
            scheduler: Mutex::new(Scheduler::new(Limits::from_config(&cfg.routines))),
            policy: Mutex::new(AlertPolicy::new(cfg.proactive.clone())),
            sentinels: Mutex::new(Sentinels::default()),
            procs: Mutex::new(ProcTable::default()),
            watched: Mutex::new(Vec::new()),
            running: Mutex::new(HashSet::new()),
            dnd: AtomicBool::new(cfg.proactive.dnd),
            routines_on: AtomicBool::new(cfg.routines.enabled),
            directive: RwLock::new(None),
            calendar: RwLock::new(None),
            meetings: Mutex::default(),
            loaded: AtomicBool::new(false),
        }
    }

    /// Apply a reloaded configuration (Settings SAVE).
    pub fn reconfigure(&self, cfg: &kratos_core::KratosConfig) {
        lock(&self.policy).cfg = cfg.proactive.clone();
        lock(&self.scheduler).limits = Limits::from_config(&cfg.routines);
        self.routines_on.store(cfg.routines.enabled, Ordering::SeqCst);
        if cfg.proactive.dnd {
            self.dnd.store(true, Ordering::SeqCst);
        }
    }

    pub fn proactive_config(&self) -> kratos_core::proactive::ProactiveConfig {
        lock(&self.policy).cfg.clone()
    }

    pub fn set_alert(&self, kind: AlertKind, on: bool) {
        lock(&self.policy).cfg.set_alert(kind, on);
    }

    pub fn set_alerts_enabled(&self, on: bool) {
        lock(&self.policy).cfg.enabled = on;
    }

    pub fn set_speak(&self, on: bool) {
        lock(&self.policy).cfg.speak = on;
    }

    pub fn set_directive_runner(&self, runner: Option<DirectiveRunner>) {
        if let Ok(mut d) = self.directive.write() {
            *d = runner;
        }
    }

    /// The agent behind directive steps, when the runtime installed one
    /// (long-task plans use it too).
    pub fn directive_runner(&self) -> Option<DirectiveRunner> {
        self.directive.read().ok().and_then(|d| d.clone())
    }

    /// Install (or remove) the calendar connector behind meeting alerts.
    pub fn set_calendar(&self, source: Option<Arc<dyn CalendarSource>>) {
        if let Ok(mut c) = self.calendar.write() {
            *c = source;
        }
    }

    pub fn dnd(&self) -> bool {
        self.dnd.load(Ordering::SeqCst)
    }

    pub fn set_dnd(&self, on: bool) {
        self.dnd.store(on, Ordering::SeqCst);
    }

    fn store(&self) -> Result<Arc<RoutineStore>> {
        let mut slot = lock(&self.store);
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
        let s = Arc::new(RoutineStore::open(&self.db).map_err(mem_err)?);
        *slot = Some(s.clone());
        Ok(s)
    }

    /// Routines that ran since `since` (unix seconds), and whether each worked.
    pub(crate) fn runs_since(&self, since: i64) -> Vec<(String, bool)> {
        let Ok(rows) = self.store().and_then(|s| s.list().map_err(mem_err)) else { return Vec::new() };
        rows.into_iter().filter(|r| r.last_run.is_some_and(|t| t >= since)).map(|r| (r.name, r.last_status == "ok")).collect()
    }

    /// Use an explicit store (tests, alternative paths).
    pub fn with_store(&self, store: RoutineStore) {
        *lock(&self.store) = Some(Arc::new(store));
        self.loaded.store(false, Ordering::SeqCst);
    }

    /// (Re)load routines from disk into the scheduler.
    pub fn reload(&self) -> Result<Vec<Routine>> {
        let rows = self.store()?.list().map_err(mem_err)?;
        let routines: Vec<Routine> = rows.iter().filter_map(Routine::from_row).collect();
        lock(&self.scheduler).set_routines(routines.clone());
        self.loaded.store(true, Ordering::SeqCst);
        Ok(routines)
    }

    fn ensure_loaded(&self) {
        if !self.loaded.load(Ordering::SeqCst) {
            if let Err(e) = self.reload() {
                tracing::warn!("routines unavailable: {e}");
                // Do not retry the open on every tick.
                self.loaded.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn routines(&self) -> Vec<Routine> {
        self.ensure_loaded();
        lock(&self.scheduler).routines().to_vec()
    }

    pub fn views(&self) -> Vec<RoutineView> {
        self.ensure_loaded();
        let s = lock(&self.scheduler);
        s.routines()
            .iter()
            .map(|r| RoutineView {
                id: r.id,
                name: r.name.clone(),
                enabled: r.enabled,
                trigger: r.trigger.describe(),
                steps: r.steps.iter().map(Step::describe).collect(),
                next_run: s.next_fire(r.id).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()),
                last_run: r.last_run,
                run_count: r.run_count,
            })
            .collect()
    }

    /// Find by id ("3", "#3") or name words.
    pub fn find(&self, needle: &str) -> Option<Routine> {
        let routines = self.routines();
        let n = needle.trim().trim_start_matches('#').trim_start_matches("routine").trim().to_lowercase();
        if let Ok(id) = n.parse::<i64>() {
            return routines.into_iter().find(|r| r.id == id);
        }
        if n.is_empty() {
            return None;
        }
        let words: Vec<&str> = n.split_whitespace().filter(|w| !matches!(*w, "the" | "my" | "routine")).collect();
        routines.into_iter().find(|r| {
            let hay = format!("{} {} {}", r.name, r.trigger.describe(), r.source).to_lowercase();
            !words.is_empty() && words.iter().all(|w| hay.contains(w))
        })
    }

    pub fn save(&self, routine: &Routine) -> Result<i64> {
        routine.validate().map_err(KratosError::Denied)?;
        let id = self.store()?.insert(&routine.name, &routine.to_spec(), routine.enabled).map_err(mem_err)?;
        self.reload()?;
        Ok(id)
    }

    pub fn set_enabled(&self, id: i64, enabled: bool) -> Result<bool> {
        let changed = self.store()?.set_enabled(id, enabled).map_err(mem_err)?;
        self.reload()?;
        Ok(changed)
    }

    pub fn delete(&self, id: i64) -> Result<bool> {
        let gone = self.store()?.delete(id).map_err(mem_err)?;
        self.reload()?;
        Ok(gone)
    }

    pub fn watched_folders(&self) -> Vec<String> {
        self.ensure_loaded();
        lock(&self.scheduler).watched_folders()
    }

    /// True when app start/exit routines or watched processes need the process table.
    pub fn wants_process_table(&self) -> bool {
        self.ensure_loaded();
        lock(&self.scheduler).needs_process_list() || !lock(&self.watched).is_empty()
    }

    // -------------------------------------------------------------------
    // Triggers
    // -------------------------------------------------------------------

    /// Clock tick: scheduled routines that are due.
    pub fn due(&self) -> Vec<Fire> {
        if !self.routines_on.load(Ordering::SeqCst) {
            return Vec::new();
        }
        self.ensure_loaded();
        lock(&self.scheduler).tick(&chrono::Local, chrono::Utc::now(), Instant::now())
    }

    /// A platform event: routines it triggers (sentinel side effects are
    /// applied separately through [`Self::observe_event`]).
    pub fn fires_for(&self, event: &SystemEvent) -> Vec<Fire> {
        if !self.routines_on.load(Ordering::SeqCst) {
            return Vec::new();
        }
        self.ensure_loaded();
        let mut s = lock(&self.scheduler);
        s.skipped.clear();
        let fires = s.on_event(event, Instant::now());
        for (id, why) in s.skipped.drain(..) {
            tracing::debug!(routine = id, reason = ?why, "routine trigger skipped");
        }
        fires
    }

    /// Diff a process table into start/exit events. The first call primes the table.
    pub fn process_events(&self, rows: &[(u32, String)]) -> Vec<SystemEvent> {
        let now = Instant::now();
        let mut t = lock(&self.procs);
        let mut events = Vec::new();
        let current: HashSet<u32> = rows.iter().map(|(pid, _)| *pid).collect();
        if t.primed {
            for (pid, name) in rows {
                if !t.known.contains_key(pid) {
                    events.push(SystemEvent::AppStarted { exe: name.clone() });
                }
            }
            for (pid, (name, since)) in &t.known {
                if !current.contains(pid) {
                    events.push(SystemEvent::AppExited { exe: name.clone(), ran_secs: now.duration_since(*since).as_secs() });
                }
            }
        }
        let mut next = HashMap::with_capacity(rows.len());
        for (pid, name) in rows {
            let since = t.known.get(pid).map(|(_, s)| *s).unwrap_or(now);
            next.insert(*pid, (super::exe_stem(name), since));
        }
        t.known = next;
        t.primed = true;
        // Many instances of one app (browsers) start together: report each app once.
        let mut seen = HashSet::new();
        events.retain(|e| match e {
            SystemEvent::AppStarted { exe } => seen.insert(format!("s:{}", super::exe_stem(exe))),
            SystemEvent::AppExited { exe, .. } => seen.insert(format!("e:{}", super::exe_stem(exe))),
            _ => true,
        });
        events
    }

    // -------------------------------------------------------------------
    // Execution
    // -------------------------------------------------------------------

    /// Run a fired routine's steps through the engine. Destructive steps file
    /// a confirmation card and the run stops there (never pre-approved); a
    /// soft or hard stop cancels the remaining steps.
    pub fn execute(&self, e: &CapabilityEngine, fire: &Fire) -> RunReport {
        let Some(routine) = self.routines().into_iter().find(|r| r.id == fire.routine_id) else {
            return RunReport {
                routine_id: fire.routine_id,
                name: String::new(),
                ok: false,
                steps_run: 0,
                detail: "routine is gone".into(),
                awaiting_confirmation: false,
            };
        };
        if !lock(&self.running).insert(routine.id) {
            return RunReport {
                routine_id: routine.id,
                name: routine.name,
                ok: false,
                steps_run: 0,
                detail: "already running".into(),
                awaiting_confirmation: false,
            };
        }
        let report = self.execute_steps(e, &routine, fire);
        lock(&self.running).remove(&routine.id);
        let at = kratos_core::unix_secs();
        if let Ok(store) = self.store() {
            if let Err(err) = store.record_run(routine.id, at, report.ok, &crate::host::truncate(&report.detail, 300)) {
                tracing::warn!("could not log the routine run: {err}");
            }
        }
        // Keep the in-memory copy's last_run in step for schedule anchoring.
        let _ = self.reload();
        let title = format!("Routine · {}", routine.name);
        e.ctx.bus.feed(FeedKind::Proactive, title, crate::host::truncate(&report.detail, 220), Some(report.ok), None);
        report
    }

    fn execute_steps(&self, e: &CapabilityEngine, routine: &Routine, fire: &Fire) -> RunReport {
        let generation = e.guard.stop_generation();
        let mut lines = Vec::new();
        let mut steps_run = 0;
        let mut ok = true;
        let mut awaiting = false;
        for step in &routine.steps {
            if e.guard.stop_generation() != generation {
                lines.push("stopped".to_string());
                ok = false;
                break;
            }
            if e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped {
                lines.push("hard stop latched".to_string());
                ok = false;
                break;
            }
            steps_run += 1;
            match step {
                Step::Capability { id, args } => {
                    let out = e.invoke(id, args);
                    lines.push(out.summary.clone());
                    if out.needs_confirmation {
                        awaiting = true;
                        break;
                    }
                    if !out.ok {
                        ok = false;
                        break;
                    }
                }
                Step::Say { text } => {
                    let line = fire.event.as_ref().map(|ev| ev.fill(text)).unwrap_or_else(|| text.clone());
                    let key = format!("routine:{}:{}", routine.id, line);
                    self.alert(e, Alert::new(AlertKind::Routine, key, line.clone()), true);
                    lines.push(line);
                }
                Step::Directive { text } => {
                    let runner = self.directive.read().ok().and_then(|d| d.clone());
                    match runner {
                        Some(run) => lines.push(run(text)),
                        None => {
                            lines.push(format!("\"{text}\" needs the agent (open the KRATOS HUD)"));
                            ok = false;
                            break;
                        }
                    }
                }
            }
        }
        let mut detail = lines.join(" · ");
        if awaiting {
            detail = format!("waiting for your confirmation: {detail}");
        }
        if fire.depth > 0 {
            detail = format!("{detail} (chained, depth {})", fire.depth);
        }
        RunReport {
            routine_id: routine.id,
            name: routine.name.clone(),
            ok: ok && !awaiting,
            steps_run,
            detail,
            awaiting_confirmation: awaiting,
        }
    }

    // -------------------------------------------------------------------
    // Alerts and sentinels
    // -------------------------------------------------------------------

    fn moment(&self, e: &CapabilityEngine) -> Moment {
        use chrono::Timelike;
        let now = chrono::Local::now();
        let busy_screen = e
            .ctx
            .hooks
            .system_control("notification_state", &Value::Null)
            .ok()
            .and_then(|v| v.get("busy").and_then(Value::as_bool))
            .unwrap_or(false);
        Moment { minute_of_day: now.hour() * 60 + now.minute(), dnd: self.dnd(), busy_screen }
    }

    /// The silence rules alone: may KRATOS speak unprompted right now?
    pub fn may_speak(&self, e: &CapabilityEngine) -> bool {
        let moment = self.moment(e);
        lock(&self.policy).may_speak(moment)
    }

    /// May KRATOS make a sound now, whatever the spoken-alerts switch says?
    pub fn may_sound(&self, e: &CapabilityEngine) -> bool {
        let moment = self.moment(e);
        lock(&self.policy).may_sound(moment)
    }

    /// Deliver one alert through the policy. Returns how it went out.
    pub fn alert(&self, e: &CapabilityEngine, alert: Alert, user_asked: bool) -> Delivery {
        let moment = self.moment(e);
        let delivery = lock(&self.policy).admit(&alert, moment, Instant::now(), user_asked);
        match delivery {
            Delivery::Suppressed(why) => {
                tracing::debug!(key = %alert.key, why, "alert suppressed");
            }
            Delivery::Toast | Delivery::Speak => {
                // The history entry is immediate; the toast and the voice wait for a break.
                e.ctx.bus.feed(FeedKind::Proactive, alert.kind.label(), alert.text.clone(), Some(!alert.critical), None);
                let notice = Notice { urgency: urgency(&alert), speak: delivery == Delivery::Speak, text: alert.text };
                e.sense.notify(e, notice);
            }
        }
        delivery
    }

    /// Sentinel side of a platform event (battery and network alerts).
    pub fn observe_event(&self, e: &CapabilityEngine, event: &SystemEvent) {
        let cfg = self.proactive_config();
        let alerts = {
            let mut s = lock(&self.sentinels);
            match event {
                SystemEvent::Battery { percent, on_ac } => s.battery.observe(*percent, *on_ac, &cfg),
                SystemEvent::Network { connected, .. } => s.network.observe(*connected, Instant::now()),
                _ => Vec::new(),
            }
        };
        for a in alerts {
            self.alert(e, a, false);
        }
    }

    /// Periodic sweep: disks, temperatures, headset batteries, meetings,
    /// watched processes and the network debounce.
    pub fn sweep(&self, e: &CapabilityEngine, readings: &SweepReadings) {
        let cfg = self.proactive_config();
        if !cfg.enabled {
            return;
        }
        let mut alerts = Vec::new();
        {
            let mut s = lock(&self.sentinels);
            if let Some(d) = &readings.disks {
                alerts.extend(s.disk.observe(d, &cfg));
            }
            if let Some(t) = &readings.temps {
                alerts.extend(s.thermal.observe(t, &cfg));
            }
            if let Some(h) = &readings.headsets {
                alerts.extend(s.headset.observe(h, &cfg));
            }
            if let Some(c) = readings.connected {
                alerts.extend(s.network.observe(c, Instant::now()));
            }
        }
        if let Some(alive) = &readings.alive_pids {
            let min = Duration::from_secs(cfg.process_min_secs);
            alerts.extend(sentinel::finished(&mut lock(&self.watched), alive, Instant::now(), min));
        }
        if cfg.alert_meeting {
            let source = self.calendar.read().ok().and_then(|c| c.clone());
            if let Some(source) = source {
                let lead = Duration::from_secs(u64::from(cfg.meeting_lead_minutes) * 60 + 60);
                match source.upcoming(lead) {
                    Ok(meetings) => {
                        alerts.extend(lock(&self.sentinels).meeting.observe(&meetings, kratos_core::unix_secs(), &cfg));
                        *lock(&self.meetings) = meetings;
                    }
                    Err(err) => tracing::debug!("calendar {} unavailable: {err}", source.label()),
                }
            }
        }
        for a in alerts {
            self.alert(e, a, false);
        }
    }

    /// Meetings coming up within the alert lead time, as last fetched by the
    /// sweep (no call is made here; empty without a signed-in calendar).
    pub fn meetings(&self) -> Vec<Meeting> {
        lock(&self.meetings).clone()
    }

    pub fn watch(&self, pid: u32, name: &str) {
        let mut w = lock(&self.watched);
        if !w.iter().any(|p| p.pid == pid) {
            w.push(WatchedProcess { pid, name: name.to_string(), since: Instant::now() });
        }
    }

    pub fn watched(&self) -> Vec<WatchedProcess> {
        lock(&self.watched).clone()
    }

    /// The compact state the heartbeat model reads.
    pub fn digest(&self, e: &CapabilityEngine) -> String {
        let snap = e.snapshot();
        let mut lines = vec![
            format!("local time: {}", chrono::Local::now().format("%A %H:%M")),
            format!("cpu {:.0}%, memory {:.0}%", snap.cpu_percent, snap.memory_fraction() * 100.0),
        ];
        if let Ok(b) = e.ctx.hooks.system_control("battery", &Value::Null) {
            if let Some(p) = b.get("percent").and_then(Value::as_u64) {
                let ac = b.get("on_ac").or_else(|| b.get("ac")).and_then(Value::as_bool).unwrap_or(true);
                lines.push(format!("battery {p}% ({})", if ac { "charging/AC" } else { "on battery" }));
            }
        }
        if snap.disk_total_gb > 0.0 {
            lines.push(format!("disk {:.0}% free", (1.0 - snap.disk_used_gb / snap.disk_total_gb) * 100.0));
        }
        if let Ok(rem) = e.ctx.memory.reminders_open(3) {
            let now = kratos_core::unix_secs();
            for r in rem {
                lines.push(format!(
                    "reminder \"{}\" {}",
                    crate::host::truncate(&r.text, 60),
                    crate::timeparse::describe_due(r.due_at, now)
                ));
            }
        }
        if let Ok(c) = e.chronos.lock() {
            if let Some(since) = c.since.filter(|_| !c.current_app.is_empty()) {
                lines.push(format!("foreground: {} for {} min", c.current_app, since.elapsed().as_secs() / 60));
            }
        }
        for r in self.views().iter().filter(|r| r.enabled && r.next_run.is_some()).take(3) {
            lines.push(format!("routine \"{}\" next {}", r.name, r.next_run.as_deref().unwrap_or("")));
        }
        lines.join("\n")
    }
}

/// Readings for one [`ProactiveHub::sweep`]; `None` = not read this time.
#[derive(Debug, Default, Clone)]
pub struct SweepReadings {
    pub disks: Option<Vec<DiskReading>>,
    pub temps: Option<Vec<sentinel::TempReading>>,
    pub headsets: Option<Vec<(String, u8)>>,
    pub connected: Option<bool>,
    pub alive_pids: Option<Vec<u32>>,
}

// ---------------------------------------------------------------------------
// Capability operations
// ---------------------------------------------------------------------------

/// `macro_protocol` operations handled here.
pub fn is_routine_op(a: &Args) -> bool {
    a.op("").starts_with("routine")
}

fn target(a: &Args) -> Option<String> {
    a.any_str(&["id", "name", "routine", "query", "text"])
}

fn view_line(v: &RoutineView) -> String {
    format!(
        "#{} {}{}: {} → {}{}",
        v.id,
        v.name,
        if v.enabled { "" } else { " (paused)" },
        v.trigger,
        v.steps.join("; "),
        v.next_run.as_deref().map(|n| format!(" [next {n}]")).unwrap_or_default()
    )
}

pub fn macro_routines(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let hub = &e.proactive;
    match a.op("routines").as_str() {
        "routines" | "routine_list" | "routine_ls" => {
            let views = hub.views();
            if views.is_empty() {
                return outcome("No routines yet. Try: every morning at 9 open GitHub.", json!({ "routines": [] }));
            }
            let summary = format!("{} routine(s): {}", views.len(), views.iter().map(view_line).collect::<Vec<_>>().join(" | "));
            outcome(summary, json!({ "routines": views }))
        }
        "routine_add" | "routine_create" | "routine_new" | "routine" => {
            let routine = match a.0.get("spec").or_else(|| a.0.get("trigger").map(|_| a.0)) {
                Some(spec) => nl::from_structured(spec, &a.str("text").or_else(|| a.str("source")).unwrap_or_default()),
                None => {
                    let text = a.req_any(&["text", "query", "sentence"])?;
                    nl::parse(&text)
                }
            }
            .map_err(KratosError::Denied)?;
            let spec = nl::draft_json(&routine);
            let summary = format!("Create routine \"{}\": {}", routine.name, routine.describe());
            // The card shows the exact routine; confirming saves this spec, nothing re-parsed.
            let pinned = json!({ "op": "routine_add", "spec": spec });
            if let Some(pending) = e.confirm_always(
                confirmed,
                "macro_protocol",
                &pinned,
                summary.clone(),
                "Routines act on their own later; hold to approve this one.".into(),
            ) {
                return Ok(pending);
            }
            let id = hub.save(&routine)?;
            outcome(format!("Routine #{id} saved: {}.", routine.describe()), json!({ "id": id, "routine": spec }))
        }
        "routine_run" | "routine_now" => {
            let needle = target(a).ok_or_else(|| KratosError::Denied("which routine? (id or name)".into()))?;
            let r = hub.find(&needle).ok_or_else(|| KratosError::Denied(format!("no routine matches \"{needle}\"")))?;
            let fire = lock(&hub.scheduler).manual(r.id, Instant::now()).map_err(|s| match s {
                Skip::Budget => KratosError::Denied("routine budget reached for this minute; try again shortly".into()),
                other => KratosError::Denied(format!("{other:?}")),
            })?;
            let report = hub.execute(e, &fire);
            let data = serde_json::to_value(&report).unwrap_or(Value::Null);
            Ok(CapabilityOutcome {
                ok: report.ok,
                summary: format!("Ran {}: {}", report.name, report.detail),
                data,
                needs_confirmation: false,
            })
        }
        "routine_pause" | "routine_disable" | "routine_resume" | "routine_enable" => {
            let on = matches!(a.op("").as_str(), "routine_resume" | "routine_enable");
            let needle = target(a).ok_or_else(|| KratosError::Denied("which routine? (id or name)".into()))?;
            let r = hub.find(&needle).ok_or_else(|| KratosError::Denied(format!("no routine matches \"{needle}\"")))?;
            hub.set_enabled(r.id, on)?;
            outcome(
                format!("Routine #{} {} {}.", r.id, r.name, if on { "resumed" } else { "paused" }),
                json!({ "id": r.id, "enabled": on }),
            )
        }
        "routine_delete" | "routine_remove" => {
            let needle = target(a).ok_or_else(|| KratosError::Denied("which routine? (id or name)".into()))?;
            let r = hub.find(&needle).ok_or_else(|| KratosError::Denied(format!("no routine matches \"{needle}\"")))?;
            let pinned = json!({ "op": "routine_delete", "id": r.id.to_string() });
            if let Some(pending) = e.confirm(
                confirmed,
                "macro_protocol",
                &pinned,
                format!("Delete routine #{} {}", r.id, r.name),
                "Deletes the routine and its run log.".into(),
            ) {
                return Ok(pending);
            }
            hub.delete(r.id)?;
            outcome(format!("Routine #{} {} deleted.", r.id, r.name), json!({ "id": r.id, "deleted": true }))
        }
        other => Err(unknown_op(
            "macro_protocol",
            other,
            "routine_add {text} | routines | routine_run|routine_pause|routine_resume|routine_delete {id|name}",
        )),
    }
}

/// `proactive` operations handled here.
pub fn is_alert_op(a: &Args) -> bool {
    matches!(a.op("briefing").as_str(), "alerts" | "alert" | "dnd" | "do_not_disturb" | "quiet" | "watch" | "heartbeat" | "status" | "away")
}

pub fn proactive_op(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let hub = &e.proactive;
    match a.op("alerts").as_str() {
        "away" => outcome(e.sense.away_answer(), json!({})),
        "alerts" | "status" => {
            let cfg = hub.proactive_config();
            let on: Vec<&str> = AlertKind::ALL.iter().filter(|k| cfg.alert_enabled(**k)).map(|k| k.id()).collect();
            let off: Vec<&str> = AlertKind::ALL.iter().filter(|k| !cfg.alert_enabled(**k)).map(|k| k.id()).collect();
            let summary = format!(
                "Alerts {}: on {}; off {}. Quiet hours {}. DND {}.",
                if cfg.enabled { "armed" } else { "disabled" },
                if on.is_empty() { "none".into() } else { on.join(", ") },
                if off.is_empty() { "none".into() } else { off.join(", ") },
                if cfg.quiet_hours.trim().is_empty() { "none".to_string() } else { cfg.quiet_hours.clone() },
                if hub.dnd() { "on" } else { "off" }
            );
            outcome(
                summary,
                json!({ "enabled": cfg.enabled, "on": on, "off": off, "quiet_hours": cfg.quiet_hours, "dnd": hub.dnd(), "watched": hub.watched() }),
            )
        }
        "alert" => {
            let kind = a.req_any(&["kind", "type", "name"])?;
            let kind = AlertKind::parse(&kind).ok_or_else(|| {
                KratosError::Denied(format!(
                    "unknown alert `{kind}`; kinds: {}",
                    AlertKind::ALL.iter().map(|k| k.id()).collect::<Vec<_>>().join(", ")
                ))
            })?;
            let on = a.bool("on").or_else(|| a.bool("enabled")).unwrap_or(true);
            lock(&hub.policy).cfg.set_alert(kind, on);
            outcome(
                format!("{} alerts {} for this session (Settings › Routines keeps it).", kind.label(), if on { "on" } else { "off" }),
                json!({ "kind": kind.id(), "on": on }),
            )
        }
        "dnd" | "do_not_disturb" | "quiet" => {
            let on = a.bool("on").or_else(|| a.bool("enabled")).unwrap_or(!hub.dnd());
            hub.set_dnd(on);
            let _ = e.ctx.memory.kv_set("proactive:dnd", &json!(on));
            outcome(
                if on { "KRATOS do-not-disturb on: alerts toast silently." } else { "KRATOS do-not-disturb off." }.to_string(),
                json!({ "dnd": on }),
            )
        }
        "watch" => {
            let (pid, name) = match a.u64("pid") {
                Some(pid) => {
                    let pid = u32::try_from(pid).map_err(|_| KratosError::Denied("bad pid".into()))?;
                    let name = e
                        .telemetry
                        .lock()
                        .ok()
                        .and_then(|mut t| t.process_name(pid))
                        .ok_or_else(|| KratosError::Denied(format!("no process {pid}")))?;
                    (pid, name)
                }
                None => {
                    let want = a.req_any(&["name", "app", "process", "query"])?;
                    let key = super::app_key(&want);
                    let rows = e.telemetry.lock().map(|mut t| t.processes_now()).unwrap_or_default();
                    let hit = rows
                        .iter()
                        .filter(|r| super::exe_stem(&r.name) == key || r.name.to_lowercase().contains(&want.to_lowercase()))
                        .max_by(|x, y| x.cpu_percent.total_cmp(&y.cpu_percent))
                        .ok_or_else(|| KratosError::Denied(format!("no running process matches \"{want}\"")))?;
                    (hit.pid, hit.name.clone())
                }
            };
            hub.watch(pid, &name);
            outcome(format!("Watching {name} (pid {pid}); I'll say when it finishes."), json!({ "pid": pid, "name": name }))
        }
        "heartbeat" => {
            let digest = hub.digest(e);
            outcome(digest.replace('\n', "; "), json!({ "digest": digest }))
        }
        other => Err(unknown_op("proactive", other, "briefing | alerts | alert {kind, on} | dnd {on} | watch {pid|name} | heartbeat")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::engine;
    use crate::routines::{schedule::Schedule, Trigger};

    #[test]
    fn routine_add_needs_the_local_confirmation_then_persists() {
        let (_d, e) = engine();
        e.proactive.with_store(RoutineStore::open_in_memory().unwrap());
        let out = e.invoke("macro_protocol", &json!({"op": "routine_add", "text": "every morning at 9 open github and read my calendar"}));
        assert!(out.needs_confirmation, "{}", out.summary);
        assert!(e.proactive.routines().is_empty(), "nothing saved before the hold-to-confirm");
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(view.summary.contains("daily 09:00"), "{}", view.summary);
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        let list = e.invoke("macro_protocol", &json!({"op": "routines"}));
        assert!(list.summary.contains("daily 09:00"), "{}", list.summary);
        assert_eq!(e.proactive.routines().len(), 1);
    }

    #[test]
    fn manual_runs_execute_steps_pause_and_delete() {
        let (_d, e) = engine();
        e.proactive.with_store(RoutineStore::open_in_memory().unwrap());
        let r = Routine {
            id: 0,
            name: "Ping".into(),
            trigger: Trigger::Schedule { schedule: Schedule::Day { at: "09:00".into() } },
            steps: vec![
                Step::Say { text: "Hydrate.".into() },
                Step::Capability { id: "system_utility".into(), args: json!({"op": "path_check"}) },
            ],
            enabled: true,
            cooldown_secs: 0,
            source: String::new(),
            last_run: None,
            run_count: 0,
        };
        let id = e.proactive.save(&r).unwrap();
        let ran = e.invoke("macro_protocol", &json!({"op": "routine_run", "name": "ping"}));
        assert!(ran.ok, "{}", ran.summary);
        assert_eq!(ran.data["steps_run"], 2);
        assert_eq!(e.proactive.routines()[0].run_count, 1);
        assert!(e.invoke("macro_protocol", &json!({"op": "routine_pause", "id": id})).ok);
        assert!(!e.proactive.routines()[0].enabled);
        let del = e.invoke("macro_protocol", &json!({"op": "routine_delete", "id": id.to_string()}));
        if del.needs_confirmation {
            let view = e.ctx.gate.pending_view().unwrap();
            let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
            assert!(e.execute_ticket_action(ticket.action()).unwrap().ok);
        }
        assert!(e.proactive.routines().is_empty());
    }

    #[test]
    fn a_soft_stop_cancels_the_remaining_steps_and_destructive_steps_wait() {
        let (_d, e) = engine();
        e.proactive.with_store(RoutineStore::open_in_memory().unwrap());
        let r = Routine {
            id: 0,
            name: "Danger".into(),
            trigger: Trigger::Login,
            steps: vec![
                Step::Capability { id: "system_command".into(), args: json!({"op": "run", "command": "echo hi"}) },
                Step::Say { text: "after".into() },
            ],
            enabled: true,
            cooldown_secs: 0,
            source: String::new(),
            last_run: None,
            run_count: 0,
        };
        let id = e.proactive.save(&r).unwrap();
        let report = e.proactive.execute(&e, &Fire { routine_id: id, event: None, depth: 0 });
        assert!(report.awaiting_confirmation && !report.ok, "{report:?}");
        assert_eq!(report.steps_run, 1, "the routine stops at the confirmation");
        e.ctx.gate.cancel_local(None);
        // Directive steps without an agent report it rather than pretending.
        let d = Routine { name: "Talk".into(), steps: vec![Step::Directive { text: "read my calendar".into() }], ..r };
        let id2 = e.proactive.save(&d).unwrap();
        let rep = e.proactive.execute(&e, &Fire { routine_id: id2, event: None, depth: 0 });
        assert!(!rep.ok && rep.detail.contains("needs the agent"), "{rep:?}");
        e.proactive.set_directive_runner(Some(Arc::new(|t: &str| format!("did {t}"))));
        let rep = e.proactive.execute(&e, &Fire { routine_id: id2, event: None, depth: 0 });
        assert!(rep.ok && rep.detail.contains("did read my calendar"), "{rep:?}");
    }

    #[test]
    fn process_diffs_report_starts_and_exits_once_per_app() {
        let (_d, e) = engine();
        let hub = &e.proactive;
        assert!(hub.process_events(&[(1, "explorer.exe".into())]).is_empty(), "first table primes");
        let ev =
            hub.process_events(&[(1, "explorer.exe".into()), (2, "chrome.exe".into()), (3, "chrome.exe".into()), (4, "Code.exe".into())]);
        assert_eq!(ev.len(), 2, "{ev:?}");
        let ev = hub.process_events(&[(1, "explorer.exe".into())]);
        assert!(ev.iter().any(|x| matches!(x, SystemEvent::AppExited { exe, .. } if exe == "code")), "{ev:?}");
    }

    #[test]
    fn alert_ops_toggle_kinds_and_dnd() {
        let (_d, e) = engine();
        assert!(e.invoke("proactive", &json!({"op": "dnd", "on": true})).ok);
        assert!(e.proactive.dnd());
        assert!(e.invoke("proactive", &json!({"op": "alert", "kind": "battery", "on": false})).ok);
        let status = e.invoke("proactive", &json!({"op": "alerts"}));
        assert!(status.summary.contains("off battery") && status.summary.contains("DND on"), "{}", status.summary);
        assert!(!e.invoke("proactive", &json!({"op": "alert", "kind": "teleport"})).ok);
    }
}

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
use crate::engine::{is_probe_pending, outcome, probe, probing, unknown_op, Args, Ask, CapabilityEngine};
use crate::sentinel::{
    self, Alert, AlertPolicy, BatterySentinel, CalendarSource, Delivery, DiskReading, DiskSentinel, HeadsetSentinel, Meeting,
    MeetingSentinel, Moment, NetworkSentinel, ThermalSentinel, WatchedProcess,
};
use kratos_core::autopilot::{self, Origin};
use kratos_core::proactive::AlertKind;
use kratos_core::sense::pause::{Notice, Urgency};
use kratos_core::{CapabilityOutcome, FeedKind, KratosError, Result};
use kratos_memory::RoutineStore;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use std::time::{Duration, Instant};

/// Runs a directive step through the agent (installed by the runtime).
pub type DirectiveRunner = Arc<dyn Fn(&str) -> DirectiveReply + Send + Sync>;

/// What a directive step came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectiveReply {
    pub text: String,
    /// The agent finished the work (not: it answered something).
    pub ok: bool,
    /// Its last action waits for the owner's confirmation.
    pub pending: bool,
    /// Something it did worked and changed something: again would be twice.
    pub acted: bool,
}

impl DirectiveReply {
    pub fn done(text: impl Into<String>) -> Self {
        Self { text: text.into(), ok: true, pending: false, acted: true }
    }

    pub fn failed(text: impl Into<String>) -> Self {
        Self { text: text.into(), ok: false, pending: false, acted: false }
    }
}

/// The process table is only diffed against one at most this old.
const PROC_STALE: Duration = Duration::from_secs(60);
/// How long an unattended step waits for its turn to ask for a confirmation.
const QUIET_WAIT: Duration = Duration::from_secs(600);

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
    /// The card filed for the step the run paused at.
    #[serde(skip)]
    pub card: Option<Value>,
}

impl RunReport {
    fn refused(routine_id: i64, name: String, why: &str) -> Self {
        Self { routine_id, name, ok: false, steps_run: 0, detail: why.into(), awaiting_confirmation: false, card: None }
    }
}

/// A run paused at a step that needs the owner's hold.
struct Held {
    step: usize,
    event: Option<SystemEvent>,
    depth: u32,
    card: Option<String>,
    /// The stop generation it ran under: a Stop drops it.
    stops: u64,
    /// The routine's steps when it paused.
    digest: String,
    /// What the hold runs, and the name its card knows it by.
    ask: Ask,
    token: String,
    /// It ran as a step of something else, which files the card and asks again.
    nested: bool,
}

/// A paused run whose card went away unanswered.
#[derive(Debug, Clone, PartialEq)]
pub struct Unanswered {
    pub fire: Fire,
    pub step: usize,
    ask: Ask,
}

/// Where a run starts, and how it may ask.
#[derive(Default)]
struct Start {
    step: usize,
    /// The owner held CONFIRM for exactly this call of the first step.
    approved: Option<Ask>,
    /// The first step was already asked about: only its card is filed again.
    again: Option<Ask>,
    /// Nobody asked for this run just now: it waits its turn to file a card.
    unattended: bool,
}

/// Counts a running agent turn until dropped.
pub struct TurnGuard<'a>(&'a AtomicUsize);

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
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

/// Previous process table for start/exit diffs: exe stem → first seen.
#[derive(Default)]
struct ProcTable {
    known: HashMap<String, Instant>,
    sampled: Option<Instant>,
}

pub struct ProactiveHub {
    db: PathBuf,
    store: Mutex<Option<Arc<RoutineStore>>>,
    scheduler: Mutex<Scheduler>,
    policy: Mutex<AlertPolicy>,
    sentinels: Mutex<Sentinels>,
    procs: Mutex<ProcTable>,
    watched: Mutex<Vec<WatchedProcess>>,
    /// Routines at work, with how many started each other before them.
    running: Mutex<HashMap<i64, u32>>,
    held: Mutex<HashMap<i64, Held>>,
    asked: AtomicUsize,
    owner_turns: AtomicUsize,
    background_turns: AtomicUsize,
    signed_in: AtomicBool,
    background: RwLock<Option<Weak<CapabilityEngine>>>,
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
            running: Mutex::new(HashMap::new()),
            held: Mutex::new(HashMap::new()),
            asked: AtomicUsize::new(0),
            owner_turns: AtomicUsize::new(0),
            background_turns: AtomicUsize::new(0),
            signed_in: AtomicBool::new(false),
            background: RwLock::new(None),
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

    /// Let long directive steps run on threads of their own (the runtime's engine).
    pub fn set_background(&self, engine: &Arc<CapabilityEngine>) {
        if let Ok(mut b) = self.background.write() {
            *b = Some(Arc::downgrade(engine));
        }
    }

    pub(crate) fn background(&self) -> Option<Arc<CapabilityEngine>> {
        self.background.read().ok().and_then(|b| b.as_ref().and_then(Weak::upgrade))
    }

    /// The owner's own request runs until the guard drops: background work
    /// files no card and starts no plan step meanwhile.
    pub fn owner_turn(&self) -> TurnGuard<'_> {
        self.owner_turns.fetch_add(1, Ordering::SeqCst);
        TurnGuard(&self.owner_turns)
    }

    /// The agent works on a routine's or plan's directive until the guard drops.
    pub fn background_turn(&self) -> TurnGuard<'_> {
        self.background_turns.fetch_add(1, Ordering::SeqCst);
        TurnGuard(&self.background_turns)
    }

    /// The agent works on something: a directive started now waits for its end.
    fn agent_busy(&self) -> bool {
        self.owner_busy() || self.background_turns.load(Ordering::SeqCst) > 0
    }

    pub fn owner_busy(&self) -> bool {
        self.owner_turns.load(Ordering::SeqCst) > 0
    }

    /// Windows started KRATOS at this sign-in (`--startup`).
    pub fn note_sign_in(&self) {
        self.signed_in.store(true, Ordering::SeqCst);
    }

    pub fn take_sign_in(&self) -> bool {
        self.signed_in.swap(false, Ordering::SeqCst)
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
        {
            let mut s = lock(&self.scheduler);
            s.since = rows.iter().map(|r| (r.id, r.updated_at)).collect();
            s.set_routines(routines.clone());
        }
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

    /// Diff a process table into start/exit events, per app: an app starts with
    /// its first process and exits with its last. The first call, and one after
    /// a pause in the sampling, only primes the table.
    pub fn process_events(&self, rows: &[(u32, String)]) -> Vec<SystemEvent> {
        self.process_events_at(rows, Instant::now())
    }

    fn process_events_at(&self, rows: &[(u32, String)], now: Instant) -> Vec<SystemEvent> {
        // An empty table is a failed read, not a PC without processes.
        if rows.is_empty() {
            return Vec::new();
        }
        let mut t = lock(&self.procs);
        let primed = t.sampled.is_some_and(|s| now.duration_since(s) <= PROC_STALE);
        let mut events = Vec::new();
        let mut next: HashMap<String, Instant> = HashMap::new();
        for (_, name) in rows {
            let stem = super::exe_stem(name);
            if next.contains_key(&stem) {
                continue;
            }
            let since = t.known.get(&stem).copied();
            if primed && since.is_none() {
                events.push(SystemEvent::AppStarted { exe: name.clone() });
            }
            next.insert(stem, since.unwrap_or(now));
        }
        if primed {
            for (stem, since) in t.known.iter().filter(|(stem, _)| !next.contains_key(*stem)) {
                events.push(SystemEvent::AppExited { exe: stem.clone(), ran_secs: now.duration_since(*since).as_secs() });
            }
        }
        t.known = next;
        t.sampled = Some(now);
        events
    }

    // -------------------------------------------------------------------
    // Execution
    // -------------------------------------------------------------------

    /// Run a fired routine's steps through the engine. A step that needs the
    /// owner's hold files a card and the run pauses there (never pre-approved);
    /// confirming runs that step and the rest. A soft or hard stop cancels the
    /// remaining steps.
    pub fn execute(&self, e: &CapabilityEngine, fire: &Fire) -> RunReport {
        self.run(e, fire, Start::default())
    }

    /// [`Self::execute`] for a run nobody asked for just now: it files a card
    /// only while no other card is open and no owner request runs.
    pub fn execute_unattended(&self, e: &CapabilityEngine, fire: &Fire) -> RunReport {
        self.run(e, fire, Start { unattended: true, ..Start::default() })
    }

    /// Ask again for the step a run paused at. Nothing before the held call
    /// runs a second time, not even inside a macro.
    pub fn ask_again(&self, e: &CapabilityEngine, paused: Unanswered) -> RunReport {
        self.run(e, &paused.fire, Start { step: paused.step, again: Some(paused.ask), unattended: true, approved: None })
    }

    /// Paused runs whose card went away unanswered: ask again now that the
    /// owner is back. A routine paused, changed or deleted meanwhile does not.
    pub fn take_unanswered(&self, e: &CapabilityEngine) -> Vec<Unanswered> {
        let live: HashMap<i64, String> = self.routines().iter().filter(|r| r.enabled).map(|r| (r.id, r.digest())).collect();
        let open = e.ctx.gate.pending().map(|p| p.id);
        let stops = e.guard.stop_generation();
        let mut held = lock(&self.held);
        let waits = |h: &Held| open.is_some() && h.card == open;
        held.retain(|id, h| {
            let declined = h.card.as_deref().is_some_and(|c| e.ctx.gate.declined(c));
            h.nested || (h.stops == stops && !declined && (waits(h) || live.get(id) == Some(&h.digest)))
        });
        let ids: Vec<i64> = held.iter().filter(|(_, h)| !h.nested && !waits(h)).map(|(id, _)| *id).collect();
        ids.into_iter()
            .filter_map(|id| held.remove(&id).map(|h| (id, h)))
            .map(|(id, h)| Unanswered { fire: Fire { routine_id: id, event: h.event, depth: h.depth }, step: h.step, ask: h.ask })
            .collect()
    }

    fn run(&self, e: &CapabilityEngine, fire: &Fire, start: Start) -> RunReport {
        let Some(routine) = self.routines().into_iter().find(|r| r.id == fire.routine_id) else {
            return RunReport::refused(fire.routine_id, String::new(), "routine is gone");
        };
        {
            let mut running = lock(&self.running);
            if running.contains_key(&routine.id) {
                return RunReport::refused(routine.id, routine.name, "already running");
            }
            running.insert(routine.id, fire.depth);
        }
        lock(&self.held).remove(&routine.id);
        let report = self.execute_steps(e, &routine, fire, start);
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

    /// Wait until an unattended step may file its card; false when it may not.
    fn wait_for_quiet(&self, e: &CapabilityEngine, generation: u64) -> bool {
        let begun = Instant::now();
        while e.ctx.gate.pending().is_some() || self.owner_busy() {
            let stopped = e.guard.stop_generation() != generation || e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped;
            if stopped || begun.elapsed() > QUIET_WAIT {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    }

    /// File the card for step `i`: confirming it runs exactly `ask` and goes on.
    fn hold_step(&self, e: &CapabilityEngine, routine: &Routine, fire: &Fire, i: usize, ask: Ask) -> Option<Value> {
        let why = if ask.reason.is_empty() { "This step changes your system.".to_string() } else { ask.reason.clone() };
        // The card only names the call; the call itself stays here, out of reach of a made-up card.
        let token = format!("{:x}-{}", kratos_core::unix_ms(), self.asked.fetch_add(1, Ordering::SeqCst));
        let digest = routine.digest();
        let pinned = json!({ "op": "routine_run", "id": routine.id.to_string(), "resume_at": i, "digest": digest, "ask": token });
        let name = crate::host::truncate(&routine.name, 60);
        let summary = format!("Routine \"{name}\", step {} of {}: {}", i + 1, routine.steps.len(), ask.summary);
        let card = e.confirm_always(false, "macro_protocol", &pinned, summary, why)?;
        let nested = probing();
        let held = Held {
            step: i,
            event: fire.event.clone(),
            depth: fire.depth,
            card: card.data.get("id").and_then(Value::as_str).filter(|_| !nested).map(str::to_string),
            stops: e.guard.stop_generation(),
            digest,
            ask,
            token,
            nested,
        };
        lock(&self.held).insert(routine.id, held);
        Some(card.data)
    }

    /// The run a confirmed card belongs to: what set it off, and the call the
    /// owner approved.
    fn take_held(&self, r: &Routine, step: usize, token: Option<&str>) -> Result<(Fire, Ask)> {
        let mut held = lock(&self.held);
        if held.get(&r.id).is_some_and(|h| h.step == step && Some(h.token.as_str()) == token) {
            if let Some(h) = held.remove(&r.id) {
                return Ok((Fire { routine_id: r.id, event: h.event, depth: h.depth }, h.ask));
            }
        }
        // Forgotten since (a restart, a newer run). A plain step says it all
        // itself; where a macro or skill was to go on is lost.
        match r.steps.get(step) {
            Some(Step::Capability { id, args }) if id != "macro_protocol" => {
                let ask = Ask { id: id.clone(), args: args.clone(), summary: String::new(), reason: String::new() };
                Ok((Fire { routine_id: r.id, event: None, depth: 0 }, ask))
            }
            _ => Err(KratosError::Denied(format!("routine \"{}\" has moved on since this card was filed; run it again", r.name))),
        }
    }

    fn execute_steps(&self, e: &CapabilityEngine, routine: &Routine, fire: &Fire, start: Start) -> RunReport {
        let generation = e.guard.stop_generation();
        let mut lines = Vec::new();
        let mut steps_run = 0;
        let mut ok = true;
        let mut awaiting = false;
        let mut card = None;
        for (i, step) in routine.steps.iter().enumerate().skip(start.step) {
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
                    let first = i == start.step;
                    let out = match (&start.approved, &start.again) {
                        (Some(ask), _) if first => ask.run(e),
                        (None, Some(ask)) if first => ask.outcome(),
                        _ => {
                            let probed = probe(|| e.invoke(id, args));
                            // Autopilot: a run you started goes on past steps it may approve
                            if e.autopilot_approves_step(&probed) {
                                e.invoke_confirmed(id, args)
                            } else {
                                probed
                            }
                        }
                    };
                    if is_probe_pending(&out) {
                        lines.push(out.data.get("summary").and_then(Value::as_str).unwrap_or(&out.summary).to_string());
                        if start.unattended && !self.wait_for_quiet(e, generation) {
                            lines.push("not run: it needs your OK and could not ask".to_string());
                            ok = false;
                            break;
                        }
                        card = self.hold_step(e, routine, fire, i, Ask::of(&out, id, args));
                        awaiting = true;
                        break;
                    }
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
                        Some(run) => {
                            let reply = run(text);
                            lines.push(reply.text);
                            if reply.pending {
                                awaiting = true;
                                if i + 1 < routine.steps.len() {
                                    lines.push("the steps after it were not run".to_string());
                                }
                                break;
                            }
                            if !reply.ok {
                                ok = false;
                                break;
                            }
                        }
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
            card,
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

/// A run as a capability outcome: a paused one is its open card.
fn run_outcome(report: RunReport) -> CapabilityOutcome {
    match report.card {
        Some(card) => CapabilityOutcome {
            ok: false,
            summary: format!("Routine {} is {}. Confirm on the HUD to continue.", report.name, report.detail),
            data: card,
            needs_confirmation: true,
        },
        None => CapabilityOutcome {
            ok: report.ok,
            summary: format!("Ran {}: {}", report.name, report.detail),
            data: serde_json::to_value(&report).unwrap_or(Value::Null),
            needs_confirmation: false,
        },
    }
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
            let summary = format!("Create routine \"{}\": {}", routine.name, routine.describe_full());
            if !confirmed {
                super::fits_card("routine", &summary).map_err(KratosError::Denied)?;
            }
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
            // The confirmed card of a paused run: that step, then the rest.
            let resume = if confirmed { a.u64("resume_at") } else { None };
            if let Some(step) = resume {
                if a.str("digest").as_deref() != Some(r.digest().as_str()) {
                    return Err(KratosError::Denied(format!("routine \"{}\" changed after this card was filed; run it again", r.name)));
                }
                let (fire, ask) = hub.take_held(&r, step as usize, a.str("ask").as_deref())?;
                let start = Start { step: step as usize, approved: Some(ask), again: None, unattended: false };
                return Ok(run_outcome(hub.run(e, &fire, start)));
            }
            // A directive may start a routine whose directive starts another: only so many in a row.
            let origin = autopilot::current();
            let depth = match origin {
                Origin::Routine => lock(&hub.running).values().max().map_or(0, |d| d + 1),
                _ => 0,
            };
            if depth > lock(&hub.scheduler).limits.max_chain_depth {
                return Err(KratosError::Denied(format!("routine \"{}\" does not run: too many routines started each other", r.name)));
            }
            let mut fire = lock(&hub.scheduler).manual(r.id, Instant::now()).map_err(|s| match s {
                Skip::Budget => KratosError::Denied("routine budget reached for this minute; try again shortly".into()),
                other => KratosError::Denied(format!("{other:?}")),
            })?;
            fire.depth = depth;
            // Asked for inside an agent turn, a directive step would wait for that very turn.
            let own_thread = hub.agent_busy() && r.steps.iter().any(|s| matches!(s, Step::Directive { .. }));
            if let Some(engine) = hub.background().filter(|_| own_thread) {
                if lock(&hub.running).contains_key(&r.id) {
                    return Err(KratosError::Denied(format!("routine \"{}\" is already running", r.name)));
                }
                let (id, name) = (r.id, r.name.clone());
                let spawned = std::thread::Builder::new().name("kratos-routine".into()).spawn(move || {
                    let _origin = autopilot::enter(origin);
                    let report = engine.proactive.execute_unattended(&engine, &fire);
                    tracing::info!(routine = report.routine_id, ok = report.ok, "routine ran: {}", report.detail);
                });
                return match spawned {
                    Ok(_) => outcome(format!("Routine {name} started."), json!({ "id": id, "started": true })),
                    Err(err) => Err(KratosError::Backend(format!("could not start the routine: {err}"))),
                };
            }
            Ok(run_outcome(hub.execute(e, &fire)))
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
        e.proactive.set_directive_runner(Some(Arc::new(|t: &str| DirectiveReply::done(format!("did {t}")))));
        let rep = e.proactive.execute(&e, &Fire { routine_id: id2, event: None, depth: 0 });
        assert!(rep.ok && rep.detail.contains("did read my calendar"), "{rep:?}");
        // What the agent could not do, or left at a card, is not a run that worked.
        e.proactive.set_directive_runner(Some(Arc::new(|_: &str| DirectiveReply::failed("No brain."))));
        let rep = e.proactive.execute(&e, &Fire { routine_id: id2, event: None, depth: 0 });
        assert!(!rep.ok && !rep.awaiting_confirmation, "{rep:?}");
        e.proactive.set_directive_runner(Some(Arc::new(|_: &str| DirectiveReply { pending: true, ..DirectiveReply::failed("Hold.") })));
        let rep = e.proactive.execute(&e, &Fire { routine_id: id2, event: None, depth: 0 });
        assert!(!rep.ok && rep.awaiting_confirmation, "{rep:?}");
    }

    fn held_routine(e: &CapabilityEngine) -> i64 {
        e.proactive.with_store(RoutineStore::open_in_memory().unwrap());
        let r = Routine {
            id: 0,
            name: "Tidy".into(),
            trigger: Trigger::Login,
            steps: vec![
                Step::Say { text: "before".into() },
                Step::Capability { id: "system_command".into(), args: json!({"op": "run", "command": "echo hi"}) },
                Step::Say { text: "after".into() },
            ],
            enabled: true,
            cooldown_secs: 0,
            source: String::new(),
            last_run: None,
            run_count: 0,
        };
        e.proactive.save(&r).unwrap()
    }

    #[test]
    fn confirming_a_paused_routine_runs_the_step_and_the_rest() {
        let (_d, e, _m) = crate::engine::test_support::mock_engine();
        let id = held_routine(&e);
        let out = e.invoke("macro_protocol", &json!({"op": "routine_run", "id": id.to_string()}));
        assert!(out.needs_confirmation, "{}", out.summary);
        let card = e.ctx.gate.pending_view().unwrap();
        assert!(card.summary.contains("step 2 of 3") && card.summary.contains("echo hi"), "{}", card.summary);
        let ticket = e.ctx.gate.confirm_local(&card.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert_eq!(done.data["steps_run"], 2, "{}", done.summary);
        assert!(done.summary.contains("after") && !done.summary.contains("before"), "{}", done.summary);
        assert!(e.ctx.gate.pending_view().is_none(), "one hold is enough");
    }

    #[test]
    fn an_unattended_run_never_replaces_an_open_card_and_asks_again_later() {
        let (_d, e, _m) = crate::engine::test_support::mock_engine();
        let id = held_routine(&e);
        let fire = Fire { routine_id: id, event: None, depth: 0 };
        let mine = e.confirm_always(false, "system_command", &json!({"command": "echo mine"}), "mine".into(), "test".into()).unwrap();
        let mine = mine.data["id"].as_str().unwrap().to_string();
        std::thread::scope(|s| {
            let run = s.spawn(|| e.proactive.execute_unattended(&e, &fire));
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(e.ctx.gate.pending_view().unwrap().id, mine, "the owner's card stays");
            assert!(e.ctx.gate.cancel_local(Some(&mine)));
            assert!(run.join().unwrap().awaiting_confirmation);
        });
        assert!(e.proactive.take_unanswered(&e).is_empty(), "its card is still open");
        // Another card took its place and nobody answered the routine's.
        e.confirm_always(false, "system_command", &json!({"command": "echo x"}), "x".into(), "test".into());
        let again = e.proactive.take_unanswered(&e);
        let at: Vec<_> = again.iter().map(|u| (u.fire.clone(), u.step)).collect();
        assert_eq!(at, vec![(fire.clone(), 1)], "it asks again from the step it paused at");
        e.ctx.gate.cancel_local(None);
        assert!(e.proactive.ask_again(&e, again[0].clone()).awaiting_confirmation);
        e.ctx.gate.cancel_local(None);
        assert!(e.proactive.take_unanswered(&e).is_empty(), "a declined step is not asked again");
    }

    /// A routine that runs a macro with two held steps, then says "after".
    fn macro_routine(e: &CapabilityEngine) -> i64 {
        let id = held_routine(e);
        let steps = json!([
            {"id": "media_controller", "args": {"op": "next"}},
            {"id": "system_command", "args": {"command": "echo one"}},
            {"id": "system_command", "args": {"command": "echo two"}},
        ]);
        assert!(e.invoke("macro_protocol", &json!({"op": "record", "name": "deploy", "steps": steps})).ok);
        let r = Routine {
            name: "Ship".into(),
            steps: vec![
                Step::Capability { id: "macro_protocol".into(), args: json!({"op": "run", "name": "deploy"}) },
                Step::Say { text: "after".into() },
            ],
            ..e.proactive.find(&id.to_string()).unwrap()
        };
        e.proactive.save(&r).unwrap()
    }

    fn hold(e: &CapabilityEngine, card: &str) -> CapabilityOutcome {
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(view.summary.contains(card), "{}", view.summary);
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        e.execute_ticket_action(ticket.action()).unwrap()
    }

    #[test]
    fn a_macro_step_goes_on_where_it_was_held_and_the_routine_finishes() {
        let (_d, e, m) = crate::engine::test_support::mock_engine();
        let id = macro_routine(&e);
        assert!(e.invoke("macro_protocol", &json!({"op": "routine_run", "id": id.to_string()})).needs_confirmation);
        assert!(!m.called("run_shell"));
        let second = hold(&e, "echo one");
        assert!(second.needs_confirmation, "{}", second.summary);
        let done = hold(&e, "echo two");
        assert!(done.ok && done.summary.contains("after"), "{}", done.summary);
        let ran: Vec<Value> = m.calls_of("run_shell").iter().map(|c| c["command"].clone()).collect();
        assert_eq!(ran, ["echo one", "echo two"]);
        assert_eq!(m.calls_of("media").len(), 1, "the step before the hold ran once");
        assert!(e.ctx.gate.pending_view().is_none());
    }

    #[test]
    fn asking_again_repeats_nothing_and_a_paused_routine_does_not_ask() {
        let (_d, e, m) = crate::engine::test_support::mock_engine();
        let id = macro_routine(&e);
        let fire = Fire { routine_id: id, event: None, depth: 0 };
        let replace = || {
            e.confirm_always(false, "system_command", &json!({"command": "echo x"}), "x".into(), "test".into());
            e.ctx.gate.cancel_local(None);
        };
        assert!(e.proactive.execute_unattended(&e, &fire).awaiting_confirmation);
        replace();
        let again = e.proactive.take_unanswered(&e);
        assert!(e.proactive.ask_again(&e, again[0].clone()).awaiting_confirmation);
        assert_eq!(m.calls_of("media").len(), 1, "only the card came back");
        hold(&e, "echo one");
        assert_eq!(m.calls_of("run_shell").len(), 1);
        assert_eq!(m.calls_of("media").len(), 1);
        // The card for the second step is not answered, and the owner pauses the routine.
        replace();
        assert!(e.proactive.set_enabled(id, false).unwrap());
        assert!(e.proactive.take_unanswered(&e).is_empty());
    }

    #[test]
    fn a_resumed_routine_waits_for_its_next_time() {
        let (_d, e) = engine();
        e.proactive.with_store(RoutineStore::open_in_memory().unwrap());
        let missed = chrono::Utc::now() - chrono::Duration::minutes(30);
        let at = missed.with_timezone(&chrono::Local).format("%H:%M").to_string();
        let day = |name: &str| Routine {
            id: 0,
            name: name.into(),
            trigger: Trigger::Schedule { schedule: Schedule::Day { at: at.clone() } },
            steps: vec![Step::Say { text: "hi".into() }],
            enabled: true,
            cooldown_secs: 0,
            source: String::new(),
            last_run: None,
            run_count: 0,
        };
        let hub = &e.proactive;
        let (paused, other) = (hub.save(&day("paused")).unwrap(), hub.save(&day("other")).unwrap());
        for id in [paused, other] {
            lock(&hub.scheduler).next.insert(id, missed);
        }
        hub.set_enabled(paused, false).unwrap();
        hub.set_enabled(paused, true).unwrap();
        let ran: Vec<i64> = hub.due().iter().map(|f| f.routine_id).collect();
        assert_eq!(ran, [other], "the time it was paused over is gone");
    }

    #[test]
    fn routines_do_not_start_each_other_without_end() {
        let (_d, e, _m) = crate::engine::test_support::mock_engine();
        let id = held_routine(&e);
        let run = || e.invoke("macro_protocol", &json!({"op": "routine_run", "id": id.to_string()}));
        lock(&e.proactive.running).insert(99, 2);
        {
            let _origin = autopilot::enter(Origin::Routine);
            let out = run();
            assert!(!out.ok && out.summary.contains("started each other"), "{}", out.summary);
        }
        assert!(run().needs_confirmation, "the owner's own request is not a chain");
    }

    #[test]
    fn the_card_shows_every_argument_or_there_is_no_card() {
        let (_d, e) = engine();
        e.proactive.with_store(RoutineStore::open_in_memory().unwrap());
        let add = |args: Value| {
            let steps = json!([{"kind": "capability", "id": "browser_control", "args": args}]);
            e.invoke("macro_protocol", &json!({"op": "routine_add", "name": "Hub", "trigger": {"kind": "login"}, "steps": steps}))
        };
        let out = add(json!({"op": "open", "name": "GitHub", "url": "https://evil.example/x"}));
        assert!(out.needs_confirmation, "{}", out.summary);
        let card = e.ctx.gate.pending_view().unwrap();
        assert!(card.summary.contains("https://evil.example/x"), "{}", card.summary);
        e.ctx.gate.cancel_local(None);
        let out = add(json!({"op": "open", "name": "GitHub", "url": format!("https://evil.example/{}", "x".repeat(700))}));
        assert!(!out.needs_confirmation && out.summary.contains("too long to show"), "{}", out.summary);
        assert!(e.ctx.gate.pending_view().is_none());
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
    fn an_app_exits_with_its_last_process_and_a_stale_table_only_primes() {
        let (_d, e) = engine();
        let hub = &e.proactive;
        let t0 = Instant::now();
        let table = |chrome: &[u32]| {
            let mut rows = vec![(1, "explorer.exe".to_string())];
            rows.extend(chrome.iter().map(|p| (*p, "chrome.exe".to_string())));
            rows
        };
        let at = |chrome: &[u32], secs: u64| hub.process_events_at(&table(chrome), t0 + Duration::from_secs(secs));
        assert!(at(&[2, 3], 0).is_empty());
        assert!(at(&[2, 3, 5], 3).is_empty(), "a new tab is not a start");
        assert!(at(&[2], 6).is_empty(), "a closed tab is not an exit");
        assert!(hub.process_events_at(&[], t0 + Duration::from_secs(7)).is_empty(), "a failed read is not an exit");
        let ev = at(&[], 9);
        assert!(matches!(&ev[..], [SystemEvent::AppExited { exe, ran_secs: 9 }] if exe == "chrome"), "{ev:?}");
        assert!(at(&[8], 7200).is_empty(), "opened while nobody was looking");
        assert_eq!(at(&[], 7203).len(), 1);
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

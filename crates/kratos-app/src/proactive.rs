//! The proactive worker: routines, sentinels and the judgment heartbeat.
//!
//! One `kratos-proactive` thread (started with the HUD session) wires the
//! platform event sources to [`kratos_actions::routines::ProactiveHub`]:
//!
//! - platform events (session, power, devices, foreground, network, idle,
//!   watched folders) feed the routine scheduler and the battery / network
//!   sentinels;
//! - a 1 s clock runs scheduled routines, diffs the process table (only while
//!   app routines or watched processes exist), and paces the sweeps: disks
//!   every 10 min, temperatures every minute, headset batteries every 10 min,
//!   meetings every minute;
//! - the heartbeat makes one cheap model call over a state digest every
//!   `[proactive].heartbeat_minutes` (off without a language model).
//!
//! Fired routines run on their own short-lived threads through the
//! capability engine, so guards, stop words and confirmations all apply.
//! Long-task plans run on their own `kratos-plans` worker ([`run_plans`]).

use crate::platform;
use crate::runtime::KratosRuntime;
use kratos_actions::routines::hub::{DirectiveReply, ProactiveHub, RunReport, SweepReadings};
use kratos_actions::routines::{Fire, SystemEvent};
use kratos_actions::sentinel::{self, Alert, DiskReading};
use kratos_actions::{Brain, CapabilityEngine, Source};
use kratos_core::proactive::{AlertKind, RoutineRowView, RoutinesCommand, RoutinesView};
use kratos_core::KratosEvent;
use serde_json::Value;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A start without `--startup` counts as the sign-in when Windows booted less than this ago.
const LOGIN_WINDOW_SECS: u64 = 600;
/// Unix time of the last sign-in event.
const LOGIN_KEY: &str = "proactive:login_at";

/// Is this start the owner's sign-in? `--startup` says so (Windows runs it once
/// per sign-in; uptime does not, because Fast Startup keeps it running through
/// a shutdown). Otherwise a start soon after a boot that had no sign-in yet.
fn is_sign_in(startup_launch: bool, uptime_secs: u64, now: i64, last: Option<i64>) -> bool {
    startup_launch || (uptime_secs < LOGIN_WINDOW_SECS && last.is_none_or(|t| t < now - uptime_secs as i64))
}

/// Install the agent behind routine directive steps (weak: no cycles).
pub fn install_directive_runner(rt: &Arc<KratosRuntime>) {
    let weak = Arc::downgrade(rt);
    rt.engine.proactive.set_background(&rt.engine);
    rt.engine.proactive.set_directive_runner(Some(Arc::new(move |text: &str| {
        let Some(rt) = weak.upgrade() else { return DirectiveReply::failed("KRATOS is shutting down") };
        let reply = rt.agent.handle(text, Source::Routine);
        let line = reply.text.trim().to_string();
        if !line.is_empty() {
            let key = format!("routine-reply:{}", kratos_actions::truncate(&line, 80));
            rt.engine.proactive.alert(&rt.engine, Alert::new(AlertKind::Routine, key, line.clone()), true);
        }
        let pending = reply.pending.is_some();
        DirectiveReply { ok: !pending && !reply.failed && !reply.halted, pending, acted: reply.acted, text: line }
    })));
}

/// How often the plan worker drives long tasks (watches poll on their own,
/// slower, backed-off schedule).
const PLAN_TICK: Duration = Duration::from_secs(1);

/// The long-task worker: pick up the plans a previous run left alive (at
/// their last checkpoint), then drive them until the runtime shuts down.
pub fn run_plans(rt: Arc<KratosRuntime>) {
    install_directive_runner(&rt);
    let engine = rt.engine.clone();
    match engine.plans.resume(&engine) {
        Ok(0) => {}
        Ok(n) => tracing::info!("{n} long task(s) resumed after the restart"),
        Err(e) => tracing::warn!("long tasks unavailable: {e}"),
    }
    while !rt.wait_stop(PLAN_TICK) {
        engine.plans.tick(&engine);
    }
}

fn run_fire(engine: &Arc<CapabilityEngine>, fire: Fire) {
    run_apart(engine, move |hub, engine| hub.execute_unattended(engine, &fire));
}

fn run_apart(engine: &Arc<CapabilityEngine>, work: impl FnOnce(&ProactiveHub, &CapabilityEngine) -> RunReport + Send + 'static) {
    let engine = engine.clone();
    let spawned = std::thread::Builder::new().name("kratos-routine".into()).spawn(move || {
        let report = work(&engine.proactive, &engine);
        tracing::info!(routine = report.routine_id, ok = report.ok, "routine ran: {}", report.detail);
    });
    if let Err(e) = spawned {
        tracing::warn!("could not start a routine run: {e}");
    }
}

fn battery_event(engine: &CapabilityEngine) -> Option<SystemEvent> {
    let b = engine.ctx.hooks.system_control("battery", &Value::Null).ok()?;
    let percent = u8::try_from(b.get("percent")?.as_u64()?).ok()?;
    let on_ac = b.get("ac").and_then(Value::as_bool).unwrap_or(true);
    Some(SystemEvent::Battery { percent, on_ac })
}

fn disks(engine: &CapabilityEngine) -> Option<Vec<DiskReading>> {
    let v = engine.ctx.hooks.system_control("disks", &Value::Null).ok()?;
    Some(v.as_array()?.iter().filter_map(DiskReading::from_json).collect())
}

fn headsets(engine: &CapabilityEngine) -> Option<Vec<(String, u8)>> {
    let v = engine.ctx.hooks.system_control("bt_batteries", &Value::Null).ok()?;
    Some(
        v.as_array()?
            .iter()
            .filter_map(|d| Some((d.get("name")?.as_str()?.to_string(), u8::try_from(d.get("percent")?.as_u64()?).ok()?)))
            .collect(),
    )
}

/// `(pid, exe path or name)` for every process.
fn process_rows(engine: &CapabilityEngine) -> Vec<(u32, String)> {
    let Ok(v) = engine.ctx.hooks.system_control("processes", &Value::Null) else { return Vec::new() };
    v.as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let pid = u32::try_from(r.get("pid")?.as_u64()?).ok()?;
                    let name = r.get("exe").and_then(Value::as_str).or_else(|| r.get("name").and_then(Value::as_str))?;
                    Some((pid, name.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `HEARTBEAT.md` in the data folder, or the built-in rubric.
fn rubric() -> String {
    let path = kratos_core::config::user_data_dir().join("HEARTBEAT.md");
    std::fs::read_to_string(path).ok().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| sentinel::DEFAULT_RUBRIC.to_string())
}

fn heartbeat(rt: &KratosRuntime) {
    if !rt.brain.has_language_model() {
        return;
    }
    let digest = rt.engine.proactive.digest(&rt.engine);
    let messages = sentinel::heartbeat_messages(&digest, &rubric(), &rt.engine.address());
    match rt.brain.chat(&messages, &[]) {
        // the offline engine only says that no model answered: not an alert
        Ok(reply) if reply.provider.starts_with("offline") => {}
        Ok(reply) => {
            if let Some(line) = sentinel::heartbeat_verdict(&reply.text) {
                let key = format!("heartbeat:{}", kratos_actions::truncate(&line, 60));
                rt.engine.proactive.alert(&rt.engine, Alert::new(AlertKind::Heartbeat, key, line), false);
            }
        }
        Err(e) => tracing::debug!("heartbeat skipped: {e}"),
    }
}

/// The ROUTINES & ALERTS sheet's view: alert switches and routines.
pub fn routines_view(rt: &KratosRuntime, status: String, ok: bool) -> RoutinesView {
    let hub = &rt.engine.proactive;
    let mut view = RoutinesView::from_config(&hub.proactive_config(), hub.dnd());
    view.routines = hub
        .views()
        .into_iter()
        .map(|r| RoutineRowView {
            id: r.id,
            name: r.name,
            enabled: r.enabled,
            trigger: r.trigger,
            steps: r.steps.join("; "),
            next_run: r.next_run,
        })
        .collect();
    view.status = status;
    view.ok = ok;
    view
}

/// Save one `[proactive]` switch to kratos.toml (the live hub already has it).
fn persist(rt: &KratosRuntime, key: &str, value: toml_edit::Item) -> Result<(), String> {
    let path = rt.config_path();
    let existing = std::fs::read_to_string(&path).ok();
    let text = kratos_core::proactive::set_in_toml(existing.as_deref(), key, value)?;
    crate::runtime::write_atomically(&path, &text)
}

/// Apply one command from the sheet and answer with a fresh view.
pub fn settings_command(rt: &Arc<KratosRuntime>, cmd: RoutinesCommand) {
    let hub = &rt.engine.proactive;
    let (status, ok) = match cmd {
        RoutinesCommand::Refresh => (String::new(), true),
        RoutinesCommand::Alert { kind, on } => match AlertKind::parse(&kind) {
            Some(k) => {
                hub.set_alert(k, on);
                match persist(rt, &format!("alert_{}", k.id()), toml_edit::value(on)) {
                    Ok(()) => (format!("{} alerts {}.", k.label(), if on { "on" } else { "off" }), true),
                    Err(e) => (format!("Applied for this session; not saved: {e}"), false),
                }
            }
            None => (format!("Unknown alert `{kind}`."), false),
        },
        RoutinesCommand::Enabled(on) => {
            hub.set_alerts_enabled(on);
            match persist(rt, "enabled", toml_edit::value(on)) {
                Ok(()) => (format!("Proactive alerts {}.", if on { "armed" } else { "off" }), true),
                Err(e) => (format!("Applied for this session; not saved: {e}"), false),
            }
        }
        RoutinesCommand::Speak(on) => {
            hub.set_speak(on);
            match persist(rt, "speak", toml_edit::value(on)) {
                Ok(()) => (if on { "Alerts are spoken." } else { "Alerts toast silently." }.to_string(), true),
                Err(e) => (format!("Applied for this session; not saved: {e}"), false),
            }
        }
        RoutinesCommand::Dnd(on) => {
            hub.set_dnd(on);
            let _ = rt.memory.kv_set("proactive:dnd", &serde_json::json!(on));
            (if on { "Do not disturb on." } else { "Do not disturb off." }.to_string(), true)
        }
        RoutinesCommand::SetEnabled { id, on } => match hub.set_enabled(id, on) {
            Ok(_) => (format!("Routine #{id} {}.", if on { "resumed" } else { "paused" }), true),
            Err(e) => (e.to_string(), false),
        },
        RoutinesCommand::Run(id) => {
            let out = rt.engine.invoke("macro_protocol", &serde_json::json!({"op": "routine_run", "id": id.to_string()}));
            (out.summary, out.ok || out.needs_confirmation)
        }
        RoutinesCommand::Delete(id) => {
            let out = rt.engine.invoke("macro_protocol", &serde_json::json!({"op": "routine_delete", "id": id.to_string()}));
            (out.summary, out.ok || out.needs_confirmation)
        }
    };
    rt.bus.emit(KratosEvent::Routines { view: Box::new(routines_view(rt, status, ok)) });
}

struct Pace {
    every: Duration,
    next: Instant,
}

impl Pace {
    fn new(every: Duration, first_after: Duration) -> Self {
        Self { every, next: Instant::now() + first_after }
    }

    fn due(&mut self, now: Instant) -> bool {
        if now >= self.next {
            self.next = now + self.every;
            true
        } else {
            false
        }
    }
}

/// The worker loop; returns when the runtime shuts down.
pub fn run(rt: Arc<KratosRuntime>) {
    let (tx, rx): (Sender<SystemEvent>, Receiver<SystemEvent>) = channel();
    let engine = rt.engine.clone();
    if let Ok(Some(dnd)) = rt.memory.kv_get("proactive:dnd") {
        if let Some(on) = dnd.as_bool() {
            engine.proactive.set_dnd(on);
        }
    }
    match platform::start_triggers(tx.clone()) {
        Ok(()) => tracing::info!("routine triggers armed"),
        Err(e) => tracing::info!("platform triggers unavailable: {e}"),
    }
    install_directive_runner(&rt);
    // from here on this loop releases held notices at natural breaks
    engine.sense.set_gating(true);
    let now = kratos_core::unix_secs();
    let last = rt.memory.kv_get(LOGIN_KEY).ok().flatten().and_then(|v| v.as_i64());
    if is_sign_in(engine.proactive.take_sign_in(), engine.snapshot().uptime_secs, now, last) {
        let _ = rt.memory.kv_set(LOGIN_KEY, &serde_json::json!(now));
        let _ = tx.send(SystemEvent::Startup);
    }
    let mut folders: Vec<String> = Vec::new();
    let mut clock = Pace::new(Duration::from_secs(15), Duration::from_secs(2));
    let mut procs = Pace::new(Duration::from_secs(3), Duration::from_secs(3));
    let mut battery = Pace::new(Duration::from_secs(60), Duration::from_secs(5));
    let mut folder_sync = Pace::new(Duration::from_secs(10), Duration::ZERO);
    let mut disk = Pace::new(Duration::from_secs(600), Duration::from_secs(90));
    let mut temps = Pace::new(Duration::from_secs(60), Duration::from_secs(60));
    let mut headset = Pace::new(Duration::from_secs(600), Duration::from_secs(120));
    let mut minute = Pace::new(Duration::from_secs(60), Duration::from_secs(30));
    let heartbeat_every =
        |rt: &KratosRuntime| Duration::from_secs(u64::from(rt.engine.proactive.proactive_config().heartbeat_minutes) * 60);
    let mut beat = Pace::new(heartbeat_every(&rt).max(Duration::from_secs(300)), heartbeat_every(&rt).max(Duration::from_secs(300)));
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(event) => {
                engine.sense.observe_event(&event);
                engine.sense.observe_presence(&engine, &event);
                engine.proactive.observe_event(&engine, &event);
                if matches!(event, SystemEvent::Returned { .. } | SystemEvent::Unlock) {
                    // the owner is back: ask again what nobody answered
                    engine.plans.owner_back();
                    for paused in engine.proactive.take_unanswered(&engine) {
                        run_apart(&engine, move |hub, engine| hub.ask_again(engine, paused));
                    }
                }
                for fire in engine.proactive.fires_for(&event) {
                    run_fire(&engine, fire);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if rt.wait_stop(Duration::ZERO) {
            break;
        }
        engine.sense.pump(&engine, rt.voice_busy());
        let now = Instant::now();
        if clock.due(now) {
            for fire in engine.proactive.due() {
                run_fire(&engine, fire, 0);
            }
        }
        if procs.due(now) && engine.proactive.wants_process_table() {
            let rows = process_rows(&engine);
            let alive: Vec<u32> = rows.iter().map(|(pid, _)| *pid).collect();
            for event in engine.proactive.process_events(&rows) {
                let _ = tx.send(event);
            }
            if !engine.proactive.watched().is_empty() {
                engine.proactive.sweep(&engine, &SweepReadings { alive_pids: Some(alive), ..SweepReadings::default() });
            }
        }
        if battery.due(now) {
            if let Some(event) = battery_event(&engine) {
                let _ = tx.send(event);
            }
        }
        if folder_sync.due(now) {
            let want = engine.proactive.watched_folders();
            if want != folders {
                platform::watch_folders(&want, tx.clone());
                folders = want;
            }
        }
        let mut readings = SweepReadings::default();
        if disk.due(now) {
            readings.disks = disks(&engine);
        }
        if temps.due(now) {
            readings.temps = Some(sentinel::read_temperatures());
        }
        if headset.due(now) {
            readings.headsets = headsets(&engine);
        }
        let meetings = minute.due(now);
        if meetings || readings.disks.is_some() || readings.temps.is_some() || readings.headsets.is_some() {
            engine.proactive.sweep(&engine, &readings);
        }
        let every = heartbeat_every(&rt);
        if !every.is_zero() {
            beat.every = every;
            if beat.due(now) {
                heartbeat(&rt);
            }
        }
    }
    engine.sense.set_gating(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_is_the_startup_launch_or_the_first_start_after_a_boot() {
        let now = 1_000_000;
        // Fast Startup: the clock of the last real boot runs on for days
        assert!(is_sign_in(true, 95_000, now, Some(now - 86_400)));
        assert!(!is_sign_in(false, 95_000, now, None));
        // a manual start right after a restart counts, a second one does not
        assert!(is_sign_in(false, 120, now, Some(now - 86_400)));
        assert!(!is_sign_in(false, 300, now, Some(now - 180)));
    }
}

//! The plan runner inside the capability engine, and the `plan_*` operations
//! of `macro_protocol`.
//!
//! The runtime calls [`PlanHub::resume`] once at start and [`PlanHub::tick`]
//! about once a second on its `kratos-plans` worker. A tick drives every
//! active plan by at most one action step (watches are polled whenever they
//! are due), so a long plan never monopolises the worker and a Stop is seen
//! between any two steps.
//!
//! Capability surface (no new registry ids, so the 53-capability contract
//! holds): `plan_create {goal, steps, max_minutes?|max_hours?,
//! max_iterations?}` (files a hold-to-confirm card showing the exact plan;
//! nothing runs before the local confirmation), `plans`, `plan_status {id}`,
//! `plan_cancel {id}`, `plan_resolve {id, step, as: done|retry|skip}` (after
//! looking at the screen, settle a step whose outcome is uncertain).

use super::watch::{self, WatchState};
use super::{status, validate, OnTimeout, PlanLimits, Step, StepAction, MAX_ACTIONS, MAX_ACTIVE_PLANS};
use crate::engine::{is_probe_pending, outcome, probe, unknown_op, Args, Ask, CapabilityEngine};
use kratos_core::presence::{self, StepState, TaskState};
use kratos_core::{CapabilityOutcome, FeedKind, KratosError, Result, SafetyMode, ToastLevel};
use kratos_memory::{PlanRow, PlanStepRow, PlanStore};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// How long a step waits for its confirmation card to come back after the
/// card left the gate (confirmed on another thread, declined or expired).
const CARD_GRACE_MS: i64 = 10_000;
/// How often an uncertain step's `verify` condition is looked at again.
const VERIFY_EVERY_MS: i64 = 15_000;
/// Longest pause before retrying a failed step.
const MAX_RETRY_DELAY_MS: i64 = 60_000;
/// A card gone this long before its time was replaced, not left to expire.
const REPLACED_EARLY_MS: i64 = 2_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn mem_err(e: kratos_memory::MemoryError) -> KratosError {
    KratosError::Backend(format!("plan store: {e}"))
}

fn now_ms() -> i64 {
    kratos_core::unix_ms() as i64
}

fn short(text: &str) -> String {
    crate::host::truncate(text, 300)
}

/// The state of a step that will ask again: only what its card is to run.
fn keep_ask(state: &Value) -> Value {
    state.get("ask").map_or_else(|| json!({}), |ask| json!({ "ask": ask }))
}

/// A stored step with its parsed definition.
struct Node {
    row: PlanStepRow,
    step: Step,
}

/// Marks a plan as executing a step on this thread until dropped.
struct Busy<'a> {
    hub: &'a PlanHub,
    id: i64,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        lock(&self.hub.busy).remove(&self.id);
    }
}

pub struct PlanHub {
    db: PathBuf,
    store: Mutex<Option<Arc<PlanStore>>>,
    /// Plan id → the stop generation it runs under (a Stop moves the
    /// generation on and cancels the plan; per process, never stored).
    adopted: Mutex<HashMap<i64, u64>>,
    /// Plans with a step executing right now.
    busy: Mutex<HashSet<i64>>,
    resumed: AtomicBool,
    /// No plan was active at the last look: ticks skip the database until a
    /// plan is created or resolved, or the store changes (no SQLite query
    /// every second while nothing runs).
    idle: AtomicBool,
}

impl PlanHub {
    pub fn new(db: PathBuf) -> Self {
        Self {
            db,
            store: Mutex::new(None),
            adopted: Mutex::new(HashMap::new()),
            busy: Mutex::new(HashSet::new()),
            resumed: AtomicBool::new(false),
            idle: AtomicBool::new(false),
        }
    }

    fn store(&self) -> Result<Arc<PlanStore>> {
        let mut slot = lock(&self.store);
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
        let s = Arc::new(PlanStore::open(&self.db).map_err(mem_err)?);
        *slot = Some(s.clone());
        Ok(s)
    }

    /// Use an explicit store (tests, alternative paths). The next tick
    /// resumes whatever that store holds, as a fresh start would.
    pub fn with_store(&self, store: PlanStore) {
        *lock(&self.store) = Some(Arc::new(store));
        lock(&self.adopted).clear();
        self.resumed.store(false, Ordering::SeqCst);
        self.idle.store(false, Ordering::SeqCst);
    }

    fn feed(e: &CapabilityEngine, plan: &PlanRow, detail: impl Into<String>, ok: Option<bool>) {
        let title = format!("Plan #{} · {}", plan.id, crate::host::truncate(&plan.goal, 60));
        e.ctx.bus.feed(FeedKind::Proactive, title, crate::host::truncate(&detail.into(), 220), ok, None);
    }

    fn nodes(store: &PlanStore, plan_id: i64) -> std::result::Result<Vec<Node>, String> {
        let rows = store.steps(plan_id).map_err(|e| e.to_string())?;
        rows.into_iter()
            .map(|row| match serde_json::from_value::<Step>(row.spec.clone()) {
                Ok(step) => Ok(Node { row, step }),
                Err(err) => Err(format!("step {} is unreadable: {err}", row.key)),
            })
            .collect()
    }

    // -------------------------------------------------------------------
    // Start-up
    // -------------------------------------------------------------------

    /// Pick up the plans a previous run left alive. A step that was running
    /// when KRATOS stopped is re-run only when it has no side effect; one
    /// that does comes back `uncertain` and is checked by observation, never
    /// repeated blind. Confirmation cards do not survive a restart, so steps
    /// waiting for one file a fresh card. Returns how many plans resumed.
    pub fn resume(&self, e: &CapabilityEngine) -> Result<usize> {
        self.resumed.store(true, Ordering::SeqCst);
        let store = self.store()?;
        let plans = store.active().map_err(mem_err)?;
        let generation = e.guard.stop_generation();
        for plan in &plans {
            lock(&self.adopted).insert(plan.id, generation);
            let nodes = match Self::nodes(&store, plan.id) {
                Ok(n) => n,
                Err(err) => {
                    self.finish(e, &store, plan, "failed", &err);
                    continue;
                }
            };
            let mut uncertain = Vec::new();
            for mut n in nodes {
                match n.row.status.as_str() {
                    status::RUNNING if n.step.side_effect => {
                        n.row.status = status::UNCERTAIN.into();
                        n.row.evidence = "KRATOS stopped while this step was running; its outcome is unknown".into();
                        n.row.state = json!({ "next_ms": 0 });
                        uncertain.push(n.row.key.clone());
                    }
                    status::RUNNING => {
                        // Nothing to undo or duplicate: run it again.
                        n.row.status = status::PENDING.into();
                        n.row.state = json!({});
                    }
                    status::CONFIRM => {
                        n.row.status = status::PENDING.into();
                        n.row.state = keep_ask(&n.row.state);
                    }
                    _ => continue,
                }
                n.row.checkpoint_ms = Some(now_ms());
                store.save_step(&n.row).map_err(mem_err)?;
            }
            let detail = if uncertain.is_empty() {
                "resumed after a restart".to_string()
            } else {
                format!("resumed after a restart; step {} must be checked before going on", uncertain.join(", "))
            };
            Self::feed(e, plan, detail, None);
        }
        if !plans.is_empty() {
            tracing::info!("resumed {} long task(s)", plans.len());
        }
        Ok(plans.len())
    }

    fn ensure_resumed(&self, e: &CapabilityEngine) {
        if !self.resumed.load(Ordering::SeqCst) {
            if let Err(err) = self.resume(e) {
                tracing::warn!("long tasks unavailable: {err}");
            }
        }
    }

    // -------------------------------------------------------------------
    // Driving plans
    // -------------------------------------------------------------------

    /// One pass over the active plans (the runtime calls this every second).
    /// Returns how many steps changed state.
    pub fn tick(&self, e: &CapabilityEngine) -> usize {
        self.tick_at(e, now_ms())
    }

    pub(crate) fn tick_at(&self, e: &CapabilityEngine, now: i64) -> usize {
        self.ensure_resumed(e);
        if self.idle.load(Ordering::Acquire) {
            return 0;
        }
        let Ok(store) = self.store() else { return 0 };
        let plans = match store.active() {
            Ok(p) if p.is_empty() => {
                self.idle.store(true, Ordering::Release);
                return 0;
            }
            Ok(p) => p,
            Err(err) => {
                tracing::warn!("could not read long tasks: {err}");
                return 0;
            }
        };
        let generation = e.guard.stop_generation();
        let hard = e.ctx.gate.mode() == SafetyMode::Stopped;
        let mut moved = 0;
        for plan in plans {
            if lock(&self.busy).contains(&plan.id) {
                continue;
            }
            let adopted = *lock(&self.adopted).entry(plan.id).or_insert(generation);
            if hard {
                self.finish(e, &store, &plan, "cancelled", "the hard stop is latched");
                moved += 1;
                continue;
            }
            if adopted != generation {
                self.finish(e, &store, &plan, "cancelled", "stopped by the user");
                moved += 1;
                continue;
            }
            let (id, before) = (plan.id, moved);
            moved += self.advance(e, &store, plan, now);
            if moved > before {
                Self::show(e, &store, id);
            }
        }
        moved
    }

    /// Show the plan and its steps as the task in hand (only changes are sent).
    fn show(e: &CapabilityEngine, store: &PlanStore, plan_id: i64) {
        let (Ok(Some(plan)), Ok(rows)) = (store.get(plan_id), store.steps(plan_id)) else { return };
        let steps: Vec<presence::Step> = rows.iter().map(|row| presence::Step { label: step_label(row), state: step_state(row) }).collect();
        let state = match plan.status.as_str() {
            "done" => TaskState::Done,
            "failed" => TaskState::Failed,
            "cancelled" => TaskState::Stopped,
            _ if steps.iter().any(|s| s.state == StepState::NeedsYou) => TaskState::NeedsYou,
            _ => TaskState::Working,
        };
        // plan ids count from 1; the high bit keeps them apart from turn tasks
        let id = plan.id as u64 | 1 << 63;
        e.ctx.bus.task_show(presence::TaskView { id, goal: kratos_core::phrases::clip(&plan.goal, 200), steps, state });
    }

    fn finish(&self, e: &CapabilityEngine, store: &PlanStore, plan: &PlanRow, state: &str, detail: &str) {
        match store.set_status(plan.id, state, detail) {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                tracing::warn!("could not close plan {}: {err}", plan.id);
                return;
            }
        }
        lock(&self.adopted).remove(&plan.id);
        Self::show(e, store, plan.id);
        // Withdraw a card this plan filed: nothing may run for it now.
        if let Ok(nodes) = Self::nodes(store, plan.id) {
            for n in nodes.iter().filter(|n| n.row.status == status::CONFIRM) {
                if let Some(card) = n.row.state.get("card").and_then(Value::as_str) {
                    if e.ctx.gate.cancel_local(Some(card)) {
                        e.ctx.bus.confirm(None);
                    }
                }
            }
        }
        let (ok, level, verb) = match state {
            "done" => (Some(true), ToastLevel::Success, "done"),
            "cancelled" => (None, ToastLevel::Info, "cancelled"),
            _ => (Some(false), ToastLevel::Warning, "failed"),
        };
        let line = if detail.is_empty() { verb.to_string() } else { format!("{verb}: {detail}") };
        Self::feed(e, plan, line.clone(), ok);
        e.ctx.bus.toast(level, format!("Long task \"{}\" {line}", crate::host::truncate(&plan.goal, 60)));
        tracing::info!(plan = plan.id, "long task {line}");
    }

    fn save(store: &PlanStore, row: &PlanStepRow) -> bool {
        match store.save_step(row) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!("could not checkpoint plan {} step {}: {err}", row.plan_id, row.key);
                false
            }
        }
    }

    /// Drive one plan: settle waiting steps, then start at most one step.
    fn advance(&self, e: &CapabilityEngine, store: &PlanStore, mut plan: PlanRow, now: i64) -> usize {
        let mut nodes = match Self::nodes(store, plan.id) {
            Ok(n) => n,
            Err(err) => {
                self.finish(e, store, &plan, "failed", &err);
                return 1;
            }
        };
        let limits = PlanLimits::from_json(&plan.spec);
        if plan.status == "pending" {
            if store.set_status(plan.id, "running", "started").unwrap_or(false) {
                plan.started_at = Some(kratos_core::unix_secs());
                Self::feed(e, &plan, format!("started: {} step(s)", nodes.len()), None);
            }
            plan.status = "running".into();
        }
        let started = plan.started_at.unwrap_or(plan.created_at);
        if now / 1000 - started > limits.max_secs as i64 {
            let detail = format!("stopped at its {} time limit", super::human_secs(limits.max_secs));
            self.finish(e, store, &plan, "failed", &detail);
            return 1;
        }
        if nodes.iter().map(|n| n.row.attempts).sum::<i64>() > MAX_ACTIONS {
            self.finish(e, store, &plan, "failed", &format!("ran more than {MAX_ACTIONS} steps"));
            return 1;
        }
        let mut moved = 0;
        let pending_card = e.ctx.gate.pending().map(|p| p.id);
        for i in 0..nodes.len() {
            let state = nodes[i].row.status.clone();
            match state.as_str() {
                status::CONFIRM => moved += self.settle_card(e, store, &plan, &mut nodes[i], pending_card.as_deref(), now),
                status::UNCERTAIN => moved += self.recheck(e, store, &mut nodes[i], now),
                status::WATCHING => moved += self.poll(e, store, &plan, &mut nodes, i, &limits, now),
                _ => {}
            }
        }
        if let Some(bad) = nodes.iter().find(|n| n.row.status == status::FAILED) {
            let detail = format!("step {} failed: {}", bad.row.key, bad.row.result);
            self.finish(e, store, &plan, "failed", &detail);
            return moved + 1;
        }
        if nodes.iter().all(|n| matches!(n.row.status.as_str(), status::DONE | status::SKIPPED)) {
            let last = nodes.iter().rev().find(|n| n.row.status == status::DONE).map(|n| n.row.result.clone()).unwrap_or_default();
            self.finish(e, store, &plan, "done", &last);
            return moved + 1;
        }
        let steps: Vec<Step> = nodes.iter().map(|n| n.step.clone()).collect();
        let statuses: Vec<&str> = nodes.iter().map(|n| n.row.status.as_str()).collect();
        // A pending retry waits out its backoff.
        let mut ready = super::next_ready(&steps, &statuses);
        if let Some(i) = ready {
            if nodes[i].row.state.get("not_before").and_then(Value::as_i64).is_some_and(|t| t > now) {
                ready = None;
            }
        }
        let blocked = pending_card.is_some() || e.ctx.gate.mode() == SafetyMode::PausedPhysical || e.proactive.owner_busy();
        if let Some(i) = ready {
            if nodes[i].step.is_watch() {
                self.arm(e, store, &plan, &mut nodes[i], now);
                moved += 1;
                // Armed: the step now watches, so nothing is ready to start.
                ready = None;
            } else if !blocked {
                let Node { row, step } = &nodes[i];
                let apart = if matches!(step.action, StepAction::Directive { .. }) { e.proactive.background() } else { None };
                match apart {
                    Some(engine) => self.execute_apart(engine, plan.clone(), row.clone(), step.clone()),
                    None => {
                        self.execute(e, store, &plan, row.clone(), step, false);
                    }
                }
                return moved + 1;
            }
        }
        let waiting = nodes.iter().any(|n| matches!(n.row.status.as_str(), status::WATCHING | status::CONFIRM | status::UNCERTAIN));
        let want = if waiting && ready.is_none() { "waiting" } else { "running" };
        if plan.status != want {
            let detail = if want == "waiting" { waiting_detail(&nodes) } else { String::new() };
            let _ = store.set_status(plan.id, want, &detail);
        }
        moved
    }

    /// A step waiting for its confirmation card. A declined card ends the plan
    /// there. One that another card replaced is filed again, and one nobody
    /// answered waits for [`Self::owner_back`] (or the plan's time limit).
    fn settle_card(&self, e: &CapabilityEngine, store: &PlanStore, plan: &PlanRow, n: &mut Node, pending: Option<&str>, now: i64) -> usize {
        let filed = n.row.state.get("card_ms").and_then(Value::as_i64);
        let card = n.row.state.get("card").and_then(Value::as_str).map(str::to_string);
        if (card.is_some() && card.as_deref() == pending) || n.row.state.get("unanswered").is_some() {
            return 0;
        }
        let Some(gone) = n.row.state.get("card_gone_ms").and_then(Value::as_i64) else {
            n.row.state["card_gone_ms"] = json!(now);
            Self::save(store, &n.row);
            return 0;
        };
        if now - gone < CARD_GRACE_MS {
            return 0;
        }
        n.row.checkpoint_ms = Some(now);
        if card.as_deref().is_some_and(|c| e.ctx.gate.declined(c)) {
            n.row.status = if n.step.optional { status::SKIPPED } else { status::FAILED }.into();
            n.row.result = "the confirmation was declined".into();
            Self::save(store, &n.row);
            return 1;
        }
        let life = (e.config().safety.confirm_ttl_secs as i64).saturating_mul(1000);
        if filed.is_some_and(|filed| gone - filed < life - REPLACED_EARLY_MS) {
            // Pending again: it asks as soon as no other card is open.
            n.row.status = status::PENDING.into();
            n.row.state = keep_ask(&n.row.state);
        } else {
            n.row.state["unanswered"] = json!(true);
            let line = format!("step {} still needs your OK: {}", n.row.key, n.row.result);
            Self::feed(e, plan, format!("{line}. I will ask again when you are back, or when you ask for the plan's status."), None);
        }
        Self::save(store, &n.row);
        1
    }

    /// The owner is back, or asked about the plans: steps whose card nobody
    /// answered ask again. Returns how many.
    pub fn owner_back(&self) -> usize {
        if self.idle.load(Ordering::Acquire) {
            return 0;
        }
        let Ok(store) = self.store() else { return 0 };
        let mut again = 0;
        for plan in store.active().unwrap_or_default() {
            for mut row in store.steps(plan.id).unwrap_or_default() {
                if row.status == status::CONFIRM && row.state.get("unanswered").is_some() {
                    row.status = status::PENDING.into();
                    row.state = keep_ask(&row.state);
                    again += usize::from(Self::save(&store, &row));
                }
            }
        }
        again
    }

    /// An uncertain step: look for its `verify` condition again.
    fn recheck(&self, e: &CapabilityEngine, store: &PlanStore, n: &mut Node, now: i64) -> usize {
        let Some(cond) = n.step.verify.clone() else { return 0 };
        if n.row.state.get("next_ms").and_then(Value::as_i64).is_some_and(|t| t > now) {
            return 0;
        }
        if watch::holds_now(e.ctx.hooks.as_ref(), &cond) == Some(true) {
            n.row.status = status::DONE.into();
            n.row.evidence = format!("verified on screen: {}", cond.describe());
            n.row.state = json!({});
            n.row.checkpoint_ms = Some(now);
            Self::save(store, &n.row);
            return 1;
        }
        n.row.state = json!({ "next_ms": now + VERIFY_EVERY_MS });
        Self::save(store, &n.row);
        0
    }

    fn arm(&self, e: &CapabilityEngine, store: &PlanStore, plan: &PlanRow, n: &mut Node, now: i64) {
        let StepAction::WatchUntil(w) = &n.step.action else { return };
        let st = watch::arm(e.ctx.hooks.as_ref(), &w.until, w.interval_secs, now);
        n.row.status = status::WATCHING.into();
        n.row.started_ms = Some(now);
        n.row.checkpoint_ms = Some(now);
        n.row.state = st.to_json();
        n.row.result.clear();
        if Self::save(store, &n.row) {
            let it = if n.row.iterations > 0 { format!(" (round {})", n.row.iterations + 1) } else { String::new() };
            Self::feed(e, plan, format!("watching until {}{it}", w.until.describe()), None);
        }
    }

    /// Poll one watching step when it is due; handle its timeout.
    #[allow(clippy::too_many_arguments)]
    fn poll(
        &self,
        e: &CapabilityEngine,
        store: &PlanStore,
        plan: &PlanRow,
        nodes: &mut [Node],
        i: usize,
        limits: &PlanLimits,
        now: i64,
    ) -> usize {
        let StepAction::WatchUntil(w) = nodes[i].step.action.clone() else { return 0 };
        let mut st = WatchState::from_json(&nodes[i].row.state);
        if st.next_ms > now {
            return 0;
        }
        let (met, moved) = watch::check(e.ctx.hooks.as_ref(), &w.until, &mut st, now);
        let n = &mut nodes[i];
        if let Some(evidence) = met {
            n.row.status = status::DONE.into();
            n.row.result = format!("{} after {}", w.until.describe(), super::human_secs(((now - st.armed_ms).max(0) / 1000) as u64));
            n.row.evidence = evidence.clone();
            n.row.state = st.to_json();
            n.row.checkpoint_ms = Some(now);
            Self::save(store, &n.row);
            Self::feed(e, plan, format!("step {}: {evidence}", n.row.key), Some(true));
            return 1;
        }
        let timed_out = now - st.armed_ms >= (w.timeout_secs as i64) * 1000;
        if !timed_out {
            watch::reschedule(&mut st, moved, w.interval_secs, w.max_interval_secs, now);
            n.row.state = st.to_json();
            n.row.checkpoint_ms = Some(now);
            Self::save(store, &n.row);
            return 0;
        }
        let waited = super::human_secs(w.timeout_secs);
        if let Some(from) = w.retry_from.as_deref() {
            if n.row.iterations < i64::from(limits.max_iterations) {
                return self.loop_back(e, store, plan, nodes, i, from, &waited, limits, now);
            }
        }
        let n = &mut nodes[i];
        n.row.state = st.to_json();
        n.row.checkpoint_ms = Some(now);
        n.row.result = format!("no sign that {} after {waited}", w.until.describe());
        n.row.status = match (w.on_timeout, n.step.optional) {
            (OnTimeout::Continue, _) => status::DONE.into(),
            (OnTimeout::Fail, true) => status::SKIPPED.into(),
            (OnTimeout::Fail, false) => status::FAILED.into(),
        };
        if n.row.status != status::FAILED {
            n.row.evidence = "timed out; the plan goes on".into();
        }
        Self::save(store, &n.row);
        1
    }

    /// `retry_from`: run `from` and everything after it again.
    #[allow(clippy::too_many_arguments)]
    fn loop_back(
        &self,
        e: &CapabilityEngine,
        store: &PlanStore,
        plan: &PlanRow,
        nodes: &mut [Node],
        watch_idx: usize,
        from: &str,
        waited: &str,
        limits: &PlanLimits,
        now: i64,
    ) -> usize {
        let steps: Vec<Step> = nodes.iter().map(|n| n.step.clone()).collect();
        let Some(f) = steps.iter().position(|s| s.key == from) else { return 0 };
        let round = nodes[watch_idx].row.iterations + 1;
        for j in super::descendants_inclusive(&steps, f) {
            let row = &mut nodes[j].row;
            row.status = status::PENDING.into();
            row.state = json!({});
            row.result.clear();
            row.evidence.clear();
            row.started_ms = None;
            row.checkpoint_ms = Some(now);
            if j == watch_idx {
                row.iterations = round;
            }
            Self::save(store, row);
        }
        Self::feed(
            e,
            plan,
            format!("nothing after {waited}; going again from step {from} (round {} of {})", round + 1, limits.max_iterations + 1),
            None,
        );
        1
    }

    /// [`Self::execute`] on its own thread: an agent's work can take many
    /// minutes, and the other plans' watches and time limits go on meanwhile.
    fn execute_apart(&self, engine: Arc<CapabilityEngine>, plan: PlanRow, row: PlanStepRow, step: Step) {
        let id = plan.id;
        if !lock(&self.busy).insert(id) {
            return;
        }
        let spawned = std::thread::Builder::new().name("kratos-plan-step".into()).spawn(move || {
            let hub = &engine.plans;
            let _busy = Busy { hub, id };
            if let Ok(store) = hub.store() {
                hub.execute_claimed(&engine, &store, &plan, row, &step, false);
            }
        });
        if let Err(err) = spawned {
            lock(&self.busy).remove(&id);
            tracing::warn!("could not start a plan step: {err}");
        }
    }

    /// Run one action step. The step is checkpointed as `running` before the
    /// side effect and with its result after it.
    fn execute(&self, e: &CapabilityEngine, store: &PlanStore, plan: &PlanRow, row: PlanStepRow, step: &Step, confirmed: bool) -> String {
        if !lock(&self.busy).insert(plan.id) {
            return "another step of this plan is running".into();
        }
        let _busy = Busy { hub: self, id: plan.id };
        self.execute_claimed(e, store, plan, row, step, confirmed)
    }

    /// [`Self::execute`] once the plan is marked busy.
    fn execute_claimed(
        &self,
        e: &CapabilityEngine,
        store: &PlanStore,
        plan: &PlanRow,
        mut row: PlanStepRow,
        step: &Step,
        confirmed: bool,
    ) -> String {
        let ask = row.state.get("ask").and_then(|a| serde_json::from_value::<Ask>(a.clone()).ok());
        if let Some(ask) = ask.as_ref().filter(|_| !confirmed) {
            // Its card went away unanswered: the same question again. Asking the
            // step itself would repeat what a macro did before the held call.
            self.request_card(e, store, plan, &mut row, ask);
            return ask.outcome().summary;
        }
        let generation = e.guard.stop_generation();
        let started = now_ms();
        row.status = status::RUNNING.into();
        row.attempts += 1;
        row.started_ms = Some(started);
        row.checkpoint_ms = Some(started);
        row.state = json!({});
        if !Self::save(store, &row) {
            // Without the checkpoint a crash could repeat the side effect: do not act.
            return "could not checkpoint the step; not running it".into();
        }
        Self::show(e, store, plan.id);
        let line = match &step.action {
            StepAction::Capability { id, args } => {
                let out = match &ask {
                    Some(ask) => ask.run(e),
                    None if confirmed => probe(|| e.invoke_confirmed(id, args)),
                    None => probe(|| e.invoke(id, args)),
                };
                if is_probe_pending(&out) {
                    // It waits for the owner: this was not an attempt.
                    row.attempts -= 1;
                    row.started_ms = None;
                    self.request_card(e, store, plan, &mut row, &Ask::of(&out, id, args));
                    return out.summary;
                }
                self.record(e, &mut row, step, &out);
                out.summary
            }
            StepAction::Directive { text } => match e.proactive.directive_runner() {
                Some(run) => {
                    let reply = run(text);
                    if reply.pending {
                        // What the card runs is not the whole step: looked at, never assumed.
                        row.status = status::UNCERTAIN.into();
                        row.result = short(&reply.text);
                        row.evidence = "the agent stopped at an action that needs your OK".into();
                        row.state = json!({ "next_ms": now_ms() + VERIFY_EVERY_MS });
                    } else if reply.ok {
                        row.result = short(&reply.text);
                        self.accept(e, &mut row, step, None);
                    } else if reply.acted && step.side_effect {
                        // Part of it was done: never repeated blind.
                        row.status = status::UNCERTAIN.into();
                        row.result = short(&reply.text);
                        row.evidence = "the agent did part of it and did not finish".into();
                        row.state = json!({ "next_ms": now_ms() + VERIFY_EVERY_MS });
                    } else {
                        self.failed(&mut row, step, &reply.text);
                    }
                    reply.text
                }
                None => {
                    let why = format!("\"{text}\" needs the agent (open the KRATOS HUD)");
                    self.failed(&mut row, step, &why);
                    why
                }
            },
            StepAction::Say { text } => {
                e.ctx.bus.toast(ToastLevel::Info, text.clone());
                if let Err(err) = e.say(text) {
                    tracing::debug!("plan speech failed: {err}");
                }
                row.status = status::DONE.into();
                row.result = short(text);
                text.clone()
            }
            StepAction::WatchUntil(_) => {
                row.status = status::PENDING.into();
                String::new()
            }
        };
        row.checkpoint_ms = Some(now_ms());
        Self::save(store, &row);
        let ok = matches!(row.status.as_str(), status::DONE | status::SKIPPED);
        let mut detail = format!("step {} {}: {}", row.key, row.status, crate::host::truncate(&line, 160));
        if row.status == status::UNCERTAIN {
            detail.push_str(&format!(
                " — look at the screen, then plan_resolve {{id: {}, step: \"{}\", as: done|retry|skip}}",
                plan.id, row.key
            ));
        }
        Self::feed(e, plan, detail, Some(ok));
        // A Stop that arrived while the step ran ends the plan here.
        if e.guard.stop_generation() != generation || e.ctx.gate.mode() == SafetyMode::Stopped {
            let why = if e.ctx.gate.mode() == SafetyMode::Stopped { "the hard stop is latched" } else { "stopped by the user" };
            self.finish(e, store, plan, "cancelled", why);
        }
        line
    }

    fn failed(&self, row: &mut PlanStepRow, step: &Step, why: &str) {
        row.result = short(why);
        if row.attempts <= i64::from(step.retries) {
            let delay = (1000i64 << row.attempts.clamp(0, 6)).min(MAX_RETRY_DELAY_MS);
            row.status = status::PENDING.into();
            row.state = json!({ "not_before": now_ms() + delay });
        } else if step.optional {
            row.status = status::SKIPPED.into();
        } else {
            row.status = status::FAILED.into();
        }
    }

    /// File the plan's own card for a step that needs a confirmation. The
    /// card runs `plan_step_confirm`, which runs exactly `ask` (kept with the step).
    fn request_card(&self, e: &CapabilityEngine, store: &PlanStore, plan: &PlanRow, row: &mut PlanStepRow, ask: &Ask) {
        let (what, why) = (&ask.summary, &ask.reason);
        let pinned = json!({ "op": "plan_step_confirm", "id": plan.id, "step": row.key });
        let summary = format!("Plan #{} \"{}\", step {}: {what}", plan.id, crate::host::truncate(&plan.goal, 80), row.key);
        let reason = format!("A long task wants to run a step that needs your OK. {why}").trim().to_string();
        let card = e.confirm_always(false, "macro_protocol", &pinned, summary, reason);
        row.status = status::CONFIRM.into();
        row.result = short(what);
        let card = card.as_ref().and_then(|c| c.data.get("id")).cloned().unwrap_or(Value::Null);
        row.state = json!({ "card": card, "card_ms": now_ms(), "ask": ask });
        row.checkpoint_ms = Some(now_ms());
        Self::save(store, row);
        Self::feed(e, plan, format!("step {} waits for your confirmation: {what}", row.key), None);
    }

    /// The step says it worked: done, unless its own `verify` does not show it yet.
    fn accept(&self, e: &CapabilityEngine, row: &mut PlanStepRow, step: &Step, checked: Option<&str>) {
        let look = step.verify.as_ref().map(|c| (c, watch::holds_now(e.ctx.hooks.as_ref(), c)));
        row.status = match look {
            Some((c, Some(true))) => {
                row.evidence = format!("verified on screen: {}", c.describe());
                status::DONE.into()
            }
            // A check exists and does not show it yet: re-looked at, never repeated.
            Some((_, _)) => {
                row.state = json!({ "next_ms": now_ms() + VERIFY_EVERY_MS });
                status::UNCERTAIN.into()
            }
            None if checked == Some("uncertain") => {
                row.evidence = "ran, but nothing visibly changed (unverified)".into();
                status::DONE.into()
            }
            None => status::DONE.into(),
        };
    }

    /// Turn a capability outcome into the step's state.
    fn record(&self, e: &CapabilityEngine, row: &mut PlanStepRow, step: &Step, out: &CapabilityOutcome) {
        row.result = short(&out.summary);
        let checked = out.data.pointer("/verify/status").and_then(Value::as_str);
        row.evidence = match out.data.pointer("/verify/detail").and_then(Value::as_str) {
            Some(d) => d.to_string(),
            None => String::new(),
        };
        if out.ok {
            self.accept(e, row, step, checked);
            return;
        }
        if out.summary.contains("input cancelled") {
            // Part of the input may have gone out: never retried blind.
            row.status = status::UNCERTAIN.into();
            row.evidence = "the input was cut off part-way".into();
            return;
        }
        let summary = out.summary.clone();
        self.failed(row, step, &summary);
    }

    // -------------------------------------------------------------------
    // Operations
    // -------------------------------------------------------------------

    /// Store and start a validated plan.
    pub fn create(&self, e: &CapabilityEngine, goal: &str, steps: &[Step], limits: PlanLimits) -> Result<i64> {
        validate(steps).map_err(KratosError::Denied)?;
        let store = self.store()?;
        let active = store.active().map_err(mem_err)?.len();
        if active >= MAX_ACTIVE_PLANS {
            return Err(KratosError::Denied(format!("{active} long tasks are already running; cancel one first")));
        }
        let rows: Vec<(String, Value)> = steps.iter().map(|s| (s.key.clone(), serde_json::to_value(s).unwrap_or(Value::Null))).collect();
        let id = store.create(goal, &limits.to_json(), &rows).map_err(mem_err)?;
        lock(&self.adopted).insert(id, e.guard.stop_generation());
        self.idle.store(false, Ordering::Release);
        Ok(id)
    }

    pub fn get(&self, id: i64) -> Result<Option<(PlanRow, Vec<PlanStepRow>)>> {
        let store = self.store()?;
        let Some(plan) = store.get(id).map_err(mem_err)? else { return Ok(None) };
        let steps = store.steps(id).map_err(mem_err)?;
        Ok(Some((plan, steps)))
    }

    pub fn list(&self, limit: usize) -> Result<Vec<PlanRow>> {
        self.store()?.list(limit, false).map_err(mem_err)
    }

    /// Cancel a plan. A step already executing finishes; nothing after it runs.
    pub fn cancel(&self, e: &CapabilityEngine, id: i64, why: &str) -> Result<bool> {
        let store = self.store()?;
        let Some(plan) = store.get(id).map_err(mem_err)? else { return Ok(false) };
        if !plan.is_active() {
            return Ok(false);
        }
        self.finish(e, &store, &plan, "cancelled", why);
        Ok(true)
    }

    /// Settle an uncertain step after someone looked at the screen.
    pub fn resolve(&self, id: i64, key: &str, how: &str) -> Result<String> {
        self.idle.store(false, Ordering::Release);
        let store = self.store()?;
        let plan = store.get(id).map_err(mem_err)?.ok_or_else(|| KratosError::Denied(format!("no plan #{id}")))?;
        if !plan.is_active() {
            return Err(KratosError::Denied(format!("plan #{id} is {}", plan.status)));
        }
        let mut row = store
            .steps(id)
            .map_err(mem_err)?
            .into_iter()
            .find(|s| s.key == key)
            .ok_or_else(|| KratosError::Denied(format!("plan #{id} has no step `{key}`")))?;
        if row.status != status::UNCERTAIN {
            return Err(KratosError::Denied(format!("step {key} is {}, not uncertain", row.status)));
        }
        let (state, evidence) = match how {
            "done" | "ok" | "yes" => (status::DONE, "marked done after a look at the screen"),
            "retry" | "again" | "redo" => (status::PENDING, "to be run again after a look at the screen"),
            "skip" | "no" => (status::SKIPPED, "skipped after a look at the screen"),
            other => return Err(KratosError::Denied(format!("resolve as done, retry or skip, not `{other}`"))),
        };
        row.status = state.into();
        row.evidence = evidence.into();
        row.state = json!({});
        row.checkpoint_ms = Some(now_ms());
        store.save_step(&row).map_err(mem_err)?;
        Ok(format!("Plan #{id} step {key}: {evidence}."))
    }

    /// A step waiting for a confirmation now waits for this card.
    fn follow_card(&self, id: i64, key: &str, card: &str) {
        let Ok(store) = self.store() else { return };
        let Ok(rows) = store.steps(id) else { return };
        if let Some(mut row) = rows.into_iter().find(|r| r.key == key && r.status == status::CONFIRM) {
            row.state = keep_ask(&row.state);
            row.state["card"] = json!(card);
            row.state["card_ms"] = json!(now_ms());
            Self::save(&store, &row);
        }
    }

    /// The confirmed card of a step: run exactly that step, once.
    fn run_confirmed_step(&self, e: &CapabilityEngine, id: i64, key: &str) -> Result<CapabilityOutcome> {
        // Another branch of the same plan may be mid-step on the worker: let it finish.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while lock(&self.busy).contains(&id) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let store = self.store()?;
        let plan = store.get(id).map_err(mem_err)?.ok_or_else(|| KratosError::Denied(format!("no plan #{id}")))?;
        if !plan.is_active() {
            return Err(KratosError::Denied(format!("plan #{id} is {}; the step does not run", plan.status)));
        }
        let nodes = Self::nodes(&store, id).map_err(KratosError::Backend)?;
        let node = nodes.into_iter().find(|n| n.row.key == key).ok_or_else(|| KratosError::Denied(format!("no step `{key}`")))?;
        if node.row.status != status::CONFIRM {
            return Err(KratosError::Denied(format!("step {key} is {}, not waiting for a confirmation", node.row.status)));
        }
        let line = self.execute(e, &store, &plan, node.row, &node.step, true);
        Ok(CapabilityOutcome::with_data(format!("Plan #{id} step {key}: {line}"), json!({ "id": id, "step": key })))
    }
}

fn waiting_detail(nodes: &[Node]) -> String {
    nodes
        .iter()
        .filter_map(|n| match n.row.status.as_str() {
            status::WATCHING => Some(format!("step {} {}", n.row.key, WatchState::from_json(&n.row.state).note)),
            status::CONFIRM => Some(format!("step {} awaits your confirmation", n.row.key)),
            status::UNCERTAIN => Some(format!("step {} outcome uncertain: {}", n.row.key, n.row.evidence)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("; ")
}

// ---------------------------------------------------------------------------
// Capability operations
// ---------------------------------------------------------------------------

/// `macro_protocol` operations handled here.
pub fn is_plan_op(a: &Args) -> bool {
    a.op("").starts_with("plan")
}

const USAGE: &str = "plan_create {goal, steps:[{key?, kind: capability|directive|say|watch_until, after?:[keys], …}], max_minutes?, \
                     max_iterations?} | plans | plan_status {id} | plan_cancel {id} | plan_resolve {id, step, as: done|retry|skip}";

fn plan_id(a: &Args) -> Result<i64> {
    a.any_str(&["id", "plan", "plan_id"])
        .and_then(|s| s.trim().trim_start_matches('#').parse::<i64>().ok())
        .ok_or_else(|| KratosError::Denied("which plan? (`id`)".into()))
}

fn plan_line(p: &PlanRow) -> String {
    let detail = if p.detail.is_empty() { String::new() } else { format!(" — {}", crate::host::truncate(&p.detail, 100)) };
    format!("#{} {} [{}]{detail}", p.id, crate::host::truncate(&p.goal, 60), p.status)
}

fn step_view(row: &PlanStepRow) -> Value {
    let step = serde_json::from_value::<Step>(row.spec.clone()).ok();
    let mut v = json!({
        "key": row.key,
        "does": step.as_ref().map(Step::describe).unwrap_or_default(),
        "after": step.as_ref().map(|s| s.after.clone()).unwrap_or_default(),
        "status": row.status,
        "attempts": row.attempts,
        "result": row.result,
        "evidence": row.evidence,
        "checkpoint_ms": row.checkpoint_ms,
    });
    if row.iterations > 0 {
        v["iterations"] = json!(row.iterations);
    }
    if row.status == status::WATCHING {
        let st = WatchState::from_json(&row.state);
        v["watch"] = json!({ "checks": st.checks, "next_ms": st.next_ms, "note": st.note });
    }
    v
}

pub fn macro_plans(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let hub = &e.plans;
    let op = a.op("plans");
    // Asking about the plans brings back the cards nobody answered.
    use kratos_core::autopilot::{current, Origin};
    if matches!(op.as_str(), "plans" | "plan_list" | "plan_status" | "plan_show") && matches!(current(), Origin::Hud | Origin::Voice) {
        hub.owner_back();
    }
    match op.as_str() {
        "plans" | "plan_list" | "plan_ls" => {
            let plans = hub.list(10)?;
            if plans.is_empty() {
                return outcome("No long tasks yet.", json!({ "plans": [] }));
            }
            let summary = format!("{} long task(s): {}", plans.len(), plans.iter().map(plan_line).collect::<Vec<_>>().join(" | "));
            outcome(summary, json!({ "plans": plans }))
        }
        "plan_create" | "plan_add" | "plan_new" | "plan_start" | "plan" => {
            let goal = a.req_any(&["goal", "text", "name"])?;
            let raw = a.0.get("steps").ok_or_else(|| KratosError::Denied("`steps` is required".into()))?;
            let steps = super::parse_steps(raw).map_err(KratosError::Denied)?;
            validate(&steps).map_err(KratosError::Denied)?;
            let limits = PlanLimits::from_json(a.0);
            let lines: Vec<String> = steps.iter().map(|s| format!("{}) {}", s.key, s.describe_full())).collect();
            let summary = format!(
                "Start long task \"{goal}\" (up to {}, at most {} loop(s)): {}",
                super::human_secs(limits.max_secs),
                limits.max_iterations,
                lines.join("; ")
            );
            if !confirmed {
                crate::routines::fits_card("plan", &summary).map_err(KratosError::Denied)?;
            }
            // The card shows the exact plan; confirming stores this spec, nothing re-parsed differently.
            let pinned = json!({
                "op": "plan_create",
                "goal": goal,
                "steps": steps,
                "max_secs": limits.max_secs,
                "max_iterations": limits.max_iterations,
            });
            if let Some(pending) = e.confirm_always(
                confirmed,
                "macro_protocol",
                &pinned,
                summary,
                "Long tasks act on their own for hours; hold to approve this one. Steps that need a confirmation still ask.".into(),
            ) {
                return Ok(pending);
            }
            let id = hub.create(e, &goal, &steps, limits)?;
            if let Ok(Some((plan, _))) = hub.get(id) {
                PlanHub::feed(e, &plan, format!("created with {} step(s)", steps.len()), None);
            }
            outcome(format!("Long task #{id} started: {goal}. Ask for plan_status {{id: {id}}} any time."), json!({ "id": id }))
        }
        "plan_status" | "plan_show" | "plan_get" => {
            let id = plan_id(a)?;
            let (plan, steps) = hub.get(id)?.ok_or_else(|| KratosError::Denied(format!("no plan #{id}")))?;
            let done = steps.iter().filter(|s| matches!(s.status.as_str(), status::DONE | status::SKIPPED)).count();
            let current: Vec<String> = steps
                .iter()
                .filter(|s| !matches!(s.status.as_str(), status::DONE | status::SKIPPED | status::PENDING))
                .map(|s| {
                    let note = if s.status == status::WATCHING { WatchState::from_json(&s.state).note } else { s.result.clone() };
                    format!("step {} {}: {}", s.key, s.status, crate::host::truncate(&note, 100))
                })
                .collect();
            let summary = format!(
                "{} — {done}/{} steps done{}",
                plan_line(&plan),
                steps.len(),
                if current.is_empty() { String::new() } else { format!("; {}", current.join("; ")) }
            );
            outcome(summary, json!({ "plan": plan, "steps": steps.iter().map(step_view).collect::<Vec<_>>() }))
        }
        "plan_cancel" | "plan_stop" | "plan_delete" => {
            let id = plan_id(a)?;
            if hub.cancel(e, id, "cancelled on request")? {
                outcome(format!("Long task #{id} cancelled."), json!({ "id": id, "cancelled": true }))
            } else {
                Err(KratosError::Denied(format!("plan #{id} is not running")))
            }
        }
        "plan_resolve" => {
            let id = plan_id(a)?;
            let key = a.req_any(&["step", "key"])?;
            let how = a.any_str(&["as", "outcome", "decision"]).unwrap_or_default().to_lowercase();
            let line = hub.resolve(id, &key, &how)?;
            outcome(line, json!({ "id": id, "step": key, "as": how }))
        }
        "plan_step_confirm" => {
            let id = plan_id(a)?;
            let key = a.req_any(&["step", "key"])?;
            if !confirmed {
                // Only the local card reaches this with `confirmed`; anything else asks again.
                let pinned = json!({ "op": "plan_step_confirm", "id": id, "step": key });
                let summary = format!("Run step {key} of long task #{id}");
                if let Some(pending) = e.confirm_always(false, "macro_protocol", &pinned, summary, "Needs your local confirmation.".into())
                {
                    // The new card replaced the step's own: follow it instead.
                    if let Some(card) = pending.data.get("id").and_then(Value::as_str) {
                        hub.follow_card(id, &key, card);
                    }
                    return Ok(pending);
                }
            }
            hub.run_confirmed_step(e, id, &key)
        }
        other => Err(unknown_op("macro_protocol", other, USAGE)),
    }
}

/// A plan step in the owner's words.
fn step_label(row: &PlanStepRow) -> String {
    let Ok(step) = serde_json::from_value::<Step>(row.spec.clone()) else { return "A step".into() };
    match &step.action {
        StepAction::Capability { id, args } => kratos_core::phrases::phrase(id, args, &Value::Null).doing,
        StepAction::Directive { text } | StepAction::Say { text } => {
            kratos_core::phrases::sentence_case(&kratos_core::phrases::clip(text, 80))
        }
        StepAction::WatchUntil(_) => "Waiting for it to finish".into(),
    }
}

fn step_state(row: &PlanStepRow) -> StepState {
    match row.status.as_str() {
        status::RUNNING | status::WATCHING => StepState::Doing,
        status::DONE if row.evidence.starts_with("verified") => StepState::Checked,
        status::DONE | status::SKIPPED => StepState::Done,
        status::FAILED => StepState::Failed,
        status::CONFIRM => StepState::NeedsYou,
        status::UNCERTAIN => StepState::Unsure,
        _ => StepState::Waiting,
    }
}

#[cfg(test)]
mod tests;

//! Durable long tasks: the `plans` and `plan_steps` tables of `cerebro.db`.
//!
//! A plan is a DAG of steps owned by `kratos-actions`; this store only keeps
//! rows. Every step change is written (and committed) on its own, so a crash
//! or an app restart resumes at the last checkpoint. Like [`crate::RoutineStore`]
//! it opens its own WAL connection, so plans persist in every memory mode.

use crate::schema::PLAN_TABLES;
use crate::{MemoryError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// Finished (done, failed, cancelled) plans kept for `plan_status` / `plans`.
pub const MAX_FINISHED_PLANS: i64 = 50;

/// Plan statuses that are still alive (the runner drives them).
pub const ACTIVE_PLAN_STATUSES: [&str; 3] = ["pending", "running", "waiting"];

/// One stored plan. `spec` holds the plan options (caps, source sentence).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRow {
    pub id: i64,
    pub goal: String,
    pub status: String,
    pub spec: Value,
    pub created_at: i64,
    pub updated_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub detail: String,
}

impl PlanRow {
    pub fn is_active(&self) -> bool {
        ACTIVE_PLAN_STATUSES.contains(&self.status.as_str())
    }
}

/// One stored step: its definition (`spec`) and its checkpointed progress.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanStepRow {
    pub plan_id: i64,
    pub key: String,
    pub ord: i64,
    pub spec: Value,
    pub status: String,
    pub attempts: i64,
    pub iterations: i64,
    pub result: String,
    pub evidence: String,
    /// Runner state that must survive a restart (watch baselines, card ids).
    pub state: Value,
    /// When the current attempt began (unix ms).
    pub started_ms: Option<i64>,
    /// When this row was last checkpointed (unix ms).
    pub checkpoint_ms: Option<i64>,
}

pub struct PlanStore {
    conn: Mutex<Connection>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn is_terminal(status: &str) -> bool {
    matches!(status, "done" | "failed" | "cancelled")
}

const PLAN_COLS: &str = "id, goal, status, spec, created_at, updated_at, started_at, finished_at, detail";
const STEP_COLS: &str = "plan_id, key, ord, spec, status, attempts, iterations, result, evidence, state, started_ms, checkpoint_ms";

impl PlanStore {
    /// Open (creating the plan tables in) the Cerebro file at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // WAL lets this connection, Cerebro's and the routine store's share the file.
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        Self::init(conn)
    }

    /// A store that lives only in RAM (tests).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(PLAN_TABLES)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Insert a plan and its steps (`(key, spec)` in order) in one transaction.
    pub fn create(&self, goal: &str, spec: &Value, steps: &[(String, Value)]) -> Result<i64> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let t = now();
        tx.execute(
            "INSERT INTO plans (goal, status, spec, created_at, updated_at) VALUES (?1, 'pending', ?2, ?3, ?3)",
            params![goal, spec.to_string(), t],
        )?;
        let id = tx.last_insert_rowid();
        {
            let mut stmt = tx.prepare("INSERT INTO plan_steps (plan_id, key, ord, spec) VALUES (?1, ?2, ?3, ?4)")?;
            for (ord, (key, step)) in steps.iter().enumerate() {
                stmt.execute(params![id, key, ord as i64, step.to_string()])?;
            }
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn get(&self, id: i64) -> Result<Option<PlanRow>> {
        let conn = self.lock();
        Ok(conn.query_row(&format!("SELECT {PLAN_COLS} FROM plans WHERE id = ?1"), [id], plan_row).optional()?)
    }

    /// Newest first; `active_only` keeps pending / running / waiting plans.
    pub fn list(&self, limit: usize, active_only: bool) -> Result<Vec<PlanRow>> {
        let conn = self.lock();
        let filter = if active_only { "WHERE status IN ('pending', 'running', 'waiting')" } else { "" };
        let mut stmt = conn.prepare(&format!("SELECT {PLAN_COLS} FROM plans {filter} ORDER BY id DESC LIMIT ?1"))?;
        let rows = stmt.query_map([limit as i64], plan_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Active plans, oldest first (the order the runner drives them in).
    pub fn active(&self) -> Result<Vec<PlanRow>> {
        let mut rows = self.list(usize::MAX >> 1, true)?;
        rows.reverse();
        Ok(rows)
    }

    pub fn steps(&self, plan_id: i64) -> Result<Vec<PlanStepRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!("SELECT {STEP_COLS} FROM plan_steps WHERE plan_id = ?1 ORDER BY ord"))?;
        let rows = stmt.query_map([plan_id], step_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Change a plan's status. Leaving a terminal status is refused (a
    /// cancelled or finished plan never resumes); returns whether it changed.
    pub fn set_status(&self, id: i64, status: &str, detail: &str) -> Result<bool> {
        let conn = self.lock();
        let t = now();
        let current: Option<String> = conn.query_row("SELECT status FROM plans WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let Some(current) = current else { return Ok(false) };
        if is_terminal(&current) && current != status {
            return Ok(false);
        }
        let changed = conn.execute(
            "UPDATE plans SET status = ?2, detail = ?3, updated_at = ?4,
                 started_at = CASE WHEN ?2 = 'running' AND started_at IS NULL THEN ?4 ELSE started_at END,
                 finished_at = CASE WHEN ?2 IN ('done', 'failed', 'cancelled') THEN COALESCE(finished_at, ?4) ELSE finished_at END
             WHERE id = ?1",
            params![id, status, detail, t],
        )?;
        drop(conn);
        if is_terminal(status) {
            // its result is still about to be read, whatever its age
            self.prune_keeping(MAX_FINISHED_PLANS, Some(id))?;
        }
        Ok(changed > 0)
    }

    /// Checkpoint one step (every progress field) and touch its plan.
    pub fn save_step(&self, step: &PlanStepRow) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE plan_steps SET status = ?3, attempts = ?4, iterations = ?5, result = ?6, evidence = ?7, state = ?8,
                 started_ms = ?9, checkpoint_ms = ?10
             WHERE plan_id = ?1 AND key = ?2",
            params![
                step.plan_id,
                step.key,
                step.status,
                step.attempts,
                step.iterations,
                step.result,
                step.evidence,
                step.state.to_string(),
                step.started_ms,
                step.checkpoint_ms
            ],
        )?;
        if changed == 0 {
            return Err(MemoryError::Other(format!("plan {} has no step `{}`", step.plan_id, step.key)));
        }
        tx.execute("UPDATE plans SET updated_at = ?2 WHERE id = ?1", params![step.plan_id, now()])?;
        tx.commit()?;
        Ok(())
    }

    /// Keep the `keep` most recently finished plans; older ones and their steps go.
    pub fn prune(&self, keep: i64) -> Result<usize> {
        self.prune_keeping(keep, None)
    }

    /// [`prune`](Self::prune), with `just_closed` counted as the newest.
    fn prune_keeping(&self, keep: i64, just_closed: Option<i64>) -> Result<usize> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let doomed = "SELECT id FROM plans WHERE status IN ('done', 'failed', 'cancelled')
             ORDER BY id = ?2 DESC, COALESCE(finished_at, updated_at) DESC, id DESC LIMIT -1 OFFSET ?1";
        let which = [keep, just_closed.unwrap_or(-1)];
        tx.execute(&format!("DELETE FROM plan_steps WHERE plan_id IN ({doomed})"), which)?;
        let gone = tx.execute(&format!("DELETE FROM plans WHERE id IN ({doomed})"), which)?;
        tx.commit()?;
        Ok(gone)
    }
}

fn json_col(text: String) -> Value {
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

fn plan_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlanRow> {
    Ok(PlanRow {
        id: r.get(0)?,
        goal: r.get(1)?,
        status: r.get(2)?,
        spec: json_col(r.get(3)?),
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
        started_at: r.get(6)?,
        finished_at: r.get(7)?,
        detail: r.get(8)?,
    })
}

fn step_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlanStepRow> {
    Ok(PlanStepRow {
        plan_id: r.get(0)?,
        key: r.get(1)?,
        ord: r.get(2)?,
        spec: json_col(r.get(3)?),
        status: r.get(4)?,
        attempts: r.get(5)?,
        iterations: r.get(6)?,
        result: r.get(7)?,
        evidence: r.get(8)?,
        state: json_col(r.get(9)?),
        started_ms: r.get(10)?,
        checkpoint_ms: r.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn two_steps() -> Vec<(String, Value)> {
        vec![("open".into(), json!({"kind": "capability", "id": "open_app"})), ("wait".into(), json!({"kind": "watch_until"}))]
    }

    #[test]
    fn plans_and_steps_round_trip_beside_cerebro() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cerebro.db");
        let cerebro = crate::Cerebro::open(&path).unwrap();
        cerebro.remember("likes lofi", "preference", "test", 0.5).unwrap();
        let store = PlanStore::open(&path).unwrap();
        let id = store.create("reply until they answer", &json!({"max_secs": 3600}), &two_steps()).unwrap();
        let mut steps = store.steps(id).unwrap();
        assert_eq!(steps.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["open", "wait"]);
        steps[0].status = "done".into();
        steps[0].attempts = 1;
        steps[0].result = "opened".into();
        steps[0].checkpoint_ms = Some(42);
        steps[1].state = json!({"baseline": 3});
        store.save_step(&steps[0]).unwrap();
        store.save_step(&steps[1]).unwrap();
        assert!(store.set_status(id, "running", "").unwrap());
        drop(store);

        let again = PlanStore::open(&path).unwrap();
        let plan = again.get(id).unwrap().unwrap();
        assert_eq!((plan.status.as_str(), plan.spec["max_secs"].as_i64()), ("running", Some(3600)));
        assert!(plan.started_at.is_some() && plan.is_active());
        let steps = again.steps(id).unwrap();
        assert_eq!((steps[0].status.as_str(), steps[0].attempts, steps[0].checkpoint_ms), ("done", 1, Some(42)));
        assert_eq!(steps[1].state["baseline"], 3);
        assert_eq!(again.active().unwrap().len(), 1);
        assert_eq!(cerebro.search("lofi", 3).unwrap().len(), 1, "Cerebro keeps working beside the plan tables");
    }

    #[test]
    fn a_finished_plan_never_becomes_active_again() {
        let store = PlanStore::open_in_memory().unwrap();
        let id = store.create("g", &json!({}), &two_steps()).unwrap();
        assert!(store.set_status(id, "cancelled", "stopped").unwrap());
        assert!(!store.set_status(id, "running", "").unwrap(), "cancelled plans do not resume");
        let plan = store.get(id).unwrap().unwrap();
        assert_eq!((plan.status.as_str(), plan.detail.as_str()), ("cancelled", "stopped"));
        assert!(plan.finished_at.is_some());
        assert!(store.active().unwrap().is_empty());
        let missing = PlanStepRow { key: "nope".into(), ..store.steps(id).unwrap()[0].clone() };
        assert!(store.save_step(&missing).is_err());
    }

    #[test]
    fn finished_plans_are_bounded() {
        let store = PlanStore::open_in_memory().unwrap();
        let live = store.create("live", &json!({}), &two_steps()).unwrap();
        for i in 0..(MAX_FINISHED_PLANS + 5) {
            let id = store.create(&format!("p{i}"), &json!({}), &two_steps()).unwrap();
            store.set_status(id, "done", "").unwrap();
        }
        let all = store.list(1000, false).unwrap();
        assert_eq!(all.len() as i64, MAX_FINISHED_PLANS + 1);
        assert!(all.iter().any(|p| p.id == live), "active plans are never pruned");
        assert!(store.steps(2).unwrap().is_empty(), "pruned plans lose their steps too");
        // the oldest plan finishes last: its result must still be there to read
        assert!(store.set_status(live, "done", "they answered").unwrap());
        assert_eq!(store.get(live).unwrap().unwrap().detail, "they answered");
        assert_eq!(store.steps(live).unwrap().len(), 2);
        assert_eq!(store.list(1000, false).unwrap().len() as i64, MAX_FINISHED_PLANS);
    }
}

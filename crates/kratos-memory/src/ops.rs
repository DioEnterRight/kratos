//! Operational tables that live in `cerebro.db` in every memory mode.
//!
//! Routines are commands the user gave, not memories, so they stay on disk
//! even when memory is short-term or off. [`RoutineStore`] opens its own
//! connection to the Cerebro file (WAL, busy timeout) and only touches the
//! `routines` and `routine_runs` tables, which it creates on first use.

use crate::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// Runs kept per routine in `routine_runs`.
pub const MAX_RUNS_PER_ROUTINE: i64 = 50;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS routines (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    spec TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_run INTEGER,
    run_count INTEGER NOT NULL DEFAULT 0,
    last_status TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS routine_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    routine_id INTEGER NOT NULL,
    at INTEGER NOT NULL,
    ok INTEGER NOT NULL,
    detail TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS routine_runs_by_routine ON routine_runs(routine_id, at);
";

/// One stored routine. `spec` is the routine's JSON (trigger and steps),
/// owned by `kratos-actions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutineRow {
    pub id: i64,
    pub name: String,
    pub spec: serde_json::Value,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_run: Option<i64>,
    pub run_count: i64,
    pub last_status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutineRun {
    pub routine_id: i64,
    pub at: i64,
    pub ok: bool,
    pub detail: String,
}

pub struct RoutineStore {
    conn: Mutex<Connection>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl RoutineStore {
    /// Open (creating the tables in) the Cerebro file at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // WAL lets this connection and Cerebro's write the same file.
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        Self::init(conn)
    }

    /// A store that lives only in RAM (tests).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn insert(&self, name: &str, spec: &serde_json::Value, enabled: bool) -> Result<i64> {
        let conn = self.lock();
        let t = now();
        conn.execute(
            "INSERT INTO routines (name, spec, enabled, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![name, spec.to_string(), enabled, t],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list(&self) -> Result<Vec<RoutineRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, spec, enabled, created_at, updated_at, last_run, run_count, last_status FROM routines ORDER BY id",
        )?;
        let rows = stmt.query_map([], row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<RoutineRow>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT id, name, spec, enabled, created_at, updated_at, last_run, run_count, last_status FROM routines WHERE id = ?1",
                [id],
                row,
            )
            .optional()?)
    }

    pub fn set_enabled(&self, id: i64, enabled: bool) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.execute("UPDATE routines SET enabled = ?2, updated_at = ?3 WHERE id = ?1", params![id, enabled, now()])? > 0)
    }

    pub fn update_spec(&self, id: i64, name: &str, spec: &serde_json::Value) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.execute(
            "UPDATE routines SET name = ?2, spec = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, name, spec.to_string(), now()],
        )? > 0)
    }

    pub fn delete(&self, id: i64) -> Result<bool> {
        let conn = self.lock();
        conn.execute("DELETE FROM routine_runs WHERE routine_id = ?1", [id])?;
        Ok(conn.execute("DELETE FROM routines WHERE id = ?1", [id])? > 0)
    }

    /// Log one run (bounded history) and update the routine's counters.
    pub fn record_run(&self, id: i64, at: i64, ok: bool, detail: &str) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO routine_runs (routine_id, at, ok, detail) VALUES (?1, ?2, ?3, ?4)", params![id, at, ok, detail])?;
        tx.execute(
            "DELETE FROM routine_runs WHERE routine_id = ?1 AND id NOT IN
               (SELECT id FROM routine_runs WHERE routine_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2)",
            params![id, MAX_RUNS_PER_ROUTINE],
        )?;
        tx.execute(
            "UPDATE routines SET last_run = ?2, run_count = run_count + 1, last_status = ?3 WHERE id = ?1",
            params![id, at, if ok { "ok".to_string() } else { format!("failed: {detail}") }],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn runs(&self, id: i64, limit: usize) -> Result<Vec<RoutineRun>> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT routine_id, at, ok, detail FROM routine_runs WHERE routine_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2")?;
        let rows = stmt.query_map(params![id, limit as i64], |r| {
            Ok(RoutineRun { routine_id: r.get(0)?, at: r.get(1)?, ok: r.get::<_, i64>(2)? != 0, detail: r.get(3)? })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRow> {
    let spec: String = r.get(2)?;
    Ok(RoutineRow {
        id: r.get(0)?,
        name: r.get(1)?,
        spec: serde_json::from_str(&spec).unwrap_or(serde_json::Value::Null),
        enabled: r.get::<_, i64>(3)? != 0,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
        last_run: r.get(6)?,
        run_count: r.get(7)?,
        last_status: r.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routines_round_trip_on_disk_beside_cerebro() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cerebro.db");
        let cerebro = crate::Cerebro::open(&path).unwrap();
        cerebro.remember("likes lofi", "preference", "test", 0.5).unwrap();
        let store = RoutineStore::open(&path).unwrap();
        let spec = json!({"trigger": {"kind": "login"}, "steps": [{"kind": "capability", "id": "open_app", "args": {"app": "code"}}]});
        let id = store.insert("Morning", &spec, true).unwrap();
        assert!(store.set_enabled(id, false).unwrap());
        store.record_run(id, 100, true, "opened").unwrap();
        store.record_run(id, 200, false, "blocked").unwrap();
        drop(store);
        let again = RoutineStore::open(&path).unwrap();
        let rows = again.list().unwrap();
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!((r.name.as_str(), r.enabled, r.run_count, r.last_run), ("Morning", false, 2, Some(200)));
        assert_eq!(r.spec, spec);
        assert!(r.last_status.starts_with("failed"));
        assert_eq!(again.runs(id, 10).unwrap().len(), 2);
        assert_eq!(cerebro.search("lofi", 3).unwrap().len(), 1, "Cerebro keeps working beside the routine tables");
        assert!(again.update_spec(id, "Morning v2", &json!({"x": 1})).unwrap());
        assert_eq!(again.get(id).unwrap().unwrap().name, "Morning v2");
        assert!(again.delete(id).unwrap());
        assert!(again.list().unwrap().is_empty() && again.runs(id, 10).unwrap().is_empty());
    }

    #[test]
    fn run_history_is_bounded() {
        let store = RoutineStore::open_in_memory().unwrap();
        let id = store.insert("Loop", &json!({}), true).unwrap();
        for i in 0..(MAX_RUNS_PER_ROUTINE + 20) {
            store.record_run(id, i, true, "ok").unwrap();
        }
        assert_eq!(store.runs(id, 500).unwrap().len() as i64, MAX_RUNS_PER_ROUTINE);
        assert_eq!(store.get(id).unwrap().unwrap().run_count, MAX_RUNS_PER_ROUTINE + 20);
    }
}

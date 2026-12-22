//! Memory modes and the [`MemoryRouter`].
//!
//! Cerebro holds two kinds of data: *memory* (facts, preferences, people,
//! projects, episodes and the conversation log) and *operational* state
//! (reminders, macros, clipboard history, timers, caches in `kv`). The router
//! sends memory to the store the configured [`MemoryMode`] picks and keeps
//! operational state on disk in every mode, so turning memory off never loses
//! a reminder.
//!
//! | mode         | memories + turn log                    | operational |
//! |--------------|----------------------------------------|-------------|
//! | `long_term`  | the on-disk `cerebro.db`               | disk        |
//! | `short_term` | an in-RAM SQLite store, gone on exit   | disk        |
//! | `off`        | nothing is stored and nothing recalled | disk        |
//!
//! Switching mode at runtime never deletes the disk store: long → short stops
//! writing to disk (the disk data stays untouched for later), → off stops
//! recall too. Leaving short-term drops the RAM store.
//!
//! Other subsystems that keep a personal trail (the wake/activity log) use
//! [`MemoryRouter::log_activity`] / [`MemoryRouter::recent_activity`] so the
//! trail follows the mode as well.

use crate::{
    unix_secs, Cerebro, CerebroOptions, EntityLink, ForgetPreview, MaintenanceReport, MemoryError, MemoryRecord, NewMemory, RecallOptions,
    RememberReport, Result, SearchHit, Turn,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// `kv` key of the activity trail inside the episodic store.
pub const ACTIVITY_KEY: &str = "activity:log";
/// Entries the activity trail keeps.
pub const ACTIVITY_MAX: usize = 1000;

/// Where memories go. `[memory] mode` in kratos.toml.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryMode {
    /// Facts, preferences and the conversation log persist across restarts.
    #[default]
    LongTerm,
    /// Remembered for this session only, in RAM; nothing is written to disk.
    ShortTerm,
    /// No memory: nothing is stored or recalled.
    Off,
}

impl MemoryMode {
    pub const ALL: [MemoryMode; 3] = [MemoryMode::LongTerm, MemoryMode::ShortTerm, MemoryMode::Off];

    /// Accepts the config spelling and the spoken/typed aliases.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match t.as_str() {
            "long_term" | "longterm" | "long" | "ltm" | "persistent" | "permanent" | "on" | "full" => Some(Self::LongTerm),
            "short_term" | "shortterm" | "short" | "stm" | "session" | "ram" | "temporary" | "temp" => Some(Self::ShortTerm),
            "off" | "none" | "no" | "no_memory" | "disabled" | "disable" | "incognito" | "private" => Some(Self::Off),
            _ => None,
        }
    }

    /// The kratos.toml value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LongTerm => "long_term",
            Self::ShortTerm => "short_term",
            Self::Off => "off",
        }
    }

    /// Segment label in the HUD.
    pub fn label(self) -> &'static str {
        match self {
            Self::LongTerm => "LONG-TERM",
            Self::ShortTerm => "SHORT-TERM",
            Self::Off => "NO MEMORY",
        }
    }

    /// Top-bar chip text.
    pub fn chip(self) -> &'static str {
        match self {
            Self::LongTerm => "LTM",
            Self::ShortTerm => "STM",
            Self::Off => "OFF",
        }
    }

    /// One-line explanation shown under the selector.
    pub fn explain(self) -> &'static str {
        match self {
            Self::LongTerm => "Learns facts, preferences and projects and keeps them on this PC across restarts.",
            Self::ShortTerm => "Remembers this session only, in RAM. Nothing is written to disk; gone when KRATOS exits.",
            Self::Off => "Stores and recalls nothing. Each conversation starts fresh.",
        }
    }

    /// Memories are kept at all (in RAM or on disk).
    pub fn stores(self) -> bool {
        self != Self::Off
    }

    /// Memories survive a restart.
    pub fn persists(self) -> bool {
        self == Self::LongTerm
    }
}

impl std::fmt::Display for MemoryMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Counts for the HUD, doctor and the memory sheet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouterStats {
    pub mode: MemoryMode,
    /// Memories in the store the mode uses (0 when off).
    pub memories: u64,
    pub pinned: u64,
    pub turns: u64,
    /// Memories in `cerebro.db`, whatever the mode (kept untouched when not long-term).
    pub disk_memories: u64,
    pub disk_turns: u64,
    /// Open reminders (operational, always on disk).
    pub reminders_open: u64,
}

/// What "forget everything" removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WipeReport {
    pub memories: u64,
    pub turns: u64,
}

/// One entry of the activity trail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub kind: String,
    pub detail: String,
    pub at: i64,
}

/// Routes memory calls by [`MemoryMode`]; operational state always goes to disk.
pub struct MemoryRouter {
    disk: Arc<Cerebro>,
    mode: RwLock<MemoryMode>,
    ram: Mutex<Option<Arc<Cerebro>>>,
    /// "Off the record": exchanges left that are not captured (the one that
    /// asked, then the next).
    skip_next: AtomicU8,
}

impl MemoryRouter {
    pub fn new(disk: Arc<Cerebro>, mode: MemoryMode) -> Self {
        Self { disk, mode: RwLock::new(mode), ram: Mutex::new(None), skip_next: AtomicU8::new(0) }
    }

    /// Do not capture facts from the current exchange or the next one ("off the record").
    pub fn skip_next_capture(&self) {
        self.skip_next.store(2, Ordering::SeqCst);
    }

    /// True for the two exchanges after [`Self::skip_next_capture`].
    pub fn take_skip_capture(&self) -> bool {
        self.skip_next.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok()
    }

    pub fn mode(&self) -> MemoryMode {
        self.mode.read().map(|m| *m).unwrap_or_else(|p| *p.into_inner())
    }

    /// Switch mode at runtime; returns the previous mode. Never touches the
    /// disk store's data. Leaving short-term drops the RAM store.
    pub fn set_mode(&self, mode: MemoryMode) -> MemoryMode {
        let previous = match self.mode.write() {
            Ok(mut m) => std::mem::replace(&mut *m, mode),
            Err(p) => std::mem::replace(&mut *p.into_inner(), mode),
        };
        if mode != MemoryMode::ShortTerm {
            if let Ok(mut ram) = self.ram.lock() {
                *ram = None;
            }
        }
        previous
    }

    /// The on-disk store: reminders, macros, clipboard history, timers and
    /// other operational state live here in every mode.
    pub fn disk(&self) -> &Arc<Cerebro> {
        &self.disk
    }

    /// The store memories go to in the current mode (`None` = off).
    pub fn store(&self) -> Option<Arc<Cerebro>> {
        match self.mode() {
            MemoryMode::LongTerm => Some(self.disk.clone()),
            MemoryMode::Off => None,
            MemoryMode::ShortTerm => {
                let mut ram = self.ram.lock().ok()?;
                if ram.is_none() {
                    let opts = self.disk.options().unwrap_or_else(|_| CerebroOptions::default());
                    match Cerebro::open_in_memory_with(opts) {
                        Ok(c) => *ram = Some(Arc::new(c)),
                        Err(_) => return None,
                    }
                }
                ram.clone()
            }
        }
    }

    /// Run `f` on the current store; `Ok(None)` when memory is off.
    pub fn with_store<R>(&self, f: impl FnOnce(&Cerebro) -> Result<R>) -> Result<Option<R>> {
        match self.store() {
            Some(store) => f(&store).map(Some),
            None => Ok(None),
        }
    }

    // ---- memories ---------------------------------------------------------

    /// Store a memory; `Ok(None)` when memory is off (nothing stored).
    pub fn remember(&self, new: NewMemory) -> Result<Option<RememberReport>> {
        self.with_store(|s| s.remember_with(new))
    }

    pub fn recall(&self, query: &str, opts: &RecallOptions) -> Result<Vec<SearchHit>> {
        Ok(self.with_store(|s| s.recall(query, opts))?.unwrap_or_default())
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        Ok(self.with_store(|s| s.search(query, limit))?.unwrap_or_default())
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<SearchHit>> {
        Ok(self.with_store(|s| s.recent(limit))?.unwrap_or_default())
    }

    pub fn entity_links(&self, query: &str, limit: usize) -> Result<Vec<EntityLink>> {
        Ok(self.with_store(|s| s.entity_links(query, limit))?.unwrap_or_default())
    }

    /// Pinned core facts first, then memories relevant to `query`, within
    /// `budget_chars`. Empty when off or nothing is stored.
    pub fn summary_bundle(&self, query: &str, budget_chars: usize) -> Result<String> {
        Ok(self.with_store(|s| s.summary_bundle(query, budget_chars))?.unwrap_or_default())
    }

    pub fn context_bundle(&self, query: &str, limit: usize) -> Result<String> {
        Ok(self.with_store(|s| s.context_bundle(query, limit))?.unwrap_or_default())
    }

    pub fn get(&self, id: i64) -> Result<Option<MemoryRecord>> {
        Ok(self.with_store(|s| s.get(id))?.flatten())
    }

    /// Newest first; `query` empty = everything, otherwise ranked recall.
    pub fn browse(&self, query: &str, limit: usize) -> Result<Vec<MemoryRecord>> {
        let Some(store) = self.store() else { return Ok(Vec::new()) };
        let limit = limit.clamp(1, 500);
        if query.trim().is_empty() {
            let mut pinned = store.pinned(limit)?;
            let pinned_ids: Vec<i64> = pinned.iter().map(|p| p.id).collect();
            let rest = store.list(&RecallOptions::new(limit), 0)?;
            pinned.extend(rest.into_iter().filter(|r| !pinned_ids.contains(&r.id)));
            pinned.truncate(limit);
            return Ok(pinned);
        }
        let hits = store.recall(query, &RecallOptions::new(limit).no_touch())?;
        let mut out = Vec::with_capacity(hits.len());
        for h in hits {
            if let Some(rec) = store.get(h.id)? {
                out.push(rec);
            }
        }
        Ok(out)
    }

    pub fn pinned(&self, limit: usize) -> Result<Vec<MemoryRecord>> {
        Ok(self.with_store(|s| s.pinned(limit))?.unwrap_or_default())
    }

    pub fn pin(&self, id: i64, pinned: bool) -> Result<bool> {
        Ok(self.with_store(|s| s.pin(id, pinned))?.unwrap_or(false))
    }

    pub fn update_content(&self, id: i64, content: &str) -> Result<bool> {
        Ok(self.with_store(|s| s.update_content(id, content))?.unwrap_or(false))
    }

    pub fn set_importance(&self, id: i64, importance: f32) -> Result<bool> {
        Ok(self.with_store(|s| s.set_importance(id, importance))?.unwrap_or(false))
    }

    pub fn forget(&self, id: i64) -> Result<bool> {
        Ok(self.with_store(|s| s.forget(id))?.unwrap_or(false))
    }

    pub fn forget_ids(&self, ids: &[i64]) -> Result<usize> {
        Ok(self.with_store(|s| s.forget_ids(ids))?.unwrap_or(0))
    }

    pub fn forget_preview(&self, query: &str, limit: usize) -> Result<ForgetPreview> {
        Ok(self.with_store(|s| s.forget_preview(query, limit))?.unwrap_or_else(|| ForgetPreview {
            query: query.trim().to_string(),
            candidates: Vec::new(),
            ids: Vec::new(),
            pinned: 0,
        }))
    }

    /// Forget every memory (pinned too), the conversation log and the
    /// activity trail of the current mode's store. Reminders, macros,
    /// clipboard history and other operational state are kept. In
    /// short-term mode only the RAM store is wiped; the disk is untouched.
    pub fn forget_everything(&self) -> Result<WipeReport> {
        Ok(self
            .with_store(|s| {
                let ids = s.all_memory_ids()?;
                let memories = s.forget_ids(&ids)? as u64;
                let turns = s.clear_turns()?;
                let _ = s.kv_delete(ACTIVITY_KEY)?;
                let _ = s.learn_clear()?;
                let _ = s.kv_delete("playbooks")?;
                let _ = s.maintain(u64::MAX);
                Ok(WipeReport { memories, turns })
            })?
            .unwrap_or_default())
    }

    /// Prune, merge near-duplicates and tidy the current store.
    pub fn consolidate(&self, max_entries: u64) -> Result<Option<(MaintenanceReport, usize)>> {
        self.with_store(|s| {
            let merged = s.dedupe_pass(400, 0.93)?;
            let _ = s.decay_unused(90 * 86_400, 0.8)?;
            let report = s.maintain(max_entries)?;
            Ok((report, merged))
        })
    }

    // ---- conversation log -------------------------------------------------

    /// Append one turn; `Ok(None)` when off.
    pub fn log_turn(&self, role: &str, content: &str) -> Result<Option<i64>> {
        self.with_store(|s| s.log_turn(role, content))
    }

    pub fn recent_turns(&self, limit: usize) -> Result<Vec<Turn>> {
        Ok(self.with_store(|s| s.recent_turns(limit))?.unwrap_or_default())
    }

    /// Turns logged in `[from, to)` (unix seconds), oldest first.
    pub fn turns_between(&self, from: i64, to: i64, limit: usize) -> Result<Vec<Turn>> {
        Ok(self.with_store(|s| s.turns_between(from, to, limit))?.unwrap_or_default())
    }

    // ---- activity trail (wake log, app usage …) ---------------------------

    /// Append to the activity trail of the current mode's store (on disk in
    /// long-term, RAM in short-term, nowhere when off). Returns whether it
    /// was kept. Callers redact secrets before logging.
    pub fn log_activity(&self, kind: &str, detail: &str) -> Result<bool> {
        let (kind, detail) = (kind.trim(), detail.trim());
        if kind.is_empty() {
            return Err(MemoryError::Other("activity kind is empty".into()));
        }
        let entry = serde_json::json!({ "kind": kind, "detail": detail, "at": unix_secs() });
        Ok(self.with_store(|s| s.kv_push_bounded(ACTIVITY_KEY, entry, ACTIVITY_MAX))?.is_some())
    }

    /// Newest last, at most `limit` entries.
    pub fn recent_activity(&self, limit: usize) -> Result<Vec<Activity>> {
        let items = self.with_store(|s| s.kv_get(ACTIVITY_KEY))?.flatten();
        // stored newest first
        let mut out: Vec<Activity> = items.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        out.truncate(limit);
        out.reverse();
        Ok(out)
    }

    // ---- self-learn (lessons KRATOS discovered) ---------------------------

    /// Save a lesson; `Ok(None)` when memory is off (nothing stored). Callers
    /// redact secrets first.
    pub fn learn_save(&self, subject: &str, lesson: &str, source: &str) -> Result<Option<crate::LearningSaved>> {
        self.with_store(|s| s.learn_save(subject, lesson, source))
    }

    /// Every lesson of the current store, newest first (empty when off).
    pub fn learn_list(&self) -> Result<Vec<crate::Learning>> {
        Ok(self.with_store(|s| s.learn_list())?.unwrap_or_default())
    }

    /// Lessons relevant to `task`, best first (empty when off); they count as used.
    pub fn learn_relevant(&self, task: &str, limit: usize) -> Result<Vec<crate::Learning>> {
        Ok(self.with_store(|s| s.learn_relevant(task, limit, true))?.unwrap_or_default())
    }

    /// Owner edit of one lesson; `Ok(false)` when missing or memory is off.
    pub fn learn_edit(&self, id: i64, subject: Option<&str>, lesson: &str) -> Result<bool> {
        Ok(self.with_store(|s| s.learn_edit(id, subject, lesson))?.unwrap_or(false))
    }

    /// Delete one lesson.
    pub fn learn_delete(&self, id: i64) -> Result<bool> {
        Ok(self.with_store(|s| s.learn_delete(id))?.unwrap_or(false))
    }

    /// Delete every lesson of the current store; returns how many.
    pub fn learn_clear(&self) -> Result<usize> {
        Ok(self.with_store(|s| s.learn_clear())?.unwrap_or(0))
    }

    // ---- stats ------------------------------------------------------------

    pub fn stats(&self) -> Result<RouterStats> {
        let mode = self.mode();
        let disk = self.disk.stats()?;
        let mut out = RouterStats {
            mode,
            disk_memories: disk.memories,
            disk_turns: disk.turns,
            reminders_open: disk.reminders_open,
            ..RouterStats::default()
        };
        match mode {
            MemoryMode::LongTerm => {
                out.memories = disk.memories;
                out.pinned = disk.pinned;
                out.turns = disk.turns;
            }
            MemoryMode::ShortTerm => {
                if let Some(store) = self.store() {
                    let s = store.stats()?;
                    out.memories = s.memories;
                    out.pinned = s.pinned;
                    out.turns = s.turns;
                }
            }
            MemoryMode::Off => {}
        }
        Ok(out)
    }
}

impl Cerebro {
    /// Every memory id, pinned included.
    pub fn all_memory_ids(&self) -> Result<Vec<i64>> {
        let inner = self.lock()?;
        let mut stmt = inner.conn.prepare_cached("SELECT id FROM memories")?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Append a turn with an explicit timestamp (imports, backfills).
    pub fn log_turn_at(&self, role: &str, content: &str, at: i64) -> Result<i64> {
        let content = content.trim();
        if content.is_empty() {
            return Err(MemoryError::Other("cannot log an empty turn".into()));
        }
        let inner = self.lock()?;
        inner
            .conn
            .prepare_cached("INSERT INTO turns(role, content, created_at) VALUES (?1, ?2, ?3)")?
            .execute(params![role, content, at])?;
        Ok(inner.conn.last_insert_rowid())
    }

    /// Delete the whole conversation log; returns how many turns were removed.
    pub fn clear_turns(&self) -> Result<u64> {
        let inner = self.lock()?;
        Ok(inner.conn.execute("DELETE FROM turns", [])? as u64)
    }

    /// Turns logged in `[from, to)`, oldest first.
    pub fn turns_between(&self, from: i64, to: i64, limit: usize) -> Result<Vec<Turn>> {
        let inner = self.lock()?;
        let mut stmt = inner.conn.prepare_cached(
            "SELECT id, role, content, created_at FROM turns WHERE created_at >= ?1 AND created_at < ?2 ORDER BY id ASC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![from, to, limit.clamp(1, 5000) as i64], |r| {
            Ok(Turn { id: r.get(0)?, role: r.get(1)?, content: r.get(2)?, created_at: r.get(3)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Lower the importance of unpinned memories never recalled and unused
    /// for `idle_secs` (floor 0.05). Returns how many were decayed.
    pub fn decay_unused(&self, idle_secs: i64, factor: f32) -> Result<u64> {
        let mut inner = self.lock()?;
        inner.flush_touches()?;
        let cutoff = unix_secs() - idle_secs.max(0);
        let n = inner.conn.execute(
            "UPDATE memories SET importance = MAX(0.05, importance * ?1) WHERE pinned = 0 AND access_count = 0 AND last_used < ?2 AND importance > 0.05",
            params![f64::from(factor.clamp(0.0, 1.0)), cutoff],
        )? as u64;
        if n > 0 {
            // the in-memory index caches importance: rebuild it on next use
            inner.index = None;
        }
        Ok(n)
    }

    /// Merge near-duplicate unpinned memories of the same kind among the
    /// `scan` most recent ones: the more important (then newer) copy stays.
    /// Returns how many memories were removed.
    pub fn dedupe_pass(&self, scan: usize, min_cosine: f32) -> Result<usize> {
        let recent = self.list(&RecallOptions::new(scan.clamp(1, 5000)), 0)?;
        let mut removed: Vec<i64> = Vec::new();
        for rec in &recent {
            if rec.pinned || removed.contains(&rec.id) {
                continue;
            }
            let hits = self.recall(&rec.content, &RecallOptions::new(4).no_touch())?;
            for h in hits {
                if h.id == rec.id || h.pinned || removed.contains(&h.id) || h.kind != rec.kind || h.vector_similarity < min_cosine {
                    continue;
                }
                // keep the more important, then the newer one
                let drop_other = (rec.importance, rec.created_at, rec.id) >= (h.importance, h.created_at, h.id);
                removed.push(if drop_other { h.id } else { rec.id });
                if !drop_other {
                    break;
                }
            }
        }
        self.forget_ids(&removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk() -> (tempfile::TempDir, std::path::PathBuf, Arc<Cerebro>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cerebro.db");
        let c = Arc::new(Cerebro::open(&path).unwrap());
        (dir, path, c)
    }

    fn fact(text: &str) -> NewMemory {
        NewMemory::new(text).kind("fact").source("test").importance(0.7)
    }

    #[test]
    fn modes_parse_and_round_trip() {
        for m in MemoryMode::ALL {
            assert_eq!(MemoryMode::parse(m.as_str()), Some(m));
            assert!(!m.explain().is_empty() && !m.label().is_empty() && !m.chip().is_empty());
        }
        assert_eq!(MemoryMode::parse("Long-Term"), Some(MemoryMode::LongTerm));
        assert_eq!(MemoryMode::parse("short term"), Some(MemoryMode::ShortTerm));
        assert_eq!(MemoryMode::parse("no memory"), Some(MemoryMode::Off));
        assert_eq!(MemoryMode::parse("sometimes"), None);
        assert_eq!(MemoryMode::default(), MemoryMode::LongTerm);
    }

    #[test]
    fn long_term_writes_to_disk() {
        let (_dir, path, c) = disk();
        let r = MemoryRouter::new(c, MemoryMode::LongTerm);
        assert!(r.remember(fact("Dexter lives in Pune")).unwrap().is_some());
        r.log_turn("user", "hello").unwrap();
        drop(r);
        let reopened = Cerebro::open(&path).unwrap();
        assert_eq!(reopened.stats().unwrap().memories, 1);
        assert_eq!(reopened.stats().unwrap().turns, 1);
    }

    #[test]
    fn short_term_leaves_nothing_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cerebro.db");
        {
            let c = Arc::new(Cerebro::open(&path).unwrap());
            c.remember("an older long-term fact about rust", "fact", "test", 0.5).unwrap();
            let r = MemoryRouter::new(c, MemoryMode::ShortTerm);
            r.remember(fact("The session codename is bluebird")).unwrap();
            r.log_turn("user", "what is the codename").unwrap();
            r.log_activity("wake", "woke by voice").unwrap();
            assert_eq!(r.search("bluebird", 3).unwrap().len(), 1, "recall works inside the session");
            assert!(r.search("older long-term fact", 3).unwrap().is_empty(), "disk memories are not recalled in short-term");
            let s = r.stats().unwrap();
            assert_eq!((s.memories, s.turns, s.disk_memories, s.disk_turns), (1, 1, 1, 0));
            // operational state still goes to disk
            r.disk().reminder_add("call the bank", unix_secs() + 60).unwrap();
        }
        let reopened = Cerebro::open(&path).unwrap();
        let s = reopened.stats().unwrap();
        assert_eq!((s.memories, s.turns, s.reminders_open), (1, 0, 1), "only the old fact and the reminder are on disk");
        assert!(reopened.search("bluebird", 3).unwrap().is_empty());
        assert!(reopened.kv_get(ACTIVITY_KEY).unwrap().is_none());
    }

    #[test]
    fn short_term_with_a_fresh_profile_creates_no_memory_file() {
        // The router never opens files itself: a RAM store needs no path.
        let dir = tempfile::tempdir().unwrap();
        let r = MemoryRouter::new(Arc::new(Cerebro::open_in_memory().unwrap()), MemoryMode::ShortTerm);
        r.remember(fact("temporary")).unwrap();
        r.log_turn("user", "hi").unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn off_stores_and_recalls_nothing() {
        let (_dir, _path, c) = disk();
        c.remember("pre-existing fact about tea", "fact", "test", 0.9).unwrap();
        c.pin(1, true).unwrap();
        let r = MemoryRouter::new(c.clone(), MemoryMode::Off);
        assert!(r.remember(fact("I like coffee")).unwrap().is_none());
        assert!(r.log_turn("user", "hello").unwrap().is_none());
        assert!(!r.log_activity("wake", "x").unwrap());
        assert!(r.search("tea", 5).unwrap().is_empty());
        assert!(r.summary_bundle("tea", 1200).unwrap().is_empty());
        assert!(r.recent_turns(5).unwrap().is_empty());
        assert_eq!(r.forget_everything().unwrap(), WipeReport::default(), "off never wipes the disk");
        let s = c.stats().unwrap();
        assert_eq!((s.memories, s.turns), (1, 0));
        assert_eq!(r.stats().unwrap().memories, 0);
        assert_eq!(r.stats().unwrap().disk_memories, 1);
    }

    #[test]
    fn runtime_switch_keeps_disk_and_drops_ram() {
        let (_dir, _path, c) = disk();
        let r = MemoryRouter::new(c.clone(), MemoryMode::LongTerm);
        r.remember(fact("Disk fact: the build server is atlas")).unwrap();
        assert_eq!(r.set_mode(MemoryMode::ShortTerm), MemoryMode::LongTerm);
        r.remember(fact("RAM fact: the meeting room is orion")).unwrap();
        assert_eq!(c.stats().unwrap().memories, 1, "short-term stops writing to disk");
        assert_eq!(r.search("orion", 3).unwrap().len(), 1);
        r.set_mode(MemoryMode::Off);
        assert!(r.search("atlas", 3).unwrap().is_empty(), "off recalls nothing");
        r.set_mode(MemoryMode::ShortTerm);
        assert!(r.search("orion", 3).unwrap().is_empty(), "leaving short-term dropped the RAM store");
        r.set_mode(MemoryMode::LongTerm);
        assert_eq!(r.search("atlas", 3).unwrap().len(), 1, "disk data survived every switch");
    }

    #[test]
    fn forget_everything_keeps_operational_state() {
        let (_dir, _path, c) = disk();
        let r = MemoryRouter::new(c.clone(), MemoryMode::LongTerm);
        let id = r.remember(fact("My name is Dexter")).unwrap().unwrap().id;
        r.pin(id, true).unwrap();
        r.remember(fact("I work on Roblox games")).unwrap();
        r.log_turn("user", "hello").unwrap();
        r.log_activity("wake", "voice").unwrap();
        c.reminder_add("stand up", unix_secs() + 60).unwrap();
        c.kv_set("clipboard:history", &serde_json::json!([{"text": "x"}])).unwrap();
        let wiped = r.forget_everything().unwrap();
        assert_eq!(wiped, WipeReport { memories: 2, turns: 1 });
        let s = c.stats().unwrap();
        assert_eq!((s.memories, s.turns, s.reminders_open), (0, 0, 1));
        assert!(c.kv_get("clipboard:history").unwrap().is_some());
        assert!(r.recent_activity(10).unwrap().is_empty());
    }

    #[test]
    fn activity_trail_is_bounded_and_ordered() {
        let r = MemoryRouter::new(Arc::new(Cerebro::open_in_memory().unwrap()), MemoryMode::LongTerm);
        for i in 0..5 {
            assert!(r.log_activity("app", &format!("opened {i}")).unwrap());
        }
        let last = r.recent_activity(2).unwrap();
        assert_eq!(last.iter().map(|a| a.detail.as_str()).collect::<Vec<_>>(), ["opened 3", "opened 4"]);
        assert!(r.log_activity("  ", "x").is_err());
    }

    #[test]
    fn dedupe_pass_merges_near_duplicates() {
        let c = Cerebro::open_in_memory().unwrap();
        c.remember_with(NewMemory::new("The staging server lives at atlas dot local").kind("fact").importance(0.5).no_dedupe()).unwrap();
        c.remember_with(NewMemory::new("The staging server lives at atlas dot local.").kind("fact").importance(0.8).no_dedupe()).unwrap();
        c.remember_with(NewMemory::new("Lunch is at one").kind("fact").no_dedupe()).unwrap();
        assert_eq!(c.dedupe_pass(100, 0.93).unwrap(), 1);
        let left = c.search("staging server", 5).unwrap();
        assert_eq!(left.len(), 1);
        assert!((left[0].importance - 0.8).abs() < 1e-3, "the more important copy stays");
        assert_eq!(c.stats().unwrap().memories, 2);
    }

    #[test]
    fn decay_skips_pinned_and_recent() {
        let c = Cerebro::open_in_memory().unwrap();
        let old = c
            .remember_with(NewMemory::new("old unused note about tapes").importance(0.5).created_at(unix_secs() - 200 * 86_400))
            .unwrap()
            .id;
        let pinned = c
            .remember_with(NewMemory::new("old pinned identity fact").importance(0.5).pinned(true).created_at(unix_secs() - 200 * 86_400))
            .unwrap()
            .id;
        let fresh = c.remember_with(NewMemory::new("fresh note about rust").importance(0.5)).unwrap().id;
        assert_eq!(c.decay_unused(90 * 86_400, 0.8).unwrap(), 1);
        assert!((c.get(old).unwrap().unwrap().importance - 0.4).abs() < 1e-4);
        assert!((c.get(pinned).unwrap().unwrap().importance - 0.5).abs() < 1e-4);
        assert!((c.get(fresh).unwrap().unwrap().importance - 0.5).abs() < 1e-4);
    }

    #[test]
    fn browse_lists_pinned_first_and_searches() {
        let r = MemoryRouter::new(Arc::new(Cerebro::open_in_memory().unwrap()), MemoryMode::LongTerm);
        let a = r.remember(fact("Alpha project uses Rust")).unwrap().unwrap().id;
        r.remember(fact("Beta project uses Lua")).unwrap();
        r.pin(a, true).unwrap();
        let all = r.browse("", 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, a);
        let lua = r.browse("Lua", 10).unwrap();
        assert_eq!(lua.len(), 1);
        assert!(lua[0].content.contains("Beta"));
    }
}

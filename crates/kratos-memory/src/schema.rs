//! Cerebro schema, migrations (v1 → v2 → v3 → v4) and re-embedding.
//!
//! v4 adds the durable long-task tables (`plans`, `plan_steps`); upgrading a
//! v3 store only creates them, it neither re-embeds nor rebuilds the FTS index.
//!
//! Every migration runs inside one `BEGIN IMMEDIATE` transaction and is
//! idempotent: columns are added only when missing, FTS objects are created
//! with `IF NOT EXISTS`, and a crash mid-way rolls back to the old schema.

use crate::embed::{self, EMBED_VERSION};
use crate::tags;
use crate::{MemoryError, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::HashSet;

pub(crate) const SCHEMA_VERSION: i64 = 4;

/// The last version whose upgrade rewrites memories (columns, FTS, vectors).
const MEMORY_LAYOUT_VERSION: i64 = 3;

const PRAGMAS: &str = "PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA temp_store = MEMORY;
PRAGMA mmap_size = 134217728;
PRAGMA cache_size = -8192;";

/// Tables (v3 shape for fresh databases; older shapes are upgraded by
/// `add_missing_columns`).
const TABLES: &str = "
CREATE TABLE IF NOT EXISTS entities (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL DEFAULT 'concept',
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    mentions INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS memories (
    id INTEGER PRIMARY KEY,
    content TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'note',
    source TEXT NOT NULL DEFAULT 'user',
    importance REAL NOT NULL DEFAULT 0.5,
    vector BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL,
    tags TEXT NOT NULL DEFAULT '',
    access_count INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    content_hash INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    code BLOB
);
CREATE TABLE IF NOT EXISTS memory_entities (
    memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    weight REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY (memory_id, entity_id)
);
CREATE TABLE IF NOT EXISTS relations (
    from_entity INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    to_entity INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    relation TEXT NOT NULL DEFAULT 'co_occurs',
    weight REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY (from_entity, to_entity, relation)
);
CREATE TABLE IF NOT EXISTS turns (
    id INTEGER PRIMARY KEY,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS reminders (
    id INTEGER PRIMARY KEY,
    text TEXT NOT NULL,
    due_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    notified INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);";

/// Durable long tasks (v4): one row per plan and one per DAG step. The JSON
/// in `spec` / `state` is owned by `kratos-actions`; `PlanStore` creates the
/// same tables (idempotently) when it opens the file on its own.
pub(crate) const PLAN_TABLES: &str = "
CREATE TABLE IF NOT EXISTS plans (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    goal TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    spec TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    detail TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS plan_steps (
    plan_id INTEGER NOT NULL REFERENCES plans(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    ord INTEGER NOT NULL,
    spec TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    iterations INTEGER NOT NULL DEFAULT 0,
    result TEXT NOT NULL DEFAULT '',
    evidence TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT '{}',
    started_ms INTEGER,
    checkpoint_ms INTEGER,
    PRIMARY KEY (plan_id, key)
);
CREATE INDEX IF NOT EXISTS idx_plans_status ON plans(status, updated_at);
CREATE INDEX IF NOT EXISTS idx_plan_steps_order ON plan_steps(plan_id, ord);";

/// Full-text index over content (weight 1.0) and tags (weight 0.4 at query
/// time), its vocabulary view, the sync triggers and secondary indexes.
const FTS_TRIGGERS_INDEXES: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
    content, tags, content='memories', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE IF NOT EXISTS memories_vocab USING fts5vocab(memories_fts, 'row');
CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
    INSERT INTO memories_fts(rowid, content, tags) VALUES (new.id, new.content, new.tags);
END;
CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
    INSERT INTO memories_fts(memories_fts, rowid, content, tags) VALUES ('delete', old.id, old.content, old.tags);
END;
CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE OF content, tags ON memories BEGIN
    INSERT INTO memories_fts(memories_fts, rowid, content, tags) VALUES ('delete', old.id, old.content, old.tags);
    INSERT INTO memories_fts(rowid, content, tags) VALUES (new.id, new.content, new.tags);
END;
CREATE TRIGGER IF NOT EXISTS memory_entities_ai AFTER INSERT ON memory_entities BEGIN
    UPDATE entities SET mentions = mentions + 1 WHERE id = new.entity_id;
END;
CREATE TRIGGER IF NOT EXISTS memory_entities_ad AFTER DELETE ON memory_entities BEGIN
    UPDATE entities SET mentions = MAX(mentions - 1, 0) WHERE id = old.entity_id;
END;
CREATE INDEX IF NOT EXISTS idx_memories_created ON memories(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_memories_hash ON memories(content_hash);
CREATE INDEX IF NOT EXISTS idx_memories_kind ON memories(kind);
CREATE INDEX IF NOT EXISTS idx_memories_pinned ON memories(pinned) WHERE pinned = 1;
CREATE INDEX IF NOT EXISTS idx_entities_name ON entities(name);
CREATE INDEX IF NOT EXISTS idx_memory_entities_entity ON memory_entities(entity_id, memory_id);
CREATE INDEX IF NOT EXISTS idx_relations_to ON relations(to_entity);
CREATE INDEX IF NOT EXISTS idx_turns_created ON turns(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_reminders_due ON reminders(done, due_at);";

/// Columns added after v2, with their `ALTER TABLE` statements.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("memories", "tags", "ALTER TABLE memories ADD COLUMN tags TEXT NOT NULL DEFAULT ''"),
    ("memories", "access_count", "ALTER TABLE memories ADD COLUMN access_count INTEGER NOT NULL DEFAULT 0"),
    ("memories", "pinned", "ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0"),
    ("memories", "content_hash", "ALTER TABLE memories ADD COLUMN content_hash INTEGER NOT NULL DEFAULT 0"),
    ("memories", "updated_at", "ALTER TABLE memories ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0"),
    ("memories", "code", "ALTER TABLE memories ADD COLUMN code BLOB"),
    ("entities", "mentions", "ALTER TABLE entities ADD COLUMN mentions INTEGER NOT NULL DEFAULT 0"),
];

/// What opening a store did: the schema version found on disk, whether a
/// migration ran and how many memories were re-embedded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct OpenReport {
    pub from_version: i64,
    pub migrated: bool,
    pub reembedded: usize,
}

pub(crate) fn configure(conn: &mut Connection, dim: usize) -> Result<OpenReport> {
    conn.busy_timeout(std::time::Duration::from_millis(2500))?;
    conn.execute_batch(PRAGMAS)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS memory_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")?;
    let stored = meta_get(&tx, "schema_version")?.and_then(|v| v.trim().parse::<i64>().ok());
    let had_memories = table_exists(&tx, "memories")?;
    let from_version = match (stored, had_memories) {
        (Some(v), _) => v,
        (None, true) => 1,
        (None, false) => 0,
    };
    if from_version > SCHEMA_VERSION {
        return Err(MemoryError::Other(format!("memory schema {from_version} is newer than supported {SCHEMA_VERSION}; update Kratos")));
    }
    let mut report = OpenReport { from_version, migrated: from_version < SCHEMA_VERSION, reembedded: 0 };
    if from_version < MEMORY_LAYOUT_VERSION {
        // The FTS layout changed in v3 (content + tags). Drop the old triggers
        // and index first so re-embedding below cannot fire stale triggers.
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS memories_ai;
             DROP TRIGGER IF EXISTS memories_ad;
             DROP TRIGGER IF EXISTS memories_au;
             DROP TABLE IF EXISTS memories_vocab;
             DROP TABLE IF EXISTS memories_fts;",
        )?;
        tx.execute_batch(TABLES)?;
        add_missing_columns(&tx)?;
        report.reembedded = reembed_all(&tx, dim, true)?;
        tx.execute("UPDATE entities SET mentions = (SELECT COUNT(*) FROM memory_entities WHERE entity_id = entities.id)", [])?;
        tx.execute_batch(FTS_TRIGGERS_INDEXES)?;
        tx.execute("INSERT INTO memories_fts(memories_fts) VALUES ('rebuild')", [])?;
    } else {
        tx.execute_batch(TABLES)?;
        add_missing_columns(&tx)?;
        tx.execute_batch(FTS_TRIGGERS_INDEXES)?;
        let embed_version = meta_get(&tx, "embed_version")?.and_then(|v| v.parse::<i64>().ok());
        let stored_dim = meta_get(&tx, "vector_dim")?.and_then(|v| v.parse::<usize>().ok());
        if embed_version != Some(EMBED_VERSION) || stored_dim != Some(dim) {
            // Only vectors change: the FTS triggers watch content/tags, so they
            // stay quiet during a pure re-embed.
            report.reembedded = reembed_all(&tx, dim, false)?;
        }
    }
    // v3 → v4 (and every fresh or older store): the long-task tables. Pure
    // additions, so existing rows are untouched.
    tx.execute_batch(PLAN_TABLES)?;
    meta_set(&tx, "schema_version", &SCHEMA_VERSION.to_string())?;
    meta_set(&tx, "embed_version", &EMBED_VERSION.to_string())?;
    meta_set(&tx, "vector_dim", &dim.to_string())?;
    tx.commit()?;
    Ok(report)
}

/// Recompute vector, SimHash code and content hash for every memory. With
/// `migrate`, also backfill `updated_at` and auto-tags (only safe while the
/// FTS triggers are absent).
fn reembed_all(tx: &Transaction<'_>, dim: usize, migrate: bool) -> Result<usize> {
    let rows: Vec<(i64, String, String, i64, i64)> = {
        let mut stmt = tx.prepare("SELECT id, content, tags, created_at, updated_at FROM memories")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if migrate {
        let mut stmt =
            tx.prepare("UPDATE memories SET vector = ?2, code = ?3, content_hash = ?4, updated_at = ?5, tags = ?6 WHERE id = ?1")?;
        for (id, content, tag_col, created_at, updated_at) in &rows {
            let v = embed::embed_with_dim(content, dim);
            let code = embed::simhash(&v);
            let merged = tags::merge_tags(&tags::column_to_tags(tag_col), &tags::auto_tags(content));
            let updated = if *updated_at > 0 { *updated_at } else { *created_at };
            stmt.execute(params![
                id,
                embed::vector_to_blob(&v),
                embed::code_to_blob(&code),
                embed::content_hash(content),
                updated,
                tags::tags_to_column(&merged)
            ])?;
        }
    } else {
        let mut stmt = tx.prepare("UPDATE memories SET vector = ?2, code = ?3, content_hash = ?4 WHERE id = ?1")?;
        for (id, content, _, _, _) in &rows {
            let v = embed::embed_with_dim(content, dim);
            let code = embed::simhash(&v);
            stmt.execute(params![id, embed::vector_to_blob(&v), embed::code_to_blob(&code), embed::content_hash(content)])?;
        }
    }
    Ok(rows.len())
}

fn add_missing_columns(tx: &Transaction<'_>) -> Result<()> {
    for table in ["memories", "entities"] {
        let cols = columns(tx, table)?;
        for (t, col, ddl) in ADDED_COLUMNS {
            if *t == table && !cols.contains(*col) {
                tx.execute(ddl, [])?;
            }
        }
    }
    Ok(())
}

pub(crate) fn columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name = ?1", params![name], |_| Ok(()))
        .optional()?
        .is_some())
}

pub(crate) fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT value FROM memory_meta WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
}

pub(crate) fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO memory_meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Changes whenever *another* connection commits (used to keep the
/// in-memory index coherent across processes, e.g. HUD + `kratos mcp`).
pub(crate) fn data_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA data_version", [], |r| r.get(0))?)
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! The v2 schema exactly as shipped in Kratos 0.1, for migration tests.

    pub const V2_SCHEMA: &str = "
        CREATE TABLE IF NOT EXISTS memory_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS entities (
            id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL DEFAULT 'concept',
            first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS memories (
            id INTEGER PRIMARY KEY, content TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'note',
            source TEXT NOT NULL DEFAULT 'user', importance REAL NOT NULL DEFAULT 0.5, vector BLOB NOT NULL,
            created_at INTEGER NOT NULL, last_used INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS memory_entities (
            memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
            entity_id INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
            weight REAL NOT NULL DEFAULT 1.0, PRIMARY KEY (memory_id, entity_id)
        );
        CREATE TABLE IF NOT EXISTS relations (
            from_entity INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
            to_entity INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
            relation TEXT NOT NULL DEFAULT 'co_occurs', weight REAL NOT NULL DEFAULT 1.0,
            PRIMARY KEY (from_entity, to_entity, relation)
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
            content, content='memories', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
        );
        CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
            INSERT INTO memories_fts(rowid, content) VALUES (new.id, new.content);
        END;
        CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
            INSERT INTO memories_fts(memories_fts, rowid, content) VALUES ('delete', old.id, old.content);
        END;
        CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE OF content ON memories BEGIN
            INSERT INTO memories_fts(memories_fts, rowid, content) VALUES ('delete', old.id, old.content);
            INSERT INTO memories_fts(rowid, content) VALUES (new.id, new.content);
        END;
        CREATE INDEX IF NOT EXISTS idx_memories_created ON memories(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_entities_name ON entities(name);";

    pub const V2_EXTRA_TABLES: &str = "
        CREATE TABLE IF NOT EXISTS turns (id INTEGER PRIMARY KEY, role TEXT NOT NULL, content TEXT NOT NULL, created_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS reminders (
            id INTEGER PRIMARY KEY, text TEXT NOT NULL, due_at INTEGER NOT NULL, created_at INTEGER NOT NULL,
            done INTEGER NOT NULL DEFAULT 0, notified INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);";
}

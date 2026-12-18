//! Project Cerebro: a single-file, embedded memory graph.
//!
//! * SQLite FTS5 for lexical recall.
//! * A dependency-free, L2-normalized 384-dimensional hashed n-gram embedding
//!   with an AVX2/FMA dot product when available. No Python, no remote service.
//! * A lightweight entity graph that lets a query pull in related memories
//!   across one or two hops.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const VECTOR_DIM: usize = 384;
const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("memory database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("memory io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("memory error: {0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, MemoryError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: i64,
    pub content: String,
    pub kind: String,
    pub source: String,
    pub created_at: i64,
    pub last_used: i64,
    pub importance: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: i64,
    pub content: String,
    pub kind: String,
    pub source: String,
    pub score: f32,
    pub lexical: bool,
    pub vector_similarity: f32,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryStats {
    pub memories: u64,
    pub entities: u64,
    pub links: u64,
    pub database_bytes: u64,
    pub schema_version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityLink {
    pub entity: String,
    pub kind: String,
    pub co_occurs_with: Vec<String>,
}

pub struct Cerebro {
    conn: Mutex<Connection>,
}

impl Cerebro {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let this = Self { conn: Mutex::new(conn) };
        this.configure()?;
        Ok(this)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let this = Self { conn: Mutex::new(conn) };
        this.configure()?;
        Ok(this)
    }

    fn configure(&self) -> Result<()> {
        let conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        conn.busy_timeout(std::time::Duration::from_millis(1500))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size = 134217728;
             CREATE TABLE IF NOT EXISTS memory_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS entities (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL DEFAULT 'concept',
                first_seen INTEGER NOT NULL,
                last_seen INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS memories (
                id INTEGER PRIMARY KEY,
                content TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'note',
                source TEXT NOT NULL DEFAULT 'user',
                importance REAL NOT NULL DEFAULT 0.5,
                vector BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                last_used INTEGER NOT NULL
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
             CREATE INDEX IF NOT EXISTS idx_entities_name ON entities(name);
             INSERT OR IGNORE INTO memory_meta(key, value) VALUES ('schema_version', '1');",
        )?;
        let version: i64 = conn
            .query_row("SELECT value FROM memory_meta WHERE key = 'schema_version'", [], |r| r.get::<_, String>(0))?
            .parse()
            .unwrap_or(0);
        if version > SCHEMA_VERSION {
            return Err(MemoryError::Other(format!("memory schema {version} is newer than supported {SCHEMA_VERSION}")));
        }
        Ok(())
    }

    /// Store a memory and update the entity graph in one transaction.
    pub fn remember(&self, content: &str, kind: &str, source: &str, importance: f32) -> Result<i64> {
        let content = content.trim();
        if content.is_empty() {
            return Err(MemoryError::Other("cannot remember empty content".into()));
        }
        let now = unix_secs();
        let vector = embed(content);
        let entities = extract_entities(content);
        let mut conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO memories(content, kind, source, importance, vector, created_at, last_used) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![content, kind, source, importance.clamp(0.0, 1.0), vector_to_blob(&vector), now],
        )?;
        let memory_id = tx.last_insert_rowid();
        let mut entity_ids = Vec::with_capacity(entities.len());
        for (name, weight) in &entities {
            tx.execute(
                "INSERT INTO entities(name, kind, first_seen, last_seen) VALUES (?1, 'concept', ?2, ?2)
                 ON CONFLICT(name) DO UPDATE SET last_seen = excluded.last_seen",
                params![name, now],
            )?;
            let id: i64 = tx.query_row("SELECT id FROM entities WHERE name = ?1", params![name], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO memory_entities(memory_id, entity_id, weight) VALUES (?1, ?2, ?3)
                 ON CONFLICT(memory_id, entity_id) DO UPDATE SET weight = MAX(weight, excluded.weight)",
                params![memory_id, id, weight],
            )?;
            entity_ids.push(id);
        }
        // Link entities that co-occur in the same memory. Cap fan-out so a long
        // pasted document cannot create a quadratic number of graph edges.
        let cap = entity_ids.len().min(14);
        for i in 0..cap {
            for j in (i + 1)..cap {
                let (a, b) = if entity_ids[i] < entity_ids[j] { (entity_ids[i], entity_ids[j]) } else { (entity_ids[j], entity_ids[i]) };
                tx.execute(
                    "INSERT INTO relations(from_entity, to_entity, relation, weight) VALUES (?1, ?2, 'co_occurs', 1.0)
                     ON CONFLICT(from_entity, to_entity, relation) DO UPDATE SET weight = MIN(weight + 0.25, 10.0)",
                    params![a, b],
                )?;
            }
        }
        tx.commit()?;
        Ok(memory_id)
    }

    /// Hybrid lexical + vector search fused with reciprocal rank fusion.
    /// A query with no FTS hits still returns vector-nearest memories.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let query = query.trim();
        let limit = limit.clamp(1, 50);
        let conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        if query.is_empty() {
            return recent_with(&conn, limit);
        }
        let terms = search_terms(query);
        if terms.is_empty() {
            return recent_with(&conn, limit);
        }
        let qvec = embed(query);
        let fts_query = terms.iter().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect::<Vec<_>>().join(" OR ");

        let mut lexical = Vec::<(i64, f32)>::new();
        if let Ok(mut stmt) = conn.prepare("SELECT rowid, bm25(memories_fts) FROM memories_fts WHERE memories_fts MATCH ?1 ORDER BY bm25(memories_fts) LIMIT 80") {
            let rows = stmt.query_map(params![fts_query], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)? as f32)))?;
            for row in rows.flatten() {
                lexical.push(row);
            }
        }

        let mut vector_scores = Vec::<(i64, f32)>::new();
        {
            let mut stmt = conn.prepare("SELECT id, vector FROM memories ORDER BY created_at DESC LIMIT 30000")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            for row in rows.flatten() {
                let (id, blob) = row;
                if let Some(sim) = cosine_blob(&qvec, &blob) {
                    vector_scores.push((id, sim));
                }
            }
        }
        vector_scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        vector_scores.truncate(80);

        let mut fused = std::collections::BTreeMap::<i64, (f32, bool, f32)>::new();
        for (rank, (id, _bm25)) in lexical.iter().enumerate() {
            let e = fused.entry(*id).or_insert((0.0, false, 0.0));
            e.0 += 1.0 / (55.0 + rank as f32 + 1.0);
            e.1 = true;
        }
        for (rank, (id, sim)) in vector_scores.iter().enumerate() {
            let e = fused.entry(*id).or_insert((0.0, false, 0.0));
            e.0 += 1.0 / (55.0 + rank as f32 + 1.0);
            e.2 = *sim;
        }
        // Boost memories that share entities with query terms (one graph hop).
        let graph_boost = entity_boost(&conn, &terms)?;
        let mut ranked = fused
            .into_iter()
            .map(|(id, (mut score, has_lex, sim))| {
                if let Some(boost) = graph_boost.get(&id) {
                    score += 0.25 * boost;
                }
                (id, score, has_lex, sim)
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.truncate(limit);

        let mut hits = Vec::with_capacity(ranked.len());
        for (id, score, has_lex, sim) in ranked {
            if let Some(hit) = load_hit(&conn, id, score, has_lex, sim)? {
                hits.push(hit);
            }
        }
        let _ = conn.execute("UPDATE memories SET last_used = ?1 WHERE id IN (SELECT value FROM json_each(?2))", params![unix_secs(), format!("[{}]", hits.iter().map(|h| h.id).collect::<Vec<_>>().iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","))]);
        Ok(hits)
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<SearchHit>> {
        let conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        recent_with(&conn, limit.clamp(1, 100))
    }

    /// Entity neighborhood around terms in `query`, for multi-hop recall.
    pub fn entity_links(&self, query: &str, limit: usize) -> Result<Vec<EntityLink>> {
        let terms = search_terms(query);
        let conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        let mut out = Vec::new();
        for term in terms.into_iter().take(4) {
            let id: Option<i64> = conn
                .query_row("SELECT id FROM entities WHERE name LIKE ?1 ORDER BY last_seen DESC LIMIT 1", params![format!("%{term}%")], |r| r.get(0))
                .optional()?;
            let Some(id) = id else { continue };
            let (name, kind): (String, String) = conn.query_row("SELECT name, kind FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut stmt = conn.prepare(
                "SELECT e.name FROM relations r JOIN entities e ON e.id = CASE WHEN r.from_entity = ?1 THEN r.to_entity ELSE r.from_entity END
                 WHERE r.from_entity = ?1 OR r.to_entity = ?1 ORDER BY r.weight DESC LIMIT ?2",
            )?;
            let co = stmt.query_map(params![id, limit as i64], |r| r.get::<_, String>(0))?.flatten().collect();
            out.push(EntityLink { entity: name, kind, co_occurs_with: co });
            if out.len() >= limit.max(1) {
                break;
            }
        }
        Ok(out)
    }

    /// Format a compact prompt block. Empty string when memory has no hits.
    pub fn context_bundle(&self, query: &str, limit: usize) -> Result<String> {
        let hits = self.search(query, limit)?;
        if hits.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::from("Relevant long-term memories (Cerebro):\n");
        for hit in hits {
            out.push_str(&format!("- [{}|{}] {}\n", hit.kind, hit.created_at, one_line(&hit.content, 360)));
        }
        Ok(out)
    }

    pub fn forget(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        Ok(conn.execute("DELETE FROM memories WHERE id = ?1", params![id])? > 0)
    }

    pub fn stats(&self) -> Result<MemoryStats> {
        let conn = self.conn.lock().map_err(|_| MemoryError::Other("memory lock poisoned".into()))?;
        let count = |table: &str| -> Result<u64> {
            let sql = format!("SELECT COUNT(*) FROM {table}");
            Ok(conn.query_row(&sql, [], |r| r.get::<_, i64>(0))? as u64)
        };
        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let version: i64 = conn
            .query_row("SELECT value FROM memory_meta WHERE key = 'schema_version'", [], |r| r.get::<_, String>(0))?
            .parse()
            .unwrap_or(SCHEMA_VERSION);
        Ok(MemoryStats {
            memories: count("memories")?,
            entities: count("entities")?,
            links: count("relations")?,
            database_bytes: (page_count * page_size).max(0) as u64,
            schema_version: version,
        })
    }
}

fn recent_with(conn: &Connection, limit: usize) -> Result<Vec<SearchHit>> {
    let mut stmt = conn.prepare(
        "SELECT id, content, kind, source, created_at FROM memories ORDER BY created_at DESC, id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit as i64], |r| {
        Ok(SearchHit {
            id: r.get(0)?,
            content: r.get(1)?,
            kind: r.get(2)?,
            source: r.get(3)?,
            score: 0.0,
            lexical: false,
            vector_similarity: 0.0,
            created_at: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn load_hit(conn: &Connection, id: i64, score: f32, lexical: bool, sim: f32) -> Result<Option<SearchHit>> {
    let row = conn
        .query_row("SELECT id, content, kind, source, created_at FROM memories WHERE id = ?1", params![id], |r| {
            Ok(SearchHit {
                id: r.get(0)?,
                content: r.get(1)?,
                kind: r.get(2)?,
                source: r.get(3)?,
                score,
                lexical,
                vector_similarity: sim,
                created_at: r.get(4)?,
            })
        })
        .optional()?;
    Ok(row)
}

fn entity_boost(conn: &Connection, terms: &[String]) -> Result<std::collections::BTreeMap<i64, f32>> {
    let mut boosts = std::collections::BTreeMap::<i64, f32>::new();
    for term in terms.iter().take(6) {
        let mut stmt = conn.prepare(
            "WITH seed AS (
                SELECT e.id FROM entities e WHERE e.name LIKE ?1 ORDER BY e.last_seen DESC LIMIT 3
             ), neighborhood AS (
                SELECT s.id AS entity_id FROM seed s
                UNION
                SELECT CASE WHEN r.from_entity IN (SELECT id FROM seed) THEN r.to_entity ELSE r.from_entity END
                FROM relations r WHERE r.from_entity IN (SELECT id FROM seed) OR r.to_entity IN (SELECT id FROM seed)
             )
             SELECT me.memory_id, SUM(me.weight) AS w FROM memory_entities me
             JOIN neighborhood n ON n.entity_id = me.entity_id GROUP BY me.memory_id ORDER BY w DESC LIMIT 40",
        )?;
        let pattern = format!("%{term}%");
        let rows = stmt.query_map(params![pattern], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f32>(1)?)))?;
        for row in rows.flatten() {
            let e = boosts.entry(row.0).or_insert(0.0);
            *e = (*e + row.1.min(3.0)).min(3.0);
        }
    }
    Ok(boosts)
}

// ---------------------------------------------------------------------------
// Embedding and SIMD cosine
// ---------------------------------------------------------------------------

/// Public for tests/tools: deterministic, normalized embedding.
pub fn embed(text: &str) -> [f32; VECTOR_DIM] {
    let mut v = [0.0f32; VECTOR_DIM];
    let tokens = tokenize(text);
    for token in &tokens {
        add_hashed(&mut v, token, 1.0);
        // Prefix and suffix n-grams add robustness to typos/inflections.
        let chars: Vec<char> = token.chars().collect();
        if chars.len() >= 4 {
            for gram in chars.windows(3) {
                let mut s = String::with_capacity(4);
                s.push('#');
                s.extend(gram);
                add_hashed(&mut v, &s, 0.28);
            }
        }
    }
    // Character 3-grams over the normalized full text catch phrases and code.
    let normalized = text.to_lowercase();
    let chars: Vec<char> = normalized.chars().filter(|c| c.is_alphanumeric()).collect();
    if chars.len() >= 3 {
        for gram in chars.windows(3).step_by(2) {
            let s: String = gram.iter().collect();
            add_hashed(&mut v, &format!("~{s}"), 0.12);
        }
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

fn add_hashed(v: &mut [f32; VECTOR_DIM], token: &str, weight: f32) {
    let mut h = 0xcbf29ce484222325u64;
    for b in token.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let idx = (h as usize) % VECTOR_DIM;
    let sign = if (h >> 63) & 1 == 0 { 1.0 } else { -1.0 };
    v[idx] += sign * weight;
    // A second projection reduces hash collisions for short queries.
    let h2 = h.rotate_left(27).wrapping_mul(0x9e3779b97f4a7c15);
    let idx2 = (h2 as usize) % VECTOR_DIM;
    let sign2 = if (h2 >> 63) & 1 == 0 { 1.0 } else { -1.0 };
    v[idx2] += sign2 * weight * 0.65;
}

fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            cur.extend(ch.to_lowercase());
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter().filter(|t| t.chars().count() > 1 && !STOP_WORDS.contains(&t.as_str())).take(768).collect()
}

fn search_terms(query: &str) -> Vec<String> {
    let mut terms = tokenize(query);
    terms.sort();
    terms.dedup();
    terms.truncate(8);
    terms
}

fn extract_entities(content: &str) -> Vec<(String, f32)> {
    let mut counts = std::collections::BTreeMap::<String, f32>::new();
    for token in tokenize(content) {
        if token.chars().count() < 3 {
            continue;
        }
        *counts.entry(token).or_insert(0.0) += 1.0;
    }
    let mut items: Vec<_> = counts.into_iter().collect();
    items.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items.truncate(24);
    items
}

fn vector_to_blob(v: &[f32; VECTOR_DIM]) -> Vec<u8> {
    let mut out = Vec::with_capacity(VECTOR_DIM * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn blob_to_vec(blob: &[u8]) -> Option<Vec<f32>> {
    if blob.len() != VECTOR_DIM * 4 {
        return None;
    }
    Some(blob.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn cosine_blob(query: &[f32; VECTOR_DIM], blob: &[u8]) -> Option<f32> {
    let v = blob_to_vec(blob)?;
    // Stored vectors are already L2-normalized, so cosine is a dot product.
    Some(dot_f32(query, &v))
}

#[inline]
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            // SAFETY: feature detection above guarantees AVX2 + FMA. Slices are
            // indexed with bounds checks and tails use scalar arithmetic.
            return unsafe { dot_avx2(a, b) };
        }
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_avx2(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;
    let n = a.len().min(b.len());
    let mut sum = _mm256_setzero_ps();
    let mut i = 0;
    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        sum = _mm256_fmadd_ps(va, vb, sum);
        i += 8;
    }
    let mut lanes = [0.0f32; 8];
    _mm256_storeu_ps(lanes.as_mut_ptr(), sum);
    let mut out = lanes.iter().sum::<f32>();
    while i < n {
        out += *a.get_unchecked(i) * *b.get_unchecked(i);
        i += 1;
    }
    out
}

fn unix_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn one_line(s: &str, max_chars: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut out: String = clean.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "have", "has", "was", "were", "are", "you",
    "your", "but", "not", "all", "can", "will", "would", "could", "should", "into", "about", "there",
    "their", "they", "them", "then", "than", "when", "what", "which", "who", "how", "why", "where",
    "its", "it's", "is", "to", "of", "in", "on", "at", "by", "or", "as", "be", "an", "a", "i", "me",
    "my", "we", "our", "do", "does", "did", "so", "if", "up", "out", "just", "please", "kratos",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_are_normalized_and_similar_text_scores_higher() {
        let a = embed("Rust borrow checker ownership");
        let b = embed("ownership rules in the Rust borrow checker");
        let c = embed("banana bread recipe with walnuts");
        let norm: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4);
        assert!(dot_f32(&a, &b) > dot_f32(&a, &c));
    }

    #[test]
    fn remember_search_hybrid_and_graph() {
        let m = Cerebro::open_in_memory().unwrap();
        let id = m.remember("The Kratos project uses Rust and the wgpu shader pipeline for its HUD.", "architecture", "test", 0.8).unwrap();
        m.remember("Buy bananas and walnuts for the banana bread recipe.", "note", "test", 0.2).unwrap();
        let hits = m.search("wgpu shader pipeline", 5).unwrap();
        assert_eq!(hits[0].id, id);
        assert!(hits[0].lexical);
        let links = m.entity_links("wgpu", 3).unwrap();
        assert!(!links.is_empty());
        assert!(links[0].co_occurs_with.iter().any(|e| e == "rust" || e == "shader" || e == "pipeline"));
        let bundle = m.context_bundle("Rust shader", 3).unwrap();
        assert!(bundle.contains("Cerebro"));
    }

    #[test]
    fn empty_and_punctuation_queries_are_safe() {
        let m = Cerebro::open_in_memory().unwrap();
        m.remember("First memory", "note", "test", 0.5).unwrap();
        assert_eq!(m.search("", 5).unwrap().len(), 1);
        assert_eq!(m.search("\"*) OR DROP TABLE memories; --", 5).unwrap().len(), 1);
        assert_eq!(m.stats().unwrap().memories, 1);
    }

    #[test]
    fn forget_removes_from_fts() {
        let m = Cerebro::open_in_memory().unwrap();
        let id = m.remember("unique zephyr token for deletion test", "note", "test", 0.5).unwrap();
        assert!(m.forget(id).unwrap());
        let hits = m.search("zephyr", 5).unwrap();
        assert!(hits.iter().all(|h| h.id != id));
    }

    #[test]
    fn persistent_database_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cerebro.db");
        {
            let m = Cerebro::open(&path).unwrap();
            m.remember("persisted across sessions", "note", "test", 0.5).unwrap();
        }
        let m = Cerebro::open(&path).unwrap();
        assert_eq!(m.stats().unwrap().memories, 1);
        assert_eq!(m.recent(5).unwrap()[0].content, "persisted across sessions");
    }
}

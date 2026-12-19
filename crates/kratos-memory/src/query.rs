//! Query parsing (safe FTS5 MATCH expressions) and the recall scoring model.

use crate::embed::tokens;
use serde::{Deserialize, Serialize};

/// At most this many distinct terms from a query are used.
pub(crate) const MAX_QUERY_TERMS: usize = 12;

/// Distinct content terms of a query, in first-seen order.
pub(crate) fn query_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tokens(query, 64) {
        if !out.contains(&t) {
            out.push(t);
            if out.len() >= MAX_QUERY_TERMS {
                break;
            }
        }
    }
    out
}

/// Whether a term is matched as a prefix (`"deploy"*` also finds
/// "deployment"). Numbers and very short words match exactly.
pub(crate) fn is_prefix_term(term: &str) -> bool {
    term.chars().count() >= 3 && !term.chars().all(|c| c.is_ascii_digit())
}

/// One FTS5 term: always double-quoted (so FTS syntax such as `AND`, `NEAR`,
/// `col:` or `^` inside user text is plain text), with a trailing `*` for
/// prefix terms. Terms only contain alphanumerics and `_`, so they can never
/// contain a quote.
pub(crate) fn fts_term(term: &str) -> String {
    let quoted = format!("\"{}\"", term.replace('"', "\"\""));
    if is_prefix_term(term) {
        quoted + "*"
    } else {
        quoted
    }
}

/// Build a safe FTS5 MATCH expression (`"a"* OR "b"`) from arbitrary user
/// text, or `None` when the text has no searchable terms.
pub fn sanitize_fts_query(raw: &str) -> Option<String> {
    let terms = query_terms(raw);
    if terms.is_empty() {
        return None;
    }
    Some(terms.iter().map(|t| fts_term(t)).collect::<Vec<_>>().join(" OR "))
}

/// Exclusive upper bound for a prefix range scan (`name >= p AND name < up`):
/// the prefix with its last character incremented.
pub(crate) fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let mut next = last as u32 + 1;
        while next <= char::MAX as u32 {
            if let Some(c) = char::from_u32(next) {
                chars.push(c);
                return Some(chars.into_iter().collect());
            }
            next += 1;
        }
    }
    None
}

/// Terms of `query` that occur in `content` (exactly, or as a prefix for
/// prefix terms) — used to explain a hit.
pub(crate) fn matched_terms(terms: &[String], content: &str) -> Vec<String> {
    let toks = tokens(content, 4096);
    terms.iter().filter(|term| toks.iter().any(|t| t == *term || (is_prefix_term(term) && t.starts_with(term.as_str())))).cloned().collect()
}

/// Weights of the hybrid recall score. Each component is normalised to 0..1
/// before weighting, so the weights read as relative importance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecallWeights {
    /// FTS5 BM25 relevance (normalised to the best lexical hit of the query).
    pub lexical: f32,
    /// Cosine similarity of the local embeddings.
    pub semantic: f32,
    /// Exponential decay on the time since the memory was last stated.
    pub recency: f32,
    /// Stored importance (0..1).
    pub importance: f32,
    /// log-scaled access count.
    pub access: f32,
    /// Entity-graph association with the query terms.
    pub graph: f32,
    /// Flat bonus for pinned memories.
    pub pinned: f32,
}

impl Default for RecallWeights {
    fn default() -> Self {
        Self { lexical: 0.45, semantic: 0.40, recency: 0.08, importance: 0.12, access: 0.04, graph: 0.10, pinned: 0.06 }
    }
}

/// Weighted contribution of each component to a hit's score.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScoreExplain {
    pub lexical: f32,
    pub semantic: f32,
    pub recency: f32,
    pub importance: f32,
    pub access: f32,
    pub graph: f32,
    pub pinned: f32,
    pub total: f32,
    /// Query terms found in the memory text.
    pub matched_terms: Vec<String>,
    /// Raw cosine similarity (before weighting).
    pub cosine: f32,
    /// Raw BM25 relevance (positive, larger is better; 0 = no lexical match).
    pub bm25: f32,
}

/// Options for [`crate::Cerebro::recall`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecallOptions {
    pub limit: usize,
    /// Only memories of these kinds (empty = any).
    pub kinds: Vec<String>,
    /// Only memories carrying all of these tags.
    pub tags: Vec<String>,
    /// Only memories created at or after this unix time.
    pub since: Option<i64>,
    pub pinned_only: bool,
    /// Drop hits whose total score is below this.
    pub min_score: f32,
    /// Override the semantic relevance floor (cosine) for hits with no
    /// lexical match.
    pub min_semantic: Option<f32>,
    /// Only hits that match at least one query term lexically.
    pub require_lexical: bool,
    /// Attach a [`ScoreExplain`] to every hit.
    pub explain: bool,
    /// Count this recall as a use (access count, last used).
    pub touch: bool,
    /// Per-query weight override.
    pub weights: Option<RecallWeights>,
}

impl Default for RecallOptions {
    fn default() -> Self {
        Self {
            limit: 6,
            kinds: Vec::new(),
            tags: Vec::new(),
            since: None,
            pinned_only: false,
            min_score: 0.0,
            min_semantic: None,
            require_lexical: false,
            explain: false,
            touch: true,
            weights: None,
        }
    }
}

impl RecallOptions {
    pub fn new(limit: usize) -> Self {
        Self { limit, ..Self::default() }
    }

    pub fn kind(mut self, kind: impl Into<String>) -> Self {
        self.kinds.push(kind.into());
        self
    }

    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    pub fn since(mut self, unix: i64) -> Self {
        self.since = Some(unix);
        self
    }

    pub fn pinned_only(mut self) -> Self {
        self.pinned_only = true;
        self
    }

    pub fn explain(mut self) -> Self {
        self.explain = true;
        self
    }

    pub fn no_touch(mut self) -> Self {
        self.touch = false;
        self
    }

    pub fn require_lexical(mut self) -> Self {
        self.require_lexical = true;
        self
    }

    pub fn min_semantic(mut self, cosine: f32) -> Self {
        self.min_semantic = Some(cosine);
        self
    }

    pub fn weights(mut self, weights: RecallWeights) -> Self {
        self.weights = Some(weights);
        self
    }

    pub(crate) fn has_filters(&self) -> bool {
        !self.kinds.is_empty() || !self.tags.is_empty() || self.since.is_some() || self.pinned_only
    }
}

/// `0.5^(age / half_life)`; future timestamps count as brand new.
pub(crate) fn decay(age_secs: i64, half_life_days: f32) -> f32 {
    if age_secs <= 0 {
        return 1.0;
    }
    let half_life = (half_life_days.max(0.01) * 86_400.0) as f64;
    0.5f64.powf(age_secs as f64 / half_life) as f32
}

/// `ln(1 + n) / ln(1 + 32)`, capped at 1.
pub(crate) fn access_norm(count: u32) -> f32 {
    ((1.0 + count as f32).ln() / 33f32.ln()).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizer_neutralises_fts_syntax() {
        assert_eq!(sanitize_fts_query("deploy the API"), Some("\"deploy\"* OR \"api\"*".into()));
        assert_eq!(sanitize_fts_query("port 8080"), Some("\"port\"* OR \"8080\"".into()));
        assert_eq!(sanitize_fts_query("\"*) OR NOT NEAR(a b) ^col:x -y {z}"), Some("\"near\"* OR \"col\"*".into()));
        assert_eq!(sanitize_fts_query(""), None);
        assert_eq!(sanitize_fts_query("?!*\"'()"), None);
        assert_eq!(sanitize_fts_query("the of and"), None);
        let long = "word ".repeat(1000);
        assert_eq!(sanitize_fts_query(&long), Some("\"word\"*".into()));
        let many: String = (0..40).map(|i| format!("term{i} ")).collect();
        assert_eq!(sanitize_fts_query(&many).unwrap().matches(" OR ").count(), MAX_QUERY_TERMS - 1);
    }

    #[test]
    fn prefix_bounds_and_matching() {
        assert_eq!(prefix_upper_bound("dep"), Some("deq".into()));
        assert_eq!(prefix_upper_bound("az"), Some("a{".into()));
        assert_eq!(prefix_upper_bound(""), None);
        assert!(prefix_upper_bound("é").unwrap().as_str() > "é");
        assert!(is_prefix_term("deploy") && !is_prefix_term("go") && !is_prefix_term("2026"));
        let terms = vec!["deploy".to_string(), "rust".to_string(), "go".to_string()];
        assert_eq!(matched_terms(&terms, "Deployment of the Rust app"), vec!["deploy", "rust"]);
    }

    #[test]
    fn decay_and_access_curves() {
        assert_eq!(decay(-5, 30.0), 1.0);
        assert!((decay(30 * 86_400, 30.0) - 0.5).abs() < 1e-4);
        assert!(decay(365 * 86_400, 30.0) < 0.01);
        assert_eq!(access_norm(0), 0.0);
        assert!((access_norm(32) - 1.0).abs() < 1e-6);
        assert_eq!(access_norm(10_000), 1.0);
    }

    #[test]
    fn options_builder() {
        let o = RecallOptions::new(3).kind("note").tag("work").since(5).explain().no_touch().require_lexical().min_semantic(0.3);
        assert_eq!(o.limit, 3);
        assert!(o.has_filters() && o.explain && !o.touch && o.require_lexical);
        assert!(!RecallOptions::default().has_filters());
    }
}

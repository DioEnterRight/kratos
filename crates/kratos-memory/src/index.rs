//! In-memory vector index: int8-quantised embeddings plus 256-bit SimHash
//! codes for every memory, and the ranking metadata recall needs. Small
//! stores are scanned exactly; large ones are prefiltered by Hamming distance
//! and the survivors re-ranked with the quantised dot product.
//!
//! At 25 000 memories × 384 dims the index holds ≈ 11 MB.

use crate::embed::{self, Code, DotI8};
use std::collections::{HashMap, HashSet};

/// Below this many candidates, every vector is compared exactly.
const FULL_SCAN_LIMIT: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Meta {
    pub importance: f32,
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_used: i64,
    pub access_count: u32,
}

/// A query embedding in the representations the index compares against.
pub(crate) struct QueryVec {
    pub quant: Vec<i8>,
    pub scale: f32,
    pub code: Code,
}

impl QueryVec {
    pub fn new(text: &str, dim: usize) -> Self {
        Self::from_dense(&embed::embed_with_dim(text, dim))
    }

    pub fn from_dense(dense: &[f32]) -> Self {
        let mut quant = vec![0i8; dense.len()];
        let scale = embed::quantize_into(dense, &mut quant);
        let code = embed::simhash(dense);
        Self { quant, scale, code }
    }

    pub fn is_zero(&self) -> bool {
        self.scale == 0.0
    }
}

pub(crate) struct VectorIndex {
    dim: usize,
    ids: Vec<i64>,
    codes: Vec<Code>,
    scales: Vec<f32>,
    data: Vec<i8>,
    meta: Vec<Meta>,
    slots: HashMap<i64, usize>,
    dot: DotI8,
}

impl VectorIndex {
    pub fn new(dim: usize) -> Self {
        Self {
            dim,
            ids: Vec::new(),
            codes: Vec::new(),
            scales: Vec::new(),
            data: Vec::new(),
            meta: Vec::new(),
            slots: HashMap::new(),
            dot: embed::dot_i8_fn(),
        }
    }

    pub fn with_capacity(dim: usize, n: usize) -> Self {
        let mut this = Self::new(dim);
        this.ids.reserve(n);
        this.codes.reserve(n);
        this.scales.reserve(n);
        this.data.reserve(n * dim);
        this.meta.reserve(n);
        this.slots.reserve(n);
        this
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    /// Approximate resident bytes (for stats).
    pub fn bytes(&self) -> usize {
        self.data.len() + self.ids.len() * (8 + 32 + 4 + std::mem::size_of::<Meta>() + 24)
    }

    /// Insert or replace one memory. `dense` must be `dim` wide.
    pub fn upsert(&mut self, id: i64, dense: &[f32], code: Code, meta: Meta) {
        debug_assert_eq!(dense.len(), self.dim);
        let slot = match self.slots.get(&id) {
            Some(slot) => *slot,
            None => {
                let slot = self.ids.len();
                self.ids.push(id);
                self.codes.push(code);
                self.scales.push(0.0);
                self.meta.push(meta);
                self.data.resize(self.data.len() + self.dim, 0);
                self.slots.insert(id, slot);
                slot
            }
        };
        let range = slot * self.dim..(slot + 1) * self.dim;
        self.scales[slot] = embed::quantize_into(dense, &mut self.data[range]);
        self.codes[slot] = code;
        self.meta[slot] = meta;
    }

    pub fn remove(&mut self, id: i64) -> bool {
        let Some(slot) = self.slots.remove(&id) else {
            return false;
        };
        let last = self.ids.len() - 1;
        if slot != last {
            self.ids.swap(slot, last);
            self.codes.swap(slot, last);
            self.scales.swap(slot, last);
            self.meta.swap(slot, last);
            self.data.copy_within(last * self.dim..(last + 1) * self.dim, slot * self.dim);
            self.slots.insert(self.ids[slot], slot);
        }
        self.ids.pop();
        self.codes.pop();
        self.scales.pop();
        self.meta.pop();
        self.data.truncate(last * self.dim);
        true
    }

    pub fn meta(&self, id: i64) -> Option<&Meta> {
        self.slots.get(&id).map(|s| &self.meta[*s])
    }

    pub fn meta_mut(&mut self, id: i64) -> Option<&mut Meta> {
        match self.slots.get(&id) {
            Some(s) => Some(&mut self.meta[*s]),
            None => None,
        }
    }

    fn sim_slot(&self, slot: usize, q: &QueryVec) -> f32 {
        let v = &self.data[slot * self.dim..(slot + 1) * self.dim];
        q.scale * self.scales[slot] * (self.dot)(&q.quant, v) as f32
    }

    /// Approximate cosine between the query and one stored memory.
    pub fn similarity(&self, id: i64, q: &QueryVec) -> Option<f32> {
        if q.quant.len() != self.dim {
            return None;
        }
        self.slots.get(&id).map(|s| self.sim_slot(*s, q))
    }

    /// The `k` most similar memories (approximate cosine, best first),
    /// optionally restricted to `allow`.
    pub fn nearest(&self, q: &QueryVec, k: usize, allow: Option<&HashSet<i64>>) -> Vec<(i64, f32)> {
        if k == 0 || self.ids.is_empty() || q.is_zero() || q.quant.len() != self.dim {
            return Vec::new();
        }
        let pool: Vec<usize> = match allow {
            Some(set) => set.iter().filter_map(|id| self.slots.get(id).copied()).collect(),
            None => Vec::new(),
        };
        let pool_len = if allow.is_some() { pool.len() } else { self.ids.len() };
        let slot_at = |i: usize| if allow.is_some() { pool[i] } else { i };
        let candidates: Vec<usize> = if pool_len <= FULL_SCAN_LIMIT.max(k) {
            (0..pool_len).map(slot_at).collect()
        } else {
            let take = (k * 48).clamp(384, 2048).min(pool_len);
            let mut keyed: Vec<u64> = (0..pool_len)
                .map(|i| {
                    let slot = slot_at(i);
                    (u64::from(embed::hamming(&q.code, &self.codes[slot])) << 32) | slot as u64
                })
                .collect();
            keyed.select_nth_unstable(take - 1);
            keyed.truncate(take);
            keyed.into_iter().map(|key| (key & 0xffff_ffff) as usize).collect()
        };
        let mut scored: Vec<(f32, usize)> = candidates.into_iter().map(|slot| (self.sim_slot(slot, q), slot)).collect();
        let keep = k.min(scored.len());
        if keep < scored.len() {
            scored.select_nth_unstable_by(keep - 1, |a, b| b.0.total_cmp(&a.0));
            scored.truncate(keep);
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(self.ids[a.1].cmp(&self.ids[b.1])));
        scored.into_iter().map(|(sim, slot)| (self.ids[slot], sim)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{dot_f32, embed_with_dim, simhash};

    fn meta() -> Meta {
        Meta { importance: 0.5, pinned: false, created_at: 0, updated_at: 0, last_used: 0, access_count: 0 }
    }

    fn corpus(n: usize) -> Vec<String> {
        let subjects = [
            "rust compiler",
            "glass shader",
            "home assistant",
            "flight booking",
            "tax invoice",
            "gpu driver",
            "keyboard hook",
            "music playlist",
            "family dinner",
            "network port",
        ];
        let verbs = ["fixed", "planned", "reviewed", "broke", "tuned", "documented", "scheduled", "cancelled"];
        let extras = ["on monday", "for the hud", "with alice", "before release", "at the office", "after lunch", "in pune", "for kratos"];
        (0..n)
            .map(|i| {
                format!(
                    "{} {} {} item{} batch{}",
                    verbs[i % verbs.len()],
                    subjects[(i / 3) % subjects.len()],
                    extras[(i / 7) % extras.len()],
                    i % 97,
                    i % 13
                )
            })
            .collect()
    }

    #[test]
    fn upsert_remove_and_meta_stay_consistent() {
        let mut idx = VectorIndex::new(64);
        for id in 1..=5 {
            let v = embed_with_dim(&format!("memory number {id} about topic{id}"), 64);
            idx.upsert(id, &v, simhash(&v), meta());
        }
        assert_eq!(idx.len(), 5);
        assert!(idx.remove(2));
        assert!(!idx.remove(2));
        assert_eq!(idx.len(), 4);
        let q = QueryVec::new("memory number 5 about topic5", 64);
        assert_eq!(idx.nearest(&q, 1, None)[0].0, 5, "swap-remove must keep slots pointing at the right vectors");
        idx.meta_mut(5).unwrap().pinned = true;
        assert!(idx.meta(5).unwrap().pinned);
        let v = embed_with_dim("replaced text entirely", 64);
        idx.upsert(5, &v, simhash(&v), meta());
        assert_eq!(idx.len(), 4);
        assert!(!idx.meta(5).unwrap().pinned);
        let allow: HashSet<i64> = [1, 3].into_iter().collect();
        assert!(idx.nearest(&q, 4, Some(&allow)).iter().all(|(id, _)| allow.contains(id)));
        assert!(idx.nearest(&QueryVec::new("the of", 64), 3, None).is_empty());
    }

    #[test]
    fn prefiltered_search_matches_exact_ranking() {
        let texts = corpus(4000);
        let dim = 384;
        let vecs: Vec<Vec<f32>> = texts.iter().map(|t| embed_with_dim(t, dim)).collect();
        let mut idx = VectorIndex::with_capacity(dim, texts.len());
        for (i, v) in vecs.iter().enumerate() {
            idx.upsert(i as i64, v, simhash(v), meta());
        }
        let queries = [
            "tuned glass shader for the hud",
            "flight booking with alice",
            "gpu driver broke before release",
            "documented network port item5",
            "music playlist after lunch",
        ];
        let mut found = 0;
        let mut total = 0;
        for q in queries {
            let dense = embed_with_dim(q, dim);
            let qv = QueryVec::from_dense(&dense);
            let mut exact: Vec<(f32, i64)> = vecs.iter().enumerate().map(|(i, v)| (dot_f32(&dense, v), i as i64)).collect();
            exact.sort_by(|a, b| b.0.total_cmp(&a.0));
            let truth: HashSet<i64> = exact.iter().take(10).map(|e| e.1).collect();
            let got = idx.nearest(&qv, 10, None);
            assert_eq!(got.len(), 10);
            found += got.iter().filter(|(id, _)| truth.contains(id)).count();
            total += 10;
        }
        let recall = found as f32 / total as f32;
        assert!(recall >= 0.9, "recall@10 vs exact = {recall}");
    }
}

//! `kratos bench` — deterministic, hardware-independent measurements of the
//! parts that can run anywhere: Cerebro memory (embed, remember, search),
//! capability lookup and telemetry snapshots. GPU, capture and hook latency
//! are measured on the Windows host by the HUD's own stream stats.

use kratos_actions::{Telemetry, CAPABILITIES};
use kratos_memory::{embed, Cerebro};
use serde::Serialize;
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct Latency {
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub samples: usize,
}

impl Latency {
    pub fn from_samples(samples: &mut [f64]) -> Self {
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = samples.len();
        if n == 0 {
            return Self { p50_ms: 0.0, p95_ms: 0.0, max_ms: 0.0, samples: 0 };
        }
        let pick = |q: f64| samples[((n as f64 * q).ceil() as usize).saturating_sub(1).min(n - 1)];
        Self { p50_ms: round3(pick(0.50)), p95_ms: round3(pick(0.95)), max_ms: round3(samples[n - 1]), samples: n }
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryBench {
    pub entries: usize,
    pub remember_total_ms: f64,
    pub embed_us_per_call: f64,
    pub search: Latency,
    pub search_misses: usize,
    pub bundle_chars: usize,
    pub stats: kratos_memory::MemoryStats,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    pub version: String,
    pub target: String,
    pub memory: MemoryBench,
    pub embed_throughput_per_sec: f64,
    pub capability_lookup_ns: f64,
    pub telemetry: Latency,
    pub process_count: usize,
}

const TOPICS: &[&str] = &[
    "deployment pipeline",
    "rust borrow checker",
    "cerebro memory graph",
    "liquid glass shader",
    "keyboard hook debounce",
    "power plan overdrive",
    "meeting notes transcript",
    "network port audit",
    "home assistant scene",
    "gesture landmark model",
];

/// Build a synthetic corpus that exercises FTS5, vectors and the entity graph.
fn synthetic_entry(i: usize) -> String {
    let topic = TOPICS[i % TOPICS.len()];
    let project = ["kratos", "deskdive", "ultron", "prometheus", "chronos"][i % 5];
    format!(
        "note {i}: working on {project} {topic} with owner user{} on windows workstation; priority {}; status {}",
        i % 7,
        i % 5,
        if i % 3 == 0 { "open" } else { "done" }
    )
}

pub fn run(entries: usize) -> BenchReport {
    let entries = entries.clamp(50, 20_000);
    let memory = Cerebro::open_in_memory().expect("in-memory Cerebro always opens");

    // Embedding throughput.
    let embed_start = Instant::now();
    const EMBED_CALLS: usize = 2_000;
    let mut sink = 0.0f32;
    for i in 0..EMBED_CALLS {
        let v = embed(TOPICS[i % TOPICS.len()]);
        sink += v[0];
    }
    let embed_secs = embed_start.elapsed().as_secs_f64();
    std::hint::black_box(sink);
    let embed_us_per_call = embed_secs * 1e6 / EMBED_CALLS as f64;
    let embed_throughput_per_sec = EMBED_CALLS as f64 / embed_secs.max(1e-9);

    // Remember.
    let remember_start = Instant::now();
    for i in 0..entries {
        memory.remember(&synthetic_entry(i), "note", "bench", 0.5).expect("remember");
    }
    let remember_total_ms = remember_start.elapsed().as_secs_f64() * 1000.0;

    // Search: both lexical hits and semantic-only phrasing.
    let queries = [
        "deployment pipeline", "shader", "keyboard hook", "deployment", "rust borrow", "home assistant", "port audit", "landmark", "overdrive", "cerebro",
    ];
    let mut samples = Vec::with_capacity(60);
    let mut hits = 0usize;
    let mut misses = 0usize;
    for round in 0..6 {
        for q in queries {
            let query = if round % 2 == 0 { q.to_string() } else { format!("{q} of the {round}") };
            let t = Instant::now();
            let found = memory.search(&query, 6).expect("search");
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
            if found.is_empty() {
                misses += 1;
            } else {
                hits += found.len();
            }
        }
    }
    let _ = hits;
    let search = Latency::from_samples(&mut samples);
    let bundle_chars = memory.context_bundle("deployment pipeline on kratos", 6).map(|s| s.chars().count()).unwrap_or(0);
    let stats = memory.stats().unwrap_or_default();

    // Capability lookup.
    let lookup_start = Instant::now();
    const LOOKUPS: usize = 20_000;
    let mut found = 0usize;
    for i in 0..LOOKUPS {
        let id = CAPABILITIES[i % CAPABILITIES.len()].id;
        if kratos_actions::registry::find(id).is_some() {
            found += 1;
        }
    }
    let lookup_ns = lookup_start.elapsed().as_secs_f64() * 1e9 / LOOKUPS as f64;
    assert_eq!(found, LOOKUPS);

    // Telemetry snapshot.
    let mut telemetry = Telemetry::new();
    let _warmup = telemetry.snapshot();
    let mut tele_samples = Vec::with_capacity(25);
    let mut process_count = 0usize;
    for _ in 0..25 {
        let t = Instant::now();
        let snap = telemetry.snapshot();
        tele_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        process_count = snap.process_count;
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    let telemetry = Latency::from_samples(&mut tele_samples);

    BenchReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        target: crate::platform::target_label().to_string(),
        memory: MemoryBench {
            entries,
            remember_total_ms: round3(remember_total_ms),
            embed_us_per_call: round3(embed_us_per_call),
            search,
            search_misses: misses,
            bundle_chars,
            stats,
        },
        embed_throughput_per_sec: round3(embed_throughput_per_sec),
        capability_lookup_ns: (lookup_ns * 10.0).round() / 10.0,
        telemetry,
        process_count,
    }
}

pub fn render_text(report: &BenchReport) -> String {
    let m = &report.memory;
    format!(
        "KRATOS BENCH  v{}  target {}\n\
         \n\
         Cerebro memory ({entries} entries)\n\
           remember total   {remember:.1} ms\n\
           search p50/p95   {p50:.2} / {p95:.2} ms  (max {max:.2} ms, {samples} queries, {misses} empty results)\n\
           context bundle   {bundle} chars\n\
           stored           {memories} memories · {entities} entities · {links} links\n\
         \n\
         Embeddings          {embed:.1} us/call  ({throughput:.0} calls/sec, 384-D)\n\
         Capability lookup   {lookup:.1} ns/lookup  (51 registered)\n\
         Telemetry snapshot  p50 {tp50:.2} ms · p95 {tp95:.2} ms  ({procs} processes)\n",
        report.version,
        report.target,
        entries = m.entries,
        remember = m.remember_total_ms,
        p50 = m.search.p50_ms,
        p95 = m.search.p95_ms,
        max = m.search.max_ms,
        samples = m.search.samples,
        misses = m.search_misses,
        bundle = m.bundle_chars,
        memories = m.stats.memories,
        entities = m.stats.entities,
        links = m.stats.links,
        embed = m.embed_us_per_call,
        throughput = report.embed_throughput_per_sec,
        lookup = report.capability_lookup_ns,
        tp50 = report.telemetry.p50_ms,
        tp95 = report.telemetry.p95_ms,
        procs = report.process_count,
    )
}

#[cfg(test)]
mod tests {
    use super::{render_text, run, Latency};

    #[test]
    fn latency_percentiles_are_ordered() {
        let mut s = vec![5.0, 1.0, 9.0, 3.0, 7.0, 2.0, 8.0, 4.0, 6.0, 10.0];
        let l = Latency::from_samples(&mut s);
        assert_eq!(l.samples, 10);
        assert_eq!(l.p50_ms, 5.0);
        assert_eq!(l.p95_ms, 10.0);
        assert_eq!(l.max_ms, 10.0);
        let empty = Latency::from_samples(&mut []);
        assert_eq!(empty.samples, 0);
    }

    #[test]
    fn small_bench_runs_and_reports_real_counts() {
        let r = run(120);
        assert_eq!(r.memory.entries, 120);
        assert_eq!(r.memory.stats.memories, 120);
        assert!(r.memory.search.samples >= 60);
        assert!(r.memory.search.p50_ms >= 0.0);
        assert!(r.memory.search_misses <= 6, "at most a few paraphrase queries may miss: {}", r.memory.search_misses);
        assert!(r.embed_throughput_per_sec > 0.0);
        assert!(r.capability_lookup_ns > 0.0);
        let text = render_text(&r);
        assert!(text.contains("120 entries"));
        assert!(text.contains("51 registered"));
    }
}

//! Recall latency probe: `cargo run --release -p kratos-memory --example recall_bench -- 25000`
//! Builds a synthetic corpus (the same shape `kratos bench` uses) and reports
//! remember throughput plus search p50/p95/max.

use kratos_memory::Cerebro;
use std::time::Instant;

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

fn entry(i: usize) -> String {
    let topic = TOPICS[i % TOPICS.len()];
    let project = ["kratos", "deskdive", "ultron", "prometheus", "chronos"][i % 5];
    format!(
        "note {i}: working on {project} {topic} with owner user{} on windows workstation; priority {}; status {}",
        i % 7,
        i % 5,
        if i.is_multiple_of(3) { "open" } else { "done" }
    )
}

fn pct(samples: &mut [f64], q: f64) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len();
    samples[((n as f64 * q).ceil() as usize).saturating_sub(1).min(n - 1)]
}

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(25_000);
    let memory = Cerebro::open_in_memory().expect("open");
    let t = Instant::now();
    for i in 0..n {
        memory.remember(&entry(i), "note", "bench", 0.5).expect("remember");
    }
    let remember_ms = t.elapsed().as_secs_f64() * 1000.0;
    let queries = [
        "deployment pipeline",
        "shader",
        "keyboard hook",
        "deployment",
        "rust borrow",
        "home assistant",
        "port audit",
        "landmark",
        "overdrive",
        "cerebro",
        "what was the status of the ultron keyboard work",
        "glass shaders for the hud",
    ];
    // Warm-up (lazy index load, statement cache).
    let _ = memory.search("warm up query", 6);
    let mut samples = Vec::new();
    let mut misses = 0;
    for round in 0..8 {
        for q in queries {
            let query = if round % 2 == 0 { q.to_string() } else { format!("{q} of the {round}") };
            let t = Instant::now();
            let hits = memory.search(&query, 6).expect("search");
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
            if hits.is_empty() {
                misses += 1;
            }
        }
    }
    let p50 = pct(&mut samples, 0.50);
    let p95 = pct(&mut samples, 0.95);
    let max = pct(&mut samples, 1.0);
    println!(
        "entries={n} remember_total_ms={remember_ms:.1} remember_us_per_entry={:.1} search_p50_ms={p50:.3} search_p95_ms={p95:.3} search_max_ms={max:.3} misses={misses} memories={}",
        remember_ms * 1000.0 / n as f64,
        memory.stats().expect("stats").memories
    );
}

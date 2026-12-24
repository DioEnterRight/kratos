//! `kratos bench` — repeatable measurements of the
//! parts that run anywhere: Cerebro memory (embed, remember, search), the
//! offline intent engine, capability lookup, the event bus that feeds the HUD,
//! a full offline agent turn, telemetry snapshots and UI Automation (a
//! read-only walk of the foreground window on Windows, plus the pure
//! compaction and name resolution everywhere). Nothing here changes the
//! desktop, touches the network or writes to the user's data folder; GPU, capture
//! and hook latency are measured on the Windows host by the HUD's own frame stats.
//!
//! The `latency` part is the exception: it reads what a running KRATOS recorded
//! in the log folder (timings and counts of real commands, no text), so it differs
//! from PC to PC and from run to run.
//!
//! JSON field names are stable: the build script and CI read
//! `memory.{entries,search.p50_ms,search.p95_ms,remember_total_ms,embed_us_per_call}`
//! and `telemetry.p50_ms`.

use kratos_actions::intent::{self, IntentContext};
use kratos_actions::{build_brain, Agent, CapabilityEngine, EngineContext, PortableHooks, Source, Telemetry, CAPABILITIES};
use kratos_core::{AssistantMode, EventBus, FeedKind, KratosConfig, SafetyGate, Secrets, Speaker};
use kratos_memory::{embed, Cerebro};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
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
        let (p50, p95, max) = percentiles(samples);
        Self { p50_ms: round3(p50), p95_ms: round3(p95), max_ms: round3(max), samples: samples.len() }
    }
}

/// Sorts in place and returns (p50, p95, max); zeros for no samples.
fn percentiles(samples: &mut [f64]) -> (f64, f64, f64) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = samples.len();
    if n == 0 {
        return (0.0, 0.0, 0.0);
    }
    let pick = |q: f64| samples[((n as f64 * q).ceil() as usize).saturating_sub(1).min(n - 1)];
    (pick(0.50), pick(0.95), samples[n - 1])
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

/// Offline intent parsing (the reflex path that never waits for a model).
#[derive(Debug, Clone, Serialize)]
pub struct IntentBench {
    pub phrases: usize,
    pub calls: usize,
    pub p50_us: f64,
    pub p95_us: f64,
    pub max_us: f64,
    /// Phrases that resolve to a reflex (run without a model round-trip).
    pub reflexes: usize,
}

/// The local fast path: parse + route + launch-guard decision for everyday
/// spoken commands (English and Hinglish). Nothing is launched.
#[derive(Debug, Clone, Serialize)]
pub struct FastPathBench {
    pub phrases: usize,
    /// Phrases routed locally (no model round-trip).
    pub local: usize,
    pub p50_us: f64,
    pub p95_us: f64,
    /// App pack size (apps / pre-built actions) the router matches against.
    pub pack_apps: usize,
    pub pack_actions: usize,
}

/// Event bus throughput: what the HUD and voice threads push per frame.
#[derive(Debug, Clone, Serialize)]
pub struct BusBench {
    pub events: usize,
    pub emit_ns_per_event: f64,
    pub emit_per_sec: f64,
    pub drain_per_sec: f64,
}

/// End-to-end agent turns on the offline brain and portable hooks.
#[derive(Debug, Clone, Serialize)]
pub struct AgentBench {
    pub turns: usize,
    pub latency: Latency,
    pub reflex_p50_ms: f64,
    pub reasoned_p50_ms: f64,
    pub brain_chain: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    pub version: String,
    pub target: String,
    pub memory: MemoryBench,
    pub embed_throughput_per_sec: f64,
    pub capability_lookup_ns: f64,
    pub intent: IntentBench,
    pub fastpath: FastPathBench,
    pub event_bus: BusBench,
    pub agent: AgentBench,
    pub telemetry: Latency,
    pub process_count: usize,
    /// Per-stage medians: this run's agent turns, recorded real commands
    /// (last 50) and speculative-start counters.
    pub latency: serde_json::Value,
    pub uia: crate::uia_cli::UiaBench,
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

/// Commands people actually give KRATOS, reflexes and free-form mixed.
const PHRASES: &[&str] = &[
    "open spotify",
    "volume 30",
    "mute",
    "system status",
    "what time is it",
    "remind me in 10 minutes to stretch",
    "set a timer for 25 minutes",
    "coding mode",
    "read my screen",
    "scan the network",
    "kratos, pause the music",
    "next track",
    "lock my pc",
    "take a screenshot",
    "what's using my cpu",
    "tell me a joke about rust lifetimes",
    "summarize what I worked on today",
    "who are you",
    "close notepad",
    "search the web for wgpu liquid glass",
    "brief me",
    "how is my pc doing",
    "draft a reply to the last email from priya",
    "explain the borrow checker like I'm five",
];

/// Everyday commands the fast path should take without a model.
const FAST_PHRASES: &[&str] = &[
    "open chrome",
    "open chrome and then youtube",
    "chrome kholo aur youtube chalao",
    "youtube kholo",
    "open gmail",
    "play lofi beats on youtube",
    "youtube pe arijit singh chalao",
    "volume up",
    "set volume to 40",
    "next song",
    "take a screenshot",
    "set a timer for 5 minutes",
    "open bluetooth settings",
    "close notepad",
    "open github.com",
    "ruko",
    "search amazon for earbuds",
    "amazon pe earbuds dhundo",
    "open downloads folder",
    "volume settings",
    "new incognito window",
    "next tab",
    "pause the video",
    "snap left",
    "work mode",
];

/// Agent turns with no side effects outside the process: a direct answer,
/// a read-only capability and a free-form sentence for the reasoning loop.
const AGENT_PHRASES: &[&str] = &["what time is it", "system status", "tell me about the ocean"];

/// Build a synthetic corpus that exercises FTS5, vectors and the entity graph.
fn synthetic_entry(i: usize) -> String {
    let topic = TOPICS[i % TOPICS.len()];
    let project = ["kratos", "deskdive", "ultron", "prometheus", "chronos"][i % 5];
    format!(
        "note {i}: working on {project} {topic} with owner user{} on windows workstation; priority {}; status {}",
        i % 7,
        i % 5,
        if i.is_multiple_of(3) { "open" } else { "done" }
    )
}

fn bench_memory(entries: usize) -> (MemoryBench, f64) {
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
    ];
    let mut samples = Vec::with_capacity(60);
    let mut misses = 0usize;
    for round in 0..6 {
        for q in queries {
            let query = if round % 2 == 0 { q.to_string() } else { format!("{q} of the {round}") };
            let t = Instant::now();
            let found = memory.search(&query, 6).expect("search");
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
            if found.is_empty() {
                misses += 1;
            }
        }
    }
    let search = Latency::from_samples(&mut samples);
    let bundle_chars = memory.context_bundle("deployment pipeline on kratos", 6).map(|s| s.chars().count()).unwrap_or(0);
    let stats = memory.stats().unwrap_or_default();
    let bench = MemoryBench {
        entries,
        remember_total_ms: round3(remember_total_ms),
        embed_us_per_call: round3(embed_us_per_call),
        search,
        search_misses: misses,
        bundle_chars,
        stats,
    };
    (bench, round3(embed_throughput_per_sec))
}

fn bench_capability_lookup() -> f64 {
    const LOOKUPS: usize = 20_000;
    let start = Instant::now();
    let mut found = 0usize;
    for i in 0..LOOKUPS {
        let id = CAPABILITIES[i % CAPABILITIES.len()].id;
        if kratos_actions::registry::find(id).is_some() {
            found += 1;
        }
    }
    let ns = start.elapsed().as_secs_f64() * 1e9 / LOOKUPS as f64;
    std::hint::black_box(found);
    (ns * 10.0).round() / 10.0
}

fn bench_intent() -> IntentBench {
    const ROUNDS: usize = 40;
    let ctx = IntentContext::default();
    let reflexes = PHRASES.iter().filter(|p| intent::is_reflex(&intent::parse(p, &ctx))).count();
    let mut samples = Vec::with_capacity(ROUNDS * PHRASES.len());
    for _ in 0..ROUNDS {
        for phrase in PHRASES {
            let t = Instant::now();
            let parsed = intent::parse(phrase, &ctx);
            samples.push(t.elapsed().as_secs_f64() * 1e6);
            std::hint::black_box(parsed);
        }
    }
    let calls = samples.len();
    let (p50, p95, max) = percentiles(&mut samples);
    IntentBench { phrases: PHRASES.len(), calls, p50_us: round3(p50), p95_us: round3(p95), max_us: round3(max), reflexes }
}

fn bench_fastpath() -> FastPathBench {
    const ROUNDS: usize = 40;
    let ctx = IntentContext::default();
    // parse the pack before timing (startup does this on a background thread)
    let stats = kratos_actions::apppack::pack().stats();
    let mut local = 0usize;
    let mut samples = Vec::with_capacity(ROUNDS * FAST_PHRASES.len());
    for round in 0..ROUNDS {
        // a fresh guard per round: the decision, not the rate limit, is measured
        let guard = kratos_actions::guard::ActionGuard::new();
        for phrase in FAST_PHRASES {
            let t = Instant::now();
            let parsed = intent::parse(phrase, &ctx);
            let routed_local = intent::is_reflex(&parsed);
            if let intent::Intent::Capability { id, args } = &parsed {
                std::hint::black_box(guard.check_launch(id, args, t));
            }
            samples.push(t.elapsed().as_secs_f64() * 1e6);
            if round == 0 && routed_local {
                local += 1;
            }
        }
    }
    let (p50, p95, _) = percentiles(&mut samples);
    FastPathBench {
        phrases: FAST_PHRASES.len(),
        local,
        p50_us: round3(p50),
        p95_us: round3(p95),
        pack_apps: stats.apps,
        pack_actions: stats.actions,
    }
}

fn bench_event_bus() -> BusBench {
    const EVENTS: usize = 12_000;
    let (bus, rx) = EventBus::channel();
    let start = Instant::now();
    for i in 0..EVENTS {
        match i % 3 {
            0 => bus.feed(FeedKind::Tool, "system_monitor", "CPU 12% · memory 41%", Some(true), Some(1.5)),
            1 => bus.caption(Speaker::Kratos, "All systems nominal, sir.", i.is_multiple_of(2)),
            _ => bus.mode(if i.is_multiple_of(2) { AssistantMode::Thinking } else { AssistantMode::Executing }),
        }
    }
    let emit_secs = start.elapsed().as_secs_f64().max(1e-9);
    let start = Instant::now();
    let drained = rx.try_iter().count();
    let drain_secs = start.elapsed().as_secs_f64().max(1e-9);
    BusBench {
        events: drained,
        emit_ns_per_event: round3(emit_secs * 1e9 / EVENTS as f64),
        emit_per_sec: (EVENTS as f64 / emit_secs).round(),
        drain_per_sec: (drained as f64 / drain_secs).round(),
    }
}

/// Scratch folder for the agent's plugin directory, removed afterwards.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let path = std::env::temp_dir().join(format!("kratos-bench-{}-{nanos}", std::process::id()));
        let _ = std::fs::create_dir_all(&path);
        Self(path)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bench_agent() -> AgentBench {
    const ROUNDS: usize = 3;
    let scratch = ScratchDir::new();
    let mut cfg = KratosConfig::default();
    cfg.brain.provider = "offline".into();
    cfg.brain.fallback_provider = "offline".into();
    cfg.prometheus.enabled = false;
    cfg.prometheus.plugin_dir = Some(scratch.0.join("plugins").to_string_lossy().into_owned());
    let secrets = Secrets::default();
    let brain = build_brain(&cfg, &secrets);
    let brain_chain = brain.labels();
    let ctx = EngineContext {
        config: Arc::new(cfg),
        config_path: scratch.0.join("kratos.toml"),
        secrets,
        hooks: Arc::new(PortableHooks::default()),
        memory: Arc::new(Cerebro::open_in_memory().expect("in-memory Cerebro always opens")),
        gate: Arc::new(SafetyGate::default()),
        bus: EventBus::sink(),
    };
    let agent = Agent::new(Arc::new(CapabilityEngine::new(ctx)), brain);
    let mut all = Vec::with_capacity(ROUNDS * AGENT_PHRASES.len());
    let mut reflex = Vec::new();
    let mut reasoned = Vec::new();
    for _ in 0..ROUNDS {
        for phrase in AGENT_PHRASES {
            let t = Instant::now();
            let reply = agent.handle(phrase, Source::Cli);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            all.push(ms);
            if reply.provider == "reflex" || reply.provider == "local" {
                reflex.push(ms);
            } else {
                reasoned.push(ms);
            }
        }
    }
    let turns = all.len();
    AgentBench {
        turns,
        latency: Latency::from_samples(&mut all),
        reflex_p50_ms: round3(percentiles(&mut reflex).0),
        reasoned_p50_ms: round3(percentiles(&mut reasoned).0),
        brain_chain,
    }
}

fn bench_telemetry() -> (Latency, usize) {
    let mut telemetry = Telemetry::new();
    let _warmup = telemetry.snapshot();
    let mut samples = Vec::with_capacity(25);
    let mut process_count = 0usize;
    for _ in 0..25 {
        let t = Instant::now();
        let snap = telemetry.snapshot();
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
        process_count = snap.process_count;
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    (Latency::from_samples(&mut samples), process_count)
}

pub fn run(entries: usize) -> BenchReport {
    let entries = entries.clamp(50, 20_000);
    let (memory, embed_throughput_per_sec) = bench_memory(entries);
    let capability_lookup_ns = bench_capability_lookup();
    let intent = bench_intent();
    let fastpath = bench_fastpath();
    let event_bus = bench_event_bus();
    let agent = bench_agent();
    let (telemetry, process_count) = bench_telemetry();
    BenchReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        target: crate::platform::target_label().to_string(),
        memory,
        embed_throughput_per_sec,
        capability_lookup_ns,
        intent,
        fastpath,
        event_bus,
        agent,
        telemetry,
        process_count,
        latency: crate::speculate::bench_json(&crate::logging::log_dir()),
        uia: crate::uia_cli::bench(),
    }
}

/// "4.7 M/s"-style rate.
fn rate(per_sec: f64) -> String {
    match per_sec {
        r if r >= 1e6 => format!("{:.1} M/s", r / 1e6),
        r if r >= 1e3 => format!("{:.1} k/s", r / 1e3),
        r => format!("{r:.0}/s"),
    }
}

/// "bench turn done p50 0.42 ms · recorded 12 cmds: intent 3 · dispatch 5 · action 6 · verified 410 · done 415 ms (p50) · speculation 7/9 hits".
fn latency_row(v: &serde_json::Value) -> String {
    let r = &v["recorded"];
    let ms = |k: &str| r[k].as_f64().map(|x| format!("{x:.0}")).unwrap_or_else(|| "–".into());
    let own = v["bench_turns"]["done_p50_ms"].as_f64().map(|x| format!("{x:.2}")).unwrap_or_else(|| "–".into());
    format!(
        "bench turn done p50 {own} ms · recorded {} cmds: intent {} · dispatch {} · action {} · verified {} · done {} ms (p50) · speculation {}/{} hits",
        r["commands"].as_u64().unwrap_or(0),
        ms("intent_p50_ms"),
        ms("dispatch_p50_ms"),
        ms("action_start_p50_ms"),
        ms("verified_p50_ms"),
        ms("done_p50_ms"),
        v["speculation"]["hits"].as_u64().unwrap_or(0),
        v["speculation"]["committed"].as_u64().unwrap_or(0),
    )
}

pub fn render_text(report: &BenchReport) -> String {
    let m = &report.memory;
    let i = &report.intent;
    let b = &report.event_bus;
    let a = &report.agent;
    let rows: Vec<(String, String)> = vec![
        ("remember total".into(), format!("{:.1} ms for {} entries", m.remember_total_ms, m.entries)),
        (
            "search p50/p95".into(),
            format!(
                "{:.2} / {:.2} ms  (max {:.2} ms, {} queries, {} empty results)",
                m.search.p50_ms, m.search.p95_ms, m.search.max_ms, m.search.samples, m.search_misses
            ),
        ),
        ("context bundle".into(), format!("{} chars", m.bundle_chars)),
        ("stored".into(), format!("{} memories · {} entities · {} links", m.stats.memories, m.stats.entities, m.stats.links)),
        ("embeddings".into(), format!("{:.1} us/call  ({:.0} calls/sec, 384-D)", m.embed_us_per_call, report.embed_throughput_per_sec)),
        ("capability lookup".into(), format!("{:.1} ns/lookup  ({} registered)", report.capability_lookup_ns, CAPABILITIES.len())),
        (
            "intent parse".into(),
            format!("p50 {:.1} us · p95 {:.1} us  ({} phrases, {} reflexes, {} calls)", i.p50_us, i.p95_us, i.phrases, i.reflexes, i.calls),
        ),
        (
            "fast-path route".into(),
            format!(
                "p50 {:.1} us · p95 {:.1} us  ({}/{} everyday phrases run locally, no model; app pack {} apps · {} actions)",
                report.fastpath.p50_us,
                report.fastpath.p95_us,
                report.fastpath.local,
                report.fastpath.phrases,
                report.fastpath.pack_apps,
                report.fastpath.pack_actions
            ),
        ),
        (
            "event bus".into(),
            format!(
                "emit {:.0} ns/event ({}) · drain {}  ({} events)",
                b.emit_ns_per_event,
                rate(b.emit_per_sec),
                rate(b.drain_per_sec),
                b.events
            ),
        ),
        (
            "offline agent turn".into(),
            format!(
                "p50 {:.2} ms · p95 {:.2} ms  (reflex p50 {:.2} ms · reasoned p50 {:.2} ms, {} turns)",
                a.latency.p50_ms, a.latency.p95_ms, a.reflex_p50_ms, a.reasoned_p50_ms, a.turns
            ),
        ),
        ("command latency".into(), latency_row(&report.latency)),
        (
            "telemetry snapshot".into(),
            format!("p50 {:.2} ms · p95 {:.2} ms  ({} processes)", report.telemetry.p50_ms, report.telemetry.p95_ms, report.process_count),
        ),
        ("ui snapshot".into(), crate::uia_cli::bench_row(&report.uia)),
    ];
    let width = rows.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    let mut out = format!("KRATOS BENCH · v{} · {}\n\nCerebro memory ({} entries)\n", report.version, report.target, m.entries);
    for (n, (key, value)) in rows.iter().enumerate() {
        if n == 5 {
            out.push_str("\nPipeline\n");
        }
        out.push_str(&format!("  {key:<width$}  {value}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(percentiles(&mut []), (0.0, 0.0, 0.0));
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
        assert_eq!(r.intent.phrases, PHRASES.len());
        assert_eq!(r.intent.calls, PHRASES.len() * 40);
        assert!(r.intent.reflexes >= 10, "most everyday commands are reflexes: {}", r.intent.reflexes);
        assert!(r.intent.p95_us >= r.intent.p50_us);
        assert_eq!(r.fastpath.local, FAST_PHRASES.len(), "every everyday phrase takes the local fast path");
        assert!(r.fastpath.p95_us < 5_000.0, "fast-path routing is microseconds: {:?}", r.fastpath);
        assert_eq!(r.event_bus.events, 12_000, "every emitted event is drained");
        assert!(r.event_bus.emit_per_sec > 0.0 && r.event_bus.drain_per_sec > 0.0);
        assert_eq!(r.agent.turns, 9);
        assert_eq!(r.agent.brain_chain, vec!["offline · intent engine".to_string()]);
        assert!(r.agent.reflex_p50_ms > 0.0 && r.agent.reasoned_p50_ms > 0.0, "{:?}", r.agent);
        let text = render_text(&r);
        assert!(text.contains("120 entries"));
        assert!(text.contains(&format!("{} registered", kratos_actions::CAPABILITIES.len())));
        assert!(text.contains("offline agent turn"));
        assert!(text.contains("intent parse"));
        assert!(text.contains("fast-path route"));
    }

    #[test]
    fn json_keeps_the_fields_scripts_read() {
        let json = serde_json::to_value(run(50)).unwrap();
        for pointer in [
            "/memory/entries",
            "/memory/search/p50_ms",
            "/memory/search/p95_ms",
            "/memory/remember_total_ms",
            "/memory/embed_us_per_call",
            "/telemetry/p50_ms",
        ] {
            assert!(json.pointer(pointer).is_some_and(|v| v.is_number()), "{pointer} missing");
        }
        for pointer in ["/intent/p50_us", "/event_bus/emit_per_sec", "/agent/latency/p50_ms", "/capability_lookup_ns"] {
            assert!(json.pointer(pointer).is_some_and(|v| v.is_number()), "{pointer} missing");
        }
    }

    #[test]
    fn rates_are_human_readable() {
        assert_eq!(rate(4_700_000.0), "4.7 M/s");
        assert_eq!(rate(12_500.0), "12.5 k/s");
        assert_eq!(rate(950.0), "950/s");
    }

    #[test]
    fn text_rows_are_aligned() {
        let text = render_text(&run(50));
        let rows: Vec<&str> = text.lines().filter(|l| l.starts_with("  ")).collect();
        assert_eq!(rows.len(), 13);
        // Keys contain single spaces only; at least two spaces separate the value.
        let col = rows.iter().map(|r| r.trim_start().split("  ").next().unwrap().len()).max().unwrap() + 4;
        for row in rows {
            let chars: Vec<char> = row.chars().collect();
            assert!(chars[col - 1] == ' ' && chars[col] != ' ', "value not at column {col}: {row:?}");
        }
    }
}

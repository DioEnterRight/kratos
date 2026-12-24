//! Speculative start on partial transcripts.
//!
//! While the user is still speaking, every partial transcript (Gemini Live
//! input transcription, Windows speech hypotheses) goes through the local
//! intent matcher. When the predicted command changes, KRATOS pre-warms what
//! it will need ([`kratos_actions::prewarm`]: launch target + executable
//! read-ahead, DNS, the brain's TLS connection) on a background thread. That
//! is all: nothing runs on the desktop until the final transcript arrives and
//! goes through the normal agent path. On the final transcript the
//! speculation is committed: a *hit* when the final intent is the one that
//! was pre-warmed, a *miss* otherwise. Hit rate and the pre-warm time taken
//! off the critical path are logged and kept for `kratos doctor`/`bench`.

use kratos_actions::intent::IntentContext;
use kratos_actions::prewarm::{self, WarmPlan};
use kratos_actions::Agent;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A prediction older than this is stale (the user paused or gave up).
const PENDING_TTL: Duration = Duration::from_secs(20);

struct Pending {
    gen: u64,
    key: String,
    started: Instant,
    /// A pre-warm was started for this prediction.
    warming: bool,
    /// Milliseconds the pre-warm took, once it finished.
    warm_ms: Option<f32>,
}

/// Counters kept across commits.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpecStats {
    /// Commands that had a speculation when their final transcript arrived.
    pub committed: u64,
    pub hits: u64,
    pub misses: u64,
    /// Pre-warm milliseconds finished before the hits committed.
    pub saved_ms_total: f64,
    /// Milliseconds between the first matching partial and the commit, summed over hits.
    pub lead_ms_total: f64,
}

impl SpecStats {
    pub fn hit_rate(&self) -> f64 {
        if self.committed == 0 {
            0.0
        } else {
            self.hits as f64 / self.committed as f64
        }
    }

    pub fn line(&self) -> String {
        if self.committed == 0 {
            return "no speculative commands yet".into();
        }
        let avg = if self.hits == 0 { 0.0 } else { self.saved_ms_total / self.hits as f64 };
        let lead = if self.hits == 0 { 0.0 } else { self.lead_ms_total / self.hits as f64 };
        format!(
            "{}/{} hits ({:.0}%), {avg:.0} ms pre-warmed per hit, prediction {lead:.0} ms before end of speech",
            self.hits,
            self.committed,
            self.hit_rate() * 100.0
        )
    }
}

/// What a commit found.
#[derive(Debug, Clone, PartialEq)]
pub enum Commit {
    /// No speculation was pending.
    Nothing,
    Hit {
        saved_ms: f32,
        lead_ms: f32,
    },
    Miss,
}

/// Speculation state for one process.
pub struct Speculator {
    pending: Arc<Mutex<Option<Pending>>>,
    stats: Mutex<SpecStats>,
    gen: AtomicU64,
    warming: Arc<AtomicBool>,
    sink: Mutex<Option<PathBuf>>,
}

impl Default for Speculator {
    fn default() -> Self {
        Self::new()
    }
}

impl Speculator {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(None)),
            stats: Mutex::new(SpecStats::default()),
            gen: AtomicU64::new(0),
            warming: Arc::new(AtomicBool::new(false)),
            sink: Mutex::new(None),
        }
    }

    pub fn global() -> &'static Speculator {
        static SPEC: OnceLock<Speculator> = OnceLock::new();
        SPEC.get_or_init(Speculator::new)
    }

    /// Persist the counters to `path` after every commit.
    pub fn set_sink(&self, path: PathBuf) {
        if let Some(saved) = load(&path) {
            if let Ok(mut s) = self.stats.lock() {
                *s = saved;
            }
        }
        if let Ok(mut s) = self.sink.lock() {
            *s = Some(path);
        }
    }

    /// A partial transcript predicted `plan`. A new prediction starts
    /// `warm` on a background thread (one at a time); the same prediction
    /// again does nothing. `warm` must be free of side effects.
    pub fn observe<F>(&self, plan: Option<WarmPlan>, warm: F)
    where
        F: FnOnce(&prewarm::WarmKind) -> (String, f32) + Send + 'static,
    {
        let Some(plan) = plan else { return };
        let gen = {
            let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            match pending.as_ref().filter(|p| p.key == plan.key && p.started.elapsed() < PENDING_TTL) {
                Some(p) if p.warming => return,
                // tracked while another warm-up ran: its turn may have come
                Some(p) => p.gen,
                None => {
                    let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
                    *pending = Some(Pending { gen, key: plan.key.clone(), started: Instant::now(), warming: false, warm_ms: None });
                    gen
                }
            }
        };
        if self.warming.swap(true, Ordering::SeqCst) {
            // A warm-up is still running; this prediction is tracked but not warmed.
            return;
        }
        self.mark_warming(gen, true);
        let slot = self.pending.clone();
        let busy = self.warming.clone();
        let kind = plan.kind.clone();
        let spawned = std::thread::Builder::new().name("kratos-speculate".into()).spawn(move || {
            let (detail, ms) = warm(&kind);
            tracing::debug!("speculative pre-warm ({ms:.0} ms): {detail}");
            if let Some(p) = slot.lock().unwrap_or_else(|p| p.into_inner()).as_mut().filter(|p| p.gen == gen) {
                p.warm_ms = Some(ms);
            }
            busy.store(false, Ordering::SeqCst);
        });
        if spawned.is_err() {
            self.mark_warming(gen, false);
            self.warming.store(false, Ordering::SeqCst);
        }
    }

    fn mark_warming(&self, gen: u64, on: bool) {
        if let Some(p) = self.pending.lock().unwrap_or_else(|p| p.into_inner()).as_mut().filter(|p| p.gen == gen) {
            p.warming = on;
        }
    }

    /// The final transcript resolved to `final_key` (`None` = nothing a
    /// speculation could cover). Clears the pending prediction.
    pub fn commit(&self, final_key: Option<&str>) -> Commit {
        let Some(p) = self.pending.lock().unwrap_or_else(|p| p.into_inner()).take() else { return Commit::Nothing };
        if p.started.elapsed() >= PENDING_TTL {
            return Commit::Nothing;
        }
        let lead_ms = p.started.elapsed().as_secs_f32() * 1000.0;
        let result = if final_key == Some(p.key.as_str()) {
            // Work done before the commit is off the critical path; a warm-up
            // still running has saved the part already done, one that never
            // started has saved nothing.
            Commit::Hit { saved_ms: if p.warming { p.warm_ms.unwrap_or(lead_ms).min(lead_ms) } else { 0.0 }, lead_ms }
        } else {
            Commit::Miss
        };
        let snapshot = {
            let mut s = self.stats.lock().unwrap_or_else(|p| p.into_inner());
            s.committed += 1;
            match &result {
                Commit::Hit { saved_ms, lead_ms } => {
                    s.hits += 1;
                    s.saved_ms_total += f64::from(*saved_ms);
                    s.lead_ms_total += f64::from(*lead_ms);
                }
                _ => s.misses += 1,
            }
            s.clone()
        };
        match &result {
            Commit::Hit { saved_ms, lead_ms } => {
                tracing::info!("speculation hit: {saved_ms:.0} ms pre-warmed, predicted {lead_ms:.0} ms early; {}", snapshot.line())
            }
            _ => tracing::info!("speculation miss: {}", snapshot.line()),
        }
        if let Some(path) = self.sink.lock().ok().and_then(|s| s.clone()) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, serde_json::to_string(&snapshot).unwrap_or_default());
        }
        result
    }

    #[cfg(test)]
    pub fn stats(&self) -> SpecStats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// Counters saved by a running KRATOS.
pub fn load(path: &Path) -> Option<SpecStats> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

#[cfg_attr(test, allow(dead_code))]
pub fn default_sink() -> PathBuf {
    kratos_core::config::user_data_dir().join("logs").join("speculation.json")
}

fn intent_ctx(agent: &Agent) -> IntentContext {
    let cfg = agent.engine.config();
    IntentContext {
        assistant: cfg.general.assistant_name.to_uppercase(),
        address: cfg.address(),
        workspaces: cfg.workspaces.keys().cloned().collect(),
    }
}

/// Voice host hook: the user is still speaking and has said `partial`.
pub fn observe_partial(agent: &Arc<Agent>, partial: &str) {
    let plan = prewarm::plan(partial, &intent_ctx(agent));
    let agent = agent.clone();
    Speculator::global().observe(plan, move |kind| prewarm::execute(&agent.engine, &agent.brain, kind));
}

/// Voice host hook: the final transcript is `text`; runs before the command.
pub fn commit_final(agent: &Agent, text: &str) -> Commit {
    let key = prewarm::plan(text, &intent_ctx(agent)).map(|p| p.key);
    Speculator::global().commit(key.as_deref())
}

/// `kratos doctor`: median latency of the last 50 recorded commands and the
/// speculation hit rate, from the files a running KRATOS keeps in `log_dir`.
pub fn doctor_check(log_dir: &Path) -> kratos_core::HealthCheck {
    let records = kratos_core::latency::load(&log_dir.join("latency.jsonl"));
    let spec = load(&log_dir.join("speculation.json")).unwrap_or_default();
    if records.is_empty() {
        return kratos_core::HealthCheck::ok("latency", "Command latency", "no commands timed yet; run KRATOS and give it a few commands");
    }
    let summary = kratos_core::latency::summarize(&records);
    kratos_core::HealthCheck::ok("latency", "Command latency", format!("{}; speculation: {}", summary.line(), spec.line()))
}

/// `kratos bench`: this run's own agent turns, the recorded commands of
/// real use, and the speculation counters.
pub fn bench_json(log_dir: &Path) -> serde_json::Value {
    let own = kratos_core::latency::summarize(&kratos_core::latency::LatencyLog::global().records());
    let recorded = kratos_core::latency::summarize(&kratos_core::latency::load(&log_dir.join("latency.jsonl")));
    let spec = load(&log_dir.join("speculation.json")).unwrap_or_default();
    serde_json::json!({
        "bench_turns": own.to_json(),
        "recorded": recorded.to_json(),
        "speculation": {
            "committed": spec.committed,
            "hits": spec.hits,
            "misses": spec.misses,
            "hit_rate": (spec.hit_rate() * 1000.0).round() / 1000.0,
            "saved_ms_total": spec.saved_ms_total.round(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_actions::prewarm::WarmKind;
    use std::sync::atomic::AtomicU32;

    fn plan(text: &str) -> Option<WarmPlan> {
        prewarm::plan(text, &IntentContext::default())
    }

    fn wait_for(cond: impl Fn() -> bool) {
        let t = Instant::now();
        while !cond() && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn partials_warm_once_and_only_a_matching_final_is_a_hit() {
        let spec = Speculator::new();
        let warms = Arc::new(AtomicU32::new(0));
        for partial in ["open note", "open notepad", "open notepad", "open notepad please"] {
            let w = warms.clone();
            spec.observe(plan(partial), move |kind| {
                assert!(matches!(kind, WarmKind::App(_) | WarmKind::Brain | WarmKind::Nothing));
                w.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                ("warm".into(), 20.0)
            });
            wait_for(|| !spec.warming.load(Ordering::SeqCst));
        }
        let n = warms.load(Ordering::SeqCst);
        assert!((1..=3).contains(&n), "a repeated prediction is not warmed again ({n})");
        let final_key = plan("open notepad").map(|p| p.key);
        match spec.commit(final_key.as_deref()) {
            Commit::Hit { saved_ms, lead_ms } => assert!(saved_ms <= lead_ms + 0.5 && saved_ms > 0.0, "{saved_ms} {lead_ms}"),
            other => panic!("expected a hit, got {other:?}"),
        }
        assert_eq!(spec.commit(final_key.as_deref()), Commit::Nothing, "a commit consumes the prediction");

        spec.observe(plan("open calculator"), |_| ("warm".into(), 1.0));
        let other = plan("open notepad").map(|p| p.key);
        assert_eq!(spec.commit(other.as_deref()), Commit::Miss, "a different final intent is a miss");
        let s = spec.stats();
        assert_eq!((s.committed, s.hits, s.misses), (2, 1, 1));
        assert!((s.hit_rate() - 0.5).abs() < 1e-9);
        assert!(s.line().contains("1/2 hits"));
    }

    #[test]
    fn a_prediction_that_was_never_warmed_saves_nothing_and_gets_its_turn_later() {
        let spec = Speculator::new();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        spec.observe(plan("open calculator"), move |_| {
            let _ = wait.recv();
            ("slow".into(), 5.0)
        });
        let key = plan("open notepad").map(|p| p.key);
        spec.observe(plan("open notepad"), |_| panic!("one warm-up at a time"));
        std::thread::sleep(Duration::from_millis(20));
        assert!(matches!(spec.commit(key.as_deref()), Commit::Hit { saved_ms, lead_ms } if saved_ms == 0.0 && lead_ms > 0.0));

        spec.observe(plan("open notepad"), |_| panic!("one warm-up at a time"));
        go.send(()).unwrap();
        wait_for(|| !spec.warming.load(Ordering::SeqCst));
        let warmed = Arc::new(AtomicBool::new(false));
        let w = warmed.clone();
        spec.observe(plan("open notepad"), move |_| {
            w.store(true, Ordering::SeqCst);
            ("warm".into(), 1.0)
        });
        wait_for(|| warmed.load(Ordering::SeqCst));
        assert!(warmed.load(Ordering::SeqCst), "the same prediction is warmed once the other warm-up ended");
    }

    #[test]
    fn speculation_never_runs_the_command_and_stop_words_are_ignored() {
        let spec = Speculator::new();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        spec.observe(plan("stop"), move |_| {
            r.store(true, Ordering::SeqCst);
            (String::new(), 0.0)
        });
        assert!(!ran.load(Ordering::SeqCst), "stop words are never speculated");
        assert_eq!(spec.commit(None), Commit::Nothing);
    }

    #[test]
    fn doctor_and_bench_summarise_the_logs() {
        let dir = tempfile::tempdir().unwrap();
        assert!(doctor_check(dir.path()).detail.contains("no commands timed yet"));
        let rec = kratos_core::latency::Record {
            origin: "voice".into(),
            label: "x".into(),
            ms: [Some(3.0), Some(5.0), Some(6.0), Some(400.0), Some(410.0)],
        };
        std::fs::write(dir.path().join("latency.jsonl"), format!("{}\n", serde_json::to_string(&rec).unwrap())).unwrap();
        let check = doctor_check(dir.path());
        assert!(check.detail.contains("verified 400 ms"), "{}", check.detail);
        let bench = bench_json(dir.path());
        assert_eq!(bench["recorded"]["commands"], 1);
        assert_eq!(bench["recorded"]["verified_p50_ms"], 400.0);
        assert!(bench["speculation"]["hit_rate"].is_number());
    }

    #[test]
    fn stats_survive_in_the_sink() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("speculation.json");
        let spec = Speculator::new();
        spec.set_sink(path.clone());
        spec.observe(plan("open notepad"), |_| (String::new(), 0.0));
        let key = plan("open notepad").map(|p| p.key);
        assert!(matches!(spec.commit(key.as_deref()), Commit::Hit { .. }));
        let saved = load(&path).expect("saved");
        assert_eq!(saved.hits, 1);
        let again = Speculator::new();
        again.set_sink(path);
        assert_eq!(again.stats().hits, 1);
    }
}

//! Per-command latency telemetry.
//!
//! Every directive gets a trace with five checkpoints measured from the
//! moment the user stopped speaking (or, for typed input, from the moment the
//! directive arrived): intent parsed → first dispatch → action started →
//! action verified → reply ready. Marks are set once (the first dispatch and
//! the first action count), so parallel tool calls do not overwrite each
//! other. Finished traces go to an in-memory ring and, once a sink is set, to
//! a small JSON-lines file so `kratos doctor` and `kratos bench` (separate
//! processes) can summarise the median of the last 50 commands. What was said
//! or typed is never part of a trace: it would end up in the log files,
//! whatever the memory mode is.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Checkpoints of one command, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Intent = 0,
    Dispatch = 1,
    ActionStart = 2,
    Verified = 3,
    Done = 4,
}

pub const STAGES: usize = 5;
pub const STAGE_NAMES: [&str; STAGES] = ["intent", "dispatch", "action_start", "verified", "done"];
/// Commands the summary covers.
pub const WINDOW: usize = 50;
/// A speech end older than this does not belong to the next directive.
const HEARD_TTL: Duration = Duration::from_secs(15);
/// The JSON-lines sink is trimmed back to `WINDOW` lines above this size.
const SINK_MAX_BYTES: u64 = 64 * 1024;

/// One finished command: milliseconds from its start to each checkpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// `voice` (measured from end of speech) or `typed`.
    pub origin: String,
    /// KRATOS's own name for the work, or empty for a directive. Never the owner's words.
    pub label: String,
    pub ms: [Option<f32>; STAGES],
}

struct Trace {
    t0: Instant,
    voice: bool,
    label: String,
    ms: [Option<f32>; STAGES],
}

#[derive(Default)]
struct State {
    heard: Option<Instant>,
    current: Option<Trace>,
    history: VecDeque<Record>,
    sink: Option<PathBuf>,
}

/// The process-wide latency log.
pub struct LatencyLog {
    state: Mutex<State>,
}

impl Default for LatencyLog {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyLog {
    pub fn new() -> Self {
        Self { state: Mutex::new(State::default()) }
    }

    pub fn global() -> &'static LatencyLog {
        static LOG: OnceLock<LatencyLog> = OnceLock::new();
        LOG.get_or_init(LatencyLog::new)
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut guard)
    }

    /// Persist finished records to `path` (JSON lines). Words that an older
    /// version wrote there are taken out first.
    pub fn set_sink(&self, path: PathBuf) {
        if let Err(e) = forget_words(&path) {
            tracing::warn!("old latency log not cleaned: {e}");
        }
        self.with(|s| s.sink = Some(path));
    }

    /// The user stopped speaking at `at`; the next directive measures from it.
    pub fn heard(&self, at: Instant) {
        self.with(|s| s.heard = Some(at));
    }

    /// Start a trace (replaces an unfinished one). `label` is written to the
    /// logs, so it must be a name of KRATOS's own, never what the owner said.
    pub fn begin(&self, label: &str) {
        let now = Instant::now();
        self.with(|s| {
            let heard = s.heard.take().filter(|t| now.duration_since(*t) <= HEARD_TTL && *t <= now);
            s.current = Some(Trace {
                t0: heard.unwrap_or(now),
                voice: heard.is_some(),
                label: label.chars().take(60).collect(),
                ms: [None; STAGES],
            });
        });
    }

    /// Start a trace only when none is running (Live tool calls arrive while
    /// a directive may already be traced). True when this call started one.
    pub fn begin_if_idle(&self, label: &str) -> bool {
        if self.with(|s| s.current.is_some()) {
            return false;
        }
        self.begin(label);
        true
    }

    /// Set a checkpoint of the running trace (first mark wins).
    pub fn mark(&self, stage: Stage) {
        self.with(|s| {
            if let Some(t) = s.current.as_mut() {
                let slot = &mut t.ms[stage as usize];
                if slot.is_none() {
                    *slot = Some(t.t0.elapsed().as_secs_f32() * 1000.0);
                }
            }
        });
    }

    /// Close the running trace and file it.
    pub fn finish(&self) -> Option<Record> {
        let (record, sink) = self.with(|s| {
            let mut t = s.current.take()?;
            if t.ms[Stage::Done as usize].is_none() {
                t.ms[Stage::Done as usize] = Some(t.t0.elapsed().as_secs_f32() * 1000.0);
            }
            let record = Record { origin: if t.voice { "voice" } else { "typed" }.into(), label: t.label, ms: t.ms };
            if s.history.len() == WINDOW {
                s.history.pop_front();
            }
            s.history.push_back(record.clone());
            Some((record, s.sink.clone()))
        })?;
        tracing::info!("latency: {}", describe(&record));
        if let Some(path) = sink {
            if let Err(e) = append(&path, &record) {
                tracing::debug!("latency log not written: {e}");
            }
        }
        Some(record)
    }

    /// The records of this process, oldest first.
    pub fn records(&self) -> Vec<Record> {
        self.with(|s| s.history.iter().cloned().collect())
    }
}

/// "voice 'live open_app': intent 4 ms → dispatch 6 → action 7 → verified 412 → done 415".
pub fn describe(r: &Record) -> String {
    let parts: Vec<String> = STAGE_NAMES.iter().zip(r.ms.iter()).filter_map(|(name, ms)| ms.map(|v| format!("{name} {v:.0} ms"))).collect();
    let label = if r.label.is_empty() { String::new() } else { format!(" '{}'", r.label) };
    format!("{}{label}: {}", r.origin, parts.join(" → "))
}

/// How [`LatencyLog::begin_if_idle`] callers name a tool call of a live conversation.
const LIVE_LABEL: &str = "live ";

/// Older versions kept words: the first ones of every directive were the label of its trace.
fn forget_words(path: &Path) -> std::io::Result<()> {
    let old = load(path);
    if old.iter().all(|r| r.label.is_empty() || r.label.starts_with(LIVE_LABEL)) {
        return Ok(());
    }
    let mut text = String::new();
    for mut r in old {
        if !r.label.starts_with(LIVE_LABEL) {
            r.label.clear();
        }
        text.push_str(&serde_json::to_string(&r).unwrap_or_default());
        text.push('\n');
    }
    std::fs::write(path, text)
}

fn append(path: &Path, record: &Record) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).map(|m| m.len() > SINK_MAX_BYTES).unwrap_or(false) {
        let keep = load(path);
        let start = keep.len().saturating_sub(WINDOW);
        let mut text = String::new();
        for r in &keep[start..] {
            text.push_str(&serde_json::to_string(r).unwrap_or_default());
            text.push('\n');
        }
        std::fs::write(path, text)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{}", serde_json::to_string(record).unwrap_or_default())
}

/// Records from a JSON-lines file (unreadable lines are skipped).
pub fn load(path: &Path) -> Vec<Record> {
    std::fs::read_to_string(path).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

/// Median of every checkpoint over the last [`WINDOW`] records.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub commands: usize,
    pub voice_commands: usize,
    /// Median milliseconds per stage (`None` when no record reached it).
    pub median_ms: [Option<f32>; STAGES],
}

impl Summary {
    pub fn to_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("commands".into(), self.commands.into());
        map.insert("voice_commands".into(), self.voice_commands.into());
        for (name, v) in STAGE_NAMES.iter().zip(self.median_ms.iter()) {
            map.insert(
                format!("{name}_p50_ms"),
                v.map(|x| serde_json::json!((x * 10.0).round() / 10.0)).unwrap_or(serde_json::Value::Null),
            );
        }
        serde_json::Value::Object(map)
    }

    /// One line for doctor: "12 commands · intent 3 ms · dispatch 5 ms …".
    pub fn line(&self) -> String {
        let parts: Vec<String> =
            STAGE_NAMES.iter().zip(self.median_ms.iter()).filter_map(|(n, v)| v.map(|x| format!("{n} {x:.0} ms"))).collect();
        format!("median of last {} commands ({} by voice): {}", self.commands, self.voice_commands, parts.join(" · "))
    }
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f32::total_cmp);
    let n = values.len();
    Some(if n % 2 == 1 { values[n / 2] } else { (values[n / 2 - 1] + values[n / 2]) / 2.0 })
}

pub fn summarize(records: &[Record]) -> Summary {
    let start = records.len().saturating_sub(WINDOW);
    let window = &records[start..];
    let mut median_ms = [None; STAGES];
    for (i, slot) in median_ms.iter_mut().enumerate() {
        *slot = median(window.iter().filter_map(|r| r.ms[i]).collect());
    }
    Summary { commands: window.len(), voice_commands: window.iter().filter(|r| r.origin == "voice").count(), median_ms }
}

/// Where the app keeps the JSON-lines log.
pub fn default_sink() -> PathBuf {
    crate::config::user_data_dir().join("logs").join("latency.jsonl")
}

pub fn heard(at: Instant) {
    LatencyLog::global().heard(at);
}

/// Start the trace of a directive. Its words are not kept.
pub fn begin(_directive: &str) {
    LatencyLog::global().begin("");
}

pub fn mark(stage: Stage) {
    LatencyLog::global().mark(stage);
}

pub fn finish() -> Option<Record> {
    LatencyLog::global().finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_measures_from_speech_end_and_first_marks_win() {
        let log = LatencyLog::new();
        log.heard(Instant::now() - Duration::from_millis(200));
        log.begin("open chrome");
        log.mark(Stage::Intent);
        log.mark(Stage::Dispatch);
        std::thread::sleep(Duration::from_millis(5));
        let first = log.with(|s| s.current.as_ref().and_then(|t| t.ms[1])).unwrap();
        log.mark(Stage::Dispatch);
        assert_eq!(log.with(|s| s.current.as_ref().and_then(|t| t.ms[1])), Some(first), "first mark wins");
        let r = log.finish().unwrap();
        assert_eq!(r.origin, "voice");
        assert!(r.ms[0].unwrap() >= 199.0, "measured from end of speech");
        assert!(r.ms[4].is_some() && r.ms[3].is_none());
        assert!(log.finish().is_none());
        log.begin("typed");
        assert_eq!(log.finish().unwrap().origin, "typed", "a consumed speech end is not reused");
        assert!(!log.begin_if_idle("x") || log.finish().is_some());
    }

    #[test]
    fn what_was_said_never_reaches_a_trace_or_a_log_file() {
        begin("my wifi password is hunter2");
        let r = finish().unwrap();
        assert_eq!(r.label, "");
        assert!(!describe(&r).contains("hunter2") && describe(&r).starts_with("typed: "), "{}", describe(&r));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("latency.jsonl");
        let old = |label: &str| Record { origin: "typed".into(), label: label.into(), ms: [Some(1.0), None, None, None, Some(2.0)] };
        for label in ["my wifi password is hunter2", "live open_app"] {
            append(&path, &old(label)).unwrap();
        }
        LatencyLog::new().set_sink(path.clone());
        assert_eq!(load(&path), [old(""), old("live open_app")], "older words are gone, the timings stay");
    }

    #[test]
    fn summary_is_the_median_of_the_last_fifty_and_survives_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("latency.jsonl");
        let log = LatencyLog::new();
        log.set_sink(path.clone());
        for _ in 0..3 {
            log.begin("x");
            log.mark(Stage::Intent);
            log.finish();
        }
        let loaded = load(&path);
        assert_eq!(loaded.len(), 3);
        let recs: Vec<Record> = (1..=60)
            .map(|i| Record { origin: "voice".into(), label: String::new(), ms: [Some(i as f32), None, None, None, Some(i as f32 * 2.0)] })
            .collect();
        let s = summarize(&recs);
        assert_eq!(s.commands, 50);
        assert_eq!(s.median_ms[0], Some(35.5), "median of 11..=60");
        assert_eq!(s.median_ms[1], None);
        assert!(s.to_json()["intent_p50_ms"].is_number());
        assert!(s.line().contains("intent 36 ms") || s.line().contains("intent 35 ms"));
    }
}

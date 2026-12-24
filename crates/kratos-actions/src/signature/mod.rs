//! The signature features: Rewind, This and there, Desks, Cloak and Receipts.
//!
//! One hook pair in the engine ([`before`] / [`after`]) sees every capability
//! call, whatever route it came by (typed, spoken, live voice, routine, MCP).

pub mod cloak;
pub mod desks;
pub mod nl;
pub mod pointing;
pub mod receipts;
pub mod rewind;
pub mod world;

#[cfg(test)]
pub(crate) mod testworld;

use crate::engine::{outcome, unknown_op, Args, CapabilityEngine};
use kratos_core::history::HistoryConfig;
use kratos_core::{CapabilityOutcome, FeedKind, KratosError, Result};
use kratos_memory::MemoryMode;
use rewind::{Journal, Scope};
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// A request older than this no longer collects changes.
const TASK_GAP_MS: u64 = 90_000;

#[derive(Default)]
struct TaskClock {
    id: u64,
    asked: String,
    last_ms: u64,
}

/// State shared by the signature features; one per engine.
pub struct Signature {
    rewind_on: AtomicBool,
    receipts_on: AtomicBool,
    pointer_on: AtomicBool,
    /// The pointer trail behind "this" and "there".
    pub ears: Arc<pointing::Ears>,
    journal: Mutex<Option<Journal>>,
    /// Earlier clipboard texts, oldest first and in RAM only (they may be
    /// passwords), each with a hash of the text that replaced it.
    clips: Mutex<VecDeque<(u64, String)>>,
    task: Mutex<TaskClock>,
    /// Receipts of recent tasks (loaded on first use).
    book: Mutex<Option<receipts::Book>>,
    /// Steps of the current request, for playbooks.
    pub(crate) run: Mutex<crate::selflearn::playbooks::Pending>,
}

/// "1 window", "3 windows".
pub(crate) fn plural(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

/// The next task number. The first one of a launch comes from the clock:
/// journal and receipts outlive the process, and a number that came back would
/// mix this request with one from an earlier day.
fn next_task(id: u64) -> u64 {
    if id == 0 {
        kratos_core::unix_ms().max(1)
    } else {
        id + 1
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Write through a temporary file so a crash never leaves half a journal.
pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, path)
}

impl Signature {
    pub fn new(history: HistoryConfig) -> Self {
        Self {
            rewind_on: AtomicBool::new(history.rewind),
            receipts_on: AtomicBool::new(history.receipts),
            pointer_on: AtomicBool::new(history.pointer),
            ears: Arc::new(pointing::Ears::new(history.pointer)),
            journal: Mutex::new(None),
            clips: Mutex::default(),
            task: Mutex::default(),
            book: Mutex::default(),
            run: Mutex::default(),
        }
    }

    /// The switches as they are now.
    pub fn history(&self) -> HistoryConfig {
        HistoryConfig {
            rewind: self.rewind_on.load(Ordering::Relaxed),
            receipts: self.receipts_on.load(Ordering::Relaxed),
            pointer: self.pointer_on.load(Ordering::Relaxed),
        }
    }

    /// A new request from the user: what changes next belongs together.
    pub fn begin_task(&self, asked: &str) {
        let mut task = lock(&self.task);
        task.id = next_task(task.id);
        task.asked = kratos_core::safety::redact_secrets(asked.trim());
        task.last_ms = kratos_core::unix_ms();
        TURN.with(|t| t.set(task.id));
    }

    /// This thread works for the running request too (a worker, or a tool call
    /// of the realtime voice model).
    pub fn join_task(&self) {
        TURN.with(|t| t.set(self.task_id()));
    }

    /// The running request's number.
    pub(crate) fn task_id(&self) -> u64 {
        lock(&self.task).id
    }

    /// This thread was started by, or joined, the running request.
    pub(crate) fn in_turn(&self) -> bool {
        let id = self.task_id();
        id != 0 && TURN.with(Cell::get) == id
    }

    /// Like [`Self::begin_task`], but repeated tool calls of one spoken turn
    /// stay in the same task.
    pub fn continue_task(&self, asked: &str) {
        let same = lock(&self.task).asked == kratos_core::safety::redact_secrets(asked.trim());
        if same {
            self.join_task();
        } else {
            self.begin_task(asked);
        }
    }

    /// The running task's number and words, starting a fresh one after a gap.
    pub(crate) fn task_now(&self) -> (u64, String) {
        let now = kratos_core::unix_ms();
        let mut task = lock(&self.task);
        if task.id == 0 || now.saturating_sub(task.last_ms) > TASK_GAP_MS {
            task.id = next_task(task.id);
            task.asked.clear();
        }
        task.last_ms = now;
        (task.id, task.asked.clone())
    }

    pub(crate) fn keep_clipboard(&self, replaced_by: u64, previous: String) {
        let mut clips = lock(&self.clips);
        clips.retain(|(key, _)| *key != replaced_by);
        if clips.len() >= 8 {
            clips.pop_front();
        }
        clips.push_back((replaced_by, previous));
    }

    pub(crate) fn take_clipboard(&self, replaced_by: u64) -> Option<String> {
        let mut clips = lock(&self.clips);
        let at = clips.iter().position(|(key, _)| *key == replaced_by)?;
        clips.remove(at).map(|(_, text)| text)
    }

    /// An earlier text is kept that could replace the one with this hash.
    pub(crate) fn has_clipboard(&self, replaced_by: u64) -> bool {
        lock(&self.clips).iter().any(|(key, text)| *key == replaced_by && !text.is_empty())
    }
}

thread_local! {
    /// The request this thread works for (0: none).
    static TURN: Cell<u64> = const { Cell::new(0) };
}

/// A Stop (said, typed or Esc Esc) since `since`, or a latched one: checked
/// before every step and wait of a long operation.
pub(crate) fn stopped(e: &CapabilityEngine, since: u64) -> bool {
    e.guard.stop_generation() != since || e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped
}

/// What the engine read before running a call.
pub(crate) struct Mark {
    cap: String,
    pre: Option<rewind::Pre>,
    /// The app in front, when a playbook step would need it.
    front: String,
}

/// Call before a capability runs.
pub(crate) fn before(e: &CapabilityEngine, cap: &str, args: &Value) -> Mark {
    let rewind = e.signature.rewind_on.load(Ordering::Relaxed);
    let front = crate::selflearn::playbooks::front_before(e, cap, args);
    Mark { cap: cap.to_string(), pre: rewind.then(|| rewind::capture(e, cap, args)).flatten(), front }
}

/// Call after it ran: journal what really changed.
pub(crate) fn after(e: &CapabilityEngine, mark: Mark, args: &Value, out: &CapabilityOutcome) {
    if out.needs_confirmation {
        crate::selflearn::playbooks::note(e, &mark.cap, args, out, &[], mark.front);
        return;
    }
    // the call may have just switched rewind off
    let pre = mark.pre.filter(|_| out.ok && e.signature.rewind_on.load(Ordering::Relaxed));
    let lines = pre.map(|pre| rewind::commit(e, &mark.cap, pre, args, out)).unwrap_or_default();
    crate::selflearn::playbooks::note(e, &mark.cap, args, out, &lines, mark.front);
    if e.signature.receipts_on.load(Ordering::Relaxed) {
        receipts::note(e, &mark.cap, args, out, &lines);
    }
    if !lines.is_empty() {
        let (task, _) = e.signature.task_now();
        let now = kratos_core::unix_ms();
        with_journal(e, |journal| {
            for (what, change) in lines {
                journal.push(now, task, kratos_core::safety::redact_secrets(&what), change);
            }
        });
    }
}

/// The history file, in long-term memory mode only: short-term and off keep
/// everything in RAM.
pub(crate) fn history_file(e: &CapabilityEngine, name: &str) -> Option<PathBuf> {
    (e.mind.mode() == MemoryMode::LongTerm).then(|| e.data_dir().join(name))
}

/// Read or change the journal (loaded on first use, saved after).
pub(crate) fn with_journal<R>(e: &CapabilityEngine, f: impl FnOnce(&mut Journal) -> R) -> R {
    let mut slot = lock(&e.signature.journal);
    let file = history_file(e, "rewind.json");
    let journal = slot.get_or_insert_with(|| file.as_deref().map(Journal::load).unwrap_or_default());
    let out = f(journal);
    journal.trim(kratos_core::unix_ms());
    if let Some(file) = file {
        if let Err(err) = journal.save(&file) {
            tracing::warn!("could not save the rewind journal: {err}");
        }
    }
    out
}

fn say_undo(e: &CapabilityEngine, scope: Scope) -> Result<CapabilityOutcome> {
    if !e.signature.rewind_on.load(Ordering::Relaxed) {
        return outcome("Rewind is switched off, so I have nothing to take back.", json!({ "undone": 0 }));
    }
    let now = kratos_core::unix_ms();
    let report = with_journal(e, |journal| rewind::undo(e, journal, scope, now));
    let mut said = report.say();
    if report.results.is_empty() {
        said = match scope {
            Scope::Minutes(m) => format!("I changed nothing in the last {m} minutes."),
            Scope::Organize => "There is no organise to undo.".into(),
            _ => said,
        };
    }
    e.ctx.bus.feed(FeedKind::Result, "Rewind", said.clone(), Some(report.done() > 0 || report.results.is_empty()), None);
    outcome(said, json!({ "undone": report.done() }))
}

/// `file_controller undo`: the latest organise, from the journal or, for one
/// made before this journal existed, from the organise file itself.
pub(crate) fn undo_organize(e: &CapabilityEngine, legacy: &Path) -> Result<CapabilityOutcome> {
    let moves = crate::files::organize_moves(legacy);
    // the journal stands for this organise only if it recorded the same moves
    let journalled = e.signature.rewind_on.load(Ordering::Relaxed) && with_journal(e, |j| j.covers(&moves, kratos_core::unix_ms()));
    if journalled {
        let out = say_undo(e, Scope::Organize)?;
        // the organise file goes only once everything is back
        if moves.iter().all(|(from, to)| from.exists() && !to.exists()) {
            let _ = std::fs::remove_file(legacy);
        }
        return Ok(out);
    }
    let v = crate::files::undo_organize(legacy)?;
    let restored = v["restored"].as_u64().unwrap_or(0);
    let name = |p: &str| Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().to_string());
    let stuck: Vec<String> = v["skipped"].as_array().into_iter().flatten().filter_map(Value::as_str).map(name).collect();
    let mut said = match (restored, stuck.is_empty()) {
        (0, true) => "There was nothing to undo.".to_string(),
        _ => format!("Restored {restored} file(s) to their original places."),
    };
    if !stuck.is_empty() {
        let shown = stuck.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let more = if stuck.len() > 3 { format!(" and {} more", stuck.len() - 3) } else { String::new() };
        said.push_str(&format!(" {} could not go back: {shown}{more}.", stuck.len()));
    }
    outcome(said, v)
}

/// Is this call one of the signature operations (hosted on existing ids)?
pub(crate) fn is_op(cap: &str, a: &Args) -> bool {
    let op = a.op("");
    match cap {
        "macro_protocol" => matches!(
            op.as_str(),
            "rewind" | "changes" | "history_clear" | "receipt" | "playbooks" | "playbook_run" | "playbook_reject" | "playbook_delete"
        ),
        "workspace_matrix" => {
            matches!(op.as_str(), "desk_save" | "desk_open" | "desks" | "desk_delete" | "desk_back" | "cloak" | "uncloak")
        }
        "desktop_control" => {
            op == "this"
                || (matches!(op.as_str(), "focus" | "minimize" | "maximize" | "restore" | "close")
                    && a.str("title").is_some_and(|t| matches!(t.trim().to_lowercase().as_str(), "this" | "that")))
        }
        _ => false,
    }
}

pub(crate) fn run(e: &CapabilityEngine, cap: &str, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    if cap == "desktop_control" {
        return pointing::run(e, a, confirmed);
    }
    if cap == "workspace_matrix" {
        return match a.op("").as_str() {
            "cloak" => cloak::cloak(e),
            "uncloak" => cloak::uncloak(e),
            _ => desks::run(e, a),
        };
    }
    match a.op("").as_str() {
        "playbooks" | "playbook_run" | "playbook_reject" | "playbook_delete" => crate::selflearn::playbooks::run(e, a),
        "receipt" => receipts::run(e),
        "rewind" => {
            let n = a.u64("n").unwrap_or(1).max(1);
            let scope = match a.str("scope").as_deref() {
                Some("minutes") => Scope::Minutes(n),
                Some("steps") => Scope::Steps(n as usize),
                Some("all") => Scope::All,
                Some("organize") => Scope::Organize,
                Some("last") | None => Scope::Last,
                Some(other) => {
                    return Err(KratosError::Denied(format!("unknown rewind scope `{other}` (last, minutes, steps, all, organize)")))
                }
            };
            let local = kratos_core::autopilot::current().is_local_user();
            let closes =
                e.signature.rewind_on.load(Ordering::Relaxed) && with_journal(e, |j| j.closes_windows(scope, kratos_core::unix_ms()));
            if !local || closes || scope == Scope::All {
                let summary = if closes { "Undo changes and close the windows I opened" } else { "Undo my earlier changes" };
                if let Some(p) = e.confirm_always(confirmed, cap, a.0, summary.into(), "It changes several things at once.".into()) {
                    return Ok(p);
                }
            }
            // taking a run back is a rejection of how it was done
            crate::selflearn::playbooks::reject(e);
            say_undo(e, scope)
        }
        "changes" => {
            let (list, live) = with_journal(e, |j| {
                let live: Vec<String> = j.entries.iter().rev().filter(|x| !x.settled).map(|x| x.what.clone()).collect();
                (rewind::changes(j, 20), live)
            });
            let said = if !e.signature.rewind_on.load(Ordering::Relaxed) {
                "Rewind is switched off, so I keep no list of what I change.".to_string()
            } else if list.is_empty() {
                "I haven't changed anything.".to_string()
            } else if live.is_empty() {
                "Nothing I changed is left to take back.".to_string()
            } else {
                let more = live.len().saturating_sub(5);
                let tail = if more > 0 { format!("; and {more} before that") } else { String::new() };
                let latest = live.iter().take(5).map(String::as_str).collect::<Vec<_>>().join("; ");
                format!("Latest first: {latest}{tail}. Say \"undo that\" to take back the latest.")
            };
            outcome(said, json!({ "changes": list }))
        }
        "history_clear" => {
            // a held card runs without an origin: the hold itself was local
            if !confirmed && !kratos_core::autopilot::current().is_local_user() {
                return Err(KratosError::Denied("only you, at this PC, can clear history".into()));
            }
            let summary = "Clear what KRATOS remembers doing".to_string();
            if let Some(p) = e.confirm_always(confirmed, cap, a.0, summary, "Nothing in it can be undone or recalled afterwards.".into()) {
                return Ok(p);
            }
            with_journal(e, |j| j.entries.clear());
            lock(&e.signature.clips).clear();
            e.signature.ears.clear();
            receipts::with_book(e, |book| book.receipts.clear());
            // whatever the memory mode is now, an earlier one may have left files
            for name in ["rewind.json", "rewind.tmp", receipts::FILE, "receipts.tmp"] {
                match std::fs::remove_file(e.data_dir().join(name)) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                        return Err(KratosError::Denied(format!("I forgot it for now, but could not delete {name}: {err}")));
                    }
                    _ => {}
                }
            }
            outcome("History cleared. What I did before can no longer be undone or recalled.", json!({ "cleared": true }))
        }
        _ => Err(unknown_op(cap, &a.op(""), "rewind {scope?, n?} | changes | receipt | history_clear")),
    }
}

impl CapabilityEngine {
    /// Turn one history switch on or off and save it.
    pub(crate) fn history_switch(&self, key: &str, on: bool) -> Result<String> {
        let (field, slot, name) = match key {
            "rewind_history" => ("rewind", &self.signature.rewind_on, "Rewind history"),
            "receipts" => ("receipts", &self.signature.receipts_on, "Receipts"),
            "pointer_trail" => ("pointer", &self.signature.pointer_on, "The pointer trail"),
            other => return Err(KratosError::Denied(format!("there is no history switch `{other}`"))),
        };
        self.edit_config(&|existing| kratos_core::history::set_history_in_toml(existing, field, on))?;
        slot.store(on, Ordering::Relaxed);
        if field == "pointer" {
            self.signature.ears.set_on(on);
        }
        Ok(format!("{name} {}.", if on { "on" } else { "off" }))
    }
}

#[cfg(test)]
mod tests;

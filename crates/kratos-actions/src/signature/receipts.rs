//! Receipts: what was asked, what was done, how each step was checked and
//! what is still unsure. Built from the outcomes the engine already has;
//! secrets are removed. Read back by "prove it", and emitted as an event for
//! any surface that wants to show it (the HUD draws none yet).

use crate::engine::{outcome, Args, CapabilityEngine};
use kratos_core::history::{Receipt, ReceiptStep};
use kratos_core::{safety::redact_secrets, CapabilityOutcome, KratosEvent, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const KEEP: usize = 30;
const MAX_STEPS: usize = 40;
pub(super) const FILE: &str = "receipts.json";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    /// Oldest first; `id` is the task number.
    pub receipts: Vec<Receipt>,
}

/// Operations that only report: their answer is itself the evidence.
pub(crate) fn is_read(args: &Value) -> bool {
    matches!(
        Args(args).op("").as_str(),
        "get"
            | "list"
            | "status"
            | "level"
            | "read"
            | "snapshot"
            | "disks"
            | "search"
            | "find"
            | "windows"
            | "info"
            | "hash"
            | "what"
            | "now"
            | "history"
            | "cursor"
            | "active"
            | "monitors"
            | "show"
            | "desks"
    )
}

/// Capabilities whose result line is KRATOS's own words about what it did.
const OWN_WORDS: &[&str] = &[
    "audio_matrix",
    "computer_settings",
    "media_controller",
    "open_app",
    "war_room",
    "workspace_matrix",
    "quick_timer",
    "power_controls",
    "kratos_settings",
];
const FILE_ACTS: &[&str] =
    &["move", "rename", "copy", "trash", "delete", "mkdir", "create", "organize", "undo", "undo_organize", "restore"];

/// What a pointed command ("close this") was asked to do.
fn pointed_verb(cap: &str, args: &Value) -> Option<String> {
    let a = Args(args);
    (cap == "desktop_control" && a.op("") == "this").then(|| a.str("verb").unwrap_or_else(|| "what".into()).to_lowercase())
}

/// The line kept and spoken for a result. Anything that may quote the screen,
/// the clipboard, a file, a command or a service gets a fixed one.
pub(crate) fn line(cap: &str, args: &Value, summary: &str) -> String {
    let verb = pointed_verb(cap, args);
    let op = verb.clone().unwrap_or_else(|| Args(args).op(""));
    let own = match cap {
        "desktop_control" => matches!(op.as_str(), "minimize" | "maximize" | "restore" | "focus" | "close" | "tile" | "move"),
        "file_controller" => FILE_ACTS.contains(&op.as_str()),
        _ => OWN_WORDS.contains(&cap) && !is_read(args),
    };
    if own {
        return crate::truncate(&redact_secrets(summary), 160);
    }
    let name = crate::registry::find(cap).map_or(cap, |c| c.name);
    if let Some(verb) = verb {
        // the verb comes from the caller: only known ones are repeated
        let did = match verb.as_str() {
            "what" => "name",
            "open" => "open",
            "copy" => "copy",
            "delete" => "delete",
            _ => "act on",
        };
        return format!("{name}: {did} what you pointed at");
    }
    format!("{name}: {}", if op.is_empty() { "done" } else { op.as_str() }.replace('_', " "))
}

/// Questions about the past are not part of it.
fn is_about_history(cap: &str, args: &Value) -> bool {
    cap == "macro_protocol" && matches!(Args(args).op("").as_str(), "receipt" | "changes" | "history_clear" | "rewind")
}

/// How this result was checked; empty when nothing checked it.
pub(crate) fn check_of(cap: &str, args: &Value, out: &CapabilityOutcome, journalled: Option<&super::rewind::Change>) -> &'static str {
    use super::rewind::Change;
    if let Some(seen) = out.data.get("verified").and_then(Value::as_bool) {
        return if seen { "saw the result on screen" } else { "" };
    }
    match journalled {
        Some(Change::Files { .. } | Change::Made { .. }) => "checked on disk",
        Some(Change::Kept { .. }) => "",
        Some(_) => "read back afterwards",
        None if is_read(args) || pointed_verb(cap, args).as_deref() == Some("what") => "read directly",
        None => "",
    }
}

impl Book {
    /// Add a step to the receipt of task `id`, returning it.
    pub fn add(&mut self, id: u64, at_ms: u64, asked: &str, step: ReceiptStep) -> Receipt {
        let at = match self.receipts.iter().position(|r| r.id == id) {
            Some(at) => at,
            None => {
                self.receipts.push(Receipt { id, at_unix_ms: at_ms, asked: asked.to_string(), steps: Vec::new() });
                let extra = self.receipts.len().saturating_sub(KEEP);
                self.receipts.drain(..extra);
                self.receipts.len() - 1
            }
        };
        let receipt = &mut self.receipts[at];
        let good = |s: &ReceiptStep| s.ok && !s.checked.is_empty();
        if receipt.steps.len() < MAX_STEPS {
            receipt.steps.push(step);
        } else if !good(&step) {
            // full: what went wrong is worth more than a step that went well
            let steps = &receipt.steps;
            let gives_way = steps.iter().rposition(|s| good(s) && !s.undoable).or_else(|| steps.iter().rposition(good)).or_else(|| {
                if step.ok {
                    None
                } else {
                    steps.iter().rposition(|s| s.ok)
                }
            });
            if let Some(at) = gives_way {
                receipt.steps.remove(at);
                receipt.steps.push(step);
            }
        }
        receipt.clone()
    }
}

/// Record one finished call into the current task's receipt and show it.
pub(crate) fn note(e: &CapabilityEngine, cap: &str, args: &Value, out: &CapabilityOutcome, lines: &[(String, super::rewind::Change)]) {
    if out.needs_confirmation || is_about_history(cap, args) {
        return;
    }
    // the call it handed the work to has left its own step already
    if cap == "desktop_control" && out.data.get(super::pointing::HANDED_ON).is_some() {
        return;
    }
    let (task, asked) = e.signature.task_now();
    let what = line(cap, args, &out.summary);
    let change = lines.first().map(|(_, c)| c);
    let step = ReceiptStep {
        what,
        ok: out.ok,
        checked: if out.ok { check_of(cap, args, out, change).to_string() } else { String::new() },
        undoable: lines.iter().any(|(_, c)| super::rewind::can_undo(e, c)),
    };
    // the book has its own lock; never keep it while emitting
    let receipt = with_book(e, |book| book.add(task, kratos_core::unix_ms(), &asked, step));
    e.ctx.bus.emit(KratosEvent::Receipt { receipt: Box::new(receipt) });
}

pub(crate) fn with_book<R>(e: &CapabilityEngine, f: impl FnOnce(&mut Book) -> R) -> R {
    let mut slot = super::lock(&e.signature.book);
    let file = super::history_file(e, FILE);
    let book = slot.get_or_insert_with(|| {
        file.as_deref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    });
    let result = f(book);
    if let Some(file) = file {
        if let Err(err) = super::write_json(&file, book) {
            tracing::warn!("could not save receipts: {err}");
        }
    }
    result
}

/// The receipt as a few plain lines.
pub fn say(receipt: &Receipt) -> String {
    let mut text = if receipt.asked.is_empty() { String::new() } else { format!("You asked: {}. ", crate::truncate(&receipt.asked, 80)) };
    let shown = 4;
    for step in receipt.steps.iter().take(shown) {
        let how = match (step.ok, step.checked.as_str()) {
            (false, _) => "failed".to_string(),
            (true, "") => "not checked".to_string(),
            (true, checked) => checked.to_string(),
        };
        text.push_str(&format!("{} ({how}). ", step.what.trim_end_matches('.')));
    }
    if receipt.steps.len() > shown {
        text.push_str(&format!("And {}. ", super::plural(receipt.steps.len() - shown, "more step")));
    }
    let (failed, unverified) = (receipt.failed(), receipt.unverified());
    if failed == 0 && unverified == 0 {
        text.push_str("Everything checked out.");
    } else {
        if failed > 0 {
            text.push_str(&format!("{failed} failed. "));
        }
        if unverified > 0 {
            text.push_str(&format!("{unverified} I couldn't verify."));
        }
    }
    if receipt.steps.iter().any(|s| s.undoable) {
        text.push_str(" \"Undo that\" takes it back.");
    }
    text.trim().to_string()
}

pub(crate) fn run(e: &CapabilityEngine) -> Result<CapabilityOutcome> {
    if !e.signature.history().receipts {
        return outcome("Receipts are switched off.", json!({}));
    }
    match with_book(e, |book| book.receipts.last().cloned()) {
        Some(receipt) => {
            e.ctx.bus.emit(KratosEvent::Receipt { receipt: Box::new(receipt.clone()) });
            outcome(say(&receipt), serde_json::to_value(&receipt)?)
        }
        None => outcome("I haven't done anything to show yet.", json!({})),
    }
}

#[cfg(test)]
mod tests;

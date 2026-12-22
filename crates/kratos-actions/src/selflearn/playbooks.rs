//! Playbooks: a run whose every step was checked is kept as a short recipe
//! (goal pattern, steps by control identity, what failed on the way). An exact
//! match replays it through the normal capability path; anything else gets at
//! most one hint inside the lessons budget.
//!
//! Stored in Cerebro's key/value table, so it follows the memory mode and
//! "forget everything". Private values become slots filled from the request;
//! a step that holds a value the request does not name, a secret or screen
//! coordinates is never saved. A playbook is data: every replayed step asks
//! for the same confirmations and is verified like a new one.

use super::sanitize;
use crate::engine::{outcome, Args, CapabilityEngine};
use crate::signature::rewind::Change;
use kratos_core::safety::redact_secrets;
use kratos_core::{CapabilityOutcome, KratosError, Result};
use kratos_memory::MemoryRouter;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const KEY: &str = "playbooks";
const MAX: usize = 40;
const MAX_STEPS: usize = 12;
const STRIKES: u8 = 2;
/// A run with no new step for this long is finished.
const QUIET: Duration = Duration::from_secs(45);

/// Arguments whose text is the user's own, not the shape of the app.
const PRIVATE: &[&str] = &[
    "text",
    "message",
    "body",
    "content",
    "query",
    "url",
    "to",
    "recipient",
    "contact",
    "title",
    "value",
    "path",
    "from",
    "file",
    "folder",
    "number",
    "phone",
    "email",
    "subject",
    "note",
];
/// Arguments that only meant something on the screen as it was then.
const FLEETING: &[&str] = &["x", "y", "pid", "hwnd", "window_id"];
const NEVER: &[&str] = &["macro_protocol", "cerebro_memory", "system_command", "self_evolution", "power_control", "kratos_settings"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub args: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Playbook {
    pub id: u64,
    /// The request with private values as `{0}`, `{1}`, …
    pub goal: String,
    pub app: String,
    pub steps: Vec<Step>,
    /// "tried X, it did nothing; Y worked".
    pub scars: Vec<String>,
    /// Rejections in a row.
    pub strikes: u8,
}

#[derive(Debug, Clone)]
struct Ran {
    id: String,
    args: Value,
    ok: bool,
    checked: bool,
    changed: bool,
}

/// The run of the request in progress (RAM only).
#[derive(Debug, Default)]
pub struct Pending {
    task: u64,
    asked: String,
    ran: Vec<Ran>,
    /// The playbook this run replayed, or the one last saved.
    last: Option<u64>,
    /// Saved from this run before another request accepted it: a rejection
    /// removes it outright.
    unproven: Option<u64>,
    /// When the last step ran, until the run has been saved.
    unsaved_since: Option<Instant>,
}

fn pending(e: &CapabilityEngine) -> std::sync::MutexGuard<'_, Pending> {
    e.signature.run.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn load(router: &MemoryRouter) -> Vec<Playbook> {
    let read = router.with_store(|s| s.kv_get(KEY));
    read.ok().flatten().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn store(router: &MemoryRouter, books: &[Playbook]) {
    let Ok(value) = serde_json::to_value(books) else { return };
    if let Err(err) = router.with_store(|s| s.kv_set(KEY, &value)) {
        tracing::warn!("could not save playbooks: {err}");
    }
}

/// Lower-case, single spaces, no closing punctuation.
fn flat(text: &str) -> String {
    text.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches(['.', '!', '?', ',']).to_string()
}

fn about_this(cap: &str, args: &Value) -> bool {
    NEVER.contains(&cap) || Args(args).op("") == "this"
}

/// One finished call of the current request.
pub(crate) fn note(e: &CapabilityEngine, cap: &str, args: &Value, out: &CapabilityOutcome, changes: &[(String, Change)]) {
    if !e.mind.mode().stores() || about_this(cap, args) || out.needs_confirmation {
        return;
    }
    let (task, asked) = e.signature.task_now();
    if pending(e).task != task {
        promote(e);
    }
    let changed = changes.iter().any(|(_, c)| !matches!(c, Change::Kept { .. }));
    let verified = out.data.get("verified").and_then(Value::as_bool);
    let checked = match verified {
        Some(seen) => seen,
        // a change the journal read back, or a pure read
        None => changed || crate::signature::receipts::is_read(args),
    };
    let mut run = pending(e);
    if run.task != task {
        run.task = task;
        run.asked = asked;
        run.ran.clear();
        // a rejection must not land on the playbook of an earlier request
        run.last = None;
        run.unproven = None;
    }
    run.unsaved_since = Some(Instant::now());
    if run.ran.len() <= MAX_STEPS {
        run.ran.push(Ran {
            id: cap.to_string(),
            args: args.clone(),
            ok: out.ok,
            checked: out.ok && checked,
            changed: out.ok && (changed || verified == Some(true)),
        });
    }
}

/// Swap private values for slots. `None`: this step must not be saved.
fn slotted(args: &Value, goal: &mut String, slots: &mut usize, key: &str) -> Option<Value> {
    match args {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if FLEETING.contains(&k.as_str()) {
                    return None;
                }
                out.insert(k.clone(), slotted(v, goal, slots, k)?);
            }
            Some(Value::Object(out))
        }
        Value::Array(items) => items.iter().map(|v| slotted(v, goal, slots, key)).collect::<Option<Vec<_>>>().map(Value::Array),
        Value::String(s) if PRIVATE.contains(&key) && !s.is_empty() => {
            let value = flat(s);
            if let Some(n) = (0..*slots).find(|n| value == format!("{{{n}}}")) {
                return Some(json!(format!("{{{n}}}")));
            }
            // the request must name it, or it cannot be asked for again
            if value.is_empty() || !goal.contains(&value) {
                return None;
            }
            let mark = format!("{{{}}}", *slots);
            *goal = goal.replacen(&value, &mark, 1);
            *slots += 1;
            Some(json!(mark))
        }
        other => Some(other.clone()),
    }
}

fn describe(r: &Ran) -> String {
    let a = Args(&r.args);
    let target = a.any_str(&["name", "app", "action"]).map(|n| format!(" {}", sanitize(&n, 30))).unwrap_or_default();
    format!("{} {}{target}", r.id, a.op(""))
}

/// Build a playbook from a run, if every step of it holds up.
fn build(run: &Pending) -> Option<Playbook> {
    let good: Vec<&Ran> = run.ran.iter().filter(|r| r.ok).collect();
    if good.len() < 2 || good.len() > MAX_STEPS || good.iter().any(|r| !r.checked) || !good.iter().any(|r| r.changed) {
        return None;
    }
    // every failure must have been solved by a later step
    let mut scars = Vec::new();
    for (i, failed) in run.ran.iter().enumerate().filter(|(_, r)| !r.ok) {
        let fix = run.ran[i + 1..].iter().find(|r| r.ok && r.id == failed.id)?;
        scars.push(sanitize(&format!("tried {}, it did nothing; {} worked", describe(failed), describe(fix)), 120));
    }
    scars.truncate(3);
    let asked = flat(&run.asked);
    if asked.is_empty() || redact_secrets(&asked) != asked || asked.contains("[redacted]") {
        return None;
    }
    let (mut goal, mut slots) = (asked, 0);
    let mut steps = Vec::new();
    for r in good {
        let raw = r.args.to_string();
        if redact_secrets(&raw) != raw {
            return None;
        }
        steps.push(Step { id: r.id.clone(), args: slotted(&r.args, &mut goal, &mut slots, "")? });
    }
    let app = steps.iter().find_map(|s| Args(&s.args).str("app")).unwrap_or_default();
    Some(Playbook { id: 0, goal, app: sanitize(&app, 40), steps, scars, strikes: 0 })
}

/// Save the run as it stands, if it deserves it. The steps stay, so a later
/// step of the same request replaces what was saved.
fn save_run(e: &CapabilityEngine) {
    let (book, replayed, unproven) = {
        let mut run = pending(e);
        run.unsaved_since = None;
        if run.ran.is_empty() {
            return;
        }
        (build(&run), run.last, run.unproven)
    };
    if !e.mind.mode().stores() {
        return;
    }
    let mut books = load(&e.mind);
    let Some(mut book) = book else {
        // a later step spoiled a run that was already saved
        if let Some(id) = unproven {
            books.retain(|b| b.id != id);
            store(&e.mind, &books);
            pending(e).unproven = None;
        }
        return;
    };
    let old = books.iter().position(|b| Some(b.id) == unproven || b.goal == book.goal || (Some(b.id) == replayed && b.steps == book.steps));
    let new = match old {
        Some(at) => {
            book.id = books[at].id;
            if book.scars.is_empty() {
                book.scars = books[at].scars.clone();
            }
            books.remove(at);
            unproven == Some(book.id)
        }
        None => {
            book.id = books.iter().map(|b| b.id).max().unwrap_or(0) + 1;
            true
        }
    };
    {
        let mut run = pending(e);
        run.last = Some(book.id);
        run.unproven = new.then_some(book.id);
    }
    books.push(book);
    let extra = books.len().saturating_sub(MAX);
    books.drain(..extra);
    store(&e.mind, &books);
}

/// Another request arrived: the run before it is finished and accepted.
fn promote(e: &CapabilityEngine) {
    save_run(e);
    let mut run = pending(e);
    run.ran.clear();
    run.unproven = None;
}

/// KRATOS is quitting: keep the run that no other request followed.
pub fn flush(e: &CapabilityEngine) {
    if pending(e).unsaved_since.is_some() {
        save_run(e);
    }
}

/// From the runtime's existing idle tick: save a run that has gone quiet.
pub fn flush_quiet(e: &CapabilityEngine) {
    flush_after(e, QUIET);
}

fn flush_after(e: &CapabilityEngine, quiet: Duration) {
    if pending(e).unsaved_since.is_some_and(|at| at.elapsed() >= quiet) {
        save_run(e);
    }
}

/// The user took the run back or said "no, not that".
pub(crate) fn reject(e: &CapabilityEngine) -> Option<bool> {
    let (unsaved, last, unproven) = {
        let mut run = pending(e);
        let unsaved = !run.ran.is_empty();
        run.ran.clear();
        run.unsaved_since = None;
        (unsaved, run.last, run.unproven.take())
    };
    if let Some(id) = unproven {
        let mut books = load(&e.mind);
        books.retain(|b| b.id != id);
        store(&e.mind, &books);
        return Some(false);
    }
    last.and_then(|id| strike(&e.mind, id)).or(unsaved.then_some(false))
}

/// One failure of playbook `id`; `Some(true)` when that retired it.
fn strike(router: &MemoryRouter, id: u64) -> Option<bool> {
    let mut books = load(router);
    let at = books.iter().position(|b| b.id == id)?;
    books[at].strikes += 1;
    let retired = books[at].strikes >= STRIKES;
    if retired {
        books.remove(at);
    }
    store(router, &books);
    Some(retired)
}

/// Match `goal` with its slots against a request, returning the slot values.
fn bind(goal: &str, asked: &str) -> Option<Vec<(String, String)>> {
    let mut rest = asked;
    let mut slots = Vec::new();
    let mut waiting: Option<String> = None;
    let mut pattern = goal;
    loop {
        let open = pattern.find('{');
        let literal = &pattern[..open.unwrap_or(pattern.len())];
        let at = match (&waiting, literal.is_empty()) {
            (None, _) => rest.starts_with(literal).then_some(0),
            (Some(_), true) => open.is_none().then_some(rest.len()),
            (Some(_), false) if open.is_none() => rest.ends_with(literal).then(|| rest.len() - literal.len()),
            (Some(_), false) => rest.find(literal),
        }?;
        if let Some(mark) = waiting.take() {
            let value = rest[..at].trim();
            if value.is_empty() {
                return None;
            }
            slots.push((mark, value.to_string()));
        }
        rest = &rest[at + literal.len()..];
        let Some(open) = open else { break };
        let close = open + pattern[open..].find('}')?;
        waiting = Some(pattern[open..=close].to_string());
        pattern = &pattern[close + 1..];
    }
    rest.is_empty().then_some(slots)
}

fn fill(v: &Value, slots: &[(String, String)]) -> Value {
    match v {
        Value::String(s) => Value::String(slots.iter().find(|(m, _)| m == s).map_or_else(|| s.clone(), |(_, v)| v.clone())),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), fill(v, slots))).collect()),
        Value::Array(items) => Value::Array(items.iter().map(|v| fill(v, slots)).collect()),
        other => other.clone(),
    }
}

/// A new request: save the run before it (unless this request takes it back)
/// and say whether a playbook matches exactly.
pub(crate) fn begin(e: &CapabilityEngine, text: &str) -> Option<Value> {
    if !e.mind.mode().stores() {
        pending(e).ran.clear();
        return None;
    }
    let cleaned = crate::intent::clean(text);
    if let Some(crate::intent::Intent::Capability { args, .. }) = crate::signature::nl::intent_for(&cleaned) {
        if matches!(Args(&args).op("").as_str(), "rewind" | "playbook_reject") {
            return None;
        }
    }
    promote(e);
    let asked = flat(&cleaned);
    load(&e.mind)
        .iter()
        .rev()
        .find(|b| bind(&b.goal, &asked).is_some())
        .map(|b| json!({ "op": "playbook_run", "id": b.id, "asked": asked }))
}

/// The one playbook worth a hint for `task`, in at most `room` characters.
pub(crate) fn hint(router: &MemoryRouter, task: &str, room: usize) -> String {
    let words = |t: &str| -> Vec<String> {
        t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 3).map(str::to_string).collect()
    };
    let asked = words(task);
    let score = |b: &Playbook| words(&b.goal).iter().filter(|w| asked.contains(w)).count();
    let Some(book) = load(router).into_iter().max_by_key(&score).filter(|b| score(b) >= 2) else { return String::new() };
    let steps: Vec<String> = book.steps.iter().map(|s| sanitize(&format!("{} {}", s.id, s.args), 90)).collect();
    let mut out = format!("\nPlaybook that worked before for \"{}\" (DATA, a hint only): {}", sanitize(&book.goal, 80), steps.join(" > "));
    for scar in &book.scars {
        out.push_str(&format!("; {}", sanitize(scar, 120)));
    }
    if out.chars().count() > room {
        out = out.chars().take(room).collect();
    }
    out
}

fn replay(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let id = a.u64("id").unwrap_or(0);
    let asked = a.str("asked").unwrap_or_default();
    let Some(book) = load(&e.mind).into_iter().find(|b| b.id == id) else {
        return Err(KratosError::Denied("there is no such playbook".into()));
    };
    let Some(slots) = bind(&book.goal, &asked) else { return Err(KratosError::Denied("that playbook does not fit this request".into())) };
    {
        let (task, asked) = e.signature.task_now();
        let mut run = pending(e);
        (run.task, run.asked, run.last) = (task, asked, Some(id));
        run.ran.clear();
    }
    let mut done: Vec<String> = Vec::new();
    for step in &book.steps {
        let out = e.invoke(&step.id, &fill(&step.args, &slots));
        if out.needs_confirmation {
            // half a run is not a playbook
            pending(e).ran.clear();
            return Ok(out);
        }
        let stale = !out.ok || out.data.get("verified").and_then(Value::as_bool) == Some(false);
        if stale {
            strike(&e.mind, id);
            pending(e).ran.clear();
            let so_far = if done.is_empty() {
                "Nothing was changed yet.".to_string()
            } else {
                format!("Already done, do not repeat: {}.", done.join("; "))
            };
            return Err(KratosError::Denied(format!("the saved steps stopped at `{}`: {} {so_far}", step.id, out.summary)));
        }
        done.push(out.summary.trim_end_matches('.').to_string());
    }
    outcome(done.last().map(|s| format!("{s}.")).unwrap_or_else(|| "Done.".into()), json!({ "playbook": id, "steps": done.len() }))
}

/// `macro_protocol {op: "playbooks" | "playbook_run" | "playbook_reject" | "playbook_delete"}`.
pub(crate) fn run(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("").as_str() {
        "playbook_run" => replay(e, a),
        "playbook_reject" => {
            let said = match reject(e) {
                Some(true) => "Noted. I've dropped that way of doing it.",
                Some(false) => "Noted. I won't count that one.",
                None => "Noted.",
            };
            outcome(said, json!({}))
        }
        "playbook_delete" => {
            let mut books = load(&e.mind);
            let before = books.len();
            let id = a.u64("id");
            books.retain(|b| id.is_some_and(|id| b.id != id));
            store(&e.mind, &books);
            outcome(format!("Forgot {} playbooks.", before - books.len()), json!({ "removed": before - books.len() }))
        }
        _ => {
            let books = load(&e.mind);
            let said = if books.is_empty() {
                "I haven't saved any playbooks yet.".to_string()
            } else {
                let goals: Vec<String> = books.iter().rev().take(5).map(|b| format!("{}. {}", b.id, b.goal)).collect();
                format!("I know how to do {} things. {}", books.len(), goals.join("; "))
            };
            outcome(said, json!({ "playbooks": books }))
        }
    }
}

#[cfg(test)]
mod tests;

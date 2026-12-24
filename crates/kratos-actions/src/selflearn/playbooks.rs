//! Playbooks: a run whose every step was checked is kept as a short recipe
//! (goal pattern, steps by control identity, what failed on the way). An exact
//! match replays it through the normal capability path; anything else gets at
//! most one hint inside the lessons budget.
//!
//! Stored in Cerebro's key/value table, so it follows the memory mode and
//! "forget everything". Only the user's own turn at this PC is recorded. Text
//! in a step is either the shape of the command, the name of a control that
//! was checked, or a slot filled from the request; a step with any other text,
//! a secret or something that only meant something on the screen of that moment
//! is never saved, and neither is a run that was stopped, held or cut short.
//! A playbook is data: every replayed step asks for the same confirmations and
//! is verified like a new one.

use super::sanitize;
use crate::engine::{outcome, Args, CapabilityEngine};
use crate::signature::rewind::Change;
use crate::signature::{stopped, world};
use kratos_core::safety::redact_secrets;
use kratos_core::{autopilot, CapabilityOutcome, KratosError, Result};
use kratos_memory::MemoryRouter;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::time::{Duration, Instant};

const KEY: &str = "playbooks";
const MAX: usize = 40;
const MAX_STEPS: usize = 12;
const STRIKES: u8 = 2;
/// A run with no new step for this long is finished.
const QUIET: Duration = Duration::from_secs(45);

/// How long a replayed step waits for its app to come to the front.
const FRONT: Duration = Duration::from_millis(1500);

/// Arguments whose text is the shape of a command, never the user's own words.
const SHAPE: &[&str] = &[
    "op",
    "operation",
    "action",
    "verb",
    "type",
    "app",
    "mode",
    "kind",
    "preset",
    "direction",
    "role",
    "zone",
    "key",
    "keys",
    "motion",
    "button",
    "page",
    "radio",
    "scope",
    "sort",
    "state",
    "unit",
];
/// Arguments that name a control on screen.
const NAMES: &[&str] = &["name", "element", "target", "label"];
/// Arguments that only meant something on the screen as it was then.
const FLEETING: &[&str] = &["x", "y", "id", "pin", "pid", "hwnd", "window_id"];
/// Steps no playbook may hold; a run with one of them is not a recipe.
const NEVER: &[&str] = &["macro_protocol", "cerebro_memory", "system_command", "self_evolution", "power_controls", "kratos_settings"];
/// Words that point at something outside the request.
const DEICTIC: &[&str] = &[
    "it", "this", "that", "these", "those", "them", "there", "here", "again", "same", "ye", "yeh", "woh", "isko", "usko", "yahan", "wahan",
    "phir",
];

thread_local! {
    /// This thread is replaying a playbook: its steps are one level deeper.
    static REPLAY: Cell<bool> = const { Cell::new(false) };
}

/// Marks a replay until it drops (also on unwind).
struct Replaying;

impl Replaying {
    fn start() -> Self {
        REPLAY.with(|r| r.set(true));
        Self
    }
}

impl Drop for Replaying {
    fn drop(&mut self) {
        REPLAY.with(|r| r.set(false));
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    pub id: String,
    pub args: Value,
    /// The app in front, for a step that acts on whatever is in front.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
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
    /// The element action read its result back from the control it names.
    seen: bool,
    front: String,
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
    /// Held, stopped or cut short: never a recipe, whatever follows.
    spoiled: bool,
    /// Stops counted when the run began.
    stops: u64,
    /// The memory epoch the run began in: a forget or a mode switch since then
    /// means that it is not kept.
    epoch: u64,
}

impl Pending {
    fn start(&mut self, task: u64, asked: String, stops: u64, epoch: u64) {
        // a rejection must not land on the playbook of an earlier request
        *self = Self { task, asked, stops, epoch, ..Self::default() };
    }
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

/// Reading or steering what KRATOS remembers of its own work is no step.
fn about_history(cap: &str, args: &Value) -> bool {
    cap == "macro_protocol"
        && matches!(
            Args(args).op("").as_str(),
            "playbooks"
                | "playbook_run"
                | "playbook_reject"
                | "playbook_delete"
                | "receipt"
                | "changes"
                | "rewind"
                | "history_clear"
                | "list"
        )
}

/// Looking something up on the way changes nothing, so it leaves no hole.
fn only_looks(cap: &str, args: &Value) -> bool {
    let recalls = cap == "cerebro_memory" && matches!(Args(args).op("").as_str(), "recall" | "recent" | "links" | "stats");
    recalls || crate::signature::receipts::is_read(args)
}

/// Stopped, or the user took the mouse or keyboard over, since `since`.
fn interrupted(e: &CapabilityEngine, since: u64) -> bool {
    stopped(e, since) || kratos_core::fence::check().is_err()
}

/// A step that cannot be part of any recipe.
fn unrepeatable(cap: &str, args: &Value) -> bool {
    (NEVER.contains(&cap) && !only_looks(cap, args))
        || (cap == "desktop_control" && matches!(Args(args).op("").as_str(), "this" | "do_it" | "do_shown"))
}

/// The step acts on whatever window is in front.
fn needs_front(cap: &str, args: &Value) -> bool {
    let a = Args(args);
    cap == "desktop_control"
        && a.any_str(&["app", "title", "window"]).is_none()
        && !matches!(a.op("act").as_str(), "windows" | "cursor" | "clear_drawing" | "ui_connector_list")
}

fn front_app(e: &CapabilityEngine) -> String {
    let windows = world::windows(e.ctx.hooks.as_ref(), false).unwrap_or_default();
    windows.iter().find(|w| w.focused).map(world::Win::stem).unwrap_or_default()
}

/// This thread works on the user's own turn: asked for at this PC, and not a
/// call inside another call.
fn own_turn(e: &CapabilityEngine) -> bool {
    let direct = crate::engine::depth() <= 1 + u32::from(REPLAY.with(Cell::get));
    direct && !crate::engine::probing() && autopilot::current().is_local_user() && e.signature.in_turn()
}

/// Before a call: the app it is about to act on, if a playbook would need it.
pub(crate) fn front_before(e: &CapabilityEngine, cap: &str, args: &Value) -> String {
    let wanted = needs_front(cap, args) && e.mind.mode().stores() && own_turn(e);
    if wanted {
        front_app(e)
    } else {
        String::new()
    }
}

/// One finished call of the current request.
pub(crate) fn note(e: &CapabilityEngine, cap: &str, args: &Value, out: &CapabilityOutcome, changes: &[(String, Change)], front: String) {
    if !e.mind.mode().stores() || e.mind.off_record() || about_history(cap, args) || !own_turn(e) {
        return;
    }
    let (task, asked) = e.signature.task_now();
    if pending(e).task != task {
        promote(e);
        pending(e).start(task, asked, e.guard.stop_generation(), e.mind.epoch());
    }
    if out.needs_confirmation || crate::engine::is_captcha_pause(out) || unrepeatable(cap, args) {
        return discard(e);
    }
    if NEVER.contains(&cap) {
        return;
    }
    let changed = changes.iter().any(|(_, c)| !matches!(c, Change::Kept { .. }));
    let verified = out.data.get("verified").and_then(Value::as_bool);
    let checked = match verified {
        Some(seen) => seen,
        // a change the journal read back, or a pure read
        None => changed || crate::signature::receipts::is_read(args),
    };
    let mut run = pending(e);
    run.unsaved_since = Some(Instant::now());
    if run.ran.len() <= MAX_STEPS {
        run.ran.push(Ran {
            id: cap.to_string(),
            args: args.clone(),
            ok: out.ok,
            checked: out.ok && checked,
            changed: out.ok && (changed || verified == Some(true)),
            seen: out.ok && verified == Some(true),
            front,
        });
    }
}

/// The run was stopped, held, or ended before it was finished: what ran is no
/// recipe, and neither is what was already saved of it. An earlier request's
/// run is left alone.
pub fn discard(e: &CapabilityEngine) {
    let unproven = {
        let mut run = pending(e);
        if run.task != e.signature.task_id() {
            return;
        }
        run.ran.clear();
        run.unsaved_since = None;
        run.spoiled = true;
        run.unproven.take()
    };
    remove(&e.mind, unproven);
}

fn remove(router: &MemoryRouter, id: Option<u64>) {
    if let Some(id) = id {
        let mut books = load(router);
        books.retain(|b| b.id != id);
        store(router, &books);
    }
}

/// `value` in `text` as whole words, outside a slot.
fn find_words(text: &str, value: &str) -> Option<usize> {
    let ends = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    text.match_indices(value).map(|(at, _)| at).find(|&at| {
        let before = text[..at].chars().next_back();
        before != Some('{') && ends(before) && ends(text[at + value.len()..].chars().next())
    })
}

/// Short, one line, and neither a path, an address nor a link.
fn plain_shape(s: &str) -> bool {
    s.chars().count() <= 2 || (s.chars().count() <= 40 && !s.contains(['/', '\\', ':', '@', '\n', '\r']))
}

/// Turns the arguments of one run into steps that can be shared by requests.
struct Slots {
    goal: String,
    values: Vec<String>,
}

impl Slots {
    /// The slot for `value`, if the request names it.
    fn slot(&mut self, value: &str) -> Option<Value> {
        let value = flat(value);
        if let Some(n) = self.values.iter().position(|v| *v == value) {
            return Some(json!(format!("{{{n}}}")));
        }
        let at = (!value.is_empty()).then(|| find_words(&self.goal, &value)).flatten()?;
        let mark = format!("{{{}}}", self.values.len());
        self.goal.replace_range(at..at + value.len(), &mark);
        self.values.push(value);
        Some(json!(mark))
    }

    /// `None`: this step must not be saved. `seen`: its control was checked.
    fn take(&mut self, cap: &str, seen: bool, key: &str, args: &Value) -> Option<Value> {
        match args {
            Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (k, v) in map {
                    if FLEETING.contains(&k.as_str()) {
                        return None;
                    }
                    out.insert(k.clone(), self.take(cap, seen, k, v)?);
                }
                Some(Value::Object(out))
            }
            Value::Array(items) => items.iter().map(|v| self.take(cap, seen, key, v)).collect::<Option<Vec<_>>>().map(Value::Array),
            Value::String(s) if s.is_empty() => Some(args.clone()),
            // audio presets are a fixed list
            Value::String(s) if SHAPE.contains(&key) || (key == "name" && cap == "audio_matrix") => plain_shape(s).then(|| args.clone()),
            Value::String(s) => self.slot(s).or_else(|| {
                let control = seen && cap == "desktop_control" && NAMES.contains(&key) && plain_shape(s);
                control.then(|| args.clone())
            }),
            // a level or a count, not a phone number or a record's id
            Value::Number(n) => n.as_f64().is_some_and(|n| n.abs() < 100_000.0).then(|| args.clone()),
            Value::Bool(_) | Value::Null => Some(args.clone()),
        }
    }
}

/// The pattern stands on words of its own: two of them outside the slots, one
/// between any two slots, and none that points at something else.
fn anchored(goal: &str) -> bool {
    let words =
        |t: &str| -> Vec<String> { t.split(|c: char| !c.is_alphabetic()).filter(|w| w.chars().count() > 1).map(str::to_string).collect() };
    let parts: Vec<Vec<String>> = goal.split('{').map(|p| words(p.split_once('}').map_or(p, |(_, rest)| rest))).collect();
    if parts.iter().flatten().any(|w| DEICTIC.contains(&w.as_str())) {
        return false;
    }
    let last = parts.len() - 1;
    let apart = parts.iter().enumerate().all(|(i, p)| i == 0 || i == last || !p.is_empty());
    last == 0 || (apart && parts.iter().map(Vec::len).sum::<usize>() >= 2)
}

fn describe(id: &str, args: &Value) -> String {
    let a = Args(args);
    let target = a.any_str(&["name", "app", "action"]).map(|n| format!(" {}", sanitize(&n, 30))).unwrap_or_default();
    format!("{id} {}{target}", a.op(""))
}

/// Build a playbook from a run, if every step of it holds up.
fn build(run: &Pending) -> Option<Playbook> {
    if run.spoiled {
        return None;
    }
    let good: Vec<&Ran> = run.ran.iter().filter(|r| r.ok).collect();
    if good.len() < 2 || good.len() > MAX_STEPS || good.iter().any(|r| !r.checked) || !good.iter().any(|r| r.changed) {
        return None;
    }
    // every failure must have been solved by a later step
    let mut scars = Vec::new();
    for (i, failed) in run.ran.iter().enumerate().filter(|(_, r)| !r.ok) {
        let fix = run.ran[i + 1..].iter().find(|r| r.ok && r.id == failed.id)?;
        scars.push(sanitize(
            &format!("tried {}, it did nothing; {} worked", describe(&failed.id, &failed.args), describe(&fix.id, &fix.args)),
            120,
        ));
    }
    scars.truncate(3);
    // the same cleaning as the request it will be compared with
    let asked = flat(&crate::intent::clean(&run.asked));
    if asked.is_empty() || asked.contains(['{', '}']) || redact_secrets(&asked) != asked || asked.contains("[redacted]") {
        return None;
    }
    let mut slots = Slots { goal: asked, values: Vec::new() };
    let mut steps = Vec::new();
    for r in good {
        let raw = r.args.to_string();
        if redact_secrets(&raw) != raw {
            return None;
        }
        // typed into something unknown: it could land anywhere next time
        if r.front.is_empty() && needs_front(&r.id, &r.args) {
            return None;
        }
        steps.push(Step { id: r.id.clone(), args: slots.take(&r.id, r.seen, "", &r.args)?, app: r.front.clone() });
    }
    let goal = slots.goal;
    if !anchored(&goal) {
        return None;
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
        if run.epoch != e.mind.epoch() {
            run.ran.clear();
            run.unproven = None;
            return;
        }
        // a Stop since the first step: the run was not accepted
        run.spoiled |= stopped(e, run.stops);
        (build(&run), run.last, run.unproven)
    };
    if !e.mind.mode().stores() {
        return;
    }
    let mut books = load(&e.mind);
    let Some(mut book) = book else {
        // a later step spoiled a run that was already saved
        remove(&e.mind, unproven);
        pending(e).unproven = None;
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
    if unproven.is_some() {
        remove(&e.mind, unproven);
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

/// Give a bound value back the capitals it was said with.
fn as_said(value: &str, said: &str) -> String {
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    // lower-casing may change lengths outside ASCII; then the bound text stays
    let at = said.is_ascii().then(|| find_words(&said.to_ascii_lowercase(), value)).flatten();
    at.map_or_else(|| value.to_string(), |at| said[at..at + value.len()].to_string())
}

/// Wait for the app a step was made for to be in front again.
fn in_front(e: &CapabilityEngine, app: &str, since: u64) -> bool {
    let deadline = Instant::now() + FRONT;
    loop {
        if !app.is_empty() && front_app(e) == app {
            return true;
        }
        if app.is_empty() || interrupted(e, since) || Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn replay(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let id = a.u64("id").unwrap_or(0);
    let asked = a.str("asked").unwrap_or_default();
    let Some(book) = load(&e.mind).into_iter().find(|b| b.id == id) else {
        return Err(KratosError::Denied("there is no such playbook".into()));
    };
    let Some(mut slots) = bind(&book.goal, &asked) else {
        return Err(KratosError::Denied("that playbook does not fit this request".into()));
    };
    let since = e.guard.stop_generation();
    {
        let (task, said) = e.signature.task_now();
        for (_, value) in &mut slots {
            *value = as_said(value, &said);
        }
        let mut run = pending(e);
        run.start(task, said, since, e.mind.epoch());
        run.last = Some(id);
    }
    let _replaying = Replaying::start();
    let mut done: Vec<String> = Vec::new();
    // a run that ends early is no playbook, and the model must know what it did
    let ended = |done: &[String], why: String| {
        discard(e);
        let so_far = if done.is_empty() {
            "Nothing was changed yet.".to_string()
        } else {
            format!("Already done, do not repeat: {}.", done.join("; "))
        };
        Err(KratosError::Denied(format!("{why} {so_far}")))
    };
    for (i, step) in book.steps.iter().enumerate() {
        if interrupted(e, since) {
            return ended(&done, "stopped before the next saved step.".into());
        }
        if needs_front(&step.id, &step.args) && !in_front(e, &step.app, since) {
            let app = if step.app.is_empty() { "the right app" } else { &step.app };
            return ended(&done, format!("the saved steps stopped at `{}`: {app} is not in front.", step.id));
        }
        let mut out = e.invoke(&step.id, &fill(&step.args, &slots));
        if out.needs_confirmation {
            discard(e);
            let left: Vec<String> = book.steps[i + 1..].iter().map(|s| describe(&s.id, &fill(&s.args, &slots))).collect();
            if !left.is_empty() {
                let left = format!("Not done yet: {}. Ask me again for the rest.", sanitize(&left.join("; "), 200));
                out.summary = format!("{} {left}", out.summary);
                if let Value::Object(data) = &mut out.data {
                    data.insert("left".into(), json!(left));
                }
            }
            return Ok(out);
        }
        if !out.ok || out.data.get("verified").and_then(Value::as_bool) == Some(false) {
            // a Stop or a takeover is no fault of the playbook
            if !interrupted(e, since) && !crate::engine::is_captcha_pause(&out) {
                strike(&e.mind, id);
            }
            return ended(&done, format!("the saved steps stopped at `{}`: {}", step.id, out.summary));
        }
        done.push(out.summary.trim_end_matches('.').to_string());
    }
    outcome(done.last().map(|s| format!("{s}.")).unwrap_or_else(|| "Done.".into()), json!({ "playbook": id, "steps": done.len() }))
}

/// `macro_protocol {op: "playbooks" | "playbook_run" | "playbook_reject" | "playbook_delete"}`.
pub(crate) fn run(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let op = a.op("");
    // they act for the user, or change what KRATOS learned from the user
    if op != "playbooks" && !autopilot::current().is_local_user() {
        return Err(KratosError::Denied("only you, at this PC, can run or change playbooks".into()));
    }
    match op.as_str() {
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

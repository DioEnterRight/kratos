//! Long tasks: durable action plans that run for hours and survive a restart.
//!
//! "Watch WhatsApp in Chrome and reply until they answer" becomes a
//! [`Step`] DAG stored in Cerebro (`plans`, `plan_steps`, schema v4):
//!
//! - **Steps** are capability calls, agent directives, spoken lines or
//!   `watch_until` waits. `after` names the steps a step depends on (default:
//!   the step before it), so plans can branch and join; cycles are refused.
//! - **Checkpoints:** the runner writes a step as `running` *before* its side
//!   effect and its result right after. A restart therefore never re-runs a
//!   finished step, and a step caught mid-flight comes back `uncertain`: it is
//!   re-checked by observation (`verify`) or left for a decision
//!   (`plan_resolve`), never repeated blind (see [`crate::effect`]).
//! - **`watch_until`** conditions ([`Condition`]) poll UI Automation text,
//!   OCR, a pixel grid or the window list on an interval that backs off while
//!   nothing moves. Waiting costs no model calls. A timeout fails the step,
//!   lets the plan continue, or loops back (`retry_from`) a bounded number of
//!   times: "reply, wait, nudge again".
//! - **Safety:** steps run through the capability engine (limiter, runaway
//!   detector, stop fence). A soft or hard stop cancels running plans,
//!   nothing starts while a confirmation card is open, and a step that needs
//!   a confirmation files its own card and waits for the local approval.
//! - **Caps:** [`MAX_STEPS`] steps, a run time limit (default
//!   [`DEFAULT_MAX_SECS`], at most [`HARD_MAX_SECS`]), loop iterations
//!   (default [`DEFAULT_MAX_ITERATIONS`], at most [`HARD_MAX_ITERATIONS`]),
//!   [`MAX_ACTIONS`] executions and [`MAX_ACTIVE_PLANS`] plans at once.
//!
//! [`hub::PlanHub`] owns the store and the runner; `macro_protocol` exposes
//! `plan_create`, `plans`, `plan_status`, `plan_cancel` and `plan_resolve`.

pub mod hub;
pub mod watch;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};

pub use hub::PlanHub;

/// Most steps in one plan.
pub const MAX_STEPS: usize = 64;
/// Default run time limit of a plan.
pub const DEFAULT_MAX_SECS: u64 = 4 * 3600;
/// Longest run time a plan may ask for.
pub const HARD_MAX_SECS: u64 = 24 * 3600;
/// Default bound on `retry_from` loops per watch step.
pub const DEFAULT_MAX_ITERATIONS: u32 = 20;
/// Largest loop bound a plan may ask for.
pub const HARD_MAX_ITERATIONS: u32 = 200;
/// Most step executions (attempts summed) before a plan is stopped.
pub const MAX_ACTIONS: i64 = 1000;
/// Plans that may be alive at once.
pub const MAX_ACTIVE_PLANS: usize = 8;
/// Most retries of one failed step.
pub const MAX_RETRIES: u32 = 5;
/// Watch timeout when the plan gives none.
pub const DEFAULT_WATCH_TIMEOUT_SECS: u64 = 30 * 60;
/// First poll interval of a watch.
pub const DEFAULT_WATCH_INTERVAL_SECS: u64 = 5;
/// Slowest poll interval a watch backs off to.
pub const DEFAULT_WATCH_MAX_INTERVAL_SECS: u64 = 60;

/// Step statuses as stored.
pub mod status {
    pub const PENDING: &str = "pending";
    pub const RUNNING: &str = "running";
    pub const DONE: &str = "done";
    pub const FAILED: &str = "failed";
    pub const SKIPPED: &str = "skipped";
    pub const WATCHING: &str = "watching";
    pub const CONFIRM: &str = "confirm";
    pub const UNCERTAIN: &str = "uncertain";
}

/// What a `watch_until` step (or a step's `verify`) looks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Condition {
    /// `text` shows up in the window (UI Automation text, OCR as fallback).
    /// With `new_only` (default) it must appear more often than when the
    /// watch started, so an old message does not count.
    TextAppears {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        #[serde(default = "yes")]
        new_only: bool,
    },
    /// `text` is no longer visible in the window.
    TextGone {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
    },
    /// Anything in the window's text changed.
    TextChanges {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
    },
    /// At least `min_cells` cells of a 16×16 luma grid over the rectangle changed.
    RegionChanged {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        #[serde(default = "two")]
        min_cells: usize,
    },
    /// A window whose title contains `contains` exists.
    WindowTitle { contains: String },
    /// Plain time: met `secs` after the watch started.
    Wait { secs: u64 },
}

fn yes() -> bool {
    true
}

fn two() -> usize {
    2
}

impl Condition {
    pub fn describe(&self) -> String {
        let inside = |w: &Option<String>| w.as_deref().map(|w| format!(" in {w}")).unwrap_or_default();
        match self {
            Condition::TextAppears { text, window, new_only } => {
                format!("\"{text}\" {}appears{}", if *new_only { "newly " } else { "" }, inside(window))
            }
            Condition::TextGone { text, window } => format!("\"{text}\" is gone{}", inside(window)),
            Condition::TextChanges { window } => format!("the text changes{}", inside(window)),
            Condition::RegionChanged { x, y, w, h, .. } => format!("the screen changes at {x},{y} {w}×{h}"),
            Condition::WindowTitle { contains } => format!("a window titled \"{contains}\" exists"),
            Condition::Wait { secs } => format!("{secs} s pass"),
        }
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Condition::TextAppears { text, .. } | Condition::TextGone { text, .. } if text.trim().is_empty() => {
                Err("a text condition needs `text`".into())
            }
            Condition::WindowTitle { contains } if contains.trim().is_empty() => Err("window_title needs `contains`".into()),
            Condition::RegionChanged { w, h, min_cells, .. } if *w <= 0 || *h <= 0 || *min_cells == 0 => {
                Err("region_changed needs a positive w, h and min_cells".into())
            }
            Condition::Wait { secs } if *secs == 0 || *secs > HARD_MAX_SECS => Err("wait needs 1 s to 24 h".into()),
            _ => Ok(()),
        }
    }
}

/// What a watch does when its timeout passes without the condition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnTimeout {
    /// The step fails (and the plan with it unless the step is optional).
    #[default]
    Fail,
    /// The step counts as done and the plan goes on.
    Continue,
}

/// A `watch_until` step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Watch {
    pub until: Condition,
    #[serde(default = "watch_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "watch_interval")]
    pub interval_secs: u64,
    #[serde(default = "watch_max_interval")]
    pub max_interval_secs: u64,
    #[serde(default)]
    pub on_timeout: OnTimeout,
    /// On timeout, run this ancestor step and everything after it again
    /// (bounded by the plan's `max_iterations`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_from: Option<String>,
}

fn watch_timeout() -> u64 {
    DEFAULT_WATCH_TIMEOUT_SECS
}

fn watch_interval() -> u64 {
    DEFAULT_WATCH_INTERVAL_SECS
}

fn watch_max_interval() -> u64 {
    DEFAULT_WATCH_MAX_INTERVAL_SECS
}

/// What one step does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepAction {
    /// One capability call (through the engine and its guards).
    Capability {
        id: String,
        #[serde(default = "empty_args")]
        args: Value,
    },
    /// Free text for the agent (and its model) to carry out.
    Directive { text: String },
    /// Speak and show a line.
    Say { text: String },
    /// Wait for a condition, cheaply, without model calls.
    WatchUntil(Watch),
}

fn empty_args() -> Value {
    json!({})
}

/// One node of a plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub key: String,
    #[serde(flatten)]
    pub action: StepAction,
    /// Steps that must be done (or skipped) first.
    #[serde(default)]
    pub after: Vec<String>,
    /// Extra attempts after a failure.
    #[serde(default)]
    pub retries: u32,
    /// Whether running it twice would do something twice. Only steps that
    /// say `false` are re-run after a crash mid-step.
    #[serde(default = "yes")]
    pub side_effect: bool,
    /// What proves the step worked when its own evidence is uncertain or the
    /// app restarted mid-step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<Condition>,
    /// A failure skips this step instead of failing the plan.
    #[serde(default)]
    pub optional: bool,
}

impl Step {
    pub fn is_watch(&self) -> bool {
        matches!(self.action, StepAction::WatchUntil(_))
    }

    /// [`Self::describe`] with nothing shortened (the confirmation card).
    pub fn describe_full(&self) -> String {
        match &self.action {
            StepAction::Capability { id, args } => crate::routines::describe_call(id, args),
            StepAction::Directive { text } => format!("ask the agent: {text}"),
            StepAction::Say { text } => format!("say \"{text}\""),
            StepAction::WatchUntil(_) => self.describe(),
        }
    }

    pub fn describe(&self) -> String {
        match &self.action {
            StepAction::Capability { id, args } => {
                let args = args.to_string();
                if args == "{}" {
                    id.clone()
                } else {
                    format!("{id} {}", crate::host::truncate(&args, 120))
                }
            }
            StepAction::Directive { text } => format!("ask the agent: {}", crate::host::truncate(text, 120)),
            StepAction::Say { text } => format!("say \"{}\"", crate::host::truncate(text, 120)),
            StepAction::WatchUntil(w) => {
                let mut s = format!("watch until {} (up to {})", w.until.describe(), human_secs(w.timeout_secs));
                if let Some(from) = &w.retry_from {
                    s.push_str(&format!(", else again from {from}"));
                }
                s
            }
        }
    }
}

/// Plan options kept in `plans.spec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimits {
    pub max_secs: u64,
    pub max_iterations: u32,
}

impl Default for PlanLimits {
    fn default() -> Self {
        Self { max_secs: DEFAULT_MAX_SECS, max_iterations: DEFAULT_MAX_ITERATIONS }
    }
}

impl PlanLimits {
    /// Read (and clamp) limits from a spec or request object.
    pub fn from_json(v: &Value) -> Self {
        let num = |k: &str| v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_f64().filter(|f| *f > 0.0).map(|f| f as u64)));
        let max_secs = num("max_secs")
            .or_else(|| num("max_minutes").map(|m| m.saturating_mul(60)))
            .or_else(|| num("max_hours").map(|h| h.saturating_mul(3600)))
            .unwrap_or(DEFAULT_MAX_SECS)
            .clamp(60, HARD_MAX_SECS);
        let max_iterations = num("max_iterations").map(|n| n.min(u64::from(HARD_MAX_ITERATIONS)) as u32).unwrap_or(DEFAULT_MAX_ITERATIONS);
        Self { max_secs, max_iterations }
    }

    pub fn to_json(self) -> Value {
        json!({ "max_secs": self.max_secs, "max_iterations": self.max_iterations })
    }
}

/// "45 s", "12 min", "4 h", "1 h 30 min".
pub fn human_secs(secs: u64) -> String {
    match secs {
        s if s < 120 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// Field aliases a model may use, mapped to the stored names.
fn normalize_step(raw: &Value, index: usize, previous: Option<&str>) -> Result<Value, String> {
    let Value::Object(src) = raw else {
        return Err(format!("step {} is not an object", index + 1));
    };
    let mut m: Map<String, Value> = src.clone();
    let rename = |m: &mut Map<String, Value>, from: &str, to: &str| {
        if !m.contains_key(to) {
            if let Some(v) = m.remove(from) {
                m.insert(to.to_string(), v);
            }
        }
    };
    rename(&mut m, "step", "key");
    rename(&mut m, "name", "key");
    rename(&mut m, "depends_on", "after");
    rename(&mut m, "deps", "after");
    rename(&mut m, "condition", "until");
    rename(&mut m, "watch", "until");
    let key = match m.get("key") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => (index + 1).to_string(),
    };
    m.insert("key".into(), json!(key));
    let after = match m.get("after") {
        None | Some(Value::Null) => previous.map(|p| vec![p.to_string()]).unwrap_or_default(),
        Some(Value::Array(a)) => {
            a.iter().filter_map(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string()))).collect()
        }
        Some(Value::String(s)) => s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
        Some(Value::Number(n)) => vec![n.to_string()],
        Some(_) => return Err(format!("step {key}: `after` must list step keys")),
    };
    m.insert("after".into(), json!(after));
    let kind = m.get("kind").and_then(Value::as_str).map(|k| k.trim().to_ascii_lowercase().replace([' ', '-'], "_"));
    let kind = match kind.as_deref() {
        Some("capability" | "cap" | "tool") => "capability",
        Some("directive" | "agent" | "ask") => "directive",
        Some("say" | "speak" | "announce") => "say",
        Some("watch" | "watch_until" | "wait_until" | "until") => "watch_until",
        Some(other) => return Err(format!("step {key}: unknown kind `{other}` (capability, directive, say, watch_until)")),
        None if m.contains_key("until") => "watch_until",
        None if m.contains_key("id") || m.contains_key("capability") => "capability",
        None => return Err(format!("step {key}: say what it is with `kind`")),
    };
    m.insert("kind".into(), json!(kind));
    if kind == "capability" {
        rename(&mut m, "capability", "id");
        rename(&mut m, "cap", "id");
    }
    if kind == "watch_until" {
        if let Some(Value::Object(c)) = m.get_mut("until") {
            if let Some(k) = c.get("kind").and_then(Value::as_str) {
                let k = k.trim().to_ascii_lowercase().replace([' ', '-'], "_");
                c.insert("kind".into(), json!(k));
            }
        }
    }
    Ok(Value::Object(m))
}

/// Parse a plan's steps from what the model or the HUD sent.
pub fn parse_steps(raw: &Value) -> Result<Vec<Step>, String> {
    let Value::Array(items) = raw else {
        return Err("`steps` must be a list".into());
    };
    let mut out: Vec<Step> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let previous = out.last().map(|s| s.key.clone());
        let v = normalize_step(item, i, previous.as_deref())?;
        let step: Step = serde_json::from_value(v).map_err(|e| format!("step {}: {e}", i + 1))?;
        out.push(step);
    }
    Ok(out)
}

/// Indices in dependency order (ties keep the written order), or the steps
/// that form a cycle.
pub fn topo_order(steps: &[Step]) -> Result<Vec<usize>, String> {
    let index: HashMap<&str, usize> = steps.iter().enumerate().map(|(i, s)| (s.key.as_str(), i)).collect();
    let mut indegree = vec![0usize; steps.len()];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); steps.len()];
    for (i, s) in steps.iter().enumerate() {
        for dep in &s.after {
            let Some(&d) = index.get(dep.as_str()) else {
                return Err(format!("step {} waits for `{dep}`, which is not in the plan", s.key));
            };
            indegree[i] += 1;
            children[d].push(i);
        }
    }
    let mut ready: VecDeque<usize> = (0..steps.len()).filter(|i| indegree[*i] == 0).collect();
    let mut order = Vec::with_capacity(steps.len());
    while let Some(i) = ready.pop_front() {
        order.push(i);
        let mut next: Vec<usize> = Vec::new();
        for &c in &children[i] {
            indegree[c] -= 1;
            if indegree[c] == 0 {
                next.push(c);
            }
        }
        next.sort_unstable();
        // keep the written order among newly unblocked steps
        let mut merged: Vec<usize> = ready.drain(..).chain(next).collect();
        merged.sort_unstable();
        ready.extend(merged);
    }
    if order.len() != steps.len() {
        let stuck: Vec<&str> = (0..steps.len()).filter(|i| indegree[*i] > 0).map(|i| steps[i].key.as_str()).collect();
        return Err(format!("the steps {} depend on each other in a cycle", stuck.join(", ")));
    }
    Ok(order)
}

/// Every step `idx` depends on, directly or not.
pub fn ancestors(steps: &[Step], idx: usize) -> HashSet<usize> {
    let index: HashMap<&str, usize> = steps.iter().enumerate().map(|(i, s)| (s.key.as_str(), i)).collect();
    let mut seen = HashSet::new();
    let mut stack: Vec<usize> = steps[idx].after.iter().filter_map(|d| index.get(d.as_str()).copied()).collect();
    while let Some(i) = stack.pop() {
        if seen.insert(i) {
            stack.extend(steps[i].after.iter().filter_map(|d| index.get(d.as_str()).copied()));
        }
    }
    seen
}

/// `idx` and every step that depends on it, directly or not.
pub fn descendants_inclusive(steps: &[Step], idx: usize) -> HashSet<usize> {
    let mut seen = HashSet::from([idx]);
    loop {
        let before = seen.len();
        for (i, s) in steps.iter().enumerate() {
            if !seen.contains(&i) && s.after.iter().any(|d| steps.iter().position(|x| &x.key == d).is_some_and(|p| seen.contains(&p))) {
                seen.insert(i);
            }
        }
        if seen.len() == before {
            return seen;
        }
    }
}

/// The first pending step (in dependency order) whose dependencies are all
/// done or skipped.
pub fn next_ready(steps: &[Step], statuses: &[&str]) -> Option<usize> {
    let order = topo_order(steps).ok()?;
    let finished =
        |key: &str| steps.iter().position(|s| s.key == key).is_some_and(|i| matches!(statuses[i], status::DONE | status::SKIPPED));
    order.into_iter().find(|&i| statuses[i] == status::PENDING && steps[i].after.iter().all(|d| finished(d)))
}

/// Check a whole plan: keys, dependencies, cycles, capabilities, watches, caps.
pub fn validate(steps: &[Step]) -> Result<(), String> {
    if steps.is_empty() {
        return Err("a plan needs at least one step".into());
    }
    if steps.len() > MAX_STEPS {
        return Err(format!("a plan may have at most {MAX_STEPS} steps"));
    }
    let mut keys = HashSet::new();
    for s in steps {
        if s.key.is_empty() || s.key.chars().count() > 40 {
            return Err("step keys must be 1 to 40 characters".into());
        }
        if !keys.insert(s.key.as_str()) {
            return Err(format!("two steps share the key `{}`", s.key));
        }
        if s.after.iter().any(|d| d == &s.key) {
            return Err(format!("step {} cannot wait for itself", s.key));
        }
        if s.retries > MAX_RETRIES {
            return Err(format!("step {}: at most {MAX_RETRIES} retries", s.key));
        }
        if let Some(v) = &s.verify {
            v.check().map_err(|e| format!("step {} verify: {e}", s.key))?;
            if !matches!(v, Condition::TextAppears { .. } | Condition::TextGone { .. } | Condition::WindowTitle { .. }) {
                return Err(format!(
                    "step {}: verify must be something one look can confirm (text_appears, text_gone, window_title)",
                    s.key
                ));
            }
        }
        match &s.action {
            StepAction::Capability { id, args } => {
                let Some(cap) = crate::registry::find(id.trim()) else {
                    return Err(format!("step {}: unknown capability `{id}`", s.key));
                };
                let op = crate::engine::Args(args).op("");
                if cap.id == "macro_protocol" && (op.starts_with("plan") || op.starts_with("routine")) {
                    return Err(format!("step {}: a plan cannot create, run or change plans or routines", s.key));
                }
            }
            StepAction::Directive { text } | StepAction::Say { text } if text.trim().is_empty() => {
                return Err(format!("step {} needs `text`", s.key));
            }
            StepAction::WatchUntil(w) => {
                w.until.check().map_err(|e| format!("step {}: {e}", s.key))?;
                if w.timeout_secs == 0 || w.timeout_secs > HARD_MAX_SECS {
                    return Err(format!("step {}: the watch timeout must be 1 s to 24 h", s.key));
                }
                if w.interval_secs == 0 || w.max_interval_secs < w.interval_secs {
                    return Err(format!("step {}: the watch needs interval_secs ≥ 1 and max_interval_secs ≥ interval_secs", s.key));
                }
            }
            _ => {}
        }
    }
    topo_order(steps)?;
    for (i, s) in steps.iter().enumerate() {
        if let StepAction::WatchUntil(Watch { retry_from: Some(from), .. }) = &s.action {
            let Some(f) = steps.iter().position(|x| &x.key == from) else {
                return Err(format!("step {}: retry_from `{from}` is not in the plan", s.key));
            };
            if !ancestors(steps, i).contains(&f) {
                return Err(format!("step {}: retry_from `{from}` must be a step it waits for", s.key));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(v: Value) -> Vec<Step> {
        parse_steps(&v).unwrap()
    }

    #[test]
    fn steps_default_to_a_sequence_and_accept_model_aliases() {
        let s = steps(json!([
            {"kind": "cap", "capability": "open_app", "args": {"app": "chrome"}},
            {"kind": "Watch Until", "condition": {"kind": "text-appears", "text": "WhatsApp"}, "timeout_secs": 60},
            {"step": "greet", "kind": "say", "text": "Chat is open"}
        ]));
        assert_eq!(s.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), ["1", "2", "greet"]);
        assert_eq!(s[1].after, ["1"]);
        assert_eq!(s[2].after, ["2"]);
        assert!(matches!(&s[0].action, StepAction::Capability { id, .. } if id == "open_app"));
        assert!(s[0].side_effect, "capability steps are side effects unless they say otherwise");
        let StepAction::WatchUntil(w) = &s[1].action else { panic!("watch") };
        assert_eq!(w.until, Condition::TextAppears { text: "WhatsApp".into(), window: None, new_only: true });
        assert_eq!((w.interval_secs, w.max_interval_secs, w.on_timeout), (5, 60, OnTimeout::Fail));
        assert!(validate(&s).is_ok());
        // round trip through the stored JSON
        let stored = serde_json::to_value(&s[1]).unwrap();
        assert_eq!(serde_json::from_value::<Step>(stored).unwrap(), s[1]);
        assert!(parse_steps(&json!([{"kind": "teleport"}])).unwrap_err().contains("unknown kind"));
        assert!(parse_steps(&json!({"kind": "say"})).is_err());
    }

    #[test]
    fn dependency_order_follows_after_and_keeps_written_order_for_ties() {
        let s = steps(json!([
            {"key": "c", "kind": "say", "text": "c", "after": ["a", "b"]},
            {"key": "a", "kind": "say", "text": "a", "after": []},
            {"key": "b", "kind": "say", "text": "b", "after": []},
            {"key": "d", "kind": "say", "text": "d", "after": "a"}
        ]));
        let order: Vec<&str> = topo_order(&s).unwrap().into_iter().map(|i| s[i].key.as_str()).collect();
        assert_eq!(order, ["a", "b", "c", "d"]);
        let st = |v: [&'static str; 4]| next_ready(&s, &v).map(|i| s[i].key.as_str());
        assert_eq!(st(["pending"; 4]), Some("a"));
        assert_eq!(st(["pending", "done", "pending", "pending"]), Some("b"));
        assert_eq!(st(["pending", "done", "running", "pending"]), Some("d"), "c waits for b; d only needs a");
        assert_eq!(st(["pending", "done", "skipped", "done"]), Some("c"));
        assert_eq!(st(["pending", "done", "failed", "done"]), None, "a failed dependency blocks");
        assert_eq!(ancestors(&s, 0), HashSet::from([1, 2]));
        assert_eq!(descendants_inclusive(&s, 1), HashSet::from([1, 0, 3]));
    }

    #[test]
    fn cycles_unknown_dependencies_and_bad_loops_are_refused() {
        let cyc = steps(json!([
            {"key": "a", "kind": "say", "text": "a", "after": ["c"]},
            {"key": "b", "kind": "say", "text": "b", "after": ["a"]},
            {"key": "c", "kind": "say", "text": "c", "after": ["b"]},
            {"key": "d", "kind": "say", "text": "d", "after": []}
        ]));
        let err = validate(&cyc).unwrap_err();
        assert!(err.contains("cycle") && err.contains("a, b, c") && !err.contains(", d"), "{err}");
        let missing = steps(json!([{"kind": "say", "text": "x", "after": ["ghost"]}]));
        assert!(validate(&missing).unwrap_err().contains("ghost"));
        let selfdep = steps(json!([{"key": "x", "kind": "say", "text": "x", "after": ["x"]}]));
        assert!(validate(&selfdep).unwrap_err().contains("itself"));
        let dup = steps(json!([{"key": "x", "kind": "say", "text": "1"}, {"key": "x", "kind": "say", "text": "2"}]));
        assert!(validate(&dup).unwrap_err().contains("share"));
        let bad_loop = steps(json!([
            {"key": "w", "kind": "watch_until", "until": {"kind": "wait", "secs": 5}, "retry_from": "later"},
            {"key": "later", "kind": "say", "text": "x"}
        ]));
        assert!(validate(&bad_loop).unwrap_err().contains("must be a step it waits for"));
        let nested = steps(json!([{"kind": "capability", "id": "macro_protocol", "args": {"op": "plan_create"}}]));
        assert!(validate(&nested).unwrap_err().contains("cannot create"));
        let unknown = steps(json!([{"kind": "capability", "id": "teleporter"}]));
        assert!(validate(&unknown).unwrap_err().contains("unknown capability"));
        let too_many: Vec<Value> = (0..=MAX_STEPS).map(|i| json!({"kind": "say", "text": format!("{i}")})).collect();
        assert!(validate(&steps(Value::Array(too_many))).unwrap_err().contains("at most"));
        let empty_text = steps(json!([{"kind": "watch_until", "until": {"kind": "text_appears", "text": " "}}]));
        assert!(validate(&empty_text).is_err());
        assert!(validate(&[]).is_err());
    }

    #[test]
    fn limits_are_clamped() {
        assert_eq!(PlanLimits::from_json(&json!({})), PlanLimits::default());
        assert_eq!(PlanLimits::from_json(&json!({"max_minutes": 90})).max_secs, 5400);
        assert_eq!(
            PlanLimits::from_json(&json!({"max_hours": 100, "max_iterations": 9999})),
            PlanLimits { max_secs: HARD_MAX_SECS, max_iterations: HARD_MAX_ITERATIONS }
        );
        assert_eq!(PlanLimits::from_json(&json!({"max_secs": 1})).max_secs, 60);
        assert_eq!(human_secs(45), "45 s");
        assert_eq!(human_secs(5400), "1 h 30 min");
    }
}

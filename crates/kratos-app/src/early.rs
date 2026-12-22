//! Early start: open the app or site while the sentence is still being said.
//!
//! Only "open / launch / switch to / go to" of a known app or a site, only
//! when those words have stood unchanged for a moment, and only once. Nothing
//! is typed, clicked, sent, closed or deleted here. A negation, a condition
//! or a change of mind ("no, Edge") stops it for the rest of the sentence.
//! The command that arrives later adopts what was done, so it never runs
//! twice. Nothing is spoken: the owner is still talking.

use kratos_actions::intent::{self, Intent, IntentContext};
use serde_json::{json, Value};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long the words must stand before they are acted on.
pub const STABLE: Duration = Duration::from_millis(450);
/// How long a finished early step answers for the same command.
const ADOPT_FOR: Duration = Duration::from_secs(20);
/// A silence this long between partials is a new sentence.
const NEW_SENTENCE: Duration = Duration::from_secs(6);

const VERBS: &[&str] = &["open ", "launch ", "start ", "switch to ", "focus on ", "focus ", "go to ", "bring up "];
const HINGLISH_TAILS: &[&str] = &[" kholo", " khol do", " open karo", " chalao"];
const FILLERS: &[&str] = &["hey ", "ok ", "okay ", "so ", "please ", "can you ", "could you ", "would you ", "now ", "quickly "];
/// Any of these anywhere and the sentence is not a plain instruction to open.
const HOLD_BACK: &[&str] = &[
    "don't",
    "dont",
    "not",
    "never",
    "no",
    "mat",
    "nahi",
    "if",
    "when",
    "after",
    "before",
    "unless",
    "later",
    "tomorrow",
    "tonight",
    "remind",
    "actually",
    "wait",
    "instead",
    "sorry",
    "rather",
    "cancel",
    "nevermind",
    "stop",
];
/// Words that make the first step something other than opening.
const NOT_OPENING: &[&str] =
    &["delete", "remove", "send", "type", "write", "close", "quit", "shut", "kill", "format", "pay", "buy", "install", "uninstall"];

/// The one safe thing a partial sentence already asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Capability id (`open_app` or `browser_control`).
    pub id: String,
    pub args: Value,
    /// App name or site host, lower case.
    pub target: String,
}

impl Step {
    fn key(&self) -> (&str, &str) {
        (&self.id, &self.target)
    }
}

fn words(text: &str) -> String {
    text.to_lowercase()
        .replace('’', "'")
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn address(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.trim_start_matches("www.").trim_end_matches('/').to_lowercase()
}

/// The app's launch name, plus what it is opened with.
fn app_key(args: &Value) -> Option<String> {
    let app = args.get("app").and_then(Value::as_str)?;
    let mut key = kratos_actions::apps::alias_for(app).map_or_else(|| kratos_actions::apps::normalize(app), str::to_string);
    for extra in args.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        key.push(' ');
        key.push_str(&address(extra));
    }
    (!key.is_empty()).then_some(key)
}

/// What a capability call opens, if it only opens something.
pub fn opening(id: &str, args: &Value) -> Option<Step> {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("open");
    if !matches!(op, "" | "open" | "launch" | "start" | "focus" | "switch" | "navigate") {
        return None;
    }
    let target = match id {
        "open_app" => app_key(args)?,
        "browser_control" => address(args.get("url").and_then(Value::as_str)?),
        _ => return None,
    };
    (!target.is_empty()).then(|| Step { id: id.to_string(), args: args.clone(), target })
}

/// The first step of `partial` if it is unmistakably safe. `known` says
/// whether an app name is a whole, installed name (not the start of one).
pub fn safe_step(partial: &str, ctx: &IntentContext, known: &dyn Fn(&str) -> bool) -> Option<Step> {
    let lower = partial.to_lowercase().replace('’', "'");
    if lower.split(|c: char| !(c.is_alphanumeric() || c == '\'')).any(|w| HOLD_BACK.contains(&w)) {
        return None;
    }
    let assistant = ctx.assistant.to_lowercase();
    let is_filler = |part: &str| {
        words(part)
            .split(' ')
            .all(|w| matches!(w, "" | "hey" | "ok" | "okay" | "so" | "please" | "now" | "kratos" | "jarvis") || w == assistant)
    };
    // only the first clause can be early ("Hey Kratos," is not one)
    let clause = lower.split([',', ';']).find(|part| !is_filler(part)).unwrap_or_default();
    let mut clause = words(clause.trim_end_matches(['.', '!', '?']));
    for join in [" and ", " then ", " aur ", " phir "] {
        if let Some((first, _)) = clause.split_once(join) {
            clause = first.to_string();
        }
    }
    let assistant = format!("{assistant} ");
    loop {
        let before = clause.len();
        for filler in FILLERS.iter().copied().chain([assistant.as_str(), "kratos ", "jarvis "]) {
            if let Some(rest) = clause.strip_prefix(filler) {
                clause = rest.to_string();
            }
        }
        if clause.len() == before {
            break;
        }
    }
    let asks = VERBS.iter().any(|v| clause.starts_with(v)) || HINGLISH_TAILS.iter().any(|t| clause.ends_with(t));
    if !asks || clause.split(' ').any(|w| NOT_OPENING.contains(&w)) {
        return None;
    }
    // "switch to", "notepad kholo" and friends are opening to the matcher
    let spoken = ["switch to ", "focus on ", "focus ", "bring up "]
        .iter()
        .find_map(|v| clause.strip_prefix(v))
        .or_else(|| HINGLISH_TAILS.iter().find_map(|t| clause.strip_suffix(t)))
        .map_or_else(|| clause.clone(), |rest| format!("open {rest}"));
    let parsed = intent::parse(&spoken, ctx);
    let Intent::Capability { id, args } = &parsed else { return None };
    if !intent::is_reflex(&parsed) {
        return None;
    }
    let step = opening(id, args)?;
    if step.id == "open_app" && !known(args.get("app").and_then(Value::as_str)?) {
        return None;
    }
    Some(step)
}

struct Fired {
    step: Step,
    /// `None` while it is still running.
    result: Option<Value>,
    at: Instant,
}

#[derive(Default)]
struct State {
    candidate: Option<(Step, u64)>,
    generation: u64,
    /// The sentence turned: nothing more from it.
    vetoed: bool,
    last_partial: Option<(String, Instant)>,
    fired: Vec<Fired>,
}

/// One speaker's early starts.
#[derive(Default)]
pub struct EarlyStart {
    state: Mutex<State>,
}

impl EarlyStart {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The sentence so far. `Some(ticket)` asks the caller to come back with
    /// [`EarlyStart::due`] after [`STABLE`].
    pub fn observe(&self, partial: &str, step: Option<Step>, now: Instant) -> Option<u64> {
        let said = words(partial);
        let mut s = self.lock();
        let new_sentence = s
            .last_partial
            .as_ref()
            .is_none_or(|(last, at)| now.duration_since(*at) > NEW_SENTENCE || !said.starts_with(last.split(' ').next().unwrap_or("")));
        if new_sentence {
            s.vetoed = false;
            s.candidate = None;
        }
        s.last_partial = Some((said.clone(), now));
        if said.split(' ').any(|w| HOLD_BACK.contains(&w)) {
            s.vetoed = true;
        }
        if s.vetoed {
            s.candidate = None;
            return None;
        }
        let Some(step) = step else {
            s.candidate = None;
            return None;
        };
        if s.candidate.as_ref().is_some_and(|(c, _)| c.key() == step.key()) {
            return None;
        }
        if s.fired.iter().any(|f| f.step.key() == step.key() && now.duration_since(f.at) < ADOPT_FOR) {
            return None;
        }
        s.generation += 1;
        let ticket = s.generation;
        s.candidate = Some((step, ticket));
        Some(ticket)
    }

    /// The words stood: take the step, unless something changed since.
    /// The caller runs it and reports with [`EarlyStart::finished`].
    pub fn due(&self, ticket: u64, now: Instant) -> Option<Step> {
        let mut s = self.lock();
        if s.vetoed || s.candidate.as_ref().is_none_or(|(_, t)| *t != ticket) {
            return None;
        }
        let (step, _) = s.candidate.take()?;
        s.fired.retain(|f| now.duration_since(f.at) < ADOPT_FOR);
        s.fired.push(Fired { step: step.clone(), result: None, at: now });
        Some(step)
    }

    /// What the step returned. A failed step is forgotten, so the normal path
    /// tries again.
    pub fn finished(&self, step: &Step, ok: bool, result: Value) {
        let mut s = self.lock();
        if ok {
            if let Some(f) = s.fired.iter_mut().find(|f| f.step.key() == step.key()) {
                f.result = Some(result);
            }
        } else {
            s.fired.retain(|f| f.step.key() != step.key());
        }
    }

    /// The real command asks for `id`/`args`: if that is what was started
    /// early, take it over (once) instead of running it again. A step still
    /// running counts as done.
    pub fn adopt(&self, id: &str, args: &Value, now: Instant) -> Option<Value> {
        let wanted = opening(id, args)?;
        let mut s = self.lock();
        s.candidate = None;
        let at = s.fired.iter().position(|f| f.step.key() == wanted.key() && now.duration_since(f.at) < ADOPT_FOR)?;
        let fired = s.fired.remove(at);
        Some(fired.result.unwrap_or_else(
            || json!({ "ok": true, "summary": format!("{} is opening (started while you were speaking).", fired.step.target) }),
        ))
    }

    /// The command wants the same app with more (a site in it): hand back
    /// the bare launch that was done early, so the full one can run.
    pub fn outgrown(&self, id: &str, args: &Value) -> Option<Step> {
        let wanted = opening(id, args)?;
        let mut s = self.lock();
        let at = s
            .fired
            .iter()
            .position(|f| f.step.id == wanted.id && wanted.target.strip_prefix(&f.step.target).is_some_and(|rest| rest.starts_with(' ')))?;
        Some(s.fired.remove(at).step)
    }

    /// The finished sentence is in: whatever was still waiting is dropped.
    pub fn end_sentence(&self) {
        let mut s = self.lock();
        s.candidate = None;
        s.vetoed = false;
        s.last_partial = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(name: &str) -> bool {
        matches!(name, "chrome" | "google chrome" | "edge" | "msedge" | "notepad" | "calculator")
    }

    fn step(text: &str) -> Option<Step> {
        safe_step(text, &IntentContext::default(), &known)
    }

    fn say(early: &EarlyStart, text: &str, now: Instant) -> Option<u64> {
        early.observe(text, step(text), now)
    }

    #[test]
    fn only_plain_opening_of_a_known_app_or_a_site_is_early() {
        assert_eq!(step("open chrome").unwrap().id, "open_app");
        assert_eq!(step("Hey Kratos, please open Notepad.").unwrap().target, "notepad");
        assert_eq!(step("open github.com").unwrap().target, "github.com");
        assert_eq!(step("notepad kholo").unwrap().target, "notepad");
        assert_eq!(step("open chrome and then send the report to the team").unwrap().id, "open_app", "only the first step");
        for text in [
            "open note",
            "open chro",
            "don't open chrome",
            "open chrome if the build fails",
            "open chrome when I get home",
            "delete the downloads folder",
            "close chrome",
            "send a message to mum",
            "type hello",
            "chrome",
            "what does open chrome do",
            "open the file and delete it",
            "kill chrome",
        ] {
            assert_eq!(step(text), None, "{text}");
        }
    }

    #[test]
    fn it_fires_once_after_the_words_stand_and_the_command_adopts_it() {
        let early = EarlyStart::default();
        let t = Instant::now();
        assert_eq!(say(&early, "open", t), None);
        let ticket = say(&early, "open chrome", t).expect("armed");
        assert_eq!(say(&early, "open chrome", t), None, "the same words arm once");
        assert_eq!(say(&early, "open chrome and search cats", t), None, "the first step is unchanged");
        let chosen = early.due(ticket, t + STABLE).expect("stable");
        assert_eq!(early.due(ticket, t + STABLE), None, "never twice");
        early.finished(&chosen, true, json!({ "ok": true, "summary": "Chrome opened." }));
        assert_eq!(say(&early, "open chrome", t + STABLE), None, "already done");
        let adopted = early.adopt("open_app", &json!({ "app": "Google Chrome" }), t + STABLE).expect("adopted");
        assert_eq!(adopted["summary"], "Chrome opened.");
        assert_eq!(early.adopt("open_app", &json!({ "app": "chrome" }), t + STABLE), None, "adopted once");
    }

    #[test]
    fn a_fuller_command_takes_the_bare_launch_back() {
        let early = EarlyStart::default();
        let t = Instant::now();
        let ticket = say(&early, "open chrome", t).expect("armed");
        let chosen = early.due(ticket, t + STABLE).expect("fired");
        early.finished(&chosen, true, json!({ "ok": true }));
        let full = json!({ "app": "chrome", "args": ["https://www.youtube.com"] });
        assert_eq!(early.adopt("open_app", &full, t + STABLE), None, "not the same command");
        assert_eq!(early.outgrown("open_app", &full).map(|s| s.target), Some("chrome".into()));
        assert_eq!(early.outgrown("open_app", &full), None);
    }

    #[test]
    fn a_turned_sentence_cancels_and_a_later_one_starts_fresh() {
        let early = EarlyStart::default();
        let t = Instant::now();
        let ticket = say(&early, "open chrome", t).expect("armed");
        assert_eq!(say(&early, "open chrome no edge", t), None);
        assert_eq!(early.due(ticket, t + STABLE), None, "cancelled before it fired");
        assert_eq!(say(&early, "open chrome no open edge", t), None, "nothing more from this sentence");
        early.end_sentence();
        let ticket = say(&early, "open edge", t + STABLE).expect("new sentence");
        assert_eq!(early.due(ticket, t + STABLE * 2).map(|s| s.target), Some("msedge".into()));
        // the correction after it fired: the other app is not adopted as this one
        assert_eq!(early.adopt("open_app", &json!({ "app": "chrome" }), t + STABLE * 2), None);
    }

    #[test]
    fn a_changed_target_replaces_the_waiting_one_and_failures_are_retried() {
        let early = EarlyStart::default();
        let t = Instant::now();
        let first = say(&early, "open notepad", t).expect("armed");
        let second = say(&early, "open calculator", t).expect("re-armed");
        assert_eq!(early.due(first, t + STABLE), None);
        let chosen = early.due(second, t + STABLE).expect("calculator");
        early.finished(&chosen, false, Value::Null);
        assert_eq!(early.adopt("open_app", &json!({ "app": "calculator" }), t + STABLE), None, "a failure is not adopted");
        assert_eq!(early.adopt("desktop_control", &json!({ "op": "click" }), t), None);
    }
}

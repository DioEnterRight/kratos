//! May the model run the same call again in one request?
//!
//! Looking again is always allowed: the screen, a page or a file may have
//! changed. Input (keys, clicks, scrolling) may repeat once something else ran
//! or was looked at in between, or when the last time visibly did something:
//! that is how a wizard gets its second "Next". What creates or sends
//! something (a timer, a message, a launch) runs once per request. A call that
//! is not run again never reads as a success.

use crate::brain::ToolCall;
use kratos_core::tool_lane::Lane;
use kratos_core::CapabilityOutcome;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Canonical identity of a tool call (serde_json maps are ordered, so equal
/// arguments serialise identically).
pub fn call_key(call: &ToolCall) -> String {
    format!("{}|{}", call.name, call.arguments)
}

/// `(capability id, arguments)` of a model call, for the calls told apart here.
fn target(call: &ToolCall) -> (String, Value) {
    match call.name.as_str() {
        "capability" => {
            let id = call.arguments.get("id").and_then(Value::as_str).unwrap_or("").trim().to_lowercase().replace(['-', ' ', '.'], "_");
            (id, call.arguments.get("args").cloned().unwrap_or_else(|| call.arguments.clone()))
        }
        "desktop_action" => {
            let args = crate::action_args::repair(&call.arguments).unwrap_or_else(|_| json!({ "op": "act", "action": call.arguments }));
            ("desktop_control".into(), args)
        }
        other => (other.to_string(), call.arguments.clone()),
    }
}

/// The kind of raw desktop input a normalised call is ("type", "key",
/// "click", ...), if it is one.
pub fn input_kind(id: &str, args: &Value) -> Option<String> {
    if id == "ui_act" {
        return Some("ui_act".into());
    }
    if id != "desktop_control" {
        return None;
    }
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    let kind = if op == "act" { args.pointer("/action/type").and_then(Value::as_str).unwrap_or("") } else { op };
    let kind = kind.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    let input = matches!(
        kind.as_str(),
        "type"
            | "write"
            | "key"
            | "press"
            | "hotkey"
            | "shortcut"
            | "click"
            | "double_click"
            | "right_click"
            | "middle_click"
            | "scroll"
            | "drag"
            | "ui_act"
            | "do_it"
    );
    input.then_some(kind)
}

/// Moving around: safe to send as often as the model asks (Tab, arrows,
/// scrolling, the next song, one step louder).
fn moves_only(id: &str, args: &Value) -> bool {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    match input_kind(id, args).as_deref() {
        Some("scroll") => true,
        Some("key" | "press") => {
            let key = args.pointer("/action/key").or_else(|| args.get("key")).or_else(|| args.get("name")).and_then(Value::as_str);
            let key = key.unwrap_or("").to_ascii_lowercase().replace([' ', '_', '-'], "");
            matches!(
                key.as_str(),
                "tab"
                    | "up"
                    | "down"
                    | "left"
                    | "right"
                    | "arrowup"
                    | "arrowdown"
                    | "arrowleft"
                    | "arrowright"
                    | "uparrow"
                    | "downarrow"
                    | "leftarrow"
                    | "rightarrow"
                    | "pageup"
                    | "pagedown"
                    | "pgup"
                    | "pgdn"
                    | "home"
                    | "end"
                    | "backspace"
            )
        }
        Some(_) => false,
        None => match id {
            "media_controller" => matches!(op, "next" | "previous"),
            "audio_matrix" => matches!(op, "up" | "down"),
            "phone_link" => matches!(op, "scroll" | "swipe" | "back"),
            _ => false,
        },
    }
}

fn on_phone_screen(op: &str) -> bool {
    crate::engine::phone_control_op(&op.trim().to_ascii_lowercase().replace(['-', ' '], "_")).is_some()
}

/// Creates, sends or starts something: a second one is a second message,
/// timer or window.
fn once_only(id: &str, args: &Value, connector: bool) -> bool {
    connector
        || matches!(
            id,
            "open_app"
                | "quick_timer"
                | "reminder"
                | "send_message"
                | "android_bridge"
                | "youtube_video"
                | "cerebro_memory"
                | "self_learn"
                | "skill"
                | "macro_protocol"
        )
        // steps inside the phone's apps follow the screen, like clicks do
        || (id == "phone_link" && !args.get("op").and_then(Value::as_str).is_some_and(on_phone_screen))
        || args.pointer("/action/type").and_then(Value::as_str) == Some("open_app")
}

/// Whether the outcome carries proof that something on screen reacted.
fn showed_effect(out: &CapabilityOutcome) -> bool {
    out.data.pointer("/verify/status").and_then(Value::as_str) == Some("observed")
        || out.data.get("verified").and_then(Value::as_bool) == Some(true)
}

struct Ran {
    ok: bool,
    summary: String,
    /// It visibly did something.
    showed: bool,
    /// The step count right after it ran.
    step: u64,
}

/// What ran in this request so far.
#[derive(Default)]
pub struct Ledger {
    ran: HashMap<String, Ran>,
    /// Calls run so far.
    steps: u64,
}

impl Ledger {
    /// Which calls of one round run, in order. The rest get [`Self::note`].
    pub fn admit(&self, calls: &[ToolCall], lane: &dyn Fn(&ToolCall) -> Lane, connector: &dyn Fn(&ToolCall) -> bool) -> Vec<usize> {
        let mut run = Vec::new();
        // keys of this round → the round's effect and step counts when last let through
        let mut here: HashMap<String, (usize, usize)> = HashMap::new();
        let (mut steps, mut effects) = (0usize, 0usize);
        for (i, call) in calls.iter().enumerate() {
            let key = call_key(call);
            let (id, args) = target(call);
            let read = lane(call) == Lane::Read;
            let once = !read && once_only(&id, &args, connector(call));
            let allowed = match here.get(&key) {
                // a stored answer does not change inside one round; the screen does
                Some((then, _)) if read => effects > *then && id != "cerebro_memory",
                Some(_) if once => false,
                Some((_, then)) => moves_only(&id, &args) || steps > *then,
                None => match self.ran.get(&key) {
                    None => true,
                    Some(_) if read => true,
                    // nothing came of it: trying again after something else is fair
                    Some(ran) if !ran.ok => steps > 0 || self.steps > ran.step,
                    Some(_) if once => false,
                    Some(ran) => moves_only(&id, &args) || ran.showed || steps > 0 || self.steps > ran.step,
                },
            };
            if !allowed {
                continue;
            }
            run.push(i);
            steps += 1;
            effects += usize::from(!read);
            here.insert(key, (effects, steps));
        }
        run
    }

    pub fn record(&mut self, call: &ToolCall, out: &CapabilityOutcome) {
        self.steps += 1;
        let ok = out.ok || out.needs_confirmation;
        let ran = Ran { ok, summary: out.summary.clone(), showed: showed_effect(out), step: self.steps };
        self.ran.insert(call_key(call), ran);
    }

    /// The answer to a call that is not run again.
    pub fn note(&self, call: &ToolCall) -> Option<Value> {
        let ran = self.ran.get(&call_key(call))?;
        let summary = if ran.ok {
            format!(
                "Not run again. It already ran in this request: {}. If it has to happen once more, look at the screen or do the next step first.",
                ran.summary.trim_end_matches('.')
            )
        } else {
            format!(
                "Not run again. This exact call already failed in this request: {}. Change the arguments or take another route.",
                ran.summary.trim_end_matches('.')
            )
        };
        Some(json!({ "ok": false, "skipped": true, "duplicate": true, "earlier_ok": ran.ok, "summary": summary }))
    }
}

/// Tells results apart for the "nothing moves any more" check: the same
/// element list read twice is not news, however long the read took.
#[derive(Default)]
pub struct News {
    seen: HashSet<String>,
}

impl News {
    /// Whether this tool result worked and showed something new.
    pub fn is_new(&mut self, result: &str) -> bool {
        let Ok(mut v) = serde_json::from_str::<Value>(result) else { return false };
        if v["ok"] != true || v["skipped"] == true {
            return false;
        }
        // a step that visibly changed the screen is progress each time
        if v.pointer("/data/verify/status").and_then(Value::as_str) == Some("observed") {
            return true;
        }
        if v.pointer("/data/elements").is_some() {
            v["summary"] = Value::Null;
        }
        if let Some(data) = v.get_mut("data").and_then(Value::as_object_mut) {
            for clock in ["ms", "walk_ms", "verify_ms", "seq", "elapsed_ms"] {
                data.remove(clock);
            }
        }
        self.seen.insert(v.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall { id: "c".into(), name: name.into(), arguments }
    }

    fn cap(id: &str, args: Value) -> ToolCall {
        call("capability", json!({ "id": id, "args": args }))
    }

    fn lane(c: &ToolCall) -> Lane {
        kratos_core::tool_lane::lane(&c.name, &c.arguments)
    }

    /// Runs one round and records it; returns which calls ran.
    fn round(ledger: &mut Ledger, calls: &[ToolCall], out: &CapabilityOutcome) -> Vec<usize> {
        let run = ledger.admit(calls, &lane, &|_| false);
        for &i in &run {
            ledger.record(&calls[i], out);
        }
        run
    }

    /// Steps inside the phone's apps follow its screen; what the phone does
    /// once (a timer, a call, an app) stays once.
    #[test]
    fn steps_on_the_phone_screen_may_repeat_and_the_rest_may_not() {
        let mut ledger = Ledger::default();
        let phone = |args: Value| cap("phone_link", args);
        let runs = |ledger: &Ledger, c: &ToolCall| ledger.admit(std::slice::from_ref(c), &lane, &|_| false).len();
        let done = |status: &str| CapabilityOutcome::with_data("ok", json!({ "verify": { "status": status } }));
        let next = phone(json!({ "op": "tap", "text": "Next" }));
        ledger.record(&next, &done("observed"));
        assert_eq!(runs(&ledger, &next), 1, "the page moved on: the second Next is another one");
        ledger.record(&next, &done("uncertain"));
        assert_eq!(runs(&ledger, &next), 0, "nothing moved: look first");
        ledger.record(&phone(json!({ "op": "screen" })), &done("observed"));
        assert_eq!(runs(&ledger, &next), 1);
        for args in [json!({ "op": "scroll", "direction": "down" }), json!({ "op": "back" })] {
            let step = phone(args);
            ledger.record(&step, &done("uncertain"));
            assert_eq!(runs(&ledger, &step), 1, "{}", step.arguments);
        }
        let timer = phone(json!({ "op": "timer", "seconds": 60 }));
        ledger.record(&timer, &done("observed"));
        ledger.record(&phone(json!({ "op": "screen" })), &done("observed"));
        assert_eq!(runs(&ledger, &timer), 0);
    }

    #[test]
    fn a_wizard_gets_its_second_look_and_its_second_next() {
        let (look, next) = (call("ui_snapshot", json!({})), call("ui_act", json!({ "name": "Next" })));
        let mut ledger = Ledger::default();
        let ok = CapabilityOutcome::ok("Clicked.");
        for step in 0..3 {
            assert_eq!(round(&mut ledger, std::slice::from_ref(&look), &ok), [0], "look {step}");
            assert_eq!(round(&mut ledger, std::slice::from_ref(&next), &ok), [0], "click {step}");
        }
        // blind, with no proof the last one did anything: not again
        assert!(round(&mut ledger, std::slice::from_ref(&next), &ok).is_empty());
        let note = ledger.note(&next).unwrap();
        assert_eq!((note["ok"].as_bool(), note["skipped"].as_bool()), (Some(false), Some(true)));
        // looking and clicking in one round
        assert_eq!(round(&mut ledger, &[look.clone(), next.clone(), look], &ok), [0, 1, 2]);
        // proof that the last click changed the screen is enough
        let seen = CapabilityOutcome::with_data("Clicked. Checked: the window changed.", json!({ "verify": { "status": "observed" } }));
        ledger.record(&next, &seen);
        assert_eq!(round(&mut ledger, std::slice::from_ref(&next), &ok), [0]);
        // but the same click twice in one round is one click
        assert_eq!(round(&mut ledger, &[call("ui_snapshot", json!({})), next.clone(), next], &ok), [0, 1]);
    }

    #[test]
    fn two_people_get_the_same_word_and_tab_can_be_pressed_twice() {
        let key = |k: &str| call("desktop_action", json!({ "action": { "type": "key", "key": k } }));
        let typed = |t: &str| call("desktop_action", json!({ "action": { "type": "type", "text": t } }));
        let ok = CapabilityOutcome::ok("Done.");
        let mut ledger = Ledger::default();
        let chat = [typed("Rahul"), key("enter"), typed("hi"), key("enter"), typed("Priya"), key("enter"), typed("hi"), key("enter")];
        assert_eq!(round(&mut ledger, &chat, &ok).len(), 8);
        assert_eq!(round(&mut Ledger::default(), &[key("tab"), key("Tab"), key("tab")], &ok).len(), 3);
        assert_eq!(round(&mut Ledger::default(), &[key("enter"), key("enter")], &ok), [0]);
        let skip = cap("media_controller", json!({ "op": "next" }));
        assert_eq!(round(&mut Ledger::default(), &[skip.clone(), skip], &ok).len(), 2);
    }

    #[test]
    fn what_creates_or_sends_happens_once_per_request() {
        let ok = CapabilityOutcome::ok("Sent.");
        let look = call("ui_snapshot", json!({}));
        for once in [
            cap("quick_timer", json!({ "op": "start", "seconds": 600 })),
            cap("send_message", json!({ "op": "telegram", "text": "hi" })),
            cap("open_app", json!({ "op": "open", "app": "chrome" })),
            call("desktop_action", json!({ "action": { "type": "open_app", "app": "chrome" } })),
        ] {
            let mut ledger = Ledger::default();
            assert_eq!(round(&mut ledger, std::slice::from_ref(&once), &ok), [0]);
            assert_eq!(round(&mut ledger, &[look.clone(), once.clone(), once.clone()], &ok), [0], "{once:?}");
            // a failed one may be tried again once something else happened
            let mut ledger = Ledger::default();
            round(&mut ledger, std::slice::from_ref(&once), &CapabilityOutcome::error("no network"));
            assert!(round(&mut ledger, std::slice::from_ref(&once), &ok).is_empty());
            assert_eq!(round(&mut ledger, &[look.clone(), once], &ok), [0, 1]);
        }
    }

    #[test]
    fn the_same_screen_read_twice_is_not_news() {
        let mut news = News::default();
        let look = |ms: f64, el: &str| {
            json!({ "ok": true, "summary": format!("read in {ms} ms"), "data": { "elements": el, "ms": ms, "seq": ms } }).to_string()
        };
        assert!(news.is_new(&look(1.0, "1 button Next")));
        assert!(!news.is_new(&look(2.0, "1 button Next")));
        assert!(news.is_new(&look(3.0, "1 button Finish")));
        let click = json!({ "ok": true, "summary": "Clicked.", "data": { "verify": { "status": "observed" } } }).to_string();
        assert!(news.is_new(&click) && news.is_new(&click));
        assert!(!news.is_new(&json!({ "ok": false, "skipped": true, "summary": "x" }).to_string()));
    }
}

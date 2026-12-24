//! What a task started from a paired phone may never do.
//!
//! Every capability call passes [`refusal`] while the calling thread carries
//! [`kratos_core::autopilot::Origin::Phone`], whether it came from a plain
//! phrase or from a model's tool call. It covers what the confirmation gate
//! cannot: settings, saying "go ahead" for the person at the PC, work that
//! would run later under another origin, and the two switches for looking at
//! the screen and the clipboard.

use serde_json::Value;

use super::Args;

pub(crate) const APPROVE_ON_PC: &str = "Approve this on the PC.";
const SETTINGS: &str = "A phone cannot change my settings. Do this on the PC.";
const SENSORS: &str = "A phone cannot use this PC's camera or microphone. Do this on the PC.";
const TYPING: &str = "A phone cannot type on this PC. Do this on the PC.";
const LATER: &str = "A phone cannot set up work that runs later. Do this on the PC.";
const NO_SCREEN: &str = "Phones may not see this screen. Allow it on the PC.";
const NO_CLIPBOARD: &str = "Phones may not use this clipboard. Allow it on the PC.";

/// A drawing request that looks for something on the screen by its name.
fn finds_by_name(args: &Value) -> bool {
    match args {
        Value::Array(shapes) => shapes.iter().any(finds_by_name),
        Value::String(json) => serde_json::from_str::<Value>(json).is_ok_and(|v| !v.is_string() && finds_by_name(&v)),
        Value::Object(spec) => {
            ["target", "element", "name"].iter().any(|k| spec.get(*k).and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()))
                || spec.get("shapes").is_some_and(finds_by_name)
        }
        _ => false,
    }
}

/// Why a phone may not make this call, `None` when it may.
pub(crate) fn refusal(id: &str, args: &Value, screen: bool, clipboard: bool) -> Option<&'static str> {
    let a = Args(args);
    // read exactly as the engine will: ids are trimmed there, and `desktop_control` without an op acts
    let id = id.trim();
    let op = a.op(if id == "desktop_control" { "act" } else { "" });
    let op = op.as_str();
    let reads_screen = match id {
        "screen_processor" => true,
        "desktop_control" => {
            let pointed = || a.str("title").is_some_and(|t| matches!(t.trim().to_lowercase().as_str(), "this" | "that"));
            // a miss by `ui_act` names what is on screen, so it reads the screen too; so do a
            // drawing around a named element and "this", which says what the pointer is on
            matches!(
                op,
                "ui_snapshot"
                    | "ui_tree"
                    | "ui_dump"
                    | "ui_act"
                    | "ui_click"
                    | "ui_show"
                    | "show"
                    | "point"
                    | "app_actions"
                    | "app_list"
                    | "apps"
                    | "windows"
                    | "list"
                    | "this"
            ) || (matches!(op, "draw" | "annotate" | "sketch") && finds_by_name(args))
                || (matches!(op, "focus" | "minimize" | "maximize" | "restore" | "close") && pointed())
        }
        // names the window in front
        "chronos_predictive" => matches!(op, "" | "status" | "context"),
        "web_autopilot" | "browser_control" | "omni_telepathy" => matches!(op, "screenshot" | "capture" | "screen"),
        _ => false,
    };
    let senses = match id {
        "gesture_control" => op != "none",
        "biometric_sentinel" => true,
        "sentry_protocol" => !matches!(op, "" | "status" | "disarm" | "stop"),
        "meeting_scribe" => op == "record",
        _ => false,
    };
    if senses {
        return Some(SENSORS);
    }
    if reads_screen && !screen {
        return Some(NO_SCREEN);
    }
    // the kind of raw input step, for `desktop_control {op: act}`
    let step = if id == "desktop_control" && op == "act" {
        let action = match args.get("action") {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
            Some(v @ Value::Object(_)) => v.clone(),
            _ => args.clone(),
        };
        action.get("type").and_then(Value::as_str).unwrap_or_default().to_string()
    } else {
        String::new()
    };
    // typing runs anything (a terminal, the Run box), whichever way the keys get there
    let types = id == "desktop_control"
        && (matches!(op, "type" | "write" | "key" | "press" | "hotkey" | "shortcut" | "app_type")
            || matches!(step.as_str(), "type" | "key" | "hotkey")
            || (matches!(op, "ui_act" | "ui_click") && (a.raw_str("text").is_some() || a.raw_str("value").is_some())));
    if types {
        return Some(TYPING);
    }
    let uses_clipboard = id == "clipboard_control"
        || matches!(step.as_str(), "clipboard_read" | "clipboard_write")
        // with no text of its own it sends this PC's clipboard to the phone
        || (id == "phone_link" && matches!(op, "clip_set" | "clipboard_set" | "send_clipboard") && a.raw_str("text").is_none());
    if uses_clipboard && !clipboard {
        return Some(NO_CLIPBOARD);
    }
    match id {
        "kratos_settings" if !matches!(op, "" | "get" | "list" | "show" | "read") || a.raw_str("key").is_some() => Some(SETTINGS),
        "voice_matrix" if matches!(op, "preset" | "set_preset") => Some(SETTINGS),
        "cerebro_memory" if matches!(op, "mode" | "off_record" | "off_the_record") => Some(SETTINGS),
        "proactive" if matches!(op, "alert" | "dnd" | "do_not_disturb" | "quiet" | "watch" | "heartbeat") => Some(SETTINGS),
        "connectors"
            if !matches!(
                op,
                "" | "status"
                    | "list"
                    | "catalog"
                    | "tools"
                    | "call"
                    | "run"
                    | "invoke"
                    | "resources"
                    | "inbox"
                    | "mail"
                    | "new_mail"
                    | "unread"
                    | "agenda"
                    | "calendar"
                    | "schedule"
                    | "today"
                    | "more"
                    | "next"
                    | "page"
            ) =>
        {
            Some(SETTINGS)
        }
        // "do it" is the person at the PC accepting a step shown on their screen
        "desktop_control" if matches!(op, "do_it" | "do_shown") => Some(APPROVE_ON_PC),
        "desktop_control" if op.starts_with("ui_connector") && !matches!(op, "ui_connector_list") => Some(SETTINGS),
        "desktop_control" if matches!(op, "learn_app" | "learn") => Some(SETTINGS),
        "self_evolution" if matches!(op, "create" | "evolve" | "delete" | "remove") => Some(LATER),
        "macro_protocol" if op == "plan_resolve" => Some(APPROVE_ON_PC),
        "macro_protocol"
            if !matches!(
                op,
                "" | "list"
                    | "ls"
                    | "show"
                    | "get"
                    | "run"
                    | "play"
                    | "replay"
                    | "execute"
                    | "routines"
                    | "routine_list"
                    | "routine_ls"
                    | "plans"
                    | "plan_list"
                    | "plan_ls"
                    | "plan_status"
                    | "plan_show"
                    | "plan_get"
                    | "plan_cancel"
                    | "plan_stop"
                    | "plan_delete"
                    | "skill"
                    | "skill_run"
                    | "skills"
                    | "skill_list"
                    | "skill_show"
                    // undoing asks with a card on the PC, the others only read
                    | "rewind"
                    | "changes"
                    | "receipt"
                    | "playbooks"
            ) =>
        {
            Some(LATER)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(id: &str, args: Value) -> Option<&'static str> {
        refusal(id, &args, false, false)
    }

    #[test]
    fn a_phone_cannot_change_settings_say_go_ahead_or_leave_work_behind() {
        for (id, args) in [
            ("kratos_settings", json!({"op": "set", "key": "autopilot", "value": "on"})),
            ("kratos_settings", json!({"op": "toggle", "key": "voice_lock"})),
            ("kratos_settings", json!({"key": "autopilot", "value": "on"})),
            ("connectors", json!({"op": "enable", "id": "github"})),
            ("connectors", json!({"op": "disconnect", "id": "github"})),
            ("cerebro_memory", json!({"op": "mode", "mode": "full"})),
            ("proactive", json!({"op": "dnd", "on": false})),
            ("voice_matrix", json!({"op": "set_preset", "preset": "calm"})),
            ("desktop_control", json!({"op": "do_it"})),
            ("desktop_control", json!({"op": "ui_connector_enable", "app": "x"})),
            ("self_evolution", json!({"op": "create", "name": "x"})),
            ("macro_protocol", json!({"op": "plan_resolve", "id": "1", "step": "a", "as": "done"})),
            ("macro_protocol", json!({"op": "plan_create", "goal": "x"})),
            ("macro_protocol", json!({"op": "routine_add", "name": "x"})),
            ("macro_protocol", json!({"op": "routine_run", "name": "x"})),
            ("macro_protocol", json!({"op": "record", "name": "x"})),
            ("macro_protocol", json!({"op": "skill_teach", "name": "x"})),
            ("desktop_control", json!({"op": "type", "text": "x"})),
            ("desktop_control", json!({"op": "key", "key": "enter"})),
            ("desktop_control", json!({"op": "hotkey", "keys": ["win", "r"]})),
            ("desktop_control", json!({"op": "app_type", "text": "x"})),
            ("desktop_control", json!({"op": "act", "action": {"type": "type", "text": "x"}})),
            ("desktop_control", json!({"op": "act", "type": "hotkey"})),
            ("desktop_control", json!({"type": "type", "text": "x"})),
            ("desktop_control", json!({"action": {"type": "key", "key": "enter"}})),
            ("desktop_control", json!({"op": "ui_act", "name": "Address", "value": "x"})),
            ("desktop_control", json!({"op": "ui_act", "name": "Play", "action": "invoke"})),
            ("desktop_control", json!({"op": "windows"})),
            ("gesture_control", json!({})),
            ("biometric_sentinel", json!({"op": "capture"})),
            ("sentry_protocol", json!({"op": "arm"})),
            ("meeting_scribe", json!({"op": "record"})),
        ] {
            assert!(said(id, args.clone()).is_some(), "{id} {args}");
        }
        for (id, args) in [
            ("kratos_settings", json!({"op": "get"})),
            ("connectors", json!({"op": "call", "tool": "github__list"})),
            ("macro_protocol", json!({"op": "plan_cancel", "id": "1"})),
            ("macro_protocol", json!({"op": "run", "name": "x"})),
            ("macro_protocol", json!({"op": "rewind"})),
            ("macro_protocol", json!({"op": "receipt"})),
            ("macro_protocol", json!({"op": "plan_show", "id": "1"})),
            ("connectors", json!({"op": "more", "page": "p1"})),
            ("chronos_predictive", json!({"op": "history"})),
            ("desktop_control", json!({"op": "draw", "shape": "circle", "x": 1, "y": 1, "radius": 9})),
            ("desktop_control", json!({"op": "minimize", "title": "Notepad"})),
            ("system_monitor", json!({"op": "snapshot"})),
            ("open_app", json!({"name": "notepad"})),
            ("phone_link", json!({"op": "clip_set", "text": "hello"})),
            ("desktop_control", json!({"op": "click", "x": 1, "y": 1})),
            ("sentry_protocol", json!({"op": "disarm"})),
            ("meeting_scribe", json!({"op": "note", "text": "x"})),
        ] {
            assert_eq!(said(id, args.clone()), None, "{id} {args}");
        }
    }

    #[test]
    fn screen_and_clipboard_follow_their_switches() {
        let screen = [
            ("screen_processor", json!({"op": "describe"})),
            (" screen_processor ", json!({"op": "describe"})),
            ("desktop_control", json!({"op": "ui_snapshot"})),
            ("desktop_control", json!({"op": "this", "verb": "what"})),
            ("desktop_control", json!({"op": "minimize", "title": "This"})),
            ("desktop_control", json!({"op": "draw", "shape": "circle", "target": "Inbox"})),
            ("desktop_control", json!({"op": "draw", "shapes": [{"shape": "box", "x": 1, "y": 1}, {"shape": "arrow", "name": "Inbox"}]})),
            ("desktop_control", json!({"op": "sketch", "shapes": "[{\"shape\": \"box\", \"element\": \"Inbox\"}]"})),
            ("chronos_predictive", json!({})),
        ];
        let clip = [
            ("clipboard_control", json!({"op": "read"})),
            ("clipboard_control ", json!({"op": "read"})),
            ("phone_link", json!({"op": "clip_set"})),
            ("phone_link", json!({"op": "clipboard_set"})),
            ("phone_link", json!({"op": "send_clipboard"})),
            ("desktop_control", json!({"type": "clipboard_read"})),
            ("desktop_control", json!({"action": {"type": "clipboard_write", "text": "x"}})),
            ("desktop_control", json!({"op": "act", "action": {"type": "clipboard_read"}})),
        ];
        for (id, args) in &screen {
            assert_eq!(refusal(id, args, false, true), Some(NO_SCREEN), "{id}");
            assert_eq!(refusal(id, args, true, false), None, "{id}");
        }
        for (id, args) in &clip {
            assert_eq!(refusal(id, args, true, false), Some(NO_CLIPBOARD), "{id}");
            assert_eq!(refusal(id, args, false, true), None, "{id}");
        }
    }
}

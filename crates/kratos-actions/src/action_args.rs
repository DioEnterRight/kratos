//! One desktop action the way models really send it.
//!
//! The action type behind `desktop_action` is strict: a scroll without `x`, a
//! shortcut as "ctrl+s" or `{"action": "click", "x": 4}` used to fail in a few
//! milliseconds, and a voice model answered each failure with the next guess.
//! [`repair`] reads every usual spelling and returns the arguments
//! `desktop_control` runs; what cannot be read comes back as one sentence with
//! a correct example.

use kratos_core::types::Action;
use serde_json::{json, Map, Value};

/// The fields that carry the kind of action.
const KIND_FIELDS: &[&str] = &["type", "action", "kind", "op", "operation"];

/// The tool parameters of `desktop_action`: flat and typed, so every model
/// knows which fields exist.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": { "type": "string", "enum": KINDS, "description": "What to do" },
            "x": { "type": "integer", "description": "Physical screen pixel, for click, double_click, right_click, move, scroll, drag. Leave x and y out to use the pointer's place" },
            "y": { "type": "integer" },
            "to_x": { "type": "integer", "description": "drag: where to let go" },
            "to_y": { "type": "integer" },
            "text": { "type": "string", "description": "type, clipboard_write: the text" },
            "keys": { "type": "string", "description": "key, hotkey: one key or a shortcut, e.g. enter, tab, down, ctrl+l, alt+tab, win+d" },
            "direction": { "type": "string", "enum": ["up", "down", "left", "right"], "description": "scroll" },
            "amount": { "type": "integer", "description": "scroll: wheel notches, default 5" },
            "title": { "type": "string", "description": "focus_window, minimize_window, maximize_window, close_window, tile_window: part of the window title or the app name" },
            "zone": { "type": "string", "enum": ["left", "right", "top", "bottom", "center", "top_left", "top_right", "bottom_left", "bottom_right"], "description": "tile_window" },
            "app": { "type": "string", "description": "open_app: the app" },
            "ms": { "type": "integer", "description": "wait: milliseconds, at most 15000" },
            "media": { "type": "string", "enum": ["play_pause", "next", "previous", "stop"], "description": "media: which key" }
        },
        "required": ["type"]
    })
}

const KINDS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "move",
    "scroll",
    "drag",
    "type",
    "key",
    "hotkey",
    "wait",
    "focus_window",
    "minimize_window",
    "maximize_window",
    "close_window",
    "tile_window",
    "open_app",
    "clipboard_write",
    "media",
];

fn snake(text: &str) -> String {
    text.trim().to_ascii_lowercase().replace(['-', ' '], "_")
}

/// The canonical kind for a name a model used.
fn kind_of(name: &str) -> Option<&'static str> {
    let name = snake(name);
    let known = match name.as_str() {
        "left_click" | "tap" | "mouse_click" | "click_at" | "single_click" => "click",
        "doubleclick" | "dblclick" | "double_tap" => "double_click",
        "rightclick" | "context_click" | "context_menu" => "right_click",
        "mouse_move" | "move_mouse" | "move_to" | "hover" | "pointer_move" => "move",
        "scroll_down" | "scroll_up" | "scroll_left" | "scroll_right" | "wheel" | "mouse_wheel" => "scroll",
        "drag_and_drop" | "drag_to" | "left_click_drag" => "drag",
        "write" | "type_text" | "input" | "input_text" | "enter_text" | "keyboard_type" | "text" => "type",
        "press" | "press_key" | "key_press" | "keypress" | "keyboard" | "send_key" | "send_keys" | "keys" => "key",
        "shortcut" | "hot_key" | "key_combo" | "key_combination" | "combo" | "press_keys" => "hotkey",
        "sleep" | "pause" | "delay" => "wait",
        "focus" | "activate" | "activate_window" | "switch_to" | "switch_window" | "bring_to_front" => "focus_window",
        "minimize" | "minimise" | "minimise_window" => "minimize_window",
        "maximize" | "maximise" | "maximise_window" => "maximize_window",
        "close" => "close_window",
        "tile" | "snap" | "snap_window" => "tile_window",
        "open" | "launch" | "launch_app" | "start" | "start_app" | "run_app" => "open_app",
        "copy_text" | "set_clipboard" | "write_clipboard" => "clipboard_write",
        "media_key" | "play_pause" | "next" | "previous" => "media",
        other => return KINDS.iter().find(|k| **k == other).copied(),
    };
    Some(known)
}

fn number(v: &Value) -> Option<i64> {
    let n = v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().trim_end_matches("px").trim().parse().ok()))?;
    (n.is_finite() && n.abs() < 1e9).then(|| n.round() as i64)
}

fn text(map: &Map<String, Value>, names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| match map.get(*n)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn num(map: &Map<String, Value>, names: &[&str]) -> Option<i64> {
    names.iter().find_map(|n| map.get(*n).and_then(number))
}

/// `x`/`y` from numbers, numeric text, `[x, y]` or `{x, y}`.
fn point(map: &Map<String, Value>, x: &[&str], y: &[&str], pair: &[&str]) -> Option<(i64, i64)> {
    if let (Some(x), Some(y)) = (num(map, x), num(map, y)) {
        return Some((x, y));
    }
    pair.iter().find_map(|name| match map.get(*name)? {
        Value::Array(v) if v.len() == 2 => Some((number(&v[0])?, number(&v[1])?)),
        Value::Object(o) => Some((number(o.get("x")?)?, number(o.get("y")?)?)),
        _ => None,
    })
}

/// "ctrl+s", "ctrl, s" or `["ctrl", "s"]` as single keys. "+" alone is the key.
fn keys(map: &Map<String, Value>) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for name in ["keys", "key", "combo", "shortcut", "hotkey", "name", "text", "value"] {
        match map.get(name) {
            Some(Value::String(s)) => parts.push(s.clone()),
            Some(Value::Array(list)) => parts.extend(list.iter().filter_map(|v| v.as_str().map(str::to_string))),
            _ => continue,
        }
        break;
    }
    parts
        .iter()
        .flat_map(|p| {
            let p = p.trim();
            match p {
                "+" | "," => vec![p.to_string()],
                _ => p.split(['+', ',']).map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect(),
            }
        })
        .collect()
}

/// What to send instead, by kind.
fn example(kind: &str) -> &'static str {
    match kind {
        "type" => r#"{"type":"type","text":"hello"}"#,
        "key" | "hotkey" => r#"{"type":"hotkey","keys":"ctrl+l"}"#,
        "drag" => r#"{"type":"drag","x":100,"y":200,"to_x":400,"to_y":200}"#,
        "move" => r#"{"type":"move","x":640,"y":360}"#,
        "focus_window" | "minimize_window" | "maximize_window" | "close_window" | "tile_window" => {
            r#"{"type":"focus_window","title":"Chrome"}"#
        }
        "open_app" => r#"{"type":"open_app","app":"notepad"}"#,
        "clipboard_write" => r#"{"type":"clipboard_write","text":"hello"}"#,
        "media" => r#"{"type":"media","media":"play_pause"}"#,
        _ => r#"{"type":"click","x":640,"y":360}"#,
    }
}

fn missing(kind: &str, what: &str) -> String {
    format!("Nothing ran: {kind} needs {what}. Example: {}", example(kind))
}

/// Unwrap `{"action": {...}}`, `{"action": "{...}"}` and `{"action": "click", ...}`.
fn fields(raw: &Value) -> Result<Map<String, Value>, String> {
    let mut value = raw.clone();
    for _ in 0..3 {
        value = match value {
            Value::String(s) => match serde_json::from_str::<Value>(s.trim()) {
                Ok(v @ Value::Object(_)) => v,
                _ if kind_of(&s).is_some() => json!({ "type": s }),
                _ => return Err(format!("Nothing ran: the action is not a JSON object. Example: {}", example("click"))),
            },
            Value::Object(mut map) => {
                let inner = match map.get("action") {
                    Some(v @ Value::Object(_)) => Some(v.clone()),
                    Some(Value::String(s)) if s.trim_start().starts_with('{') => Some(Value::String(s.clone())),
                    _ => None,
                };
                match inner {
                    // a flat twin of a field stays when the inner object lacks it
                    Some(inner) => {
                        map.remove("action");
                        let mut inner = fields(&inner)?;
                        for (k, v) in map {
                            inner.entry(k).or_insert(v);
                        }
                        return Ok(inner);
                    }
                    None => return Ok(map),
                }
            }
            _ => return Err(format!("Nothing ran: the action is empty. Example: {}", example("click"))),
        };
    }
    Err(format!("Nothing ran: the action is nested too deep. Example: {}", example("click")))
}

/// The kind, from its field or from the fields that are there.
fn kind(map: &Map<String, Value>) -> Result<&'static str, String> {
    let mut named = None;
    for field in KIND_FIELDS {
        if let Some(name) = map.get(*field).and_then(Value::as_str).filter(|n| !matches!(n.trim(), "" | "act")) {
            if let Some(kind) = kind_of(name) {
                return Ok(kind);
            }
            named.get_or_insert(name);
        }
    }
    if let Some(name) = named {
        let name: String = name.chars().take(40).collect();
        return Err(format!("Nothing ran: there is no desktop action `{name}`. Use one of: {}", KINDS.join(", ")));
    }
    let has = |k: &str| map.get(k).is_some_and(|v| !v.is_null());
    if has("text") {
        Ok("type")
    } else if has("keys") || has("key") {
        Ok("hotkey")
    } else if has("app") {
        Ok("open_app")
    } else if has("to_x") {
        Ok("drag")
    } else if has("direction") || has("dy") {
        Ok("scroll")
    } else if has("x") && has("y") {
        Ok("click")
    } else {
        Err(format!("Nothing ran: `type` says what to do ({}). Example: {}", KINDS.join(", "), example("click")))
    }
}

/// The `desktop_control` arguments for `raw`, or what is missing.
pub fn repair(raw: &Value) -> Result<Value, String> {
    // already right: nothing is touched
    let inner = raw.get("action").filter(|v| v.is_object()).unwrap_or(raw);
    if let Ok(action) = serde_json::from_value::<Action>(inner.clone()) {
        // a shortcut written as one key ("ctrl+s") is still split
        let split = match (&action, inner.as_object()) {
            (Action::Key { .. } | Action::Hotkey { .. }, Some(map)) => keys(map),
            _ => Vec::new(),
        };
        return Ok(match split.as_slice() {
            [] | [_] => json!({ "op": "act", "action": inner }),
            many => json!({ "op": "act", "action": { "type": "hotkey", "keys": many } }),
        });
    }
    let map = fields(raw)?;
    if serde_json::from_value::<Action>(Value::Object(map.clone())).is_ok() {
        return Ok(json!({ "op": "act", "action": map }));
    }
    let kind = kind(&map)?;
    let act = |action: Value| Ok(json!({ "op": "act", "action": action }));
    let at = || {
        point(
            &map,
            &["x", "from_x", "start_x"],
            &["y", "from_y", "start_y"],
            &["position", "point", "coordinate", "coordinates", "at", "from"],
        )
    };
    match kind {
        "click" | "double_click" | "right_click" => {
            let named = map.get("button").and_then(Value::as_str).map(snake);
            let button = match named.as_deref() {
                Some("right" | "middle") if kind == "click" => named.clone().unwrap_or_default(),
                _ if kind == "right_click" => "right".into(),
                _ => "left".to_string(),
            };
            match at() {
                Some((x, y)) => {
                    let ty = if kind == "double_click" { "double_click" } else { "click" };
                    act(json!({ "type": ty, "x": x, "y": y, "button": button }))
                }
                None if map.contains_key("x") || map.contains_key("y") => Err(missing(kind, "both x and y")),
                // where the pointer is
                None => Ok(json!({ "op": kind, "button": button })),
            }
        }
        "move" => at().map_or_else(|| Err(missing(kind, "x and y")), |(x, y)| act(json!({ "type": "move", "x": x, "y": y }))),
        "scroll" => {
            let (x, y) = at().unwrap_or((0, 0));
            let said = map.get("direction").and_then(Value::as_str).map(snake);
            let named = KIND_FIELDS.iter().find_map(|f| map.get(*f)?.as_str().map(snake)?.strip_prefix("scroll_").map(str::to_string));
            let direction = said.or(named).unwrap_or_else(|| "down".into());
            let step = num(&map, &["amount", "notches", "clicks"]).unwrap_or(5).abs().clamp(1, 50) * 120;
            let (dx, dy) = match (num(&map, &["dx", "scroll_x"]), num(&map, &["dy", "scroll_y"])) {
                (None, None) => match direction.as_str() {
                    "up" => (0, step),
                    "left" => (-step, 0),
                    "right" => (step, 0),
                    _ => (0, -step),
                },
                (dx, dy) => (dx.unwrap_or(0), dy.unwrap_or(0)),
            };
            act(json!({ "type": "scroll", "x": x, "y": y, "dx": dx, "dy": dy }))
        }
        "drag" => {
            let to = point(&map, &["to_x", "end_x", "x2"], &["to_y", "end_y", "y2"], &["to", "end", "end_coordinate"]);
            let from = at().or_else(|| point(&map, &["x1"], &["y1"], &["start", "start_coordinate"]));
            let (Some((fx, fy)), Some((tx, ty))) = (from, to) else { return Err(missing(kind, "x, y, to_x and to_y")) };
            act(json!({ "type": "drag", "from_x": fx, "from_y": fy, "to_x": tx, "to_y": ty }))
        }
        "type" => match text(&map, &["text", "value", "content", "string", "input"]) {
            Some(text) => act(json!({ "type": "type", "text": text })),
            None => Err(missing(kind, "text")),
        },
        "key" | "hotkey" => {
            let keys = keys(&map);
            match keys.as_slice() {
                [] => Err(missing(kind, "keys")),
                [one] => act(json!({ "type": "key", "key": one })),
                many => act(json!({ "type": "hotkey", "keys": many })),
            }
        }
        "wait" => {
            let ms = num(&map, &["ms", "duration_ms", "milliseconds"])
                .or_else(|| map.get("seconds").or_else(|| map.get("duration")).and_then(Value::as_f64).map(|s| (s * 1000.0) as i64))
                .unwrap_or(1_000);
            act(json!({ "type": "wait", "ms": ms.clamp(0, 15_000) }))
        }
        "focus_window" | "minimize_window" | "maximize_window" | "close_window" | "tile_window" => {
            let Some(title) = text(&map, &["title", "window", "app", "name", "target", "query"]) else {
                return Err(missing(kind, "the window title"));
            };
            let mut action = json!({ "type": kind, "title": title });
            if kind == "tile_window" {
                let zone = text(&map, &["zone", "position", "side"]).map(|z| snake(&z)).unwrap_or_else(|| "left".into());
                action["zone"] = json!(if matches!(zone.as_str(), "centre" | "middle") { "center" } else { &zone });
            }
            act(action)
        }
        "open_app" => match text(&map, &["app", "name", "title", "target", "path", "query"]) {
            Some(app) => {
                let args: Vec<&str> = map.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                act(json!({ "type": "open_app", "app": app, "args": args }))
            }
            None => Err(missing(kind, "the app")),
        },
        "clipboard_write" => match text(&map, &["text", "value", "content"]) {
            Some(text) => act(json!({ "type": "clipboard_write", "text": text })),
            None => Err(missing(kind, "text")),
        },
        "media" => {
            let named = KIND_FIELDS.iter().find_map(|f| map.get(*f)?.as_str().map(snake).filter(|n| n != "media" && n != "media_key"));
            let said = text(&map, &["media", "command", "key"]).map(|m| snake(&m)).or(named);
            let action = json!({ "type": "media", "action": said.unwrap_or_else(|| "play_pause".into()) });
            match serde_json::from_value::<Action>(action.clone()) {
                Ok(_) => act(action),
                Err(_) => Err(missing(kind, "play_pause, next, previous or stop")),
            }
        }
        _ => Err(missing(kind, "its fields")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(raw: Value) -> Value {
        let args = repair(&raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        if args["op"] == "act" {
            serde_json::from_value::<Action>(args["action"].clone()).unwrap_or_else(|e| panic!("{raw} -> {args}: {e}"));
        }
        args["action"].clone()
    }

    #[test]
    fn the_usual_spellings_all_run() {
        let click = json!({ "type": "click", "x": 40, "y": 50, "button": "left" });
        for raw in [
            json!({ "type": "click", "x": 40, "y": 50 }),
            json!({ "action": "click", "x": 40, "y": 50 }),
            json!({ "action": "{\"type\":\"left_click\",\"x\":\"40\",\"y\":50.2}" }),
            json!({ "action": { "type": "click", "coordinate": [40, 50] } }),
            json!({ "action": { "action": "click", "position": { "x": 40, "y": 50 } } }),
            json!({ "action": { "type": "click" }, "x": 40, "y": 50 }),
            json!({ "x": 40, "y": 50 }),
        ] {
            let got = act(raw.clone());
            assert_eq!((&got["type"], &got["x"], &got["y"]), (&click["type"], &click["x"], &click["y"]), "{raw}");
        }
        assert_eq!(act(json!({ "type": "right_click", "x": 1, "y": 2 }))["button"], "right");
        for raw in [
            json!({ "type": "hotkey", "keys": "ctrl+s" }),
            json!({ "type": "hotkey", "keys": ["ctrl", "s"] }),
            json!({ "type": "key", "key": "ctrl+s" }),
            json!({ "type": "press", "keys": "ctrl, s" }),
            json!({ "keys": ["ctrl+s"] }),
        ] {
            assert_eq!(act(raw.clone()), json!({ "type": "hotkey", "keys": ["ctrl", "s"] }), "{raw}");
        }
        assert_eq!(act(json!({ "type": "hotkey", "keys": "enter" })), json!({ "type": "key", "key": "enter" }));
        assert_eq!(act(json!({ "type": "key", "key": "+" })), json!({ "type": "key", "key": "+" }));
        assert_eq!(act(json!({ "action": "write", "text": "a, b" }))["text"], "a, b");
        assert_eq!(act(json!({ "type": "focus", "app": "Chrome" })), json!({ "type": "focus_window", "title": "Chrome" }));
        assert_eq!(act(json!({ "type": "launch", "name": "notepad" }))["app"], "notepad");
        assert_eq!(act(json!({ "type": "wait", "seconds": 1.5 }))["ms"], 1500);
        assert_eq!(act(json!({ "type": "media", "media": "next" }))["action"], "next");
        assert_eq!(act(json!({ "type": "play_pause" }))["action"], "play_pause");
        assert_eq!(act(json!({ "type": "snap", "title": "Chrome", "zone": "Top Left" }))["zone"], "top_left");
    }

    /// These used to fail at once, and a voice model answered with the next guess.
    #[test]
    fn scrolling_needs_no_place_and_no_second_axis() {
        assert_eq!(act(json!({ "type": "scroll", "direction": "down" })), json!({ "type": "scroll", "x": 0, "y": 0, "dx": 0, "dy": -600 }));
        assert_eq!(act(json!({ "action": { "type": "scroll", "dy": -300 } }))["dy"], -300);
        assert_eq!(act(json!({ "type": "scroll_up", "amount": 2 }))["dy"], 240);
        assert_eq!(act(json!({ "type": "scroll", "x": 9, "y": 8, "direction": "up" }))["x"], 9);
    }

    #[test]
    fn a_click_without_a_place_uses_the_pointer_and_half_a_place_is_refused() {
        assert_eq!(repair(&json!({ "type": "double_click" })).unwrap(), json!({ "op": "double_click", "button": "left" }));
        assert!(repair(&json!({ "type": "click", "x": 4 })).unwrap_err().contains("both x and y"));
    }

    #[test]
    fn what_cannot_be_read_says_what_to_send() {
        for (raw, word) in [
            (json!({}), "`type` says what to do"),
            (json!({ "action": "" }), "Example"),
            (json!({ "type": "teleport" }), "no desktop action `teleport`"),
            (json!({ "type": "type" }), "needs text"),
            (json!({ "type": "hotkey" }), "needs keys"),
            (json!({ "type": "drag", "x": 1, "y": 2 }), "to_x and to_y"),
            (json!({ "type": "focus_window" }), "window title"),
            (json!("nonsense"), "not a JSON object"),
        ] {
            let why = repair(&raw).unwrap_err();
            assert!(why.starts_with("Nothing ran:") && why.contains(word), "{raw}: {why}");
        }
    }

    #[test]
    fn a_correct_action_is_not_touched() {
        for action in [
            json!({ "type": "file_delete", "path": "C:/x.txt" }),
            json!({ "type": "media", "action": "next" }),
            json!({ "type": "hotkey", "keys": ["ctrl", "+"] }),
        ] {
            assert_eq!(repair(&json!({ "action": action })).unwrap(), json!({ "op": "act", "action": action }));
            assert_eq!(repair(&action).unwrap(), json!({ "op": "act", "action": action }));
        }
    }

    #[test]
    fn every_offered_kind_is_known() {
        for kind in KINDS {
            assert_eq!(kind_of(kind), Some(*kind));
        }
        assert_eq!(schema()["properties"]["type"]["enum"].as_array().map(Vec::len), Some(KINDS.len()));
    }
}

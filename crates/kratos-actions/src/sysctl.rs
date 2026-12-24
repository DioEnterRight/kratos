//! System controls on the `computer_settings` capability: brightness,
//! dark/light mode, Wi-Fi and Bluetooth radios, microphone mute,
//! do-not-disturb and the default audio device.
//!
//! [`parse`] is the fast local path (English and Hinglish) the intent engine
//! consults before anything else reaches a model; [`run`] executes through
//! the platform backend (`system_control` ops `brightness`, `theme`,
//! `radio`, `mic_mute`). Where Windows has no documented API (switching
//! Focus / do-not-disturb, changing the default audio device) KRATOS opens the
//! right Settings page and says so instead of using undocumented COM.

use crate::engine::{outcome, unknown_op, Args, CapabilityEngine};
use crate::intent::Intent;
use kratos_core::{CapabilityOutcome, KratosError, Result};
use serde_json::{json, Value};

/// Operations this module owns on `computer_settings`.
pub const OPS: &[&str] = &["brightness", "theme", "wifi", "bluetooth", "mic", "dnd", "audio_device"];

pub fn is_control_op(a: &Args) -> bool {
    OPS.contains(&a.op("open").as_str())
}

fn cap(args: Value) -> Intent {
    Intent::Capability { id: "computer_settings", args }
}

fn has_any(t: &str, words: &[&str]) -> bool {
    let padded = format!(" {t} ");
    words.iter().any(|w| padded.contains(&format!(" {w} ")))
}

/// On / off from English and Hinglish ("chalu", "band", "enable", "disable").
fn on_off(t: &str) -> Option<bool> {
    let off = has_any(t, &["off", "disable", "disabled", "deactivate", "band", "bandh", "stop", "kill", "exit", "leave"]);
    let on = has_any(t, &["on", "enable", "enabled", "activate", "chalu", "start", "enter", "use"]);
    match (on, off) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

fn first_number(t: &str) -> Option<u64> {
    t.split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty()).and_then(|s| s.parse().ok())
}

/// Whether the sentence orders a change now. A question ("is the wifi off"),
/// a remark ("my wifi is off", "wifi band hai"), a "don't", and anything with a
/// condition or a time ("turn off wifi at ten") is not an order: those need an
/// answer or a plan, never a switch.
pub(crate) fn is_order(t: &str) -> bool {
    // "do not disturb" is the name of a switch, not a prohibition
    let t = ["do not disturb", "do-not-disturb", "disturb mat"].iter().fold(t.to_string(), |s, name| s.replace(name, "dnd"));
    const ASKS: &[&str] = &[
        "is", "are", "was", "were", "am", "did", "does", "do", "has", "have", "had", "should", "why", "when", "how", "what", "what's",
        "which", "where", "who", "whose",
    ];
    if t.split_whitespace().next().is_some_and(|w| ASKS.contains(&w)) {
        return false;
    }
    const NOT_NOW: &[&str] = &[
        // remarks and questions
        "is", "are", "was", "were", "isn't", "went", "keeps", "why", "hai", "hain", "tha", "thi", "kya", "kyu", "kyun", "kyon", "kaise",
        // prohibitions
        "not", "don't", "dont", "never", "without", "mat", "nahi", "nahin", "mana", // conditions, times, notes to self
        "if", "when", "whenever", "while", "unless", "until", "before", "after", "every", "later", "tomorrow", "tonight", "agar", "jab",
        "baad", "remind", "reminder", "remember", "minute", "minutes", "hour", "hours", "second", "seconds",
    ];
    !has_any(&t, NOT_NOW) && (!t.contains(" at ") || t.contains("bright"))
}

/// The fast path: `None` when the sentence is not a system control.
pub fn parse(t: &str) -> Option<Intent> {
    let t = t.trim();
    if t.is_empty() || t.split_whitespace().count() > 10 {
        return None;
    }
    // Questions about settings pages stay with `computer_settings open`.
    if t.ends_with(" settings") || t.starts_with("open ") {
        return None;
    }
    if !is_order(t) {
        // Reading the brightness is the one question the backend answers by itself.
        let asks = has_any(t, &["what", "what's", "how"]) && has_any(t, &["brightness"]);
        return asks.then(|| cap(json!({"op": "brightness"})));
    }
    // ---- brightness ----------------------------------------------------
    if has_any(t, &["brightness", "brighter", "dimmer", "dim", "brighten", "roshni"]) || t.contains("screen bright") {
        let up = has_any(t, &["up", "increase", "raise", "brighter", "brighten", "more", "badhao", "badha", "zyada", "jyada"]);
        let down = has_any(t, &["down", "decrease", "lower", "reduce", "dim", "dimmer", "less", "kam", "ghatao"]);
        let by = has_any(t, &["by"]);
        if let Some(n) = first_number(t) {
            return match (up, down) {
                // "by 10" is a step, "to 80" is where it goes, "increase it 10" could be either
                (true, false) if by => Some(cap(json!({"op": "brightness", "direction": "up", "step": n.min(100)}))),
                (false, true) if by => Some(cap(json!({"op": "brightness", "direction": "down", "step": n.min(100)}))),
                (false, false) if !by => Some(cap(json!({"op": "brightness", "percent": n.min(100)}))),
                _ if !by && has_any(t, &["to", "at", "pe", "par", "tak"]) => Some(cap(json!({"op": "brightness", "percent": n.min(100)}))),
                _ => None,
            };
        }
        // "reduce it by half" is not "set it to half"
        if by && has_any(t, &["half", "max", "maximum", "full", "min", "minimum"]) {
            return None;
        }
        let level = if has_any(t, &["max", "maximum", "full", "100"]) {
            Some(100)
        } else if has_any(t, &["min", "minimum", "lowest"]) {
            Some(0)
        } else if has_any(t, &["half"]) {
            Some(50)
        } else {
            None
        };
        if let Some(level) = level {
            return Some(cap(json!({"op": "brightness", "percent": level})));
        }
        return match (up, down) {
            (true, false) => Some(cap(json!({"op": "brightness", "direction": "up"}))),
            (false, true) => Some(cap(json!({"op": "brightness", "direction": "down"}))),
            _ => Some(cap(json!({"op": "brightness"}))),
        };
    }
    // ---- dark / light mode --------------------------------------------
    if has_any(t, &["dark", "light", "night"]) && has_any(t, &["mode", "theme"]) && !t.contains("night light") {
        let dark = t.contains("dark") || t.contains("night");
        let mode = match (on_off(t), t.contains("toggle")) {
            (_, true) => "toggle",
            (Some(false), _) => {
                if dark {
                    "light"
                } else {
                    "dark"
                }
            }
            _ => {
                if dark {
                    "dark"
                } else {
                    "light"
                }
            }
        };
        return Some(cap(json!({"op": "theme", "mode": mode})));
    }
    // ---- do not disturb -------------------------------------------------
    if t.contains("do not disturb")
        || t.contains("do-not-disturb")
        || has_any(t, &["dnd"])
        || t.contains("disturb mat")
        || t.contains("focus assist")
    {
        let on = if t.contains("disturb mat") { Some(true) } else { on_off(t) };
        let mut args = json!({"op": "dnd"});
        if let Some(on) = on {
            args["on"] = json!(on);
        }
        return Some(cap(args));
    }
    // ---- radios ---------------------------------------------------------
    for (radio, words) in [("wifi", &["wifi", "wi-fi", "wireless"][..]), ("bluetooth", &["bluetooth", "bt"][..])] {
        if has_any(t, words) {
            if t.contains("scan") || t.contains("networks") || t.contains("connect to") || t.contains("devices") {
                return None;
            }
            let on = on_off(t)?;
            return Some(cap(json!({"op": radio, "on": on})));
        }
    }
    // ---- microphone -----------------------------------------------------
    if has_any(t, &["mic", "microphone", "mike"]) {
        if t.contains("test") || t.contains("privacy") {
            return None;
        }
        let unmute = has_any(t, &["unmute", "on", "enable", "chalu"]);
        let mute = has_any(t, &["mute", "off", "disable", "band", "silence"]);
        let mut args = json!({"op": "mic"});
        match (mute, unmute) {
            (true, false) => args["mute"] = json!(true),
            (false, true) => args["mute"] = json!(false),
            _ if t.contains("toggle") => {}
            _ => return None,
        }
        return Some(cap(args));
    }
    // ---- default audio device ------------------------------------------
    let audio_switch = (t.starts_with("switch ") || t.starts_with("change ") || t.starts_with("set ") || t.starts_with("use "))
        && has_any(t, &["output", "audio", "sound", "speakers", "headphones", "headset"])
        && !t.contains("volume");
    if audio_switch {
        let name = t
            .split_once(" to ")
            .map(|(_, n)| n.trim().to_string())
            .or_else(|| t.strip_prefix("use ").map(|n| n.trim().to_string()))
            .filter(|n| !n.is_empty() && !matches!(n.as_str(), "output" | "audio" | "sound"));
        let mut args = json!({"op": "audio_device"});
        if let Some(n) = name {
            args["name"] = json!(n);
        }
        return Some(cap(args));
    }
    None
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn data_percent(v: &Value) -> Option<u64> {
    v.get("percent").and_then(Value::as_u64)
}

/// Execute a system-control operation.
pub fn run(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let hooks = &e.ctx.hooks;
    match a.op("open").as_str() {
        "brightness" => {
            let target = match (a.u64("percent").or_else(|| a.u64("level")).or_else(|| a.u64("value")), a.str("direction")) {
                (Some(p), _) => Some(p.min(100)),
                (None, Some(dir)) => {
                    let now = hooks.system_control("brightness", &json!({}))?;
                    let cur = data_percent(&now).ok_or_else(|| KratosError::NotConfigured("no display reports its brightness".into()))?;
                    let step = a.u64("step").unwrap_or(15).clamp(1, 100);
                    Some(if dir.starts_with('d') || dir == "down" { cur.saturating_sub(step) } else { (cur + step).min(100) })
                }
                (None, None) => None,
            };
            match target {
                Some(p) => {
                    let out = hooks.system_control("brightness", &json!({ "set": p }))?;
                    match data_percent(&out) {
                        Some(got) => outcome(format!("Brightness {got}%."), out),
                        None => outcome(format!("Asked for {p}% brightness; the display did not report back."), out),
                    }
                }
                None => {
                    let out = hooks.system_control("brightness", &json!({}))?;
                    let got = data_percent(&out).map(|p| format!("{p}%")).unwrap_or_else(|| "unknown".into());
                    outcome(format!("Brightness {got}."), out)
                }
            }
        }
        "theme" => {
            let mode = a.any_str(&["mode", "theme", "name"]).unwrap_or_else(|| "toggle".into()).to_lowercase();
            if !matches!(mode.as_str(), "dark" | "light" | "toggle") {
                return Err(KratosError::Denied(format!("theme mode must be dark, light or toggle, not `{mode}`")));
            }
            let out = hooks.system_control("theme", &json!({ "mode": mode }))?;
            let now = out.get("mode").and_then(Value::as_str).unwrap_or(&mode).to_string();
            outcome(format!("{} mode on.", capitalize(&now)), out)
        }
        op @ ("wifi" | "bluetooth") => {
            let on = a.bool("on").or_else(|| a.bool("enabled")).or_else(|| a.str("state").map(|s| s == "on")).ok_or_else(|| {
                KratosError::Denied(format!("say {op} on or {op} off"))
            })?;
            let out = hooks.system_control("radio", &json!({ "kind": op, "on": on }))?;
            let label = if op == "wifi" { "Wi-Fi" } else { "Bluetooth" };
            let word = |on: bool| if on { "on" } else { "off" };
            match out.get("on").and_then(Value::as_bool) {
                Some(now) if now != on => Err(KratosError::Backend(format!("Windows left {label} {}", word(now)))),
                Some(_) if op == "wifi" && !on => outcome("Wi-Fi off. Without another connection my cloud answers and voice are off too.", out),
                Some(now) => outcome(format!("{label} {}.", word(now)), out),
                None => outcome(format!("Asked Windows to turn {label} {}; it did not report the new state.", word(on)), out),
            }
        }
        "mic" => {
            let mute = a.bool("mute").or_else(|| a.bool("muted")).or_else(|| a.bool("on").map(|on| !on));
            let out = hooks.system_control("mic_mute", &json!({ "mute": mute }))?;
            match out.get("muted").and_then(Value::as_bool) {
                Some(true) => outcome("Mic muted.", out),
                Some(false) => outcome("Mic live.", out),
                None => Err(KratosError::Backend("Windows did not say whether the microphone is muted".into())),
            }
        }
        "dnd" => {
            let on = a.bool("on").or_else(|| a.bool("enabled")).unwrap_or(!e.proactive.dnd());
            e.proactive.set_dnd(on);
            let _ = e.ctx.memory.kv_set("proactive:dnd", &json!(on));
            // Windows exposes no public API to switch Focus / do-not-disturb.
            let opened = hooks.open_target("ms-settings:notifications", &[]).is_ok();
            let summary = format!(
                "KRATOS alerts {}. Windows has no public switch for its own do-not-disturb; {}",
                if on { "silenced" } else { "back on" },
                if opened { "opened Notifications settings — flip it there." } else { "open Settings › System › Notifications to flip it." }
            );
            outcome(summary, json!({ "dnd": on, "windows_settings_opened": opened, "uri": "ms-settings:notifications" }))
        }
        "audio_device" => {
            let name = a.any_str(&["name", "device", "query"]);
            let devices = hooks.system_control("audio_devices", &json!({})).ok();
            // No documented API sets the default endpoint; never use IPolicyConfig.
            let opened = hooks.open_target("ms-settings:sound", &[]).is_ok();
            let want = name.map(|n| format!(" Pick {n} under Output.")).unwrap_or_default();
            let summary = format!(
                "Windows has no public API to switch the default audio device; {}{want}",
                if opened { "opened Sound settings." } else { "open Settings › System › Sound." }
            );
            outcome(summary, json!({ "opened": opened, "uri": "ms-settings:sound", "devices": devices }))
        }
        other => Err(unknown_op("computer_settings", other, "open {page} | list | brightness {percent|direction} | theme {mode} | wifi|bluetooth {on} | mic {mute?} | dnd {on?} | audio_device {name?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{engine, mock_engine};

    fn op(t: &str) -> Option<(String, Value)> {
        match parse(t)? {
            Intent::Capability { id, args } => {
                assert_eq!(id, "computer_settings");
                Some((args["op"].as_str().unwrap_or("").to_string(), args))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn phrases_route_to_the_right_operation() {
        assert_eq!(op("set brightness to 70%").unwrap().1["percent"], 70);
        assert_eq!(op("brightness up").unwrap().1["direction"], "up");
        assert_eq!(op("dim the screen").unwrap().1["direction"], "down");
        assert_eq!(op("brightness max").unwrap().1["percent"], 100);
        for (said, direction, step) in [
            ("increase the brightness by 10", "up", 10),
            ("reduce the brightness by 20 percent", "down", 20),
            ("make the screen brighter by 10", "up", 10),
        ] {
            let args = op(said).unwrap().1;
            assert_eq!((args["direction"].as_str(), args["step"].as_u64()), (Some(direction), Some(step)), "{said}");
            assert!(args.get("percent").is_none(), "{said}");
        }
        assert_eq!(op("reduce the brightness to 20 percent").unwrap().1["percent"], 20);
        assert!(op("increase the brightness 10 percent").is_none(), "a step or a level: the model decides");
        assert!(op("reduce the brightness by half").is_none());
        assert_eq!(op("brightness kam karo").unwrap().1["direction"], "down");
        assert_eq!(op("turn on dark mode").unwrap().1["mode"], "dark");
        assert_eq!(op("switch to light theme").unwrap().1["mode"], "light");
        assert_eq!(op("dark mode off").unwrap().1["mode"], "light");
        assert_eq!(op("toggle dark mode").unwrap().1["mode"], "toggle");
        assert_eq!(op("turn off wifi").unwrap().1, json!({"op": "wifi", "on": false}));
        assert_eq!(op("wifi chalu karo").unwrap().1, json!({"op": "wifi", "on": true}));
        assert_eq!(op("bluetooth band karo").unwrap().1, json!({"op": "bluetooth", "on": false}));
        assert_eq!(op("mute my mic").unwrap().1, json!({"op": "mic", "mute": true}));
        assert_eq!(op("unmute the microphone").unwrap().1, json!({"op": "mic", "mute": false}));
        assert_eq!(op("turn on do not disturb").unwrap().1, json!({"op": "dnd", "on": true}));
        assert_eq!(op("disturb mat karo").unwrap().1, json!({"op": "dnd", "on": true}));
        assert_eq!(op("dnd off").unwrap().1, json!({"op": "dnd", "on": false}));
        assert_eq!(op("switch audio output to headphones").unwrap().1["name"], "headphones");
        // Not ours.
        assert!(op("bluetooth settings").is_none());
        assert!(op("scan wifi networks").is_none());
        assert!(op("open spotify").is_none());
        assert!(op("volume up").is_none());
        assert!(op("wifi").is_none(), "no on/off → leave it to the model");
    }

    #[test]
    fn controls_run_through_the_backend_and_report_honestly() {
        let (_d, e) = engine();
        // Portable backend: no brightness → needs setup, never a fake success.
        let out = e.invoke("computer_settings", &json!({"op": "brightness", "percent": 40}));
        assert!(!out.ok && out.summary.contains("needs setup"), "{}", out.summary);
        let (_d2, m, mock) = mock_engine();
        let dnd = m.invoke("computer_settings", &json!({"op": "dnd", "on": true}));
        assert!(dnd.ok && dnd.summary.contains("no public switch"), "{}", dnd.summary);
        assert!(m.proactive.dnd());
        assert_eq!(mock.calls_of("open_target")[0]["target"], "ms-settings:notifications");
        let dev = m.invoke("computer_settings", &json!({"op": "audio_device", "name": "headphones"}));
        assert!(dev.ok && dev.summary.contains("no public API"), "{}", dev.summary);
        assert!(!m.invoke("computer_settings", &json!({"op": "theme", "mode": "purple"})).ok);
        assert!(!m.invoke("computer_settings", &json!({"op": "wifi"})).ok);
        // Settings pages still open as before.
        assert!(m.invoke("computer_settings", &json!({"op": "open", "page": "sound"})).ok);
    }

    #[test]
    fn questions_remarks_prohibitions_and_conditions_flip_nothing() {
        for t in [
            "is the wifi off",
            "is bluetooth off",
            "did you turn the wifi off",
            "why is my wifi off",
            "my wifi is off",
            "the wifi went off",
            "don't turn off the wifi",
            "do not turn off wifi",
            "never turn off bluetooth",
            "kya wifi band hai",
            "wifi band hai",
            "bluetooth band mat karo",
            "turn off wifi at ten",
            "turn off wifi when i leave",
            "remind me to turn off bluetooth",
            "turn off wifi in 10 minutes",
            "is dark mode on",
            "is do not disturb on",
            "is the mic off",
            "why is the screen so dim",
        ] {
            assert!(op(t).is_none(), "{t}");
        }
        assert_eq!(op("what is the brightness").unwrap().1, json!({"op": "brightness"}));
        for t in ["turn off the wifi", "switch bluetooth off", "wifi band kar do", "disable wifi now", "do not disturb on"] {
            assert!(op(t).is_some(), "{t}");
        }
    }

    /// A backend whose switches do not always do what they were asked.
    struct Stubborn(Value);
    impl crate::host::PlatformHooks for Stubborn {
        fn system_control(&self, _op: &str, _arg: &Value) -> Result<Value> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn a_switch_reports_what_windows_did_not_what_was_asked() {
        use crate::engine::test_support::engine_with;
        let say = |answer: Value, args: Value| {
            let (_d, e) = engine_with(std::sync::Arc::new(Stubborn(answer)));
            e.invoke("computer_settings", &args)
        };
        let left_on = say(json!({"on": true}), json!({"op": "wifi", "on": false}));
        assert!(!left_on.ok && left_on.summary.contains("left Wi-Fi on"), "{}", left_on.summary);
        let silent = say(json!({}), json!({"op": "bluetooth", "on": true}));
        assert!(silent.summary.contains("did not report"), "{}", silent.summary);
        assert_eq!(say(json!({"on": true}), json!({"op": "bluetooth", "on": true})).summary, "Bluetooth on.");
        let dim = say(json!({}), json!({"op": "brightness", "percent": 40}));
        assert!(dim.summary.contains("did not report"), "{}", dim.summary);
        assert!(!say(json!({}), json!({"op": "mic", "mute": true})).ok);
    }
}

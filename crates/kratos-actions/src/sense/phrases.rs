//! Spoken and typed phrases for the sense features, English and Hinglish.

use crate::intent::Intent;
use serde_json::{json, Value};

fn cap(id: &'static str, args: Value) -> Option<Intent> {
    Some(Intent::Capability { id, args })
}

fn switch(key: &str, on: bool) -> Option<Intent> {
    cap("kratos_settings", json!({ "op": "set", "key": key, "value": on }))
}

/// Phrases for turning a feature on or off, as `(key, on, ways to say it)`.
const SWITCHES: &[(&str, bool, &[&str])] = &[
    (
        "sounds",
        false,
        &[
            "sounds off",
            "turn off sounds",
            "turn off your sounds",
            "turn the sounds off",
            "disable sounds",
            "no more beeps",
            "stop beeping",
            "sounds band karo",
            "sound effects off",
            "beep band karo",
        ],
    ),
    (
        "sounds",
        true,
        &[
            "sounds on",
            "turn on sounds",
            "turn on your sounds",
            "turn the sounds on",
            "enable sounds",
            "sounds chalu karo",
            "sound effects on",
        ],
    ),
    ("natural_pause", false, &["interrupt me anytime", "don't wait to tell me", "natural pause off", "alerts turant batao"]),
    (
        "natural_pause",
        true,
        &["wait for a pause before telling me", "natural pause on", "don't interrupt me while i type", "beech mein mat toko"],
    ),
    ("clipboard_guard", false, &["clipboard guard off", "turn off clipboard guard", "clipboard guard band karo"]),
    ("clipboard_guard", true, &["clipboard guard on", "turn on clipboard guard", "clipboard guard chalu karo"]),
    ("habit_offers", false, &["stop suggesting phrases", "stop suggesting shortcuts", "suggestion mat do", "habit suggestions off"]),
    ("habit_offers", true, &["suggest phrases again", "habit suggestions on"]),
    ("etas", false, &["time estimates off", "stop telling me how long"]),
    ("etas", true, &["time estimates on", "tell me how long things take"]),
    ("away_card", false, &["away summary off", "no summary when i come back"]),
    ("away_card", true, &["away summary on", "summarise when i come back"]),
];

const MISSED: &[&str] = &[
    "what did i miss",
    "what happened while i was away",
    "what happened while i was gone",
    "while i was away",
    "what happened when i was away",
    "mere jaane ke baad kya hua",
    "mere peeche kya hua",
    "main nahi tha tab kya hua",
    "maine kya miss kiya",
];

/// "throw this to the other screen", "isko dusri screen pe bhejo", "move it to screen 2".
fn throw(t: &str) -> Option<Intent> {
    let words: Vec<&str> = t.split_whitespace().collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if !has(&["screen", "monitor", "display"])
        || has(&["mouse", "cursor", "pointer", "file", "folder", "brightness", "record", "screenshot"])
    {
        return None;
    }
    let verb = has(&["throw", "move", "send", "push", "put", "shift", "fling"])
        || has(&["bhejo", "bhej", "daalo", "dalo", "phenko", "fenko", "shift", "lejao"])
        || t.contains("le jao");
    if !verb {
        return None;
    }
    let number =
        words.windows(2).find_map(|w| matches!(w[0], "screen" | "monitor" | "display").then(|| w[1].parse::<u64>().ok()).flatten());
    let other = has(&["other", "next", "second", "another", "dusri", "doosri", "dusre", "doosre", "agli", "agle"]);
    let subject = has(&["this", "it", "window", "ye", "yeh", "isko", "ise", "isse"]) || words.first().is_some_and(|w| *w == "throw");
    // "dusri screen pe bhejo" needs no subject
    let hindi = has(&["dusri", "doosri", "dusre", "doosre", "agli", "agle"]);
    match number {
        Some(n) if subject => cap("desktop_control", json!({ "op": "throw", "screen": n })),
        None if other && (subject || hindi) => cap("desktop_control", json!({ "op": "throw" })),
        _ => None,
    }
}

/// Should a spoken command skip the model? Only the calls these phrases make.
pub fn is_fast(id: &str, args: &Value) -> bool {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    let key = args.get("key").and_then(Value::as_str).unwrap_or("");
    match id {
        "desktop_control" => op == "throw",
        "proactive" => op == "away",
        "kratos_settings" => SWITCHES.iter().any(|(k, _, _)| *k == key),
        _ => false,
    }
}

/// The fast path for the sense features. `t` is the cleaned, lower-case text.
pub(crate) fn intent(t: &str) -> Option<Intent> {
    let t = t.trim_end_matches(['.', '!', '?']);
    if let Some((key, on, _)) = SWITCHES.iter().find(|(_, _, ways)| ways.contains(&t)) {
        return switch(key, *on);
    }
    if MISSED.contains(&t) {
        return cap("proactive", json!({ "op": "away" }));
    }
    throw(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::{is_reflex, parse, IntentContext};

    fn p(text: &str) -> Intent {
        parse(text, &IntentContext::default())
    }

    fn call(intent: Intent) -> (&'static str, Value) {
        match intent {
            Intent::Capability { id, args } => (id, args),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn throw_in_english_and_hinglish() {
        for said in [
            "Throw this to the other screen.",
            "kratos, move this window to the next monitor",
            "send it to the other screen",
            "dusri screen pe bhejo",
            "isko doosri screen par daalo",
            "ye dusre monitor pe le jao",
        ] {
            let intent = p(said);
            assert!(is_reflex(&intent), "{said}");
            assert_eq!(call(intent), ("desktop_control", json!({"op": "throw"})), "{said}");
        }
        assert_eq!(call(p("move this to screen 2")).1, json!({"op": "throw", "screen": 2}));
        for not in ["move the mouse to the other screen", "what is on my other screen", "send the file to the other screen folder"] {
            assert!(!matches!(intent(not), Some(Intent::Capability { id: "desktop_control", .. })), "{not}");
        }
    }

    #[test]
    fn switches_and_what_did_i_miss() {
        assert_eq!(call(p("sounds off")), ("kratos_settings", json!({"op": "set", "key": "sounds", "value": false})));
        assert_eq!(call(p("Kratos, sounds band karo")).1["value"], false);
        assert_eq!(call(p("clipboard guard on")).1["key"], "clipboard_guard");
        assert_eq!(call(p("What did I miss?")), ("proactive", json!({"op": "away"})));
        assert_eq!(call(p("mere jaane ke baad kya hua")).1["op"], "away");
        assert!(intent("sounds good").is_none());
    }
}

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
            "no beeping",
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
    ("habit_offers", false, &["no more phrase suggestions", "don't suggest shortcuts", "suggestion mat do", "habit suggestions off"]),
    ("habit_offers", true, &["suggest phrases again", "habit suggestions on"]),
    ("etas", false, &["time estimates off", "don't tell me how long"]),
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
    // a command, not a sentence that happens to mention a screen
    if words.len() > 9 || crate::whole::has_tail(t) {
        return None;
    }
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if has(&["mouse", "cursor", "pointer", "file", "folder", "brightness", "record", "screenshot"]) {
        return None;
    }
    // "isko dusri screen pe mat bhejo" asks for the opposite
    // ("bhejo na" at the end only softens it)
    let softened = words.last() == Some(&"na");
    if has(&["mat", "nahi", "nahin", "not", "don't", "dont", "never"]) || (has(&["na"]) && !softened) {
        return None;
    }
    let verb = has(&["throw", "move", "send", "push", "put", "shift", "fling"])
        || has(&["bhejo", "bhej", "daalo", "dalo", "phenko", "fenko", "lejao"])
        || t.contains("le jao");
    if !verb {
        return None;
    }
    // the word that picks the screen sits right beside "screen"
    let screen = |w: &str| matches!(w, "screen" | "monitor" | "display");
    let ordinal = |w: &str| match w {
        "first" => Some(1),
        "second" => Some(2),
        "third" => Some(3),
        _ => None,
    };
    // the last one named is where it goes: "from screen 1 to screen 2"
    let number = words.windows(2).rev().find_map(|w| match (w[0], w[1]) {
        (s, n) if screen(s) => n.parse::<u64>().ok(),
        (n, s) if screen(s) => ordinal(n),
        _ => None,
    });
    let hindi = words.windows(2).any(|w| matches!(w[0], "dusri" | "doosri" | "dusre" | "doosre" | "agli" | "agle") && screen(w[1]));
    let other = hindi || words.windows(2).any(|w| matches!(w[0], "other" | "next" | "another") && screen(w[1]));
    let subject = has(&["this", "it", "window", "ye", "yeh", "isko", "ise", "isse"]) || words.first().is_some_and(|w| *w == "throw");
    match number {
        // two screens named and no telling which one is meant
        Some(_) if other => None,
        Some(n) if subject => cap("desktop_control", json!({ "op": "throw", "screen": n })),
        // "dusri screen pe bhejo" needs no subject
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
            "dusri screen pe bhejo na",
            "isko doosri screen par daalo",
            "ye dusre monitor pe le jao",
        ] {
            let intent = p(said);
            assert!(is_reflex(&intent), "{said}");
            assert_eq!(call(intent), ("desktop_control", json!({"op": "throw"})), "{said}");
        }
        for two in ["move this to screen 2", "move this window from screen 1 to screen 2", "move this to the second screen"] {
            assert_eq!(call(p(two)).1, json!({"op": "throw", "screen": 2}), "{two}");
        }
        for not in [
            "move the mouse to the other screen",
            "isko dusri screen pe mat bhejo",
            "throw this to screen 2 and open chrome",
            "move this from screen 1 to the other screen",
            "move this to the other screen and play music",
            "what is on my other screen",
            "send the file to the other screen folder",
            "put it on the screen share for the next call",
            "move this to the list of things on the screen next week",
        ] {
            assert!(!matches!(intent(not), Some(Intent::Capability { id: "desktop_control", .. })), "{not}");
        }
    }

    #[test]
    fn no_phrase_is_taken_for_a_stop_word() {
        for said in SWITCHES.iter().flat_map(|(_, _, ways)| ways.iter()).chain(MISSED) {
            assert_eq!(kratos_core::stop_command(said), None, "{said}");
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

//! The signature features' own words, English and Hinglish. `t` is already
//! lowercased and stripped of the wake word and politeness.

use crate::intent::Intent;
use serde_json::{json, Value};

fn cap(id: &'static str, args: Value) -> Intent {
    Intent::Capability { id, args }
}

/// "five", "paanch", "12" → the number.
fn number(word: &str) -> Option<u64> {
    const WORDS: &[(&str, u64)] = &[
        ("a", 1),
        ("one", 1),
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("six", 6),
        ("seven", 7),
        ("eight", 8),
        ("nine", 9),
        ("ten", 10),
        ("fifteen", 15),
        ("twenty", 20),
        ("thirty", 30),
        ("sixty", 60),
        ("ek", 1),
        ("do", 2),
        ("teen", 3),
        ("char", 4),
        ("chaar", 4),
        ("paanch", 5),
        ("panch", 5),
        ("das", 10),
        ("dus", 10),
        ("pandrah", 15),
        ("bees", 20),
        ("tees", 30),
    ];
    word.parse().ok().or_else(|| WORDS.iter().find(|(w, _)| *w == word).map(|(_, n)| *n))
}

/// "… last five minutes …", "pichle 3 kaam": the count and what it counts.
fn counted(words: &[&str]) -> Option<(u64, bool)> {
    words.windows(2).find_map(|w| {
        let n = number(w[0])?;
        let minutes = matches!(w[1], "minute" | "minutes" | "min" | "mins" | "mint");
        let steps = matches!(w[1], "things" | "changes" | "steps" | "actions" | "cheezein" | "kaam");
        (minutes || steps).then_some((n.clamp(1, 24 * 60), minutes))
    })
}

fn rewind(t: &str) -> Option<Intent> {
    let go = |scope: &str, n: u64| Some(cap("macro_protocol", json!({ "op": "rewind", "scope": scope, "n": n })));
    if matches!(
        t,
        "undo"
            | "undo that"
            | "undo it"
            | "undo this"
            | "undo the last one"
            | "undo the last thing"
            | "undo what you did"
            | "undo what you just did"
            | "take that back"
            | "revert that"
            | "revert it"
            | "rewind"
            | "rewind that"
            | "wapas karo"
            | "wapas kar do"
            | "wapas kar"
            | "undo kar"
            | "undo karo"
            | "undo kar do"
            | "isko undo karo"
            | "pehle jaisa karo"
            | "pehle jaisa kar do"
    ) {
        return go("last", 1);
    }
    if matches!(t, "undo everything" | "undo all" | "undo all of it" | "undo all changes" | "sab wapas karo" | "sab undo karo") {
        return go("all", 1);
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let asks = words.first().is_some_and(|w| matches!(*w, "undo" | "rewind" | "revert"))
        || t.ends_with("undo karo")
        || t.ends_with("undo kar do")
        || t.ends_with("wapas karo");
    if asks {
        if let Some((n, minutes)) = counted(&words) {
            return go(if minutes { "minutes" } else { "steps" }, n);
        }
    }
    None
}

/// A local intent for one of the signature features, if `t` asks for one.
pub fn intent_for(t: &str) -> Option<Intent> {
    if let Some(intent) = rewind(t) {
        return Some(intent);
    }
    let op = |op: &str| Some(cap("macro_protocol", json!({ "op": op })));
    match t {
        "what did you change"
        | "what have you changed"
        | "what all did you change"
        | "show me what you changed"
        | "show changes"
        | "kya badla"
        | "tumne kya badla"
        | "kya change kiya"
        | "tumne kya change kiya" => op("changes"),
        "clear history"
        | "clear your history"
        | "clear the history"
        | "delete your history"
        | "forget what you did"
        | "history saaf karo"
        | "history clear karo"
        | "history delete karo" => op("history_clear"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::{parse, IntentContext};

    fn route(t: &str) -> (&'static str, Value) {
        match parse(t, &IntentContext::default()) {
            Intent::Capability { id, args } => (id, args),
            other => panic!("{t}: {other:?}"),
        }
    }

    #[test]
    fn undo_phrases_in_english_and_hinglish() {
        for t in ["undo that", "Undo.", "Kratos, undo karo", "wapas karo", "undo kar", "please take that back"] {
            let (id, args) = route(t);
            assert_eq!((id, args["op"].as_str(), args["scope"].as_str()), ("macro_protocol", Some("rewind"), Some("last")), "{t}");
        }
        for (t, scope, n) in [
            ("undo the last five minutes", "minutes", 5),
            ("undo last 10 min", "minutes", 10),
            ("pichle paanch minute undo karo", "minutes", 5),
            ("undo the last 3 things", "steps", 3),
        ] {
            let (_, args) = route(t);
            assert_eq!((args["scope"].as_str(), args["n"].as_u64()), (Some(scope), Some(n)), "{t}");
        }
        assert_eq!(route("undo everything").1["scope"], "all");
        assert_eq!(route("what did you change").1["op"], "changes");
        assert_eq!(route("clear your history").1["op"], "history_clear");
        // "undo organize" keeps its own route (it has an older journal to fall back on)
        assert!(intent_for("undo organize").is_none());
        assert!(intent_for("do it").is_none());
    }
}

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

/// Short commands about whatever the pointer is on.
fn pointed(t: &str) -> Option<Intent> {
    let verb = match t {
        "what's this"
        | "what is this"
        | "what's that"
        | "what is that"
        | "what am i pointing at"
        | "ye kya hai"
        | "yeh kya hai"
        | "wo kya hai"
        | "woh kya hai" => "what",
        "close this" | "close that" | "isko band karo" | "ise band karo" | "isko band kar do" | "ye band karo" | "yeh band karo"
        | "usko band karo" | "wo band karo" => "close",
        "minimize this" | "minimise this" | "minimize that" | "minimise that" | "isko minimize karo" | "ise minimize karo"
        | "isko chhota karo" | "isko niche karo" => "minimize",
        "maximize this" | "maximise this" | "maximize that" | "maximise that" | "isko maximize karo" | "isko bada karo" => "maximize",
        "restore this" | "restore that" => "restore",
        "focus this" | "bring this to the front" | "bring this to front" | "isko aage lao" => "focus",
        "open this" | "open that" | "open this one" | "open that one" | "isko kholo" | "ise kholo" | "ye kholo" | "yeh kholo"
        | "wo kholo" | "usko kholo" => "open",
        "copy this" | "copy that" | "isko copy karo" | "ye copy karo" => "copy",
        "delete this" | "delete that" | "trash this" | "isko delete karo" | "ise delete karo" | "ye delete karo" => "delete",
        "move this there"
        | "move this over there"
        | "move that there"
        | "move that over there"
        | "move this here"
        | "move that here"
        | "put this there"
        | "put this over there"
        | "put this here"
        | "isko wahan rakho"
        | "isko wahan le jao"
        | "ise wahan le jao"
        | "isko udhar le jao"
        | "ise udhar rakho"
        | "ye wahan rakho"
        | "isko yahan rakho"
        | "isko yahan le aao" => "move",
        "move this to the other screen"
        | "move this to the other monitor"
        | "send this to the other screen"
        | "send this to the other monitor"
        | "isko dusri screen pe bhejo"
        | "isko doosri screen par bhejo" => {
            return Some(cap("desktop_control", json!({ "op": "this", "verb": "move", "to": "other_screen" })))
        }
        _ => return None,
    };
    Some(cap("desktop_control", json!({ "op": "this", "verb": verb })))
}

/// The name in "the physics desk", "desk physics".
fn desk_name(words: &str) -> Option<String> {
    let words = words.trim();
    let name = words.strip_suffix(" desk").or_else(|| words.strip_prefix("desk "))?;
    let name = super::desks::key(name);
    (!name.is_empty() && name.split(' ').count() <= 3).then_some(name)
}

/// Saved desks: save, open, list, delete, go back.
fn desk(t: &str) -> Option<Intent> {
    let go = |args: Value| Some(cap("workspace_matrix", args));
    match t {
        "list desks" | "list my desks" | "my desks" | "show my desks" | "what desks do i have" | "desks dikhao" | "mere desks dikhao" => {
            return go(json!({ "op": "desks" }))
        }
        "take me back" | "take me back to before" | "previous desk" | "wapas le chalo" | "pehle wale desk pe le chalo" => {
            return go(json!({ "op": "desk_back" }))
        }
        _ => {}
    }
    for prefix in ["save this desk as ", "save the desk as ", "save desk as ", "save my desk as ", "save this as desk ", "save desk "] {
        if let Some(name) = t.strip_prefix(prefix) {
            let name = super::desks::key(name);
            return (!name.is_empty()).then(|| cap("workspace_matrix", json!({ "op": "desk_save", "name": name })));
        }
    }
    for suffix in [" naam se desk save karo", " desk save karo"] {
        if let Some(rest) = t.strip_suffix(suffix) {
            let rest = rest.strip_prefix("ye ").or_else(|| rest.strip_prefix("isko ")).unwrap_or(rest);
            let name = super::desks::key(rest);
            return (!name.is_empty()).then(|| cap("workspace_matrix", json!({ "op": "desk_save", "name": name })));
        }
    }
    let (t, tidy) = [" and minimize the rest", " and minimise the rest", " and hide the rest", " and minimize everything else"]
        .iter()
        .find_map(|s| t.strip_suffix(s).map(|head| (head, true)))
        .unwrap_or((t, false));
    for prefix in ["open ", "load ", "switch to ", "restore "] {
        if let Some(name) = t.strip_prefix(prefix).and_then(desk_name) {
            return go(json!({ "op": "desk_open", "name": name, "minimize_others": tidy }));
        }
    }
    if let Some(name) = t.strip_suffix(" kholo").and_then(desk_name) {
        return go(json!({ "op": "desk_open", "name": name }));
    }
    let delete = ["delete ", "remove ", "forget "].iter().find_map(|p| t.strip_prefix(p)).or_else(|| t.strip_suffix(" delete karo"));
    delete.and_then(desk_name).and_then(|name| go(json!({ "op": "desk_delete", "name": name })))
}

/// A local intent for one of the signature features, if `t` asks for one.
pub fn intent_for(t: &str) -> Option<Intent> {
    if let Some(intent) = rewind(t).or_else(|| pointed(t)).or_else(|| desk(t)) {
        return Some(intent);
    }
    let op = |op: &str| Some(cap("macro_protocol", json!({ "op": op })));
    let desktop = |op: &str| Some(cap("workspace_matrix", json!({ "op": op })));
    match t {
        "cloak" | "cloak it" | "cloak now" | "cloak the screen" | "cloak mode" | "cloak mode on" | "activate cloak" | "cloak karo"
        | "sab chupa do" | "sab chhupa do" | "screen chupao" => desktop("cloak"),
        "uncloak" | "decloak" | "uncloak it" | "uncloak now" | "cloak off" | "cloak mode off" | "deactivate cloak" | "uncloak karo"
        | "sab wapas dikhao" => desktop("uncloak"),
        "what did you change"
        | "what have you changed"
        | "what all did you change"
        | "show me what you changed"
        | "show changes"
        | "kya badla"
        | "tumne kya badla"
        | "kya change kiya"
        | "tumne kya change kiya" => op("changes"),
        "prove it"
        | "show me proof"
        | "show the receipt"
        | "receipt"
        | "what did you do"
        | "what did you just do"
        | "did you really do it"
        | "saboot dikhao"
        | "saboot do"
        | "kya kiya"
        | "tumne kya kiya"
        | "kya kiya tumne" => op("receipt"),
        "no not that" | "no, not that" | "not that" | "that was wrong" | "that's wrong" | "galat hai" | "aise nahi" => {
            op("playbook_reject")
        }
        "show playbooks" | "show my playbooks" | "list playbooks" | "what have you learned to do" | "kya kya seekha" => op("playbooks"),
        "forget all playbooks" | "delete all playbooks" | "forget your playbooks" => op("playbook_delete"),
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
    fn pointing_phrases_in_english_and_hinglish() {
        for (t, verb) in [
            ("what's this?", "what"),
            ("Kratos, close this", "close"),
            ("isko band karo", "close"),
            ("open that", "open"),
            ("move this over there", "move"),
            ("isko wahan rakho", "move"),
        ] {
            let (id, args) = route(t);
            assert_eq!((id, args["op"].as_str(), args["verb"].as_str()), ("desktop_control", Some("this"), Some(verb)), "{t}");
        }
        assert_eq!(route("move this to the other screen").1["to"], "other_screen");
        assert!(intent_for("what is this song").is_none());
    }

    #[test]
    fn desk_phrases() {
        for (t, op, name) in [
            ("save this desk as physics", "desk_save", "physics"),
            ("Kratos, open physics desk", "desk_open", "physics"),
            ("switch to my coding desk", "desk_open", "coding"),
            ("physics desk kholo", "desk_open", "physics"),
            ("delete the physics desk", "desk_delete", "physics"),
        ] {
            let (id, args) = route(t);
            assert_eq!((id, args["op"].as_str(), args["name"].as_str()), ("workspace_matrix", Some(op), Some(name)), "{t}");
        }
        assert_eq!(route("list desks").1["op"], "desks");
        assert_eq!(route("take me back").1["op"], "desk_back");
        assert_eq!(route("open physics desk and minimize the rest").1["minimize_others"], true);
        assert!(intent_for("open anydesk").is_none() && intent_for("delete this file").is_none());
    }

    #[test]
    fn cloak_phrases() {
        for (t, op) in [("cloak", "cloak"), ("sab chupa do", "cloak"), ("uncloak", "uncloak"), ("Kratos, decloak", "uncloak")] {
            let (id, args) = route(t);
            assert_eq!((id, args["op"].as_str()), ("workspace_matrix", Some(op)), "{t}");
        }
    }

    #[test]
    fn receipt_phrases() {
        for t in ["prove it", "what did you do?", "saboot dikhao", "tumne kya kiya"] {
            assert_eq!(route(t).1["op"], "receipt", "{t}");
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

//! Is a sentence *clearly and completely* one local command?
//!
//! The rules in [`crate::intent`] spot a command by a few words. That is not
//! enough to act on it: "is the bluetooth on", "summarise volume 2 of Dune" and
//! "set the volume to 30 and play lofi" all hold such words. So a proposed
//! command only runs without the model when every word of the sentence belongs
//! to it. Anything left over (a question, a negation, a time, a second
//! request) means the model reads the whole sentence instead.

use serde_json::Value;

/// Words that add nothing to a command, English and Hinglish.
const FILLER: &[&str] = &[
    "the", "a", "an", "my", "this", "that", "it", "to", "please", "now", "kratos", "sir", "karo", "kar", "kardo", "karna", "do", "de",
    "dena", "dijiye", "kijiye", "zara", "ko", "ka", "ki", "ke", "of", "mera", "meri", "mere", "again", "just",
];

/// Words of a question; they only fit a command that reads something.
const ASKING: &[&str] = &[
    "what",
    "what's",
    "whats",
    "is",
    "are",
    "how",
    "how's",
    "much",
    "many",
    "tell",
    "show",
    "me",
    "check",
    "get",
    "current",
    "currently",
    "any",
    "i",
    "have",
    "got",
    "right",
    "see",
    "list",
    "give",
    "kya",
    "kitna",
    "kitni",
    "kitne",
    "hai",
    "hain",
    "batao",
    "dikhao",
    "who",
    "who's",
    "where",
    "was",
    "there",
    "left",
];

/// One capability whose rules look for single words: which operations only
/// read, and the words its commands are made of.
struct Command {
    id: &'static str,
    reads: &'static [&'static str],
    words: &'static str,
}

const COMMANDS: &[Command] = &[
    Command {
        id: "audio_matrix",
        reads: &["get"],
        words: "volume sound audio awaaz awaz aawaz up down louder quieter loud increase decrease raise lower reduce max maximum full half set \
                turn make put by percent level bit little more less badhao badha badhado kam ghatao tez dheere zyada jyada mute unmute silence \
                silent pc computer system speaker speakers band chalu",
    },
    Command {
        id: "media_controller",
        reads: &["now_playing"],
        words: "next skip previous last track song music media pause play playing resume stop playback go back gana title name",
    },
    Command {
        id: "system_monitor",
        reads: &["snapshot"],
        words: "system status stats health vitals cpu memory ram usage pc computer diagnostics run doing percent report",
    },
    Command {
        id: "process_manager",
        reads: &["list"],
        words: "top process processes using cpu memory ram heaviest apps app kill end task terminate",
    },
    Command {
        id: "weather_report",
        reads: &["now"],
        words: "weather temperature forecast rain raining going outside today today's tonight aaj mausam like in for degrees hot cold will be",
    },
    Command {
        id: "screen_processor",
        reads: &["describe"],
        words: "screenshot screen capture take snap grab read look at analyze analyse ocr on display lo le",
    },
    Command { id: "reminder", reads: &["list"], words: "set add create make reminder reminders today upcoming" },
    Command {
        id: "quick_timer",
        reads: &["list"],
        words: "set start create make timer timers for and pomodoro session focus cancel stop clear long time remaining on minutes minute min \
                mins seconds second sec secs hours hour hr hrs half one two three four five six seven eight nine ten eleven twelve fifteen \
                twenty twenty-five thirty forty forty-five fifty sixty ninety lagao laga",
    },
    Command { id: "war_room", reads: &[], words: "war room battle station tile arrange windows engage activate start open enter mode all" },
    Command {
        id: "power_controls",
        reads: &["battery"],
        words: "lock pc computer screen workstation laptop performance mode overdrive high turbo turn enable activate switch on go balanced power \
                saving eco trim memory free up battery level percent percentage status charge shut down shutdown restart reboot sleep system \
                machine put into",
    },
    Command {
        id: "file_controller",
        reads: &["search"],
        words: "organize organise desktop clean up confirm undo organizing find file files locate named called",
    },
    Command { id: "git_sentinel", reads: &["scan"], words: "git status uncommitted changes repo repos repository work" },
    Command { id: "workspace_recall", reads: &["recent"], words: "recent projects project working on continue" },
    Command {
        id: "clipboard_control",
        reads: &["read", "history"],
        words: "clipboard history read uppercase lowercase title case trim pretty json base64 url encode slug sort lines dedupe count make convert \
                turn into in on what's",
    },
    Command { id: "network_scanner", reads: &["scan"], words: "scan network lan on devices wifi local" },
    Command { id: "network_auditor", reads: &["audit"], words: "open ports port network audit listening run" },
    Command { id: "airspace_sentinel", reads: &["scan"], words: "wifi wi fi networks network scan nearby airspace available for" },
    Command { id: "sentry_protocol", reads: &[], words: "arm disarm sentry mode watch room guard desk activate start" },
    Command { id: "biometric_sentinel", reads: &["describe"], words: "at desk look through camera" },
    Command { id: "gesture_control", reads: &[], words: "gesture gestures control read start scan" },
    Command { id: "background_monitor", reads: &["scan"], words: "background apps app watchdog running in run" },
    Command { id: "purge_protocol", reads: &["scan"], words: "clean temp temporary files up free space purge disk on" },
    Command { id: "game_updater", reads: &[], words: "update updates games game for" },
    Command { id: "android_bridge", reads: &["notifications"], words: "phone notifications notification read on from" },
    Command { id: "self_evolution", reads: &["list"], words: "plugins plugin prometheus run execute with" },
    Command {
        id: "computer_settings",
        reads: &[],
        words: "settings setting open show page windows brightness screen display bright brighter dimmer dim brighten roshni up increase raise down \
                decrease lower reduce more less badhao badha zyada jyada kam ghatao max maximum full min minimum lowest half level percent set \
                turn make by bit little dark light night mode theme switch change enable disable activate deactivate toggle use on off chalu band \
                bandh start stop enter exit leave wifi wi fi wireless bluetooth bt mic microphone mike mute unmute silence default audio sound \
                output device speakers headphones headset pc computer laptop go",
    },
    Command {
        id: "connectors",
        reads: &["agenda"],
        words: "schedule calendar agenda meetings meeting events event today tomorrow week today's tomorrow's on for aaj kal hafte whole day",
    },
    Command { id: "kratos_settings", reads: &[], words: "orb make turn set change paint color colour" },
];

/// Verbs a second request in the same sentence starts with.
const VERBS: &[&str] = &[
    "open",
    "launch",
    "close",
    "play",
    "send",
    "set",
    "turn",
    "switch",
    "tell",
    "email",
    "mail",
    "message",
    "call",
    "text",
    "write",
    "type",
    "press",
    "click",
    "search",
    "google",
    "find",
    "show",
    "read",
    "remind",
    "start",
    "stop",
    "save",
    "copy",
    "paste",
    "delete",
    "mute",
    "unmute",
    "pause",
    "share",
    "post",
    "download",
    "summarize",
    "summarise",
    "translate",
    "create",
    "make",
    "take",
    "lock",
    "restart",
    "shut",
    "put",
    "move",
    "minimize",
    "maximize",
    "draft",
    "reply",
    "add",
    "schedule",
    "book",
    "increase",
    "decrease",
    "lower",
    "raise",
    "cancel",
    "check",
    "hit",
    "submit",
    "enter",
    "go",
    "run",
    "upload",
    "install",
    "uninstall",
    "rename",
    "remove",
    "dim",
    "scroll",
    "select",
    "attach",
    "forward",
    "print",
    "commit",
    "push",
    "compare",
    "buy",
    "order",
    "pay",
];

/// Endings of a Hinglish request.
const HINGLISH_ENDS: &[&str] = &["karo", "kholo", "bhejo", "chalao", "bajao", "batao", "lagao", "likho", "dikhao", "dhundo", "do"];

pub(crate) fn tokens(t: &str) -> Vec<String> {
    t.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || ('\u{900}'..='\u{97f}').contains(&c)))
        .map(|w| w.trim_matches('\''))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Every word and number the command carries as a value.
fn values(args: &Value, out: &mut Vec<String>) {
    match args {
        Value::String(s) => out.extend(tokens(s)),
        Value::Number(n) => out.push(n.to_string()),
        Value::Array(items) => items.iter().for_each(|v| values(v, out)),
        Value::Object(map) => map.iter().filter(|(k, _)| *k != "op").for_each(|(_, v)| values(v, out)),
        _ => {}
    }
}

/// A question, whatever its punctuation: "is the wifi on", "kya bluetooth on hai".
pub fn asks(t: &str) -> bool {
    let words = tokens(t);
    let first = words.first().map(String::as_str).unwrap_or("");
    let second = words.get(1).map(String::as_str).unwrap_or("");
    matches!(
        first,
        "what"
            | "what's"
            | "whats"
            | "why"
            | "how"
            | "how's"
            | "is"
            | "are"
            | "am"
            | "was"
            | "does"
            | "did"
            | "should"
            | "who"
            | "who's"
            | "which"
            | "where"
            | "where's"
            | "explain"
            | "describe"
            | "kya"
            | "kyun"
            | "kyu"
            | "kaise"
            | "kab"
            | "kahan"
    ) || (matches!(first, "do" | "when") && matches!(second, "i" | "you" | "we" | "is" | "are" | "does" | "do" | "did" | "will" | "was"))
        || words.last().is_some_and(|w| w == "kya")
}

/// "Don't open Chrome", "Chrome mat kholo".
pub fn forbids(t: &str) -> bool {
    let words = tokens(t);
    let first = words.first().map(String::as_str).unwrap_or("");
    matches!(first, "don't" | "dont" | "never")
        || (first == "do" && words.get(1).is_some_and(|w| w == "not"))
        || words.windows(2).any(|w| {
            matches!(w[0].as_str(), "mat" | "nahi" | "nahin")
                && matches!(
                    w[1].as_str(),
                    "karo" | "karna" | "kar" | "kholo" | "kholna" | "chalao" | "chalana" | "bajao" | "bajana" | "band"
                )
        })
}

/// A second request behind the first: "… and send it to Priya".
pub fn has_tail(t: &str) -> bool {
    let marked = [" and then ", " aur phir ", " and ", " aur ", " then ", " phir ", "; ", ", ", ". "]
        .iter()
        .fold(format!(" {} ", t.to_lowercase()), |t, joiner| t.replace(joiner, " | "));
    marked.split(" | ").skip(1).any(|clause| {
        let words = tokens(clause);
        let first = words.iter().find(|w| !matches!(w.as_str(), "then" | "also" | "please" | "now" | "and" | "to"));
        first.is_some_and(|w| VERBS.contains(&w.as_str()))
            || (words.len() > 1 && words.last().is_some_and(|w| HINGLISH_ENDS.contains(&w.as_str())))
    })
}

/// Whether the sentence `t` (cleaned) is this command and nothing else.
/// `raw` is what the owner said, with its punctuation.
pub fn is_whole(t: &str, raw: &str, id: &str, args: &Value) -> bool {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    let exact = match id {
        // these came from fixed phrases
        "connectors" => op != "agenda",
        "desktop_control" => op.starts_with("ui_connector") || op == "this",
        // calling off a shutdown is matched on the whole sentence already
        "power_controls" => op == "cancel_shutdown",
        "kratos_settings" => args.get("key").and_then(Value::as_str) != Some("orb_color"),
        _ => false,
    };
    // a trigger word only names a capability for the model
    if exact || (op.is_empty() && args.get("query").is_some() && id != "web_search") {
        return true;
    }
    // a second request swallowed by a value: "find the file x and email it to
    // Rahul". What a reminder or a routine will do later may have two parts.
    let later = id == "reminder" || (id == "macro_protocol" && op != "skill_run");
    if !later && tail_in(args) {
        return false;
    }
    // "type hello and …": typed text or the next step, only the model can tell
    let typed = args.get("text").and_then(Value::as_str).filter(|_| id == "desktop_control" && op == "type");
    if typed.is_some_and(|text| tokens(text).iter().any(|w| matches!(w.as_str(), "and" | "then" | "aur" | "phir"))) {
        return false;
    }
    let Some(command) = COMMANDS.iter().find(|c| c.id == id) else {
        return match id {
            "desktop_control" | "open_app" | "browser_control" | "youtube_video" => !asks(t) && !forbids(t),
            "macro_protocol" if matches!(op, "routine_add" | "skill_run") => {
                let words = tokens(t);
                let any = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
                // "when the meeting starts tomorrow" happens once: no routine
                let once = any(&["tomorrow", "tonight", "today", "aaj", "kal"])
                    && !any(&["every", "everyday", "daily", "each", "whenever", "har", "roz", "rozana", "routine"]);
                !asks(t) && !forbids(t) && !any(&["why", "explain"]) && !(op == "routine_add" && once)
            }
            _ => true,
        };
    };
    let words = tokens(t);
    // brightness without a value only asks for it
    let reads = command.reads.contains(&op) || (op == "brightness" && args.get("percent").is_none() && args.get("direction").is_none());
    if !reads && raw.trim_end().ends_with('?') && !words.first().is_some_and(|w| VERBS.contains(&w.as_str()) || w == "volume") {
        return false;
    }
    // "read the screenshot" is about one that is already there
    if op == "capture" && words.iter().any(|w| matches!(w.as_str(), "read" | "look" | "analyze" | "analyse" | "ocr")) {
        return false;
    }
    if id == "quick_timer" && op == "start" && several_timers(&words) {
        return false;
    }
    let mut known = Vec::new();
    values(args, &mut known);
    let disturb = words.iter().any(|w| w == "disturb");
    let timer = id == "quick_timer";
    words.iter().all(|w| {
        let w = w.as_str();
        FILLER.contains(&w)
            || known.iter().any(|k| k == w)
            || command.words.split_whitespace().any(|c| c == w)
            || (reads && ASKING.contains(&w))
            || (disturb && matches!(w, "disturb" | "not" | "mat" | "dnd"))
            || matches!(w, "dnd" | "assist" | "focus") && op == "dnd"
            || (timer && w.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// "5 minutes and one for 10 minutes", "a 5 minute timer and a 10 minute timer".
fn several_timers(words: &[String]) -> bool {
    let count = |of: &[&str]| words.iter().filter(|w| of.contains(&w.as_str())).count();
    let minutes = ["minute", "minutes", "min", "mins"];
    let hours = ["hour", "hours", "hr", "hrs"];
    count(&["timers"]) > 0
        || [&["timer"][..], &["for"], &minutes, &hours].iter().any(|of| count(of) > 1)
        || words.windows(3).any(|w| {
            let next = w[2].as_str();
            w[0] == "and" && w[1] == "one" && !minutes.contains(&next) && !hours.contains(&next) && !next.starts_with("sec")
        })
}

fn tail_in(args: &Value) -> bool {
    match args {
        Value::String(s) => has_tail(s),
        Value::Object(map) => map.iter().filter(|(k, _)| *k != "op").any(|(_, v)| tail_in(v)),
        _ => false,
    }
}

/// What is left after a pleasantry at the start of a sentence.
pub enum Opening<'a> {
    /// Nothing but thanks.
    Thanks,
    /// Nothing but a "good morning".
    Greeting,
    /// A request follows.
    Then(&'a str),
}

/// "Thanks, now send it to Rahul" is a request, not a goodbye.
pub fn opening(t: &str) -> Option<Opening<'_>> {
    const THANKS: &[&str] = &[
        "thank you so much",
        "thank you very much",
        "thank you",
        "thanks a lot",
        "thanks so much",
        "thanks",
        "cheers",
        "shukriya",
        "dhanyavaad",
        "nice work",
        "good job",
        "well done",
    ];
    const GREETINGS: &[&str] = &["good morning", "good afternoon", "good evening"];
    const HELLOS: &[&str] = &["hello", "hey", "hi", "great", "perfect", "nice", "okay", "ok"];
    let rest_of = |phrases: &[&str]| {
        phrases
            .iter()
            .find_map(|p| t.strip_prefix(p))
            .filter(|r| r.is_empty() || r.starts_with(|c: char| !c.is_alphanumeric() && c != '\''))
    };
    let after = |rest: &'_ str| -> usize { t.len() - rest.trim_start_matches([' ', ',', '.', '!', ';', ':', '-']).len() };
    if let Some(rest) = rest_of(THANKS) {
        let mut start = after(rest);
        // "thanks for the help, …"
        if t[start..].starts_with("for ") {
            match t[start..].find([',', '.', ';', '!']) {
                Some(at) => start = after(&t[start + at..]),
                None if !has_tail(&t[start..]) => return Some(Opening::Thanks),
                None => return None,
            }
        }
        let rest = ["and ", "now ", "then ", "but "].iter().fold(&t[start..], |r, w| r.strip_prefix(w).unwrap_or(r));
        return Some(if rest.is_empty() { Opening::Thanks } else { Opening::Then(rest) });
    }
    // a greeting needs its comma: "good morning message for my team" is no greeting
    if let Some(rest) = rest_of(GREETINGS) {
        if rest.is_empty() {
            return Some(Opening::Greeting);
        }
        return rest.starts_with([',', '.', '!', ';']).then(|| Opening::Then(&t[after(rest)..]));
    }
    let rest = rest_of(HELLOS).filter(|r| r.starts_with([',', '.', '!', ';']))?;
    let start = after(rest);
    (start < t.len()).then(|| Opening::Then(&t[start..]))
}

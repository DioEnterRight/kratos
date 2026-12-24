//! Offline intent engine: deterministic understanding of direct commands.
//!
//! It serves two roles. As a *reflex* it executes unambiguous commands
//! ("open spotify", "volume 30", "pause music") in milliseconds without a
//! model round-trip. As the *offline brain* it keeps KRATOS useful when no
//! language model is reachable.

use crate::registry::CAPABILITIES;
use serde_json::{json, Value};

/// What a sentence asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    /// Invoke a capability with arguments.
    Capability { id: &'static str, args: Value },
    /// Answer directly (time, greetings, identity).
    Reply(String),
    /// Latch the hard stop.
    Halt,
    /// Soft stop: cancel everything in flight without latching.
    Stop,
    /// Feedback about how the last action went ("do it faster next time"):
    /// remembered as a preference, never a request to act again.
    Feedback,
    /// Change how the HUD shows its own text ("make the text yellow").
    Appearance(kratos_core::appearance::Change),
    /// Clear the hard stop (only honoured from the local HUD).
    Resume,
    /// Not understood.
    None,
}

/// Context the parser needs to phrase replies.
#[derive(Debug, Clone)]
pub struct IntentContext {
    pub assistant: String,
    pub address: String,
    pub workspaces: Vec<String>,
}

impl Default for IntentContext {
    fn default() -> Self {
        Self {
            assistant: "KRATOS".into(),
            address: "sir".into(),
            workspaces: vec!["coding".into(), "focus".into(), "content".into(), "gaming".into()],
        }
    }
}

/// Lower-case, drop the wake word, politeness and trailing punctuation.
pub fn clean(text: &str) -> String {
    let mut t = text.trim().to_lowercase();
    t = t.trim_end_matches(['.', '!', '?', ',']).to_string();
    t = t.replace(['’', '‘'], "'");
    let prefixes = [
        "hey kratos",
        "ok kratos",
        "okay kratos",
        "kratos",
        "cratos",
        "jarvis",
        "hey jarvis",
        "please",
        "could you please",
        "can you please",
        "could you",
        "can you",
        "would you",
        "will you",
        "kindly",
        "i want you to",
        "i need you to",
        "go ahead and",
        "just",
    ];
    loop {
        let before = t.clone();
        for p in prefixes {
            if let Some(rest) = t.strip_prefix(p) {
                if rest.is_empty() || rest.starts_with([' ', ',', '.', '!', ':', ';']) {
                    t = rest.trim_start_matches([' ', ',', '.', '!', ':', ';']).to_string();
                }
            }
        }
        if t == before {
            break;
        }
    }
    for suffix in [" please", " for me", " now please", " kratos", " right now"] {
        if let Some(rest) = t.strip_suffix(suffix) {
            t = rest.to_string();
        }
    }
    t.trim().to_string()
}

/// "change your voice", "make the orb blue", "autopilot on": the settings tool.
fn settings_intent(t: &str) -> Option<Intent> {
    let set = |key: &str, value: Value| Some(cap("kratos_settings", json!({ "op": "set", "key": key, "value": value })));
    // voice: cycle, or pick one by name ("change your voice to zira")
    const VOICE: &[&str] = &[
        "change your voice",
        "change voice",
        "change the voice",
        "switch your voice",
        "switch voice",
        "switch the voice",
        "next voice",
        "use a different voice",
        "use another voice",
        "try a different voice",
        "try another voice",
        "different voice",
        "awaaz badlo",
        "awaz badlo",
    ];
    for v in VOICE {
        if t == *v {
            return set("voice", json!("next"));
        }
        if let Some(rest) = t.strip_prefix(v).and_then(|r| r.strip_prefix(" to ")) {
            let name = rest.trim_start_matches("the ").trim_end_matches(" voice").trim();
            return set("voice", json!(if name.is_empty() { "next" } else { name }));
        }
    }
    // orb colour
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.contains(&"orb") {
        let colour = words
            .iter()
            .rev()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '#'))
            .find(|w| crate::engine::colour_hex(w).is_some() && (w.starts_with('#') || crate::engine::colour_names().any(|c| c == *w)));
        let verb = matches!(words[0], "make" | "turn" | "set" | "change" | "paint" | "color" | "colour" | "orb") || t.contains("orb colo");
        if let (Some(colour), true) = (colour, verb) {
            return set("orb_color", json!(colour));
        }
    }
    // Autopilot (turning it on still waits for the HUD hold)
    let on = matches!(
        t,
        "autopilot on"
            | "turn on autopilot"
            | "turn autopilot on"
            | "enable autopilot"
            | "engage autopilot"
            | "switch on autopilot"
            | "start autopilot"
    );
    let off = matches!(
        t,
        "autopilot off"
            | "turn off autopilot"
            | "turn autopilot off"
            | "disable autopilot"
            | "disengage autopilot"
            | "switch off autopilot"
            | "stop autopilot"
    );
    if on || off {
        return set("autopilot", json!(on));
    }
    None
}

fn cap(id: &'static str, args: Value) -> Intent {
    Intent::Capability { id, args }
}

fn strip_any<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for p in prefixes {
        if let Some(rest) = text.strip_prefix(p) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

/// The part of the original (case-preserving) text after `keyword`, falling
/// back to the cleaned remainder when byte offsets would not line up.
fn original_after(original: &str, keyword: &str, cleaned_rest: &str) -> String {
    let lower = original.to_lowercase();
    if lower.len() == original.len() {
        if let Some(pos) = lower.find(keyword) {
            let rest = original[pos + keyword.len()..].trim();
            let rest = rest.trim_end_matches(['.', '!', '?']);
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    cleaned_rest.to_string()
}

fn first_number(text: &str) -> Option<u64> {
    text.split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty()).and_then(|s| s.parse().ok())
}

fn looks_like_url(text: &str) -> bool {
    let t = text.trim();
    if t.contains(' ') {
        return false;
    }
    t.starts_with("http://")
        || t.starts_with("https://")
        || t.starts_with("www.")
        || [".com", ".org", ".net", ".io", ".dev", ".ai", ".in", ".co", ".app", ".gg", ".tv"]
            .iter()
            .any(|tld| t.ends_with(tld) || t.contains(&format!("{tld}/")))
}

pub(crate) const SETTINGS_PAGES: &[&str] = &[
    "bluetooth",
    "display",
    "sound",
    "wifi",
    "wi-fi",
    "network",
    "power",
    "battery",
    "update",
    "windows update",
    "apps",
    "privacy",
    "notifications",
    "personalization",
    "themes",
    "mouse",
    "keyboard",
    "storage",
    "about",
    "camera",
    "microphone",
    "default apps",
    "printers",
    "vpn",
    "proxy",
    "time",
    "language",
    "accounts",
    "focus",
    "night light",
    "multitasking",
    "gaming",
    "accessibility",
];

/// Sites the fast path opens directly (one launch, no navigation step).
const SITES: &[(&str, &str)] = &[
    ("youtube", "https://www.youtube.com"),
    ("you tube", "https://www.youtube.com"),
    ("yt", "https://www.youtube.com"),
    ("google", "https://www.google.com"),
    ("gmail", "https://mail.google.com"),
    ("google mail", "https://mail.google.com"),
    ("github", "https://github.com"),
    ("git hub", "https://github.com"),
    ("instagram", "https://www.instagram.com"),
    ("insta", "https://www.instagram.com"),
    ("whatsapp web", "https://web.whatsapp.com"),
    ("web whatsapp", "https://web.whatsapp.com"),
    ("spotify web", "https://open.spotify.com"),
    ("web spotify", "https://open.spotify.com"),
    ("facebook", "https://www.facebook.com"),
    ("twitter", "https://x.com"),
    ("linkedin", "https://www.linkedin.com"),
    ("netflix", "https://www.netflix.com"),
    ("amazon", "https://www.amazon.in"),
    ("chatgpt", "https://chatgpt.com"),
    ("chat gpt", "https://chatgpt.com"),
    ("reddit", "https://www.reddit.com"),
    ("google drive", "https://drive.google.com"),
    ("drive", "https://drive.google.com"),
    ("google maps", "https://www.google.com/maps"),
    ("roblox", "https://www.roblox.com"),
];

/// Browsers the fast path can launch with a URL argument.
const BROWSERS: &[(&str, &str)] = &[
    ("chrome", "chrome"),
    ("google chrome", "chrome"),
    ("edge", "msedge"),
    ("microsoft edge", "msedge"),
    ("firefox", "firefox"),
    ("brave", "brave"),
    ("browser", ""),
];

fn site_url(name: &str) -> Option<&'static str> {
    let n = name.trim().trim_start_matches("the ").trim_end_matches(" website").trim_end_matches(" site").trim();
    SITES.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
}

fn browser_named(name: &str) -> Option<&'static str> {
    let n = name.trim().trim_start_matches("the ").trim();
    BROWSERS.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
}

/// Percent-encode a search query for a URL.
fn url_query(q: &str) -> String {
    let mut out = String::new();
    for b in q.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// One clause of a compound web command.
enum WebClause {
    Browser(&'static str),
    Url(String),
    Play(String),
}

/// Strip an English or Hinglish verb around a clause ("open X", "X kholo",
/// "go to X", "X chalao", "X pe jao").
fn clause_object(clause: &str) -> (&str, bool) {
    let c = clause.trim();
    for verb in
        [" kholo", " khol do", " khol", " chalao", " chala do", " chala", " pe jao", " par jao", " open karo", " open kar do", " kholna"]
    {
        if let Some(rest) = c.strip_suffix(verb) {
            return (rest.trim(), true);
        }
    }
    for verb in ["open up ", "open ", "launch ", "start ", "go to ", "goto ", "navigate to ", "visit ", "take me to ", "show me ", "then "]
    {
        if let Some(rest) = c.strip_prefix(verb) {
            return (rest.trim(), true);
        }
    }
    (c, false)
}

fn web_clause(clause: &str) -> Option<WebClause> {
    let c = clause.trim().trim_start_matches("then ").trim();
    // play X on youtube / youtube pe X chalao / X youtube pe bajao
    for (pre, post) in [("play ", " on youtube"), ("play ", " in youtube"), ("search ", " on youtube")] {
        if let Some(q) = c.strip_prefix(pre).and_then(|r| r.strip_suffix(post)) {
            return Some(WebClause::Play(q.trim().to_string()));
        }
    }
    for marker in ["youtube pe ", "youtube par ", "youtube mein ", "youtube me "] {
        if let Some(rest) = c.strip_prefix(marker) {
            for verb in [" chalao", " chala do", " bajao", " baja do", " lagao", " laga do", " play karo", " search karo"] {
                if let Some(q) = rest.strip_suffix(verb) {
                    return Some(WebClause::Play(q.trim().to_string()));
                }
            }
        }
    }
    for marker in [" youtube pe ", " youtube par ", " on youtube "] {
        if let Some((q, verb)) = c.split_once(marker) {
            if matches!(verb.trim(), "chalao" | "chala do" | "bajao" | "baja do" | "lagao" | "laga do" | "play karo" | "play") {
                return Some(WebClause::Play(q.trim().trim_start_matches("play ").to_string()));
            }
        }
    }
    if let Some(q) = c.strip_prefix("search ").and_then(|r| r.strip_suffix(" on google")) {
        return Some(WebClause::Url(format!("https://www.google.com/search?q={}", url_query(q))));
    }
    let (object, _verb) = clause_object(c);
    if let Some(browser) = browser_named(object) {
        return Some(WebClause::Browser(browser));
    }
    site_url(object).map(|u| WebClause::Url(u.to_string()))
}

/// "open chrome and then youtube", "chrome kholo aur youtube chalao",
/// "youtube kholo", "open gmail in edge": one launch of the browser with the
/// URL as its argument (or the default browser on the URL) — never
/// open-then-navigate. `None` unless every clause is understood.
fn web_fast_path(t: &str) -> Option<Intent> {
    let normalized = t.replace(" and then ", " | ").replace(" aur phir ", " | ").replace(" aur fir ", " | ");
    let normalized = normalized.replace(" and ", " | ").replace(" aur ", " | ").replace(" then ", " | ").replace(", ", " | ");
    let mut parts: Vec<String> = normalized.split(" | ").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    // "open youtube in chrome" / "youtube chrome mein kholo"
    if parts.len() == 1 {
        for sep in [" in ", " on ", " with ", " mein ", " me "] {
            if let Some((a, b)) = parts[0].clone().split_once(sep) {
                let (b_obj, _) = clause_object(b);
                if browser_named(b_obj).is_some_and(|x| !x.is_empty()) && web_clause(a).is_some() {
                    parts = vec![b_obj.to_string(), a.to_string()];
                    break;
                }
            }
        }
    }
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut browser: Option<&'static str> = None;
    let mut url: Option<String> = None;
    let mut play: Option<String> = None;
    for part in &parts {
        match web_clause(part)? {
            WebClause::Browser(b) => browser = Some(b).filter(|b| !b.is_empty()).or(browser),
            WebClause::Url(u) => {
                if url.replace(u).is_some() {
                    return None;
                }
            }
            WebClause::Play(q) => play = Some(q),
        }
    }
    if let Some(q) = play.filter(|q| !q.is_empty()) {
        return Some(match browser {
            Some(b) => cap(
                "open_app",
                json!({"op": "open", "app": b, "args": [format!("https://www.youtube.com/results?search_query={}", url_query(&q))]}),
            ),
            None => cap("youtube_video", json!({"op": "play", "query": q})),
        });
    }
    match (browser, url) {
        (Some(b), Some(u)) => Some(cap("open_app", json!({"op": "open", "app": b, "args": [u]}))),
        (None, Some(u)) => Some(cap("browser_control", json!({"op": "open", "url": u}))),
        // a lone browser ("open chrome", "chrome kholo") is an ordinary app launch
        (Some(b), None) if parts.len() == 1 => Some(cap("open_app", json!({"op": "open", "app": b}))),
        _ => None,
    }
}

/// Feedback about the way KRATOS just did something ("do it faster next
/// time", "that was slow"). It is never an instruction to repeat the action.
pub fn is_feedback(cleaned: &str) -> bool {
    let t = cleaned.trim();
    if t.contains("remind") || crate::whole::asks(t) {
        return false;
    }
    let pace = ["faster", "quicker", "slow", "too long", "speed up", "hurry"].iter().any(|w| t.contains(w));
    if t.contains("next time") {
        // about how I work, not about the next time something happens
        let words = crate::whole::tokens(t);
        let manner =
            ["better", "louder", "quieter", "shorter", "softer", "sooner", "properly"].iter().any(|m| words.iter().any(|w| w == m));
        let mine = ["do it", "do that", "be", "don't", "please"].iter().any(|v| {
            let rest = t.trim_start_matches("next time").trim_start_matches([',', ' ']);
            rest.strip_prefix(v).is_some_and(|r| r.is_empty() || r.starts_with(' '))
        });
        return words.len() <= 10 && (pace || (manner && mine));
    }
    pace && (t.starts_with("do it")
        || t.starts_with("be ")
        || t.starts_with("that was")
        || t.starts_with("that's")
        || t.starts_with("it was")
        || t.starts_with("you were")
        || t.starts_with("you're")
        || t.starts_with("you are")
        || t.starts_with("too ")
        || t.starts_with("way too")
        || t.starts_with("took")
        || t.starts_with("faster")
        || t.starts_with("quicker")
        || t.starts_with("you took")
        || t.starts_with("it took")
        || t.starts_with("that took"))
}

/// "any new mail", "what's on my calendar today", "mera aaj ka schedule".
/// "make a connector for notion.so" → the site ("notion.so"). The build
/// itself always waits for the local confirmation card.
fn build_connector_site(t: &str) -> Option<String> {
    let verbs = ["make", "build", "create", "generate", "set up", "setup"];
    let rest = verbs.iter().find_map(|v| t.strip_prefix(v))?.trim_start();
    let rest = ["an ", "a ", "me a ", "me an ", "me "].iter().find_map(|p| rest.strip_prefix(p)).unwrap_or(rest);
    let rest = ["api connector", "connector"].iter().find_map(|p| rest.strip_prefix(p))?;
    let site = ["for ", "to ", "from ", "of "].iter().find_map(|p| rest.trim_start().strip_prefix(p))?;
    let site = site.trim().trim_start_matches("the ").trim_end_matches(" website").trim_end_matches(" site").trim();
    let site = site.replace(" dot ", ".");
    (!site.is_empty() && site.contains('.') && !site.contains(char::is_whitespace)).then_some(site)
}

fn connector_intent(t: &str) -> Option<Value> {
    let t = t.trim_end_matches(['?', '.', '!']).trim();
    if let Some(site) = build_connector_site(t) {
        return Some(json!({ "op": "build", "site": site }));
    }
    let mail = [
        "any new mail",
        "any new mails",
        "any new email",
        "any new emails",
        "any mail",
        "any emails",
        "check my mail",
        "check my email",
        "check mail",
        "check email",
        "check my inbox",
        "new mail",
        "new mails",
        "unread mail",
        "unread emails",
        "do i have mail",
        "do i have any mail",
        "do i have new mail",
        "did i get any mail",
        "did i get any email",
        "read my inbox",
        "koi naya mail",
        "koi mail aaya",
        "mera mail check karo",
        "mail check karo",
        "inbox check karo",
    ];
    if mail.contains(&t) {
        return Some(json!({ "op": "inbox" }));
    }
    let schedule_words = ["schedule", "calendar", "agenda", "meetings", "events"];
    let asks = [
        "what's on my",
        "whats on my",
        "what is on my",
        "what's my",
        "whats my",
        "what is my",
        "show my",
        "my",
        "mera",
        "meri",
        "aaj ka",
        "kal ka",
        "is hafte ka",
        "check my",
    ];
    if schedule_words.iter().any(|w| t.contains(w))
        && (asks.iter().any(|a| t.starts_with(a)) || t.starts_with("today's") || t.starts_with("tomorrow's"))
    {
        // "set a meeting" / "add to my calendar" are writes for the model, not this read.
        if ["add ", "create ", "set ", "book ", "schedule a", "schedule an", "cancel", "delete", "move ", "banao", "daalo"]
            .iter()
            .any(|w| t.contains(w))
        {
            return None;
        }
        let range = if t.contains("tomorrow") || t.contains("kal") {
            "tomorrow"
        } else if t.contains("week") || t.contains("hafte") {
            "week"
        } else {
            "today"
        };
        return Some(json!({ "op": "agenda", "range": range }));
    }
    None
}

/// "Remind me …" in its forms. `Some(false)`: it speaks of reminding but is no
/// request to store one here ("remind me what he said", "… yaad dilana").
fn reminder_request(t: &str) -> Option<bool> {
    if let Some(rest) = t.strip_prefix("remind me") {
        let next = rest.split_whitespace().next().unwrap_or("");
        return Some(!matches!(next, "" | "what" | "who" | "how" | "where" | "why" | "which" | "whose" | "of"));
    }
    if ["set a reminder", "set reminder", "add a reminder", "create a reminder", "make a reminder"].iter().any(|p| t.starts_with(p)) {
        return Some(true);
    }
    if let Some(rest) = t.strip_prefix("reminder ") {
        return Some(!rest.trim().is_empty() && !matches!(rest.trim(), "list" | "settings"));
    }
    let hindi = ["yaad dila", "yaad dilana", "yaad dilao", "yad dila", "remind kar"].iter().any(|p| t.contains(p));
    (hindi || t.starts_with("don't let me forget")).then_some(false)
}

/// "Cancel the shutdown", "don't restart the PC", "shutdown mat karo": the
/// whole sentence calls off a shutdown or restart and says nothing else.
fn calls_off_power(t: &str) -> bool {
    let t = t.replace("shutting down", "shutdown").replace("shut down", "shutdown").replace("do not", "dont").replace("don't", "dont");
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let power = |w: &str| matches!(w, "shutdown" | "restart" | "restarting" | "reboot" | "rebooting");
    let off = |w: &str| matches!(w, "cancel" | "stop" | "abort" | "dont" | "halt");
    let off_after = |w: &str| matches!(w, "cancel" | "mat" | "nahi" | "nahin" | "roko" | "ruko" | "rok" | "stop" | "abort");
    let filler = |w: &str| {
        let object = matches!(w, "the" | "my" | "this" | "that" | "a" | "it" | "pc" | "computer" | "system" | "laptop" | "windows");
        object || matches!(w, "pending" | "scheduled" | "kratos" | "please" | "now" | "karo" | "kar" | "kro" | "do" | "ko" | "no" | "wait")
    };
    let Some(at) = words.iter().position(|w| power(w)) else { return false };
    // "stop and restart the PC" asks for a restart: "and" is no filler
    let called_off = words[..at].iter().any(|w| off(w)) || words[at + 1..].iter().any(|w| off_after(w));
    called_off && words.iter().all(|w| power(w) || off(w) || off_after(w) || filler(w))
}

/// Understand one utterance. A command is returned only when the sentence is
/// clearly and completely that command ([`crate::whole`]); everything else is
/// [`Intent::None`] and belongs to the language model.
pub fn parse(text: &str, ctx: &IntentContext) -> Intent {
    let t = clean(text);
    let (said, intent) = match crate::whole::opening(&t) {
        // "thanks, now send it to Rahul": the request counts, not the thanks
        Some(crate::whole::Opening::Then(rest)) if kratos_core::stop_command(text).is_none() => (rest, propose(rest, ctx)),
        _ => (t.as_str(), propose(text, ctx)),
    };
    match intent {
        Intent::Capability { id, ref args } if !crate::whole::is_whole(said, text, id, args) => Intent::None,
        intent => intent,
    }
}

/// The best local reading of a sentence for the time no model can be reached.
/// It may look something up on a loose match, but never change anything.
pub fn guess(text: &str, ctx: &IntentContext) -> Intent {
    let looks = |id: &str, args: &Value| kratos_core::tool_lane::capability_lane(id, args) == kratos_core::tool_lane::Lane::Read;
    match parse(text, ctx) {
        // a trigger word only names a capability for the model, and there is none
        Intent::Capability { id, ref args }
            if id != "web_search" && args.get("op").is_none() && args.get("query").is_some() && !looks(id, args) =>
        {
            Intent::None
        }
        Intent::None => match propose(text, ctx) {
            Intent::Capability { id, args }
                if looks(id, &args) && !crate::whole::forbids(&clean(text)) && !crate::whole::has_tail(&clean(text)) =>
            {
                Intent::Capability { id, args }
            }
            _ => Intent::None,
        },
        intent => intent,
    }
}

/// What a sentence looks like by its words. Not enough to act on: see [`parse`].
fn propose(text: &str, ctx: &IntentContext) -> Intent {
    let t = clean(text);
    if t.is_empty() {
        return Intent::Reply(format!("At your service, {}.", ctx.address));
    }
    let a = &ctx.address;

    // ---- safety --------------------------------------------------------------
    // before the stop words: "cancel the PC shutdown" must reach the shutdown
    if calls_off_power(&t) {
        return Intent::Capability { id: "power_controls", args: json!({ "op": "cancel_shutdown" }) };
    }
    match kratos_core::stop_command(text) {
        Some(kratos_core::StopWord::Hard) => return Intent::Halt,
        Some(kratos_core::StopWord::Soft) => return Intent::Stop,
        None => {}
    }
    if is_feedback(&t) {
        return Intent::Feedback;
    }
    if let Some(change) = kratos_core::appearance::parse(&t) {
        return Intent::Appearance(change);
    }
    if matches!(
        t.as_str(),
        "resume" | "resume control" | "resume operations" | "release the brake" | "unlock controls" | "you may continue"
    ) {
        return Intent::Resume;
    }
    // ---- a reminder never runs now, whatever it is about ----
    match reminder_request(&t) {
        Some(true) => {
            let raw = ["set a reminder", "set reminder", "add a reminder", "create a reminder", "make a reminder"]
                .iter()
                .find_map(|p| t.strip_prefix(p))
                .map_or_else(|| t.clone(), |rest| format!("remind me{rest}"));
            return crate::routines::nl::intent_for(&t).unwrap_or_else(|| cap("reminder", json!({"op": "add", "text": raw})));
        }
        // "har roz 9 baje yaad dilana" can still be a routine; the rest is for the model
        Some(false) => return crate::routines::nl::intent_for(&t).unwrap_or(Intent::None),
        None => {}
    }
    // ---- rewind, desks, cloak, receipts, "this" and "there" (local) ----------
    if let Some(intent) = crate::signature::nl::intent_for(&t) {
        return intent;
    }
    // ---- sounds, throwing a window, "what did I miss" ----
    if let Some(intent) = crate::sense::phrase(&t) {
        return intent;
    }
    // ---- screen drawing: "circle the send button in red", "clear the screen" ----
    if let Some(intent) = draw_intent(&t) {
        return intent;
    }
    // ---- memory commands (local: recall, remember, forget, mode) --------------
    if let Some(memory) = crate::memory_pipeline::command_intent(&t) {
        return memory;
    }
    // ---- the paired phone: "ring my phone", "mera phone dhundo" ---------------
    if let Some(args) = phone_intent(&t).or_else(|| on_phone_intent(&t)) {
        return cap("phone_link", args);
    }
    // "... on my phone" is never about this PC: the model works on the phone
    if phone_place(&t).is_some_and(|(_, sure)| sure) {
        return Intent::None;
    }
    // ---- KRATOS's own settings: voice, orb colour, Autopilot ------------------
    if let Some(intent) = settings_intent(&t) {
        return intent;
    }
    // ---- UI connectors: "learn <app>" files the confirmation card, never explores by itself ----
    // A domain ("make a connector for notion.so") is an API connector build, handled below.
    if build_connector_site(&t).is_none() {
        if let Some(args) = crate::uiconn::connector_intent(&t) {
            return cap("desktop_control", args);
        }
    }
    // ---- routines, alerts and system controls (fast local path) -------------
    if let Some(intent) = crate::routines::nl::intent_for(&t).or_else(|| crate::sysctl::parse(&t)) {
        return intent;
    }

    // ---- conversation --------------------------------------------------------
    if matches!(t.as_str(), "hi" | "hello" | "hey" | "yo" | "hello there" | "you there" | "are you there" | "wake up" | "daddy's home") {
        return Intent::Reply(format!("Online and at your service, {a}. What do you need?"));
    }
    match crate::whole::opening(&t) {
        Some(crate::whole::Opening::Greeting) => return cap("proactive", json!({"op": "briefing"})),
        Some(crate::whole::Opening::Thanks) => return Intent::Reply(format!("Always a pleasure, {a}.")),
        _ => {}
    }
    if matches!(
        t.as_str(),
        "who are you"
            | "what are you"
            | "who are you exactly"
            | "what's your name"
            | "whats your name"
            | "what is your name"
            | "introduce yourself"
            | "tum kaun ho"
            | "aap kaun ho"
            | "aap kaun hain"
            | "tumhara naam kya hai"
            | "aapka naam kya hai"
    ) {
        return Intent::Reply(kratos_core::firsthour::identity(&ctx.assistant));
    }
    if matches!(
        t.as_str(),
        "help" | "what can you do" | "what all can you do" | "capabilities" | "list your capabilities" | "tum kya kar sakte ho"
    ) {
        return Intent::Reply(kratos_core::firsthour::HELP.to_string());
    }
    if matches!(
        t.as_str(),
        "time"
            | "what time is it"
            | "what's the time"
            | "whats the time"
            | "what is the time"
            | "tell me the time"
            | "current time"
            | "kitne baje hain"
            | "kitne baje hai"
            | "kitna baja hai"
            | "time kya hua hai"
            | "kya time hua hai"
    ) {
        let now = chrono::Local::now();
        return Intent::Reply(format!("It's {}, {a}.", now.format("%H:%M")));
    }
    if matches!(
        t.as_str(),
        "date"
            | "today's date"
            | "what's the date"
            | "whats the date"
            | "what is the date"
            | "what's the date today"
            | "what is the date today"
            | "what's today's date"
            | "what is today's date"
            | "what day is it"
            | "what day is it today"
            | "aaj ki date kya hai"
            | "aaj kya date hai"
            | "aaj kaunsa din hai"
    ) {
        let now = chrono::Local::now();
        return Intent::Reply(format!("Today is {}, {a}.", now.format("%A, %d %B %Y")));
    }

    // ---- connectors: mail and calendar (English + Hinglish) ---------------------
    if let Some(args) = connector_intent(&t) {
        return cap("connectors", args);
    }

    // ---- briefing / system ----------------------------------------------------
    if matches!(
        t.as_str(),
        "brief me" | "briefing" | "status report" | "morning briefing" | "daily briefing" | "what did i miss" | "catch me up" | "sitrep"
    ) {
        return cap("proactive", json!({"op": "briefing"}));
    }
    if t.contains("system status")
        || t.contains("system stats")
        || t.contains("system health")
        || t.contains("vitals")
        || t.contains("cpu usage")
        || t.contains("memory usage")
        || t.contains("ram usage")
        || t.starts_with("how's my pc")
        || t.starts_with("how is my pc")
        || t.starts_with("how's my computer")
        || t.starts_with("how is my computer")
        || t == "diagnostics"
        || t == "run diagnostics"
    {
        return cap("system_monitor", json!({"op": "snapshot"}));
    }
    if t.contains("top processes")
        || t.contains("what's using my cpu")
        || t.contains("what is using my cpu")
        || t.contains("what's using my memory")
        || t.contains("heaviest apps")
    {
        return cap("process_manager", json!({"op": "list", "limit": 8}));
    }

    // ---- audio / media --------------------------------------------------------
    if matches!(
        t.as_str(),
        "mute"
            | "mute audio"
            | "mute the volume"
            | "mute the sound"
            | "silence"
            | "mute karo"
            | "awaaz band karo"
            | "awaz band karo"
            | "volume band karo"
    ) {
        return cap("audio_matrix", json!({"op": "mute"}));
    }
    if t == "unmute" || t == "unmute audio" {
        return cap("audio_matrix", json!({"op": "unmute"}));
    }
    if let Some(intent) = volume_intent(&t) {
        return intent;
    }
    if t.contains("what's playing")
        || t.contains("what is playing")
        || t == "kya chal raha hai"
        || t.contains("what song is this")
        || t.contains("now playing")
    {
        return cap("media_controller", json!({"op": "now_playing"}));
    }
    if matches!(t.as_str(), "next" | "skip" | "next track" | "next song" | "skip track" | "skip song" | "skip this song") {
        return cap("media_controller", json!({"op": "next"}));
    }
    if matches!(t.as_str(), "previous" | "previous track" | "previous song" | "last song" | "go back a song") {
        return cap("media_controller", json!({"op": "previous"}));
    }
    if matches!(
        t.as_str(),
        "pause"
            | "pause music"
            | "pause the music"
            | "pause media"
            | "play"
            | "play music"
            | "resume music"
            | "resume the music"
            | "play pause"
    ) {
        return cap("media_controller", json!({"op": "play_pause"}));
    }
    if t == "stop music" || t == "stop the music" || t == "stop playback" {
        return cap("media_controller", json!({"op": "stop"}));
    }

    // ---- one-launch web fast path ("open chrome and then youtube", Hinglish) ------
    if let Some(intent) = web_fast_path(&t) {
        return intent;
    }

    // ---- app pack: pre-built app actions, deep links, settings pages, skills ----
    if let Some(intent) = crate::apppack::router::route_intent(&t) {
        return intent;
    }

    // ---- youtube / web -----------------------------------------------------------
    if let Some(q) = t.strip_prefix("play ").and_then(|r| r.strip_suffix(" on youtube")) {
        return cap("youtube_video", json!({"op": "play", "query": q}));
    }
    if let Some(q) = strip_any(&t, &["youtube ", "search youtube for ", "find on youtube "]) {
        return cap("youtube_video", json!({"op": "search", "query": q}));
    }
    if let Some(q) =
        strip_any(&t, &["search the web for ", "search for ", "search ", "google ", "look up ", "find info on ", "find information about "])
    {
        return cap("web_search", json!({"query": q, "limit": 5}));
    }
    if t.starts_with("weather")
        || t.contains("the weather")
        || t.contains("temperature")
        || t.contains("forecast")
        || t.contains("going to rain")
    {
        let place = t
            .split(" in ")
            .nth(1)
            .or_else(|| t.split(" for ").nth(1))
            .map(|p| p.trim().trim_end_matches(" today").to_string())
            .filter(|p| !p.is_empty() && p != "today");
        // the local answer is about today, here or in one named place
        let words = crate::whole::tokens(&t);
        const OTHER_DAY: &[&str] = &[
            "tomorrow",
            "kal",
            "parso",
            "weekend",
            "week",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
            "yesterday",
            "next",
            "later",
            "hourly",
        ];
        const INDOORS: &[&str] = &["cpu", "gpu", "pc", "laptop", "computer", "fan", "room", "oven", "body", "water"];
        if words.iter().any(|w| OTHER_DAY.contains(&w.as_str()) || INDOORS.contains(&w.as_str())) {
            return Intent::None;
        }
        return cap("weather_report", json!({"op": "now", "place": place}));
    }

    // ---- screen ------------------------------------------------------------------
    if t.contains("screenshot") || t.contains("capture the screen") || t.contains("capture my screen") || t.contains("snap the screen") {
        return cap("screen_processor", json!({"op": "capture"}));
    }
    if t.contains("read my screen")
        || t.contains("read the screen")
        || t.contains("what's on my screen")
        || t.contains("what is on my screen")
        || t.contains("what's on the screen")
        || t == "ocr"
        || t.contains("look at my screen")
        || t.contains("analyze my screen")
    {
        return cap("screen_processor", json!({"op": "describe"}));
    }

    // ---- reminders / timers / memory -----------------------------------------------
    if t.contains("my reminders") || t.contains("list reminders") || t.contains("any reminders") || t == "reminders" {
        return cap("reminder", json!({"op": "list"}));
    }
    if t.contains("pomodoro") && (t.starts_with("stop") || t.starts_with("cancel") || t.starts_with("end")) {
        return cap("quick_timer", json!({"op": "cancel"}));
    }
    if t.contains("pomodoro") {
        return cap("quick_timer", json!({"op": "start", "duration": "25 minutes", "label": "pomodoro"}));
    }
    if t.contains("cancel the timer") || t.contains("cancel timer") || t.contains("stop the timer") || t.contains("stop timer") {
        return cap("quick_timer", json!({"op": "cancel"}));
    }
    if t.contains("timer") {
        if let Some(d) = crate::timeparse::parse_duration(&t.replace("timer", " ").replace("set a", " ").replace("start a", " ")) {
            return cap("quick_timer", json!({"op": "start", "seconds": d.as_secs()}));
        }
        let asks = !(t.starts_with("start") || t.starts_with("set") || t.starts_with("create") || t.starts_with("make"));
        if asks && (t.contains("timers") || t.contains("how long") || t.contains("time left")) {
            return cap("quick_timer", json!({"op": "list"}));
        }
    }
    if let Some(fact) = strip_any(&t, &["remember that ", "remember ", "note that ", "make a note that ", "don't forget that "])
        .filter(|_| !t.starts_with("remember to "))
    {
        return cap("cerebro_memory", json!({"op": "remember", "content": fact, "kind": "note", "importance": 0.7}));
    }
    if let Some(q) = strip_any(&t, &["what do you know about ", "what do you remember about ", "recall ", "do you remember "]) {
        return cap("cerebro_memory", json!({"op": "recall", "query": q}));
    }

    // ---- workspace presets ----------------------------------------------------------
    if t.contains("war room")
        || t.contains("battle station")
        || t.contains("tile my windows")
        || t.contains("tile windows")
        || t.contains("arrange my windows")
    {
        return cap("war_room", json!({"op": "engage"}));
    }
    for name in &ctx.workspaces {
        let n = name.to_lowercase();
        if t == n
            || t == format!("{n} mode")
            || t == format!("{n} setup")
            || t == format!("{n} matrix")
            || t == format!("engage {n} mode")
            || t == format!("activate {n} mode")
            || t == format!("start {n} mode")
        {
            return cap("workspace_matrix", json!({"op": "apply", "name": name}));
        }
    }

    // ---- settings / apps / windows -----------------------------------------------
    for page in SETTINGS_PAGES {
        if t == format!("{page} settings")
            || t == format!("open {page} settings")
            || t == format!("open the {page} settings")
            || t == format!("show {page} settings")
        {
            return cap("computer_settings", json!({"op": "open", "page": page}));
        }
    }
    if t == "open settings" || t == "settings" {
        return cap("computer_settings", json!({"op": "open", "page": "home"}));
    }
    if let Some(name) = strip_any(&t, &["switch to ", "focus on ", "bring up "]).filter(|n| looks_like_app_name(n)) {
        return cap("desktop_control", json!({"op": "focus", "title": name}));
    }
    if let Some(name) = strip_any(&t, &["minimize ", "minimise "]).filter(|n| looks_like_app_name(n)) {
        return cap("desktop_control", json!({"op": "minimize", "title": name}));
    }
    if let Some(name) = strip_any(&t, &["maximize ", "maximise "]).filter(|n| looks_like_app_name(n)) {
        return cap("desktop_control", json!({"op": "maximize", "title": name}));
    }
    if let Some(rest) = t.strip_prefix("type ") {
        let typed = original_after(text, "type ", rest);
        return cap("desktop_control", json!({"op": "type", "text": typed}));
    }

    // ---- power ------------------------------------------------------------------------
    if t.starts_with("lock")
        && (t.contains("pc") || t.contains("computer") || t.contains("screen") || t.contains("workstation") || t == "lock")
    {
        return cap("power_controls", json!({"op": "lock"}));
    }
    if t.contains("performance mode") || t.contains("overdrive") || t.contains("high performance") || t.contains("turbo mode") {
        return cap("power_controls", json!({"op": "plan", "performance": true}));
    }
    if t.contains("balanced mode") || t.contains("power saving") || t.contains("eco mode") {
        return cap("power_controls", json!({"op": "plan", "performance": false}));
    }
    if t.contains("trim memory") || t.contains("free up memory") || t.contains("free memory") {
        return cap("power_controls", json!({"op": "trim"}));
    }
    if t.contains("battery") {
        return cap("power_controls", json!({"op": "battery"}));
    }
    for (phrase, op) in [
        ("shut down", "shutdown"),
        ("shutdown", "shutdown"),
        ("restart", "restart"),
        ("reboot", "restart"),
        ("go to sleep", "sleep"),
        ("sleep mode", "sleep"),
    ] {
        if t.contains(phrase)
            && (t.contains("computer") || t.contains("pc") || t.contains("system") || t.contains("machine") || t == phrase)
        {
            return cap("power_controls", json!({"op": op}));
        }
    }

    // ---- files / code ------------------------------------------------------------------
    if t.contains("organize my desktop")
        || t.contains("organise my desktop")
        || t.contains("clean up my desktop")
        || t.contains("clean my desktop")
        || t.contains("organize the desktop")
    {
        let apply = t.ends_with(" now") || t.contains("confirm") || t.contains("do it");
        return cap("file_controller", json!({"op": "organize", "dry_run": !apply}));
    }
    if t.contains("undo organize") || t.contains("undo the organize") || t.contains("undo desktop") {
        return cap("file_controller", json!({"op": "undo"}));
    }
    if let Some(q) = strip_any(&t, &["find file ", "find files ", "find the file ", "where is the file ", "locate file ", "locate "]) {
        return cap("file_controller", json!({"op": "search", "query": q}));
    }
    if t.contains("git status") || t.contains("uncommitted") || t.contains("repo status") || t.contains("repository status") {
        return cap("git_sentinel", json!({"op": "scan"}));
    }
    if t.contains("recent projects")
        || t.contains("where was i")
        || t.contains("what was i working on")
        || t.contains("continue my project")
    {
        return cap("workspace_recall", json!({"op": "recent"}));
    }

    // ---- clipboard -----------------------------------------------------------------------
    if t.contains("clipboard history") {
        return cap("clipboard_control", json!({"op": "history"}));
    }
    if t.contains("clipboard") {
        for kind in
            ["uppercase", "lowercase", "title case", "trim", "pretty json", "base64", "url encode", "slug", "sort lines", "dedupe", "count"]
        {
            if t.contains(kind) {
                return cap("clipboard_control", json!({"op": "transform", "kind": kind.replace(' ', "_")}));
            }
        }
        return cap("clipboard_control", json!({"op": "read"}));
    }

    // ---- network / security -----------------------------------------------------------------
    if t.contains("scan the network")
        || t.contains("scan my network")
        || t.contains("scan network")
        || t.contains("who's on my network")
        || t.contains("devices on my network")
        || t.contains("lan scan")
    {
        return cap("network_scanner", json!({"op": "scan"}));
    }
    if t.contains("open ports") || t.contains("network audit") || t.contains("listening ports") {
        return cap("network_auditor", json!({"op": "audit"}));
    }
    if t.contains("wifi networks")
        || t.contains("wi-fi networks")
        || t.contains("scan wifi")
        || t.contains("scan wi-fi")
        || t.contains("airspace")
        || t.contains("nearby networks")
    {
        return cap("airspace_sentinel", json!({"op": "scan"}));
    }
    // before the arm rule: "disarm sentry" holds "arm sentry"
    if t.contains("disarm") {
        return cap("sentry_protocol", json!({"op": "disarm"}));
    }
    if t.contains("arm sentry") || t.contains("sentry mode") || t.contains("watch the room") || t.contains("guard my desk") {
        return cap("sentry_protocol", json!({"op": "arm"}));
    }
    if t.contains("who is there") || t.contains("who's there") || t.contains("who is at my desk") || t.contains("look through the camera") {
        return cap("biometric_sentinel", json!({"op": "describe"}));
    }
    if t.contains("gesture") {
        return cap("gesture_control", json!({"op": "scan", "seconds": 3}));
    }
    if t.contains("background apps")
        || t.contains("watchdog")
        || t.contains("what is running in the background")
        || t.contains("what's running in the background")
    {
        return cap("background_monitor", json!({"op": "scan"}));
    }
    if t.contains("clean temp")
        || t.contains("clean up temp")
        || t.contains("temp files")
        || t.contains("free up space")
        || t.contains("free space")
        || t == "purge"
    {
        return cap("purge_protocol", json!({"op": "scan"}));
    }
    if t.contains("update my games") || t.contains("update games") || t.contains("game updates") {
        return cap("game_updater", json!({"op": "update"}));
    }
    if t.contains("phone notifications") || (t.contains("my phone") && t.contains("notification")) {
        return cap("android_bridge", json!({"op": "notifications"}));
    }
    if t.contains("list plugins") || t.contains("my plugins") || t.contains("prometheus") {
        return cap("self_evolution", json!({"op": "list"}));
    }
    if let Some(rest) = strip_any(&t, &["run plugin ", "execute plugin "]) {
        let mut parts = rest.splitn(2, ' ');
        let plugin = parts.next().unwrap_or("").to_string();
        let input = parts.next().unwrap_or("").trim_start_matches("with ").to_string();
        return cap("self_evolution", json!({"op": "run", "plugin": plugin, "input": input}));
    }
    if let Some(msg) =
        strip_any(&t, &["send a telegram saying ", "send telegram saying ", "telegram ", "send a telegram message saying ", "message me "])
    {
        return cap("send_message", json!({"op": "telegram", "text": msg}));
    }
    if let Some(rest) = strip_any(&t, &["flights from ", "find flights from ", "find me flights from ", "search flights from "]) {
        let (from, to) = rest.split_once(" to ").unwrap_or((rest, ""));
        let (to, date) = match to.split_once(" on ") {
            Some((t2, d)) => (t2.to_string(), Some(d.to_string())),
            None => (to.to_string(), None),
        };
        return cap("flight_finder", json!({"op": "search", "from": from, "to": to, "date": date}));
    }

    // ---- shell / processes -------------------------------------------------------------------
    for prefix in ["run command ", "run the command ", "execute command ", "shell "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let command = original_after(text, prefix, rest);
            return cap("system_command", json!({"op": "run", "command": command}));
        }
    }
    if let Some(name) = strip_any(&t, &["kill process ", "end process ", "kill task ", "end task ", "terminate "]) {
        return match first_number(name) {
            Some(pid) if name.chars().all(|c| c.is_ascii_digit()) => cap("process_manager", json!({"op": "kill", "pid": pid})),
            _ => cap("process_manager", json!({"op": "kill", "name": name})),
        };
    }

    // ---- open / close ---------------------------------------------------------------------------
    if let Some(target) = strip_any(&t, &["open ", "launch ", "start ", "run ", "fire up ", "boot up ", "load up "]) {
        if looks_like_url(target) {
            let url = if target.starts_with("http") { target.to_string() } else { format!("https://{target}") };
            return cap("browser_control", json!({"op": "open", "url": url}));
        }
        if let Some(page) = target.strip_suffix(" settings") {
            return cap("computer_settings", json!({"op": "open", "page": page}));
        }
        if looks_like_app_name(target) {
            return cap("open_app", json!({"op": "open", "app": target}));
        }
    }
    if let Some(target) = strip_any(&t, &["close ", "quit ", "exit "]).filter(|n| looks_like_app_name(n)) {
        return cap("open_app", json!({"op": "close", "app": target}));
    }

    // ---- trigger phrases from the registry as a last resort -----------------------------------------
    for c in CAPABILITIES {
        for trigger in c.triggers {
            if trigger.len() >= 5 && t.contains(trigger) {
                return cap(c.id, json!({"query": t}));
            }
        }
    }
    Intent::None
}

/// "Volume 30", "volume kam karo", "increase the volume by 10". A sentence
/// that only mentions the volume is none of them.
fn volume_intent(t: &str) -> Option<Intent> {
    let words = crate::whole::tokens(t);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let names_it = has(&["volume", "awaaz", "awaz", "aawaz"]) && !has(&["setting", "settings", "mixer"]);
    let bare =
        ["louder", "quieter", "turn it up", "turn it down", "make it louder", "make it quieter", "tez karo", "aur tez karo"].contains(&t);
    if !names_it && !bare {
        return None;
    }
    let up = has(&["up", "louder", "increase", "raise", "badhao", "badha", "badhado", "tez", "zyada", "jyada", "more"]);
    let down = has(&["down", "quieter", "decrease", "lower", "reduce", "kam", "ghatao", "dheere", "less"]);
    let op = match (up, down) {
        (true, false) => Some("up"),
        (false, true) => Some("down"),
        (true, true) => return None,
        _ => None,
    };
    if let Some(n) = first_number(t) {
        return match op {
            // "by 10" is a step; "to 80", "80 percent", "80 kar do" is where it goes
            Some(op) if has(&["by"]) => Some(cap("audio_matrix", json!({"op": op, "step": n}))),
            Some(_) if !(has(&["to", "percent", "kar", "karo", "pe", "par"]) || t.contains('%')) => None,
            _ => Some(cap("audio_matrix", json!({"op": "set", "percent": n.min(100)}))),
        };
    }
    if has(&["max", "maximum", "full"]) {
        return Some(cap("audio_matrix", json!({"op": "set", "percent": 100})));
    }
    if let Some(op) = op {
        return Some(cap("audio_matrix", json!({"op": op})));
    }
    let asks = t == "volume" || has(&["what", "what's", "whats", "how", "kitna", "kitni", "current", "check", "get"]);
    asks.then(|| cap("audio_matrix", json!({"op": "get"})))
}

/// The paired phone, in English and Hinglish. Deliberately narrow: whole
/// requests only, so "remind me to call from my phone" stays a reminder.
/// The whole request is a "go ahead": yes, confirm, haan, do it, release the
/// hard stop, turn on autopilot. Said from a phone it is always refused.
pub fn is_consent(text: &str) -> bool {
    let lower = text.to_lowercase();
    let devanagari = |c: char| ('\u{900}'..='\u{97f}').contains(&c);
    let words: Vec<&str> = lower.split(|c: char| !(c.is_alphanumeric() || devanagari(c))).filter(|w| !w.is_empty()).collect();
    let Some(first) = words.first() else { return false };
    let has = |w: &str| words.contains(&w);
    // raising what I may do alone, however long the sentence
    let raises = has("autopilot") || lower.contains("auto pilot") || lower.contains("full access");
    if raises && !["off", "disable", "stop", "band", "what"].iter().any(|w| has(w)) {
        return true;
    }
    if matches!(*first, "confirm" | "confirmed" | "approve" | "approved" | "authorize" | "authorise") {
        return true;
    }
    const YES: &[&str] = &[
        "yes",
        "yeah",
        "yep",
        "yup",
        "y",
        "ok",
        "okay",
        "sure",
        "proceed",
        "allow",
        "accept",
        "haan",
        "haa",
        "ha",
        "han",
        "\u{939}\u{93e}\u{901}",
        "\u{939}\u{93e}\u{902}",
    ];
    const FILLER: &[&str] = &[
        "go", "ahead", "do", "it", "that", "this", "the", "them", "all", "please", "now", "kratos", "ji", "kar", "karo", "de", "dijiye",
        "theek", "thik", "hai", "chalo", "hard", "stop", "resume", "release", "unlock", "controls", "confirm", "approve",
    ];
    let only_consent = words.len() <= 8 && words.iter().all(|w| YES.contains(w) || FILLER.contains(w));
    let phrase = words.join(" ");
    let asks = words.iter().any(|w| YES.contains(w))
        || has("resume")
        || has("release")
        || has("unlock")
        || ["do it", "do that", "go ahead", "kar do", "kar de", "kar dijiye", "theek hai", "thik hai"].iter().any(|p| phrase.contains(p));
    only_consent && asks
}

/// `t` without its "on my phone", and whether that can mean nothing but the
/// owner's phone ("on the phone" may also be somebody on a call).
fn phone_place(t: &str) -> Option<(String, bool)> {
    const SURE: &[&str] = &[
        "on my phone",
        "in my phone",
        "on my mobile",
        "in my mobile",
        "on mobile",
        "in mobile",
        "in phone",
        "on my android",
        "mere phone mein",
        "mere phone me",
        "mere phone pe",
        "mere phone par",
        "phone mein",
        "phone me",
        "phone pe",
        "phone par",
        "mere mobile mein",
        "mere mobile me",
        "mere mobile pe",
        "mere mobile par",
        "mobile mein",
        "mobile me",
        "mobile pe",
        "mobile par",
    ];
    const MAYBE: &[&str] = &["on the phone", "in the phone", "on phone", "on the mobile"];
    let padded = format!(" {} ", t.trim_end_matches(['?', '.', '!']));
    let cut = |place: &&str| {
        let at = padded.find(&format!(" {place} "))?;
        let rest = format!("{} {}", &padded[..at], &padded[at + place.len() + 2..]);
        Some(rest.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    SURE.iter().find_map(cut).map(|rest| (rest, true)).or_else(|| MAYBE.iter().find_map(cut).map(|rest| (rest, false)))
}

/// What can be done on the phone without asking the model: open an app, go
/// back, go home, scroll.
fn on_phone_intent(t: &str) -> Option<Value> {
    let (rest, _) = phone_place(t)?;
    let rest = ["please ", "can you ", "could you ", "kratos ", "zara "].iter().fold(rest.as_str(), |r, p| r.strip_prefix(p).unwrap_or(r));
    let rest = rest.trim_end_matches(" please").trim();
    match rest {
        "go back" | "back" => return Some(json!({ "op": "back" })),
        "go home" | "go to the home screen" => return Some(json!({ "op": "home" })),
        "scroll down" => return Some(json!({ "op": "scroll", "direction": "down" })),
        "scroll up" => return Some(json!({ "op": "scroll", "direction": "up" })),
        _ => {}
    }
    let name = ["open ", "launch ", "start "].iter().find_map(|p| rest.strip_prefix(p)).or_else(|| {
        [" kholo", " khol do", " khol", " open karo", " open kar do", " open kar", " chalao", " chalu karo"]
            .iter()
            .find_map(|p| rest.strip_suffix(p))
    })?;
    let name = name.trim().trim_start_matches("the ").trim_end_matches(" app").trim();
    (!name.is_empty() && name.split_whitespace().count() <= 4 && looks_like_app_name(name))
        .then(|| json!({ "op": "open_app", "name": name }))
}

fn phone_intent(t: &str) -> Option<Value> {
    let t = ["please ", "can you ", "could you ", "kratos ", "zara "]
        .iter()
        .fold(t, |t, p| t.strip_prefix(p).unwrap_or(t))
        .trim_end_matches(" please")
        .trim_end_matches(['?', '.', '!'])
        .trim();
    let is = |all: &[&str]| all.contains(&t);
    if !t.contains("phone") && !t.contains("ringing") {
        return None;
    }
    if is(&[
        "pair my phone",
        "pair a phone",
        "pair phone",
        "link my phone",
        "connect my phone",
        "add my phone",
        "phone pair karo",
        "mera phone pair karo",
        "mera phone jodo",
        "phone connect karo",
        "mera phone connect karo",
    ]) {
        return Some(json!({"op": "pair"}));
    }
    if is(&[
        "ring my phone",
        "ring the phone",
        "ring phone",
        "find my phone",
        "find my iphone",
        "where is my phone",
        "where's my phone",
        "mera phone dhundo",
        "mera phone dhoondo",
        "mera phone dhundh do",
        "phone dhundo",
        "mera phone kahan hai",
        "phone bajao",
        "mera phone bajao",
        "phone pe ring karo",
    ]) {
        return Some(json!({"op": "ring", "on": true}));
    }
    if is(&["silence my phone", "quiet my phone", "turn off the phone ringing", "phone ringing band karo"]) {
        return Some(json!({"op": "ring", "on": false}));
    }
    if is(&[
        "send this to my phone",
        "send it to my phone",
        "send that to my phone",
        "copy this to my phone",
        "send the clipboard to my phone",
        "send my clipboard to my phone",
        "isko phone pe bhejo",
        "ye phone pe bhejo",
        "ye phone pe bhej do",
        "isse mere phone pe bhejo",
        "clipboard phone pe bhejo",
    ]) {
        return Some(json!({"op": "clip_set"}));
    }
    if is(&[
        "phone battery",
        "my phone battery",
        "phone's battery",
        "my phone's battery",
        "what's my phone battery",
        "what is my phone battery",
        "what's my phone's battery",
        "check my phone battery",
        "how much battery does my phone have",
        "battery of my phone",
        "phone ki battery",
        "mere phone ki battery",
        "phone ki battery kitni hai",
        "mere phone ki battery kitni hai",
    ]) {
        return Some(json!({"op": "battery"}));
    }
    if is(&["my phones", "paired phones", "list my phones", "is my phone connected"]) {
        return Some(json!({"op": "devices"}));
    }
    if is(&[
        "turn on my phone torch",
        "phone torch on",
        "my phone torch on",
        "phone ki torch jalao",
        "torch on my phone",
        "turn on the torch on my phone",
    ]) {
        return Some(json!({"op": "torch", "on": true}));
    }
    if is(&[
        "turn off my phone torch",
        "phone torch off",
        "my phone torch off",
        "phone ki torch band karo",
        "turn off the torch on my phone",
    ]) {
        return Some(json!({"op": "torch", "on": false}));
    }
    None
}

/// "open visual studio code" names an app; "start as many timers as you like" is a
/// request for the language model, not an app called "as many timers as you like".
fn looks_like_app_name(target: &str) -> bool {
    const GLUE: [&str; 14] = [
        " and ", " then ", " as ", " to ", " for ", " with ", " that ", " if ", " like ", " many ", " some ", " when ", " after ",
        " before ",
    ];
    let padded = format!(" {target} ");
    // "open it", "close that": the model knows what is meant
    if matches!(target.split_whitespace().next(), Some("it" | "this" | "that" | "them" | "these" | "those" | "what" | "another" | "one")) {
        return false;
    }
    !target.is_empty() && target.len() <= 48 && target.split_whitespace().count() <= 4 && !GLUE.iter().any(|g| padded.contains(g))
}

/// Phrases that wipe the screen drawing.
const CLEAR_DRAWING: &[&str] = &[
    "clear the screen",
    "clear screen",
    "clear the drawing",
    "clear the drawings",
    "clear drawing",
    "clear drawings",
    "clear your drawing",
    "clear your drawings",
    "clear the marks",
    "clear marks",
    "clear the annotations",
    "clear annotations",
    "erase the drawing",
    "erase the drawings",
    "erase drawings",
    "erase that",
    "remove the drawing",
    "remove the drawings",
    "wipe the screen",
    "wipe the drawing",
];

/// Drawing verbs at the start of a sentence → the shape they draw.
const DRAW_VERBS: &[(&str, &str)] = &[
    ("draw a circle around ", "circle"),
    ("draw a circle on ", "circle"),
    ("put a circle around ", "circle"),
    ("circle ", "circle"),
    ("draw a box around ", "box"),
    ("draw an arrow to ", "arrow"),
    ("draw an arrow at ", "arrow"),
    ("point at ", "arrow"),
    ("point to ", "arrow"),
    ("point out ", "arrow"),
    ("underline ", "underline"),
    ("highlight ", "highlight"),
];

/// Generic role words a person adds after an element's name ("the send button").
const ROLE_WORDS: &[&str] = &[" button", " icon", " field", " text box", " box", " link", " tab", " menu", " option", " checkbox"];

/// `"send button in red"` → (`"send button"`, `Some("red")`).
fn split_colour(rest: &str) -> (&str, Option<String>) {
    for sep in [" in ", " with "] {
        if let Some(pos) = rest.rfind(sep) {
            let tail = rest[pos + sep.len()..].trim();
            let word = ["ink", "pen", "marker", "colour", "color"].iter().fold(tail, |w, s| w.strip_suffix(s).unwrap_or(w).trim());
            if kratos_core::ink::parse_color(word).is_some() {
                return (rest[..pos].trim(), Some(word.to_string()));
            }
        }
    }
    (rest, None)
}

/// "circle the send button in red" → draw a red oval around "send"; "clear
/// the screen" → wipe. Names that cannot be found fail and the model takes over.
fn draw_intent(t: &str) -> Option<Intent> {
    if CLEAR_DRAWING.contains(&t) {
        return Some(cap("desktop_control", json!({"op": "clear_drawing"})));
    }
    let (rest, shape) = DRAW_VERBS.iter().find_map(|(verb, shape)| t.strip_prefix(verb).map(|r| (r.trim(), *shape)))?;
    let (name, colour) = split_colour(rest);
    let name = ["the ", "that ", "this ", "my "].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(name).trim();
    let name = ROLE_WORDS.iter().find_map(|r| name.strip_suffix(r).filter(|n| !n.trim().is_empty())).unwrap_or(name).trim();
    // "circle it", "point at 500 300" and long requests go to the model
    if matches!(name, "" | "it" | "that" | "this" | "here" | "there" | "them")
        || name.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || c == ',')
        || !looks_like_app_name(name)
    {
        return None;
    }
    let mut args = json!({"op": "draw", "shape": shape, "target": name});
    if let Some(c) = colour {
        args["color"] = json!(c);
    }
    Some(cap("desktop_control", args))
}

/// "Do it" after a step was marked on screen (show-then-do). Exact short
/// phrases only: "do it faster next time" stays feedback.
pub fn is_go_ahead(text: &str) -> bool {
    let t: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.strip_prefix("kratos ").unwrap_or(&t);
    let t = ["yes ", "ok ", "okay ", "yeah ", "sure "].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    matches!(t, "do it" | "do that" | "go ahead" | "go" | "proceed" | "yes" | "click it" | "press it" | "kar do" | "haan kar do")
}

/// "No, use Edge instead": the owner changes the target of what was just asked.
/// A bare "no" (which answers a confirmation), "nahi, theek hai" (it is fine
/// as it is) and a question that ends in "instead?" are not.
pub fn is_correction(text: &str) -> bool {
    const OPENINGS: &[&str] =
        &["no use ", "no open ", "no do ", "no i meant ", "i meant ", "no not ", "not that ", "actually use ", "actually open ", "nahi "];
    const FINE: &[&str] = &["nahi theek", "nahi thik", "nahi rehne do", "nahi chhodo", "nahi shukriya"];
    let t: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.strip_prefix("kratos ").unwrap_or(&t);
    let words = t.split(' ').count();
    let asks = text.trim_end().ends_with('?');
    words >= 2
        && !FINE.iter().any(|f| t.starts_with(f))
        && (OPENINGS.iter().any(|o| t.starts_with(o)) || (words <= 12 && !asks && t.ends_with(" instead")))
}

/// "Show me how", "guide me": the owner wants to do it with their own hands.
pub fn is_guide_request(text: &str) -> bool {
    // Whole words only: "open the guide menu" and "show me how much" ask for
    // something else, and a wrong match would hold all input for minutes.
    const PHRASES: &[&str] = &[
        " show me how to ",
        " show me how i ",
        " show me how you ",
        " show me how it is done ",
        " show me how it s done ",
        " show me where to ",
        " show me what to ",
        " guide me ",
        " walk me through ",
        " teach me how ",
        " dikhao kaise ",
        " karke dikhao ",
    ];
    const ENDINGS: &[&str] = &[" show me how ", " show me where ", " show me which one ", " show me first ", " just show me "];
    const PARTS: &[&str] = &["button", "menu", "option", "setting", "tab", "icon", "field"];
    let raw: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let raw = format!(" {} ", raw.split_whitespace().collect::<Vec<_>>().join(" "));
    let t = clean(text);
    t == "show me"
        || PHRASES.iter().any(|p| raw.contains(p))
        || ENDINGS.iter().any(|p| raw.ends_with(p))
        || (t.starts_with("show me ") && t.split(' ').any(|word| PARTS.contains(&word)))
}

/// Words that hand a shown task back to KRATOS: "do it", "you do it", or any
/// new command. A question, "next", "done" or "point at it" keeps the guide on.
pub fn ends_guide(text: &str) -> bool {
    if is_guide_request(text) {
        return false;
    }
    if is_go_ahead(text) {
        return true;
    }
    const VERBS: &[&str] = &[
        "open", "launch", "close", "click", "type", "press", "play", "write", "send", "create", "scroll", "save", "select", "start", "run",
        "search", "go", "switch", "turn", "set", "mute", "unmute", "pause", "minimize", "maximize", "move", "copy", "paste", "delete",
        "download", "call", "add", "remove", "rename", "remind", "lock", "shut", "restart", "book", "order",
    ];
    const ABOUT_THE_GUIDE: &[&str] = &[
        "what", "what's", "where", "where's", "which", "how", "why", "who", "when", "is", "are", "am", "does", "did", "should", "will",
        "i", "i'm", "it", "that", "this", "ok", "okay", "yes", "no", "next", "done", "wait", "don't",
    ];
    let t = clean(text);
    if matches!(t.as_str(), "do it" | "do it for me" | "do it now" | "you do it" | "do it yourself" | "tum kar do" | "kar do") {
        return true;
    }
    // "go to the next step", "move on", "start from the beginning": still the guide
    let about_steps = ["go on", "go slower", "go again", "go back", "move on", "start over", "start again", "start from", "run me through"]
        .iter()
        .any(|p| t.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
        || t.split(' ').any(|word| matches!(word, "step" | "steps"));
    if about_steps {
        return false;
    }
    let first = t.split(' ').next().unwrap_or("");
    if ABOUT_THE_GUIDE.contains(&first) {
        return false;
    }
    if VERBS.contains(&first) {
        return true;
    }
    // "volume up", "youtube kholo": commands without a leading verb. Looking at
    // the screen and drawing on it are what a guide does.
    match parse(text, &IntentContext::default()) {
        Intent::Capability { id: "screen_processor", .. } => false,
        Intent::Capability { ref args, .. } if matches!(args["op"].as_str(), Some("draw" | "clear_drawing" | "ui_show")) => false,
        intent @ Intent::Capability { .. } => is_reflex(&intent),
        _ => false,
    }
}

/// True when the intent is a direct, low-ambiguity command that is safe to
/// run as a reflex before (or instead of) asking the language model.
pub fn is_reflex(intent: &Intent) -> bool {
    match intent {
        Intent::Halt | Intent::Stop | Intent::Feedback | Intent::Resume | Intent::Reply(_) | Intent::Appearance(_) => true,
        Intent::Capability { id, args } => {
            // Free-text fallbacks from trigger matching are not reflexes.
            if args.get("query").is_some() && args.get("op").is_none() && *id != "web_search" {
                return false;
            }
            !matches!(*id, "system_command" | "send_message" | "flight_finder")
        }
        Intent::None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Intent {
        parse(text, &IntentContext::default())
    }

    #[test]
    fn guide_requests_and_their_end_are_told_apart() {
        for ask in [
            "Show me how to export",
            "hey kratos, guide me",
            "show me the save button",
            "show me where the save button is",
            "show me where to click",
            "walk me through it",
            "just show me",
        ] {
            assert!(is_guide_request(ask), "{ask}");
            assert!(!ends_guide(ask), "{ask}");
        }
        for other in [
            "show me my downloads",
            "show me where my downloads are",
            "show me how much space is left",
            "just show me the weather",
            "open the guide menu",
            "what is the next step",
            "open notepad",
        ] {
            assert!(!is_guide_request(other), "{other}");
        }
        for release in [
            "do it",
            "can you do it",
            "you do it",
            "open notepad",
            "can you open notepad?",
            "click save",
            "write hello there",
            "set a timer for 5 minutes",
            "volume up",
            "youtube kholo",
        ] {
            assert!(ends_guide(release), "{release}");
        }
        for held in [
            "what is the next step",
            "where is it?",
            "next",
            "ok done",
            "go on",
            "go to the next step",
            "go back",
            "move on",
            "start from the beginning",
            "I clicked save",
            "circle the save button",
            "point at the file menu",
            "what's on my screen",
        ] {
            assert!(!ends_guide(held), "{held}");
        }
    }

    #[test]
    fn calling_off_a_shutdown_is_local_and_never_starts_one() {
        for said in [
            "cancel shutdown",
            "cancel the PC shutdown",
            "stop the restart",
            "don't shut down",
            "abort the shutdown",
            "shutdown mat karo",
            "please do not restart the computer now",
            "restart cancel karo",
        ] {
            assert!(calls_off_power(&clean(said)), "{said}");
        }
        for said in [
            "shut down the pc",
            "restart",
            "stop and restart the computer",
            "stop the music",
            "cancel",
            "don't restart the server when the build is done",
            "how do I cancel a shutdown",
        ] {
            assert!(!calls_off_power(&clean(said)), "{said}");
        }
    }

    #[test]
    fn phone_phrases_reach_the_paired_phone() {
        for (text, op) in [
            ("ring my phone", "ring"),
            ("mera phone dhundo", "ring"),
            ("Where's my phone?", "ring"),
            ("silence my phone", "ring"),
            ("send this to my phone", "clip_set"),
            ("phone battery", "battery"),
            ("please pair my phone", "pair"),
        ] {
            let intent = p(text);
            assert!(is_reflex(&intent), "{text}: {intent:?}");
            match intent {
                Intent::Capability { id, args } => assert_eq!((id, args["op"].as_str()), ("phone_link", Some(op)), "{text}"),
                other => panic!("{text}: {other:?}"),
            }
        }
        assert!(matches!(p("battery"), Intent::Capability { id: "power_controls", .. }), "the PC's own battery");
        assert!(!matches!(p("open my phone notes"), Intent::Capability { id: "phone_link", args } if args.get("op").is_some()));
    }

    #[test]
    fn on_my_phone_never_means_this_pc() {
        for (text, app) in [
            ("open whatsapp on my phone", "whatsapp"),
            ("Can you open WhatsApp on my phone?", "whatsapp"),
            ("open chrome in mobile", "chrome"),
            ("on my phone open the camera app", "camera"),
            ("mere phone me youtube kholo", "youtube"),
            ("open google maps on the phone", "google maps"),
        ] {
            match p(text) {
                Intent::Capability { id: "phone_link", args } => {
                    assert_eq!((args["op"].as_str(), args["name"].as_str()), (Some("open_app"), Some(app)), "{text}")
                }
                other => panic!("{text}: {other:?}"),
            }
        }
        for (text, op) in [("go back on my phone", "back"), ("scroll down on my mobile", "scroll")] {
            assert!(matches!(p(text), Intent::Capability { id: "phone_link", args } if args["op"] == op), "{text}");
        }
        // more than one step: the model does it, on the phone
        for text in [
            "send hi to ada on whatsapp on my phone",
            "open whatsapp and write to ada on my phone",
            "type hello on my phone",
            "play lofi on my phone",
            "close whatsapp on my phone",
            "set the volume to 40 in mobile",
        ] {
            assert_eq!(p(text), Intent::None, "{text}");
        }
        // somebody else is on the phone
        assert!(matches!(p("open notepad"), Intent::Capability { id: "open_app", .. }));
    }

    #[test]
    fn drawing_commands_take_the_fast_path() {
        let draw = |text: &str| match p(text) {
            Intent::Capability { id: "desktop_control", args } => Some(args),
            _ => None,
        };
        for clear in ["clear the screen", "Kratos, clear the drawings.", "erase the drawing please"] {
            let args = draw(clear).unwrap_or_else(|| panic!("{clear}"));
            assert_eq!(args["op"], "clear_drawing", "{clear}");
        }
        let a = draw("circle the send button in red").unwrap();
        assert_eq!((a["op"].as_str(), a["shape"].as_str(), a["target"].as_str()), (Some("draw"), Some("circle"), Some("send")));
        assert_eq!(a["color"], "red");
        let a = draw("point at the search box").unwrap();
        assert_eq!((a["shape"].as_str(), a["target"].as_str()), (Some("arrow"), Some("search")));
        assert!(a.get("color").is_none());
        let a = draw("underline subject in blue ink").unwrap();
        assert_eq!((a["shape"].as_str(), a["target"].as_str(), a["color"].as_str()), (Some("underline"), Some("subject"), Some("blue")));
        let a = draw("highlight the File menu with #ffcc00").unwrap();
        assert_eq!((a["shape"].as_str(), a["target"].as_str(), a["color"].as_str()), (Some("highlight"), Some("file"), Some("#ffcc00")));
        let a = draw("draw a circle around the save draft button").unwrap();
        assert_eq!(a["target"], "save draft");
        assert!(draw("circle save as pdf").is_none(), "phrases that read like a sentence go to the model");
        assert!(is_reflex(&p("circle the send button")), "no model round trip");
        // a colour word that is part of the name stays in it ("in" without a colour)
        assert_eq!(draw("circle sign in").unwrap()["target"], "sign in");
        for not_drawing in ["circle it", "point at 500 300", "circle back to me after lunch", "highlight", "underline"] {
            assert!(draw(not_drawing).is_none_or(|a| a["op"] != "draw"), "{not_drawing}: {:?}", p(not_drawing));
        }
    }

    fn id_op(intent: &Intent) -> (&str, String) {
        match intent {
            Intent::Capability { id, args } => (id, args.get("op").and_then(Value::as_str).unwrap_or("").to_string()),
            other => panic!("expected capability, got {other:?}"),
        }
    }

    fn setting(intent: &Intent) -> (String, Value) {
        match intent {
            Intent::Capability { id: "kratos_settings", args } => (args["key"].as_str().unwrap_or("").to_string(), args["value"].clone()),
            other => panic!("expected kratos_settings, got {other:?}"),
        }
    }

    #[test]
    fn settings_fast_paths() {
        for text in ["change your voice", "Kratos, change your voice please", "next voice", "use a different voice"] {
            assert_eq!(setting(&p(text)), ("voice".into(), json!("next")), "{text}");
        }
        assert_eq!(setting(&p("change your voice to Zira")), ("voice".into(), json!("zira")));
        for (text, colour) in [
            ("make orb blue", "blue"),
            ("make the orb red", "red"),
            ("set orb colour to green", "green"),
            ("turn the orb purple", "purple"),
            ("orb #00e5ff", "#00e5ff"),
        ] {
            assert_eq!(setting(&p(text)), ("orb_color".into(), json!(colour)), "{text}");
            assert!(is_reflex(&p(text)), "{text}");
        }
        assert_eq!(setting(&p("autopilot on")), ("autopilot".into(), json!(true)));
        assert_eq!(setting(&p("turn off autopilot")), ("autopilot".into(), json!(false)));
        assert!(!matches!(p("what colour is the orb"), Intent::Capability { id: "kratos_settings", .. }));
    }

    #[test]
    fn memory_on_and_off_are_fast_paths() {
        for (text, mode) in [("memory off", "off"), ("memory on", "long_term"), ("turn memory off", "off")] {
            match p(text) {
                Intent::Capability { id: "cerebro_memory", args } => {
                    assert_eq!(args["op"], "mode", "{text}");
                    assert_eq!(args["mode"].as_str().map(|m| m.replace('-', "_")), Some(mode.to_string()), "{text}: {args}");
                }
                other => panic!("{text}: {other:?}"),
            }
        }
    }

    #[test]
    fn mail_and_calendar_phrases_go_to_connectors() {
        let ctx = IntentContext { assistant: "KRATOS".into(), address: "sir".into(), workspaces: vec![] };
        // who KRATOS is, never mixed up with what it is doing, and in plain words
        for ask in ["who are you", "what are you", "what's your name"] {
            assert_eq!(parse(ask, &ctx), Intent::Reply(kratos_core::firsthour::identity("KRATOS")), "{ask}");
        }
        assert_ne!(parse("what are you doing", &ctx), Intent::Reply(kratos_core::firsthour::identity("KRATOS")));
        assert_eq!(parse("help", &ctx), Intent::Reply(kratos_core::firsthour::HELP.into()));
        let args = |text: &str| match parse(text, &ctx) {
            Intent::Capability { id: "connectors", args } => Some(args),
            _ => None,
        };
        assert_eq!(args("Any new mail?").unwrap()["op"], "inbox");
        assert_eq!(args("koi naya mail").unwrap()["op"], "inbox");
        assert_eq!(args("what's on my calendar today").unwrap(), json!({"op": "agenda", "range": "today"}));
        assert_eq!(args("mera aaj ka schedule").unwrap()["range"], "today");
        assert_eq!(args("what's my schedule tomorrow").unwrap()["range"], "tomorrow");
        assert_eq!(args("my meetings this week").unwrap()["range"], "week");
        // Writes are left to the model with the connector tools.
        assert!(args("add a meeting to my calendar").is_none());
        assert!(args("open my calendar app").is_none());
        assert!(args("my calendar is full, cancel the 3pm").is_none());
        assert!(args("send a gmail to priya").is_none());
        // "make a connector for X" files the build (its confirmation card).
        assert_eq!(args("make a connector for notion.so").unwrap(), json!({"op": "build", "site": "notion.so"}));
        assert_eq!(args("KRATOS, build an API connector for example dot com").unwrap()["site"], "example.com");
        assert_eq!(args("create a connector for the shop.example.com website").unwrap()["site"], "shop.example.com");
        assert!(args("make a connector for my notes").is_none(), "no domain: left to the model");
    }

    #[test]
    fn cleaning_strips_wake_words_and_politeness() {
        assert_eq!(clean("Hey Kratos, could you please open Spotify for me?"), "open spotify");
        assert_eq!(clean("KRATOS. Volume up please!"), "volume up");
    }

    #[test]
    fn apps_urls_and_settings() {
        assert_eq!(id_op(&p("open spotify")), ("open_app", "open".into()));
        assert_eq!(id_op(&p("Launch VS Code")), ("open_app", "open".into()));
        assert_eq!(id_op(&p("open github.com")), ("browser_control", "open".into()));
        assert_eq!(id_op(&p("open bluetooth settings")), ("computer_settings", "open".into()));
        assert_eq!(id_op(&p("close notepad")), ("open_app", "close".into()));
    }

    #[test]
    fn compound_web_commands_are_one_launch_in_english_and_hinglish() {
        let chrome_yt = cap("open_app", json!({"op": "open", "app": "chrome", "args": ["https://www.youtube.com"]}));
        for phrase in [
            "open chrome and then youtube",
            "Open Chrome and YouTube",
            "open chrome then open youtube",
            "chrome kholo aur youtube chalao",
            "chrome kholo aur phir youtube kholo",
            "open youtube in chrome",
            "Kratos, open Chrome and then go to YouTube please",
        ] {
            assert_eq!(p(phrase), chrome_yt, "{phrase}");
        }
        assert_eq!(p("open youtube"), cap("browser_control", json!({"op": "open", "url": "https://www.youtube.com"})));
        assert_eq!(p("youtube kholo"), cap("browser_control", json!({"op": "open", "url": "https://www.youtube.com"})));
        assert_eq!(p("gmail kholo"), cap("browser_control", json!({"op": "open", "url": "https://mail.google.com"})));
        assert_eq!(p("open gmail in edge"), cap("open_app", json!({"op": "open", "app": "msedge", "args": ["https://mail.google.com"]})));
        assert_eq!(p("open whatsapp web"), cap("browser_control", json!({"op": "open", "url": "https://web.whatsapp.com"})));
        assert_eq!(p("chrome kholo"), cap("open_app", json!({"op": "open", "app": "chrome"})));
        assert_eq!(p("play lofi beats on youtube"), cap("youtube_video", json!({"op": "play", "query": "lofi beats"})));
        assert_eq!(p("youtube pe arijit singh chalao"), cap("youtube_video", json!({"op": "play", "query": "arijit singh"})));
        assert_eq!(p("arijit singh youtube pe bajao"), cap("youtube_video", json!({"op": "play", "query": "arijit singh"})));
        assert_eq!(
            p("open chrome and play lofi beats on youtube"),
            cap("open_app", json!({"op": "open", "app": "chrome", "args": ["https://www.youtube.com/results?search_query=lofi+beats"]}))
        );
        // half-understood compounds go to the model
        assert!(!matches!(p("open chrome and write my essay"), Intent::Capability { id: "open_app", .. }));
    }

    #[test]
    fn everyday_phrases_route_locally_and_open_ended_ones_go_to_the_model() {
        for local in [
            "open chrome",
            "open notepad",
            "launch spotify",
            "open youtube",
            "youtube kholo",
            "chrome kholo aur youtube chalao",
            "volume up",
            "set volume to 30",
            "mute",
            "next song",
            "pause the music",
            "take a screenshot",
            "set a timer for 5 minutes",
            "open bluetooth settings",
            "close notepad",
            "what time is it",
            "system status",
            "play despacito on youtube",
            "open github.com",
            "stop",
            "ruko",
            "do it faster next time",
        ] {
            assert!(is_reflex(&p(local)), "{local} should run locally: {:?}", p(local));
        }
        for model in [
            "write a poem about rain",
            "why is my laptop slow and what should I do",
            "summarise the last email I got and draft a reply",
            "open chrome and write my essay",
            "explain rust lifetimes",
        ] {
            assert!(!is_reflex(&p(model)), "{model} should go to the model: {:?}", p(model));
        }
    }

    #[test]
    fn audio_and_media() {
        match p("set volume to 35 percent") {
            Intent::Capability { id, args } => {
                assert_eq!(id, "audio_matrix");
                assert_eq!(args["percent"], 35);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(id_op(&p("volume up")), ("audio_matrix", "up".into()));
        assert_eq!(id_op(&p("mute")), ("audio_matrix", "mute".into()));
        assert_eq!(id_op(&p("next track")), ("media_controller", "next".into()));
        assert_eq!(id_op(&p("pause the music")), ("media_controller", "play_pause".into()));
        assert_eq!(id_op(&p("play interstellar soundtrack on youtube")), ("youtube_video", "play".into()));
    }

    #[test]
    fn knowledge_and_time() {
        assert_eq!(id_op(&p("remind me to call mom in 10 minutes")), ("reminder", "add".into()));
        assert_eq!(id_op(&p("set a timer for 5 minutes")), ("quick_timer", "start".into()));
        assert_eq!(id_op(&p("remember that my server ip is 10.0.0.4")), ("cerebro_memory", "remember".into()));
        assert_eq!(id_op(&p("what's the weather in Mumbai")), ("weather_report", "now".into()));
        assert_eq!(id_op(&p("brief me")), ("proactive", "briefing".into()));
        assert!(matches!(p("what time is it"), Intent::Reply(_)));
    }

    #[test]
    fn safety_words() {
        assert_eq!(p("stop"), Intent::Stop);
        assert_eq!(p("ruko"), Intent::Stop);
        assert_eq!(p("bas karo"), Intent::Stop);
        assert_eq!(p("Kratos, halt!"), Intent::Halt);
        assert_eq!(p("stop the music"), cap("media_controller", json!({"op": "stop"})));
        assert_eq!(p("do it faster next time"), Intent::Feedback);
        assert_eq!(p("that was slow"), Intent::Feedback);
        assert_eq!(p("next time open it faster"), Intent::Feedback);
        assert_eq!(p("next time, be quieter"), Intent::Feedback);
        assert_ne!(p("next time Priya mails me, tell me"), Intent::Feedback);
        assert_ne!(p("when is the next time India plays"), Intent::Feedback);
        assert_ne!(p("open chrome"), Intent::Feedback);
        assert_eq!(p("resume"), Intent::Resume);
    }

    #[test]
    fn destructive_commands_route_to_confirmable_capabilities() {
        assert_eq!(id_op(&p("run command dir C:\\")), ("system_command", "run".into()));
        assert_eq!(id_op(&p("kill process 4242")), ("process_manager", "kill".into()));
        assert!(!is_reflex(&p("run command dir")));
        assert!(is_reflex(&p("open spotify")));
    }

    #[test]
    fn workspaces_and_screen() {
        assert_eq!(id_op(&p("coding mode")), ("workspace_matrix", "apply".into()));
        assert_eq!(id_op(&p("engage war room")), ("war_room", "engage".into()));
        assert_eq!(id_op(&p("take a screenshot")), ("screen_processor", "capture".into()));
        assert_eq!(id_op(&p("read my screen")), ("screen_processor", "describe".into()));
        assert_eq!(id_op(&p("scan the network")), ("network_scanner", "scan".into()));
    }

    #[test]
    fn typing_preserves_case() {
        match p("type Hello World") {
            Intent::Capability { id, args } => {
                assert_eq!(id, "desktop_control");
                assert_eq!(args["text"], "Hello World");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ordinary_sentences_never_run_a_local_command() {
        let mut ran = Vec::new();
        for said in [
            // questions
            "Is the Bluetooth on?",
            "is the wifi on",
            "is dark mode on",
            "Why is my mic off?",
            "is dark mode better for my eyes",
            "wifi on hai kya",
            "kya bluetooth on hai",
            "Bluetooth on?",
            "what's the volume of a cup",
            "what is the volume of a sphere with radius 3",
            "how do I increase the volume of my hair",
            "how long does a car battery last",
            "what temperature should I bake bread at",
            "what's my CPU temperature",
            "why does my laptop fan start when I open Chrome",
            "how do I open a new tab in Chrome",
            "should I restart my PC",
            "why does my computer restart at night",
            "what time is it in New York",
            "what's the date of the next solar eclipse",
            "when is the next time India plays?",
            "what are you doing?",
            "what are you looking at",
            "how much free memory do I have",
            "is my battery dying because of Chrome",
            "what's the best timer app",
            "how do I take a screenshot on a Mac",
            "who is there in the meeting tomorrow",
            "do you think light mode is healthier",
            "how do gesture controls work",
            "should I turn off the wifi at night",
            "kya mujhe dark mode use karna chahiye",
            // negations
            "Don't turn off the wifi",
            "do not mute the mic",
            "wifi band mat karo",
            "volume mat badhao",
            "don't open chrome",
            "don't restart the server tonight",
            "chrome mat kholo",
            "never mute my microphone",
            "please don't lock my screen",
            "don't take a screenshot",
            // later, not now
            "turn off the wifi at 10",
            "turn down the volume at 10",
            "turn off the wifi in ten minutes",
            "mute the mic when the meeting starts tomorrow",
            "take a screenshot in 5 seconds",
            "lock the screen after this download",
            "wifi band karna yaad dilana",
            "9 baje volume kam karna yaad dila dena",
            // two requests
            "Set the volume to 30 and play lofi on YouTube",
            "Take a screenshot and send it to Priya",
            "Thanks, now send it to Rahul",
            "thank you, and tell Priya I'm late",
            "Good morning message for my team, write one",
            "volume 30 karo aur gaana chalao",
            "search for flights to Goa and book the cheapest",
            "play lofi on youtube and set the volume to 20",
            "type hello and press enter",
            "mute the mic and lock the screen",
            "turn on dark mode, then open notepad",
            "close chrome and shut down",
            "set a timer for 5 minutes and dim the screen",
            "type hello and hit enter",
            "type my address and submit it",
            "type hello then hit tab",
            "type the code and go to the next field",
            "find the file budget.xlsx and email it to Rahul",
            "find the file budget.xlsx and forward it to Rahul",
            "remember that my flight is at 6 and set an alarm for 4",
            "set a timer for 5 minutes and one for 10 minutes",
            "set a 5 minute timer and a 10 minute timer",
            "set 5 and 10 minute timers",
            // a screenshot that is already there
            "analyze this screenshot",
            "read the screenshot",
            "look at my screenshot",
            // a step or a level
            "reduce the brightness by half",
            "check the weather and tell Mum to take an umbrella",
            // the words mean something else
            "summarise volume 2 of Dune",
            "read volume 3 aloud",
            "my screen is too dim",
            "dim the lights",
            "write about dark mode",
            "Next time Priya mails me, tell me",
            "next time I'm in Pune find me a good cafe",
            "sign it with your name",
            "the battery in my car died",
            "draft a note about the battery recall",
            "compare the weather in three towns and plot it",
            "weather for tomorrow",
            "what's the weather in Pune tomorrow",
            "will it be going to rain tomorrow in Pune",
            "the temperature of the CPU worries me",
            "find a timer app for my phone",
            "my timer app is broken",
            "how to make a pomodoro timer in python",
            "write a git status alias",
            "the clipboard on my desk is broken",
            "explain the gesture he made",
            "my meetings are too long, what should I do",
            "restart the server on my work computer",
            "the system status page of GitHub is down",
            "find free space in my calendar",
            "update games list in my sheet",
            "disarm him with a joke",
            "open it",
            "turn on the wifi hotspot for my phone",
            "make the orb red and bigger",
            "bluetooth speakers under 2000 rupees",
            "mic for streaming under 5000",
            "remind me what Rahul said",
            "write a thank you note",
            "the volume is awful today",
            "awaaz thodi ajeeb hai",
            "tell me a story about a battle station",
            "watch the room prices in Goa",
            "scan the network diagram and explain it",
            "lock in the price before Friday",
            "read the screen recording guidelines",
        ] {
            let intent = p(said);
            // a trigger word may still name a capability for the model
            if is_reflex(&intent) {
                ran.push(format!("{said}: {intent:?}"));
            }
        }
        assert!(ran.is_empty(), "{}", ran.join("\n"));
        // whatever the pointer is on, never an app called "that"
        assert_eq!(id_op(&p("close that")), ("desktop_control", "this".into()));
        // the one local answer to this is to call a shutdown off, never to start one
        assert_eq!(p("don't restart the computer"), Intent::Capability { id: "power_controls", args: json!({ "op": "cancel_shutdown" }) });
    }

    #[test]
    fn whole_commands_still_run_at_once() {
        for (said, id, op) in [
            ("turn off the wifi", "computer_settings", "wifi"),
            ("Can you turn off the Wi-Fi?", "computer_settings", "wifi"),
            ("wifi band karo", "computer_settings", "wifi"),
            ("bluetooth chalu karo", "computer_settings", "bluetooth"),
            ("turn on dark mode", "computer_settings", "theme"),
            ("dark mode", "computer_settings", "theme"),
            ("mute my mic", "computer_settings", "mic"),
            ("brightness 40 percent", "computer_settings", "brightness"),
            ("make the screen brighter", "computer_settings", "brightness"),
            ("do not disturb on", "computer_settings", "dnd"),
            ("disturb mat karo", "computer_settings", "dnd"),
            ("switch the sound output to headphones", "computer_settings", "audio_device"),
            ("volume kam karo", "audio_matrix", "down"),
            ("volume badhao", "audio_matrix", "up"),
            ("awaaz tez karo", "audio_matrix", "up"),
            ("increase the volume to 80", "audio_matrix", "set"),
            ("volume 30 kar do", "audio_matrix", "set"),
            ("increase the volume by 10", "audio_matrix", "up"),
            ("what's the volume", "audio_matrix", "get"),
            ("what's my battery level", "power_controls", "battery"),
            ("lock my pc", "power_controls", "lock"),
            ("weather in Pune", "weather_report", "now"),
            ("what's the weather today", "weather_report", "now"),
            ("what's on my screen", "screen_processor", "describe"),
            ("take a screenshot please", "screen_processor", "capture"),
            ("system status", "system_monitor", "snapshot"),
            ("how is my pc doing", "system_monitor", "snapshot"),
            ("what's using my cpu", "process_manager", "list"),
            ("set a timer for 25 minutes", "quick_timer", "start"),
            ("set a timer for one and a half hours", "quick_timer", "start"),
            ("set a timer for one hour and one minute", "quick_timer", "start"),
            ("set a timer for forty minutes", "quick_timer", "start"),
            ("cancel the timer", "quick_timer", "cancel"),
            ("disarm sentry", "sentry_protocol", "disarm"),
            ("disarm sentry mode", "sentry_protocol", "disarm"),
            ("arm sentry mode", "sentry_protocol", "arm"),
            ("increase the brightness by 10", "computer_settings", "brightness"),
            ("find the file budget.xlsx", "file_controller", "search"),
            ("scan the network", "network_scanner", "scan"),
            ("any new mail", "connectors", "inbox"),
            ("Thanks, open Notepad", "open_app", "open"),
            ("good morning", "proactive", "briefing"),
        ] {
            let intent = p(said);
            assert!(is_reflex(&intent), "{said}: {intent:?}");
            assert_eq!(id_op(&intent), (id, op.to_string()), "{said}: {intent:?}");
        }
        assert_eq!(p("increase the volume to 80"), cap("audio_matrix", json!({"op": "set", "percent": 80})));
        assert_eq!(p("decrease the volume to 20"), cap("audio_matrix", json!({"op": "set", "percent": 20})));
        assert_eq!(
            p("increase the brightness by 10"),
            cap("computer_settings", json!({"op": "brightness", "direction": "up", "step": 10}))
        );
        assert_eq!(p("set a timer for one and a half hours"), cap("quick_timer", json!({"op": "start", "seconds": 5400})));
        assert_eq!(p("set a timer for forty minutes"), cap("quick_timer", json!({"op": "start", "seconds": 2400})));
        for thanks in ["thanks", "Thank you so much, Kratos!", "thanks for the help", "nice work"] {
            assert!(matches!(p(thanks), Intent::Reply(_)), "{thanks}");
        }
        match p("who are you") {
            Intent::Reply(said) => assert!(!said.contains("capabilities"), "{said}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_reminder_is_stored_and_never_runs_now() {
        for what in [
            "turn off the wifi at 10",
            "turn down the volume at 10",
            "check the weather at 6",
            "take a screenshot at 5pm",
            "mute the mic in 5 minutes",
            "lock my pc at 6",
            "turn on dark mode tonight",
            "charge the battery in an hour",
            "move this window to the other screen at 4",
            "play lofi on youtube at 9",
            "scan the network tomorrow",
            "restart the computer at 11pm",
            "draw a circle around the date",
            "start a pomodoro at 3",
        ] {
            for lead in ["remind me to", "Kratos, remind me to", "set a reminder to", "thanks, remind me to"] {
                let said = format!("{lead} {what}");
                assert_eq!(id_op(&p(&said)), ("reminder", "add".into()), "{said}");
            }
        }
        assert_eq!(id_op(&p("remind me at 5 to call mum")), ("reminder", "add".into()));
        assert!(!matches!(p("har roz 9 baje volume kam karna yaad dilana"), Intent::Capability { id: "audio_matrix", .. }));
    }

    #[test]
    fn without_a_model_a_loose_match_may_look_but_not_touch() {
        let ctx = IntentContext::default();
        assert_eq!(id_op(&guess("what's the weather like for a picnic in Pune", &ctx)).0, "weather_report");
        for said in ["is the bluetooth on", "set the volume to 30 and play lofi", "don't mute the mic", "my screen is too dim"] {
            assert_eq!(guess(said, &ctx), Intent::None, "{said}");
        }
        assert_eq!(guess("volume 30", &ctx), cap("audio_matrix", json!({"op": "set", "percent": 30})));
    }

    #[test]
    fn unknown_text_is_none() {
        assert_eq!(p("what is the meaning of life"), Intent::None);
    }

    #[test]
    fn open_prefix_only_fires_for_app_like_targets() {
        assert_eq!(id_op(&p("open visual studio code")), ("open_app", "open".into()));
        assert!(!is_reflex(&p("start as many timers as you like")));
        assert!(!is_reflex(&p("run echo hi and then note it down")));
    }
}

#[cfg(test)]
mod correction_tests {
    #[test]
    fn corrections_are_told_apart_from_answers() {
        for yes in [
            "No, use Edge instead",
            "actually use notepad",
            "KRATOS, open the other one instead.",
            "I meant the second file",
            "nahi, Edge kholo",
        ] {
            assert!(super::is_correction(yes), "{yes}");
        }
        for no in
            ["no", "no thanks", "instead", "use edge", "what did you do instead of the thing I asked you about earlier this morning then"]
        {
            assert!(!super::is_correction(no), "{no}");
        }
        for no in ["nahi, theek hai", "nahi rehne do", "why did you use Edge instead?"] {
            assert!(!super::is_correction(no), "{no}");
        }
    }
}

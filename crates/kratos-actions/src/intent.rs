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

const SETTINGS_PAGES: &[&str] = &[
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

/// Parse one utterance.
pub fn parse(text: &str, ctx: &IntentContext) -> Intent {
    let t = clean(text);
    if t.is_empty() {
        return Intent::Reply(format!("At your service, {}.", ctx.address));
    }
    let a = &ctx.address;

    // ---- safety --------------------------------------------------------------
    if matches!(
        t.as_str(),
        "stop" | "halt" | "abort" | "freeze" | "kill switch" | "emergency stop" | "stop everything" | "stand down" | "cancel everything"
    ) {
        return Intent::Halt;
    }
    if matches!(
        t.as_str(),
        "resume" | "resume control" | "resume operations" | "release the brake" | "unlock controls" | "you may continue"
    ) {
        return Intent::Resume;
    }

    // ---- conversation --------------------------------------------------------
    if matches!(t.as_str(), "hi" | "hello" | "hey" | "yo" | "hello there" | "you there" | "are you there" | "wake up" | "daddy's home") {
        return Intent::Reply(format!("Online and at your service, {a}. What do you need?"));
    }
    if t.starts_with("good morning") || t.starts_with("good afternoon") || t.starts_with("good evening") {
        return cap("proactive", json!({"op": "briefing"}));
    }
    if t.starts_with("thank") || t == "thanks" || t == "cheers" || t == "nice work" || t == "good job" {
        return Intent::Reply(format!("Always a pleasure, {a}."));
    }
    if t.contains("who are you") || t.contains("what are you") || t.contains("your name") || t == "introduce yourself" {
        return Intent::Reply(format!(
            "I'm {}, your native desktop intelligence. I run the voice matrix, memory core and fifty-one workstation capabilities on this machine, {a}.",
            ctx.assistant
        ));
    }
    if t == "help" || t.contains("what can you do") || t == "capabilities" || t.contains("list your capabilities") {
        return Intent::Reply(format!(
            "Fifty-one capabilities across autonomy, voice, desktop, files, security, web and integrations, {a}. Try: open spotify, system status, remind me in ten minutes to stretch, read my screen, coding mode, or scan the network."
        ));
    }
    if t == "time" || t.contains("what time is it") || t.contains("what's the time") || t == "current time" {
        let now = chrono::Local::now();
        return Intent::Reply(format!("It's {}, {a}.", now.format("%H:%M")));
    }
    if t.contains("what's the date")
        || t.contains("what is the date")
        || t.contains("what day is it")
        || t == "date"
        || t.contains("today's date")
    {
        let now = chrono::Local::now();
        return Intent::Reply(format!("Today is {}, {a}.", now.format("%A, %d %B %Y")));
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
    if t == "mute" || t == "mute audio" || t == "mute the volume" || t == "silence" {
        return cap("audio_matrix", json!({"op": "mute"}));
    }
    if t == "unmute" || t == "unmute audio" {
        return cap("audio_matrix", json!({"op": "unmute"}));
    }
    if t.contains("volume") || t == "louder" || t == "quieter" || t == "turn it up" || t == "turn it down" {
        if let Some(n) = first_number(&t) {
            if t.contains(" up by") || t.contains("increase") {
                return cap("audio_matrix", json!({"op": "up", "step": n}));
            }
            if t.contains(" down by") || t.contains("decrease") {
                return cap("audio_matrix", json!({"op": "down", "step": n}));
            }
            return cap("audio_matrix", json!({"op": "set", "percent": n.min(100)}));
        }
        if t.contains("up") || t.contains("louder") || t.contains("increase") || t.contains("raise") {
            return cap("audio_matrix", json!({"op": "up"}));
        }
        if t.contains("down") || t.contains("quieter") || t.contains("decrease") || t.contains("lower") {
            return cap("audio_matrix", json!({"op": "down"}));
        }
        if t.contains("max") {
            return cap("audio_matrix", json!({"op": "set", "percent": 100}));
        }
        return cap("audio_matrix", json!({"op": "get"}));
    }
    if t.contains("what's playing") || t.contains("what is playing") || t.contains("what song is this") || t.contains("now playing") {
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
            .map(|p| p.trim().trim_end_matches(" today").trim_end_matches(" tomorrow").to_string())
            .filter(|p| !p.is_empty());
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
    if t.starts_with("remind me") || t.starts_with("set a reminder") || t.starts_with("reminder ") {
        let raw = t.replacen("set a reminder to", "remind me to", 1).replacen("set a reminder", "remind me", 1);
        return cap("reminder", json!({"op": "add", "text": raw}));
    }
    if t.contains("my reminders") || t.contains("list reminders") || t.contains("any reminders") || t == "reminders" {
        return cap("reminder", json!({"op": "list"}));
    }
    if t.contains("pomodoro") {
        return cap("quick_timer", json!({"op": "start", "duration": "25 minutes", "label": "pomodoro"}));
    }
    if t.contains("cancel the timer") || t.contains("cancel timer") || t.contains("stop the timer") || t.contains("stop timer") {
        return cap("quick_timer", json!({"op": "cancel"}));
    }
    if t.contains("timer") {
        if let Some(d) =
            crate::timeparse::parse_duration(&t.replace("timer", " ").replace("set a", " ").replace("start a", " ").replace("for", " "))
        {
            return cap("quick_timer", json!({"op": "start", "seconds": d.as_secs()}));
        }
        let asks = !(t.starts_with("start") || t.starts_with("set") || t.starts_with("create") || t.starts_with("make"));
        if asks && (t.contains("timers") || t.contains("how long") || t.contains("time left")) {
            return cap("quick_timer", json!({"op": "list"}));
        }
    }
    if let Some(fact) = strip_any(&t, &["remember that ", "remember ", "note that ", "make a note that ", "don't forget that "]) {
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
    if let Some(name) = strip_any(&t, &["switch to ", "focus on ", "bring up "]) {
        return cap("desktop_control", json!({"op": "focus", "title": name}));
    }
    if let Some(name) = strip_any(&t, &["minimize ", "minimise "]) {
        return cap("desktop_control", json!({"op": "minimize", "title": name}));
    }
    if let Some(name) = strip_any(&t, &["maximize ", "maximise "]) {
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
    if t.contains("arm sentry") || t.contains("sentry mode") || t.contains("watch the room") || t.contains("guard my desk") {
        return cap("sentry_protocol", json!({"op": "arm"}));
    }
    if t.contains("disarm") {
        return cap("sentry_protocol", json!({"op": "disarm"}));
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
    if let Some(target) = strip_any(&t, &["close ", "quit ", "exit "]) {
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

/// "open visual studio code" names an app; "start as many timers as you like" is a
/// request for the language model, not an app called "as many timers as you like".
fn looks_like_app_name(target: &str) -> bool {
    const GLUE: [&str; 14] = [
        " and ", " then ", " as ", " to ", " for ", " with ", " that ", " if ", " like ", " many ", " some ", " when ", " after ",
        " before ",
    ];
    let padded = format!(" {target} ");
    !target.is_empty() && target.len() <= 48 && target.split_whitespace().count() <= 4 && !GLUE.iter().any(|g| padded.contains(g))
}

/// True when the intent is a direct, low-ambiguity command that is safe to
/// run as a reflex before (or instead of) asking the language model.
pub fn is_reflex(intent: &Intent) -> bool {
    match intent {
        Intent::Halt | Intent::Resume | Intent::Reply(_) => true,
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

    fn id_op(intent: &Intent) -> (&str, String) {
        match intent {
            Intent::Capability { id, args } => (id, args.get("op").and_then(Value::as_str).unwrap_or("").to_string()),
            other => panic!("expected capability, got {other:?}"),
        }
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
        assert_eq!(p("stop"), Intent::Halt);
        assert_eq!(p("Kratos, halt!"), Intent::Halt);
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

//! What KRATOS is doing, in words a person would use.
//!
//! One table for every capability (UI-SPEC 3.8). The HUD, the orb pill and the
//! phone read the same sentences, so nothing ever shows a tool id, JSON
//! arguments or a raw error.

use serde_json::Value;

/// The three forms of one call: what it is doing, what it did, and the plain
/// verb phrase used for failures ("Couldn't {base}.") and approvals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phrase {
    pub doing: String,
    pub done: String,
    pub base: String,
}

impl Phrase {
    fn new(base: impl Into<String>, doing: impl Into<String>, done: impl Into<String>) -> Self {
        Self { base: base.into(), doing: doing.into(), done: done.into() }
    }

    /// "Couldn't open Chrome. It wasn't found."
    pub fn failed(&self, raw: &str) -> String {
        let reason = plain_reason(raw);
        if reason.is_empty() {
            format!("Couldn't {}.", self.base)
        } else {
            format!("Couldn't {}. {reason}", self.base)
        }
    }

    /// "Needs your OK: open Chrome"
    pub fn needs_ok(&self) -> String {
        format!("Needs your OK: {}", self.base)
    }
}

/// Longest target carried into a sentence.
const TARGET_CHARS: usize = 40;

/// Argument keys that may name what a call is about, most specific first.
/// `text`, `content`, `command`, `body` and anything secret are never here.
const TARGET_KEYS: &[&str] = &[
    "app", "name", "title", "target", "query", "place", "city", "to", "path", "url", "host", "device", "label", "site", "page", "server",
    "goal", "root",
];

/// Clip to `max` characters with a trailing ellipsis.
pub fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", head.trim_end())
}

/// A file path is named by its last component, a URL by its host.
fn readable(value: &str) -> String {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix("https://").or_else(|| value.strip_prefix("http://")) {
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        return clip(host.strip_prefix("www.").unwrap_or(host), TARGET_CHARS);
    }
    if value.contains('\\') || value.starts_with('/') || value.starts_with('~') {
        let leaf = value.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(value);
        return clip(leaf, TARGET_CHARS);
    }
    clip(value, TARGET_CHARS)
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// What the call is about, in a person's words; `None` when the arguments name nothing safe.
pub fn target(args: &Value) -> Option<String> {
    TARGET_KEYS.iter().find_map(|k| text_arg(args, k)).map(readable)
}

/// A count the capability reported, never one we guessed.
fn count(data: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        match data.get(*key) {
            Some(Value::Number(n)) => return n.as_u64(),
            Some(Value::Array(a)) => return Some(a.len() as u64),
            _ => {}
        }
    }
    data.as_array().map(|a| a.len() as u64)
}

fn plural(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// `"{verb} {n} {noun}"` when the count is known, else `fallback`.
fn counted(data: &Value, keys: &[&str], verb: &str, one: &str, many: &str, fallback: &str) -> String {
    match count(data, keys) {
        Some(n) => format!("{verb} {}", plural(n, one, many)),
        None => fallback.to_string(),
    }
}

/// `x` with its first letter upper-cased.
pub fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// A raw error turned into one plain sentence, or nothing when we cannot say it
/// honestly. Codes, stack words and paths never reach the screen.
pub fn plain_reason(raw: &str) -> &'static str {
    let r = raw.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| r.contains(w));
    if has(&["not configured", "needs setup", "api_key", "api key", "is not set", "not signed in", "sign in first"]) {
        "It needs setup first."
    } else if has(&["429", "quota", "rate limit", "rate-limit"]) {
        "The cloud limit is used up."
    } else if has(&["unreachable", "dns", "connection refused", "connect error", "network is", "no internet", "failed to lookup"]) {
        "No connection."
    } else if has(&["timed out", "timeout", "did not answer"]) {
        "It took too long."
    } else if has(&["access is denied", "access denied", "permission denied", "not permitted", "blocked by"]) {
        "Windows didn't allow it."
    } else if has(&["not found", "no such", "does not exist", "cannot find", "could not find", "no window", "unknown app"]) {
        "It wasn't found."
    } else if has(&["hard stop", "halted", "latched"]) {
        "KRATOS is stopped."
    } else if has(&["you took the controls", "physical"]) {
        "You took over."
    } else {
        ""
    }
}

/// The sentences for one capability call. `data` is the capability's structured
/// result (used for counts only).
pub fn phrase(capability: &str, args: &Value, data: &Value) -> Phrase {
    let op = text_arg(args, "op").unwrap_or("");
    let t = target(args);
    // `{t}` or the words to use when the call names nothing
    let or = |fallback: &str| t.clone().unwrap_or_else(|| fallback.to_string());
    let named = |verb: &str, fallback: &str| match &t {
        Some(t) => format!("{verb} {t}"),
        None => fallback.to_string(),
    };
    let pct = |key: &str| args.get(key).or_else(|| data.get(key)).and_then(Value::as_u64);
    match capability {
        "self_evolution" => {
            Phrase::new(named("run the tool", "run a tool"), named("Running", "Running a tool"), named("Ran", "Ran a tool"))
        }
        "chronos_predictive" => match args.get("on").and_then(Value::as_bool) {
            Some(false) => Phrase::new("change performance mode", "Adjusting performance", "Performance mode off"),
            Some(true) => Phrase::new("change performance mode", "Adjusting performance", "Performance mode on"),
            None => Phrase::new("check performance mode", "Checking performance", "Checked performance mode"),
        },
        "gesture_control" => Phrase::new("read your gesture", "Watching the camera", "Read your gesture"),
        "cerebro_memory" => match op {
            "recall" | "recent" | "links" | "stats" => Phrase::new(
                "look that up",
                "Looking that up",
                counted(data, &["results", "memories"], "Found", "memory", "memories", "Looked it up"),
            ),
            "forget" | "forget_all" => Phrase::new("forget that", "Forgetting", "Forgot it"),
            "mode" | "off_record" | "prune" | "pin" | "unpin" => Phrase::new("update memory", "Updating memory", "Updated memory"),
            _ => Phrase::new("remember that", "Remembering", "Remembered it"),
        },
        "iot_overlord" => match op {
            "list" => Phrase::new("list your smart home", "Checking your smart home", "Listed smart home devices"),
            _ => Phrase::new(
                named("control", "control your smart home"),
                named("Setting", "Setting your smart home"),
                named("Set", "Smart home updated"),
            ),
        },
        "voice_matrix" => match op {
            "speak" => Phrase::new("say that", "Speaking", "Said it"),
            "presets" | "voices" => Phrase::new("list voices", "Listing voices", "Listed voices"),
            _ => Phrase::new("change the voice", "Changing the voice", named("Voice set to", "Changed the voice")),
        },
        "screen_processor" => Phrase::new("read the screen", "Looking at your screen", "Read the screen"),
        "desktop_control" => desktop_phrase(op, args, &t),
        "clipboard_control" => match op {
            "read" => Phrase::new("read the clipboard", "Reading the clipboard", "Read the clipboard"),
            "history" => Phrase::new("list clipboard history", "Reading clipboard history", "Listed clipboard history"),
            // what was copied may be a secret: never name it
            _ => Phrase::new("use the clipboard", "Copying", "Copied to the clipboard"),
        },
        "file_controller" => file_phrase(op, args, data),
        "file_processor" => match op {
            "duplicates" => Phrase::new(
                "look for duplicates",
                "Looking for duplicates",
                counted(data, &["groups", "duplicates"], "Found", "set of duplicates", "sets of duplicates", "Looked for duplicates"),
            ),
            "resize_image" => Phrase::new(
                named("resize", "resize the image"),
                named("Resizing", "Resizing an image"),
                named("Resized", "Resized the image"),
            ),
            _ => Phrase::new(named("check", "check the file"), named("Checking", "Checking a file"), named("Checked", "Checked the file")),
        },
        "open_app" => match op {
            "close" => Phrase::new(named("close", "close the app"), named("Closing", "Closing an app"), named("Closed", "Closed the app")),
            "list" => Phrase::new("list your apps", "Looking through your apps", "Listed your apps"),
            _ => Phrase::new(named("open", "open the app"), named("Opening", "Opening an app"), named("Opened", "Opened the app")),
        },
        "process_manager" => match op {
            "kill" => {
                Phrase::new(named("end", "end that process"), named("Ending", "Ending a process"), named("Ended", "Ended the process"))
            }
            _ => Phrase::new("check running apps", "Checking running apps", "Listed running apps"),
        },
        "system_monitor" => match op {
            "disks" => Phrase::new("check your disks", "Checking your disks", "Checked your disks"),
            _ => Phrase::new("check this PC", "Checking this PC", "Checked CPU, memory and disk"),
        },
        // the command itself is shown only on the approval card
        "system_command" => Phrase::new("run that command", "Running a command", "Ran the command"),
        "power_controls" => power_phrase(op, args),
        "audio_matrix" => match op {
            "get" | "devices" => Phrase::new("check the volume", "Checking the volume", "Checked the volume"),
            "mute" => Phrase::new("mute the sound", "Muting", "Muted"),
            "unmute" => Phrase::new("unmute the sound", "Unmuting", "Unmuted"),
            _ => Phrase::new(
                "change the volume",
                "Changing volume",
                pct("percent").map(|p| format!("Volume {p}%")).unwrap_or_else(|| "Changed the volume".into()),
            ),
        },
        "media_controller" => match op {
            "next" => Phrase::new("skip", "Skipping", "Skipped"),
            "previous" => Phrase::new("go back a track", "Going back", "Went back a track"),
            "stop" => Phrase::new("stop playback", "Stopping playback", "Stopped playback"),
            "now_playing" => Phrase::new("check what's playing", "Checking what's playing", "Checked what's playing"),
            _ => Phrase::new("control playback", "Controlling playback", "Played or paused"),
        },
        "weather_report" => Phrase::new("get the weather", "Checking the weather", named("Weather for", "Checked the weather")),
        "web_search" => Phrase::new(
            named("search for", "search the web"),
            named("Searching for", "Searching the web"),
            named("Searched for", "Searched the web"),
        ),
        "web_autopilot" => Phrase::new(
            named("use the page", "use the page"),
            named("Using", "Using the page"),
            named("Finished on", "Finished on the page"),
        ),
        "browser_control" => match op {
            "tabs" => Phrase::new("list your tabs", "Checking your tabs", "Listed your tabs"),
            "close_tab" => Phrase::new("close the tab", "Closing the tab", "Closed the tab"),
            "eval" => Phrase::new("run that on the page", "Working on the page", "Finished on the page"),
            _ => Phrase::new(named("open", "open the page"), named("Opening", "Opening a page"), named("Opened", "Opened the page")),
        },
        "youtube_video" => {
            Phrase::new(named("play", "play that"), named("Finding", "Searching YouTube"), named("Playing", "Playing on YouTube"))
        }
        "video_player" => {
            Phrase::new(named("play", "play the video"), named("Opening", "Opening a video"), named("Playing", "Playing the video"))
        }
        "meeting_scribe" => match op {
            "transcribe" => Phrase::new("transcribe that", "Transcribing", "Transcribed it"),
            _ => Phrase::new("take notes", "Taking meeting notes", named("Saved notes for", "Saved the notes")),
        },
        "code_helper" => Phrase::new("check the project", named("Reading", "Reading the project"), named("Checked", "Checked the project")),
        "dev_agent" => match op {
            "build" => Phrase::new(named("build", "build the project"), "Building", "Build passed"),
            "lint" => Phrase::new(named("lint", "lint the project"), "Checking the code", "Lint passed"),
            "detect" => Phrase::new("check the project", "Checking the project", "Checked the project"),
            _ => Phrase::new(named("test", "run the tests"), "Running tests", "Tests passed"),
        },
        "git_sentinel" => {
            Phrase::new("read the repository", named("Checking", "Checking the repository"), named("Checked", "Checked the repository"))
        }
        "workspace_recall" => Phrase::new("find your last work", "Looking for your last work", named("Found", "Found your last work")),
        "workspace_matrix" => match op {
            "list" => Phrase::new("list your setups", "Checking your setups", "Listed your setups"),
            _ => Phrase::new(
                named("set up", "set up the workspace"),
                named("Setting up", "Setting up"),
                format!("{} is ready", or("The workspace")),
            ),
        },
        "war_room" => match op {
            "monitors" => Phrase::new("check your screens", "Checking your screens", "Checked your screens"),
            _ => Phrase::new(
                "arrange your windows",
                "Arranging windows",
                counted(data, &["arranged", "windows"], "Arranged", "window", "windows", "Arranged your windows"),
            ),
        },
        "macro_protocol" => macro_phrase(op, &t),
        "quick_timer" => match op {
            "cancel" => Phrase::new("cancel the timer", "Cancelling the timer", "Cancelled the timer"),
            "list" => Phrase::new("list your timers", "Checking timers", "Listed your timers"),
            _ => Phrase::new("set the timer", "Setting a timer", named("Timer set:", "Timer set")),
        },
        "reminder" => match op {
            "list" => Phrase::new("list your reminders", "Checking reminders", "Listed your reminders"),
            "done" => Phrase::new("mark it done", "Marking it done", "Marked done"),
            "snooze" => Phrase::new("snooze the reminder", "Snoozing", "Snoozed the reminder"),
            _ => Phrase::new("save the reminder", "Saving a reminder", "Reminder saved"),
        },
        "proactive" => match op {
            "alert" | "dnd" => Phrase::new("change your alerts", "Updating alerts", "Updated your alerts"),
            "alerts" => Phrase::new("list your alerts", "Checking alerts", "Listed your alerts"),
            "watch" => Phrase::new("watch that", "Setting up a watch", named("Watching", "Watching it")),
            _ => Phrase::new("prepare your briefing", "Preparing your briefing", "Briefed you"),
        },
        "network_auditor" => Phrase::new(
            named("check", "check the connection"),
            named("Checking", "Checking the connection"),
            named("Checked", "Checked the connection"),
        ),
        "network_scanner" => Phrase::new(
            "scan your network",
            "Scanning your network",
            counted(data, &["hosts", "devices"], "Found", "device", "devices", "Scanned your network"),
        ),
        "airspace_sentinel" => Phrase::new(
            "scan for Wi-Fi",
            "Looking for Wi-Fi",
            counted(data, &["networks"], "Found", "network", "networks", "Scanned for Wi-Fi"),
        ),
        "sentry_protocol" => match op {
            "disarm" => Phrase::new("stop the camera watch", "Stopping the camera watch", "Camera watch off"),
            "status" => Phrase::new("check the camera watch", "Checking the camera watch", "Checked the camera watch"),
            "check" => Phrase::new("check the camera", "Looking through the camera", "Camera check done"),
            _ => Phrase::new("start the camera watch", "Starting the camera watch", "Camera watch on"),
        },
        "biometric_sentinel" => Phrase::new("check who's there", "Looking through the camera", "Camera check done"),
        "background_monitor" => Phrase::new(
            "check background apps",
            "Checking background apps",
            counted(data, &["busy"], "Found", "busy app", "busy apps", "Checked background apps"),
        ),
        "send_message" => {
            Phrase::new("send your message", named("Sending to", "Sending your message"), named("Sent to", "Sent your message"))
        }
        "connectors" => connector_phrase(op, args),
        "omni_telepathy" => match op {
            "enable" => Phrase::new("reach Telegram", "Turning Telegram on", "Telegram commands on"),
            "disable" => Phrase::new("reach Telegram", "Turning Telegram off", "Telegram commands off"),
            _ => Phrase::new("reach Telegram", "Checking Telegram", "Checked Telegram"),
        },
        "cloud_watchtower" => Phrase::new(
            named("check", "check your sites"),
            named("Checking", "Checking your sites"),
            named("Checked", "Checked your sites"),
        ),
        "flight_finder" => match op {
            "remember" => Phrase::new("save that", "Saving a travel note", "Saved a travel note"),
            _ => Phrase::new("find trips", "Building travel searches", "Opened travel searches"),
        },
        "drone_swarm" => {
            let n = args.get("tasks").and_then(Value::as_array).map(Vec::len).unwrap_or(0) as u64;
            let checks = if n == 0 { "several checks".to_string() } else { plural(n, "check", "checks") };
            Phrase::new("run these checks", format!("Running {checks}"), format!("Finished {checks}"))
        }
        "phone_link" => match op {
            "screen" => Phrase::new("look at your phone", "Looking at your phone", "Looked at your phone"),
            "pair" => Phrase::new("pair your phone", "Opening the pairing code", "Opened the pairing code"),
            _ => Phrase::new("use your phone", "Using your phone", "Done on your phone"),
        },
        "android_bridge" => Phrase::new("use your Android phone", "Using your phone", "Done on your phone"),
        "game_updater" => match op {
            "update" => Phrase::new("update your games", "Opening updates", named("Opened updates for", "Opened game updates")),
            _ => Phrase::new("find game updates", "Looking for games", "Checked your games"),
        },
        "purge_protocol" => match op {
            "scan" => Phrase::new("find old temporary files", "Finding old files", "Found old temporary files"),
            _ => Phrase::new("clean temporary files", "Cleaning temporary files", "Cleaned temporary files"),
        },
        "system_utility" => Phrase::new("read system info", "Reading system info", "Got system info"),
        "computer_settings" => {
            let what = text_arg(args, "page").map(readable).unwrap_or_else(|| op.replace('_', " "));
            let what = if what.is_empty() { "the setting".to_string() } else { what };
            Phrase::new(format!("change {what}"), format!("Changing {what}"), format!("Changed {what}"))
        }
        "kratos_help" => Phrase::new("look that up", "Looking up how to help", "Looked up how to help"),
        "self_learn" => Phrase::new("learn that", "Learning", named("Learned how to use", "Learned something new")),
        "kratos_settings" => Phrase::new("change that setting", "Changing a setting", "Changed a setting"),
        "ask_user" => Phrase::new("ask you", "Asking you", "Asked you a question"),
        other => tool_phrase(other),
    }
}

/// A connector tool (`server__tool`) or an id we do not know: named by its words.
fn tool_phrase(id: &str) -> Phrase {
    match id.split_once("__") {
        Some((server, tool)) => {
            let server = sentence_case(&server.replace('_', " "));
            let words = tool.replace('_', " ");
            Phrase::new(format!("use {server}"), format!("Asking {server}"), format!("{server}: {words}"))
        }
        None => Phrase::new("finish that step", "Working on it", "Finished a step"),
    }
}

fn desktop_phrase(op: &str, args: &Value, t: &Option<String>) -> Phrase {
    let named = |verb: &str, fallback: &str| match t {
        Some(t) => format!("{verb} {t}"),
        None => fallback.to_string(),
    };
    // a raw motor action carries its own type ("click", "type_text", "key_combo"...)
    let kind = args.get("action").and_then(|a| a.get("type")).and_then(Value::as_str).unwrap_or("");
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    let verb = if !kind.is_empty() {
        kind
    } else if op == "ui_act" && !action.is_empty() {
        action
    } else {
        op
    };
    match verb {
        "click" | "double_click" | "invoke" | "toggle" | "select" | "expand" | "collapse" | "app_action" | "do_it" => {
            Phrase::new(named("click", "click that"), named("Clicking", "Clicking"), named("Clicked", "Clicked"))
        }
        // typed text is never named: it may be a password
        "type" | "type_text" | "set_value" => Phrase::new(named("type in", "type that"), "Typing", named("Typed in", "Typed it")),
        "hotkey" | "key_combo" | "key" | "press" => Phrase::new("press those keys", "Pressing keys", "Pressed the keys"),
        "focus" | "maximize" | "restore" | "tile" => Phrase::new(
            named("switch to", "switch windows"),
            named("Switching to", "Switching windows"),
            named("Switched to", "Switched windows"),
        ),
        "minimize" => Phrase::new(
            named("minimise", "minimise the window"),
            named("Minimising", "Minimising"),
            named("Minimised", "Minimised the window"),
        ),
        "close" => {
            Phrase::new(named("close", "close the window"), named("Closing", "Closing a window"), named("Closed", "Closed the window"))
        }
        "move" => Phrase::new("move the pointer", "Moving the pointer", "Moved the pointer"),
        "scroll" => Phrase::new("scroll", "Scrolling", "Scrolled"),
        "drag" | "button_down" | "button_up" => Phrase::new("drag that", "Dragging", "Dragged it"),
        "draw" | "ui_show" => {
            Phrase::new(named("point at", "point it out"), named("Pointing at", "Pointing"), named("Showed you", "Showed you"))
        }
        "clear_drawing" => Phrase::new("clear the marks", "Clearing marks", "Cleared the marks"),
        "ui_snapshot" | "windows" | "cursor" | "app_actions" => Phrase::new("read the window", "Looking at your screen", "Read the window"),
        "ui_connector_build" => {
            Phrase::new(named("learn", "learn that app"), named("Learning", "Learning an app"), named("Learned", "Learned the app"))
        }
        "ui_connector_list" | "ui_connector_enable" | "ui_connector_disable" | "ui_connector_remove" => {
            Phrase::new("change learned apps", "Updating learned apps", "Updated learned apps")
        }
        _ => Phrase::new("control the desktop", "Working on your desktop", "Finished on your desktop"),
    }
}

fn file_phrase(op: &str, args: &Value, data: &Value) -> Phrase {
    let leaf = ["path", "from", "name", "query", "root"].iter().find_map(|k| text_arg(args, k)).map(readable);
    let named = |verb: &str, fallback: &str| match &leaf {
        Some(t) => format!("{verb} {t}"),
        None => fallback.to_string(),
    };
    let moved = |fallback: &str| counted(data, &["moved", "files"], "Moved", "file", "files", fallback);
    match op {
        "list" | "search" | "trash_list" => Phrase::new(
            named("find", "look through files"),
            named("Looking for", "Looking through files"),
            counted(data, &["files", "results", "matches", "entries"], "Found", "file", "files", "Looked through files"),
        ),
        "trash" => Phrase::new(
            named("delete", "delete that file"),
            named("Deleting", "Deleting a file"),
            format!("Moved {} to the Recycle Bin", leaf.clone().unwrap_or_else(|| "the file".into())),
        ),
        "restore" | "undo" => Phrase::new("put that back", "Restoring", named("Restored", "Undid it")),
        "open" | "reveal" => {
            Phrase::new(named("open", "open the file"), named("Opening", "Opening a file"), named("Opened", "Opened the file"))
        }
        "mkdir" => Phrase::new(
            named("create", "create the folder"),
            named("Creating", "Creating a folder"),
            named("Made folder", "Made the folder"),
        ),
        "copy" => Phrase::new(named("copy", "copy the file"), named("Copying", "Copying files"), named("Copied", "Copied the file")),
        "organize" => {
            Phrase::new(named("organise", "organise those files"), named("Organising", "Organising files"), moved("Organised the files"))
        }
        _ => Phrase::new(named("move", "move those files"), named("Moving", "Moving files"), moved("Moved the files")),
    }
}

fn power_phrase(op: &str, args: &Value) -> Phrase {
    match op {
        "lock" => Phrase::new("lock the PC", "Locking the PC", "Locked the PC"),
        "sleep" => Phrase::new("put the PC to sleep", "Going to sleep", "Put the PC to sleep"),
        "restart" => Phrase::new("restart the PC", "Restarting the PC", "Restart started"),
        "shutdown" => Phrase::new("shut down the PC", "Shutting down", "Shutdown started"),
        "cancel_shutdown" => Phrase::new("cancel the shutdown", "Cancelling shutdown", "Cancelled the shutdown"),
        "battery" => Phrase::new("check the battery", "Checking the battery", "Checked the battery"),
        "trim" => Phrase::new("free up memory", "Freeing memory", "Freed up memory"),
        _ => {
            let fast = args.get("performance").and_then(Value::as_bool).unwrap_or(false);
            let plan = if fast { "Power plan set to performance" } else { "Power plan set to balanced" };
            Phrase::new("change the power plan", "Changing power", plan)
        }
    }
}

fn macro_phrase(op: &str, t: &Option<String>) -> Phrase {
    let named = |verb: &str, fallback: &str| match t {
        Some(t) => format!("{verb} {t}"),
        None => fallback.to_string(),
    };
    match op {
        "record" | "routine_add" => Phrase::new("save the routine", "Saving a routine", named("Saved routine", "Saved the routine")),
        "plan_create" => Phrase::new("start the task", "Planning", named("Started:", "Started a long task")),
        "plan_cancel" => Phrase::new("cancel the task", "Cancelling the task", "Cancelled the task"),
        "plans" | "plan_status" | "plan_resolve" => Phrase::new("check your tasks", "Checking tasks", "Checked your tasks"),
        "list" | "show" | "routines" | "skill_list" | "skill_show" => {
            Phrase::new("list your routines", "Checking routines", "Listed your routines")
        }
        "delete" | "routine_delete" => {
            Phrase::new("delete the routine", "Deleting a routine", named("Deleted routine", "Deleted the routine"))
        }
        "routine_pause" | "routine_resume" => Phrase::new("change the routine", "Updating a routine", "Updated the routine"),
        _ => Phrase::new(named("run", "run the routine"), named("Running", "Running a routine"), named("Ran", "Ran the routine")),
    }
}

fn connector_phrase(op: &str, args: &Value) -> Phrase {
    let tool = text_arg(args, "tool").unwrap_or("");
    let server = tool
        .split_once("__")
        .map(|(s, _)| s)
        .or_else(|| text_arg(args, "name"))
        .or_else(|| text_arg(args, "server"))
        .map(|s| sentence_case(&s.replace('_', " ")));
    match op {
        "call" => match (server, tool.split_once("__")) {
            (Some(server), Some((_, tool))) => {
                Phrase::new(format!("use {server}"), format!("Asking {server}"), format!("{server}: {}", tool.replace('_', " ")))
            }
            _ => Phrase::new("use that service", "Asking a connected service", "Got the answer"),
        },
        "inbox" => Phrase::new("read your inbox", "Checking your inbox", "Checked your inbox"),
        "agenda" => Phrase::new("read your calendar", "Checking your calendar", "Checked your calendar"),
        "connect" | "sign_in" | "build" => Phrase::new(
            "connect that service",
            "Connecting",
            server.map(|s| format!("Connected {s}")).unwrap_or_else(|| "Connected".into()),
        ),
        "sign_out" | "disconnect" => Phrase::new(
            "disconnect that service",
            "Disconnecting",
            server.map(|s| format!("Disconnected {s}")).unwrap_or_else(|| "Disconnected".into()),
        ),
        _ => Phrase::new("check your connections", "Checking connections", "Checked your connections"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(id: &str, args: Value) -> Phrase {
        phrase(id, &args, &Value::Null)
    }

    #[test]
    fn the_target_is_named_the_way_a_person_would() {
        assert_eq!(p("open_app", json!({"op": "open", "app": "Chrome"})).doing, "Opening Chrome");
        assert_eq!(p("open_app", json!({"app": "Chrome"})).done, "Opened Chrome");
        assert_eq!(
            p("file_controller", json!({"op": "trash", "path": "C:\\Users\\a\\Downloads\\old report.xlsx"})).done,
            "Moved old report.xlsx to the Recycle Bin"
        );
        assert_eq!(p("browser_control", json!({"op": "open", "url": "https://www.example.com/a?token=abc"})).done, "Opened example.com");
        assert_eq!(p("open_app", json!({})).doing, "Opening an app");
        let long = "x".repeat(200);
        assert_eq!(p("web_search", json!({"query": long})).done.chars().count(), "Searched for ".len() + TARGET_CHARS);
    }

    #[test]
    fn typed_copied_and_run_text_is_never_shown() {
        let secret = "hunter2-very-secret";
        for (id, args) in [
            ("desktop_control", json!({"op": "ui_act", "action": "type", "name": "Password", "text": secret})),
            ("desktop_control", json!({"op": "act", "action": {"type": "type_text", "text": secret}})),
            ("clipboard_control", json!({"op": "write", "text": secret})),
            ("system_command", json!({"op": "run", "command": secret})),
            ("send_message", json!({"op": "whatsapp", "to": "Sam", "text": secret})),
            ("cerebro_memory", json!({"op": "remember", "content": secret})),
        ] {
            let phrase = p(id, args);
            for line in [phrase.doing, phrase.done, phrase.base] {
                assert!(!line.contains("secret"), "{id}: {line}");
            }
        }
    }

    #[test]
    fn counts_come_from_the_result_or_are_left_out() {
        let args = json!({"op": "search", "query": "invoices"});
        assert_eq!(phrase("file_controller", &args, &json!({"results": [1, 2, 3]})).done, "Found 3 files");
        assert_eq!(phrase("file_controller", &args, &json!({"results": [1]})).done, "Found 1 file");
        assert_eq!(phrase("file_controller", &args, &Value::Null).done, "Looked through files");
    }

    #[test]
    fn failures_say_what_failed_in_plain_words_only() {
        let open = p("open_app", json!({"app": "Chrome"}));
        assert_eq!(open.failed("error: app not found (0x80070002)"), "Couldn't open Chrome. It wasn't found.");
        assert_eq!(open.failed("HTTP 429 quota exceeded"), "Couldn't open Chrome. The cloud limit is used up.");
        assert_eq!(open.failed("Access is denied. (os error 5)"), "Couldn't open Chrome. Windows didn't allow it.");
        assert_eq!(open.failed("panicked at src/x.rs:12 E0599"), "Couldn't open Chrome.");
        assert_eq!(open.needs_ok(), "Needs your OK: open Chrome");
    }

    #[test]
    fn unknown_and_connector_tools_never_show_an_id() {
        assert_eq!(p("github__create_issue", json!({})).done, "Github: create issue");
        assert_eq!(p("some_new_thing", json!({})).done, "Finished a step");
    }

    /// Every capability has its own sentence: no id, no underscore, sentence case.
    #[test]
    fn every_capability_has_words() {
        let ids =
            "self_evolution chronos_predictive gesture_control cerebro_memory iot_overlord voice_matrix screen_processor desktop_control \
                   clipboard_control file_controller file_processor open_app process_manager system_monitor system_command power_controls \
                   audio_matrix media_controller weather_report web_search web_autopilot browser_control youtube_video video_player \
                   meeting_scribe code_helper dev_agent git_sentinel workspace_recall workspace_matrix war_room macro_protocol quick_timer \
                   reminder proactive network_auditor network_scanner airspace_sentinel sentry_protocol biometric_sentinel \
                   background_monitor send_message connectors omni_telepathy cloud_watchtower flight_finder drone_swarm android_bridge phone_link \
                   game_updater purge_protocol system_utility computer_settings kratos_help self_learn kratos_settings ask_user";
        for id in ids.split_whitespace() {
            let phrase = p(id, json!({}));
            assert_ne!(phrase.done, "Finished a step", "{id} has no words");
            for line in [&phrase.doing, &phrase.done, &phrase.base] {
                assert!(!line.is_empty() && !line.contains('_') && !line.contains('{'), "{id}: {line}");
            }
            assert!(phrase.done.starts_with(char::is_uppercase), "{id}: {}", phrase.done);
        }
        assert_eq!(ids.split_whitespace().count(), 57);
    }
}

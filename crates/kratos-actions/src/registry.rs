use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityGroup {
    Autonomy,
    Interface,
    Desktop,
    Knowledge,
    Security,
    WebMedia,
    Integrations,
}

impl SetupState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::NeedsSetup => "Needs setup",
            Self::Hardware => "Hardware",
        }
    }
}

impl CapabilityGroup {
    pub const ALL: [CapabilityGroup; 7] =
        [Self::Autonomy, Self::Interface, Self::Desktop, Self::Knowledge, Self::Security, Self::WebMedia, Self::Integrations];

    pub fn label(self) -> &'static str {
        match self {
            Self::Autonomy => "Autonomy & evolution",
            Self::Interface => "Interface & voice",
            Self::Desktop => "Desktop & workstation",
            Self::Knowledge => "Files & knowledge",
            Self::Security => "Network & security",
            Self::WebMedia => "Web & media",
            Self::Integrations => "Integrations",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Works locally with no external account.
    Local,
    /// Wired natively, but needs a user credential, model, browser flag or host service.
    NeedsSetup,
    /// Depends on physical hardware (camera, BLE, Android device, drone) that is detected at runtime.
    Hardware,
}

#[derive(Debug, Clone, Serialize)]
pub struct Capability {
    pub id: &'static str,
    pub name: &'static str,
    pub group: CapabilityGroup,
    pub summary: &'static str,
    pub setup: SetupState,
    pub triggers: &'static [&'static str],
    /// Operations and arguments, e.g. `open {app} | list | close {app}`.
    /// This is the manual the brain reads and the preview shows.
    pub usage: &'static str,
}

/// The canonical 53-capability suite. `preview/app.js` mirrors this list
/// exactly (enforced by `preview_registry_is_in_sync`).
pub const CAPABILITIES: &[Capability] = &[
    Capability { id: "self_evolution", name: "Self-evolution", group: CapabilityGroup::Autonomy, summary: "Run and author fuel-limited WebAssembly tool plugins in the Prometheus sandbox.", setup: SetupState::Local, triggers: &["evolve", "new tool", "prometheus"], usage: "list | run {plugin, input} | call {plugin, function, args:[numbers]} | create {name, wat} | delete {name}" },
    Capability { id: "chronos_predictive", name: "Predictive context", group: CapabilityGroup::Autonomy, summary: "Watch the foreground app, track focus streaks and switch to a fast power plan for heavy apps, then back to yours.", setup: SetupState::Local, triggers: &["overdrive", "chronos", "gaming mode"], usage: "status | overdrive {on: bool} | history" },
    Capability { id: "gesture_control", name: "Gesture control", group: CapabilityGroup::Autonomy, summary: "On-demand camera gestures (swipe, wave) mapped to media and volume; the camera is released after every scan.", setup: SetupState::Hardware, triggers: &["gesture", "minority", "hand control"], usage: "scan {seconds?, apply?: bool, camera?}" },
    Capability { id: "cerebro_memory", name: "Memory graph", group: CapabilityGroup::Autonomy, summary: "Embedded SQLite FTS5 plus 384-D vector and entity-graph recall.", setup: SetupState::Local, triggers: &["remember", "recall", "cerebro"], usage: "remember {content, kind?, importance?} | recall {query, limit?} | recent | links {query} | pin|unpin {id} | forget {id | query} | forget_all | mode {mode?: long_term|short_term|off} | off_record | stats | prune" },
    Capability { id: "iot_overlord", name: "Smart home", group: CapabilityGroup::Autonomy, summary: "Home Assistant scenes and services: coding cyan, crimson alert, amber focus, stealth.", setup: SetupState::NeedsSetup, triggers: &["lights", "genesis", "blackout"], usage: "scene {name} | service {domain, service, entity_id} | list" },
    Capability { id: "voice_matrix", name: "Voice matrix", group: CapabilityGroup::Interface, summary: "Executive DSP voice presets and native speech synthesis routing.", setup: SetupState::Local, triggers: &["voice", "speak", "voice preset"], usage: "speak {text} | preset {name: executive|tactical|warm|bypass} | presets | voices" },
    Capability { id: "screen_processor", name: "Screen understanding", group: CapabilityGroup::Interface, summary: "Capture the display without the HUD, read it with local Windows OCR or a vision model.", setup: SetupState::Local, triggers: &["screen", "screenshot", "what is on screen"], usage: "capture {monitor?} | ocr | describe {prompt?, monitor?} | active" },
    Capability { id: "desktop_control", name: "Desktop control", group: CapabilityGroup::Desktop, summary: "Bézier pointer motor, paced typing, shortcuts and window management.", setup: SetupState::Local, triggers: &["close this", "what's this", "click", "type", "move mouse"], usage: "act {action} | move {x, y, motion?: human|instant} | click {x, y, button?} | type {text} | hotkey {keys:[..]} | windows | focus|minimize|maximize|restore|close {title} | tile {title, zone} | this {verb: what|close|minimize|maximize|restore|focus|open|copy|delete|move, to?: other_screen} (what the user pointed at when saying this/that/there) | cursor | ui_snapshot {max?} | ui_act {id|name, action?: click|invoke|type|set_value|toggle|select|expand|collapse|scroll|focus, text?} | ui_show {id|name, action?, text?, label?} | do_it | draw {shape: circle|box|arrow|underline|highlight|text|stroke, target? | x, y.., color?, label?, text?, hold?} or {shapes:[..]} | clear_drawing | app_action {app, action, params?} | app_actions {app?} | ui_connector_build {app, max_steps?} | ui_connector_list | ui_connector_enable|ui_connector_disable|ui_connector_remove {app} | throw {screen?} (move the front window to the next screen)" },
    Capability { id: "clipboard_control", name: "Smart clipboard", group: CapabilityGroup::Desktop, summary: "Clipboard read/write, a history of what KRATOS copied, and text transforms.", setup: SetupState::Local, triggers: &["clipboard", "copy", "paste"], usage: "read | write {text} | history {limit?} | transform {kind: uppercase|lowercase|title_case|trim|pretty_json|base64|unbase64|url_encode|url_decode|slug|sort_lines|dedupe|count}" },
    Capability { id: "file_controller", name: "File operations", group: CapabilityGroup::Knowledge, summary: "List, search, organise with undo, copy, move and recycle files safely.", setup: SetupState::Local, triggers: &["files", "organize desktop", "find file"], usage: "list {path} | search {query, root?} | organize {path?, dry_run?} | undo | trash {path} | restore {name} | trash_list | empty_trash | open {path} | reveal {path} | mkdir {path} | copy {from, to} | move {from, to}" },
    Capability { id: "file_processor", name: "File processing", group: CapabilityGroup::Knowledge, summary: "Hash, inspect, de-duplicate and preview text and image metadata.", setup: SetupState::Local, triggers: &["file info", "hash", "duplicates"], usage: "hash {path} | info {path} | preview {path} | duplicates {root} | resize_image {path, max_edge, out?}" },
    Capability { id: "open_app", name: "App launcher", group: CapabilityGroup::Desktop, summary: "Launch applications, Start Menu shortcuts and documents by spoken name.", setup: SetupState::Local, triggers: &["open", "launch", "start app"], usage: "open {app, args?} | list {query?} | close {app} (asks it; never loses work) | force_close {app}" },
    Capability { id: "process_manager", name: "Process manager", group: CapabilityGroup::Desktop, summary: "Inspect resource-heavy processes and end tasks behind a local confirmation.", setup: SetupState::Local, triggers: &["processes", "kill process", "top"], usage: "list {limit?, sort?: cpu|memory} | find {name} | kill {pid|name}" },
    Capability { id: "system_monitor", name: "System monitor", group: CapabilityGroup::Desktop, summary: "CPU, memory, network throughput, uptime and storage telemetry.", setup: SetupState::Local, triggers: &["system status", "cpu", "memory"], usage: "snapshot | disks" },
    Capability { id: "system_command", name: "System command", group: CapabilityGroup::Desktop, summary: "Run shell commands only after local hardware-gated confirmation.", setup: SetupState::Local, triggers: &["run command", "terminal", "shell"], usage: "run {command, cwd?}" },
    Capability { id: "power_controls", name: "Power controls", group: CapabilityGroup::Desktop, summary: "Power plans, a trim of KRATOS own memory, battery status, lock and confirmed sleep, restart or shutdown.", setup: SetupState::Local, triggers: &["power plan", "performance", "trim memory"], usage: "plan {performance: bool} | trim | battery | lock | sleep | restart | shutdown | cancel_shutdown" },
    Capability { id: "audio_matrix", name: "Audio matrix", group: CapabilityGroup::Interface, summary: "Precise master volume, mute and presets through Windows Core Audio.", setup: SetupState::Local, triggers: &["volume", "mute", "audio preset"], usage: "get | set {percent} | up {step?} | down {step?} | mute | unmute | toggle_mute | preset {name: silent|quiet|focus|normal|loud|max} | devices" },
    Capability { id: "media_controller", name: "Media controls", group: CapabilityGroup::WebMedia, summary: "Play, pause, skip and now-playing through native media keys and Windows media sessions.", setup: SetupState::Local, triggers: &["pause music", "next track", "media"], usage: "play_pause | next | previous | stop | now_playing" },
    Capability { id: "weather_report", name: "Weather report", group: CapabilityGroup::WebMedia, summary: "Open-Meteo current conditions and short forecast for your place.", setup: SetupState::Local, triggers: &["weather", "forecast", "temperature"], usage: "now {place?}" },
    Capability { id: "web_search", name: "Web search", group: CapabilityGroup::WebMedia, summary: "Search with SearXNG, Brave or keyless DuckDuckGo HTML.", setup: SetupState::Local, triggers: &["search", "look up", "google"], usage: "{query, limit?} | open {query}" },
    Capability { id: "web_autopilot", name: "Web autopilot", group: CapabilityGroup::WebMedia, summary: "Drive a Chromium tab over the DevTools Protocol: navigate, click, type, read.", setup: SetupState::Local, triggers: &["browse to", "web autopilot", "fill form"], usage: "launch | navigate {url} | click {selector} | type {selector, text} | read {selector?} | eval {script} | screenshot | title | login {site?}" },
    Capability { id: "browser_control", name: "Browser control", group: CapabilityGroup::WebMedia, summary: "Open URLs, list CDP targets and evaluate page scripts in a debugging browser.", setup: SetupState::Local, triggers: &["browser", "open url", "page title"], usage: "open {url} | tabs | eval {expression} | close_tab {id}" },
    Capability { id: "youtube_video", name: "YouTube control", group: CapabilityGroup::WebMedia, summary: "Open YouTube searches or play the top result in the default browser.", setup: SetupState::Local, triggers: &["youtube", "play video"], usage: "search {query} | play {query} | open {url}" },
    Capability { id: "video_player", name: "Video player", group: CapabilityGroup::WebMedia, summary: "Open a local video in the system player and reopen the last one.", setup: SetupState::Local, triggers: &["play file", "video player"], usage: "play {path} | recent | resume" },
    Capability { id: "meeting_scribe", name: "Meeting scribe", group: CapabilityGroup::WebMedia, summary: "Timestamped notes you dictate, microphone recording on request and transcription by a Whisper server.", setup: SetupState::NeedsSetup, triggers: &["meeting", "scribe", "transcribe"], usage: "start {title} | note {text} | stop | record {seconds} | transcribe {path}" },
    Capability { id: "code_helper", name: "Coding copilot", group: CapabilityGroup::Desktop, summary: "Inspect repositories: find risky markers and leaked keys.", setup: SetupState::Local, triggers: &["review code", "coding", "check project"], usage: "scan {path?} | markers {path?}" },
    Capability { id: "dev_agent", name: "Dev agent", group: CapabilityGroup::Desktop, summary: "Run test, build and lint commands in a project and summarise failures.", setup: SetupState::Local, triggers: &["run tests", "build project", "dev agent"], usage: "detect {path?} | test {path?} | build {path?} | lint {path?}" },
    Capability { id: "git_sentinel", name: "Git sentinel", group: CapabilityGroup::Desktop, summary: "Branch, dirty-state, recent-commit and diff summaries for a repository.", setup: SetupState::Local, triggers: &["git status", "branches", "uncommitted"], usage: "status {path?} | log {path?, n?} | diff {path?} | branches {path?} | scan" },
    Capability { id: "workspace_recall", name: "Workspace recall", group: CapabilityGroup::Knowledge, summary: "Recall recent and remembered projects with their branch and uncommitted work.", setup: SetupState::Local, triggers: &["continue project", "where was i", "recent projects"], usage: "recent | remember {path, note?} | continue" },
    Capability { id: "workspace_matrix", name: "Workspace matrix", group: CapabilityGroup::Autonomy, summary: "Mood presets that arrange apps, folders, pages, audio and lighting in one step.", setup: SetupState::Local, triggers: &["save this desk", "open the desk", "cloak", "coding mode", "focus mode", "content setup"], usage: "list | apply {name} | desk_save {name} | desk_open {name, minimize_others?} | desks | desk_delete {name} | desk_back | cloak (windows away, sound muted, media paused, alerts held) | uncloak" },
    Capability { id: "war_room", name: "War room", group: CapabilityGroup::Desktop, summary: "Tile windows across displays, switch to overdrive and arm telemetry in one move.", setup: SetupState::Local, triggers: &["war room", "battle station", "tile windows"], usage: "engage | tile {layout?: grid|columns} | monitors" },
    Capability { id: "macro_protocol", name: "Macro protocol", group: CapabilityGroup::Autonomy, summary: "Record and replay capability chains, and routines that run them on a schedule or when something happens (app, battery, charger, Wi-Fi, USB, headphones, idle, unlock, folder), and long tasks: durable step plans that watch the screen for hours and survive a restart.", setup: SetupState::Local, triggers: &["macro", "routine", "workflow", "every morning", "when i open", "long task", "keep watching", "until they", "undo that", "what did you change", "prove it"], usage: "record {name, steps:[{id, args}]} | list | show {name} | run {name} | delete {name} | routine_add {text | trigger:{kind,…}, steps:[{kind: capability|say|directive,…}], name?} | routines | routine_run|routine_pause|routine_resume|routine_delete {id|name} | plan_create {goal, steps:[{key?, kind: capability|directive|say|watch_until, after?:[keys], …}], max_minutes?, max_iterations?} | plans | plan_status|plan_cancel {id} | plan_resolve {id, step, as: done|retry|skip} | rewind {scope?: last|minutes|steps|all, n?} (undo what you changed) | changes | receipt (prove what you did) | history_clear | playbooks | playbook_delete {id?} | playbook_reject" },
    Capability { id: "quick_timer", name: "Quick timer", group: CapabilityGroup::Desktop, summary: "Start, check and cancel lightweight session timers.", setup: SetupState::Local, triggers: &["timer", "countdown", "pomodoro"], usage: "start {seconds|duration, label?} | list | cancel {id|label?}" },
    Capability { id: "reminder", name: "Reminder", group: CapabilityGroup::Knowledge, summary: "Persistent due-date reminders that feed the boot briefing and watcher.", setup: SetupState::Local, triggers: &["remind me", "reminders", "due"], usage: "add {text (with time phrase) | text, when} | list | done {id} | snooze {id, minutes?}" },
    Capability { id: "proactive", name: "Proactive briefing", group: CapabilityGroup::Autonomy, summary: "Briefings plus proactive alerts: battery, disk, temperature, network, headset battery, meetings and finished tasks, with quiet hours and do-not-disturb.", setup: SetupState::Local, triggers: &["brief me", "morning briefing", "what did i miss", "alerts", "tell me when"], usage: "briefing | alerts | alert {kind, on} | dnd {on} | watch {pid|name} | heartbeat" },
    Capability { id: "network_auditor", name: "Network auditor", group: CapabilityGroup::Security, summary: "Listening sockets from the OS table, HTTPS reachability and local port checks.", setup: SetupState::Local, triggers: &["network audit", "open ports", "ports"], usage: "audit {url?} | check {host, port}" },
    Capability { id: "network_scanner", name: "Network scanner", group: CapabilityGroup::Security, summary: "Devices on the local subnet: port probe plus the neighbour (ARP) table.", setup: SetupState::Local, triggers: &["scan network", "lan scan", "devices"], usage: "scan {subnet?, ports?} | arp" },
    Capability { id: "airspace_sentinel", name: "Wireless airspace", group: CapabilityGroup::Security, summary: "Nearby Wi-Fi networks, signal and security via the native Windows WLAN API.", setup: SetupState::Hardware, triggers: &["airspace", "wifi scan", "wireless"], usage: "scan" },
    Capability { id: "sentry_protocol", name: "Security sentry", group: CapabilityGroup::Security, summary: "Camera motion sentry with pictures and cooldown; says so when the camera goes blind; Telegram alerts when switched on.", setup: SetupState::Hardware, triggers: &["sentry", "watch camera", "intruder"], usage: "arm {minutes?, threshold?} | disarm | status | check" },
    Capability { id: "biometric_sentinel", name: "Camera view check", group: CapabilityGroup::Security, summary: "Compare the camera view with a saved one (not face recognition) or describe what it shows.", setup: SetupState::Hardware, triggers: &["biometric", "who is there"], usage: "capture | enroll {name} | verify {name?} | describe" },
    Capability { id: "background_monitor", name: "Background watchdog", group: CapabilityGroup::Security, summary: "Find noisy background processes and report resource outliers.", setup: SetupState::Local, triggers: &["background apps", "what is running", "watchdog"], usage: "scan" },
    Capability { id: "send_message", name: "Messaging", group: CapabilityGroup::Integrations, summary: "Send Telegram messages or WhatsApp Web bridge payloads from configured credentials.", setup: SetupState::NeedsSetup, triggers: &["send message", "telegram", "whatsapp"], usage: "telegram {text, chat_id?} | whatsapp {to, text}" },
    Capability { id: "connectors", name: "Connectors", group: CapabilityGroup::Integrations, summary: "Gmail, Google Calendar and Drive, GitHub, Spotify, any MCP server (stdio or HTTP with OAuth) and API connectors built from a website you approve; connected tools also appear as server__tool; writes need the local confirmation.", setup: SetupState::NeedsSetup, triggers: &["connectors", "mcp server", "connector status"], usage: "status | tools {server?} | call {tool, args} | more {page} | inbox | agenda {range?: today|tomorrow|week} | catalog | connect {name} | sign_in {name} | sign_out {name} | disconnect {name} | resources {server} | build {site, max_attempts?, max_seconds?, signin_secs?, name?} | custom | custom_show {name} | custom_enable {name} | custom_disable {name} | custom_remove {name}" },
    Capability { id: "omni_telepathy", name: "Omni relay", group: CapabilityGroup::Integrations, summary: "Long-poll the Telegram bot for remote commands from allow-listed users.", setup: SetupState::NeedsSetup, triggers: &["telegram relay", "remote control"], usage: "status | poll | enable | disable" },
    Capability { id: "cloud_watchtower", name: "Cloud watchtower", group: CapabilityGroup::Integrations, summary: "Probe saved endpoints with timed HTTPS requests when asked and report status and latency.", setup: SetupState::Local, triggers: &["watch sites", "uptime", "cloud"], usage: "probe {urls:[..]} | add {url} | remove {url} | list | check" },
    Capability { id: "flight_finder", name: "Travel scout", group: CapabilityGroup::Integrations, summary: "Build flight/hotel search links and remember travel constraints.", setup: SetupState::Local, triggers: &["flights", "travel", "hotel"], usage: "search {from, to, date?, return_date?, adults?} | hotels {city, checkin?, checkout?} | remember {note}" },
    Capability { id: "drone_swarm", name: "Drone swarm", group: CapabilityGroup::Integrations, summary: "Fan out read-only tasks to parallel worker threads and merge their reports.", setup: SetupState::Local, triggers: &["swarm", "parallel research", "drone"], usage: "run {tasks:[{id, args}]}" },
    Capability { id: "android_bridge", name: "Android bridge", group: CapabilityGroup::Integrations, summary: "Developer route to an Android device on a USB cable (adb). For the owner's own phone use phone_link.", setup: SetupState::Hardware, triggers: &["android", "adb"], usage: "devices | notifications | screenshot | tap {x, y} | text {text} | key {code} | open {url} | battery" },
    Capability { id: "phone_link", name: "Phone link", group: CapabilityGroup::Integrations, summary: "Your own paired phone over your network. It works inside the apps of an Android phone: reads its screen, taps, types, scrolls. Also: notify, speak, ring, open links and apps, torch, clipboard, battery, volume, timers, alarms, dialer. \"On my phone\" and \"in mobile\" always mean this, never the PC.", setup: SetupState::NeedsSetup, triggers: &["my phone"], usage: "devices | notify {title?, text} | say {text} | ring {on?} | open_url {url} | open_app {name} | torch {on?} | clip_set {text?: default the PC clipboard} | clip_get | battery | volume {level} | timer {seconds, label?} | alarm {hour, minute, label?} | dial {number} | pair | unpair {name} | screen: what the phone shows, as a numbered list | tap {n, or text, or x and y 0..1000} | long_press {same} | type {text, n?: field, add?: keep what is there, enter?} | scroll {direction, n?} | back | home | recents; every step answers with the new screen, use the numbers of the last one; phone: \"name\" picks one phone" },
    Capability { id: "game_updater", name: "Game updater", group: CapabilityGroup::Integrations, summary: "Find Steam/Epic clients and installed games and open their update queues.", setup: SetupState::Local, triggers: &["update games", "steam", "game updater"], usage: "scan | update {app?}" },
    Capability { id: "purge_protocol", name: "Purge protocol", group: CapabilityGroup::Autonomy, summary: "Dry-run and confirmed cleanup of stale files in user temp folders.", setup: SetupState::Local, triggers: &["purge", "clean temp", "free space"], usage: "scan {days?} | purge {days?}" },
    Capability { id: "system_utility", name: "System utility", group: CapabilityGroup::Desktop, summary: "Hostname, OS, CPU, disk usage, environment names, locale and PATH diagnostics.", setup: SetupState::Local, triggers: &["hostname", "disk space", "system info"], usage: "info | path_check" },
    Capability { id: "computer_settings", name: "Computer settings", group: CapabilityGroup::Desktop, summary: "Brightness, dark/light mode, Wi-Fi and Bluetooth radios, mic mute, do-not-disturb, and native Settings pages.", setup: SetupState::Local, triggers: &["settings", "brightness", "dark mode", "wifi off", "mute mic", "do not disturb"], usage: "open {page} | list | brightness {percent|direction} | theme {mode: dark|light|toggle} | wifi {on} | bluetooth {on} | mic {mute?} | dnd {on?} | audio_device {name?}" },
];

const _: () = assert!(CAPABILITIES.len() == 53);

pub fn find(id: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|c| c.id == id)
}

pub fn all() -> &'static [Capability] {
    CAPABILITIES
}

/// Every capability id, for tool-schema enums.
pub fn ids() -> Vec<&'static str> {
    CAPABILITIES.iter().map(|c| c.id).collect()
}

/// One line per capability: `id — summary. ops: usage`.
pub fn manual() -> &'static str {
    // The registry is static: build the manual once, not on every turn.
    static MANUAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MANUAL.get_or_init(|| {
        let mut out = String::new();
        for c in CAPABILITIES {
            out.push_str(&format!("- {} — {} ops: {}\n", c.id, c.summary, c.usage));
        }
        out
    })
}

fn js_str(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The JavaScript array literal mirrored in `preview/app.js`.
pub fn preview_js() -> String {
    let mut out = String::from("  const CAPABILITIES = [\n");
    for c in CAPABILITIES {
        out.push_str(&format!(
            "    {{ id: {}, name: {}, group: {}, summary: {}, setup: {}, usage: {} }},\n",
            js_str(c.id),
            js_str(c.name),
            js_str(c.group.label()),
            js_str(c.summary),
            js_str(c.setup.label()),
            js_str(c.usage)
        ));
    }
    out.push_str("  ];\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_has_exactly_53_unique_capabilities() {
        assert_eq!(CAPABILITIES.len(), 53);
        let ids: BTreeSet<_> = CAPABILITIES.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), 53);
        for c in CAPABILITIES {
            assert!(!c.summary.is_empty(), "{} needs a summary", c.id);
            assert!(!c.triggers.is_empty(), "{} needs triggers", c.id);
        }
    }

    #[test]
    fn every_group_is_populated() {
        for g in CapabilityGroup::ALL {
            assert!(CAPABILITIES.iter().any(|c| c.group == g));
        }
    }

    #[test]
    fn every_capability_documents_its_operations() {
        for c in CAPABILITIES {
            assert!(!c.usage.trim().is_empty(), "{} needs usage", c.id);
        }
        assert_eq!(manual().lines().count(), 53);
    }

    /// The README tables carry every capability exactly as registered.
    #[test]
    fn readme_tables_are_in_sync() {
        let readme = include_str!("../../../README.md").replace("\r\n", "\n");
        for c in CAPABILITIES {
            let usage = c.usage.replace('|', "\\|");
            let row = format!("| `{}` | {} | {} | {} | `{usage}` |\n", c.id, c.name, c.setup.label(), c.summary);
            assert!(readme.contains(&row), "README.md needs this row in its capability tables:\n{row}");
        }
    }

    /// `preview/app.js` must embed exactly the array `preview_js()` renders.
    /// Regenerate it with `kratos capabilities --preview-js`.
    #[test]
    fn preview_registry_is_in_sync() {
        // git autocrlf checks the file out with CRLF on Windows; the content is what matters
        let app_js = include_str!("../../../preview/app.js").replace("\r\n", "\n");
        let expected = preview_js();
        assert!(
            app_js.contains(&expected),
            "preview/app.js is out of sync with the Rust registry; run `kratos capabilities --preview-js` and paste the array"
        );
    }
}

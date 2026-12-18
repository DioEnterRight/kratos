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

impl CapabilityGroup {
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
}

/// The canonical 51-capability Ultron parity suite, re-engineered in Rust.
/// The browser preview and docs consume this exact list.
pub const CAPABILITIES: &[Capability] = &[
    Capability { id: "self_evolution", name: "Self-evolution", group: CapabilityGroup::Autonomy, summary: "Run fuel-limited WebAssembly tool plugins hot-loaded by Project Prometheus.", setup: SetupState::NeedsSetup, triggers: &["evolve", "new tool", "prometheus"] },
    Capability { id: "chronos_predictive", name: "Predictive context", group: CapabilityGroup::Autonomy, summary: "Watch heavy windows and offer overdrive power plans, working-set trims and streak awareness.", setup: SetupState::Local, triggers: &["overdrive", "chronos", "gaming mode"] },
    Capability { id: "gesture_control", name: "Gesture control", group: CapabilityGroup::Autonomy, summary: "On-demand hand-landmark camera control with camera fully released when off.", setup: SetupState::Hardware, triggers: &["gesture", "minority", "hand control"] },
    Capability { id: "cerebro_memory", name: "Memory graph", group: CapabilityGroup::Autonomy, summary: "Embedded SQLite FTS5 plus 384-D vector and entity-graph recall.", setup: SetupState::Local, triggers: &["remember", "recall", "cerebro"] },
    Capability { id: "iot_overlord", name: "Smart home", group: CapabilityGroup::Autonomy, summary: "Home Assistant scenes for coding cyan, crimson alert, amber focus and stealth.", setup: SetupState::NeedsSetup, triggers: &["lights", "genesis", "blackout"] },
    Capability { id: "voice_matrix", name: "Voice matrix", group: CapabilityGroup::Interface, summary: "Executive DSP voice presets and native speech synthesis routing.", setup: SetupState::Local, triggers: &["voice", "speak", "voice preset"] },
    Capability { id: "screen_processor", name: "Screen understanding", group: CapabilityGroup::Interface, summary: "Capture the active display without the HUD and route frames to a vision model.", setup: SetupState::Local, triggers: &["screen", "screenshot", "what is on screen"] },
    Capability { id: "desktop_control", name: "Desktop control", group: CapabilityGroup::Desktop, summary: "Bézier pointer motor, paced typing, shortcuts and window management.", setup: SetupState::Local, triggers: &["click", "type", "move mouse"] },
    Capability { id: "clipboard_control", name: "Smart clipboard", group: CapabilityGroup::Desktop, summary: "Clipboard read/write with persistent history and text transforms.", setup: SetupState::Local, triggers: &["clipboard", "copy", "paste"] },
    Capability { id: "file_controller", name: "File operations", group: CapabilityGroup::Knowledge, summary: "List, search, organise with undo and recycle files safely.", setup: SetupState::Local, triggers: &["files", "organize desktop", "find file"] },
    Capability { id: "file_processor", name: "File processing", group: CapabilityGroup::Knowledge, summary: "Hash, inspect, de-duplicate and preview text and image metadata.", setup: SetupState::Local, triggers: &["file info", "hash", "duplicates"] },
    Capability { id: "open_app", name: "App launcher", group: CapabilityGroup::Desktop, summary: "Launch applications and documents with argument validation.", setup: SetupState::Local, triggers: &["open", "launch", "start app"] },
    Capability { id: "process_manager", name: "Process manager", group: CapabilityGroup::Desktop, summary: "Inspect resource-heavy processes and end tasks behind a local confirmation.", setup: SetupState::Local, triggers: &["processes", "kill process", "top"] },
    Capability { id: "system_monitor", name: "System monitor", group: CapabilityGroup::Desktop, summary: "CPU, memory, network throughput, uptime and storage telemetry.", setup: SetupState::Local, triggers: &["system status", "cpu", "memory"] },
    Capability { id: "system_command", name: "System command", group: CapabilityGroup::Desktop, summary: "Run shell commands only after local hardware-gated confirmation.", setup: SetupState::Local, triggers: &["run command", "terminal", "shell"] },
    Capability { id: "power_controls", name: "Power controls", group: CapabilityGroup::Desktop, summary: "Switch between Balanced and High Performance plans and trim working sets.", setup: SetupState::Local, triggers: &["power plan", "performance", "trim memory"] },
    Capability { id: "audio_matrix", name: "Audio matrix", group: CapabilityGroup::Interface, summary: "Route volume presets, mute and output levels across workspaces.", setup: SetupState::Local, triggers: &["volume", "mute", "audio preset"] },
    Capability { id: "media_controller", name: "Media controls", group: CapabilityGroup::WebMedia, summary: "Play, pause, skip and adjust media through native media keys.", setup: SetupState::Local, triggers: &["pause music", "next track", "media"] },
    Capability { id: "weather_report", name: "Weather report", group: CapabilityGroup::WebMedia, summary: "Open-Meteo current conditions and short forecast for your place.", setup: SetupState::NeedsSetup, triggers: &["weather", "forecast", "temperature"] },
    Capability { id: "web_search", name: "Web search", group: CapabilityGroup::WebMedia, summary: "Search with SearXNG, Brave or keyless DuckDuckGo HTML.", setup: SetupState::Local, triggers: &["search", "look up", "google"] },
    Capability { id: "web_autopilot", name: "Web autopilot", group: CapabilityGroup::WebMedia, summary: "Drive a Chromium tab over the DevTools Protocol: navigate, click, type, read.", setup: SetupState::NeedsSetup, triggers: &["browse to", "web autopilot", "fill form"] },
    Capability { id: "browser_control", name: "Browser control", group: CapabilityGroup::WebMedia, summary: "Open URLs, list CDP targets and evaluate page scripts in a debugging browser.", setup: SetupState::NeedsSetup, triggers: &["browser", "open url", "page title"] },
    Capability { id: "youtube_video", name: "YouTube control", group: CapabilityGroup::WebMedia, summary: "Open YouTube searches or a specific video in the default browser.", setup: SetupState::Local, triggers: &["youtube", "play video"] },
    Capability { id: "video_player", name: "Video player", group: CapabilityGroup::WebMedia, summary: "Open a local video in the system player with a resume bookmark.", setup: SetupState::Local, triggers: &["play file", "video player"] },
    Capability { id: "meeting_scribe", name: "Meeting scribe", group: CapabilityGroup::WebMedia, summary: "Timestamped meeting notes and Whisper-compatible local transcription.", setup: SetupState::NeedsSetup, triggers: &["meeting", "scribe", "transcribe"] },
    Capability { id: "code_helper", name: "Coding copilot", group: CapabilityGroup::Desktop, summary: "Inspect repositories, find risky markers and run focused checks.", setup: SetupState::Local, triggers: &["review code", "coding", "check project"] },
    Capability { id: "dev_agent", name: "Dev agent", group: CapabilityGroup::Desktop, summary: "Run test, build and lint commands in a project and summarise failures.", setup: SetupState::Local, triggers: &["run tests", "build project", "dev agent"] },
    Capability { id: "git_sentinel", name: "Git sentinel", group: CapabilityGroup::Desktop, summary: "Branch, dirty-state, recent-commit and diff summaries for a repository.", setup: SetupState::Local, triggers: &["git status", "branches", "uncommitted"] },
    Capability { id: "workspace_recall", name: "Workspace recall", group: CapabilityGroup::Knowledge, summary: "Recall recent projects, paths and unfinished work from memory and disk.", setup: SetupState::Local, triggers: &["continue project", "where was i", "recent projects"] },
    Capability { id: "workspace_matrix", name: "Workspace matrix", group: CapabilityGroup::Autonomy, summary: "Mood presets that arrange apps, folders, pages, audio and lighting in one step.", setup: SetupState::Local, triggers: &["coding mode", "focus mode", "content setup"] },
    Capability { id: "war_room", name: "War room", group: CapabilityGroup::Desktop, summary: "Open the project war board, tile windows across displays and arm telemetry.", setup: SetupState::Local, triggers: &["war room", "battle station", "tile windows"] },
    Capability { id: "macro_protocol", name: "Macro protocol", group: CapabilityGroup::Autonomy, summary: "Record, list and replay named capability chains with step logs.", setup: SetupState::Local, triggers: &["macro", "routine", "workflow"] },
    Capability { id: "quick_timer", name: "Quick timer", group: CapabilityGroup::Desktop, summary: "Start, check and cancel lightweight session timers.", setup: SetupState::Local, triggers: &["timer", "countdown", "pomodoro"] },
    Capability { id: "reminder", name: "Reminder", group: CapabilityGroup::Knowledge, summary: "Persistent due-date reminders that feed the boot briefing and watcher.", setup: SetupState::Local, triggers: &["remind me", "reminders", "due"] },
    Capability { id: "proactive", name: "Proactive briefing", group: CapabilityGroup::Autonomy, summary: "Boot and wake briefing from memory, git state, reminders and system vitals.", setup: SetupState::Local, triggers: &["brief me", "morning briefing", "what did i miss"] },
    Capability { id: "network_auditor", name: "Network auditor", group: CapabilityGroup::Security, summary: "Listening sockets from the OS table, HTTPS reachability and local port checks.", setup: SetupState::Local, triggers: &["network audit", "open ports", "ports"] },
    Capability { id: "network_scanner", name: "Network scanner", group: CapabilityGroup::Security, summary: "Local-subnet host discovery, port probe and ARP table parser.", setup: SetupState::Local, triggers: &["scan network", "lan scan", "devices"] },
    Capability { id: "airspace_sentinel", name: "Wireless airspace", group: CapabilityGroup::Security, summary: "Nearby Wi-Fi beacon inventory via the Windows WLAN service.", setup: SetupState::Hardware, triggers: &["airspace", "wifi scan", "wireless"] },
    Capability { id: "sentry_protocol", name: "Security sentry", group: CapabilityGroup::Security, summary: "On-demand camera motion sentry with cooldown and Telegram alerts.", setup: SetupState::Hardware, triggers: &["sentry", "watch camera", "intruder"] },
    Capability { id: "biometric_sentinel", name: "Biometric sentry", group: CapabilityGroup::Security, summary: "Capture an identity frame and hand it to a local face-embedding model.", setup: SetupState::Hardware, triggers: &["face id", "biometric", "who is there"] },
    Capability { id: "background_monitor", name: "Background watchdog", group: CapabilityGroup::Security, summary: "Find noisy background processes and report resource outliers.", setup: SetupState::Local, triggers: &["background apps", "what is running", "watchdog"] },
    Capability { id: "send_message", name: "Messaging", group: CapabilityGroup::Integrations, summary: "Send Telegram messages or WhatsApp Web bridge payloads from configured credentials.", setup: SetupState::NeedsSetup, triggers: &["send message", "telegram", "whatsapp"] },
    Capability { id: "omni_telepathy", name: "Omni relay", group: CapabilityGroup::Integrations, summary: "Long-poll the Telegram bot for remote commands from allow-listed users.", setup: SetupState::NeedsSetup, triggers: &["telegram relay", "remote control"] },
    Capability { id: "cloud_watchtower", name: "Cloud watchtower", group: CapabilityGroup::Integrations, summary: "Probe endpoints with timed HTTPS requests and report status/latency.", setup: SetupState::Local, triggers: &["watch sites", "uptime", "cloud"] },
    Capability { id: "flight_finder", name: "Travel scout", group: CapabilityGroup::Integrations, summary: "Build flight/hotel search links and remember travel constraints.", setup: SetupState::Local, triggers: &["flights", "travel", "hotel"] },
    Capability { id: "drone_swarm", name: "Drone swarm", group: CapabilityGroup::Integrations, summary: "Fan out a task to parallel local worker threads and merge their reports.", setup: SetupState::Local, triggers: &["swarm", "parallel research", "drone"] },
    Capability { id: "android_bridge", name: "Android bridge", group: CapabilityGroup::Integrations, summary: "Use a connected ADB device for notifications, taps, text and screenshots.", setup: SetupState::Hardware, triggers: &["android", "phone", "adb"] },
    Capability { id: "game_updater", name: "Game updater", group: CapabilityGroup::Integrations, summary: "Find Steam/Epic clients and launch their update checks.", setup: SetupState::NeedsSetup, triggers: &["update games", "steam", "game updater"] },
    Capability { id: "purge_protocol", name: "Purge protocol", group: CapabilityGroup::Autonomy, summary: "Dry-run and confirmed cleanup of stale files in user temp folders.", setup: SetupState::Local, triggers: &["purge", "clean temp", "free space"] },
    Capability { id: "system_utility", name: "System utility", group: CapabilityGroup::Desktop, summary: "Hostname, disk usage, environment names, locale and path diagnostics.", setup: SetupState::Local, triggers: &["hostname", "disk space", "system info"] },
    Capability { id: "computer_settings", name: "Computer settings", group: CapabilityGroup::Desktop, summary: "Open native display, sound, Bluetooth, power and Windows Update pages.", setup: SetupState::Local, triggers: &["settings", "bluetooth settings", "display settings"] },
];

const _: () = assert!(CAPABILITIES.len() == 51);

pub fn find(id: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|c| c.id == id)
}

pub fn all() -> &'static [Capability] {
    CAPABILITIES
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_has_exactly_51_unique_capabilities() {
        assert_eq!(CAPABILITIES.len(), 51);
        let ids: BTreeSet<_> = CAPABILITIES.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), 51);
        for c in CAPABILITIES {
            assert!(!c.summary.is_empty(), "{} needs a summary", c.id);
            assert!(!c.triggers.is_empty(), "{} needs triggers", c.id);
        }
    }

    #[test]
    fn every_group_is_populated() {
        for g in [CapabilityGroup::Autonomy, CapabilityGroup::Interface, CapabilityGroup::Desktop, CapabilityGroup::Knowledge, CapabilityGroup::Security, CapabilityGroup::WebMedia, CapabilityGroup::Integrations] {
            assert!(CAPABILITIES.iter().any(|c| c.group == g));
        }
    }
}

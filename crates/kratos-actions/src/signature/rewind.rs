//! Rewind: a journal of what KRATOS changed, each entry with its inverse where
//! one truly exists.
//!
//! An undo runs newest first and only touches things still the way KRATOS left
//! them: a file you edited, a window you moved or a volume you turned since is
//! left alone and reported. Nothing is deleted for good; files KRATOS created
//! go to the Recycle Bin (or its own trash where the drive has none).

use super::world::{self, Win, WinState};
use crate::engine::{Args, CapabilityEngine};
use crate::files;
use kratos_core::{safety::redact_secrets, CapabilityOutcome};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// The journal never grows past this many changes…
pub const MAX_ENTRIES: usize = 200;
/// …or keeps one older than two weeks.
pub const MAX_AGE_MS: u64 = 14 * 24 * 3600 * 1000;
/// Folders larger than this cannot be verified, so they are never removed.
const MAX_PRINT_ENTRIES: usize = 5000;

/// Settings an undo can put back.
const SETTING_KEYS: &[&str] = &[
    "autopilot",
    "confirm_destructive",
    "memory_mode",
    "orb_color",
    "tts_voice",
    "gemini_voice",
    "voice_mode",
    "speak_replies",
    "style",
    "ptt_hotkey",
    "agent_cursor",
    "patience_ms",
    "rewind_history",
    "receipts",
    "pointer_trail",
];

/// What a file or folder looked like when KRATOS left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Print {
    pub bytes: u64,
    pub newest_ms: u64,
    pub items: u32,
}

pub fn print_of(path: &Path) -> Option<Print> {
    fn walk(path: &Path, depth: u32, acc: &mut Print) -> Option<()> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        acc.items += 1;
        if acc.items as usize > MAX_PRINT_ENTRIES || depth > 32 {
            return None;
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).ok()? {
                walk(&entry.ok()?.path(), depth + 1, acc)?;
            }
        } else {
            acc.bytes = acc.bytes.saturating_add(meta.len());
            let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            acc.newest_ms = acc.newest_ms.max(modified.map_or(0, |d| d.as_millis() as u64));
        }
        Some(())
    }
    let mut acc = Print { bytes: 0, newest_ms: 0, items: 0 };
    walk(path, 0, &mut acc)?;
    Some(acc)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Moved {
    pub from: PathBuf,
    pub to: PathBuf,
    pub print: Option<Print>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub path: PathBuf,
    /// A new folder: removed only while still empty.
    pub empty_folder: bool,
    pub print: Option<Print>,
}

/// One reversible (or honestly irreversible) change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Files { moves: Vec<Moved>, organize: bool },
    Made { items: Vec<Made> },
    Layout { windows: Vec<(Win, Win)> },
    Opened { windows: Vec<Win> },
    Volume { before: (u64, bool), after: (u64, bool) },
    Brightness { before: u64, after: u64 },
    Theme { before: String, after: String },
    Radio { radio: String, before: bool, after: bool },
    Mic { before: bool, after: bool },
    Dnd { before: bool, after: bool },
    Clipboard { after: u64 },
    Setting { key: String, before: Value, after: Value },
    Cloak,
    Kept { why: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub at_ms: u64,
    /// Changes from one request share this.
    pub task: u64,
    pub what: String,
    pub change: Change,
    /// Undone, or looked at and honestly given up on.
    #[serde(default)]
    pub settled: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Journal {
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub next_id: u64,
}

/// Which changes an undo covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Everything from the latest request.
    Last,
    Minutes(u64),
    Steps(usize),
    All,
    /// The latest "organize".
    Organize,
}

impl Journal {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        super::write_json(path, self)
    }

    pub fn push(&mut self, at_ms: u64, task: u64, what: String, change: Change) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.entries.push(Entry { id, at_ms, task, what, change, settled: false });
        self.trim(at_ms);
        id
    }

    pub fn trim(&mut self, now_ms: u64) {
        self.entries.retain(|e| now_ms.saturating_sub(e.at_ms) <= MAX_AGE_MS);
        let extra = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..extra);
    }

    /// Undoing `scope` would close windows KRATOS opened.
    pub(crate) fn closes_windows(&self, scope: Scope, now_ms: u64) -> bool {
        let ids = self.select(scope, now_ms);
        self.entries.iter().any(|x| ids.contains(&x.id) && matches!(x.change, Change::Opened { .. }))
    }

    /// The organise it would undo is the one that made exactly these moves
    /// (an empty list: there is no organise file to disagree).
    pub(crate) fn covers(&self, moves: &[(PathBuf, PathBuf)], now_ms: u64) -> bool {
        let ids = self.select(Scope::Organize, now_ms);
        self.entries.iter().filter(|x| ids.contains(&x.id)).any(|x| match &x.change {
            Change::Files { moves: mine, .. } => {
                moves.is_empty()
                    || (mine.len() == moves.len() && moves.iter().all(|(f, t)| mine.iter().any(|m| &m.from == f && &m.to == t)))
            }
            _ => false,
        })
    }

    /// Ids to undo, newest first.
    pub fn select(&self, scope: Scope, now_ms: u64) -> Vec<u64> {
        let open = self.entries.iter().rev().filter(|e| !e.settled);
        match scope {
            Scope::Last => {
                let task = self.entries.iter().rev().find(|e| !e.settled).map(|e| e.task);
                open.filter(|e| Some(e.task) == task).map(|e| e.id).collect()
            }
            Scope::Minutes(m) => {
                let since = now_ms.saturating_sub(m.saturating_mul(60_000));
                open.filter(|e| e.at_ms >= since).map(|e| e.id).collect()
            }
            Scope::Steps(n) => open.take(n).map(|e| e.id).collect(),
            Scope::All => open.map(|e| e.id).collect(),
            Scope::Organize => open.filter(|e| matches!(e.change, Change::Files { organize: true, .. })).take(1).map(|e| e.id).collect(),
        }
    }
}

// ---------------------------------------------------------------------------
// Capture: what must be read before a change, because it is gone afterwards
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) enum Pre {
    Files,
    Copy { replaced: bool },
    Folders(Vec<PathBuf>),
    Made(PathBuf),
    Windows(Vec<Win>),
    Volume(u64, bool),
    Brightness(u64),
    Theme,
    Radio,
    Mic,
    Dnd(bool),
    Clipboard(String),
    Settings(Value),
    Cloak,
    Kept(&'static str),
}

const INPUT_WHY: &str = "typing and clicks can't be taken back from outside the app; Ctrl+Z there may";

fn read_volume(e: &CapabilityEngine) -> Option<(u64, bool)> {
    let v = e.ctx.hooks.volume().ok()?;
    Some((v.get("percent")?.as_u64()?, v.get("muted").and_then(Value::as_bool).unwrap_or(false)))
}

fn read_brightness(e: &CapabilityEngine) -> Option<u64> {
    percent_of(&e.ctx.hooks.system_control("brightness", &json!({})).ok()?)
}

fn percent_of(v: &Value) -> Option<u64> {
    v.get("percent").and_then(Value::as_u64).or_else(|| v.get("displays")?.get(0)?.get("percent")?.as_u64())
}

fn read_clipboard(e: &CapabilityEngine) -> Option<String> {
    let v = e.ctx.hooks.system_control("clipboard", &json!({ "op": "get" })).ok()?;
    Some(v.get("text").and_then(Value::as_str).unwrap_or("").to_string())
}

fn hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.replace("\r\n", "\n").hash(&mut h);
    h.finish()
}

fn settings_now(e: &CapabilityEngine) -> Value {
    e.kratos_settings(&json!({ "op": "get" }), false).data
}

/// Read what an undo of this call would need. `None`: the call changes nothing.
pub(crate) fn capture(e: &CapabilityEngine, cap: &str, args: &Value) -> Option<Pre> {
    let a = Args(args);
    let windows = || world::windows(e.ctx.hooks.as_ref(), false).ok().map(Pre::Windows);
    match cap {
        "file_controller" => match a.op("list").as_str() {
            "move" | "rename" | "trash" | "delete" | "recycle" | "remove" | "restore" | "untrash" | "organize" | "organise" | "tidy" => {
                Some(Pre::Files)
            }
            "copy" | "duplicate" => {
                let (from, to) = (a.path("from")?, a.path("to")?);
                let to = if to.is_dir() { to.join(from.file_name()?) } else { to };
                Some(Pre::Copy { replaced: to.exists() })
            }
            "mkdir" | "create_folder" => {
                let missing: Vec<PathBuf> =
                    a.path("path")?.ancestors().take_while(|p| !p.as_os_str().is_empty() && !p.exists()).map(Path::to_path_buf).collect();
                (!missing.is_empty()).then_some(Pre::Folders(missing))
            }
            _ => None,
        },
        "file_processor" if a.op("") == "resize_image" => a.path("out").filter(|p| !p.exists()).map(Pre::Made),
        "clipboard_control" => match a.op("read").as_str() {
            "write" | "set" | "copy" => read_clipboard(e).map(Pre::Clipboard),
            "transform" if a.str("kind").is_none_or(|k| k != "count") => read_clipboard(e).map(Pre::Clipboard),
            _ => None,
        },
        "audio_matrix" => match a.op("get").as_str() {
            "set" | "volume" | "up" | "down" | "raise" | "lower" | "mute" | "unmute" | "toggle_mute" | "toggle" | "preset" => {
                read_volume(e).map(|(p, m)| Pre::Volume(p, m))
            }
            _ => None,
        },
        "computer_settings" => match a.op("open").as_str() {
            "brightness" if ["percent", "level", "value", "direction"].iter().any(|k| a.0.get(*k).is_some()) => {
                read_brightness(e).map(Pre::Brightness)
            }
            "theme" => Some(Pre::Theme),
            "wifi" | "bluetooth" => Some(Pre::Radio),
            "mic" => Some(Pre::Mic),
            "dnd" => Some(Pre::Dnd(e.proactive.dnd())),
            _ => None,
        },
        kratos_core::autopilot::SETTINGS_TOOL => {
            let sets = ["value", "changes", "settings"].iter().any(|k| a.0.get(*k).is_some());
            sets.then(|| Pre::Settings(settings_now(e)))
        }
        "desktop_control" => match a.op("act").as_str() {
            "minimize" | "maximize" | "restore" | "tile" | "snap" => windows(),
            "throw" | "throw_window" | "next_screen" | "move_to_screen" | "move_to_monitor" => windows(),
            "this" if matches!(a.str("verb").as_deref(), Some("move" | "minimize" | "maximize" | "restore")) => windows(),
            "close" => Some(Pre::Kept("a closed window can't be brought back as it was; open the app again")),
            "this" if a.str("verb").as_deref() == Some("close") => {
                Some(Pre::Kept("a closed window can't be brought back as it was; open the app again"))
            }
            "type" | "write" | "key" | "press" | "hotkey" | "shortcut" | "click" | "double_click" | "right_click" | "middle_click"
            | "ui_act" | "ui_click" | "do_it" | "do_shown" | "app_action" | "app" | "app_type" | "act" => Some(Pre::Kept(INPUT_WHY)),
            _ => None,
        },
        "war_room" if matches!(a.op("engage").as_str(), "engage" | "tile") => windows(),
        "workspace_matrix" if matches!(a.op("list").as_str(), "desk_open" | "desk_back") => windows(),
        "workspace_matrix" if a.op("list") == "cloak" => Some(Pre::Cloak),
        "open_app" => match a.op("open").as_str() {
            "open" | "launch" | "start" | "run" => windows(),
            "close" => Some(Pre::Kept("a closed app can't be brought back as it was; open it again")),
            _ => None,
        },
        "system_command" => Some(Pre::Kept("a command that already ran can't be taken back")),
        "send_message" => Some(Pre::Kept("a sent message can't be recalled from here")),
        "connectors" if matches!(a.op("").as_str(), "call" | "run" | "invoke") => {
            let tool = a.str("tool").or_else(|| a.str("name")).unwrap_or_default();
            e.connectors
                .tools()
                .iter()
                .any(|t| t.write && (t.name == tool || (t.remote == tool && a.str("server").as_deref() == Some(t.server.as_str()))))
                .then_some(Pre::Kept("what a connector sent can't be recalled from here"))
        }
        "process_manager" if a.op("list") == "kill" => Some(Pre::Kept("an ended process can't be restored")),
        "power_controls" if matches!(a.op("").as_str(), "sleep" | "restart" | "shutdown" | "lock" | "plan") => {
            Some(Pre::Kept("power actions have no undo"))
        }
        "cerebro_memory" if matches!(a.op("").as_str(), "forget" | "forget_all") => Some(Pre::Kept("forgotten memories stay forgotten")),
        _ => None,
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
}

fn moved(from: PathBuf, to: PathBuf) -> Moved {
    let print = print_of(&to);
    Moved { from, to, print }
}

/// The newest trash record whose `key` ("from" or "to") matches.
fn trash_record(e: &CapabilityEngine, matches: impl Fn(&Path, &Path) -> bool) -> Option<(PathBuf, PathBuf)> {
    let root = e.data_dir().join("trash");
    let manifest = std::fs::read_to_string(root.join("manifest.jsonl")).ok()?;
    manifest.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|v| {
        let from = PathBuf::from(v.get("from")?.as_str()?);
        let to = PathBuf::from(v.get("to")?.as_str()?);
        matches(&from, &to).then_some((from, to))
    })
}

fn app_matches(w: &Win, wanted: &str) -> bool {
    let want: String = wanted.to_lowercase().trim_end_matches(".exe").chars().filter(|c| c.is_alphanumeric()).collect();
    let stem: String = w.stem().chars().filter(|c| c.is_alphanumeric()).collect();
    !want.is_empty()
        && (stem.len() > 2 && (want.contains(&stem) || stem.contains(&want)) || w.title.to_lowercase().contains(&wanted.to_lowercase()))
}

/// Wait out the asynchronous show/move before reading where windows ended up.
fn settled_windows(e: &CapabilityEngine, before: &[Win]) -> Vec<(Win, Win)> {
    for attempt in 0..6 {
        let now = world::windows(e.ctx.hooks.as_ref(), false).unwrap_or_default();
        let changed: Vec<(Win, Win)> = before
            .iter()
            .filter_map(|b| now.iter().find(|w| w.is(b)).filter(|w| !w.same_place(b)).map(|w| (b.clone(), w.clone())))
            .collect();
        if !changed.is_empty() || attempt == 5 {
            return changed;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Vec::new()
}

fn layout_line(windows: &[(Win, Win)]) -> String {
    match windows {
        [(before, after)] => {
            let verb = match after.state {
                WinState::Minimized => "minimised",
                WinState::Maximized => "maximised",
                WinState::Normal if before.state != WinState::Normal => "restored",
                WinState::Normal => "moved",
            };
            format!("{verb} {}", after.name())
        }
        many => format!("moved {} windows", many.len()),
    }
}

/// Turn what was captured and what happened into journal lines.
pub(crate) fn commit(e: &CapabilityEngine, cap: &str, pre: Pre, args: &Value, out: &CapabilityOutcome) -> Vec<(String, Change)> {
    let a = Args(args);
    let data = &out.data;
    let path_in = |key: &str| data.get(key).and_then(Value::as_str).map(PathBuf::from);
    let one = |what: String, change: Change| vec![(what, change)];
    let kept = |why: &str| one(super::receipts::line(cap, args, &out.summary), Change::Kept { why: why.to_string() });
    match pre {
        Pre::Files => match a.op("list").as_str() {
            "move" | "rename" => match (path_in("from"), path_in("to")) {
                (Some(from), Some(to)) => {
                    let what = format!("moved {} to {}", file_name(&from), to.parent().map(file_name).unwrap_or_default());
                    one(what, Change::Files { moves: vec![moved(from, to)], organize: false })
                }
                _ => Vec::new(),
            },
            "organize" | "organise" | "tidy" => {
                if data.get("dry_run").and_then(Value::as_bool) != Some(false) {
                    return Vec::new();
                }
                let moves: Vec<Moved> = data
                    .get("moves")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|m| Some(moved(PathBuf::from(m.get("from")?.as_str()?), PathBuf::from(m.get("to")?.as_str()?))))
                    .collect();
                if moves.is_empty() {
                    Vec::new()
                } else {
                    one(format!("organised {} files", moves.len()), Change::Files { moves, organize: true })
                }
            }
            "restore" | "untrash" => {
                let Some(name) = data.get("name").and_then(Value::as_str) else { return Vec::new() };
                // by its trash name, or by the name it had
                let named = |p: &Path| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name.to_lowercase());
                match trash_record(e, |from, to| (named(to) || named(from)) && from.exists() && !to.exists()) {
                    Some((original, stored)) => {
                        let what = format!("restored {}", file_name(&original));
                        one(what, Change::Files { moves: vec![moved(stored, original)], organize: false })
                    }
                    None => Vec::new(),
                }
            }
            _ => {
                let Some(path) = path_in("path") else { return Vec::new() };
                match trash_record(e, |from, _| from == path) {
                    Some((original, stored)) => {
                        let what = format!("removed {}", file_name(&original));
                        one(what, Change::Files { moves: vec![moved(original, stored)], organize: false })
                    }
                    None => Vec::new(),
                }
            }
        },
        Pre::Copy { replaced: true } => kept("that copy replaced a file that was already there"),
        Pre::Copy { replaced: false } => match path_in("to") {
            Some(to) => {
                let what = format!("copied {}", file_name(&to));
                let print = print_of(&to);
                one(what, Change::Made { items: vec![Made { path: to, empty_folder: false, print }] })
            }
            None => Vec::new(),
        },
        Pre::Folders(missing) => {
            let what = format!("created the folder {}", missing.first().map(|p| file_name(p)).unwrap_or_default());
            // shallowest first, so the undo (which walks backwards) empties the deepest first
            let items = missing.into_iter().rev().filter(|p| p.is_dir()).map(|path| Made { path, empty_folder: true, print: None });
            one(what, Change::Made { items: items.collect() })
        }
        Pre::Made(path) => match print_of(&path) {
            Some(print) => {
                let what = format!("created {}", file_name(&path));
                one(what, Change::Made { items: vec![Made { path, empty_folder: false, print: Some(print) }] })
            }
            None => Vec::new(),
        },
        Pre::Windows(before) if cap == "open_app" && is_launch(&a) => {
            let wanted = a.any_str(&["app", "name", "target", "path"]).or_else(|| a.query()).unwrap_or_default();
            let fresh: Vec<Win> = world::windows(e.ctx.hooks.as_ref(), false)
                .unwrap_or_default()
                .into_iter()
                .filter(|w| !before.iter().any(|b| b.is(w)) && app_matches(w, &wanted))
                .collect();
            let name = crate::apps::display_name(&wanted);
            if fresh.is_empty() {
                one(format!("opened {name}"), Change::Kept { why: format!("{name} opened no new window I could track") })
            } else {
                // the title is kept (without secrets) to tell whether it was used since
                let windows = fresh
                    .into_iter()
                    .map(|w| Win { title: redact_secrets(&w.title), folder: String::new(), url: String::new(), ..w })
                    .collect();
                one(format!("opened {name}"), Change::Opened { windows })
            }
        }
        Pre::Windows(before) => {
            let windows = settled_windows(e, &before);
            if windows.is_empty() {
                Vec::new()
            } else {
                let line = layout_line(&windows);
                let windows = windows.iter().map(|(a, b)| (a.bare(), b.bare())).collect();
                one(line, Change::Layout { windows })
            }
        }
        Pre::Volume(p, m) => match read_volume(e) {
            Some(after) if after != (p, m) => {
                let what = if after.1 && !m { "muted the sound".to_string() } else { format!("set the volume to {}%", after.0) };
                one(what, Change::Volume { before: (p, m), after })
            }
            _ => Vec::new(),
        },
        Pre::Brightness(before) => match read_brightness(e).or_else(|| percent_of(data)) {
            Some(after) if after != before => one(format!("set the brightness to {after}%"), Change::Brightness { before, after }),
            _ => Vec::new(),
        },
        Pre::Theme => match (data.get("was").and_then(Value::as_str), data.get("mode").and_then(Value::as_str)) {
            (Some(before), Some(after)) if before != after => {
                one(format!("switched to {after} mode"), Change::Theme { before: before.into(), after: after.into() })
            }
            _ => Vec::new(),
        },
        Pre::Radio => {
            let label = if a.op("") == "bluetooth" { "Bluetooth" } else { "Wi-Fi" };
            match (data.get("was").and_then(Value::as_bool), data.get("on").and_then(Value::as_bool)) {
                (Some(before), Some(after)) if before != after => {
                    let what = format!("turned {label} {}", on_off(after));
                    one(what, Change::Radio { radio: a.op(""), before, after })
                }
                _ => Vec::new(),
            }
        }
        Pre::Mic => match (data.get("was").and_then(Value::as_bool), data.get("muted").and_then(Value::as_bool)) {
            (Some(before), Some(after)) if before != after => {
                let what = if after { "muted the microphone" } else { "unmuted the microphone" };
                one(what.into(), Change::Mic { before, after })
            }
            _ => Vec::new(),
        },
        Pre::Dnd(before) => {
            let after = e.proactive.dnd();
            if after == before {
                Vec::new()
            } else {
                one(format!("turned KRATOS alerts {}", on_off(!after)), Change::Dnd { before, after })
            }
        }
        Pre::Clipboard(previous) => match read_clipboard(e) {
            Some(now) if now != previous => {
                e.signature.keep_clipboard(hash(&now), previous);
                one("changed the clipboard".into(), Change::Clipboard { after: hash(&now) })
            }
            _ => Vec::new(),
        },
        Pre::Settings(before) => {
            let now = settings_now(e);
            SETTING_KEYS
                .iter()
                .filter_map(|key| {
                    let (b, n) = (before.get(*key)?, now.get(*key)?);
                    (b != n).then(|| {
                        let what = format!("changed {} to {}", key.replace('_', " "), plain(n));
                        (what, Change::Setting { key: (*key).to_string(), before: b.clone(), after: n.clone() })
                    })
                })
                .collect()
        }
        Pre::Cloak => match data.get("cloaked").and_then(Value::as_bool) {
            Some(true) => one("cloaked the desktop".into(), Change::Cloak),
            _ => Vec::new(),
        },
        Pre::Kept(why) => kept(why),
    }
}

fn is_launch(a: &Args) -> bool {
    matches!(a.op("open").as_str(), "open" | "launch" | "start" | "run")
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::Bool(b) => on_off(*b).to_string(),
        Value::String(s) => s.replace('_', " "),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Undo
// ---------------------------------------------------------------------------

/// What happened to one journal entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undone {
    /// Put back: what a person would see now.
    Done(String),
    /// Left alone because it is no longer the way KRATOS left it.
    Left(String),
    /// Has no inverse.
    Cannot(String),
    /// The attempt failed; the entry stays for another try.
    Failed(String),
}

#[derive(Debug, Default)]
pub struct Report {
    pub results: Vec<Undone>,
}

impl Report {
    pub fn done(&self) -> usize {
        self.results.iter().filter(|r| matches!(r, Undone::Done(_))).count()
    }

    pub fn say(&self) -> String {
        let pick = |want: fn(&Undone) -> Option<&String>| -> Vec<String> { self.results.iter().filter_map(want).cloned().collect() };
        let done = pick(|r| match r {
            Undone::Done(s) => Some(s),
            _ => None,
        });
        let left = pick(|r| match r {
            Undone::Left(s) | Undone::Failed(s) => Some(s),
            _ => None,
        });
        let cannot = pick(|r| match r {
            Undone::Cannot(s) => Some(s),
            _ => None,
        });
        let mut parts = Vec::new();
        match done.len() {
            0 => {}
            1 => parts.push(format!("Undone: {}.", done[0])),
            n => parts.push(format!("Undone {n} changes: {}.", short_list(&done))),
        }
        if !left.is_empty() {
            parts.push(format!("Left alone: {}.", short_list(&left)));
        }
        if !cannot.is_empty() {
            let mut unique = cannot.clone();
            unique.dedup();
            parts.push(format!("Can't undo: {}.", short_list(&unique)));
        }
        if parts.is_empty() {
            "There is nothing to undo.".into()
        } else {
            parts.join(" ")
        }
    }
}

fn short_list(items: &[String]) -> String {
    let shown = items.iter().take(3).cloned().collect::<Vec<_>>().join("; ");
    match items.len().saturating_sub(3) {
        0 => shown,
        more => format!("{shown}; and {more} more"),
    }
}

/// Keep a removed item recoverable: the Recycle Bin, else KRATOS's own trash.
fn discard(e: &CapabilityEngine, path: &Path) -> Result<&'static str, String> {
    if world::recycle(e.ctx.hooks.as_ref(), path).is_ok() {
        return Ok("the Recycle Bin");
    }
    let root = e.data_dir().join("trash");
    std::fs::create_dir_all(&root).map_err(|err| err.to_string())?;
    let dest = root.join(format!("{}-{}", kratos_core::unix_ms(), file_name(path)));
    files::move_path(path, &dest).map_err(|err| err.to_string())?;
    let line = json!({ "from": path, "to": dest, "at": kratos_core::unix_secs() });
    let manifest = std::fs::OpenOptions::new().create(true).append(true).open(root.join("manifest.jsonl"));
    if let Ok(mut f) = manifest {
        use std::io::Write as _;
        let _ = writeln!(f, "{line}");
    }
    Ok("the KRATOS trash")
}

fn undo_files(e: &CapabilityEngine, moves: &[Moved], since: u64) -> Undone {
    let mut back = 0;
    let mut left = Vec::new();
    let mut failed = false;
    for m in moves.iter().rev() {
        if super::stopped(e, since) {
            return Undone::Failed(format!("stopped with {back} of {} moved back", moves.len()));
        }
        let name = file_name(&m.from);
        if !m.to.exists() {
            left.push(format!("{name} is no longer where I put it"));
        } else if m.from.exists() {
            left.push(format!("something else is now called {name}"));
        } else if m.print.is_some() && print_of(&m.to) != m.print {
            left.push(format!("{name} was changed since"));
        } else {
            let parent_ok = m.from.parent().is_none_or(|p| std::fs::create_dir_all(p).is_ok());
            match parent_ok.then(|| files::move_path(&m.to, &m.from)) {
                Some(Ok(())) => back += 1,
                _ => {
                    failed = true;
                    left.push(format!("I couldn't move {name} back"));
                }
            }
        }
    }
    if failed {
        // the entry stays, so the rest can be tried again
        return Undone::Failed(format!("{back} moved back; {}", short_list(&left)));
    }
    match (back, left.len()) {
        (0, _) => Undone::Left(short_list(&left)),
        (1, 0) => Undone::Done(format!("{} is back where it was", file_name(&moves[0].from))),
        (n, 0) => Undone::Done(format!("{n} files are back where they were")),
        (n, k) => Undone::Done(format!("{n} files moved back, {k} left alone ({})", left[0])),
    }
}

fn undo_made(e: &CapabilityEngine, items: &[Made]) -> Undone {
    let mut removed = Vec::new();
    let mut left = Vec::new();
    let mut bin = "the Recycle Bin";
    for item in items.iter().rev() {
        let name = file_name(&item.path);
        if !item.path.exists() {
            continue;
        }
        if item.empty_folder {
            if std::fs::read_dir(&item.path).map(|mut d| d.next().is_some()).unwrap_or(true) {
                left.push(format!("the folder {name} has things in it now"));
                continue;
            }
        } else if item.print.is_none() || print_of(&item.path) != item.print {
            left.push(format!("{name} was changed since"));
            continue;
        }
        match discard(e, &item.path) {
            Ok(where_) => {
                bin = where_;
                removed.push(name);
            }
            Err(err) => left.push(format!("I couldn't remove {name}: {err}")),
        }
    }
    match removed.first() {
        Some(first) if removed.len() == 1 => Undone::Done(format!("{first} is in {bin}")),
        Some(_) => Undone::Done(format!("{} new items are in {bin}", removed.len())),
        None if left.is_empty() => Undone::Left("what I created is already gone".into()),
        None => Undone::Left(short_list(&left)),
    }
}

fn undo_layout(e: &CapabilityEngine, windows: &[(Win, Win)]) -> Undone {
    let hooks = e.ctx.hooks.as_ref();
    let now = match world::windows(hooks, false) {
        Ok(now) => now,
        Err(err) => return Undone::Failed(err.to_string()),
    };
    let mut back = Vec::new();
    let mut left = Vec::new();
    for (before, after) in windows.iter().rev() {
        match now.iter().find(|w| w.is(after)) {
            None => left.push(format!("{} was closed since", after.name())),
            Some(current) if !current.same_place(after) => left.push(format!("you moved {} since", after.name())),
            Some(current) => {
                let rect = (before.state == WinState::Normal).then_some(before.rect);
                match world::place(hooks, current.id, rect, Some(before.state)) {
                    Ok(()) => back.push(after.name()),
                    Err(err) => left.push(format!("Windows wouldn't move {}: {err}", after.name())),
                }
            }
        }
    }
    match back.len() {
        0 => Undone::Left(short_list(&left)),
        1 if left.is_empty() => Undone::Done(format!("{} is back where it was", back[0])),
        n if left.is_empty() => Undone::Done(format!("{n} windows are back where they were")),
        n => Undone::Done(format!("{n} windows moved back, {} left alone ({})", left.len(), left[0])),
    }
}

fn undo_opened(e: &CapabilityEngine, windows: &[Win]) -> Undone {
    let hooks = e.ctx.hooks.as_ref();
    let now = match world::windows(hooks, false) {
        Ok(now) => now,
        Err(err) => return Undone::Failed(err.to_string()),
    };
    let mut closed = Vec::new();
    let mut left = Vec::new();
    for w in windows {
        let Some(current) = now.iter().find(|c| c.is(w)) else { continue };
        if current.unsaved() {
            left.push(format!("{} has unsaved work", w.name()));
        } else if redact_secrets(&current.title) != w.title {
            left.push(format!("you've used {} since it opened", w.name()));
        } else if world::close(hooks, current.id).is_ok() {
            closed.push(w.name());
        } else {
            left.push(format!("{} refused to close", w.name()));
        }
    }
    match closed.first() {
        Some(first) => Undone::Done(format!("closed {first}")),
        None if left.is_empty() => Undone::Left("it is already closed".into()),
        None => Undone::Left(short_list(&left)),
    }
}

fn result_of<T, E: std::fmt::Display>(r: std::result::Result<T, E>, done: String) -> Undone {
    match r {
        Ok(_) => Undone::Done(done),
        Err(err) => Undone::Failed(err.to_string()),
    }
}

fn undo_one(e: &CapabilityEngine, entry: &Entry, stop_gen: u64) -> Undone {
    let hooks = e.ctx.hooks.as_ref();
    let since = |what: &str| Undone::Left(format!("you changed {what} since"));
    match &entry.change {
        Change::Files { moves, .. } => undo_files(e, moves, stop_gen),
        Change::Made { items } => undo_made(e, items),
        Change::Layout { windows } => undo_layout(e, windows),
        Change::Opened { windows } => undo_opened(e, windows),
        Change::Volume { before, after } => {
            if read_volume(e) != Some(*after) {
                return since("the volume");
            }
            let set = hooks.set_volume(before.0 as u8).and_then(|_| hooks.set_mute(Some(before.1)));
            let done = if before.1 { "sound muted again".to_string() } else { format!("volume back to {}%", before.0) };
            result_of(set, done)
        }
        Change::Brightness { before, after } => {
            if read_brightness(e).is_none_or(|now| now.abs_diff(*after) > 2) {
                return since("the brightness");
            }
            result_of(hooks.system_control("brightness", &json!({ "set": before })), format!("brightness back to {before}%"))
        }
        Change::Theme { before, after } => {
            let now = hooks.system_control("theme", &json!({ "mode": "read" }));
            if now.ok().and_then(|v| v.get("mode").and_then(Value::as_str).map(str::to_string)).as_deref() != Some(after) {
                return since("the theme");
            }
            result_of(hooks.system_control("theme", &json!({ "mode": before })), format!("{before} mode is back"))
        }
        Change::Radio { radio, before, after } => {
            let label = if radio == "bluetooth" { "Bluetooth" } else { "Wi-Fi" };
            let now = hooks.system_control("radio", &json!({ "kind": radio }));
            if now.ok().and_then(|v| v.get("on").and_then(Value::as_bool)) != Some(*after) {
                return since(label);
            }
            let set = hooks.system_control("radio", &json!({ "kind": radio, "on": before }));
            result_of(set, format!("{label} {} again", on_off(*before)))
        }
        Change::Mic { before, after } => {
            let now = hooks.system_control("mic_mute", &json!({ "read": true }));
            if now.ok().and_then(|v| v.get("muted").and_then(Value::as_bool)) != Some(*after) {
                return since("the microphone");
            }
            let set = hooks.system_control("mic_mute", &json!({ "mute": before }));
            result_of(set, if *before { "microphone muted again".into() } else { "microphone live again".into() })
        }
        Change::Dnd { before, after } => {
            if e.proactive.dnd() != *after {
                return since("alerts");
            }
            e.proactive.set_dnd(*before);
            let _ = e.ctx.memory.kv_set("proactive:dnd", &json!(before));
            Undone::Done(format!("KRATOS alerts {} again", on_off(!*before)))
        }
        Change::Clipboard { after } => {
            if read_clipboard(e).map(|t| hash(&t)) != Some(*after) {
                return since("the clipboard");
            }
            match e.signature.take_clipboard(*after) {
                Some(previous) => result_of(
                    hooks.system_control("clipboard", &json!({ "op": "set", "text": previous })),
                    "the clipboard has your earlier text".into(),
                ),
                None => Undone::Cannot("the earlier clipboard text was only held until KRATOS closed".into()),
            }
        }
        Change::Setting { key, before, after } => {
            let what = key.replace('_', " ");
            // only a direct request may lower those, never a step of an undo
            if (key == "autopilot" && before.as_bool() == Some(true)) || (key == "confirm_destructive" && before.as_bool() == Some(false)) {
                return Undone::Cannot(format!("ask me directly to change {what} back"));
            }
            if settings_now(e).get(key) != Some(after) {
                return since(&what);
            }
            let out = e.kratos_settings(&json!({ "op": "set", "key": key, "value": before }), false);
            if out.ok {
                Undone::Done(format!("{what} back to {}", plain(before)))
            } else if out.needs_confirmation {
                Undone::Failed(format!("{what} waits for your hold on screen"))
            } else {
                Undone::Failed(out.summary)
            }
        }
        Change::Cloak => {
            if !super::cloak::is_cloaked(e) {
                return Undone::Left("it was already uncloaked".into());
            }
            match super::cloak::uncloak(e) {
                Ok(out) => {
                    let back = out.data.get("restored").and_then(Value::as_u64).unwrap_or(0);
                    Undone::Done(format!("uncloaked, {back} windows back"))
                }
                Err(err) => Undone::Failed(err.to_string()),
            }
        }
        Change::Kept { why } => Undone::Cannot(why.clone()),
    }
}

/// Undo the entries in `scope`, newest first. Each is marked settled unless
/// the attempt failed outright.
pub(crate) fn undo(e: &CapabilityEngine, journal: &mut Journal, scope: Scope, now_ms: u64) -> Report {
    let mut report = Report::default();
    let since = e.guard.stop_generation();
    for id in journal.select(scope, now_ms) {
        if super::stopped(e, since) {
            report.results.push(Undone::Failed("stopped before the rest".into()));
            break;
        }
        let Some(at) = journal.entries.iter().position(|x| x.id == id) else { continue };
        let result = undo_one(e, &journal.entries[at], since);
        if let (Undone::Failed(_), Change::Files { moves, .. }) = (&result, &mut journal.entries[at].change) {
            moves.retain(|m| m.to.exists() && !m.from.exists());
        }
        journal.entries[at].settled = !matches!(result, Undone::Failed(_));
        report.results.push(result);
    }
    report
}

/// The latest changes, newest first, for "what did you change".
pub(crate) fn changes(journal: &Journal, limit: usize) -> Vec<Value> {
    journal
        .entries
        .iter()
        .rev()
        .take(limit)
        .map(|x| {
            json!({ "what": x.what, "at_unix_ms": x.at_ms, "undone": x.settled,
                    "undoable": !x.settled && !matches!(x.change, Change::Kept { .. }) })
        })
        .collect()
}

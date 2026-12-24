//! Desks: a named arrangement of apps, folders and pages that can be rebuilt on
//! whatever screens are connected now.
//!
//! Opening reuses windows that are already running and launches the missing
//! ones. It never closes anything; other windows are minimised only when
//! asked, and never one with unsaved work.

use super::world::{self, Win, WinState};
use crate::engine::{outcome, Args, CapabilityEngine};
use crate::host::{launch_risk, validate_url};
use kratos_connectors::apiconn::redact::{redact_url, MASK};
use kratos_core::{CapabilityOutcome, KratosError, MonitorInfo, Rect, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

const FILE: &str = "desks.json";
const MAX_DESKS: usize = 40;
const MAX_ITEMS: usize = 40;
/// How long a launched app gets to show its window.
const APPEAR: Duration = Duration::from_secs(12);
const BROWSERS: &[&str] = &["chrome", "msedge", "brave", "vivaldi", "opera", "firefox", "chromium"];

/// Sites whose addresses carry a document's id, which redaction takes for a
/// token. The id opens nothing the owner's own sign-in does not.
const DOCUMENT_SITES: &[&str] = &["docs.google.com", "drive.google.com", "www.notion.so", "www.figma.com"];

/// The screen an item was on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Screen {
    pub index: usize,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
}

/// One window of a desk. Its place is a fraction of the screen's work area, so
/// it survives a different resolution or scaling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Item {
    pub app: String,
    pub exe: String,
    pub title: String,
    pub folder: String,
    pub url: String,
    pub screen: Screen,
    pub at: [f32; 4],
    pub state: WinState,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Desk {
    pub name: String,
    pub saved_at: i64,
    pub items: Vec<Item>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub desks: BTreeMap<String, Desk>,
    /// The arrangement before the last switch ("take me back").
    pub before: Vec<Win>,
    /// Windows the last switch launched.
    pub launched: Vec<Win>,
}

pub(crate) fn load(e: &CapabilityEngine) -> Store {
    let mut store: Store = std::fs::read(e.data_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    // older desks kept addresses with a part masked out: those open nothing
    for item in store.desks.values_mut().flat_map(|d| &mut d.items).filter(|i| is_masked(&i.url)) {
        item.url.clear();
    }
    store
}

fn is_masked(url: &str) -> bool {
    url.contains(MASK) || url.to_ascii_lowercase().contains("%5bredacted%5d")
}

/// The address a desk keeps for a page: without secrets, and only when it
/// still opens that page. Empty: the item reopens as an app.
fn page_of(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let clean = redact_url(raw);
    if !is_masked(&clean) {
        return clean;
    }
    let document = url::Url::parse(raw).ok().filter(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| DOCUMENT_SITES.contains(&h)));
    let Some(mut page) = document else { return String::new() };
    let _ = page.set_username("");
    let _ = page.set_password(None);
    page.set_query(None);
    page.set_fragment(None);
    page.to_string()
}

pub(crate) fn save_store(e: &CapabilityEngine, store: &Store) -> Result<()> {
    super::write_json(&e.data_dir().join(FILE), store).map_err(KratosError::Io)
}

/// "the Physics desk" → `physics`.
pub fn key(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().filter(|w| !matches!(*w, "the" | "my" | "desk" | "a")).collect();
    crate::truncate(&words.join(" "), 40)
}

fn item_of(w: &Win, monitors: &[MonitorInfo]) -> Item {
    let (cx, cy) = world::centre(w.rect);
    let monitor = world::monitor_of(monitors, cx, cy).copied().unwrap_or_default();
    let work = monitor.work;
    let (width, height) = (work.width.max(1) as f32, work.height.max(1) as f32);
    Item {
        app: w.app.clone(),
        exe: w.exe.clone(),
        title: kratos_core::safety::redact_secrets(&w.title),
        folder: w.folder.clone(),
        url: page_of(&w.url),
        screen: Screen { index: monitor.index, primary: monitor.primary, width: monitor.bounds.width, height: monitor.bounds.height },
        at: [
            (w.rect.x - work.x) as f32 / width,
            (w.rect.y - work.y) as f32 / height,
            w.rect.width as f32 / width,
            w.rect.height as f32 / height,
        ],
        state: w.state,
    }
}

/// The connected screen that stands in for `saved`; `true` when it is not the
/// same one.
pub fn screen_for(saved: Screen, monitors: &[MonitorInfo]) -> Option<(&MonitorInfo, bool)> {
    let same_size = |m: &&MonitorInfo| m.bounds.width == saved.width && m.bounds.height == saved.height;
    if let Some(m) = monitors.iter().find(|m| m.index == saved.index && m.primary == saved.primary) {
        return Some((m, false));
    }
    if let Some(m) = monitors.iter().filter(same_size).find(|m| m.primary == saved.primary) {
        return Some((m, false));
    }
    monitors.iter().find(|m| m.primary).or_else(|| monitors.first()).map(|m| (m, true))
}

/// Each saved screen of a desk with the connected one that stands in for it;
/// `true` when the saved one is gone. No connected screen stands in for two.
fn screens_of(items: &[Item], monitors: &[MonitorInfo]) -> Vec<(Screen, MonitorInfo, bool)> {
    let mut saved: Vec<Screen> = Vec::new();
    for item in items {
        if !saved.contains(&item.screen) {
            saved.push(item.screen);
        }
    }
    // the very same screens first, so a look-alike never takes their place
    saved.sort_by_key(|s| !monitors.iter().any(|m| m.index == s.index && m.primary == s.primary));
    let mut out: Vec<(Screen, MonitorInfo, bool)> = Vec::new();
    for screen in saved {
        let free: Vec<MonitorInfo> = monitors.iter().filter(|m| !out.iter().any(|(_, used, _)| used.index == m.index)).copied().collect();
        let stand_in = match screen_for(screen, &free) {
            Some((m, false)) => Some((*m, false)),
            _ => monitors.iter().find(|m| m.primary).or_else(|| monitors.first()).map(|m| (*m, true)),
        };
        if let Some((monitor, elsewhere)) = stand_in {
            out.push((screen, monitor, elsewhere));
        }
    }
    out
}

/// Where the item goes on `monitor`.
pub fn rect_on(item: &Item, monitor: &MonitorInfo) -> Rect {
    let w = monitor.work;
    let [x, y, width, height] = item.at.map(|v| if v.is_finite() { v.clamp(-1.0, 2.0) } else { 0.0 });
    let rect = Rect {
        x: w.x + (x * w.width as f32).round() as i32,
        y: w.y + (y * w.height as f32).round() as i32,
        width: (width * w.width as f32).round().max(160.0) as u32,
        height: (height * w.height as f32).round().max(120.0) as u32,
    };
    world::clamp_into(rect, w)
}

/// How well a running window fits an item; `None` when it is not that thing.
fn fit(item: &Item, w: &Win) -> Option<u32> {
    if !w.app.eq_ignore_ascii_case(&item.app) {
        return None;
    }
    let same_title = w.title == item.title;
    if !item.folder.is_empty() {
        return w.folder.eq_ignore_ascii_case(&item.folder).then_some(8);
    }
    if !item.url.is_empty() {
        let same_page = !w.url.is_empty() && page_of(&w.url) == item.url;
        return (same_page || same_title).then_some(if same_page { 8 } else { 6 });
    }
    let words = |t: &str| -> Vec<String> {
        t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_string).collect()
    };
    let theirs = words(&w.title);
    let shared = words(&item.title).iter().filter(|word| theirs.contains(word)).count() as u32;
    Some(if same_title { 20 } else { 1 + shared.min(10) })
}

/// Pair items with running windows, best fits first.
fn pair(items: &[Item], windows: &[Win], found: &mut [Option<Win>]) {
    let mut options: Vec<(u32, usize, usize)> = Vec::new();
    for (i, item) in items.iter().enumerate().filter(|(i, _)| found[*i].is_none()) {
        for (j, w) in windows.iter().enumerate() {
            if let Some(score) = fit(item, w) {
                options.push((score, i, j));
            }
        }
    }
    options.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    for (_, i, j) in options {
        let w = &windows[j];
        if found[i].is_none() && !found.iter().flatten().any(|used| used.id == w.id) {
            found[i] = Some(w.clone());
        }
    }
}

/// Start what an item needs. `Err` says why it cannot be done.
fn launch(e: &CapabilityEngine, item: &Item) -> std::result::Result<(), String> {
    let hooks = e.ctx.hooks.as_ref();
    let name = world::app_name(&item.app, &item.title);
    let failed = |_| format!("{name} (it would not start)");
    if !item.folder.is_empty() {
        if !Path::new(&item.folder).is_dir() {
            return Err(format!("the folder {} (it is gone)", item.folder));
        }
        return hooks.open_target(&item.folder, &[]).map(|_| ()).map_err(failed);
    }
    let stem = item.app.to_ascii_lowercase().trim_end_matches(".exe").to_string();
    let runnable = !item.exe.is_empty() && stem != "applicationframehost" && launch_risk(&item.exe).is_none();
    if runnable && !item.url.is_empty() && BROWSERS.contains(&stem.as_str()) && validate_url(&item.url).is_ok() {
        let flag = if stem == "firefox" { "-new-window" } else { "--new-window" };
        return hooks.open_target(&item.exe, &[flag.to_string(), item.url.clone()]).map(|_| ()).map_err(failed);
    }
    if runnable && hooks.open_target(&item.exe, &[]).is_ok() {
        return Ok(());
    }
    // packaged apps and per-user installs: the Start menu entry
    match e.resolve_app_target(&name) {
        Some(target) if launch_risk(&target).is_none() => hooks.open_target(&target, &[]).map(|_| ()).map_err(failed),
        _ => Err(format!("{name} (open it yourself and I'll place it)")),
    }
}

fn listing(store: &Store) -> Vec<String> {
    store.desks.values().map(|d| d.name.clone()).collect()
}

fn save(e: &CapabilityEngine, name: &str) -> Result<CapabilityOutcome> {
    let name = key(name);
    if name.is_empty() {
        return Err(KratosError::Denied("say what to call it, for example \"save this desk as physics\"".into()));
    }
    let hooks = e.ctx.hooks.as_ref();
    let windows = world::windows(hooks, true)?;
    let monitors = hooks.monitors()?;
    let items: Vec<Item> = windows.iter().take(MAX_ITEMS).map(|w| item_of(w, &monitors)).collect();
    if items.is_empty() {
        return Err(KratosError::Denied("there are no windows to save".into()));
    }
    let mut store = load(e);
    let replaced = store.desks.contains_key(&name);
    if !replaced && store.desks.len() >= MAX_DESKS {
        return Err(KratosError::Denied(format!("you have {MAX_DESKS} desks already; delete one first")));
    }
    let count = items.len();
    let vague = items.iter().filter(|i| i.folder.is_empty() && i.url.is_empty()).count();
    store.desks.insert(name.clone(), Desk { name: name.clone(), saved_at: kratos_core::unix_secs(), items });
    save_store(e, &store)?;
    let verb = if replaced { "Updated" } else { "Saved" };
    let mut said = format!("{verb} the {name} desk: {}.", super::plural(count, "window"));
    if vague > 0 {
        said.push_str(" Apps reopen as apps; only folders and readable web pages reopen exactly.");
    }
    outcome(said, json!({ "desk": name, "windows": count }))
}

fn open(e: &CapabilityEngine, name: &str, tidy: bool, wait: Duration) -> Result<CapabilityOutcome> {
    let name = key(name);
    let mut store = load(e);
    let Some(desk) = store.desks.get(&name).cloned() else {
        let have = listing(&store);
        let have = if have.is_empty() { "You have no desks yet.".to_string() } else { format!("Saved desks: {}.", have.join(", ")) };
        return Err(KratosError::Denied(format!("there is no desk called {name}. {have}")));
    };
    let hooks = e.ctx.hooks.as_ref();
    let monitors = hooks.monitors()?;
    let before = world::windows(hooks, true)?;

    let mut found: Vec<Option<Win>> = vec![None; desk.items.len()];
    pair(&desk.items, &before, &mut found);
    let mut missing = Vec::new();
    let mut waiting = Vec::new();
    let since = e.guard.stop_generation();
    for (i, item) in desk.items.iter().enumerate().filter(|(i, _)| found[*i].is_none()) {
        if super::stopped(e, since) {
            break;
        }
        match launch(e, item) {
            Ok(()) => waiting.push(i),
            Err(why) => missing.push(why),
        }
    }
    let deadline = Instant::now() + wait;
    while waiting.iter().any(|&i| found[i].is_none()) && !super::stopped(e, since) {
        // only brand-new windows can answer a launch
        let fresh: Vec<Win> = world::windows(hooks, true)?.into_iter().filter(|w| !before.iter().any(|b| b.is(w))).collect();
        pair(&desk.items, &fresh, &mut found);
        // a new window of the right app is good enough, whatever it shows yet
        for &i in &waiting {
            if found[i].is_none() {
                let taken: Vec<u64> = found.iter().flatten().map(|w| w.id).collect();
                found[i] = fresh.iter().find(|w| w.app.eq_ignore_ascii_case(&desk.items[i].app) && !taken.contains(&w.id)).cloned();
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        if waiting.iter().any(|&i| found[i].is_none()) {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    for &i in waiting.iter().filter(|&&i| found[i].is_none()) {
        missing.push(format!("{} (no window appeared)", world::app_name(&desk.items[i].app, &desk.items[i].title)));
    }

    let mut placed = 0;
    let mut moved_screens = false;
    let screens = screens_of(&desk.items, &monitors);
    // back to front, so the stacking order comes out as saved
    for (item, window) in desk.items.iter().zip(&found).rev() {
        if super::stopped(e, since) {
            break;
        }
        let Some(window) = window else { continue };
        let Some((_, monitor, elsewhere)) = screens.iter().find(|(saved, _, _)| *saved == item.screen) else { continue };
        moved_screens |= *elsewhere;
        let done = if item.state == WinState::Minimized {
            world::place(hooks, window.id, None, Some(WinState::Minimized))
        } else {
            world::place(hooks, window.id, Some(rect_on(item, monitor)), Some(item.state)).map(|()| {
                // placed all the same when Windows keeps another one in front
                let _ = world::focus(hooks, window.id);
            })
        };
        match done {
            Ok(()) => placed += 1,
            Err(_) => missing.push(format!("{} (Windows would not move it)", window.name())),
        }
    }
    let mut unsaved = 0;
    if tidy {
        let keep: Vec<u64> = found.iter().flatten().map(|w| w.id).collect();
        for w in before.iter().filter(|w| !keep.contains(&w.id) && w.state != WinState::Minimized) {
            if super::stopped(e, since) {
                break;
            }
            if w.unsaved() {
                unsaved += 1;
            } else {
                let _ = world::place(hooks, w.id, None, Some(WinState::Minimized));
            }
        }
    }

    store.launched = found.iter().flatten().filter(|w| !before.iter().any(|b| b.is(w))).map(Win::bare).collect();
    store.before = before.iter().map(Win::bare).collect();
    save_store(e, &store)?;
    if super::stopped(e, since) {
        return Err(KratosError::Denied(format!("stopped with the {name} desk partly up; \"take me back\" undoes it")));
    }

    let mut said = format!("The {name} desk is up: {} placed.", super::plural(placed, "window"));
    if !missing.is_empty() {
        said.push_str(&format!(" Couldn't restore: {}.", missing.join(", ")));
    }
    if moved_screens {
        said.push_str(" A screen it used isn't connected, so those windows are on the main one.");
    }
    if unsaved > 0 {
        said.push_str(&format!(" I left {unsaved} with unsaved work where they were."));
    }
    outcome(said, json!({ "desk": name, "placed": placed, "missing": missing }))
}

fn back(e: &CapabilityEngine) -> Result<CapabilityOutcome> {
    let mut store = load(e);
    if store.before.is_empty() {
        return Err(KratosError::Denied("there is no earlier arrangement to go back to".into()));
    }
    let hooks = e.ctx.hooks.as_ref();
    let now = world::windows(hooks, false)?;
    let since = e.guard.stop_generation();
    for w in store.launched.iter().filter_map(|l| now.iter().find(|w| w.is(l))).filter(|w| !w.unsaved()) {
        if super::stopped(e, since) {
            return Err(KratosError::Denied("stopped; say \"take me back\" again to finish".into()));
        }
        let _ = world::place(hooks, w.id, None, Some(WinState::Minimized));
    }
    let mut restored = 0;
    let mut gone = 0;
    for old in store.before.iter().rev() {
        if super::stopped(e, since) {
            return Err(KratosError::Denied("stopped; say \"take me back\" again to finish".into()));
        }
        let Some(w) = now.iter().find(|w| w.is(old)) else {
            gone += 1;
            continue;
        };
        let rect = (old.state != WinState::Minimized).then_some(old.rect);
        if world::place(hooks, w.id, rect, Some(old.state)).is_ok() {
            restored += 1;
        }
    }
    if let Some(front) = store.before.iter().find(|w| w.focused) {
        let _ = world::focus(hooks, front.id);
    }
    // going back twice returns to the desk
    store.before = now.iter().map(Win::bare).collect();
    store.launched.clear();
    save_store(e, &store)?;
    let mut said = format!("Back to how it was: {}.", super::plural(restored, "window"));
    if gone > 0 {
        said.push_str(&format!(" {gone} had been closed since."));
    }
    outcome(said, json!({ "restored": restored, "gone": gone }))
}

/// `workspace_matrix {op: "desk_save" | "desk_open" | "desks" | "desk_delete" | "desk_back"}`.
pub(crate) fn run(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let name = a.any_str(&["name", "desk"]).unwrap_or_default();
    match a.op("").as_str() {
        "desk_save" => save(e, &name),
        "desk_open" => open(e, &name, a.bool("minimize_others").unwrap_or(false), APPEAR),
        "desk_back" => back(e),
        "desk_delete" => {
            let name = key(&name);
            let mut store = load(e);
            if store.desks.remove(&name).is_none() {
                return Err(KratosError::Denied(format!("there is no desk called {name}")));
            }
            save_store(e, &store)?;
            outcome(format!("Deleted the {name} desk. No windows were touched."), json!({ "deleted": name }))
        }
        _ => {
            let names = listing(&load(e));
            let said = if names.is_empty() {
                "You have no desks yet. Say \"save this desk as\" and a name.".to_string()
            } else {
                format!("Your desks: {}.", names.join(", "))
            };
            outcome(said, json!({ "desks": Value::from(names) }))
        }
    }
}

#[cfg(test)]
mod tests;

//! A scripted desktop for the signature tests: windows, monitors, pointer,
//! sound, clipboard and media, all in memory. Nothing real is touched.

use super::world::{Spot, Win, WinState};
use crate::engine::test_support::engine_with;
use crate::engine::CapabilityEngine;
use crate::host::PlatformHooks;
use kratos_core::{KratosError, MonitorInfo, Rect, Result};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug)]
pub struct State {
    pub windows: Vec<Win>,
    pub monitors: Vec<MonitorInfo>,
    pub cursor: (i32, i32),
    /// Elements the pointer can be over: the topmost (first) hit wins.
    pub spots: Vec<(Rect, Spot)>,
    pub volume: (u64, bool),
    pub brightness: u64,
    pub light: bool,
    pub radios: (bool, bool),
    pub mic_muted: bool,
    pub clipboard: String,
    pub playing: bool,
    /// Launch target substring → the window that appears.
    pub launches: Vec<(String, Win)>,
    pub opened: Vec<(String, Vec<String>)>,
    pub recycled: Vec<String>,
    pub no_recycle_bin: bool,
    pub closed: Vec<u64>,
    pub focused: Vec<u64>,
    pub next_id: u64,
    pub plan: String,
    /// Windows keeps another window in front.
    pub refuse_focus: bool,
    /// Asked to close, a window stays (it asks to save first).
    pub refuse_close: bool,
    /// The radios stay as they are, whatever is asked.
    pub stuck_radios: bool,
    /// Moves still on their way: one lands before each look at the windows.
    pub arriving: VecDeque<(u64, Rect)>,
}

pub struct World(pub Mutex<State>);

pub fn monitor(index: usize, x: i32, width: u32, height: u32) -> MonitorInfo {
    MonitorInfo {
        index,
        bounds: Rect { x, y: 0, width, height },
        work: Rect { x, y: 0, width, height: height - 40 },
        primary: index == 0,
        scale: 1.0,
    }
}

pub fn window(id: u64, app: &str, title: &str, x: i32, y: i32, width: u32, height: u32) -> Win {
    Win {
        id,
        pid: id as u32 + 100,
        app: app.into(),
        exe: format!("C:\\Program Files\\{app}"),
        title: title.into(),
        rect: Rect { x, y, width, height },
        ..Win::default()
    }
}

impl World {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(State {
            windows: Vec::new(),
            monitors: vec![monitor(0, 0, 1920, 1080)],
            cursor: (0, 0),
            spots: Vec::new(),
            volume: (40, false),
            brightness: 60,
            light: false,
            radios: (true, true),
            mic_muted: false,
            clipboard: String::new(),
            playing: false,
            launches: Vec::new(),
            opened: Vec::new(),
            recycled: Vec::new(),
            no_recycle_bin: false,
            closed: Vec::new(),
            focused: Vec::new(),
            next_id: 1000,
            plan: "balanced".into(),
            refuse_focus: false,
            refuse_close: false,
            stuck_radios: false,
            arriving: VecDeque::new(),
        })))
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn add(&self, w: Win) {
        self.state().windows.push(w);
    }

    pub fn win(&self, id: u64) -> Win {
        self.state().windows.iter().find(|w| w.id == id).cloned().expect("window")
    }
}

/// An engine on a fresh scripted desktop.
pub fn rig() -> (tempfile::TempDir, Arc<CapabilityEngine>, Arc<World>) {
    // the tests speak as the owner at this PC; a test of others enters its own origin
    std::mem::forget(kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Voice));
    let world = World::new();
    let (dir, engine) = engine_with(world.clone());
    (dir, Arc::new(engine), world)
}

fn id_of(arg: &Value) -> u64 {
    arg["id"].as_u64().unwrap_or(0)
}

fn gone() -> KratosError {
    KratosError::Denied("that window is gone".into())
}

impl PlatformHooks for World {
    fn open_target(&self, target: &str, args: &[String]) -> Result<String> {
        let mut s = self.state();
        s.opened.push((target.to_string(), args.to_vec()));
        let line = format!("{target} {}", args.join(" ")).to_lowercase();
        if let Some(i) = s.launches.iter().position(|(key, _)| line.contains(&key.to_lowercase())) {
            let (_, mut w) = s.launches.remove(i);
            s.next_id += 1;
            w.id = s.next_id;
            w.pid = s.next_id as u32;
            s.windows.insert(0, w);
        }
        Ok(format!("Launched {target}"))
    }

    fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
        let mut s = self.state();
        Ok(match op {
            "desk_windows" => {
                if let Some((id, rect)) = s.arriving.pop_front() {
                    if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                        w.rect = rect;
                    }
                }
                serde_json::to_value(&s.windows)?
            }
            "tile_all" => {
                let ids: Vec<u64> = s.windows.iter().map(|w| w.id).collect();
                s.arriving = ids.iter().zip(0..).map(|(id, n)| (*id, Rect { x: 300 * n, y: 500, width: 300, height: 300 })).collect();
                json!({ "tiled": ids.len(), "monitors": 1 })
            }
            "power_plan" => {
                s.plan = if arg["performance"] == true { "high" } else { "balanced" }.into();
                json!({ "summary": "power plan set" })
            }
            "power_plan_state" => json!({ "scheme": s.plan }),
            "power_plan_restore" => {
                s.plan = arg["scheme"].as_str().unwrap_or("").to_string();
                json!({ "summary": "power plan restored" })
            }
            "desk_place" => {
                let id = id_of(arg);
                let w = s.windows.iter_mut().find(|w| w.id == id).ok_or_else(gone)?;
                if let Some(rect) = arg.get("rect").filter(|v| !v.is_null()) {
                    w.rect = serde_json::from_value(rect.clone())?;
                }
                if let Some(state) = arg.get("state").filter(|v| !v.is_null()) {
                    w.state = serde_json::from_value(state.clone())?;
                }
                json!({})
            }
            "desk_focus" => {
                let id = id_of(arg);
                s.windows.iter().find(|w| w.id == id).ok_or_else(gone)?;
                if s.refuse_focus {
                    return Ok(json!({ "ok": false }));
                }
                for w in &mut s.windows {
                    w.focused = w.id == id;
                }
                s.focused.push(id);
                json!({})
            }
            "desk_close" => {
                let id = id_of(arg);
                if s.refuse_close {
                    return Ok(json!({ "ok": true }));
                }
                s.windows.iter().position(|w| w.id == id).map(|i| s.windows.remove(i)).ok_or_else(gone)?;
                s.closed.push(id);
                json!({})
            }
            "window_control" => {
                let title = arg["title"].as_str().unwrap_or("").to_lowercase();
                let operation = arg["operation"].as_str().unwrap_or("").to_string();
                let w = s.windows.iter_mut().find(|w| w.title.to_lowercase().contains(&title) || w.stem() == title).ok_or_else(gone)?;
                match operation.as_str() {
                    "minimize" => w.state = WinState::Minimized,
                    "maximize" => w.state = WinState::Maximized,
                    "restore" => w.state = WinState::Normal,
                    "tile" => w.rect = Rect { x: 0, y: 0, width: 960, height: 1040 },
                    _ => {}
                }
                json!({ "summary": format!("{operation} {}", w.title) })
            }
            "list_windows" => json!(s
                .windows
                .iter()
                .map(|w| json!({ "title": w.title, "app": w.app, "rect": w.rect, "focused": w.focused }))
                .collect::<Vec<_>>()),
            "monitors" => serde_json::to_value(&s.monitors)?,
            "cursor" => json!({ "x": s.cursor.0, "y": s.cursor.1 }),
            "element_at" => {
                let (x, y) = (arg["x"].as_i64().unwrap_or(0) as i32, arg["y"].as_i64().unwrap_or(0) as i32);
                let inside = |r: &Rect| x >= r.x && y >= r.y && x < r.x + r.width as i32 && y < r.y + r.height as i32;
                let mut spot = s.spots.iter().find(|(r, _)| inside(r)).map(|(_, spot)| spot.clone()).unwrap_or_default();
                if spot.window.is_none() && !spot.own {
                    spot.window = s.windows.iter().find(|w| w.state != WinState::Minimized && inside(&w.rect)).cloned();
                }
                spot.x = x;
                spot.y = y;
                serde_json::to_value(spot)?
            }
            "volume" => {
                if let Some(p) = arg.get("set").and_then(Value::as_u64) {
                    s.volume.0 = p;
                }
                if let Some(m) = arg.get("mute") {
                    s.volume.1 = m.as_bool().unwrap_or(!s.volume.1);
                }
                json!({ "percent": s.volume.0, "muted": s.volume.1 })
            }
            "brightness" => {
                if let Some(p) = arg.get("set").and_then(Value::as_u64) {
                    s.brightness = p;
                }
                json!({ "percent": s.brightness })
            }
            "theme" => {
                let was = if s.light { "light" } else { "dark" };
                match arg["mode"].as_str() {
                    Some("light") => s.light = true,
                    Some("dark") => s.light = false,
                    Some("toggle") => s.light = !s.light,
                    _ => {}
                }
                json!({ "mode": if s.light { "light" } else { "dark" }, "was": was })
            }
            "radio" => {
                let wifi = arg["kind"] == "wifi";
                let was = if wifi { s.radios.0 } else { s.radios.1 };
                if let Some(on) = arg.get("on").and_then(Value::as_bool).filter(|_| !s.stuck_radios) {
                    if wifi {
                        s.radios.0 = on;
                    } else {
                        s.radios.1 = on;
                    }
                }
                json!({ "on": if wifi { s.radios.0 } else { s.radios.1 }, "was": was })
            }
            "mic_mute" => {
                let was = s.mic_muted;
                if arg.get("read").is_none() {
                    s.mic_muted = arg.get("mute").and_then(Value::as_bool).unwrap_or(!was);
                }
                json!({ "muted": s.mic_muted, "was": was })
            }
            "clipboard" => {
                if arg["op"] == "set" {
                    s.clipboard = arg["text"].as_str().unwrap_or("").to_string();
                }
                json!({ "text": s.clipboard })
            }
            "now_playing" => json!({ "playing": s.playing, "status": if s.playing { "playing" } else { "paused" } }),
            "media" => {
                s.playing = !s.playing;
                json!({ "summary": "media key" })
            }
            "recycle" => {
                if s.no_recycle_bin {
                    return Err(KratosError::NotConfigured("no Recycle Bin".into()));
                }
                let path = arg["path"].as_str().unwrap_or("").to_string();
                let p = std::path::Path::new(&path);
                if p.is_dir() {
                    std::fs::remove_dir_all(p)?;
                } else {
                    std::fs::remove_file(p)?;
                }
                s.recycled.push(path);
                json!({})
            }
            other => return Err(KratosError::NotConfigured(format!("scripted desktop has no `{other}`"))),
        })
    }
}

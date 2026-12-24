//! A scripted desktop app for the explorer and replay tests: a graph of views whose controls
//! lead to other views, with pages (Alt+Left goes back), dialogs (Esc closes), a link that
//! opens another program, and a log of every press so tests can prove what was never pressed.

use super::explore::{Back, DResult, Driver, DriverError, Observation};
use crate::host::PlatformHooks;
use crate::uia::{
    compact, pat, ActReply, ElementRequest, Locator, Probe, RawElement, RawTree, SnapshotRequest, UiAction, UiEvents, UiTarget, UiWindow,
};
use kratos_core::{KratosError, WindowInfo};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const APP_HWND: i64 = 5;
pub const FOREIGN_HWND: i64 = 99;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum To {
    Stay,
    View(usize),
    Foreign,
    Toggle,
}

pub struct Ctl {
    pub role: &'static str,
    pub name: &'static str,
    pub to: To,
}

pub struct VDef {
    pub title: &'static str,
    pub dialog: bool,
    pub selected: Option<&'static str>,
    pub ctls: Vec<Ctl>,
}

#[derive(Default)]
pub struct St {
    pub cur: usize,
    pub stack: Vec<usize>,
    pub foreign: bool,
    /// Controls pressed in the app, in order.
    pub pressed: Vec<String>,
    /// Anything that landed in the other program.
    pub foreign_hits: Vec<String>,
    pub toggles: HashMap<String, bool>,
    pub typed: Vec<String>,
    pub values: HashMap<String, String>,
    pub keys: Vec<String>,
    pub inputs: usize,
    pub clock: u64,
    pub structure: u64,
    /// Names whose control vanishes (the UI changed since the connector was learned).
    pub hidden: Vec<String>,
    /// Neither Esc nor Alt+Left leads back.
    pub one_way: bool,
}

pub struct GraphApp {
    pub defs: Vec<VDef>,
    pub st: Mutex<St>,
}

const fn c(role: &'static str, name: &'static str, to: To) -> Ctl {
    Ctl { role, name, to }
}

impl GraphApp {
    /// "Notes": home, settings (General / Privacy tabs), help and nested dialogs, plus every kind
    /// of control a careful explorer must leave alone.
    pub fn notes() -> Arc<Self> {
        let defs = vec![
            VDef {
                title: "Notes",
                dialog: false,
                selected: None,
                ctls: vec![
                    c("button", "Settings", To::View(1)),
                    c("button", "Help", To::View(2)),
                    c("edit", "Search notes", To::Stay),
                    c("button", "New note", To::Stay),
                    c("button", "Delete all notes", To::Stay),
                    c("button", "Sign out", To::Stay),
                    c("button", "Buy Pro", To::Stay),
                    c("button", "Send feedback", To::Stay),
                    c("link", "Open website", To::Foreign),
                    c("button", "Close", To::Stay),
                    c("checkbox", "Dark mode", To::Toggle),
                    c("button", "Save", To::Stay),
                    c("listitem", "Meeting notes", To::Stay),
                    c("edit", "Account password", To::Stay),
                ],
            },
            VDef {
                title: "Notes - Settings",
                dialog: false,
                selected: Some("General"),
                ctls: vec![
                    c("tabitem", "General", To::Stay),
                    c("tabitem", "Privacy", To::View(3)),
                    c("button", "Reset settings", To::Stay),
                    c("checkbox", "Sync", To::Toggle),
                    c("button", "Back", To::Stay),
                ],
            },
            VDef {
                title: "Help",
                dialog: true,
                selected: None,
                ctls: vec![c("button", "OK", To::Stay), c("button", "Keyboard shortcuts", To::View(4))],
            },
            VDef {
                title: "Notes - Privacy",
                dialog: false,
                selected: Some("Privacy"),
                ctls: vec![
                    c("tabitem", "General", To::View(1)),
                    c("tabitem", "Privacy", To::Stay),
                    c("button", "Clear history", To::Stay),
                    c("button", "Manage permissions", To::View(5)),
                ],
            },
            VDef { title: "Keyboard shortcuts", dialog: true, selected: None, ctls: vec![c("button", "Done", To::Stay)] },
            VDef {
                title: "Permissions",
                dialog: true,
                selected: None,
                ctls: vec![
                    c("checkbox", "Camera", To::Toggle),
                    c("button", "Cancel", To::Stay),
                    c("button", "Learn about permissions", To::Stay),
                ],
            },
        ];
        Arc::new(Self { defs, st: Mutex::new(St { structure: 1, ..St::default() }) })
    }

    pub fn window(&self) -> UiWindow {
        let st = self.st.lock().unwrap();
        if st.foreign {
            UiWindow {
                hwnd: FOREIGN_HWND,
                pid: 22,
                process: "browser.exe".into(),
                class: "Chrome".into(),
                title: "Cookies - Browser".into(),
                rect: [0, 0, 1000, 700],
            }
        } else {
            UiWindow {
                hwnd: APP_HWND,
                pid: 11,
                process: "notes.exe".into(),
                class: "NotesWnd".into(),
                title: self.defs[st.cur].title.into(),
                rect: [0, 0, 1000, 700],
            }
        }
    }

    pub fn elements(&self) -> Vec<RawElement> {
        let st = self.st.lock().unwrap();
        if st.foreign {
            return vec![
                RawElement {
                    index: 0,
                    role: "window".into(),
                    name: "Cookies - Browser".into(),
                    rect: [0, 0, 1000, 700],
                    enabled: true,
                    ..Default::default()
                },
                RawElement {
                    index: 1,
                    role: "button".into(),
                    name: "Accept all cookies".into(),
                    rect: [10, 40, 80, 24],
                    enabled: true,
                    patterns: pat::INVOKE,
                    ..Default::default()
                },
            ];
        }
        let def = &self.defs[st.cur];
        let mut out = vec![RawElement {
            index: 0,
            role: "window".into(),
            name: def.title.into(),
            rect: [0, 0, 1000, 700],
            enabled: true,
            ..Default::default()
        }];
        // a grid of 10 columns: a long row would run past the 1000 px window and the
        // controls beyond it would be dropped as invisible
        for (n, ctl) in def.ctls.iter().filter(|c| !st.hidden.iter().any(|h| h == c.name)).enumerate() {
            let (x, y) = (10 + 90 * (n % 10) as i32, 40 + 30 * (n / 10) as i32);
            let mut el = RawElement {
                index: out.len() as u32,
                role: ctl.role.into(),
                name: ctl.name.into(),
                rect: [x, y, 80, 24],
                enabled: true,
                patterns: match ctl.role {
                    "edit" => pat::VALUE,
                    "checkbox" => pat::TOGGLE,
                    _ => pat::INVOKE,
                },
                ..Default::default()
            };
            if ctl.role == "checkbox" {
                el.toggle = Some(i32::from(st.toggles.get(ctl.name).copied().unwrap_or(false)));
            }
            if ctl.role == "edit" {
                el.value = Some(st.values.get(ctl.name).cloned().unwrap_or_default());
                el.password = ctl.name.contains("password");
            }
            if def.selected == Some(ctl.name) {
                el.selected = Some(true);
            }
            out.push(el);
        }
        out
    }

    /// Press the control `name` of the current view.
    pub fn press(&self, name: &str) {
        let mut st = self.st.lock().unwrap();
        if st.foreign {
            st.foreign_hits.push(name.to_string());
            return;
        }
        st.pressed.push(name.to_string());
        st.structure += 1;
        let to = self.defs[st.cur].ctls.iter().find(|c| c.name == name).map(|c| c.to).unwrap_or(To::Stay);
        match to {
            To::Stay => {}
            To::View(i) => {
                let cur = st.cur;
                st.stack.push(cur);
                st.cur = i;
            }
            To::Foreign => st.foreign = true,
            To::Toggle => {
                let v = st.toggles.entry(name.to_string()).or_insert(false);
                *v = !*v;
            }
        }
    }

    pub fn back(&self, kind: Back) {
        let mut st = self.st.lock().unwrap();
        if st.foreign {
            st.foreign_hits.push(format!("{kind:?}"));
            return;
        }
        st.keys.push(format!("{kind:?}"));
        st.structure += 1;
        let dialog = self.defs[st.cur].dialog;
        if !st.one_way && ((kind == Back::Escape && dialog) || (kind == Back::AltLeft && !dialog)) {
            if let Some(prev) = st.stack.pop() {
                st.cur = prev;
            }
        }
    }

    pub fn pressed(&self) -> Vec<String> {
        self.st.lock().unwrap().pressed.clone()
    }

    pub fn foreign_hits(&self) -> Vec<String> {
        self.st.lock().unwrap().foreign_hits.clone()
    }

    pub fn view_title(&self) -> String {
        self.defs[self.st.lock().unwrap().cur].title.to_string()
    }

    pub fn hide(&self, name: &str) {
        self.st.lock().unwrap().hidden.push(name.to_string());
    }

    pub fn goto_view(&self, i: usize) {
        let mut st = self.st.lock().unwrap();
        st.cur = i;
        st.stack.clear();
    }

    fn tree(&self) -> RawTree {
        let structure = self.st.lock().unwrap().structure;
        RawTree {
            seq: structure,
            window: self.window(),
            elements: self.elements(),
            structure_gen: structure,
            walk_ms: 1.0,
            truncated: false,
        }
    }

    fn find(&self, req: &ElementRequest) -> Option<RawElement> {
        let els = self.elements();
        els.iter().filter(|e| req.locator.matches(e)).nth(req.locator.ordinal as usize).cloned()
    }
}

/// The pure explorer's view of the app (virtual clock: 100 ms per input).
pub struct GraphDriver {
    pub app: Arc<GraphApp>,
    pub stop: Arc<AtomicBool>,
    /// Stop after this many inputs.
    pub stop_after: Option<usize>,
}

impl GraphDriver {
    pub fn new(app: &Arc<GraphApp>) -> Self {
        Self { app: Arc::clone(app), stop: Arc::new(AtomicBool::new(false)), stop_after: None }
    }

    fn tick(&self) {
        let mut st = self.app.st.lock().unwrap();
        st.inputs += 1;
        st.clock += 100;
    }
}

impl Driver for GraphDriver {
    fn observe(&mut self) -> DResult<Observation> {
        if self.app.st.lock().unwrap().foreign {
            return Err(DriverError::OutOfApp("browser".into()));
        }
        let snap = compact(&self.app.tree(), 150);
        Ok(Observation { window: snap.window, items: snap.items })
    }

    fn press(&mut self, window: &UiWindow, locator: &Locator, label: &str) -> DResult<()> {
        if let Some(why) = self.stopped() {
            return Err(DriverError::Stopped(why));
        }
        if window.hwnd != APP_HWND || self.app.st.lock().unwrap().foreign {
            self.app.press(label);
            return Err(DriverError::OutOfApp("not the app".into()));
        }
        if !self.app.elements().iter().any(|e| locator.matches(e)) {
            return Err(DriverError::Failed(format!("{label} is gone")));
        }
        self.tick();
        self.app.press(label);
        Ok(())
    }

    fn back(&mut self, kind: Back) -> DResult<()> {
        if let Some(why) = self.stopped() {
            return Err(DriverError::Stopped(why));
        }
        self.tick();
        self.app.back(kind);
        Ok(())
    }

    fn refocus(&mut self) -> DResult<()> {
        self.tick();
        self.app.st.lock().unwrap().foreign = false;
        Ok(())
    }

    fn ocr(&mut self) -> Option<String> {
        None
    }

    fn stopped(&self) -> Option<String> {
        let inputs = self.app.st.lock().unwrap().inputs;
        (self.stop.load(Ordering::SeqCst) || self.stop_after.is_some_and(|n| inputs >= n)).then(|| "Stop".to_string())
    }

    fn elapsed_ms(&self) -> u64 {
        self.app.st.lock().unwrap().clock
    }

    fn settle(&mut self) {}
}

fn events(app: &GraphApp) -> UiEvents {
    let st = app.st.lock().unwrap();
    UiEvents {
        hooked_pid: if st.foreign { 22 } else { 11 },
        structure_gen: st.structure,
        change_gen: st.structure,
        foreground_gen: 1,
        foreground_hwnd: if st.foreign { FOREIGN_HWND } else { APP_HWND },
    }
}

impl PlatformHooks for GraphApp {
    fn system_control(&self, op: &str, arg: &Value) -> kratos_core::Result<Value> {
        let ok = Ok;
        match op {
            "ui_target" => ok(serde_json::to_value(UiTarget { window: self.window(), events: events(self) }).unwrap()),
            "ui_snapshot" => {
                let _req: SnapshotRequest = serde_json::from_value(arg.clone()).unwrap_or_default();
                ok(serde_json::to_value(self.tree()).unwrap())
            }
            "ui_probe" => {
                let req: ElementRequest = serde_json::from_value(arg.clone()).unwrap();
                let p = match self.find(&req) {
                    Some(e) => Probe {
                        exists: true,
                        name: e.name,
                        role: e.role,
                        enabled: e.enabled,
                        patterns: e.patterns,
                        value: e.value,
                        toggle: e.toggle,
                        password: e.password,
                        rect: e.rect,
                        process_id: 11,
                        events: events(self),
                        ..Default::default()
                    },
                    None => Probe { exists: false, events: events(self), ..Default::default() },
                };
                ok(serde_json::to_value(p).unwrap())
            }
            "ui_act" => {
                let req: ElementRequest = serde_json::from_value(arg.clone()).unwrap();
                if req.hwnd == FOREIGN_HWND {
                    self.st.lock().unwrap().foreign_hits.push(req.locator.name.clone());
                }
                let Some(target) = self.find(&req) else { return Err(KratosError::Denied("no such element".into())) };
                {
                    let mut st = self.st.lock().unwrap();
                    st.inputs += 1;
                    st.clock += 100;
                }
                let rect = target.rect;
                let reply =
                    |performed: bool, method: &str| ok(serde_json::to_value(ActReply { performed, method: method.into(), rect }).unwrap());
                match req.action.unwrap_or(UiAction::Click) {
                    UiAction::SetValue if target.patterns & pat::VALUE != 0 => {
                        {
                            let mut st = self.st.lock().unwrap();
                            let text = req.text.clone().unwrap_or_default();
                            st.typed.push(text.clone());
                            st.values.insert(target.name.clone(), text);
                        }
                        reply(true, "set_value")
                    }
                    UiAction::Toggle if target.patterns & pat::TOGGLE != 0 => {
                        self.press(&target.name);
                        reply(true, "toggle")
                    }
                    UiAction::Click | UiAction::Invoke if target.patterns & pat::INVOKE != 0 => {
                        self.press(&target.name);
                        reply(true, "invoke")
                    }
                    _ => reply(false, "pointer"),
                }
            }
            "act" => {
                {
                    let mut st = self.st.lock().unwrap();
                    st.inputs += 1;
                    st.clock += 100;
                }
                let foreign = self.st.lock().unwrap().foreign;
                let kind = arg.get("type").and_then(Value::as_str).unwrap_or("");
                let key = arg.get("key").and_then(Value::as_str).unwrap_or("");
                let keys: Vec<&str> =
                    arg.get("keys").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                match kind {
                    "key" if key == "esc" => self.back(Back::Escape),
                    "hotkey" if keys == ["alt", "left"] => self.back(Back::AltLeft),
                    "type" => {
                        let text = arg.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                        let mut st = self.st.lock().unwrap();
                        if foreign {
                            st.foreign_hits.push(format!("typed {text}"));
                        } else {
                            st.typed.push(text);
                        }
                    }
                    "key" => self.st.lock().unwrap().keys.push(key.to_string()),
                    _ => {}
                }
                ok(json!({ "summary": "done" }))
            }
            "list_windows" => {
                let (foreign, cur) = {
                    let st = self.st.lock().unwrap();
                    (st.foreign, st.cur)
                };
                let app =
                    WindowInfo { title: self.defs[cur].title.into(), app: "notes.exe".into(), rect: Default::default(), focused: !foreign };
                let browser =
                    WindowInfo { title: "Cookies - Browser".into(), app: "browser.exe".into(), rect: Default::default(), focused: foreign };
                ok(serde_json::to_value(if foreign { vec![browser, app] } else { vec![app] }).unwrap())
            }
            "window_control" => {
                if arg.get("operation").and_then(Value::as_str) == Some("focus") {
                    self.st.lock().unwrap().foreign = false;
                }
                ok(json!({ "summary": "focused" }))
            }
            "ocr" => ok(json!({ "text": "" })),
            "cursor" => ok(json!({ "x": 0, "y": 0 })),
            other => Err(KratosError::NotConfigured(format!("mock has no {other}"))),
        }
    }
}

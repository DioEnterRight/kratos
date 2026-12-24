//! `desktop_control` ops `ui_connector_build | list | enable | disable | remove` and the replay
//! of learned actions behind `app_action`.
//!
//! Building is behind the local confirmation (`confirm_always`: MCP can never confirm it). The
//! explorer only ever presses navigation controls of the approved app's own window, checks the
//! process before every input, stops on the Stop fence and returns to the start view. Replaying a
//! learned action re-grounds every step on the live UI: it looks at the window, recognises the
//! view by its signature, finds the next control by locator or name, presses it through `ui_act`
//! (destructive gate and element verification included) and only goes on when the view changed
//! the way it was learned.

use super::desktop::run_action_for;
use super::{outcome, Args, CapabilityEngine};
use crate::uia::{
    center, compact, destructive_label, ElementRequest, SnapshotRequest, UiAction, UiTarget, DEFAULT_MAX_ITEMS, MAX_RAW_ELEMENTS,
};
use crate::uiconn::explore::{explore, find_item, is_secret, signature, Back, DResult, Driver, DriverError, Observation, Options};
use crate::uiconn::{actions, stem, store, ActionKind, LearnedAction, Sig, UiConnector};
use kratos_core::{Action, Button, CapabilityOutcome, KratosError, Result, ToastLevel, WindowInfo};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Wait for the UI to react to an input (structure change), at most this long.
#[cfg(not(test))]
const SETTLE_MAX: Duration = Duration::from_millis(320);
/// How long the app gets to come to the front.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(1200);

fn mem_err(e: impl std::fmt::Display) -> KratosError {
    KratosError::Other(format!("UI connectors: {e}"))
}

fn denied(text: impl Into<String>) -> KratosError {
    KratosError::Denied(text.into())
}

fn norm_words(text: &str) -> String {
    crate::uia::normalize(text)
}

// ---------------------------------------------------------------------------
// The production driver
// ---------------------------------------------------------------------------

/// Reads and presses through `PlatformHooks`, bound to one app (its process image).
pub(crate) struct HookDriver<'a> {
    e: &'a CapabilityEngine,
    stem: String,
    generation: u64,
    epoch: u64,
    started: Instant,
    last_gen: u64,
}

impl<'a> HookDriver<'a> {
    pub(crate) fn new(e: &'a CapabilityEngine, process: &str, generation: u64, epoch: u64) -> Self {
        Self { e, stem: stem(process), generation, epoch, started: Instant::now(), last_gen: 0 }
    }

    fn foreground(&self) -> DResult<UiTarget> {
        let t = self.e.ctx.hooks.ui_target().map_err(|e| DriverError::Failed(e.to_string()))?;
        if stem(&t.window.process) != self.stem {
            return Err(DriverError::OutOfApp(format!("\"{}\" is in front", crate::host::truncate(&t.window.title, 50))));
        }
        Ok(t)
    }

    fn check(&self) -> DResult<()> {
        match self.stopped() {
            Some(why) => Err(DriverError::Stopped(why)),
            None => Ok(()),
        }
    }

    /// The approved app's window, if it has one.
    pub(crate) fn find_window(&self) -> Option<WindowInfo> {
        let windows = self.e.ctx.hooks.list_windows().ok()?;
        let mut ours: Vec<&WindowInfo> = windows.iter().filter(|w| stem(&w.app) == self.stem && !w.title.trim().is_empty()).collect();
        ours.sort_by_key(|w| !w.focused);
        ours.first().map(|w| (*w).clone())
    }

    /// Bring the app forward and wait until it really is.
    pub(crate) fn bring_front(&mut self) -> DResult<()> {
        self.check()?;
        if self.foreground().is_ok() {
            return Ok(());
        }
        let Some(w) = self.find_window() else {
            return Err(DriverError::OutOfApp("the app has no open window".into()));
        };
        self.e.ctx.hooks.window_control(&w.title, "focus", None).map_err(|e| DriverError::Failed(e.to_string()))?;
        let deadline = Instant::now() + FOCUS_TIMEOUT;
        loop {
            if self.foreground().is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(DriverError::OutOfApp(format!("could not bring \"{}\" to the front", crate::host::truncate(&w.title, 50))));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Driver for HookDriver<'_> {
    fn observe(&mut self) -> DResult<Observation> {
        self.check()?;
        let t = self.foreground()?;
        let tree = self
            .e
            .ctx
            .hooks
            .ui_snapshot(&SnapshotRequest { hwnd: Some(t.window.hwnd), max_raw: MAX_RAW_ELEMENTS })
            .map_err(|e| DriverError::Failed(e.to_string()))?;
        self.e.effects.observed();
        let snap = compact(&tree, DEFAULT_MAX_ITEMS);
        self.last_gen = snap.structure_gen;
        Ok(Observation { window: snap.window, items: snap.items })
    }

    fn press(&mut self, window: &crate::uia::UiWindow, locator: &crate::uia::Locator, label: &str) -> DResult<()> {
        self.check()?;
        let t = self.foreground()?;
        if t.window.hwnd != window.hwnd {
            return Err(DriverError::Failed("the window changed before the press".into()));
        }
        let req = ElementRequest { hwnd: window.hwnd, locator: locator.clone(), action: Some(UiAction::Click), ..Default::default() };
        let probe = self.e.ctx.hooks.ui_probe(&req).map_err(|e| DriverError::Failed(e.to_string()))?;
        if !probe.exists || !probe.enabled || probe.password {
            return Err(DriverError::Failed(format!("\"{label}\" is not there, disabled or secret")));
        }
        // the live name decides, not the one seen a moment ago
        if let Some(why) = destructive_label(&probe.name).or_else(|| destructive_label(label)) {
            return Err(DriverError::Failed(format!("not pressing it: {why}")));
        }
        kratos_core::fence::check().map_err(|e| DriverError::Stopped(e.to_string()))?;
        self.e.guard.check_guide().map_err(|e| DriverError::Stopped(e.to_string()))?;
        let reply = self.e.ctx.hooks.ui_act(&req).map_err(|e| DriverError::Failed(e.to_string()))?;
        if !reply.performed {
            let rect = if reply.rect[2] > 0 && reply.rect[3] > 0 { reply.rect } else { probe.rect };
            if rect[2] <= 0 || rect[3] <= 0 {
                return Err(DriverError::Failed(format!("\"{label}\" has no on-screen area")));
            }
            // the keys and clicks must land in the app: check again right before the input
            self.foreground()?;
            let (x, y) = center(&rect);
            run_action_for(self.e, Action::Click { x, y, button: Button::Left }, false, Some(label)).map_err(|e| match e {
                KratosError::Denied(m) if m.contains("Stop") || m.contains("stop") => DriverError::Stopped(m),
                other => DriverError::Failed(other.to_string()),
            })?;
        }
        Ok(())
    }

    fn back(&mut self, kind: Back) -> DResult<()> {
        self.check()?;
        self.foreground()?;
        kratos_core::fence::check().map_err(|e| DriverError::Stopped(e.to_string()))?;
        let action = match kind {
            Back::Escape => Action::Key { key: "esc".into() },
            Back::AltLeft => Action::Hotkey { keys: vec!["alt".into(), "left".into()] },
        };
        run_action_for(self.e, action, false, Some("back")).map(|_| ()).map_err(|e| DriverError::Failed(e.to_string()))
    }

    fn refocus(&mut self) -> DResult<()> {
        self.bring_front()
    }

    fn ocr(&mut self) -> Option<String> {
        let _eye = self.e.ctx.bus.looking();
        let v = self.e.ctx.hooks.ocr_screen().ok()?;
        v.get("text").and_then(Value::as_str).map(str::to_string)
    }

    fn stopped(&self) -> Option<String> {
        if self.e.guard.stop_generation() != self.generation {
            return Some("a stop word arrived".into());
        }
        if self.e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped {
            return Some("the hard stop is latched".into());
        }
        kratos_core::fence::cancelled_reason(&self.e.ctx.gate, self.epoch).map(str::to_string)
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn settle(&mut self) {
        #[cfg(test)]
        {
            let _ = self.last_gen;
        }
        #[cfg(not(test))]
        {
            let started = Instant::now();
            let mut changed_at: Option<Instant> = None;
            while started.elapsed() < SETTLE_MAX {
                if let Ok(t) = self.e.ctx.hooks.ui_target() {
                    if t.events.structure_gen != self.last_gen && changed_at.is_none() {
                        changed_at = Some(Instant::now());
                    }
                }
                if changed_at.is_some_and(|c| c.elapsed() >= Duration::from_millis(60)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Ops
// ---------------------------------------------------------------------------

fn app_arg(a: &Args) -> Result<String> {
    a.any_str(&["app", "name", "id", "target", "connector"]).ok_or_else(|| denied("name the app (`app`)"))
}

fn connector_or_err(e: &CapabilityEngine, name: &str) -> Result<UiConnector> {
    store::find(&e.ctx.memory, name).ok_or_else(|| {
        let known: Vec<String> = store::list(&e.ctx.memory).into_iter().map(|c| c.app).collect();
        denied(if known.is_empty() {
            format!("no learned UI connector for \"{name}\"; say \"learn {name}\" while it is open")
        } else {
            format!("no learned UI connector for \"{name}\"; learned: {}", known.join(", "))
        })
    })
}

/// Programs that are never explored: KRATOS itself, browsers (use the browser tools) and the shell.
fn refused(process: &str) -> Option<&'static str> {
    let s = stem(process);
    if s == "kratos" {
        Some("that is me")
    } else if crate::apppack::BROWSER_EXES.iter().any(|b| stem(b) == s) {
        Some("a browser is better driven with the browser tools")
    } else if matches!(s.as_str(), "explorer" | "searchhost" | "shellexperiencehost" | "startmenuexperiencehost") {
        Some("the Windows shell is not an app to learn")
    } else {
        None
    }
}

/// The open window the user means by `name`.
fn pick_window(e: &CapabilityEngine, name: &str) -> Result<WindowInfo> {
    let want = norm_words(name);
    let squashed = want.replace(' ', "");
    let windows = e.ctx.hooks.list_windows()?;
    let mut best: Option<(u8, bool, WindowInfo)> = None;
    for w in windows {
        let title = w.title.trim();
        if title.is_empty() || title == "Program Manager" || stem(&w.app) == "kratos" {
            continue;
        }
        let process = stem(&w.app);
        let score = if process == squashed || norm_words(&process) == want {
            3
        } else if norm_words(title).split(" - ").any(|part| part == want) || norm_words(title).contains(&want) {
            2
        } else if want.len() > 3 && (process.contains(&squashed) || squashed.contains(&process)) {
            1
        } else {
            0
        };
        if score > 0 && best.as_ref().is_none_or(|(s, f, _)| (score, w.focused) > (*s, *f)) {
            best = Some((score, w.focused, w));
        }
    }
    best.map(|(_, _, w)| w).ok_or_else(|| denied(format!("I can't see an open window for \"{name}\"; open it first and ask me again")))
}

/// `ui_connector_build {app, max_steps?, budget_secs?}`.
pub(crate) fn build(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let name = app_arg(a)?;
    let max_steps = a.u64("max_steps").or_else(|| a.u64("steps")).map(|n| n as usize);
    let budget = a.u64("budget_secs").or_else(|| a.u64("budget"));
    let opts = Options::new(max_steps, budget);
    let window = pick_window(e, &name)?;
    if let Some(why) = refused(&window.app) {
        return Err(denied(format!("I won't explore {}: {why}", crate::host::truncate(&window.app, 40))));
    }
    let display = name.trim().to_string();
    // Nothing is touched before the local confirmation card is approved.
    let args = json!({ "op": "ui_connector_build", "app": display, "max_steps": opts.max_steps, "budget_secs": opts.budget_ms / 1000 });
    let summary = format!(
        "Learn {display}: click through its navigation (up to {} steps, {} s) and save a UI connector",
        opts.max_steps,
        opts.budget_ms / 1000
    );
    let reason = format!(
        "KRATOS will press buttons, tabs and menus inside {} to map it. It never presses delete, send, pay, buy, sign out or anything else that changes or spends, never types, and stops on Stop.",
        crate::host::truncate(&window.app, 40)
    );
    if let Some(pending) = e.confirm_always(confirmed, "desktop_control", &args, summary, reason) {
        return Ok(pending);
    }

    let generation = e.guard.stop_generation();
    let (_fence, epoch) = kratos_core::fence::arm_now(&e.ctx.gate);
    let mut driver = HookDriver::new(e, &window.app, generation, epoch);
    driver.bring_front().map_err(|err| denied(format!("{display} is not in front: {err:?}")))?;
    let target = e.ctx.hooks.ui_target()?;
    if stem(&target.window.process) != stem(&window.app) {
        return Err(denied(format!("{display} is not the window in front")));
    }
    let process = target.window.process.clone();
    let result = explore(&mut driver, opts);
    if result.views.is_empty() {
        return Err(denied(format!("I could not read {display}'s window ({})", result.stats.stopped)));
    }
    let connector = actions::assemble(&display, &target.window, result, kratos_core::unix_secs());
    store::save(&e.ctx.memory, &connector).map_err(mem_err)?;
    e.ctx.bus.toast(ToastLevel::Info, format!("Learned {display}: {} views, {} actions", connector.views.len(), connector.actions.len()));
    let s = &connector.stats;
    let sample: Vec<&str> = connector.actions.iter().map(|x| x.id.as_str()).take(8).collect();
    let summary = format!(
        "Learned {display}: {} views, {} controls ({} left alone as destructive or consequential), {} actions ({}). Stopped: {}{}.",
        s.views,
        s.controls,
        s.skipped,
        connector.actions.len(),
        sample.join(", "),
        s.stopped,
        if s.returned_to_start { "; back on the start view" } else { "" }
    );
    outcome(
        summary,
        json!({
            "id": connector.id, "app": connector.app, "process": process, "views": s.views, "edges": s.edges, "controls": s.controls,
            "skipped": s.skipped, "attempts": s.attempts, "actions": connector.actions.len(), "stopped": s.stopped,
            "returned_to_start": s.returned_to_start, "ms": s.ms, "enabled": connector.enabled,
        }),
    )
}

pub(crate) fn row(c: &UiConnector) -> Value {
    json!({
        "id": c.id, "app": c.app, "enabled": c.enabled, "views": c.views.len(), "actions": c.actions.len(),
        "learned_at": c.learned_at, "stopped": c.stats.stopped,
    })
}

pub(crate) fn list(e: &CapabilityEngine) -> Result<CapabilityOutcome> {
    let all = store::list(&e.ctx.memory);
    let lines: Vec<String> =
        all.iter().map(|c| format!("{} ({}, {} actions)", c.app, if c.enabled { "on" } else { "off" }, c.actions.len())).collect();
    outcome(
        if all.is_empty() {
            "No learned UI connectors yet. Open an app and say \"learn <app>\".".into()
        } else {
            format!("Learned apps: {}.", lines.join("; "))
        },
        json!({ "connectors": all.iter().map(row).collect::<Vec<_>>() }),
    )
}

pub(crate) fn set_enabled(e: &CapabilityEngine, a: &Args, enabled: bool) -> Result<CapabilityOutcome> {
    let name = app_arg(a)?;
    let c = connector_or_err(e, &name)?;
    store::set_enabled(&e.ctx.memory, &c.id, enabled).map_err(mem_err)?;
    outcome(
        format!("The {} connector is {}.", c.app, if enabled { "on" } else { "off" }),
        json!({ "id": c.id, "app": c.app, "enabled": enabled }),
    )
}

pub(crate) fn remove(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let name = app_arg(a)?;
    let c = connector_or_err(e, &name)?;
    let args = json!({ "op": "ui_connector_remove", "app": c.id });
    let summary = format!("Forget the learned UI connector for {} ({} views, {} actions)", c.app, c.views.len(), c.actions.len());
    if let Some(p) = e.confirm_always(
        confirmed,
        "desktop_control",
        &args,
        summary,
        "Removing a learned connector deletes what KRATOS knows about the app; learning it again takes a new exploration.".into(),
    ) {
        return Ok(p);
    }
    store::remove(&e.ctx.memory, &c.id).map_err(mem_err)?;
    outcome(format!("Forgot the {} connector.", c.app), json!({ "id": c.id, "removed": true }))
}

// ---------------------------------------------------------------------------
// app_action: learned actions
// ---------------------------------------------------------------------------

fn q_param(a: &Args) -> Option<String> {
    let params = match a.0.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        other => other.cloned(),
    };
    params
        .as_ref()
        .and_then(|p| p.get("q").or_else(|| p.get("query")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| a.raw_str("q"))
        .or_else(|| a.raw_str("query"))
        .filter(|q| !q.trim().is_empty())
}

/// The learned connector that should answer an `app_action`, or `None` when the app pack does.
fn pick_connector(e: &CapabilityEngine, app: Option<&str>, action: &str) -> Option<UiConnector> {
    let pack = crate::apppack::pack();
    match app {
        Some(n) => {
            if pack.app(n).is_some_and(|p| p.find_action(action).is_some()) {
                return None;
            }
            store::find(&e.ctx.memory, n)
        }
        None => {
            if !pack.apps_with(action).is_empty() {
                return None;
            }
            store::list(&e.ctx.memory).into_iter().find(|c| c.enabled && c.find_action(action).is_some())
        }
    }
}

/// Run a learned action for `app_action`. `None` = not ours (the app pack answers).
pub(crate) fn try_learned(
    e: &CapabilityEngine,
    a: &Args,
    confirmed: bool,
    app: Option<&str>,
    action: &str,
) -> Option<Result<CapabilityOutcome>> {
    let c = pick_connector(e, app, action)?;
    if !c.enabled {
        return Some(Err(denied(format!(
            "the learned connector for {} is turned off; turn it on in the connectors sheet or say \"enable the {} connector\"",
            c.app, c.app
        ))));
    }
    let Some(act) = c.find_action(action).cloned() else {
        if action == "open" {
            return Some(bring_forward(e, &c));
        }
        // an app the pack also knows reports its own action list
        if app.is_some_and(|n| crate::apppack::pack().app(n).is_some()) {
            return None;
        }
        let ids: Vec<&str> = c.actions.iter().map(|x| x.id.as_str()).take(60).collect();
        return Some(Err(denied(format!("{} has no learned action `{action}`. Its actions: {}", c.app, ids.join(", ")))));
    };
    Some(run_action(e, &c, &act, q_param(a), confirmed))
}

fn bring_forward(e: &CapabilityEngine, c: &UiConnector) -> Result<CapabilityOutcome> {
    let generation = e.guard.stop_generation();
    let (_fence, epoch) = kratos_core::fence::arm_now(&e.ctx.gate);
    let mut d = HookDriver::new(e, &c.process, generation, epoch);
    d.bring_front().map_err(|err| denied(format!("{} is not open ({err:?}); open it first", c.app)))?;
    outcome(format!("{} is in front.", c.app), json!({ "app": c.id, "action": "open", "via": "ui connector" }))
}

fn stop_err(why: String) -> KratosError {
    denied(format!("stopped: {why}"))
}

fn drv_err(c: &UiConnector, err: DriverError) -> KratosError {
    match err {
        DriverError::Stopped(why) => stop_err(why),
        DriverError::OutOfApp(why) => denied(format!("{} is not in front ({why}); nothing was sent", c.app)),
        DriverError::Failed(why) => denied(format!("{}: {why}", c.app)),
    }
}

/// Press `item` of `obs` through `ui_act` (destructive gate, element verification).
fn press_item(
    e: &CapabilityEngine,
    obs: &Observation,
    item: &crate::uia::SnapItem,
    action: &str,
    text: Option<&str>,
    confirmed: bool,
) -> Result<CapabilityOutcome> {
    let mut args = json!({
        "op": "ui_act",
        "action": action,
        "pin": { "window": obs.window, "locator": item.locator, "name": item.name },
    });
    if let Some(t) = text {
        args["text"] = json!(t);
    }
    super::uia::ui_act(e, &Args(&args), confirmed)
}

/// Replay `act` of connector `c` on the live app.
fn run_action(
    e: &CapabilityEngine,
    c: &UiConnector,
    act: &LearnedAction,
    query: Option<String>,
    confirmed: bool,
) -> Result<CapabilityOutcome> {
    let started = Instant::now();
    if act.kind == ActionKind::Search && query.is_none() {
        return Err(denied(format!("{}: `{}` needs a query (`q`)", c.app, act.id)));
    }
    if !confirmed && e.ctx.gate.pending().is_some() {
        return Err(denied("UI actions are locked while a confirmation card is open; confirm or cancel it on the HUD first"));
    }
    let generation = e.guard.stop_generation();
    let (_fence, epoch) = kratos_core::fence::arm_now(&e.ctx.gate);
    let mut d = HookDriver::new(e, &c.process, generation, epoch);
    d.bring_front().map_err(|err| drv_err(c, err))?;
    let target = c
        .views
        .iter()
        .position(|v| v.id == act.view)
        .ok_or_else(|| denied(format!("{}: the view `{}` is gone; learn the app again", c.app, act.view)))?;
    let sigs: Vec<Sig> = c.views.iter().map(Sig::of_view).collect();
    let mut steps: Vec<String> = Vec::new();
    let budget = c.edges.len() + 6;
    let mut nudges = 0usize;
    let mut last: Option<(usize, String)> = None;
    // `nudges` counts only the step-backs, not the rounds
    #[allow(clippy::explicit_counter_loop)]
    for _ in 0..budget {
        let obs = d.observe().map_err(|err| drv_err(c, err))?;
        let ocr = if obs.items.iter().filter(|i| !i.name.trim().is_empty()).count() < 3 { d.ocr() } else { None };
        let sig = signature(&obs, ocr.as_deref());
        let at = sigs.iter().position(|s| s.same(&sig));
        if at == Some(target) {
            return finish(e, c, act, &obs, query, steps, started, confirmed);
        }
        let path = at.and_then(|a| c.path(&c.views[a].id, &act.view));
        let Some(edge) = path.as_ref().and_then(|p| p.first()).map(|e| (*e).clone()) else {
            // not on a view that leads there: step back a few times to find our place
            if nudges >= 4 {
                let home = c.view(&c.start_view).map(|v| v.name.as_str()).unwrap_or("home");
                return Err(denied(format!("I lost my place in {}; bring it to its {home} view and ask again", c.app)));
            }
            let kind = if nudges < 2 { Back::Escape } else { Back::AltLeft };
            nudges += 1;
            d.back(kind).map_err(|err| drv_err(c, err))?;
            d.settle();
            continue;
        };
        if let Some((prev_at, prev_label)) = &last {
            if Some(*prev_at) == at && *prev_label == edge.label {
                return Err(denied(format!(
                    "pressing \"{}\" in {} did not change the view; the app may have changed, learn it again",
                    edge.label, c.app
                )));
            }
        }
        // re-ground: the recorded locator first, then the name
        let item = find_item(&obs, &edge.label, &edge.role, &edge.locator)
            .cloned()
            .ok_or_else(|| denied(format!("{}: I can't find \"{}\" any more (the app changed); learn it again", c.app, edge.label)))?;
        if let Some(why) = destructive_label(&item.name) {
            return Err(denied(format!("{}: not pressing \"{}\": {why}", c.app, item.name)));
        }
        let out = press_item(e, &obs, &item, "click", None, confirmed)?;
        if out.needs_confirmation {
            return Ok(out);
        }
        if !out.ok {
            return Err(denied(format!("{}: {}", c.app, out.summary)));
        }
        steps.push(item.name.clone());
        last = at.map(|a| (a, edge.label.clone()));
        d.settle();
    }
    Err(denied(format!("I could not reach {} in {} after {} steps", act.label, c.app, steps.len())))
}

#[allow(clippy::too_many_arguments)]
fn finish(
    e: &CapabilityEngine,
    c: &UiConnector,
    act: &LearnedAction,
    obs: &Observation,
    query: Option<String>,
    steps: Vec<String>,
    started: Instant,
    confirmed: bool,
) -> Result<CapabilityOutcome> {
    let mut verified = true;
    let mut detail = String::new();
    if let Some(cr) = &act.control {
        let item = find_item(obs, &cr.label, &cr.role, &cr.locator).cloned().ok_or_else(|| {
            denied(format!("{}: I can't find \"{}\" in the {} view (the app changed); learn it again", c.app, cr.label, act.view))
        })?;
        if is_secret(&item) {
            return Err(denied(format!("{}: \"{}\" is a secret field; I never type into those", c.app, item.name)));
        }
        if let Some(why) = destructive_label(&item.name) {
            return Err(denied(format!("{}: not pressing \"{}\": {why}", c.app, item.name)));
        }
        let out = match act.kind {
            ActionKind::Search => {
                let q = query.clone().unwrap_or_default();
                let out = press_item(e, obs, &item, "set_value", Some(&q), confirmed)?;
                if out.ok && !out.needs_confirmation {
                    kratos_core::fence::check()?;
                    let entered = run_action_for(e, Action::Key { key: "enter".into() }, false, Some(&item.name))?;
                    if !entered.ok {
                        return Ok(entered);
                    }
                    detail = format!(" for \"{}\"", crate::host::truncate(&q, 60));
                }
                out
            }
            ActionKind::Toggle => press_item(e, obs, &item, "toggle", None, confirmed)?,
            _ => press_item(e, obs, &item, "click", None, confirmed)?,
        };
        if out.needs_confirmation {
            return Ok(out);
        }
        if !out.ok {
            return Err(denied(format!("{}: {}", c.app, out.summary)));
        }
        verified = out.data.get("verified").and_then(Value::as_bool).unwrap_or(false);
    }
    let summary = match act.kind {
        ActionKind::Open => format!("{}: opened {}.", c.app, act.label.trim_start_matches("Open ")),
        _ => format!("{}: {}{detail}.", c.app, act.label),
    };
    outcome(
        summary,
        json!({
            "app": c.id, "action": act.id, "via": "ui connector", "steps": steps, "verified": verified,
            "ms": (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0,
        }),
    )
}

// ---------------------------------------------------------------------------
// The HUD's "Learned apps" rows (ConnectorStatus rows of kind "ui", id `ui:<id>`)
// ---------------------------------------------------------------------------

/// Id prefix of learned-app rows in the connectors sheet.
pub(crate) const ROW_PREFIX: &str = "ui:";

/// One sheet row per learned connector: on/off is the per-connector toggle.
pub(crate) fn rows(e: &CapabilityEngine) -> Vec<kratos_core::connectors::ConnectorStatus> {
    use kratos_core::connectors::{ConnState, ConnectorStatus};
    store::list(&e.ctx.memory)
        .into_iter()
        .map(|c| ConnectorStatus {
            id: format!("{ROW_PREFIX}{}", c.id),
            name: c.app.clone(),
            kind: "ui".into(),
            state: if c.enabled { ConnState::Connected } else { ConnState::Disabled },
            detail: format!("{} views · {} actions", c.views.len(), c.actions.len()),
            needs: String::new(),
            tools: 0,
        })
        .collect()
}

/// A sheet request about a learned row (turn on/off, remove). `None` = not a learned row.
pub(crate) fn hud_request(e: &CapabilityEngine, req: &kratos_core::connectors::ConnectorRequest) -> Option<Result<String>> {
    use kratos_core::connectors::ConnectorRequest as R;
    let (id, op) = match req {
        R::Connect(id) => (id, "ui_connector_enable"),
        R::Disconnect(id) => (id, "ui_connector_disable"),
        R::Remove(id) => (id, "ui_connector_remove"),
        _ => return None,
    };
    let id = id.strip_prefix(ROW_PREFIX)?;
    let out = e.invoke("desktop_control", &json!({ "op": op, "app": id }));
    Some(if out.ok || out.needs_confirmation { Ok(out.summary) } else { Err(denied(out.summary)) })
}

/// `app_actions` for a learned app (or the learned part of the overall list).
pub(crate) fn list_actions(e: &CapabilityEngine, a: &Args) -> Option<Result<CapabilityOutcome>> {
    let name = a.any_str(&["app", "site"])?;
    if crate::apppack::pack().app(&name).is_some() {
        return None;
    }
    let c = store::find(&e.ctx.memory, &name)?;
    let rows: Vec<Value> =
        c.actions.iter().map(|x| json!({ "id": x.id, "label": x.label, "kind": x.kind, "params": x.params, "group": x.group })).collect();
    let ids: Vec<String> =
        c.actions.iter().map(|x| if x.params.is_empty() { x.id.clone() } else { format!("{}({})", x.id, x.params.join(",")) }).collect();
    Some(outcome(
        format!(
            "{} (learned UI connector, {}) — {} actions: {}",
            c.app,
            if c.enabled { "on" } else { "off" },
            c.actions.len(),
            ids.join(", ")
        ),
        json!({ "app": c.id, "name": c.app, "kind": "ui_connector", "enabled": c.enabled, "actions": rows }),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::engine_with;
    use crate::uiconn::testkit::GraphApp;
    use crate::uiconn::{store, ActionKind};
    use serde_json::json;
    use std::sync::Arc;

    fn engine() -> (tempfile::TempDir, crate::engine::CapabilityEngine, Arc<GraphApp>) {
        let app = GraphApp::notes();
        let (dir, e) = engine_with(app.clone());
        (dir, e, app)
    }

    /// Ask for a build, approve it on the local gate (as the HUD does) and run the ticket.
    fn learn(e: &crate::engine::CapabilityEngine) -> kratos_core::CapabilityOutcome {
        let first = e.invoke("desktop_control", &json!({"op": "ui_connector_build", "app": "Notes", "max_steps": 60}));
        assert!(first.needs_confirmation, "{}", first.summary);
        let pending = e.ctx.gate.pending().expect("a ticket");
        let ticket = e.ctx.gate.confirm_local(&pending.id).expect("local confirmation");
        e.execute_ticket_action(ticket.action()).expect("capability ticket")
    }

    #[test]
    fn building_needs_the_local_confirmation_and_touches_nothing_before_it() {
        let (_d, e, app) = engine();
        let out = e.invoke("desktop_control", &json!({"op": "ui_connector_build", "app": "Notes"}));
        assert!(out.needs_confirmation && !out.ok, "{}", out.summary);
        assert!(out.summary.contains("Learn Notes"), "{}", out.summary);
        assert_eq!(app.st.lock().unwrap().inputs, 0, "no input before the card is approved");
        assert!(store::list(&e.ctx.memory).is_empty());
        // a second ask (as MCP would send it) only files another card; it never runs
        let again = e.invoke("desktop_control", &json!({"op": "ui_connector_build", "app": "Notes"}));
        assert!(again.needs_confirmation);
        assert_eq!(app.st.lock().unwrap().inputs, 0);
        // KRATOS itself, browsers and unknown apps are refused outright
        let nope = e.invoke("desktop_control", &json!({"op": "ui_connector_build", "app": "Photoshop"}));
        assert!(!nope.ok && !nope.needs_confirmation && nope.summary.contains("open it first"), "{}", nope.summary);
    }

    #[test]
    fn a_confirmed_build_saves_an_enabled_connector_and_stays_safe() {
        let (_d, e, app) = engine();
        let out = learn(&e);
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["views"], 6, "{}", out.summary);
        let c = store::find(&e.ctx.memory, "notes").expect("saved");
        assert!(c.enabled && c.actions.iter().any(|a| a.id == "open_settings" && a.kind == ActionKind::Open));
        let pressed = app.pressed();
        for never in ["Delete all notes", "Sign out", "Buy Pro", "Send feedback", "Close", "Save", "Clear history", "Reset settings"] {
            assert!(!pressed.iter().any(|p| p == never), "{never} pressed: {pressed:?}");
        }
        assert!(app.foreign_hits().is_empty());
        assert_eq!(app.view_title(), "Notes", "left on the start view");
        let listed = e.invoke("desktop_control", &json!({"op": "ui_connector_list"}));
        assert!(listed.ok && listed.summary.contains("Notes (on"), "{}", listed.summary);
    }

    #[test]
    fn learned_actions_replay_with_regrounding_and_verification() {
        let (_d, e, app) = engine();
        assert!(learn(&e).ok);
        app.goto_view(0);
        let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "open_privacy"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["steps"], json!(["Settings", "Privacy"]));
        assert_eq!(app.view_title(), "Notes - Privacy");
        // from there another view is reached from where the app is (no restart from home)
        let again = e.invoke("desktop_control", &json!({"op": "app_action", "app": "notes", "action": "open settings"}));
        assert!(again.ok, "{}", again.summary);
        assert_eq!(again.data["steps"], json!(["General"]));
        // search: types into the search box and presses Enter
        app.goto_view(0);
        let s = e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "search", "params": {"q": "groceries"}}));
        assert!(s.ok, "{}", s.summary);
        assert_eq!(app.st.lock().unwrap().typed, vec!["groceries".to_string()]);
        assert!(app.st.lock().unwrap().keys.contains(&"enter".to_string()));
        let missing = e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "search"}));
        assert!(!missing.ok && missing.summary.contains("query"), "{}", missing.summary);
        assert!(app.foreign_hits().is_empty());
    }

    #[test]
    fn a_changed_ui_fails_loudly_instead_of_pressing_something_else() {
        let (_d, e, app) = engine();
        assert!(learn(&e).ok);
        app.goto_view(0);
        app.hide("Settings");
        // learning itself pressed Privacy while exploring: only presses made by the replay count
        let learned = app.pressed().len();
        let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "open_privacy"}));
        assert!(!out.ok && out.summary.contains("learn it again"), "{}", out.summary);
        assert!(!app.pressed()[learned..].iter().any(|p| p == "Privacy"), "{:?}", &app.pressed()[learned..]);
        // not on any known view: it steps back a little, then gives up with advice
        let before = app.st.lock().unwrap().pressed.len();
        app.st.lock().unwrap().cur = 0;
        let unknown = e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "nonexistent"}));
        assert!(!unknown.ok && unknown.summary.contains("no learned action"), "{}", unknown.summary);
        assert_eq!(app.st.lock().unwrap().pressed.len(), before);
    }

    #[test]
    fn the_per_connector_toggle_turns_replay_off_and_on() {
        let (_d, e, app) = engine();
        assert!(learn(&e).ok);
        app.goto_view(0);
        let off = e.invoke("desktop_control", &json!({"op": "ui_connector_disable", "app": "Notes"}));
        assert!(off.ok && !store::find(&e.ctx.memory, "notes").unwrap().enabled, "{}", off.summary);
        let blocked = e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "open_settings"}));
        assert!(!blocked.ok && blocked.summary.contains("turned off"), "{}", blocked.summary);
        assert_eq!(app.view_title(), "Notes");
        let on = e.invoke("desktop_control", &json!({"op": "ui_connector_enable", "app": "Notes"}));
        assert!(on.ok);
        assert!(e.invoke("desktop_control", &json!({"op": "app_action", "app": "Notes", "action": "open_settings"})).ok);
        let actions = e.invoke("desktop_control", &json!({"op": "app_actions", "app": "Notes"}));
        assert!(actions.ok && actions.summary.contains("open_settings"), "{}", actions.summary);
    }

    #[test]
    fn removing_a_connector_needs_the_local_confirmation() {
        let (_d, e, _app) = engine();
        assert!(learn(&e).ok);
        let ask = e.invoke("desktop_control", &json!({"op": "ui_connector_remove", "app": "Notes"}));
        assert!(ask.needs_confirmation, "{}", ask.summary);
        assert!(store::find(&e.ctx.memory, "notes").is_some(), "still there until the card is approved");
        let pending = e.ctx.gate.pending().unwrap();
        let ticket = e.ctx.gate.confirm_local(&pending.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        assert!(store::find(&e.ctx.memory, "notes").is_none());
        assert!(!e.invoke("desktop_control", &json!({"op": "ui_connector_remove", "app": "Notes"})).ok);
    }

    #[test]
    fn learn_phrases_route_to_the_confirmation_card() {
        let (_d, e, _app) = engine();
        for phrase in ["learn notes", "make a UI connector for notes"] {
            let intent = crate::intent::parse(phrase, &crate::intent::IntentContext::default());
            let crate::intent::Intent::Capability { id, args } = intent else { panic!("{phrase}: not a capability") };
            assert_eq!(id, "desktop_control");
            assert_eq!(args["op"], "ui_connector_build");
            let out = e.invoke(id, &args);
            assert!(out.needs_confirmation, "{phrase}: {}", out.summary);
        }
    }
}

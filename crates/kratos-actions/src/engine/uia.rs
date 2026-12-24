//! `desktop_control` ops `ui_snapshot` and `ui_act`: UI Automation grounding.
//!
//! `ui_snapshot` walks the target window once (backend cache request),
//! compacts it to ≤ ~150 numbered elements and keeps it so `ui_act {id}`
//! can act without another walk. `ui_act {name}` resolves in this order:
//!
//! 1. the per-app UI map (Cerebro key/value, survives restarts): one
//!    provider-side search, no tree walk;
//! 2. the last snapshot when it is still fresh (same window, no structure
//!    WinEvent since the walk);
//! 3. a new walk.
//!
//! Every action probes the element first (live name and state), applies the
//! local-confirmation gate to destructive controls (Delete, Send, Pay, Buy,
//! Uninstall, Format …) on the *live* name, performs it through a control
//! pattern (no mouse) or falls back to SendInput at the element's centre
//! behind the ghost cursor's lead, then verifies locally with probes for at
//! most 300 ms. The user's stop words are honoured between every step.

use super::desktop::run_action_for;
use super::{Args, CapabilityEngine};
use crate::uia::{
    center, compact, destructive_label, ranked_matches, render, resolve, ActReply, ElementRequest, Locator, MapKey, Probe, SnapshotRequest,
    UiAction, UiMap, UiSnapshot, UiWindow, Verdict, Verifier, DEFAULT_MAX_ITEMS, MATCH_THRESHOLD, MAX_RAW_ELEMENTS,
};
use kratos_core::{Action, Button, CapabilityOutcome, KratosError, KratosEvent, OverlayShape, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Gap between verification probes.
const PROBE_EVERY: Duration = Duration::from_millis(25);
/// Longest text `ui_act` types or sets.
const MAX_TEXT_CHARS: usize = 10_000;
/// Two matches closer than this are the same answer: ask which one.
const AMBIGUOUS_GAP: f32 = 0.05;
/// A shown step waits this long for "do it".
const SHOWN_TTL: Duration = Duration::from_secs(300);

/// A step marked on screen ("show-then-do") that waits for "do it". Only
/// its name is kept: "do it" finds the element again in the live UI.
#[derive(Debug, Clone)]
pub(crate) struct Shown {
    name: String,
    action: UiAction,
    text: Option<String>,
    app: String,
    /// The window it was shown in: "do it" acts only there.
    window: UiWindow,
    /// For a toggle: the state the user wants (the opposite of what was shown).
    want_on: Option<bool>,
    at: Instant,
}

/// Engine-side UIA state: the last snapshot, loaded app maps, last focus.
#[derive(Default)]
pub(crate) struct UiaState {
    last: Mutex<Option<UiSnapshot>>,
    maps: Mutex<HashMap<String, UiMap>>,
    last_focus: Mutex<Option<[i32; 4]>>,
    shown: Mutex<Option<Shown>>,
}

/// The element an action targets and how it was found.
#[derive(Debug, Clone)]
struct Target {
    window: UiWindow,
    seq: Option<u64>,
    index: Option<u32>,
    locator: Locator,
    name: String,
    via: &'static str,
}

impl Target {
    fn request(&self) -> ElementRequest {
        ElementRequest { hwnd: self.window.hwnd, seq: self.seq, index: self.index, locator: self.locator.clone(), action: None, text: None }
    }
}

fn app_label(window: &UiWindow) -> String {
    let process = window.process.trim_end_matches(".exe").trim_end_matches(".EXE");
    if process.is_empty() {
        crate::host::truncate(&window.title, 40)
    } else {
        process.to_string()
    }
}

/// Stop words bump the guard's stop generation; the hard stop latches the gate.
fn check_stop(e: &CapabilityEngine, generation: u64, step: &str) -> Result<()> {
    if e.guard.stop_generation() != generation || e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped {
        return Err(KratosError::Denied(format!("stopped by the user before {step}")));
    }
    Ok(())
}

impl UiaState {
    fn store(&self, snap: UiSnapshot) {
        if let Ok(mut last) = self.last.lock() {
            *last = Some(snap);
        }
    }

    fn last(&self) -> Option<UiSnapshot> {
        self.last.lock().ok().and_then(|l| l.clone())
    }

    /// A step is marked on screen and still waiting for "do it".
    pub(crate) fn has_shown(&self) -> bool {
        self.shown.lock().map(|s| s.as_ref().is_some_and(|s| s.at.elapsed() < SHOWN_TTL)).unwrap_or(false)
    }

    fn take_shown(&self) -> Option<Shown> {
        self.shown.lock().ok().and_then(|mut s| s.take()).filter(|s| s.at.elapsed() < SHOWN_TTL)
    }

    /// Stop or a new directive: forget the marked step.
    pub(crate) fn clear_shown(&self) -> bool {
        self.shown.lock().map(|mut s| s.take().is_some()).unwrap_or(false)
    }
}

fn parse_ui_action(a: &Args) -> Result<UiAction> {
    match a.any_str(&["do", "verb", "ui_action", "act"]).or_else(|| a.0.get("action").and_then(Value::as_str).map(str::to_string)) {
        Some(raw) => UiAction::parse(&raw).ok_or_else(|| {
            KratosError::Denied(format!(
                "unknown UI action `{raw}` ({})",
                UiAction::ALL.iter().map(|a| a.as_str()).collect::<Vec<_>>().join(", ")
            ))
        }),
        None => Ok(UiAction::Click),
    }
}

/// `desktop_control ui_show {id | name, action?, text?, label?}`: find the
/// element, mark it on screen with a labelled frame and wait for "do it".
pub(crate) fn ui_show(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let action = parse_ui_action(a)?;
    let text = a.raw_str("text").or_else(|| a.raw_str("value"));
    if action.needs_text() && text.is_none() {
        return Err(KratosError::Denied(format!("`text` is required for {}", action.as_str())));
    }
    let target = resolve_target(e, a, action)?;
    // two controls answer to the name: ask instead of guessing
    if a.u64("id").is_none() && target.via != "app map" {
        if let (Some(snap), Some(asked)) = (e.uia.last(), a.any_str(&["name", "element", "target", "query"])) {
            let ranked = ranked_matches(&snap, &asked, action, None);
            if let [first, second, ..] = ranked.as_slice() {
                if second.score >= MATCH_THRESHOLD && first.score - second.score < AMBIGUOUS_GAP {
                    let both: Vec<String> = ranked
                        .iter()
                        .take(3)
                        .filter(|r| r.score >= MATCH_THRESHOLD)
                        .map(|r| format!("{} {} \"{}\"", r.item.id, r.item.role, r.item.name))
                        .collect();
                    return Err(KratosError::Denied(format!(
                        "more than one control matches \"{asked}\": {}; which one (by id)?",
                        both.join("; ")
                    )));
                }
            }
        }
    }
    let (target, probe) = probe_target(e, a, action, target)?;
    let name = if probe.name.trim().is_empty() { target.name.clone() } else { probe.name.clone() };
    let rect = probe.rect;
    if rect[2] <= 0 || rect[3] <= 0 {
        return Err(KratosError::Denied(format!("\"{name}\" has no on-screen area to point at")));
    }
    let label =
        a.str("label").unwrap_or_else(|| format!("Next: {} \"{}\"", action.as_str().replace('_', " "), crate::host::truncate(&name, 32)));
    e.ctx.bus.emit(KratosEvent::Overlay {
        shapes: vec![OverlayShape::Box {
            x: rect[0],
            y: rect[1],
            width: rect[2],
            height: rect[3],
            label: Some(label.clone()),
            color: None,
        }],
    });
    let app = app_label(&target.window);
    if let Ok(mut s) = e.uia.shown.lock() {
        let want_on = (action == UiAction::Toggle).then(|| probe.toggle.is_some_and(|t| t == 0)).filter(|_| probe.toggle.is_some());
        *s = Some(Shown { name: name.clone(), action, text, app: app.clone(), window: target.window.clone(), want_on, at: Instant::now() });
    }
    Ok(CapabilityOutcome::with_data(
        format!("Marked \"{name}\" in {app}. Say \"do it\" and I will find it again and {} it.", action.as_str().replace('_', " ")),
        json!({ "element": name, "action": action.as_str(), "rect": rect, "label": label, "window": target.window.title }),
    ))
}

/// The element named `name` in the active window and its on-screen
/// `[x, y, w, h]`, found the same way `ui_show` finds it (for drawing on it).
pub(crate) fn locate(e: &CapabilityEngine, name: &str) -> Result<(String, [i32; 4])> {
    let args = json!({ "name": name });
    let a = Args(&args);
    let target = resolve_target(e, &a, UiAction::Click)?;
    let (target, probe) = probe_target(e, &a, UiAction::Click, target)?;
    let found = if probe.name.trim().is_empty() { target.name } else { probe.name };
    if probe.rect[2] <= 0 || probe.rect[3] <= 0 {
        return Err(KratosError::Denied(format!("\"{found}\" has no on-screen area to draw on")));
    }
    Ok((found, probe.rect))
}

/// `desktop_control do_it`: act on the shown step. The element is found
/// again by name in the live UI first (it may have moved or gone).
pub(crate) fn ui_do_shown(e: &CapabilityEngine, confirmed: bool) -> Result<CapabilityOutcome> {
    let shown = e.uia.take_shown().ok_or_else(|| KratosError::Denied("nothing is marked on screen to do; show a step first".into()))?;
    e.ctx.bus.emit(KratosEvent::Overlay { shapes: Vec::new() });
    // the same window, in front (or brought there), before anything else
    ensure_foreground(e, &shown.window)
        .map_err(|_| KratosError::Denied(format!("the {} window I marked is gone or hidden; show the step again", shown.app)))?;
    if let Some(want) = shown.want_on {
        let target = resolve_by_name(e, &shown.name, UiAction::Toggle, true)?;
        let probe = e.ctx.hooks.ui_probe(&target.request())?;
        if probe.exists && probe.toggle == Some(i32::from(want)) {
            let state = if want { "on" } else { "off" };
            return Ok(CapabilityOutcome::with_data(
                format!("\"{}\" is already {state}; I left it as it is.", shown.name),
                json!({ "element": shown.name, "unchanged": true, "state": state }),
            ));
        }
    }
    let args = json!({ "op": "ui_act", "name": shown.name, "action": shown.action.as_str(), "text": shown.text });
    let mut out = ui_act(e, &Args(&args), confirmed)
        .map_err(|err| KratosError::Denied(format!("I could not find \"{}\" in {} again: {err}", shown.name, shown.app)))?;
    if !out.needs_confirmation {
        out.summary = format!("Found \"{}\" again. {}", shown.name, out.summary);
    }
    Ok(out)
}

/// Run `f` on the app map stored under `key`, loading it from Cerebro on
/// first use and writing it back when `f` reports a change.
fn with_map<R>(e: &CapabilityEngine, key: &str, f: impl FnOnce(&mut UiMap) -> (R, bool)) -> R {
    let mut maps = match e.uia.maps.lock() {
        Ok(m) => m,
        Err(poisoned) => poisoned.into_inner(),
    };
    let map = maps.entry(key.to_string()).or_insert_with(|| {
        e.ctx.memory.kv_get(key).ok().flatten().and_then(|v| serde_json::from_value::<UiMap>(v).ok()).unwrap_or_default()
    });
    let (out, changed) = f(map);
    if changed {
        match serde_json::to_value(&*map) {
            Ok(v) => {
                if let Err(err) = e.ctx.memory.kv_set(key, &v) {
                    tracing::warn!("could not persist the UI map {key}: {err}");
                }
            }
            Err(err) => tracing::warn!("could not encode the UI map {key}: {err}"),
        }
    }
    out
}

/// `desktop_control ui_snapshot {max?}`.
pub(crate) fn ui_snapshot(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let started = Instant::now();
    let max = a.u64("max").or_else(|| a.u64("limit")).map(|m| m as usize).unwrap_or(DEFAULT_MAX_ITEMS).clamp(10, 300);
    let tree = e.ctx.hooks.ui_snapshot(&SnapshotRequest { hwnd: None, max_raw: MAX_RAW_ELEMENTS })?;
    // the UI was looked at: a repeated input is a decision again
    e.effects.observed();
    let snap = compact(&tree, max);
    let text = render(&snap);
    let key = MapKey::for_window(&snap.window).kv_key();
    with_map(e, &key, |m| (m.note_structure(snap.structure_gen), false));
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let summary = format!(
        "{} elements in \"{}\" ({}), read in {:.0} ms. Act with ui_act by id or name.",
        snap.items.len(),
        crate::host::truncate(&snap.window.title, 60),
        app_label(&snap.window),
        ms
    );
    let data = json!({
        "elements": text,
        "count": snap.items.len(),
        "total": snap.total,
        "truncated": tree.truncated,
        "seq": snap.seq,
        "window": { "title": snap.window.title, "process": snap.window.process },
        "walk_ms": (snap.walk_ms * 10.0).round() / 10.0,
        "ms": (ms * 10.0).round() / 10.0,
    });
    e.uia.store(snap);
    Ok(CapabilityOutcome::with_data(summary, data))
}

/// Resolve a spoken name to an element of the target window.
fn resolve_by_name(e: &CapabilityEngine, name: &str, action: UiAction, use_map: bool) -> Result<Target> {
    let target = e.ctx.hooks.ui_target()?;
    let key = MapKey::for_window(&target.window).kv_key();
    if use_map {
        let hit = with_map(e, &key, |m| (m.lookup(name).cloned(), false));
        if let Some(entry) = hit.filter(|h| h.locator.is_usable()) {
            return Ok(Target {
                window: target.window,
                seq: None,
                index: None,
                name: entry.locator.name.clone(),
                locator: entry.locator,
                via: "app map",
            });
        }
    }
    let last_focus = e.uia.last_focus.lock().ok().and_then(|f| *f);
    let fresh = e.uia.last().filter(|s| s.is_fresh(&target));
    let (snap, via) = match fresh {
        Some(s) => (s, "snapshot"),
        None => {
            let tree = e.ctx.hooks.ui_snapshot(&SnapshotRequest { hwnd: Some(target.window.hwnd), max_raw: MAX_RAW_ELEMENTS })?;
            let s = compact(&tree, 300);
            e.uia.store(s.clone());
            (s, "new snapshot")
        }
    };
    if let Some(r) = resolve(&snap, name, action, last_focus) {
        return Ok(Target {
            window: snap.window.clone(),
            seq: Some(snap.seq),
            index: Some(r.item.raw),
            locator: r.item.locator.clone(),
            name: r.item.name.clone(),
            via,
        });
    }
    let close: Vec<String> = ranked_matches(&snap, name, action, last_focus)
        .into_iter()
        .take(3)
        .filter(|r| r.score > MATCH_THRESHOLD / 2.0)
        .map(|r| format!("{} {} \"{}\"", r.item.id, r.item.role, r.item.name))
        .collect();
    Err(KratosError::Denied(if close.is_empty() {
        format!("nothing named \"{name}\" in \"{}\"; call ui_snapshot to see what is there", crate::host::truncate(&snap.window.title, 60))
    } else {
        format!("nothing named \"{name}\" clearly matches; closest: {}", close.join("; "))
    }))
}

/// The element named by `pin` (a confirmed ticket), `id` (last snapshot) or `name`.
fn resolve_target(e: &CapabilityEngine, a: &Args, action: UiAction) -> Result<Target> {
    if let Some(pin) = a.0.get("pin").filter(|p| p.is_object()) {
        let locator: Locator = serde_json::from_value(pin.get("locator").cloned().unwrap_or(Value::Null))
            .map_err(|err| KratosError::Denied(format!("`pin.locator` is invalid: {err}")))?;
        let window: UiWindow = serde_json::from_value(pin.get("window").cloned().unwrap_or(Value::Null))
            .map_err(|err| KratosError::Denied(format!("`pin.window` is invalid: {err}")))?;
        let name = pin.get("name").and_then(Value::as_str).unwrap_or(&locator.name).to_string();
        return Ok(Target { window, seq: None, index: None, locator, name, via: "confirmed target" });
    }
    if let Some(id) = a.u64("id") {
        let snap = e.uia.last().ok_or_else(|| KratosError::Denied("no UI snapshot yet: call ui_snapshot first, then act by id".into()))?;
        let item = snap.item(id as u32).ok_or_else(|| {
            KratosError::Denied(format!("id {id} is not in the last snapshot (1..={}); take a new ui_snapshot", snap.items.len()))
        })?;
        return Ok(Target {
            window: snap.window.clone(),
            seq: Some(snap.seq),
            index: Some(item.raw),
            locator: item.locator.clone(),
            name: item.name.clone(),
            via: "snapshot id",
        });
    }
    let name = a
        .any_str(&["name", "element", "target", "label", "query"])
        .ok_or_else(|| KratosError::Denied("pass `id` from ui_snapshot or the element's `name`".into()))?;
    resolve_by_name(e, &name, action, true)
}

/// Probe the target; a stale app-map entry is forgotten and the name resolved afresh.
fn probe_target(e: &CapabilityEngine, a: &Args, action: UiAction, mut target: Target) -> Result<(Target, Probe)> {
    let mut probe = e.ctx.hooks.ui_probe(&target.request())?;
    if !probe.exists && target.via == "app map" {
        let key = MapKey::for_window(&target.window).kv_key();
        let locator = target.locator.clone();
        with_map(e, &key, |m| {
            let n = m.invalidate(&locator);
            ((), n > 0)
        });
        let name = a.any_str(&["name", "element", "target", "label", "query"]).unwrap_or_else(|| target.name.clone());
        target = resolve_by_name(e, &name, action, false)?;
        probe = e.ctx.hooks.ui_probe(&target.request())?;
    }
    if !probe.exists {
        return Err(KratosError::Denied(format!(
            "\"{}\" is no longer in \"{}\"; take a new ui_snapshot",
            target.name,
            crate::host::truncate(&target.window.title, 60)
        )));
    }
    Ok((target, probe))
}

/// Bring the target window forward for keyboard input and check it worked.
fn ensure_foreground(e: &CapabilityEngine, window: &UiWindow) -> Result<()> {
    let is_front = |e: &CapabilityEngine| e.ctx.hooks.ui_target().map(|t| t.events.foreground_hwnd == window.hwnd).unwrap_or(false);
    if is_front(e) {
        return Ok(());
    }
    if !window.title.trim().is_empty() {
        let _ = e.ctx.hooks.window_control(&window.title, "focus", None);
    }
    if is_front(e) {
        Ok(())
    } else {
        Err(KratosError::Denied(format!(
            "\"{}\" is not in the foreground, so I did not type (the keys would land in another window)",
            crate::host::truncate(&window.title, 60)
        )))
    }
}

/// The SendInput fallback the backend asked for.
fn fallback(
    e: &CapabilityEngine,
    target: &Target,
    reply: &ActReply,
    before: &Probe,
    action: UiAction,
    text: Option<&str>,
    confirmed: bool,
) -> Result<String> {
    let rect = if reply.rect[2] > 0 && reply.rect[3] > 0 { reply.rect } else { before.rect };
    let (x, y) = center(&rect);
    let label = Some(target.name.as_str()).filter(|n| !n.is_empty());
    match reply.method.as_str() {
        "keyboard" => {
            let text = text.unwrap_or("");
            ensure_foreground(e, &target.window)?;
            if action == UiAction::SetValue {
                run_action_for(e, Action::Hotkey { keys: vec!["ctrl".into(), "a".into()] }, confirmed, label)?;
            }
            run_action_for(e, Action::Type { text: text.to_string() }, confirmed, label)?;
            Ok("keyboard".into())
        }
        "wheel" => {
            if rect[2] <= 0 || rect[3] <= 0 {
                return Err(KratosError::Denied(format!("\"{}\" has no on-screen area to scroll", target.name)));
            }
            let up = text.is_some_and(|t| t.trim().eq_ignore_ascii_case("up"));
            run_action_for(e, Action::Scroll { x, y, dx: 0, dy: if up { 360 } else { -360 } }, confirmed, label)?;
            Ok("wheel".into())
        }
        _ => {
            if rect[2] <= 0 || rect[3] <= 0 {
                return Err(KratosError::Denied(format!("\"{}\" has no on-screen area to click and no pattern for it", target.name)));
            }
            ensure_foreground(e, &target.window)?;
            run_action_for(e, Action::Click { x, y, button: Button::Left }, confirmed, label)?;
            if action.needs_text() {
                let text = text.unwrap_or("");
                if action == UiAction::SetValue {
                    run_action_for(e, Action::Hotkey { keys: vec!["ctrl".into(), "a".into()] }, confirmed, label)?;
                }
                run_action_for(e, Action::Type { text: text.to_string() }, confirmed, label)?;
            }
            Ok("pointer".into())
        }
    }
}

/// Probe until the verifier decides or its deadline passes.
fn verify(e: &CapabilityEngine, req: &ElementRequest, verifier: &Verifier, generation: u64) -> Result<Verdict> {
    let started = Instant::now();
    loop {
        let elapsed = started.elapsed();
        let probe = match e.ctx.hooks.ui_probe(req) {
            Ok(p) => p,
            Err(err) => {
                tracing::debug!("UIA verification probe failed: {err}");
                return Ok(Verdict::Unverified);
            }
        };
        let verdict = verifier.observe(elapsed, &probe);
        if verdict.is_final() {
            return Ok(verdict);
        }
        check_stop(e, generation, "verification")?;
        let left = verifier.deadline().saturating_sub(started.elapsed());
        std::thread::sleep(PROBE_EVERY.min(left));
    }
}

fn past_tense(action: UiAction) -> &'static str {
    match action {
        UiAction::Click => "Clicked",
        UiAction::Invoke => "Activated",
        UiAction::Type => "Typed into",
        UiAction::SetValue => "Filled",
        UiAction::Toggle => "Toggled",
        UiAction::Select => "Selected",
        UiAction::Expand => "Expanded",
        UiAction::Collapse => "Collapsed",
        UiAction::Scroll => "Scrolled",
        UiAction::Focus => "Focused",
    }
}

/// `desktop_control ui_act {id | name, action, text?}`.
pub(crate) fn ui_act(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let started = Instant::now();
    let generation = e.guard.stop_generation();
    e.guard.check_guide()?;
    let action = parse_ui_action(a)?;
    let text = a.raw_str("text").or_else(|| a.raw_str("value"));
    if action.needs_text() && text.is_none() {
        return Err(KratosError::Denied(format!("`text` is required for {}", action.as_str())));
    }
    if let Some(t) = &text {
        if t.chars().count() > MAX_TEXT_CHARS {
            return Err(KratosError::Denied(format!("that is {} characters; I enter at most {MAX_TEXT_CHARS}", t.chars().count())));
        }
    }
    // While a card is open nothing may press its controls but the user.
    if !confirmed && e.ctx.gate.pending().is_some() {
        return Err(KratosError::Denied(
            "UI actions are locked while a confirmation card is open; confirm or cancel it on the HUD first".into(),
        ));
    }
    check_stop(e, generation, "finding the element")?;
    let target = resolve_target(e, a, action)?;
    check_stop(e, generation, "acting")?;
    let (target, before) = probe_target(e, a, action, target)?;

    let live_name = if before.name.trim().is_empty() { target.name.clone() } else { before.name.clone() };
    if action.commits() {
        if let Some(reason) = destructive_label(&live_name).or_else(|| destructive_label(&target.name)) {
            let pinned = json!({
                "op": "ui_act",
                "action": action.as_str(),
                "text": text,
                "pin": { "window": target.window, "locator": target.locator, "name": live_name },
            });
            let summary = format!("{} \"{}\" in {}", action.as_str(), live_name, app_label(&target.window));
            if let Some(p) = e.confirm_always(confirmed, "desktop_control", &pinned, summary, reason) {
                return Ok(p);
            }
        }
    }
    if !before.enabled && action != UiAction::Focus {
        return Err(KratosError::Denied(format!("\"{live_name}\" is disabled right now")));
    }

    check_stop(e, generation, "acting")?;
    if matches!(action, UiAction::Click | UiAction::Invoke | UiAction::Toggle | UiAction::Select | UiAction::Expand | UiAction::Collapse) {
        e.auto_mark_rect(before.rect, &format!("{} {}", action.as_str(), crate::host::truncate(&live_name, 24)));
    }
    let req = target.request();
    let mut act_req = req.clone();
    act_req.action = Some(action);
    act_req.text = text.clone();
    let reply = e.ctx.hooks.ui_act(&act_req)?;
    let method = if reply.performed {
        reply.method.clone()
    } else {
        check_stop(e, generation, "the input fallback")?;
        fallback(e, &target, &reply, &before, action, text.as_deref(), confirmed)?
    };
    if let Ok(mut f) = e.uia.last_focus.lock() {
        *f = Some(before.rect);
    }

    let verifier = Verifier::new(action, text.as_deref(), before.clone());
    let verdict = verify(e, &req, &verifier, generation)?;
    let key = MapKey::for_window(&target.window).kv_key();
    let alias = a.any_str(&["name", "element", "target", "label", "query"]).unwrap_or_default();
    let now = kratos_core::unix_secs();
    match &verdict {
        Verdict::Failed(_) => {
            with_map(e, &key, |m| {
                let n = m.invalidate(&target.locator);
                ((), n > 0)
            });
        }
        _ if target.locator.is_usable() => with_map(e, &key, |m| {
            m.record(&alias, &target.locator, now);
            ((), true)
        }),
        _ => {}
    }

    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let (ok, verified, note) = match &verdict {
        Verdict::Verified(why) => (true, true, why.clone()),
        Verdict::Unverified => (true, false, "no visible change yet".to_string()),
        Verdict::Failed(why) => (false, false, why.clone()),
        Verdict::Pending => (true, false, "still settling".to_string()),
    };
    let verb = past_tense(action);
    let summary = if ok {
        format!("{verb} \"{live_name}\" in {} ({method}; {note}).", app_label(&target.window))
    } else {
        format!("{verb} \"{live_name}\" but it did not take: {note}.")
    };
    let data = json!({
        "action": action.as_str(),
        "element": { "role": before.role, "name": live_name },
        "method": method,
        "via": target.via,
        "verified": verified,
        "verification": note,
        "window": target.window.title,
        "ms": (ms * 10.0).round() / 10.0,
    });
    Ok(CapabilityOutcome { ok, summary, data, needs_confirmation: false })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::engine_with;
    use crate::host::PlatformHooks;
    use crate::uia::{pat, RawElement, RawTree, UiEvents, UiTarget};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    /// A mock UIA backend: a little mail window whose elements react to
    /// pattern actions, with WinEvent counters.
    struct UiMock {
        elements: Mutex<Vec<RawElement>>,
        calls: Mutex<Vec<String>>,
        structure: AtomicU64,
        change: AtomicU64,
        walks: AtomicU64,
        foreground: Mutex<i64>,
        acted: Mutex<Vec<Value>>,
    }

    fn el(index: u32, role: &str, name: &str, x: i32, patterns: u16) -> RawElement {
        RawElement { index, role: role.into(), name: name.into(), rect: [x, 40, 80, 24], enabled: true, patterns, ..RawElement::default() }
    }

    impl UiMock {
        fn new() -> Arc<Self> {
            let mut to = el(3, "edit", "To", 300, pat::VALUE);
            to.value = Some(String::new());
            let mut wrap = el(4, "checkbox", "Request receipt", 400, pat::TOGGLE);
            wrap.toggle = Some(0);
            Arc::new(Self {
                elements: Mutex::new(vec![
                    el(0, "window", "Mail", 0, 0),
                    el(1, "button", "Send", 100, pat::INVOKE),
                    el(2, "button", "Attach", 200, 0),
                    to,
                    wrap,
                    el(5, "button", "Discard draft", 500, pat::INVOKE),
                ]),
                calls: Mutex::new(Vec::new()),
                structure: AtomicU64::new(1),
                change: AtomicU64::new(1),
                walks: AtomicU64::new(0),
                foreground: Mutex::new(77),
                acted: Mutex::new(Vec::new()),
            })
        }

        fn window() -> crate::uia::UiWindow {
            crate::uia::UiWindow {
                hwnd: 77,
                pid: 9,
                process: "mail.exe".into(),
                class: "MailWnd".into(),
                title: "Inbox - Mail".into(),
                rect: [0, 0, 1000, 700],
            }
        }

        fn events(&self) -> UiEvents {
            UiEvents {
                hooked_pid: 9,
                structure_gen: self.structure.load(Ordering::SeqCst),
                change_gen: self.change.load(Ordering::SeqCst),
                foreground_gen: 1,
                foreground_hwnd: *self.foreground.lock().unwrap(),
            }
        }

        fn find(&self, req: &crate::uia::ElementRequest) -> Option<RawElement> {
            let els = self.elements.lock().unwrap();
            if let Some(i) = req.index {
                return els.iter().find(|e| e.index == i).cloned();
            }
            els.iter().filter(|e| req.locator.matches(e)).nth(req.locator.ordinal as usize).cloned()
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl PlatformHooks for UiMock {
        fn system_control(&self, op: &str, arg: &Value) -> kratos_core::Result<Value> {
            self.calls.lock().unwrap().push(op.to_string());
            match op {
                "ui_target" => Ok(serde_json::to_value(UiTarget { window: Self::window(), events: self.events() }).unwrap()),
                "ui_snapshot" => {
                    self.walks.fetch_add(1, Ordering::SeqCst);
                    let tree = RawTree {
                        seq: self.walks.load(Ordering::SeqCst),
                        window: Self::window(),
                        elements: self.elements.lock().unwrap().clone(),
                        structure_gen: self.structure.load(Ordering::SeqCst),
                        walk_ms: 4.0,
                        truncated: false,
                    };
                    Ok(serde_json::to_value(tree).unwrap())
                }
                "ui_probe" => {
                    let req: crate::uia::ElementRequest = serde_json::from_value(arg.clone()).unwrap();
                    let p = match self.find(&req) {
                        Some(e) => crate::uia::Probe {
                            exists: true,
                            name: e.name,
                            role: e.role,
                            enabled: e.enabled,
                            patterns: e.patterns,
                            value: e.value,
                            toggle: e.toggle,
                            rect: e.rect,
                            process_id: 9,
                            events: self.events(),
                            ..Default::default()
                        },
                        None => crate::uia::Probe { exists: false, events: self.events(), ..Default::default() },
                    };
                    Ok(serde_json::to_value(p).unwrap())
                }
                "ui_act" => {
                    let req: crate::uia::ElementRequest = serde_json::from_value(arg.clone()).unwrap();
                    self.acted.lock().unwrap().push(arg.clone());
                    let target = self.find(&req).expect("acting on a resolved element");
                    let action = req.action.unwrap();
                    let mut els = self.elements.lock().unwrap();
                    let live = els.iter_mut().find(|e| e.index == target.index).unwrap();
                    let rect = live.rect;
                    let reply = |performed: bool, method: &str| crate::uia::ActReply { performed, method: method.into(), rect };
                    let r = match action {
                        crate::uia::UiAction::SetValue if live.patterns & pat::VALUE != 0 => {
                            live.value = req.text.clone();
                            reply(true, "set_value")
                        }
                        crate::uia::UiAction::Toggle if live.patterns & pat::TOGGLE != 0 => {
                            live.toggle = Some(1 - live.toggle.unwrap_or(0));
                            reply(true, "toggle")
                        }
                        crate::uia::UiAction::Click | crate::uia::UiAction::Invoke if live.patterns & pat::INVOKE != 0 => {
                            self.change.fetch_add(1, Ordering::SeqCst);
                            reply(true, "invoke")
                        }
                        _ => reply(false, "pointer"),
                    };
                    Ok(serde_json::to_value(r).unwrap())
                }
                "act" => {
                    self.acted.lock().unwrap().push(arg.clone());
                    self.change.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "summary": "done" }))
                }
                "cursor" => Ok(json!({ "x": 0, "y": 0 })),
                other => Err(kratos_core::KratosError::NotConfigured(format!("mock has no {other}"))),
            }
        }
    }

    fn engine() -> (tempfile::TempDir, crate::engine::CapabilityEngine, Arc<UiMock>) {
        let mock = UiMock::new();
        let (dir, e) = engine_with(mock.clone());
        (dir, e, mock)
    }

    #[test]
    fn show_then_do_marks_the_element_and_finds_it_again_before_acting() {
        let mock = UiMock::new();
        let (_d, mut e) = engine_with(mock.clone());
        let (bus, rx) = kratos_core::EventBus::channel();
        e.ctx.bus = bus;
        assert!(!e.uia.has_shown());
        let shown = e.invoke("desktop_control", &json!({"op": "ui_show", "name": "attach"}));
        assert!(shown.ok, "{}", shown.summary);
        assert!(shown.summary.contains("do it"), "{}", shown.summary);
        let marks: Vec<_> = rx
            .try_iter()
            .filter_map(|ev| if let kratos_core::KratosEvent::Overlay { shapes } = ev { Some(shapes) } else { None })
            .collect();
        let [shapes] = marks.as_slice() else { panic!("one marks event: {marks:?}") };
        assert!(
            matches!(&shapes[0], kratos_core::OverlayShape::Box { x: 200, y: 40, width: 80, height: 24, label: Some(l), .. } if l.contains("Attach")),
            "{shapes:?}"
        );
        assert!(mock.acted.lock().unwrap().is_empty(), "showing never acts");
        assert!(e.uia.has_shown());
        // the button moves before "do it": the click goes where it is now
        mock.elements.lock().unwrap().iter_mut().find(|el| el.name == "Attach").unwrap().rect = [600, 300, 80, 24];
        mock.structure.fetch_add(1, Ordering::SeqCst);
        let done = e.invoke("desktop_control", &json!({"op": "do_it"}));
        assert!(done.ok, "{}", done.summary);
        assert!(done.summary.starts_with("Found \"Attach\" again"), "{}", done.summary);
        let clicks: Vec<Value> = mock.acted.lock().unwrap().iter().filter(|a| a["type"] == "click").cloned().collect();
        assert_eq!(clicks.len(), 1, "{clicks:?}");
        assert_eq!((clicks[0]["x"].as_i64(), clicks[0]["y"].as_i64()), (Some(640), Some(312)));
        assert!(rx.try_iter().any(|ev| matches!(ev, kratos_core::KratosEvent::Overlay { shapes } if shapes.is_empty())), "marks cleared");
        let again = e.invoke("desktop_control", &json!({"op": "do_it"}));
        assert!(!again.ok && again.summary.to_lowercase().contains("nothing is marked"), "{}", again.summary);
    }

    #[test]
    fn show_asks_when_two_controls_match_and_a_toggle_already_done_is_left_alone() {
        let mock = UiMock::new();
        mock.elements.lock().unwrap().push(el(6, "button", "Send", 700, pat::INVOKE));
        let (_d, e) = engine_with(mock.clone());
        let two = e.invoke("desktop_control", &json!({"op": "ui_show", "name": "send"}));
        assert!(!two.ok && two.summary.contains("which one"), "{}", two.summary);
        assert!(!e.uia.has_shown(), "nothing is marked when the target is ambiguous");

        let shown = e.invoke("desktop_control", &json!({"op": "ui_show", "name": "request receipt", "action": "toggle"}));
        assert!(shown.ok, "{}", shown.summary);
        // the user ticked it themselves before saying "do it"
        mock.elements.lock().unwrap().iter_mut().find(|el| el.name == "Request receipt").unwrap().toggle = Some(1);
        let done = e.invoke("desktop_control", &json!({"op": "do_it"}));
        assert!(done.ok && done.summary.contains("already on"), "{}", done.summary);
        assert!(mock.acted.lock().unwrap().is_empty(), "an on switch is not toggled off");

        assert!(e.invoke("desktop_control", &json!({"op": "ui_show", "name": "attach"})).ok);
        assert!(e.uia.clear_shown(), "stop forgets the marked step");
        assert!(!e.uia.has_shown());
    }

    #[test]
    fn do_it_refuses_when_the_marked_window_is_gone() {
        let mock = UiMock::new();
        let (_d, e) = engine_with(mock.clone());
        assert!(e.invoke("desktop_control", &json!({"op": "ui_show", "name": "attach"})).ok);
        *mock.foreground.lock().unwrap() = 5; // another app in front, and focusing fails
        let out = e.invoke("desktop_control", &json!({"op": "do_it"}));
        assert!(!out.ok && out.summary.contains("gone or hidden"), "{}", out.summary);
        assert!(mock.acted.lock().unwrap().is_empty());
    }

    #[test]
    fn go_ahead_phrases_are_exact() {
        for p in ["do it", "Kratos, do it.", "yes, go ahead", "OK do that", "proceed"] {
            assert!(crate::intent::is_go_ahead(p), "{p}");
        }
        for p in ["do it faster next time", "do it later", "go home", "what do I do"] {
            assert!(!crate::intent::is_go_ahead(p), "{p}");
        }
    }

    #[test]
    fn snapshot_lists_numbered_elements_for_the_model() {
        let (_d, e, _m) = engine();
        let out = e.invoke("desktop_control", &json!({"op": "ui_snapshot"}));
        assert!(out.ok, "{}", out.summary);
        let text = out.data["elements"].as_str().unwrap();
        assert!(text.contains("1 button \"Send\""), "{text}");
        assert!(text.contains("3 edit \"To\""), "{text}");
        assert!(text.contains("4 checkbox \"Request receipt\" [unchecked]"), "{text}");
        assert_eq!(out.data["count"], 5);
    }

    #[test]
    fn set_value_by_id_uses_the_pattern_and_reads_back() {
        let (_d, e, m) = engine();
        assert!(e.invoke("desktop_control", &json!({"op": "ui_snapshot"})).ok);
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "id": 3, "action": "set_value", "text": "ops@example.com"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["method"], "set_value");
        assert_eq!(out.data["verified"], true, "{}", out.data);
        assert_eq!(m.find_by_name("To").value.as_deref(), Some("ops@example.com"));
        assert!(!m.calls().contains(&"act".to_string()), "no mouse or keyboard input");
    }

    #[test]
    fn names_resolve_fuzzily_and_repeat_actions_skip_the_walk() {
        let (_d, e, m) = engine();
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "receipt", "action": "toggle"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["verification"], "now checked");
        assert_eq!(m.walks.load(Ordering::SeqCst), 1, "first use walks once");
        // a structure change makes the snapshot stale, but the app map still knows the element
        m.structure.fetch_add(1, Ordering::SeqCst);
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "receipt", "action": "toggle"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["via"], "app map");
        assert_eq!(m.walks.load(Ordering::SeqCst), 1, "the repeat resolves without a tree walk");
        let stored = e.ctx.memory.kv_keys(crate::uia::MAP_KV_PREFIX).unwrap();
        assert_eq!(stored, vec!["uia.map.mail.exe|MailWnd|mail".to_string()], "persisted in Cerebro's operational table");
    }

    #[test]
    fn a_stale_map_entry_is_forgotten_and_the_name_resolved_again() {
        let (_d, e, m) = engine();
        assert!(e.invoke("desktop_control", &json!({"op": "ui_act", "name": "To", "action": "set_value", "text": "a"})).ok);
        // the app relabels the field: the remembered locator ("To") no longer finds it
        m.elements.lock().unwrap()[3].name = "To:".into();
        m.structure.fetch_add(1, Ordering::SeqCst);
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "To", "action": "set_value", "text": "b"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["via"], "new snapshot");
        assert_eq!(m.find_by_name("To:").value.as_deref(), Some("b"));
    }

    #[test]
    fn controls_without_patterns_fall_back_to_a_click_at_their_centre() {
        let (_d, e, m) = engine();
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "attach"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["method"], "pointer");
        let acted = m.acted.lock().unwrap().clone();
        let click = acted.iter().find(|a| a["type"] == "click").expect("a SendInput click");
        assert_eq!((click["x"].as_i64(), click["y"].as_i64()), (Some(240), Some(52)));
    }

    #[test]
    fn destructive_controls_need_the_local_confirmation_and_then_run_exactly() {
        let (_d, e, m) = engine();
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "send"}));
        assert!(out.needs_confirmation, "{}", out.summary);
        assert!(!m.calls().contains(&"ui_act".to_string()), "nothing pressed before the confirmation");
        let pending = e.ctx.gate.pending().expect("a ticket");
        // while the card is open, the model cannot press anything
        let blocked = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "attach"}));
        assert!(!blocked.ok && blocked.summary.contains("confirmation card"), "{}", blocked.summary);
        let done = e.execute_ticket_action(&pending.action).unwrap();
        assert!(done.ok, "{}", done.summary);
        assert_eq!(done.data["via"], "confirmed target");
        assert!(m.calls().contains(&"ui_act".to_string()));
        let discard = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "discard draft"}));
        assert!(discard.needs_confirmation || discard.summary.contains("confirmation card"), "{}", discard.summary);
    }

    #[test]
    fn typing_needs_text_and_unknown_names_list_the_closest() {
        let (_d, e, _m) = engine();
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "id": 2}));
        assert!(!out.ok && out.summary.contains("ui_snapshot"), "{}", out.summary);
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "To", "action": "type"}));
        assert!(!out.ok && out.summary.contains("`text` is required"), "{}", out.summary);
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "zebra crossing"}));
        assert!(!out.ok && out.summary.to_lowercase().contains("nothing named"), "{}", out.summary);
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "send", "action": "teleport"}));
        assert!(!out.ok && out.summary.contains("Unknown UI action"), "{}", out.summary);
    }

    #[test]
    fn stop_words_cancel_between_steps() {
        let (_d, e, _m) = engine();
        let generation = e.guard.stop_generation();
        assert!(super::check_stop(&e, generation, "acting").is_ok());
        e.guard.stopped();
        let err = super::check_stop(&e, generation, "acting").unwrap_err();
        assert!(err.to_string().contains("stopped by the user before acting"), "{err}");
        e.ctx.gate.hard_stop();
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "name": "attach"}));
        assert!(!out.ok && out.summary.contains("Hard stop"), "{}", out.summary);
    }

    #[test]
    fn keyboard_typing_refuses_a_background_window() {
        let (_d, e, m) = engine();
        assert!(e.invoke("desktop_control", &json!({"op": "ui_snapshot"})).ok);
        *m.foreground.lock().unwrap() = 5;
        // "Attach" has no value pattern: set_value falls back to click + type, which needs the foreground
        let out = e.invoke("desktop_control", &json!({"op": "ui_act", "id": 2, "action": "set_value", "text": "x"}));
        assert!(!out.ok && out.summary.contains("not in the foreground"), "{}", out.summary);
        assert!(!m.acted.lock().unwrap().iter().any(|a| a["type"] == "type"), "no keys sent");
    }

    impl UiMock {
        fn find_by_name(&self, name: &str) -> RawElement {
            self.elements.lock().unwrap().iter().find(|e| e.name == name).cloned().unwrap()
        }
    }
}

//! Running pack actions through the capability engine.
//!
//! Launches, deep links and shell targets become nested `open_app` /
//! `browser_control` calls, so the launch guard and the confirmation gate
//! apply exactly as for any other launch. Keyboard shortcuts and typed text
//! go to one specific window: the target app's window is brought to the
//! front, the foreground is checked again immediately before every chord,
//! and if it is not the right app nothing is sent. Shell chords (`global`
//! apps) act on whatever is in front — or, when the KRATOS HUD itself has
//! focus, on the window right behind it.

use super::{fill, pack, AppAction, AppProfile, Kind, Step, BROWSER_EXES};
use crate::engine::{outcome, run_action_for, Args, CapabilityEngine};
use kratos_core::{Action, CapabilityOutcome, KratosError, Result, WindowInfo};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long to wait for a window to come to the front after asking.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(900);
/// Pause between the chords of a key sequence.
const CHORD_GAP: Duration = Duration::from_millis(40);
/// How long an app launched for an input action gets to show its window.
const LAUNCH_WINDOW_TIMEOUT: Duration = Duration::from_secs(8);

fn exe_stem(name: &str) -> String {
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let lower = file.trim().to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

fn is_own(w: &WindowInfo) -> bool {
    exe_stem(&w.app) == "kratos"
}

fn same_app(a: &WindowInfo, b: &WindowInfo) -> bool {
    !is_browser(a) && !a.app.is_empty() && exe_stem(&a.app) == exe_stem(&b.app)
}

fn is_browser(w: &WindowInfo) -> bool {
    let stem = exe_stem(&w.app);
    BROWSER_EXES.iter().any(|b| exe_stem(b) == stem)
}

fn usable(w: &WindowInfo) -> bool {
    let t = w.title.trim();
    !t.is_empty() && t != "Program Manager"
}

/// Does `w` belong to `app`? Sites must be a browser window whose title
/// carries one of the site's markers; apps match on process image and, when
/// given, a title marker too.
pub fn window_matches(app: &AppProfile, w: &WindowInfo) -> bool {
    if !usable(w) || is_own(w) {
        return false;
    }
    let lower_title = w.title.to_lowercase();
    let title_ok = app.title.is_empty() || app.title.iter().any(|t| lower_title.contains(&t.to_lowercase()));
    if app.kind == Kind::Site {
        return !app.title.is_empty() && title_ok && is_browser(w);
    }
    if !app.has_window_matcher() {
        return false;
    }
    let stem = exe_stem(&w.app);
    let exe_ok = app.exe.is_empty() || app.exe.iter().any(|x| exe_stem(x) == stem);
    exe_ok && title_ok
}

/// Where an input action goes.
#[derive(Debug, Clone)]
pub enum Target<'a> {
    /// A specific window of `app`.
    Window { app: &'a AppProfile, window: WindowInfo },
    /// Whatever is in front; `behind_hud` is the window to focus first when
    /// the KRATOS HUD itself has focus.
    Global { app: &'a AppProfile, behind_hud: Option<WindowInfo> },
}

impl Target<'_> {
    pub fn app(&self) -> &AppProfile {
        match self {
            Target::Window { app, .. } | Target::Global { app, .. } => app,
        }
    }
}

/// Pick the app and window for an input action. `explicit`: the user named
/// the app, so a background window of it may be brought forward. Otherwise
/// only the window in front decides (no keys ever land in a background app
/// the user did not name). `pinned`: the exact window a confirmation named.
pub fn pick_target<'a>(
    candidates: &[&'a AppProfile],
    windows: &[WindowInfo],
    explicit: bool,
    pinned: Option<&str>,
) -> std::result::Result<Target<'a>, String> {
    let names = || candidates.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
    if let Some(title) = pinned {
        for app in candidates {
            if let Some(w) = windows.iter().find(|w| w.title == title && window_matches(app, w)) {
                return Ok(Target::Window { app, window: w.clone() });
            }
        }
        return Err(format!("the window \"{title}\" you confirmed is gone; nothing was sent"));
    }
    let focused = windows.iter().find(|w| w.focused);
    let hud_in_front = focused.is_some_and(is_own);
    let front = if hud_in_front { windows.iter().find(|w| usable(w) && !is_own(w)) } else { focused };
    if let Some(front) = front {
        // the most specific profile wins (a YouTube tab before the browser)
        let mut ranked: Vec<&&AppProfile> = candidates.iter().filter(|a| !a.global && window_matches(a, front)).collect();
        ranked.sort_by_key(|a| if a.kind == Kind::Site { 0 } else { 1 });
        if let Some(app) = ranked.first() {
            return Ok(Target::Window { app, window: front.clone() });
        }
    }
    if let Some(app) = candidates.iter().find(|a| a.global) {
        return Ok(Target::Global { app, behind_hud: if hud_in_front { front.cloned() } else { None } });
    }
    if explicit {
        for w in windows {
            if let Some(app) = candidates.iter().find(|a| window_matches(a, w)) {
                return Ok(Target::Window { app, window: w.clone() });
            }
        }
        return Err(format!("{} has no open window", names()));
    }
    Err(format!("none of {} is in front; say which app (for example \"{} in {}\")", names(), "new tab", candidates[0].name))
}

/// Key actions for a step (one per chord) or the typed text.
pub fn input_actions(step: &Step, params: &BTreeMap<String, String>) -> std::result::Result<Vec<Action>, String> {
    match step {
        Step::Keys(seq) => Ok(seq
            .iter()
            .map(|chord| match chord.as_slice() {
                [one] => Action::Key { key: one.clone() },
                many => Action::Hotkey { keys: many.to_vec() },
            })
            .collect()),
        Step::Text(t) => Ok(vec![Action::Type { text: fill(t, params, false)? }]),
        other => Err(format!("{} is not an input step", other.kind())),
    }
}

fn active(e: &CapabilityEngine) -> Option<WindowInfo> {
    e.ctx.hooks.active_window().ok().flatten()
}

/// The windows, front to back, with the one that has the keyboard first when
/// the plain list leaves it out: KRATOS itself, or a dialog of an app.
fn windows_now(e: &CapabilityEngine) -> Result<Vec<WindowInfo>> {
    let mut windows = e.ctx.hooks.list_windows()?;
    if !windows.iter().any(|w| w.focused) {
        if let Some(front) = active(e) {
            windows.insert(0, front);
        }
    }
    Ok(windows)
}

/// Bring `window` to the front and wait until it really is.
fn bring_to_front(e: &CapabilityEngine, window: &WindowInfo, still_ok: impl Fn(&WindowInfo) -> bool) -> Result<()> {
    if window.focused {
        return Ok(());
    }
    e.ctx.hooks.window_control(&window.title, "focus", None)?;
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    loop {
        // asking for a window with an open dialog brings up that dialog, which the list leaves out
        let dialog = |w: &WindowInfo| {
            same_app(w, window) && !e.ctx.hooks.list_windows().is_ok_and(|all| all.iter().any(|x| x.focused || x.title == w.title))
        };
        if active(e).is_some_and(|w| still_ok(&w) && (w.title == window.title || dialog(&w))) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(KratosError::Denied(format!(
                "I could not bring \"{}\" to the front, so nothing was sent (no other app received the keys)",
                crate::host::truncate(&window.title, 60)
            )));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Where the input went, or the card that has to be answered first.
type Sent = std::result::Result<String, CapabilityOutcome>;

/// Send input to the chosen target with a foreground check before each action.
fn send(e: &CapabilityEngine, target: &Target<'_>, actions: Vec<Action>, confirmed: bool, label: &str) -> Result<Sent> {
    let app = target.app();
    match target {
        Target::Window { window, .. } => bring_to_front(e, window, |w| window_matches(app, w))?,
        Target::Global { behind_hud: Some(window), .. } => bring_to_front(e, window, |w| !is_own(w))?,
        Target::Global { .. } => {}
    }
    let count = actions.len();
    for (i, action) in actions.into_iter().enumerate() {
        if i > 0 {
            std::thread::sleep(CHORD_GAP);
        }
        if let Target::Window { .. } = target {
            if !active(e).is_some_and(|w| window_matches(app, &w)) {
                return Err(KratosError::Denied(format!(
                    "{} is no longer in front; stopped before sending input ({i} of {count} sent)",
                    app.name
                )));
            }
        }
        let out = run_action_for(e, action, confirmed, Some(label))?;
        if out.needs_confirmation {
            return Ok(Err(out));
        }
        if !out.ok {
            return Err(KratosError::Denied(out.summary));
        }
    }
    Ok(Ok(match target {
        Target::Window { window, .. } => crate::host::truncate(&window.title, 60),
        Target::Global { .. } => "the front window".to_string(),
    }))
}

/// Wait until `app` has a window (skills' `wait_window`, launch-then-type).
pub fn wait_for_window(e: &CapabilityEngine, app: &str, timeout: Duration, stops: u64) -> Result<WindowInfo> {
    let profile = pack().app(app).ok_or_else(|| KratosError::Denied(format!("no app `{app}` in the pack")))?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(w) = e.ctx.hooks.list_windows()?.into_iter().find(|w| window_matches(profile, w)) {
            return Ok(w);
        }
        if e.guard.stop_generation() != stops {
            return Err(KratosError::Denied("stopped".into()));
        }
        if Instant::now() >= deadline {
            return Err(KratosError::Denied(format!("{} did not show a window within {:.0} s", profile.name, timeout.as_secs_f32())));
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn params_of(a: &Args) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // Gemini sends free-form objects JSON-encoded
    let decoded = match a.0.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        other => other.cloned(),
    };
    if let Some(Value::Object(map)) = &decoded {
        for (k, v) in map {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Null => continue,
                other => other.to_string(),
            };
            out.insert(k.to_lowercase(), text);
        }
    }
    for key in ["q", "query"] {
        if let Some(v) = a.0.get(key).and_then(Value::as_str) {
            out.entry("q".to_string()).or_insert_with(|| v.to_string());
        }
    }
    out
}

fn launch(e: &CapabilityEngine, targets: &[String], args: &[String]) -> CapabilityOutcome {
    let mut last = CapabilityOutcome::error("the app has no launch target");
    for t in targets {
        let target = if t.starts_with('%') { crate::host::expand_env(t) } else { t.clone() };
        let out = e.invoke("open_app", &json!({ "op": "open", "app": target, "args": args }));
        let blocked = out.data.get("error").and_then(Value::as_str) == Some("blocked_repeat");
        if out.ok || out.needs_confirmation || blocked {
            return out;
        }
        last = out;
    }
    last
}

fn open_url(e: &CapabilityEngine, url: &str, browser: Option<&str>) -> CapabilityOutcome {
    match browser.filter(|b| !b.trim().is_empty()) {
        Some(b) => {
            let exe = pack().app(b).and_then(|p| p.launch.first().cloned()).unwrap_or_else(|| b.to_string());
            e.invoke("open_app", &json!({ "op": "open", "app": exe, "args": [url] }))
        }
        None => e.invoke("browser_control", &json!({ "op": "open", "url": url })),
    }
}

/// Run a non-input step (launch, deep link, shell target, program).
fn run_open_step(e: &CapabilityEngine, step: &Step, params: &BTreeMap<String, String>, browser: Option<&str>) -> Result<CapabilityOutcome> {
    Ok(match step {
        Step::Launch { targets, args } => launch(e, targets, args),
        Step::Url(t) => open_url(e, &fill(t, params, true).map_err(KratosError::Denied)?, browser),
        Step::Uri(t) => {
            let target = if t.starts_with('%') {
                crate::host::expand_env(t)
            } else if t.to_ascii_lowercase().starts_with("shell:") {
                t.clone()
            } else {
                fill(t, params, true).map_err(KratosError::Denied)?
            };
            e.invoke("open_app", &json!({ "op": "open", "app": target }))
        }
        Step::Run { program, args } => e.invoke("open_app", &json!({ "op": "open", "app": program, "args": args })),
        Step::Keys(_) | Step::Text(_) => return Err(KratosError::Denied("internal: input step routed as a launch".into())),
    })
}

fn wrap(app: &AppProfile, act: &AppAction, out: CapabilityOutcome) -> Result<CapabilityOutcome> {
    if !out.ok || out.needs_confirmation {
        return Ok(out);
    }
    let summary = if act.id == "open" { format!("{} is coming up.", app.name) } else { format!("{}: {}.", app.name, act.label) };
    outcome(summary, json!({ "app": app.id, "action": act.id, "via": act.step.kind(), "result": out.summary, "data": out.data }))
}

/// `desktop_control` op `app_action`: run one pack action.
pub fn app_action(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let p = pack();
    let started = Instant::now();
    let app_name = a.any_str(&["app", "site", "application"]);
    let action_name = a.any_str(&["action", "action_id"]).unwrap_or_else(|| "open".to_string());
    let mut params = params_of(a);
    let browser = params.remove("browser");
    let explicit = app_name.is_some();
    // apps the pack does not cover (or covers without this action) may have a learned UI connector
    if let Some(out) = crate::engine::uiconn::try_learned(e, a, confirmed, app_name.as_deref(), &action_name) {
        return out;
    }
    let candidates: Vec<&AppProfile> = match &app_name {
        Some(n) => vec![p.app(n).ok_or_else(|| {
            KratosError::Denied(format!(
                "no app called \"{n}\" in the app pack; app_list_actions lists them, or use open_app for anything installed"
            ))
        })?],
        None => {
            let c = p.apps_with(&action_name);
            if c.is_empty() {
                return Err(KratosError::Denied(format!("no app has an action `{action_name}`; name the app")));
            }
            c
        }
    };
    // resolve the action of each candidate
    let resolved: Vec<(&AppProfile, &AppAction)> =
        candidates.iter().filter_map(|app| app.find_action(&action_name).map(|x| (*app, x))).collect();
    let Some(&(first_app, first_act)) = resolved.first() else {
        let app = candidates[0];
        let ids: Vec<&str> = app.actions.iter().map(|x| x.id.as_str()).take(60).collect();
        return Err(KratosError::Denied(format!("{} has no action `{action_name}`. Its actions: {}", app.name, ids.join(", "))));
    };

    if !first_act.step.is_input() {
        if resolved.len() > 1 {
            let apps: Vec<&str> = resolved.iter().map(|(a, _)| a.id.as_str()).collect();
            return Err(KratosError::Denied(format!("`{action_name}` exists in {}; name the app", apps.join(", "))));
        }
        let (app, act) = (first_app, first_act);
        if let Some(reason) = &act.confirm {
            if let Some(pending) = e.confirm_always(
                confirmed,
                "desktop_control",
                a.0,
                format!("{}: {} ({})", app.name, act.label, act.step.describe()),
                reason.clone(),
            ) {
                return Ok(pending);
            }
        }
        let out = run_open_step(e, &act.step, &params, browser.as_deref())?;
        let mut result = wrap(app, act, out)?;
        if let Value::Object(map) = &mut result.data {
            map.insert("ms".into(), json!((started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0));
        }
        return Ok(result);
    }

    // input step: find the window (launching a named app if it has none)
    let input_apps: Vec<&AppProfile> = resolved.iter().filter(|(_, x)| x.step.is_input()).map(|(a, _)| *a).collect();
    let pinned = if confirmed { a.str("_window") } else { None };
    let mut windows = windows_now(e)?;
    let mut target = pick_target(&input_apps, &windows, explicit, pinned.as_deref());
    if target.is_err()
        && explicit
        && pinned.is_none()
        && matches!(first_app.kind, Kind::Desktop | Kind::Store | Kind::System)
        && !first_app.global
    {
        if let Some(open) = first_app.action("open") {
            let out = run_open_step(e, &open.step, &BTreeMap::new(), None)?;
            if !out.ok {
                return Ok(out);
            }
            let w = wait_for_window(e, &first_app.id, LAUNCH_WINDOW_TIMEOUT, e.guard.stop_generation())?;
            windows = vec![WindowInfo { focused: w.focused, ..w }];
            target = pick_target(&input_apps, &windows, true, None);
        }
    }
    let target = target.map_err(KratosError::Denied)?;
    let app = target.app();
    let act = resolved.iter().find(|(x, _)| x.id == app.id).map(|(_, act)| *act).unwrap_or(first_act);
    let actions = input_actions(&act.step, &params).map_err(KratosError::Denied)?;
    if let Some(reason) = &act.confirm {
        let mut args = a.0.clone();
        if let (Value::Object(map), Target::Window { window, .. }) = (&mut args, &target) {
            map.insert("app".into(), json!(app.id));
            map.insert("_window".into(), json!(window.title));
        }
        let place = match &target {
            Target::Window { window, .. } => format!(" in \"{}\"", crate::host::truncate(&window.title, 60)),
            Target::Global { .. } => String::new(),
        };
        if let Some(pending) = e.confirm_always(
            confirmed,
            "desktop_control",
            &args,
            format!("{}: {} ({}){place}", app.name, act.label, act.step.describe()),
            reason.clone(),
        ) {
            return Ok(pending);
        }
    }
    let label = act.label.clone();
    let place = match send(e, &target, actions, confirmed, &label)? {
        Ok(place) => place,
        Err(card) => return Ok(card),
    };
    outcome(
        format!("{}: {}.", app.name, act.label),
        json!({
            "app": app.id,
            "action": act.id,
            "via": act.step.kind(),
            "input": act.step.describe(),
            "window": place,
            "ms": (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0,
        }),
    )
}

/// `desktop_control` op `app_type`: type text into a named app's window.
pub fn app_type(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let name = a.req("app")?;
    let text = a.raw_str("text").ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
    let app = pack().app(&name).ok_or_else(|| KratosError::Denied(format!("no app called \"{name}\" in the app pack")))?;
    let windows = windows_now(e)?;
    let target = pick_target(&[app], &windows, true, None).map_err(KratosError::Denied)?;
    let place = match send(e, &target, vec![Action::Type { text: text.clone() }], confirmed, "typing")? {
        Ok(place) => place,
        Err(card) => return Ok(card),
    };
    outcome(format!("Typed {} characters into {}.", text.chars().count(), app.name), json!({ "app": app.id, "window": place }))
}

/// `desktop_control` op `app_actions`: what the pack knows.
pub fn list_actions(a: &Args) -> Result<CapabilityOutcome> {
    let p = pack();
    if let Some(name) = a.any_str(&["app", "site"]) {
        let app = p.app(&name).ok_or_else(|| KratosError::Denied(format!("no app called \"{name}\" in the app pack")))?;
        let rows: Vec<Value> = app
            .actions
            .iter()
            .map(|x| {
                let params: Vec<String> =
                    x.step.params().into_iter().map(|p| if p.required { p.name } else { format!("{}?", p.name) }).collect();
                json!({ "id": x.id, "label": x.label, "kind": x.step.kind(), "params": params, "confirm": x.confirm.is_some() })
            })
            .collect();
        let ids: Vec<String> = app
            .actions
            .iter()
            .map(|x| {
                let ps: Vec<String> = x.step.params().into_iter().map(|p| p.name).collect();
                if ps.is_empty() {
                    x.id.clone()
                } else {
                    format!("{}({})", x.id, ps.join(","))
                }
            })
            .collect();
        return outcome(
            format!("{} ({}) — {} actions: {}", app.name, app.kind.label(), app.actions.len(), ids.join(", ")),
            json!({ "app": app.id, "name": app.name, "kind": app.kind, "actions": rows }),
        );
    }
    if let Some(q) = a.any_str(&["query", "q", "search"]) {
        let q = super::norm_phrase(&q);
        let mut hits = Vec::new();
        for app in &p.apps {
            let app_hit = app.aliases.iter().any(|al| al.contains(&q)) || app.name.to_lowercase().contains(&q);
            for x in &app.actions {
                if app_hit && x.id == "open" || x.label.to_lowercase().contains(&q) || x.say.iter().any(|s| s.contains(&q)) {
                    hits.push(json!({ "app": app.id, "action": x.id, "label": x.label }));
                }
            }
        }
        hits.truncate(40);
        let lines: Vec<String> =
            hits.iter().map(|h| format!("{}.{}", h["app"].as_str().unwrap_or(""), h["action"].as_str().unwrap_or(""))).collect();
        return outcome(format!("{} match(es) for \"{q}\": {}", hits.len(), lines.join(", ")), json!(hits));
    }
    let mut by_kind: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for app in &p.apps {
        by_kind.entry(app.kind.label()).or_default().push(app.id.as_str());
    }
    let s = p.stats();
    let parts: Vec<String> = by_kind.iter().map(|(k, ids)| format!("{k}: {}", ids.join(", "))).collect();
    outcome(format!("{} apps, {} actions. {}", s.apps, s.actions, parts.join(" | ")), json!({ "stats": s, "apps": by_kind }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::Rect;

    fn win(title: &str, app: &str, focused: bool) -> WindowInfo {
        WindowInfo { title: title.into(), app: app.into(), rect: Rect { x: 0, y: 0, width: 800, height: 600 }, focused }
    }

    fn app(id: &str) -> &'static AppProfile {
        pack().app(id).unwrap()
    }

    #[test]
    fn windows_match_by_exe_title_and_browser() {
        let yt = win("lofi beats - YouTube - Google Chrome", "chrome.exe", true);
        assert!(window_matches(app("youtube"), &yt));
        assert!(window_matches(app("chrome"), &yt));
        assert!(!window_matches(app("edge"), &yt));
        assert!(!window_matches(app("youtube"), &win("YouTube notes.txt - Notepad", "Notepad.exe", true)), "a site lives in a browser");
        assert!(window_matches(app("calculator"), &win("Calculator", "ApplicationFrameHost.exe", false)));
        assert!(!window_matches(app("calculator"), &win("Settings", "ApplicationFrameHost.exe", false)));
        assert!(!window_matches(app("explorer"), &win("Program Manager", "explorer.exe", false)));
        assert!(!window_matches(app("chrome"), &win("KRATOS", "kratos.exe", true)));
        assert!(window_matches(app("vscode"), &win("main.rs - kratos - Visual Studio Code", "C:\\Users\\d\\Code.exe", false)));
    }

    #[test]
    fn foreground_guard_picks_the_front_app_and_never_a_background_one_unasked() {
        let chrome = app("chrome");
        let firefox = app("firefox");
        let terminal = app("terminal");
        let tabs = [chrome, firefox, terminal];
        let front_ff = [win("Mozilla Firefox", "firefox.exe", true), win("New Tab - Google Chrome", "chrome.exe", false)];
        match pick_target(&tabs, &front_ff, false, None).unwrap() {
            Target::Window { app, window } => {
                assert_eq!(app.id, "firefox");
                assert!(window.focused);
            }
            other => panic!("{other:?}"),
        }
        // nothing that can take the chord is in front: refuse, do not pick Chrome behind
        let front_notepad = [win("notes.txt - Notepad", "Notepad.exe", true), win("New Tab - Google Chrome", "chrome.exe", false)];
        assert!(pick_target(&tabs, &front_notepad, false, None).is_err());
        // but a named app may be brought forward
        match pick_target(&[chrome], &front_notepad, true, None).unwrap() {
            Target::Window { app, window } => {
                assert_eq!(app.id, "chrome");
                assert!(!window.focused);
            }
            other => panic!("{other:?}"),
        }
        // a YouTube tab beats the plain browser profile for the same window
        let yt = [win("song - YouTube - Google Chrome", "chrome.exe", true)];
        let fs = [app("chrome"), app("youtube")];
        assert_eq!(pick_target(&fs, &yt, false, None).unwrap().app().id, "youtube");
        // the HUD in front: act on the window behind it
        let hud = [win("KRATOS", "kratos.exe", true), win("notes.txt - Notepad", "Notepad.exe", false)];
        assert_eq!(pick_target(&[app("notepad")], &hud, false, None).unwrap().app().id, "notepad");
        match pick_target(&[app("windows")], &hud, false, None).unwrap() {
            Target::Global { behind_hud: Some(w), .. } => assert_eq!(w.title, "notes.txt - Notepad"),
            other => panic!("{other:?}"),
        }
        // a confirmed action goes only to the exact window it named
        assert!(pick_target(&[app("explorer")], &[win("Downloads", "explorer.exe", false)], true, Some("Documents")).is_err());
    }

    #[test]
    fn input_steps_become_key_and_type_actions() {
        let vs = app("vscode").action("keyboard_shortcuts").unwrap();
        let acts = input_actions(&vs.step, &BTreeMap::new()).unwrap();
        assert_eq!(
            acts,
            vec![Action::Hotkey { keys: vec!["ctrl".into(), "k".into()] }, Action::Hotkey { keys: vec!["ctrl".into(), "s".into()] }]
        );
        let yt = app("youtube").action("play_pause").unwrap();
        assert_eq!(input_actions(&yt.step, &BTreeMap::new()).unwrap(), vec![Action::Key { key: "k".into() }]);
        let calc = app("calculator").action("calculate").unwrap();
        let p: BTreeMap<String, String> = [("expr".to_string(), "12*5".to_string())].into();
        assert_eq!(input_actions(&calc.step, &p).unwrap(), vec![Action::Type { text: "12*5=".into() }]);
        assert!(input_actions(&calc.step, &BTreeMap::new()).is_err(), "missing expr");
    }
}

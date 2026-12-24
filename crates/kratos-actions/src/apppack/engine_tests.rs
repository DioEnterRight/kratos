//! App pack actions and skills end to end on the mock desktop backend.

use crate::engine::test_support::mock_engine;
use kratos_core::{Rect, WindowInfo};
use serde_json::{json, Value};
use std::sync::{Mutex, MutexGuard};

/// The skill registry is one per process: tests that use it take turns, and
/// each starts from the built-in skills, whatever is saved on this PC.
fn only_builtin_skills(e: &crate::engine::CapabilityEngine) -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    // a built-in skill has no file to delete, but asking moves the registry to this engine's folder
    assert!(!e.invoke("macro_protocol", &json!({"op": "skill_delete", "name": "work mode"})).ok);
    crate::apppack::skills::reload();
    turn
}

fn win(title: &str, app: &str, focused: bool) -> WindowInfo {
    WindowInfo { title: title.into(), app: app.into(), rect: Rect { x: 0, y: 0, width: 800, height: 600 }, focused }
}

/// Index of the first recorded call `op` whose argument satisfies `pred`.
fn position(calls: &[(String, Value)], op: &str, pred: impl Fn(&Value) -> bool) -> Option<usize> {
    calls.iter().position(|(o, v)| o == op && pred(v))
}

#[test]
fn a_named_app_is_focused_and_verified_before_its_shortcut() {
    let (_d, e, m) = mock_engine();
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "spotify", "action": "next_track"}));
    assert!(out.ok, "{}", out.summary);
    let calls = m.calls();
    let focus =
        position(&calls, "window_control", |v| v["operation"] == "focus" && v["title"] == "Spotify Premium").expect("focused Spotify");
    let keys = position(&calls, "act", |v| v["type"] == "hotkey" && v["keys"] == json!(["ctrl", "right"])).expect("sent ctrl+right");
    assert!(focus < keys, "focus first, then the chord");
}

#[test]
fn a_shared_shortcut_goes_to_the_app_in_front_and_nowhere_else() {
    let (_d, e, m) = mock_engine();
    // VS Code is in front in the mock: the palette goes there without a focus change
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "action": "command_palette"}));
    assert!(out.ok, "{}", out.summary);
    assert_eq!(out.data["app"], "vscode");
    assert!(!m.called("window_control"));
    assert!(position(&m.calls(), "act", |v| v["keys"] == json!(["ctrl", "shift", "p"])).is_some());
    // a browser shortcut with no browser in front is refused: nothing is typed anywhere
    m.clear();
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "action": "incognito"}));
    assert!(!out.ok, "{}", out.summary);
    assert!(!m.called("act"), "no keys sent when the right app is not in front");
}

#[test]
fn a_failed_focus_sends_nothing() {
    let (_d, e, m) = mock_engine();
    m.fail("window_control");
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "spotify", "action": "play_pause"}));
    assert!(!out.ok);
    assert!(!m.called("act"), "{:?}", m.calls());
}

#[test]
fn deep_links_settings_pages_and_folders_launch_in_one_step() {
    let (_d, e, m) = mock_engine();
    let out =
        e.invoke("desktop_control", &json!({"op": "app_action", "app": "amazon", "action": "search", "params": {"q": "wireless earbuds"}}));
    assert!(out.ok, "{}", out.summary);
    assert_eq!(m.calls_of("open_url")[0]["url"], "https://www.amazon.in/s?k=wireless%20earbuds");
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "settings", "action": "bluetooth"}));
    assert!(out.ok, "{}", out.summary);
    assert!(m.calls_of("open_target").iter().any(|v| v["target"] == "ms-settings:bluetooth"));
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "folders", "action": "downloads"}));
    assert!(out.ok, "{}", out.summary);
    assert!(m.calls_of("open_target").iter().any(|v| v["target"] == "shell:Downloads"));
    // Gemini Live sends free-form objects as JSON strings
    let out =
        e.invoke("desktop_control", &json!({"op": "app_action", "app": "youtube", "action": "search", "params": "{\"q\":\"lofi beats\"}"}));
    assert!(out.ok, "{}", out.summary);
    assert!(m.calls_of("open_url").iter().any(|v| v["url"] == "https://www.youtube.com/results?search_query=lofi%20beats"));
    let out =
        e.invoke("desktop_control", &json!({"op": "app_action", "app": "github", "action": "repo", "params": {"owner": "rust-lang"}}));
    assert!(!out.ok && out.summary.contains("repo"), "a missing parameter is named: {}", out.summary);
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "edge", "action": "open"}));
    assert!(out.ok, "{}", out.summary);
    assert!(m.calls_of("open_target").iter().any(|v| v["target"] == "msedge"));
}

#[cfg(windows)]
#[test]
fn a_built_in_windows_tool_opens_without_a_card() {
    let (_d, e, m) = mock_engine();
    for (args, file) in [
        (json!({"op": "app_action", "app": "device_manager", "action": "open"}), "\\system32\\devmgmt.msc"),
        (json!({"op": "app_action", "app": "control_panel", "action": "credential_manager"}), "\\system32\\control.exe"),
    ] {
        let out = e.invoke("desktop_control", &args);
        assert!(out.ok && !out.needs_confirmation, "{args}: {}", out.summary);
        let opened = m.calls_of("open_target");
        assert!(opened.iter().any(|v| v["target"].as_str().is_some_and(|t| t.to_lowercase().ends_with(file))), "{opened:?}");
    }
}

#[test]
fn deleting_in_explorer_needs_a_local_confirmation_and_hits_only_that_window() {
    let (_d, e, m) = mock_engine();
    m.windows.lock().unwrap().push(win("Downloads", "explorer.exe", false));
    let out = e.invoke("desktop_control", &json!({"op": "app_action", "app": "explorer", "action": "delete"}));
    assert!(out.needs_confirmation, "{}", out.summary);
    assert!(!m.called("act"), "nothing deleted before the confirmation");
    let view = e.ctx.gate.pending_view().expect("card");
    assert!(view.summary.contains("Downloads"), "{}", view.summary);
    // the user is on the HUD while confirming; the pinned window is refocused
    let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
    let done = e.execute_ticket_action(ticket.action()).unwrap();
    assert!(done.ok, "{}", done.summary);
    let calls = m.calls();
    let focus = position(&calls, "window_control", |v| v["title"] == "Downloads").expect("refocused");
    let del = position(&calls, "act", |v| v["type"] == "key" && v["key"] == "delete").expect("delete sent");
    assert!(focus < del);
}

#[test]
fn work_mode_skill_runs_every_step_and_waits_for_the_window() {
    let (_d, e, m) = mock_engine();
    let _turn = only_builtin_skills(&e);
    let out = e.invoke("macro_protocol", &json!({"op": "skill_run", "name": "kaam mode"}));
    assert!(out.ok, "{}", out.summary);
    assert_eq!(out.data["log"].as_array().unwrap().len(), 4);
    assert!(m.calls_of("open_target").iter().any(|v| v["target"] == "code"));
    let urls: Vec<String> = m.calls_of("open_url").iter().map(|v| v["url"].as_str().unwrap_or("").to_string()).collect();
    assert!(urls.contains(&"https://github.com".to_string()) && urls.contains(&"https://open.spotify.com".to_string()), "{urls:?}");
}

#[test]
fn the_shutdown_routine_asks_once_then_runs_exactly_what_it_showed() {
    let (_d, e, m) = mock_engine();
    let _turn = only_builtin_skills(&e);
    let out = e.invoke("macro_protocol", &json!({"op": "skill_run", "name": "shutdown routine"}));
    assert!(out.needs_confirmation, "{}", out.summary);
    assert!(!m.called("power_state") && !m.called("media"), "nothing ran before the confirmation");
    let view = e.ctx.gate.pending_view().unwrap();
    assert!(view.summary.contains("power_controls shutdown"), "{}", view.summary);
    let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
    let done = e.execute_ticket_action(ticket.action()).unwrap();
    assert!(done.ok, "{}", done.summary);
    assert!(m.called("power_state"), "{:?}", m.calls());
}

#[test]
fn teaching_a_skill_saves_only_after_confirmation() {
    let (_d, e, _m) = mock_engine();
    let _turn = only_builtin_skills(&e);
    let out = e.invoke(
        "macro_protocol",
        &json!({"op": "skill_teach", "name": "Morning Brew", "text": "open gmail, then search youtube for news, then wait 1 second"}),
    );
    assert!(out.needs_confirmation, "{}", out.summary);
    let path = e.data_dir().join("skills").join("morning_brew.toml");
    assert!(!path.exists(), "not written before the confirmation");
    let view = e.ctx.gate.pending_view().unwrap();
    assert!(view.summary.contains("Open Gmail"), "{}", view.summary);
    let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
    let saved = e.execute_ticket_action(ticket.action()).unwrap();
    assert!(saved.ok, "{}", saved.summary);
    assert!(path.exists());
    assert_eq!(crate::apppack::skills::resolve_name("morning brew").as_deref(), Some("morning brew"));
    let bad = e.invoke("macro_protocol", &json!({"op": "skill_teach", "name": "x", "text": "open gmail then write my thesis"}));
    assert!(!bad.ok && bad.summary.contains("write my thesis"), "{}", bad.summary);
}

#[test]
fn the_list_tool_is_compact_and_complete() {
    let (_d, e, _m) = mock_engine();
    let all = e.invoke("desktop_control", &json!({"op": "app_actions"}));
    assert!(all.ok && all.summary.contains("youtube"), "{}", all.summary);
    let yt = e.invoke("desktop_control", &json!({"op": "app_actions", "app": "youtube"}));
    assert!(yt.summary.contains("search(q)") && yt.summary.contains("play_pause"), "{}", yt.summary);
    let q = e.invoke("desktop_control", &json!({"op": "app_actions", "query": "incognito"}));
    assert!(q.summary.contains("chrome.incognito"), "{}", q.summary);
}

#[test]
fn routed_intents_reach_the_engine_as_reflexes() {
    use crate::intent::{is_reflex, parse, Intent, IntentContext};
    let ctx = IntentContext::default();
    for phrase in
        ["search amazon for earbuds", "open downloads folder", "new incognito window", "volume settings", "snap left", "work mode"]
    {
        let p = parse(phrase, &ctx);
        assert!(is_reflex(&p), "{phrase}: {p:?}");
        let Intent::Capability { id, args } = p else { panic!("{phrase}") };
        assert!(crate::apppack::router::is_pack_intent(id, &args), "{phrase}: {id} {args}");
    }
}

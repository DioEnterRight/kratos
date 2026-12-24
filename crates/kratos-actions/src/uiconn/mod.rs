//! UI connector builder: learn an app that has no API by exploring its UI.
//!
//! * [`explore`]: the bounded, safe breadth-first walk over an app's views (pure, behind a `Driver`).
//! * [`model`]: the saved connector (views, controls, edges, flows, generated actions).
//! * [`actions`]: view graph → app-pack style actions and the finished connector.
//! * [`store`]: save/load in Cerebro's operational key/value table.
//!
//! The engine side (build, list, enable, remove, replay) is `engine/uiconn.rs`.

pub mod actions;
pub mod explore;
pub mod model;
pub mod store;
#[cfg(test)]
pub(crate) mod testkit;

pub use model::*;

/// An app KRATOS knows by name, so a bare "learn <name>" means the app and not the subject.
fn is_known_app(name: &str) -> bool {
    let as_app = format!("{name} app");
    let pack = crate::apppack::pack();
    pack.app(name).is_some()
        || pack.apps.iter().any(|a| a.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(&as_app)))
        || crate::apps::alias_for(name).is_some()
}

/// Parse "learn <app>" / "make (a) UI connector for <app>" style requests (already cleaned and lower-case).
pub fn learn_request(text: &str) -> Option<String> {
    let t = text.trim();
    let strip = |prefixes: &[&str]| prefixes.iter().find_map(|p| t.strip_prefix(p));
    let explicit = strip(&[
        "make a ui connector for ",
        "make ui connector for ",
        "make an ui connector for ",
        "build a ui connector for ",
        "build ui connector for ",
        "create a ui connector for ",
        "create ui connector for ",
        "make a connector for ",
        "learn how to use ",
        "learn to use ",
    ]);
    let rest = explicit.or_else(|| strip(&["learn "]))?.trim().trim_start_matches("the ");
    let app = rest.trim_end_matches(" so you can use it").trim_end_matches(" application").trim_end_matches(" app").trim();
    if app.is_empty() || app.split(' ').count() > 4 {
        return None;
    }
    // "learn about …", "learn to code" are study requests, not app requests
    if matches!(app.split(' ').next(), Some("about" | "to" | "how" | "from" | "that" | "my" | "what" | "why")) {
        return None;
    }
    // so is "learn rust": only "… app" or a name KRATOS knows makes a bare "learn" about an app
    let named = explicit.is_some() || app.len() < rest.len();
    (named || is_known_app(app)).then(|| app.to_string())
}

/// Arguments of the `desktop_control` call a sentence asks for: learning an app (which only files
/// the confirmation card), listing learned apps, turning one on or off. Input is cleaned and lower-case.
pub fn connector_intent(text: &str) -> Option<serde_json::Value> {
    use serde_json::json;
    if let Some(app) = learn_request(text) {
        return Some(json!({ "op": "ui_connector_build", "app": app }));
    }
    if matches!(
        text,
        "list learned apps" | "what apps have you learned" | "which apps have you learned" | "list ui connectors" | "show learned apps"
    ) {
        return Some(json!({ "op": "ui_connector_list" }));
    }
    for (prefixes, op) in [
        (["enable the ", "turn on the ", "switch on the "], "ui_connector_enable"),
        (["disable the ", "turn off the ", "switch off the "], "ui_connector_disable"),
    ] {
        for p in prefixes {
            if let Some(rest) = text.strip_prefix(p) {
                let app = ["ui connector", "learned connector", "connector"].iter().find_map(|s| rest.trim().strip_suffix(s));
                let app = app.map(str::trim).filter(|a| !a.is_empty() && a.split(' ').count() <= 3)?;
                return Some(json!({ "op": op, "app": app }));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use explore::{explore, Options};
    use testkit::{GraphApp, GraphDriver};

    fn run(app: &std::sync::Arc<GraphApp>, opts: Options) -> explore::Explored {
        explore(&mut GraphDriver::new(app), opts)
    }

    #[test]
    fn explores_the_whole_graph_and_returns_to_the_start_view() {
        let app = GraphApp::notes();
        let r = run(&app, Options::new(None, None));
        let names: Vec<&str> = r.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(r.views.len(), 6, "{names:?}");
        for want in ["home", "Settings", "Help", "Privacy", "Keyboard shortcuts", "Manage permissions"] {
            assert!(names.contains(&want), "{want} missing in {names:?}");
        }
        let edge = |from: &str, to: &str| r.edges.iter().any(|e| e.label == from && e.to == to);
        assert!(
            edge("Settings", "v2") && edge("Help", "v3"),
            "{:?}",
            r.edges.iter().map(|e| (&e.from, &e.label, &e.to)).collect::<Vec<_>>()
        );
        assert_eq!(r.stats.stopped, "complete");
        assert!(r.stats.returned_to_start, "back on the start view");
        assert_eq!(app.view_title(), "Notes");
        assert_eq!(r.stats.views, 6);
        assert!(r.stats.attempts >= 5 && r.stats.skipped > 10);
    }

    #[test]
    fn destructive_and_consequential_controls_are_recorded_but_never_pressed() {
        let app = GraphApp::notes();
        let r = run(&app, Options::new(None, None));
        let pressed = app.pressed();
        for never in [
            "Delete all notes",
            "Sign out",
            "Buy Pro",
            "Send feedback",
            "Close",
            "Save",
            "New note",
            "Reset settings",
            "Clear history",
            "OK",
            "Back",
            "Cancel",
            "Done",
            "Dark mode",
            "Sync",
            "Camera",
            "Meeting notes",
            "Account password",
            "Search notes",
        ] {
            assert!(!pressed.iter().any(|p| p == never), "{never} was pressed: {pressed:?}");
        }
        let home = &r.views[0];
        let reason = |label: &str| home.controls.iter().find(|c| c.label == label).and_then(|c| c.skipped.clone());
        assert!(reason("Delete all notes").unwrap().contains("delete"));
        assert!(reason("Sign out").is_some() && reason("Buy Pro").is_some() && reason("Send feedback").is_some());
        assert!(reason("Account password").unwrap().contains("secret"));
        assert!(reason("New note").unwrap().contains("creates"));
        assert!(reason("Settings").is_none(), "navigation stays a candidate");
        assert!(app.st.lock().unwrap().typed.is_empty(), "nothing is ever typed while exploring");
        assert!(app.st.lock().unwrap().toggles.is_empty(), "no setting was flipped");
    }

    #[test]
    fn another_program_is_never_acted_on_and_the_app_is_brought_back() {
        let app = GraphApp::notes();
        let r = run(&app, Options::new(None, None));
        assert!(app.foreign_hits().is_empty(), "{:?}", app.foreign_hits());
        let link = r.views[0].controls.iter().find(|c| c.label == "Open website").unwrap();
        assert!(link.skipped.as_deref().unwrap().contains("another program"));
        assert!(!app.st.lock().unwrap().foreign, "the app has the foreground again");
        assert_eq!(r.stats.stopped, "complete");
    }

    #[test]
    fn the_step_budget_and_the_time_budget_stop_it() {
        let app = GraphApp::notes();
        let r = run(&app, Options::new(Some(3), None));
        assert!(r.stats.attempts <= 3 && r.views.len() <= 3, "{:?}", r.stats);
        assert_eq!(r.stats.stopped, "max steps");
        assert!(r.stats.returned_to_start, "it still tidies up after running out of steps");

        let app = GraphApp::notes();
        let r = run(&app, Options::new(None, Some(1)));
        assert_eq!(r.stats.stopped, "time budget", "{:?}", r.stats);
        assert!(r.views.len() < 6);
        assert_eq!(Options::new(Some(50_000), Some(1_000_000)).max_steps, MAX_STEPS_CAP);
        assert_eq!(Options::new(None, None).max_steps, DEFAULT_MAX_STEPS);
    }

    #[test]
    fn the_stop_fence_ends_it_at_once_with_no_further_input() {
        let app = GraphApp::notes();
        let mut d = GraphDriver::new(&app);
        d.stop_after = Some(4);
        let r = explore(&mut d, Options::new(None, None));
        assert!(r.stats.stopped.starts_with("stopped"), "{}", r.stats.stopped);
        assert_eq!(app.st.lock().unwrap().inputs, 4, "not one input after the stop");
        assert!(!r.stats.returned_to_start);
    }

    #[test]
    fn a_view_it_cannot_return_to_is_not_called_complete() {
        let app = GraphApp::notes();
        app.st.lock().unwrap().one_way = true;
        let r = run(&app, Options::new(None, None));
        assert_eq!(r.stats.stopped, "incomplete: could not return to home");
        assert!(!app.pressed().iter().any(|p| p == "Help"), "never reached again: {:?}", app.pressed());
    }

    #[test]
    fn commands_and_switches_are_never_pressed_in_any_covered_language() {
        let item = |role: &str, name: &str| crate::uia::SnapItem {
            id: 1,
            raw: 1,
            role: role.into(),
            name: name.into(),
            value: None,
            state: Vec::new(),
            rect: [0, 0, 80, 24],
            enabled: true,
            focused: false,
            patterns: crate::uia::pat::INVOKE,
            locator: Default::default(),
        };
        for acts in [
            "Undo",
            "Paste\tCtrl+V",
            "Time/Date",
            "Save all",
            "Close window",
            "Replace...",
            "Reply",
            "Call",
            "Speichern",
            "Einfügen",
            "Rückgängig",
            "Pegar",
            "Coller",
            "Incolla",
            "कॉपी करें",
        ] {
            assert!(explore::skip_reason(&item("menuitem", acts)).is_some(), "{acts}");
        }
        for goes in ["Settings", "Help", "View", "Open website", "Keyboard shortcuts", "Playlists", "Einstellungen"] {
            assert_eq!(explore::skip_reason(&item("menuitem", goes)), None, "{goes}");
        }
        let mut wrap = item("menuitem", "Status bar");
        wrap.state = vec!["checked".into()];
        assert_eq!(explore::skip_reason(&wrap).as_deref(), Some("changes a setting"));
        let mut outline = item("button", "Outline");
        outline.patterns |= crate::uia::pat::TOGGLE;
        assert!(explore::skip_reason(&outline).is_some());
    }

    #[test]
    fn a_missing_control_is_not_swapped_for_a_similar_one_when_it_must_be_exact() {
        let app = GraphApp::notes();
        app.goto_view(5);
        let mut d = GraphDriver::new(&app);
        let obs = explore::Driver::observe(&mut d).expect("view");
        let gone = crate::uia::Locator::default();
        assert!(explore::find_item(&obs, "Cameras", "checkbox", &gone).is_some());
        assert!(explore::find_exact(&obs, "Cameras", "checkbox", &gone).is_none());
        assert!(explore::find_exact(&obs, "camera", "checkbox", &gone).is_some());
    }

    #[test]
    fn packaged_apps_share_a_process_and_are_told_apart_by_title() {
        let app = GraphApp::notes();
        let window = |title: &str| {
            let title = title.to_string();
            crate::uia::UiWindow { process: "ApplicationFrameHost.exe".into(), title, ..app.window() }
        };
        let c = actions::assemble("Calculator", &window("Calculator"), run(&app, Options::new(Some(1), None)), 0);
        assert!(c.matches_window(&window("Calculator")) && !c.matches_window(&window("Settings")));
        let notes = actions::assemble("Notes", &app.window(), run(&app, Options::new(Some(1), None)), 0);
        assert!(notes.matches_window(&app.window()) && !notes.matches_window(&window("Notes")));
    }

    #[test]
    fn generated_actions_cover_views_search_and_new_but_never_a_destructive_control() {
        let app = GraphApp::notes();
        let r = run(&app, Options::new(None, None));
        let c = actions::assemble("Notes", &app.window(), r, 1_700_000_000);
        let ids: Vec<&str> = c.actions.iter().map(|a| a.id.as_str()).collect();
        for want in ["open_settings", "open_help", "open_privacy", "search", "new_note", "toggle_dark_mode"] {
            assert!(ids.contains(&want), "{want} missing in {ids:?}");
        }
        for a in &c.actions {
            assert!(c.view(&a.view).is_some());
            let label = a.control.as_ref().map(|x| x.label.as_str()).unwrap_or(&a.label);
            assert!(crate::uia::destructive_label(label).is_none(), "{label}");
        }
        let search = c.find_action("search").unwrap();
        assert_eq!(search.kind, ActionKind::Search);
        assert_eq!(search.params, ["q"]);
        assert!(c.find_action("go to settings").is_some() && c.find_action("Open Settings").is_some());
        assert!(c.matches_app("the notes app") && c.matches_app("notes") && !c.matches_app("paint"));
        assert!(c.flows.iter().any(|f| f.name == "Privacy" && f.labels == ["Settings", "Privacy"]));
        assert_eq!(c.id, "notes");
        assert_eq!(c.process, "notes.exe");
    }

    #[test]
    fn learn_requests_parse() {
        assert_eq!(learn_request("learn notes").as_deref(), Some("notes"));
        assert_eq!(learn_request("learn the spotify app").as_deref(), Some("spotify"));
        assert_eq!(learn_request("make a ui connector for sticky notes").as_deref(), Some("sticky notes"));
        assert_eq!(learn_request("make ui connector for paint").as_deref(), Some("paint"));
        assert_eq!(learn_request("learn how to use obsidian").as_deref(), Some("obsidian"));
        assert_eq!(learn_request("learn the sticky notes app so you can use it").as_deref(), Some("sticky notes"));
        assert_eq!(learn_request("learn spotify").as_deref(), Some("spotify"));
        assert_eq!(learn_request("learn the frobnicator app").as_deref(), Some("frobnicator"));
        for subject in ["learn rust", "learn spanish", "learn python", "learn the guitar"] {
            assert!(learn_request(subject).is_none(), "{subject}");
        }
        assert!(learn_request("learn about rust").is_none());
        assert!(learn_request("learn to code in rust please now").is_none());
        assert!(learn_request("learn ").is_none());
        assert!(learn_request("open notes").is_none());
        assert_eq!(
            connector_intent("turn off the notes ui connector").unwrap(),
            serde_json::json!({"op": "ui_connector_disable", "app": "notes"})
        );
        assert_eq!(connector_intent("enable the sticky notes connector").unwrap()["op"], "ui_connector_enable");
        assert!(connector_intent("turn off the lights").is_none());
        assert_eq!(connector_intent("list learned apps").unwrap()["op"], "ui_connector_list");
    }
}

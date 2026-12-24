use super::*;
use crate::signature::testworld::{monitor, rig, window, World};
use std::sync::Arc;

fn run(e: &CapabilityEngine, args: Value) -> String {
    let out = e.invoke("workspace_matrix", &args);
    assert!(out.ok, "{args}: {}", out.summary);
    out.summary
}

fn open_now(e: &CapabilityEngine, name: &str, tidy: bool) -> String {
    open(e, name, tidy, Duration::ZERO).expect("desk opens").summary
}

/// Two screens, an editor on the first and a browser on the second.
fn physics() -> (tempfile::TempDir, Arc<CapabilityEngine>, Arc<World>) {
    let (d, e, w) = rig();
    w.state().monitors.push(monitor(1, 1920, 1280, 720));
    w.add(window(1, "notepad.exe", "lab notes - Notepad", 100, 100, 800, 600));
    let mut browser = window(2, "chrome.exe", "Orbits - Chrome", 1920, 0, 640, 680);
    browser.url = "https://example.org/orbits".into();
    w.add(browser);
    (d, e, w)
}

#[test]
fn saving_and_opening_puts_running_windows_back() {
    let (_d, e, w) = physics();
    let said = run(&e, json!({ "op": "desk_save", "name": "the Physics desk" }));
    assert!(said.starts_with("Saved the physics desk: 2 windows."), "{said}");
    for win in &mut w.state().windows {
        win.rect = Rect { x: 0, y: 0, width: 300, height: 300 };
    }
    assert_eq!(open_now(&e, "physics", false), "The physics desk is up: 2 windows placed.");
    assert_eq!(w.win(1).rect, Rect { x: 100, y: 100, width: 800, height: 600 });
    assert_eq!(w.win(2).rect, Rect { x: 1920, y: 0, width: 640, height: 680 });
    assert!(w.state().opened.is_empty(), "nothing needed launching");
    assert_eq!(run(&e, json!({ "op": "desks" })), "Your desks: physics.");
}

#[test]
fn missing_apps_are_launched_and_what_fails_is_said() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.state().windows.clear();
    let mut editor = window(0, "notepad.exe", "Untitled - Notepad", 0, 0, 300, 300);
    editor.exe = "C:\\Program Files\\notepad.exe".into();
    w.state().launches.push(("notepad".into(), editor));
    let said = open_now(&e, "physics", false);
    assert_eq!(said, "The physics desk is up: 1 window placed. Couldn't restore: Chrome (no window appeared).");
    let opened = w.state().opened.clone();
    assert!(opened.iter().any(|(t, a)| t.ends_with("chrome.exe") && a == &["--new-window", "https://example.org/orbits"]), "{opened:?}");
}

#[test]
fn a_screen_that_is_gone_sends_its_windows_to_the_main_one() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.state().monitors.truncate(1);
    let said = open_now(&e, "physics", false);
    assert!(said.contains("isn't connected"), "{said}");
    let r = w.win(2).rect;
    assert!(r.x >= 0 && r.x + r.width as i32 <= 1920 && r.y >= 0 && r.y + r.height as i32 <= 1040, "{r:?}");
}

#[test]
fn take_me_back_restores_the_arrangement_and_parks_what_was_launched() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.state().windows.retain(|x| x.id == 1);
    w.state().windows[0].rect = Rect { x: 10, y: 20, width: 500, height: 400 };
    w.state().launches.push(("chrome".into(), window(0, "chrome.exe", "Orbits - Chrome", 0, 0, 300, 300)));
    open_now(&e, "physics", false);
    let launched = w.state().windows.iter().find(|x| x.app == "chrome.exe").expect("launched").id;
    assert_eq!(run(&e, json!({ "op": "desk_back" })), "Back to how it was: 1 window.");
    assert_eq!(w.win(1).rect, Rect { x: 10, y: 20, width: 500, height: 400 });
    assert_eq!(w.win(launched).state, WinState::Minimized);
    assert!(w.state().closed.is_empty(), "nothing is ever closed");
}

#[test]
fn extras_are_minimised_only_when_asked_and_unsaved_work_stays() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.add(window(3, "mspaint.exe", "Untitled - Paint", 0, 0, 400, 400));
    w.add(window(4, "winword.exe", "*thesis - Word", 0, 0, 400, 400));
    open_now(&e, "physics", false);
    assert_eq!(w.win(3).state, WinState::Normal);
    let said = open_now(&e, "physics", true);
    assert!(said.contains("1 with unsaved work"), "{said}");
    assert_eq!(w.win(3).state, WinState::Minimized);
    assert_eq!(w.win(4).state, WinState::Normal);
}

#[test]
fn an_explorer_window_showing_another_folder_is_not_taken_over() {
    let (d, e, w) = rig();
    let wanted = d.path().join("physics");
    std::fs::create_dir(&wanted).expect("dir");
    let mut folder = window(1, "explorer.exe", "physics", 0, 0, 600, 500);
    folder.folder = wanted.to_string_lossy().into_owned();
    w.add(folder);
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.state().windows[0].folder = "C:\\elsewhere".into();
    w.state().windows[0].rect = Rect { x: 900, y: 0, width: 300, height: 300 };
    let said = open_now(&e, "physics", false);
    assert!(said.contains("no window appeared"), "{said}");
    assert_eq!(w.win(1).rect, Rect { x: 900, y: 0, width: 300, height: 300 });
    assert_eq!(w.state().opened[0].0, wanted.to_string_lossy());
}

#[test]
fn unknown_and_deleted_desks_are_said_plainly() {
    let (_d, e, _w) = physics();
    let out = e.invoke("workspace_matrix", &json!({ "op": "desk_open", "name": "chemistry" }));
    assert!(!out.ok && out.summary.contains("no desk called chemistry"), "{}", out.summary);
    let out = e.invoke("workspace_matrix", &json!({ "op": "desk_back" }));
    assert!(!out.ok, "{}", out.summary);
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    assert_eq!(run(&e, json!({ "op": "desk_delete", "name": "physics" })), "Deleted the physics desk. No windows were touched.");
    assert!(load(&e).desks.is_empty());
}

#[test]
fn places_are_fractions_so_a_new_resolution_keeps_the_layout() {
    let item = Item { at: [0.5, 0.0, 0.5, 1.0], ..Item::default() };
    let small = monitor(0, 0, 1280, 720);
    assert_eq!(rect_on(&item, &small), Rect { x: 640, y: 0, width: 640, height: 680 });
    let wild = Item { at: [f32::NAN, 9.0, 5.0, -3.0], ..Item::default() };
    let r = rect_on(&wild, &small);
    assert!(r.x >= 0 && r.y >= 0 && r.width <= 1280 && r.height <= 680, "{r:?}");
}

#[test]
fn a_stop_ends_the_wait_for_windows_and_places_nothing() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    // the browser is gone and never comes back; the editor was moved
    w.state().windows.retain(|x| x.id == 1);
    let moved = Rect { x: 10, y: 20, width: 500, height: 400 };
    w.state().windows[0].rect = moved;
    let stopper = e.clone();
    let stop = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        stopper.guard.stopped();
    });
    let started = Instant::now();
    let said = open(&e, "physics", true, Duration::from_secs(20)).expect_err("stopped").to_string();
    stop.join().expect("thread");
    assert!(said.contains("stopped"), "{said}");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(w.win(1).rect, moved);
}

#[test]
fn a_stop_ends_take_me_back_and_it_can_be_finished_later() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.state().windows[0].rect = Rect { x: 10, y: 20, width: 500, height: 400 };
    open_now(&e, "physics", false);
    let placed = w.win(1).rect;
    e.ctx.gate.hard_stop();
    assert!(back(&e).is_err());
    assert_eq!(w.win(1).rect, placed, "nothing moved after the stop");
    e.ctx.gate.clear_stop_locally();
    run(&e, json!({ "op": "desk_back" }));
    assert_eq!(w.win(1).rect, Rect { x: 10, y: 20, width: 500, height: 400 });
}

#[test]
fn a_document_reopens_exactly_and_a_masked_address_is_never_opened() {
    let (_d, e, w) = rig();
    let id = "aB3d".repeat(11);
    let mut docs = window(1, "chrome.exe", "Essay - Google Docs", 0, 0, 640, 680);
    docs.url = format!("https://docs.google.com/document/d/{id}/edit?authkey=x#heading");
    let mut other = window(2, "chrome.exe", "Account", 700, 0, 640, 680);
    other.url = format!("https://example.org/session/{id}/home");
    w.add(docs);
    w.add(other);
    let said = run(&e, json!({ "op": "desk_save", "name": "essay" }));
    assert!(said.contains("Apps reopen as apps"), "one page cannot reopen exactly: {said}");
    let urls: Vec<String> = load(&e).desks["essay"].items.iter().map(|i| i.url.clone()).collect();
    assert_eq!(urls, [format!("https://docs.google.com/document/d/{id}/edit"), String::new()]);
    w.state().windows.clear();
    open_now(&e, "essay", false);
    let opened = w.state().opened.clone();
    assert!(opened.iter().any(|(_, a)| a.contains(&urls[0])), "{opened:?}");
    assert!(!opened.iter().flat_map(|(_, a)| a).any(|a| is_masked(a)), "{opened:?}");

    // a desk saved before that kept the mask
    let mut store = load(&e);
    let desk = store.desks.get_mut("essay").expect("desk");
    desk.items[0].url = format!("https://docs.google.com/document/d/{MASK}/edit");
    save_store(&e, &store).expect("saves");
    assert!(load(&e).desks["essay"].items[0].url.is_empty());
}

#[test]
fn two_equal_screens_with_one_unplugged_are_not_piled_up_in_silence() {
    let (_d, e, w) = rig();
    w.state().monitors.push(monitor(1, 1920, 1920, 1080));
    w.state().monitors.push(monitor(2, 3840, 1920, 1080));
    w.add(window(1, "notepad.exe", "left", 2000, 0, 600, 500));
    w.add(window(2, "mspaint.exe", "right", 4000, 0, 600, 500));
    run(&e, json!({ "op": "desk_save", "name": "wide" }));
    assert!(!open_now(&e, "wide", false).contains("isn't connected"));
    w.state().monitors.truncate(2);
    let said = open_now(&e, "wide", false);
    assert!(said.contains("isn't connected"), "{said}");
    assert_eq!((w.win(1).rect.x, w.win(2).rect.x), (2000, 160), "the lost screen's window is on the main one");
}

#[test]
fn a_window_windows_keeps_behind_is_still_placed() {
    let (_d, e, w) = physics();
    run(&e, json!({ "op": "desk_save", "name": "physics" }));
    w.state().refuse_focus = true;
    assert_eq!(open_now(&e, "physics", false), "The physics desk is up: 2 windows placed.");
}

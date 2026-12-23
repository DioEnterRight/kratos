use super::rewind::{Change, Journal, Scope, MAX_AGE_MS, MAX_ENTRIES};
use super::testworld::{rig, window};
use super::with_journal;
use super::world::WinState;
use crate::engine::CapabilityEngine;
use kratos_core::autopilot::{enter, Origin, SETTINGS_TOOL};
use kratos_core::Rect;
use serde_json::{json, Value};

fn run(e: &CapabilityEngine, id: &str, args: Value) -> String {
    let out = e.invoke_confirmed(id, &args);
    assert!(out.ok, "{id} {args}: {}", out.summary);
    out.summary
}

fn undo(e: &CapabilityEngine) -> String {
    run(e, "macro_protocol", json!({ "op": "rewind" }))
}

fn entries(e: &CapabilityEngine) -> usize {
    with_journal(e, |j| j.entries.len())
}

#[test]
fn an_empty_journal_says_so() {
    let (_d, e, _w) = rig();
    assert_eq!(undo(&e), "There is nothing to undo.");
    assert_eq!(run(&e, "macro_protocol", json!({ "op": "changes" })), "I haven't changed anything.");
    assert_eq!(
        run(&e, "macro_protocol", json!({ "op": "rewind", "scope": "minutes", "n": 5 })),
        "I changed nothing in the last 5 minutes."
    );
}

#[test]
fn sound_settings_go_back_unless_you_changed_them_since() {
    let (_d, e, w) = rig();
    e.signature.begin_task("volume up");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 80 }));
    assert_eq!(undo(&e), "Undone: volume back to 40%.");
    assert_eq!(w.state().volume, (40, false));
    assert_eq!(undo(&e), "There is nothing to undo.");

    e.signature.begin_task("mute");
    run(&e, "audio_matrix", json!({ "op": "mute" }));
    w.state().volume = (15, true);
    assert_eq!(undo(&e), "Left alone: you changed the volume since.");
    assert_eq!(w.state().volume, (15, true));
}

#[test]
fn every_system_switch_has_its_inverse() {
    let (_d, e, w) = rig();
    e.signature.begin_task("night setup");
    run(&e, "computer_settings", json!({ "op": "brightness", "percent": 20 }));
    run(&e, "computer_settings", json!({ "op": "theme", "mode": "light" }));
    run(&e, "computer_settings", json!({ "op": "wifi", "on": false }));
    run(&e, "computer_settings", json!({ "op": "mic", "mute": true }));
    run(&e, "computer_settings", json!({ "op": "dnd", "on": true }));
    assert_eq!(entries(&e), 5);
    let said = undo(&e);
    assert!(said.starts_with("Undone 5 changes:"), "{said}");
    let s = w.state();
    assert_eq!((s.brightness, s.light, s.radios.0, s.mic_muted), (60, false, true, false));
    assert!(!e.proactive.dnd());
}

#[test]
fn files_go_back_and_edited_ones_are_left_alone() {
    let (d, e, w) = rig();
    let a = d.path().join("a.txt");
    let b = d.path().join("b.txt");
    std::fs::write(&a, "one").expect("write");
    e.signature.begin_task("rename");
    run(&e, "file_controller", json!({ "op": "move", "from": a, "to": b }));
    assert_eq!(undo(&e), "Undone: a.txt is back where it was.");
    assert!(a.exists() && !b.exists());

    e.signature.begin_task("rename again");
    run(&e, "file_controller", json!({ "op": "move", "from": a, "to": b }));
    std::fs::write(&b, "one, then edited by hand").expect("write");
    assert_eq!(undo(&e), "Left alone: a.txt was changed since.");
    assert!(b.exists() && !a.exists());

    // a created copy goes to the Recycle Bin, never deleted outright
    let c = d.path().join("c.txt");
    e.signature.begin_task("copy");
    run(&e, "file_controller", json!({ "op": "copy", "from": b, "to": c }));
    assert_eq!(undo(&e), "Undone: c.txt is in the Recycle Bin.");
    assert_eq!(w.state().recycled.len(), 1);

    // without a Recycle Bin it is kept in the KRATOS trash
    w.state().no_recycle_bin = true;
    e.signature.begin_task("copy again");
    run(&e, "file_controller", json!({ "op": "copy", "from": b, "to": c }));
    assert_eq!(undo(&e), "Undone: c.txt is in the KRATOS trash.");
    assert!(!c.exists());
    let kept = run(&e, "file_controller", json!({ "op": "trash_list" }));
    assert!(kept.starts_with("1 item"), "{kept}");
}

#[test]
fn new_folders_are_removed_only_while_empty_and_trash_is_restored() {
    let (d, e, _w) = rig();
    let deep = d.path().join("x").join("y");
    e.signature.begin_task("make folder");
    run(&e, "file_controller", json!({ "op": "mkdir", "path": deep }));
    std::fs::write(deep.join("mine.txt"), "x").expect("write");
    let said = undo(&e);
    assert!(said.contains("has things in it now"), "{said}");
    assert!(deep.join("mine.txt").exists());

    let f = d.path().join("old.txt");
    std::fs::write(&f, "x").expect("write");
    e.signature.begin_task("delete old");
    run(&e, "file_controller", json!({ "op": "trash", "path": f }));
    assert!(!f.exists());
    assert_eq!(undo(&e), "Undone: old.txt is back where it was.");
    assert!(f.exists());
}

#[test]
fn undo_organize_goes_through_the_journal() {
    let (d, e, _w) = rig();
    let desk = d.path().join("loose");
    std::fs::create_dir_all(&desk).expect("dir");
    std::fs::write(desk.join("a.png"), "x").expect("write");
    std::fs::write(desk.join("b.txt"), "y").expect("write");
    e.signature.begin_task("organize");
    run(&e, "file_controller", json!({ "op": "organize", "path": desk, "dry_run": false }));
    assert!(!desk.join("a.png").exists());
    e.signature.begin_task("something else");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 10 }));
    let said = run(&e, "file_controller", json!({ "op": "undo" }));
    assert_eq!(said, "Undone: 2 files are back where they were.");
    assert!(desk.join("a.png").exists() && desk.join("b.txt").exists());
    // the volume change is untouched and still undoable
    assert_eq!(undo(&e), "Undone: volume back to 40%.");
}

#[test]
fn windows_return_unless_you_moved_or_closed_them() {
    let (_d, e, w) = rig();
    w.add(window(1, "notepad.exe", "notes", 10, 10, 600, 400));
    e.signature.begin_task("minimize notes");
    run(&e, "desktop_control", json!({ "op": "minimize", "title": "notes" }));
    assert_eq!(undo(&e), "Undone: Notepad is back where it was.");
    assert_eq!(w.win(1).state, WinState::Normal);

    e.signature.begin_task("tile notes");
    run(&e, "desktop_control", json!({ "op": "tile", "title": "notes", "zone": "left" }));
    w.state().windows[0].rect = Rect { x: 500, y: 300, width: 500, height: 500 };
    assert_eq!(undo(&e), "Left alone: you moved Notepad since.");

    e.signature.begin_task("maximize notes");
    run(&e, "desktop_control", json!({ "op": "maximize", "title": "notes" }));
    w.state().windows.clear();
    assert_eq!(undo(&e), "Left alone: Notepad was closed since.");
}

#[test]
fn an_app_it_opened_is_closed_only_while_untouched() {
    let (_d, e, w) = rig();
    w.state().launches.push(("zzapp".into(), window(0, "zzapp.exe", "Zz", 0, 0, 400, 300)));
    e.signature.begin_task("open zzapp");
    run(&e, "open_app", json!({ "op": "open", "app": "zzapp" }));
    assert_eq!(undo(&e), "Undone: closed Zzapp.");
    assert_eq!(w.state().closed.len(), 1);

    w.state().launches.push(("zzapp".into(), window(0, "zzapp.exe", "Zz", 0, 0, 400, 300)));
    e.signature.begin_task("open zzapp again");
    run(&e, "open_app", json!({ "op": "open", "app": "zzapp" }));
    w.state().windows[0].title = "Zz - my draft".into();
    assert_eq!(undo(&e), "Left alone: you've used Zzapp since it opened.");
    assert_eq!(w.state().closed.len(), 1);
}

#[test]
fn the_clipboard_returns_until_restart_and_history_has_no_secrets() {
    let (_d, e, w) = rig();
    w.state().clipboard = "hunter2".into();
    e.signature.begin_task("copy hello");
    run(&e, "clipboard_control", json!({ "op": "write", "text": "hello" }));
    let file = std::fs::read_to_string(e.data_dir().join("rewind.json")).expect("journal saved");
    assert!(!file.contains("hunter2"), "{file}");
    assert_eq!(undo(&e), "Undone: the clipboard has your earlier text.");
    assert_eq!(w.state().clipboard, "hunter2");
}

#[test]
fn what_cannot_be_undone_is_said_not_skipped_silently() {
    let (_d, e, _w) = rig();
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 70 }));
    e.signature.begin_task("type");
    let out = e.invoke_confirmed("system_command", &json!({ "op": "run", "command": "echo hi" }));
    assert!(out.ok, "{}", out.summary);
    assert_eq!(undo(&e), "Can't undo: a command that already ran can't be taken back.");
    // only the next "undo that" reaches the older change
    assert_eq!(undo(&e), "Undone: volume back to 40%.");
}

#[test]
fn minutes_and_steps_select_newest_first() {
    let mut j = Journal::default();
    let now = 10 * 60_000;
    let kept = |why: &str| Change::Kept { why: why.into() };
    let a = j.push(60_000, 1, "a".into(), kept("a"));
    let b = j.push(8 * 60_000, 2, "b".into(), kept("b"));
    let c = j.push(9 * 60_000, 3, "c".into(), kept("c"));
    assert_eq!(j.select(Scope::Minutes(5), now), vec![c, b]);
    assert_eq!(j.select(Scope::Steps(2), now), vec![c, b]);
    assert_eq!(j.select(Scope::All, now), vec![c, b, a]);
    assert_eq!(j.select(Scope::Last, now), vec![c]);
    assert!(j.select(Scope::Organize, now).is_empty());
}

#[test]
fn the_journal_is_bounded_and_survives_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("rewind.json");
    let mut j = Journal::default();
    for i in 0..MAX_ENTRIES + 20 {
        j.push(1_000 + i as u64, 1, format!("change {i}"), Change::Volume { before: (1, false), after: (2, false) });
    }
    assert_eq!(j.entries.len(), MAX_ENTRIES);
    j.save(&path).expect("save");
    let back = Journal::load(&path);
    assert_eq!(back.entries.len(), MAX_ENTRIES);
    assert_eq!(back.next_id, j.next_id);
    let mut old = back;
    old.trim(MAX_AGE_MS + 10_000_000);
    assert!(old.entries.is_empty());
    assert!(Journal::load(&dir.path().join("missing.json")).entries.is_empty());
}

#[test]
fn a_fresh_engine_on_the_same_data_can_still_undo() {
    let (d, e, w) = rig();
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    let (_d2, mut again) = crate::engine::test_support::engine_with(w.clone());
    again.data_dir = d.path().join("data");
    assert_eq!(undo(&again), "Undone: volume back to 40%.");
}

#[test]
fn short_term_and_off_write_nothing_to_disk() {
    let (_d, e, _w) = rig();
    run(&e, "cerebro_memory", json!({ "op": "mode", "mode": "short_term" }));
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    assert!(!e.data_dir().join("rewind.json").exists());
    assert_eq!(undo(&e), "Undone: volume back to 40%.");
}

#[test]
fn switches_stop_the_journal_and_clearing_forgets() {
    let (_d, e, _w) = rig();
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    assert_eq!(run(&e, "macro_protocol", json!({ "op": "history_clear" })).split('.').next(), Some("History cleared"));
    assert_eq!(undo(&e), "There is nothing to undo.");
    assert_eq!(run(&e, SETTINGS_TOOL, json!({ "op": "set", "key": "rewind_history", "value": false })), "Rewind history off.");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 30 }));
    assert_eq!(entries(&e), 0);
    assert!(undo(&e).starts_with("Rewind is switched off"));
}

/// Latch a Stop, as Esc Esc or "stop" does.
fn halt(e: &CapabilityEngine) {
    e.ctx.gate.hard_stop();
}

#[test]
fn a_stop_ends_rewind_cloak_and_uncloak_before_the_next_step() {
    let (_d, e, w) = rig();
    w.add(window(1, "notepad.exe", "notes", 0, 0, 600, 600));
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    halt(&e);
    let report = with_journal(&e, |j| super::rewind::undo(&e, j, Scope::Last, kratos_core::unix_ms()));
    assert!(report.say().contains("stopped"), "{}", report.say());
    assert_eq!(w.state().volume.0, 90, "nothing ran after the stop");
    assert!(with_journal(&e, |j| !j.entries[0].settled), "it can still be undone");
    assert!(super::cloak::cloak(&e).is_err());
    assert_eq!(w.win(1).state, WinState::Normal);
}

#[test]
fn rewinding_a_lot_closing_windows_or_from_outside_asks_first() {
    let (_d, e, w) = rig();
    let asks = |args: Value| {
        let out = e.invoke("macro_protocol", &args);
        e.ctx.gate.cancel_local(None);
        out.needs_confirmation
    };
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    assert!(asks(json!({ "op": "rewind", "scope": "all" })));
    {
        let _o = enter(Origin::Mcp);
        assert!(asks(json!({ "op": "rewind" })));
    }
    assert_eq!(w.state().volume.0, 90);
    w.state().launches.push(("zzapp".into(), window(0, "zzapp.exe", "Zz", 0, 0, 400, 300)));
    e.signature.begin_task("open zzapp");
    run(&e, "open_app", json!({ "op": "open", "app": "zzapp" }));
    assert!(asks(json!({ "op": "rewind" })), "it would close a window");
    assert!(w.state().closed.is_empty());
}

#[test]
fn undo_organize_keeps_the_organise_file_until_everything_is_back() {
    let (d, e, _w) = rig();
    let legacy = d.path().join("undo.json");
    let file = |name: &str| d.path().join(name);
    let organise = |from: &str| {
        std::fs::create_dir_all(file("Docs")).expect("dir");
        std::fs::write(file("Docs").join(from), "x").expect("write");
        json!({ "from": file(from), "to": file("Docs").join(from) })
    };
    let (a, b) = (organise("a.txt"), organise("b.txt"));
    std::fs::write(&legacy, json!({ "created_at": 0, "moves": [a, b] }).to_string()).expect("write");
    assert_eq!(crate::files::organize_moves(&legacy).len(), 2);

    // the journal knows another organise only: it must not stand in for this one
    let moved = |name: &str| super::rewind::Moved { from: file(name), to: file("Docs").join(name), print: None };
    let journal = |moves| Change::Files { moves, organize: true };
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 1, "other".into(), journal(vec![moved("z.txt")])));
    assert!(with_journal(&e, |j| !j.covers(&crate::files::organize_moves(&legacy), kratos_core::unix_ms())));

    // it knows this one, but one file cannot go back
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 2, "this".into(), journal(vec![moved("a.txt"), moved("b.txt")])));
    std::fs::write(file("b.txt"), "mine").expect("write");
    super::undo_organize(&e, &legacy).expect("runs");
    assert!(file("a.txt").exists() && file("Docs").join("b.txt").exists());
    assert!(legacy.exists(), "the record of what is still away stays");
}

#[test]
fn a_file_that_would_not_move_back_can_be_tried_again() {
    let (d, e, _w) = rig();
    let (from, to) = (d.path().join("gone").join("a.txt"), d.path().join("a.txt"));
    std::fs::write(&to, "x").expect("write");
    // a file sits where the folder has to be made
    std::fs::write(d.path().join("gone"), "in the way").expect("write");
    let moves = vec![super::rewind::Moved { from: from.clone(), to, print: None }];
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 1, "move".into(), Change::Files { moves, organize: false }));
    let said = undo(&e);
    assert!(said.contains("couldn't move a.txt back"), "{said}");
    std::fs::remove_file(d.path().join("gone")).expect("remove");
    assert_eq!(undo(&e), "Undone: a.txt is back where it was.");
    assert!(from.exists());
}

#[test]
fn an_undo_never_lowers_my_confirmations_and_does_not_block_the_next_one() {
    let (_d, e, w) = rig();
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    let off = Change::Setting { key: "autopilot".into(), before: json!(true), after: json!(false) };
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 99, "autopilot off".into(), off));
    let said = undo(&e);
    assert!(said.contains("ask me directly"), "{said}");
    assert!(!e.ctx.gate.autopilot() && e.ctx.gate.pending().is_none());
    assert_eq!(undo(&e), "Undone: volume back to 40%.");
    assert_eq!(w.state().volume.0, 40);
}

#[test]
fn closing_by_pointing_is_listed_and_only_a_launch_counts_as_one() {
    use super::rewind::{capture, commit, Pre};
    let (_d, e, w) = rig();
    assert!(matches!(capture(&e, "desktop_control", &json!({ "op": "this", "verb": "close" })), Some(Pre::Kept(_))));
    assert!(matches!(capture(&e, "desktop_control", &json!({ "op": "throw" })), Some(Pre::Windows(_))));
    // a window that appears while another capability tiles is not its launch
    w.add(window(5, "notepad.exe", "notes", 0, 0, 600, 600));
    let args = json!({ "app": "notepad" });
    let out = kratos_core::CapabilityOutcome { ok: true, summary: "Tiled.".into(), data: json!({}), needs_confirmation: false };
    let lines = commit(&e, "war_room", Pre::Windows(Vec::new()), &args, &out);
    assert!(!lines.iter().any(|(_, c)| matches!(c, Change::Opened { .. })));
    let lines = commit(&e, "open_app", Pre::Windows(Vec::new()), &args, &out);
    assert!(lines.iter().any(|(_, c)| matches!(c, Change::Opened { .. })));
}

#[test]
fn a_setting_that_waits_for_the_hold_is_not_called_undone() {
    let (_d, e, _w) = rig();
    let on = Change::Setting { key: "receipts".into(), before: json!(false), after: json!(true) };
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 1, "receipts on".into(), on));
    let said = undo(&e);
    assert!(said.contains("waits for your hold") && !said.starts_with("Undone"), "{said}");
    assert!(e.ctx.gate.pending().is_some() && e.signature.history().receipts);
    assert!(with_journal(&e, |j| !j.entries[0].settled), "it can be asked for again");
}

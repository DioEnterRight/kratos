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

/// A second start of KRATOS over the same data folder.
fn restarted(d: &tempfile::TempDir, w: &std::sync::Arc<super::testworld::World>) -> (tempfile::TempDir, CapabilityEngine) {
    // task numbers come from the clock
    std::thread::sleep(std::time::Duration::from_millis(5));
    let (own, mut again) = crate::engine::test_support::engine_with(w.clone());
    again.data_dir = d.path().join("data");
    (own, again)
}

#[test]
fn undo_after_a_restart_takes_back_only_the_latest_request() {
    let (d, e, w) = rig();
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    let (_own, again) = restarted(&d, &w);
    again.signature.begin_task("mute the mic");
    run(&again, "computer_settings", json!({ "op": "mic", "mute": true }));
    let proof = run(&again, "macro_protocol", json!({ "op": "receipt" }));
    assert!(proof.starts_with("You asked: mute the mic."), "{proof}");
    assert_eq!(undo(&again), "Undone: microphone live again.");
    assert_eq!(w.state().volume.0, 90, "the request of the earlier start is untouched");
    assert_eq!(undo(&again), "Undone: volume back to 40%.");
}

#[test]
fn clearing_history_removes_the_files_in_every_memory_mode() {
    let (d, e, w) = rig();
    e.signature.begin_task("volume");
    run(&e, "audio_matrix", json!({ "op": "set", "percent": 90 }));
    let kept = |name: &str| e.data_dir().join(name).exists();
    assert!(kept("rewind.json") && kept("receipts.json"));
    let (_own, again) = restarted(&d, &w);
    run(&again, "cerebro_memory", json!({ "op": "mode", "mode": "short_term" }));
    run(&again, "macro_protocol", json!({ "op": "history_clear" }));
    assert!(!kept("rewind.json") && !kept("receipts.json"));
}

#[test]
fn what_did_you_change_lists_only_what_still_stands() {
    let (_d, e, _w) = rig();
    let ask = |e: &CapabilityEngine| run(e, "macro_protocol", json!({ "op": "changes" }));
    for n in 0..25 {
        with_journal(&e, |j| j.push(kratos_core::unix_ms(), n + 1, format!("change {n}"), Change::Cloak));
    }
    let said = ask(&e);
    assert!(said.starts_with("Latest first: change 24;") && said.contains("and 20 before that"), "{said}");
    with_journal(&e, |j| j.entries.iter_mut().skip(1).for_each(|x| x.settled = true));
    assert!(ask(&e).starts_with("Latest first: change 0. Say"), "{}", ask(&e));
    with_journal(&e, |j| j.entries[0].settled = true);
    assert_eq!(ask(&e), "Nothing I changed is left to take back.");
    run(&e, SETTINGS_TOOL, json!({ "op": "set", "key": "rewind_history", "value": false }));
    assert!(ask(&e).starts_with("Rewind is switched off"), "{}", ask(&e));
}

#[test]
fn sound_brightness_and_radios_say_what_really_came_back() {
    let (_d, e, w) = rig();
    let changes = |e: &CapabilityEngine| run(e, "macro_protocol", json!({ "op": "changes" }));
    e.signature.begin_task("mute");
    run(&e, "audio_matrix", json!({ "op": "mute" }));
    assert_eq!(undo(&e), "Undone: sound on again.");
    w.state().volume.1 = true;
    e.signature.begin_task("unmute");
    run(&e, "audio_matrix", json!({ "op": "unmute" }));
    assert!(changes(&e).starts_with("Latest first: unmuted the sound."), "{}", changes(&e));
    assert_eq!(undo(&e), "Undone: sound muted again.");

    e.signature.begin_task("bluetooth off");
    run(&e, "computer_settings", json!({ "op": "bluetooth", "on": false }));
    w.state().stuck_radios = true;
    assert_eq!(undo(&e), "Left alone: Windows left Bluetooth off.");
    w.state().stuck_radios = false;
    assert_eq!(undo(&e), "Undone: Bluetooth on again.", "it can be tried again");

    let mixed = Change::Brightness { before: 40, after: 60, mixed: true };
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 1, "brightness".into(), mixed));
    assert!(undo(&e).contains("the others had their own level"));
}

#[test]
fn a_picture_on_the_clipboard_is_not_promised_back_and_old_texts_drop_one_by_one() {
    let (_d, e, w) = rig();
    e.signature.begin_task("copy hello");
    run(&e, "clipboard_control", json!({ "op": "write", "text": "hello" }));
    assert!(undo(&e).starts_with("Can't undo: the clipboard held no text before"));
    assert_eq!(w.state().clipboard, "hello");
    for n in 0..9 {
        e.signature.keep_clipboard(n, format!("text {n}"));
    }
    assert!(!e.signature.has_clipboard(0) && e.signature.has_clipboard(1));
    assert_eq!(e.signature.take_clipboard(8).as_deref(), Some("text 8"));
}

#[test]
fn every_way_to_ask_for_a_change_is_recorded() {
    use super::rewind::{capture, Pre};
    let (d, e, w) = rig();
    w.add(window(1, "notepad.exe", "notes", 0, 0, 600, 600));
    let kept = |cap: &str, args: Value| matches!(capture(&e, cap, &args), Some(Pre::Kept(_)));
    for op in ["close", "quit", "exit", "kill", "force_close", "force_quit"] {
        assert!(kept("open_app", json!({ "op": op, "app": "x" })), "{op}");
    }
    for op in ["kill", "end", "terminate"] {
        assert!(kept("process_manager", json!({ "op": op, "name": "x" })), "{op}");
    }
    for op in ["sleep", "restart", "reboot", "shutdown", "shut_down", "lock"] {
        assert!(kept("power_controls", json!({ "op": op })), "{op}");
    }
    for op in ["plan", "power_plan", "performance", "overdrive", "high_performance", "balanced", "eco", "power_saver"] {
        assert!(matches!(capture(&e, "power_controls", &json!({ "op": op })), Some(Pre::PowerPlan(_))), "{op}");
    }
    for op in ["forget", "delete", "remove", "forget_all", "forget_everything", "wipe"] {
        assert!(kept("cerebro_memory", json!({ "op": op })), "{op}");
    }
    for op in ["tile", "arrange"] {
        assert!(matches!(capture(&e, "war_room", &json!({ "op": op })), Some(Pre::Windows(_))), "{op}");
    }
    for op in ["resize_image", "resize", "thumbnail"] {
        let made = capture(&e, "file_processor", &json!({ "op": op, "path": d.path().join("photo.jpg"), "size": 200 }));
        assert!(matches!(made, Some(Pre::Made(p)) if p.ends_with("photo-200.png")), "{op}");
    }
    let act = |action: Value| capture(&e, "desktop_control", &json!({ "op": "act", "action": action }));
    assert!(matches!(act(json!({ "type": "click", "x": 1, "y": 1 })), Some(Pre::Kept(why)) if why.contains("clicks")));
    assert!(matches!(act(json!({ "type": "shell", "command": "echo hi" })), Some(Pre::Kept(why)) if why.contains("command")));
    assert!(matches!(act(json!({ "type": "minimize_window", "title": "notes" })), Some(Pre::Windows(_))));
    assert!(matches!(act(json!({ "type": "open_app", "app": "zz" })), Some(Pre::Launch { .. })));
    assert!(act(json!({ "type": "wait", "ms": 1 })).is_none() && act(json!({ "type": "capability", "id": "x" })).is_none());
}

#[test]
fn files_moved_or_removed_by_the_motor_come_back() {
    let (d, e, _w) = rig();
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
    std::fs::write(&a, "x").expect("write");
    e.signature.begin_task("move it");
    run(&e, "desktop_control", json!({ "op": "act", "action": { "type": "file_move", "from": a, "to": b } }));
    assert!(b.exists());
    assert_eq!(undo(&e), "Undone: a.txt is back where it was.");
    e.signature.begin_task("bin it");
    run(&e, "desktop_control", json!({ "op": "act", "action": { "type": "file_delete", "path": a } }));
    assert!(!a.exists());
    assert_eq!(undo(&e), "Undone: a.txt is back where it was.");
    assert!(a.exists());
}

#[test]
fn undoing_a_restore_takes_the_file_that_came_back() {
    let (d, e, _w) = rig();
    let file = |dir: &str| d.path().join(dir).join("x.txt");
    for dir in ["one", "two"] {
        std::fs::create_dir_all(d.path().join(dir)).expect("dir");
        std::fs::write(file(dir), dir).expect("write");
        run(&e, "file_controller", json!({ "op": "trash", "path": file(dir) }));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    for _ in 0..2 {
        e.signature.begin_task("restore x.txt");
        run(&e, "file_controller", json!({ "op": "restore", "name": "x.txt" }));
    }
    assert!(file("one").exists() && file("two").exists());
    // the second restore brought back the older one
    assert_eq!(undo(&e), "Undone: x.txt is in the KRATOS trash again.");
    assert!(!file("one").exists() && file("two").exists());
}

#[test]
fn a_war_room_gives_back_every_window_and_the_power_plan() {
    let (_d, e, w) = rig();
    for id in 1..=3 {
        w.add(window(id, "notepad.exe", "notes", 10 * id as i32, 10, 600, 400));
    }
    e.signature.begin_task("war room");
    // the windows arrive one after the other
    run(&e, "war_room", json!({ "op": "engage" }));
    assert_eq!(w.state().plan, "high");
    let said = undo(&e);
    assert_eq!(said, "Undone 2 changes: your earlier power plan is back; 3 windows are back where they were.");
    assert_eq!(w.state().plan, "balanced");
    assert!((1..=3).all(|id| w.win(id).rect.x == 10 * id as i32));
}

#[test]
fn a_maximised_window_returns_to_its_own_screen() {
    use super::rewind::{commit, Pre};
    let (_d, e, w) = rig();
    let mut here = window(1, "chrome.exe", "Docs", 100, 100, 800, 600);
    here.state = WinState::Maximized;
    w.add(here.clone());
    w.state().windows[0].rect.x = 2020;
    let out = kratos_core::CapabilityOutcome { ok: true, summary: "Moved.".into(), data: json!({}), needs_confirmation: false };
    let lines = commit(&e, "desktop_control", Pre::Windows(vec![here]), &json!({ "op": "throw" }), &out);
    assert_eq!(lines.len(), 1, "the other screen is another place");
    with_journal(&e, |j| {
        for (what, change) in lines {
            j.push(kratos_core::unix_ms(), 1, what, change);
        }
    });
    assert_eq!(undo(&e), "Undone: Chrome is back where it was.");
    assert_eq!((w.win(1).rect.x, w.win(1).state), (100, WinState::Maximized));
}

#[test]
fn an_app_that_asks_before_closing_is_not_called_closed() {
    let (_d, e, w) = rig();
    w.state().launches.push(("zzapp".into(), window(0, "zzapp.exe", "Zz", 0, 0, 400, 300)));
    e.signature.begin_task("open zzapp");
    run(&e, "open_app", json!({ "op": "open", "app": "zzapp" }));
    w.state().refuse_close = true;
    assert_eq!(undo(&e), "Left alone: Zzapp is still open and may be asking about unsaved work.");
}

#[test]
fn sense_settings_go_back_and_an_unset_voice_is_not_guessed() {
    let (_d, e, _w) = rig();
    e.signature.begin_task("sounds off");
    run(&e, SETTINGS_TOOL, json!({ "op": "set", "key": "sounds", "value": false }));
    assert!(!e.sense.config().sounds);
    assert_eq!(undo(&e), "Undone: sounds back to on.");
    assert!(e.sense.config().sounds);
    let voice = Change::Setting { key: "tts_voice".into(), before: json!(""), after: json!("Microsoft Zira") };
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), 1, "voice".into(), voice));
    assert!(undo(&e).starts_with("Can't undo: no voice was chosen before"));
}

#[test]
fn one_file_is_one_file_and_a_huge_copy_is_not_called_changed() {
    let (d, e, _w) = rig();
    let desk = d.path().join("loose");
    std::fs::create_dir_all(&desk).expect("dir");
    std::fs::write(desk.join("a.png"), "x").expect("write");
    e.signature.begin_task("organize");
    run(&e, "file_controller", json!({ "op": "organize", "path": desk, "dry_run": false }));
    let said = run(&e, "macro_protocol", json!({ "op": "changes" }));
    assert!(said.contains("organised 1 file."), "{said}");
    let copy = super::rewind::Made { path: desk, empty_folder: false, print: None };
    with_journal(&e, |j| j.push(kratos_core::unix_ms(), u64::MAX, "copied".into(), Change::Made { items: vec![copy] }));
    assert_eq!(undo(&e), "Left alone: loose is too large for me to check, so I left it.");
}

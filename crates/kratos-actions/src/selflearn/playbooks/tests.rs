use super::*;
use crate::signature::testworld::{rig, window};
use kratos_core::autopilot::{enter, Origin};
use std::sync::Arc;

/// A request that sets the volume and writes a note to the clipboard.
fn ask(e: &CapabilityEngine, text: &str, percent: u64) {
    e.signature.begin_task(text);
    assert_eq!(begin(e, text), None);
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": percent })).ok);
    assert!(e.invoke("clipboard_control", &json!({ "op": "write", "text": "standup" })).ok);
}

fn next(e: &CapabilityEngine, text: &str) -> Option<Value> {
    e.signature.begin_task(text);
    begin(e, text)
}

fn books(e: &CapabilityEngine) -> Vec<Playbook> {
    load(&e.mind)
}

fn engine() -> (tempfile::TempDir, Arc<CapabilityEngine>) {
    let (d, e, _w) = rig();
    (d, e)
}

#[test]
fn a_checked_run_is_saved_with_slots_and_replayed_on_an_exact_match() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    let replayed = next(&e, "Quiet mode and copy retro.").expect("match");
    assert_eq!(books(&e)[0].goal, "quiet mode and copy {0}");
    assert!(!books(&e)[0].steps[1].args.to_string().contains("standup"));
    assert!(e.invoke("macro_protocol", &replayed).ok);
    assert_eq!(e.ctx.hooks.system_control("clipboard", &json!({ "op": "get" })).unwrap()["text"], "retro");
    assert!(next(&e, "tell me a joke").is_none());
    assert_eq!(books(&e).len(), 1, "replaying does not duplicate");
}

#[test]
fn unnamed_private_text_secrets_coordinates_and_unchecked_runs_are_not_saved() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and note it", 20); // "standup" is not in the request
    next(&e, "x");
    let token = format!("ghp_{}", "a1B2".repeat(9));
    ask(&e, &format!("quiet mode and copy standup with {token}"), 21);
    next(&e, "y");
    let clicked = json!({ "op": "click", "x": 1, "y": 2 });
    assert_eq!(take("click", "desktop_control", true, clicked), None);
    let mut run = Pending { asked: "do two things".into(), ..Pending::default() };
    let step = Ran {
        id: "audio_matrix".into(),
        args: json!({ "op": "set" }),
        ok: true,
        checked: false,
        changed: true,
        seen: false,
        front: String::new(),
    };
    run.ran = vec![step.clone(), step];
    assert!(build(&run).is_none(), "unchecked");
    assert!(books(&e).is_empty(), "{:?}", books(&e));
}

#[test]
fn undoing_a_run_keeps_it_from_being_saved_and_two_rejections_retire_it() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    assert!(next(&e, "undo that").is_none());
    assert!(e.invoke("macro_protocol", &json!({ "op": "rewind" })).ok);
    next(&e, "z");
    assert!(books(&e).is_empty());

    ask(&e, "quiet mode and copy standup", 25);
    next(&e, "z");
    assert!(next(&e, "no, not that").is_none());
    assert_eq!(reject(&e), Some(false));
    assert_eq!(reject(&e), Some(true));
    assert!(books(&e).is_empty());
}

#[test]
fn a_stale_step_stops_the_replay_and_says_what_is_already_done() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    next(&e, "z");
    let mut saved = books(&e);
    saved[0].steps[1] = Step { id: "audio_matrix".into(), args: json!({ "op": "preset", "name": "gone" }), ..Step::default() };
    store(&e.mind, &saved);
    let call = next(&e, "quiet mode and copy standup").expect("match");
    let out = e.invoke("macro_protocol", &call);
    assert!(!out.ok && out.summary.contains("Already done, do not repeat: Volume set to 20%"), "{}", out.summary);
}

#[test]
fn a_solved_failure_becomes_a_scar_and_the_hint_stays_in_budget() {
    let (_d, e) = engine();
    e.signature.begin_task("quiet mode and copy standup");
    assert!(!e.invoke("audio_matrix", &json!({ "op": "preset", "name": "gone" })).ok);
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": 20 })).ok);
    assert!(e.invoke("clipboard_control", &json!({ "op": "write", "text": "standup" })).ok);
    next(&e, "z");
    assert!(books(&e)[0].scars[0].contains("it did nothing"), "{:?}", books(&e)[0].scars);
    let block = crate::selflearn::prompt_block(&e.mind, "enable quiet mode and copy my note");
    assert!(block.contains("Playbook that worked before") && block.chars().count() <= crate::selflearn::PROMPT_BUDGET);
}

#[test]
fn an_off_the_record_run_leaves_no_playbook() {
    let (_d, e) = engine();
    e.mind.skip_next_capture();
    ask(&e, "quiet mode and copy standup", 20);
    e.mind.take_skip_capture();
    e.mind.take_skip_capture();
    next(&e, "z");
    assert!(books(&e).is_empty(), "{:?}", books(&e));
}

#[test]
fn a_wipe_takes_the_run_that_is_not_saved_yet() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    e.mind.forget_everything().unwrap();
    next(&e, "z");
    assert!(books(&e).is_empty(), "{:?}", books(&e));
    // the same when it had been saved while nobody was talking
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 25);
    flush(&e);
    assert_eq!(books(&e).len(), 1);
    e.mind.forget_everything().unwrap();
    next(&e, "z");
    assert!(books(&e).is_empty(), "{:?}", books(&e));
}

#[test]
fn memory_off_stores_nothing_and_slots_bind_only_exact_requests() {
    let (_d, e) = engine();
    assert!(e.invoke("cerebro_memory", &json!({ "op": "mode", "mode": "off" })).ok);
    ask(&e, "quiet mode and copy standup", 20);
    assert!(next(&e, "z").is_none() && books(&e).is_empty() && pending(&e).ran.is_empty());
    let one = vec![("{0}".to_string(), "rahul".to_string())];
    assert_eq!(bind("message {0} on slack", "message rahul on slack"), Some(one.clone()));
    assert_eq!(bind("message {0}", "message rahul"), Some(one));
    assert_eq!(bind("message {0} on slack", "message rahul on teams"), None);
    assert_eq!(bind("open notes", "open notes now"), None);
}

#[test]
fn a_replayed_step_still_asks_before_it_destroys() {
    let (d, e) = engine();
    let file = d.path().join("old.txt");
    std::fs::write(&file, "x").expect("write");
    let steps = vec![
        Step { id: "audio_matrix".into(), args: json!({ "op": "set", "percent": 20 }), ..Step::default() },
        Step { id: "file_controller".into(), args: json!({ "op": "trash", "path": file.to_string_lossy() }), ..Step::default() },
    ];
    store(&e.mind, &[Playbook { id: 7, goal: "tidy up".into(), steps, ..Playbook::default() }]);
    let call = next(&e, "tidy up").expect("match");
    let out = e.invoke("macro_protocol", &call);
    assert!(out.needs_confirmation && file.exists(), "{}", out.summary);
    next(&e, "z");
    assert_eq!(books(&e)[0].steps.len(), 2, "half a run never replaces it");
}

#[test]
fn a_quiet_or_quitting_run_is_saved_and_can_still_be_rejected() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    flush_quiet(&e);
    assert!(books(&e).is_empty(), "not quiet yet");
    flush_after(&e, Duration::ZERO);
    assert_eq!(books(&e).len(), 1);
    // a later step of the same request replaces it
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": 30 })).ok);
    flush(&e);
    assert_eq!((books(&e).len(), books(&e)[0].steps.len()), (1, 3));
    // taken back before anything else was asked: gone, not merely marked
    assert_eq!(reject(&e), Some(false));
    assert!(books(&e).is_empty());

    ask(&e, "quiet mode and copy standup", 20);
    flush(&e);
    assert!(!e.invoke("audio_matrix", &json!({ "op": "preset", "name": "gone" })).ok);
    flush(&e);
    assert!(books(&e).is_empty(), "a later failure spoils it");
}

/// One step's arguments as they would be saved for the request `goal`.
fn take(goal: &str, cap: &str, seen: bool, args: Value) -> Option<Value> {
    Slots { goal: goal.into(), values: Vec::new() }.take(cap, seen, "", &args)
}

#[test]
fn only_the_users_own_turn_is_recorded() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    let louder = json!({ "op": "set", "percent": 90 });
    for origin in [Origin::Mcp, Origin::Relay, Origin::Phone, Origin::Routine, Origin::Unknown] {
        let _o = enter(origin);
        assert!(e.invoke("audio_matrix", &louder).ok);
    }
    // a thread that works for something else, even with a local origin
    let other = e.clone();
    std::thread::spawn(move || {
        let _o = enter(Origin::Hud);
        assert!(other.invoke("audio_matrix", &json!({ "op": "set", "percent": 91 })).ok);
    })
    .join()
    .expect("thread");
    assert_eq!(pending(&e).ran.len(), 2);
    // a worker of the turn joins it
    let worker = e.clone();
    std::thread::spawn(move || {
        let _o = enter(Origin::Voice);
        worker.signature.join_task();
        assert!(worker.invoke("audio_matrix", &json!({ "op": "get" })).ok);
    })
    .join()
    .expect("thread");
    assert_eq!(pending(&e).ran.len(), 3);
}

#[test]
fn others_can_neither_run_nor_reject_a_playbook() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    let call = next(&e, "quiet mode and copy retro").expect("match");
    for origin in [Origin::Mcp, Origin::Relay, Origin::Phone, Origin::Routine] {
        let _o = enter(origin);
        for args in [call.clone(), json!({ "op": "playbook_reject" }), json!({ "op": "playbook_delete", "id": 1 })] {
            assert!(!e.invoke("macro_protocol", &args).ok, "{origin:?} {args}");
        }
    }
    assert_eq!((books(&e).len(), books(&e)[0].strikes), (1, 0));
}

#[test]
fn a_stop_ends_a_replay_without_a_strike() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    let call = next(&e, "quiet mode and copy retro").expect("match");
    let app = json!({ "op": "type", "text": "x" });
    let mut saved = books(&e);
    // the second step waits for an app that never comes: the Stop lands there
    saved[0].steps[1] = Step { id: "desktop_control".into(), args: app, app: "zzapp".into() };
    store(&e.mind, &saved);
    let stopper = e.clone();
    let stop = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        stopper.guard.stopped();
    });
    let started = Instant::now();
    let out = e.invoke("macro_protocol", &call);
    stop.join().expect("thread");
    assert!(!out.ok && out.summary.contains("do not repeat"), "{}", out.summary);
    assert!(started.elapsed() < Duration::from_millis(1200), "{:?}", started.elapsed());
    assert_eq!(books(&e)[0].strikes, 0);
}

#[test]
fn a_stopped_held_or_cut_short_run_is_never_saved() {
    let spoilers: [fn(&CapabilityEngine, &std::path::Path); 4] = [
        |_, _| {},
        |e, _| {
            e.guard.stopped();
        },
        |e, file| {
            assert!(e.invoke("file_controller", &json!({ "op": "trash", "path": file.to_string_lossy() })).needs_confirmation);
            e.ctx.gate.cancel_local(None);
        },
        |e, _| discard(e),
    ];
    for (i, spoil) in spoilers.into_iter().enumerate() {
        let (d, e) = engine();
        let file = d.path().join("old.txt");
        std::fs::write(&file, "x").expect("write");
        ask(&e, "quiet mode and copy standup", 20);
        spoil(&e, &file);
        flush(&e);
        next(&e, "z");
        assert_eq!(books(&e).len(), usize::from(i == 0), "spoiler {i}");
    }
    // what was saved during the turn goes too
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    flush(&e);
    assert_eq!(books(&e).len(), 1);
    discard(&e);
    assert!(books(&e).is_empty());
}

#[test]
fn a_step_that_can_never_be_repeated_spoils_the_run() {
    let (_d, e) = engine();
    ask(&e, "quiet mode and copy standup", 20);
    assert!(e.invoke_confirmed("system_command", &json!({ "op": "run", "command": "echo x" })).ok);
    next(&e, "z");
    assert!(books(&e).is_empty(), "a recipe with a hole in it");
    assert!(unrepeatable("power_controls", &json!({ "op": "lock" })));

    // looking a fact up on the way leaves no hole
    assert!(!unrepeatable("cerebro_memory", &json!({ "op": "recall", "query": "x" })));
    assert!(unrepeatable("cerebro_memory", &json!({ "op": "remember", "content": "x" })));
}

#[test]
fn text_is_a_shape_a_checked_control_or_a_slot() {
    let control = json!({ "op": "ui_act", "name": "Compose", "action": "click" });
    assert_eq!(take("write a mail", "desktop_control", true, control.clone()), Some(control.clone()));
    assert_eq!(take("write a mail", "desktop_control", false, control), None, "nobody checked that name");
    let by_id = json!({ "op": "ui_act", "id": 7 });
    assert_eq!(take("write a mail", "desktop_control", true, by_id), None, "an id only fits one snapshot");
    // a contact the request names is a slot, a name inside a word is not
    let chat = json!({ "op": "ui_act", "name": "Rahul" });
    assert_eq!(take("open the chat with rahul", "desktop_control", true, chat.clone()).expect("slot")["name"], "{0}");
    assert_eq!(take("open the chat with rahuls", "desktop_control", false, chat), None);
    for private in [
        json!({ "script": "alert(1)" }),
        json!({ "nickname": "Bo" }),
        json!({ "number": 9876543210u64 }),
        json!({ "app": "C:\\Users\\me\\a.exe" }),
    ] {
        assert_eq!(take("do the thing", "web_autopilot", true, private.clone()), None, "{private}");
    }
}

#[test]
fn a_pattern_stands_on_words_of_its_own() {
    for goal in ["message {0} on slack", "tidy up", "quiet mode and copy {0}"] {
        assert!(anchored(goal), "{goal}");
    }
    for goal in ["{0}", "text {0}", "send now {0} {1}", "do it again", "send that to {0}"] {
        assert!(!anchored(goal), "{goal}");
    }
}

#[test]
fn a_request_with_the_wake_word_matches_its_own_playbook_and_keeps_capitals() {
    let (_d, e) = engine();
    ask(&e, "Hey Kratos, quiet mode and copy standup please", 20);
    let call = next(&e, "Kratos, quiet mode and copy Retro Notes").expect("match");
    assert!(e.invoke("macro_protocol", &call).ok);
    assert_eq!(e.ctx.hooks.system_control("clipboard", &json!({ "op": "get" })).unwrap()["text"], "Retro Notes");
}

#[test]
fn typing_waits_for_the_app_it_was_made_for() {
    let (_d, e, w) = rig();
    let mut mail = window(1, "mail.exe", "Inbox", 0, 0, 600, 600);
    mail.focused = true;
    w.add(mail);
    e.signature.begin_task("write a mail");
    let type_it = json!({ "op": "type", "text": "hello" });
    assert_eq!(front_before(&e, "desktop_control", &type_it), "mail");
    assert!(in_front(&e, "mail", e.guard.stop_generation()));

    let step = Step { id: "desktop_control".into(), args: type_it, app: "chat".into() };
    store(&e.mind, &[Playbook { id: 3, goal: "say hello there now".into(), steps: vec![step], ..Playbook::default() }]);
    e.signature.begin_task("say hello there now");
    let out = e.invoke("macro_protocol", &json!({ "op": "playbook_run", "id": 3, "asked": "say hello there now" }));
    assert!(!out.ok && out.summary.contains("chat is not in front"), "{}", out.summary);
    assert_eq!(books(&e)[0].strikes, 0, "another app in front is no fault of the playbook");
}

#[test]
fn a_held_step_says_what_is_left() {
    let (d, e) = engine();
    let file = d.path().join("old.txt");
    std::fs::write(&file, "x").expect("write");
    let steps = vec![
        Step { id: "file_controller".into(), args: json!({ "op": "trash", "path": file.to_string_lossy() }), ..Step::default() },
        Step { id: "audio_matrix".into(), args: json!({ "op": "set", "percent": 20 }), ..Step::default() },
    ];
    store(&e.mind, &[Playbook { id: 7, goal: "tidy up".into(), steps, ..Playbook::default() }]);
    let call = next(&e, "tidy up").expect("match");
    let out = e.invoke("macro_protocol", &call);
    assert!(out.needs_confirmation && out.summary.contains("Not done yet: audio_matrix set"), "{}", out.summary);
    assert!(out.data["left"].as_str().is_some_and(|l| l.contains("audio_matrix set")));
    assert!(serde_json::from_value::<kratos_core::ConfirmView>(out.data).is_ok(), "still the card");
}

#[test]
fn a_takeover_ends_a_replay_without_a_strike() {
    let (_d, e, w) = rig();
    ask(&e, "quiet mode and copy standup", 20);
    let call = next(&e, "quiet mode and copy retro").expect("match");
    w.state().volume = (70, false);
    let gate = e.ctx.gate.clone();
    let _fence = kratos_core::fence::arm(&gate, gate.begin_run().expect("run"));
    // the user grabs the mouse: the run is cancelled, no Stop was said
    gate.cancel_run();
    let out = e.invoke("macro_protocol", &call);
    assert!(!out.ok && out.summary.contains("Nothing was changed yet"), "{}", out.summary);
    assert_eq!(w.state().volume.0, 70, "a step without input does not run either");
    assert_eq!(books(&e)[0].strikes, 0);
}

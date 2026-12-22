use super::*;
use crate::signature::testworld::rig;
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
    assert_eq!(slotted(&clicked, &mut String::new(), &mut 0, ""), None);
    let mut run = Pending { asked: "do two things".into(), ..Pending::default() };
    let step = Ran { id: "audio_matrix".into(), args: json!({ "op": "set" }), ok: true, checked: false, changed: true };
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
    saved[0].steps[1] = Step { id: "audio_matrix".into(), args: json!({ "op": "preset", "name": "gone" }) };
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
        Step { id: "audio_matrix".into(), args: json!({ "op": "set", "percent": 20 }) },
        Step { id: "file_controller".into(), args: json!({ "op": "trash", "path": file.to_string_lossy() }) },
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

use super::*;
use crate::signature::testworld::{rig, window, World};
use std::sync::Arc;

fn run(e: &CapabilityEngine, op: &str) -> String {
    let out = e.invoke("workspace_matrix", &json!({ "op": op }));
    assert!(out.ok, "{op}: {}", out.summary);
    out.summary
}

fn busy() -> (tempfile::TempDir, Arc<CapabilityEngine>, Arc<World>) {
    let (d, e, w) = rig();
    w.add(window(1, "notepad.exe", "notes", 0, 0, 600, 600));
    let mut max = window(2, "chrome.exe", "Docs", 0, 0, 1920, 1040);
    max.state = WinState::Maximized;
    max.focused = true;
    w.add(max);
    let mut parked = window(3, "mspaint.exe", "art", 0, 0, 300, 300);
    parked.state = WinState::Minimized;
    w.add(parked);
    w.state().playing = true;
    (d, e, w)
}

#[test]
fn cloak_then_uncloak_restores_exactly_what_it_changed() {
    let (_d, e, w) = busy();
    assert_eq!(run(&e, "cloak"), "Cloaked: 2 windows away, sound muted, media paused, alerts held.");
    assert!(w.state().windows.iter().all(|x| x.state == WinState::Minimized));
    assert!(w.state().volume.1 && !w.state().playing && e.proactive.dnd());
    assert!(run(&e, "cloak").starts_with("Already cloaked"));

    assert_eq!(run(&e, "uncloak"), "Uncloaked: 2 windows back.");
    assert_eq!(w.win(1).state, WinState::Normal);
    assert_eq!(w.win(2).state, WinState::Maximized);
    assert_eq!(w.win(3).state, WinState::Minimized, "it was already down before cloak");
    assert!(!w.state().volume.1 && w.state().playing && !e.proactive.dnd());
    assert_eq!(w.state().focused.last(), Some(&2));
    assert_eq!(run(&e, "uncloak"), "Nothing is cloaked.");
}

#[test]
fn what_you_changed_while_cloaked_stays_yours() {
    let (_d, e, w) = busy();
    w.state().volume.1 = true; // muted before
    w.state().playing = false;
    e.proactive.set_dnd(true);
    assert_eq!(run(&e, "cloak"), "Cloaked: 2 windows away.");
    w.state().windows.retain(|x| x.id != 1); // closed meanwhile
    assert_eq!(run(&e, "uncloak"), "Uncloaked: 1 windows back.");
    assert!(w.state().volume.1, "was muted before cloak: stays muted");
    assert!(!w.state().playing && e.proactive.dnd());
}

#[test]
fn uncloak_works_after_a_restart_and_undo_reaches_it() {
    let (_d, e, w) = busy();
    e.signature.begin_task("cloak");
    run(&e, "cloak");
    // a new engine over the same memory database
    let mut ctx = e.ctx.clone();
    ctx.bus = kratos_core::EventBus::sink();
    let mut again = CapabilityEngine::new(ctx);
    again.data_dir = e.data_dir().to_path_buf();
    assert_eq!(run(&again, "uncloak"), "Uncloaked: 2 windows back.");
    assert_eq!(w.win(2).state, WinState::Maximized);

    e.signature.begin_task("cloak again");
    run(&e, "cloak");
    let undone = e.invoke("macro_protocol", &json!({ "op": "rewind" }));
    assert_eq!(undone.summary, "Undone: uncloaked, 2 windows back.");
    assert!(!is_cloaked(&e));
}

#[test]
fn a_stop_ends_uncloak_and_it_can_be_finished_later() {
    let (_d, e, w) = busy();
    run(&e, "cloak");
    e.ctx.gate.hard_stop();
    assert!(uncloak(&e).is_err());
    assert!(w.state().windows.iter().all(|x| x.state == WinState::Minimized));
    e.ctx.gate.clear_stop_locally();
    assert_eq!(run(&e, "uncloak"), "Uncloaked: 2 windows back.");
}

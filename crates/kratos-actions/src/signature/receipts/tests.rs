use super::*;
use crate::signature::testworld::rig;
use kratos_core::autopilot::{enter, Origin};

fn prove(e: &CapabilityEngine) -> String {
    e.invoke("macro_protocol", &json!({ "op": "receipt" })).summary
}

/// Asked for here, done only by the held card.
fn held(e: &CapabilityEngine, cap: &str, args: &Value) {
    let before = prove(e);
    let asked = e.invoke(cap, args);
    assert!(asked.needs_confirmation, "{}", asked.summary);
    assert_eq!(prove(e), before, "nothing changes before the hold");
    let ticket = e.ctx.gate.confirm_local(&e.ctx.gate.pending().expect("card").id).expect("ticket");
    // the app runs a held card on a thread without an origin
    let _o = enter(Origin::Unknown);
    let done = e.execute_ticket_action(ticket.action()).expect("runs");
    assert!(done.ok, "{}", done.summary);
}

#[test]
fn a_receipt_says_what_was_asked_done_and_checked() {
    let (_d, e, _w) = rig();
    assert_eq!(prove(&e), "I haven't done anything to show yet.");
    e.signature.begin_task("turn the volume to 30");
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": 30 })).ok);
    assert!(e.invoke("audio_matrix", &json!({ "op": "get" })).ok);
    assert!(!e.invoke("audio_matrix", &json!({ "op": "preset", "name": "nonsense" })).ok);
    let said = prove(&e);
    assert!(said.starts_with("You asked: turn the volume to 30. Volume set to 30% (read back afterwards)."), "{said}");
    assert!(said.contains("(read directly)") && said.contains("(failed)") && said.contains("1 failed."), "{said}");
    assert!(said.ends_with("\"Undo that\" takes it back."), "{said}");
    // asking about the past does not become part of it
    assert_eq!(prove(&e), said);
}

#[test]
fn an_unchecked_step_is_called_unchecked_and_secrets_are_removed() {
    let (_d, e, _w) = rig();
    let token = format!("ghp_{}", "a1B2".repeat(9));
    e.signature.begin_task(&format!("copy my token {token}"));
    assert!(e.invoke("clipboard_control", &json!({ "op": "write", "text": "x" })).ok);
    assert!(e.invoke_confirmed("system_command", &json!({ "op": "run", "command": "echo hi" })).ok);
    let said = prove(&e);
    assert!(said.contains("not checked") && said.contains("1 I couldn't verify."), "{said}");
    assert!(!said.contains(&token), "{said}");
    let file = std::fs::read_to_string(e.data_dir().join("receipts.json")).expect("saved");
    assert!(!file.contains(&token), "{file}");
}

#[test]
fn clipboard_text_and_command_output_are_neither_kept_nor_spoken() {
    let (_d, e, w) = rig();
    w.state().clipboard = "blue heron".into();
    e.signature.begin_task("read my clipboard and run it");
    let read = e.invoke("clipboard_control", &json!({ "op": "read" }));
    assert!(read.ok, "{}", read.summary);
    let ran = e.invoke_confirmed("system_command", &json!({ "op": "run", "command": "echo grey owl" }));
    assert!(ran.ok, "{}", ran.summary);
    let mut kept = prove(&e) + &e.invoke("macro_protocol", &json!({ "op": "changes" })).summary;
    for file in ["receipts.json", "rewind.json"] {
        kept += &std::fs::read_to_string(e.data_dir().join(file)).expect("saved");
    }
    assert!(!kept.contains("blue heron") && !kept.contains("grey owl"), "{kept}");
}

#[test]
fn only_the_owner_at_this_pc_can_end_or_clear_the_record() {
    let (_d, e, _w) = rig();
    let settings = kratos_core::autopilot::SETTINGS_TOOL;
    let calls = [
        ("macro_protocol", json!({ "op": "history_clear" })),
        (settings, json!({ "op": "set", "key": "receipts", "value": false })),
        (settings, json!({ "op": "set", "key": "rewind_history", "value": false })),
    ];
    for origin in [Origin::Mcp, Origin::Relay, Origin::Routine, Origin::Unknown] {
        let _o = enter(origin);
        for (cap, args) in &calls {
            let out = e.invoke(cap, args);
            assert!(!out.ok && !out.needs_confirmation && e.ctx.gate.pending().is_none(), "{origin:?} {args}: {}", out.summary);
        }
    }
    let on = e.signature.history();
    assert!(on.receipts && on.rewind);
}

#[test]
fn switched_off_or_cleared_keeps_nothing() {
    let (_d, e, _w) = rig();
    e.signature.begin_task("volume");
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": 30 })).ok);
    held(&e, "macro_protocol", &json!({ "op": "history_clear" }));
    assert_eq!(prove(&e), "I haven't done anything to show yet.");
    held(&e, kratos_core::autopilot::SETTINGS_TOOL, &json!({ "op": "set", "key": "receipts", "value": false }));
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": 50 })).ok);
    assert_eq!(prove(&e), "Receipts are switched off.");
    assert!(with_book(&e, |b| b.receipts.is_empty()));
}

#[test]
fn old_receipts_drop_off() {
    let mut book = Book::default();
    let step = ReceiptStep { what: "x".into(), ok: true, checked: String::new(), undoable: false };
    for id in 0..(KEEP as u64 + 5) {
        book.add(id, id, "ask", step.clone());
    }
    assert_eq!((book.receipts.len(), book.receipts[0].id), (KEEP, 5));
}

#[test]
fn a_later_failure_is_kept_when_the_receipt_is_full() {
    let mut book = Book::default();
    let step = |what: &str, ok: bool| ReceiptStep {
        what: what.into(),
        ok,
        checked: if ok { "read directly" } else { "" }.into(),
        undoable: false,
    };
    for _ in 0..MAX_STEPS {
        book.add(1, 1, "a long task", step("fine", true));
    }
    let receipt = book.add(1, 1, "a long task", step("broken", false));
    assert_eq!((receipt.steps.len(), receipt.failed()), (MAX_STEPS, 1));
    assert!(!say(&receipt).contains("Everything checked out"), "{}", say(&receipt));
    let kept = book.add(1, 1, "a long task", step("fine too", true));
    assert_eq!(kept, receipt, "a good step pushes nothing out");
}

#[test]
fn five_steps_leave_one_more_step() {
    let mut book = Book::default();
    let step = ReceiptStep { what: "x".into(), ok: true, checked: "read directly".into(), undoable: false };
    let mut said = String::new();
    for _ in 0..5 {
        said = say(&book.add(1, 1, "ask", step.clone()));
    }
    assert!(said.contains("And 1 more step. "), "{said}");
}

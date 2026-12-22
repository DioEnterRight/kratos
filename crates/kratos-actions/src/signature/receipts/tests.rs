use super::*;
use crate::signature::testworld::rig;

fn prove(e: &CapabilityEngine) -> String {
    e.invoke("macro_protocol", &json!({ "op": "receipt" })).summary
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
fn switched_off_or_cleared_keeps_nothing() {
    let (_d, e, _w) = rig();
    e.signature.begin_task("volume");
    assert!(e.invoke("audio_matrix", &json!({ "op": "set", "percent": 30 })).ok);
    assert!(e.invoke("macro_protocol", &json!({ "op": "history_clear" })).ok);
    assert_eq!(prove(&e), "I haven't done anything to show yet.");
    let off = e.invoke(kratos_core::autopilot::SETTINGS_TOOL, &json!({ "op": "set", "key": "receipts", "value": false }));
    assert!(off.ok, "{}", off.summary);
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

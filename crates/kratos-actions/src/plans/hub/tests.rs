use super::*;
use crate::engine::test_support::engine_with;
use crate::plans::watch::tests::Desk;
use std::path::Path;

fn setup(desk: Desk) -> (tempfile::TempDir, Arc<Desk>, CapabilityEngine) {
    let desk = Arc::new(desk);
    let (dir, e) = engine_with(desk.clone());
    e.plans.with_store(PlanStore::open(&dir.path().join("cerebro.db")).unwrap());
    (dir, desk, e)
}

/// The same desk after a restart: a new engine over the same database file.
fn restart(dir: &Path, desk: &Arc<Desk>) -> (tempfile::TempDir, CapabilityEngine) {
    let (d, e) = engine_with(desk.clone());
    e.plans.with_store(PlanStore::open(&dir.join("cerebro.db")).unwrap());
    (d, e)
}

fn create(e: &CapabilityEngine, args: Value) -> i64 {
    let mut args = args;
    args["op"] = json!("plan_create");
    let out = e.invoke_confirmed("macro_protocol", &args);
    assert!(out.ok, "{}", out.summary);
    out.data["id"].as_i64().unwrap()
}

fn plan(e: &CapabilityEngine, id: i64) -> (PlanRow, Vec<PlanStepRow>) {
    e.plans.get(id).unwrap().unwrap()
}

fn step_status(e: &CapabilityEngine, id: i64, key: &str) -> String {
    plan(e, id).1.into_iter().find(|s| s.key == key).unwrap().status
}

/// Tick once a second of simulated time until the plan ends or `secs` pass.
fn run_for(e: &CapabilityEngine, id: i64, start: i64, secs: i64) -> i64 {
    let mut now = start;
    while now < start + secs * 1000 {
        e.plans.tick_at(e, now);
        if !plan(e, id).0.is_active() {
            break;
        }
        now += 1000;
    }
    now
}

fn clip(text: &str) -> Value {
    json!({"kind": "capability", "id": "clipboard_control", "args": {"op": "write", "text": text}})
}

fn clipboard(desk: &Desk) -> Vec<String> {
    desk.clipboard.lock().unwrap().clone()
}

#[test]
fn creating_a_plan_needs_the_local_confirmation_and_valid_steps() {
    let (_d, _desk, e) = setup(Desk::default());
    let args = json!({"op": "plan_create", "goal": "say hi", "steps": [{"kind": "say", "text": "hi"}]});
    let out = e.invoke("macro_protocol", &args);
    assert!(out.needs_confirmation, "{}", out.summary);
    let card = e.ctx.gate.pending_view().unwrap();
    assert!(card.summary.contains("Start long task \"say hi\"") && card.summary.contains("say \"hi\""), "{}", card.summary);
    assert!(e.plans.list(10).unwrap().is_empty(), "nothing is stored before the confirmation");
    let cycle = json!({"op": "plan_create", "goal": "loop", "steps": [
        {"key": "a", "kind": "say", "text": "a", "after": ["b"]},
        {"key": "b", "kind": "say", "text": "b", "after": ["a"]}
    ]});
    let out = e.invoke("macro_protocol", &cycle);
    assert!(!out.ok && !out.needs_confirmation && out.summary.contains("cycle"), "{}", out.summary);
    let ticket = e.ctx.gate.confirm_local(&card.id).unwrap();
    let out = e.execute_ticket_action(ticket.action()).unwrap();
    assert!(out.ok, "{}", out.summary);
    assert_eq!(e.plans.list(10).unwrap().len(), 1);
}

#[test]
fn a_plan_runs_its_dag_in_dependency_order_and_finishes() {
    let (_d, desk, e) = setup(Desk::default());
    let id = create(
        &e,
        json!({"goal": "copy three", "steps": [
            {"key": "last", "after": ["a", "b"], "kind": "capability", "id": "clipboard_control", "args": {"op": "write", "text": "three"}},
            {"key": "a", "after": [], "kind": "capability", "id": "clipboard_control", "args": {"op": "write", "text": "one"}},
            {"key": "b", "after": ["a"], "kind": "say", "text": "two"}
        ]}),
    );
    assert_eq!(plan(&e, id).0.status, "pending");
    run_for(&e, id, now_ms(), 30);
    let (p, steps) = plan(&e, id);
    assert_eq!(p.status, "done", "{}", p.detail);
    assert_eq!(clipboard(&desk), ["one", "three"]);
    assert_eq!(desk.said.lock().unwrap().clone(), ["two"]);
    assert!(steps.iter().all(|s| s.status == "done" && s.attempts == 1 && s.checkpoint_ms.is_some()));
    let status = e.invoke("macro_protocol", &json!({"op": "plan_status", "id": id}));
    assert!(status.ok && status.summary.contains("3/3 steps done"), "{}", status.summary);
    let list = e.invoke("macro_protocol", &json!({"op": "plans"}));
    assert!(list.summary.contains("copy three [done]"), "{}", list.summary);
}

#[test]
fn a_restart_resumes_at_the_checkpoint_without_repeating_side_effects() {
    let (dir, desk, e) = setup(Desk::chat("Me: first"));
    let id = create(
        &e,
        json!({"goal": "send three lines", "steps": [
            clip("first"),
            {"kind": "capability", "id": "clipboard_control", "args": {"op": "write", "text": "second"},
             "verify": {"kind": "text_appears", "text": "second sent", "window": "WhatsApp"}},
            clip("third"),
            {"kind": "capability", "id": "system_monitor", "args": {}, "side_effect": false}
        ]}),
    );
    let t0 = now_ms();
    e.plans.tick_at(&e, t0);
    assert_eq!(clipboard(&desk), ["first"]);
    assert_eq!(step_status(&e, id, "1"), "done");
    // KRATOS dies while step 2 runs: the checkpoint says `running`, the
    // clipboard already changed, the result was never written.
    let store = PlanStore::open(&dir.path().join("cerebro.db")).unwrap();
    let mut row = store.steps(id).unwrap().into_iter().find(|s| s.key == "2").unwrap();
    row.status = "running".into();
    row.attempts = 1;
    row.started_ms = Some(t0 + 500);
    store.save_step(&row).unwrap();
    desk.clipboard.lock().unwrap().push("second".into());
    drop(e);

    let (_d2, e) = restart(dir.path(), &desk);
    e.plans.tick_at(&e, t0 + 2_000);
    let (p, steps) = plan(&e, id);
    assert_eq!(steps[1].status, "uncertain", "a side effect caught mid-flight is never assumed done or failed");
    assert!(steps[1].evidence.contains("outcome is unknown"));
    assert_eq!(p.status, "waiting");
    assert_eq!(clipboard(&desk), ["first", "second"], "nothing was repeated blind");
    run_for(&e, id, t0 + 3_000, 40);
    assert_eq!(step_status(&e, id, "2"), "uncertain", "still no proof on screen");
    assert_eq!(clipboard(&desk), ["first", "second"]);
    // The chat now shows the line: the next look proves the step happened.
    desk.set_chat("Me: first\nMe: second sent");
    run_for(&e, id, t0 + 60_000, 60);
    let (p, steps) = plan(&e, id);
    assert_eq!(p.status, "done", "{}", p.detail);
    assert!(steps[1].evidence.starts_with("verified on screen"), "{}", steps[1].evidence);
    assert_eq!(clipboard(&desk), ["first", "second", "third"], "each side effect ran exactly once");
    assert_eq!(steps.iter().map(|s| s.attempts).collect::<Vec<_>>(), [1, 1, 1, 1]);
}

#[test]
fn an_uncertain_step_without_a_check_waits_for_a_decision_and_read_only_steps_rerun() {
    let (dir, desk, e) = setup(Desk::default());
    let id = create(
        &e,
        json!({"goal": "two", "steps": [clip("send"), {"kind": "capability", "id": "system_monitor", "side_effect": false}, clip("after")]}),
    );
    let store = PlanStore::open(&dir.path().join("cerebro.db")).unwrap();
    let mut row = store.steps(id).unwrap().remove(0);
    row.status = "running".into();
    store.save_step(&row).unwrap();
    drop(e);
    let (_d2, e) = restart(dir.path(), &desk);
    let t0 = now_ms();
    run_for(&e, id, t0, 20);
    assert_eq!(step_status(&e, id, "1"), "uncertain");
    assert!(clipboard(&desk).is_empty());
    let status = e.invoke("macro_protocol", &json!({"op": "plan_status", "id": id}));
    assert!(status.summary.contains("step 1 uncertain"), "{}", status.summary);
    // Somebody looked: it did not go out, so run it again on purpose.
    let out = e.invoke("macro_protocol", &json!({"op": "plan_resolve", "id": id, "step": "1", "as": "retry"}));
    assert!(out.ok, "{}", out.summary);
    let out = e.invoke("macro_protocol", &json!({"op": "plan_resolve", "id": id, "step": "1", "as": "done"}));
    assert!(!out.ok, "only an uncertain step can be resolved");
    run_for(&e, id, t0 + 30_000, 20);
    assert_eq!(plan(&e, id).0.status, "done");
    assert_eq!(clipboard(&desk), ["send", "after"]);

    // A read-only step caught mid-flight simply runs again.
    let id2 = create(&e, json!({"goal": "look", "steps": [{"kind": "capability", "id": "system_monitor", "side_effect": false}]}));
    let mut row = store.steps(id2).unwrap().remove(0);
    row.status = "running".into();
    store.save_step(&row).unwrap();
    drop(e);
    let (_d3, e) = restart(dir.path(), &desk);
    run_for(&e, id2, now_ms(), 10);
    let (p, steps) = plan(&e, id2);
    assert_eq!((p.status.as_str(), steps[0].status.as_str(), steps[0].attempts), ("done", "done", 1));
}

#[test]
fn watch_until_is_satisfied_by_a_new_answer_without_busy_polling() {
    let (_d, desk, e) = setup(Desk::chat("Pepper: dinner?\nMe: yes, at eight"));
    let id = create(
        &e,
        json!({"goal": "wait for Pepper", "steps": [
            {"kind": "watch_until", "until": {"kind": "text_appears", "text": "Pepper:", "window": "WhatsApp"}, "timeout_secs": 3600, "interval_secs": 5, "max_interval_secs": 60},
            {"kind": "say", "text": "Pepper answered"}
        ]}),
    );
    let t0 = now_ms();
    let t = run_for(&e, id, t0, 600);
    assert_eq!(t, t0 + 600_000, "still waiting after ten quiet minutes");
    assert_eq!(step_status(&e, id, "1"), "watching");
    assert_eq!(plan(&e, id).0.status, "waiting");
    let polls = desk.snapshots.load(std::sync::atomic::Ordering::SeqCst);
    assert!(polls < 40, "the watch backs off while nothing moves ({polls} polls in 600 s)");
    desk.set_chat("Pepper: dinner?\nMe: yes, at eight\nPepper: perfect");
    run_for(&e, id, t, 120);
    let (p, steps) = plan(&e, id);
    assert_eq!(p.status, "done", "{}", p.detail);
    assert!(steps[0].evidence.contains("appeared"), "{}", steps[0].evidence);
    assert_eq!(desk.said.lock().unwrap().clone(), ["Pepper answered"]);
}

#[test]
fn reply_until_they_answer_loops_a_bounded_number_of_times_then_times_out() {
    let (_d, desk, e) = setup(Desk::chat("Me: hello?"));
    let id = create(
        &e,
        json!({"goal": "nudge until they answer", "max_iterations": 2, "steps": [
            {"key": "nudge", "kind": "capability", "id": "clipboard_control", "args": {"op": "write", "text": "nudge"}},
            {"key": "wait", "kind": "watch_until", "until": {"kind": "text_appears", "text": "Pepper:", "window": "WhatsApp"},
             "timeout_secs": 60, "retry_from": "nudge"}
        ]}),
    );
    run_for(&e, id, now_ms(), 1200);
    let (p, steps) = plan(&e, id);
    assert_eq!(p.status, "failed", "{}", p.detail);
    assert!(p.detail.contains("no sign that"), "{}", p.detail);
    assert_eq!(clipboard(&desk), ["nudge", "nudge", "nudge"], "first try plus max_iterations loops, never more");
    assert_eq!(steps[1].iterations, 2);

    // on_timeout = continue: the plan goes on after the wait.
    let id = create(
        &e,
        json!({"goal": "wait a bit", "steps": [
            {"kind": "watch_until", "until": {"kind": "window_title", "contains": "Zoom"}, "timeout_secs": 30, "on_timeout": "continue"},
            clip("moved on")
        ]}),
    );
    run_for(&e, id, now_ms(), 120);
    assert_eq!(plan(&e, id).0.status, "done");
    assert_eq!(clipboard(&desk).last().map(String::as_str), Some("moved on"));
}

#[test]
fn a_stop_cancels_running_plans_and_nothing_after_it_runs() {
    let (_d, desk, e) = setup(Desk::default());
    let id = create(&e, json!({"goal": "three copies", "steps": [clip("1"), clip("2"), clip("3")]}));
    let t0 = now_ms();
    e.plans.tick_at(&e, t0);
    assert_eq!(clipboard(&desk), ["1"]);
    e.guard.stopped();
    run_for(&e, id, t0 + 1_000, 10);
    let p = plan(&e, id).0;
    assert_eq!((p.status.as_str(), p.detail.as_str()), ("cancelled", "stopped by the user"));
    assert_eq!(clipboard(&desk), ["1"]);
    // A plan made after the stop is not affected by it.
    let fresh = create(&e, json!({"goal": "after", "steps": [clip("4")]}));
    run_for(&e, fresh, t0 + 20_000, 10);
    assert_eq!(plan(&e, fresh).0.status, "done");

    // The hard stop cancels a waiting plan too, and it never resumes.
    let waiting =
        create(&e, json!({"goal": "watch", "steps": [{"kind": "watch_until", "until": {"kind": "wait", "secs": 600}}, clip("5")]}));
    run_for(&e, waiting, t0 + 40_000, 5);
    assert_eq!(plan(&e, waiting).0.status, "waiting");
    e.ctx.gate.hard_stop();
    e.plans.tick_at(&e, t0 + 50_000);
    assert_eq!(plan(&e, waiting).0.detail, "the hard stop is latched");
    e.ctx.gate.clear_stop_locally();
    run_for(&e, waiting, t0 + 60_000, 900);
    assert_eq!(plan(&e, waiting).0.status, "cancelled");
    assert!(!clipboard(&desk).contains(&"5".to_string()));
}

#[test]
fn a_stop_during_a_step_cancels_the_rest() {
    let (_d, desk, e) = setup(Desk::default());
    let e = Arc::new(e);
    let weak = Arc::downgrade(&e);
    e.proactive.set_directive_runner(Some(Arc::new(move |_text: &str| {
        // the user says "stop" while the agent works on the step
        if let Some(e) = weak.upgrade() {
            e.guard.stopped();
        }
        "typed the reply".to_string()
    })));
    let id = create(&e, json!({"goal": "reply", "steps": [{"kind": "directive", "text": "reply to Pepper"}, clip("after")]}));
    e.plans.tick_at(&e, now_ms());
    let (p, steps) = plan(&e, id);
    assert_eq!(p.status, "cancelled");
    assert_eq!(steps[0].result, "typed the reply", "the step's own result is still recorded");
    assert!(clipboard(&desk).is_empty());
}

#[test]
fn a_destructive_step_files_its_own_card_and_runs_only_after_the_local_confirmation() {
    let (_d, desk, e) = setup(Desk::default());
    let id = create(
        &e,
        json!({"goal": "clean up", "steps": [{"kind": "capability", "id": "system_command", "args": {"command": "echo hi"}}, clip("done")]}),
    );
    let t0 = now_ms();
    e.plans.tick_at(&e, t0);
    let card = e.ctx.gate.pending_view().expect("a card for the step");
    assert!(card.summary.contains(&format!("Plan #{id}")) && card.summary.contains("echo hi"), "{}", card.summary);
    assert_eq!(step_status(&e, id, "1"), "confirm");
    assert!(desk.shells.lock().unwrap().is_empty(), "nothing ran before the confirmation");
    run_for(&e, id, t0 + 1_000, 5);
    assert_eq!(plan(&e, id).0.status, "waiting");
    assert!(clipboard(&desk).is_empty(), "nothing else starts while a card is open");
    // A remote caller cannot run the step: asking again only files another card.
    let remote = e.invoke("macro_protocol", &json!({"op": "plan_step_confirm", "id": id, "step": "1"}));
    assert!(remote.needs_confirmation && desk.shells.lock().unwrap().is_empty());
    let card = e.ctx.gate.pending_view().unwrap();
    let ticket = e.ctx.gate.confirm_local(&card.id).unwrap();
    let out = e.execute_ticket_action(ticket.action()).unwrap();
    assert!(out.ok, "{}", out.summary);
    assert_eq!(desk.shells.lock().unwrap().clone(), ["echo hi"]);
    run_for(&e, id, t0 + 10_000, 10);
    assert_eq!(plan(&e, id).0.status, "done");
    assert_eq!(clipboard(&desk), ["done"]);
    let again = e.invoke_confirmed("macro_protocol", &json!({"op": "plan_step_confirm", "id": id, "step": "1"}));
    assert!(!again.ok, "a confirmed step never runs twice");
    assert_eq!(desk.shells.lock().unwrap().len(), 1);

    // Declining the card ends the plan.
    let id =
        create(&e, json!({"goal": "risky", "steps": [{"kind": "capability", "id": "system_command", "args": {"command": "echo no"}}]}));
    e.plans.tick_at(&e, t0 + 30_000);
    assert!(e.ctx.gate.cancel_local(None));
    run_for(&e, id, t0 + 31_000, 30);
    let p = plan(&e, id).0;
    assert_eq!(p.status, "failed");
    assert!(p.detail.contains("declined"), "{}", p.detail);
    assert_eq!(desk.shells.lock().unwrap().len(), 1);
}

#[test]
fn cancel_time_limit_and_caps() {
    let (_d, _desk, e) = setup(Desk::default());
    let id = create(
        &e,
        json!({"goal": "long", "max_minutes": 5, "steps": [{"kind": "watch_until", "until": {"kind": "wait", "secs": 3600}, "timeout_secs": 7200}]}),
    );
    let t0 = now_ms();
    e.plans.tick_at(&e, t0);
    assert_eq!(plan(&e, id).0.status, "waiting");
    e.plans.tick_at(&e, t0 + 6 * 60_000);
    let p = plan(&e, id).0;
    assert_eq!(p.status, "failed");
    assert!(p.detail.contains("5 min time limit"), "{}", p.detail);

    let id = create(&e, json!({"goal": "cancel me", "steps": [{"kind": "watch_until", "until": {"kind": "wait", "secs": 60}}]}));
    let out = e.invoke("macro_protocol", &json!({"op": "plan_cancel", "id": id}));
    assert!(out.ok, "{}", out.summary);
    assert_eq!(plan(&e, id).0.status, "cancelled");
    assert!(!e.invoke("macro_protocol", &json!({"op": "plan_cancel", "id": id})).ok);
    assert!(!e.invoke("macro_protocol", &json!({"op": "plan_status", "id": 999})).ok);
    assert!(!e.invoke("macro_protocol", &json!({"op": "plan_dance"})).ok);

    for i in 0..MAX_ACTIVE_PLANS {
        create(&e, json!({"goal": format!("p{i}"), "steps": [{"kind": "watch_until", "until": {"kind": "wait", "secs": 60}}]}));
    }
    let out = e
        .invoke_confirmed("macro_protocol", &json!({"op": "plan_create", "goal": "one too many", "steps": [{"kind": "say", "text": "x"}]}));
    assert!(!out.ok && out.summary.contains("already running"), "{}", out.summary);
}

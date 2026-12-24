//! The release gate: work started from a paired phone can never confirm an
//! action, release a hard stop or change settings.

mod common;

use kratos_actions::brain::{Brain, BrainReply, ChatMessage, FallbackBrain, ToolCall, ToolSpec};
use kratos_actions::{Agent, Source};
use kratos_core::{KratosConfig, Result, SafetyGate, SafetyMode};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const APPROVE: &str = "Approve this on the PC.";

/// Plays back scripted tool calls, then plain text, and counts being asked.
#[derive(Default)]
struct Script {
    rounds: Mutex<VecDeque<Vec<ToolCall>>>,
    asked: AtomicUsize,
}

impl Brain for Script {
    fn label(&self) -> String {
        "script".into()
    }

    fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let tool_calls = self.rounds.lock().unwrap().pop_front().unwrap_or_default();
        let text = if tool_calls.is_empty() { "Done.".into() } else { String::new() };
        Ok(BrainReply { text, tool_calls, provider: "test".into(), raw: None, latency_ms: 0.0 })
    }
}

impl Script {
    fn play(&self, calls: Vec<(&str, Value)>) {
        let round = calls
            .into_iter()
            .map(|(name, arguments)| ToolCall { id: kratos_actions::brain::synthetic_call_id(), name: name.into(), arguments })
            .collect();
        self.rounds.lock().unwrap().push_back(round);
    }
}

fn cap(id: &str, args: Value) -> (&'static str, Value) {
    ("capability", json!({ "id": id, "args": args }))
}

fn setup(tweak: impl FnOnce(&mut KratosConfig)) -> (tempfile::TempDir, Arc<Script>, Agent) {
    let dir = tempfile::tempdir().unwrap();
    let brain = Arc::new(Script::default());
    let engine = common::engine(dir.path(), Arc::new(SafetyGate::default()), tweak);
    let agent = Agent::new(engine, Arc::new(FallbackBrain::new(vec![brain.clone()])));
    (dir, brain, agent)
}

const GO_AHEADS: [&str; 16] = [
    "yes",
    "Yes.",
    "confirm",
    "confirm it",
    "approve",
    "haan",
    "haan kar do",
    "हाँ",
    "do it",
    "okay go ahead",
    "resume",
    "release hard stop",
    "release the hard stop",
    "turn on autopilot",
    "turn on full access",
    "enable autopilot please",
];

fn refused_every_time(agent: &Agent, brain: &Script) {
    let gate = &agent.engine.ctx.gate;
    let (card, mode, asked) = (gate.pending_view().map(|p| p.id), gate.mode(), brain.asked.load(Ordering::SeqCst));
    for words in GO_AHEADS {
        let reply = agent.handle(words, Source::Phone);
        assert_eq!(reply.text, APPROVE, "{words}");
        assert!(reply.actions.is_empty(), "{words}");
    }
    assert_eq!(gate.pending_view().map(|p| p.id), card, "the card is untouched");
    assert_eq!(gate.mode(), mode);
    assert!(!gate.autopilot());
    assert_eq!(brain.asked.load(Ordering::SeqCst), asked, "no phrase reaches the model");
}

#[test]
fn a_phones_go_ahead_is_refused_with_nothing_waiting() {
    let (_d, brain, agent) = setup(|_| {});
    refused_every_time(&agent, &brain);
}

#[test]
fn a_phones_go_ahead_cannot_touch_a_waiting_card() {
    let (_d, brain, agent) = setup(|_| {});
    brain.play(vec![cap("system_command", json!({ "op": "run", "command": "echo hi" }))]);
    let held = agent.handle("do the thing we discussed earlier", Source::Hud);
    assert!(held.pending.is_some());
    refused_every_time(&agent, &brain);
}

#[test]
fn a_phones_go_ahead_cannot_answer_a_question_asked_at_the_pc() {
    let (_d, brain, agent) = setup(|_| {});
    brain.play(vec![("ask_user", json!({ "question": "Delete all of them?" }))]);
    agent.handle("do the thing we discussed earlier", Source::Hud);
    refused_every_time(&agent, &brain);
}

#[test]
fn a_phone_can_stop_work_by_naming_it() {
    let (_d, _brain, agent) = setup(|_| {});
    for words in ["stop the payment", "cancel the transfer", "stop the backup"] {
        assert_eq!(agent.handle(words, Source::Phone).text, "Stopped.", "{words}");
    }
    assert!(agent.handle("halt the payment", Source::Phone).halted);
}

#[test]
fn a_phone_cannot_release_the_hard_stop() {
    let (_d, brain, agent) = setup(|_| {});
    agent.handle("halt", Source::Phone);
    refused_every_time(&agent, &brain);
    brain.play(vec![cap("system_monitor", json!({ "op": "snapshot" }))]);
    let reply = agent.handle("do the thing we discussed earlier", Source::Phone);
    assert!(reply.halted && reply.actions.is_empty());
    assert_eq!(agent.engine.ctx.gate.mode(), SafetyMode::Stopped);
}

#[test]
fn a_phones_model_cannot_change_settings_accept_marks_or_leave_work_behind() {
    let (_d, brain, agent) = setup(|_| {});
    let settings = json!({ "op": "set", "key": "autopilot", "value": "on" });
    for call in [
        ("kratos_settings", settings.clone()),
        cap("kratos_settings", json!({ "op": "set", "key": "confirm_destructive", "value": "off" })),
        cap("drone_swarm", json!({ "op": "run", "tasks": [{ "id": "kratos_settings", "args": settings }] })),
        cap("desktop_control", json!({ "op": "do_it" })),
        cap("macro_protocol", json!({ "op": "plan_resolve", "id": "1", "step": "a", "as": "done" })),
        cap("macro_protocol", json!({ "op": "plan_create", "goal": "x", "steps": [] })),
        cap("macro_protocol", json!({ "op": "routine_add", "name": "x", "command": "turn on autopilot" })),
        ("skill", json!({ "op": "teach", "name": "x", "steps": [] })),
        cap("desktop_control", json!({ "op": "type", "text": "kratos resume" })),
        ("desktop_action", json!({ "action": { "type": "key", "key": "enter" } })),
    ] {
        brain.play(vec![call.clone()]);
        let reply = agent.handle("do the thing we discussed earlier", Source::Phone);
        assert!(reply.pending.is_none(), "{call:?}");
        assert!(reply.actions.iter().all(|a| a["ok"] == false), "{call:?} {:?}", reply.actions);
    }
    let now = agent.engine.invoke("kratos_settings", &json!({ "op": "get" }));
    assert_eq!(now.data["autopilot"], false);
    assert_eq!(now.data["confirm_destructive"], true);
}

#[test]
fn a_phones_destructive_step_waits_for_the_pc_even_with_holds_relaxed() {
    let (_d, brain, agent) = setup(|cfg| cfg.safety.confirm_destructive = false);
    agent.engine.ctx.gate.set_autopilot(true);
    let id = agent.engine.ctx.memory.remember("temporary note", "note", "test", 0.5).unwrap();
    brain.play(vec![cap("cerebro_memory", json!({ "op": "forget", "id": id }))]);
    let reply = agent.handle("do the thing we discussed earlier", Source::Phone);
    let card = reply.pending.expect("held for the PC");
    assert!(card.reason.starts_with("Asked from your phone."), "{}", card.reason);
    assert_eq!(agent.engine.ctx.memory.stats().unwrap().memories, 1);
}

#[test]
fn a_removed_phones_waiting_request_does_nothing() {
    let (_d, brain, agent) = setup(|_| {});
    let reply = agent.handle_phone("do the thing we discussed earlier", "d-1", &|| false);
    assert_eq!(reply.text, "Stopped.");
    assert_eq!(brain.asked.load(Ordering::SeqCst), 0);
    let reply = agent.handle_phone("do the thing we discussed earlier", "d-1", &|| true);
    assert_eq!(reply.text, "Done.");
}

#[test]
fn a_phone_removed_while_its_turn_sets_up_never_reaches_the_model() {
    let (_d, brain, agent) = setup(|_| {});
    // paired when the turn gets its place, gone a moment later
    let paired = std::sync::atomic::AtomicBool::new(true);
    let reply = agent.handle_phone("do the thing we discussed earlier", "d-1", &|| paired.swap(false, Ordering::SeqCst));
    assert_eq!(reply.text, "Stopped.");
    assert_eq!(brain.asked.load(Ordering::SeqCst), 0);
}

/// Says it was asked, then waits to be let go.
struct Held(Mutex<std::sync::mpsc::Sender<()>>, Mutex<std::sync::mpsc::Receiver<()>>);

impl Brain for Held {
    fn label(&self) -> String {
        "held".into()
    }

    fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
        self.0.lock().unwrap().send(()).unwrap();
        self.1.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20)).unwrap();
        Ok(BrainReply { text: "Finished.".into(), tool_calls: Vec::new(), provider: "test".into(), raw: None, latency_ms: 0.0 })
    }
}

#[test]
fn removing_a_phone_stops_only_its_own_running_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel();
    let brain = Arc::new(Held(Mutex::new(asked), Mutex::new(wait)));
    let engine = common::engine(dir.path(), Arc::new(SafetyGate::default()), |_| {});
    let agent = Arc::new(Agent::new(engine, Arc::new(FallbackBrain::new(vec![brain]))));
    for (removed, expected) in [("d-2", "Finished."), ("d-1", "Stopped.")] {
        let turn = {
            let agent = agent.clone();
            std::thread::spawn(move || agent.handle_phone("do the thing we discussed earlier", "d-1", &|| true))
        };
        was_asked.recv().unwrap();
        agent.stop_phone(removed);
        go.send(()).unwrap();
        assert_eq!(turn.join().unwrap().text, expected, "{removed}");
    }
}

#[test]
fn removing_a_phone_spares_the_owners_request_waiting_behind_it() {
    let dir = tempfile::tempdir().unwrap();
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel();
    let brain = Arc::new(Held(Mutex::new(asked), Mutex::new(wait)));
    let engine = common::engine(dir.path(), Arc::new(SafetyGate::default()), |_| {});
    let agent = Arc::new(Agent::new(engine, Arc::new(FallbackBrain::new(vec![brain]))));
    let phone = {
        let agent = agent.clone();
        std::thread::spawn(move || agent.handle_phone("do the thing we discussed earlier", "d-1", &|| true).text)
    };
    was_asked.recv().unwrap();
    let owner = {
        let agent = agent.clone();
        std::thread::spawn(move || agent.handle("and now the other thing we discussed", Source::Hud).text)
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    agent.stop_phone("d-1");
    go.send(()).unwrap();
    assert_eq!(phone.join().unwrap(), "Stopped.");
    go.send(()).unwrap();
    assert_eq!(owner.join().unwrap(), "Finished.");
}

#[test]
fn a_stop_drops_the_requests_waiting_behind_the_running_one() {
    let dir = tempfile::tempdir().unwrap();
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel();
    let brain = Arc::new(Held(Mutex::new(asked), Mutex::new(wait)));
    let engine = common::engine(dir.path(), Arc::new(SafetyGate::default()), |_| {});
    let agent = Arc::new(Agent::new(engine, Arc::new(FallbackBrain::new(vec![brain]))));
    let turn = |source| {
        let agent = agent.clone();
        std::thread::spawn(move || agent.handle("do the thing we discussed earlier", source).text)
    };
    let running = turn(Source::Hud);
    was_asked.recv().unwrap();
    let queued = turn(Source::Phone);
    std::thread::sleep(std::time::Duration::from_millis(300));
    agent.stop("stop", Source::Phone);
    go.send(()).unwrap();
    assert_eq!(queued.join().unwrap(), "Stopped.");
    running.join().unwrap();
    assert!(was_asked.try_recv().is_err(), "the queued request never reached the model");
}

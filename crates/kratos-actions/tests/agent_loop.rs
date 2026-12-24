//! Full `Agent::handle` turns against a portable-hooks engine in a temp dir,
//! with the brain served by scripted loopback HTTP servers or in-test brains.

mod common;

use common::{MockServer, Reply};
use kratos_actions::brain::{Brain, BrainReply, ChatMessage, FallbackBrain, GeminiRest, OpenAiCompatible, Role, ToolCall, ToolSpec};
use kratos_actions::{Agent, Source};
use kratos_core::config::BrainConfig;
use kratos_core::task::TaskStatus;
use kratos_core::{KratosConfig, Result, SafetyGate, SafetyMode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn agent_over(brain: Arc<dyn Brain>, gate: Arc<SafetyGate>, tweak: impl FnOnce(&mut KratosConfig)) -> (tempfile::TempDir, Agent) {
    let dir = tempfile::tempdir().unwrap();
    let engine = common::engine(dir.path(), gate, tweak);
    (dir, Agent::new(engine, Arc::new(FallbackBrain::new(vec![brain]))))
}

fn ollama(server: &MockServer) -> Arc<dyn Brain> {
    Arc::new(OpenAiCompatible::new("ollama", &format!("{}/v1", server.url()), "llama3.2", None, &BrainConfig::default()))
}

fn memories(agent: &Agent) -> u64 {
    agent.engine.ctx.memory.stats().unwrap().memories
}

fn text(t: &str) -> Result<BrainReply> {
    Ok(BrainReply { text: t.into(), tool_calls: Vec::new(), provider: "test".into(), raw: None, latency_ms: 0.0 })
}

fn calls(c: Vec<ToolCall>) -> Result<BrainReply> {
    Ok(BrainReply { text: String::new(), tool_calls: c, provider: "test".into(), raw: None, latency_ms: 0.0 })
}

fn cap(id: &str, args: Value) -> ToolCall {
    ToolCall { id: kratos_actions::brain::synthetic_call_id(), name: "capability".into(), arguments: json!({ "id": id, "args": args }) }
}

#[test]
fn openai_turn_runs_the_tool_and_returns_a_speakable_reply() {
    let server = MockServer::start(vec![
        Reply::openai_calls(&[(
            "call_1",
            "capability",
            json!({"id": "cerebro_memory", "args": {"op": "remember", "content": "The staging server lives at 10.0.0.4"}}),
        )]),
        Reply::openai_text("**Noted**, sir:\n- staging server saved"),
    ]);
    let (_d, agent) = agent_over(ollama(&server), Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("please keep in mind: the staging server lives at 10.0.0.4", Source::Hud);
    assert_eq!(reply.text, "Noted, sir: staging server saved.");
    assert_eq!(reply.provider, "ollama · llama3.2");
    assert_eq!(reply.actions.len(), 1);
    assert!(reply.pending.is_none() && !reply.halted);
    assert_eq!(memories(&agent), 1);
    assert_eq!(agent.engine.ctx.gate.mode(), SafetyMode::Idle);
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    let system = reqs[0].body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("J.A.R.V.I.S.") && system.contains("Capability manual"));
    assert!(system.contains("Use no title or form of address"), "nobody is \"sir\" until they choose it");
    let tool_msg = reqs[1].body["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(tool_msg["role"], "tool");
    assert_eq!(tool_msg["tool_call_id"], "call_1");
    assert!(tool_msg["content"].as_str().unwrap().contains("\"ok\":true"));
}

#[test]
fn a_held_step_ends_the_turn_and_nothing_after_it_runs() {
    let server = MockServer::start(vec![Reply::openai_calls(&[
        ("call_1", "capability", json!({"id": "system_command", "args": {"op": "run", "command": "echo hi"}})),
        ("call_2", "capability", json!({"id": "cerebro_memory", "args": {"op": "remember", "content": "should never be stored"}})),
    ])]);
    let (_d, agent) = agent_over(ollama(&server), Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("run echo hi and then note it down", Source::Voice);
    let pending = reply.pending.expect("confirmation pending");
    assert!(pending.summary.contains("echo hi"), "{}", pending.summary);
    assert!(reply.text.contains("Hold Ctrl+Enter"), "{}", reply.text);
    assert_eq!(memories(&agent), 0, "the call after the held one did not run");
    assert_eq!(server.requests().len(), 1, "no further model round after a confirmation request");
    assert_eq!(agent.engine.ctx.gate.pending_view().map(|v| v.id), Some(pending.id));
    assert_eq!(agent.engine.ctx.gate.mode(), SafetyMode::AwaitingConfirmation);
}

#[test]
fn gemini_turn_keeps_thought_signatures_across_rounds() {
    let server = MockServer::start(vec![
        Reply::gemini_parts(
            json!([{ "functionCall": { "name": "capability", "args": { "id": "cerebro_memory", "args": "{\"op\":\"remember\",\"content\":\"Dexter prefers dark roast\"}" }, "id": "fc-7" }, "thoughtSignature": "U0lHLTc=" }]),
        ),
        Reply::gemini_parts(json!([{ "text": "Dark roast it is, sir." }])),
    ]);
    let brain: Arc<dyn Brain> = Arc::new(
        GeminiRest::new("gemini-2.5-flash", "k".into(), &BrainConfig::default()).with_base_url(&format!("{}/v1beta", server.url())),
    );
    let (_d, agent) = agent_over(brain, Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("keep in mind for the coffee order: dark roast", Source::Hud);
    assert_eq!(reply.text, "Dark roast it is, sir.");
    assert_eq!(memories(&agent), 1);
    let second = &server.requests()[1].body;
    assert_eq!(second["contents"][1]["parts"][0]["thoughtSignature"], "U0lHLTc=");
    assert_eq!(second["contents"][2]["parts"][0]["functionResponse"]["id"], "fc-7");
    assert_eq!(second["contents"][2]["parts"][0]["functionResponse"]["response"]["ok"], true);
}

/// Simulates the user acting mid-run while the model is thinking.
struct Interrupting {
    gate: Arc<SafetyGate>,
    physical: bool,
}

impl Brain for Interrupting {
    fn label(&self) -> String {
        "interrupting".into()
    }
    fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        if self.physical {
            self.gate.on_physical_activity();
        } else {
            self.gate.hard_stop();
        }
        calls(vec![cap("cerebro_memory", json!({"op": "remember", "content": "must not be stored"}))])
    }
}

#[test]
fn a_hard_stop_during_reasoning_fences_the_rest_of_the_run() {
    let gate = Arc::new(SafetyGate::default());
    let (_d, agent) = agent_over(Arc::new(Interrupting { gate: gate.clone(), physical: false }), gate.clone(), |_| {});
    let reply = agent.handle("store something for me eventually", Source::Hud);
    assert!(reply.halted);
    assert_eq!(reply.text, kratos_core::firsthour::STOPPED);
    assert_eq!(memories(&agent), 0);
    assert_eq!(gate.mode(), SafetyMode::Stopped);
}

#[test]
fn physical_takeover_pauses_the_run() {
    let gate = Arc::new(SafetyGate::default());
    let (_d, agent) = agent_over(Arc::new(Interrupting { gate: gate.clone(), physical: true }), gate.clone(), |_| {});
    let reply = agent.handle("store something for me eventually", Source::Hud);
    assert!(!reply.halted);
    assert!(reply.text.starts_with("Paused — you took the controls"), "{}", reply.text);
    assert_eq!(memories(&agent), 0);
    assert_eq!(gate.mode(), SafetyMode::Idle, "the run ends cleanly after the pause");
}

/// Starts a new, distinct timer every round; answers the wrap-up note.
struct Busy {
    rounds: Mutex<u32>,
    saw_wrap_up: Mutex<bool>,
}

impl Brain for Busy {
    fn label(&self) -> String {
        "busy".into()
    }
    fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        if messages.last().is_some_and(|m| m.role == Role::User && m.content.contains("step budget")) {
            *self.saw_wrap_up.lock().unwrap() = true;
            return text("Two timers are running, sir; the third will have to wait.");
        }
        let mut n = self.rounds.lock().unwrap();
        *n += 1;
        calls(vec![cap("quick_timer", json!({"op": "start", "seconds": 600 + *n, "label": format!("t{n}")}))])
    }
}

#[test]
fn a_spent_step_budget_ends_with_a_closing_sentence() {
    let brain = Arc::new(Busy { rounds: Mutex::new(0), saw_wrap_up: Mutex::new(false) });
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |cfg| cfg.brain.max_tool_rounds = 2);
    let reply = agent.handle("start as many timers as you like", Source::Hud);
    assert_eq!(agent.engine.timers().len(), 2, "exactly max_tool_rounds rounds ran");
    assert!(*brain.saw_wrap_up.lock().unwrap());
    assert_eq!(reply.text, "Two timers are running, sir; the third will have to wait.");
    assert_eq!(reply.actions.len(), 2);
}

/// Replies with plain text and records what it was sent.
struct Chatty(Mutex<Vec<Vec<ChatMessage>>>);

impl Brain for Chatty {
    fn label(&self) -> String {
        "chatty".into()
    }
    fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        self.0.lock().unwrap().push(messages.to_vec());
        text("Understood.")
    }
}

#[test]
fn durable_facts_are_captured_once_and_questions_or_secrets_never() {
    let brain = Arc::new(Chatty(Mutex::new(Vec::new())));
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |_| {});
    agent.handle("My favourite colour is teal", Source::Hud);
    assert_eq!(memories(&agent), 1);
    agent.handle("My favourite colour is teal", Source::Hud);
    assert_eq!(memories(&agent), 1, "the same fact is not stored twice");
    agent.handle("what's my favourite colour?", Source::Hud);
    agent.handle("I love that my password is hunter2", Source::Hud);
    assert_eq!(memories(&agent), 1);
    // The conversation so far travels with the next request.
    // (the model-assisted memory extractor may call the same brain in the background: skip its request)
    let last = brain
        .0
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|req| !req.first().is_some_and(|m| m.content.starts_with("You extract durable")))
        .cloned()
        .unwrap();
    assert!(last.iter().any(|m| m.role == Role::Assistant && m.content == "Understood."));
}

#[test]
fn history_survives_a_restart_through_cerebros_turn_log() {
    let brain = Arc::new(Chatty(Mutex::new(Vec::new())));
    let dir = tempfile::tempdir().unwrap();
    let engine = common::engine(dir.path(), Arc::new(SafetyGate::default()), |_| {});
    let first = Agent::new(engine.clone(), Arc::new(FallbackBrain::new(vec![brain.clone()])));
    first.handle("we were planning the launch party", Source::Hud);
    drop(first);
    // A new agent over the same Cerebro (as after a restart).
    let second = Agent::new(engine, Arc::new(FallbackBrain::new(vec![brain.clone()])));
    second.handle("where were we, exactly", Source::Hud);
    let sent = brain.0.lock().unwrap().last().cloned().unwrap();
    let contents: Vec<&str> = sent.iter().skip(1).map(|m| m.content.as_str()).collect();
    assert_eq!(contents, vec!["we were planning the launch party", "Understood.", "where were we, exactly"]);
}

#[test]
fn an_unreachable_model_falls_back_to_the_offline_engine_mid_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let engine = common::engine(dir.path(), Arc::new(SafetyGate::default()), |_| {});
    let cfg = BrainConfig { base_url: "http://127.0.0.1:9/v1".into(), ..BrainConfig::default() };
    let chain: Vec<Arc<dyn Brain>> = vec![
        Arc::new(OpenAiCompatible::new("ollama", &cfg.base_url, "llama3.2", None, &cfg)),
        Arc::new(kratos_actions::brain::OfflineBrain::new(kratos_actions::intent::IntentContext::default())),
    ];
    let agent = Agent::new(engine, Arc::new(FallbackBrain::new(chain)));
    let reply = agent.handle("run command echo hello", Source::Voice);
    assert!(reply.provider.starts_with("offline"), "{}", reply.provider);
    assert!(reply.pending.is_some(), "the offline engine still routes through the confirmation gate: {}", reply.text);
    assert!(!reply.text.contains("**"));
}

/// First turn: one timer, then a model call that is still out when the
/// correction arrives, then a second timer that must never start.
struct Slow {
    round: Mutex<u32>,
    out: std::sync::mpsc::Sender<()>,
    seen: Mutex<Vec<String>>,
}

impl Brain for Slow {
    fn label(&self) -> String {
        "slow".into()
    }
    fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        let timer = |label: &str| calls(vec![cap("quick_timer", json!({"op": "start", "seconds": 600, "label": label}))]);
        let round = {
            let mut r = self.round.lock().unwrap();
            *r += 1;
            *r
        };
        match round {
            1 => timer("first"),
            2 => {
                self.out.send(()).ok();
                std::thread::sleep(std::time::Duration::from_millis(1500));
                timer("never")
            }
            _ => {
                *self.seen.lock().unwrap() = messages.iter().map(|m| m.content.clone()).collect();
                text("Done the other way.")
            }
        }
    }
}

#[test]
fn a_correction_ends_the_running_turn_and_keeps_what_was_done() {
    a_second_line_ends_the_running_turn("no, use one labelled other instead", Source::Hud);
}

#[test]
fn a_request_that_starts_with_stop_is_answered_and_ends_the_running_turn() {
    a_second_line_ends_the_running_turn("stop the dev server on port 3000", Source::Hud);
    a_second_line_ends_the_running_turn("stop the dev server on port 3000", Source::Phone);
}

fn a_second_line_ends_the_running_turn(line: &str, from: Source) {
    let (out, waiting) = std::sync::mpsc::channel();
    let brain = Arc::new(Slow { round: Mutex::new(0), out, seen: Mutex::new(Vec::new()) });
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |_| {});
    std::thread::scope(|s| {
        let first = s.spawn(|| agent.handle("please set up the timers I talked about", Source::Hud));
        waiting.recv_timeout(std::time::Duration::from_secs(30)).expect("the second model call");
        let second = agent.handle(line, from);
        assert_eq!(second.text, "Done the other way.");
        assert!(first.join().unwrap().text.starts_with("Changing course."));
    });
    assert_eq!(agent.engine.timers().len(), 1, "the done step stays, the cancelled one never runs");
    assert!(kratos_actions::taskstore::load(&agent.engine).is_none(), "a corrected task is not left behind as unfinished");
    let seen = brain.seen.lock().unwrap();
    assert!(seen.iter().any(|m| m.starts_with("Changing course.")), "the next turn knows what happened: {seen:?}");
}

/// Starts a new timer each round until `stop_after`, then says it is done.
struct Worker {
    rounds: Mutex<u32>,
    stop_after: u32,
    /// The operations it goes round in.
    ops: &'static [&'static str],
}

impl Brain for Worker {
    fn label(&self) -> String {
        "worker".into()
    }
    fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        if messages.last().is_some_and(|m| m.role == Role::User && m.content.starts_with("(KRATOS system note: the step budget")) {
            return text("That is as far as I go in one request, sir.");
        }
        let mut n = self.rounds.lock().unwrap();
        if *n >= self.stop_after {
            return text("All timers are set, sir.");
        }
        *n += 1;
        calls(vec![cap(
            "quick_timer",
            json!({"op": self.ops[*n as usize % self.ops.len()], "seconds": 600 + *n, "label": format!("t{n}")}),
        )])
    }
}

#[test]
fn a_task_that_keeps_moving_runs_past_the_default_budget() {
    let brain = Arc::new(Worker { rounds: Mutex::new(0), stop_after: 45, ops: &["start"] });
    let (_d, agent) = agent_over(brain, Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("start as many timers as you like", Source::Hud);
    assert!(BrainConfig::default().max_tool_rounds < 45);
    assert_eq!(agent.engine.timers().len(), 45);
    assert_eq!(reply.text, "All timers are set, sir.");
}

#[test]
fn even_a_moving_task_stops_at_the_hard_ceiling_with_a_sentence() {
    let ops = &["start", "set", "add", "", "list"];
    let brain = Arc::new(Worker { rounds: Mutex::new(0), stop_after: u32::MAX, ops });
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("start as many timers as you like", Source::Hud);
    assert_eq!(*brain.rounds.lock().unwrap(), 96);
    assert_eq!(reply.text, "That is as far as I go in one request, sir.");
}

#[test]
fn the_same_step_with_new_details_does_not_stretch_the_budget_to_the_ceiling() {
    let brain = Arc::new(Worker { rounds: Mutex::new(0), stop_after: u32::MAX, ops: &["start"] });
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("start as many timers as you like", Source::Hud);
    let rounds = *brain.rounds.lock().unwrap();
    assert!((45..60).contains(&rounds), "{rounds} rounds");
    assert_eq!(reply.text, "That is as far as I go in one request, sir.");
}

#[test]
fn a_limit_the_owner_raised_is_still_the_limit() {
    let ops = &["start", "set", "add", "", "list"];
    let brain = Arc::new(Worker { rounds: Mutex::new(0), stop_after: u32::MAX, ops });
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |cfg| cfg.brain.max_tool_rounds = 50);
    agent.handle("start as many timers as you like", Source::Hud);
    assert_eq!(*brain.rounds.lock().unwrap(), 50);
}

/// Makes the same call over and over and never says anything useful.
struct Stuck(Mutex<Vec<String>>);

impl Brain for Stuck {
    fn label(&self) -> String {
        "stuck".into()
    }
    fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        let last = messages.last().map(|m| m.content.clone()).unwrap_or_default();
        self.0.lock().unwrap().push(last);
        calls(vec![cap("quick_timer", json!({"op": "start", "seconds": 600, "label": "tea"}))])
    }
}

#[test]
fn a_stuck_run_is_told_to_reroute_and_then_ends_with_an_honest_sentence() {
    let brain = Arc::new(Stuck(Mutex::new(Vec::new())));
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("brew a tea timer and keep at it", Source::Hud);
    let seen = brain.0.lock().unwrap();
    assert!(seen.iter().any(|m| m.contains("Try a different route")), "{seen:?}");
    assert!(seen.len() < 10, "a repeating model is cut off early: {}", seen.len());
    assert_eq!(agent.engine.timers().len(), 1);
    assert!(reply.text.starts_with("I could not finish that"), "{}", reply.text);
}

#[test]
fn an_unfinished_typed_task_survives_and_carry_on_picks_it_up() {
    let brain = Arc::new(Worker { rounds: Mutex::new(0), stop_after: u32::MAX, ops: &["start"] });
    let (_d, agent) = agent_over(brain, Arc::new(SafetyGate::default()), |cfg| cfg.brain.max_tool_rounds = 2);
    agent.handle("start as many timers as you like", Source::Hud);
    let stored = kratos_actions::taskstore::load(&agent.engine).expect("an unfinished task is kept");
    assert_eq!((stored.status, stored.steps.len()), (TaskStatus::Stuck, 2));
    // a restart: a new agent over the same Cerebro
    let chatty = Arc::new(Chatty(Mutex::new(Vec::new())));
    let second = Agent::new(agent.engine.clone(), Arc::new(FallbackBrain::new(vec![chatty.clone()])));
    second.handle("carry on", Source::Hud);
    let asked = chatty.0.lock().unwrap();
    let recap = asked.iter().flatten().find(|m| m.content.contains("do not repeat what is already done")).expect("the task is sent");
    assert!(recap.content.contains("start as many timers") && recap.content.contains("quick_timer: Timer for t1"), "{}", recap.content);
    assert!(kratos_actions::taskstore::load(&second.engine).is_none(), "finished: cleared");
}

#[test]
fn a_web_search_is_answered_not_read_out() {
    let hits = json!({ "results": [{ "title": "Live scores", "url": "https://example.com", "content": "India won by 6 wickets" }] });
    let search = MockServer::start(vec![Reply::ok(hits)]);
    let brain = Arc::new(Chatty(Mutex::new(Vec::new())));
    let url = search.url();
    let (_d, agent) = agent_over(brain.clone(), Arc::new(SafetyGate::default()), |cfg| cfg.browser.searx_url = Some(url));
    let reply = agent.handle("google who won the match last night", Source::Hud);
    assert_eq!(reply.text, "Understood.", "the model has the last word");
    let asked = brain.0.lock().unwrap();
    let last = asked.iter().flatten().find(|m| m.role == Role::Tool).expect("with the results in front of it");
    assert!(last.content.contains("6 wickets"), "{}", last.content);
    assert_eq!(search.requests().len(), 1, "searched once");
}

/// Starts a new timer for two rounds, then its quota is used up.
struct RunsDry(Mutex<u32>);

impl Brain for RunsDry {
    fn label(&self) -> String {
        "gemini · m".into()
    }
    fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
        let mut n = self.0.lock().unwrap();
        *n += 1;
        if *n > 2 {
            return Err(kratos_core::KratosError::Backend("the Gemini limit is used up, back in about 5 h (retry after 18000s)".into()));
        }
        calls(vec![cap("quick_timer", json!({"op": "start", "seconds": 600 + *n, "label": format!("t{n}")}))])
    }
}

#[test]
fn a_quota_that_ends_mid_task_is_named_and_the_task_is_kept() {
    use kratos_actions::brain::OfflineBrain;
    use kratos_actions::intent::IntentContext;
    // the limit is hit by the closing question (budget of two), or in the middle
    for budget in [2, BrainConfig::default().max_tool_rounds] {
        let (_d, agent) = agent_over(Arc::new(RunsDry(Mutex::new(0))), Arc::new(SafetyGate::default()), |cfg| {
            cfg.brain.max_tool_rounds = budget;
        });
        let chain: Vec<Arc<dyn Brain>> = vec![Arc::new(RunsDry(Mutex::new(0))), Arc::new(OfflineBrain::new(IntentContext::default()))];
        let agent = Agent::new(agent.engine.clone(), Arc::new(FallbackBrain::new(chain)));
        let reply = agent.handle("start as many timers as you like", Source::Hud);
        assert_eq!(agent.engine.timers().len(), 2, "the closing note is not run as a command");
        assert!(reply.text.contains("limit is used up") && reply.text.contains("5 h"), "{}", reply.text);
        assert!(!reply.text.contains("No brain"), "{}", reply.text);
        assert_eq!(reply.text.starts_with("I could not finish that"), budget == 2, "{}", reply.text);
        let kept = kratos_actions::taskstore::load(&agent.engine).expect("the rest is kept for later");
        assert_eq!((kept.status, kept.steps.len()), (TaskStatus::Stuck, 2));
    }
}

/// Answers with a thought summary and nothing else.
struct Thinker(Mutex<u32>);

impl Brain for Thinker {
    fn label(&self) -> String {
        "thinker".into()
    }
    fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        *self.0.lock().unwrap() += 1;
        text("**Verifying app launch status**\n\nSince my last attempt yielded a null trace, I will check.")
    }
}

#[test]
fn a_typed_reply_that_is_only_reasoning_is_not_shown_logged_or_called_done() {
    let (_d, agent) = agent_over(Arc::new(Thinker(Mutex::new(0))), Arc::new(SafetyGate::default()), |_| {});
    let reply = agent.handle("please sort out my downloads eventually", Source::Hud);
    assert!(reply.text.starts_with("I could not get that done"), "{}", reply.text);
    let turns = agent.engine.ctx.memory.recent_turns(4).unwrap();
    assert!(turns.iter().all(|t| !t.content.contains("Verifying") && !t.content.contains("null trace")), "{turns:?}");
}

/// Holds the alerts, reads the timers, then says it is done.
struct Preparing(Mutex<u32>);

impl Brain for Preparing {
    fn label(&self) -> String {
        "preparing".into()
    }
    fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        let mut n = self.0.lock().unwrap();
        *n += 1;
        match *n {
            1 => calls(vec![cap("computer_settings", json!({"op": "dnd", "on": true}))]),
            2 => calls(vec![cap("quick_timer", json!({"op": "list"}))]),
            _ => text("Everything is ready, sir."),
        }
    }
}

#[test]
fn a_finished_task_becomes_a_playbook_and_one_cut_short_by_the_budget_does_not() {
    for (rounds, saved) in [(8, 1), (2, 0)] {
        let brain = Arc::new(Preparing(Mutex::new(0)));
        let (_d, agent) = agent_over(brain, Arc::new(SafetyGate::default()), |cfg| cfg.brain.max_tool_rounds = rounds);
        let reply = agent.handle("prepare everything for the recording session", Source::Hud);
        assert_eq!(reply.actions.len(), 2, "{:?}", reply.actions);
        kratos_actions::selflearn::playbooks::flush(&agent.engine);
        let known = agent.engine.invoke("macro_protocol", &json!({"op": "playbooks"}));
        assert_eq!(known.data["playbooks"].as_array().map(Vec::len), Some(saved), "{rounds} rounds: {}", known.summary);
    }
}

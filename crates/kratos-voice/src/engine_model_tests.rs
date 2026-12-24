//! Which model a live session gets, and the duplex protocol seen from the engine.

use super::tests::{events_until, live_plan, worker_with_link, MockHost};
use super::*;
use crate::duplex::tests::{has_sound, service, At, Seen};

const DUPLEX: &str = "models/gemini-live-duplex-1";

fn duplex_plan(endpoint: String) -> LinkPlan {
    LinkPlan { configured_model: DUPLEX.into(), ..live_plan(endpoint) }
}

fn quota() -> Vec<Value> {
    vec![json!({ "http": 429, "json": { "error": { "code": 429, "status": "RESOURCE_EXHAUSTED", "message": "5 sessions per day" } } })]
}

fn frames(seen: &Seen) -> Vec<(At, Value)> {
    seen.lock().unwrap().clone()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Handle what the link reports until `done`.
fn run_until(w: &mut Worker, msgs: &Receiver<Msg>, mut done: impl FnMut(&Worker) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(w) {
        assert!(Instant::now() < deadline, "timed out; last error: {}", w.status.last_error());
        if let Ok(msg) = msgs.recv_timeout(Duration::from_millis(20)) {
            w.handle(msg);
        }
    }
}

#[test]
fn a_duplex_session_hears_runs_a_tool_and_answers_while_silence_keeps_flowing() {
    let (endpoint, seen) = service(|at, v| {
        let event = v["event_type"].as_str().unwrap_or("");
        let transcript = |id: &str, source: &str, text: &str| {
            vec![
                json!({ "event_type": "output.transcript.start", "transcript_id": id, "source": source }),
                json!({ "event_type": "output.transcript.delta", "transcript_id": id, "transcription_type": "final", "text": text }),
                json!({ "event_type": "output.transcript.stop", "transcript_id": id }),
            ]
        };
        match (at, event) {
            (At::Create, _) => vec![json!({ "http": 200, "json": { "id": "int-1" } })],
            (_, "interaction.connect") => vec![
                json!({ "event_type": "interaction.connected" }),
                json!({ "event_type": "interaction.status_update", "status": "idle" }),
            ],
            _ if has_sound(v) => {
                let mut out = transcript("u1", "user", "status report");
                out.push(json!({ "event_type": "interaction.status_update", "status": "requires_action" }));
                out.push(json!({ "event_type": "function_call", "call_id": "c1", "name": "capability", "arguments": { "id": "system_monitor" } }));
                out
            }
            (_, "function_result") => {
                let audio = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [1u8, 2, 3, 4]);
                let mut out = vec![json!({ "event_type": "output.audio.append", "data": audio })];
                out.extend(transcript("m1", "model", "All systems nominal."));
                out.push(json!({ "event_type": "interaction.status_update", "status": "idle" }));
                out
            }
            _ => Vec::new(),
        }
    });
    let host = Arc::new(MockHost { tool_delay_ms: 500, ..MockHost::default() });
    let (tx, rx) = mpsc::channel::<Msg>();
    let link = spawn_live_link(1, duplex_plan(endpoint), host.clone(), tx, Arc::default()).expect("link thread");
    link.tx.send(LinkIn::Audio(vec![1, 0, 2, 0])).unwrap();
    link.tx.send(LinkIn::StreamEnd).unwrap();
    let events = events_until(&rx, |e| matches!(e, LiveOut::TurnComplete | LiveOut::Closed { .. }));
    link.tx.send(LinkIn::Close).unwrap();
    assert!(matches!(&events[0], LiveOut::Ready { model, resumed: false } if model == DUPLEX), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, LiveOut::Resumption { handle } if handle == "int-1")), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, LiveOut::Transcript { who: TranscriptSource::User, text } if text == "status report")));
    assert!(events.iter().any(|e| matches!(e, LiveOut::ToolFinished { ok: true, .. })));
    assert!(events.iter().any(|e| matches!(e, LiveOut::Audio { samples, rate: 24_000 } if samples.len() == 2)));
    assert!(matches!(events.last(), Some(LiveOut::TurnComplete)), "{events:?}");
    assert_eq!(host.tools.lock().unwrap().len(), 1);

    let seen = frames(&seen);
    let at = |kind: &str| seen.iter().position(|(_, v)| v["event_type"] == kind).unwrap_or_else(|| panic!("no {kind}"));
    let spoke = seen.iter().position(|(_, v)| has_sound(v)).expect("the microphone audio arrived");
    let result = at("function_result");
    let silent = seen[spoke + 1..result].iter().filter(|(_, v)| v["event_type"] == "input.audio.append" && !has_sound(v)).count();
    assert!(silent >= 2, "silence goes on while the tool runs: {silent}");
    assert_eq!(seen[result].1["call_id"], "c1");
    assert_eq!((&seen[result].1["is_error"], &seen[result].1["result"]["ok"]), (&json!(false), &json!(true)));
    let created = seen.iter().find(|(a, v)| *a == At::Create && v.get("model").is_some()).expect("created over HTTPS");
    assert!(created.1["system_instruction"].as_str().is_some_and(|t| t.starts_with("You are KRATOS.")));
}

#[test]
fn a_used_up_model_is_passed_over_without_a_word_until_none_is_left() {
    let (endpoint, seen) = service(|at, v| match at {
        At::Create => quota(),
        _ if v.get("setup").is_some() => vec![json!({ "setupComplete": {} })],
        _ => Vec::new(),
    });
    let (mut w, msgs, _link, events) = worker_with_link(Arc::new(MockHost::default()));
    w.live = None;
    w.s.live_endpoint = endpoint;
    w.s.tts_provider = "windows_sapi".into();
    w.route = VoiceRoute::GeminiLive { model: DUPLEX.into(), voice: "Charon".into() };
    w.open_live();
    assert!(w.listens_only, "the duplex model is first");
    run_until(&mut w, &msgs, |w| w.ready_model.is_some());
    assert_eq!(w.ready_model.as_ref().map(|(m, _)| m.as_str()), Some("models/gemini-4-live"));
    assert!(!w.listens_only);
    let shown: Vec<KratosEvent> = events.try_iter().collect();
    assert!(!shown.iter().any(|e| matches!(e, KratosEvent::Caption { .. } | KratosEvent::Feed { .. })), "{shown:?}");
    // the next session does not ask for the used-up model again
    w.close_live();
    w.ready_model = None;
    w.open_live();
    run_until(&mut w, &msgs, |w| w.ready_model.is_some());
    let posts = frames(&seen).iter().filter(|(a, v)| *a == At::Create && v.get("model").is_some()).count();
    assert_eq!(posts, 1);
    // every model used up: one sentence, with the hour
    for model in realtime::FALLBACK_LIVE_MODELS.into_iter().chain([DUPLEX]) {
        w.s.health.used_up(model, "quota exceeded", chrono::Utc::now());
    }
    w.listen = Some(ListenState::new(false, 1_000));
    w.on_live_closed(Some("live session closed by server: You exceeded your current quota (1011)".into()));
    assert!(w.listen.is_none() && w.reconnect_at.is_none() && w.live.is_none());
    let said: Vec<String> =
        events.try_iter().filter_map(|e| if let KratosEvent::Caption { text, .. } = e { Some(text) } else { None }).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("back at "), "{said:?}");
}

#[test]
fn a_session_that_hits_its_limit_goes_on_with_the_next_model() {
    let (mut w, _msgs, _link, events) = worker_with_link(Arc::new(MockHost::default()));
    w.listen = Some(ListenState::new(false, 1_000));
    w.on_live(LiveOut::Ready { model: "models/gemini-live-1".into(), resumed: false });
    w.on_live_closed(Some("live session closed by server: You exceeded your current quota (1011)".into()));
    assert!(!w.s.health.usable("models/gemini-live-1", chrono::Utc::now()));
    assert!(w.reconnect_at.is_some() && w.listen.is_some(), "listening goes on");
    assert!(!events.try_iter().any(|e| matches!(e, KratosEvent::Caption { .. })));
}

#[test]
fn a_model_that_cannot_connect_twice_is_left_out() {
    let (endpoint, seen) = service(|at, v| match at {
        At::Create => vec![json!({ "http": 404, "json": { "error": { "code": 404, "message": "not here" } } })],
        _ if v.get("setup").is_some() => vec![json!({ "setupComplete": {} })],
        _ => Vec::new(),
    });
    let (mut w, msgs, _link, _events) = worker_with_link(Arc::new(MockHost::default()));
    w.close_live();
    w.s.live_endpoint = endpoint;
    w.route = VoiceRoute::GeminiLive { model: DUPLEX.into(), voice: "Charon".into() };
    for _ in 0..3 {
        w.ready_model = None;
        w.open_live();
        run_until(&mut w, &msgs, |w| w.ready_model.is_some());
        w.close_live();
    }
    let posts = frames(&seen).iter().filter(|(a, v)| *a == At::Create && v.get("model").is_some()).count();
    assert_eq!(posts, 2);
}

#[test]
fn a_typed_turn_never_goes_to_a_model_that_only_listens() {
    let host = Arc::new(MockHost::default());
    let (mut w, msgs, mut link, _events) = worker_with_link(host.clone());
    w.on_live(LiveOut::Ready { model: DUPLEX.into(), resumed: false });
    w.live_text("what is my cpu doing".into());
    assert_eq!(w.typed_inflight, 1, "the host answers");
    assert!(matches!(msgs.recv_timeout(Duration::from_secs(5)), Ok(Msg::TypedAnswered { .. })));
    assert_eq!(host.utterances.lock().unwrap().as_slice(), ["what is my cpu doing".to_string()]);
    assert!(!super::tests::link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::Text(_) | LinkIn::Note(_))));
}

#[test]
fn a_task_that_needs_words_moves_to_a_model_that_reads() {
    let (endpoint, seen) = service(|_, v| if v.get("setup").is_some() { vec![json!({ "setupComplete": {} })] } else { Vec::new() });
    let (mut w, msgs, mut link, _events) = worker_with_link(Arc::new(MockHost::default()));
    w.s.live_endpoint = endpoint;
    w.route = VoiceRoute::GeminiLive { model: DUPLEX.into(), voice: "Charon".into() };
    w.on_live(LiveOut::Ready { model: DUPLEX.into(), resumed: false });
    w.on_live(LiveOut::Resumption { handle: "int-1".into() });
    w.live_send(LinkIn::Note("The card was approved.".into()));
    assert!(super::tests::link_messages(&mut link).is_empty(), "without a task there is nobody to tell");
    w.request = "send the report".into();
    w.ensure_task();
    w.live_send(LinkIn::Note("The card was approved.".into()));
    let sent = super::tests::link_messages(&mut link);
    assert!(matches!(sent.as_slice(), [LinkIn::Finish, LinkIn::Close]), "the old session ends for good");
    run_until(&mut w, &msgs, |w| w.live.as_ref().is_some_and(|l| l.ready));
    assert_eq!(w.ready_model.as_ref().map(|(m, _)| m.as_str()), Some("models/gemini-4-live"));
    let told = || {
        frames(&seen).iter().find_map(|(_, v)| v.pointer("/clientContent/turns/0/parts/0/text").and_then(Value::as_str).map(str::to_string))
    };
    wait_for("the note", || told().is_some());
    let told = told().unwrap();
    assert!(told.contains("send the report") && told.contains("The card was approved."), "{told}");
    assert!(!frames(&seen).iter().any(|(at, _)| *at != At::Bidi), "no duplex session is spent on it");
}

#[test]
fn a_finished_turn_keeps_the_session_warm_and_silent() {
    let (mut w, _msgs, mut link, _events) = worker_with_link(Arc::new(MockHost::default()));
    w.on_live(LiveOut::Ready { model: DUPLEX.into(), resumed: false });
    w.listen = Some(ListenState::new(true, 1_000));
    w.stop_listening_now("standby");
    w.check_live(Instant::now() + Duration::from_secs(9 * 60));
    assert!(w.live.is_some(), "still there after nine minutes");
    // whatever the microphone still brings stays on this PC
    w.handle(Msg::TestMic(vec![0.4; 3_200]));
    assert!(!super::tests::link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::Audio(_))));
    w.check_live(Instant::now() + WARM_SESSION + Duration::from_secs(1));
    assert!(w.live.is_none());
}

// ----- Qwen ------------------------------------------------------------------

/// A Qwen service that calls one tool for the first sound and then answers.
fn qwen_service() -> (String, Seen) {
    let audio = |bytes: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
    service(move |at, v| match (at, v["type"].as_str().unwrap_or("")) {
        (At::Omni, "session.update") => vec![json!({ "type": "session.created" }), json!({ "type": "session.updated" })],
        (At::Omni, "input_audio_buffer.append") if v["audio"] == audio(&[1, 0, 2, 0]) => vec![
            json!({ "type": "input_audio_buffer.speech_started" }),
            json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "status report" }),
            json!({ "type": "response.created" }),
            json!({ "type": "response.function_call_arguments.done", "call_id": "c1", "name": "capability", "arguments": "{\"id\":\"system_monitor\"}" }),
            json!({ "type": "response.done" }),
        ],
        (At::Omni, "response.create") => vec![
            json!({ "type": "response.created" }),
            json!({ "type": "response.audio.delta", "delta": audio(&[1, 2, 3, 4]) }),
            json!({ "type": "response.audio_transcript.delta", "delta": "All systems nominal." }),
            json!({ "type": "response.done" }),
        ],
        _ => Vec::new(),
    })
}

#[test]
fn qwen_runs_a_tool_and_answers_once_the_result_is_in() {
    let (endpoint, seen) = qwen_service();
    let host = Arc::new(MockHost::default());
    let (tx, rx) = mpsc::channel::<Msg>();
    let plan = LinkPlan {
        key: String::new(),
        qwen: Some(("qwen-test".into(), endpoint.clone())),
        configured_model: omni::MODEL.into(),
        skip: realtime::FALLBACK_LIVE_MODELS.iter().map(|m| m.to_string()).collect(),
        ..live_plan(endpoint)
    };
    let link = spawn_live_link(1, plan, host.clone(), tx, Arc::default()).expect("link thread");
    link.tx.send(LinkIn::Audio(vec![1, 0, 2, 0])).unwrap();
    link.tx.send(LinkIn::StreamEnd).unwrap();
    let events = events_until(&rx, |e| matches!(e, LiveOut::TurnComplete | LiveOut::Closed { .. }));
    link.tx.send(LinkIn::Close).unwrap();
    assert!(matches!(&events[0], LiveOut::Ready { model, .. } if model == omni::MODEL), "{events:?}");
    assert!(events
        .iter()
        .any(|e| matches!(e, LiveOut::Transcript { who: TranscriptSource::User, text } if text.trim() == "status report")));
    assert!(events.iter().any(|e| matches!(e, LiveOut::ToolFinished { ok: true, .. })));
    assert!(events.iter().any(|e| matches!(e, LiveOut::Audio { samples, rate: 24_000 } if samples.len() == 2)));
    assert!(matches!(events.last(), Some(LiveOut::TurnComplete)), "{events:?}");
    assert_eq!(host.tools.lock().unwrap().as_slice(), [("capability".to_string(), json!({ "id": "system_monitor" }))]);
    let seen = frames(&seen);
    let head = seen[0].1["head"].as_str().unwrap_or("");
    assert!(head.contains("authorization: bearer qwen-test") && !head.lines().next().unwrap_or("").contains("qwen-test"), "{head}");
    let position = |kind: &str| seen.iter().position(|(_, v)| v["type"] == kind).unwrap_or_else(|| panic!("no {kind}"));
    let result = position("conversation.item.create");
    assert_eq!(seen[result].1["item"]["call_id"], "c1");
    let output: Value = serde_json::from_str(seen[result].1["item"]["output"].as_str().unwrap()).expect("the output is a JSON string");
    assert_eq!(output["ok"], true);
    assert!(position("response.create") > result);
    assert_eq!(seen.iter().filter(|(_, v)| v["type"] == "response.create").count(), 1);
}

#[test]
fn qwen_takes_over_when_no_gemini_model_is_left() {
    let (endpoint, _seen) = qwen_service();
    let (mut w, msgs, _link, events) = worker_with_link(Arc::new(MockHost::default()));
    w.close_live();
    w.route = VoiceRoute::GeminiLive { model: DUPLEX.into(), voice: "Charon".into() };
    for model in realtime::FALLBACK_LIVE_MODELS.into_iter().chain([DUPLEX]) {
        w.s.health.used_up(model, "quota exceeded", chrono::Utc::now());
    }
    assert!(!w.model_left());
    w.s.qwen_key = Some("qwen-test".into());
    assert!(!w.model_left(), "a key without a workspace is not enough");
    w.s.qwen_endpoint = endpoint;
    assert!(w.model_left());
    w.open_live();
    run_until(&mut w, &msgs, |w| w.ready_model.is_some());
    assert_eq!(w.ready_model.as_ref().map(|(m, _)| m.as_str()), Some(omni::MODEL));
    assert!(!w.listens_only);
    assert!(!events.try_iter().any(|e| matches!(e, KratosEvent::Caption { .. })), "nobody has to hear about it");
    // its own limit counts too
    w.close_live();
    w.s.health.used_up(omni::MODEL, "insufficient_quota", chrono::Utc::now());
    assert!(!w.model_left());
}

#[test]
fn the_settings_choose_qwen_only_when_it_is_complete() {
    let mut cfg = KratosConfig::default();
    let mut secrets = Secrets::default();
    secrets.insert_for_test("DASHSCOPE_API_KEY", "q-key");
    let s = VoiceSettings::from_config(&cfg, &secrets);
    assert!(!matches!(s.route, VoiceRoute::GeminiLive { .. }), "no workspace id");
    assert!(s.qwen_missing().is_some_and(|m| m.contains("workspace id") && !m.contains("DASHSCOPE")));
    cfg.voice.qwen_workspace = "llm-test".into();
    let s = VoiceSettings::from_config(&cfg, &secrets);
    assert_eq!(s.route_label(), "qwen_live · Tina", "no Gemini key: Qwen is the live voice");
    assert_eq!(s.live_order(), [omni::MODEL]);
    let live = s.live_config(omni::MODEL).unwrap();
    assert_eq!((live.voice.as_str(), live.api_key.as_str()), ("Tina", "q-key"));
    assert_eq!(live.endpoint_base, "wss://llm-test.ap-southeast-1.maas.aliyuncs.com/api-ws/v1/realtime");
    secrets.insert_for_test("GEMINI_API_KEY", "g-key");
    let s = VoiceSettings::from_config(&cfg, &secrets);
    assert_eq!(s.live_order().first().map(String::as_str), Some(kratos_core::config::DEFAULT_LIVE_MODEL));
    assert_eq!(s.live_order().last().map(String::as_str), Some(omni::MODEL), "the backup comes last");
    cfg.voice.stt_provider = "qwen_live".into();
    let s = VoiceSettings::from_config(&cfg, &secrets);
    assert_eq!(s.live_order().first().map(String::as_str), Some(omni::MODEL), "chosen");
    cfg.voice.qwen_workspace.clear();
    let s = VoiceSettings::from_config(&cfg, &secrets);
    assert!(s.live_key().is_none(), "what was meant for Qwen never goes to Google instead");
    assert!(!format!("{s:?}").contains("q-key"));
}

/// The words a model likes best, with nothing behind them: KRATOS does it.
#[test]
fn a_claim_to_watch_becomes_a_watch_that_wakes_the_model_until_the_owner_stops_it() {
    let host = Arc::new(MockHost::default());
    let (mut w, msgs, mut link, _events) = worker_with_link(host.clone());
    let say = |w: &mut Worker, who, text: &str| w.on_live(LiveOut::Transcript { who, text: text.into() });
    let shown = |link: &mut tokio::sync::mpsc::UnboundedReceiver<LinkIn>| {
        super::tests::link_messages(link).into_iter().filter(|m| matches!(m, LinkIn::Shown(..))).count()
    };
    say(&mut w, TranscriptSource::User, "answer Sam for me");
    say(&mut w, TranscriptSource::Model, "I am monitoring the chat, sir.");
    w.on_live(LiveOut::TurnComplete);
    assert_eq!(host.watching().as_deref(), Some("answer Sam for me"));
    assert!(!super::tests::link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::Note(_))), "waiting is no broken promise");

    // something changes, again and again: each time the model is woken after its turn
    for round in 0..2 {
        host.changes.lock().unwrap().push_back(("look".into(), vec![0xff, 0xd8]));
        w.keep_watch(Instant::now());
        run_until(&mut w, &msgs, |w| w.turn.woken);
        assert_eq!(shown(&mut link), 1, "round {round}");
        w.keep_watch(Instant::now());
        assert!(!w.vigil.looks(), "one thing at a time");
        w.on_live(LiveOut::ToolStarted { name: "desktop_action".into() });
        w.on_live(LiveOut::ToolFinished { name: "desktop_action".into(), ok: true });
        w.on_live(LiveOut::TurnComplete);
        assert!(!w.task_running() && host.watching().is_some());
    }

    // a change that comes while the owner talks is shown afterwards
    host.changes.lock().unwrap().push_back(("look".into(), vec![0xff, 0xd8]));
    w.keep_watch(Instant::now());
    say(&mut w, TranscriptSource::User, "and be nice");
    let deadline = Instant::now() + Duration::from_secs(5);
    while host.missed.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline);
        if let Ok(msg) = msgs.recv_timeout(Duration::from_millis(20)) {
            w.handle(msg);
        }
    }
    assert_eq!(shown(&mut link), 0);
    say(&mut w, TranscriptSource::Model, "Of course.");
    w.on_live(LiveOut::TurnComplete);

    // a stop ends the look that runs
    w.keep_watch(Instant::now());
    assert!(w.vigil.looks());
    w.local_stop("stop", false, true);
    assert!(host.watching().is_none());
    w.keep_watch(Instant::now());
    assert!(!w.vigil.looks());
}

#[test]
fn a_change_opens_a_session_when_none_is_open() {
    let (endpoint, seen) = service(|_, v| if v.get("setup").is_some() { vec![json!({ "setupComplete": {} })] } else { Vec::new() });
    let host = Arc::new(MockHost::default());
    let (mut w, msgs, _link, _events) = worker_with_link(host.clone());
    w.s.live_endpoint = endpoint;
    w.route = VoiceRoute::GeminiLive { model: DUPLEX.into(), voice: "Charon".into() };
    w.live = None;
    host.watch(Some("the chat"));
    host.changes.lock().unwrap().push_back(("something new".into(), vec![0xff, 0xd8, 0xff]));
    w.keep_watch(Instant::now());
    let turn = || {
        frames(&seen)
            .iter()
            .find_map(|(_, v)| v.pointer("/clientContent/turns/0/parts").filter(|p| p[1]["text"] == "something new").cloned())
    };
    run_until(&mut w, &msgs, |_| turn().is_some());
    assert_eq!(turn().unwrap()[0]["inlineData"], json!({ "mimeType": "image/jpeg", "data": "/9j/" }));
    assert!(!w.listens_only, "a model that takes text");
}

#[test]
fn changes_that_lead_to_nothing_come_less_often() {
    let host = Arc::new(MockHost::default());
    let (mut w, msgs, _link, _events) = worker_with_link(host.clone());
    host.watch(Some("the chat"));
    host.changes.lock().unwrap().push_back(("look".into(), vec![0xff, 0xd8]));
    let now = Instant::now();
    w.keep_watch(now);
    run_until(&mut w, &msgs, |w| w.turn.woken);
    w.on_live(LiveOut::ToolStarted { name: "watch_screen".into() });
    w.on_live(LiveOut::ToolFinished { name: "watch_screen".into(), ok: true });
    w.on_live(LiveOut::TurnComplete);
    w.keep_watch(Instant::now());
    assert!(!w.vigil.looks(), "a short rest");
    w.keep_watch(Instant::now() + Duration::from_secs(2));
    assert!(w.vigil.looks());
}

//! How a conversation flows through the voice worker: streamed stop words, the
//! talk key on the Windows route, interruptions, lost devices, a local server
//! that is down and settings changed in the middle of a sentence.

use super::tests::{
    call_frame, events_until, gate, link_messages, live_plan, noise, offline_settings, scripted_server, voice, worker_with_link, MockHost,
};
use super::*;

fn worker(route: VoiceRoute, host: Arc<MockHost>) -> (Worker, Receiver<Msg>, Receiver<KratosEvent>) {
    let (bus, events) = EventBus::channel();
    let (tx, msgs) = mpsc::channel();
    let mut settings = offline_settings();
    settings.input_device = Some(TEST_MIC.into());
    settings.route = route.clone();
    (Worker::new(settings, route, host, bus, gate(), Arc::new(VoiceStatus::default()), tx), msgs, events)
}

fn system() -> VoiceRoute {
    VoiceRoute::SystemStt { engine: "windows_speech".into() }
}

fn user(w: &mut Worker, text: &str) {
    w.on_live(LiveOut::Transcript { who: TranscriptSource::User, text: text.into() });
}

fn captions(events: &Receiver<KratosEvent>) -> Vec<String> {
    events.try_iter().filter_map(|e| if let KratosEvent::Caption { text, .. } = e { Some(text) } else { None }).collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ----- stop words while they arrive ------------------------------------------

#[test]
fn stop_the_music_in_pieces_is_a_command_and_a_bare_stop_still_stops() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, mut link, _e) = worker_with_link(host.clone());
    let gen = w.gen.load(Ordering::SeqCst);
    user(&mut w, " Stop");
    assert!(w.gen.load(Ordering::SeqCst) > gen, "speech is silenced at the first word");
    assert!(w.shared.lock().unwrap().stop_unsure(), "nothing new starts while it is unclear");
    user(&mut w, " the");
    user(&mut w, " music");
    assert!(w.stop_hold.is_none() && !w.shared.lock().unwrap().stop_unsure());
    w.check_stop_hold(Instant::now() + Duration::from_secs(1));
    assert!(w.live.is_some() && host.stops.lock().unwrap().is_empty(), "the session goes on");
    assert_eq!(w.turn.captions.user_text(), "Stop the music");
    assert!(link_messages(&mut link).is_empty());

    let host = Arc::new(MockHost::default());
    let (mut w, _m, mut link, _e) = worker_with_link(host.clone());
    user(&mut w, " Stop");
    w.check_stop_hold(Instant::now());
    assert!(w.live.is_some(), "waits a moment for an object");
    assert!(w.tick() <= Duration::from_millis(30), "the moment is not stretched by a slow tick");
    w.check_stop_hold(Instant::now() + STOP_SETTLE);
    assert!(w.live.is_none());
    assert!(matches!(link_messages(&mut link).as_slice(), [LinkIn::CancelTools, LinkIn::Close]));
    assert_eq!(host.stops.lock().unwrap().as_slice(), [("Stop".to_string(), false)]);
}

#[test]
fn a_command_that_begins_with_stop_survives_the_interruption_it_causes() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, _link, _e) = worker_with_link(host.clone());
    w.on_live(LiveOut::Transcript { who: TranscriptSource::Model, text: "Here is the forecast".into() });
    user(&mut w, " Stop");
    w.on_live(LiveOut::Interrupted);
    user(&mut w, " the music");
    assert!(w.stop_hold.is_none() && host.stops.lock().unwrap().is_empty());
    assert_eq!(w.turn.captions.user_text(), "Stop the music");
}

#[test]
fn freezing_a_row_does_not_latch_the_hard_stop() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, _link, _e) = worker_with_link(host.clone());
    for piece in [" Freeze", " the", " top row"] {
        user(&mut w, piece);
    }
    w.check_stop_hold(Instant::now() + Duration::from_secs(1));
    assert!(host.stops.lock().unwrap().is_empty() && w.live.is_some());
}

#[test]
fn a_tool_call_waits_until_a_possible_stop_word_is_settled() {
    for (second, runs) in [(" the music", 1), (" now", 0)] {
        let said = |text: &str| json!({ "serverContent": { "inputTranscription": { "text": text } } });
        let (endpoint, server) = scripted_server(1, move |_, msg| {
            if msg.get("setup").is_some() {
                vec![json!({ "setupComplete": {} }), said("Stop"), call_frame("call-1"), said(second)]
            } else if msg.get("toolResponse").is_some() {
                vec![json!({ "serverContent": { "turnComplete": true } })]
            } else {
                Vec::new()
            }
        });
        let host = Arc::new(MockHost::default());
        let (tx, rx) = mpsc::channel::<Msg>();
        let link = spawn_live_link(1, live_plan(endpoint), host.clone(), tx, Arc::default()).expect("link thread");
        let events = events_until(&rx, |e| matches!(e, LiveOut::TurnComplete));
        assert!(matches!(events.last(), Some(LiveOut::TurnComplete)), "the call was answered: {events:?}");
        link.tx.send(LinkIn::Close).unwrap();
        server.join().unwrap();
        assert_eq!(host.tools.lock().unwrap().len(), runs, "Stop{second}");
    }
}

// ----- the fast path ---------------------------------------------------------

#[test]
fn a_command_the_model_already_ran_is_not_run_again() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, _link, _e) = worker_with_link(host.clone());
    user(&mut w, "Open Chrome");
    w.on_live(LiveOut::ToolStarted { name: "capability".into() });
    w.turn.speech_end = Some(Instant::now());
    w.check_fast(Instant::now() + FAST_SETTLE);
    assert!(w.turn.fast_tried);
    // the session thread took the call, its message has not arrived yet
    let (mut early, _m, _link, _e) = worker_with_link(host.clone());
    let args = json!({ "id": "open_app", "args": { "app": "chrome" } });
    assert!(early.shared.lock().unwrap().claim_call("capability", &args, Instant::now()).is_none());
    user(&mut early, "Open Chrome");
    early.turn.speech_end = Some(Instant::now());
    early.check_fast(Instant::now() + FAST_SETTLE);
    std::thread::sleep(Duration::from_millis(50));
    assert!(host.utterances.lock().unwrap().is_empty(), "ran twice");
}

// ----- the talk key on the Windows route ----------------------------------------

#[test]
fn releasing_the_talk_key_still_answers_the_sentence_once() {
    let host = Arc::new(MockHost { system_script: Some(Vec::new()), ..MockHost::default() });
    let (mut w, _m, _e) = worker(system(), host.clone());
    let session = |w: &Worker| w.system_session;
    // the result comes after the release
    w.listen_start();
    let id = session(&w);
    w.handle(Msg::System { session: id, event: SystemSttEvent::Partial("open".into()) });
    w.listen_stop();
    assert!(w.listen.is_none() && w.system_stt.is_none(), "the microphone closes at once");
    w.handle(Msg::System { session: id, event: SystemSttEvent::Final("open notepad".into()) });
    w.handle(Msg::System { session: id, event: SystemSttEvent::Final("open notepad".into()) });
    wait_for("the answer", || !host.utterances.lock().unwrap().is_empty());
    w.check_drain(Instant::now() + SYSTEM_DRAIN);
    assert_eq!(host.utterances.lock().unwrap().as_slice(), ["open notepad".to_string()]);
    // no result at all: the last hypothesis is used
    w.utterance = None;
    w.listen_start();
    let id = session(&w);
    w.handle(Msg::System { session: id, event: SystemSttEvent::Partial("what time is it".into()) });
    w.listen_stop();
    w.check_drain(Instant::now());
    assert_eq!(host.utterances.lock().unwrap().len(), 1, "the recognizer gets its moment");
    w.check_drain(Instant::now() + SYSTEM_DRAIN);
    wait_for("the partial", || host.utterances.lock().unwrap().len() == 2);
    assert_eq!(host.utterances.lock().unwrap()[1], "what time is it");
}

#[test]
fn a_stop_or_a_foreign_voice_on_the_released_key_runs_nothing() {
    let host = Arc::new(MockHost { system_script: Some(Vec::new()), ..MockHost::default() });
    let (mut w, _m, _e) = worker(system(), host.clone());
    w.listen_start();
    let id = w.system_session;
    w.listen_stop();
    w.handle(Msg::System { session: id, event: SystemSttEvent::Final("stop".into()) });
    assert_eq!(host.stops.lock().unwrap().len(), 1);
    w.system_drain = Some(SystemDrain { until: Instant::now(), partial: "delete my files".into(), owner: false, tell: true });
    w.check_drain(Instant::now());
    w.system_drain = Some(SystemDrain { until: Instant::now(), partial: "open mail".into(), owner: true, tell: true });
    w.gate.hard_stop();
    w.check_halt();
    w.check_drain(Instant::now());
    std::thread::sleep(Duration::from_millis(50));
    assert!(host.utterances.lock().unwrap().is_empty());
}

// ----- interruptions -----------------------------------------------------------

#[test]
fn a_normal_voice_interrupts_when_nothing_leaks_back() {
    // a headset: the microphone hears almost nothing of KRATOS
    let mut headset = EchoGuard::new(true);
    for _ in 0..EchoGuard::MEASURE_FRAMES {
        assert_eq!(headset.admit(true, 0.1, 0.7), EchoDecision::Mute);
    }
    let decisions: Vec<_> = (0..EchoGuard::MEASURED_ONSET).map(|_| headset.admit(true, 0.5, 0.7)).collect();
    assert_eq!(decisions.last(), Some(&EchoDecision::BargeIn), "{decisions:?}");
    // a loud laptop speaker: its own echo never counts
    let mut laptop = EchoGuard::new(true);
    for i in 0..500 {
        let echo = if i % 7 == 0 { 0.58 } else { 0.5 };
        assert_eq!(laptop.admit(true, echo, 0.7), EchoDecision::Mute, "frame {i}");
    }
    // a quiet passage followed by a loud one: the echo grows with the output
    for (quiet, loud) in [((0.25, 0.3), (0.6, 0.7)), ((0.45, 0.5), (0.75, 0.8)), ((0.35, 0.55), (0.58, 0.8))] {
        let mut speaker = EchoGuard::new(true);
        for _ in 0..2 * EchoGuard::MEASURE_FRAMES {
            assert_eq!(speaker.admit(true, quiet.0, quiet.1), EchoDecision::Mute);
        }
        for i in 0..100 {
            assert_eq!(speaker.admit(true, loud.0, loud.1), EchoDecision::Mute, "KRATOS interrupted itself: {quiet:?} {loud:?} {i}");
        }
        // the echo of a word outlives it
        for _ in 0..5 {
            assert_eq!(speaker.admit(true, loud.0.min(0.55), 0.1), EchoDecision::Mute);
        }
    }
    // measured anew for every speech: the volume may have changed
    assert_eq!(headset.admit(false, 0.1, 0.0), EchoDecision::Pass);
    for _ in 0..10 {
        assert_eq!(headset.admit(true, 0.5, 0.7), EchoDecision::Mute);
    }
}

/// Frames loud enough to pass the strict bar.
fn shout(at: usize) -> Vec<f32> {
    voice(FRAME, at * FRAME).iter().map(|v| (v * 6.0).clamp(-0.9, 0.9)).collect()
}

#[test]
fn an_interruption_cuts_local_speech_and_ends_like_an_utterance() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, mut link, _e) = worker_with_link(host);
    w.listen = Some(ListenState::new(false, 1_000));
    w.speech_started = true;
    w.tts_inflight = 1;
    let gen = w.gen.load(Ordering::SeqCst);
    for i in 0..EchoGuard::ONSET_FRAMES as usize {
        w.on_frame(shout(i));
    }
    assert!(w.gen.load(Ordering::SeqCst) > gen, "a briefing the service knows nothing about stops here");
    let first = link_messages(&mut link);
    let bytes: usize = first.iter().map(|m| if let LinkIn::Audio(p) = m { p.len() } else { 0 }).sum();
    assert!(bytes >= FRAME * 2 * EchoGuard::ONSET_FRAMES as usize, "the muted first syllable is sent too ({bytes} bytes)");
    // a short "no": the detector never opened, the window closes it
    w.tts_inflight = 0;
    w.speech_started = false;
    let l = w.listen.as_mut().unwrap();
    l.vad.reset();
    l.barge_until = Some(Instant::now());
    let mut seed = 3;
    w.on_frame(noise(&mut seed, FRAME, 0.002));
    assert!(link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::StreamEnd)), "the service learns that the user finished");
    assert!(w.turn.speech_end.is_some() && w.turn.awaiting_reply);
}

#[test]
fn hands_free_shows_thinking_and_forgets_noise() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, mut link, events) = worker_with_link(host);
    w.listen = Some(ListenState::new(false, 1_000));
    let mut seed = 7;
    let speak = |w: &mut Worker, seed: &mut u32| {
        for i in 0..25 {
            w.on_frame(voice(FRAME, i * FRAME));
        }
        for _ in 0..70 {
            w.on_frame(noise(seed, FRAME, 0.002));
        }
    };
    speak(&mut w, &mut seed);
    assert!(link_messages(&mut link).iter().any(|m| matches!(m, LinkIn::StreamEnd)));
    assert!(w.turn.awaiting_reply, "an answer is due");
    w.sync_mode();
    assert_eq!(w.last_mode, Some(AssistantMode::Thinking));
    // no transcript: it was a cough
    w.check_live(Instant::now() + UNHEARD_WAIT);
    assert!(!w.turn.awaiting_reply);
    assert!(captions(&events).is_empty() && w.status.last_error().is_empty());
    // real words and no answer: say so
    speak(&mut w, &mut seed);
    user(&mut w, "what is the weather");
    w.check_live(Instant::now() + UNHEARD_WAIT);
    assert!(w.turn.awaiting_reply);
    w.check_live(Instant::now() + SPOKEN_REPLY_WAIT);
    assert!(!w.turn.awaiting_reply && w.status.last_error().contains("No reply"));
}

#[test]
fn the_wake_word_is_heard_while_kratos_works_and_speaks() {
    use crate::wake::tests::trained;
    for barge_in in [true, false] {
        let (bus, _events) = EventBus::channel();
        let (tx, _msgs) = mpsc::channel();
        let mut s = offline_settings();
        s.input_device = Some(TEST_MIC.into());
        s.route = system();
        s.barge_in = barge_in;
        s.wake = Some(WakeConfig { model: trained(), sensitivity: crate::wake::WakeSensitivity::Normal });
        let mut w = Worker::new(s, system(), Arc::new(MockHost::default()), bus, gate(), Arc::default(), tx);
        w.pump();
        assert!(w.wake_listening());
        w.turn.tools_running = 1;
        w.speech_started = true;
        w.tts_inflight = 1;
        w.pump();
        assert_eq!(w.wake_listening(), barge_in, "\"KRATOS, stop\" needs a listener");
        w.gate.hard_stop();
        w.pump();
        assert!(!w.wake_listening(), "a hard stop closes the microphone in every mode");
    }
}

// ----- devices -------------------------------------------------------------------

#[test]
fn hands_free_survives_a_lost_microphone() {
    let (mut w, _m, _e) = worker(VoiceRoute::LocalStt { url: "http://127.0.0.1:9/v1".into() }, Arc::new(MockHost::default()));
    w.s.continuous = true;
    w.s.input_device = offline_settings().input_device;
    w.listen = Some(ListenState::new(false, 1_000));
    let mut now = Instant::now();
    for _ in 0..6 {
        w.mic_lost("Microphone lost", "unplugged".into());
        now += MIC_RETRY[3] + Duration::from_secs(1);
        w.check_mic_retry(now);
        assert!(w.listen.is_some() && w.mic_retry.is_some(), "still trying");
    }
    w.s.input_device = Some(TEST_MIC.into());
    w.check_mic_retry(now + MIC_RETRY[3] + Duration::from_secs(1));
    assert!(w.listen.is_some() && w.mic_retry.is_none(), "listening again");
    // a push-to-talk turn has someone waiting: it ends with the reason
    w.listen = Some(ListenState::new(true, 1_000));
    w.mic_lost("Microphone lost", "unplugged".into());
    assert!(w.listen.is_none() && w.mic_retry.is_none());
}

#[test]
fn hands_free_restarts_the_recognizer_after_a_network_blip_only() {
    let host = Arc::new(MockHost { system_script: Some(Vec::new()), ..MockHost::default() });
    let (mut w, _m, _e) = worker(system(), host.clone());
    w.s.continuous = true;
    w.listen_start();
    w.on_system(SystemSttEvent::Lost("network trouble".into()));
    assert!(w.listen.is_some() && w.system_stt.is_none());
    w.check_mic_retry(Instant::now() + MIC_RETRY[0]);
    assert!(w.system_stt.is_some());
    assert_eq!(host.system_starts.load(Ordering::SeqCst), 2);
    w.on_system(SystemSttEvent::Failed("turn on online speech recognition".into()));
    assert!(w.listen.is_none() && w.mic_retry.is_none(), "only the user can fix that");
}

// ----- a Whisper server on this PC -------------------------------------------------

#[test]
fn a_chosen_whisper_server_is_waited_for_never_replaced() {
    let mut s = offline_settings();
    s.gemini_key = Some("k".into());
    s.stt_provider = "whisper".into();
    let down = RouteProbe { whisper_reachable: false, system_stt: Some("windows_speech".into()) };
    s.apply_probe(&down);
    assert!(matches!(s.route, VoiceRoute::LocalStt { .. }) && s.whisper_waiting && s.fallback_route.is_none());
    let (bus, _events) = EventBus::channel();
    let (tx, _msgs) = mpsc::channel();
    let route = s.route.clone();
    let mut w = Worker::new(s, route.clone(), Arc::new(MockHost::default()), bus, gate(), Arc::default(), tx);
    w.on_whisper_probe(false);
    assert_eq!(w.route, route);
    assert!(w.status.last_error().contains(WHISPER_WAITING));
    assert!(w.whisper.next > Instant::now() + Duration::from_secs(3), "asked again in a while, not in a loop");
    w.on_whisper_probe(true);
    assert!(!w.whisper.waiting);
    // chosen by KRATOS itself: Windows speech steps in and hands back
    let mut s = offline_settings();
    s.stt_provider = "auto".into();
    s.apply_probe(&RouteProbe { whisper_reachable: true, ..down });
    assert_eq!(s.fallback_route, Some(system()));
    let (bus, _events) = EventBus::channel();
    let (tx, _msgs) = mpsc::channel();
    let mut w = Worker::new(s.clone(), s.route.clone(), Arc::new(MockHost::default()), bus, gate(), Arc::default(), tx);
    for id in 1..=2 {
        w.utterance = Some(UtteranceJob { id, gen: 0, answering: false });
        w.on_transcribed(id, Err("connection refused".into()));
    }
    assert!(w.whisper.waiting);
    w.on_whisper_probe(false);
    assert_eq!(w.route, system());
    w.on_whisper_probe(true);
    assert_eq!(w.route, s.route);
}

#[test]
fn a_spoken_stop_is_read_while_the_agent_still_works() {
    let host = Arc::new(MockHost::default());
    let (mut w, _m, _e) = worker(VoiceRoute::LocalStt { url: "http://127.0.0.1:9/v1".into() }, host.clone());
    w.s.whisper_url = String::new();
    w.utterance = Some(UtteranceJob { id: 1, gen: 0, answering: true });
    w.next_utterance = 1;
    w.submit_utterance(vec![0.0; 1_600]);
    assert!(w.side_transcripts.contains(&2), "transcribed now, not after the turn");
    w.on_transcribed(2, Ok("stop".into()));
    assert_eq!(host.stops.lock().unwrap().len(), 1);
    assert!(w.utterance.is_none());
}

// ----- synthesis --------------------------------------------------------------------

#[test]
fn a_stuck_synthesizer_never_speaks_late() {
    let (mut w, _m, _e) = worker(system(), Arc::new(MockHost::default()));
    let gen = w.gen.load(Ordering::SeqCst);
    w.tts_worker = 4;
    w.tts_inflight = 1;
    w.check_tts(Instant::now() + TTS_STUCK + Duration::from_secs(1));
    assert_eq!(w.tts_inflight, 0);
    assert!(w.gen.load(Ordering::SeqCst) > gen, "its audio belongs to the past");
    // the next line has its own thread; the old one's report does not end it
    w.tts_worker = 5;
    w.tts_inflight = 1;
    w.on_speech(SpeechOut::Done { worker: 4, error: None });
    assert_eq!(w.tts_inflight, 1);
    let mut chain = TtsChain::new(vec![TtsBackend::Gemini, TtsBackend::Local], Duration::from_secs(90));
    let now = Instant::now();
    chain.failed(TtsBackend::Gemini, now);
    chain.failed(TtsBackend::Gemini, now);
    assert_eq!(chain.plan(now + Duration::from_secs(100), None), vec![TtsBackend::Local], "a second failure waits longer");
    assert_eq!(chain.plan(now + Duration::from_secs(181), None).len(), 2);
}

// ----- a setting changed in the middle of a turn ---------------------------------------

#[test]
fn a_new_engine_waits_for_the_old_sentence_but_not_for_the_user() {
    let slow = || Arc::new(MockHost { synth_delay_ms: 700, ..MockHost::default() });
    let (bus, _events) = EventBus::channel();
    let gate = gate();
    let mut settings = offline_settings();
    settings.route = system();
    settings.tts_provider = "windows_sapi".into();
    let old = Arc::new(VoiceEngine::start(settings.clone(), slow(), bus.clone(), gate.clone()));
    old.speak("The orb is blue now.");
    let status = old.status();
    let new = VoiceEngine::start_after(Some(old), settings.clone(), slow(), bus.clone(), gate.clone());
    std::thread::sleep(Duration::from_millis(250));
    assert!(status.speaking.load(Ordering::SeqCst), "the sentence is not cut off");
    assert!(new.status().is_busy(), "the new engine reports the old one's state");
    wait_for("the old engine closes", || !status.speaking.load(Ordering::SeqCst));
    assert!(new.wait_idle(Duration::from_secs(5)));
    // a stop during the handover is obeyed at once
    let old = Arc::new(new);
    old.speak("One more long line.");
    let new = VoiceEngine::start_after(Some(old.clone()), settings, slow(), bus, gate);
    std::thread::sleep(Duration::from_millis(100));
    let asked = Instant::now();
    new.send(VoiceCommand::Stop);
    wait_for("silence", || !old.status().speaking.load(Ordering::SeqCst));
    assert!(asked.elapsed() < Duration::from_millis(600), "{:?}", asked.elapsed());
}

#[test]
fn hands_free_listening_goes_on_in_the_new_engine() {
    let host = || Arc::new(MockHost { system_script: Some(Vec::new()), ..MockHost::default() });
    let (bus, _events) = EventBus::channel();
    let gate = gate();
    let mut settings = offline_settings();
    settings.route = system();
    settings.input_device = Some(TEST_MIC.into());
    settings.continuous = true;
    let old = Arc::new(VoiceEngine::start(settings.clone(), host(), bus.clone(), gate.clone()));
    old.send(VoiceCommand::Listen);
    wait_for("listening", || old.status().hands_free.load(Ordering::SeqCst));
    let next = host();
    let new = VoiceEngine::start_after(Some(old), settings, next.clone(), bus, gate);
    wait_for("the new engine listens", || next.system_starts.load(Ordering::SeqCst) == 1);
    wait_for("its status", || new.status().listening.load(Ordering::SeqCst));
}

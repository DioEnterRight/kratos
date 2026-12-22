//! The screen feed on the Live link, against a local mock server.

use super::*;
use crate::vision::{EyesSession, VideoSetup};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
struct Seen {
    sent: Mutex<Vec<u64>>,
    dropped: AtomicBool,
}

struct Session(Arc<Seen>);

impl EyesSession for Session {
    fn sent(&self, id: u64, _took: Duration) {
        self.0.sent.lock().unwrap().push(id);
    }
    fn failed(&self, _error: &str) {}
}

impl Drop for Session {
    fn drop(&mut self) {
        self.0.dropped.store(true, Ordering::SeqCst);
    }
}

/// A host that sees: one frame waiting at the start, one more "after acting".
struct SeeingHost {
    seen: Arc<Seen>,
    frames: watch::Sender<Option<Arc<VideoFrame>>>,
}

fn frame(id: u64) -> Option<Arc<VideoFrame>> {
    Some(Arc::new(VideoFrame { id, jpeg: vec![0xff, 0xd8, id as u8] }))
}

impl VoiceHost for SeeingHost {
    fn handle_utterance(&self, _: &str) -> String {
        String::new()
    }
    fn tool_call(&self, _: &str, _: &Value) -> Value {
        self.frames.send_replace(frame(2));
        json!({ "ok": true })
    }
    fn tool_declarations(&self) -> Vec<Value> {
        Vec::new()
    }
    fn system_prompt(&self) -> String {
        "test".into()
    }
    fn synthesize_local(&self, _: &str) -> Result<(Vec<f32>, u32), String> {
        Err("no speech in this test".into())
    }
    fn live_eyes(&self) -> Option<LiveEyes> {
        self.frames.send_replace(None);
        let frames = self.frames.subscribe();
        self.frames.send_replace(frame(1));
        let setup = VideoSetup { media_resolution: "high".into(), all_video_turns: true };
        Some(LiveEyes { frames, setup, session: Arc::new(Session(self.seen.clone())) })
    }
}

/// Refuses the turn-coverage field once, then records what arrives and asks
/// for one tool call after the first picture.
fn server() -> (String, std::thread::JoinHandle<Vec<Value>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let handle = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let mut seen = Vec::new();
            while let Ok(Ok((tcp, _))) = tokio::time::timeout(Duration::from_secs(10), listener.accept()).await {
                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { continue };
                let Some(Ok(first)) = ws.next().await else { continue };
                let setup: Value = serde_json::from_str(first.to_text().unwrap_or("{}")).unwrap_or(Value::Null);
                seen.push(setup.clone());
                if setup.pointer("/setup/realtimeInputConfig/turnCoverage").is_some() {
                    let close = CloseFrame { code: CloseCode::Invalid, reason: "Unknown name \"turnCoverage\"".into() };
                    let _ = ws.send(Message::Close(Some(close))).await;
                    continue;
                }
                let text = |v: Value| Message::Text(v.to_string().into());
                let _ = ws.send(text(json!({ "setupComplete": {} }))).await;
                let mut asked = false;
                while let Some(Ok(msg)) = ws.next().await {
                    let Ok(body) = msg.to_text() else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(body) else { continue };
                    let video = v.pointer("/realtimeInput/video").is_some();
                    let answer = v.get("toolResponse").is_some();
                    seen.push(v);
                    if video && !asked {
                        asked = true;
                        let call = json!({ "toolCall": { "functionCalls": [{ "id": "c1", "name": "capability", "args": {} }] } });
                        let _ = ws.send(text(call)).await;
                    }
                    if answer {
                        let _ = ws.send(text(json!({ "serverContent": { "turnComplete": true } }))).await;
                    }
                }
                break;
            }
            seen
        })
    });
    (format!("ws://{addr}/ws"), handle)
}

#[test]
fn frames_reach_the_session_and_the_one_after_an_action_precedes_its_result() {
    let (endpoint, server) = server();
    let seen = Arc::new(Seen::default());
    let (frames, _keep) = watch::channel(None);
    let host = Arc::new(SeeingHost { seen: seen.clone(), frames });
    let (tx, rx) = mpsc::channel::<Msg>();
    let plan = LinkPlan {
        key: "test-key".into(),
        configured_model: "a-live-model".into(),
        preferred_model: None,
        voice: "Charon".into(),
        language: "auto".into(),
        endpoint,
        silence_ms: 1_000,
    };
    let link = spawn_live_link(1, plan, host, tx, Arc::new(Mutex::new(LinkShared::default()))).expect("link thread");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut ready = String::new();
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Msg::Live { event: LiveOut::Ready { model }, .. }) => ready = model,
            Ok(Msg::Live { event: LiveOut::TurnComplete | LiveOut::Closed { .. }, .. }) => break,
            _ => {}
        }
    }
    link.tx.send(LinkIn::Close).unwrap();
    let wire = server.join().unwrap();

    assert_eq!(ready, "models/a-live-model", "the refused field did not cost the model: {wire:?}");
    let setups: Vec<&Value> = wire.iter().filter(|v| v.get("setup").is_some()).collect();
    assert_eq!(setups.len(), 2);
    assert!(setups[1].pointer("/setup/generationConfig/mediaResolution").is_none());
    let kinds: Vec<&str> = wire
        .iter()
        .filter_map(|v| {
            if v.pointer("/realtimeInput/video/mimeType").is_some() {
                Some("video")
            } else {
                v.get("toolResponse").map(|_| "result")
            }
        })
        .collect();
    assert_eq!(kinds, ["video", "video", "result"], "{wire:?}");
    assert_eq!(*seen.sent.lock().unwrap(), [1, 2]);
    let wait = Instant::now();
    while !seen.dropped.load(Ordering::SeqCst) {
        assert!(wait.elapsed() < Duration::from_secs(5), "the capture session ends with the link");
        std::thread::sleep(Duration::from_millis(5));
    }
}

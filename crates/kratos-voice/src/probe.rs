//! A headless diagnostic for the Gemini Live wire protocol: one session, a
//! scripted user, every tool call answered with a canned result (nothing is
//! ever executed, no audio device is opened). It prints the setup model, the
//! kind of each server frame and the close code; never the key.

use crate::engine::tool_response_payload;
use crate::realtime::{
    audio_chunk_message, audio_stream_end_message, redact_key, setup_message, text_turn_message, tool_response_message, LiveConfig,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// How the scripted user talks to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// `clientContent` with `turnComplete`.
    Content,
    /// `realtimeInput.text`.
    Realtime,
    /// PCM speech through `realtimeInput.audio`, then `audioStreamEnd`.
    Audio,
}

/// What the client does while a tool call is pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum During {
    Nothing,
    Silence,
    StreamEnd,
    Content,
    Realtime,
}

/// Which id the tool answer carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerId {
    Right,
    /// An id this session never issued (another session's call).
    Unknown,
    /// The right answer, then the same one again.
    Twice,
}

pub struct ProbePlan {
    pub cfg: LiveConfig,
    /// User turns, sent one after the other's `turnComplete`.
    pub says: Vec<String>,
    /// PCM16LE 16 kHz of each turn ([`Input::Audio`]).
    pub speech: Vec<Vec<u8>>,
    pub input: Input,
    pub during: During,
    pub answer: AnswerId,
    /// How long the pretend tool runs.
    pub tool_time: Duration,
    pub ping: bool,
    /// Keep streaming silence between and after turns (an open microphone).
    pub open_mic: bool,
    /// Merged into the setup object (dev experiments).
    pub patch: Value,
    /// Stop after this long.
    pub limit: Duration,
}

fn merge(into: &mut Value, patch: &Value) {
    match (into, patch) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (a, b) => *a = b.clone(),
    }
}

/// The interesting part of a frame in a few words.
fn describe(v: &Value) -> String {
    let mut out = Vec::new();
    for (key, val) in v.as_object().cloned().unwrap_or_else(Map::new) {
        out.push(match key.as_str() {
            "serverContent" => {
                let mut bits: Vec<String> = Vec::new();
                for (k, inner) in val.as_object().cloned().unwrap_or_else(Map::new) {
                    match k.as_str() {
                        "modelTurn" => {
                            // text parts matter: they can be model reasoning, not speech
                            let texts: Vec<String> = inner["parts"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|p| {
                                    let thought = p["thought"].as_bool().unwrap_or(false);
                                    p["text"]
                                        .as_str()
                                        .map(|t| format!("TEXT PART thought={thought} {:?}", t.chars().take(90).collect::<String>()))
                                })
                                .collect();
                            bits.push(if texts.is_empty() { "audio".into() } else { texts.join("+") });
                        }
                        "inputTranscription" | "outputTranscription" => {
                            bits.push(format!("{k}={:?}", inner.get("text").and_then(Value::as_str).unwrap_or("")));
                        }
                        _ => bits.push(k),
                    }
                }
                bits.join("+")
            }
            "toolCall" => {
                let calls = val.pointer("/functionCalls").and_then(Value::as_array).cloned().unwrap_or_default();
                let names: Vec<String> = calls.iter().map(|c| format!("{}#{}", c["name"].as_str().unwrap_or("?"), c["id"])).collect();
                format!("TOOL CALL {}", names.join(", "))
            }
            "sessionResumptionUpdate" => format!("resumption resumable={}", val.get("resumable").and_then(Value::as_bool).unwrap_or(false)),
            "usageMetadata" => format!("usage {}", val.get("totalTokenCount").cloned().unwrap_or(Value::Null)),
            _ => format!("{key} {}", val.to_string().chars().take(160).collect::<String>()),
        });
    }
    out.join(" | ")
}

fn realtime(text: &str) -> Value {
    json!({ "realtimeInput": { "text": text } })
}

/// Calls still waiting for their answer (`id`, `name`), since when, and whether
/// the "while pending" message went out.
type Pending = (Vec<(String, String)>, Instant, bool);

/// Run one scripted session. `log` gets one line per event; the return value
/// is `(newest resumption handle, how it ended)`.
pub async fn run(plan: ProbePlan, mut log: impl FnMut(String)) -> Result<(Option<String>, String), String> {
    let key = plan.cfg.api_key.clone();
    let clean = |e: String| redact_key(&e, &key);
    let mut setup = setup_message(&plan.cfg);
    merge(&mut setup["setup"], &plan.patch);
    let bytes = setup.to_string().len();
    let t0 = Instant::now();
    let at = move || format!("{:>6} ms", t0.elapsed().as_millis());
    let (socket, _) = connect_async(plan.cfg.endpoint()).await.map_err(|e| clean(format!("connect failed: {e}")))?;
    let (mut tx, mut rx) = socket.split();
    macro_rules! send {
        ($v:expr) => {
            tx.send(Message::Text($v.to_string().into())).await.map_err(|e| clean(format!("send failed: {e}")))?
        };
    }
    send!(setup);
    log(format!("{} setup sent: {} ({bytes} bytes)", at(), plan.cfg.model_path()));
    let silence = audio_chunk_message(&vec![0u8; 16_000 / 50 * 2], 16_000);
    let mut handle = None;
    let mut turn = 0usize;
    let mut say_next = false;
    let mut ready = false;
    let mut speech: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();
    let mut pending: Option<Pending> = None;
    let mut frame = tokio::time::interval(Duration::from_millis(20));
    let mut ping = tokio::time::interval(Duration::from_secs(3));
    let mut quiet_since: Option<Instant> = None;
    let mut audio_run = 0u32;
    loop {
        if t0.elapsed() > plan.limit {
            let _ = tx.send(Message::Close(None)).await;
            return Ok((handle, "alive at the time limit".into()));
        }
        if quiet_since.is_some_and(|t| t.elapsed() > Duration::from_secs(6)) {
            let _ = tx.send(Message::Close(None)).await;
            return Ok((handle, "script finished, session still healthy".into()));
        }
        if say_next {
            say_next = false;
            match plan.says.get(turn) {
                Some(text) => {
                    log(format!("{} USER ({:?}) {text}", at(), plan.input));
                    match plan.input {
                        Input::Content => send!(text_turn_message(text)),
                        Input::Realtime => send!(realtime(text)),
                        Input::Audio => speech.extend(
                            plan.speech.get(turn).map(|s| s.chunks(640).map(<[u8]>::to_vec).collect::<Vec<_>>()).unwrap_or_default(),
                        ),
                    }
                    turn += 1;
                    quiet_since = None;
                }
                None => quiet_since = Some(Instant::now()),
            }
        }
        tokio::select! {
            _ = frame.tick(), if ready => {
                if let Some(chunk) = speech.pop_front() {
                    send!(audio_chunk_message(&chunk, 16_000));
                    if speech.is_empty() && !plan.open_mic {
                        send!(audio_stream_end_message());
                    }
                } else if plan.open_mic && (pending.is_none() || plan.during == During::Silence) {
                    send!(silence);
                } else if pending.is_some() && plan.during == During::Silence {
                    send!(silence);
                }
                let due = pending.as_ref().is_some_and(|(_, since, _)| since.elapsed() >= plan.tool_time);
                if let Some((_, since, done)) = pending.as_mut() {
                    if !*done && since.elapsed() >= plan.tool_time / 2 {
                        *done = true;
                        let msg = match plan.during {
                            During::Content => Some(text_turn_message("How is it going?")),
                            During::Realtime => Some(realtime("How is it going?")),
                            During::StreamEnd => Some(audio_stream_end_message()),
                            During::Nothing | During::Silence => None,
                        };
                        if let Some(msg) = msg {
                            log(format!("{} sent while the call is pending: {:?}", at(), plan.during));
                            send!(msg);
                        }
                    }
                }
                if due {
                    // one answer per message, call by call, as the engine does
                    let (mut calls, _, done) = pending.take().unwrap_or((Vec::new(), Instant::now(), false));
                    if calls.is_empty() {
                        continue;
                    }
                    let (id, name) = calls.remove(0);
                    let id = if plan.answer == AnswerId::Unknown { "function-call-1234567890123456789".into() } else { id };
                    if !calls.is_empty() {
                        pending = Some((calls, Instant::now(), done));
                    }
                    let msg = tool_response_message(&[(id, name, tool_response_payload(json!({ "ok": true, "summary": "Done. The value is 42." })))], None);
                    log(format!("{} tool answer sent ({:?})", at(), plan.answer));
                    send!(msg);
                    if plan.answer == AnswerId::Twice {
                        send!(msg);
                    }
                }
            }
            _ = ping.tick(), if plan.ping && ready => {
                tx.send(Message::Ping(Vec::new().into())).await.map_err(|e| clean(format!("ping failed: {e}")))?;
            }
            got = rx.next() => {
                let value: Value = match got {
                    Some(Ok(Message::Text(t))) => serde_json::from_str(&t).unwrap_or(Value::Null),
                    Some(Ok(Message::Binary(b))) => serde_json::from_slice(&b).unwrap_or(Value::Null),
                    Some(Ok(Message::Close(f))) => {
                        let why = f.map(|f| format!("{} {}", u16::from(f.code), f.reason)).unwrap_or_else(|| "no code".into());
                        return Ok((handle, clean(format!("CLOSED at {}: {why}", at()))));
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Ok((handle, clean(format!("READ ERROR at {}: {e}", at())))),
                    None => return Ok((handle, format!("socket ended at {}", at()))),
                };
                let line = describe(&value);
                if line == "audio" {
                    audio_run += 1;
                } else {
                    if audio_run > 0 {
                        log(format!("{} audio x{audio_run}", at()));
                        audio_run = 0;
                    }
                    log(format!("{} {line}", at()));
                }
                if value.get("setupComplete").is_some() {
                    ready = true;
                    say_next = true;
                }
                if let Some(h) = value.pointer("/sessionResumptionUpdate/newHandle").and_then(Value::as_str) {
                    if !h.is_empty() {
                        handle = Some(h.to_string());
                    }
                }
                if let Some(calls) = value.pointer("/toolCall/functionCalls").and_then(Value::as_array) {
                    // some models send one `toolCall` message per call: collect them
                    let mut waiting = pending.take().unwrap_or_else(|| (Vec::new(), Instant::now(), false));
                    waiting.0.extend(
                        calls.iter().map(|c| (c["id"].as_str().unwrap_or("").to_string(), c["name"].as_str().unwrap_or("").to_string())),
                    );
                    pending = Some(waiting);
                    quiet_since = None;
                }
                if value.pointer("/serverContent/turnComplete").and_then(Value::as_bool) == Some(true) && pending.is_none() {
                    say_next = true;
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

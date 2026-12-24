//! `qwen3.8-omni-flash-realtime` on Alibaba Cloud Model Studio (Singapore):
//! the live voice used when no Gemini model is left, or when the owner picks
//! it. Same interface as [`crate::realtime`].
//!
//! Not documented by the service, so decided here: how a finished session
//! setup is told apart (`session.updated`), that a reply is not cancelled by a
//! client message (what is left of it is dropped when the user speaks), and
//! that a turn typed over a reply waits for its `response.done`.

use crate::duplex::lower_types;
use crate::link::{frame_line, step};
use crate::models::limit_used_up;
use crate::realtime::{redact_key, LiveConfig, LiveEvent, TranscriptSource};
use crate::wire::{base64_of, json_of, Socket, Writer};
use base64::Engine as _;
use futures_util::stream::SplitStream;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

/// The model, as it is named in KRATOS's lists.
pub const MODEL: &str = "qwen3.8-omni-flash-realtime";
/// Its voice (the Gemini voice names mean nothing to it).
pub const VOICE: &str = "Tina";
const TRANSCRIBER: &str = "qwen3-asr-flash-realtime";
/// The largest picture the service takes.
const PICTURE_MAX: usize = 190 * 1024;
/// 100 ms of 16 kHz PCM16.
const SILENCE: [u8; 3_200] = [0; 3_200];

/// The session settings, sent first.
pub fn session_update(cfg: &LiveConfig) -> Value {
    let mut session = json!({
        "modalities": ["text", "audio"],
        "audio": {
            "input": { "format": { "type": "pcm", "sample_rate": cfg.input_rate } },
            "output": { "voice": cfg.voice, "format": { "type": "pcm", "sample_rate": cfg.output_rate } }
        },
        "turn_detection": { "type": "server_vad", "silence_duration_ms": cfg.silence_ms.clamp(200, 6_000) },
        "input_audio_transcription": { "model": TRANSCRIBER }
    });
    if !cfg.system_prompt.trim().is_empty() {
        session["instructions"] = json!(cfg.system_prompt);
    }
    if !cfg.tools.is_empty() {
        let tools = cfg.tools.iter().map(|t| {
            let parameters = t.get("parameters").map_or_else(|| json!({ "type": "object", "properties": {} }), lower_types);
            json!({ "type": "function", "function": { "name": t["name"], "description": t["description"], "parameters": parameters } })
        });
        session["tools"] = tools.collect();
    }
    json!({ "type": "session.update", "session": session })
}

fn audio_message(pcm16le: &[u8]) -> Value {
    json!({ "type": "input_audio_buffer.append", "audio": base64_of(pcm16le) })
}

fn answer_message() -> Value {
    json!({ "type": "response.create" })
}

fn text_message(text: &str) -> Value {
    json!({
        "type": "conversation.item.create",
        "item": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] }
    })
}

fn result_message(call_id: &str, response: &Value) -> Value {
    json!({
        "type": "conversation.item.create",
        "item": { "type": "function_call_output", "call_id": call_id, "output": response.to_string() }
    })
}

/// What both halves know about the reply in progress.
#[derive(Default)]
struct Round {
    /// Calls the model waits for.
    open: HashSet<String>,
    /// A reply is being generated.
    responding: bool,
    /// The model has something to answer as soon as nothing is open.
    owed: bool,
}

impl Round {
    /// Whether the next reply can be asked for now (it then counts as asked).
    fn due(&mut self) -> bool {
        let due = self.owed && !self.responding && self.open.is_empty();
        self.owed &= !due;
        due
    }
}

type Shared = Arc<Mutex<Round>>;

fn lock(round: &Shared) -> MutexGuard<'_, Round> {
    round.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Write half of a session.
pub struct OmniSink {
    writer: Writer,
    round: Shared,
    /// End-of-speech silence, in 100 ms steps.
    tail: usize,
    /// Audio was sent: only then a picture is taken.
    heard: bool,
}

impl OmniSink {
    pub async fn send_json(&mut self, value: Value) -> Result<(), String> {
        self.writer.json(&value)
    }

    pub async fn send_audio(&mut self, pcm16le: &[u8], _rate: u32) -> Result<(), String> {
        self.heard = true;
        self.writer.audio(&audio_message(pcm16le))
    }

    /// Show the model the screen: at most one JPEG a second, of 190 KB at most,
    /// and only once some audio was sent.
    pub async fn send_video(&mut self, jpeg: &[u8]) -> Result<(), String> {
        if jpeg.len() > PICTURE_MAX {
            tracing::warn!("qwen: a picture of {} KB is too large and was not sent", jpeg.len() / 1024);
            return Ok(());
        }
        if !self.heard {
            self.send_audio(&SILENCE, crate::dsp::STREAM_RATE).await?;
        }
        self.writer.picture(&json!({ "type": "input_image_buffer.append", "image": base64_of(jpeg) }))
    }

    pub async fn ping(&mut self) -> Result<(), String> {
        self.writer.ping()
    }

    /// The server ends an utterance after a pause: give it one.
    pub async fn end_audio_stream(&mut self) -> Result<(), String> {
        for _ in 0..self.tail {
            self.writer.audio(&audio_message(&SILENCE))?;
        }
        Ok(())
    }

    fn ask(&mut self) -> Result<(), String> {
        if lock(&self.round).due() {
            self.writer.json(&answer_message())?;
        }
        Ok(())
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.writer.json(&text_message(text))?;
        lock(&self.round).owed = true;
        self.ask()
    }

    /// The reply is asked for when the last call of the round is answered.
    pub async fn send_tool_responses(&mut self, responses: &[(String, String, Value)], picture: Option<&[u8]>) -> Result<(), String> {
        if let Some(jpeg) = picture.filter(|p| !p.is_empty()) {
            self.send_video(jpeg).await?;
        }
        for (id, _, response) in responses {
            self.writer.json(&result_message(id, response))?;
            let mut round = lock(&self.round);
            round.open.remove(id);
            round.owed = true;
        }
        self.ask()
    }

    pub fn is_closed(&self) -> bool {
        self.writer.is_closed()
    }

    pub async fn close(&mut self) {
        self.writer.close().await
    }
}

/// Server messages to [`LiveEvent`]s.
struct Reader {
    round: Shared,
    ready: bool,
    /// The current reply asked for a tool: its end is not the end of the turn.
    called: bool,
    /// Reply audio went out since the user last spoke.
    spoke: bool,
    /// The user talks over this reply: the rest of it is dropped.
    cut: bool,
    /// The words of the current reply came in pieces.
    streamed: bool,
}

impl Reader {
    fn new(round: Shared) -> Self {
        Self { round, ready: false, called: false, spoke: false, cut: false, streamed: false }
    }

    /// The events of one message, and whether the next reply is to be asked for.
    /// `Err`: the session is over.
    fn read(&mut self, value: &Value) -> Result<(Vec<LiveEvent>, bool), String> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
        let said = |who, text: &str| LiveEvent::Transcript { who, text: text.to_string() };
        let mut events = Vec::new();
        let mut ask = false;
        match text("type") {
            "session.updated" => {
                if !std::mem::replace(&mut self.ready, true) {
                    events.push(LiveEvent::SetupComplete);
                }
            }
            "response.created" => {
                lock(&self.round).responding = true;
                (self.called, self.cut, self.streamed) = (false, false, false);
            }
            "response.audio.delta" if !self.cut => {
                if let Ok(pcm16le) = base64::engine::general_purpose::STANDARD.decode(text("delta")) {
                    if !pcm16le.is_empty() {
                        self.spoke = true;
                        events.push(LiveEvent::Audio { pcm16le, mime: None });
                    }
                }
            }
            "response.audio_transcript.delta" if !self.cut && !text("delta").is_empty() => {
                self.streamed = true;
                events.push(said(TranscriptSource::Model, text("delta")));
            }
            "response.audio_transcript.done" if !self.cut && !self.streamed && !text("transcript").is_empty() => {
                events.push(said(TranscriptSource::Model, text("transcript")));
            }
            "conversation.item.input_audio_transcription.completed" if !text("transcript").trim().is_empty() => {
                events.push(said(TranscriptSource::User, &format!(" {}", text("transcript").trim())));
            }
            "input_audio_buffer.speech_started" => {
                let mid_reply = lock(&self.round).responding;
                self.cut = mid_reply;
                if std::mem::take(&mut self.spoke) || mid_reply {
                    events.push(LiveEvent::Interrupted);
                }
            }
            "response.function_call_arguments.done" => {
                let id = text("call_id").to_string();
                let args = serde_json::from_str(text("arguments")).unwrap_or_else(|_| json!({}));
                self.called = true;
                lock(&self.round).open.insert(id.clone());
                events.push(LiveEvent::ToolCall { id, name: text("name").into(), args });
            }
            "response.done" => {
                let mut round = lock(&self.round);
                round.responding = false;
                ask = round.due();
                if !self.called && !self.cut {
                    events.push(LiveEvent::TurnComplete);
                }
            }
            "error" => {
                let error = value.get("error").unwrap_or(value);
                let part = |key: &str| error.get(key).and_then(Value::as_str).unwrap_or("");
                let line = format!("qwen: {}: {}", if part("code").is_empty() { part("type") } else { part("code") }, part("message"));
                if !self.ready || limit_used_up(&line) {
                    return Err(line);
                }
                tracing::warn!("{line}");
            }
            _ => {}
        }
        Ok((events, ask))
    }
}

/// Read half of a session.
pub struct OmniStream {
    stream: SplitStream<Socket>,
    writer: Writer,
    reader: Reader,
    closed: bool,
}

impl OmniStream {
    /// The next events. Cancel-safe: nothing is awaited but the socket.
    pub async fn next_events(&mut self) -> Result<Vec<LiveEvent>, String> {
        if self.closed {
            return Ok(vec![LiveEvent::Closed]);
        }
        let end = loop {
            let message = match self.stream.next().await {
                Some(Ok(message)) => message,
                Some(Err(e)) => break Err(format!("live voice read failed: {e}")),
                None => break Ok(vec![LiveEvent::Closed]),
            };
            if let Message::Close(frame) = &message {
                let said = frame.as_ref().filter(|f| !f.reason.is_empty());
                break said.map_or(Ok(vec![LiveEvent::Closed]), |f| Err(format!("qwen: {} ({})", f.reason, u16::from(f.code))));
            }
            let Some(value) = json_of(&message) else { continue };
            step(|| format!("server: {}", frame_line(&value)));
            match self.reader.read(&value) {
                Ok((events, ask)) => {
                    if ask {
                        let _ = self.writer.json(&answer_message());
                    }
                    if !events.is_empty() {
                        return Ok(events);
                    }
                }
                Err(e) => break Err(e),
            }
        };
        self.closed = true;
        end
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

/// Connect and send the session settings; [`LiveEvent::SetupComplete`] follows.
/// `cfg.endpoint_base` is the address of the workspace, without the model.
pub async fn connect_split(cfg: &LiveConfig) -> Result<(OmniSink, OmniStream), String> {
    if cfg.api_key.trim().is_empty() || cfg.endpoint_base.trim().is_empty() {
        return Err("qwen: the key or the workspace id is missing".into());
    }
    let failed = |e: String| format!("qwen: connect failed: {}", redact_key(&e, cfg.api_key.trim()));
    let url = format!("{}?model={}", cfg.endpoint_base.trim(), cfg.model.trim_start_matches("models/"));
    let mut request = url.into_client_request().map_err(|e| failed(e.to_string()))?;
    let bearer = HeaderValue::from_str(&format!("Bearer {}", cfg.api_key.trim()));
    request.headers_mut().insert("authorization", bearer.map_err(|_| failed("the key has characters a key cannot have".into()))?);
    let (socket, _) = connect_async(request).await.map_err(|e| failed(e.to_string()))?;
    let (sink, stream) = socket.split();
    let mut writer = Writer::spawn(sink, None);
    let hello = session_update(cfg);
    step(|| format!("socket open; client: {}", frame_line(&hello)));
    writer.json(&hello)?;
    let round = Shared::default();
    let tail = cfg.silence_ms.clamp(200, 6_000) as usize / 100 + 3;
    let reading = OmniStream { stream, writer: writer.clone(), reader: Reader::new(round.clone()), closed: false };
    Ok((OmniSink { writer, round, tail, heard: false }, reading))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> LiveConfig {
        let mut cfg = LiveConfig::new("k", MODEL, VOICE);
        cfg.system_prompt = "You are KRATOS.".into();
        cfg.silence_ms = 1_000;
        cfg.tools = vec![json!({ "name": "capability", "description": "x", "parameters": { "type": "OBJECT", "properties": {} } })];
        cfg
    }

    #[test]
    fn the_session_settings_have_the_documented_fields() {
        let session = &session_update(&cfg())["session"];
        assert_eq!(session["modalities"], json!(["text", "audio"]));
        assert_eq!(session["instructions"], "You are KRATOS.");
        assert_eq!(session["audio"]["input"]["format"], json!({ "type": "pcm", "sample_rate": 16_000 }));
        assert_eq!(session["audio"]["output"]["voice"], "Tina");
        assert_eq!(session["audio"]["output"]["format"]["sample_rate"], 24_000);
        assert_eq!(session["turn_detection"], json!({ "type": "server_vad", "silence_duration_ms": 1_000 }));
        assert_eq!(session["input_audio_transcription"]["model"], TRANSCRIBER);
        assert_eq!(session["tools"][0]["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn a_reply_is_asked_for_once_every_call_of_the_round_is_answered() {
        let round = Shared::default();
        let mut r = Reader::new(round.clone());
        let mut read = |v: Value| r.read(&v).unwrap();
        assert_eq!(read(json!({ "type": "session.updated" })).0, vec![LiveEvent::SetupComplete]);
        read(json!({ "type": "response.created" }));
        for id in ["a", "b"] {
            let call = read(
                json!({ "type": "response.function_call_arguments.done", "call_id": id, "name": "capability", "arguments": "{\"id\":\"x\"}" }),
            );
            assert_eq!(call.0, vec![LiveEvent::ToolCall { id: id.into(), name: "capability".into(), args: json!({ "id": "x" }) }]);
        }
        let answer = |id: &str| {
            let mut round = lock(&round);
            round.open.remove(id);
            round.owed = true;
            round.due()
        };
        assert!(!answer("a"), "b is still running, and the reply that asked is not finished");
        let (events, ask) = read(json!({ "type": "response.done" }));
        assert!(events.is_empty() && !ask, "a reply that calls a tool does not end the turn");
        assert!(answer("b"));
        assert!(!lock(&round).due(), "asked once");
        read(json!({ "type": "response.created" }));
        assert_eq!(read(json!({ "type": "response.done" })), (vec![LiveEvent::TurnComplete], false));
    }

    #[test]
    fn talking_over_a_reply_drops_the_rest_of_it() {
        let mut r = Reader::new(Shared::default());
        let mut read = |v: Value| r.read(&v).unwrap().0;
        read(json!({ "type": "session.updated" }));
        assert!(read(json!({ "type": "input_audio_buffer.speech_started" })).is_empty(), "nobody was interrupted");
        read(json!({ "type": "response.created" }));
        let audio = json!({ "type": "response.audio.delta", "delta": base64_of(&[1, 2]) });
        assert_eq!(read(audio.clone()).len(), 1);
        assert_eq!(read(json!({ "type": "input_audio_buffer.speech_started" })), vec![LiveEvent::Interrupted]);
        assert!(read(audio.clone()).is_empty());
        assert!(read(json!({ "type": "response.done" })).is_empty(), "the turn already ended with the interruption");
        read(json!({ "type": "response.created" }));
        assert_eq!(read(audio).len(), 1);
        assert_eq!(
            read(json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "open chrome" })),
            vec![LiveEvent::Transcript { who: TranscriptSource::User, text: " open chrome".into() }]
        );
    }

    #[test]
    fn errors_end_the_session_only_when_nothing_can_follow() {
        let mut r = Reader::new(Shared::default());
        let error = |code: &str| json!({ "type": "error", "error": { "type": "x", "code": code, "message": "m" } });
        assert!(r.read(&error("invalid_value")).is_err(), "a refused setup");
        r.read(&json!({ "type": "session.updated" })).unwrap();
        assert!(r.read(&error("invalid_value")).is_ok());
        assert!(limit_used_up(&r.read(&error("insufficient_quota")).unwrap_err()));
    }
}

//! Streaming voice session against the Gemini Live API over a secure
//! WebSocket, plus the small routing table that decides whether a turn uses
//! the live model, a local Whisper-compatible server, or nothing at all.
//!
//! Nothing here spawns threads or touches devices; the app drives the session
//! and feeds PCM16 chunks produced by [`crate::audio`].

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

const LIVE_ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// Settings for one live voice session.
#[derive(Clone, PartialEq, Eq)]
pub struct LiveConfig {
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub system_prompt: String,
    pub input_rate: u32,
    pub output_rate: u32,
    pub language: String,
}

impl LiveConfig {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>, voice: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            model: model.into(),
            voice: voice.into(),
            system_prompt: String::new(),
            input_rate: crate::dsp::STREAM_RATE,
            output_rate: crate::dsp::REPLY_RATE,
            language: "en-IN".into(),
        }
    }

    /// The key-bearing endpoint. Never log the result: it contains the key.
    pub fn endpoint(&self) -> String {
        format!("{LIVE_ENDPOINT}?key={}", self.api_key)
    }

    /// Normalise model names such as `gemini-2.5-flash` into `models/...`.
    pub fn model_path(&self) -> String {
        if self.model.starts_with("models/") {
            self.model.clone()
        } else {
            format!("models/{}", self.model)
        }
    }
}

/// The first frame the server expects after the socket opens.
pub fn setup_message(cfg: &LiveConfig) -> Value {
    let mut setup = json!({
        "model": cfg.model_path(),
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": cfg.voice } },
                "languageCode": cfg.language
            }
        },
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
        "realtimeInputConfig": {
            "automaticActivityDetection": {
                "disabled": false,
                "prefixPaddingMs": 40,
                "silenceDurationMs": 650
            }
        }
    });
    if !cfg.system_prompt.trim().is_empty() {
        setup["systemInstruction"] = json!({ "parts": [{ "text": cfg.system_prompt }] });
    }
    json!({ "setup": setup })
}

/// One 16-bit little-endian PCM chunk for the live session.
pub fn audio_chunk_message(pcm16le: &[u8], rate: u32) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(pcm16le);
    json!({
        "realtimeInput": {
            "audio": {
                "data": data,
                "mimeType": format!("audio/pcm;rate={rate}")
            }
        }
    })
}

/// Tells the server the user finished speaking so it can answer immediately.
pub fn audio_stream_end_message() -> Value {
    json!({ "realtimeInput": { "audioStreamEnd": true } })
}

/// A text turn typed into the live session.
pub fn text_turn_message(text: &str) -> Value {
    json!({
        "clientContent": {
            "turns": [{ "role": "user", "parts": [{ "text": text }] }],
            "turnComplete": true
        }
    })
}

/// Events decoded from server frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    SetupComplete,
    /// Model audio as little-endian PCM16; usually 24 kHz mono.
    Audio { pcm16le: Vec<u8>, mime: Option<String> },
    /// Transcribed speech (user input or model output).
    Transcript { who: TranscriptSource, text: String },
    TurnComplete,
    /// The user barged in; discard queued model audio.
    Interrupted,
    /// The server will close soon; reconnect before the deadline.
    GoAway,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptSource {
    User,
    Model,
}

fn mime_rate(mime: &str) -> Option<u32> {
    let (_, rate) = mime.split_once("rate=")?;
    rate.trim().parse::<u32>().ok()
}

/// Decode one server frame into zero or more events.
pub fn parse_server_message(value: &Value) -> Vec<LiveEvent> {
    let mut events = Vec::new();
    if value.get("setupComplete").is_some() {
        events.push(LiveEvent::SetupComplete);
    }
    if let Some(feedback) = value.pointer("/serverContent/inputTranscription") {
        if let Some(text) = feedback.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                events.push(LiveEvent::Transcript { who: TranscriptSource::User, text: text.to_string() });
            }
        }
    }
    if let Some(feedback) = value.pointer("/serverContent/outputTranscription") {
        if let Some(text) = feedback.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                events.push(LiveEvent::Transcript { who: TranscriptSource::Model, text: text.to_string() });
            }
        }
    }
    if let Some(parts) = value.pointer("/serverContent/modelTurn/parts").and_then(Value::as_array) {
        for part in parts {
            if let Some(inline) = part.get("inlineData") {
                let mime = inline.get("mimeType").and_then(Value::as_str).map(str::to_string);
                let data = inline.get("data").and_then(Value::as_str).unwrap_or("");
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                    if !bytes.is_empty() {
                        events.push(LiveEvent::Audio { pcm16le: bytes, mime });
                    }
                }
            } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    events.push(LiveEvent::Transcript { who: TranscriptSource::Model, text: text.to_string() });
                }
            }
        }
    }
    if value.pointer("/serverContent/interrupted").and_then(Value::as_bool) == Some(true) {
        events.push(LiveEvent::Interrupted);
    }
    if value.pointer("/serverContent/turnComplete").and_then(Value::as_bool) == Some(true) {
        events.push(LiveEvent::TurnComplete);
    }
    if value.get("goAway").is_some() {
        events.push(LiveEvent::GoAway);
    }
    events
}

/// Sample rate advertised by an audio event, defaulting to 24 kHz.
pub fn event_rate(event: &LiveEvent) -> u32 {
    match event {
        LiveEvent::Audio { mime: Some(mime), .. } => mime_rate(mime).unwrap_or(crate::dsp::REPLY_RATE),
        _ => crate::dsp::REPLY_RATE,
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A connected live voice session.
pub struct LiveSession {
    socket: Socket,
    closed: bool,
}

impl LiveSession {
    /// Connect and immediately send the setup frame. Setup completion arrives
    /// as the first [`LiveEvent::SetupComplete`].
    pub async fn connect(cfg: &LiveConfig) -> Result<Self, String> {
        if cfg.api_key.trim().is_empty() {
            return Err("Gemini API key is missing: set GEMINI_API_KEY".into());
        }
        let (mut socket, _) = connect_async(cfg.endpoint()).await.map_err(|e| format!("live voice connect failed: {e}"))?;
        let setup = setup_message(cfg).to_string();
        socket.send(Message::Text(setup.into())).await.map_err(|e| format!("live voice setup send failed: {e}"))?;
        Ok(Self { socket, closed: false })
    }

    async fn send_json(&mut self, value: Value) -> Result<(), String> {
        if self.closed {
            return Err("live voice session is closed".into());
        }
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .map_err(|e| format!("live voice send failed: {e}"))
    }

    pub async fn send_audio(&mut self, pcm16le: &[u8], rate: u32) -> Result<(), String> {
        self.send_json(audio_chunk_message(pcm16le, rate)).await
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_json(text_turn_message(text)).await
    }

    pub async fn interrupt(&mut self) -> Result<(), String> {
        self.send_json(json!({ "clientContent": { "turnComplete": true, "interrupt": true } })).await
    }

    /// Await the next server frame and decode its events. Returns an empty
    /// vector for frames that carry nothing useful (pings, unknown payloads).
    pub async fn next_events(&mut self) -> Result<Vec<LiveEvent>, String> {
        if self.closed {
            return Ok(vec![LiveEvent::Closed]);
        }
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(&text).map_err(|e| format!("bad live frame: {e}"))?;
                    return Ok(parse_server_message(&value));
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let value: Value = serde_json::from_slice(&bytes).map_err(|e| format!("bad live frame: {e}"))?;
                    return Ok(parse_server_message(&value));
                }
                Some(Ok(Message::Close(_))) | None => {
                    self.closed = true;
                    return Ok(vec![LiveEvent::Closed]);
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => {
                    self.closed = true;
                    return Err(format!("live voice read failed: {e}"));
                }
            }
        }
    }

    pub async fn close(mut self) {
        self.closed = true;
        let _ = self.socket.close(None).await;
    }
}

/// Send one complete recorded utterance and collect the reply audio.
///
/// Returns `(reply_pcm16le, reply_rate, transcripts)`. Stops on turn complete,
/// socket close, or when `max_wait` elapses.
pub async fn run_live_turn(cfg: &LiveConfig, utterance_pcm16le: &[u8], input_rate: u32, max_wait: Duration) -> Result<(Vec<u8>, u32, Vec<String>), String> {
    let mut session = LiveSession::connect(cfg).await?;
    let deadline = tokio::time::Instant::now() + max_wait;
    // Wait for setupComplete before streaming, but do not fail if the server
    // answers directly.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = session.next_events().await?;
            if events.contains(&LiveEvent::Closed) {
                return Err("live session closed before setup completed".to_string());
            }
            if events.contains(&LiveEvent::SetupComplete) {
                return Ok(());
            }
        }
    })
    .await
    .map_err(|_| "timed out waiting for live session setup".to_string())??;

    let chunk_bytes = input_rate as usize / 1000 * 2 * 40; // 40 ms of PCM16
    for chunk in utterance_pcm16le.chunks(chunk_bytes.max(320)) {
        session.send_audio(chunk, input_rate).await?;
    }
    session.send_json(audio_stream_end_message()).await?;

    let mut reply = Vec::new();
    let mut reply_rate = cfg.output_rate;
    let mut transcripts = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let events = match tokio::time::timeout(remaining, session.next_events()).await {
            Ok(Ok(events)) => events,
            Ok(Err(e)) => return Err(e),
            Err(_) => break,
        };
        let mut done = false;
        for event in events {
            match event {
                LiveEvent::Audio { pcm16le, mime } => {
                    if let Some(m) = mime.as_deref().and_then(mime_rate) {
                        reply_rate = m;
                    }
                    reply.extend_from_slice(&pcm16le);
                }
                LiveEvent::Transcript { who: TranscriptSource::Model, text } => transcripts.push(text),
                LiveEvent::TurnComplete | LiveEvent::Closed => done = true,
                LiveEvent::Interrupted => transcript_marker(&mut transcripts),
                _ => {}
            }
        }
        if done || session.closed {
            break;
        }
    }
    session.close().await;
    Ok((reply, reply_rate, transcripts))
}

fn transcript_marker(transcripts: &mut Vec<String>) {
    if transcripts.last().map(|t| t.as_str()) != Some("[interrupted]") {
        transcripts.push("[interrupted]".into());
    }
}

/// How a spoken turn should be handled on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceRoute {
    /// Full duplex speech-to-speech with the Gemini Live model.
    GeminiLive { model: String, voice: String },
    /// Record, transcribe through a local Whisper-compatible HTTP server,
    /// answer through the text brain and speak with native TTS.
    LocalStt { url: String },
    /// Text-only mode.
    Unavailable { reason: String },
}

/// Pick the best available route from configuration and credentials.
pub fn choose_route(gemini_key: Option<&str>, live_model: &str, live_voice: &str, local_stt_url: Option<&str>, voice_enabled: bool) -> VoiceRoute {
    if !voice_enabled {
        return VoiceRoute::Unavailable { reason: "voice is disabled in [voice].enabled".into() };
    }
    if let Some(key) = gemini_key.filter(|k| !k.trim().is_empty()) {
        let _ = key;
        return VoiceRoute::GeminiLive { model: live_model.to_string(), voice: live_voice.to_string() };
    }
    if let Some(url) = local_stt_url.filter(|u| !u.trim().is_empty()) {
        return VoiceRoute::LocalStt { url: url.trim_end_matches('/').to_string() };
    }
    VoiceRoute::Unavailable { reason: "no GEMINI_API_KEY and no [voice].stt_url configured".into() }
}

/// Strip markdown and code fences so speech synthesis reads naturally.
pub fn speakable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut clean = String::with_capacity(trimmed.len());
        for ch in trimmed.chars() {
            match ch {
                '*' | '`' | '#' | '_' | '>' => {}
                _ => clean.push(ch),
            }
        }
        let clean = clean.trim().trim_start_matches(['-', '•']).trim();
        if clean.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(clean);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> LiveConfig {
        let mut c = LiveConfig::new("test-key", "gemini-2.5-flash-native-audio-preview", "Charon");
        c.system_prompt = "You are Kratos.".into();
        c
    }

    #[test]
    fn setup_frame_has_model_and_voice() {
        let msg = setup_message(&cfg());
        assert_eq!(msg["setup"]["model"], "models/gemini-2.5-flash-native-audio-preview");
        assert_eq!(msg["setup"]["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(msg["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Charon");
        assert_eq!(msg["setup"]["systemInstruction"]["parts"][0]["text"], "You are Kratos.");
        assert!(msg["setup"].get("inputAudioTranscription").is_some());
    }

    #[test]
    fn setup_frame_omits_empty_system_instruction() {
        let mut c = cfg();
        c.system_prompt.clear();
        assert!(setup_message(&c)["setup"].get("systemInstruction").is_none());
        c.model = "models/already-prefixed".into();
        assert_eq!(setup_message(&c)["setup"]["model"], "models/already-prefixed");
    }

    #[test]
    fn endpoint_contains_key_and_config_is_comparable() {
        let c = cfg();
        assert!(c.endpoint().contains("key=test-key"));
        assert!(c.clone() == c);
    }

    #[test]
    fn audio_chunk_is_base64_with_rate() {
        let msg = audio_chunk_message(&[1, 2, 3, 4], 16_000);
        assert_eq!(msg["realtimeInput"]["audio"]["data"], "AQIDBA==");
        assert_eq!(msg["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
        assert_eq!(audio_stream_end_message()["realtimeInput"]["audioStreamEnd"], true);
    }

    #[test]
    fn text_turn_is_a_complete_client_turn() {
        let msg = text_turn_message("status report");
        assert_eq!(msg["clientContent"]["turns"][0]["parts"][0]["text"], "status report");
        assert_eq!(msg["clientContent"]["turnComplete"], true);
    }

    #[test]
    fn parses_setup_audio_and_turn_complete() {
        let audio = base64::engine::general_purpose::STANDARD.encode([9u8, 8, 7, 6]);
        let frame = json!({
            "serverContent": {
                "modelTurn": { "parts": [
                    { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio } },
                    { "text": "Systems nominal." }
                ]},
                "outputTranscription": { "text": "Systems nominal." },
                "turnComplete": true
            }
        });
        let events = parse_server_message(&frame);
        // Transcription events may be emitted before the audio part, so look for
        // the audio event rather than assuming a position.
        assert!(events.iter().any(|e| matches!(e, LiveEvent::Audio { pcm16le, mime: Some(m) } if pcm16le == &[9, 8, 7, 6] && m == "audio/pcm;rate=24000")));
        assert!(events.contains(&LiveEvent::Transcript { who: TranscriptSource::Model, text: "Systems nominal.".into() }));
        assert!(events.contains(&LiveEvent::TurnComplete));
    }

    #[test]
    fn parses_setup_complete_interrupt_and_go_away() {
        assert_eq!(parse_server_message(&json!({ "setupComplete": {} })), vec![LiveEvent::SetupComplete]);
        assert_eq!(
            parse_server_message(&json!({ "serverContent": { "interrupted": true } })),
            vec![LiveEvent::Interrupted]
        );
        assert_eq!(parse_server_message(&json!({ "goAway": { "timeLeft": "5s" } })), vec![LiveEvent::GoAway]);
        assert!(parse_server_message(&json!({ "unknown": 1 })).is_empty());
    }

    #[test]
    fn input_transcription_is_attributed_to_user() {
        let events = parse_server_message(&json!({ "serverContent": { "inputTranscription": { "text": "open chrome" } } }));
        assert_eq!(events, vec![LiveEvent::Transcript { who: TranscriptSource::User, text: "open chrome".into() }]);
    }

    #[test]
    fn audio_event_rate_reads_mime() {
        let ev = LiveEvent::Audio { pcm16le: vec![], mime: Some("audio/pcm;rate=16000".into()) };
        assert_eq!(event_rate(&ev), 16_000);
        let ev = LiveEvent::Audio { pcm16le: vec![], mime: None };
        assert_eq!(event_rate(&ev), 24_000);
    }

    #[test]
    fn routing_prefers_live_then_local_then_off() {
        assert_eq!(
            choose_route(Some("k"), "m", "Charon", Some("http://localhost:9000"), true),
            VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() }
        );
        assert_eq!(
            choose_route(None, "m", "Charon", Some("http://localhost:9000/"), true),
            VoiceRoute::LocalStt { url: "http://localhost:9000".into() }
        );
        assert!(matches!(choose_route(None, "m", "Charon", None, true), VoiceRoute::Unavailable { .. }));
        assert!(matches!(choose_route(Some("k"), "m", "Charon", None, false), VoiceRoute::Unavailable { .. }));
    }

    #[tokio::test]
    async fn connecting_without_key_fails_fast() {
        let mut c = cfg();
        c.api_key.clear();
        match LiveSession::connect(&c).await {
            Ok(_) => panic!("a session without an API key must be rejected before connecting"),
            Err(err) => assert!(err.contains("GEMINI_API_KEY"), "unexpected error: {err}"),
        }
    }

    #[test]
    fn speakable_strips_markdown_and_code() {
        let text = "## Status\n**All systems** nominal.\n```rust\nlet x = 1;\n```\n- `cargo` check running";
        assert_eq!(speakable(text), "Status All systems nominal. cargo check running");
    }
}

//! The Live Interactions API, which `gemini-live-duplex-1` speaks instead of
//! `BidiGenerateContent`: an interaction is created over HTTPS, joined over a
//! WebSocket, and listens and talks at the same time.
//!
//! What differs from [`crate::realtime`]:
//! * audio must never stop: while nothing comes from the microphone the writer
//!   sends silence (zeros made here, never captured sound);
//! * the server alone decides when somebody finished speaking;
//! * it takes no text once the interaction runs ([`crate::models::takes_text`]).
//!
//! Not documented, so each is kept in one place: the envelope that joins an
//! interaction ([`connect_event`]), the one that creates it over the socket
//! ([`create_event`]), and how an interruption is reported ([`interrupted`]).

use crate::link::{frame_line, step};
use crate::models::limit_used_up;
use crate::realtime::{redact_key, LiveConfig, LiveEvent, TranscriptSource};
use base64::Engine as _;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

const GOOGLE_HOST: &str = "generativelanguage.googleapis.com";
const PATH: &str = "/v1beta/interactions";
const KEY_HEADER: &str = "x-goog-api-key";
/// Creating the interaction, and joining it, may take this long each.
const CREATE_TIMEOUT: Duration = Duration::from_secs(4);
const JOIN_TIMEOUT: Duration = Duration::from_secs(3);
/// While the microphone is quiet: this much silence, this often (real time, so
/// the server's end-of-speech clock runs at its normal speed).
const SILENCE_EVERY: Duration = Duration::from_millis(100);
const SILENCE_BYTES: usize = 3_200;
/// The service takes one picture a second.
const VIDEO_EVERY: Duration = Duration::from_secs(1);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn base64_of(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

// ----- messages --------------------------------------------------------------

/// `(create over HTTPS, join over the socket)`. A custom Live endpoint (a
/// proxy, a test server) is asked for the same paths on its own host.
fn endpoints(live_endpoint: &str) -> (String, String) {
    let own = url::Url::parse(live_endpoint.trim()).ok().filter(|u| u.host_str().is_some_and(|h| h != GOOGLE_HOST));
    let (host, tls) = match &own {
        Some(u) => {
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            (format!("{}{port}", u.host_str().unwrap_or_default()), !matches!(u.scheme(), "ws" | "http"))
        }
        None => (GOOGLE_HOST.to_string(), true),
    };
    let s = if tls { "s" } else { "" };
    (format!("http{s}://{host}{PATH}"), format!("ws{s}://{host}{PATH}/live"))
}

/// JSON Schema writes its types in lower case, Gemini declarations may not.
pub(crate) fn lower_types(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| match v {
                    Value::String(t) if k == "type" => (k.clone(), json!(t.to_ascii_lowercase())),
                    other => (k.clone(), lower_types(other)),
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(lower_types).collect()),
        other => other.clone(),
    }
}

/// What an interaction is created with, over HTTPS or over the socket.
pub fn create_body(cfg: &LiveConfig) -> Value {
    let mut speech = json!({ "voice": cfg.voice });
    if !cfg.language.trim().is_empty() && cfg.language != "auto" {
        speech["language"] = json!(cfg.language);
    }
    let mut body = json!({
        "model": cfg.model.trim().trim_start_matches("models/"),
        "store": false,
        "generation_config": {
            "thinking_level": "low",
            "speech_config": [speech],
            "audio_config": { "input_stream": format!("audio/pcm;rate={}", cfg.input_rate) }
        }
    });
    if !cfg.system_prompt.trim().is_empty() {
        body["system_instruction"] = json!(cfg.system_prompt);
    }
    if !cfg.tools.is_empty() {
        let tools = cfg.tools.iter().map(|t| {
            json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t.get("parameters").map_or_else(|| json!({ "type": "object", "properties": {} }), lower_types)
            })
        });
        body["tools"] = tools.collect();
    }
    body
}

/// Joins the interaction `id`. The literal envelope is not documented.
fn connect_event(id: &str) -> Value {
    json!({ "event_type": "interaction.connect", "id": id })
}

/// Creates the interaction over the socket. The literal envelope is not documented.
fn create_event(cfg: &LiveConfig) -> Value {
    let mut event = create_body(cfg);
    event["event_type"] = json!("interaction.create");
    event
}

fn audio_event(pcm16le: &[u8]) -> Value {
    json!({ "event_type": "input.audio.append", "data": base64_of(pcm16le) })
}

fn video_event(jpeg: &[u8]) -> Value {
    json!({ "event_type": "input.video.append", "mime_type": "image/jpeg", "data": base64_of(jpeg) })
}

fn function_result_event(call_id: &str, name: &str, response: &Value) -> Value {
    let failed = response.get("error").is_some_and(|e| !e.is_null()) || response.get("ok").and_then(Value::as_bool) == Some(false);
    json!({ "event_type": "function_result", "call_id": call_id, "name": name, "is_error": failed, "result": response })
}

// ----- reading ---------------------------------------------------------------

fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn status_of(value: &Value) -> &str {
    value.get("status").or_else(|| value.pointer("/interaction/status")).and_then(Value::as_str).unwrap_or("")
}

/// The id of a created or joined interaction.
fn id_of(value: &Value) -> Option<String> {
    let id = value.get("interaction_id").or_else(|| value.get("id")).or_else(|| value.pointer("/interaction/id"))?;
    id.as_str().filter(|id| !id.is_empty()).map(str::to_string)
}

/// "duplex: code: message" of an `error` object.
fn error_line(value: &Value) -> String {
    let error = value.get("error").unwrap_or(value);
    let code = match error.get("code") {
        Some(Value::String(code)) => code.clone(),
        Some(Value::Number(code)) => format!("HTTP {code}"),
        _ => String::new(),
    };
    let parts: Vec<&str> =
        [code.as_str(), text_of(error, "status"), text_of(error, "message")].into_iter().filter(|p| !p.is_empty()).collect();
    format!("duplex: {}", if parts.is_empty() { "the service reported an error".to_string() } else { parts.join(": ") })
}

/// Whether the server cut its own answer off because the user spoke. Not
/// documented: read from a cancelled turn and from the reason audio stopped.
fn interrupted(value: &Value) -> bool {
    match text_of(value, "event_type") {
        "interaction.status_update" => status_of(value) == "cancelled",
        "output.audio.stop" => ["interrupted", "cancelled"].contains(&text_of(value, "reason")),
        _ => false,
    }
}

/// How the pieces of one speaker's transcript are joined: finished pieces may
/// or may not bring their own leading space.
#[derive(Default)]
struct Joiner {
    last: String,
    brings_spaces: bool,
}

impl Joiner {
    fn piece(&mut self, text: &str, new_transcript: bool) -> String {
        let starts_word = text.starts_with(char::is_alphanumeric);
        self.brings_spaces |= text.starts_with(char::is_whitespace);
        let ended = self.last.ends_with(['.', ',', '!', '?', ';', ':', '।']);
        let whole_phrases = self.last.trim().contains(char::is_whitespace);
        let glue = starts_word
            && !self.last.is_empty()
            && !self.last.ends_with(char::is_whitespace)
            && (new_transcript || ended || (whole_phrases && !self.brings_spaces));
        self.last = text.to_string();
        if glue {
            format!(" {text}")
        } else {
            text.to_string()
        }
    }
}

/// Server events to [`LiveEvent`]s. Transcript pieces name only their
/// transcript, so who spoke is remembered from its start.
#[derive(Default)]
struct Reader {
    /// Who a transcript belongs to and whether a piece of it was used.
    transcripts: HashMap<String, (TranscriptSource, bool)>,
    user: Joiner,
    model: Joiner,
    /// Something happened since the last finished turn.
    busy: bool,
}

impl Reader {
    /// `Err`: the session is over (a used-up limit, a failed interaction).
    fn read(&mut self, value: &Value) -> Result<Vec<LiveEvent>, String> {
        if interrupted(value) {
            self.busy = false;
            return Ok(vec![LiveEvent::Interrupted]);
        }
        let mut events = Vec::new();
        match text_of(value, "event_type") {
            "output.audio.append" => {
                if let Ok(pcm16le) = base64::engine::general_purpose::STANDARD.decode(text_of(value, "data")) {
                    if !pcm16le.is_empty() {
                        self.busy = true;
                        events.push(LiveEvent::Audio { pcm16le, mime: None });
                    }
                }
            }
            "output.transcript.start" => {
                let who = if text_of(value, "source") == "user" { TranscriptSource::User } else { TranscriptSource::Model };
                self.transcripts.insert(text_of(value, "transcript_id").to_string(), (who, false));
            }
            "output.transcript.delta" => {
                let text = text_of(value, "text");
                if text_of(value, "transcription_type") == "final" && !text.is_empty() {
                    let id = text_of(value, "transcript_id").to_string();
                    let (who, used) = self.transcripts.entry(id).or_insert((TranscriptSource::Model, false));
                    let joiner = if *who == TranscriptSource::User { &mut self.user } else { &mut self.model };
                    let text = joiner.piece(text, !std::mem::replace(used, true));
                    self.busy = true;
                    events.push(LiveEvent::Transcript { who: *who, text });
                }
            }
            "output.transcript.stop" => {
                self.transcripts.remove(text_of(value, "transcript_id"));
            }
            "function_call" => {
                let args = match value.get("arguments") {
                    Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| json!({})),
                    Some(Value::Null) | None => json!({}),
                    Some(args) => args.clone(),
                };
                self.busy = true;
                events.push(LiveEvent::ToolCall { id: text_of(value, "call_id").into(), name: text_of(value, "name").into(), args });
            }
            "interaction.status_update" => match status_of(value) {
                "in_progress" | "requires_action" => self.busy = true,
                // it is also idle before anybody said a word
                "idle" | "completed" if self.busy => {
                    self.busy = false;
                    self.user = Joiner::default();
                    self.model = Joiner::default();
                    events.push(LiveEvent::TurnComplete);
                }
                "failed" => return Err(error_line(value)),
                _ => {}
            },
            "interaction.requires_reconnection" => events.push(LiveEvent::GoAway),
            "error" => {
                let line = error_line(value);
                if limit_used_up(&line) {
                    return Err(line);
                }
                // the server closes the socket itself when it cannot go on
                tracing::warn!("{line}");
            }
            _ => {}
        }
        Ok(events)
    }
}

/// What a frame that is not an event means: `None` = nothing, `Some(reason)` = closed.
fn closed_by(message: &Message) -> Option<Option<String>> {
    let Message::Close(frame) = message else { return None };
    let Some(frame) = frame else { return Some(None) };
    let code = u16::from(frame.code);
    let reason = match (frame.reason.as_str(), code) {
        ("", 1000 | 1001 | 1005) => return Some(None),
        // closed without a word by the service itself: its session limit
        ("", 1011) => "session rate limit",
        ("", _) => "closed by the server",
        (reason, _) => reason,
    };
    Some(Some(format!("duplex: {reason} ({code})")))
}

fn json_of(message: &Message) -> Option<Value> {
    match message {
        Message::Text(text) => serde_json::from_str(text).ok(),
        Message::Binary(bytes) => serde_json::from_slice(bytes).ok(),
        _ => None,
    }
}

// ----- writing ---------------------------------------------------------------

enum Out {
    Audio(String),
    Video(String),
    Json(String),
    Ping,
    Close(oneshot::Sender<()>),
}

/// Owns the write half: passes everything on, and keeps the audio running with
/// silence while none comes in.
async fn write_loop(mut socket: SplitSink<Socket, Message>, mut rx: mpsc::UnboundedReceiver<Out>) {
    let silence = audio_event(&[0; SILENCE_BYTES]).to_string();
    let mut silence_at = Instant::now();
    // the newest picture, until the service takes another one
    let mut picture: Option<String> = None;
    let mut picture_at = Instant::now();
    loop {
        let message = tokio::select! {
            biased;
            out = rx.recv() => match out {
                Some(Out::Audio(text)) => {
                    silence_at = Instant::now() + SILENCE_EVERY;
                    Message::Text(text.into())
                }
                Some(Out::Video(text)) => {
                    picture = Some(text);
                    continue;
                }
                Some(Out::Json(text)) => Message::Text(text.into()),
                Some(Out::Ping) => Message::Ping(Vec::new().into()),
                Some(Out::Close(done)) => {
                    let frame = CloseFrame { code: CloseCode::Normal, reason: "".into() };
                    let _ = socket.send(Message::Close(Some(frame))).await;
                    let _ = socket.close().await;
                    let _ = done.send(());
                    return;
                }
                None => return,
            },
            () = tokio::time::sleep_until(picture_at), if picture.is_some() => {
                picture_at = Instant::now() + VIDEO_EVERY;
                Message::Text(picture.take().unwrap_or_default().into())
            }
            () = tokio::time::sleep_until(silence_at) => {
                silence_at = Instant::now() + SILENCE_EVERY;
                Message::Text(silence.clone().into())
            }
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

/// Write half of an interaction.
pub struct DuplexSink {
    tx: mpsc::UnboundedSender<Out>,
    closed: bool,
}

impl DuplexSink {
    fn push(&mut self, out: Out) -> Result<(), String> {
        if self.closed || self.tx.send(out).is_err() {
            self.closed = true;
            return Err("live voice session is closed".into());
        }
        Ok(())
    }

    pub async fn send_json(&mut self, value: Value) -> Result<(), String> {
        self.push(Out::Json(value.to_string()))
    }

    pub async fn send_audio(&mut self, pcm16le: &[u8], _rate: u32) -> Result<(), String> {
        self.push(Out::Audio(audio_event(pcm16le).to_string()))
    }

    /// Show the model the screen. One picture a second at most: of several in
    /// a second the newest is sent.
    pub async fn send_video(&mut self, jpeg: &[u8]) -> Result<(), String> {
        self.push(Out::Video(video_event(jpeg).to_string()))
    }

    pub async fn ping(&mut self) -> Result<(), String> {
        self.push(Out::Ping)
    }

    /// Nothing to say: the silence that follows is the end of the utterance.
    pub async fn end_audio_stream(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// There is no way to type into a running interaction. The engine asks
    /// [`crate::models::takes_text`] first; what gets here anyway is dropped.
    pub async fn send_text(&mut self, _text: &str) -> Result<(), String> {
        tracing::warn!("duplex: text cannot be sent into this session and was dropped");
        Ok(())
    }

    pub async fn send_tool_responses(&mut self, responses: &[(String, String, Value)]) -> Result<(), String> {
        for (id, name, response) in responses {
            self.push(Out::Json(function_result_event(id, name, response).to_string()))?;
        }
        Ok(())
    }

    /// End the interaction for good (it cannot be joined again).
    pub async fn finish(&mut self) -> Result<(), String> {
        self.push(Out::Json(json!({ "event_type": "interaction.complete" }).to_string()))
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Close the socket. The interaction stays joinable unless it was finished.
    pub async fn close(&mut self) {
        let (done, closed) = oneshot::channel();
        if self.push(Out::Close(done)).is_ok() {
            self.closed = true;
            let _ = tokio::time::timeout(Duration::from_secs(1), closed).await;
        }
    }
}

/// Read half of an interaction.
pub struct DuplexStream {
    stream: SplitStream<Socket>,
    reader: Reader,
    /// Events already known, handed out before the socket is read.
    ready: VecDeque<Vec<LiveEvent>>,
    closed: bool,
}

impl DuplexStream {
    /// The next events. Cancel-safe, like [`crate::realtime::LiveStream::next_events`].
    pub async fn next_events(&mut self) -> Result<Vec<LiveEvent>, String> {
        if let Some(events) = self.ready.pop_front() {
            return Ok(events);
        }
        if self.closed {
            return Ok(vec![LiveEvent::Closed]);
        }
        let end = loop {
            let message = match self.stream.next().await {
                Some(Ok(message)) => message,
                Some(Err(e)) => break Err(format!("live voice read failed: {e}")),
                None => break Ok(vec![LiveEvent::Closed]),
            };
            if let Some(reason) = closed_by(&message) {
                break reason.map_or(Ok(vec![LiveEvent::Closed]), Err);
            }
            let Some(value) = json_of(&message) else { continue };
            step(|| format!("server: {}", frame_line(&value)));
            match self.reader.read(&value) {
                Ok(events) if events.is_empty() => {}
                Ok(events) => return Ok(events),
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

// ----- connecting ------------------------------------------------------------

/// Endpoints that would not take [`connect_event`]: creating an interaction
/// there first would only use up one of the day's sessions.
static JOIN_REFUSED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn join_refused(socket: &str) -> bool {
    JOIN_REFUSED.lock().is_ok_and(|known| known.as_ref().is_some_and(|k| k.contains(socket)))
}

/// Create the interaction and return its id.
async fn create(cfg: &LiveConfig, url: &str) -> Result<String, String> {
    let fail = |e: reqwest::Error| format!("duplex: connect failed: {}", e.without_url());
    let client = reqwest::Client::builder().timeout(CREATE_TIMEOUT).build().map_err(fail)?;
    let answer = client.post(url).header(KEY_HEADER, cfg.api_key.trim()).json(&create_body(cfg)).send().await.map_err(fail)?;
    let status = answer.status().as_u16();
    let body: Value = answer.json().await.unwrap_or(Value::Null);
    step(|| format!("POST {PATH}: HTTP {status} {}", frame_line(&body)));
    if status >= 400 {
        return Err(format!("{} (HTTP {status})", error_line(&body)));
    }
    id_of(&body).ok_or_else(|| "duplex: the service returned no interaction id".to_string())
}

/// Open the socket, send `hello` and wait until the interaction is joined.
async fn join(cfg: &LiveConfig, url: &str, hello: Value, id: Option<String>) -> Result<(DuplexSink, DuplexStream), String> {
    let mut request = url.into_client_request().map_err(|e| format!("duplex: connect failed: {e}"))?;
    let key = HeaderValue::from_str(cfg.api_key.trim()).map_err(|_| "duplex: the API key has characters a key cannot have".to_string())?;
    request.headers_mut().insert(KEY_HEADER, key);
    let joined = async {
        let (mut socket, _) = connect_async(request).await.map_err(|e| format!("duplex: connect failed: {e}"))?;
        step(|| format!("socket open; client: {}", frame_line(&hello)));
        socket.send(Message::Text(hello.to_string().into())).await.map_err(|e| format!("duplex: connect failed: {e}"))?;
        loop {
            let message = match socket.next().await {
                Some(Ok(message)) => message,
                Some(Err(e)) => return Err(format!("duplex: connect failed: {e}")),
                None => return Err("duplex: closed before the session was ready".to_string()),
            };
            if let Some(reason) = closed_by(&message) {
                return Err(reason.unwrap_or_else(|| "duplex: closed before the session was ready".into()));
            }
            let Some(value) = json_of(&message) else { continue };
            step(|| format!("server: {}", frame_line(&value)));
            match text_of(&value, "event_type") {
                "interaction.connected" | "interaction.created" => return Ok((socket, id_of(&value))),
                "error" => return Err(error_line(&value)),
                _ => {}
            }
        }
    };
    let (socket, answered) = tokio::time::timeout(JOIN_TIMEOUT, joined)
        .await
        .map_err(|_| "duplex: the service did not answer the connect message".to_string())??;
    let (sink, stream) = socket.split();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(write_loop(sink, rx));
    let mut ready = VecDeque::from([vec![LiveEvent::SetupComplete]]);
    if let Some(handle) = id.or(answered) {
        ready.push_back(vec![LiveEvent::Resumption { handle }]);
    }
    Ok((DuplexSink { tx, closed: false }, DuplexStream { stream, reader: Reader::default(), ready, closed: false }))
}

/// Start an interaction, or join the one in `cfg.resume` again.
pub async fn connect_split(cfg: &LiveConfig) -> Result<(DuplexSink, DuplexStream), String> {
    if cfg.api_key.trim().is_empty() {
        return Err("Gemini API key is missing: set GEMINI_API_KEY".into());
    }
    let (create_url, socket_url) = endpoints(&cfg.endpoint_base);
    let session = async {
        if let Some(id) = &cfg.resume {
            return join(cfg, &socket_url, connect_event(id), Some(id.clone())).await;
        }
        if !join_refused(&socket_url) {
            let id = create(cfg, &create_url).await?;
            match join(cfg, &socket_url, connect_event(&id), Some(id)).await {
                Err(e) if !limit_used_up(&e) => {
                    tracing::warn!("{}; creating the session over the socket instead", redact_key(&e, &cfg.api_key));
                    if let Ok(mut known) = JOIN_REFUSED.lock() {
                        known.get_or_insert_default().insert(socket_url.clone());
                    }
                }
                done => return done,
            }
        }
        join(cfg, &socket_url, create_event(cfg), None).await
    };
    session.await.map_err(|e| redact_key(&e, &cfg.api_key))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;

    /// What reached the mock service.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum At {
        /// `POST /v1beta/interactions`.
        Create,
        /// The interactions socket.
        Duplex,
        /// The `BidiGenerateContent` socket.
        Bidi,
    }

    pub(crate) type Seen = Arc<Mutex<Vec<(At, Value)>>>;

    /// A service on one port that speaks both protocols. `script` answers each
    /// message: `{"http": status, "json": body}` for a create, frames for a
    /// socket, `{"close": code, "reason": text}` to hang up. The head of every
    /// request is recorded as `{"head": ...}`.
    pub(crate) fn service(script: impl Fn(At, &Value) -> Vec<Value> + Send + Sync + 'static) -> (String, Seen) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Seen = Arc::default();
        let log = seen.clone();
        let script = Arc::new(script);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                while let Ok(Ok((tcp, _))) = tokio::time::timeout(Duration::from_secs(20), listener.accept()).await {
                    tokio::spawn(serve(tcp, log.clone(), script.clone()));
                }
            });
        });
        (format!("ws://{addr}/ws"), seen)
    }

    async fn serve(mut tcp: TcpStream, log: Seen, script: Arc<impl Fn(At, &Value) -> Vec<Value>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = vec![0u8; 65_536];
        let head = loop {
            let n = tcp.peek(&mut buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            if n == 0 || text.contains("\r\n\r\n") {
                break text.split("\r\n\r\n").next().unwrap_or("").to_ascii_lowercase();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        let at = if head.starts_with("post /v1beta/interactions ") {
            At::Create
        } else if head.contains("/v1beta/interactions/live") {
            At::Duplex
        } else {
            At::Bidi
        };
        log.lock().unwrap().push((at, json!({ "head": head })));
        if at == At::Create {
            let length: usize =
                head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
            let mut body = vec![0u8; head.len() + 4 + length];
            if tcp.read_exact(&mut body).await.is_err() {
                return;
            }
            let body: Value = serde_json::from_slice(&body[head.len() + 4..]).unwrap_or(Value::Null);
            log.lock().unwrap().push((at, body.clone()));
            let answer = script(at, &body).into_iter().next().unwrap_or(Value::Null);
            let text = answer["json"].to_string();
            let reply = format!(
                "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                answer["http"].as_u64().unwrap_or(500),
                text.len()
            );
            let _ = tcp.write_all(reply.as_bytes()).await;
            return;
        }
        let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
        while let Some(Ok(message)) = ws.next().await {
            let Some(value) = json_of(&message) else { continue };
            log.lock().unwrap().push((at, value.clone()));
            for reply in script(at, &value) {
                if let Some(code) = reply.get("close").and_then(Value::as_u64) {
                    let reason = reply["reason"].as_str().unwrap_or("").to_string();
                    let _ = ws.send(Message::Close(Some(CloseFrame { code: (code as u16).into(), reason: reason.into() }))).await;
                    break;
                }
                let _ = ws.send(Message::Text(reply.to_string().into())).await;
            }
        }
    }

    /// Whether a frame carries microphone sound (not silence).
    pub(crate) fn has_sound(value: &Value) -> bool {
        value["event_type"] == "input.audio.append"
            && base64::engine::general_purpose::STANDARD.decode(text_of(value, "data")).is_ok_and(|b| b.iter().any(|x| *x != 0))
    }

    fn cfg(endpoint: &str) -> LiveConfig {
        let mut cfg = LiveConfig::new("test-key", "models/gemini-live-duplex-1", "Charon");
        cfg.endpoint_base = endpoint.into();
        cfg.system_prompt = "You are KRATOS.".into();
        cfg.tools = vec![
            json!({ "name": "capability", "description": "x", "parameters": { "type": "OBJECT", "properties": { "type": { "type": "STRING", "enum": ["A"] } } } }),
        ];
        cfg
    }

    #[test]
    fn endpoints_follow_the_live_endpoint() {
        let google = LiveConfig::new("k", "m", "v").endpoint_base;
        for base in ["", google.as_str()] {
            let (create, socket) = endpoints(base);
            assert_eq!(create, "https://generativelanguage.googleapis.com/v1beta/interactions");
            assert_eq!(socket, "wss://generativelanguage.googleapis.com/v1beta/interactions/live");
        }
        let (create, socket) = endpoints("ws://127.0.0.1:4000/ws");
        assert_eq!(
            (create.as_str(), socket.as_str()),
            ("http://127.0.0.1:4000/v1beta/interactions", "ws://127.0.0.1:4000/v1beta/interactions/live")
        );
        assert!(endpoints("wss://proxy.example/live").0.starts_with("https://proxy.example/v1beta"));
    }

    #[test]
    fn the_create_body_has_the_documented_fields() {
        let mut c = cfg("");
        c.language = "en-IN".into();
        let body = create_body(&c);
        assert_eq!(body["model"], "gemini-live-duplex-1");
        assert_eq!(body["store"], false);
        assert_eq!(body["system_instruction"], "You are KRATOS.");
        assert_eq!(body["generation_config"]["thinking_level"], "low");
        assert_eq!(body["generation_config"]["speech_config"], json!([{ "voice": "Charon", "language": "en-IN" }]));
        assert_eq!(body["generation_config"]["audio_config"]["input_stream"], "audio/pcm;rate=16000");
        let tool = &body["tools"][0];
        assert_eq!((tool["type"].as_str(), tool["name"].as_str()), (Some("function"), Some("capability")));
        assert_eq!(tool["parameters"], json!({ "type": "object", "properties": { "type": { "type": "string", "enum": ["A"] } } }));
        assert_eq!(create_event(&c)["event_type"], "interaction.create");
        let failed = function_result_event("c1", "capability", &json!({ "ok": false, "summary": "no" }));
        assert_eq!((failed["is_error"].as_bool(), failed["call_id"].as_str()), (Some(true), Some("c1")));
    }

    #[test]
    fn server_events_become_live_events() {
        let mut r = Reader::default();
        let mut read = |v: Value| r.read(&v).unwrap();
        assert!(read(json!({ "event_type": "interaction.status_update", "status": "idle" })).is_empty(), "idle before anybody spoke");
        read(json!({ "event_type": "output.transcript.start", "transcript_id": "t1", "source": "user" }));
        let delta = |id: &str, kind: &str, text: &str| json!({ "event_type": "output.transcript.delta", "transcript_id": id, "transcription_type": kind, "text": text });
        assert!(read(delta("t1", "interim", "open")).is_empty());
        let said = |who, text: &str| vec![LiveEvent::Transcript { who, text: text.into() }];
        assert_eq!(read(delta("t1", "final", "open chrome")), said(TranscriptSource::User, "open chrome"));
        assert_eq!(read(delta("t1", "final", "and play music")), said(TranscriptSource::User, " and play music"));
        read(json!({ "event_type": "output.transcript.start", "transcript_id": "t2", "source": "model" }));
        assert_eq!(read(delta("t2", "final", "Done.")), said(TranscriptSource::Model, "Done."));
        assert_eq!(read(delta("t2", "final", "Next?")), said(TranscriptSource::Model, " Next?"));
        let call = |args: Value| json!({ "event_type": "function_call", "call_id": "c1", "name": "capability", "arguments": args });
        let expected = vec![LiveEvent::ToolCall { id: "c1".into(), name: "capability".into(), args: json!({ "id": "x" }) }];
        assert_eq!(read(call(json!({ "id": "x" }))), expected);
        assert_eq!(read(call(json!("{\"id\":\"x\"}"))), expected);
        assert_eq!(read(json!({ "event_type": "interaction.status_update", "status": "idle" })), vec![LiveEvent::TurnComplete]);
        assert!(read(json!({ "event_type": "interaction.status_update", "status": "idle" })).is_empty(), "once per turn");
        assert_eq!(read(json!({ "event_type": "interaction.requires_reconnection" })), vec![LiveEvent::GoAway]);
        assert!(read(json!({ "event_type": "step.start" })).is_empty() && read(json!({ "x": 1 })).is_empty());
        assert!(read(json!({ "event_type": "error", "error": { "code": "invalid_argument", "message": "x" } })).is_empty());
        let over =
            r.read(&json!({ "event_type": "error", "error": { "code": "quota_exceeded", "message": "5 sessions a day" } })).unwrap_err();
        assert!(limit_used_up(&over), "{over}");
    }

    #[test]
    fn a_silent_1011_is_the_session_limit_and_1000_is_a_clean_end() {
        let close = |code: u16, reason: &str| Message::Close(Some(CloseFrame { code: code.into(), reason: reason.to_string().into() }));
        assert_eq!(closed_by(&close(1000, "")), Some(None));
        assert!(closed_by(&close(1011, "")).flatten().is_some_and(|r| limit_used_up(&r)));
        assert!(closed_by(&close(1011, "Internal error")).flatten().is_some_and(|r| !limit_used_up(&r)));
        assert_eq!(closed_by(&Message::Ping(Vec::new().into())), None);
    }

    #[tokio::test]
    async fn a_refused_connect_message_creates_the_session_over_the_socket() {
        let (endpoint, seen) = service(|at, v| match (at, text_of(v, "event_type")) {
            (At::Create, _) => vec![json!({ "http": 200, "json": { "id": "int-1" } })],
            (_, "interaction.connect") => vec![json!({ "close": 1008, "reason": "unknown event" })],
            (_, "interaction.create") => vec![json!({ "event_type": "interaction.created", "interaction_id": "int-2" })],
            _ => Vec::new(),
        });
        for _ in 0..2 {
            let (mut sink, mut stream) = connect_split(&cfg(&endpoint)).await.expect("created over the socket");
            assert_eq!(stream.next_events().await.unwrap(), vec![LiveEvent::SetupComplete]);
            assert_eq!(stream.next_events().await.unwrap(), vec![LiveEvent::Resumption { handle: "int-2".into() }]);
            sink.close().await;
        }
        let seen = seen.lock().unwrap();
        let count = |at: At, kind: &str| seen.iter().filter(|(a, v)| *a == at && v["event_type"] == kind).count();
        let posts = seen.iter().filter(|(a, v)| *a == At::Create && v.get("model").is_some()).count();
        assert_eq!((posts, count(At::Duplex, "interaction.connect")), (1, 1), "the refusal is remembered: no session is wasted");
        assert_eq!(count(At::Duplex, "interaction.create"), 2);
        for (_, v) in seen.iter().filter(|(_, v)| v.get("head").is_some()) {
            let head = text_of(v, "head");
            assert!(head.contains("x-goog-api-key: test-key"), "the key travels in a header");
            assert!(!head.lines().next().unwrap_or("").contains("test-key"), "never in the address");
        }
    }

    #[tokio::test]
    async fn silence_flows_while_nothing_is_said_and_pictures_come_once_a_second() {
        let (endpoint, seen) = service(|at, v| match (at, text_of(v, "event_type")) {
            (At::Create, _) => vec![json!({ "http": 200, "json": { "id": "int-1" } })],
            (_, "interaction.connect") => vec![json!({ "event_type": "interaction.connected" })],
            _ => Vec::new(),
        });
        let (mut sink, _stream) = connect_split(&cfg(&endpoint)).await.unwrap();
        for picture in [[0xFF, 1u8], [0xFF, 2], [0xFF, 3]] {
            sink.send_video(&picture).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(750)).await;
        sink.send_audio(&[1, 0, 1, 0], 16_000).await.unwrap();
        sink.finish().await.unwrap();
        sink.close().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let seen = seen.lock().unwrap();
        let frames: Vec<&Value> = seen.iter().map(|(_, v)| v).collect();
        let silent = frames.iter().filter(|v| v["event_type"] == "input.audio.append" && !has_sound(v)).count();
        assert!((3..=9).contains(&silent), "about one every 100 ms, got {silent}");
        let data = text_of(frames.iter().find(|v| v["event_type"] == "input.audio.append").unwrap(), "data");
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(data).unwrap(), vec![0u8; 3_200]);
        assert_eq!(frames.iter().filter(|v| has_sound(v)).count(), 1);
        let pictures: Vec<&str> = frames.iter().filter(|v| v["event_type"] == "input.video.append").map(|v| text_of(v, "data")).collect();
        assert!((1..=2).contains(&pictures.len()), "{pictures:?}");
        assert_eq!(frames.last().map(|v| text_of(v, "event_type")), Some("interaction.complete"));
    }
}

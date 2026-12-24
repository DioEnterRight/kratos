//! The socket side the newer live protocols share: a writer task that keeps
//! the audio running, holds pictures to one a second and never blocks a caller.

use base64::Engine as _;
use futures_util::stream::SplitSink;
use futures_util::SinkExt;
use serde_json::Value;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How often the silence frame goes out while no audio does.
const SILENCE_EVERY: Duration = Duration::from_millis(100);
/// The services take one picture a second.
const PICTURE_EVERY: Duration = Duration::from_secs(1);

pub(crate) fn base64_of(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn json_of(message: &Message) -> Option<Value> {
    match message {
        Message::Text(text) => serde_json::from_str(text).ok(),
        Message::Binary(bytes) => serde_json::from_slice(bytes).ok(),
        _ => None,
    }
}

enum Out {
    Audio(String),
    Picture(String),
    Json(String),
    Ping,
    Close(oneshot::Sender<()>),
}

/// Owns the write half: passes everything on in order and, when the protocol
/// wants audio all the time, sends `silence` while none comes in.
async fn write_loop(mut socket: SplitSink<Socket, Message>, mut rx: mpsc::UnboundedReceiver<Out>, silence: Option<String>) {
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
                Some(Out::Picture(text)) => {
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
                picture_at = Instant::now() + PICTURE_EVERY;
                Message::Text(picture.take().unwrap_or_default().into())
            }
            () = tokio::time::sleep_until(silence_at), if silence.is_some() => {
                silence_at = Instant::now() + SILENCE_EVERY;
                Message::Text(silence.clone().unwrap_or_default().into())
            }
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

/// The handle of a writer task.
#[derive(Clone)]
pub(crate) struct Writer {
    tx: mpsc::UnboundedSender<Out>,
    closed: bool,
}

impl Writer {
    /// Must be called inside a tokio runtime.
    pub(crate) fn spawn(socket: SplitSink<Socket, Message>, silence: Option<String>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(write_loop(socket, rx, silence));
        Self { tx, closed: false }
    }

    fn push(&mut self, out: Out) -> Result<(), String> {
        if self.closed || self.tx.send(out).is_err() {
            self.closed = true;
            return Err("live voice session is closed".into());
        }
        Ok(())
    }

    pub(crate) fn json(&mut self, value: &Value) -> Result<(), String> {
        self.push(Out::Json(value.to_string()))
    }

    pub(crate) fn audio(&mut self, value: &Value) -> Result<(), String> {
        self.push(Out::Audio(value.to_string()))
    }

    pub(crate) fn picture(&mut self, value: &Value) -> Result<(), String> {
        self.push(Out::Picture(value.to_string()))
    }

    pub(crate) fn ping(&mut self) -> Result<(), String> {
        self.push(Out::Ping)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(crate) async fn close(&mut self) {
        let (done, closed) = oneshot::channel();
        if self.push(Out::Close(done)).is_ok() {
            self.closed = true;
            let _ = tokio::time::timeout(Duration::from_secs(1), closed).await;
        }
    }
}

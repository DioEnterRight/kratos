//! One face for the live voice protocols: the engine opens a session with the
//! model it wants and talks to it the same way, whatever runs on the wire.

use crate::duplex::{self, DuplexSink, DuplexStream};
use crate::models::{protocol, Protocol};
use crate::omni::{self, OmniSink, OmniStream};
use crate::realtime::{self, LiveConfig, LiveEvent};
use serde_json::Value;

type Observer = Box<dyn Fn(&str) + Send + Sync>;
static OBSERVER: std::sync::OnceLock<Observer> = std::sync::OnceLock::new();

/// Report every step of the less documented protocols to `observer`
/// (`kratos live-check`). Only the first observer of a process counts.
pub fn observe(observer: Observer) {
    let _ = OBSERVER.set(observer);
}

pub(crate) fn step(line: impl FnOnce() -> String) {
    if let Some(observer) = OBSERVER.get() {
        observer(&line());
    }
}

/// A frame for the eye: media as its size, the rest cut to one line.
pub(crate) fn frame_line(value: &Value) -> String {
    fn slim(value: &Value) -> Value {
        match value {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), slim(v))).collect(),
            Value::Array(items) => items.iter().map(slim).collect(),
            Value::String(s) if s.len() > 200 => {
                let head: String = s.chars().take(40).collect();
                Value::String(format!("{head}… ({} characters)", s.len()))
            }
            other => other.clone(),
        }
    }
    slim(value).to_string().chars().take(600).collect()
}

/// Write half of a live session.
pub enum LiveSink {
    Bidi(realtime::LiveSink),
    Duplex(DuplexSink),
    Omni(OmniSink),
}

/// Read half of a live session.
pub enum LiveStream {
    Bidi(realtime::LiveStream),
    Duplex(DuplexStream),
    Omni(OmniStream),
}

/// Open a session with `cfg.model` in the protocol that model speaks.
pub async fn connect_split(cfg: &LiveConfig) -> Result<(LiveSink, LiveStream), String> {
    Ok(match protocol(&cfg.model) {
        Protocol::Bidi => {
            let (sink, stream) = realtime::connect_split(cfg).await?;
            (LiveSink::Bidi(sink), LiveStream::Bidi(stream))
        }
        Protocol::Duplex => {
            let (sink, stream) = duplex::connect_split(cfg).await?;
            (LiveSink::Duplex(sink), LiveStream::Duplex(stream))
        }
        Protocol::Omni => {
            let (sink, stream) = omni::connect_split(cfg).await?;
            (LiveSink::Omni(sink), LiveStream::Omni(stream))
        }
    })
}

macro_rules! each {
    ($self:ident, $s:ident => $call:expr) => {
        match $self {
            Self::Bidi($s) => $call,
            Self::Duplex($s) => $call,
            Self::Omni($s) => $call,
        }
    };
}

impl LiveSink {
    pub async fn send_json(&mut self, value: Value) -> Result<(), String> {
        each!(self, s => s.send_json(value).await)
    }

    pub async fn send_audio(&mut self, pcm16le: &[u8], rate: u32) -> Result<(), String> {
        each!(self, s => s.send_audio(pcm16le, rate).await)
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), String> {
        each!(self, s => s.send_text(text).await)
    }

    /// A turn KRATOS writes itself that shows the screen as it is now. Only for
    /// models that take text ([`crate::models::takes_text`]).
    pub async fn send_shown(&mut self, text: &str, jpeg: &[u8]) -> Result<(), String> {
        if jpeg.is_empty() {
            return self.send_text(text).await;
        }
        match self {
            Self::Bidi(s) => s.send_json(realtime::shown_turn_message(text, jpeg)).await,
            Self::Duplex(s) => s.send_text(text).await,
            Self::Omni(s) => {
                s.send_video(jpeg).await?;
                s.send_text(text).await
            }
        }
    }

    /// Answer tool calls. `picture` (a JPEG) shows the screen after the last one.
    pub async fn send_tool_responses(&mut self, responses: &[(String, String, Value)], picture: Option<&[u8]>) -> Result<(), String> {
        each!(self, s => s.send_tool_responses(responses, picture).await)
    }

    /// The microphone closed or paused.
    pub async fn end_audio_stream(&mut self) -> Result<(), String> {
        each!(self, s => s.end_audio_stream().await)
    }

    pub async fn ping(&mut self) -> Result<(), String> {
        each!(self, s => s.ping().await)
    }

    /// The session will not be carried on: let the service forget it.
    pub async fn finish(&mut self) -> Result<(), String> {
        match self {
            Self::Bidi(_) | Self::Omni(_) => Ok(()),
            Self::Duplex(s) => s.finish().await,
        }
    }

    pub fn is_closed(&self) -> bool {
        each!(self, s => s.is_closed())
    }

    pub async fn close(&mut self) {
        each!(self, s => s.close().await)
    }
}

impl LiveStream {
    /// The next events. Cancel-safe.
    pub async fn next_events(&mut self) -> Result<Vec<LiveEvent>, String> {
        each!(self, s => s.next_events().await)
    }

    pub fn is_closed(&self) -> bool {
        each!(self, s => s.is_closed())
    }
}

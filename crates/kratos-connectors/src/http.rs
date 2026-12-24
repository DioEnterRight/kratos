//! Streamable HTTP transport (MCP 2025-03-26 / 2025-06-18): every message
//! is a POST; the server answers with JSON, an SSE stream, or 202. The
//! `Mcp-Session-Id` from initialize is echoed on every later request, and
//! `MCP-Protocol-Version` after the handshake. A 401 triggers one token
//! refresh, then [`ConnError::Unauthorized`] (the hub starts OAuth).

use crate::client::{Event, Sink, Transport};
use crate::jsonrpc;
use crate::sse::SseParser;
use crate::{CResult, ConnError};
use serde_json::Value;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Supplies the `Authorization: Bearer` token.
pub trait Bearer: Send + Sync {
    fn token(&self) -> Option<String>;
    /// Force a refresh after a 401; true when a new token is available.
    fn refresh(&self) -> bool;
}

pub struct HttpTransport {
    url: String,
    client: reqwest::blocking::Client,
    session: Mutex<Option<String>>,
    protocol: Mutex<Option<String>>,
    bearer: Option<Arc<dyn Bearer>>,
    sink: Sink,
    alive: Arc<AtomicBool>,
}

fn deliver(sink: &Sink, text: &str) {
    match jsonrpc::decode(text) {
        Ok(msgs) => msgs.into_iter().for_each(|m| sink(Event::Message(m))),
        Err(e) => tracing::debug!("mcp http: undecodable message ({e})"),
    }
}

impl HttpTransport {
    pub fn new(url: &str, bearer: Option<Arc<dyn Bearer>>, call_timeout: Duration, sink: Sink) -> CResult<Self> {
        if !kratos_core::connectors::valid_http_url(url) {
            return Err(ConnError::Denied(format!("refusing MCP URL `{url}`: use https:// (http:// only for localhost)")));
        }
        Ok(Self {
            url: url.trim().to_string(),
            client: crate::http_client(call_timeout + Duration::from_secs(30))?,
            session: Mutex::new(None),
            protocol: Mutex::new(None),
            bearer,
            sink,
            alive: Arc::new(AtomicBool::new(true)),
        })
    }

    pub fn session_id(&self) -> Option<String> {
        self.session.lock().ok().and_then(|s| s.clone())
    }

    fn build(&self, method: reqwest::Method) -> reqwest::blocking::RequestBuilder {
        let mut req = self.client.request(method, &self.url).header("Accept", "application/json, text/event-stream");
        if let Some(sid) = self.session_id() {
            req = req.header("Mcp-Session-Id", sid);
        }
        if let Some(v) = self.protocol.lock().ok().and_then(|p| p.clone()) {
            req = req.header("MCP-Protocol-Version", v);
        }
        if let Some(token) = self.bearer.as_ref().and_then(|b| b.token()) {
            req = req.bearer_auth(token);
        }
        req
    }
}

impl Transport for HttpTransport {
    fn send(&self, msg: &Value) -> CResult<()> {
        let body = msg.to_string();
        for attempt in 0..2 {
            // the bearer may have spent a while on a refresh
            let req = self.build(reqwest::Method::POST).header("Content-Type", "application/json").body(body.clone());
            if msg.get("method").and_then(Value::as_str) == Some("tools/call") {
                crate::cancel::begin_write()?;
            }
            let resp = req.send().map_err(|e| ConnError::Transport(format!("MCP server unreachable: {e}")))?;
            if let Some(sid) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
                if let Ok(mut s) = self.session.lock() {
                    *s = Some(sid.to_string());
                }
            }
            let status = resp.status().as_u16();
            match status {
                401 => {
                    if attempt == 0 && self.bearer.as_ref().is_some_and(|b| b.refresh()) {
                        continue;
                    }
                    let www = resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).map(str::to_string);
                    return Err(ConnError::Unauthorized { www_authenticate: www });
                }
                403 => {
                    let www = resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).map(str::to_string);
                    return Err(ConnError::Unauthorized { www_authenticate: www });
                }
                404 if self.session_id().is_some() => {
                    if let Ok(mut s) = self.session.lock() {
                        *s = None;
                    }
                    self.alive.store(false, Ordering::SeqCst);
                    (self.sink)(Event::Closed("the server ended the session".into()));
                    return Err(ConnError::Transport("the MCP session expired; reconnect".into()));
                }
                202 | 204 => return Ok(()),
                s if !(200..300).contains(&s) => {
                    let text = resp.text().unwrap_or_default();
                    return Err(ConnError::Transport(format!("MCP server answered HTTP {s}: {}", crate::safety::clip(&text, 200))));
                }
                _ => {}
            }
            let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
            if ctype.starts_with("text/event-stream") {
                // The stream can outlive this call (long tool runs): read it on its own thread.
                let sink = self.sink.clone();
                std::thread::Builder::new()
                    .name("kratos-mcp-sse".into())
                    .spawn(move || {
                        let mut resp = resp;
                        let mut parser = SseParser::new();
                        let mut buf = [0u8; 8192];
                        loop {
                            match resp.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    for ev in parser.feed(&buf[..n]) {
                                        if ev.event.is_empty() || ev.event == "message" {
                                            deliver(&sink, &ev.data);
                                        }
                                    }
                                }
                                Err(e) => {
                                    tracing::debug!("mcp sse stream ended: {e}");
                                    break;
                                }
                            }
                        }
                        if let Some(ev) = parser.finish() {
                            deliver(&sink, &ev.data);
                        }
                    })
                    .map_err(|e| ConnError::Transport(e.to_string()))?;
                return Ok(());
            }
            let text = resp.text().map_err(|e| ConnError::Transport(format!("reading MCP response failed: {e}")))?;
            deliver(&self.sink, &text);
            return Ok(());
        }
        Err(ConnError::Unauthorized { www_authenticate: None })
    }

    fn close(&self) {
        if self.alive.swap(false, Ordering::SeqCst) && self.session_id().is_some() {
            // Polite session end; servers may answer 405 (not supported).
            if let Err(e) = self.build(reqwest::Method::DELETE).timeout(Duration::from_secs(3)).send() {
                tracing::debug!("mcp http: session delete failed: {e}");
            }
        }
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn set_protocol_version(&self, version: &str) {
        if let Ok(mut p) = self.protocol.lock() {
            *p = Some(version.to_string());
        }
    }
}

//! Shared fixtures for the integration tests: a scripted HTTP/1.1 server on
//! loopback (std only) and a capability engine over portable hooks in a
//! temporary directory.
#![allow(dead_code)]

use kratos_actions::{CapabilityEngine, EngineContext, PortableHooks};
use kratos_core::{EventBus, KratosConfig, SafetyGate, Secrets};
use kratos_memory::Cerebro;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// One scripted HTTP response.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Self {
        Self { status, headers: Vec::new(), body: body.to_string() }
    }

    pub fn ok(body: Value) -> Self {
        Self::json(200, body)
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// An OpenAI-style chat completion carrying plain text.
    pub fn openai_text(text: &str) -> Self {
        Self::ok(
            json!({ "id": "chatcmpl-test", "object": "chat.completion", "choices": [{ "index": 0, "finish_reason": "stop", "message": { "role": "assistant", "content": text } }] }),
        )
    }

    /// An OpenAI-style chat completion carrying tool calls `(id, name, arguments-json-string)`.
    pub fn openai_calls(calls: &[(&str, &str, Value)]) -> Self {
        let tool_calls: Vec<Value> = calls
            .iter()
            .map(|(id, name, args)| json!({ "id": id, "type": "function", "function": { "name": name, "arguments": args.to_string() } }))
            .collect();
        Self::ok(
            json!({ "choices": [{ "index": 0, "finish_reason": "tool_calls", "message": { "role": "assistant", "content": null, "tool_calls": tool_calls } }] }),
        )
    }

    /// A Gemini generateContent response with the given model parts.
    pub fn gemini_parts(parts: Value) -> Self {
        Self::ok(json!({ "candidates": [{ "content": { "role": "model", "parts": parts }, "finishReason": "STOP", "index": 0 }] }))
    }
}

/// A request the mock server received.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str())
    }
}

/// Serves the scripted replies in order, one request per connection, and
/// records every request. Unscripted requests get HTTP 500.
pub struct MockServer {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    pub fn start(script: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking listener");
        let addr = listener.local_addr().expect("local addr");
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_log, thread_stop) = (log.clone(), stop.clone());
        let handle = std::thread::spawn(move || {
            let mut script = script.into_iter();
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reply =
                            script.next().unwrap_or_else(|| Reply::json(500, json!({ "error": { "message": "mock script exhausted" } })));
                        serve(stream, &reply, &thread_log);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                    Err(_) => break,
                }
            }
        });
        Self { addr, log, stop, handle: Some(handle) }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn serve(stream: TcpStream, reply: &Reply, log: &Mutex<Vec<Request>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.trim_end().split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
            if k == "content-length" {
                length = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }
    let mut body = vec![0u8; length];
    if length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if let Ok(mut l) = log.lock() {
        l.push(Request { method, path, headers, body });
    }
    let mut out = stream;
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reason(reply.status),
        reply.body.len()
    );
    for (k, v) in &reply.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(reply.body.as_bytes());
    let _ = out.flush();
    let _ = out.shutdown(std::net::Shutdown::Write);
}

/// A capability engine on portable hooks with in-memory Cerebro. Prometheus
/// is off so nothing is written outside `dir`.
pub fn engine(dir: &Path, gate: Arc<SafetyGate>, tweak: impl FnOnce(&mut KratosConfig)) -> Arc<CapabilityEngine> {
    let mut cfg = KratosConfig::default();
    cfg.prometheus.enabled = false;
    cfg.prometheus.plugin_dir = Some(dir.join("plugins").to_string_lossy().to_string());
    tweak(&mut cfg);
    let ctx = EngineContext {
        config: Arc::new(cfg),
        config_path: dir.join("kratos.toml"),
        secrets: Secrets::default(),
        hooks: Arc::new(PortableHooks::default()),
        memory: Arc::new(Cerebro::open_in_memory().expect("in-memory cerebro")),
        gate,
        bus: EventBus::sink(),
    };
    Arc::new(CapabilityEngine::new(ctx))
}

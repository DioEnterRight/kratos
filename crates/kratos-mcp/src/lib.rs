//! KRATOS MCP server: newline-delimited JSON-RPC 2.0 over stdio, speaking the
//! Model Context Protocol revisions 2025-11-25, 2025-06-18, 2025-03-26 and
//! 2024-11-05 (the client's revision is echoed when supported).
//!
//! * **Tools** — desktop observation/action, overlay, session control, telemetry,
//!   Cerebro memory, the 53 capabilities and natural-language commands, each
//!   with title, input/output JSON Schemas, behaviour annotations and
//!   `structuredContent` results.
//! * **Resources** — `kratos://session`, `kratos://telemetry`, `kratos://manual`,
//!   `kratos://capabilities`, `kratos://memory/recent` and the
//!   `kratos://capability/{id}` template.
//! * **Prompts** — `briefing`, `status_report`, `plan_task`.
//! * **Utilities** — `ping`, pagination, `completion/complete`,
//!   `logging/setLevel` + `notifications/message`, cancellation.
//!
//! Desktop work is delegated to a [`DesktopBridge`] implemented by the app
//! layer, which owns the hardware safety gate. An MCP client can *request* a
//! destructive action but can never confirm one or clear a hard stop: the
//! bridge routes it to the local HUD confirmation and reports
//! `pending_confirmation` / `needs_confirmation` back here, and
//! `session_resume` never reaches the bridge.
//!
//! Stdout carries protocol frames only; diagnostics go through `tracing`
//! (the app routes them to its log file / stderr).

pub mod completion;
pub mod logging;
pub mod prompts;
pub mod protocol;
pub mod resources;
pub mod schema;
mod server;
pub mod tools;

pub use logging::{LogEvent, LogLevel};
pub use protocol::{ProtocolVersion, RpcError, SUPPORTED_PROTOCOL_VERSIONS};
pub use server::{
    invalid_utf8_frame, oversized_frame, parse_error_frame, server_capabilities, server_info, ClientInfo, McpServer, ServerOptions,
    INSTRUCTIONS,
};
pub use tools::ToolResult;

use kratos_core::{Action, ConfirmView, KratosError, Observation, OverlayShape, Result, SessionStatus};
use protocol::Frame;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Mutex;

/// The revision answered when the client asks for an unsupported one.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";
/// Alias of [`DEFAULT_PROTOCOL_VERSION`].
pub const LATEST_PROTOCOL_VERSION: &str = DEFAULT_PROTOCOL_VERSION;
pub const SERVER_NAME: &str = "kratos";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Largest accepted request line; bigger lines are discarded with -32600.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Requests queued between the stdin reader and the worker in [`serve_stdio`].
const INBOUND_QUEUE: usize = 256;

/// The bridge between MCP tools and the running desktop assistant.
///
/// Implementations must be thread-safe; the server calls them sequentially
/// from one thread. Methods added after the first release have defaults so
/// existing bridges keep compiling.
pub trait DesktopBridge: Send + Sync {
    /// Current session snapshot, including safety mode and pending confirmation.
    fn status(&self) -> Result<SessionStatus>;

    /// Capture the selected monitor without the HUD (WDA_EXCLUDEFROMCAPTURE).
    fn observe(&self, monitor: usize) -> Result<Observation>;

    /// Submit one low-level action. Destructive actions come back with
    /// `pending_confirmation` set instead of executing immediately.
    fn act(&self, action: Action) -> Result<kratos_core::ActOutcome>;

    /// Draw annotation shapes on the click-through overlay; empty clears it.
    fn annotate(&self, shapes: Vec<OverlayShape>) -> Result<()>;

    /// Clear a latched hard stop. Only a local user gesture reaches this —
    /// the MCP server never calls it (`session_resume` always reports false).
    fn resume(&self) -> Result<bool>;

    /// Latch the hard stop immediately.
    fn stop(&self) -> Result<()>;

    /// Native system queries: `snapshot`, `processes`, `disks`, and friends.
    fn system(&self, op: &str, arg: Value) -> Result<Value>;

    /// Store a memory in Cerebro.
    fn memory_remember(&self, content: &str, kind: &str, importance: f32) -> Result<i64>;

    /// Search Cerebro; returns hits as JSON.
    fn memory_search(&self, query: &str, limit: usize) -> Result<Value>;

    /// Invoke one of the 53 capabilities. Destructive operations come back
    /// with `needs_confirmation` and wait for the local HUD.
    fn capability(&self, id: &str, args: Value) -> Result<kratos_core::CapabilityOutcome> {
        let _ = (id, args);
        Err(KratosError::NotConfigured("this bridge has no capability engine".into()))
    }

    /// Hand a natural-language directive to the KRATOS agent.
    fn command(&self, text: &str) -> Result<Value> {
        let _ = text;
        Err(KratosError::NotConfigured("this bridge has no agent".into()))
    }

    /// The most recent Cerebro memories, newest first (`kratos://memory/recent`).
    /// The default asks the capability engine: `cerebro_memory` → `recent`.
    fn memory_recent(&self, limit: usize) -> Result<Value> {
        let outcome = self.capability("cerebro_memory", json!({ "op": "recent", "limit": limit }))?;
        if outcome.ok {
            Ok(outcome.data)
        } else {
            Err(KratosError::NotConfigured(outcome.summary))
        }
    }
}

// Blanket impls so the server can hold an `Arc<Bridge>` or `&Bridge` without
// requiring callers to wrap their own newtype. Every method is forwarded so
// overrides of defaulted methods are honoured.
impl<T: DesktopBridge + ?Sized> DesktopBridge for std::sync::Arc<T> {
    fn status(&self) -> Result<SessionStatus> {
        (**self).status()
    }
    fn observe(&self, monitor: usize) -> Result<Observation> {
        (**self).observe(monitor)
    }
    fn act(&self, action: Action) -> Result<kratos_core::ActOutcome> {
        (**self).act(action)
    }
    fn annotate(&self, shapes: Vec<OverlayShape>) -> Result<()> {
        (**self).annotate(shapes)
    }
    fn resume(&self) -> Result<bool> {
        (**self).resume()
    }
    fn stop(&self) -> Result<()> {
        (**self).stop()
    }
    fn system(&self, op: &str, arg: Value) -> Result<Value> {
        (**self).system(op, arg)
    }
    fn memory_remember(&self, content: &str, kind: &str, importance: f32) -> Result<i64> {
        (**self).memory_remember(content, kind, importance)
    }
    fn memory_search(&self, query: &str, limit: usize) -> Result<Value> {
        (**self).memory_search(query, limit)
    }
    fn capability(&self, id: &str, args: Value) -> Result<kratos_core::CapabilityOutcome> {
        (**self).capability(id, args)
    }
    fn command(&self, text: &str) -> Result<Value> {
        (**self).command(text)
    }
    fn memory_recent(&self, limit: usize) -> Result<Value> {
        (**self).memory_recent(limit)
    }
}

impl<T: DesktopBridge + ?Sized> DesktopBridge for &T {
    fn status(&self) -> Result<SessionStatus> {
        (**self).status()
    }
    fn observe(&self, monitor: usize) -> Result<Observation> {
        (**self).observe(monitor)
    }
    fn act(&self, action: Action) -> Result<kratos_core::ActOutcome> {
        (**self).act(action)
    }
    fn annotate(&self, shapes: Vec<OverlayShape>) -> Result<()> {
        (**self).annotate(shapes)
    }
    fn resume(&self) -> Result<bool> {
        (**self).resume()
    }
    fn stop(&self) -> Result<()> {
        (**self).stop()
    }
    fn system(&self, op: &str, arg: Value) -> Result<Value> {
        (**self).system(op, arg)
    }
    fn memory_remember(&self, content: &str, kind: &str, importance: f32) -> Result<i64> {
        (**self).memory_remember(content, kind, importance)
    }
    fn memory_search(&self, query: &str, limit: usize) -> Result<Value> {
        (**self).memory_search(query, limit)
    }
    fn capability(&self, id: &str, args: Value) -> Result<kratos_core::CapabilityOutcome> {
        (**self).capability(id, args)
    }
    fn command(&self, text: &str) -> Result<Value> {
        (**self).command(text)
    }
    fn memory_recent(&self, limit: usize) -> Result<Value> {
        (**self).memory_recent(limit)
    }
}

/// JSON-Schema definitions for every tool (latest revision), in display order.
pub fn tool_definitions() -> Vec<Value> {
    tools::definitions(ProtocolVersion::LATEST)
}

fn write_frames<W: Write>(writer: &mut W, frames: &[String]) -> io::Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    for frame in frames {
        writer.write_all(frame.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    writer.flush()
}

fn quiet_broken_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

/// Serve MCP sequentially over any pair of buffered line streams. Returns when
/// input closes (or the client closes its end of the output pipe).
pub fn serve<B: DesktopBridge, R: BufRead, W: Write>(bridge: B, mut reader: R, mut writer: W) -> io::Result<()> {
    let mut server = McpServer::new(bridge);
    let mut buf = Vec::new();
    loop {
        let frames = match protocol::read_frame(&mut reader, &mut buf, MAX_FRAME_BYTES)? {
            Frame::Eof => break,
            Frame::Line(line) => server.handle_line_frames(&line),
            Frame::Oversized(bytes) => vec![oversized_frame(bytes)],
            Frame::InvalidUtf8 => vec![invalid_utf8_frame()],
        };
        if let Err(err) = write_frames(&mut writer, &frames) {
            return quiet_broken_pipe(Err(err));
        }
    }
    quiet_broken_pipe(writer.flush())
}

/// Serve MCP on this process's stdin/stdout with a dedicated reader thread, so
/// `ping` is answered and `notifications/cancelled` is honoured (the response
/// of a cancelled request is never sent) while a long tool call runs.
pub fn serve_stdio<B: DesktopBridge>(bridge: B) -> io::Result<()> {
    serve_concurrent(bridge, io::BufReader::with_capacity(64 * 1024, io::stdin()), io::stdout())
}

/// The transport behind [`serve_stdio`], generic for tests. The bridge stays on
/// the calling thread; only the reader moves to a scoped thread.
pub fn serve_concurrent<B, R, W>(bridge: B, reader: R, writer: W) -> io::Result<()>
where
    B: DesktopBridge,
    R: BufRead + Send,
    W: Write + Send,
{
    let out = Mutex::new(writer);
    let cancelled = Mutex::new(CancelSet::default());
    let (tx, rx) = std::sync::mpsc::sync_channel::<Value>(INBOUND_QUEUE);
    let mut server = McpServer::new(bridge);
    std::thread::scope(|scope| {
        let reader_thread = scope.spawn(|| read_loop(reader, &out, &cancelled, tx));
        let worked = work_loop(&mut server, rx, &out, &cancelled);
        let read = reader_thread.join().unwrap_or_else(|_| Err(io::Error::other("MCP reader thread panicked")));
        quiet_broken_pipe(worked).and(quiet_broken_pipe(read))
    })
}

/// Request ids cancelled by the client, bounded FIFO.
#[derive(Default)]
struct CancelSet {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl CancelSet {
    const CAPACITY: usize = 1024;

    fn insert(&mut self, key: String) {
        if self.set.insert(key.clone()) {
            self.order.push_back(key);
            while self.order.len() > Self::CAPACITY {
                if let Some(old) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            }
        }
    }

    fn take(&mut self, key: &str) -> bool {
        if self.set.remove(key) {
            self.order.retain(|k| k != key);
            true
        } else {
            false
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `Some(id)` for a well-formed `ping` request the reader can answer itself.
fn fast_ping(message: &Value) -> Option<Value> {
    let map = message.as_object()?;
    let id = map.get("id")?;
    let params_ok = map.get("params").is_none_or(|p| p.is_object() || p.is_null());
    (map.get("method")?.as_str()? == "ping" && map.get("jsonrpc")?.as_str()? == "2.0" && protocol::is_valid_id(id) && params_ok)
        .then(|| id.clone())
}

/// The cancelled request id, when `message` is `notifications/cancelled`.
fn cancellation_key(message: &Value) -> Option<String> {
    let map = message.as_object()?;
    if map.get("method")?.as_str()? != "notifications/cancelled" {
        return None;
    }
    protocol::id_key(map.get("params")?.get("requestId")?)
}

/// The id key of a cancellable request (`initialize` is never cancellable).
fn request_key(message: &Value) -> Option<String> {
    let map = message.as_object()?;
    let method = map.get("method")?.as_str()?;
    if method == "initialize" || method.starts_with("notifications/") {
        return None;
    }
    protocol::id_key(map.get("id")?)
}

fn read_loop<R: BufRead, W: Write>(mut reader: R, out: &Mutex<W>, cancelled: &Mutex<CancelSet>, tx: SyncSender<Value>) -> io::Result<()> {
    let mut buf = Vec::new();
    loop {
        let frame = protocol::read_frame(&mut reader, &mut buf, MAX_FRAME_BYTES)?;
        let line = match frame {
            Frame::Eof => return Ok(()),
            Frame::Oversized(bytes) => {
                write_frames(&mut *lock(out), &[oversized_frame(bytes)])?;
                continue;
            }
            Frame::InvalidUtf8 => {
                write_frames(&mut *lock(out), &[invalid_utf8_frame()])?;
                continue;
            }
            Frame::Line(line) => line,
        };
        let line = protocol::clean_line(&line);
        if line.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(err) => {
                write_frames(&mut *lock(out), &[parse_error_frame(&err)])?;
                continue;
            }
        };
        if let Some(id) = fast_ping(&message) {
            write_frames(&mut *lock(out), &[protocol::ok_response(&id, json!({})).to_string()])?;
            continue;
        }
        if let Some(key) = cancellation_key(&message) {
            tracing::debug!(target: "kratos_mcp", request = %key, "cancellation received");
            lock(cancelled).insert(key);
            continue;
        }
        if tx.send(message).is_err() {
            return Ok(());
        }
    }
}

fn work_loop<B: DesktopBridge, W: Write>(
    server: &mut McpServer<B>,
    rx: Receiver<Value>,
    out: &Mutex<W>,
    cancelled: &Mutex<CancelSet>,
) -> io::Result<()> {
    for message in rx {
        let key = request_key(&message);
        if let Some(k) = &key {
            if lock(cancelled).take(k) {
                tracing::info!(target: "kratos_mcp", request = %k, "dropping a request cancelled before it started");
                continue;
            }
        }
        let response = server.handle_value(message);
        let mut frames = server.drain_notifications();
        if let Some(response) = response {
            if key.as_ref().is_some_and(|k| lock(cancelled).take(k)) {
                tracing::info!(target: "kratos_mcp", request = ?key, "suppressing the response of a cancelled request");
            } else {
                frames.push(response.to_string());
            }
        }
        write_frames(&mut *lock(out), &frames)?;
    }
    Ok(())
}

/// `mcp --print-config` payload for common MCP clients.
pub fn client_config(exe_path: &str) -> Value {
    json!({
        "mcpServers": {
            "kratos": {
                "command": exe_path,
                "args": ["mcp"],
                "env": {}
            }
        }
    })
}

/// The `ConfirmView` summary helpers shared with the HUD copy.
pub fn confirmation_text(view: &ConfirmView) -> String {
    format!("{} — {}", view.summary, view.reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_config_points_at_the_exe() {
        let cfg = client_config("C:/Kratos/kratos.exe");
        assert_eq!(cfg["mcpServers"]["kratos"]["command"], "C:/Kratos/kratos.exe");
        assert_eq!(cfg["mcpServers"]["kratos"]["args"][0], "mcp");
    }

    #[test]
    fn confirmation_text_joins_summary_and_reason() {
        let view = ConfirmView { id: "1".into(), summary: "Run command: dir".into(), reason: "shell".into() };
        assert_eq!(confirmation_text(&view), "Run command: dir — shell");
    }

    #[test]
    fn cancel_set_is_bounded_and_single_use() {
        let mut set = CancelSet::default();
        for i in 0..(CancelSet::CAPACITY + 10) {
            set.insert(i.to_string());
        }
        assert_eq!(set.set.len(), CancelSet::CAPACITY);
        assert!(!set.take("0"), "oldest entries are evicted");
        let newest = (CancelSet::CAPACITY + 9).to_string();
        assert!(set.take(&newest));
        assert!(!set.take(&newest), "a cancellation is consumed once");
    }

    #[test]
    fn fast_path_classifiers() {
        assert_eq!(fast_ping(&json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" })), Some(json!(4)));
        assert_eq!(fast_ping(&json!({ "jsonrpc": "2.0", "id": null, "method": "ping" })), None);
        assert_eq!(fast_ping(&json!({ "id": 4, "method": "ping" })), None, "missing jsonrpc goes through full validation");
        assert_eq!(
            cancellation_key(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 9 } })),
            Some("9".into())
        );
        assert_eq!(request_key(&json!({ "jsonrpc": "2.0", "id": "a", "method": "tools/call" })), Some("a".into()));
        assert_eq!(request_key(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" })), None);
    }

    #[test]
    fn default_protocol_version_is_the_latest_supported() {
        assert_eq!(DEFAULT_PROTOCOL_VERSION, ProtocolVersion::LATEST.as_str());
        assert_eq!(SUPPORTED_PROTOCOL_VERSIONS[0], DEFAULT_PROTOCOL_VERSION);
    }
}

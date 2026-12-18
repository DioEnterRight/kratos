//! Kratos MCP server: a newline-delimited JSON-RPC 2.0 endpoint over stdio.
//!
//! The server is deliberately thin. Desktop observation, motor actions,
//! overlay annotations and session control are delegated to a
//! [`DesktopBridge`] implemented by the app layer, which owns the hardware
//! safety gate. An MCP client can *request* a destructive action but can
//! never confirm one: the bridge routes it through the local two-step
//! confirmation pill and reports `pending_confirmation` back here.

use kratos_actions::CAPABILITIES;
use kratos_core::{Action, ConfirmView, Observation, OverlayShape, Result, SessionStatus};
use serde_json::{json, Value};

/// Default protocol revision advertised when the client does not send one.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
pub const SERVER_NAME: &str = "kratos";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The bridge between MCP tools and the running desktop assistant.
///
/// Implementations must be thread-safe; the server calls them sequentially.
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

    /// Clear a latched hard stop. Only a local user gesture reaches this.
    fn resume(&self) -> Result<bool>;

    /// Latch the hard stop immediately.
    fn stop(&self) -> Result<()>;

    /// Native system queries: `snapshot`, `processes`, `disks`, and friends.
    fn system(&self, op: &str, arg: Value) -> Result<Value>;

    /// Store a memory in Cerebro.
    fn memory_remember(&self, content: &str, kind: &str, importance: f32) -> Result<i64>;

    /// Search Cerebro; returns hits as JSON.
    fn memory_search(&self, query: &str, limit: usize) -> Result<Value>;
}

// Blanket impls so the server can hold an `Arc<Bridge>` or `&Bridge` without
// requiring callers to wrap their own newtype.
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitInitialize,
    Ready,
}

/// The JSON-RPC dispatcher. Transport-agnostic so it can be unit tested.
pub struct McpServer<B: DesktopBridge> {
    bridge: B,
    phase: Phase,
    client_name: Option<String>,
}

impl<B: DesktopBridge> McpServer<B> {
    pub fn new(bridge: B) -> Self {
        Self { bridge, phase: Phase::AwaitInitialize, client_name: None }
    }

    pub fn bridge(&self) -> &B {
        &self.bridge
    }

    /// Handle one incoming line. Returns the response line, or `None` for
    /// notifications and blank lines.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let request: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                return Some(error_response(Value::Null, -32700, &format!("parse error: {err}")));
            }
        };
        let id = request.get("id").cloned();
        let method = match request.get("method").and_then(Value::as_str) {
            Some(m) => m.to_string(),
            None => {
                return id.map(|id| error_response(id, -32600, "invalid request: missing method"));
            }
        };
        let params = request.get("params").cloned().unwrap_or(Value::Null);

        // Notifications (no id) never receive a response.
        if method.starts_with("notifications/") {
            return None;
        }
        let id = id?;

        if matches!(method.as_str(), "initialize") && self.phase == Phase::AwaitInitialize {
            return Some(self.initialize(id, params));
        }
        if method == "initialize" {
            // Idempotent re-initialise keeps clients that reconnect happy.
            return Some(self.initialize(id, params));
        }
        if method == "ping" {
            return Some(ok_response(id, json!({})));
        }
        if self.phase == Phase::AwaitInitialize && method != "tools/list" {
            return Some(error_response(id, -32002, "server not initialized: send initialize first"));
        }

        let result = match method.as_str() {
            "tools/list" => Ok(json!({ "tools": tool_definitions() })),
            "tools/call" => self.call_tool(params),
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            other => Err(RpcError::new(-32601, format!("method not found: {other}"))),
        };
        Some(match result {
            Ok(value) => ok_response(id, value),
            Err(err) => error_response(id, err.code, &err.message),
        })
    }

    fn initialize(&mut self, id: Value, params: Value) -> String {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION)
            .to_string();
        self.client_name = params
            .pointer("/clientInfo/name")
            .and_then(Value::as_str)
            .map(str::to_string);
        self.phase = Phase::Ready;
        let version = match requested.as_str() {
            "2024-11-05" | "2025-03-26" | "2025-06-18" => requested,
            _ => DEFAULT_PROTOCOL_VERSION.to_string(),
        };
        ok_response(
            id,
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                "instructions": "Kratos controls this Windows desktop through a hardware safety gate. \
Destructive actions return pending_confirmation and only execute after the local user confirms in the HUD. \
Call desktop_observe before desktop_act to ground coordinates in real pixels."
            }),
        )
    }

    fn call_tool(&self, params: Value) -> std::result::Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(-32602, "tools/call requires a tool name"))?;
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let outcome = dispatch_tool(&self.bridge, name, &args);
        Ok(match outcome {
            Ok(ToolOutput { text, is_error, extra }) => {
                let mut content = vec![json!({ "type": "text", "text": text })];
                if !extra.is_empty() {
                    content.extend(extra);
                }
                json!({ "content": content, "isError": is_error })
            }
            Err(err) => json!({
                "content": [{ "type": "text", "text": format!("tool error: {err}") }],
                "isError": true
            }),
        })
    }
}

struct RpcError {
    code: i32,
    message: String,
}

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// A tool result: text plus optional extra content blocks (currently images).
struct ToolOutput {
    text: String,
    is_error: bool,
    extra: Vec<Value>,
}

impl ToolOutput {
    fn ok(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: false, extra: Vec::new() }
    }
    fn fail(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: true, extra: Vec::new() }
    }
}

fn dispatch_tool<B: DesktopBridge>(bridge: &B, name: &str, args: &Value) -> Result<ToolOutput> {
    match name {
        "desktop_observe" => {
            let monitor = args.get("monitor").and_then(Value::as_u64).unwrap_or(0) as usize;
            let obs = bridge.observe(monitor)?;
            let mut extra = Vec::new();
            if !obs.png.is_empty() {
                use base64::Engine as _;
                let encoded = base64::engine::general_purpose::STANDARD.encode(&obs.png);
                extra.push(json!({
                    "type": "image",
                    "data": encoded,
                    "mimeType": "image/png"
                }));
            }
            let mut summary = obs.clone();
            summary.png = Vec::new();
            let text = serde_json::to_string(&summary).unwrap_or_default();
            Ok(ToolOutput { text, is_error: false, extra })
        }
        "desktop_act" => {
            let raw = args.get("action").cloned().unwrap_or_else(|| args.clone());
            let action: Action = serde_json::from_value(raw)
                .map_err(|e| kratos_core::KratosError::Other(format!("invalid action: {e}")))?;
            let outcome = bridge.act(action)?;
            let text = serde_json::to_string(&outcome).unwrap_or_default();
            let is_error = !outcome.ok && outcome.pending_confirmation.is_none();
            Ok(ToolOutput { text, is_error, extra: Vec::new() })
        }
        "overlay_annotate" => {
            let shapes: Vec<OverlayShape> = serde_json::from_value(
                args.get("shapes").cloned().unwrap_or_else(|| json!([])),
            )
            .map_err(|e| kratos_core::KratosError::Other(format!("invalid shapes: {e}")))?;
            bridge.annotate(shapes)?;
            Ok(ToolOutput::ok("overlay updated"))
        }
        "session_status" => {
            let status = bridge.status()?;
            Ok(ToolOutput::ok(serde_json::to_string(&status).unwrap_or_default()))
        }
        "session_resume" => {
            let resumed = bridge.resume()?;
            Ok(ToolOutput::ok(json!({ "resumed": resumed }).to_string()))
        }
        "session_stop" => {
            bridge.stop()?;
            Ok(ToolOutput::ok(json!({ "stopped": true }).to_string()))
        }
        "system_snapshot" => {
            let value = bridge.system("snapshot", args.clone())?;
            Ok(ToolOutput::ok(value.to_string()))
        }
        "memory_remember" => {
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| kratos_core::KratosError::Other("content is required".into()))?;
            let kind = args.get("kind").and_then(Value::as_str).unwrap_or("note");
            let importance = args.get("importance").and_then(Value::as_f64).unwrap_or(0.5) as f32;
            let id = bridge.memory_remember(content, kind, importance)?;
            Ok(ToolOutput::ok(json!({ "id": id }).to_string()))
        }
        "memory_search" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| kratos_core::KratosError::Other("query is required".into()))?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(6) as usize;
            let hits = bridge.memory_search(query, limit)?;
            Ok(ToolOutput::ok(hits.to_string()))
        }
        "capabilities_list" => {
            let list: Vec<Value> = CAPABILITIES
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "group": c.group,
                        "summary": c.summary,
                        "setup": c.setup,
                    })
                })
                .collect();
            Ok(ToolOutput::ok(Value::Array(list).to_string()))
        }
        other => Ok(ToolOutput::fail(format!("unknown tool: {other}"))),
    }
}

/// JSON-Schema definitions for every tool, in the order clients display them.
pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "desktop_observe",
            "description": "Capture a monitor (HUD excluded) and return its geometry, cursor, active window and a base64 PNG.",
            "inputSchema": {
                "type": "object",
                "properties": { "monitor": { "type": "integer", "minimum": 0, "description": "Monitor index; default 0" } }
            }
        }),
        json!({
            "name": "desktop_act",
            "description": "Run one low-level desktop action (move, click, type, key, hotkey, scroll, drag, window control, shell, clipboard, media). Destructive actions are held for local confirmation and return pending_confirmation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "object",
                        "description": "Action with a `type` tag: move, click, double_click, button_down, button_up, scroll, drag, type, key, hotkey, wait, focus_window, minimize_window, maximize_window, close_window, tile_window, open_app, shell, clipboard_write, clipboard_read, file_delete, file_move, media."
                    }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "overlay_annotate",
            "description": "Draw box, circle or arrow annotations on the click-through overlay; send an empty list or a `clear` shape to erase.",
            "inputSchema": {
                "type": "object",
                "properties": { "shapes": { "type": "array", "items": { "type": "object" } } },
                "required": ["shapes"]
            }
        }),
        json!({
            "name": "session_status",
            "description": "Return the Kratos session mode, revision, pending confirmation, engine, model and memory count.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "session_resume",
            "description": "Ask to clear a latched hard stop. Succeeds only when no confirmation is pending and the caller is the local HUD.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "session_stop",
            "description": "Latch the hard stop immediately. No further desktop actions run until a local resume.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "system_snapshot",
            "description": "Return CPU, memory, swap, process count, uptime and network throughput for the host.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "memory_remember",
            "description": "Store a durable fact or note in Cerebro memory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "content": { "type": "string" },
                    "kind": { "type": "string", "description": "note, preference, project, event, ..." },
                    "importance": { "type": "number", "minimum": 0, "maximum": 1 }
                },
                "required": ["content"]
            }
        }),
        json!({
            "name": "memory_search",
            "description": "Search Cerebro memory (FTS5 + vector + entity graph) and return ranked hits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 25 }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "capabilities_list",
            "description": "List the 51 native capabilities, their groups and setup state.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}

fn ok_response(id: Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn error_response(id: Value, code: i32, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// Serve MCP over any pair of buffered line streams. Returns when input closes.
pub fn serve<B: DesktopBridge, R: std::io::BufRead, W: std::io::Write>(
    bridge: B,
    mut reader: R,
    mut writer: W,
) -> std::io::Result<()> {
    let mut server = McpServer::new(bridge);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        if let Some(reply) = server.handle_line(&line) {
            writer.write_all(reply.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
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
    use kratos_core::{ActOutcome, ConfirmView, KratosError, Observation, SafetyMode};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct MockBridge {
        actions: Mutex<Vec<Action>>,
        annotations: Mutex<Vec<OverlayShape>>,
        resumed: AtomicU32,
        stopped: AtomicU32,
        pending: Mutex<Option<ConfirmView>>,
    }

    impl DesktopBridge for MockBridge {
        fn status(&self) -> Result<SessionStatus> {
            Ok(SessionStatus {
                mode: SafetyMode::Running,
                revision: 7,
                pending_confirmation: self.pending.lock().unwrap().clone(),
                capabilities: 51,
                engine: "local".into(),
                model: "kratos-core".into(),
                memory_entries: 3,
            })
        }
        fn observe(&self, monitor: usize) -> Result<Observation> {
            Ok(Observation {
                revision: 7,
                monitor_index: monitor,
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
                cursor: (10, 20),
                active_window: None,
                monitors: Vec::new(),
                captured_ms: 4.2,
                png: vec![0x89, b'P', b'N', b'G'],
            })
        }
        fn act(&self, action: Action) -> Result<ActOutcome> {
            let destructive = kratos_core::safety::destructive_reason(&action);
            self.actions.lock().unwrap().push(action.clone());
            if let Some(reason) = destructive {
                let view = ConfirmView { id: "c1".into(), summary: action.summary(), reason };
                *self.pending.lock().unwrap() = Some(view.clone());
                return Ok(ActOutcome {
                    ok: false,
                    summary: "awaiting local confirmation".into(),
                    elapsed_ms: 0.0,
                    revision: 7,
                    pending_confirmation: Some(view),
                });
            }
            Ok(ActOutcome { ok: true, summary: action.summary(), elapsed_ms: 1.0, revision: 8, pending_confirmation: None })
        }
        fn annotate(&self, shapes: Vec<OverlayShape>) -> Result<()> {
            *self.annotations.lock().unwrap() = shapes;
            Ok(())
        }
        fn resume(&self) -> Result<bool> {
            self.resumed.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
        fn stop(&self) -> Result<()> {
            self.stopped.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn system(&self, op: &str, _arg: Value) -> Result<Value> {
            match op {
                "snapshot" => Ok(json!({ "cpu_percent": 12.5, "memory_used_mb": 2048 })),
                _ => Err(KratosError::NotConfigured(op.into())),
            }
        }
        fn memory_remember(&self, content: &str, _kind: &str, _importance: f32) -> Result<i64> {
            let _ = content;
            Ok(42)
        }
        fn memory_search(&self, query: &str, _limit: usize) -> Result<Value> {
            Ok(json!({ "query": query, "hits": [] }))
        }
    }

    fn rpc(server: &mut McpServer<MockBridge>, value: Value) -> Value {
        let reply = server.handle_line(&value.to_string()).expect("expected a reply");
        serde_json::from_str(&reply).unwrap()
    }

    fn initialized() -> McpServer<MockBridge> {
        let mut server = McpServer::new(MockBridge::default());
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "clientInfo": { "name": "test" } } }),
        );
        assert_eq!(reply["result"]["serverInfo"]["name"], "kratos");
        assert!(server.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        server
    }

    #[test]
    fn tool_list_exposes_the_core_tools() {
        let mut server = initialized();
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
        let names: Vec<String> = reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for expected in [
            "desktop_observe",
            "desktop_act",
            "overlay_annotate",
            "session_status",
            "session_resume",
            "session_stop",
            "memory_remember",
            "memory_search",
        ] {
            assert!(names.contains(&expected.to_string()), "missing {expected}");
        }
        assert!(reply["result"]["tools"].as_array().unwrap().len() >= 10);
    }

    #[test]
    fn initialize_negotiates_known_protocol_versions() {
        let mut server = McpServer::new(MockBridge::default());
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } }));
        assert_eq!(reply["result"]["protocolVersion"], "2024-11-05");
        let mut server = McpServer::new(MockBridge::default());
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }));
        assert_eq!(reply["result"]["protocolVersion"], DEFAULT_PROTOCOL_VERSION);
    }

    #[test]
    fn calls_before_initialize_are_rejected() {
        let mut server = McpServer::new(MockBridge::default());
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "session_status" } }));
        assert_eq!(reply["error"]["code"], -32002);
    }

    #[test]
    fn malformed_json_returns_parse_error() {
        let mut server = McpServer::new(MockBridge::default());
        let reply: Value = serde_json::from_str(&server.handle_line("{nope").unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32700);
        assert!(reply["id"].is_null());
    }

    #[test]
    fn unknown_method_returns_method_not_found() {
        let mut server = initialized();
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 3, "method": "nope" }));
        assert_eq!(reply["error"]["code"], -32601);
    }

    #[test]
    fn notifications_never_receive_responses() {
        let mut server = initialized();
        assert!(server.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#).is_none());
        assert!(server.handle_line("   ").is_none());
    }

    #[test]
    fn observe_returns_text_and_png_image() {
        let mut server = initialized();
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "desktop_observe", "arguments": { "monitor": 1 } } }));
        let content = reply["result"]["content"].as_array().unwrap();
        assert_eq!(reply["result"]["isError"], false);
        assert_eq!(content[0]["type"], "text");
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["monitor_index"], 1);
        assert_eq!(text["width"], 1920);
        assert!(text.get("png").is_none(), "png bytes must not be inlined in the JSON text");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "iVBORw==");
    }

    #[test]
    fn destructive_action_is_held_for_local_confirmation() {
        let mut server = initialized();
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "desktop_act", "arguments": { "action": { "type": "shell", "command": "format C:" } } } }),
        );
        assert_eq!(reply["result"]["isError"], false);
        let outcome: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(outcome["ok"], false);
        assert!(outcome["pending_confirmation"].is_object());
        assert_eq!(outcome["pending_confirmation"]["id"], "c1");
        // The pending view is also visible through session_status.
        let status = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "session_status" } }));
        let status: Value = serde_json::from_str(status["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(status["pending_confirmation"]["id"], "c1");
    }

    #[test]
    fn benign_action_executes_and_reports_ok() {
        let mut server = initialized();
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "desktop_act", "arguments": { "action": { "type": "click", "x": 40, "y": 50 } } } }),
        );
        assert_eq!(reply["result"]["isError"], false);
        let outcome: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(outcome["ok"], true);
        assert_eq!(server.bridge().actions.lock().unwrap().len(), 1);
    }

    #[test]
    fn invalid_action_shape_is_a_tool_error() {
        let mut server = initialized();
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "desktop_act", "arguments": { "action": { "type": "teleport" } } } }),
        );
        assert_eq!(reply["result"]["isError"], true);
    }

    #[test]
    fn unknown_tool_is_reported_as_error_content() {
        let mut server = initialized();
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "launch_missiles" } }));
        assert_eq!(reply["result"]["isError"], true);
    }

    #[test]
    fn stop_and_resume_reach_the_bridge() {
        let mut server = initialized();
        rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "session_stop" } }));
        rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "session_resume" } }));
        assert_eq!(server.bridge().stopped.load(Ordering::SeqCst), 1);
        assert_eq!(server.bridge().resumed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn annotate_stores_shapes() {
        let mut server = initialized();
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "overlay_annotate", "arguments": { "shapes": [{ "shape": "circle", "x": 10, "y": 20, "radius": 30, "label": "target" }] } } }),
        );
        assert_eq!(reply["result"]["isError"], false);
        assert_eq!(server.bridge().annotations.lock().unwrap().len(), 1);
    }

    #[test]
    fn memory_roundtrip() {
        let mut server = initialized();
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "memory_remember", "arguments": { "content": "the build uses cargo" } } }),
        );
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("42"));
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "memory_search", "arguments": { "query": "build" } } }),
        );
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("\"query\":\"build\""));
        let missing = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "memory_search", "arguments": {} } }));
        assert_eq!(missing["result"]["isError"], true);
    }

    #[test]
    fn capabilities_list_reports_51() {
        let mut server = initialized();
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "capabilities_list" } }));
        let list: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 51);
    }

    #[test]
    fn serve_reads_newline_framed_requests() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#, "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#, "\n",
        );
        let mut out = Vec::new();
        serve(MockBridge::default(), input.as_bytes(), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"id\":1") && lines[1].contains("\"id\":2"));
    }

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
}

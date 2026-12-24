//! The MCP client: request/response correlation over any [`Transport`],
//! the initialize handshake (protocol 2025-06-18 with a 2025-03-26
//! fallback), `tools/list` with pagination and `listChanged`, `tools/call`
//! with timeout and cancellation (`notifications/cancelled`), and resources.

use crate::jsonrpc::{self, Incoming, RpcError};
use crate::{CResult, ConnError, PROTOCOL_VERSIONS};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// What a transport reports upward.
#[derive(Debug)]
pub enum Event {
    Message(Incoming),
    /// The connection ended (child exited, stream failed).
    Closed(String),
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// A message pipe to one server.
pub trait Transport: Send + Sync {
    fn send(&self, msg: &Value) -> CResult<()>;
    fn close(&self);
    fn alive(&self) -> bool;
    /// The negotiated protocol version (HTTP sends it as a header).
    fn set_protocol_version(&self, _version: &str) {}
}

/// A tool as the server lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub annotations: Value,
}

/// A `tools/call` result.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub structured: Option<Value>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn parse(v: &Value) -> Self {
        Self {
            content: v.get("content").and_then(Value::as_array).cloned().unwrap_or_default(),
            structured: v.get("structuredContent").cloned().filter(|s| !s.is_null()),
            is_error: v.get("isError").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// The text of the result: text blocks joined, other blocks named.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        for block in &self.content {
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => parts.push(block.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
                "image" => parts.push("[image]".into()),
                "audio" => parts.push("[audio]".into()),
                "resource_link" => {
                    parts.push(format!("[link {}]", block.get("uri").and_then(Value::as_str).unwrap_or("")));
                }
                "resource" => {
                    let r = block.get("resource").cloned().unwrap_or(Value::Null);
                    match r.get("text").and_then(Value::as_str) {
                        Some(t) => parts.push(t.to_string()),
                        None => parts.push(format!("[resource {}]", r.get("uri").and_then(Value::as_str).unwrap_or(""))),
                    }
                }
                _ => {}
            }
        }
        if parts.is_empty() {
            if let Some(s) = &self.structured {
                return s.to_string();
            }
        }
        parts.join("\n")
    }
}

/// What the server said about itself in `initialize`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerInfo {
    pub protocol: String,
    pub name: String,
    pub version: String,
    pub instructions: String,
    pub tools: bool,
    pub tools_list_changed: bool,
    pub resources: bool,
}

struct Inner {
    transport: OnceLock<Box<dyn Transport>>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, RpcError>>>>,
    list_changed: AtomicBool,
    closed: Mutex<Option<String>>,
}

impl Inner {
    fn on_event(&self, event: Event) {
        match event {
            Event::Message(Incoming::Response { id, result }) => {
                let tx = self.pending.lock().ok().and_then(|mut p| p.remove(&id));
                if let Some(tx) = tx {
                    let _ = tx.send(result);
                }
            }
            Event::Message(Incoming::Request { id, method, .. }) => {
                let reply = match method.as_str() {
                    "ping" => jsonrpc::response(&id, json!({})),
                    // KRATOS offers no sampling, roots or elicitation: a server
                    // cannot make the client run a model or reveal folders.
                    other => jsonrpc::error_response(&id, -32601, &format!("method `{other}` is not supported by KRATOS")),
                };
                if let Some(t) = self.transport.get() {
                    if let Err(e) = t.send(&reply) {
                        tracing::debug!("mcp: could not answer server request: {e}");
                    }
                }
            }
            Event::Message(Incoming::Notification { method, params }) => match method.as_str() {
                "notifications/tools/list_changed" => self.list_changed.store(true, Ordering::SeqCst),
                "notifications/message" => {
                    let data = params.get("data").map(Value::to_string).unwrap_or_default();
                    tracing::debug!("mcp server log: {}", crate::safety::clip(&data, 300));
                }
                _ => {}
            },
            Event::Closed(reason) => {
                if let Ok(mut c) = self.closed.lock() {
                    *c = Some(reason);
                }
                // Dropping the senders wakes every waiting call.
                if let Ok(mut p) = self.pending.lock() {
                    p.clear();
                }
            }
        }
    }
}

pub struct McpClient {
    inner: Arc<Inner>,
    next_id: AtomicU64,
    info: Mutex<ServerInfo>,
    timeout: Duration,
}

impl McpClient {
    /// Build a client; `make` receives the sink the transport reports to.
    pub fn new(make: impl FnOnce(Sink) -> CResult<Box<dyn Transport>>, timeout: Duration) -> CResult<Self> {
        let inner = Arc::new(Inner {
            transport: OnceLock::new(),
            pending: Mutex::new(HashMap::new()),
            list_changed: AtomicBool::new(false),
            closed: Mutex::new(None),
        });
        let weak: Weak<Inner> = Arc::downgrade(&inner);
        let sink: Sink = Arc::new(move |event| {
            if let Some(inner) = weak.upgrade() {
                inner.on_event(event);
            }
        });
        let transport = make(sink)?;
        if inner.transport.set(transport).is_err() {
            return Err(ConnError::Protocol("transport already set".into()));
        }
        Ok(Self { inner, next_id: AtomicU64::new(1), info: Mutex::new(ServerInfo::default()), timeout })
    }

    fn transport(&self) -> CResult<&dyn Transport> {
        self.inner.transport.get().map(|t| t.as_ref()).ok_or_else(|| ConnError::Transport("not connected".into()))
    }

    pub fn alive(&self) -> bool {
        self.inner.transport.get().is_some_and(|t| t.alive()) && self.inner.closed.lock().map(|c| c.is_none()).unwrap_or(false)
    }

    pub fn info(&self) -> ServerInfo {
        self.info.lock().map(|i| i.clone()).unwrap_or_default()
    }

    /// True once after the server announced a changed tool list.
    pub fn take_list_changed(&self) -> bool {
        self.inner.list_changed.swap(false, Ordering::SeqCst)
    }

    pub fn notify(&self, method: &str, params: Value) -> CResult<()> {
        self.transport()?.send(&jsonrpc::notification(method, params))
    }

    /// Send a request and wait for its response. `timeout` counts from here,
    /// sending included.
    pub fn request(&self, method: &str, params: Value, timeout: Duration, cancel: Option<&AtomicBool>) -> CResult<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let deadline = Instant::now() + timeout;
        self.inner.pending.lock().map_err(|_| ConnError::Transport("client lock poisoned".into()))?.insert(id, tx);
        // Looked at after the insert: a connection that ends from here on
        // wakes this call, one that ended before is seen now.
        if let Some(reason) = self.inner.closed.lock().ok().and_then(|c| c.clone()) {
            self.forget(id);
            return Err(ConnError::Transport(format!("server connection closed: {reason}")));
        }
        if let Err(e) = self.transport()?.send(&jsonrpc::request(id, method, params)) {
            self.forget(id);
            return Err(e);
        }
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(v)) => return Ok(v),
                Ok(Err(e)) => return Err(e.into()),
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        self.cancel(id, "cancelled by the user");
                        return Err(ConnError::Cancelled);
                    }
                    if Instant::now() >= deadline {
                        self.cancel(id, "timed out");
                        return Err(ConnError::Timeout(timeout.as_secs().max(1)));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let reason = self.inner.closed.lock().ok().and_then(|c| c.clone()).unwrap_or_else(|| "connection lost".into());
                    return Err(ConnError::Transport(format!("server connection closed: {reason}")));
                }
            }
        }
    }

    fn forget(&self, id: u64) {
        if let Ok(mut p) = self.inner.pending.lock() {
            p.remove(&id);
        }
    }

    fn cancel(&self, id: u64, reason: &str) {
        self.forget(id);
        if let Err(e) = self.notify("notifications/cancelled", json!({ "requestId": id, "reason": reason })) {
            tracing::debug!("mcp: cancel notification failed: {e}");
        }
    }

    /// The initialize handshake. Falls back to 2025-03-26 when the server
    /// rejects the newest version outright.
    pub fn initialize(&self) -> CResult<ServerInfo> {
        let mut last = None;
        for version in &PROTOCOL_VERSIONS[..2] {
            let params = json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": { "name": "kratos", "title": "KRATOS", "version": env!("CARGO_PKG_VERSION") }
            });
            match self.request("initialize", params, self.timeout.min(Duration::from_secs(30)), None) {
                Ok(res) => {
                    let negotiated = res.get("protocolVersion").and_then(Value::as_str).unwrap_or("").to_string();
                    if !PROTOCOL_VERSIONS.contains(&negotiated.as_str()) {
                        return Err(ConnError::Protocol(format!(
                            "server speaks MCP protocol `{negotiated}`, which KRATOS does not support"
                        )));
                    }
                    let caps = res.get("capabilities").cloned().unwrap_or(Value::Null);
                    let info = ServerInfo {
                        protocol: negotiated.clone(),
                        name: res.pointer("/serverInfo/name").and_then(Value::as_str).unwrap_or("").to_string(),
                        version: res.pointer("/serverInfo/version").and_then(Value::as_str).unwrap_or("").to_string(),
                        instructions: res.get("instructions").and_then(Value::as_str).unwrap_or("").to_string(),
                        tools: caps.get("tools").is_some(),
                        tools_list_changed: caps.pointer("/tools/listChanged").and_then(Value::as_bool).unwrap_or(false),
                        resources: caps.get("resources").is_some(),
                    };
                    self.transport()?.set_protocol_version(&negotiated);
                    self.notify("notifications/initialized", Value::Null)?;
                    if let Ok(mut slot) = self.info.lock() {
                        *slot = info.clone();
                    }
                    return Ok(info);
                }
                Err(e @ ConnError::Rpc { .. }) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| ConnError::Protocol("initialize failed".into())))
    }

    /// Every tool, following `nextCursor` (bounded).
    pub fn list_tools(&self) -> CResult<Vec<RemoteTool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = self.request("tools/list", params, self.timeout.min(Duration::from_secs(30)), None)?;
            for t in page.get("tools").and_then(Value::as_array).into_iter().flatten() {
                let Some(name) = t.get("name").and_then(Value::as_str) else { continue };
                tools.push(RemoteTool {
                    name: name.to_string(),
                    description: t
                        .get("description")
                        .and_then(Value::as_str)
                        .or_else(|| t.get("title").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string(),
                    input_schema: t.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object"})),
                    annotations: t.get("annotations").cloned().unwrap_or(Value::Null),
                });
            }
            cursor = page.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    pub fn call_tool(&self, name: &str, arguments: &Value, timeout: Duration, cancel: Option<&AtomicBool>) -> CResult<ToolResult> {
        let args = if arguments.is_object() { arguments.clone() } else { json!({}) };
        let res = self.request("tools/call", json!({ "name": name, "arguments": args }), timeout, cancel)?;
        Ok(ToolResult::parse(&res))
    }

    /// `resources/list` (bounded pagination): `(uri, name, mimeType)`.
    pub fn list_resources(&self) -> CResult<Vec<(String, String, String)>> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = cursor.as_ref().map(|c| json!({ "cursor": c })).unwrap_or_else(|| json!({}));
            let page = self.request("resources/list", params, self.timeout.min(Duration::from_secs(30)), None)?;
            for r in page.get("resources").and_then(Value::as_array).into_iter().flatten() {
                let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                out.push((s("uri"), s("name"), s("mimeType")));
            }
            cursor = page.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// `resources/read`: the text contents joined.
    pub fn read_resource(&self, uri: &str) -> CResult<String> {
        let res = self.request("resources/read", json!({ "uri": uri }), self.timeout, None)?;
        let texts: Vec<String> = res
            .get("contents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|c| c.get("text").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| "[binary]".into()))
            .collect();
        Ok(texts.join("\n"))
    }

    pub fn close(&self) {
        if let Some(t) = self.inner.transport.get() {
            t.close();
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An in-process server: answers on the sink synchronously.
    struct Loop {
        sink: Sink,
        sent: Arc<Mutex<Vec<Value>>>,
        reject_new: bool,
    }

    impl Transport for Loop {
        fn send(&self, msg: &Value) -> CResult<()> {
            self.sent.lock().unwrap().push(msg.clone());
            let Some(id) = msg.get("id").and_then(Value::as_u64) else { return Ok(()) };
            let method = msg["method"].as_str().unwrap_or("");
            let result = match method {
                "initialize" if self.reject_new && msg["params"]["protocolVersion"] == "2025-06-18" => {
                    Err(RpcError { code: -32602, message: "Unsupported protocol version".into() })
                }
                "initialize" => Ok(json!({
                    "protocolVersion": msg["params"]["protocolVersion"],
                    "capabilities": {"tools": {"listChanged": true}},
                    "serverInfo": {"name": "loop", "version": "1"}
                })),
                "tools/list" if msg["params"].get("cursor").is_none() => {
                    Ok(json!({"tools": [{"name": "a", "inputSchema": {"type": "object"}}], "nextCursor": "p2"}))
                }
                "tools/list" => Ok(json!({"tools": [{"name": "b", "title": "Bee", "annotations": {"readOnlyHint": true}}]})),
                "tools/call" if msg["params"]["name"] == "slow" => return Ok(()),
                "tools/call" => {
                    Ok(json!({"content": [{"type": "text", "text": "hi"}, {"type": "image", "data": "", "mimeType": "image/png"}]}))
                }
                _ => Err(RpcError { code: -32601, message: "nope".into() }),
            };
            (self.sink)(Event::Message(Incoming::Response { id, result }));
            Ok(())
        }
        fn close(&self) {}
        fn alive(&self) -> bool {
            true
        }
    }

    fn client(reject_new: bool) -> (McpClient, Arc<Mutex<Vec<Value>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s2 = sent.clone();
        let c = McpClient::new(move |sink| Ok(Box::new(Loop { sink, sent: s2, reject_new })), Duration::from_secs(2)).unwrap();
        (c, sent)
    }

    #[test]
    fn handshake_pagination_and_calls() {
        let (c, sent) = client(false);
        let info = c.initialize().unwrap();
        assert_eq!(info.protocol, "2025-06-18");
        assert!(info.tools_list_changed);
        assert!(sent.lock().unwrap().iter().any(|m| m["method"] == "notifications/initialized"));
        let tools = c.list_tools().unwrap();
        assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(tools[1].description, "Bee");
        assert_eq!(tools[1].input_schema, json!({"type": "object"}));
        let r = c.call_tool("a", &json!({}), Duration::from_secs(1), None).unwrap();
        assert_eq!(r.text(), "hi\n[image]");
    }

    #[test]
    fn falls_back_to_the_previous_protocol() {
        let (c, _) = client(true);
        assert_eq!(c.initialize().unwrap().protocol, "2025-03-26");
    }

    #[test]
    fn timeouts_and_cancellation_send_notifications_cancelled() {
        let (c, sent) = client(false);
        let err = c.call_tool("slow", &json!({}), Duration::from_millis(150), None).unwrap_err();
        assert!(matches!(err, ConnError::Timeout(_)));
        let flag = AtomicBool::new(true);
        let err = c.call_tool("slow", &json!({}), Duration::from_secs(5), Some(&flag)).unwrap_err();
        assert!(matches!(err, ConnError::Cancelled));
        let cancels: Vec<Value> = sent.lock().unwrap().iter().filter(|m| m["method"] == "notifications/cancelled").cloned().collect();
        assert_eq!(cancels.len(), 2);
        assert!(cancels[0]["params"]["requestId"].is_u64());
    }

    #[test]
    fn server_requests_are_answered_and_list_changed_is_tracked() {
        let (c, sent) = client(false);
        c.inner.on_event(Event::Message(Incoming::Request { id: json!("s1"), method: "ping".into(), params: Value::Null }));
        c.inner.on_event(Event::Message(Incoming::Request {
            id: json!("s2"),
            method: "sampling/createMessage".into(),
            params: Value::Null,
        }));
        let sent = sent.lock().unwrap().clone();
        assert_eq!(sent[0], json!({"jsonrpc": "2.0", "id": "s1", "result": {}}));
        assert_eq!(sent[1]["error"]["code"], -32601);
        assert!(!c.take_list_changed());
        c.inner.on_event(Event::Message(Incoming::Notification { method: "notifications/tools/list_changed".into(), params: Value::Null }));
        assert!(c.take_list_changed());
        assert!(!c.take_list_changed());
        c.inner.on_event(Event::Closed("exited".into()));
        assert!(!c.alive());
        assert!(c.list_tools().unwrap_err().to_string().contains("exited"));
    }
}

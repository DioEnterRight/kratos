//! The MCP session state machine: lifecycle, version negotiation, dispatch,
//! batching rules, logging and rate limits. Transport-agnostic.

use crate::completion;
use crate::logging::{LogEvent, LogLevel, TokenBucket};
use crate::prompts;
use crate::protocol::{self, ProtocolVersion, RpcError};
use crate::resources;
use crate::tools;
use crate::{DesktopBridge, SERVER_NAME, SERVER_VERSION};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::time::Instant;

/// Instructions returned from `initialize`.
pub const INSTRUCTIONS: &str = "KRATOS is a native Windows 11 assistant that controls this PC through a hardware safety gate. \
Ground coordinates with desktop_observe before desktop_act. Prefer capability_invoke (ids and operations: capabilities_list or the kratos://manual resource) \
or kratos_command for multi-step goals. Destructive actions are refused with a notice and nothing is queued: the user runs them on this PC, in the KRATOS HUD \
or with `kratos invoke ... --confirm`. MCP clients can never confirm or resume. session_stop latches the hard stop immediately. Live state: kratos://session, kratos://telemetry, \
kratos://memory/recent. Prompts: briefing, status_report, plan_task.";

/// Arc-reactor glyph served as the implementation icon (2025-11-25+).
const ICON_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'><circle cx='32' cy='32' r='30' fill='#06101f'/><circle cx='32' cy='32' r='24' fill='none' stroke='#38e1ff' stroke-width='3' stroke-dasharray='10 4'/><circle cx='32' cy='32' r='15' fill='none' stroke='#9ff3ff' stroke-width='2'/><circle cx='32' cy='32' r='7' fill='#e8fdff'/></svg>";

/// Tunables for one server session.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Items per page for `*/list` methods.
    pub page_size: usize,
    /// Tool-call token bucket `(burst, refill per second)`; `None` disables it.
    pub tool_rate: Option<(f64, f64)>,
    /// Maximum `notifications/message` per second (burst = 2x).
    pub log_rate_per_sec: f64,
    /// Minimum log level before the client calls `logging/setLevel`.
    pub default_log_level: LogLevel,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self { page_size: 50, tool_rate: Some((30.0, 15.0)), log_rate_per_sec: 20.0, default_log_level: LogLevel::Warning }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitInitialize,
    Ready,
}

/// Identity the client sent in `initialize`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientInfo {
    pub name: Option<String>,
    pub title: Option<String>,
    pub version: Option<String>,
}

/// The JSON-RPC dispatcher for one MCP session.
pub struct McpServer<B: DesktopBridge> {
    bridge: B,
    options: ServerOptions,
    phase: Phase,
    version: ProtocolVersion,
    client: ClientInfo,
    client_capabilities: Value,
    client_initialized: bool,
    log_level: LogLevel,
    outbox: VecDeque<Value>,
    tool_bucket: Option<TokenBucket>,
    log_bucket: TokenBucket,
    suppressed_logs: u64,
    /// The hard stop this message asks for is latched already.
    stop_latched: bool,
}

impl<B: DesktopBridge> McpServer<B> {
    pub fn new(bridge: B) -> Self {
        Self::with_options(bridge, ServerOptions::default())
    }

    pub fn with_options(bridge: B, options: ServerOptions) -> Self {
        let tool_bucket = options.tool_rate.map(|(burst, refill)| TokenBucket::new(burst, refill));
        let log_bucket = TokenBucket::new(options.log_rate_per_sec * 2.0, options.log_rate_per_sec);
        let log_level = options.default_log_level;
        Self {
            bridge,
            options,
            phase: Phase::AwaitInitialize,
            version: ProtocolVersion::LATEST,
            client: ClientInfo::default(),
            client_capabilities: Value::Null,
            client_initialized: false,
            log_level,
            outbox: VecDeque::new(),
            tool_bucket,
            log_bucket,
            suppressed_logs: 0,
            stop_latched: false,
        }
    }

    /// The next message is a `session_stop` that the transport has carried out:
    /// answer it without stopping again.
    pub(crate) fn already_stopped(&mut self, stopped: bool) {
        self.stop_latched = stopped;
    }

    pub fn bridge(&self) -> &B {
        &self.bridge
    }

    /// The negotiated revision (the latest until `initialize`).
    pub fn protocol_version(&self) -> &'static str {
        self.version.as_str()
    }

    pub fn negotiated(&self) -> ProtocolVersion {
        self.version
    }

    pub fn client(&self) -> &ClientInfo {
        &self.client
    }

    pub fn client_name(&self) -> Option<&str> {
        self.client.name.as_deref()
    }

    pub fn client_capabilities(&self) -> &Value {
        &self.client_capabilities
    }

    /// `initialize` has been answered.
    pub fn is_initialized(&self) -> bool {
        self.phase == Phase::Ready
    }

    /// The client sent `notifications/initialized`.
    pub fn client_ready(&self) -> bool {
        self.client_initialized
    }

    pub fn log_level(&self) -> LogLevel {
        self.log_level
    }

    /// Handles one line. Returns the response (or batch response) line; server
    /// notifications produced meanwhile wait in [`Self::drain_notifications`].
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let line = protocol::clean_line(line);
        if line.is_empty() {
            return None;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(message) => self.handle_value(message).map(|v| v.to_string()),
            Err(err) => Some(parse_error_frame(&err)),
        }
    }

    /// Like [`Self::handle_line`] but returns every frame to write, in order:
    /// queued notifications first, then the response.
    pub fn handle_line_frames(&mut self, line: &str) -> Vec<String> {
        let response = self.handle_line(line);
        let mut frames = self.drain_notifications();
        frames.extend(response);
        frames
    }

    /// Server-to-client notifications queued since the last drain.
    pub fn drain_notifications(&mut self) -> Vec<String> {
        self.outbox.drain(..).map(|v| v.to_string()).collect()
    }

    /// Handles one parsed JSON-RPC message (object or batch array).
    pub fn handle_value(&mut self, message: Value) -> Option<Value> {
        match message {
            Value::Array(items) => self.handle_batch(items),
            Value::Object(map) => self.handle_object(map, false),
            _ => Some(protocol::error_response(&Value::Null, &RpcError::invalid_request("Invalid Request: expected a JSON-RPC object"))),
        }
    }

    fn handle_batch(&mut self, items: Vec<Value>) -> Option<Value> {
        if self.phase != Phase::Ready || !self.version.supports_batching() {
            return Some(protocol::error_response(
                &Value::Null,
                &RpcError::invalid_request(format!(
                    "Invalid Request: JSON-RPC batching is not supported in MCP {} (it existed only in 2025-03-26)",
                    self.version.as_str()
                )),
            ));
        }
        if items.is_empty() {
            return Some(protocol::error_response(&Value::Null, &RpcError::invalid_request("Invalid Request: empty batch")));
        }
        let responses: Vec<Value> = items
            .into_iter()
            .filter_map(|item| match item {
                Value::Object(map) => self.handle_object(map, true),
                _ => {
                    Some(protocol::error_response(&Value::Null, &RpcError::invalid_request("Invalid Request: batch items must be objects")))
                }
            })
            .collect();
        (!responses.is_empty()).then_some(Value::Array(responses))
    }

    fn handle_object(&mut self, map: Map<String, Value>, in_batch: bool) -> Option<Value> {
        let method = map.get("method");
        let id = map.get("id");
        if method.is_none() && (map.contains_key("result") || map.contains_key("error")) {
            // A response to a server→client request. KRATOS sends none; ignore.
            tracing::debug!(target: "kratos_mcp", "ignoring a client response object");
            return None;
        }
        let Some(method) = method else {
            let reply_id = id.filter(|i| protocol::is_valid_id(i)).cloned().unwrap_or(Value::Null);
            return Some(protocol::error_response(&reply_id, &RpcError::invalid_request("Invalid Request: missing `method`")));
        };
        let Some(method) = method.as_str().map(str::to_string) else {
            let reply_id = id.filter(|i| protocol::is_valid_id(i)).cloned().unwrap_or(Value::Null);
            return Some(protocol::error_response(&reply_id, &RpcError::invalid_request("Invalid Request: `method` must be a string")));
        };
        let params = map.get("params").cloned().unwrap_or(Value::Null);

        // Notifications never receive a response — even malformed ones.
        if id.is_none() || method.starts_with("notifications/") {
            self.handle_notification(&method, &params);
            return None;
        }
        let id = id.cloned().unwrap_or(Value::Null);
        if !protocol::is_valid_id(&id) {
            return Some(protocol::error_response(
                &Value::Null,
                &RpcError::invalid_request("Invalid Request: `id` must be a string or an integer"),
            ));
        }
        if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(protocol::error_response(&id, &RpcError::invalid_request("Invalid Request: `jsonrpc` must be \"2.0\"")));
        }
        if !(params.is_object() || params.is_null()) {
            return Some(protocol::error_response(&id, &RpcError::invalid_params("Invalid params: `params` must be an object")));
        }
        let result = self.dispatch(&method, params, in_batch);
        Some(match result {
            Ok(value) => protocol::ok_response(&id, value),
            Err(err) => protocol::error_response(&id, &err),
        })
    }

    fn handle_notification(&mut self, method: &str, params: &Value) {
        match method {
            "notifications/initialized" => {
                self.client_initialized = true;
                tracing::debug!(target: "kratos_mcp", client = ?self.client.name, "client initialized");
            }
            "notifications/cancelled" => {
                // Requests are answered synchronously, so by the time a cancellation
                // is read here its request has completed; the concurrent transport
                // (`serve_stdio`) suppresses responses of still-running requests.
                tracing::debug!(target: "kratos_mcp", request = ?params.get("requestId"), reason = ?params.get("reason"), "cancellation received");
            }
            other => tracing::debug!(target: "kratos_mcp", method = other, "ignoring notification"),
        }
    }

    fn dispatch(&mut self, method: &str, params: Value, in_batch: bool) -> Result<Value, RpcError> {
        match method {
            "initialize" if in_batch => Err(RpcError::invalid_request("Invalid Request: initialize must not be part of a batch")),
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            _ if self.phase != Phase::Ready => {
                Err(RpcError::invalid_request(format!("Server not initialized: send initialize before {method}")))
            }
            "tools/list" => {
                let mut tools = tools::definitions(self.version);
                if !self.bridge.has_overlay() {
                    tools.retain(|t| t["name"] != "overlay_annotate");
                }
                self.list("tools", tools, &params)
            }
            "tools/call" => self.call_tool(&params),
            "resources/list" => self.list("resources", resources::definitions(self.version), &params),
            "resources/templates/list" => self.list("resourceTemplates", resources::templates(self.version), &params),
            "resources/read" => {
                let uri = params
                    .get("uri")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("resources/read requires a string `uri`"))?;
                let contents = resources::read(&self.bridge, uri)?;
                Ok(json!({ "contents": contents }))
            }
            "prompts/list" => self.list("prompts", prompts::definitions(self.version), &params),
            "prompts/get" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("prompts/get requires a string `name`"))?;
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(map)) => map.clone(),
                    Some(_) => return Err(RpcError::invalid_params("prompts/get `arguments` must be an object")),
                };
                prompts::get(&self.bridge, name, &args)
            }
            "completion/complete" => completion::complete(&params),
            "logging/setLevel" => {
                let raw = params.get("level").and_then(Value::as_str).unwrap_or_default();
                let level = LogLevel::parse(raw).ok_or_else(|| {
                    RpcError::invalid_params(format!("Invalid log level `{raw}`; expected one of {}", LogLevel::names().join(", ")))
                        .with_data(json!({ "level": raw, "supported": LogLevel::names() }))
                })?;
                self.log_level = level;
                Ok(json!({}))
            }
            other => Err(RpcError::method_not_found(other)),
        }
    }

    fn list(&self, key: &str, items: Vec<Value>, params: &Value) -> Result<Value, RpcError> {
        let (page, next) = protocol::paginate(key, items, params, self.options.page_size)?;
        let mut result = Map::new();
        result.insert(key.into(), Value::Array(page));
        if let Some(cursor) = next {
            result.insert("nextCursor".into(), json!(cursor));
        }
        Ok(Value::Object(result))
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let version = protocol::ProtocolVersion::negotiate(requested);
        if self.phase == Phase::Ready {
            tracing::warn!(target: "kratos_mcp", "client re-sent initialize; renegotiating");
        }
        self.version = version;
        self.client = ClientInfo {
            name: params.pointer("/clientInfo/name").and_then(Value::as_str).map(str::to_string),
            title: params.pointer("/clientInfo/title").and_then(Value::as_str).map(str::to_string),
            version: params.pointer("/clientInfo/version").and_then(Value::as_str).map(str::to_string),
        };
        self.client_capabilities = params.get("capabilities").cloned().unwrap_or(Value::Null);
        self.client_initialized = false;
        self.phase = Phase::Ready;
        tracing::info!(
            target: "kratos_mcp",
            requested = requested.unwrap_or("<none>"),
            negotiated = version.as_str(),
            client = self.client.name.as_deref().unwrap_or("<unknown>"),
            "MCP session initialized"
        );
        json!({
            "protocolVersion": version.as_str(),
            "capabilities": server_capabilities(version),
            "serverInfo": server_info(version),
            "instructions": INSTRUCTIONS,
        })
    }

    fn call_tool(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("tools/call requires a string `name`"))?
            .to_string();
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(Value::Object(map)) => Value::Object(map.clone()),
            Some(_) => return Err(RpcError::invalid_params("tools/call `arguments` must be an object")),
        };
        if tools::find(&name).is_none() {
            return Err(
                RpcError::invalid_params(format!("Unknown tool: {name}")).with_data(json!({ "tool": name, "available": tools::names() }))
            );
        }
        // the hard stop is never refused, least of all to a client that floods
        let stop = name == "session_stop";
        if let Some(bucket) = self.tool_bucket.as_mut().filter(|_| !stop) {
            if let Err(wait) = bucket.try_take(Instant::now()) {
                let retry_ms = if wait == std::time::Duration::MAX {
                    u64::MAX
                } else {
                    (wait.as_millis().min(u128::from(u64::MAX)) as u64).saturating_add(1)
                };
                self.log(LogEvent::new(
                    LogLevel::Notice,
                    "kratos.tools",
                    json!({ "tool": name, "message": "rate limited", "retry_after_ms": retry_ms }),
                ));
                let message = if retry_ms == u64::MAX {
                    "Rate limit: tool calls are exhausted for this session.".to_string()
                } else {
                    format!("Rate limit: too many tool calls. Retry in {retry_ms} ms.")
                };
                return Ok(tools::ToolResult::error(message).to_value(self.version));
            }
        }
        let latched = std::mem::take(&mut self.stop_latched);
        let result = if stop && latched { tools::stopped() } else { tools::call(&self.bridge, &name, arguments)? };
        for event in result.logs.clone() {
            self.log(event);
        }
        Ok(result.to_value(self.version))
    }

    /// Queues a `notifications/message` when the session is initialized and the
    /// event meets the client's level; always mirrors into `tracing`.
    pub fn log(&mut self, event: LogEvent) {
        event.trace();
        if self.phase != Phase::Ready || event.level < self.log_level {
            return;
        }
        if self.log_bucket.try_take(Instant::now()).is_err() {
            self.suppressed_logs += 1;
            return;
        }
        let mut data = event.data;
        if self.suppressed_logs > 0 {
            if let Value::Object(map) = &mut data {
                map.insert("suppressed_before".into(), json!(self.suppressed_logs));
            }
            self.suppressed_logs = 0;
        }
        self.outbox.push_back(protocol::notification(
            "notifications/message",
            json!({ "level": event.level.as_str(), "logger": event.logger, "data": data }),
        ));
    }
}

/// Error frame for a line that exceeded the transport cap.
pub fn oversized_frame(bytes: usize) -> String {
    protocol::error_response(
        &Value::Null,
        &RpcError::invalid_request(format!("Request too large: {bytes} bytes exceeds the {} byte frame limit", crate::MAX_FRAME_BYTES)),
    )
    .to_string()
}

/// Error frame for a line that was not UTF-8.
pub fn invalid_utf8_frame() -> String {
    protocol::error_response(&Value::Null, &RpcError::new(protocol::PARSE_ERROR, "Parse error: request is not valid UTF-8")).to_string()
}

/// Error frame for a line that was not JSON.
pub fn parse_error_frame(err: &serde_json::Error) -> String {
    protocol::error_response(&Value::Null, &RpcError::new(protocol::PARSE_ERROR, format!("Parse error: {err}"))).to_string()
}

/// `ServerCapabilities` for a revision.
pub fn server_capabilities(version: ProtocolVersion) -> Value {
    let mut caps = Map::new();
    caps.insert("tools".into(), json!({ "listChanged": false }));
    caps.insert("resources".into(), json!({ "subscribe": false, "listChanged": false }));
    caps.insert("prompts".into(), json!({ "listChanged": false }));
    caps.insert("logging".into(), json!({}));
    if version.has_annotations() {
        caps.insert("completions".into(), json!({}));
    }
    Value::Object(caps)
}

/// `Implementation` for a revision.
pub fn server_info(version: ProtocolVersion) -> Value {
    let mut info = Map::new();
    info.insert("name".into(), json!(SERVER_NAME));
    if version.has_structured_output() {
        info.insert("title".into(), json!("KRATOS"));
    }
    info.insert("version".into(), json!(SERVER_VERSION));
    if version.has_icons() {
        info.insert(
            "description".into(),
            json!("Native Windows 11 desktop assistant: 53 capabilities, Cerebro memory and a hardware safety gate."),
        );
        info.insert("websiteUrl".into(), json!("https://github.com/DioEnterRight/kratos"));
        let data = base64::engine::general_purpose::STANDARD.encode(ICON_SVG);
        info.insert(
            "icons".into(),
            json!([{ "src": format!("data:image/svg+xml;base64,{data}"), "mimeType": "image/svg+xml", "sizes": ["any"] }]),
        );
    }
    Value::Object(info)
}

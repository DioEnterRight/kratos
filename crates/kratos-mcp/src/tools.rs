//! MCP tools: definitions (schemas, titles, annotations) and dispatch onto the
//! [`DesktopBridge`]. Input problems are tool-execution errors (`isError`), so
//! models can self-correct; only unknown tools are protocol errors.

use crate::completion::rank;
use crate::logging::{LogEvent, LogLevel};
use crate::protocol::{ProtocolVersion, RpcError};
use crate::schema;
use crate::DesktopBridge;
use base64::Engine as _;
use kratos_actions::registry::{self, CapabilityGroup, SetupState};
use kratos_core::{Action, ConfirmView, OverlayShape};
use serde_json::{json, Map, Value};
use std::time::Instant;

/// Why `session_resume` never succeeds from MCP.
pub const RESUME_REFUSAL: &str = "A hard stop can only be cleared on this PC: press Resume in KRATOS, or type resume there. MCP clients can stop KRATOS but can never resume it or confirm actions.";

/// Behaviour hints (`ToolAnnotations`). All four are always stated explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hints {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
}

const READ_ONLY: Hints = Hints { read_only: true, destructive: false, idempotent: true, open_world: false };

/// One tool definition.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input: Value,
    pub output: Option<Value>,
    pub hints: Hints,
}

impl ToolSpec {
    /// The `Tool` object as the negotiated protocol revision defines it.
    pub fn to_value(&self, version: ProtocolVersion) -> Value {
        let mut tool = Map::new();
        tool.insert("name".into(), json!(self.name));
        if version.has_structured_output() {
            tool.insert("title".into(), json!(self.title));
        }
        tool.insert("description".into(), json!(self.description));
        tool.insert("inputSchema".into(), self.input.clone());
        if version.has_structured_output() {
            if let Some(output) = &self.output {
                tool.insert("outputSchema".into(), output.clone());
            }
        }
        if version.has_annotations() {
            let mut annotations = Map::new();
            if version.has_structured_output() {
                annotations.insert("title".into(), json!(self.title));
            }
            annotations.insert("readOnlyHint".into(), json!(self.hints.read_only));
            annotations.insert("destructiveHint".into(), json!(self.hints.destructive));
            annotations.insert("idempotentHint".into(), json!(self.hints.idempotent));
            annotations.insert("openWorldHint".into(), json!(self.hints.open_world));
            tool.insert("annotations".into(), Value::Object(annotations));
        }
        Value::Object(tool)
    }
}

fn no_params() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn group_names() -> Vec<Value> {
    CapabilityGroup::ALL.iter().map(|g| serde_json::to_value(g).unwrap_or(Value::Null)).collect()
}

fn setup_names() -> Vec<Value> {
    [SetupState::Local, SetupState::NeedsSetup, SetupState::Hardware]
        .iter()
        .map(|s| serde_json::to_value(s).unwrap_or(Value::Null))
        .collect()
}

/// Every `Action` tag (`kratos_core::Action`, serde `type`).
pub const ACTION_TYPES: [&str; 24] = [
    "move",
    "click",
    "double_click",
    "button_down",
    "button_up",
    "scroll",
    "drag",
    "type",
    "key",
    "hotkey",
    "wait",
    "focus_window",
    "minimize_window",
    "maximize_window",
    "close_window",
    "tile_window",
    "open_app",
    "shell",
    "clipboard_write",
    "clipboard_read",
    "file_delete",
    "file_move",
    "media",
    "capability",
];

/// Action tags `desktop_act` accepts: raw input only. `capability` is excluded
/// because a client-built `Action::Capability` carries its own `summary`, which
/// would become confirmation-card text (security finding C4); capabilities go
/// through `capability_invoke`, whose card text the engine writes itself.
pub fn desktop_act_types() -> Vec<&'static str> {
    ACTION_TYPES.iter().copied().filter(|t| *t != "capability").collect()
}

fn action_schema() -> Value {
    json!({
        "type": "object",
        "description": "One action, tagged by `type`. Fields per type: move/click/double_click {x, y, button?}; button_down/button_up {button?}; scroll {x, y, dx, dy}; drag {from_x, from_y, to_x, to_y, button?, duration_ms?}; type {text}; key {key}; hotkey {keys:[...]}; wait {ms}; focus_window/minimize_window/maximize_window/close_window {title}; tile_window {title, zone?}; open_app {app, args?:[...]}; shell {command, cwd?}; clipboard_write {text}; clipboard_read {}; file_delete {path, permanent?}; file_move {from, to}; media {action}. Capabilities are not accepted here: use capability_invoke. Coordinates are virtual-desktop pixels from desktop_observe.",
        "properties": {
            "type": { "type": "string", "enum": desktop_act_types() },
            "x": { "type": "integer" },
            "y": { "type": "integer" },
            "button": { "type": "string", "enum": ["left", "right", "middle"] },
            "dx": { "type": "integer" },
            "dy": { "type": "integer" },
            "from_x": { "type": "integer" },
            "from_y": { "type": "integer" },
            "to_x": { "type": "integer" },
            "to_y": { "type": "integer" },
            "duration_ms": { "type": "integer", "minimum": 0, "maximum": 10000 },
            "text": { "type": "string" },
            "key": { "type": "string", "description": "Named key, e.g. enter, tab, esc, f5, a" },
            "keys": { "type": "array", "items": { "type": "string" }, "description": "Chord, e.g. [\"ctrl\", \"shift\", \"t\"]" },
            "ms": { "type": "integer", "minimum": 0, "maximum": 60000 },
            "title": { "type": "string", "description": "Window title substring, or \"active\"" },
            "zone": { "type": "string", "enum": ["left", "right", "top", "bottom", "center", "top_left", "top_right", "bottom_left", "bottom_right"] },
            "app": { "type": "string" },
            "args": { "type": "array", "items": { "type": "string" }, "description": "open_app: argument strings" },
            "command": { "type": "string" },
            "cwd": { "type": "string" },
            "path": { "type": "string" },
            "permanent": { "type": "boolean" },
            "from": { "type": "string" },
            "to": { "type": "string" },
            "action": { "type": "string", "enum": ["play_pause", "next", "previous", "stop", "volume_up", "volume_down", "mute"] }
        },
        "required": ["type"]
    })
}

fn confirm_view_schema() -> Value {
    json!({
        "type": ["object", "null"],
        "properties": {
            "id": { "type": "string" },
            "summary": { "type": "string" },
            "reason": { "type": "string" }
        }
    })
}

/// Every tool, in the order clients display them.
pub fn catalog() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "desktop_observe",
            title: "Observe desktop",
            description: "Capture a monitor with the KRATOS HUD excluded and return its geometry, cursor, active window and a PNG screenshot. Call this before desktop_act so coordinates come from real pixels.",
            input: json!({
                "type": "object",
                "properties": { "monitor": { "type": "integer", "minimum": 0, "maximum": 16, "default": 0, "description": "Monitor index (0 = primary)" } },
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "revision": { "type": "integer" },
                    "monitor_index": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "scale_factor": { "type": "number" },
                    "cursor": { "type": "array", "items": { "type": "integer" }, "minItems": 2, "maxItems": 2 },
                    "active_window": { "type": ["object", "null"] },
                    "monitors": { "type": "array", "items": { "type": "object" } },
                    "captured_ms": { "type": "number" },
                    "origin": { "type": "array", "items": { "type": "integer" }, "minItems": 2, "maxItems": 2, "description": "Virtual-desktop position of the frame's top-left pixel" }
                },
                "required": ["revision", "monitor_index", "width", "height", "cursor"]
            })),
            hints: READ_ONLY,
        },
        ToolSpec {
            name: "desktop_act",
            title: "Act on desktop",
            description: "Run one desktop action: pointer, typing, keys, scroll, drag, window control, app launch, shell, clipboard, files or media. Destructive actions are never executed from MCP: they are refused with a notice, nothing is queued, and the user runs them on this PC.",
            input: json!({
                "type": "object",
                "properties": { "action": action_schema() },
                "required": ["action"],
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "summary": { "type": "string" },
                    "elapsed_ms": { "type": "number" },
                    "revision": { "type": "integer" },
                    "pending_confirmation": confirm_view_schema()
                },
                "required": ["ok", "summary"]
            })),
            hints: Hints { read_only: false, destructive: true, idempotent: false, open_world: true },
        },
        ToolSpec {
            name: "overlay_annotate",
            title: "Annotate overlay",
            description: "Draw box, circle or arrow annotations (with optional labels), hand-drawn underlines, marker highlights, handwritten text or freehand strokes, in any colour, on the click-through overlay. An empty list or a `clear` shape erases it. Refused when no KRATOS HUD is attached to this server.",
            input: json!({
                "type": "object",
                "properties": {
                    "shapes": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "properties": {
                                "shape": { "type": "string", "enum": ["box", "circle", "arrow", "underline", "highlight", "text", "stroke", "clear"] },
                                "x": { "type": "integer" },
                                "y": { "type": "integer" },
                                "width": { "type": "integer" },
                                "height": { "type": "integer" },
                                "radius": { "type": "integer" },
                                "from_x": { "type": "integer" },
                                "from_y": { "type": "integer" },
                                "to_x": { "type": "integer" },
                                "to_y": { "type": "integer" },
                                "ry": { "type": "integer" },
                                "points": { "type": "array", "maxItems": 2000, "items": { "type": "array", "items": { "type": "integer" }, "minItems": 2, "maxItems": 2 } },
                                "text": { "type": "string", "maxLength": 120 },
                                "size": { "type": "number" },
                                "color": { "type": "string", "maxLength": 24 },
                                "label": { "type": "string", "maxLength": 120 }
                            },
                            "required": ["shape"]
                        }
                    }
                },
                "required": ["shapes"],
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": { "shapes": { "type": "integer" }, "cleared": { "type": "boolean" } },
                "required": ["shapes", "cleared"]
            })),
            hints: Hints { read_only: false, destructive: false, idempotent: true, open_world: false },
        },
        ToolSpec {
            name: "session_status",
            title: "Session status",
            description: "Return the KRATOS safety mode, revision, brain engine/model, capability count and memory size.",
            input: no_params(),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["idle", "running", "paused_physical", "awaiting_confirmation", "stopped"] },
                    "revision": { "type": "integer" },
                    "pending_confirmation": confirm_view_schema(),
                    "capabilities": { "type": "integer" },
                    "engine": { "type": "string" },
                    "model": { "type": "string" },
                    "memory_entries": { "type": "integer" }
                },
                "required": ["mode", "revision"]
            })),
            hints: READ_ONLY,
        },
        ToolSpec {
            name: "session_resume",
            title: "Request resume",
            description: "Ask whether a latched hard stop can be cleared from here. It cannot: only the user can resume, locally in the KRATOS HUD. Always returns resumed=false with the reason.",
            input: no_params(),
            output: Some(json!({
                "type": "object",
                "properties": { "resumed": { "type": "boolean", "const": false }, "reason": { "type": "string" } },
                "required": ["resumed", "reason"]
            })),
            hints: READ_ONLY,
        },
        ToolSpec {
            name: "session_stop",
            title: "Hard stop",
            description: "Latch the KRATOS hard stop immediately (same as Esc Esc on the keyboard). Every desktop action is refused until the user resumes locally in the HUD.",
            input: no_params(),
            output: Some(json!({
                "type": "object",
                "properties": { "stopped": { "type": "boolean" } },
                "required": ["stopped"]
            })),
            hints: Hints { read_only: false, destructive: false, idempotent: true, open_world: false },
        },
        ToolSpec {
            name: "system_snapshot",
            title: "System telemetry",
            description: "Return CPU (total and per core), memory, swap, disk, process count, uptime and network throughput for this PC.",
            input: no_params(),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "cpu_percent": { "type": "number" },
                    "memory_used_mb": { "type": "integer" },
                    "memory_total_mb": { "type": "integer" },
                    "swap_used_mb": { "type": "integer" },
                    "process_count": { "type": "integer" },
                    "uptime_secs": { "type": "integer" },
                    "download_kbps": { "type": "number" },
                    "upload_kbps": { "type": "number" },
                    "cpu_cores": { "type": "array", "items": { "type": "number" } },
                    "disk_used_gb": { "type": "number" },
                    "disk_total_gb": { "type": "number" }
                }
            })),
            hints: READ_ONLY,
        },
        ToolSpec {
            name: "memory_remember",
            title: "Remember",
            description: "Store a durable fact, preference or note in Cerebro memory (SQLite FTS5 + vectors + entity graph).",
            input: json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "minLength": 1, "maxLength": 20000 },
                    "kind": { "type": "string", "maxLength": 40, "description": "note, preference, project, person, event, fact, ..." },
                    "importance": { "type": "number", "minimum": 0, "maximum": 1, "default": 0.5 }
                },
                "required": ["content"],
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": { "id": { "type": "integer" } },
                "required": ["id"]
            })),
            hints: Hints { read_only: false, destructive: false, idempotent: false, open_world: false },
        },
        ToolSpec {
            name: "memory_search",
            title: "Recall",
            description: "Search Cerebro memory (full-text + semantic vectors + entity graph) and return ranked hits.",
            input: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "maxLength": 2000 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 25, "default": 6 }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": { "hits": { "type": "array" } }
            })),
            hints: READ_ONLY,
        },
        ToolSpec {
            name: "capabilities_list",
            title: "List capabilities",
            description: "List the 53 native KRATOS capabilities with group, setup state and operations (`usage`). Optional filters narrow the list.",
            input: json!({
                "type": "object",
                "properties": {
                    "group": { "type": "string", "enum": group_names() },
                    "setup": { "type": "string", "enum": setup_names() },
                    "query": { "type": "string", "maxLength": 200, "description": "Substring matched against id, name, summary and triggers" }
                },
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "count": { "type": "integer" },
                    "capabilities": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "name": { "type": "string" },
                                "group": { "type": "string" },
                                "group_label": { "type": "string" },
                                "summary": { "type": "string" },
                                "setup": { "type": "string" },
                                "usage": { "type": "string" },
                                "triggers": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["id", "name", "group", "summary", "setup", "usage"]
                        }
                    }
                },
                "required": ["count", "capabilities"]
            })),
            hints: READ_ONLY,
        },
        ToolSpec {
            name: "capability_invoke",
            title: "Invoke capability",
            description: "Run one of the 53 native capabilities (ids and operations: capabilities_list or the kratos://manual resource). Destructive operations are refused with a notice, nothing is queued, and the user runs them on this PC.",
            input: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "enum": registry::ids() },
                    "args": { "type": "object", "description": "Operation and arguments, e.g. {\"op\":\"open\",\"app\":\"spotify\"}" }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "summary": { "type": "string" },
                    "data": {},
                    "needs_confirmation": { "type": "boolean" }
                },
                "required": ["ok", "summary", "needs_confirmation"]
            })),
            hints: Hints { read_only: false, destructive: true, idempotent: false, open_world: true },
        },
        ToolSpec {
            name: "kratos_command",
            title: "Command KRATOS",
            description: "Give KRATOS a natural-language directive; it plans, runs capabilities itself (destructive steps are refused with a notice and left to the user) and replies with what it did.",
            input: json!({
                "type": "object",
                "properties": { "text": { "type": "string", "minLength": 1, "maxLength": 4000 } },
                "required": ["text"],
                "additionalProperties": false
            }),
            output: Some(json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "reply": {},
                    "provider": { "type": "string" },
                    "actions": { "type": "array" },
                    "halted": { "type": "boolean" },
                    "elapsed_ms": { "type": "number" }
                }
            })),
            hints: Hints { read_only: false, destructive: true, idempotent: false, open_world: true },
        },
    ]
}

/// Tool names in catalog order.
pub fn names() -> Vec<&'static str> {
    catalog().iter().map(|t| t.name).collect()
}

pub fn find(name: &str) -> Option<ToolSpec> {
    catalog().into_iter().find(|t| t.name == name)
}

/// `tools/list` entries for a protocol revision.
pub fn definitions(version: ProtocolVersion) -> Vec<Value> {
    catalog().iter().map(|t| t.to_value(version)).collect()
}

/// A tool result before protocol shaping.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub structured: Option<Value>,
    pub is_error: bool,
    pub logs: Vec<LogEvent>,
}

impl ToolResult {
    /// Structured result; the first text block is its serialized JSON.
    pub fn structured(value: Value) -> Self {
        let text = serde_json::to_string(&value).unwrap_or_default();
        Self { content: vec![json!({ "type": "text", "text": text })], structured: Some(value), is_error: false, logs: Vec::new() }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self { content: vec![json!({ "type": "text", "text": message.into() })], structured: None, is_error: true, logs: Vec::new() }
    }

    pub fn with_note(mut self, text: impl Into<String>) -> Self {
        self.content.push(json!({ "type": "text", "text": text.into() }));
        self
    }

    pub fn with_block(mut self, block: Value) -> Self {
        self.content.push(block);
        self
    }

    pub fn log(mut self, event: LogEvent) -> Self {
        self.logs.push(event);
        self
    }

    /// `CallToolResult` for the negotiated revision (structuredContent is 2025-06-18+).
    pub fn to_value(&self, version: ProtocolVersion) -> Value {
        let mut result = Map::new();
        result.insert("content".into(), Value::Array(self.content.clone()));
        if version.has_structured_output() {
            if let Some(structured) = &self.structured {
                result.insert("structuredContent".into(), structured.clone());
            }
        }
        result.insert("isError".into(), json!(self.is_error));
        Value::Object(result)
    }
}

/// `structuredContent` must be an object: wrap anything else under `key`.
fn object_or_wrap(value: Value, key: &str) -> Value {
    if value.is_object() {
        return value;
    }
    let mut map = Map::new();
    map.insert(key.to_string(), value);
    Value::Object(map)
}

fn held_note(view: &ConfirmView) -> String {
    format!(
        "Held for local confirmation in the KRATOS HUD: {} ({}). Nothing has run yet. The user must confirm on this PC; MCP clients cannot confirm. Poll session_status to see when it clears.",
        view.summary, view.reason
    )
}

/// The answer to a `session_stop` that is latched.
pub(crate) fn stopped() -> ToolResult {
    ToolResult::structured(json!({ "stopped": true })).log(LogEvent::new(
        LogLevel::Warning,
        "kratos.safety",
        json!({ "tool": "session_stop", "message": "hard stop latched by the MCP client" }),
    ))
}

/// Said for a `capability` action, by its tag or as a parsed action.
const NO_CAPABILITY_ACTION: &str = "\"capability\" is no raw input action; call capability_invoke for capabilities (the engine writes their confirmation text, never the client)";

fn invalid(tool: &str, message: impl std::fmt::Display) -> ToolResult {
    let message = message.to_string();
    ToolResult::error(format!("Invalid arguments for {tool}: {message}")).log(LogEvent::new(
        LogLevel::Warning,
        "kratos.tools",
        json!({ "tool": tool, "error": message }),
    ))
}

/// Structural repairs before coercion: legacy `desktop_act` calls that send the
/// action itself as the arguments, and `capability_invoke` calls that put the
/// operation next to `id` instead of inside `args`.
fn normalize(tool: &str, args: Value) -> Value {
    let mut args = match args {
        Value::Object(map) => map,
        other => return other,
    };
    match tool {
        "desktop_act" if !args.contains_key("action") && args.contains_key("type") => {
            return json!({ "action": Value::Object(args) });
        }
        "capability_invoke" => {
            let stray: Vec<String> = args.keys().filter(|k| *k != "id" && *k != "args").cloned().collect();
            if !stray.is_empty() && args.get("args").is_none_or(Value::is_object) {
                let mut inner = match args.remove("args") {
                    Some(Value::Object(map)) => map,
                    _ => Map::new(),
                };
                for key in stray {
                    if let Some(v) = args.remove(&key) {
                        inner.entry(key).or_insert(v);
                    }
                }
                args.insert("args".into(), Value::Object(inner));
            }
        }
        _ => {}
    }
    Value::Object(args)
}

/// Gentle clamps applied after coercion (out-of-range sizes are not worth an error).
fn clamp(tool: &str, args: &mut Value) {
    match tool {
        "memory_search" => {
            if let Some(limit) = args.get("limit").and_then(Value::as_i64) {
                args["limit"] = json!(limit.clamp(1, 25));
            }
        }
        "memory_remember" => {
            if let Some(importance) = args.get("importance").and_then(Value::as_f64) {
                args["importance"] = json!(importance.clamp(0.0, 1.0));
            }
        }
        _ => {}
    }
}

fn action_kind(action: &Action) -> String {
    serde_json::to_value(action)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "action".into())
}

/// Run a tool. `Err` only for protocol errors (unknown tool).
pub fn call<B: DesktopBridge + ?Sized>(bridge: &B, name: &str, arguments: Value) -> Result<ToolResult, RpcError> {
    let Some(spec) = find(name) else {
        return Err(RpcError::invalid_params(format!("Unknown tool: {name}")).with_data(json!({ "tool": name, "available": names() })));
    };
    let mut args = normalize(name, arguments);
    schema::coerce(&spec.input, &mut args);
    clamp(name, &mut args);
    if name == "capability_invoke" {
        if let Some(id) = args.get("id").and_then(Value::as_str) {
            if registry::find(id).is_none() {
                let closest = rank(registry::ids(), id);
                let hint = if closest.is_empty() {
                    String::new()
                } else {
                    format!(" Closest: {}.", closest.iter().take(5).cloned().collect::<Vec<_>>().join(", "))
                };
                return Ok(invalid(name, format!("unknown capability `{id}`.{hint} Call capabilities_list for all 53 ids.")));
            }
        }
    }
    if name == "desktop_act" && args["action"]["type"] == "capability" {
        return Ok(invalid(name, NO_CAPABILITY_ACTION));
    }
    if let Err(message) = schema::validate(&spec.input, &args) {
        return Ok(invalid(name, message));
    }
    let started = Instant::now();
    let result = match run(bridge, name, &args) {
        Ok(result) => result,
        Err(err) => ToolResult::error(format!("tool error: {err}")),
    };
    let elapsed_ms = (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    let level = if result.is_error { LogLevel::Error } else { LogLevel::Info };
    let mut data = json!({ "tool": name, "ok": !result.is_error, "elapsed_ms": elapsed_ms });
    if result.is_error {
        if let Some(text) = result.content.first().and_then(|c| c.get("text")).and_then(Value::as_str) {
            data["error"] = json!(kratos_actions::truncate(text, 300));
        }
    }
    Ok(result.log(LogEvent::new(level, "kratos.tools", data)))
}

fn run<B: DesktopBridge + ?Sized>(bridge: &B, name: &str, args: &Value) -> kratos_core::Result<ToolResult> {
    Ok(match name {
        "desktop_observe" => {
            let monitor = args.get("monitor").and_then(Value::as_u64).unwrap_or(0) as usize;
            let obs = bridge.observe(monitor)?;
            let summary = serde_json::to_value(&obs)?;
            let mut result = ToolResult::structured(summary);
            if !obs.png.is_empty() {
                let data = base64::engine::general_purpose::STANDARD.encode(&obs.png);
                result = result.with_block(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
            }
            result
        }
        "desktop_act" => {
            let action: Action = match serde_json::from_value(args.get("action").cloned().unwrap_or(Value::Null)) {
                Ok(action) => action,
                Err(err) => return Ok(invalid(name, format!("action: {err}"))),
            };
            if matches!(action, Action::Capability { .. }) {
                return Ok(invalid(name, NO_CAPABILITY_ACTION));
            }
            let kind = action_kind(&action);
            let outcome = bridge.act(action)?;
            let pending = outcome.pending_confirmation.clone();
            let mut result = ToolResult::structured(serde_json::to_value(&outcome)?);
            result.is_error = !outcome.ok && pending.is_none();
            if let Some(view) = pending {
                result = result.with_note(held_note(&view)).log(LogEvent::new(
                    LogLevel::Warning,
                    "kratos.safety",
                    json!({ "tool": name, "action": kind, "message": "held for local confirmation in the KRATOS HUD", "confirmation": view }),
                ));
            }
            result
        }
        "overlay_annotate" => {
            let shapes: Vec<OverlayShape> = match serde_json::from_value(args.get("shapes").cloned().unwrap_or_else(|| json!([]))) {
                Ok(shapes) => shapes,
                Err(err) => return Ok(invalid(name, format!("shapes: {err}"))),
            };
            let count = shapes.len();
            let cleared = count == 0 || shapes.iter().any(|s| matches!(s, OverlayShape::Clear));
            bridge.annotate(shapes)?;
            ToolResult::structured(json!({ "shapes": count, "cleared": cleared }))
        }
        "session_status" => ToolResult::structured(serde_json::to_value(bridge.status()?)?),
        "session_resume" => ToolResult::structured(json!({ "resumed": false, "reason": RESUME_REFUSAL })).log(LogEvent::new(
            LogLevel::Notice,
            "kratos.safety",
            json!({ "tool": name, "message": "remote resume refused; the user resumes locally in the HUD" }),
        )),
        "session_stop" => {
            bridge.stop()?;
            stopped()
        }
        "system_snapshot" => ToolResult::structured(object_or_wrap(bridge.system("snapshot", json!({}))?, "snapshot")),
        "memory_remember" => {
            let content = args.get("content").and_then(Value::as_str).unwrap_or_default();
            let kind = args.get("kind").and_then(Value::as_str).filter(|k| !k.trim().is_empty()).unwrap_or("note");
            let importance = args.get("importance").and_then(Value::as_f64).unwrap_or(0.5) as f32;
            let id = bridge.memory_remember(content, kind, importance)?;
            ToolResult::structured(json!({ "id": id }))
        }
        "memory_search" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or_default();
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(6) as usize;
            ToolResult::structured(object_or_wrap(bridge.memory_search(query, limit)?, "hits"))
        }
        "capabilities_list" => {
            let list = capability_list(
                args.get("group").and_then(Value::as_str),
                args.get("setup").and_then(Value::as_str),
                args.get("query").and_then(Value::as_str),
            );
            ToolResult::structured(json!({ "count": list.len(), "capabilities": list }))
        }
        "capability_invoke" => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
            let cap_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
            let op = cap_args.get("op").and_then(Value::as_str).unwrap_or_default().to_string();
            let outcome = bridge.capability(id, cap_args)?;
            let mut result = ToolResult::structured(serde_json::to_value(&outcome)?);
            result.is_error = !outcome.ok && !outcome.needs_confirmation;
            if outcome.needs_confirmation {
                let view: ConfirmView = serde_json::from_value(outcome.data.clone()).unwrap_or(ConfirmView {
                    id: String::new(),
                    summary: outcome.summary.clone(),
                    reason: "destructive operation".into(),
                });
                result = result.with_note(held_note(&view)).log(LogEvent::new(
                    LogLevel::Warning,
                    "kratos.safety",
                    json!({ "tool": name, "capability": id, "op": op, "message": "held for local confirmation in the KRATOS HUD", "confirmation": view }),
                ));
            }
            result
        }
        "kratos_command" => {
            let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
            ToolResult::structured(object_or_wrap(bridge.command(text)?, "reply"))
        }
        other => ToolResult::error(format!("tool {other} is declared but has no handler")),
    })
}

/// Capability registry rows, optionally filtered.
pub fn capability_list(group: Option<&str>, setup: Option<&str>, query: Option<&str>) -> Vec<Value> {
    let query = query.map(|q| q.trim().to_ascii_lowercase()).filter(|q| !q.is_empty());
    registry::CAPABILITIES
        .iter()
        .filter(|c| group.is_none_or(|g| serde_json::to_value(c.group).ok().and_then(|v| v.as_str().map(|s| s == g)).unwrap_or(false)))
        .filter(|c| setup.is_none_or(|s| serde_json::to_value(c.setup).ok().and_then(|v| v.as_str().map(|x| x == s)).unwrap_or(false)))
        .filter(|c| {
            query.as_ref().is_none_or(|q| {
                c.id.contains(q.as_str())
                    || c.name.to_ascii_lowercase().contains(q.as_str())
                    || c.summary.to_ascii_lowercase().contains(q.as_str())
                    || c.triggers.iter().any(|t| t.to_ascii_lowercase().contains(q.as_str()))
            })
        })
        .map(capability_value)
        .collect()
}

/// One registry row as JSON.
pub fn capability_value(c: &registry::Capability) -> Value {
    json!({
        "id": c.id,
        "name": c.name,
        "group": c.group,
        "group_label": c.group.label(),
        "summary": c.summary,
        "setup": c.setup,
        "usage": c.usage,
        "triggers": c.triggers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_names_are_unique_and_spec_compliant() {
        let names = names();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
        for name in names {
            assert!(!name.is_empty() && name.len() <= 128);
            assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'), "{name}");
        }
    }

    #[test]
    fn every_input_schema_is_an_object_schema() {
        for tool in catalog() {
            assert_eq!(tool.input["type"], "object", "{}", tool.name);
            if let Some(output) = &tool.output {
                assert_eq!(output["type"], "object", "{}", tool.name);
            }
        }
    }

    #[test]
    fn version_gating_strips_newer_fields() {
        let old = definitions(ProtocolVersion::V2024_11_05);
        assert!(old.iter().all(|t| t.get("title").is_none() && t.get("annotations").is_none() && t.get("outputSchema").is_none()));
        let mid = definitions(ProtocolVersion::V2025_03_26);
        assert!(mid.iter().all(|t| t.get("annotations").is_some() && t.get("outputSchema").is_none()));
        let new = definitions(ProtocolVersion::V2025_11_25);
        assert!(new.iter().all(|t| t.get("title").is_some()));
    }

    #[test]
    fn normalize_wraps_legacy_actions_and_stray_capability_args() {
        let v = normalize("desktop_act", json!({ "type": "click", "x": 1, "y": 2 }));
        assert_eq!(v["action"]["type"], "click");
        let v = normalize("capability_invoke", json!({ "id": "open_app", "op": "open", "app": "spotify" }));
        assert_eq!(v, json!({ "id": "open_app", "args": { "op": "open", "app": "spotify" } }));
        let v = normalize("capability_invoke", json!({ "id": "open_app", "args": { "op": "list" }, "query": "sp" }));
        assert_eq!(v["args"], json!({ "op": "list", "query": "sp" }));
    }

    #[test]
    fn action_type_enum_matches_every_action_variant() {
        use kratos_core::{Button, MediaAction, TileZone};
        let samples = [
            Action::Move { x: 0, y: 0 },
            Action::Click { x: 0, y: 0, button: Button::Left },
            Action::DoubleClick { x: 0, y: 0, button: Button::Left },
            Action::ButtonDown { button: Button::Left },
            Action::ButtonUp { button: Button::Left },
            Action::Scroll { x: 0, y: 0, dx: 0, dy: 1 },
            Action::Drag { from_x: 0, from_y: 0, to_x: 1, to_y: 1, button: Button::Left, duration_ms: 120 },
            Action::Type { text: "a".into() },
            Action::Key { key: "enter".into() },
            Action::Hotkey { keys: vec!["ctrl".into(), "c".into()] },
            Action::Wait { ms: 1 },
            Action::FocusWindow { title: "a".into() },
            Action::MinimizeWindow { title: "a".into() },
            Action::MaximizeWindow { title: "a".into() },
            Action::CloseWindow { title: "a".into() },
            Action::TileWindow { title: "a".into(), zone: TileZone::Left },
            Action::OpenApp { app: "a".into(), args: Vec::new() },
            Action::Shell { command: "dir".into(), cwd: None },
            Action::ClipboardWrite { text: "a".into() },
            Action::ClipboardRead,
            Action::FileDelete { path: "a".into(), permanent: false },
            Action::FileMove { from: "a".into(), to: "b".into() },
            Action::Media { action: MediaAction::Mute },
            Action::Capability { id: "open_app".into(), args: json!({}), summary: String::new() },
        ];
        let mut tags: Vec<String> = samples.iter().map(action_kind).collect();
        let mut expected: Vec<String> = ACTION_TYPES.iter().map(|s| s.to_string()).collect();
        tags.sort();
        expected.sort();
        assert_eq!(tags, expected);
    }

    #[test]
    fn capability_filters_work() {
        assert_eq!(capability_list(None, None, None).len(), 53);
        let desktop = capability_list(Some("desktop"), None, None);
        assert!(!desktop.is_empty() && desktop.iter().all(|c| c["group"] == "desktop"));
        let clip = capability_list(None, None, Some("CLIPBOARD"));
        assert!(clip.iter().any(|c| c["id"] == "clipboard_control"));
        let hw = capability_list(None, Some("hardware"), None);
        assert!(hw.iter().all(|c| c["setup"] == "hardware"));
    }

    #[test]
    fn desktop_act_never_advertises_or_accepts_capabilities() {
        let types = desktop_act_types();
        assert_eq!(types.len(), ACTION_TYPES.len() - 1);
        assert!(!types.contains(&"capability"));
        let action = action_schema();
        let advertised = action["properties"]["type"]["enum"].as_array().expect("enum");
        assert!(advertised.iter().all(|t| t != "capability"));
        for leftover in ["id", "summary"] {
            assert!(action["properties"].get(leftover).is_none(), "{leftover}");
        }
        let object = json!({ "type": "open_app", "app": "notepad", "args": { "op": "open" } });
        assert!(schema::validate(&action, &object).unwrap_err().contains("must be array"));
    }

    #[test]
    fn no_description_promises_a_card_that_never_appears() {
        for tool in catalog() {
            assert!(!tool.description.contains("confirms locally") && !tool.description.contains("needs_confirmation"), "{}", tool.name);
        }
    }
}

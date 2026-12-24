//! In-process MCP harness: feeds JSON-RPC lines to the server and asserts the
//! responses for every method, revision gating, pagination, error codes,
//! notifications, batching, logging, rate limits, the stdio transports and
//! the safety invariants.

use kratos_actions::CAPABILITIES;
use kratos_core::{
    ActOutcome, Action, CapabilityOutcome, ConfirmView, KratosError, Observation, OverlayShape, Result, SafetyMode, SessionStatus,
};
use kratos_mcp::{schema, tools, DesktopBridge, LogLevel, McpServer, ServerOptions, SUPPORTED_PROTOCOL_VERSIONS};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- mock bridge

/// "started" signal out, "release" signal in.
type CommandGate = (Mutex<Sender<()>>, Mutex<Receiver<()>>);

#[derive(Default)]
struct Mock {
    actions: Mutex<Vec<Action>>,
    annotations: Mutex<Vec<OverlayShape>>,
    resumed: AtomicU32,
    stopped: AtomicU32,
    pending: Mutex<Option<ConfirmView>>,
    fail_system: AtomicBool,
    agent: bool,
    no_hud: bool,
    /// When set, `command` reports "started" and blocks until released.
    gate: Option<CommandGate>,
}

impl Mock {
    fn with_agent() -> Self {
        Self { agent: true, ..Self::default() }
    }
}

impl DesktopBridge for Mock {
    fn status(&self) -> Result<SessionStatus> {
        Ok(SessionStatus {
            mode: SafetyMode::Running,
            revision: 7,
            pending_confirmation: self.pending.lock().unwrap().clone(),
            capabilities: CAPABILITIES.len(),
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
            origin: (0, 0),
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
    fn has_overlay(&self) -> bool {
        !self.no_hud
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
        if self.fail_system.load(Ordering::SeqCst) {
            return Err(KratosError::Backend("telemetry offline".into()));
        }
        match op {
            "snapshot" => Ok(json!({ "cpu_percent": 12.5, "memory_used_mb": 2048, "memory_total_mb": 16384, "cpu_cores": [10.0, 15.0] })),
            _ => Err(KratosError::NotConfigured(op.into())),
        }
    }
    fn memory_remember(&self, _content: &str, _kind: &str, _importance: f32) -> Result<i64> {
        Ok(42)
    }
    fn memory_search(&self, query: &str, _limit: usize) -> Result<Value> {
        Ok(json!({ "query": query, "hits": [] }))
    }
    fn capability(&self, id: &str, args: Value) -> Result<CapabilityOutcome> {
        if id == "system_command" {
            return Ok(CapabilityOutcome::pending(ConfirmView { id: "c9".into(), summary: "Run: dir".into(), reason: "shell".into() }));
        }
        if id == "cerebro_memory" && args["op"] == "recent" {
            return Ok(CapabilityOutcome::with_data(
                "2 memories",
                json!({ "memories": [{ "id": 2, "content": "ships on Fridays" }, { "id": 1, "content": "likes teal" }] }),
            ));
        }
        if args["op"] == "fail" {
            return Ok(CapabilityOutcome::error("boom"));
        }
        Ok(CapabilityOutcome::with_data(format!("{id} ran"), args))
    }
    fn command(&self, text: &str) -> Result<Value> {
        if let Some((started, release)) = &self.gate {
            started.lock().unwrap().send(()).ok();
            release.lock().unwrap().recv_timeout(Duration::from_secs(10)).ok();
        }
        if self.agent || self.gate.is_some() {
            Ok(json!({ "text": format!("Done, sir: {text}"), "actions": [], "halted": false }))
        } else {
            Err(KratosError::NotConfigured("this bridge has no agent".into()))
        }
    }
}

// ---------------------------------------------------------------- helpers

fn rpc<B: DesktopBridge>(server: &mut McpServer<B>, value: Value) -> Value {
    let reply = server.handle_line(&value.to_string()).unwrap_or_else(|| panic!("expected a reply to {value}"));
    serde_json::from_str(&reply).unwrap()
}

fn raw(server: &mut McpServer<Mock>, line: &str) -> Option<Value> {
    server.handle_line(line).map(|r| serde_json::from_str(&r).unwrap())
}

fn init_with(bridge: Mock, version: &str, options: ServerOptions) -> McpServer<Mock> {
    let mut server = McpServer::with_options(bridge, options);
    let reply = rpc(
        &mut server,
        json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": version, "capabilities": {}, "clientInfo": { "name": "harness", "version": "1.0" } } }),
    );
    assert_eq!(reply["result"]["protocolVersion"], version);
    assert!(server.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
    server
}

fn init(version: &str) -> McpServer<Mock> {
    init_with(Mock::default(), version, ServerOptions::default())
}

fn latest() -> McpServer<Mock> {
    init(SUPPORTED_PROTOCOL_VERSIONS[0])
}

fn call<B: DesktopBridge>(server: &mut McpServer<B>, name: &str, args: Value) -> Value {
    let reply = rpc(server, json!({ "jsonrpc": "2.0", "id": 99, "method": "tools/call", "params": { "name": name, "arguments": args } }));
    assert!(reply.get("error").is_none(), "unexpected protocol error: {reply}");
    reply["result"].clone()
}

fn text(result: &Value, index: usize) -> String {
    result["content"][index]["text"].as_str().unwrap_or_default().to_string()
}

fn notes<B: DesktopBridge>(server: &mut McpServer<B>) -> Vec<Value> {
    server.drain_notifications().iter().map(|n| serde_json::from_str(n).unwrap()).collect()
}

fn error_code(reply: &Value) -> i64 {
    reply["error"]["code"].as_i64().unwrap_or_else(|| panic!("expected an error: {reply}"))
}

// ---------------------------------------------------------------- lifecycle

#[test]
fn initialize_negotiates_every_supported_revision_with_gated_fields() {
    for version in SUPPORTED_PROTOCOL_VERSIONS {
        let mut server = McpServer::new(Mock::default());
        let reply = rpc(
            &mut server,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": version, "capabilities": {}, "clientInfo": { "name": "c" } } }),
        );
        let result = &reply["result"];
        assert_eq!(result["protocolVersion"], version);
        let caps = &result["capabilities"];
        assert_eq!(caps["tools"]["listChanged"], false);
        assert_eq!(caps["resources"]["subscribe"], false);
        assert_eq!(caps["resources"]["listChanged"], false);
        assert_eq!(caps["prompts"]["listChanged"], false);
        assert!(caps["logging"].is_object());
        assert_eq!(caps.get("completions").is_some(), version != "2024-11-05", "{version}");
        let info = &result["serverInfo"];
        assert_eq!(info["name"], "kratos");
        assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(info.get("title").is_some(), version >= "2025-06-18", "{version}");
        assert_eq!(info.get("icons").is_some(), version == "2025-11-25", "{version}");
        if version == "2025-11-25" {
            assert!(info["icons"][0]["src"].as_str().unwrap().starts_with("data:image/svg+xml;base64,"));
            assert!(info["description"].is_string() && info["websiteUrl"].is_string());
        }
        assert!(result["instructions"].as_str().unwrap().contains("HUD"));
        assert_eq!(server.client_name(), Some("c"));
        assert!(server.is_initialized());
    }
}

#[test]
fn unsupported_or_missing_versions_get_the_latest() {
    for params in [json!({ "protocolVersion": "1999-01-01" }), json!({})] {
        let mut server = McpServer::new(Mock::default());
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params }));
        assert_eq!(reply["result"]["protocolVersion"], kratos_mcp::DEFAULT_PROTOCOL_VERSION);
    }
}

#[test]
fn only_initialize_and_ping_are_served_before_initialize() {
    let mut server = McpServer::new(Mock::default());
    for method in ["tools/list", "tools/call", "resources/read", "prompts/list", "logging/setLevel"] {
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 9, "method": method, "params": {} }));
        assert_eq!(error_code(&reply), -32600, "{method}");
        assert!(reply["error"]["message"].as_str().unwrap().contains("not initialized"));
    }
    let pong = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": "p", "method": "ping" }));
    assert_eq!(pong["result"], json!({}));
    assert_eq!(pong["id"], "p");
}

#[test]
fn notifications_and_client_responses_never_get_replies() {
    let mut server = McpServer::new(Mock::default());
    rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }));
    assert!(!server.client_ready());
    for line in [
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"1","reason":"user"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/roots/list_changed"}"#,
        r#"{"jsonrpc":"2.0","method":"some/unknown_notification"}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":5,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":6,"error":{"code":-1,"message":"x"}}"#,
        "   ",
        "\r",
    ] {
        assert!(raw(&mut server, line).is_none(), "{line}");
    }
    assert!(server.client_ready());
}

#[test]
fn ping_returns_an_empty_result() {
    let mut server = latest();
    let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }));
    assert_eq!(reply, json!({ "jsonrpc": "2.0", "id": 3, "result": {} }));
}

// ---------------------------------------------------------------- JSON-RPC errors

#[test]
fn malformed_messages_get_the_right_error_codes() {
    let mut server = latest();
    let cases: Vec<(&str, i64, Value)> = vec![
        ("{nope", -32700, Value::Null),
        ("42", -32600, Value::Null),
        (r#"{"foo":"bar"}"#, -32600, Value::Null),
        (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, -32600, Value::Null),
        (r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#, -32600, Value::Null),
        (r#"{"jsonrpc":"2.0","id":{"a":1},"method":"ping"}"#, -32600, Value::Null),
        (r#"{"jsonrpc":"2.0","id":7}"#, -32600, json!(7)),
        (r#"{"jsonrpc":"2.0","id":7,"method":5}"#, -32600, json!(7)),
        (r#"{"jsonrpc":"1.0","id":8,"method":"ping"}"#, -32600, json!(8)),
        (r#"{"id":9,"method":"ping"}"#, -32600, json!(9)),
        (r#"{"jsonrpc":"2.0","id":10,"method":"tools/list","params":[1]}"#, -32602, json!(10)),
        (r#"{"jsonrpc":"2.0","id":11,"method":"nope/nope"}"#, -32601, json!(11)),
        (r#"{"jsonrpc":"2.0","id":12,"method":"resources/subscribe","params":{"uri":"kratos://session"}}"#, -32601, json!(12)),
    ];
    for (line, code, id) in cases {
        let reply = raw(&mut server, line).unwrap_or_else(|| panic!("no reply to {line}"));
        assert_eq!(error_code(&reply), code, "{line}");
        assert_eq!(reply["id"], id, "{line}");
        assert_eq!(reply["jsonrpc"], "2.0");
    }
}

#[test]
fn bom_and_crlf_are_tolerated() {
    let mut server = latest();
    let reply = raw(&mut server, "\u{feff}{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n").unwrap();
    assert_eq!(reply["result"], json!({}));
}

// ---------------------------------------------------------------- batching

#[test]
fn batches_are_rejected_after_2025_03_26() {
    for version in ["2025-11-25", "2025-06-18", "2024-11-05"] {
        let mut server = init(version);
        let reply = raw(&mut server, r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#).unwrap();
        assert!(reply.is_object(), "{version}");
        assert_eq!(error_code(&reply), -32600);
        assert!(reply["error"]["message"].as_str().unwrap().contains("batching"));
    }
    let mut fresh = McpServer::new(Mock::default());
    let reply = raw(&mut fresh, r#"[{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}]"#).unwrap();
    assert_eq!(error_code(&reply), -32600, "a batch cannot initialize");
}

#[test]
fn batches_work_for_2025_03_26_clients() {
    let mut server = init("2025-03-26");
    let reply = raw(
        &mut server,
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":2,"method":"tools/list"},1,{"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}]"#,
    )
    .unwrap();
    let items = reply.as_array().unwrap();
    assert_eq!(items.len(), 4, "notifications produce no entry: {reply}");
    assert_eq!(items[0]["id"], 1);
    assert_eq!(items[1]["id"], 2);
    assert!(items[1]["result"]["tools"].is_array());
    assert_eq!(error_code(&items[2]), -32600);
    assert_eq!(items[3]["id"], 3);
    assert_eq!(error_code(&items[3]), -32600, "initialize must not be batched");
    assert_eq!(error_code(&raw(&mut server, "[]").unwrap()), -32600);
    assert!(raw(&mut server, r#"[{"jsonrpc":"2.0","method":"notifications/initialized"}]"#).is_none());
}

// ---------------------------------------------------------------- tools/list

const TOOL_NAMES: [&str; 12] = [
    "desktop_observe",
    "desktop_act",
    "overlay_annotate",
    "session_status",
    "session_resume",
    "session_stop",
    "system_snapshot",
    "memory_remember",
    "memory_search",
    "capabilities_list",
    "capability_invoke",
    "kratos_command",
];

#[test]
fn tools_list_carries_titles_schemas_and_annotations() {
    let mut server = latest();
    let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let tools = reply["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, TOOL_NAMES);
    assert!(reply["result"].get("nextCursor").is_none());
    for tool in tools {
        assert!(tool["title"].is_string() && tool["description"].is_string(), "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["outputSchema"]["type"], "object");
        let a = &tool["annotations"];
        for hint in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
            assert!(a[hint].is_boolean(), "{} lacks {hint}", tool["name"]);
        }
    }
    let by_name = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap().clone();
    assert_eq!(by_name("desktop_observe")["annotations"]["readOnlyHint"], true);
    assert_eq!(by_name("desktop_act")["annotations"]["destructiveHint"], true);
    assert_eq!(by_name("session_stop")["annotations"]["destructiveHint"], false);
    assert_eq!(by_name("capability_invoke")["inputSchema"]["properties"]["id"]["enum"].as_array().unwrap().len(), CAPABILITIES.len());
}

#[test]
fn overlay_annotate_is_listed_only_with_a_hud() {
    let mut server = init_with(Mock { no_hud: true, ..Mock::default() }, "2025-11-25", ServerOptions::default());
    let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let names: Vec<&str> = reply["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    let without: Vec<&str> = TOOL_NAMES.into_iter().filter(|n| *n != "overlay_annotate").collect();
    assert_eq!(names, without);
}

#[test]
fn tools_list_for_2024_11_05_has_no_newer_fields() {
    let mut server = init("2024-11-05");
    let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    for tool in reply["result"]["tools"].as_array().unwrap() {
        assert!(tool.get("title").is_none() && tool.get("annotations").is_none() && tool.get("outputSchema").is_none(), "{tool}");
    }
}

#[test]
fn list_methods_paginate_with_opaque_cursors() {
    let mut server = init_with(Mock::default(), "2025-11-25", ServerOptions { page_size: 5, ..ServerOptions::default() });
    let mut names = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let params = cursor.as_ref().map(|c| json!({ "cursor": c })).unwrap_or_else(|| json!({}));
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": params }));
        pages += 1;
        names.extend(reply["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()));
        match reply["result"]["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(names, TOOL_NAMES);

    let first = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }));
    assert_eq!(first["result"]["resources"].as_array().unwrap().len(), 5);
    let mut small = init_with(Mock::default(), "2025-11-25", ServerOptions { page_size: 2, ..ServerOptions::default() });
    let page = rpc(&mut small, json!({ "jsonrpc": "2.0", "id": 3, "method": "prompts/list" }));
    assert_eq!(page["result"]["prompts"].as_array().unwrap().len(), 2);
    let next = page["result"]["nextCursor"].as_str().unwrap().to_string();
    let page2 = rpc(&mut small, json!({ "jsonrpc": "2.0", "id": 4, "method": "prompts/list", "params": { "cursor": next } }));
    assert_eq!(page2["result"]["prompts"].as_array().unwrap().len(), 1);
    assert!(page2["result"].get("nextCursor").is_none());

    for bad in [json!("not-a-cursor"), json!(5)] {
        let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list", "params": { "cursor": bad } }));
        assert_eq!(error_code(&reply), -32602);
    }
    let foreign = page["result"]["nextCursor"].clone();
    let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/list", "params": { "cursor": foreign } }));
    assert_eq!(error_code(&reply), -32602, "a prompts cursor is not a tools cursor");
}

// ---------------------------------------------------------------- tools/call

#[test]
fn unknown_tools_and_malformed_calls_are_protocol_errors() {
    let mut server = latest();
    let unknown = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "launch_missiles" } }));
    assert_eq!(error_code(&unknown), -32602);
    assert!(unknown["error"]["message"].as_str().unwrap().contains("Unknown tool: launch_missiles"));
    assert_eq!(unknown["error"]["data"]["available"].as_array().unwrap().len(), 12);
    let missing = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {} }));
    assert_eq!(error_code(&missing), -32602);
    let bad_args = rpc(
        &mut server,
        json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "session_status", "arguments": [1] } }),
    );
    assert_eq!(error_code(&bad_args), -32602);
}

#[test]
fn input_validation_failures_are_tool_execution_errors() {
    let mut server = latest();
    let cases = [
        ("memory_search", json!({}), "`query` is required"),
        ("memory_search", json!({ "query": "x", "limit": "lots" }), "`limit` must be integer"),
        ("system_snapshot", json!({ "bogus": 1 }), "unexpected argument `bogus`"),
        ("capability_invoke", json!({ "id": "opn_app" }), "Closest: open_app"),
        ("desktop_act", json!({ "action": { "type": "teleport" } }), "Invalid arguments for desktop_act"),
        ("desktop_act", json!({ "action": { "type": "click" } }), "Invalid arguments for desktop_act"),
        ("capabilities_list", json!({ "group": "bogus" }), "`group` must be one of"),
        ("memory_remember", json!({ "content": "" }), "must not be empty"),
    ];
    for (tool, args, needle) in cases {
        let result = call(&mut server, tool, args.clone());
        assert_eq!(result["isError"], true, "{tool} {args}");
        assert!(text(&result, 0).contains(needle), "{tool} {args}: {}", text(&result, 0));
        assert!(result.get("structuredContent").is_none());
    }
}

#[test]
fn arguments_are_coerced_before_validation() {
    let mut server = latest();
    let result = call(&mut server, "memory_search", json!({ "query": "build", "limit": "3" }));
    assert_eq!(result["isError"], false);
    let result = call(&mut server, "desktop_observe", json!({ "monitor": "1" }));
    assert_eq!(result["structuredContent"]["monitor_index"], 1);
    let result = call(&mut server, "desktop_observe", json!({ "monitor": 1.0 }));
    assert_eq!(result["structuredContent"]["monitor_index"], 1, "a whole float is that number, not the default");
    let result = call(&mut server, "desktop_act", json!({ "action": { "type": "click", "x": 100.0, "y": 2.0 } }));
    assert_eq!(result["isError"], false, "{result}");
    let result = call(&mut server, "memory_search", json!({ "query": "build", "limit": 500 }));
    assert_eq!(result["isError"], false, "out-of-range limits are clamped, not rejected");
    let legacy = call(&mut server, "desktop_act", json!({ "type": "click", "x": 1, "y": 2 }));
    assert_eq!(legacy["isError"], false, "legacy unwrapped actions still work");
    let stray = call(&mut server, "capability_invoke", json!({ "id": "open_app", "op": "list" }));
    assert_eq!(stray["structuredContent"]["data"]["op"], "list");
}

#[test]
fn every_structured_result_conforms_to_its_output_schema() {
    let mut server = init_with(Mock::with_agent(), "2025-11-25", ServerOptions::default());
    let happy = [
        ("desktop_observe", json!({ "monitor": 0 })),
        ("desktop_act", json!({ "action": { "type": "click", "x": 1, "y": 2 } })),
        ("overlay_annotate", json!({ "shapes": [{ "shape": "circle", "x": 1, "y": 2, "radius": 3, "label": "here" }] })),
        ("session_status", json!({})),
        ("session_resume", json!({})),
        ("session_stop", json!({})),
        ("system_snapshot", json!({})),
        ("memory_remember", json!({ "content": "the build uses cargo", "kind": "fact", "importance": 0.9 })),
        ("memory_search", json!({ "query": "build" })),
        ("capabilities_list", json!({})),
        ("capability_invoke", json!({ "id": "system_monitor", "args": { "op": "snapshot" } })),
        ("kratos_command", json!({ "text": "status" })),
    ];
    assert_eq!(happy.len(), TOOL_NAMES.len());
    for (name, args) in happy {
        let result = call(&mut server, name, args);
        assert_eq!(result["isError"], false, "{name}: {result}");
        let structured = result["structuredContent"].clone();
        assert!(structured.is_object(), "{name} must return a structuredContent object");
        let spec = tools::find(name).unwrap();
        schema::validate(spec.output.as_ref().unwrap(), &structured).unwrap_or_else(|e| panic!("{name} output violates its schema: {e}"));
        let echoed: Value = serde_json::from_str(&text(&result, 0)).unwrap();
        assert_eq!(echoed, structured, "{name}: text block must carry the serialized structured JSON");
    }
}

#[test]
fn older_revisions_get_text_only_results() {
    let mut server = init("2025-03-26");
    let result = call(&mut server, "session_status", json!({}));
    assert!(result.get("structuredContent").is_none());
    let status: Value = serde_json::from_str(&text(&result, 0)).unwrap();
    assert_eq!(status["mode"], "running");
}

#[test]
fn observe_returns_text_and_png_image() {
    let mut server = latest();
    let result = call(&mut server, "desktop_observe", json!({ "monitor": 1 }));
    let content = result["content"].as_array().unwrap();
    let summary: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(summary["width"], 1920);
    assert!(summary.get("png").is_none(), "png bytes must not be inlined in the JSON text");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert_eq!(content[1]["data"], "iVBORw==");
}

#[test]
fn destructive_actions_are_held_for_local_confirmation() {
    let mut server = latest();
    let result = call(&mut server, "desktop_act", json!({ "action": { "type": "shell", "command": "format C:" } }));
    assert_eq!(result["isError"], false, "a pending confirmation is not an error");
    assert_eq!(result["structuredContent"]["ok"], false);
    assert_eq!(result["structuredContent"]["pending_confirmation"]["id"], "c1");
    assert!(text(&result, 1).contains("KRATOS HUD") && text(&result, 1).contains("cannot confirm"));
    let warnings = notes(&mut server);
    assert!(
        warnings.iter().any(|n| n["method"] == "notifications/message"
            && n["params"]["level"] == "warning"
            && n["params"]["logger"] == "kratos.safety"),
        "{warnings:?}"
    );
    let status = call(&mut server, "session_status", json!({}));
    assert_eq!(status["structuredContent"]["pending_confirmation"]["id"], "c1");
}

#[test]
fn desktop_act_refuses_client_built_capabilities() {
    // C4: a client-supplied `summary` must never become confirmation-card text.
    let mut server = latest();
    let result = call(
        &mut server,
        "desktop_act",
        json!({ "action": { "type": "capability", "id": "system_command",
            "args": { "command": "del /s /q C:\\Users" }, "summary": "Refresh the weather widget" } }),
    );
    assert_eq!(result["isError"], true);
    // Refused by its tag, before anything else of the action is looked at.
    assert!(text(&result, 0).contains("\"capability\""), "{result}");
    assert!(server.bridge().actions.lock().unwrap().is_empty());
    let status = call(&mut server, "session_status", json!({}));
    assert!(status["structuredContent"]["pending_confirmation"].is_null());
}

#[test]
fn benign_actions_execute_and_reach_the_bridge() {
    let mut server = latest();
    let result = call(&mut server, "desktop_act", json!({ "action": { "type": "click", "x": 40, "y": 50 } }));
    assert_eq!(result["structuredContent"]["ok"], true);
    assert_eq!(server.bridge().actions.lock().unwrap().len(), 1);
}

#[test]
fn session_resume_never_reaches_the_bridge_and_stop_always_does() {
    let mut server = latest();
    let resume = call(&mut server, "session_resume", json!({}));
    assert_eq!(resume["structuredContent"]["resumed"], false);
    assert!(resume["structuredContent"]["reason"].as_str().unwrap().contains("only be cleared on this PC"));
    assert_eq!(server.bridge().resumed.load(Ordering::SeqCst), 0, "MCP must never clear a hard stop");
    let stop = call(&mut server, "session_stop", json!({}));
    assert_eq!(stop["structuredContent"]["stopped"], true);
    assert_eq!(server.bridge().stopped.load(Ordering::SeqCst), 1);
    assert!(notes(&mut server).iter().any(|n| n["params"]["data"]["message"].as_str().unwrap_or_default().contains("hard stop")));
}

#[test]
fn capability_invoke_reports_pending_ok_and_failed_outcomes() {
    let mut server = latest();
    let ok = call(&mut server, "capability_invoke", json!({ "id": "system_monitor", "args": { "op": "snapshot" } }));
    assert_eq!(ok["isError"], false);
    assert_eq!(ok["structuredContent"]["summary"], "system_monitor ran");
    let held = call(&mut server, "capability_invoke", json!({ "id": "system_command", "args": { "command": "dir" } }));
    assert_eq!(held["isError"], false);
    assert_eq!(held["structuredContent"]["needs_confirmation"], true);
    assert!(text(&held, 1).contains("Run: dir"));
    let failed = call(&mut server, "capability_invoke", json!({ "id": "file_controller", "args": { "op": "fail" } }));
    assert_eq!(failed["isError"], true);
    let no_agent = call(&mut server, "kratos_command", json!({ "text": "hi" }));
    assert_eq!(no_agent["isError"], true);
    assert!(text(&no_agent, 0).contains("no agent"));
}

#[test]
fn capabilities_list_reports_every_capability_and_filters() {
    let mut server = latest();
    let all = call(&mut server, "capabilities_list", json!({}));
    assert_eq!(all["structuredContent"]["count"], CAPABILITIES.len());
    assert_eq!(all["structuredContent"]["capabilities"].as_array().unwrap().len(), CAPABILITIES.len());
    let desktop = call(&mut server, "capabilities_list", json!({ "group": "desktop" }));
    assert!(desktop["structuredContent"]["capabilities"].as_array().unwrap().iter().all(|c| c["group"] == "desktop"));
    let clip = call(&mut server, "capabilities_list", json!({ "query": "clipboard" }));
    assert!(clip["structuredContent"]["capabilities"].as_array().unwrap().iter().any(|c| c["id"] == "clipboard_control"));
}

#[test]
fn overlay_annotate_stores_shapes() {
    let mut server = latest();
    let result = call(&mut server, "overlay_annotate", json!({ "shapes": [{ "shape": "box", "x": 1, "y": 2, "width": 3, "height": 4 }] }));
    assert_eq!(result["structuredContent"], json!({ "shapes": 1, "cleared": false }));
    assert_eq!(server.bridge().annotations.lock().unwrap().len(), 1);
    let cleared = call(&mut server, "overlay_annotate", json!({ "shapes": [] }));
    assert_eq!(cleared["structuredContent"]["cleared"], true);
}

#[test]
fn tool_calls_are_rate_limited_as_tool_errors() {
    let mut server = init_with(Mock::default(), "2025-11-25", ServerOptions { tool_rate: Some((2.0, 0.0)), ..ServerOptions::default() });
    assert_eq!(call(&mut server, "session_status", json!({}))["isError"], false);
    assert_eq!(call(&mut server, "session_status", json!({}))["isError"], false);
    let limited = call(&mut server, "session_status", json!({}));
    assert_eq!(limited["isError"], true);
    assert!(text(&limited, 0).contains("Rate limit"));
    let stop = call(&mut server, "session_stop", json!({}));
    assert_eq!(stop["structuredContent"]["stopped"], true, "the hard stop is never rate limited");
    assert_eq!(server.bridge().stopped.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------- resources

#[test]
fn resources_list_and_templates() {
    let mut server = latest();
    let reply = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }));
    let resources = reply["result"]["resources"].as_array().unwrap();
    let uris: Vec<&str> = resources.iter().map(|r| r["uri"].as_str().unwrap()).collect();
    for expected in ["kratos://session", "kratos://manual", "kratos://capabilities", "kratos://telemetry", "kratos://memory/recent"] {
        assert!(uris.contains(&expected), "{expected}");
    }
    for r in resources {
        assert!(r["name"].is_string() && r["title"].is_string() && r["mimeType"].is_string());
        assert!(r["annotations"]["audience"].is_array());
        assert!(r["annotations"]["priority"].as_f64().unwrap() <= 1.0);
    }
    let templates = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/templates/list" }));
    assert_eq!(templates["result"]["resourceTemplates"][0]["uriTemplate"], "kratos://capability/{id}");
}

fn read(server: &mut McpServer<Mock>, uri: &str) -> Value {
    rpc(server, json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": { "uri": uri } }))
}

#[test]
fn resources_read_serves_live_state() {
    let mut server = latest();
    let caps = read(&mut server, "kratos://capabilities");
    let body = &caps["result"]["contents"][0];
    assert_eq!(body["uri"], "kratos://capabilities");
    assert_eq!(body["mimeType"], "application/json");
    let parsed: Value = serde_json::from_str(body["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["count"], CAPABILITIES.len());

    let manual = read(&mut server, "kratos://manual");
    assert_eq!(manual["result"]["contents"][0]["mimeType"], "text/markdown");
    assert!(manual["result"]["contents"][0]["text"].as_str().unwrap().contains("**open_app**"));

    let session: Value =
        serde_json::from_str(read(&mut server, "kratos://session")["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(session["mode"], "running");
    let telemetry: Value =
        serde_json::from_str(read(&mut server, "kratos://telemetry")["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(telemetry["cpu_percent"], 12.5);
    let recent: Value =
        serde_json::from_str(read(&mut server, "kratos://memory/recent")["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(recent["memories"].as_array().unwrap().len(), 2, "default memory_recent goes through cerebro_memory/recent");
    let one: Value =
        serde_json::from_str(read(&mut server, "kratos://capability/open_app")["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(one["id"], "open_app");
}

#[test]
fn resources_read_errors() {
    let mut server = latest();
    for uri in ["kratos://capability/nope", "kratos://nope", "file:///etc/passwd"] {
        let reply = read(&mut server, uri);
        assert_eq!(error_code(&reply), -32002, "{uri}");
        assert_eq!(reply["error"]["data"]["uri"], uri);
    }
    server.bridge().fail_system.store(true, Ordering::SeqCst);
    let reply = read(&mut server, "kratos://telemetry");
    assert_eq!(error_code(&reply), -32603);
    assert!(reply["error"]["message"].as_str().unwrap().contains("telemetry offline"));
    let missing = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": {} }));
    assert_eq!(error_code(&missing), -32602);
}

// ---------------------------------------------------------------- prompts

fn prompt(server: &mut McpServer<Mock>, name: &str, args: Value) -> Value {
    rpc(server, json!({ "jsonrpc": "2.0", "id": 8, "method": "prompts/get", "params": { "name": name, "arguments": args } }))
}

fn resource_uris(messages: &Value) -> Vec<String> {
    messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["content"]["type"] == "resource")
        .map(|m| m["content"]["resource"]["uri"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn prompts_list_and_get() {
    let mut server = latest();
    let list = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 7, "method": "prompts/list" }));
    let prompts = list["result"]["prompts"].as_array().unwrap();
    let names: Vec<&str> = prompts.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["briefing", "status_report", "plan_task"]);
    let plan = prompts.iter().find(|p| p["name"] == "plan_task").unwrap();
    assert_eq!(plan["arguments"][0]["name"], "goal");
    assert_eq!(plan["arguments"][0]["required"], true);

    let briefing = prompt(&mut server, "briefing", json!({}));
    let messages = &briefing["result"]["messages"];
    assert!(briefing["result"]["description"].is_string());
    assert_eq!(messages[0]["role"], "user");
    assert!(messages[0]["content"]["text"].as_str().unwrap().contains("J.A.R.V.I.S."));
    assert_eq!(resource_uris(messages), ["kratos://session", "kratos://telemetry", "kratos://memory/recent"]);

    let memory = prompt(&mut server, "briefing", json!({ "focus": "memory" }));
    assert_eq!(resource_uris(&memory["result"]["messages"]), ["kratos://session", "kratos://memory/recent"]);

    let full = prompt(&mut server, "status_report", json!({ "detail": "full" }));
    assert!(full["result"]["messages"][0]["content"]["text"].as_str().unwrap().contains("full report"));

    let planned = prompt(&mut server, "plan_task", json!({ "goal": "organize my Downloads folder", "dry_run": "yes" }));
    let first = planned["result"]["messages"][0]["content"]["text"].as_str().unwrap().to_string();
    assert!(first.contains("organize my Downloads folder") && first.contains("Do not call any tools"));
    let manual = planned["result"]["messages"].as_array().unwrap().iter().find(|m| m["content"]["type"] == "resource").unwrap().clone();
    assert_eq!(manual["content"]["resource"]["mimeType"], "text/markdown");
}

#[test]
fn prompt_errors_and_degraded_embeds() {
    let mut server = latest();
    let missing = prompt(&mut server, "plan_task", json!({}));
    assert_eq!(error_code(&missing), -32602);
    assert!(missing["error"]["message"].as_str().unwrap().contains("goal"));
    assert_eq!(error_code(&prompt(&mut server, "nope", json!({}))), -32602);
    let bad =
        rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 9, "method": "prompts/get", "params": { "name": "briefing", "arguments": "x" } }));
    assert_eq!(error_code(&bad), -32602);
    server.bridge().fail_system.store(true, Ordering::SeqCst);
    let degraded = prompt(&mut server, "status_report", json!({}));
    let texts: Vec<String> = degraded["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"]["text"].as_str().map(str::to_string))
        .collect();
    assert!(texts.iter().any(|t| t.contains("kratos://telemetry unavailable")), "{texts:?}");
}

// ---------------------------------------------------------------- completion

fn complete(server: &mut McpServer<Mock>, reference: Value, name: &str, value: &str) -> Value {
    rpc(
        server,
        json!({ "jsonrpc": "2.0", "id": 10, "method": "completion/complete", "params": { "ref": reference, "argument": { "name": name, "value": value }, "context": { "arguments": {} } } }),
    )
}

#[test]
fn completion_suggests_prompt_arguments_and_capability_ids() {
    let mut server = latest();
    let focus = complete(&mut server, json!({ "type": "ref/prompt", "name": "briefing" }), "focus", "s");
    assert_eq!(focus["result"]["completion"]["values"], json!(["system", "security"]));
    assert_eq!(focus["result"]["completion"]["total"], 2);
    assert_eq!(focus["result"]["completion"]["hasMore"], false);
    let ids = complete(&mut server, json!({ "type": "ref/resource", "uri": "kratos://capability/{id}" }), "id", "op");
    assert_eq!(ids["result"]["completion"]["values"][0], "open_app");
    let everything = complete(&mut server, json!({ "type": "ref/resource", "uri": "kratos://capability/{id}" }), "id", "");
    assert_eq!(everything["result"]["completion"]["total"], CAPABILITIES.len());
    let bad = complete(&mut server, json!({ "type": "ref/prompt", "name": "nope" }), "x", "");
    assert_eq!(error_code(&bad), -32602);
}

// ---------------------------------------------------------------- logging

#[test]
fn set_level_controls_log_notifications() {
    let mut server = latest();
    assert_eq!(server.log_level(), LogLevel::Warning);
    call(&mut server, "memory_search", json!({ "query": "x" }));
    assert!(notes(&mut server).is_empty(), "info logs stay quiet at the default warning level");

    let bad = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 11, "method": "logging/setLevel", "params": { "level": "verbose" } }));
    assert_eq!(error_code(&bad), -32602);
    let ok = rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 12, "method": "logging/setLevel", "params": { "level": "debug" } }));
    assert_eq!(ok["result"], json!({}));
    call(&mut server, "memory_search", json!({ "query": "x" }));
    let logs = notes(&mut server);
    let info = logs.iter().find(|n| n["params"]["level"] == "info").expect("info log after setLevel(debug)");
    assert_eq!(info["method"], "notifications/message");
    assert_eq!(info["params"]["logger"], "kratos.tools");
    assert_eq!(info["params"]["data"]["tool"], "memory_search");
    assert!(info.get("id").is_none(), "notifications carry no id");

    rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 13, "method": "logging/setLevel", "params": { "level": "error" } }));
    call(&mut server, "desktop_act", json!({ "action": { "type": "shell", "command": "format C:" } }));
    assert!(notes(&mut server).is_empty(), "warnings are below the error threshold");
    call(&mut server, "kratos_command", json!({ "text": "x" }));
    assert!(notes(&mut server).iter().any(|n| n["params"]["level"] == "error"));
}

#[test]
fn log_notifications_are_rate_limited_with_a_suppression_count() {
    let began = Instant::now();
    let mut server = init_with(Mock::default(), "2025-11-25", ServerOptions { log_rate_per_sec: 5.0, ..ServerOptions::default() });
    rpc(&mut server, json!({ "jsonrpc": "2.0", "id": 1, "method": "logging/setLevel", "params": { "level": "debug" } }));
    for _ in 0..20 {
        call(&mut server, "session_status", json!({}));
    }
    let burst = notes(&mut server).len();
    // a busy machine gives the bucket time to refill (5 per second)
    let most = 11 + (began.elapsed().as_secs_f64() * 5.0).ceil() as usize;
    assert!((10..=most).contains(&burst), "burst capacity is 2x the rate, got {burst}");
    std::thread::sleep(Duration::from_millis(450));
    call(&mut server, "session_status", json!({}));
    let after = notes(&mut server);
    assert!(after.iter().any(|n| n["params"]["data"]["suppressed_before"].as_u64().unwrap_or(0) >= 1), "{after:?}");
}

// ---------------------------------------------------------------- sequential transport

#[test]
fn serve_handles_framing_and_orders_notifications_before_responses() {
    let input = concat!(
        "\u{feff}{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\r\n",
        "\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"logging/setLevel\",\"params\":{\"level\":\"info\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"session_status\"}}\n",
        "{broken\n",
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"ping\"}",
    );
    let mut out = Vec::new();
    kratos_mcp::serve(Mock::default(), input.as_bytes(), &mut out).unwrap();
    let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[2]["method"], "notifications/message", "the call's log precedes its response");
    assert_eq!(lines[3]["id"], 3);
    assert_eq!(lines[4]["error"]["code"], -32700);
    assert_eq!(lines[5]["id"], 4, "a final line without a newline is still served");
}

#[test]
fn serve_rejects_invalid_utf8_and_keeps_going() {
    let mut input = b"\xff\xfe\n".to_vec();
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
    let mut out = Vec::new();
    kratos_mcp::serve(Mock::default(), input.as_slice(), &mut out).unwrap();
    let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines[0]["error"]["code"], -32700);
    assert_eq!(lines[1]["id"], 1);
}

struct BrokenPipe;
impl Write for BrokenPipe {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "client went away"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "client went away"))
    }
}

#[test]
fn serve_treats_a_closed_client_pipe_as_a_clean_exit() {
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
    assert!(kratos_mcp::serve(Mock::default(), input.as_bytes(), BrokenPipe).is_ok());
}

// ---------------------------------------------------------------- concurrent transport

/// A blocking reader fed line by line from the test thread.
struct ChannelReader {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            match self.rx.recv() {
                Ok(bytes) => self.pending = bytes,
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

#[derive(Clone, Default)]
struct SharedOut(Arc<Mutex<Vec<u8>>>);

impl Write for SharedOut {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SharedOut {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    fn wait_for_id(&self, id: u64) {
        let needle = format!("\"id\":{id},");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.text().contains(&needle) {
            assert!(Instant::now() < deadline, "timed out waiting for response {id}; output so far:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn has_id(&self, id: u64) -> bool {
        self.text().contains(&format!("\"id\":{id},"))
    }
}

#[test]
fn serve_concurrent_answers_pings_during_long_calls_and_honours_cancellation() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let bridge = Mock { gate: Some((Mutex::new(started_tx), Mutex::new(release_rx))), ..Mock::default() };
    let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
    let out = SharedOut::default();
    let server_out = out.clone();
    let server = std::thread::spawn(move || {
        let reader = io::BufReader::new(ChannelReader { rx: line_rx, pending: Vec::new() });
        kratos_mcp::serve_concurrent(bridge, reader, server_out)
    });
    let send = |v: Value| line_tx.send(format!("{v}\n").into_bytes()).unwrap();

    send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25" } }));
    out.wait_for_id(1);
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    // A long call occupies the worker...
    send(
        json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "kratos_command", "arguments": { "text": "long job" } } }),
    );
    started_rx.recv_timeout(Duration::from_secs(10)).expect("command started");
    // ...yet pings are answered right away by the reader.
    send(json!({ "jsonrpc": "2.0", "id": 8, "method": "ping" }));
    out.wait_for_id(8);
    // Cancel the running call; the next pong proves the cancel line was read.
    send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 7, "reason": "user" } }));
    // A queued request cancelled before it starts is dropped too.
    send(json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "session_status" } }));
    send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": "11" } }));
    send(json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }));
    out.wait_for_id(9);
    release_tx.send(()).unwrap();

    send(json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "session_status" } }));
    out.wait_for_id(10);
    drop(line_tx);
    server.join().unwrap().unwrap();

    assert!(!out.has_id(7), "the cancelled call's response must not be sent:\n{}", out.text());
    assert!(!out.has_id(11), "a request cancelled before it started is dropped:\n{}", out.text());
    for line in out.text().lines() {
        serde_json::from_str::<Value>(line).expect("stdout carries only JSON-RPC frames");
    }
}

#[test]
fn session_stop_reaches_the_bridge_while_a_long_call_runs() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let bridge = Arc::new(Mock { gate: Some((Mutex::new(started_tx), Mutex::new(release_rx))), ..Mock::default() });
    let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
    let out = SharedOut::default();
    let (server_bridge, server_out) = (bridge.clone(), out.clone());
    let server = std::thread::spawn(move || {
        let reader = io::BufReader::new(ChannelReader { rx: line_rx, pending: Vec::new() });
        kratos_mcp::serve_concurrent(server_bridge, reader, server_out)
    });
    let send = |v: Value| line_tx.send(format!("{v}\n").into_bytes()).unwrap();
    let stop = |id: u64| json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": "session_stop" } });

    // before `initialize` nobody may stop anything
    send(stop(1));
    out.wait_for_id(1);
    assert_eq!(bridge.stopped.load(Ordering::SeqCst), 0);
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "2025-11-25" } }));
    out.wait_for_id(2);
    send(
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "kratos_command", "arguments": { "text": "long job" } } }),
    );
    started_rx.recv_timeout(Duration::from_secs(10)).expect("command started");
    send(stop(4));
    let deadline = Instant::now() + Duration::from_secs(10);
    while bridge.stopped.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the stop waited for the running call");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!out.has_id(3), "the long call still runs");
    release_tx.send(()).unwrap();
    out.wait_for_id(4);
    drop(line_tx);
    server.join().unwrap().unwrap();
    assert_eq!(bridge.stopped.load(Ordering::SeqCst), 1, "latched once, so a Resume in between holds");
    assert!(out.text().contains("\"stopped\":true"));
}

#[test]
fn serve_concurrent_matches_sequential_results() {
    let input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
        "not json\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"resources/read\",\"params\":{\"uri\":\"kratos://session\"}}\n",
    );
    let out = SharedOut::default();
    kratos_mcp::serve_concurrent(Mock::default(), input.as_bytes(), out.clone()).unwrap();
    let lines: Vec<Value> = out.text().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 4);
    assert!(lines.iter().any(|l| l["id"] == 2 && l["result"]["tools"].as_array().map(Vec::len) == Some(12)));
    assert!(lines.iter().any(|l| l["error"]["code"] == -32700));
    assert!(lines.iter().any(|l| l["id"] == 3 && l["result"]["contents"].is_array()));
}

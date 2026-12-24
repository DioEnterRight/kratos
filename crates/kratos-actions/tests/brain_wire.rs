//! Wire-format tests for the language brains against scripted loopback
//! servers: what KRATOS sends (OpenAI Chat Completions / Gemini
//! generateContent shapes) and how it reads every reply variant.

mod common;

use common::{MockServer, Reply};
use kratos_actions::agent::tools;
use kratos_actions::brain::{
    describe_image, is_synthetic_id, Brain, BrainReply, ChatMessage, FallbackBrain, GeminiRest, OpenAiCompatible, Role, ToolCall,
    GEMINI_DUMMY_SIGNATURE,
};
use kratos_core::config::BrainConfig;
use kratos_core::{KratosError, Result};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 4, 5, 6];

fn openai(server: &MockServer, provider: &str, key: Option<&str>) -> OpenAiCompatible {
    OpenAiCompatible::new(provider, &format!("{}/v1", server.url()), "test-model", key.map(str::to_string), &BrainConfig::default())
}

fn gemini(server: &MockServer, model: &str) -> GeminiRest {
    GeminiRest::new(model, "test-key".into(), &BrainConfig::default()).with_base_url(&format!("{}/v1beta", server.url()))
}

fn convo() -> Vec<ChatMessage> {
    vec![ChatMessage::system("persona"), ChatMessage::user("status report")]
}

#[test]
fn openai_tool_round_trip_matches_the_chat_completions_wire_format() {
    let server = MockServer::start(vec![
        Reply::openai_calls(&[("call_abc", "capability", json!({"id": "system_monitor", "args": {"op": "status"}}))]),
        Reply::openai_text("All systems nominal, sir."),
    ]);
    let brain = openai(&server, "ollama", None);
    let tools = tools();
    let mut messages = convo();
    let first = brain.chat(&messages, &tools).unwrap();
    assert_eq!(first.tool_calls.len(), 1);
    let call = first.tool_calls[0].clone();
    assert_eq!(call.id, "call_abc");
    assert_eq!(call.arguments["args"]["op"], "status");
    messages.push(ChatMessage { role: Role::Assistant, tool_calls: first.tool_calls.clone(), ..Default::default() });
    messages.push(ChatMessage::tool(&call, json!({"ok": true, "summary": "CPU 12%"}).to_string()));
    let second = brain.chat(&messages, &tools).unwrap();
    assert_eq!(second.text, "All systems nominal, sir.");
    assert_eq!(second.provider, "ollama · test-model");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!((reqs[0].method.as_str(), reqs[0].path.as_str()), ("POST", "/v1/chat/completions"));
    let b0 = &reqs[0].body;
    assert_eq!(b0["model"], "test-model");
    assert_eq!(b0["stream"], false);
    assert_eq!(b0["temperature"], 0.35);
    assert_eq!(b0["max_tokens"], 1024);
    assert!(b0.get("max_completion_tokens").is_none());
    assert!(b0.get("tool_choice").is_none(), "auto is the default when tools are present; Ollama rejects tool_choice");
    assert_eq!(b0["tools"][0]["type"], "function");
    assert_eq!(b0["tools"][0]["function"]["name"], "capability");
    assert_eq!(b0["tools"][0]["function"]["parameters"]["properties"]["id"]["type"], "string");
    assert_eq!(b0["tools"][1]["function"]["name"], "desktop_action");
    assert_eq!(b0["messages"][0]["role"], "system");
    assert!(reqs[0].header("authorization").is_none(), "no key, no auth header");

    let msgs = reqs[1].body["messages"].as_array().unwrap();
    assert_eq!(msgs[2]["role"], "assistant");
    assert!(msgs[2]["content"].is_null());
    assert_eq!(msgs[2]["tool_calls"][0]["id"], "call_abc");
    assert_eq!(msgs[2]["tool_calls"][0]["type"], "function");
    let args = msgs[2]["tool_calls"][0]["function"]["arguments"].as_str().expect("arguments must be a JSON string");
    assert_eq!(serde_json::from_str::<Value>(args).unwrap()["id"], "system_monitor");
    assert_eq!(msgs[3]["role"], "tool");
    assert_eq!(msgs[3]["tool_call_id"], "call_abc");
    assert!(msgs[3]["content"].as_str().unwrap().contains("CPU 12%"));
}

#[test]
fn openai_itself_gets_max_completion_tokens_and_a_bearer_key() {
    let server = MockServer::start(vec![Reply::openai_text("Hello.")]);
    let brain = openai(&server, "openai", Some("sk-test"));
    brain.chat(&convo(), &tools()).unwrap();
    let req = &server.requests()[0];
    assert_eq!(req.header("authorization"), Some("Bearer sk-test"));
    assert_eq!(req.body["max_completion_tokens"], 1024);
    assert!(req.body.get("max_tokens").is_none(), "max_tokens is deprecated for OpenAI and rejected by reasoning models");
}

#[test]
fn quirky_tool_calls_are_normalised() {
    let server = MockServer::start(vec![Reply::ok(json!({
        "choices": [{ "finish_reason": "tool_calls", "message": { "role": "assistant", "content": "", "tool_calls": [
            { "type": "function", "function": { "name": "capability", "arguments": { "id": "system_monitor" } } },
            { "id": "b", "type": "function", "function": { "name": "capability", "arguments": "{broken" } },
            { "id": "c", "type": "function", "function": { "name": "", "arguments": "{}" } },
            { "id": "d", "type": "function", "function": { "name": "capability", "arguments": "" } }
        ] } }]
    }))]);
    let reply = openai(&server, "lmstudio", None).chat(&convo(), &tools()).unwrap();
    assert_eq!(reply.tool_calls.len(), 3, "the nameless call is dropped");
    assert!(is_synthetic_id(&reply.tool_calls[0].id), "a missing id is synthesised");
    assert_eq!(reply.tool_calls[0].arguments["id"], "system_monitor", "object arguments (Ollama native style) are accepted");
    assert_eq!(reply.tool_calls[1].arguments["_malformed"], true);
    assert_eq!(reply.tool_calls[2].arguments, json!({}), "empty argument strings mean no arguments");
}

#[test]
fn tools_unsupported_is_retried_bare_and_remembered() {
    let server = MockServer::start(vec![
        Reply::json(
            400,
            json!({ "error": { "message": "registry.ollama.ai/library/llama2:latest does not support tools", "type": "api_error" } }),
        ),
        Reply::openai_text("Hello there."),
        Reply::openai_text("Hello again."),
    ]);
    let brain = openai(&server, "ollama", None);
    let call = ToolCall { id: "call_1".into(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
    let mut messages = convo();
    messages.push(ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], ..Default::default() });
    messages.push(ChatMessage::tool(&call, "{\"ok\":true,\"summary\":\"CPU 3%\"}"));
    assert_eq!(brain.chat(&messages, &tools()).unwrap().text, "Hello there.");
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().text, "Hello again.");
    let reqs = server.requests();
    assert!(reqs[0].body.get("tools").is_some());
    assert!(reqs[1].body.get("tools").is_none());
    let flat = reqs[1].body["messages"].as_array().unwrap();
    assert!(flat.iter().all(|m| m["role"] != "tool" && m.get("tool_calls").is_none()), "tool traffic is flattened for a tool-less model");
    assert!(reqs[2].body.get("tools").is_none(), "the missing tool support is remembered");
}

#[test]
fn rejected_parameters_are_dropped_or_renamed() {
    let server = MockServer::start(vec![
        Reply::json(
            400,
            json!({ "error": { "message": "Unsupported value: 'temperature' does not support 0.35 with this model. Only the default (1) value is supported.", "type": "invalid_request_error", "param": "temperature" } }),
        ),
        Reply::openai_text("one"),
        Reply::openai_text("two"),
    ]);
    let brain = openai(&server, "openai", Some("k"));
    brain.chat(&convo(), &[]).unwrap();
    brain.chat(&convo(), &[]).unwrap();
    let reqs = server.requests();
    assert_eq!(reqs[0].body["temperature"], 0.35);
    assert!(reqs[1].body.get("temperature").is_none());
    assert!(reqs[2].body.get("temperature").is_none(), "remembered for the session");

    let server = MockServer::start(vec![
        Reply::json(
            400,
            json!({ "error": { "message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.", "param": "max_tokens" } }),
        ),
        Reply::openai_text("three"),
    ]);
    openai(&server, "groq", Some("k")).chat(&convo(), &[]).unwrap();
    let reqs = server.requests();
    assert_eq!(reqs[0].body["max_tokens"], 1024);
    assert_eq!(reqs[1].body["max_completion_tokens"], 1024);
    assert!(reqs[1].body.get("max_tokens").is_none());
}

#[test]
fn short_rate_limits_are_waited_out_and_long_ones_cool_the_brain_down() {
    let server = MockServer::start(vec![
        Reply::json(429, json!({ "error": { "message": "Rate limit reached", "type": "requests" } })).header("retry-after-ms", "150"),
        Reply::openai_text("Back in business."),
    ]);
    let started = Instant::now();
    let reply = openai(&server, "openai", Some("k")).chat(&convo(), &[]).unwrap();
    assert_eq!(reply.text, "Back in business.");
    assert!(started.elapsed() >= Duration::from_millis(150));
    assert_eq!(server.requests().len(), 2);

    let slow =
        MockServer::start(vec![Reply::json(429, json!({ "error": { "message": "Rate limit reached" } })).header("retry-after", "30")]);
    let err = openai(&slow, "openai", Some("k")).chat(&convo(), &[]).unwrap_err();
    assert!(err.to_string().contains("retry after 30s"), "{err}");

    let slow =
        MockServer::start(vec![Reply::json(429, json!({ "error": { "message": "Rate limit reached" } })).header("retry-after", "30")]);
    let chain = FallbackBrain::new(vec![Arc::new(openai(&slow, "openai", Some("k"))), Arc::new(Counting::ok("backup"))]);
    assert_eq!(chain.chat(&convo(), &[]).unwrap().provider, "backup");
    let left = chain.cooldowns()[0].1;
    assert!((25..=30).contains(&left), "cool-down follows retry-after, got {left}s");
}

#[test]
fn a_reasoning_model_gets_room_to_think_and_a_second_try() {
    let empty = json!({ "choices": [{ "finish_reason": "length", "message": { "role": "assistant", "content": "" } }] });
    let cut = json!({ "choices": [{ "finish_reason": "length", "message": { "role": "assistant", "content": "The first half" } }] });
    let server = MockServer::start(vec![Reply::ok(empty), Reply::openai_text("Forty-two, sir."), Reply::ok(cut)]);
    let url = format!("{}/v1", server.url());
    let brain = OpenAiCompatible::new("openai", &url, "gpt-5-mini", Some("k".into()), &BrainConfig::default());
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().text, "Forty-two, sir.");
    let reqs = server.requests();
    assert_eq!(reqs[0].body["max_completion_tokens"], 4096);
    assert_eq!(reqs[1].body["max_completion_tokens"], 16_384);
    let half = brain.chat(&convo(), &tools()).unwrap().text;
    assert!(half.starts_with("The first half") && half.contains("go on"), "{half}");
}

#[test]
fn local_model_quirks_inline_calls_think_tags_refusals_and_truncation() {
    let server = MockServer::start(vec![
        Reply::openai_text("<think>The user wants status.</think><tool_call>{\"name\": \"capability\", \"arguments\": {\"id\": \"system_monitor\"}}</tool_call>"),
        Reply::openai_text("<think>Greet him.</think>Good evening, sir."),
        Reply::ok(json!({ "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": null, "refusal": "I can't help with that." } }] })),
        Reply::ok(json!({ "choices": [{ "finish_reason": "length", "message": { "role": "assistant", "content": "" } }] })),
        Reply::ok(json!({ "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": [{ "type": "text", "text": "Array " }, { "type": "text", "text": "content." }] } }] })),
    ]);
    let brain = openai(&server, "lmstudio", None);
    let inline = brain.chat(&convo(), &tools()).unwrap();
    assert_eq!(inline.tool_calls.len(), 1);
    assert_eq!(inline.tool_calls[0].arguments["id"], "system_monitor");
    assert!(inline.text.is_empty());
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().text, "Good evening, sir.");
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().text, "I can't help with that.");
    let err = brain.chat(&convo(), &tools()).unwrap_err();
    assert!(err.to_string().contains("ran out of tokens"), "{err}");
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().text, "Array content.");
}

#[test]
fn gemini_tool_round_trip_echoes_signatures_and_call_ids() {
    let server = MockServer::start(vec![
        Reply::gemini_parts(json!([
            { "functionCall": { "name": "capability", "args": { "id": "system_monitor", "args": "{\"op\":\"status\"}" }, "id": "fc-1" }, "thoughtSignature": "c2lnLTE=" },
            { "functionCall": { "name": "capability", "args": { "id": "weather" }, "id": "fc-2" } }
        ])),
        Reply::gemini_parts(json!([{ "text": "Systems nominal and it's sunny, sir.", "thoughtSignature": "c2lnLTI=" }])),
    ]);
    let brain = gemini(&server, "models/gemini-2.5-flash");
    let tools = tools();
    let mut messages = convo();
    let first = brain.chat(&messages, &tools).unwrap();
    assert_eq!(first.tool_calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["fc-1", "fc-2"]);
    assert_eq!(first.tool_calls[0].arguments["args"], "{\"op\":\"status\"}", "free-form args arrive JSON-encoded");
    let raw = first.raw.clone().expect("model turn kept for echo");
    messages.push(ChatMessage {
        role: Role::Assistant,
        tool_calls: first.tool_calls.clone(),
        raw: Some(raw.clone()),
        ..Default::default()
    });
    for call in &first.tool_calls {
        messages.push(ChatMessage::tool(call, json!({"ok": true, "summary": format!("{} done", call.id)}).to_string()));
    }
    let second = brain.chat(&messages, &tools).unwrap();
    assert_eq!(second.text, "Systems nominal and it's sunny, sir.");
    assert_eq!(second.provider, "gemini · gemini-2.5-flash");

    let reqs = server.requests();
    assert_eq!(reqs[0].path, "/v1beta/models/gemini-2.5-flash:generateContent");
    assert_eq!(reqs[0].header("x-goog-api-key"), Some("test-key"));
    let b0 = &reqs[0].body;
    assert_eq!(b0["systemInstruction"]["parts"][0]["text"], "persona");
    assert_eq!(b0["contents"][0]["role"], "user");
    assert_eq!(b0["contents"][0]["parts"][0]["text"], "status report");
    let decl = &b0["tools"][0]["functionDeclarations"][0];
    assert_eq!(decl["name"], "capability");
    assert_eq!(decl["parameters"]["properties"]["args"]["type"], "string", "free-form objects become JSON strings");
    assert!(decl["parameters"].get("additionalProperties").is_none());
    assert_eq!(b0["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");
    assert_eq!(b0["generationConfig"]["temperature"], 0.35, "Gemini 2.5 keeps the configured temperature");
    assert_eq!(b0["generationConfig"]["maxOutputTokens"], 4096, "headroom for thinking tokens");
    assert!(b0["generationConfig"].get("thinkingConfig").is_none());

    let contents = reqs[1].body["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 3);
    assert_eq!(contents[1], raw, "the model turn is echoed verbatim");
    assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "c2lnLTE=");
    assert_eq!(contents[2]["role"], "user");
    let responses = contents[2]["parts"].as_array().unwrap();
    assert_eq!(responses.len(), 2, "parallel results travel in one turn");
    assert_eq!(responses[0]["functionResponse"]["id"], "fc-1");
    assert_eq!(responses[0]["functionResponse"]["name"], "capability");
    assert_eq!(responses[0]["functionResponse"]["response"]["ok"], true);
    assert_eq!(responses[1]["functionResponse"]["id"], "fc-2");
}

#[test]
fn gemini_3_keeps_default_temperature_and_asks_for_low_thinking() {
    let server = MockServer::start(vec![
        Reply::json(
            400,
            json!({ "error": { "code": 400, "message": "Thinking level is not supported for this model.", "status": "INVALID_ARGUMENT" } }),
        ),
        Reply::gemini_parts(json!([{ "text": "Ready." }])),
        Reply::gemini_parts(json!([{ "text": "Still ready." }])),
    ]);
    let brain = gemini(&server, "gemini-flash-latest");
    assert_eq!(brain.chat(&convo(), &[]).unwrap().text, "Ready.");
    assert_eq!(brain.chat(&convo(), &[]).unwrap().text, "Still ready.");
    let reqs = server.requests();
    let g0 = &reqs[0].body["generationConfig"];
    assert_eq!(g0["thinkingConfig"]["thinkingLevel"], "low");
    assert!(g0.get("temperature").is_none(), "Gemini 3 should run at its default temperature");
    assert!(reqs[1].body["generationConfig"].get("thinkingConfig").is_none(), "retried without thinkingConfig");
    assert!(reqs[2].body["generationConfig"].get("thinkingConfig").is_none(), "and remembered");
    assert!(reqs[0].body.get("tools").is_none() && reqs[0].body.get("toolConfig").is_none(), "no tools, no tool config");
}

#[test]
fn gemini_recovers_from_spent_budgets_rate_limits_and_missing_signatures() {
    let server = MockServer::start(vec![
        Reply::ok(
            json!({ "candidates": [{ "content": { "role": "model" }, "finishReason": "MAX_TOKENS" }], "usageMetadata": { "thoughtsTokenCount": 4090 } }),
        ),
        Reply::gemini_parts(json!([{ "text": "Answer after more room." }])),
        Reply::json(
            429,
            json!({ "error": { "code": 429, "message": "Resource has been exhausted", "status": "RESOURCE_EXHAUSTED", "details": [{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "0.1s" }] } }),
        ),
        Reply::gemini_parts(json!([{ "text": "Answer after waiting." }])),
        Reply::json(
            400,
            json!({ "error": { "code": 400, "message": "Function call is missing a thought_signature in functionCall parts.", "status": "INVALID_ARGUMENT" } }),
        ),
        Reply::gemini_parts(json!([{ "text": "Answer after signing." }])),
    ]);
    let brain = gemini(&server, "gemini-2.5-flash");
    assert_eq!(brain.chat(&convo(), &[]).unwrap().text, "Answer after more room.");
    assert_eq!(brain.chat(&convo(), &[]).unwrap().text, "Answer after waiting.");
    let call = ToolCall { id: "fc-9".into(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
    let unsigned = json!({ "role": "model", "parts": [{ "functionCall": { "name": "capability", "args": { "id": "system_monitor" }, "id": "fc-9" } }] });
    let mut messages = convo();
    messages.push(ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], raw: Some(unsigned), ..Default::default() });
    messages.push(ChatMessage::tool(&call, "{\"ok\":true}"));
    assert_eq!(brain.chat(&messages, &tools()).unwrap().text, "Answer after signing.");
    let reqs = server.requests();
    assert_eq!(reqs.len(), 6);
    assert_eq!(reqs[1].body["generationConfig"]["maxOutputTokens"], 16384, "the retry gets four times the room");
    assert!(reqs[4].body["contents"][1]["parts"][0].get("thoughtSignature").is_none());
    assert_eq!(reqs[5].body["contents"][1]["parts"][0]["thoughtSignature"], GEMINI_DUMMY_SIGNATURE);
}

#[test]
fn gemini_signs_calls_made_by_another_brain_mid_turn() {
    let server = MockServer::start(vec![Reply::gemini_parts(json!([{ "text": "Picked up where Ollama left off." }]))]);
    // Round one was answered by a local model (synthetic id, no raw turn).
    let call =
        ToolCall { id: kratos_actions::brain::synthetic_call_id(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
    let mut messages = convo();
    messages.push(ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], ..Default::default() });
    messages.push(ChatMessage::tool(&call, "{\"ok\":true,\"summary\":\"CPU 9%\"}"));
    gemini(&server, "gemini-flash-latest").chat(&messages, &tools()).unwrap();
    let contents = server.requests()[0].body["contents"].clone();
    let call_part = &contents[1]["parts"][0];
    assert_eq!(call_part["thoughtSignature"], GEMINI_DUMMY_SIGNATURE);
    assert!(call_part["functionCall"].get("id").is_none(), "ids Gemini never issued are not sent");
    assert!(contents[2]["parts"][0]["functionResponse"].get("id").is_none());
}

#[test]
fn gemini_safety_blocks_become_spoken_replies() {
    let server = MockServer::start(vec![
        Reply::ok(json!({ "promptFeedback": { "blockReason": "SAFETY" } })),
        Reply::ok(json!({ "candidates": [{ "finishReason": "PROHIBITED_CONTENT", "content": { "parts": [] } }] })),
    ]);
    let brain = gemini(&server, "gemini-2.5-flash");
    assert!(brain.chat(&convo(), &[]).unwrap().text.contains("safety filter"));
    assert!(brain.chat(&convo(), &[]).unwrap().text.contains("prohibited content"));
}

#[test]
fn vision_requests_carry_typed_image_parts() {
    let server = MockServer::start(vec![Reply::openai_text("A terminal with a failing build.")]);
    let text = describe_image(&openai(&server, "openai", Some("k")), JPEG.to_vec(), "What's on screen?").unwrap();
    assert_eq!(text, "A terminal with a failing build.");
    let user = server.requests()[0].body["messages"][1].clone();
    assert_eq!(user["content"][0]["type"], "text");
    assert!(user["content"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));

    let server = MockServer::start(vec![Reply::gemini_parts(json!([{ "text": "A code editor." }]))]);
    describe_image(&gemini(&server, "gemini-2.5-flash"), PNG.to_vec(), "").unwrap();
    let parts = server.requests()[0].body["contents"][0]["parts"].clone();
    assert_eq!(parts[0]["text"], "What is on this screen?", "an empty prompt gets a default question");
    assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
    assert!(parts[1]["inlineData"]["data"].as_str().is_some_and(|d| !d.is_empty()));
}

/// A brain that counts calls and fails while `fail` is set.
struct Counting {
    label: String,
    fail: AtomicBool,
    denied: bool,
    calls: AtomicU32,
}

impl Counting {
    fn ok(label: &str) -> Self {
        Self { label: label.into(), fail: AtomicBool::new(false), denied: false, calls: AtomicU32::new(0) }
    }
    fn failing(label: &str) -> Self {
        Self { label: label.into(), fail: AtomicBool::new(true), denied: false, calls: AtomicU32::new(0) }
    }
    fn denying(label: &str) -> Self {
        Self { label: label.into(), fail: AtomicBool::new(false), denied: true, calls: AtomicU32::new(0) }
    }
    fn calls(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Brain for Counting {
    fn label(&self) -> String {
        self.label.clone()
    }
    fn chat(&self, _messages: &[ChatMessage], _tools: &[kratos_actions::brain::ToolSpec]) -> Result<BrainReply> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.denied {
            return Err(KratosError::Denied("policy says no".into()));
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(KratosError::Backend(format!("{} is down", self.label)));
        }
        Ok(BrainReply {
            text: format!("{} here", self.label),
            tool_calls: Vec::new(),
            provider: self.label.clone(),
            raw: None,
            latency_ms: 0.0,
        })
    }
}

#[test]
fn fallback_chain_respects_order_and_cooldown() {
    let primary = Arc::new(Counting::failing("primary"));
    let backup = Arc::new(Counting::ok("backup"));
    let chain = FallbackBrain::new(vec![primary.clone(), backup.clone()]).with_cooldown(Duration::from_millis(250));
    assert_eq!(chain.labels(), vec!["primary", "backup"]);
    assert_eq!(chain.chat(&convo(), &[]).unwrap().provider, "backup");
    assert_eq!((primary.calls(), backup.calls()), (1, 1));
    assert_eq!(chain.cooldowns()[0].1, 1, "rounded up to whole seconds");
    assert_eq!(chain.chat(&convo(), &[]).unwrap().provider, "backup");
    assert_eq!(primary.calls(), 1, "a cooling brain is skipped");
    std::thread::sleep(Duration::from_millis(300));
    primary.fail.store(false, Ordering::SeqCst);
    assert_eq!(chain.chat(&convo(), &[]).unwrap().provider, "primary");
    assert_eq!(primary.calls(), 2, "retried once the cool-down passed");
    assert_eq!(chain.last_used(), "primary");
    assert_eq!(chain.cooldowns()[0].1, 0);
}

#[test]
fn fallback_chain_stops_on_final_errors_and_cools_bad_keys_for_long() {
    let denier = Arc::new(Counting::denying("strict"));
    let backup = Arc::new(Counting::ok("backup"));
    let chain = FallbackBrain::new(vec![denier.clone(), backup.clone()]);
    assert!(matches!(chain.chat(&convo(), &[]), Err(KratosError::Denied(_))));
    assert_eq!(backup.calls(), 0, "a final answer is not retried elsewhere");

    let server = MockServer::start(vec![Reply::json(
        401,
        json!({ "error": { "message": "Incorrect API key provided: sk-bad.", "type": "invalid_request_error", "code": "invalid_api_key" } }),
    )]);
    let chain = FallbackBrain::new(vec![Arc::new(openai(&server, "openai", Some("sk-bad"))), Arc::new(Counting::ok("backup"))]);
    assert_eq!(chain.chat(&convo(), &[]).unwrap().provider, "backup");
    assert!(chain.cooldowns()[0].1 >= 590, "a rejected key is not retried for ten minutes");
    assert_eq!(chain.cooldowns()[1].1, 0);
}

#[test]
fn used_up_gemini_quota_moves_to_another_model_then_says_so_once() {
    let daily = || {
        Reply::json(
            429,
            json!({ "error": { "code": 429, "message": "Quota exceeded", "status": "RESOURCE_EXHAUSTED", "details": [
                { "@type": "type.googleapis.com/google.rpc.QuotaFailure", "violations": [{ "quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier" }] },
                { "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "30s" }
            ] } }),
        )
    };
    let answer = Reply::ok(
        json!({ "candidates": [{ "finishReason": "STOP", "content": { "role": "model", "parts": [{ "text": "Lite here." }] } }] }),
    );
    let server = MockServer::start(vec![daily(), answer, daily()]);
    let primary = Arc::new(gemini(&server, "gemini-flash-latest").with_alternates(&["gemini-flash-lite-latest"]));
    let chain = FallbackBrain::new(vec![primary, Arc::new(Counting::ok("offline"))]);

    let first = chain.chat(&convo(), &tools()).unwrap();
    assert_eq!((first.text.as_str(), first.provider.as_str()), ("Lite here.", "gemini · gemini-flash-lite-latest"));

    let second = chain.chat(&convo(), &tools()).unwrap();
    // the quota comes back at midnight Pacific: in its last hour the notice counts minutes
    let (day, wait) = second.text.split_once(" Full answers are back in about ").unwrap_or_else(|| panic!("{}", second.text));
    let unit = wait.split([' ', ';']).nth(1);
    let expected = if unit == Some("min") { "The Gemini limit is used up for now." } else { "Today's Gemini limit is used up." };
    assert_eq!((day, matches!(unit, Some("h" | "min"))), (expected, true), "{}", second.text);
    let third = chain.chat(&convo(), &tools()).unwrap();
    assert!(!third.text.contains("limit"), "said once: {}", third.text);

    let paths: Vec<String> = server.requests().iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths.len(), 3, "exhausted models are not asked again: {paths:?}");
    assert!(paths[0].contains("gemini-flash-latest:"));
    assert!(paths[1].contains("gemini-flash-lite-latest:"));
    assert!(paths[2].contains("gemini-flash-lite-latest:"), "the daily-quota model stays out until reset");
}

#[test]
fn a_model_switch_mid_turn_survives_signatures_of_the_first_model() {
    let limited = Reply::json(429, json!({ "error": { "message": "Rate limit reached" } })).header("retry-after", "30");
    let foreign = Reply::json(400, json!({ "error": { "code": 400, "message": "Invalid thought signature in function call." } }));
    let answer = Reply::ok(
        json!({ "candidates": [{ "finishReason": "STOP", "content": { "role": "model", "parts": [{ "text": "CPU is calm." }] } }] }),
    );
    let server = MockServer::start(vec![limited, foreign, answer]);
    let brain = gemini(&server, "gemini-flash-latest").with_alternates(&["gemini-flash-lite-latest"]);
    let call = ToolCall { id: "c1".into(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
    let mut messages = convo();
    let raw = json!({ "role": "model", "parts": [{ "functionCall": { "id": "c1", "name": "capability", "args": {"id": "system_monitor"} }, "thoughtSignature": "from-the-first-model" }] });
    messages.push(ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], raw: Some(raw), ..Default::default() });
    messages.push(ChatMessage::tool(&call, "{\"ok\":true,\"summary\":\"CPU 3%\"}"));
    let reply = brain.chat(&messages, &tools()).unwrap();
    assert_eq!(reply.text, "CPU is calm.");
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    let signature = |i: usize| {
        let contents = requests[i].body["contents"].as_array().unwrap();
        contents.iter().find(|c| c["role"] == "model").unwrap()["parts"][0]["thoughtSignature"].clone()
    };
    assert_eq!(signature(1), "from-the-first-model");
    assert_eq!(signature(2), GEMINI_DUMMY_SIGNATURE);
}

#[test]
fn a_model_the_api_does_not_serve_is_skipped() {
    let gone = Reply::json(404, json!({ "error": { "code": 404, "message": "models/gemini-gone is not found for API version v1beta" } }));
    let answer = |text: &str| {
        Reply::ok(json!({ "candidates": [{ "finishReason": "STOP", "content": { "role": "model", "parts": [{ "text": text }] } }] }))
    };
    let server = MockServer::start(vec![gone, answer("one"), answer("two")]);
    let brain = gemini(&server, "gemini-gone").with_alternates(&["gemini-3.8-flash"]);
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().text, "one");
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().provider, "gemini · gemini-3.8-flash");
    let paths: Vec<String> = server.requests().iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths.len(), 3, "the missing model is not asked again: {paths:?}");
}

#[test]
fn an_overloaded_model_hands_the_turn_to_the_next() {
    let busy = || {
        Reply::json(503, json!({ "error": { "code": 503, "message": "This model is currently experiencing high demand." } }))
            .header("retry-after", "0")
    };
    let answer =
        Reply::ok(json!({ "candidates": [{ "finishReason": "STOP", "content": { "role": "model", "parts": [{ "text": "here" }] } }] }));
    let server = MockServer::start(vec![busy(), busy(), answer]);
    let brain = gemini(&server, "gemini-3.8-flash").with_alternates(&["gemini-3.6-flash"]);
    assert_eq!(brain.chat(&convo(), &tools()).unwrap().provider, "gemini · gemini-3.6-flash");
}

#[test]
fn a_busy_model_beside_a_used_up_one_is_not_reported_as_a_day_quota() {
    let busy = || {
        Reply::json(503, json!({ "error": { "code": 503, "message": "This model is currently experiencing high demand." } }))
            .header("retry-after", "0")
    };
    let daily =
        Reply::json(429, json!({ "error": { "code": 429, "message": "Quota exceeded: GenerateRequestsPerDayPerProjectPerModel" } }));
    let server = MockServer::start(vec![busy(), busy(), daily]);
    let brain = gemini(&server, "gemini-3.8-flash").with_alternates(&["gemini-3.6-flash"]);
    let err = brain.chat(&convo(), &tools()).unwrap_err().to_string();
    assert!(err.contains("Gemini is busy") && !err.contains("used up"), "{err}");
}

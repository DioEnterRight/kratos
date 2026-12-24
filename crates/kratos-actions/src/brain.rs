//! Language brains: OpenAI-compatible chat completions (Ollama, LM Studio,
//! OpenAI, DeepSeek, OpenRouter, Groq), Google Gemini, and the offline intent
//! brain. All speak the same tool-calling interface so the agent loop does not
//! care which one answers. A [`FallbackBrain`] chains them: a local model
//! first, a cloud model if a key is present, the offline engine last.
//!
//! Wire formats follow the providers' references:
//! - OpenAI Chat Completions: `tools[].function{name,description,parameters}`,
//!   assistant `tool_calls[{id,type:"function",function{name,arguments}}]`
//!   where `arguments` is a JSON *string*, `role:"tool"` replies carrying
//!   `tool_call_id`, `image_url` parts with base64 data URLs, and
//!   `max_completion_tokens` for OpenAI itself (`max_tokens` is deprecated
//!   there and rejected by reasoning models; other servers still expect it).
//! - Gemini `generateContent`: `systemInstruction`, `contents[{role:user|model,
//!   parts}]`, `functionCall{name,args,id?}` / `functionResponse{name,response,
//!   id?}` parts, `inlineData{mimeType,data}`, the OpenAPI `Schema` subset for
//!   function parameters, and `thoughtSignature`s echoed in the exact part they
//!   arrived on (mandatory for function calls on Gemini 3).

use crate::intent::{self, Intent, IntentContext};
use base64::Engine as _;
use kratos_core::config::{self, BrainConfig, KratosConfig};
use kratos_core::firsthour::NO_KEY;
use kratos_core::presence::Issue;
use kratos_core::{KratosError, Result, Secrets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    #[default]
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// One chat message. `raw` carries a provider-native copy (Gemini model turns
/// with thought signatures) that must be echoed back verbatim.
#[derive(Debug, Clone, Default)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    pub images: Vec<Vec<u8>>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    pub raw: Option<Value>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self { role: Role::System, content: text.into(), ..Default::default() }
    }
    pub fn user(text: impl Into<String>) -> Self {
        Self { role: Role::User, content: text.into(), ..Default::default() }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self { role: Role::Assistant, content: text.into(), ..Default::default() }
    }
    pub fn tool(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_call_id: Some(call.id.clone()),
            tool_name: Some(call.name.clone()),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema (OpenAI dialect). Gemini gets a converted copy.
    pub parameters: Value,
}

#[derive(Debug, Clone)]
pub struct BrainReply {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub provider: String,
    pub raw: Option<Value>,
    pub latency_ms: f32,
}

pub trait Brain: Send + Sync {
    /// "ollama · llama3.2", "gemini · gemini-flash-latest", "offline".
    fn label(&self) -> String;
    fn chat(&self, messages: &[ChatMessage], tools: &[ToolSpec]) -> Result<BrainReply>;
    /// True when the backend accepts images.
    fn vision(&self) -> bool {
        false
    }
    /// Open a pooled connection to the backend ahead of the first request
    /// (see [`crate::netpool`]); returns how long it took. Local engines have
    /// nothing to warm.
    fn prewarm(&self) -> Option<f32> {
        None
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Prefix of tool-call ids KRATOS invents when a backend sends none (Ollama,
/// llama.cpp, the offline engine, reflexes). Gemini only accepts ids it
/// generated itself, so these are never echoed to it.
pub const SYNTHETIC_ID_PREFIX: &str = "kratos_call_";

/// Signature Gemini accepts on function calls it did not generate (a call
/// made by another brain earlier in the same turn, or a replayed reflex).
/// Documented escape hatch for Gemini 3's strict thought-signature validation.
pub const GEMINI_DUMMY_SIGNATURE: &str = "skip_thought_signature_validator";

static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(1);

/// A process-unique synthetic tool-call id.
pub fn synthetic_call_id() -> String {
    format!("{SYNTHETIC_ID_PREFIX}{}", NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed))
}

/// True for ids KRATOS made up (and the legacy reflex id).
pub fn is_synthetic_id(id: &str) -> bool {
    id.is_empty() || id.starts_with(SYNTHETIC_ID_PREFIX) || id == "reflex"
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// MIME type of an encoded image, sniffed from its magic bytes.
pub fn image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/png"
    }
}

/// Loopback endpoints (a local Ollama / LM Studio) never go through a proxy:
/// a corporate `HTTP(S)_PROXY` cannot reach the user's own machine.
fn is_loopback(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_ascii_lowercase()))
        .is_some_and(|h| h == "localhost" || h == "::1" || h == "0.0.0.0" || h.starts_with("127.") || h.ends_with(".localhost"))
}

/// Temperatures are stored as `f32`; send their short decimal form (0.35, not
/// 0.3499999940395355).
fn tidy_temperature(t: f32) -> Value {
    let shortest: f64 = t.to_string().parse().unwrap_or(f64::from(t));
    json!(shortest)
}

/// Is this error worth trying the next brain for (network, timeout, 5xx,
/// auth or quota) rather than a final answer?
fn retriable(err: &KratosError) -> bool {
    matches!(err, KratosError::Backend(_) | KratosError::NotConfigured(_))
}

/// Which thing to tell the owner about a failed model call; `None` for faults
/// that pass by themselves (a busy minute, a server error).
fn classify_trouble(err: &KratosError) -> Option<Issue> {
    let text = err.to_string().to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&[NOT_RUNNING, NOT_INSTALLED]) {
        Some(Issue::LocalModel)
    } else if has(&["401", "403", "api key not valid", "invalid api key", "api_key_invalid", "permission_denied"]) {
        Some(Issue::BadKey)
    } else if has(&["unreachable", "error sending request", "dns", "connect error", "failed to lookup", "network"]) {
        Some(Issue::Offline)
    } else {
        None
    }
}

/// Phrases of the two local-server states that will not fix themselves.
const NOT_RUNNING: &str = "is not running";
const NOT_INSTALLED: &str = "is not installed";

fn not_running(base_url: &str) -> String {
    format!("the local model server {NOT_RUNNING} at {base_url}")
}

fn not_installed(model: &str) -> String {
    format!("the local model {model} {NOT_INSTALLED} in Ollama (KRATOS never downloads it)")
}

/// The model the local server is asked for: `brain.model` when the owner set
/// one, else `brain.local_model_name`.
fn local_model_choice(b: &BrainConfig) -> &str {
    if b.model == "llama3.2" {
        &b.local_model_name
    } else {
        &b.model
    }
}

/// Why the switched-on local model cannot answer: `plain` is for the owner
/// (toast), `detail` carries the address or full tag (log, doctor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProblem {
    pub plain: String,
    pub detail: String,
}

/// "qwen3.5:4b-q4_K_M" → "qwen3.5:4b": the quantization suffix means nothing to the owner.
fn short_tag(model: &str) -> &str {
    model.split("-q").next().unwrap_or(model)
}

/// With the local model switched on: what stops it from answering, if anything.
/// Asks the server which models it has (2 s budget); never downloads.
pub fn local_model_problem(b: &BrainConfig) -> Option<LocalProblem> {
    let provider = b.provider.to_ascii_lowercase();
    if !b.local_model || !matches!(provider.as_str(), "auto" | "ollama") || !is_loopback(&b.base_url) {
        return None;
    }
    let model = if provider == "ollama" { b.model.as_str() } else { local_model_choice(b) };
    let url = format!("{}/models", b.base_url.trim_end_matches('/'));
    let listed = crate::netpool::shared(true, Duration::from_secs(1))
        .ok()
        .and_then(|c| c.get(url).timeout(Duration::from_secs(2)).send().ok())
        .and_then(|r| r.json::<Value>().ok());
    let Some(listed) = listed else {
        return Some(LocalProblem {
            plain: "Ollama isn't running, so I can't use the local model.".into(),
            detail: not_running(&b.base_url),
        });
    };
    (!has_model(&listed, model)).then(|| LocalProblem {
        plain: format!("The local model {} isn't installed in Ollama.", short_tag(model)),
        detail: not_installed(model),
    })
}

/// Is `model` in an OpenAI-style model list? A name without a tag means `:latest`.
fn has_model(listed: &Value, model: &str) -> bool {
    let full = |m: &str| if m.contains(':') { m.to_string() } else { format!("{m}:latest") };
    listed
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|all| all.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).any(|id| full(id) == full(model)))
}

/// Did the provider turn the key down? (`lower` is the lower-cased error.)
fn key_refused(lower: &str) -> bool {
    ["http 401", "http 403", "api_key_invalid", "api key not valid", "invalid api key", "incorrect api key"]
        .iter()
        .any(|sign| lower.contains(sign))
}

/// Why a model that is set up did not answer, in one sentence for the owner.
fn plain_trouble(err: &KratosError) -> &'static str {
    let lower = err.to_string().to_lowercase();
    if lower.contains(NOT_RUNNING) {
        "The local model server isn't running."
    } else if lower.contains(NOT_INSTALLED) {
        "The local model isn't installed."
    } else if lower.contains(OUT_OF_ROOM) {
        "The model ran out of room before it answered; raise max_tokens or ask for less at once."
    } else if key_refused(&lower) {
        "The model provider refused the API key; check it in Settings."
    } else if ["http 402", "insufficient balance", "exceeded your current quota"].iter().any(|sign| lower.contains(sign)) {
        "The model provider says the account has no credit left."
    } else if ["http 429", "http 503", "http 529"].iter().any(|sign| lower.contains(sign)) {
        "The language model is busy right now; try again in a minute."
    } else {
        UNREACHABLE
    }
}

/// The model spent its whole output limit without an answer. The provider is fine.
const OUT_OF_ROOM: &str = "ran out of tokens before answering";
const UNREACHABLE: &str = "I can't reach a language model right now.";

/// Wait before a retry, in short slices: a Stop ends it at once.
fn retry_pause(wait: Duration) -> Result<()> {
    let until = Instant::now() + wait;
    loop {
        kratos_core::fence::check()?;
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// How long the fallback chain should skip a brain after `err`.
fn cooldown_for(err: &KratosError, default: Duration) -> Duration {
    let text = err.to_string();
    let lower = text.to_lowercase();
    if lower.contains(OUT_OF_ROOM) {
        return Duration::ZERO;
    }
    if lower.contains(NOT_RUNNING) || lower.contains(NOT_INSTALLED) {
        // Only the owner can change this: one log line, then leave it be.
        return Duration::from_secs(600);
    }
    if key_refused(&lower) {
        // A bad key does not fix itself; do not hammer the provider.
        return Duration::from_secs(600);
    }
    if let Some(pos) = lower.find("retry after ") {
        let digits: String = lower[pos + "retry after ".len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(secs) = digits.parse::<u64>() {
            return Duration::from_secs(secs.clamp(5, 600));
        }
    }
    default
}

/// Retry delay advertised by a 429/503: `retry-after-ms`, `retry-after`
/// (seconds) or Gemini's `google.rpc.RetryInfo.retryDelay` ("17s", "1.5s").
fn retry_after(headers: &reqwest::header::HeaderMap, body: &str) -> Option<Duration> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).map(str::to_string);
    if let Some(ms) = header("retry-after-ms").and_then(|v| v.parse::<f64>().ok()) {
        return Some(Duration::from_secs_f64((ms / 1000.0).max(0.0)));
    }
    if let Some(secs) = header("retry-after").and_then(|v| v.parse::<f64>().ok()) {
        return Some(Duration::from_secs_f64(secs.max(0.0)));
    }
    let value: Value = serde_json::from_str(body).ok()?;
    let details = value.pointer("/error/details")?.as_array()?;
    details.iter().find_map(|d| {
        let delay = d.get("retryDelay")?.as_str()?;
        let secs: f64 = delay.trim_end_matches('s').parse().ok()?;
        Some(Duration::from_secs_f64(secs.max(0.0)))
    })
}

/// Short human error for a failed HTTP exchange, including the retry hint
/// the fallback chain uses for its cool-down.
fn http_error(label: &str, status: u16, delay: Option<Duration>, body: &str) -> KratosError {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| v.get("error").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| body.to_string());
    let snippet = crate::host::truncate(message.trim(), 300);
    match (status, delay) {
        (429, Some(d)) => {
            KratosError::Backend(format!("{label} is rate limited (HTTP 429); retry after {}s: {snippet}", d.as_secs().max(1)))
        }
        (429, None) => KratosError::Backend(format!("{label} is rate limited (HTTP 429): {snippet}")),
        (_, Some(d)) => KratosError::Backend(format!("{label} returned HTTP {status}; retry after {}s: {snippet}", d.as_secs().max(1))),
        _ => KratosError::Backend(format!("{label} returned HTTP {status}: {snippet}")),
    }
}

/// Longest delay a request is retried in-line instead of falling back.
const INLINE_RETRY_LIMIT: Duration = Duration::from_secs(3);

/// The Gemini model used when the owner names none. Free tier.
pub const GEMINI_DEFAULT: &str = "gemini-4-hydrogen";

/// Free-tier Gemini models, each with its own quota, tried in this order when
/// the configured one is rate limited or not served (limits are counted per
/// model). Best first, the light ones last. Paid-only models never go here.
pub const GEMINI_ALTERNATES: &[&str] =
    &["gemini-3.8-flash", "gemini-3.6-flash", "gemini-helium", "gemini-3.5-flash-lite", "gemini-3.1-flash-lite"];

/// How long a model the API does not serve is left alone.
const NOT_SERVED_PAUSE: Duration = Duration::from_secs(24 * 3600);
/// And how long one that answers "high demand" (503) is skipped.
const OVERLOADED_PAUSE: Duration = Duration::from_secs(60);

/// A wait at least this long is reported as a used-up quota, not a busy minute.
const QUOTA_WAIT: Duration = Duration::from_secs(300);

/// Marker the fallback chain looks for to tell the owner about a used-up limit.
const QUOTA_USED_UP: &str = "limit is used up";

/// Whether a limit that returns in `left` is the day's quota: hours away, or
/// back at midnight Pacific even when that is only minutes from now (a day's
/// quota never pauses for less than [`QUOTA_WAIT`]).
fn is_day_quota(left: Duration, now: chrono::DateTime<chrono::Utc>) -> bool {
    left >= Duration::from_secs(3600) || left.abs_diff(until_pacific_midnight(now).max(QUOTA_WAIT)) <= Duration::from_secs(90)
}

/// Seconds until the next midnight Pacific time, when Gemini's daily quotas
/// reset (US daylight saving: second Sunday of March to first of November).
fn until_pacific_midnight(now: chrono::DateTime<chrono::Utc>) -> Duration {
    use chrono::{Datelike as _, NaiveDate, Weekday};
    let day = |month: u32, nth: u8, hour: u32| {
        NaiveDate::from_weekday_of_month_opt(now.year(), month, Weekday::Sun, nth).and_then(|d| d.and_hms_opt(hour, 0, 0))
    };
    let summer = matches!((day(3, 2, 10), day(11, 1, 9)), (Some(a), Some(b)) if now.naive_utc() >= a && now.naive_utc() < b);
    let offset: i64 = if summer { 7 * 3600 } else { 8 * 3600 };
    let local = now.timestamp() - offset;
    Duration::from_secs((86_400 - local.rem_euclid(86_400)) as u64)
}

/// How long a rate-limited model stays unusable: the advertised delay, or
/// until the daily reset when the failed quota is a per-day one.
fn rate_pause(delay: Option<Duration>, body: &str, now: chrono::DateTime<chrono::Utc>) -> Duration {
    let delay = delay.unwrap_or(Duration::from_secs(60));
    if body.contains("PerDay") {
        // at least as long as a used-up quota is reported: clocks differ around the reset
        delay.max(until_pacific_midnight(now)).max(QUOTA_WAIT)
    } else {
        delay
    }
}

/// "5 h" / "12 min", rounded up.
fn coarse_wait(wait: Duration) -> String {
    let secs = wait.as_secs().max(1);
    if secs >= 3600 {
        format!("{} h", secs.div_ceil(3600))
    } else {
        format!("{} min", secs.div_ceil(60))
    }
}

/// The wait carried by a used-up-quota error.
fn quota_wait(err: &KratosError) -> Option<Duration> {
    let text = err.to_string();
    let rest = text.split(QUOTA_USED_UP).nth(1)?;
    let digits: String = rest.split("retry after ").nth(1)?.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().map(Duration::from_secs)
}

/// Decode tool-call arguments from any backend: a JSON object, a JSON string
/// (OpenAI), a double-encoded string, an empty string, fenced JSON or JSON
/// followed by junk. Unparseable text is kept under `"raw"` together with
/// `"_malformed": true` so the agent can ask the model to try again.
pub fn parse_arguments(raw: &Value) -> Value {
    match raw {
        Value::Null => json!({}),
        Value::String(s) => parse_argument_text(s, 0),
        other => other.clone(),
    }
}

fn parse_argument_text(s: &str, depth: u8) -> Value {
    let t = s.trim();
    if t.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(t) {
        Ok(Value::String(inner)) if depth == 0 => return parse_argument_text(&inner, 1),
        Ok(Value::Null) => return json!({}),
        Ok(v) => return v,
        Err(_) => {}
    }
    let unfenced = strip_fences(t);
    if unfenced != t {
        if let Ok(v) = serde_json::from_str::<Value>(unfenced) {
            return v;
        }
    }
    if let (Some(start), Some(end)) = (t.find('{'), t.rfind('}')) {
        if start < end {
            if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&t[start..=end]) {
                return v;
            }
        }
    }
    json!({ "raw": s, "_malformed": true })
}

/// Remove a surrounding Markdown code fence (```json … ```).
fn strip_fences(text: &str) -> &str {
    let t = text.trim();
    let Some(rest) = t.strip_prefix("```") else { return t };
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

/// Drop `<think>…</think>` reasoning that some local models (Qwen3,
/// DeepSeek-R1) print in `content`; an unterminated block means the answer
/// never started.
pub fn strip_think(text: &str) -> String {
    let mut out = text.to_string();
    // Templates that omit the opening tag leave a lone closing tag.
    if !out.contains("<think>") {
        if let Some(pos) = out.rfind("</think>") {
            out = out[pos + "</think>".len()..].to_string();
        }
    }
    while let Some(start) = out.find("<think>") {
        match out[start..].find("</think>") {
            Some(rel) => {
                let end = start + rel + "</think>".len();
                out.replace_range(start..end, "");
            }
            None => {
                out.truncate(start);
                break;
            }
        }
    }
    out.trim().to_string()
}

/// Gemini wants an object for `args`/`response`.
fn as_object(value: &Value, key: &str) -> Value {
    match value {
        Value::Object(_) => value.clone(),
        Value::Null => json!({}),
        other => {
            let mut map = serde_json::Map::new();
            map.insert(key.to_string(), other.clone());
            Value::Object(map)
        }
    }
}

/// A tool call some local models print instead of using `tool_calls`
/// (llama.cpp / LM Studio without a tool template, Hermes and Qwen
/// `<tool_call>` tags, or a bare JSON object). Only names of offered tools
/// are accepted, so ordinary JSON in an answer is left alone.
fn extract_inline_tool_calls(text: &str, tools: &[ToolSpec]) -> (String, Vec<ToolCall>) {
    if tools.is_empty() || text.trim().is_empty() {
        return (text.to_string(), Vec::new());
    }
    let known = |name: &str| tools.iter().any(|t| t.name == name);
    let to_call = |v: &Value| -> Option<ToolCall> {
        let name = v.get("name").and_then(Value::as_str)?;
        if !known(name) {
            return None;
        }
        let args = v.get("arguments").or_else(|| v.get("parameters")).or_else(|| v.get("args")).cloned().unwrap_or(Value::Null);
        Some(ToolCall { id: synthetic_call_id(), name: name.to_string(), arguments: parse_arguments(&args) })
    };
    let mut calls = Vec::new();
    let mut rest = text.to_string();
    while let Some(start) = rest.find("<tool_call>") {
        let Some(rel) = rest[start..].find("</tool_call>") else { break };
        let end = start + rel + "</tool_call>".len();
        let inner = rest[start + "<tool_call>".len()..start + rel].trim().to_string();
        if let Some(call) = serde_json::from_str::<Value>(strip_fences(&inner)).ok().as_ref().and_then(to_call) {
            calls.push(call);
        }
        rest.replace_range(start..end, "");
    }
    if !calls.is_empty() {
        return (rest.trim().to_string(), calls);
    }
    match serde_json::from_str::<Value>(strip_fences(text)) {
        Ok(v @ Value::Object(_)) => match to_call(&v) {
            Some(call) => (String::new(), vec![call]),
            None => (text.to_string(), Vec::new()),
        },
        Ok(Value::Array(items)) => {
            let parsed: Vec<ToolCall> = items.iter().filter_map(to_call).collect();
            if !parsed.is_empty() && parsed.len() == items.len() {
                (String::new(), parsed)
            } else {
                (text.to_string(), Vec::new())
            }
        }
        _ => (text.to_string(), Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// OpenAI-compatible
// ---------------------------------------------------------------------------

pub struct OpenAiCompatible {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    api_key: Option<String>,
    pub temperature: f32,
    pub max_tokens: u32,
    timeout: Duration,
    connect_timeout: Duration,
    client: OnceLock<reqwest::blocking::Client>,
    /// Set once the server answered "this model does not support tools".
    no_tools: AtomicBool,
    /// Set once the server rejected a non-default temperature.
    no_temperature: AtomicBool,
}

/// Request knobs adjusted when a server rejects a parameter.
#[derive(Clone, Copy)]
struct OaiParams {
    tools: bool,
    temperature: bool,
    max_field: &'static str,
}

impl OpenAiCompatible {
    pub fn new(provider: &str, base_url: &str, model: &str, api_key: Option<String>, cfg: &BrainConfig) -> Self {
        let local = is_loopback(base_url);
        Self {
            provider: provider.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key: api_key.filter(|k| !k.trim().is_empty()),
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            timeout: Duration::from_secs(cfg.request_timeout_secs.max(5)),
            // A local server that is not running refuses instantly; keep the
            // connect budget small so the fallback chain stays snappy.
            connect_timeout: if local { Duration::from_millis(1200) } else { Duration::from_secs(8) },
            client: OnceLock::new(),
            no_tools: AtomicBool::new(false),
            no_temperature: AtomicBool::new(false),
        }
    }

    fn client(&self) -> Result<&reqwest::blocking::Client> {
        if let Some(c) = self.client.get() {
            return Ok(c);
        }
        let built = crate::netpool::shared(is_loopback(&self.base_url), self.connect_timeout)?;
        Ok(self.client.get_or_init(|| built))
    }

    fn encode_messages(messages: &[ChatMessage]) -> Vec<Value> {
        messages
            .iter()
            .map(|m| match m.role {
                Role::System => json!({ "role": "system", "content": m.content }),
                Role::User if !m.images.is_empty() => {
                    let mut parts = Vec::new();
                    if !m.content.trim().is_empty() {
                        parts.push(json!({ "type": "text", "text": m.content }));
                    }
                    for img in &m.images {
                        parts.push(
                            json!({ "type": "image_url", "image_url": { "url": format!("data:{};base64,{}", image_mime(img), b64(img)) } }),
                        );
                    }
                    json!({ "role": "user", "content": parts })
                }
                Role::User => json!({ "role": "user", "content": m.content }),
                Role::Assistant if !m.tool_calls.is_empty() => json!({
                    "role": "assistant",
                    "content": if m.content.is_empty() { Value::Null } else { Value::String(m.content.clone()) },
                    "tool_calls": m.tool_calls.iter().map(|c| json!({
                        "id": c.id, "type": "function",
                        "function": { "name": c.name, "arguments": c.arguments.to_string() }
                    })).collect::<Vec<_>>()
                }),
                Role::Assistant => json!({ "role": "assistant", "content": m.content }),
                Role::Tool => json!({ "role": "tool", "tool_call_id": m.tool_call_id.clone().unwrap_or_default(), "content": m.content }),
            })
            .collect()
    }

    /// The same conversation for a model without tool support: earlier tool
    /// calls and results become plain text so the server accepts them.
    fn encode_messages_flat(messages: &[ChatMessage]) -> Vec<Value> {
        let flat: Vec<ChatMessage> = messages
            .iter()
            .map(|m| match m.role {
                Role::Assistant if !m.tool_calls.is_empty() => {
                    let calls: Vec<String> = m.tool_calls.iter().map(|c| format!("{} {}", c.name, c.arguments)).collect();
                    let content = format!("{} [used tools: {}]", m.content, calls.join("; ")).trim().to_string();
                    ChatMessage::assistant(content)
                }
                Role::Tool => {
                    ChatMessage::user(format!("Tool result ({}): {}", m.tool_name.clone().unwrap_or_else(|| "tool".into()), m.content))
                }
                _ => m.clone(),
            })
            .collect();
        Self::encode_messages(&flat)
    }

    /// OpenAI's reasoning models: what they think counts against the limit.
    fn thinks(&self) -> bool {
        let model = self.model.to_lowercase();
        self.provider == "openai" && ["gpt-5", "o1", "o3", "o4"].iter().any(|m| model.starts_with(m))
    }

    fn output_budget(&self) -> u32 {
        if self.thinks() {
            thinking_budget(self.max_tokens)
        } else {
            self.max_tokens
        }
    }

    fn body(&self, messages: &[ChatMessage], tools: &[ToolSpec], p: OaiParams, budget: u32) -> Value {
        let send_tools = p.tools && !tools.is_empty();
        let encoded = if send_tools { Self::encode_messages(messages) } else { Self::encode_messages_flat(messages) };
        let mut body = json!({ "model": self.model, "messages": encoded, "stream": false });
        if self.provider == "ollama" && self.model.starts_with("qwen3") {
            // A small thinking model would spend the reply budget on reasoning.
            body["reasoning_effort"] = json!("none");
        }
        if p.temperature {
            body["temperature"] = tidy_temperature(self.temperature);
        }
        if !p.max_field.is_empty() {
            body[p.max_field] = json!(budget);
        }
        if send_tools {
            // `tool_choice` is left out: "auto" is the documented default
            // whenever tools are present, and Ollama does not accept it.
            body["tools"] = Value::Array(
                tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } })).collect(),
            );
        }
        body
    }

    fn post(&self, body: &Value) -> Result<(u16, reqwest::header::HeaderMap, String)> {
        let mut req = self.client()?.post(format!("{}/chat/completions", self.base_url)).timeout(self.timeout).json(body);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().map_err(|e| {
            if e.is_connect() && is_loopback(&self.base_url) {
                return KratosError::Backend(not_running(&self.base_url));
            }
            KratosError::Backend(format!("{} unreachable at {}: {e}", self.provider, self.base_url))
        })?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let text = resp.text().unwrap_or_default();
        Ok((status, headers, text))
    }

    /// POST with in-line recovery: unsupported parameters are dropped or
    /// renamed, a model without tool support is retried bare (and
    /// remembered), and a short advertised rate-limit delay is waited out.
    /// Returns the parsed response and whether tools were sent.
    fn request(&self, messages: &[ChatMessage], tools: &[ToolSpec], budget: u32) -> Result<(Value, bool)> {
        let mut p = OaiParams {
            tools: !tools.is_empty() && !self.no_tools.load(Ordering::Relaxed),
            temperature: !self.no_temperature.load(Ordering::Relaxed),
            max_field: if self.provider == "openai" { "max_completion_tokens" } else { "max_tokens" },
        };
        let mut tried_max: Vec<&'static str> = Vec::new();
        let mut waited = false;
        for _ in 0..6 {
            // no further request for a turn that was stopped meanwhile
            kratos_core::fence::check()?;
            let (status, headers, text) = self.post(&self.body(messages, tools, p, budget))?;
            if (200..300).contains(&status) {
                let value: Value =
                    serde_json::from_str(&text).map_err(|e| KratosError::Backend(format!("{} sent invalid JSON: {e}", self.provider)))?;
                return Ok((value, p.tools && !tools.is_empty()));
            }
            let lower = text.to_lowercase();
            if status == 400 || status == 422 {
                let unsupported = lower.contains("unsupported")
                    || lower.contains("not support")
                    || lower.contains("does not support")
                    || lower.contains("not allowed")
                    || lower.contains("unrecognized")
                    || lower.contains("unknown");
                if p.temperature && lower.contains("temperature") {
                    p.temperature = false;
                    self.no_temperature.store(true, Ordering::Relaxed);
                    continue;
                }
                if !p.max_field.is_empty() && lower.contains(p.max_field) && unsupported {
                    tried_max.push(p.max_field);
                    p.max_field = match p.max_field {
                        "max_tokens" if !tried_max.contains(&"max_completion_tokens") => "max_completion_tokens",
                        "max_completion_tokens" if !tried_max.contains(&"max_tokens") => "max_tokens",
                        _ => "",
                    };
                    continue;
                }
                let tools_unsupported = !lower.contains("tool_call_id")
                    && lower.contains("support")
                    && (lower.contains("tools")
                        || lower.contains("tool use")
                        || lower.contains("tool calling")
                        || lower.contains("function calling"));
                if p.tools && tools_unsupported {
                    p.tools = false;
                    self.no_tools.store(true, Ordering::Relaxed);
                    continue;
                }
            }
            let delay = retry_after(&headers, &text);
            if matches!(status, 429 | 500 | 502 | 503 | 504) && !waited {
                match delay {
                    Some(d) if d <= INLINE_RETRY_LIMIT => {
                        retry_pause(d)?;
                        waited = true;
                        continue;
                    }
                    None if status != 429 => {
                        retry_pause(Duration::from_millis(400))?;
                        waited = true;
                        continue;
                    }
                    _ => {}
                }
            }
            if status == 404 && self.provider == "ollama" && text.to_lowercase().contains("model") {
                return Err(KratosError::Backend(not_installed(&self.model)));
            }
            return Err(http_error(&self.provider, status, delay, &text));
        }
        Err(KratosError::Backend(format!("{} kept rejecting the request", self.provider)))
    }
}

/// Room for a model whose thinking counts against its output limit.
fn thinking_budget(max_tokens: u32) -> u32 {
    max_tokens.max(256).saturating_mul(4).clamp(2048, 32_768)
}

/// `content` as a string, whether the server sent a string or an array of
/// `{type:"text", text}` parts.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(""),
        _ => String::new(),
    }
}

impl Brain for OpenAiCompatible {
    fn label(&self) -> String {
        format!("{} · {}", self.provider, self.model)
    }

    fn prewarm(&self) -> Option<f32> {
        crate::netpool::prewarm(&self.base_url, is_loopback(&self.base_url), self.connect_timeout).ok()
    }

    fn vision(&self) -> bool {
        let m = self.model.to_lowercase();
        let cloud_multimodal = !is_loopback(&self.base_url)
            && ["gpt-4", "gpt-5", "o3", "o4", "vision", "llama-4", "pixtral", "gemma-4", "qwen3.8", "qwen-3.8", "qwen3.7"]
                .iter()
                .any(|k| m.contains(k));
        cloud_multimodal
            || ["vision", "llava", "vl", "gemma3", "minicpm-v", "moondream", "llama4", "mistral-small3"].iter().any(|k| m.contains(k))
    }

    fn chat(&self, messages: &[ChatMessage], tools: &[ToolSpec]) -> Result<BrainReply> {
        let started = Instant::now();
        let budget = self.output_budget();
        let (mut value, mut tools_sent) = self.request(messages, tools, budget)?;
        // the whole budget went into thinking: once more with room to answer
        let silent = value.pointer("/choices/0/finish_reason").and_then(Value::as_str) == Some("length")
            && content_text(value.pointer("/choices/0/message/content")).trim().is_empty()
            && value.pointer("/choices/0/message/tool_calls").is_none_or(|c| c.as_array().is_none_or(Vec::is_empty));
        if silent && self.thinks() {
            (value, tools_sent) = self.request(messages, tools, budget.saturating_mul(4).min(65_536))?;
        }
        if let Some(err) = value.get("error").filter(|e| !e.is_null()) {
            let message = err.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| err.to_string());
            return Err(KratosError::Backend(format!("{} error: {}", self.provider, crate::host::truncate(&message, 300))));
        }
        let choice = value.pointer("/choices/0").cloned().unwrap_or(Value::Null);
        if choice.is_null() {
            return Err(KratosError::Backend(format!("{} returned no choices", self.provider)));
        }
        let msg = choice.get("message").cloned().unwrap_or(Value::Null);
        let finish = choice.get("finish_reason").and_then(Value::as_str).unwrap_or("");
        let mut text = strip_think(&content_text(msg.get("content")));
        let mut tool_calls: Vec<ToolCall> = msg
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|c| {
                        let name =
                            c.pointer("/function/name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty())?.to_string();
                        let id = c
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(synthetic_call_id);
                        Some(ToolCall { id, name, arguments: parse_arguments(c.pointer("/function/arguments").unwrap_or(&Value::Null)) })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if tool_calls.is_empty() && tools_sent {
            let (rest, inline) = extract_inline_tool_calls(&text, tools);
            if !inline.is_empty() {
                text = rest;
                tool_calls = inline;
            }
        }
        if text.is_empty() && tool_calls.is_empty() {
            if let Some(refusal) = msg.get("refusal").and_then(Value::as_str).filter(|r| !r.trim().is_empty()) {
                text = refusal.trim().to_string();
            } else if finish == "content_filter" {
                text = "Blocked by provider filter.".into();
            } else if finish == "length" {
                return Err(KratosError::Backend(format!("{} {OUT_OF_ROOM} (finish_reason length)", self.provider)));
            } else {
                return Err(KratosError::Backend(format!("{} returned an empty reply", self.provider)));
            }
        }
        if finish == "length" && tool_calls.is_empty() {
            // never pass a cut answer off as a complete one
            text = format!("{}… That is as far as this answer fits; say \"go on\" for the rest.", text.trim_end());
        }
        Ok(BrainReply { text, tool_calls, provider: self.label(), raw: None, latency_ms: started.elapsed().as_secs_f32() * 1000.0 })
    }
}

// ---------------------------------------------------------------------------
// Gemini (REST generateContent)
// ---------------------------------------------------------------------------

pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";

pub struct GeminiRest {
    pub model: String,
    api_key: String,
    pub temperature: f32,
    pub max_tokens: u32,
    timeout: Duration,
    base_url: String,
    client: OnceLock<reqwest::blocking::Client>,
    /// Cleared once the API rejected `thinkingConfig` for this model.
    thinking_ok: AtomicBool,
    /// Other models tried when `model` is rate limited.
    alternates: Vec<String>,
    /// Skipped models: until when, and whether that is for a quota (else the
    /// API does not serve the model).
    cooling: Mutex<Vec<(String, Instant, bool)>>,
}

/// `Schema` fields the Gemini API accepts (OpenAPI 3.0 subset). Anything else
/// (`additionalProperties`, `$schema`, `const`, `oneOf`, `examples`, …) is a
/// 400 "Unknown name" error, so conversion works from an allow-list.
const GEMINI_SCHEMA_FIELDS: &[&str] = &[
    "type",
    "format",
    "title",
    "description",
    "nullable",
    "enum",
    "items",
    "maxItems",
    "minItems",
    "properties",
    "required",
    "minProperties",
    "maxProperties",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "pattern",
    "example",
    "anyOf",
    "propertyOrdering",
];

/// One Gemini function declaration. Tools without parameters omit
/// `parameters` (Gemini rejects an OBJECT with no properties).
pub fn gemini_declaration(t: &ToolSpec) -> Value {
    let empty = t.parameters.get("type").and_then(Value::as_str) == Some("object")
        && t.parameters.get("properties").and_then(Value::as_object).is_none_or(|p| p.is_empty());
    if empty {
        json!({ "name": t.name, "description": t.description })
    } else {
        json!({ "name": t.name, "description": t.description, "parameters": gemini_schema(&t.parameters) })
    }
}

/// Convert an OpenAI-dialect JSON schema into the OpenAPI subset Gemini
/// accepts: free-form objects (no properties) become JSON-encoded strings,
/// `type` arrays become `nullable`, `const` becomes a one-value `enum`,
/// `oneOf` becomes `anyOf`, `examples` becomes `example`, non-string enums
/// move into the description and unknown keywords are dropped.
pub fn gemini_schema(schema: &Value) -> Value {
    let Some(obj) = schema.as_object() else { return schema.clone() };
    let mut obj = obj.clone();
    // `"type": ["string", "null"]` → `"type": "string", "nullable": true`.
    if let Some(Value::Array(types)) = obj.get("type").cloned() {
        let names: Vec<&str> = types.iter().filter_map(Value::as_str).collect();
        let primary = names.iter().find(|t| **t != "null").copied().unwrap_or("string");
        obj.insert("type".into(), json!(primary));
        if names.contains(&"null") {
            obj.insert("nullable".into(), json!(true));
        }
    }
    if let Some(c) = obj.remove("const") {
        obj.entry("enum").or_insert_with(|| json!([c]));
    }
    if let Some(one) = obj.remove("oneOf") {
        obj.entry("anyOf").or_insert(one);
    }
    if let Some(Value::Array(examples)) = obj.remove("examples") {
        if let Some(first) = examples.into_iter().next() {
            obj.entry("example").or_insert(first);
        }
    }
    let ty = obj.get("type").and_then(Value::as_str).unwrap_or("").to_string();
    let props = obj.get("properties").and_then(Value::as_object);
    if ty == "object" && props.is_none_or(|p| p.is_empty()) {
        let desc = obj.get("description").and_then(Value::as_str).unwrap_or("");
        return json!({ "type": "string", "description": format!("{desc} (JSON-encoded object)").trim().to_string() });
    }
    let mut out = serde_json::Map::new();
    for (k, v) in &obj {
        if !GEMINI_SCHEMA_FIELDS.contains(&k.as_str()) {
            continue;
        }
        match k.as_str() {
            "properties" => {
                let converted: serde_json::Map<String, Value> =
                    v.as_object().map(|m| m.iter().map(|(pk, pv)| (pk.clone(), gemini_schema(pv))).collect()).unwrap_or_default();
                out.insert(k.clone(), Value::Object(converted));
            }
            "items" => {
                out.insert(k.clone(), gemini_schema(v));
            }
            "anyOf" => {
                let variants: Vec<Value> = v.as_array().map(|a| a.iter().map(gemini_schema).collect()).unwrap_or_default();
                out.insert(k.clone(), Value::Array(variants));
            }
            "enum" => {
                let values = v.as_array().cloned().unwrap_or_default();
                if ty.is_empty() || ty == "string" {
                    let strings: Vec<Value> =
                        values.iter().map(|e| e.as_str().map(|s| json!(s)).unwrap_or_else(|| json!(e.to_string()))).collect();
                    out.insert(k.clone(), Value::Array(strings));
                } else if !values.is_empty() {
                    // Gemini only takes string enums; keep the hint in prose.
                    let listed: Vec<String> = values.iter().map(|e| e.to_string()).collect();
                    let desc = obj.get("description").and_then(Value::as_str).unwrap_or("");
                    out.insert("description".into(), json!(format!("{desc} (one of {})", listed.join(", ")).trim().to_string()));
                }
            }
            "description" if out.contains_key("description") => {}
            "format" => {
                let ok = matches!(
                    (ty.as_str(), v.as_str().unwrap_or("")),
                    ("string", "enum" | "date-time") | ("integer", "int32" | "int64") | ("number", "float" | "double")
                );
                if ok {
                    out.insert(k.clone(), v.clone());
                }
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    // `required` may only name properties that survived.
    if let (Some(Value::Array(required)), Some(Value::Object(properties))) = (out.get("required").cloned(), out.get("properties").cloned())
    {
        let kept: Vec<Value> = required.into_iter().filter(|r| r.as_str().is_some_and(|name| properties.contains_key(name))).collect();
        if kept.is_empty() {
            out.remove("required");
        } else {
            out.insert("required".into(), Value::Array(kept));
        }
    }
    Value::Object(out)
}

impl GeminiRest {
    pub fn new(model: &str, api_key: String, cfg: &BrainConfig) -> Self {
        let model = model.trim_start_matches("models/").to_string();
        Self {
            model,
            api_key,
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            timeout: Duration::from_secs(cfg.request_timeout_secs.max(5)),
            base_url: GEMINI_API_BASE.to_string(),
            client: OnceLock::new(),
            thinking_ok: AtomicBool::new(true),
            alternates: Vec::new(),
            cooling: Mutex::new(Vec::new()),
        }
    }

    /// Fall over to these models (own quota each) on HTTP 429.
    pub fn with_alternates(mut self, models: &[&str]) -> Self {
        self.alternates = models.iter().filter(|m| **m != self.model).map(|m| (*m).to_string()).collect();
        self
    }

    /// Remaining cool-down of `model`, if any.
    fn cooling_for(&self, model: &str) -> Option<Duration> {
        let cooling = self.cooling.lock().unwrap_or_else(|p| p.into_inner());
        let until = cooling.iter().find(|(m, _, _)| m == model)?.1;
        Some(until.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero())
    }

    fn cool(&self, model: &str, pause: Duration, quota: bool) {
        let mut cooling = self.cooling.lock().unwrap_or_else(|p| p.into_inner());
        cooling.retain(|(m, _, _)| m != model);
        cooling.push((model.to_string(), Instant::now() + pause, quota));
    }

    /// The configured model, else the first alternate that is not cooling down.
    fn ready_model(&self) -> Option<String> {
        std::iter::once(&self.model).chain(&self.alternates).find(|m| self.cooling_for(m).is_none()).cloned()
    }

    /// Every model is cooling down: say what is true about the shortest wait.
    /// A model that is only overloaded for a minute is not a used-up quota.
    fn exhausted(&self) -> KratosError {
        let soonest = {
            let cooling = self.cooling.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            let waits = cooling.iter().map(|(_, until, quota)| (until.saturating_duration_since(now), *quota));
            waits.filter(|(wait, quota)| *quota || *wait <= OVERLOADED_PAUSE).min()
        };
        let Some((wait, quota)) = soonest else {
            return KratosError::Backend("Gemini has no configured model available right now".into());
        };
        let secs = wait.as_secs().max(1);
        KratosError::Backend(if !quota {
            format!("Gemini is busy (HTTP 503); retry after {secs}s")
        } else if wait >= QUOTA_WAIT {
            format!("the Gemini {QUOTA_USED_UP}, back in about {} (retry after {secs}s)", coarse_wait(wait))
        } else {
            format!("Gemini is rate limited (HTTP 429); retry after {secs}s")
        })
    }

    /// Point at another `…/v1beta` endpoint (a regional proxy, a test server).
    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').to_string();
        self
    }

    fn client(&self) -> Result<&reqwest::blocking::Client> {
        if let Some(c) = self.client.get() {
            return Ok(c);
        }
        let built = crate::netpool::shared(is_loopback(&self.base_url), Duration::from_secs(8))?;
        Ok(self.client.get_or_init(|| built))
    }

    /// Gemini 3+ (and the `-latest` aliases that point at it): keep the
    /// default temperature (Google warns that lower values cause looping) and
    /// ask for a low thinking level so spoken replies stay fast.
    fn modern(model: &str) -> bool {
        let m = model.to_lowercase();
        !(m.contains("gemini-1") || m.contains("gemini-2"))
    }

    /// Output budget: thinking tokens count against `maxOutputTokens`, so a
    /// small budget can be spent entirely on reasoning.
    fn output_budget(&self) -> u32 {
        thinking_budget(self.max_tokens)
    }

    fn encode(messages: &[ChatMessage]) -> (Option<Value>, Vec<Value>) {
        let system: Vec<&str> =
            messages.iter().filter(|m| m.role == Role::System).map(|m| m.content.trim()).filter(|s| !s.is_empty()).collect();
        let system = (!system.is_empty()).then(|| json!({ "parts": [{ "text": system.join("\n\n") }] }));
        let mut contents: Vec<Value> = Vec::new();
        for m in messages.iter().filter(|m| m.role != Role::System) {
            let (role, parts): (&str, Vec<Value>) = match m.role {
                Role::User => {
                    let mut parts = Vec::new();
                    // Gemini rejects empty text parts.
                    if !m.content.trim().is_empty() {
                        parts.push(json!({ "text": m.content }));
                    }
                    for img in &m.images {
                        parts.push(json!({ "inlineData": { "mimeType": image_mime(img), "data": b64(img) } }));
                    }
                    ("user", parts)
                }
                Role::Assistant => {
                    let raw_parts =
                        m.raw.as_ref().and_then(|r| r.get("parts")).and_then(Value::as_array).filter(|p| !p.is_empty()).cloned();
                    match raw_parts {
                        // Echo the model's own turn verbatim: thought
                        // signatures must come back in the exact part.
                        Some(parts) => ("model", parts),
                        None => {
                            let mut parts = Vec::new();
                            if !m.content.trim().is_empty() {
                                parts.push(json!({ "text": m.content }));
                            }
                            for (i, c) in m.tool_calls.iter().enumerate() {
                                let mut call = json!({ "name": c.name, "args": as_object(&c.arguments, "value") });
                                if !is_synthetic_id(&c.id) {
                                    call["id"] = json!(c.id);
                                }
                                let mut part = json!({ "functionCall": call });
                                if i == 0 {
                                    part["thoughtSignature"] = json!(GEMINI_DUMMY_SIGNATURE);
                                }
                                parts.push(part);
                            }
                            ("model", parts)
                        }
                    }
                }
                Role::Tool => {
                    let response = serde_json::from_str::<Value>(&m.content)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({ "result": m.content }));
                    let mut fr = json!({ "name": m.tool_name.clone().unwrap_or_else(|| "capability".into()), "response": response });
                    if let Some(id) = m.tool_call_id.as_deref().filter(|id| !is_synthetic_id(id)) {
                        fr["id"] = json!(id);
                    }
                    ("user", vec![json!({ "functionResponse": fr })])
                }
                Role::System => continue,
            };
            if parts.is_empty() {
                continue;
            }
            // Keep roles alternating: merge into the previous turn of the same role.
            if let Some(last) = contents.last_mut() {
                if last["role"] == role {
                    if let Some(existing) = last["parts"].as_array_mut() {
                        existing.extend(parts);
                        continue;
                    }
                }
            }
            contents.push(json!({ "role": role, "parts": parts }));
        }
        (system, contents)
    }

    /// Give every model turn's first function call the stand-in signature and
    /// drop the others (used after the API reports a missing or foreign one,
    /// e.g. history signed by another model).
    fn sign_all(contents: &mut [Value]) {
        for content in contents.iter_mut().filter(|c| c["role"] == "model") {
            if let Some(parts) = content["parts"].as_array_mut() {
                for part in parts.iter_mut() {
                    if let Some(part) = part.as_object_mut() {
                        part.remove("thoughtSignature");
                    }
                }
                if let Some(first) = parts.iter_mut().find(|p| p.get("functionCall").is_some()) {
                    first["thoughtSignature"] = json!(GEMINI_DUMMY_SIGNATURE);
                }
            }
        }
    }

    fn body(&self, model: &str, system: &Option<Value>, contents: &[Value], tools: &[ToolSpec], max_output: u32, thinking: bool) -> Value {
        let mut generation = json!({ "maxOutputTokens": max_output });
        if Self::modern(model) {
            if thinking {
                generation["thinkingConfig"] = json!({ "thinkingLevel": "low" });
            }
        } else {
            generation["temperature"] = tidy_temperature(self.temperature);
        }
        let mut body = json!({ "contents": contents, "generationConfig": generation });
        if let Some(sys) = system {
            body["systemInstruction"] = sys.clone();
        }
        if !tools.is_empty() {
            body["tools"] = json!([{ "functionDeclarations": tools.iter().map(gemini_declaration).collect::<Vec<_>>() }]);
            body["toolConfig"] = json!({ "functionCallingConfig": { "mode": "AUTO" } });
        }
        body
    }

    fn post(&self, model: &str, body: &Value) -> Result<(u16, reqwest::header::HeaderMap, String)> {
        let url = format!("{}/models/{model}:generateContent", self.base_url);
        let resp = self
            .client()?
            .post(url)
            .timeout(self.timeout)
            .header("x-goog-api-key", &self.api_key)
            .json(body)
            .send()
            .map_err(|e| KratosError::Backend(format!("Gemini unreachable: {e}")))?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let text = resp.text().unwrap_or_default();
        Ok((status, headers, text))
    }

    fn blocked(&self, reason: &str, started: Instant) -> BrainReply {
        BrainReply {
            text: format!("Blocked by Gemini safety filter ({}).", reason.to_lowercase().replace('_', " ")),
            tool_calls: Vec::new(),
            provider: self.label(),
            raw: None,
            latency_ms: started.elapsed().as_secs_f32() * 1000.0,
        }
    }
}

impl Brain for GeminiRest {
    fn label(&self) -> String {
        format!("gemini · {}", self.model)
    }

    fn prewarm(&self) -> Option<f32> {
        crate::netpool::prewarm(&self.base_url, is_loopback(&self.base_url), Duration::from_secs(8)).ok()
    }

    fn vision(&self) -> bool {
        true
    }

    fn chat(&self, messages: &[ChatMessage], tools: &[ToolSpec]) -> Result<BrainReply> {
        let started = Instant::now();
        let (system, mut contents) = Self::encode(messages);
        if contents.is_empty() {
            return Err(KratosError::Backend("Gemini: nothing to send (no user content)".into()));
        }
        let mut max_output = self.output_budget();
        let mut thinking = self.thinking_ok.load(Ordering::Relaxed);
        let (mut waited, mut retried_content, mut signed) = (false, false, false);
        let Some(mut model) = self.ready_model() else { return Err(self.exhausted()) };
        for _ in 0..6 + 2 * self.alternates.len() {
            // no further request for a turn that was stopped meanwhile
            kratos_core::fence::check()?;
            let body = self.body(&model, &system, &contents, tools, max_output, thinking);
            let (status, headers, text) = self.post(&model, &body)?;
            if !(200..300).contains(&status) {
                let lower = text.to_lowercase();
                if status == 400 && thinking && Self::modern(&model) && lower.contains("thinking") {
                    thinking = false;
                    if model == self.model {
                        self.thinking_ok.store(false, Ordering::Relaxed);
                    }
                    continue;
                }
                if status == 400 && !signed && lower.contains("thought") && lower.contains("signature") {
                    Self::sign_all(&mut contents);
                    signed = true;
                    continue;
                }
                let delay = retry_after(&headers, &text);
                if matches!(status, 429 | 500 | 503 | 504) && !waited {
                    match delay {
                        Some(d) if d <= INLINE_RETRY_LIMIT => {
                            retry_pause(d)?;
                            waited = true;
                            continue;
                        }
                        None if status != 429 => {
                            retry_pause(Duration::from_millis(500))?;
                            waited = true;
                            continue;
                        }
                        _ => {}
                    }
                }
                if status == 429 && !self.alternates.is_empty() {
                    self.cool(&model, rate_pause(delay, &text, chrono::Utc::now()), true);
                    let Some(next) = self.ready_model() else { return Err(self.exhausted()) };
                    tracing::warn!("Gemini model {model} is rate limited; using {next}");
                    model = next;
                    thinking = self.thinking_ok.load(Ordering::Relaxed);
                    (waited, signed) = (false, false);
                    continue;
                }
                // A retired, unknown or overloaded model: the next one, not a
                // dead turn.
                let pause = match status {
                    404 => Some(NOT_SERVED_PAUSE),
                    400 if lower.contains("not supported for generatecontent") => Some(NOT_SERVED_PAUSE),
                    503 => Some(OVERLOADED_PAUSE),
                    _ => None,
                };
                if let Some(pause) = pause.filter(|_| !self.alternates.is_empty()) {
                    self.cool(&model, pause, false);
                    if let Some(next) = self.ready_model() {
                        tracing::warn!("Gemini model {model} answered {status}; using {next}");
                        model = next;
                        thinking = self.thinking_ok.load(Ordering::Relaxed);
                        (waited, signed) = (false, false);
                        continue;
                    }
                }
                return Err(http_error("Gemini", status, delay, &text));
            }
            let value: Value = serde_json::from_str(&text).map_err(|e| KratosError::Backend(format!("Gemini sent invalid JSON: {e}")))?;
            let candidate = value.pointer("/candidates/0").cloned().unwrap_or(Value::Null);
            if candidate.is_null() {
                if let Some(reason) = value.pointer("/promptFeedback/blockReason").and_then(Value::as_str) {
                    return Ok(self.blocked(reason, started));
                }
                return Err(KratosError::Backend("Gemini returned no candidates".into()));
            }
            let finish = candidate.get("finishReason").and_then(Value::as_str).unwrap_or("").to_string();
            let content = candidate.get("content").cloned().unwrap_or(Value::Null);
            let parts = content.get("parts").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut reply_text = String::new();
            let mut calls = Vec::new();
            for part in &parts {
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    reply_text.push_str(t);
                }
                if let Some(fc) = part.get("functionCall") {
                    let name = fc.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    if name.is_empty() {
                        continue;
                    }
                    calls.push(ToolCall {
                        id: fc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(synthetic_call_id),
                        name,
                        arguments: parse_arguments(fc.get("args").unwrap_or(&Value::Null)),
                    });
                }
            }
            if reply_text.trim().is_empty() && calls.is_empty() {
                match finish.as_str() {
                    "MAX_TOKENS" if !retried_content => {
                        // Reasoning ate the budget: more room, less thinking.
                        max_output = max_output.saturating_mul(4).min(65_536);
                        thinking = false;
                        retried_content = true;
                        continue;
                    }
                    "MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL" | "MALFORMED_RESPONSE" | "OTHER" | "" if !retried_content => {
                        retried_content = true;
                        continue;
                    }
                    "MISSING_THOUGHT_SIGNATURE" if !signed => {
                        Self::sign_all(&mut contents);
                        signed = true;
                        continue;
                    }
                    "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "IMAGE_SAFETY" => {
                        return Ok(self.blocked(&finish, started))
                    }
                    other => {
                        let reason = if other.is_empty() { "empty candidate" } else { other };
                        return Err(KratosError::Backend(format!("Gemini returned no content ({reason})")));
                    }
                }
            }
            let raw = (!content.is_null()).then(|| {
                let mut c = content.clone();
                c["role"] = json!("model");
                drop_thought_text(&mut c);
                c
            });
            return Ok(BrainReply {
                text: reply_text.trim().to_string(),
                tool_calls: calls,
                provider: format!("gemini · {model}"),
                raw,
                latency_ms: started.elapsed().as_secs_f32() * 1000.0,
            });
        }
        Err(KratosError::Backend("Gemini kept failing after retries".into()))
    }
}

/// The echoed turn keeps every signed part exactly as it came; an unsigned
/// thought summary is only the model talking to itself and is not sent back.
fn drop_thought_text(content: &mut Value) {
    if let Some(parts) = content.get_mut("parts").and_then(Value::as_array_mut) {
        parts.retain(|p| p.get("thought").and_then(Value::as_bool) != Some(true) || p.get("thoughtSignature").is_some());
    }
}

// ---------------------------------------------------------------------------
// Offline intent brain
// ---------------------------------------------------------------------------

pub struct OfflineBrain {
    pub ctx: IntentContext,
}

impl OfflineBrain {
    pub fn new(ctx: IntentContext) -> Self {
        Self { ctx }
    }

    /// Compose a spoken reply from tool results.
    fn summarize_results(&self, results: &[&ChatMessage]) -> String {
        let mut lines = Vec::new();
        for m in results {
            let v: Value = serde_json::from_str(&m.content).unwrap_or(Value::Null);
            let summary =
                v.get("summary").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| crate::host::truncate(&m.content, 240));
            if !summary.trim().is_empty() {
                lines.push(summary);
            }
        }
        if lines.is_empty() {
            return format!("Done, {}.", self.ctx.address);
        }
        lines.join(" ")
    }

    /// Everything the turn did, in one sentence (its tool results, oldest first).
    fn summarize_turn(&self, since: &[ChatMessage]) -> String {
        let results = since.iter().filter(|m| m.role == Role::Tool).filter_map(|m| serde_json::from_str::<Value>(&m.content).ok());
        let steps: Vec<Value> = results.filter(|v| v.get("duplicate").is_none()).collect();
        if steps.is_empty() {
            return "The feed shows what ran.".into();
        }
        crate::agent::Agent::fallback_summary(&steps, &self.ctx.address)
    }
}

/// A note KRATOS put into the conversation in the user role.
fn is_note(m: &ChatMessage) -> bool {
    m.role == Role::User && (m.content == kratos_core::announce::NUDGE || m.content.starts_with(crate::agent::NOTE_PREFIX))
}

impl Brain for OfflineBrain {
    fn label(&self) -> String {
        "offline · intent engine".into()
    }

    fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
        let started = Instant::now();
        // Trailing tool results => summarise them as the final answer.
        let trailing: Vec<&ChatMessage> = messages.iter().rev().take_while(|m| m.role == Role::Tool).collect();
        if !trailing.is_empty() {
            let mut ordered = trailing;
            ordered.reverse();
            return Ok(BrainReply {
                text: self.summarize_results(&ordered),
                tool_calls: Vec::new(),
                provider: self.label(),
                raw: None,
                latency_ms: 0.0,
            });
        }
        // A note KRATOS wrote is never parsed as a command: after one, say what
        // the turn has done so far, or read the owner's own words again.
        let asked = messages.iter().rposition(|m| m.role == Role::User && !is_note(m));
        if messages.last().is_some_and(is_note) {
            let since = &messages[asked.map_or(0, |at| at + 1)..];
            if since.iter().any(|m| m.role == Role::Tool) {
                let text = self.summarize_turn(since);
                return Ok(BrainReply { text, tool_calls: Vec::new(), provider: self.label(), raw: None, latency_ms: 0.0 });
            }
        }
        let last = asked.map_or("", |at| messages[at].content.as_str());
        let (text, tool_calls) = match intent::guess(last, &self.ctx) {
            Intent::Capability { id, args } => (
                String::new(),
                vec![ToolCall { id: synthetic_call_id(), name: "capability".into(), arguments: json!({ "id": id, "args": args }) }],
            ),
            Intent::Reply(text) => (text, Vec::new()),
            Intent::Halt => (kratos_core::firsthour::STOPPED.to_string(), Vec::new()),
            Intent::Stop => ("Stopped.".to_string(), Vec::new()),
            Intent::Feedback => ("Noted.".to_string(), Vec::new()),
            Intent::Appearance(_) => ("Done.".to_string(), Vec::new()),
            Intent::Resume => (format!("I'm back, {}.", self.ctx.address), Vec::new()),
            Intent::None => (NO_KEY.to_string(), Vec::new()),
        };
        Ok(BrainReply { text, tool_calls, provider: self.label(), raw: None, latency_ms: started.elapsed().as_secs_f32() * 1000.0 })
    }
}

// ---------------------------------------------------------------------------
// Fallback chain
// ---------------------------------------------------------------------------

/// Tries each brain in order; a backend that fails with a transport error is
/// skipped for a cool-down so a stopped Ollama does not slow every turn. A
/// rejected API key cools down for ten minutes, a rate limit for the delay
/// the provider asked for.
pub struct FallbackBrain {
    /// Swapped whole by [`FallbackBrain::replace_chain`] (settings hot reload).
    chain: RwLock<Arc<Vec<Arc<dyn Brain>>>>,
    down_until: Mutex<Vec<Option<Instant>>>,
    last_used: Mutex<String>,
    cooldown: Duration,
    /// Per brain: when its used-up quota returns.
    quota_until: Mutex<Vec<Option<Instant>>>,
    /// Per brain: why its last request failed, in the owner's words.
    trouble: Mutex<Vec<Option<&'static str>>>,
    /// The owner has been told once since a model last answered.
    quota_told: AtomicBool,
    /// Why the last model call fell back, until a model answers again.
    issue: Mutex<Option<Issue>>,
    /// `brain.expert_model`, tried first on hard turns, and when it may be
    /// tried again after a failure.
    expert: RwLock<Option<Arc<dyn Brain>>>,
    expert_down: Mutex<Option<Instant>>,
}

impl FallbackBrain {
    pub fn new(chain: Vec<Arc<dyn Brain>>) -> Self {
        let n = chain.len();
        Self {
            chain: RwLock::new(Arc::new(chain)),
            down_until: Mutex::new(vec![None; n]),
            last_used: Mutex::new(String::new()),
            cooldown: Duration::from_secs(45),
            quota_until: Mutex::new(vec![None; n]),
            trouble: Mutex::new(vec![None; n]),
            quota_told: AtomicBool::new(false),
            issue: Mutex::new(None),
            expert: RwLock::new(None),
            expert_down: Mutex::new(None),
        }
    }

    /// What the owner should know about the model chain right now: no model
    /// at all, a used-up quota with no sibling left, or why the last call fell
    /// back. Empty while a model answers.
    pub fn health(&self) -> Vec<Issue> {
        if !self.chain().iter().any(|b| !b.label().starts_with("offline")) {
            return vec![Issue::NoKey];
        }
        let mut issues = Vec::new();
        if !self.has_language_model() {
            let now = Instant::now();
            let soonest = self.quota_until.lock().ok().and_then(|q| q.iter().flatten().filter(|t| **t > now).min().copied());
            if let Some(until) = soonest {
                issues.push(Issue::Quota { until_unix: Some(kratos_core::unix_secs() + (until - now).as_secs() as i64) });
            }
        }
        if let Some(issue) = self.issue.lock().ok().and_then(|t| t.clone()) {
            issues.push(issue);
        }
        issues
    }

    fn set_issue(&self, issue: Option<Issue>) {
        if let Ok(mut slot) = self.issue.lock() {
            *slot = issue;
        }
    }

    /// Warm the pooled connections of every network brain in the chain on a
    /// background thread (startup, settings reload, speculative wake-up).
    pub fn prewarm_background(&self) {
        let chain = self.chain();
        let spawned = std::thread::Builder::new().name("kratos-net-warm".into()).spawn(move || {
            for brain in chain.iter() {
                if let Some(ms) = brain.prewarm() {
                    tracing::info!("brain connection warm: {} in {ms:.0} ms", brain.label());
                }
            }
        });
        if let Err(e) = spawned {
            tracing::debug!("brain prewarm thread not started: {e}");
        }
    }

    /// Warm the first network brain of the chain now (blocking): the one the
    /// next request goes to.
    pub fn prewarm_now(&self) -> Option<f32> {
        self.chain().iter().find_map(|b| b.prewarm())
    }

    /// Override the default 45 s cool-down after a transport failure.
    pub fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// The chain in force (a cheap snapshot; a concurrent reload does not change it).
    fn chain(&self) -> Arc<Vec<Arc<dyn Brain>>> {
        self.chain.read().map(|c| c.clone()).unwrap_or_else(|p| p.into_inner().clone())
    }

    /// Adopt `other`'s chain (settings hot reload): cool-downs and the last-used
    /// label reset; turns already running finish on the chain they started with.
    pub fn replace_chain(&self, other: &FallbackBrain) {
        let next = other.chain();
        let n = next.len();
        if let Ok(mut chain) = self.chain.write() {
            *chain = next;
        }
        if let Ok(mut down) = self.down_until.lock() {
            *down = vec![None; n];
        }
        if let Ok(mut last) = self.last_used.lock() {
            last.clear();
        }
        if let Ok(mut quota) = self.quota_until.lock() {
            *quota = vec![None; n];
        }
        if let Ok(mut trouble) = self.trouble.lock() {
            *trouble = vec![None; n];
        }
        self.quota_told.store(false, Ordering::Relaxed);
        self.set_issue(None);
        if let (Ok(mut mine), Ok(mut down)) = (self.expert.write(), self.expert_down.lock()) {
            *mine = other.expert.read().ok().and_then(|e| e.clone());
            *down = None;
        }
    }

    /// The owner's strong model for hard turns.
    pub fn set_expert(&self, brain: Option<Arc<dyn Brain>>) {
        if let Ok(mut e) = self.expert.write() {
            *e = brain;
        }
    }

    /// The expert's answer to a hard agent turn, when one is set and well.
    fn ask_expert(&self, messages: &[ChatMessage], tools: &[ToolSpec]) -> Result<Option<BrainReply>> {
        use kratos_core::autopilot::{current, Origin};
        // The owner's own turns at this PC only: nothing remote and no routine spends it.
        let elsewhere = matches!(current(), Origin::Mcp | Origin::Routine | Origin::Phone | Origin::Relay);
        if tools.is_empty() || elsewhere || !is_hard(messages) {
            return Ok(None);
        }
        let Some(expert) = self.expert.read().ok().and_then(|e| e.clone()) else { return Ok(None) };
        if self.expert_down.lock().map_or(true, |down| down.is_some_and(|t| Instant::now() < t)) {
            return Ok(None);
        }
        match expert.chat(messages, tools) {
            Ok(reply) => Ok(Some(reply)),
            Err(err) => {
                // a Stop is not the expert's fault, and nobody else is asked after it
                kratos_core::fence::check()?;
                tracing::warn!(brain = %expert.label(), error = %err, "the expert model failed; using the usual chain");
                if let Ok(mut down) = self.expert_down.lock() {
                    *down = Some(Instant::now() + cooldown_for(&err, self.cooldown));
                }
                Ok(None)
            }
        }
    }

    fn set_quota(&self, slot: usize, until: Option<Instant>) {
        if let Ok(mut quota) = self.quota_until.lock() {
            if let Some(q) = quota.get_mut(slot) {
                *q = until;
            }
        }
    }

    fn set_trouble(&self, slot: usize, why: Option<&'static str>) {
        if let Ok(mut trouble) = self.trouble.lock() {
            if let Some(t) = trouble.get_mut(slot) {
                *t = why;
            }
        }
    }

    /// The offline engine is answering because a quota is used up: put that in
    /// front of the first spoken answer, once.
    fn tell_quota_once(&self, reply: &mut BrainReply) {
        // A key is set: "add key" would send the owner looking for the wrong fault.
        let unanswered = reply.text == NO_KEY && self.chain().len() > 1;
        if unanswered {
            reply.text.clear();
        }
        let now = Instant::now();
        let soonest = self.quota_until.lock().ok().and_then(|q| q.iter().flatten().filter(|t| **t > now).min().copied());
        let Some(until) = soonest else {
            if unanswered {
                let why = self.trouble.lock().ok().and_then(|t| t.iter().flatten().next().copied()).unwrap_or(UNREACHABLE);
                reply.text = format!("{why} Basic commands still work.");
            }
            return;
        };
        if !self.quota_told.swap(true, Ordering::Relaxed) || unanswered {
            let left = until - now;
            let what = if is_day_quota(left, chrono::Utc::now()) {
                "Today's Gemini limit is used up."
            } else {
                "The Gemini limit is used up for now."
            };
            let notice = format!("{what} Full answers are back in about {}; basic commands still work.", coarse_wait(left));
            reply.text = format!("{notice} {}", reply.text).trim_end().to_string();
        }
    }

    pub fn labels(&self) -> Vec<String> {
        self.chain().iter().map(|b| b.label()).collect()
    }

    /// The brain that answered most recently.
    pub fn last_used(&self) -> String {
        self.last_used.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// `(label, seconds until it is tried again)` for every brain; 0 = ready.
    pub fn cooldowns(&self) -> Vec<(String, u64)> {
        let down = self.down_until.lock().map(|d| d.clone()).unwrap_or_default();
        let now = Instant::now();
        self.chain()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let left = down.get(i).copied().flatten().map(|t| t.saturating_duration_since(now)).unwrap_or_default();
                (b.label(), left.as_secs() + u64::from(left.subsec_nanos() > 0))
            })
            .collect()
    }

    /// True when a real language model (not just the offline engine) is in
    /// the chain and not cooling down.
    pub fn has_language_model(&self) -> bool {
        let down = self.down_until.lock().map(|d| d.clone()).unwrap_or_default();
        let now = Instant::now();
        self.chain()
            .iter()
            .enumerate()
            .any(|(i, b)| !b.label().starts_with("offline") && down.get(i).copied().flatten().is_none_or(|t| now >= t))
    }

    /// First brain that is not cooling down and accepts images.
    pub fn vision_brain(&self) -> Option<Arc<dyn Brain>> {
        let chain = self.chain();
        let down = self.down_until.lock().ok()?;
        chain
            .iter()
            .enumerate()
            .find(|(i, b)| b.vision() && down.get(*i).copied().flatten().is_none_or(|t| Instant::now() >= t))
            .map(|(_, b)| b.clone())
    }
}

impl Brain for FallbackBrain {
    fn label(&self) -> String {
        let last = self.last_used();
        if last.is_empty() {
            self.chain().first().map(|b| b.label()).unwrap_or_else(|| "none".into())
        } else {
            last
        }
    }

    fn vision(&self) -> bool {
        self.vision_brain().is_some()
    }

    fn chat(&self, messages: &[ChatMessage], tools: &[ToolSpec]) -> Result<BrainReply> {
        if let Some(reply) = self.ask_expert(messages, tools)? {
            if let Ok(mut last) = self.last_used.lock() {
                *last = reply.provider.clone();
            }
            return Ok(reply);
        }
        let mut errors = Vec::new();
        let chain = self.chain();
        for (i, brain) in chain.iter().enumerate() {
            let skip = self.down_until.lock().map(|d| d.get(i).copied().flatten().is_some_and(|t| Instant::now() < t)).unwrap_or(false);
            if skip && i + 1 < chain.len() {
                continue;
            }
            // a stopped turn asks no further model
            kratos_core::fence::check()?;
            match brain.chat(messages, tools) {
                Ok(mut reply) => {
                    if reply.provider.starts_with("offline") {
                        // Background helpers send no tools; only a turn's final answer carries the notice.
                        if !tools.is_empty() && reply.tool_calls.is_empty() {
                            self.tell_quota_once(&mut reply);
                        }
                    } else {
                        self.set_quota(i, None);
                        self.set_trouble(i, None);
                        self.quota_told.store(false, Ordering::Relaxed);
                        self.set_issue(None);
                    }
                    if let Ok(mut d) = self.down_until.lock() {
                        if let Some(slot) = d.get_mut(i) {
                            *slot = None;
                        }
                    }
                    if let Ok(mut last) = self.last_used.lock() {
                        *last = reply.provider.clone();
                    }
                    return Ok(reply);
                }
                Err(err) if retriable(&err) && i + 1 < chain.len() => {
                    tracing::warn!(brain = %brain.label(), error = %err, "brain failed; falling back");
                    let pause = cooldown_for(&err, self.cooldown);
                    self.set_trouble(i, Some(plain_trouble(&err)));
                    if let Some(wait) = quota_wait(&err) {
                        self.set_quota(i, Some(Instant::now() + wait));
                    }
                    if let Some(trouble) = classify_trouble(&err) {
                        self.set_issue(Some(trouble));
                    }
                    if let Ok(mut d) = self.down_until.lock() {
                        if let Some(slot) = d.get_mut(i) {
                            *slot = Some(Instant::now() + pause);
                        }
                    }
                    errors.push(format!("{}: {err}", brain.label()));
                }
                Err(err) => {
                    if errors.is_empty() {
                        return Err(err);
                    }
                    errors.push(format!("{}: {err}", brain.label()));
                    return Err(KratosError::Backend(format!("every brain failed: {}", errors.join(" | "))));
                }
            }
        }
        Err(KratosError::Backend(format!("every brain failed: {}", errors.join(" | "))))
    }
}

/// Model calls per turn the expert may take: it can be a paid model.
const EXPERT_ROUNDS: usize = 3;
/// Tool steps after which a turn counts as hard whatever was asked.
const HARD_STEPS: usize = 8;

/// Is the turn in flight one worth the strong model: the owner asked for care,
/// wrote a long brief, or the task has already taken many tool steps. Only the
/// owner's words count, not the notes KRATOS adds, and only for the first
/// [`EXPERT_ROUNDS`] model calls after the turn became hard.
fn is_hard(messages: &[ChatMessage]) -> bool {
    const ASKS: &[&str] =
        &["think hard", "think deeply", "think carefully", "strong model", "expert model", "deep dive", "step by step", "soch samajh"];
    const WORK: &[&str] = &["analyze ", "analyse ", "debug ", "refactor ", "research ", "investigate "];
    let Some(at) = messages.iter().rposition(|m| m.role == Role::User && !is_note(m)) else { return false };
    let text = messages[at].content.to_lowercase();
    let mut since = &messages[at + 1..];
    // "research a laptop", "please debug it"; not "open my research folder"
    let works = |verb: &&str| {
        text.match_indices(*verb).any(|(at, _)| {
            let before = text[..at].trim_end();
            before.is_empty()
                || before.ends_with([',', '.', ':', ';', '!', '?'])
                || ["and", "then", "please", "to", "you", "kratos"].contains(&before.rsplit(char::is_whitespace).next().unwrap_or(""))
        })
    };
    if text.chars().count() <= 400 && !ASKS.iter().any(|w| text.contains(w)) && !WORK.iter().any(works) {
        let mut steps = since.iter().enumerate().filter(|(_, m)| m.role == Role::Tool);
        let Some((nth, _)) = steps.nth(HARD_STEPS - 1) else { return false };
        since = &since[nth + 1..];
    }
    since.iter().filter(|m| m.role == Role::Assistant).count() < EXPERT_ROUNDS
}

/// A model provider with a key of its own: when the key is stored it answers
/// after the chosen provider, so a used-up limit moves on to the next one.
struct Backup {
    name: &'static str,
    /// Vault name of its key.
    key: &'static str,
    url: &'static str,
    model: &'static str,
}

/// Fastest first; all of them have a free tier and take pictures.
const BACKUPS: [Backup; 4] = [
    Backup { name: "groq", key: config::GROQ_KEY, url: "https://api.groq.com/openai/v1", model: "qwen/qwen3.8-27b" },
    Backup { name: "cerebras", key: config::CEREBRAS_KEY, url: "https://api.cerebras.ai/v1", model: "qwen-3.8-27b" },
    Backup { name: "openrouter", key: config::OPENROUTER_KEY, url: "https://openrouter.ai/api/v1", model: "google/gemma-4-31b-it:free" },
    // the shared address; a workspace has its own ([`Backup::address`])
    Backup {
        name: "qwen",
        key: config::DASHSCOPE_KEY,
        url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        model: "qwen3.7-plus",
    },
];

impl Backup {
    fn find(name: &str) -> Option<&'static Backup> {
        BACKUPS.iter().find(|b| b.name == name)
    }

    fn address(&self, cfg: &KratosConfig) -> String {
        let own = config::qwen_host(&cfg.voice.qwen_workspace).filter(|_| self.name == "qwen");
        own.map_or_else(|| self.url.to_string(), |host| format!("https://{host}/compatible-mode/v1"))
    }

    fn own_key(&self, secrets: &Secrets) -> Option<String> {
        secrets.get(self.key).filter(|k| !k.trim().is_empty()).map(str::to_string)
    }
}

/// Whether `[brain].api_key_env` belongs to this provider when it is the main one.
fn uses_brain_key(provider: &str) -> bool {
    matches!(provider, "openai" | "deepseek") || Backup::find(provider).is_some()
}

/// `brain.expert_model` as `(provider, model)`: "provider:model", or a bare
/// model of the configured provider (under `auto`, by the model's family).
fn expert_choice(b: &BrainConfig) -> Option<(String, String)> {
    const KNOWN: &[&str] = &["ollama", "lmstudio", "openai", "deepseek", "openrouter", "groq", "cerebras", "qwen", "gemini"];
    let spec = b.expert_model.trim();
    if spec.is_empty() {
        return None;
    }
    if let Some((provider, model)) = spec.split_once(':') {
        if KNOWN.contains(&provider.to_ascii_lowercase().as_str()) && !model.is_empty() {
            return Some((provider.to_ascii_lowercase(), model.to_string()));
        }
    }
    let provider = match b.provider.to_ascii_lowercase().as_str() {
        "auto" | "gemini_live" if spec.starts_with("gemini") => "gemini".to_string(),
        "auto" => "openai".to_string(),
        "gemini_live" => "gemini".to_string(),
        other => other.to_string(),
    };
    Some((provider, spec.to_string()))
}

/// The configuration that builds `brain.expert_model` alone. The custom URL and
/// key of the main provider never travel to a different provider: that one gets
/// its own default URL, and no key that belongs to somebody else.
fn expert_config(cfg: &KratosConfig) -> Option<KratosConfig> {
    let (provider, model) = expert_choice(&cfg.brain)?;
    let main = cfg.brain.provider.to_ascii_lowercase();
    let mut only = cfg.clone();
    if main != provider {
        // under auto and gemini the base URL is the Ollama one
        if provider != "ollama" || !matches!(main.as_str(), "auto" | "gemini" | "gemini_live") {
            only.brain.base_url = if provider == "lmstudio" { "http://127.0.0.1:1234/v1".into() } else { BrainConfig::default().base_url };
        }
        let key_is_taken = match main.as_str() {
            "ollama" | "lmstudio" => !is_loopback(&cfg.brain.base_url),
            other => uses_brain_key(other),
        };
        if key_is_taken || matches!(provider.as_str(), "ollama" | "lmstudio") {
            only.brain.api_key_env.clear();
        }
    }
    only.brain.expert_model.clear();
    only.brain.fallback_provider.clear();
    only.brain.local_model = true;
    only.brain.provider = provider;
    only.brain.model = model;
    Some(only)
}

fn gemini_key(cfg: &KratosConfig, secrets: &Secrets) -> Option<String> {
    secrets
        .get(&cfg.voice.gemini_key_env)
        .or_else(|| secrets.get("GEMINI_API_KEY"))
        .or_else(|| secrets.get("GOOGLE_API_KEY"))
        .map(str::to_string)
}

/// The brain behind `brain.expert_model`; `None` when none is set, else why it
/// cannot be used (it would otherwise be missing without a word).
fn expert_brain(cfg: &KratosConfig, secrets: &Secrets) -> Option<std::result::Result<Arc<dyn Brain>, String>> {
    let only = expert_config(cfg)?;
    let (provider, model) = (only.brain.provider.as_str(), only.brain.model.as_str());
    if provider == "gemini" {
        // Without the free alternates: when the expert cannot answer, the usual
        // chain (its best model first) does, not a lighter stand-in.
        if let Some(key) = gemini_key(cfg, secrets) {
            return Some(Ok(Arc::new(GeminiRest::new(model, key, &only.brain))));
        }
    }
    let first = build_brain(&only, secrets).chain().first().cloned();
    // without its own key the chain starts with somebody else
    if let Some(expert) = first.filter(|f| provider != "offline" && f.label().starts_with(&format!("{provider} "))) {
        return Some(Ok(expert));
    }
    let env = only.brain.api_key_env.as_str();
    let needs = match provider {
        "offline" => "the provider is offline; write it as \"provider:model\"".to_string(),
        "gemini" => format!("{} is not set", cfg.voice.gemini_key_env),
        "openai" if env.is_empty() => "OPENAI_API_KEY is not set".to_string(),
        "openai" => format!("neither {env} nor OPENAI_API_KEY is set"),
        _ if Backup::find(provider).is_some() => {
            let own = Backup::find(provider).map_or("", |b| b.key);
            if env.is_empty() {
                format!("{own} is not set, and [brain].api_key_env belongs to {}", cfg.brain.provider)
            } else {
                format!("neither {own} nor {env} is set")
            }
        }
        _ if env.is_empty() => format!(
            "{provider} has no key name of its own while [brain].api_key_env belongs to {}; use a model of {0}, of gemini or of openai",
            cfg.brain.provider
        ),
        _ => format!("{env} is not set"),
    };
    Some(Err(format!("the expert model {provider}:{model} is not used: {needs}")))
}

/// For `kratos doctor`: the label of the expert model in use, or why the
/// configured one is not used. `None` when none is configured.
pub fn expert_status(cfg: &KratosConfig, secrets: &Secrets) -> Option<std::result::Result<String, String>> {
    expert_brain(cfg, secrets).map(|expert| expert.map(|brain| brain.label()))
}

/// Resolve the configured provider into a brain chain ending in the offline
/// intent engine, so KRATOS always answers.
pub fn build_brain(cfg: &KratosConfig, secrets: &Secrets) -> Arc<FallbackBrain> {
    let b = &cfg.brain;
    let ctx = IntentContext {
        assistant: cfg.general.assistant_name.to_uppercase(),
        address: cfg.address(),
        workspaces: cfg.workspaces.keys().cloned().collect(),
    };
    let key = secrets.get(&b.api_key_env).map(str::to_string);
    let gemini_key = gemini_key(cfg, secrets);
    let openai_key = key.clone().or_else(|| secrets.get("OPENAI_API_KEY").map(str::to_string));
    let default_local = b.base_url.contains("127.0.0.1:11434") || b.base_url.contains("localhost:11434");
    let default_model = b.model == "llama3.2";
    let pick_model = |fallback: &str| if default_model { fallback.to_string() } else { b.model.clone() };
    let pick_url = |cloud: &str| if default_local { cloud.to_string() } else { b.base_url.clone() };

    let mut chain: Vec<Arc<dyn Brain>> = Vec::new();
    let push_provider = |provider: &str, chain: &mut Vec<Arc<dyn Brain>>| match provider {
        "offline" => {}
        "ollama" | "lmstudio" => chain.push(Arc::new(OpenAiCompatible::new(provider, &b.base_url, &b.model, key.clone(), b))),
        "openai" => {
            if let Some(k) = openai_key.clone() {
                chain.push(Arc::new(OpenAiCompatible::new(
                    "openai",
                    &pick_url("https://api.openai.com/v1"),
                    &pick_model("gpt-4o-mini"),
                    Some(k),
                    b,
                )));
            }
        }
        "deepseek" => {
            if let Some(k) = key.clone() {
                chain.push(Arc::new(OpenAiCompatible::new(
                    "deepseek",
                    &pick_url("https://api.deepseek.com/v1"),
                    &pick_model("deepseek-chat"),
                    Some(k),
                    b,
                )));
            }
        }
        "gemini" | "gemini_live" => {
            if let Some(k) = gemini_key.clone() {
                chain.push(Arc::new(GeminiRest::new(&pick_model(GEMINI_DEFAULT), k, b).with_alternates(GEMINI_ALTERNATES)));
            }
        }
        other if Backup::find(other).is_some() => {
            let Some(b2) = Backup::find(other) else { return };
            // the custom model, address and shared key are the main provider's
            let main = other == b.provider.to_ascii_lowercase();
            let shared = key.clone().filter(|_| main || !uses_brain_key(&b.provider.to_ascii_lowercase()));
            if let Some(k) = b2.own_key(secrets).or(shared) {
                let (url, model) = (b2.address(cfg), b2.model);
                let (url, model) = if main { (pick_url(&url), pick_model(model)) } else { (url, model.to_string()) };
                chain.push(Arc::new(OpenAiCompatible::new(b2.name, &url, &model, Some(k), b)));
            }
        }
        _ => {
            // auto: the local model (when switched on), then Gemini, then OpenAI.
            // A server elsewhere on the network is not "the local model".
            if !is_loopback(&b.base_url) {
                chain.push(Arc::new(OpenAiCompatible::new("ollama", &b.base_url, &b.model, None, b)));
            } else if b.local_model {
                chain.push(Arc::new(OpenAiCompatible::new("ollama", &b.base_url, local_model_choice(b), None, b)));
            }
            if let Some(k) = gemini_key.clone() {
                chain.push(Arc::new(GeminiRest::new(GEMINI_DEFAULT, k, b).with_alternates(GEMINI_ALTERNATES)));
            }
            if let Some(k) = secrets.get("OPENAI_API_KEY") {
                chain.push(Arc::new(OpenAiCompatible::new("openai", "https://api.openai.com/v1", "gpt-4o-mini", Some(k.to_string()), b)));
            }
        }
    };
    push_provider(&b.provider.to_ascii_lowercase(), &mut chain);
    // Whoever chose this PC only, or no model at all, gets no cloud answers.
    if !matches!(b.provider.to_ascii_lowercase().as_str(), "offline" | "ollama" | "lmstudio") {
        for backup in BACKUPS.iter().filter(|x| x.name != b.provider.to_ascii_lowercase()) {
            if let Some(k) = backup.own_key(secrets) {
                chain.push(Arc::new(OpenAiCompatible::new(backup.name, &backup.address(cfg), backup.model, Some(k), b)));
            }
        }
    }
    let fallback = b.fallback_provider.to_ascii_lowercase();
    // The default fallback is the local Ollama: only with the local model on.
    let provider = b.provider.to_ascii_lowercase();
    let local_off = fallback == "ollama" && provider != "ollama" && !b.local_model && is_loopback(&b.fallback_base_url);
    if !fallback.is_empty() && fallback != provider && fallback != "auto" && !local_off {
        if matches!(fallback.as_str(), "ollama" | "lmstudio") {
            let default_local_name = fallback == "ollama" && b.local_model && b.fallback_model == "llama3.2";
            let model = if default_local_name { &b.local_model_name } else { &b.fallback_model };
            chain.push(Arc::new(OpenAiCompatible::new(&fallback, &b.fallback_base_url, model, None, b)));
        } else {
            push_provider(&fallback, &mut chain);
        }
    }
    // Remove duplicates by label (auto + fallback ollama).
    let mut seen = std::collections::BTreeSet::new();
    chain.retain(|brain| seen.insert(brain.label()));
    chain.push(Arc::new(OfflineBrain::new(ctx)));
    let brain = FallbackBrain::new(chain);
    match expert_brain(cfg, secrets) {
        Some(Ok(expert)) => brain.set_expert(Some(expert)),
        Some(Err(why)) => tracing::warn!("{why}"),
        None => {}
    }
    Arc::new(brain)
}

/// Ask a vision-capable brain about an image.
pub fn describe_image(brain: &dyn Brain, png: Vec<u8>, prompt: &str) -> Result<String> {
    let prompt = if prompt.trim().is_empty() { "What is on this screen?" } else { prompt };
    let messages = vec![
        ChatMessage::system("You are the visual cortex of a desktop assistant. Describe what matters in the image concisely and concretely: apps, text, people, errors, anything actionable. Two to five sentences, plain prose, no markdown."),
        ChatMessage { role: Role::User, content: prompt.to_string(), images: vec![png], ..Default::default() },
    ];
    Ok(brain.chat(&messages, &[])?.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10];

    #[test]
    fn openai_messages_encode_tools_images_and_results() {
        let call = ToolCall { id: "c1".into(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
        let msgs = vec![
            ChatMessage::system("sys"),
            ChatMessage { role: Role::User, content: "look".into(), images: vec![PNG.to_vec(), JPEG.to_vec()], ..Default::default() },
            ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], ..Default::default() },
            ChatMessage::tool(&call, "{\"ok\":true}"),
        ];
        let enc = OpenAiCompatible::encode_messages(&msgs);
        assert_eq!(enc[0]["role"], "system");
        assert_eq!(enc[1]["content"][1]["type"], "image_url");
        assert!(enc[1]["content"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
        assert!(enc[1]["content"][2]["image_url"]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
        assert_eq!(enc[2]["tool_calls"][0]["function"]["name"], "capability");
        assert_eq!(enc[2]["tool_calls"][0]["function"]["arguments"], "{\"id\":\"system_monitor\"}", "arguments travel as a JSON string");
        assert!(enc[2]["content"].is_null());
        assert_eq!(enc[3]["tool_call_id"], "c1");
    }

    #[test]
    fn flat_encoding_turns_tool_traffic_into_text() {
        let call = ToolCall { id: "c1".into(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
        let msgs = vec![
            ChatMessage::user("status"),
            ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], ..Default::default() },
            ChatMessage::tool(&call, "{\"ok\":true}"),
        ];
        let enc = OpenAiCompatible::encode_messages_flat(&msgs);
        assert!(enc.iter().all(|m| m.get("tool_calls").is_none() && m["role"] != "tool"));
        assert!(enc[1]["content"].as_str().unwrap().contains("used tools"));
        assert!(enc[2]["content"].as_str().unwrap().starts_with("Tool result (capability)"));
    }

    #[test]
    fn gemini_encoding_merges_tool_results_and_echoes_raw_turns() {
        let a = ToolCall { id: "fc-a".into(), name: "capability".into(), arguments: json!({}) };
        let b = ToolCall { id: "fc-b".into(), name: "capability".into(), arguments: json!({}) };
        let raw = json!({"role": "model", "parts": [{"functionCall": {"name": "capability", "args": {}, "id": "fc-a"}, "thoughtSignature": "sig"}, {"functionCall": {"name": "capability", "args": {}, "id": "fc-b"}}]});
        let msgs = vec![
            ChatMessage::system("persona"),
            ChatMessage::user("do two things"),
            ChatMessage { role: Role::Assistant, tool_calls: vec![a.clone(), b.clone()], raw: Some(raw.clone()), ..Default::default() },
            ChatMessage::tool(&a, "{\"ok\":true,\"summary\":\"one\"}"),
            ChatMessage::tool(&b, "plain text result"),
        ];
        let (sys, contents) = GeminiRest::encode(&msgs);
        assert_eq!(sys.unwrap()["parts"][0]["text"], "persona");
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[1], raw, "model turns with thought signatures are echoed verbatim");
        let parts = contents[2]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["functionResponse"]["id"], "fc-a");
        assert_eq!(parts[1]["functionResponse"]["response"]["result"], "plain text result");
    }

    #[test]
    fn gemini_encoding_signs_foreign_calls_and_skips_empty_text() {
        let call = ToolCall { id: synthetic_call_id(), name: "capability".into(), arguments: json!({"id": "system_monitor"}) };
        let msgs = vec![
            ChatMessage::user("first"),
            ChatMessage::user(""),
            ChatMessage { role: Role::User, content: String::new(), images: vec![JPEG.to_vec()], ..Default::default() },
            ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone(), call.clone()], ..Default::default() },
            ChatMessage::tool(&call, "{\"ok\":true}"),
            ChatMessage::assistant(""),
        ];
        let (_, contents) = GeminiRest::encode(&msgs);
        assert_eq!(contents.len(), 3, "{contents:#?}");
        let user = contents[0]["parts"].as_array().unwrap();
        assert_eq!(user.len(), 2, "consecutive user turns merge; empty text is dropped");
        assert_eq!(user[1]["inlineData"]["mimeType"], "image/jpeg");
        let model = contents[1]["parts"].as_array().unwrap();
        assert_eq!(model[0]["thoughtSignature"], GEMINI_DUMMY_SIGNATURE);
        assert!(model[1].get("thoughtSignature").is_none(), "only the first parallel call carries a signature");
        assert!(model[0]["functionCall"].get("id").is_none(), "synthetic ids are never sent to Gemini");
        assert!(contents[2]["parts"][0]["functionResponse"].get("id").is_none());
    }

    #[test]
    fn gemini_schema_turns_free_objects_into_strings() {
        let schema = json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "enum": ["a", "b"]},
                "args": {"type": "object", "description": "Arguments", "additionalProperties": true}
            },
            "required": ["id"],
            "additionalProperties": false
        });
        let g = gemini_schema(&schema);
        assert!(g.get("additionalProperties").is_none());
        assert_eq!(g["properties"]["args"]["type"], "string");
        assert_eq!(g["properties"]["id"]["enum"][1], "b");
    }

    #[test]
    fn gemini_schema_normalizes_unsupported_keywords() {
        let schema = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "mode": {"const": "fast", "type": "string"},
                "level": {"type": "integer", "enum": [1, 2, 3], "description": "Level"},
                "note": {"type": ["string", "null"], "examples": ["hi"], "format": "uri"},
                "choice": {"oneOf": [{"type": "string"}, {"type": "number"}]},
                "when": {"type": "string", "format": "date-time", "minLength": 1}
            },
            "required": ["mode", "ghost"]
        });
        let g = gemini_schema(&schema);
        assert!(g.get("$schema").is_none());
        assert_eq!(g["properties"]["mode"]["enum"], json!(["fast"]));
        assert!(g["properties"]["level"].get("enum").is_none());
        assert!(g["properties"]["level"]["description"].as_str().unwrap().contains("one of 1, 2, 3"));
        assert_eq!(g["properties"]["note"]["type"], "string");
        assert_eq!(g["properties"]["note"]["nullable"], true);
        assert_eq!(g["properties"]["note"]["example"], "hi");
        assert!(g["properties"]["note"].get("format").is_none(), "unsupported formats are dropped");
        assert_eq!(g["properties"]["choice"]["anyOf"][1]["type"], "number");
        assert_eq!(g["properties"]["when"]["format"], "date-time");
        assert_eq!(g["properties"]["when"]["minLength"], 1);
        assert_eq!(g["required"], json!(["mode"]), "required only names surviving properties");
    }

    #[test]
    fn arguments_parse_from_every_backend_shape() {
        assert_eq!(parse_arguments(&json!("{\"a\":1}")), json!({"a": 1}));
        assert_eq!(parse_arguments(&json!({"a": 1})), json!({"a": 1}));
        assert_eq!(parse_arguments(&json!("")), json!({}));
        assert_eq!(parse_arguments(&Value::Null), json!({}));
        assert_eq!(parse_arguments(&json!("\"{\\\"a\\\":2}\"")), json!({"a": 2}), "double-encoded");
        assert_eq!(parse_arguments(&json!("```json\n{\"a\":3}\n```")), json!({"a": 3}));
        assert_eq!(parse_arguments(&json!("{\"a\":4} trailing words")), json!({"a": 4}));
        let bad = parse_arguments(&json!("{not json"));
        assert_eq!(bad["_malformed"], true);
        assert_eq!(bad["raw"], "{not json");
    }

    #[test]
    fn think_blocks_are_removed() {
        assert_eq!(strip_think("<think>plan</think>\nHello, sir."), "Hello, sir.");
        assert_eq!(strip_think("reasoning only</think>Answer."), "Answer.");
        assert_eq!(strip_think("<think>never finished"), "");
        assert_eq!(strip_think("Plain answer."), "Plain answer.");
    }

    #[test]
    fn inline_tool_calls_are_recognised_only_for_offered_tools() {
        let tools = vec![ToolSpec { name: "capability".into(), description: String::new(), parameters: json!({}) }];
        let (rest, calls) = extract_inline_tool_calls(
            "On it. <tool_call>{\"name\": \"capability\", \"arguments\": {\"id\": \"system_monitor\"}}</tool_call>",
            &tools,
        );
        assert_eq!(rest, "On it.");
        assert_eq!(calls[0].arguments["id"], "system_monitor");
        assert!(is_synthetic_id(&calls[0].id));
        let (_, fenced) = extract_inline_tool_calls("```json\n{\"name\":\"capability\",\"parameters\":{\"id\":\"weather\"}}\n```", &tools);
        assert_eq!(fenced[0].arguments["id"], "weather");
        let (kept, none) = extract_inline_tool_calls("{\"name\": \"Dexter\", \"age\": 30}", &tools);
        assert!(none.is_empty());
        assert!(kept.contains("Dexter"));
    }

    #[test]
    fn retry_hints_and_cooldowns_are_parsed() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after-ms", "1500".parse().unwrap());
        assert_eq!(retry_after(&headers, ""), Some(Duration::from_millis(1500)));
        let body = r#"{"error":{"code":429,"details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"17s"}]}}"#;
        assert_eq!(retry_after(&reqwest::header::HeaderMap::new(), body), Some(Duration::from_secs(17)));
        let err = http_error("Gemini", 429, Some(Duration::from_secs(17)), body);
        assert_eq!(cooldown_for(&err, Duration::from_secs(45)), Duration::from_secs(17));
        let auth = http_error("openai", 401, None, r#"{"error":{"message":"Incorrect API key provided"}}"#);
        assert_eq!(cooldown_for(&auth, Duration::from_secs(45)), Duration::from_secs(600));
        assert!(auth.to_string().contains("Incorrect API key provided"));
        let net = KratosError::Backend("ollama unreachable".into());
        assert_eq!(cooldown_for(&net, Duration::from_secs(45)), Duration::from_secs(45));
    }

    #[test]
    fn the_last_hour_of_the_day_is_still_the_day_quota() {
        let now = "2026-12-24T07:15:00Z".parse::<chrono::DateTime<chrono::Utc>>().unwrap();
        assert!(is_day_quota(Duration::from_secs(45 * 60), now), "45 minutes before the reset");
        assert!(!is_day_quota(Duration::from_secs(60), now), "a busy minute is not the day's quota");
        assert!(is_day_quota(Duration::from_secs(5 * 3600), now));
        let almost = now + chrono::Duration::minutes(43);
        assert!(is_day_quota(rate_pause(None, "PerDay", almost), almost), "two minutes before the reset");
    }

    #[test]
    fn daily_quota_waits_until_midnight_pacific() {
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc);
        // Winter (UTC-8): 20:00 UTC is noon Pacific, twelve hours before reset.
        assert_eq!(until_pacific_midnight(at("2026-12-22T20:00:00Z")), Duration::from_secs(12 * 3600));
        // Summer (UTC-7): 06:00 UTC is 23:00 Pacific.
        assert_eq!(until_pacific_midnight(at("2026-07-01T06:00:00Z")), Duration::from_secs(3600));
        let now = at("2026-12-22T20:00:00Z");
        let daily = r#"{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}"#;
        assert_eq!(rate_pause(Some(Duration::from_secs(30)), daily, now), Duration::from_secs(12 * 3600));
        assert_eq!(rate_pause(Some(Duration::from_secs(30)), "{}", now), Duration::from_secs(30));
        let almost = at("2026-12-23T07:58:00Z");
        assert_eq!(
            rate_pause(Some(Duration::from_secs(30)), daily, almost),
            QUOTA_WAIT,
            "still a used-up quota two minutes before the reset"
        );
        assert_eq!(coarse_wait(Duration::from_secs(12 * 3600 - 5)), "12 h");
        assert_eq!(coarse_wait(Duration::from_secs(61)), "2 min");
    }

    #[test]
    fn a_stopped_local_server_is_one_long_pause_and_missing_models_are_named() {
        let cfg = BrainConfig::default();
        let brain = OpenAiCompatible::new("ollama", "http://127.0.0.1:9/v1", "m", None, &cfg);
        let err = brain.chat(&[ChatMessage::user("hi")], &[]).unwrap_err();
        assert!(err.to_string().contains("is not running at"), "{err}");
        assert_eq!(cooldown_for(&err, Duration::from_secs(45)), Duration::from_secs(600));
        let listed = json!({ "data": [{ "id": "qwen3.5:4b-q4_K_M" }, { "id": "llama3.2:latest" }] });
        assert!(has_model(&listed, "llama3.2") && has_model(&listed, "qwen3.5:4b-q4_K_M"));
        assert!(!has_model(&listed, "qwen3.5:9b"));
        assert!(local_model_problem(&cfg).is_none(), "off: nothing is asked");
        let on = BrainConfig { local_model: true, base_url: "http://127.0.0.1:9/v1".into(), ..BrainConfig::default() };
        let problem = local_model_problem(&on).unwrap();
        assert_eq!(problem.plain, "Ollama isn't running, so I can't use the local model.");
        assert!(problem.detail.contains("is not running at http://127.0.0.1:9"), "{}", problem.detail);
        assert_eq!(short_tag("qwen3.5:4b-q4_K_M"), "qwen3.5:4b");
    }

    #[test]
    fn the_expert_model_is_only_for_hard_turns_and_only_when_set() {
        struct Named(&'static str);
        impl Brain for Named {
            fn label(&self) -> String {
                self.0.into()
            }
            fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
                Ok(BrainReply { text: self.0.into(), tool_calls: vec![], provider: self.0.into(), raw: None, latency_ms: 0.0 })
            }
        }
        let brain = FallbackBrain::new(vec![Arc::new(Named("usual"))]);
        let tools = [ToolSpec { name: "t".into(), description: String::new(), parameters: json!({}) }];
        let ask = |text: &str| brain.chat(&[ChatMessage::user(text)], &tools).unwrap().provider;
        assert_eq!(ask("think hard about this"), "usual", "no expert set");
        brain.set_expert(Some(Arc::new(Named("strong"))));
        assert_eq!(ask("open notepad"), "usual");
        assert_eq!(ask("think hard about this"), "strong");
        assert_eq!(brain.chat(&[ChatMessage::user("debug it")], &[]).unwrap().provider, "usual", "background calls");

        let mut b = BrainConfig::default();
        assert_eq!(expert_choice(&b), None);
        b.expert_model = "gemini-4-carbon".into();
        assert_eq!(expert_choice(&b), Some(("gemini".into(), "gemini-4-carbon".into())));
        b.expert_model = "openrouter:vendor/model".into();
        assert_eq!(expert_choice(&b), Some(("openrouter".into(), "vendor/model".into())));
        b.provider = "ollama".into();
        b.expert_model = "qwen3.5:9b".into();
        assert_eq!(expert_choice(&b), Some(("ollama".into(), "qwen3.5:9b".into())));
    }

    #[test]
    fn the_expert_takes_a_few_calls_of_a_hard_turn_and_only_the_owners_words_count() {
        let said = |text: &str| ChatMessage { role: Role::Assistant, content: text.into(), ..Default::default() };
        let done = || ChatMessage { role: Role::Tool, content: "{}".into(), ..Default::default() };
        let mut asked = vec![ChatMessage::user("think hard about this")];
        for _ in 0..EXPERT_ROUNDS {
            assert!(is_hard(&asked));
            asked.extend([said("step"), done(), ChatMessage::user(kratos_core::announce::NUDGE)]);
        }
        assert!(!is_hard(&asked), "the cap holds through notes");

        let mut long = vec![ChatMessage::user("tidy my desktop")];
        for _ in 0..HARD_STEPS {
            assert!(!is_hard(&long));
            long.extend([said("step"), done()]);
        }
        for _ in 0..EXPERT_ROUNDS {
            assert!(is_hard(&long));
            long.extend([said("step"), done()]);
        }
        assert!(!is_hard(&long));
        let note = format!("{}: research another way)", crate::agent::NOTE_PREFIX);
        assert!(!is_hard(&[ChatMessage::user("open notepad"), ChatMessage::user(&note)]));
    }

    #[test]
    fn only_the_owner_at_this_pc_spends_the_expert() {
        struct Named(&'static str);
        impl Brain for Named {
            fn label(&self) -> String {
                self.0.into()
            }
            fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
                Ok(BrainReply { text: self.0.into(), tool_calls: vec![], provider: self.0.into(), raw: None, latency_ms: 0.0 })
            }
        }
        let brain = FallbackBrain::new(vec![Arc::new(Named("usual"))]);
        brain.set_expert(Some(Arc::new(Named("strong"))));
        let tools = [ToolSpec { name: "t".into(), description: String::new(), parameters: json!({}) }];
        use kratos_core::autopilot::{enter, Origin};
        for (origin, answers) in [
            (Origin::Voice, "strong"),
            (Origin::Hud, "strong"),
            (Origin::Routine, "usual"),
            (Origin::Mcp, "usual"),
            (Origin::Phone, "usual"),
            (Origin::Relay, "usual"),
        ] {
            let _origin = enter(origin);
            assert_eq!(brain.chat(&[ChatMessage::user("think hard")], &tools).unwrap().provider, answers, "{origin:?}");
        }
    }

    #[test]
    fn a_set_up_model_that_cannot_answer_is_never_called_a_missing_key() {
        struct Failing(&'static str);
        impl Brain for Failing {
            fn label(&self) -> String {
                "gemini · m".into()
            }
            fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
                Err(KratosError::Backend(self.0.into()))
            }
        }
        let tools = [ToolSpec { name: "t".into(), description: String::new(), parameters: json!({}) }];
        let ask = |brain: &FallbackBrain| brain.chat(&[ChatMessage::user("why is the sky blue")], &tools).unwrap().text;
        let offline = || Arc::new(OfflineBrain::new(IntentContext::default()));

        let quota =
            FallbackBrain::new(vec![Arc::new(Failing("the Gemini limit is used up, back in about 5 h (retry after 18000s)")), offline()]);
        for _ in 0..2 {
            let text = ask(&quota);
            assert!(text.contains("limit is used up") && text.contains("5 h") && !text.contains("Add key"), "{text}");
        }
        let down = FallbackBrain::new(vec![Arc::new(Failing("network unreachable")), offline()]);
        let text = ask(&down);
        assert!(text.contains("can't reach") && !text.contains("Add key"), "{text}");
        assert_eq!(ask(&FallbackBrain::new(vec![offline()])), NO_KEY, "no model set up: the key is the fault");
    }

    #[test]
    fn the_reason_a_set_up_model_does_not_answer_is_named() {
        for (err, says) in [
            ("openai returned HTTP 401: Incorrect API key provided", "refused the API key"),
            ("openai is rate limited (HTTP 429): You exceeded your current quota, please check your plan", "no credit left"),
            ("Gemini is busy (HTTP 503); retry after 60s", "busy right now"),
            ("the local model server is not running at http://127.0.0.1:11434/v1", "local model server isn't running"),
            ("Gemini unreachable: dns", "can't reach"),
        ] {
            let text = plain_trouble(&KratosError::Backend(err.into()));
            assert!(text.contains(says), "{err}: {text}");
        }
    }

    #[test]
    fn the_offline_engine_never_takes_a_kratos_note_for_a_command() {
        let brain = OfflineBrain::new(IntentContext::default());
        let result = |ok: bool, summary: &str| ChatMessage {
            role: Role::Tool,
            content: json!({ "ok": ok, "summary": summary }).to_string(),
            ..Default::default()
        };
        let note = || ChatMessage::user(format!("{}: open notepad now)", crate::agent::NOTE_PREFIX));
        let called = || ChatMessage { role: Role::Assistant, ..Default::default() };

        let turn = [
            ChatMessage::user("start my work"),
            called(),
            result(true, "Opened Slack."),
            called(),
            result(true, "Opened Figma."),
            called(),
            result(false, "No such window."),
            note(),
        ];
        let reply = brain.chat(&turn, &[]).unwrap();
        assert!(reply.tool_calls.is_empty());
        assert!(reply.text.starts_with("Opened Figma — 2 steps done"), "{}", reply.text);

        // nothing ran yet: the owner's own words count, not the note
        for pushed in [note(), ChatMessage::user(kratos_core::announce::NUDGE)] {
            let reply = brain.chat(&[ChatMessage::user("open spotify"), ChatMessage::assistant("On it."), pushed], &[]).unwrap();
            assert_eq!(reply.tool_calls[0].arguments["args"]["app"], "spotify");
        }
    }

    #[test]
    fn naming_a_folder_is_not_asking_for_research() {
        for text in ["open my research folder", "play the debug podcast"] {
            assert!(!is_hard(&[ChatMessage::user(text)]), "{text}");
        }
        for text in
            ["research a good laptop", "Kratos, debug my build", "look at it and analyze the numbers", "I want you to refactor this"]
        {
            assert!(is_hard(&[ChatMessage::user(text)]), "{text}");
        }
    }

    #[test]
    fn a_stop_ends_a_retry_pause_and_asks_no_other_model() {
        struct Stopping(Arc<kratos_core::SafetyGate>);
        impl Brain for Stopping {
            fn label(&self) -> String {
                "stopping".into()
            }
            fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
                self.0.cancel_run();
                Err(KratosError::Backend("connection reset".into()))
            }
        }
        struct Never;
        impl Brain for Never {
            fn label(&self) -> String {
                "never".into()
            }
            fn chat(&self, _: &[ChatMessage], _: &[ToolSpec]) -> Result<BrainReply> {
                panic!("asked after a Stop")
            }
        }
        let gate = Arc::new(kratos_core::SafetyGate::default());
        let tools = [ToolSpec { name: "t".into(), description: String::new(), parameters: json!({}) }];

        // the usual chain
        let _fence = kratos_core::fence::arm(&gate, gate.begin_run().unwrap());
        let brain = FallbackBrain::new(vec![Arc::new(Stopping(gate.clone())), Arc::new(Never)]);
        assert!(matches!(brain.chat(&[ChatMessage::user("hi")], &tools), Err(KratosError::Denied(_))));
        drop(_fence);

        // the expert: not asked again, and not marked as broken
        let _fence = kratos_core::fence::arm(&gate, gate.begin_run().unwrap());
        let brain = FallbackBrain::new(vec![Arc::new(Never)]);
        brain.set_expert(Some(Arc::new(Stopping(gate.clone()))));
        assert!(matches!(brain.chat(&[ChatMessage::user("think hard")], &tools), Err(KratosError::Denied(_))));
        assert!(brain.expert_down.lock().unwrap().is_none());
        drop(_fence);

        let _fence = kratos_core::fence::arm(&gate, gate.begin_run().unwrap());
        let other = gate.clone();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            other.cancel_run();
        });
        let started = Instant::now();
        assert!(retry_pause(Duration::from_secs(3)).is_err());
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        stop.join().unwrap();
    }

    #[test]
    fn an_expert_that_cannot_be_built_says_why() {
        let mut cfg = KratosConfig::default();
        let set = |names: &[&str]| {
            let mut secrets = Secrets::default();
            names.iter().for_each(|name| secrets.insert_for_test(name, "k"));
            secrets
        };
        assert_eq!(expert_status(&cfg, &set(&[])), None);
        cfg.brain.provider = "deepseek".into();
        cfg.brain.expert_model = "groq:big".into();
        let why = expert_status(&cfg, &set(&["KRATOS_API_KEY"])).unwrap().unwrap_err();
        assert!(why.contains("groq:big") && why.contains("belongs to deepseek"), "{why}");
        cfg.brain.expert_model = "gemini:gemini-4-carbon".into();
        let why = expert_status(&cfg, &set(&["KRATOS_API_KEY"])).unwrap().unwrap_err();
        assert!(why.contains("GEMINI_API_KEY is not set"), "{why}");
        let label = expert_status(&cfg, &set(&["KRATOS_API_KEY", "GEMINI_API_KEY"])).unwrap().unwrap();
        assert_eq!(label, "gemini · gemini-4-carbon");
        cfg.brain.provider = "auto".into();
        cfg.brain.expert_model = "groq:big".into();
        assert_eq!(expert_status(&cfg, &set(&["KRATOS_API_KEY"])).unwrap().unwrap(), "groq · big");
    }

    #[test]
    fn a_stopped_turn_sends_no_further_request() {
        let gate = Arc::new(kratos_core::SafetyGate::default());
        let epoch = gate.begin_run().unwrap();
        let _fence = kratos_core::fence::arm(&gate, epoch);
        gate.cancel_run();
        let brain = GeminiRest::new("m", "k".into(), &BrainConfig::default()).with_base_url("http://127.0.0.1:9");
        let err = brain.chat(&[ChatMessage::user("hi")], &[]).unwrap_err();
        assert!(matches!(err, KratosError::Denied(_)), "{err}");
    }

    #[test]
    fn an_expert_on_another_provider_never_gets_the_main_url_or_key() {
        let mut cfg = KratosConfig::default();
        cfg.brain.provider = "openrouter".into();
        cfg.brain.base_url = "https://proxy.example/v1".into();
        cfg.brain.expert_model = "openai:big".into();
        let only = expert_config(&cfg).unwrap().brain;
        assert_eq!((only.base_url, only.api_key_env), (BrainConfig::default().base_url, String::new()));
        cfg.brain.expert_model = "openrouter:big".into();
        let only = expert_config(&cfg).unwrap().brain;
        assert_eq!((only.base_url.as_str(), only.api_key_env.as_str()), ("https://proxy.example/v1", "KRATOS_API_KEY"));
        cfg.brain.provider = "auto".into();
        cfg.brain.base_url = "http://10.0.0.5:11434/v1".into();
        cfg.brain.expert_model = "ollama:qwen3.5:9b".into();
        let only = expert_config(&cfg).unwrap().brain;
        assert_eq!(only.base_url, "http://10.0.0.5:11434/v1", "auto's URL is the Ollama one");
        assert_eq!(only.api_key_env, "", "auto never sends the key to Ollama, neither does the expert");
        cfg.brain.expert_model = "deepseek:big".into();
        let only = expert_config(&cfg).unwrap().brain;
        assert_eq!((only.base_url, only.api_key_env.as_str()), (BrainConfig::default().base_url, "KRATOS_API_KEY"));
        cfg.brain.provider = "ollama".into();
        assert_eq!(expert_config(&cfg).unwrap().brain.api_key_env, "", "the key of a remote server stays with it");
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback("http://127.0.0.1:11434/v1"));
        assert!(is_loopback("http://localhost:1234/v1"));
        assert!(is_loopback("http://[::1]:8080"));
        assert!(!is_loopback("https://api.openai.com/v1"));
        assert!(!is_loopback("http://192.168.1.20:11434/v1"));
    }

    #[test]
    fn image_mime_is_sniffed() {
        assert_eq!(image_mime(PNG), "image/png");
        assert_eq!(image_mime(JPEG), "image/jpeg");
        assert_eq!(image_mime(b"GIF89a"), "image/gif");
        assert_eq!(image_mime(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp");
    }

    #[test]
    fn offline_brain_turns_commands_into_tool_calls_and_summaries() {
        let brain = OfflineBrain::new(IntentContext::default());
        let reply = brain.chat(&[ChatMessage::user("open spotify")], &[]).unwrap();
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].arguments["id"], "open_app");
        assert!(is_synthetic_id(&reply.tool_calls[0].id));
        let call = reply.tool_calls[0].clone();
        let follow = brain
            .chat(
                &[
                    ChatMessage::user("open spotify"),
                    ChatMessage { role: Role::Assistant, tool_calls: vec![call.clone()], ..Default::default() },
                    ChatMessage::tool(&call, "{\"ok\":true,\"summary\":\"Spotify is up.\"}"),
                ],
                &[],
            )
            .unwrap();
        assert_eq!(follow.text, "Spotify is up.");
        assert!(follow.tool_calls.is_empty());
    }

    #[test]
    fn fallback_skips_unreachable_local_model() {
        let cfg = BrainConfig { base_url: "http://127.0.0.1:9/v1".into(), ..BrainConfig::default() };
        let chain: Vec<Arc<dyn Brain>> = vec![
            Arc::new(OpenAiCompatible::new("ollama", &cfg.base_url, "llama3.2", None, &cfg)),
            Arc::new(OfflineBrain::new(IntentContext::default())),
        ];
        let brain = FallbackBrain::new(chain);
        assert!(brain.has_language_model());
        let reply = brain.chat(&[ChatMessage::user("hello")], &[]).unwrap();
        assert!(reply.provider.starts_with("offline"));
        assert!(brain.last_used().starts_with("offline"));
        assert!(!brain.has_language_model(), "the only model is cooling down");
        assert!(brain.cooldowns()[0].1 > 0);
    }

    #[test]
    fn health_says_what_is_wrong_with_the_chain_and_nothing_else() {
        let offline: Arc<dyn Brain> = Arc::new(OfflineBrain::new(IntentContext::default()));
        assert_eq!(FallbackBrain::new(vec![offline]).health(), vec![Issue::NoKey]);
        assert_eq!(classify_trouble(&KratosError::Backend("gemini: 403 API key not valid".into())), Some(Issue::BadKey));
        assert_eq!(classify_trouble(&KratosError::Backend("error sending request for url".into())), Some(Issue::Offline));
        assert_eq!(classify_trouble(&KratosError::Backend(not_running("http://127.0.0.1:11434"))), Some(Issue::LocalModel));
        assert_eq!(classify_trouble(&KratosError::Backend("HTTP 500".into())), None);
    }

    #[test]
    fn build_brain_always_ends_offline_and_respects_keys() {
        let cfg = KratosConfig::default();
        let brain = build_brain(&cfg, &Secrets::default());
        let labels = brain.labels();
        assert_eq!(labels.len(), 1, "local model off and no key: nothing is contacted: {labels:?}");
        assert!(labels.last().unwrap().starts_with("offline"));
        let mut secrets = Secrets::default();
        secrets.insert_for_test("GEMINI_API_KEY", "k");
        let labels = build_brain(&cfg, &secrets).labels();
        assert!(labels.iter().any(|l| l.starts_with("gemini")));
        let mut google = Secrets::default();
        google.insert_for_test("GOOGLE_API_KEY", "k");
        assert!(build_brain(&cfg, &google).labels().iter().any(|l| l.starts_with("gemini")));
        let mut local = KratosConfig::default();
        local.brain.local_model = true;
        let labels = build_brain(&local, &Secrets::default()).labels();
        assert_eq!(labels, ["ollama · qwen3.5:4b-q4_K_M", "offline · intent engine"], "one local entry, the small 4-bit default");
        local.brain.model = "my-model".into();
        assert_eq!(build_brain(&local, &Secrets::default()).labels()[0], "ollama · my-model");
        let mut chosen = KratosConfig::default();
        chosen.brain.provider = "ollama".into();
        assert_eq!(build_brain(&chosen, &Secrets::default()).labels()[0], "ollama · llama3.2", "an explicit choice still works");
        let mut offline = KratosConfig::default();
        offline.brain.provider = "offline".into();
        offline.brain.fallback_provider = String::new();
        assert_eq!(build_brain(&offline, &Secrets::default()).labels().len(), 1);
    }

    #[test]
    fn every_stored_provider_key_adds_a_backup_with_its_own_key_address_and_model() {
        let mut cfg = KratosConfig::default();
        let mut secrets = Secrets::default();
        for name in ["GEMINI_API_KEY", "GROQ_API_KEY", "CEREBRAS_API_KEY", "OPENROUTER_API_KEY", "DASHSCOPE_API_KEY"] {
            secrets.insert_for_test(name, "k");
        }
        let labels = build_brain(&cfg, &secrets).labels();
        let backups = [
            "groq · qwen/qwen3.8-27b",
            "cerebras · qwen-3.8-27b",
            "openrouter · google/gemma-4-31b-it:free",
            "qwen · qwen3.7-plus",
            "offline · intent engine",
        ];
        assert!(labels[0].starts_with("gemini"), "{labels:?}");
        assert_eq!(labels[1..], backups);
        // the custom model and address belong to the chosen provider only
        cfg.brain.provider = "cerebras".into();
        cfg.brain.model = "big".into();
        cfg.brain.base_url = "https://proxy.example/v1".into();
        let labels = build_brain(&cfg, &secrets).labels();
        assert_eq!(labels[..3], ["cerebras · big", "groq · qwen/qwen3.8-27b", "openrouter · google/gemma-4-31b-it:free"]);
        // the old way: the shared key name
        let mut shared = Secrets::default();
        shared.insert_for_test("KRATOS_API_KEY", "k");
        cfg.brain.provider = "groq".into();
        assert_eq!(build_brain(&cfg, &shared).labels(), ["groq · big", "offline · intent engine"]);
        cfg.brain.fallback_provider = "openrouter".into();
        assert_eq!(build_brain(&cfg, &shared).labels(), ["groq · big", "offline · intent engine"], "groq's key never goes to openrouter");
        // a local model or none was chosen: nothing goes to the cloud
        for provider in ["ollama", "offline"] {
            let mut cfg = KratosConfig::default();
            cfg.brain.provider = provider.into();
            assert!(!build_brain(&cfg, &secrets).labels().iter().any(|l| l.starts_with("groq")), "{provider}");
        }
        let mut cfg = KratosConfig::default();
        let qwen = Backup::find("qwen").unwrap();
        assert!(qwen.address(&cfg).starts_with("https://dashscope-intl.aliyuncs.com/"));
        cfg.voice.qwen_workspace = "llm-test".into();
        assert_eq!(qwen.address(&cfg), "https://llm-test.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1");
        assert_eq!(Backup::find("groq").unwrap().address(&cfg), "https://api.groq.com/openai/v1");
    }

    #[test]
    fn an_expert_without_a_key_is_not_replaced_by_a_backup() {
        let mut cfg = KratosConfig::default();
        cfg.brain.expert_model = "groq:big".into();
        let mut secrets = Secrets::default();
        secrets.insert_for_test("CEREBRAS_API_KEY", "k");
        let why = expert_status(&cfg, &secrets).unwrap().unwrap_err();
        assert!(why.contains("GROQ_API_KEY"), "{why}");
        secrets.insert_for_test("GROQ_API_KEY", "k");
        assert_eq!(expert_status(&cfg, &secrets).unwrap().unwrap(), "groq · big");
    }

    #[test]
    fn unsigned_thought_summaries_are_not_echoed_back() {
        let mut turn = json!({"role": "model", "parts": [
            {"text": "**Planning** I must click", "thought": true},
            {"text": "signed", "thought": true, "thoughtSignature": "s1"},
            {"functionCall": {"name": "capability", "args": {}}, "thoughtSignature": "s2"}
        ]});
        drop_thought_text(&mut turn);
        let parts = turn["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| p.get("thoughtSignature").is_some()));
    }
}

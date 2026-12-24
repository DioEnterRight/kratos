//! JSON-RPC 2.0 messages as MCP frames them: one JSON object per line on
//! stdio, one object (or batch) per HTTP body / SSE `data:` event.

use crate::{CResult, ConnError};
use serde_json::{json, Value};

/// A request with a numeric id.
pub fn request(id: u64, method: &str, params: Value) -> Value {
    let mut msg = json!({ "jsonrpc": "2.0", "id": id, "method": method });
    if !params.is_null() {
        msg["params"] = params;
    }
    msg
}

/// A notification (no id, no response).
pub fn notification(method: &str, params: Value) -> Value {
    let mut msg = json!({ "jsonrpc": "2.0", "method": method });
    if !params.is_null() {
        msg["params"] = params;
    }
    msg
}

/// A successful response to a server-initiated request.
pub fn response(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// An error response to a server-initiated request.
pub fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Serialise one message as a stdio frame. `serde_json` escapes control
/// characters, so the encoded object never contains a raw newline.
pub fn encode_line(msg: &Value) -> String {
    let mut s = msg.to_string();
    s.push('\n');
    s
}

/// An error object from the server.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl From<RpcError> for ConnError {
    fn from(e: RpcError) -> Self {
        ConnError::Rpc { code: e.code, message: e.message }
    }
}

/// One decoded inbound message.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Response { id: u64, result: Result<Value, RpcError> },
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
}

fn decode_one(v: Value) -> CResult<Incoming> {
    let Value::Object(mut map) = v else { return Err(ConnError::Protocol("JSON-RPC message is not an object".into())) };
    if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(ConnError::Protocol("missing \"jsonrpc\": \"2.0\"".into()));
    }
    let method = map.get("method").and_then(Value::as_str).map(str::to_string);
    let id = map.remove("id");
    match (method, id) {
        (Some(method), Some(id)) if !id.is_null() => {
            Ok(Incoming::Request { id, method, params: map.remove("params").unwrap_or(Value::Null) })
        }
        (Some(method), _) => Ok(Incoming::Notification { method, params: map.remove("params").unwrap_or(Value::Null) }),
        (None, Some(id)) => {
            // We only ever send numeric ids; accept them back as numbers or digit strings.
            let id = id
                .as_u64()
                .or_else(|| id.as_str().and_then(|s| s.parse().ok()))
                .ok_or_else(|| ConnError::Protocol(format!("unexpected response id {id}")))?;
            // Some servers always send both fields: `"error": null` is no error.
            let result = match (map.remove("result"), map.remove("error").filter(|e| !e.is_null())) {
                (_, Some(err)) => Err(RpcError {
                    code: err.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                    message: err.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string(),
                }),
                (Some(result), None) => Ok(result),
                (None, None) => Err(RpcError { code: -32603, message: "response has neither result nor error".into() }),
            };
            Ok(Incoming::Response { id, result })
        }
        (None, None) => Err(ConnError::Protocol("message has neither method nor id".into())),
    }
}

/// Decode one frame (an object or a batch array). A bad item of a batch is
/// left out; the frame fails only when nothing in it could be read.
pub fn decode(text: &str) -> CResult<Vec<Incoming>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let v: Value = serde_json::from_str(text).map_err(|e| ConnError::Protocol(format!("invalid JSON from server: {e}")))?;
    match v {
        Value::Array(items) => {
            let mut good = Vec::with_capacity(items.len());
            let mut bad = None;
            for item in items {
                match decode_one(item) {
                    Ok(msg) => good.push(msg),
                    Err(e) => {
                        tracing::debug!("mcp: left out one item of a batch ({e})");
                        bad = Some(e);
                    }
                }
            }
            match bad {
                Some(e) if good.is_empty() => Err(e),
                _ => Ok(good),
            }
        }
        other => Ok(vec![decode_one(other)?]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_single_lines() {
        let msg = request(7, "tools/call", json!({"name": "echo", "arguments": {"text": "a\nb\r\nc"}}));
        let line = encode_line(&msg);
        assert_eq!(line.matches('\n').count(), 1);
        assert!(line.ends_with('\n'));
        assert_eq!(serde_json::from_str::<Value>(line.trim()).unwrap(), msg);
        assert!(notification("notifications/initialized", Value::Null).get("params").is_none());
        assert!(request(1, "ping", Value::Null).get("params").is_none());
    }

    #[test]
    fn decodes_responses_errors_requests_notifications_and_batches() {
        let r = decode(r#"{"jsonrpc":"2.0","id":3,"result":{"ok":true}}"#).unwrap();
        assert_eq!(r, vec![Incoming::Response { id: 3, result: Ok(json!({"ok": true})) }]);
        let e = decode(r#"{"jsonrpc":"2.0","id":"4","error":{"code":-32601,"message":"nope"}}"#).unwrap();
        assert_eq!(e, vec![Incoming::Response { id: 4, result: Err(RpcError { code: -32601, message: "nope".into() }) }]);
        let q = decode(r#"{"jsonrpc":"2.0","id":"srv-1","method":"ping"}"#).unwrap();
        assert!(matches!(&q[0], Incoming::Request { method, .. } if method == "ping"));
        let n = decode(r#"[{"jsonrpc":"2.0","method":"notifications/tools/list_changed"},{"jsonrpc":"2.0","id":1,"result":{}}]"#).unwrap();
        assert_eq!(n.len(), 2);
        assert!(matches!(&n[0], Incoming::Notification { method, .. } if method == "notifications/tools/list_changed"));
        assert!(decode("").unwrap().is_empty());
        assert!(decode("{not json").is_err());
        assert!(decode(r#"{"id":1,"result":{}}"#).is_err(), "jsonrpc 2.0 tag is required");
        assert!(decode(r#"{"jsonrpc":"2.0"}"#).is_err());
        let both = decode(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true},"error":null}"#).unwrap();
        assert_eq!(both, vec![Incoming::Response { id: 1, result: Ok(json!({"ok": true})) }]);
        let mixed = decode(r#"[{"jsonrpc":"2.0","id":null,"error":{"code":1}},{"jsonrpc":"2.0","id":5,"result":7}]"#).unwrap();
        assert_eq!(mixed, vec![Incoming::Response { id: 5, result: Ok(json!(7)) }], "one bad item does not cost the others");
        assert!(decode(r#"[{"jsonrpc":"2.0","id":null}]"#).is_err() && decode("[]").unwrap().is_empty());
        let resp = response(&json!("srv-1"), json!({}));
        assert_eq!(resp["id"], "srv-1");
        assert_eq!(error_response(&json!(9), -32601, "x")["error"]["code"], -32601);
    }
}

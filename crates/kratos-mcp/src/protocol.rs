//! JSON-RPC 2.0 framing and MCP protocol-version rules shared by the server.

use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::io::{self, BufRead};

/// Invalid JSON was received.
pub const PARSE_ERROR: i32 = -32700;
/// The JSON sent is not a valid request object (also: batches where MCP removed them).
pub const INVALID_REQUEST: i32 = -32600;
/// The method does not exist or the capability is not offered.
pub const METHOD_NOT_FOUND: i32 = -32601;
/// Invalid method parameters, unknown tool/prompt, invalid cursor or log level.
pub const INVALID_PARAMS: i32 = -32602;
/// Internal error while serving a valid request.
pub const INTERNAL_ERROR: i32 = -32603;
/// MCP resource not found.
pub const RESOURCE_NOT_FOUND: i32 = -32002;

/// Protocol revisions this server speaks, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// An MCP protocol revision. Ordering follows release dates, so feature gates
/// read naturally (`version >= ProtocolVersion::V2025_06_18`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProtocolVersion {
    V2024_11_05,
    V2025_03_26,
    V2025_06_18,
    V2025_11_25,
}

impl ProtocolVersion {
    pub const LATEST: ProtocolVersion = ProtocolVersion::V2025_11_25;
    /// Newest first.
    pub const ALL: [ProtocolVersion; 4] = [Self::V2025_11_25, Self::V2025_06_18, Self::V2025_03_26, Self::V2024_11_05];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::V2024_11_05 => "2024-11-05",
            Self::V2025_03_26 => "2025-03-26",
            Self::V2025_06_18 => "2025-06-18",
            Self::V2025_11_25 => "2025-11-25",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == text.trim())
    }

    /// Lifecycle rule: echo the client's revision when supported, otherwise
    /// answer with the latest revision this server supports.
    pub fn negotiate(requested: Option<&str>) -> Self {
        requested.and_then(Self::parse).unwrap_or(Self::LATEST)
    }

    /// JSON-RPC batching existed only in 2025-03-26 (removed in 2025-06-18).
    pub fn supports_batching(self) -> bool {
        self == Self::V2025_03_26
    }

    /// Tool annotations, audio content and the `completions` capability (2025-03-26+).
    pub fn has_annotations(self) -> bool {
        self >= Self::V2025_03_26
    }

    /// `title`, `outputSchema`, `structuredContent` and resource links (2025-06-18+).
    pub fn has_structured_output(self) -> bool {
        self >= Self::V2025_06_18
    }

    /// `icons`, `Implementation.description` and `websiteUrl` (2025-11-25+).
    pub fn has_icons(self) -> bool {
        self >= Self::V2025_11_25
    }
}

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: None }
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(INVALID_REQUEST, message)
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("Method not found: {method}")).with_data(json!({ "method": method }))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }

    pub fn resource_not_found(uri: &str) -> Self {
        Self::new(RESOURCE_NOT_FOUND, "Resource not found").with_data(json!({ "uri": uri }))
    }

    pub fn to_value(&self) -> Value {
        let mut error = Map::new();
        error.insert("code".into(), json!(self.code));
        error.insert("message".into(), json!(self.message));
        if let Some(data) = &self.data {
            error.insert("data".into(), data.clone());
        }
        Value::Object(error)
    }
}

pub fn ok_response(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error_response(id: &Value, error: &RpcError) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": error.to_value() })
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// MCP request ids are strings or integers — never null, never fractional.
pub fn is_valid_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}

/// Canonical key used to match `notifications/cancelled` against request ids.
/// Numbers and their decimal string spelling match each other on purpose:
/// some clients stringify the id in the cancellation.
pub fn id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        _ => None,
    }
}

/// Opaque pagination cursor: `base64url("<kind>:<offset>")`.
pub fn encode_cursor(kind: &str, offset: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{kind}:{offset}"))
}

/// Decodes a cursor produced by [`encode_cursor`] for the same list kind.
pub fn decode_cursor(kind: &str, cursor: &str) -> Option<usize> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(cursor.trim()).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let (k, offset) = text.split_once(':')?;
    if k != kind {
        return None;
    }
    offset.parse().ok()
}

/// One page of a list result plus the cursor for the next page.
pub fn paginate(kind: &str, items: Vec<Value>, params: &Value, page_size: usize) -> Result<(Vec<Value>, Option<String>), RpcError> {
    let page_size = page_size.max(1);
    let start = match params.get("cursor") {
        None | Some(Value::Null) => 0,
        Some(Value::String(cursor)) => match decode_cursor(kind, cursor) {
            Some(offset) if offset <= items.len() => offset,
            _ => return Err(RpcError::invalid_params(format!("Invalid cursor for {kind}/list")).with_data(json!({ "cursor": cursor }))),
        },
        Some(other) => return Err(RpcError::invalid_params(format!("cursor must be a string, got {other}"))),
    };
    let end = (start + page_size).min(items.len());
    let next = (end < items.len()).then(|| encode_cursor(kind, end));
    Ok((items.into_iter().skip(start).take(end - start).collect(), next))
}

/// One newline-delimited frame read from the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A complete line without its trailing `\n` (a `\r` may remain; callers trim).
    Line(String),
    /// The line exceeded the size cap; its bytes were discarded up to the newline.
    Oversized(usize),
    /// The line was not valid UTF-8.
    InvalidUtf8,
    /// End of input.
    Eof,
}

/// Reads one frame, never buffering more than `max` bytes of a single line,
/// so a hostile or broken client cannot exhaust memory with one giant line.
pub fn read_frame<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, max: usize) -> io::Result<Frame> {
    buf.clear();
    let mut total = 0usize;
    let mut overflow = false;
    let mut saw_bytes = false;
    loop {
        let (consumed, done) = {
            let available = match reader.fill_buf() {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if available.is_empty() {
                if !saw_bytes {
                    return Ok(Frame::Eof);
                }
                break;
            }
            saw_bytes = true;
            let newline = available.iter().position(|&b| b == b'\n');
            let chunk = &available[..newline.unwrap_or(available.len())];
            total += chunk.len();
            if !overflow {
                if buf.len() + chunk.len() > max {
                    overflow = true;
                    buf.clear();
                    buf.shrink_to(64 * 1024);
                } else {
                    buf.extend_from_slice(chunk);
                }
            }
            (chunk.len() + usize::from(newline.is_some()), newline.is_some())
        };
        reader.consume(consumed);
        if done {
            break;
        }
    }
    if overflow {
        return Ok(Frame::Oversized(total));
    }
    match String::from_utf8(std::mem::take(buf)) {
        Ok(line) => Ok(Frame::Line(line)),
        Err(_) => Ok(Frame::InvalidUtf8),
    }
}

/// Strips CR/LF, surrounding whitespace and a leading UTF-8 byte-order mark.
pub fn clean_line(line: &str) -> &str {
    line.trim().trim_start_matches('\u{feff}').trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiation_echoes_supported_versions_and_falls_back_to_latest() {
        for v in SUPPORTED_PROTOCOL_VERSIONS {
            assert_eq!(ProtocolVersion::negotiate(Some(v)).as_str(), v);
        }
        assert_eq!(ProtocolVersion::negotiate(Some("1999-01-01")), ProtocolVersion::LATEST);
        assert_eq!(ProtocolVersion::negotiate(None), ProtocolVersion::LATEST);
        assert!(ProtocolVersion::V2025_03_26.supports_batching());
        assert!(!ProtocolVersion::V2025_06_18.supports_batching());
        assert!(ProtocolVersion::V2025_11_25 > ProtocolVersion::V2024_11_05);
    }

    #[test]
    fn ids_must_be_strings_or_integers() {
        assert!(is_valid_id(&json!(1)));
        assert!(is_valid_id(&json!("abc")));
        assert!(!is_valid_id(&Value::Null));
        assert!(!is_valid_id(&json!(1.5)));
        assert!(!is_valid_id(&json!({"a": 1})));
        assert_eq!(id_key(&json!(7)), id_key(&json!("7")));
    }

    #[test]
    fn cursors_roundtrip_and_reject_foreign_kinds() {
        let c = encode_cursor("tools", 5);
        assert_eq!(decode_cursor("tools", &c), Some(5));
        assert_eq!(decode_cursor("prompts", &c), None);
        assert_eq!(decode_cursor("tools", "%%%"), None);
    }

    #[test]
    fn paginate_walks_pages_and_rejects_bad_cursors() {
        let items: Vec<Value> = (0..7).map(|i| json!(i)).collect();
        let (page, next) = paginate("x", items.clone(), &json!({}), 3).unwrap();
        assert_eq!(page, vec![json!(0), json!(1), json!(2)]);
        let (page, next) = paginate("x", items.clone(), &json!({ "cursor": next.unwrap() }), 3).unwrap();
        assert_eq!(page.len(), 3);
        let (page, next) = paginate("x", items.clone(), &json!({ "cursor": next.unwrap() }), 3).unwrap();
        assert_eq!(page, vec![json!(6)]);
        assert!(next.is_none());
        let err = paginate("x", items, &json!({ "cursor": "bogus" }), 3).unwrap_err();
        assert_eq!(err.code, INVALID_PARAMS);
    }

    #[test]
    fn frames_handle_crlf_partial_lines_oversize_and_bad_utf8() {
        let mut input: &[u8] = b"{\"a\":1}\r\n\nshort\n0123456789ABCDEFGHIJ\nlast";
        let mut buf = Vec::new();
        assert_eq!(read_frame(&mut input, &mut buf, 16).unwrap(), Frame::Line("{\"a\":1}\r".into()));
        assert_eq!(read_frame(&mut input, &mut buf, 16).unwrap(), Frame::Line(String::new()));
        assert_eq!(read_frame(&mut input, &mut buf, 16).unwrap(), Frame::Line("short".into()));
        assert_eq!(read_frame(&mut input, &mut buf, 16).unwrap(), Frame::Oversized(20));
        assert_eq!(read_frame(&mut input, &mut buf, 16).unwrap(), Frame::Line("last".into()));
        assert_eq!(read_frame(&mut input, &mut buf, 16).unwrap(), Frame::Eof);

        let mut bad: &[u8] = b"\xff\xfe\n{}\n";
        assert_eq!(read_frame(&mut bad, &mut buf, 64).unwrap(), Frame::InvalidUtf8);
        assert_eq!(read_frame(&mut bad, &mut buf, 64).unwrap(), Frame::Line("{}".into()));
    }

    #[test]
    fn oversized_lines_split_across_buffer_refills_are_discarded_whole() {
        let mut line = vec![b'x'; 100_000];
        line.push(b'\n');
        line.extend_from_slice(b"{\"ok\":true}\n");
        let mut reader = io::BufReader::with_capacity(4096, line.as_slice());
        let mut buf = Vec::new();
        assert_eq!(read_frame(&mut reader, &mut buf, 1024).unwrap(), Frame::Oversized(100_000));
        assert_eq!(read_frame(&mut reader, &mut buf, 1024).unwrap(), Frame::Line("{\"ok\":true}".into()));
    }

    #[test]
    fn clean_line_strips_bom_and_whitespace() {
        assert_eq!(clean_line("\u{feff}{\"a\":1}\r"), "{\"a\":1}");
        assert_eq!(clean_line("   \r"), "");
    }

    #[test]
    fn error_objects_carry_optional_data() {
        let e = RpcError::resource_not_found("kratos://nope");
        let v = error_response(&json!(3), &e);
        assert_eq!(v["error"]["code"], RESOURCE_NOT_FOUND);
        assert_eq!(v["error"]["data"]["uri"], "kratos://nope");
        let plain = error_response(&Value::Null, &RpcError::invalid_request("x"));
        assert!(plain["error"].get("data").is_none());
        assert!(plain["id"].is_null());
    }
}

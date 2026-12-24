//! Executes one endpoint of a custom connector: path parameters, declared
//! query parameters and the body come from the tool arguments; the sign-in
//! comes from the DPAPI vault. Only the spec's own origins are ever called
//! (no redirects followed), and the response is redacted and wrapped as
//! untrusted data before a model sees it.

use super::explore::{names_action, query_acts};
use super::redact;
use super::spec::{AuthStyle, ConnectorSpec, EndpointSpec};
use crate::host::ConnectorHost;
use crate::hub::CallOutput;
use crate::summary::count;
use crate::{safety, CResult, ConnError};
use serde_json::{json, Map, Value};
use std::time::Duration;

/// Largest response read.
const MAX_RESPONSE: usize = 512 * 1024;

/// The tool parameters of an endpoint (a JSON schema object).
pub fn tool_schema(ep: &EndpointSpec) -> Value {
    let mut props = Map::new();
    let mut required: Vec<Value> = Vec::new();
    for p in &ep.path_params {
        props.insert(p.clone(), json!({"type": "string", "description": format!("Path value for {{{p}}}")}));
        required.push(json!(p));
    }
    for q in &ep.query {
        if props.contains_key(&q.name) {
            continue;
        }
        props.insert(q.name.clone(), json!({"type": q.kind, "description": "Query parameter"}));
        if q.required {
            required.push(json!(q.name));
        }
    }
    if let Some(body) = &ep.body {
        let mut schema = body.schema.clone();
        if schema.get("type").is_none() {
            schema = json!({"type": "object"});
        }
        schema["description"] = json!(format!("Request body ({})", body.kind));
        props.insert("body".into(), schema);
        if body.required {
            required.push(json!("body"));
        }
    }
    json!({"type": "object", "properties": props, "required": required})
}

/// A prepared request (no credentials yet).
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub method: String,
    pub url: url::Url,
    /// `json` or `form` body.
    pub body: Option<(String, Value)>,
}

fn arg_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Build the request for `ep` from tool arguments. Only declared parameters
/// are used, so a model cannot smuggle extra query keys or another host. A
/// read runs without the local confirmation, so a value that turns it into an
/// action (`logout` for `/api/{id}`) is refused.
pub fn prepare(spec: &ConnectorSpec, ep: &EndpointSpec, args: &Value) -> CResult<Prepared> {
    let site_host = super::spec::origin_host(&spec.site).ok_or_else(|| ConnError::Denied("bad connector site".into()))?;
    let host = super::spec::origin_host(&ep.origin).ok_or_else(|| ConnError::Denied("bad endpoint origin".into()))?;
    if !super::spec::same_site(&host, &site_host) {
        return Err(ConnError::Denied(format!("{} is outside {}", ep.origin, spec.site)));
    }
    let mut url = url::Url::parse(&ep.origin).map_err(|e| ConnError::Denied(e.to_string()))?;
    {
        let mut segs = url.path_segments_mut().map_err(|_| ConnError::Denied("bad endpoint origin".into()))?;
        segs.clear();
        for seg in ep.path.split('/').filter(|s| !s.is_empty()) {
            match seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                Some(name) => {
                    let value = args
                        .get(name)
                        .and_then(arg_text)
                        .filter(|v| !v.trim().is_empty())
                        .ok_or_else(|| ConnError::Denied(format!("`{name}` is required")))?;
                    // The URL parser drops tabs and line breaks, so "\t.." would be "..".
                    if matches!(value.as_str(), "." | "..") || value.chars().any(char::is_control) {
                        return Err(ConnError::Denied(format!("`{name}` cannot be {value:?}")));
                    }
                    if ep.read && names_action(&value) {
                        return Err(acting(name, &value));
                    }
                    segs.push(&value);
                }
                None => {
                    // Recorded percent-encoded; `push` encodes again.
                    segs.push(&redact::percent_decode(seg));
                }
            }
        }
        if ep.path.len() > 1 && ep.path.ends_with('/') {
            segs.push("");
        }
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for q in &ep.query {
        match args.get(&q.name).and_then(arg_text) {
            Some(v) if ep.read && query_acts(&q.name, &v) => return Err(acting(&q.name, &v)),
            Some(v) => pairs.push((q.name.clone(), v)),
            None if q.required => return Err(ConnError::Denied(format!("`{}` is required", q.name))),
            None => {}
        }
    }
    if pairs.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    let body = match &ep.body {
        Some(b) => {
            let v = args.get("body").cloned().unwrap_or(Value::Null);
            if b.kind == "form" && !v.is_object() && !v.is_null() {
                return Err(ConnError::Denied("`body` must be an object of form fields".into()));
            }
            if b.required && v.is_null() {
                return Err(ConnError::Denied("`body` is required".into()));
            }
            (!v.is_null()).then(|| (b.kind.clone(), v))
        }
        None => None,
    };
    Ok(Prepared { method: ep.method.clone(), url, body })
}

fn acting(name: &str, value: &str) -> ConnError {
    ConnError::Denied(format!("`{name}` = `{value}` would change something, and this endpoint only reads; nothing was sent"))
}

/// The stored sign-in of `spec`: headers to add and a query pair to append.
type AuthParts = (Vec<(String, String)>, Option<(String, String)>);

fn auth_parts(spec: &ConnectorSpec, host: &dyn ConnectorHost) -> CResult<AuthParts> {
    if spec.auth.style == AuthStyle::None {
        return Ok((Vec::new(), None));
    }
    let raw = host.secret(&spec.secret_name()).ok_or_else(|| {
        ConnError::NotConfigured(format!(
            "the sign-in for {} is not in the vault; rebuild the connector and sign in while KRATOS explores",
            spec.name
        ))
    })?;
    let unreadable =
        || ConnError::NotConfigured(format!("the stored sign-in for {} cannot be used; rebuild the connector to sign in again", spec.name));
    let v: Value = serde_json::from_str(&raw).map_err(|_| unreadable())?;
    let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Ok(match spec.auth.style {
        AuthStyle::Bearer => (vec![("Authorization".into(), field("authorization").ok_or_else(unreadable)?)], None),
        AuthStyle::Cookie => (vec![("Cookie".into(), field("cookie").ok_or_else(unreadable)?)], None),
        AuthStyle::Header => {
            let name = field("header").filter(|n| n.eq_ignore_ascii_case(&spec.auth.name)).ok_or_else(unreadable)?;
            (vec![(name, field("value").ok_or_else(unreadable)?)], None)
        }
        AuthStyle::Query => {
            let name = field("param").filter(|n| *n == spec.auth.name).ok_or_else(unreadable)?;
            (Vec::new(), Some((name, field("value").ok_or_else(unreadable)?)))
        }
        AuthStyle::None => (Vec::new(), None),
    })
}

/// Run endpoint `ep` of `spec` and wrap the (redacted) result.
pub fn call(spec: &ConnectorSpec, ep: &EndpointSpec, args: &Value, host: &dyn ConnectorHost, timeout: Duration) -> CResult<CallOutput> {
    let prepared = prepare(spec, ep, args)?;
    let (headers, query) = auth_parts(spec, host)?;
    let mut url = prepared.url.clone();
    if let Some((k, v)) = &query {
        url.query_pairs_mut().append_pair(k, v);
    }
    let http = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("KRATOS/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ConnError::Transport(e.to_string()))?;
    let method = reqwest::Method::from_bytes(prepared.method.as_bytes()).map_err(|e| ConnError::Denied(e.to_string()))?;
    let mut rb = http.request(method, url).header("Accept", "application/json, text/plain, */*");
    for (k, v) in headers {
        rb = rb.header(k, v);
    }
    match prepared.body {
        Some((kind, v)) if kind == "form" => {
            let fields: Vec<(String, String)> =
                v.as_object().map(|m| m.iter().filter_map(|(k, v)| arg_text(v).map(|t| (k.clone(), t))).collect()).unwrap_or_default();
            rb = rb.form(&fields);
        }
        Some((_, v)) => rb = rb.json(&v),
        None => {}
    }
    // The URL can hold the sign-in (a query key): an error never shows it.
    let resp = rb.send().map_err(|e| ConnError::Transport(format!("{} could not be reached: {}", spec.name, e.without_url())))?;
    let status = resp.status();
    if matches!(status.as_u16(), 401 | 403) && spec.auth.style == AuthStyle::None {
        return Err(ConnError::NotConfigured(format!(
            "{} needs a sign-in or blocks this request (HTTP {}); the connector was built without a sign-in",
            spec.name,
            status.as_u16()
        )));
    }
    if matches!(status.as_u16(), 401 | 403) {
        return Err(ConnError::NotConfigured(format!(
            "{} refused the stored sign-in (HTTP {}); rebuild the connector to sign in again",
            spec.name,
            status.as_u16()
        )));
    }
    let mut bytes = Vec::new();
    {
        use std::io::Read;
        let mut limited = resp.take(MAX_RESPONSE as u64 + 1);
        limited
            .read_to_end(&mut bytes)
            .map_err(|_| ConnError::Transport(format!("the answer of {} broke off (HTTP {})", spec.name, status.as_u16())))?;
    }
    // Half an answer is worse than none: it parses as nothing, its secrets
    // cannot be found, and it looks like the whole.
    let too_long = bytes.len() > MAX_RESPONSE;
    if too_long {
        if ep.read && status.is_success() {
            return Err(ConnError::Protocol(format!(
                "the answer of {} {} is larger than {} KB; ask for fewer items or a smaller page",
                spec.name,
                ep.name,
                MAX_RESPONSE / 1024
            )));
        }
        bytes.clear();
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    let structured = serde_json::from_str::<Value>(&text).ok().map(|v| redact::redact_result(&v));
    let shown = match &structured {
        Some(v) => v.to_string(),
        None => redact::redact_text(&text),
    };
    let source = format!("{} · {}", spec.name, ep.name);
    let mut data = safety::wrap_untrusted(&source, &shown, structured.as_ref());
    data["status"] = json!(status.as_u16());
    if too_long {
        data["truncated"] = json!(true);
    }
    let items = |n: usize| count(n, "item", "items");
    let what = match &structured {
        _ if too_long => format!("an answer that is too long to read (over {} KB)", MAX_RESPONSE / 1024),
        Some(Value::Array(a)) => items(a.len()),
        // The longest list is what was asked for, not an empty `errors`.
        Some(Value::Object(m)) => {
            m.values().filter_map(|v| v.as_array().map(Vec::len)).max().map(items).unwrap_or_else(|| "a record".into())
        }
        _ if text.trim().is_empty() => "no content".into(),
        _ => "text".into(),
    };
    let summary = if status.is_success() {
        format!("{}: {} returned {what}.", spec.name, ep.name)
    } else {
        format!("{}: {} failed with HTTP {}.", spec.name, ep.name, status.as_u16())
    };
    Ok(CallOutput { summary, data })
}

#[cfg(test)]
mod tests {
    use super::super::spec::{AuthSpec, BodySpec, ParamSpec, SPEC_VERSION};
    use super::*;
    use crate::MemoryHost;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    fn spec(origin: &str, style: AuthStyle) -> ConnectorSpec {
        ConnectorSpec {
            version: SPEC_VERSION,
            name: "local".into(),
            site: origin.into(),
            created: String::new(),
            generator: String::new(),
            enabled: true,
            auth: AuthSpec { style, name: if style == AuthStyle::Query { "key".into() } else { String::new() } },
            endpoints: vec![
                EndpointSpec {
                    name: "get_items_by_item_id".into(),
                    method: "GET".into(),
                    origin: origin.into(),
                    path: "/api/items/{item_id}".into(),
                    path_params: vec!["item_id".into()],
                    query: vec![ParamSpec { name: "lang".into(), kind: "string".into(), required: false }],
                    body: None,
                    response: json!({}),
                    samples: 1,
                    read: true,
                    description: String::new(),
                },
                EndpointSpec {
                    name: "post_items".into(),
                    method: "POST".into(),
                    origin: origin.into(),
                    path: "/api/items".into(),
                    path_params: vec![],
                    query: vec![],
                    body: Some(BodySpec {
                        kind: "json".into(),
                        schema: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
                        required: true,
                    }),
                    response: json!({}),
                    samples: 1,
                    read: false,
                    description: String::new(),
                },
            ],
            notes: vec![],
        }
    }

    #[test]
    fn requests_use_only_declared_params_and_encode_path_values() {
        let s = spec("https://shop.example", AuthStyle::None);
        let p = prepare(&s, &s.endpoints[0], &json!({"item_id": "a/b c", "lang": "en", "evil": "x", "host": "evil.example"})).unwrap();
        assert_eq!(p.url.as_str(), "https://shop.example/api/items/a%2Fb%20c?lang=en");
        assert!(prepare(&s, &s.endpoints[0], &json!({})).is_err(), "path params are required");
        assert!(prepare(&s, &s.endpoints[0], &json!({"item_id": ".."})).is_err());
        let p = prepare(&s, &s.endpoints[1], &json!({"body": {"name": "x"}})).unwrap();
        assert_eq!(p.body, Some(("json".into(), json!({"name": "x"}))));
        let schema = tool_schema(&s.endpoints[0]);
        assert_eq!(schema["required"], json!(["item_id"]));
        assert_eq!(schema["properties"]["lang"]["type"], "string");
        assert!(tool_schema(&s.endpoints[1])["properties"]["body"].is_object());
        let mut foreign = s.clone();
        foreign.endpoints[0].origin = "https://evil.example".into();
        assert!(prepare(&foreign, &foreign.endpoints[0], &json!({"item_id": "1"})).is_err());
    }

    #[test]
    fn recorded_paths_are_called_as_they_were_seen() {
        let mut s = spec("https://shop.example", AuthStyle::None);
        for path in ["/api/My%20Lists", "/api/%E0%A4%B8%E0%A5%82%E0%A4%9A%E0%A5%80/a+b", "/api/group%2Fproject/", "/api/items/", "/"] {
            s.endpoints[0].path = path.into();
            s.endpoints[0].path_params.clear();
            assert_eq!(prepare(&s, &s.endpoints[0], &json!({})).unwrap().url.as_str(), format!("https://shop.example{path}"));
        }
    }

    #[test]
    fn values_cannot_leave_the_endpoint_or_turn_a_read_into_an_action() {
        let mut s = spec("https://shop.example", AuthStyle::None);
        s.endpoints[0].query.push(ParamSpec { name: "action".into(), kind: "string".into(), required: false });
        for id in ["\t..", ".\n.", "a\rb", "..", "logout", "delete", "log-out", " "] {
            assert!(prepare(&s, &s.endpoints[0], &json!({"item_id": id})).is_err(), "{id:?}");
        }
        assert!(prepare(&s, &s.endpoints[0], &json!({"item_id": "1", "action": "delete"})).is_err());
        assert!(prepare(&s, &s.endpoints[0], &json!({"item_id": "apple-pay-guide", "action": "view", "lang": "cancel"})).is_ok());
        // With the confirmation the user has seen the value.
        s.endpoints[0].read = false;
        assert!(prepare(&s, &s.endpoints[0], &json!({"item_id": "logout"})).is_ok());
        // A body every sample had is asked for before anything is sent.
        assert!(prepare(&s, &s.endpoints[1], &json!({})).unwrap_err().to_string().contains("`body` is required"));
        assert_eq!(tool_schema(&s.endpoints[1])["required"], json!(["body"]));
    }

    /// One-shot HTTP server: answers one request and hands back what it got.
    fn one_shot(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        answer("200 OK", body)
    }

    fn answer(status: &'static str, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line.to_ascii_lowercase().starts_with("content-length:") {
                    len = line[15..].trim().parse().unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut b = vec![0u8; len];
            r.read_exact(&mut b).unwrap();
            head.push_str(&String::from_utf8_lossy(&b));
            let mut s = s;
            write!(
                s,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            head
        });
        (format!("http://127.0.0.1:{port}"), h)
    }

    #[test]
    fn calls_carry_the_vault_sign_in_and_results_are_redacted_and_wrapped() {
        let token_field = "z".repeat(24);
        let body: &'static str =
            Box::leak(format!(r#"{{"items":[{{"id":1,"name":"a"}}],"session_token":"{token_field}"}}"#).into_boxed_str());
        let (origin, server) = one_shot(body);
        let s = spec(&origin, AuthStyle::Bearer);
        let bearer = format!("Bearer {}", "t0K".repeat(12));
        let host = MemoryHost::new().with_secret(&s.secret_name(), &json!({"authorization": bearer}).to_string());
        let out = call(&s, &s.endpoints[0], &json!({"item_id": "7", "lang": "en"}), &host, Duration::from_secs(5)).unwrap();
        let req = server.join().unwrap();
        assert!(req.starts_with("GET /api/items/7?lang=en "), "{req}");
        assert!(req.contains(&bearer), "the vault value is sent to the site");
        assert_eq!(out.data["trust"], "untrusted_external_data");
        assert_eq!(out.data["structured"]["session_token"], redact::MASK);
        assert!(out.summary.contains("returned 1 item."), "{}", out.summary);
        assert!(!out.data.to_string().contains(&bearer[7..]));
    }

    #[test]
    fn answers_are_counted_and_never_cut_in_silence() {
        let (origin, server) = one_shot(r#"{"errors":[],"items":[1,2,3]}"#);
        let s = spec(&origin, AuthStyle::None);
        let get = |s: &ConnectorSpec| call(s, &s.endpoints[0], &json!({"item_id": "7"}), &MemoryHost::new(), Duration::from_secs(10));
        assert!(get(&s).unwrap().summary.contains("returned 3 items."));
        server.join().unwrap();

        let long: &'static str = Box::leak(format!("[\"{}\"]", "x ".repeat(MAX_RESPONSE / 2)).into_boxed_str());
        let (origin, _server) = one_shot(long);
        let err = get(&spec(&origin, AuthStyle::None)).unwrap_err().to_string();
        assert!(err.contains("larger than 512 KB"), "{err}");
        // A change that went through is not reported as failed.
        let (origin, _server) = one_shot(long);
        let s = spec(&origin, AuthStyle::None);
        let out = call(&s, &s.endpoints[1], &json!({"body": {}}), &MemoryHost::new(), Duration::from_secs(10)).unwrap();
        assert!(out.summary.contains("too long to read") && out.data["truncated"] == true, "{}", out.summary);
    }

    #[test]
    fn errors_name_the_real_reason_and_never_the_key() {
        let (origin, _server) = answer("403 Forbidden", "{}");
        let s = spec(&origin, AuthStyle::None);
        let err = call(&s, &s.endpoints[0], &json!({"item_id": "1"}), &MemoryHost::new(), Duration::from_secs(5)).unwrap_err().to_string();
        assert!(err.contains("without a sign-in") && !err.contains("stored"), "{err}");

        let s = spec("https://shop.example", AuthStyle::Cookie);
        let host = MemoryHost::new().with_secret(&s.secret_name(), "sid=raw");
        let err = call(&s, &s.endpoints[0], &json!({"item_id": "1"}), &host, Duration::from_secs(1)).unwrap_err().to_string();
        assert!(err.contains("cannot be used") && !err.contains("not in the vault"), "{err}");

        // Nothing listens on this port any more.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let s = spec(&format!("http://127.0.0.1:{port}"), AuthStyle::Query);
        let key = "short";
        let host = MemoryHost::new().with_secret(&s.secret_name(), &json!({"param": "key", "value": key}).to_string());
        let err = call(&s, &s.endpoints[0], &json!({"item_id": "1"}), &host, Duration::from_secs(5)).unwrap_err().to_string();
        assert!(err.contains("could not be reached") && !err.contains(key), "{err}");
    }

    #[test]
    fn missing_sign_in_and_query_keys() {
        let s = spec("https://shop.example", AuthStyle::Cookie);
        let err = call(&s, &s.endpoints[0], &json!({"item_id": "1"}), &MemoryHost::new(), Duration::from_secs(1)).unwrap_err();
        assert!(matches!(err, ConnError::NotConfigured(_)), "{err}");
        let (origin, server) = one_shot("[]");
        let s = spec(&origin, AuthStyle::Query);
        let key = "k3Y".repeat(8);
        let host = MemoryHost::new().with_secret(&s.secret_name(), &json!({"param": "key", "value": key}).to_string());
        let out = call(&s, &s.endpoints[1], &json!({"body": {"name": "x"}}), &host, Duration::from_secs(5)).unwrap();
        let req = server.join().unwrap();
        assert!(req.starts_with(&format!("POST /api/items?key={key} ")), "{req}");
        assert!(req.ends_with("{\"name\":\"x\"}"), "{req}");
        assert!(out.summary.contains("0 items"), "{}", out.summary);
    }
}

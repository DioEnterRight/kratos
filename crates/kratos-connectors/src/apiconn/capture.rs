//! Turns Chrome DevTools `Network.*` events into redacted [`Exchange`]s.
//! Only XHR / fetch requests to the approved site are kept; bodies are
//! size-capped; every value is redacted before it is stored. The one raw
//! credential the connector will need later (bearer, cookie, key header or
//! key parameter) is held in [`RawAuth`] in memory and only ever moved to
//! the DPAPI vault.

use super::infer::Exchange;
use super::redact;
use super::spec::{same_site, AuthSpec, AuthStyle};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Largest response body fetched and parsed.
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// Largest request body parsed.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Most exchanges kept per build.
pub const MAX_EXCHANGES: usize = 2000;
/// Most requests in flight tracked at once.
const MAX_PENDING: usize = 512;

/// Custom headers that carry an API key or session token.
fn is_auth_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "x-api-key" | "api-key" | "apikey" | "x-auth-token" | "x-access-token" | "x-token" | "x-session-token")
        || (n.starts_with("x-") && (n.ends_with("-api-key") || n.ends_with("-auth-token")))
}

/// Query parameters that carry an API key.
fn is_auth_param(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "key" | "api_key" | "apikey" | "access_token" | "token" | "auth")
}

/// Most different credential headers (and parameters) remembered.
const MAX_CREDENTIALS: usize = 16;

/// The latest raw credentials seen on the site's API calls. Never logged:
/// `Debug` prints only which parts are present.
#[derive(Default, Clone)]
pub struct RawAuth {
    authorization: Option<String>,
    cookie: Option<String>,
    /// By lower-case header name; some sites use more than one.
    header: BTreeMap<String, String>,
    /// By parameter name.
    query: BTreeMap<String, String>,
}

fn remember(map: &mut BTreeMap<String, String>, name: &str, value: &str) {
    if map.contains_key(name) || map.len() < MAX_CREDENTIALS {
        map.insert(name.to_string(), value.to_string());
    }
}

impl std::fmt::Debug for RawAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawAuth")
            .field("authorization", &self.authorization.is_some())
            .field("cookie", &self.cookie.is_some())
            .field("header", &self.header.keys().collect::<Vec<_>>())
            .field("query", &self.query.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl RawAuth {
    /// The vault value for `auth` (JSON), or `None` when that credential was
    /// never seen.
    pub fn vault_value(&self, auth: &AuthSpec) -> Option<String> {
        let v = match auth.style {
            AuthStyle::None => return None,
            AuthStyle::Bearer => json!({ "authorization": self.authorization.clone()? }),
            AuthStyle::Cookie => json!({ "cookie": self.cookie.clone()? }),
            AuthStyle::Header => {
                let name = auth.name.to_ascii_lowercase();
                json!({ "header": name, "value": self.header.get(&name)? })
            }
            AuthStyle::Query => json!({ "param": auth.name, "value": self.query.get(&auth.name)? }),
        };
        Some(v.to_string())
    }
}

#[derive(Default)]
struct Pending {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    post_data: Option<String>,
    status: u16,
    mime: String,
}

/// What the explorer must do for the recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Followup {
    /// Fetch the response body of this request (`Network.getResponseBody`).
    Body(String),
}

/// Builds exchanges from DevTools events.
pub struct Recorder {
    site_host: String,
    pending: HashMap<String, Pending>,
    extra: HashMap<String, Vec<(String, String)>>,
    pub exchanges: Vec<Exchange>,
    /// Redacted one-line-per-request log for the review file.
    pub log: Vec<Value>,
    pub auth: RawAuth,
    pub blocked: usize,
}

fn headers_of(v: &Value) -> Vec<(String, String)> {
    v.as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect())
        .unwrap_or_default()
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

impl Recorder {
    pub fn new(site_host: &str) -> Self {
        Self {
            site_host: site_host.to_ascii_lowercase(),
            pending: HashMap::new(),
            extra: HashMap::new(),
            exchanges: Vec::new(),
            log: Vec::new(),
            auth: RawAuth::default(),
            blocked: 0,
        }
    }

    /// True for a URL on the approved site (https, or loopback http).
    pub fn on_site(&self, url: &str) -> bool {
        let Ok(u) = url::Url::parse(url) else { return false };
        let Some(origin_host) = super::spec::origin_host(&u.origin().ascii_serialization()) else { return false };
        same_site(&origin_host, &self.site_host)
    }

    /// Feed one DevTools event; returns the follow-ups it needs.
    pub fn on_event(&mut self, ev: &Value) -> Vec<Followup> {
        let method = ev.get("method").and_then(Value::as_str).unwrap_or("");
        let p = ev.get("params").cloned().unwrap_or(Value::Null);
        let id = p.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
        match method {
            "Network.requestWillBeSent" => {
                let kind = p.get("type").and_then(Value::as_str).unwrap_or("");
                let url = p.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
                if !matches!(kind, "XHR" | "Fetch") || !self.on_site(url) || id.is_empty() || self.pending.len() >= MAX_PENDING {
                    return Vec::new();
                }
                let post = p.pointer("/request/postData").and_then(Value::as_str).map(|s| s.chars().take(MAX_REQUEST_BYTES).collect());
                self.pending.insert(
                    id,
                    Pending {
                        url: url.to_string(),
                        method: p.pointer("/request/method").and_then(Value::as_str).unwrap_or("GET").to_ascii_uppercase(),
                        headers: headers_of(p.pointer("/request/headers").unwrap_or(&Value::Null)),
                        post_data: post,
                        ..Default::default()
                    },
                );
                Vec::new()
            }
            "Network.requestWillBeSentExtraInfo" => {
                if !id.is_empty() && self.extra.len() < MAX_PENDING {
                    self.extra.insert(id, headers_of(p.get("headers").unwrap_or(&Value::Null)));
                }
                Vec::new()
            }
            "Network.responseReceived" => {
                if let Some(pd) = self.pending.get_mut(&id) {
                    pd.status = p.pointer("/response/status").and_then(Value::as_u64).and_then(|s| u16::try_from(s).ok()).unwrap_or(0);
                    pd.mime = p.pointer("/response/mimeType").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                }
                Vec::new()
            }
            "Network.loadingFinished" => {
                let Some(pd) = self.pending.get(&id) else {
                    self.extra.remove(&id);
                    return Vec::new();
                };
                let small = p.get("encodedDataLength").and_then(Value::as_u64).is_none_or(|n| n <= MAX_RESPONSE_BYTES as u64);
                if pd.mime.contains("json") && small && pd.method != "HEAD" {
                    vec![Followup::Body(id)]
                } else {
                    self.complete(&id, None);
                    Vec::new()
                }
            }
            "Network.loadingFailed" => {
                // A request the exploration policy refused is already recorded.
                let refused = p.get("blockedReason").and_then(Value::as_str) == Some("inspector")
                    || p.get("errorText").and_then(Value::as_str) == Some("net::ERR_BLOCKED_BY_CLIENT");
                if refused {
                    self.pending.remove(&id);
                }
                if self.pending.contains_key(&id) {
                    self.complete(&id, None);
                } else {
                    self.extra.remove(&id);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Finish request `id` with its (raw) response body, if fetched.
    pub fn complete(&mut self, id: &str, body: Option<&str>) {
        let Some(mut pd) = self.pending.remove(id) else { return };
        if let Some(extra) = self.extra.remove(id) {
            for (k, v) in extra {
                if header(&pd.headers, &k).is_none() {
                    pd.headers.push((k, v));
                }
            }
        }
        let response = body
            .filter(|b| b.len() <= MAX_RESPONSE_BYTES)
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
            .map(|v| redact::redact_json(&v));
        self.push(&pd.method, &pd.url, &pd.headers, pd.post_data.as_deref(), pd.status, response, false);
    }

    /// Record a request the exploration policy refused to send.
    pub fn record_blocked(&mut self, method: &str, url: &str, headers: &[(String, String)], post_data: Option<&str>) {
        self.blocked += 1;
        if self.on_site(url) {
            self.push(&method.to_ascii_uppercase(), url, headers, post_data, 0, None, true);
        }
    }

    /// Count (and log) a refused request that is no API call: a page, a form
    /// post, a beacon.
    pub fn note_blocked(&mut self, method: &str, url: &str) {
        self.blocked += 1;
        if self.on_site(url) {
            self.log.push(json!({ "method": method, "url": redact::redact_url(url), "status": 0, "blocked": true }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        method: &str,
        raw_url: &str,
        headers: &[(String, String)],
        post: Option<&str>,
        status: u16,
        response: Option<Value>,
        blocked: bool,
    ) {
        let Ok(u) = url::Url::parse(raw_url) else { return };
        let auth = self.observe_auth(&u, headers);
        let redacted = redact::redact_url(raw_url);
        self.log.push(json!({ "method": method, "url": redacted, "status": status, "blocked": blocked, "auth": auth.style.label() }));
        if self.exchanges.len() >= MAX_EXCHANGES {
            return;
        }
        let path: String = u.path_segments().map(|s| s.map(redact::redact_segment).collect::<Vec<_>>().join("/")).unwrap_or_default();
        let query: Vec<(String, String)> = u.query_pairs().map(|(k, v)| (k.to_string(), redact::redact_query_value(&k, &v))).collect();
        let content_type = header(headers, "content-type").unwrap_or("").to_ascii_lowercase();
        let (body, body_kind) = match post.filter(|p| !p.trim().is_empty()) {
            Some(p) if content_type.contains("json") || p.trim_start().starts_with('{') || p.trim_start().starts_with('[') => {
                match serde_json::from_str::<Value>(p) {
                    Ok(v) => (Some(redact::redact_json(&v)), Some("json".to_string())),
                    Err(_) => (None, None),
                }
            }
            Some(p) if content_type.contains("x-www-form-urlencoded") => {
                let fields: serde_json::Map<String, Value> =
                    redact::redact_form(p).into_iter().map(|(k, v)| (k, Value::String(v))).collect();
                (Some(Value::Object(fields)), Some("form".to_string()))
            }
            _ => (None, None),
        };
        self.exchanges.push(Exchange {
            method: method.to_string(),
            origin: u.origin().ascii_serialization(),
            path: format!("/{path}"),
            query,
            body,
            body_kind,
            status,
            response,
            auth,
            blocked,
        });
    }

    /// The auth a request carries; keeps the raw value of the strongest kind.
    fn observe_auth(&mut self, u: &url::Url, headers: &[(String, String)]) -> AuthSpec {
        if let Some(a) =
            header(headers, "authorization").filter(|a| a.len() > 7 && a.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("bearer ")))
        {
            self.auth.authorization = Some(a.to_string());
            return AuthSpec { style: AuthStyle::Bearer, name: String::new() };
        }
        // `Token …`, `Basic …` or a bare JWT: sent back as it was. A digest or
        // Windows sign-in is made for one request and cannot be repeated.
        let one_time = |a: &str| {
            let scheme = a.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            matches!(scheme.as_str(), "bearer" | "digest" | "negotiate" | "ntlm")
        };
        if let Some(a) = header(headers, "authorization").map(str::trim).filter(|a| !a.is_empty() && !one_time(a)) {
            remember(&mut self.auth.header, "authorization", a);
            return AuthSpec { style: AuthStyle::Header, name: "authorization".into() };
        }
        if let Some((n, v)) = headers.iter().find(|(n, v)| is_auth_header(n) && !v.is_empty()) {
            remember(&mut self.auth.header, &n.to_ascii_lowercase(), v);
            return AuthSpec { style: AuthStyle::Header, name: n.to_ascii_lowercase() };
        }
        if let Some(c) = header(headers, "cookie").filter(|c| !c.trim().is_empty()) {
            self.auth.cookie = Some(c.to_string());
            return AuthSpec { style: AuthStyle::Cookie, name: String::new() };
        }
        if let Some((n, v)) = u.query_pairs().find(|(n, v)| is_auth_param(n) && !v.is_empty()) {
            remember(&mut self.auth.query, &n, &v);
            return AuthSpec { style: AuthStyle::Query, name: n.to_string() };
        }
        AuthSpec::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(n: usize) -> String {
        (0..n).map(|i| char::from(b"Qx7Lm2Rt9Kp4Zw8"[i % 15])).collect()
    }

    fn sent(id: &str, url: &str, method: &str, headers: Value, post: Option<&str>) -> Value {
        let mut req = json!({"url": url, "method": method, "headers": headers});
        if let Some(p) = post {
            req["postData"] = json!(p);
        }
        json!({"method": "Network.requestWillBeSent", "params": {"requestId": id, "type": "Fetch", "request": req}})
    }

    #[test]
    fn site_api_calls_are_recorded_redacted_and_auth_kept_apart() {
        let mut r = Recorder::new("www.shop.example");
        let bearer = format!("Bearer {}", fake(40));
        let pw = fake(14);
        r.on_event(&sent(
            "1",
            &format!("https://api.shop.example/v1/login?session={}", fake(30)),
            "POST",
            json!({"Authorization": bearer, "Content-Type": "application/json"}),
            Some(&format!("{{\"user\":\"alice\",\"password\":\"{pw}\"}}")),
        ));
        r.on_event(&json!({"method": "Network.responseReceived", "params": {"requestId": "1", "response": {"status": 200, "mimeType": "application/json"}}}));
        let f = r.on_event(&json!({"method": "Network.loadingFinished", "params": {"requestId": "1", "encodedDataLength": 40}}));
        assert_eq!(f, vec![Followup::Body("1".into())]);
        r.complete("1", Some(&format!("{{\"token\":\"{}\",\"user\":{{\"id\":7}}}}", fake(32))));
        // Off-site and non-XHR requests are ignored.
        r.on_event(&sent("2", "https://tracker.example.net/x", "GET", json!({}), None));
        r.on_event(&json!({"method": "Network.requestWillBeSent", "params": {"requestId": "3", "type": "Document", "request": {"url": "https://www.shop.example/", "method": "GET", "headers": {}}}}));
        assert_eq!(r.exchanges.len(), 1);
        let e = &r.exchanges[0];
        assert_eq!(e.origin, "https://api.shop.example");
        assert_eq!(e.path, "/v1/login");
        assert_eq!(e.auth.style, AuthStyle::Bearer);
        assert_eq!(e.body.as_ref().unwrap()["password"], redact::MASK);
        assert_eq!(e.response.as_ref().unwrap()["token"], redact::MASK);
        assert_eq!(e.query[0].1, redact::MASK);
        let stored = format!("{:?} {:?}", r.exchanges, r.log);
        assert!(!stored.contains(&bearer[7..]) && !stored.contains(&pw), "nothing secret is stored: {stored}");
        assert!(!format!("{:?}", r.auth).contains(&bearer[7..]), "Debug never shows the credential");
        let vault = r.auth.vault_value(&AuthSpec { style: AuthStyle::Bearer, name: String::new() }).unwrap();
        assert!(vault.contains(&bearer), "the raw value goes to the vault only");
        assert!(r.auth.vault_value(&AuthSpec { style: AuthStyle::Cookie, name: String::new() }).is_none());
    }

    #[test]
    fn every_authorization_scheme_and_every_key_header_is_kept() {
        let mut r = Recorder::new("shop.example");
        let send = |r: &mut Recorder, id: &str, url: &str, headers: Value| {
            r.on_event(&sent(id, url, "GET", headers, None));
            r.on_event(&json!({"method": "Network.loadingFinished", "params": {"requestId": id}}));
        };
        let (token, key, other) = (format!("Token {}", fake(20)), fake(21), fake(22));
        send(&mut r, "1", "https://shop.example/api/a", json!({"Authorization": token}));
        send(&mut r, "2", "https://shop.example/api/b", json!({"X-Api-Key": key}));
        send(&mut r, "3", "https://shop.example/api/c", json!({"X-Auth-Token": other}));
        send(&mut r, "4", "https://shop.example/api/d", json!({"Authorization": "Negotiate abc"}));
        let styles: Vec<(AuthStyle, &str)> = r.exchanges.iter().map(|e| (e.auth.style, e.auth.name.as_str())).collect();
        assert_eq!(
            styles,
            vec![
                (AuthStyle::Header, "authorization"),
                (AuthStyle::Header, "x-api-key"),
                (AuthStyle::Header, "x-auth-token"),
                (AuthStyle::None, "")
            ]
        );
        for (name, value) in [("authorization", &token), ("x-api-key", &key), ("X-Auth-Token", &other)] {
            let vault = r.auth.vault_value(&AuthSpec { style: AuthStyle::Header, name: name.into() }).unwrap();
            assert!(vault.contains(value.as_str()), "{name}");
        }
        let shown = format!("{:?} {:?}", r.auth, r.log);
        assert!(!shown.contains(&token[6..]) && !shown.contains(&key), "{shown}");
    }

    #[test]
    fn failed_and_refused_requests_leave_nothing_behind() {
        let mut r = Recorder::new("shop.example");
        for i in 0..MAX_PENDING + 10 {
            let id = format!("t{i}");
            r.on_event(&json!({"method": "Network.requestWillBeSentExtraInfo", "params": {"requestId": id, "headers": {}}}));
            r.on_event(&json!({"method": "Network.loadingFailed", "params": {"requestId": id, "errorText": "net::ERR_FAILED"}}));
        }
        assert!(r.extra.is_empty(), "failed trackers never fill the table");
        // Refused by the policy: one record, marked as blocked.
        r.on_event(&sent("1", "https://shop.example/api/cart", "POST", json!({}), None));
        r.record_blocked("POST", "https://shop.example/api/cart", &[], None);
        r.on_event(&json!({"method": "Network.loadingFailed", "params": {"requestId": "1", "blockedReason": "inspector"}}));
        assert_eq!((r.exchanges.len(), r.log.len(), r.blocked), (1, 1, 1));
        assert!(r.exchanges[0].blocked && r.pending.is_empty());
        // A beacon is counted and logged, but it is no endpoint.
        r.note_blocked("POST", "https://shop.example/analytics");
        assert_eq!((r.exchanges.len(), r.log.len(), r.blocked), (1, 2, 2));
    }

    #[test]
    fn cookies_from_extra_info_and_blocked_requests_are_recorded() {
        let mut r = Recorder::new("app.example.com");
        r.on_event(&json!({"method": "Network.requestWillBeSentExtraInfo", "params": {"requestId": "9", "headers": {"Cookie": format!("sid={}", fake(24))}}}));
        r.on_event(&sent("9", "https://app.example.com/api/feed?page=1", "GET", json!({}), None));
        r.on_event(&json!({"method": "Network.loadingFinished", "params": {"requestId": "9"}}));
        assert_eq!(r.exchanges[0].auth.style, AuthStyle::Cookie);
        assert!(r.auth.vault_value(&AuthSpec { style: AuthStyle::Cookie, name: String::new() }).unwrap().contains("sid="));
        r.record_blocked("delete", "https://app.example.com/api/items/42", &[], None);
        assert_eq!(r.blocked, 1);
        assert!(r.exchanges[1].blocked && r.exchanges[1].method == "DELETE");
        r.on_event(&sent(
            "10",
            "https://app.example.com/api/form",
            "POST",
            json!({"content-type": "application/x-www-form-urlencoded"}),
            Some("a=1&otp=123456"),
        ));
        r.on_event(&json!({"method": "Network.loadingFailed", "params": {"requestId": "10"}}));
        let form = r.exchanges[2].body.as_ref().unwrap();
        assert_eq!(form["a"], "1");
        assert_eq!(form["otp"], redact::MASK);
        assert_eq!(r.exchanges[2].body_kind.as_deref(), Some("form"));
    }
}

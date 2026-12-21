//! OAuth 2.1 for connectors: PKCE (S256), metadata discovery (RFC 9728
//! protected-resource metadata, RFC 8414 / OpenID authorization-server
//! metadata), dynamic client registration (RFC 7591), the loopback redirect
//! (RFC 8252: 127.0.0.1, random port, system browser), code exchange and
//! refresh. Token sets live only in the vault, as JSON.

use crate::host::ConnectorHost;
use crate::http::Bearer;
use crate::{CResult, ConnError};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Unix time in seconds.
pub fn now_secs() -> u64 {
    u64::try_from(kratos_core::unix_secs()).unwrap_or(0)
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Unguessable text from the OS random source (via UUID v4, 122 bits each).
pub fn random_token(uuids: usize) -> String {
    (0..uuids.max(1)).map(|_| uuid::Uuid::new_v4().simple().to_string()).collect()
}

/// A PKCE verifier and its S256 challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Self {
        // 96 hex chars: inside RFC 7636's 43..=128 unreserved-character range.
        Self::from_verifier(&random_token(3))
    }

    pub fn from_verifier(verifier: &str) -> Self {
        Self { verifier: verifier.to_string(), challenge: b64url(&Sha256::digest(verifier.as_bytes())) }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

/// Authorization-server endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthServerMeta {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub scopes_supported: Vec<String>,
}

impl AuthServerMeta {
    pub fn parse(v: &Value) -> CResult<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let (Some(auth), Some(token)) = (s("authorization_endpoint"), s("token_endpoint")) else {
            return Err(ConnError::Protocol("authorization-server metadata lacks authorization/token endpoints".into()));
        };
        if let Some(methods) = v.get("code_challenge_methods_supported").and_then(Value::as_array) {
            if !methods.iter().any(|m| m == "S256") {
                return Err(ConnError::Protocol("the authorization server does not support PKCE S256".into()));
            }
        }
        for url in [&auth, &token] {
            if !url.starts_with("https://") && !kratos_core::connectors::valid_http_url(url) {
                return Err(ConnError::Denied(format!("refusing insecure OAuth endpoint `{url}`")));
            }
        }
        Ok(Self {
            issuer: s("issuer").unwrap_or_default(),
            authorization_endpoint: auth,
            token_endpoint: token,
            registration_endpoint: s("registration_endpoint"),
            scopes_supported: v
                .get("scopes_supported")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default(),
        })
    }
}

/// RFC 9728 protected-resource metadata (the parts used here).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProtectedResource {
    pub resource: String,
    pub authorization_servers: Vec<String>,
    pub scopes_supported: Vec<String>,
}

impl ProtectedResource {
    pub fn parse(v: &Value) -> CResult<Self> {
        let list = |k: &str| -> Vec<String> {
            v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
        };
        let servers = list("authorization_servers");
        if servers.is_empty() {
            return Err(ConnError::Protocol("protected-resource metadata names no authorization server".into()));
        }
        Ok(Self {
            resource: v.get("resource").and_then(Value::as_str).unwrap_or("").to_string(),
            authorization_servers: servers,
            scopes_supported: list("scopes_supported"),
        })
    }
}

/// `(origin, path)` of a URL, path without a trailing slash ("" for root).
fn split_url(u: &str) -> CResult<(String, String)> {
    let parsed = url::Url::parse(u).map_err(|e| ConnError::Protocol(format!("bad URL `{u}`: {e}")))?;
    let origin = parsed.origin().ascii_serialization();
    let path = parsed.path().trim_end_matches('/').to_string();
    Ok((origin, path))
}

/// Where to look for the protected-resource metadata of an MCP endpoint,
/// most specific first.
pub fn resource_metadata_urls(server_url: &str) -> CResult<Vec<String>> {
    let (origin, path) = split_url(server_url)?;
    let mut urls = Vec::new();
    if !path.is_empty() {
        urls.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
    }
    urls.push(format!("{origin}/.well-known/oauth-protected-resource"));
    Ok(urls)
}

/// Where to look for authorization-server metadata of `issuer`.
pub fn auth_server_metadata_urls(issuer: &str) -> CResult<Vec<String>> {
    let (origin, path) = split_url(issuer)?;
    Ok(if path.is_empty() {
        vec![format!("{origin}/.well-known/oauth-authorization-server"), format!("{origin}/.well-known/openid-configuration")]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
        ]
    })
}

/// `resource_metadata="…"` from a `WWW-Authenticate: Bearer …` header.
pub fn www_authenticate_param(header: &str, key: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let needle = format!("{key}=");
    let mut from = 0;
    while let Some(pos) = lower[from..].find(&needle) {
        let at = from + pos;
        let boundary = at == 0 || matches!(lower.as_bytes()[at - 1], b' ' | b',' | b'\t');
        let rest = &header[at + needle.len()..];
        if boundary {
            return Some(match rest.strip_prefix('"') {
                Some(q) => q.split('"').next().unwrap_or("").to_string(),
                None => rest.split([',', ' ']).next().unwrap_or("").to_string(),
            });
        }
        from = at + needle.len();
    }
    None
}

fn get_json(http: &reqwest::blocking::Client, url: &str) -> Option<Value> {
    let resp =
        http.get(url).header("Accept", "application/json").header("MCP-Protocol-Version", crate::PROTOCOL_VERSIONS[0]).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json().ok()
}

/// Everything needed to start the authorization-code flow for an MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub meta: AuthServerMeta,
    /// RFC 8707 `resource` parameter (the canonical server URI).
    pub resource: String,
    pub scopes: Vec<String>,
}

/// Discover the authorization server of an MCP endpoint.
pub fn discover(http: &reqwest::blocking::Client, server_url: &str, www_authenticate: Option<&str>) -> CResult<Discovery> {
    let mut prm_urls = Vec::new();
    if let Some(u) = www_authenticate.and_then(|h| www_authenticate_param(h, "resource_metadata")) {
        prm_urls.push(u);
    }
    prm_urls.extend(resource_metadata_urls(server_url)?);
    let header_scope = www_authenticate.and_then(|h| www_authenticate_param(h, "scope"));
    let prm = prm_urls.iter().find_map(|u| get_json(http, u)).and_then(|v| ProtectedResource::parse(&v).ok());
    let resource = prm.as_ref().map(|p| p.resource.clone()).filter(|r| !r.is_empty()).unwrap_or_else(|| server_url.trim().to_string());
    let issuers = match &prm {
        Some(p) => p.authorization_servers.clone(),
        // 2025-03-26 servers: the MCP origin is the authorization server.
        None => vec![split_url(server_url)?.0],
    };
    for issuer in &issuers {
        for u in auth_server_metadata_urls(issuer)? {
            if let Some(meta) = get_json(http, &u).and_then(|v| AuthServerMeta::parse(&v).ok()) {
                let mut scopes: Vec<String> =
                    header_scope.as_deref().map(|s| s.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
                if scopes.is_empty() {
                    scopes = prm.as_ref().map(|p| p.scopes_supported.clone()).unwrap_or_default();
                }
                return Ok(Discovery { meta, resource, scopes });
            }
        }
    }
    if prm.is_none() {
        // Last resort of the 2025-03-26 spec: default endpoints on the origin.
        let origin = split_url(server_url)?.0;
        return Ok(Discovery {
            meta: AuthServerMeta {
                issuer: origin.clone(),
                authorization_endpoint: format!("{origin}/authorize"),
                token_endpoint: format!("{origin}/token"),
                registration_endpoint: Some(format!("{origin}/register")),
                scopes_supported: Vec::new(),
            },
            resource,
            scopes: Vec::new(),
        });
    }
    Err(ConnError::Protocol("could not read the authorization server's metadata".into()))
}

/// A registered (or configured) OAuth client.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClientReg {
    pub client_id: String,
    pub client_secret: Option<String>,
}

/// RFC 7591 dynamic client registration as a public native client.
pub fn register_client(http: &reqwest::blocking::Client, endpoint: &str, redirect_uri: &str) -> CResult<ClientReg> {
    let body = json!({
        "client_name": "KRATOS",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "application_type": "native"
    });
    let resp = http.post(endpoint).json(&body).send().map_err(|e| ConnError::Transport(format!("client registration failed: {e}")))?;
    let status = resp.status();
    let v: Value = resp.json().unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(ConnError::Protocol(format!(
            "client registration refused (HTTP {}): {}",
            status.as_u16(),
            v.get("error_description").or_else(|| v.get("error")).and_then(Value::as_str).unwrap_or("no detail")
        )));
    }
    parse_registration(&v)
}

pub fn parse_registration(v: &Value) -> CResult<ClientReg> {
    let id = v.get("client_id").and_then(Value::as_str).filter(|s| !s.is_empty());
    let Some(id) = id else { return Err(ConnError::Protocol("registration response has no client_id".into())) };
    Ok(ClientReg {
        client_id: id.to_string(),
        client_secret: v.get("client_secret").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
    })
}

/// The browser URL for the authorization request.
#[allow(clippy::too_many_arguments)]
pub fn authorize_url(
    endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    scopes: &[String],
    state: &str,
    challenge: &str,
    resource: Option<&str>,
    extra: &[(&str, &str)],
) -> CResult<String> {
    let mut u = url::Url::parse(endpoint).map_err(|e| ConnError::Protocol(format!("bad authorization endpoint: {e}")))?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256");
        if !scopes.is_empty() {
            q.append_pair("scope", &scopes.join(" "));
        }
        if let Some(r) = resource {
            q.append_pair("resource", r);
        }
        for (k, v) in extra {
            q.append_pair(k, v);
        }
    }
    Ok(u.into())
}

/// A token set as stored in the vault (JSON). Not `Debug` so it cannot be logged.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub scope: String,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub resource: Option<String>,
}

impl TokenSet {
    /// Build from a token-endpoint response.
    pub fn from_response(
        v: &Value,
        token_endpoint: &str,
        client: &ClientReg,
        resource: Option<&str>,
        previous_refresh: Option<String>,
    ) -> CResult<Self> {
        let Some(access) = v.get("access_token").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            let why = v.get("error_description").or_else(|| v.get("error")).and_then(Value::as_str).unwrap_or("no access_token");
            return Err(ConnError::Unauthorized { www_authenticate: Some(why.to_string()) });
        };
        let expires_in = v.get("expires_in").and_then(|e| e.as_u64().or_else(|| e.as_str().and_then(|s| s.parse().ok())));
        Ok(Self {
            access_token: access.to_string(),
            refresh_token: v.get("refresh_token").and_then(Value::as_str).map(str::to_string).or(previous_refresh),
            expires_at: expires_in.map(|s| crate::oauth::now_secs() + s),
            scope: v.get("scope").and_then(Value::as_str).unwrap_or("").to_string(),
            token_endpoint: token_endpoint.to_string(),
            client_id: client.client_id.clone(),
            client_secret: client.client_secret.clone(),
            resource: resource.map(str::to_string),
        })
    }

    /// True when the access token is expired or about to (60 s skew).
    pub fn expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|t| now + 60 >= t)
    }

    pub fn load(host: &dyn ConnectorHost, name: &str) -> Option<Self> {
        host.secret(name).and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save(&self, host: &dyn ConnectorHost, name: &str) -> CResult<()> {
        let text = serde_json::to_string(self).map_err(|e| ConnError::Protocol(e.to_string()))?;
        host.store_secret(name, &text)
    }

    fn client(&self) -> ClientReg {
        ClientReg { client_id: self.client_id.clone(), client_secret: self.client_secret.clone() }
    }
}

fn token_request(http: &reqwest::blocking::Client, endpoint: &str, form: &[(&str, &str)]) -> CResult<Value> {
    let resp = http
        .post(endpoint)
        .header("Accept", "application/json")
        .form(form)
        .send()
        .map_err(|e| ConnError::Transport(format!("token endpoint unreachable: {e}")))?;
    let status = resp.status();
    let v: Value = resp.json().unwrap_or(Value::Null);
    if !status.is_success() {
        let why = v.get("error_description").or_else(|| v.get("error")).and_then(Value::as_str).unwrap_or("refused");
        return Err(ConnError::Unauthorized { www_authenticate: Some(format!("HTTP {}: {why}", status.as_u16())) });
    }
    Ok(v)
}

/// Exchange an authorization code.
pub fn exchange_code(
    http: &reqwest::blocking::Client,
    token_endpoint: &str,
    client: &ClientReg,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
    resource: Option<&str>,
) -> CResult<TokenSet> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client.client_id.as_str()),
        ("code_verifier", verifier),
    ];
    if let Some(s) = client.client_secret.as_deref() {
        form.push(("client_secret", s));
    }
    if let Some(r) = resource {
        form.push(("resource", r));
    }
    let v = token_request(http, token_endpoint, &form)?;
    TokenSet::from_response(&v, token_endpoint, client, resource, None)
}

/// Use the refresh token; keeps the old refresh token when none is returned.
pub fn refresh(http: &reqwest::blocking::Client, old: &TokenSet) -> CResult<TokenSet> {
    let Some(rt) = old.refresh_token.as_deref() else {
        return Err(ConnError::Unauthorized { www_authenticate: Some("no refresh token".into()) });
    };
    let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", old.client_id.as_str())];
    if let Some(s) = old.client_secret.as_deref() {
        form.push(("client_secret", s));
    }
    if let Some(r) = old.resource.as_deref() {
        form.push(("resource", r));
    }
    let v = token_request(http, &old.token_endpoint, &form)?;
    let mut fresh = TokenSet::from_response(&v, &old.token_endpoint, &old.client(), old.resource.as_deref(), old.refresh_token.clone())?;
    if fresh.scope.is_empty() {
        fresh.scope = old.scope.clone();
    }
    Ok(fresh)
}

/// The loopback redirect listener (127.0.0.1 only).
pub struct Loopback {
    listener: TcpListener,
    port: u16,
}

/// What the browser lands on.
const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>KRATOS</title><body style=\"background:#05070a;color:#e8f4ff;font:16px Segoe UI,sans-serif;display:grid;place-items:center;height:90vh\"><div><h2 style=\"letter-spacing:.3em\">KRATOS</h2><p>%MSG%</p><p style=\"opacity:.6\">You can close this tab.</p></div>";

impl Loopback {
    /// Bind 127.0.0.1 on `port` (0 = random).
    pub fn bind(port: u16) -> CResult<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| ConnError::Transport(format!("could not open the sign-in listener: {e}")))?;
        let port = listener.local_addr().map_err(|e| ConnError::Transport(e.to_string()))?.port();
        listener.set_nonblocking(true).map_err(|e| ConnError::Transport(e.to_string()))?;
        Ok(Self { listener, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn redirect_uri(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// Wait for the browser redirect carrying `state`; returns the code.
    pub fn wait_for_code(&self, path: &str, state: &str, timeout: Duration) -> CResult<String> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = handle_redirect(stream, path, state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(ConnError::Timeout(timeout.as_secs()));
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(e) => return Err(ConnError::Transport(format!("sign-in listener failed: {e}"))),
            }
        }
    }
}

/// Parse `GET /path?query HTTP/1.1` into the query pairs when the path matches.
pub fn parse_redirect(request_line: &str, path: &str) -> Option<Vec<(String, String)>> {
    let mut parts = request_line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let (p, q) = target.split_once('?').unwrap_or((target, ""));
    if p != path {
        return None;
    }
    Some(url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
}

fn respond(mut stream: TcpStream, status: &str, msg: &str) {
    let body = DONE_PAGE.replace("%MSG%", msg);
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

/// `None` = not the redirect (favicon, probes): keep waiting.
fn handle_redirect(mut stream: TcpStream, path: &str, state: &str) -> Option<CResult<String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    while len < buf.len() {
        match stream.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => {
                len += n;
                if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let head = String::from_utf8_lossy(&buf[..len]).into_owned();
    let line = head.lines().next().unwrap_or("");
    let Some(pairs) = parse_redirect(line, path) else {
        respond(stream, "404 Not Found", "Not the sign-in page.");
        return None;
    };
    let get = |k: &str| pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
    if get("state").as_deref() != Some(state) {
        respond(stream, "400 Bad Request", "Sign-in rejected: the response did not match this request.");
        return Some(Err(ConnError::Denied("sign-in response had the wrong state (possible forgery); try again".into())));
    }
    if let Some(err) = get("error") {
        respond(stream, "200 OK", "Sign-in was cancelled.");
        let detail = get("error_description").unwrap_or_default();
        return Some(Err(ConnError::Denied(format!("sign-in cancelled ({err}) {detail}").trim().to_string())));
    }
    match get("code").filter(|c| !c.is_empty()) {
        Some(code) => {
            respond(stream, "200 OK", "Signed in. KRATOS is connected.");
            Some(Ok(code))
        }
        None => {
            respond(stream, "400 Bad Request", "The sign-in response had no code.");
            Some(Err(ConnError::Protocol("the sign-in redirect had no code".into())))
        }
    }
}

/// Parameters of one authorization-code + PKCE sign-in.
pub struct Flow<'a> {
    pub authorization_endpoint: &'a str,
    pub token_endpoint: &'a str,
    /// `None` = register dynamically at this endpoint first.
    pub client: Option<ClientReg>,
    pub registration_endpoint: Option<&'a str>,
    pub scopes: Vec<String>,
    pub resource: Option<&'a str>,
    pub extra: Vec<(&'a str, &'a str)>,
    /// Fixed loopback port (Spotify needs a pre-registered redirect); 0 = random.
    pub port: u16,
    pub path: &'a str,
    pub timeout: Duration,
}

/// Run the whole browser flow and return the token set.
pub fn run_flow(host: &dyn ConnectorHost, http: &reqwest::blocking::Client, flow: Flow<'_>) -> CResult<TokenSet> {
    let lb = Loopback::bind(flow.port)?;
    let redirect = lb.redirect_uri(flow.path);
    let client = match flow.client {
        Some(c) => c,
        None => match flow.registration_endpoint {
            Some(ep) => register_client(http, ep, &redirect)?,
            None => return Err(ConnError::NotConfigured("this server has no client registration; add a client ID for it".into())),
        },
    };
    let pkce = Pkce::new();
    let state = random_token(1);
    let url = authorize_url(
        flow.authorization_endpoint,
        &client.client_id,
        &redirect,
        &flow.scopes,
        &state,
        &pkce.challenge,
        flow.resource,
        &flow.extra,
    )?;
    host.open_browser(&url)?;
    let code = lb.wait_for_code(flow.path, &state, flow.timeout)?;
    exchange_code(http, flow.token_endpoint, &client, &code, &redirect, &pkce.verifier, flow.resource)
}

/// A vault-backed bearer that refreshes expired tokens.
pub struct VaultBearer {
    host: Arc<dyn ConnectorHost>,
    name: String,
    http: reqwest::blocking::Client,
    lock: Mutex<()>,
}

impl VaultBearer {
    pub fn new(host: Arc<dyn ConnectorHost>, name: String) -> CResult<Self> {
        Ok(Self { host, name, http: crate::http_client(Duration::from_secs(20))?, lock: Mutex::new(()) })
    }

    fn do_refresh(&self, old: &TokenSet) -> Option<TokenSet> {
        match refresh(&self.http, old) {
            Ok(fresh) => {
                if let Err(e) = fresh.save(self.host.as_ref(), &self.name) {
                    tracing::warn!("could not store the refreshed token: {e}");
                }
                Some(fresh)
            }
            Err(ConnError::Unauthorized { .. }) => {
                // The refresh token was revoked or expired: keep the record but
                // mark it dead so the status reads "needs sign-in".
                tracing::info!("refresh token refused; sign-in needed");
                let dead = TokenSet { refresh_token: None, expires_at: Some(0), ..old.clone() };
                if let Err(e) = dead.save(self.host.as_ref(), &self.name) {
                    tracing::warn!("could not mark the token expired: {e}");
                }
                None
            }
            Err(e) => {
                tracing::info!("token refresh failed: {e}");
                None
            }
        }
    }

    /// A valid access token, refreshed when expired.
    pub fn access_token(&self) -> Option<String> {
        let _g = self.lock.lock().ok()?;
        let t = TokenSet::load(self.host.as_ref(), &self.name)?;
        if t.expired(crate::oauth::now_secs()) {
            return self.do_refresh(&t).map(|f| f.access_token);
        }
        Some(t.access_token)
    }
}

impl Bearer for VaultBearer {
    fn token(&self) -> Option<String> {
        self.access_token()
    }

    fn refresh(&self) -> bool {
        let Ok(_g) = self.lock.lock() else { return false };
        TokenSet::load(self.host.as_ref(), &self.name).and_then(|t| self.do_refresh(&t)).is_some()
    }
}

/// A static bearer (token from the vault, e.g. a GitHub PAT).
pub struct StaticBearer {
    pub host: Arc<dyn ConnectorHost>,
    pub name: String,
}

impl Bearer for StaticBearer {
    fn token(&self) -> Option<String> {
        self.host.secret(&self.name).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    fn refresh(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc7636_appendix_b() {
        let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let fresh = Pkce::new();
        assert_eq!(fresh.verifier.len(), 96);
        assert!(fresh.verifier.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert_ne!(Pkce::new().verifier, fresh.verifier);
        assert!(!fresh.challenge.contains(['=', '+', '/']));
    }

    #[test]
    fn metadata_urls_follow_rfc9728_and_rfc8414() {
        assert_eq!(
            resource_metadata_urls("https://mcp.example.com/v1/mcp").unwrap(),
            vec![
                "https://mcp.example.com/.well-known/oauth-protected-resource/v1/mcp",
                "https://mcp.example.com/.well-known/oauth-protected-resource"
            ]
        );
        assert_eq!(
            resource_metadata_urls("https://mcp.example.com/").unwrap(),
            vec!["https://mcp.example.com/.well-known/oauth-protected-resource"]
        );
        assert_eq!(
            auth_server_metadata_urls("https://auth.example.com").unwrap(),
            vec![
                "https://auth.example.com/.well-known/oauth-authorization-server",
                "https://auth.example.com/.well-known/openid-configuration"
            ]
        );
        assert_eq!(auth_server_metadata_urls("https://auth.example.com/tenant1").unwrap().len(), 3);
        let h = r#"Bearer error="invalid_token", resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource", scope="read write""#;
        assert_eq!(
            www_authenticate_param(h, "resource_metadata").as_deref(),
            Some("https://mcp.example.com/.well-known/oauth-protected-resource")
        );
        assert_eq!(www_authenticate_param(h, "scope").as_deref(), Some("read write"));
        assert_eq!(www_authenticate_param("Bearer realm=x", "resource_metadata"), None);
    }

    #[test]
    fn metadata_documents_parse_and_insecure_ones_are_refused() {
        let meta = AuthServerMeta::parse(&json!({
            "issuer": "https://auth.example.com",
            "authorization_endpoint": "https://auth.example.com/authorize",
            "token_endpoint": "https://auth.example.com/token",
            "registration_endpoint": "https://auth.example.com/register",
            "code_challenge_methods_supported": ["S256"],
            "scopes_supported": ["mcp"]
        }))
        .unwrap();
        assert_eq!(meta.registration_endpoint.as_deref(), Some("https://auth.example.com/register"));
        assert_eq!(meta.scopes_supported, vec!["mcp"]);
        assert!(AuthServerMeta::parse(&json!({"authorization_endpoint": "https://a/x"})).is_err());
        assert!(AuthServerMeta::parse(&json!({"authorization_endpoint": "http://evil/a", "token_endpoint": "https://a/t"})).is_err());
        assert!(AuthServerMeta::parse(&json!({"authorization_endpoint": "https://a/a", "token_endpoint": "https://a/t", "code_challenge_methods_supported": ["plain"]})).is_err());
        let prm = ProtectedResource::parse(
            &json!({"resource": "https://mcp.example.com/mcp", "authorization_servers": ["https://auth.example.com"]}),
        )
        .unwrap();
        assert_eq!(prm.authorization_servers, vec!["https://auth.example.com"]);
        assert!(ProtectedResource::parse(&json!({"resource": "x"})).is_err());
        assert_eq!(parse_registration(&json!({"client_id": "abc"})).unwrap().client_id, "abc");
        assert!(parse_registration(&json!({})).is_err());
    }

    #[test]
    fn authorize_url_carries_pkce_state_scope_and_resource() {
        let u = authorize_url(
            "https://auth.example.com/authorize?tenant=1",
            "cid",
            "http://127.0.0.1:5000/callback",
            &["a".into(), "b c".into()],
            "st",
            "ch",
            Some("https://mcp.example.com/mcp"),
            &[("access_type", "offline")],
        )
        .unwrap();
        let parsed = url::Url::parse(&u).unwrap();
        let q: std::collections::HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["tenant"], "1");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5000/callback");
        assert_eq!(q["scope"], "a b c");
        assert_eq!(q["resource"], "https://mcp.example.com/mcp");
        assert_eq!(q["access_type"], "offline");
    }

    #[test]
    fn redirect_lines_parse_and_tokens_expire() {
        let pairs = parse_redirect("GET /callback?code=abc%2F1&state=xyz HTTP/1.1", "/callback").unwrap();
        assert_eq!(pairs, vec![("code".into(), "abc/1".into()), ("state".into(), "xyz".into())]);
        assert!(parse_redirect("GET /favicon.ico HTTP/1.1", "/callback").is_none());
        assert!(parse_redirect("POST /callback?code=1 HTTP/1.1", "/callback").is_none());
        let client = ClientReg { client_id: "c".into(), client_secret: None };
        let t = TokenSet::from_response(
            &json!({"access_token": "a", "expires_in": 3600, "refresh_token": "r"}),
            "https://t",
            &client,
            None,
            None,
        )
        .unwrap();
        let now = crate::oauth::now_secs();
        assert!(!t.expired(now));
        assert!(t.expired(now + 3600));
        let kept = TokenSet::from_response(&json!({"access_token": "b"}), "https://t", &client, None, Some("old".into())).unwrap();
        assert_eq!(kept.refresh_token.as_deref(), Some("old"));
        assert!(kept.expires_at.is_none());
        assert!(TokenSet::from_response(&json!({"error": "invalid_grant"}), "https://t", &client, None, None).is_err());
    }

    #[test]
    fn loopback_accepts_only_the_matching_state() {
        let lb = Loopback::bind(0).unwrap();
        let port = lb.port();
        // Connect in order (the backlog is FIFO), then talk on a thread.
        let send = move |target: &'static str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            std::thread::spawn(move || {
                write!(s, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                out
            })
        };
        let probe = send("/favicon.ico");
        let good = send("/cb?state=s1&code=the-code");
        let code = lb.wait_for_code("/cb", "s1", Duration::from_secs(5)).unwrap();
        assert_eq!(code, "the-code");
        assert!(good.join().unwrap().contains("Signed in"));
        assert!(probe.join().unwrap().contains("404"));
        let forged = send("/cb?state=other&code=x");
        assert!(matches!(lb.wait_for_code("/cb", "s1", Duration::from_secs(5)), Err(ConnError::Denied(_))));
        forged.join().unwrap();
        let cancelled = send("/cb?state=s1&error=access_denied");
        assert!(lb.wait_for_code("/cb", "s1", Duration::from_secs(5)).unwrap_err().to_string().contains("cancelled"));
        cancelled.join().unwrap();
        assert!(matches!(lb.wait_for_code("/cb", "s1", Duration::from_millis(100)), Err(ConnError::Timeout(_))));
    }
}

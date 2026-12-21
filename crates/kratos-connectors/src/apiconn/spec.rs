//! The declarative connector spec (versioned JSON under KRATOS's data dir)
//! and its store. A spec holds endpoint templates and value-free schemas
//! only: never a token, a cookie or a sample value. Credentials live in the
//! DPAPI vault under [`ConnectorSpec::secret_name`].

use crate::{CResult, ConnError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Current spec format. Older versions load; newer ones are refused.
pub const SPEC_VERSION: u32 = 1;
/// Most endpoints one connector exposes.
pub const MAX_ENDPOINTS: usize = 48;

/// How the site authenticates API calls (values live only in the vault).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthStyle {
    #[default]
    None,
    /// The browser session cookie.
    Cookie,
    /// `Authorization: Bearer …`.
    Bearer,
    /// A custom header such as `X-Api-Key` ([`AuthSpec::name`]).
    Header,
    /// A query parameter such as `key` ([`AuthSpec::name`]).
    Query,
}

impl AuthStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "no sign-in",
            Self::Cookie => "session cookie",
            Self::Bearer => "bearer token",
            Self::Header => "API key header",
            Self::Query => "API key parameter",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AuthSpec {
    pub style: AuthStyle,
    /// Header or query parameter name for `header` / `query` styles.
    pub name: String,
}

/// One query parameter of an endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub name: String,
    /// `string`, `integer`, `number` or `boolean`.
    pub kind: String,
    pub required: bool,
}

/// A request body: `json` or `form`, with a value-free schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BodySpec {
    pub kind: String,
    pub schema: Value,
}

/// One inferred endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndpointSpec {
    /// Tool-safe name (`get_users_by_user_id`).
    pub name: String,
    pub method: String,
    /// `https://api.example.com` (same site as the connector).
    pub origin: String,
    /// `/v1/users/{user_id}`.
    pub path: String,
    #[serde(default)]
    pub path_params: Vec<String>,
    #[serde(default)]
    pub query: Vec<ParamSpec>,
    #[serde(default)]
    pub body: Option<BodySpec>,
    /// Value-free shape of a JSON response (`{}` when unknown).
    #[serde(default)]
    pub response: Value,
    #[serde(default)]
    pub samples: u32,
    /// Read lane (GET/HEAD, nothing destructive in the path); everything
    /// else changes data and runs only after the local confirmation.
    pub read: bool,
    #[serde(default)]
    pub description: String,
}

/// A generated connector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectorSpec {
    pub version: u32,
    pub name: String,
    /// The approved site's origin (`https://app.example.com`).
    pub site: String,
    /// RFC 3339 build time.
    pub created: String,
    pub generator: String,
    /// Off until the user reviews and turns it on.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub auth: AuthSpec,
    pub endpoints: Vec<EndpointSpec>,
    #[serde(default)]
    pub notes: Vec<String>,
}

impl ConnectorSpec {
    /// Vault name of this connector's captured sign-in.
    pub fn secret_name(&self) -> String {
        secret_name(&self.name)
    }

    pub fn reads(&self) -> usize {
        self.endpoints.iter().filter(|e| e.read).count()
    }

    pub fn endpoint(&self, name: &str) -> Option<&EndpointSpec> {
        self.endpoints.iter().find(|e| e.name == name)
    }

    /// Structural checks: version, name, origins (same site, https or
    /// loopback http), paths, methods and endpoint names.
    pub fn validate(&self) -> CResult<()> {
        let bad = |m: String| Err(ConnError::Protocol(format!("connector spec `{}`: {m}", self.name)));
        if self.version == 0 || self.version > SPEC_VERSION {
            return bad(format!("format version {} is not supported (this KRATOS reads up to {SPEC_VERSION})", self.version));
        }
        if !kratos_core::connectors::valid_name(&self.name) {
            return bad("invalid name".into());
        }
        let Some(site_host) = origin_host(&self.site) else { return bad("site must be an https:// origin".into()) };
        if self.endpoints.len() > MAX_ENDPOINTS {
            return bad(format!("more than {MAX_ENDPOINTS} endpoints"));
        }
        let mut seen = std::collections::HashSet::new();
        for e in &self.endpoints {
            if !seen.insert(e.name.as_str()) {
                return bad(format!("endpoint `{}` is listed twice", e.name));
            }
            if e.name.is_empty() || !e.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                return bad(format!("endpoint name `{}` must be a-z, 0-9 or _", e.name));
            }
            if !matches!(e.method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE") {
                return bad(format!("endpoint `{}`: method {} is not supported", e.name, e.method));
            }
            if e.read && !matches!(e.method.as_str(), "GET" | "HEAD") {
                return bad(format!("endpoint `{}`: only GET/HEAD can be read-only", e.name));
            }
            match origin_host(&e.origin) {
                Some(h) if same_site(&h, &site_host) => {}
                _ => return bad(format!("endpoint `{}` points outside {}", e.name, self.site)),
            }
            if !e.path.starts_with('/') || e.path.contains("..") || e.path.contains('?') || e.path.contains('#') {
                return bad(format!("endpoint `{}`: bad path", e.name));
            }
            for p in &e.path_params {
                if !e.path.contains(&format!("{{{p}}}")) {
                    return bad(format!("endpoint `{}`: parameter {p} is not in the path", e.name));
                }
            }
        }
        Ok(())
    }
}

/// Vault name of connector `name`'s captured sign-in.
pub fn secret_name(name: &str) -> String {
    format!("Kratos:apiconn:{name}")
}

/// Host of an `https://` origin, or of `http://` on the loopback interface.
pub fn origin_host(origin: &str) -> Option<String> {
    let u = url::Url::parse(origin).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    match u.scheme() {
        "https" => Some(host),
        "http" if matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") => Some(host),
        _ => None,
    }
}

/// The registrable part of a host: `api.app.example.com` → `example.com`,
/// `www.example.co.uk` → `example.co.uk` (two-letter country domains with a
/// short second label keep three labels).
pub fn site_base(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') {
        return host;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let keep = if n >= 3 && labels[n - 1].len() == 2 && labels[n - 2].len() <= 3 { 3 } else { 2 };
    labels[n.saturating_sub(keep)..].join(".")
}

/// True when `host` belongs to the same site as `site_host`.
pub fn same_site(host: &str, site_host: &str) -> bool {
    let base = site_base(site_host);
    let h = host.to_ascii_lowercase();
    h == base || h.ends_with(&format!(".{base}"))
}

/// Connector specs on disk: `<dir>/<name>/spec.json` (+ `capture.json`).
#[derive(Debug, Clone)]
pub struct CustomStore {
    dir: PathBuf,
}

impl CustomStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn spec_path(&self, name: &str) -> PathBuf {
        self.dir.join(name).join("spec.json")
    }

    /// Every valid spec, by name. Unreadable or invalid files are skipped
    /// (and logged) so one bad file cannot hide the others.
    pub fn list(&self) -> Vec<ConnectorSpec> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out: Vec<ConnectorSpec> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                match self.load(&name) {
                    Ok(s) => Some(s),
                    Err(err) => {
                        tracing::info!("custom connector {name}: {err}");
                        None
                    }
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn load(&self, name: &str) -> CResult<ConnectorSpec> {
        if !kratos_core::connectors::valid_name(name) {
            return Err(ConnError::Denied(format!("`{name}` is not a connector name")));
        }
        let text = std::fs::read_to_string(self.spec_path(name))
            .map_err(|e| ConnError::NotConfigured(format!("no custom connector `{name}` ({e})")))?;
        let spec: ConnectorSpec = serde_json::from_str(&text).map_err(|e| ConnError::Protocol(format!("{name}/spec.json: {e}")))?;
        if spec.name != name {
            return Err(ConnError::Protocol(format!("{name}/spec.json names `{}`", spec.name)));
        }
        spec.validate()?;
        Ok(spec)
    }

    /// Write a spec atomically (temp file + rename).
    pub fn save(&self, spec: &ConnectorSpec) -> CResult<()> {
        spec.validate()?;
        let dir = self.dir.join(&spec.name);
        std::fs::create_dir_all(&dir).map_err(|e| ConnError::Transport(e.to_string()))?;
        let text = serde_json::to_string_pretty(spec).map_err(|e| ConnError::Protocol(e.to_string()))?;
        let tmp = dir.join("spec.json.tmp");
        std::fs::write(&tmp, text).map_err(|e| ConnError::Transport(e.to_string()))?;
        std::fs::rename(&tmp, self.spec_path(&spec.name)).map_err(|e| ConnError::Transport(e.to_string()))
    }

    /// Write the redacted capture log next to the spec (for review).
    pub fn save_capture(&self, name: &str, log: &Value) -> CResult<()> {
        let dir = self.dir.join(name);
        std::fs::create_dir_all(&dir).map_err(|e| ConnError::Transport(e.to_string()))?;
        let text = serde_json::to_string_pretty(log).map_err(|e| ConnError::Protocol(e.to_string()))?;
        std::fs::write(dir.join("capture.json"), text).map_err(|e| ConnError::Transport(e.to_string()))
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> CResult<ConnectorSpec> {
        let mut spec = self.load(name)?;
        spec.enabled = enabled;
        self.save(&spec)?;
        Ok(spec)
    }

    /// Delete a connector's folder (spec and capture log). Only the files
    /// this store writes are removed; the folder goes once it is empty.
    pub fn remove(&self, name: &str) -> CResult<bool> {
        if !kratos_core::connectors::valid_name(name) {
            return Err(ConnError::Denied(format!("`{name}` is not a connector name")));
        }
        let dir = self.dir.join(name);
        if !dir.join("spec.json").exists() {
            return Ok(false);
        }
        for f in ["spec.json", "spec.json.tmp", "capture.json"] {
            let p = dir.join(f);
            if p.exists() {
                std::fs::remove_file(&p).map_err(|e| ConnError::Transport(e.to_string()))?;
            }
        }
        let _ = std::fs::remove_dir(&dir);
        Ok(true)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.spec_path(name).exists()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn sample() -> ConnectorSpec {
        ConnectorSpec {
            version: SPEC_VERSION,
            name: "shop".into(),
            site: "https://www.shop.example".into(),
            created: "2026-12-21T10:00:00Z".into(),
            generator: "KRATOS test".into(),
            enabled: false,
            auth: AuthSpec { style: AuthStyle::Cookie, name: String::new() },
            endpoints: vec![
                EndpointSpec {
                    name: "get_products_by_product_id".into(),
                    method: "GET".into(),
                    origin: "https://api.shop.example".into(),
                    path: "/v1/products/{product_id}".into(),
                    path_params: vec!["product_id".into()],
                    query: vec![ParamSpec { name: "lang".into(), kind: "string".into(), required: false }],
                    body: None,
                    response: json!({"type": "object", "properties": {"id": {"type": "integer"}}}),
                    samples: 3,
                    read: true,
                    description: "GET /v1/products/{product_id}".into(),
                },
                EndpointSpec {
                    name: "post_cart".into(),
                    method: "POST".into(),
                    origin: "https://www.shop.example".into(),
                    path: "/cart".into(),
                    path_params: vec![],
                    query: vec![],
                    body: Some(BodySpec { kind: "json".into(), schema: json!({"type": "object"}) }),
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
    fn spec_round_trips_through_the_store_and_toggles() {
        let dir = tempfile::tempdir().unwrap();
        let store = CustomStore::new(dir.path());
        let spec = sample();
        store.save(&spec).unwrap();
        assert!(store.exists("shop"));
        let back = store.load("shop").unwrap();
        assert_eq!(back, spec);
        assert!(!back.enabled, "built connectors start off");
        assert_eq!(store.list().len(), 1);
        assert!(store.set_enabled("shop", true).unwrap().enabled);
        assert!(store.load("shop").unwrap().enabled);
        store.save_capture("shop", &json!({"requests": []})).unwrap();
        assert!(store.remove("shop").unwrap());
        assert!(!store.exists("shop") && store.list().is_empty());
        assert!(!store.remove("shop").unwrap());
        assert!(store.load("../etc").is_err());
    }

    #[test]
    fn validation_refuses_foreign_origins_bad_versions_and_write_reads() {
        let mut s = sample();
        s.endpoints[0].origin = "https://evil.example.net".into();
        assert!(s.validate().is_err());
        let mut s = sample();
        s.version = SPEC_VERSION + 1;
        assert!(s.validate().is_err());
        let mut s = sample();
        s.endpoints[1].read = true;
        assert!(s.validate().is_err(), "a POST is never read-only");
        let mut s = sample();
        s.endpoints[0].origin = "http://api.shop.example".into();
        assert!(s.validate().is_err(), "plain http only on loopback");
        let mut s = sample();
        s.endpoints[0].path_params.push("nope".into());
        assert!(s.validate().is_err());
        assert!(sample().validate().is_ok());
        assert_eq!(sample().secret_name(), "Kratos:apiconn:shop");
    }

    #[test]
    fn sites_group_subdomains() {
        assert_eq!(site_base("api.app.example.com"), "example.com");
        assert_eq!(site_base("www.example.co.uk"), "example.co.uk");
        assert_eq!(site_base("127.0.0.1"), "127.0.0.1");
        assert!(same_site("api.example.com", "www.example.com"));
        assert!(same_site("example.com", "app.example.com"));
        assert!(!same_site("example.com.evil.net", "example.com"));
        assert!(!same_site("notexample.com", "example.com"));
        assert_eq!(origin_host("https://Example.com/x").as_deref(), Some("example.com"));
        assert_eq!(origin_host("http://localhost:8080").as_deref(), Some("localhost"));
        assert!(origin_host("http://example.com").is_none() && origin_host("ftp://x").is_none());
    }
}

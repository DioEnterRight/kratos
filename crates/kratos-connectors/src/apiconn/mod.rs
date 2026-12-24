//! Auto API connector builder: "KRATOS, make a connector for X".
//!
//! For a website with no public API, KRATOS opens the site in the user's own
//! Chrome or Edge (a dedicated temporary profile, DevTools on a random
//! loopback port), explores it read-only within a budget, records the
//! site's XHR / fetch traffic over the Chrome DevTools Protocol, infers the
//! endpoints (method + path template, query / body schemas, response shape,
//! auth style) and writes a declarative, versioned connector spec under
//! KRATOS's data dir. Enabled connectors appear to the agent as
//! `<name>__<endpoint>` tools like every other connector: GET endpoints run
//! in the read lane, everything else needs the local HUD confirmation.
//!
//! * The exploration itself always needs the local confirmation that names
//!   the site (MCP clients can never confirm), stops on Stop / hard stop and
//!   within its attempt and time budgets, and never sends anything but reads
//!   ([`explore`]).
//! * Captured traffic is redacted before it is stored ([`redact`]); the one
//!   credential the connector needs goes to the DPAPI vault only.
//! * New connectors are off until the user reviews and turns them on.
//!
//! Credit: the approach (record a site's browser traffic, then turn it into
//! a typed API client) follows the ideas of *reverse-api-engineer* by
//! kalil0321 (<https://github.com/kalil0321/reverse-api-engineer>, MIT
//! License). Nothing of it is bundled: this is an independent Rust
//! implementation with no Python, Node or WebView.

pub mod browser;
pub mod capture;
pub mod cdp;
pub mod explore;
pub mod infer;
pub mod redact;
pub mod runtime;
pub mod spec;

pub use spec::{ConnectorSpec, CustomStore, EndpointSpec};

use crate::host::ConnectorHost;
use crate::summary::count;
use crate::{CResult, ConnError};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

/// A connector to build (after the local confirmation).
#[derive(Debug, Clone)]
pub struct BuildRequest {
    /// The approved origin (`https://app.example.com/`).
    pub site: url::Url,
    pub name: String,
    pub max_attempts: Option<u32>,
    pub max_secs: Option<u64>,
    pub signin_secs: Option<u64>,
}

/// What a build produced.
#[derive(Debug, Clone)]
pub struct BuildReport {
    pub spec: ConnectorSpec,
    pub attempts: u32,
    pub pages: usize,
    pub requests: usize,
    pub blocked: usize,
    pub skipped_controls: usize,
    /// Why exploration ended early, if it did.
    pub ended: Option<String>,
    /// The sign-in was stored in the vault.
    pub auth_saved: bool,
}

impl BuildReport {
    /// One spoken line.
    pub fn line(&self) -> String {
        let n = self.spec.endpoints.len();
        let reads = self.spec.reads();
        let mut s = format!(
            "Built connector {}: {} ({reads} read, {} change data) from {} and {}.",
            self.spec.name,
            count(n, "endpoint", "endpoints"),
            n - reads,
            count(self.pages, "page", "pages"),
            count(self.attempts as usize, "attempt", "attempts")
        );
        if let Some(why) = &self.ended {
            s.push_str(&format!(" Exploration ended early: {why}."));
        }
        s.push_str(" It stays off until you review it and turn it on in Settings › Connectors.");
        s
    }
}

/// `example.com`, `https://app.example.com/x`, `example dot com` → the
/// site's origin. Only https (or loopback http) sites are accepted.
pub fn normalize_site(input: &str) -> CResult<url::Url> {
    let mut t = input.trim().trim_end_matches(['.', '!', '?']).to_ascii_lowercase();
    t = t.replace(" dot ", ".").replace(' ', "");
    if t.is_empty() {
        return Err(ConnError::Denied("say which site, for example example.com".into()));
    }
    let with_scheme = if t.contains("://") { t } else { format!("https://{t}") };
    let u = url::Url::parse(&with_scheme).map_err(|_| ConnError::Denied(format!("`{input}` is not a website address")))?;
    let host = spec::origin_host(&u.origin().ascii_serialization())
        .ok_or_else(|| ConnError::Denied("only https:// sites can be explored (plain http only on this PC)".into()))?;
    let local = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
    if !local && !host.contains('.') {
        return Err(ConnError::Denied(format!("`{input}` is not a website address; say it with its domain, like example.com")));
    }
    url::Url::parse(&format!("{}/", u.origin().ascii_serialization())).map_err(|e| ConnError::Denied(e.to_string()))
}

/// A free connector name for `site`: the main label of its domain
/// (`app.notion.so` → `notion`), made unique with `-2`, `-3`… against `taken`.
pub fn suggest_name(site: &url::Url, taken: &dyn Fn(&str) -> bool) -> String {
    let host = site.host_str().unwrap_or("site");
    let base = spec::site_base(host);
    let label = base.split('.').next().unwrap_or("site");
    let mut name: String = label.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().to_ascii_lowercase();
    if !name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        name = format!("site{name}");
    }
    name.truncate(20);
    let name = name.trim_end_matches('-').to_string();
    if !taken(&name) {
        return name;
    }
    (2..100).map(|n| format!("{name}-{n}")).find(|c| !taken(c)).unwrap_or_else(|| format!("{name}-x"))
}

/// Turn an exploration into a saved (disabled) connector. Separate from the
/// browser part so it is testable without one.
pub fn finish(req: &BuildRequest, outcome: explore::Outcome, store: &CustomStore, host: &dyn ConnectorHost) -> CResult<BuildReport> {
    let mut endpoints = infer::infer(&outcome.exchanges);
    // One odd address must not cost the user the whole build.
    let seen = endpoints.len();
    let site_host = req.site.host_str().unwrap_or_default();
    endpoints.retain(|e| match spec::endpoint_problem(e, site_host) {
        Some(why) => {
            tracing::info!("connector {}: left out: {why}", req.name);
            false
        }
        None => true,
    });
    let left_out = seen - endpoints.len();
    if endpoints.is_empty() {
        let why = outcome.ended.map(|w| format!(" (exploration ended early: {w})")).unwrap_or_default();
        return Err(ConnError::NotConfigured(format!(
            "no API calls to {} were seen in {}{why}; sign in when the window opens, or the site may render on the server",
            req.site.host_str().unwrap_or("the site"),
            count(outcome.pages, "page", "pages")
        )));
    }
    let auth = infer::auth_of(&outcome.exchanges);
    let mut notes = Vec::new();
    if outcome.blocked > 0 {
        notes.push(format!("{} requests that would change data were blocked during exploration and never sent", outcome.blocked));
    }
    match infer::unsupported(&outcome.exchanges) {
        0 => {}
        n => notes.push(format!("{} left out: a connector cannot send that kind", count(n, "request was", "requests were"))),
    }
    if left_out > 0 {
        notes.push(format!("{} left out: the address cannot be called again", count(left_out, "endpoint was", "endpoints were")));
    }
    let spec = ConnectorSpec {
        version: spec::SPEC_VERSION,
        name: req.name.clone(),
        site: req.site.origin().ascii_serialization(),
        created: chrono::Utc::now().to_rfc3339(),
        generator: concat!("KRATOS ", env!("CARGO_PKG_VERSION")).into(),
        enabled: false,
        auth,
        endpoints,
        notes,
    };
    spec.validate()?;
    let mut auth_saved = false;
    if let Some(value) = outcome.auth.vault_value(&spec.auth) {
        host.store_secret(&spec.secret_name(), &value)?;
        auth_saved = true;
    }
    store.save(&spec)?;
    store.save_capture(&spec.name, &json!({ "site": spec.site, "requests": outcome.log.iter().take(500).collect::<Vec<_>>() }))?;
    Ok(BuildReport {
        requests: outcome.exchanges.len(),
        attempts: outcome.attempts,
        pages: outcome.pages,
        blocked: outcome.blocked,
        skipped_controls: outcome.skipped_controls,
        ended: outcome.ended,
        auth_saved,
        spec,
    })
}

/// The whole build: launch the browser, explore, close it (deleting the
/// temporary profile), infer and save. `capture_root` holds the temporary
/// profile; `stop` returns why the build must end now.
pub fn build(
    req: &BuildRequest,
    store: &CustomStore,
    host: &dyn ConnectorHost,
    capture_root: &Path,
    stop: &dyn Fn() -> Option<String>,
) -> CResult<BuildReport> {
    let exe = browser::find_browser()
        .ok_or_else(|| ConnError::NotConfigured("building a connector needs Google Chrome or Microsoft Edge installed".into()))?;
    browser::sweep_profiles(capture_root);
    let profile = capture_root.join(format!("{}{}-{}", browser::PROFILE_PREFIX, req.name, kratos_core::unix_ms()));
    let outcome = {
        let session = browser::BrowserSession::launch(&exe, &profile, Duration::from_secs(20))?;
        let mut cdp = cdp::Cdp::connect(&session.ws_url, Duration::from_secs(20))?;
        cdp.attach_page()?;
        cdp.deny_downloads();
        let limits = explore::Limits::new(req.max_attempts, req.max_secs, req.signin_secs);
        let result = explore::explore(&mut cdp, &req.site, limits, stop);
        cdp.close_browser();
        drop(cdp);
        drop(session);
        result?
    };
    finish(req, outcome, store, host)
}

#[cfg(test)]
mod tests {
    use super::infer::Exchange;
    use super::spec::{AuthSpec, AuthStyle};
    use super::*;
    use crate::MemoryHost;

    #[test]
    fn sites_normalise_and_bad_ones_are_refused() {
        assert_eq!(normalize_site("Example.com").unwrap().as_str(), "https://example.com/");
        assert_eq!(normalize_site("https://app.example.com/some/page?x=1").unwrap().as_str(), "https://app.example.com/");
        assert_eq!(normalize_site("example dot com").unwrap().as_str(), "https://example.com/");
        assert!(normalize_site("http://example.com").is_err(), "plain http only on loopback");
        assert!(normalize_site("http://localhost:3000").is_ok());
        assert!(normalize_site("notion").is_err());
        assert!(normalize_site("file:///c:/x").is_err());
        assert!(normalize_site("").is_err());
    }

    #[test]
    fn names_come_from_the_domain_and_stay_unique() {
        let u = url::Url::parse("https://app.notion.so/").unwrap();
        assert_eq!(suggest_name(&u, &|_| false), "notion");
        assert_eq!(suggest_name(&u, &|n| n == "notion"), "notion-2");
        let u = url::Url::parse("https://123.example/").unwrap();
        assert!(kratos_core::connectors::valid_name(&suggest_name(&u, &|_| false)));
    }

    #[test]
    fn finish_saves_a_disabled_spec_and_keeps_the_sign_in_in_the_vault_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = CustomStore::new(dir.path());
        let host = MemoryHost::new();
        let req = BuildRequest {
            site: normalize_site("shop.example").unwrap(),
            name: "shop".into(),
            max_attempts: None,
            max_secs: None,
            signin_secs: None,
        };
        let mut rec = capture::Recorder::new("shop.example");
        let cookie = format!("sid={}", "Qz9".repeat(10));
        rec.on_event(&json!({"method": "Network.requestWillBeSentExtraInfo", "params": {"requestId": "1", "headers": {"Cookie": cookie}}}));
        rec.on_event(&json!({"method": "Network.requestWillBeSent", "params": {"requestId": "1", "type": "XHR", "request": {"url": "https://shop.example/api/orders/77", "method": "GET", "headers": {}}}}));
        rec.on_event(&json!({"method": "Network.loadingFinished", "params": {"requestId": "1"}}));
        let outcome = explore::Outcome {
            exchanges: rec.exchanges.clone(),
            log: rec.log.clone(),
            auth: rec.auth.clone(),
            attempts: 3,
            pages: 2,
            ..Default::default()
        };
        let report = finish(&req, outcome, &store, &host).unwrap();
        assert!(!report.spec.enabled, "off until reviewed");
        assert_eq!(report.spec.auth.style, AuthStyle::Cookie);
        assert!(report.auth_saved);
        assert_eq!(report.spec.endpoints[0].path, "/api/orders/{order_id}");
        assert!(host.secret("Kratos:apiconn:shop").unwrap().contains(&cookie));
        let on_disk = std::fs::read_to_string(dir.path().join("shop/spec.json")).unwrap()
            + &std::fs::read_to_string(dir.path().join("shop/capture.json")).unwrap();
        assert!(!on_disk.contains(&cookie[4..]), "the cookie never reaches the data dir");
        assert!(report.line().contains("stays off"));
        assert!(report.line().contains("1 endpoint (1 read, 0 change data) from 2 pages and 3 attempts."), "{}", report.line());
        let one = BuildReport { pages: 1, attempts: 1, ..report.clone() };
        assert!(one.line().contains("from 1 page and 1 attempt."), "{}", one.line());
        // Nothing seen: nothing saved.
        let empty = finish(&BuildRequest { name: "none".into(), ..req.clone() }, explore::Outcome::default(), &store, &host);
        assert!(empty.is_err() && !store.exists("none"));
        let _ = (Exchange::default(), AuthSpec::default());
    }

    #[test]
    fn one_request_a_connector_cannot_send_does_not_cost_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let store = CustomStore::new(dir.path());
        let req = BuildRequest {
            site: normalize_site("cloud.example").unwrap(),
            name: "cloud".into(),
            max_attempts: None,
            max_secs: None,
            signin_secs: None,
        };
        let ex = |method: &str, path: &str| Exchange {
            method: method.into(),
            origin: "https://cloud.example".into(),
            path: path.into(),
            status: 200,
            ..Default::default()
        };
        let exchanges = vec![ex("PROPFIND", "/dav/files"), ex("GET", "/api/files"), ex("GET", "/compare/main...dev")];
        let outcome = explore::Outcome { exchanges, pages: 1, attempts: 1, ..Default::default() };
        let report = finish(&req, outcome, &store, &MemoryHost::new()).unwrap();
        assert_eq!(report.spec.endpoints.len(), 2);
        assert!(report.spec.notes.iter().any(|n| n.starts_with("1 request was left out")), "{:?}", report.spec.notes);
        assert_eq!(store.load("cloud").unwrap().endpoints.len(), 2);
    }
}

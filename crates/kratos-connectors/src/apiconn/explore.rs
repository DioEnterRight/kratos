//! Bounded, read-only exploration of the approved site over the Chrome
//! DevTools Protocol: a breadth-first walk over same-origin pages that
//! follows links and presses buttons whose labels are not destructive.
//!
//! Safety, in layers:
//! 1. Labels and paths that delete, send, pay, buy, check out, post, sign
//!    out… are never clicked or followed ([`is_destructive_label`],
//!    [`is_destructive_path`]); buttons inside forms (submits) and unlabeled
//!    controls are skipped.
//! 2. While KRATOS drives the page, every request is intercepted
//!    (`Fetch.requestPaused`): only GET / HEAD / OPTIONS (not to a
//!    destructive path) and GraphQL *queries* go out; any other request is
//!    failed before it leaves the browser and only its shape is recorded.
//! 3. `window.open` is disabled, `confirm()` dialogs are dismissed, service
//!    workers are bypassed.
//! 4. Attempts (each navigation or click) and wall time are capped, and the
//!    stop check (soft stop, hard stop, the stop fence) is polled between
//!    every step and while waiting for the network.

use super::capture::{Followup, RawAuth, Recorder};
use super::infer::Exchange;
use crate::{CResult, ConnError};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Default and largest number of attempts (navigations + clicks).
pub const DEFAULT_ATTEMPTS: u32 = 200;
pub const MAX_ATTEMPTS: u32 = 1000;
/// Default and largest wall-time budget.
pub const DEFAULT_SECS: u64 = 300;
pub const MAX_SECS: u64 = 1800;
/// Buttons pressed per page, and pages queued at most.
const BUTTONS_PER_PAGE: usize = 6;
const MAX_QUEUE: usize = 400;

/// What the explorer needs from a DevTools session (the real [`super::cdp::Cdp`]
/// or a test double).
pub trait Browser {
    /// Send a command and wait for its result.
    fn call(&mut self, method: &str, params: Value) -> CResult<Value>;
    /// The next event, waiting up to `wait`.
    fn next_event(&mut self, wait: Duration) -> CResult<Option<Value>>;
}

/// Words that mark a control or link as changing something. Exploration is
/// for reading only, so the list is deliberately broad.
const DESTRUCTIVE_WORDS: &[&str] = &[
    "delete",
    "remove",
    "destroy",
    "erase",
    "purge",
    "trash",
    "discard",
    "wipe",
    "clear",
    "send",
    "submit",
    "post",
    "publish",
    "share",
    "upload",
    "pay",
    "payment",
    "purchase",
    "buy",
    "checkout",
    "order",
    "subscribe",
    "unsubscribe",
    "donate",
    "tip",
    "transfer",
    "withdraw",
    "deposit",
    "cancel",
    "confirm",
    "approve",
    "accept",
    "decline",
    "reject",
    "deactivate",
    "close",
    "logout",
    "logoff",
    "signout",
    "revoke",
    "reset",
    "archive",
    "block",
    "report",
    "ban",
    "mute",
    "follow",
    "unfollow",
    "like",
    "vote",
    "reply",
    "comment",
    "message",
    "invite",
    "save",
    "edit",
    "rename",
    "move",
    "create",
    "new",
    "add",
    "apply",
    "book",
    "reserve",
    "bid",
    "sell",
    "install",
    "uninstall",
    "download",
    "print",
    "call",
    "connect",
    "disconnect",
    "join",
    "leave",
    "enable",
    "disable",
    "update",
    "upgrade",
    "restore",
    "sync",
    "import",
    "export",
    "compose",
    "write",
    "register",
    "signup",
    "enroll",
    "claim",
    "redeem",
    "refund",
    "unlink",
];

/// Multi-word phrases (after tokenising) with the same meaning.
const DESTRUCTIVE_PHRASES: &[&[&str]] = &[
    &["log", "out"],
    &["sign", "out"],
    &["check", "out"],
    &["sign", "up"],
    &["place", "order"],
    &["add", "to", "cart"],
    &["add", "to", "bag"],
    &["close", "account"],
];

/// Path words a request or link may never carry during exploration.
const DESTRUCTIVE_PATH_WORDS: &[&str] = &[
    "delete",
    "remove",
    "destroy",
    "erase",
    "purge",
    "logout",
    "logoff",
    "signout",
    "unsubscribe",
    "deactivate",
    "checkout",
    "pay",
    "payment",
    "payments",
    "purchase",
    "buy",
    "transfer",
    "withdraw",
    "cancel",
    "revoke",
];

/// Lower-case words of `text`, split at non-alphanumerics and camelCase humps.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && prev_lower && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = c.is_lowercase() || c.is_ascii_digit();
            cur.extend(c.to_lowercase());
        } else {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// True when a button / link label (or any text) names an action that
/// changes something: delete, send, pay, purchase, check out, post…
pub fn is_destructive_label(text: &str) -> bool {
    let w = words(text);
    if w.iter().any(|x| DESTRUCTIVE_WORDS.contains(&x.as_str())) {
        return true;
    }
    DESTRUCTIVE_PHRASES.iter().any(|ph| w.windows(ph.len()).any(|win| win.iter().zip(ph.iter()).all(|(a, b)| a == b)))
}

/// True when a URL path performs an action by itself (`/logout`,
/// `/api/items/42/delete`, `/checkout`).
pub fn is_destructive_path(path: &str) -> bool {
    let w = words(path);
    w.iter().any(|x| DESTRUCTIVE_PATH_WORDS.contains(&x.as_str()))
        || w.windows(2).any(|p| matches!((p[0].as_str(), p[1].as_str()), ("log" | "sign", "out") | ("check", "out")))
}

/// A GraphQL body that only reads (`query …` / `{ … }`, no mutation).
fn is_graphql_query(body: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return false };
    let ops: Vec<&Value> = match &v {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    !ops.is_empty()
        && ops.iter().all(|op| {
            op.get("query").and_then(Value::as_str).is_some_and(|q| {
                let q = q.trim_start().to_ascii_lowercase();
                (q.starts_with("query") || q.starts_with('{')) && !q.contains("mutation") && !q.contains("subscription")
            })
        })
}

/// The exploration policy for one request the page wants to send.
pub fn exploration_allows(method: &str, url: &str, post_data: Option<&str>) -> bool {
    let path = url::Url::parse(url).map(|u| u.path().to_string()).unwrap_or_else(|_| url.to_string());
    if is_destructive_path(&path) {
        return false;
    }
    match method.to_ascii_uppercase().as_str() {
        "GET" | "HEAD" | "OPTIONS" => true,
        "POST" => post_data.is_some_and(is_graphql_query),
        _ => false,
    }
}

/// Budgets of one exploration.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_attempts: u32,
    pub deadline: Instant,
    /// Time the user gets to sign in before KRATOS starts clicking.
    pub signin: Duration,
    /// Longest wait for a page's network to go quiet.
    pub settle: Duration,
}

impl Limits {
    pub fn new(max_attempts: Option<u32>, max_secs: Option<u64>, signin_secs: Option<u64>) -> Self {
        let secs = max_secs.unwrap_or(DEFAULT_SECS).clamp(10, MAX_SECS);
        Self {
            max_attempts: max_attempts.unwrap_or(DEFAULT_ATTEMPTS).clamp(1, MAX_ATTEMPTS),
            deadline: Instant::now() + Duration::from_secs(secs),
            signin: Duration::from_secs(signin_secs.unwrap_or(30).min(300)),
            settle: Duration::from_millis(4000),
        }
    }
}

/// What an exploration produced.
#[derive(Debug, Default)]
pub struct Outcome {
    pub exchanges: Vec<Exchange>,
    pub log: Vec<Value>,
    pub auth: RawAuth,
    pub attempts: u32,
    pub pages: usize,
    pub blocked: usize,
    pub skipped_controls: usize,
    /// Why exploration ended early (stop, budget), if it did.
    pub ended: Option<String>,
}

/// Marks clickable controls and lists links. Disables `window.open` and
/// `target=_blank` so nothing escapes the intercepted tab.
const DISCOVER_JS: &str = r#"(() => {
  try { window.open = function () { return null; }; } catch (e) {}
  const label = (el) => String(el.innerText || el.getAttribute('aria-label') || el.getAttribute('title') || el.value || '').trim().replace(/\s+/g, ' ').slice(0, 80);
  const out = { href: location.href, links: [], buttons: [] };
  document.querySelectorAll('a[href]').forEach((a) => {
    if (out.links.length < 200) { a.removeAttribute('target'); out.links.push({ href: a.href, text: label(a) }); }
  });
  let i = 0;
  document.querySelectorAll('button, [role=button], [role=tab], [role=menuitem], summary').forEach((el) => {
    if (i >= 40 || el.disabled) return;
    const type = String(el.getAttribute('type') || '').toLowerCase();
    if (el.closest('form') && type !== 'button') return;
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) return;
    el.setAttribute('data-kratos-i', String(i));
    out.buttons.push({ i: i, text: label(el) });
    i += 1;
  });
  return out;
})()"#;

fn click_js(i: u64) -> String {
    format!("(() => {{ const el = document.querySelector('[data-kratos-i=\"{i}\"]'); if (!el) return false; el.click(); return true; }})()")
}

fn strip_fragment(u: &str) -> Option<url::Url> {
    let mut u = url::Url::parse(u).ok()?;
    u.set_fragment(None);
    Some(u)
}

struct Run<'a, B: Browser> {
    b: &'a mut B,
    rec: Recorder,
    limits: Limits,
    stop: &'a dyn Fn() -> Option<String>,
    attempts: u32,
    intercepting: bool,
}

impl<B: Browser> Run<'_, B> {
    /// Why the run must end now, if it must.
    fn halt(&self) -> Option<String> {
        if let Some(why) = (self.stop)() {
            return Some(why);
        }
        if Instant::now() >= self.limits.deadline {
            return Some("time budget used up".into());
        }
        None
    }

    fn take_attempt(&mut self) -> Option<String> {
        if let Some(why) = self.halt() {
            return Some(why);
        }
        if self.attempts >= self.limits.max_attempts {
            return Some(format!("attempt budget ({}) used up", self.limits.max_attempts));
        }
        self.attempts += 1;
        None
    }

    fn handle(&mut self, ev: &Value) -> CResult<bool> {
        let method = ev.get("method").and_then(Value::as_str).unwrap_or("");
        let p = ev.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "Fetch.requestPaused" => {
                let id = p.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
                let m = p.pointer("/request/method").and_then(Value::as_str).unwrap_or("GET");
                let url = p.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
                let post = p.pointer("/request/postData").and_then(Value::as_str);
                if exploration_allows(m, url, post) {
                    self.b.call("Fetch.continueRequest", json!({ "requestId": id }))?;
                } else {
                    let headers: Vec<(String, String)> = p
                        .pointer("/request/headers")
                        .and_then(Value::as_object)
                        .map(|h| h.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
                        .unwrap_or_default();
                    self.b.call("Fetch.failRequest", json!({ "requestId": id, "errorReason": "BlockedByClient" }))?;
                    self.rec.record_blocked(m, url, &headers, post);
                }
                Ok(true)
            }
            "Page.javascriptDialogOpening" => {
                // "Are you sure?" and friends are always answered no.
                self.b.call("Page.handleJavaScriptDialog", json!({ "accept": false }))?;
                Ok(false)
            }
            m if m.starts_with("Network.") => {
                for f in self.rec.on_event(ev) {
                    let Followup::Body(id) = f;
                    match self.b.call("Network.getResponseBody", json!({ "requestId": id })) {
                        Ok(r) => {
                            let text = r.get("body").and_then(Value::as_str).unwrap_or("");
                            if r.get("base64Encoded").and_then(Value::as_bool) == Some(true) {
                                self.rec.complete(&id, None);
                            } else {
                                self.rec.complete(&id, Some(text));
                            }
                        }
                        Err(_) => self.rec.complete(&id, None),
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Process events until the network has been quiet for a moment, `max`
    /// passes, or the run must stop.
    fn pump(&mut self, max: Duration) -> CResult<()> {
        let start = Instant::now();
        let mut last = Instant::now();
        let quiet = Duration::from_millis(700);
        loop {
            if self.halt().is_some() {
                return Ok(());
            }
            let now = Instant::now();
            if now.duration_since(start) >= max
                || (now.duration_since(last) >= quiet && now.duration_since(start) >= Duration::from_millis(300))
            {
                return Ok(());
            }
            if let Some(ev) = self.b.next_event(Duration::from_millis(100))? {
                if self.handle(&ev)? {
                    last = Instant::now();
                }
            }
        }
    }

    /// Wait out the sign-in window (events are still recorded).
    fn wait(&mut self, dur: Duration) -> CResult<()> {
        let end = Instant::now() + dur;
        while Instant::now() < end && self.halt().is_none() {
            if let Some(ev) = self.b.next_event(Duration::from_millis(200))? {
                self.handle(&ev)?;
            }
        }
        Ok(())
    }

    fn navigate(&mut self, url: &str) -> CResult<()> {
        self.b.call("Page.navigate", json!({ "url": url }))?;
        self.pump(self.limits.settle)
    }

    fn eval(&mut self, expr: &str) -> CResult<Value> {
        let r = self.b.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }))?;
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    fn start_intercepting(&mut self) -> CResult<()> {
        if !self.intercepting {
            self.b.call("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }))?;
            self.intercepting = true;
        }
        Ok(())
    }
}

/// Explore `site` (an approved origin) and record its API traffic.
pub fn explore<B: Browser>(b: &mut B, site: &url::Url, limits: Limits, stop: &dyn Fn() -> Option<String>) -> CResult<Outcome> {
    let site_host = site.host_str().ok_or_else(|| ConnError::Denied("the site has no host".into()))?.to_string();
    let origin = site.origin();
    let mut run = Run { b, rec: Recorder::new(&site_host), limits, stop, attempts: 0, intercepting: false };
    run.b.call("Network.enable", json!({ "maxResourceBufferSize": 2_000_000, "maxTotalBufferSize": 16_000_000 }))?;
    run.b.call("Network.setBypassServiceWorker", json!({ "bypass": true }))?;
    run.b.call("Page.enable", json!({}))?;
    let mut ended: Option<String> = None;
    let mut pages = 0usize;
    let mut skipped = 0usize;
    let start = strip_fragment(site.as_str()).ok_or_else(|| ConnError::Denied("bad site URL".into()))?;
    // Sign-in window: the user drives, nothing is intercepted.
    if let Some(why) = run.take_attempt() {
        ended = Some(why);
    } else {
        run.navigate(start.as_str())?;
        let signin = run.limits.signin;
        run.wait(signin)?;
    }
    if ended.is_none() {
        run.start_intercepting()?;
    }
    let mut queue: VecDeque<String> = VecDeque::from([start.to_string()]);
    let mut seen: HashSet<String> = HashSet::from([start.to_string()]);
    // The start page was loaded during the sign-in window; it is loaded
    // again first, now under interception.
    'pages: while ended.is_none() {
        let Some(url) = queue.pop_front() else { break };
        if let Some(why) = run.take_attempt() {
            ended = Some(why);
            break;
        }
        run.navigate(&url)?;
        if let Some(why) = run.halt() {
            ended = Some(why);
            break;
        }
        pages += 1;
        let found = run.eval(DISCOVER_JS)?;
        let here = found.get("href").and_then(Value::as_str).and_then(strip_fragment);
        if here.as_ref().is_some_and(|h| h.origin() != origin) {
            continue;
        }
        for link in found.get("links").and_then(Value::as_array).into_iter().flatten() {
            let text = link.get("text").and_then(Value::as_str).unwrap_or("");
            let Some(href) = link.get("href").and_then(Value::as_str).and_then(strip_fragment) else { continue };
            if href.origin() != origin || !matches!(href.scheme(), "https" | "http") {
                continue;
            }
            if is_destructive_label(text) || is_destructive_path(href.path()) {
                skipped += 1;
                continue;
            }
            let key = href.to_string();
            if queue.len() < MAX_QUEUE && seen.insert(key.clone()) {
                queue.push_back(key);
            }
        }
        let buttons: Vec<(u64, String)> = found
            .get("buttons")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|b| Some((b.get("i")?.as_u64()?, b.get("text")?.as_str()?.to_string())))
            .collect();
        let mut pressed = 0;
        for (i, text) in buttons {
            if pressed >= BUTTONS_PER_PAGE {
                break;
            }
            if text.trim().is_empty() || is_destructive_label(&text) {
                skipped += 1;
                continue;
            }
            if let Some(why) = run.take_attempt() {
                ended = Some(why);
                break 'pages;
            }
            pressed += 1;
            run.eval(&click_js(i))?;
            run.pump(run.limits.settle)?;
            let now = run.eval("location.href")?;
            let moved = now.as_str().and_then(strip_fragment);
            if moved.as_ref().map(url::Url::as_str) != here.as_ref().map(url::Url::as_str) {
                if let Some(m) = moved.filter(|m| m.origin() == origin && !is_destructive_path(m.path())) {
                    let key = m.to_string();
                    if queue.len() < MAX_QUEUE && seen.insert(key.clone()) {
                        queue.push_back(key);
                    }
                }
                // The marked controls are gone with the old page.
                break;
            }
        }
    }
    if ended.is_none() {
        ended = run.halt();
    }
    let attempts = run.attempts;
    let rec = run.rec;
    Ok(Outcome {
        blocked: rec.blocked,
        exchanges: rec.exchanges,
        log: rec.log,
        auth: rec.auth,
        attempts,
        pages,
        skipped_controls: skipped,
        ended,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn destructive_labels_and_paths_are_recognised() {
        for t in [
            "Delete",
            "Remove item",
            "Send",
            "Pay now",
            "Purchase",
            "Buy it now",
            "Checkout",
            "Check out",
            "Post",
            "Log out",
            "Sign out",
            "Place order",
            "Add to cart",
            "deleteAccount",
            "Unsubscribe",
            "Transfer funds",
            "SUBMIT",
        ] {
            assert!(is_destructive_label(t), "{t}");
        }
        for t in ["Home", "Products", "Next page", "Search results", "Show more", "Details", "Pricing"] {
            assert!(!is_destructive_label(t), "{t}");
        }
        assert!(is_destructive_path("/account/logout") && is_destructive_path("/api/items/42/delete") && is_destructive_path("/checkout"));
        assert!(is_destructive_path("/sign-out") && is_destructive_path("/api/deleteItem"));
        assert!(!is_destructive_path("/products/42") && !is_destructive_path("/blog/post/7"));
    }

    #[test]
    fn exploration_sends_only_reads() {
        assert!(exploration_allows("GET", "https://x.example/api/items?page=2", None));
        assert!(exploration_allows("OPTIONS", "https://x.example/api/items", None));
        assert!(!exploration_allows("GET", "https://x.example/logout", None));
        assert!(!exploration_allows("POST", "https://x.example/api/cart", Some("{\"sku\":1}")));
        assert!(!exploration_allows("DELETE", "https://x.example/api/items/1", None));
        assert!(!exploration_allows("PUT", "https://x.example/api/items/1", None));
        assert!(exploration_allows("POST", "https://x.example/graphql", Some(r#"{"query":"query Feed { items { id } }"}"#)));
        assert!(exploration_allows("POST", "https://x.example/graphql", Some(r#"[{"query":"{ me { id } }"}]"#)));
        assert!(!exploration_allows("POST", "https://x.example/graphql", Some(r#"{"query":"mutation Del { deleteItem(id: 1) }"}"#)));
        assert!(!exploration_allows("POST", "https://x.example/graphql", Some(r#"{"operationName":"X"}"#)));
    }

    #[test]
    fn limits_are_clamped() {
        let l = Limits::new(None, None, None);
        assert_eq!(l.max_attempts, DEFAULT_ATTEMPTS);
        assert_eq!(Limits::new(Some(5000), None, None).max_attempts, MAX_ATTEMPTS);
        assert_eq!(Limits::new(Some(0), None, None).max_attempts, 1);
        assert_eq!(Limits::new(None, None, Some(9999)).signin, Duration::from_secs(300));
    }

    /// A fake page: its links (label, href) and its button labels.
    pub(crate) type FakePage = (Vec<(String, String)>, Vec<String>);

    /// A scripted site: pages with links and buttons; each page load fires
    /// one API call; clicking "Load more" fires a POST that must be blocked.
    pub(crate) struct FakeSite {
        pub pages: HashMap<String, FakePage>,
        pub current: String,
        pub events: VecDeque<Value>,
        pub calls: Vec<(String, Value)>,
        pub next: u64,
        pub sent_writes: Vec<String>,
    }

    impl FakeSite {
        pub(crate) fn new() -> Self {
            let mut pages = HashMap::new();
            let page = |links: &[(&str, &str)], buttons: &[&str]| {
                (
                    links.iter().map(|(h, t)| (h.to_string(), t.to_string())).collect::<Vec<_>>(),
                    buttons.iter().map(|s| s.to_string()).collect(),
                )
            };
            pages.insert(
                "https://shop.example/".to_string(),
                page(
                    &[
                        ("https://shop.example/products", "Products"),
                        ("https://shop.example/logout", "Log out"),
                        ("https://evil.example/", "Elsewhere"),
                        ("https://shop.example/products#top", "Products again"),
                    ],
                    &["Delete account", "Load more", ""],
                ),
            );
            pages.insert("https://shop.example/products".to_string(), page(&[("https://shop.example/products/41", "Widget")], &[]));
            pages.insert("https://shop.example/products/41".to_string(), page(&[("https://shop.example/", "Home")], &["Buy now"]));
            Self { pages, current: String::new(), events: VecDeque::new(), calls: Vec::new(), next: 0, sent_writes: Vec::new() }
        }

        fn api(&mut self, method: &str, url: &str, intercept: bool) {
            self.next += 1;
            let id = format!("r{}", self.next);
            if intercept {
                self.events.push_back(json!({"method": "Fetch.requestPaused", "params": {"requestId": format!("f{id}"), "request": {"url": url, "method": method, "headers": {}, "postData": "{\"n\":1}"}}}));
                return;
            }
            self.events.push_back(json!({"method": "Network.requestWillBeSent", "params": {"requestId": id, "type": "XHR", "request": {"url": url, "method": method, "headers": {"Authorization": format!("Bearer {}", "ab".repeat(16))}}}}));
            self.events.push_back(json!({"method": "Network.responseReceived", "params": {"requestId": id, "response": {"status": 200, "mimeType": "application/json"}}}));
            self.events.push_back(json!({"method": "Network.loadingFinished", "params": {"requestId": id}}));
        }
    }

    impl Browser for FakeSite {
        fn call(&mut self, method: &str, params: Value) -> CResult<Value> {
            self.calls.push((method.to_string(), params.clone()));
            match method {
                "Page.navigate" => {
                    let url = params["url"].as_str().unwrap_or("").to_string();
                    self.current = url.clone();
                    if let Some(rest) = url.strip_prefix("https://shop.example") {
                        let api =
                            format!("https://api.shop.example/v1{}", if rest == "/" { "/home".to_string() } else { rest.to_string() });
                        self.api("GET", &api, false);
                    }
                    Ok(json!({}))
                }
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr == "location.href" {
                        return Ok(json!({"result": {"value": self.current}}));
                    }
                    if expr.contains("data-kratos-i=") {
                        let i: usize = expr
                            .split("data-kratos-i=\"")
                            .nth(1)
                            .and_then(|r| r.split('"').next())
                            .and_then(|n| n.parse().ok())
                            .unwrap_or(99);
                        let label = self.pages.get(&self.current).and_then(|p| p.1.get(i).cloned()).unwrap_or_default();
                        if label == "Load more" {
                            // The page tries a write: it must be intercepted and refused.
                            self.api("POST", "https://api.shop.example/v1/items/more", true);
                        }
                        return Ok(json!({"result": {"value": true}}));
                    }
                    let (links, buttons) = self.pages.get(&self.current).cloned().unwrap_or_default();
                    let links: Vec<Value> = links.iter().map(|(h, t)| json!({"href": h, "text": t})).collect();
                    let buttons: Vec<Value> = buttons.iter().enumerate().map(|(i, t)| json!({"i": i, "text": t})).collect();
                    Ok(json!({"result": {"value": {"href": self.current, "links": links, "buttons": buttons}}}))
                }
                "Network.getResponseBody" => Ok(json!({"body": "{\"items\":[{\"id\":1}]}", "base64Encoded": false})),
                "Fetch.continueRequest" => {
                    self.sent_writes.push(params["requestId"].as_str().unwrap_or("").to_string());
                    Ok(json!({}))
                }
                _ => Ok(json!({})),
            }
        }

        fn next_event(&mut self, _wait: Duration) -> CResult<Option<Value>> {
            Ok(self.events.pop_front())
        }
    }

    fn quick(attempts: u32) -> Limits {
        Limits {
            max_attempts: attempts,
            deadline: Instant::now() + Duration::from_secs(20),
            signin: Duration::ZERO,
            settle: Duration::from_millis(400),
        }
    }

    #[test]
    fn bfs_records_reads_blocks_writes_and_skips_destructive_controls() {
        let mut site = FakeSite::new();
        let start = url::Url::parse("https://shop.example/").unwrap();
        let out = explore(&mut site, &start, quick(50), &|| None).unwrap();
        let navigated: Vec<String> =
            site.calls.iter().filter(|(m, _)| m == "Page.navigate").map(|(_, p)| p["url"].as_str().unwrap().to_string()).collect();
        assert!(navigated.contains(&"https://shop.example/products/41".to_string()), "{navigated:?}");
        assert!(!navigated.iter().any(|u| u.contains("logout") || u.contains("evil")), "{navigated:?}");
        assert!(site.sent_writes.is_empty(), "the POST was never let through");
        assert!(site.calls.iter().any(|(m, _)| m == "Fetch.failRequest"));
        assert_eq!(out.blocked, 1);
        assert!(out.exchanges.iter().any(|e| e.blocked && e.method == "POST" && e.path == "/v1/items/more"));
        assert!(out.exchanges.iter().any(|e| !e.blocked && e.path == "/v1/products/41"));
        let clicked: Vec<&Value> = site
            .calls
            .iter()
            .filter(|(m, p)| m == "Runtime.evaluate" && p["expression"].as_str().unwrap().contains("el.click()"))
            .map(|(_, p)| p)
            .collect();
        assert_eq!(clicked.len(), 1, "only “Load more” was pressed (not Delete account, Buy now or the unlabeled one)");
        assert!(out.skipped_controls >= 3);
        assert_eq!(out.pages, 3);
        assert!(!format!("{:?} {:?}", out.exchanges, out.log).contains(&"ab".repeat(16)));
        assert!(site.calls.iter().position(|(m, _)| m == "Fetch.enable").is_some());
    }

    #[test]
    fn attempt_budget_and_stop_end_the_run() {
        let mut site = FakeSite::new();
        let start = url::Url::parse("https://shop.example/").unwrap();
        let out = explore(&mut site, &start, quick(2), &|| None).unwrap();
        assert_eq!(out.attempts, 2);
        assert!(out.ended.as_deref().unwrap_or("").contains("attempt budget"), "{:?}", out.ended);
        let mut site = FakeSite::new();
        let out = explore(&mut site, &start, quick(50), &|| Some("Stop arrived".into())).unwrap();
        assert_eq!(out.ended.as_deref(), Some("Stop arrived"));
        assert!(!site.calls.iter().any(|(m, _)| m == "Page.navigate"), "a stop before the first step navigates nowhere");
        let mut site = FakeSite::new();
        let expired = Limits { deadline: Instant::now(), ..quick(50) };
        let out = explore(&mut site, &start, expired, &|| None).unwrap();
        assert!(out.ended.as_deref().unwrap_or("").contains("time budget"));
    }
}

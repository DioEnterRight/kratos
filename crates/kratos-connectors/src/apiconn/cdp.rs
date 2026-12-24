//! A minimal Chrome DevTools Protocol client over a local WebSocket
//! (`tungstenite`, blocking). It talks only to loopback `ws://` endpoints,
//! attaches to one page target (flattened session) and buffers events while
//! it waits for command results. A command can also be started without
//! waiting: some replies come only after an event has been answered.

use super::explore::Browser;
use crate::{CResult, ConnError};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// Most events buffered while a command is pending (oldest dropped).
const MAX_BUFFERED: usize = 20_000;

pub struct Cdp {
    ws: WebSocket<TcpStream>,
    next_id: u64,
    session: Option<String>,
    events: VecDeque<Value>,
    /// Commands whose reply somebody waits for: the method, and the reply once it is here.
    replies: HashMap<u64, (String, Option<Value>)>,
    call_timeout: Duration,
}

/// The result of `method` in its reply `v`.
fn outcome(method: &str, v: &Value) -> CResult<Value> {
    if let Some(err) = v.get("error") {
        let m = err.get("message").and_then(Value::as_str).unwrap_or("error");
        return Err(ConnError::Protocol(format!("{method}: {m}")));
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

/// Accept only `ws://127.0.0.1|localhost|[::1]:port/...`.
pub fn loopback_ws(url: &str) -> CResult<url::Url> {
    let u = url::Url::parse(url).map_err(|e| ConnError::Denied(format!("bad DevTools URL: {e}")))?;
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if u.scheme() != "ws" || !local || u.port().is_none() {
        return Err(ConnError::Denied("only a local ws:// DevTools endpoint is accepted".into()));
    }
    Ok(u)
}

impl Cdp {
    /// Connect to a loopback DevTools WebSocket.
    pub fn connect(ws_url: &str, call_timeout: Duration) -> CResult<Self> {
        let u = loopback_ws(ws_url)?;
        let host = u.host_str().unwrap_or("127.0.0.1").trim_matches(['[', ']']);
        let port = u.port().unwrap_or(0);
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| ConnError::Transport(e.to_string()))?
            .next()
            .ok_or_else(|| ConnError::Transport("DevTools address did not resolve".into()))?;
        let stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| ConnError::Transport(format!("DevTools: {e}")))?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| ConnError::Transport(e.to_string()))?;
        let (ws, _) = tungstenite::client::client(ws_url, stream).map_err(|e| ConnError::Transport(format!("DevTools handshake: {e}")))?;
        Ok(Self { ws, next_id: 0, session: None, events: VecDeque::new(), replies: HashMap::new(), call_timeout })
    }

    /// Open a new page target and attach to it (all later commands go to it).
    pub fn attach_page(&mut self) -> CResult<()> {
        let target = self.call_raw("Target.createTarget", json!({ "url": "about:blank" }), None)?;
        let id = target.get("targetId").and_then(Value::as_str).ok_or_else(|| ConnError::Protocol("no targetId".into()))?.to_string();
        let attached = self.call_raw("Target.attachToTarget", json!({ "targetId": id, "flatten": true }), None)?;
        let session = attached.get("sessionId").and_then(Value::as_str).ok_or_else(|| ConnError::Protocol("no sessionId".into()))?;
        self.session = Some(session.to_string());
        Ok(())
    }

    /// Refuse every download for the rest of the session: exploration opens
    /// links, and an attachment must not land in the user's folders.
    pub fn deny_downloads(&mut self) {
        let refuse = json!({ "behavior": "deny" });
        if self.call_raw("Browser.setDownloadBehavior", refuse.clone(), None).is_err() {
            let session = self.session.clone();
            if let Err(e) = self.call_raw("Page.setDownloadBehavior", refuse, session) {
                tracing::warn!("the browser does not refuse downloads: {e}");
            }
        }
    }

    /// Ask the browser to close (all its windows); errors are ignored.
    pub fn close_browser(&mut self) {
        let _ = self.call_raw("Browser.close", json!({}), None);
    }

    /// One message, waiting up to `wait`; `None` when nothing arrived.
    fn read_one(&mut self, wait: Duration) -> CResult<Option<Value>> {
        let _ = self.ws.get_ref().set_read_timeout(Some(wait.max(Duration::from_millis(1))));
        match self.ws.read() {
            Ok(Message::Text(t)) => Ok(serde_json::from_str::<Value>(t.as_str()).ok()),
            Ok(Message::Ping(p)) => {
                let _ = self.ws.send(Message::Pong(p));
                Ok(None)
            }
            Ok(Message::Close(_)) => Err(ConnError::Transport("the browser closed the DevTools connection".into())),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(ConnError::Transport(format!("DevTools: {e}"))),
        }
    }

    fn buffer(&mut self, ev: Value) {
        if self.events.len() >= MAX_BUFFERED {
            self.events.pop_front();
        }
        self.events.push_back(ev);
    }

    /// Write a command; its id.
    fn write(&mut self, method: &str, params: Value, session: Option<String>) -> CResult<u64> {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.ws.send(Message::Text(msg.to_string().into())).map_err(|e| ConnError::Transport(format!("DevTools send: {e}")))?;
        Ok(id)
    }

    /// Put an inbound message where it belongs. A reply nobody waits for is dropped.
    fn take_in(&mut self, v: Value) {
        if let Some(id) = v.get("id").and_then(Value::as_u64) {
            if let Some(slot) = self.replies.get_mut(&id) {
                slot.1 = Some(v);
            }
        } else if v.get("method").is_some() {
            self.buffer(v);
        }
    }

    fn start_raw(&mut self, method: &str, params: Value, session: Option<String>) -> CResult<u64> {
        let id = self.write(method, params, session)?;
        self.replies.insert(id, (method.to_string(), None));
        Ok(id)
    }

    fn call_raw(&mut self, method: &str, params: Value, session: Option<String>) -> CResult<Value> {
        let id = self.start_raw(method, params, session)?;
        let deadline = Instant::now() + self.call_timeout;
        loop {
            if let Some(result) = self.reply(id) {
                return result;
            }
            if Instant::now() >= deadline {
                self.replies.remove(&id);
                return Err(ConnError::Timeout(self.call_timeout.as_secs()));
            }
            if let Some(v) = self.read_one(Duration::from_millis(100))? {
                self.take_in(v);
            }
        }
    }
}

impl Browser for Cdp {
    fn call(&mut self, method: &str, params: Value) -> CResult<Value> {
        let session = self.session.clone();
        self.call_raw(method, params, session)
    }

    fn start(&mut self, method: &str, params: Value) -> CResult<u64> {
        let session = self.session.clone();
        self.start_raw(method, params, session)
    }

    fn reply(&mut self, id: u64) -> Option<CResult<Value>> {
        self.replies.get(&id)?.1.as_ref()?;
        let (method, v) = self.replies.remove(&id)?;
        Some(outcome(&method, &v?))
    }

    fn post(&mut self, method: &str, params: Value) -> CResult<()> {
        let session = self.session.clone();
        self.write(method, params, session).map(|_| ())
    }

    fn next_event(&mut self, wait: Duration) -> CResult<Option<Value>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(ev) = self.events.pop_front() {
                return Ok(Some(ev));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let read = self.read_one(left)?;
            let is_reply = read.as_ref().is_some_and(|v| v.get("id").is_some());
            if let Some(v) = read {
                self.take_in(v);
            }
            // A reply ends the wait too: its command may be waited for.
            if self.events.is_empty() && (is_reply || Instant::now() >= deadline) {
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A tiny DevTools double: a real WebSocket server on loopback that
    /// answers commands and emits events like Chrome does.
    fn mock_devtools() -> (String, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let mut seen = Vec::new();
            loop {
                let msg = match ws.read() {
                    Ok(Message::Text(t)) => serde_json::from_str::<Value>(t.as_str()).unwrap(),
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                };
                seen.push(msg.clone());
                let id = msg["id"].clone();
                let method = msg["method"].as_str().unwrap_or("").to_string();
                let reply = |ws: &mut WebSocket<TcpStream>, v: Value| ws.send(Message::Text(v.to_string().into())).unwrap();
                match method.as_str() {
                    "Target.createTarget" => reply(&mut ws, json!({"id": id, "result": {"targetId": "T1"}})),
                    "Target.attachToTarget" => reply(&mut ws, json!({"id": id, "result": {"sessionId": "S1"}})),
                    "Page.navigate" => {
                        // Events arrive before the command's result, as in Chrome.
                        reply(
                            &mut ws,
                            json!({"method": "Network.requestWillBeSent", "sessionId": "S1", "params": {"requestId": "1", "type": "XHR", "request": {"url": "https://shop.example/api/items", "method": "GET", "headers": {}}}}),
                        );
                        reply(&mut ws, json!({"id": id, "result": {"frameId": "F"}}));
                        reply(&mut ws, json!({"method": "Network.loadingFinished", "sessionId": "S1", "params": {"requestId": "1"}}));
                    }
                    "Bad.method" => reply(&mut ws, json!({"id": id, "error": {"code": -32601, "message": "not found"}})),
                    "Browser.close" => {
                        reply(&mut ws, json!({"id": id, "result": {}}));
                        break;
                    }
                    _ => reply(&mut ws, json!({"id": id, "result": {}})),
                }
            }
            seen
        });
        (format!("ws://127.0.0.1:{port}/devtools/browser/abc"), handle)
    }

    #[test]
    fn commands_get_results_and_events_are_buffered_in_order() {
        let (url, server) = mock_devtools();
        let mut cdp = Cdp::connect(&url, Duration::from_secs(5)).unwrap();
        cdp.attach_page().unwrap();
        let r = cdp.call("Page.navigate", json!({"url": "https://shop.example/"})).unwrap();
        assert_eq!(r["frameId"], "F");
        let first = cdp.next_event(Duration::from_millis(500)).unwrap().unwrap();
        assert_eq!(first["method"], "Network.requestWillBeSent", "the event that arrived during the call was buffered");
        let second = cdp.next_event(Duration::from_millis(500)).unwrap().unwrap();
        assert_eq!(second["method"], "Network.loadingFinished");
        assert!(cdp.next_event(Duration::from_millis(50)).unwrap().is_none());
        let err = cdp.call("Bad.method", json!({})).unwrap_err();
        assert!(err.to_string().contains("not found"), "{err}");
        cdp.close_browser();
        let seen = server.join().unwrap();
        assert_eq!(seen[2]["sessionId"], "S1", "page commands go to the attached session");
        assert!(seen[0].get("sessionId").is_none(), "target commands go to the browser");
        assert_eq!(seen[2]["method"], "Page.navigate");
    }

    #[test]
    fn commands_can_be_started_and_posted_without_waiting() {
        let (url, server) = mock_devtools();
        let mut cdp = Cdp::connect(&url, Duration::from_secs(5)).unwrap();
        cdp.attach_page().unwrap();
        cdp.deny_downloads();
        cdp.post("Bad.method", json!({})).unwrap();
        let id = cdp.start("Page.navigate", json!({"url": "https://shop.example/"})).unwrap();
        let mut events = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        let reply = loop {
            if let Some(r) = cdp.reply(id) {
                break r;
            }
            assert!(Instant::now() < end, "the reply never came");
            events.extend(cdp.next_event(Duration::from_millis(100)).unwrap());
        };
        assert_eq!(reply.unwrap()["frameId"], "F");
        assert_eq!(events[0]["method"], "Network.requestWillBeSent");
        assert!(cdp.reply(id).is_none(), "a reply is handed out once");
        assert!(cdp.replies.is_empty(), "the refused command left nothing behind");
        cdp.close_browser();
        let seen = server.join().unwrap();
        let deny = seen.iter().find(|m| m["method"] == "Browser.setDownloadBehavior").unwrap();
        assert!(deny["params"]["behavior"] == "deny" && deny.get("sessionId").is_none());
    }

    #[test]
    fn explorer_runs_over_a_real_websocket() {
        let (url, server) = mock_devtools();
        let mut cdp = Cdp::connect(&url, Duration::from_secs(5)).unwrap();
        cdp.attach_page().unwrap();
        let limits = super::super::explore::Limits {
            max_attempts: 3,
            deadline: Instant::now() + Duration::from_secs(10),
            signin: Duration::ZERO,
            settle: Duration::from_millis(300),
        };
        let site = url::Url::parse("https://shop.example/").unwrap();
        let out = super::super::explore::explore(&mut cdp, &site, limits, &|| None).unwrap();
        assert!(out.exchanges.iter().any(|e| e.path == "/api/items" && e.method == "GET"), "{:?}", out.exchanges);
        cdp.close_browser();
        let seen = server.join().unwrap();
        assert!(seen.iter().any(|m| m["method"] == "Fetch.enable"), "requests are intercepted while KRATOS drives");
    }

    #[test]
    fn only_loopback_ws_is_accepted() {
        assert!(loopback_ws("ws://127.0.0.1:9222/devtools/browser/x").is_ok());
        assert!(loopback_ws("ws://localhost:9222/x").is_ok());
        assert!(loopback_ws("ws://example.com:9222/x").is_err());
        assert!(loopback_ws("wss://127.0.0.1:9222/x").is_err());
        assert!(loopback_ws("ws://127.0.0.1/x").is_err());
    }
}

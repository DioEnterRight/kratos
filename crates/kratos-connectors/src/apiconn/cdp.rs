//! A minimal Chrome DevTools Protocol client over a local WebSocket
//! (`tungstenite`, blocking). It talks only to loopback `ws://` endpoints,
//! attaches to one page target (flattened session) and buffers events while
//! it waits for command results.

use super::explore::Browser;
use crate::{CResult, ConnError};
use serde_json::{json, Value};
use std::collections::VecDeque;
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
    call_timeout: Duration,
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
        Ok(Self { ws, next_id: 0, session: None, events: VecDeque::new(), call_timeout })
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

    fn call_raw(&mut self, method: &str, params: Value, session: Option<String>) -> CResult<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.ws.send(Message::Text(msg.to_string().into())).map_err(|e| ConnError::Transport(format!("DevTools send: {e}")))?;
        let deadline = Instant::now() + self.call_timeout;
        while Instant::now() < deadline {
            let Some(v) = self.read_one(Duration::from_millis(100))? else { continue };
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    let m = err.get("message").and_then(Value::as_str).unwrap_or("error");
                    return Err(ConnError::Protocol(format!("{method}: {m}")));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            if v.get("method").is_some() {
                self.buffer(v);
            }
        }
        Err(ConnError::Timeout(self.call_timeout.as_secs()))
    }
}

impl Browser for Cdp {
    fn call(&mut self, method: &str, params: Value) -> CResult<Value> {
        let session = self.session.clone();
        self.call_raw(method, params, session)
    }

    fn next_event(&mut self, wait: Duration) -> CResult<Option<Value>> {
        if let Some(ev) = self.events.pop_front() {
            return Ok(Some(ev));
        }
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.read_one(left)? {
                Some(v) if v.get("method").is_some() => return Ok(Some(v)),
                _ if Instant::now() >= deadline => return Ok(None),
                _ => {}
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

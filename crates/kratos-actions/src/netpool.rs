//! One pooled HTTP client per transport profile, kept warm.
//!
//! Every brain request used to build its own `reqwest` client (and with it a
//! connection pool and a runtime thread). Now the brains share one client per
//! profile (proxy vs. loopback, connect budget): TCP_NODELAY, TCP keep-alive,
//! a 90 s idle pool, and per-request timeouts. [`prewarm`] opens the TLS
//! connection to a brain endpoint ahead of the first question (at startup,
//! after a settings reload, and speculatively while the user is still
//! talking), so the first request does not pay DNS + TCP + TLS.
//!
//! HTTP/2 is not enabled: it needs reqwest's `http2` feature (the `h2` crate),
//! which this workspace does not vendor. Over HTTP/1.1 keep-alive the pooled
//! connection already removes the handshake from every request after the
//! first, which is where the latency was.

use kratos_core::{KratosError, Result};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Idle connections live this long in the pool.
pub const POOL_IDLE: Duration = Duration::from_secs(90);
/// Budget of one warm-up request.
const PREWARM_TIMEOUT: Duration = Duration::from_secs(4);

static BUILDS: AtomicUsize = AtomicUsize::new(0);

fn pools() -> &'static Mutex<HashMap<(bool, u64), reqwest::blocking::Client>> {
    static POOLS: OnceLock<Mutex<HashMap<(bool, u64), reqwest::blocking::Client>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The shared client for this profile (a cheap handle onto one pool). Set
/// the request timeout per request with `RequestBuilder::timeout`.
pub fn shared(loopback: bool, connect: Duration) -> Result<reqwest::blocking::Client> {
    let key = (loopback, connect.as_millis() as u64);
    let mut map = pools().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(c) = map.get(&key) {
        return Ok(c.clone());
    }
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(connect)
        .tcp_nodelay(true)
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(POOL_IDLE)
        .pool_max_idle_per_host(8)
        .user_agent(concat!("Kratos/", env!("CARGO_PKG_VERSION")));
    if loopback {
        builder = builder.no_proxy();
    }
    let client = builder.build().map_err(|e| KratosError::Backend(format!("http client: {e}")))?;
    BUILDS.fetch_add(1, Ordering::SeqCst);
    #[cfg(test)]
    {
        *profile_builds().lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_insert(0) += 1;
    }
    map.insert(key, client.clone());
    Ok(client)
}

/// Builds per profile (tests run in parallel, so the global count moves under them).
#[cfg(test)]
fn profile_builds() -> &'static Mutex<HashMap<(bool, u64), usize>> {
    static BUILT: OnceLock<Mutex<HashMap<(bool, u64), usize>>> = OnceLock::new();
    BUILT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How many pooled clients this process has built (one per profile).
pub fn builds() -> usize {
    BUILDS.load(Ordering::SeqCst)
}

/// `scheme://host[:port]/` of an endpoint.
pub fn origin(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{}://{host}:{p}/", u.scheme()),
        None => format!("{}://{host}/", u.scheme()),
    })
}

/// Open (or refresh) a pooled connection to `url`'s origin: any HTTP answer,
/// even a 404, leaves a live keep-alive connection behind. Returns the
/// milliseconds it took.
pub fn prewarm(url: &str, loopback: bool, connect: Duration) -> Result<f32> {
    let origin = origin(url).ok_or_else(|| KratosError::Backend(format!("not a URL: {url}")))?;
    let started = Instant::now();
    shared(loopback, connect)?
        .head(&origin)
        .timeout(PREWARM_TIMEOUT)
        .send()
        .map_err(|e| KratosError::Backend(format!("prewarm {origin}: {e}")))?;
    Ok(started.elapsed().as_secs_f32() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn clients_are_shared_per_profile() {
        let built = |ms: u64| profile_builds().lock().unwrap().get(&(true, ms)).copied().unwrap_or(0);
        let before = builds();
        let a = shared(true, Duration::from_millis(1234)).unwrap();
        let _b = shared(true, Duration::from_millis(1234)).unwrap();
        let _c = shared(true, Duration::from_millis(1234)).unwrap();
        assert_eq!(built(1234), 1, "the same profile reuses its client");
        let _d = shared(true, Duration::from_millis(4321)).unwrap();
        assert_eq!(built(4321), 1, "a new profile builds one more");
        assert!(builds() >= before + 2);
        drop(a);
    }

    #[test]
    fn origin_keeps_scheme_host_and_port() {
        assert_eq!(
            origin("https://generativelanguage.googleapis.com/v1beta").as_deref(),
            Some("https://generativelanguage.googleapis.com/")
        );
        assert_eq!(origin("http://127.0.0.1:11434/v1").as_deref(), Some("http://127.0.0.1:11434/"));
        assert!(origin("not a url").is_none());
    }

    #[test]
    fn prewarm_leaves_a_reused_keep_alive_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            // One TCP connection serves both requests: the pool reused it.
            let (mut sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut served = 0;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while served < 2 {
                let n = sock.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = buf.starts_with(b"HEAD");
                    buf.drain(..end + 4);
                    let reply: &[u8] = if head {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\n"
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok"
                    };
                    sock.write_all(reply).unwrap();
                    served += 1;
                }
            }
            served
        });
        let url = format!("http://127.0.0.1:{port}/v1");
        prewarm(&url, true, Duration::from_millis(1500)).expect("prewarm");
        let client = shared(true, Duration::from_millis(1500)).unwrap();
        let body = client.get(format!("http://127.0.0.1:{port}/v1/models")).timeout(Duration::from_secs(3)).send().unwrap().text().unwrap();
        assert_eq!(body, "ok");
        assert_eq!(server.join().unwrap(), 2, "the second request rode the pre-warmed connection");
    }
}

use crate::host::{truncate, PlatformHooks};
use kratos_core::gate::WebElement;
use kratos_core::{KratosError, Result};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

pub fn client(timeout: Duration) -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(6).min(timeout))
        .user_agent(concat!("Kratos/", env!("CARGO_PKG_VERSION"), " (+native-rust-desktop-assistant)"))
        .build()
        .map_err(|e| KratosError::Backend(format!("http client: {e}")))
}

/// Public internet endpoints go through here. Unit tests never touch the
/// network: every public URL is rerouted to a closed loopback port, so the
/// failure paths run fast and deterministically.
#[cfg(not(test))]
pub(crate) fn public(url: &str) -> String {
    url.to_string()
}

#[cfg(test)]
pub(crate) fn public(url: &str) -> String {
    static CLOSED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let base = CLOSED.get_or_init(|| {
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(9);
        format!("http://127.0.0.1:{port}")
    });
    match url::Url::parse(url) {
        Ok(u) => format!("{base}{}{}", u.path(), u.query().map(|q| format!("?{q}")).unwrap_or_default()),
        Err(_) => base.clone(),
    }
}

/// A resolved weather location (coordinates plus a spoken label).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GeoPoint {
    pub latitude: f64,
    pub longitude: f64,
    pub label: String,
}

/// Geocode a place name with Open-Meteo (no API key).
pub fn geocode(place: &str) -> Result<GeoPoint> {
    let http = client(Duration::from_secs(10))?;
    let v: Value = http
        .get(public("https://geocoding-api.open-meteo.com/v1/search"))
        .query(&[("name", place), ("count", "1"), ("language", "en"), ("format", "json")])
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| KratosError::Backend(format!("geocoding failed: {e}")))?;
    let first = v["results"].get(0).ok_or_else(|| KratosError::Denied(format!("I couldn't find a place called \"{place}\"")))?;
    let (Some(latitude), Some(longitude)) = (first["latitude"].as_f64(), first["longitude"].as_f64()) else {
        return Err(KratosError::Backend("geocoder returned no coordinates".into()));
    };
    let country = first["country"].as_str().unwrap_or("");
    let name = first["name"].as_str().unwrap_or(place);
    Ok(GeoPoint { latitude, longitude, label: if country.is_empty() { name.to_string() } else { format!("{name}, {country}") } })
}

/// Coarse location from the public internet address (ipwho.is, HTTPS only).
/// Called only when the owner set the place to `auto`.
pub fn ip_location() -> Result<GeoPoint> {
    let http = client(Duration::from_secs(8))?;
    let unknown = || KratosError::Denied("I couldn't tell where you are from the internet address. Name a city instead".into());
    let v: Value =
        http.get(public("https://ipwho.is/")).send().and_then(|r| r.error_for_status()).and_then(|r| r.json()).map_err(|_| unknown())?;
    let (Some(true), Some(latitude), Some(longitude)) = (v["success"].as_bool(), v["latitude"].as_f64(), v["longitude"].as_f64()) else {
        return Err(unknown());
    };
    let label = format!("{}, {}", v["city"].as_str().unwrap_or("your area"), v["country"].as_str().unwrap_or(""));
    Ok(GeoPoint { latitude, longitude, label: label.trim_end_matches(", ").to_string() })
}

/// Whether a weather lookup may run without asking: the owner gave
/// coordinates, a city, or allowed `auto`.
pub fn weather_place_known(w: &kratos_core::config::WeatherConfig) -> bool {
    (w.latitude.is_some() && w.longitude.is_some()) || !w.place.trim().is_empty()
}

/// Said when the weather is asked for and no place is set. Nothing is looked up.
pub fn no_place() -> KratosError {
    KratosError::Denied("which city? Ask “weather in Pune”, or set your city in Settings".into())
}

pub fn encode_query(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

// ---------------------------------------------------------------------------
// Weather (Open-Meteo, no API key)
// ---------------------------------------------------------------------------

pub fn weather(lat: Option<f64>, lon: Option<f64>, place: &str) -> Result<Value> {
    let point = if let (Some(latitude), Some(longitude)) = (lat, lon) {
        GeoPoint {
            latitude,
            longitude,
            label: if place.trim().is_empty() || place.eq_ignore_ascii_case("auto") { "your location".into() } else { place.to_string() },
        }
    } else if place.trim().is_empty() {
        return Err(no_place());
    } else if place.trim().eq_ignore_ascii_case("auto") {
        ip_location()?
    } else {
        geocode(place)?
    };
    forecast_at(&point)
}

/// Current conditions and a three-day outlook for a resolved location.
pub fn forecast_at(point: &GeoPoint) -> Result<Value> {
    let http = client(Duration::from_secs(12))?;
    let forecast: Value = http
        .get(public("https://api.open-meteo.com/v1/forecast"))
        .query(&[
            ("latitude", point.latitude.to_string()),
            ("longitude", point.longitude.to_string()),
            ("current", "temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,wind_speed_10m".into()),
            ("daily", "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max".into()),
            ("forecast_days", "3".into()),
            ("timezone", "auto".into()),
        ])
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| KratosError::Backend(format!("forecast failed: {e}")))?;
    let cur = &forecast["current"];
    let temp = cur["temperature_2m"].as_f64().ok_or_else(|| KratosError::Backend("forecast had no current temperature".into()))?;
    let code = cur["weather_code"].as_u64().unwrap_or(0);
    let condition = weather_code(code);
    let label = &point.label;
    Ok(json!({
        "place": label,
        "latitude": point.latitude,
        "longitude": point.longitude,
        "temperature_c": temp,
        "feels_like_c": cur["apparent_temperature"].as_f64(),
        "humidity_percent": cur["relative_humidity_2m"].as_u64(),
        "wind_kph": cur["wind_speed_10m"].as_f64(),
        "condition": condition,
        "daily": forecast["daily"],
        "summary": format!("{:.0} degrees and {condition} in {label}", temp),
    }))
}

fn weather_code(code: u64) -> &'static str {
    match code {
        0 => "clear sky",
        1..=3 => "partly cloudy",
        45 | 48 => "fog",
        51..=57 => "drizzle",
        61..=67 => "rain",
        71..=77 => "snow",
        80..=82 => "rain showers",
        85 | 86 => "snow showers",
        95..=99 => "thunderstorm",
        _ => "variable",
    }
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

pub fn web_search(query: &str, searx_url: Option<&str>, brave_key: Option<&str>, limit: usize) -> Result<Value> {
    let query = query.trim();
    if query.is_empty() {
        return Err(KratosError::Denied("search query is empty".into()));
    }
    let http = client(Duration::from_secs(14))?;
    let limit = limit.clamp(1, 10);

    if let Some(base) = searx_url.filter(|u| !u.trim().is_empty()) {
        let v: Value = http
            .get(format!("{}/search", base.trim_end_matches('/')))
            .query(&[("q", query), ("format", "json")])
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json())
            .map_err(|e| KratosError::Backend(format!("SearXNG search failed: {e}")))?;
        let results: Vec<Value> = v["results"]
            .as_array()
            .map(|a| a.iter().take(limit).map(|r| json!({"title": r["title"], "url": r["url"], "snippet": r["content"]})).collect())
            .unwrap_or_default();
        return Ok(json!({"engine": "searxng", "query": query, "results": results}));
    }

    if let Some(key) = brave_key.filter(|k| !k.trim().is_empty()) {
        let v: Value = http
            .get(public("https://api.search.brave.com/res/v1/web/search"))
            .header("X-Subscription-Token", key)
            .header("Accept", "application/json")
            .query(&[("q", query), ("count", &limit.to_string())])
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json())
            .map_err(|e| KratosError::Backend(format!("Brave search failed: {e}")))?;
        let results: Vec<Value> = v["web"]["results"]
            .as_array()
            .map(|a| a.iter().take(limit).map(|r| json!({"title": r["title"], "url": r["url"], "snippet": r["description"]})).collect())
            .unwrap_or_default();
        return Ok(json!({"engine": "brave", "query": query, "results": results}));
    }

    // Keyless fallback: DuckDuckGo HTML endpoint. Parse result anchors defensively.
    let html = http
        .get(public("https://html.duckduckgo.com/html/"))
        .query(&[("q", query)])
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .map_err(|e| KratosError::Backend(format!("DuckDuckGo search failed: {e}")))?;
    let results = parse_ddg(&html, limit);
    if results.is_empty() {
        return Err(KratosError::Backend("search returned no parsable results; configure SearXNG or BRAVE_SEARCH_API_KEY".into()));
    }
    Ok(json!({"engine": "duckduckgo-html", "query": query, "results": results}))
}

fn parse_ddg(html: &str, limit: usize) -> Vec<Value> {
    let mut out = Vec::new();
    let mut rest = html;
    while out.len() < limit {
        let Some(start) = rest.find("result__a") else { break };
        let after = &rest[start..];
        let Some(href_pos) = after.find("href=\"") else { break };
        let href_rest = &after[href_pos + 6..];
        let Some(href_end) = href_rest.find('"') else { break };
        let raw_href = &href_rest[..href_end];
        let Some(gt) = href_rest[href_end..].find('>') else { break };
        let title_rest = &href_rest[href_end + gt + 1..];
        let Some(title_end) = title_rest.find("</a>") else { break };
        let title = strip_tags(&title_rest[..title_end]);
        let url = unwrap_ddg_url(raw_href);
        if url.starts_with("http") && !title.is_empty() {
            let after_anchor = &title_rest[title_end..];
            let snippet = after_anchor
                .find("result__snippet")
                .and_then(|p| after_anchor[p..].find('>').map(|g| p + g + 1))
                .and_then(|p| after_anchor[p..].find("</a>").map(|e| strip_tags(&after_anchor[p..p + e])))
                .unwrap_or_default();
            out.push(json!({"title": title, "url": url, "snippet": truncate(&snippet, 300)}));
        }
        rest = &title_rest[title_end + 4..];
    }
    out
}

fn unwrap_ddg_url(raw: &str) -> String {
    let raw = raw.replace("&amp;", "&");
    // The redirect looks like `//duckduckgo.com/l/?uddg=<encoded>&rut=<token>`:
    // the value after `uddg=` is itself percent-encoded, so isolate it before parsing.
    for prefix in ["//duckduckgo.com/l/?uddg=", "/l/?uddg=", "https://duckduckgo.com/l/?uddg="] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            let encoded = rest.split('&').next().unwrap_or("");
            let pair = format!("uddg={encoded}");
            if let Some((_, u)) = url::form_urlencoded::parse(pair.as_bytes()).next() {
                return u.to_string();
            }
        }
    }
    raw
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&#x27;", "'").replace("&quot;", "\"").split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Network audit and LAN scanner
// ---------------------------------------------------------------------------

pub fn network_audit(url: Option<&str>) -> Result<Value> {
    let mut out = json!({});
    let table = listening_sockets()?;
    out["listening"] = json!(table.clone());
    out["listening_count"] = json!(table.len());
    if let Some(url) = url.filter(|u| !u.is_empty()) {
        crate::host::validate_url(url)?;
        let http = client(Duration::from_secs(12))?;
        let start = Instant::now();
        match http.get(url).send() {
            Ok(r) => {
                out["https_check"] = json!({
                    "url": url, "status": r.status().as_u16(), "ok": r.status().is_success(),
                    "elapsed_ms": start.elapsed().as_secs_f64() * 1000.0,
                    "server": r.headers().get("server").and_then(|v| v.to_str().ok()),
                });
            }
            Err(e) => {
                out["https_check"] = json!({"url": url, "ok": false, "error": e.to_string()});
            }
        }
    }
    Ok(out)
}

pub fn listening_sockets() -> Result<Vec<Value>> {
    #[cfg(target_os = "linux")]
    {
        let mut rows = Vec::new();
        for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
            let Ok(text) = std::fs::read_to_string(file) else { continue };
            for line in text.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() < 4 || cols[3] != "0A" {
                    continue;
                }
                let (addr, port) = parse_proc_net_addr(cols[1], v6);
                rows.push(json!({"proto": if v6 { "tcp6" } else { "tcp" }, "address": addr, "port": port, "state": "listen"}));
            }
        }
        rows.sort_by_key(|r| r["port"].as_u64().unwrap_or(0));
        rows.dedup_by(|a, b| a["proto"] == b["proto"] && a["port"] == b["port"] && a["address"] == b["address"]);
        Ok(rows)
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("netstat");
        cmd.arg("-ano");
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
        let output = cmd.output().map_err(|e| KratosError::Backend(format!("cannot read the socket table: {e}")))?;
        if !output.status.success() {
            return Err(KratosError::Backend("Windows did not return its socket table".into()));
        }
        Ok(parse_netstat(&String::from_utf8_lossy(&output.stdout)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Err(KratosError::NotConfigured("no socket table on this system".into()))
    }
}

/// Listening TCP sockets (IPv4 and IPv6) in `netstat -ano` output. The state
/// column is translated on localised Windows, so a listener is told by its
/// remote end: address and port 0.
#[cfg(any(target_os = "windows", test))]
fn parse_netstat(text: &str) -> Vec<Value> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 || !cols[0].eq_ignore_ascii_case("TCP") || !matches!(cols[2], "0.0.0.0:0" | "[::]:0") {
            continue;
        }
        let (addr, port) = split_host_port(cols[1]);
        let pid = cols.last().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
        let proto = if addr.starts_with('[') { "tcp6" } else { "tcp" };
        rows.push(json!({"proto": proto, "address": addr, "port": port, "pid": pid, "state": "listen"}));
    }
    rows.sort_by_key(|r| r["port"].as_u64().unwrap_or(0));
    rows
}

#[cfg(target_os = "linux")]
fn parse_proc_net_addr(raw: &str, v6: bool) -> (String, u16) {
    let Some((hex_ip, hex_port)) = raw.split_once(':') else { return (String::new(), 0) };
    let port = u16::from_str_radix(hex_port, 16).unwrap_or(0);
    if v6 {
        return (format!("[{}]", hex_ip), port);
    }
    let ip = u32::from_str_radix(hex_ip, 16).unwrap_or(0);
    let bytes = ip.to_le_bytes();
    (Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).to_string(), port)
}

#[cfg(any(target_os = "windows", test))]
fn split_host_port(raw: &str) -> (String, u16) {
    if let Some(rest) = raw.strip_prefix('[') {
        if let Some((host, port)) = rest.split_once("]:") {
            return (format!("[{host}]"), port.parse().unwrap_or(0));
        }
    }
    raw.rsplit_once(':').map(|(h, p)| (h.to_string(), p.parse().unwrap_or(0))).unwrap_or((raw.to_string(), 0))
}

pub fn local_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

pub fn scan_lan(subnet: Option<&str>, ports: &[u16], timeout_ms: u64, max_hosts: usize) -> Result<Value> {
    let base: Ipv4Addr = if let Some(s) = subnet.filter(|s| !s.trim().is_empty()) {
        // Accept "192.168.1", "192.168.1.0" and "192.168.1.0/24" (first three octets).
        let trimmed = s.trim().trim_end_matches("/24").trim_end_matches('/');
        let bad = || KratosError::Denied("subnet must look like 192.168.1, 192.168.1.0 or 192.168.1.0/24".into());
        let parts: Vec<&str> = trimmed.split('.').collect();
        if !(3..=4).contains(&parts.len()) {
            return Err(bad());
        }
        let octet = |i: usize| parts[i].parse::<u8>().map_err(|_| bad());
        let base = Ipv4Addr::new(octet(0)?, octet(1)?, octet(2)?, 0);
        let o = base.octets();
        // Scanning someone else's network from this PC is abuse; stay local.
        if !(base.is_private() || base.is_loopback() || base.is_link_local() || (o[0] == 100 && (o[1] & 0xC0) == 64)) {
            return Err(KratosError::Denied("LAN scans are limited to private, loopback, link-local and CGNAT subnets".into()));
        }
        base
    } else {
        let ip = local_ipv4()
            .ok_or_else(|| KratosError::Backend("could not determine local IPv4 address; pass a subnet like 192.168.1".into()))?;
        let o = ip.octets();
        Ipv4Addr::new(o[0], o[1], o[2], 0)
    };
    let ports: Vec<u16> = if ports.is_empty() { vec![80, 443, 445, 22, 3389, 8080] } else { ports.iter().copied().take(12).collect() };
    let host_count = max_hosts.clamp(8, 254);
    let timeout = Duration::from_millis(timeout_ms.clamp(30, 800));
    let base_num = u32::from(base);
    let found = std::sync::Mutex::new(Vec::<Value>::new());
    let workers = 24usize;
    std::thread::scope(|scope| {
        for worker in 0..workers {
            let ports = &ports;
            let found = &found;
            scope.spawn(move || {
                let mut host = 1usize + worker;
                while host <= host_count {
                    let ip = Ipv4Addr::from(base_num + host as u32);
                    let (mut open, mut refused) = (Vec::new(), false);
                    for &port in ports {
                        let addr = SocketAddr::new(IpAddr::V4(ip), port);
                        match TcpStream::connect_timeout(&addr, timeout) {
                            Ok(_) => open.push(port),
                            // Something is there to say no. (All of 127.x is this PC.)
                            Err(e) => refused |= e.kind() == std::io::ErrorKind::ConnectionRefused && !ip.is_loopback(),
                        }
                    }
                    if refused || !open.is_empty() {
                        if let Ok(mut guard) = found.lock() {
                            guard.push(json!({"ip": ip.to_string(), "open_ports": open}));
                        }
                    }
                    host += workers;
                }
            });
        }
    });
    // Phones, TVs and most smart devices keep every port closed and silent, but
    // the sweep made Windows ask each address for its hardware address.
    let hosts = merge_neighbours(found.into_inner().unwrap_or_default(), &neighbours(), base);
    Ok(json!({"subnet": format!("{base}/24"), "hosts_scanned": host_count, "ports": ports, "hosts": hosts, "host_count": hosts.len()}))
}

/// Probed hosts plus everything in the neighbour table on the same /24, by address.
fn merge_neighbours(hosts: Vec<Value>, neighbours: &[(Ipv4Addr, String)], base: Ipv4Addr) -> Vec<Value> {
    let mut all = std::collections::BTreeMap::new();
    for h in hosts {
        if let Some(ip) = h["ip"].as_str().and_then(|ip| ip.parse::<Ipv4Addr>().ok()) {
            all.insert(ip, h);
        }
    }
    for (ip, mac) in neighbours.iter().filter(|(ip, _)| ip.octets()[..3] == base.octets()[..3]) {
        let row = all.entry(*ip).or_insert_with(|| json!({"ip": ip.to_string(), "open_ports": []}));
        row["mac"] = json!(mac);
    }
    all.into_values().collect()
}

/// Devices in this PC's neighbour (ARP) table.
pub fn neighbours() -> Vec<(Ipv4Addr, String)> {
    #[cfg(target_os = "linux")]
    if let Ok(text) = std::fs::read_to_string("/proc/net/arp") {
        return parse_neighbours(&text);
    }
    let command = if cfg!(target_os = "windows") { "arp -a" } else { "arp -an" };
    crate::host::run_shell_portable(command, None, Duration::from_secs(4)).map(|s| parse_neighbours(&s)).unwrap_or_default()
}

/// Address and hardware address of every line that has both, without
/// broadcast, multicast and unanswered entries. Works on localised output.
fn parse_neighbours(text: &str) -> Vec<(Ipv4Addr, String)> {
    let mac_of = |word: &str| {
        let mac = word.replace('-', ":").to_ascii_lowercase();
        let parts: Vec<&str> = mac.split(':').collect();
        let real = parts.len() == 6 && parts.iter().all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()));
        // the lowest bit of the first byte marks group addresses
        let group = u8::from_str_radix(parts[0], 16).is_ok_and(|b| b & 1 == 1);
        (real && !group && mac != "00:00:00:00:00:00").then_some(mac)
    };
    let mut rows: Vec<(Ipv4Addr, String)> = text
        .lines()
        .filter_map(|line| {
            let words = || line.split_whitespace().map(|w| w.trim_matches(['(', ')']));
            let ip = words().find_map(|w| w.parse::<Ipv4Addr>().ok())?;
            let mac = words().find_map(mac_of)?;
            (!ip.is_multicast() && !ip.is_broadcast()).then_some((ip, mac))
        })
        .collect();
    rows.sort();
    rows.dedup_by_key(|r| r.0);
    rows
}

pub fn airspace(hooks: &dyn PlatformHooks) -> Result<Value> {
    if !cfg!(target_os = "windows") {
        return Err(KratosError::NotConfigured("wireless airspace scan uses the Windows WLAN service (netsh wlan)".into()));
    }
    let raw = hooks.run_shell("netsh wlan show networks mode=bssid", None)?;
    let mut networks = Vec::new();
    let mut current: Option<(String, String, Vec<Value>)> = None;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("SSID ") && t.contains(':') {
            if let Some((ssid, auth, radios)) = current.take() {
                networks.push(json!({"ssid": ssid, "authentication": auth, "radios": radios}));
            }
            current = Some((t.split_once(':').map(|x| x.1.trim().to_string()).unwrap_or_default(), String::new(), Vec::new()));
        } else if t.starts_with("Authentication") && current.is_some() {
            if let Some((_, auth, _)) = current.as_mut() {
                *auth = t.split_once(':').map(|x| x.1.trim().to_string()).unwrap_or_default();
            }
        } else if t.starts_with("BSSID") && current.is_some() {
            if let Some((_, _, radios)) = current.as_mut() {
                radios.push(json!({"bssid": t.split_once(':').map(|x| x.1.trim().to_string()).unwrap_or_default(), "signal": null}));
            }
        } else if t.starts_with("Signal") && current.is_some() {
            if let Some((_, _, radios)) = current.as_mut() {
                if let Some(last) = radios.last_mut() {
                    last["signal"] = json!(t.split_once(':').map(|x| x.1.trim().to_string()).unwrap_or_default());
                }
            }
        }
    }
    if let Some((ssid, auth, radios)) = current.take() {
        networks.push(json!({"ssid": ssid, "authentication": auth, "radios": radios}));
    }
    if networks.is_empty() {
        return Err(KratosError::Backend(
            "No WLAN beacons reported. Enable Wi-Fi/location access or run outside a restricted session.".into(),
        ));
    }
    Ok(json!({"networks": networks, "count": networks.len()}))
}

/// Split one `nmcli -t` line on unescaped colons (`\:` is a literal colon).
pub fn split_nmcli_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    if let Some(last) = fields.last_mut() {
                        last.push(next);
                    }
                }
            }
            ':' => fields.push(String::new()),
            other => {
                if let Some(last) = fields.last_mut() {
                    last.push(other);
                }
            }
        }
    }
    fields
}

// ---------------------------------------------------------------------------
// Cloud probes, messaging, Home Assistant, Whisper
// ---------------------------------------------------------------------------

pub fn cloud_probe(urls: &[String]) -> Result<Value> {
    if urls.is_empty() {
        return Err(KratosError::Denied("pass at least one URL in args.urls".into()));
    }
    let http = client(Duration::from_secs(10))?;
    let mut out = Vec::new();
    for url in urls.iter().take(12) {
        if crate::host::validate_url(url).is_err() {
            out.push(json!({"url": url, "ok": false, "error": "invalid or non-http URL"}));
            continue;
        }
        let start = Instant::now();
        match http.get(url).send() {
            Ok(r) => out.push(json!({"url": url, "ok": r.status().is_success(), "status": r.status().as_u16(), "elapsed_ms": start.elapsed().as_secs_f64() * 1000.0})),
            Err(e) => out.push(json!({"url": url, "ok": false, "error": e.to_string(), "elapsed_ms": start.elapsed().as_secs_f64() * 1000.0})),
        }
    }
    Ok(json!({"checks": out}))
}

pub fn telegram_send(token: &str, chat_id: &str, text: &str) -> Result<Value> {
    if token.is_empty() || chat_id.is_empty() {
        return Err(KratosError::NotConfigured("set KRATOS_TELEGRAM_BOT_TOKEN and KRATOS_TELEGRAM_CHAT_ID".into()));
    }
    let http = client(Duration::from_secs(15))?;
    let v: Value = http
        .post(public(&format!("https://api.telegram.org/bot{token}/sendMessage")))
        .json(&json!({"chat_id": chat_id, "text": truncate(text, 3900), "disable_web_page_preview": true}))
        .send()
        .and_then(|r| r.json())
        // reqwest errors print their URL, and this URL carries the bot token.
        .map_err(|e| KratosError::Backend(format!("Telegram send failed: {}", e.without_url())))?;
    if v["ok"].as_bool() != Some(true) {
        return Err(KratosError::Backend(format!("Telegram rejected message: {}", v["description"].as_str().unwrap_or("unknown error"))));
    }
    Ok(json!({"sent": true, "message_id": v["result"]["message_id"]}))
}

/// Send a PNG with a caption.
pub fn telegram_photo(token: &str, chat_id: &str, caption: &str, png: Vec<u8>) -> Result<Value> {
    if token.is_empty() || chat_id.is_empty() {
        return Err(KratosError::NotConfigured("set KRATOS_TELEGRAM_BOT_TOKEN and KRATOS_TELEGRAM_CHAT_ID".into()));
    }
    let part = reqwest::blocking::multipart::Part::bytes(png)
        .file_name("sentry.png")
        .mime_str("image/png")
        .map_err(|e| KratosError::Other(e.to_string()))?;
    let form = reqwest::blocking::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .text("caption", truncate(caption, 900))
        .part("photo", part);
    let v: Value = client(Duration::from_secs(30))?
        .post(public(&format!("https://api.telegram.org/bot{token}/sendPhoto")))
        .multipart(form)
        .send()
        .and_then(|r| r.json())
        // reqwest errors print their URL, and this URL carries the bot token.
        .map_err(|e| KratosError::Backend(format!("Telegram picture failed: {}", e.without_url())))?;
    if v["ok"].as_bool() != Some(true) {
        return Err(KratosError::Backend(format!(
            "Telegram rejected the picture: {}",
            v["description"].as_str().unwrap_or("unknown error")
        )));
    }
    Ok(json!({"sent": true, "message_id": v["result"]["message_id"]}))
}

pub fn telegram_poll(token: &str, offset: Option<i64>) -> Result<Value> {
    if token.is_empty() {
        return Err(KratosError::NotConfigured("Telegram bot token is not configured".into()));
    }
    let http = client(Duration::from_secs(35))?;
    let mut req = http
        .get(public(&format!("https://api.telegram.org/bot{token}/getUpdates")))
        .query(&[("timeout", "25"), ("allowed_updates", "[\"message\"]")]);
    if let Some(o) = offset {
        req = req.query(&[("offset", o.to_string())]);
    }
    let v: Value =
        req.send().and_then(|r| r.json()).map_err(|e| KratosError::Backend(format!("Telegram poll failed: {}", e.without_url())))?;
    if v["ok"].as_bool() != Some(true) {
        return Err(KratosError::Backend(format!("Telegram poll rejected: {}", v["description"].as_str().unwrap_or("unknown error"))));
    }
    let updates: Vec<Value> = v["result"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|u| {
                    let m = &u["message"];
                    json!({
                        "update_id": u["update_id"],
                        "date": m["date"],
                        "chat_id": m["chat"]["id"].to_string().trim_matches('"'),
                        "user_id": m["from"]["id"].to_string().trim_matches('"'),
                        "username": m["from"]["username"],
                        "text": m["text"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({"updates": updates}))
}

pub fn whatsapp_send(bridge_url: &str, api_key: &str, to: &str, text: &str) -> Result<Value> {
    if bridge_url.trim().is_empty() {
        return Err(KratosError::NotConfigured("set [alerts].whatsapp_bridge_url to your WhatsApp Web bridge endpoint".into()));
    }
    crate::host::validate_url(bridge_url)?;
    let http = client(Duration::from_secs(15))?;
    let mut req = http.post(bridge_url).json(&json!({"to": to, "message": truncate(text, 3000)}));
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let status = req.send().map_err(|e| KratosError::Backend(format!("WhatsApp bridge send failed: {e}")))?;
    let code = status.status().as_u16();
    if !(200..300).contains(&code) {
        return Err(KratosError::Backend(format!("WhatsApp bridge returned HTTP {code}")));
    }
    Ok(json!({"sent": true, "status": code}))
}

pub fn home_assistant_scene(base_url: &str, token: &str, entity_id: &str) -> Result<Value> {
    if token.is_empty() {
        return Err(KratosError::NotConfigured(
            "set HOME_ASSISTANT_TOKEN or save Kratos:home-assistant in Windows Credential Manager".into(),
        ));
    }
    crate::host::validate_url(base_url)?;
    let url = format!("{}/api/services/scene/turn_on", base_url.trim_end_matches('/'));
    let http = client(Duration::from_secs(12))?;
    let response = http
        .post(&url)
        .bearer_auth(token)
        .json(&json!({"entity_id": entity_id}))
        .send()
        .map_err(|e| KratosError::Backend(format!("Home Assistant request failed: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(KratosError::Backend(format!("Home Assistant returned HTTP {}", status.as_u16())));
    }
    Ok(json!({"activated": entity_id, "status": status.as_u16()}))
}

pub fn transcribe(file: &std::path::Path, url: &str, model: &str, api_key: &str) -> Result<Value> {
    crate::host::validate_url(url)?;
    let bytes = std::fs::read(file).map_err(|e| KratosError::Denied(format!("cannot read audio file: {e}")))?;
    if bytes.len() > 200 * 1024 * 1024 {
        return Err(KratosError::Denied("audio exceeds 200 MB safety limit".into()));
    }
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "audio.wav".into());
    let part = reqwest::blocking::multipart::Part::bytes(bytes)
        .file_name(name)
        .mime_str("application/octet-stream")
        .map_err(|e| KratosError::Other(e.to_string()))?;
    let form = reqwest::blocking::multipart::Form::new().text("model", model.to_string()).part("file", part);
    let http = client(Duration::from_secs(120))?;
    let mut req = http.post(url).multipart(form);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let v: Value = req
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| KratosError::Backend(format!("transcription failed: {e}")))?;
    Ok(json!({"text": v["text"], "raw": v}))
}

// ---------------------------------------------------------------------------
// Chromium DevTools Protocol (debug browser only)
// ---------------------------------------------------------------------------

pub fn cdp_targets(cdp_url: &str) -> Result<Vec<Value>> {
    crate::host::validate_url(cdp_url)?;
    let http = client(Duration::from_secs(4))?;
    let v: Value = http
        .get(format!("{}/json/list", cdp_url.trim_end_matches('/')))
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| {
            KratosError::NotConfigured(format!(
                "Chromium DevTools endpoint is not reachable at {cdp_url}; launch Chrome/Edge with --remote-debugging-port=9222 ({e})"
            ))
        })?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

/// The whole call gets this long; a page may keep a script waiting for ever.
const CDP_TIMEOUT: Duration = Duration::from_secs(15);
/// How often a silent browser is left to look at the stop fence and the clock.
const CDP_POLL: Duration = Duration::from_millis(200);

fn cdp_connect(ws_url: &str) -> Result<tungstenite::WebSocket<TcpStream>> {
    let failed = |e: String| KratosError::Backend(format!("CDP WebSocket connect failed: {e}"));
    let url = url::Url::parse(ws_url).map_err(|e| failed(e.to_string()))?;
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']).to_string();
    if url.scheme() != "ws" || !matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") {
        return Err(KratosError::Denied("only local ws:// DevTools targets are accepted".into()));
    }
    let mut last = "the address did not resolve".to_string();
    for addr in (host.as_str(), url.port().unwrap_or(80)).to_socket_addrs().map_err(|e| failed(e.to_string()))? {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(4)) {
            Ok(stream) => {
                let ready = stream.set_read_timeout(Some(Duration::from_secs(4))).and_then(|()| stream.set_nodelay(true));
                ready.map_err(|e| failed(e.to_string()))?;
                let (socket, _) = tungstenite::client::client(ws_url, stream).map_err(|e| failed(e.to_string()))?;
                socket.get_ref().set_read_timeout(Some(CDP_POLL)).map_err(|e| failed(e.to_string()))?;
                return Ok(socket);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(failed(last))
}

/// One DevTools command to the open page. "Stop" ends the wait at once. A box
/// the page opens meanwhile would hold it for ever: a plain message is closed, a
/// question is answered No for the owner and reported as an error.
pub fn cdp_call(cdp_url: &str, method: &str, params: Value) -> Result<Value> {
    use tungstenite::{Error, Message};
    kratos_core::fence::check()?;
    let targets = cdp_targets(cdp_url)?;
    let target = targets
        .iter()
        .find(|t| t["type"].as_str() == Some("page") && t["webSocketDebuggerUrl"].is_string())
        .or_else(|| targets.iter().find(|t| t["webSocketDebuggerUrl"].is_string()))
        .ok_or_else(|| KratosError::Denied("no debuggable Chromium page target found".into()))?;
    let mut socket = cdp_connect(target["webSocketDebuggerUrl"].as_str().unwrap_or(""))?;
    let send = |socket: &mut tungstenite::WebSocket<TcpStream>, request: Value| {
        socket.send(Message::Text(request.to_string().into())).map_err(|e| KratosError::Backend(format!("CDP send failed: {e}")))
    };
    send(&mut socket, json!({"id": 1, "method": "Page.enable", "params": {}}))?;
    send(&mut socket, json!({"id": 2, "method": method, "params": params}))?;
    let deadline = Instant::now() + CDP_TIMEOUT;
    let mut asked: Option<String> = None;
    loop {
        kratos_core::fence::check()?;
        if Instant::now() >= deadline {
            return Err(KratosError::Backend("the page did not answer within 15 seconds; it may be busy or showing a box".into()));
        }
        let text = match socket.read() {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => return Err(KratosError::Backend("the browser closed the page's DevTools link".into())),
            Ok(_) => continue,
            Err(Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(e) => return Err(KratosError::Backend(format!("CDP read failed: {e}"))),
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if v["method"].as_str() == Some("Page.javascriptDialogOpening") {
            let kind = v["params"]["type"].as_str().unwrap_or("");
            if kind != "alert" {
                let message = v["params"]["message"].as_str().filter(|m| !m.trim().is_empty()).unwrap_or("Leave this page?");
                asked.get_or_insert_with(|| kratos_core::safety::display_for_confirmation(message, 160));
            }
            send(&mut socket, json!({"id": 3, "method": "Page.handleJavaScriptDialog", "params": {"accept": kind == "alert"}}))?;
        } else if v["id"].as_i64() == Some(2) {
            if let Some(question) = asked {
                return Err(KratosError::Denied(format!(
                    "the page asked \"{question}\" and I answered No, so nothing was confirmed; that answer is yours to give in the browser"
                )));
            }
            if let Some(err) = v.get("error") {
                return Err(KratosError::Backend(format!("CDP error: {err}")));
            }
            return Ok(v["result"].clone());
        }
    }
}

/// Open `url` in the autopilot tab and wait until the page is there, so the
/// next step meets it. `loaded` is false when it still loads after the wait.
pub fn browser_navigate(cdp_url: &str, url: &str) -> Result<Value> {
    crate::host::validate_url(url)?;
    let mut v = cdp_call(cdp_url, "Page.navigate", json!({"url": url}))?;
    if let Some(why) = v["errorText"].as_str().filter(|e| !e.is_empty()) {
        return Err(KratosError::Backend(format!("{url} did not open: {why}")));
    }
    let deadline = Instant::now() + CDP_TIMEOUT;
    let mut loaded = false;
    while !loaded && Instant::now() < deadline {
        kratos_core::fence::check()?;
        // while pages change places a script may find none to run in
        if let Ok(page) = browser_eval(cdp_url, "({ state: document.readyState, url: location.href })") {
            loaded = page["value"]["state"].as_str() == Some("complete");
            v["url"] = page["value"]["url"].clone();
        }
        if !loaded {
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    v["loaded"] = json!(loaded);
    Ok(v)
}

pub fn browser_eval(cdp_url: &str, expression: &str) -> Result<Value> {
    if expression.len() > 16_384 {
        return Err(KratosError::Denied("script expression exceeds 16 KB".into()));
    }
    let result = cdp_call(cdp_url, "Runtime.evaluate", json!({"expression": expression, "returnByValue": true, "awaitPromise": true}))?;
    if let Some(ex) = result.pointer("/exceptionDetails") {
        return Err(KratosError::Backend(format!("page script threw: {}", truncate(&ex.to_string(), 300))));
    }
    Ok(json!({"value": result.pointer("/result/value").cloned().unwrap_or(Value::Null), "type": result.pointer("/result/type")}))
}

/// What an element says about itself, as [`WebElement`]: every name it has, the
/// control a click on it really presses, and where that leads.
const DESCRIBE_JS: &str = r#"const describe = (el) => {
const press = el.closest('button,a[href],input,summary,label,[role=button],[role=link],[role=menuitem]') || el;
const real = (press.tagName === 'LABEL' && press.control) || press;
const parts = [...new Set([el, press, real])];
const names = new Set();
const add = (t) => { const s = String(t || '').replace(/\s+/g, ' ').trim().slice(0, 400); if (s && names.size < 12) names.add(s); };
const form = real.form || null;
const submits = !!form && (real.type === 'submit' || real.type === 'image');
for (const e of parts) {
  add(e.innerText);
  if (e.tagName === 'INPUT' && /^(submit|button|reset|image)$/.test(e.type)) add(e.value || e.type);
  for (const a of ['aria-label', 'title', 'alt']) add(e.getAttribute(a));
  for (const id of (e.getAttribute('aria-labelledby') || '').split(/\s+/)) if (id) add((document.getElementById(id) || {}).innerText);
  for (const i of e.querySelectorAll('img[alt], svg title')) add(i.getAttribute('alt') || i.textContent);
}
if (!names.size) for (const e of parts) for (const a of ['id', 'name', 'class']) add(e.getAttribute(a));
const to = submits ? (real.getAttribute('formaction') || form.getAttribute('action')) : real.getAttribute('href');
let target = '';
try { target = to ? new URL(to, document.baseURI).href : ''; } catch (e) { target = String(to); }
const page = (u) => String(u).split('#')[0];
const link = real.tagName === 'A' && /^https?:/.test(target) && page(target) !== page(location.href)
  && !real.hasAttribute('onclick') && !real.dataset.method && !real.getAttribute('role');
return { url: location.href.slice(0, 2000), labels: [...names], submits, target: target.slice(0, 2000), link };
};"#;

/// Read the element a click on `selector` would press. `None`: nothing matches.
pub fn browser_describe(cdp_url: &str, selector: &str) -> Result<Option<WebElement>> {
    let sel = js(selector)?;
    let v = browser_eval(
        cdp_url,
        &format!("(() => {{ {DESCRIBE_JS} const el = document.querySelector({sel}); return el ? describe(el) : null; }})()"),
    )?;
    if v["value"].is_null() {
        return Ok(None);
    }
    serde_json::from_value(v["value"].clone()).map(Some).map_err(|e| KratosError::Backend(format!("the page gave no readable answer: {e}")))
}

/// Click the element, but only while it still is the one that was judged.
/// Answers `clicked`, `changed` or `not-found`.
pub fn browser_click(cdp_url: &str, selector: &str, judged: &WebElement) -> Result<Value> {
    let (sel, want) = (js(selector)?, js(judged)?);
    let expr = format!(
        "(() => {{ {DESCRIBE_JS} const el = document.querySelector({sel}); if (!el) return 'not-found'; \
const now = describe(el), want = {want}; \
if (now.url !== want.url || now.submits !== want.submits || now.target !== want.target || now.link !== want.link || JSON.stringify(now.labels) !== JSON.stringify(want.labels)) return 'changed'; \
el.scrollIntoView({{block:'center'}}); el.click(); return 'clicked'; }})()"
    );
    browser_eval(cdp_url, &expr)
}

/// Fill a field the way its page notices, then read it back. `value.status` is
/// `typed`, `not-kept` (with `reads`), `not-editable` or `not-found`.
pub fn browser_type(cdp_url: &str, selector: &str, text: &str) -> Result<Value> {
    let expr = format!("(async () => {{ const sel = {}, text = {}; {TYPE_JS} }})()", js(selector)?, js(text)?);
    browser_eval(cdp_url, &expr)
}

/// Pages that track their inputs only see the prototype's own setter; rich
/// editors have no value and take an editing command.
const TYPE_JS: &str = r#"const el = document.querySelector(sel);
if (!el) return { status: 'not-found' };
const proto = { INPUT: HTMLInputElement, TEXTAREA: HTMLTextAreaElement, SELECT: HTMLSelectElement }[el.tagName];
const button = el.tagName === 'INPUT' && /^(button|submit|reset|image|checkbox|radio|file|hidden)$/.test(el.type);
if (button || el.disabled || el.readOnly || (!proto && !el.isContentEditable)) return { status: 'not-editable' };
el.scrollIntoView({ block: 'center' });
el.focus();
if (proto) {
  Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(el, text);
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
} else {
  getSelection().selectAllChildren(el);
  document.execCommand(text ? 'insertText' : 'delete', false, text);
}
await new Promise((done) => setTimeout(done, 80));
const plain = (s) => String(s || '').replace(/\s+/g, ' ').trim();
const letters = (s) => plain(s).replace(/[^\p{L}\p{N}]/gu, '');
const got = proto ? el.value : el.innerText;
const kept = plain(got) === plain(text) || (letters(text) !== '' && letters(got) === letters(text));
return { status: kept ? 'typed' : 'not-kept', reads: el.type === 'password' ? null : plain(got).slice(0, 200) };"#;

/// `value` as a JavaScript literal.
fn js<T: serde::Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| KratosError::Other(e.to_string()))
}

/// Best-effort form payload sender for a local mock HTTP server in tests.
pub fn post_json(url: &str, body: &Value) -> Result<Value> {
    crate::host::validate_url(url)?;
    let http = client(Duration::from_secs(8))?;
    let resp = http.post(url).json(body).send().map_err(|e| KratosError::Backend(e.to_string()))?;
    Ok(json!({"status": resp.status().as_u16()}))
}

#[allow(dead_code)]
fn read_all(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut s = String::new();
    stream.read_to_string(&mut s)?;
    Ok(s)
}

#[allow(dead_code)]
fn write_all(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    stream.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_looked_up_until_a_place_is_given() {
        let mut w = kratos_core::config::WeatherConfig::default();
        assert!(!weather_place_known(&w), "a new PC has no place");
        let err = weather(w.latitude, w.longitude, &w.place).unwrap_err().to_string();
        assert!(err.contains("which city"), "{err}");
        w.place = "auto".into();
        assert!(weather_place_known(&w));
        let source = include_str!("network.rs");
        assert!(!source.contains(&format!("{}//ip-api", "http:")), "no lookup over plain HTTP");
    }

    #[test]
    fn parses_ddg_redirect_and_strips_markup() {
        let html = r#"<a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Frust%3Fa%3D1&amp;rut=abc">Rust <b>lang</b></a><a class="result__snippet">Fast &amp; safe systems</a>"#;
        let out = parse_ddg(html, 5);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["url"], "https://example.com/rust?a=1");
        assert_eq!(out[0]["title"], "Rust lang");
        assert!(out[0]["snippet"].as_str().unwrap().contains("Fast & safe"));
    }

    #[test]
    fn host_port_parser_handles_ipv6() {
        assert_eq!(split_host_port("0.0.0.0:135"), ("0.0.0.0".into(), 135));
        assert_eq!(split_host_port("[::]:445"), ("[::]".into(), 445));
    }

    #[test]
    fn empty_search_is_rejected_before_network() {
        assert!(web_search("  ", None, None, 5).is_err());
    }

    #[test]
    fn lan_scan_finds_a_local_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                drop(stream);
            }
        });
        let out = scan_lan(Some("127.0.0"), &[port], 120, 2).unwrap();
        assert_eq!(out["host_count"], 1);
        assert_eq!(out["hosts"][0]["ip"], "127.0.0.1");
    }

    #[test]
    fn listeners_are_found_on_a_localised_windows_and_over_ipv6() {
        let text = "\nAktive Verbindungen\n\n  Proto  Lokale Adresse  Remoteadresse  Status  PID\n  TCP    0.0.0.0:135    0.0.0.0:0    ABH\u{d6}REN    1234\n  TCP    [::]:445    [::]:0    ABH\u{d6}REN    4\n  TCP    10.0.0.5:50000    1.2.3.4:443    HERGESTELLT    77\n  UDP    0.0.0.0:53    *:*    9\n";
        let rows = parse_netstat(text);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!((rows[0]["port"].as_u64(), rows[0]["pid"].as_u64()), (Some(135), Some(1234)));
        assert_eq!(rows[1]["proto"], "tcp6");
    }

    #[test]
    fn silent_devices_count_through_the_neighbour_table() {
        let text = "Interface: 192.168.1.5 --- 0x7\n  Internet Address      Physical Address      Type\n  192.168.1.1           aa-bb-cc-00-11-22     dynamic\n  192.168.1.40          a2-00-00-00-00-01     dynamic\n  192.168.1.255         ff-ff-ff-ff-ff-ff     static\n  224.0.0.22            01-00-5e-00-00-16     static\n  10.0.0.9              aa-bb-cc-00-11-33     dynamic\n";
        let seen = parse_neighbours(text);
        assert_eq!(seen.len(), 3, "{seen:?}");
        let probed = vec![json!({"ip": "192.168.1.1", "open_ports": [80]}), json!({"ip": "192.168.1.9", "open_ports": []})];
        let all = merge_neighbours(probed, &seen, Ipv4Addr::new(192, 168, 1, 0));
        let ips: Vec<&str> = all.iter().filter_map(|h| h["ip"].as_str()).collect();
        assert_eq!(ips, ["192.168.1.1", "192.168.1.9", "192.168.1.40"]);
        assert_eq!(all[0]["mac"], "aa:bb:cc:00:11:22");
        assert_eq!(parse_neighbours("? (192.168.1.7) at aa:bb:cc:00:11:44 [ether] on eth0").len(), 1);
    }
}

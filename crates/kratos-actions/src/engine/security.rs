//! Network & security capabilities, including the camera-based ones
//! (gesture control, sentry, biometric frame signatures).

use super::{outcome, unknown_op, Args, CapabilityEngine};
use crate::host::{run_program, truncate, CameraFrame};
use crate::network;
use kratos_core::{CapabilityOutcome, FeedKind, KratosError, MediaAction, Result, ToastLevel};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

pub fn network_auditor(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("audit").as_str() {
        "audit" | "ports" => {
            let mut v = network::network_audit(a.str("url").as_deref())?;
            // Attach process names to listening PIDs.
            if let Some(rows) = v["listening"].as_array_mut() {
                let mut tel = e.telemetry.lock().map_err(|_| KratosError::Other("telemetry lock poisoned".into()))?;
                for r in rows.iter_mut() {
                    if let Some(pid) = r["pid"].as_u64().filter(|p| *p > 0) {
                        if let Some(name) = tel.process_name(pid as u32) {
                            r["process"] = json!(name);
                        }
                    }
                }
            }
            let ports: Vec<String> = v["listening"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .take(12)
                        .map(|x| {
                            format!(
                                "{}{}",
                                x["port"],
                                x.get("process").and_then(Value::as_str).map(|p| format!(" ({p})")).unwrap_or_default()
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut summary = format!("{} listening TCP socket(s): {}.", v["listening_count"], ports.join(", "));
            if let Some(check) = v.get("https_check") {
                summary.push_str(&format!(
                    " {} → {}",
                    check["url"].as_str().unwrap_or(""),
                    if check["ok"] == json!(true) {
                        format!("HTTP {} in {:.0} ms", check["status"], check["elapsed_ms"].as_f64().unwrap_or(0.0))
                    } else {
                        "unreachable".into()
                    }
                ));
            }
            outcome(summary, v)
        }
        "check" => {
            let host = a.req("host")?;
            let port = a.u64("port").ok_or_else(|| KratosError::Denied("`port` is required".into()))? as u16;
            let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), port))
                .map_err(|err| KratosError::Denied(format!("cannot resolve {host}: {err}")))?
                .next()
                .ok_or_else(|| KratosError::Denied("no address".into()))?;
            let started = Instant::now();
            let open = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3)).is_ok();
            outcome(
                format!(
                    "{host}:{port} is {} ({:.0} ms).",
                    if open { "open" } else { "closed or filtered" },
                    started.elapsed().as_secs_f32() * 1000.0
                ),
                json!({ "host": host, "port": port, "open": open }),
            )
        }
        other => Err(unknown_op("network_auditor", other, "audit | check")),
    }
}

/// "192.168.1.20 [80,443]", or its hardware address when no port answered.
fn describe_host(h: &Value) -> String {
    let ports = h["open_ports"].as_array().map(|p| p.iter().map(|q| q.to_string()).collect::<Vec<_>>().join(",")).unwrap_or_default();
    let tag = match (ports.is_empty(), h["mac"].as_str()) {
        (false, _) => format!(" [{ports}]"),
        (true, Some(mac)) => format!(" ({mac})"),
        (true, None) => String::new(),
    };
    format!("{}{tag}", h["ip"].as_str().unwrap_or(""))
}

pub fn network_scanner(_e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("scan").as_str() {
        "scan" => {
            let ports: Vec<u16> =
                a.0.get("ports")
                    .and_then(Value::as_array)
                    .map(|p| p.iter().filter_map(|x| x.as_u64().map(|v| v as u16)).collect())
                    .unwrap_or_default();
            let v = network::scan_lan(a.str("subnet").as_deref(), &ports, a.u64("timeout_ms").unwrap_or(180), 254)?;
            let hosts: Vec<String> = v["hosts"].as_array().into_iter().flatten().take(10).map(describe_host).collect();
            let more = v["host_count"].as_u64().unwrap_or(0).saturating_sub(10);
            let rest = if more > 0 { format!("; and {more} more") } else { String::new() };
            outcome(
                format!(
                    "{} device(s) seen on {}: {}{rest}. A device that is asleep or hides itself can be missing.",
                    v["host_count"],
                    v["subnet"].as_str().unwrap_or("?"),
                    hosts.join("; ")
                ),
                v,
            )
        }
        "arp" => {
            let rows = network::neighbours();
            let shown: Vec<String> = rows.iter().take(10).map(|(ip, mac)| format!("{ip} ({mac})")).collect();
            outcome(
                format!("{} device(s) this PC talked to recently: {}.", rows.len(), shown.join(", ")),
                json!(rows.iter().map(|(ip, mac)| json!({ "ip": ip.to_string(), "mac": mac })).collect::<Vec<_>>()),
            )
        }
        other => Err(unknown_op("network_scanner", other, "scan | arp")),
    }
}

pub fn airspace(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("scan").as_str() {
        "scan" => {
            let v = match e.ctx.hooks.system_control("wlan_scan", &Value::Null) {
                Ok(v) => v,
                Err(KratosError::NotConfigured(_)) if !cfg!(windows) => nmcli_scan()?,
                Err(err) => return Err(err),
            };
            let nets = v["networks"].as_array().cloned().unwrap_or_default();
            let top: Vec<String> = nets
                .iter()
                .take(6)
                .map(|n| format!("{} {}%", n["ssid"].as_str().filter(|s| !s.is_empty()).unwrap_or("(hidden)"), n["signal"]))
                .collect();
            outcome(format!("{} Wi-Fi network(s) in range: {}.", nets.len(), top.join(", ")), v)
        }
        other => Err(unknown_op("airspace_sentinel", other, "scan")),
    }
}

/// Linux fallback through NetworkManager.
fn nmcli_scan() -> Result<Value> {
    let out = run_program("nmcli", &["-t", "-f", "SSID,SIGNAL,SECURITY,CHAN", "dev", "wifi", "list"], None, Duration::from_secs(15))
        .map_err(|_| KratosError::NotConfigured("no WLAN backend: needs the Windows WLAN service or NetworkManager".into()))?;
    let networks: Vec<Value> = out
        .lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split(':').collect();
            (parts.len() >= 3).then(|| json!({ "ssid": parts[0], "signal": parts[1].parse::<u32>().unwrap_or(0), "security": parts[2], "channel": parts.get(3).copied().unwrap_or("") }))
        })
        .collect();
    Ok(json!({ "networks": networks, "count": networks.len() }))
}

// ---------------------------------------------------------------------------
// Camera helpers
// ---------------------------------------------------------------------------

/// Fraction of pixels whose luma changed by more than `delta` (0..1).
pub fn motion_ratio(a: &[u8], b: &[u8], delta: u8) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let changed = a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > delta).count();
    changed as f32 / a.len() as f32
}

/// Centroid (0..1, 0..1) and mass (0..1) of the changed pixels.
pub fn motion_centroid(a: &[u8], b: &[u8], width: u32, delta: u8) -> Option<(f32, f32, f32)> {
    if a.len() != b.len() || width == 0 {
        return None;
    }
    let h = (a.len() as u32 / width).max(1);
    let (mut sx, mut sy, mut n) = (0f64, 0f64, 0u64);
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if x.abs_diff(*y) > delta {
            sx += (i as u32 % width) as f64;
            sy += (i as u32 / width) as f64;
            n += 1;
        }
    }
    let mass = n as f32 / a.len() as f32;
    (n > 0).then(|| ((sx / n as f64) as f32 / width as f32, (sy / n as f64) as f32 / h as f32, mass))
}

/// Classify a trajectory of motion centroids into a gesture.
pub fn classify_gesture(track: &[(f32, f32)]) -> &'static str {
    if track.len() < 3 {
        return "none";
    }
    let (x0, y0) = track[0];
    let (x1, y1) = track[track.len() - 1];
    let (dx, dy) = (x1 - x0, y1 - y0);
    // Direction reversals on x signal a wave.
    let mut reversals = 0;
    let mut last_sign = 0i8;
    for w in track.windows(2) {
        let d = w[1].0 - w[0].0;
        if d.abs() < 0.03 {
            continue;
        }
        let s = if d > 0.0 { 1 } else { -1 };
        if last_sign != 0 && s != last_sign {
            reversals += 1;
        }
        last_sign = s;
    }
    if reversals >= 3 {
        return "wave";
    }
    if dx.abs() > 0.22 && dx.abs() > dy.abs() * 1.4 {
        // Webcams are not mirrored: the image moves left when you swipe right.
        return if dx < 0.0 { "swipe_right" } else { "swipe_left" };
    }
    if dy.abs() > 0.22 && dy.abs() > dx.abs() * 1.4 {
        return if dy < 0.0 { "swipe_up" } else { "swipe_down" };
    }
    "none"
}

fn frames(e: &CapabilityEngine, index: u32, count: u32, interval_ms: u64) -> Result<Vec<CameraFrame>> {
    e.ctx.hooks.camera_capture(index, count, interval_ms)
}

pub fn gesture(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("scan").as_str() {
        "scan" => {
            let cfg = &e.ctx.config.gesture;
            let seconds = a.f64("seconds").unwrap_or(3.0).clamp(1.0, 10.0);
            let interval = cfg.frame_interval_ms.clamp(33, 250);
            let count = ((seconds * 1000.0) / interval as f64).ceil() as u32;
            let index = a.u64("camera").map(|c| c as u32).unwrap_or(cfg.camera_index);
            e.ctx.bus.feed(
                FeedKind::Info,
                "Gesture scan",
                format!("Watching camera {index} for {seconds:.0}s — swipe or wave."),
                None,
                None,
            );
            let shots = frames(e, index, count.max(4), interval)?;
            let lumas: Vec<(u32, u32, Vec<u8>)> = shots.iter().map(|f| f.luma(8)).collect();
            let mut track = Vec::new();
            for w in lumas.windows(2) {
                if let Some((cx, cy, mass)) = motion_centroid(&w[0].2, &w[1].2, w[0].0, 28) {
                    if mass > 0.015 {
                        track.push((cx, cy));
                    }
                }
            }
            let g = classify_gesture(&track);
            let apply = a.bool("apply").unwrap_or(true);
            let step = cfg.volume_step.max(1) as u64;
            let mut action_taken = String::from("no action");
            if apply && g != "none" {
                let hooks = &e.ctx.hooks;
                action_taken = match g {
                    "swipe_right" => hooks.media(MediaAction::Next).map(|_| "next track".to_string()),
                    "swipe_left" => hooks.media(MediaAction::Previous).map(|_| "previous track".to_string()),
                    "wave" => hooks.media(MediaAction::PlayPause).map(|_| "play/pause".to_string()),
                    "swipe_up" | "swipe_down" => {
                        let cur = hooks.volume().ok().and_then(|v| v["percent"].as_u64()).unwrap_or(50);
                        let next = if g == "swipe_up" { (cur + step).min(100) } else { cur.saturating_sub(step) };
                        hooks.set_volume(next as u8).map(|_| format!("volume {next}%"))
                    }
                    _ => Ok("no action".into()),
                }
                .unwrap_or_else(|err| format!("action failed: {err}"));
            }
            outcome(
                format!("Gesture: {} ({}). Camera released.", g.replace('_', " "), action_taken),
                json!({ "gesture": g, "frames": shots.len(), "track": track, "action": action_taken }),
            )
        }
        other => Err(unknown_op("gesture_control", other, "scan")),
    }
}

// ---------------------------------------------------------------------------
// Sentry
// ---------------------------------------------------------------------------

/// What the watching thread tells `status`.
#[derive(Default)]
struct SentryState {
    alerts: u64,
    /// Since when the camera delivers nothing, and why.
    blind: Option<(Instant, String)>,
    /// Why the watch is over.
    ended: Option<&'static str>,
    /// Why the last phone alert did not arrive.
    phone_error: Option<String>,
}

pub struct SentryHandle {
    stop: Arc<AtomicBool>,
    until: Instant,
    state: Arc<Mutex<SentryState>>,
}

impl SentryHandle {
    fn read<T>(&self, f: impl FnOnce(&SentryState) -> T) -> T {
        f(&self.state.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

impl Drop for SentryHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Failed looks in a row before the owner is told that nobody is watching, and
/// good ones in a row before it counts as watching again (a loose cable flaps).
const BLIND_AFTER: u32 = 3;

#[derive(Debug, PartialEq)]
enum SentryNews {
    /// The camera delivers nothing: the room is not being watched.
    Blind(String),
    /// Pictures again after this long.
    SeesAgain(Duration),
    /// This share of the picture changed; the index is the frame that shows it.
    Motion(f32, usize),
}

/// Turns camera looks into news. No clock, camera or thread of its own.
struct SentryWatch {
    threshold: f32,
    cooldown: Duration,
    last_alert: Option<Instant>,
    misses: u32,
    blind_since: Option<Instant>,
    /// Good looks since the last failed one, while blind.
    good: u32,
}

impl SentryWatch {
    fn look(&mut self, batch: &Result<Vec<CameraFrame>>, now: Instant) -> Option<SentryNews> {
        let why = match batch {
            Ok(frames) if frames.len() >= 2 => None,
            Ok(_) => Some("the camera returned no pictures".to_string()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = why {
            self.misses += 1;
            self.good = 0;
            if self.misses >= BLIND_AFTER && self.blind_since.is_none() {
                self.blind_since = Some(now);
                return Some(SentryNews::Blind(why));
            }
            return None;
        }
        self.misses = 0;
        if let Some(since) = self.blind_since {
            self.good += 1;
            if self.good >= BLIND_AFTER {
                self.blind_since = None;
                return Some(SentryNews::SeesAgain(now.duration_since(since)));
            }
        }
        if self.last_alert.is_some_and(|t| now.duration_since(t) < self.cooldown) {
            return None;
        }
        let lumas: Vec<_> = batch.iter().flatten().map(|f| f.luma(8)).collect();
        let moved = lumas.windows(2).map(|w| motion_ratio(&w[0].2, &w[1].2, 30)).enumerate().find(|(_, r)| *r >= self.threshold);
        moved.map(|(i, ratio)| {
            self.last_alert = Some(now);
            SentryNews::Motion(ratio, i + 1)
        })
    }
}

/// Everything the watching thread needs.
struct SentryPost {
    hooks: Arc<dyn crate::host::PlatformHooks>,
    gate: Arc<kratos_core::SafetyGate>,
    bus: kratos_core::EventBus,
    memory: Arc<kratos_memory::Cerebro>,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<SentryState>>,
    until: Instant,
    camera: u32,
    captures: std::path::PathBuf,
    telegram: Option<(String, String)>,
}

impl SentryPost {
    /// Why the watch must end now.
    fn over(&self) -> Option<&'static str> {
        if self.gate.mode() == kratos_core::SafetyMode::Stopped {
            Some("the hard stop switched it off")
        } else if self.stop.load(Ordering::SeqCst) {
            Some("it was disarmed")
        } else if Instant::now() >= self.until {
            Some("its time was up")
        } else {
            None
        }
    }

    fn note(&self, change: impl FnOnce(&mut SentryState)) {
        change(&mut self.state.lock().unwrap_or_else(|p| p.into_inner()));
    }

    fn run(self, mut watch: SentryWatch, retry: Duration) {
        let why = loop {
            if let Some(why) = self.over() {
                break why;
            }
            let batch = self.hooks.camera_capture(self.camera, 4, 400);
            if let Some(why) = self.over() {
                break why;
            }
            if let Some(news) = watch.look(&batch, Instant::now()) {
                self.report(news, batch.as_deref().unwrap_or_default());
            }
            let pause = Instant::now() + if batch.is_err() { retry } else { Duration::from_millis(600) };
            while Instant::now() < pause && self.over().is_none() {
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        self.note(|s| s.ended = Some(why));
        self.bus.feed(FeedKind::Info, "Sentry", format!("Sentry is off: {why}. The camera is released."), None, None);
    }

    fn report(&self, news: SentryNews, frames: &[CameraFrame]) {
        let clock = chrono::Local::now().format("%H:%M");
        match news {
            SentryNews::Blind(why) => {
                self.note(|s| s.blind = Some((Instant::now(), why.clone())));
                self.alert(&format!("Sentry is blind since {clock}: {why}. Nobody is watching the room."), None, None);
            }
            SentryNews::SeesAgain(gap) => {
                self.note(|s| s.blind = None);
                let gap = crate::timeparse::format_duration(Duration::from_secs(gap.as_secs().max(1)));
                self.alert(&format!("Sentry sees again. The room was not watched for {gap}."), None, None);
            }
            SentryNews::Motion(ratio, index) => {
                self.note(|s| s.alerts += 1);
                let png = frames.get(index).and_then(|f| f.to_png().ok());
                let path = self.captures.join(format!("sentry-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S")));
                let saved = png.as_ref().is_some_and(|p| std::fs::write(&path, p).is_ok());
                let where_to = if saved { format!("Picture: {}", path.display()) } else { "The picture could not be saved.".into() };
                let text = format!("Sentry: movement at {clock}, {:.0}% of the picture changed.", ratio * 100.0);
                self.alert(&text, Some(&where_to), png);
            }
        }
    }

    /// Tell the owner here and, when set up, on the phone. A path on this PC
    /// is useless on a phone, so the picture itself goes there.
    fn alert(&self, text: &str, only_here: Option<&str>, png: Option<Vec<u8>>) {
        let here = only_here.map_or_else(|| text.to_string(), |more| format!("{text} {more}"));
        self.bus.toast(ToastLevel::Critical, here.clone());
        self.bus.emit(kratos_core::KratosEvent::Attention { text: here.clone() });
        self.bus.feed(FeedKind::Safety, "Sentry alert", here.clone(), Some(false), None);
        let _ = self.memory.remember(&here, "security", "sentry", 0.6);
        let Some((token, chat)) = &self.telegram else { return };
        let with_picture = png.map(|p| network::telegram_photo(token, chat, text, p));
        let sent = match with_picture {
            Some(Ok(v)) => Ok(v),
            _ => network::telegram_send(token, chat, text),
        };
        let error = sent.err().map(|e| e.to_string());
        if let Some(e) = &error {
            self.bus.feed(FeedKind::Error, "Sentry", format!("The phone alert did not arrive: {e}"), Some(false), None);
        }
        self.note(|s| s.phone_error = error);
    }
}

pub fn sentry(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let cfg = e.ctx.config.sentry.clone();
    match a.op("status").as_str() {
        "arm" | "start" => {
            let minutes = a.f64("minutes").unwrap_or(30.0).clamp(1.0, 720.0);
            let threshold = a.f64("threshold").map(|t| t as f32).unwrap_or(cfg.motion_threshold).clamp(0.005, 0.9);
            let index = a.u64("camera").map(|c| c as u32).unwrap_or(cfg.camera_index);
            let telegram = if cfg.alert_on_motion { super::web::alert_creds(e) } else { None };
            let alerts_go = match (&telegram, cfg.alert_on_motion) {
                (Some(_), _) => "Alerts show here and go to your Telegram with the picture.",
                (None, true) => "Alerts show only on this PC: Telegram is not set up.",
                (None, false) => "Alerts show only on this PC: phone alerts are off ([sentry] alert_on_motion).",
            };
            let on_phone = telegram.is_some();
            // `[sentry] enabled` is the standing permission; without it every arming asks.
            if !cfg.enabled {
                if let Some(p) = e.confirm_always(
                    confirmed,
                    "sentry_protocol",
                    a.0,
                    format!("Watch the room with camera {index} for {minutes:.0} minutes"),
                    format!("The camera stays on and pictures of movement are saved. {alerts_go}"),
                ) {
                    return Ok(p);
                }
            }
            // Prove the camera works before arming.
            if frames(e, index, 2, 200)?.len() < 2 {
                return Err(KratosError::Backend("the camera returned no pictures; the sentry is not armed".into()));
            }
            let until = Instant::now() + Duration::from_secs_f64(minutes * 60.0);
            let handle = SentryHandle { stop: Arc::default(), until, state: Arc::default() };
            let post = SentryPost {
                hooks: e.ctx.hooks.clone(),
                gate: e.ctx.gate.clone(),
                bus: e.ctx.bus.clone(),
                memory: e.ctx.memory.clone(),
                stop: handle.stop.clone(),
                state: handle.state.clone(),
                until,
                camera: index,
                captures: e.subdir("captures")?,
                telegram,
            };
            let cooldown = Duration::from_secs(cfg.cooldown_secs.max(5));
            let watch = SentryWatch { threshold, cooldown, last_alert: None, misses: 0, blind_since: None, good: 0 };
            std::thread::Builder::new()
                .name("kratos-sentry".into())
                .spawn(move || post.run(watch, Duration::from_secs(2)))
                .map_err(|err| KratosError::Backend(format!("cannot start sentry thread: {err}")))?;
            *e.sentry.lock().map_err(|_| KratosError::Other("sentry lock poisoned".into()))? = Some(handle);
            outcome(
                format!("Sentry armed for {minutes:.0} minutes on camera {index} (threshold {:.0}%). {alerts_go}", threshold * 100.0),
                json!({ "minutes": minutes, "threshold": threshold, "phone_alerts": on_phone }),
            )
        }
        "disarm" | "stop" => {
            let handle = e.sentry.lock().map_err(|_| KratosError::Other("sentry lock poisoned".into()))?.take();
            let had = handle.is_some_and(|h| h.read(|s| s.ended.is_none()));
            outcome(
                if had { "Sentry disarmed; the camera closes within two seconds." } else { "Sentry was not armed." },
                json!({ "disarmed": had }),
            )
        }
        "status" => {
            let guard = e.sentry.lock().map_err(|_| KratosError::Other("sentry lock poisoned".into()))?;
            let Some(h) = guard.as_ref() else {
                return outcome("Sentry is not armed.", json!({ "armed": false }));
            };
            let left = h.until.saturating_duration_since(Instant::now()).as_secs() / 60;
            h.read(|s| {
                let phone = s.phone_error.as_ref().map(|e| format!(" The last phone alert did not arrive: {e}.")).unwrap_or_default();
                let data = json!({
                    "armed": s.ended.is_none(),
                    "watching": s.ended.is_none() && s.blind.is_none(),
                    "alerts": s.alerts,
                    "ended": s.ended,
                    "blind": s.blind.as_ref().map(|(_, why)| why),
                    "phone_error": s.phone_error,
                });
                let summary = match (s.ended, &s.blind) {
                    (Some(why), _) => format!("Sentry is not armed: {why}. {} alert(s) in that watch.{phone}", s.alerts),
                    (None, Some((since, why))) => format!(
                        "Sentry is armed but blind for {}: {why}. Nobody is watching the room.{phone}",
                        crate::timeparse::format_duration(Duration::from_secs(since.elapsed().as_secs().max(1)))
                    ),
                    (None, None) => format!("Sentry armed and watching, {left} min left, {} alert(s) so far.{phone}", s.alerts),
                };
                outcome(summary, data)
            })
        }
        "check" => {
            let index = a.u64("camera").map(|c| c as u32).unwrap_or(cfg.camera_index);
            let shots = frames(e, index, 4, 300)?;
            let l: Vec<_> = shots.iter().map(|f| f.luma(8)).collect();
            let ratio = l.windows(2).map(|w| motion_ratio(&w[0].2, &w[1].2, 30)).fold(0.0f32, f32::max);
            outcome(
                format!(
                    "Motion check: {:.1}% of the frame changed ({}).",
                    ratio * 100.0,
                    if ratio >= cfg.motion_threshold { "movement" } else { "still" }
                ),
                json!({ "ratio": ratio }),
            )
        }
        other => Err(unknown_op("sentry_protocol", other, "arm | disarm | status | check")),
    }
}

// ---------------------------------------------------------------------------
// Biometric frame signatures
// ---------------------------------------------------------------------------

/// A lighting-normalised 16x16 luma signature of the frame centre.
pub fn frame_signature(f: &CameraFrame) -> Vec<f32> {
    let (w, h) = (f.width as usize, f.height as usize);
    let (cx0, cy0) = (w / 5, h / 5);
    let (cw, ch) = ((w * 3 / 5).max(16), (h * 3 / 5).max(16));
    let mut v = Vec::with_capacity(256);
    for gy in 0..16 {
        for gx in 0..16 {
            let mut acc = 0u32;
            let mut n = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = (cx0 + (gx * cw + sx * cw / 4) / 16).min(w.saturating_sub(1));
                    let y = (cy0 + (gy * ch + sy * ch / 4) / 16).min(h.saturating_sub(1));
                    let i = (y * w + x) * 3;
                    if i + 2 < f.rgb.len() {
                        acc += (f.rgb[i] as u32 * 77 + f.rgb[i + 1] as u32 * 150 + f.rgb[i + 2] as u32 * 29) >> 8;
                        n += 1;
                    }
                }
            }
            v.push(acc as f32 / n.max(1) as f32);
        }
    }
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    let std = (v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / v.len() as f32).sqrt().max(1e-3);
    v.iter().map(|x| (x - mean) / std).collect()
}

pub fn signature_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    (dot / (na * nb).max(1e-6)).clamp(-1.0, 1.0)
}

fn identity_frame(e: &CapabilityEngine, index: u32) -> Result<CameraFrame> {
    // Grab a few frames so auto-exposure settles; keep the last.
    let mut shots = frames(e, index, 6, 120)?;
    shots.pop().ok_or_else(|| KratosError::Backend("camera returned no frames".into()))
}

pub fn biometric(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let index = a.u64("camera").map(|c| c as u32).unwrap_or(e.ctx.config.sentry.camera_index);
    match a.op("capture").as_str() {
        "capture" => {
            let f = identity_frame(e, index)?;
            let path = e.subdir("captures")?.join(format!("identity-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S")));
            std::fs::write(&path, f.to_png()?)?;
            outcome(format!("Identity frame captured ({}x{}) to {}.", f.width, f.height, path.display()), json!({ "path": path }))
        }
        "enroll" => {
            let name = a.str("name").unwrap_or_else(|| "owner".into()).to_lowercase();
            let f = identity_frame(e, index)?;
            let sig = frame_signature(&f);
            e.ctx.memory.kv_set(&format!("biometric:{name}"), &json!(sig)).map_err(|x| KratosError::Other(x.to_string()))?;
            outcome(
                format!("Enrolled a frame signature for {name}. Verification compares your framing and lighting, not a face model."),
                json!({ "name": name }),
            )
        }
        "verify" => {
            let f = identity_frame(e, index)?;
            let sig = frame_signature(&f);
            let keys = e.ctx.memory.kv_keys("biometric:").map_err(|x| KratosError::Other(x.to_string()))?;
            if keys.is_empty() {
                return Err(KratosError::Denied("no enrolled signature; run enroll first".into()));
            }
            let known: Vec<&str> = keys.iter().map(|k| k.trim_start_matches("biometric:")).collect();
            let wanted = a.str("name").map(|n| n.to_lowercase());
            if let Some(w) = wanted.as_deref().filter(|w| !known.contains(w)) {
                return Err(KratosError::Denied(format!("nothing is enrolled as {w}; enrolled: {}", known.join(", "))));
            }
            let mut best = (String::new(), -1.0f32);
            for name in known.iter().filter(|k| wanted.as_deref().is_none_or(|w| w == **k)) {
                let stored: Vec<f32> = e
                    .ctx
                    .memory
                    .kv_get(&format!("biometric:{name}"))
                    .ok()
                    .flatten()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let s = signature_similarity(&sig, &stored);
                if s > best.1 {
                    best = (name.to_string(), s);
                }
            }
            let alike = best.1 >= 0.82;
            outcome(
                format!(
                    "The camera view {} when {} was enrolled ({:.0}% similar). This compares pictures; it does not recognise a person.",
                    if alike { "looks like it did" } else { "looks different from" },
                    best.0,
                    best.1.max(0.0) * 100.0
                ),
                json!({ "name": best.0, "similarity": best.1, "looks_alike": alike, "identifies_person": false }),
            )
        }
        "describe" | "who" => {
            let f = identity_frame(e, index)?;
            let vision = e.vision.read().ok().and_then(|v| v.clone()).ok_or_else(|| {
                KratosError::NotConfigured(
                    "describing the camera view needs a vision model (Gemini key or a vision model in Ollama)".into(),
                )
            })?;
            let text = crate::brain::describe_image(
                vision.as_ref(),
                f.to_png()?,
                "Who or what is in front of the camera? Describe people (no identification guesses), posture and anything notable.",
            )?;
            outcome(text, json!({ "via": vision.label() }))
        }
        other => Err(unknown_op("biometric_sentinel", other, "capture | enroll | verify | describe")),
    }
}

// ---------------------------------------------------------------------------
// Background watchdog
// ---------------------------------------------------------------------------

pub fn background(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("scan").as_str() {
        "scan" => {
            let (rows, total_mb) = {
                let mut t = e.telemetry.lock().map_err(|_| KratosError::Other("telemetry lock poisoned".into()))?;
                let snap = t.snapshot();
                (t.processes(), snap.memory_total_mb.max(1))
            };
            let mut flagged = Vec::new();
            for r in &rows {
                let mut reasons = Vec::new();
                if r.cpu_percent > 35.0 {
                    reasons.push(format!("{:.0}% CPU", r.cpu_percent));
                }
                if r.memory_mb * 100 / total_mb > 20 {
                    reasons.push(format!("{} MB RAM", r.memory_mb));
                }
                if let Some(exe) = &r.exe {
                    let lower = exe.to_lowercase();
                    if lower.contains("\\temp\\") || lower.contains("/tmp/") || lower.contains("\\downloads\\") {
                        reasons.push("runs from a temp/downloads folder".into());
                    }
                }
                if !reasons.is_empty() {
                    flagged.push(json!({ "pid": r.pid, "name": r.name, "exe": r.exe, "reasons": reasons }));
                }
            }
            let mut counts = std::collections::BTreeMap::<String, u32>::new();
            for r in &rows {
                *counts.entry(r.name.to_lowercase()).or_default() += 1;
            }
            let swarms: Vec<Value> = counts.iter().filter(|(_, n)| **n >= 25).map(|(k, n)| json!({ "name": k, "instances": n })).collect();
            let line: Vec<String> = flagged
                .iter()
                .take(5)
                .map(|f| {
                    format!(
                        "{} ({})",
                        f["name"].as_str().unwrap_or(""),
                        f["reasons"]
                            .as_array()
                            .map(|r| r.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                            .unwrap_or_default()
                    )
                })
                .collect();
            outcome(
                if flagged.is_empty() {
                    format!("All quiet: {} processes, no outliers.", rows.len())
                } else {
                    format!("{} outlier(s): {}.", flagged.len(), line.join("; "))
                },
                json!({ "flagged": flagged, "swarms": swarms, "process_count": rows.len() }),
            )
        }
        other => Err(unknown_op("background_monitor", other, "scan")),
    }
}

/// Periodic watchdog sweep that only reports *new* outliers.
pub(crate) fn watchdog_tick(e: &CapabilityEngine) -> Option<String> {
    let out = background(e, &Args(&json!({"op": "scan"}))).ok()?;
    let flagged = out.data["flagged"].as_array().cloned().unwrap_or_default();
    let mut chronos = e.chronos.lock().ok()?;
    let fresh: Vec<String> = flagged
        .iter()
        .filter_map(|f| {
            let name = f["name"].as_str()?.to_string();
            let seen = chronos.watchdog_seen.get(&name).is_some_and(|t| t.elapsed() < Duration::from_secs(3600));
            if seen {
                None
            } else {
                chronos.watchdog_seen.insert(name.clone(), Instant::now());
                Some(format!(
                    "{name} ({})",
                    f["reasons"].as_array().map(|r| r.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default()
                ))
            }
        })
        .collect();
    if fresh.is_empty() {
        return None;
    }
    let text = format!("Watchdog: {}", truncate(&fresh.join("; "), 300));
    e.ctx.bus.feed(FeedKind::Proactive, "Background watchdog", text.clone(), None, None);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_ratio_and_centroid() {
        let a = vec![0u8; 100];
        let mut b = vec![0u8; 100];
        for v in b.iter_mut().skip(50).take(10) {
            *v = 200;
        }
        assert!((motion_ratio(&a, &b, 30) - 0.10).abs() < 1e-6);
        let (cx, cy, mass) = motion_centroid(&a, &b, 10, 30).unwrap();
        assert!((cy - 0.5).abs() < 0.11, "cy={cy}");
        assert!((cx - 0.45).abs() < 0.1, "cx={cx}");
        assert!((mass - 0.1).abs() < 1e-6);
        assert!(motion_centroid(&a, &a, 10, 30).is_none());
    }

    #[test]
    fn gestures_classify_from_tracks() {
        let left_to_right: Vec<(f32, f32)> = (0..6).map(|i| (0.2 + i as f32 * 0.12, 0.5)).collect();
        assert_eq!(classify_gesture(&left_to_right), "swipe_left");
        let rev: Vec<(f32, f32)> = left_to_right.iter().rev().copied().collect();
        assert_eq!(classify_gesture(&rev), "swipe_right");
        let up: Vec<(f32, f32)> = (0..6).map(|i| (0.5, 0.8 - i as f32 * 0.1)).collect();
        assert_eq!(classify_gesture(&up), "swipe_up");
        let wave = vec![(0.3, 0.5), (0.6, 0.5), (0.3, 0.5), (0.6, 0.5), (0.3, 0.5), (0.6, 0.5)];
        assert_eq!(classify_gesture(&wave), "wave");
        assert_eq!(classify_gesture(&[(0.5, 0.5), (0.51, 0.5), (0.5, 0.51)]), "none");
    }

    #[test]
    fn frame_signatures_are_lighting_invariant() {
        let mk = |gain: f32| {
            let (w, h) = (64u32, 48u32);
            let mut rgb = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let v = (((x * 4 + y * 2) % 200) as f32 * gain).min(255.0) as u8;
                    rgb.extend_from_slice(&[v, v, v]);
                }
            }
            CameraFrame { width: w, height: h, rgb }
        };
        let a = frame_signature(&mk(1.0));
        let b = frame_signature(&mk(1.2));
        assert!(signature_similarity(&a, &b) > 0.95);
        let noise: Vec<f32> = (0..256).map(|i| ((i * 7919) % 31) as f32).collect();
        assert!(signature_similarity(&a, &noise) < 0.6);
    }

    #[test]
    fn camera_capabilities_report_missing_hardware() {
        let (_d, e) = super::super::test_support::engine();
        let out = e.invoke("gesture_control", &json!({"op": "scan"}));
        assert!(!out.ok);
        assert!(out.summary.contains("needs setup"), "{}", out.summary);
        let bg = e.invoke("background_monitor", &json!({}));
        assert!(bg.ok, "{}", bg.summary);
    }

    fn still_frames(count: usize) -> Vec<CameraFrame> {
        (0..count).map(|_| CameraFrame { width: 64, height: 48, rgb: vec![20u8; 64 * 48 * 3] }).collect()
    }

    #[test]
    fn a_dead_camera_is_reported_once_and_so_is_its_return() {
        let mut watch =
            SentryWatch { threshold: 0.05, cooldown: Duration::from_secs(45), last_alert: None, misses: 0, blind_since: None, good: 0 };
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let dead = || Err(KratosError::Backend("camera busy".into()));
        assert_eq!(watch.look(&Ok(still_frames(4)), at(0)), None);
        assert_eq!(watch.look(&dead(), at(1)), None);
        assert_eq!(watch.look(&Ok(Vec::new()), at(2)), None, "no pictures is a miss too");
        assert!(matches!(watch.look(&dead(), at(3)), Some(SentryNews::Blind(why)) if why.contains("camera busy")));
        assert_eq!(watch.look(&dead(), at(5)), None, "said once");
        assert_eq!(watch.look(&Ok(still_frames(4)), at(6)), None);
        assert_eq!(watch.look(&dead(), at(7)), None, "a flapping camera is still blind and stays quiet");
        assert_eq!(watch.look(&Ok(still_frames(4)), at(61)), None);
        assert_eq!(watch.look(&Ok(still_frames(4)), at(62)), None);
        assert_eq!(watch.look(&Ok(still_frames(4)), at(63)), Some(SentryNews::SeesAgain(Duration::from_secs(60))));
        let moving = Ok(super::super::test_support::moving_frames(4));
        assert!(matches!(watch.look(&moving, at(64)), Some(SentryNews::Motion(_, 1))));
        assert_eq!(watch.look(&moving, at(70)), None, "cooldown");
        assert!(matches!(watch.look(&moving, at(120)), Some(SentryNews::Motion(..))));
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn status_says_blind_and_the_hard_stop_ends_the_watch() {
        let (_d, e, hooks) = super::super::test_support::mock_engine_with(|c| c.sentry.enabled = true);
        hooks.set_frames(still_frames(4));
        let armed = e.invoke("sentry_protocol", &json!({"op": "arm"}));
        assert!(armed.ok && armed.summary.contains("only on this PC"), "{}", armed.summary);
        let status = || e.invoke("sentry_protocol", &json!({"op": "status"}));
        assert_eq!(status().data["watching"], true);
        hooks.fail("camera_capture");
        wait_until("the sentry notices the dead camera", || status().data["watching"] == json!(false));
        let blind = status();
        assert!(blind.summary.contains("blind") && blind.data["armed"] == json!(true), "{}", blind.summary);
        let state = e.sentry.lock().unwrap().as_ref().unwrap().state.clone();
        e.ctx.gate.hard_stop();
        wait_until("the hard stop reaches the camera thread", || state.lock().unwrap().ended.is_some());
        let looks = hooks.calls_of("camera_capture").len();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(hooks.calls_of("camera_capture").len(), looks, "the camera stays closed");
        assert!(state.lock().unwrap().ended.unwrap().contains("hard stop"));
    }

    #[test]
    fn arming_without_the_standing_permission_asks_first() {
        let (_d, e, hooks) = super::super::test_support::mock_engine();
        hooks.set_frames(still_frames(4));
        let held = e.invoke("sentry_protocol", &json!({"op": "arm"}));
        assert!(held.needs_confirmation, "{}", held.summary);
        assert!(!hooks.called("camera_capture"), "the camera stays closed until then");
        assert!(e.invoke_confirmed("sentry_protocol", &json!({"op": "arm"})).ok);
        assert!(e.invoke("sentry_protocol", &json!({"op": "disarm"})).summary.contains("disarmed"));
        assert!(e.invoke("sentry_protocol", &json!({"op": "disarm"})).summary.contains("was not armed"));
    }

    #[test]
    fn a_picture_comparison_never_claims_to_know_a_person() {
        let (_d, e, hooks) = super::super::test_support::mock_engine();
        hooks.set_frames(super::super::test_support::moving_frames(1));
        assert!(e.invoke("biometric_sentinel", &json!({"op": "enroll", "name": "Owner"})).ok);
        let same = e.invoke("biometric_sentinel", &json!({"op": "verify", "name": "owner"}));
        assert!(same.ok && same.summary.contains("does not recognise"), "{}", same.summary);
        assert_eq!(same.data["looks_alike"], true);
        assert!(same.data.get("match").is_none());
        let unknown = e.invoke("biometric_sentinel", &json!({"op": "verify", "name": "guest"}));
        assert!(!unknown.ok && unknown.summary.contains("guest"), "{}", unknown.summary);
    }
}

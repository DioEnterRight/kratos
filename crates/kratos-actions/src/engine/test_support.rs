//! Test fixtures: engines over temp folders and a recording mock backend.
//!
//! [`MockHooks`] implements every [`PlatformHooks`] method without touching
//! the real desktop: launches, shell commands and native control ops are
//! recorded (name + arguments) and answered with canned, realistic data, so
//! tests can assert exactly which hook a capability drove.

use super::*;
use crate::host::{CameraFrame, PortableHooks};
use base64::Engine as _;
use kratos_core::{Rect, WindowInfo};
use std::collections::HashSet;

/// Engine over temp folders with an explicit backend.
pub fn engine_with(hooks: Arc<dyn PlatformHooks>) -> (tempfile::TempDir, CapabilityEngine) {
    engine_with_config(hooks, |_| {})
}

/// Engine over temp folders with a backend and a config tweak.
pub fn engine_with_config(hooks: Arc<dyn PlatformHooks>, tweak: impl FnOnce(&mut KratosConfig)) -> (tempfile::TempDir, CapabilityEngine) {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut cfg = KratosConfig::default();
    cfg.prometheus.plugin_dir = Some(dir.path().join("plugins").to_string_lossy().to_string());
    // Nothing listens here: CDP probes fail fast and no browser is launched in tests.
    cfg.browser.cdp_url = "http://127.0.0.1:9".into();
    // Routine and plan stores open this file lazily: keep it in the temp folder.
    cfg.memory.db_path = Some(dir.path().join("cerebro.db").to_string_lossy().to_string());
    tweak(&mut cfg);
    let ctx = EngineContext {
        config: Arc::new(cfg),
        config_path: dir.path().join("kratos.toml"),
        secrets: Secrets::default(),
        hooks,
        memory: Arc::new(Cerebro::open_in_memory().expect("memory")),
        gate: Arc::new(SafetyGate::default()),
        bus: EventBus::sink(),
    };
    let mut engine = CapabilityEngine::new(ctx);
    engine.data_dir = dir.path().join("data");
    engine.connectors.set_custom_dir(super::custom_api::custom_dir(&engine.data_dir));
    let mk = |name: &str| {
        let p = dir.path().join(name);
        let _ = std::fs::create_dir_all(&p);
        p
    };
    engine.paths = EnginePaths { documents: mk("Documents"), temp: vec![mk("tmp")], projects: vec![mk("projects")] };
    (dir, engine)
}

/// Engine on the portable backend (real telemetry and shell, no desktop).
pub fn engine() -> (tempfile::TempDir, CapabilityEngine) {
    engine_with(Arc::new(PortableHooks::default()))
}

/// Engine on the recording mock backend.
pub fn mock_engine() -> (tempfile::TempDir, CapabilityEngine, Arc<MockHooks>) {
    mock_engine_with(|_| {})
}

/// Engine on the recording mock backend with a config tweak.
pub fn mock_engine_with(tweak: impl FnOnce(&mut KratosConfig)) -> (tempfile::TempDir, CapabilityEngine, Arc<MockHooks>) {
    let hooks = Arc::new(MockHooks::default());
    let (dir, engine) = engine_with_config(hooks.clone(), tweak);
    (dir, engine, hooks)
}

/// A tiny valid PNG (2x2) for capture payloads.
pub fn tiny_png() -> Vec<u8> {
    let img = image::RgbImage::from_raw(2, 2, vec![10, 200, 255, 0, 0, 0, 255, 255, 255, 30, 60, 90]).expect("2x2 image");
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).expect("encode png");
    out
}

/// Synthetic camera frames: a bright square moving left to right.
pub fn moving_frames(count: usize) -> Vec<CameraFrame> {
    let (w, h) = (64u32, 48u32);
    (0..count)
        .map(|i| {
            let mut rgb = vec![20u8; (w * h * 3) as usize];
            let x0 = (4 + i * 6).min(w as usize - 12);
            for y in 16..32 {
                for x in x0..x0 + 12 {
                    let p = (y * w as usize + x) * 3;
                    rgb[p..p + 3].copy_from_slice(&[240, 240, 240]);
                }
            }
            CameraFrame { width: w, height: h, rgb }
        })
        .collect()
}

pub struct MockHooks {
    calls: Mutex<Vec<(String, Value)>>,
    pub clipboard: Mutex<String>,
    pub volume: Mutex<(u64, bool)>,
    pub windows: Mutex<Vec<WindowInfo>>,
    pub frames: Mutex<Option<Vec<CameraFrame>>>,
    failing: Mutex<HashSet<String>>,
    unsupported: Mutex<HashSet<String>>,
}

impl Default for MockHooks {
    fn default() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            clipboard: Mutex::new(String::new()),
            volume: Mutex::new((40, false)),
            windows: Mutex::new(vec![
                WindowInfo {
                    title: "main.rs — kratos — Visual Studio Code".into(),
                    app: "Code.exe".into(),
                    rect: Rect { x: 0, y: 0, width: 1280, height: 900 },
                    focused: true,
                },
                WindowInfo {
                    title: "Spotify Premium".into(),
                    app: "Spotify.exe".into(),
                    rect: Rect { x: 1280, y: 0, width: 640, height: 900 },
                    focused: false,
                },
            ]),
            frames: Mutex::new(None),
            failing: Mutex::new(HashSet::new()),
            unsupported: Mutex::new(HashSet::new()),
        }
    }
}

impl MockHooks {
    fn record(&self, op: &str, arg: Value) {
        if let Ok(mut c) = self.calls.lock() {
            c.push((op.to_string(), arg));
        }
    }

    fn check(&self, op: &str) -> Result<()> {
        if self.unsupported.lock().map(|u| u.contains(op)).unwrap_or(false) {
            return Err(KratosError::NotConfigured(format!("mock backend has no `{op}`")));
        }
        if self.failing.lock().map(|f| f.contains(op)).unwrap_or(false) {
            return Err(KratosError::Backend(format!("mock `{op}` failed")));
        }
        Ok(())
    }

    /// Every recorded call as `(op, args)`.
    pub fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn called(&self, op: &str) -> bool {
        self.calls().iter().any(|(o, _)| o == op)
    }

    /// Arguments of every call to `op`.
    pub fn calls_of(&self, op: &str) -> Vec<Value> {
        self.calls().into_iter().filter(|(o, _)| o == op).map(|(_, a)| a).collect()
    }

    pub fn clear(&self) {
        if let Ok(mut c) = self.calls.lock() {
            c.clear();
        }
    }

    /// Make `op` fail with a backend error.
    pub fn fail(&self, op: &str) {
        if let Ok(mut f) = self.failing.lock() {
            f.insert(op.to_string());
        }
    }

    /// Make `op` report `NotConfigured`.
    pub fn unsupport(&self, op: &str) {
        if let Ok(mut u) = self.unsupported.lock() {
            u.insert(op.to_string());
        }
    }

    pub fn set_frames(&self, frames: Vec<CameraFrame>) {
        if let Ok(mut f) = self.frames.lock() {
            *f = Some(frames);
        }
    }
}

fn summary(text: impl Into<String>) -> Value {
    json!({ "summary": text.into() })
}

impl PlatformHooks for MockHooks {
    fn open_target(&self, target: &str, args: &[String]) -> Result<String> {
        self.record("open_target", json!({ "target": target, "args": args }));
        self.check("open_target")?;
        if target.trim().is_empty() {
            return Err(KratosError::Denied("empty launch target".into()));
        }
        Ok(format!("Launched {target}"))
    }

    fn open_url(&self, url: &str) -> Result<String> {
        crate::host::validate_url(url)?;
        self.record("open_url", json!({ "url": url }));
        self.check("open_url")?;
        Ok(format!("Opened {url}"))
    }

    fn run_shell(&self, command: &str, cwd: Option<&str>) -> Result<String> {
        self.run_shell_timeout(command, cwd, Duration::from_secs(25))
    }

    fn run_shell_timeout(&self, command: &str, cwd: Option<&str>, timeout: Duration) -> Result<String> {
        self.record("run_shell", json!({ "command": command, "cwd": cwd, "timeout_secs": timeout.as_secs() }));
        self.check("run_shell")?;
        Ok(format!("mock ran: {command}"))
    }

    fn camera_capture(&self, index: u32, frames: u32, interval_ms: u64) -> Result<Vec<CameraFrame>> {
        self.record("camera_capture", json!({ "index": index, "frames": frames, "interval_ms": interval_ms }));
        self.check("camera_capture")?;
        let stock = self
            .frames
            .lock()
            .ok()
            .and_then(|f| f.clone())
            .ok_or_else(|| KratosError::NotConfigured("no camera on the mock backend".into()))?;
        if stock.is_empty() {
            return Err(KratosError::Backend("camera returned no frames".into()));
        }
        Ok((0..frames.max(1) as usize).map(|i| stock[i % stock.len()].clone()).collect())
    }

    fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
        self.record(op, arg.clone());
        self.check(op)?;
        match op {
            "speak" => Ok(summary(format!("Speaking {} characters", arg["text"].as_str().unwrap_or("").chars().count()))),
            "media" => Ok(summary(format!("Media {}", arg.as_str().unwrap_or("?")))),
            "volume" => {
                let mut v = self.volume.lock().map_err(|_| KratosError::Other("poisoned".into()))?;
                if let Some(set) = arg.get("set").and_then(Value::as_u64) {
                    v.0 = set.min(100);
                    return Ok(summary(format!("Volume {}%", v.0)));
                }
                if let Some(m) = arg.get("mute") {
                    v.1 = m.as_bool().unwrap_or(!v.1);
                    return Ok(summary(if v.1 { "Muted" } else { "Unmuted" }));
                }
                Ok(json!({ "percent": v.0, "muted": v.1 }))
            }
            "power_plan" => {
                Ok(summary(if arg["performance"] == json!(true) { "high performance plan active" } else { "balanced plan active" }))
            }
            "trim_working_set" => Ok(summary("trimmed 12 working sets, 380 MB released")),
            "list_windows" => Ok(serde_json::to_value(self.windows.lock().map(|w| w.clone()).unwrap_or_default())?),
            "window_control" => {
                let title = arg["title"].as_str().unwrap_or("?");
                if arg["operation"] == json!("focus") {
                    // focusing moves the mock foreground to the first exact title match
                    let mut list = self.windows.lock().map_err(|_| KratosError::Other("poisoned".into()))?;
                    if let Some(i) = list.iter().position(|w| w.title == title) {
                        for (j, w) in list.iter_mut().enumerate() {
                            w.focused = j == i;
                        }
                    }
                }
                Ok(summary(format!("{} {title}", arg["operation"].as_str().unwrap_or("?"))))
            }
            "monitors" => Ok(json!([
                { "index": 0, "bounds": { "x": 0, "y": 0, "width": 1920, "height": 1080 }, "work": { "x": 0, "y": 0, "width": 1920, "height": 1040 }, "primary": true, "scale": 1.25 },
                { "index": 1, "bounds": { "x": 1920, "y": 0, "width": 2560, "height": 1440 }, "work": { "x": 1920, "y": 0, "width": 2560, "height": 1400 }, "primary": false, "scale": 1.0 }
            ])),
            "tile_all" => Ok(json!({ "tiled": self.windows.lock().map(|w| w.len()).unwrap_or(0), "monitors": 2 })),
            "act" => Ok(summary(format!("performed {}", arg["type"].as_str().unwrap_or("action")))),
            "pointer_move" => Ok(summary(format!("pointer at {}, {}", arg["x"], arg["y"]))),
            "cursor" => Ok(json!({ "x": 640, "y": 360 })),
            "clipboard" => {
                let mut clip = self.clipboard.lock().map_err(|_| KratosError::Other("poisoned".into()))?;
                match arg["op"].as_str() {
                    Some("set") => {
                        *clip = arg["text"].as_str().unwrap_or("").to_string();
                        Ok(summary("clipboard set"))
                    }
                    _ => Ok(json!({ "text": clip.clone() })),
                }
            }
            "capture_screen" => Ok(
                json!({ "width": 2, "height": 2, "png_base64": base64::engine::general_purpose::STANDARD.encode(tiny_png()), "captured_ms": 4.2, "cursor": [1, 1] }),
            ),
            "ocr" => Ok(
                json!({ "text": "KRATOS online. Build passed.", "lines": [{ "text": "KRATOS online.", "x": 10, "y": 10, "w": 100, "h": 14 }], "language": "en-US", "width": 1920, "height": 1080 }),
            ),
            "now_playing" => Ok(
                json!({ "title": "Back in Black", "artist": "AC/DC", "album": "Back in Black", "app": "Spotify.exe", "status": "playing" }),
            ),
            "battery" => Ok(json!({ "percent": 82, "charging": true, "ac": true })),
            "lock" => Ok(summary("workstation locked")),
            "power_state" => Ok(summary(format!("{} scheduled", arg["state"].as_str().unwrap_or("?")))),
            "wlan_scan" => Ok(json!({ "networks": [
                { "ssid": "Stark-Industries-5G", "signal": 92, "security": "WPA3-Personal", "bssid": "aa:bb:cc:dd:ee:ff", "channel": 36 },
                { "ssid": "", "signal": 40, "security": "Open", "bssid": "11:22:33:44:55:66", "channel": 6 }
            ], "count": 2 })),
            "voices" => Ok(json!(["Microsoft David Desktop", "Microsoft Zira Desktop"])),
            "locale" => Ok(json!("en-IN")),
            _ => Err(KratosError::NotConfigured(format!("mock backend has no `{op}`"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sentry_check_sees_motion_in_moving_frames_and_reports_camera_failures() {
        let (_d, e, hooks) = mock_engine();
        hooks.set_frames(moving_frames(4));
        let moving = e.invoke("sentry_protocol", &json!({"op": "check"}));
        assert!(moving.ok, "{}", moving.summary);
        assert!(moving.summary.contains("movement"), "{}", moving.summary);
        assert_eq!(hooks.calls_of("camera_capture").len(), 1);

        hooks.clear();
        assert!(hooks.calls().is_empty());
        hooks.fail("camera_capture");
        let failed = e.invoke("sentry_protocol", &json!({"op": "check"}));
        assert!(!failed.ok);
        assert!(failed.summary.contains("failed"), "{}", failed.summary);
        assert!(hooks.called("camera_capture"));
    }
}

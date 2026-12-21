//! Platform hooks used by workstation capabilities.
//!
//! Cross-platform logic lives in this crate. The native Windows hooks live in
//! `kratos-app` and implement this trait. Every hardware method routes through
//! [`PlatformHooks::system_control`] by default, so a backend only has to
//! implement that one dispatcher; an op the backend does not support surfaces
//! as an honest `NotConfigured` error naming the missing feature.

use crate::telemetry::Telemetry;
use base64::Engine as _;
use kratos_core::{Action, KratosError, MediaAction, MonitorInfo, Observation, Result, WindowInfo};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProcessRow {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_mb: u64,
    pub exe: Option<String>,
}

/// One camera frame as tightly packed RGB8.
#[derive(Debug, Clone)]
pub struct CameraFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl CameraFrame {
    /// Luma plane downscaled by an integer `factor` (box filter).
    pub fn luma(&self, factor: u32) -> (u32, u32, Vec<u8>) {
        let f = factor.max(1);
        let (w, h) = ((self.width / f).max(1), (self.height / f).max(1));
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0u32;
                let mut n = 0u32;
                for dy in 0..f {
                    for dx in 0..f {
                        let sx = (x * f + dx).min(self.width.saturating_sub(1));
                        let sy = (y * f + dy).min(self.height.saturating_sub(1));
                        let i = ((sy * self.width + sx) * 3) as usize;
                        if i + 2 < self.rgb.len() {
                            let (r, g, b) = (self.rgb[i] as u32, self.rgb[i + 1] as u32, self.rgb[i + 2] as u32);
                            acc += (r * 77 + g * 150 + b * 29) >> 8;
                            n += 1;
                        }
                    }
                }
                out.push((acc / n.max(1)) as u8);
            }
        }
        (w, h, out)
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        let img = image::RgbImage::from_raw(self.width, self.height, self.rgb.clone())
            .ok_or_else(|| KratosError::Backend("camera frame has the wrong buffer size".into()))?;
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| KratosError::Backend(format!("PNG encoding failed: {e}")))?;
        Ok(png)
    }
}

fn summary_of(value: Value) -> String {
    value.get("summary").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| value.to_string())
}

/// Decode a backend JSON reply into its typed form.
fn typed<T: serde::de::DeserializeOwned>(value: Value, what: &str) -> Result<T> {
    serde_json::from_value(value).map_err(|e| KratosError::Backend(format!("bad {what} payload: {e}")))
}

/// Native desktop hooks. Every method has a working default: portable code
/// where it exists, otherwise a route through `system_control`.
pub trait PlatformHooks: Send + Sync {
    fn open_target(&self, target: &str, args: &[String]) -> Result<String> {
        open_detached(target, args)
    }

    fn open_url(&self, url: &str) -> Result<String> {
        validate_url(url)?;
        self.open_target(url, &[])
    }

    fn run_shell(&self, command: &str, cwd: Option<&str>) -> Result<String> {
        run_shell_portable(command, cwd, Duration::from_secs(25))
    }

    /// Run a shell command with a caller-chosen timeout (builds, tests).
    fn run_shell_timeout(&self, command: &str, cwd: Option<&str>, timeout: Duration) -> Result<String> {
        run_shell_portable(command, cwd, timeout)
    }

    fn speak(&self, text: &str) -> Result<String> {
        self.system_control("speak", &json!({ "text": text })).map(summary_of)
    }

    fn media(&self, action: MediaAction) -> Result<String> {
        self.system_control("media", &serde_json::to_value(action)?).map(summary_of)
    }

    /// Master output volume and mute state: `{"percent": 42, "muted": false}`.
    fn volume(&self) -> Result<Value> {
        self.system_control("volume", &json!({}))
    }

    fn set_volume(&self, percent: u8) -> Result<String> {
        self.system_control("volume", &json!({ "set": percent.min(100) })).map(summary_of)
    }

    fn set_mute(&self, muted: Option<bool>) -> Result<String> {
        self.system_control("volume", &json!({ "mute": muted })).map(summary_of)
    }

    fn power_plan(&self, performance: bool) -> Result<String> {
        self.system_control("power_plan", &json!({ "performance": performance })).map(summary_of)
    }

    fn trim_working_set(&self) -> Result<String> {
        self.system_control("trim_working_set", &Value::Null).map(summary_of)
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        match self.system_control("list_windows", &Value::Null) {
            Ok(v) => serde_json::from_value(v).map_err(|e| KratosError::Backend(format!("bad window list: {e}"))),
            Err(KratosError::NotConfigured(_)) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn active_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.list_windows()?.into_iter().find(|w| w.focused))
    }

    /// Start watching for a launched app's window; call it *before* the
    /// launch. `None` = this platform cannot watch windows (nothing is
    /// verified and nothing waits).
    fn watch_window(&self, expect: crate::verify::WindowExpect, timeout: Duration) -> Option<Box<dyn crate::verify::WindowWatch>> {
        let _ = (expect, timeout);
        None
    }

    /// `op`: focus, minimize, maximize, restore, close, tile.
    fn window_control(&self, title: &str, op: &str, zone: Option<&str>) -> Result<String> {
        self.system_control("window_control", &json!({ "title": title, "operation": op, "zone": zone })).map(summary_of)
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let v = self.system_control("monitors", &Value::Null)?;
        serde_json::from_value(v).map_err(|e| KratosError::Backend(format!("bad monitor list: {e}")))
    }

    /// Run one low-level desktop action through the native input backend.
    fn desktop_act(&self, action: &Action) -> Result<String> {
        let value = serde_json::to_value(action)?;
        self.system_control("act", &value).map(summary_of)
    }

    fn capture_screen(&self) -> Result<Observation> {
        let v = self.system_control("capture_screen", &Value::Null)?;
        let png = v
            .get("png_base64")
            .and_then(Value::as_str)
            .map(|s| base64::engine::general_purpose::STANDARD.decode(s))
            .transpose()
            .map_err(|e| KratosError::Backend(format!("bad capture payload: {e}")))?
            .unwrap_or_default();
        Ok(Observation {
            revision: 0,
            monitor_index: 0,
            width: v.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
            height: v.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
            scale_factor: 1.0,
            cursor: (
                v.pointer("/cursor/0").and_then(Value::as_i64).unwrap_or(0) as i32,
                v.pointer("/cursor/1").and_then(Value::as_i64).unwrap_or(0) as i32,
            ),
            active_window: self.active_window().ok().flatten(),
            monitors: self.monitors().map(|m| m.into_iter().map(|m| m.bounds).collect()).unwrap_or_default(),
            captured_ms: v.get("captured_ms").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            png,
        })
    }

    /// Local OCR of the primary display: `{"text": "...", "lines": [...]}`.
    fn ocr_screen(&self) -> Result<Value> {
        self.system_control("ocr", &json!({}))
    }

    /// UI Automation: the window KRATOS would act on (foreground, or the
    /// top app window when the HUD has focus) plus the WinEvent counters.
    fn ui_target(&self) -> Result<crate::uia::UiTarget> {
        typed(self.system_control("ui_target", &Value::Null)?, "UI target")
    }

    /// UI Automation: one cached walk of the target window.
    fn ui_snapshot(&self, req: &crate::uia::SnapshotRequest) -> Result<crate::uia::RawTree> {
        typed(self.system_control("ui_snapshot", &serde_json::to_value(req)?)?, "UI snapshot")
    }

    /// UI Automation: perform `req.action` through a control pattern, or name
    /// the input fallback the engine should use.
    fn ui_act(&self, req: &crate::uia::ElementRequest) -> Result<crate::uia::ActReply> {
        typed(self.system_control("ui_act", &serde_json::to_value(req)?)?, "UI action")
    }

    /// UI Automation: live state of one element and the WinEvent counters.
    fn ui_probe(&self, req: &crate::uia::ElementRequest) -> Result<crate::uia::Probe> {
        typed(self.system_control("ui_probe", &serde_json::to_value(req)?)?, "UI probe")
    }

    /// Open the camera, grab `frames` frames `interval_ms` apart and release
    /// the device before returning. There is never background capture.
    fn camera_capture(&self, _index: u32, _frames: u32, _interval_ms: u64) -> Result<Vec<CameraFrame>> {
        Err(KratosError::NotConfigured("camera capture needs the Windows Media Foundation backend".into()))
    }

    fn system_control(&self, op: &str, _arg: &Value) -> Result<Value> {
        Err(KratosError::NotConfigured(format!("native control op `{op}` is not available on this backend ({})", std::env::consts::OS)))
    }

    /// Health checks reported by `kratos doctor` for this backend.
    fn platform_checks(&self) -> Vec<kratos_core::HealthCheck> {
        Vec::new()
    }
}

pub fn validate_url(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url).map_err(|e| KratosError::Denied(format!("invalid URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(KratosError::Denied("only http and https URLs are allowed".into()));
    }
    Ok(())
}

/// Launch without going through a shell so spaces and `&` in URLs stay
/// literal. The Windows backend overrides this with `ShellExecuteW`.
pub fn open_detached(target: &str, args: &[String]) -> Result<String> {
    if target.trim().is_empty() {
        return Err(KratosError::Denied("empty launch target".into()));
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let is_exe = Path::new(target).extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        let mut c = if Path::new(target).exists() && is_exe {
            Command::new(target)
        } else {
            // url.dll's protocol handler opens URLs, documents and folders
            // without cmd.exe metacharacter parsing.
            let mut c = Command::new("rundll32.exe");
            c.arg("url.dll,FileProtocolHandler").arg(target);
            c
        };
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(target);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };
    for a in args {
        cmd.arg(a);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let child = cmd.spawn().map_err(|e| KratosError::Backend(format!("could not launch {target}: {e}")))?;
    Ok(format!("Launched {} (pid {})", target, child.id()))
}

pub fn run_shell_portable(command: &str, cwd: Option<&str>, timeout: Duration) -> Result<String> {
    if command.trim().is_empty() {
        return Err(KratosError::Denied("empty command".into()));
    }
    let mut cmd = if cfg!(target_os = "windows") {
        let mut c = Command::new("cmd");
        c.args(["/D", "/S", "/C", command]);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", command]);
        c
    };
    if let Some(dir) = cwd {
        let p = Path::new(dir);
        if !p.is_dir() {
            return Err(KratosError::Denied(format!("working directory does not exist: {dir}")));
        }
        cmd.current_dir(p);
    }
    run_captured(cmd, timeout)
}

/// Bytes kept from the start and the end of each output stream. The middle of
/// a huge build log is dropped, but the pipe is always drained so a chatty
/// child can never block on a full pipe and be mistaken for a hung one.
const CAPTURE_HEAD: usize = 64 * 1024;
const CAPTURE_TAIL: usize = 192 * 1024;

/// Read a stream to EOF, keeping its first `head` and last `tail` bytes.
pub(crate) fn capture_stream(mut reader: impl std::io::Read, head: usize, tail: usize) -> Vec<u8> {
    let mut first = Vec::with_capacity(head.min(16 * 1024));
    let mut last: std::collections::VecDeque<u8> = std::collections::VecDeque::new();
    let mut dropped = 0u64;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let mut data = &chunk[..n];
                if first.len() < head {
                    let take = (head - first.len()).min(data.len());
                    first.extend_from_slice(&data[..take]);
                    data = &data[take..];
                }
                if tail == 0 {
                    dropped += data.len() as u64;
                    continue;
                }
                for &b in data {
                    if last.len() == tail {
                        last.pop_front();
                        dropped += 1;
                    }
                    last.push_back(b);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if dropped > 0 {
        first.extend_from_slice(format!("\n… [{dropped} bytes omitted] …\n").as_bytes());
    }
    first.extend(last);
    first
}

/// End a child and, where the OS allows, every process it started.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        // The child leads its own process group (see `run_captured`).
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Run a prepared command, capturing stdout/stderr with a hard timeout.
///
/// The timeout covers the whole process tree: on expiry the child and its
/// descendants are killed. Output is drained continuously (head and tail are
/// kept), and grandchildren that inherited the pipes can delay the result by
/// at most two seconds after the child itself has exited.
pub fn run_captured(mut cmd: Command, timeout: Duration) -> Result<String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| KratosError::Backend(format!("spawn failed: {e}")))?;
    let start = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    let mut readers = 0;
    if let Some(pipe) = child.stdout.take() {
        let tx = tx.clone();
        readers += 1;
        std::thread::spawn(move || {
            let _ = tx.send((false, capture_stream(pipe, CAPTURE_HEAD, CAPTURE_TAIL)));
        });
    }
    if let Some(pipe) = child.stderr.take() {
        let tx = tx.clone();
        readers += 1;
        std::thread::spawn(move || {
            let _ = tx.send((true, capture_stream(pipe, CAPTURE_HEAD / 2, CAPTURE_TAIL / 2)));
        });
    }
    drop(tx);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(15)),
            _ => {
                kill_tree(&mut child);
                break None;
            }
        }
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let grace = Instant::now() + Duration::from_secs(2);
    for _ in 0..readers {
        match rx.recv_timeout(grace.saturating_duration_since(Instant::now())) {
            Ok((true, bytes)) => err = bytes,
            Ok((false, bytes)) => out = bytes,
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&out).to_string();
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&err));
    }
    let text = text.trim().to_string();
    match status {
        Some(s) if s.success() => Ok(text),
        Some(s) => Err(KratosError::Backend(format!("command exited with {s}: {}", truncate(&text, 1800)))),
        None => Err(KratosError::Backend(format!("command timed out after {}s: {}", timeout.as_secs(), truncate(&text, 600)))),
    }
}

/// Run a program directly (no shell) and capture its output.
pub fn run_program(program: &str, args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Result<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    run_captured(cmd, timeout)
}

/// Expand `%VAR%`, `$VAR` and `${VAR}` references. Unknown variables are kept
/// verbatim so a typo stays visible in the resulting path.
pub fn expand_env(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '%' {
            if let Some(len) = chars[i + 1..].iter().position(|&x| x == '%') {
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                if !name.is_empty() && name.chars().all(|x| x.is_ascii_alphanumeric() || matches!(x, '_' | '(' | ')')) {
                    if let Some(v) = std::env::var_os(&name) {
                        out.push_str(&v.to_string_lossy());
                        i += len + 2;
                        continue;
                    }
                }
            }
        } else if c == '$' {
            let (name, consumed) = if chars.get(i + 1) == Some(&'{') {
                match chars[i + 2..].iter().position(|&x| x == '}') {
                    Some(len) => (chars[i + 2..i + 2 + len].iter().collect::<String>(), len + 3),
                    None => (String::new(), 0),
                }
            } else {
                let len = chars[i + 1..].iter().take_while(|x| x.is_ascii_alphanumeric() || **x == '_').count();
                (chars[i + 1..i + 1 + len].iter().collect::<String>(), len + 1)
            };
            if !name.is_empty() {
                if let Some(v) = std::env::var_os(&name) {
                    out.push_str(&v.to_string_lossy());
                    i += consumed;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Resolve a path the way a person says it: quotes trimmed, `~` and
/// environment variables expanded, and well-known folder names ("desktop",
/// "downloads/report.pdf") mapped to the real folders. Relative paths are
/// taken from the home folder, never from the process working directory
/// (which is `System32` when Windows starts KRATOS at sign-in).
pub fn expand_user_path(path: &str) -> PathBuf {
    let raw = path.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    let expanded = expand_env(raw);
    let home = home_dir();
    let special = |name: &str| -> Option<PathBuf> {
        match name.to_ascii_lowercase().as_str() {
            "desktop" => Some(desktop_dir()),
            "documents" | "docs" | "my documents" => Some(documents_dir()),
            "downloads" => Some(home.join("Downloads")),
            "pictures" | "photos" => Some(home.join("Pictures")),
            "music" => Some(home.join("Music")),
            "videos" => Some(home.join("Videos")),
            "home" | "~" => Some(home.clone()),
            _ => None,
        }
    };
    if expanded.is_empty() {
        return home;
    }
    if let Some(dir) = special(&expanded) {
        return dir;
    }
    if let Some(rest) = expanded.strip_prefix("~/").or_else(|| expanded.strip_prefix("~\\")) {
        return home.join(rest);
    }
    let p = PathBuf::from(&expanded);
    if p.is_absolute() || expanded.starts_with("\\\\") || (expanded.len() >= 2 && expanded.as_bytes()[1] == b':') {
        return p;
    }
    // "desktop/notes.txt" → the real Desktop folder.
    let mut parts = expanded.splitn(2, ['/', '\\']);
    if let (Some(first), Some(rest)) = (parts.next(), parts.next()) {
        if let Some(dir) = special(first) {
            return dir.join(rest);
        }
    }
    home.join(p)
}

/// File extensions that run code when opened.
pub const EXECUTABLE_EXTENSIONS: &[&str] = &[
    "exe", "msi", "msix", "appx", "bat", "cmd", "com", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "scr", "hta", "cpl", "msc",
    "jar", "reg", "pif", "lnk",
];

/// Why launching `target` needs a local confirmation, if it does: an explicit
/// path to something executable that does not live in an installed-programs
/// location (Program Files, Windows, the per-user Programs folder or the
/// Start Menu). Plain names ("spotify"), URIs and documents launch freely.
pub fn launch_risk(target: &str) -> Option<String> {
    let t = target.trim().trim_matches('"');
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("\\\\") {
        return Some("Launching a program from a network share requires local confirmation.".into());
    }
    if lower.starts_with("file:") {
        return Some("Opening file: URLs requires local confirmation.".into());
    }
    let looks_like_path = t.contains('/') || t.contains('\\') || (t.len() >= 2 && t.as_bytes()[1] == b':');
    if !looks_like_path {
        return None;
    }
    let path = expand_user_path(t);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !EXECUTABLE_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let normalized = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let mut trusted: Vec<String> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "SystemRoot", "windir"] {
        if let Some(v) = std::env::var_os(var) {
            trusted.push(v.to_string_lossy().replace('/', "\\").to_ascii_lowercase());
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = local.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        trusted.push(format!("{local}\\programs"));
        trusted.push(format!("{local}\\microsoft\\windowsapps"));
    }
    for var in ["APPDATA", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            trusted.push(format!("{}\\microsoft\\windows\\start menu", v.to_string_lossy().replace('/', "\\").to_ascii_lowercase()));
        }
    }
    let inside = trusted.iter().filter(|r| !r.is_empty()).any(|root| normalized.starts_with(&format!("{}\\", root.trim_end_matches('\\'))));
    if inside {
        None
    } else {
        Some(format!("{} runs code from outside your installed programs; confirm it locally.", path.display()))
    }
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max).collect();
        s.push_str("… [truncated]");
        s
    }
}

pub fn current_dir_or_home() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| home_dir())
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// The user's Desktop (OneDrive-redirected desktops included).
pub fn desktop_dir() -> PathBuf {
    let home = home_dir();
    for candidate in [home.join("Desktop"), home.join("OneDrive").join("Desktop")] {
        if candidate.is_dir() {
            return candidate;
        }
    }
    home.join("Desktop")
}

/// The user's Documents folder (OneDrive-redirected included).
pub fn documents_dir() -> PathBuf {
    let home = home_dir();
    for candidate in [home.join("Documents"), home.join("OneDrive").join("Documents")] {
        if candidate.is_dir() {
            return candidate;
        }
    }
    home.join("Documents")
}

/// Portable host used by tests and headless commands.
pub struct PortableHooks {
    pub telemetry: Mutex<Telemetry>,
    pub desktop: PathBuf,
}

impl Default for PortableHooks {
    fn default() -> Self {
        Self { telemetry: Mutex::new(Telemetry::new()), desktop: desktop_dir() }
    }
}

impl PlatformHooks for PortableHooks {
    fn system_control(&self, op: &str, _arg: &Value) -> Result<Value> {
        match op {
            "snapshot" => {
                let snap = self.telemetry.lock().map(|mut t| t.snapshot()).unwrap_or_default();
                Ok(serde_json::to_value(snap).unwrap_or(Value::Null))
            }
            "processes" => {
                let rows = self.telemetry.lock().map(|mut t| t.processes()).unwrap_or_default();
                Ok(serde_json::to_value(rows).unwrap_or(Value::Null))
            }
            "disks" => {
                let disks = self.telemetry.lock().map(|mut t| t.disks()).unwrap_or_default();
                Ok(Value::Array(disks))
            }
            "desktop_dir" => Ok(Value::String(self.desktop.to_string_lossy().to_string())),
            _ => Err(KratosError::NotConfigured(format!(
                "native control op `{op}` is not available on the portable backend ({})",
                std::env::consts::OS
            ))),
        }
    }
}

pub fn proposed_action_summary(action: &Action) -> String {
    action.summary()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_reports_output_and_exit_errors() {
        let ok = run_shell_portable("echo kratos-ready", None, Duration::from_secs(5)).unwrap();
        assert_eq!(ok.trim(), "kratos-ready");
        let err = run_shell_portable("exit 7", None, Duration::from_secs(5)).unwrap_err();
        assert!(err.to_string().contains("exited"));
    }

    #[test]
    fn url_validation_rejects_javascript_and_file_schemes() {
        assert!(validate_url("https://example.com/a?b=1").is_ok());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("not a url").is_err());
    }

    #[test]
    fn portable_hooks_surface_missing_features_honestly() {
        let hooks = PortableHooks::default();
        assert!(hooks.system_control("snapshot", &Value::Null).unwrap().get("cpu_percent").is_some());
        let err = hooks.set_volume(50).unwrap_err();
        assert!(matches!(err, KratosError::NotConfigured(_)), "{err}");
        assert!(hooks.list_windows().unwrap().is_empty());
        assert!(matches!(hooks.camera_capture(0, 1, 0), Err(KratosError::NotConfigured(_))));
    }

    #[test]
    fn camera_luma_downscales_with_a_box_filter() {
        let frame = CameraFrame { width: 4, height: 2, rgb: vec![255; 4 * 2 * 3] };
        let (w, h, luma) = frame.luma(2);
        assert_eq!((w, h), (2, 1));
        assert!(luma.iter().all(|&v| v >= 254));
        assert!(!frame.to_png().unwrap().is_empty());
    }

    #[test]
    fn run_program_passes_arguments_literally() {
        if cfg!(windows) {
            return;
        }
        let out = run_program("printf", &["%s|%s", "a b", "&c"], None, Duration::from_secs(5)).unwrap();
        assert_eq!(out, "a b|&c");
    }
}

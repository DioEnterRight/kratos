//! Platform hooks used by workstation capabilities.
//!
//! Cross-platform logic lives in this crate. The native Windows hooks live in
//! `kratos-app` and implement this trait. Every hardware method routes through
//! [`PlatformHooks::system_control`] by default, so a backend only has to
//! implement that one dispatcher; an op the backend does not support surfaces
//! as an honest `NotConfigured` error naming the missing feature.

use crate::telemetry::Telemetry;
use base64::Engine as _;
use kratos_connectors::rights;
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

    /// The window with the keyboard. The list leaves out dialogs and
    /// KRATOS's own windows; the backend's `input_target` names them too.
    fn active_window(&self) -> Result<Option<WindowInfo>> {
        if let Some(w) = self.list_windows()?.into_iter().find(|w| w.focused) {
            return Ok(Some(w));
        }
        let Ok(v) = self.system_control("input_target", &json!({})) else { return Ok(None) };
        let Ok(target) = serde_json::from_value::<kratos_core::gate::InputTarget>(v) else { return Ok(None) };
        let w = target.window;
        let [x, y, width, height] = w.rect;
        let rect = kratos_core::Rect { x, y, width: width.max(0) as u32, height: height.max(0) as u32 };
        Ok((w.hwnd != 0).then_some(WindowInfo { title: w.title, app: w.process, rect, focused: true }))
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

    /// Capture the primary display.
    fn capture_screen(&self) -> Result<Observation> {
        let v = self.system_control("capture_screen", &Value::Null)?;
        self.observation_from(&v, None)
    }

    /// Capture display `index` (ordering as in [`NativeHooks::monitors`]).
    /// Never falls back to another display: a missing display is an error.
    fn capture_monitor(&self, index: usize) -> Result<Observation> {
        let v = self.system_control("capture_screen", &json!({ "monitor": index }))?;
        self.observation_from(&v, Some(index))
    }

    /// Build an [`Observation`] from a `capture_screen` payload. `requested`
    /// is the display that was asked for (`None` = primary): its index, origin
    /// and DPI scale come from the real display list, and a backend answer
    /// that cannot be tied to that display is refused, never relabelled.
    fn observation_from(&self, v: &Value, requested: Option<usize>) -> Result<Observation> {
        let displays = self.monitors().unwrap_or_default();
        let display = match requested {
            Some(i) => displays.iter().find(|m| m.index == i),
            None => displays.iter().find(|m| m.primary),
        };
        if let (Some(i), None, false) = (requested, display, displays.is_empty()) {
            return Err(KratosError::Denied(format!("there is no display #{i} (found {})", displays.len())));
        }
        let reported_origin = v.get("origin").and_then(|o| Some((o.get(0)?.as_i64()? as i32, o.get(1)?.as_i64()? as i32)));
        let origin = match (reported_origin, display) {
            (Some(o), Some(d)) if o != (d.bounds.x, d.bounds.y) => {
                return Err(KratosError::Backend(format!(
                    "the capture came from ({}, {}) but display #{} starts at ({}, {}); refusing a mislabelled frame",
                    o.0, o.1, d.index, d.bounds.x, d.bounds.y
                )));
            }
            (Some(o), _) => o,
            (None, Some(d)) => (d.bounds.x, d.bounds.y),
            (None, None) if requested.unwrap_or(0) == 0 => (0, 0),
            (None, None) => {
                return Err(KratosError::Backend(format!(
                    "the capture backend did not say which display it captured; refusing to label it display #{}",
                    requested.unwrap_or(0)
                )));
            }
        };
        let png = v
            .get("png_base64")
            .and_then(Value::as_str)
            .map(|s| base64::engine::general_purpose::STANDARD.decode(s))
            .transpose()
            .map_err(|e| KratosError::Backend(format!("bad capture payload: {e}")))?
            .unwrap_or_default();
        Ok(Observation {
            revision: 0,
            monitor_index: display.map_or(requested.unwrap_or(0), |d| d.index),
            width: v.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
            height: v.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
            scale_factor: display.map_or(1.0, |d| f64::from(d.scale)),
            cursor: (
                v.pointer("/cursor/0").and_then(Value::as_i64).unwrap_or(0) as i32,
                v.pointer("/cursor/1").and_then(Value::as_i64).unwrap_or(0) as i32,
            ),
            active_window: self.active_window().ok().flatten(),
            monitors: displays.iter().map(|m| m.bounds).collect(),
            captured_ms: v.get("captured_ms").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            origin,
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
            rights::command(target)
        } else {
            // url.dll's protocol handler opens URLs, documents and folders
            // without cmd.exe metacharacter parsing.
            let mut c = rights::command("rundll32.exe");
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
        let mut c = rights::command("cmd");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            // cmd.exe gets the approved text untouched. `Command::args` would
            // turn every inner quote into \", which cmd does not understand:
            // `rd "Old Project"` would then name a different folder. With /S
            // only this outer pair of quotes is stripped.
            c.raw_arg(format!("/D /S /C \"{command}\""));
            c.creation_flags(0x0800_0000);
        }
        #[cfg(not(target_os = "windows"))]
        c.args(["/D", "/S", "/C", command]);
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

/// Supervision of one run: on Windows a kill-on-close Job Object holding the
/// child and everything it starts; elsewhere the child's process group.
struct Supervisor {
    #[cfg(windows)]
    job: Option<kratos_connectors::job::RunJob>,
}

impl Supervisor {
    fn adopt(child: &std::process::Child) -> Self {
        #[cfg(windows)]
        {
            let job = kratos_connectors::job::RunJob::new().filter(|j| j.adopt(child));
            Self { job }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            Self {}
        }
    }

    /// Timeout: end the child and every descendant.
    fn kill(&mut self, child: &mut std::process::Child) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        // also by pid: covers a grandchild started before the child joined the job
        kill_tree(child);
    }

    /// Normal exit: detached programs the command started may keep running.
    fn release(self) {
        #[cfg(windows)]
        if let Some(job) = self.job {
            job.release();
        }
    }
}

/// A thread draining one output pipe, plus (on Windows) a duplicate of the
/// pipe handle used to cancel its read when a grandchild keeps the pipe open.
struct PipeReader {
    thread: std::thread::JoinHandle<Vec<u8>>,
    #[cfg(windows)]
    cancel: Option<std::os::windows::io::OwnedHandle>,
}

impl PipeReader {
    fn spawn<P>(pipe: P, head: usize, tail: usize) -> Self
    where
        P: std::io::Read + Send + 'static + PipeHandle,
    {
        #[cfg(windows)]
        let cancel = pipe.duplicate();
        let thread = std::thread::spawn(move || capture_stream(pipe, head, tail));
        Self {
            thread,
            #[cfg(windows)]
            cancel,
        }
    }

    /// Wait until `grace`, then cancel the pending read; returns what was captured.
    fn join(self, grace: Instant) -> Vec<u8> {
        while !self.thread.is_finished() && Instant::now() < grace {
            std::thread::sleep(Duration::from_millis(10));
        }
        let cancelled_at = Instant::now();
        while !self.thread.is_finished() && cancelled_at.elapsed() < Duration::from_secs(1) {
            #[cfg(windows)]
            if let Some(handle) = &self.cancel {
                kratos_connectors::job::cancel_pipe_io(handle);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.thread.is_finished() {
            self.thread.join().unwrap_or_default()
        } else {
            tracing::warn!("a pipe reader did not stop; its output is dropped");
            Vec::new()
        }
    }
}

/// Child pipes whose handle can be duplicated for cancellation.
#[cfg(windows)]
trait PipeHandle {
    fn duplicate(&self) -> Option<std::os::windows::io::OwnedHandle>;
}

#[cfg(windows)]
impl<T: std::os::windows::io::AsHandle> PipeHandle for T {
    fn duplicate(&self) -> Option<std::os::windows::io::OwnedHandle> {
        self.as_handle().try_clone_to_owned().ok()
    }
}

/// Elsewhere the process group is killed instead; nothing to duplicate.
#[cfg(not(windows))]
trait PipeHandle {}

#[cfg(not(windows))]
impl<T> PipeHandle for T {}

/// Run a prepared command, capturing stdout/stderr with a hard timeout.
///
/// The timeout covers the whole process tree: the child runs in its own
/// kill-on-close Job Object, so on expiry (or if this function unwinds) the
/// child and every descendant end at once. Output is drained continuously
/// (head and tail are kept); grandchildren that inherited the pipes delay the
/// result by at most two seconds, after which the readers are cancelled and
/// joined, so no thread is left behind.
pub fn run_captured(cmd: Command, timeout: Duration) -> Result<String> {
    let (status, out, err) = supervise(cmd, timeout, (CAPTURE_HEAD, CAPTURE_TAIL))?;
    let mut text = String::from_utf8_lossy(&out).to_string();
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&err));
    }
    let text = text.trim().to_string();
    match status {
        Ended::Exit(s) if s.success() => Ok(text),
        Ended::Exit(s) => Err(KratosError::Backend(format!("command exited with {s}: {}", truncate(&text, 1800)))),
        Ended::TimedOut => Err(KratosError::Backend(format!("command timed out after {}s: {}", timeout.as_secs(), truncate(&text, 600)))),
        Ended::Stopped(after) => Err(stopped_error(after, &text)),
    }
}

/// Run a program under the same supervision as [`run_captured`] and return
/// its raw stdout (an `adb exec-out screencap` PNG), at most `max` bytes.
pub fn run_program_bytes(program: &str, args: &[&str], timeout: Duration, max: usize) -> Result<Vec<u8>> {
    let mut cmd = rights::command(program);
    cmd.args(args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let (status, out, err) = supervise(cmd, timeout, (max, 0))?;
    let err = String::from_utf8_lossy(&err).trim().to_string();
    match status {
        Ended::TimedOut => Err(KratosError::Backend(format!("{program} timed out after {}s", timeout.as_secs()))),
        Ended::Stopped(after) => Err(stopped_error(after, "")),
        Ended::Exit(s) if !s.success() => Err(KratosError::Backend(format!("{program} exited with {s}: {}", truncate(&err, 600)))),
        Ended::Exit(_) if out.len() > max => Err(KratosError::Backend(format!("{program} returned more than {max} bytes"))),
        Ended::Exit(_) => Ok(out),
    }
}

/// How a supervised program ended.
enum Ended {
    Exit(std::process::ExitStatus),
    TimedOut,
    /// The owner said stop; the whole process tree was ended after this long.
    Stopped(Duration),
}

fn stopped_error(after: Duration, text: &str) -> KratosError {
    let done = if text.is_empty() { String::new() } else { format!(" Output so far: {}", truncate(text, 600)) };
    KratosError::Denied(format!(
        "stopped after {:.0} s, as you asked. What it had already done stays done.{done}",
        after.as_secs_f32().ceil()
    ))
}

type StopSignal = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

thread_local! {
    static STOP: std::cell::RefCell<Option<StopSignal>> = const { std::cell::RefCell::new(None) };
}

/// Restores this thread's previous stop signal when dropped.
#[must_use = "the signal is removed as soon as this guard is dropped"]
pub struct StopScope {
    prev: Option<StopSignal>,
}

impl Drop for StopScope {
    fn drop(&mut self) {
        let prev = self.prev.take();
        STOP.with(|s| *s.borrow_mut() = prev);
    }
}

/// Programs and file work started on this thread end when `signal` turns true.
/// Unlike the input fence ([`kratos_core::fence`]) this is only the owner's
/// Stop: moving the mouse or asking for something else does not end an
/// approved build. A nested call keeps the outer (older) signal.
pub fn stop_scope(signal: impl Fn() -> bool + Send + Sync + 'static) -> StopScope {
    STOP.with(|s| {
        let mut slot = s.borrow_mut();
        let prev = slot.clone();
        if prev.is_none() {
            *slot = Some(std::sync::Arc::new(signal));
        }
        StopScope { prev }
    })
}

/// True once the owner said stop during the work this thread is doing.
/// Long loops (copying, hashing, waiting) ask this between steps.
pub fn stop_requested() -> bool {
    let signal = STOP.with(|s| s.borrow().clone());
    signal.is_some_and(|stopped| stopped())
}

/// Spawn `cmd` in its own job, drain stdout (`(head, tail)` bytes kept) and
/// stderr, enforce Stop and the timeout on the whole tree and join both
/// readers. Returns how it ended, stdout, stderr.
fn supervise(mut cmd: Command, timeout: Duration, keep: (usize, usize)) -> Result<(Ended, Vec<u8>, Vec<u8>)> {
    if stop_requested() {
        return Err(KratosError::Denied("stopped before it started".into()));
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| KratosError::Backend(format!("spawn failed: {e}")))?;
    let mut supervisor = Supervisor::adopt(&child);
    let start = Instant::now();
    let stdout = child.stdout.take().map(|pipe| PipeReader::spawn(pipe, keep.0, keep.1));
    let stderr = child.stderr.take().map(|pipe| PipeReader::spawn(pipe, CAPTURE_HEAD / 2, CAPTURE_TAIL / 2));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ended::Exit(status),
            Ok(None) if stop_requested() => {
                supervisor.kill(&mut child);
                break Ended::Stopped(start.elapsed());
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(15)),
            _ => {
                supervisor.kill(&mut child);
                break Ended::TimedOut;
            }
        }
    };
    if matches!(status, Ended::Exit(_)) {
        supervisor.release();
    }
    // Join both readers: give inherited pipes two seconds to close, then
    // cancel the blocked reads; whatever was captured so far is kept.
    let grace = Instant::now() + Duration::from_secs(2);
    let out = stdout.map(|r| r.join(grace)).unwrap_or_default();
    let err = stderr.map(|r| r.join(grace)).unwrap_or_default();
    Ok((status, out, err))
}

/// Run a program directly (no shell) and capture its output.
pub fn run_program(program: &str, args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Result<String> {
    let mut cmd = rights::command(program);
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

    #[cfg(windows)]
    #[test]
    fn quoted_paths_reach_the_shell_exactly_as_approved() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Old Project");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a b.txt"), "kratos-quoted").unwrap();
        let run = |command: &str| run_shell_portable(command, Some(&dir.path().to_string_lossy()), Duration::from_secs(10));
        let absolute = run(&format!("type \"{}\"", folder.join("a b.txt").display())).unwrap();
        assert_eq!(absolute.trim(), "kratos-quoted", "a quoted absolute path");
        assert_eq!(run("dir /b \"Old Project\"").unwrap().trim(), "a b.txt", "a quoted name stays inside the working directory");
        let piped = run("type \"Old Project\\a b.txt\" | findstr /C:\"kratos-quoted\"").unwrap();
        assert_eq!(piped.trim(), "kratos-quoted", "quotes on both sides of a pipe");
        assert_eq!(run("echo \"one\" & echo two").unwrap().lines().map(str::trim).collect::<Vec<_>>(), ["\"one\"", "two"]);
        run("rd /s /q \"Old Project\"").unwrap();
        assert!(!folder.exists(), "the folder on the card is the folder that was removed");
    }

    #[cfg(windows)]
    #[test]
    fn stop_ends_a_running_command_and_everything_it_started() {
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stopped.clone();
        let _scope = stop_scope(move || flag.load(std::sync::atomic::Ordering::SeqCst));
        let later = stopped.clone();
        let speaker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            later.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let start = Instant::now();
        let err = run_shell_portable("ping -n 30 127.0.0.1", None, Duration::from_secs(60)).unwrap_err();
        assert!(err.to_string().contains("as you asked"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(5), "ended after {:?}", start.elapsed());
        speaker.join().unwrap();
        let late = run_shell_portable("echo never", None, Duration::from_secs(5)).unwrap_err();
        assert!(late.to_string().contains("before it started"), "{late}");
    }

    #[test]
    fn a_nested_stop_scope_keeps_the_outer_signal() {
        assert!(!stop_requested());
        let outer = stop_scope(|| true);
        {
            let _inner = stop_scope(|| false);
            assert!(stop_requested(), "the work still belongs to the request that was stopped");
        }
        assert!(stop_requested());
        drop(outer);
        assert!(!stop_requested());
    }

    #[cfg(windows)]
    #[test]
    fn raw_bytes_come_back_whole_or_not_at_all() {
        let out = run_program_bytes("cmd", &["/D", "/C", "echo kratos-bytes"], Duration::from_secs(5), 1024).unwrap();
        assert_eq!(String::from_utf8_lossy(&out).trim(), "kratos-bytes");
        let big = run_program_bytes("cmd", &["/D", "/C", "echo 0123456789abcdef"], Duration::from_secs(5), 8).unwrap_err();
        assert!(big.to_string().contains("more than"), "a truncated image is refused, not returned: {big}");
        let late = run_program_bytes("ping", &["-n", "30", "127.0.0.1"], Duration::from_millis(400), 1024).unwrap_err();
        assert!(late.to_string().contains("timed out"), "{late}");
    }

    #[cfg(windows)]
    #[test]
    fn a_timeout_ends_the_whole_tree_quickly() {
        // cmd starts ping as a grandchild that holds the output pipe for 30 s
        let start = Instant::now();
        let err = run_shell_portable("ping -n 30 127.0.0.1", None, Duration::from_millis(600)).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(5), "returned after {:?}", start.elapsed());
    }

    #[cfg(windows)]
    #[test]
    fn a_grandchild_holding_the_pipe_never_hangs_a_finished_run() {
        // `start /B` leaves ping running with the inherited stderr pipe open
        let start = Instant::now();
        let out = run_shell_portable("start /B ping -n 8 127.0.0.1 >NUL & echo kratos-done", None, Duration::from_secs(10)).unwrap();
        assert!(out.contains("kratos-done"), "{out}");
        assert!(start.elapsed() < Duration::from_secs(6), "readers were cancelled and joined, took {:?}", start.elapsed());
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

//! Platform hooks used by workstation capabilities.
//!
//! Cross-platform logic lives in this crate. The native Windows/X11 hooks live
//! in `kratos-app` and implement this trait; the defaults below are real
//! portable implementations (spawning, shell, temp dirs) or explicit
//! "not configured" errors for OS-specific controls.

use crate::telemetry::Telemetry;
use kratos_core::{Action, KratosError, Observation, Result, WindowInfo};
use serde_json::Value;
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

/// Optional local hardware features. Every method has an explicit portable
/// default so headless tests can run the full 51-capability registry.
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

    fn speak(&self, _text: &str) -> Result<String> {
        Err(KratosError::NotConfigured("native speech synthesis is unavailable on this backend".into()))
    }

    fn media(&self, _action: kratos_core::MediaAction) -> Result<String> {
        Err(KratosError::NotConfigured("native media keys are only wired on Windows and Linux desktops".into()))
    }

    fn set_volume(&self, _percent: u8) -> Result<String> {
        Err(KratosError::NotConfigured("system volume control is not available on this backend".into()))
    }

    fn set_brightness(&self, _percent: u8) -> Result<String> {
        Err(KratosError::NotConfigured("display brightness control is not available on this backend".into()))
    }

    fn power_plan(&self, _performance: bool) -> Result<String> {
        Err(KratosError::NotConfigured("power plan switching is only wired on Windows 11".into()))
    }

    fn trim_working_set(&self) -> Result<String> {
        Err(KratosError::NotConfigured("working-set trimming is only wired on Windows 11".into()))
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(Vec::new())
    }

    fn active_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.list_windows()?.into_iter().find(|w| w.focused))
    }

    fn window_control(&self, _title: &str, _op: &str, _zone: Option<&str>) -> Result<String> {
        Err(KratosError::NotConfigured("window management is unavailable on this backend".into()))
    }

    fn capture_screen(&self) -> Result<Observation> {
        Err(KratosError::NotConfigured("screen capture is unavailable on this backend".into()))
    }

    fn run_wasm_plugin(&self, _wasm: &[u8], _input: &str) -> Result<String> {
        Err(KratosError::NotConfigured("enable [prometheus] and run on a backend with the wasmtime runtime".into()))
    }

    /// Return one camera frame as PNG bytes. The camera must be released before
    /// this function returns; there is no background capture when disabled.
    fn camera_frame(&self, _index: u32) -> Result<Vec<u8>> {
        Err(KratosError::NotConfigured("no camera capture backend is active".into()))
    }

    /// Scan one webcam frame for motion and return the changed-pixel ratio (0..1).
    fn sentry_motion(&self, _index: u32, _threshold: f32) -> Result<f32> {
        Err(KratosError::NotConfigured("sentry camera backend is not active".into()))
    }

    /// Read one hand landmark from the configured ONNX model. Returns a gesture
    /// label or "none". The camera is closed before returning.
    fn gesture_scan(&self) -> Result<String> {
        Err(KratosError::NotConfigured("gesture model path is not configured (set [gesture].model_path)".into()))
    }

    fn system_control(&self, _op: &str, _arg: &Value) -> Result<Value> {
        Err(KratosError::NotConfigured("requested native system control is not available on this backend".into()))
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

/// Launch without going through a shell so spaces and `&` in URLs stay literal.
pub fn open_detached(target: &str, args: &[String]) -> Result<String> {
    if target.trim().is_empty() {
        return Err(KratosError::Denied("empty launch target".into()));
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = if Path::new(target).exists() {
            Command::new(target)
        } else if target.starts_with("http://") || target.starts_with("https://") {
            let mut c = Command::new("rundll32.exe");
            c.arg("url.dll,FileProtocolHandler").arg(target);
            c
        } else {
            Command::new("cmd")
        };
        if c.get_program() == "cmd" {
            c.args(["/C", "start", "", target]);
        }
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
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| KratosError::Backend(format!("shell spawn failed: {e}")))?;
    let start = Instant::now();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        use std::io::Read;
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.take(128 * 1024).read_to_end(&mut stdout);
        }
        stdout
    });
    let err_handle = std::thread::spawn(move || {
        use std::io::Read;
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.take(64 * 1024).read_to_end(&mut stderr);
        }
        stderr
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = out_handle.join().unwrap_or_default();
    let err = err_handle.join().unwrap_or_default();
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
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Portable host used by tests and headless `kratos capabilities`.
pub struct PortableHooks {
    pub telemetry: Mutex<Telemetry>,
    pub desktop: PathBuf,
}

impl Default for PortableHooks {
    fn default() -> Self {
        let home = home_dir();
        let desktop = if home.join("Desktop").is_dir() { home.join("Desktop") } else { home.join("OneDrive/Desktop") };
        Self { telemetry: Mutex::new(Telemetry::new()), desktop }
    }
}

impl PlatformHooks for PortableHooks {
    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(Vec::new())
    }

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
            "desktop_dir" => Ok(Value::String(self.desktop.to_string_lossy().to_string())),
            _ => Err(KratosError::NotConfigured(format!("native control op `{op}` is unavailable on the portable hook"))),
        }
    }
}

pub fn proposed_action_summary(action: &Action) -> String {
    action.summary().to_string()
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
}

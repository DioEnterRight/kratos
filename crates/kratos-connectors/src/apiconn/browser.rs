//! Launching the user's own Chrome or Edge for a capture: a fresh, dedicated
//! profile folder under KRATOS's data dir (never the user's real profile),
//! DevTools on a random loopback port (`--remote-debugging-port=0`; the
//! browser writes the port it picked to `DevToolsActivePort`). The whole
//! process tree ends, and the temporary profile (with any sign-in cookies)
//! is deleted, when the session is dropped.

use crate::{CResult, ConnError};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Prefix of capture profile folders (the only folders this module deletes).
pub const PROFILE_PREFIX: &str = "capture-";

/// Chrome, then Edge, in the usual install locations.
pub fn find_browser() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var).map(PathBuf::from) {
                candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
            }
        }
        for var in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var).map(PathBuf::from) {
                candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
            }
        }
    } else {
        for p in [
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// `DevToolsActivePort`: the port on line one, the browser target path on
/// line two → `ws://127.0.0.1:<port><path>`.
pub fn parse_devtools_active_port(text: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim);
    let port: u16 = lines.next()?.parse().ok().filter(|p| *p > 0)?;
    let path = lines.next().filter(|p| p.starts_with("/devtools/"))?;
    Some(format!("ws://127.0.0.1:{port}{path}"))
}

/// The browser flags of a capture session.
pub fn launch_args(profile: &Path) -> Vec<String> {
    vec![
        "--remote-debugging-port=0".into(),
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-sync".into(),
        "--disable-extensions".into(),
        "--disable-default-apps".into(),
        "--new-window".into(),
        "about:blank".into(),
    ]
}

/// A running capture browser.
pub struct BrowserSession {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::job::RunJob>,
    profile: PathBuf,
    pub ws_url: String,
}

impl BrowserSession {
    /// Start `exe` with a new profile folder `profile` (created here; its
    /// name must start with [`PROFILE_PREFIX`]) and wait for DevTools.
    pub fn launch(exe: &Path, profile: &Path, wait: Duration) -> CResult<Self> {
        let name_ok = profile.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(PROFILE_PREFIX));
        if !name_ok {
            return Err(ConnError::Denied("capture profile folders must be named capture-…".into()));
        }
        if profile.exists() {
            return Err(ConnError::Denied(format!("{} already exists", profile.display())));
        }
        std::fs::create_dir_all(profile).map_err(|e| ConnError::Transport(e.to_string()))?;
        let child = crate::rights::command(exe)
            .args(launch_args(profile))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| ConnError::Transport(format!("could not start {}: {e}", exe.display())))?;
        #[cfg(windows)]
        let job = crate::job::RunJob::new().filter(|j| j.adopt(&child));
        let mut session = Self {
            child,
            #[cfg(windows)]
            job,
            profile: profile.to_path_buf(),
            ws_url: String::new(),
        };
        let file = profile.join("DevToolsActivePort");
        let end = Instant::now() + wait;
        while Instant::now() < end {
            if let Some(url) = std::fs::read_to_string(&file).ok().and_then(|t| parse_devtools_active_port(&t)) {
                session.ws_url = url;
                return Ok(session);
            }
            if let Ok(Some(status)) = session.child.try_wait() {
                return Err(ConnError::Transport(format!("the browser exited at start ({status})")));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err(ConnError::Timeout(wait.as_secs()))
    }
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.terminate();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Files stay locked for a moment after the processes end.
        for _ in 0..20 {
            match std::fs::remove_dir_all(&self.profile) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(Duration::from_millis(150)),
            }
        }
        tracing::warn!("could not delete the capture profile {}", self.profile.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devtools_port_file_is_parsed() {
        assert_eq!(
            parse_devtools_active_port("51234\n/devtools/browser/0a1b\n").as_deref(),
            Some("ws://127.0.0.1:51234/devtools/browser/0a1b")
        );
        assert!(parse_devtools_active_port("0\n/devtools/browser/x").is_none());
        assert!(parse_devtools_active_port("abc\n/devtools/x").is_none());
        assert!(parse_devtools_active_port("9222").is_none());
        assert!(parse_devtools_active_port("9222\n/etc/passwd").is_none());
    }

    #[test]
    fn launch_uses_a_dedicated_profile_and_a_random_port() {
        let args = launch_args(Path::new("D:/data/connectors/capture/capture-shop-1"));
        assert!(args.contains(&"--remote-debugging-port=0".to_string()));
        assert!(args.iter().any(|a| a.starts_with("--user-data-dir=") && a.contains("capture-shop-1")));
        let dir = tempfile::tempdir().unwrap();
        let bad = BrowserSession::launch(Path::new("nope.exe"), &dir.path().join("profile"), Duration::from_millis(10));
        assert!(matches!(bad, Err(ConnError::Denied(_))), "only capture-… folders are ever created (and deleted)");
    }
}

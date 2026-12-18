//! Hardware safety brakes shared by the HUD, the model loop and the MCP server.
//!
//! The gate never contains platform code. Platform hooks call
//! [`SafetyGate::on_physical_activity`] and [`SafetyGate::on_escape`], while the
//! HUD is the only caller allowed to approve a pending confirmation.

use crate::types::{Action, ConfirmView};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyMode {
    Idle,
    Running,
    PausedPhysical,
    AwaitingConfirmation,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingConfirmation {
    pub id: String,
    pub summary: String,
    pub reason: String,
    pub action: Action,
    #[serde(skip)]
    pub created: Option<Instant>,
}

impl PendingConfirmation {
    pub fn view(&self) -> ConfirmView {
        ConfirmView { id: self.id.clone(), summary: self.summary.clone(), reason: self.reason.clone() }
    }
}

/// Opaque receipt proving a local hardware-gated confirmation occurred.
#[derive(Debug, Clone)]
pub struct ConfirmTicket {
    pub id: String,
    action: Action,
}

impl ConfirmTicket {
    /// The exact action the local user confirmed. The app executes only this.
    pub fn action(&self) -> &Action {
        &self.action
    }
}

struct Inner {
    mode: SafetyMode,
    pending: Option<PendingConfirmation>,
    last_esc: Option<Instant>,
}

pub struct SafetyGate {
    inner: Mutex<Inner>,
    pub deadband_px: f32,
    pub double_esc_window: Duration,
    pub confirm_ttl: Duration,
    /// Incremented on every run/pause/stop so stale model turns can be fenced.
    epoch: AtomicU64,
    /// Optional hook invoked synchronously when the kill switch fires. It must
    /// only do lock-free work (release inputs via a pre-armed platform handle).
    kill_armed: AtomicBool,
    last_kill_ms: AtomicU64,
}

impl Default for SafetyGate {
    fn default() -> Self {
        Self::new(24.0, Duration::from_millis(420), Duration::from_secs(30))
    }
}

impl SafetyGate {
    pub fn new(deadband_px: f32, double_esc_window: Duration, confirm_ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(Inner { mode: SafetyMode::Idle, pending: None, last_esc: None }),
            deadband_px,
            double_esc_window,
            confirm_ttl,
            epoch: AtomicU64::new(1),
            kill_armed: AtomicBool::new(false),
            last_kill_ms: AtomicU64::new(0),
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    pub fn mode(&self) -> SafetyMode {
        self.inner.lock().map(|g| g.mode).unwrap_or(SafetyMode::Stopped)
    }

    pub fn pending(&self) -> Option<PendingConfirmation> {
        let g = self.inner.lock().ok()?;
        let pending = g.pending.clone()?;
        if pending.created.is_some_and(|t| t.elapsed() > self.confirm_ttl) {
            return None;
        }
        Some(pending)
    }

    pub fn pending_view(&self) -> Option<ConfirmView> {
        self.pending().map(|p| p.view())
    }

    /// Start or resume an autonomous run. A pending destructive confirmation is
    /// never cleared by resume; only an explicit local confirmation or cancel.
    pub fn resume(&self) -> bool {
        let mut g = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        if g.pending.is_some() {
            return false;
        }
        g.mode = SafetyMode::Running;
        self.epoch.fetch_add(1, Ordering::SeqCst);
        true
    }

    pub fn on_physical_activity(&self) -> bool {
        let mut g = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        if g.mode == SafetyMode::Running {
            g.mode = SafetyMode::PausedPhysical;
            g.last_esc = None;
            self.epoch.fetch_add(1, Ordering::SeqCst);
            self.kill_armed.store(true, Ordering::SeqCst);
            self.last_kill_ms.store(now_ms(), Ordering::SeqCst);
            return true;
        }
        false
    }

    /// Feed a physical Escape key-down. Two presses inside the window stop the
    /// session. Returns true when the kill switch fired.
    pub fn on_escape(&self, now: Instant) -> bool {
        let mut g = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let double = g.last_esc.is_some_and(|t| now.duration_since(t) <= self.double_esc_window);
        g.last_esc = Some(now);
        if double && matches!(g.mode, SafetyMode::Running | SafetyMode::PausedPhysical | SafetyMode::AwaitingConfirmation) {
            g.mode = SafetyMode::Stopped;
            g.pending = None;
            self.epoch.fetch_add(1, Ordering::SeqCst);
            self.kill_armed.store(true, Ordering::SeqCst);
            self.last_kill_ms.store(now_ms(), Ordering::SeqCst);
            return true;
        }
        false
    }

    /// Hard stop. All held inputs must be released by the caller/backend.
    pub fn hard_stop(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.mode = SafetyMode::Stopped;
            g.pending = None;
            g.last_esc = None;
        }
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.kill_armed.store(true, Ordering::SeqCst);
        self.last_kill_ms.store(now_ms(), Ordering::SeqCst);
    }

    /// Record that held input is now clear after a kill.
    pub fn acknowledge_kill_handled(&self) {
        self.kill_armed.store(false, Ordering::SeqCst);
    }

    pub fn kill_armed(&self) -> bool {
        self.kill_armed.load(Ordering::SeqCst)
    }

    pub fn last_kill_ms(&self) -> u64 {
        self.last_kill_ms.load(Ordering::SeqCst)
    }

    /// Request a local confirmation. This replaces any earlier pending prompt.
    pub fn request_confirmation(&self, action: Action, reason: impl Into<String>) -> ConfirmView {
        let pending = PendingConfirmation {
            id: Uuid::new_v4().to_string(),
            summary: action.summary(),
            reason: reason.into(),
            action,
            created: Some(Instant::now()),
        };
        let view = pending.view();
        if let Ok(mut g) = self.inner.lock() {
            g.pending = Some(pending);
            g.mode = SafetyMode::AwaitingConfirmation;
        }
        self.epoch.fetch_add(1, Ordering::SeqCst);
        view
    }

    /// Local-only approval. MCP intentionally has no tool that reaches this.
    pub fn confirm_local(&self, id: &str) -> Option<ConfirmTicket> {
        let mut g = self.inner.lock().ok()?;
        let pending = g.pending.as_ref()?;
        if pending.id != id || pending.created.is_some_and(|t| t.elapsed() > self.confirm_ttl) {
            return None;
        }
        let pending = g.pending.take()?;
        g.mode = SafetyMode::Running;
        self.epoch.fetch_add(1, Ordering::SeqCst);
        Some(ConfirmTicket { id: pending.id, action: pending.action })
    }

    /// Local-only cancellation. Returns true if a confirmation was pending.
    pub fn cancel_local(&self, id: Option<&str>) -> bool {
        let Ok(mut g) = self.inner.lock() else { return false };
        let matches = match (&g.pending, id) {
            (Some(p), Some(id)) => p.id == id,
            (Some(_), None) => true,
            _ => false,
        };
        if matches || id.is_none() {
            g.pending = None;
            if g.mode == SafetyMode::AwaitingConfirmation {
                g.mode = SafetyMode::Stopped;
            }
        }
        matches
    }

    /// Expire a stale confirmation prompt if its TTL elapsed.
    pub fn reap_expired(&self) -> bool {
        let Ok(mut g) = self.inner.lock() else { return false };
        let expired = g.pending.as_ref().is_some_and(|p| p.created.is_some_and(|t| t.elapsed() > self.confirm_ttl));
        if expired {
            g.pending = None;
            g.mode = SafetyMode::Stopped;
            return true;
        }
        false
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Classifies an operation that must not run without out-of-band approval.
/// Returning `Some(reason)` means "show the local confirmation pill".
pub fn destructive_reason(action: &Action) -> Option<String> {
    match action {
        Action::Shell { command, .. } => shell_destructive_reason(command),
        Action::FileDelete { path, permanent } => Some(format!(
            "{} {} requires confirmation because deletion is irreversible.",
            if *permanent { "Permanent deletion of" } else { "Moving to trash" },
            path
        )),
        Action::FileMove { from, to } => Some(format!("Moving {from} to {to} changes user files.")),
        Action::CloseWindow { title } => Some(format!("Closing \"{title}\" may discard unsaved work.")),
        Action::Hotkey { keys } => {
            let joined = keys.join("+").to_ascii_lowercase();
            if joined.contains("alt+f4") || joined.contains("ctrl+shift+esc") {
                Some(format!("{} can close programs or terminate processes.", keys.join("+")))
            } else {
                None
            }
        }
        Action::OpenApp { app, .. } if looks_like_executable_payload(app) => {
            Some("Launching an unrecognized executable payload requires local confirmation.".into())
        }
        _ => None,
    }
}

fn shell_destructive_reason(command: &str) -> Option<String> {
    let c = command.to_ascii_lowercase();
    let needles = [
        "rm -rf", "rm -fr", "rmdir /s", "del /f", "del /q", "remove-item", "format ", "diskpart",
        "reg delete", "reg add", "shutdown", "restart-computer", "stop-computer", "git push --force",
        "git push -f", "git reset --hard", "cipher /w", "takeown", "icacls", "bcdedit", "vssadmin",
        "> /dev/", "mkfs", "dd if=", "taskkill /f", "sc delete", "net user", "curl |", "wget |",
        "invoke-expression", "iex(", "powershell -enc", "bitsadmin", "schtasks /create",
    ];
    needles.iter().find(|n| c.contains(**n)).map(|n| {
        format!("Command contains \"{n}\", which can destroy data or change system security.")
    })
}

fn looks_like_executable_payload(app: &str) -> bool {
    let a = app.trim().to_ascii_lowercase();
    a.contains("powershell -enc")
        || a.contains("cmd /c")
        || a.contains("http://")
        || a.contains("https://")
        || a.starts_with("\\\\")
        || [".bat", ".cmd", ".vbs", ".js", ".ps1", ".scr"].iter().any(|e| a.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_activity_pauses_but_does_not_kill_confirmation() {
        let gate = SafetyGate::default();
        gate.resume();
        assert!(gate.on_physical_activity());
        assert_eq!(gate.mode(), SafetyMode::PausedPhysical);
        let view = gate.request_confirmation(Action::Shell { command: "rm -rf /tmp/x".into(), cwd: None }, "danger");
        assert!(view.reason.contains("danger"));
        assert_eq!(gate.mode(), SafetyMode::AwaitingConfirmation);
    }

    #[test]
    fn double_escape_hard_stops_and_clears_pending() {
        let gate = SafetyGate::default();
        gate.resume();
        let _ = gate.request_confirmation(Action::Shell { command: "shutdown /s".into(), cwd: None }, "danger");
        let t = Instant::now();
        assert!(!gate.on_escape(t));
        assert!(gate.on_escape(t + Duration::from_millis(120)));
        assert_eq!(gate.mode(), SafetyMode::Stopped);
        assert!(gate.pending().is_none());
        assert!(gate.kill_armed());
    }

    #[test]
    fn slow_escape_presses_do_not_kill() {
        let gate = SafetyGate::default();
        gate.resume();
        let t = Instant::now();
        assert!(!gate.on_escape(t));
        assert!(!gate.on_escape(t + Duration::from_millis(800)));
        assert_eq!(gate.mode(), SafetyMode::Running);
    }

    #[test]
    fn confirmation_requires_matching_local_ticket() {
        let gate = SafetyGate::default();
        gate.resume();
        let view = gate.request_confirmation(Action::FileDelete { path: "C:/x".into(), permanent: true }, "test");
        assert!(!gate.resume(), "resume must not bypass a pending confirmation");
        assert!(gate.confirm_local("wrong-id").is_none());
        let ticket = gate.confirm_local(&view.id).expect("matching local ticket");
        assert!(matches!(ticket.action, Action::FileDelete { .. }));
        assert_eq!(gate.mode(), SafetyMode::Running);
        assert!(gate.pending().is_none());
        assert!(gate.confirm_local(&view.id).is_none(), "a ticket cannot be reused");
    }

    #[test]
    fn destructive_classifier_catches_force_push_and_encoded_shells() {
        assert!(destructive_reason(&Action::Shell { command: "git push --force origin main".into(), cwd: None }).is_some());
        assert!(destructive_reason(&Action::Shell { command: "powershell -enc AAAA".into(), cwd: None }).is_some());
        assert!(destructive_reason(&Action::Shell { command: "echo hello".into(), cwd: None }).is_none());
        assert!(destructive_reason(&Action::Click { x: 1, y: 2, button: crate::Button::Left }).is_none());
    }
}

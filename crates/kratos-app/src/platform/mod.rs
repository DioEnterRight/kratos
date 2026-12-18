//! Platform layer: the `PlatformHooks` implementation the rest of the app
//! talks to. Portable behaviour (shell, telemetry, child-process launch) is
//! shared; hardware features are added by the OS-specific module.
//!
//! Windows-specific code lives in `windows.rs` and is compiled only for
//! `cfg(windows)`; it is type-checked with
//! `cargo check --target x86_64-pc-windows-msvc`.

#[cfg(target_os = "windows")]
pub(crate) mod windows;

use kratos_actions::{PlatformHooks, PortableHooks};
use kratos_core::{HealthCheck, KratosError, Result};
use serde_json::{json, Value};

/// The compile target this binary was built for, as a friendly label.
pub fn target_label() -> &'static str {
    #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(not(all(target_os = "windows", target_pointer_width = "64")))]
    {
        if cfg!(windows) {
            "windows (non-x64)"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        }
    }
}

/// Native platform hooks: portable base plus per-OS hardware features.
#[derive(Default)]
pub struct NativeHooks {
    base: PortableHooks,
}

impl NativeHooks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Static description of the host, safe to print in `doctor --json`.
    pub fn host_info() -> Value {
        json!({
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "family": std::env::consts::FAMILY,
            "target": target_label(),
            "native_windows": cfg!(target_os = "windows"),
            "pid": std::process::id(),
            "kratos_version": env!("CARGO_PKG_VERSION"),
        })
    }
}

impl PlatformHooks for NativeHooks {
    fn open_target(&self, target: &str, args: &[String]) -> Result<String> {
        self.base.open_target(target, args)
    }

    fn run_shell(&self, command: &str, cwd: Option<&str>) -> Result<String> {
        self.base.run_shell(command, cwd)
    }

    fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
        match op {
            "snapshot" | "processes" | "desktop_dir" => self.base.system_control(op, arg),
            "host_info" => Ok(Self::host_info()),
            #[cfg(target_os = "windows")]
            "media" | "power_plan" | "trim_working_set" | "speak" | "act" | "list_windows" | "window_control" | "clipboard" | "overlay"
            | "capture_screen" | "secret_store" | "secret_load" | "secret_remove" => windows::system_control(&self.base, op, arg),
            _ => Err(KratosError::NotConfigured(format!(
                "native control op `{op}` is not implemented on this backend ({})",
                std::env::consts::OS
            ))),
        }
    }

    fn platform_checks(&self) -> Vec<HealthCheck> {
        let mut checks = vec![HealthCheck::ok(
            "platform",
            "Platform backend",
            format!("{} ({})", target_label(), if cfg!(target_os = "windows") { "native Windows hooks loaded" } else { "portable hooks; input capture/hooks are Windows-only" }),
        )];
        #[cfg(target_os = "windows")]
        checks.extend(windows::platform_checks());
        checks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_info_lists_this_target() {
        let info = NativeHooks::host_info();
        assert_eq!(info["target"], target_label());
        assert_eq!(info["kratos_version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn host_info_and_checks_work_through_the_trait() {
        let hooks = NativeHooks::new();
        let info = hooks.system_control("host_info", &Value::Null).unwrap();
        assert_eq!(info["os"], std::env::consts::OS);
        assert!(!hooks.platform_checks().is_empty());
    }

    #[test]
    fn snapshot_is_delegated_to_telemetry() {
        let hooks = NativeHooks::new();
        let snap = hooks.system_control("snapshot", &Value::Null).unwrap();
        assert!(snap.get("process_count").is_some());
    }
}

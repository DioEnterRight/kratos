//! Full access: KRATOS runs as administrator so Windows' UI isolation (UIPI)
//! never blocks its clicks and keys into elevated windows (Task Manager,
//! installers, admin consoles), and its keyboard hook (push-to-talk, Esc Esc)
//! keeps working while one of them has focus.
//!
//! Turning it on costs one UAC prompt: the elevated `kratos full-access on`
//! registers the Task Scheduler task `KRATOS\FullAccess` (run level highest,
//! started on demand only). From then on every normal launch hands over to
//! that task, which starts KRATOS elevated with no prompt. Turning it off
//! removes the task. Nothing system-wide changes: UAC, Defender, the firewall
//! and SmartScreen stay as they are, and every safety ask (payments, permanent
//! deletes, antivirus/firewall off, the hard stop) still applies. Only the
//! local SETTINGS switch or the console command changes it; MCP cannot.

use std::path::PathBuf;
use std::process::Command;

/// Task Scheduler path of the elevated launcher.
pub const TASK: &str = r"KRATOS\FullAccess";
/// Argument the task passes: this launch came through the elevated task.
pub const ELEVATED_FLAG: &str = "--elevated";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn schtasks(args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("schtasks.exe");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
}

/// True when this process runs with an elevated (administrator) token.
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process; the token handle is closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut len = 0u32;
    // SAFETY: `info` is a TOKEN_ELEVATION and its size is passed.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut info as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    // SAFETY: `token` came from OpenProcessToken above.
    unsafe { CloseHandle(token) };
    ok != 0 && info.TokenIsElevated != 0
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Last answer of [enabled]: 0 = not asked yet, 1 = off, 2 = on.
static KNOWN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// True when the elevated launcher task is registered (full access is on). Asks Task Scheduler.
pub fn enabled() -> bool {
    let on = schtasks(&["/Query", "/TN", TASK]).map(|o| o.status.success()).unwrap_or(false);
    KNOWN.store(if on { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    on
}

/// [enabled] without a new Task Scheduler query once it has been asked (SETTINGS snapshots).
pub fn cached() -> bool {
    match KNOWN.load(std::sync::atomic::Ordering::Relaxed) {
        0 => enabled(),
        k => k == 2,
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The task definition: this user, interactive, highest run level, on demand only.
pub fn task_xml(exe: &str, user: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>KRATOS full access: starts KRATOS as administrator without a prompt. Remove it with: kratos full-access off</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{flag}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        user = xml_escape(user),
        exe = xml_escape(exe),
        flag = ELEVATED_FLAG,
    )
}

fn current_user() -> String {
    let name = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{name}"),
        _ => name,
    }
}

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("cannot find kratos.exe: {e}"))
}

/// Register the task. Needs an elevated process.
pub fn install() -> Result<(), String> {
    if !is_elevated() {
        return Err("registering full access needs administrator rights".into());
    }
    let exe = exe_path()?;
    let xml = task_xml(&exe.display().to_string(), &current_user());
    let file = std::env::temp_dir().join(format!("kratos-fullaccess-{}.xml", std::process::id()));
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&file, bytes).map_err(|e| format!("writing the task definition: {e}"))?;
    let out = schtasks(&["/Create", "/F", "/TN", TASK, "/XML", &file.display().to_string()]);
    let _ = std::fs::remove_file(&file);
    let out = out.map_err(|e| format!("running schtasks: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("schtasks refused: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Remove the task. Needs an elevated process (the task runs at the highest level).
pub fn remove() -> Result<(), String> {
    if !enabled() {
        return Ok(());
    }
    let out = schtasks(&["/Delete", "/F", "/TN", TASK]).map_err(|e| format!("running schtasks: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("schtasks refused: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Run `kratos full-access on|off` elevated (one UAC prompt) and wait for it.
#[cfg(windows)]
pub fn elevate_helper(on: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let exe = wide(&exe_path()?.display().to_string());
    let verb = wide("runas");
    let params = wide(if on { "full-access on" } else { "full-access off" });
    // SAFETY: zeroed SHELLEXECUTEINFOW is a valid "all defaults" value; cbSize is set below.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = exe.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: every string pointer outlives the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err("administrator approval was declined".into());
    }
    if info.hProcess.is_null() {
        return Err("the elevated helper did not start".into());
    }
    let mut code = 1u32;
    // SAFETY: hProcess is a live process handle (SEE_MASK_NOCLOSEPROCESS); closed below.
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
    }
    if code == 0 {
        Ok(())
    } else {
        Err(format!("the elevated helper failed (exit {code})"))
    }
}

#[cfg(not(windows))]
pub fn elevate_helper(_on: bool) -> Result<(), String> {
    Err("full access is a Windows feature".into())
}

fn handoff_file() -> PathBuf {
    crate::logging::log_dir().join("elevated-launch")
}

/// Start the elevated KRATOS through the task. `startup` = this was the sign-in launch.
/// Returns false when the task could not run (the caller then starts normally).
pub fn hand_off(startup: bool) -> bool {
    let _ = std::fs::write(handoff_file(), if startup { "startup" } else { "normal" });
    match schtasks(&["/Run", "/TN", TASK]) {
        Ok(out) if out.status.success() => true,
        _ => {
            let _ = std::fs::remove_file(handoff_file());
            false
        }
    }
}

/// Read (and clear) what the launch that handed over asked for: true = sign-in launch.
pub fn take_handoff() -> bool {
    let path = handoff_file();
    let startup = std::fs::read_to_string(&path).map(|s| s.trim() == "startup").unwrap_or(false);
    let _ = std::fs::remove_file(&path);
    startup
}

/// The SETTINGS switch (run on a worker thread). Returns the message to show.
/// `Ok(true)` = KRATOS should now restart elevated through the task.
pub fn switch(on: bool) -> Result<(String, bool), String> {
    if on {
        if !enabled() {
            if is_elevated() {
                install()?;
            } else {
                elevate_helper(true)?;
            }
        }
        if !enabled() {
            return Err("full access did not register".into());
        }
        if is_elevated() {
            Ok(("Full access on: KRATOS runs as administrator.".into(), false))
        } else {
            Ok(("Full access on: restarting KRATOS as administrator.".into(), true))
        }
    } else {
        if enabled() {
            if is_elevated() {
                remove()?;
            } else {
                elevate_helper(false)?;
            }
        }
        if enabled() {
            return Err("full access is still registered".into());
        }
        Ok(("Full access off: KRATOS runs normally from its next start.".into(), false))
    }
}

/// `kratos full-access on|off|status`.
pub fn command(action: &str) -> Result<String, String> {
    match action {
        "status" => Ok(format!(
            "full access: {} (this process {})",
            if enabled() { "on" } else { "off" },
            if is_elevated() { "elevated" } else { "not elevated" }
        )),
        "on" => {
            if is_elevated() {
                install()?;
            } else {
                elevate_helper(true)?;
            }
            Ok("full access on: KRATOS starts as administrator from now on".into())
        }
        "off" => {
            if is_elevated() {
                remove()?;
            } else {
                elevate_helper(false)?;
            }
            Ok("full access off".into())
        }
        other => Err(format!("unknown action `{other}` (on, off or status)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_xml_runs_highest_on_demand_and_escapes_paths() {
        let xml = task_xml(r"D:\a&b\kratos.exe", r"PC\Dex");
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains(r"<Command>D:\a&amp;b\kratos.exe</Command>"));
        assert!(xml.contains("<Arguments>--elevated</Arguments>"));
        assert!(xml.contains(r"<UserId>PC\Dex</UserId>"));
        assert!(!xml.contains("<Triggers>"), "on demand only: never starts by itself");
    }

    #[test]
    fn unknown_action_is_refused() {
        assert!(command("maybe").is_err());
    }
}

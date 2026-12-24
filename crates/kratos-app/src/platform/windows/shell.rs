//! Launching apps, documents, folders and URIs through `ShellExecuteExW`.
//!
//! Bare program names are resolved the way Windows does it for the Run
//! dialog — `App Paths` registrations (per-user, then machine) and `PATH`
//! with `PATHEXT` — before falling back to the shell itself. Arguments are
//! quoted with the `CommandLineToArgvW` rules. The launch runs on a short
//! dedicated thread with an STA COM apartment, as shell extensions require.

use super::wide;
use crate::platform::logic::shellargs;
use kratos_core::{KratosError, Result};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::GetProcessId;
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Expand `%VARIABLES%` in a path.
pub fn expand_env(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let src = wide(text);
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `src` is NUL-terminated; the destination size is passed.
        let needed = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if needed == 0 {
            return text.to_string();
        }
        if needed <= buf.len() {
            return crate::platform::logic::from_wide(&buf);
        }
        buf.resize(needed, 0);
    }
}

/// Read a string value from the registry (REG_SZ or REG_EXPAND_SZ, unexpanded;
/// callers expand with [`expand_env`]).
fn reg_string(root: HKEY, subkey: &str, value: Option<&str>) -> Option<String> {
    let subkey = wide(subkey);
    let value = value.map(wide);
    let value_ptr = value.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    let mut size: u32 = 0;
    // SAFETY: size query with a null buffer.
    let rc = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            value_ptr,
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != 0 || size < 2 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `bytes` is the buffer capacity in bytes.
    let rc = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            value_ptr,
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut bytes,
        )
    };
    (rc == 0).then(|| crate::platform::logic::from_wide(&buf)).filter(|s| !s.trim().is_empty())
}

/// `App Paths` registration for `name` (`chrome`, `chrome.exe`, `excel`).
fn app_paths(name: &str) -> Option<PathBuf> {
    let file = if Path::new(name).extension().is_some() { name.to_string() } else { format!("{name}.exe") };
    let subkey = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{file}");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(value) = reg_string(root, &subkey, None) {
            let path = PathBuf::from(expand_env(&shellargs::exe_from_command(&value)));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// Search `PATH` for a program name using `PATHEXT`.
fn search_path(name: &str) -> Option<PathBuf> {
    let pathext = std::env::var("PATHEXT").unwrap_or_default();
    let candidates = shellargs::exe_candidates(name, &pathext);
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for candidate in &candidates {
            let full = dir.join(candidate);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

/// What ShellExecuteExW should open for `target`.
fn resolve(target: &str) -> String {
    let expanded = expand_env(target.trim());
    if shellargs::is_uri(&expanded) || shellargs::looks_like_path(&expanded) {
        return expanded;
    }
    app_paths(&expanded).or_else(|| search_path(&expanded)).map(|p| p.display().to_string()).unwrap_or(expanded)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Launch {
    pid: Option<u32>,
}

/// `kratos.exe --open-with-normal-rights <file> <parameters> <folder or "">`: an elevated KRATOS
/// has this helper open things, so what the user asks for starts with the user's own rights.
const OPEN_FLAG: &str = "--open-with-normal-rights";
/// Marks a helper exit code as "opened"; the other bits are the process id, 0 = none. Windows
/// error codes and process ids stay far below it, crash codes above.
const OPENED: u32 = 0x4000_0000;

fn exit_code_of(outcome: std::result::Result<Launch, u32>) -> u32 {
    match outcome {
        Ok(launch) => OPENED | launch.pid.unwrap_or(0),
        Err(code) => code.clamp(1, OPENED - 1),
    }
}

fn outcome_of(exit_code: u32) -> std::result::Result<Launch, u32> {
    match exit_code & !(OPENED - 1) {
        OPENED => Ok(Launch { pid: Some(exit_code & (OPENED - 1)).filter(|p| *p != 0) }),
        _ => Err(exit_code),
    }
}

/// Second thing `main` does: be the [`OPEN_FLAG`] helper. `None` = a normal start.
pub fn open_if_asked() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next()? != OPEN_FLAG {
        return None;
    }
    let mut next = || args.next().unwrap_or_default();
    let (file, params, dir) = (next(), next(), next());
    let dir = (!dir.is_empty()).then_some(dir);
    Some(exit_code_of(launch(file, params, dir).unwrap_or(Err(1))) as i32)
}

/// Have the helper open `file`; the shell's rights first, our own without the administrator part otherwise.
fn launch_with_normal_rights(file: &str, params: &str, dir: Option<&str>) -> Result<std::result::Result<Launch, u32>> {
    use kratos_connectors::rights;
    let exe = std::env::current_exe().map_err(|e| KratosError::Backend(format!("cannot find kratos.exe: {e}")))?;
    let args = [OPEN_FLAG, file, params, dir.unwrap_or("")].map(str::to_string);
    let line = format!("\"{}\" {}", exe.display(), shellargs::join_args(&args));
    let code = match rights::run_as_desktop(&line) {
        Ok(code) => code,
        Err(e) => {
            tracing::warn!("opening without the desktop shell: {e}");
            let status = rights::command(&exe).args(&args).status();
            status.ok().and_then(|s| s.code()).ok_or_else(|| KratosError::Backend("could not start the launch helper".into()))? as u32
        }
    };
    Ok(outcome_of(code))
}

/// [`execute`] on a short-lived thread with the STA apartment ShellExecuteEx needs.
fn launch(file: String, params: String, dir: Option<String>) -> Result<std::result::Result<Launch, u32>> {
    std::thread::Builder::new()
        .name("kratos-shell".into())
        .spawn(move || {
            // SAFETY: STA apartment for this short-lived thread only, as
            // ShellExecuteEx requires; balanced below when it succeeded.
            let hr = unsafe { CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) };
            let result = execute(&file, &params, dir.as_deref());
            if hr >= 0 {
                // SAFETY: matches the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            result
        })
        .map_err(|e| KratosError::Backend(format!("cannot start the launcher thread: {e}")))?
        .join()
        .map_err(|_| KratosError::Backend("the launcher thread panicked".into()))
}

fn execute(file: &str, params: &str, dir: Option<&str>) -> std::result::Result<Launch, u32> {
    let file_w = wide(file);
    let params_w = wide(params);
    let dir_w = dir.map(wide);
    // SAFETY: a zeroed SHELLEXECUTEINFOW is a valid "all defaults" value.
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
    sei.lpFile = file_w.as_ptr();
    sei.lpParameters = if params.is_empty() { std::ptr::null() } else { params_w.as_ptr() };
    sei.lpDirectory = dir_w.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    sei.nShow = SW_SHOWNORMAL;
    // SAFETY: every pointer in `sei` refers to a NUL-terminated buffer that
    // outlives the call; the returned process handle is closed below.
    unsafe {
        if ShellExecuteExW(&mut sei) == 0 {
            return Err(GetLastError());
        }
        let pid = if sei.hProcess.is_null() {
            None
        } else {
            let pid = GetProcessId(sei.hProcess);
            CloseHandle(sei.hProcess);
            (pid != 0).then_some(pid)
        };
        Ok(Launch { pid })
    }
}

/// Open an app, file, folder or URI with the user's default handler.
pub fn shell_open(target: &str, args: &[String]) -> Result<String> {
    let target = target.trim();
    if target.is_empty() {
        return Err(KratosError::Denied("empty launch target".into()));
    }
    let file = resolve(target);
    let params = shellargs::join_args(args);
    // Programs start in their own folder, like a Start-menu shortcut.
    let dir = {
        let p = Path::new(&file);
        let is_program = p.extension().is_some_and(|e| ["exe", "com", "bat", "cmd"].iter().any(|x| e.eq_ignore_ascii_case(x)));
        if is_program && p.is_absolute() {
            p.parent().map(|d| d.display().to_string())
        } else {
            None
        }
    };
    let outcome = if kratos_connectors::rights::lowering() {
        launch_with_normal_rights(&file, &params, dir.as_deref())?
    } else {
        launch(file, params, dir)?
    };
    match outcome {
        Ok(Launch { pid: Some(pid) }) => Ok(format!("Launched {target} (pid {pid})")),
        Ok(Launch { pid: None }) => Ok(format!("Opened {target}")),
        Err(code) => Err(match code {
            2 | 3 | 1155 | 1223 => KratosError::Denied(shellargs::shell_error_message(code, target)),
            _ => KratosError::Backend(shellargs::shell_error_message(code, target)),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_exit_code_carries_the_outcome() {
        for outcome in [Ok(Launch { pid: Some(4321) }), Ok(Launch { pid: None }), Err(2), Err(1223)] {
            assert_eq!(outcome_of(exit_code_of(outcome)), outcome);
        }
        assert_eq!(outcome_of(0), Err(0), "a helper that never got there did not open anything");
        assert_eq!(outcome_of(0xC000_0005), Err(0xC000_0005), "a crash is not a launch");
    }
}

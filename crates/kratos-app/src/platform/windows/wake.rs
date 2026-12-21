//! Wake & startup natives: the Start-with-Windows approval flag, the
//! foreground app for the activity log, Windows' animation setting, the
//! start-up priority and the click-through wake overlay window style.

use crate::platform::logic::wide;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, SystemParametersInfoW, GWL_EXSTYLE, HWND_TOPMOST, LWA_ALPHA, SPI_GETCLIENTAREAANIMATION, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

/// Read a value of an HKCU key (`None` when the key or value is missing).
fn read_value(key_path: &str, name: &str) -> Option<Vec<u8>> {
    let path = wide(key_path);
    let value = wide(name);
    let mut key: HKEY = null_mut();
    // SAFETY: opens a per-user key read-only; closed below on every path.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) };
    if rc != 0 {
        return None;
    }
    let mut len: u32 = 0;
    // SAFETY: size query (null data pointer) on the opened key.
    let rc = unsafe { RegQueryValueExW(key, value.as_ptr(), null_mut(), null_mut(), null_mut(), &mut len) };
    let out = if rc == 0 && len > 0 && len < 64 * 1024 {
        let mut buf = vec![0u8; len as usize];
        // SAFETY: `buf` holds `len` bytes, the size the API reported.
        let rc = unsafe { RegQueryValueExW(key, value.as_ptr(), null_mut(), null_mut(), buf.as_mut_ptr(), &mut len) };
        (rc == 0).then(|| {
            buf.truncate(len as usize);
            buf
        })
    } else {
        None
    };
    // SAFETY: the key was opened above.
    unsafe { RegCloseKey(key) };
    out
}

/// The command stored in the Run entry (`None` = no entry).
pub fn run_command(value_name: &str) -> Option<String> {
    let raw = read_value(RUN_KEY, value_name)?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
    Some(String::from_utf16_lossy(&units))
}

/// Task Manager › Startup apps state of the entry: `Some(false)` when the user
/// disabled it there, `Some(true)` when enabled, `None` when never touched.
pub fn startup_approved(value_name: &str) -> Option<bool> {
    let raw = read_value(APPROVED_KEY, value_name)?;
    raw.first().map(|b| crate::startup::approved_byte(*b))
}

/// Executable stem and window title of the foreground window.
pub fn foreground_app() -> Option<(String, String)> {
    // SAFETY: plain query; may return null.
    let hwnd: HWND = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let mut title = [0u16; 512];
    // SAFETY: the buffer length is passed; the API NUL-terminates within it.
    let n = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
    let title = String::from_utf16_lossy(&title[..n.max(0) as usize]);
    let mut pid: u32 = 0;
    // SAFETY: writes the owning process id into `pid`.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let mut exe = String::new();
    if pid != 0 {
        // SAFETY: limited query access; the handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !process.is_null() {
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            // SAFETY: `len` is the buffer capacity in characters; updated to the written length.
            let ok = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
            if ok != 0 {
                exe = String::from_utf16_lossy(&buf[..len as usize]);
            }
            // SAFETY: opened above.
            unsafe { CloseHandle(process) };
        }
    }
    let stem = std::path::Path::new(&exe).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    (!stem.is_empty() || !title.is_empty()).then_some((stem, title))
}

/// Settings › Accessibility › Visual effects › Animation effects.
pub fn client_area_animation() -> Option<bool> {
    let mut on: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a BOOL into `on`.
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut on as *mut i32).cast(), 0) };
    (ok != 0).then_some(on != 0)
}

/// Below-normal priority while a sign-in launch settles (other start-up apps first).
pub fn set_background_priority(background: bool) -> bool {
    let class = if background { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
    // SAFETY: the pseudo handle of this process; no ownership involved.
    unsafe { SetPriorityClass(GetCurrentProcess(), class) != 0 }
}

/// The wake overlay: topmost, click-through, never activated, out of Alt+Tab.
/// `WS_EX_LAYERED` (needed for `WS_EX_TRANSPARENT` hit-testing) gets a fully
/// opaque layer alpha so the composition visual shows exactly as rendered.
pub fn make_click_through(hwnd: isize) -> bool {
    let hwnd = hwnd as HWND;
    if hwnd.is_null() {
        return false;
    }
    let wanted = (WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST) as isize;
    // SAFETY: `hwnd` is a window of this process (the overlay just created).
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | wanted);
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    true
}

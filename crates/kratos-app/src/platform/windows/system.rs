//! Process-level services: message boxes, the single-HUD guard, capture
//! exclusion, sign-in startup, locale and DPI awareness.

use super::wide;
use crate::platform::logic::from_wide;
use crate::platform::HUD_WINDOW_CLASS;
use kratos_core::{KratosError, Result};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND};
use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, GetCurrentProcessId, ResetEvent, SetEvent, WaitForSingleObject};
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, FindWindowW, GetWindowThreadProcessId, IsIconic, MessageBoxW, PostMessageW, RegisterWindowMessageW,
    SetForegroundWindow, SetWindowDisplayAffinity, ShowWindow, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    SW_RESTORE, SW_SHOW, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Kratos";
const SINGLETON: &str = "Local\\KratosHudSingleton";
/// Named manual-reset event shared by every KRATOS process of this session
/// (HUD, `kratos mcp`, CLI): signalled on a hard stop, reset only locally.
const HARD_STOP_EVENT: &str = "Local\\KratosHardStop";

/// Show a native, top-most message box (blocks until dismissed).
pub fn message_box(title: &str, text: &str, error: bool) {
    let (title, text) = (wide(title), wide(text));
    let icon = if error { MB_ICONERROR } else { MB_ICONINFORMATION };
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | icon | MB_SETFOREGROUND | MB_TOPMOST) };
}

/// The named mutex owned for the life of the HUD process (stored as an
/// integer so the static is `Send + Sync`; it is never closed).
static INSTANCE: OnceLock<isize> = OnceLock::new();

/// Claim the single HUD instance (`Local\KratosHudSingleton`). Returns false
/// when another HUD in this session already owns it.
pub fn claim_hud_instance() -> bool {
    if INSTANCE.get().is_some() {
        return true;
    }
    let name = wide(SINGLETON);
    // SAFETY: plain named-mutex creation; the handle is either leaked into
    // INSTANCE for the process lifetime or closed right here.
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if handle.is_null() {
            // Cannot tell: do not block the user from opening the HUD.
            tracing::warn!("CreateMutexW failed for the HUD singleton: {}", std::io::Error::last_os_error());
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return false;
        }
        let _ = INSTANCE.set(handle as isize);
    }
    true
}

/// Find the running HUD by window class and bring it to the front.
pub fn activate_existing_hud() -> bool {
    let class = wide(HUD_WINDOW_CLASS);
    // SAFETY: FindWindowW with a NUL-terminated class name and no title.
    let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `hwnd` was just returned by FindWindowW; the calls only change
    // its show state and z-order. A freshly launched process owns the
    // foreground right, so SetForegroundWindow is allowed here.
    unsafe {
        ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }
    true
}

/// Post `KRATOS.Quit` to the HUD window of this very process: the same way out
/// the installer uses. False when this process has no HUD.
pub fn ask_own_hud_to_quit() -> bool {
    let class = wide(HUD_WINDOW_CLASS);
    let quit = wide("KRATOS.Quit");
    let mut pid = 0;
    // SAFETY: NUL-terminated names, an out-parameter that outlives the call, and a
    // parameterless message to our own window.
    unsafe {
        let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid != GetCurrentProcessId() {
            return false;
        }
        PostMessageW(hwnd, RegisterWindowMessageW(quit.as_ptr()), 0, 0) != 0
    }
}

/// Keep a window out of screenshots, recordings and screen sharing
/// (`WDA_EXCLUDEFROMCAPTURE`, falling back to `WDA_MONITOR` on old builds).
pub fn exclude_from_capture(hwnd: isize) -> bool {
    let hwnd = hwnd as HWND;
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: the caller passes a window handle of this process.
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 || SetWindowDisplayAffinity(hwnd, WDA_MONITOR) != 0 }
}

/// Register (or remove) `"<exe>" --startup` under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (no admin needed).
pub fn set_startup(exe: &str, enabled: bool) -> Result<String> {
    let key_path = wide(RUN_KEY);
    let value_name = wide(RUN_VALUE);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: opens (or creates) a per-user key; `key` is closed below on every path.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_path.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(KratosError::Backend(format!("cannot open HKCU\\{RUN_KEY} (error {rc})")));
    }
    let result = if enabled {
        let command = crate::startup::startup_command(exe);
        let data = wide(&command);
        // SAFETY: REG_SZ data is the NUL-terminated UTF-16 buffer; the byte
        // length includes the terminator as the API requires.
        let rc = unsafe { RegSetValueExW(key, value_name.as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32) };
        if rc == 0 {
            Ok(format!("Startup enabled: {command}"))
        } else {
            Err(KratosError::Backend(format!("cannot write the startup value (error {rc})")))
        }
    } else {
        // SAFETY: deletes one value of the opened key.
        let rc = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
        match rc {
            0 => Ok("Startup disabled.".to_string()),
            // ERROR_FILE_NOT_FOUND: it was already off.
            2 => Ok("Startup was already disabled.".to_string()),
            other => Err(KratosError::Backend(format!("cannot remove the startup value (error {other})"))),
        }
    };
    // SAFETY: closes the key opened above.
    unsafe { RegCloseKey(key) };
    result
}

/// The user's locale as a BCP-47 tag, e.g. `en-IN`.
pub fn locale() -> Result<String> {
    let mut buf = [0u16; 85];
    // SAFETY: the buffer holds LOCALE_NAME_MAX_LENGTH (85) UTF-16 units.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return Err(KratosError::Backend(format!("GetUserDefaultLocaleName failed: {}", std::io::Error::last_os_error())));
    }
    Ok(from_wide(&buf))
}

/// Make the process per-monitor DPI aware (v2) so every coordinate in this
/// backend is a physical pixel. Harmless when the manifest or winit already
/// did it (the call then fails with access denied and changes nothing).
pub fn ensure_dpi_awareness() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        // SAFETY: process-wide setting with a predefined context constant.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    });
}

/// Handle of the session-wide hard-stop event (stored as an integer because
/// raw handles are not `Sync`). `None` when the event cannot be created.
fn hard_stop_event() -> Option<usize> {
    static EVENT: OnceLock<Option<usize>> = OnceLock::new();
    *EVENT.get_or_init(|| {
        let name = wide(HARD_STOP_EVENT);
        // SAFETY: creates (or opens) a named manual-reset event, initially
        // non-signalled; the handle lives for the rest of the process.
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        (!handle.is_null()).then_some(handle as usize)
    })
}

/// Raise (`true`) or clear (`false`) the session-wide hard-stop latch so other
/// KRATOS processes (`kratos mcp`, CLI runs) halt too. Returns false when the
/// event is unavailable.
pub fn set_global_stop(active: bool) -> bool {
    let Some(handle) = hard_stop_event() else {
        return false;
    };
    // SAFETY: the handle came from CreateEventW above and is never closed.
    unsafe {
        if active {
            SetEvent(handle as _) != 0
        } else {
            ResetEvent(handle as _) != 0
        }
    }
}

/// Whether any KRATOS process of this session latched a hard stop that has
/// not been cleared locally yet.
#[cfg_attr(test, allow(dead_code))]
pub fn global_stop_active() -> bool {
    let Some(handle) = hard_stop_event() else {
        return false;
    };
    // SAFETY: zero-timeout wait on our own event handle.
    unsafe { WaitForSingleObject(handle as _, 0) == WAIT_OBJECT_0 }
}

//! Process-level services: message boxes, the single-HUD guard, capture
//! exclusion, sign-in startup, locale and DPI awareness.

use super::wide;
use crate::platform::logic::from_wide;
use crate::platform::{HUD_WINDOW_CLASS, QUIT_MESSAGE, SHOW_MESSAGE};
use kratos_core::{KratosError, Result};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HWND};
use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateEventExW, CreateMutexExW, GetCurrentProcessId, ResetEvent, SetEvent, WaitForSingleObject, CREATE_EVENT_MANUAL_RESET,
    EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, ChangeWindowMessageFilterEx, FindWindowW, GetForegroundWindow, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, MessageBoxW, PostMessageW, RegisterWindowMessageW, SetForegroundWindow, SetWindowDisplayAffinity,
    ShowWindow, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MSGFLT_ALLOW, SW_RESTORE, SW_SHOW,
    WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR,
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

/// Rights on the HUD mutex: enough to see that it exists.
const MUTEX_RIGHTS: u32 = SYNCHRONIZATION_SYNCHRONIZE;
/// Rights on the hard-stop event: look at it, raise it, clear it.
const EVENT_RIGHTS: u32 = SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE;

/// Who may use an object that every KRATOS of this session shares.
///
/// With full access on, one of them runs as administrator and another with
/// normal rights. What an administrator makes is closed to normal programs by
/// default, so the account gets `rights` by name.
struct Shared(PSECURITY_DESCRIPTOR);

impl Shared {
    fn new(rights: u32) -> io::Result<Self> {
        let sid = kratos_connectors::rights::user_sid()?;
        Self::from_text(&format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x{rights:x};;;{sid})"))
    }

    fn from_text(sddl: &str) -> io::Result<Self> {
        let text = wide(sddl);
        let mut raw: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string; the descriptor is freed once, on drop.
        let ok =
            unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut raw, std::ptr::null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(raw))
    }

    /// Valid for as long as `self` lives.
    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.0, bInheritHandle: 0 }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion above, which documents LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

/// The named mutex held open for the life of the HUD process (stored as an
/// integer so the static is `Send + Sync`; it is never closed).
static INSTANCE: OnceLock<isize> = OnceLock::new();

/// Make the named mutex. `Ok(None)` = another process has it, also one whose
/// mutex this process may not open (an elevated KRATOS before 0.2.6).
fn claim(name: &str) -> io::Result<Option<isize>> {
    let shared = Shared::new(MUTEX_RIGHTS)?;
    let attributes = shared.attributes();
    let name = wide(name);
    // SAFETY: attributes and name outlive the call; the error is read before
    // anything else can change it; the handle goes to the caller or is closed here.
    unsafe {
        let handle = CreateMutexExW(&attributes, name.as_ptr(), 0, MUTEX_RIGHTS);
        let error = GetLastError();
        match (handle.is_null(), error) {
            (true, ERROR_ACCESS_DENIED) => Ok(None),
            (true, error) => Err(io::Error::from_raw_os_error(error as i32)),
            (false, ERROR_ALREADY_EXISTS) => {
                CloseHandle(handle);
                Ok(None)
            }
            (false, _) => Ok(Some(handle as isize)),
        }
    }
}

/// Claim the single HUD instance (`Local\KratosHudSingleton`). Returns false
/// when another HUD in this session already owns it, elevated or not.
pub fn claim_hud_instance() -> bool {
    if INSTANCE.get().is_some() {
        return true;
    }
    match claim(SINGLETON) {
        Ok(Some(handle)) => {
            let _ = INSTANCE.set(handle);
            true
        }
        Ok(None) => false,
        Err(e) => {
            // Cannot tell: do not block the user from opening the HUD.
            tracing::warn!("the HUD singleton is not available: {e}");
            true
        }
    }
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
        // Windows lets nobody move the window of an administrator's process: ask it instead.
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || GetForegroundWindow() != hwnd {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            AllowSetForegroundWindow(pid);
            PostMessageW(hwnd, RegisterWindowMessageW(wide(SHOW_MESSAGE).as_ptr()), 0, 0);
        }
    }
    true
}

/// Let normal processes ask this window to show or to quit, also while KRATOS runs as
/// administrator (Windows drops their messages otherwise).
pub fn accept_requests(hwnd: isize) {
    for name in [SHOW_MESSAGE, QUIT_MESSAGE] {
        // SAFETY: a NUL-terminated name and a window of this process.
        let ok = unsafe {
            ChangeWindowMessageFilterEx(hwnd as HWND, RegisterWindowMessageW(wide(name).as_ptr()), MSGFLT_ALLOW, std::ptr::null_mut())
        };
        if ok == 0 {
            tracing::debug!("{name} stays blocked for normal processes: {}", std::io::Error::last_os_error());
        }
    }
}

/// Post `KRATOS.Quit` to the HUD window of this very process: the same way out
/// the installer uses. False when this process has no HUD.
pub fn ask_own_hud_to_quit() -> bool {
    let class = wide(HUD_WINDOW_CLASS);
    let quit = wide(QUIT_MESSAGE);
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

/// Make or open a named manual-reset event, initially not signalled.
fn open_event(name: &str) -> io::Result<usize> {
    let shared = Shared::new(EVENT_RIGHTS)?;
    let attributes = shared.attributes();
    let name = wide(name);
    // SAFETY: attributes and name outlive the call; the handle goes to the caller.
    let handle = unsafe { CreateEventExW(&attributes, name.as_ptr(), CREATE_EVENT_MANUAL_RESET, EVENT_RIGHTS) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(handle as usize)
}

/// Handle of the session-wide hard-stop event (stored as an integer because
/// raw handles are not `Sync`), open for the rest of the process. A failure is
/// not remembered: the KRATOS that caused it may be gone at the next call.
fn stop_event() -> io::Result<usize> {
    static EVENT: OnceLock<usize> = OnceLock::new();
    if let Some(handle) = EVENT.get() {
        return Ok(*handle);
    }
    let handle = open_event(HARD_STOP_EVENT)?;
    if EVENT.set(handle).is_err() {
        // SAFETY: another thread was faster; nobody else has seen this handle.
        unsafe { CloseHandle(handle as _) };
    }
    Ok(*EVENT.get().unwrap_or(&handle))
}

fn hard_stop_event() -> Option<usize> {
    static TOLD: AtomicBool = AtomicBool::new(false);
    match stop_event() {
        Ok(handle) => Some(handle),
        Err(e) => {
            if !TOLD.swap(true, Ordering::Relaxed) {
                tracing::error!("a hard stop is not shared with the other KRATOS processes: {e}");
            }
            None
        }
    }
}

/// Whether a hard stop reaches the other KRATOS processes of this session.
#[cfg_attr(test, allow(dead_code))]
pub fn stop_is_shared() -> io::Result<()> {
    stop_event().map(|_| ())
}

/// Raise (`true`) or clear (`false`) the session-wide hard-stop latch so other
/// KRATOS processes (`kratos mcp`, CLI runs) halt too. Returns false when the
/// event is unavailable.
pub fn set_global_stop(active: bool) -> bool {
    let Some(handle) = hard_stop_event() else {
        return false;
    };
    // SAFETY: the handle came from `stop_event` and is never closed.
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

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_connectors::rights;
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW};

    /// A name no running KRATOS uses.
    fn name(what: &str) -> String {
        format!("Local\\KratosTest-{what}-{}", std::process::id())
    }

    fn close(handle: usize) {
        // SAFETY: a handle this test opened and does not use again.
        unsafe { CloseHandle(handle as _) };
    }

    fn signalled(handle: usize) -> bool {
        // SAFETY: a zero-timeout wait on an open event handle.
        unsafe { WaitForSingleObject(handle as _, 0) == WAIT_OBJECT_0 }
    }

    /// What an elevated KRATOS before 0.2.6 made: the default rights of an administrator
    /// whose account also has a normal half. (The CI runner's account has none, so its
    /// own default is open and would not show the fault.)
    fn administrators_only() -> Shared {
        Shared::from_text("D:(A;;GA;;;BA)(A;;GA;;;SY)").unwrap()
    }

    // On the CI runner this process is elevated, so the two halves of these
    // tests are an elevated and a normal KRATOS. Elsewhere both are normal.

    #[test]
    fn a_normal_launch_sees_the_elevated_hud() {
        let name = name("hud");
        let elevated = claim(&name).unwrap().expect("nobody has it yet");
        assert_eq!(rights::as_normal_program(|| claim(&name).unwrap()).unwrap(), None);
        assert_eq!(claim(&name).unwrap(), None);
        close(elevated as usize);
        let again = rights::as_normal_program(|| claim(&name).unwrap()).unwrap().expect("free once the HUD is gone");
        assert_eq!(claim(&name).unwrap(), None, "and the other way round");
        close(again as usize);
    }

    #[test]
    fn a_hud_with_a_closed_mutex_counts_as_running() {
        let name = name("closed-hud");
        let shared = administrators_only();
        // SAFETY: attributes and the NUL-terminated name outlive the call.
        let old = unsafe { CreateMutexW(&shared.attributes(), 1, wide(&name).as_ptr()) };
        assert!(!old.is_null());
        // what a KRATOS before 0.2.6 asked for; it took the refusal for "nobody is running"
        let refused = rights::as_normal_program(|| {
            // SAFETY: a NUL-terminated name; the error is read at once.
            unsafe { (CreateMutexW(std::ptr::null(), 1, wide(&name).as_ptr()).is_null(), GetLastError()) }
        });
        assert_eq!(refused.unwrap(), (true, ERROR_ACCESS_DENIED));
        assert_eq!(rights::as_normal_program(|| claim(&name).unwrap()).unwrap(), None);
        close(old as usize);
    }

    #[test]
    fn a_stop_crosses_between_elevated_and_normal() {
        let name = name("stop");
        let elevated = open_event(&name).unwrap();
        let normal = rights::as_normal_program(|| open_event(&name)).unwrap().expect("a normal KRATOS may open it");
        assert!(!signalled(normal));
        // SAFETY: both handles are open and carry EVENT_MODIFY_STATE.
        unsafe {
            assert_ne!(SetEvent(elevated as _), 0);
            assert!(signalled(normal), "a stop in the elevated HUD reaches a normal `kratos mcp`");
            assert_ne!(ResetEvent(normal as _), 0);
            assert!(!signalled(elevated));
            assert_ne!(SetEvent(normal as _), 0);
            assert!(signalled(elevated), "and back");
        }
        close(normal);
        close(elevated);
    }

    #[test]
    fn a_closed_stop_event_is_an_error_not_a_silent_no() {
        let name = name("closed-stop");
        let shared = administrators_only();
        // SAFETY: attributes and the NUL-terminated name outlive the call.
        let old = unsafe { CreateEventW(&shared.attributes(), 1, 0, wide(&name).as_ptr()) };
        assert!(!old.is_null());
        let refused = rights::as_normal_program(|| open_event(&name)).unwrap().unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        close(old as usize);
        close(rights::as_normal_program(|| open_event(&name)).unwrap().expect("works again once that KRATOS is gone"));
    }
}

//! Process-level services: message boxes, the single-HUD guard, capture
//! exclusion, sign-in startup, locale and DPI awareness.

use super::wide;
use crate::platform::logic::from_wide;
use crate::platform::{HUD_WINDOW_CLASS, QUIT_MESSAGE, SHOW_MESSAGE};
use kratos_core::{KratosError, Result};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, SetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, HWND,
};
use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentProcessId, OpenProcessToken, ResetEvent, SetEvent, WaitForSingleObject,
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

/// The named mutex owned for the life of the HUD process (stored as an
/// integer so the static is `Send + Sync`; it is never closed).
static INSTANCE: OnceLock<isize> = OnceLock::new();

/// A security descriptor for what the KRATOS processes of this user share, whether they run
/// as administrator or not. By default Windows gives an object made by an administrator's
/// process to administrators only, so a normal KRATOS could neither see that one is running
/// nor hear its hard stop.
struct Shared {
    descriptor: *mut core::ffi::c_void,
}

impl Shared {
    fn new() -> Option<Self> {
        Self::from_sddl(&format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{})S:(ML;;NW;;;ME)", user_sid()?))
    }

    fn from_sddl(sddl: &str) -> Option<Self> {
        let sddl = wide(sddl);
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string and an out-parameter; freed in `drop`.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut())
        };
        (ok != 0).then_some(Self { descriptor })
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor,
            bInheritHandle: 0,
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.descriptor) };
    }
}

/// The SID of the user this process runs as, e.g. `S-1-5-21-…-1001`.
fn user_sid() -> Option<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // u64: TOKEN_USER starts with a pointer; the SID (at most 68 bytes) follows it
    let mut buf = [0u64; 16];
    let mut len = 0;
    // SAFETY: the buffer is aligned and its size is passed; the token and the string Windows
    // allocates are released before returning.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32, &mut len);
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let mut text = std::ptr::null_mut();
        if ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0 {
            return None;
        }
        let chars = (0..).take_while(|i| *text.add(*i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, chars));
        LocalFree(text.cast());
        Some(sid)
    }
}

/// `make` with the security attributes every KRATOS process of this user may use.
fn with_shared<T>(make: impl FnOnce(*const SECURITY_ATTRIBUTES) -> T) -> T {
    let shared = Shared::new();
    let attributes = shared.as_ref().map(Shared::attributes);
    let made = make(attributes.as_ref().map_or(std::ptr::null(), std::ptr::from_ref));
    // SAFETY: plain thread-local value; the caller reads what `make` left there.
    let error = unsafe { GetLastError() };
    drop(shared);
    // SAFETY: as above.
    unsafe { SetLastError(error) };
    made
}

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
        let handle = with_shared(|attributes| CreateMutexW(attributes, 1, name.as_ptr()));
        if handle.is_null() {
            // It exists and is closed to us: an administrator's KRATOS of an older version.
            if GetLastError() == ERROR_ACCESS_DENIED {
                return false;
            }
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

/// Handle of the session-wide hard-stop event (stored as an integer because
/// raw handles are not `Sync`). `None` when the event cannot be created.
fn hard_stop_event() -> Option<usize> {
    static EVENT: OnceLock<Option<usize>> = OnceLock::new();
    *EVENT.get_or_init(|| {
        let name = wide(HARD_STOP_EVENT);
        // SAFETY: creates (or opens) a named manual-reset event, initially
        // non-signalled; the handle lives for the rest of the process.
        let handle = with_shared(|attributes| unsafe { CreateEventW(attributes, 1, 0, name.as_ptr()) });
        if handle.is_null() {
            tracing::error!("the hard stop is not shared with other KRATOS processes: {}", std::io::Error::last_os_error());
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{
        CreateRestrictedToken, CreateWellKnownSid, ImpersonateLoggedOnUser, RevertToSelf, WinBuiltinAdministratorsSid, LUA_TOKEN,
        SID_AND_ATTRIBUTES, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
    };

    /// Whether a KRATOS without administrator rights gets hold of the mutex `name`.
    fn opens_without_admin_rights(name: &[u16]) -> bool {
        let (mut own, mut normal): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
        let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_IMPERSONATE;
        let mut sid = [0u64; 16];
        let mut len = std::mem::size_of_val(&sid) as u32;
        // SAFETY: handles of this test only, closed below; the impersonation ends before anything
        // that could panic.
        unsafe {
            assert_ne!(OpenProcessToken(GetCurrentProcess(), access, &mut own), 0);
            assert_ne!(CreateWellKnownSid(WinBuiltinAdministratorsSid, std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut len), 0);
            let admins = SID_AND_ATTRIBUTES { Sid: sid.as_mut_ptr().cast(), Attributes: 0 };
            let made = CreateRestrictedToken(own, LUA_TOKEN, 1, &admins, 0, std::ptr::null(), 0, std::ptr::null(), &mut normal);
            assert_ne!(made, 0, "{}", std::io::Error::last_os_error());
            let became = ImpersonateLoggedOnUser(normal);
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            let error = GetLastError();
            RevertToSelf();
            assert_ne!(became, 0);
            if !handle.is_null() {
                assert_eq!(error, ERROR_ALREADY_EXISTS);
                CloseHandle(handle);
            }
            CloseHandle(normal);
            CloseHandle(own);
            !handle.is_null()
        }
    }

    #[test]
    fn a_normal_kratos_sees_what_an_administrators_kratos_made() {
        let name = wide(&format!("Local\\KratosTestShared{}", std::process::id()));
        assert!(user_sid().is_some_and(|sid| sid.starts_with("S-1-5-")));
        assert!(Shared::new().is_some(), "{}", std::io::Error::last_os_error());
        // SAFETY: named mutexes of this test, closed at once.
        unsafe {
            let handle = with_shared(|attributes| CreateMutexW(attributes, 1, name.as_ptr()));
            assert!(!handle.is_null(), "{}", std::io::Error::last_os_error());
            assert!(opens_without_admin_rights(&name));
            CloseHandle(handle);
        }
        if crate::fullaccess::is_elevated() {
            // the fault this guards against: open to administrators only, as Windows makes the
            // objects of an administrator's process on an ordinary PC
            let name = wide(&format!("Local\\KratosTestAdmins{}", std::process::id()));
            // SAFETY: as above.
            unsafe {
                let admins_only = Shared::from_sddl("D:P(A;;GA;;;SY)(A;;GA;;;BA)").expect("a valid descriptor");
                let handle = CreateMutexW(&admins_only.attributes(), 1, name.as_ptr());
                assert!(!handle.is_null());
                let opened = opens_without_admin_rights(&name);
                CloseHandle(handle);
                assert!(!opened, "the descriptor is not what makes the difference");
            }
        }
    }
}

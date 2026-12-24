//! Win32 side of the sense features.

use super::{clipboard, windows_mgmt};
use crate::platform::logic::layout::Area;
use kratos_core::{KratosError, Result};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowPlacement, IsIconic, IsWindow, IsZoomed,
    PostThreadMessageW, RegisterClassW, ShowWindowAsync, HWND_MESSAGE, MSG, SW_MAXIMIZE, WINDOWPLACEMENT, WM_CLIPBOARDUPDATE, WM_QUIT,
    WNDCLASSW,
};

/// Time since the last keyboard or pointer input (never what it was).
pub fn idle_ms() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: cbSize is set; the call writes into `info`.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    // SAFETY: no arguments.
    Some(u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime)))
}

pub fn input_idle() -> Result<Value> {
    let ms = idle_ms().ok_or_else(|| KratosError::Backend("Windows did not report the last input time".into()))?;
    Ok(json!({ "ms": ms }))
}

// ---------------------------------------------------------------------------
// Throw
// ---------------------------------------------------------------------------

/// The front app window (never KRATOS's own), for "throw this".
pub fn active_app_window() -> Result<Value> {
    let hwnd = windows_mgmt::focused_app_window().ok_or_else(|| KratosError::Denied("there is no app window to move".into()))?;
    // SAFETY: plain queries on a window that was just enumerated.
    let (iconic, maximized) = unsafe { (IsIconic(hwnd) != 0, IsZoomed(hwnd) != 0) };
    if iconic {
        return Err(KratosError::Denied("every app window is minimised".into()));
    }
    let r = windows_mgmt::frame_area(hwnd);
    let mut out = json!({
        "id": hwnd as usize as u64,
        "title": windows_mgmt::window_title(hwnd),
        "rect": { "x": r.x, "y": r.y, "w": r.w, "h": r.h },
        "maximized": maximized,
    });
    // SAFETY: zeroed out-struct with its size set, written by the call.
    let mut placement: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    // SAFETY: valid window and struct.
    if maximized && unsafe { GetWindowPlacement(hwnd, &mut placement) } != 0 {
        let n = placement.rcNormalPosition;
        out["normal"] = json!({ "x": n.left, "y": n.top, "w": n.right - n.left, "h": n.bottom - n.top });
    }
    Ok(out)
}

/// Move a window so its visible frame fills the given rectangle.
pub fn place_window(arg: &Value) -> Result<Value> {
    super::input::check()?;
    let n = |k: &str| arg.get(k).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok());
    let (Some(id), Some(x), Some(y), Some(w), Some(h)) = (arg.get("id").and_then(Value::as_u64), n("x"), n("y"), n("w"), n("h")) else {
        return Err(KratosError::Denied("`id`, `x`, `y`, `w` and `h` are required".into()));
    };
    let hwnd = id as usize as HWND;
    // SAFETY: IsWindow accepts any value.
    if unsafe { IsWindow(hwnd) } == 0 {
        return Err(KratosError::Denied("that window has closed".into()));
    }
    let target = Area { x, y, w, h };
    let refused = || KratosError::Denied("Windows did not let me move that window (it may run as administrator)".into());
    if !windows_mgmt::place(hwnd, target) {
        return Err(refused());
    }
    // Crossing to a screen with another scale makes the app resize itself:
    // place it once more after it has.
    std::thread::sleep(Duration::from_millis(150));
    windows_mgmt::place(hwnd, target);
    std::thread::sleep(Duration::from_millis(100));
    let now = windows_mgmt::frame_area(hwnd);
    let (cx, cy) = (now.x + now.w / 2, now.y + now.h / 2);
    if !(x..x + w).contains(&cx) || !(y..y + h).contains(&cy) {
        return Err(refused());
    }
    if arg.get("maximize").and_then(Value::as_bool) == Some(true) {
        // SAFETY: asynchronous show command on a valid window.
        unsafe { ShowWindowAsync(hwnd, SW_MAXIMIZE) };
    }
    Ok(json!({ "summary": "window moved" }))
}

// ---------------------------------------------------------------------------
// Clipboard changes
// ---------------------------------------------------------------------------

/// Digest of the text KRATOS itself put there last, to tell its writes apart.
static OWN_TEXT: AtomicU64 = AtomicU64::new(0);

fn text_digest(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish().max(1)
}

/// Called just before KRATOS writes the clipboard.
pub(super) fn writing_clipboard(text: &str) {
    OWN_TEXT.store(text_digest(text), Ordering::SeqCst);
}

/// One clipboard change: text, idle time, and whether KRATOS wrote it.
type Copied = Box<dyn Fn(String, u64, bool)>;
type Listener = (Box<dyn Fn() -> bool>, Copied);

// False positive on the windows-gnu build-std toolchain: the initializer is already `const`.
thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static ON_COPY: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

fn copied() {
    ON_COPY.with(|slot| {
        let Ok(slot) = slot.try_borrow() else { return };
        let Some((wanted, on_copy)) = slot.as_ref() else { return };
        // switched off: the clipboard is not even opened
        if !wanted() {
            return;
        }
        let idle = idle_ms().unwrap_or(0);
        // content its source marked private is refused by the reader: skip it
        if let Ok(text) = clipboard::get_text() {
            let own = text_digest(&text) == OWN_TEXT.load(Ordering::SeqCst);
            on_copy(text, idle, own);
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CLIPBOARDUPDATE {
        copied();
        return 0;
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The clipboard thread; dropping it unregisters the listener and ends it.
pub struct ClipboardWatch {
    thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ClipboardWatch {
    fn drop(&mut self) {
        // SAFETY: posts a message; a thread that has gone makes it a no-op.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } != 0;
        if let Some(thread) = self.thread.take().filter(|_| posted) {
            let _ = thread.join();
        }
    }
}

/// Report every clipboard change while `wanted` says so. Event driven: the
/// thread sleeps in `GetMessageW` until Windows posts a change.
pub fn watch_clipboard(
    wanted: impl Fn() -> bool + Send + 'static,
    on_copy: impl Fn(String, u64, bool) + Send + 'static,
) -> Result<ClipboardWatch> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Option<u32>>();
    let thread = std::thread::Builder::new()
        .name("kratos-clipboard".into())
        .spawn(move || {
            ON_COPY.with(|s| *s.borrow_mut() = Some((Box::new(wanted), Box::new(on_copy))));
            let class = super::wide("KratosClipboard");
            // SAFETY: all-zero is a valid "unset" WNDCLASSW.
            let mut wc: WNDCLASSW = unsafe { std::mem::zeroed() };
            wc.lpfnWndProc = Some(wndproc);
            wc.lpszClassName = class.as_ptr();
            // SAFETY: the class struct and its name outlive the call.
            unsafe { RegisterClassW(&wc) };
            // SAFETY: a message-only window of the class registered above.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            // SAFETY: `hwnd` is our window (checked for null first).
            let listening = !hwnd.is_null() && unsafe { AddClipboardFormatListener(hwnd) } != 0;
            // SAFETY: no arguments.
            let _ = ready_tx.send(listening.then(|| unsafe { GetCurrentThreadId() }));
            if !listening {
                return;
            }
            // SAFETY: plain message pump for the window created on this thread.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
                RemoveClipboardFormatListener(hwnd);
                DestroyWindow(hwnd);
            }
        })
        .map_err(|e| KratosError::Backend(format!("could not start the clipboard thread: {e}")))?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Some(thread_id)) => Ok(ClipboardWatch { thread_id, thread: Some(thread) }),
        _ => Err(KratosError::Backend("Windows did not register the clipboard listener".into())),
    }
}

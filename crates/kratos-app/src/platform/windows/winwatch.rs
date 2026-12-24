//! Launch verification: wait for the launched app's window.
//!
//! A dedicated thread installs out-of-context WinEvent hooks for
//! `EVENT_OBJECT_SHOW` (a new top-level window) and `EVENT_SYSTEM_FOREGROUND`
//! (an app that was already running comes forward), pumps its message queue
//! until a matching window appears or the deadline passes, then unhooks. The
//! hooks go in *before* the launch, so a fast window is never missed. An app
//! that was in front all along causes no event, so the last look goes to the
//! foreground window. No polling, no model round-trip.

use super::wide;
use super::windows_mgmt::process_exe_name;
use kratos_actions::verify::{WindowExpect, WindowWatch};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowExW, GetAncestor, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, CHILDID_SELF, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, GA_ROOT, MSG,
    OBJID_WINDOW, PM_REMOVE, QS_ALLINPUT, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

struct Watching {
    expect: WindowExpect,
    found: bool,
}

// The initializer is already `const`; clippy on the windows-gnu std build still
// reports `missing_const_for_thread_local` for the expansion.
thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static WATCHING: RefCell<Option<Watching>> = const { RefCell::new(None) };
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: `buf` is a valid writable buffer of the length passed.
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe extern "system" fn on_event(_hook: HWINEVENTHOOK, _event: u32, hwnd: HWND, id_object: i32, id_child: i32, _thread: u32, _time: u32) {
    if hwnd.is_null() || id_object != OBJID_WINDOW || id_child != CHILDID_SELF as i32 {
        return;
    }
    // SAFETY: read-only queries on a window handle the system just reported.
    let (top, visible, pid) = unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (GetAncestor(hwnd, GA_ROOT) == hwnd, IsWindowVisible(hwnd) != 0, pid)
    };
    if !top || !visible {
        return;
    }
    let (image, title) = (app_image(hwnd, pid), window_title(hwnd));
    WATCHING.with(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            if is_app(&w.expect, image.as_deref(), &title) {
                w.found = true;
            }
        }
    });
}

/// The program whose window this is. Windows draws the frame of every Store app
/// (Camera, Clock, Settings) itself; the app is behind the window inside it.
/// `None` = such a frame, and the app inside cannot be told yet.
fn app_image(hwnd: HWND, pid: u32) -> Option<String> {
    let image = process_exe_name(pid);
    if !image.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        return Some(image);
    }
    let class = wide("Windows.UI.Core.CoreWindow");
    let mut inner = 0u32;
    // SAFETY: a NUL-terminated class name; a missing child gives a null window, for which the id stays 0.
    unsafe {
        let child = FindWindowExW(hwnd, std::ptr::null_mut(), class.as_ptr(), std::ptr::null());
        if !child.is_null() {
            GetWindowThreadProcessId(child, &mut inner);
        }
    }
    (inner != 0 && inner != pid).then(|| process_exe_name(inner)).filter(|i| !i.is_empty())
}

/// [`WindowExpect::matches`]; a frame whose app is not known goes by its title,
/// which Windows takes from the app and not from a page in it.
fn is_app(expect: &WindowExpect, image: Option<&str>, title: &str) -> bool {
    match image {
        Some(image) => expect.matches(image, title),
        None => WindowExpect { strict: false, ..expect.clone() }.matches("", title),
    }
}

/// The app is in front already: Windows then reports neither a new window nor a
/// change of the foreground, and the launch still did what was asked.
fn already_in_front(expect: &WindowExpect) -> bool {
    // SAFETY: read-only queries; the foreground window may be null.
    let (hwnd, visible, pid) = unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (hwnd, IsWindowVisible(hwnd) != 0, pid)
    };
    !hwnd.is_null() && visible && is_app(expect, app_image(hwnd, pid).as_deref(), &window_title(hwnd))
}

struct Watch {
    done: Receiver<Option<Duration>>,
    cancel: Arc<AtomicBool>,
    timeout: Duration,
}

impl WindowWatch for Watch {
    fn wait(self: Box<Self>) -> Option<Duration> {
        self.done.recv_timeout(self.timeout + Duration::from_millis(500)).ok().flatten()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // An unused watch (the launch failed or needed confirmation) stops now.
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// Start watching; `None` when the hooks cannot be installed.
pub fn watch_window(expect: WindowExpect, timeout: Duration) -> Option<Box<dyn WindowWatch>> {
    let (ready_tx, ready_rx) = mpsc::channel::<bool>();
    let (done_tx, done_rx) = mpsc::channel::<Option<Duration>>();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let started = Instant::now();
    let spawned = std::thread::Builder::new().name("kratos-winwatch".into()).spawn(move || {
        WATCHING.with(|w| *w.borrow_mut() = Some(Watching { expect, found: false }));
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        // SAFETY: out-of-context hooks with a valid callback; they are
        // delivered to this thread's queue, pumped below, and removed before
        // the thread ends.
        let hooks = unsafe {
            [
                SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, std::ptr::null_mut(), Some(on_event), 0, 0, flags),
                SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, std::ptr::null_mut(), Some(on_event), 0, 0, flags),
            ]
        };
        let installed = hooks.iter().any(|h| !h.is_null());
        let _ = ready_tx.send(installed);
        let mut result = None;
        if installed {
            let deadline = started + timeout;
            loop {
                if WATCHING.with(|w| w.borrow().as_ref().is_some_and(|w| w.found)) {
                    result = Some(started.elapsed());
                    break;
                }
                let now = Instant::now();
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if now >= deadline {
                    if WATCHING.with(|w| w.borrow().as_ref().is_some_and(|w| already_in_front(&w.expect))) {
                        result = Some(started.elapsed());
                    }
                    break;
                }
                let wait_ms = (deadline - now).as_millis().min(50) as u32;
                // SAFETY: waits on this thread's message queue only; `msg` is
                // a valid out-parameter for PeekMessageW.
                unsafe {
                    MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait_ms, QS_ALLINPUT);
                    let mut msg: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        for h in hooks.into_iter().filter(|h| !h.is_null()) {
            // SAFETY: `h` was returned by SetWinEventHook on this thread.
            unsafe { UnhookWinEvent(h) };
        }
        WATCHING.with(|w| *w.borrow_mut() = None);
        let _ = done_tx.send(result);
    });
    if spawned.is_err() {
        return None;
    }
    match ready_rx.recv_timeout(Duration::from_millis(250)) {
        Ok(true) => Some(Box::new(Watch { done: done_rx, cancel, timeout })),
        _ => {
            cancel.store(true, Ordering::SeqCst);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_app_is_known_by_the_program_inside_its_frame() {
        let camera = WindowExpect { images: vec!["windowscamera".into()], words: vec!["camera".into()], strict: true };
        assert!(is_app(&camera, Some("WindowsCamera.exe"), ""));
        assert!(is_app(&camera, None, "Camera"), "the app inside is not there yet: the title of the frame counts");
        assert!(!is_app(&camera, None, "Calculator"));
        assert!(!is_app(&camera, Some("chrome.exe"), "Best camera 2026 - Google Chrome"));
    }
}

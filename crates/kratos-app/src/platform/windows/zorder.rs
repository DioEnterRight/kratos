//! Native side of `platform::logic::zorder`: reads the windows above an
//! overlay and lifts it with `SetWindowPos(…, SWP_NOACTIVATE)` when a foreign
//! window covers it. Never activates anything, never changes size or position.

use crate::platform::logic::zorder::{raise_plan, Above, Raise};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SetWindowPos, GWL_EXSTYLE,
    GW_HWNDPREV, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, WS_EX_TOPMOST,
};

/// Windows looked at above the overlay (the topmost band is short; this is a guard).
const MAX_ABOVE: usize = 256;

fn rect_of(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a plain out-parameter call; stale handles just fail.
    (unsafe { GetWindowRect(hwnd, &mut r) } != 0 && r.right > r.left && r.bottom > r.top).then_some(r)
}

fn overlaps(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn cloaked(hwnd: HWND) -> bool {
    let mut value: u32 = 0;
    // SAFETY: DWMWA_CLOAKED writes one u32 into `value`.
    let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut value as *mut u32).cast::<c_void>(), 4) };
    hr == 0 && value != 0
}

fn is_topmost(hwnd: HWND) -> bool {
    // SAFETY: reads the style of a live window.
    (unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32) & WS_EX_TOPMOST != 0
}

/// Lifts `hwnd` above the foreign windows covering it (staying under our own
/// overlays). Returns true when it moved.
pub fn keep_topmost(hwnd: isize) -> bool {
    let hwnd = hwnd as HWND;
    // SAFETY: these calls tolerate any handle value.
    if hwnd.is_null() || unsafe { IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 } {
        return false;
    }
    let Some(ours) = rect_of(hwnd) else { return false };
    // SAFETY: no arguments.
    let pid = unsafe { GetCurrentProcessId() };
    let mut handles = Vec::new();
    let mut above = Vec::new();
    // SAFETY: z-order walk with read-only queries; every handle is checked by the callee.
    let mut cur = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
    while !cur.is_null() && handles.len() < MAX_ABOVE {
        let mut owner = 0u32;
        // SAFETY: plain out-parameter call.
        unsafe { GetWindowThreadProcessId(cur, &mut owner) };
        // SAFETY: read-only query.
        let visible = unsafe { IsWindowVisible(cur) } != 0;
        let covers = visible && !cloaked(cur) && rect_of(cur).is_some_and(|r| overlaps(&r, &ours));
        handles.push(cur);
        above.push(Above { own: owner == pid, topmost: is_topmost(cur), covers });
        // SAFETY: as above.
        cur = unsafe { GetWindow(cur, GW_HWNDPREV) };
    }
    // GW_HWNDPREV walks from us toward the front; the plan wants frontmost first
    handles.reverse();
    above.reverse();
    let Some(plan) = raise_plan(&above, is_topmost(hwnd)) else { return false };
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    // SAFETY: our own live window; no activation, no move, no resize.
    let mut ok = unsafe { SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) } != 0;
    if let Raise::Under(i) = plan {
        if let Some(&anchor) = handles.get(i) {
            // SAFETY: as above; `anchor` is one of our own topmost windows (or a stale handle, which fails).
            ok &= unsafe { SetWindowPos(hwnd, anchor, 0, 0, 0, 0, flags) } != 0;
        }
    }
    ok
}

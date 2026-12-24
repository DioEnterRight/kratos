//! Window placement for Rewind, Desks, Cloak and "this / there": windows with
//! their handles and placements, moving them, and the Recycle Bin.
//!
//! Every operation takes a handle that must still belong to an application
//! window, so shell surfaces can never be moved or closed through here.

use super::windows_mgmt::{self, app_windows, rect_of};
use crate::platform::logic::layout::{self, Area};
use kratos_actions::signature::world::{Win, WinState};
use kratos_core::{KratosError, Rect, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowPlacement, GetWindowThreadProcessId, IsIconic, IsZoomed, PostMessageW, SetWindowPos, ShowWindowAsync,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SW_MAXIMIZE, SW_RESTORE, SW_SHOWMINNOACTIVE, WINDOWPLACEMENT,
    WM_CLOSE,
};

/// `DRIVE_FIXED`: only local disks have a Recycle Bin we can rely on.
const DRIVE_FIXED: u32 = 3;

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: read-only query on a window handle.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

fn exe_path(pid: u32) -> String {
    // SAFETY: limited-information query; the handle is closed on every path.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return String::new();
        }
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..size as usize])
        }
    }
}

fn state_of(hwnd: HWND) -> WinState {
    // SAFETY: plain state queries.
    unsafe {
        if IsIconic(hwnd) != 0 {
            WinState::Minimized
        } else if IsZoomed(hwnd) != 0 {
            WinState::Maximized
        } else {
            WinState::Normal
        }
    }
}

/// The frame a minimised or maximised window returns to, in screen pixels
/// (Windows stores it relative to the work area).
fn restore_rect(hwnd: HWND) -> Option<Rect> {
    // SAFETY: both structs are sized as documented before the calls.
    unsafe {
        let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(hwnd, &mut wp) == 0 {
            return None;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
        let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
        let r = wp.rcNormalPosition;
        Some(Area::from_edges(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy).to_rect())
    }
}

/// Every application window, front to back.
pub(super) fn windows() -> Vec<Win> {
    app_windows()
        .into_iter()
        .map(|(hwnd, info)| {
            let pid = pid_of(hwnd);
            let state = state_of(hwnd);
            let rect = if state == WinState::Normal { info.rect } else { restore_rect(hwnd).unwrap_or(info.rect) };
            let exe = exe_path(pid);
            Win {
                id: hwnd as usize as u64,
                pid,
                app: info.app,
                exe,
                title: info.title,
                rect,
                state,
                focused: info.focused,
                ..Win::default()
            }
        })
        .collect()
}

pub(super) fn list(detail: bool) -> Result<Value> {
    let mut all = windows();
    if detail {
        super::pointat::add_details(&mut all);
    }
    Ok(serde_json::to_value(all)?)
}

/// The handle named by `arg.id`, only while it is still an application window.
fn target(arg: &Value) -> Result<HWND> {
    let id = arg.get("id").and_then(Value::as_u64).ok_or_else(|| KratosError::Denied("`id` is required".into()))?;
    app_windows()
        .into_iter()
        .map(|(hwnd, _)| hwnd)
        .find(|h| *h as usize as u64 == id)
        .ok_or_else(|| KratosError::Denied("that window is gone".into()))
}

fn show(hwnd: HWND, command: i32) {
    // SAFETY: asynchronous show command on a window that existed moments ago;
    // it never blocks on a hung application.
    unsafe { ShowWindowAsync(hwnd, command) };
}

/// The show command is asynchronous: wait briefly and read the state back.
fn settled(done: impl Fn() -> bool, what: &str) -> Result<()> {
    for _ in 0..25 {
        if done() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(KratosError::Denied(format!("Windows did not {what} that window")))
}

/// Close enough to what was asked: frames are a few pixels off on scaled screens.
fn near(a: Area, b: Area) -> bool {
    const SLACK: i32 = 8;
    [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)].iter().all(|(a, b)| (a - b).abs() <= SLACK)
}

/// Move the visible frame of `hwnd` to `goal` and look whether it got there.
/// The move is only a request: a second one corrects an app that resized itself
/// on the way (another screen scaling). A window that keeps a size of its own is
/// fine, one that never moved is an error.
fn move_to(hwnd: HWND, goal: Area) -> Result<()> {
    let before = windows_mgmt::frame_area(hwnd);
    for _ in 0..2 {
        let placed = layout::compensate_frame(goal, rect_of(hwnd), windows_mgmt::frame_area(hwnd));
        // SAFETY: asynchronous move on a valid window; no z-order or focus change.
        let ok = unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                placed.x,
                placed.y,
                placed.w,
                placed.h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
            )
        };
        if ok == 0 {
            return Err(KratosError::Denied("Windows refused to move that window (it may run as administrator)".into()));
        }
        for _ in 0..15 {
            if near(windows_mgmt::frame_area(hwnd), goal) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if windows_mgmt::frame_area(hwnd) == before {
        return Err(KratosError::Denied("that window did not move; its app may be busy or keep it in place".into()));
    }
    Ok(())
}

pub(super) fn place(arg: &Value) -> Result<Value> {
    let hwnd = target(arg)?;
    let rect: Option<Rect> = arg.get("rect").filter(|v| !v.is_null()).map(|v| serde_json::from_value(v.clone())).transpose()?;
    let state: Option<WinState> = arg.get("state").filter(|v| !v.is_null()).map(|v| serde_json::from_value(v.clone())).transpose()?;
    if rect.is_some() || state == Some(WinState::Normal) {
        // twice: a minimised window can come back maximised
        for _ in 0..2 {
            if state_of(hwnd) == WinState::Normal {
                break;
            }
            show(hwnd, SW_RESTORE);
            std::thread::sleep(Duration::from_millis(80));
        }
        settled(|| state_of(hwnd) == WinState::Normal, "restore")?;
    }
    if let Some(r) = rect {
        move_to(hwnd, Area::new(r.x, r.y, r.width as i32, r.height as i32))?;
    }
    match state {
        Some(WinState::Minimized) => {
            show(hwnd, SW_SHOWMINNOACTIVE);
            // SAFETY: state query on a window handle.
            settled(|| unsafe { IsIconic(hwnd) } != 0, "minimise")?;
        }
        Some(WinState::Maximized) => {
            show(hwnd, SW_MAXIMIZE);
            // SAFETY: state query on a window handle.
            settled(|| unsafe { IsZoomed(hwnd) } != 0, "maximise")?;
        }
        _ => {}
    }
    Ok(json!({ "ok": true }))
}

pub(super) fn focus(arg: &Value) -> Result<Value> {
    let hwnd = target(arg)?;
    // a minimised window is restored asynchronously and comes to the front a moment later
    // SAFETY: a plain query.
    let in_front = || windows_mgmt::force_foreground(hwnd) || settled(|| unsafe { GetForegroundWindow() } == hwnd, "focus").is_ok();
    Ok(json!({ "ok": in_front() }))
}

pub(super) fn close(arg: &Value) -> Result<Value> {
    let hwnd = target(arg)?;
    // SAFETY: WM_CLOSE asks the app to close; it may prompt to save.
    if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
        return Err(KratosError::Denied("Windows refused to close that window (it may run as administrator)".into()));
    }
    Ok(json!({ "ok": true }))
}

/// Send `path` to the Recycle Bin. Refuses anything that could be deleted for
/// good instead (network and removable drives, very long paths).
pub(super) fn recycle(path: &str) -> Result<Value> {
    let p = Path::new(path);
    let text = p.to_string_lossy();
    let mut chars = text.chars();
    let (Some(letter), Some(':')) = (chars.next(), chars.next()) else {
        return Err(KratosError::NotConfigured("only local drives have a Recycle Bin".into()));
    };
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(Some(0)).collect();
    // SAFETY: NUL-terminated root path.
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED || text.encode_utf16().count() >= 260 {
        return Err(KratosError::NotConfigured("that item has no Recycle Bin".into()));
    }
    // the list is double-NUL terminated
    let from: Vec<u16> = text.encode_utf16().chain([0, 0]).collect();
    // SAFETY: a zeroed struct with a valid double-NUL list that outlives the call.
    let (status, aborted) = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as u16;
        let status = SHFileOperationW(&mut op);
        (status, op.fAnyOperationsAborted != 0)
    };
    if status != 0 || aborted || p.exists() {
        return Err(KratosError::Backend(format!("the Recycle Bin did not take it (code {status})")));
    }
    Ok(json!({ "ok": true }))
}

#[cfg(test)]
mod probe {
    /// Read-only, on demand: `cargo test -p kratos-app -- --ignored reads_this_desktop`.
    /// Prints counts and kinds only, never titles or text.
    #[test]
    #[ignore = "reads the real desktop"]
    fn reads_this_desktop() {
        let listed = super::list(true).expect("windows");
        let all = listed["windows"].as_array().or_else(|| listed.as_array()).expect("array");
        let count = |key: &str| all.iter().filter(|w| w[key].as_str().is_some_and(|s| !s.is_empty())).count();
        println!("windows {} exe {} folder {} url {}", all.len(), count("exe"), count("folder"), count("url"));
        let spot = crate::platform::windows::pointat::element_at(200, 200).expect("element");
        println!("element kind {} window {} named {}", spot["kind"], !spot["window"].is_null(), spot["name"].as_str() != Some(""));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_counts_as_placed_within_a_few_pixels() {
        let goal = Area::new(100, 50, 800, 600);
        assert!(near(Area::new(93, 50, 807, 600), goal));
        assert!(!near(Area::new(100, 50, 1200, 900), goal), "resized by its own scaling");
        assert!(!near(Area::new(400, 50, 800, 600), goal));
    }

    #[test]
    fn a_window_that_did_not_change_is_not_called_changed() {
        assert!(settled(|| true, "minimise").is_ok());
        let said = settled(|| false, "minimise").expect_err("never settles").to_string();
        assert!(said.contains("did not minimise"), "{said}");
    }
}

//! Window inventory and control: the Alt-Tab style window list, focus that
//! works past the foreground lock, snap-zone tiling inside a monitor's work
//! area (compensating for invisible DWM borders), whole-desktop tiling and
//! the monitor list.

use crate::platform::logic::layout::{self, Area, GridLayout};
use crate::platform::logic::{contains_ci, from_wide};
use crate::platform::HUD_WINDOW_CLASS;
use kratos_actions::truncate;
use kratos_core::{KratosError, MonitorInfo, Result, TileZone, WindowInfo};
use serde_json::{json, Value};
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed, PostMessageW, SetForegroundWindow,
    SetWindowPos, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// Shell surfaces that look like windows but are part of the desktop.
const SHELL_CLASSES: &[&str] =
    &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"];

/// One top-level application window.
struct Entry {
    hwnd: HWND,
    info: WindowInfo,
}

pub(super) fn rect_of(hwnd: HWND) -> Area {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: writes into a local RECT for a window handle from EnumWindows.
    unsafe { GetWindowRect(hwnd, &mut r) };
    Area::from_edges(r.left, r.top, r.right, r.bottom)
}

/// The visible frame (without the invisible resize borders).
fn frame_of(hwnd: HWND) -> Area {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: DWM writes a RECT of the size passed.
    let hr = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32)
    };
    if hr == 0 {
        Area::from_edges(r.left, r.top, r.right, r.bottom)
    } else {
        rect_of(hwnd)
    }
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer length is passed; the class name is NUL-terminated.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        from_wide(&buf[..n as usize])
    }
}

fn title_of(hwnd: HWND) -> String {
    // SAFETY: length query then a bounded copy into a buffer of that size.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        from_wide(&buf[..n.max(0) as usize])
    }
}

fn cloaked(hwnd: HWND) -> bool {
    let mut value: u32 = 0;
    // SAFETY: DWM writes one u32.
    let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, &mut value as *mut u32 as *mut _, 4) };
    hr == 0 && value != 0
}

/// Executable name (`chrome.exe`) of a process, empty when access is denied.
pub fn process_exe_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    // SAFETY: limited-information query of another process; the handle is
    // closed on every path.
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
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&full).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(full)
    }
}

/// Alt-Tab heuristic: visible, uncloaked, titled, not a tool window (unless
/// it forces a taskbar button), unowned, not the shell and not the HUD.
fn is_app_window(hwnd: HWND, own_pid: u32) -> Option<(String, u32)> {
    let mut pid = 0u32;
    // SAFETY: read-only queries on a handle supplied by EnumWindows.
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let forced_taskbar = ex & WS_EX_APPWINDOW != 0;
        if !forced_taskbar && (ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 || !GetWindow(hwnd, GW_OWNER).is_null()) {
            return None;
        }
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == own_pid || cloaked(hwnd) {
        return None;
    }
    let class = class_of(hwnd);
    if class == HUD_WINDOW_CLASS || SHELL_CLASSES.contains(&class.as_str()) {
        return None;
    }
    let title = title_of(hwnd);
    if title.trim().is_empty() {
        return None;
    }
    let r = rect_of(hwnd);
    if r.w < 8 || r.h < 8 {
        return None;
    }
    Some((title, pid))
}

struct Collect {
    own_pid: u32,
    foreground: HWND,
    out: Vec<Entry>,
}

unsafe extern "system" fn collect_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    // SAFETY: lparam is the `Collect` passed to EnumWindows below, alive for
    // the whole enumeration.
    let ctx = unsafe { &mut *(lparam as *mut Collect) };
    if let Some((title, pid)) = is_app_window(hwnd, ctx.own_pid) {
        ctx.out.push(Entry {
            hwnd,
            info: WindowInfo { title, app: process_exe_name(pid), rect: frame_of(hwnd).to_rect(), focused: hwnd == ctx.foreground },
        });
    }
    1
}

/// Application windows in z-order (front to back).
fn entries() -> Vec<Entry> {
    // SAFETY: plain queries.
    let (own_pid, foreground) = unsafe { (GetCurrentProcessId(), GetForegroundWindow()) };
    let mut ctx = Collect { own_pid, foreground, out: Vec::new() };
    // SAFETY: the callback only runs during this call and receives `ctx`.
    unsafe { EnumWindows(Some(collect_proc), &mut ctx as *mut Collect as LPARAM) };
    ctx.out
}

/// Front-most application window (z-order), for UI Automation when the HUD has focus.
pub(super) fn front_app_window() -> Option<HWND> {
    entries().into_iter().next().map(|e| e.hwnd)
}

/// The app window that has the keyboard; the front-most one when that is
/// KRATOS itself or the shell (neither is ever listed).
pub(super) fn focused_app_window() -> Option<HWND> {
    let list = entries();
    let pos = list.iter().position(|e| e.info.focused).unwrap_or(0);
    list.into_iter().nth(pos).map(|e| e.hwnd)
}

/// Visible frame of a window (UI Automation target info).
pub(super) fn frame_area(hwnd: HWND) -> Area {
    frame_of(hwnd)
}

pub(super) fn window_class(hwnd: HWND) -> String {
    class_of(hwnd)
}

pub(super) fn window_title(hwnd: HWND) -> String {
    title_of(hwnd)
}

/// The desktop, taskbar and other shell surfaces, and the HUD.
pub(super) fn is_shell_window(hwnd: HWND) -> bool {
    let class = class_of(hwnd);
    class == HUD_WINDOW_CLASS || SHELL_CLASSES.contains(&class.as_str())
}

/// Application windows with their handles, front to back.
pub(super) fn app_windows() -> Vec<(HWND, WindowInfo)> {
    entries().into_iter().map(|e| (e.hwnd, e.info)).collect()
}

/// All application windows, front to back, with the focused one flagged.
pub fn list_windows() -> Vec<WindowInfo> {
    entries().into_iter().map(|e| e.info).collect()
}

/// Find a window: `active`/`foreground`/`current` (or empty) is the
/// foreground app window; otherwise exact title, title substring, then the
/// executable name (`chrome`, `code.exe`).
fn find(title: &str) -> Option<Entry> {
    let needle = title.trim();
    let list = entries();
    let lower = needle.to_lowercase();
    if lower.is_empty() || matches!(lower.as_str(), "active" | "foreground" | "current" | "focused" | "this" | "*") {
        let pos = list.iter().position(|e| e.info.focused).unwrap_or(0);
        return list.into_iter().nth(pos);
    }
    if let Some(pos) = list.iter().position(|e| e.info.title.to_lowercase() == lower) {
        return list.into_iter().nth(pos);
    }
    if let Some(pos) = list.iter().position(|e| contains_ci(&e.info.title, needle)) {
        return list.into_iter().nth(pos);
    }
    let exe = lower.trim_end_matches(".exe");
    list.into_iter().find(|e| {
        let app = e.info.app.to_lowercase();
        let stem = app.trim_end_matches(".exe");
        !stem.is_empty() && (stem == exe || stem.contains(exe))
    })
}

/// Ask every application window of `image` (`winword.exe`) to close, each by
/// its own handle. Returns how many accepted the request.
pub fn close_app(image: &str) -> usize {
    let stem = |name: &str| name.trim().to_lowercase().trim_end_matches(".exe").to_string();
    let wanted = stem(image);
    let asked = entries().into_iter().filter(|e| stem(&e.info.app) == wanted);
    // SAFETY: posting WM_CLOSE asks the app to close; it may prompt to save.
    asked.filter(|e| unsafe { PostMessageW(e.hwnd, WM_CLOSE, 0, 0) } != 0).count()
}

/// Bring a window to the foreground past the foreground lock by briefly
/// attaching to the current foreground thread's input queue.
pub(super) fn force_foreground(hwnd: HWND) -> bool {
    // SAFETY: standard activation sequence on a valid top-level window; the
    // input attachment is always undone.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd {
            return true;
        }
        let foreground = GetForegroundWindow();
        let this_thread = GetCurrentThreadId();
        let fg_thread = if foreground.is_null() { 0 } else { GetWindowThreadProcessId(foreground, std::ptr::null_mut()) };
        let attached = fg_thread != 0 && fg_thread != this_thread && AttachThreadInput(this_thread, fg_thread, 1) != 0;
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
        if attached {
            AttachThreadInput(this_thread, fg_thread, 0);
        }
        GetForegroundWindow() == hwnd
    }
}

/// Work area of the monitor showing most of the window.
fn work_area_of(hwnd: HWND) -> Area {
    // SAFETY: MonitorFromWindow never fails with DEFAULTTONEAREST; the info
    // struct is sized for GetMonitorInfoW.
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        Area::from_edges(mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
    }
}

/// Move/resize a window so its *visible* frame fills `target`.
pub(super) fn place(hwnd: HWND, target: Area) -> bool {
    // SAFETY: restore first so a maximized window can be resized; the
    // asynchronous SetWindowPos never blocks on a hung application.
    unsafe {
        if IsZoomed(hwnd) != 0 || IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        let placed = layout::compensate_frame(target, rect_of(hwnd), frame_of(hwnd));
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            placed.x,
            placed.y,
            placed.w,
            placed.h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        ) != 0
    }
}

/// Control the window matching `title`: focus, minimize, maximize, restore,
/// close (WM_CLOSE: the app may still ask to save) or tile into `zone`.
pub fn control(title: &str, operation: &str, zone: Option<&str>) -> Result<String> {
    let entry = find(title).ok_or_else(|| KratosError::Denied(format!("no open window matches \"{}\"", title.trim())))?;
    let hwnd = entry.hwnd;
    let name = truncate(&entry.info.title, 60);
    // SAFETY: the handle came from EnumWindows moments ago; IsWindow guards
    // against it having closed since.
    if unsafe { IsWindow(hwnd) } == 0 {
        return Err(KratosError::Denied(format!("window \"{name}\" closed before it could be controlled")));
    }
    let op = operation.trim().to_lowercase();
    let summary = match op.as_str() {
        "focus" | "activate" | "show" | "switch" => {
            let ok = force_foreground(hwnd);
            if ok {
                format!("focused \"{name}\"")
            } else {
                format!("asked Windows to focus \"{name}\" (it may flash in the taskbar instead)")
            }
        }
        "minimize" | "minimise" | "hide" => {
            // SAFETY: asynchronous show command on a valid window.
            unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) };
            format!("minimized \"{name}\"")
        }
        "maximize" | "maximise" => {
            // SAFETY: as above.
            unsafe { ShowWindowAsync(hwnd, SW_MAXIMIZE) };
            force_foreground(hwnd);
            format!("maximized \"{name}\"")
        }
        "restore" | "unmaximize" => {
            // SAFETY: as above.
            unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
            format!("restored \"{name}\"")
        }
        "close" => {
            // SAFETY: posting WM_CLOSE asks the app to close (it may prompt to save).
            if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
                return Err(KratosError::Denied(format!("Windows refused to close \"{name}\" (it may run as administrator)")));
            }
            format!("asked \"{name}\" to close")
        }
        "tile" | "snap" => {
            let zone = match zone {
                Some(z) if !z.trim().is_empty() => layout::parse_zone(z).ok_or_else(|| {
                    KratosError::Denied(format!(
                        "unknown tile zone `{z}` (left, right, top, bottom, center, top_left, top_right, bottom_left, bottom_right)"
                    ))
                })?,
                _ => TileZone::Left,
            };
            let target = layout::zone_area(work_area_of(hwnd), zone);
            if !place(hwnd, target) {
                return Err(KratosError::Denied(format!("Windows refused to move \"{name}\" (it may run as administrator)")));
            }
            force_foreground(hwnd);
            format!("tiled \"{name}\" to the {}", layout::zone_label(zone))
        }
        other => {
            return Err(KratosError::Denied(format!(
                "unknown window operation `{other}` (focus, minimize, maximize, restore, close, tile)"
            )));
        }
    };
    Ok(summary)
}

/// A monitor with its native handle (for grouping windows).
struct Monitor {
    handle: HMONITOR,
    info: MonitorInfo,
}

unsafe extern "system" fn monitor_proc(mon: HMONITOR, _dc: HDC, _rect: *mut RECT, lparam: LPARAM) -> i32 {
    // SAFETY: lparam is the Vec passed to EnumDisplayMonitors below.
    let list = unsafe { &mut *(lparam as *mut Vec<Monitor>) };
    // SAFETY: a zeroed MONITORINFO with cbSize set is the documented input.
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    // SAFETY: `mon` is supplied by the enumeration.
    if unsafe { GetMonitorInfoW(mon, &mut mi) } == 0 {
        return 1;
    }
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    // SAFETY: writes two u32 values; failure leaves the 96 DPI defaults.
    let scale = if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } == 0 { dpi_x as f32 / 96.0 } else { 1.0 };
    list.push(Monitor {
        handle: mon,
        info: MonitorInfo {
            index: 0,
            bounds: Area::from_edges(mi.rcMonitor.left, mi.rcMonitor.top, mi.rcMonitor.right, mi.rcMonitor.bottom).to_rect(),
            work: Area::from_edges(mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom).to_rect(),
            primary: mi.dwFlags & 1 != 0,
            scale,
        },
    });
    1
}

/// Monitors: primary first, then left to right, top to bottom.
fn monitor_list() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only runs during this call and receives `list`.
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(monitor_proc), &mut list as *mut Vec<Monitor> as LPARAM) };
    list.sort_by_key(|m| (!m.info.primary, m.info.bounds.x, m.info.bounds.y));
    for (i, m) in list.iter_mut().enumerate() {
        m.info.index = i;
    }
    list
}

/// Every connected display in virtual-desktop pixels with its DPI scale.
pub fn monitors() -> Vec<MonitorInfo> {
    monitor_list().into_iter().map(|m| m.info).collect()
}

/// Bounds of monitor `index` (0 = primary).
pub fn monitor_bounds(index: usize) -> Option<Area> {
    monitor_list()
        .into_iter()
        .nth(index)
        .map(|m| Area::new(m.info.bounds.x, m.info.bounds.y, m.info.bounds.width as i32, m.info.bounds.height as i32))
}

/// Tile every visible, non-minimized application window on its own monitor.
pub fn tile_all(layout_name: &str) -> Result<Value> {
    let layout = GridLayout::parse(layout_name)
        .ok_or_else(|| KratosError::Denied(format!("unknown layout `{layout_name}` (grid, columns, rows)")))?;
    let monitors = monitor_list();
    if monitors.is_empty() {
        return Err(KratosError::Backend("no display is attached".into()));
    }
    // SAFETY: read-only queries per window.
    let windows: Vec<Entry> = entries().into_iter().filter(|e| unsafe { IsIconic(e.hwnd) } == 0).collect();
    let mut groups: Vec<Vec<HWND>> = vec![Vec::new(); monitors.len()];
    for e in &windows {
        // SAFETY: plain query on a live window handle.
        let mon = unsafe { MonitorFromWindow(e.hwnd, MONITOR_DEFAULTTONEAREST) };
        let slot = monitors.iter().position(|m| m.handle == mon).unwrap_or(0);
        if groups[slot].len() < 16 {
            groups[slot].push(e.hwnd);
        }
    }
    let mut tiled = 0usize;
    let mut used = 0usize;
    for (m, group) in monitors.iter().zip(&groups) {
        if group.is_empty() {
            continue;
        }
        used += 1;
        let work = Area::new(m.info.work.x, m.info.work.y, m.info.work.width as i32, m.info.work.height as i32);
        for (hwnd, cell) in group.iter().zip(layout::grid_areas(work, group.len(), layout)) {
            if place(*hwnd, cell) {
                tiled += 1;
            }
        }
    }
    Ok(json!({
        "tiled": tiled,
        "monitors": used.max(1),
        "layout": layout.label(),
        "summary": format!("tiled {tiled} window(s) in a {} across {} display(s)", layout.label(), used.max(1)),
    }))
}

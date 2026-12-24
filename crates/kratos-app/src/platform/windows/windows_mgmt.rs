//! Window inventory and control: the Alt-Tab style window list, focus that
//! works past the foreground lock, snap-zone tiling inside a monitor's work
//! area (compensating for invisible DWM borders), whole-desktop tiling and
//! the monitor list.

use crate::platform::logic::from_wide;
use crate::platform::logic::layout::{self, Area, GridLayout};
use crate::platform::logic::winpick::{self, Pick};
use crate::platform::HUD_WINDOW_CLASS;
use kratos_actions::truncate;
use kratos_core::gate::{InputTarget, Surface};
use kratos_core::{KratosError, MonitorInfo, Result, TileZone, WindowInfo};
use serde_json::{json, Value};
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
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
    BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetLastActivePopup, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindowAsync, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GW_OWNER, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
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

/// The dialog (or other owned window) that has the keyboard, which the plain
/// list leaves out: Save As, Print, "Save changes?".
fn front_dialog() -> Option<Entry> {
    // SAFETY: plain query.
    let hwnd = unsafe { GetForegroundWindow() };
    let s = surface(hwnd);
    if hwnd.is_null() || s.kratos || s.title.trim().is_empty() || is_shell_window(hwnd) {
        return None;
    }
    let info = WindowInfo { title: s.title, app: s.process, rect: frame_of(hwnd).to_rect(), focused: true };
    Some(Entry { hwnd, info })
}

/// Find a window: `active`/`foreground`/`current` (or empty) is the window
/// with the keyboard; anything else goes through [`winpick::pick`]. `strict`
/// asks instead of taking the front one when several windows carry the name.
fn find(title: &str, strict: bool) -> Result<Entry> {
    let mut list = entries();
    if !list.iter().any(|e| e.info.focused) {
        if let Some(dialog) = front_dialog() {
            list.insert(0, dialog);
        }
    }
    let lower = title.trim().to_lowercase();
    let pos = if lower.is_empty() || matches!(lower.as_str(), "active" | "foreground" | "current" | "focused" | "this" | "*") {
        Some(list.iter().position(|e| e.info.focused).unwrap_or(0))
    } else {
        let names: Vec<(&str, &str)> = list.iter().map(|e| (e.info.title.as_str(), e.info.app.as_str())).collect();
        match winpick::pick(&names, title) {
            Pick::Nothing => None,
            Pick::One(i) => Some(i),
            Pick::Several(hits) if strict => {
                let titles: Vec<String> = hits.iter().take(4).map(|i| format!("\"{}\"", truncate(names[*i].0, 60))).collect();
                return Err(KratosError::Denied(format!("several windows match \"{}\": {}; which one?", title.trim(), titles.join(", "))));
            }
            Pick::Several(hits) => hits.first().copied(),
        }
    };
    pos.and_then(|i| list.into_iter().nth(i)).ok_or_else(|| KratosError::Denied(format!("no open window matches \"{}\"", title.trim())))
}

/// `find_window {title}`: the one window a card would name, or a question.
pub fn find_window(title: &str) -> Result<Value> {
    let e = find(title, true)?;
    Ok(json!({ "hwnd": e.hwnd as usize as i64, "title": e.info.title, "app": e.info.app }))
}

/// Who owns a window and whether it is one of ours, for the safety gate.
fn surface(hwnd: HWND) -> Surface {
    let mut pid = 0u32;
    // SAFETY: a null or stale handle leaves pid at 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let r = frame_of(hwnd);
    Surface {
        hwnd: hwnd as usize as i64,
        process: process_exe_name(pid),
        class: class_of(hwnd),
        title: title_of(hwnd),
        kratos: super::input::is_kratos(hwnd),
        rect: [r.x, r.y, r.w, r.h],
    }
}

/// The window that has the keyboard. Windows has none for a moment while it
/// switches; the lock screen and elevation prompts never show one.
pub(super) fn keyboard_hwnd() -> Result<HWND> {
    for _ in 0..10 {
        // SAFETY: plain query.
        let hwnd = unsafe { GetForegroundWindow() };
        if !hwnd.is_null() {
            return Ok(hwnd);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(KratosError::Denied("no window has the keyboard right now (a locked screen or an elevation prompt?)".into()))
}

pub(super) fn keyboard_surface() -> Result<Surface> {
    keyboard_hwnd().map(surface)
}

/// The window under a point.
pub(super) fn surface_at(x: i32, y: i32) -> Option<Surface> {
    // SAFETY: plain queries; GetAncestor accepts what WindowFromPoint returned.
    let root = unsafe {
        let hit = WindowFromPoint(POINT { x, y });
        if hit.is_null() {
            return None;
        }
        GetAncestor(hit, GA_ROOT)
    };
    (!root.is_null()).then(|| surface(root))
}

/// `input_target {at? | pointer?, control?}`: the window (and control) that
/// would get a key, or a click at that point.
pub fn input_target(arg: &Value) -> Result<Value> {
    let n = |i: usize| arg.pointer(&format!("/at/{i}")).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok());
    let point = match (n(0), n(1)) {
        (Some(x), Some(y)) => Some((x, y)),
        _ if arg.get("pointer").and_then(Value::as_bool) == Some(true) => Some(super::input::cursor_pos()),
        _ => None,
    };
    let window = match point {
        Some((x, y)) => surface_at(x, y).ok_or_else(|| KratosError::Denied(format!("there is no window at {x}, {y}")))?,
        None => keyboard_surface()?,
    };
    let behind = if window.kratos { front_app_window().map(surface) } else { None };
    let wanted = arg.get("control").and_then(Value::as_bool) == Some(true) && !window.kratos;
    // the first question often only wakes an app's accessibility, so ask twice
    let control = wanted.then(|| super::uia::control_at(point, false).or_else(|_| super::uia::control_at(point, true)));
    let unanswered = matches!(control, Some(Err(_)));
    Ok(serde_json::to_value(InputTarget { window, behind, control: control.and_then(Result::ok), unanswered })?)
}

/// Put one window in front, or the dialog it has open. The caller checks the result.
pub fn focus_hwnd(hwnd: i64) -> Result<Value> {
    super::input::check()?;
    let hwnd = hwnd as usize as HWND;
    // SAFETY: IsWindow accepts any value; the popup query needs a valid window.
    let popup = unsafe {
        if IsWindow(hwnd) == 0 {
            return Err(KratosError::Denied("that window has closed".into()));
        }
        GetLastActivePopup(hwnd)
    };
    let focused = force_foreground(if popup.is_null() { hwnd } else { popup });
    Ok(json!({ "focused": focused }))
}

/// Index of the monitor showing the app window the owner is working in.
pub fn front_monitor() -> usize {
    let front = front_dialog().map(|e| e.hwnd).or_else(focused_app_window);
    let Some(hwnd) = front else { return 0 };
    // SAFETY: plain query on a live window.
    let shown = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_list().iter().position(|m| m.handle == shown).unwrap_or(0)
}

/// Origin of monitor `index` in desktop pixels.
pub fn monitor_origin(index: usize) -> (i32, i32) {
    monitor_bounds(index).map_or((0, 0), |a| (a.x, a.y))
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
    super::input::check()?;
    let entry = find(title, operation.trim().eq_ignore_ascii_case("close"))?;
    operate(entry.hwnd, &entry.info.title, operation, zone)
}

/// [`control`] for the exact window a card named.
pub fn control_hwnd(hwnd: i64, title: &str, operation: &str, zone: Option<&str>) -> Result<String> {
    let hwnd = hwnd as usize as HWND;
    if surface(hwnd).kratos {
        return Err(KratosError::Denied("that is one of my own windows".into()));
    }
    operate(hwnd, title, operation, zone)
}

fn operate(hwnd: HWND, title: &str, operation: &str, zone: Option<&str>) -> Result<String> {
    super::input::check()?;
    let name = truncate(title, 60);
    // SAFETY: the handle came from EnumWindows moments ago; IsWindow guards
    // against it having closed since.
    if unsafe { IsWindow(hwnd) } == 0 {
        return Err(KratosError::Denied(format!("window \"{name}\" closed before it could be controlled")));
    }
    let op = operation.trim().to_lowercase();
    let summary = match op.as_str() {
        "focus" | "activate" | "show" | "switch" => {
            // a window that is being restored takes a moment
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
            while !force_foreground(hwnd) {
                if std::time::Instant::now() >= deadline {
                    return Err(KratosError::Denied(format!(
                        "Windows kept another window in front of \"{name}\" (it may flash in the taskbar instead)"
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            format!("focused \"{name}\"")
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
    super::input::check()?;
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

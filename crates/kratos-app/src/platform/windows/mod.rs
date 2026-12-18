//! Native Windows 11 backend (compiled only for `cfg(windows)`).
//!
//! Everything here is Win32 through `windows-sys`: no PowerShell, no Python,
//! no web view. The functions are thin and synchronous so they can be called
//! from the bridge and the HUD without extra threads.
//!
//! Covered here: window inventory and control, synthetic input through
//! `SendInput` (pointer, buttons, wheel, Unicode typing, virtual keys and
//! hotkeys), media keys, power-plan switching with `powercfg`,
//! `EmptyWorkingSet`, per-process executable lookup, display-capture exclusion
//! (`SetWindowDisplayAffinity`), `HKCU\...\Run` startup registration, DPAPI
//! secret storage (`secrets`), SAPI speech (`tts`), the global hotkeys and
//! double-Esc hook (`hotkeys`), GDI screen capture (`capture`) and clipboard
//! access (`clipboard`).

mod capture;
mod clipboard;
pub mod hotkeys;
mod secrets;
mod tts;

use kratos_actions::{truncate, PortableHooks};
use kratos_core::HealthCheck;
use kratos_core::{KratosError, MediaAction, Rect, Result, WindowInfo};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEINPUT, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP, VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB,
    VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    SetForegroundWindow, SetWindowDisplayAffinity, ShowWindow, SM_CXSCREEN, SM_CYSCREEN, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WDA_EXCLUDEFROMCAPTURE,
};

/// Which startup registrations the HUD can install.
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    let list = &mut *(lparam as *mut Vec<WindowInfo>);
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return 1;
    }
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    let title = from_wide(&buf);
    if title.trim().is_empty() {
        return 1;
    }
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetWindowRect(hwnd, &mut rect);
    if (rect.right - rect.left) < 8 || (rect.bottom - rect.top) < 8 {
        return 1;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    let app = process_exe_name(pid);
    // Skip the HUD itself and other shell surface windows without an app.
    if app.eq_ignore_ascii_case("kratos.exe") {
        return 1;
    }
    list.push(WindowInfo {
        title,
        app,
        rect: Rect { x: rect.left, y: rect.top, width: (rect.right - rect.left).max(0) as u32, height: (rect.bottom - rect.top).max(0) as u32 },
        focused: GetForegroundWindow() == hwnd,
    });
    1
}

fn process_exe_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return String::new();
        }
        let mut buf = vec![0u16; 520];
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

/// All visible top-level windows with a title and a non-trivial size.
pub fn list_windows() -> Vec<WindowInfo> {
    let mut list: Vec<WindowInfo> = Vec::new();
    unsafe {
        EnumWindows(Some(enum_window_proc), &mut list as *mut Vec<WindowInfo> as LPARAM);
    }
    list.sort_by(|a, b| b.rect.width.saturating_mul(b.rect.height).cmp(&a.rect.width.saturating_mul(a.rect.height)));
    list
}

/// Find the topmost matching window. `title` matches case-insensitively on a
/// substring, or use `active` to select the foreground window.
fn find_window(title: &str) -> Option<WindowInfo> {
    let needle = title.trim().to_ascii_lowercase();
    if needle.is_empty() || needle == "active" || needle == "*" {
        return list_windows().into_iter().find(|w| w.focused);
    }
    list_windows().into_iter().find(|w| w.title.to_ascii_lowercase().contains(&needle))
}

fn show_matching(title: &str, cmd: i32) -> Result<String> {
    let Some(info) = find_window(title) else {
        return Err(KratosError::Denied(format!("no visible window matches \"{title}\"")));
    };
    struct Ctx<'a> {
        target: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; len as usize + 1];
        GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if from_wide(&buf) == ctx.target {
            ctx.found = Some(hwnd);
            return 0;
        }
        1
    }
    let mut ctx = Ctx { target: &info.title, found: None };
    unsafe { EnumWindows(Some(proc), &mut ctx as *mut Ctx as LPARAM) };
    let hwnd = ctx.found.ok_or_else(|| KratosError::Denied(format!("window \"{}\" closed before it could be controlled", info.title)))?;
    unsafe {
        match cmd {
            SW_RESTORE => {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
                BringWindowToTop(hwnd);
            }
            other => {
                ShowWindow(hwnd, other);
            }
        }
    }
    let verb = match cmd {
        SW_MINIMIZE => "minimized",
        SW_MAXIMIZE => "maximized",
        SW_RESTORE => "focused",
        _ => "updated",
    };
    Ok(format!("window \"{}\" {verb}", truncate(&info.title, 48)))
}

// ---------------------------------------------------------------------------
// Synthetic input (SendInput)
// ---------------------------------------------------------------------------

fn send(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk as VIRTUAL_KEY, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// Direct cursor move (absolute pixels via the normalized mouse axis).
pub fn pointer_move(x: i32, y: i32) -> Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN).max(1), GetSystemMetrics(SM_CYSCREEN).max(1)) };
    let nx = ((x as i64 * 65535) / (sw as i64 - 1).max(1)).clamp(0, 65535) as i32;
    let ny = ((y as i64 * 65535) / (sh as i64 - 1).max(1)).clamp(0, 65535) as i32;
    // MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
    send(&[mouse_input(nx, ny, 0, 0x0001 | 0x8000)]);
    Ok(())
}

fn button_flags(button: kratos_core::Button) -> (u32, u32) {
    use kratos_core::Button;
    match button {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        Button::Middle => (0x0020, 0x0040),
    }
}

/// Press and release a mouse button at a pixel position.
pub fn click(x: i32, y: i32, button: kratos_core::Button, double: bool) -> Result<()> {
    pointer_move(x, y)?;
    let (down, up) = button_flags(button);
    send(&[mouse_input(0, 0, 0, down), mouse_input(0, 0, 0, up)]);
    if double {
        std::thread::sleep(Duration::from_millis(40));
        send(&[mouse_input(0, 0, 0, down), mouse_input(0, 0, 0, up)]);
    }
    Ok(())
}

/// Type text as Unicode code units so any keyboard layout works.
pub fn type_text(text: &str) -> Result<()> {
    for unit in text.encode_utf16() {
        send(&[key_input(0, unit, KEYEVENTF_UNICODE), key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]);
        std::thread::sleep(Duration::from_millis(4));
    }
    Ok(())
}

fn vk_for_name(name: &str) -> Option<u16> {
    let lower = name.trim().to_ascii_lowercase();
    let named: &[(&str, u16)] = &[
        ("enter", VK_RETURN), ("return", VK_RETURN), ("tab", VK_TAB), ("esc", VK_ESCAPE), ("escape", VK_ESCAPE),
        ("ctrl", VK_CONTROL), ("control", VK_CONTROL), ("alt", VK_MENU), ("shift", VK_SHIFT),
        ("win", 0x5B), ("space", 0x20), ("backspace", 0x08), ("delete", 0x2E), ("del", 0x2E), ("home", 0x24), ("end", 0x23),
        ("pageup", 0x21), ("pagedown", 0x22), ("left", 0x25), ("up", 0x26), ("right", 0x27), ("down", 0x28),
        ("f1", 0x70), ("f2", 0x71), ("f3", 0x72), ("f4", 0x73), ("f5", 0x74), ("f6", 0x75), ("f7", 0x76), ("f8", 0x77),
        ("f9", 0x78), ("f10", 0x79), ("f11", 0x7A), ("f12", 0x7B),
    ];
    if let Some((_, vk)) = named.iter().find(|(n, _)| *n == lower) {
        return Some(*vk);
    }
    if lower.len() == 1 {
        let ch = lower.chars().next()? as u16;
        let scan = unsafe { VkKeyScanW(ch) };
        if scan >= 0 {
            return Some((scan & 0xFF) as u16);
        }
    }
    None
}

/// Press a named key once.
pub fn press_key(name: &str) -> Result<()> {
    let vk = vk_for_name(name).ok_or_else(|| KratosError::Denied(format!("unknown key name `{name}`")))?;
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    send(&[key_input(vk, scan, 0), key_input(vk, scan, KEYEVENTF_KEYUP)]);
    Ok(())
}

/// Press a chord such as `["ctrl", "shift", "s"]`: modifiers down, key, then
/// release in reverse order.
pub fn hotkey(keys: &[String]) -> Result<()> {
    if keys.is_empty() {
        return Err(KratosError::Denied("hotkey needs at least one key".into()));
    }
    let vks: Vec<u16> = keys.iter().map(|k| vk_for_name(k).ok_or_else(|| KratosError::Denied(format!("unknown key name `{k}`")))).collect::<Result<_>>()?;
    let mut down = Vec::new();
    for &vk in &vks {
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let extended = matches!(vk, 0x21..=0x28 | 0x2D..=0x2E | 0x5B..=0x5C);
        down.push(key_input(vk, scan, if extended { 0x0001 } else { 0 }));
    }
    send(&down);
    std::thread::sleep(Duration::from_millis(25));
    let up: Vec<INPUT> = down.iter().rev().map(|i| {
        let mut copy = *i;
        unsafe { copy.Anonymous.ki.dwFlags |= KEYEVENTF_KEYUP };
        copy
    }).collect();
    send(&up);
    Ok(())
}

/// Wheel scroll at a pixel position (one notch = 120 units).
pub fn scroll(x: i32, y: i32, _dx: i32, dy: i32) -> Result<()> {
    pointer_move(x, y)?;
    let steps = (dy.abs() as f32 / 120.0).ceil().max(1.0) as i32;
    for _ in 0..steps.min(40) {
        let delta = if dy >= 0 { 120u32 } else { (-120i32) as u32 };
        send(&[mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL)]);
        std::thread::sleep(Duration::from_millis(12));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Media, power, memory
// ---------------------------------------------------------------------------

/// Native media keys through `SendInput`.
pub fn media(action: MediaAction) -> Result<String> {
    let vk = match action {
        MediaAction::PlayPause => VK_MEDIA_PLAY_PAUSE,
        MediaAction::Next => VK_MEDIA_NEXT_TRACK,
        MediaAction::Previous => VK_MEDIA_PREV_TRACK,
        MediaAction::Stop => VK_MEDIA_STOP,
        MediaAction::Mute => VK_VOLUME_MUTE,
        MediaAction::VolumeUp => VK_VOLUME_UP,
        MediaAction::VolumeDown => VK_VOLUME_DOWN,
    };
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    send(&[key_input(vk, scan, 0), key_input(vk, scan, KEYEVENTF_KEYUP)]);
    Ok(format!("media key {action:?} sent"))
}

/// Switch between the Balanced and High Performance plans with `powercfg`.
pub fn power_plan(performance: bool) -> Result<String> {
    const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
    const HIGH: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
    let scheme = if performance { HIGH } else { BALANCED };
    use std::os::windows::process::CommandExt;
    let status = Command::new("powercfg")
        .args(["/setactive", scheme])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status()
        .map_err(|e| KratosError::Backend(format!("powercfg not available: {e}")))?;
    if status.success() {
        Ok(format!("power plan -> {}", if performance { "high performance" } else { "balanced" }))
    } else {
        Err(KratosError::Backend("powercfg refused to switch the plan (this SKU may not offer it)".into()))
    }
}

/// Ask Windows to trim this process's working set.
pub fn trim_working_set() -> Result<String> {
    let ok = unsafe { windows_sys::Win32::System::ProcessStatus::EmptyWorkingSet(GetCurrentProcess()) };
    if ok != 0 {
        Ok("working set trimmed".into())
    } else {
        Err(KratosError::Backend("EmptyWorkingSet failed".into()))
    }
}

/// Exclude a window from screen capture (used by the HUD after it is created).
pub fn exclude_from_capture(hwnd_isize: isize) -> bool {
    unsafe { SetWindowDisplayAffinity(hwnd_isize as HWND, WDA_EXCLUDEFROMCAPTURE) != 0 }
}

// ---------------------------------------------------------------------------
// Startup registration (HKCU\...\Run)
// ---------------------------------------------------------------------------

fn run_key_value_name() -> Vec<u16> {
    wide("Kratos")
}

/// Register or remove the per-user startup entry pointing at `exe`.
pub fn set_startup(exe: &str, enabled: bool) -> Result<String> {
    let key_path = wide(RUN_KEY);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let opened = RegOpenKeyExW(HKEY_CURRENT_USER, key_path.as_ptr(), 0, KEY_SET_VALUE, &mut key);
        if opened != 0 {
            return Err(KratosError::Backend(format!("cannot open HKCU\\{RUN_KEY} (error {opened})")));
        }
        let value_name = run_key_value_name();
        let result = if enabled {
            let command = wide(&format!("\"{exe}\" run --minimized"));
            // REG_SZ includes the terminating NUL in its byte length.
            let rc = RegSetValueExW(key, value_name.as_ptr(), 0, REG_SZ, command.as_ptr() as *const u8, (command.len() * 2) as u32);
            RegCloseKey(key);
            if rc == 0 {
                Ok(format!("startup enabled: \"{exe}\" run --minimized"))
            } else {
                Err(KratosError::Backend(format!("cannot write the startup value (error {rc})")))
            }
        } else {
            let rc = RegDeleteValueW(key, value_name.as_ptr());
            RegCloseKey(key);
            // ERROR_FILE_NOT_FOUND (2) means it was already off.
            if rc == 0 || rc == 2 {
                Ok("startup disabled".into())
            } else {
                Err(KratosError::Backend(format!("cannot remove the startup value (error {rc})")))
            }
        };
        result
    }
}

// ---------------------------------------------------------------------------
// system_control dispatcher
// ---------------------------------------------------------------------------

fn require_str<'a>(arg: &'a Value, key: &str) -> Result<&'a str> {
    arg.get(key).and_then(Value::as_str).ok_or_else(|| KratosError::Other(format!("`{key}` must be a string")))
}

/// Shared entry point called from `NativeHooks::system_control`.
pub fn system_control(base: &PortableHooks, op: &str, arg: &Value) -> Result<Value> {
    match op {
        "media" => {
            let action: MediaAction = serde_json::from_value(arg.clone()).map_err(|e| KratosError::Other(format!("invalid media action: {e}")))?;
            Ok(json!({ "summary": media(action)? }))
        }
        "power_plan" => {
            let performance = arg.get("performance").and_then(Value::as_bool).unwrap_or(false);
            Ok(json!({ "summary": power_plan(performance)? }))
        }
        "trim_working_set" => Ok(json!({ "summary": trim_working_set()? })),
        "list_windows" => Ok(json!(list_windows())),
        "window_control" => {
            let title = require_str(arg, "title")?;
            let cmd = match require_str(arg, "operation")? {
                "focus" => SW_RESTORE,
                "minimize" => SW_MINIMIZE,
                "maximize" => SW_MAXIMIZE,
                other => return Err(KratosError::Other(format!("unknown window operation `{other}`"))),
            };
            Ok(json!({ "summary": show_matching(title, cmd)? }))
        }
        "startup" => {
            let enabled = arg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let exe = arg.get("exe").and_then(Value::as_str).map(str::to_string).or_else(|| std::env::current_exe().ok().map(|p| p.display().to_string())).unwrap_or_else(|| "kratos.exe".into());
            Ok(json!({ "summary": set_startup(&exe, enabled)? }))
        }
        "act" => act(arg),
        "overlay" => Ok(json!({ "shapes": arg, "note": "offscreen overlay composition is performed by the HUD renderer" })),
        "speak" => {
            let _ = base;
            let text = require_str(arg, "text")?;
            Ok(json!({ "summary": tts::speak(text)? }))
        }
        "clipboard" => match arg.get("op").and_then(Value::as_str).unwrap_or("get") {
            "get" => Ok(json!({ "text": clipboard::get_text()? })),
            "set" => {
                let text = require_str(arg, "text")?;
                Ok(json!({ "summary": clipboard::set_text(text)? }))
            }
            other => Err(KratosError::Other(format!("unknown clipboard op `{other}` (expected `get` or `set`)"))),
        },
        "capture_screen" => {
            let (width, height, png) = capture::capture_primary_png()?;
            use base64::Engine as _;
            Ok(json!({
                "width": width,
                "height": height,
                "png_base64": base64::engine::general_purpose::STANDARD.encode(&png),
            }))
        }
        "secret_store" => {
            let (name, value) = (require_str(arg, "name")?, require_str(arg, "value")?);
            Ok(json!({ "summary": secrets::store(name, value)? }))
        }
        "secret_load" => {
            let name = require_str(arg, "name")?;
            Ok(json!({ "name": name, "value": secrets::load(name)? }))
        }
        "secret_remove" => {
            let name = require_str(arg, "name")?;
            Ok(json!({ "summary": secrets::remove(name)? }))
        }
        other => Err(KratosError::NotConfigured(format!("native control op `{other}` is unavailable on Windows"))),
    }
}

/// Execute one `kratos_core::Action` through `SendInput` and Win32.
fn act(action: &Value) -> Result<Value> {
    let kind = action.get("type").and_then(Value::as_str).ok_or_else(|| KratosError::Other("action.type is required".into()))?;
    let num = |key: &str| action.get(key).and_then(Value::as_i64).unwrap_or(0) as i32;
    let summary = match kind {
        "move" => {
            pointer_move(num("x"), num("y"))?;
            "pointer moved".to_string()
        }
        "click" => {
            click(num("x"), num("y"), parse_button(action), false)?;
            format!("click at {}, {}", num("x"), num("y"))
        }
        "double_click" => {
            click(num("x"), num("y"), parse_button(action), true)?;
            "double-click".to_string()
        }
        "scroll" => {
            scroll(num("x"), num("y"), num("dx"), num("dy"))?;
            "scrolled".to_string()
        }
        "type" => {
            type_text(require_str(action, "text")?)?;
            "typed".to_string()
        }
        "key" => {
            press_key(require_str(action, "key")?)?;
            "key pressed".to_string()
        }
        "hotkey" => {
            let keys: Vec<String> = action.get("keys").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
            hotkey(&keys)?;
            "hotkey sent".to_string()
        }
        "wait" => {
            std::thread::sleep(Duration::from_millis(num("ms").clamp(0, 60_000) as u64));
            "waited".to_string()
        }
        "focus_window" => show_matching(require_str(action, "title")?, SW_RESTORE)?,
        "minimize_window" => show_matching(require_str(action, "title")?, SW_MINIMIZE)?,
        "maximize_window" => show_matching(require_str(action, "title")?, SW_MAXIMIZE)?,
        "close_window" => return Err(KratosError::Denied("close_window is held for local handling by the HUD".into())),
        other => return Err(KratosError::NotConfigured(format!("native action `{other}` is not available on Windows"))),
    };
    Ok(json!({ "summary": summary }))
}

fn parse_button(action: &Value) -> kratos_core::Button {
    match action.get("button").and_then(Value::as_str) {
        Some("right") => kratos_core::Button::Right,
        Some("middle") => kratos_core::Button::Middle,
        _ => kratos_core::Button::Left,
    }
}

// ---------------------------------------------------------------------------
// Health checks reported by `kratos doctor`
// ---------------------------------------------------------------------------

/// Per-feature checks for the native Windows backend. Every check only reads
/// state (no COM object is created, no clipboard is opened).
pub fn platform_checks() -> Vec<HealthCheck> {
    let mut checks = Vec::new();
    // SAFETY: plain query of the primary display metrics.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    checks.push(HealthCheck::ok("capture", "Screen capture", format!("GDI primary-screen capture ready ({w}x{h})")));
    checks.push(HealthCheck::ok(
        "secrets",
        "DPAPI secret store",
        format!("%APPDATA%\\Kratos\\secrets ({})", if secrets::available() { "available" } else { "APPDATA not set" }),
    ));
    checks.push(HealthCheck::ok(
        "hotkeys",
        "Global hotkeys",
        "Alt+Space wake and double-Esc kill switch (low-level keyboard hook, no window needed)".to_string(),
    ));
    checks.push(HealthCheck::ok(
        "input",
        "Synthetic input",
        "SendInput keyboard, pointer, wheel and window control".to_string(),
    ));
    checks.push(HealthCheck::ok(
        "speech",
        "Speech synthesis",
        "SAPI 5 SpVoice via COM (also exposed as the `speak` system-control op)".to_string(),
    ));
    checks.push(HealthCheck::ok(
        "clipboard",
        "Clipboard",
        "Unicode text read/write through the Win32 clipboard".to_string(),
    ));
    checks
}

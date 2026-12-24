//! The picture source for [`crate::look`]: the display with the window in
//! front, plus the window list that says what must be hidden.
//!
//! Pixels stay in caller-owned memory. Nothing here writes or logs one.

use super::{capture, windows_mgmt};
use crate::look::{Line, Screen, Shot};
use kratos_eyes::pixels::Rect;
use kratos_eyes::{Shown, WindowFacts};
use std::collections::HashMap;
use std::sync::Mutex;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND as SysHwnd, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, ShowWindowAsync, GWL_EXSTYLE, SW_MINIMIZE, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

/// `WS_EX_NOREDIRECTIONBITMAP`: the window is composed elsewhere and may be see-through.
const NO_REDIRECTION: u32 = 0x0020_0000;
/// Browsers whose private windows are only named so for accessibility.
const BROWSERS: &[&str] = &["chrome.exe", "brave.exe", "msedge.exe", "vivaldi.exe", "opera.exe"];

/// True while another desktop owns the screen (lock, UAC, sign-in).
fn secure_desktop() -> bool {
    // SAFETY: the handle is closed below; the name buffer is sized in bytes.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, 0x0001 /* DESKTOP_READOBJECTS */);
        if desktop.is_null() {
            return true;
        }
        let mut name = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr().cast(), std::mem::size_of_val(&name) as u32, &mut needed);
        CloseDesktop(desktop);
        if ok == 0 {
            return true;
        }
        let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        !String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("default")
    }
}

fn window_rect(hwnd: SysHwnd) -> Option<Rect> {
    // SAFETY: a zeroed RECT is valid.
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: the out-struct matches the attribute's size.
    let hr = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut r as *mut RECT).cast(), std::mem::size_of::<RECT>() as u32)
    };
    (hr >= 0 && r.right > r.left && r.bottom > r.top).then(|| Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top })
}

fn cloaked(hwnd: SysHwnd) -> bool {
    let mut value = 0u32;
    // SAFETY: a DWORD attribute into a DWORD.
    let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut value as *mut u32).cast(), 4) };
    hr >= 0 && value != 0
}

/// Windows that stay out of captures (KRATOS's own) cover nothing in a
/// picture: what lies behind them shows.
fn left_out_of_captures(hwnd: SysHwnd) -> bool {
    let mut affinity = 0u32;
    // SAFETY: a plain query; a dead handle answers false.
    unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) != 0 && affinity != 0 }
}

unsafe extern "system" fn collect(hwnd: SysHwnd, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the Vec passed by `visible`, alive for the whole enumeration.
    let out = unsafe { &mut *(data as *mut Vec<isize>) };
    out.push(hwnd as isize);
    1
}

/// Visible top-level windows, front first.
fn visible() -> Result<Vec<isize>, String> {
    let mut all: Vec<isize> = Vec::with_capacity(256);
    // SAFETY: the callback only pushes into `all`.
    if unsafe { EnumWindows(Some(collect), &mut all as *mut _ as LPARAM) } == 0 {
        return Err("the window list cannot be read".into());
    }
    all.retain(|&h| {
        let hwnd = h as SysHwnd;
        // SAFETY: plain queries; dead handles answer false.
        unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && !cloaked(hwnd) }
    });
    Ok(all)
}

/// The desktop of the signed-in user.
#[derive(Default)]
pub struct Desktop {
    /// Accessible names by window and title, so UI Automation is asked once.
    names: Mutex<HashMap<(isize, String), String>>,
}

impl Desktop {
    /// `None`: UI Automation did not answer, so nobody knows.
    fn accessible_name(&self, hwnd: isize, title: &str) -> Option<String> {
        let key = (hwnd, title.to_string());
        if let Some(name) = self.names.lock().ok()?.get(&key) {
            return Some(name.clone());
        }
        // SAFETY: joining the multithreaded apartment (or finding this thread in
        // one) and standard in-process activation; a window that died just fails.
        let name = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            uia.ElementFromHandle(HWND(hwnd as *mut _)).and_then(|e| e.CurrentName()).ok()?.to_string()
        };
        let mut names = self.names.lock().ok()?;
        if names.len() > 256 {
            names.clear();
        }
        names.insert(key, name.clone());
        Some(name)
    }

    /// The visible windows, front first, and where KRATOS's own ones are that
    /// show in a picture.
    fn windows(&self) -> Result<(Vec<Shown>, Vec<Rect>), String> {
        // SAFETY: returns null when nothing is in front.
        let front = unsafe { GetForegroundWindow() } as isize;
        let mut out: Vec<Shown> = Vec::new();
        let mut ours: Vec<Rect> = Vec::new();
        // KRATOS's own window in front: the owner means the app behind it
        let mut behind_own = false;
        for h in visible()? {
            let hwnd = h as SysHwnd;
            let Some(rect) = window_rect(hwnd) else { continue };
            let mut title = [0u16; 512];
            let mut pid = 0u32;
            // SAFETY: the buffer length is passed; `pid` is a plain out value.
            let (len, style) = unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
                (GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32), GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32)
            };
            let title = String::from_utf16_lossy(&title[..len.max(0) as usize]);
            let exe = windows_mgmt::process_exe_name(pid);
            let browser = BROWSERS.iter().any(|b| exe.eq_ignore_ascii_case(b)) && !title.is_empty();
            let accessible = match browser {
                // unknown counts as private: a picture that is missing is better than one too many
                true => self.accessible_name(h, &title).unwrap_or_else(|| "private window".into()),
                false => String::new(),
            };
            let see_through = style & (WS_EX_LAYERED | WS_EX_TRANSPARENT | NO_REDIRECTION) != 0;
            let own = pid == std::process::id();
            behind_own |= own && h == front;
            if own && !left_out_of_captures(hwnd) {
                ours.push(rect);
            }
            let foreground = !own && !title.is_empty() && (h == front || std::mem::take(&mut behind_own));
            out.push(Shown {
                opaque: !see_through && !title.is_empty() && !left_out_of_captures(hwnd),
                foreground,
                rect,
                facts: WindowFacts { exe, title, accessible },
            });
        }
        Ok((out, ours))
    }
}

impl Screen for Desktop {
    fn shoot(&self) -> Result<Shot, String> {
        if secure_desktop() {
            return Err("the PC is locked or Windows asks for permission".into());
        }
        let (before, _) = self.windows()?;
        let frame = capture::capture_monitor(windows_mgmt::front_monitor(), false).map_err(|e| e.to_string())?;
        let (after, own) = self.windows()?;
        Ok(Shot {
            x: frame.origin.0,
            y: frame.origin.1,
            width: frame.width,
            height: frame.height,
            bgra: frame.bgra,
            windows: [before, after],
            own,
        })
    }

    fn read(&self, bgra: &[u8], width: u32, height: u32) -> Option<Vec<Line>> {
        let read = super::ocr::recognize_bgra(bgra, width, height).map_err(|e| tracing::debug!("reading the watched window: {e}")).ok()?;
        let line = |l: &serde_json::Value| {
            let at = |k: &str| l[k].as_i64().unwrap_or(0) as i32;
            Some(Line { text: l["text"].as_str()?.to_string(), x: at("x") + at("w") / 2, y: at("y") + at("h") / 2 })
        };
        Some(read["lines"].as_array()?.iter().filter_map(line).collect())
    }

    fn step_aside(&self) {
        // SAFETY: returns null when nothing is in front.
        let front = unsafe { GetForegroundWindow() };
        for h in visible().unwrap_or_default() {
            let hwnd = h as SysHwnd;
            let mut pid = 0u32;
            // SAFETY: `pid` is a plain out value; a dead handle answers zero.
            let style = unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
                GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
            };
            // the main window has a taskbar button; the orb stays
            if pid == std::process::id() && (style & WS_EX_APPWINDOW != 0 || hwnd == front) {
                // SAFETY: only posts a request to a window of this process.
                unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real desktop of whoever runs the tests; nothing is kept or written.
    #[test]
    fn a_shot_of_this_desktop_is_whole_and_names_at_most_one_front_window() {
        let desktop = Desktop::default();
        let started = std::time::Instant::now();
        match desktop.shoot() {
            Err(why) => assert!(!why.is_empty(), "a locked or headless session says so"),
            Ok(shot) => {
                assert_eq!(shot.bgra.len(), shot.width as usize * shot.height as usize * 4);
                for list in &shot.windows {
                    assert!(list.iter().filter(|w| w.foreground).count() <= 1);
                    assert!(list.iter().all(|w| w.rect.w > 0 && w.rect.h > 0));
                }
                println!("{}x{} with {} windows in {:?}", shot.width, shot.height, shot.windows[1].len(), started.elapsed());
                let started = std::time::Instant::now();
                let lines = desktop.read(&shot.bgra, shot.width, shot.height);
                println!("{:?} lines of text in {:?}", lines.map(|l| l.len()), started.elapsed());
            }
        }
    }
}

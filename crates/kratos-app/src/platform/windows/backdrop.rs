//! DWM composition of the frameless HUD window (Windows 11) and the battery
//! state the HUD shows.
//!
//! * `DwmExtendFrameIntoClientArea(-1)` turns the whole client area into
//!   "glass", so the per-pixel alpha of the DirectComposition swapchain shows
//!   the desktop (and the system backdrop) through every transparent pixel.
//! * `DWMWA_USE_IMMERSIVE_DARK_MODE`, `DWMWA_SYSTEMBACKDROP_TYPE` (acrylic,
//!   mica, tabbed or none), `DWMWA_WINDOW_CORNER_PREFERENCE` (rounded) and
//!   `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE` (no hairline border).
//!
//! Every call is best effort: older builds that do not know an attribute simply
//! refuse it and the HUD keeps working.

use super::Backdrop;
use super::BackdropReport;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// `MARGINS` (uxtheme.h); declared here so the crate needs no extra `windows-sys` feature.
#[repr(C)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

// Same import style as `windows-link` (raw-dylib, no import library needed).
#[link(name = "dwmapi.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn DwmExtendFrameIntoClientArea(hwnd: HWND, margins: *const Margins) -> i32;
}

/// `DWMWA_COLOR_NONE`: no window border.
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

fn set_attribute<T>(hwnd: HWND, attribute: i32, value: &T) -> bool {
    // SAFETY: `value` points to a live `T` for the duration of the call and the size passed
    // matches it; DWM copies the bytes and rejects attributes it does not know.
    let hr = unsafe { DwmSetWindowAttribute(hwnd, attribute as u32, (value as *const T).cast(), std::mem::size_of::<T>() as u32) };
    hr >= 0
}

/// Apply the HUD's window composition. `transparent`: the swapchain composes alpha,
/// so the frame is extended over the whole client area and the backdrop shows through.
pub fn apply(hwnd: isize, backdrop: Backdrop, transparent: bool) -> BackdropReport {
    let hwnd = hwnd as HWND;
    let mut report = BackdropReport::default();
    if hwnd.is_null() {
        return report;
    }
    if transparent {
        let margins = Margins { left: -1, right: -1, top: -1, bottom: -1 };
        // SAFETY: `hwnd` is the HUD's live window handle and `margins` outlives the call.
        report.extended = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) } >= 0;
    }
    let dark: i32 = 1;
    report.dark_mode = set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark);
    let kind: i32 = if transparent { backdrop.dwm_value() } else { Backdrop::None.dwm_value() };
    report.backdrop = set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind);
    let corners: i32 = DWMWCP_ROUND;
    report.corners = set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corners);
    report.border = set_attribute(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    report
}

/// Battery charge (percent) and charging state; `None` on machines without a battery.
pub fn battery() -> Option<(f32, bool)> {
    // SAFETY: a zeroed SYSTEM_POWER_STATUS is a valid out-struct.
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: writes into `s`, which outlives the call.
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return None;
    }
    super::battery_from_status(s.BatteryFlag, s.BatteryLifePercent)
}

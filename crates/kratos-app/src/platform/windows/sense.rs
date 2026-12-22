//! Win32 side of the sense features.

use kratos_core::{KratosError, Result};
use serde_json::{json, Value};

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

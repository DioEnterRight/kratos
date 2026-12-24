//! System controls behind `computer_settings`: display brightness, dark /
//! light mode, the Wi-Fi and Bluetooth radios, the notification state the
//! alert policy reads, and Bluetooth device batteries.
//!
//! - Brightness: the laptop panel through `IOCTL_VIDEO_*_DISPLAY_BRIGHTNESS`
//!   on `\\.\LCD`, external monitors through DDC/CI (`dxva2`
//!   `Get/SetMonitorBrightness`). No WMI.
//! - Theme: `HKCU\…\Themes\Personalize` `AppsUseLightTheme` /
//!   `SystemUsesLightTheme`, then a `WM_SETTINGCHANGE "ImmersiveColorSet"`
//!   broadcast so open apps repaint.
//! - Radios: `Windows.Devices.Radios` (`RequestAccessAsync`, `SetStateAsync`)
//!   on an MTA worker.
//! - Notification state: `SHQueryUserNotificationState` (full screen, games,
//!   presentations, locked).
//! - Bluetooth batteries: SetupAPI device property
//!   `{104EA319-6EE2-4701-BD47-8DDBF425BBE5},2`, where the driver reports it.

/// Pure helpers, tested on every OS.
pub(crate) mod portable {
    /// The supported panel level closest to `percent`.
    pub fn nearest_level(levels: &[u8], percent: u8) -> u8 {
        levels.iter().copied().min_by_key(|l| (i16::from(*l) - i16::from(percent)).abs()).unwrap_or(percent.min(100))
    }

    /// A DDC/CI reading as a percentage.
    pub fn ddc_percent(min: u32, cur: u32, max: u32) -> u8 {
        if max <= min {
            return 0;
        }
        ((f64::from(cur.clamp(min, max) - min) / f64::from(max - min)) * 100.0).round() as u8
    }

    /// A percentage on a DDC/CI monitor's own scale.
    pub fn ddc_value(min: u32, max: u32, percent: u8) -> u32 {
        if max <= min {
            return min;
        }
        min + ((f64::from(max - min) * f64::from(percent.min(100)) / 100.0).round() as u32)
    }

    /// `SHQueryUserNotificationState` values that mean "do not speak now":
    /// not present (locked / screen saver), busy (full screen), Direct3D full
    /// screen, presentation mode.
    pub fn busy_state(state: i32) -> bool {
        (1..=4).contains(&state)
    }

    pub fn state_label(state: i32) -> &'static str {
        match state {
            1 => "not_present",
            2 => "busy",
            3 => "d3d_full_screen",
            4 => "presentation",
            5 => "accepts_notifications",
            6 => "quiet_time",
            7 => "app",
            _ => "unknown",
        }
    }

    /// Next theme for a request given the current apps theme.
    pub fn next_light(mode: &str, currently_light: bool) -> Option<bool> {
        match mode {
            "dark" => Some(false),
            "light" => Some(true),
            "toggle" => Some(!currently_light),
            _ => None,
        }
    }
}

#[cfg(windows)]
pub use imp::{bluetooth_batteries, brightness, notification_state, radio, theme};

#[cfg(windows)]
mod imp {
    use super::portable;
    use crate::platform::windows::ocr::{await_winrt, enter_mta, ComWorker};
    use crate::platform::windows::wide;
    use kratos_core::{KratosError, Result};
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LPARAM, RECT,
    };
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};

    // ---------------------------------------------------------------
    // Brightness
    // ---------------------------------------------------------------

    const DISPLAYPOLICY_BOTH: u8 = 3;

    struct Panel(HANDLE);

    impl Drop for Panel {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateFileW and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open_panel() -> Option<Panel> {
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
        let path = wide("\\\\.\\LCD");
        // SAFETY: NUL-terminated path; no security attributes or template.
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(Panel(h))
    }

    fn ioctl(panel: &Panel, code: u32, input: &[u8], output: &mut [u8]) -> Option<usize> {
        use windows_sys::Win32::System::IO::DeviceIoControl;
        let mut returned = 0u32;
        // SAFETY: both buffers are valid for the lengths passed; synchronous call (no OVERLAPPED).
        let ok = unsafe {
            DeviceIoControl(
                panel.0,
                code,
                if input.is_empty() { std::ptr::null() } else { input.as_ptr().cast() },
                input.len() as u32,
                if output.is_empty() { std::ptr::null_mut() } else { output.as_mut_ptr().cast() },
                output.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(returned as usize)
    }

    fn on_ac() -> bool {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        // SAFETY: zeroed out-struct, written by the call.
        let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: writes into `s`.
        unsafe { GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus == 1 }
    }

    /// Laptop panel: `(current percent, supported levels)`.
    fn panel_read(panel: &Panel) -> Option<(u8, Vec<u8>)> {
        use windows_sys::Win32::Devices::Display::{IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS};
        let mut levels = [0u8; 256];
        let n = ioctl(panel, IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS, &[], &mut levels)?;
        let levels: Vec<u8> = levels[..n.min(256)].to_vec();
        let mut cur = [0u8; 3];
        ioctl(panel, IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, &[], &mut cur)?;
        let value = if on_ac() { cur[1] } else { cur[2] };
        Some((value.min(100), levels))
    }

    fn panel_set(panel: &Panel, levels: &[u8], percent: u8) -> Option<u8> {
        use windows_sys::Win32::Devices::Display::IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS;
        let level = portable::nearest_level(levels, percent);
        let input = [DISPLAYPOLICY_BOTH, level, level];
        ioctl(panel, IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS, &input, &mut [])?;
        Some(level)
    }

    unsafe extern "system" fn collect_monitor(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the address of the Vec passed by `monitors`, alive for the enumeration.
        let list = unsafe { &mut *(data as *mut Vec<HMONITOR>) };
        list.push(monitor);
        1
    }

    fn monitors() -> Vec<HMONITOR> {
        let mut list: Vec<HMONITOR> = Vec::new();
        // SAFETY: the callback only pushes into `list`, which outlives the call.
        unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(collect_monitor), &mut list as *mut _ as LPARAM) };
        list
    }

    /// DDC/CI monitors: `(name, percent)` after an optional set.
    fn ddc(set: Option<u8>) -> Vec<(String, u8)> {
        use windows_sys::Win32::Devices::Display::{
            DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
            SetMonitorBrightness, PHYSICAL_MONITOR,
        };
        let mut out = Vec::new();
        for hmon in monitors() {
            let mut count = 0u32;
            // SAFETY: valid HMONITOR from the enumeration; writes `count`.
            if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) } == 0 || count == 0 {
                continue;
            }
            let mut physical: Vec<PHYSICAL_MONITOR> = (0..count).map(|_| PHYSICAL_MONITOR::default()).collect();
            // SAFETY: the array holds exactly `count` entries.
            if unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, count, physical.as_mut_ptr()) } == 0 {
                continue;
            }
            for p in &physical {
                // Packed struct: copy the fields out before touching them.
                let handle = p.hPhysicalMonitor;
                let description = p.szPhysicalMonitorDescription;
                let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
                // SAFETY: a physical monitor handle owned until DestroyPhysicalMonitors below.
                if unsafe { GetMonitorBrightness(handle, &mut min, &mut cur, &mut max) } == 0 {
                    continue;
                }
                if let Some(pct) = set {
                    // SAFETY: as above.
                    if unsafe { SetMonitorBrightness(handle, portable::ddc_value(min, max, pct)) } != 0 {
                        cur = portable::ddc_value(min, max, pct);
                    }
                }
                let end = description.iter().position(|c| *c == 0).unwrap_or(128);
                let name = String::from_utf16_lossy(&description[..end]).trim().to_string();
                out.push((if name.is_empty() { "External monitor".into() } else { name }, portable::ddc_percent(min, cur, max)));
            }
            // SAFETY: releases exactly the handles obtained above.
            unsafe { DestroyPhysicalMonitors(count, physical.as_ptr()) };
        }
        out
    }

    /// `{}` reads; `{"set": n}` sets every controllable display.
    pub fn brightness(arg: &Value) -> Result<Value> {
        let set = arg.get("set").and_then(Value::as_u64).map(|v| v.min(100) as u8);
        let mut displays = Vec::new();
        if let Some(panel) = open_panel() {
            if let Some((cur, levels)) = panel_read(&panel) {
                let now = match set {
                    Some(p) => panel_set(&panel, &levels, p).unwrap_or(cur),
                    None => cur,
                };
                displays.push(json!({ "name": "Built-in display", "kind": "panel", "percent": now }));
            }
        }
        for (name, pct) in ddc(set) {
            displays.push(json!({ "name": name, "kind": "ddc", "percent": pct }));
        }
        let Some(first) = displays.first().and_then(|d| d.get("percent")).and_then(Value::as_u64) else {
            return Err(KratosError::NotConfigured(
                "no display here accepts brightness control (the laptop panel driver refused the brightness IOCTL and no monitor answers DDC/CI)".into(),
            ));
        };
        Ok(json!({ "percent": first, "displays": displays }))
    }

    // ---------------------------------------------------------------
    // Theme
    // ---------------------------------------------------------------

    const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";

    fn read_dword(value: &str) -> Option<u32> {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        let key = wide(PERSONALIZE);
        let name = wide(value);
        let mut data = 0u32;
        let mut size = 4u32;
        // SAFETY: NUL-terminated names; `data` is a 4-byte out buffer.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        (status == ERROR_SUCCESS).then_some(data)
    }

    fn write_dword(value: &str, data: u32) -> Result<()> {
        use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};
        let key = wide(PERSONALIZE);
        let name = wide(value);
        // SAFETY: NUL-terminated names; 4 bytes of data.
        let status = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_DWORD, (&data as *const u32).cast(), 4) };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(KratosError::Backend(format!("could not write {value}: {}", std::io::Error::from_raw_os_error(status as i32))))
        }
    }

    /// `{"mode": "dark" | "light" | "toggle"}`. The mode is that of the apps; the
    /// taskbar and Start follow it unless `system` names their own. The answer has
    /// both old values (`was`, `was_system`), so an undo can put back a mixed setup.
    pub fn theme(arg: &Value) -> Result<Value> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
        let mode = arg.get("mode").and_then(Value::as_str).unwrap_or("toggle");
        let light_now = read_dword("AppsUseLightTheme").unwrap_or(1) != 0;
        let word = |light: bool| if light { "light" } else { "dark" };
        let system_light_now = read_dword("SystemUsesLightTheme").map_or(light_now, |v| v != 0);
        if mode == "read" {
            return Ok(json!({ "mode": word(light_now), "system": word(system_light_now) }));
        }
        let light = portable::next_light(mode, light_now).ok_or_else(|| KratosError::Denied(format!("unknown theme mode `{mode}`")))?;
        let system_light = match arg.get("system").and_then(Value::as_str) {
            None => light,
            Some("light") => true,
            Some("dark") => false,
            Some(other) => return Err(KratosError::Denied(format!("unknown theme mode `{other}`"))),
        };
        write_dword("AppsUseLightTheme", u32::from(light))?;
        write_dword("SystemUsesLightTheme", u32::from(system_light))?;
        let topic = wide("ImmersiveColorSet");
        let mut result = 0usize;
        // SAFETY: broadcast with a NUL-terminated topic string that outlives the
        // call; SMTO_ABORTIFHUNG with a 1 s cap so a hung window cannot block us.
        unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, topic.as_ptr() as LPARAM, SMTO_ABORTIFHUNG, 1000, &mut result) };
        Ok(json!({ "mode": word(light), "was": word(light_now), "was_system": word(system_light_now) }))
    }

    // ---------------------------------------------------------------
    // Radios
    // ---------------------------------------------------------------

    static RADIO_WORKER: ComWorker = ComWorker::new("radios", enter_mta);

    /// `{"kind": "wifi" | "bluetooth", "on": bool}`.
    pub fn radio(arg: &Value) -> Result<Value> {
        let kind = arg.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
        // without `on`: report the state and change nothing
        let on = arg.get("on").and_then(Value::as_bool);
        RADIO_WORKER.run(Duration::from_secs(12), move || set_radio(&kind, on))
    }

    fn set_radio(kind: &str, on: Option<bool>) -> Result<Value> {
        use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
        let want = match kind {
            "wifi" => RadioKind::WiFi,
            "bluetooth" => RadioKind::Bluetooth,
            other => return Err(KratosError::Denied(format!("unknown radio `{other}`"))),
        };
        let label = if kind == "wifi" { "Wi-Fi" } else { "Bluetooth" };
        let backend = |what: &'static str| move |e: windows::core::Error| KratosError::Backend(format!("{what}: {e}"));
        let deadline = Instant::now() + Duration::from_secs(10);
        let access = await_winrt!(Radio::RequestAccessAsync().map_err(backend("radio access"))?, deadline, "radio access")?;
        if access != RadioAccessStatus::Allowed {
            return Err(KratosError::Denied(
                "Windows refused radio control; allow it in Settings › Privacy & security › Radios (\"Let apps control device radios\")"
                    .into(),
            ));
        }
        let radios = await_winrt!(Radio::GetRadiosAsync().map_err(backend("radio list"))?, deadline, "radio list")?;
        let count = radios.Size().map_err(backend("radio list"))?;
        for i in 0..count {
            let radio = radios.GetAt(i).map_err(backend("radio list"))?;
            if radio.Kind().map_err(backend("radio kind"))? != want {
                continue;
            }
            let was = radio.State().map(|s| s == RadioState::On).map_err(backend("radio state"))?;
            let Some(on) = on else {
                return Ok(json!({ "radio": kind, "on": was }));
            };
            let status = await_winrt!(
                radio.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).map_err(backend("radio switch"))?,
                deadline,
                "radio switch"
            )?;
            if status != RadioAccessStatus::Allowed {
                return Err(KratosError::Denied(format!("Windows refused to switch {label} (policy or airplane mode)")));
            }
            let state = radio.State().map(|s| s == RadioState::On).unwrap_or(on);
            let name = radio.Name().map(|n| n.to_string()).unwrap_or_default();
            return Ok(json!({ "radio": kind, "name": name, "on": state, "was": was }));
        }
        Err(KratosError::NotConfigured(format!("no {label} adapter is present")))
    }

    // ---------------------------------------------------------------
    // Notification state
    // ---------------------------------------------------------------

    pub fn notification_state() -> Result<Value> {
        use windows_sys::Win32::UI::Shell::SHQueryUserNotificationState;
        let mut state = 0i32;
        // SAFETY: writes one enum value into `state`.
        let hr = unsafe { SHQueryUserNotificationState(&mut state) };
        if hr < 0 {
            return Err(KratosError::Backend(format!("SHQueryUserNotificationState failed: 0x{hr:08X}")));
        }
        Ok(json!({ "state": portable::state_label(state), "busy": portable::busy_state(state) }))
    }

    // ---------------------------------------------------------------
    // Bluetooth batteries
    // ---------------------------------------------------------------

    /// Devices whose driver reports a battery level: `(friendly name, percent)`.
    pub fn bluetooth_batteries() -> Vec<(String, u8)> {
        use windows_sys::core::GUID;
        use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
            SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDevicePropertyW,
            SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, SPDRP_FRIENDLYNAME, SP_DEVINFO_DATA,
        };
        use windows_sys::Win32::Foundation::DEVPROPKEY;
        const BATTERY: DEVPROPKEY = DEVPROPKEY {
            fmtid: GUID { data1: 0x104E_A319, data2: 0x6EE2, data3: 0x4701, data4: [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5] },
            pid: 2,
        };
        const DEVPROP_TYPE_BYTE: u32 = 3;
        let mut out: Vec<(String, u8)> = Vec::new();
        // SAFETY: all-classes enumeration of present devices; freed below.
        let set =
            unsafe { SetupDiGetClassDevsW(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_ALLCLASSES) };
        if set == INVALID_HANDLE_VALUE as isize || set == 0 {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            // SAFETY: `info.cbSize` is set; the set handle is live.
            if unsafe { SetupDiEnumDeviceInfo(set, index, &mut info) } == 0 {
                break;
            }
            index += 1;
            let (mut ty, mut level, mut needed) = (0u32, 0u8, 0u32);
            // SAFETY: one-byte buffer for a DEVPROP_TYPE_BYTE property.
            let ok = unsafe { SetupDiGetDevicePropertyW(set, &info, &BATTERY, &mut ty, &mut level, 1, &mut needed, 0) };
            if ok == 0 || ty != DEVPROP_TYPE_BYTE || level > 100 {
                continue;
            }
            let mut name = [0u16; 256];
            let mut reg_ty = 0u32;
            // SAFETY: the buffer and its byte size match.
            let named = unsafe {
                SetupDiGetDeviceRegistryPropertyW(set, &info, SPDRP_FRIENDLYNAME, &mut reg_ty, name.as_mut_ptr().cast(), 512, &mut needed)
            };
            let end = name.iter().position(|c| *c == 0).unwrap_or(0);
            let label = if named != 0 && end > 0 { String::from_utf16_lossy(&name[..end]) } else { "Bluetooth device".to_string() };
            // One headset shows up as several device nodes.
            let base = label.split(" Hands-Free").next().unwrap_or(&label).split(" Avrcp").next().unwrap_or(&label).trim().to_string();
            if !out.iter().any(|(n, _)| *n == base) {
                out.push((base, level));
            }
        }
        // SAFETY: frees the set obtained above.
        unsafe { SetupDiDestroyDeviceInfoList(set) };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::portable::*;

    #[test]
    fn brightness_scales_and_levels() {
        assert_eq!(nearest_level(&[0, 10, 25, 50, 75, 100], 60), 50);
        assert_eq!(nearest_level(&[0, 10, 25, 50, 75, 100], 70), 75);
        assert_eq!(nearest_level(&[], 140), 100);
        assert_eq!(ddc_percent(0, 50, 100), 50);
        assert_eq!(ddc_percent(10, 10, 10), 0);
        assert_eq!(ddc_value(0, 80, 50), 40);
        assert_eq!(ddc_percent(0, ddc_value(0, 255, 33), 255), 33);
    }

    #[test]
    fn notification_states_and_theme_modes() {
        assert!(busy_state(3) && busy_state(4) && !busy_state(5) && !busy_state(6));
        assert_eq!(state_label(4), "presentation");
        assert_eq!(next_light("dark", true), Some(false));
        assert_eq!(next_light("toggle", false), Some(true));
        assert_eq!(next_light("purple", true), None);
    }
}

//! Power: plans (with the Windows 11 power-mode overlay as fallback),
//! battery, lock, sleep/hibernate, graceful restart/shutdown with a cancel
//! window, and working-set trimming.

use super::wide;
use crate::platform::logic::power::{battery_json, PowerState, SHUTDOWN_GRACE_SECS};
use kratos_core::{KratosError, Result};
use serde_json::{json, Value};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_NOT_ALL_ASSIGNED, ERROR_NO_SHUTDOWN_IN_PROGRESS, ERROR_SHUTDOWN_IN_PROGRESS, HANDLE, LUID,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
    TOKEN_QUERY,
};
use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, PowerGetActiveScheme, PowerReadFriendlyName, PowerSetActiveScheme, SetSuspendState, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows_sys::Win32::System::Shutdown::{
    AbortSystemShutdownW, InitiateSystemShutdownExW, LockWorkStation, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER,
    SHTDN_REASON_MINOR_OTHER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
const HIGH_PERFORMANCE: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
const ULTIMATE_PERFORMANCE: GUID = GUID::from_u128(0xe9a42b02_d5df_448d_aa00_03f14749eb61);
/// Windows 10/11 "power mode" overlays (Settings > System > Power > Power mode).
const OVERLAY_BEST_PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);
const OVERLAY_BALANCED: GUID = GUID::from_u128(0);

fn set_scheme(guid: &GUID) -> bool {
    // SAFETY: activates an existing power scheme for the current user.
    unsafe { PowerSetActiveScheme(std::ptr::null_mut(), guid) == 0 }
}

/// `PowerSetActiveOverlayScheme` (powrprof.dll, Windows 10 1709+) drives the
/// power-mode slider on machines that only offer the Balanced plan. It is
/// resolved at run time. On x64 a 16-byte GUID argument is passed by
/// reference, so the pointer signature is ABI-identical.
#[cfg(target_arch = "x86_64")]
fn set_overlay(guid: &GUID) -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type SetOverlay = unsafe extern "system" fn(*const GUID) -> u32;
    let dll = wide("powrprof.dll");
    // SAFETY: powrprof.dll is a system DLL (already loaded by the Power
    // imports); the export is looked up by name and called with the ABI
    // described above.
    unsafe {
        let module = LoadLibraryW(dll.as_ptr());
        if module.is_null() {
            return false;
        }
        match GetProcAddress(module, c"PowerSetActiveOverlayScheme".as_ptr() as *const u8) {
            Some(f) => {
                let f: SetOverlay = std::mem::transmute::<unsafe extern "system" fn() -> isize, SetOverlay>(f);
                f(guid) == 0
            }
            None => false,
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn set_overlay(_guid: &GUID) -> bool {
    false
}

/// Friendly name of the active power plan (e.g. "Balanced").
pub fn active_plan_name() -> Option<String> {
    // SAFETY: PowerGetActiveScheme allocates the GUID with LocalAlloc (freed
    // below); PowerReadFriendlyName is called for the size, then with a
    // buffer of that size.
    unsafe {
        let mut guid: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut guid) != 0 || guid.is_null() {
            return None;
        }
        let mut size: u32 = 0;
        let mut name = None;
        if PowerReadFriendlyName(std::ptr::null_mut(), guid, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), &mut size) == 0
            && size >= 2
        {
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            let mut bytes = (buf.len() * 2) as u32;
            if PowerReadFriendlyName(
                std::ptr::null_mut(),
                guid,
                std::ptr::null(),
                std::ptr::null(),
                buf.as_mut_ptr() as *mut u8,
                &mut bytes,
            ) == 0
            {
                name = Some(crate::platform::logic::from_wide(&buf));
            }
        }
        LocalFree(guid as _);
        name
    }
}

fn guid_text(g: &GUID) -> String {
    let head = (u128::from(g.data1) << 96) | (u128::from(g.data2) << 80) | (u128::from(g.data3) << 64);
    format!("{:032x}", head | u128::from(u64::from_be_bytes(g.data4)))
}

fn parse_guid(text: &str) -> Option<GUID> {
    u128::from_str_radix(text, 16).ok().map(GUID::from_u128)
}

fn active_scheme() -> Option<GUID> {
    let mut guid: *mut GUID = std::ptr::null_mut();
    // SAFETY: Windows allocates the GUID with LocalAlloc; it is copied, then freed.
    unsafe {
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut guid) != 0 || guid.is_null() {
            return None;
        }
        let scheme = *guid;
        LocalFree(guid as _);
        Some(scheme)
    }
}

/// The power-mode slider's current position, when this Windows has one.
fn active_overlay() -> Option<GUID> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type GetOverlay = unsafe extern "system" fn(*mut GUID) -> u32;
    let dll = wide("powrprof.dll");
    // SAFETY: powrprof.dll is a system DLL; the export takes one out pointer
    // to a GUID, which outlives the call.
    unsafe {
        let module = LoadLibraryW(dll.as_ptr());
        if module.is_null() {
            return None;
        }
        let f = GetProcAddress(module, c"PowerGetActualOverlayScheme".as_ptr() as *const u8)?;
        let f: GetOverlay = std::mem::transmute::<unsafe extern "system" fn() -> isize, GetOverlay>(f);
        let mut guid = OVERLAY_BALANCED;
        (f(&mut guid) == 0).then_some(guid)
    }
}

/// The plan and power mode in use, in a form [`restore_plan`] takes back.
pub fn plan_state() -> Result<Value> {
    let scheme = active_scheme().ok_or_else(|| KratosError::Backend("Windows did not tell its active power plan".into()))?;
    Ok(json!({ "scheme": guid_text(&scheme), "overlay": active_overlay().map(|g| guid_text(&g)) }))
}

/// Return to a plan and power mode [`plan_state`] recorded.
pub fn restore_plan(state: &Value) -> Result<String> {
    let guid = |key: &str| state.get(key).and_then(Value::as_str).and_then(parse_guid);
    let scheme = guid("scheme").ok_or_else(|| KratosError::Denied("no recorded power plan".into()))?;
    if !set_scheme(&scheme) {
        return Err(KratosError::Backend("Windows refused to restore the previous power plan".into()));
    }
    if let Some(overlay) = guid("overlay") {
        set_overlay(&overlay);
    }
    Ok("previous power plan restored".into())
}

/// Switch to maximum performance or back to balanced.
pub fn set_plan(performance: bool) -> Result<String> {
    if performance {
        if set_scheme(&HIGH_PERFORMANCE) {
            return Ok("power plan set to High performance".into());
        }
        if set_scheme(&ULTIMATE_PERFORMANCE) {
            return Ok("power plan set to Ultimate performance".into());
        }
        if set_overlay(&OVERLAY_BEST_PERFORMANCE) {
            return Ok("power mode set to Best performance".into());
        }
        Err(KratosError::NotConfigured("this PC offers no high-performance power plan or power mode (Settings > System > Power)".into()))
    } else {
        let plan = set_scheme(&BALANCED);
        let overlay = set_overlay(&OVERLAY_BALANCED);
        if plan || overlay {
            Ok("power plan set to Balanced".into())
        } else {
            Err(KratosError::Backend("Windows refused to activate the Balanced power plan".into()))
        }
    }
}

/// Battery and AC status (`GetSystemPowerStatus`).
pub fn battery() -> Result<Value> {
    // SAFETY: a zeroed SYSTEM_POWER_STATUS is a valid out-struct.
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: writes into `s`.
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return Err(KratosError::Backend(format!("GetSystemPowerStatus failed: {}", std::io::Error::last_os_error())));
    }
    Ok(battery_json(s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent, s.SystemStatusFlag, s.BatteryLifeTime))
}

/// Lock the workstation (Win+L).
pub fn lock() -> Result<String> {
    // SAFETY: no arguments; fails only on a non-interactive desktop.
    if unsafe { LockWorkStation() } == 0 {
        return Err(KratosError::Backend(format!("LockWorkStation failed: {}", std::io::Error::last_os_error())));
    }
    Ok("workstation locked".into())
}

/// Enable `SeShutdownPrivilege` in this process's token (held by every
/// interactive user but disabled by default).
fn enable_shutdown_privilege() -> Result<()> {
    let name = wide("SeShutdownPrivilege");
    // SAFETY: the token handle is opened and closed here; TOKEN_PRIVILEGES
    // carries exactly one entry as declared by PrivilegeCount.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
            return Err(KratosError::Backend(format!("OpenProcessToken failed: {}", std::io::Error::last_os_error())));
        }
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        let ok = LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) != 0 && {
            let tp =
                TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0
                && GetLastError() != ERROR_NOT_ALL_ASSIGNED
        };
        CloseHandle(token);
        if ok {
            Ok(())
        } else {
            Err(KratosError::Denied("this account may not shut down or restart the PC (SeShutdownPrivilege)".into()))
        }
    }
}

/// Sleep, hibernate, restart, shut down (with a cancel window) or abort.
pub fn power_state(state: &str) -> Result<Value> {
    let parsed = PowerState::parse(state)
        .ok_or_else(|| KratosError::Denied(format!("unknown power state `{state}` (sleep, hibernate, restart, shutdown, abort)")))?;
    match parsed {
        PowerState::Sleep | PowerState::Hibernate => {
            enable_shutdown_privilege()?;
            let hibernate = parsed == PowerState::Hibernate;
            // Suspend shortly after replying so the HUD and voice can confirm;
            // SetSuspendState itself only returns after the PC wakes up.
            std::thread::Builder::new()
                .name("kratos-suspend".into())
                .spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    // SAFETY: requests the suspend transition for this session.
                    unsafe { SetSuspendState(hibernate, false, false) };
                })
                .map_err(|e| KratosError::Backend(format!("cannot schedule the {}: {e}", parsed.label())))?;
            Ok(
                json!({ "summary": format!("{} in 2 seconds", if hibernate { "hibernating" } else { "going to sleep" }), "state": parsed.label() }),
            )
        }
        PowerState::Restart | PowerState::Shutdown => {
            enable_shutdown_privilege()?;
            let reboot = parsed == PowerState::Restart;
            let verb = if reboot { "restarting" } else { "shutting down" };
            let message = wide(&format!("KRATOS: {verb} in {SHUTDOWN_GRACE_SECS} seconds. Say \"cancel shutdown\" to abort."));
            // SAFETY: graceful (non-forced) shutdown request with a timeout,
            // so applications can save and the request can be aborted.
            let ok = unsafe {
                InitiateSystemShutdownExW(
                    std::ptr::null(),
                    message.as_ptr(),
                    SHUTDOWN_GRACE_SECS,
                    0,
                    i32::from(reboot),
                    SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
                )
            } != 0;
            if !ok {
                // SAFETY: reads this thread's last error code.
                let err = unsafe { GetLastError() };
                return Err(if err == ERROR_SHUTDOWN_IN_PROGRESS {
                    KratosError::Denied("a shutdown is already in progress".into())
                } else {
                    KratosError::Backend(format!("InitiateSystemShutdownExW failed: {}", std::io::Error::from_raw_os_error(err as i32)))
                });
            }
            Ok(
                json!({ "summary": format!("{verb} in {SHUTDOWN_GRACE_SECS} seconds"), "state": parsed.label(), "grace_secs": SHUTDOWN_GRACE_SECS }),
            )
        }
        PowerState::Abort => {
            enable_shutdown_privilege()?;
            // SAFETY: cancels a pending shutdown on the local machine.
            if unsafe { AbortSystemShutdownW(std::ptr::null()) } != 0 {
                return Ok(json!({ "summary": "pending shutdown cancelled", "aborted": true }));
            }
            // SAFETY: reads this thread's last error code.
            let err = unsafe { GetLastError() };
            if err == ERROR_NO_SHUTDOWN_IN_PROGRESS {
                Ok(json!({ "summary": "no shutdown was pending", "aborted": false }))
            } else {
                Err(KratosError::Backend(format!("AbortSystemShutdownW failed: {}", std::io::Error::from_raw_os_error(err as i32))))
            }
        }
    }
}

/// Ask Windows to trim this process's working set.
pub fn trim_working_set() -> Result<String> {
    // SAFETY: operates on the pseudo-handle of the current process.
    if unsafe { EmptyWorkingSet(GetCurrentProcess()) } != 0 {
        Ok("working set trimmed".into())
    } else {
        Err(KratosError::Backend(format!("EmptyWorkingSet failed: {}", std::io::Error::last_os_error())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_plan_survives_the_round_trip() {
        for g in [BALANCED, HIGH_PERFORMANCE, OVERLAY_BALANCED] {
            let back = parse_guid(&guid_text(&g)).unwrap();
            assert_eq!((back.data1, back.data2, back.data3, back.data4), (g.data1, g.data2, g.data3, g.data4));
        }
        assert_eq!(guid_text(&BALANCED), "381b4222f69441f09685ff5bb260df2e");
        assert!(restore_plan(&json!({})).is_err());
    }
}

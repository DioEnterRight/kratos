//! Power-state parsing and `SYSTEM_POWER_STATUS` interpretation.

use serde_json::{json, Value};

/// A requested power transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerState {
    Sleep,
    Hibernate,
    Restart,
    Shutdown,
    /// Cancel a pending restart/shutdown.
    Abort,
}

impl PowerState {
    pub fn parse(name: &str) -> Option<Self> {
        let key: String = name.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).collect::<String>().to_lowercase();
        Some(match key.as_str() {
            "sleep" | "suspend" | "standby" => Self::Sleep,
            "hibernate" => Self::Hibernate,
            "restart" | "reboot" => Self::Restart,
            "shutdown" | "shutoff" | "poweroff" | "turnoff" => Self::Shutdown,
            "abort" | "cancel" | "cancelshutdown" | "abortshutdown" => Self::Abort,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::Hibernate => "hibernate",
            Self::Restart => "restart",
            Self::Shutdown => "shutdown",
            Self::Abort => "abort",
        }
    }
}

/// Seconds of warning before a restart/shutdown (the window in which
/// "cancel shutdown" works).
pub const SHUTDOWN_GRACE_SECS: u32 = 30;

/// Interpret `GetSystemPowerStatus` fields.
///
/// * `ac_line`: 0 offline, 1 online, 255 unknown.
/// * `flag`: bit 8 charging, 128 no system battery, 255 unknown.
///
/// `unknown` = there may be a battery, but Windows does not tell its level.
/// * `percent`: 0..=100, 255 unknown.
/// * `saver`: `SystemStatusFlag` (1 = battery saver on).
/// * `seconds_left`: `BatteryLifeTime`, `u32::MAX` unknown.
pub fn battery_json(ac_line: u8, flag: u8, percent: u8, saver: u8, seconds_left: u32) -> Value {
    let present = flag != 128 && flag != 255;
    let percent_value = if present && percent <= 100 { json!(percent as u64) } else { Value::Null };
    let charging = present && flag & 8 != 0;
    let seconds = if present && seconds_left != u32::MAX && ac_line != 1 { json!(seconds_left) } else { Value::Null };
    json!({
        "percent": percent_value,
        "charging": charging,
        "ac": ac_line == 1 || flag == 128,
        "present": present,
        "unknown": flag != 128 && percent_value.is_null(),
        "saver": saver == 1,
        "seconds_left": seconds,
    })
}

/// One-line summary of a [`battery_json`] value.
pub fn battery_summary(v: &Value) -> String {
    match v.get("percent").and_then(Value::as_u64) {
        Some(p) => {
            let mut s = format!("battery {p}%");
            if v["charging"] == json!(true) {
                s.push_str(", charging");
            } else if v["ac"] == json!(true) {
                s.push_str(", plugged in");
            }
            if let Some(secs) = v.get("seconds_left").and_then(Value::as_u64) {
                s.push_str(&format!(", about {}h {:02}m left", secs / 3600, (secs % 3600) / 60));
            }
            if v["saver"] == json!(true) {
                s.push_str(", battery saver on");
            }
            s
        }
        None if v["unknown"] == json!(true) => {
            format!("battery level unknown{}", if v["ac"] == json!(true) { ", plugged in" } else { "" })
        }
        None => "no battery (AC power)".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_states_parse_loosely() {
        assert_eq!(PowerState::parse("Sleep"), Some(PowerState::Sleep));
        assert_eq!(PowerState::parse("reboot"), Some(PowerState::Restart));
        assert_eq!(PowerState::parse("shut down"), Some(PowerState::Shutdown));
        assert_eq!(PowerState::parse("power-off"), Some(PowerState::Shutdown));
        assert_eq!(PowerState::parse("cancel_shutdown"), Some(PowerState::Abort));
        assert_eq!(PowerState::parse("abort"), Some(PowerState::Abort));
        assert_eq!(PowerState::parse("hibernate"), Some(PowerState::Hibernate));
        assert_eq!(PowerState::parse("explode"), None);
        assert_eq!(PowerState::Restart.label(), "restart");
    }

    #[test]
    fn laptop_on_battery() {
        let v = battery_json(0, 1, 64, 0, 9_000);
        assert_eq!(v["percent"], 64);
        assert_eq!(v["charging"], false);
        assert_eq!(v["ac"], false);
        assert_eq!(v["present"], true);
        assert_eq!(v["seconds_left"], 9_000);
        assert_eq!(battery_summary(&v), "battery 64%, about 2h 30m left");
    }

    #[test]
    fn laptop_charging_with_saver() {
        let v = battery_json(1, 8 | 1, 41, 1, u32::MAX);
        assert_eq!(v["charging"], true);
        assert_eq!(v["ac"], true);
        assert!(v["seconds_left"].is_null());
        assert_eq!(battery_summary(&v), "battery 41%, charging, battery saver on");
    }

    #[test]
    fn desktop_without_battery_reports_null_percent() {
        let v = battery_json(1, 128, 255, 0, u32::MAX);
        assert!(v["percent"].is_null());
        assert_eq!(v["present"], false);
        assert_eq!(v["ac"], true);
        assert_eq!(v["charging"], false);
        assert_eq!(battery_summary(&v), "no battery (AC power)");
        // Unknown status has no level either.
        assert!(battery_json(255, 255, 255, 0, u32::MAX)["percent"].is_null());
    }

    #[test]
    fn a_battery_windows_cannot_read_is_not_mains_power() {
        let v = battery_json(0, 255, 255, 0, u32::MAX);
        assert_eq!((&v["ac"], &v["unknown"]), (&json!(false), &json!(true)));
        assert_eq!(battery_summary(&v), "battery level unknown");
        assert_eq!(battery_summary(&battery_json(1, 1, 255, 0, u32::MAX)), "battery level unknown, plugged in");
        assert_eq!(battery_json(1, 128, 255, 0, u32::MAX)["unknown"], false);
        assert_eq!(battery_json(0, 1, 64, 0, 9_000)["unknown"], false);
    }
}

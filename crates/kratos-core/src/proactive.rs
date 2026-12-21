//! `[proactive]` (alerts, quiet hours, heartbeat) and `[routines]`
//! (scheduled and event-triggered routines) configuration.
//!
//! Kept apart from `config.rs` so the two sections stay small, separately
//! reviewable hunks. Both are part of [`crate::KratosConfig`].

use serde::{Deserialize, Serialize};

/// Alert types the proactive sentinels raise. The string ids are used by the
/// HUD toggles, the `proactive` capability and the per-type config switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Battery,
    Disk,
    Thermal,
    Network,
    Headset,
    Meeting,
    Process,
    Heartbeat,
    Routine,
}

impl AlertKind {
    /// Every kind the user can switch on or off.
    pub const ALL: [AlertKind; 9] = [
        Self::Battery,
        Self::Disk,
        Self::Thermal,
        Self::Network,
        Self::Headset,
        Self::Meeting,
        Self::Process,
        Self::Heartbeat,
        Self::Routine,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Battery => "battery",
            Self::Disk => "disk",
            Self::Thermal => "thermal",
            Self::Network => "network",
            Self::Headset => "headset",
            Self::Meeting => "meeting",
            Self::Process => "process",
            Self::Heartbeat => "heartbeat",
            Self::Routine => "routine",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Battery => "Battery low / critical",
            Self::Disk => "Disk nearly full",
            Self::Thermal => "CPU / GPU temperature",
            Self::Network => "Network lost / restored",
            Self::Headset => "Headset battery",
            Self::Meeting => "Upcoming meetings",
            Self::Process => "Long task finished",
            Self::Heartbeat => "Heartbeat check-ins",
            Self::Routine => "Routine results",
        }
    }

    pub fn parse(text: &str) -> Option<AlertKind> {
        let t = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|k| k.id() == t || (t.len() >= 4 && k.id().starts_with(&t)))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProactiveConfig {
    /// Master switch for the sentinels and the heartbeat.
    pub enabled: bool,
    /// Speak alerts (outside quiet hours and do-not-disturb); toasts always show.
    pub speak: bool,
    /// `HH:MM-HH:MM` local time when alerts only toast (wraps midnight). Empty = none.
    pub quiet_hours: String,
    /// KRATOS do-not-disturb: alerts toast silently. Also switched by voice.
    pub dnd: bool,
    /// At most this many alerts in any 10 minutes (critical battery is exempt).
    pub max_alerts_per_10min: u32,
    pub battery_low: u8,
    pub battery_critical: u8,
    /// Alert when a fixed drive has less than this much free space (percent).
    pub disk_free_percent: u8,
    pub cpu_temp_c: f32,
    pub gpu_temp_c: f32,
    /// Bluetooth headset battery alert level (percent), where Windows reports it.
    pub headset_battery: u8,
    /// Minutes before a calendar event to announce it (needs a calendar connector).
    pub meeting_lead_minutes: u32,
    /// Announce watched processes that ran at least this long when they exit.
    pub process_min_secs: u64,
    /// Judgment heartbeat period in minutes (0 = off). Needs a language model.
    pub heartbeat_minutes: u32,
    pub alert_battery: bool,
    pub alert_disk: bool,
    pub alert_thermal: bool,
    pub alert_network: bool,
    pub alert_headset: bool,
    pub alert_meeting: bool,
    pub alert_process: bool,
    pub alert_heartbeat: bool,
    pub alert_routine: bool,
}

impl Default for ProactiveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            speak: true,
            quiet_hours: "23:00-07:00".into(),
            dnd: false,
            max_alerts_per_10min: 4,
            battery_low: 20,
            battery_critical: 10,
            disk_free_percent: 10,
            cpu_temp_c: 90.0,
            gpu_temp_c: 85.0,
            headset_battery: 15,
            meeting_lead_minutes: 10,
            process_min_secs: 60,
            heartbeat_minutes: 30,
            alert_battery: true,
            alert_disk: true,
            alert_thermal: true,
            alert_network: true,
            alert_headset: true,
            alert_meeting: true,
            alert_process: true,
            alert_heartbeat: true,
            alert_routine: true,
        }
    }
}

impl ProactiveConfig {
    pub fn alert_enabled(&self, kind: AlertKind) -> bool {
        match kind {
            AlertKind::Battery => self.alert_battery,
            AlertKind::Disk => self.alert_disk,
            AlertKind::Thermal => self.alert_thermal,
            AlertKind::Network => self.alert_network,
            AlertKind::Headset => self.alert_headset,
            AlertKind::Meeting => self.alert_meeting,
            AlertKind::Process => self.alert_process,
            AlertKind::Heartbeat => self.alert_heartbeat,
            AlertKind::Routine => self.alert_routine,
        }
    }

    pub fn set_alert(&mut self, kind: AlertKind, on: bool) {
        let slot = match kind {
            AlertKind::Battery => &mut self.alert_battery,
            AlertKind::Disk => &mut self.alert_disk,
            AlertKind::Thermal => &mut self.alert_thermal,
            AlertKind::Network => &mut self.alert_network,
            AlertKind::Headset => &mut self.alert_headset,
            AlertKind::Meeting => &mut self.alert_meeting,
            AlertKind::Process => &mut self.alert_process,
            AlertKind::Heartbeat => &mut self.alert_heartbeat,
            AlertKind::Routine => &mut self.alert_routine,
        };
        *slot = on;
    }

    /// Quiet hours as minutes after midnight `(start, end)`; `None` when unset.
    pub fn quiet_window(&self) -> Option<(u32, u32)> {
        parse_window(&self.quiet_hours)
    }

    pub fn validate(&self) -> std::result::Result<(), String> {
        if !self.quiet_hours.trim().is_empty() && self.quiet_window().is_none() {
            return Err(format!("proactive.quiet_hours must look like 23:00-07:00 (or be empty), not `{}`", self.quiet_hours));
        }
        if self.battery_critical > self.battery_low || self.battery_low > 100 {
            return Err("proactive.battery_critical must be <= battery_low <= 100".into());
        }
        if self.disk_free_percent > 90 || self.headset_battery > 100 {
            return Err("proactive.disk_free_percent must be <= 90 and headset_battery <= 100".into());
        }
        if !(30.0..=130.0).contains(&self.cpu_temp_c) || !(30.0..=130.0).contains(&self.gpu_temp_c) {
            return Err("proactive.cpu_temp_c and gpu_temp_c must be 30..=130".into());
        }
        if self.max_alerts_per_10min == 0 || self.max_alerts_per_10min > 60 {
            return Err("proactive.max_alerts_per_10min must be 1..=60".into());
        }
        if self.heartbeat_minutes > 0 && self.heartbeat_minutes < 5 {
            return Err("proactive.heartbeat_minutes must be 0 (off) or at least 5".into());
        }
        Ok(())
    }
}

/// `"23:00-07:00"` → `(1380, 420)`.
pub fn parse_window(text: &str) -> Option<(u32, u32)> {
    let (a, b) = text.trim().split_once('-')?;
    Some((parse_hhmm(a)?, parse_hhmm(b)?))
}

/// `"07:30"` / `"7"` → minutes after midnight.
pub fn parse_hhmm(text: &str) -> Option<u32> {
    let t = text.trim();
    let (h, m) = match t.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None => (t.parse::<u32>().ok()?, 0),
    };
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// True when `minute` (after midnight) is inside `(start, end)`, wrapping midnight.
pub fn in_window(window: (u32, u32), minute: u32) -> bool {
    let (start, end) = window;
    match start.cmp(&end) {
        std::cmp::Ordering::Less => (start..end).contains(&minute),
        std::cmp::Ordering::Greater => minute >= start || minute < end,
        std::cmp::Ordering::Equal => false,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutinesConfig {
    /// Run routines at all (they stay stored when off).
    pub enabled: bool,
    /// The same routine fires at most once per this many seconds.
    pub default_cooldown_secs: u64,
    /// Across all routines (more trips a pause and an alert).
    pub max_runs_per_minute: u32,
    /// A routine's own effects may set off at most this many further routines.
    pub max_chain_depth: u32,
    /// A schedule missed while the PC slept still runs if it is at most this late.
    pub missed_grace_minutes: u32,
    /// Minutes without input before `idle` triggers count you as away.
    pub idle_minutes: u32,
}

impl Default for RoutinesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_cooldown_secs: 60,
            max_runs_per_minute: 6,
            max_chain_depth: 2,
            missed_grace_minutes: 120,
            idle_minutes: 5,
        }
    }
}

impl RoutinesConfig {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.default_cooldown_secs < 10 {
            return Err("routines.default_cooldown_secs must be at least 10".into());
        }
        if self.max_runs_per_minute == 0 || self.max_runs_per_minute > 30 {
            return Err("routines.max_runs_per_minute must be 1..=30".into());
        }
        if self.max_chain_depth > 4 {
            return Err("routines.max_chain_depth must be 0..=4".into());
        }
        if self.idle_minutes == 0 || self.idle_minutes > 240 {
            return Err("routines.idle_minutes must be 1..=240".into());
        }
        Ok(())
    }
}

/// One alert switch on the ROUTINES & ALERTS sheet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertToggle {
    pub id: String,
    pub label: String,
    pub on: bool,
}

/// One stored routine on the sheet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRowView {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    /// "daily 09:00", "VS Code opens", "battery ≤ 20%".
    pub trigger: String,
    /// Steps, joined: "open_app open github; \"read my calendar\"".
    pub steps: String,
    pub next_run: Option<String>,
}

/// What the ROUTINES & ALERTS sheet shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutinesView {
    pub alerts: Vec<AlertToggle>,
    pub enabled: bool,
    pub dnd: bool,
    pub speak: bool,
    pub quiet_hours: String,
    pub heartbeat_minutes: u32,
    pub routines: Vec<RoutineRowView>,
    /// The last action's result (empty = none).
    pub status: String,
    pub ok: bool,
    /// Ask the HUD to show the sheet.
    pub open: bool,
}

impl RoutinesView {
    /// The switches part, from the configuration and the live DND state.
    pub fn from_config(cfg: &ProactiveConfig, dnd: bool) -> Self {
        Self {
            alerts: AlertKind::ALL
                .iter()
                .map(|k| AlertToggle { id: k.id().into(), label: k.label().into(), on: cfg.alert_enabled(*k) })
                .collect(),
            enabled: cfg.enabled,
            dnd,
            speak: cfg.speak,
            quiet_hours: cfg.quiet_hours.clone(),
            heartbeat_minutes: cfg.heartbeat_minutes,
            ok: true,
            ..Self::default()
        }
    }
}

/// What the sheet asks the runtime to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutinesCommand {
    /// Send a fresh [`RoutinesView`].
    Refresh,
    /// Switch one alert kind (saved to kratos.toml).
    Alert {
        kind: String,
        on: bool,
    },
    /// Master switch for every alert (saved).
    Enabled(bool),
    /// Speak alerts or toast only (saved).
    Speak(bool),
    /// KRATOS do-not-disturb (session and kv; not kratos.toml).
    Dnd(bool),
    /// Pause (`false`) or resume (`true`) a routine.
    SetEnabled {
        id: i64,
        on: bool,
    },
    Run(i64),
    /// Files the usual confirmation card.
    Delete(i64),
}

/// Set one `[proactive]` key in a kratos.toml document, keeping everything else.
pub fn set_in_toml(existing: Option<&str>, key: &str, value: toml_edit::Item) -> std::result::Result<String, String> {
    let mut doc: toml_edit::DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => toml_edit::DocumentMut::new(),
    };
    let table = doc.entry("proactive").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or("[proactive] in kratos.toml is not a table")?;
    table.insert(key, value);
    let text = doc.to_string();
    crate::KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_windows_wrap_midnight() {
        let w = parse_window("23:00-07:00").unwrap();
        assert_eq!(w, (1380, 420));
        assert!(in_window(w, 23 * 60 + 30));
        assert!(in_window(w, 3 * 60));
        assert!(!in_window(w, 7 * 60));
        assert!(!in_window(w, 12 * 60));
        let day = parse_window("9-17:30").unwrap();
        assert!(in_window(day, 12 * 60) && !in_window(day, 18 * 60));
        assert!(!in_window((600, 600), 600));
        assert!(parse_window("25:00-01:00").is_none() && parse_window("nonsense").is_none());
    }

    #[test]
    fn toml_edits_keep_the_rest_and_validate() {
        let text = "[general]\nname = \"x\"\n";
        let out = set_in_toml(Some(text), "alert_disk", toml_edit::value(false)).unwrap();
        let cfg = crate::KratosConfig::from_toml(&out).unwrap();
        assert!(!cfg.proactive.alert_disk && out.contains("name = \"x\""));
        assert!(set_in_toml(Some(&out), "quiet_hours", toml_edit::value("never")).is_err());
        let view = RoutinesView::from_config(&cfg.proactive, true);
        assert_eq!(view.alerts.len(), AlertKind::ALL.len());
        assert!(view.dnd && !view.alerts.iter().find(|a| a.id == "disk").unwrap().on);
    }

    #[test]
    fn alert_kinds_round_trip_and_toggle() {
        let mut cfg = ProactiveConfig::default();
        for kind in AlertKind::ALL {
            assert_eq!(AlertKind::parse(kind.id()), Some(kind));
            assert!(cfg.alert_enabled(kind));
            cfg.set_alert(kind, false);
            assert!(!cfg.alert_enabled(kind));
        }
        assert_eq!(AlertKind::parse("batt"), Some(AlertKind::Battery));
        assert!(ProactiveConfig::default().validate().is_ok() && RoutinesConfig::default().validate().is_ok());
        let bad = ProactiveConfig { quiet_hours: "late".into(), ..ProactiveConfig::default() };
        assert!(bad.validate().is_err());
    }
}

//! Proactive sentinels and the alert policy.
//!
//! Sentinels turn readings into [`Alert`]s: battery low and critical (with
//! hysteresis), disks nearly full, CPU/GPU temperature where the OS exposes
//! it, network lost and restored (debounced), Bluetooth headset battery where
//! Windows reports it, upcoming meetings from a [`CalendarSource`], and
//! watched long-running processes finishing.
//!
//! [`AlertPolicy`] decides how each alert is delivered: switched-off kinds
//! are dropped, repeats are de-duplicated per key, a global budget caps
//! alerts per 10 minutes, and quiet hours, do-not-disturb and full-screen or
//! presentation mode turn speech into a silent toast. Critical alerts are
//! exempt from the budget but still respect silence.
//!
//! The heartbeat helpers build one cheap model call over a state digest and a
//! user-editable rubric; the model answers `OK` (stay silent) or one line.

use crate::brain::ChatMessage;
use kratos_core::proactive::{in_window, AlertKind, ProactiveConfig};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// One alert ready for the policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub kind: AlertKind,
    /// De-duplication key ("battery:low", "disk:C:").
    pub key: String,
    /// Caveman text: facts first, a few words.
    pub text: String,
    pub critical: bool,
    /// The condition had cleared since its last alert: this is a new
    /// occurrence, not a repeat.
    #[serde(default)]
    pub rearmed: bool,
}

impl Alert {
    pub fn new(kind: AlertKind, key: impl Into<String>, text: impl Into<String>) -> Self {
        Self { kind, key: key.into(), text: text.into(), critical: false, rearmed: false }
    }

    pub fn critical(mut self) -> Self {
        self.critical = true;
        self
    }

    fn rearmed(mut self, yes: bool) -> Self {
        self.rearmed = yes;
        self
    }
}

/// Is this kind of alert wanted at all? A sentinel that is not heard does not
/// mark anything as sent, so switching alerts on still tells what is wrong now.
fn wanted(cfg: &ProactiveConfig, kind: AlertKind) -> bool {
    cfg.enabled && cfg.alert_enabled(kind)
}

/// How the policy lets an alert out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// Toast and speak.
    Speak,
    /// Toast only (quiet hours, do-not-disturb, full screen, speech off).
    Toast,
    Suppressed(&'static str),
}

/// Context the policy needs at delivery time.
#[derive(Debug, Clone, Copy, Default)]
pub struct Moment {
    /// Local minutes after midnight.
    pub minute_of_day: u32,
    /// KRATOS do-not-disturb.
    pub dnd: bool,
    /// A full-screen app, game or presentation owns the screen.
    pub busy_screen: bool,
}

/// Re-alert intervals per kind.
fn dedupe_window(kind: AlertKind) -> Duration {
    Duration::from_secs(match kind {
        AlertKind::Battery => 30 * 60,
        AlertKind::Disk => 6 * 3600,
        AlertKind::Thermal => 15 * 60,
        AlertKind::Network => 60,
        AlertKind::Headset => 60 * 60,
        AlertKind::Meeting => 24 * 3600,
        AlertKind::Process => 10,
        AlertKind::Heartbeat => 2 * 3600,
        AlertKind::Routine => 5,
    })
}

/// A new occurrence only waits this long (a loose charger plug).
const REARMED_WINDOW: Duration = Duration::from_secs(120);

const BUDGET_WINDOW: Duration = Duration::from_secs(600);

pub struct AlertPolicy {
    pub cfg: ProactiveConfig,
    last: HashMap<String, Instant>,
    window: VecDeque<Instant>,
}

impl AlertPolicy {
    pub fn new(cfg: ProactiveConfig) -> Self {
        Self { cfg, last: HashMap::new(), window: VecDeque::new() }
    }

    /// Decide delivery and record it. `user_asked` (a routine's own "tell
    /// me") skips the budget and the per-kind switch, never the silence rules.
    pub fn admit(&mut self, alert: &Alert, moment: Moment, now: Instant, user_asked: bool) -> Delivery {
        if !user_asked && (!self.cfg.enabled || !self.cfg.alert_enabled(alert.kind)) {
            return Delivery::Suppressed("switched off");
        }
        if let Some(t) = self.last.get(&alert.key) {
            let window = if alert.rearmed { REARMED_WINDOW.min(dedupe_window(alert.kind)) } else { dedupe_window(alert.kind) };
            if now.duration_since(*t) < window {
                return Delivery::Suppressed("duplicate");
            }
        }
        while self.window.front().is_some_and(|t| now.duration_since(*t) > BUDGET_WINDOW) {
            self.window.pop_front();
        }
        if !user_asked && !alert.critical && self.window.len() as u32 >= self.cfg.max_alerts_per_10min {
            return Delivery::Suppressed("rate limited");
        }
        self.last.insert(alert.key.clone(), now);
        self.window.push_back(now);
        if self.may_speak(moment) {
            Delivery::Speak
        } else {
            Delivery::Toast
        }
    }

    /// Speech is on and nothing asks for silence (quiet hours, do-not-disturb,
    /// full screen or presentation).
    pub fn may_speak(&self, moment: Moment) -> bool {
        self.cfg.speak && self.may_sound(moment)
    }

    /// Nothing asks for silence (quiet hours, do-not-disturb, full screen).
    pub fn may_sound(&self, moment: Moment) -> bool {
        let quiet = self.cfg.quiet_window().is_some_and(|w| in_window(w, moment.minute_of_day));
        !moment.dnd && !quiet && !moment.busy_screen
    }

    /// Forget a key so the condition may alert again (it cleared).
    pub fn clear(&mut self, key: &str) {
        self.last.remove(key);
    }
}

// ---------------------------------------------------------------------------
// Sentinels
// ---------------------------------------------------------------------------

/// Battery low / critical with a 3-point hysteresis; resets on the charger.
#[derive(Debug, Default)]
pub struct BatterySentinel {
    low_sent: bool,
    critical_sent: bool,
    low_cleared: bool,
    critical_cleared: bool,
}

impl BatterySentinel {
    /// The alert with this key was not delivered: raise it again.
    pub fn rearm(&mut self, key: &str) {
        match key {
            "battery:low" => self.low_sent = false,
            "battery:critical" => self.critical_sent = false,
            _ => {}
        }
    }

    pub fn observe(&mut self, percent: u8, on_ac: bool, cfg: &ProactiveConfig) -> Vec<Alert> {
        let mut out = Vec::new();
        if on_ac || percent > cfg.battery_low.saturating_add(3) {
            self.low_cleared |= std::mem::take(&mut self.low_sent);
        }
        if on_ac || percent > cfg.battery_critical.saturating_add(3) {
            self.critical_cleared |= std::mem::take(&mut self.critical_sent);
        }
        if on_ac || !wanted(cfg, AlertKind::Battery) {
            return out;
        }
        if percent <= cfg.battery_critical && !self.critical_sent {
            self.critical_sent = true;
            self.low_sent = true;
            let again = std::mem::take(&mut self.critical_cleared);
            out.push(
                Alert::new(AlertKind::Battery, "battery:critical", format!("Battery {percent}%. Plug in now.")).critical().rearmed(again),
            );
        } else if percent <= cfg.battery_low && !self.low_sent {
            self.low_sent = true;
            let again = std::mem::take(&mut self.low_cleared);
            out.push(Alert::new(AlertKind::Battery, "battery:low", format!("Battery {percent}%. Plug in.")).rearmed(again));
        }
        out
    }
}

/// One fixed drive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskReading {
    pub mount: String,
    pub free_gb: f64,
    pub total_gb: f64,
    pub removable: bool,
}

impl DiskReading {
    /// From `Telemetry::disks()` rows.
    pub fn from_json(v: &serde_json::Value) -> Option<Self> {
        Some(Self {
            mount: v.get("mount")?.as_str()?.to_string(),
            free_gb: v.get("free_gb")?.as_f64()?,
            total_gb: v.get("total_gb")?.as_f64()?,
            removable: v.get("removable").and_then(|r| r.as_bool()).unwrap_or(false),
        })
    }
}

#[derive(Debug, Default)]
pub struct DiskSentinel {
    flagged: Vec<String>,
    cleared: Vec<String>,
}

impl DiskSentinel {
    /// The alert with this key was not delivered: raise it again.
    pub fn rearm(&mut self, key: &str) {
        self.flagged.retain(|m| key.strip_prefix("disk:") != Some(m.as_str()));
    }

    pub fn observe(&mut self, disks: &[DiskReading], cfg: &ProactiveConfig) -> Vec<Alert> {
        let mut out = Vec::new();
        for d in disks.iter().filter(|d| !d.removable && d.total_gb >= 4.0) {
            let pct = (d.free_gb / d.total_gb * 100.0).clamp(0.0, 100.0);
            let mount = d.mount.trim_end_matches(['\\', '/']).to_string();
            let mount = if mount.is_empty() { "/".to_string() } else { mount };
            let flagged = self.flagged.contains(&mount);
            if pct < f64::from(cfg.disk_free_percent) {
                if !flagged && wanted(cfg, AlertKind::Disk) {
                    self.flagged.push(mount.clone());
                    let again = self.cleared.contains(&mount);
                    self.cleared.retain(|m| *m != mount);
                    let text = format!("Disk {mount} {pct:.0}% free ({:.1} GB). Clean up.", d.free_gb);
                    out.push(Alert::new(AlertKind::Disk, format!("disk:{mount}"), text).rearmed(again));
                }
            } else if flagged && pct > f64::from(cfg.disk_free_percent) + 2.0 {
                self.flagged.retain(|m| *m != mount);
                self.cleared.push(mount);
            }
        }
        out
    }
}

/// A temperature sensor reading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TempReading {
    pub label: String,
    pub celsius: f32,
}

impl TempReading {
    pub fn is_gpu(&self) -> bool {
        let l = self.label.to_lowercase();
        ["gpu", "nvidia", "amdgpu", "radeon", "edge", "junction"].iter().any(|k| l.contains(k))
    }
}

/// Sensors the OS exposes (sysinfo components: ACPI thermal zones on Windows,
/// hwmon on Linux). Empty when nothing is readable.
pub fn read_temperatures() -> Vec<TempReading> {
    let components = sysinfo::Components::new_with_refreshed_list();
    components
        .list()
        .iter()
        .filter_map(|c| {
            let t = c.temperature()?;
            (t.is_finite() && t > 0.0 && t < 150.0).then(|| TempReading { label: c.label().to_string(), celsius: t })
        })
        .collect()
}

/// Two hot samples in a row alert; cooling 5 °C below the limit re-arms.
#[derive(Debug, Default)]
pub struct ThermalSentinel {
    hot_cpu: u32,
    hot_gpu: u32,
    sent_cpu: bool,
    sent_gpu: bool,
}

impl ThermalSentinel {
    /// The alert with this key was not delivered: raise it again.
    pub fn rearm(&mut self, key: &str) {
        match key {
            "thermal:cpu" => self.sent_cpu = false,
            "thermal:gpu" => self.sent_gpu = false,
            _ => {}
        }
    }

    pub fn observe(&mut self, temps: &[TempReading], cfg: &ProactiveConfig) -> Vec<Alert> {
        let mut out = Vec::new();
        let max = |gpu: bool| temps.iter().filter(|t| t.is_gpu() == gpu).map(|t| t.celsius).fold(f32::NAN, f32::max);
        for (gpu, limit) in [(false, cfg.cpu_temp_c), (true, cfg.gpu_temp_c)] {
            let t = max(gpu);
            let (hot, sent) = if gpu { (&mut self.hot_gpu, &mut self.sent_gpu) } else { (&mut self.hot_cpu, &mut self.sent_cpu) };
            if !t.is_finite() {
                *hot = 0;
                continue;
            }
            if t >= limit {
                *hot += 1;
                if *hot >= 2 && !*sent && wanted(cfg, AlertKind::Thermal) {
                    *sent = true;
                    let what = if gpu { "GPU" } else { "CPU" };
                    out.push(Alert::new(
                        AlertKind::Thermal,
                        format!("thermal:{}", what.to_lowercase()),
                        format!("{what} {t:.0}°C. Running hot."),
                    ));
                }
            } else {
                *hot = 0;
                if t < limit - 5.0 {
                    *sent = false;
                }
            }
        }
        out
    }
}

/// Network lost after 15 s down; restored only after a lost alert.
#[derive(Debug, Default)]
pub struct NetworkSentinel {
    connected: Option<bool>,
    down_since: Option<Instant>,
    announced_down: bool,
}

impl NetworkSentinel {
    pub const DEBOUNCE: Duration = Duration::from_secs(15);

    pub fn observe(&mut self, connected: bool, now: Instant) -> Vec<Alert> {
        let mut out = Vec::new();
        let was = self.connected.replace(connected);
        if connected {
            self.down_since = None;
            if self.announced_down {
                self.announced_down = false;
                out.push(Alert::new(AlertKind::Network, "network:up", "Net back."));
            }
            return out;
        }
        if was != Some(false) && was.is_some() {
            self.down_since = Some(now);
        }
        out.extend(self.tick(now));
        out
    }

    /// The clock alone: Windows reports a lost connection once, and only time
    /// tells whether it stays lost. Call this every few seconds.
    pub fn tick(&mut self, now: Instant) -> Option<Alert> {
        let since = self.down_since.filter(|_| !self.announced_down)?;
        (now.duration_since(since) >= Self::DEBOUNCE).then(|| {
            self.announced_down = true;
            Alert::new(AlertKind::Network, "network:down", "Net down.")
        })
    }
}

/// Headset battery where Windows reports it (Bluetooth battery property).
#[derive(Debug, Default)]
pub struct HeadsetSentinel {
    sent: Vec<String>,
    cleared: Vec<String>,
}

impl HeadsetSentinel {
    /// The alert with this key was not delivered: raise it again.
    pub fn rearm(&mut self, key: &str) {
        self.sent.retain(|n| key.strip_prefix("headset:") != Some(n.as_str()));
    }

    pub fn observe(&mut self, devices: &[(String, u8)], cfg: &ProactiveConfig) -> Vec<Alert> {
        let mut out = Vec::new();
        for (name, pct) in devices {
            if *pct <= cfg.headset_battery {
                if !self.sent.contains(name) && wanted(cfg, AlertKind::Headset) {
                    self.sent.push(name.clone());
                    let again = self.cleared.contains(name);
                    self.cleared.retain(|n| n != name);
                    let text = format!("{name} battery {pct}%. Charge it.");
                    out.push(Alert::new(AlertKind::Headset, format!("headset:{name}"), text).rearmed(again));
                }
            } else if *pct > cfg.headset_battery.saturating_add(5) && self.sent.contains(name) {
                self.sent.retain(|n| n != name);
                self.cleared.push(name.clone());
            }
        }
        out
    }
}

/// An upcoming calendar event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meeting {
    pub id: String,
    pub title: String,
    /// Unix seconds.
    pub starts_at: i64,
}

/// A calendar connector. Implemented by the connector layer; the sentinel
/// compiles and runs without one (no meeting alerts).
pub trait CalendarSource: Send + Sync {
    fn label(&self) -> String;
    /// Events starting within `within` from now.
    fn upcoming(&self, within: Duration) -> kratos_core::Result<Vec<Meeting>>;
}

#[derive(Debug, Default)]
pub struct MeetingSentinel {
    /// Alert keys: the event and its start, so a moved meeting is announced again.
    announced: Vec<String>,
}

impl MeetingSentinel {
    /// The alert with this key was not delivered: raise it again.
    pub fn rearm(&mut self, key: &str) {
        self.announced.retain(|k| k != key);
    }

    pub fn observe(&mut self, meetings: &[Meeting], now_unix: i64, cfg: &ProactiveConfig) -> Vec<Alert> {
        let lead = i64::from(cfg.meeting_lead_minutes.max(1)) * 60;
        let mut out = Vec::new();
        for m in meetings {
            let left = m.starts_at - now_unix;
            let key = format!("meeting:{}@{}", m.id, m.starts_at);
            if (0..=lead).contains(&left) && !self.announced.contains(&key) && wanted(cfg, AlertKind::Meeting) {
                self.announced.push(key.clone());
                let mins = (left + 59) / 60;
                let title = crate::host::truncate(m.title.trim(), 60);
                out.push(Alert::new(AlertKind::Meeting, key, format!("{title} in {mins} min.")));
            }
        }
        if self.announced.len() > 200 {
            self.announced.drain(..100);
        }
        out
    }
}

/// A process the user asked to hear about when it ends.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WatchedProcess {
    pub pid: u32,
    pub name: String,
    #[serde(skip)]
    pub since: Instant,
}

/// Exits of watched processes, for those gone from `alive`. The owner asked
/// for each of them, so every one is told; the time since the request is
/// added when it was at least `min` (how long the process ran is not known).
pub fn finished(watched: &mut Vec<WatchedProcess>, alive: &[u32], now: Instant, min: Duration) -> Vec<Alert> {
    let mut out = Vec::new();
    watched.retain(|w| {
        if alive.contains(&w.pid) {
            return true;
        }
        let waited = now.duration_since(w.since);
        let name = crate::apps::display_name(&w.name);
        let text = if waited >= min {
            format!("{name} is done, {} after you asked.", crate::timeparse::format_duration(Duration::from_secs(waited.as_secs())))
        } else {
            format!("{name} is done.")
        };
        out.push(Alert::new(AlertKind::Process, format!("process:{}", w.pid), text));
        false
    });
    out
}

// ---------------------------------------------------------------------------
// Heartbeat
// ---------------------------------------------------------------------------

/// Used when `%APPDATA%\Kratos\HEARTBEAT.md` does not exist.
pub const DEFAULT_RUBRIC: &str = "\
Speak up only when the user would want to be interrupted right now:
- a reminder or meeting is about to start and has not been announced;
- the machine is in trouble (battery under 15% on battery power, disk under 5% free, sustained 95%+ CPU or memory);
- the user has been working without a break for more than 2 hours.
Otherwise answer OK.";

/// The heartbeat prompt over a compact state digest.
pub fn heartbeat_messages(digest: &str, rubric: &str, address: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage::system(format!(
            "You are KRATOS's background heartbeat. Read the state and the rubric. If nothing needs the user, reply exactly OK. \
             Otherwise reply with ONE plain sentence under 14 words addressed to {address}, facts first. Never invent facts.\n\nRUBRIC:\n{}",
            rubric.trim()
        )),
        ChatMessage::user(format!("STATE:\n{}", digest.trim())),
    ]
}

/// `None` = stay silent; `Some(line)` = alert.
pub fn heartbeat_verdict(reply: &str) -> Option<String> {
    let t = crate::brain::strip_think(reply);
    let t = t.trim().trim_matches(['"', '`', '*']).trim();
    let head = t.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    if t.is_empty() || head.eq_ignore_ascii_case("ok") || t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("nothing") {
        return None;
    }
    let line = t.lines().find(|l| !l.trim().is_empty())?.trim();
    Some(crate::host::truncate(line, 160))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ProactiveConfig {
        ProactiveConfig::default()
    }

    fn day(minute: u32) -> Moment {
        Moment { minute_of_day: minute, dnd: false, busy_screen: false }
    }

    #[test]
    fn policy_dedupes_rate_limits_and_respects_quiet_hours() {
        let mut p = AlertPolicy::new(cfg());
        let t = Instant::now();
        let a = Alert::new(AlertKind::Battery, "battery:low", "Battery 18%.");
        assert_eq!(p.admit(&a, day(12 * 60), t, false), Delivery::Speak);
        assert_eq!(p.admit(&a, day(12 * 60), t + Duration::from_secs(60), false), Delivery::Suppressed("duplicate"));
        // Budget: 4 per 10 minutes.
        for i in 0..3 {
            let d = Alert::new(AlertKind::Disk, format!("disk:{i}"), "x");
            assert_ne!(p.admit(&d, day(720), t, false), Delivery::Suppressed("rate limited"));
        }
        let fifth = Alert::new(AlertKind::Disk, "disk:z", "x");
        assert_eq!(p.admit(&fifth, day(720), t, false), Delivery::Suppressed("rate limited"));
        let crit = Alert::new(AlertKind::Battery, "battery:critical", "Battery 8%.").critical();
        assert_eq!(p.admit(&crit, day(720), t, false), Delivery::Speak, "critical skips the budget");
        // After the window, quiet hours (23:00–07:00) turn speech into a toast.
        let later = t + Duration::from_secs(601);
        let n = Alert::new(AlertKind::Network, "network:down", "Net down.");
        assert_eq!(p.admit(&n, day(2 * 60), later, false), Delivery::Toast);
        let mut dnd = day(720);
        dnd.dnd = true;
        assert_eq!(p.admit(&Alert::new(AlertKind::Thermal, "thermal:cpu", "hot"), dnd, later, false), Delivery::Toast);
        let mut busy = day(720);
        busy.busy_screen = true;
        assert_eq!(p.admit(&Alert::new(AlertKind::Thermal, "thermal:gpu", "hot"), busy, later, false), Delivery::Toast);
    }

    #[test]
    fn switched_off_kinds_are_dropped_but_user_asked_lines_pass() {
        let mut c = cfg();
        c.set_alert(AlertKind::Routine, false);
        c.alert_network = false;
        let mut p = AlertPolicy::new(c);
        let t = Instant::now();
        assert_eq!(p.admit(&Alert::new(AlertKind::Network, "n", "x"), day(600), t, false), Delivery::Suppressed("switched off"));
        assert_eq!(p.admit(&Alert::new(AlertKind::Routine, "r", "x"), day(600), t, true), Delivery::Speak);
    }

    #[test]
    fn battery_has_hysteresis_and_resets_on_ac() {
        let mut s = BatterySentinel::default();
        let c = cfg();
        assert!(s.observe(50, false, &c).is_empty());
        assert_eq!(s.observe(20, false, &c)[0].key, "battery:low");
        assert!(s.observe(19, false, &c).is_empty());
        assert!(s.observe(22, false, &c).is_empty(), "inside the hysteresis band");
        assert!(s.observe(20, false, &c).is_empty());
        let crit = s.observe(10, false, &c);
        assert!(crit[0].critical && crit[0].key == "battery:critical");
        assert!(s.observe(40, true, &c).is_empty());
        assert_eq!(s.observe(18, false, &c)[0].key, "battery:low", "re-armed by the charger");
    }

    #[test]
    fn disk_thermal_network_headset_meeting_and_process_sentinels() {
        let c = cfg();
        let mut d = DiskSentinel::default();
        let disk = |free| vec![DiskReading { mount: "C:\\".into(), free_gb: free, total_gb: 500.0, removable: false }];
        let a = d.observe(&disk(30.0), &c);
        assert!(a[0].text.starts_with("Disk C: 6% free"), "{}", a[0].text);
        assert!(d.observe(&disk(29.0), &c).is_empty());
        assert!(d.observe(&disk(80.0), &c).is_empty());
        assert_eq!(d.observe(&disk(20.0), &c).len(), 1, "re-armed after clearing");

        let mut th = ThermalSentinel::default();
        let hot = vec![TempReading { label: "CPU Package".into(), celsius: 95.0 }, TempReading { label: "GPU Core".into(), celsius: 60.0 }];
        assert!(th.observe(&hot, &c).is_empty(), "one sample is not enough");
        assert_eq!(th.observe(&hot, &c)[0].key, "thermal:cpu");
        assert!(th.observe(&hot, &c).is_empty());
        assert!(th.observe(&[], &c).is_empty(), "no sensors, no alerts");

        let mut n = NetworkSentinel::default();
        let t = Instant::now();
        assert!(n.observe(true, t).is_empty());
        assert!(n.observe(false, t).is_empty());
        assert!(n.observe(false, t + Duration::from_secs(5)).is_empty(), "debounced");
        assert_eq!(n.observe(false, t + Duration::from_secs(16))[0].text, "Net down.");
        assert_eq!(n.observe(true, t + Duration::from_secs(30))[0].text, "Net back.");
        assert!(n.observe(false, t + Duration::from_secs(31)).is_empty());
        assert!(n.observe(true, t + Duration::from_secs(33)).is_empty(), "a blip never announced is not 'back'");

        let mut h = HeadsetSentinel::default();
        let devs = vec![("WH-1000XM4".to_string(), 12u8)];
        assert_eq!(h.observe(&devs, &c).len(), 1);
        assert!(h.observe(&devs, &c).is_empty());

        let mut m = MeetingSentinel::default();
        let meet = vec![Meeting { id: "e1".into(), title: "Standup".into(), starts_at: 10_000 }];
        assert!(m.observe(&meet, 10_000 - 1200, &c).is_empty());
        assert_eq!(m.observe(&meet, 10_000 - 540, &c)[0].text, "Standup in 9 min.");
        assert!(m.observe(&meet, 10_000 - 300, &c).is_empty());
        let moved = vec![Meeting { starts_at: 11_800, ..meet[0].clone() }];
        assert_eq!(m.observe(&moved, 11_800 - 600, &c).len(), 1, "a moved meeting is announced again");

        let mut w = vec![
            WatchedProcess { pid: 1, name: "cargo".into(), since: t },
            WatchedProcess { pid: 2, name: "blender".into(), since: t + Duration::from_secs(590) },
        ];
        let done = finished(&mut w, &[], t + Duration::from_secs(600), Duration::from_secs(60));
        let said: Vec<&str> = done.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(said, ["Cargo is done, 10 minutes after you asked.", "Blender is done."], "each one was asked for");
        assert!(w.is_empty());
    }

    #[test]
    fn a_condition_that_cleared_and_came_back_is_told_again() {
        let c = cfg();
        let (mut s, mut p) = (BatterySentinel::default(), AlertPolicy::new(cfg()));
        let t = Instant::now();
        let at = |mins: u64| t + Duration::from_secs(mins * 60);
        let first = s.observe(10, false, &c).remove(0);
        assert_eq!(p.admit(&first, day(720), at(0), false), Delivery::Speak);
        assert!(s.observe(12, true, &c).is_empty());
        let again = s.observe(10, false, &c).remove(0);
        assert_eq!(p.admit(&again, day(720), at(1), false), Delivery::Suppressed("duplicate"), "a loose plug");
        assert_eq!(p.admit(&again, day(720), at(10), false), Delivery::Speak, "still inside the 30 minutes");
    }

    #[test]
    fn an_alert_nobody_got_is_raised_again() {
        let mut off = cfg();
        off.alert_battery = false;
        let mut s = BatterySentinel::default();
        assert!(s.observe(18, false, &off).is_empty());
        assert_eq!(s.observe(15, false, &cfg()).len(), 1, "switched on at 15%");
        s.rearm("battery:low");
        assert_eq!(s.observe(14, false, &cfg()).len(), 1);

        let mut m = MeetingSentinel::default();
        let meet = [Meeting { id: "e1".into(), title: "Standup".into(), starts_at: 10_000 }];
        let key = m.observe(&meet, 9_500, &cfg()).remove(0).key;
        assert!(m.observe(&meet, 9_510, &cfg()).is_empty());
        m.rearm(&key);
        assert_eq!(m.observe(&meet, 9_520, &cfg()).len(), 1);
    }

    #[test]
    fn a_lost_network_is_told_by_the_clock_after_one_event() {
        let mut n = NetworkSentinel::default();
        let t = Instant::now();
        n.observe(true, t);
        assert!(n.observe(false, t).is_empty() && n.tick(t + Duration::from_secs(14)).is_none());
        assert_eq!(n.tick(t + Duration::from_secs(15)).unwrap().text, "Net down.");
        assert!(n.tick(t + Duration::from_secs(60)).is_none(), "once");
        assert_eq!(n.observe(true, t + Duration::from_secs(90))[0].text, "Net back.");
        assert!(n.tick(t + Duration::from_secs(200)).is_none());
    }

    #[test]
    fn heartbeat_verdicts() {
        assert_eq!(heartbeat_verdict("OK"), None);
        assert_eq!(heartbeat_verdict("ok."), None);
        assert_eq!(heartbeat_verdict("<think>hmm</think>OK"), None);
        assert_eq!(heartbeat_verdict("Standup in 5 min, sir.").as_deref(), Some("Standup in 5 min, sir."));
        assert_eq!(heartbeat_verdict(""), None);
        let msgs = heartbeat_messages("battery 50%", DEFAULT_RUBRIC, "sir");
        assert_eq!(msgs.len(), 2);
    }
}

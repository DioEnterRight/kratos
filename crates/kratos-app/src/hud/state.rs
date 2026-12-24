//! The HUD model: everything the renderer draws, advanced by runtime events
//! (`apply`) and by time (`tick`). Pure logic — no GPU, no window — so it is
//! fully unit-tested.
//!
//! Motion choreography (HUD3 "Motion choreography"):
//! * layout springs are critically damped at ω ≈ 16 rad/s (~300 ms to settle);
//!   "mechanical" settles (boot unfold, core scale) use ζ ≈ 0.6–0.75 so they
//!   overshoot a touch, like hardware locking into place;
//! * six mode weights blend continuously — nothing hard-switches;
//! * the cursor drives spring-smoothed parallax, the active voice level drives a
//!   fast-attack / slow-release cadence envelope, and the active spectrum
//!   cross-fades between microphone and speech output;
//! * telemetry glides between samples (springs) and keeps 64-sample histories.
//!
//! Every number shown comes from an event, `bus.levels`, the config or the
//! clock. Before a source reports, its value is `None` and the HUD draws "—".

use super::frame::{CORE_CPU_SLOTS, CORE_HISTORY, CORE_SPECTRUM_BINS};
use super::input::CommandLine;
use super::settings::{SettingsHit, SettingsPanel};
use super::theme::{Rgb, Theme};
use crate::link::{HudCommand, HudInfo};
use kratos_core::{
    ActiveContext, AssistantMode, ConfirmView, FeedEntry, KratosConfig, KratosEvent, LiveLevels, LiveStats, SafetyMode, Speaker,
    SystemSnapshot, ToastLevel,
};
use std::collections::VecDeque;
use std::f32::consts::TAU;

/// Press-and-hold time that authorizes a destructive action.
pub const HOLD_SECS: f32 = 1.0;
/// A confirmation must be on screen this long before a hold can start,
/// so one that pops up under a click already in progress cannot be authorized by it.
pub const ARM_SECS: f64 = 0.7;
pub const FEED_CAP: usize = 48;
pub const TOAST_CAP: usize = 4;
/// Telemetry history samples (one per snapshot, ~1 s apart).
pub const HISTORY_LEN: usize = CORE_HISTORY;
pub const MAX_CORES: usize = CORE_CPU_SLOTS;
/// Spectrum bands (matches `kratos_core::SPECTRUM_BINS`).
pub const BINS: usize = CORE_SPECTRUM_BINS;
/// Number of hover-animated controls (see [`Hit::slot`]).
pub const HIT_SLOTS: usize = 15;
/// Angular frequency of the critically damped layout springs (rad/s).
pub const LAYOUT_OMEGA: f32 = 16.0;
/// Damping ratio of "mechanical" settles.
pub const MECHANICAL_ZETA: f32 = 0.75;
/// Shockwave rings after a directive is sent.
pub const SHOCK_SECS: f32 = 1.1;
/// Glitch + scan transition on a wing when an event lands on it.
pub const GLITCH_SECS: f32 = 0.7;
/// Flicker at the start of a new KRATOS caption.
pub const CAPTION_FLICKER_SECS: f32 = 0.32;
/// Delay between consecutive orbit callouts revealing.
pub const CALLOUT_STAGGER_SECS: f32 = 0.11;
/// The unlock sequence: cross splits open, electric → molten, shockwave, wings scan in.
pub const UNLOCK_SECS: f32 = 1.2;
/// Re-sealing the vault.
pub const SEAL_SECS: f32 = 0.8;
/// Kinetic caption: delay between consecutive words popping in.
pub const KINETIC_STAGGER_SECS: f32 = 0.075;
/// Kinetic caption: how long a finished utterance stays big before collapsing.
pub const KINETIC_HOLD_SECS: f32 = 1.5;
/// Kinetic caption: pop-in / collapse animation length.
pub const KINETIC_POP_SECS: f32 = 0.22;

/// A damped spring (semi-implicit Euler, sub-stepped for stability).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    /// `response`: roughly the seconds of one oscillation period;
    /// `ratio`: damping ratio (1 = critical, <1 = a little overshoot).
    pub fn new(value: f32, response: f32, ratio: f32) -> Self {
        let omega = TAU / response.max(0.02);
        Self { value, velocity: 0.0, target: value, stiffness: omega * omega, damping: 2.0 * ratio * omega }
    }

    /// A spring with natural angular frequency `omega` (rad/s) and damping ratio `zeta`.
    pub fn omega(value: f32, omega: f32, zeta: f32) -> Self {
        Self::new(value, TAU / omega.max(0.5), zeta)
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn settled(&self) -> bool {
        (self.value - self.target).abs() < 1e-3 && self.velocity.abs() < 1e-3
    }

    /// Advance by `dt` seconds; with `motion == false` it snaps (reduced motion).
    pub fn step(&mut self, dt: f32, motion: bool) {
        if !motion || self.settled() {
            self.snap(self.target);
            return;
        }
        let mut remaining = dt.clamp(0.0, 0.25);
        while remaining > 0.0 {
            let h = remaining.min(1.0 / 240.0);
            let accel = self.stiffness * (self.target - self.value) - self.damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
            remaining -= h;
        }
    }
}

/// Exponential approach factor for a time constant `tau` over `dt`.
fn approach(dt: f32, tau: f32) -> f32 {
    1.0 - (-dt / tau.max(1e-4)).exp()
}

/// Smooth 0..1 → 0..1 (cubic ease in-out).
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

/// The cold electric palette of the sealed vault (primary, secondary), linear RGB.
pub fn cold_palette() -> (Rgb, Rgb) {
    (super::theme::srgb(0x3EB6FF), super::theme::srgb(0xC8EEFF))
}

/// Fast-attack / slow-release envelope follower step.
pub fn envelope(current: f32, input: f32, dt: f32, attack: f32, release: f32) -> f32 {
    let input = if input.is_finite() { input.clamp(0.0, 1.0) } else { 0.0 };
    let tau = if input > current { attack } else { release };
    let next = current + (input - current) * approach(dt, tau);
    if next < 1e-4 {
        0.0
    } else {
        next
    }
}

/// One frame of live audio from `bus.levels`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioFrame {
    pub input: f32,
    pub output: f32,
    pub input_spectrum: [f32; BINS],
    pub output_spectrum: [f32; BINS],
}

impl AudioFrame {
    /// No microphone, no speech (offline renders, minimized HUD).
    pub const SILENT: AudioFrame = AudioFrame { input: 0.0, output: 0.0, input_spectrum: [0.0; BINS], output_spectrum: [0.0; BINS] };

    /// Lock-free read of the voice thread's levels and spectra.
    pub fn read(levels: &LiveLevels) -> Self {
        Self {
            input: levels.input(),
            output: levels.output(),
            input_spectrum: levels.input_spectrum(),
            output_spectrum: levels.output_spectrum(),
        }
    }
}

/// A caption with typewriter reveal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caption {
    pub text: String,
    pub partial: bool,
    /// Revealed characters (fractional while typing).
    pub shown: f32,
    /// Time of the last update (state clock, seconds).
    pub updated: f64,
}

impl Caption {
    pub fn chars(&self) -> usize {
        self.text.chars().count()
    }

    pub fn complete(&self) -> bool {
        self.shown >= self.chars() as f32
    }

    /// Byte length of the revealed prefix.
    pub fn shown_bytes(&self) -> usize {
        let n = self.shown.max(0.0).floor() as usize;
        self.text.char_indices().nth(n).map(|(i, _)| i).unwrap_or(self.text.len())
    }

    pub fn visible(&self) -> &str {
        &self.text[..self.shown_bytes()]
    }

    /// Replace the text. Partial captions replace the previous partial; a
    /// continuation keeps the reveal position, a new utterance restarts it.
    pub fn set(&mut self, text: &str, partial: bool, now: f64, typewriter: bool) {
        let text = text.trim();
        let continues = !self.text.is_empty() && (self.partial || text.starts_with(self.visible()));
        let shown = if !typewriter {
            text.chars().count() as f32
        } else if continues {
            self.shown.min(text.chars().count() as f32)
        } else {
            0.0
        };
        self.text = text.to_string();
        self.partial = partial;
        self.shown = shown;
        self.updated = now;
    }

    /// Typewriter speed: steady ~55 chars/s, catching up when far behind so
    /// the reveal never lags the voice by more than a second or so.
    pub fn advance(&mut self, dt: f32) {
        let total = self.chars() as f32;
        if self.shown >= total {
            self.shown = total;
            return;
        }
        let behind = total - self.shown;
        let speed = 55.0 + (behind - 40.0).max(0.0) * 2.0;
        self.shown = (self.shown + speed * dt).min(total);
    }
}

#[derive(Clone, Debug, Default)]
pub struct Captions {
    pub user: Caption,
    pub kratos: Caption,
    /// Who spoke the bottom line (KRATOS or SYSTEM).
    pub kratos_is_system: bool,
}

#[derive(Clone, Debug)]
pub struct FeedItem {
    pub entry: FeedEntry,
    pub appear: Spring,
    pub born: f64,
    /// Local wall-clock time of the entry ("14:02:31"), formatted once.
    pub time_label: String,
    /// Latency ("184 ms", "2.5 s"), formatted once.
    pub elapsed_label: Option<String>,
}

/// "184 ms", "2.5 s"
pub fn elapsed_label(ms: f32) -> String {
    if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

/// Local wall-clock time of a Unix timestamp in ms ("" when unknown).
pub fn local_time_label(unix_ms: u64) -> String {
    if unix_ms == 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp_millis(unix_ms as i64)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}

/// Fixed-size ring buffer (no allocation after construction).
#[derive(Clone, Debug, PartialEq)]
pub struct History {
    buf: [f32; HISTORY_LEN],
    len: usize,
    head: usize,
}

impl Default for History {
    fn default() -> Self {
        Self { buf: [0.0; HISTORY_LEN], len: 0, head: 0 }
    }
}

impl History {
    pub fn push(&mut self, value: f32) {
        self.buf[self.head] = if value.is_finite() { value } else { 0.0 };
        self.head = (self.head + 1) % HISTORY_LEN;
        self.len = (self.len + 1).min(HISTORY_LEN);
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[allow(dead_code)]
    /// Sample `i` counted from the oldest kept one.
    pub fn get(&self, i: usize) -> f32 {
        if i >= self.len {
            return 0.0;
        }
        let start = (self.head + HISTORY_LEN - self.len) % HISTORY_LEN;
        self.buf[(start + i) % HISTORY_LEN]
    }

    pub fn max(&self) -> f32 {
        (0..self.len).map(|i| self.get(i)).fold(0.0, f32::max)
    }
}

/// Words kept by a margin data column.
pub const DATA_COL_LEN: usize = 48;
/// Audio level samples per second kept for the oscilloscope strip.
pub const LEVEL_RATE: f64 = 30.0;

/// A margin data column: 16-bit words derived from live values (telemetry counters,
/// event sequence ids), newest last, with a scroll lag that eases each push into place.
#[derive(Clone, Debug, PartialEq)]
pub struct DataColumn {
    buf: [u16; DATA_COL_LEN],
    len: usize,
    head: usize,
    /// Words pushed since the HUD started.
    pub pushed: u64,
    /// Rows not yet scrolled into place (eases to 0; 0 in reduced motion).
    pub lag: f32,
}

impl Default for DataColumn {
    fn default() -> Self {
        Self { buf: [0; DATA_COL_LEN], len: 0, head: 0, pushed: 0, lag: 0.0 }
    }
}

impl DataColumn {
    pub fn push(&mut self, word: u16) {
        self.buf[self.head] = word;
        self.head = (self.head + 1) % DATA_COL_LEN;
        self.len = (self.len + 1).min(DATA_COL_LEN);
        self.pushed += 1;
        self.lag = (self.lag + 1.0).min(8.0);
    }

    #[allow(dead_code)] // the margin columns that read it are gone from the calm HUD
    pub fn len(&self) -> usize {
        self.len
    }

    #[allow(dead_code)] // the margin columns that read it are gone from the calm HUD
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[allow(dead_code)] // the margin columns that read it are gone from the calm HUD
    /// Word `i` counted from the newest (0).
    pub fn newest(&self, i: usize) -> Option<u16> {
        (i < self.len).then(|| self.buf[(self.head + DATA_COL_LEN - 1 - i) % DATA_COL_LEN])
    }

    fn step(&mut self, dt: f32, motion: bool) {
        self.lag = if motion { self.lag * (1.0 - approach(dt, 0.16)) } else { 0.0 };
        if self.lag < 1e-3 {
            self.lag = 0.0;
        }
    }
}

/// Sequence-id code of an event kind (low nibble of the event column words).
pub fn event_code(event: &KratosEvent) -> u16 {
    match event {
        KratosEvent::Mode { .. } => 0x1,
        KratosEvent::Caption { .. } => 0x2,
        KratosEvent::Feed { .. } => 0x3,
        KratosEvent::Confirm { .. } => 0x4,
        KratosEvent::Telemetry { .. } => 0x5,
        KratosEvent::Context { .. } => 0x6,
        KratosEvent::Toast { .. } => 0x7,
        KratosEvent::Voice { .. } => 0x8,
        KratosEvent::Brain { .. } => 0x9,
        KratosEvent::Stats { .. } => 0xA,
        KratosEvent::Halted { .. } => 0xB,
        KratosEvent::Resumed => 0xC,
        KratosEvent::Summon | KratosEvent::Attention { .. } => 0xD,
        KratosEvent::Lock { .. } => 0xE,
        KratosEvent::Settings { .. }
        | KratosEvent::VoiceLock { .. }
        | KratosEvent::VoiceLockDenied
        | KratosEvent::Connectors { .. }
        | KratosEvent::Memory { .. }
        | KratosEvent::Routines { .. }
        | KratosEvent::Receipt { .. }
        | KratosEvent::Phone { .. }
        | KratosEvent::Wake { .. }
        | KratosEvent::Sense { .. } => 0xF,
        // the ghost cursor and marks overlays consume these before the HUD state does
        KratosEvent::AgentPointer { .. } | KratosEvent::Overlay { .. } | KratosEvent::Draw { .. } => 0x0,
    }
}

/// Live system telemetry with smoothed values and short histories.
#[derive(Clone, Debug)]
pub struct Telemetry {
    pub snap: SystemSnapshot,
    pub received: bool,
    pub cpu: Spring,
    pub mem: Spring,
    pub disk: Spring,
    pub net: Spring,
    pub cores: Vec<Spring>,
    pub cpu_hist: History,
    pub down_hist: History,
    pub up_hist: History,
}

impl Default for Telemetry {
    fn default() -> Self {
        let glide = Spring::new(0.0, 0.9, 1.0);
        Self {
            snap: SystemSnapshot::default(),
            received: false,
            cpu: glide,
            mem: glide,
            disk: glide,
            net: glide,
            cores: Vec::with_capacity(MAX_CORES),
            cpu_hist: History::default(),
            down_hist: History::default(),
            up_hist: History::default(),
        }
    }
}

impl Telemetry {
    pub fn apply(&mut self, snap: SystemSnapshot) {
        self.cpu_hist.push((snap.cpu_percent / 100.0).clamp(0.0, 1.0));
        self.down_hist.push(snap.download_kbps.max(0.0) as f32);
        self.up_hist.push(snap.upload_kbps.max(0.0) as f32);
        self.cpu.set((snap.cpu_percent / 100.0).clamp(0.0, 1.0));
        self.mem.set(snap.memory_fraction().clamp(0.0, 1.0));
        self.disk.set(snap.disk_fraction().clamp(0.0, 1.0));
        let n = snap.cpu_cores.len().min(MAX_CORES);
        self.cores.resize(n, Spring::new(0.0, 0.7, 1.0));
        for (spring, usage) in self.cores.iter_mut().zip(snap.cpu_cores.iter()) {
            spring.set((usage / 100.0).clamp(0.0, 1.0));
        }
        self.snap = snap;
        self.net.set(self.net_fraction());
        if !self.received {
            self.cpu.snap(self.cpu.target);
            self.mem.snap(self.mem.target);
            self.disk.snap(self.disk.target);
            self.net.snap(self.net.target);
            for core in &mut self.cores {
                core.snap(core.target);
            }
        }
        self.received = true;
    }

    /// Peak of the network history (floor 64 kbps) for normalisation.
    pub fn net_peak(&self) -> f32 {
        self.down_hist.max().max(self.up_hist.max()).max(64.0)
    }

    pub fn net_fraction(&self) -> f32 {
        ((self.snap.download_kbps + self.snap.upload_kbps) as f32 / self.net_peak()).clamp(0.0, 1.0)
    }

    fn step(&mut self, dt: f32, motion: bool) {
        self.cpu.step(dt, motion);
        self.mem.step(dt, motion);
        self.disk.step(dt, motion);
        self.net.step(dt, motion);
        for core in &mut self.cores {
            core.step(dt, motion);
        }
    }

    #[cfg(test)]
    fn settled(&self) -> bool {
        self.cpu.settled() && self.mem.settled() && self.disk.settled() && self.net.settled() && self.cores.iter().all(Spring::settled)
    }
}

/// Battery state from the platform (absent on desktops).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub percent: f32,
    pub charging: bool,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub level: ToastLevel,
    pub born: f64,
    pub life: f64,
    pub appear: Spring,
    pub leaving: bool,
}

/// Notices kept for the owner's return.
const NOTICE_CAP: usize = 8;

pub fn toast_life(level: ToastLevel) -> f64 {
    match level {
        ToastLevel::Info => 5.0,
        ToastLevel::Success => 4.5,
        ToastLevel::Warning => 7.0,
        ToastLevel::Critical => 10.0,
    }
}

impl Toast {
    /// Remaining life 1 → 0.
    pub fn remaining(&self, now: f64) -> f32 {
        (1.0 - (now - self.born) / self.life).clamp(0.0, 1.0) as f32
    }
}

/// The hold-to-confirm gate for a pending destructive action.
#[derive(Clone, Debug)]
pub struct ConfirmCard {
    pub view: ConfirmView,
    pub born: f64,
    pub ttl: f64,
    /// Hold progress 0..1.
    pub hold: f32,
    pub hold_mouse: bool,
    pub hold_key: bool,
    pub sent: bool,
    pub expired: bool,
    pub closing: bool,
    /// When it was authorized or expired (state clock).
    pub ended_at: f64,
    pub appear: Spring,
}

impl ConfirmCard {
    pub fn remaining(&self, now: f64) -> f64 {
        (self.ttl - (now - self.born)).max(0.0)
    }

    pub fn holding(&self) -> bool {
        (self.hold_mouse || self.hold_key) && self.actionable()
    }

    /// Visible long enough to accept a hold (see [`ARM_SECS`]).
    pub fn armed(&self, now: f64) -> bool {
        self.actionable() && now - self.born >= ARM_SECS
    }

    /// Still waiting for the local user.
    pub fn actionable(&self) -> bool {
        !self.sent && !self.expired && !self.closing
    }
}

/// Interactive regions, reported by the layout for hit testing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hit {
    Mic,
    Stop,
    Resume,
    Speak,
    Brief,
    Field,
    /// The core while sealed: a click unlocks.
    Core,
    /// The core while a confirmation is pending: press and hold to authorize.
    ConfirmHold,
    /// The ABORT glyph of the safety gate.
    ConfirmCancel,
    Toast(usize),
    /// The execution feed on the right wing (wheel scrolls it).
    Feed,
    Minimize,
    Close,
    /// The gear chip in the command capsule: opens the SETTINGS panel.
    Gear,
    /// Something on the SETTINGS sheet.
    Settings(SettingsHit),
    /// Something on the CONNECTORS sheet.
    Connectors(super::connectors::ConnectorsHit),
}

impl Hit {
    /// Hover-animation slot.
    pub fn slot(self) -> usize {
        match self {
            Hit::Mic => 0,
            Hit::Stop | Hit::Resume => 1,
            Hit::Speak => 2,
            Hit::Brief => 3,
            Hit::Field => 4,
            Hit::ConfirmHold => 5,
            Hit::ConfirmCancel => 6,
            Hit::Toast(_) => 7,
            Hit::Feed => 8,
            Hit::Minimize => 9,
            Hit::Close => 10,
            Hit::Core => 11,
            Hit::Gear => 12,
            Hit::Settings(_) => 13,
            Hit::Connectors(_) => 14,
        }
    }

    pub fn clickable(self) -> bool {
        !matches!(self, Hit::Feed)
    }
}

/// Requests from the model/input to the window shell.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Send to the runtime (`HardStop` also latches the gate locally).
    Command(HudCommand),
    /// Show, un-minimize and focus the HUD window.
    Summon,
    /// KRATOS speaks up by itself: draw the eye, never take the keyboard.
    Attention,
    Quit,
    ToggleFullscreen,
    /// Minimize the HUD window (the orb takes over).
    Minimize,
    /// Hide the HUD window and leave KRATOS running as the orb overlay.
    Close,
    /// Insert the clipboard text into the command line.
    Paste,
    /// Put text on the clipboard.
    Copy(String),
    /// Re-tint the HUD theme, the orb and the cursors (`#RRGGBB`, from the SETTINGS swatches).
    OrbColor(String),
}

/// The user's words as a kinetic caption: each word pops in big and bold, then the
/// finished utterance collapses into the small dim user line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kinetic {
    /// Words with the state time each one popped in.
    pub words: Vec<(String, f64)>,
    /// When the utterance became final (collapse starts after [`KINETIC_HOLD_SECS`]).
    pub final_at: Option<f64>,
}

impl Kinetic {
    /// Follow a (possibly partial) caption: words already shown keep their timing, new
    /// words queue up [`KINETIC_STAGGER_SECS`] apart, a new utterance starts over.
    pub fn update(&mut self, text: &str, partial: bool, now: f64) {
        let mut same = 0;
        for (i, word) in text.split_whitespace().enumerate() {
            match self.words.get(i) {
                Some((w, _)) if w == word => same = i + 1,
                _ => break,
            }
        }
        let continues = self.final_at.is_none() && (same > 0 || self.words.is_empty());
        if !continues {
            self.words.clear();
            same = 0;
        }
        self.words.truncate(same);
        let mut at = self.words.last().map(|(_, t)| *t + f64::from(KINETIC_STAGGER_SECS)).unwrap_or(now).max(now);
        for word in text.split_whitespace().skip(same) {
            self.words.push((word.to_string(), at));
            at += f64::from(KINETIC_STAGGER_SECS);
        }
        self.final_at = if partial { None } else { Some(at.max(now)) };
    }

    /// Collapse progress 0..1 (1 = folded into the user line), `None` before it starts.
    pub fn collapse(&self, now: f64) -> Option<f32> {
        let t = (now - self.final_at?) as f32 - KINETIC_HOLD_SECS;
        (t >= 0.0).then(|| (t / KINETIC_POP_SECS).min(1.0))
    }

    /// Something is on screen or about to be.
    pub fn active(&self, now: f64) -> bool {
        !self.words.is_empty() && self.collapse(now).is_none_or(|c| c < 1.0)
    }
}

/// Settings the HUD shows or obeys, read from `kratos.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub honorific: String,
    /// Global wake hotkey (`[general].hotkey`).
    pub hotkey: String,
    pub double_esc_ms: u64,
    pub deadband_px: f32,
    pub parallax: bool,
    pub show_fps: bool,
    pub confirm_ttl: f64,
    /// Boot into the sealed "SYSTEM LOCKED" vault (`[hud].lock_on_start`).
    pub lock_on_start: bool,
    /// Re-seal after this many idle seconds; 0 = never (`[hud].relock_after_secs`).
    pub relock_after_secs: u64,
}

impl Default for Prefs {
    fn default() -> Self {
        Self::from_config(&KratosConfig::default())
    }
}

impl Prefs {
    pub fn from_config(cfg: &KratosConfig) -> Self {
        Self {
            honorific: cfg.general.honorific.clone(),
            hotkey: cfg.general.hotkey.clone(),
            double_esc_ms: cfg.safety.double_esc_ms,
            deadband_px: cfg.safety.deadband_px,
            parallax: cfg.hud.parallax,
            show_fps: cfg.hud.show_fps,
            confirm_ttl: cfg.safety.confirm_ttl_secs as f64,
            lock_on_start: cfg.hud.lock_on_start,
            relock_after_secs: cfg.hud.relock_after_secs,
        }
    }
}

/// Everything the HUD shows.
pub struct HudState {
    pub info: HudInfo,
    pub theme: Theme,
    pub prefs: Prefs,
    /// `[general].animations`: false = reduced motion.
    pub motion: bool,
    pub mode: AssistantMode,
    /// Per-mode blend weights, indexed by `AssistantMode::code()`.
    pub weights: [Spring; 6],
    pub halted_reason: Option<String>,
    pub gate_mode: SafetyMode,
    /// Autopilot is on (shown on the status line of the HUD and the orb).
    pub autopilot: bool,
    pub captions: Captions,
    pub feed: VecDeque<FeedItem>,
    /// Feed scroll offset in rows (0 = newest at the top).
    pub feed_scroll: f32,
    pub telemetry: Telemetry,
    /// Latest live counters (`None` until the runtime reports them).
    pub stats: Option<LiveStats>,
    pub battery: Option<Battery>,
    pub context: Option<(ActiveContext, f64)>,
    pub toasts: Vec<Toast>,
    /// What KRATOS said by itself while the HUD was not in front, oldest first. The orb keeps
    /// showing it until the owner has seen it: a toast in a hidden window helps nobody.
    pub notices: Vec<String>,
    pub confirm: Option<ConfirmCard>,
    pub voice_active: bool,
    pub voice_route: String,
    pub voice_detail: String,
    pub brain: String,
    pub speak_replies: bool,
    pub line: CommandLine,
    /// Raw audio levels of the last tick.
    pub input_level: f32,
    pub output_level: f32,
    /// Smoothed audio level (fast attack, slow release).
    pub level: f32,
    /// Voice cadence envelope (very fast attack, slow release) of the active level.
    pub cadence: f32,
    /// Active spectrum, smoothed per band, cross-faded input ↔ output.
    pub spectrum: [f32; BINS],
    /// 0 = microphone spectrum, 1 = speech-output spectrum.
    pub spectrum_mix: Spring,
    /// Boot unfold 0 → 1 (wings swing in, core spins up).
    pub boot: Spring,
    /// Core scale (listening +6 %, halted collapse, resume overshoot).
    pub core_scale: Spring,
    /// Cursor parallax, spring-smoothed, -1..1 per axis.
    pub parallax: [Spring; 2],
    /// Confirmation gate visibility 0..1.
    pub confirm_open: Spring,
    /// 1 on every feed event, decays (radial beam pulse, wing flicker).
    pub event_pulse: f32,
    /// 1 when Cerebro grows, decays.
    pub memory_pulse: f32,
    /// 1 on every telemetry sample, decays (left wing tick).
    pub telemetry_pulse: f32,
    /// When the last directive was sent (typed Enter or a final voice caption): shockwave.
    pub shock_at: Option<f64>,
    /// When an event last landed on each wing (left: Cerebro/Chronos, right: the feed).
    pub wing_event_at: [Option<f64>; 2],
    /// When the current KRATOS caption started (flicker-in).
    pub caption_started: Option<f64>,
    /// When live telemetry first arrived (the orbit callouts reveal one by one from here).
    pub reveal_at: Option<f64>,
    /// Presentation lock: the sealed "SYSTEM LOCKED" vault.
    pub sealed: bool,
    /// When the lock state last changed (`None` = the boot state).
    pub lock_changed_at: Option<f64>,
    /// Last user input or conversational event (drives `relock_after_secs`).
    pub last_activity: f64,
    /// The user's words, popping in word by word.
    pub kinetic: Kinetic,
    /// Integrated rotation of the overlay instruments (radians).
    pub spin: f64,
    /// State clock (seconds since the HUD started).
    pub now: f64,
    pub fps: f32,
    pub hover: Option<Hit>,
    pub pressed: Option<Hit>,
    pub hover_springs: [Spring; HIT_SLOTS],
    /// A file is being dragged over the window.
    pub drop_hover: bool,
    pub fullscreen: bool,
    pub focused: bool,
    /// Margin data columns: 0 = telemetry counters, 1 = event sequence words.
    pub data_cols: [DataColumn; 2],
    /// Runtime events applied since the HUD started.
    pub events_seen: u64,
    /// Process id of this session (sequence ids, barcode strips).
    pub session_id: u32,
    /// Pointer in window px (`None` outside the window).
    pub pointer: Option<[f32; 2]>,
    /// The coordinate readout trailing the pointer (spring-smoothed window px).
    pub pointer_trail: [Spring; 2],
    /// Pointer reticle visibility 0..1.
    pub pointer_vis: Spring,
    /// Client-area origin relative to its monitor (physical px), reported by the window
    /// code; `None` = unknown (the readout then shows window coordinates).
    pub screen_origin: Option<[f32; 2]>,
    /// Active audio level sampled at [`LEVEL_RATE`] (oscilloscope strip).
    pub level_hist: History,
    level_sampled_at: f64,
    /// When the foreground app or window title last changed (target-lock snap).
    pub context_switched_at: Option<f64>,
    /// The SETTINGS panel.
    pub settings: SettingsPanel,
    /// The CONNECTORS sheet.
    pub connectors: super::connectors::ConnectorsPanel,
    effects: Vec<Effect>,
}

pub fn mode_index(mode: AssistantMode) -> usize {
    mode.code() as usize
}

impl HudState {
    pub fn new(info: HudInfo, theme: Theme, motion: bool, initial_mode: AssistantMode) -> Self {
        let mut weights = [Spring::omega(0.0, LAYOUT_OMEGA, 1.0); 6];
        weights[mode_index(AssistantMode::Halted)] = Spring::omega(0.0, 28.0, 1.0);
        weights[mode_index(initial_mode)].snap(1.0);
        let brain = info.brain.clone();
        let settings = SettingsPanel::new(info.settings.clone());
        let voice_route = info.voice_route.clone();
        let mut boot = Spring::omega(0.0, 5.2, MECHANICAL_ZETA);
        boot.set(1.0);
        if !motion {
            boot.snap(1.0);
        }
        let mut state = Self {
            info,
            theme,
            prefs: Prefs::default(),
            motion,
            mode: initial_mode,
            weights,
            halted_reason: None,
            gate_mode: SafetyMode::Idle,
            autopilot: false,
            captions: Captions::default(),
            feed: VecDeque::with_capacity(FEED_CAP),
            feed_scroll: 0.0,
            telemetry: Telemetry::default(),
            stats: None,
            battery: None,
            context: None,
            toasts: Vec::new(),
            notices: Vec::new(),
            confirm: None,
            voice_active: false,
            voice_route,
            voice_detail: String::new(),
            brain,
            speak_replies: false,
            line: CommandLine::default(),
            input_level: 0.0,
            output_level: 0.0,
            level: 0.0,
            cadence: 0.0,
            spectrum: [0.0; BINS],
            spectrum_mix: Spring::omega(0.0, 10.0, 1.0),
            boot,
            core_scale: Spring::omega(1.0, 18.0, 0.6),
            parallax: [Spring::omega(0.0, 7.0, 1.0); 2],
            confirm_open: Spring::omega(0.0, LAYOUT_OMEGA, 1.0),
            event_pulse: 0.0,
            memory_pulse: 0.0,
            telemetry_pulse: 0.0,
            shock_at: None,
            wing_event_at: [None, None],
            caption_started: None,
            reveal_at: None,
            sealed: false,
            lock_changed_at: None,
            last_activity: 0.0,
            kinetic: Kinetic::default(),
            spin: 0.0,
            now: 0.0,
            fps: 0.0,
            hover: None,
            pressed: None,
            hover_springs: [Spring::new(0.0, 0.25, 1.0); HIT_SLOTS],
            drop_hover: false,
            fullscreen: false,
            focused: true,
            data_cols: [DataColumn::default(), DataColumn::default()],
            events_seen: 0,
            session_id: std::process::id(),
            pointer: None,
            pointer_trail: [Spring::omega(0.0, 11.0, 0.9); 2],
            pointer_vis: Spring::omega(0.0, 14.0, 1.0),
            screen_origin: None,
            level_hist: History::default(),
            level_sampled_at: 0.0,
            context_switched_at: None,
            settings,
            connectors: super::connectors::ConnectorsPanel::default(),
            effects: Vec::new(),
        };
        state.core_scale.snap(state.core_scale_target());
        state
    }

    /// Apply the config-driven preferences (a HUD that has not changed its lock state
    /// yet boots sealed when `lock_on_start` is set).
    pub fn configure(&mut self, prefs: Prefs) {
        if self.lock_changed_at.is_none() {
            self.sealed = prefs.lock_on_start;
        }
        self.prefs = prefs;
        if !self.parallax_enabled() {
            for p in &mut self.parallax {
                p.snap(0.0);
            }
        }
    }

    pub fn parallax_enabled(&self) -> bool {
        self.motion && self.prefs.parallax
    }

    pub fn push_effect(&mut self, effect: Effect) {
        self.effects.push(effect);
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    #[cfg(test)]
    pub fn weight(&self, mode: AssistantMode) -> f32 {
        self.weights[mode_index(mode)].value.clamp(0.0, 1.0)
    }

    pub fn weight_values(&self) -> [f32; 6] {
        let mut out = [0.0; 6];
        for (o, s) in out.iter_mut().zip(self.weights.iter()) {
            *o = s.value.clamp(0.0, 1.0);
        }
        out
    }

    /// Current (primary, secondary) accent, blended across mode transitions and toward the
    /// cold electric vault palette while sealed (a hard stop keeps its alert colour).
    pub fn accent(&self) -> (Rgb, Rgb) {
        let w = self.weight_values();
        let (a, b) = self.theme.blend(&w);
        let cold = self.seal() * (1.0 - w[mode_index(AssistantMode::Halted)]);
        if cold <= 0.0 {
            return (a, b);
        }
        let (ca, cb) = cold_palette();
        (super::theme::mix(a, ca, cold), super::theme::mix(b, cb, cold))
    }

    /// Sealed amount: 1 = vault, 0 = unlocked (time-based, eased; instant in reduced motion).
    pub fn seal(&self) -> f32 {
        let target = if self.sealed { 1.0 } else { 0.0 };
        let Some(at) = self.lock_changed_at else { return target };
        if !self.motion {
            return target;
        }
        let t = (self.now - at).max(0.0) as f32;
        if self.sealed {
            ease_in_out((t / SEAL_SECS).min(1.0))
        } else {
            1.0 - ease_in_out((t / UNLOCK_SECS).min(1.0))
        }
    }

    /// 1 at the moment of unlocking, decaying over ~0.9 s.
    pub fn unlock_flash(&self) -> f32 {
        match self.lock_changed_at {
            Some(at) if !self.sealed && self.motion => {
                let t = (self.now - at).max(0.0) as f32;
                (1.0 - t / 0.9).max(0.0).powi(2)
            }
            _ => 0.0,
        }
    }

    /// Seconds since the lock state last changed (since boot when it never did).
    pub fn lock_age(&self) -> f32 {
        (self.now - self.lock_changed_at.unwrap_or(0.0)).max(0.0) as f32
    }

    /// Wake KRATOS from the vault: plays the unlock sequence once.
    pub fn unlock(&mut self) {
        self.note_activity();
        if !self.sealed {
            return;
        }
        self.sealed = false;
        self.lock_changed_at = Some(self.now);
        self.wing_event_at = [Some(self.now), Some(self.now)];
        self.trigger_shockwave();
        self.event_pulse = 1.0;
    }

    /// Seal the vault ("SYSTEM LOCKED").
    pub fn lock(&mut self) {
        if self.sealed {
            return;
        }
        self.sealed = true;
        self.lock_changed_at = Some(self.now);
    }

    /// User input or a conversational event happened (defers the idle re-seal).
    pub fn note_activity(&mut self) {
        self.last_activity = self.now;
    }

    /// The hard stop is latched (event or gate).
    pub fn halted(&self) -> bool {
        self.mode == AssistantMode::Halted || self.gate_mode == SafetyMode::Stopped
    }

    /// A confirmation is waiting for the local user.
    pub fn confirm_pending(&self) -> bool {
        self.confirm.as_ref().is_some_and(ConfirmCard::actionable)
    }

    fn core_scale_target(&self) -> f32 {
        match self.mode {
            AssistantMode::Listening => 1.06,
            AssistantMode::Halted => 0.9,
            AssistantMode::Speaking => 1.02,
            _ => 1.0,
        }
    }

    pub fn set_mode(&mut self, mode: AssistantMode) {
        self.mode = mode;
        for (i, spring) in self.weights.iter_mut().enumerate() {
            spring.set(if i == mode_index(mode) { 1.0 } else { 0.0 });
        }
        let target = self.core_scale_target();
        self.core_scale.set(target);
    }

    pub fn push_toast(&mut self, level: ToastLevel, text: impl Into<String>) {
        let text = text.into();
        if let Some(existing) = self.toasts.iter_mut().find(|t| t.text == text && !t.leaving) {
            existing.born = self.now;
            return;
        }
        let mut appear = Spring::omega(0.0, 15.0, 0.82);
        appear.set(1.0);
        if !self.motion {
            appear.snap(1.0);
        }
        self.toasts.push(Toast { text, level, born: self.now, life: toast_life(level), appear, leaving: false });
        while self.toasts.iter().filter(|t| !t.leaving).count() > TOAST_CAP {
            if let Some(oldest) = self.toasts.iter_mut().find(|t| !t.leaving) {
                oldest.leaving = true;
                oldest.appear.set(0.0);
            }
        }
    }

    pub fn dismiss_toast(&mut self, index: usize) {
        if let Some(t) = self.toasts.get_mut(index) {
            t.leaving = true;
            t.appear.set(0.0);
        }
    }

    /// Live counters: from the latest `Stats` event, else the startup `HudInfo` (both real).
    pub fn memories(&self) -> u64 {
        self.stats.map(|s| s.memories).unwrap_or(self.info.memories)
    }

    pub fn plugins(&self) -> u64 {
        self.stats.map(|s| s.plugins).unwrap_or(self.info.plugins as u64)
    }

    /// Apply one runtime event.
    pub fn apply(&mut self, event: KratosEvent) {
        let now = self.now;
        self.events_seen += 1;
        let seq = ((self.events_seen as u16) << 4) | event_code(&event);
        self.data_cols[1].push(seq);
        match event {
            KratosEvent::Mode { mode } => {
                if mode == AssistantMode::Halted && self.halted_reason.is_none() {
                    self.halted_reason = Some("Hard stop engaged".into());
                }
                if mode != AssistantMode::Halted && self.gate_mode != SafetyMode::Stopped {
                    self.halted_reason = None;
                }
                self.set_mode(mode);
            }
            KratosEvent::Caption { who, text, partial } => match who {
                Speaker::User => {
                    let was_partial = self.captions.user.partial || self.captions.user.text.is_empty();
                    self.captions.user.set(&text, partial, now, false);
                    self.kinetic.update(&self.captions.user.text, partial, now);
                    self.note_activity();
                    if !partial && was_partial && !self.captions.user.text.is_empty() {
                        // a spoken directive just completed: it wakes the vault too
                        self.unlock();
                        self.trigger_shockwave();
                    }
                }
                Speaker::Kratos | Speaker::System => {
                    self.captions.kratos_is_system = who == Speaker::System;
                    let motion = self.motion;
                    self.captions.kratos.set(&text, partial, now, motion);
                    if self.captions.kratos.shown == 0.0 && !self.captions.kratos.text.is_empty() {
                        self.caption_started = Some(now);
                    }
                }
            },
            KratosEvent::Feed { entry } => {
                let mut appear = Spring::omega(0.0, 13.0, 0.86);
                appear.set(1.0);
                if !self.motion {
                    appear.snap(1.0);
                }
                let time_label = local_time_label(entry.at_unix_ms);
                let elapsed_label = entry.elapsed_ms.filter(|ms| ms.is_finite() && *ms >= 0.0).map(elapsed_label);
                if let Some(ms) = entry.elapsed_ms.filter(|ms| ms.is_finite() && *ms >= 0.0) {
                    self.data_cols[1].push(ms.min(65_535.0) as u16);
                }
                self.feed.push_front(FeedItem { entry, appear, born: now, time_label, elapsed_label });
                self.feed.truncate(FEED_CAP);
                self.event_pulse = 1.0;
                self.wing_event_at[1] = Some(now);
                self.note_activity();
                if self.feed_scroll > 0.0 {
                    // keep the rows the user scrolled to in place
                    self.feed_scroll = (self.feed_scroll + 1.0).min(self.feed.len().saturating_sub(1) as f32);
                }
            }
            KratosEvent::Confirm { pending } => match pending {
                Some(view) => {
                    let same = self.confirm.as_ref().is_some_and(|c| c.view.id == view.id && !c.closing);
                    if !same {
                        let mut appear = Spring::omega(0.0, 13.0, 0.78);
                        appear.set(1.0);
                        if !self.motion {
                            appear.snap(1.0);
                        }
                        self.confirm = Some(ConfirmCard {
                            view,
                            born: now,
                            ttl: self.prefs.confirm_ttl,
                            hold: 0.0,
                            hold_mouse: false,
                            hold_key: false,
                            sent: false,
                            expired: false,
                            closing: false,
                            ended_at: 0.0,
                            appear,
                        });
                    }
                }
                None => self.close_confirm(),
            },
            KratosEvent::Telemetry { snapshot } => {
                // the counters this sample carries, as 16-bit words for the margin column
                let words = [
                    snapshot.uptime_secs as u16,
                    (snapshot.cpu_percent.clamp(0.0, 100.0) * 100.0) as u16,
                    snapshot.memory_used_mb as u16,
                    snapshot.process_count as u16,
                    (snapshot.download_kbps.max(0.0) * 10.0).min(65_535.0) as u16,
                    (snapshot.upload_kbps.max(0.0) * 10.0).min(65_535.0) as u16,
                ];
                for word in words {
                    self.data_cols[0].push(word);
                }
                self.telemetry.apply(snapshot);
                self.telemetry_pulse = 1.0;
                if self.reveal_at.is_none() {
                    self.reveal_at = Some(now);
                }
            }
            KratosEvent::Context { context } => {
                let switched = self.context.as_ref().is_none_or(|(c, _)| c.app != context.app);
                if switched {
                    self.wing_event_at[0] = Some(now);
                }
                if switched || self.context.as_ref().is_some_and(|(c, _)| c.title != context.title) {
                    self.context_switched_at = Some(now);
                }
                self.context = Some((context, now));
            }
            KratosEvent::Toast { text, level } => self.push_toast(level, text),
            KratosEvent::Voice { active, route, detail } => {
                self.voice_active = active;
                if !route.trim().is_empty() {
                    self.voice_route = route;
                }
                self.voice_detail = detail;
            }
            KratosEvent::Brain { label } => self.brain = label,
            KratosEvent::Stats { stats } => {
                if stats.memories > self.memories() {
                    self.memory_pulse = 1.0;
                    self.wing_event_at[0] = Some(now);
                }
                self.info.memories = stats.memories;
                self.info.plugins = stats.plugins as usize;
                self.stats = Some(stats);
            }
            KratosEvent::Halted { reason } => {
                self.halted_reason = Some(if reason.trim().is_empty() { "Hard stop engaged".into() } else { reason });
                self.set_mode(AssistantMode::Halted);
                if let Some(card) = self.confirm.as_mut() {
                    card.hold_mouse = false;
                    card.hold_key = false;
                }
            }
            KratosEvent::Resumed => {
                self.halted_reason = None;
                if self.mode == AssistantMode::Halted {
                    self.set_mode(AssistantMode::Idle);
                }
            }
            KratosEvent::Summon => {
                self.unlock();
                self.push_effect(Effect::Summon);
            }
            KratosEvent::Attention { text } => {
                // the words show beside the orb (and in the HUD), wherever the owner works
                if !self.focused && !self.notices.contains(&text) {
                    self.notices.push(text.clone());
                    if self.notices.len() > NOTICE_CAP {
                        self.notices.remove(0);
                    }
                }
                self.apply(KratosEvent::Caption { who: Speaker::Kratos, text, partial: false });
                self.push_effect(Effect::Attention);
            }
            KratosEvent::Lock { locked } => {
                if locked {
                    self.lock();
                } else {
                    self.unlock();
                }
            }
            KratosEvent::Settings { snapshot, open } => {
                self.info.settings.talk_hint.clone_from(&snapshot.talk_hint);
                self.settings.apply_snapshot(*snapshot);
                if open {
                    self.open_settings();
                    self.push_effect(Effect::Summon);
                }
            }
            KratosEvent::Connectors { snapshot, open } => {
                self.connectors.apply_snapshot(*snapshot);
                if open {
                    self.open_connectors();
                    self.push_effect(Effect::Summon);
                }
            }
            // drawn by the ghost cursor / marks overlays (hud::ghost), not the HUD
            KratosEvent::AgentPointer { .. } | KratosEvent::Overlay { .. } | KratosEvent::Draw { .. } => {}
            KratosEvent::VoiceLock { view } => {
                if self.settings.apply_voice_lock(view) {
                    self.unlock();
                    self.line.focused = false;
                    self.push_effect(Effect::Summon);
                }
            }
            KratosEvent::VoiceLockDenied => self.settings.enroll.denied(self.now),
            // the window shell plays the wake sequence (hud/wakefx); nothing to mirror here
            KratosEvent::Wake { .. } | KratosEvent::Sense { .. } => {}
            KratosEvent::Memory { view } => {
                if self.settings.memory.apply(*view) {
                    self.unlock();
                    self.line.focused = false;
                    self.push_effect(Effect::Summon);
                }
            }
            // drawn once the PHONE sheet lands
            KratosEvent::Phone { .. } => {}
            KratosEvent::Routines { view } => {
                if self.settings.routines.apply(*view) {
                    if !self.settings.open {
                        self.open_settings();
                    }
                    self.push_effect(Effect::Summon);
                }
            }
            // drawn by the receipt card; nothing in the core state changes
            KratosEvent::Receipt { .. } => {}
        }
    }

    /// Show the SETTINGS panel (the command line lets go of the keyboard).
    pub fn open_settings(&mut self) {
        self.unlock();
        self.line.focused = false;
        self.connectors.hide();
        self.settings.show();
    }

    /// Show the CONNECTORS sheet (replaces SETTINGS while open).
    pub fn open_connectors(&mut self) {
        self.unlock();
        self.line.focused = false;
        self.settings.hide();
        self.connectors.show();
    }

    /// Drop every press and hold in progress (focus lost, HUD hidden, injected input refused).
    pub fn release_input(&mut self) {
        self.pressed = None;
        self.settings.memory.hold_release();
        if let Some(card) = self.confirm.as_mut() {
            card.hold_mouse = false;
            card.hold_key = false;
        }
    }

    pub fn close_confirm(&mut self) {
        if let Some(card) = self.confirm.as_mut() {
            card.closing = true;
            card.hold_mouse = false;
            card.hold_key = false;
            card.appear.set(0.0);
        }
    }

    /// Approve the pending confirmation from a completed physical hold on the
    /// overlay orb. Only the card with exactly this `id`, still actionable and
    /// armed, is authorized (same `HudCommand::Confirm` as the card's own hold).
    pub fn authorize_confirm(&mut self, id: &str) -> bool {
        let now = self.now;
        let Some(card) = self.confirm.as_mut() else { return false };
        if card.view.id != id || !card.armed(now) {
            return false;
        }
        card.hold = 1.0;
        card.hold_mouse = false;
        card.hold_key = false;
        card.sent = true;
        card.ended_at = now;
        self.note_activity();
        self.push_effect(Effect::Command(HudCommand::Confirm(id.to_string())));
        true
    }

    /// Deny the pending confirmation with exactly this `id` (orb right-click / flick).
    pub fn deny_confirm(&mut self, id: &str) -> bool {
        if !self.confirm.as_ref().is_some_and(|c| c.view.id == id) {
            return false;
        }
        self.cancel_confirm()
    }

    /// Cancel the pending confirmation (ABORT / Esc).
    pub fn cancel_confirm(&mut self) -> bool {
        let id = match self.confirm.as_ref() {
            Some(card) if card.actionable() => card.view.id.clone(),
            _ => return false,
        };
        self.push_effect(Effect::Command(HudCommand::Cancel(Some(id))));
        self.close_confirm();
        true
    }

    /// Mirror the safety gate (polled every frame; the gate is the authority).
    pub fn sync_gate(&mut self, mode: SafetyMode) {
        if mode == self.gate_mode {
            return;
        }
        self.gate_mode = mode;
        if mode == SafetyMode::Stopped {
            if self.halted_reason.is_none() {
                self.halted_reason = Some("Hard stop engaged".into());
            }
            self.set_mode(AssistantMode::Halted);
        }
    }

    /// Pointer position in window pixels (`None` when it left the window); drives parallax.
    pub fn set_pointer(&mut self, pointer: Option<[f32; 2]>, window: [f32; 2]) {
        match pointer {
            Some(p) => {
                if self.pointer.is_none() || !self.motion {
                    self.pointer_trail[0].snap(p[0]);
                    self.pointer_trail[1].snap(p[1]);
                }
                self.pointer_trail[0].set(p[0]);
                self.pointer_trail[1].set(p[1]);
                self.pointer_vis.set(1.0);
            }
            None => self.pointer_vis.set(0.0),
        }
        self.pointer = pointer;
        let target = match pointer {
            Some([x, y]) if self.parallax_enabled() && window[0] > 1.0 && window[1] > 1.0 => {
                [((x / window[0]) * 2.0 - 1.0).clamp(-1.0, 1.0), ((y / window[1]) * 2.0 - 1.0).clamp(-1.0, 1.0)]
            }
            _ => [0.0, 0.0],
        };
        self.parallax[0].set(target[0]);
        self.parallax[1].set(target[1]);
    }

    /// Smoothed cursor parallax (-1..1 per axis).
    pub fn parallax_xy(&self) -> [f32; 2] {
        [self.parallax[0].value.clamp(-1.2, 1.2), self.parallax[1].value.clamp(-1.2, 1.2)]
    }

    /// A directive left the HUD: shockwave from the command capsule and the core.
    pub fn trigger_shockwave(&mut self) {
        if self.motion {
            self.shock_at = Some(self.now);
        }
        self.event_pulse = self.event_pulse.max(0.6);
    }

    fn since(&self, at: Option<f64>, secs: f32) -> Option<f32> {
        let t = (self.now - at?) as f32;
        (self.motion && (0.0..secs).contains(&t)).then_some(t / secs)
    }

    /// Shockwave progress 0..1 while it runs.
    pub fn shock(&self) -> Option<f32> {
        self.since(self.shock_at, SHOCK_SECS)
    }

    /// Glitch/scan transition progress 0..1 of `wing` while it runs.
    pub fn wing_glitch(&self, wing: usize) -> Option<f32> {
        self.since(self.wing_event_at.get(wing).copied().flatten(), GLITCH_SECS)
    }

    /// Caption flicker progress 0..1 while a new KRATOS line flickers in.
    pub fn caption_flicker(&self) -> Option<f32> {
        self.since(self.caption_started, CAPTION_FLICKER_SECS)
    }

    /// Reveal 0..1 of orbit callout `index` (staggered after telemetry first arrives).
    pub fn callout_reveal(&self, index: usize) -> f32 {
        if !self.motion {
            return 1.0;
        }
        let Some(at) = self.reveal_at else { return 0.0 };
        let t = (self.now - at) as f32 - index as f32 * CALLOUT_STAGGER_SECS;
        (t / 0.35).clamp(0.0, 1.0)
    }

    /// Advance animations to state time `now` with the live audio levels.
    pub fn tick(&mut self, now: f64, audio: &AudioFrame) {
        let dt = ((now - self.now).max(0.0) as f32).min(0.25);
        self.now = now;
        let motion = self.motion;
        let idle_limit = self.prefs.relock_after_secs as f64;
        let busy = self.confirm.is_some() || !matches!(self.mode, AssistantMode::Idle | AssistantMode::Halted);
        if busy {
            self.last_activity = now;
        } else if idle_limit > 0.0 && !self.sealed && now - self.last_activity >= idle_limit {
            self.lock();
        }
        for spring in &mut self.weights {
            spring.step(dt, motion);
        }
        self.boot.step(dt, motion);
        self.core_scale.step(dt, motion);
        for p in &mut self.parallax {
            p.step(dt, motion);
        }
        let open_target = if self.confirm_pending() { 1.0 } else { 0.0 };
        self.confirm_open.set(open_target);
        self.confirm_open.step(dt, motion);
        self.settings.appear.step(dt, motion);
        self.settings.enroll.appear.step(dt, motion);
        self.connectors.appear.step(dt, motion);
        self.settings.wake.appear.step(dt, motion);
        self.settings.memory.appear.step(dt, motion);
        if let Some(command) = self.settings.memory.tick(self.now) {
            self.push_effect(Effect::Command(command));
        }
        self.settings.routines.appear.step(dt, motion);
        self.settings.instructions.appear.step(dt, motion);
        self.settings.learned.appear.step(dt, motion);
        for (i, spring) in self.hover_springs.iter_mut().enumerate() {
            let hovered = self.hover.is_some_and(|h| h.slot() == i);
            let pressed = self.pressed.is_some_and(|h| h.slot() == i);
            spring.set(if pressed {
                1.0
            } else if hovered {
                0.6
            } else {
                0.0
            });
            spring.step(dt, motion);
        }
        self.telemetry.step(dt, motion);
        for col in &mut self.data_cols {
            col.step(dt, motion);
        }
        for spring in &mut self.pointer_trail {
            spring.step(dt, motion);
        }
        self.pointer_vis.step(dt, motion);

        // audio: levels, the cadence envelope and the cross-faded spectrum
        let input = if audio.input.is_finite() { audio.input.clamp(0.0, 1.0) } else { 0.0 };
        let output = if audio.output.is_finite() { audio.output.clamp(0.0, 1.0) } else { 0.0 };
        self.input_level = input;
        self.output_level = output;
        self.level = envelope(self.level, input.max(output), dt, 1.0 / 30.0, 0.2);
        let w = self.weight_values();
        let speaking = w[mode_index(AssistantMode::Speaking)];
        let listening = w[mode_index(AssistantMode::Listening)];
        let speak_side = if (speaking - listening).abs() > 0.05 { speaking > listening } else { output > input };
        self.spectrum_mix.set(if speak_side { 1.0 } else { 0.0 });
        self.spectrum_mix.step(dt, motion);
        let mix = self.spectrum_mix.value.clamp(0.0, 1.0);
        let active = input + (output - input) * mix;
        self.cadence = envelope(self.cadence, active, dt, 0.025, 0.38);
        for (i, band) in self.spectrum.iter_mut().enumerate() {
            let target = audio.input_spectrum[i] + (audio.output_spectrum[i] - audio.input_spectrum[i]) * mix;
            *band = envelope(*band, target, dt, 0.03, 0.16);
        }
        if now - self.level_sampled_at >= 1.0 / LEVEL_RATE {
            self.level_sampled_at = now;
            self.level_hist.push(active);
        }

        // pulses decay
        self.event_pulse *= 1.0 - approach(dt, 0.45);
        self.memory_pulse *= 1.0 - approach(dt, 0.8);
        self.telemetry_pulse *= 1.0 - approach(dt, 0.35);
        for pulse in [&mut self.event_pulse, &mut self.memory_pulse, &mut self.telemetry_pulse] {
            if *pulse < 2e-3 {
                *pulse = 0.0;
            }
        }

        // overlay instrument rotation follows the mode mix (none in reduced motion)
        if motion {
            let speed = 0.05 * w[0] + 0.09 * w[1] + 0.22 * w[2] + 0.3 * w[3] + 0.0 * w[4] + 0.12 * w[5];
            self.spin = (self.spin + f64::from(speed * dt)) % (std::f64::consts::TAU * 10_000.0);
        }

        if motion {
            self.captions.kratos.advance(dt);
        } else {
            self.captions.kratos.shown = self.captions.kratos.chars() as f32;
        }
        self.captions.user.shown = self.captions.user.chars() as f32;

        for item in &mut self.feed {
            item.appear.step(dt, motion);
        }

        for toast in &mut self.toasts {
            if !toast.leaving && now - toast.born > toast.life {
                toast.leaving = true;
                toast.appear.set(0.0);
            }
            toast.appear.step(dt, motion);
        }
        self.toasts.retain(|t| !(t.leaving && t.appear.value < 0.02));

        let mut confirmed = None;
        let mut drop_card = false;
        if let Some(card) = self.confirm.as_mut() {
            card.appear.step(dt, motion);
            if card.actionable() && card.remaining(now) <= 0.0 {
                card.expired = true;
                card.hold_mouse = false;
                card.hold_key = false;
                card.ended_at = now;
            }
            if card.holding() {
                card.hold = (card.hold + dt / HOLD_SECS).min(1.0);
                if card.hold >= 1.0 {
                    card.sent = true;
                    card.ended_at = now;
                    confirmed = Some(card.view.id.clone());
                }
            } else if !card.sent {
                card.hold = (card.hold - dt * 3.0).max(0.0);
            }
            // brief "AUTHORIZED" / "EXPIRED" beat, then fade out
            let linger = if card.sent { 0.9 } else { 1.6 };
            if (card.sent || card.expired) && !card.closing && now - card.ended_at >= linger {
                card.closing = true;
                card.appear.set(0.0);
            }
            if card.closing && card.appear.value < 0.02 {
                drop_card = true;
            }
        }
        if let Some(id) = confirmed {
            self.push_effect(Effect::Command(HudCommand::Confirm(id)));
        }
        if drop_card {
            self.confirm = None;
        }
    }

    /// True while anything moves at all.
    #[cfg(test)]
    pub fn animating(&self) -> bool {
        self.needs_full_rate() || self.decorating()
    }

    /// Small movements that never stop while KRATOS idles (a telemetry sample
    /// lands twice a second, the sealed core breathes): the idle frame rate is
    /// enough for them.
    #[cfg(test)]
    fn decorating(&self) -> bool {
        self.telemetry_pulse > 0.0
            || (self.motion && self.sealed)
            || !self.telemetry.settled()
            || self.data_cols.iter().any(|c| c.lag > 0.0)
            || (self.motion && self.context_switched_at.is_some_and(|at| self.now - at < 0.8))
    }

    /// Something the user started or is watching moves: draw at full rate.
    pub fn needs_full_rate(&self) -> bool {
        let busy_mode =
            matches!(self.mode, AssistantMode::Listening | AssistantMode::Thinking | AssistantMode::Executing | AssistantMode::Speaking);
        (self.motion && busy_mode)
            || self.weights.iter().any(|s| !s.settled())
            || !self.boot.settled()
            || !self.core_scale.settled()
            || self.parallax.iter().any(|s| !s.settled())
            || !self.confirm_open.settled()
            || !self.settings.appear.settled()
            || (self.settings.open && self.settings.focus.is_some())
            || self.settings.enroll.animating(self.now)
            || !self.connectors.appear.settled()
            || (self.connectors.open && (self.connectors.focus.is_some() || self.connectors.busy))
            || self.settings.wake.animating()
            || self.settings.memory.animating()
            || self.settings.routines.animating()
            || self.settings.instructions.animating()
            || self.settings.learned.animating()
            || !self.spectrum_mix.settled()
            || self.level > 0.002
            || self.cadence > 0.002
            || self.spectrum.iter().any(|b| *b > 0.004)
            || self.event_pulse > 0.0
            || self.memory_pulse > 0.0
            || self.shock().is_some()
            || self.wing_glitch(0).is_some()
            || self.wing_glitch(1).is_some()
            || self.caption_flicker().is_some()
            || self.reveal_at.is_some_and(|at| self.motion && (self.now - at) < 2.0)
            || (self.motion && self.lock_changed_at.is_some() && self.lock_age() < UNLOCK_SECS.max(SEAL_SECS) + 1.2)
            || (self.motion && self.kinetic.active(self.now))
            || !self.captions.kratos.complete()
            || self.feed.iter().any(|f| !f.appear.settled())
            || self.toasts.iter().any(|t| !t.appear.settled())
            || self.confirm.as_ref().is_some_and(|c| c.holding() || c.hold > 0.0 || !c.appear.settled())
            || self.hover_springs.iter().any(|s| !s.settled())
            || self.pointer_trail.iter().any(|s| !s.settled())
            || !self.pointer_vis.settled()
    }

    /// Seconds of uninterrupted focus on the current app, extrapolated
    /// between Chronos updates.
    pub fn focus_secs(&self) -> u64 {
        match &self.context {
            Some((ctx, at)) => ctx.focus_secs + (self.now - at).max(0.0) as u64,
            None => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::FeedKind;

    fn state() -> HudState {
        HudState::new(HudInfo::default(), Theme::ion(), true, AssistantMode::Idle)
    }

    fn run(state: &mut HudState, seconds: f64) {
        run_with(state, seconds, &AudioFrame::SILENT);
    }

    fn run_with(state: &mut HudState, seconds: f64, audio: &AudioFrame) {
        let steps = (seconds * 60.0).ceil() as usize;
        let start = state.now;
        for i in 1..=steps {
            state.tick(start + i as f64 / 60.0, audio);
        }
    }

    #[test]
    fn springs_converge_without_wild_overshoot() {
        let mut s = Spring::new(0.0, 0.5, 1.0);
        s.set(1.0);
        let mut peak = 0.0f32;
        for _ in 0..120 {
            s.step(1.0 / 60.0, true);
            peak = peak.max(s.value);
        }
        assert!(s.settled(), "{s:?}");
        assert!(peak <= 1.01, "critically damped spring overshot to {peak}");
        let mut bouncy = Spring::omega(0.0, 12.0, MECHANICAL_ZETA);
        bouncy.set(1.0);
        let mut peak = 0.0f32;
        for _ in 0..240 {
            bouncy.step(1.0 / 60.0, true);
            peak = peak.max(bouncy.value);
        }
        assert!(peak > 1.0 && peak < 1.06, "mechanical settle overshoots a touch: {peak}");
        assert!(bouncy.settled());
    }

    #[test]
    fn layout_springs_settle_in_about_300_ms() {
        let mut s = Spring::omega(0.0, LAYOUT_OMEGA, 1.0);
        s.set(1.0);
        let mut t = 0.0;
        while s.value < 0.95 {
            s.step(1.0 / 144.0, true);
            t += 1.0 / 144.0;
        }
        assert!(t > 0.2 && t < 0.4, "95 % after {t} s");
    }

    #[test]
    fn reduced_motion_snaps_springs() {
        let mut s = Spring::new(0.0, 0.5, 1.0);
        s.set(0.7);
        s.step(0.001, false);
        assert_eq!(s.value, 0.7);
        assert!(s.settled());
    }

    #[test]
    fn spring_survives_huge_frame_gaps() {
        let mut s = Spring::new(0.0, 0.1, 0.5);
        s.set(1.0);
        s.step(10.0, true);
        assert!(s.value.is_finite());
    }

    #[test]
    fn envelope_attacks_fast_and_releases_slowly() {
        let mut e = 0.0;
        for _ in 0..6 {
            e = envelope(e, 1.0, 1.0 / 144.0, 0.025, 0.38);
        }
        assert!(e > 0.75, "attack after 42 ms: {e}");
        let peak = e;
        for _ in 0..14 {
            e = envelope(e, 0.0, 1.0 / 144.0, 0.025, 0.38);
        }
        assert!(e > peak * 0.7, "release after 100 ms keeps most of the level: {e}");
        for _ in 0..1000 {
            e = envelope(e, 0.0, 1.0 / 144.0, 0.025, 0.38);
        }
        assert_eq!(e, 0.0, "the envelope reaches true silence");
        assert_eq!(envelope(0.5, f32::NAN, 0.016, 0.02, 0.3), envelope(0.5, 0.0, 0.016, 0.02, 0.3));
    }

    #[test]
    fn cadence_and_spectrum_follow_the_active_voice_side() {
        let mut s = state();
        let mut mic = AudioFrame::SILENT;
        mic.input = 0.8;
        mic.input_spectrum = [0.6; BINS];
        mic.output_spectrum = [0.1; BINS];
        s.apply(KratosEvent::Mode { mode: AssistantMode::Listening });
        run_with(&mut s, 0.6, &mic);
        assert!(s.cadence > 0.7, "{}", s.cadence);
        assert!((s.spectrum[10] - 0.6).abs() < 0.05, "listening shows the microphone spectrum: {}", s.spectrum[10]);
        let mut speech = AudioFrame::SILENT;
        speech.output = 0.7;
        speech.input_spectrum = [0.05; BINS];
        speech.output_spectrum = [0.9; BINS];
        s.apply(KratosEvent::Mode { mode: AssistantMode::Speaking });
        run_with(&mut s, 1.2, &speech);
        assert!(s.spectrum_mix.value > 0.95);
        assert!((s.spectrum[3] - 0.9).abs() < 0.05, "speaking cross-fades to the output spectrum: {}", s.spectrum[3]);
        run(&mut s, 3.0);
        assert!(s.cadence < 0.01 && s.spectrum.iter().all(|b| *b < 0.01), "silence flattens the ring");
    }

    #[test]
    fn parallax_springs_follow_the_cursor_and_respect_settings() {
        let mut s = state();
        s.set_pointer(Some([1600.0, 0.0]), [1600.0, 900.0]);
        run(&mut s, 2.0);
        let [x, y] = s.parallax_xy();
        assert!((x - 1.0).abs() < 0.01 && (y + 1.0).abs() < 0.01, "{x} {y}");
        s.set_pointer(None, [1600.0, 900.0]);
        run(&mut s, 2.0);
        assert!(s.parallax_xy()[0].abs() < 0.01, "leaving the window recentres");
        s.configure(Prefs { parallax: false, ..Prefs::default() });
        s.set_pointer(Some([0.0, 0.0]), [1600.0, 900.0]);
        run(&mut s, 1.0);
        assert_eq!(s.parallax_xy(), [0.0, 0.0], "hud.parallax = false keeps layers still");
    }

    #[test]
    fn typewriter_reveals_and_catches_up() {
        let mut c = Caption::default();
        c.set("All systems nominal, sir.", false, 0.0, true);
        assert_eq!(c.visible(), "");
        c.advance(0.1);
        assert!(!c.visible().is_empty() && !c.complete());
        for _ in 0..60 {
            c.advance(1.0 / 60.0);
        }
        assert!(c.complete());
        assert_eq!(c.visible(), "All systems nominal, sir.");
        let long = "word ".repeat(120);
        c.set(&long, false, 1.0, true);
        let mut t = 0.0;
        while !c.complete() {
            c.advance(1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!(t < 4.5, "{t}");
    }

    #[test]
    fn partial_captions_replace_and_keep_progress() {
        let mut c = Caption::default();
        c.set("Opening the", true, 0.0, true);
        c.advance(0.15);
        let progress = c.shown;
        assert!(progress > 0.0);
        c.set("Opening the coding workspace", true, 0.1, true);
        assert_eq!(c.shown, progress, "continuation keeps the reveal position");
        c.set("Opening the coding workspace now.", false, 0.2, true);
        assert!(!c.partial);
        assert_eq!(c.shown, progress);
        c.shown = c.chars() as f32;
        c.set("Done.", false, 0.3, true);
        assert_eq!(c.shown, 0.0);
        let mut u = Caption::default();
        u.set("  status report  ", false, 0.0, false);
        assert_eq!(u.visible(), "status report");
        assert!(u.complete());
    }

    #[test]
    fn unicode_captions_slice_on_char_boundaries() {
        let mut c = Caption::default();
        c.set("Température → 23 °C · ok", false, 0.0, true);
        for _ in 0..40 {
            c.advance(0.01);
            let _ = c.visible();
        }
        c.shown = 3.0;
        assert_eq!(c.visible(), "Tem");
    }

    #[test]
    fn mode_events_drive_weights_accent_and_core_scale() {
        let mut s = state();
        s.apply(KratosEvent::Mode { mode: AssistantMode::Executing });
        assert_eq!(s.mode, AssistantMode::Executing);
        run(&mut s, 2.0);
        assert!(s.weight(AssistantMode::Executing) > 0.99);
        assert!(s.weight(AssistantMode::Idle) < 0.01);
        assert_eq!(s.accent(), Theme::ion().accent(AssistantMode::Executing));
        s.apply(KratosEvent::Mode { mode: AssistantMode::Listening });
        run(&mut s, 1.0);
        assert!((s.core_scale.value - 1.06).abs() < 0.005, "listening swells the core 6 %");
        s.apply(KratosEvent::Halted { reason: String::new() });
        run(&mut s, 1.0);
        assert!(s.core_scale.value < 0.92);
        s.apply(KratosEvent::Resumed);
        let mut peak = 0.0f32;
        for _ in 0..90 {
            let t = s.now + 1.0 / 60.0;
            s.tick(t, &AudioFrame::SILENT);
            peak = peak.max(s.core_scale.value);
        }
        assert!(peak > 1.0, "resume re-expands with overshoot: {peak}");
    }

    #[test]
    fn halted_and_resumed_round_trip() {
        let mut s = state();
        s.apply(KratosEvent::Halted { reason: "Double Esc".into() });
        assert!(s.halted());
        assert_eq!(s.halted_reason.as_deref(), Some("Double Esc"));
        s.apply(KratosEvent::Resumed);
        assert!(!s.halted());
        assert_eq!(s.mode, AssistantMode::Idle);
        s.sync_gate(SafetyMode::Stopped);
        assert!(s.halted());
        assert_eq!(s.mode, AssistantMode::Halted);
    }

    fn feed_entry(i: usize) -> KratosEvent {
        KratosEvent::Feed {
            entry: FeedEntry {
                kind: FeedKind::Tool,
                title: format!("t{i}"),
                detail: String::new(),
                ok: None,
                elapsed_ms: None,
                at_unix_ms: 0,
            },
        }
    }

    #[test]
    fn feed_is_bounded_newest_first_and_pulses() {
        let mut s = state();
        for i in 0..(FEED_CAP + 10) {
            s.apply(feed_entry(i));
        }
        assert_eq!(s.feed.len(), FEED_CAP);
        assert_eq!(s.feed[0].entry.title, format!("t{}", FEED_CAP + 9));
        assert_eq!(s.event_pulse, 1.0);
        run(&mut s, 3.0);
        assert_eq!(s.event_pulse, 0.0, "the beam pulse decays to rest");
    }

    #[test]
    fn stats_replace_placeholders_and_pulse_on_growth() {
        let mut s = state();
        assert!(s.stats.is_none(), "reminders/timers show a dash until the runtime reports");
        s.info.memories = 10;
        s.apply(KratosEvent::Stats { stats: LiveStats { memories: 10, plugins: 2, reminders: 1, timers: 0, turns: 4 } });
        assert_eq!(s.memory_pulse, 0.0, "no growth, no pulse");
        assert_eq!(s.plugins(), 2);
        s.apply(KratosEvent::Stats { stats: LiveStats { memories: 11, plugins: 2, reminders: 1, timers: 1, turns: 5 } });
        assert_eq!(s.memory_pulse, 1.0);
        assert_eq!(s.memories(), 11);
        assert_eq!(s.stats.map(|x| x.timers), Some(1));
    }

    #[test]
    fn toasts_expire_and_dedupe() {
        let mut s = state();
        s.apply(KratosEvent::Toast { text: "Saved".into(), level: ToastLevel::Success });
        s.apply(KratosEvent::Toast { text: "Saved".into(), level: ToastLevel::Success });
        assert_eq!(s.toasts.len(), 1);
        for i in 0..6 {
            s.push_toast(ToastLevel::Info, format!("n{i}"));
        }
        assert!(s.toasts.iter().filter(|t| !t.leaving).count() <= TOAST_CAP);
        run(&mut s, 12.0);
        assert!(s.toasts.is_empty(), "{:?}", s.toasts.iter().map(|t| &t.text).collect::<Vec<_>>());
    }

    fn pending(id: &str) -> KratosEvent {
        KratosEvent::Confirm {
            pending: Some(ConfirmView { id: id.into(), summary: "Delete 3 files".into(), reason: "destructive".into() }),
        }
    }

    #[test]
    fn holding_for_a_second_confirms_once() {
        let mut s = state();
        s.apply(pending("c1"));
        run(&mut s, 0.5);
        assert!(s.confirm_open.value > 0.9, "the gate opens around the core");
        s.confirm.as_mut().unwrap().hold_mouse = true;
        run(&mut s, 0.5);
        assert!(s.take_effects().is_empty(), "half a second is not enough");
        run(&mut s, 0.6);
        let effects = s.take_effects();
        assert_eq!(effects, vec![Effect::Command(HudCommand::Confirm("c1".into()))]);
        run(&mut s, 2.0);
        assert!(s.take_effects().is_empty(), "confirm is sent exactly once");
        assert!(s.confirm.is_none(), "the gate fades after authorizing");
        assert!(s.confirm_open.value < 0.05);
    }

    #[test]
    fn releasing_early_decays_and_cancel_sends_the_id() {
        let mut s = state();
        s.apply(pending("c2"));
        s.confirm.as_mut().unwrap().hold_key = true;
        run(&mut s, 0.6);
        let held = s.confirm.as_ref().unwrap().hold;
        assert!(held > 0.5 && held < 1.0);
        s.confirm.as_mut().unwrap().hold_key = false;
        run(&mut s, 0.5);
        assert_eq!(s.confirm.as_ref().unwrap().hold, 0.0);
        assert!(s.take_effects().is_empty());
        assert!(s.cancel_confirm());
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::Cancel(Some("c2".into())))]);
        assert!(!s.cancel_confirm(), "already closing");
        run(&mut s, 1.5);
        assert!(s.confirm.is_none());
    }

    #[test]
    fn the_orb_authorizes_only_the_exact_armed_pending_id() {
        let mut s = state();
        s.apply(pending("c3"));
        assert!(!s.authorize_confirm("c3"), "not armed yet: a hold before ARM_SECS does nothing");
        run(&mut s, ARM_SECS + 0.1);
        assert!(!s.authorize_confirm("c2"), "another id is never approved");
        assert!(!s.deny_confirm("c2"), "nor denied");
        assert!(s.take_effects().is_empty());
        assert!(s.authorize_confirm("c3"));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::Confirm("c3".into()))]);
        assert!(!s.confirm_pending(), "the card shows AUTHORIZED, nothing is pending");
        assert!(!s.authorize_confirm("c3"), "exactly once");
        assert!(!s.deny_confirm("c3"), "an authorized card cannot be denied");
        run(&mut s, 2.0);
        assert!(s.take_effects().is_empty(), "the card's own hold does not send a second confirm");
        assert!(s.confirm.is_none());
        assert!(!s.authorize_confirm("c3"), "a withdrawn card cannot be approved");
    }

    #[test]
    fn the_orb_denies_the_exact_pending_id() {
        let mut s = state();
        s.apply(pending("c4"));
        assert!(s.deny_confirm("c4"));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::Cancel(Some("c4".into())))]);
        assert!(!s.authorize_confirm("c4"), "a denied card cannot be approved");
    }

    #[test]
    fn cards_expire_after_the_ttl() {
        let mut s = state();
        s.prefs.confirm_ttl = 2.0;
        s.apply(pending("c3"));
        run(&mut s, 2.2);
        let card = s.confirm.as_ref().unwrap();
        assert!(card.expired && !card.actionable());
        s.confirm.as_mut().unwrap().hold_mouse = true;
        run(&mut s, 1.2);
        assert!(s.take_effects().is_empty(), "an expired gate can never confirm");
        run(&mut s, 2.0);
        assert!(s.confirm.is_none());
    }

    #[test]
    fn runtime_can_close_the_card() {
        let mut s = state();
        s.apply(pending("c4"));
        s.apply(KratosEvent::Confirm { pending: None });
        run(&mut s, 1.5);
        assert!(s.confirm.is_none());
    }

    #[test]
    fn telemetry_builds_history_and_snaps_first_sample() {
        let mut s = state();
        assert!(!s.telemetry.received, "telemetry shows a dash before the first sample");
        let snap = SystemSnapshot {
            cpu_percent: 40.0,
            memory_used_mb: 8_000,
            memory_total_mb: 16_000,
            download_kbps: 512.0,
            upload_kbps: 64.0,
            cpu_cores: vec![10.0, 90.0],
            disk_used_gb: 100.0,
            disk_total_gb: 400.0,
            ..Default::default()
        };
        s.apply(KratosEvent::Telemetry { snapshot: snap.clone() });
        assert!((s.telemetry.cpu.value - 0.4).abs() < 1e-6);
        assert_eq!(s.telemetry.cores.len(), 2);
        assert!((s.telemetry.mem.value - 0.5).abs() < 1e-6);
        assert!((s.telemetry.disk.value - 0.25).abs() < 1e-6);
        for _ in 0..(HISTORY_LEN + 5) {
            s.apply(KratosEvent::Telemetry { snapshot: snap.clone() });
        }
        assert_eq!(s.telemetry.cpu_hist.len(), HISTORY_LEN);
        assert!((s.telemetry.net_fraction() - 1.0).abs() < 1e-6);
        // the next sample glides instead of jumping
        s.apply(KratosEvent::Telemetry { snapshot: SystemSnapshot { cpu_percent: 80.0, ..snap } });
        s.tick(s.now + 0.1, &AudioFrame::SILENT);
        let v = s.telemetry.cpu.value;
        assert!(v > 0.4 && v < 0.8, "interpolated between samples: {v}");
    }

    #[test]
    fn history_ring_orders_oldest_first() {
        let mut h = History::default();
        assert!(h.is_empty());
        for i in 0..(HISTORY_LEN + 3) {
            h.push(i as f32);
        }
        assert_eq!(h.len(), HISTORY_LEN);
        assert_eq!(h.get(0), 3.0);
        assert_eq!(h.get(HISTORY_LEN - 1), (HISTORY_LEN + 2) as f32);
        assert!((1..HISTORY_LEN).all(|i| h.get(i) > h.get(i - 1)), "oldest first");
        assert_eq!(h.get(HISTORY_LEN), 0.0, "out of range reads 0");
        h.push(f32::NAN);
        assert_eq!(h.get(HISTORY_LEN - 1), 0.0, "non-finite samples are stored as 0");
    }

    #[test]
    fn events_fire_their_transitions() {
        let mut s = state();
        s.tick(1.0, &AudioFrame::SILENT);
        assert!(s.shock().is_none() && s.wing_glitch(1).is_none());
        s.apply(feed_entry(1));
        assert_eq!(s.wing_glitch(1), Some(0.0), "a feed event glitches the right wing");
        assert!(s.wing_glitch(0).is_none());
        s.apply(KratosEvent::Caption { who: Speaker::User, text: "open spot".into(), partial: true });
        assert!(s.shock().is_none(), "partial speech is not a directive yet");
        s.apply(KratosEvent::Caption { who: Speaker::User, text: "open spotify".into(), partial: false });
        assert_eq!(s.shock(), Some(0.0), "a completed spoken directive sends a shockwave");
        s.apply(KratosEvent::Caption { who: Speaker::Kratos, text: "Opening Spotify.".into(), partial: false });
        assert_eq!(s.caption_flicker(), Some(0.0));
        s.apply(KratosEvent::Context { context: ActiveContext { app: "Spotify".into(), ..Default::default() } });
        assert!(s.wing_glitch(0).is_some(), "an app switch glitches the left wing");
        run(&mut s, 1.5);
        assert!(s.shock().is_none() && s.wing_glitch(0).is_none() && s.wing_glitch(1).is_none() && s.caption_flicker().is_none());
        let mut still = HudState::new(HudInfo::default(), Theme::ion(), false, AssistantMode::Idle);
        still.trigger_shockwave();
        assert!(still.shock().is_none(), "reduced motion: no shockwave");
    }

    #[test]
    fn callouts_reveal_one_after_another_once_telemetry_arrives() {
        let mut s = state();
        run(&mut s, 0.5);
        assert_eq!(s.callout_reveal(0), 0.0, "nothing to reveal before live data");
        s.apply(KratosEvent::Telemetry { snapshot: SystemSnapshot { cpu_percent: 10.0, ..Default::default() } });
        run(&mut s, 0.2);
        assert!(s.callout_reveal(0) > s.callout_reveal(3), "staggered");
        run(&mut s, 2.0);
        assert_eq!(s.callout_reveal(6), 1.0);
    }

    #[test]
    fn the_vault_boots_sealed_and_unlocks_once() {
        let mut s = state();
        s.configure(Prefs { lock_on_start: true, ..Prefs::default() });
        assert!(s.sealed);
        assert_eq!(s.seal(), 1.0);
        let idle = Theme::ion().accent(AssistantMode::Idle).0;
        let (cold, _) = cold_palette();
        let near = |a: Rgb, b: Rgb| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3);
        assert!(near(s.accent().0, cold), "the sealed vault is electric blue whatever the theme");
        assert!(!near(cold, idle));
        run(&mut s, 1.0);
        s.apply(KratosEvent::Summon);
        assert!(!s.sealed && s.unlock_flash() == 1.0 && s.shock() == Some(0.0));
        assert_eq!(s.take_effects(), vec![Effect::Summon]);
        assert!(s.wing_glitch(0).is_some() && s.wing_glitch(1).is_some(), "the wings scan in");
        run(&mut s, 0.6);
        let mid = s.seal();
        assert!(mid > 0.05 && mid < 0.95, "the unlock is a sequence, not a cut: {mid}");
        run(&mut s, 1.0);
        assert_eq!(s.seal(), 0.0);
        assert_eq!(s.unlock_flash(), 0.0);
        s.apply(KratosEvent::Lock { locked: true });
        assert!(s.sealed);
        run(&mut s, 1.0);
        assert_eq!(s.seal(), 1.0);
        s.apply(KratosEvent::Lock { locked: false });
        assert!(!s.sealed);
        let mut halted = state();
        halted.configure(Prefs { lock_on_start: true, ..Prefs::default() });
        halted.apply(KratosEvent::Halted { reason: String::new() });
        run(&mut halted, 1.0);
        let alert = halted.theme.alert();
        let got = halted.accent().0;
        assert!((0..3).all(|i| (got[i] - alert[i]).abs() < 1e-2), "a hard stop is never disguised as the vault: {got:?}");
    }

    #[test]
    fn directives_wake_the_vault_and_idle_reseals_it() {
        let mut s = state();
        s.configure(Prefs { lock_on_start: true, relock_after_secs: 5, ..Prefs::default() });
        s.apply(KratosEvent::Caption { who: Speaker::User, text: "unlock".into(), partial: false });
        assert!(!s.sealed, "a spoken directive unlocks");
        run(&mut s, 4.0);
        assert!(!s.sealed);
        run(&mut s, 1.5);
        assert!(s.sealed, "re-sealed after relock_after_secs of quiet");
        let mut never = state();
        never.configure(Prefs { lock_on_start: false, relock_after_secs: 0, ..Prefs::default() });
        assert!(!never.sealed);
        run(&mut never, 30.0);
        assert!(!never.sealed, "relock_after_secs = 0 never re-seals");
    }

    #[test]
    fn kinetic_words_pop_in_staggered_then_collapse() {
        let mut k = Kinetic::default();
        k.update("open", true, 1.0);
        k.update("open the quarterly", true, 1.02);
        assert_eq!(k.words.len(), 3);
        assert_eq!(k.words[0].1, 1.0, "words already shown keep their timing");
        assert!((k.words[1].1 - 1.075).abs() < 1e-6 && (k.words[2].1 - 1.15).abs() < 1e-6, "{:?}", k.words);
        assert!(k.collapse(5.0).is_none(), "partial speech never collapses");
        k.update("open the quarterly report", false, 1.3);
        assert_eq!(k.words.len(), 4);
        let final_at = k.final_at.expect("final");
        assert!(k.collapse(final_at + 1.0).is_none(), "held big for a moment");
        assert!(k.collapse(final_at + f64::from(KINETIC_HOLD_SECS) + 0.1).is_some_and(|c| c > 0.0 && c < 1.0));
        assert!(!k.active(final_at + 3.0), "folded into the user line");
        k.update("status report", false, 9.0);
        assert_eq!(k.words.len(), 2, "a new utterance starts over");
        assert_eq!(k.words[0].0, "status");
    }

    #[test]
    fn idle_hud_stops_animating() {
        let mut s = state();
        assert!(s.animating(), "boot sequence animates");
        run(&mut s, 6.0);
        assert!(!s.animating(), "a settled idle HUD drops to the idle frame rate");
        s.apply(KratosEvent::Mode { mode: AssistantMode::Thinking });
        assert!(s.animating());
        let mut still = HudState::new(HudInfo::default(), Theme::ion(), false, AssistantMode::Thinking);
        still.tick(0.1, &AudioFrame::SILENT);
        assert!(!still.animating(), "reduced motion: no continuous animation");
        assert_eq!(still.spin, 0.0);
    }

    #[test]
    fn a_due_reminder_shows_its_words_without_taking_the_keyboard() {
        let mut s = state();
        s.focused = false;
        s.apply(KratosEvent::Attention { text: "Reminder: call the bank.".into() });
        assert_eq!(s.take_effects(), vec![Effect::Attention], "no Summon: that one takes the focus");
        assert!(!s.focused);
        assert_eq!(s.captions.kratos.text, "Reminder: call the bank.");
        assert_eq!(s.notices, ["Reminder: call the bank."], "the orb keeps it until it was seen");
        s.focused = true;
        s.apply(KratosEvent::Attention { text: "Your tea timer is complete.".into() });
        assert_eq!(s.notices.len(), 1, "the HUD in front shows it already");
    }

    #[test]
    fn a_session_with_live_telemetry_idles_at_the_idle_rate() {
        for locked in [false, true] {
            let mut s = state();
            s.configure(Prefs { lock_on_start: locked, relock_after_secs: 0, ..Prefs::default() });
            run(&mut s, 8.0);
            assert_eq!(s.sealed, locked);
            for sample in 0..60 {
                let snapshot = SystemSnapshot {
                    cpu_percent: if sample % 2 == 0 { 4.0 } else { 37.0 },
                    uptime_secs: sample,
                    process_count: 200 + sample as usize % 5,
                    ..Default::default()
                };
                s.apply(KratosEvent::Telemetry { snapshot });
                for _ in 0..30 {
                    s.tick(s.now + 1.0 / 60.0, &AudioFrame::SILENT);
                    // the first sample unfolds the callouts once
                    assert!(sample < 6 || !s.needs_full_rate(), "locked={locked}, sample {sample}");
                }
            }
            assert!(s.animating(), "the samples still show");
            s.apply(KratosEvent::Mode { mode: AssistantMode::Thinking });
            assert!(s.needs_full_rate(), "work is drawn at full rate");
        }
    }

    #[test]
    fn summon_becomes_an_effect_and_focus_extrapolates() {
        let mut s = state();
        s.apply(KratosEvent::Summon);
        assert_eq!(s.take_effects(), vec![Effect::Summon]);
        s.apply(KratosEvent::Context { context: ActiveContext { app: "Code".into(), focus_secs: 100, ..Default::default() } });
        run(&mut s, 3.0);
        assert!(s.focus_secs() >= 102);
    }

    #[test]
    fn data_columns_carry_live_counters_and_event_ids() {
        let mut s = state();
        assert!(s.data_cols[0].is_empty() && s.data_cols[1].is_empty());
        let snap =
            SystemSnapshot { cpu_percent: 12.5, uptime_secs: 0x1_2345, memory_used_mb: 4096, process_count: 210, ..Default::default() };
        s.apply(KratosEvent::Telemetry { snapshot: snap });
        assert_eq!(s.events_seen, 1);
        assert_eq!(s.data_cols[0].len(), 6);
        // oldest of the sample first: uptime (low 16 bits), then CPU ×100, memory, processes
        assert_eq!(s.data_cols[0].newest(5), Some(0x2345));
        assert_eq!(s.data_cols[0].newest(4), Some(1250));
        assert_eq!(s.data_cols[0].newest(3), Some(4096));
        assert_eq!(s.data_cols[0].newest(2), Some(210));
        assert_eq!(s.data_cols[1].newest(0), Some((1 << 4) | 0x5));
        s.apply(KratosEvent::Brain { label: "ollama".into() });
        assert_eq!(s.data_cols[1].newest(0), Some((2 << 4) | 0x9));
        assert!(s.data_cols[0].lag > 0.0 && s.animating());
        run(&mut s, 2.0);
        assert_eq!(s.data_cols[0].lag, 0.0);
        for i in 0..100u16 {
            s.data_cols[1].push(i);
        }
        assert_eq!(s.data_cols[1].len(), DATA_COL_LEN);
        assert_eq!(s.data_cols[1].newest(0), Some(99));
        assert_eq!(s.data_cols[1].newest(DATA_COL_LEN), None);
    }

    #[test]
    fn pointer_trail_follows_and_snaps_on_entry() {
        let mut s = state();
        s.set_pointer(Some([100.0, 200.0]), [1600.0, 900.0]);
        assert_eq!(s.pointer_trail[0].value, 100.0);
        s.set_pointer(Some([300.0, 200.0]), [1600.0, 900.0]);
        run(&mut s, 0.03);
        let x = s.pointer_trail[0].value;
        assert!(x > 100.0 && x < 300.0, "trails behind the pointer: {x}");
        run(&mut s, 2.0);
        assert!((s.pointer_trail[0].value - 300.0).abs() < 0.5);
        s.set_pointer(None, [1600.0, 900.0]);
        assert!(s.pointer.is_none());
        run(&mut s, 1.0);
        assert!(s.pointer_vis.value < 0.01);
    }

    #[test]
    fn context_switches_arm_the_target_lock() {
        let mut s = state();
        s.apply(KratosEvent::Context { context: ActiveContext { app: "Code".into(), title: "a".into(), ..Default::default() } });
        let first = s.context_switched_at;
        assert!(first.is_some());
        run(&mut s, 1.0);
        s.apply(KratosEvent::Context {
            context: ActiveContext { app: "Code".into(), title: "a".into(), focus_secs: 9, ..Default::default() },
        });
        assert_eq!(s.context_switched_at, first, "the same window does not re-snap");
        s.apply(KratosEvent::Context { context: ActiveContext { app: "Code".into(), title: "b".into(), ..Default::default() } });
        assert!(s.context_switched_at > first);
    }
}

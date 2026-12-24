//! The KRATOS orb: an energetic particle core that lives in two places.
//!
//! * [`OrbRenderer`] draws the orb into any colour target — the HUD's arc core
//!   uses it as its heart, so the overlay and the HUD are the same visual.
//! * [`OrbOverlay`] is the always-on-top overlay window: a desktop-pet-sized
//!   orb (≈120 px window) on a fully transparent background, parked in a
//!   corner of the work area, with a one-line "caveman" caption of the latest
//!   reply (or what you are saying) fading under it. Drag it anywhere
//!   (remembered). Click (or right-click) it and the orb contracts while a
//!   holographic radial menu blooms out of it: Liquid-Glass arc petals on two
//!   rings (Listen / Open HUD / Settings, Colour / Hide / hold-to-Quit) over
//!   tick marks and telemetry hairlines, the mode and clock curved along the
//!   inner ring. Click the orb again, click outside or press Esc and it folds
//!   back. Double-click talks.
//!
//! The look follows the owner's references: a sealed electric-blue vault with
//! a quadrant cross that unlocks into molten fire, a turbulent dust sphere at
//! idle, a folding spectrum-driven membrane while listening / speaking, a
//! glassy plasma sphere with flame ribbons while thinking, ember bursts +
//! shockwaves + flare spikes on every action, collapse + jitter when halted.
//!
//! Submodules: `render` (GPU orb), `stage` (overlay HDR/bloom/present chain),
//! `overlay` (window + interaction), `panel` (radial menu geometry, bloom
//! choreography, caption), `paint` (glyphs, curved text, caption text),
//! `gesture`, `confirm` (hold-to-confirm a pending action on the orb), `store`
//! (orb.json and placement math).

mod confirm;
mod gesture;
mod overlay;
pub(crate) mod paint;
mod panel;
mod pill;
mod pill_view;
pub(crate) mod render;
mod stage;
mod store;

#[cfg(test)]
mod bench_gpu;
#[cfg(test)]
mod gallery;
#[cfg(test)]
mod showcase;
#[cfg(test)]
mod sim;

pub use confirm::OrbPending;
#[cfg(target_os = "windows")]
pub use overlay::window_icons;
pub use overlay::OrbOverlay;
#[cfg(target_os = "windows")]
pub use overlay::ORB_WINDOW_CLASS;
#[allow(unused_imports)] // contract: the wings layer fills these in
pub use pill::{PillInfo, PillState};
// the wake sequence (hud::wakefx) opens its windows the same way the orb does
#[cfg(target_os = "windows")]
pub(crate) use overlay::composition_device;
pub(crate) use overlay::{native_handle, OrbGpu, Presenter};
pub use render::{OrbExtras, OrbRenderer};
pub(crate) use stage::OutputMode;

use kratos_core::KratosConfig;
use std::path::PathBuf;

/// Spectrum bands in [`OrbInput::spectrum`] (matches `kratos_core::SPECTRUM_BINS`).
pub const ORB_SPECTRUM_BINS: usize = 48;

/// Default collapsed window side (logical px): a desktop-pet-sized orb.
pub const DEFAULT_SIZE: u32 = 120;
/// The `[orb] size` default of earlier releases; read as [`DEFAULT_SIZE`].
pub const LEGACY_DEFAULT_SIZE: u32 = 176;

/// Default orb colour (`#FF3B1F`, red-orange fire) when the config colour is unreadable.
pub const DEFAULT_COLOR: [f32; 3] = [1.0, 0.231, 0.122];

/// Everything that drives the orb's motion for one frame. Filled by the HUD
/// from its state every frame; all values are clamped and NaN-safe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbInput {
    /// Spring-blended weights: idle, listening, thinking, executing, halted, speaking (0..1).
    pub mode_weights: [f32; 6],
    /// Microphone level 0..1.
    pub input_level: f32,
    /// Speech-output level 0..1.
    pub output_level: f32,
    /// Active spectrum, 48 log bands 0..1 (mic while listening, voice while speaking).
    pub spectrum: [f32; ORB_SPECTRUM_BINS],
    /// 1 on every new action (feed event), decaying to 0: ember burst, shockwave, flare spike.
    pub event_pulse: f32,
    /// Pending-confirmation / alarm weight 0..1: shows the pulsing hold ring.
    pub alert: f32,
    /// Hold-to-confirm progress 0..1 (fills the hold ring).
    pub confirm_progress: f32,
    /// Seconds since start (may wrap hourly).
    pub time: f32,
    /// Frame time in seconds.
    pub dt: f32,
    /// Calm everything down (accessibility / `general.animations = false`).
    pub reduced_motion: bool,
    /// Vault lock: 1 = sealed (electric-blue plasma), 0 = unlocked (molten).
    /// Changes animate at a fixed pace (unlock 1.8 s with seam flash, quadrant
    /// split, electric → fire sweep and burst; seal 0.7 s).
    pub lock: f32,
}

impl OrbInput {
    pub const IDLE: usize = 0;
    pub const LISTENING: usize = 1;
    pub const THINKING: usize = 2;
    pub const EXECUTING: usize = 3;
    pub const HALTED: usize = 4;
    pub const SPEAKING: usize = 5;
}

impl Default for OrbInput {
    fn default() -> Self {
        Self {
            mode_weights: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            input_level: 0.0,
            output_level: 0.0,
            spectrum: [0.0; ORB_SPECTRUM_BINS],
            event_pulse: 0.0,
            alert: 0.0,
            confirm_progress: 0.0,
            time: 0.0,
            dt: 0.0,
            reduced_motion: false,
            lock: 0.0,
        }
    }
}

/// Live text for the glass panel, pushed by the HUD with
/// [`OrbOverlay::set_panel_info`] (kept out of [`OrbInput`] so that stays
/// `Copy`). The panel reads the clock and the mode itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrbPanelInfo {
    /// Last KRATOS caption line.
    pub caption: Option<String>,
    /// Secondary status (voice route, last action, pending confirmation…).
    pub status: Option<String>,
    /// What the user is saying right now (live partial), shown under the orb while listening.
    pub user: Option<String>,
    /// Something KRATOS said by itself that the owner has not seen yet: stays until read.
    pub notice: Option<String>,
    /// The confirmation waiting for the local user (hold the orb to approve it).
    pub pending: Option<OrbPending>,
}

/// What the user asked the orb for.
#[derive(Clone, Debug, PartialEq)]
pub enum OrbAction {
    /// Panel "Open HUD": open / focus the HUD.
    OpenHud,
    /// Double click, middle click or panel "Listen": start listening.
    Listen,
    /// Menu "Settings": open the HUD's SETTINGS panel.
    OpenSettings,
    /// Panel "Hide": hide the orb.
    Hide,
    /// Panel "Quit": quit KRATOS.
    Quit,
    /// A colour was picked on the panel (sRGB 0..1); already applied to the
    /// orb, its cursors and orb.json — re-tint the HUD heart with it.
    ColorChanged([f32; 3]),
    /// A full physical hold on the orb: approve exactly this pending id.
    ApproveConfirm(String),
    /// Right-click, Esc or a flick on the orb: deny exactly this pending id.
    DenyConfirm(String),
    /// An injected (`SendInput`) press tried to hold the orb: refused.
    ConfirmRefused,
}

/// Orb settings resolved from `[orb]` in kratos.toml.
#[derive(Clone, Debug, PartialEq)]
pub struct OrbSettings {
    /// `auto` | `always` | `never` (visibility policy, applied by the HUD).
    pub show: String,
    /// Colour from kratos.toml (sRGB 0..1); a panel pick saved in orb.json wins
    /// until kratos.toml changes.
    pub color: [f32; 3],
    /// Collapsed window side in logical pixels (the orb is ≈ 0.73 of it).
    pub size: u32,
    /// Particle count (500..=60000).
    pub particles: u32,
    /// `bottom-right` | `bottom-left` | `top-right` | `top-left`.
    pub corner: String,
    /// Apply the KRATOS cursor theme system-wide while the orb exists.
    pub system_cursor: bool,
    /// Where orb.json lives.
    pub data_dir: PathBuf,
}

impl OrbSettings {
    pub fn from_config(cfg: &KratosConfig) -> Self {
        let orb = &cfg.orb;
        Self {
            show: orb.show.trim().to_ascii_lowercase(),
            color: kratos_core::config::parse_hex_color(&orb.color).unwrap_or(DEFAULT_COLOR),
            size: if orb.size == LEGACY_DEFAULT_SIZE { DEFAULT_SIZE } else { orb.size.clamp(64, 512) },
            particles: orb.particles.clamp(render::MIN_PARTICLES, render::MAX_PARTICLES),
            corner: orb.corner.trim().to_ascii_lowercase(),
            system_cursor: orb.system_cursor,
            data_dir: kratos_core::config::user_data_dir(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_come_from_the_config() {
        let mut cfg = KratosConfig::default();
        let s = OrbSettings::from_config(&cfg);
        assert_eq!(s.show, "auto");
        assert_eq!(s.color, kratos_core::config::parse_hex_color(&cfg.orb.color).unwrap());
        assert_eq!((s.size, s.particles), (DEFAULT_SIZE, 12_000), "the old 176 default reads as the compact orb");
        assert_eq!(s.corner, "bottom-right");
        assert!(!s.system_cursor, "Windows' pointer is the owner's until they ask");
        assert!(s.data_dir.ends_with("Kratos") || s.data_dir.ends_with("kratos"));
        cfg.orb.color = "nonsense".into();
        cfg.orb.particles = 10;
        cfg.orb.size = 4096;
        cfg.orb.corner = " Top-Left ".into();
        let s = OrbSettings::from_config(&cfg);
        assert_eq!(s.color, DEFAULT_COLOR);
        assert_eq!((s.size, s.particles), (512, 500));
        cfg.orb.size = 150;
        assert_eq!(OrbSettings::from_config(&cfg).size, 150, "an explicit size is honoured");
        assert_eq!(s.corner, "top-left");
    }

    #[test]
    fn default_input_is_an_idle_unlocked_orb() {
        let i = OrbInput::default();
        assert_eq!(i.mode_weights[OrbInput::IDLE], 1.0);
        assert_eq!(i.lock, 0.0);
        assert_eq!(i.spectrum.len(), kratos_core::SPECTRUM_BINS);
        assert_eq!(OrbInput::SPEAKING, 5);
    }
}

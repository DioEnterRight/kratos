//! Test-only fixtures shared by the GPU bench and the HUD galleries: a
//! simulated assistant (mode springs, voice envelope, spectrum, telemetry)
//! that builds the same [`FrameData`] the layout side builds. Nothing here is
//! compiled into the product: the product only ever draws live data.

use super::OrbInput;
use crate::hud::frame::{
    glass_kind, pack_corners, wing_corners, wing_fx_matrix, CoreParams, GlassShape, Hinge, OrbitTasks, WingCamera, WingFx,
};
use crate::hud::gpu::FrameData;
use crate::hud::theme::Theme;

pub const DT: f32 = 1.0 / 60.0;
pub const RED: [f32; 3] = [1.0, 0.231, 0.122];

/// Mode names in [`OrbInput`] weight order.
pub const MODES: [&str; 6] = ["idle", "listening", "thinking", "executing", "halted", "speaking"];

/// Voice-like spectrum at `level` (0..1).
pub fn spectrum(level: f32, wobble: f32) -> [f32; 48] {
    let mut s = [0.0f32; 48];
    for (i, v) in s.iter_mut().enumerate() {
        let x = i as f32;
        let bumps = 0.9 * (-((x - 5.0 - 2.0 * wobble.sin()) / 4.5).powi(2)).exp()
            + 0.65 * (-((x - 16.0 + 3.0 * (wobble * 0.7).sin()) / 4.0).powi(2)).exp()
            + 0.4 * (-((x - 29.0) / 6.0).powi(2)).exp();
        let grain = ((x * 12.9898 + wobble * 3.0).sin() * 43758.547).fract().abs() * 0.14;
        *v = ((bumps + grain) * level).clamp(0.0, 1.0);
    }
    s
}

/// A syllable-like envelope, so travelling pressure waves have something to show.
pub fn syllables(t: f32) -> f32 {
    let a = (t * 9.3).sin() * 0.5 + 0.5;
    let b = (t * 2.7 + 1.1).sin() * 0.5 + 0.5;
    (0.12 + 0.88 * a.powf(1.6) * (0.35 + 0.65 * b)).clamp(0.0, 1.0)
}

/// The simulated assistant: mode weights follow a critically damped spring like
/// `HudState`'s, so galleries show the real morph between two modes.
#[derive(Clone)]
pub struct Sim {
    pub t: f32,
    pub mode: usize,
    pub weights: [f32; 6],
    vel: [f32; 6],
    pub reduced: bool,
    pub color: [f32; 3],
    pub tasks: OrbitTasks,
}

impl Sim {
    pub fn new(mode: usize) -> Self {
        let mut weights = [0.0; 6];
        weights[mode] = 1.0;
        Self { t: 10.0, mode, weights, vel: [0.0; 6], reduced: false, color: RED, tasks: OrbitTasks::EMPTY }
    }

    pub fn step(&mut self) {
        self.t += DT;
        let omega = 16.0f32;
        for i in 0..6 {
            let target = if i == self.mode { 1.0 } else { 0.0 };
            let accel = omega * omega * (target - self.weights[i]) - 2.0 * omega * self.vel[i];
            self.vel[i] += accel * DT;
            self.weights[i] += self.vel[i] * DT;
        }
    }

    pub fn levels(&self) -> (f32, f32) {
        let env = syllables(self.t);
        (env * self.weights[OrbInput::LISTENING].clamp(0.0, 1.0), env * self.weights[OrbInput::SPEAKING].clamp(0.0, 1.0))
    }

    pub fn orb_input(&self) -> OrbInput {
        let (input, output) = self.levels();
        let w = self.weights.map(|w| w.clamp(0.0, 1.0));
        let voice = input.max(output);
        OrbInput {
            mode_weights: w,
            input_level: input,
            output_level: output,
            spectrum: if voice > 0.0 { spectrum(voice.min(1.0), self.t * 3.0) } else { [0.0; 48] },
            time: self.t,
            dt: DT,
            reduced_motion: self.reduced,
            ..OrbInput::default()
        }
    }

    /// A full HUD frame at `w`×`h`: core, heart, both wings, the command capsule.
    pub fn frame(&self, w: u32, h: u32) -> FrameData {
        let mut f = FrameData::new();
        f.tasks = self.tasks;
        let k = (w as f32 / 1600.0).min(h as f32 / 900.0);
        let (cx, cy, r) = (w as f32 * 0.5, h as f32 * 0.44, 230.0 * k);
        let res = [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32];
        let input = self.orb_input();
        let m = input.mode_weights;
        // the product's own palette for this orb colour
        let theme = Theme::from_orb(self.color);
        let (a, b) = theme.blend(&m);
        let alert = theme.alert();
        f.core = CoreParams {
            res,
            time: [self.t, DT, (self.t * 60.0) as u32 as f32, 0.0],
            center: [cx, cy, r, k.max(0.75)],
            parallax: [0.0, 0.0, 14.0 * k, 1.05],
            mode_a: [m[0], m[1], m[2], m[3]],
            mode_b: [m[4], m[5], 0.0, 0.0],
            audio: [input.input_level, input.output_level, 1.0, input.input_level.max(input.output_level)],
            telem: [0.37, 0.58, 0.82, 0.27],
            color_a: [a[0], a[1], a[2], 1.0],
            color_b: [b[0], b[1], b[2], 1.0],
            color_alert: [alert[0], alert[1], alert[2], m[4]],
            backdrop: [0.0058, 0.0062, 0.0078, 0.5],
            misc: [12.0, 0.0, 0.0, if self.reduced { 1.0 } else { 0.0 }],
            ..CoreParams::default()
        };
        CoreParams::pack(&mut f.core.spectrum, &input.spectrum);
        let cores: Vec<f32> = (0..12).map(|i| ((i as f32 * 1.7 + self.t * 0.2).sin() * 0.5 + 0.5).powf(1.6) * 0.9 + 0.06).collect();
        CoreParams::pack(&mut f.core.cores, &cores);
        f.heart.center = [cx, cy];
        f.heart.radius = 0.36 * r;
        f.heart.color = self.color;
        f.heart.input = input;
        let cam = WingCamera { view_center: [w as f32 * 0.5, h as f32 * 0.5], focal: 1.25 * h as f32 };
        let left = [0.03 * w as f32, 0.15 * h as f32, 0.24 * w as f32, 0.68 * h as f32];
        let right = [w as f32 - left[0] - left[2], left[1], left[2], left[3]];
        let wing = |rect, hinge| {
            let corners = wing_corners(rect, hinge, 0.33, 0.05, &cam);
            WingFx {
                inv_h: wing_fx_matrix(corners),
                corners: pack_corners(corners),
                look: [0.95, 0.0, 36.0, 1.6],
                tint: [a[0], a[1], a[2], 0.06],
            }
        };
        f.fx.res = res;
        f.fx.time = [self.t, DT, (self.t * 60.0) as u32 as f32, 0.0];
        f.fx.look = [1.0, 0.55, 0.3, 1.2];
        f.fx.accent = [a[0], a[1], a[2], 1.0];
        f.fx.counts = [1.0, 2.0, if self.reduced { 1.0 } else { 0.0 }, 0.0];
        f.fx.wings = [wing(left, Hinge::Right), wing(right, Hinge::Left)];
        f.fx.glass[0] = GlassShape {
            rect: [cx - 300.0 * k, h as f32 - 88.0 * k, 600.0 * k, 56.0 * k],
            shape: [glass_kind::CAPSULE, 28.0 * k, 12.0 * k, 0.6],
            tint: [0.02, 0.02, 0.02, 0.3],
            rim: [1.4, 0.9, -2.2, 1.8],
        };
        f
    }
}

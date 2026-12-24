//! [`OrbRenderer`]: draws the particle orb (`shaders/orb.wgsl`) into any
//! colour target at any centre and radius — the overlay window's HDR stage and
//! the HUD scene texture use the very same renderer.
//!
//! The CPU side is tiny: it integrates a few wrapped clocks (so speed changes
//! never make particles jump), animates the vault lock, derives the colour
//! ramps and the orb rotation, and uploads one 576-byte uniform block. All the
//! particles are computed statelessly on the GPU.

use super::{OrbInput, ORB_SPECTRUM_BINS};
use bytemuck::{Pod, Zeroable};
use std::f64::consts::TAU;

pub const ORB_WGSL: &str = include_str!("../shaders/orb.wgsl");
pub const MIN_PARTICLES: u32 = 500;
pub const MAX_PARTICLES: u32 = 60_000;
pub const DEFAULT_PARTICLES: u32 = 12_000;

/// Seconds the vault takes to unlock (sealed → molten) and to seal again.
pub const UNLOCK_SECS: f32 = 1.8;
pub const SEAL_SECS: f32 = 0.7;

/// Uniform block of `orb.wgsl` (field-for-field mirror of `struct Orb`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct OrbUniforms {
    pub res: [f32; 4],
    pub geo: [f32; 4],
    pub f_deep: [f32; 4],
    pub f_base: [f32; 4],
    pub f_hot: [f32; 4],
    pub f_white: [f32; 4],
    pub e_deep: [f32; 4],
    pub e_base: [f32; 4],
    pub e_hot: [f32; 4],
    pub e_white: [f32; 4],
    pub alert: [f32; 4],
    pub clock: [f32; 4],
    pub clock2: [f32; 4],
    pub mode_a: [f32; 4],
    pub mode_b: [f32; 4],
    pub audio: [f32; 4],
    pub pointer: [f32; 4],
    pub extra: [f32; 4],
    pub look: [f32; 4],
    pub vault: [f32; 4],
    pub vault2: [f32; 4],
    pub rot: [[f32; 4]; 3],
    pub spectrum: [[f32; 4]; ORB_SPECTRUM_BINS / 4],
}

/// Per-host extras on top of [`OrbInput`]: pointer interaction, entrance,
/// legibility backing and which ornaments to draw. The defaults suit an orb
/// embedded in another scene (the HUD heart); the overlay sets its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbExtras {
    /// Cursor direction from the orb centre, -1..1 (screen, +y down).
    pub lean: [f32; 2],
    /// Hover amount 0..1 (particles lean, the rim brightens toward the cursor).
    pub hover: f32,
    /// Press pulse 0..1 (squeeze + rim flash).
    pub press: f32,
    /// Window velocity in orb radii per second (screen, +y down): particles trail behind.
    pub trail: [f32; 2],
    /// Entrance 0 → 1: a scattered cloud converges into the sphere.
    pub appear: f32,
    /// Dark backing alpha behind the orb (legibility over light desktops).
    pub backing: f32,
    /// Halo half-extent in orb radii (the overlay passes its window radius / orb radius).
    pub extent: f32,
    /// Hold-to-confirm ring and halted alarm ring (0 where the host draws its own).
    pub ornaments: f32,
    /// Anamorphic flare gain.
    pub flare: f32,
}

impl Default for OrbExtras {
    fn default() -> Self {
        Self { lean: [0.0; 2], hover: 0.0, press: 0.0, trail: [0.0; 2], appear: 1.0, backing: 0.0, extent: 2.4, ornaments: 1.0, flare: 1.0 }
    }
}

/// A four-stop colour ramp (linear RGB): deep → base → hot → white-hot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ramp {
    pub deep: [f32; 3],
    pub base: [f32; 3],
    pub hot: [f32; 3],
    pub white: [f32; 3],
}

impl Ramp {
    fn lerp(self, other: Ramp, t: f32) -> Ramp {
        let l = |a: [f32; 3], b: [f32; 3]| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
        Ramp {
            deep: l(self.deep, other.deep),
            base: l(self.base, other.base),
            hot: l(self.hot, other.hot),
            white: l(self.white, other.white),
        }
    }

    fn from_srgb(stops: [[f32; 3]; 4]) -> Ramp {
        let lin = |c: [f32; 3]| c.map(srgb_to_linear);
        Ramp { deep: lin(stops[0]), base: lin(stops[1]), hot: lin(stops[2]), white: lin(stops[3]) }
    }
}

/// The sealed vault: electric-blue holographic plasma.
pub fn electric_ramp() -> Ramp {
    Ramp::from_srgb([[0.012, 0.05, 0.2], [0.1, 0.38, 1.0], [0.36, 0.8, 1.0], [0.78, 0.92, 1.0]])
}

/// Halted / alarm: alert red.
pub fn alert_ramp() -> Ramp {
    Ramp::from_srgb([[0.227, 0.0, 0.016], [1.0, 0.118, 0.07], [1.0, 0.54, 0.29], [1.0, 0.9, 0.85]])
}

pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB 0..1 → (hue degrees, saturation, value).
pub fn rgb_to_hsv(c: [f32; 3]) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| v.clamp(0.0, 1.0));
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta <= 1e-6 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let sat = if max <= 1e-6 { 0.0 } else { delta / max };
    (hue.rem_euclid(360.0), sat, max)
}

pub fn hsv_to_rgb(hue: f32, sat: f32, val: f32) -> [f32; 3] {
    let h = hue.rem_euclid(360.0) / 60.0;
    let c = val * sat.clamp(0.0, 1.0);
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = val - c;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

/// Hue offsets (degrees) of the deep and hot stops for a base hue: warm hues
/// fall to magenta and rise to yellow (fire), cool hues fall to blue/violet and
/// rise to mint/white (plasma). Interpolated cyclically between key hues.
pub fn ramp_offsets(hue: f32) -> (f32, f32) {
    const KEYS: [(f32, f32, f32); 7] = [
        (0.0, -38.0, 34.0),
        (45.0, -32.0, 22.0),
        (120.0, 30.0, -26.0),
        (185.0, 40.0, -16.0),
        (230.0, 30.0, -20.0),
        (270.0, -30.0, 32.0),
        (330.0, -34.0, 30.0),
    ];
    let h = hue.rem_euclid(360.0);
    for w in 0..KEYS.len() {
        let (h0, d0, t0) = KEYS[w];
        let (h1, d1, t1) = if w + 1 < KEYS.len() { KEYS[w + 1] } else { (360.0, KEYS[0].1, KEYS[0].2) };
        if h >= h0 && h <= h1 {
            let t = (h - h0) / (h1 - h0);
            return (d0 + (d1 - d0) * t, t0 + (t1 - t0) * t);
        }
    }
    (KEYS[0].1, KEYS[0].2)
}

/// The full fire ramp recoloured from the chosen orb colour (sRGB 0..1),
/// optionally hue-shifted (degrees).
pub fn fire_ramp(color: [f32; 3], hue_shift: f32) -> Ramp {
    let color = if color.iter().all(|c| c.is_finite()) { color } else { [1.0, 0.231, 0.122] };
    let (hue, sat, val) = rgb_to_hsv(color);
    let (sat, hue) = if val < 0.02 { (0.88, 7.5) } else { (sat, hue) };
    let (deep_off, hot_off) = ramp_offsets(hue);
    let h = hue + hue_shift;
    let mut deep = hsv_to_rgb(h + deep_off, (sat * 1.08).min(1.0), 0.5);
    let base = hsv_to_rgb(h, sat, 1.0);
    let hot = hsv_to_rgb(h + hot_off, sat * 0.72, 1.0);
    let white = [hot[0] + (1.0 - hot[0]) * 0.8, hot[1] + (1.0 - hot[1]) * 0.8, hot[2] + (1.0 - hot[2]) * 0.8];
    if sat < 0.25 {
        // near-white picks: a cool steel deep so the ramp keeps depth
        let steel = [0.2, 0.27, 0.46];
        let t = sat / 0.25;
        deep = [steel[0] + (deep[0] - steel[0]) * t, steel[1] + (deep[1] - steel[1]) * t, steel[2] + (deep[2] - steel[2]) * t];
    }
    Ramp::from_srgb([deep, base, hot, white])
}

/// Wrapped clocks and animators kept between frames.
#[derive(Clone, Debug, Default)]
pub struct Clocks {
    /// Orbit clock (s), wraps at 60; its rate follows the state.
    pub tau: f64,
    /// Flow-field phase (rad), wraps at 2π.
    pub flow: f64,
    /// Whole-orb spin (rad), wraps at 2π.
    pub spin: f64,
    /// Thinking vortex phase (rad), wraps at 2π.
    pub vortex: f64,
    /// Slow rotation of the vault cross (rad), wraps at 2π.
    pub cross: f64,
    /// Animated sealed weight (1 sealed … 0 molten).
    pub lock: f32,
    /// True while the vault moves toward unlocked.
    pub unlocking: bool,
    /// Reply-start pulse: 1 when the speaking weight rises through
    /// [`REPLY_EDGE`], decaying to 0 over [`REPLY_SECS`] (shockwave ring).
    pub reply: f32,
    /// Speaking weight of the previous frame (edge detection).
    pub speak_prev: f32,
    started: bool,
}

/// Speaking weight at which a reply counts as started.
pub const REPLY_EDGE: f32 = 0.35;
/// Length of the reply-start shockwave.
pub const REPLY_SECS: f32 = 0.9;

/// Sanitised mode weights (idle, listening, thinking, executing, halted, speaking).
pub fn mode_weights(input: &OrbInput) -> [f32; 6] {
    let mut w = input.mode_weights.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
    if w.iter().sum::<f32>() < 1e-3 {
        w[0] = 1.0;
    }
    w
}

fn finite01(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Overall activity 0..1.6 that scales turbulence, sparks and glow.
pub fn energy(input: &OrbInput) -> f32 {
    let w = mode_weights(input);
    let (idle, listen, think) = (w[OrbInput::IDLE], w[OrbInput::LISTENING], w[OrbInput::THINKING]);
    let (exec, halt, speak) = (w[OrbInput::EXECUTING], w[OrbInput::HALTED], w[OrbInput::SPEAKING]);
    (0.22 * idle
        + 0.6 * listen
        + 0.75 * think
        + 0.9 * exec
        + 0.25 * halt
        + 0.75 * speak
        + 0.55 * finite01(input.input_level)
        + 0.65 * finite01(input.output_level)
        + 0.7 * finite01(input.event_pulse)
        + 0.35 * finite01(input.alert))
    .clamp(0.0, 1.6)
}

impl Clocks {
    /// Advances every clock by `dt` seconds of state-dependent motion.
    pub fn advance(&mut self, input: &OrbInput) {
        let dt = if input.dt.is_finite() { f64::from(input.dt.clamp(0.0, 0.1)) } else { 0.0 };
        let [idle, listen, think, exec, halt, speak] = mode_weights(input).map(f64::from);
        // reduced motion: the orb stands still; state shows in its colour and light
        let motion = if input.reduced_motion { 0.0 } else { 1.0 };
        let e = f64::from(energy(input));
        let target = finite01(input.lock);
        if !self.started {
            self.started = true;
            self.lock = target;
        }
        let sealed = f64::from(self.lock);
        let spin_rate = (0.18 * idle + 0.3 * listen + 1.1 * think + 0.5 * exec + 0.35 * speak) * (1.0 - halt * 0.9) + 0.25 * sealed;
        let tau_rate = (1.0 * idle + 1.25 * listen + 2.3 * think + 1.7 * exec + 1.45 * speak) * (1.0 - 0.88 * halt) + 0.12 * halt;
        self.tau = (self.tau + dt * tau_rate * motion).rem_euclid(60.0);
        self.spin = (self.spin + dt * spin_rate * motion).rem_euclid(TAU);
        self.flow = (self.flow + dt * TAU / 44.0 * (0.8 + 0.8 * e) * motion).rem_euclid(TAU);
        self.vortex = (self.vortex + dt * (0.4 + 2.6 * think + 1.0 * sealed) * motion).rem_euclid(TAU);
        self.cross = (self.cross + dt * 0.05 * motion).rem_euclid(TAU);
        // the vault animates at a fixed pace whatever the host does with `lock`
        let rate = if target < self.lock { 1.0 / UNLOCK_SECS } else { 1.0 / SEAL_SECS };
        let step = (target - self.lock).clamp(-rate * dt as f32, rate * dt as f32);
        if step.abs() > 0.0 {
            self.unlocking = step < 0.0;
        }
        self.lock = (self.lock + step).clamp(0.0, 1.0);
        let speak = speak as f32;
        if speak > REPLY_EDGE && self.speak_prev <= REPLY_EDGE {
            self.reply = 1.0;
        } else {
            self.reply = (self.reply - dt as f32 / REPLY_SECS).max(0.0);
        }
        self.speak_prev = speak;
    }
}

/// Smootherstep on 0..1.
fn smoother(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Vault parameters derived from the animated lock: (vault, vault2) uniforms.
pub fn vault_params(clocks: &Clocks, t60: f32) -> ([f32; 4], [f32; 4]) {
    let sealed = clocks.lock;
    let k = 1.0 - sealed; // unlock progress
    let split = 0.3 * (std::f32::consts::PI * smoother(0.1, 0.92, k)).sin().max(0.0).powf(1.4);
    let flash = 1.6 * (-((k - 0.5) / 0.13).powi(2)).exp();
    let twist = std::f32::consts::FRAC_PI_2 * smoother(0.1, 0.9, k);
    let angle = (clocks.cross as f32 + twist).rem_euclid(std::f32::consts::TAU);
    let strength = (0.42 + 0.5 * sealed + 0.5 * flash).min(1.2);
    let front = -0.5 + 1.75 * smoother(0.3, 0.8, k) + 20.0 * smoother(0.86, 1.0, k);
    let unlock_pulse = if clocks.unlocking && (0.5..1.0).contains(&k) { 1.0 - (k - 0.5) / 0.5 } else { 0.0 };
    let tilt = 0.16 * (t60 * std::f32::consts::TAU * 2.0 / 60.0).sin() + 0.12 * flash;
    ([sealed, split, flash, angle], [strength, front, unlock_pulse, tilt])
}

/// Rows of the orb → view rotation: spin about a tilted axis, a fixed view
/// tilt that shows the north pole, and a lean toward the cursor.
pub fn rotation_rows(spin: f32, lean: [f32; 2], hover: f32) -> [[f32; 4]; 3] {
    let axis = {
        let a = [0.18f32, 1.0, 0.1];
        let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    };
    let (s, c) = spin.sin_cos();
    let [x, y, z] = axis;
    let t = 1.0 - c;
    let spin_m = [
        [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
    ];
    let rot_x = |a: f32| {
        let (s, c) = a.sin_cos();
        [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
    };
    let rot_y = |a: f32| {
        let (s, c) = a.sin_cos();
        [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
    };
    let mul = |a: [[f32; 3]; 3], b: [[f32; 3]; 3]| {
        let mut m = [[0.0f32; 3]; 3];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        m
    };
    let hover = hover.clamp(0.0, 1.0);
    let lean_m = mul(rot_x(lean[1].clamp(-1.0, 1.0) * 0.32 * hover), rot_y(lean[0].clamp(-1.0, 1.0) * 0.32 * hover));
    let m = mul(lean_m, mul(rot_x(0.35), spin_m));
    [[m[0][0], m[0][1], m[0][2], 0.0], [m[1][0], m[1][1], m[1][2], 0.0], [m[2][0], m[2][1], m[2][2], 0.0]]
}

/// Whether `format` stores floats (HDR) and whether the shader must encode sRGB itself.
pub fn format_flags(format: wgpu::TextureFormat) -> (bool, bool) {
    use wgpu::TextureFormat as F;
    let float = matches!(format, F::Rgba16Float | F::Rgba32Float | F::Rg11b10Ufloat | F::Rgb9e5Ufloat | F::R16Float | F::Rg16Float);
    let ldr = !float;
    (ldr, ldr && !format.is_srgb())
}

/// Everything that defines one frame besides the GPU objects.
pub struct FrameSpec<'a> {
    pub target_size: (u32, u32),
    pub center: [f32; 2],
    pub radius: f32,
    pub color: [f32; 3],
    pub input: &'a OrbInput,
    pub extras: &'a OrbExtras,
    pub particles: u32,
    pub format: wgpu::TextureFormat,
}

/// Builds the uniform block from the clocks and the frame inputs (pure).
pub fn build_uniforms(clocks: &Clocks, spec: &FrameSpec<'_>) -> OrbUniforms {
    let input = spec.input;
    let extras = spec.extras;
    let [idle, listen, think, exec, halt, speak] = mode_weights(input);
    let w = spec.target_size.0.max(1) as f32;
    let h = spec.target_size.1.max(1) as f32;
    let radius = if spec.radius.is_finite() { spec.radius.max(1.0) } else { 64.0 };
    let center = spec.center.map(|v| if v.is_finite() { v } else { 0.0 });
    let t60 = if input.time.is_finite() { input.time.rem_euclid(60.0) } else { 0.0 };
    let e = energy(input);
    let (ldr, encode) = format_flags(spec.format);

    // thinking drifts the hue; halted bleeds toward alert red
    let hue_shift = think * 26.0 * (t60 * std::f32::consts::TAU * 3.0 / 60.0).sin();
    let fire = fire_ramp(spec.color, hue_shift).lerp(alert_ramp(), halt * 0.92);
    let ice = electric_ramp();
    let alert = alert_ramp().base;
    let molten =
        ((0.4 + 0.6 * (idle + 0.6 * exec + 0.4 * halt).min(1.0)) * (1.0 - 0.75 * think) * (1.0 - 0.4 * listen.max(speak))).clamp(0.0, 1.0);
    let (vault, vault2) = vault_params(clocks, t60);

    let n = spec.particles.clamp(MIN_PARTICLES, MAX_PARTICLES) as f32;
    let count_ratio = DEFAULT_PARTICLES as f32 / n;
    let particle_gain = count_ratio.powf(0.5).clamp(0.55, 3.2) * 0.75;
    let particle_size = count_ratio.powf(0.22).clamp(0.85, 1.9) * (52.0 / radius).powf(0.35).clamp(0.55, 1.6);

    let mut spectrum = [[0.0f32; 4]; ORB_SPECTRUM_BINS / 4];
    for (i, slot) in spectrum.iter_mut().flatten().enumerate() {
        *slot = finite01(input.spectrum[i]);
    }
    let lean = extras.lean.map(|v| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 });
    let trail = extras.trail.map(|v| if v.is_finite() { v.clamp(-12.0, 12.0) } else { 0.0 });
    let rgb = |c: [f32; 3], w: f32| [c[0], c[1], c[2], w];
    OrbUniforms {
        res: [w, h, 1.0 / w, 1.0 / h],
        geo: [center[0], center[1], radius, n],
        f_deep: rgb(fire.deep, 1.0),
        f_base: rgb(fire.base, if ldr { 1.0 } else { 0.0 }),
        f_hot: rgb(fire.hot, if encode { 1.0 } else { 0.0 }),
        f_white: rgb(fire.white, molten),
        e_deep: rgb(ice.deep, 1.0),
        e_base: rgb(ice.base, finite01(clocks.reply)),
        e_hot: rgb(ice.hot, 0.0),
        e_white: rgb(ice.white, 0.0),
        alert: rgb(alert, finite01(input.alert)),
        clock: [t60, clocks.tau as f32, clocks.flow as f32, clocks.spin as f32],
        clock2: [clocks.vortex as f32, (t60 * 14.0).floor(), (t60 * 12.0).floor(), finite01(extras.appear)],
        mode_a: [idle, listen, think, exec],
        mode_b: [halt, speak, finite01(input.confirm_progress), finite01(input.event_pulse)],
        audio: [finite01(input.input_level), finite01(input.output_level), e, if input.reduced_motion { 1.0 } else { 0.0 }],
        pointer: [lean[0], lean[1], finite01(extras.hover), finite01(extras.press)],
        extra: [trail[0], trail[1], finite01(extras.backing), if extras.extent.is_finite() { extras.extent.clamp(1.05, 8.0) } else { 2.4 }],
        look: [
            particle_gain,
            particle_size,
            if extras.flare.is_finite() { extras.flare.clamp(0.0, 4.0) } else { 1.0 },
            finite01(extras.ornaments),
        ],
        vault,
        vault2,
        rot: rotation_rows(clocks.spin as f32, lean, extras.hover),
        spectrum,
    }
}

/// The particle orb renderer. One `render` per command submission per
/// instance (the uniform block is rewritten each call).
pub struct OrbRenderer {
    format: wgpu::TextureFormat,
    particles: u32,
    ubo: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    halo: wgpu::RenderPipeline,
    sprites: wgpu::RenderPipeline,
    clocks: Clocks,
    extras: OrbExtras,
}

impl OrbRenderer {
    /// Pipelines for `format` (any colour format; HDR float targets look best).
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, particles: u32) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kratos-orb"),
            source: wgpu::ShaderSource::Wgsl(crate::hud::frame::wgsl(&["orb.wgsl"], ORB_WGSL)),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-orb"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<OrbUniforms>() as u64),
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-orb"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kratos-orb"),
            size: std::mem::size_of::<OrbUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kratos-orb"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubo.as_entire_binding() }],
        });
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = |label: &str, vs: &str, fs: &str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let halo = pipeline("kratos-orb-halo", "vs_halo", "fs_halo", wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let sprites = pipeline("kratos-orb-particles", "vs_particle", "fs_particle", wgpu::BlendState { color: additive, alpha: additive });
        Self {
            format,
            particles: particles.clamp(MIN_PARTICLES, MAX_PARTICLES),
            ubo,
            bind_group,
            halo,
            sprites,
            clocks: Clocks::default(),
            extras: OrbExtras::default(),
        }
    }

    /// Draws the orb over whatever `target` holds (premultiplied, additive light).
    /// `center` and `radius` are in target pixels; `color` is sRGB 0..1 (as
    /// `kratos_core::config::parse_hex_color` returns).
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        target_size: (u32, u32),
        center: [f32; 2],
        radius: f32,
        color: [f32; 3],
        input: &OrbInput,
    ) {
        let uniforms = self.prepare(target_size, center, radius, color, input);
        queue.write_buffer(&self.ubo, 0, bytemuck::bytes_of(&uniforms));
        self.record(encoder, target, false);
    }

    /// Advances the clocks and builds this frame's uniforms (CPU only).
    pub(crate) fn prepare(
        &mut self,
        target_size: (u32, u32),
        center: [f32; 2],
        radius: f32,
        color: [f32; 3],
        input: &OrbInput,
    ) -> OrbUniforms {
        self.clocks.advance(input);
        let spec =
            FrameSpec { target_size, center, radius, color, input, extras: &self.extras, particles: self.particles, format: self.format };
        build_uniforms(&self.clocks, &spec)
    }

    pub(crate) fn upload(&self, queue: &wgpu::Queue, uniforms: &OrbUniforms) {
        queue.write_buffer(&self.ubo, 0, bytemuck::bytes_of(uniforms));
    }

    /// Records the halo + particle draws; `clear` wipes the target first.
    pub(crate) fn record(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, clear: bool) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("kratos-orb"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if clear { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_pipeline(&self.halo);
        pass.draw(0..4, 0..1);
        pass.set_pipeline(&self.sprites);
        pass.draw(0..4, 0..self.particles);
    }

    /// Pointer, entrance, backing and ornament settings for following frames.
    pub fn set_extras(&mut self, extras: OrbExtras) {
        self.extras = extras;
    }

    /// Fast-forwards the clocks without drawing (used to warm up offscreen renders).
    #[cfg(test)]
    pub(crate) fn advance_only(&mut self, input: &OrbInput) {
        self.clocks.advance(input);
    }

    /// Starts the clocks over (offscreen renders of independent states).
    #[cfg(test)]
    pub(crate) fn reset_clocks(&mut self) {
        self.clocks = Clocks::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> OrbInput {
        OrbInput { time: 12.5, dt: 1.0 / 60.0, ..OrbInput::default() }
    }

    #[test]
    fn uniform_block_is_576_bytes_of_vec4s() {
        assert_eq!(std::mem::size_of::<OrbUniforms>(), 36 * 16);
        assert!(std::mem::size_of::<OrbUniforms>() as u64 <= wgpu::Limits::downlevel_defaults().max_uniform_buffer_binding_size);
    }

    #[test]
    fn hsv_round_trips() {
        for c in [[1.0, 0.231, 0.122], [0.0, 0.898, 1.0], [0.2, 1.0, 0.45], [0.65, 0.42, 1.0], [0.5, 0.5, 0.5]] {
            let (h, s, v) = rgb_to_hsv(c);
            let back = hsv_to_rgb(h, s, v);
            for i in 0..3 {
                assert!((back[i] - c[i]).abs() < 1e-4, "{c:?} → {back:?}");
            }
        }
        assert!((rgb_to_hsv([1.0, 0.231, 0.122]).0 - 7.5).abs() < 0.5);
    }

    #[test]
    fn default_fire_ramp_runs_magenta_orange_yellow() {
        let r = fire_ramp([1.0, 0.231, 0.122], 0.0);
        // deep: magenta-crimson (red and blue above green)
        assert!(r.deep[0] > r.deep[1] && r.deep[2] > r.deep[1], "deep {:?}", r.deep);
        // base: the chosen red-orange
        assert!(r.base[0] > 0.95 && r.base[1] < 0.1);
        // hot: orange-yellow (green well above blue)
        assert!(r.hot[1] > 0.4 && r.hot[1] > r.hot[2] * 2.0, "hot {:?}", r.hot);
        // white-hot is bright in every channel
        assert!(r.white.iter().all(|c| *c > 0.6), "white {:?}", r.white);
    }

    #[test]
    fn every_preset_recolours_the_whole_ramp() {
        let cyan = fire_ramp([0.0, 0.898, 1.0], 0.0);
        assert!(cyan.base[2] > cyan.base[0] && cyan.deep[2] > cyan.deep[0], "cyan {cyan:?}");
        let green = fire_ramp([0.204, 1.0, 0.478], 0.0);
        assert!(green.base[1] > green.base[0] && green.base[1] > green.base[2]);
        let white = fire_ramp([0.957, 0.973, 1.0], 0.0);
        assert!(white.deep[2] > white.deep[0], "white keeps a cool steel deep: {white:?}");
        // dark or invalid picks are normalised to a bright base
        let dark = fire_ramp([0.2, 0.0, 0.0], 0.0);
        assert!(dark.base[0] > 0.9);
        let nan = fire_ramp([f32::NAN, 0.0, 0.0], 0.0);
        assert!(nan.base.iter().all(|c| c.is_finite()));
    }

    #[test]
    fn ramp_offsets_are_continuous() {
        let mut last = ramp_offsets(0.0);
        for step in 1..=720 {
            let now = ramp_offsets(step as f32 * 0.5);
            assert!((now.0 - last.0).abs() < 2.0 && (now.1 - last.1).abs() < 2.0, "jump at {}°", step as f32 * 0.5);
            last = now;
        }
    }

    #[test]
    fn clocks_stay_wrapped_and_finite() {
        let mut c = Clocks::default();
        let mut i = input();
        i.mode_weights = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
        for _ in 0..200_000 {
            c.advance(&i);
        }
        assert!((0.0..60.0).contains(&c.tau));
        for p in [c.flow, c.spin, c.vortex, c.cross] {
            assert!((0.0..TAU).contains(&p) && p.is_finite());
        }
        i.dt = f32::NAN;
        let before = c.tau;
        c.advance(&i);
        assert_eq!(c.tau, before, "a NaN dt does not move the clocks");
    }

    #[test]
    fn halted_slows_and_thinking_speeds_the_orbit_clock() {
        let mut idle = Clocks::default();
        let mut think = Clocks::default();
        let mut halt = Clocks::default();
        let mut i = input();
        for _ in 0..30 {
            i.mode_weights = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            idle.advance(&i);
            i.mode_weights = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
            think.advance(&i);
            i.mode_weights = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
            halt.advance(&i);
        }
        assert!(think.tau > idle.tau * 2.0 && halt.tau < idle.tau * 0.3, "{} {} {}", idle.tau, think.tau, halt.tau);
        assert_eq!(halt.spin, 0.0 + halt.spin.min(0.01), "halted barely spins");
    }

    #[test]
    fn the_vault_unlocks_at_a_fixed_pace_with_a_burst() {
        let mut c = Clocks::default();
        let mut i = input();
        i.lock = 1.0;
        c.advance(&i);
        assert_eq!(c.lock, 1.0, "the first frame adopts the lock without animating");
        i.lock = 0.0;
        let mut saw_split = false;
        let mut saw_flash = false;
        let mut saw_pulse = false;
        let mut frames = 0;
        while c.lock > 0.0 && frames < 1000 {
            c.advance(&i);
            let (v, v2) = vault_params(&c, 0.0);
            saw_split |= v[1] > 0.25;
            saw_flash |= v[2] > 1.4;
            saw_pulse |= v2[2] > 0.5;
            frames += 1;
        }
        let secs = frames as f32 / 60.0;
        assert!((secs - UNLOCK_SECS).abs() < 0.05, "unlock took {secs}s");
        assert!(saw_split && saw_flash && saw_pulse, "split {saw_split} flash {saw_flash} pulse {saw_pulse}");
        let (v, v2) = vault_params(&c, 0.0);
        assert_eq!(v[0], 0.0);
        assert!(v[1].abs() < 1e-4 && v[2] < 0.01, "quadrants re-merged: {v:?}");
        assert!(v2[1] > 10.0, "fire front swept past everything: {v2:?}");
        assert_eq!(v2[2], 0.0);
        assert!((v2[0] - 0.42).abs() < 0.01, "the cross stays subtly present: {v2:?}");
        // sealing again is quicker and never fires the unlock burst
        i.lock = 1.0;
        let mut frames = 0;
        while c.lock < 1.0 && frames < 1000 {
            c.advance(&i);
            assert_eq!(vault_params(&c, 0.0).1[2], 0.0);
            frames += 1;
        }
        assert!((frames as f32 / 60.0 - SEAL_SECS).abs() < 0.05);
    }

    #[test]
    fn rotation_rows_are_orthonormal() {
        for (spin, lean, hover) in [(0.0, [0.0, 0.0], 0.0), (1.3, [0.8, -0.4], 1.0), (5.9, [-1.0, 1.0], 0.5)] {
            let m = rotation_rows(spin, lean, hover);
            for i in 0..3 {
                for j in 0..3 {
                    let d: f32 = (0..3).map(|k| m[i][k] * m[j][k]).sum();
                    let want = if i == j { 1.0 } else { 0.0 };
                    assert!((d - want).abs() < 1e-4, "rows {i},{j}: {d}");
                }
            }
        }
    }

    #[test]
    fn a_reply_start_fires_one_shockwave_from_the_real_speaking_weight() {
        let mut c = Clocks::default();
        let mut i = OrbInput { dt: 1.0 / 60.0, ..OrbInput::default() };
        c.advance(&i);
        assert_eq!(c.reply, 0.0);
        i.mode_weights = [0.6, 0.0, 0.0, 0.0, 0.0, 0.4];
        c.advance(&i);
        assert_eq!(c.reply, 1.0, "rising edge through the threshold");
        i.mode_weights = [0.2, 0.0, 0.0, 0.0, 0.0, 0.8];
        c.advance(&i);
        assert!(c.reply < 1.0 && c.reply > 0.9, "still speaking: decays, never re-fires");
        for _ in 0..60 {
            c.advance(&i);
        }
        assert_eq!(c.reply, 0.0);
        // back to idle and a new reply fires again
        i.mode_weights = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        c.advance(&i);
        i.mode_weights = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        c.advance(&i);
        assert_eq!(c.reply, 1.0);
        let spec = FrameSpec {
            target_size: (100, 100),
            center: [50.0, 50.0],
            radius: 30.0,
            color: [1.0, 0.2, 0.1],
            input: &i,
            extras: &OrbExtras::default(),
            particles: DEFAULT_PARTICLES,
            format: wgpu::TextureFormat::Rgba16Float,
        };
        assert_eq!(build_uniforms(&c, &spec).e_base[3], 1.0);
    }

    #[test]
    fn uniforms_are_sanitised() {
        let c = Clocks::default();
        let mut i = input();
        i.mode_weights = [f32::NAN, 2.0, -1.0, 0.0, 0.0, 0.0];
        i.spectrum[3] = f32::INFINITY;
        i.spectrum[4] = 0.5;
        i.event_pulse = 7.0;
        let extras = OrbExtras { lean: [f32::NAN, 3.0], extent: f32::NAN, ..OrbExtras::default() };
        let spec = FrameSpec {
            target_size: (0, 0),
            center: [f32::NAN, 10.0],
            radius: -5.0,
            color: [1.0, 0.231, 0.122],
            input: &i,
            extras: &extras,
            particles: 99,
            format: wgpu::TextureFormat::Rgba16Float,
        };
        let u = build_uniforms(&c, &spec);
        let flat: &[f32] = bytemuck::cast_slice(std::slice::from_ref(&u));
        assert!(flat.iter().all(|v| v.is_finite()), "every uniform is finite");
        assert_eq!(u.res[0], 1.0);
        assert_eq!(u.geo[0], 0.0);
        assert_eq!(u.geo[2], 1.0);
        assert_eq!(u.geo[3], MIN_PARTICLES as f32);
        assert_eq!(u.mode_a, [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(u.spectrum[0][3], 0.0);
        assert_eq!(u.spectrum[1][0], 0.5);
        assert_eq!(u.mode_b[3], 1.0);
        assert_eq!(u.pointer[0], 0.0);
        assert_eq!(u.pointer[1], 1.0);
        assert_eq!(u.extra[3], 2.4);
        assert_eq!((u.f_base[3], u.f_hot[3]), (0.0, 0.0), "float targets need no LDR or encode flags");
        let srgb = build_uniforms(&c, &FrameSpec { format: wgpu::TextureFormat::Bgra8UnormSrgb, ..spec });
        assert_eq!((srgb.f_base[3], srgb.f_hot[3]), (1.0, 0.0));
        let unorm = build_uniforms(&c, &FrameSpec { format: wgpu::TextureFormat::Bgra8Unorm, ..spec });
        assert_eq!((unorm.f_base[3], unorm.f_hot[3]), (1.0, 1.0));
    }

    #[test]
    fn particle_gain_compensates_the_count() {
        let c = Clocks::default();
        let i = input();
        let extras = OrbExtras::default();
        let mk = |particles: u32, radius: f32| {
            build_uniforms(
                &c,
                &FrameSpec {
                    target_size: (320, 320),
                    center: [160.0, 160.0],
                    radius,
                    color: [1.0, 0.2, 0.1],
                    input: &i,
                    extras: &extras,
                    particles,
                    format: wgpu::TextureFormat::Rgba16Float,
                },
            )
        };
        assert!(mk(3000, 52.0).look[0] > mk(12_000, 52.0).look[0]);
        assert!(mk(60_000, 52.0).look[0] < mk(12_000, 52.0).look[0]);
        assert!(mk(12_000, 120.0).look[1] < mk(12_000, 52.0).look[1], "big orbs keep fine particles");
    }

    #[test]
    fn energy_rises_with_activity() {
        let calm = energy(&input());
        let busy = energy(&OrbInput { mode_weights: [0.0, 0.0, 0.0, 1.0, 0.0, 0.0], event_pulse: 1.0, output_level: 1.0, ..input() });
        assert!(busy > calm + 0.8 && busy <= 1.6);
    }
}

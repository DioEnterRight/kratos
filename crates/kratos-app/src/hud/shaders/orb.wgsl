// KRATOS · orb.wgsl
// The energetic particle orb. The always-on-top overlay and the heart of the
// HUD's arc core are literally the same visual: both draw through this file.
//
// The VAULT: the sphere is cut into four quadrants by a dark cross with
// glowing seam edges (the signature motif, present in every state).
//   sealed   (lock = 1) — electric-blue holographic plasma, crackling rim
//   unlocking           — seams flash, the quadrants split apart while turning
//                         a quarter turn and re-merge, an electric → fire sweep
//                         runs outward from the heart, shockwave + ember burst
//   unlocked (lock = 0) — molten surface (flowing lava, hot cracks) and three
//                         particle looks that blend with the assistant state:
//     dust     (idle)                — fine embers on a turbulent, clumped
//                                      shell, embers drifting off
//     membrane (listening, speaking) — the shell folds into flowing waves
//                                      driven by the spectrum, contour bands,
//                                      intense core, anamorphic flare
//     plasma   (thinking)            — glassy shell, hot Fresnel rim, swirling
//                                      flame ribbons around a white-hot core
// Every action fires a shockwave, ember burst, rim flash and flare spike;
// halted collapses the orb with jitter in alert red.
//
// Every particle is a pure function of (instance index, clocks, uniforms): no
// buffers, no simulation state. Populations by index fraction:
//   [0.00, 0.50) shell   — dust / membrane / plasma-sparkle morph
//   [0.50, 0.68) inner   — interior sparkles + dense white-hot nucleus
//   [0.68, 0.80) wisps   — streaks advected through a swirling flow (flame ribbons)
//   [0.80, 1.00) embers  — drift off the surface; radial burst on each action
// All clocks are wrapped on the CPU (t60 = seconds mod 60, tau = orbit clock
// mod 60, phases mod 2π) and every periodic use has an integer frequency per
// wrap, so hours of uptime never lose precision and wraps are seamless.
//
// Output is premultiplied light: rgb may exceed alpha (additive glow); alpha
// carries the optional dark backing plus a little coverage from bright light.

struct Orb {
  res: vec4<f32>,       // target width, height, 1/width, 1/height (px)
  geo: vec4<f32>,       // centre x, y (px), orb radius (px), particle count
  f_deep: vec4<f32>,    // fire ramp 0.0 (linear rgb; alert already mixed in), global intensity
  f_base: vec4<f32>,    // fire ramp 0.45 = the chosen colour, LDR target (0/1)
  f_hot: vec4<f32>,     // fire ramp 0.8, manual sRGB encode (0/1)
  f_white: vec4<f32>,   // fire ramp 1.0 (white-hot), molten surface amount (0..1)
  e_deep: vec4<f32>,    // electric (sealed) ramp 0.0, rim crackle amount
  e_base: vec4<f32>,    // electric ramp 0.45, reply-start pulse (1 → 0 as a reply begins)
  e_hot: vec4<f32>,     // electric ramp 0.8, unused
  e_white: vec4<f32>,   // electric ramp 1.0, unused
  alert: vec4<f32>,     // alert colour (linear rgb), pending-confirmation / alarm weight
  clock: vec4<f32>,     // t60 (s, 0..60), orbit clock tau (0..60), flow phase, spin phase (rad)
  clock2: vec4<f32>,    // vortex phase (rad), crackle seed, stutter seed (12 Hz step), appear (0..1)
  mode_a: vec4<f32>,    // idle, listening, thinking, executing (0..1)
  mode_b: vec4<f32>,    // halted, speaking, confirm progress, event pulse (0..1)
  audio: vec4<f32>,     // input level, output level, energy (0..1.6), reduced motion (0/1)
  pointer: vec4<f32>,   // lean x, y (-1..1, screen +y down), hover (0..1), press pulse (0..1)
  extra: vec4<f32>,     // drag trail x, y (orb radii/s, screen +y down), backing alpha, halo extent (orb radii)
  look: vec4<f32>,      // particle gain, particle size gain, flare gain, ornaments (0..1)
  vault: vec4<f32>,     // sealed (0..1), quadrant split (orb radii), seam flash, cross angle (rad)
  vault2: vec4<f32>,    // cross strength, fire-front radius (orb radii), unlock pulse (0..1), cross tilt (rad)
  rot: array<vec4<f32>, 3>,       // rows of the orb → view rotation (spin, tilt, lean)
  spectrum: array<vec4<f32>, 12>, // 48 log bands 0..1 (mic while listening, voice while speaking)
};

@group(0) @binding(0) var<uniform> u: Orb;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;
const GOLDEN: f32 = 2.39996323;
const CAM: f32 = 3.6;        // camera distance in orb radii
const MIN_PX: f32 = 0.8;     // smallest sprite radius (px) before energy is conserved instead
const SQRT_HALF: f32 = 0.70710678;

// ---------------------------------------------------------------- helpers ---

fn pcg(v: u32) -> u32 {
  let s = v * 747796405u + 2891336453u;
  let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
  return (w >> 22u) ^ w;
}

fn rnd(i: u32, k: u32) -> f32 {
  return f32(pcg(i ^ pcg(k * 0x9E3779B9u + 0x7F4A7C15u)) >> 8u) * (1.0 / 16777216.0);
}

fn spec_at(x: f32) -> f32 {
  let f = clamp(x, 0.0, 1.0) * 47.0;
  let i0 = min(i32(floor(f)), 47);
  let i1 = min(i0 + 1, 47);
  let a = u.spectrum[i0 / 4][i0 % 4];
  let b = u.spectrum[i1 / 4][i1 % 4];
  return clamp(mix(a, b, fract(f)), 0.0, 1.0);
}

fn to_view(p: vec3<f32>) -> vec3<f32> {
  return vec3<f32>(dot(u.rot[0].xyz, p), dot(u.rot[1].xyz, p), dot(u.rot[2].xyz, p));
}

fn to_orb(v: vec3<f32>) -> vec3<f32> {
  return u.rot[0].xyz * v.x + u.rot[1].xyz * v.y + u.rot[2].xyz * v.z;
}

fn ortho(n: vec3<f32>) -> vec3<f32> {
  let t = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.x) > 0.8);
  return normalize(cross(n, t));
}

fn sphere_dir(a: f32, b: f32) -> vec3<f32> {
  let y = a * 2.0 - 1.0;
  let r = sqrt(max(1.0 - y * y, 0.0));
  let t = b * TAU;
  return vec3<f32>(r * cos(t), y, r * sin(t));
}

fn fib_dir(j: u32, n: u32, ja: f32, jb: f32) -> vec3<f32> {
  let fj = f32(j) + 0.5;
  let y = clamp(1.0 - 2.0 * (fj + (ja - 0.5) * 0.9) / f32(max(n, 1u)), -1.0, 1.0);
  let r = sqrt(max(1.0 - y * y, 0.0));
  let th = fj * GOLDEN + (jb - 0.5) * 0.9;
  return vec3<f32>(r * cos(th), y, r * sin(th));
}

fn ease_out_cubic(x: f32) -> f32 {
  let t = 1.0 - clamp(x, 0.0, 1.0);
  return 1.0 - t * t * t;
}

fn sign_nz(x: f32) -> f32 {
  return select(-1.0, 1.0, x >= 0.0);
}

// Arnold–Beltrami–Childress-style field: no component depends on its own
// axis, so it is divergence-free (swirls without sinks). Periodic in `ph`.
fn flow(p: vec3<f32>, ph: f32) -> vec3<f32> {
  let f = 2.1;
  let g = 3.4;
  return vec3<f32>(
    sin(p.y * f + ph) + 0.55 * cos(p.z * g - 2.0 * ph),
    sin(p.z * f - ph + 1.7) + 0.55 * cos(p.x * g + ph),
    sin(p.x * f + 2.0 * ph + 3.1) + 0.55 * cos(p.y * g - ph + 0.4)
  );
}

// Smooth turbulence from domain-warped sines, roughly -1..1, periodic in `ph`.
fn wnoise(p: vec3<f32>, ph: f32) -> f32 {
  var q = p + 0.55 * sin(p.yzx * 1.7 + vec3<f32>(ph, -ph, 2.0 * ph));
  q = q + 0.35 * sin(q.zxy * 2.9 + vec3<f32>(-2.0 * ph, ph, -ph) + 1.3);
  return sin(q.x * 1.9 + 0.3) * sin(q.y * 2.3 + 1.1) * sin(q.z * 2.1 + 2.3) * 1.7;
}

// Flame sheets: the warped zero-set of a sum of sines (gyroid-like), ridged.
fn wisp_field(q: vec3<f32>, ph: f32) -> f32 {
  var p = q * 1.25;
  p = p + 0.8 * sin(p.yzx * 1.9 + vec3<f32>(ph, 2.0 * ph, -ph));
  p = p + 0.45 * sin(p.zxy * 3.3 + vec3<f32>(-ph, ph, 2.0 * ph) + 0.7);
  let s = sin(p.x * 2.2) + sin(p.y * 2.5 + 1.3) + sin(p.z * 2.0 + 2.6);
  let ridge = 1.0 - min(abs(s) * 1.1, 1.0);
  let r2 = ridge * ridge;
  return r2 * r2 * ridge;
}

fn motion() -> f32 {
  return 1.0 - 0.7 * u.audio.w;
}

fn ramp_fire(h: f32) -> vec3<f32> {
  let a = mix(u.f_deep.rgb, u.f_base.rgb, smoothstep(0.0, 0.45, h));
  let b = mix(a, u.f_hot.rgb, smoothstep(0.45, 0.8, h));
  return mix(b, u.f_white.rgb, smoothstep(0.8, 1.0, h));
}

fn ramp_ice(h: f32) -> vec3<f32> {
  let a = mix(u.e_deep.rgb, u.e_base.rgb, smoothstep(0.0, 0.45, h));
  let b = mix(a, u.e_hot.rgb, smoothstep(0.45, 0.8, h));
  return mix(b, u.e_white.rgb, smoothstep(0.8, 1.0, h));
}

// Colour at ramp position `heat`; `ice` = 1 for the sealed electric palette.
fn ramp(heat: f32, ice: f32) -> vec3<f32> {
  let h = clamp(heat, 0.0, 1.0);
  return mix(ramp_fire(h), ramp_ice(h), clamp(ice, 0.0, 1.0));
}

// Electric where the fire front has not reached radius `r` yet.
fn ice_at(r: f32) -> f32 {
  return smoothstep(u.vault2.y - 0.18, u.vault2.y + 0.18, r);
}

// The vault cross: two plane normals in view space (planes contain the view
// axis when untilted, so the seams read as a "+" through the heart).
struct Cross {
  a: vec3<f32>,
  b: vec3<f32>,
};

fn cross_frame() -> Cross {
  let th = u.vault.w;
  let tilt = u.vault2.w;
  var c: Cross;
  let a0 = vec3<f32>(cos(th), sin(th), 0.0);
  let b0 = vec3<f32>(-sin(th), cos(th), 0.0);
  c.a = normalize(a0 * cos(tilt * 0.6) + vec3<f32>(0.0, 0.0, sin(tilt * 0.6)));
  c.b = normalize(b0 * cos(tilt) + vec3<f32>(0.0, 0.0, sin(tilt)));
  return c;
}

fn seam_width() -> f32 {
  return 0.034 + 0.03 * u.vault.y;
}

// State weights of the three unlocked looks (sum 1).
struct Looks {
  dust: f32,
  membrane: f32,
  plasma: f32,
};

fn looks() -> Looks {
  var l: Looks;
  let idle = u.mode_a.x;
  let listen = u.mode_a.y;
  let think = u.mode_a.z;
  let exec = u.mode_a.w;
  let halt = u.mode_b.x;
  let speak = u.mode_b.y;
  let sealed = u.vault.x;
  let dust = idle + exec * 0.7 + halt + 0.02 + sealed * 0.6;
  let membrane = listen + speak + exec * 0.3;
  let plasma = think + sealed * 0.5;
  let sum = dust + membrane + plasma;
  l.dust = dust / sum;
  l.membrane = membrane / sum;
  l.plasma = plasma / sum;
  return l;
}

fn pulse_all() -> f32 {
  return max(u.mode_b.w, u.vault2.z);
}

// Whole-orb scale: listening expansion, halted collapse, entrance, press squeeze, action kick.
fn global_scale() -> f32 {
  let listen = u.mode_a.y;
  let halt = u.mode_b.x;
  let pulse = pulse_all();
  var s = (1.0 + 0.08 * listen * (0.5 + u.audio.x) + 0.05 * u.mode_b.y * u.audio.y) * (1.0 - 0.5 * halt);
  s = s * (1.0 + (1.0 - ease_out_cubic(u.clock2.w)) * 1.7);
  s = s * (1.0 - 0.08 * u.pointer.w);
  s = s * (1.0 + 0.07 * pulse * sin(PI * (1.0 - pulse)));
  return s;
}

fn level() -> f32 {
  return max(u.audio.x * u.mode_a.y, u.audio.y * u.mode_b.y);
}

// How hot the heart burns: subdued at idle (dust), intense while talking,
// white-hot while thinking.
fn core_boost() -> f32 {
  // speaking: the heart flares with every syllable of the voice output
  let voice = u.mode_b.y * u.audio.y;
  return 0.3 + 0.5 * u.mode_a.y + 0.55 * u.mode_b.y + 0.7 * u.mode_a.z + 0.4 * u.mode_a.w + 0.25 * u.vault.x + 0.4 * level() + 0.9 * voice;
}

// Speaking vs listening split: speech output pushes outward, the mic pulls inward.
fn speak_only() -> f32 {
  return u.mode_b.y * (1.0 - 0.6 * u.mode_a.y);
}

fn listen_only() -> f32 {
  return u.mode_a.y * (1.0 - u.mode_b.y);
}

// ------------------------------------------------------------- particles ---

struct P {
  pos: vec3<f32>,   // view space (orb radii, +y up, +z toward the viewer)
  vel: vec3<f32>,   // view-space streak vector (orb radii); zero = round sprite
  heat: f32,        // colour ramp position
  gain: f32,        // HDR intensity
  size: f32,        // sprite radius (orb radii)
  depth_cue: f32,   // 1 = full depth/limb shading, 0 = none
  lag: f32,         // drag-trail lag multiplier
};

fn p_shell(i: u32, j: u32, n: u32) -> P {
  let lk = looks();
  let ph = u.clock.z;
  let d0 = fib_dir(j, n, rnd(i, 1u), rnd(i, 2u));
  // differential rotation: the equator turns faster than the poles
  let cyc = 1.0 + floor((1.0 - abs(d0.y)) * 2.5 + rnd(i, 3u) * 1.5);
  let a = TAU * cyc * u.clock.y / 60.0;
  let d = vec3<f32>(d0.x * cos(a) - d0.z * sin(a), d0.y, d0.x * sin(a) + d0.z * cos(a));

  // dust: turbulent surface, clumps (tangential convergence) and dark gaps
  let turb = wnoise(d * 2.2, ph) * 0.6 + wnoise(d * 5.1 + 3.1, 2.0 * ph) * 0.4;
  let fl = flow(d * 1.6, ph);
  let d_dust = normalize(d + (fl - d * dot(fl, d)) * 0.1);
  let fuzz = (rnd(i, 4u) - 0.5) * 0.1 * (0.4 + 0.6 * rnd(i, 5u));
  let r_dust = 1.0 + 0.09 * turb + fuzz;
  let gap = smoothstep(-0.35, 0.5, wnoise(d * 1.35 + 7.7, -ph));
  let g_dust = mix(0.05, 1.0, gap * gap) * (0.55 + 0.6 * rnd(i, 6u));
  let h_dust = 0.2 + 0.24 * gap + 0.1 * rnd(i, 7u) + 0.12 * max(turb, 0.0);

  // membrane: low-frequency travelling folds; spectrum bands drive the fold scales
  let lvl = level();
  let lo = spec_at(0.06);
  let mid = spec_at(0.3);
  let hi = spec_at(0.65);
  let f1 = sin(d.x * 2.1 + d.y * 1.2 + ph * 2.0) * sin(d.z * 1.8 - d.y * 1.9 - ph);
  let f2 = sin(d.y * 3.3 + d.z * 1.1 + ph * 3.0 + 1.0) * cos(d.x * 2.7 - ph * 2.0);
  let f3 = sin(d.x * 6.0 + d.z * 5.0 - ph * 5.0) * sin(d.y * 6.5 + ph * 4.0);
  let fold = f1 * (0.16 + 0.24 * lo + 0.12 * lvl) + f2 * (0.07 + 0.17 * mid) + f3 * (0.015 + 0.08 * hi);
  // speaking: radial pulses — each azimuth follows one band of the OUTPUT
  // spectrum, so syllables throw spikes off the shell; listening: the INPUT
  // level draws the shell inward (the orb leans in to hear)
  let az = fract(atan2(d.z, d.x) / TAU + 0.5);
  let band_v = spec_at(abs(az * 2.0 - 1.0) * 0.85 + 0.04);
  let spk = speak_only();
  let radial = spk * (0.05 * u.audio.y + 0.26 * band_v * band_v * (0.6 + 0.4 * u.audio.y));
  let inward = listen_only() * u.audio.x * (0.07 + 0.05 * (1.0 - band_v));
  let r_mem = 1.0 + fold + radial - inward + (rnd(i, 8u) - 0.5) * 0.012;
  let stripes = 0.5 + 0.5 * sin(fold * 34.0 + ph * 3.0);
  let g_mem = (0.18 + 1.0 * smoothstep(0.55, 1.0, stripes)) * (1.0 + 2.2 * radial);
  let h_mem = 0.34 + 0.36 * stripes;

  // plasma: sparkle dust filling the glass, sheared by the vortex (whole turns
  // per orbit-clock wrap, so nothing jumps; that clock speeds up with thinking)
  let twist = TAU * (4.0 + floor((1.0 - abs(d.y)) * 8.0 + rnd(i, 14u))) * u.clock.y / 60.0;
  let d_pl = vec3<f32>(d.x * cos(twist) - d.z * sin(twist), d.y, d.x * sin(twist) + d.z * cos(twist));
  let r_pl = mix(1.0, pow(rnd(i, 9u), 0.4), 0.5);
  let g_pl = 0.1 + 0.18 * rnd(i, 10u);
  let h_pl = 0.16 + 0.32 * rnd(i, 11u);

  let dir = normalize(d_dust * lk.dust + d * lk.membrane + d_pl * lk.plasma);
  var r = r_dust * lk.dust + r_mem * lk.membrane + r_pl * lk.plasma;
  var gain = g_dust * lk.dust + g_mem * lk.membrane + g_pl * lk.plasma;
  var heat = h_dust * lk.dust + h_mem * lk.membrane + h_pl * lk.plasma;
  // each action kicks the shell outward and lights it up; the unlock blows it wider
  let ev = u.mode_b.w;
  let un = u.vault2.z;
  r = r + 0.12 * ev * sin(PI * (1.0 - ev)) + 0.2 * un * sin(PI * (1.0 - un));
  gain = gain * (1.0 + 0.6 * ev + 0.3 * un);
  heat = heat + 0.16 * ev + 0.08 * un;
  let breathe = 1.0 + 0.022 * sin(u.clock.x * TAU * 15.0 / 60.0) * motion();

  var o: P;
  o.pos = to_view(dir * r * breathe * global_scale());
  o.vel = vec3<f32>(0.0);
  o.heat = heat;
  o.gain = gain;
  o.size = 0.0145 + 0.009 * rnd(i, 12u) * rnd(i, 13u);
  o.depth_cue = 1.0;
  o.lag = 1.0;
  return o;
}

fn p_inner(i: u32) -> P {
  let e = u.audio.z;
  let is_core = rnd(i, 30u) < 0.34;
  let rr = select(0.22 + 0.7 * pow(rnd(i, 31u), 0.55), 0.025 + 0.2 * pow(rnd(i, 31u), 1.7), is_core);
  let axis = sphere_dir(rnd(i, 32u), rnd(i, 33u));
  let e1 = ortho(axis);
  let e2 = cross(axis, e1);
  // whole turns per wrap of each clock, never scaled by the state: the inner
  // cloud spins up while thinking because the spin phase itself runs faster
  let way = select(1.0, -1.0, rnd(i, 36u) > 0.5);
  let cycles = way * select(2.0 + floor(rnd(i, 35u) * 6.0), 4.0 + floor(rnd(i, 35u) * 28.0), is_core);
  let swirl = way * select(1.0, 8.0, is_core);
  let a = rnd(i, 34u) * TAU + TAU * cycles * u.clock.y / 60.0 + swirl * u.clock.w;
  let throb = 1.0 + 0.14 * e * sin(u.clock.x * TAU * 90.0 / 60.0 + rr * 9.0) + 0.12 * u.audio.y + 0.1 * u.audio.x;
  var o: P;
  o.pos = to_view((e1 * cos(a) + e2 * sin(a)) * rr * global_scale() * throb);
  o.vel = to_view(-e1 * sin(a) + e2 * cos(a)) * select(0.0, 0.025 * (0.5 + e) * sign(cycles), is_core);
  let tw = 0.55 + 0.45 * sin(TAU * (25.0 + floor(rnd(i, 37u) * 25.0)) * u.clock.x / 60.0 + rnd(i, 38u) * TAU);
  o.heat = select(0.22 + 0.3 * rnd(i, 39u), 0.7 + 0.3 * (1.0 - rr * 4.0) * min(core_boost(), 1.0), is_core);
  o.gain = select(0.16 + 0.26 * rnd(i, 40u), (0.35 + 0.6 * (1.0 - rr * 4.0)) * core_boost(), is_core) * tw * (0.75 + 0.35 * e);
  o.size = select(0.011 + 0.008 * rnd(i, 41u), 0.012 + 0.008 * rnd(i, 41u), is_core);
  o.depth_cue = select(0.7, 0.2, is_core);
  o.lag = 0.6;
  return o;
}

fn p_wisp(i: u32) -> P {
  let think = max(u.mode_a.z, u.vault.x * 0.6);
  let ph = u.clock.z;
  var p = sphere_dir(rnd(i, 71u), rnd(i, 72u)) * (0.3 + 0.62 * rnd(i, 73u));
  let cycles = 9.0 + floor(rnd(i, 74u) * 10.0);
  let life = fract(u.clock.y * cycles / 60.0 + rnd(i, 75u));
  let step_len = (0.045 + 0.05 * rnd(i, 76u)) * life * (1.0 + 0.8 * think);
  let swirl = 1.0 + 3.2 * think;
  var v = vec3<f32>(0.0, 1.0, 0.0);
  for (var k: i32 = 0; k < 6; k++) {
    v = flow(p * 1.3, ph) * 0.8 + cross(vec3<f32>(0.0, 1.0, 0.0), p) * swirl;
    p = p + v * step_len;
    let l = length(p);
    if (l > 0.97) {
      p = p * (0.97 / l);
    }
  }
  let fade = sin(PI * life);
  var o: P;
  o.pos = to_view(p * global_scale());
  let speed = length(v);
  o.vel = to_view(v / max(speed, 1e-4)) * (0.035 + 0.075 * think) * fade;
  o.heat = 0.55 + 0.35 * rnd(i, 77u);
  o.gain = fade * (0.08 + 1.05 * think + 0.15 * u.mode_b.y) * (0.7 + 0.6 * rnd(i, 78u));
  o.size = 0.013 + 0.007 * rnd(i, 79u);
  o.depth_cue = 0.7;
  o.lag = 0.8;
  return o;
}

fn p_ember(i: u32) -> P {
  let e = u.audio.z;
  let ph = u.clock.z;
  let d = to_view(sphere_dir(rnd(i, 51u), rnd(i, 52u)));
  let cycles = 12.0 + floor(rnd(i, 53u) * 20.0);
  let age = fract(u.clock.y * cycles / 60.0 + rnd(i, 54u));
  let push = (0.25 + 0.55 * rnd(i, 55u)) * (0.6 + 0.55 * e);
  let turb = flow(d * 2.0 + vec3<f32>(0.0, age * 1.5, 0.0), ph);
  // thinking (and the sealed vault) fling sparks tangentially off the rim
  let tangent = normalize(cross(d, vec3<f32>(0.0, 0.0, 1.0)) + vec3<f32>(1e-4, 0.0, 0.0));
  let fling = 0.55 * max(u.mode_a.z, 0.5 * u.vault.x);
  // speaking: an ember spray riding the voice level
  let spray = speak_only() * u.audio.y;
  var vel = d * push * (1.0 + 1.4 * spray) + vec3<f32>(0.0, 0.42, 0.0) * (0.5 + 0.5 * rnd(i, 56u)) + turb * 0.16 + tangent * fling;
  var pos = d * (1.0 + 0.04 * rnd(i, 57u)) + vel * age;
  // listening: sparks stream INTO the orb instead of out of it
  let pull = listen_only() * (0.45 + 0.55 * u.audio.x);
  pos = mix(pos, d * (1.05 + 0.75 * (1.0 - age)) + turb * 0.05 * (1.0 - age), pull);
  vel = mix(vel, -d, pull);
  let quota = 0.28 + 0.5 * clamp(e, 0.0, 1.0) + 0.45 * spray;
  let vis = smoothstep(rnd(i, 58u) - 0.08, rnd(i, 58u) + 0.08, quota);
  var gain = pow(1.0 - age, 1.6) * smoothstep(0.0, 0.07, age) * vis * 1.15;
  var heat = 0.9 - 0.6 * age;
  var streak = 0.03 + 0.05 * e;
  // every action (and the unlock): a radial ember burst (age = 1 - pulse)
  let pulse = pulse_all();
  if (pulse > 0.001 && rnd(i, 59u) < 0.8) {
    let k = 1.0 - pulse;
    let reach = 0.55 + 1.05 * rnd(i, 55u);
    let pb = d * (1.0 + ease_out_cubic(k) * reach) + vec3<f32>(0.0, 0.25 * k * k, 0.0);
    let wb = smoothstep(0.0, 0.05, pulse);
    let from_action = step(u.vault2.z, u.mode_b.w);
    pos = mix(pos, pb, wb);
    vel = mix(vel, d, wb);
    gain = mix(gain, pow(pulse, 1.4) * mix(1.3, 1.7, from_action), wb);
    heat = mix(heat, mix(0.8, 0.9, from_action) - 0.4 * k, wb);
    streak = mix(streak, 0.05 + 0.16 * pulse, wb);
  }
  gain = gain * (1.0 - 0.8 * u.mode_b.x);
  var o: P;
  o.pos = pos * global_scale();
  o.vel = normalize(vel + vec3<f32>(1e-4, 0.0, 0.0)) * streak;
  o.heat = heat;
  o.gain = gain;
  o.size = 0.015 + 0.01 * rnd(i, 60u);
  o.depth_cue = 0.4;
  o.lag = 2.2;
  return o;
}

fn particle(i: u32) -> P {
  let n = max(u32(u.geo.w), 1u);
  let f = (f32(i) + 0.5) / f32(n);
  let n_shell = u32(f32(n) * 0.5);
  if (f < 0.5) {
    return p_shell(i, i, max(n_shell, 1u));
  } else if (f < 0.68) {
    return p_inner(i);
  } else if (f < 0.8) {
    return p_wisp(i);
  }
  return p_ember(i);
}

struct PVsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) local: vec2<f32>,                         // px along / across the streak
  @location(1) @interpolate(flat) shape: vec2<f32>,      // streak half-length (px), sprite radius (px)
  @location(2) @interpolate(flat) color: vec4<f32>,      // premultiplied rgb gain, alpha weight
};

fn project(v: vec3<f32>) -> vec3<f32> {
  let s = CAM / max(CAM - v.z, 0.5);
  return vec3<f32>(u.geo.xy + vec2<f32>(v.x, -v.y) * u.geo.z * s, s);
}

@vertex
fn vs_particle(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> PVsOut {
  var out: PVsOut;
  var p = particle(ii);

  // the vault: dim the seam slabs, light their edges, split the quadrants
  let cf = cross_frame();
  let pa = dot(p.pos, cf.a);
  let pb = dot(p.pos, cf.b);
  let dm = min(abs(pa), abs(pb));
  let sw = seam_width();
  let near = 1.0 - smoothstep(1.1, 1.4, length(p.pos));
  let strength = u.vault2.x * near;
  let gap = smoothstep(sw * 0.45, sw * 1.35, dm);
  let edge = exp(-pow((dm - sw * 1.25) / 0.022, 2.0));
  p.gain = p.gain * mix(1.0, gap, strength) * (1.0 + edge * strength * (0.6 + 2.5 * u.vault.z));
  p.heat = p.heat + edge * strength * (0.2 + 0.4 * u.vault.z);
  p.pos = p.pos + (cf.a * sign_nz(pa) + cf.b * sign_nz(pb)) * SQRT_HALF * u.vault.y;

  // view-space interaction: lean toward the cursor, drag trail, halted stutter
  let lean = vec2<f32>(u.pointer.x, -u.pointer.y) * u.pointer.z;
  p.pos = vec3<f32>(p.pos.xy + lean * 0.075 * (0.65 + 0.35 * p.pos.z), p.pos.z);
  let trail = vec2<f32>(u.extra.x, -u.extra.y);
  let lag = clamp(length(p.pos) - 0.2, 0.0, 1.8) * 0.05 * (0.4 + rnd(ii, 61u)) * p.lag;
  p.pos = vec3<f32>(p.pos.xy - trail * lag, p.pos.z);
  p.vel = p.vel + vec3<f32>(trail * lag * 0.6, 0.0);
  let halt = u.mode_b.x;
  if (halt > 0.01 && rnd(ii, 62u) < 0.5) {
    let s = u32(u.clock2.z);
    let jit = vec3<f32>(rnd(ii, s * 3u + 101u) - 0.5, rnd(ii, s * 3u + 102u) - 0.5, rnd(ii, s * 3u + 103u) - 0.5);
    p.pos = p.pos + jit * 0.12 * halt;
  }
  // sealed: a few particles crackle (flicker hard at 12 Hz)
  let sealed = u.vault.x;
  if (sealed > 0.01 && rnd(ii, 66u) < 0.12) {
    let s = u32(u.clock2.z);
    p.gain = p.gain * mix(1.0, step(0.6, rnd(ii, s + 307u)) * 3.0, sealed);
  }
  // entrance: a scattered cloud converging, fading in
  let appear = u.clock2.w;
  let scatter = (1.0 - ease_out_cubic(appear)) * 0.7;
  p.pos = p.pos + (vec3<f32>(rnd(ii, 63u), rnd(ii, 64u), rnd(ii, 65u)) - 0.5) * scatter;

  // depth shading: the far hemisphere dims, the limb glows (Fresnel-like)
  let rl = max(length(p.pos), 1e-4);
  let facing = p.pos.z / rl;
  let rim = 1.0 - abs(facing);
  let depth = mix(1.0, (0.38 + 0.62 * (facing * 0.5 + 0.5)) * (0.72 + 0.75 * rim * rim * rim), p.depth_cue);

  let edge_r = length(p.pos.xy);
  let extent = max(u.extra.w, 1.0);
  var gain = p.gain * depth * u.look.x * smoothstep(0.0, 0.35, appear) * (1.0 - smoothstep(extent * 0.72, extent * 0.95, edge_r));
  let head = project(p.pos);
  let tail = project(p.pos - p.vel);
  let axis = head.xy - tail.xy;
  let len_px = length(axis);
  let want_px = p.size * u.geo.z * head.z * u.look.y;
  let w_px = max(want_px, MIN_PX);
  gain = gain * (want_px * want_px) / (w_px * w_px);
  // a streak spreads its light along its length
  gain = gain * w_px / (w_px + len_px * 0.35);
  if (u.f_base.w > 0.5) {
    gain = gain * 0.55;
  }

  if (gain < 0.0004) {
    out.pos = vec4<f32>(-2.0, -2.0, 0.0, 1.0);
    out.local = vec2<f32>(0.0);
    out.shape = vec2<f32>(0.0, 1.0);
    out.color = vec4<f32>(0.0);
    return out;
  }

  let dir = select(vec2<f32>(1.0, 0.0), axis / max(len_px, 1e-4), len_px > 0.05);
  let perp = vec2<f32>(-dir.y, dir.x);
  let half_len = len_px * 0.5;
  let reach = w_px * 2.4;
  let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u)) * 2.0 - 1.0;
  let local = vec2<f32>(corner.x * (half_len + reach), corner.y * reach);
  let centre = (head.xy + tail.xy) * 0.5;
  let px = centre + dir * local.x + perp * local.y;
  out.pos = vec4<f32>(px.x * u.res.z * 2.0 - 1.0, 1.0 - px.y * u.res.w * 2.0, 0.0, 1.0);
  out.local = local;
  out.shape = vec2<f32>(half_len, w_px);
  let c = ramp(p.heat, ice_at(rl)) * gain * u.f_deep.w;
  let lum = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
  out.color = vec4<f32>(c, min(lum * 0.2, 0.45));
  return out;
}

@fragment
fn fs_particle(in: PVsOut) -> @location(0) vec4<f32> {
  let half_len = in.shape.x;
  let w = max(in.shape.y, 1e-3);
  let da = max(abs(in.local.x) - half_len, 0.0);
  let d2 = (da * da + in.local.y * in.local.y) / (w * w);
  let core = exp(-d2 * 2.3);
  let fall = max(1.0 - d2 / 5.76, 0.0);
  let tail = fall * fall * 0.09;
  // streaks are brightest at their head (the leading end, +x)
  let along = select(1.0, mix(0.22, 1.0, clamp(in.local.x / max(half_len, 1e-3) * 0.5 + 0.5, 0.0, 1.0)), half_len > 0.35);
  let k = (core + tail) * along;
  var rgb = in.color.rgb * k;
  if (u.f_hot.w > 0.5) {
    rgb = pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
  }
  return vec4<f32>(rgb, in.color.a * k);
}

// ----------------------------------------------------------------- halo ---
// One quad around the orb, drawn under the particles: aura, glassy Fresnel
// shell, molten / electric surface with the vault seams, volumetric flame
// ribbons (ray-marched, inside the sphere only), rim crackle, white-hot heart
// with a star glint, anamorphic flare, action shockwaves + rim flashes, the
// hold-to-confirm ring and the halted alarm. Premultiplied: rgb is light,
// alpha is the optional dark backing.

struct HVsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) px: vec2<f32>,
};

@vertex
fn vs_halo(@builtin(vertex_index) vi: u32) -> HVsOut {
  var out: HVsOut;
  let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u)) * 2.0 - 1.0;
  let ext = max(u.geo.z, 1.0) * max(u.extra.w, 1.0);
  let px = u.geo.xy + corner * ext;
  out.pos = vec4<f32>(px.x * u.res.z * 2.0 - 1.0, 1.0 - px.y * u.res.w * 2.0, 0.0, 1.0);
  out.px = px;
  return out;
}

// Anti-aliased band |d - r| < half (all in orb radii; aa = one pixel).
fn band(d: f32, r: f32, half: f32, aa: f32) -> f32 {
  return 1.0 - smoothstep(half, half + aa, abs(d - r));
}

// Mask of `count` evenly spaced spokes `width_px` wide at radius `d`.
fn spokes(turn: f32, count: f32, offset: f32, d: f32, width_px: f32) -> f32 {
  let f = fract(turn * count + offset);
  let dist_px = min(f, 1.0 - f) / count * TAU * d * u.geo.z;
  return 1.0 - smoothstep(width_px * 0.5, width_px * 0.5 + 1.0, dist_px);
}

// Arc mask centred at turn `c` with half-length `half` (turns).
fn arc(turn: f32, c: f32, half: f32, d: f32) -> f32 {
  let x = abs(fract(turn - c + 0.5) - 0.5);
  let px = (x - half) * TAU * d * u.geo.z;
  return 1.0 - smoothstep(0.0, 1.0, px);
}

@fragment
fn fs_halo(in: HVsOut) -> @location(0) vec4<f32> {
  let R = max(u.geo.z, 1.0);
  let rel = (in.px - u.geo.xy) / R;
  let d = length(rel);
  let aa = 1.0 / R;
  let gs = global_scale();
  let gs2 = gs * gs;
  let e = u.audio.z;
  let t = u.clock.x;
  let ph = u.clock.z;
  let listen = u.mode_a.y;
  let think = u.mode_a.z;
  let exec = u.mode_a.w;
  let halt = u.mode_b.x;
  let speak = u.mode_b.y;
  let progress = u.mode_b.z;
  let pulse = pulse_all();
  let lvl = level();
  let appear = u.clock2.w;
  let shown = smoothstep(0.0, 0.5, appear);
  let extent = max(u.extra.w, 1.0);
  let sealed = u.vault.x;
  let lk = looks();

  // the vault: which quadrant this pixel belongs to once the quadrants split
  let cf = cross_frame();
  let a2 = normalize(cf.a.xy + vec2<f32>(1e-5, 0.0));
  let b2 = normalize(cf.b.xy + vec2<f32>(0.0, 1e-5));
  let pv = vec2<f32>(rel.x, -rel.y);
  let qa = sign_nz(dot(pv, a2));
  let qb = sign_nz(dot(pv, b2));
  let ps = pv - (a2 * qa + b2 * qb) * SQRT_HALF * u.vault.y;
  let valid = select(0.0, 1.0, sign_nz(dot(ps, a2)) == qa && sign_nz(dot(ps, b2)) == qb);
  let dq = length(ps);
  let ice_px = ice_at(dq);
  let strength = u.vault2.x;
  let flash = u.vault.z;
  let sw = seam_width();

  var light = vec3<f32>(0.0);

  // aura: the wide glow that floods the surroundings
  light = light + ramp(0.45, ice_px) * exp(-d / (0.34 * gs)) * (0.03 + 0.035 * e + 0.04 * lvl);
  light = light + ramp(0.0, ice_px) * exp(-d * d / (0.85 * gs2)) * (0.03 + 0.03 * e);

  // the sphere body (per quadrant): glass, molten / electric surface, seams, flames
  let inside = (1.0 - smoothstep(gs - aa, gs + aa, dq)) * valid;
  let nz = sqrt(max(1.0 - dq * dq / gs2, 0.0));
  let rim_flash = u.mode_b.w * (0.6 + 0.8 * exec) + u.pointer.w * 0.8 + u.vault2.z * 0.35 + flash * 0.25;
  let glass = 0.22 + 0.9 * lk.plasma + 0.35 * lk.membrane + 0.5 * sealed;
  let lean_dir = vec2<f32>(u.pointer.x, u.pointer.y);
  let lean_glow = 1.0 + 0.8 * u.pointer.z * max(dot(normalize(rel + vec2<f32>(1e-4, 0.0)), lean_dir), 0.0);
  let fres = pow(1.0 - nz, 3.0) * inside;
  let edge = exp(-pow((dq - gs) / (0.016 + 1.2 * aa), 2.0)) * valid;
  light = light + ramp(0.66, ice_px) * (fres * 0.5 + edge * 0.55) * glass * lean_glow * (1.0 + 1.3 * rim_flash);
  if (inside > 0.0) {
    let nv = vec3<f32>(ps.x / gs, ps.y / gs, nz);
    let q = to_orb(nv);
    // seams on the surface: dark slabs with glowing edges
    let dm = min(abs(dot(nv, cf.a)), abs(dot(nv, cf.b)));
    let gap = mix(1.0, smoothstep(sw * 0.5, sw * 1.3, dm), strength);
    let seam_edge = exp(-pow((dm - sw * 1.2) / (0.012 + 1.5 * aa), 2.0)) * strength;
    // molten: flowing lava plates with hot cracks
    let w1 = wnoise(q * 2.4, ph);
    let w2 = wnoise(q * 5.2 + vec3<f32>(w1 * 0.7), 2.0 * ph);
    let cracks = pow(1.0 - min(abs(w2) * 1.25, 1.0), 9.0);
    let plates = smoothstep(-0.5, 0.7, w1);
    let lava_heat = 0.1 + 0.26 * (1.0 - plates) + 0.5 * cracks;
    let molten = u.f_white.w * (1.0 - sealed) * (1.0 - 0.85 * lk.plasma);
    let lava = ramp_fire(lava_heat) * (0.03 + 0.12 * (1.0 - plates) + 0.42 * cracks) * pow(nz, 0.5) * molten;
    // sealed: electric filaments racing over the shell
    let s_e = wisp_field(q * 1.25 + vec3<f32>(0.0, 0.0, 0.0), 2.0 * ph);
    let electric = ramp_ice(0.4 + 0.45 * s_e) * (0.04 + 0.42 * s_e) * (0.4 + 0.6 * pow(1.0 - nz, 1.5)) * max(sealed, 0.35 * ice_px);
    let surface = mix(lava, electric, ice_px);
    light = light + surface * gap * inside;
    light = light + ramp(0.78, ice_px) * seam_edge * inside * (0.3 + 0.35 * sealed + 1.2 * flash);
    light = light + ramp(0.0, ice_px) * inside * (0.035 + 0.09 * lk.plasma) * glass * gap;
    let spec = pow(max(dot(nv, normalize(vec3<f32>(-0.5, 0.62, 0.6))), 0.0), 36.0) * inside;
    light = light + ramp(1.0, ice_px) * spec * 0.22 * glass;

    // flame ribbons inside the glass: a short ray-march through the quadrant
    let wisp_gain = 0.03 + 0.04 * e + 1.25 * lk.plasma + 0.12 * speak + 0.35 * sealed;
    let zf = gs * nz;
    let jitter = rnd(u32(in.px.x) + u32(in.px.y) * 8192u, 7u);
    var acc = 0.0;
    for (var k: i32 = 0; k < 6; k++) {
      let z = mix(zf, -zf, (f32(k) + jitter) / 6.0);
      let v = vec3<f32>(ps.x, ps.y, z) / gs;
      let dms = min(abs(dot(v, cf.a)), abs(dot(v, cf.b)));
      let slab = mix(1.0, smoothstep(sw * 0.5, sw * 1.4, dms), strength);
      let front = 0.55 + 0.45 * (z / max(zf, 1e-4) * 0.5 + 0.5);
      acc = acc + wisp_field(to_orb(v), ph) * front * slab;
    }
    acc = acc * nz / 3.0;
    light = light + ramp(0.4 + 0.58 * min(acc * 1.5, 1.0), ice_px) * acc * (0.6 + 2.4 * acc) * wisp_gain * inside;
  }

  // sealed: lightning crackling around the rim (a new pattern every 1/14 s)
  let crackle = u.e_deep.w * sealed;
  if (crackle > 0.001 && dq > gs * 0.85 && dq < gs * 1.35) {
    let theta = atan2(ps.y, ps.x);
    let seed = u.clock2.y;
    let f = wnoise(vec3<f32>(cos(theta) * 3.2, sin(theta) * 3.2, seed * 0.613 + (dq - gs) * 5.0), 0.0);
    let bolt = pow(1.0 - min(abs(f) * 2.2, 1.0), 10.0);
    let gate = step(0.35, rnd(u32(theta * 6.0 + 20.0), u32(seed) + 9u));
    let fall = exp(-max(dq - gs, 0.0) / 0.09) * smoothstep(gs * 0.85, gs, dq);
    light = light + ramp(0.9, 1.0) * bolt * fall * gate * crackle * 1.8 * valid;
  }

  // white-hot heart (exposed between split quadrants) + inner glow + star glint
  let heart = exp(-d * d / (0.018 * gs2));
  let inner = exp(-d * d / (0.12 * gs2));
  let ice_c = ice_at(0.0);
  let cb = core_boost();
  light = light + ramp(0.75 + 0.25 * min(cb, 1.0), ice_c) * heart * (0.08 + 0.55 * cb + 0.25 * u.audio.y + 0.2 * u.audio.x + 0.3 * pulse + 0.7 * u.vault.y);
  light = light + ramp(0.62, ice_c) * inner * (0.02 + 0.06 * cb + 0.2 * u.vault.y);
  let glint = exp(-rel.x * rel.x / 0.00035) * exp(-abs(rel.y) / 0.22);
  light = light + ramp(1.0, ice_c) * glint * (0.04 + 0.12 * cb + 0.2 * lvl + 0.3 * pulse);

  // anamorphic flare: a razor-thin horizontal streak through the core
  let flare = u.look.z * (0.08 + 0.45 * listen + 0.5 * speak + 0.2 * think + 1.3 * pulse + 0.7 * lvl + 0.25 * sealed) * (1.0 - 0.7 * halt);
  let fy = rel.y;
  let fx = abs(rel.x);
  let width = 0.011 + 0.008 * min(flare, 1.5);
  let streak = exp(-fy * fy / (width * width)) * exp(-fx / (0.3 + 0.5 * min(flare, 1.5)));
  let haze = exp(-fy * fy / 0.018) * exp(-fx / 0.8) * 0.07;
  let edge_fade = 1.0 - smoothstep(extent * 0.78, extent * 0.97, fx);
  light = light + mix(ramp(1.0, ice_c), ramp(0.8, ice_c), smoothstep(0.0, 1.0, fx)) * (streak + haze) * flare * edge_fade;

  // actions (and the unlock): a shockwave with a trailing echo
  if (pulse > 0.001) {
    let k = 1.0 - pulse;
    let rs = gs * (1.0 + ease_out_cubic(k) * 0.72);
    let wave = exp(-pow((d - rs) / (0.018 + 0.06 * k), 2.0));
    let echo = exp(-pow((d - gs * (1.0 + ease_out_cubic(k * 0.7) * 0.42)) / (0.012 + 0.03 * k), 2.0));
    let fade = 1.0 - smoothstep(extent * 0.8, extent * 0.98, d);
    let gain = mix(0.55, 1.0, step(u.vault2.z, u.mode_b.w));
    light = light + mix(ramp(0.95, ice_px), ramp(0.5, ice_px), k) * (wave * 1.0 + echo * 0.45) * pulse * fade * gain;
  }

  // a reply begins: one wide ring rolls off the orb (the HUD tracks the
  // speaking weight's rising edge), then the voice spectrum ripples its rim
  let reply = u.e_base.w;
  if (reply > 0.001) {
    let k = 1.0 - reply;
    let rs = gs * (1.0 + ease_out_cubic(k) * 1.1);
    let ring = exp(-pow((d - rs) / (0.022 + 0.05 * k), 2.0));
    let fade = 1.0 - smoothstep(extent * 0.8, extent * 0.98, d);
    light = light + ramp(0.85, ice_px) * ring * reply * reply * 1.3 * fade;
  }
  let spk_rim = speak_only();
  if (spk_rim > 0.01) {
    let az = fract(atan2(rel.y, rel.x) / TAU + 0.5);
    let bv = spec_at(abs(az * 2.0 - 1.0) * 0.85 + 0.04);
    let rr = gs * (1.02 + 0.16 * bv);
    let rim = exp(-pow((d - rr) / 0.02, 2.0)) * bv;
    light = light + ramp(0.9, ice_px) * rim * spk_rim * (0.35 + 0.9 * u.audio.y);
  }

  // ornaments (overlay only): hold-to-confirm ring and the halted alarm
  let turn = fract(atan2(rel.x, -rel.y) / TAU + 1.0);
  let orn = u.look.w * shown;
  if (orn > 0.001) {
    let hold_w = max(u.alert.w, step(0.0005, progress));
    if (hold_w > 0.001) {
      let hr = min(1.56, extent - 0.1);
      let gaps = 1.0 - spokes(turn, 48.0, 0.0, d, 1.6);
      let ring_band = band(d, hr, 0.022, aa);
      let filled = step(turn, progress);
      let beat = 0.55 + 0.45 * sin(t * TAU * 90.0 / 60.0);
      let track = mix(u.f_base.rgb, u.alert.rgb, 0.55) * ring_band * gaps * (0.14 + 0.2 * beat) * hold_w;
      let fill = mix(u.f_base.rgb, u.f_white.rgb, 0.35) * ring_band * gaps * filled * 1.7;
      let head = arc(turn, progress, 0.004, d) * band(d, hr, 0.045, aa) * step(0.001, progress) * step(progress, 0.999);
      light = light + (track + fill + u.f_white.rgb * head * 2.2) * orn;
    }
    if (halt > 0.001) {
      let hr = min(1.46, extent - 0.15);
      let dash = 1.0 - spokes(turn, 24.0, 0.5, d, 5.0 * d * R / 24.0);
      let blink = 0.35 + 0.65 * step(0.5, fract(t * 2.0));
      light = light + u.alert.rgb * band(d, hr, 0.014, aa) * dash * blink * halt * 1.5 * orn;
    }
  }
  if (halt > 0.001) {
    light = light + u.alert.rgb * exp(-d * d / (0.3 * gs2)) * 0.3 * halt;
  }

  // entrance flash: a ring of light as the cloud locks into the sphere
  let enter = smoothstep(0.45, 0.8, appear) * (1.0 - smoothstep(0.8, 1.0, appear));
  light = light + ramp(0.9, ice_px) * exp(-pow((d - gs * 1.03) / 0.03, 2.0)) * enter * 0.9;

  // stay inside the halo quad / overlay window
  let window_fade = 1.0 - smoothstep(extent * 0.9, extent, d);
  light = light * shown * window_fade;
  let backing = u.extra.z * (1.0 - smoothstep(0.42 * gs, 1.62 * gs, d)) * shown;
  var rgb = light * u.f_deep.w;
  if (u.f_base.w > 0.5) {
    rgb = rgb * 0.6;
  }
  if (u.f_hot.w > 0.5) {
    rgb = pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
  }
  return vec4<f32>(rgb, backing);
}

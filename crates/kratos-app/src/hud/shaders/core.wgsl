// KRATOS · core.wgsl — HUD Mark II arc / neural core.
//
// One full-screen pass into the premultiplied HDR scene (`SCENE_FORMAT`).
// Layers, inner → outer, each on its own parallax depth:
//   plasma heart glow (the particle orb itself is drawn on top by orb.rs),
//   emitter collar, mechanical iris, per-core CPU cells, counter-rotating tick
//   ring, memory / disk / network arcs with glowing heads, 96-bar FFT ring with
//   a rippling reflection, polar CPU-history spline, bezel, frame + vernier,
//   dash rings, gimbal orbits lit front/back in 3D, confirm hold ring,
//   perspective ground rings with a radar sweep, drifting particles, embers
//   rising across the whole frame, lightning, the halted hex lock lattice +
//   alarm, and the presentation lock: a cold electric-blue sealed vault with a
//   four-quadrant cross that splits open into molten fire on unlock.
//
// Conventions: physical pixels (origin top-left, +y down); angles clockwise
// from 12 o'clock; every edge is box-filtered analytically over ~1 px using
// distances in px (no derivatives, so it stays valid inside the distance-band
// branches that keep the pass cheap). HDR (> 1) only for hot cores and heads.

struct CoreParams {
  res: vec4<f32>,          // width, height, 1/width, 1/height
  time: vec4<f32>,         // seconds (wraps hourly), dt, frame, transparent window (0/1)
  center: vec4<f32>,       // core centre x, y (px), outer telemetry radius (px), DPI scale
  parallax: vec4<f32>,     // cursor offset -1..1 (xy), strength px at depth 1, ground tilt (rad)
  mode_a: vec4<f32>,       // idle, listening, thinking, executing
  mode_b: vec4<f32>,       // halted, speaking, confirm open, confirm hold progress
  audio: vec4<f32>,        // mic level, output level, voice session, cadence
  telem: vec4<f32>,        // cpu, memory, disk, network (0..1)
  color_a: vec4<f32>,      // primary accent rgb + intensity
  color_b: vec4<f32>,      // secondary accent rgb + intensity
  color_alert: vec4<f32>,  // alert rgb + alarm pulse
  backdrop: vec4<f32>,     // opaque backdrop rgb, veil alpha (transparent mode)
  spectrum: array<vec4<f32>, 12>,
  cores: array<vec4<f32>, 8>,
  history: array<vec4<f32>, 16>,
  misc: vec4<f32>,         // logical cores, feed pulse, memory pulse, reduced motion
  lock: vec4<f32>,         // sealed 1→0, unlock flash, directive shockwave, seconds since lock change
};

// Integrated on the CPU by core.rs: rotations that stop when halted, align
// when executing / authorising, and freeze under reduced motion.
struct CoreMotion {
  spin_a: vec4<f32>,  // iris, cpu ring, tick ring, bezel (rad)
  spin_b: vec4<f32>,  // dash ring, radar sweep, gimbal precession (rad), particle drift (rows)
  axis_x: vec4<f32>,  // core-plane x axis (xyz), perspective focal length (px)
  axis_y: vec4<f32>,  // core-plane y axis (xyz), ember rise phase (cells, wraps at 256)
  axis_n: vec4<f32>,  // core-plane normal (xyz), mode-change rim flash
};

@group(0) @binding(0) var<uniform> u: CoreParams;
@group(0) @binding(1) var<uniform> m: CoreMotion;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;
const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
// The sealed vault is deliberately palette-independent: cold electric blue.
const SEALED_A: vec3<f32> = vec3<f32>(0.035, 0.30, 1.0);
const SEALED_B: vec3<f32> = vec3<f32>(0.50, 0.82, 1.0);

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
  let x = f32(i32(index & 1u) * 4 - 1);
  let y = f32(i32(index >> 1u) * 4 - 1);
  return vec4<f32>(x, y, 0.0, 1.0);
}

// ---------------------------------------------------------------- helpers ---

struct Ctx {
  t: f32,
  s: f32,
  big_r: f32,
  acc: vec3<f32>,
  acc2: vec3<f32>,
  alert: vec3<f32>,
  hot: vec3<f32>,
  idle: f32,
  listen: f32,
  think: f32,
  exec: f32,
  halt: f32,
  speak: f32,
  confirm: f32,
  hold: f32,
  mic: f32,
  cad: f32,
  cpu: f32,
  mem: f32,
  disk: f32,
  net: f32,
  pulse: f32,
  mpulse: f32,
  still: f32,   // 1 - reduced motion
  alarm: f32,
  activity: f32,
  sealed: f32,
  unlock: f32,
  directive: f32,
  flash: f32,
};

fn pcg(v: u32) -> u32 {
  let state = v * 747796405u + 2891336453u;
  let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
  return (word >> 22u) ^ word;
}

fn h01(v: u32) -> f32 {
  return f32(pcg(v) >> 8u) * (1.0 / 16777216.0);
}

fn h2(a: i32, b: i32) -> u32 {
  return pcg(pcg(bitcast<u32>(a)) + bitcast<u32>(b) * 0x9E3779B9u);
}

fn vnoise(x: f32, seed: u32) -> f32 {
  let i = floor(x);
  let f = x - i;
  let w = f * f * (3.0 - 2.0 * f);
  let a = h01(bitcast<u32>(i32(i)) ^ seed);
  let b = h01(bitcast<u32>(i32(i) + 1) ^ seed);
  return mix(a, b, w);
}

fn vnoise2(p: vec2<f32>) -> f32 {
  let i = floor(p);
  let f = p - i;
  let w = f * f * (3.0 - 2.0 * f);
  let ix = i32(i.x);
  let iy = i32(i.y);
  let a = h01(h2(ix, iy));
  let b = h01(h2(ix + 1, iy));
  let c = h01(h2(ix, iy + 1));
  let d = h01(h2(ix + 1, iy + 1));
  return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}

// Box-filtered coverage of the interval [lo, hi] by a 1.2 px footprint at x (px).
fn band(x: f32, lo: f32, hi: f32) -> f32 {
  return clamp(min(hi, x + 0.6) - max(lo, x - 0.6), 0.0, 1.2) * (1.0 / 1.2);
}

// Coverage of a line of half width hw at signed distance d (px).
fn line(d: f32, hw: f32) -> f32 {
  return band(d, -hw, hw);
}

fn halo(d: f32, w: f32) -> f32 {
  let x = d / w;
  return exp(-x * x);
}

// Angle a (rad) measured clockwise from `start`, in [0, TAU).
fn from_start(a: f32, start: f32) -> f32 {
  let x = a - start;
  return x - TAU * floor(x / TAU);
}

fn wrap_pi(a: f32) -> f32 {
  return a - TAU * floor((a + PI) / TAU);
}

// Arc distance (px at radius r) from angle a to the nearest of n spokes at `phase`.
fn spoke_dist(a: f32, n: f32, phase: f32, r: f32) -> f32 {
  let f = (a - phase) * n / TAU;
  return abs(f - round(f)) * (TAU / n) * r;
}

// Coverage of the clockwise arc [start, start + span] at angle a, radius r.
fn arc_cov(a: f32, start: f32, span: f32, r: f32) -> f32 {
  let pos = from_start(a, start);
  return min(band(pos * r, 0.0, span * r) + band((pos - TAU) * r, 0.0, span * r), 1.0);
}

fn polar_dir(a: f32) -> vec2<f32> {
  return vec2<f32>(sin(a), -cos(a));
}

fn angle_of(q: vec2<f32>) -> f32 {
  return atan2(q.x, -q.y);
}

fn spec_at(i: i32) -> f32 {
  let k = clamp(i, 0, 47);
  return clamp(u.spectrum[k / 4][k % 4], 0.0, 1.0);
}

fn core_at(i: i32) -> f32 {
  let k = clamp(i, 0, 31);
  return clamp(u.cores[k / 4][k % 4], 0.0, 1.0);
}

fn hist_at(i: i32) -> f32 {
  let k = clamp(i, 0, 63);
  return clamp(u.history[k / 4][k % 4], 0.0, 1.0);
}

// Pixel offset from the core centre → coordinates on the (cursor-tilted) core plane.
fn core_plane(d: vec2<f32>) -> vec2<f32> {
  let f = max(m.axis_x.w, 1.0);
  let n = m.axis_n.xyz;
  let dir = vec3<f32>(d, f);
  let den = dot(n, dir);
  let t = f * n.z / select(den, 1e-3, abs(den) < 1e-3);
  let hit = vec3<f32>(0.0, 0.0, -f) + dir * t;
  return vec2<f32>(dot(hit, m.axis_x.xyz), dot(hit, m.axis_y.xyz));
}

// iq's isosceles trapezoid: half widths at y = -he (wb) and y = +he (wt).
fn sd_trapezoid(p_in: vec2<f32>, wb: f32, wt: f32, he: f32) -> f32 {
  let k1 = vec2<f32>(wt, he);
  let k2 = vec2<f32>(wt - wb, 2.0 * he);
  let p = vec2<f32>(abs(p_in.x), p_in.y);
  let ca = vec2<f32>(p.x - min(p.x, select(wt, wb, p.y < 0.0)), abs(p.y) - he);
  let cb = p - k1 + k2 * clamp(dot(k1 - p, k2) / dot(k2, k2), 0.0, 1.0);
  let sg = select(1.0, -1.0, cb.x < 0.0 && ca.y < 0.0);
  return sg * sqrt(min(dot(ca, ca), dot(cb, cb)));
}

fn sd_round_box(p: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
  let d = abs(p) - h + vec2<f32>(r, r);
  return length(max(d, vec2<f32>(0.0, 0.0))) + min(max(d.x, d.y), 0.0) - r;
}

// Catmull-Rom value and derivative between p1 and p2.
fn catmull(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> vec2<f32> {
  let a = -0.5 * p0 + 1.5 * p1 - 1.5 * p2 + 0.5 * p3;
  let b = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
  let c = -0.5 * p0 + 0.5 * p2;
  let v = ((a * t + b) * t + c) * t + p1;
  let dv = (3.0 * a * t + 2.0 * b) * t + c;
  return vec2<f32>(v, dv);
}

// ------------------------------------------------------------- 1. heart ---

fn heart(c: Ctx, q: vec2<f32>) -> vec3<f32> {
  let r = length(q);
  let rn = r / c.big_r;
  if (rn > 0.75) {
    return vec3<f32>(0.0);
  }
  let live = 1.0 - c.halt;
  let breathe = 1.0 + 0.09 * sin(c.t * 1.6) * live * c.still + 0.55 * c.cad + 0.7 * c.pulse;
  let surge = 1.7 + 1.2 * c.speak * c.cad + 0.9 * c.listen * c.mic + 0.5 * c.think;
  let alarmed = mix(1.0, 0.5 + 0.9 * c.alarm, c.halt);
  var col = c.hot * exp(-pow(rn / 0.085, 2.0)) * surge * breathe * alarmed;
  col += mix(c.acc, c.acc2, 0.3) * exp(-pow(rn / 0.17, 2.0)) * 0.48 * breathe * alarmed;
  col += c.acc * exp(-rn * 6.5) * 0.16 * (1.0 + c.cad);
  // plasma corona: radial streamers just outside the orb, streaming outward
  let dir = q / max(r, 1e-3);
  let flow = c.t * c.still;
  let n1 = vnoise2(dir * 3.3 + vec2<f32>(rn * 5.0 - flow * 0.55, flow * 0.11));
  let n2 = vnoise2(dir * 7.1 + vec2<f32>(rn * 9.0 - flow * 0.9, 3.7));
  let fil = pow(clamp(n1 * 0.7 + n2 * 0.45, 0.0, 1.0), 4.0) * exp(-pow((rn - 0.175) / 0.065, 2.0));
  col += mix(c.acc, c.hot, 0.35) * fil * (1.1 + 1.8 * c.cad + 1.4 * c.think + 0.8 * c.exec) * alarmed * (1.0 - 0.7 * c.sealed);
  // molten fire licking up around the heart once unsealed (flames rise in screen space)
  let fire = (1.0 - c.sealed) * (1.0 - 0.6 * c.halt);
  if (fire > 0.01 && rn < 0.5) {
    let fq = q / c.big_r;
    let up = clamp(-fq.y / max(rn, 1e-3), -1.0, 1.0);
    let fl = vnoise2(fq * 9.0 + vec2<f32>(0.0, flow * 1.5)) * 0.62 + vnoise2(fq * 21.0 + vec2<f32>(3.1, flow * 2.9)) * 0.38;
    let shell = exp(-pow((rn - 0.2 - 0.03 * up) / (0.055 + 0.03 * max(up, 0.0)), 2.0));
    let flames = pow(clamp(fl * 1.35 - 0.3, 0.0, 1.0), 2.2) * shell * (0.8 + 0.5 * max(up, 0.0));
    let ramp = mix(c.acc * 0.7, mix(c.hot, vec3<f32>(1.0, 0.93, 0.75), 0.55), flames);
    col += ramp * flames * (1.6 + 1.4 * c.cad + 1.2 * c.unlock + 0.6 * c.exec) * fire;
  }
  // sealed: a crisp electric skin instead of fire
  col += c.acc2 * (line(r - 0.183 * c.big_r, 1.1 * c.s) * 1.3 + halo(r - 0.183 * c.big_r, 6.0 * c.s) * 0.5) * c.sealed;
  return col;
}

// ------------------------------------------------ 1a. wavy energy shell ---

// Three luminous membranes wobbling around the heart; the voice cadence and
// thinking whip them outward (the particle-membrane look of the orb refs).
fn shell(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  if (r < 0.15 * rr || r > 0.34 * rr) {
    return vec3<f32>(0.0);
  }
  let energy = 0.35 + 0.9 * c.cad + 0.5 * c.think + 0.4 * c.exec + 0.8 * c.unlock;
  let tt = c.t * c.still;
  var col = vec3<f32>(0.0);
  for (var k: i32 = 0; k < 3; k = k + 1) {
    let fk = f32(k);
    let amp = (0.008 + 0.022 * energy) * rr;
    let wob = sin(a * (3.0 + fk) + tt * (1.1 + 0.4 * fk) + fk * 2.1) * 0.6 + sin(a * (7.0 - fk) - tt * (1.7 - 0.3 * fk)) * 0.4;
    let rc = (0.2 + 0.012 * fk) * rr + amp * wob;
    let thick = (0.35 + 0.5 * (0.5 + 0.5 * sin(a * 2.0 + tt * 0.8 + fk))) * c.s;
    let lit = 0.55 + 0.45 * sin(a * (2.0 + fk) - tt * (2.3 + fk));
    col += mix(c.acc, c.hot, 0.35 + 0.2 * fk) * (line(r - rc, thick) * 0.9 + halo(r - rc, 4.0 * c.s) * 0.18) * lit;
  }
  return col * (1.0 - 0.75 * c.sealed) * min(energy, 1.4);
}

// ----------------------------------------------------- 1b. emitter collar ---

fn emitter(c: Ctx, r: f32, a: f32, spin: f32) -> vec3<f32> {
  let rr = c.big_r;
  let r0 = 0.198 * rr;
  let r1 = 0.213 * rr;
  if (r < r0 - 10.0 * c.s || r > r1 + 10.0 * c.s) {
    return vec3<f32>(0.0);
  }
  let notch = spoke_dist(a, 6.0, -spin, r);
  let open = band(notch, 2.6 * c.s, 1e5);
  var col = mix(c.acc, c.hot, 0.35) * (line(r - r0, 0.55 * c.s) * 0.95 + line(r - r1, 0.4 * c.s) * 0.45) * open;
  let stud_d = spoke_dist(a, 24.0, -spin, r);
  col += c.acc2 * band(r, r0 + 2.4 * c.s, r1 - 2.4 * c.s) * line(stud_d, 0.8 * c.s) * 0.55;
  col += c.acc * halo(r - (r0 + r1) * 0.5, 7.0 * c.s) * 0.10;
  return col;
}

// ------------------------------------------------------ 2. mechanical iris ---

fn iris(c: Ctx, q: vec2<f32>, r: f32, a: f32, spin: f32) -> vec3<f32> {
  let rr = c.big_r;
  let wsum = max(c.idle + c.listen + c.think + c.exec + c.halt + c.speak, 1e-3);
  let w = vec4<f32>(c.idle, c.listen, c.think, c.exec) / wsum;
  let wb = vec2<f32>(c.halt, c.speak) / wsum;
  let r0 = (dot(w, vec4<f32>(0.236, 0.272, 0.240, 0.232)) + dot(wb, vec2<f32>(0.190, 0.252)) + 0.25 * (1.0 - dot(w, vec4<f32>(1.0)) - wb.x - wb.y)) * rr;
  let r1 = (dot(w, vec4<f32>(0.346, 0.364, 0.352, 0.352)) + dot(wb, vec2<f32>(0.326, 0.356)) + 0.35 * (1.0 - dot(w, vec4<f32>(1.0)) - wb.x - wb.y)) * rr;
  let open = dot(w, vec4<f32>(0.78, 0.50, 0.66, 0.95)) + dot(wb, vec2<f32>(1.0, 0.68)) + 0.78 * (1.0 - dot(w, vec4<f32>(1.0)) - wb.x - wb.y);
  if (r < r0 - 0.035 * rr || r > r1 + 0.035 * rr) {
    return vec3<f32>(0.0);
  }
  let n = 10.0;
  let sector = TAU / n;
  let k = round((a - spin) / sector);
  let ki = ((i32(k) % 10) + 10) % 10;
  let seed = f32(ki);
  let jitter = c.think * c.still;
  let sc_a = (vnoise(c.t * 0.9 + seed * 3.7, 11u) - 0.5) * 0.30 * jitter;
  let sc_r = (vnoise(c.t * 1.3 + seed * 5.1, 23u) - 0.5) * 0.05 * rr * jitter;
  let ca = (k + sc_a) * sector + spin;
  let axis = polar_dir(ca);
  let tang = vec2<f32>(cos(ca), sin(ca));
  let mid = (r0 + r1) * 0.5 + sc_r;
  let he = (r1 - r0) * 0.5;
  let lp = vec2<f32>(dot(q, tang), dot(q, axis) - mid);
  let gap = 1.5 * c.s;
  let half_ang = sector * 0.5 * open;
  let w_bot = max(r0 * sin(half_ang) - gap, 1.0);
  let w_top = max(r1 * sin(half_ang) * 0.94 - gap, 1.0);
  let d = sd_trapezoid(lp, w_bot, w_top, he);
  if (d > 9.0 * c.s) {
    return vec3<f32>(0.0);
  }
  let base = mix(c.acc, c.alert, c.halt);
  let inside = band(-d, 0.0, 1e5);
  let up = clamp(lp.y / he * 0.5 + 0.5, 0.0, 1.0);
  let side = clamp(lp.x / max(w_top, 1.0), -1.0, 1.0);
  // machined face: dark glass with a lit outer lip and one lit flank
  let face = 0.045 + 0.08 * up * up + 0.035 * max(side, 0.0);
  let edge = line(d, 0.5 * c.s);
  let inner_edge = line(lp.y + he, 0.65 * c.s) * step(abs(lp.x), w_bot);
  let slot = sd_round_box(lp - vec2<f32>(0.0, he * 0.42), vec2<f32>(max(w_top * 0.36, 2.0), 1.3 * c.s), 1.2 * c.s);
  let slot_c = line(slot, 0.45 * c.s);
  let rib = line(lp.x, 0.4 * c.s) * band(lp.y, -he * 0.55, he * 0.12);
  var col = base * inside * face * (1.0 + 0.8 * c.exec);
  col += mix(base, c.hot, 0.25) * edge * (0.42 + 0.55 * c.exec + 0.35 * c.halt);
  col += base * halo(d, 3.5 * c.s) * 0.07;
  col += c.acc2 * (slot_c * 0.55 + rib * 0.22) * inside;
  col += c.hot * inner_edge * (0.12 + c.listen * (0.25 + 1.6 * c.mic) + c.speak * c.cad * 1.2 + c.exec * 0.35);
  return col;
}

// ---------------------------------------------------- 3a. per-core CPU cells ---

fn cpu_cells(c: Ctx, r: f32, a: f32, spin: f32) -> vec3<f32> {
  let rr = c.big_r;
  let r0 = 0.392 * rr;
  let r1 = 0.468 * rr;
  if (r < r0 - 6.0 * c.s || r > r1 + 6.0 * c.s) {
    return vec3<f32>(0.0);
  }
  var col = c.acc * (line(r - (r0 - 3.0 * c.s), 0.4 * c.s) + line(r - (r1 + 3.0 * c.s), 0.4 * c.s)) * 0.22;
  let n = clamp(round(u.misc.x), 0.0, 32.0);
  if (n < 0.5) {
    // no telemetry yet: an "acquiring" comet circles the empty track
    let lag = from_start(c.t * 2.2 * c.still + 1.0, a);
    let tail = exp(-lag * 3.0) * band(r, r0, r1);
    col += c.acc * band(r, r0, r1) * 0.035 + mix(c.acc, c.hot, 0.4) * tail * 0.9;
    return col;
  }
  let sector = TAU / n;
  let rel = from_start(a, spin);
  let kf = rel / sector;
  let k = min(floor(kf), n - 1.0);
  let fr = kf - k;
  let arc_d = min(fr, 1.0 - fr) * sector * r;
  let seg = band(arc_d, select(1.4, 0.9, n > 16.0) * c.s, 1e5);
  let load = core_at(i32(k));
  let cells = 5.0;
  let cell_h = (r1 - r0) / cells;
  let cy = (r - r0) / cell_h;
  let ci = clamp(floor(cy), 0.0, cells - 1.0);
  let cf = cy - ci;
  let in_cell = band(min(cf, 1.0 - cf) * cell_h, 0.55 * c.s, 1e5) * band(r, r0, r1);
  let lit = clamp(load * cells - ci, 0.0, 1.0);
  let hot = smoothstep(0.7, 0.95, load) * (1.0 - c.halt);
  let lvl = ci / (cells - 1.0);
  let lit_col = mix(mix(c.acc, c.acc2, lvl * 0.7), mix(c.acc2, c.hot, 0.6), hot);
  col += lit_col * in_cell * seg * lit * (0.42 + 0.7 * lvl);
  col += c.acc * in_cell * seg * (1.0 - lit) * 0.035;
  // core index ticks on the outer hairline
  col += c.acc * line(arc_d, 0.45 * c.s) * band(r, r1 + 1.0 * c.s, r1 + 5.0 * c.s) * 0.5;
  return col;
}

// --------------------------------------- 3b. counter-rotating tick ring ---

fn tick_ring(c: Ctx, r: f32, a: f32, spin: f32, align: f32) -> vec3<f32> {
  let rr = c.big_r;
  let rc = 0.502 * rr;
  if (abs(r - rc) > 0.03 * rr) {
    return vec3<f32>(0.0);
  }
  let rel = a - spin;
  let g0 = abs(wrap_pi(rel));
  let g1 = abs(wrap_pi(rel - 2.234));
  let g2 = abs(wrap_pi(rel - 4.119));
  let gmin = min(g0, min(g1, g2));
  let gap_w = 0.10;
  let outside = band(gmin * r, gap_w * r, 1e6);
  let minor = line(spoke_dist(rel, 180.0, 0.0, r), 0.42 * c.s) * band(r, rc - 0.004 * rr, rc + 0.011 * rr);
  let major = line(spoke_dist(rel, 18.0, 0.0, r), 0.62 * c.s) * band(r, rc - 0.013 * rr, rc + 0.021 * rr);
  let base_l = line(r - (rc - 0.006 * rr), 0.38 * c.s);
  let lift = 1.0 + 0.8 * align;
  var col = c.acc * (minor * 0.30 + base_l * 0.32) * outside * lift;
  col += mix(c.acc, c.acc2, 0.5) * major * 0.7 * outside * lift;
  let inner_gap = 1.0 - band(gmin * r, gap_w * 0.72 * r, 1e6);
  let bracket = line(r - rc, 1.1 * c.s) * inner_gap;
  let ends = line(abs(gmin * r - gap_w * 0.72 * r), 0.6 * c.s) * band(r, rc - 0.016 * rr, rc + 0.016 * rr);
  col += c.acc2 * (bracket * 0.85 + ends * 0.75) * (1.0 + 0.7 * align);
  return col;
}

// ------------------------------------------- 3c. memory / disk / net arcs ---

fn mem_arc(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  let rc = 0.538 * rr;
  if (abs(r - rc) > 0.045 * rr) {
    return vec3<f32>(0.0);
  }
  let start = 3.92699;  // 7:30
  let span = 4.71239;   // 270°
  let pos = from_start(a, start);
  let on = arc_cov(a, start, span, r);
  let fill_span = span * clamp(c.mem, 0.0, 1.0);
  let fill = arc_cov(a, start, fill_span, r);
  let grad = clamp(pos / max(fill_span, 1e-3), 0.0, 1.0);
  var col = c.acc * line(r - rc, 0.4 * c.s) * on * 0.16;
  let tick = line(spoke_dist(a, 80.0, start, r), 0.4 * c.s) * band(r, rc + 2.5 * c.s, rc + 5.5 * c.s) * on;
  col += c.acc * tick * 0.28;
  let flash = c.mpulse * exp(-pow((pos - fill_span * (1.0 - c.mpulse)) * r / (14.0 * c.s), 2.0));
  col += mix(c.acc2, c.hot, grad * 0.5) * line(r - rc, 1.7 * c.s) * fill * (0.3 + 0.75 * grad + 0.6 * c.mpulse);
  col += c.hot * line(r - rc, 1.7 * c.s) * fill * flash * 1.5;
  let hp = polar_dir(start + fill_span) * rc;
  let hd = length(q - hp);
  col += c.hot * (halo(hd, 2.1 * c.s) * 1.7 + halo(hd, 9.0 * c.s) * 0.32) * (1.0 + 1.2 * c.mpulse);
  col += c.acc2 * line(dot(q - hp, polar_dir(start + fill_span + 1.5708)), 0.5 * c.s) * band(hd, 0.0, 7.0 * c.s) * 0.6;
  return col;
}

fn io_arcs(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  let rc = 0.570 * rr;
  if (abs(r - rc) > 0.04 * rr) {
    return vec3<f32>(0.0);
  }
  // disk: right flank, filling clockwise from 1 o'clock
  let d_start = 0.6109;  // 35°
  let d_span = 1.9199;   // 110°
  let d_on = arc_cov(a, d_start, d_span, r);
  let d_fill = arc_cov(a, d_start, d_span * c.disk, r);
  var col = c.acc * line(r - rc, 0.35 * c.s) * d_on * 0.18;
  col += mix(c.acc, c.acc2, 0.35) * line(r - rc, 1.1 * c.s) * d_fill * 0.85;
  let dhp = polar_dir(d_start + d_span * c.disk) * rc;
  col += c.hot * (halo(length(q - dhp), 1.8 * c.s) * 1.2 + halo(length(q - dhp), 7.0 * c.s) * 0.22);
  col += c.acc * line(spoke_dist(a, 120.0, d_start, r), 0.4 * c.s) * band(r, rc - 4.5 * c.s, rc - 2.0 * c.s) * d_on * 0.3;
  // network: left flank, activity filling counter-clockwise from 11 o'clock, packets streaming
  let n_start = 3.7525;  // 215°
  let n_span = 1.9199;
  let n_on = arc_cov(a, n_start, n_span, r);
  let n_pos = from_start(a, n_start);
  let n_fill = arc_cov(a, n_start + n_span * (1.0 - c.net), n_span * c.net, r);
  col += c.acc * line(r - rc, 0.35 * c.s) * n_on * 0.18;
  col += mix(c.acc, c.acc2, 0.35) * line(r - rc, 1.1 * c.s) * n_fill * 0.75;
  let packets = pow(0.5 + 0.5 * cos((n_pos * 9.0 + c.t * 5.0 * c.still) * 2.0), 12.0);
  col += c.hot * line(r - rc, 1.3 * c.s) * n_fill * packets * (0.5 + c.net);
  let nhp = polar_dir(n_start + n_span * (1.0 - c.net)) * rc;
  col += c.hot * (halo(length(q - nhp), 1.8 * c.s) * 1.1 + halo(length(q - nhp), 7.0 * c.s) * 0.2);
  return col;
}

// --------------------------------------------------- 4. FFT spectrum ring ---

fn spectrum_ring(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  let r0 = 0.614 * rr;
  let max_len = 0.148 * rr;
  if (r < r0 - 0.05 * rr || r > r0 + max_len + 0.03 * rr) {
    return vec3<f32>(0.0);
  }
  let nb = 96.0;
  let sector = TAU / nb;
  let fi = from_start(a, 0.0) / sector;
  let i = floor(fi);
  let fr = fi - i - 0.5;
  let ii = i32(i);
  let bin = select(95 - ii, ii, ii < 48);
  let raw = spec_at(bin) * 0.6 + (spec_at(bin - 1) + spec_at(bin + 1)) * 0.2;
  let vis = 0.32 + 0.68 * max(c.listen, c.speak);
  let floor_n = 0.03 + 0.035 * vnoise(f32(bin) * 0.9 + c.t * 1.7 * c.still, 7u);
  let amp = max(raw * (0.85 + 0.5 * c.cad), floor_n);
  let len = 0.012 * rr + amp * max_len;
  let arc_d = abs(fr) * sector * r;
  let bar_hw = sector * r * 0.24;
  let across = line(arc_d, bar_hw);
  let along = band(r - r0, 0.0, len);
  let tpos = clamp((r - r0) / max(len, 1.0), 0.0, 1.0);
  var col = mix(c.acc, c.acc2, tpos * 0.85) * across * along * (0.22 + 0.95 * tpos * tpos) * vis * (0.7 + 0.9 * amp);
  col += c.hot * across * line(r - (r0 + len + 1.8 * c.s), 0.6 * c.s) * vis * (0.25 + 1.4 * amp);
  let refl = band(r0 - 3.0 * c.s - r, 0.0, len * 0.3) * line(arc_d, bar_hw * 0.8);
  col += c.acc * refl * 0.2 * vis * (1.0 - clamp((r0 - 3.0 * c.s - r) / max(len * 0.3, 1.0), 0.0, 1.0));
  col += c.acc * halo(arc_d, bar_hw * 2.6) * along * 0.09 * vis;
  let wob = sin(a * 12.0 + c.t * 3.0 * c.still) * (0.5 + 0.5 * sin(a * 5.0 - c.t * 2.0 * c.still)) * (c.cad + 0.15) * 2.4 * c.s;
  col += c.acc * line(r - (r0 - 1.8 * c.s + wob), 0.42 * c.s) * 0.5;
  return col;
}

// ----------------------------------------------- 5. polar CPU-history ring ---

fn history_ring(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  let rb = 0.795 * rr;
  let amp = 0.085 * rr;
  if (r < rb - 0.03 * rr || r > rb + amp + 0.035 * rr) {
    return vec3<f32>(0.0);
  }
  let start = 3.66519;  // 7 o'clock
  let span = 5.23599;   // 300°, gap at the bottom for the mode word
  let pos = from_start(a, start);
  let on = arc_cov(a, start, span, r);
  let x = clamp(pos / span, 0.0, 1.0) * 63.0;
  let i0 = i32(floor(x));
  let f = x - floor(x);
  let cr = catmull(hist_at(i0 - 1), hist_at(i0), hist_at(i0 + 1), hist_at(i0 + 2), f);
  let rc = rb + clamp(cr.x, 0.0, 1.0) * amp;
  let slope = amp * cr.y * 63.0 / span / max(r, 1.0);
  let d = (r - rc) / sqrt(1.0 + slope * slope);
  var col = c.acc2 * line(d, 0.62 * c.s) * on * 0.95;
  col += c.acc * halo(d, 3.6 * c.s) * on * 0.1;
  let depth = clamp((r - rb) / amp, 0.0, 1.0);
  col += c.acc * band(r, rb, rc) * on * (0.02 + 0.075 * depth);
  col += c.acc * line(r - rb, 0.38 * c.s) * on * 0.3;
  let tick_d = abs(fract(x + 0.5) - 0.5) * span / 63.0 * r;
  col += c.acc * line(tick_d, 0.38 * c.s) * band(r, rb - 3.5 * c.s, rb - 1.0 * c.s) * on * 0.38;
  let x8 = x / 8.0;
  let t8 = abs(fract(x8 + 0.5) - 0.5) * 8.0 * span / 63.0 * r;
  col += c.acc * line(t8, 0.5 * c.s) * band(r, rb - 7.5 * c.s, rb - 1.0 * c.s) * on * 0.5;
  let dots = line(spoke_dist(a, 220.0, 0.0, r), 0.55 * c.s);
  col += c.acc * dots * (line(r - (rb + amp * 0.5), 0.5 * c.s) + line(r - (rb + amp), 0.5 * c.s)) * on * 0.22;
  let hp = polar_dir(start + span) * (rb + hist_at(63) * amp);
  let hd = length(q - hp);
  col += c.hot * (halo(hd, 2.2 * c.s) * 1.5 + halo(hd, 9.0 * c.s) * 0.3);
  return col;
}

// ------------------------------------------------------------ 6. bezel ---

fn bezel(c: Ctx, r: f32, a: f32, spin: f32) -> vec3<f32> {
  let rr = c.big_r;
  if (r < 0.895 * rr || r > 0.992 * rr) {
    return vec3<f32>(0.0);
  }
  let rel = a - spin;
  let fi = rel * 120.0 / TAU;
  let k = round(fi);
  let td = abs(fi - k) * TAU / 120.0 * r;
  let ki = ((i32(k) % 120) + 120) % 120;
  let major = select(0.0, 1.0, ki % 10 == 0);
  let mid = select(0.0, 1.0, ki % 5 == 0) * (1.0 - major);
  let r_in = (0.942 - 0.026 * major - 0.012 * mid) * rr;
  let r_out = (0.962 + 0.014 * major) * rr;
  let tick = line(td, (0.42 + 0.36 * major) * c.s) * band(r, r_in, r_out);
  let lit = band(from_start(a, 0.0) * r, 0.0, c.hold * TAU * r) * c.confirm;
  var col = c.acc * tick * (0.2 + 0.5 * major + 0.14 * mid);
  col += c.hot * tick * lit * 1.4;
  col += c.acc * line(r - 0.905 * rr, 0.35 * c.s) * 0.16;
  col += c.acc * line(r - 0.982 * rr, 0.35 * c.s) * band(abs(wrap_pi(a - 0.785)) * r, 0.0, 0.9 * r) * 0.2;
  return col;
}

// ------------------------------------------------- 6b. frame + vernier ---

fn frame_ring(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  let rc = rr;
  if (abs(r - rc) > 0.05 * rr) {
    return vec3<f32>(0.0);
  }
  let deg = 0.0174533;
  let pos = from_start(a, 0.0);
  let gaps = band(pos * r, 52.0 * deg * r, 60.0 * deg * r) + band(pos * r, 171.0 * deg * r, 178.0 * deg * r)
    + band(pos * r, 238.0 * deg * r, 262.0 * deg * r) + band(pos * r, 318.0 * deg * r, 322.0 * deg * r);
  let on = clamp(1.0 - gaps, 0.0, 1.0);
  var col = c.acc * line(r - rc, 0.55 * c.s) * on * 0.55;
  col += c.acc * halo(r - rc, 5.0 * c.s) * on * 0.05;
  let brackets = band(pos * r, 14.0 * deg * r, 34.0 * deg * r) + band(pos * r, 196.0 * deg * r, 226.0 * deg * r)
    + band(pos * r, 282.0 * deg * r, 290.0 * deg * r);
  col += mix(c.acc, c.acc2, 0.6) * band(r - rc, -1.6 * c.s, 1.6 * c.s) * brackets * 0.9;
  let caps = line(spoke_dist(a, 1.0, 14.0 * deg, r), 0.6 * c.s) + line(spoke_dist(a, 1.0, 34.0 * deg, r), 0.6 * c.s)
    + line(spoke_dist(a, 1.0, 196.0 * deg, r), 0.6 * c.s) + line(spoke_dist(a, 1.0, 226.0 * deg, r), 0.6 * c.s);
  col += c.acc2 * caps * band(r - rc, -5.0 * c.s, 5.0 * c.s) * 0.7;
  // vernier scale on the east flank with a live CPU cursor riding it
  let v_on = arc_cov(a, 64.0 * deg, 52.0 * deg, r);
  let fine = line(spoke_dist(a, 360.0, 0.0, r), 0.38 * c.s) * band(r - rc, 3.0 * c.s, 7.5 * c.s);
  let coarse = line(spoke_dist(a, 72.0, 0.0, r), 0.5 * c.s) * band(r - rc, 3.0 * c.s, 12.0 * c.s);
  col += c.acc * (fine * 0.35 + coarse * 0.6) * v_on;
  let cur_a = (64.0 + 52.0 * c.cpu) * deg;
  let lq = vec2<f32>(dot(q, vec2<f32>(cos(cur_a), sin(cur_a))), dot(q, polar_dir(cur_a)) - (rc + 14.0 * c.s));
  let tri = band(lq.y, 0.0, 7.0 * c.s) * band(abs(lq.x), -1.0, lq.y * 0.62);
  col += c.hot * tri * 1.1;
  // mode change: the frame flashes and a comet races once around it
  if (c.flash > 0.005) {
    let comet = exp(-from_start((1.0 - c.flash) * TAU * 1.6, a) * 2.2);
    col += c.hot * (line(r - rc, 1.3 * c.s) * (0.8 + 2.2 * comet) + halo(r - rc, 9.0 * c.s) * (0.25 + 0.8 * comet)) * c.flash;
  }
  return col;
}

// -------------------------------------------------- 6c. dash rings + hold ---

fn dash_rings(c: Ctx, r: f32, a: f32, spin: f32) -> vec3<f32> {
  let rr = c.big_r;
  if (r < 1.03 * rr || r > 1.085 * rr) {
    return vec3<f32>(0.0);
  }
  let sector = TAU / 64.0;
  let f = fract((a - spin) / sector);
  let dash = band(f * sector * r, 0.0, 0.48 * sector * r) + band((f - 1.0) * sector * r, 0.0, 0.48 * sector * r);
  var col = c.acc * line(r - 1.045 * rr, 0.6 * c.s) * min(dash, 1.0) * 0.36;
  let rel = a + spin * 0.6666667;
  let f3 = rel * 3.0 / TAU;
  let dd = abs(f3 - round(f3)) * TAU / 3.0;
  let arcs = band(dd * r, 0.0, 0.33 * r);
  col += mix(c.acc, c.acc2, 0.4) * line(r - 1.068 * rr, 1.0 * c.s) * arcs * 0.5;
  return col;
}

fn hold_ring(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  let rc = 1.235 * rr;
  if (c.confirm < 0.005 || abs(r - rc) > 0.08 * rr) {
    return vec3<f32>(0.0);
  }
  let pos = from_start(a, 0.0);
  let segf = pos * 60.0 / TAU;
  let seg_d = min(fract(segf), 1.0 - fract(segf)) * TAU / 60.0 * r;
  let seg = band(seg_d, 1.4 * c.s, 1e5) * band(r - rc, -3.2 * c.s, 3.2 * c.s);
  let lit = band(pos * r, 0.0, c.hold * TAU * r);
  let done = smoothstep(0.985, 1.0, c.hold);
  var col = c.acc * seg * 0.14 + mix(c.acc2, c.hot, 0.45 + 0.4 * done) * seg * lit * (1.1 + 0.8 * done);
  col += c.acc * (line(r - (rc - 6.0 * c.s), 0.4 * c.s) + line(r - (rc + 6.0 * c.s), 0.4 * c.s)) * 0.3;
  let hp = polar_dir(c.hold * TAU) * rc;
  col += c.hot * (halo(length(q - hp), 3.0 * c.s) * 1.6 + halo(length(q - hp), 12.0 * c.s) * 0.35) * step(0.002, c.hold);
  col += c.acc2 * halo(r - rc, 12.0 * c.s) * (0.12 + 0.1 * sin(c.t * 3.0)) ;
  return col * c.confirm;
}

// ----------------------------------------------------- 6d. gimbal orbits ---

fn gimbal(c: Ctx, q: vec2<f32>, rho: f32, tilt: f32, prec: f32, node: f32) -> vec3<f32> {
  let maj = vec2<f32>(cos(prec), sin(prec));
  let mnr = vec2<f32>(-maj.y, maj.x);
  let x = dot(q, maj);
  let y = dot(q, mnr);
  let ea = rho;
  let eb = rho * max(abs(cos(tilt)), 0.02);
  let k0 = length(vec2<f32>(x / ea, y / eb));
  let k1 = length(vec2<f32>(x / (ea * ea), y / (eb * eb)));
  let d = k0 * (k0 - 1.0) / max(k1, 1e-6);
  let np = maj * ea * cos(node) + mnr * eb * sin(node);
  let nd = length(q - np);
  if (abs(d) > 14.0 * c.s && nd > 24.0 * c.s) {
    return vec3<f32>(0.0);
  }
  let front = smoothstep(-0.3, 0.3, y / eb);
  let lum = mix(0.12, 1.0, front);
  let phi = atan2(y / eb, x / ea);
  let bead = line(spoke_dist(phi, 24.0, 0.0, rho), 0.7 * c.s) * line(d, 2.4 * c.s);
  var col = mix(c.acc, c.acc2, 0.35) * line(d, 0.5 * c.s) * lum * 0.24;
  col += c.acc2 * bead * lum * 0.24;
  col += c.acc * halo(d, 4.5 * c.s) * lum * 0.035;
  let n_lum = mix(0.3, 1.0, smoothstep(-0.35, 0.35, sin(node)));
  col += c.hot * (halo(nd, 2.0 * c.s) * 1.7 + halo(nd, 8.0 * c.s) * 0.28) * n_lum;
  return col;
}

// ------------------------------------------------------- 7. ground rings ---

fn ground(c: Ctx, p: vec2<f32>, par: vec2<f32>, core_d: f32) -> vec3<f32> {
  let rr = c.big_r;
  let gc = u.center.xy + par * 0.9 + vec2<f32>(0.0, 1.32 * rr);
  let d = p - gc;
  let tilt = clamp(u.parallax.w, 0.2, 1.45);
  let f = 3.0 * rr;
  let ct = cos(tilt);
  let st = sin(tilt);
  let den = f * ct + d.y * st;
  if (den < f * 0.12) {
    return vec3<f32>(0.0);
  }
  let yp = d.y * f / den;
  let xp = d.x * (f - yp * st) / f;
  let pp = vec2<f32>(xp, yp);
  let rho = length(pp);
  if (rho > 2.35 * rr) {
    return vec3<f32>(0.0);
  }
  let sx = (f - yp * st) / f;
  let sy = f * f * ct / (den * den);
  let g = pp / max(rho, 1e-3);
  let lr = max(length(vec2<f32>(g.x * sx, g.y * sy)), 1e-4);
  let lt = max(length(vec2<f32>(-g.y * sx, g.x * sy)), 1e-4);
  let th = angle_of(pp);
  let far = smoothstep(0.0, -1.6 * rr, yp);
  let occl = mix(1.0, mix(0.25, 1.0, smoothstep(0.86 * rr, 1.08 * rr, core_d)), step(yp, 0.0));
  let fade = (1.0 - smoothstep(1.75 * rr, 2.3 * rr, rho)) * mix(1.0, 0.5, far) * occl;
  let r1 = 0.82 * rr;
  let r2 = 1.36 * rr;
  let r3 = 2.0 * rr;
  var col = c.acc * line((rho - r1) / lr, 0.55 * c.s) * 0.5;
  col += c.acc * line(spoke_dist(th, 72.0, 0.0, rho) / lt, 0.45 * c.s) * band((rho - r1) / lr, 1.5 * c.s, 7.0 * c.s) * 0.35;
  let dsec = TAU / 90.0;
  let df = fract((th - m.spin_b.y * 0.25) / dsec);
  let dashes = band(df * dsec * rho / lt, 0.0, 0.55 * dsec * rho / lt);
  col += c.acc * line((rho - r2) / lr, 0.5 * c.s) * dashes * 0.38;
  col += c.acc * line((rho - r3) / lr, 0.45 * c.s) * 0.2;
  let brk = line(spoke_dist(th, 8.0, 0.3927, rho) / lt, 7.0 * c.s);
  col += c.acc2 * line((rho - r3) / lr, 1.1 * c.s) * brk * 0.4;
  col += c.acc * line(spoke_dist(th, 12.0, 0.0, rho) / lt, 0.4 * c.s) * band(rho, r1, r3) * 0.09;
  col += c.acc * line(spoke_dist(th, 4.0, 0.0, rho) / lt, 0.5 * c.s) * band(rho, r1 * 0.3, r3) * 0.12;
  // radar sweep
  let lag = from_start(m.spin_b.y, th);
  let sweep_mask = band(rho, 0.16 * rr, r3);
  let range_rings = 0.2 + 0.8 * pow(0.5 + 0.5 * cos(rho / rr * 31.4), 8.0);
  col += mix(c.acc, c.acc2, 0.3) * exp(-lag * 6.5) * sweep_mask * 0.06 * (1.0 - 0.6 * rho / r3) * range_rings;
  col += c.acc2 * line(lag * rho / lt, 0.6 * c.s) * sweep_mask * 0.55;
  // travelling dots on the middle ring
  for (var k: i32 = 0; k < 3; k = k + 1) {
    let fk = f32(k);
    let mult = select(1.0, select(-1.0, 2.0, k == 2), k > 0);
    let ang = m.spin_b.y * mult + fk * 2.1;
    let dp = polar_dir(ang) * r2;
    let ddp = (pp - dp);
    let dpx = length(vec2<f32>(dot(ddp, g) / lr, dot(ddp, vec2<f32>(-g.y, g.x)) / lt));
    col += c.hot * (halo(dpx, 2.1 * c.s) * 1.3 + halo(dpx, 7.0 * c.s) * 0.25);
  }
  col += c.acc * exp(-pow(rho / (0.55 * rr), 2.0)) * (0.08 + 0.2 * c.cad + 0.2 * c.pulse);
  return col * fade;
}

// ----------------------------------------------------- 8. particle drift ---

fn particles(c: Ctx, q: vec2<f32>, layer: u32) -> vec3<f32> {
  let rr = c.big_r;
  let r = length(q);
  if (r < 0.22 * rr || r > 2.15 * rr) {
    return vec3<f32>(0.0);
  }
  let n_ang = select(120.0, 200.0, layer == 1u);
  let cell = TAU / n_ang;
  let drift = m.spin_b.w * select(1.0, 2.0, layer == 1u);
  let uu = log(r / rr) / cell - drift;
  let j = floor(uu);
  let fu = uu - j;
  let jm = u32(((i32(j) % 64) + 64) % 64);
  let hrow = pcg(jm * 7919u + layer * 104729u + 17u);
  let mult = select(-1.0, 1.0, (hrow & 1u) == 1u) * select(1.0, 2.0, (hrow & 2u) == 2u);
  let th = (angle_of(q) - m.spin_b.z * mult) / cell;
  let ti = floor(th);
  let ft = th - ti;
  let im = u32(((i32(ti) % i32(n_ang)) + i32(n_ang)) % i32(n_ang));
  let h = pcg(hrow ^ (im * 2654435761u));
  let alive = step(h01(h), 0.06 + 0.26 * c.activity);
  let py = 0.22 + 0.56 * h01(h + 1u);
  let px = 0.22 + 0.56 * h01(h + 2u);
  let off = vec2<f32>(fu - py, ft - px) * cell * r;
  // layer 0 flings sparks: stretched along the outward spiral, longer when the core is busy
  let along_dir = normalize(vec2<f32>(1.0, 0.85 * mult));
  let stretch = select(0.4 - 0.25 * c.activity, 1.0, layer == 1u);
  let dd = vec2<f32>(dot(off, along_dir) * stretch, dot(off, vec2<f32>(-along_dir.y, along_dir.x)));
  let size = (0.45 + 0.85 * h01(h + 3u)) * c.s * select(1.0, 0.75, layer == 1u);
  let tw = 0.6 + 0.4 * sin(c.t * (1.3 + 2.6 * h01(h + 4u)) * c.still + h01(h + 5u) * 40.0);
  let fade = smoothstep(0.22 * rr, 0.42 * rr, r) * (1.0 - smoothstep(1.25 * rr, 2.15 * rr, r));
  let i = halo(length(dd), size) * tw * fade * alive * (0.35 + 0.9 * h01(h + 6u));
  return mix(c.acc, c.hot, h01(h + 7u) * 0.6) * i * select(1.0, 0.7, layer == 1u);
}

// ---------------------------------------------- 9. halted lock lattice ---

fn hex_lattice(c: Ctx, q: vec2<f32>, r: f32) -> vec3<f32> {
  let rr = c.big_r;
  if (c.halt < 0.01 || r > 1.3 * rr) {
    return vec3<f32>(0.0);
  }
  let cell = 0.07 * rr;
  let hp = q / cell;
  let k = vec2<f32>(1.0, 1.7320508);
  let hk = k * 0.5;
  let a1 = hp - k * floor(hp / k) - hk;
  let b1 = (hp - hk) - k * floor((hp - hk) / k) - hk;
  let gv = select(b1, a1, dot(a1, a1) < dot(b1, b1));
  let ap = abs(gv);
  let cd = max(dot(ap, vec2<f32>(0.5, 0.8660254)), ap.x);
  let edge_px = (0.5 - cd) * cell;
  let mask = band(r, 0.2 * rr, 0.96 * rr) * (0.35 + 0.65 * smoothstep(0.96 * rr, 0.4 * rr, r));
  let wave = 0.3 + 0.7 * pow(0.5 + 0.5 * sin(r / rr * 14.0 - c.t * 4.0), 3.0);
  var col = c.alert * line(edge_px, 0.45 * c.s) * mask * wave * (0.18 + 0.45 * c.alarm);
  for (var k2: i32 = 0; k2 < 2; k2 = k2 + 1) {
    let ph = fract(c.t * 0.6 + f32(k2) * 0.5);
    let ar = (0.22 + 1.05 * ph) * rr;
    col += c.alert * (line(r - ar, 0.9 * c.s) * 0.7 + halo(r - ar, 8.0 * c.s) * 0.1) * (1.0 - ph) * (0.4 + 0.6 * c.alarm);
  }
  return col * c.halt;
}

// ----------------------------------------------------- 10. mode overlays ---

fn overlays(c: Ctx, q: vec2<f32>, r: f32, a: f32, spin: f32) -> vec3<f32> {
  let rr = c.big_r;
  var col = vec3<f32>(0.0);
  if (c.think > 0.01) {
    let blade = from_start(c.t * 2.6, a);
    let striae = 0.15 + 0.85 * pow(0.5 + 0.5 * sin(r * 0.45 / c.s), 6.0);
    let tail = exp(-blade * 9.0) * band(r, 0.37 * rr, 0.9 * rr) * striae;
    col += mix(c.acc2, vec3<f32>(1.0), 0.45) * tail * 0.26 * c.think;
    col += c.hot * line(blade * r, 0.7 * c.s) * band(r, 0.37 * rr, 0.9 * rr) * 0.5 * c.think;
    for (var k: i32 = 0; k < 3; k = k + 1) {
      let fk = f32(k);
      let oa = c.t * (1.35 + 0.35 * fk) * c.still + fk * 2.0944;
      let od = length(q - polar_dir(oa) * rr * (0.665 + 0.05 * fk));
      col += c.hot * (halo(od, 2.3 * c.s) * 1.6 + halo(od, 9.0 * c.s) * 0.3) * c.think;
    }
  }
  if (c.pulse > 0.01) {
    let beams = line(spoke_dist(a, 8.0, spin, r), 1.1 * c.s) * band(r, 0.2 * rr, (0.3 + 1.25 * (1.0 - c.pulse * 0.6)) * rr);
    col += mix(c.acc, c.hot, 0.5) * beams * pow(c.pulse, 1.5) * (0.5 + 0.7 * c.exec);
    let sr = (0.25 + 1.15 * (1.0 - c.pulse)) * rr;
    col += mix(c.acc2, c.hot, 0.4) * (line(r - sr, 1.0 * c.s) + halo(r - sr, 9.0 * c.s) * 0.35) * c.pulse * 0.9;
  }
  if (c.speak > 0.01) {
    for (var k: i32 = 0; k < 3; k = k + 1) {
      let ph = fract(c.t * 0.6 * c.still + f32(k) / 3.0);
      let sr = (0.2 + 0.72 * ph) * rr;
      col += mix(c.acc, c.hot, 0.3) * line(r - sr, 0.8 * c.s) * (1.0 - ph) * (0.15 + 1.1 * c.cad) * c.speak;
    }
  }
  if (c.listen > 0.01) {
    for (var k: i32 = 0; k < 3; k = k + 1) {
      let ph = fract(c.t * 0.5 * c.still + f32(k) / 3.0);
      let lr = (0.96 - 0.7 * ph) * rr;
      col += c.acc * line(r - lr, 0.7 * c.s) * ph * (1.0 - ph) * 2.6 * (0.3 + 1.4 * c.mic) * c.listen;
    }
  }
  return col;
}


// ------------------------------------------------- 11. lightning bolts ---

fn bolts(c: Ctx, r: f32, a: f32, r0: f32, r1: f32, energy: f32, arms: f32) -> vec3<f32> {
  if (energy < 0.01 || r < r0 - 8.0 * c.s || r > r1 + 8.0 * c.s) {
    return vec3<f32>(0.0);
  }
  var col = vec3<f32>(0.0);
  let strike = u32(floor(c.t * 9.0 * max(c.still, 0.05)));
  let x = clamp((r - r0) / max(r1 - r0, 1.0), 0.0, 1.0);
  for (var k: u32 = 0u; k < 3u; k = k + 1u) {
    let h = pcg(strike * 31u + k * 977u + 5u);
    if (h01(h) > energy) {
      continue;
    }
    let free_a = h01(h + 1u) * TAU;
    let arm_a = floor(h01(h + 1u) * 4.0) * (TAU * 0.25);
    let ang0 = mix(free_a, arm_a, arms);
    let jag = (vnoise(x * 7.0 + f32(h & 255u), h) - 0.5) * 0.26 + (vnoise(x * 23.0 + 3.0, h + 9u) - 0.5) * 0.09;
    let ab = ang0 + jag * (0.35 + 0.65 * x) * (1.0 - 0.6 * arms);
    let d = abs(wrap_pi(a - ab)) * r;
    let env = band(r, r0, r1) * (1.0 - x * 0.5);
    col += mix(c.hot, vec3<f32>(1.0), 0.4) * (line(d, 0.55 * c.s) * 1.5 + halo(d, 4.5 * c.s) * 0.32) * env;
  }
  return col;
}

// ----------------------------------------------- 12. sealed cross lock ---

fn cross_lock(c: Ctx, q: vec2<f32>, r: f32) -> vec3<f32> {
  let rr = c.big_r;
  if (c.sealed < 0.005 || r > 0.56 * rr) {
    return vec3<f32>(0.0);
  }
  // the arms retract outward and fade as the seal opens (sealed 1 → 0)
  let open = 1.0 - c.sealed;
  let r_in = (0.015 + 0.42 * open) * rr;
  let r_out = 0.48 * rr;
  let arm_d = min(abs(q.x), abs(q.y));
  let along = band(r, r_in, r_out);
  let seam = line(arm_d, 1.25 * c.s) * along;
  let travel = pow(0.5 + 0.5 * sin(r / rr * 34.0 + c.t * 7.0 * c.still), 6.0);
  var col = c.hot * seam * (1.5 + 0.9 * travel);
  col += c.acc * halo(arm_d, 5.5 * c.s) * along * 0.5;
  col += c.acc2 * (line(r - 0.205 * rr, 1.5 * c.s) * 1.2 + line(r - 0.48 * rr, 0.9 * c.s) * 0.7) * band(arm_d, 3.0 * c.s, 1e5);
  let lugs = line(arm_d, 4.5 * c.s) * band(r, 0.44 * rr, 0.5 * rr);
  col += c.acc2 * lugs * 0.9;
  // vault scan: a cold beam sweeps down the disk every four seconds since sealing
  let scan_y = (fract(max(u.lock.w, 0.0) * 0.25 * c.still) * 2.4 - 1.2) * 0.5 * rr;
  let beam = halo(q.y - scan_y, 2.5 * c.s) * 0.9 + halo(q.y - scan_y, 16.0 * c.s) * 0.18;
  col += c.acc2 * beam * band(r, 0.0, 0.5 * rr);
  return col * c.sealed;
}

// ----------------------------------- 13. unlock + directive shockwaves ---

fn lock_waves(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let rr = c.big_r;
  var col = vec3<f32>(0.0);
  if (c.unlock > 0.005) {
    let k = 1.0 - c.unlock;
    let sr = (0.18 + 3.4 * k) * rr;
    let w = (2.0 + 16.0 * k) * c.s;
    col += c.hot * (line(r - sr, 1.6 * c.s) * 2.2 + halo(r - sr, w) * 0.9) * c.unlock;
    let sr2 = (0.18 + 2.3 * k) * rr;
    col += c.acc2 * (line(r - sr2, 0.9 * c.s) + halo(r - sr2, w * 0.6) * 0.5) * c.unlock * 0.75;
    col += c.hot * exp(-pow(r / (rr * (0.22 + 0.5 * k)), 2.0)) * 2.2 * c.unlock * c.unlock;
    let rays = pow(0.5 + 0.5 * cos(a * 18.0 + sin(a * 5.0) * 2.0), 20.0) * exp(-r / (rr * 0.95)) * smoothstep(0.15 * rr, 0.4 * rr, r);
    col += c.acc2 * rays * c.unlock * 0.45;
    col += c.acc * 0.015 * c.unlock * c.unlock;
  }
  if (c.directive > 0.005) {
    let k = 1.0 - c.directive;
    let sr = (0.24 + 1.9 * k) * rr;
    col += mix(c.acc2, c.hot, 0.5) * (line(r - sr, 1.2 * c.s) * 1.5 + halo(r - sr, (3.0 + 10.0 * k) * c.s) * 0.5) * c.directive;
    col += c.acc * line(r - (sr - (0.08 + 0.1 * k) * rr), 0.7 * c.s) * c.directive * 0.8;
    let ticks = line(spoke_dist(a, 48.0, 0.0, r), 0.7 * c.s) * band(r, sr - 10.0 * c.s, sr + 10.0 * c.s);
    col += c.hot * ticks * c.directive * 0.85;
  }
  return col;
}

// --------------------------------------- 14. embers across the frame ---

fn embers(c: Ctx, p: vec2<f32>, layer: u32) -> vec3<f32> {
  let cell = select(46.0, 96.0, layer == 1u) * c.s;
  let gp = vec2<f32>(p.x / cell, p.y / cell + m.axis_y.w);
  let gi = floor(gp);
  let f = gp - gi;
  let row = ((i32(gi.y) % 256) + 256) % 256;
  let h = h2(i32(gi.x) + i32(layer) * 7919, row);
  let amount = mix(0.16 + 0.42 * c.activity + 0.5 * c.unlock, 0.08, c.sealed);
  if (h01(h) > amount) {
    return vec3<f32>(0.0);
  }
  let sway = sin(c.t * (0.6 + h01(h + 1u)) * c.still + h01(h + 2u) * 6.28) * 0.16;
  let pos = vec2<f32>(0.22 + 0.56 * h01(h + 3u) + sway, 0.2 + 0.6 * h01(h + 4u));
  let d = (f - pos) * cell;
  let size = (0.55 + 1.0 * h01(h + 5u)) * c.s * select(0.8, 1.35, layer == 1u);
  let e = halo(length(vec2<f32>(d.x, d.y * mix(0.3, 1.0, c.sealed))), size);
  let flick = 0.5 + 0.5 * sin(c.t * (5.0 + 9.0 * h01(h + 6u)) * c.still + h01(h + 7u) * 40.0);
  let heat = h01(h + 8u);
  let heat3 = heat * heat * heat;
  let ember = mix(c.acc, mix(c.acc2, vec3<f32>(1.0, 0.95, 0.85), 0.5), heat3) * (0.35 + 1.4 * heat3) * flick;
  let dust = c.acc2 * 0.5;
  return mix(ember, dust, c.sealed) * e;
}

// -------------------------------------------------------------- backdrop ---

fn stars(p: vec2<f32>, s: f32, t: f32, cell_px: f32, density: f32, seed: i32) -> f32 {
  let cell = cell_px * s;
  let g = floor(p / cell);
  let f = p / cell - g;
  let h = h2(i32(g.x) + seed, i32(g.y) - seed * 3);
  if (h01(h) > density) {
    return 0.0;
  }
  let pos = vec2<f32>(0.15, 0.15) + 0.7 * vec2<f32>(h01(h + 1u), h01(h + 2u));
  let d = length((f - pos) * cell);
  let size = (0.35 + 0.55 * h01(h + 3u)) * s;
  let b = 0.03 + 0.55 * pow(h01(h + 4u), 6.0);
  let tw = 0.7 + 0.3 * sin(t * (0.8 + 2.4 * h01(h + 5u)) + 6.28 * h01(h + 6u));
  return halo(d, size) * b * tw;
}

fn backdrop(c: Ctx, p: vec2<f32>, core_d: f32) -> vec3<f32> {
  let uv = p * u.res.zw;
  let base = u.backdrop.rgb;
  var col = base * (0.25 + 0.6 * exp(-pow(core_d / (2.9 * c.big_r), 2.0))) * mix(1.1, 0.75, uv.y);
  let np = p / (420.0 * c.s) + vec2<f32>(c.t * 0.004, -c.t * 0.003) * c.still;
  let n = vnoise2(np) * 0.55 + vnoise2(np * 2.13 + vec2<f32>(5.2, 1.3)) * 0.3 + vnoise2(np * 4.7 + vec2<f32>(9.1, 3.3)) * 0.15;
  let hue = vnoise2(np * 0.7 + vec2<f32>(17.0, 4.0));
  let neb_col = mix(c.acc * 0.8, c.acc2 * 0.55, hue);
  col += neb_col * pow(n, 3.2) * 0.035 * (1.0 - 0.75 * c.halt);
  let st = stars(p, c.s, c.t * c.still, 23.0, 0.22, 0) + stars(p, c.s, c.t * c.still, 71.0, 0.4, 91) * 1.4;
  col += mix(vec3<f32>(1.0), c.acc2, 0.35) * st;
  let vc = (uv - vec2<f32>(0.5, 0.5)) * vec2<f32>(u.res.x * u.res.w, 1.0);
  col *= 1.0 - 0.8 * smoothstep(0.22, 0.95, length(vc));
  col += c.acc * 0.035 * exp(-pow(core_d / (1.8 * c.big_r), 2.0));
  return col;
}

// ------------------------------------------------------------------ main ---

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  let p = frag.xy;
  var c: Ctx;
  c.t = u.time.x;
  c.s = max(u.center.w, 0.5);
  c.big_r = max(u.center.z, 16.0);
  c.idle = clamp(u.mode_a.x, 0.0, 1.0);
  c.listen = clamp(u.mode_a.y, 0.0, 1.0);
  c.think = clamp(u.mode_a.z, 0.0, 1.0);
  c.exec = clamp(u.mode_a.w, 0.0, 1.0);
  c.halt = clamp(u.mode_b.x, 0.0, 1.0);
  c.speak = clamp(u.mode_b.y, 0.0, 1.0);
  c.confirm = clamp(u.mode_b.z, 0.0, 1.0);
  c.hold = clamp(u.mode_b.w, 0.0, 1.0);
  c.mic = clamp(u.audio.x, 0.0, 1.0);
  c.cad = clamp(u.audio.w, 0.0, 1.0);
  c.cpu = clamp(u.telem.x, 0.0, 1.0);
  c.mem = clamp(u.telem.y, 0.0, 1.0);
  c.disk = clamp(u.telem.z, 0.0, 1.0);
  c.net = clamp(u.telem.w, 0.0, 1.0);
  c.pulse = clamp(u.misc.y, 0.0, 1.0);
  c.mpulse = clamp(u.misc.z, 0.0, 1.0);
  c.still = 1.0 - clamp(u.misc.w, 0.0, 1.0);
  c.alarm = clamp(u.color_alert.w, 0.0, 1.0);
  c.sealed = clamp(u.lock.x, 0.0, 1.0);
  c.unlock = clamp(u.lock.y, 0.0, 1.0);
  c.directive = clamp(u.lock.z, 0.0, 1.0);
  c.flash = clamp(m.axis_n.w, 0.0, 1.0);
  // keep the alarm distinct when the accent itself is alarm-coloured: white-hot / yellow pulse
  let same_hue = smoothstep(0.9, 0.985, dot(normalize(u.color_a.rgb + vec3<f32>(1e-4)), normalize(u.color_alert.rgb + vec3<f32>(1e-4))));
  c.alert = mix(u.color_alert.rgb, vec3<f32>(1.0, 0.78, 0.22) * (1.1 + 0.5 * c.alarm), same_hue);
  let base_a = mix(u.color_a.rgb, SEALED_A, c.sealed);
  let base_b = mix(u.color_b.rgb, SEALED_B, c.sealed);
  c.acc = mix(base_a, c.alert, c.halt * 0.85);
  c.acc2 = mix(base_b, mix(c.alert, vec3<f32>(1.0, 0.92, 0.8), 0.4), c.halt * 0.8);
  c.hot = mix(c.acc, vec3<f32>(1.0, 1.0, 1.0), 0.62);
  c.activity = clamp(max(max(c.cpu * 0.7, c.cad), max(c.think * 0.7, max(c.exec * 0.8, c.pulse))) + 0.1 * c.listen, 0.0, 1.0);

  let rr = c.big_r;
  let par = u.parallax.xy * u.parallax.z;
  let c0 = u.center.xy;
  let d0 = p - c0 - par * 0.5;
  let core_d = length(p - c0);
  let q_mid = core_plane(d0);

  let grow = 1.0 + 0.06 * c.listen + 0.018 * c.speak * c.cad;
  let s_in = grow - 0.04 * c.halt;
  let s_mid = grow - 0.10 * c.halt;
  let s_out = grow - 0.16 * c.halt;

  var col = vec3<f32>(0.0);
  let near = core_d < 1.45 * rr * grow;

  // heart glow (depth 0.2)
  if (core_d < 0.9 * rr) {
    col += heart(c, (q_mid + par * 0.3) / s_in);
  }
  if (near) {
    // inner group (depth 0.35)
    let q_in = (q_mid + par * 0.15) / s_in;
    let r_in = length(q_in);
    if (r_in < 0.5 * rr) {
      let a_in = angle_of(q_in);
      col += emitter(c, r_in, a_in, m.spin_a.x) * (1.0 - 0.5 * (1.0 - c.sealed));
      col += shell(c, r_in, a_in);
      col += iris(c, q_in, r_in, a_in, m.spin_a.x) * (1.0 - 0.45 * c.sealed);
      col += cpu_cells(c, r_in, a_in, m.spin_a.y);
      col += cross_lock(c, q_in, r_in);
      let zap = clamp(c.think * 0.75 + c.exec * 0.45 + c.unlock + c.speak * c.cad * 0.5 + c.pulse * 0.6 + c.sealed * 0.55, 0.0, 1.0);
      col += bolts(c, r_in, a_in, 0.19 * rr, select(0.62, 0.47, c.sealed > 0.5) * rr, zap, c.sealed);
    }
    // mid group (depth 0.5)
    let q_m = q_mid / s_mid;
    let r_m = length(q_m);
    if (r_m > 0.45 * rr && r_m < 0.8 * rr) {
      let a_m = angle_of(q_m);
      let align = max(c.exec, c.confirm * (0.4 + 0.6 * c.hold));
      col += tick_ring(c, r_m, a_m, m.spin_a.z, align);
      col += mem_arc(c, q_m, r_m, a_m);
      col += io_arcs(c, q_m, r_m, a_m);
      col += spectrum_ring(c, r_m, a_m);
    }
    // outer group (depth 0.65)
    let q_o = (q_mid - par * 0.15) / s_out;
    let r_o = length(q_o);
    if (r_o > 0.74 * rr) {
      let a_o = angle_of(q_o);
      col += history_ring(c, q_o, r_o, a_o);
      col += bezel(c, r_o, a_o, m.spin_a.w);
      col += frame_ring(c, q_o, r_o, a_o);
      col += dash_rings(c, r_o, a_o, m.spin_b.x);
      col += hold_ring(c, q_o, r_o, a_o);
    }
    // gimbal orbits: tilt opens while thinking, flattens to a lock while executing / authorising
    let lock = max(c.exec, c.confirm);
    let fade_g = 1.0 - 0.75 * c.confirm;
    let tilt_a = mix(0.46 + 0.22 * c.think, 0.08, lock);
    let tilt_b = mix(0.64 + 0.18 * c.think, 0.12, lock);
    col += gimbal(c, q_o, 1.105 * rr, tilt_a, m.spin_b.z, m.spin_b.z * 3.0 + 0.7) * fade_g;
    col += gimbal(c, q_o, 1.165 * rr, tilt_b, 1.3 - m.spin_b.z * 2.0, 2.4 - m.spin_b.z * 4.0) * fade_g;
    col += hex_lattice(c, q_m, r_m);
    let surge = clamp(c.pulse * 0.9 + c.unlock * 0.8 + c.directive * 0.5, 0.0, 1.0);
    if (surge > 0.02) {
      col += bolts(c, r_m, angle_of(q_m), 0.36 * rr, 1.02 * rr, surge, 0.0) * 0.8;
    }
    col += overlays(c, q_m, r_m, angle_of(q_m), m.spin_a.y);
  }
  col += ground(c, p, par, core_d);
  if (c.unlock > 0.005 || c.directive > 0.005) {
    let q_w = q_mid / s_mid;
    col += lock_waves(c, length(q_w), angle_of(q_w));
  }
  col += embers(c, p, 0u) + embers(c, p, 1u);
  let q_p = q_mid - par * 0.2;
  col += particles(c, q_p, 0u) + particles(c, q_p, 1u);
  col *= max(u.color_a.w, 0.0);

  if (u.time.w < 0.5) {
    return vec4<f32>(backdrop(c, p, core_d) + col, 1.0);
  }
  let veil = clamp(u.backdrop.w, 0.0, 1.0) * exp(-pow(core_d / (1.55 * rr), 2.0));
  let line_a = clamp(dot(col, LUMA) * 1.4, 0.0, 0.85);
  let alpha = 1.0 - (1.0 - veil) * (1.0 - line_a);
  return vec4<f32>(col + u.backdrop.rgb * veil * (1.0 - line_a), alpha);
}

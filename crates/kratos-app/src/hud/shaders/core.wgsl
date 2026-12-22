// KRATOS · core.wgsl — the aperture core.
//
// Two draws into the premultiplied HDR scene, around the particle heart that
// orb.rs draws between them:
//
//   fs_main   behind the heart, clears the scene: neutral backdrop, floor pool,
//             voice ribbon, pressure waves, thought paths, task flow, the four
//             telemetry arcs, the outer frame, the confirm hold ring and the
//             back half of the task orbit.
//   fs_front  over the heart: an eight-blade camera aperture (it clamps shut
//             over the heart when halted or sealed) and the front half of the
//             task orbit.
//
// Every mode has its own behaviour, not only its own colour:
//   listening  the blades open and the ribbon deforms with the voice spectrum
//   thinking   the blades turn and light folds inward along spiral paths
//   executing  light flows outward toward the running task
//   speaking   pressure waves leave the core, shaped by the real output level
//   halted     the aperture is shut with red seams; nothing moves
// Reduced motion keeps each of those as a still form that follows the levels.
//
// Conventions: physical px (origin top-left, +y down); angles clockwise from
// 12 o'clock; edges are box-filtered over ~1 px using distances in px.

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

// Integrated on the CPU by core.rs.
struct CoreMotion {
  spin: vec4<f32>,               // aperture turn, frame turn (rad), flow and fold phases (cycles)
  aim: vec4<f32>,                // task direction (rad), mode-change flash, wave fraction, satellites
  axis_x: vec4<f32>,             // core-plane x axis (xyz), perspective focal length (px)
  axis_y: vec4<f32>,             // core-plane y axis (xyz), unused
  axis_n: vec4<f32>,             // core-plane normal (xyz), unused
  wave: array<vec4<f32>, 8>,     // voice level history, newest first, 30 samples a second
  sat: array<vec4<f32>, 8>,      // orbit angle (rad), orbit radius (R), progress (-1 unknown), alpha
  tag: array<vec4<f32>, 8>,      // phase (0 run, 1 needs you, 2 done, 3 failed), activity, -, -
};

@group(0) @binding(0) var<uniform> u: CoreParams;
@group(0) @binding(1) var<uniform> m: CoreMotion;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;
const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
// The sealed vault is deliberately palette-independent: cold electric blue.
const SEALED_A: vec3<f32> = vec3<f32>(0.035, 0.30, 1.0);
const SEALED_B: vec3<f32> = vec3<f32>(0.50, 0.82, 1.0);
const AMBER: vec3<f32> = vec3<f32>(1.0, 0.46, 0.035);
const FAILED: vec3<f32> = vec3<f32>(1.0, 0.035, 0.05);

// Radii as fractions of R. The heart reaches 0.36.
const BLADE_R: f32 = 0.565;
const RIBBON_R: f32 = 0.665;
const GAUGE_R: f32 = 0.805;
const FRAME_R: f32 = 0.985;
const HOLD_R: f32 = 1.235;
// The task orbit: a circle seen at an angle.
const ORBIT_SQUASH: f32 = 0.34;
const ORBIT_TILT: f32 = -0.20;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
  let x = f32(i32(index & 1u) * 4 - 1);
  let y = f32(i32(index >> 1u) * 4 - 1);
  return vec4<f32>(x, y, 0.0, 1.0);
}

// The front pass only covers what it draws.
@vertex
fn vs_front(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
  let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
  let half = max(u.center.z, 16.0) * select(0.72, 1.45, m.aim.w > 0.5);
  let px = u.center.xy + corner * half;
  return vec4<f32>(px.x * u.res.z * 2.0 - 1.0, 1.0 - px.y * u.res.w * 2.0, 0.0, 1.0);
}

// ---------------------------------------------------------------- helpers ---

struct Ctx {
  t: f32,
  s: f32,
  rr: f32,
  acc: vec3<f32>,
  acc2: vec3<f32>,
  alert: vec3<f32>,
  hot: vec3<f32>,
  listen: f32,
  think: f32,
  exec: f32,
  halt: f32,
  speak: f32,
  confirm: f32,
  hold: f32,
  mic: f32,
  out: f32,
  still: f32,   // 1 - reduced motion
  alarm: f32,
  sealed: f32,
  unlock: f32,
  directive: f32,
};

fn context() -> Ctx {
  var c: Ctx;
  c.t = u.time.x;
  c.s = max(u.center.w, 0.5);
  c.rr = max(u.center.z, 16.0);
  c.listen = clamp(u.mode_a.y, 0.0, 1.0);
  c.think = clamp(u.mode_a.z, 0.0, 1.0);
  c.exec = clamp(u.mode_a.w, 0.0, 1.0);
  c.halt = clamp(u.mode_b.x, 0.0, 1.0);
  c.speak = clamp(u.mode_b.y, 0.0, 1.0);
  c.confirm = clamp(u.mode_b.z, 0.0, 1.0);
  c.hold = clamp(u.mode_b.w, 0.0, 1.0);
  c.mic = clamp(u.audio.x, 0.0, 1.0);
  c.out = clamp(u.audio.y, 0.0, 1.0);
  c.still = 1.0 - clamp(u.misc.w, 0.0, 1.0);
  c.alarm = clamp(u.color_alert.w, 0.0, 1.0);
  c.sealed = clamp(u.lock.x, 0.0, 1.0);
  c.unlock = clamp(u.lock.y, 0.0, 1.0);
  c.directive = clamp(u.lock.z, 0.0, 1.0);
  // keep the alarm distinct when the accent itself is alarm-coloured: amber-white
  let same_hue = smoothstep(0.9, 0.985, dot(normalize(u.color_a.rgb + vec3<f32>(1e-4)), normalize(u.color_alert.rgb + vec3<f32>(1e-4))));
  c.alert = mix(u.color_alert.rgb, vec3<f32>(1.0, 0.09, 0.03), same_hue);
  let base_a = mix(u.color_a.rgb, SEALED_A, c.sealed);
  let base_b = mix(u.color_b.rgb, SEALED_B, c.sealed);
  c.acc = mix(base_a, c.alert, c.halt * 0.9);
  c.acc2 = mix(base_b, mix(c.alert, vec3<f32>(1.0, 0.85, 0.8), 0.3), c.halt * 0.85);
  c.hot = mix(c.acc, vec3<f32>(1.0, 1.0, 1.0), 0.62);
  return c;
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

// Spectrum at a fractional band, smoothed between neighbours.
fn spec_smooth(x: f32) -> f32 {
  let i = i32(floor(x));
  let f = x - floor(x);
  return mix(spec_at(i), spec_at(i + 1), f * f * (3.0 - 2.0 * f));
}

fn core_at(i: i32) -> f32 {
  let k = clamp(i, 0, 31);
  return clamp(u.cores[k / 4][k % 4], 0.0, 1.0);
}

// Voice level `x` samples ago (30 a second), interpolated.
fn level_at(x: f32) -> f32 {
  let at = clamp(x - m.aim.z, 0.0, 30.0);
  let i = i32(floor(at));
  let f = at - floor(at);
  return mix(m.wave[i / 4][i % 4], m.wave[(i + 1) / 4][(i + 1) % 4], f);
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

// ------------------------------------------------------- heart halo, floor ---

fn heart_glow(c: Ctx, r: f32) -> vec3<f32> {
  let energy = 1.0 + 0.5 * c.think + 0.6 * max(c.mic * c.listen, c.out * c.speak) - 0.5 * c.halt;
  let x = r / (0.30 * c.rr);
  return c.acc * (exp(-x * x) * 0.16 + exp(-x * 0.9) * 0.05) * energy;
}

// A single soft pool of light under the core: it sets the core in a room
// without reaching the words below it.
fn floor_pool(c: Ctx, p: vec2<f32>) -> vec3<f32> {
  let at = u.center.xy + vec2<f32>(0.0, 1.20 * c.rr);
  let q = (p - at) * vec2<f32>(1.0, 6.2);
  let d = length(q);
  let pool = halo(d, 0.55 * c.rr) * 0.035;
  let rim = halo((d - 0.92 * c.rr) / 6.2, 0.9 * c.s) * 0.11 + halo((d - 0.62 * c.rr) / 6.2, 0.7 * c.s) * 0.06;
  return c.acc * (pool + rim);
}

// ------------------------------------------------------------ voice ribbon ---

// A thin closed curve that is a perfect circle in silence and takes the shape
// of the voice spectrum (mirrored left/right) while someone speaks.
fn ribbon(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let base = RIBBON_R * c.rr;
  if (abs(r - base) > 0.16 * c.rr) {
    return vec3<f32>(0.0);
  }
  let voice = max(c.listen, c.speak) * (1.0 - c.halt) * (1.0 - c.sealed);
  let x = abs(wrap_pi(a)) / PI * 40.0;
  let swell = spec_smooth(x + 1.0) * 0.105 * voice * c.rr;
  let edge = base + swell;
  let lit = 0.16 + 0.75 * voice + 0.12 * c.think;
  var col = mix(c.acc, c.acc2, voice) * line(r - edge, 0.8 * c.s + 0.5 * c.s * voice) * lit;
  col += c.acc * halo(r - edge, 5.0 * c.s) * 0.22 * voice;
  // the body between the rest circle and the curve
  col += c.acc * band(r, base, edge) * 0.10 * voice;
  col += c.acc * line(r - base, 0.45 * c.s) * 0.16 * voice;
  return col;
}

// ---------------------------------------------------------- pressure waves ---

// Speech leaves the core as rings; what the microphone hears travels inward.
fn waves(c: Ctx, r: f32) -> vec3<f32> {
  let lo = 0.58 * c.rr;
  let hi = 1.10 * c.rr;
  let voice = max(c.speak, c.listen) * (1.0 - c.halt) * (1.0 - c.sealed);
  if (r < lo || r > hi || voice < 0.01) {
    return vec3<f32>(0.0);
  }
  let out_way = (r - lo) / (hi - lo);
  let age = mix(1.0 - out_way, out_way, step(c.listen, c.speak));
  let window = smoothstep(0.0, 0.1, out_way) * smoothstep(1.0, 0.7, out_way);
  if (c.still < 0.5) {
    // still form: two rings whose brightness is the current level
    let level = max(c.mic * c.listen, c.out * c.speak);
    let rings = line(r - 0.90 * c.rr, 0.8 * c.s) + line(r - 1.08 * c.rr, 0.6 * c.s) * 0.6;
    return c.acc2 * rings * level * voice;
  }
  let x = age * 26.0;
  let level = level_at(x);
  let crest = max(level - level_at(x + 1.6), 0.0);
  // fine rings that only show where the voice has energy, plus its onsets
  let rings = line(abs(fract((r - lo) / (13.0 * c.s)) - 0.5) * 13.0 * c.s - 6.5 * c.s, 0.7 * c.s);
  let col = c.acc * level * level * (rings * 0.20 + 0.012) + c.acc2 * crest * crest * 1.6;
  return col * window * voice * (1.0 - 0.6 * age);
}

// ------------------------------------------------------------ thought paths ---

// Thinking: six spiral paths, light running down them into the heart.
fn thought(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let amount = c.think * (1.0 - c.halt) * (1.0 - c.sealed);
  let x = r / c.rr;
  if (amount < 0.01 || x < 0.56 || x > 0.99) {
    return vec3<f32>(0.0);
  }
  let k = 1.5;
  let n = 6.0;
  let turn = (a - k * log(x)) * n / TAU;
  let cell = floor(turn + 0.5);
  let d = abs(turn - cell) * (TAU / n) * r / sqrt(1.0 + k * k);
  let lane = f32(u32(i32(cell) + 64) % 6u);
  let head = fract(x * 2.1 + m.spin.w + lane * 0.37);
  let pulse = pow(1.0 - head, 5.0) * c.still + (1.0 - c.still) * 0.3;
  let window = smoothstep(0.56, 0.64, x) * smoothstep(0.99, 0.88, x);
  let path = line(d, 0.7 * c.s) * 0.34 + (line(d, 1.7 * c.s) * 2.0 + halo(d, 6.0 * c.s) * 0.55) * pulse;
  return mix(c.acc, c.acc2, pulse) * path * window * amount;
}

// ---------------------------------------------------------------- task flow ---

// Executing: lanes of light leaving the core toward the task, ending in chevrons.
fn flow(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let amount = c.exec * (1.0 - c.halt) * (1.0 - c.sealed);
  let x = r / c.rr;
  if (amount < 0.01 || x < 0.57 || x > 1.24) {
    return vec3<f32>(0.0);
  }
  let off = wrap_pi(a - m.aim.x);
  if (abs(off) > 0.55) {
    return vec3<f32>(0.0);
  }
  var col = c.acc * exp(-pow(off / 0.30, 2.0)) * 0.09 * smoothstep(0.57, 0.75, x) * smoothstep(1.20, 0.90, x);
  let lane = round(off / 0.115);
  if (abs(lane) <= 3.0 && x < 1.10) {
    let d = abs(off - lane * 0.115) * r;
    let phase = fract(x * 3.2 - m.spin.z - lane * 0.31 - abs(lane) * 0.19);
    let dash = mix(0.55, pow(phase, 2.0) * 1.7, c.still) + 0.15;
    let fade = 1.0 - abs(lane) / 4.5;
    col += c.acc2 * (line(d, 1.5 * c.s) + halo(d, 4.5 * c.s) * 0.3) * dash * fade * smoothstep(0.57, 0.72, x) * smoothstep(1.10, 0.95, x);
  }
  // two chevrons pointing the way
  let dir = polar_dir(m.aim.x);
  let along = dot(q, dir) / c.rr;
  let across = abs(dot(q, vec2<f32>(-dir.y, dir.x))) / c.rr;
  for (var i = 0; i < 2; i++) {
    let tip = 1.17 + 0.055 * f32(i);
    let d = (along - (tip - across * 0.8)) * c.rr;
    let wing = step(across, 0.055);
    col += c.hot * (line(d, 1.8 * c.s) + halo(d, 5.0 * c.s) * 0.25) * wing * (1.2 - 0.45 * f32(i));
  }
  return col * amount;
}

// ------------------------------------------------------------ telemetry arcs ---

// Four quarter arcs: processor (top, one cell per core), memory (right),
// disk (bottom), network (left). A dim track, a bright fill, a bright tip.
fn gauges(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let at = GAUGE_R * c.rr;
  let half = 3.4 * c.s;
  if (abs(r - at) > half + 10.0 * c.s) {
    return vec3<f32>(0.0);
  }
  let span = TAU / 4.0 - 0.26;
  let quarter = floor(from_start(a, -TAU / 8.0) / (TAU / 4.0));
  let start = quarter * TAU / 4.0 - span * 0.5;
  let pos = from_start(a, start);
  if (pos > span + 0.05) {
    return vec3<f32>(0.0);
  }
  let inside = arc_cov(a, start, span, r);
  let across = band(r - at, -half, half);
  var value = u.telem.y;
  if (quarter > 1.5) {
    value = select(u.telem.w, u.telem.z, quarter < 2.5);
  }
  value = clamp(value, 0.0, 1.0);
  var col = vec3<f32>(0.0);
  if (quarter < 0.5) {
    let cores = clamp(round(u.misc.x), 1.0, 32.0);
    let cell = span / cores;
    let i = floor(pos / cell);
    let gap = min(pos - i * cell, (i + 1.0) * cell - pos) * r;
    let seg = smoothstep(0.6 * c.s, 1.6 * c.s, gap) * inside;
    let load = core_at(i32(i));
    let fill = band(r - at, -half, -half + 2.0 * half * max(load, 0.08));
    let warn = mix(c.acc2, AMBER, smoothstep(0.88, 0.97, load));
    col = c.acc * across * seg * 0.13 + warn * fill * seg * (0.55 + 0.6 * load);
  } else {
    let lit = band(pos * r, 0.0, span * value * r) * inside;
    let warn = mix(c.acc2, AMBER, smoothstep(0.88, 0.97, value) * step(quarter, 2.5));
    col = c.acc * across * inside * 0.13 + warn * across * lit * 0.85;
    let tip = polar_dir(start + span * value) * at;
    let q = polar_dir(a) * r;
    col += c.hot * halo(length(q - tip), 3.2 * c.s) * 1.1;
  }
  // quarter marks under the arc
  let marks = line(spoke_dist(pos, TAU / (span / 4.0), 0.0, r), 0.6 * c.s) * band(r - at, half + 2.0 * c.s, half + 5.0 * c.s) * inside;
  return col + c.acc * marks * 0.25;
}

// -------------------------------------------------------------------- frame ---

fn frame_ring(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let at = FRAME_R * c.rr;
  if (abs(r - at) > 14.0 * c.s) {
    return vec3<f32>(0.0);
  }
  let turn = m.spin.y;
  let ticks = line(spoke_dist(a, 120.0, turn, r), 0.55 * c.s) * band(r - at, 3.0 * c.s, 6.5 * c.s);
  let majors = line(spoke_dist(a, 12.0, turn, r), 0.8 * c.s) * band(r - at, 3.0 * c.s, 11.0 * c.s);
  var col = c.acc * (line(r - at, 0.55 * c.s) * 0.24 + ticks * 0.14 + majors * 0.42);
  // two long arcs give the silhouette a direction of rotation
  let arcs = arc_cov(a, turn * 2.0, 0.55, r) + arc_cov(a, turn * 2.0 + PI, 0.55, r);
  col += c.acc2 * arcs * line(r - at, 1.5 * c.s) * 0.55;
  // halted: the frame breaks into four heavy clamps
  if (c.halt > 0.01) {
    let clamp_a = arc_cov(a, TAU / 8.0 - 0.2, 0.4, r) + arc_cov(a, 3.0 * TAU / 8.0 - 0.2, 0.4, r)
      + arc_cov(a, 5.0 * TAU / 8.0 - 0.2, 0.4, r) + arc_cov(a, 7.0 * TAU / 8.0 - 0.2, 0.4, r);
    let heavy = c.alert * clamp_a * (band(r - at, -7.0 * c.s, 2.0 * c.s) * 1.1 + halo(r - at, 10.0 * c.s) * 0.2);
    col = mix(col, col * 0.35 + heavy, c.halt);
  }
  return col;
}

fn hold_ring(c: Ctx, q: vec2<f32>, r: f32, a: f32) -> vec3<f32> {
  let rc = HOLD_R * c.rr;
  if (c.confirm < 0.005 || abs(r - rc) > 0.08 * c.rr) {
    return vec3<f32>(0.0);
  }
  let pos = from_start(a, 0.0);
  let segf = pos * 60.0 / TAU;
  let seg_d = min(fract(segf), 1.0 - fract(segf)) * TAU / 60.0 * r;
  let seg = band(seg_d, 1.4 * c.s, 1e5) * band(r - rc, -3.2 * c.s, 3.2 * c.s);
  let lit = band(pos * r, 0.0, c.hold * TAU * r);
  let done = smoothstep(0.985, 1.0, c.hold);
  var col = AMBER * seg * 0.22 + mix(AMBER, c.hot, 0.45 + 0.4 * done) * seg * lit * (1.1 + 0.8 * done);
  let hp = polar_dir(c.hold * TAU) * rc;
  col += c.hot * (halo(length(q - hp), 3.0 * c.s) * 1.6 + halo(length(q - hp), 12.0 * c.s) * 0.35) * step(0.002, c.hold);
  col += AMBER * halo(r - rc, 12.0 * c.s) * 0.10;
  return col * c.confirm;
}

// ------------------------------------------------------------------ the orbit ---

// Orbit angle and radius → position relative to the centre and depth (-1..1,
// positive is toward the viewer).
fn orbit_pos(c: Ctx, angle: f32, radius: f32) -> vec3<f32> {
  let flat = vec2<f32>(cos(angle), sin(angle) * ORBIT_SQUASH) * radius * c.rr;
  let ct = cos(ORBIT_TILT);
  let st = sin(ORBIT_TILT);
  return vec3<f32>(flat.x * ct - flat.y * st, flat.x * st + flat.y * ct, sin(angle));
}

// Premultiplied colour and coverage of the satellites on one side (front: +1).
fn satellites(c: Ctx, q: vec2<f32>, side: f32) -> vec4<f32> {
  var col = vec3<f32>(0.0);
  var cover = 0.0;
  let count = i32(m.aim.w + 0.5);
  for (var i = 0; i < count; i++) {
    let sat = m.sat[i];
    if (sat.w < 0.01) {
      continue;
    }
    let p = orbit_pos(c, sat.x, sat.y);
    if (p.z * side < 0.0) {
      continue;
    }
    let near = 0.5 + 0.5 * p.z;
    let d = q - p.xy;
    let dist = length(d);
    let size = (5.0 + 3.0 * near) * c.s;
    if (dist > size * 4.5) {
      continue;
    }
    let tag = m.tag[i];
    let phase = i32(tag.x + 0.5);
    var tint = c.acc2;
    if (phase == 1) {
      tint = AMBER;
    } else if (phase == 2) {
      tint = c.hot;
    } else if (phase == 3) {
      tint = FAILED;
    }
    let dim = sat.w * (0.55 + 0.45 * near);
    // body, core spark and glow
    let body = band(dist, 0.0, size * 0.55);
    var one = tint * (body * 0.9 + halo(dist, size * 1.7) * (0.22 + 0.3 * tag.y)) + c.hot * halo(dist, size * 0.28) * 0.9;
    // progress: a ring that fills; an unknown task sweeps a quarter
    let ring = size + 3.0 * c.s;
    let sweep = angle_of(d);
    var lit = 0.0;
    if (sat.z >= 0.0) {
      lit = arc_cov(sweep, 0.0, clamp(sat.z, 0.0, 1.0) * TAU, ring);
    } else {
      lit = arc_cov(sweep, c.t * 2.4 * c.still + f32(i), TAU * 0.25, ring);
    }
    one += tint * line(dist - ring, 1.0 * c.s) * (0.22 + lit * 0.95);
    // needs you: a second ring so it does not rely on colour
    if (phase == 1) {
      one += tint * line(dist - ring - 5.0 * c.s, 0.7 * c.s) * 0.8;
    }
    // failed: a cross
    if (phase == 3) {
      let arm = min(abs(d.x - d.y), abs(d.x + d.y)) * 0.7071;
      one = one * (1.0 - body) + tint * body * 0.35 + c.hot * line(arm, 0.9 * c.s) * band(dist, 0.0, size * 0.8);
    }
    col += one * dim;
    cover = max(cover, band(dist, 0.0, ring + c.s) * dim);
  }
  return vec4<f32>(col, cover);
}

// The path the satellites follow, only while there is one.
fn orbit_path(c: Ctx, q: vec2<f32>) -> vec3<f32> {
  if (m.aim.w < 0.5) {
    return vec3<f32>(0.0);
  }
  let ct = cos(ORBIT_TILT);
  let st = sin(ORBIT_TILT);
  let flat = vec2<f32>(q.x * ct + q.y * st, -q.x * st + q.y * ct);
  let squashed = vec2<f32>(flat.x, flat.y / ORBIT_SQUASH);
  let len = length(squashed);
  let grad = length(vec2<f32>(squashed.x, squashed.y / ORBIT_SQUASH)) / max(len, 1.0);
  var col = vec3<f32>(0.0);
  for (var i = 0; i < i32(m.aim.w + 0.5); i++) {
    let d = (len - m.sat[i].y * c.rr) / grad;
    col = max(col, c.acc * line(d, 0.5 * c.s) * 0.16 * m.sat[i].w);
  }
  return col;
}

// --------------------------------------------- unlock + directive shockwaves ---

fn lock_waves(c: Ctx, r: f32, a: f32) -> vec3<f32> {
  let rr = c.rr;
  var col = vec3<f32>(0.0);
  if (c.unlock > 0.005) {
    let k = 1.0 - c.unlock;
    let sr = (0.18 + 3.4 * k) * rr;
    let w = (2.0 + 16.0 * k) * c.s;
    col += c.hot * (line(r - sr, 1.6 * c.s) * 2.2 + halo(r - sr, w) * 0.9) * c.unlock;
    let sr2 = (0.18 + 2.3 * k) * rr;
    col += c.acc2 * (line(r - sr2, 0.9 * c.s) + halo(r - sr2, w * 0.6) * 0.5) * c.unlock * 0.75;
    col += c.hot * exp(-pow(r / (rr * (0.22 + 0.5 * k)), 2.0)) * 2.2 * c.unlock * c.unlock;
  }
  if (c.directive > 0.005) {
    let k = 1.0 - c.directive;
    let sr = (0.24 + 1.9 * k) * rr;
    col += mix(c.acc2, c.hot, 0.5) * (line(r - sr, 1.2 * c.s) * 1.5 + halo(r - sr, (3.0 + 10.0 * k) * c.s) * 0.5) * c.directive;
    let ticks = line(spoke_dist(a, 48.0, 0.0, r), 0.7 * c.s) * band(r, sr - 10.0 * c.s, sr + 10.0 * c.s);
    col += c.hot * ticks * c.directive * 0.85;
  }
  return col;
}

// ------------------------------------------------------------------- aperture ---

// How far the blades are open (the hole's inner radius, fraction of R).
fn opening(c: Ctx) -> f32 {
  var open = 0.435;
  open = mix(open, 0.505 + 0.02 * c.mic, c.listen);
  open = mix(open, 0.415, c.think);
  open = mix(open, 0.455, c.exec);
  open = mix(open, 0.44 + 0.035 * c.out, c.speak);
  return mix(open, 0.072, max(c.halt, c.sealed));
}

// Premultiplied aperture: eight straight-edged blades that overlap like a
// camera's, so closing them leaves a pinwheel of seams and no hole.
fn aperture(c: Ctx, q: vec2<f32>, r: f32) -> vec4<f32> {
  let outer = BLADE_R * c.rr;
  if (r > outer + 14.0 * c.s) {
    return vec4<f32>(0.0);
  }
  let shut = max(c.halt, c.sealed);
  let hole = opening(c) * c.rr;
  let turn = m.spin.x;
  var d: array<f32, 8>;
  for (var k = 0; k < 8; k++) {
    d[k] = dot(q, polar_dir(turn + f32(k) * TAU / 8.0)) - hole;
  }
  var blade = -1;
  for (var k = 0; k < 8; k++) {
    if (d[k] > 0.0 && d[(k + 7) % 8] <= 0.0) {
      blade = k;
    }
  }
  var col = vec3<f32>(0.0);
  var alpha = 0.0;
  let body = band(r, -1.0, outer);
  if (blade >= 0 && body > 0.0) {
    let normal = polar_dir(turn + f32(blade) * TAU / 8.0);
    let edge = min(d[blade], -d[(blade + 7) % 8]);
    let light = 0.5 + 0.5 * dot(normal, vec2<f32>(-0.6, -0.8));
    // brushed dark glass: lit from the upper left, each blade a shade apart
    var metal = vec3<f32>(0.006, 0.007, 0.010) + vec3<f32>(0.022, 0.024, 0.030) * light * light;
    metal += c.acc * (0.018 + 0.030 * light) * (1.0 - 0.4 * shut);
    metal += c.acc * halo(edge, 7.0 * c.s) * (0.07 + 0.10 * shut);
    let reach = (r - max(hole, 0.0)) / max(outer - hole, 1.0);
    metal *= 1.0 - 0.45 * clamp(reach, 0.0, 1.0) * shut;
    alpha = mix(0.78, 0.985, shut);
    col = metal * alpha;
    // the lit edge of each blade: its spectrum band while listening
    let voice = max(spec_at(blade * 5 + 2) * c.listen, c.out * c.speak * 0.7);
    let rim = line(edge - 0.7 * c.s, 0.75 * c.s);
    col += mix(c.acc, c.acc2, light) * rim * (0.30 + 0.35 * light + 0.9 * voice);
    col += c.acc2 * halo(edge, 4.0 * c.s) * voice * 0.4;
    // shut: the seams burn
    col += c.acc * (halo(edge, 2.2 * c.s) * 1.1 + halo(edge, 9.0 * c.s) * 0.16) * c.halt * (0.8 + 0.2 * c.alarm);
    col *= body;
    alpha *= body;
  }
  // the lip of the opening, and the housing ring
  if (hole > 1.0) {
    var lip = -1e5;
    for (var k = 0; k < 8; k++) {
      lip = max(lip, d[k]);
    }
    col += c.acc2 * (line(lip, 0.8 * c.s) * 0.55 + halo(lip, 5.0 * c.s) * 0.10) * band(r, -1.0, outer);
  }
  let flash = clamp(m.aim.y, 0.0, 1.0);
  col += mix(c.acc, c.hot, flash) * line(r - outer, 1.1 * c.s) * (0.55 + 0.6 * flash);
  col += c.acc * line(r - outer - 6.0 * c.s, 0.5 * c.s) * 0.22;
  // the hub that holds a shut aperture
  if (shut > 0.01) {
    let hub = band(r, -1.0, 0.085 * c.rr);
    let under = vec3<f32>(0.004, 0.004, 0.006);
    col = mix(col, under, hub * shut);
    alpha = mix(alpha, 1.0, hub * shut);
    col += c.acc * line(r - 0.085 * c.rr, 1.4 * c.s) * shut * 1.3;
    col += c.hot * halo(r, 0.022 * c.rr) * shut * (0.9 + 0.5 * c.alarm * c.still);
  }
  // sealed: the four-quadrant cross and its cold scan
  if (c.sealed > 0.005 && r < outer) {
    let arm_d = min(abs(q.x), abs(q.y));
    let along = band(r, 0.085 * c.rr, outer);
    var cross = c.hot * line(arm_d, 1.25 * c.s) * along * 1.4 + c.acc * halo(arm_d, 5.5 * c.s) * along * 0.5;
    cross += c.acc2 * line(arm_d, 4.5 * c.s) * band(r, outer - 0.06 * c.rr, outer) * 0.9;
    let scan_y = (fract(max(u.lock.w, 0.0) * 0.25 * c.still) * 2.4 - 1.2) * outer;
    cross += c.acc2 * (halo(q.y - scan_y, 2.5 * c.s) * 0.5 + halo(q.y - scan_y, 16.0 * c.s) * 0.12);
    col += cross * c.sealed;
  }
  return vec4<f32>(col, clamp(alpha, 0.0, 1.0));
}

// ---------------------------------------------------------------------- main ---

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  let p = frag.xy;
  let c = context();
  let d0 = p - u.center.xy;
  let core_d = length(d0);
  let q = core_plane(d0 - u.parallax.xy * u.parallax.z * 0.35);
  let r = length(q);

  var col = vec3<f32>(0.0);
  if (core_d < 1.45 * c.rr) {
    let a = angle_of(q);
    col += heart_glow(c, r);
    col += ribbon(c, r, a);
    col += waves(c, r);
    col += thought(c, r, a);
    col += flow(c, q, r, a);
    col += gauges(c, r, a);
    col += frame_ring(c, r, a);
    col += hold_ring(c, q, r, a);
    col += orbit_path(c, q) + satellites(c, q, -1.0).rgb * 0.7;
  }
  col += floor_pool(c, p);
  if (c.unlock > 0.005 || c.directive > 0.005) {
    col += lock_waves(c, r, angle_of(q));
  }
  col *= max(u.color_a.w, 0.0);

  if (u.time.w < 0.5) {
    // a quiet neutral room, barely lit by the core itself
    let spill = c.acc * 0.010 * exp(-pow(core_d / (1.3 * c.rr), 2.0));
    let shade = 1.0 - 0.35 * clamp(length((p - u.res.xy * 0.5) * u.res.zw) * 1.2 - 0.2, 0.0, 1.0);
    return vec4<f32>(u.backdrop.rgb * shade + spill + col, 1.0);
  }
  let veil = clamp(u.backdrop.w, 0.0, 1.0) * exp(-pow(core_d / (1.55 * c.rr), 2.0));
  let line_a = clamp(dot(col, LUMA) * 1.4, 0.0, 0.85);
  let alpha = 1.0 - (1.0 - veil) * (1.0 - line_a);
  return vec4<f32>(col + u.backdrop.rgb * veil * (1.0 - line_a), alpha);
}

@fragment
fn fs_front(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  let c = context();
  let q = core_plane(frag.xy - u.center.xy);
  var out = aperture(c, q, length(q));
  if (m.aim.w > 0.5) {
    let s = satellites(c, q, 1.0);
    out = vec4<f32>(out.rgb * (1.0 - s.a) + s.rgb, out.a * (1.0 - s.a) + s.a);
  }
  return out * min(max(u.color_a.w, 0.0), 1.0);
}

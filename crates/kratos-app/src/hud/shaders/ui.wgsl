// KRATOS · ui.wgsl — holographic HUD primitives (HUD Mark II).
//
// Instanced SDF primitives for the screen-space overlay and for the two wing
// textures that the compositor projects in perspective: arcs and gauge rings,
// radial tick rails, luminous rules that fade at both ends, spline segments
// with gradient area fills, corner brackets, glyph icons, diamonds, glows.
// One quad per instance (4-vertex strip); every edge is analytically
// anti-aliased in pixel space. Output is premultiplied alpha; kinds >= 100 are
// additive (alpha 0) so light adds up like a projection instead of occluding.

struct Ui {
  res: vec4<f32>,               // target width, height, 1/width, 1/height
  misc: vec4<f32>,              // time (s), encode sRGB manually (1), DPI/layer scale, unused
  clips: array<vec4<f32>, 16>,  // clip rects x, y, w, h (index 0 = none)
};

@group(0) @binding(0) var<uniform> u: Ui;

struct Inst {
  @location(0) rect: vec4<f32>,
  @location(1) color: vec4<f32>,
  @location(2) color2: vec4<f32>,
  @location(3) p0: vec4<f32>,
  @location(4) p1: vec4<f32>,
  @location(5) info: vec4<f32>,  // kind, clip index, feather px, extra expand px
};

struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) px: vec2<f32>,
  @location(1) @interpolate(flat) rect: vec4<f32>,
  @location(2) @interpolate(flat) color: vec4<f32>,
  @location(3) @interpolate(flat) color2: vec4<f32>,
  @location(4) @interpolate(flat) p0: vec4<f32>,
  @location(5) @interpolate(flat) p1: vec4<f32>,
  @location(6) @interpolate(flat) info: vec4<f32>,
};

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Inst) -> VsOut {
  let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
  let pad = max(inst.info.z, 0.5) + 1.0 + max(inst.info.w, 0.0);
  let lo = inst.rect.xy - vec2<f32>(pad, pad);
  let hi = inst.rect.xy + inst.rect.zw + vec2<f32>(pad, pad);
  let px = mix(lo, hi, corner);
  var out: VsOut;
  out.pos = vec4<f32>(px.x * u.res.z * 2.0 - 1.0, 1.0 - px.y * u.res.w * 2.0, 0.0, 1.0);
  out.px = px;
  out.rect = inst.rect;
  out.color = inst.color;
  out.color2 = inst.color2;
  out.p0 = inst.p0;
  out.p1 = inst.p1;
  out.info = inst.info;
  return out;
}

fn sd_rbox(q: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
  let rr = clamp(r, 0.0, min(h.x, h.y));
  let d = abs(q) - h + vec2<f32>(rr, rr);
  return length(max(d, vec2<f32>(0.0, 0.0))) + min(max(d.x, d.y), 0.0) - rr;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
  let pa = p - a;
  let ba = b - a;
  let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
  return length(pa - ba * h);
}

fn sd_triangle(p_in: vec2<f32>, r: f32) -> f32 {
  let k = 1.7320508;
  var p = vec2<f32>(abs(p_in.x) - r, p_in.y + r / k);
  if (p.x + k * p.y > 0.0) {
    p = vec2<f32>(p.x - k * p.y, -k * p.x - p.y) * 0.5;
  }
  p.x = p.x - clamp(p.x, -2.0 * r, 0.0);
  return -length(p) * sign(p.y);
}

fn sd_hexagon(p_in: vec2<f32>, r: f32) -> f32 {
  let k = vec3<f32>(-0.866025404, 0.5, 0.577350269);
  var p = abs(p_in);
  p = p - 2.0 * min(dot(k.xy, p), 0.0) * k.xy;
  p = p - vec2<f32>(clamp(p.x, -k.z * r, k.z * r), r);
  return length(p) * sign(p.y);
}

// Clockwise angle from 12 o'clock, 0..TAU.
fn angle_of(v: vec2<f32>) -> f32 {
  let a = atan2(v.x, -v.y);
  return select(a, a + TAU, a < 0.0);
}

fn cover(d: f32, fe: f32) -> f32 {
  return 1.0 - smoothstep(-fe * 0.5, fe * 0.5, d);
}

// premultiplied "src over dst"
fn over(dst: vec4<f32>, c: vec3<f32>, a: f32) -> vec4<f32> {
  let aa = clamp(a, 0.0, 1.0);
  return vec4<f32>(c * aa, aa) + dst * (1.0 - aa);
}

fn halo(d: f32, w: f32) -> f32 {
  return exp(-pow(max(d, 0.0) / max(w, 0.1), 2.0));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
  let lo = c * 12.92;
  let hi = 1.055 * pow(max(c, vec3<f32>(0.0, 0.0, 0.0)), vec3<f32>(1.0 / 2.4, 1.0 / 2.4, 1.0 / 2.4)) - 0.055;
  return select(hi, lo, c <= vec3<f32>(0.0031308, 0.0031308, 0.0031308));
}

// kind 0: rounded rect; p0 = radius, gradient (0 none, 1 horizontal, 2 vertical),
// border width, outer glow px; p1 = border/glow colour
fn k_rect(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, color2: vec4<f32>, p0: vec4<f32>, p1: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let h = rect.zw * 0.5;
  let d = sd_rbox(p - c, h, p0.x);
  var base = color;
  if (p0.y > 0.5 && p0.y < 1.5) {
    base = mix(color, color2, clamp((p.x - rect.x) / max(rect.z, 1.0), 0.0, 1.0));
  } else if (p0.y >= 1.5) {
    base = mix(color, color2, clamp((p.y - rect.y) / max(rect.w, 1.0), 0.0, 1.0));
  }
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  if (p0.w > 0.0 && d > 0.0) {
    o = over(o, p1.rgb, halo(d, p0.w) * p1.a * 0.55);
  }
  o = over(o, base.rgb, cover(d, fe) * base.a);
  if (p0.z > 0.0) {
    o = over(o, p1.rgb, cover(abs(d + p0.z * 0.5) - p0.z * 0.5, fe) * p1.a);
  }
  return o;
}

// kind 1: arc / ring; p0 = radius, half thickness, start angle, end angle;
// p1 = dashes, duty, round caps, glow px; color2.a > 0 => sweep gradient
fn k_arc(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, color2: vec4<f32>, p0: vec4<f32>, p1: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let v = p - c;
  let dist = length(v);
  let radius = p0.x;
  let ht = p0.y;
  let a0 = p0.z;
  let a1 = p0.w;
  let sweep = a1 - a0;
  var rel = angle_of(v) - a0;
  rel = rel - floor(rel / TAU) * TAU;
  let radial = abs(dist - radius) - ht;
  var d = radial;
  var tpos = rel / max(sweep, 1e-4);
  if (sweep < TAU - 1e-3) {
    if (rel > sweep) {
      let past_end = (rel - sweep) * dist;
      let before_start = (TAU - rel) * dist;
      if (p1.z > 0.5) {
        let pa = c + vec2<f32>(sin(a0), -cos(a0)) * radius;
        let pb = c + vec2<f32>(sin(a1), -cos(a1)) * radius;
        d = min(length(p - pa), length(p - pb)) - ht;
      } else {
        d = max(radial, min(past_end, before_start));
      }
      tpos = select(0.0, 1.0, past_end < before_start);
    } else if (p1.z < 0.5) {
      d = max(radial, max(-rel * dist, (rel - sweep) * dist));
    }
  }
  if (p1.x > 0.5) {
    let seg = min(sweep, TAU) / p1.x;
    let fpos = (rel - floor(rel / seg) * seg) * dist;
    let on = seg * dist * clamp(p1.y, 0.05, 0.95);
    d = max(d, max(-fpos, fpos - on));
  }
  var col = color;
  if (color2.a > 0.0) {
    col = mix(color, color2, clamp(tpos, 0.0, 1.0));
  }
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  if (p1.w > 0.0 && d > 0.0) {
    o = over(o, col.rgb, halo(d, p1.w) * 0.5 * col.a);
  }
  return over(o, col.rgb, cover(d, fe) * col.a);
}

// kind 2: capsule line; p0 = x0, y0, x1, y1;
// p1 = half thickness, glow px, fade (0 none, 1 both ends, 2 toward the end), dash period px
fn k_line(p: vec2<f32>, color: vec4<f32>, color2: vec4<f32>, p0: vec4<f32>, p1: vec4<f32>, fe: f32) -> vec4<f32> {
  let a = p0.xy;
  let b = p0.zw;
  let ba = b - a;
  let len2 = max(dot(ba, ba), 1e-6);
  let tt = clamp(dot(p - a, ba) / len2, 0.0, 1.0);
  var d = length(p - a - ba * tt) - p1.x;
  if (p1.w > 0.5) {
    let along = tt * sqrt(len2);
    let fpos = along - floor(along / p1.w) * p1.w;
    d = max(d, fpos - p1.w * 0.55);
  }
  var col = color;
  if (color2.a > 0.0) {
    col = mix(color, color2, tt);
  }
  var fade = 1.0;
  if (p1.z > 0.5 && p1.z < 1.5) {
    fade = smoothstep(0.0, 0.22, tt) * smoothstep(1.0, 0.78, tt);
  } else if (p1.z >= 1.5) {
    fade = 1.0 - tt;
  }
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  if (p1.y > 0.0 && d > 0.0) {
    o = over(o, col.rgb, halo(d, p1.y) * 0.5 * col.a * fade);
  }
  return over(o, col.rgb, cover(d, fe) * col.a * fade);
}

// kind 3: radial Gaussian glow; p0.x = sigma px, p0.y = vertical squash (0 = round)
fn k_glow(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  var v = p - c;
  if (p0.y > 0.0) {
    v.y = v.y / p0.y;
  }
  let sigma = max(p0.x, 0.5);
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), color.rgb, exp(-dot(v, v) / (sigma * sigma)) * color.a);
}

// kind 5: HUD corner brackets around the rect; p0 = arm length, half thickness, glow px
fn k_brackets(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let h = rect.zw * 0.5;
  let q = abs(p - c);
  let d1 = sd_segment(q, vec2<f32>(h.x - p0.x, h.y), h);
  let d2 = sd_segment(q, vec2<f32>(h.x, h.y - p0.x), h);
  let d = min(d1, d2) - p0.y;
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  if (p0.z > 0.0 && d > 0.0) {
    o = over(o, color.rgb, halo(d, p0.z) * 0.45 * color.a);
  }
  return over(o, color.rgb, cover(d, fe) * color.a);
}

// kind 6: radial tick rail around the rect centre; p0 = inner radius, outer radius, start angle, end angle;
// p1 = tick count, major every n, major extra length px, half width px; color = minor, color2 = major
fn k_ticks(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, color2: vec4<f32>, p0: vec4<f32>, p1: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let v = p - c;
  let n = max(floor(p1.x + 0.5), 1.0);
  let sweep = p0.w - p0.z;
  let full = sweep >= TAU - 1e-3;
  let step_a = select(sweep / max(n - 1.0, 1.0), TAU / n, full);
  var rel = angle_of(v) - p0.z;
  rel = rel - floor(rel / TAU) * TAU;
  if (!full && rel > sweep + step_a * 0.5 && rel < TAU - step_a * 0.5) {
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
  }
  var idx = floor(rel / step_a + 0.5);
  if (full) {
    idx = idx - floor(idx / n) * n;
  } else if (rel >= TAU - step_a * 0.5) {
    idx = 0.0;
  }
  idx = clamp(idx, 0.0, n - 1.0);
  let every = max(floor(p1.y + 0.5), 1.0);
  let major = (idx - floor(idx / every) * every) < 0.5;
  let r1 = select(p0.y, p0.y + p1.z, major);
  let ang = p0.z + idx * step_a;
  let dir = vec2<f32>(sin(ang), -cos(ang));
  let d = sd_segment(v, dir * p0.x, dir * r1) - p1.w;
  let col = select(color, color2, major);
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), col.rgb, cover(d, fe) * col.a);
}

// kind 7: area under a segment down to a baseline; p0 = x0, y0, x1, y1; p1.x = baseline y;
// vertical gradient color (at the line) → color2 (at the baseline)
fn k_area(p: vec2<f32>, color: vec4<f32>, color2: vec4<f32>, p0: vec4<f32>, p1: vec4<f32>, fe: f32) -> vec4<f32> {
  let x0 = min(p0.x, p0.z);
  let x1 = max(p0.x, p0.z);
  if (p.x < x0 || p.x >= x1) {
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
  }
  let t = clamp((p.x - p0.x) / max(p0.z - p0.x, 1e-4), 0.0, 1.0);
  let top = mix(p0.y, p0.w, t);
  let base = p1.x;
  let inside = cover(top - p.y, fe) * cover(p.y - base, fe);
  let g = clamp((p.y - top) / max(base - top, 1.0), 0.0, 1.0);
  let col = mix(color, color2, g);
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), col.rgb, inside * col.a);
}

// kind 8: microphone glyph; p0.x = stroke px, p0.y = 1 fills the capsule
fn k_mic(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let sz = max(min(rect.z, rect.w), 1.0);
  let q = (p - c) / sz;
  let sw = p0.x / sz * 0.5;
  let body = sd_rbox(q - vec2<f32>(0.0, -0.13), vec2<f32>(0.125, 0.215), 0.125);
  var d_body = abs(body) - sw;
  if (p0.y > 0.5) {
    d_body = body;
  }
  let cv = q - vec2<f32>(0.0, -0.07);
  let cradle = max(abs(length(cv) - 0.25) - sw, -cv.y);
  let stem = sd_segment(q, vec2<f32>(0.0, 0.18), vec2<f32>(0.0, 0.33)) - sw;
  let foot = sd_segment(q, vec2<f32>(-0.13, 0.33), vec2<f32>(0.13, 0.33)) - sw;
  let d = min(min(d_body, cradle), min(stem, foot)) * sz;
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), color.rgb, cover(d, fe) * color.a);
}

// kind 9: speaker glyph; p0.x = stroke px, p0.y = 1 sound waves, 0 muted cross
fn k_speaker(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let sz = max(min(rect.z, rect.w), 1.0);
  let q = (p - c) / sz - vec2<f32>(-0.06, 0.0);
  let sw = p0.x / sz * 0.5;
  let magnet = sd_rbox(q - vec2<f32>(-0.25, 0.0), vec2<f32>(0.065, 0.085), 0.02);
  let tx = clamp((q.x + 0.19) / 0.19, 0.0, 1.0);
  let half_h = mix(0.085, 0.24, tx);
  let cone = max(max(-0.19 - q.x, q.x), (abs(q.y) - half_h) * 0.78);
  var d = min(magnet, cone);
  if (p0.y > 0.5) {
    let r = length(q);
    let cut = max(abs(atan2(q.y, q.x)) - 0.8, 0.0) * r;
    let w1 = max(abs(r - 0.13) - sw, cut);
    let w2 = max(abs(r - 0.27) - sw, cut);
    d = min(d, min(w1, w2));
  } else {
    let x1 = sd_segment(q, vec2<f32>(0.09, -0.1), vec2<f32>(0.29, 0.1)) - sw;
    let x2 = sd_segment(q, vec2<f32>(0.09, 0.1), vec2<f32>(0.29, -0.1)) - sw;
    d = min(d, min(x1, x2));
  }
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), color.rgb, cover(d * sz, fe) * color.a);
}

// kind 10: prompt chevron; p0.x = half thickness px
fn k_chevron(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let h = rect.zw * 0.5;
  let a = c + vec2<f32>(-h.x * 0.45, -h.y * 0.8);
  let tip = c + vec2<f32>(h.x * 0.45, 0.0);
  let b = c + vec2<f32>(-h.x * 0.45, h.y * 0.8);
  let d = min(sd_segment(p, a, tip), sd_segment(p, tip, b)) - p0.x;
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), color.rgb, cover(d, fe) * color.a);
}

// kind 11: pointy-top hexagon outline (p0.x = half stroke px) or filled (p0.y = 1); p0.z = glow px
fn k_hex(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let r = min(rect.z, rect.w) * 0.5 * 0.866;
  let hd = sd_hexagon((p - c).yx, r);
  var d = abs(hd) - p0.x;
  if (p0.y > 0.5) {
    d = hd;
  }
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  if (p0.z > 0.0 && d > 0.0) {
    o = over(o, color.rgb, halo(d, p0.z) * 0.5 * color.a);
  }
  return over(o, color.rgb, cover(d, fe) * color.a);
}

// kind 12: line icons in a unit box; p0.x = icon id, p0.y = stroke px
//  0 check · 1 cross · 2 bolt · 3 wave · 4 shield · 5 info · 6 spark · 7 minimize
//  8 lines (brief) · 9 stop · 10 play · 11 chevron-right (command) · 12 gear
fn k_icon(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let sz = max(min(rect.z, rect.w), 1.0);
  let q = (p - c) / sz;
  let sw = p0.y / sz * 0.5;
  let id = i32(p0.x + 0.5);
  var d = 1e5;
  switch id {
    case 0: {
      d = min(sd_segment(q, vec2<f32>(-0.32, 0.02), vec2<f32>(-0.1, 0.25)), sd_segment(q, vec2<f32>(-0.1, 0.25), vec2<f32>(0.34, -0.24))) - sw;
    }
    case 1: {
      d = min(sd_segment(q, vec2<f32>(-0.28, -0.28), vec2<f32>(0.28, 0.28)), sd_segment(q, vec2<f32>(-0.28, 0.28), vec2<f32>(0.28, -0.28))) - sw;
    }
    case 2: {
      let a = sd_segment(q, vec2<f32>(0.1, -0.42), vec2<f32>(-0.2, 0.04));
      let b = sd_segment(q, vec2<f32>(-0.2, 0.04), vec2<f32>(0.2, -0.04));
      let e = sd_segment(q, vec2<f32>(0.2, -0.04), vec2<f32>(-0.1, 0.42));
      d = min(min(a, b), e) - sw;
    }
    case 3: {
      var m = 1e5;
      for (var i = 0; i < 5; i = i + 1) {
        let x = -0.32 + f32(i) * 0.16;
        let hh = select(0.12, 0.3, i == 2) + select(0.0, 0.08, i == 1 || i == 3);
        m = min(m, sd_segment(q, vec2<f32>(x, -hh), vec2<f32>(x, hh)));
      }
      d = m - sw;
    }
    case 4: {
      let top = sd_segment(q, vec2<f32>(-0.3, -0.28), vec2<f32>(0.3, -0.28));
      let l = sd_segment(q, vec2<f32>(-0.3, -0.28), vec2<f32>(-0.3, 0.02));
      let r = sd_segment(q, vec2<f32>(0.3, -0.28), vec2<f32>(0.3, 0.02));
      let bl = sd_segment(q, vec2<f32>(-0.3, 0.02), vec2<f32>(0.0, 0.38));
      let br = sd_segment(q, vec2<f32>(0.3, 0.02), vec2<f32>(0.0, 0.38));
      d = min(min(min(top, l), min(r, bl)), br) - sw;
    }
    case 5: {
      let stem = sd_segment(q, vec2<f32>(0.0, -0.04), vec2<f32>(0.0, 0.3)) - sw;
      let dot_ = length(q - vec2<f32>(0.0, -0.26)) - sw * 1.6;
      d = min(stem, dot_);
    }
    case 6: {
      let v = sd_segment(q, vec2<f32>(0.0, -0.36), vec2<f32>(0.0, 0.36));
      let h = sd_segment(q, vec2<f32>(-0.36, 0.0), vec2<f32>(0.36, 0.0));
      let a = sd_segment(q, vec2<f32>(-0.2, -0.2), vec2<f32>(0.2, 0.2));
      let b = sd_segment(q, vec2<f32>(-0.2, 0.2), vec2<f32>(0.2, -0.2));
      d = min(min(v, h) - sw, min(a, b) - sw * 0.6);
    }
    case 7: {
      d = sd_segment(q, vec2<f32>(-0.28, 0.0), vec2<f32>(0.28, 0.0)) - sw;
    }
    case 8: {
      let a = sd_segment(q, vec2<f32>(-0.3, -0.22), vec2<f32>(0.3, -0.22));
      let b = sd_segment(q, vec2<f32>(-0.3, 0.0), vec2<f32>(0.14, 0.0));
      let e = sd_segment(q, vec2<f32>(-0.3, 0.22), vec2<f32>(0.24, 0.22));
      d = min(min(a, b), e) - sw;
    }
    case 9: {
      d = sd_rbox(q, vec2<f32>(0.22, 0.22), 0.05);
    }
    case 10: {
      d = sd_triangle(vec2<f32>(q.y, q.x - 0.04), 0.26) - 0.03;
    }
    case 11: {
      d = min(sd_segment(q, vec2<f32>(-0.14, -0.28), vec2<f32>(0.16, 0.0)), sd_segment(q, vec2<f32>(0.16, 0.0), vec2<f32>(-0.14, 0.28))) - sw;
    }
    default: {
      let r = length(q);
      let teeth = abs(fract(angle_of(q) / TAU * 8.0) - 0.5) * 2.0;
      let outer = r - (0.3 + 0.07 * smoothstep(0.35, 0.65, teeth));
      d = max(outer, -(r - 0.12));
    }
  }
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), color.rgb, cover(d * sz, fe) * color.a);
}

// kind 13: diamond (rotated square) inscribed in rect; p0.x = half stroke px (0 = filled), p0.y = glow px
fn k_diamond(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let h = min(rect.z, rect.w) * 0.5;
  let q = abs(p - c);
  let sd = (q.x + q.y - h) * 0.70710678;
  var d = sd;
  if (p0.x > 0.0) {
    d = abs(sd) - p0.x;
  }
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  if (p0.y > 0.0 && d > 0.0) {
    o = over(o, color.rgb, halo(d, p0.y) * 0.5 * color.a);
  }
  return over(o, color.rgb, cover(d, fe) * color.a);
}

// kind 14: animated hazard stripes in a rounded rect; p0 = stripe px, speed px/s, radius
fn k_hazard(p: vec2<f32>, rect: vec4<f32>, color: vec4<f32>, color2: vec4<f32>, p0: vec4<f32>, fe: f32) -> vec4<f32> {
  let c = rect.xy + rect.zw * 0.5;
  let d = sd_rbox(p - c, rect.zw * 0.5, p0.z);
  let width = max(p0.x, 2.0);
  let k = (p.x + p.y - u.misc.x * p0.y) / width;
  let tri = abs(fract(k * 0.5) - 0.5) * 2.0;
  let e = fe / width;
  let stripe = smoothstep(0.5 - e, 0.5 + e, tri);
  let col = mix(color2, color, stripe);
  return over(vec4<f32>(0.0, 0.0, 0.0, 0.0), col.rgb, cover(d, fe) * col.a);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
  let p = in.px;
  let ci = i32(in.info.y + 0.5);
  if (ci > 0) {
    let cr = u.clips[min(ci, 15)];
    if (p.x < cr.x || p.y < cr.y || p.x > cr.x + cr.z || p.y > cr.y + cr.w) {
      discard;
    }
  }
  var kind = i32(in.info.x + 0.5);
  var additive = false;
  if (kind >= 100) {
    kind = kind - 100;
    additive = true;
  }
  let fe = max(in.info.z, 0.5);
  var o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
  switch kind {
    case 0: {
      o = k_rect(p, in.rect, in.color, in.color2, in.p0, in.p1, fe);
    }
    case 1: {
      o = k_arc(p, in.rect, in.color, in.color2, in.p0, in.p1, fe);
    }
    case 2: {
      o = k_line(p, in.color, in.color2, in.p0, in.p1, fe);
    }
    case 3: {
      o = k_glow(p, in.rect, in.color, in.p0);
    }
    case 5: {
      o = k_brackets(p, in.rect, in.color, in.p0, fe);
    }
    case 6: {
      o = k_ticks(p, in.rect, in.color, in.color2, in.p0, in.p1, fe);
    }
    case 7: {
      o = k_area(p, in.color, in.color2, in.p0, in.p1, fe);
    }
    case 8: {
      o = k_mic(p, in.rect, in.color, in.p0, fe);
    }
    case 9: {
      o = k_speaker(p, in.rect, in.color, in.p0, fe);
    }
    case 10: {
      o = k_chevron(p, in.rect, in.color, in.p0, fe);
    }
    case 11: {
      o = k_hex(p, in.rect, in.color, in.p0, fe);
    }
    case 12: {
      o = k_icon(p, in.rect, in.color, in.p0, fe);
    }
    case 13: {
      o = k_diamond(p, in.rect, in.color, in.p0, fe);
    }
    case 14: {
      o = k_hazard(p, in.rect, in.color, in.color2, in.p0, fe);
    }
    default: {
      o = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
  }
  if (o.a <= 0.0004) {
    discard;
  }
  var rgb = o.rgb;
  if (u.misc.y > 0.5) {
    rgb = linear_to_srgb(o.rgb / o.a) * o.a;
  }
  return vec4<f32>(rgb, select(o.a, 0.0, additive));
}

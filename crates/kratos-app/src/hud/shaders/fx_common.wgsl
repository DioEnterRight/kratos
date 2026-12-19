// KRATOS · fx_common.wgsl — shared header of the HUD Mark II compositor.
// fx.rs prepends it to fx_composite.wgsl and fx_glass.wgsl. The structs mirror
// `frame.rs` field-for-field (WingFx, GlassShape, FxParams); sizes are pinned
// by naga-layout tests. Every texture holds premultiplied linear colour.

struct WingFx {
  inv_h: array<vec4<f32>, 3>,    // screen px (x, y, 1) → wing (u, v, w) rows; all zero = hidden
  corners: array<vec4<f32>, 2>,  // projected TL, TR, BR, BL (px)
  look: vec4<f32>,               // opacity, flicker, scanlines per 100 px, chromatic split (px)
  tint: vec4<f32>,               // hologram tint rgb, glass slab alpha
};

struct GlassShape {
  rect: vec4<f32>,   // x, y, width, height (px)
  shape: vec4<f32>,  // kind, corner radius / ring thickness (px), refraction (px), frost 0..1
  tint: vec4<f32>,   // tint rgb, body alpha
  rim: vec4<f32>,    // rim width (px), rim intensity, light angle (rad), dispersion (px)
};

struct FxParams {
  res: vec4<f32>,     // width, height, 1/width, 1/height
  time: vec4<f32>,    // seconds, dt, frame, transparent window (0/1)
  look: vec4<f32>,    // bloom strength, vignette, film grain, chromatic aberration (px)
  accent: vec4<f32>,  // accent rgb (rim light colour), intensity
  counts: vec4<f32>,  // glass shapes, wings, reduced motion, alert pulse
  wings: array<WingFx, 2>,
  glass: array<GlassShape, 12>,
};

@group(0) @binding(0) var<uniform> fx: FxParams;
@group(0) @binding(1) var samp: sampler;

// 1 when the output format is not sRGB, so the shader encodes the transfer curve itself.
override MANUAL_SRGB: f32 = 0.0;

const TAU: f32 = 6.28318531;
const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
  let x = f32(i32(index & 1u) * 4 - 1);
  let y = f32(i32(index >> 1u) * 4 - 1);
  return vec4<f32>(x, y, 0.0, 1.0);
}

fn pcg(v: u32) -> u32 {
  let state = v * 747796405u + 2891336453u;
  let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
  return (word >> 22u) ^ word;
}

fn h01(v: u32) -> f32 {
  return f32(pcg(v) >> 8u) * (1.0 / 16777216.0);
}

fn still() -> f32 {
  return 1.0 - clamp(fx.counts.z, 0.0, 1.0);
}

// Wing uv of screen point p (z < 0 → not on the wing).
fn wing_uv(w: WingFx, p: vec2<f32>) -> vec3<f32> {
  let h = vec3<f32>(p, 1.0);
  let x = dot(w.inv_h[0].xyz, h);
  let y = dot(w.inv_h[1].xyz, h);
  let z = dot(w.inv_h[2].xyz, h);
  if (abs(z) < 1e-7) {
    return vec3<f32>(0.0, 0.0, -1.0);
  }
  return vec3<f32>(x / z, y / z, 1.0);
}

fn wing_live(i: i32) -> bool {
  let w = fx.wings[i];
  let zero = dot(abs(w.inv_h[0].xyz) + abs(w.inv_h[1].xyz) + abs(w.inv_h[2].xyz), vec3<f32>(1.0)) == 0.0;
  return f32(i) < round(fx.counts.y) && !zero && w.look.x > 0.0;
}

fn shoulder(x: f32) -> f32 {
  let k = 0.66;
  return select(x, k + (1.0 - k) * (1.0 - exp(-(x - k) / (1.0 - k))), x > k);
}

// Soft shoulder per channel; hot cores bleach toward white instead of clipping to a hue.
fn tonemap(c: vec3<f32>) -> vec3<f32> {
  let peak = max(c.r, max(c.g, c.b));
  let white = clamp((peak - 1.0) / 2.5, 0.0, 1.0) * 0.7;
  let cc = mix(c, vec3<f32>(peak, peak, peak), white);
  return vec3<f32>(shoulder(cc.r), shoulder(cc.g), shoulder(cc.b));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
  let x = max(c, vec3<f32>(0.0));
  let lo = x * 12.92;
  let hi = 1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055;
  return select(hi, lo, x <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
  let x = max(c, vec3<f32>(0.0));
  let lo = x / 12.92;
  let hi = pow((x + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
  return select(hi, lo, x <= vec3<f32>(0.04045));
}

// Vignette, tone map, transfer curve, grain + dither, final alpha.
fn finalize(c: vec4<f32>, p: vec2<f32>) -> vec4<f32> {
  let opaque = fx.time.w < 0.5;
  var rgb = max(c.rgb, vec3<f32>(0.0));
  var a = select(clamp(c.a, 0.0, 1.0), 1.0, opaque);
  let uv = p * fx.res.zw;
  let vc = (uv - vec2<f32>(0.5)) * vec2<f32>(fx.res.x * fx.res.w, 1.0);
  let vig = smoothstep(0.38, 1.05, length(vc)) * clamp(fx.look.y, 0.0, 1.0);
  if (opaque) {
    rgb *= 1.0 - vig;
  } else {
    rgb *= 1.0 - vig * 0.5;
    a *= 1.0 - vig * 0.5;
  }
  var enc = linear_to_srgb(tonemap(rgb));
  let frame = u32(fx.time.z) & 1023u;
  let grain = h01((bitcast<u32>(i32(p.x)) * 73856093u) ^ (bitcast<u32>(i32(p.y)) * 19349663u) ^ (frame * 83492791u)) - 0.5;
  let ign = fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
  let cover = select(a, 1.0, opaque);
  enc = clamp(enc + vec3<f32>(grain * clamp(fx.look.z, 0.0, 1.0) * 0.05 + ign / 255.0) * cover, vec3<f32>(0.0), vec3<f32>(1.0));
  if (MANUAL_SRGB > 0.5) {
    return vec4<f32>(enc, a);
  }
  return vec4<f32>(srgb_to_linear(enc), a);
}

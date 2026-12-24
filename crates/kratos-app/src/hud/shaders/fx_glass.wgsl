// KRATOS · fx_glass.wgsl (appended to fx_common.wgsl by fx.rs).
// Liquid Glass: up to 12 signed-distance shapes (capsule, lens, ring,
// hexagon) refract the full-res composite beneath them. Each shape is a thick
// convex slab: the SDF gradient gives the surface normal, a quadratic height
// profile bends light hardest at the rim (content beyond the edge wraps in)
// and gently magnifies the middle; R/G/B refract by different amounts
// (dispersion); the quarter-res blurred copy frosts the body; a Fresnel rim is
// lit from `rim.z` with a slowly travelling glint, plus an inner shadow on the
// far side, a top sheen, a tint and a soft contact shadow outside.
//
// The shape functions and `glass` have a single exit on purpose. With early returns the
// Direct3D 12 shader compiler (FXC) rejects its own output ("temp r13 not initialized") and the
// HUD cannot start on any PC that draws it with DX12.

@group(0) @binding(2) var base_tex: texture_2d<f32>;
@group(0) @binding(3) var frost_tex: texture_2d<f32>;

fn sd_round_box(p: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
  let d = abs(p) - h + vec2<f32>(r, r);
  return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0) - r;
}

// Flat-topped hexagon with apothem r (iq).
fn sd_hexagon(p_in: vec2<f32>, r: f32) -> f32 {
  let k = vec3<f32>(-0.866025404, 0.5, 0.577350269);
  var p = abs(p_in);
  p -= 2.0 * min(dot(k.xy, p), 0.0) * k.xy;
  p -= vec2<f32>(clamp(p.x, -k.z * r, k.z * r), r);
  return length(p) * sign(p.y);
}

fn sd_glass(g: GlassShape, p: vec2<f32>) -> f32 {
  let hs = g.rect.zw * 0.5;
  let q = p - (g.rect.xy + hs);
  let rmin = min(hs.x, hs.y);
  let kind = i32(round(g.shape.x));
  var d = 0.0;
  if (kind == 1) {
    d = length(q) - rmin;
  } else if (kind == 2) {
    let th = clamp(g.shape.y, 1.0, rmin);
    d = abs(length(q) - (rmin - th * 0.5)) - th * 0.5;
  } else if (kind == 3) {
    d = sd_hexagon(q, min(hs.y, hs.x * 0.8660254));
  } else {
    d = sd_round_box(q, hs, clamp(g.shape.y, 0.0, rmin));
  }
  return d;
}

// Depth over which the slab's surface curves down to the rim (px).
fn bevel_of(g: GlassShape) -> f32 {
  let hs = g.rect.zw * 0.5;
  let rmin = min(hs.x, hs.y);
  let kind = i32(round(g.shape.x));
  var bevel = rmin * 0.85;
  if (kind == 2) {
    bevel = clamp(g.shape.y, 1.0, rmin) * 0.5;
  } else if (kind == 1) {
    bevel = rmin * 0.42;
  } else if (kind == 3) {
    bevel = min(hs.y, hs.x * 0.8660254) * 0.34;
  }
  return max(bevel, 1.0);
}

// How far outside the rect a shape still paints (shadow + rim spill), px.
fn reach(g: GlassShape) -> f32 {
  let rmin = min(g.rect.z, g.rect.w) * 0.5;
  return max(max(g.rim.x, 0.5) * 14.0, rmin * 0.45) + 2.0;
}

fn rim_light(g: GlassShape) -> vec3<f32> {
  return mix(vec3<f32>(1.0), fx.accent.rgb, 0.5) * max(g.rim.y, 0.0);
}

// The slab itself at signed distance `d` (at most 1 px outside), over `out`.
fn slab(g: GlassShape, p: vec2<f32>, d: f32, out: vec4<f32>) -> vec4<f32> {
  let hs = g.rect.zw * 0.5;
  let cen = g.rect.xy + hs;
  let rim_w = max(g.rim.x, 0.5);
  let light = rim_light(g);
  let e = 0.75;
  let gx = sd_glass(g, p + vec2<f32>(e, 0.0)) - sd_glass(g, p - vec2<f32>(e, 0.0));
  let gy = sd_glass(g, p + vec2<f32>(0.0, e)) - sd_glass(g, p - vec2<f32>(0.0, e));
  let n = normalize(vec2<f32>(gx, gy) + vec2<f32>(1e-6, 0.0));
  let cov = clamp(0.5 - d, 0.0, 1.0);
  let depth = clamp(-d / bevel_of(g), 0.0, 1.0);
  let edge = 1.0 - depth;
  let bend = edge * edge;
  let disp = n * g.shape.z * bend;
  let src = cen + (p - cen) * (1.0 - 0.035 * depth) + disp;
  let dsp = n * max(g.rim.w, 0.0) * (0.3 + 0.7 * bend);
  let inv = fx.res.zw;
  let cr = textureSampleLevel(base_tex, samp, (src + dsp) * inv, 0.0);
  let cg = textureSampleLevel(base_tex, samp, src * inv, 0.0);
  let cb = textureSampleLevel(base_tex, samp, (src - dsp) * inv, 0.0);
  let crisp = vec4<f32>(cr.r, cg.g, cb.b, max(cg.a, max(cr.a, cb.a)));
  let frost = textureSampleLevel(frost_tex, samp, (src + disp * 0.6) * inv, 0.0);
  var body = mix(crisp, frost, clamp(g.shape.w, 0.0, 1.0));
  let ta = clamp(g.tint.a, 0.0, 1.0);
  body = vec4<f32>(body.rgb * (1.0 - mix(0.4, 0.9, smoothstep(0.7, 1.0, ta))) + g.tint.rgb * ta * 0.5, 1.0 - (1.0 - body.a) * (1.0 - ta));
  // lighting: key light from rim.z, a slowly travelling glint, Fresnel at the rim
  let la = g.rim.z + 0.4 * sin(fx.time.x * 0.33) * still();
  let lv = vec2<f32>(cos(la), sin(la));
  let facing = max(dot(n, lv), 0.0);
  let back = max(dot(n, -lv), 0.0);
  let rim_line = 1.0 - smoothstep(0.0, rim_w * 1.5, -d);
  let rim_soft = 1.0 - smoothstep(0.0, rim_w * 8.0, -d);
  let fres = edge * edge * edge;
  let spec = rim_line * (0.03 + 1.6 * facing * facing * facing + 0.35 * back * back * back * back) + rim_soft * 0.12 * facing * facing
    + pow(facing, 40.0) * rim_soft * 1.2;
  body = vec4<f32>(body.rgb + light * (spec * 0.6 + fres * 0.05), clamp(body.a + spec * 0.35 + fres * 0.06, 0.0, 1.0));
  let inner = (1.0 - smoothstep(0.0, rim_w * 7.0, -d)) * (0.3 + 0.7 * back);
  body = vec4<f32>(body.rgb * (1.0 - 0.3 * inner), body.a);
  let ty = clamp((p.y - cen.y) / max(hs.y, 1.0), -1.0, 1.0);
  body = vec4<f32>(body.rgb + light * pow(clamp(0.5 - 0.5 * ty, 0.0, 1.0), 4.0) * 0.035, body.a);
  return mix(out, body, cov);
}

fn glass(g: GlassShape, p: vec2<f32>, under: vec4<f32>) -> vec4<f32> {
  let rim_w = max(g.rim.x, 0.5);
  let soft = max(rim_w * 5.0, min(g.rect.z, g.rect.w) * 0.1);
  let d = sd_glass(g, p);
  var out = under;
  if (d > 0.0) {
    // contact shadow below the slab and a whisper of rim light spilling out
    let ds = sd_glass(g, p - vec2<f32>(0.0, soft * 0.45));
    let shadow = (1.0 - smoothstep(-soft * 0.4, soft * 1.3, ds)) * 0.3;
    out = vec4<f32>(out.rgb * (1.0 - shadow), out.a + shadow * 0.5 * (1.0 - out.a));
    out = vec4<f32>(out.rgb + rim_light(g) * fx.accent.w * exp(-d / (rim_w * 3.0)) * 0.07, out.a);
  }
  if (d <= 1.0) {
    out = slab(g, p, d, out);
  }
  return out;
}

@fragment
fn fs_glass(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  let p = frag.xy;
  var col = textureSampleLevel(base_tex, samp, p * fx.res.zw, 0.0);
  let count = i32(clamp(round(fx.counts.x), 0.0, 12.0));
  for (var i: i32 = 0; i < 12; i = i + 1) {
    if (i >= count) {
      break;
    }
    let g = fx.glass[i];
    let hs = g.rect.zw * 0.5;
    if (hs.x < 0.5 || hs.y < 0.5) {
      continue;
    }
    let q = abs(p - (g.rect.xy + hs)) - hs;
    let margin = reach(g);
    if (q.x > margin || q.y > margin) {
      continue;
    }
    col = glass(g, p, col);
  }
  return finalize(col, p);
}

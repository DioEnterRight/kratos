// KRATOS · fx_composite.wgsl (appended to fx_common.wgsl by fx.rs).
//   fs_prefilter — quarter-res bloom source: Karis-weighted 4×4 box of the HDR
//                  scene through a soft-knee threshold
//   fs_base      — scene + bloom + flare (both dimmed behind the wings) + the
//                  projected wings → full-res HDR composite for the glass pass
//   fs_direct    — the same composite finalised straight to the output (no glass)

@group(0) @binding(2) var scene_tex: texture_2d<f32>;
@group(0) @binding(3) var bloom_tex: texture_2d<f32>;
@group(0) @binding(4) var wing0_tex: texture_2d<f32>;
@group(0) @binding(5) var wing1_tex: texture_2d<f32>;
@group(0) @binding(6) var flare_tex: texture_2d<f32>;

// Coverage of a wing's quad at screen point p, soft toward its edges. Bloom and
// flare are dimmed behind it, so no streak crosses the text.
fn wing_shade(w: WingFx, p: vec2<f32>) -> f32 {
  let h = wing_uv(w, p);
  if (h.z < 0.0) {
    return 0.0;
  }
  let e = min(min(h.x, 1.0 - h.x), min(h.y, 1.0 - h.y));
  return smoothstep(-0.04, 0.05, e) * clamp(w.look.x, 0.0, 1.0);
}

// Projection of one wing at screen point p (premultiplied). The wing target is
// larger than its footprint on screen, so four samples spread over the screen
// pixel keep small text crisp and steady: no split, no scanlines, no flicker.
fn hologram(w: WingFx, p: vec2<f32>, tex: texture_2d<f32>) -> vec4<f32> {
  let h = wing_uv(w, p);
  let uv = h.xy;
  if (h.z < 0.0 || uv.x < -0.01 || uv.x > 1.01 || uv.y < -0.01 || uv.y > 1.01) {
    return vec4<f32>(0.0);
  }
  var c = vec4<f32>(0.0);
  for (var k: i32 = 0; k < 4; k = k + 1) {
    let o = vec2<f32>(f32(k & 1) * 0.5 - 0.25, f32(k >> 1u) * 0.5 - 0.25);
    c += textureSampleLevel(tex, samp, wing_uv(w, p + o).xy, 0.0);
  }
  c *= 0.25;
  // hinge = the shorter projected edge (it stays on the screen plane)
  let tl = w.corners[0].xy;
  let tr = w.corners[0].zw;
  let br = w.corners[1].xy;
  let bl = w.corners[1].zw;
  let hinge_u = select(0.0, 1.0, length(br - tr) < length(bl - tl));
  let outer = abs(uv.x - hinge_u);
  let e = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
  let fall = smoothstep(0.0, 0.02, e) * mix(1.0, 0.88, outer);
  // faint glass slab: brightest along the hinge, dissolving toward every edge
  let slab_a = clamp(w.tint.w, 0.0, 1.0) * smoothstep(0.0, 0.32, e) * (1.0 - 0.6 * outer);
  let slab = vec4<f32>(w.tint.rgb * slab_a * 0.35, slab_a);
  return (c + slab * (1.0 - c.a)) * clamp(w.look.x, 0.0, 1.0) * fall;
}

fn threshold(c: vec3<f32>) -> vec3<f32> {
  let b = max(c.r, max(c.g, c.b));
  let thr = 0.85;
  let knee = 0.35;
  let soft = clamp(b - thr + knee, 0.0, 2.0 * knee);
  return c * max(soft * soft / (4.0 * knee), b - thr) / max(b, 1e-4);
}

@fragment
fn fs_prefilter(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  let p = frag.xy * 4.0;
  let inv = fx.res.zw;
  var acc = vec3<f32>(0.0);
  var wsum = 0.0;
  for (var k: i32 = 0; k < 4; k = k + 1) {
    let o = vec2<f32>(f32(k & 1) * 2.0 - 1.0, f32(k >> 1u) * 2.0 - 1.0);
    let c = min(textureSampleLevel(scene_tex, samp, (p + o) * inv, 0.0).rgb, vec3<f32>(48.0));
    let w = 1.0 / (1.0 + dot(c, LUMA) * 0.5);
    acc += c * w;
    wsum += w;
  }
  // the wings are not a bloom source: a halo around small text blurs it
  return vec4<f32>(threshold(acc / wsum), 1.0);
}

fn content(p: vec2<f32>) -> vec4<f32> {
  let uv = p * fx.res.zw;
  let bloom = textureSampleLevel(bloom_tex, samp, uv, 0.0).rgb;
  let flare = textureSampleLevel(flare_tex, samp, uv, 0.0).rgb;
  let sc = textureSampleLevel(scene_tex, samp, uv, 0.0);
  var shade = 0.0;
  if (wing_live(0)) {
    shade = wing_shade(fx.wings[0], p);
  }
  if (wing_live(1)) {
    shade = max(shade, wing_shade(fx.wings[1], p));
  }
  let light = (bloom * 0.3 + flare) * max(fx.look.x, 0.0) * (1.0 - 0.85 * shade);
  var col = sc.rgb + light;
  var a = clamp(sc.a + clamp(dot(light, LUMA), 0.0, 1.0) * 0.35 * (1.0 - sc.a), 0.0, 1.0);
  if (wing_live(0)) {
    let h = hologram(fx.wings[0], p, wing0_tex);
    col = col * (1.0 - h.a * 0.85) + h.rgb;
    a = h.a + a * (1.0 - h.a);
  }
  if (wing_live(1)) {
    let h = hologram(fx.wings[1], p, wing1_tex);
    col = col * (1.0 - h.a * 0.85) + h.rgb;
    a = h.a + a * (1.0 - h.a);
  }
  return vec4<f32>(col, a);
}

@fragment
fn fs_base(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  return content(frag.xy);
}

@fragment
fn fs_direct(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  return finalize(content(frag.xy), frag.xy);
}

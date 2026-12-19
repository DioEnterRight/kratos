// KRATOS · fx_composite.wgsl (appended to fx_common.wgsl by fx.rs).
//   fs_prefilter — quarter-res bloom source: Karis-weighted 4×4 box of the HDR
//                  scene through a soft-knee threshold, plus the wings' light
//   fs_base      — scene (heat haze + aberration) + bloom + flare + projected
//                  holographic wings → full-res HDR composite for the glass pass
//   fs_direct    — the same composite finalised straight to the output (no glass)

@group(0) @binding(2) var scene_tex: texture_2d<f32>;
@group(0) @binding(3) var bloom_tex: texture_2d<f32>;
@group(0) @binding(4) var wing0_tex: texture_2d<f32>;
@group(0) @binding(5) var wing1_tex: texture_2d<f32>;
@group(0) @binding(6) var flare_tex: texture_2d<f32>;

fn vnoise2(p: vec2<f32>) -> f32 {
  let i = floor(p);
  let f = p - i;
  let w = f * f * (3.0 - 2.0 * f);
  let ix = bitcast<u32>(i32(i.x));
  let iy = bitcast<u32>(i32(i.y));
  let a = h01(pcg(ix) ^ (iy * 0x9E3779B9u));
  let b = h01(pcg(ix + 1u) ^ (iy * 0x9E3779B9u));
  let c = h01(pcg(ix) ^ ((iy + 1u) * 0x9E3779B9u));
  let d = h01(pcg(ix + 1u) ^ ((iy + 1u) * 0x9E3779B9u));
  return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}

// Holographic projection of one wing at screen point p (premultiplied).
fn hologram(w: WingFx, p: vec2<f32>, tex: texture_2d<f32>, glow_only: bool) -> vec4<f32> {
  let h = wing_uv(w, p);
  var uv = h.xy;
  if (h.z < 0.0 || uv.x < -0.01 || uv.x > 1.01 || uv.y < -0.01 || uv.y > 1.01) {
    return vec4<f32>(0.0);
  }
  let dims = vec2<f32>(textureDimensions(tex));
  let t = fx.time.x;
  let flick = clamp(w.look.y, 0.0, 1.0);
  // glitch: thin bands tear sideways while the wing flickers
  let gt = u32(floor(t * 17.0));
  let row = u32(floor(uv.y * 72.0));
  let torn = h01(row * 9781u + gt * 6271u) > 1.0 - 0.22 * flick;
  uv.x += select(0.0, (h01(row * 3343u + gt * 1931u + 7u) - 0.5) * 0.05 * flick, torn) * still();
  // hinge = the shorter projected edge (it stays on the screen plane)
  let tl = w.corners[0].xy;
  let tr = w.corners[0].zw;
  let br = w.corners[1].xy;
  let bl = w.corners[1].zw;
  let hinge_u = select(0.0, 1.0, length(br - tr) < length(bl - tl));
  let outer = abs(uv.x - hinge_u);
  var c: vec4<f32>;
  if (glow_only) {
    c = textureSampleLevel(tex, samp, uv, 0.0);
  } else {
    let split = max(w.look.w, 0.0) * (0.25 + 0.75 * outer * outer) / dims.x;
    let cr = textureSampleLevel(tex, samp, uv + vec2<f32>(split, 0.0), 0.0);
    let cg = textureSampleLevel(tex, samp, uv, 0.0);
    let cb = textureSampleLevel(tex, samp, uv - vec2<f32>(split, 0.0), 0.0);
    c = vec4<f32>(cr.r, cg.g, cb.b, max(cg.a, max(cr.a, cb.a)));
  }
  let e = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
  let fall = smoothstep(0.0, 0.03, e) * mix(1.0, 0.78, outer);
  let lines = max(w.look.z, 0.0) / 100.0;
  let scan = 1.0 - 0.2 * (0.5 + 0.5 * cos(uv.y * dims.y * lines * TAU));
  let roll = 0.16 * exp(-pow((fract(uv.y - t * 0.09 * still()) - 0.5) * 10.0, 2.0));
  let fl = 1.0 - flick * 0.5 * h01(gt * 7919u + 3u);
  let op = clamp(w.look.x, 0.0, 1.0) * fall * fl;
  // faint glass slab: brightest along the hinge, dissolving toward every edge
  let slab_a = clamp(w.tint.w, 0.0, 1.0) * smoothstep(0.0, 0.32, e) * (1.0 - 0.6 * outer) * (0.6 + 0.4 * (1.0 - abs(uv.y - 0.5) * 2.0));
  let sheen = exp(-pow((uv.x * 0.6 + uv.y - fract(t * 0.045 * still()) * 2.6 + 0.6) * 7.0, 2.0)) * 0.5;
  let slab = vec4<f32>(w.tint.rgb * slab_a * (0.35 + sheen), slab_a);
  c = vec4<f32>(c.rgb * (scan + roll), c.a);
  return (c + slab * (1.0 - c.a)) * op;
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
  var c = threshold(acc / wsum);
  if (wing_live(0)) {
    c += max(hologram(fx.wings[0], p, wing0_tex, true).rgb - vec3<f32>(0.22), vec3<f32>(0.0)) * 0.55;
  }
  if (wing_live(1)) {
    c += max(hologram(fx.wings[1], p, wing1_tex, true).rgb - vec3<f32>(0.22), vec3<f32>(0.0)) * 0.55;
  }
  return vec4<f32>(c, 1.0);
}

// Scene sample with heat haze near hot light (strength from the bloom) and
// radial chromatic aberration.
fn scene_at(p: vec2<f32>, heat: f32) -> vec4<f32> {
  let inv = fx.res.zw;
  var q = p;
  if (heat > 0.004) {
    let tt = fx.time.x * still();
    let k = 0.045 * 900.0 * fx.res.w;
    let n = vec2<f32>(vnoise2(p * k + vec2<f32>(0.0, tt * 1.9)), vnoise2(p * k + vec2<f32>(17.3, tt * 2.4))) - vec2<f32>(0.5);
    q = p + n * heat * 3.4 * fx.res.y / 900.0;
  }
  let sc = textureSampleLevel(scene_tex, samp, q * inv, 0.0);
  if (fx.look.w <= 0.01) {
    return sc;
  }
  let dir = (q - fx.res.xy * 0.5) * fx.res.w;
  let off = dir * length(dir) * fx.look.w;
  let r = textureSampleLevel(scene_tex, samp, (q + off) * inv, 0.0);
  let b = textureSampleLevel(scene_tex, samp, (q - off) * inv, 0.0);
  return vec4<f32>(r.r, sc.g, b.b, max(sc.a, max(r.a, b.a)));
}

fn content(p: vec2<f32>) -> vec4<f32> {
  let uv = p * fx.res.zw;
  let bloom = textureSampleLevel(bloom_tex, samp, uv, 0.0).rgb;
  let flare = textureSampleLevel(flare_tex, samp, uv, 0.0).rgb;
  let heat = clamp(dot(bloom, LUMA) * 0.5 - 0.05, 0.0, 1.0);
  let sc = scene_at(p, heat);
  let light = (bloom * 0.3 + flare) * max(fx.look.x, 0.0);
  var col = sc.rgb + light;
  var a = clamp(sc.a + clamp(dot(light, LUMA), 0.0, 1.0) * 0.35 * (1.0 - sc.a), 0.0, 1.0);
  if (wing_live(0)) {
    let h = hologram(fx.wings[0], p, wing0_tex, false);
    col = col * (1.0 - h.a * 0.75) + h.rgb;
    a = h.a + a * (1.0 - h.a);
  }
  if (wing_live(1)) {
    let h = hologram(fx.wings[1], p, wing1_tex, false);
    col = col * (1.0 - h.a * 0.75) + h.rgb;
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

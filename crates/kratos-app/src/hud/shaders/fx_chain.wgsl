// KRATOS · fx_chain.wgsl — quarter-resolution bloom, anamorphic streak and
// frost chain of the HUD Mark II compositor. Full-screen triangles over
// premultiplied Rgba16Float targets:
//   fs_down4  — exact 4×4 box (4 bilinear taps) from the full-res composite
//   fs_down13 — 13-tap dual-box downsample (Jimenez 2014), no firefly aliasing
//   fs_up     — 9-tap tent upsample of `src` added onto `aux` (same level)
//   fs_gauss  — 9-tap Gaussian folded into 5 bilinear taps along `dir`
//   fs_streak — hottest light only, squeezed vertically: the anamorphic flare source
//   fs_smear  — horizontal Gaussian mixed with its input: chained with widening
//               spreads it builds a sharp-cored streak with long tails
//   fs_flare  — streak (`src`) + chromatic ghosts and halo mirrored through the
//               centre from the blurred bloom (`aux`), John Chapman style

struct Chain {
  texel: vec2<f32>,  // 1 / size of `src`
  dir: vec2<f32>,    // fs_gauss: direction × spread (texels); fs_up: radius (texels), weight;
                     // fs_streak: threshold, gain; fs_smear: spread (texels), blur mix;
                     // fs_flare: streak gain, ghost gain
};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var aux: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> ch: Chain;

struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
  let x = f32(i32(index & 1u) * 4 - 1);
  let y = f32(i32(index >> 1u) * 4 - 1);
  var out: VsOut;
  out.pos = vec4<f32>(x, y, 0.0, 1.0);
  out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
  return out;
}

fn tap(uv: vec2<f32>) -> vec4<f32> {
  return textureSampleLevel(src, samp, uv, 0.0);
}

@fragment
fn fs_down4(in: VsOut) -> @location(0) vec4<f32> {
  let t = ch.texel;
  return (tap(in.uv + vec2<f32>(-t.x, -t.y)) + tap(in.uv + vec2<f32>(t.x, -t.y)) + tap(in.uv + vec2<f32>(-t.x, t.y))
    + tap(in.uv + vec2<f32>(t.x, t.y))) * 0.25;
}

@fragment
fn fs_down13(in: VsOut) -> @location(0) vec4<f32> {
  let t = ch.texel;
  let uv = in.uv;
  let a = tap(uv + t * vec2<f32>(-2.0, -2.0));
  let b = tap(uv + t * vec2<f32>(0.0, -2.0));
  let c = tap(uv + t * vec2<f32>(2.0, -2.0));
  let d = tap(uv + t * vec2<f32>(-1.0, -1.0));
  let e = tap(uv + t * vec2<f32>(1.0, -1.0));
  let f = tap(uv + t * vec2<f32>(-2.0, 0.0));
  let g = tap(uv);
  let h = tap(uv + t * vec2<f32>(2.0, 0.0));
  let i = tap(uv + t * vec2<f32>(-1.0, 1.0));
  let j = tap(uv + t * vec2<f32>(1.0, 1.0));
  let k = tap(uv + t * vec2<f32>(-2.0, 2.0));
  let l = tap(uv + t * vec2<f32>(0.0, 2.0));
  let m = tap(uv + t * vec2<f32>(2.0, 2.0));
  var o = (d + e + i + j) * 0.125;
  o += (a + b + f + g) * 0.03125;
  o += (b + c + g + h) * 0.03125;
  o += (f + g + k + l) * 0.03125;
  o += (g + h + l + m) * 0.03125;
  return o;
}

@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
  let t = ch.texel * ch.dir.x;
  let uv = in.uv;
  var s = tap(uv) * 4.0;
  s += (tap(uv + vec2<f32>(-t.x, 0.0)) + tap(uv + vec2<f32>(t.x, 0.0)) + tap(uv + vec2<f32>(0.0, -t.y)) + tap(uv + vec2<f32>(0.0, t.y))) * 2.0;
  s += tap(uv + vec2<f32>(-t.x, -t.y)) + tap(uv + vec2<f32>(t.x, -t.y)) + tap(uv + vec2<f32>(-t.x, t.y)) + tap(uv + vec2<f32>(t.x, t.y));
  return textureSampleLevel(aux, samp, uv, 0.0) + s * (ch.dir.y / 16.0);
}

@fragment
fn fs_gauss(in: VsOut) -> @location(0) vec4<f32> {
  let step1 = ch.dir * ch.texel * 1.3846153846;
  let step2 = ch.dir * ch.texel * 3.2307692308;
  var c = tap(in.uv) * 0.2270270270;
  c += (tap(in.uv + step1) + tap(in.uv - step1)) * 0.3162162162;
  c += (tap(in.uv + step2) + tap(in.uv - step2)) * 0.0702702703;
  return c;
}

@fragment
fn fs_smear(in: VsOut) -> @location(0) vec4<f32> {
  let step1 = vec2<f32>(ch.dir.x * ch.texel.x * 1.3846153846, 0.0);
  let step2 = vec2<f32>(ch.dir.x * ch.texel.x * 3.2307692308, 0.0);
  let centre = tap(in.uv);
  var c = centre * 0.2270270270;
  c += (tap(in.uv + step1) + tap(in.uv - step1)) * 0.3162162162;
  c += (tap(in.uv + step2) + tap(in.uv - step2)) * 0.0702702703;
  return mix(centre, c, ch.dir.y);
}

@fragment
fn fs_streak(in: VsOut) -> @location(0) vec4<f32> {
  let t = ch.texel;
  let c = (tap(in.uv + vec2<f32>(-t.x, 0.0)) + tap(in.uv) * 2.0 + tap(in.uv + vec2<f32>(t.x, 0.0))) * 0.25;
  let peak = max(c.r, max(c.g, c.b));
  let keep = max(peak - ch.dir.x, 0.0) / max(peak, 1e-4);
  return vec4<f32>(c.rgb * keep * ch.dir.y, 1.0);
}

fn ghost_tap(uv: vec2<f32>, shift: vec2<f32>) -> vec3<f32> {
  return vec3<f32>(
    textureSampleLevel(aux, samp, uv + shift, 0.0).r,
    textureSampleLevel(aux, samp, uv, 0.0).g,
    textureSampleLevel(aux, samp, uv - shift, 0.0).b,
  );
}

fn lens_window(uv: vec2<f32>, power: f32) -> f32 {
  return pow(max(1.0 - length(vec2<f32>(0.5) - uv) / 0.72, 0.0), power);
}

@fragment
fn fs_flare(in: VsOut) -> @location(0) vec4<f32> {
  let uv = in.uv;
  var c = tap(uv).rgb * ch.dir.x;
  let to_centre = vec2<f32>(0.5) - uv;
  let gv = to_centre * 0.44;
  let gdir = to_centre / max(length(to_centre), 1e-4);
  var ghosts = vec3<f32>(0.0);
  for (var k: i32 = 1; k <= 3; k = k + 1) {
    let o = uv + gv * f32(k);
    ghosts += ghost_tap(o, gdir * 0.005 * f32(k)) * lens_window(o, 5.0) * (1.2 / f32(k));
  }
  let ho = uv + gdir * 0.34;
  ghosts += ghost_tap(ho, gdir * 0.012) * lens_window(ho, 6.0) * 0.12;
  c += ghosts * ch.dir.y;
  return vec4<f32>(c, 1.0);
}

// KRATOS · orb_bloom.wgsl
// Bloom chain of the orb overlay: a 4-tap bilinear downsample (each tap
// averages 2x2 texels, so one pass reduces by 2 with a 4x4 footprint) and a
// separable 9-tap Gaussian using the linear-sampling trick (5 fetches).

struct Blur {
  texel: vec2<f32>,   // 1 / source size
  dir: vec2<f32>,     // (spread, 0) or (0, spread) for the Gaussian; unused by fs_down
};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> b: Blur;

struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> VsOut {
  let xy = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
  var out: VsOut;
  out.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
  out.uv = vec2<f32>(xy.x, 1.0 - xy.y);
  return out;
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
  let o = b.texel;
  var c = textureSampleLevel(src, samp, in.uv + vec2<f32>(-o.x, -o.y), 0.0);
  c = c + textureSampleLevel(src, samp, in.uv + vec2<f32>(o.x, -o.y), 0.0);
  c = c + textureSampleLevel(src, samp, in.uv + vec2<f32>(-o.x, o.y), 0.0);
  c = c + textureSampleLevel(src, samp, in.uv + vec2<f32>(o.x, o.y), 0.0);
  return c * 0.25;
}

@fragment
fn fs_blur(in: VsOut) -> @location(0) vec4<f32> {
  let step = b.dir * b.texel;
  var c = textureSampleLevel(src, samp, in.uv, 0.0) * 0.2270270;
  c = c + textureSampleLevel(src, samp, in.uv + step * 1.3846154, 0.0) * 0.3162162;
  c = c + textureSampleLevel(src, samp, in.uv - step * 1.3846154, 0.0) * 0.3162162;
  c = c + textureSampleLevel(src, samp, in.uv + step * 3.2307692, 0.0) * 0.0702703;
  c = c + textureSampleLevel(src, samp, in.uv - step * 3.2307692, 0.0) * 0.0702703;
  return c;
}

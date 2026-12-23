// KRATOS · orb_present.wgsl
// Compositor of the orb overlay window: HDR orb + two bloom levels →
// chromatic split on events → filmic tone map; when the orb is clicked, the
// holographic radial menu that blooms out of it — Liquid-Glass arc petals on
// two concentric rings (frosted refraction of the orb's own light, specular
// rims with chromatic fringes, an accent rim facing the orb, hover lift and
// glow, a hold-to-confirm fill on Quit), an energy sweep along the fan, tick
// marks and telemetry hairlines, the colour arc of swatch beads, and the
// CPU-painted glyphs / curved status text masked by each petal's unfold; and
// the caption pill under the orb. Output is premultiplied for DWM (or
// straight alpha, or the opaque fallback the window region clips to shape).

struct Present {
  res: vec4<f32>,      // output width, height, 1/width, 1/height (px)
  disc: vec4<f32>,     // orb centre x, y (px), glow radius (px), output mode (0 premultiplied, 1 straight, 2 opaque)
  look: vec4<f32>,     // bloom strength, exposure, manual sRGB encode (0/1), chromatic split (px)
  accent: vec4<f32>,   // accent (linear rgb), t60 (s)
  orb: vec4<f32>,      // orb radius (px), px per logical px, menu progress (0..1), colour arc progress (0..1)
  fan: vec4<f32>,      // fan centre angle (rad), half span (rad), status text radius (px), reach (px)
  rings: vec4<f32>,    // inner ring r0, r1, outer ring r0, r1 (px)
  fx: vec4<f32>,       // press flash, sweep head (0..1), sweep gain, ticks reveal
  ui: vec4<f32>,       // hovered item (-1 none; 0..5 petals; 6.. swatches), pressed item, selected swatch, swatch count
  extra: vec4<f32>,    // Quit hold (0..1), status text reveal, colour arc radius (px), caption alpha
  caption: vec4<f32>,  // caption pill x0, y0, x1, y1 (px)
  petals: array<vec4<f32>, 6>,      // a0, a1 (rad, fan-relative), unfold (0..≈1.07), hover (0..1)
  dots: array<vec4<f32>, 7>,        // swatch beads: centre x, y, radius (px), reveal
  dot_colors: array<vec4<f32>, 7>,  // swatch colours (linear rgb), 1 when present
  sats: array<vec4<f32>, 8>,        // task satellites: x, y (px), visibility, depth (>0 in front)
  sat_info: array<vec4<f32>, 8>,    // phase (0 run, 1 needs you, 2 done, 3 failed), progress (-1 unknown), radius (px), scale
};

@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var bloom_a: texture_2d<f32>;
@group(0) @binding(2) var bloom_b: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var<uniform> p: Present;
@group(0) @binding(5) var content: texture_2d<f32>;

const TAU: f32 = 6.28318531;
const PI: f32 = 3.14159265;
const HOVER_LIFT: f32 = 3.0;

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
  let xy = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
  return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

fn aces(x: vec3<f32>) -> vec3<f32> {
  let v = max(x, vec3<f32>(0.0));
  return clamp((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn encode_srgb(c: vec3<f32>) -> vec3<f32> {
  let lo = c * 12.92;
  let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
  return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn sd_round_box(q: vec2<f32>, c: vec2<f32>, h: vec2<f32>, r_in: f32) -> f32 {
  let r = clamp(r_in, 0.0, min(h.x, h.y));
  let d = abs(q - c) - h + vec2<f32>(r);
  return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0) - r;
}

struct Layer {
  rgb: vec3<f32>,
  a: f32,
};

// premultiplied "over"
fn over(dst: Layer, rgb: vec3<f32>, a: f32) -> Layer {
  var o: Layer;
  o.rgb = rgb * a + dst.rgb * (1.0 - a);
  o.a = a + dst.a * (1.0 - a);
  return o;
}

// angle a - b wrapped into (-π, π]
fn wrap_angle(a: f32) -> f32 {
  return a - TAU * floor((a + PI) / TAU);
}

struct Polar {
  r: f32,
  a: f32,     // fan-relative angle
  dir: vec2<f32>,
};

fn polar(px: vec2<f32>) -> Polar {
  var o: Polar;
  let rel = px - p.disc.xy;
  o.r = length(rel);
  o.a = wrap_angle(atan2(rel.y, rel.x) - p.fan.x);
  o.dir = rel / max(o.r, 1e-3);
  return o;
}

struct PetalGeo {
  mid: f32,
  half: f32,
  r0: f32,
  r1: f32,
};

fn petal_geo(i: i32) -> PetalGeo {
  let s = max(p.orb.y, 0.25);
  let v = p.petals[i];
  let u = clamp(v.z, 0.0, 1.2);
  let lift = clamp(v.w, 0.0, 1.0) * HOVER_LIFT * s;
  let ring = select(p.rings.zw, p.rings.xy, i < 3);
  var g: PetalGeo;
  g.mid = (v.x + v.y) * 0.5;
  g.half = (v.y - v.x) * 0.5 * min(u, 1.04);
  g.r0 = ring.x + lift;
  g.r1 = ring.x + (ring.y - ring.x) * u + lift;
  return g;
}

// signed distance (px) to an annular sector with rounded corners
fn sd_petal(q: Polar, g: PetalGeo) -> f32 {
  let s = max(p.orb.y, 0.25);
  let dr = max(g.r0 - q.r, q.r - g.r1);
  let da = (abs(q.a - g.mid) - g.half) * q.r;
  let cr = min(4.0 * s, max((g.r1 - g.r0) * 0.45, 0.0));
  let d = vec2<f32>(dr, da) + vec2<f32>(cr);
  return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0) - cr;
}

fn sd_petal_at(px: vec2<f32>, g: PetalGeo) -> f32 {
  return sd_petal(polar(px), g);
}

// one Liquid-Glass arc petal
fn shade_petal(l_in: Layer, px: vec2<f32>, q: Polar, i: i32, g: PetalGeo, d: f32) -> Layer {
  var l = l_in;
  let s = max(p.orb.y, 0.25);
  let accent = p.accent.rgb;
  let v = p.petals[i];
  let u = clamp(v.z, 0.0, 1.2);
  let hov = clamp(v.w, 0.0, 1.0);
  let pressed = select(0.0, 1.0, i32(round(p.ui.y)) == i);
  let e = 0.75;
  let n = normalize(vec2<f32>(sd_petal_at(px + vec2<f32>(e, 0.0), g) - sd_petal_at(px - vec2<f32>(e, 0.0), g),
                              sd_petal_at(px + vec2<f32>(0.0, e), g) - sd_petal_at(px - vec2<f32>(0.0, e), g)) + vec2<f32>(1e-5));
  let cov = clamp(0.5 - d, 0.0, 1.0);
  let inside = max(-d, 0.0);
  let bevel = 1.0 - smoothstep(0.0, 9.0 * s, inside);
  let tr = clamp((q.r - g.r0) / max(g.r1 - g.r0, 1.0), 0.0, 1.0);

  // smoked glass, lighter toward the outer edge, tinted by the orb
  var rgb = mix(vec3<f32>(0.012, 0.013, 0.019), vec3<f32>(0.034, 0.038, 0.05), tr) + accent * (0.02 + 0.16 * hov);
  // frosted refraction of the orb's light through the bevel
  let refr = n * bevel * bevel * 14.0 * s;
  let fro = textureSampleLevel(bloom_b, samp, (px - refr) * p.res.zw, 0.0).rgb;
  let fro2 = textureSampleLevel(bloom_a, samp, (px - refr * 1.7) * p.res.zw, 0.0).rgb;
  rgb = rgb + aces((fro * 1.4 + fro2 * 0.5) * 0.9) * 0.5;
  // the side facing the orb carries its light
  let orb_face = max(dot(n, -q.dir), 0.0);
  let wash = exp(-max(q.r - p.orb.x, 0.0) / (p.orb.x * 2.6));
  rgb = rgb + accent * wash * 0.08;

  // rims: chromatic specular from the top-left, accent rim toward the orb
  let light_dir = normalize(vec2<f32>(-0.55, -0.83));
  let facing = max(dot(n, light_dir), 0.0);
  let rim_w = 0.95 * s;
  let rim_c = exp(-pow((d + rim_w * 0.9) / rim_w, 2.0));
  let rim_r = exp(-pow((d + rim_w * 0.9 - 0.5 * s) / rim_w, 2.0));
  let rim_b = exp(-pow((d + rim_w * 0.9 + 0.5 * s) / rim_w, 2.0));
  let spec = 0.18 + 0.82 * pow(facing, 1.6);
  rgb = rgb + vec3<f32>(rim_r, rim_c, rim_b) * spec * (0.62 + 0.5 * hov);
  rgb = rgb + accent * rim_c * (pow(orb_face, 2.0) * (0.6 + 1.1 * wash) + 0.9 * hov);
  // an engraved hairline 3.5 px inside: the arc's thickness
  let inner_rim = exp(-pow((d + 3.5 * s) / (0.6 * s), 2.0));
  rgb = rgb + mix(vec3<f32>(1.0), accent, 0.6) * inner_rim * (0.05 + 0.12 * hov);
  rgb = rgb * (1.0 - 0.3 * pressed);

  // Quit: the hold-to-confirm fill runs along the outer edge
  if (i == 5 && p.extra.x > 0.0) {
    let ta = clamp((q.a - (g.mid - g.half)) / max(2.0 * g.half, 1e-4), 0.0, 1.0);
    let band = exp(-pow((q.r - (g.r1 - 3.0 * s)) / (1.3 * s), 2.0));
    let filled = step(ta, p.extra.x);
    let head = exp(-pow((ta - p.extra.x) * 2.0 * g.half * q.r / (2.0 * s), 2.0));
    rgb = rgb + mix(accent, vec3<f32>(1.0), 0.45) * band * (filled * 1.6 + head * 2.4) + accent * filled * 0.12;
  }

  var a = (0.8 + 0.1 * bevel) * smoothstep(0.0, 0.25, u);
  a = max(a, clamp(rim_c * 0.95, 0.0, 1.0));
  l.rgb = rgb * a * cov + l.rgb * (1.0 - a * cov);
  l.a = a * cov + l.a * (1.0 - a * cov);
  // hover: the arc's glow spills a little outside it
  let halo = exp(-max(d, 0.0) / (5.0 * s)) * (1.0 - cov);
  l.rgb = l.rgb + accent * halo * hov * 0.22;
  l.a = clamp(l.a + halo * hov * 0.12, 0.0, 1.0);
  return l;
}

fn content_at(px: vec2<f32>) -> vec4<f32> {
  let dim = vec2<i32>(textureDimensions(content));
  let ip = vec2<i32>(floor(px));
  if (any(ip < vec2<i32>(0)) || any(ip >= dim)) {
    return vec4<f32>(0.0);
  }
  return textureLoad(content, ip, 0);
}

fn put(l_in: Layer, t: vec4<f32>, k: f32) -> Layer {
  var l = l_in;
  let ca = t.a * k;
  l.rgb = t.rgb * k + l.rgb * (1.0 - ca);
  l.a = ca + l.a * (1.0 - ca);
  return l;
}

fn menu_layer(px: vec2<f32>) -> Layer {
  var l: Layer;
  l.rgb = vec3<f32>(0.0);
  l.a = 0.0;
  let s = max(p.orb.y, 0.25);
  let q = polar(px);
  let accent = p.accent.rgb;
  let hs = p.fan.y;
  if (q.r > p.fan.w + 4.0 * s || abs(q.a) > hs + 0.3) {
    return l;
  }
  let hot = mix(accent, vec3<f32>(1.0), 0.5);
  let t = p.accent.w;

  // telemetry: hairline rings with tick marks, revealed along the fan
  let ticks = p.fx.w;
  let reveal_a = hs * ticks;
  let in_fan = 1.0 - smoothstep(reveal_a - 0.02, reveal_a + 0.01, abs(q.a));
  if (ticks > 0.0 && in_fan > 0.0) {
    let r_out = p.rings.w + 6.0 * s;
    let ring_o = exp(-pow((q.r - r_out) / (0.55 * s), 2.0));
    let deg = q.a * 57.2957795;
    let minor = 1.0 - smoothstep(0.08, 0.16, abs(fract(deg / 3.0 + 0.5) - 0.5) * 3.0 * q.r / 57.3 / s);
    let major = 1.0 - smoothstep(0.08, 0.16, abs(fract(deg / 15.0 + 0.5) - 0.5) * 15.0 * q.r / 57.3 / s);
    let tick_len = select(2.5 * s, 6.0 * s, major > 0.5);
    let tick_band = step(r_out, q.r) * step(q.r, r_out + tick_len);
    var tl = (ring_o * 0.32 + max(minor, major) * tick_band * 0.5) * in_fan;
    // inner telemetry hairline: slow dashes travelling along the ring
    let r_in = p.rings.x - 5.0 * s;
    let ring_i = exp(-pow((q.r - r_in) / (0.5 * s), 2.0));
    let dash = step(0.45, fract(q.a * q.r / (9.0 * s) - t * 0.35));
    tl = tl + ring_i * dash * 0.28 * in_fan;
    // radial hairlines at the fan's edges
    let edge = min(abs(q.a - hs), abs(q.a + hs)) * q.r;
    let radial = exp(-pow(edge / (0.55 * s), 2.0)) * step(p.rings.x - 6.0 * s, q.r) * step(q.r, r_out + 6.0 * s);
    tl = tl + radial * 0.3 * ticks;
    let col = mix(accent, vec3<f32>(0.85, 0.92, 1.0), 0.35);
    l = over(l, col, clamp(tl, 0.0, 1.0));
  }

  // the arc petals (they never overlap: shade the nearest)
  var best = 1e9;
  var bi = -1;
  for (var i = 0; i < 6; i = i + 1) {
    if (p.petals[i].z <= 0.001) {
      continue;
    }
    let g = petal_geo(i);
    let d = sd_petal(q, g);
    if (d < best) {
      best = d;
      bi = i;
    }
  }
  var lift_px = vec2<f32>(0.0);
  var glyph_k = 0.0;
  if (bi >= 0 && best < 8.0 * s) {
    let g = petal_geo(bi);
    l = shade_petal(l, px, q, bi, g, best);
    let v = p.petals[bi];
    lift_px = q.dir * clamp(v.w, 0.0, 1.0) * HOVER_LIFT * s;
    glyph_k = clamp(0.5 - best, 0.0, 1.0) * smoothstep(0.55, 0.95, v.z);
  }

  // energy sweep: a bright front racing along the fan as it blooms
  let sg = p.fx.z;
  if (sg > 0.001) {
    let head = -hs + 2.0 * hs * p.fx.y;
    let da = (q.a - head) * q.r;
    let band = smoothstep(p.rings.x - 8.0 * s, p.rings.x, q.r) * (1.0 - smoothstep(p.rings.w, p.rings.w + 10.0 * s, q.r));
    let front = exp(-da * da / (60.0 * s * s)) + 0.35 * exp(-max(-da, 0.0) / (40.0 * s)) * step(da, 0.0);
    let sweep = front * band * sg;
    l.rgb = l.rgb + hot * sweep * 0.9;
    l.a = clamp(l.a + sweep * 0.5, 0.0, 1.0);
  }

  // the colour arc: a hairline track and glass beads
  let cp = p.orb.w;
  if (cp > 0.001) {
    let rs = p.extra.z;
    let track = exp(-pow((q.r - rs) / (0.55 * s), 2.0)) * smoothstep(0.0, 0.5, cp) * (1.0 - smoothstep(hs, hs + 0.02, abs(q.a)));
    l = over(l, accent, track * 0.25);
    let count = i32(round(p.ui.w));
    let selected = i32(round(p.ui.z));
    let hovered = i32(round(p.ui.x));
    for (var i = 0; i < 7; i = i + 1) {
      if (i >= count) {
        break;
      }
      let dot_ = p.dots[i];
      let k = clamp(dot_.w, 0.0, 1.2);
      if (k <= 0.001) {
        continue;
      }
      let hv = select(0.0, 1.0, hovered == 6 + i);
      let rr = dot_.z * k * (1.0 + 0.15 * hv);
      let dd = length(px - dot_.xy);
      if (dd > rr + 6.0 * s) {
        continue;
      }
      let col = p.dot_colors[i].rgb;
      let dc = clamp(0.5 - (dd - rr), 0.0, 1.0);
      let rel = (px - dot_.xy) / max(rr, 1.0);
      let hl = exp(-pow(length(rel - vec2<f32>(-0.25, -0.35)) / 0.45, 2.0)) * 0.45;
      let bead = col * (0.85 - 0.25 * max(rel.y, 0.0)) + vec3<f32>(hl);
      l = over(l, bead, dc);
      let ring_r = rr + 3.4 * s;
      let ring = clamp(0.5 - (abs(dd - ring_r) - 0.7 * s), 0.0, 1.0);
      let sel = select(0.0, 1.0, selected == i);
      l = over(l, mix(vec3<f32>(1.0), col, 0.3), ring * (0.9 * sel + 0.4 * hv * (1.0 - sel)));
    }
  }

  // painted glyphs and labels ride their petal; the status arc fades in on its band
  if (glyph_k > 0.0) {
    l = put(l, content_at(px - lift_px), glyph_k);
  }
  let tr = p.extra.y;
  if (tr > 0.0 && abs(q.r - p.fan.z) < 8.0 * s && abs(q.a) <= hs * tr + 0.02) {
    l = put(l, content_at(px), tr);
  }
  return l;
}

// Tasks in orbit: a dot with a dark keyline (it has to read on a white
// desktop too), a soft halo and, when its length is known, a progress ring.
fn satellites(l_in: Layer, px: vec2<f32>, front: bool) -> Layer {
  var l = l_in;
  for (var i = 0; i < 8; i++) {
    let at = p.sats[i];
    let info = p.sat_info[i];
    let s = info.w;
    if (at.z < 0.01 || (at.w >= 0.0) != front) {
      continue;
    }
    let r = info.z * (1.0 + 0.12 * at.w);
    let v = px - at.xy;
    let d = length(v);
    if (d > r + 10.0 * s) {
      continue;
    }
    var color = mix(p.accent.rgb, vec3<f32>(1.0), 0.12);
    if (info.x > 2.5) {
      color = vec3<f32>(1.0, 0.06, 0.05);
    } else if (info.x > 1.5) {
      color = vec3<f32>(0.03, 0.62, 0.10);
    } else if (info.x > 0.5) {
      color = vec3<f32>(1.0, 0.45, 0.04);
    }
    let k = at.z;
    let keyline = clamp(r + 2.2 * s - d, 0.0, 1.0);
    l = over(l, vec3<f32>(0.006), 0.90 * keyline * k);
    l.rgb = l.rgb + color * exp(-max(d - r, 0.0) / (2.6 * s)) * 0.14 * k * (1.0 - keyline);
    l = over(l, color, clamp(r - d + 0.5, 0.0, 1.0) * k);
    if (info.y >= 0.0) {
      let ring = clamp(1.6 * s - abs(d - r - 4.0 * s), 0.0, 1.0);
      let turn = fract(atan2(v.x, -v.y) / TAU);
      l = over(l, vec3<f32>(0.006), 0.85 * ring * k);
      l = over(l, color, ring * select(0.22, 1.0, turn <= info.y) * k);
    }
  }
  return l;
}

@fragment
fn fs_present(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
  let px = frag.xy;
  let uv = px * p.res.zw;
  let rel = px - p.disc.xy;
  let r = length(rel);
  let rho = max(p.disc.z, 1.0);

  // the orb: HDR + bloom, with a chromatic kick on events
  var src: vec4<f32>;
  let split = p.look.w;
  if (split > 0.05) {
    let off = rel / max(r, 1.0) * split * p.res.zw;
    let cr = textureSampleLevel(hdr, samp, uv + off, 0.0);
    let cg = textureSampleLevel(hdr, samp, uv, 0.0);
    let cb = textureSampleLevel(hdr, samp, uv - off, 0.0);
    src = vec4<f32>(cr.r, cg.g, cb.b, cg.a);
  } else {
    src = textureSampleLevel(hdr, samp, uv, 0.0);
  }
  let bloom = textureSampleLevel(bloom_a, samp, uv, 0.0).rgb * 0.7 + textureSampleLevel(bloom_b, samp, uv, 0.0).rgb * 0.3;
  // soft glow only: the light dies out well inside the orb's own square
  let edge_fade = 1.0 - smoothstep(rho * 0.72, rho * 0.98, r);
  let light = (src.rgb + bloom * p.look.x) * p.look.y * edge_fade;
  let c = aces(light);
  let a_light = clamp(max(c.r, max(c.g, c.b)) * 0.92, 0.0, 1.0);
  // inside the sphere mid-tones carry more coverage, so the orb keeps its
  // colour over light wallpapers; outside it the glow stays purely additive
  let in_sphere = 1.0 - smoothstep(p.orb.x * 0.8, p.orb.x * 1.1, r);
  let a_body = clamp(pow(max(c.r, max(c.g, c.b)), 0.5) * 1.05, 0.0, 1.0);
  let a_orb = mix(a_light, max(a_light, a_body), in_sphere);
  var orb: Layer;
  orb.rgb = c;
  orb.a = clamp(src.a * edge_fade + a_orb - src.a * edge_fade * a_orb, 0.0, 1.0);

  var l: Layer;
  l.rgb = vec3<f32>(0.0);
  l.a = 0.0;
  if (p.orb.z > 0.0) {
    l = menu_layer(px);
  }
  l = satellites(l, px, false);
  // the orb floats above its menu and the tasks behind it
  l.rgb = orb.rgb + l.rgb * (1.0 - orb.a);
  l.a = orb.a + l.a * (1.0 - orb.a);
  l = satellites(l, px, true);
  // the pill is painted on the CPU and sits on top of the glow
  if (p.extra.w > 0.001) {
    l = put(l, content_at(px), clamp(p.extra.w, 0.0, 1.0));
  }

  let mode = p.disc.w;
  var out: vec4<f32>;
  if (mode > 1.5) {
    // opaque fallback: the darkest possible backing; the window region keeps it round
    let bg = vec3<f32>(0.004, 0.0045, 0.006);
    out = vec4<f32>(l.rgb + bg * (1.0 - l.a), 1.0);
  } else if (mode > 0.5) {
    // straight alpha
    let a = clamp(max(l.a, max(l.rgb.r, max(l.rgb.g, l.rgb.b))), 0.0, 1.0);
    out = vec4<f32>(clamp(l.rgb / max(a, 1e-3), vec3<f32>(0.0), vec3<f32>(1.0)), a);
    out = vec4<f32>(out.rgb * select(0.0, 1.0, a > 1e-3), a);
  } else {
    // bright light may exceed its coverage: DWM adds it, which is exactly a glow
    out = vec4<f32>(l.rgb, l.a);
  }
  if (p.look.z > 0.5) {
    out = vec4<f32>(encode_srgb(out.rgb), out.a);
  }
  return out;
}

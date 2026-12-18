// KRATOS · hud.wgsl — layered background, Liquid Glass rails and the core orb
// with faded circuit pipelines that mirror the browser preview.
// One fullscreen triangle; all geometry is procedural SDF work in screen pixels.

struct Uniforms {
  time: f32,
  width: f32,
  height: f32,
  // 0 idle, 1 listening, 2 thinking, 3 executing, 4 halted
  mode: f32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

const TAU: f32 = 6.2831853;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
  var positions = array<vec2<f32>, 3>(
    vec2<f32>(-1.0, -1.0),
    vec2<f32>(3.0, -1.0),
    vec2<f32>(-1.0, 3.0)
  );
  let p = positions[index];
  var out: VsOut;
  out.pos = vec4<f32>(p, 0.0, 1.0);
  out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
  return out;
}

fn sd_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
  let q = abs(p) - half_size + vec2<f32>(radius, radius);
  return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - radius;
}

// 1.0 at `center`, easing to 0 at +-half_width.
fn band(d: f32, center: f32, half_width: f32) -> f32 {
  return 1.0 - smoothstep(half_width * 0.35, half_width, abs(d - center));
}

fn panel(px: vec2<f32>, center: vec2<f32>, half_size: vec2<f32>, accent: vec3<f32>, time: f32) -> vec4<f32> {
  let p = px - center;
  let d = sd_box(p, half_size, 18.0);
  let inside = 1.0 - smoothstep(-1.0, 1.0, d);
  let border = band(d, 0.0, 1.5);
  let sheen = smoothstep(-half_size.y, half_size.y, p.y) * 0.5 + 0.5;
  let sweep_pos = half_size.y - fract(time * 0.06 + center.x * 0.001) * half_size.y * 2.0;
  let sweep = exp(-pow((p.y - sweep_pos) / 24.0, 2.0));
  var rgb = vec3<f32>(0.028, 0.075, 0.105) * (0.55 + 0.45 * sheen);
  rgb += accent * (0.045 + 0.03 * sheen);
  rgb += accent * border * 0.55;
  rgb += accent * inside * sweep * 0.05;
  let alpha = clamp(inside * 0.52 + border * 0.62, 0.0, 1.0);
  return vec4<f32>(rgb, alpha);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
  let res = vec2<f32>(max(u.width, 1.0), max(u.height, 1.0));
  let px = in.uv * res;
  let t = u.time;

  // Accent: ion cyan normally, crimson when the hard stop is latched.
  let halted = select(0.0, 1.0, u.mode > 3.5);
  let accent = mix(vec3<f32>(0.37, 0.91, 1.0), vec3<f32>(1.0, 0.33, 0.42), halted);
  let speed = clamp(u.mode, 0.0, 4.0);

  // ---- background: deep navy gradient, soft core wash, faint grid --------
  var col = vec3<f32>(0.006, 0.020, 0.034);
  let c = px - res * 0.5;
  let wash = 1.0 - smoothstep(0.0, res.y * 0.62, length(c));
  col += vec3<f32>(0.014, 0.055, 0.085) * wash;
  let g = fract(px / 46.0);
  let grid = max(step(0.985, g.x), step(0.985, g.y));
  col += accent * grid * 0.024 * (0.4 + 0.15 * wash);

  // ---- core rings ---------------------------------------------------------
  let core = vec2<f32>(res.x * 0.5, res.y * 0.5);
  let v = px - core;
  let dist = length(v);
  let R = res.y * 0.37;
  let ang = atan2(v.y, v.x);
  let spin = t * (0.04 + 0.035 * speed);
  let sector_f = (ang + 3.14159265) / TAU;

  col += accent * band(dist, R, 1.3) * 0.5;
  col += accent * band(dist, R * 0.905, 8.0) * 0.055;
  col += accent * band(dist, R * 0.80, 0.9) * 0.34 * step(0.5, fract(sector_f * 18.0 + spin * 0.6));
  col += accent * band(dist, R * 0.62, 0.8) * 0.22 * step(0.72, fract(sector_f * 36.0 - spin * 0.4));

  // outer tick marks: 96 bezel ticks, some longer and brighter
  let tick_s = floor(sector_f * 96.0);
  let tick_long = select(0.0, 1.0, fract(tick_s * 0.381966) > 0.62);
  let tick_r = R * (1.035 + 0.018 * tick_long);
  col += accent * band(dist, tick_r, 1.0) * tick_long * 0.42;

  // ---- orb glass ----------------------------------------------------------
  let orbR = R * 0.9;
  let orb_glow = exp(-pow(dist / (orbR * 1.3), 2.0));
  col += accent * orb_glow * 0.2;
  let inside_orb = 1.0 - smoothstep(orbR - 1.5, orbR + 1.5, dist);
  col = mix(col, vec3<f32>(0.016, 0.06, 0.09), inside_orb * 0.6);

  // ---- circuit pipelines: radial traces with a jog, fading to the centre --
  let sectors: f32 = 18.0;
  let sector_w: f32 = TAU / sectors;
  let sa = sector_f * sectors;
  let idx = floor(sa);
  let local = (fract(sa) - 0.5) * sector_w; // signed angular offset from sector centre
  let side = select(-1.0, 1.0, (i32(idx) % 2) == 0);

  let r_inner_end = orbR * 0.56;
  let r_outer_end = orbR * 0.96;
  // inner straight run on the sector centre line
  let d1 = abs(local) * max(dist, 1.0);
  let in1 = step(orbR * 0.12, dist) * (1.0 - step(r_inner_end, dist));
  let fade1 = pow(clamp(dist / r_inner_end, 0.0, 1.0), 1.6);
  let w1 = band(d1, 0.0, 1.6) * in1 * fade1 * 0.62;
  // outer straight run on the jogged line
  let d2 = abs(local - side * sector_w) * max(dist, 1.0);
  let in2 = step(r_inner_end, dist) * (1.0 - step(r_outer_end, dist));
  let fade2 = 1.0 - smoothstep(r_outer_end * 0.94, r_outer_end, dist);
  let w2 = band(d2, 0.0, 1.6) * in2 * fade2 * 0.62;
  // tangential connector at the jog radius
  let dc = abs(dist - r_inner_end);
  let across = select(local, -local, side < 0.0);
  let in3 = step(0.0, across) * (1.0 - step(sector_w, across));
  let w3 = band(dc, 0.0, 1.6) * in3 * 0.5;

  var wires = (w1 + w2 + w3) * inside_orb;

  // packets travel outward along each trace, fading in and out along the way
  let travel = fract(dist / r_outer_end - t * (0.12 + 0.05 * speed) - idx * 0.137);
  let packet = exp(-pow((travel - 0.5) / 0.045, 2.0));
  let packet_line = (band(d1, 0.0, 3.2) * in1 + band(d2, 0.0, 3.2) * in2) * inside_orb;
  col += accent * wires * 0.85;
  col += mix(accent, vec3<f32>(1.0, 1.0, 1.0), 0.55) * packet_line * packet * 0.95;

  // arc buses fading at both ends between traces
  let bus_a = band(dist, orbR * 0.70, 1.0);
  let bus_b = band(dist, orbR * 0.34, 1.0);
  let bus_env_a = pow(max(sin((fract(ang / TAU + 0.07) * 3.0) * 3.14159265), 0.0), 1.4);
  let bus_env_b = pow(max(sin((fract(ang / TAU - 0.21) * 5.0) * 3.14159265), 0.0), 1.4);
  col += accent * (bus_a * bus_env_a + bus_b * bus_env_b) * 0.3 * inside_orb;

  // orb rim, inner dashed dial and mode pulse
  col += accent * band(dist, orbR, 1.9) * 0.78;
  col += accent * band(dist, orbR * 0.92, 0.9) * 0.3 * step(0.5, fract(sector_f * 60.0 + t * 0.1));
  let pulse_rate = t * (0.22 + 0.16 * speed);
  let pulse_phase = fract(pulse_rate);
  let pulse_r = orbR * (0.46 + 0.5 * pulse_phase);
  col += accent * band(dist, pulse_r, 2.2) * 0.22 * (1.0 - pulse_phase) * inside_orb;

  // scanning wedge while thinking or executing
  let working = step(1.5, u.mode) * (1.0 - step(3.5, u.mode));
  if (working > 0.5) {
    let beam_angle = fract((ang - t * 1.7) / TAU);
    let wedge = (1.0 - smoothstep(0.0, 0.11, beam_angle)) * inside_orb;
    let rim_glow = band(dist, orbR, 14.0);
    col += accent * wedge * rim_glow * 0.5;
  }

  // ---- Liquid Glass panels ------------------------------------------------
  let margin = res.x * 0.018;
  let rail_w = clamp(res.x * 0.205, 200.0, 330.0);
  let rail_top = res.y * 0.125;
  let rail_bottom = res.y * 0.90;
  let rail_half = vec2<f32>(rail_w * 0.5, (rail_bottom - rail_top) * 0.5);
  let rail_cy = (rail_top + rail_bottom) * 0.5;

  let left = panel(px, vec2<f32>(margin + rail_w * 0.5, rail_cy), rail_half, accent, t);
  col = mix(col, left.rgb, left.a);
  let right = panel(px, vec2<f32>(res.x - margin - rail_w * 0.5, rail_cy), rail_half, accent, t);
  col = mix(col, right.rgb, right.a);

  let top_half = vec2<f32>(res.x * 0.5 - margin, res.y * 0.036);
  let top = panel(px, vec2<f32>(res.x * 0.5, res.y * 0.052), top_half, accent, t);
  col = mix(col, top.rgb, top.a);

  let deck_half = vec2<f32>(clamp(res.x * 0.30, 260.0, 560.0), res.y * 0.04);
  let deck = panel(px, vec2<f32>(res.x * 0.5, res.y * 0.952), deck_half, accent, t);
  col = mix(col, deck.rgb, deck.a);

  // deck input caret and accent rule
  let caret_x = res.x * 0.5 - deck_half.x + 34.0 + 26.0 * sin(t * 0.9);
  let caret = band(px.x, caret_x, 1.2) * step(abs(px.y - res.y * 0.952), deck_half.y - 7.0);
  col += accent * caret * 0.7;

  // overall vignette so the corners stay calm
  let edge = smoothstep(0.0, 1.0, length(in.uv - vec2<f32>(0.5, 0.5)));
  col *= 1.0 - edge * 0.28;

  return vec4<f32>(col, 1.0);
}

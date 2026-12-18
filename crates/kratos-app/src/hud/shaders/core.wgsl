// KRATOS · core.wgsl — additive overlay drawn on top of hud.wgsl.
// Signal pulses on the outer ring, a sweeping radar blade, and the corner
// reticles of the HUD frame. Output is straight alpha blended over the base.

struct Uniforms {
  time: f32,
  width: f32,
  height: f32,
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

fn band(d: f32, center: f32, half_width: f32) -> f32 {
  return 1.0 - smoothstep(half_width * 0.3, half_width, abs(d - center));
}

fn corner_marks(px: vec2<f32>, res: vec2<f32>, accent: vec3<f32>) -> vec3<f32> {
  let m = 14.0;
  let arm = 26.0;
  let t = 1.4;
  let d_left = abs(px.x - m);
  let d_right = abs(px.x - (res.x - m));
  let d_top = abs(px.y - m);
  let d_bottom = abs(px.y - (res.y - m));
  let h_top = band(px.y, m, t) * step(m, px.x) * step(px.x, m + arm);
  let h_top_r = band(px.y, m, t) * step(res.x - m - arm, px.x) * step(px.x, res.x - m);
  let h_bot = band(px.y, res.y - m, t) * step(m, px.x) * step(px.x, m + arm);
  let h_bot_r = band(px.y, res.y - m, t) * step(res.x - m - arm, px.x) * step(px.x, res.x - m);
  let v_left = band(px.x, m, t) * step(m, px.y) * step(px.y, m + arm);
  let v_left_b = band(px.x, m, t) * step(res.y - m - arm, px.y) * step(px.y, res.y - m);
  let v_right = band(px.x, res.x - m, t) * step(m, px.y) * step(px.y, m + arm);
  let v_right_b = band(px.x, res.x - m, t) * step(res.y - m - arm, px.y) * step(px.y, res.y - m);
  let _unused = d_left + d_right + d_top + d_bottom;
  return accent * (h_top + h_top_r + h_bot + h_bot_r + v_left + v_left_b + v_right + v_right_b) * 0.6;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
  let res = vec2<f32>(max(u.width, 1.0), max(u.height, 1.0));
  let px = in.uv * res;
  let t = u.time;
  let halted = select(0.0, 1.0, u.mode > 3.5);
  let accent = mix(vec3<f32>(0.37, 0.91, 1.0), vec3<f32>(1.0, 0.33, 0.42), halted);
  let speed = clamp(u.mode, 0.0, 4.0) * (1.0 - halted);

  let core = vec2<f32>(res.x * 0.5, res.y * 0.5);
  let v = px - core;
  let dist = length(v);
  let R = res.y * 0.37;
  let ang = atan2(v.y, v.x);
  let sector_f = (ang + 3.14159265) / TAU;

  var rgb = vec3<f32>(0.0, 0.0, 0.0);
  var alpha = 0.0;

  // ---- orbiting beads on the outer ring -----------------------------------
  for (var i: i32 = 0; i < 3; i = i + 1) {
    let fi = f32(i);
    let radius = R * (1.0 - 0.055 * fi);
    let dir = select(-1.0, 1.0, (i % 2) == 0);
    let a0 = t * (0.33 + 0.2 * fi) * dir * (0.4 + 0.3 * speed) + fi * 2.1;
    let sweep = 0.38 + 0.2 * fi;
    var delta = ang - a0;
    // wrap into [-PI, PI]
    delta = delta - TAU * floor((delta + 3.14159265) / TAU);
    let on_arc = step(0.0, delta) * step(delta, sweep) * band(dist, radius, 1.5 + 0.3 * fi);
    let bead_ang = a0 + sweep;
    let bead_pos = vec2<f32>(cos(bead_ang), sin(bead_ang)) * radius;
    let bead = exp(-pow(length(v - bead_pos) / (3.0 - 0.4 * fi), 2.0));
    let glow = exp(-pow(length(v - bead_pos) / (12.0 - 2.0 * fi), 2.0));
    let strength = 0.75 - 0.18 * fi;
    rgb += mix(accent, vec3<f32>(1.0), 0.35 * bead) * (on_arc * strength + bead * 1.1 + glow * 0.3);
    alpha = max(alpha, clamp(on_arc * strength + bead + glow * 0.35, 0.0, 1.0));
  }

  // ---- radar blade while working ------------------------------------------
  let working = step(1.5, u.mode) * (1.0 - step(3.5, u.mode));
  if (working > 0.5) {
    let blade = fract((ang - t * 1.9) / TAU);
    let blade_fade = (1.0 - smoothstep(0.0, 0.16, blade)) * step(dist, R * 0.99) * step(R * 0.3, dist);
    rgb += accent * blade_fade * 0.32;
    alpha = max(alpha, blade_fade * 0.32);
  }

  // ---- listening waveform arc around the orb ------------------------------
  let listening = select(0.0, 1.0, u.mode > 0.5 && u.mode < 1.5);
  if (listening > 0.5) {
    let orbR = R * 0.9;
    let amp = 6.0 + 10.0 * abs(sin(ang * 9.0 + t * 3.0) * sin(ang * 4.0 - t * 1.3));
    let ring = band(dist, orbR * 1.14 + amp, 2.4);
    rgb += accent * ring * 0.55;
    alpha = max(alpha, ring * 0.55);
  }

  // ---- corner reticles -----------------------------------------------------
  let marks = corner_marks(px, res, accent);
  rgb += marks;
  alpha = max(alpha, clamp(max(marks.r, max(marks.g, marks.b)), 0.0, 1.0));

  return vec4<f32>(rgb, clamp(alpha, 0.0, 1.0));
}

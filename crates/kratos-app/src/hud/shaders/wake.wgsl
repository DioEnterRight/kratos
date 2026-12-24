// KRATOS wake sequence: one full-screen procedural pass per monitor window.
//
// Everything is analytic (no textures, no vertex buffers): energy filaments
// and particle streams sweep in from the screen edges toward the collapse
// centre, a scanning ring and a hex-free grid pulse ride outward, a chromatic
// shock ring breaks, then the energy collapses into one white-hot orb that
// flies (the CPU computes the spring arc) to the orb overlay's corner, with a
// motion trail. Output is premultiplied alpha over a transparent window.
//
// Coordinates: `frag.xy` is window px; adding `origin.xy` gives virtual-desktop
// px, so the effect is continuous across monitors.

struct Wake {
    res: vec4<f32>,      // w, h, 1/w, 1/h
    origin: vec4<f32>,   // window origin (virtual px), scale, time (s)
    center: vec4<f32>,   // collapse centre (virtual px), reach radius, energy 0..1
    orb: vec4<f32>,      // flying orb (virtual px), radius, arrival flash 0..1
    phase_a: vec4<f32>,  // sweep, scan, shock, collapse (0..1 each)
    phase_b: vec4<f32>,  // flight 0..1, master alpha, stream count, straight-alpha flag
    color: vec4<f32>,    // linear accent rgb, chromatic amount
    trail: array<vec4<f32>, 4>, // 8 trail points (xy, xy), newest first
};

@group(0) @binding(0) var<uniform> u: Wake;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    // one triangle covering the window
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    var o: VsOut;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}

const PI: f32 = 3.14159265;
const TAU: f32 = 6.2831853;

fn hash11(n: f32) -> f32 {
    return fract(sin(n * 127.1) * 43758.5453);
}

fn ring(d: f32, radius: f32, width: f32) -> f32 {
    let x = (d - radius) / max(width, 1e-3);
    return exp(-x * x);
}

fn glow(d: f32, radius: f32) -> f32 {
    let x = d / max(radius, 1e-3);
    return 1.0 / (1.0 + x * x * 6.0);
}

// Energy filaments: curved streaks along polar spirals converging on the centre.
fn filaments(rel: vec2<f32>, reach: f32, sweep: f32, collapse: f32, t: f32) -> f32 {
    let d = length(rel);
    let ang = atan2(rel.y, rel.x);
    var acc = 0.0;
    for (var i = 0; i < 9; i = i + 1) {
        let fi = f32(i);
        let a0 = fi * (TAU / 9.0) + hash11(fi + 3.0) * 0.6;
        let twist = (0.9 + 0.8 * hash11(fi + 11.0)) * (1.0 - 0.6 * collapse);
        // the filament's angle at this radius
        let fa = a0 + twist * (d / reach) * 2.2 + t * 0.4;
        var da = ang - fa;
        da = da - TAU * round(da / TAU);
        let width = (0.004 + 0.012 * (d / reach)) * (1.0 + collapse);
        let line = exp(-(da * da) / (width * width));
        // the head sweeps inward from the edge: lit between head and edge
        let head = reach * (1.15 - 1.05 * sweep);
        let lit = smoothstep(head - reach * 0.08, head + reach * 0.02, d) * (1.0 - smoothstep(reach * 1.05, reach * 1.25, d));
        // a bright pulse at the head
        let pulse = ring(d, head, reach * 0.03);
        acc = acc + line * (lit * 0.55 + pulse * 1.6);
    }
    return acc;
}

// Particle streams: one particle per angular sector per layer, falling inward.
fn streams(rel: vec2<f32>, reach: f32, sweep: f32, collapse: f32, count: f32, t: f32) -> f32 {
    let d = length(rel);
    // no budget (reduced motion): no particles at all
    if (count < 0.5) {
        return 0.0;
    }
    let ang = atan2(rel.y, rel.x) / TAU + 0.5;
    var acc = 0.0;
    for (var layer = 0; layer < 3; layer = layer + 1) {
        let fl = f32(layer);
        let sectors = max(count, 4.0) * (1.0 + fl);
        let cell = floor(ang * sectors);
        let local = fract(ang * sectors) - 0.5;
        let seed = cell * 7.31 + fl * 91.7;
        let speed = 0.6 + 0.8 * hash11(seed);
        // radius of this sector's particle: from beyond the edge to the centre
        let prog = clamp(sweep * speed * 1.3 + collapse * 0.8 - hash11(seed + 1.0) * 0.35, 0.0, 1.0);
        let pr = reach * (1.2 - 1.2 * prog * prog);
        let dr = (d - pr) / (reach * 0.012 * (1.0 + fl));
        // arc distance from the sector's centre line, in particle widths
        let arc = local / sectors * TAU * d;
        let dt = arc / (reach * 0.004 * (1.0 + fl) + 1.0);
        let spark = exp(-dr * dr - dt * dt);
        // a short tail behind the particle (outward)
        let tail = exp(-dt * dt) * smoothstep(0.0, 1.0, (d - pr) / (reach * 0.08)) * (1.0 - smoothstep(0.0, 1.0, (d - pr) / (reach * 0.18)));
        let alive = step(0.001, prog) * (1.0 - step(0.999, prog));
        acc = acc + (spark * 1.4 + tail * 0.35) * alive * (0.6 + 0.4 * hash11(seed + 5.0 + floor(t * 20.0)));
    }
    return acc;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = in.pos.xy + u.origin.xy;
    let scale = max(u.origin.z, 0.5);
    let t = u.origin.w;
    let c = u.center.xy;
    let reach = max(u.center.z, 1.0);
    let energy = u.center.w;
    let sweep = u.phase_a.x;
    let scan = u.phase_a.y;
    let shock = u.phase_a.z;
    let collapse = u.phase_a.w;
    let flight = u.phase_b.x;
    let master = u.phase_b.y;
    let accent = u.color.rgb;
    let chroma = u.color.w;

    let rel = p - c;
    let d = length(rel);
    var light = vec3<f32>(0.0);
    var cover = 0.0;

    // 1. filaments and particle streams sweeping in
    let fade_in = (1.0 - collapse * 0.85) * (1.0 - flight);
    let fil = filaments(rel, reach, sweep, collapse, t) * fade_in;
    let str = streams(rel, reach, sweep, collapse, u.phase_b.z, t) * fade_in;
    light = light + accent * (fil * 0.9 + str * 1.1) + vec3<f32>(1.0) * (fil * 0.08 + str * 0.35);
    cover = cover + (fil * 0.35 + str * 0.5);

    // 2. scanning ring + grid pulse riding outward
    if (scan > 0.0 && scan < 1.0) {
        let sr = reach * scan;
        let band = ring(d, sr, 3.0 * scale);
        let wake_band = ring(d, sr - 18.0 * scale, 22.0 * scale) * 0.35;
        let cellp = 46.0 * scale;
        let g = abs(fract(p / cellp) - 0.5);
        // g is 0 at a cell centre and 0.5 on a line
        let grid_line = smoothstep(0.5 - 1.2 * scale / cellp, 0.5, max(g.x, g.y));
        let grid = grid_line * ring(d, sr - 30.0 * scale, 70.0 * scale) * (1.0 - scan);
        // tick marks on the scan ring
        let ang = atan2(rel.y, rel.x);
        let ticks = step(0.92, fract(ang * 48.0 / TAU)) * ring(d, sr + 9.0 * scale, 3.0 * scale);
        let s = (band * 1.3 + wake_band + grid * 0.55 + ticks * 0.9) * (1.0 - scan * 0.6);
        light = light + accent * s + vec3<f32>(band * 0.4);
        cover = cover + s * 0.6;
    }

    // 3. chromatic shock ring (r/g/b at slightly different radii)
    if (shock > 0.0 && shock < 1.0) {
        let sr = reach * (0.05 + 0.85 * shock);
        let w = (6.0 + 26.0 * shock) * scale;
        let off = chroma * (8.0 + 20.0 * shock) * scale;
        let amp = (1.0 - shock) * (1.0 - shock) * 1.6;
        let rgb = vec3<f32>(ring(d, sr + off, w), ring(d, sr, w), ring(d, sr - off, w)) * amp;
        light = light + rgb * mix(vec3<f32>(1.0), accent * 1.4 + 0.3, 0.5);
        cover = cover + max(rgb.r, max(rgb.g, rgb.b)) * 0.7;
    }

    // 4. collapse: energy gathering into the core at the centre
    let core_r = (10.0 + 30.0 * energy) * scale;
    let gather = collapse * (1.0 - flight);
    if (gather > 0.0) {
        let swirl = 0.5 + 0.5 * sin(atan2(rel.y, rel.x) * 6.0 - t * 14.0 + d / (14.0 * scale));
        let inflow = glow(d, reach * 0.35 * (1.0 - collapse) + core_r) * gather * (0.5 + 0.5 * swirl);
        light = light + accent * inflow * 1.2;
        cover = cover + inflow * 0.5;
    }

    // 5. the orb (at the centre, then flying) with its motion trail
    let orb_r = max(u.orb.z, 4.0);
    let od = length(p - u.orb.xy);
    // lit from the collapse to the landing
    let orb_on = max(collapse, flight);
    let body = 1.0 - smoothstep(orb_r * 0.55, orb_r, od);
    let halo = glow(od, orb_r * 2.2);
    light = light + (vec3<f32>(1.0) * body * 1.6 + accent * halo * 1.3) * orb_on;
    cover = cover + (body + halo * 0.6) * orb_on;
    for (var i = 0; i < 4; i = i + 1) {
        let pair = u.trail[i];
        let fi = f32(i);
        let k1 = 1.0 - (fi * 2.0 + 1.0) / 9.0;
        let k2 = 1.0 - (fi * 2.0 + 2.0) / 9.0;
        let t1 = glow(length(p - pair.xy), orb_r * (0.4 + 0.6 * k1)) * k1;
        let t2 = glow(length(p - pair.zw), orb_r * (0.4 + 0.6 * k2)) * k2;
        let tr = (t1 + t2) * flight * (1.0 - flight * 0.3);
        light = light + accent * tr * 0.9;
        cover = cover + tr * 0.35;
    }
    // arrival flash at the corner
    let flash = u.orb.w * glow(od, orb_r * 4.0);
    light = light + (accent + 0.5) * flash;
    cover = cover + flash * 0.5;

    // tone map (soft) and premultiply
    light = light * master;
    let mapped = light / (1.0 + light * 0.35);
    let a = clamp(cover * master, 0.0, 0.92);
    let rgb = min(mapped, vec3<f32>(a + 0.08));
    if (u.phase_b.w > 0.5) {
        // straight-alpha surfaces
        return vec4<f32>(rgb / max(a, 1e-3), a);
    }
    return vec4<f32>(rgb, a);
}

/* ==========================================================================
   KRATOS · holo.js — reactor core
   A WebGL arc reactor (plasma nucleus, ten-coil ring, 64-bin audio spectrum,
   mode-specific scanners, chromatic glass dome) under razor-sharp SVG
   telemetry rings (per-core CPU, memory, network, disk). Mode colour, speed
   and per-mode layers are spring-driven so every transition is continuous.
   Falls back to Canvas 2D when WebGL is unavailable.
   ========================================================================== */

(() => {
  'use strict';

  const K = window.KRATOS;
  const reactor = document.getElementById('reactor');
  let canvas = document.getElementById('reactorGL');
  if (!K || !reactor || !canvas) return;

  const { bus, loop, Spring, levels, state, quality, motion, util } = K;
  const TAU = Math.PI * 2;

  /* ───────────────────────── mode palette (matches styles.css) ───────────────────────── */

  const PALETTE = {
    idle: [0.369, 0.91, 1.0],
    listening: [0.427, 1.0, 0.824],
    thinking: [0.616, 0.58, 1.0],
    executing: [1.0, 0.749, 0.369],
    speaking: [0.486, 0.769, 1.0],
    halted: [1.0, 0.329, 0.42],
  };
  const MODES = ['idle', 'listening', 'thinking', 'executing', 'speaking', 'halted'];
  const SPEED = { idle: 0.35, listening: 0.7, thinking: 1.7, executing: 1.25, speaking: 0.85, halted: 0 };

  const accent = PALETTE.idle.map((v) => new Spring(v, { stiffness: 90, damping: 17 }));
  const weights = MODES.map((m) => new Spring(m === 'idle' ? 1 : 0, { stiffness: 80, damping: 16 }));
  const speed = new Spring(SPEED.idle, { stiffness: 40, damping: 14 });
  const level = new Spring(0, { stiffness: 260, damping: 22 });
  const pulse = new Spring(0, { stiffness: 120, damping: 14 });
  const tiltX = new Spring(0, { stiffness: 60, damping: 14 });
  const tiltY = new Spring(0, { stiffness: 60, damping: 14 });
  const boot = new Spring(0, { stiffness: 22, damping: 9 });
  let phase = 0;
  let time = 0;

  function applyMode(mode) {
    const c = PALETTE[mode] || PALETTE.idle;
    accent.forEach((s, i) => s.set(c[i]));
    MODES.forEach((m, i) => weights[i].set(m === mode ? 1 : 0));
    speed.set(SPEED[mode] ?? 0.35);
    if (mode === 'halted') pulse.impulse(6);
  }

  bus.on('mode', (e) => applyMode(e.mode));
  bus.on('exec', () => pulse.impulse(5));
  bus.on('feed', (e) => {
    if (e.entry.kind === 'result') pulse.impulse(2.5);
    if (e.entry.kind === 'safety') pulse.impulse(3);
  });
  bus.on('boot:done', () => boot.set(1));
  setTimeout(() => boot.set(1), 2600);

  /* ───────────────────────── SVG ring layers ─────────────────────────
     Built from markup strings into separate <svg> elements so each rotating
     layer is its own compositor surface. Geometry lives in a 1000×1000 box. */

  const C = 500;
  const polar = (r, deg) => {
    const a = ((deg - 90) * Math.PI) / 180;
    return [C + r * Math.cos(a), C + r * Math.sin(a)];
  };
  const arcPath = (r, from, to) => {
    const [x1, y1] = polar(r, from);
    const [x2, y2] = polar(r, to);
    const sweep = to > from ? 1 : 0;
    const large = Math.abs(to - from) > 180 ? 1 : 0;
    return `M${x1.toFixed(2)} ${y1.toFixed(2)}A${r} ${r} 0 ${large} ${sweep} ${x2.toFixed(2)} ${y2.toFixed(2)}`;
  };

  function layer(cls, inner) {
    const holder = document.createElement('div');
    holder.innerHTML = `<svg class="rl ${cls}" viewBox="0 0 1000 1000" aria-hidden="true" focusable="false">${inner}</svg>`;
    const svg = holder.firstElementChild;
    reactor.insertBefore(svg, document.getElementById('reactorLabel'));
    return svg;
  }

  // Outer tick band (slow CSS spin).
  {
    let minor = '';
    let major = '';
    let labels = '';
    for (let d = 0; d < 360; d += 2) {
      const isMajor = d % 10 === 0;
      const [x1, y1] = polar(isMajor ? 476 : 482, d);
      const [x2, y2] = polar(492, d);
      const seg = `M${x1.toFixed(1)} ${y1.toFixed(1)}L${x2.toFixed(1)} ${y2.toFixed(1)}`;
      if (isMajor) major += seg;
      else minor += seg;
    }
    for (let d = 0; d < 360; d += 45) {
      const [x, y] = polar(463, d);
      labels += `<text class="tk-label" x="${x.toFixed(1)}" y="${y.toFixed(1)}" text-anchor="middle" dominant-baseline="central" transform="rotate(${d} ${x.toFixed(1)} ${y.toFixed(1)})">${String(d).padStart(3, '0')}</text>`;
    }
    layer('rl-ticks', `<circle class="tk-hair" cx="500" cy="500" r="497"/><path class="tk-minor" d="${minor}"/><path class="tk-major" d="${major}"/>${labels}`);
  }

  // Telemetry quadrants (static; values transition in CSS).
  const QUADS = [
    { key: 'cpu', label: 'CPU', from: -40, to: 40, upright: true },
    { key: 'mem', label: 'MEM', from: 50, to: 130, upright: true },
    { key: 'net', label: 'NET', from: 140, to: 220, upright: false },
    { key: 'disk', label: 'DISK', from: 230, to: 310, upright: false },
  ];
  const CORE_R = 414;
  const coreCount = (state.telemetry && state.telemetry.cpu_cores.length) || 8;
  const teleSvg = (() => {
    let defs = '';
    let body = '';
    QUADS.forEach((q, i) => {
      const labelPath = q.upright ? arcPath(447, q.from + 2, q.to - 2) : arcPath(458, q.to - 2, q.from + 2);
      defs += `<path id="rlp-${q.key}" d="${labelPath}"/>`;
      body += `<path class="tq-track" d="${arcPath(430, q.from, q.to)}"/>`;
      body += `<path class="tq-fill" data-q="${q.key}" pathLength="100" d="${arcPath(430, q.from, q.to)}"/>`;
      const [cx1, cy1] = polar(422, q.from);
      const [cx2, cy2] = polar(439, q.from);
      const [cx3, cy3] = polar(422, q.to);
      const [cx4, cy4] = polar(439, q.to);
      body += `<path class="tq-cap" d="M${cx1.toFixed(1)} ${cy1.toFixed(1)}L${cx2.toFixed(1)} ${cy2.toFixed(1)}M${cx3.toFixed(1)} ${cy3.toFixed(1)}L${cx4.toFixed(1)} ${cy4.toFixed(1)}"/>`;
      body += `<text class="tq-label"><textPath href="#rlp-${q.key}" startOffset="0%">${q.label}</textPath></text>`;
      body += `<text class="tq-value" data-v="${q.key}"><textPath href="#rlp-${q.key}" startOffset="100%" text-anchor="end">--</textPath></text>`;
      if (i === 0) {
        const span = q.to - q.from;
        const gap = 1.6;
        const each = (span - gap * (coreCount - 1)) / coreCount;
        for (let c = 0; c < coreCount; c += 1) {
          const a0 = q.from + c * (each + gap);
          const d = arcPath(CORE_R, a0, a0 + each);
          body += `<path class="tq-core-track" d="${d}"/><path class="tq-core" data-core="${c}" pathLength="100" d="${d}"/>`;
        }
      }
    });
    return layer('rl-tele', `<defs>${defs}</defs>${body}`);
  })();

  const fills = {};
  const values = {};
  for (const q of QUADS) {
    fills[q.key] = teleSvg.querySelector(`.tq-fill[data-q="${q.key}"]`);
    values[q.key] = teleSvg.querySelector(`.tq-value[data-v="${q.key}"] textPath`);
  }
  const coreFills = [...teleSvg.querySelectorAll('.tq-core')];

  // Dashed bearing ring with three bright arcs (JS-rotated, speed follows mode).
  const dashSvg = layer('rl-dash', `<circle cx="500" cy="500" r="392"/>`
    + `<path class="rd-arc" d="${arcPath(392, 10, 58)}"/><path class="rd-arc" d="${arcPath(392, 130, 162)}"/><path class="rd-arc" d="${arcPath(392, 250, 300)}"/>`);

  // Orbit with beads (JS-rotated, counter direction).
  const orbitSvg = layer('rl-orbit', '<circle class="ro-path" cx="500" cy="500" r="372"/>'
    + `<circle class="ro-bead" cx="${polar(372, 0)[0].toFixed(1)}" cy="${polar(372, 0)[1].toFixed(1)}" r="5"/>`
    + `<circle class="ro-bead" cx="${polar(372, 120)[0].toFixed(1)}" cy="${polar(372, 120)[1].toFixed(1)}" r="3.4"/>`
    + `<circle class="ro-bead" cx="${polar(372, 240)[0].toFixed(1)}" cy="${polar(372, 240)[1].toFixed(1)}" r="4"/>`);

  // Thinking scanner (CSS spin, visible only while thinking).
  layer('rl-think', `<path class="rt-sweep" d="${arcPath(360, 0, 70)}"/><path class="rt-edge" d="${arcPath(360, 64, 70)}"/>`
    + `<path class="rt-edge" d="${arcPath(330, 180, 196)}" opacity=".6"/><path class="rt-edge" d="${arcPath(390, 250, 262)}" opacity=".5"/>`);

  // Executing arcs + tick crown (CSS spin, visible only while executing).
  {
    let ticks = '';
    for (let d = 0; d < 360; d += 15) {
      const [x1, y1] = polar(322, d);
      const [x2, y2] = polar(334, d);
      ticks += `M${x1.toFixed(1)} ${y1.toFixed(1)}L${x2.toFixed(1)} ${y2.toFixed(1)}`;
    }
    layer('rl-exec', `<path class="rx-arc" d="${arcPath(350, 0, 52)}"/><path class="rx-arc" d="${arcPath(350, 120, 172)}"/><path class="rx-arc" d="${arcPath(350, 240, 292)}"/><path class="rx-tick" d="${ticks}"/>`);
  }

  // Hazard band (visible only while halted).
  layer('rl-halt', '<circle class="rh-seg" cx="500" cy="500" r="440"/><circle class="rh-ring" cx="500" cy="500" r="458"/><circle class="rh-ring" cx="500" cy="500" r="300"/>');

  // Level ring (scaled by the live input/output level).
  const levelSvg = layer('rl-level', '<circle class="rv-glow" cx="500" cy="500" r="345"/><circle cx="500" cy="500" r="345"/>');

  function updateTelemetry(s) {
    if (!s) return;
    const cpu = s.cpu_percent;
    const mem = s.memory_total_mb ? (s.memory_used_mb / s.memory_total_mb) * 100 : 0;
    const net = util.clamp((Math.log10(1 + s.download_kbps) / Math.log10(1 + 25000)) * 100, 0, 100);
    const disk = s.disk_total_gb ? (s.disk_used_gb / s.disk_total_gb) * 100 : 0;
    const set = (key, v, text) => {
      const f = fills[key];
      f.style.setProperty('--v', v.toFixed(2));
      f.dataset.level = v > 90 ? 'crit' : v > 75 ? 'warn' : 'ok';
      values[key].textContent = text;
    };
    set('cpu', cpu, `${Math.round(cpu)}%`);
    set('mem', mem, `${(s.memory_used_mb / 1024).toFixed(1)} GB`);
    set('net', net, `${(s.download_kbps / 1024).toFixed(1)} MB/s`);
    set('disk', disk, `${Math.round(disk)}%`);
    for (let i = 0; i < coreFills.length; i += 1) {
      const v = s.cpu_cores[i] ?? 0;
      coreFills[i].style.setProperty('--v', util.clamp(v, 2, 100).toFixed(1));
      coreFills[i].style.stroke = v > 85 ? 'var(--crit)' : v > 65 ? 'var(--warn)' : '';
    }
  }

  bus.on('telemetry', (e) => updateTelemetry(e.snapshot));
  updateTelemetry(state.telemetry);

  /* ───────────────────────── pointer tilt (hologram parallax) ───────────────────────── */

  let reactorRect = reactor.getBoundingClientRect();
  const refreshRect = () => {
    reactorRect = reactor.getBoundingClientRect();
  };
  window.addEventListener('resize', refreshRect, { passive: true });
  window.addEventListener('scroll', refreshRect, { passive: true, capture: true });
  window.addEventListener('pointermove', (e) => {
    if (motion.reduced || e.pointerType === 'touch') return;
    const cx = reactorRect.left + reactorRect.width / 2;
    const cy = reactorRect.top + reactorRect.height / 2;
    tiltX.set(util.clamp((e.clientX - cx) / (window.innerWidth * 0.5), -1, 1));
    tiltY.set(util.clamp((e.clientY - cy) / (window.innerHeight * 0.5), -1, 1));
  }, { passive: true });
  document.addEventListener('pointerleave', () => {
    tiltX.set(0);
    tiltY.set(0);
  });

  /* ───────────────────────── WebGL reactor ───────────────────────── */

  const VERT = `
attribute vec2 aPos;
void main() { gl_Position = vec4(aPos, 0.0, 1.0); }
`;

  const FRAG = `
precision highp float;
uniform vec2 uRes;
uniform float uTime;
uniform float uPhase;
uniform vec3 uAccent;
uniform vec4 uW0;
uniform vec2 uW1;
uniform float uLevel;
uniform float uPulse;
uniform float uOctaves;
uniform float uBoot;
uniform vec2 uTilt;
uniform float uCores;
uniform sampler2D uData;

#define TAU 6.28318530718
#define PI 3.14159265359

float gPx;

float hash(vec2 p) {
  p = fract(p * vec2(123.34, 456.21));
  p += dot(p, p + 45.32);
  return fract(p.x * p.y);
}

float noise(vec2 p) {
  vec2 i = floor(p);
  vec2 f = fract(p);
  vec2 u = f * f * (3.0 - 2.0 * f);
  return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
}

float fbm(vec2 p) {
  float v = 0.0;
  float a = 0.5;
  for (int i = 0; i < 4; i++) {
    if (float(i) >= uOctaves) break;
    v += a * noise(p);
    p = p * 2.03 + vec2(1.7, 9.2);
    a *= 0.5;
  }
  return v;
}

// Anti-aliased hairline of half-width w around d = 0.
float hair(float d, float w) {
  return clamp((w - abs(d)) / gPx + 0.5, 0.0, 1.0);
}

float ringSet(float r, float a) {
  float v = hair(r - 0.316, 0.0011) * 0.55;
  v += hair(r - 0.545, 0.0010) * 0.5;
  float dash = step(0.55, fract((a + uPhase * 0.35) / TAU * 120.0));
  v += hair(r - 0.585, 0.0018) * dash * 0.55;
  v += hair(r - 0.972, 0.0016) * 0.75;
  v += hair(r - 0.99, 0.0009) * 0.35;
  return v;
}

void main() {
  float m = min(uRes.x, uRes.y);
  // The canvas is 116% of the reactor box; r = 1 at the box edge.
  float scale = 0.5 / 1.16;
  vec2 p = (gl_FragCoord.xy - 0.5 * uRes) / (m * scale);
  gPx = 1.0 / (m * scale);
  float r0 = length(p);
  // Parallax: inner layers drift further than the rim (depth cue).
  p -= vec2(uTilt.x, -uTilt.y) * 0.018 * (1.0 - clamp(r0, 0.0, 1.0));
  float r = length(p);
  float a = atan(p.y, p.x);

  float idle = uW0.x;
  float listen = uW0.y;
  float think = uW0.z;
  float exec = uW0.w;
  float speak = uW1.x;
  float halted = uW1.y;
  vec3 acc = uAccent;
  vec3 hot = mix(acc, vec3(1.0), 0.72);
  vec3 col = vec3(0.0);
  float lvl = uLevel;
  float live = 1.0 - halted;

  // Nucleus.
  float breathe = 0.5 + 0.5 * sin(uTime * 1.7);
  float coreR = 0.075 + 0.028 * lvl + 0.008 * breathe * idle + 0.01 * uPulse;
  col += hot * exp(-pow(r / coreR, 2.0) * 1.7) * 1.7;
  col += acc * (0.018 / (r * r * 16.0 + 0.018)) * (0.32 + 0.7 * lvl + 0.35 * uPulse) * (0.6 + 0.4 * live);

  // Plasma swirl.
  if (r < 0.24) {
    vec2 pp = vec2(a / TAU * 3.0, log(max(r, 0.001)) * 1.6);
    float n = fbm(vec2(pp.x * 4.0 + uPhase * 0.3, pp.y * 3.0 - uTime * (0.3 + lvl) * live));
    float mask = smoothstep(0.215, 0.08, r) * smoothstep(0.0, 0.05, r);
    col += mix(acc, hot, n) * mask * pow(n, 2.1) * (0.85 + 1.7 * lvl + 0.6 * uPulse);
  }

  // Ten-coil ring.
  float seg = TAU / 10.0;
  float ang = a + uPhase * 0.12;
  float local = mod(ang + seg * 0.5, seg) - seg * 0.5;
  float segHalf = seg * 0.36 * r;
  float band = smoothstep(0.218 - gPx, 0.218 + gPx, r) * (1.0 - smoothstep(0.302 - gPx, 0.302 + gPx, r));
  float segMask = clamp((segHalf - abs(local) * r) / gPx + 0.5, 0.0, 1.0) * band;
  float edge = 1.0 - smoothstep(0.0, 0.022, min(r - 0.218, 0.302 - r));
  float winding = 0.5 + 0.5 * sin(r * 420.0);
  vec3 steel = vec3(0.06, 0.085, 0.11) + acc * 0.07;
  col += segMask * (steel * (0.55 + 0.45 * winding) + acc * (0.16 + 0.55 * lvl + 0.3 * uPulse) * (0.35 + 0.65 * edge));
  col += acc * hair(r - 0.214, 0.0017) * 1.35;
  col += acc * hair(r - 0.306, 0.0013) * 0.8;

  // Per-core sparkle ring.
  float ci = floor((a + PI) / TAU * uCores);
  float coreLoad = texture2D(uData, vec2((ci + 0.5) / 64.0, 0.75)).r;
  float coreSlot = fract((a + PI) / TAU * uCores);
  float coreMask = hair(r - 0.333, 0.0035) * step(0.08, coreSlot) * step(coreSlot, 0.92);
  col += mix(acc * 0.4, hot, coreLoad) * coreMask * (0.25 + coreLoad * 1.1);

  // 64-bin spectrum.
  float ba = (a + PI) / TAU;
  float bi = floor(ba * 64.0);
  float bf = fract(ba * 64.0);
  float spec = texture2D(uData, vec2((bi + 0.5) / 64.0, 0.25)).r;
  float slot = TAU * r / 64.0;
  float barCov = clamp((slot * 0.3 - abs(bf - 0.5) * slot) / gPx + 0.5, 0.0, 1.0);
  float rb = 0.355;
  float len = 0.01 + spec * 0.17;
  float radial = smoothstep(rb - gPx, rb + gPx, r) * (1.0 - smoothstep(rb + len - gPx, rb + len + gPx, r));
  // Squared by hand: pow() is undefined for a negative base.
  float tipT = (r - (rb + len)) / 0.0055;
  float tip = exp(-tipT * tipT) * barCov;
  col += mix(acc, hot, 0.3 * spec) * barCov * radial * (0.42 + spec * 1.25) * (0.5 + 0.5 * live);
  col += vec3(1.0) * tip * spec * 0.7;

  // Hairline rings with chromatic dispersion near the dome rim.
  float dome = smoothstep(0.84, 1.0, r);
  float k = 0.0035 * (0.35 + dome * 2.4);
  vec3 rings = vec3(ringSet(r * (1.0 + k), a), ringSet(r, a), ringSet(r * (1.0 - k), a));
  col += rings * mix(acc, vec3(1.0), 0.45) * 1.15;

  // Thinking: sweep wedge + trailing glow.
  float sweepA = fract((a - uPhase * 1.45) / TAU);
  float sweepBand = smoothstep(0.34, 0.4, r) * (1.0 - smoothstep(0.9, 0.97, r));
  col += acc * pow(1.0 - sweepA, 8.0) * sweepBand * think * 0.6;
  col += hot * hair(sweepA * TAU * r, 0.002) * sweepBand * think * 0.8;

  // Executing: crown arcs + expanding pulse rings.
  float ea = fract((a + uPhase * 0.9) / TAU * 3.0);
  col += acc * step(ea, 0.6) * hair(r - 0.645, 0.0032) * exec * 1.3;
  float pr = fract(uTime * 0.85);
  col += acc * hair(r - (0.24 + pr * 0.72), 0.0028) * (1.0 - pr) * exec * 0.9;

  // Listening: input ripples.
  for (int i = 0; i < 3; i++) {
    float rr = fract(uTime * 0.62 + float(i) / 3.0);
    col += acc * hair(r - (0.12 + rr * 0.82), 0.0024) * (1.0 - rr) * (0.25 + lvl * 1.4) * listen;
  }

  // Speaking: voice wavefront locked to the output level.
  float wave = 0.4 + 0.12 * sin(a * 6.0 + uTime * 3.0) * lvl;
  col += hot * hair(r - (0.6 + 0.06 * lvl), 0.002 + 0.004 * lvl) * speak * (0.3 + lvl);
  col += acc * hair(r - wave - 0.17, 0.0016) * speak * lvl * 0.6;

  // Halted: hazard band, frozen flicker, desaturation toward crimson.
  float stripes = step(0.5, fract((a / TAU) * 48.0 + r * 6.0));
  float hz = smoothstep(0.86, 0.87, r) * (1.0 - smoothstep(0.905, 0.915, r));
  float flicker = 0.55 + 0.45 * step(0.5, fract(uTime * 1.8));
  col += vec3(1.0, 0.2, 0.3) * hz * stripes * halted * flicker * 0.85;
  float luma = dot(col, vec3(0.299, 0.587, 0.114));
  col = mix(col, vec3(luma) * vec3(1.0, 0.36, 0.42), halted * 0.55);

  // Glass dome: fixed key light at top-left plus a fresnel lip.
  float keyA = 2.25;
  float da = abs(mod(a - keyA + PI, TAU) - PI);
  col += vec3(1.0) * exp(-pow(da / 0.5, 2.0)) * hair(r - 0.985, 0.006) * 0.55;
  col += vec3(1.0) * exp(-pow(da / 0.28, 2.0)) * hair(r - 0.94, 0.0035) * 0.25;
  col += acc * smoothstep(0.9, 1.0, r) * (1.0 - smoothstep(1.0, 1.04, r)) * 0.08;
  float rimT = (r - 1.0) / 0.12;
  col += acc * 0.035 * exp(-rimT * rimT);

  // Boot reveal from the centre outward.
  float reveal = 1.0 - smoothstep(uBoot * 1.35 - 0.06, uBoot * 1.35, r);
  col *= reveal;

  col = vec3(1.0) - exp(-col * 1.2);
  float alpha = clamp(max(max(col.r, col.g), col.b) * 1.12, 0.0, 1.0);
  gl_FragColor = vec4(col, alpha);
}
`;

  const data = new Uint8Array(64 * 2 * 4);

  function createGL() {
    let gl;
    try {
      gl = canvas.getContext('webgl', { alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false, preserveDrawingBuffer: false, powerPreference: 'high-performance' });
    } catch (err) {
      gl = null;
    }
    if (!gl) return null;
    const compile = (type, src) => {
      const sh = gl.createShader(type);
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        console.warn('[kratos] reactor shader', gl.getShaderInfoLog(sh));
        return null;
      }
      return sh;
    };
    const vs = compile(gl.VERTEX_SHADER, VERT);
    const fs = compile(gl.FRAGMENT_SHADER, FRAG);
    if (!vs || !fs) return null;
    const prog = gl.createProgram();
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      console.warn('[kratos] reactor link', gl.getProgramInfoLog(prog));
      return null;
    }
    gl.useProgram(prog);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const loc = gl.getAttribLocation(prog, 'aPos');
    gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
    const tex = gl.createTexture();
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 64, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, data);
    const u = {};
    for (const name of ['uRes', 'uTime', 'uPhase', 'uAccent', 'uW0', 'uW1', 'uLevel', 'uPulse', 'uOctaves', 'uBoot', 'uTilt', 'uCores', 'uData']) {
      u[name] = gl.getUniformLocation(prog, name);
    }
    gl.uniform1i(u.uData, 0);
    gl.disable(gl.BLEND);
    gl.clearColor(0, 0, 0, 0);
    return { gl, u };
  }

  let sizeObserver = null;

  // A canvas that ever had a WebGL context gives no 2D one, so the fallback draws on a fresh copy.
  function fallback2d() {
    const fresh = canvas.cloneNode(false);
    canvas.replaceWith(fresh);
    canvas = fresh;
    if (sizeObserver) {
      sizeObserver.disconnect();
      sizeObserver.observe(canvas);
    }
    return canvas.getContext('2d');
  }

  let ctx = createGL();
  let ctx2d = null;
  let lost = false;

  if (ctx) {
    canvas.addEventListener('webglcontextlost', (e) => {
      e.preventDefault();
      lost = true;
    });
    canvas.addEventListener('webglcontextrestored', () => {
      ctx = createGL();
      lost = false;
      if (!ctx) {
        ctx2d = fallback2d();
        width = 0; // the copy has its own size
      }
      resize();
    });
  } else {
    ctx2d = fallback2d();
  }

  /* ───────────────────────── sizing ───────────────────────── */

  let width = 0;
  let height = 0;
  let cssSize = 0;

  function pixelRatio() {
    const dpr = window.devicePixelRatio || 1;
    return [0.75, 1, 1.5, 2][quality.tier] ? Math.min(dpr, [0.75, 1, 1.5, 2][quality.tier]) : 1;
  }

  function resize() {
    const rect = canvas.getBoundingClientRect();
    cssSize = Math.max(rect.width, rect.height);
    const ratio = pixelRatio();
    const w = Math.max(64, Math.round(rect.width * ratio));
    const h = Math.max(64, Math.round(rect.height * ratio));
    if (w !== width || h !== height) {
      width = w;
      height = h;
      canvas.width = w;
      canvas.height = h;
    }
  }

  if (typeof ResizeObserver === 'function') {
    sizeObserver = new ResizeObserver(() => {
      resize();
      refreshRect();
    });
    sizeObserver.observe(canvas);
  }
  bus.on('quality', resize);
  resize();

  let onScreen = true;
  if (typeof IntersectionObserver === 'function') {
    new IntersectionObserver((entries) => {
      onScreen = entries[entries.length - 1].isIntersecting;
    }).observe(reactor);
  }

  /* ───────────────────────── frame ───────────────────────── */

  let lastLayerUpdate = 0;
  let dashAngle = 0;
  let orbitAngle = 0;

  function stepSprings(dt) {
    accent.forEach((s) => s.step(dt));
    weights.forEach((s) => s.step(dt));
    speed.step(dt);
    const target = Math.max(levels.input, levels.output);
    level.set(target).step(dt);
    pulse.set(0).step(dt);
    tiltX.step(dt);
    tiltY.step(dt);
    boot.step(dt);
  }

  function writeData() {
    const spec = levels.spectrum;
    for (let i = 0; i < 64; i += 1) {
      const v = Math.round(util.clamp(spec[i], 0, 1) * 255);
      const o = i * 4;
      data[o] = v;
      data[o + 1] = v;
      data[o + 2] = v;
      data[o + 3] = 255;
    }
    const cores = (state.telemetry && state.telemetry.cpu_cores) || [];
    for (let i = 0; i < 64; i += 1) {
      const v = Math.round(util.clamp((cores[i] || 0) / 100, 0, 1) * 255);
      const o = (64 + i) * 4;
      data[o] = v;
      data[o + 1] = v;
      data[o + 2] = v;
      data[o + 3] = 255;
    }
  }

  function drawGL() {
    const { gl, u } = ctx;
    gl.viewport(0, 0, width, height);
    writeData();
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 64, 2, gl.RGBA, gl.UNSIGNED_BYTE, data);
    gl.uniform2f(u.uRes, width, height);
    gl.uniform1f(u.uTime, time);
    gl.uniform1f(u.uPhase, phase);
    gl.uniform3f(u.uAccent, accent[0].value, accent[1].value, accent[2].value);
    gl.uniform4f(u.uW0, weights[0].value, weights[1].value, weights[2].value, weights[3].value);
    gl.uniform2f(u.uW1, weights[4].value, weights[5].value);
    gl.uniform1f(u.uLevel, util.clamp(level.value, 0, 1.2));
    gl.uniform1f(u.uPulse, util.clamp(pulse.value, 0, 1.5));
    gl.uniform1f(u.uOctaves, quality.tier >= 2 ? 4 : quality.tier === 1 ? 3 : 2);
    gl.uniform1f(u.uBoot, util.clamp(boot.value, 0, 1.2));
    gl.uniform2f(u.uTilt, tiltX.value, tiltY.value);
    gl.uniform1f(u.uCores, (state.telemetry && state.telemetry.cpu_cores.length) || 8);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  function rgb(scale = 1, alpha = 1) {
    const c = accent.map((s) => Math.round(util.clamp(s.value * scale, 0, 1) * 255));
    return `rgba(${c[0]}, ${c[1]}, ${c[2]}, ${alpha})`;
  }

  function draw2d() {
    const g = ctx2d;
    if (!g) return;
    const w = width;
    const h = height;
    const R = (Math.min(w, h) * 0.5) / 1.16;
    const cx = w / 2;
    const cy = h / 2;
    const lvl = level.value;
    g.clearRect(0, 0, w, h);
    g.globalCompositeOperation = 'lighter';
    const glow = g.createRadialGradient(cx, cy, 0, cx, cy, R * 0.6);
    glow.addColorStop(0, 'rgba(255,255,255,0.95)');
    glow.addColorStop(0.12, rgb(1, 0.85));
    glow.addColorStop(0.4, rgb(0.8, 0.18 + lvl * 0.2));
    glow.addColorStop(1, 'rgba(0,0,0,0)');
    g.fillStyle = glow;
    g.beginPath();
    g.arc(cx, cy, R * 0.6, 0, TAU);
    g.fill();
    g.lineCap = 'butt';
    g.strokeStyle = rgb(1, 0.55);
    g.lineWidth = R * 0.075;
    for (let i = 0; i < 10; i += 1) {
      const a0 = (i / 10) * TAU + phase * 0.12;
      g.beginPath();
      g.arc(cx, cy, R * 0.26, a0 + 0.06, a0 + TAU / 10 - 0.06);
      g.stroke();
    }
    g.lineWidth = Math.max(1, R * 0.008);
    g.strokeStyle = rgb(1, 0.9);
    for (let i = 0; i < 64; i += 1) {
      const a = (i / 64) * TAU - Math.PI;
      const len = R * (0.01 + levels.spectrum[i] * 0.17);
      g.beginPath();
      g.moveTo(cx + Math.cos(a) * R * 0.355, cy - Math.sin(a) * R * 0.355);
      g.lineTo(cx + Math.cos(a) * (R * 0.355 + len), cy - Math.sin(a) * (R * 0.355 + len));
      g.stroke();
    }
    g.lineWidth = 1;
    g.strokeStyle = rgb(1, 0.5);
    for (const rr of [0.316, 0.545, 0.972]) {
      g.beginPath();
      g.arc(cx, cy, R * rr, 0, TAU);
      g.stroke();
    }
    g.globalCompositeOperation = 'source-over';
  }

  function frame(dt) {
    if (!onScreen) return;
    stepSprings(dt);
    const effective = motion.reduced ? dt * 0.15 : dt;
    phase += effective * speed.value;
    time = (time + effective * (1 - weights[5].value * 0.85)) % 3600;

    // Compositor-only layer motion (rotation + level scale + tilt). The angles advance on every
    // frame; only the style writes are throttled, so the speed does not depend on the monitor.
    dashAngle = (dashAngle + effective * speed.value * 9) % 360;
    orbitAngle = (orbitAngle - effective * speed.value * 14) % 360;
    const t = performance.now();
    if (t - lastLayerUpdate > 15) {
      lastLayerUpdate = t;
      dashSvg.style.transform = `rotate(${dashAngle.toFixed(2)}deg)`;
      orbitSvg.style.transform = `rotate(${orbitAngle.toFixed(2)}deg)`;
      levelSvg.style.transform = `scale(${(1 + level.value * 0.075 + pulse.value * 0.02).toFixed(4)})`;
      levelSvg.style.opacity = String(util.clamp(0.2 + level.value * 1.4, 0, 1).toFixed(3));
      if (!motion.reduced) {
        reactor.style.transform = `perspective(1400px) rotateX(${(-tiltY.value * 4).toFixed(3)}deg) rotateY(${(tiltX.value * 5).toFixed(3)}deg)`;
      }
    }

    if (ctx && !lost) drawGL();
    else if (!ctx) draw2d();
  }

  // Reduced motion: keep the reactor alive but calm (12 fps, slow phase).
  let stop = loop.add(frame, { name: 'reactor', fps: motion.reduced ? 12 : 0 });
  if (motion.query && typeof motion.query.addEventListener === 'function') {
    motion.query.addEventListener('change', () => {
      stop();
      stop = loop.add(frame, { name: 'reactor', fps: motion.reduced ? 12 : 0 });
      if (motion.reduced) reactor.style.transform = '';
    });
  }

  if (!ctx && ctx2d) K.feed('info', 'Reactor fallback', 'WebGL unavailable — Canvas 2D renderer', { ok: true });
  applyMode(state.mode);
})();

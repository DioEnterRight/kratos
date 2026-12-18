/* ==========================================================================
   KRATOS · wires.js — faded circuit pipelines inside the core orb
   Draws PCB-style traces and arc buses on a canvas inside #coreOrb. Every
   wire is brightest at its outer terminal and fades toward the centre;
   arc buses fade in and out between connections; light packets travel the
   traces and fade in and out along the way. Decorative only — it never
   touches app.js state. Loaded after app.js.
   ========================================================================== */

(() => {
  'use strict';

  const shell = document.getElementById('appShell');
  const orb = document.getElementById('coreOrb');
  if (!shell || !orb) return;

  const canvas = document.createElement('canvas');
  canvas.className = 'wire-field';
  canvas.setAttribute('aria-hidden', 'true');
  const inner = orb.querySelector('.core-inner');
  if (inner) orb.insertBefore(canvas, inner);
  else orb.appendChild(canvas);

  const ctx = canvas.getContext('2d');
  if (!ctx) return;

  const TAU = Math.PI * 2;
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

  /* ───────────────────────── deterministic rng ───────────────────────── */

  function mulberry32(seed) {
    let a = seed >>> 0;
    return () => {
      a = (a + 0x6d2b79f5) | 0;
      let t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }
  const rnd = mulberry32(0x4b52);

  /* ───────────────────────── geometry ───────────────────────── */

  const RADIAL_STEPS = 9;
  const ARC_STEPS = 9;

  function buildTrace(angle, r0, r1, jogs) {
    const pts = [];
    const push = (r, a) => pts.push({ x: Math.cos(a) * r, y: Math.sin(a) * r });
    let a = angle;
    let r = r0;
    push(r, a);
    for (const jog of jogs) {
      const at = Math.min(jog.at, r1 - 0.04);
      for (let i = 1; i <= RADIAL_STEPS; i += 1) push(r + ((at - r) * i) / RADIAL_STEPS, a);
      r = at;
      for (let i = 1; i <= ARC_STEPS; i += 1) push(r, a + (jog.delta * i) / ARC_STEPS);
      a += jog.delta;
    }
    for (let i = 1; i <= RADIAL_STEPS; i += 1) push(r + ((r1 - r) * i) / RADIAL_STEPS, a);

    // Cumulative length so packets travel at a constant speed.
    const cum = [0];
    for (let i = 1; i < pts.length; i += 1) {
      cum.push(cum[i - 1] + Math.hypot(pts[i].x - pts[i - 1].x, pts[i].y - pts[i - 1].y));
    }
    return { pts, cum, len: cum[cum.length - 1] };
  }

  function at(trace, dist) {
    const { pts, cum } = trace;
    const d = Math.max(0, Math.min(cum[cum.length - 1], dist));
    let lo = 0;
    let hi = cum.length - 1;
    while (hi - lo > 1) {
      const mid = (lo + hi) >> 1;
      if (cum[mid] <= d) lo = mid;
      else hi = mid;
    }
    const span = cum[hi] - cum[lo] || 1;
    const k = (d - cum[lo]) / span;
    return { x: pts[lo].x + (pts[hi].x - pts[lo].x) * k, y: pts[lo].y + (pts[hi].y - pts[lo].y) * k };
  }

  const TRACES = [];
  const TRACE_COUNT = 18;
  for (let i = 0; i < TRACE_COUNT; i += 1) {
    const angle = (i / TRACE_COUNT) * TAU + (rnd() - 0.5) * 0.17;
    const r0 = 0.1 + rnd() * 0.1;
    const r1 = 0.69 + rnd() * 0.15;
    const dir = rnd() < 0.5 ? -1 : 1;
    const jogs = [{ at: 0.36 + rnd() * 0.12, delta: dir * (0.07 + rnd() * 0.1) }];
    if (rnd() < 0.5) {
      const second = 0.6 + rnd() * 0.08;
      if (second < r1 - 0.06) jogs.push({ at: second, delta: -dir * (0.035 + rnd() * 0.05) });
    }
    const trace = buildTrace(angle, r0, r1, jogs);
    // Junctions: the start and end of each bend, measured along the trace.
    const knots = [];
    let seg = 0;
    let rPrev = r0;
    for (const jog of jogs) {
      const atR = Math.min(jog.at, r1 - 0.04);
      seg += atR - rPrev;
      knots.push(seg);
      seg += Math.abs(jog.delta) * atR;
      knots.push(seg);
      rPrev = atR;
    }
    trace.marks = knots.map((d) => ({ ...at(trace, d), d }));
    trace.alpha = 0.42 + rnd() * 0.42;
    trace.width = 0.72 + rnd() * 0.62;
    trace.term = 1.7 + rnd() * 1.3;
    trace.phase = rnd() * TAU;
    trace.speed = 0.8 + rnd() * 0.5;
    TRACES.push(trace);
  }

  const BUSES = [];
  const BUS_RADII = [0.53, 0.585, 0.64, 0.695, 0.75, 0.8];
  for (let i = 0; i < 10; i += 1) {
    const radius = BUS_RADII[Math.floor(rnd() * BUS_RADII.length)] + (rnd() - 0.5) * 0.012;
    const start = rnd() * TAU;
    const sweep = 0.28 + rnd() * 0.5;
    BUSES.push({
      radius,
      start,
      sweep,
      dir: rnd() < 0.6 ? 1 : -1,
      alpha: 0.26 + rnd() * 0.2,
      width: 0.62 + rnd() * 0.4,
      phase: rnd() * TAU,
    });
  }

  const PACKETS = TRACES.map((trace, i) => ({
    trace,
    phase: (i * 0.37 + rnd() * 0.3) % 1,
    speed: 0.1 + rnd() * 0.15,
    dir: rnd() < 0.72 ? 1 : -1,
    length: 0.1 + rnd() * 0.09,
    width: 1.1 + rnd() * 0.6,
  }));

  /* ───────────────────────── colours ───────────────────────── */

  const FALLBACK = { accent: '95,231,255', ice: '214,244,255' };

  function toRgb(value, fallback) {
    const hex = /^#([0-9a-f]{6})$/i.exec(value || '');
    if (hex) {
      const n = parseInt(hex[1], 16);
      return `${(n >> 16) & 255},${(n >> 8) & 255},${n & 255}`;
    }
    const rgb = /^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/i.exec(value || '');
    if (rgb) return `${Math.round(+rgb[1])},${Math.round(+rgb[2])},${Math.round(+rgb[3])}`;
    return fallback;
  }

  const rgba = (rgb, a) => `rgba(${rgb},${a})`;

  let accent = FALLBACK.accent;
  let ice = FALLBACK.ice;
  let mode = 'idle';

  function refreshColors() {
    const style = getComputedStyle(shell);
    accent = toRgb(style.getPropertyValue('--accent').trim(), FALLBACK.accent);
    ice = toRgb(style.getPropertyValue('--ice').trim(), FALLBACK.ice);
    mode = shell.dataset.mode || 'idle';
  }

  /* ───────────────────────── drawing ───────────────────────── */

  const SPEED = { idle: 1, listening: 1.55, thinking: 2.2, executing: 2.9, halted: 0 };
  let size = 0;
  let dpr = 1;
  let time = 0;
  let raf = 0;
  let last = 0;

  function resize() {
    const rect = orb.getBoundingClientRect();
    if (rect.width < 4) return;
    dpr = Math.min(window.devicePixelRatio || 1, 2.5);
    size = rect.width;
    const px = Math.max(2, Math.round(size * dpr));
    if (canvas.width !== px || canvas.height !== px) {
      canvas.width = px;
      canvas.height = px;
    }
  }

  function drawBuses(half, t, speed) {
    for (const bus of BUSES) {
      const breathe = 0.8 + 0.2 * Math.sin(t * 0.7 + bus.phase);
      const steps = 22;
      const r = bus.radius * half;
      ctx.lineWidth = bus.width;
      for (let s = 0; s < steps; s += 1) {
        const u0 = s / steps;
        const u1 = (s + 1) / steps;
        const mid = (u0 + u1) / 2;
        // Eases to zero at both ends so connections dissolve into the dark.
        const env = Math.pow(Math.sin(Math.PI * mid), 1.25);
        const drift = 0.76 + 0.24 * Math.sin(t * (0.5 + speed * 0.25) * bus.dir + mid * 6 + bus.phase);
        const alpha = bus.alpha * env * drift * breathe;
        if (alpha < 0.008) continue;
        const a0 = bus.start + bus.dir * u0 * bus.sweep;
        const a1 = bus.start + bus.dir * u1 * bus.sweep;
        ctx.strokeStyle = rgba(s % 5 === 0 ? ice : accent, Math.min(1, alpha));
        ctx.beginPath();
        ctx.arc(0, 0, r, a0, a1, bus.dir < 0);
        ctx.stroke();
      }
      // Connection pads at both ends of the bus.
      for (const end of [0, 1]) {
        const a = bus.start + bus.dir * end * bus.sweep;
        const x = Math.cos(a) * r;
        const y = Math.sin(a) * r;
        ctx.fillStyle = rgba(accent, 0.34 * breathe);
        ctx.beginPath();
        ctx.arc(x, y, 1.5, 0, TAU);
        ctx.fill();
      }
    }
  }

  function drawTraces(half, t, speed) {
    for (const trace of TRACES) {
      const breathe = 0.82 + 0.18 * Math.sin(t * 0.55 + trace.phase);
      const { pts } = trace;
      const first = pts[0];
      const lastPt = pts[pts.length - 1];
      // Fade from outer terminal to the centre: bright outside, gone inside.
      const grad = ctx.createLinearGradient(lastPt.x * half, lastPt.y * half, first.x * half, first.y * half);
      const a = trace.alpha * breathe;
      grad.addColorStop(0, rgba(ice, Math.min(1, a)));
      grad.addColorStop(0.24, rgba(accent, a * 0.74));
      grad.addColorStop(0.56, rgba(accent, a * 0.3));
      grad.addColorStop(0.82, rgba(accent, a * 0.08));
      grad.addColorStop(1, rgba(accent, 0));

      ctx.strokeStyle = grad;
      ctx.lineWidth = trace.width;
      ctx.lineJoin = 'round';
      ctx.lineCap = 'round';
      ctx.beginPath();
      ctx.moveTo(first.x * half, first.y * half);
      for (let i = 1; i < pts.length; i += 1) ctx.lineTo(pts[i].x * half, pts[i].y * half);
      ctx.stroke();

      // Outer terminal: a glowing pad with a thin ring.
      const ox = lastPt.x * half;
      const oy = lastPt.y * half;
      ctx.save();
      ctx.shadowColor = rgba(accent, 0.75);
      ctx.shadowBlur = 7;
      ctx.fillStyle = rgba(ice, Math.min(1, 0.62 + 0.3 * breathe));
      ctx.beginPath();
      ctx.arc(ox, oy, trace.term, 0, TAU);
      ctx.fill();
      ctx.restore();
      ctx.strokeStyle = rgba(accent, 0.5 * breathe);
      ctx.lineWidth = 0.7;
      ctx.beginPath();
      ctx.arc(ox, oy, trace.term + 2.6, 0, TAU);
      ctx.stroke();

      // Junction vias where a trace bends.
      for (let i = 1; i < trace.marks.length; i += 1) {
        const m = trace.marks[i];
        const fade = Math.max(0.1, 1 - m.d / trace.len);
        const s = 2.2;
        ctx.save();
        ctx.translate(m.x * half, m.y * half);
        ctx.rotate(Math.PI / 4);
        ctx.fillStyle = rgba(accent, 0.72 * fade * breathe);
        ctx.fillRect(-s / 2, -s / 2, s, s);
        ctx.restore();
      }
    }
  }

  function drawPackets(half, t, speed) {
    const tailAlpha = [0.7, 0.42, 0.22, 0.1, 0.03];
    for (const p of PACKETS) {
      const u = (((p.phase + t * p.speed * (0.55 + speed * 0.5)) % 1) + 1) % 1;
      // Envelope fades the packet in on arrival and out as it leaves.
      const env = Math.min(1, Math.sin(Math.PI * u) * 1.7);
      if (env < 0.04) continue;
      const trace = p.trace;
      const leadDist = (p.dir > 0 ? u : 1 - u) * trace.len;
      const direction = p.dir > 0 ? 1 : -1;
      const trail = trace.len * p.length;

      // Trailing tail, dimmest at the end, drawn as tapering segments.
      let prev = at(trace, leadDist);
      for (let k = 1; k <= tailAlpha.length; k += 1) {
        const d = leadDist - direction * trail * (k / tailAlpha.length);
        if (d < 0 || d > trace.len) break;
        const cur = at(trace, d);
        ctx.strokeStyle = rgba(accent, tailAlpha[k - 1] * env);
        ctx.lineWidth = p.width * (1 - (k - 1) / (tailAlpha.length + 1.2));
        ctx.lineCap = 'round';
        ctx.beginPath();
        ctx.moveTo(prev.x * half, prev.y * half);
        ctx.lineTo(cur.x * half, cur.y * half);
        ctx.stroke();
        prev = cur;
      }

      // Bright head.
      ctx.save();
      ctx.shadowColor = rgba(accent, 0.9 * env);
      ctx.shadowBlur = 8;
      ctx.fillStyle = rgba(ice, Math.min(1, 0.92 * env));
      ctx.beginPath();
      ctx.arc(prev.x * half, prev.y * half, p.width * 0.92, 0, TAU);
      ctx.fill();
      ctx.restore();
    }
  }

  function draw(t) {
    if (!size) resize();
    if (!size || size < 4) return;
    const half = size / 2;
    const speed = reduceMotion.matches ? 0 : SPEED[mode] ?? 1;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, size, size);
    ctx.save();
    ctx.translate(half, half);
    ctx.globalCompositeOperation = 'lighter';
    drawBuses(half, t, speed);
    drawTraces(half, t, speed);
    drawPackets(half, t, speed);
    ctx.restore();
    ctx.globalCompositeOperation = 'source-over';
  }

  /* ───────────────────────── loop ───────────────────────── */

  function tick(now) {
    raf = 0;
    if (document.hidden) return;
    const dt = Math.min(0.05, Math.max(0, (now - last) / 1000));
    last = now;
    const speed = SPEED[mode] ?? 1;
    if (!reduceMotion.matches && speed > 0) {
      time += dt * (0.4 + speed * 0.62);
      draw(time);
      raf = window.requestAnimationFrame(tick);
    } else {
      draw(time);
    }
  }

  function kick() {
    if (document.hidden || raf) return;
    refreshColors();
    if (reduceMotion.matches || (SPEED[mode] ?? 1) === 0) {
      draw(time);
      return;
    }
    last = performance.now();
    raf = window.requestAnimationFrame(tick);
  }

  refreshColors();
  resize();
  draw(0);
  if (typeof ResizeObserver === 'function') {
    const ro = new ResizeObserver(() => { resize(); draw(time); });
    ro.observe(orb);
  }
  window.addEventListener('resize', () => { resize(); draw(time); });
  new MutationObserver(() => { refreshColors(); kick(); }).observe(shell, { attributes: true, attributeFilter: ['data-mode'] });
  document.addEventListener('visibilitychange', kick);
  reduceMotion.addEventListener?.('change', kick);
  // Safety net in case a frame was dropped while the tab was hidden.
  window.setInterval(() => { if (!document.hidden && mode !== 'halted') kick(); }, 4800);
  kick();
})();

/* ==========================================================================
   KRATOS · wires.js — deep-space field and data conduits
   The only thing behind the glass, so it carries the structure the liquid
   glass refracts: star dust, a perspective lattice, orbit rings around the
   reactor and Bézier conduits from every panel into the core with packets of
   light travelling along them. Static layers are rendered once per layout;
   only the packets animate (30 fps, 60 at ULTRA, 10 with reduced motion).
   ========================================================================== */

(() => {
  'use strict';

  const K = window.KRATOS;
  const canvas = document.getElementById('bgCanvas');
  if (!K || !canvas) return;
  const { bus, loop, Spring, state, quality, motion, util } = K;
  const { clamp, rand } = util;
  const g = canvas.getContext('2d');
  if (!g) return;

  // The --mode-* colours of styles.css as rgb triplets. Keep both in sync.
  const PALETTE = {
    idle: [94, 232, 255],
    listening: [109, 255, 210],
    thinking: [157, 148, 255],
    executing: [255, 191, 94],
    speaking: [124, 196, 255],
    halted: [255, 84, 107],
  };
  const RATE = { idle: 0.7, listening: 1.2, thinking: 2.6, executing: 4.2, speaking: 1.6, halted: 0 };
  const accent = PALETTE.idle.map((v) => new Spring(v, { stiffness: 60, damping: 14 }));
  const flow = new Spring(1, { stiffness: 30, damping: 12 });

  const view = { w: 0, h: 0, dpr: 1, cx: 0, cy: 0, r: 200 };
  const staticLayer = document.createElement('canvas');
  const sg = staticLayer.getContext('2d');
  let conduits = [];
  const packets = [];
  let spawnAcc = 0;
  let sprite = null;
  let spriteKey = '';

  /* ───────────────────────── layout ───────────────────────── */

  const rectOf = (id) => {
    const el = document.getElementById(id);
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return r.width && r.height ? r : null;
  };

  function cubic(p0, p1, p2, p3, t) {
    const u = 1 - t;
    return [
      u * u * u * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t * t * t * p3[0],
      u * u * u * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t * t * t * p3[1],
    ];
  }

  function conduit(from, toward, kind) {
    const angle = Math.atan2(from[1] - view.cy, from[0] - view.cx);
    const end = [view.cx + Math.cos(angle) * view.r * 1.02, view.cy + Math.sin(angle) * view.r * 1.02];
    const dx = end[0] - from[0];
    const dy = end[1] - from[1];
    const c1 = toward === 'h' ? [from[0] + dx * 0.55, from[1]] : [from[0], from[1] + dy * 0.55];
    const c2 = toward === 'h' ? [end[0] - dx * 0.35, end[1] - dy * 0.1] : [end[0] - dx * 0.1, end[1] - dy * 0.35];
    const samples = [];
    for (let i = 0; i <= 48; i += 1) samples.push(cubic(from, c1, c2, end, i / 48));
    return { from, c1, c2, end, samples, kind };
  }

  function layout() {
    const dprCap = [1, 1, 1.5, 2][quality.tier] || 1;
    view.dpr = Math.min(window.devicePixelRatio || 1, dprCap);
    view.w = window.innerWidth;
    view.h = window.innerHeight;
    canvas.width = Math.round(view.w * view.dpr);
    canvas.height = Math.round(view.h * view.dpr);
    staticLayer.width = canvas.width;
    staticLayer.height = canvas.height;

    const reactor = rectOf('reactor');
    view.cx = reactor ? reactor.left + reactor.width / 2 : view.w / 2;
    view.cy = reactor ? reactor.top + reactor.height / 2 : view.h * 0.45;
    view.r = reactor ? Math.min(reactor.width, reactor.height) * 0.46 : Math.min(view.w, view.h) * 0.22;

    conduits = [];
    for (const id of ['memoryPanel', 'telemetryPanel', 'contextPanel']) {
      const r = rectOf(id);
      if (r) conduits.push(conduit([r.right, r.top + r.height * 0.5], 'h', 'left'));
    }
    for (const id of ['feedPanel', 'timersPanel']) {
      const r = rectOf(id);
      if (r) conduits.push(conduit([r.left, r.top + r.height * 0.42], 'h', id === 'feedPanel' ? 'feed' : 'right'));
    }
    const deck = rectOf('commandForm');
    if (deck) conduits.push(conduit([deck.left + deck.width * 0.5, deck.top], 'v', 'deck'));
    const top = rectOf('chromeTop');
    if (top) conduits.push(conduit([top.left + top.width * 0.5, top.bottom], 'v', 'top'));
    drawStatic();
  }

  /* ───────────────────────── static layer ───────────────────────── */

  function drawStatic() {
    const { w, h, dpr, cx, cy, r } = view;
    sg.setTransform(dpr, 0, 0, dpr, 0, 0);
    sg.clearRect(0, 0, w, h);

    // Star dust: deterministic per size so resizes don't reshuffle the sky.
    let seed = 1337;
    const rnd = () => {
      seed = (seed * 16807) % 2147483647;
      return seed / 2147483647;
    };
    const stars = Math.round((w * h) / (quality.tier >= 2 ? 5200 : 9000));
    for (let i = 0; i < stars; i += 1) {
      const x = rnd() * w;
      const y = rnd() * h;
      const a = 0.08 + rnd() * rnd() * 0.6;
      const s = 0.35 + rnd() * 0.9;
      sg.fillStyle = `rgba(${rnd() > 0.85 ? '255,236,210' : '200,236,255'},${a.toFixed(3)})`;
      sg.fillRect(x, y, s, s);
    }

    // Perspective lattice below the horizon.
    const horizon = cy + r * 0.15;
    sg.lineWidth = 1;
    for (let i = 1; i <= 14; i += 1) {
      const z = i / 14;
      const y = horizon + (h - horizon) * z * z;
      sg.strokeStyle = `rgba(120,205,255,${(0.012 + z * 0.05).toFixed(3)})`;
      sg.beginPath();
      sg.moveTo(0, y);
      sg.lineTo(w, y);
      sg.stroke();
    }
    for (let i = -18; i <= 18; i += 1) {
      const x = cx + i * (w / 18);
      sg.strokeStyle = `rgba(120,205,255,${(0.05 - Math.abs(i) * 0.0022).toFixed(3)})`;
      sg.beginPath();
      sg.moveTo(cx + i * 6, horizon);
      sg.lineTo(x, h);
      sg.stroke();
    }

    // Orbit rings and bearing ticks around the reactor (behind the WebGL core).
    sg.save();
    sg.translate(cx, cy);
    [1.18, 1.42, 1.86].forEach((k, i) => {
      sg.setLineDash(i === 1 ? [2, 7] : []);
      sg.strokeStyle = `rgba(140,220,255,${(0.07 - i * 0.018).toFixed(3)})`;
      sg.beginPath();
      sg.arc(0, 0, r * k, 0, Math.PI * 2);
      sg.stroke();
    });
    sg.setLineDash([]);
    for (let d = 0; d < 360; d += 5) {
      const a = (d * Math.PI) / 180;
      const len = d % 30 === 0 ? 10 : 4;
      sg.strokeStyle = `rgba(160,230,255,${d % 30 === 0 ? 0.16 : 0.07})`;
      sg.beginPath();
      sg.moveTo(Math.cos(a) * r * 1.42, Math.sin(a) * r * 1.42);
      sg.lineTo(Math.cos(a) * (r * 1.42 + len), Math.sin(a) * (r * 1.42 + len));
      sg.stroke();
    }
    sg.restore();

    // Conduit beds: a wide soft channel and a hairline core.
    for (const c of conduits) {
      for (const [width, alpha] of [[5, 0.025], [1, 0.11]]) {
        sg.lineWidth = width;
        sg.strokeStyle = `rgba(150,222,255,${alpha})`;
        sg.beginPath();
        sg.moveTo(c.from[0], c.from[1]);
        sg.bezierCurveTo(c.c1[0], c.c1[1], c.c2[0], c.c2[1], c.end[0], c.end[1]);
        sg.stroke();
      }
      sg.fillStyle = 'rgba(190,240,255,0.5)';
      sg.beginPath();
      sg.arc(c.from[0], c.from[1], 1.8, 0, Math.PI * 2);
      sg.fill();
    }
  }

  /* ───────────────────────── packets ───────────────────────── */

  function glowSprite(rgb) {
    const key = rgb.map((v) => Math.round(v / 8)).join(',');
    if (key === spriteKey && sprite) return sprite;
    spriteKey = key;
    sprite = document.createElement('canvas');
    sprite.width = 32;
    sprite.height = 32;
    const sgc = sprite.getContext('2d');
    const grad = sgc.createRadialGradient(16, 16, 0, 16, 16, 16);
    grad.addColorStop(0, 'rgba(255,255,255,1)');
    grad.addColorStop(0.18, `rgba(${rgb.join(',')},0.95)`);
    grad.addColorStop(0.5, `rgba(${rgb.join(',')},0.25)`);
    grad.addColorStop(1, `rgba(${rgb.join(',')},0)`);
    sgc.fillStyle = grad;
    sgc.fillRect(0, 0, 32, 32);
    return sprite;
  }

  function spawn(kind, outward) {
    if (!conduits.length || packets.length > (quality.tier >= 2 ? 48 : 24)) return;
    const pool = kind ? conduits.filter((c) => c.kind === kind) : conduits;
    const c = pool.length ? pool[Math.floor(Math.random() * pool.length)] : conduits[0];
    packets.push({ c, t: 0, speed: rand(0.32, 0.6), size: rand(0.7, 1.25), outward: !!outward });
  }

  function pointAt(c, t) {
    const f = clamp(t, 0, 1) * 48;
    const i = Math.min(47, Math.floor(f));
    const k = f - i;
    const a = c.samples[i];
    const b = c.samples[i + 1];
    return [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
  }

  function frame(dt) {
    const target = PALETTE[state.mode] || PALETTE.idle;
    accent.forEach((s, i) => s.set(target[i]).step(dt));
    flow.set(state.mode === 'halted' ? 0 : 1).step(dt);
    const rgb = accent.map((s) => Math.round(clamp(s.value, 0, 255)));

    if (!motion.reduced) {
      spawnAcc += dt * (RATE[state.mode] ?? 0.7);
      while (spawnAcc >= 1) {
        spawnAcc -= 1;
        spawn(null, state.mode === 'executing' && Math.random() < 0.4);
      }
    }

    const { dpr, w, h } = view;
    g.setTransform(1, 0, 0, 1, 0, 0);
    g.clearRect(0, 0, canvas.width, canvas.height);
    g.drawImage(staticLayer, 0, 0);
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    if (!w || !h) return;

    const glow = glowSprite(rgb);
    g.globalCompositeOperation = 'lighter';
    for (let i = packets.length - 1; i >= 0; i -= 1) {
      const p = packets[i];
      p.t += dt * p.speed * flow.value * (motion.reduced ? 0.3 : 1);
      if (p.t >= 1) {
        packets.splice(i, 1);
        continue;
      }
      const t = p.outward ? 1 - p.t : p.t;
      const head = pointAt(p.c, t);
      const tail = pointAt(p.c, p.outward ? t + 0.09 : t - 0.09);
      const fade = Math.sin(Math.PI * p.t);
      const grad = g.createLinearGradient(tail[0], tail[1], head[0], head[1]);
      grad.addColorStop(0, `rgba(${rgb.join(',')},0)`);
      grad.addColorStop(1, `rgba(${rgb.join(',')},${(0.55 * fade).toFixed(3)})`);
      g.strokeStyle = grad;
      g.lineWidth = 1.6 * p.size;
      g.beginPath();
      g.moveTo(tail[0], tail[1]);
      g.lineTo(head[0], head[1]);
      g.stroke();
      const s = 14 * p.size;
      g.globalAlpha = 0.35 + 0.65 * fade;
      g.drawImage(glow, head[0] - s / 2, head[1] - s / 2, s, s);
      g.globalAlpha = 1;
    }
    g.globalCompositeOperation = 'source-over';
  }

  /* ───────────────────────── wiring ───────────────────────── */

  let resizeTimer = 0;
  const relayout = () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(layout, 160);
  };
  window.addEventListener('resize', relayout, { passive: true });
  bus.on('quality', relayout);
  bus.on('boot:done', () => setTimeout(layout, 950));
  if (typeof ResizeObserver === 'function') {
    const ro = new ResizeObserver(relayout);
    ['stage', 'feedPanel', 'telemetryPanel', 'deck'].forEach((id) => {
      const el = document.getElementById(id);
      if (el) ro.observe(el);
    });
  }

  bus.on('exec', () => {
    for (let i = 0; i < 3; i += 1) spawn(null, false);
    spawn('feed', true);
  });
  bus.on('feed', (e) => {
    if (e.entry.kind === 'result') spawn('feed', true);
    if (e.entry.kind === 'safety' || e.entry.kind === 'error') spawn('deck', true);
  });
  bus.on('caption', (e) => {
    if (e.who === 'user' && e.text) spawn('deck', false);
  });

  layout();
  let stop = null;
  function start() {
    if (stop) stop();
    stop = loop.add(frame, { name: 'wires', fps: motion.reduced ? 10 : quality.tier === 3 ? 60 : 30 });
  }
  start();
  bus.on('quality', start);
  if (motion.query && typeof motion.query.addEventListener === 'function') motion.query.addEventListener('change', start);
})();

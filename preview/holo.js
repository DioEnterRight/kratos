/* ==========================================================================
   KRATOS · holo.js — layered center instrument
   Adds a curved radial capability ring, a light canvas hologram, a tri-wing
   emblem and side telemetry to #ringAssembly. Runs after app.js; never edits
   existing state or handlers. All additions are decorative.
   ========================================================================== */

(() => {
  'use strict';

  const shell = document.getElementById('appShell');
  const assembly = document.getElementById('ringAssembly');
  const rings = document.getElementById('coreRings');
  if (!shell || !assembly || !rings) return;

  const NS = 'http://www.w3.org/2000/svg';
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const SECTORS = [
    ['OBSERVE', 'vision'],
    ['MOTOR', 'input'],
    ['RECALL', 'memory'],
    ['SENTRY', 'perimeter'],
    ['VOICE', 'audio'],
    ['CODE', 'builder'],
    ['FOCUS', 'workspace'],
    ['OVERDRIVE', 'chronos'],
  ];

  /* ───────────────────────── radial menu ring ───────────────────────── */

  const radial = document.createElementNS(NS, 'g');
  radial.setAttribute('class', 'hx-radial');
  radial.setAttribute('aria-hidden', 'true');
  rings.appendChild(radial);

  const segments = [];
  const R_IN = 323;
  const R_OUT = 373;
  const R_LABEL = 352;
  const spanDeg = 360 / SECTORS.length;
  const gapDeg = 2.6;

  const pt = (deg, r) => {
    const a = ((deg - 90) * Math.PI) / 180;
    return [500 + Math.cos(a) * r, 500 + Math.sin(a) * r];
  };
  const fmt = (n) => n.toFixed(2);

  function arcPath(fromDeg, toDeg, r) {
    const [sx, sy] = pt(fromDeg, r);
    const [ex, ey] = pt(toDeg, r);
    const large = toDeg - fromDeg > 180 ? 1 : 0;
    return `M ${fmt(sx)} ${fmt(sy)} A ${r} ${r} 0 ${large} 1 ${fmt(ex)} ${fmt(ey)}`;
  }

  SECTORS.forEach(([label], i) => {
    const mid = i * spanDeg;
    const from = mid - spanDeg / 2 + gapDeg / 2;
    const to = mid + spanDeg / 2 - gapDeg / 2;
    const bottom = mid > 90 && mid < 270;

    const group = document.createElementNS(NS, 'g');
    group.setAttribute('class', 'hx-seg');

    // Glass shard: outer arc, short end caps, inner arc (counter-clockwise).
    const band = document.createElementNS(NS, 'path');
    const [toInX, toInY] = pt(to, R_IN);
    band.setAttribute(
      'd',
      `${arcPath(from, to, R_OUT)} L ${fmt(toInX)} ${fmt(toInY)} A ${R_IN} ${R_IN} 0 0 0 ${fmt(pt(from, R_IN)[0])} ${fmt(pt(from, R_IN)[1])} Z`,
    );
    band.setAttribute('class', 'hx-seg-band');
    group.appendChild(band);

    // Bright inner edge for the refraction feel.
    const edge = document.createElementNS(NS, 'path');
    edge.setAttribute('d', arcPath(from + 0.6, to - 0.6, R_IN + 1.2));
    edge.setAttribute('class', 'hx-seg-edge');
    group.appendChild(edge);

    // Label path, reversed in the lower half so text stays upright.
    const textPathId = `hx-arc-${i}`;
    const textPath = document.createElementNS(NS, 'path');
    textPath.setAttribute('id', textPathId);
    textPath.setAttribute('d', bottom ? arcPath(to - 3.4, from + 3.4, R_LABEL) : arcPath(from + 3.4, to - 3.4, R_LABEL));
    group.appendChild(textPath);

    const text = document.createElementNS(NS, 'text');
    text.setAttribute('class', 'hx-seg-label');
    const tp = document.createElementNS(NS, 'textPath');
    tp.setAttribute('href', `#${textPathId}`);
    tp.setAttribute('startOffset', '50%');
    tp.setAttribute('text-anchor', 'middle');
    tp.textContent = label;
    text.appendChild(tp);
    group.appendChild(text);

    // Index tick just outside the band.
    const [ix, iy] = pt(mid, R_OUT + 7);
    const tick = document.createElementNS(NS, 'circle');
    tick.setAttribute('cx', fmt(ix));
    tick.setAttribute('cy', fmt(iy));
    tick.setAttribute('r', '2.2');
    tick.setAttribute('class', 'hx-seg-pip');
    group.appendChild(tick);

    radial.appendChild(group);
    segments.push(group);
  });

  let activeSeg = -1;
  function highlightSegment(index) {
    if (activeSeg === index) return;
    segments.forEach((seg, i) => seg.classList.toggle('is-live', i === index));
    activeSeg = index;
  }
  highlightSegment(0);

  /* ───────────────────────── tri-wing emblem ───────────────────────── */

  const emblem = document.createElementNS(NS, 'svg');
  emblem.setAttribute('class', 'hx-emblem');
  emblem.setAttribute('viewBox', '0 0 100 100');
  emblem.setAttribute('aria-hidden', 'true');
  emblem.innerHTML = `
    <defs>
      <radialGradient id="hxWingFill" cx="50%" cy="50%" r="50%">
        <stop offset="0%" stop-color="currentColor" stop-opacity=".34"></stop>
        <stop offset="62%" stop-color="currentColor" stop-opacity=".1"></stop>
        <stop offset="100%" stop-color="currentColor" stop-opacity="0"></stop>
      </radialGradient>
    </defs>
    <g class="hx-wing hx-wing-a">
      <path d="M50 4 L92 78 L74 84 L50 44 Z" fill="url(#hxWingFill)" stroke="currentColor" stroke-width=".55"></path>
    </g>
    <g class="hx-wing hx-wing-b">
      <path d="M50 4 L92 78 L74 84 L50 44 Z" fill="url(#hxWingFill)" stroke="currentColor" stroke-width=".55" transform="rotate(120 50 50)"></path>
    </g>
    <g class="hx-wing hx-wing-c">
      <path d="M50 4 L92 78 L74 84 L50 44 Z" fill="url(#hxWingFill)" stroke="currentColor" stroke-width=".55" transform="rotate(240 50 50)"></path>
    </g>
    <path d="M50 25 L70 61 L30 61 Z" fill="none" stroke="currentColor" stroke-width=".45" stroke-dasharray="1.8 1.6" opacity=".6"></path>
  `;
  assembly.insertBefore(emblem, rings);

  /* ───────────────────────── canvas hologram ───────────────────────── */

  const canvas = document.createElement('canvas');
  canvas.className = 'hx-holo';
  canvas.setAttribute('aria-hidden', 'true');
  rings.insertAdjacentElement('afterend', canvas);

  const ctx = canvas.getContext('2d');
  let cw = 0;
  let ch = 0;
  let dpr = 1;
  const SPIN = { idle: 1, listening: 1.9, thinking: 2.7, executing: 3.6, halted: 0 };

  // Deterministic dust field drifting around the core.
  const dust = [];
  {
    let seed = 1337;
    const rand = () => {
      seed = (seed * 16807) % 2147483647;
      return seed / 2147483647;
    };
    for (let i = 0; i < 54; i += 1) {
      dust.push({ angle: rand() * Math.PI * 2, radius: 0.3 + rand() * 0.16, speed: (rand() - 0.5) * 0.11, size: 0.5 + rand() * 1.3, alpha: 0.15 + rand() * 0.5 });
    }
  }

  let accent = '#5fe7ff';
  let mode = 'idle';
  let raf = 0;
  let time = 0;
  let last = 0;

  function refreshColors() {
    const style = getComputedStyle(shell);
    accent = style.getPropertyValue('--accent').trim() || '#5fe7ff';
    mode = shell.dataset.mode || 'idle';
  }

  function resize() {
    if (!ctx) return;
    const rect = assembly.getBoundingClientRect();
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    cw = Math.max(1, Math.round(rect.width * dpr));
    ch = Math.max(1, Math.round(rect.height * dpr));
    if (canvas.width !== cw || canvas.height !== ch) {
      canvas.width = cw;
      canvas.height = ch;
    }
  }

  function withAlpha(hex, alpha) {
    const m = /^#([0-9a-f]{6})$/i.exec(hex);
    if (!m) return `rgba(95,231,255,${alpha})`;
    const n = parseInt(m[1], 16);
    return `rgba(${(n >> 16) & 255},${(n >> 8) & 255},${n & 255},${alpha})`;
  }

  function drawHolo(t) {
    if (!ctx || cw < 2) return;
    const w = cw;
    const h = ch;
    const cx = w / 2;
    const cy = h / 2;
    const unit = Math.min(w, h);
    const motion = reduceMotion.matches ? 0 : 1;
    const spin = SPIN[mode] ?? 1;
    ctx.clearRect(0, 0, w, h);

    // Fine polar grid, clipped to a ring slightly inside the SVG's outer band.
    ctx.save();
    ctx.translate(cx, cy);
    ctx.strokeStyle = withAlpha(accent, 0.15);
    ctx.lineWidth = dpr * 0.7;
    for (let i = 0; i < 12; i += 1) {
      const a = (i * Math.PI) / 6 + t * 0.018 * (0.4 + spin * 0.4);
      ctx.beginPath();
      ctx.moveTo(Math.cos(a) * unit * 0.17, Math.sin(a) * unit * 0.17);
      ctx.lineTo(Math.cos(a) * unit * 0.43, Math.sin(a) * unit * 0.43);
      ctx.stroke();
    }
    for (const [radius, alpha, dash] of [[0.447, 0.34, [3, 7]], [0.462, 0.2, [1, 8]], [0.412, 0.26, [20, 9]], [0.388, 0.2, [6, 11]]]) {
      ctx.beginPath();
      ctx.setLineDash(dash.map((v) => v * dpr));
      ctx.lineDashOffset = -t * 5 * spin * dpr;
      ctx.strokeStyle = withAlpha(accent, alpha);
      ctx.arc(0, 0, unit * radius, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.setLineDash([]);

    // Three orbiting arcs with bright leading beads.
    for (let i = 0; i < 3; i += 1) {
      const radius = unit * (0.43 - i * 0.022);
      const dir = i % 2 === 0 ? 1 : -1;
      const angle = t * (0.32 + i * 0.17) * spin * dir + i * 2.1;
      const sweep = 0.52 + i * 0.24;
      ctx.beginPath();
      ctx.strokeStyle = withAlpha(accent, 0.62 - i * 0.1);
      ctx.lineWidth = dpr * (1.3 - i * 0.2);
      ctx.lineCap = 'round';
      ctx.arc(0, 0, radius, angle, angle + sweep);
      ctx.stroke();
      ctx.beginPath();
      ctx.fillStyle = withAlpha('#ffffff', 0.86);
      ctx.arc(Math.cos(angle) * radius, Math.sin(angle) * radius, dpr * (2.1 - i * 0.35), 0, Math.PI * 2);
      ctx.fill();
      // Faint trailing echo behind the bead.
      ctx.beginPath();
      ctx.strokeStyle = withAlpha(accent, 0.24);
      ctx.lineWidth = dpr * 0.9;
      ctx.arc(0, 0, radius, angle - sweep * 0.25, angle);
      ctx.stroke();
    }

    // Drifting holographic dust.
    for (const p of dust) {
      const a = p.angle + t * p.speed * (0.35 + spin * 0.35) * motion;
      const rr = unit * (p.radius + 0.014 * Math.sin(t * 0.4 + p.angle * 3));
      const x = Math.cos(a) * rr;
      const y = Math.sin(a) * rr;
      ctx.globalAlpha = p.alpha * (0.45 + spin * 0.25);
      ctx.fillStyle = accent;
      ctx.beginPath();
      ctx.arc(x, y, p.size * dpr * 0.62, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;

    // Scanning wedge only while Kratos is working.
    if ((mode === 'thinking' || mode === 'executing') && motion) {
      const a = t * (mode === 'thinking' ? 1.5 : 2.5);
      const r0 = unit * 0.2;
      const r1 = unit * 0.47;
      const grad = ctx.createRadialGradient(0, 0, r0, 0, 0, r1);
      grad.addColorStop(0, withAlpha(accent, 0));
      grad.addColorStop(0.7, withAlpha(accent, 0.07));
      grad.addColorStop(1, withAlpha(accent, 0.24));
      ctx.beginPath();
      ctx.moveTo(Math.cos(a) * r0, Math.sin(a) * r0);
      ctx.arc(0, 0, r1, a, a + 0.52);
      ctx.lineTo(Math.cos(a + 0.52) * r0, Math.sin(a + 0.52) * r0);
      ctx.arc(0, 0, r0, a + 0.52, a, true);
      ctx.closePath();
      ctx.fillStyle = grad;
      ctx.fill();
    }
    ctx.restore();
  }

  function tick(now) {
    raf = 0;
    if (document.hidden) return;
    const dt = Math.min(0.05, Math.max(0, (now - last) / 1000));
    last = now;
    const speed = reduceMotion.matches ? 0 : (SPIN[mode] ?? 1);
    time += dt * (0.35 + speed * 0.75);
    drawHolo(time);
    if (speed > 0) raf = window.requestAnimationFrame(tick);
  }

  function kick() {
    if (document.hidden || raf) return;
    if (reduceMotion.matches || (SPIN[mode] ?? 1) === 0) {
      drawHolo(time);
      return;
    }
    last = performance.now();
    raf = window.requestAnimationFrame(tick);
  }

  function refresh() {
    refreshColors();
    highlightSegment(mode === 'halted' ? -1 : activeSeg);
    kick();
  }

  if (ctx) {
    resize();
    refreshColors();
    drawHolo(0);
    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(() => { resize(); drawHolo(time); }) : null;
    ro?.observe(assembly);
    window.addEventListener('resize', () => { resize(); drawHolo(time); });
    new MutationObserver(refresh).observe(shell, { attributes: true, attributeFilter: ['data-mode'] });
    document.addEventListener('visibilitychange', kick);
    reduceMotion.addEventListener?.('change', kick);
    window.setInterval(() => { if (!document.hidden && mode !== 'halted') kick(); }, 5200);
    kick();
  }

  /* ───────────────────────── segment cycle ───────────────────────── */

  let cycleTimer = 0;
  function startCycle() {
    window.clearInterval(cycleTimer);
    if (reduceMotion.matches) return;
    cycleTimer = window.setInterval(() => {
      if (document.hidden || mode === 'halted') return;
      const next = (Math.max(0, activeSeg) + 1) % segments.length;
      highlightSegment(next);
    }, 3000);
  }
  startCycle();
  reduceMotion.addEventListener?.('change', startCycle);

  /* ───────────────────────── side telemetry clusters ───────────────────────── */

  // Four rows per side: left = [0..3], right = [4..7].
  const SIDE = {
    idle: [
      ['INPUT LOCK', 'IDLE / PRECISION'], ['POINTER', 'PARKED / 12 MS'], ['CEREBRO', 'GRAPH MOUNTED'], ['MCP LINK', 'STDIO / STANDBY'],
      ['SAFETY', 'BRAKE ARMED'], ['CAPTURE', '5.74 MS P50'], ['ENGINE', 'LOCAL / READY'], ['POWER PLAN', 'BALANCED'],
    ],
    listening: [
      ['INPUT LOCK', 'MIC / OPEN'], ['VOICE DSP', 'EXECUTIVE / ON'], ['STREAM', '16 KHZ PCM'], ['WAKE WORD', 'KRATOS'],
      ['SAFETY', 'BRAKE ARMED'], ['VAD', 'ONSET / LIVE'], ['ENGINE', 'STREAM / OPEN'], ['PLAYBACK', '24 KHZ PCM'],
    ],
    thinking: [
      ['INTENT', 'PARSED / ROUTED'], ['ENGINE', 'LOCAL / 42 T/S'], ['CONTEXT', 'CEREBRO / 8 HITS'], ['SAFETY', 'BRAKE ARMED'],
      ['TOOLS', '51 REGISTERED'], ['CAPTURE', 'FRAME / 01'], ['LATENCY', '18 MS / TURN'], ['PLAN', 'CANDIDATES / 02'],
    ],
    executing: [
      ['MOTOR', 'BÉZIER / 12 MS'], ['ACTION', 'STEP 02 / 04'], ['POINTER', 'LOCKED / SMOOTH'], ['SAFETY', 'BRAKE ARMED'],
      ['INPUT', 'SYNTHETIC / FENCED'], ['CAPTURE', 'HUD EXCLUDED'], ['VERIFY', 'POST-STEP / ON'], ['JOURNAL', 'UNDO / READY'],
    ],
    halted: [
      ['INPUT LOCK', 'HARD BRAKE'], ['POINTER', 'RELEASED / CLEAR'], ['STREAM', 'FENCED / STOP'], ['MCP LINK', 'WRITE / DENIED'],
      ['SAFETY', 'BRAKE LATCHED'], ['RESUME', 'MANUAL ONLY'], ['CAPTURE', 'PAUSED'], ['JOURNAL', 'PRESERVED'],
    ],
  };

  function sideCluster(side) {
    const box = document.createElement('div');
    box.className = `hx-side hx-side-${side}`;
    box.setAttribute('aria-hidden', 'true');
    box.innerHTML = `<span class="hx-side-title"><i></i>${side === 'left' ? 'TELEMETRY · A' : 'TELEMETRY · B'}</span>`;
    const list = document.createElement('dl');
    list.className = 'hx-side-list';
    for (let i = 0; i < 4; i += 1) {
      const row = document.createElement('div');
      const dt = document.createElement('dt');
      const dd = document.createElement('dd');
      row.append(dt, dd);
      list.appendChild(row);
    }
    box.appendChild(list);
    assembly.parentElement.appendChild(box);
    return box;
  }

  const stage = assembly.parentElement;
  if (stage && !stage.querySelector('.hx-side')) {
    const left = sideCluster('left');
    const right = sideCluster('right');

    const paint = () => {
      const rows = SIDE[mode] || SIDE.idle;
      [left, right].forEach((box, cluster) => {
        box.querySelectorAll('dt').forEach((dt, i) => {
          const pair = rows[i + cluster * 4] || ['', ''];
          dt.textContent = pair[0];
          dt.nextElementSibling.textContent = pair[1];
        });
      });
    };

    paint();
    new MutationObserver(paint).observe(shell, { attributes: true, attributeFilter: ['data-mode'] });
  }
})();

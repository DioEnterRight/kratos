/* ==========================================================================
   KRATOS · hud-chrome.js — perimeter frame and boot sequence
   Corner brackets with live readouts (build, state/epoch, frame time,
   pointer), edge rulers, a frame-time trace, the light sweep on every mode
   change and the boot overlay that hands off to the HUD (click or any key
   skips it). Purely decorative layers are aria-hidden in the markup.
   ========================================================================== */

(() => {
  'use strict';

  const K = window.KRATOS;
  if (!K) return;
  const { bus, loop, state, motion, quality, util } = K;
  const { $, clamp, pad2 } = util;
  const hud = $('hud');

  /* ───────────────────────── perimeter frame ───────────────────────── */

  const layer = $('chromeLayer');
  layer.innerHTML = '<div class="cc cc-tl"><span class="cc-read" id="ccBuild">KRATOS · MK-II · 0.2.0</span></div>'
    + '<div class="cc cc-tr"><span class="cc-read" id="ccState">STATE STANDBY · EPOCH 0</span></div>'
    + '<div class="cc cc-bl"><span class="cc-read" id="ccFrame">FRAME 16.7 ms</span></div>'
    + '<div class="cc cc-br"><span class="cc-read" id="ccPointer">X 0000 · Y 0000</span></div>'
    + '<div class="ruler ruler-top"></div><div class="ruler ruler-bottom"></div>'
    + '<canvas class="frame-trace" id="frameTrace"></canvas>'
    + '<div class="mode-sweep" id="sweepA"></div><div class="mode-sweep mode-sweep-b" id="sweepB"></div>';

  const ccState = $('ccState');
  const ccFrame = $('ccFrame');
  const ccPointer = $('ccPointer');
  const sweepA = $('sweepA');
  const sweepB = $('sweepB');
  const trace = $('frameTrace');
  const tg = trace.getContext('2d');
  const MODE_WORD = { idle: 'STANDBY', listening: 'LISTENING', thinking: 'THINKING', executing: 'EXECUTING', speaking: 'SPEAKING', halted: 'HALTED' };
  const pointer = { x: 0, y: 0, dirty: true };
  let lastState = '';
  let frameAcc = 0;

  window.addEventListener('pointermove', (e) => {
    pointer.x = e.clientX;
    pointer.y = e.clientY;
    pointer.dirty = true;
  }, { passive: true });

  function sweep() {
    if (motion.reduced) return;
    sweepA.classList.remove('is-running');
    sweepB.classList.remove('is-running');
    requestAnimationFrame(() => requestAnimationFrame(() => {
      sweepA.classList.add('is-running');
      sweepB.classList.add('is-running');
    }));
  }
  bus.on('mode', sweep);
  sweepA.addEventListener('animationend', () => sweepA.classList.remove('is-running'));
  sweepB.addEventListener('animationend', () => sweepB.classList.remove('is-running'));

  function drawTrace() {
    const w = trace.clientWidth;
    const h = trace.clientHeight;
    if (!w || !h) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    if (trace.width !== Math.round(w * dpr)) {
      trace.width = Math.round(w * dpr);
      trace.height = Math.round(h * dpr);
    }
    const { history, cursor } = loop.stats;
    const n = history.length;
    tg.setTransform(dpr, 0, 0, dpr, 0, 0);
    tg.clearRect(0, 0, w, h);
    // 16.7 ms budget line.
    const budgetY = h - (16.7 / 40) * h;
    tg.strokeStyle = 'rgba(160, 230, 255, 0.18)';
    tg.setLineDash([2, 3]);
    tg.beginPath();
    tg.moveTo(0, budgetY);
    tg.lineTo(w, budgetY);
    tg.stroke();
    tg.setLineDash([]);
    tg.beginPath();
    let worst = 0;
    for (let i = 0; i < n; i += 1) {
      const v = history[(cursor + i) % n] || 16.7;
      worst = Math.max(worst, v);
      const x = (i / (n - 1)) * w;
      const y = h - clamp(v / 40, 0, 1) * h;
      if (i === 0) tg.moveTo(x, y);
      else tg.lineTo(x, y);
    }
    tg.strokeStyle = worst > 25 ? 'rgba(255, 196, 92, 0.85)' : state.halted ? 'rgba(255, 84, 107, 0.85)' : 'rgba(94, 232, 255, 0.85)';
    tg.lineWidth = 1;
    tg.stroke();
  }

  loop.add((dt) => {
    const text = `STATE ${MODE_WORD[state.mode] || 'STANDBY'} · EPOCH ${state.epoch}`;
    if (text !== lastState) {
      ccState.textContent = text;
      lastState = text;
    }
    if (pointer.dirty) {
      pointer.dirty = false;
      ccPointer.textContent = `X ${String(Math.round(pointer.x)).padStart(4, '0')} · Y ${String(Math.round(pointer.y)).padStart(4, '0')} · Q${quality.tier}`;
    }
    frameAcc += dt;
    if (frameAcc > 0.25) {
      frameAcc = 0;
      ccFrame.textContent = `FRAME ${loop.stats.frameMs.toFixed(1)} ms · ${Math.round(loop.stats.fps)} FPS`;
    }
    drawTrace();
  }, { name: 'chrome', fps: 15 });

  /* ───────────────────────── boot sequence ───────────────────────── */

  const boot = $('bootOverlay');
  const lines = $('bootLines');
  const progress = $('bootProgress');
  const LINES = [
    ['KERNEL', 'kratos 0.2.0 · x86_64-pc-windows-msvc'],
    ['WGPU', 'DX12 adapter · liquid-glass compositor'],
    ['CEREBRO', `${state.memories.toLocaleString('en-US')} memories · FTS5 + 384-D vectors`],
    ['BRAIN', 'ollama → gemini-flash-latest → offline intents'],
    ['VOICE', 'gemini_live · Charon · J.A.R.V.I.S. DSP'],
    ['SAFETY', 'Esc Esc brake · 24 px takeover deadband'],
    ['REGISTRY', `${(K.capabilities || []).length} capabilities armed`],
  ];
  let done = false;
  const timers = [];

  function finish() {
    if (done) return;
    done = true;
    timers.forEach(clearTimeout);
    progress.style.transform = 'scaleX(1)';
    boot.classList.add('is-done');
    hud.classList.remove('is-entering');
    hud.classList.add('is-entered');
    setTimeout(() => {
      boot.hidden = true;
      bus.emit({ event: 'boot:done' });
    }, motion.reduced ? 0 : 380);
    window.removeEventListener('keydown', skip, true);
  }

  function skip(e) {
    if (e && e.type === 'keydown') {
      if (e.key === 'Tab' || e.key === 'Shift') return;
      e.stopPropagation(); // the skip key must not also reach the command bar or the Esc brake
    }
    finish();
  }

  hud.classList.add('is-entering');
  progress.style.transition = motion.reduced ? 'none' : 'transform 220ms cubic-bezier(0.2, 0.8, 0.2, 1)';
  boot.addEventListener('click', skip);
  window.addEventListener('keydown', skip, true);

  const stepMs = motion.reduced ? 0 : 230;
  LINES.forEach(([k, v], i) => {
    timers.push(setTimeout(() => {
      const li = document.createElement('li');
      li.innerHTML = `<span>${pad2(i + 1)} ${k}</span> ${util.esc(v)} <b>OK</b>`;
      lines.appendChild(li);
      progress.style.transform = `scaleX(${((i + 1) / LINES.length).toFixed(3)})`;
    }, 260 + i * stepMs));
  });
  timers.push(setTimeout(finish, motion.reduced ? 300 : 260 + LINES.length * stepMs + 520));
})();

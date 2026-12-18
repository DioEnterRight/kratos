/* ==========================================================================
   KRATOS · hud-chrome.js — perimeter instrument frame for the HUD preview
   Adds the thin corner brackets, edge rulers and coordinate readouts around
   the glass. Loaded after wires.js. Decorative only: it reads a few pieces of
   text that the preview already renders (mode, clock, capability count) and
   never writes into app.js state, so nothing here is a live measurement —
   the whole preview is simulated.
   ========================================================================== */

(() => {
  'use strict';

  const body = document.body;
  if (!body) return;

  const shell = document.getElementById('appShell');
  const reduceMotion = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : { matches: false };
  const coarse = window.matchMedia ? window.matchMedia('(pointer: coarse)') : { matches: false };

  /* ───────────────────────── build the layer ───────────────────────── */

  const layer = document.createElement('div');
  layer.className = 'chrome-layer';
  layer.setAttribute('aria-hidden', 'true');

  function make(tag, className, parent) {
    const el = document.createElement(tag);
    if (className) el.className = className;
    (parent || layer).appendChild(el);
    return el;
  }

  // Corner brackets. The top two carry live pointer coordinates; the bottom
  // two carry clock / capability readouts lifted from the HUD itself.
  const corners = {};
  for (const pos of ['tl', 'tr', 'bl', 'br']) {
    const corner = make('div', `chrome-corner ${pos}`);
    make('i', '', corner);
    corners[pos] = make('span', 'chrome-coord', corner);
  }
  corners.tl.textContent = 'X:----  Y:----';
  corners.tr.textContent = 'MODE: IDLE';
  corners.bl.textContent = '--:--:--';
  corners.br.textContent = '51 CAPS';

  // Edge rulers + a thin status strip between the lower brackets.
  make('div', 'chrome-rule top');
  make('div', 'chrome-rule left');
  const zone = make('div', 'chrome-zone');
  zone.textContent = 'PERIMETER · SECTOR 01';

  const strip = make('div', 'chrome-strip');
  const stripLeft = make('span', '', strip);
  const stripRight = make('span', '', strip);
  stripLeft.innerHTML = 'KRATOS <b>HUD PREVIEW</b> · SIMULATED TELEMETRY';
  stripRight.textContent = 'FRAME 0000 · POINTER STANDBY';

  body.appendChild(layer);

  /* ───────────────────────── readouts from the page ───────────────────────── */

  const modeNames = { idle: 'IDLE', listening: 'LISTENING', thinking: 'THINKING', executing: 'EXECUTING', halted: 'HALTED' };

  function currentMode() {
    const raw = (shell && shell.dataset && shell.dataset.mode) || 'idle';
    return modeNames[String(raw).toLowerCase()] || String(raw).toUpperCase();
  }

  function refreshMode() {
    corners.tr.textContent = `MODE: ${currentMode()}`;
  }

  // Clock: mirror `#clockTime` whenever app.js (or anything else) rewrites it.
  const clockEl = document.getElementById('clockTime');
  function refreshClock() {
    if (!clockEl) return;
    if (!clockEl.__kratosChromeBound) {
      clockEl.__kratosChromeBound = true;
      new MutationObserver(refreshClock).observe(clockEl, { childList: true, characterData: true, subtree: true });
    }
    const text = (clockEl.textContent || '').trim();
    if (text) corners.bl.textContent = `T ${text}`;
  }

  // Capability count: the sheet footer already renders "SHOWING 51 OF 51".
  const countEl = document.getElementById('capabilityCount');
  function refreshCount() {
    if (!countEl) return;
    if (!countEl.__kratosChromeBound) {
      countEl.__kratosChromeBound = true;
      new MutationObserver(refreshCount).observe(countEl, { childList: true, characterData: true, subtree: true });
    }
    const match = /(\d+)\s+OF\s+(\d+)/i.exec(countEl.textContent || '');
    if (match) corners.br.textContent = `${match[2]} CAPS`;
  }

  refreshMode();
  refreshClock();
  refreshCount();

  if (shell && typeof MutationObserver === 'function') {
    new MutationObserver(refreshMode).observe(shell, { attributes: true, attributeFilter: ['data-mode'] });
  }

  /* ───────────────────────── pointer coordinates ───────────────────────── */

  // Decorative, smoothed to one update per animation frame. Coarse pointers
  // (touch) keep the placeholder dashes.
  let pendingX = null;
  let pendingY = null;
  let raf = 0;
  let frameCount = 0;

  const coordText = (n) => String(Math.max(0, Math.round(n))).padStart(4, '0');

  function paintFrame() {
    raf = 0;
    if (pendingX === null) return;
    frameCount = (frameCount + 1) % 10000;
    corners.tl.textContent = `X:${coordText(pendingX)}  Y:${coordText(pendingY)}`;
    stripRight.textContent = `FRAME ${String(frameCount).padStart(4, '0')} · ${currentMode()}`;
  }

  function onPointerMove(event) {
    if (coarse.matches) return;
    pendingX = event.clientX;
    pendingY = event.clientY;
    if (!raf) {
      if (typeof window.requestAnimationFrame === 'function') raf = window.requestAnimationFrame(paintFrame);
      else paintFrame();
    }
  }

  function onPointerGone() {
    pendingX = null;
    pendingY = null;
    corners.tl.textContent = 'X:----  Y:----';
    stripRight.textContent = `FRAME ${String(frameCount).padStart(4, '0')} · POINTER STANDBY`;
  }

  window.addEventListener('pointermove', onPointerMove, { passive: true });
  window.addEventListener('pointerdown', onPointerMove, { passive: true });
  document.addEventListener('pointerleave', onPointerGone, { passive: true });
  window.addEventListener('blur', onPointerGone);

  if (coarse.matches) {
    corners.tl.textContent = 'X:----  Y:----';
  }

  // Keep the strip's frame counter coherent with the mode readout.
  let lastMode = currentMode();
  setInterval(() => {
    const now = currentMode();
    if (now !== lastMode) {
      lastMode = now;
      if (pendingX === null && stripRight.textContent) stripRight.textContent = `FRAME ${String(frameCount).padStart(4, '0')} · POINTER STANDBY`;
    }
  }, 1000);

  // Nothing depends on reduced motion here: coordinates only move when the
  // pointer moves, and the CSS pulse on the corner dots is disabled there.
  void reduceMotion;
})();

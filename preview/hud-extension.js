/* ==========================================================================
   KRATOS · hud-extension.js — overlays
   Destructive-action confirmation card (press-and-hold, TTL, trusted input
   only), toasts, the 53-capability matrix, the shortcuts sheet and the
   Bézier pointer motor behind the holographic ghost cursor. Talks to app.js
   only through window.KRATOS (bus events + small APIs).
   ========================================================================== */

(() => {
  'use strict';

  const K = window.KRATOS;
  if (!K) return;
  const { bus, loop, motion, util, state } = K;
  const { $, clamp, esc, iconHtml } = util;

  // After the next paint (so CSS transitions run), with a timer fallback for throttled tabs.
  const nextFrame = (fn) => {
    let ran = false;
    const run = () => {
      if (!ran) {
        ran = true;
        fn();
      }
    };
    requestAnimationFrame(() => requestAnimationFrame(run));
    setTimeout(run, 120);
  };

  /* ───────────────────────── modal helpers (open/close with transitions, focus) ───────────────────────── */

  const FOCUSABLE = 'button:not([disabled]):not([hidden]), input:not([disabled]), [href], [tabindex]:not([tabindex="-1"])';

  function makeSheet(sheet, scrim, onOpen) {
    let lastFocus = null;
    let closeTimer = 0;
    const api = {
      open: false,
      show() {
        if (api.open) return;
        api.open = true;
        clearTimeout(closeTimer);
        lastFocus = document.activeElement;
        sheet.hidden = false;
        if (scrim) scrim.hidden = false;
        nextFrame(() => {
          sheet.classList.add('is-open');
          if (scrim) scrim.classList.add('is-open');
        });
        if (onOpen) onOpen();
      },
      hide() {
        if (!api.open) return;
        api.open = false;
        sheet.classList.remove('is-open');
        if (scrim) scrim.classList.remove('is-open');
        closeTimer = setTimeout(() => {
          sheet.hidden = true;
          if (scrim) scrim.hidden = true;
        }, motion.reduced ? 0 : 420);
        if (lastFocus && typeof lastFocus.focus === 'function' && document.contains(lastFocus)) lastFocus.focus({ preventScroll: true });
      },
    };
    sheet.addEventListener('keydown', (e) => {
      if (e.key !== 'Tab' || !api.open) return;
      const items = [...sheet.querySelectorAll(FOCUSABLE)].filter((el) => el.offsetParent !== null);
      if (!items.length) return;
      const first = items[0];
      const last = items[items.length - 1];
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    });
    if (scrim) scrim.addEventListener('click', () => api.hide());
    return api;
  }

  /* ───────────────────────── toasts ───────────────────────── */

  const stack = $('toastStack');
  const TOAST_ICON = { info: 'i-info', success: 'i-check', warning: 'i-alert', critical: 'i-alert' };
  const TOAST_LABEL = { info: 'NOTICE', success: 'DONE', warning: 'WARNING', critical: 'CRITICAL' };

  function dismiss(el) {
    if (el.classList.contains('is-leaving')) return;
    el.classList.add('is-leaving');
    setTimeout(() => el.remove(), motion.reduced ? 0 : 340);
  }

  bus.on('toast', ({ text, level = 'info', title }) => {
    const el = document.createElement('div');
    el.className = 'toast is-new';
    el.dataset.level = level;
    el.setAttribute('role', level === 'critical' ? 'alert' : 'status');
    el.innerHTML = `<span class="toast-icon">${iconHtml(TOAST_ICON[level] || 'i-info')}</span>`
      + `<div class="toast-copy"><small>${esc(title || TOAST_LABEL[level] || 'NOTICE')}</small><p>${esc(text)}</p></div>`
      + `<button class="toast-x" type="button" aria-label="Dismiss notification">${iconHtml('i-close', 'icon icon-sm')}</button>`
      + '<i class="toast-life" aria-hidden="true"></i>';
    stack.prepend(el);
    util.enter(el);
    const toasts = stack.querySelectorAll('.toast:not(.is-leaving)');
    for (let i = 4; i < toasts.length; i += 1) dismiss(toasts[i]);
    el.querySelector('.toast-x').addEventListener('click', () => dismiss(el));
    const life = el.querySelector('.toast-life');
    const duration = level === 'critical' ? 7000 : 4600;
    if (typeof life.animate === 'function') {
      const anim = life.animate([{ transform: 'scaleX(1)' }, { transform: 'scaleX(0)' }], { duration, easing: 'linear', fill: 'forwards' });
      anim.onfinish = () => dismiss(el);
      el.addEventListener('pointerenter', () => anim.pause());
      el.addEventListener('pointerleave', () => anim.play());
      el.addEventListener('focusin', () => anim.pause());
      el.addEventListener('focusout', () => anim.play());
    } else {
      setTimeout(() => dismiss(el), duration);
    }
  });

  /* ───────────────────────── confirmation card ───────────────────────── */

  const card = $('confirmCard');
  const holdBtn = $('confirmHold');
  const holdLabel = $('confirmHoldLabel');
  const ttlText = $('confirmTtl');
  const ttlBar = $('confirmTtlBar');
  const confirm = { pending: null, opened: 0, hold: 0, holding: null, armed: false, stopTtl: null, stopHold: null, lastFocus: null, closeTimer: 0 };
  const HOLD_SECS = 1.0;

  function setHold(v) {
    confirm.hold = v;
    holdBtn.style.setProperty('--hold', (clamp(v, 0, 1) * 100).toFixed(2));
  }

  function resetHold() {
    confirm.holding = null;
    holdBtn.classList.remove('is-holding');
    if (confirm.stopHold) {
      confirm.stopHold();
      confirm.stopHold = null;
    }
    if (!confirm.armed) {
      // Spring back instead of snapping so a released hold reads as "not yet".
      const from = confirm.hold;
      const started = performance.now();
      const stop = loop.add(() => {
        const t = clamp((performance.now() - started) / 260, 0, 1);
        setHold(from * (1 - t) * (1 - t));
        if (t >= 1) stop();
      }, { name: 'hold-release' });
    }
  }

  function decide(approved, reason) {
    if (!confirm.pending) return;
    const id = confirm.pending.id;
    bus.emit({ event: 'confirm:decision', id, approved, reason });
  }

  function startHold(source, e) {
    if (!confirm.pending || confirm.armed || confirm.holding) return;
    if (e && !e.isTrusted) return; // synthetic input can never confirm
    if (state.halted) return;
    confirm.holding = source;
    holdBtn.classList.add('is-holding');
    holdLabel.textContent = 'HOLDING…';
    confirm.stopHold = loop.add((dt) => {
      setHold(confirm.hold + dt / HOLD_SECS);
      if (confirm.hold >= 1) {
        confirm.armed = true;
        holdBtn.classList.remove('is-holding');
        holdBtn.classList.add('is-armed');
        holdLabel.textContent = 'CONFIRMED';
        confirm.stopHold();
        confirm.stopHold = null;
        confirm.holding = null;
        // The approval belongs to the ticket that was held, not to one that replaced it meanwhile.
        const { id } = confirm.pending;
        setTimeout(() => {
          if (confirm.pending && confirm.pending.id === id) decide(true, 'confirmed locally · press-and-hold 1.0 s');
        }, 240);
      }
    }, { name: 'hold' });
  }

  function endHold(source) {
    if (confirm.holding && (!source || confirm.holding === source)) {
      if (!confirm.armed) holdLabel.textContent = 'HOLD TO CONFIRM';
      resetHold();
    }
  }

  function openConfirm(pending) {
    clearTimeout(confirm.closeTimer);
    endHold();
    // The card must not take the focus from under an open sheet.
    help.hide();
    caps.hide();
    confirm.pending = pending;
    confirm.opened = performance.now();
    confirm.armed = false;
    holdBtn.classList.remove('is-armed', 'is-holding');
    card.classList.remove('is-expiring');
    holdLabel.textContent = 'HOLD TO CONFIRM';
    setHold(0);
    $('confirmId').textContent = `ticket ${pending.id} · ${pending.capability}`;
    $('confirmSummary').textContent = pending.summary;
    $('confirmReason').textContent = pending.reason;
    if (!confirm.lastFocus || !card.contains(document.activeElement)) confirm.lastFocus = document.activeElement;
    card.hidden = false;
    nextFrame(() => card.classList.add('is-open'));
    holdBtn.focus({ preventScroll: true });
    if (confirm.stopTtl) confirm.stopTtl();
    const ttl = pending.ttl_secs || 30;
    confirm.stopTtl = loop.add(() => {
      const left = Math.max(0, ttl - (performance.now() - confirm.opened) / 1000);
      ttlText.textContent = `${Math.ceil(left)}s`;
      ttlBar.style.transform = `scaleX(${(left / ttl).toFixed(4)})`;
      if (left <= 5 && !card.classList.contains('is-expiring')) card.classList.add('is-expiring');
      if (left <= 0 && !confirm.armed) decide(false, 'expired');
    }, { name: 'confirm-ttl', fps: 20 });
  }

  function closeConfirm() {
    if (!confirm.pending && card.hidden) return;
    const hadFocus = card.contains(document.activeElement);
    confirm.pending = null;
    endHold();
    if (confirm.stopTtl) {
      confirm.stopTtl();
      confirm.stopTtl = null;
    }
    card.classList.remove('is-open', 'is-expiring');
    confirm.closeTimer = setTimeout(() => {
      card.hidden = true;
      holdBtn.classList.remove('is-armed');
      setHold(0);
    }, motion.reduced ? 0 : 360);
    if (hadFocus) {
      const back = confirm.lastFocus && document.contains(confirm.lastFocus) && !card.contains(confirm.lastFocus) ? confirm.lastFocus : $('cmdInput');
      back.focus({ preventScroll: true });
    }
    confirm.lastFocus = null;
  }

  bus.on('confirm', (e) => (e.pending ? openConfirm(e.pending) : closeConfirm()));

  holdBtn.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    holdBtn.setPointerCapture?.(e.pointerId);
    startHold('pointer', e);
  });
  for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) holdBtn.addEventListener(type, () => endHold('pointer'));
  holdBtn.addEventListener('click', (e) => e.preventDefault());
  holdBtn.addEventListener('contextmenu', (e) => e.preventDefault());
  holdBtn.addEventListener('keydown', (e) => {
    if ((e.key === ' ' || e.key === 'Enter') && !e.repeat && !e.ctrlKey) {
      e.preventDefault();
      startHold('key', e);
    }
  });
  holdBtn.addEventListener('keyup', (e) => {
    if (e.key === ' ' || e.key === 'Enter') endHold('key');
  });
  // The keyup goes to whatever has the focus by then, so losing it ends the hold.
  holdBtn.addEventListener('blur', () => endHold('key'));
  document.addEventListener('keydown', (e) => {
    if (confirm.pending && e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !e.repeat) {
      e.preventDefault();
      startHold('ctrl', e);
    }
  });
  document.addEventListener('keyup', (e) => {
    if (e.key === 'Enter' || e.key === 'Control' || e.key === 'Meta') endHold('ctrl');
  });
  window.addEventListener('blur', () => endHold());
  $('confirmCancel').addEventListener('click', () => decide(false, 'cancelled locally'));

  /* ───────────────────────── capability matrix ───────────────────────── */

  const CAPS = K.capabilities || [];
  const capSheet = $('capSheet');
  const capSearch = $('capSearch');
  const capResults = $('capResults');
  const TRY = {
    self_evolution: 'rot13 hello stark', chronos_predictive: 'coding mode', cerebro_memory: 'remember the demo is on friday',
    iot_overlord: 'focus mode', voice_matrix: 'brief me', screen_processor: 'read my screen', desktop_control: 'tile my windows',
    file_controller: 'delete old-notes.txt', open_app: 'open spotify', process_manager: 'kill process chrome', system_monitor: 'system status',
    system_command: 'run command ipconfig /flushdns', power_controls: 'lock', audio_matrix: 'volume 35', media_controller: 'next track',
    weather_report: 'weather', web_search: 'search the web for wgpu liquid glass', browser_control: 'open chrome', workspace_matrix: 'coding mode',
    quick_timer: 'set a timer for 25 seconds', reminder: 'remind me in 2 minutes to stretch', proactive: 'brief me', network_auditor: 'system status',
    airspace_sentinel: 'scan wifi networks', purge_protocol: 'empty the recycle bin', computer_settings: 'open display settings',
  };
  const filters = { setup: 'All', group: 'All', query: '' };
  const SETUPS = ['All', 'Local', 'Needs setup', 'Hardware'];
  const GROUPS = ['All', ...new Set(CAPS.map((c) => c.group))];
  const indexOf = new Map(CAPS.map((c, i) => [c.id, i + 1]));

  function chipRow(host, values, key, counts) {
    host.innerHTML = values.map((v) => `<button type="button" class="filter-chip" data-key="${key}" data-value="${esc(v)}" aria-pressed="${filters[key] === v}">${esc(v)} <b>${counts(v)}</b></button>`).join('');
  }

  function renderFilters() {
    chipRow($('capSetupFilters'), SETUPS, 'setup', (v) => (v === 'All' ? CAPS.length : CAPS.filter((c) => c.setup === v).length));
    chipRow($('capGroupFilters'), GROUPS, 'group', (v) => (v === 'All' ? CAPS.length : CAPS.filter((c) => c.group === v).length));
  }

  // Escapes piece by piece: a match in the escaped text could cut an entity apart.
  function highlight(text, re) {
    if (!re) return esc(text);
    let html = '';
    let end = 0;
    for (const m of text.matchAll(re)) {
      html += `${esc(text.slice(end, m.index))}<mark>${esc(m[0])}</mark>`;
      end = m.index + m[0].length;
    }
    return html + esc(text.slice(end));
  }

  // Ops are separated by ' | '; inside braces the same sign separates the values of an argument.
  function splitOps(usage) {
    const ops = [];
    let depth = 0;
    let from = 0;
    for (let i = 0; i < usage.length; i += 1) {
      if (usage[i] === '{') depth += 1;
      else if (usage[i] === '}') depth -= 1;
      else if (depth === 0 && usage.startsWith(' | ', i)) {
        ops.push(usage.slice(from, i));
        from = i + 3;
      }
    }
    ops.push(usage.slice(from));
    return ops;
  }

  function opsHtml(usage, re) {
    return splitOps(usage).map((op) => {
      const trimmed = op.trim();
      const sp = trimmed.search(/[\s{]/);
      const name = sp > 0 ? trimmed.slice(0, sp) : trimmed;
      const rest = sp > 0 ? trimmed.slice(sp) : '';
      return `<span class="cap-op"><b>${highlight(name, re)}</b>${highlight(rest, re)}</span>`;
    }).join('');
  }

  function renderCaps() {
    const q = filters.query.trim().toLowerCase();
    const re = q ? new RegExp(q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi') : null;
    const list = CAPS.filter((c) => (filters.setup === 'All' || c.setup === filters.setup)
      && (filters.group === 'All' || c.group === filters.group)
      && (!q || `${c.id} ${c.name} ${c.summary} ${c.usage} ${c.group}`.toLowerCase().includes(q)));
    $('capResultCount').textContent = `${list.length} of ${CAPS.length}`;
    if (!list.length) {
      capResults.innerHTML = q
        ? `<p class="cap-empty">No capability matches “${esc(filters.query)}”. Try an op name such as <b>recall</b> or <b>scene</b>.</p>`
        : '<p class="cap-empty">No capability matches these filters. Choose <b>All</b> to clear them.</p>';
      return;
    }
    const groups = new Map();
    list.forEach((c) => {
      if (!groups.has(c.group)) groups.set(c.group, []);
      groups.get(c.group).push(c);
    });
    let html = '';
    for (const [group, caps] of groups) {
      html += `<section class="cap-group"><h3>${esc(group)} <span>${caps.length}</span></h3><div class="cap-grid">`;
      for (const c of caps) {
        const phrase = TRY[c.id] || `use ${c.name.toLowerCase()}`;
        html += `<article class="cap-card" data-id="${esc(c.id)}">`
          + `<div class="cap-card-head"><span class="cap-index">${String(indexOf.get(c.id)).padStart(2, '0')}</span><strong class="cap-name">${highlight(c.name, re)}</strong><code class="cap-id">${highlight(c.id, re)}</code><span class="setup-badge" data-setup="${esc(c.setup)}">${esc(c.setup)}</span></div>`
          + `<p>${highlight(c.summary, re)}</p>`
          + `<div class="cap-ops" aria-label="Accepted ops">${opsHtml(c.usage, re)}</div>`
          + `<div class="cap-foot"><button type="button" class="cap-try" data-try="${esc(phrase)}" aria-label="Try ${esc(c.name)}: ${esc(phrase)}">TRY <span class="cap-try-phrase">${esc(phrase)}</span></button></div>`
          + '</article>';
      }
      html += '</div></section>';
    }
    capResults.innerHTML = html;
  }

  const caps = makeSheet(capSheet, $('capScrim'), () => {
    renderFilters();
    renderCaps();
    setTimeout(() => capSearch.focus({ preventScroll: true }), motion.reduced ? 0 : 120);
  });

  capSearch.addEventListener('input', () => {
    filters.query = capSearch.value;
    renderCaps();
  });
  capSheet.addEventListener('click', (e) => {
    const chip = e.target.closest('.filter-chip');
    if (chip) {
      const { key, value } = chip.dataset;
      filters[key] = value;
      // Not rendered again: that would drop the focus out of the sheet.
      capSheet.querySelectorAll('.filter-chip').forEach((c) => {
        if (c.dataset.key === key) c.setAttribute('aria-pressed', String(c.dataset.value === value));
      });
      renderCaps();
      return;
    }
    const tryBtn = e.target.closest('.cap-try');
    if (tryBtn) {
      const input = $('cmdInput');
      caps.hide();
      input.value = tryBtn.dataset.try;
      input.dispatchEvent(new Event('input'));
      setTimeout(() => {
        input.focus({ preventScroll: true });
        input.setSelectionRange(input.value.length, input.value.length);
      }, motion.reduced ? 0 : 60);
    }
  });
  $('capsBtn').addEventListener('click', () => caps.show());
  $('capClose').addEventListener('click', () => caps.hide());
  $('capsCount').textContent = String(CAPS.length);
  $('capTotal').textContent = String(CAPS.length);
  $('capResultCount').textContent = `${CAPS.length} of ${CAPS.length}`;

  /* ───────────────────────── shortcuts sheet ───────────────────────── */

  const help = makeSheet($('helpOverlay'), null, () => setTimeout(() => $('helpClose').focus({ preventScroll: true }), 60));
  $('helpBtn').addEventListener('click', () => help.show());
  $('helpClose').addEventListener('click', () => help.hide());

  /* ───────────────────────── Bézier pointer motor (ghost cursor) ───────────────────────── */

  const cursor = $('ghostCursor');
  const motor = (() => {
    const pos = { x: window.innerWidth * 0.5, y: window.innerHeight * 0.62 };
    let current = null;
    let hideTimer = 0;
    const api = {
      active: false,
      cancel() {
        if (current) current.finish(true);
        api.active = false;
        cursor.classList.remove('is-active');
      },
      moveTo(x, y, { click = false } = {}) {
        if (current) current.finish(true);
        clearTimeout(hideTimer);
        api.active = true;
        cursor.classList.add('is-active');
        const from = { ...pos };
        const dist = Math.hypot(x - from.x, y - from.y);
        const duration = motion.reduced ? 1 : clamp(dist * 0.55, 220, 640);
        // Perpendicular control points give the arc a human, non-linear path.
        const nx = -(y - from.y) / (dist || 1);
        const ny = (x - from.x) / (dist || 1);
        const bend = (Math.random() - 0.5) * dist * 0.5;
        const c1 = { x: from.x + (x - from.x) * 0.3 + nx * bend, y: from.y + (y - from.y) * 0.3 + ny * bend };
        const c2 = { x: from.x + (x - from.x) * 0.75 + nx * bend * 0.4, y: from.y + (y - from.y) * 0.75 + ny * bend * 0.4 };
        const started = performance.now();
        return new Promise((resolve) => {
          const job = {
            finish(cancelled) {
              if (job.done) return;
              job.done = true;
              stop();
              current = null;
              api.active = false; // the pointer is the user's again; only the glow stays a moment
              if (!cancelled && click) {
                const ripple = document.createElement('span');
                ripple.className = 'ghost-ripple';
                ripple.style.left = `${pos.x}px`;
                ripple.style.top = `${pos.y}px`;
                document.body.appendChild(ripple);
                setTimeout(() => ripple.remove(), 800);
              }
              hideTimer = setTimeout(() => cursor.classList.remove('is-active'), cancelled ? 0 : 900);
              resolve(!cancelled);
            },
          };
          const stop = loop.add(() => {
            const t = clamp((performance.now() - started) / duration, 0, 1);
            const e = t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2;
            const u = 1 - e;
            pos.x = u * u * u * from.x + 3 * u * u * e * c1.x + 3 * u * e * e * c2.x + e * e * e * x;
            pos.y = u * u * u * from.y + 3 * u * u * e * c1.y + 3 * u * e * e * c2.y + e * e * e * y;
            cursor.style.transform = `translate3d(${(pos.x - 5).toFixed(1)}px, ${(pos.y - 3).toFixed(1)}px, 0)`;
            if (t >= 1) job.finish(false);
          }, { name: 'motor' });
          current = job;
        });
      },
    };
    return api;
  })();
  K.motor = motor;

  /* ───────────────────────── overlay API for app.js ───────────────────────── */

  K.overlays = {
    openCapabilities: () => caps.show(),
    openHelp: () => help.show(),
    isOpen: () => caps.open || help.open,
    handleEscape() {
      if (help.open) {
        help.hide();
        return true;
      }
      if (caps.open) {
        if (capSearch.value && document.activeElement === capSearch) {
          capSearch.value = '';
          filters.query = '';
          renderCaps();
        } else {
          caps.hide();
        }
        return true;
      }
      if (confirm.pending) {
        decide(false, 'cancelled locally');
        return true;
      }
      return false;
    },
  };
})();

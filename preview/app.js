/* ==========================================================================
   KRATOS · Executive HUD — browser-only interaction preview
   Everything here is simulated and runs locally. No network requests, no
   telemetry, no real desktop control. The native desktop app lives in crates/.
   ========================================================================== */

(() => {
  'use strict';

  const $ = (id) => document.getElementById(id);
  const SVG_NS = 'http://www.w3.org/2000/svg';
  const root = $('appShell');
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const STORE_KEY = 'kratos.preview.memories.v1';

  /* ───────────────────────────── DATA ───────────────────────────── */

  const MODES = {
    idle: { core: 'STANDBY', metric: '87', label: 'SYNC INDEX', sub: 'AWAITING DIRECTIVE', readout: 'IDLE' },
    listening: { core: 'LISTENING', metric: '16', label: 'AUDIO IN · kHz', sub: 'VOICE MATRIX OPEN', readout: 'LISTENING' },
    thinking: { core: 'THINKING', metric: '42', label: 'TOKENS / SEC', sub: 'ROUTING INTENT', readout: 'THINKING' },
    executing: { core: 'EXECUTING', metric: '12', label: 'MS / STEP', sub: 'DESKTOP CONTROL', readout: 'EXECUTING' },
    halted: { core: 'HALTED', metric: '00', label: 'INPUT LOOP', sub: 'HARD BRAKE ENGAGED', readout: 'HALTED' },
  };

  const GROUPS = [
    'Autonomy & evolution',
    'Interface & voice',
    'Desktop & workstation',
    'Files & knowledge',
    'Network & security',
    'Web & media',
    'Integrations',
  ];

  // Mirrors crates/kratos-actions/src/registry.rs. Exactly 51 capabilities.
  const CAPABILITIES = [
    { id: 'self_evolution', name: 'Self-evolution', group: 'Autonomy & evolution', summary: 'Run fuel-limited WebAssembly tool plugins hot-loaded by Project Prometheus.', setup: 'Needs setup' },
    { id: 'chronos_predictive', name: 'Predictive context', group: 'Autonomy & evolution', summary: 'Watch heavy windows and offer overdrive power plans, working-set trims and streak awareness.', setup: 'Local' },
    { id: 'gesture_control', name: 'Gesture control', group: 'Autonomy & evolution', summary: 'On-demand hand-landmark camera control with the camera fully released when off.', setup: 'Hardware' },
    { id: 'cerebro_memory', name: 'Memory graph', group: 'Autonomy & evolution', summary: 'Embedded SQLite FTS5 plus 384-D vector and entity-graph recall.', setup: 'Local' },
    { id: 'iot_overlord', name: 'Smart home', group: 'Autonomy & evolution', summary: 'Home Assistant scenes for coding cyan, crimson alert, amber focus and stealth.', setup: 'Needs setup' },
    { id: 'voice_matrix', name: 'Voice matrix', group: 'Interface & voice', summary: 'Executive DSP voice presets and native speech synthesis routing.', setup: 'Local' },
    { id: 'screen_processor', name: 'Screen understanding', group: 'Interface & voice', summary: 'Capture the active display without the HUD and route frames to a vision model.', setup: 'Local' },
    { id: 'audio_matrix', name: 'Audio matrix', group: 'Interface & voice', summary: 'Route volume presets, mute and output levels across workspaces.', setup: 'Local' },
    { id: 'desktop_control', name: 'Desktop control', group: 'Desktop & workstation', summary: 'Bézier pointer motor, paced typing, shortcuts and window management.', setup: 'Local' },
    { id: 'clipboard_control', name: 'Smart clipboard', group: 'Desktop & workstation', summary: 'Clipboard read/write with persistent history and text transforms.', setup: 'Local' },
    { id: 'open_app', name: 'App launcher', group: 'Desktop & workstation', summary: 'Launch applications and documents with argument validation.', setup: 'Local' },
    { id: 'process_manager', name: 'Process manager', group: 'Desktop & workstation', summary: 'Inspect resource-heavy processes and end tasks behind a local confirmation.', setup: 'Local' },
    { id: 'system_monitor', name: 'System monitor', group: 'Desktop & workstation', summary: 'CPU, memory, network throughput, uptime and storage telemetry.', setup: 'Local' },
    { id: 'system_command', name: 'System command', group: 'Desktop & workstation', summary: 'Run shell commands only after local hardware-gated confirmation.', setup: 'Local' },
    { id: 'power_controls', name: 'Power controls', group: 'Desktop & workstation', summary: 'Switch between Balanced and High Performance plans and trim working sets.', setup: 'Local' },
    { id: 'code_helper', name: 'Coding copilot', group: 'Desktop & workstation', summary: 'Inspect repositories, find risky markers and run focused checks.', setup: 'Local' },
    { id: 'dev_agent', name: 'Dev agent', group: 'Desktop & workstation', summary: 'Run test, build and lint commands in a project and summarise failures.', setup: 'Local' },
    { id: 'git_sentinel', name: 'Git sentinel', group: 'Desktop & workstation', summary: 'Branch, dirty-state, recent-commit and diff summaries for a repository.', setup: 'Local' },
    { id: 'war_room', name: 'War room', group: 'Desktop & workstation', summary: 'Open the project war board, tile windows across displays and arm telemetry.', setup: 'Local' },
    { id: 'quick_timer', name: 'Quick timer', group: 'Desktop & workstation', summary: 'Start, check and cancel lightweight session timers.', setup: 'Local' },
    { id: 'system_utility', name: 'System utility', group: 'Desktop & workstation', summary: 'Hostname, disk usage, environment names, locale and path diagnostics.', setup: 'Local' },
    { id: 'computer_settings', name: 'Computer settings', group: 'Desktop & workstation', summary: 'Open native display, sound, Bluetooth, power and Windows Update pages.', setup: 'Local' },
    { id: 'file_controller', name: 'File operations', group: 'Files & knowledge', summary: 'List, search, organise with undo and recycle files safely.', setup: 'Local' },
    { id: 'file_processor', name: 'File processing', group: 'Files & knowledge', summary: 'Hash, inspect, de-duplicate and preview text and image metadata.', setup: 'Local' },
    { id: 'workspace_recall', name: 'Workspace recall', group: 'Files & knowledge', summary: 'Recall recent projects, paths and unfinished work from memory and disk.', setup: 'Local' },
    { id: 'reminder', name: 'Reminder', group: 'Files & knowledge', summary: 'Persistent due-date reminders that feed the boot briefing and watcher.', setup: 'Local' },
    { id: 'network_auditor', name: 'Network auditor', group: 'Network & security', summary: 'Listening sockets from the OS table, HTTPS reachability and local port checks.', setup: 'Local' },
    { id: 'network_scanner', name: 'Network scanner', group: 'Network & security', summary: 'Local-subnet host discovery, port probe and ARP table parser.', setup: 'Local' },
    { id: 'airspace_sentinel', name: 'Wireless airspace', group: 'Network & security', summary: 'Nearby Wi-Fi beacon inventory via the Windows WLAN service.', setup: 'Hardware' },
    { id: 'sentry_protocol', name: 'Security sentry', group: 'Network & security', summary: 'On-demand camera motion sentry with cooldown and Telegram alerts.', setup: 'Hardware' },
    { id: 'biometric_sentinel', name: 'Biometric sentry', group: 'Network & security', summary: 'Capture an identity frame and hand it to a local face-embedding model.', setup: 'Hardware' },
    { id: 'background_monitor', name: 'Background watchdog', group: 'Network & security', summary: 'Find noisy background processes and report resource outliers.', setup: 'Local' },
    { id: 'media_controller', name: 'Media controls', group: 'Web & media', summary: 'Play, pause, skip and adjust media through native media keys.', setup: 'Local' },
    { id: 'weather_report', name: 'Weather report', group: 'Web & media', summary: 'Open-Meteo current conditions and short forecast for your place.', setup: 'Needs setup' },
    { id: 'web_search', name: 'Web search', group: 'Web & media', summary: 'Search with SearXNG, Brave or keyless DuckDuckGo HTML.', setup: 'Local' },
    { id: 'web_autopilot', name: 'Web autopilot', group: 'Web & media', summary: 'Drive a Chromium tab over the DevTools Protocol: navigate, click, type, read.', setup: 'Needs setup' },
    { id: 'browser_control', name: 'Browser control', group: 'Web & media', summary: 'Open URLs, list CDP targets and evaluate page scripts in a debugging browser.', setup: 'Needs setup' },
    { id: 'youtube_video', name: 'YouTube control', group: 'Web & media', summary: 'Open YouTube searches or a specific video in the default browser.', setup: 'Local' },
    { id: 'video_player', name: 'Video player', group: 'Web & media', summary: 'Open a local video in the system player with a resume bookmark.', setup: 'Local' },
    { id: 'meeting_scribe', name: 'Meeting scribe', group: 'Web & media', summary: 'Timestamped meeting notes and Whisper-compatible local transcription.', setup: 'Needs setup' },
    { id: 'send_message', name: 'Messaging', group: 'Integrations', summary: 'Send Telegram messages or WhatsApp Web bridge payloads from configured credentials.', setup: 'Needs setup' },
    { id: 'omni_telepathy', name: 'Omni relay', group: 'Integrations', summary: 'Long-poll the Telegram bot for remote commands from allow-listed users.', setup: 'Needs setup' },
    { id: 'cloud_watchtower', name: 'Cloud watchtower', group: 'Integrations', summary: 'Probe endpoints with timed HTTPS requests and report status/latency.', setup: 'Local' },
    { id: 'flight_finder', name: 'Travel scout', group: 'Integrations', summary: 'Build flight and hotel search links and remember travel constraints.', setup: 'Local' },
    { id: 'drone_swarm', name: 'Drone swarm', group: 'Integrations', summary: 'Fan out a task to parallel local worker threads and merge their reports.', setup: 'Local' },
    { id: 'android_bridge', name: 'Android bridge', group: 'Integrations', summary: 'Use a connected ADB device for notifications, taps, text and screenshots.', setup: 'Hardware' },
    { id: 'game_updater', name: 'Game updater', group: 'Integrations', summary: 'Find Steam and Epic clients and launch their update checks.', setup: 'Needs setup' },
    { id: 'purge_protocol', name: 'Purge protocol', group: 'Autonomy & evolution', summary: 'Dry-run and confirmed cleanup of stale files in user temp folders.', setup: 'Local' },
    { id: 'workspace_matrix', name: 'Workspace matrix', group: 'Autonomy & evolution', summary: 'Mood presets that arrange apps, folders, pages, audio and lighting in one step.', setup: 'Local' },
    { id: 'macro_protocol', name: 'Macro protocol', group: 'Autonomy & evolution', summary: 'Record, list and replay named capability chains with step logs.', setup: 'Local' },
    { id: 'proactive', name: 'Proactive briefing', group: 'Autonomy & evolution', summary: 'Boot and wake briefing from memory, git state, reminders and system vitals.', setup: 'Local' },
  ];

  if (CAPABILITIES.length !== 51 || new Set(CAPABILITIES.map((c) => c.id)).size !== 51) {
    console.error('Kratos capability registry must contain exactly 51 unique entries.');
  }

  const state = {
    mode: 'idle',
    lume: 2,
    runToken: 0,
    memories: loadMemories(),
    lastEsc: 0,
    micActive: false,
    playing: false,
    playProgress: 0.18,
    sheetOpen: false,
    lastFocused: null,
    filter: 'all',
  };

  /* ───────────────────────────── ELEMENTS ───────────────────────────── */

  const el = {
    clockTime: $('clockTime'), clockDate: $('clockDate'),
    dateMonth: $('dateMonth'), dateDay: $('dateDay'), dateWeekday: $('dateWeekday'), dateRingProgress: $('dateRingProgress'),
    coreState: $('coreState'), coreMetric: $('coreMetric'), coreMetricLabel: $('coreMetricLabel'), coreSub: $('coreSub'), coreMirror: document.querySelector('.core-mirror'), ringProtocol: $('ringProtocol'),
    stateLadder: $('stateLadder'), commandMode: $('commandModeReadout'), voiceHint: $('voiceHint'),
    commandForm: $('commandForm'), commandInput: $('commandInput'), micBtn: $('micBtn'), stopBtn: $('stopBtn'),
    waveform: $('waveform'),
    responseToast: $('responseToast'), responseText: $('responseText'), responseClose: $('responseClose'),
    activityLog: $('activityLog'), clearLogBtn: $('clearLogBtn'),
    confirmPill: $('confirmPill'), confirmTitle: $('confirmTitle'), confirmCopy: $('confirmCopy'),
    cancelConfirmBtn: $('cancelConfirmBtn'), stageOneBtn: $('stageOneBtn'), holdConfirmBtn: $('holdConfirmBtn'), holdFill: $('holdFill'), holdLabel: $('holdLabel'), stageTwoBtn: $('stageTwoBtn'),
    openCapabilitiesBtn: $('openCapabilitiesBtn'), capabilitySheet: $('capabilitySheet'), capabilityScrim: $('capabilityScrim'), closeCapabilitiesBtn: $('closeCapabilitiesBtn'),
    capabilityGroups: $('capabilityGroups'), capabilitySearch: $('capabilitySearch'), stateFilters: $('stateFilters'), capabilityCount: $('capabilityCount'),
    modelSelect: $('modelSelect'), modelButton: $('modelButton'), modelLabel: $('modelLabel'), modelMenu: $('modelMenu'),
    playBtn: $('playBtn'), nowPlaying: document.querySelector('.now-playing'), trackProgress: $('trackProgress'),
    netLine: $('netLine'), netArea: $('netArea'), latencyRead: $('latencyRead'),
    throughputUp: $('throughputUp'), throughputDown: $('throughputDown'),
    cpuRead: $('cpuRead'), gpuRead: $('gpuRead'), ramRead: $('ramRead'), npuRead: $('npuRead'), tempRead: $('tempRead'),
    fragments: document.querySelector('.stat-grid > div:first-child dd'), pinned: $('pinnedCount'), lastWrite: $('lastWrite'),
  };

  /* ───────────────────────────── STORAGE ───────────────────────────── */

  function loadMemories() {
    try {
      const raw = JSON.parse(window.localStorage.getItem(STORE_KEY) || '[]');
      return Array.isArray(raw) ? raw.filter((v) => typeof v === 'string').slice(0, 24) : [];
    } catch (_) {
      return [];
    }
  }

  function saveMemories() {
    try {
      window.localStorage.setItem(STORE_KEY, JSON.stringify(state.memories.slice(0, 24)));
    } catch (_) { /* Storage can be unavailable in private windows; memory still works for this session. */ }
  }

  /* ───────────────────────────── CLOCK ───────────────────────────── */

  const WEEKDAYS = ['SUNDAY', 'MONDAY', 'TUESDAY', 'WEDNESDAY', 'THURSDAY', 'FRIDAY', 'SATURDAY'];
  const MONTHS_SHORT = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN', 'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC'];
  const MONTHS_LONG = ['JANUARY', 'FEBRUARY', 'MARCH', 'APRIL', 'MAY', 'JUNE', 'JULY', 'AUGUST', 'SEPTEMBER', 'OCTOBER', 'NOVEMBER', 'DECEMBER'];

  function updateClock() {
    const now = new Date();
    const pad = (n) => String(n).padStart(2, '0');
    el.clockTime.textContent = `${pad(now.getHours())}:${pad(now.getMinutes())}:${pad(now.getSeconds())}`;
    el.clockDate.textContent = `${WEEKDAYS[now.getDay()].slice(0, 3)} ${pad(now.getDate())} ${MONTHS_SHORT[now.getMonth()]} ${now.getFullYear()}`;
    el.dateMonth.textContent = MONTHS_SHORT[now.getMonth()];
    el.dateDay.textContent = String(now.getDate()).padStart(2, '0');
    el.dateWeekday.textContent = WEEKDAYS[now.getDay()];
    const start = new Date(now.getFullYear(), 0, 0);
    const dayOfYear = Math.floor((now - start) / 86400000);
    const daysInYear = ((now.getFullYear() % 4 === 0 && now.getFullYear() % 100 !== 0) || now.getFullYear() % 400 === 0) ? 366 : 365;
    const progress = Math.max(1, Math.min(100, (dayOfYear / daysInYear) * 100));
    if (el.dateRingProgress) {
      el.dateRingProgress.setAttribute('stroke-dasharray', `${progress.toFixed(1)} ${(100 - progress).toFixed(1)}`);
    }
    el.dateWeekday.title = `${MONTHS_LONG[now.getMonth()]} ${now.getDate()}, ${now.getFullYear()}`;
  }

  /* ───────────────────────────── STARFIELD ───────────────────────────── */

  const starfield = $('starfield');
  const stars = [];
  let starCtx = null;
  let lastStarFrame = 0;

  function sizeStarfield() {
    if (!starCtx) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = window.innerWidth;
    const h = window.innerHeight;
    starfield.width = Math.floor(w * dpr);
    starfield.height = Math.floor(h * dpr);
    starCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
    stars.length = 0;
    const count = Math.max(70, Math.min(210, Math.floor((w * h) / 10500)));
    let seed = 0x9e3779b9;
    const rand = () => {
      seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5;
      return ((seed >>> 0) % 10000) / 10000;
    };
    for (let i = 0; i < count; i += 1) {
      stars.push({
        x: rand() * w,
        y: rand() * h,
        r: 0.35 + rand() * 1.15,
        a: 0.18 + rand() * 0.62,
        phase: rand() * Math.PI * 2,
        speed: 0.0003 + rand() * 0.0011,
        tint: rand() > 0.86 ? '#8be9ff' : '#e8f8ff',
      });
    }
  }

  function drawStarfield(time = 0) {
    if (!starCtx) return;
    const w = window.innerWidth;
    const h = window.innerHeight;
    starCtx.clearRect(0, 0, w, h);
    const dim = state.lume === 0 ? 0.45 : 1;

    // A few faint constellation lines near the upper corners, drawn first.
    starCtx.lineWidth = 0.6;
    for (let i = 0; i < Math.min(18, stars.length); i += 1) {
      for (let j = i + 1; j < Math.min(26, stars.length); j += 1) {
        const dx = stars[i].x - stars[j].x;
        const dy = stars[i].y - stars[j].y;
        const dist = Math.hypot(dx, dy);
        if (dist > 80 && dist < 220) {
          starCtx.strokeStyle = `rgba(120, 214, 240, ${0.075 * dim})`;
          starCtx.beginPath();
          starCtx.moveTo(stars[i].x, stars[i].y);
          starCtx.lineTo(stars[j].x, stars[j].y);
          starCtx.stroke();
        }
      }
    }

    for (const s of stars) {
      const pulse = reduceMotion ? 1 : 0.68 + 0.32 * Math.sin(time * s.speed + s.phase);
      starCtx.globalAlpha = Math.min(1, s.a * pulse * dim + 0.08);
      starCtx.fillStyle = s.tint;
      starCtx.beginPath();
      starCtx.arc(s.x, s.y, s.r, 0, Math.PI * 2);
      starCtx.fill();
    }
    starCtx.globalAlpha = 1;
  }

  function starLoop(time) {
    if (time - lastStarFrame > 48) {
      lastStarFrame = time;
      drawStarfield(time);
    }
    window.requestAnimationFrame(starLoop);
  }

  function initStarfield() {
    starCtx = starfield.getContext('2d');
    if (!starCtx) return;
    sizeStarfield();
    drawStarfield(0);
    window.addEventListener('resize', () => {
      sizeStarfield();
      drawStarfield(0);
    });
    if (!reduceMotion.matches) window.requestAnimationFrame(starLoop);
    reduceMotion.addEventListener?.('change', () => {
      drawStarfield(0);
      if (!reduceMotion.matches) window.requestAnimationFrame(starLoop);
    });
  }

  /* ───────────────────────────── INSTRUMENT RING ───────────────────────────── */

  function svgNode(tag, attrs, parent) {
    const node = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    parent.appendChild(node);
    return node;
  }

  function polar(angleDeg, radius) {
    const a = ((angleDeg - 90) * Math.PI) / 180;
    return [500 + Math.cos(a) * radius, 500 + Math.sin(a) * radius];
  }

  function buildInstrument() {
    const ticks = $('outerTicks');
    const labels = $('outerLabels');
    const particles = $('particleRing');
    const satellites = $('satelliteNodes');
    if (!ticks || !labels || !particles || !satellites) return;

    for (let i = 0; i < 120; i += 1) {
      const angle = i * 3;
      const major = i % 10 === 0;
      const mid = i % 5 === 0;
      const r1 = 481;
      const r2 = major ? 463 : mid ? 470 : 474;
      const [x1, y1] = polar(angle, r1);
      const [x2, y2] = polar(angle, r2);
      svgNode('line', {
        x1: x1.toFixed(2), y1: y1.toFixed(2), x2: x2.toFixed(2), y2: y2.toFixed(2),
        class: major ? 'outer-tick major' : 'outer-tick',
      }, ticks);
    }

    const degreeLabels = ['N', '30', '60', 'E', '120', '150', 'S', '210', '240', 'W', '300', '330'];
    degreeLabels.forEach((label, i) => {
      const cardinal = ['N', 'E', 'S', 'W'].includes(label);
      const [x, y] = polar(i * 30, 441);
      const t = svgNode('text', {
        x: x.toFixed(1), y: (y + 4).toFixed(1),
        class: cardinal ? 'outer-label cardinal' : 'outer-label',
      }, labels);
      t.textContent = label;
    });

    // Glowing particle ring: fine tick-dots, decelerating toward the center.
    for (let i = 0; i < 116; i += 1) {
      const angle = i * (360 / 116) + Math.sin(i * 1.7) * 1.2;
      const wobble = Math.sin(i * 2.31) * 3.4;
      const [x, y] = polar(angle, 213 + wobble);
      const dot = svgNode('circle', {
        cx: x.toFixed(2), cy: y.toFixed(2),
        r: (1.2 + ((i * 7) % 5) * 0.46).toFixed(2),
        class: 'particle-dot',
        opacity: (0.32 + ((i * 13) % 9) * 0.07).toFixed(2),
      }, particles);
      if (i % 29 === 0) dot.setAttribute('r', '3.1');
    }

    // Four brighter refractive arcs inside the particle halo.
    const arcSpecs = [
      { radius: 221, dash: '56 37.4', offset: 0, width: 4.6, opacity: 0.9 },
      { radius: 225, dash: '22 73.3', offset: -18, width: 2.2, opacity: 0.6 },
      { radius: 207, dash: '34 58', offset: -40, width: 2.0, opacity: 0.42 },
    ];
    arcSpecs.forEach((spec) => {
      svgNode('circle', {
        cx: 500, cy: 500, r: spec.radius,
        class: 'particle-arc',
        'stroke-width': spec.width,
        'stroke-dasharray': spec.dash,
        'stroke-dashoffset': spec.offset,
        opacity: spec.opacity,
      }, particles);
    });

    // Three quiet skill nodes docked on the outer ring.
    const nodes = [
      { angle: -38, label: 'PERCEPTION' },
      { angle: 98, label: 'CEREBRO' },
      { angle: 214, label: 'MOTOR' },
    ];
    nodes.forEach(({ angle, label }) => {
      const [lx1, ly1] = polar(angle, 356);
      const [lx2, ly2] = polar(angle, 391);
      svgNode('line', { x1: lx1.toFixed(1), y1: ly1.toFixed(1), x2: lx2.toFixed(1), y2: ly2.toFixed(1), class: 'satellite-line' }, satellites);
      const [cx, cy] = polar(angle, 402);
      svgNode('circle', { cx: cx.toFixed(1), cy: cy.toFixed(1), r: 11, class: 'satellite-body' }, satellites);
      svgNode('circle', { cx: cx.toFixed(1), cy: cy.toFixed(1), r: 3.4, class: 'satellite-dot' }, satellites);
      const [tx, ty] = polar(angle, 436);
      const text = svgNode('text', { x: tx.toFixed(1), y: (ty + 4).toFixed(1), class: 'satellite-label' }, satellites);
      text.textContent = label;
    });
  }

  /* ───────────────────────────── ACTIVITY LOG ───────────────────────────── */

  function timeStamp() {
    const d = new Date();
    const pad = (n) => String(n).padStart(2, '0');
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  }

  function addLog(text, tone = '') {
    el.activityLog.querySelector('.empty')?.remove();
    const li = document.createElement('li');
    if (tone) li.dataset.tone = tone;
    const time = document.createElement('span');
    time.className = 'log-time';
    time.textContent = timeStamp();
    const body = document.createElement('span');
    body.className = 'log-text';
    body.textContent = text;
    li.append(time, body);
    el.activityLog.prepend(li);
    while (el.activityLog.children.length > 28) el.activityLog.lastElementChild.remove();
  }

  function clearLog() {
    el.activityLog.replaceChildren();
    const li = document.createElement('li');
    li.className = 'empty';
    li.textContent = 'Session trace is quiet. Issue a directive below.';
    el.activityLog.appendChild(li);
  }

  /* ───────────────────────────── RESPONSE TOAST ───────────────────────────── */

  let toastTimer = 0;

  function toast(text) {
    el.responseText.textContent = text;
    el.responseToast.classList.add('is-visible');
    window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => el.responseToast.classList.remove('is-visible'), 8200);
  }

  function hideToast() {
    window.clearTimeout(toastTimer);
    el.responseToast.classList.remove('is-visible');
  }

  /* ───────────────────────────── MODES ───────────────────────────── */

  function setMode(mode, overrides = {}) {
    const cfg = { ...(MODES[mode] || MODES.idle), ...overrides };
    state.mode = mode;
    root.dataset.mode = mode;
    el.coreState.textContent = cfg.core;
    el.coreMetric.textContent = cfg.metric;
    el.coreMetricLabel.textContent = cfg.label;
    el.coreSub.textContent = cfg.sub;
    if (el.coreMirror) el.coreMirror.textContent = cfg.metric;
    el.commandMode.textContent = `MODE / ${cfg.readout}`;
    el.stateLadder.querySelectorAll('span').forEach((span) => {
      span.classList.toggle('is-active', span.dataset.mode === mode);
    });
  }

  function setLume(level, announce = true) {
    state.lume = Math.max(0, Math.min(3, level));
    root.dataset.lume = String(state.lume);
    if (announce) {
      const names = ['Stealth blackout', 'Low light', 'Standard ion', 'Full luminance'];
      addLog(`Lume ${state.lume} · ${names[state.lume]} applied.`);
      toast(`Ambient luminance ${state.lume}: ${names[state.lume].toLowerCase()}.`);
    }
  }

  function setMicUI(active) {
    state.micActive = active;
    el.micBtn.classList.toggle('is-active', active);
    el.micBtn.setAttribute('aria-pressed', String(active));
    el.voiceHint.textContent = active ? 'VOICE MATRIX · LISTENING' : 'VOICE MATRIX · STANDBY';
  }

  /* ───────────────────────────── WAVEFORM ───────────────────────────── */

  const waveCtx = el.waveform ? el.waveform.getContext('2d') : null;
  let waveRaf = 0;

  function drawWave(time = 0) {
    if (!waveCtx) return;
    const w = el.waveform.width;
    const h = el.waveform.height;
    waveCtx.clearRect(0, 0, w, h);
    if (!state.micActive) return;
    const accent = getComputedStyle(root).getPropertyValue('--accent').trim() || '#ff67d4';
    const bars = 26;
    const gap = 2.8;
    const barW = (w - gap * (bars - 1)) / bars;
    for (let i = 0; i < bars; i += 1) {
      const centerBias = 1 - Math.abs(i - (bars - 1) / 2) / (bars / 2);
      let amp = reduceMotion
        ? 0.26 + centerBias * 0.34
        : 0.2 + centerBias * 0.3 + 0.36 * Math.abs(Math.sin(time * 0.0042 + i * 0.55) * Math.cos(time * 0.0017 + i * 0.21));
      amp = Math.max(0.1, Math.min(1, amp));
      const bh = Math.max(2, h * amp);
      const x = i * (barW + gap);
      const y = (h - bh) / 2;
      waveCtx.globalAlpha = 0.42 + centerBias * 0.55;
      waveCtx.fillStyle = accent;
      if (typeof waveCtx.roundRect === 'function') {
        waveCtx.beginPath();
        waveCtx.roundRect(x, y, barW, bh, barW / 2);
        waveCtx.fill();
      } else {
        waveCtx.fillRect(x, y, barW, bh);
      }
    }
    waveCtx.globalAlpha = 1;
  }

  function waveLoop(time) {
    if (!state.micActive) return;
    drawWave(time);
    waveRaf = window.requestAnimationFrame(waveLoop);
  }

  function toggleMic(force) {
    const turnOn = typeof force === 'boolean' ? force : !state.micActive;
    window.cancelAnimationFrame(waveRaf);
    if (turnOn) {
      state.runToken += 1;
      setMicUI(true);
      setMode('listening');
      addLog('Voice matrix open · simulated microphone listening.', 'ok');
      if (!reduceMotion.matches) waveRaf = window.requestAnimationFrame(waveLoop);
      else drawWave(0);
      toast('Listening… (simulated). Type a directive or press the mic again to close the channel.');
    } else {
      state.runToken += 1;
      setMicUI(false);
      drawWave(0);
      if (state.mode === 'listening') setMode('idle');
      addLog('Voice input closed.');
    }
  }

  /* ───────────────────────────── SIMULATED TELEMETRY ───────────────────────────── */

  const sim = { cpu: 34, gpu: 58, ram: 14.7, npu: 22, temp: 41.2, up: 4.3, down: 11.8, latency: 3.2, series: [22, 35, 28, 48, 39, 61, 44, 52, 67, 49, 58, 46] };

  function jitter(value, amount, min, max) {
    return Math.max(min, Math.min(max, value + (Math.random() - 0.5) * amount));
  }

  function updateTelemetry() {
    sim.cpu = jitter(sim.cpu, 8, 9, 76);
    sim.gpu = jitter(sim.gpu, 9, 22, 88);
    sim.ram = jitter(sim.ram, 0.35, 12.4, 17.1);
    sim.npu = jitter(sim.npu, 8, 8, 58);
    sim.temp = jitter(sim.temp, 0.5, 38.8, 47.5);
    sim.up = jitter(sim.up, 1.8, 0.8, 8.6);
    sim.down = jitter(sim.down, 3.2, 3.4, 19.5);
    sim.latency = jitter(sim.latency, 0.8, 1.6, 6.2);
    sim.series.push(jitter(sim.series[sim.series.length - 1], 26, 14, 88));
    sim.series.shift();

    el.cpuRead.innerHTML = `${Math.round(sim.cpu)}<small>%</small>`;
    el.gpuRead.innerHTML = `${Math.round(sim.gpu)}<small>%</small>`;
    el.ramRead.innerHTML = `${sim.ram.toFixed(1)}<small>GB</small>`;
    el.npuRead.innerHTML = `${Math.round(sim.npu)}<small>%</small>`;
    el.tempRead.innerHTML = `${sim.temp.toFixed(1)} <small>°C</small>`;
    el.throughputUp.textContent = `↑ ${sim.up.toFixed(1)}`;
    el.throughputDown.textContent = `↓ ${sim.down.toFixed(1)}`;
    el.latencyRead.innerHTML = `${sim.latency.toFixed(1)} <small>MS</small>`;

    const fills = document.querySelectorAll('.telemetry-fill');
    const widths = [sim.cpu, sim.gpu, (sim.ram / 32) * 100, sim.npu];
    fills.forEach((fill, i) => { fill.style.width = `${Math.max(4, Math.min(100, widths[i]))}%`; });

    const points = sim.series.map((value, i) => {
      const x = (i / (sim.series.length - 1)) * 220;
      const y = 46 - (value / 100) * 38;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    });
    el.netLine.setAttribute('points', points.join(' '));
    el.netArea.setAttribute('d', `M0 50 L${points.join(' L')} L220 50 Z`);
  }

  /* ───────────────────────────── MEMORY UI ───────────────────────────── */

  function updateMemoryUI() {
    const total = 14208 + state.memories.length;
    el.fragments.textContent = total.toLocaleString('en-US');
    el.pinned.textContent = String(3 + state.memories.length).padStart(2, '0');
    el.lastWrite.textContent = 'JUST NOW';
  }

  /* ───────────────────────────── MODEL SELECT ───────────────────────────── */

  function setModelMenu(open) {
    el.modelMenu.hidden = !open;
    el.modelButton.setAttribute('aria-expanded', String(open));
  }

  function selectModel(item) {
    el.modelMenu.querySelectorAll('li').forEach((li) => li.setAttribute('aria-selected', String(li === item)));
    const model = item.dataset.model || 'KRATOS LOCAL · 8B';
    el.modelLabel.textContent = model;
    setModelMenu(false);
    el.modelButton.focus();
    addLog(`Model route set to ${model}.`, 'ok');
    toast(`Route set to ${model}. In the desktop build this swaps the active engine in kratos.toml without restarting the HUD.`);
  }

  /* ───────────────────────────── PLAYBACK ───────────────────────────── */

  let playTimer = 0;

  function applyPlayback() {
    el.nowPlaying.classList.toggle('is-playing', state.playing);
    el.playBtn.setAttribute('aria-pressed', String(state.playing));
    el.playBtn.setAttribute('aria-label', state.playing ? 'Pause preview track' : 'Play preview track');
    el.trackProgress.style.width = `${(state.playProgress * 100).toFixed(1)}%`;
  }

  function togglePlay() {
    state.playing = !state.playing;
    window.clearInterval(playTimer);
    if (state.playing) {
      playTimer = window.setInterval(() => {
        state.playProgress = (state.playProgress + 0.0011) % 1;
        el.trackProgress.style.width = `${(state.playProgress * 100).toFixed(1)}%`;
      }, 250);
      addLog('Media matrix · Tidal Lock playing (simulated).');
    } else {
      addLog('Media matrix · playback paused.');
    }
    applyPlayback();
  }

  /* ───────────────────────────── CAPABILITY MATRIX ───────────────────────────── */

  function renderCapabilities() {
    const query = el.capabilitySearch.value.trim().toLowerCase();
    const filtered = CAPABILITIES.filter((cap) => {
      const stateMatch = state.filter === 'all' || cap.setup === state.filter;
      const haystack = `${cap.name} ${cap.summary} ${cap.id} ${cap.group}`.toLowerCase();
      return stateMatch && (!query || haystack.includes(query));
    });
    const fragment = document.createDocumentFragment();
    let rendered = 0;

    GROUPS.forEach((group) => {
      const items = filtered.filter((cap) => cap.group === group);
      if (!items.length) return;
      rendered += items.length;
      const section = document.createElement('section');
      section.className = 'cap-group';
      const head = document.createElement('div');
      head.className = 'cap-group-head';
      const title = document.createElement('h3');
      title.textContent = group;
      const count = document.createElement('span');
      count.textContent = `${items.length} ${items.length === 1 ? 'CAPABILITY' : 'CAPABILITIES'}`;
      head.append(title, count);
      section.appendChild(head);

      items.forEach((cap) => {
        const index = CAPABILITIES.indexOf(cap) + 1;
        const card = document.createElement('article');
        card.className = 'cap-card';
        card.dataset.state = cap.setup;

        const number = document.createElement('span');
        number.className = 'cap-number';
        number.textContent = String(index).padStart(2, '0');

        const main = document.createElement('div');
        main.className = 'cap-main';
        const strong = document.createElement('strong');
        strong.textContent = cap.name;
        const desc = document.createElement('p');
        desc.textContent = cap.summary;
        const id = document.createElement('span');
        id.className = 'cap-id';
        id.textContent = cap.id;
        main.append(strong, desc, id);

        const badge = document.createElement('span');
        badge.className = 'cap-state';
        badge.textContent = cap.setup;

        card.append(number, main, badge);
        section.appendChild(card);
      });
      fragment.appendChild(section);
    });

    if (!rendered) {
      const empty = document.createElement('div');
      empty.className = 'cap-empty';
      const strong = document.createElement('strong');
      strong.textContent = 'No matching capability';
      empty.append(strong, document.createTextNode('Try a shorter query or reset the state filter.'));
      fragment.appendChild(empty);
    }

    el.capabilityGroups.replaceChildren(fragment);
    el.capabilityCount.textContent = `SHOWING ${rendered} OF ${CAPABILITIES.length}`;
  }

  function openCapabilities() {
    state.lastFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    state.sheetOpen = true;
    el.capabilitySheet.classList.add('is-open');
    el.capabilitySheet.setAttribute('aria-hidden', 'false');
    el.capabilityScrim.classList.add('is-open');
    document.body.classList.add('modal-open');
    setModelMenu(false);
    window.setTimeout(() => el.capabilitySearch.focus(), 120);
    addLog('Capability matrix opened · 51 native tools across 7 domains.');
  }

  function closeCapabilities(restoreFocus = true) {
    if (!state.sheetOpen) return;
    state.sheetOpen = false;
    el.capabilitySheet.classList.remove('is-open');
    el.capabilitySheet.setAttribute('aria-hidden', 'true');
    el.capabilityScrim.classList.remove('is-open');
    document.body.classList.remove('modal-open');
    if (restoreFocus && state.lastFocused && document.contains(state.lastFocused)) state.lastFocused.focus();
  }

  function trapSheetFocus(event) {
    const focusable = el.capabilitySheet.querySelectorAll('button, input, [href], [tabindex]:not([tabindex="-1"])');
    const list = Array.from(focusable).filter((node) => !node.hidden && !node.disabled && node.getClientRects().length > 0);
    if (!list.length) return;
    const first = list[0];
    const last = list[list.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  /* ───────────────────────────── SAFETY INTERLOCK ───────────────────────────── */

  let holdTimer = 0;
  let holdStart = 0;
  let holdArmed = false;
  let pendingDirective = '';

  function resetConfirmControls() {
    window.clearInterval(holdTimer);
    holdTimer = 0;
    holdArmed = false;
    el.holdFill.style.width = '0%';
    el.holdLabel.textContent = 'Hold to arm · 550 ms';
    el.stageOneBtn.hidden = false;
    el.stageOneBtn.disabled = false;
    el.holdConfirmBtn.hidden = true;
    el.stageTwoBtn.hidden = true;
    el.stageTwoBtn.disabled = true;
    el.confirmPill.dataset.stage = '1';
  }

  function isConfirmOpen() {
    return el.confirmPill.classList.contains('is-visible');
  }

  function openConfirm(title, copyText, directive) {
    pendingDirective = directive;
    resetConfirmControls();
    el.confirmTitle.textContent = title;
    el.confirmCopy.textContent = copyText;
    el.confirmPill.classList.add('is-visible');
    state.runToken += 1;
    setMode('halted', { metric: '!!', label: 'SAFETY INTERLOCK', sub: 'AWAITING LOCAL CONFIRMATION' });
    addLog(`Safety interlock: ${title} is waiting for a local hardware confirmation.`, 'danger');
  }

  function closeConfirm(logCancel = false) {
    window.clearInterval(holdTimer);
    holdTimer = 0;
    holdArmed = false;
    el.confirmPill.classList.remove('is-visible');
    resetConfirmControls();
    pendingDirective = '';
    if (logCancel) addLog('Safety interlock cancelled by the operator.');
  }

  function armStageOne() {
    if (el.confirmPill.dataset.stage !== '1') return;
    el.stageOneBtn.hidden = true;
    el.stageOneBtn.disabled = true;
    el.holdConfirmBtn.hidden = false;
    el.holdConfirmBtn.disabled = false;
    el.stageTwoBtn.hidden = false;
    el.stageTwoBtn.disabled = true;
    el.holdLabel.textContent = 'Hold to arm · 550 ms';
    el.holdFill.style.width = '0%';
    el.confirmPill.dataset.stage = '2';
    addLog('Interlock primed. Press and hold for 550 ms to arm execution.', 'warn');
  }

  function beginHold(event) {
    if (el.confirmPill.dataset.stage !== '2' || holdTimer) return;
    if (event && event.type === 'keydown') {
      if (event.key !== ' ' && event.key !== 'Enter') return;
      event.preventDefault();
    }
    if (event && event.type === 'pointerdown') event.preventDefault();
    holdStart = performance.now();
    holdArmed = false;
    el.holdLabel.textContent = 'Keep holding…';
    holdTimer = window.setInterval(() => {
      if (el.confirmPill.dataset.stage !== '2') return;
      const elapsed = performance.now() - holdStart;
      const ratio = Math.max(0, Math.min(1, elapsed / 550));
      el.holdFill.style.width = `${(ratio * 100).toFixed(1)}%`;
      if (ratio >= 1 && !holdArmed) {
        holdArmed = true;
        window.clearInterval(holdTimer);
        holdTimer = 0;
        el.holdConfirmBtn.hidden = true;
        el.holdConfirmBtn.disabled = true;
        el.stageTwoBtn.hidden = false;
        el.stageTwoBtn.disabled = false;
        el.holdFill.style.width = '100%';
        el.holdLabel.textContent = 'Armed';
        el.confirmPill.dataset.stage = '3';
        addLog('Interlock armed. Explicit execution is now available.', 'warn');
        el.stageTwoBtn.focus();
      }
    }, 16);
  }

  function abortHold(showReset = true) {
    if (!holdTimer) return;
    window.clearInterval(holdTimer);
    holdTimer = 0;
    holdArmed = false;
    el.holdFill.style.width = '0%';
    if (el.confirmPill.dataset.stage === '2') {
      el.holdLabel.textContent = showReset ? 'Hold cancelled · press again' : 'Hold to arm · 550 ms';
      if (showReset) window.setTimeout(() => {
        if (el.confirmPill.dataset.stage === '2' && !holdTimer) el.holdLabel.textContent = 'Hold to arm · 550 ms';
      }, 1200);
    }
  }

  function executeConfirmed() {
    if (el.confirmPill.dataset.stage !== '3' || el.stageTwoBtn.disabled) return;
    const title = el.confirmTitle.textContent;
    closeConfirm(false);
    state.runToken += 1;
    const token = state.runToken;
    setMode('executing', { metric: '01', label: 'SIMULATED STEP', sub: 'LOCALLY CONFIRMED' });
    addLog(`Local confirmation accepted · ${title}. Executing simulated sequence.`, 'ok');
    window.setTimeout(() => {
      if (token !== state.runToken) return;
      setMode('idle');
      toast(`Locally confirmed and simulated: ${title}. No files were touched in this browser preview.`);
      addLog('Simulated sequence complete · nothing was modified.', 'ok');
    }, 950);
  }

  function handleEscape() {
    if (isConfirmOpen()) {
      closeConfirm(true);
      setMode('idle');
      toast('Cancelled. Nothing was touched.');
      return;
    }
    if (state.sheetOpen) {
      closeCapabilities();
      return;
    }
    if (!el.modelMenu.hidden) {
      setModelMenu(false);
      el.modelButton.focus();
      return;
    }
    if (el.responseToast.classList.contains('is-visible')) {
      hideToast();
      return;
    }
    const now = performance.now();
    if (now - state.lastEsc <= 420) {
      state.lastEsc = 0;
      stopEverything('Double Escape');
    } else {
      state.lastEsc = now;
      addLog('Escape armed · press again within 420 ms to halt.');
    }
  }

  function stopEverything(reason = 'Red Stop') {
    state.runToken += 1;
    if (isConfirmOpen()) closeConfirm(false);
    if (state.micActive) {
      window.cancelAnimationFrame(waveRaf);
      setMicUI(false);
      drawWave(0);
    }
    window.clearInterval(holdTimer);
    holdTimer = 0;
    setMode('halted');
    addLog(`HARD STOP · ${reason} · held inputs released · session halted.`, 'danger');
    toast('Stopped. Held inputs are clear and the session is fenced until you resume.');
  }

  /* ───────────────────────────── DIRECTIVES ───────────────────────────── */

  function later(token, ms, fn) {
    window.setTimeout(() => { if (token === state.runToken) fn(); }, ms);
  }

  function runPreset(token, preset) {
    setMode('executing', { metric: '04', label: 'ACTIVE PRESET STEPS', sub: preset.sub });
    setLume(preset.lume, false);
    preset.steps.forEach((step, i) => {
      later(token, 220 + i * 260, () => addLog(step, i === 0 ? 'ok' : ''));
    });
    later(token, 300 + preset.steps.length * 260, () => {
      setMode('idle');
      toast(preset.response);
      addLog(`${preset.title} · preset complete (simulated).`, 'ok');
    });
  }

  const PRESETS = {
    coding: {
      title: 'Coding mode', sub: 'WORKSPACE MATRIX', lume: 3,
      steps: ['Workspace matrix: coding preset applied.', 'Editor and terminal pinned to display 01.', 'Reference browser docked on the right.', 'Focus audio profile set to 22%.'],
      response: 'Coding mode is live. Editor, terminal and reference pages are staged; the amber distractions have been politely evicted.',
    },
    focus: {
      title: 'Focus mode', sub: 'SINGLE-TASK LAYOUT', lume: 1,
      steps: ['Focus mode engaged.', 'Notifications muted in simulation.', 'Ambient audio set to 30%.', 'Single-task layout applied.'],
      response: 'Focus mode. One task, no noise. I will keep the perimeter quiet.',
    },
    content: {
      title: 'Content setup', sub: 'STUDIO LAYOUT', lume: 3,
      steps: ['Content setup staged.', 'Capture preview and notes opened.', 'Lighting preset: studio.', 'Audio monitor: 48 kHz.'],
      response: 'Content setup is staged. The studio is yours; say the word when you want to roll.',
    },
    overdrive: {
      title: 'Overdrive', sub: 'CHRONOS WATCHDOG', lume: 2,
      steps: ['Overdrive power plan requested.', 'Background working sets marked for trim.', 'Game launcher surfaced.'],
      response: 'Overdrive is armed. Background load has been politely asked to leave the room.',
    },
    war: {
      title: 'War room', sub: 'MULTI-DISPLAY MATRIX', lume: 3,
      steps: ['War room layout mapped across displays.', 'Repository board docked left.', 'Telemetry and session trace armed.'],
      response: 'War room assembled. All displays are pointed at the same objective, and the telemetry is watching.',
    },
  };

  function helpText() {
    return 'Try: coding mode · focus mode · content setup · overdrive · war room · stealth mode · status · remember <note> · recall [term] · open <app> · click <x> <y> · delete files · stop · resume · capabilities.';
  }

  function fallbackReply(text) {
    const lower = text.toLowerCase();
    if (/\b(weather|temperature|forecast)\b/.test(lower)) {
      return 'Weather is wired to Open-Meteo in the native build; it needs your coordinates or a place name in kratos.toml. This browser preview makes no network requests, so it stays dark.';
    }
    if (/\b(thank|thanks|cheers)\b/.test(lower)) return 'Noted. Gratitude is efficient; I will bank it.';
    if (/\b(who are you|what are you)\b/.test(lower)) return 'Kratos. Local executive layer: millisecond capture, precise control, and a hardware brake that does not take orders from models.';
    if (/\b(plan|today|brief|morning|what did i miss)\b/.test(lower)) {
      return 'Systems nominal. Open loops: compile the native Rust crates, verify the Windows backends, then run the one-click build on Windows 11. Say “coding mode” and I will stage the desk.';
    }
    if (/\b(joke|funny)\b/.test(lower)) return 'I would tell you a joke about UDP, but you might not get it. Meanwhile, the real work is one native binary away.';
    if (/\b(rust|code|build|bug|error|compile)\b/.test(lower)) return 'For the build, start with cargo check --workspace and then the Windows cross-check. This preview is only the face; the crates are the muscle.';
    const replies = [
      'Understood. In the native build I would route that through the local intent router and show every step in the trace. Here I can demonstrate status, workspace modes, memory, and the safety interlock.',
      'A clean directive. The desktop build would take it from here; this preview stops at the planning layer. Try “coding mode” or “remember …” to see the HUD respond.',
      'Consider it queued. The browser preview simulates execution, so nothing on this machine has been touched. The safety gate is unchanged.',
      'I have the shape of it. Say “capabilities” to inspect the 51-tool native matrix, or “help” for the commands this preview can actually perform.',
      'Noted. The local model router would take that one; in this preview I can only simulate the hand-off. The trace will show each step as though it were live.',
    ];
    let sum = 0;
    for (let i = 0; i < text.length; i += 1) sum = (sum + text.charCodeAt(i) * (i + 3)) % 9973;
    return replies[sum % replies.length];
  }

  function runDirective(raw) {
    const text = raw.trim();
    if (!text) return;
    el.commandInput.value = '';
    if (state.micActive) toggleMic(false);

    state.runToken += 1;
    const token = state.runToken;
    addLog(text, 'user');
    const lower = text.toLowerCase().replace(/^kratos[\s,!.:-]+/, '').trim();

    // Commands that remain available even while halted.
    if (/^(help|\?)$/.test(lower)) {
      toast(helpText());
      return;
    }
    if (/^(status|report|systems?)$/.test(lower)) {
      const status = `Mode ${state.mode.toUpperCase()} · Lume ${state.lume} · loop 12 ms · ${state.memories.length} new memory ${state.memories.length === 1 ? 'fragment' : 'fragments'} · engine simulated`;
      toast(status);
      addLog(`Status · ${status}.`);
      return;
    }
    if (/^(capabilities|capability|caps|\/caps\/?|capability matrix)$/.test(lower)) {
      openCapabilities();
      toast('Capability matrix open. 51 native capabilities across seven domains; filter by Local, Needs setup, or Hardware.');
      return;
    }
    if (/^(clear( log)?|clear trace)$/.test(lower)) {
      clearLog();
      return;
    }
    if (/^(stop|halt|abort|freeze|red stop)$/.test(lower)) {
      stopEverything('Directive stop');
      return;
    }
    if (/^(resume|continue)$/.test(lower)) {
      if (isConfirmOpen()) {
        toast('Resume denied while a destructive confirmation is pending. Cancel it or complete the local interlock.');
        addLog('Resume denied · safety interlock is still pending.', 'warn');
        return;
      }
      setMode('idle');
      addLog('Session resumed by the operator.', 'ok');
      toast('Session resumed. I am listening.');
      return;
    }
    if (state.mode === 'halted' || isConfirmOpen()) {
      toast('The session is halted. Type “resume” to reopen the command channel, or clear the pending interlock first.');
      addLog('Directive ignored · session is fenced.', 'warn');
      return;
    }

    if (lower === 'voice' || lower === 'listen') {
      setMode('idle');
      toggleMic();
      return;
    }

    // Workspace modes.
    if (/\b(coding|code|work|dev|builder?) mode\b/.test(lower) || /^(coding|work) (setup|preset)$/.test(lower)) {
      runPreset(token, PRESETS.coding);
      return;
    }
    if (/\b(focus|deep work|quiet) mode\b/.test(lower)) {
      runPreset(token, PRESETS.focus);
      return;
    }
    if (/\b(content|creator|youtube|studio) (mode|setup|preset)\b/.test(lower)) {
      runPreset(token, PRESETS.content);
      return;
    }
    if (/\b(overdrive|gaming mode|chronos)\b/.test(lower)) {
      runPreset(token, PRESETS.overdrive);
      return;
    }
    if (/\b(war room|battle station)\b/.test(lower)) {
      runPreset(token, PRESETS.war);
      return;
    }
    if (/^(stealth|blackout|stealth mode|stealth blackout|blackout mode)$/.test(lower)) {
      setLume(0);
      addLog('Workspace matrix: stealth blackout engaged.', 'ok');
      return;
    }
    const lumeMatch = lower.match(/^(?:lume|brightness|luminance)\s*([0-3])$/);
    if (lumeMatch) {
      setLume(Number(lumeMatch[1]));
      return;
    }

    // Memory.
    const rememberMatch = text.match(/^remember(?:\s+that)?\s+(.+)$/i);
    if (rememberMatch) {
      const note = rememberMatch[1].trim().replace(/\s+/g, ' ');
      if (!note) return;
      state.memories.unshift(note);
      state.memories = state.memories.slice(0, 24);
      saveMemories();
      updateMemoryUI();
      addLog(`Cerebro: indexed “${note.length > 70 ? `${note.slice(0, 70)}…` : note}”.`, 'ok');
      toast(`Noted and indexed in Cerebro: “${note}”. In the desktop build this lands in the SQLite memory graph.`);
      return;
    }
    const recallMatch = lower.match(/^(recall|remember what|what do you remember|what did i say)(?:\s+(?:about|regarding|for))?(?:\s+(.*))?$/);
    if (recallMatch) {
      const term = (recallMatch[2] || '').trim();
      if (!state.memories.length) {
        toast('Cerebro is empty in this preview. Try “remember …” and I will keep it for this browser.');
        addLog('Cerebro recall returned no new fragments.');
        return;
      }
      const hits = term ? state.memories.filter((m) => m.toLowerCase().includes(term)) : state.memories;
      if (!hits.length) {
        toast(`No memory fragment matches “${term}”. The graph is small in this preview; try a broader term.`);
        addLog(`Cerebro recall · no match for “${term}”.`);
        return;
      }
      const extra = hits.length > 1 ? ` (+${hits.length - 1} more ${term ? 'matching ' : ''}in this preview)` : '';
      addLog(`Cerebro recall · ${hits.length} fragment${hits.length === 1 ? '' : 's'} surfaced.`, 'ok');
      toast(`From Cerebro: “${hits[0]}”${extra}.`);
      return;
    }

    // Simulated desktop primitives.
    if (/^(open|launch|start)\s+(.+)$/.test(text)) {
      const target = text.replace(/^(open|launch|start)\s+/i, '').trim();
      let safe = false;
      try {
        const u = new URL(target);
        safe = u.protocol === 'http:' || u.protocol === 'https:';
      } catch (_) { safe = true; }
      setMode('executing', { metric: '01', label: 'SIMULATED LAUNCH', sub: 'APP LAUNCHER' });
      addLog(`${safe ? 'Desktop motor' : 'Safety filter'} · ${safe ? 'would launch' : 'blocked non-web URL'} “${target}” (simulated).`, safe ? '' : 'warn');
      later(token, 700, () => {
        setMode('idle');
        toast(safe
          ? `Simulated launch: “${target}”. The native build would hand this to the OS launcher; this preview opens nothing.`
          : `Refused: “${target}” is not an http(s) URL. The desktop launcher only accepts web links or app names.`);
      });
      return;
    }

    const clickMatch = lower.match(/^click\s+(-?\d+)[,\s]+(-?\d+)$/);
    if (clickMatch) {
      setMode('executing', { metric: '01', label: 'SIMULATED STEP', sub: 'BÉZIER POINTER MOTOR' });
      addLog(`Pointer motor · would glide to (${clickMatch[1]}, ${clickMatch[2]}) and click (simulated).`);
      later(token, 650, () => {
        setMode('idle');
        toast(`Simulated click at ${clickMatch[1]}, ${clickMatch[2]}. In the native build the Bézier motor would take about 12 ms; no pointer moved here.`);
      });
      return;
    }

    if (/^type\s+.+/.test(text)) {
      const typed = text.replace(/^type\s+/i, '');
      setMode('executing', { metric: String(Math.min(99, typed.length)), label: 'CHARACTERS · PACED', sub: 'UNICODE TYPING' });
      addLog(`Keyboard motor · would type ${typed.length} characters (simulated).`);
      later(token, 700, () => {
        setMode('idle');
        toast(`Simulated typing of ${typed.length} characters. Nothing was sent to any window in this preview.`);
      });
      return;
    }

    const timeMatch = /^(time|what time is it|date|what day is it)$/.test(lower);
    if (timeMatch) {
      toast(`It is ${new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })} on ${WEEKDAYS[new Date().getDay()].toLowerCase()}, ${new Date().getDate()} ${MONTHS_LONG[new Date().getMonth()].toLowerCase()}.`);
      return;
    }

    // Destructive requests: hardware-gated confirmation, never executed from text.
    const danger = classifyDanger(lower);
    if (danger) {
      openConfirm(danger.title, danger.copy, text);
      toast(`${danger.title} requires local hardware confirmation. Typed or MCP input cannot arm or bypass the interlock.`);
      return;
    }

    // Open questions about the assistant.
    if (/^(hi|hello|hey|good (morning|evening|afternoon))(?:\s+kratos)?[.!]?$/.test(lower)) {
      setMode('thinking');
      later(token, 380, () => {
        setMode('idle');
        toast('At your service. The HUD is live, the session is local, and every destructive move still has to pass the interlock. What are we doing?');
      });
      return;
    }

    // General directive: show the reasoning state, then a composed reply.
    setMode('thinking', { metric: String(18 + Math.floor(Math.random() * 31)), sub: 'ROUTING INTENT' });
    addLog('Reasoning through the directive…');
    later(token, 620, () => {
      setMode('idle');
      toast(fallbackReply(text));
    });
  }

  function classifyDanger(lower) {
    if (/\b(delete|remove|wipe|erase|destroy|rm)\b/.test(lower) && /\b(files?|folders?|drive|disk|everything|desktop|documents?)\b/.test(lower)) {
      return {
        title: 'Delete files',
        copy: 'Deletion is irreversible without a recovery trail. Nothing is touched in this preview; in the desktop build the Recycle Bin path and the exact file list would be shown before arming.',
      };
    }
    if (/\b(shutdown|shut down|power off|reboot|restart (the )?(pc|computer|system))\b/.test(lower)) {
      return { title: 'Shut down computer', copy: 'Powering down ends the session and can discard unsaved work. A local confirmation is required.' };
    }
    if (/\bformat\b|\bdiskpart\b|\breg delete\b/.test(lower)) {
      return { title: 'Modify system storage', copy: 'Disk or registry commands can destroy data or break the boot path. The native engine never lets a model run this without a local hardware confirmation.' };
    }
    if (/\b(force[- ]push|git push -f|git push --force|git reset --hard)\b/.test(lower)) {
      return { title: 'Rewrite git history', copy: 'A force push or hard reset can erase commits. A local confirmation is required before the command leaves the machine.' };
    }
    if (/\brm\s+-rf\b|\bdel\s+\/[fq]\b|\bremove-item\b/.test(lower)) {
      return { title: 'Run destructive shell command', copy: 'The command matches a destructive pattern. In the desktop build it would be quoted in full on this glass pill and only a local confirmation could arm it.' };
    }
    return null;
  }

  /* ───────────────────────────── EVENTS ───────────────────────────── */

  el.commandForm.addEventListener('submit', (event) => {
    event.preventDefault();
    runDirective(el.commandInput.value);
  });

  el.stopBtn.addEventListener('click', () => stopEverything('Red Stop pill'));

  el.micBtn.addEventListener('click', () => toggleMic());
  el.clearLogBtn.addEventListener('click', clearLog);

  el.responseClose.addEventListener('click', hideToast);

  el.openCapabilitiesBtn.addEventListener('click', openCapabilities);
  el.closeCapabilitiesBtn.addEventListener('click', () => closeCapabilities());
  el.capabilityScrim.addEventListener('click', () => closeCapabilities());

  el.capabilitySearch.addEventListener('input', renderCapabilities);
  el.stateFilters.addEventListener('click', (event) => {
    const chip = event.target.closest('.filter-chip');
    if (!chip) return;
    state.filter = chip.dataset.filter || 'all';
    el.stateFilters.querySelectorAll('.filter-chip').forEach((c) => c.classList.toggle('is-active', c === chip));
    renderCapabilities();
  });

  el.modelButton.addEventListener('click', () => {
    const open = el.modelMenu.hidden;
    setModelMenu(open);
    if (open) el.modelMenu.querySelector('li[aria-selected="true"]')?.focus();
  });
  el.modelMenu.addEventListener('click', (event) => {
    const item = event.target.closest('li[role="option"]');
    if (item) selectModel(item);
  });
  el.modelMenu.addEventListener('keydown', (event) => {
    const item = event.target.closest('li[role="option"]');
    if (!item) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      selectModel(item);
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const items = Array.from(el.modelMenu.querySelectorAll('li'));
      const idx = items.indexOf(item);
      const next = items[(idx + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length];
      next?.focus();
    }
  });

  el.playBtn.addEventListener('click', togglePlay);

  el.stageOneBtn.addEventListener('click', armStageOne);
  el.holdConfirmBtn.addEventListener('pointerdown', beginHold);
  el.holdConfirmBtn.addEventListener('pointerup', () => abortHold(true));
  el.holdConfirmBtn.addEventListener('pointercancel', () => abortHold(true));
  el.holdConfirmBtn.addEventListener('pointerleave', () => abortHold(true));
  el.holdConfirmBtn.addEventListener('keydown', beginHold);
  el.holdConfirmBtn.addEventListener('keyup', (event) => {
    if (event.key === ' ' || event.key === 'Enter') abortHold(true);
  });
  el.stageTwoBtn.addEventListener('click', executeConfirmed);
  el.cancelConfirmBtn.addEventListener('click', () => {
    closeConfirm(true);
    setMode('idle');
    toast('Cancelled. Nothing was touched.');
    el.commandInput.focus();
  });

  document.addEventListener('pointerdown', (event) => {
    if (!el.modelMenu.hidden && !el.modelSelect.contains(event.target)) setModelMenu(false);
  });

  document.addEventListener('keydown', (event) => {
    const target = event.target;
    const typing = target instanceof HTMLElement && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT' || target.isContentEditable);
    const key = event.key.toLowerCase();

    if (event.key === 'Escape') {
      handleEscape();
      return;
    }
    if (state.sheetOpen && event.key === 'Tab') {
      trapSheetFocus(event);
      return;
    }
    if ((event.altKey && event.code === 'Space') || ((event.ctrlKey || event.metaKey) && key === 'k')) {
      if (state.sheetOpen) closeCapabilities(false);
      event.preventDefault();
      el.commandInput.focus();
      el.commandInput.select();
      return;
    }
    if (key === '/' && !typing && !state.sheetOpen) {
      event.preventDefault();
      openCapabilities();
    }
  });

  /* ───────────────────────────── BOOT ───────────────────────────── */

  function init() {
    buildInstrument();
    initStarfield();
    updateClock();
    window.setInterval(updateClock, 1000);

    setLume(2, false);
    setMode('idle');
    updateMemoryUI();
    updateTelemetry();
    window.setInterval(updateTelemetry, reduceMotion.matches ? 4200 : 1700);

    renderCapabilities();
    applyPlayback();

    addLog('Core online · 51 native capabilities registered.', 'ok');
    addLog('Cerebro memory graph mounted · local only.');
    addLog('HUD standing by. Type help or press Alt+Space.');
  }

  init();
})();

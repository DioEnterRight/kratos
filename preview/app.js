/* ==========================================================================
   KRATOS · app.js — showcase runtime
   One event bus, one requestAnimationFrame loop, spring physics, a frame-budget
   quality governor, the liquid-glass optics (pointer specular + Chromium SDF
   edge refraction), simulated telemetry/levels, the six-mode state machine,
   captions, the live action feed, timers/reminders and a reflex intent engine
   that mirrors what the native KRATOS does. Everything is simulated: this page
   never opens a microphone, a socket or the desktop.
   window.KRATOS is shared with holo.js, hud-extension.js, wires.js and
   hud-chrome.js (loaded after this file, in that order).
   ========================================================================== */

(() => {
  'use strict';

  /* ───────────────────────── capability registry (generated) ─────────────────────────
     Byte-identical to `kratos capabilities --preview-js`; the Rust test
     `preview_registry_is_in_sync` fails the build when they drift. */

  const CAPABILITIES = [
    { id: 'self_evolution', name: 'Self-evolution', group: 'Autonomy & evolution', summary: 'Run and author fuel-limited WebAssembly tool plugins in the Prometheus sandbox.', setup: 'Local', usage: 'list | run {plugin, input} | call {plugin, function, args:[numbers]} | create {name, wat} | delete {name}' },
    { id: 'chronos_predictive', name: 'Predictive context', group: 'Autonomy & evolution', summary: 'Watch the foreground app, track focus streaks and switch to a fast power plan for heavy apps, then back to yours.', setup: 'Local', usage: 'status | overdrive {on: bool} | history' },
    { id: 'gesture_control', name: 'Gesture control', group: 'Autonomy & evolution', summary: 'On-demand camera gestures (swipe, wave) mapped to media and volume; the camera is released after every scan.', setup: 'Hardware', usage: 'scan {seconds?, apply?: bool, camera?}' },
    { id: 'cerebro_memory', name: 'Memory graph', group: 'Autonomy & evolution', summary: 'Embedded SQLite FTS5 plus 384-D vector and entity-graph recall.', setup: 'Local', usage: 'remember {content, kind?, importance?} | recall {query, limit?} | recent | links {query} | pin|unpin {id} | forget {id | query} | forget_all | mode {mode?: long_term|short_term|off} | off_record | stats | prune' },
    { id: 'iot_overlord', name: 'Smart home', group: 'Autonomy & evolution', summary: 'Home Assistant scenes and services: coding cyan, crimson alert, amber focus, stealth.', setup: 'Needs setup', usage: 'scene {name} | service {domain, service, entity_id} | list' },
    { id: 'voice_matrix', name: 'Voice matrix', group: 'Interface & voice', summary: 'Executive DSP voice presets and native speech synthesis routing.', setup: 'Local', usage: 'speak {text} | preset {name: executive|tactical|warm|bypass} | presets | voices' },
    { id: 'screen_processor', name: 'Screen understanding', group: 'Interface & voice', summary: 'Capture the display without the HUD, read it with local Windows OCR or a vision model.', setup: 'Local', usage: 'capture {monitor?} | ocr | describe {prompt?, monitor?} | active' },
    { id: 'desktop_control', name: 'Desktop control', group: 'Desktop & workstation', summary: 'Bézier pointer motor, paced typing, shortcuts and window management.', setup: 'Local', usage: 'act {action} | move {x, y, motion?: human|instant} | click {x, y, button?} | type {text} | hotkey {keys:[..]} | windows | focus|minimize|maximize|restore|close {title} | tile {title, zone} | this {verb: what|close|minimize|maximize|restore|focus|open|copy|delete|move, to?: other_screen} (what the user pointed at when saying this/that/there) | cursor | ui_snapshot {max?} | ui_act {id|name, action?: click|invoke|type|set_value|toggle|select|expand|collapse|scroll|focus, text?} | ui_show {id|name, action?, text?, label?} | do_it | draw {shape: circle|box|arrow|underline|highlight|text|stroke, target? | x, y.., color?, label?, text?, hold?} or {shapes:[..]} | clear_drawing | app_action {app, action, params?} | app_actions {app?} | ui_connector_build {app, max_steps?} | ui_connector_list | ui_connector_enable|ui_connector_disable|ui_connector_remove {app} | throw {screen?} (move the front window to the next screen)' },
    { id: 'clipboard_control', name: 'Smart clipboard', group: 'Desktop & workstation', summary: 'Clipboard read/write, a history of what KRATOS copied, and text transforms.', setup: 'Local', usage: 'read | write {text} | history {limit?} | transform {kind: uppercase|lowercase|title_case|trim|pretty_json|base64|unbase64|url_encode|url_decode|slug|sort_lines|dedupe|count}' },
    { id: 'file_controller', name: 'File operations', group: 'Files & knowledge', summary: 'List, search, organise with undo, copy, move and recycle files safely.', setup: 'Local', usage: 'list {path} | search {query, root?} | organize {path?, dry_run?} | undo | trash {path} | restore {name} | trash_list | empty_trash | open {path} | reveal {path} | mkdir {path} | copy {from, to} | move {from, to}' },
    { id: 'file_processor', name: 'File processing', group: 'Files & knowledge', summary: 'Hash, inspect, de-duplicate and preview text and image metadata.', setup: 'Local', usage: 'hash {path} | info {path} | preview {path} | duplicates {root} | resize_image {path, max_edge, out?}' },
    { id: 'open_app', name: 'App launcher', group: 'Desktop & workstation', summary: 'Launch applications, Start Menu shortcuts and documents by spoken name.', setup: 'Local', usage: 'open {app, args?} | list {query?} | close {app} (asks it; never loses work) | force_close {app}' },
    { id: 'process_manager', name: 'Process manager', group: 'Desktop & workstation', summary: 'Inspect resource-heavy processes and end tasks behind a local confirmation.', setup: 'Local', usage: 'list {limit?, sort?: cpu|memory} | find {name} | kill {pid|name}' },
    { id: 'system_monitor', name: 'System monitor', group: 'Desktop & workstation', summary: 'CPU, memory, network throughput, uptime and storage telemetry.', setup: 'Local', usage: 'snapshot | disks' },
    { id: 'system_command', name: 'System command', group: 'Desktop & workstation', summary: 'Run shell commands only after local hardware-gated confirmation.', setup: 'Local', usage: 'run {command, cwd?}' },
    { id: 'power_controls', name: 'Power controls', group: 'Desktop & workstation', summary: 'Power plans, a trim of KRATOS own memory, battery status, lock and confirmed sleep, restart or shutdown.', setup: 'Local', usage: 'plan {performance: bool} | trim | battery | lock | sleep | restart | shutdown | cancel_shutdown' },
    { id: 'audio_matrix', name: 'Audio matrix', group: 'Interface & voice', summary: 'Precise master volume, mute and presets through Windows Core Audio.', setup: 'Local', usage: 'get | set {percent} | up {step?} | down {step?} | mute | unmute | toggle_mute | preset {name: silent|quiet|focus|normal|loud|max} | devices' },
    { id: 'media_controller', name: 'Media controls', group: 'Web & media', summary: 'Play, pause, skip and now-playing through native media keys and Windows media sessions.', setup: 'Local', usage: 'play_pause | next | previous | stop | now_playing' },
    { id: 'weather_report', name: 'Weather report', group: 'Web & media', summary: 'Open-Meteo current conditions and short forecast for your place.', setup: 'Local', usage: 'now {place?}' },
    { id: 'web_search', name: 'Web search', group: 'Web & media', summary: 'Search with SearXNG, Brave or keyless DuckDuckGo HTML.', setup: 'Local', usage: '{query, limit?} | open {query}' },
    { id: 'web_autopilot', name: 'Web autopilot', group: 'Web & media', summary: 'Drive a Chromium tab over the DevTools Protocol: navigate, click, type, read.', setup: 'Local', usage: 'launch | navigate {url} | click {selector} | type {selector, text} | read {selector?} | eval {script} | screenshot | title | login {site?}' },
    { id: 'browser_control', name: 'Browser control', group: 'Web & media', summary: 'Open URLs, list CDP targets and evaluate page scripts in a debugging browser.', setup: 'Local', usage: 'open {url} | tabs | eval {expression} | close_tab {id}' },
    { id: 'youtube_video', name: 'YouTube control', group: 'Web & media', summary: 'Open YouTube searches or play the top result in the default browser.', setup: 'Local', usage: 'search {query} | play {query} | open {url}' },
    { id: 'video_player', name: 'Video player', group: 'Web & media', summary: 'Open a local video in the system player and reopen the last one.', setup: 'Local', usage: 'play {path} | recent | resume' },
    { id: 'meeting_scribe', name: 'Meeting scribe', group: 'Web & media', summary: 'Timestamped notes you dictate, microphone recording on request and transcription by a Whisper server.', setup: 'Needs setup', usage: 'start {title} | note {text} | stop | record {seconds} | transcribe {path}' },
    { id: 'code_helper', name: 'Coding copilot', group: 'Desktop & workstation', summary: 'Inspect repositories: find risky markers and leaked keys.', setup: 'Local', usage: 'scan {path?} | markers {path?}' },
    { id: 'dev_agent', name: 'Dev agent', group: 'Desktop & workstation', summary: 'Run test, build and lint commands in a project and summarise failures.', setup: 'Local', usage: 'detect {path?} | test {path?} | build {path?} | lint {path?}' },
    { id: 'git_sentinel', name: 'Git sentinel', group: 'Desktop & workstation', summary: 'Branch, dirty-state, recent-commit and diff summaries for a repository.', setup: 'Local', usage: 'status {path?} | log {path?, n?} | diff {path?} | branches {path?} | scan' },
    { id: 'workspace_recall', name: 'Workspace recall', group: 'Files & knowledge', summary: 'Recall recent and remembered projects with their branch and uncommitted work.', setup: 'Local', usage: 'recent | remember {path, note?} | continue' },
    { id: 'workspace_matrix', name: 'Workspace matrix', group: 'Autonomy & evolution', summary: 'Mood presets that arrange apps, folders, pages, audio and lighting in one step.', setup: 'Local', usage: 'list | apply {name} | desk_save {name} | desk_open {name, minimize_others?} | desks | desk_delete {name} | desk_back | cloak (windows away, sound muted, media paused, alerts held) | uncloak' },
    { id: 'war_room', name: 'War room', group: 'Desktop & workstation', summary: 'Tile windows across displays, switch to overdrive and arm telemetry in one move.', setup: 'Local', usage: 'engage | tile {layout?: grid|columns} | monitors' },
    { id: 'macro_protocol', name: 'Macro protocol', group: 'Autonomy & evolution', summary: 'Record and replay capability chains, and routines that run them on a schedule or when something happens (app, battery, charger, Wi-Fi, USB, headphones, idle, unlock, folder), and long tasks: durable step plans that watch the screen for hours and survive a restart.', setup: 'Local', usage: 'record {name, steps:[{id, args}]} | list | show {name} | run {name} | delete {name} | routine_add {text | trigger:{kind,…}, steps:[{kind: capability|say|directive,…}], name?} | routines | routine_run|routine_pause|routine_resume|routine_delete {id|name} | plan_create {goal, steps:[{key?, kind: capability|directive|say|watch_until, after?:[keys], …}], max_minutes?, max_iterations?} | plans | plan_status|plan_cancel {id} | plan_resolve {id, step, as: done|retry|skip} | rewind {scope?: last|minutes|steps|all, n?} (undo what you changed) | changes | receipt (prove what you did) | history_clear | playbooks | playbook_delete {id?} | playbook_reject' },
    { id: 'quick_timer', name: 'Quick timer', group: 'Desktop & workstation', summary: 'Start, check and cancel lightweight session timers.', setup: 'Local', usage: 'start {seconds|duration, label?} | list | cancel {id|label?}' },
    { id: 'reminder', name: 'Reminder', group: 'Files & knowledge', summary: 'Persistent due-date reminders that feed the boot briefing and watcher.', setup: 'Local', usage: 'add {text (with time phrase) | text, when} | list | done {id} | snooze {id, minutes?}' },
    { id: 'proactive', name: 'Proactive briefing', group: 'Autonomy & evolution', summary: 'Briefings plus proactive alerts: battery, disk, temperature, network, headset battery, meetings and finished tasks, with quiet hours and do-not-disturb.', setup: 'Local', usage: 'briefing | alerts | alert {kind, on} | dnd {on} | watch {pid|name} | heartbeat' },
    { id: 'network_auditor', name: 'Network auditor', group: 'Network & security', summary: 'Listening sockets from the OS table, HTTPS reachability and local port checks.', setup: 'Local', usage: 'audit {url?} | check {host, port}' },
    { id: 'network_scanner', name: 'Network scanner', group: 'Network & security', summary: 'Devices on the local subnet: port probe plus the neighbour (ARP) table.', setup: 'Local', usage: 'scan {subnet?, ports?} | arp' },
    { id: 'airspace_sentinel', name: 'Wireless airspace', group: 'Network & security', summary: 'Nearby Wi-Fi networks, signal and security via the native Windows WLAN API.', setup: 'Hardware', usage: 'scan' },
    { id: 'sentry_protocol', name: 'Security sentry', group: 'Network & security', summary: 'Camera motion sentry with pictures and cooldown; says so when the camera goes blind; Telegram alerts when switched on.', setup: 'Hardware', usage: 'arm {minutes?, threshold?} | disarm | status | check' },
    { id: 'biometric_sentinel', name: 'Camera view check', group: 'Network & security', summary: 'Compare the camera view with a saved one (not face recognition) or describe what it shows.', setup: 'Hardware', usage: 'capture | enroll {name} | verify {name?} | describe' },
    { id: 'background_monitor', name: 'Background watchdog', group: 'Network & security', summary: 'Find noisy background processes and report resource outliers.', setup: 'Local', usage: 'scan' },
    { id: 'send_message', name: 'Messaging', group: 'Integrations', summary: 'Send Telegram messages or WhatsApp Web bridge payloads from configured credentials.', setup: 'Needs setup', usage: 'telegram {text, chat_id?} | whatsapp {to, text}' },
    { id: 'connectors', name: 'Connectors', group: 'Integrations', summary: 'Gmail, Google Calendar and Drive, GitHub, Spotify, any MCP server (stdio or HTTP with OAuth) and API connectors built from a website you approve; connected tools also appear as server__tool; writes need the local confirmation.', setup: 'Needs setup', usage: 'status | tools {server?} | call {tool, args} | more {page} | inbox | agenda {range?: today|tomorrow|week} | catalog | connect {name} | sign_in {name} | sign_out {name} | disconnect {name} | resources {server} | build {site, max_attempts?, max_seconds?, signin_secs?, name?} | custom | custom_show {name} | custom_enable {name} | custom_disable {name} | custom_remove {name}' },
    { id: 'omni_telepathy', name: 'Omni relay', group: 'Integrations', summary: 'Long-poll the Telegram bot for remote commands from allow-listed users.', setup: 'Needs setup', usage: 'status | poll | enable | disable' },
    { id: 'cloud_watchtower', name: 'Cloud watchtower', group: 'Integrations', summary: 'Probe saved endpoints with timed HTTPS requests when asked and report status and latency.', setup: 'Local', usage: 'probe {urls:[..]} | add {url} | remove {url} | list | check' },
    { id: 'flight_finder', name: 'Travel scout', group: 'Integrations', summary: 'Build flight/hotel search links and remember travel constraints.', setup: 'Local', usage: 'search {from, to, date?, return_date?, adults?} | hotels {city, checkin?, checkout?} | remember {note}' },
    { id: 'drone_swarm', name: 'Drone swarm', group: 'Integrations', summary: 'Fan out read-only tasks to parallel worker threads and merge their reports.', setup: 'Local', usage: 'run {tasks:[{id, args}]}' },
    { id: 'android_bridge', name: 'Android bridge', group: 'Integrations', summary: 'Developer route to an Android device on a USB cable (adb). For the owner\'s own phone use phone_link.', setup: 'Hardware', usage: 'devices | notifications | screenshot | tap {x, y} | text {text} | key {code} | open {url} | battery' },
    { id: 'phone_link', name: 'Phone link', group: 'Integrations', summary: 'Your own paired phone over your network. It works inside the apps of an Android phone: reads its screen, taps, types, scrolls. Also: notify, speak, ring, open links and apps, torch, clipboard, battery, volume, timers, alarms, dialer. "On my phone" and "in mobile" always mean this, never the PC.', setup: 'Needs setup', usage: 'devices | notify {title?, text} | say {text} | ring {on?} | open_url {url} | open_app {name} | torch {on?} | clip_set {text?: default the PC clipboard} | clip_get | battery | volume {level} | timer {seconds, label?} | alarm {hour, minute, label?} | dial {number} | pair | unpair {name} | screen: what the phone shows, as a numbered list | tap {n, or text, or x and y 0..1000} | long_press {same} | type {text, n?: field, add?: keep what is there, enter?} | scroll {direction, n?} | back | home | recents; every step answers with the new screen, use the numbers of the last one; phone: "name" picks one phone' },
    { id: 'game_updater', name: 'Game updater', group: 'Integrations', summary: 'Find Steam/Epic clients and installed games and open their update queues.', setup: 'Local', usage: 'scan | update {app?}' },
    { id: 'purge_protocol', name: 'Purge protocol', group: 'Autonomy & evolution', summary: 'Dry-run and confirmed cleanup of stale files in user temp folders.', setup: 'Local', usage: 'scan {days?} | purge {days?}' },
    { id: 'system_utility', name: 'System utility', group: 'Desktop & workstation', summary: 'Hostname, OS, CPU, disk usage, environment names, locale and PATH diagnostics.', setup: 'Local', usage: 'info | path_check' },
    { id: 'computer_settings', name: 'Computer settings', group: 'Desktop & workstation', summary: 'Brightness, dark/light mode, Wi-Fi and Bluetooth radios, mic mute, do-not-disturb, and native Settings pages.', setup: 'Local', usage: 'open {page} | list | brightness {percent|direction} | theme {mode: dark|light|toggle} | wifi {on} | bluetooth {on} | mic {mute?} | dnd {on?} | audio_device {name?}' },
  ];

  /* ───────────────────────── utilities ───────────────────────── */

  const $ = (id) => document.getElementById(id);
  const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
  const lerp = (a, b, t) => a + (b - a) * t;
  const rand = (lo, hi) => lo + Math.random() * (hi - lo);
  const pick = (list) => list[Math.floor(Math.random() * list.length)];
  const pad2 = (n) => String(Math.floor(n)).padStart(2, '0');
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const clockText = (secs) => {
    const s = Math.max(0, Math.round(secs));
    const h = Math.floor(s / 3600);
    return h > 0 ? `${h}:${pad2((s % 3600) / 60)}:${pad2(s % 60)}` : `${pad2(s / 60)}:${pad2(s % 60)}`;
  };
  const iconHtml = (name, cls = 'icon') => `<svg class="${cls}" aria-hidden="true"><use href="#${name}"/></svg>`;
  // Drop an entrance class after the first paint (rAF pair), with a timer fallback for throttled tabs.
  const enter = (el, cls = 'is-new') => {
    const done = () => el.classList.remove(cls);
    requestAnimationFrame(() => requestAnimationFrame(done));
    setTimeout(done, 140);
  };
  const util = { $, clamp, lerp, rand, pick, pad2, esc, wait, clockText, iconHtml, enter };

  const mq = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null;
  const motion = { query: mq, reduced: !!(mq && mq.matches) };
  if (mq && typeof mq.addEventListener === 'function') mq.addEventListener('change', () => { motion.reduced = mq.matches; });

  /* ───────────────────────── spring ───────────────────────── */

  class Spring {
    constructor(value = 0, { stiffness = 170, damping = 26, mass = 1, precision = 0.0004 } = {}) {
      this.value = value;
      this.target = value;
      this.velocity = 0;
      this.k = stiffness;
      this.c = damping;
      this.m = mass;
      this.precision = precision;
    }

    set(target) {
      this.target = target;
      return this;
    }

    snap(value) {
      this.value = value;
      this.target = value;
      this.velocity = 0;
      return this;
    }

    impulse(v) {
      this.velocity += v;
      return this;
    }

    get settled() {
      return Math.abs(this.velocity) < this.precision && Math.abs(this.target - this.value) < this.precision;
    }

    step(dt) {
      if (this.settled) {
        this.value = this.target;
        this.velocity = 0;
        return this;
      }
      let remaining = Math.min(dt, 0.1);
      while (remaining > 1e-6) {
        const h = Math.min(remaining, 1 / 240);
        const force = -this.k * (this.value - this.target) - this.c * this.velocity;
        this.velocity += (force / this.m) * h;
        this.value += this.velocity * h;
        remaining -= h;
      }
      return this;
    }
  }

  /* ───────────────────────── event bus (mirrors KratosEvent) ───────────────────────── */

  const bus = (() => {
    const map = new Map();
    return {
      on(name, fn) {
        if (!map.has(name)) map.set(name, new Set());
        map.get(name).add(fn);
        return () => map.get(name).delete(fn);
      },
      emit(evt) {
        for (const key of [evt.event, '*']) {
          const set = map.get(key);
          if (!set) continue;
          for (const fn of [...set]) {
            try {
              fn(evt);
            } catch (err) {
              console.error('[kratos bus]', evt.event, err);
            }
          }
        }
      },
    };
  })();

  /* ───────────────────────── the single rAF loop + quality governor ───────────────────────── */

  const quality = { tier: 3, auto: true };
  const QUALITY_LABEL = ['LITE', 'BALANCED', 'HIGH', 'ULTRA'];

  function setQuality(tier, auto) {
    const next = clamp(Math.round(tier), 0, 3);
    if (auto !== undefined) quality.auto = auto;
    const changed = next !== quality.tier;
    quality.tier = next;
    document.documentElement.dataset.quality = String(next);
    $('qualityValue').textContent = quality.auto ? 'AUTO' : QUALITY_LABEL[next];
    if (changed) bus.emit({ event: 'quality', tier: next, auto: quality.auto });
  }

  const loop = (() => {
    const tasks = new Set();
    const history = new Float32Array(90);
    const stats = { fps: 60, frameMs: 16.7, history, cursor: 0 };
    let raf = 0;
    let last = 0;
    let windowFrames = 0;
    let windowTime = 0;
    let goodWindows = 0;
    let lastDowngrade = 0;

    function govern(now) {
      const fps = windowFrames / windowTime;
      stats.fps = fps;
      windowFrames = 0;
      windowTime = 0;
      if (!quality.auto) return;
      if (fps < 48 && quality.tier > 0) {
        setQuality(quality.tier - 1);
        lastDowngrade = now;
        goodWindows = 0;
      } else if (fps > 57) {
        goodWindows += 1;
        if (goodWindows >= 4 && quality.tier < 3 && now - lastDowngrade > 12000) {
          setQuality(quality.tier + 1);
          goodWindows = 0;
        }
      } else {
        goodWindows = 0;
      }
    }

    function tick(now) {
      raf = requestAnimationFrame(tick);
      const raw = last ? (now - last) / 1000 : 1 / 60;
      last = now;
      const dt = Math.min(raw, 0.1);
      stats.frameMs = raw * 1000;
      history[stats.cursor] = stats.frameMs;
      stats.cursor = (stats.cursor + 1) % history.length;
      windowFrames += 1;
      windowTime += raw;
      if (windowTime >= 1.5) govern(now);
      for (const task of tasks) {
        let step = dt;
        if (task.fps > 0) {
          task.acc += dt;
          if (task.acc < 1 / task.fps) continue;
          step = Math.min(task.acc, 0.25);
          task.acc = 0;
        }
        try {
          task.fn(step, now);
        } catch (err) {
          console.error('[kratos loop]', task.name, err);
          tasks.delete(task);
        }
      }
    }

    function start() {
      if (!raf && !document.hidden) {
        last = 0;
        raf = requestAnimationFrame(tick);
      }
    }

    function stop() {
      cancelAnimationFrame(raf);
      raf = 0;
    }

    document.addEventListener('visibilitychange', () => (document.hidden ? stop() : start()));

    return {
      stats,
      add(fn, { name = 'task', fps = 0 } = {}) {
        const task = { fn, name, fps, acc: 0 };
        tasks.add(task);
        start();
        return () => tasks.delete(task);
      },
    };
  })();

  /* ───────────────────────── shared state ───────────────────────── */

  const levels = { input: 0, output: 0, spectrum: new Float32Array(64) };
  const state = {
    mode: 'idle',
    halted: false,
    speak: true,
    voice: false,
    booted: false,
    epoch: 0,
    volume: 42,
    muted: false,
    telemetry: null,
    pending: null,
    memories: 1284,
  };

  const K = { bus, loop, Spring, levels, state, quality, motion, util, capabilities: CAPABILITIES, setQuality };
  window.KRATOS = K;

  /* ───────────────────────── liquid glass optics ───────────────────────── */

  const glass = (() => {
    const defs = $('lgFilters').querySelector('defs');
    const brands = (navigator.userAgentData && navigator.userAgentData.brands) || [];
    const chromium = brands.some((b) => /Chromium|Google Chrome|Microsoft Edge|Opera/.test(b.brand));
    const surfaces = [];
    const pointer = { x: -9999, y: -9999, seen: 0 };
    let refraction = false;

    document.querySelectorAll('.glass').forEach((node, index) => {
      const optics = document.createElement('span');
      optics.className = 'lg-optics';
      optics.setAttribute('aria-hidden', 'true');
      node.appendChild(optics);
      surfaces.push({ node, optics, id: `lg-sdf-${index}`, rect: null, w: 0, h: 0, lx: 22, ly: 0, spec: 0.55, built: '' });
    });

    // Rounded-rect signed distance → edge normal map. R/G encode the inward pull so
    // the backdrop bends like a thick lens at the rim and stays flat in the middle.
    function normalMap(w, h, radius, bezel) {
      const scale = w * h > 360000 ? 0.35 : 0.5;
      const cw = Math.max(8, Math.round(w * scale));
      const ch = Math.max(8, Math.round(h * scale));
      const canvas = document.createElement('canvas');
      canvas.width = cw;
      canvas.height = ch;
      const g = canvas.getContext('2d');
      const img = g.createImageData(cw, ch);
      const d = img.data;
      const r = Math.min(radius * scale, cw / 2, ch / 2);
      const b = Math.max(2, bezel * scale);
      const hx = cw / 2 - r;
      const hy = ch / 2 - r;
      for (let y = 0; y < ch; y += 1) {
        const py = y + 0.5 - ch / 2;
        const qy = Math.abs(py) - hy;
        for (let x = 0; x < cw; x += 1) {
          const px = x + 0.5 - cw / 2;
          const qx = Math.abs(px) - hx;
          const ox = Math.max(qx, 0);
          const oy = Math.max(qy, 0);
          const depth = r - (Math.min(Math.max(qx, qy), 0) + Math.hypot(ox, oy));
          let nx = 0;
          let ny = 0;
          let m = 0;
          if (depth > 0 && depth < b) {
            if (qx > 0 && qy > 0) {
              const len = Math.hypot(ox, oy) || 1;
              nx = (ox / len) * Math.sign(px);
              ny = (oy / len) * Math.sign(py);
            } else if (qx > qy) {
              nx = Math.sign(px);
            } else {
              ny = Math.sign(py);
            }
            const t = 1 - depth / b;
            m = t * t * (3 - 2 * t);
          }
          const i = (y * cw + x) * 4;
          d[i] = 128 - nx * m * 127;
          d[i + 1] = 128 - ny * m * 127;
          d[i + 2] = 128;
          d[i + 3] = 255;
        }
      }
      g.putImageData(img, 0, 0);
      return canvas.toDataURL('image/png');
    }

    function channel(name, scale, matrix) {
      return `<feDisplacementMap in="SourceGraphic" in2="map" scale="${scale.toFixed(1)}" xChannelSelector="R" yChannelSelector="G" result="d${name}"/>`
        + `<feColorMatrix in="d${name}" type="matrix" values="${matrix}" result="${name}"/>`;
    }

    function build(s) {
      const w = Math.round(s.w);
      const h = Math.round(s.h);
      if (w < 24 || h < 24) return;
      const key = `${w}x${h}`;
      if (s.built === key) return;
      s.built = key;
      const style = getComputedStyle(s.node);
      const radius = parseFloat(style.borderTopLeftRadius) || 20;
      const hero = s.node.dataset.glass === 'hero';
      const bezel = clamp(Math.min(w, h) * 0.16, 10, hero ? 30 : 22);
      const strength = hero ? 34 : 24;
      const url = normalMap(w, h, radius, bezel);
      let filter = document.getElementById(s.id);
      if (!filter) {
        defs.insertAdjacentHTML('beforeend', `<filter id="${s.id}"></filter>`);
        filter = document.getElementById(s.id);
      }
      filter.setAttribute('x', '0');
      filter.setAttribute('y', '0');
      filter.setAttribute('width', String(w));
      filter.setAttribute('height', String(h));
      filter.setAttribute('filterUnits', 'userSpaceOnUse');
      filter.setAttribute('primitiveUnits', 'userSpaceOnUse');
      filter.setAttribute('color-interpolation-filters', 'sRGB');
      filter.innerHTML = `<feImage href="${url}" x="0" y="0" width="${w}" height="${h}" preserveAspectRatio="none" result="map"/>`
        + channel('r', strength, '1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0')
        + channel('g', strength * 0.9, '0 0 0 0 0 0 1 0 0 0 0 0 0 0 0 0 0 0 1 0')
        + channel('b', strength * 0.8, '0 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 0 0 1 0')
        + '<feBlend in="r" in2="g" mode="screen" result="rg"/><feBlend in="rg" in2="b" mode="screen"/>';
      if (refraction) apply(s);
    }

    function apply(s) {
      if (refraction && s.built) {
        s.node.style.setProperty('--lg-backdrop', `url(#${s.id}) blur(var(--g-blur)) saturate(var(--glass-sat)) brightness(var(--glass-bright))`);
      } else {
        s.node.style.removeProperty('--lg-backdrop');
      }
    }

    function syncRefraction() {
      const want = chromium && quality.tier >= 2;
      if (want === refraction) return;
      refraction = want;
      surfaces.forEach(apply);
    }

    function measure() {
      for (const s of surfaces) s.rect = s.node.getBoundingClientRect();
    }

    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver((entries) => {
      for (const entry of entries) {
        const s = surfaces.find((item) => item.node === entry.target);
        if (!s) continue;
        const box = entry.borderBoxSize && entry.borderBoxSize[0];
        s.w = box ? box.inlineSize : entry.target.offsetWidth;
        s.h = box ? box.blockSize : entry.target.offsetHeight;
        if (chromium) {
          clearTimeout(s.timer);
          s.timer = setTimeout(() => build(s), 180);
        }
      }
      measure();
    }) : null;
    surfaces.forEach((s) => ro && ro.observe(s.node));

    window.addEventListener('pointermove', (e) => {
      pointer.x = e.clientX;
      pointer.y = e.clientY;
      pointer.seen = performance.now();
    }, { passive: true });
    window.addEventListener('resize', measure, { passive: true });
    window.addEventListener('scroll', measure, { passive: true, capture: true });
    setInterval(measure, 1500);
    bus.on('quality', syncRefraction);

    let t = 0;
    loop.add((dt) => {
      t += dt;
      const idle = performance.now() - pointer.seen > 2500;
      for (const s of surfaces) {
        const r = s.rect;
        if (!r || r.width === 0) continue;
        let lx;
        let ly;
        let spec;
        if (idle || motion.reduced) {
          lx = 22 + (motion.reduced ? 0 : Math.sin(t * 0.35 + r.left * 0.01) * 18);
          ly = 0;
          spec = 0.5;
        } else {
          lx = clamp(((pointer.x - r.left) / r.width) * 100, -25, 125);
          ly = clamp(((pointer.y - r.top) / r.height) * 100, -40, 140);
          const dx = Math.max(r.left - pointer.x, 0, pointer.x - r.right);
          const dy = Math.max(r.top - pointer.y, 0, pointer.y - r.bottom);
          spec = 0.42 + 0.4 * clamp(1 - Math.hypot(dx, dy) / 420, 0, 1);
        }
        if (Math.abs(lx - s.lx) < 0.4 && Math.abs(ly - s.ly) < 0.4 && Math.abs(spec - s.spec) < 0.01) continue;
        s.lx = lerp(s.lx, lx, 0.35);
        s.ly = lerp(s.ly, ly, 0.35);
        s.spec = lerp(s.spec, spec, 0.25);
        const fx = clamp((s.lx - 50) / 50, -1, 1) * -1.1;
        const fy = clamp((s.ly - 50) / 50, -1, 1) * -1.4;
        const o = s.optics.style;
        o.setProperty('--lx', `${s.lx.toFixed(1)}%`);
        o.setProperty('--ly', `${s.ly.toFixed(1)}%`);
        o.setProperty('--spec', s.spec.toFixed(3));
        o.setProperty('--fx', `${fx.toFixed(2)}px`);
        o.setProperty('--fy', `${fy.toFixed(2)}px`);
      }
    }, { name: 'glass', fps: 45 });

    syncRefraction();
    return { surfaces, measure, get refraction() { return refraction; } };
  })();
  K.glass = glass;

  /* ───────────────────────── simulated audio levels ───────────────────────── */

  const voiceActivity = { input: 0, output: 0 };
  {
    let t = 0;
    const bins = levels.spectrum;
    loop.add((dt) => {
      t += dt;
      const syll = (rate, off) => {
        const s = 0.5 + 0.5 * Math.sin(t * Math.PI * 2 * rate + Math.sin(t * 1.3 + off) * 2.2);
        const pause = Math.sin(t * 0.9 + off) > -0.55 ? 1 : 0.12;
        return s * s * pause * (0.7 + 0.3 * Math.random());
      };
      const inTarget = voiceActivity.input > 0 ? syll(4.1, 0) * 0.85 * voiceActivity.input : state.mode === 'listening' ? 0.035 + Math.random() * 0.03 : 0;
      const outTarget = voiceActivity.output > 0 ? syll(3.4, 2) * 0.9 * voiceActivity.output : 0;
      levels.input = lerp(levels.input, inTarget, inTarget > levels.input ? 0.45 : 0.12);
      levels.output = lerp(levels.output, outTarget, outTarget > levels.output ? 0.45 : 0.1);
      const amp = Math.max(levels.input, levels.output);
      const thinking = state.mode === 'thinking' ? 0.08 : 0;
      for (let i = 0; i < bins.length; i += 1) {
        const f = i / bins.length;
        const formant = Math.exp(-((f - 0.12) ** 2) / 0.006) + 0.7 * Math.exp(-((f - 0.32) ** 2) / 0.01) + 0.35 * Math.exp(-((f - 0.58) ** 2) / 0.02);
        const target = amp * formant * (0.55 + 0.45 * Math.random()) + thinking * (0.5 + 0.5 * Math.sin(t * 6 + i * 0.7)) * 0.4;
        bins[i] = lerp(bins[i], target, target > bins[i] ? 0.5 : 0.14);
      }
    }, { name: 'levels' });
  }

  /* ───────────────────────── mode machine ───────────────────────── */

  const MODE_INFO = {
    idle: ['STANDBY', 'AWAITING DIRECTIVE'],
    listening: ['LISTENING', 'GEMINI LIVE · 16 kHz MIC'],
    thinking: ['THINKING', 'REASONING · TOOL PLANNING'],
    executing: ['EXECUTING', 'SAFETY GATE · EPOCH-FENCED'],
    speaking: ['SPEAKING', 'CHARON · J.A.R.V.I.S. DSP'],
    halted: ['HALTED', 'HARD STOP LATCHED · RESUME LOCALLY'],
  };
  const MODES = Object.keys(MODE_INFO);
  const modeWord = $('modeWord');
  const modeSub = $('modeSub');
  const modeMetric = $('modeMetric');
  const reactorLabel = $('reactorLabel');
  const ladder = $('modeLadder');
  const glider = $('ladderGlider');
  const steps = [...ladder.querySelectorAll('.ladder-step')];
  const gliderX = new Spring(0, { stiffness: 260, damping: 24 });
  const gliderW = new Spring(60, { stiffness: 260, damping: 24 });
  let swapTimer = 0;

  function placeGlider(snap) {
    const active = steps.find((b) => b.dataset.mode === state.mode);
    if (!active) return;
    const x = active.offsetLeft;
    const w = active.offsetWidth;
    if (snap || motion.reduced) {
      gliderX.snap(x);
      gliderW.snap(w);
    } else {
      gliderX.set(x);
      gliderW.set(w);
    }
  }

  loop.add((dt) => {
    if (gliderX.settled && gliderW.settled && glider.dataset.ready) return;
    gliderX.step(dt);
    gliderW.step(dt);
    glider.style.transform = `translate3d(${gliderX.value.toFixed(2)}px, 0, 0)`;
    glider.style.width = `${gliderW.value.toFixed(2)}px`;
    glider.dataset.ready = '1';
  }, { name: 'ladder' });
  window.addEventListener('resize', () => placeGlider(true), { passive: true });

  function setMode(mode, sub) {
    if (!MODE_INFO[mode]) return;
    if (state.halted && mode !== 'halted') return;
    const changed = mode !== state.mode;
    state.mode = mode;
    document.documentElement.dataset.mode = mode;
    const [word, defaultSub] = MODE_INFO[mode];
    const text = sub || defaultSub;
    steps.forEach((b) => {
      const on = b.dataset.mode === mode;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    placeGlider(false);
    if (changed && !motion.reduced) {
      reactorLabel.classList.add('is-swapping');
      clearTimeout(swapTimer);
      swapTimer = setTimeout(() => {
        modeWord.textContent = word;
        modeSub.textContent = text;
        reactorLabel.classList.remove('is-swapping');
      }, 170);
    } else {
      modeWord.textContent = word;
      modeSub.textContent = text;
    }
    if (changed) bus.emit({ event: 'mode', mode });
  }
  K.setMode = setMode;

  /* ───────────────────────── captions ───────────────────────── */

  const capUser = $('capUser');
  const capUserText = $('capUserText');
  const capKratos = $('capKratos');
  const capKratosText = $('capKratosText');
  const srLive = $('srLive');
  const caret = () => {
    const c = document.createElement('span');
    c.className = 'caret';
    c.setAttribute('aria-hidden', 'true');
    return c;
  };

  const captions = (() => {
    let typing = null;
    function setUser(text, partial = false) {
      capUserText.textContent = text;
      if (partial) capUserText.appendChild(caret());
      capUser.classList.toggle('is-partial', partial);
      capUser.classList.toggle('is-empty', !text);
      bus.emit({ event: 'caption', who: 'user', text, partial });
    }
    function interrupt() {
      if (typing) {
        typing.stop();
        typing = null;
      }
    }
    // Typewriter reveal at ~speech pace; resolves when fully shown.
    function kratos(text, { cps = 46 } = {}) {
      interrupt();
      capKratos.classList.remove('is-empty');
      bus.emit({ event: 'caption', who: 'kratos', text, partial: false });
      if (motion.reduced) {
        capKratosText.textContent = text;
        capKratosText.appendChild(caret());
        srLive.textContent = text;
        return Promise.resolve();
      }
      return new Promise((resolve) => {
        const node = document.createTextNode('');
        capKratosText.textContent = '';
        capKratosText.append(node, caret());
        capKratos.classList.add('is-typing');
        let shown = 0;
        let done = false;
        const finish = () => {
          if (done) return;
          done = true;
          stopTask();
          node.data = text;
          capKratos.classList.remove('is-typing');
          srLive.textContent = text;
          resolve();
        };
        const stopTask = loop.add((dt) => {
          shown += dt * cps;
          const n = Math.min(text.length, Math.floor(shown));
          if (n !== node.data.length) node.data = text.slice(0, n);
          if (n >= text.length) finish();
        }, { name: 'typewriter' });
        typing = { stop: finish };
      });
    }
    return { user: setUser, kratos, interrupt };
  })();
  K.captions = captions;

  /* ───────────────────────── speech (simulated Charon voice) ───────────────────────── */

  let speechToken = 0;
  async function say(text, { force = false } = {}) {
    const token = ++speechToken;
    const spoken = (state.speak || force) && !state.halted;
    if (spoken) {
      setMode('speaking');
      voiceActivity.output = 1;
    }
    const typed = captions.kratos(text);
    const minDuration = spoken ? Math.max(1100, text.length * 62) : 0;
    await Promise.all([typed, wait(motion.reduced ? 300 : minDuration)]);
    if (token !== speechToken) return;
    voiceActivity.output = 0;
    if (!state.halted && state.mode === 'speaking') setMode(state.voice ? 'listening' : 'idle');
    else if (!state.halted && !spoken && state.mode !== 'listening') setMode('idle');
  }
  K.say = say;

  /* ───────────────────────── action feed ───────────────────────── */

  const feedList = $('feedList');
  const feedCount = $('feedCount');
  const FEED_LABEL = { command: 'CMD', tool: 'TOOL', result: 'DONE', error: 'ERR', safety: 'SAFE', info: 'INFO', voice: 'VOICE', proactive: 'AUTO' };
  const FEED_MAX = 40;
  let feedTotal = 0;

  function feedEmpty() {
    if (!feedList.children.length) feedList.innerHTML = '<li class="feed-empty">No actions yet. Every tool call, result and safety event lands here.</li>';
  }

  function statusHtml(ok) {
    if (ok === null) return '<i class="feed-spin" aria-label="running"></i>';
    return ok ? iconHtml('i-check') : iconHtml('i-alert');
  }

  function feed(kind, title, detail = '', { ok = true, elapsed_ms = null } = {}) {
    const empty = feedList.querySelector('.feed-empty');
    if (empty) empty.remove();
    const li = document.createElement('li');
    li.className = 'feed-item is-new';
    li.dataset.kind = kind;
    const time = new Date();
    const stamp = `${pad2(time.getHours())}:${pad2(time.getMinutes())}:${pad2(time.getSeconds())}`;
    li.innerHTML = `<span class="feed-tag">${FEED_LABEL[kind] || 'INFO'}</span>`
      + `<span class="feed-title">${esc(title)}</span>`
      + `<span class="feed-meta"><span class="feed-ms">${elapsed_ms == null ? '' : `${Math.round(elapsed_ms)} ms`}</span><span>${stamp}</span><span class="feed-status">${statusHtml(ok)}</span></span>`
      + (detail ? `<span class="feed-detail">${esc(detail)}</span>` : '');
    feedList.prepend(li);
    enter(li);
    while (feedList.children.length > FEED_MAX) feedList.lastElementChild.remove();
    feedTotal += 1;
    feedCount.textContent = String(feedTotal);
    const entry = { kind, title, detail, ok, elapsed_ms, at_unix_ms: Date.now() };
    bus.emit({ event: 'feed', entry });
    const started = performance.now();
    return {
      el: li,
      resolve(okNow, detailNow, elapsed) {
        li.querySelector('.feed-status').innerHTML = statusHtml(okNow);
        const ms = elapsed == null ? performance.now() - started : elapsed;
        li.querySelector('.feed-ms').textContent = `${Math.round(ms)} ms`;
        if (detailNow) {
          let d = li.querySelector('.feed-detail');
          if (!d) {
            d = document.createElement('span');
            d.className = 'feed-detail';
            li.appendChild(d);
          }
          d.textContent = detailNow;
        }
        if (!okNow) li.dataset.kind = kind === 'tool' ? 'error' : kind;
        bus.emit({ event: 'feed', entry: { ...entry, ok: okNow, detail: detailNow || detail, elapsed_ms: ms, kind: okNow ? 'result' : 'error' } });
      },
    };
  }
  K.feed = feed;

  $('feedClear').addEventListener('click', () => {
    feedList.innerHTML = '';
    feedTotal = 0;
    feedCount.textContent = '0';
    feedEmpty();
  });

  function toast(text, level = 'info', title) {
    bus.emit({ event: 'toast', text, level, title });
  }
  K.toast = toast;

  /* ───────────────────────── simulated telemetry (SystemSnapshot shape) ───────────────────────── */

  const coreGrid = $('coreGrid');
  const CORES = 8;
  coreGrid.style.setProperty('--cores', String(CORES));
  coreGrid.innerHTML = Array.from({ length: CORES }, () => '<span class="core-bar"><i></i></span>').join('');
  const coreBars = [...coreGrid.querySelectorAll('.core-bar')];
  const netDown = [];
  const netUp = [];
  const bootAt = Date.now();
  const tele = { cpu: 12, cores: Array.from({ length: CORES }, () => rand(4, 20)), ram: 12.1, disk: 412, down: 3100, up: 420, procs: 214, swap: 0.6 };
  const netSpark = $('netSpark');
  const sparkCtx = netSpark.getContext('2d');

  function drawSpark() {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = netSpark.clientWidth;
    const h = netSpark.clientHeight;
    if (!w || !h) return;
    if (netSpark.width !== Math.round(w * dpr)) {
      netSpark.width = Math.round(w * dpr);
      netSpark.height = Math.round(h * dpr);
    }
    const g = sparkCtx;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, h);
    const max = Math.max(1, ...netDown, ...netUp);
    const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#5ee8ff';
    const plot = (series, color, fill) => {
      if (series.length < 2) return;
      g.beginPath();
      series.forEach((v, i) => {
        const x = (i / 59) * w;
        const y = h - 2 - (v / max) * (h - 6);
        if (i === 0) g.moveTo(x, y);
        else g.lineTo(x, y);
      });
      g.strokeStyle = color;
      g.lineWidth = 1.25;
      g.stroke();
      if (fill) {
        g.lineTo(((series.length - 1) / 59) * w, h);
        g.lineTo(0, h);
        g.closePath();
        const grad = g.createLinearGradient(0, 0, 0, h);
        grad.addColorStop(0, fill);
        grad.addColorStop(1, 'transparent');
        g.fillStyle = grad;
        g.globalAlpha = 0.35;
        g.fill();
        g.globalAlpha = 1;
      }
    };
    plot(netDown, accent, accent);
    plot(netUp, 'rgba(200, 215, 255, 0.55)', null);
  }

  function telemetryTick() {
    const load = { idle: 0, listening: 4, thinking: 22, executing: 30, speaking: 8, halted: -4 }[state.mode] || 0;
    tele.cpu = clamp(lerp(tele.cpu, 9 + load + rand(-4, 8), 0.45), 2, 98);
    tele.cores = tele.cores.map((v, i) => clamp(lerp(v, tele.cpu + rand(-10, 14) + (i === 0 ? 8 : 0), 0.5), 1, 100));
    tele.ram = clamp(tele.ram + rand(-0.15, 0.18) + (load > 10 ? 0.05 : 0), 9, 26);
    tele.down = clamp(lerp(tele.down, rand(400, 5200) + (state.mode === 'executing' ? 6000 : 0), 0.4), 60, 24000);
    tele.up = clamp(lerp(tele.up, rand(60, 900), 0.4), 10, 8000);
    tele.procs = Math.round(clamp(tele.procs + rand(-2, 2), 190, 260));
    netDown.push(tele.down);
    netUp.push(tele.up);
    if (netDown.length > 60) netDown.shift();
    if (netUp.length > 60) netUp.shift();
    const snapshot = {
      cpu_percent: tele.cpu,
      memory_used_mb: Math.round(tele.ram * 1024),
      memory_total_mb: 32768,
      swap_used_mb: Math.round(tele.swap * 1024),
      process_count: tele.procs,
      uptime_secs: Math.round((Date.now() - bootAt) / 1000) + 18 * 3600,
      download_kbps: tele.down,
      upload_kbps: tele.up,
      cpu_cores: tele.cores.slice(),
      disk_used_gb: tele.disk,
      disk_total_gb: 1000,
    };
    state.telemetry = snapshot;
    renderTelemetry(snapshot);
    bus.emit({ event: 'telemetry', snapshot });
  }

  function renderTelemetry(s) {
    $('cpuValue').innerHTML = `${Math.round(s.cpu_percent)}<small>%</small>`;
    $('cpuDetail').textContent = `${s.cpu_cores.length} cores · ${(3.2 + s.cpu_percent / 100).toFixed(1)} GHz`;
    s.cpu_cores.forEach((v, i) => {
      const bar = coreBars[i];
      if (!bar) return;
      bar.firstChild.style.setProperty('--v', clamp(v / 100, 0.04, 1).toFixed(3));
      bar.dataset.hot = v > 80 ? 'true' : 'false';
    });
    const ram = s.memory_used_mb / s.memory_total_mb;
    $('ramBar').style.setProperty('--v', ram.toFixed(3));
    $('ramValue').textContent = `${Math.round(ram * 100)}%`;
    $('ramDetail').textContent = `${(s.memory_used_mb / 1024).toFixed(1)} / ${Math.round(s.memory_total_mb / 1024)} GB`;
    const disk = s.disk_used_gb / s.disk_total_gb;
    $('diskBar').style.setProperty('--v', disk.toFixed(3));
    $('diskValue').textContent = `${Math.round(disk * 100)}%`;
    $('diskDetail').textContent = `${Math.round(s.disk_used_gb)} / ${Math.round(s.disk_total_gb)} GB`;
    $('netDown').textContent = (s.download_kbps / 1024).toFixed(1);
    $('netUp').textContent = (s.upload_kbps / 1024).toFixed(1);
    $('procValue').textContent = String(s.process_count);
    $('swapValue').textContent = `${(s.swap_used_mb / 1024).toFixed(1)} GB`;
    drawSpark();
  }

  telemetryTick();
  setInterval(() => {
    if (!document.hidden) telemetryTick();
  }, 1000);
  window.addEventListener('resize', drawSpark, { passive: true });

  /* ───────────────────────── clock, uptime ───────────────────────── */

  const clockTime = $('clockTime');
  const clockDate = $('clockDate');
  const DAYS = ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'];
  const MONTHS = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN', 'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC'];
  function clockTick() {
    const now = new Date();
    clockTime.textContent = `${pad2(now.getHours())}:${pad2(now.getMinutes())}:${pad2(now.getSeconds())}`;
    clockDate.textContent = `${DAYS[now.getDay()]} ${pad2(now.getDate())} ${MONTHS[now.getMonth()]} ${now.getFullYear()}`;
    const up = Math.floor((Date.now() - bootAt) / 1000);
    $('uptimeValue').textContent = `${pad2(up / 3600)}:${pad2((up % 3600) / 60)}:${pad2(up % 60)}`;
  }
  clockTick();
  setInterval(clockTick, 1000);

  /* ───────────────────────── Cerebro memory graph ───────────────────────── */

  const memGraph = $('memGraph');
  const graph = {
    nodes: [
      { id: 'core', label: 'SIR', x: 100, y: 60, r: 5, core: true },
      { id: 'rust', label: 'RUST', x: 52, y: 30, r: 3.2 },
      { id: 'wgpu', label: 'WGPU', x: 30, y: 72, r: 2.8 },
      { id: 'focus', label: 'FOCUS', x: 70, y: 98, r: 3 },
      { id: 'music', label: 'MUSIC', x: 146, y: 28, r: 2.8 },
      { id: 'gemini', label: 'GEMINI', x: 168, y: 70, r: 3.4 },
      { id: 'standup', label: 'STANDUP', x: 134, y: 102, r: 2.6 },
      { id: 'kratos', label: 'KRATOS', x: 100, y: 16, r: 3 },
    ],
    edges: [['core', 'rust'], ['core', 'focus'], ['core', 'music'], ['core', 'gemini'], ['core', 'standup'], ['core', 'kratos'], ['rust', 'wgpu'], ['rust', 'kratos'], ['gemini', 'standup'], ['focus', 'wgpu']],
    hot: new Set(),
    fresh: new Set(),
  };

  function renderGraph() {
    const byId = Object.fromEntries(graph.nodes.map((n) => [n.id, n]));
    let html = '';
    for (const [a, b] of graph.edges) {
      const na = byId[a];
      const nb = byId[b];
      if (!na || !nb) continue;
      const hot = graph.hot.has(a) && graph.hot.has(b);
      html += `<line class="mg-edge${hot ? ' is-hot' : ''}" x1="${na.x}" y1="${na.y}" x2="${nb.x}" y2="${nb.y}"/>`;
    }
    for (const n of graph.nodes) {
      const cls = ['mg-node', n.core ? 'is-core' : '', graph.hot.has(n.id) ? 'is-hot' : '', graph.fresh.has(n.id) ? 'is-new' : ''].join(' ').trim();
      html += `<circle class="${cls}" data-id="${n.id}" cx="${n.x}" cy="${n.y}" r="${n.r}"/>`;
      html += `<text class="mg-label" x="${(n.x + n.r + 2.5).toFixed(1)}" y="${(n.y + 2).toFixed(1)}">${esc(n.label)}</text>`;
    }
    memGraph.innerHTML = html;
    if (graph.fresh.size) {
      requestAnimationFrame(() => requestAnimationFrame(() => {
        graph.fresh.forEach((id) => {
          const c = memGraph.querySelector(`.mg-node[data-id="${id}"]`);
          if (c) c.classList.remove('is-new');
        });
        graph.fresh.clear();
      }));
    }
  }

  function pulseNode(id) {
    const n = graph.nodes.find((node) => node.id === id);
    if (!n) return;
    memGraph.insertAdjacentHTML('beforeend', `<circle class="mg-pulse" cx="${n.x}" cy="${n.y}" r="${n.r + 4}"/>`);
    const p = memGraph.lastElementChild;
    setTimeout(() => p && p.remove(), 1500);
  }

  function memorise(text) {
    const word = (text.match(/[A-Za-z][A-Za-z0-9-]{2,}/g) || ['NOTE']).sort((a, b) => b.length - a.length)[0].toUpperCase().slice(0, 9);
    const id = `m${Date.now().toString(36)}`;
    const angle = rand(0, Math.PI * 2);
    const radius = rand(34, 52);
    const node = { id, label: word, x: clamp(100 + Math.cos(angle) * radius * 1.5, 14, 176), y: clamp(60 + Math.sin(angle) * radius * 0.85, 10, 112), r: 2.6 };
    graph.nodes.push(node);
    graph.edges.push(['core', id]);
    if (graph.nodes.length > 16) {
      const gone = graph.nodes.splice(8, 1)[0];
      graph.edges = graph.edges.filter(([a, b]) => a !== gone.id && b !== gone.id);
    }
    graph.fresh.add(id);
    graph.hot = new Set(['core', id]);
    renderGraph();
    pulseNode(id);
    state.memories += 1;
    $('memCount').textContent = state.memories.toLocaleString('en-US');
    $('memLast').textContent = 'just now';
    $('memRecall').textContent = `${Math.round(rand(4, 9))} ms`;
    return word;
  }

  function recall(query) {
    const q = query.toLowerCase();
    const match = graph.nodes.find((n) => q.includes(n.label.toLowerCase())) || graph.nodes[Math.floor(rand(1, graph.nodes.length))];
    graph.hot = new Set(['core', match.id]);
    renderGraph();
    pulseNode(match.id);
    const ms = Math.round(rand(3, 9));
    $('memRecall').textContent = `${ms} ms`;
    return { label: match.label, ms };
  }
  renderGraph();

  /* ───────────────────────── Chronos context, audio, now playing ───────────────────────── */

  const CONTEXTS = [
    { app: 'Code.exe', title: 'main.rs — kratos', category: 'CODING', overdrive: false },
    { app: 'WindowsTerminal.exe', title: 'cargo clippy --workspace', category: 'CODING', overdrive: true },
    { app: 'chrome.exe', title: 'wgpu 30 — docs.rs', category: 'RESEARCH', overdrive: false },
    { app: 'blender.exe', title: 'reactor_core.blend', category: 'CREATIVE', overdrive: true },
    { app: 'Spotify.exe', title: 'Focus Flow', category: 'MEDIA', overdrive: false },
  ];
  const TRACKS = ['Interstellar — Hans Zimmer', 'Time — Hans Zimmer', 'Tron Legacy: End of Line — Daft Punk', 'Blade Runner Blues — Vangelis', 'Iron Man Suite — Ramin Djawadi'];
  const ctx = { index: 0, focus: 47 * 60, track: 0, playing: true };

  function setContext(index, keepFocus = false) {
    const prev = CONTEXTS[ctx.index];
    ctx.index = index;
    const c = CONTEXTS[index];
    if (!keepFocus && prev.category !== c.category) ctx.focus = 0;
    $('ctxApp').textContent = c.app;
    $('ctxTitle').textContent = c.title;
    $('ctxCategory').textContent = c.category;
    $('ctxOverdrive').hidden = !c.overdrive;
    bus.emit({ event: 'context', context: { app: c.app, title: c.title, category: c.category, focus_secs: ctx.focus, overdrive: c.overdrive } });
  }

  function focusTick() {
    ctx.focus += 1;
    $('ctxFocus').textContent = clockText(ctx.focus);
    $('ctxStreakRing').style.setProperty('--p', clamp((ctx.focus / 3000) * 100, 0, 100).toFixed(1));
  }
  setInterval(focusTick, 1000);
  setInterval(() => {
    if (state.mode === 'idle' && !state.halted && Math.random() < 0.5) setContext((ctx.index + 1) % CONTEXTS.length);
  }, 32000);
  setContext(0, true);
  focusTick();

  function renderVolume() {
    $('volBar').style.setProperty('--v', (state.muted ? 0 : state.volume / 100).toFixed(3));
    $('volValue').textContent = state.muted ? 'MUTED' : `${state.volume}%`;
  }
  function renderTrack() {
    $('nowPlaying').textContent = ctx.playing ? TRACKS[ctx.track] : `Paused · ${TRACKS[ctx.track]}`;
  }
  renderVolume();
  renderTrack();

  /* ───────────────────────── timers & reminders ───────────────────────── */

  const timerList = $('timerList');
  const reminderList = $('reminderList');
  const timersEmpty = $('timersEmpty');
  const timers = [];
  const reminders = [];

  function syncTimersEmpty() {
    timersEmpty.hidden = timers.length > 0 || reminders.length > 0;
  }

  function listItem(kind, iconName, title, sub, onCancel) {
    const li = document.createElement('li');
    li.className = `${kind}-item is-new`;
    li.innerHTML = `<div class="timer-ring"><svg viewBox="0 0 40 40" aria-hidden="true"><circle class="tr-track" cx="20" cy="20" r="17"/><circle class="tr-fill" cx="20" cy="20" r="17" pathLength="100"/></svg>${iconHtml(iconName)}</div>`
      + `<div class="timer-copy"><strong>${esc(title)}</strong><span>${esc(sub)}</span></div>`
      + `<button class="timer-x" type="button" aria-label="Cancel ${kind}: ${esc(sub)}">${iconHtml('i-close', 'icon icon-sm')}</button>`;
    li.querySelector('.timer-x').addEventListener('click', onCancel);
    enter(li);
    return li;
  }

  function addTimer(seconds, label) {
    const timer = { id: Date.now() + Math.random(), total: seconds, end: performance.now() + seconds * 1000, label, done: false };
    timer.el = listItem('timer', 'i-clock', clockText(seconds), label, () => removeTimer(timer, true));
    timer.fill = timer.el.querySelector('.tr-fill');
    timer.read = timer.el.querySelector('.timer-copy strong');
    timers.push(timer);
    timerList.appendChild(timer.el);
    syncTimersEmpty();
    return timer;
  }

  function removeTimer(timer, cancelled) {
    const i = timers.indexOf(timer);
    if (i >= 0) timers.splice(i, 1);
    timer.el.remove();
    if (cancelled) feed('info', 'quick_timer · cancel', timer.label, { ok: true });
    syncTimersEmpty();
  }

  function addReminder(dueMs, text) {
    const due = new Date(dueMs);
    const reminder = { id: Date.now() + Math.random(), due: dueMs, created: Date.now(), text };
    reminder.el = listItem('reminder', 'i-brief', `${pad2(due.getHours())}:${pad2(due.getMinutes())}`, text, () => {
      reminders.splice(reminders.indexOf(reminder), 1);
      reminder.el.remove();
      feed('info', 'reminder · done', text, { ok: true });
      syncTimersEmpty();
    });
    reminder.fill = reminder.el.querySelector('.tr-fill');
    reminders.push(reminder);
    reminderList.appendChild(reminder.el);
    syncTimersEmpty();
  }

  loop.add(() => {
    const now = performance.now();
    for (const timer of [...timers]) {
      if (timer.done) continue;
      const left = Math.max(0, (timer.end - now) / 1000);
      timer.read.textContent = clockText(left);
      timer.fill.style.strokeDashoffset = String(((1 - left / timer.total) * 100).toFixed(2));
      if (left <= 0) {
        timer.done = true;
        timer.el.classList.add('is-done');
        feed('proactive', 'quick_timer · complete', `${timer.label} · ${clockText(timer.total)}`, { ok: true });
        toast(`${timer.label} — time's up.`, 'success', 'TIMER');
        if (!state.halted) say(`Your ${describeDuration(timer.total)} timer is up, sir.`);
        setTimeout(() => removeTimer(timer, false), 4000);
      }
    }
    const wall = Date.now();
    for (const r of [...reminders]) {
      const span = Math.max(1, r.due - r.created);
      r.fill.style.strokeDashoffset = String((clamp((wall - r.created) / span, 0, 1) * 100).toFixed(2));
      if (wall >= r.due) {
        reminders.splice(reminders.indexOf(r), 1);
        r.el.remove();
        syncTimersEmpty();
        feed('proactive', 'reminder · due', r.text, { ok: true });
        toast(r.text, 'warning', 'REMINDER');
        if (!state.halted) say(`Reminder, sir: ${r.text}.`);
      }
    }
  }, { name: 'timers', fps: 10 });
  syncTimersEmpty();

  function describeDuration(secs) {
    if (secs < 60) return `${Math.round(secs)}-second`;
    if (secs < 3600) return `${Math.round(secs / 60)}-minute`;
    return `${(secs / 3600).toFixed(secs % 3600 ? 1 : 0)}-hour`;
  }

  /* ───────────────────────── safety: hard stop, confirmations, takeover ───────────────────────── */

  const stopBtn = $('stopBtn');
  const resumeBtn = $('resumeBtn');
  const pendingWaiters = new Map();
  const CANCELLED = Symbol('cancelled');

  function hardStop(reason) {
    if (state.halted) return;
    state.epoch += 1;
    speechToken += 1;
    voiceActivity.output = 0;
    voiceActivity.input = 0;
    stopVoice(true);
    if (K.motor) K.motor.cancel();
    resolvePending(false, 'hard stop');
    setMode('halted');
    state.halted = true;
    stopBtn.hidden = true;
    resumeBtn.hidden = false;
    feed('safety', 'Hard stop latched', `${reason} · every action is blocked until RESUME (local only)`, { ok: false });
    toast('Hard stop latched. Only the local RESUME control can release it.', 'critical', 'HALTED');
    captions.kratos('Hard stop engaged. Everything is frozen until you resume, sir.');
    bus.emit({ event: 'halted', reason });
    resumeBtn.focus({ preventScroll: true });
  }

  function resume() {
    if (!state.halted) return;
    state.halted = false;
    stopBtn.hidden = false;
    resumeBtn.hidden = true;
    setMode('idle');
    feed('safety', 'Stop cleared locally', 'RESUME pressed in the HUD · new epoch armed', { ok: true });
    toast('Systems back online.', 'success', 'RESUMED');
    bus.emit({ event: 'resumed' });
    say('Back online, sir. Safety gate re-armed.');
    $('cmdInput').focus({ preventScroll: true });
  }
  K.hardStop = hardStop;
  K.resume = resume;
  stopBtn.addEventListener('click', () => hardStop('STOP pressed'));
  resumeBtn.addEventListener('click', resume);

  function resolvePending(approved, reason) {
    if (!state.pending) return;
    const id = state.pending.id;
    state.pending = null;
    bus.emit({ event: 'confirm', pending: null });
    const waiter = pendingWaiters.get(id);
    pendingWaiters.delete(id);
    if (waiter) waiter({ approved, reason });
  }

  bus.on('confirm:decision', (e) => {
    if (state.pending && state.pending.id === e.id) resolvePending(!!e.approved, e.reason || (e.approved ? 'confirmed locally' : 'cancelled'));
  });

  // A destructive step parks here until the local press-and-hold decides.
  function requestConfirm(run, { capability, summary, reason }) {
    if (state.pending) resolvePending(false, 'superseded');
    const id = `t-${Math.random().toString(16).slice(2, 6)}${(state.epoch % 256).toString(16).padStart(2, '0')}`;
    const pending = { id, capability, summary, reason, ttl_secs: 30, created_unix_ms: Date.now() };
    state.pending = pending;
    feed('safety', `Awaiting local confirmation · ${capability}`, summary, { ok: null });
    setMode('executing', 'AWAITING LOCAL CONFIRMATION');
    captions.kratos('That one needs your hand on it, sir. Hold confirm to proceed.');
    bus.emit({ event: 'confirm', pending });
    return new Promise((resolve) => pendingWaiters.set(id, resolve)).then((decision) => {
      const entry = decision.approved ? ['result', `Confirmed locally · ${capability}`] : ['safety', `Not executed · ${capability}`];
      feed(entry[0], entry[1], decision.reason, { ok: decision.approved });
      if (!decision.approved && !state.halted && run.alive()) {
        say(decision.reason === 'expired' ? 'The confirmation expired, so I left it alone.' : 'Understood. Standing down on that one.');
        run.cancel();
      }
      return decision.approved;
    });
  }

  // Physical takeover: real mouse movement while the motor drives the ghost pointer.
  {
    let travel = 0;
    let lx = 0;
    let ly = 0;
    window.addEventListener('pointermove', (e) => {
      if (!K.motor || !K.motor.active) {
        lx = e.clientX;
        ly = e.clientY;
        travel = 0;
        return;
      }
      travel += Math.hypot(e.clientX - lx, e.clientY - ly);
      lx = e.clientX;
      ly = e.clientY;
      if (travel > 24) {
        travel = 0;
        K.motor.cancel();
        state.epoch += 1;
        speechToken += 1;
        voiceActivity.output = 0;
        feed('safety', 'Physical takeover', 'You moved the mouse past the 24 px deadband — run paused, control is yours', { ok: false });
        toast('Physical takeover — the run is paused and the pointer is yours.', 'warning', 'TAKEOVER');
        captions.kratos('Hands on the controls detected. I have paused, sir.');
        setMode('idle');
      }
    }, { passive: true });
  }

  /* ───────────────────────── runs & steps ───────────────────────── */

  function newRun(source) {
    const epoch = ++state.epoch;
    const run = {
      epoch,
      source,
      cancelled: false,
      alive: () => !run.cancelled && epoch === state.epoch && !state.halted,
      cancel: () => { run.cancelled = true; },
    };
    return run;
  }

  async function step(run, capability, title, ms, effect) {
    if (!run.alive()) throw CANCELLED;
    setMode('executing', `${capability.toUpperCase()} · EPOCH ${run.epoch}`);
    bus.emit({ event: 'exec', capability });
    const handle = feed('tool', `${capability} · ${title}`, '', { ok: null });
    const started = performance.now();
    await wait(motion.reduced ? Math.min(ms, 160) : ms);
    if (!run.alive()) {
      handle.resolve(false, 'cancelled before execution');
      throw CANCELLED;
    }
    let detail = '';
    let ok = true;
    try {
      const out = effect ? await effect() : '';
      if (out && typeof out === 'object') {
        detail = out.detail || '';
        ok = out.ok !== false;
      } else {
        detail = out || '';
      }
    } catch (err) {
      ok = false;
      detail = err && err.message ? err.message : String(err);
    }
    handle.resolve(ok, detail, performance.now() - started);
    modeMetric.textContent = `${capability.toUpperCase()} ${Math.round(performance.now() - started)} ms`;
    return ok;
  }

  async function motorTo(selector, opts) {
    const target = typeof selector === 'string' ? document.querySelector(selector) : selector;
    if (!K.motor || !target) return;
    const r = target.getBoundingClientRect();
    await K.motor.moveTo(r.left + r.width * rand(0.3, 0.7), r.top + r.height * rand(0.3, 0.7), opts);
  }

  /* ───────────────────────── intent engine (mirrors the native reflexes) ───────────────────────── */

  const APP_ALIASES = {
    'vs code': 'Code.exe', vscode: 'Code.exe', code: 'Code.exe', 'visual studio code': 'Code.exe',
    terminal: 'WindowsTerminal.exe', 'windows terminal': 'WindowsTerminal.exe', wt: 'WindowsTerminal.exe',
    chrome: 'chrome.exe', browser: 'msedge.exe', edge: 'msedge.exe', spotify: 'Spotify.exe', discord: 'Discord.exe',
    notepad: 'notepad.exe', explorer: 'explorer.exe', 'file explorer': 'explorer.exe', steam: 'steam.exe', obs: 'obs64.exe',
    blender: 'blender.exe', calculator: 'CalculatorApp.exe', slack: 'slack.exe', figma: 'Figma.exe', word: 'WINWORD.EXE', excel: 'EXCEL.EXE',
  };
  const appExe = (name) => APP_ALIASES[name.toLowerCase().trim()] || `${name.trim().replace(/\s+/g, '')}.exe`;
  const titleCase = (s) => s.replace(/\b\w/g, (c) => c.toUpperCase());
  const rot13 = (s) => s.replace(/[a-z]/gi, (c) => {
    const base = c <= 'Z' ? 65 : 97;
    return String.fromCharCode(((c.charCodeAt(0) - base + 13) % 26) + base);
  });

  function parseDuration(amount, unit) {
    const n = parseFloat(amount);
    const u = unit.toLowerCase();
    if (u.startsWith('h')) return n * 3600;
    if (u.startsWith('m')) return n * 60;
    return n;
  }

  const WORKSPACES = {
    coding: { apps: ['Code.exe', 'WindowsTerminal.exe'], url: 'github.com', volume: 25, scene: 'coding', context: 0, announce: 'Coding matrix engaged. Editor, terminal and repositories are up.' },
    focus: { apps: [], url: '', volume: 10, scene: 'amber_focus', context: 0, announce: "Focus mode. I'll keep distractions to a minimum." },
    gaming: { apps: ['steam.exe'], url: '', volume: 60, scene: 'stealth_blackout', context: 4, announce: 'Gaming mode. Overdrive power plan is active.' },
    content: { apps: ['obs64.exe'], url: 'studio.youtube.com', volume: 45, scene: '', context: 3, announce: 'Content setup is live. Studio and capture are ready.' },
  };

  const INTENTS = [
    {
      re: /^(?:kratos[,\s]+)?(stop|halt|abort|freeze|kill switch|emergency stop)\b/i,
      run: async () => hardStop('typed safety word'),
    },
    {
      re: /^resume\b(?!\s+(?:music|playback|the song|song|track))/i,
      run: async (run) => {
        feed('safety', 'Resume refused for typed input', 'A hard stop is released only by the local RESUME control', { ok: true });
        await say(state.halted ? 'Use the RESUME control for that, sir.' : 'Nothing is halted, sir. All systems are live.');
        run.cancel();
      },
    },
    {
      re: /^(hi|hello|hey|yo|good (morning|afternoon|evening)|who are you|what are you)\b/i,
      run: async () => say('At your service, sir. KRATOS — native Windows intelligence, fifty-three capabilities, one safety gate. What do you need?'),
    },
    {
      re: /\b(what time|time is it|what'?s the time|date today|what day)\b/i,
      run: async () => {
        const now = new Date();
        await say(`It's ${now.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' })} on ${now.toLocaleDateString('en-US', { weekday: 'long', month: 'long', day: 'numeric' })}, sir.`);
      },
    },
    {
      re: /\b(brief me|briefing|status report|catch me up|morning report)\b/i,
      run: async (run) => briefing(run),
    },
    {
      re: /\b(system status|diagnostic|health check|how('?s| is) (my|the) (system|pc|computer|machine)|telemetry)\b/i,
      run: async (run) => {
        const s = state.telemetry;
        await step(run, 'system_monitor', 'snapshot', 240, () => `cpu ${Math.round(s.cpu_percent)}% · ram ${Math.round((s.memory_used_mb / s.memory_total_mb) * 100)}% · ${s.process_count} processes`);
        await step(run, 'network_auditor', 'latency', 320, () => `gateway 2 ms · dns 11 ms · ↓ ${(s.download_kbps / 1024).toFixed(1)} MB/s`);
        const hottest = s.cpu_cores.indexOf(Math.max(...s.cpu_cores));
        await say(`All green, sir. CPU at ${Math.round(s.cpu_percent)} percent across ${s.cpu_cores.length} cores — core ${hottest} is doing the heavy lifting — memory at ${Math.round((s.memory_used_mb / s.memory_total_mb) * 100)} percent, and the network is answering in eleven milliseconds.`);
      },
    },
    {
      re: /\b(coding|focus|gaming|content)\s+(mode|matrix|setup|workspace)\b/i,
      run: async (run, m) => workspace(run, m[1].toLowerCase()),
    },
    {
      re: /^(?:run|execute|cmd|powershell)\s+(?:command\s+)?(.+)$|^((?:ipconfig|ping|netsh|sfc|dism|winget|taskkill|del|rd|rmdir|format)\b.*)$/i,
      run: async (run, m) => {
        const command = (m[1] || m[2]).trim();
        const ok = await requestConfirm(run, { capability: 'system_command', summary: `Run in PowerShell: ${command}`, reason: 'Shell commands can change anything on this PC, so every one needs your hand on the hold control.' });
        if (!ok) return;
        await step(run, 'system_command', command, 520, () => (/flushdns/i.test(command) ? 'Successfully flushed the DNS Resolver Cache.' : `exit 0 · ${Math.round(rand(40, 260))} ms`));
        await say(`Done. ${/flushdns/i.test(command) ? 'DNS cache flushed.' : 'The command finished cleanly.'}`);
      },
    },
    {
      re: /\b(empty|clear)\s+(?:the\s+)?recycle bin\b|\b(purge|clean(?: up)?|clear)\s+(?:the\s+)?(temp|temporary files|cache)\b/i,
      run: async (run) => {
        const ok = await requestConfirm(run, { capability: 'purge_protocol', summary: 'Purge %TEMP% and empty the Recycle Bin (2.4 GB, 3,112 files)', reason: 'Purged files cannot be restored. Junctions out of %TEMP% are skipped.' });
        if (!ok) return;
        await step(run, 'purge_protocol', 'apply', 900, () => 'freed 2.4 GB · 3,112 files · 0 junctions followed');
        tele.disk = Math.max(300, tele.disk - 2.4);
        await say('Purge complete. Two point four gigabytes reclaimed.');
      },
    },
    {
      re: /\b(?:kill|end task|terminate)\s+(?:process\s+)?([\w.-]+)/i,
      run: async (run, m) => {
        const target = m[1].toLowerCase().endsWith('.exe') ? m[1] : `${m[1]}.exe`;
        const ok = await requestConfirm(run, { capability: 'process_manager', summary: `Terminate ${target} (PID ${Math.round(rand(2000, 30000))})`, reason: 'Unsaved work in that process will be lost.' });
        if (!ok) return;
        await step(run, 'process_manager', `kill ${target}`, 300, () => `${target} terminated`);
        await say(`${target} is gone, sir.`);
      },
    },
    {
      re: /^(shut ?down|restart|reboot|sleep|hibernate)\b(?:\s+(?:the\s+)?(?:pc|computer|system|machine))?$/i,
      run: async (run, m) => {
        const what = m[1].toLowerCase().replace(' ', '');
        const ok = await requestConfirm(run, { capability: 'power_controls', summary: `${titleCase(what)} this PC${/sleep|hibernate/.test(what) ? '' : ' in 30 seconds'}`, reason: 'Open apps close and unsaved work may be lost. A 30 s grace window lets you abort.' });
        if (!ok) return;
        await step(run, 'power_controls', what, 400, () => (/sleep|hibernate/.test(what) ? 'simulated — this page stays awake' : 'scheduled in 30 s · say "abort shutdown" to cancel (simulated)'));
        await say('Scheduled, sir. In this showcase nothing actually powers down.');
      },
    },
    {
      re: /^(?:delete|remove|trash)\s+(.+)/i,
      run: async (run, m) => {
        const file = m[1].trim();
        const ok = await requestConfirm(run, { capability: 'file_controller', summary: `Move to Recycle Bin: ${file}`, reason: 'Files go to the Recycle Bin, never straight to deletion.' });
        if (!ok) return;
        await step(run, 'file_controller', `trash ${file}`, 360, () => `${file} → Recycle Bin`);
        await say('Moved to the Recycle Bin. You can still restore it.');
      },
    },
    {
      re: /^(?:close|quit|exit)\s+(.+)/i,
      run: async (run, m) => {
        const exe = appExe(m[1]);
        const ok = await requestConfirm(run, { capability: 'desktop_control', summary: `Close every ${exe} window`, reason: 'Closing can discard unsaved changes.' });
        if (!ok) return;
        await step(run, 'desktop_control', `close ${exe}`, 380, () => `WM_CLOSE sent to 2 windows of ${exe}`);
        await say(`${titleCase(m[1])} closed.`);
      },
    },
    {
      re: /^(?:open|launch|start|fire up|bring up)\s+(display|sound|bluetooth|power|update|windows update|wi-?fi|network)\s+settings$/i,
      run: async (run, m) => {
        await step(run, 'computer_settings', `open ${m[1].toLowerCase()}`, 260, () => `ms-settings:${m[1].toLowerCase().replace(/windows update|update/, 'windowsupdate').replace(/\s+/g, '')}`);
        await say(`${titleCase(m[1])} settings are open.`);
      },
    },
    {
      re: /^(?:open|launch|start|fire up|bring up)\s+(.+)/i,
      run: async (run, m) => {
        const name = m[1].replace(/^(the|my)\s+/i, '').trim();
        const exe = appExe(name);
        await step(run, 'open_app', exe, 340, async () => {
          await motorTo('#stage', { click: true });
          return `ShellExecuteW → ${exe} · Start-menu index hit`;
        });
        const ci = CONTEXTS.findIndex((c) => c.app.toLowerCase() === exe.toLowerCase());
        if (ci >= 0) setContext(ci);
        await say(`${titleCase(name)} is up, sir.`);
      },
    },
    {
      re: /\btimer\b.*?(\d+(?:\.\d+)?)\s*(s|secs?|seconds?|m|mins?|minutes?|h|hrs?|hours?)\b|(\d+(?:\.\d+)?)\s*(seconds?|minutes?|hours?)\s+timer/i,
      run: async (run, m) => {
        const secs = parseDuration(m[1] || m[3], m[2] || m[4]);
        if (!secs || secs > 86400) {
          await say('Give me a duration between one second and a day, sir.');
          return;
        }
        const label = `${describeDuration(secs).replace('-', ' ')} timer`;
        await step(run, 'quick_timer', `start ${clockText(secs)}`, 140, () => {
          addTimer(secs, titleCase(label));
          return `fires at ${new Date(Date.now() + secs * 1000).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', second: '2-digit' })}`;
        });
        await say(`${titleCase(describeDuration(secs))} timer running.`);
      },
    },
    {
      re: /remind me\s+(?:in\s+(\d+(?:\.\d+)?)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?)|at\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm)?)\s+(?:to\s+)?(.+)/i,
      run: async (run, m) => {
        let due;
        if (m[1]) {
          due = Date.now() + parseDuration(m[1], m[2]) * 1000;
        } else {
          const d = new Date();
          let h = parseInt(m[3], 10) % 24;
          if (m[5] && m[5].toLowerCase() === 'pm' && h < 12) h += 12;
          if (m[5] && m[5].toLowerCase() === 'am' && h === 12) h = 0;
          d.setHours(h, m[4] ? parseInt(m[4], 10) : 0, 0, 0);
          if (d.getTime() <= Date.now()) d.setDate(d.getDate() + 1);
          due = d.getTime();
        }
        const text = m[6].replace(/[.!]+$/, '');
        await step(run, 'reminder', 'add', 160, () => {
          addReminder(due, text);
          return `due ${new Date(due).toLocaleString('en-US', { hour: 'numeric', minute: '2-digit', weekday: 'short' })} · stored in Cerebro`;
        });
        await say(`I'll remind you to ${text}, sir.`);
      },
    },
    {
      re: /\b(?:volume|sound)\b\D*(\d{1,3})\s*%?|^(mute|unmute)\b|\bvolume\s+(up|down)\b|\bturn (?:it|the volume|the sound) (up|down)\b/i,
      run: async (run, m) => {
        let summary;
        await step(run, 'audio_matrix', 'set', 180, () => {
          if (m[1]) {
            state.volume = clamp(parseInt(m[1], 10), 0, 100);
            state.muted = false;
            summary = `Volume at ${state.volume} percent.`;
          } else if (m[2]) {
            state.muted = m[2].toLowerCase() === 'mute';
            summary = state.muted ? 'Muted.' : `Unmuted — volume at ${state.volume} percent.`;
          } else {
            const dir = (m[3] || m[4]).toLowerCase() === 'up' ? 10 : -10;
            state.volume = clamp(state.volume + dir, 0, 100);
            state.muted = false;
            summary = `Volume at ${state.volume} percent.`;
          }
          renderVolume();
          return `IAudioEndpointVolume · ${state.muted ? 'muted' : `${state.volume}%`}`;
        });
        await say(summary);
      },
    },
    {
      re: /^(pause|resume music|play|next(?: track| song)?|previous(?: track| song)?|skip)\b(?:\s+(.+))?/i,
      run: async (run, m) => {
        const verb = m[1].toLowerCase();
        let line;
        await step(run, 'media_controller', verb, 160, () => {
          if (verb.startsWith('pause')) {
            ctx.playing = false;
            line = 'Paused.';
          } else if (verb.startsWith('next') || verb === 'skip') {
            ctx.track = (ctx.track + 1) % TRACKS.length;
            ctx.playing = true;
            line = `Now playing ${TRACKS[ctx.track]}.`;
          } else if (verb.startsWith('previous')) {
            ctx.track = (ctx.track + TRACKS.length - 1) % TRACKS.length;
            ctx.playing = true;
            line = `Back to ${TRACKS[ctx.track]}.`;
          } else {
            ctx.playing = true;
            line = m[2] ? `Queuing ${m[2]} on Spotify.` : `Resuming ${TRACKS[ctx.track]}.`;
          }
          renderTrack();
          return `media key · ${verb} · GSMTC session Spotify`;
        });
        await say(line);
      },
    },
    {
      re: /\b(read|scan|ocr)\s+(?:my\s+|the\s+)?screen\b|what'?s on (?:my |the )?screen|what am i looking at/i,
      run: async (run) => {
        await step(run, 'screen_processor', 'capture', 180, () => 'GDI capture 2560×1440 · HUD excluded (WDA_EXCLUDEFROMCAPTURE)');
        await step(run, 'screen_processor', 'ocr', 420, () => 'Windows.Media.Ocr en-US · 38 lines · 412 words');
        const c = CONTEXTS[ctx.index];
        await say(`You're in ${c.app.replace('.exe', '')} on "${c.title}". I can see ${c.category === 'CODING' ? 'a Rust module with two clippy warnings flagged in the gutter' : 'the page text clearly'} — want me to summarise it?`);
      },
    },
    {
      re: /\b(screenshot|screen ?shot|capture (?:the )?screen)\b/i,
      run: async (run) => {
        await step(run, 'screen_processor', 'capture', 200, () => 'saved Pictures\\Kratos\\capture-' + Date.now().toString(36) + '.png');
        await say('Captured and saved to your Pictures folder.');
      },
    },
    {
      re: /\b(tile|arrange|snap|organi[sz]e)\s+(?:my\s+|the\s+|all\s+)?windows\b|split screen/i,
      run: async (run) => {
        await step(run, 'desktop_control', 'tile_all grid', 420, async () => {
          await motorTo('.rail-left');
          await motorTo('.rail-right', { click: true });
          return 'tiled 4 windows across 2 monitors';
        });
        await say('Windows tiled across both monitors.');
      },
    },
    {
      re: /^(?:remember|note|keep in mind|don'?t forget)(?:\s+that)?\s+(.+)/i,
      run: async (run, m) => {
        let label = '';
        await step(run, 'cerebro_memory', 'remember', 160, () => {
          label = memorise(m[1]);
          return `entity ${label} · 384-D embedding · FTS5 indexed`;
        });
        await say('Noted and filed in Cerebro, sir.');
      },
    },
    {
      re: /\b(?:what do you (?:remember|know) about|do you remember|recall)\s+(.+)/i,
      run: async (run, m) => {
        let hit;
        await step(run, 'cerebro_memory', 'recall', 120, () => {
          hit = recall(m[1]);
          return `hybrid BM25 + cosine · top hit ${hit.label} · ${hit.ms} ms`;
        });
        await say(`Here's what I have on ${m[1].replace(/[?.!]+$/, '')}: it's linked to ${hit.label.toLowerCase()} in your memory graph. Recall took ${hit.ms} milliseconds.`);
      },
    },
    {
      re: /^(?:search|google|look up|find)(?:\s+the\s+web)?(?:\s+for)?\s+(.+)/i,
      run: async (run, m) => {
        await step(run, 'web_search', m[1], 620, () => '8 results · DuckDuckGo HTML · fetched as untrusted data');
        await say(`I've pulled the top results for ${m[1]}. In the desktop build I'd read them to you; here the search is simulated.`);
      },
    },
    {
      re: /\b(weather|forecast|temperature outside|is it (?:going to )?rain)\b/i,
      run: async (run) => {
        await step(run, 'weather_report', 'now', 380, () => 'open-meteo · 24 °C · clear · wind 9 km/h');
        await say('Twenty-four degrees and clear, sir. No rain expected before midnight.');
      },
    },
    {
      re: /\b(?:wi-?fi|wlan|wireless)\s+(?:scan|networks?)|scan\s+(?:for\s+)?(?:wi-?fi|wireless|networks)/i,
      run: async (run) => {
        await step(run, 'airspace_sentinel', 'scan', 900, () => 'WlanScan · 7 networks · strongest HomeLab-5G 92% WPA3');
        await say('Seven networks in range. Your access point is the strongest at ninety-two percent, WPA3 secured.');
      },
    },
    {
      re: /\b(?:rot13|rot-13)\s+(.+)|\b(?:run|list)\s+(?:wasm\s+)?plugins?\b/i,
      run: async (run, m) => {
        if (m[1]) {
          let out = '';
          await step(run, 'self_evolution', 'run rot13.wasm', 220, () => {
            out = rot13(m[1]);
            return `fuel 50M · 0.3 ms · → ${out}`;
          });
          await say(`The Prometheus sandbox returns: ${out}.`);
        } else {
          await step(run, 'self_evolution', 'list', 140, () => 'rot13.wasm · wordcount.wasm · fib.wasm');
          await say('Three plugins loaded in the Prometheus sandbox: rot13, wordcount and fib.');
        }
      },
    },
    {
      re: /^lock(?:\s+(?:the\s+)?(?:pc|computer|screen|workstation))?$/i,
      run: async (run) => {
        await step(run, 'power_controls', 'lock', 160, () => 'LockWorkStation (simulated)');
        await say('Locked, sir. See you shortly.');
      },
    },
    {
      re: /\b(what can you do|capabilit(?:y|ies)|help me|commands)\b|^help$/i,
      run: async () => {
        if (K.overlays) K.overlays.openCapabilities();
        await say('Fifty-three capabilities across seven domains. The matrix is open — pick any card and I will show you how to ask.');
      },
    },
  ];

  async function briefing(run) {
    const s = state.telemetry;
    await step(run, 'proactive', 'briefing', 260, () => 'telemetry · reminders · focus · weather');
    const hour = new Date().getHours();
    const part = hour < 12 ? 'morning' : hour < 18 ? 'afternoon' : 'evening';
    const open = reminders.length;
    await say(`Good ${part}, sir. Systems nominal: CPU ${Math.round(s.cpu_percent)} percent, memory ${Math.round((s.memory_used_mb / s.memory_total_mb) * 100)} percent. ${open ? `${open} reminder${open > 1 ? 's' : ''} open.` : 'No reminders pending.'} You've held focus in ${CONTEXTS[ctx.index].app.replace('.exe', '')} for ${Math.round(ctx.focus / 60)} minutes. Twenty-four degrees and clear outside.`);
  }

  async function workspace(run, name) {
    const preset = WORKSPACES[name];
    await step(run, 'workspace_matrix', `${name} preset`, 220, () => `apps ${preset.apps.join(', ') || '—'} · volume ${preset.volume} · scene ${preset.scene || '—'}`);
    for (const exe of preset.apps) {
      await step(run, 'open_app', exe, 300, async () => {
        await motorTo('#stage', { click: true });
        return `ShellExecuteW → ${exe}`;
      });
    }
    if (preset.url) await step(run, 'browser_control', `open ${preset.url}`, 260, () => `new tab → ${preset.url}`);
    if (preset.apps.length > 1) {
      await step(run, 'desktop_control', 'tile_all columns', 360, async () => {
        await motorTo('.rail-left');
        await motorTo('.rail-right', { click: true });
        return `tiled ${preset.apps.length + (preset.url ? 1 : 0)} windows`;
      });
    }
    await step(run, 'audio_matrix', `volume ${preset.volume}`, 140, () => {
      state.volume = preset.volume;
      state.muted = false;
      renderVolume();
      return `IAudioEndpointVolume · ${preset.volume}%`;
    });
    if (preset.scene) await step(run, 'iot_overlord', `scene ${preset.scene}`, 240, () => ({ ok: false, detail: 'Home Assistant not configured — skipped (Needs setup)' }));
    await step(run, 'chronos_predictive', 'overdrive', 180, () => (name === 'focus' ? 'notifications quieted · balanced plan' : 'power plan → High performance'));
    setContext(preset.context);
    await say(preset.announce);
  }

  async function fallback(run, text) {
    setMode('thinking', 'BRAIN · GEMINI-FLASH-LATEST');
    bus.emit({ event: 'brain', label: 'gemini-flash-latest' });
    await wait(motion.reduced ? 200 : rand(700, 1100));
    if (!run.alive()) return;
    feed('info', 'brain · gemini-flash-latest', `${text.length} chars in · 0 tool calls · simulated`, { ok: true, elapsed_ms: rand(620, 980) });
    await say("In the desktop build that goes to the brain chain with tool calling. Here I only simulate my reflexes — try \"coding mode\", \"system status\" or \"run command ipconfig /flushdns\".");
  }

  /* ───────────────────────── directive pipeline ───────────────────────── */

  const historyList = [];
  let historyIndex = -1;

  async function directive(raw, source = 'hud') {
    const text = raw.replace(/\s+/g, ' ').trim().replace(/^kratos[,:]?\s+(?!$)/i, '');
    if (!text) return;
    historyList.push(text);
    historyIndex = historyList.length;
    if (state.pending) resolvePending(false, 'superseded by a new directive');
    captions.user(text);
    feed(source === 'voice' ? 'voice' : 'command', text, `source ${source} · reflex parse`, { ok: true, elapsed_ms: rand(4, 12) });
    if (state.halted) {
      const safety = INTENTS[0].re.test(text);
      if (!safety) {
        feed('safety', 'Directive refused', 'Hard stop is latched — only the local RESUME control releases it', { ok: false });
        captions.kratos('The hard stop is latched, sir. Press RESUME when you are ready.');
        return;
      }
    }
    const run = newRun(source);
    const reflexMs = Math.round(rand(6, 14));
    $('reflexValue').textContent = `${reflexMs} ms`;
    modeMetric.textContent = `REFLEX ${reflexMs} ms`;
    let matched = null;
    let m = null;
    for (const intent of INTENTS) {
      m = text.match(intent.re);
      if (m) {
        matched = intent;
        break;
      }
    }
    if (matched !== INTENTS[0]) setMode('thinking');
    await wait(motion.reduced ? 60 : rand(180, 360));
    if (!run.alive() && matched !== INTENTS[0]) return;
    try {
      if (matched) await matched.run(run, m);
      else await fallback(run, text);
    } catch (err) {
      if (err !== CANCELLED) {
        console.error(err);
        feed('error', 'Run failed', String(err && err.message ? err.message : err), { ok: false });
      }
    }
    if (run.epoch === state.epoch && !state.halted && (state.mode === 'executing' || state.mode === 'thinking')) setMode(state.voice ? 'listening' : 'idle');
    if (state.voice && source === 'voice') stopVoice(false);
  }
  K.directive = directive;

  /* ───────────────────────── command deck ───────────────────────── */

  const form = $('commandForm');
  const input = $('cmdInput');
  const ghostPre = $('ghostPre');
  const ghostRest = $('ghostRest');
  const SUGGESTIONS = [
    { text: 'coding mode' },
    { text: 'system status' },
    { text: 'set a timer for 25 seconds' },
    { text: 'read my screen' },
    { text: 'remind me in 2 minutes to stretch' },
    { text: 'volume 35' },
    { text: 'brief me' },
    { text: 'remember the demo is on friday' },
    { text: 'run command ipconfig /flushdns', danger: true },
    { text: 'empty the recycle bin', danger: true },
    { text: 'scan wifi networks' },
    { text: 'rot13 hello stark' },
  ];
  const COMPLETIONS = [...SUGGESTIONS.map((s) => s.text), 'open spotify', 'open vs code', 'focus mode', 'gaming mode', 'content mode', 'tile my windows', 'what do you remember about the demo', 'what time is it', 'next track', 'pause', 'mute', 'unmute', 'weather', 'search the web for wgpu liquid glass', 'kill process chrome', 'take a screenshot', 'list plugins', 'what can you do', 'close spotify', 'shutdown'];

  $('suggestRow').innerHTML = SUGGESTIONS.map((s) => `<button type="button" class="suggest" data-cmd="${esc(s.text)}"${s.danger ? ' data-danger="true" title="Destructive — needs local confirmation"' : ''}>${esc(s.text)}</button>`).join('');

  function updateGhost() {
    const value = input.value;
    const lower = value.toLowerCase();
    const hit = value.length >= 2 && document.activeElement === input ? COMPLETIONS.find((c) => c.startsWith(lower) && c !== lower) : null;
    ghostPre.textContent = hit ? value : '';
    ghostRest.textContent = hit ? hit.slice(value.length) : '';
  }

  function submit(text, source = 'hud') {
    const value = (text ?? input.value).trim();
    if (!value) return;
    input.value = '';
    updateGhost();
    form.classList.remove('is-sent');
    requestAnimationFrame(() => form.classList.add('is-sent'));
    directive(value, source);
  }
  K.submit = submit;

  form.addEventListener('submit', (e) => {
    e.preventDefault();
    submit();
  });
  form.addEventListener('animationend', () => form.classList.remove('is-sent'));
  input.addEventListener('input', updateGhost);
  input.addEventListener('focus', updateGhost);
  input.addEventListener('blur', updateGhost);
  input.addEventListener('keydown', (e) => {
    if ((e.key === 'Tab' || (e.key === 'ArrowRight' && input.selectionStart === input.value.length)) && ghostRest.textContent && !e.shiftKey) {
      e.preventDefault();
      input.value += ghostRest.textContent;
      updateGhost();
    } else if (e.key === 'ArrowUp' && historyList.length) {
      e.preventDefault();
      historyIndex = Math.max(0, historyIndex - 1);
      input.value = historyList[historyIndex];
      updateGhost();
    } else if (e.key === 'ArrowDown' && historyList.length) {
      e.preventDefault();
      historyIndex = Math.min(historyList.length, historyIndex + 1);
      input.value = historyList[historyIndex] || '';
      updateGhost();
    }
  });

  document.addEventListener('click', (e) => {
    const chip = e.target.closest('[data-cmd]');
    if (!chip) return;
    e.preventDefault();
    submit(chip.dataset.cmd);
  });

  // Ladder: click a state to demo it.
  steps.forEach((b) => b.addEventListener('click', () => demoMode(b.dataset.mode)));

  function demoMode(mode) {
    if (mode === 'halted') return hardStop('state ladder');
    if (state.halted) {
      toast('Hard stop is latched — press RESUME first.', 'warning', 'HALTED');
      return undefined;
    }
    const demos = { idle: () => { state.epoch += 1; speechToken += 1; voiceActivity.output = 0; setMode('idle'); }, listening: () => startVoice(), thinking: () => submit('what do you remember about the demo'), executing: () => submit('coding mode'), speaking: () => submit('brief me') };
    return demos[mode] && demos[mode]();
  }

  /* ───────────────────────── speak + brief chips ───────────────────────── */

  const speakChip = $('speakChip');
  speakChip.addEventListener('click', () => {
    state.speak = !state.speak;
    speakChip.setAttribute('aria-pressed', state.speak ? 'true' : 'false');
    feed('info', `Spoken replies ${state.speak ? 'on' : 'off'}`, state.speak ? 'Typed directives are answered aloud' : 'Typed directives answer in captions only', { ok: true });
  });
  $('briefChip').addEventListener('click', () => submit('brief me'));

  /* ───────────────────────── voice (simulated push-to-talk) ───────────────────────── */

  const micBtn = $('micBtn');
  const UTTERANCES = ['coding mode', "what's on my screen", 'set a timer for 30 seconds', 'system status', 'remind me in 5 minutes to check the build', 'next track', 'remember the client call moved to thursday'];
  let voiceToken = 0;

  function renderMic() {
    micBtn.setAttribute('aria-pressed', state.voice ? 'true' : 'false');
    micBtn.setAttribute('aria-label', state.voice ? 'Voice: stop listening (simulated)' : 'Voice: start listening (simulated)');
  }

  async function startVoice() {
    if (state.halted || state.voice) return;
    state.voice = true;
    renderMic();
    const token = ++voiceToken;
    speechToken += 1;
    voiceActivity.output = 0;
    captions.interrupt();
    setMode('listening');
    bus.emit({ event: 'voice', active: true, route: 'gemini_live · Charon', detail: 'push-to-talk' });
    feed('voice', 'Listening', 'gemini_live · 16 kHz PCM · simulated — no microphone is opened', { ok: true });
    await wait(motion.reduced ? 100 : 650);
    const phrase = pick(UTTERANCES);
    const words = phrase.split(' ');
    let heard = '';
    voiceActivity.input = 1;
    for (const w of words) {
      if (token !== voiceToken || !state.voice) return;
      heard = heard ? `${heard} ${w}` : w;
      captions.user(heard, true);
      await wait(motion.reduced ? 40 : rand(160, 300));
    }
    voiceActivity.input = 0;
    await wait(motion.reduced ? 60 : 520);
    if (token !== voiceToken || !state.voice) return;
    capUser.classList.remove('is-partial');
    directive(phrase, 'voice');
  }

  function stopVoice(silent) {
    if (!state.voice) return;
    state.voice = false;
    voiceToken += 1;
    voiceActivity.input = 0;
    renderMic();
    capUser.classList.remove('is-partial');
    bus.emit({ event: 'voice', active: false, route: 'gemini_live · Charon', detail: '' });
    if (!silent && !state.halted && state.mode === 'listening') setMode('idle');
  }
  K.startVoice = startVoice;
  K.stopVoice = stopVoice;
  micBtn.addEventListener('click', () => (state.voice ? stopVoice(false) : startVoice()));

  /* ───────────────────────── deck waveform ───────────────────────── */

  {
    const wave = $('deckWave');
    const g = wave.getContext('2d');
    let phase = 0;
    loop.add((dt) => {
      const w = wave.clientWidth;
      const h = wave.clientHeight;
      if (!w || !h) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      if (wave.width !== Math.round(w * dpr)) {
        wave.width = Math.round(w * dpr);
        wave.height = Math.round(h * dpr);
      }
      phase += dt * (motion.reduced ? 1 : 6);
      const amp = Math.max(levels.input, levels.output, state.mode === 'thinking' ? 0.08 : 0.02);
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, w, h);
      const bars = 28;
      const gap = w / bars;
      const color = state.halted ? '255, 84, 107' : state.mode === 'listening' ? '109, 255, 210' : state.mode === 'speaking' ? '124, 196, 255' : '94, 232, 255';
      for (let i = 0; i < bars; i += 1) {
        const f = levels.spectrum[Math.floor((i / bars) * 48)] || 0;
        const env = Math.sin((i / (bars - 1)) * Math.PI);
        const v = clamp((0.08 + f * 1.6 + amp * 0.6 * (0.5 + 0.5 * Math.sin(phase + i * 0.6))) * env, 0.04, 1);
        const bh = Math.max(2, v * (h - 6));
        g.fillStyle = `rgba(${color}, ${(0.35 + v * 0.65).toFixed(3)})`;
        g.fillRect(i * gap + gap * 0.25, (h - bh) / 2, Math.max(1.5, gap * 0.5), bh);
      }
    }, { name: 'deck-wave', fps: 40 });
  }

  /* ───────────────────────── keyboard: type-anywhere, double-Esc, shortcuts ───────────────────────── */

  let lastEsc = 0;
  document.addEventListener('keydown', (e) => {
    const target = e.target;
    const typing = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement;
    if (e.key === 'Escape') {
      const now = performance.now();
      const isDouble = now - lastEsc < 420;
      lastEsc = isDouble ? 0 : now;
      if (isDouble && e.isTrusted) {
        hardStop('Esc Esc kill switch');
        return;
      }
      if (K.overlays && K.overlays.handleEscape()) return;
      if (target === input && input.value) {
        input.value = '';
        updateGhost();
        return;
      }
      if (state.voice) stopVoice(false);
      return;
    }
    if ((e.ctrlKey || e.metaKey) && (e.key === 'm' || e.key === 'M')) {
      e.preventDefault();
      if (state.voice) stopVoice(false);
      else startVoice();
      return;
    }
    if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (K.overlays && K.overlays.isOpen()) return;
    if (e.key === '`') {
      e.preventDefault();
      if (K.overlays) K.overlays.openCapabilities();
      return;
    }
    if (e.key === '?') {
      e.preventDefault();
      if (K.overlays) K.overlays.openHelp();
      return;
    }
    const interactive = target instanceof HTMLButtonElement || (target instanceof Element && target.closest('a, [role="button"]'));
    if (e.key.length === 1 && !(interactive && (e.key === ' ' || e.key === 'Enter'))) input.focus({ preventScroll: true });
  });

  /* ───────────────────────── FPS readout + quality cycling ───────────────────────── */

  const fpsValue = $('fpsValue');
  setInterval(() => {
    fpsValue.textContent = String(Math.round(loop.stats.fps));
  }, 500);
  $('qualityBtn').addEventListener('click', () => {
    // AUTO → ULTRA → HIGH → BALANCED → LITE → AUTO
    if (quality.auto) setQuality(3, false);
    else if (quality.tier === 0) setQuality(3, true);
    else setQuality(quality.tier - 1, false);
    $('qualityValue').textContent = quality.auto ? 'AUTO' : QUALITY_LABEL[quality.tier];
    toast(`Glass optics: ${quality.auto ? 'auto-governed for 60 fps' : QUALITY_LABEL[quality.tier].toLowerCase()}`, 'info', 'OPTICS');
  });
  setQuality(window.innerWidth * window.innerHeight * (window.devicePixelRatio || 1) ** 2 > 5e6 ? 2 : 3, true);

  /* ───────────────────────── boot handoff ───────────────────────── */

  setMode('idle');
  placeGlider(true);
  captions.user('');
  capKratos.classList.add('is-empty');
  feedEmpty();

  function onBooted() {
    if (state.booted) return;
    state.booted = true;
    glass.measure();
    placeGlider(true);
    feed('info', 'Systems online', 'Cerebro 1,284 memories · 53 capabilities · safety gate armed · voice gemini_live', { ok: true, elapsed_ms: 1840 });
    say('Welcome back, sir. All systems online — fifty-three capabilities armed and the safety gate is green.');
  }
  bus.on('boot:done', onBooted);
  setTimeout(onBooted, 4200);
})();

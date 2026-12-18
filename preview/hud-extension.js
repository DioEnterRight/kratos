/* ==========================================================================
   KRATOS · hud-extension.js — peripheral HUD instruments
   Adds freestanding radar-style gauges and a signal-bus ticker around the
   existing panels. Runs after app.js; only inserts new kx- elements and
   updates their own text. No network, no dependencies.
   ========================================================================== */

(() => {
  'use strict';

  const shell = document.getElementById('appShell');
  const leftRail = document.querySelector('.rail-left');
  const rightRail = document.querySelector('.rail-right');
  if (!shell || !leftRail || !rightRail) return;

  const RING_C = 2 * Math.PI * 41; // circumference for r=41 in a 100x100 viewBox
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  const jitter = (v, amt, lo, hi) => clamp(v + (Math.random() - 0.5) * amt, lo, hi);

  /* ───────────────────────── shared builders ───────────────────────── */

  function dial({ id, label, sub, value, unit }) {
    const wrap = document.createElement('div');
    wrap.className = 'kx-gauge';
    wrap.innerHTML = `
      <div class="kx-gauge-ring">
        <svg viewBox="0 0 100 100" aria-hidden="true">
          <circle class="kx-gauge-track" cx="50" cy="50" r="41"></circle>
          <circle class="kx-gauge-ticks" cx="50" cy="50" r="47" pathLength="100"></circle>
          <circle class="kx-gauge-fill" id="${id}Fill" cx="50" cy="50" r="41" stroke-dasharray="${(RING_C * 0.82).toFixed(1)} ${RING_C.toFixed(1)}" transform="rotate(-90 50 50)"></circle>
          <circle class="kx-gauge-orbit" cx="50" cy="50" r="33"></circle>
        </svg>
        <div class="kx-gauge-center">
          <strong id="${id}Value">${value}<small>${unit}</small></strong>
          <span>${sub}</span>
        </div>
      </div>
      <span class="kx-gauge-label">${label}</span>
    `;
    return wrap;
  }

  function meterRow(label, segments, value, live = '') {
    const row = document.createElement('div');
    row.className = 'kx-meter-row';
    const name = document.createElement('span');
    name.textContent = label;
    const bar = document.createElement('span');
    bar.className = 'kx-seg-meter';
    bar.setAttribute('aria-hidden', 'true');
    for (let i = 0; i < segments; i += 1) bar.appendChild(document.createElement('i'));
    const read = document.createElement('b');
    read.textContent = value;
    if (live) read.dataset.live = live;
    row.append(name, bar, read);
    return row;
  }

  function paintMeter(row, level) {
    const bars = row.querySelectorAll('.kx-seg-meter i');
    bars.forEach((bar, i) => {
      const threshold = (i + 1) / bars.length;
      bar.classList.toggle('is-on', level >= threshold - 0.04);
    });
  }

  /* ───────────────────────── left: power + uplink ───────────────────────── */

  const power = dial({ id: 'kxPower', label: 'POWER CELL · NOMINAL', sub: 'CAPACITY', value: '98', unit: '%' });
  const uplink = document.createElement('div');
  uplink.className = 'kx-uplink';
  const uplinkTitle = document.createElement('span');
  uplinkTitle.className = 'kx-mini-title';
  uplinkTitle.innerHTML = '<i></i>UPLINK / COMMS';
  uplink.appendChild(uplinkTitle);
  const uplinkRows = [
    meterRow('LAN', 8, '6 NODES', 'lan'),
    meterRow('TLS', 8, 'SEALED', 'tls'),
    meterRow('MCP', 8, 'READY', 'mcp'),
  ];
  uplinkRows.forEach((row) => uplink.appendChild(row));

  const leftExtras = document.createElement('div');
  leftExtras.className = 'kx-row kx-row-left';
  leftExtras.append(power, uplink);
  const leftAnchor = leftRail.querySelector('.memory-panel');
  if (leftAnchor) leftAnchor.insertAdjacentElement('afterend', leftExtras);
  else leftRail.appendChild(leftExtras);

  /* ───────────────────────── right: atmosphere + subsystems ───────────────────────── */

  const atmos = dial({ id: 'kxAtmos', label: 'ATMOSPHERE · SIMULATED', sub: 'MOSTLY CLEAR', value: '30', unit: '°' });
  const matrix = document.createElement('div');
  matrix.className = 'kx-matrix';
  const matrixTitle = document.createElement('span');
  matrixTitle.className = 'kx-mini-title';
  matrixTitle.innerHTML = '<i></i>SUBSYSTEM MATRIX';
  matrix.appendChild(matrixTitle);
  const SUBSYSTEMS = [
    ['MOTOR', 0.86, 'OK'],
    ['VISION', 0.72, 'OK'],
    ['VOICE DSP', 0.64, 'READY'],
    ['CEREBRO', 0.9, 'OK'],
    ['SENTRY', 0.58, 'HOLD'],
    ['SWARM', 0.44, 'READY'],
  ];
  const matrixRows = SUBSYSTEMS.map(([name, level, state]) => {
    const row = meterRow(name, 6, state);
    paintMeter(row, level);
    matrix.appendChild(row);
    return row;
  });

  const rightRow = document.createElement('div');
  rightRow.className = 'kx-row kx-row-right';
  rightRow.append(atmos, matrix);
  const rightAnchor = rightRail.querySelector('.telemetry-panel');
  if (rightAnchor) rightAnchor.insertAdjacentElement('afterend', rightRow);
  else rightRail.appendChild(rightRow);

  /* ───────────────────────── right: disk partition ───────────────────────── */

  const disk = document.createElement('div');
  disk.className = 'kx-disk';
  disk.innerHTML = `
    <div class="kx-disk-head">
      <span class="kx-mini-title"><i></i>LOCAL VOLUME · NVME 0</span>
      <span class="kx-disk-cap">512 GB</span>
    </div>
    <div class="kx-disk-bar" aria-hidden="true">
      <i class="kx-disk-system" style="--w: 21%"></i>
      <i class="kx-disk-vault" style="--w: 37%"></i>
      <i class="kx-disk-free" style="--w: 42%"></i>
    </div>
    <div class="kx-disk-legend">
      <span><i class="kx-disk-system"></i>SYSTEM <b>108</b></span>
      <span><i class="kx-disk-vault"></i>VAULT <b>188</b></span>
      <span><i class="kx-disk-free"></i>FREE <b id="kxDiskFree">216</b></span>
    </div>
  `;
  rightRow.insertAdjacentElement('afterend', disk);

  /* ───────────────────────── signal bus ticker ───────────────────────── */

  const TICKS = [
    'CAPTURE · 5.74 MS P50',
    'MOTOR · 12 MS STEP',
    'MEMORY · 14,208 FRAGMENTS',
    'UPLINK · SEALED',
    'MCP · STDIO READY',
    'PLAN 07 · LOCAL',
    'HUD · EXCLUDED FROM CAPTURE',
    'VOICE DSP · EXECUTIVE',
    'SAFETY · HARD BRAKE ARMED',
    'DOCK · 6 NODES',
  ];
  const ticker = document.createElement('div');
  ticker.className = 'kx-ticker';
  ticker.setAttribute('aria-hidden', 'true');
  const track = document.createElement('div');
  track.className = 'kx-ticker-track';
  for (let group = 0; group < 2; group += 1) {
    const span = document.createElement('div');
    span.className = 'kx-ticker-group';
    TICKS.forEach((text, i) => {
      const item = document.createElement('span');
      item.className = 'kx-tick';
      item.textContent = text;
      if (i === TICKS.indexOf('DOCK · 6 NODES')) {
        item.classList.add('kx-tick-live');
        if (group === 0) item.id = 'kxTickDock';
      }
      span.appendChild(item);
    });
    track.appendChild(span);
  }
  ticker.appendChild(track);
  const footer = document.querySelector('.app-footer');
  if (footer) footer.insertAdjacentElement('beforebegin', ticker);
  else shell.appendChild(ticker);

  /* ───────────────────────── live simulation ───────────────────────── */

  const powerFill = document.getElementById('kxPowerFill');
  const powerValue = document.getElementById('kxPowerValue');
  const atmosFill = document.getElementById('kxAtmosFill');
  const atmosSub = document.querySelector('#kxAtmosValue')?.parentElement?.querySelector('span');
  const diskFree = document.getElementById('kxDiskFree');
  const tickDock = document.getElementById('kxTickDock');

  function paintDial(fill, fraction) {
    if (!fill) return;
    const f = clamp(fraction, 0, 1);
    fill.setAttribute('stroke-dasharray', `${(RING_C * f).toFixed(1)} ${RING_C.toFixed(1)}`);
  }

  let powerLevel = 98;
  let atmosTemp = 30;
  let diskFreeGb = 216;

  function paintLevels() {
    paintDial(powerFill, powerLevel / 100);
    paintDial(atmosFill, atmosTemp / 45);
    const rows = uplink.querySelectorAll('.kx-meter-row');
    const levels = [6 / 8, 8 / 8, 6.5 / 8];
    rows.forEach((row, i) => paintMeter(row, jitter(levels[i], 0.35, 0.25, 1)));
    matrixRows.forEach((row, i) => {
      const [name, base, state] = SUBSYSTEMS[i];
      const level = jitter(base, 0.3, 0.2, 1);
      paintMeter(row, level);
      row.querySelector('b').textContent = level < 0.4 ? 'HOLD' : state;
    });
  }

  function simulate() {
    powerLevel = jitter(powerLevel, 1.8, 96, 100);
    atmosTemp = jitter(atmosTemp, 1.4, 28.4, 32.6);
    diskFreeGb = jitter(diskFreeGb, 0.4, 215, 217);
    if (powerValue) powerValue.innerHTML = `${Math.round(powerLevel)}<small>%</small>`;
    const atmosValue = document.getElementById('kxAtmosValue');
    if (atmosValue) atmosValue.innerHTML = `${Math.round(atmosTemp)}<small>°</small>`;
    if (atmosSub) atmosSub.textContent = atmosTemp > 31 ? 'PARTLY CLEAR' : 'MOSTLY CLEAR';
    if (diskFree) diskFree.textContent = diskFreeGb.toFixed(0);
    if (tickDock) tickDock.textContent = `DOCK · ${5 + Math.round(Math.random())} NODES`;
    paintLevels();
  }

  paintLevels();
  window.setInterval(() => {
    if (!document.hidden) simulate();
  }, 2400);
})();

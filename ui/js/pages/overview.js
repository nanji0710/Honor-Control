import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, escAttr, gb, fmtRate, fmtNum, cmdAttrs, badge, note, sparkContent,
} from '../ui.js';

const MAX_TILES = 8;
const DEFAULT_TILES = ['battery', 'performance', 'refresh_rate', 'eye_care', 'backlight', 'windows_theme'];

let editMode = false;
let draftTiles = null;

// Rolling histories for the live sparklines (kept across page re-renders).
const hist = { cpu: [], gpu: [], fan: [], down: [], up: [] };
const HIST_MAX = 24;
let lastSampleAt = 0;

function durationText(minutes, t) {
  if (!minutes) return t('common.forever');
  if (minutes % 60 === 0) return t('common.hours', { n: minutes / 60 });
  return t('common.minutes', { n: minutes });
}

function describeTile(def, s, t) {
  const d = s.device;
  const disp = s.display;
  const cycling = def.kind === 'cycle';
  switch (def.id) {
    case 'battery': {
      const order = ['Disabled', 'Home', 'Office', 'Travel'];
      return {
        cycling, step: order.indexOf(d.batteryMode), on: d.batteryMode !== 'Disabled' || d.oneTimeCharge,
        value: t(`battery.${d.batteryMode}`),
        sub: `${d.batteryPercent}% · ${t(`battery.${d.batteryMode}`)}`,
        cmd: CMD.POWER_SET_BATTERY_MODE, value2: order[(order.indexOf(d.batteryMode) + 1) % order.length],
      };
    }
    case 'performance': {
      const order = ['Smart', 'Performance', 'Hunter'];
      return {
        cycling, step: order.indexOf(d.performanceMode), on: d.performanceMode !== 'Smart',
        value: t(`perf.${d.performanceMode}`), sub: t('tile.performance.sub'),
        cmd: CMD.POWER_SET_PERFORMANCE_MODE, value2: order[(order.indexOf(d.performanceMode) + 1) % order.length],
      };
    }
    case 'refresh_rate': {
      const rates = disp.supportedRates || [];
      const idx = Math.max(0, rates.indexOf(disp.currentRate));
      return {
        cycling, step: idx % 3, on: disp.refreshAuto,
        value: `${disp.currentRate} Hz`,
        sub: `${disp.width} × ${disp.height}${disp.refreshAuto ? ` · ${t('tile.refresh_rate_auto.sub')}` : ''}`,
        cmd: CMD.DISPLAY_SET_REFRESH_RATE, value2: rates[(idx + 1) % Math.max(1, rates.length)],
      };
    }
    case 'eye_care': {
      const e = disp.eyeCare;
      return {
        cycling: false, on: e.enabled,
        value: e.enabled ? t('tile.stateOn') : t('tile.stateOff'),
        sub: e.enabled ? t('tile.eye_care.subOn', { temp: e.temperature }) : t('tile.eye_care.subOff'),
        cmd: CMD.EYECARE_SET_ENABLED, value2: !e.enabled,
      };
    }
    case 'backlight': {
      const order = ['Off', 'Low', 'High'];
      return {
        cycling, step: order.indexOf(d.backlightLevel), on: d.backlightLevel !== 'Off',
        value: t(`backlight.${d.backlightLevel}`),
        sub: t('common.seconds', { n: d.backlightTimeoutSec }),
        cmd: CMD.KEYBOARD_SET_BACKLIGHT, value2: order[(order.indexOf(d.backlightLevel) + 1) % order.length],
      };
    }
    case 'windows_theme': {
      const dark = s.settings.windowsTheme === 'dark';
      return {
        cycling: false, on: dark,
        value: dark ? t('theme.dark') : t('theme.light'),
        sub: dark ? t('tile.windows_theme.subOn') : t('tile.windows_theme.subOff'),
        cmd: CMD.SETTINGS_SET_WINDOWS_THEME, value2: dark ? 'light' : 'dark',
      };
    }
    case 'keep_awake': {
      const k = disp.keepAwake;
      return {
        cycling: false, on: k.enabled,
        value: k.enabled ? t('tile.stateOn') : t('tile.stateOff'),
        sub: k.enabled
          ? (k.minutes ? t('tile.keep_awake.subOn', { duration: durationText(k.minutes, t) }) : t('tile.keep_awake.subForever'))
          : t('tile.keep_awake.subOff'),
        cmd: CMD.DISPLAY_SET_KEEP_AWAKE, value2: { ...k, enabled: !k.enabled },
      };
    }
    case 'windows_power_mode': {
      const order = ['BestPowerEfficiency', 'Balanced', 'BestPerformance'];
      return {
        cycling, step: order.indexOf(d.windowsPowerMode), on: d.windowsPowerMode !== 'Balanced',
        value: t(`winpower.${d.windowsPowerMode}`), sub: t('tile.windows_power_mode.sub'),
        cmd: CMD.POWER_SET_WINDOWS_POWER_MODE, value2: order[(order.indexOf(d.windowsPowerMode) + 1) % order.length],
      };
    }
    case 'one_time_full_charge':
      return {
        cycling: false, on: d.oneTimeCharge,
        value: d.oneTimeCharge ? t('tile.stateOn') : t('tile.stateOff'),
        sub: d.oneTimeCharge
          ? t('tile.one_time_full_charge.subOn', { mode: t(`battery.${d.batteryMode}`) })
          : t('tile.one_time_full_charge.subOff', { end: d.chargeEnd }),
        cmd: CMD.POWER_SET_CHARGE_ONCE, value2: !d.oneTimeCharge,
      };
    case 'lid_open_power_on':
      return {
        cycling: false, on: d.lidOpenPowerOn,
        value: d.lidOpenPowerOn ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('tile.lid_open_power_on.sub'),
        cmd: CMD.POWER_SET_LID_OPEN_POWER_ON, value2: !d.lidOpenPowerOn,
      };
    case 'touchscreen':
      return {
        cycling: false, on: d.touchscreen,
        value: d.touchscreen ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('tile.touchscreen.sub'),
        cmd: CMD.TOUCHPAD_SET_TOUCHSCREEN, value2: !d.touchscreen,
      };
    case 'color_mode': {
      const modes = (disp.colorModesAvailable || []).filter(Boolean);
      const idx = Math.max(0, modes.indexOf(disp.colorMode));
      return {
        cycling, step: idx % 3, on: disp.colorMode !== 'native',
        value: t(`color.${disp.colorMode}.name`), sub: t(`color.${disp.colorMode}.desc`),
        cmd: CMD.DISPLAY_SET_COLOR_MODE, value2: modes[(idx + 1) % Math.max(1, modes.length)],
      };
    }
    case 'natural_light':
      return {
        cycling: false, on: disp.eyeCare.naturalLight,
        value: disp.eyeCare.naturalLight ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('display.eye.natural'),
        cmd: CMD.EYECARE_SET_NATURAL_LIGHT, value2: !disp.eyeCare.naturalLight,
      };
    case 'win_key_lock': {
      const order = ['Normal', 'BlockStandalone', 'BlockAll'];
      return {
        cycling, step: order.indexOf(d.winKeyLock), on: d.winKeyLock !== 'Normal',
        value: t(`winkey.${d.winKeyLock}`), sub: t('tile.win_key_lock.sub'),
        cmd: CMD.KEYBOARD_SET_WIN_KEY_LOCK, value2: order[(order.indexOf(d.winKeyLock) + 1) % order.length],
      };
    }
    case 'fn_lock': {
      const next = d.fnLock === 'Multimedia' ? 'FunctionKeys' : 'Multimedia';
      return {
        cycling: false, on: d.fnLock === 'FunctionKeys',
        value: t(`fnlock.${d.fnLock}`), sub: t('keyboard.fn.meta'),
        cmd: CMD.KEYBOARD_SET_FN_LOCK, value2: next,
      };
    }
    case 'call_noise_reduction':
      return {
        cycling: false, on: s.audio.callNoise,
        value: s.audio.callNoise ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('tile.call_noise_reduction.sub'),
        cmd: CMD.AUDIO_SET_CALL_NOISE, value2: !s.audio.callNoise,
      };
    case 'mic_scene': {
      const order = ['Single', 'Group', 'Ambient'];
      const scene = s.audio.micScene;
      return {
        cycling, step: order.indexOf(scene), on: scene !== 'Single',
        value: t(`micScene.${scene}`), sub: t(`micScene.${scene}.desc`),
        cmd: CMD.AUDIO_SET_MIC_SCENE, value2: order[(order.indexOf(scene) + 1) % order.length],
      };
    }
    case 'speaker_profile': {
      const list = s.audio.speakerProfiles || [];
      const idx = Math.max(0, list.indexOf(s.audio.speakerProfile));
      const p = s.audio.speakerProfile;
      return {
        cycling, step: idx % 3, on: p !== 'standard',
        value: t(`speaker.${p}`), sub: t(`speaker.${p}.desc`),
        cmd: CMD.AUDIO_SET_SPEAKER_PROFILE, value2: list[(idx + 1) % Math.max(1, list.length)],
      };
    }
    case 'auto_start':
      return {
        cycling: false, on: s.settings.startup,
        value: s.settings.startup ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('tile.auto_start.sub'),
        cmd: CMD.SETTINGS_SET_STARTUP, value2: !s.settings.startup,
      };
    case 'touchpad_pressure': {
      const p = d.touchpad.pressure;
      return {
        cycling, step: p === 'Low' ? 0 : 1, on: p === 'High',
        value: t(`touch.feel.${p.toLowerCase()}`), sub: t('tile.touchpad_pressure.sub'),
        cmd: CMD.TOUCHPAD_SET_PRESSURE, value2: p === 'Low' ? 'High' : 'Low',
      };
    }
    case 'touchpad_haptics': {
      const order = ['Low', 'Medium', 'High'];
      const p = d.touchpad.haptics;
      return {
        cycling, step: order.indexOf(p), on: p !== 'Low',
        value: t(`touch.feel.${p.toLowerCase()}`), sub: t('tile.touchpad_haptics.sub'),
        cmd: CMD.TOUCHPAD_SET_HAPTICS, value2: order[(order.indexOf(p) + 1) % order.length],
      };
    }
    case 'gesture_brightness':
    case 'gesture_volume':
    case 'gesture_control_center':
    case 'gesture_corners': {
      const map = {
        gesture_brightness: 'brightness', gesture_volume: 'volume',
        gesture_control_center: 'controlCenter', gesture_corners: 'windowCorners',
      };
      const gesture = map[def.id];
      const on = !!d.touchpad.gestures[gesture];
      return {
        cycling: false, on,
        value: on ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t(def.descKey || 'tile.gesture.sub'),
        cmd: CMD.TOUCHPAD_SET_GESTURE, value2: { gesture, enabled: !on },
      };
    }
    case 'refresh_rate_auto':
      return {
        cycling: false, on: disp.refreshAuto,
        value: disp.refreshAuto ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('tile.refresh_rate_auto.sub'),
        cmd: CMD.DISPLAY_SET_REFRESH_RULES,
        value2: { auto: !disp.refreshAuto, batteryRate: disp.batteryRate, acRate: disp.acRate, skipFullscreen: disp.skipFullscreen },
      };
    case 'backlight_schedule': {
      const sch = d.backlightSchedule;
      return {
        cycling: false, on: sch.enabled,
        value: sch.enabled ? t('tile.stateOn') : t('tile.stateOff'),
        sub: t('tile.backlight_schedule.sub', { start: sch.start, end: sch.end }),
        cmd: CMD.KEYBOARD_SET_BACKLIGHT_SCHEDULE, value2: { ...sch, enabled: !sch.enabled },
      };
    }
    default:
      return { cycling: false, on: false, value: '', sub: '', cmd: '', value2: null };
  }
}

/** Tile catalog. `cap` gates availability through state.capabilities. */
const TILES = [
  { id: 'battery', icon: 'battery', color: 'green', cap: 'chargeLimit', page: 'power', kind: 'cycle', nameKey: 'tile.battery.name' },
  { id: 'one_time_full_charge', icon: 'bolt', color: 'green', cap: 'oneTimeCharge', page: 'power', kind: 'toggle', nameKey: 'tile.one_time_full_charge.name' },
  { id: 'performance', icon: 'bolt', color: 'red', cap: 'performanceModes', page: 'power', kind: 'cycle', nameKey: 'tile.performance.name' },
  { id: 'windows_power_mode', icon: 'plug', color: 'orange', cap: 'windowsPowerMode', page: 'power', kind: 'cycle', nameKey: 'tile.windows_power_mode.name' },
  { id: 'keep_awake', icon: 'awake', color: 'cyan', cap: 'keepAwake', page: 'display', kind: 'toggle', nameKey: 'tile.keep_awake.name' },
  { id: 'lid_open_power_on', icon: 'laptop', color: 'orange', cap: 'lidOpenPowerOn', page: 'power', kind: 'toggle', nameKey: 'tile.lid_open_power_on.name' },
  { id: 'refresh_rate', icon: 'rotate', color: 'blue', cap: 'refreshRate', page: 'display', kind: 'cycle', nameKey: 'tile.refresh_rate.name' },
  { id: 'refresh_rate_auto', icon: 'sync', color: 'blue', cap: 'refreshRate', page: 'display', kind: 'toggle', nameKey: 'tile.refresh_rate_auto.name' },
  { id: 'color_mode', icon: 'palette', color: 'pink', cap: 'colorModes', page: 'display', kind: 'cycle', nameKey: 'tile.color_mode.name' },
  { id: 'eye_care', icon: 'eye', color: 'teal', cap: 'eyeCare', page: 'display', kind: 'toggle', nameKey: 'tile.eye_care.name' },
  { id: 'natural_light', icon: 'sun', color: 'teal', cap: 'naturalLight', page: 'display', kind: 'toggle', nameKey: 'tile.natural_light.name' },
  { id: 'backlight', icon: 'keyboard', color: 'purple', cap: 'backlight', page: 'keyboard', kind: 'cycle', nameKey: 'tile.backlight.name' },
  { id: 'backlight_schedule', icon: 'awake', color: 'purple', cap: 'backlightSchedule', page: 'keyboard', kind: 'toggle', nameKey: 'tile.backlight_schedule.name' },
  { id: 'fn_lock', icon: 'keyboard', color: 'blue', cap: 'fnLock', page: 'keyboard', kind: 'toggle', nameKey: 'tile.fn_lock.name' },
  { id: 'win_key_lock', icon: 'lock', color: 'red', cap: 'winKeyLock', page: 'keyboard', kind: 'cycle', nameKey: 'tile.win_key_lock.name' },
  { id: 'touchscreen', icon: 'touch', color: 'cyan', cap: 'touchscreen', page: 'keyboard', kind: 'toggle', nameKey: 'tile.touchscreen.name' },
  { id: 'touchpad_pressure', icon: 'touch', color: 'pink', cap: 'forcePad', page: 'keyboard', kind: 'cycle', nameKey: 'tile.touchpad_pressure.name' },
  { id: 'touchpad_haptics', icon: 'touch', color: 'pink', cap: 'forcePad', page: 'keyboard', kind: 'cycle', nameKey: 'tile.touchpad_haptics.name' },
  { id: 'gesture_brightness', icon: 'bright', color: 'cyan', cap: 'touchpad', page: 'keyboard', kind: 'toggle', nameKey: 'tile.gesture_brightness.name', descKey: 'gesture.brightness.desc' },
  { id: 'gesture_volume', icon: 'volume', color: 'cyan', cap: 'touchpad', page: 'keyboard', kind: 'toggle', nameKey: 'tile.gesture_volume.name', descKey: 'gesture.volume.desc' },
  { id: 'gesture_control_center', icon: 'window', color: 'purple', cap: 'touchpad', page: 'keyboard', kind: 'toggle', nameKey: 'tile.gesture_control_center.name', descKey: 'gesture.controlCenter.desc' },
  { id: 'gesture_corners', icon: 'grid', color: 'orange', cap: 'touchpad', page: 'keyboard', kind: 'toggle', nameKey: 'tile.gesture_corners.name', descKey: 'gesture.windowCorners.desc' },
  { id: 'windows_theme', icon: 'moon', color: 'pink', cap: null, page: 'settings', kind: 'toggle', nameKey: 'tile.windows_theme.name' },
  { id: 'speaker_profile', icon: 'volume', color: 'orange', cap: 'speaker', page: 'audio', kind: 'cycle', nameKey: 'tile.speaker_profile.name' },
  { id: 'mic_scene', icon: 'mic', color: 'green', cap: 'microphone', page: 'audio', kind: 'cycle', nameKey: 'tile.mic_scene.name' },
  { id: 'call_noise_reduction', icon: 'phone', color: 'red', cap: 'callNoise', page: 'audio', kind: 'toggle', nameKey: 'tile.call_noise_reduction.name' },
  { id: 'auto_start', icon: 'rocket', color: 'green', cap: null, page: 'settings', kind: 'toggle', nameKey: 'tile.auto_start.name' },
];
const TILE_MAP = new Map(TILES.map((tile) => [tile.id, tile]));

function pushSample(state) {
  const now = Date.now();
  if (now - lastSampleAt < 300) return;
  lastSampleAt = now;
  const d = state.device;
  const sys = state.system;
  const push = (arr, v) => {
    arr.push(Number(v) || 0);
    if (arr.length > HIST_MAX) arr.shift();
  };
  push(hist.cpu, d.cpuTemp);
  push(hist.gpu, sys.gpuTemperatureC);
  push(hist.fan, (d.fan1Rpm + d.fan2Rpm) / 2);
  push(hist.down, sys.networkDownBytesPerSecond / 1024);
  push(hist.up, sys.networkUpBytesPerSecond / 1024);
}

function drawSparks(host) {
  const set = (key, cfg) => {
    const svg = host.querySelector(`[data-spark="${key}"]`);
    if (svg) svg.innerHTML = sparkContent(cfg);
  };
  set('cpu', { points: hist.cpu, color: 'blue' });
  set('gpu', { points: hist.gpu, color: 'purple' });
  set('fan', { points: hist.fan, color: 'green' });
  set('net', { points: hist.down, color: 'cyan', points2: hist.up, color2: 'pink' });
}

function liveHtml(state, t) {
  const d = state.device;
  const sys = state.system;
  const memPct = sys.memoryTotalBytes ? (sys.memoryUsedBytes / sys.memoryTotalBytes) * 100 : 0;
  const memAvail = Math.max(0, (sys.memoryTotalBytes - sys.memoryUsedBytes) / 1024 ** 3).toFixed(1);
  const batteryPct = Math.max(0, Math.min(100, Math.round(d.batteryPercent)));
  const batteryState = d.batteryCharging
    ? t('overview.batteryCharging')
    : (d.batteryPercent >= 99 ? t('overview.batteryFull') : t('overview.batteryDischarging'));
  return {
    cpuTemp: `${Math.round(d.cpuTemp)}<small>°C</small>`,
    cpuSub: esc(t('overview.cpuSub', { load: Math.round(sys.cpuLoadPercent), power: Number(sys.cpuPackageWatts).toFixed(1) })),
    gpuVal: `${gb(sys.gpuMemoryUsedBytes)}<small> / ${Math.round(sys.gpuMemoryTotalBytes / 1024 ** 3)} GB</small>`,
    gpuSub: esc(`${Math.round(sys.gpuTemperatureC)} °C · ${Math.round(sys.gpuUtilizationPercent)}% · ${Number(sys.gpuPowerWatts).toFixed(1)} W`),
    memVal: `${gb(sys.memoryUsedBytes)}<small> / ${Math.round(sys.memoryTotalBytes / 1024 ** 3)} GB</small>`,
    memSub: esc(t('overview.memSub', { pct: memPct.toFixed(1), avail: memAvail })),
    memMeter: memPct,
    fanVal: `${fmtNum(Math.round((d.fan1Rpm + d.fan2Rpm) / 2))}<small> RPM</small>`,
    fanSub: esc(t('overview.fanSub', { fan1: fmtNum(d.fan1Rpm), fan2: fmtNum(d.fan2Rpm) })),
    batteryVal: `${batteryPct}<small>%</small>`,
    batterySub: esc(`${batteryState} · ${t(`battery.${d.batteryMode}`)}`),
    batteryRing: batteryPct,
    netVal: `${esc(fmtRate(sys.networkDownBytesPerSecond))}<small> / </small>${esc(fmtRate(sys.networkUpBytesPerSecond))}`,
    netSub: esc(t('overview.netSub')),
  };
}

function applyLive(host, state, t) {
  const vals = liveHtml(state, t);
  const setHtml = (key, html) => {
    const el = host.querySelector(`[data-live="${key}"]`);
    if (el) el.innerHTML = html;
  };
  setHtml('cpuTemp', vals.cpuTemp);
  setHtml('cpuSub', vals.cpuSub);
  setHtml('gpuVal', vals.gpuVal);
  setHtml('gpuSub', vals.gpuSub);
  setHtml('memVal', vals.memVal);
  setHtml('memSub', vals.memSub);
  setHtml('fanVal', vals.fanVal);
  setHtml('fanSub', vals.fanSub);
  setHtml('batteryVal', vals.batteryVal);
  setHtml('batterySub', vals.batterySub);
  setHtml('netVal', vals.netVal);
  setHtml('netSub', vals.netSub);
  const meter = host.querySelector('[data-live="memMeter"]');
  if (meter) meter.style.width = `${vals.memMeter.toFixed(1)}%`;
  const ring = host.querySelector('[data-live="batteryRing"]');
  if (ring) {
    const circ = 2 * Math.PI * 15.5;
    ring.setAttribute('stroke-dasharray', `${((vals.batteryRing / 100) * circ).toFixed(2)} ${circ.toFixed(2)}`);
  }
}

function renderTile(def, state, t, index, total, editing) {
  const desc = describeTile(def, state, t);
  const name = t(def.nameKey);
  const dots = desc.cycling
    ? `<span class="q-cyc" aria-hidden="true"><i class="${(desc.step || 0) % 3 === 0 ? 'on' : ''}"></i><i class="${(desc.step || 0) % 3 === 1 ? 'on' : ''}"></i><i class="${(desc.step || 0) % 3 === 2 ? 'on' : ''}"></i></span>`
    : '<span class="mini-sw" aria-hidden="true"></span>';
  const tools = editing
    ? `<div class="tile-tools">
        <button type="button" class="tile-tool" data-tile-left="${def.id}" aria-label="${escAttr(`${t('common.moveLeft')} ${name}`)}" title="${escAttr(t('common.moveLeft'))}"${index === 0 ? ' disabled' : ''}>${icon('left')}</button>
        <button type="button" class="tile-tool" data-tile-right="${def.id}" aria-label="${escAttr(`${t('common.moveRight')} ${name}`)}" title="${escAttr(t('common.moveRight'))}"${index === total - 1 ? ' disabled' : ''}>${icon('right')}</button>
        <button type="button" class="tile-tool danger" data-tile-remove="${def.id}" aria-label="${escAttr(`${t('common.remove')} ${name}`)}" title="${escAttr(t('common.remove'))}">${icon('trash')}</button>
      </div>`
    : `<button type="button" class="q-goto" data-goto="${def.page}" aria-label="${escAttr(t('overview.quick.open', { name }))}" title="${escAttr(t('overview.quick.open', { name }))}">${icon('chevron')}</button>`;
  return `<div class="q-wrap card ${def.color}${desc.on ? ' on' : ''}${editing ? ' edit' : ''}">
    <button type="button" class="q-tile" data-tile="${def.id}"${editing ? ' tabindex="-1" aria-disabled="true"' : ''}>
      <div class="q-top"><span class="tile ${def.color}">${icon(def.icon)}</span>${dots}</div>
      <div class="q-name">${esc(name)}</div>
      <div class="q-val">${esc(desc.value)}</div>
      <div class="q-sub">${esc(desc.sub)}</div>
    </button>
    ${tools}
  </div>`;
}

function renderQuick(ctx) {
  const { state, t, caps } = ctx;
  const available = TILES.filter((def) => !def.cap || caps[def.cap]);
  const source = editMode && draftTiles ? draftTiles : (state.tiles || DEFAULT_TILES);
  const tiles = source.map((id) => TILE_MAP.get(id)).filter((def) => def && (!def.cap || caps[def.cap]));
  const editing = editMode;
  const addable = editMode ? available.filter((def) => !(draftTiles || []).includes(def.id)) : [];
  const grid = tiles.map((def, i) => renderTile(def, state, t, i, tiles.length, editing)).join('');
  const addChips = editing
    ? `<div class="add-tiles">
        <div class="sub-label">${esc(t('overview.quick.addLabel'))}<span class="r">${esc(t('overview.quick.addHint'))}</span></div>
        ${tiles.length >= MAX_TILES
          ? `<div class="empty">${esc(t('overview.quick.maxReached'))}</div>`
          : addable.length === 0
            ? `<div class="empty">${esc(t('overview.quick.allAdded'))}</div>`
            : `<div class="chips">${addable.map((def) => `<button type="button" class="chip-btn" data-add-tile="${def.id}">${icon('plus')}${esc(t(def.nameKey))}</button>`).join('')}</div>`}
      </div>`
    : '';
  return `<div class="sec-head">
      <h2>${esc(t('overview.quick.title'))}</h2>
      <span class="sec-hint">${esc(editing ? t('overview.quick.editHint') : t('overview.quick.hint'))}</span>
      ${editing
        ? `<button type="button" class="btn sm sec" data-tiles-reset>${icon('refresh')}${esc(t('overview.quick.reset'))}</button>
           <button type="button" class="btn sm pri" data-tiles-done>${icon('check')}${esc(t('overview.quick.done'))}</button>`
        : `<button type="button" class="btn sm sec" data-tiles-edit ${tiles.length === 0 ? 'disabled' : ''}>${icon('edit')}${esc(t('overview.quick.edit'))}</button>`}
    </div>
    <div class="quick-grid">${grid}</div>
    ${addChips}
    ${ctx.statusHtml('tiles')}`;
}

export default {
  id: 'overview',
  icon: 'grid',
  color: 'blue',
  titleKey: 'nav.overview',
  descKey: 'page.overview.desc',

  render(ctx) {
    const { state, t } = ctx;
    pushSample(state);
    const live = liveHtml(state, t);
    const d = state.device;
    const sys = state.system;
    const memPct = sys.memoryTotalBytes ? (sys.memoryUsedBytes / sys.memoryTotalBytes) * 100 : 0;
    const batteryPct = Math.max(0, Math.min(100, Math.round(d.batteryPercent)));
    const circ = 2 * Math.PI * 15.5;
    return `
      <div class="sec-head">
        <h2>${esc(t('overview.stats.title'))}</h2>
        <span class="live"><i></i>${esc(t('overview.stats.live'))}</span>
      </div>
      <div class="stat-grid">
        <div class="stat-card card blue">
          <div class="stat-top"><span class="tile blue">${icon('cpu')}</span><span class="stat-name">${esc(t('overview.stats.cpu'))}</span>
            <svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" data-spark="cpu" aria-hidden="true"></svg></div>
          <div class="stat-val" data-live="cpuTemp">${live.cpuTemp}</div>
          <div class="stat-sub" data-live="cpuSub">${live.cpuSub}</div>
        </div>
        <div class="stat-card card purple">
          <div class="stat-top"><span class="tile purple">${icon('gpu')}</span><span class="stat-name">${esc(t('overview.stats.gpu'))}</span>
            <svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" data-spark="gpu" aria-hidden="true"></svg></div>
          <div class="stat-val md" data-live="gpuVal">${live.gpuVal}</div>
          <div class="stat-sub" data-live="gpuSub">${live.gpuSub}</div>
        </div>
        <div class="stat-card card cyan">
          <div class="stat-top"><span class="tile cyan">${icon('mem')}</span><span class="stat-name">${esc(t('overview.stats.mem'))}</span></div>
          <div class="stat-val md" data-live="memVal">${live.memVal}</div>
          <div class="stat-sub" data-live="memSub">${live.memSub}</div>
          <div class="meter"><i data-live="memMeter" style="width:${memPct.toFixed(1)}%"></i></div>
        </div>
        <div class="stat-card card green">
          <div class="stat-top"><span class="tile green">${icon('fan')}</span><span class="stat-name">${esc(t('overview.stats.fan'))}</span>
            <svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" data-spark="fan" aria-hidden="true"></svg></div>
          <div class="stat-val" data-live="fanVal">${live.fanVal}</div>
          <div class="stat-sub" data-live="fanSub">${live.fanSub}</div>
        </div>
        <div class="stat-card card orange">
          <div class="stat-top"><span class="tile orange">${icon('battery')}</span><span class="stat-name">${esc(t('overview.stats.battery'))}</span>
            <svg class="ring orange" viewBox="0 0 40 40" aria-hidden="true"><circle class="bg" cx="20" cy="20" r="15.5"/><circle class="fg" data-live="batteryRing" cx="20" cy="20" r="15.5" stroke-dasharray="${((batteryPct / 100) * circ).toFixed(2)} ${circ.toFixed(2)}"/></svg></div>
          <div class="stat-val" data-live="batteryVal">${live.batteryVal}</div>
          <div class="stat-sub" data-live="batterySub">${live.batterySub}</div>
        </div>
        <div class="stat-card card pink">
          <div class="stat-top"><span class="tile pink">${icon('net')}</span><span class="stat-name">${esc(t('overview.stats.net'))}</span>
            <svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" data-spark="net" aria-hidden="true"></svg></div>
          <div class="stat-val sm" data-live="netVal">${live.netVal}</div>
          <div class="stat-sub" data-live="netSub">${live.netSub}</div>
        </div>
      </div>
      ${renderQuick(ctx)}`;
  },

  bind(host, ctx) {
    drawSparks(host);
    host.onclick = async (e) => {
      const target = e.target.closest('button');
      if (!target || !host.contains(target)) return;
      const { t, state, caps } = ctx;

      if (target.matches('[data-tiles-edit]')) {
        editMode = true;
        draftTiles = (state.tiles || DEFAULT_TILES).slice();
        ctx.rerender();
        return;
      }
      if (target.matches('[data-tiles-done]')) {
        editMode = false;
        draftTiles = null;
        ctx.rerender();
        return;
      }
      if (target.matches('[data-tiles-reset]')) {
        const defaults = DEFAULT_TILES.filter((id) => {
          const def = TILE_MAP.get(id);
          return def && (!def.cap || caps[def.cap]);
        });
        draftTiles = defaults;
        ctx.rerender();
        const res = await ctx.run(CMD.TILES_SET, defaults, { statusKey: 'tiles', successText: t('overview.quick.status') });
        if (res.outcome !== 'applied') { draftTiles = (ctx.state.tiles || DEFAULT_TILES).slice(); ctx.rerender(); }
        return;
      }
      if (target.matches('[data-add-tile]')) {
        const id = target.dataset.addTile;
        const list = (draftTiles || state.tiles || []).slice();
        if (list.includes(id) || list.length >= MAX_TILES) return;
        list.push(id);
        draftTiles = list;
        ctx.rerender();
        const res = await ctx.run(CMD.TILES_SET, list, { statusKey: 'tiles', successText: t('overview.quick.status') });
        if (res.outcome !== 'applied') { draftTiles = (ctx.state.tiles || DEFAULT_TILES).slice(); ctx.rerender(); }
        return;
      }
      if (target.matches('[data-tile-left], [data-tile-right], [data-tile-remove]')) {
        const list = (draftTiles || state.tiles || []).slice();
        let next = list;
        if (target.matches('[data-tile-remove]')) {
          next = list.filter((id) => id !== target.dataset.tileRemove);
        } else {
          const id = target.dataset.tileLeft || target.dataset.tileRight;
          const idx = list.indexOf(id);
          const swap = target.matches('[data-tile-left]') ? idx - 1 : idx + 1;
          if (idx < 0 || swap < 0 || swap >= list.length) return;
          next = list.slice();
          [next[idx], next[swap]] = [next[swap], next[idx]];
        }
        draftTiles = next;
        ctx.rerender();
        const res = await ctx.run(CMD.TILES_SET, next, { statusKey: 'tiles', successText: t('overview.quick.status') });
        if (res.outcome !== 'applied') { draftTiles = (ctx.state.tiles || DEFAULT_TILES).slice(); ctx.rerender(); }
        return;
      }
      if (target.matches('[data-tile]') && !editMode) {
        const def = TILE_MAP.get(target.dataset.tile);
        if (!def || (def.cap && !caps[def.cap])) return;
        const desc = describeTile(def, state, t);
        if (!desc.cmd) return;
        await ctx.run(desc.cmd, desc.value2, { statusKey: 'tiles' });
      }
    };
  },

  sensors(host, ctx) {
    pushSample(ctx.state);
    applyLive(host, ctx.state, ctx.t);
    drawSparks(host);
  },

  escape(ctx) {
    if (editMode) {
      editMode = false;
      draftTiles = null;
      ctx.rerender();
      return true;
    }
    return false;
  },

  reset() {
    editMode = false;
    draftTiles = null;
  },
};

import * as api from './api.js';
import { CMD, WINDOW_ACTIONS } from './api.js';
import { t, setLang, getLang, htmlLang } from './i18n.js';
import { icon } from './icons.js';
import { esc, escAttr, syncRange } from './ui.js';
import { PAGES, PAGE_MAP } from './pages/index.js';

const shell = document.getElementById('shell');
const overlayRoot = document.getElementById('overlay-root');
const toastEl = document.getElementById('toast');

let boot = null;
let state = null;
let caps = {};
let enabledPages = new Set();
let currentPageId = 'overview';
let currentPageObj = null;
let pageCtx = null;
let pageHost = null;
let pagesWrap = null;
let version = '';
let currentLang = 'zh';
let themeMode = 'dark';
let preferredTheme = null;
let preferredLang = null;
let preferredTopmost = null;
let preferredPlacement = null;
let statusStore = new Map();
const inflight = new Set();
let navToken = 0;
let lastRenderedPageId = '';
let toastTimer = null;
let stateChain = Promise.resolve();

// ---------- state shape normalization (defensive against partial backend payloads) ----------

function deepMerge(base, over) {
  if (over === undefined || over === null) return base;
  if (Array.isArray(over) || typeof over !== 'object') return over;
  const out = { ...(base && typeof base === 'object' && !Array.isArray(base) ? base : {}) };
  for (const key of Object.keys(over)) {
    const b = out[key];
    const o = over[key];
    if (b && typeof b === 'object' && !Array.isArray(b) && o && typeof o === 'object' && !Array.isArray(o)) out[key] = deepMerge(b, o);
    else out[key] = o;
  }
  return out;
}

function stateDefaults() {
  return {
    revision: 0,
    device: {
      performanceMode: 'Smart', batteryMode: 'Disabled', chargeStart: 0, chargeEnd: 100,
      batteryPercent: 0, batteryCharging: false, batteryHealthPercent: 0, cycleCount: 0,
      oneTimeCharge: false, cpuTemp: 0, batteryTemp: 0, fan1Rpm: 0, fan2Rpm: 0,
      fnLock: 'Multimedia', lidOpenPowerOn: false, backlightLevel: 'Off', backlightTimeoutSec: 60,
      backlightSchedule: { enabled: false, start: '19:00', end: '23:00', level: 'Low' },
      winKeyLock: 'Normal', ctrlWinToggle: false,
      hotkeys: { F7: 'MicMute', F8: 'Camera', F10: 'ControlPanel', F12: 'Screenshot', FnR: 'RefreshRate', Yoyo: 'ControlPanel' },
      fanNoiseMode: 'Standard', fanLevel: 0, gpuMode: 'Hybrid', gpuModePending: null,
      cpuLimits: { pl1: 45, pl2: 65, tau: 28, tcc: 95 },
      cpuLimitsDefault: { pl1: 45, pl2: 65, tau: 28, tcc: 95 },
      gpuOverclock: { enabled: false, core: 0, memory: 0 },
      windowsPowerMode: 'Balanced', powerAutoSwitch: false, powerAcMode: 'Balanced', powerBatteryMode: 'Balanced',
      alerts: { lowBattery: false, lowBatteryThreshold: 20, lowCharger: false },
      touchpad: {
        generation: 'legacy', pressure: 'High', haptics: 'Medium',
        gestures: { brightness: false, volume: false, controlCenter: false, windowCorners: false },
      },
      touchscreen: false,
    },
    system: {
      cpuLoadPercent: 0, memoryUsedBytes: 0, memoryTotalBytes: 0,
      gpuMemoryUsedBytes: 0, gpuMemoryTotalBytes: 0, gpuTemperatureC: 0,
      gpuUtilizationPercent: 0, gpuPowerWatts: 0,
      networkDownBytesPerSecond: 0, networkUpBytesPerSecond: 0,
      batteryPowerWatts: 0, cpuPackageWatts: 0,
    },
    display: {
      currentRate: 60, width: 1920, height: 1080, bitDepth: 8, supportedRates: [60],
      refreshAuto: false, batteryRate: 60, acRate: 60, skipFullscreen: true,
      keepAwake: { enabled: false, minutes: 30, stopOnUnplug: true },
      externalMonitors: [], externalSync: false, colorModesAvailable: [], colorMode: 'native',
      colorProfileMissing: false, hdrEnabled: false,
      eyeCare: { enabled: false, temperature: 50, preset: 'Standard', naturalLight: false, schedule: { mode: 'off', start: '20:00', end: '07:00' } },
      screenMode: 'Off',
    },
    audio: { speakerProfiles: [], speakerProfile: 'standard', micScene: 'Single', callNoise: false },
    services: {
      honor: { installed: false, running: 0, total: 0, disabled: false },
      qianxin: { installed: false, enabled: false },
      hotkeysEnabled: true, lastOperation: null,
    },
    settings: {
      theme: preferredTheme || boot?.theme || 'dark', language: preferredLang || currentLang || 'zh', windowsTheme: 'dark',
      wallpapers: { light: null, dark: null },
      placement: preferredPlacement || boot?.placement || 'center',
      topmost: preferredTopmost !== null ? preferredTopmost : !!boot?.topmost,
      startup: false, notifications: true,
      updates: { status: 'idle', latestVersion: null }, selfTest: null,
      privileged: { taskReady: true, taskVersion: 0, boundPath: false, lastWrite: null },
    },
    tiles: ['battery', 'performance', 'refresh_rate', 'eye_care', 'backlight', 'windows_theme'],
    drivers: { model: '', serial: '', biosVersion: '', checkedAt: null, progress: null, transferKind: null, lastResult: null, entries: [] },
    capabilities: {},
  };
}

function normalizeState(raw) {
  return deepMerge(stateDefaults(), raw && typeof raw === 'object' ? raw : {});
}

// ---------- helpers ----------

function toast(text, isError = false) {
  if (!text) return;
  toastEl.textContent = text;
  toastEl.classList.toggle('err', !!isError);
  toastEl.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toastEl.classList.remove('show'), 2200);
}

function resolveTheme() {
  if (themeMode === 'light') return 'light';
  if (themeMode === 'dark') return 'dark';
  return window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

function applyTheme(mode, { animate = false } = {}) {
  themeMode = mode || 'dark';
  const resolved = resolveTheme();
  const apply = () => { document.documentElement.dataset.theme = resolved; };
  const reduce = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (animate && typeof document.startViewTransition === 'function' && !reduce) {
    try { document.startViewTransition(apply); } catch { apply(); }
  } else {
    apply();
  }
  updateWindowButtons();
}

function updateWindowButtons() {
  const themeBtn = document.getElementById('themeBtn');
  const pinBtn = document.getElementById('pinBtn');
  if (!themeBtn || !pinBtn) return;
  const dark = resolveTheme() === 'dark';
  themeBtn.innerHTML = icon(dark ? 'sun' : 'moon');
  const themeLabel = dark ? t('win.themeToLight') : t('win.themeToDark');
  themeBtn.setAttribute('aria-label', themeLabel);
  themeBtn.title = themeLabel;
  const pinned = !!state?.settings?.topmost;
  pinBtn.innerHTML = icon('pin');
  pinBtn.classList.toggle('on', pinned);
  pinBtn.setAttribute('aria-pressed', pinned ? 'true' : 'false');
  const pinLabel = pinned ? t('win.unpin') : t('win.pin');
  pinBtn.setAttribute('aria-label', pinLabel);
  pinBtn.title = pinLabel;
}

function updateHwCard() {
  const host = document.getElementById('hwCard');
  if (!host || !state) return;
  const priv = state.settings?.privileged || {};
  const ready = priv.taskReady !== false;
  host.innerHTML = `<div class="hw-card">
    <div class="hw-top">
      <span class="tile accent">${icon('shield')}</span>
      ${esc(t('hw.title'))}
      <span class="hw-state${ready ? '' : ' warn'}"><i></i>${esc(ready ? t('hw.ready') : t('hw.needAuth'))}</span>
    </div>
    <div class="hw-sub">${esc(ready ? t('hw.sub') : t('settings.task.needAuth'))}${priv.lastWrite ? `<br>${esc(t('hw.lastWrite', { time: priv.lastWrite }))}` : ''}</div>
    <div class="hw-bar"><i style="width:${ready ? 100 : 35}%"></i></div>
  </div>`;
}

function renderSidebar() {
  const nav = document.getElementById('nav');
  const brand = document.getElementById('brandText');
  if (!nav) return;
  if (brand) brand.innerHTML = `<b>MagicBook Helper</b><small>${esc(t('app.subtitle'))}</small>`;
  const items = PAGES.filter((page) => enabledPages.has(page.id));
  nav.innerHTML = items.map((page) => {
    const active = page.id === currentPageId;
    const title = t(page.titleKey);
    return `<button type="button" class="nav-item${active ? ' active' : ''}" data-page="${page.id}"${active ? ' aria-current="page"' : ''} title="${escAttr(title)}" aria-label="${escAttr(title)}">
      <span class="nav-ico ${page.color}">${icon(page.icon)}</span>
      <span class="nav-label">${esc(title)}</span>
    </button>`;
  }).join('');
  updateHwCard();
  updateWindowButtons();
}

// ---------- statuses & context ----------

function statusKeyOf(pageId, key) {
  return `${pageId}:${key}`;
}

function setStatus(pageId, key, kind, text) {
  if (!key) return;
  statusStore.set(statusKeyOf(pageId, key), { kind: kind || '', text: text || '' });
  if (currentPageId !== pageId || !pageHost) return;
  const node = pageHost.querySelector(`[data-status="${CSS.escape(key)}"]`);
  if (node) {
    node.className = `status${kind ? ` ${kind}` : ''}`;
    node.textContent = text || '';
  }
}

function statusHtml(pageId, key) {
  const entry = statusStore.get(statusKeyOf(pageId, key)) || { kind: '', text: '' };
  return `<div class="status${entry.kind ? ` ${entry.kind}` : ''}" data-status="${escAttr(key)}" role="status" aria-live="polite">${esc(entry.text)}</div>`;
}

function createCtx(pageId) {
  const ctx = {
    pageId,
    host: null,
    state,
    caps,
    t,
    lang: currentLang,
    version,
    icon,
    statusHtml(key) { return statusHtml(pageId, key); },
    setStatus(key, kind, text) { setStatus(pageId, key, kind, text); },
    async run(command, value, opts = {}) { return runCommand(pageId, command, value, opts); },
    act(action) { return handleWindowAction(action); },
    confirm(options) { return confirmDialog(options); },
    toast,
    rerender() { if (currentPageId === pageId) renderCurrentPage(); },
    navigate,
  };
  return ctx;
}

async function runCommand(pageId, command, value, opts = {}) {
  const key = `${command}|${JSON.stringify(value ?? null)}`;
  if (inflight.has(key)) return { outcome: 'busy', response: null };
  inflight.add(key);
  const statusKey = opts.statusKey;
  if (statusKey) setStatus(pageId, statusKey, 'busy', t('status.applying'));
  let res;
  try {
    res = await api.execute(command, value);
  } catch (error) {
    res = { outcome: 'failed', message: String(error?.message || error) };
  } finally {
    inflight.delete(key);
  }
  const outcome = res?.outcome || 'failed';
  if (outcome === 'applied') {
    // Keep appearance choices even when the backend stores them only in bootstrap.
    if (command === CMD.SETTINGS_SET_THEME && typeof value === 'string') {
      preferredTheme = value;
      applyTheme(value, { animate: true });
    } else if (command === CMD.SETTINGS_SET_LANGUAGE && ['zh', 'en', 'ru'].includes(value)) {
      preferredLang = value;
      currentLang = value;
      setLang(value);
      document.documentElement.lang = htmlLang(value);
      statusStore.clear();
      renderSidebar();
    } else if (command === CMD.SETTINGS_SET_PLACEMENT && typeof value === 'string') {
      preferredPlacement = value;
    }
    if (statusKey) setStatus(pageId, statusKey, 'ok', opts.successText || res.message || t('status.applied'));
    await refreshState();
  } else if (outcome === 'declined') {
    if (statusKey) setStatus(pageId, statusKey, '', res.message || t('status.declined'));
  } else if (outcome === 'busy') {
    if (statusKey) setStatus(pageId, statusKey, 'warn', res.message || t('status.busy'));
  } else if (outcome === 'unconfirmed') {
    if (statusKey) setStatus(pageId, statusKey, 'warn', res.message || t('status.unconfirmed'));
    await refreshState();
  } else {
    if (statusKey) setStatus(pageId, statusKey, 'err', res.message || t('status.failed'));
    if (currentPageId === pageId) renderCurrentPage();
  }
  return { outcome, response: res };
}

// ---------- dialog ----------

function confirmDialog({ title, body, ok, danger = false }) {
  return new Promise((resolve) => {
    const previousFocus = document.activeElement;
    const wrap = document.createElement('div');
    wrap.className = 'dialog-backdrop';
    wrap.innerHTML = `<div class="dialog" role="dialog" aria-modal="true" aria-labelledby="dlgTitle" aria-describedby="dlgBody" tabindex="-1">
      <div class="dialog-head">
        <span class="tile ${danger ? 'red' : 'accent'}">${icon(danger ? 'warning' : 'info')}</span>
        <span class="dialog-title" id="dlgTitle">${esc(title || '')}</span>
      </div>
      <div class="dialog-body" id="dlgBody">${esc(body || '')}</div>
      <div class="dialog-actions">
        <button type="button" class="btn sec" data-dlg-cancel>${esc(t('dialog.cancel'))}</button>
        <button type="button" class="btn ${danger ? 'dan' : 'pri'}" data-dlg-ok>${esc(ok || t('common.confirm'))}</button>
      </div>
    </div>`;
    const close = (result) => {
      document.removeEventListener('keydown', onKey, true);
      wrap.remove();
      if (previousFocus && typeof previousFocus.focus === 'function') {
        try { previousFocus.focus(); } catch { /* ignore */ }
      }
      resolve(result);
    };
    const onKey = (e) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(false); return; }
      if (e.key === 'Tab') {
        const focusables = [...wrap.querySelectorAll('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])')].filter((el) => !el.disabled);
        if (!focusables.length) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (!wrap.contains(document.activeElement)) { e.preventDefault(); first.focus(); return; }
        if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
        else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
      }
    };
    wrap.addEventListener('click', (e) => { if (e.target === wrap) close(false); });
    wrap.querySelector('[data-dlg-cancel]').addEventListener('click', () => close(false));
    const okBtn = wrap.querySelector('[data-dlg-ok]');
    okBtn.addEventListener('click', () => close(true));
    document.addEventListener('keydown', onKey, true);
    overlayRoot.appendChild(wrap);
    okBtn.focus();
  });
}

// ---------- window actions ----------

async function handleWindowAction(action) {
  let res;
  try {
    res = await api.windowAction(action);
  } catch (error) {
    res = { ok: false, error: String(error?.message || error) };
  }
  if (res && res.ok === false) {
    toast(t('toast.actionFailed', { error: res.error || '' }), true);
    return res;
  }
  switch (action) {
    case WINDOW_ACTIONS.TOGGLE_TOPMOST: {
      const on = typeof res?.topmost === 'boolean' ? res.topmost : !state?.settings?.topmost;
      preferredTopmost = on;
      toast(on ? t('toast.topmostOn') : t('toast.topmostOff'));
      await refreshState();
      if (state) {
        state.settings.topmost = on;
        updateWindowButtons();
        if (currentPageId === 'settings') renderCurrentPage();
      }
      break;
    }
    case WINDOW_ACTIONS.RESET_POSITION:
      toast(t('toast.positionReset'));
      break;
    case WINDOW_ACTIONS.OPEN_LOG:
      toast(t('toast.logOpened'));
      break;
    case WINDOW_ACTIONS.OPEN_DRIVERS:
      if (res?.navigate === 'drivers' || !api.isTauri) await navigate('drivers');
      break;
    case WINDOW_ACTIONS.CLOSE:
    case WINDOW_ACTIONS.MINIMIZE:
      if (!api.isTauri) toast(action === WINDOW_ACTIONS.CLOSE ? t('win.close') : t('win.minimize'));
      break;
    default:
      break;
  }
  return res;
}

// ---------- state ----------

function ingestState(next, { sensorsOnly = false } = {}) {
  if (!next) return;
  const rawSettings = typeof next.settings === 'object' && next.settings ? next.settings : null;
  if (rawSettings) {
    if (typeof rawSettings.theme === 'string') preferredTheme = rawSettings.theme;
    if (typeof rawSettings.language === 'string') preferredLang = rawSettings.language;
    if (typeof rawSettings.topmost === 'boolean') preferredTopmost = rawSettings.topmost;
    if (typeof rawSettings.placement === 'string') preferredPlacement = rawSettings.placement;
  }
  const prev = state;
  state = normalizeState(next);
  caps = { ...(boot?.capabilities || {}), ...(state.capabilities || {}) };

  const lang = state.settings?.language || currentLang;
  if (lang && lang !== currentLang) {
    currentLang = lang;
    setLang(lang);
    document.documentElement.lang = htmlLang(lang);
    statusStore.clear();
    renderSidebar();
  }

  const mode = state.settings?.theme || boot?.theme || 'dark';
  if (mode !== themeMode) applyTheme(mode, { animate: true });

  const revisionChanged = !prev || prev.revision !== state.revision;
  if (sensorsOnly && prev && !revisionChanged && currentPageObj?.sensors && pageCtx && pageHost) {
    updateHwCard();
    updateWindowButtons();
    pageCtx.state = state;
    pageCtx.caps = caps;
    pageCtx.t = t;
    pageCtx.lang = currentLang;
    currentPageObj.sensors(pageHost, pageCtx);
    return;
  }
  updateHwCard();
  updateWindowButtons();
  renderCurrentPage();
}

function refreshState(opts = {}) {
  stateChain = stateChain.then(async () => {
    try {
      const next = await api.getState();
      ingestState(next, opts);
    } catch (error) {
      console.error(error);
    }
  }).catch((error) => console.error(error));
  return stateChain;
}

// ---------- rendering ----------

function renderCurrentPage() {
  if (!state) return;
  pageHost = document.getElementById('pageRoot');
  if (!pageHost) return;
  const page = PAGE_MAP.get(currentPageId) || PAGES.find((p) => enabledPages.has(p.id)) || PAGES[0];
  currentPageObj = page;
  const titleEl = document.getElementById('pageTitle');
  const descEl = document.getElementById('pageDesc');
  if (titleEl) titleEl.textContent = t(page.titleKey);
  if (descEl) descEl.textContent = t(page.descKey);

  document.querySelectorAll('#nav .nav-item').forEach((btn) => {
    const active = btn.dataset.page === currentPageId;
    btn.classList.toggle('active', active);
    if (active) btn.setAttribute('aria-current', 'page');
    else btn.removeAttribute('aria-current');
  });

  const ctx = createCtx(currentPageId);
  pageCtx = ctx;
  const pageChanged = lastRenderedPageId !== currentPageId;
  lastRenderedPageId = currentPageId;
  pageHost.innerHTML = page.render(ctx);
  ctx.host = pageHost;
  if (pageChanged) {
    pageHost.classList.remove('enter');
    void pageHost.offsetWidth;
    pageHost.classList.add('enter');
  }
  page.bind?.(pageHost, ctx);
}

async function navigate(pageId, { initial = false } = {}) {
  if (!PAGE_MAP.has(pageId) || !enabledPages.has(pageId)) return;
  if (!initial) {
    if (pageId === currentPageId) return;
    currentPageObj?.reset?.();
  }
  const token = ++navToken;
  currentPageId = pageId;
  renderSidebar();
  try {
    const data = await api.getPage(pageId);
    if (data && typeof data === 'object' && token === navToken && state) {
      if (pageId === 'drivers') state.drivers = normalizeState({ drivers: data }).drivers;
      else state = normalizeState({ ...state, ...data });
      caps = { ...(boot?.capabilities || {}), ...(state.capabilities || {}) };
    }
  } catch { /* get_page falls back to state */ }
  if (token !== navToken) return;
  renderCurrentPage();
  const root = document.getElementById('pageRoot');
  if (root) root.scrollTop = 0;
}

// ---------- generic delegated handlers ----------

function decodeValue(el) {
  if (!('value' in el.dataset)) return null;
  const type = el.dataset.valueType || 'string';
  const raw = el.dataset.value;
  if (type === 'bool') return raw === 'true';
  if (type === 'number') return Number(raw);
  if (type === 'json') {
    try { return JSON.parse(raw); } catch { return null; }
  }
  return raw;
}

function setupGenericHandlers() {
  pagesWrap = document.getElementById('pagesWrap');
  if (!pagesWrap) return;

  pagesWrap.addEventListener('click', async (e) => {
    const el = e.target.closest('[data-cmd], [data-window-action], [data-goto]');
    if (!el || el.disabled) return;
    if (el.dataset.goto) { await navigate(el.dataset.goto); return; }
    if (el.dataset.windowAction) { await handleWindowAction(el.dataset.windowAction); return; }
    const cmd = el.dataset.cmd;
    if (!cmd) return;
    if (el.dataset.confirm) {
      const ok = await confirmDialog({
        title: el.dataset.confirmTitle,
        body: el.dataset.confirmBody,
        ok: el.dataset.confirmOk,
        danger: el.dataset.confirmDanger === '1',
      });
      if (!ok) return;
    }
    if (!pageCtx) return;
    await pageCtx.run(cmd, decodeValue(el), { statusKey: el.dataset.statusKey });
  });

  pagesWrap.addEventListener('input', (e) => {
    if (e.target.matches && e.target.matches('input[type="range"]')) syncRange(e.target);
  });

  pagesWrap.addEventListener('change', async (e) => {
    const el = e.target;
    if (!el.matches || !el.matches('input[type="range"][data-cmd]')) return;
    if (!pageCtx) return;
    let value = Number(el.value);
    if (el.dataset.valueKey) {
      let extra = {};
      try { extra = el.dataset.extra ? JSON.parse(el.dataset.extra) : {}; } catch { extra = {}; }
      value = { ...extra, [el.dataset.valueKey]: Number(el.value) };
    }
    await pageCtx.run(el.dataset.cmd, value, { statusKey: el.dataset.statusKey });
  });
}

// ---------- shell ----------

function renderShell() {
  shell.innerHTML = `<aside class="side">
      <div class="brand-app" data-tauri-drag-region>
        <span class="logo">${icon('pulse')}</span>
        <span class="bt" id="brandText"></span>
      </div>
      <nav class="nav" id="nav" aria-label="${escAttr(t('app.name'))}"></nav>
      <div id="hwCard"></div>
    </aside>
    <div class="main">
      <header class="win-head" data-tauri-drag-region>
        <div class="win-title" data-tauri-drag-region>
          <h1 id="pageTitle"></h1>
          <p id="pageDesc"></p>
        </div>
        <div class="win-ctrls">
          <button type="button" class="win-btn" id="themeBtn"></button>
          <button type="button" class="win-btn" id="pinBtn"></button>
          <button type="button" class="win-btn" id="minBtn"></button>
          <button type="button" class="win-btn close" id="closeBtn"></button>
        </div>
      </header>
      <div class="pages" id="pagesWrap"><section class="page" id="pageRoot" tabindex="-1" aria-live="off"></section></div>
    </div>`;

  const themeBtn = document.getElementById('themeBtn');
  const pinBtn = document.getElementById('pinBtn');
  const minBtn = document.getElementById('minBtn');
  const closeBtn = document.getElementById('closeBtn');

  themeBtn.addEventListener('click', async () => {
    const next = resolveTheme() === 'dark' ? 'light' : 'dark';
    if (!pageCtx) return;
    const result = await pageCtx.run(CMD.SETTINGS_SET_THEME, next, {});
    if (result.outcome !== 'applied' && result.outcome !== 'busy' && result.outcome !== 'declined') {
      toast(result.response?.message || t('status.failed'), true);
    }
  });
  pinBtn.addEventListener('click', () => handleWindowAction(WINDOW_ACTIONS.TOGGLE_TOPMOST));
  minBtn.innerHTML = icon('minus');
  minBtn.setAttribute('aria-label', t('win.minimize'));
  minBtn.title = t('win.minimize');
  minBtn.addEventListener('click', () => handleWindowAction(WINDOW_ACTIONS.MINIMIZE));
  closeBtn.innerHTML = icon('close');
  closeBtn.setAttribute('aria-label', t('win.close'));
  closeBtn.title = t('win.close');
  closeBtn.addEventListener('click', () => handleWindowAction(WINDOW_ACTIONS.CLOSE));

  document.getElementById('nav').addEventListener('click', (e) => {
    const btn = e.target.closest('[data-page]');
    if (btn) navigate(btn.dataset.page);
  });

  renderSidebar();
}

function setupGlobalKeys() {
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    if (overlayRoot.querySelector('.dialog-backdrop')) return;
    if (currentPageObj?.escape && pageCtx) {
      if (currentPageObj.escape(pageCtx)) e.preventDefault();
    }
  });
  const mq = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;
  if (mq?.addEventListener) {
    mq.addEventListener('change', () => { if (themeMode === 'system') applyTheme('system', { animate: true }); });
  }
}

// ---------- init ----------

async function init() {
  try {
    boot = await api.bootstrap();
    version = boot?.version || '';
    const pageIds = (boot?.pages || []).filter((p) => p && p.enabled !== false).map((p) => p.id).filter((id) => PAGE_MAP.has(id));
    enabledPages = new Set(pageIds.length ? pageIds : PAGES.map((p) => p.id));

    const localeLang = api.languageFromLocale(boot?.locale || 'zh-CN');
    currentLang = localeLang;
    setLang(localeLang);
    document.documentElement.lang = htmlLang(localeLang);

    state = normalizeState(await api.getState());
    caps = { ...(boot?.capabilities || {}), ...(state.capabilities || {}) };
    if (state.settings?.language && state.settings.language !== currentLang) {
      currentLang = state.settings.language;
      setLang(currentLang);
      document.documentElement.lang = htmlLang(currentLang);
    }
    themeMode = state.settings?.theme || boot?.theme || 'dark';
    applyTheme(themeMode, { animate: false });

    renderShell();
    setupGenericHandlers();
    setupGlobalKeys();

    api.subscribe({
      onState: () => { refreshState(); },
      onSensors: (snap) => {
        if (snap && !api.isTauri) ingestState(snap, { sensorsOnly: true });
        else refreshState({ sensorsOnly: true });
      },
    });

    const first = PAGES.find((p) => enabledPages.has(p.id))?.id || 'overview';
    await navigate(first, { initial: true });
  } catch (error) {
    console.error(error);
    shell.innerHTML = `<div class="boot" role="alert"><span class="boot-logo">${icon('warning')}</span><span>${esc(t('app.fatal'))}</span></div>`;
  }
}

init();

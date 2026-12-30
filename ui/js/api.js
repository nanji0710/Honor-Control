// Single gateway between the UI and the Tauri backend.
// All backend commands are catalogued here; every page uses CMD.* constants.
// When window.__TAURI__ is absent (plain browser preview), a self-contained mock backend
// mutates an in-memory state and emits the same events, so the whole UI stays interactive.

const tauri = typeof window !== 'undefined' ? window.__TAURI__ : undefined;
const tauriInvoke = tauri?.core?.invoke;
const tauriListen = tauri?.event?.listen;
const GiB = 1024 ** 3;

export const isTauri = typeof tauriInvoke === 'function';

/** Typed command catalog. Every write goes through execute({ command, value, requestId }). */
export const CMD = Object.freeze({
  // Power & battery
  POWER_SET_PERFORMANCE_MODE: 'power.set_performance_mode',
  POWER_SET_BATTERY_MODE: 'power.set_battery_mode',
  POWER_SET_CHARGE_ONCE: 'power.set_charge_once',
  POWER_SET_GPU_MODE: 'power.set_gpu_mode',
  POWER_SET_FAN_NOISE: 'power.set_fan_noise',
  POWER_SET_FAN_LEVEL: 'power.set_fan_level',
  POWER_SET_CPU_LIMITS: 'power.set_cpu_limits',
  POWER_SET_GPU_OVERCLOCK: 'power.set_gpu_overclock',
  POWER_SET_WINDOWS_POWER_MODE: 'power.set_windows_power_mode',
  POWER_SET_POWER_AUTO_SWITCH: 'power.set_power_auto_switch',
  POWER_SET_ALERTS: 'power.set_alerts',
  POWER_SET_LID_OPEN_POWER_ON: 'power.set_lid_open_power_on',
  POWER_EXPORT_BATTERY_REPORT: 'power.export_battery_report',
  // Keyboard
  KEYBOARD_SET_BACKLIGHT: 'keyboard.set_backlight',
  KEYBOARD_SET_BACKLIGHT_TIMEOUT: 'keyboard.set_backlight_timeout',
  KEYBOARD_SET_BACKLIGHT_SCHEDULE: 'keyboard.set_backlight_schedule',
  KEYBOARD_SET_FN_LOCK: 'keyboard.set_fn_lock',
  KEYBOARD_SET_HOTKEY: 'keyboard.set_hotkey',
  KEYBOARD_SET_WIN_KEY_LOCK: 'keyboard.set_win_key_lock',
  KEYBOARD_SET_CTRL_WIN_TOGGLE: 'keyboard.set_ctrl_win_toggle',
  // Touchpad & touchscreen
  TOUCHPAD_SET_PRESSURE: 'touchpad.set_pressure',
  TOUCHPAD_SET_HAPTICS: 'touchpad.set_haptics',
  TOUCHPAD_SET_GESTURE: 'touchpad.set_gesture',
  TOUCHPAD_SET_TOUCHSCREEN: 'touchpad.set_touchscreen',
  // Display & eye care
  DISPLAY_SET_REFRESH_RATE: 'display.set_refresh_rate',
  DISPLAY_SET_REFRESH_RULES: 'display.set_refresh_rules',
  DISPLAY_SET_KEEP_AWAKE: 'display.set_keep_awake',
  DISPLAY_SET_EXTERNAL_BRIGHTNESS: 'display.set_external_brightness',
  DISPLAY_SET_EXTERNAL_SYNC: 'display.set_external_sync',
  DISPLAY_SET_COLOR_MODE: 'display.set_color_mode',
  DISPLAY_RESTORE_COLOR_PROFILE: 'display.restore_color_profile',
  EYECARE_SET_ENABLED: 'eyecare.set_enabled',
  EYECARE_SET_TEMPERATURE: 'eyecare.set_temperature',
  EYECARE_SET_PRESET: 'eyecare.set_preset',
  EYECARE_SET_NATURAL_LIGHT: 'eyecare.set_natural_light',
  EYECARE_SET_SCHEDULE: 'eyecare.set_schedule',
  EYECARE_SET_SCREEN_MODE: 'eyecare.set_screen_mode',
  // Audio
  AUDIO_SET_SPEAKER_PROFILE: 'audio.set_speaker_profile',
  AUDIO_SET_MIC_SCENE: 'audio.set_mic_scene',
  AUDIO_SET_CALL_NOISE: 'audio.set_call_noise',
  // HONOR services
  SERVICES_SET_HONOR: 'services.set_honor_services',
  SERVICES_SET_QIANXIN: 'services.set_qianxin',
  SERVICES_SET_HARDWARE_HOTKEYS: 'services.set_hardware_hotkeys',
  // Settings & utilities
  SETTINGS_SET_THEME: 'settings.set_theme',
  SETTINGS_SET_LANGUAGE: 'settings.set_language',
  SETTINGS_SET_WINDOWS_THEME: 'settings.set_windows_theme',
  SETTINGS_CHOOSE_WALLPAPER: 'settings.choose_wallpaper',
  SETTINGS_SET_WALLPAPER: 'settings.set_wallpaper',
  SETTINGS_SET_PLACEMENT: 'settings.set_placement',
  SETTINGS_SET_STARTUP: 'settings.set_startup',
  SETTINGS_SET_NOTIFICATIONS: 'settings.set_notifications',
  SETTINGS_REBIND_TASK: 'settings.rebind_privileged_task',
  SETTINGS_RUN_SELF_TEST: 'settings.run_self_test',
  SETTINGS_COPY_SELF_TEST: 'settings.copy_self_test_report',
  SETTINGS_OPEN_SELF_TEST: 'settings.open_self_test_report',
  SETTINGS_CHECK_UPDATE: 'settings.check_update',
  SETTINGS_INSTALL_UPDATE: 'settings.install_update',
  SETTINGS_OPEN_RELEASES: 'settings.open_releases',
  SETTINGS_CLEANUP_EXIT: 'settings.cleanup_and_exit',
  // Overview tiles
  TILES_SET: 'tiles.set',
  // Drivers
  DRIVERS_REFRESH: 'drivers.refresh',
  DRIVERS_CHECK_UPDATES: 'drivers.check_updates',
  DRIVERS_DOWNLOAD: 'drivers.download',
  DRIVERS_EXPORT: 'drivers.export',
  DRIVERS_IMPORT: 'drivers.import',
});

/** Human-readable catalogue documenting each command's payload shape. */
export const COMMAND_CATALOG = Object.freeze({
  [CMD.POWER_SET_PERFORMANCE_MODE]: { value: '"Smart" | "Performance" | "Hunter"' },
  [CMD.POWER_SET_BATTERY_MODE]: { value: '"Disabled" | "Home" | "Office" | "Travel"' },
  [CMD.POWER_SET_CHARGE_ONCE]: { value: 'boolean' },
  [CMD.POWER_SET_GPU_MODE]: { value: '"Integrated" | "Hybrid" | "Discrete"' },
  [CMD.POWER_SET_FAN_NOISE]: { value: '"Quiet" | "Standard" | "Noisy"' },
  [CMD.POWER_SET_FAN_LEVEL]: { value: 'number 0..4 (0 = auto)' },
  [CMD.POWER_SET_CPU_LIMITS]: { value: '{ pl1, pl2, tau, tcc }' },
  [CMD.POWER_SET_GPU_OVERCLOCK]: { value: '{ enabled, core, memory }' },
  [CMD.POWER_SET_WINDOWS_POWER_MODE]: { value: '"BestPowerEfficiency" | "Balanced" | "BestPerformance"' },
  [CMD.POWER_SET_POWER_AUTO_SWITCH]: { value: '{ enabled, batteryMode, acMode }' },
  [CMD.POWER_SET_ALERTS]: { value: '{ lowBattery, lowBatteryThreshold, lowCharger }' },
  [CMD.POWER_SET_LID_OPEN_POWER_ON]: { value: 'boolean' },
  [CMD.POWER_EXPORT_BATTERY_REPORT]: { value: 'null' },
  [CMD.KEYBOARD_SET_BACKLIGHT]: { value: '"Off" | "Low" | "High"' },
  [CMD.KEYBOARD_SET_BACKLIGHT_TIMEOUT]: { value: 'number (seconds)' },
  [CMD.KEYBOARD_SET_BACKLIGHT_SCHEDULE]: { value: '{ enabled, start, end, level }' },
  [CMD.KEYBOARD_SET_FN_LOCK]: { value: '"Multimedia" | "FunctionKeys"' },
  [CMD.KEYBOARD_SET_HOTKEY]: { value: '{ key, action }' },
  [CMD.KEYBOARD_SET_WIN_KEY_LOCK]: { value: '"Normal" | "BlockStandalone" | "BlockAll"' },
  [CMD.KEYBOARD_SET_CTRL_WIN_TOGGLE]: { value: 'boolean' },
  [CMD.TOUCHPAD_SET_PRESSURE]: { value: '"Low" | "High"' },
  [CMD.TOUCHPAD_SET_HAPTICS]: { value: '"Low" | "Medium" | "High"' },
  [CMD.TOUCHPAD_SET_GESTURE]: { value: '{ gesture, enabled }' },
  [CMD.TOUCHPAD_SET_TOUCHSCREEN]: { value: 'boolean' },
  [CMD.DISPLAY_SET_REFRESH_RATE]: { value: 'number (Hz)' },
  [CMD.DISPLAY_SET_REFRESH_RULES]: { value: '{ auto, batteryRate, acRate, skipFullscreen }' },
  [CMD.DISPLAY_SET_KEEP_AWAKE]: { value: '{ enabled, minutes, stopOnUnplug }' },
  [CMD.DISPLAY_SET_EXTERNAL_BRIGHTNESS]: { value: '{ id, brightness }' },
  [CMD.DISPLAY_SET_EXTERNAL_SYNC]: { value: 'boolean' },
  [CMD.DISPLAY_SET_COLOR_MODE]: { value: 'string (colour mode id)' },
  [CMD.DISPLAY_RESTORE_COLOR_PROFILE]: { value: 'null' },
  [CMD.EYECARE_SET_ENABLED]: { value: 'boolean' },
  [CMD.EYECARE_SET_TEMPERATURE]: { value: 'number 0..100' },
  [CMD.EYECARE_SET_PRESET]: { value: '"Cool" | "Standard" | "Warm"' },
  [CMD.EYECARE_SET_NATURAL_LIGHT]: { value: 'boolean' },
  [CMD.EYECARE_SET_SCHEDULE]: { value: '{ mode: "off"|"sun"|"custom", start, end }' },
  [CMD.EYECARE_SET_SCREEN_MODE]: { value: '"Off" | "Ebook" | "Comfort"' },
  [CMD.AUDIO_SET_SPEAKER_PROFILE]: { value: 'string (speaker profile id)' },
  [CMD.AUDIO_SET_MIC_SCENE]: { value: '"Single" | "Group" | "Ambient"' },
  [CMD.AUDIO_SET_CALL_NOISE]: { value: 'boolean' },
  [CMD.SERVICES_SET_HONOR]: { value: 'boolean (true = re-enable)' },
  [CMD.SERVICES_SET_QIANXIN]: { value: 'boolean (true = re-enable)' },
  [CMD.SERVICES_SET_HARDWARE_HOTKEYS]: { value: 'boolean' },
  [CMD.SETTINGS_SET_THEME]: { value: '"system" | "light" | "dark"' },
  [CMD.SETTINGS_SET_LANGUAGE]: { value: '"zh" | "en" | "ru"' },
  [CMD.SETTINGS_SET_WINDOWS_THEME]: { value: '"system" | "light" | "dark"' },
  [CMD.SETTINGS_CHOOSE_WALLPAPER]: { value: '{ dark: boolean }' },
  [CMD.SETTINGS_SET_WALLPAPER]: { value: '{ dark: boolean, clear: true }' },
  [CMD.SETTINGS_SET_PLACEMENT]: { value: '"center" | "left" | "floating"' },
  [CMD.SETTINGS_SET_STARTUP]: { value: 'boolean' },
  [CMD.SETTINGS_SET_NOTIFICATIONS]: { value: 'boolean' },
  [CMD.SETTINGS_REBIND_TASK]: { value: 'null' },
  [CMD.SETTINGS_RUN_SELF_TEST]: { value: 'null' },
  [CMD.SETTINGS_COPY_SELF_TEST]: { value: 'null' },
  [CMD.SETTINGS_OPEN_SELF_TEST]: { value: 'null' },
  [CMD.SETTINGS_CHECK_UPDATE]: { value: 'null' },
  [CMD.SETTINGS_INSTALL_UPDATE]: { value: 'null' },
  [CMD.SETTINGS_OPEN_RELEASES]: { value: 'null' },
  [CMD.SETTINGS_CLEANUP_EXIT]: { value: 'null' },
  [CMD.TILES_SET]: { value: 'string[] (max 8 tile ids)' },
  [CMD.DRIVERS_REFRESH]: { value: 'null' },
  [CMD.DRIVERS_CHECK_UPDATES]: { value: 'null' },
  [CMD.DRIVERS_DOWNLOAD]: { value: '{ id }' },
  [CMD.DRIVERS_EXPORT]: { value: 'null' },
  [CMD.DRIVERS_IMPORT]: { value: 'null' },
});

export const WINDOW_ACTIONS = Object.freeze({
  CLOSE: 'close',
  MINIMIZE: 'minimize',
  TOGGLE_TOPMOST: 'toggle_topmost',
  RESET_POSITION: 'reset_position',
  OPEN_LOG: 'open_log',
  OPEN_DRIVERS: 'open_drivers',
});

export const MOCK_CAPABILITIES = Object.freeze({
  chargeLimit: true, oneTimeCharge: true, batteryReport: true, lidOpenPowerOn: true,
  performanceModes: true, gpuMode: true, fanNoise: true, fanLevel: true, cpuLimits: true,
  gpuOverclock: true, windowsPowerMode: true, powerAlerts: true,
  backlight: true, backlightSchedule: true, fnLock: true, hotkeys: true, winKeyLock: true,
  touchpad: true, forcePad: false, touchscreen: true,
  refreshRate: true, keepAwake: true, externalBrightness: true, colorModes: true,
  eyeCare: true, naturalLight: true, eyeCareSchedule: true, screenModes: true,
  speaker: true, microphone: true, callNoise: true,
  honorServices: true, qianxin: true, hardwareHotkeys: true, drivers: true,
});

const clone = (value) => (value === undefined ? undefined : structuredClone(value));
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const round1 = (v) => Math.round(v * 10) / 10;
const nowTime = () => new Date().toLocaleTimeString('en-GB', { hour12: false });
let requestCounter = 0;
const nextRequestId = () => {
  requestCounter += 1;
  try { return crypto.randomUUID(); } catch { return `req-${Date.now()}-${requestCounter}`; }
};

const BATTERY_THRESHOLDS = {
  Disabled: { start: 0, end: 100 },
  Home: { start: 40, end: 70 },
  Office: { start: 70, end: 90 },
  Travel: { start: 95, end: 100 },
};

function createMockState() {
  return {
    revision: 1,
    device: {
      performanceMode: 'Smart',
      batteryMode: 'Office',
      chargeStart: 70,
      chargeEnd: 90,
      batteryPercent: 86,
      batteryCharging: true,
      batteryHealthPercent: 96,
      cycleCount: 42,
      oneTimeCharge: false,
      cpuTemp: 56,
      batteryTemp: 34,
      fan1Rpm: 2380,
      fan2Rpm: 2510,
      fan1TargetRpm: 2400,
      fan2TargetRpm: 2600,
      fnLock: 'Multimedia',
      lidOpenPowerOn: true,
      backlightLevel: 'High',
      backlightTimeoutSec: 60,
      backlightSchedule: { enabled: false, start: '19:00', end: '23:00', level: 'Low' },
      winKeyLock: 'Normal',
      ctrlWinToggle: true,
      hotkeys: { F7: 'MicMute', F8: 'Camera', F10: 'ControlPanel', F12: 'Screenshot', FnR: 'RefreshRate', Yoyo: 'ControlPanel' },
      fanNoiseMode: 'Standard',
      fanLevel: 0,
      gpuMode: 'Hybrid',
      gpuModePending: null,
      cpuLimits: { pl1: 55, pl2: 75, tau: 28, tcc: 92 },
      cpuLimitsDefault: { pl1: 55, pl2: 75, tau: 28, tcc: 92 },
      gpuOverclock: { enabled: false, core: 150, memory: 300 },
      windowsPowerMode: 'Balanced',
      powerAutoSwitch: true,
      powerAcMode: 'BestPerformance',
      powerBatteryMode: 'BestPowerEfficiency',
      alerts: { lowBattery: true, lowBatteryThreshold: 20, lowCharger: true },
      touchpad: {
        generation: 'new',
        pressure: 'High',
        haptics: 'Medium',
        gestures: { brightness: true, volume: true, controlCenter: false, windowCorners: true },
      },
      touchscreen: true,
    },
    system: {
      cpuLoadPercent: 19,
      memoryUsedBytes: 13.0 * GiB,
      memoryTotalBytes: 32 * GiB,
      gpuMemoryUsedBytes: 1.8 * GiB,
      gpuMemoryTotalBytes: 8 * GiB,
      gpuTemperatureC: 44,
      gpuUtilizationPercent: 1,
      gpuPowerWatts: 15.0,
      networkDownBytesPerSecond: 24 * 1024,
      networkUpBytesPerSecond: 18 * 1024,
      batteryPowerWatts: 42.0,
      cpuPackageWatts: 28.4,
    },
    display: {
      currentRate: 180,
      width: 3120,
      height: 2080,
      bitDepth: 10,
      supportedRates: [60, 120, 180],
      refreshAuto: true,
      batteryRate: 60,
      acRate: 180,
      skipFullscreen: true,
      keepAwake: { enabled: true, minutes: 30, stopOnUnplug: true },
      externalMonitors: [
        { id: 'dp-1', name: 'HONOR 27" 4K', resolution: '3840 × 2160', rate: 60, connection: 'HDMI 1', brightness: 72 },
      ],
      externalSync: false,
      colorModesAvailable: ['native', 'srgb', 'p3', 'cinema_d65', 'cinema_dci', 'graphic_design', 'hdtv', 'sdtv', 'sdtv_9300', 'sdtv_pal', 'photo_print', 'game_pro', 'magic_p3', 'magic_vivid'],
      colorMode: 'srgb',
      colorProfileMissing: false,
      hdrEnabled: false,
      eyeCare: { enabled: true, temperature: 45, preset: 'Standard', naturalLight: true, schedule: { mode: 'custom', start: '20:00', end: '07:00' } },
      screenMode: 'Off',
    },
    audio: {
      speakerProfiles: ['dynamic', 'standard', 'movie', 'music', 'game', 'call'],
      speakerProfile: 'standard',
      micScene: 'Single',
      callNoise: false,
    },
    services: {
      honor: { installed: true, running: 3, total: 3, disabled: false },
      qianxin: { installed: true, enabled: true },
      hotkeysEnabled: true,
      lastOperation: null,
    },
    settings: {
      theme: 'dark',
      language: 'zh',
      windowsTheme: 'dark',
      wallpapers: { light: null, dark: null },
      placement: 'center',
      topmost: false,
      startup: true,
      notifications: true,
      updates: { status: 'idle', latestVersion: null },
      selfTest: null,
      privileged: { taskReady: true, taskVersion: 2, boundPath: true, lastWrite: null },
    },
    tiles: ['battery', 'performance', 'refresh_rate', 'eye_care', 'backlight', 'windows_theme'],
    drivers: {
      model: 'HONOR MagicBook Pro 14 2026 (ZQC-P)',
      serial: 'SN-8F2K9Q4M7X1C',
      biosVersion: '1.12',
      checkedAt: null,
      progress: null,
      transferKind: null,
      lastResult: null,
      entries: [
        { id: 'bios-1', type: 'bios', category: 'BIOS', deviceKey: 'drivers.dev.bios', device: 'BIOS 固件', date: '2026-11-18', current: '1.12', latest: '1.14', status: 'update', downloaded: false },
        { id: 'gpu-1', type: 'driver', category: 'Graphics', deviceKey: 'drivers.dev.gpu', device: 'Intel / NVIDIA 显卡驱动', date: '2026-10-02', current: '32.0.15.6109', latest: '32.0.15.6200', status: 'update', downloaded: false },
        { id: 'audio-1', type: 'driver', category: 'Audio', deviceKey: 'drivers.dev.audio', device: 'Realtek 高清晰音频驱动', date: '2026-09-20', current: '6.0.9.12', latest: '6.0.9.12', status: 'updated', downloaded: false },
        { id: 'net-1', type: 'driver', category: 'Networking', deviceKey: 'drivers.dev.net', device: 'Intel Wi-Fi 7 无线网卡', date: '2026-08-11', current: '', latest: '23.80.2.4', status: 'unknown', downloaded: false },
        { id: 'chip-1', type: 'driver', category: 'Chipset', deviceKey: 'drivers.dev.chipset', device: 'Intel 芯片组设备软件', date: '2026-07-30', current: '10.1.19.5', latest: '10.1.19.5', status: 'updated', downloaded: false },
        { id: 'fp-1', type: 'driver', category: 'Fingerprint', deviceKey: 'drivers.dev.fp', device: '指纹识别驱动', date: '2026-06-15', current: '3.4.1', latest: '3.4.3', status: 'update', downloaded: false },
      ],
    },
    capabilities: clone(MOCK_CAPABILITIES),
  };
}

let mockState = createMockState();
const mockListeners = new Set();
let sensorsTimer = null;

function emitState() {
  const snap = clone(mockState);
  for (const listener of mockListeners) {
    try { listener.onState?.(snap); } catch (error) { console.error(error); }
  }
}

function jitterSensors() {
  const s = mockState;
  const sys = s.system;
  const d = s.device;
  const j = (v, amp, min, max) => Math.min(max, Math.max(min, v + (Math.random() * 2 - 1) * amp));
  sys.cpuLoadPercent = Math.round(j(sys.cpuLoadPercent, 5, 3, 96));
  sys.cpuPackageWatts = round1(j(sys.cpuPackageWatts, 2.2, 8, 95));
  sys.memoryUsedBytes = j(sys.memoryUsedBytes, GiB * 0.06, GiB * 6, GiB * 28);
  sys.gpuTemperatureC = Math.round(j(sys.gpuTemperatureC, 1.2, 35, 86));
  sys.gpuUtilizationPercent = Math.round(j(sys.gpuUtilizationPercent, 3, 0, 100));
  sys.gpuPowerWatts = round1(j(sys.gpuPowerWatts, 1.2, 2, 80));
  sys.networkDownBytesPerSecond = Math.max(0, Math.round(j(sys.networkDownBytesPerSecond / 1024, 10, 2, 320))) * 1024;
  sys.networkUpBytesPerSecond = Math.max(0, Math.round(j(sys.networkUpBytesPerSecond / 1024, 7, 1, 220))) * 1024;
  sys.batteryPowerWatts = round1(j(sys.batteryPowerWatts, 0.8, 5, 95));
  d.cpuTemp = Math.round(j(d.cpuTemp, 0.9, 35, 96));
  d.batteryTemp = Math.round(j(d.batteryTemp, 0.4, 26, 46));
  d.fan1Rpm = Math.round(j(d.fan1Rpm, 70, 1500, 5200));
  d.fan2Rpm = Math.round(j(d.fan2Rpm, 80, 1500, 5200));
}

function localeToLanguage(locale) {
  const lower = String(locale || '').toLowerCase();
  if (lower.startsWith('ru')) return 'ru';
  if (lower.startsWith('zh')) return 'zh';
  return 'en';
}

function languageToLocale(lang) {
  if (lang === 'ru') return 'ru-RU';
  if (lang === 'en') return 'en-US';
  return 'zh-CN';
}

function mockBootstrap() {
  return {
    version: '3.3.0',
    locale: languageToLocale(mockState.settings.language),
    theme: mockState.settings.theme,
    placement: mockState.settings.placement,
    topmost: mockState.settings.topmost,
    capabilities: clone(mockState.capabilities),
    pages: [
      { id: 'overview', title: 'Overview', enabled: true },
      { id: 'power', title: 'Battery & performance', enabled: true },
      { id: 'keyboard', title: 'Keyboard & touch', enabled: true },
      { id: 'display', title: 'Display & eye care', enabled: true },
      { id: 'audio', title: 'Audio', enabled: true },
      { id: 'services', title: 'HONOR services', enabled: true },
      { id: 'settings', title: 'Settings', enabled: true },
      { id: 'drivers', title: 'Drivers & BIOS', enabled: true },
    ],
  };
}

function mockCommit(message) {
  mockState.revision += 1;
  emitState();
  return { outcome: 'applied', revision: mockState.revision, ...(message ? { message } : {}) };
}

async function mockDriverTransfer(kind) {
  const d = mockState.drivers;
  d.progress = 0;
  d.transferKind = kind;
  d.lastResult = null;
  mockState.revision += 1;
  emitState();
  for (let p = 15; p <= 100; p += 15) {
    await delay(150);
    d.progress = Math.min(100, p);
    mockState.revision += 1;
    emitState();
  }
  await delay(200);
  d.progress = null;
  d.transferKind = null;
  d.lastResult = { kind: 'ok', textKey: kind === 'export' ? 'drivers.result.exported' : 'drivers.result.imported' };
  return mockCommit();
}

async function mockExecute(command, value) {
  if (!(command in COMMAND_CATALOG)) return { outcome: 'failed', message: `Unknown command: ${command}` };
  await delay(110 + Math.random() * 90);
  const s = mockState;
  const d = s.device;

  if (command === CMD.DRIVERS_EXPORT || command === CMD.DRIVERS_IMPORT) {
    return mockDriverTransfer(command === CMD.DRIVERS_EXPORT ? 'export' : 'import');
  }
  if (command === CMD.SETTINGS_CHECK_UPDATE) {
    await delay(550);
    s.settings.updates = { status: 'available', latestVersion: '3.4.0' };
    return mockCommit();
  }
  if (command === CMD.SETTINGS_INSTALL_UPDATE) {
    await delay(650);
    s.settings.updates = { status: 'latest', latestVersion: '3.4.0' };
    return mockCommit();
  }
  if (command === CMD.SETTINGS_RUN_SELF_TEST) {
    await delay(700);
    s.settings.selfTest = {
      supported: 18,
      unsupported: 3,
      attention: 1,
      reportPath: '%LOCALAPPDATA%\\HonorMagicBookHelper\\self-test.txt',
      time: nowTime(),
    };
    return mockCommit();
  }
  if (command === CMD.DRIVERS_CHECK_UPDATES) {
    await delay(600);
    s.drivers.checkedAt = nowTime();
    return mockCommit();
  }

  switch (command) {
    // ---- power ----
    case CMD.POWER_SET_PERFORMANCE_MODE: d.performanceMode = value; break;
    case CMD.POWER_SET_BATTERY_MODE: {
      const t = BATTERY_THRESHOLDS[value];
      if (!t) return { outcome: 'failed', message: `Invalid battery mode: ${value}` };
      d.batteryMode = value;
      d.chargeStart = t.start;
      d.chargeEnd = t.end;
      d.oneTimeCharge = false;
      break;
    }
    case CMD.POWER_SET_CHARGE_ONCE: {
      d.oneTimeCharge = !!value;
      if (d.oneTimeCharge) { d.chargeStart = 0; d.chargeEnd = 100; }
      else {
        const t = BATTERY_THRESHOLDS[d.batteryMode] || BATTERY_THRESHOLDS.Disabled;
        d.chargeStart = t.start; d.chargeEnd = t.end;
      }
      break;
    }
    case CMD.POWER_SET_GPU_MODE: d.gpuModePending = value; break;
    case CMD.POWER_SET_FAN_NOISE: d.fanNoiseMode = value; break;
    case CMD.POWER_SET_FAN_LEVEL: d.fanLevel = Number(value); break;
    case CMD.POWER_SET_CPU_LIMITS: d.cpuLimits = { ...d.cpuLimits, ...value }; break;
    case CMD.POWER_SET_GPU_OVERCLOCK: d.gpuOverclock = { ...d.gpuOverclock, ...value }; break;
    case CMD.POWER_SET_WINDOWS_POWER_MODE: d.windowsPowerMode = value; break;
    case CMD.POWER_SET_POWER_AUTO_SWITCH: {
      if (typeof value === 'boolean') d.powerAutoSwitch = value;
      else {
        if ('enabled' in value) d.powerAutoSwitch = !!value.enabled;
        if ('batteryMode' in value) d.powerBatteryMode = value.batteryMode;
        if ('acMode' in value) d.powerAcMode = value.acMode;
      }
      break;
    }
    case CMD.POWER_SET_ALERTS: d.alerts = { ...d.alerts, ...value }; break;
    case CMD.POWER_SET_LID_OPEN_POWER_ON: d.lidOpenPowerOn = !!value; break;
    case CMD.POWER_EXPORT_BATTERY_REPORT: return mockCommit('battery-report.html');

    // ---- keyboard ----
    case CMD.KEYBOARD_SET_BACKLIGHT: d.backlightLevel = value; break;
    case CMD.KEYBOARD_SET_BACKLIGHT_TIMEOUT: d.backlightTimeoutSec = Number(value); break;
    case CMD.KEYBOARD_SET_BACKLIGHT_SCHEDULE: d.backlightSchedule = { ...d.backlightSchedule, ...value }; break;
    case CMD.KEYBOARD_SET_FN_LOCK: d.fnLock = value; break;
    case CMD.KEYBOARD_SET_HOTKEY:
      if (!value || !(value.key in d.hotkeys)) return { outcome: 'failed', message: `Unknown hotkey: ${value?.key}` };
      d.hotkeys[value.key] = value.action;
      break;
    case CMD.KEYBOARD_SET_WIN_KEY_LOCK: d.winKeyLock = value; break;
    case CMD.KEYBOARD_SET_CTRL_WIN_TOGGLE: d.ctrlWinToggle = !!value; break;

    // ---- touchpad ----
    case CMD.TOUCHPAD_SET_PRESSURE: d.touchpad.pressure = value; break;
    case CMD.TOUCHPAD_SET_HAPTICS: d.touchpad.haptics = value; break;
    case CMD.TOUCHPAD_SET_GESTURE:
      if (!value || !(value.gesture in d.touchpad.gestures)) return { outcome: 'failed', message: 'Unknown gesture' };
      d.touchpad.gestures[value.gesture] = !!value.enabled;
      break;
    case CMD.TOUCHPAD_SET_TOUCHSCREEN: d.touchscreen = !!value; break;

    // ---- display & eye care ----
    case CMD.DISPLAY_SET_REFRESH_RATE:
      if (!s.display.supportedRates.includes(Number(value))) return { outcome: 'failed', message: `Unsupported refresh rate: ${value}` };
      s.display.currentRate = Number(value);
      break;
    case CMD.DISPLAY_SET_REFRESH_RULES: {
      const v = value || {};
      if ('auto' in v) s.display.refreshAuto = !!v.auto;
      if ('batteryRate' in v) s.display.batteryRate = Number(v.batteryRate);
      if ('acRate' in v) s.display.acRate = Number(v.acRate);
      if ('skipFullscreen' in v) s.display.skipFullscreen = !!v.skipFullscreen;
      break;
    }
    case CMD.DISPLAY_SET_KEEP_AWAKE: s.display.keepAwake = { ...s.display.keepAwake, ...value }; break;
    case CMD.DISPLAY_SET_EXTERNAL_BRIGHTNESS: {
      const mon = s.display.externalMonitors.find((m) => m.id === value?.id);
      if (!mon) return { outcome: 'failed', message: 'Monitor not found' };
      mon.brightness = Math.max(0, Math.min(100, Number(value.brightness)));
      break;
    }
    case CMD.DISPLAY_SET_EXTERNAL_SYNC: s.display.externalSync = !!value; break;
    case CMD.DISPLAY_SET_COLOR_MODE:
      if (!s.display.colorModesAvailable.includes(value)) return { outcome: 'failed', message: 'Colour mode unavailable' };
      s.display.colorMode = value;
      break;
    case CMD.DISPLAY_RESTORE_COLOR_PROFILE: s.display.colorProfileMissing = false; break;
    case CMD.EYECARE_SET_ENABLED: s.display.eyeCare.enabled = !!value; break;
    case CMD.EYECARE_SET_TEMPERATURE: {
      const temp = Math.max(0, Math.min(100, Number(value)));
      s.display.eyeCare.temperature = temp;
      s.display.eyeCare.preset = temp <= 40 ? 'Cool' : temp <= 60 ? 'Standard' : 'Warm';
      break;
    }
    case CMD.EYECARE_SET_PRESET: {
      const temps = { Cool: 30, Standard: 50, Warm: 75 };
      if (!(value in temps)) return { outcome: 'failed', message: 'Unknown preset' };
      s.display.eyeCare.preset = value;
      s.display.eyeCare.temperature = temps[value];
      break;
    }
    case CMD.EYECARE_SET_NATURAL_LIGHT: s.display.eyeCare.naturalLight = !!value; break;
    case CMD.EYECARE_SET_SCHEDULE: s.display.eyeCare.schedule = { ...s.display.eyeCare.schedule, ...value }; break;
    case CMD.EYECARE_SET_SCREEN_MODE: s.display.screenMode = value; break;

    // ---- audio ----
    case CMD.AUDIO_SET_SPEAKER_PROFILE:
      if (!s.audio.speakerProfiles.includes(value)) return { outcome: 'failed', message: 'Unknown speaker profile' };
      s.audio.speakerProfile = value;
      break;
    case CMD.AUDIO_SET_MIC_SCENE: s.audio.micScene = value; break;
    case CMD.AUDIO_SET_CALL_NOISE: s.audio.callNoise = !!value; break;

    // ---- services ----
    case CMD.SERVICES_SET_HONOR: {
      const enabled = !!value;
      s.services.honor.disabled = !enabled;
      s.services.honor.running = enabled ? s.services.honor.total : 0;
      s.services.lastOperation = {
        time: nowTime(), target: 'honor',
        textKey: enabled ? 'services.last.honorEnabled' : 'services.last.honorDisabled', outcome: 'applied',
      };
      break;
    }
    case CMD.SERVICES_SET_QIANXIN: {
      const enabled = !!value;
      s.services.qianxin.enabled = enabled;
      s.services.lastOperation = {
        time: nowTime(), target: 'qianxin',
        textKey: enabled ? 'services.last.qianxinEnabled' : 'services.last.qianxinDisabled', outcome: 'applied',
      };
      break;
    }
    case CMD.SERVICES_SET_HARDWARE_HOTKEYS: s.services.hotkeysEnabled = !!value; break;

    // ---- settings ----
    case CMD.SETTINGS_SET_THEME: s.settings.theme = value; break;
    case CMD.SETTINGS_SET_LANGUAGE: s.settings.language = value; break;
    case CMD.SETTINGS_SET_WINDOWS_THEME: s.settings.windowsTheme = value; break;
    case CMD.SETTINGS_CHOOSE_WALLPAPER:
      s.settings.wallpapers[value?.dark ? 'dark' : 'light'] = 'C:\\Users\\Public\\Pictures\\wallpaper.jpg';
      break;
    case CMD.SETTINGS_SET_WALLPAPER:
      if (value?.clear) s.settings.wallpapers[value?.dark ? 'dark' : 'light'] = null;
      break;
    case CMD.SETTINGS_SET_PLACEMENT: s.settings.placement = value; break;
    case CMD.SETTINGS_SET_STARTUP: s.settings.startup = !!value; break;
    case CMD.SETTINGS_SET_NOTIFICATIONS: s.settings.notifications = !!value; break;
    case CMD.SETTINGS_REBIND_TASK:
      s.settings.privileged = { ...s.settings.privileged, taskReady: true, boundPath: true, taskVersion: 2 };
      break;
    case CMD.SETTINGS_COPY_SELF_TEST:
    case CMD.SETTINGS_OPEN_SELF_TEST:
    case CMD.SETTINGS_OPEN_RELEASES:
    case CMD.SETTINGS_CLEANUP_EXIT: break;

    // ---- overview tiles ----
    case CMD.TILES_SET: {
      const list = Array.isArray(value) ? value : value?.tiles;
      if (!Array.isArray(list)) return { outcome: 'failed', message: 'tiles.set expects an array' };
      s.tiles = list.slice(0, 8);
      break;
    }

    // ---- drivers ----
    case CMD.DRIVERS_REFRESH: s.drivers.checkedAt = nowTime(); break;
    case CMD.DRIVERS_DOWNLOAD: {
      const entry = s.drivers.entries.find((e) => e.id === value?.id);
      if (!entry) return { outcome: 'failed', message: 'Unknown download' };
      entry.downloaded = true;
      break;
    }
    default:
      return { outcome: 'failed', message: `Unhandled command: ${command}` };
  }
  return mockCommit();
}

// ---------- public API ----------

export async function bootstrap() {
  if (isTauri) return tauriInvoke('bootstrap');
  await delay(60);
  return mockBootstrap();
}

export async function getState() {
  if (isTauri) return tauriInvoke('get_state');
  return clone(mockState);
}

export async function execute(command, value = null) {
  if (!(command in COMMAND_CATALOG)) {
    return { outcome: 'failed', message: `Unknown command: ${command}` };
  }
  if (isTauri) {
    try {
      const result = await tauriInvoke('execute', { command, value, requestId: nextRequestId() });
      return result && typeof result.outcome === 'string' ? result : { outcome: 'failed', message: 'Invalid backend response' };
    } catch (error) {
      return { outcome: 'failed', message: String(error?.message || error) };
    }
  }
  try {
    return await mockExecute(command, value);
  } catch (error) {
    return { outcome: 'failed', message: String(error?.message || error) };
  }
}

export async function windowAction(action) {
  if (!Object.values(WINDOW_ACTIONS).includes(action)) return { ok: false, error: `Unknown window action: ${action}` };
  if (isTauri) {
    try {
      const result = await tauriInvoke('window_action', { action });
      return result && typeof result === 'object' ? result : { ok: true };
    } catch (error) {
      return { ok: false, error: String(error?.message || error) };
    }
  }
  if (action === WINDOW_ACTIONS.TOGGLE_TOPMOST) {
    mockState.settings.topmost = !mockState.settings.topmost;
    emitState();
    return { ok: true, topmost: mockState.settings.topmost };
  }
  if (action === WINDOW_ACTIONS.OPEN_DRIVERS) return { ok: true, navigate: 'drivers' };
  return { ok: true };
}

export async function getPage(pageId) {
  if (isTauri) {
    try { return await tauriInvoke('get_page', { pageId }); } catch { return null; }
  }
  if (pageId === 'drivers') return clone(mockState.drivers);
  return null;
}

/** Subscribe to backend state/sensor events. Returns an unsubscribe function. */
export function subscribe({ onState, onSensors }) {
  if (isTauri) {
    const unlisteners = [];
    if (typeof tauriListen === 'function') {
      tauriListen('state-changed', () => onState?.()).then((fn) => unlisteners.push(fn)).catch(() => {});
      tauriListen('sensors-changed', () => onSensors?.()).then((fn) => unlisteners.push(fn)).catch(() => {});
    }
    return () => { for (const fn of unlisteners) { try { fn(); } catch { /* ignore */ } } };
  }
  const listener = { onState, onSensors };
  mockListeners.add(listener);
  if (!sensorsTimer) {
    sensorsTimer = setInterval(() => {
      if (mockListeners.size === 0) return;
      jitterSensors();
      const snap = clone(mockState);
      for (const l of mockListeners) {
        try { l.onSensors?.(snap); } catch (error) { console.error(error); }
      }
    }, 1000);
  }
  return () => mockListeners.delete(listener);
}

export function languageFromLocale(locale) {
  return localeToLanguage(locale);
}

export function localeFromLanguage(lang) {
  return languageToLocale(lang);
}

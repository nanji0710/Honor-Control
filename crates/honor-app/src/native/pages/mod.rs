//! Page layouts for the native panel. Each page turns `backend::state_json()`
//! into draw commands and hit regions; no page performs I/O or starts work.

use std::collections::HashMap;

use serde_json::Value;

use crate::native::gfx::{Cmd, Gfx, Rect};
use crate::native::i18n::{tr, Lang};
use crate::native::theme::Theme;
use crate::native::widgets::{
    Action, Builder, ConfirmSpec, Hit, SegOption, StatusMap,
};

pub mod audio;
pub mod display;
pub mod drivers;
pub mod keyboard;
pub mod overview;
pub mod power;
pub mod services;
pub mod settings;

pub mod cmd {
    pub const POWER_SET_PERFORMANCE_MODE: &str = "power.set_performance_mode";
    pub const POWER_SET_BATTERY_MODE: &str = "power.set_battery_mode";
    pub const POWER_SET_CHARGE_ONCE: &str = "power.set_charge_once";
    pub const POWER_SET_GPU_MODE: &str = "power.set_gpu_mode";
    pub const POWER_SET_FAN_NOISE: &str = "power.set_fan_noise";
    pub const POWER_SET_FAN_LEVEL: &str = "power.set_fan_level";
    pub const POWER_SET_CPU_LIMITS: &str = "power.set_cpu_limits";
    pub const POWER_SET_GPU_OVERCLOCK: &str = "power.set_gpu_overclock";
    pub const POWER_SET_WINDOWS_POWER_MODE: &str = "power.set_windows_power_mode";
    pub const POWER_SET_POWER_AUTO_SWITCH: &str = "power.set_power_auto_switch";
    pub const POWER_SET_ALERTS: &str = "power.set_alerts";
    pub const POWER_SET_LID_OPEN_POWER_ON: &str = "power.set_lid_open_power_on";
    pub const POWER_EXPORT_BATTERY_REPORT: &str = "power.export_battery_report";
    pub const KEYBOARD_SET_BACKLIGHT: &str = "keyboard.set_backlight";
    pub const KEYBOARD_SET_BACKLIGHT_TIMEOUT: &str = "keyboard.set_backlight_timeout";
    pub const KEYBOARD_SET_BACKLIGHT_SCHEDULE: &str = "keyboard.set_backlight_schedule";
    pub const KEYBOARD_SET_FN_LOCK: &str = "keyboard.set_fn_lock";
    pub const KEYBOARD_SET_HOTKEY: &str = "keyboard.set_hotkey";
    pub const KEYBOARD_SET_WIN_KEY_LOCK: &str = "keyboard.set_win_key_lock";
    pub const KEYBOARD_SET_CTRL_WIN_TOGGLE: &str = "keyboard.set_ctrl_win_toggle";
    pub const TOUCHPAD_SET_PRESSURE: &str = "touchpad.set_pressure";
    pub const TOUCHPAD_SET_HAPTICS: &str = "touchpad.set_haptics";
    pub const TOUCHPAD_SET_GESTURE: &str = "touchpad.set_gesture";
    pub const TOUCHPAD_SET_TOUCHSCREEN: &str = "touchpad.set_touchscreen";
    pub const DISPLAY_SET_REFRESH_RATE: &str = "display.set_refresh_rate";
    pub const DISPLAY_SET_REFRESH_RULES: &str = "display.set_refresh_rules";
    pub const DISPLAY_SET_KEEP_AWAKE: &str = "display.set_keep_awake";
    pub const DISPLAY_SET_EXTERNAL_BRIGHTNESS: &str = "display.set_external_brightness";
    pub const DISPLAY_SET_EXTERNAL_SYNC: &str = "display.set_external_sync";
    pub const DISPLAY_SET_COLOR_MODE: &str = "display.set_color_mode";
    pub const DISPLAY_RESTORE_COLOR_PROFILE: &str = "display.restore_color_profile";
    pub const EYECARE_SET_ENABLED: &str = "eyecare.set_enabled";
    pub const EYECARE_SET_TEMPERATURE: &str = "eyecare.set_temperature";
    pub const EYECARE_SET_PRESET: &str = "eyecare.set_preset";
    pub const EYECARE_SET_NATURAL_LIGHT: &str = "eyecare.set_natural_light";
    pub const EYECARE_SET_SCHEDULE: &str = "eyecare.set_schedule";
    pub const EYECARE_SET_SCREEN_MODE: &str = "eyecare.set_screen_mode";
    pub const AUDIO_SET_SPEAKER_PROFILE: &str = "audio.set_speaker_profile";
    pub const AUDIO_SET_MIC_SCENE: &str = "audio.set_mic_scene";
    pub const AUDIO_SET_CALL_NOISE: &str = "audio.set_call_noise";
    pub const SERVICES_SET_HONOR: &str = "services.set_honor_services";
    pub const SERVICES_SET_QIANXIN: &str = "services.set_qianxin";
    pub const SERVICES_SET_HARDWARE_HOTKEYS: &str = "services.set_hardware_hotkeys";
    pub const SETTINGS_SET_THEME: &str = "settings.set_theme";
    pub const SETTINGS_SET_LANGUAGE: &str = "settings.set_language";
    pub const SETTINGS_SET_WINDOWS_THEME: &str = "settings.set_windows_theme";
    pub const SETTINGS_CHOOSE_WALLPAPER: &str = "settings.choose_wallpaper";
    pub const SETTINGS_SET_WALLPAPER: &str = "settings.set_wallpaper";
    pub const SETTINGS_SET_PLACEMENT: &str = "settings.set_placement";
    pub const SETTINGS_SET_STARTUP: &str = "settings.set_startup";
    pub const SETTINGS_SET_NOTIFICATIONS: &str = "settings.set_notifications";
    pub const SETTINGS_REBIND_TASK: &str = "settings.rebind_privileged_task";
    pub const SETTINGS_RUN_SELF_TEST: &str = "settings.run_self_test";
    pub const SETTINGS_COPY_SELF_TEST: &str = "settings.copy_self_test_report";
    pub const SETTINGS_OPEN_SELF_TEST: &str = "settings.open_self_test_report";
    pub const SETTINGS_CHECK_UPDATE: &str = "settings.check_update";
    pub const SETTINGS_INSTALL_UPDATE: &str = "settings.install_update";
    pub const SETTINGS_OPEN_RELEASES: &str = "settings.open_releases";
    pub const SETTINGS_CLEANUP_EXIT: &str = "settings.cleanup_and_exit";
    pub const DRIVERS_REFRESH: &str = "drivers.refresh";
    pub const DRIVERS_CHECK_UPDATES: &str = "drivers.check_updates";
    pub const DRIVERS_DOWNLOAD: &str = "drivers.download";
    pub const DRIVERS_EXPORT: &str = "drivers.export";
    pub const DRIVERS_EXPORT_FOLDER: &str = "drivers.export_folder";
    pub const DRIVERS_IMPORT: &str = "drivers.import";
    pub const DRIVERS_IMPORT_FOLDER: &str = "drivers.import_folder";
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuDraft {
    pub pl1: f32,
    pub pl2: f32,
    pub tau: f32,
    pub tcc: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OcDraft {
    pub enabled: bool,
    pub core: f32,
    pub memory: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Drafts {
    pub cpu: Option<CpuDraft>,
    pub oc: Option<OcDraft>,
    pub eye_temp: Option<f32>,
    pub ext_brightness: HashMap<usize, f32>,
    pub tiles_edit: bool,
}

pub fn value_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    Some(current)
}

pub fn sstr(value: &Value, path: &[&str]) -> String {
    value_at(value, path)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn sstr_or(value: &Value, path: &[&str], fallback: &str) -> String {
    let text = sstr(value, path);
    if text.is_empty() {
        fallback.to_string()
    } else {
        text
    }
}

pub fn sbool(value: &Value, path: &[&str]) -> bool {
    value_at(value, path).and_then(Value::as_bool).unwrap_or(false)
}

pub fn sf64(value: &Value, path: &[&str]) -> f64 {
    value_at(value, path)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .unwrap_or(0.0)
}

pub fn si64(value: &Value, path: &[&str]) -> i64 {
    value_at(value, path)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|n| n as i64)))
        .unwrap_or(0)
}

pub fn caps(state: &Value, key: &str) -> bool {
    state
        .get("capabilities")
        .and_then(|v| v.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn caps_list(state: &Value, key: &str) -> Vec<String> {
    state
        .get("capabilities")
        .and_then(|v| v.get(key))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn confirm(lang: Lang, title_key: &str, body_key: &str, ok_key: &str, danger: bool) -> ConfirmSpec {
    ConfirmSpec {
        title: tr(lang, title_key),
        body: tr(lang, body_key),
        ok: tr(lang, ok_key),
        danger,
    }
}

pub fn cmd_action(cmd: &'static str, value: Value, status: &'static str) -> Action {
    Action::Cmd {
        cmd,
        value,
        status,
        confirm: None,
    }
}

pub fn cmd_confirm(
    cmd: &'static str,
    value: Value,
    status: &'static str,
    confirm: ConfirmSpec,
) -> Action {
    Action::Cmd {
        cmd,
        value,
        status,
        confirm: Some(confirm),
    }
}

pub fn seg(label: &str, selected: bool, action: Option<Action>) -> SegOption {
    SegOption {
        label: label.to_string(),
        selected,
        action,
    }
}

pub fn format_gb(bytes: f64) -> String {
    format!("{:.1}", bytes / 1024.0 / 1024.0 / 1024.0)
}

pub fn format_rate(bytes_per_second: f64) -> String {
    let v = bytes_per_second.max(0.0);
    if v >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", v / 1024.0 / 1024.0)
    } else if v >= 1024.0 {
        format!("{:.0} KB/s", v / 1024.0)
    } else {
        format!("{:.0} B/s", v)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn region<F>(
    gfx: &mut Gfx,
    theme: &Theme,
    lang: Lang,
    page: &'static str,
    statuses: &StatusMap,
    x: f32,
    top: f32,
    width: f32,
    mouse: (f32, f32),
    f: F,
) -> (Vec<Cmd>, Vec<Hit>, f32)
where
    F: FnOnce(&mut Builder<'_>),
{
    let mut builder = Builder::new(gfx, theme, lang, page, statuses, x, width, top, mouse);
    f(&mut builder);
    builder.finish()
}

#[allow(clippy::too_many_arguments)]
pub fn build_page(
    gfx: &mut Gfx,
    theme: &Theme,
    lang: Lang,
    page: &'static str,
    state: &Value,
    statuses: &StatusMap,
    drafts: &Drafts,
    content: Rect,
    scroll: f32,
    mouse: (f32, f32),
) -> (Vec<Cmd>, Vec<Hit>, f32) {
    let left = content.x + 24.0;
    let width = (content.w - 48.0).max(300.0);
    let top = content.y + 12.0 - scroll;
    match page {
        "overview" => overview::build(gfx, theme, lang, state, statuses, drafts, left, top, width, mouse),
        "power" => power::build(gfx, theme, lang, state, statuses, drafts, left, top, width, mouse),
        "keyboard" => keyboard::build(gfx, theme, lang, state, statuses, left, top, width, mouse),
        "display" => display::build(gfx, theme, lang, state, statuses, drafts, left, top, width, mouse),
        "audio" => audio::build(gfx, theme, lang, state, statuses, left, top, width, mouse),
        "services" => services::build(gfx, theme, lang, state, statuses, left, top, width, mouse),
        "settings" => settings::build(gfx, theme, lang, state, statuses, left, top, width, mouse),
        "drivers" => drivers::build(gfx, theme, lang, state, statuses, left, top, width, mouse),
        _ => {
            let mut b = Builder::new(gfx, theme, lang, page, statuses, left, width, top, mouse);
            b.empty("Unknown page");
            b.finish()
        }
    }
}

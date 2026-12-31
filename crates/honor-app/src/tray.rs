#![allow(dead_code)]
//! Native system tray icon and its full context menu.
//!
//! Pure menu construction lives here so it stays unit-testable; Win32
//! notification-icon and popup-menu calls are thin wrappers below.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use honor_core::battery::BatteryProtectionMode;
use honor_core::performance::PerformanceMode;
use honor_core::settings::{
    EyeCareTemperature, FnLockMode, KeyboardBacklightLevel, WinKeyLockMode,
};
use serde_json::{Value, json};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON,
    HMENU, IDI_APPLICATION, TPM_NOANIMATION, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

use crate::native::i18n::{tr, trf, Lang};

// ===========================================================================
// State extraction and pure helpers
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub performance_mode: String,
    pub performance_modes: Vec<String>,
    pub battery_mode: String,
    pub one_time_charge: bool,
    pub charge_limit_supported: bool,
    pub one_time_charge_supported: bool,
    pub backlight: String,
    pub backlight_timeout: u32,
    pub backlight_supported: bool,
    pub backlight_timeout_supported: bool,
    pub fn_lock: String,
    pub fn_lock_supported: bool,
    pub win_key_lock: String,
    pub battery_percent: i32,
    pub cpu_temp: i32,
    pub eye_care_enabled: bool,
    pub eye_care_preset: String,
    pub eye_care_supported: bool,
    pub current_rate: u32,
    pub supported_rates: Vec<u32>,
    pub refresh_auto: bool,
    pub battery_rate: u32,
    pub ac_rate: u32,
    pub skip_fullscreen: bool,
    pub keep_awake_enabled: bool,
    pub keep_awake_minutes: u32,
    pub keep_awake_stop_on_unplug: bool,
    pub touchscreen_supported: bool,
    pub touchscreen_enabled: bool,
    pub startup_enabled: bool,
    pub update_status: String,
    pub update_version: Option<String>,
    pub update_available: bool,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            performance_mode: "Smart".to_string(),
            performance_modes: vec![
                "Smart".to_string(),
                "Performance".to_string(),
                "Hunter".to_string(),
            ],
            battery_mode: "Disabled".to_string(),
            one_time_charge: false,
            charge_limit_supported: true,
            one_time_charge_supported: true,
            backlight: "Off".to_string(),
            backlight_timeout: 60,
            backlight_supported: true,
            backlight_timeout_supported: true,
            fn_lock: "Multimedia".to_string(),
            fn_lock_supported: true,
            win_key_lock: "Normal".to_string(),
            battery_percent: 0,
            cpu_temp: 0,
            eye_care_enabled: false,
            eye_care_preset: "Standard".to_string(),
            eye_care_supported: true,
            current_rate: 0,
            supported_rates: Vec::new(),
            refresh_auto: false,
            battery_rate: 60,
            ac_rate: 120,
            skip_fullscreen: true,
            keep_awake_enabled: false,
            keep_awake_minutes: 30,
            keep_awake_stop_on_unplug: true,
            touchscreen_supported: false,
            touchscreen_enabled: false,
            startup_enabled: false,
            update_status: "idle".to_string(),
            update_version: None,
            update_available: false,
        }
    }
}

impl TrayState {
    /// Extracts the fields the tray menu needs from `backend::state_json()`.
    pub fn from_json(value: &Value) -> Self {
        let update_status = str_at(value, &["settings", "updates", "status"])
            .unwrap_or("idle")
            .to_string();
        let update_version = str_at(value, &["settings", "updates", "latestVersion"])
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let update_available =
            update_status.eq_ignore_ascii_case("available") && update_version.is_some();
        let cap_or = |key: &str| bool_at(value, &["capabilities", key]).unwrap_or(true);
        let performance_modes = match value
            .get("capabilities")
            .and_then(|caps| caps.get("performanceModeList"))
            .and_then(Value::as_array)
        {
            Some(items) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            None => vec![
                "Smart".to_string(),
                "Performance".to_string(),
                "Hunter".to_string(),
            ],
        };
        Self {
            performance_mode: str_at(value, &["device", "performanceMode"])
                .unwrap_or("Smart")
                .to_string(),
            performance_modes,
            battery_mode: str_at(value, &["device", "batteryMode"])
                .unwrap_or("Disabled")
                .to_string(),
            one_time_charge: bool_at(value, &["device", "oneTimeCharge"]).unwrap_or(false),
            charge_limit_supported: cap_or("chargeLimit"),
            one_time_charge_supported: cap_or("oneTimeCharge"),
            backlight: str_at(value, &["device", "backlightLevel"])
                .unwrap_or("Off")
                .to_string(),
            backlight_timeout: u32_at(value, &["device", "backlightTimeoutSec"]).unwrap_or(60),
            backlight_supported: cap_or("backlight"),
            backlight_timeout_supported: cap_or("backlightTimeout"),
            fn_lock: str_at(value, &["device", "fnLock"])
                .unwrap_or("Multimedia")
                .to_string(),
            fn_lock_supported: cap_or("fnLock"),
            win_key_lock: str_at(value, &["device", "winKeyLock"])
                .unwrap_or("Normal")
                .to_string(),
            battery_percent: i32_at(value, &["device", "batteryPercent"]).unwrap_or(0),
            cpu_temp: i32_at(value, &["device", "cpuTemp"]).unwrap_or(0),
            eye_care_enabled: bool_at(value, &["display", "eyeCare", "enabled"]).unwrap_or(false),
            eye_care_preset: str_at(value, &["display", "eyeCare", "preset"])
                .unwrap_or("Standard")
                .to_string(),
            eye_care_supported: cap_or("eyeCare"),
            current_rate: u32_at(value, &["display", "currentRate"]).unwrap_or(0),
            supported_rates: rates_at(value, &["display", "supportedRates"]),
            refresh_auto: bool_at(value, &["display", "refreshAuto"]).unwrap_or(false),
            battery_rate: u32_at(value, &["display", "batteryRate"]).unwrap_or(60),
            ac_rate: u32_at(value, &["display", "acRate"]).unwrap_or(120),
            skip_fullscreen: bool_at(value, &["display", "skipFullscreen"]).unwrap_or(true),
            keep_awake_enabled: bool_at(value, &["display", "keepAwake", "enabled"])
                .unwrap_or(false),
            keep_awake_minutes: u32_at(value, &["display", "keepAwake", "minutes"]).unwrap_or(30),
            keep_awake_stop_on_unplug: bool_at(value, &["display", "keepAwake", "stopOnUnplug"])
                .unwrap_or(true),
            touchscreen_supported: bool_at(value, &["capabilities", "touchscreen"])
                .unwrap_or(false),
            touchscreen_enabled: bool_at(value, &["device", "touchscreen"]).unwrap_or(false),
            startup_enabled: bool_at(value, &["settings", "startup"]).unwrap_or(false),
            update_status,
            update_version,
            update_available,
        }
    }

    pub fn next_refresh_rate(&self) -> Option<u32> {
        next_refresh_rate(&self.supported_rates, self.current_rate)
    }
}

fn value_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    Some(current)
}

fn str_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    value_at(value, path).and_then(Value::as_str)
}

fn bool_at(value: &Value, path: &[&str]) -> Option<bool> {
    value_at(value, path).and_then(Value::as_bool)
}

fn u32_at(value: &Value, path: &[&str]) -> Option<u32> {
    value_at(value, path).and_then(|item| {
        item.as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .or_else(|| item.as_i64().and_then(|number| u32::try_from(number).ok()))
    })
}

fn i32_at(value: &Value, path: &[&str]) -> Option<i32> {
    value_at(value, path).and_then(|item| {
        item.as_i64()
            .and_then(|number| i32::try_from(number).ok())
            .or_else(|| item.as_u64().and_then(|number| i32::try_from(number).ok()))
    })
}

fn rates_at(value: &Value, path: &[&str]) -> Vec<u32> {
    let Some(items) = value_at(value, path).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rates: Vec<u32> = items
        .iter()
        .filter_map(|item| {
            item.as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .or_else(|| item.as_i64().and_then(|number| u32::try_from(number).ok()))
        })
        .filter(|rate| *rate > 0)
        .collect();
    rates.sort_unstable();
    rates.dedup();
    rates
}

/// Next progressive rate after `current`, wrapping around. Unknown current
/// values move to the first rate above them (or wrap to the smallest).
pub fn next_refresh_rate(rates: &[u32], current: u32) -> Option<u32> {
    let mut sorted: Vec<u32> = rates.iter().copied().filter(|rate| *rate > 0).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return None;
    }
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    match sorted.iter().position(|rate| *rate == current) {
        Some(index) => Some(sorted[(index + 1) % sorted.len()]),
        None => sorted
            .iter()
            .find(|rate| **rate > current)
            .copied()
            .or_else(|| sorted.first().copied()),
    }
}

/// Menu label for the "update available" item.
pub fn update_item_label(version: &str) -> String {
    format!("Update to {version}")
}

/// Short tray tooltip with the current performance mode, charge and CPU temp.
pub fn tooltip_from_state(state: &TrayState) -> String {
    let mut parts = vec!["Honor Control".to_string()];
    if !state.performance_mode.is_empty() {
        parts.push(state.performance_mode.clone());
    }
    if state.battery_percent > 0 {
        parts.push(format!("{}%", state.battery_percent));
    }
    if state.cpu_temp > 0 {
        parts.push(format!("{}°C", state.cpu_temp));
    }
    let text = parts.join(" · ");
    // The Win32 tray tooltip limit is 127 characters; keep a margin.
    text.chars().take(120).collect()
}

// ===========================================================================
// Actions and menu specification
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Quit,
    OpenLog,
    SelfTest,
    CleanupExit,
    CheckUpdate,
    OpenReleases,
    InstallUpdate,
    SetPerformance(PerformanceMode),
    SetBatteryMode(BatteryProtectionMode),
    SetChargeOnce(bool),
    SetBacklight(KeyboardBacklightLevel),
    SetBacklightTimeout(u16),
    SetWinKeyLock(WinKeyLockMode),
    SetFnLock(FnLockMode),
    SetEyeCare(bool),
    SetEyeCareTemperature(EyeCareTemperature),
    SetRefreshRate(u32),
    CycleRefreshRate,
    SetRefreshAuto(bool),
    SetBatteryRefreshRate(u32),
    SetAcRefreshRate(u32),
    SetSkipFullscreen(bool),
    SetKeepAwake { enabled: bool, minutes: u32 },
    SetKeepAwakeStopOnUnplug(bool),
    SetTouchscreen(bool),
    SetStartup(bool),
}

fn parse_on_off(text: &str) -> Option<bool> {
    match text {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Parses a menu item id back into an action. Header/unknown ids return `None`.
pub fn parse_menu_id(id: &str) -> Option<TrayAction> {
    match id {
        "open" => return Some(TrayAction::Open),
        "quit" => return Some(TrayAction::Quit),
        "open_log" => return Some(TrayAction::OpenLog),
        "self_test" => return Some(TrayAction::SelfTest),
        "cleanup_exit" => return Some(TrayAction::CleanupExit),
        "update_check" => return Some(TrayAction::CheckUpdate),
        "update_open_releases" => return Some(TrayAction::OpenReleases),
        "update_install" => return Some(TrayAction::InstallUpdate),
        "rate_cycle" => return Some(TrayAction::CycleRefreshRate),
        _ => {}
    }
    if let Some(rest) = id.strip_prefix("perf:") {
        return PerformanceMode::parse(rest).map(TrayAction::SetPerformance);
    }
    if let Some(rest) = id.strip_prefix("battery:") {
        return match rest {
            "once:on" => Some(TrayAction::SetChargeOnce(true)),
            "once:off" => Some(TrayAction::SetChargeOnce(false)),
            _ => BatteryProtectionMode::parse(rest).map(TrayAction::SetBatteryMode),
        };
    }
    if let Some(rest) = id.strip_prefix("backlight:") {
        return KeyboardBacklightLevel::parse(rest).map(TrayAction::SetBacklight);
    }
    if let Some(rest) = id.strip_prefix("backlight_timeout:") {
        return rest
            .parse::<u16>()
            .ok()
            .map(TrayAction::SetBacklightTimeout);
    }
    if let Some(rest) = id.strip_prefix("winkey:") {
        return WinKeyLockMode::parse(rest).map(TrayAction::SetWinKeyLock);
    }
    if let Some(rest) = id.strip_prefix("fnlock:") {
        return FnLockMode::parse(rest).map(TrayAction::SetFnLock);
    }
    if let Some(rest) = id.strip_prefix("eyecare:") {
        return parse_on_off(rest).map(TrayAction::SetEyeCare);
    }
    if let Some(rest) = id.strip_prefix("eyecare_temp:") {
        return EyeCareTemperature::parse(rest).map(TrayAction::SetEyeCareTemperature);
    }
    if let Some(rest) = id.strip_prefix("rate:") {
        return rest
            .parse::<u32>()
            .ok()
            .filter(|rate| *rate > 0)
            .map(TrayAction::SetRefreshRate);
    }
    if let Some(rest) = id.strip_prefix("refresh_auto:") {
        return parse_on_off(rest).map(TrayAction::SetRefreshAuto);
    }
    if let Some(rest) = id.strip_prefix("battery_rate:") {
        return rest
            .parse::<u32>()
            .ok()
            .filter(|rate| *rate > 0)
            .map(TrayAction::SetBatteryRefreshRate);
    }
    if let Some(rest) = id.strip_prefix("ac_rate:") {
        return rest
            .parse::<u32>()
            .ok()
            .filter(|rate| *rate > 0)
            .map(TrayAction::SetAcRefreshRate);
    }
    if let Some(rest) = id.strip_prefix("skip_fullscreen:") {
        return parse_on_off(rest).map(TrayAction::SetSkipFullscreen);
    }
    if let Some(rest) = id.strip_prefix("keepawake:") {
        if rest == "off" {
            return Some(TrayAction::SetKeepAwake {
                enabled: false,
                minutes: 0,
            });
        }
        return rest
            .parse::<u32>()
            .ok()
            .map(|minutes| TrayAction::SetKeepAwake {
                enabled: true,
                minutes,
            });
    }
    if let Some(rest) = id.strip_prefix("keepawake_unplug:") {
        return parse_on_off(rest).map(TrayAction::SetKeepAwakeStopOnUnplug);
    }
    if let Some(rest) = id.strip_prefix("touchscreen:") {
        return parse_on_off(rest).map(TrayAction::SetTouchscreen);
    }
    if let Some(rest) = id.strip_prefix("startup:") {
        return parse_on_off(rest).map(TrayAction::SetStartup);
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuCommand {
    pub command: &'static str,
    pub value: Value,
}

/// Maps an action to the backend commands it executes.
pub fn command_for_action(action: &TrayAction, state: &TrayState) -> Vec<MenuCommand> {
    let one = |command: &'static str, value: Value| vec![MenuCommand { command, value }];
    match action {
        TrayAction::Open | TrayAction::Quit | TrayAction::OpenLog => Vec::new(),
        TrayAction::SelfTest => one("settings.run_self_test", Value::Null),
        TrayAction::CleanupExit => one("settings.cleanup_and_exit", Value::Null),
        TrayAction::CheckUpdate => one("settings.check_update", Value::Null),
        TrayAction::OpenReleases => one("settings.open_releases", Value::Null),
        TrayAction::InstallUpdate => one("settings.install_update", Value::Null),
        TrayAction::SetPerformance(mode) => one("power.set_performance_mode", json!(mode.as_str())),
        TrayAction::SetBatteryMode(mode) => one("power.set_battery_mode", json!(mode.as_str())),
        TrayAction::SetChargeOnce(enabled) => one("power.set_charge_once", json!(enabled)),
        TrayAction::SetBacklight(level) => one("keyboard.set_backlight", json!(level.as_str())),
        TrayAction::SetBacklightTimeout(seconds) => {
            one("keyboard.set_backlight_timeout", json!(seconds))
        }
        TrayAction::SetWinKeyLock(mode) => one("keyboard.set_win_key_lock", json!(mode.as_str())),
        TrayAction::SetFnLock(mode) => one("keyboard.set_fn_lock", json!(mode.as_str())),
        TrayAction::SetEyeCare(enabled) => one("eyecare.set_enabled", json!(enabled)),
        TrayAction::SetEyeCareTemperature(preset) => {
            one("eyecare.set_preset", json!(preset.as_str()))
        }
        TrayAction::SetRefreshRate(hertz) => one("display.set_refresh_rate", json!(hertz)),
        TrayAction::CycleRefreshRate => match state.next_refresh_rate() {
            Some(rate) => one("display.set_refresh_rate", json!(rate)),
            None => Vec::new(),
        },
        TrayAction::SetRefreshAuto(enabled) => {
            one("display.set_refresh_rules", json!({ "auto": enabled }))
        }
        TrayAction::SetBatteryRefreshRate(rate) => {
            one("display.set_refresh_rules", json!({ "batteryRate": rate }))
        }
        TrayAction::SetAcRefreshRate(rate) => {
            one("display.set_refresh_rules", json!({ "acRate": rate }))
        }
        TrayAction::SetSkipFullscreen(skip) => one(
            "display.set_refresh_rules",
            json!({ "skipFullscreen": skip }),
        ),
        TrayAction::SetKeepAwake { enabled, minutes } => {
            let minutes = if *enabled {
                *minutes
            } else {
                state.keep_awake_minutes
            };
            one(
                "display.set_keep_awake",
                json!({
                    "enabled": enabled,
                    "minutes": minutes,
                    "stopOnUnplug": state.keep_awake_stop_on_unplug,
                }),
            )
        }
        TrayAction::SetKeepAwakeStopOnUnplug(stop) => one(
            "display.set_keep_awake",
            json!({
                "enabled": state.keep_awake_enabled,
                "minutes": state.keep_awake_minutes,
                "stopOnUnplug": stop,
            }),
        ),
        TrayAction::SetTouchscreen(enabled) => one("touchpad.set_touchscreen", json!(enabled)),
        TrayAction::SetStartup(enabled) => one("settings.set_startup", json!(enabled)),
    }
}

/// Extra refresh-rate apply that C# performs after changing the auto-switch
/// rules, when the current power line matches the changed rule.
pub fn refresh_rate_after_action(
    action: &TrayAction,
    state: &TrayState,
    ac_online: bool,
) -> Option<u32> {
    match action {
        TrayAction::SetRefreshAuto(true) => {
            let rate = if ac_online {
                state.ac_rate
            } else {
                state.battery_rate
            };
            (rate > 0).then_some(rate)
        }
        TrayAction::SetBatteryRefreshRate(rate)
            if !ac_online && state.refresh_auto && *rate > 0 =>
        {
            Some(*rate)
        }
        TrayAction::SetAcRefreshRate(rate) if ac_online && state.refresh_auto && *rate > 0 => {
            Some(*rate)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        id: String,
        label: String,
        enabled: bool,
    },
    Check {
        id: String,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Separator,
    Submenu {
        id: String,
        label: String,
        entries: Vec<MenuEntry>,
    },
}

impl MenuEntry {
    fn item(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Item {
            id: id.into(),
            label: label.into(),
            enabled: true,
        }
    }

    fn item_enabled(id: impl Into<String>, label: impl Into<String>, enabled: bool) -> Self {
        Self::Item {
            id: id.into(),
            label: label.into(),
            enabled,
        }
    }

    fn check(
        id: impl Into<String>,
        label: impl Into<String>,
        checked: bool,
        enabled: bool,
    ) -> Self {
        Self::Check {
            id: id.into(),
            label: label.into(),
            checked,
            enabled,
        }
    }

    fn separator() -> Self {
        Self::Separator
    }

    fn submenu(id: impl Into<String>, label: impl Into<String>, entries: Vec<MenuEntry>) -> Self {
        Self::Submenu {
            id: id.into(),
            label: label.into(),
            entries,
        }
    }

    fn header(id: &str, label: &str) -> Self {
        Self::Item {
            id: format!("header:{id}"),
            label: label.to_string(),
            enabled: false,
        }
    }
}

/// Pure menu description for the current state; rendered by `render_menu`.
pub fn menu_spec(state: &TrayState) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    entries.push(MenuEntry::item("open", "Open control panel"));
    entries.push(MenuEntry::separator());

    // Performance mode.
    let perf_entries: Vec<MenuEntry> = state
        .performance_modes
        .iter()
        .map(|mode| {
            let label = match mode.as_str() {
                "Hunter" => "HUNTER",
                "Performance" => "High performance",
                _ => "Smart",
            };
            MenuEntry::check(
                format!("perf:{mode}"),
                label,
                state.performance_mode.eq_ignore_ascii_case(mode),
                true,
            )
        })
        .collect();
    if !perf_entries.is_empty() {
        entries.push(MenuEntry::submenu(
            "menu:performance",
            "Performance mode",
            perf_entries,
        ));
    }

    // Charge limit.
    if state.charge_limit_supported {
    let mut battery_entries = Vec::new();
    for (mode, label) in [
        (BatteryProtectionMode::Disabled, "Disabled"),
        (BatteryProtectionMode::Home, "Home (up to 70%)"),
        (BatteryProtectionMode::Office, "Office (up to 90%)"),
        (BatteryProtectionMode::Travel, "Travel (up to 100%)"),
    ] {
        battery_entries.push(MenuEntry::check(
            format!("battery:{}", mode.as_str()),
            label,
            state.battery_mode.eq_ignore_ascii_case(mode.as_str()),
            true,
        ));
        if mode == BatteryProtectionMode::Disabled {
            battery_entries.push(MenuEntry::separator());
        }
    }
    if state.one_time_charge_supported {
        battery_entries.push(MenuEntry::separator());
        let can_start_once =
            !state.one_time_charge && !state.battery_mode.eq_ignore_ascii_case("Disabled");
        battery_entries.push(MenuEntry::check(
            if state.one_time_charge {
                "battery:once:off"
            } else {
                "battery:once:on"
            },
            "Charge to 100% once",
            state.one_time_charge,
            state.one_time_charge || can_start_once,
        ));
    }
    entries.push(MenuEntry::submenu(
        "menu:charge",
        "Charge limit",
        battery_entries,
    ));
    }

    // Keyboard.
    let mut keyboard_entries: Vec<MenuEntry> = Vec::new();
    if state.backlight_supported {
        keyboard_entries.push(MenuEntry::header("backlight", "Backlight"));
        for (level, label) in [
            (KeyboardBacklightLevel::Off, "Off"),
            (KeyboardBacklightLevel::Low, "Weak"),
            (KeyboardBacklightLevel::High, "Strong"),
        ] {
            keyboard_entries.push(MenuEntry::check(
                format!("backlight:{}", level.as_str()),
                label,
                state.backlight.eq_ignore_ascii_case(level.as_str()),
                true,
            ));
        }
    }
    if state.backlight_timeout_supported {
        if !keyboard_entries.is_empty() {
            keyboard_entries.push(MenuEntry::separator());
        }
        keyboard_entries.push(MenuEntry::header("backlight_timeout", "Timeout"));
        for (seconds, label) in [
            (0u16, "Never"),
            (15, "15 seconds"),
            (30, "30 seconds"),
            (60, "1 minute"),
            (300, "5 minutes"),
        ] {
            keyboard_entries.push(MenuEntry::check(
                format!("backlight_timeout:{seconds}"),
                label,
                state.backlight_timeout == u32::from(seconds),
                true,
            ));
        }
    }
    if state.fn_lock_supported {
        if !keyboard_entries.is_empty() {
            keyboard_entries.push(MenuEntry::separator());
        }
        keyboard_entries.push(MenuEntry::header("fnlock", "F1–F12 mode"));
        for (mode, label) in [
            (FnLockMode::Multimedia, "Press F1–F12"),
            (FnLockMode::FunctionKeys, "Press Fn + F1–F12"),
        ] {
            keyboard_entries.push(MenuEntry::check(
                format!("fnlock:{}", mode.as_str()),
                label,
                state.fn_lock.eq_ignore_ascii_case(mode.as_str()),
                true,
            ));
        }
    }
    if !keyboard_entries.is_empty() {
        keyboard_entries.push(MenuEntry::separator());
    }
    keyboard_entries.push(MenuEntry::header("winkey", "Windows key"));
    for (mode, label) in [
        (WinKeyLockMode::Normal, "Enabled"),
        (WinKeyLockMode::BlockStandalone, "Keep combos"),
        (WinKeyLockMode::BlockAll, "Block all"),
    ] {
        keyboard_entries.push(MenuEntry::check(
            format!("winkey:{}", mode.as_str()),
            label,
            state.win_key_lock.eq_ignore_ascii_case(mode.as_str()),
            true,
        ));
    }
    entries.push(MenuEntry::submenu(
        "menu:keyboard",
        "Keyboard",
        keyboard_entries,
    ));

    // Display & eye comfort.
    let mut display_entries = Vec::new();
    if state.eye_care_supported {
        display_entries.push(MenuEntry::check(
            if state.eye_care_enabled {
                "eyecare:off"
            } else {
                "eyecare:on"
            },
            "Eye comfort",
            state.eye_care_enabled,
            true,
        ));
        let temp_entries = [
            (EyeCareTemperature::Cool, "Cool"),
            (EyeCareTemperature::Standard, "Neutral"),
            (EyeCareTemperature::Warm, "Warm"),
        ]
        .into_iter()
        .map(|(preset, label)| {
            MenuEntry::check(
                format!("eyecare_temp:{}", preset.as_str()),
                label,
                state.eye_care_preset.eq_ignore_ascii_case(preset.as_str()),
                state.eye_care_enabled,
            )
        })
        .collect();
        display_entries.push(MenuEntry::submenu(
            "menu:eye_temperature",
            "Colour temperature",
            temp_entries,
        ));
        display_entries.push(MenuEntry::separator());
    }

    let has_rates = !state.supported_rates.is_empty();
    let mut rate_entries = Vec::new();
    for rate in &state.supported_rates {
        rate_entries.push(MenuEntry::check(
            format!("rate:{rate}"),
            format!("{rate} Hz"),
            state.current_rate == *rate,
            has_rates,
        ));
    }
    if has_rates {
        rate_entries.push(MenuEntry::separator());
    }
    rate_entries.push(MenuEntry::item_enabled(
        "rate_cycle",
        "Cycle refresh rate",
        state.supported_rates.len() > 1,
    ));
    rate_entries.push(MenuEntry::separator());
    rate_entries.push(MenuEntry::check(
        if state.refresh_auto {
            "refresh_auto:off"
        } else {
            "refresh_auto:on"
        },
        "Switch with power source",
        state.refresh_auto,
        has_rates,
    ));
    let battery_rate_entries: Vec<MenuEntry> = state
        .supported_rates
        .iter()
        .map(|rate| {
            MenuEntry::check(
                format!("battery_rate:{rate}"),
                format!("{rate} Hz"),
                state.battery_rate == *rate,
                has_rates,
            )
        })
        .collect();
    if has_rates {
        rate_entries.push(MenuEntry::submenu(
            "menu:battery_rate",
            "On battery",
            battery_rate_entries,
        ));
    }
    let ac_rate_entries: Vec<MenuEntry> = state
        .supported_rates
        .iter()
        .map(|rate| {
            MenuEntry::check(
                format!("ac_rate:{rate}"),
                format!("{rate} Hz"),
                state.ac_rate == *rate,
                has_rates,
            )
        })
        .collect();
    if has_rates {
        rate_entries.push(MenuEntry::submenu(
            "menu:ac_rate",
            "On AC power",
            ac_rate_entries,
        ));
    }
    rate_entries.push(MenuEntry::check(
        if state.skip_fullscreen {
            "skip_fullscreen:off"
        } else {
            "skip_fullscreen:on"
        },
        "Skip in full screen",
        state.skip_fullscreen,
        has_rates,
    ));
    display_entries.push(MenuEntry::submenu(
        "menu:refresh_rate",
        "Refresh rate",
        rate_entries,
    ));
    display_entries.push(MenuEntry::separator());

    let mut keep_awake_entries = Vec::new();
    keep_awake_entries.push(MenuEntry::check(
        "keepawake:off",
        "Off",
        !state.keep_awake_enabled,
        true,
    ));
    keep_awake_entries.push(MenuEntry::separator());
    for (minutes, label) in [
        (0u32, "Indefinitely"),
        (30, "30 minutes"),
        (60, "1 hour"),
        (120, "2 hours"),
    ] {
        keep_awake_entries.push(MenuEntry::check(
            format!("keepawake:{minutes}"),
            label,
            state.keep_awake_enabled && state.keep_awake_minutes == minutes,
            true,
        ));
    }
    keep_awake_entries.push(MenuEntry::separator());
    keep_awake_entries.push(MenuEntry::check(
        if state.keep_awake_stop_on_unplug {
            "keepawake_unplug:off"
        } else {
            "keepawake_unplug:on"
        },
        "Stop when unplugged",
        state.keep_awake_stop_on_unplug,
        true,
    ));
    display_entries.push(MenuEntry::submenu(
        "menu:keep_awake",
        "Keep awake",
        keep_awake_entries,
    ));
    if state.touchscreen_supported {
        display_entries.push(MenuEntry::separator());
        display_entries.push(MenuEntry::check(
            if state.touchscreen_enabled {
                "touchscreen:off"
            } else {
                "touchscreen:on"
            },
            "Touchscreen",
            state.touchscreen_enabled,
            true,
        ));
    }
    entries.push(MenuEntry::submenu(
        "menu:display",
        "Display & eye comfort",
        display_entries,
    ));
    entries.push(MenuEntry::separator());

    entries.push(MenuEntry::check(
        if state.startup_enabled {
            "startup:off"
        } else {
            "startup:on"
        },
        "Start with Windows",
        state.startup_enabled,
        true,
    ));
    entries.push(MenuEntry::separator());

    if state.update_available {
        if let Some(version) = &state.update_version {
            entries.push(MenuEntry::item(
                "update_install",
                update_item_label(version),
            ));
        }
    }
    entries.push(MenuEntry::item("update_check", "Check for updates"));
    entries.push(MenuEntry::item(
        "update_open_releases",
        "Open releases page",
    ));
    entries.push(MenuEntry::item("open_log", "Open log folder"));
    entries.push(MenuEntry::item("self_test", "Run self-test"));
    entries.push(MenuEntry::separator());
    entries.push(MenuEntry::item("cleanup_exit", "Clean up and exit"));
    entries.push(MenuEntry::item("quit", "Quit"));
    entries
}

// ===========================================================================
// Native Win32 tray icon and popup menu
// ===========================================================================

pub const TRAY_ICON_ID: u32 = 1;
const TRAY_CALLBACK_MESSAGE: u32 = 0x8000 + 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fill_tip(target: &mut [u16; 128], text: &str) {
    target.fill(0);
    for (index, unit) in text.encode_utf16().take(target.len().saturating_sub(1)).enumerate() {
        target[index] = unit;
    }
}

fn tray_icon_handle() -> HICON {
    unsafe {
        let instance = GetModuleHandleW(None).ok().map(|module| windows::Win32::Foundation::HINSTANCE(module.0));
        let resource = PCWSTR(1usize as *const u16);
        if let Ok(icon) = LoadIconW(instance, resource) {
            return icon;
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

static LAST_TRAY_TIP: OnceLock<Mutex<Option<String>>> = OnceLock::new();

pub fn create_tray(hwnd: HWND, state: &TrayState) -> bool {
    let tip = tooltip_from_state(state);
    if let Ok(mut guard) = LAST_TRAY_TIP.get_or_init(|| Mutex::new(None)).lock() {
        *guard = Some(tip.clone());
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: TRAY_CALLBACK_MESSAGE,
        hIcon: tray_icon_handle(),
        ..Default::default()
    };
    fill_tip(&mut data.szTip, &tip);
    unsafe { Shell_NotifyIconW(NIM_ADD, &data).as_bool() }
}

pub fn update_tray(hwnd: HWND, state: &TrayState) {
    let tip = tooltip_from_state(state);
    if let Ok(mut guard) = LAST_TRAY_TIP.get_or_init(|| Mutex::new(None)).lock() {
        if guard.as_deref() == Some(tip.as_str()) {
            return;
        }
        *guard = Some(tip.clone());
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    fill_tip(&mut data.szTip, &tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

pub fn remove_tray(hwnd: HWND) {
    if let Some(cell) = LAST_TRAY_TIP.get() {
        if let Ok(mut guard) = cell.lock() {
            *guard = None;
        }
    }
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

fn state_word(lang: Lang, checked: bool) -> String {
    tr(lang, if checked { "tile.stateOn" } else { "tile.stateOff" })
}

/// Toggle IDs encode the action to run (e.g. `startup:off` disables startup),
/// so the visible state suffix must follow the current `checked` state.
fn localize_label(lang: Lang, id: &str, original: &str, checked: bool) -> String {
    let tri = |zh: &str, en: &str, ru: &str| -> String {
        match lang {
            Lang::Zh => zh.to_string(),
            Lang::En => en.to_string(),
            Lang::Ru => ru.to_string(),
        }
    };
    match id {
        "open" => return tri("打开控制面板", "Open control panel", "Открыть панель управления"),
        "quit" => return tri("退出", "Quit", "Выход"),
        "open_log" => return tri("打开日志目录", "Open log folder", "Открыть журнал"),
        "self_test" => return tri("运行自检", "Run self-test", "Запустить самопроверку"),
        "cleanup_exit" => return tri("清理并退出", "Clean up and exit", "Очистить и выйти"),
        "update_check" => return tri("检查更新", "Check for updates", "Проверить обновления"),
        "update_open_releases" => return tri("打开发布页", "Open releases page", "Открыть страницу выпусков"),
        "update_install" => return tri("安装更新", "Install update", "Установить обновление"),
        "rate_cycle" => return tri("切换刷新率", "Cycle refresh rate", "Переключить частоту"),
        "menu:performance" => return tr(lang, "power.perf.title"),
        "menu:charge" => return tr(lang, "power.charge.title"),
        "menu:keyboard" => return tri("键盘", "Keyboard", "Клавиатура"),
        "menu:display" => return tr(lang, "nav.display"),
        "menu:refresh_rate" => return tr(lang, "display.refresh.title"),
        "menu:eye_temperature" => return tr(lang, "display.eye.temperature"),
        "menu:battery_rate" => return tr(lang, "display.refresh.onBattery"),
        "menu:ac_rate" => return tr(lang, "display.refresh.onAc"),
        "menu:keep_awake" => return tr(lang, "display.keepawake.title"),
        _ => {}
    }
    if let Some(rest) = id.strip_prefix("perf:") {
        return tr(lang, &format!("perf.{rest}"));
    }
    if let Some(rest) = id.strip_prefix("battery:") {
        if rest == "once:on" {
            return tri("临时充满 100%", "Charge to 100% once", "Зарядить до 100% один раз");
        }
        if rest == "once:off" {
            return tri("取消临时充满", "Cancel one-time charge", "Отменить разряд до 100%");
        }
        return tr(lang, &format!("battery.{rest}"));
    }
    if let Some(rest) = id.strip_prefix("backlight:") {
        return tr(lang, &format!("backlight.{rest}"));
    }
    if let Some(rest) = id.strip_prefix("backlight_timeout:") {
        let secs: u32 = rest.parse().unwrap_or(0);
        if secs == 0 {
            return tr(lang, "common.forever");
        }
        return trf(lang, "common.seconds", &[("n", secs.to_string())]);
    }
    if let Some(rest) = id.strip_prefix("fnlock:") {
        return tr(lang, &format!("fnlock.{rest}"));
    }
    if let Some(rest) = id.strip_prefix("winkey:") {
        return tr(lang, &format!("winkey.{rest}"));
    }
    if id.starts_with("eyecare:") {
        let name = tr(lang, "display.eye.title");
        let state = state_word(lang, checked);
        return format!("{name} · {state}");
    }
    if let Some(rest) = id.strip_prefix("eyecare_temp:") {
        return tr(lang, &format!("display.eye.preset.{rest}"));
    }
    if let Some(rest) = id.strip_prefix("rate:") {
        return format!("{rest} Hz");
    }
    if id.starts_with("refresh_auto:") {
        return format!("{} · {}", tr(lang, "tile.refresh_rate_auto.name"), state_word(lang, checked));
    }
    if let Some(rest) = id.strip_prefix("battery_rate:") {
        return format!("{rest} Hz");
    }
    if let Some(rest) = id.strip_prefix("ac_rate:") {
        return format!("{rest} Hz");
    }
    if id.starts_with("skip_fullscreen:") {
        return format!("{} · {}", tr(lang, "display.refresh.skipFullscreen"), state_word(lang, checked));
    }
    if let Some(rest) = id.strip_prefix("keepawake:") {
        if rest == "off" {
            return tr(lang, "tile.stateOff");
        }
        let minutes: u32 = rest.parse().unwrap_or(0);
        if minutes == 0 {
            return tr(lang, "common.forever");
        }
        return trf(lang, "common.minutes", &[("n", minutes.to_string())]);
    }
    if id.starts_with("keepawake_unplug:") {
        return format!("{} · {}", tr(lang, "display.keepawake.stopUnplug"), state_word(lang, checked));
    }
    if id.starts_with("touchscreen:") {
        return format!("{} · {}", tr(lang, "touch.touchscreen.title"), state_word(lang, checked));
    }
    if id.starts_with("startup:") {
        return format!("{} · {}", tr(lang, "settings.startup"), state_word(lang, checked));
    }
    original.to_string()
}

struct MenuBuild {
    next_id: u32,
    map: HashMap<u32, String>,
}

impl MenuBuild {
    fn new() -> Self {
        Self { next_id: 1, map: HashMap::new() }
    }

    fn append_entries(&mut self, menu: HMENU, entries: &[MenuEntry], lang: Lang) -> bool {
        for entry in entries {
            match entry {
                MenuEntry::Separator => unsafe {
                    if AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()).is_err() {
                        return false;
                    }
                },
                MenuEntry::Item { id, label, enabled } => {
                    let item_id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1).max(1);
                    self.map.insert(item_id, id.clone());
                    let mut flags = MF_STRING;
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    let text = wide(&localize_label(lang, id, label, false));
                    unsafe {
                        if AppendMenuW(menu, flags, item_id as usize, PCWSTR(text.as_ptr())).is_err() {
                            return false;
                        }
                    }
                }
                MenuEntry::Check { id, label, checked, enabled } => {
                    let item_id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1).max(1);
                    self.map.insert(item_id, id.clone());
                    let mut flags = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    let text = wide(&localize_label(lang, id, label, *checked));
                    unsafe {
                        if AppendMenuW(menu, flags, item_id as usize, PCWSTR(text.as_ptr())).is_err() {
                            return false;
                        }
                    }
                }
                MenuEntry::Submenu { id, label, entries } => {
                    let Ok(submenu) = (unsafe { CreatePopupMenu() }) else {
                        return false;
                    };
                    if !self.append_entries(submenu, entries, lang) {
                        unsafe {
                            let _ = DestroyMenu(submenu);
                        }
                        return false;
                    }
                    let text = wide(&localize_label(lang, id, label, false));
                    unsafe {
                        if AppendMenuW(
                            menu,
                            MF_POPUP,
                            submenu.0 as usize,
                            PCWSTR(text.as_ptr()),
                        )
                        .is_err()
                        {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }
}

/// Shows the full native popup menu and maps the selection back to a TrayAction.
pub fn show_menu(hwnd: HWND, state: &TrayState, lang: Lang) -> Option<TrayAction> {
    let spec = menu_spec(state);
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return None;
    };
    let mut build = MenuBuild::new();
    if !build.append_entries(menu, &spec, lang) {
        unsafe {
            let _ = DestroyMenu(menu);
        }
        return None;
    }
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
    }
    let selected = unsafe {
        TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION).0,
            point.x,
            point.y,
            hwnd,
            None,
        )
    };
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_NULL, Default::default(), Default::default());
        let _ = DestroyMenu(menu);
    }
    let id = u32::try_from(selected.0).ok()?;
    let id_text = build.map.get(&id)?;
    parse_menu_id(id_text)
}

pub fn open_log_folder() {
    let directory = crate::log::data_dir();
    let _ = std::fs::create_dir_all(&directory);
    let _ = std::process::Command::new("explorer.exe")
        .arg(directory)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_state_json() -> Value {
        json!({
            "device": {
                "performanceMode": "Hunter",
                "batteryMode": "Office",
                "oneTimeCharge": true,
                "backlightLevel": "High",
                "backlightTimeoutSec": 30,
                "fnLock": "FunctionKeys",
                "winKeyLock": "BlockAll",
                "batteryPercent": 76,
                "cpuTemp": 54,
                "touchscreen": false
            },
            "display": {
                "currentRate": 60,
                "supportedRates": [120, 60, 60],
                "refreshAuto": true,
                "batteryRate": 60,
                "acRate": 120,
                "skipFullscreen": true,
                "keepAwake": { "enabled": true, "minutes": 60, "stopOnUnplug": false },
                "eyeCare": { "enabled": true, "preset": "Warm" }
            },
            "capabilities": { "touchscreen": true },
            "settings": {
                "startup": true,
                "updates": { "status": "available", "latestVersion": "3.4.0" }
            }
        })
    }

    #[test]
    fn state_extraction_matches_backend_json() {
        let state = TrayState::from_json(&sample_state_json());
        assert_eq!(state.performance_mode, "Hunter");
        assert_eq!(state.battery_mode, "Office");
        assert!(state.one_time_charge);
        assert_eq!(state.backlight, "High");
        assert_eq!(state.backlight_timeout, 30);
        assert_eq!(state.fn_lock, "FunctionKeys");
        assert_eq!(state.win_key_lock, "BlockAll");
        assert_eq!(state.battery_percent, 76);
        assert_eq!(state.cpu_temp, 54);
        assert!(state.eye_care_enabled);
        assert_eq!(state.eye_care_preset, "Warm");
        assert_eq!(state.current_rate, 60);
        assert_eq!(state.supported_rates, vec![60, 120]);
        assert!(state.refresh_auto);
        assert_eq!(state.battery_rate, 60);
        assert_eq!(state.ac_rate, 120);
        assert!(state.skip_fullscreen);
        assert!(state.keep_awake_enabled);
        assert_eq!(state.keep_awake_minutes, 60);
        assert!(!state.keep_awake_stop_on_unplug);
        assert!(state.touchscreen_supported);
        assert!(!state.touchscreen_enabled);
        assert!(state.startup_enabled);
        assert!(state.update_available);
        assert_eq!(state.update_version.as_deref(), Some("3.4.0"));

        let empty = TrayState::from_json(&json!({}));
        assert_eq!(empty, TrayState::default());
    }

    #[test]
    fn refresh_rate_cycle_wraps_and_handles_unknown() {
        assert_eq!(next_refresh_rate(&[60, 120], 60), Some(120));
        assert_eq!(next_refresh_rate(&[120, 60, 60], 120), Some(60));
        assert_eq!(next_refresh_rate(&[60, 120], 90), Some(120));
        assert_eq!(next_refresh_rate(&[60, 120], 200), Some(60));
        assert_eq!(next_refresh_rate(&[60], 60), Some(60));
        assert_eq!(next_refresh_rate(&[], 60), None);
        assert_eq!(next_refresh_rate(&[0], 0), None);
    }

    #[test]
    fn tooltip_is_short_and_contains_status() {
        let state = TrayState::from_json(&sample_state_json());
        let tooltip = tooltip_from_state(&state);
        assert!(tooltip.starts_with("Honor Control"));
        assert!(tooltip.contains("Hunter"));
        assert!(tooltip.contains("76%"));
        assert!(tooltip.contains("54°C"));
        assert!(tooltip.chars().count() <= 120);

        let mut long = state;
        long.performance_mode = "x".repeat(300);
        assert!(tooltip_from_state(&long).chars().count() <= 120);
    }

    #[test]
    fn update_label_formats_version() {
        assert_eq!(update_item_label("3.4.0"), "Update to 3.4.0");
    }

    #[test]
    fn menu_ids_round_trip_to_actions() {
        assert_eq!(parse_menu_id("open"), Some(TrayAction::Open));
        assert_eq!(parse_menu_id("quit"), Some(TrayAction::Quit));
        assert_eq!(parse_menu_id("open_log"), Some(TrayAction::OpenLog));
        assert_eq!(parse_menu_id("self_test"), Some(TrayAction::SelfTest));
        assert_eq!(parse_menu_id("cleanup_exit"), Some(TrayAction::CleanupExit));
        assert_eq!(parse_menu_id("update_check"), Some(TrayAction::CheckUpdate));
        assert_eq!(
            parse_menu_id("update_open_releases"),
            Some(TrayAction::OpenReleases)
        );
        assert_eq!(
            parse_menu_id("update_install"),
            Some(TrayAction::InstallUpdate)
        );
        assert_eq!(
            parse_menu_id("perf:Hunter"),
            Some(TrayAction::SetPerformance(PerformanceMode::Hunter))
        );
        assert_eq!(
            parse_menu_id("battery:Office"),
            Some(TrayAction::SetBatteryMode(BatteryProtectionMode::Office))
        );
        assert_eq!(
            parse_menu_id("battery:once:on"),
            Some(TrayAction::SetChargeOnce(true))
        );
        assert_eq!(
            parse_menu_id("battery:once:off"),
            Some(TrayAction::SetChargeOnce(false))
        );
        assert_eq!(
            parse_menu_id("backlight:Low"),
            Some(TrayAction::SetBacklight(KeyboardBacklightLevel::Low))
        );
        assert_eq!(
            parse_menu_id("backlight_timeout:30"),
            Some(TrayAction::SetBacklightTimeout(30))
        );
        assert_eq!(
            parse_menu_id("winkey:BlockAll"),
            Some(TrayAction::SetWinKeyLock(WinKeyLockMode::BlockAll))
        );
        assert_eq!(
            parse_menu_id("fnlock:FunctionKeys"),
            Some(TrayAction::SetFnLock(FnLockMode::FunctionKeys))
        );
        assert_eq!(
            parse_menu_id("eyecare:on"),
            Some(TrayAction::SetEyeCare(true))
        );
        assert_eq!(
            parse_menu_id("eyecare_temp:Warm"),
            Some(TrayAction::SetEyeCareTemperature(EyeCareTemperature::Warm))
        );
        assert_eq!(
            parse_menu_id("rate:120"),
            Some(TrayAction::SetRefreshRate(120))
        );
        assert_eq!(
            parse_menu_id("rate_cycle"),
            Some(TrayAction::CycleRefreshRate)
        );
        assert_eq!(
            parse_menu_id("refresh_auto:on"),
            Some(TrayAction::SetRefreshAuto(true))
        );
        assert_eq!(
            parse_menu_id("battery_rate:60"),
            Some(TrayAction::SetBatteryRefreshRate(60))
        );
        assert_eq!(
            parse_menu_id("ac_rate:120"),
            Some(TrayAction::SetAcRefreshRate(120))
        );
        assert_eq!(
            parse_menu_id("skip_fullscreen:off"),
            Some(TrayAction::SetSkipFullscreen(false))
        );
        assert_eq!(
            parse_menu_id("keepawake:off"),
            Some(TrayAction::SetKeepAwake {
                enabled: false,
                minutes: 0
            })
        );
        assert_eq!(
            parse_menu_id("keepawake:0"),
            Some(TrayAction::SetKeepAwake {
                enabled: true,
                minutes: 0
            })
        );
        assert_eq!(
            parse_menu_id("keepawake:60"),
            Some(TrayAction::SetKeepAwake {
                enabled: true,
                minutes: 60
            })
        );
        assert_eq!(
            parse_menu_id("keepawake_unplug:off"),
            Some(TrayAction::SetKeepAwakeStopOnUnplug(false))
        );
        assert_eq!(
            parse_menu_id("touchscreen:on"),
            Some(TrayAction::SetTouchscreen(true))
        );
        assert_eq!(
            parse_menu_id("startup:off"),
            Some(TrayAction::SetStartup(false))
        );
        assert_eq!(parse_menu_id("header:backlight"), None);
        assert_eq!(parse_menu_id("bogus"), None);
        assert_eq!(parse_menu_id("rate:0"), None);
    }

    #[test]
    fn toggle_labels_follow_checked_state_not_action_suffix() {
        let on = tr(Lang::Zh, "tile.stateOn");
        let off = tr(Lang::Zh, "tile.stateOff");
        let cases = [
            ("startup:off", "settings.startup"),
            ("eyecare:off", "display.eye.title"),
            ("refresh_auto:off", "tile.refresh_rate_auto.name"),
            ("skip_fullscreen:off", "display.refresh.skipFullscreen"),
            ("keepawake_unplug:off", "display.keepawake.stopUnplug"),
            ("touchscreen:off", "touch.touchscreen.title"),
        ];
        for (id, name_key) in cases {
            let name = tr(Lang::Zh, name_key);
            assert_eq!(
                localize_label(Lang::Zh, id, "", true),
                format!("{name} · {on}"),
                "{id} must show its checked state"
            );
            let on_id = id.replace(":off", ":on");
            assert_eq!(
                localize_label(Lang::Zh, &on_id, "", false),
                format!("{name} · {off}"),
                "{on_id} must show its unchecked state"
            );
        }
    }

    #[test]
    fn menu_spec_reflects_checked_state() {
        let state = TrayState::from_json(&sample_state_json());
        let spec = menu_spec(&state);
        assert!(matches!(
            spec.first(),
            Some(MenuEntry::Item { id, enabled: true, .. }) if id == "open"
        ));
        assert!(matches!(spec.last(), Some(MenuEntry::Item { id, .. }) if id == "quit"));

        let perf = spec
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { id, entries, .. } if id == "menu:performance" => Some(entries),
                _ => None,
            })
            .expect("performance submenu");
        assert!(perf.iter().any(|entry| matches!(
            entry,
            MenuEntry::Check { id, checked: true, .. } if id == "perf:Hunter"
        )));
        assert!(!perf.iter().any(|entry| matches!(
            entry,
            MenuEntry::Check { id, checked: true, .. } if id == "perf:Smart"
        )));

        let charge = spec
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { id, entries, .. } if id == "menu:charge" => Some(entries),
                _ => None,
            })
            .expect("charge submenu");
        assert!(charge.iter().any(|entry| matches!(
            entry,
            MenuEntry::Check { id, checked: true, .. } if id == "battery:Office"
        )));
        assert!(charge.iter().any(|entry| matches!(
            entry,
            MenuEntry::Check { id, checked: true, .. } if id == "battery:once:off"
        )));

        let display = spec
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { id, entries, .. } if id == "menu:display" => Some(entries),
                _ => None,
            })
            .expect("display submenu");
        assert!(display.iter().any(|entry| matches!(
            entry,
            MenuEntry::Check { id, checked: true, .. } if id == "eyecare:off"
        )));
        assert!(display.iter().any(|entry| matches!(
            entry,
            MenuEntry::Check { id, checked: false, .. } if id == "touchscreen:on"
        )));
        assert!(spec.iter().any(|entry| matches!(
            entry,
            MenuEntry::Item { id, .. } if id == "update_install"
        )));
    }

    #[test]
    fn menu_spec_hides_update_item_when_latest() {
        let mut value = sample_state_json();
        value["settings"]["updates"] = json!({ "status": "latest", "latestVersion": "3.3.0" });
        let state = TrayState::from_json(&value);
        assert!(!state.update_available);
        assert!(
            !menu_spec(&state)
                .iter()
                .any(|entry| matches!(entry, MenuEntry::Item { id, .. } if id == "update_install"))
        );
    }

    #[test]
    fn menu_spec_hides_controls_missing_from_capabilities() {
        let mut value = sample_state_json();
        value["capabilities"] = json!({
            "performanceModeList": [],
            "chargeLimit": false,
            "oneTimeCharge": false,
            "backlight": false,
            "backlightTimeout": false,
            "fnLock": false,
            "eyeCare": false,
            "touchscreen": false
        });
        let state = TrayState::from_json(&value);
        let spec = menu_spec(&state);
        assert!(state.performance_modes.is_empty());
        assert!(!spec.iter().any(|entry| matches!(entry, MenuEntry::Submenu { id, .. } if id == "menu:performance")));
        assert!(!spec.iter().any(|entry| matches!(entry, MenuEntry::Submenu { id, .. } if id == "menu:charge")));
        let display = spec
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { id, entries, .. } if id == "menu:display" => Some(entries),
                _ => None,
            })
            .expect("display submenu");
        assert!(!display.iter().any(|entry| matches!(entry, MenuEntry::Check { id, .. } if id.starts_with("eyecare:"))));
        assert!(!display.iter().any(|entry| matches!(entry, MenuEntry::Submenu { id, .. } if id == "menu:eye_temperature")));
        assert!(!display.iter().any(|entry| matches!(entry, MenuEntry::Check { id, .. } if id.starts_with("touchscreen:"))));
        let keyboard = spec
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { id, entries, .. } if id == "menu:keyboard" => Some(entries),
                _ => None,
            })
            .expect("keyboard submenu");
        assert!(!keyboard.iter().any(|entry| matches!(entry, MenuEntry::Check { id, .. } if id.starts_with("backlight:") || id.starts_with("backlight_timeout:") || id.starts_with("fnlock:"))));
        assert!(keyboard.iter().any(|entry| matches!(entry, MenuEntry::Check { id, .. } if id.starts_with("winkey:"))));

        let partial = sample_state_json();
        let mut partial = partial;
        partial["capabilities"] = json!({ "performanceModeList": ["Smart", "Performance"], "chargeLimit": true, "oneTimeCharge": false, "backlight": true, "backlightTimeout": true, "fnLock": true, "eyeCare": true, "touchscreen": false });
        let spec = menu_spec(&TrayState::from_json(&partial));
        let perf = spec
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { id, entries, .. } if id == "menu:performance" => Some(entries),
                _ => None,
            })
            .expect("performance submenu");
        assert!(perf.iter().any(|entry| matches!(entry, MenuEntry::Check { id, .. } if id == "perf:Performance")));
        assert!(!perf.iter().any(|entry| matches!(entry, MenuEntry::Check { id, .. } if id == "perf:Hunter")));
    }

    #[test]
    fn commands_for_actions_map_to_backend_contract() {
        let state = TrayState::from_json(&sample_state_json());
        let commands =
            command_for_action(&TrayAction::SetPerformance(PerformanceMode::Smart), &state);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].command, "power.set_performance_mode");
        assert_eq!(commands[0].value, json!("Smart"));

        let commands = command_for_action(&TrayAction::CycleRefreshRate, &state);
        assert_eq!(commands[0].command, "display.set_refresh_rate");
        assert_eq!(commands[0].value, json!(120));

        let commands = command_for_action(
            &TrayAction::SetKeepAwake {
                enabled: false,
                minutes: 0,
            },
            &state,
        );
        assert_eq!(commands[0].command, "display.set_keep_awake");
        assert_eq!(
            commands[0].value,
            json!({ "enabled": false, "minutes": 60, "stopOnUnplug": false })
        );

        let commands = command_for_action(&TrayAction::SetKeepAwakeStopOnUnplug(true), &state);
        assert_eq!(
            commands[0].value,
            json!({ "enabled": true, "minutes": 60, "stopOnUnplug": true })
        );

        let commands = command_for_action(&TrayAction::SetRefreshAuto(true), &state);
        assert_eq!(commands[0].command, "display.set_refresh_rules");
        assert_eq!(commands[0].value, json!({ "auto": true }));

        let commands = command_for_action(
            &TrayAction::SetBatteryMode(BatteryProtectionMode::Home),
            &state,
        );
        assert_eq!(commands[0].command, "power.set_battery_mode");
        assert_eq!(commands[0].value, json!("Home"));

        assert!(command_for_action(&TrayAction::Open, &state).is_empty());
        assert!(command_for_action(&TrayAction::Quit, &state).is_empty());
        assert!(command_for_action(&TrayAction::OpenLog, &state).is_empty());
    }

    #[test]
    fn refresh_rate_after_action_applies_only_when_power_line_matches() {
        let state = TrayState::from_json(&sample_state_json());
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetRefreshAuto(true), &state, true),
            Some(120)
        );
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetRefreshAuto(true), &state, false),
            Some(60)
        );
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetBatteryRefreshRate(60), &state, false),
            Some(60)
        );
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetBatteryRefreshRate(60), &state, true),
            None
        );
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetAcRefreshRate(120), &state, true),
            Some(120)
        );
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetAcRefreshRate(120), &state, false),
            None
        );
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetSkipFullscreen(true), &state, true),
            None
        );
        let mut auto_off = state;
        auto_off.refresh_auto = false;
        assert_eq!(
            refresh_rate_after_action(&TrayAction::SetAcRefreshRate(120), &auto_off, true),
            None
        );
    }
}

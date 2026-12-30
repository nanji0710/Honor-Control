#![allow(dead_code)]
//! Persistent preferences under HKCU\Software\HonorMagicBookHelper.
//!
//! Uses the shared registry key layout of the C# release so settings and
//! privileged protocols survive an upgrade to the Rust build.

use honor_core::settings::keys;
use honor_platform::SettingsStore;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Preferences {
    pub theme: String,
    pub language: String,
    pub placement: String,
    pub topmost: bool,
    pub notifications: bool,
    pub performance_mode: String,
    pub battery_mode: String,
    pub overview_tiles: Option<String>,
}

fn normalized(value: Option<String>, allowed: &[&str], fallback: &str) -> String {
    match value {
        Some(v) if allowed.iter().any(|item| item.eq_ignore_ascii_case(&v)) => v,
        _ => fallback.to_string(),
    }
}

pub fn read_preferences() -> Preferences {
    let Ok(store) = SettingsStore::open() else {
        return Preferences::default();
    };

    let theme = normalized(store.read_string(keys::THEME_MODE).ok().flatten(), &["System", "Dark", "Light"], "System");
    let language = normalized(
        store.read_string(keys::INTERFACE_LANGUAGE).ok().flatten(),
        &["English", "Russian", "Chinese"],
        "",
    );
    let placement = normalized(
        store.read_string(keys::CONTROL_PANEL_PLACEMENT).ok().flatten(),
        &["Docked", "Floating", "DockedLeft"],
        "Docked",
    );
    let topmost = store.read_u32(keys::CONTROL_PANEL_TOP_MOST).ok().flatten().map(|v| v != 0).unwrap_or(true);
    let notifications = store
        .read_u32(keys::NOTIFICATIONS_ENABLED)
        .ok()
        .flatten()
        .map(|v| v != 0)
        .unwrap_or(true);

    let hunter = store.read_u32(keys::HUNTER_MODE_ACTIVE).ok().flatten().unwrap_or(0) != 0;
    let performance = store.read_u32(keys::PERFORMANCE_MODE_ACTIVE).ok().flatten().unwrap_or(0) != 0;
    let performance_mode = if hunter {
        "Hunter"
    } else if performance {
        "Performance"
    } else {
        "Smart"
    }
    .to_string();

    let battery_mode = normalized(
        store.read_string(keys::BATTERY_PROTECTION).ok().flatten(),
        &["Disabled", "Home", "Office", "Travel"],
        "Disabled",
    );

    let overview_tiles = store.read_string(keys::OVERVIEW_TILES).ok().flatten();

    Preferences {
        theme,
        language,
        placement,
        topmost,
        notifications,
        performance_mode,
        battery_mode,
        overview_tiles,
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: "System".into(),
            language: String::new(),
            placement: "Docked".into(),
            topmost: true,
            notifications: true,
            performance_mode: "Smart".into(),
            battery_mode: "Disabled".into(),
            overview_tiles: None,
        }
    }
}

pub fn set_theme(value: &str) -> Result<(), String> {
    let Some(mode) = ["System", "Dark", "Light"]
        .into_iter()
        .find(|mode| mode.eq_ignore_ascii_case(value))
    else {
        return Err(format!("invalid theme mode: {value}"));
    };
    SettingsStore::open()
        .and_then(|s| s.write_string(keys::THEME_MODE, mode))
        .map_err(|e| e.to_string())
}

pub fn set_language(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return SettingsStore::open()
            .and_then(|s| s.delete(keys::INTERFACE_LANGUAGE))
            .map_err(|e| e.to_string());
    }
    let Some(locale) = ["English", "Russian", "Chinese"]
        .into_iter()
        .find(|item| item.eq_ignore_ascii_case(value))
    else {
        return Err(format!("invalid language: {value}"));
    };
    SettingsStore::open()
        .and_then(|s| s.write_string(keys::INTERFACE_LANGUAGE, locale))
        .map_err(|e| e.to_string())
}

pub fn set_placement(value: &str) -> Result<(), String> {
    let Some(placement) = ["Docked", "Floating", "DockedLeft"]
        .into_iter()
        .find(|item| item.eq_ignore_ascii_case(value))
    else {
        return Err(format!("invalid placement: {value}"));
    };
    SettingsStore::open()
        .and_then(|s| s.write_string(keys::CONTROL_PANEL_PLACEMENT, placement))
        .map_err(|e| e.to_string())
}

pub fn set_topmost(value: bool) -> Result<(), String> {
    SettingsStore::open()
        .and_then(|s| s.write_u32(keys::CONTROL_PANEL_TOP_MOST, u32::from(value)))
        .map_err(|e| e.to_string())
}

pub fn set_notifications(value: bool) -> Result<(), String> {
    SettingsStore::open()
        .and_then(|s| s.write_u32(keys::NOTIFICATIONS_ENABLED, u32::from(value)))
        .map_err(|e| e.to_string())
}

pub fn set_overview_tiles(value: &str) -> Result<(), String> {
    SettingsStore::open()
        .and_then(|s| s.write_string(keys::OVERVIEW_TILES, value))
        .map_err(|e| e.to_string())
}

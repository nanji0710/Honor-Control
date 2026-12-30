//! Settings schema keys and enum/string codecs shared with the existing C# version.
//!
//! The registry stores enums by their C# enum names (for example `"Docked"`, `"Home"`)
//! and booleans as DWORD 0/1. The codecs here are case-insensitive on read and produce
//! the canonical C# names on write, so a Rust build and an installed C# build can share
//! `HKCU\Software\HonorMagicBookHelper` across an upgrade.

use serde::{Deserialize, Serialize};

pub use crate::battery::BatteryProtectionMode;
pub use crate::fan::FanNoiseMode;
pub use crate::performance::{GpuMode, PerformanceMode, WindowsPowerMode};

pub const REGISTRY_PATH: &str = r"Software\HonorMagicBookHelper";

pub const TASK_NAME: &str = "Honor MagicBook Helper Privileged Hardware";
pub const TASK_ARGUMENT: &str = "--run-pending-hardware-command";
pub const TASK_VERSION: u32 = 2;

/// Known value names under HKCU\Software\HonorMagicBookHelper.
pub mod keys {
    // Privileged command slot and result.
    pub const PENDING_HARDWARE_COMMAND: &str = "PendingHardwareCommand";
    pub const PENDING_HARDWARE_COMMAND_STAMP: &str = "PendingHardwareCommandStamp";
    pub const HARDWARE_COMMAND_RESULT: &str = "HardwareCommandResult";
    pub const PRIVILEGED_TASK_VERSION: &str = "PrivilegedTaskVersion";
    pub const LAST_CHARGER_WATTS: &str = "LastChargerWatts";
    pub const CURRENT_STATE_REVISION: &str = "CurrentStateRevision";

    // Sensors and overview.
    pub const SENSOR_SNAPSHOT: &str = "SensorSnapshot";
    pub const OVERVIEW_TILES: &str = "OverviewTiles";

    // Performance and GPU.
    pub const PERFORMANCE_MODE_ACTIVE: &str = "PerformanceModeActive";
    pub const PREFERRED_PERFORMANCE_MODE: &str = "PreferredPerformanceModeActive";
    pub const HUNTER_MODE_ACTIVE: &str = "HunterModeActive";
    pub const GPU_MODE_PENDING: &str = "GpuModePending";
    pub const GPU_OVERCLOCK_ENABLED: &str = "GpuOverclockEnabled";
    pub const GPU_OVERCLOCK_CORE: &str = "GpuOverclockCoreOffset";
    pub const GPU_OVERCLOCK_MEMORY: &str = "GpuOverclockMemoryOffset";
    pub const PERFORMANCE_TUNING_VALUES: &str = "PerformanceTuningValues";
    pub const CPU_POWER_TUNING_VALUES: &str = "CpuPowerTuningValues";

    // Fan.
    pub const FAN_NOISE_MODE: &str = "FanNoiseMode";
    pub const FAN_LEVEL: &str = "FanLevel";

    // Battery protection.
    pub const BATTERY_PROTECTION: &str = "BatteryProtectionMode";
    pub const PREFERRED_BATTERY_PROTECTION: &str = "PreferredBatteryProtectionMode";
    pub const ONE_TIME_FULL_CHARGE_RESTORE: &str = "OneTimeFullChargeRestoreMode";
    pub const ONE_TIME_FULL_CHARGE_BOOT_STAMP: &str = "OneTimeFullChargeBootStamp";

    // Keyboard and lid.
    pub const KEYBOARD_BACKLIGHT: &str = "KeyboardBacklightLevel";
    pub const PREFERRED_KEYBOARD_BACKLIGHT: &str = "PreferredKeyboardBacklightLevel";
    pub const KEYBOARD_BACKLIGHT_TIMEOUT: &str = "KeyboardBacklightTimeout";
    pub const FN_LOCK: &str = "FnLockMode";
    pub const PREFERRED_FN_LOCK: &str = "PreferredFnLockMode";
    pub const FN_LOCK_SUPPORTED: &str = "FnLockSupported";
    pub const LID_OPEN_POWER_ON: &str = "LidOpenPowerOn";
    pub const LID_OPEN_POWER_ON_SUPPORTED: &str = "LidOpenPowerOnSupported";
    pub const BACKLIGHT_SCHEDULE_ENABLED: &str = "BacklightScheduleEnabled";
    pub const BACKLIGHT_ON_HOUR: &str = "BacklightOnHour";
    pub const BACKLIGHT_OFF_HOUR: &str = "BacklightOffHour";
    pub const BACKLIGHT_SCHEDULE_LEVEL: &str = "BacklightScheduleLevel";
    pub const WIN_KEY_LOCK_MODE: &str = "WinKeyLockMode";
    pub const WIN_KEY_LAST_DISABLED_MODE: &str = "WinKeyLastDisabledMode";
    pub const WIN_KEY_TOGGLE_SHORTCUT_ENABLED: &str = "WinKeyToggleShortcutEnabled";
    pub const HOTKEY_BINDING_PREFIX: &str = "Hotkey.";

    // Touchpad.
    pub const TOUCHPAD_HAPTICS: &str = "TouchpadHapticsLevel";
    pub const TOUCHPAD_PRESSURE: &str = "TouchpadPressureSensitivity";
    pub const TOUCHPAD_EDGE_GESTURE_PREFIX: &str = "TouchpadEdgeGesture.";

    // Display, refresh rate, eye care.
    pub const REFRESH_RATE_SWITCH: &str = "RefreshRateSwitch";
    pub const BATTERY_REFRESH_RATE: &str = "BatteryRefreshRate";
    pub const AC_REFRESH_RATE: &str = "AcRefreshRate";
    pub const SKIP_REFRESH_RATE_IN_FULL_SCREEN: &str = "SkipRefreshRateInFullScreen";
    pub const EXTERNAL_BRIGHTNESS_SYNC: &str = "ExternalBrightnessSync";
    pub const EYE_CARE_ENABLED: &str = "EyeCareEnabled";
    pub const EYE_CARE_TEMPERATURE: &str = "EyeCareTemperature";
    pub const EYE_CARE_SCHEDULE_ENABLED: &str = "EyeCareScheduleEnabled";
    pub const EYE_CARE_SCHEDULE_MODE: &str = "EyeCareScheduleMode";
    pub const EYE_CARE_ON_HOUR: &str = "EyeCareOnHour";
    pub const EYE_CARE_OFF_HOUR: &str = "EyeCareOffHour";
    pub const EYE_CARE_NATURAL_LIGHT: &str = "EyeCareNaturalLight";
    pub const EYE_CARE_COLOR_MODE: &str = "EyeCareColorMode";
    pub const EYE_CARE_COLOR_SPACE: &str = "EyeCareColorSpace";

    // Windows power mode binding and keep-awake.
    pub const WINDOWS_POWER_MODE_AUTO_SWITCH: &str = "WindowsPowerModeAutoSwitch";
    pub const WINDOWS_POWER_MODE_ON_BATTERY: &str = "WindowsPowerModeOnBattery";
    pub const WINDOWS_POWER_MODE_ON_AC: &str = "WindowsPowerModeOnAc";
    pub const WINDOWS_POWER_MODE_BEFORE_PERFORMANCE: &str = "WindowsPowerModeBeforePerformance";
    pub const KEEP_AWAKE_DURATION: &str = "KeepAwakeDuration";
    pub const KEEP_AWAKE_STOP_ON_UNPLUG: &str = "KeepAwakeStopOnUnplug";

    // Alerts, services and audio.
    pub const LOW_BATTERY_ALERT_ENABLED: &str = "LowBatteryAlertEnabled";
    pub const LOW_BATTERY_ALERT_PERCENT: &str = "LowBatteryAlertPercent";
    pub const LOW_POWER_CHARGER_ALERT_ENABLED: &str = "LowPowerChargerAlertEnabled";
    pub const CALL_NOISE_REDUCTION_PREFERRED: &str = "CallNoiseReductionPreferred";
    pub const HONOR_SERVICE_ACTION_RESULT: &str = "HonorServiceActionResult";
    pub const HONOR_SERVICE_START_STATE: &str = "HonorServiceStartState";
    pub const HONOR_CORE_SERVICES_DISABLED: &str = "HonorCoreServicesDisabled";
    pub const HONOR_SECURITY_SERVICES_DISABLED: &str = "HonorSecurityServicesDisabled";
    pub const HONOR_CORE_SERVICES_CHANGED: &str = "HonorCoreServicesChanged";
    pub const HONOR_SECURITY_SERVICES_CHANGED: &str = "HonorSecurityServicesChanged";

    // Appearance, window, startup, notifications, wallpaper.
    pub const THEME_MODE: &str = "ThemeMode";
    pub const INTERFACE_LANGUAGE: &str = "InterfaceLanguage";
    pub const CONTROL_PANEL_PLACEMENT: &str = "ControlPanelPlacement";
    pub const CONTROL_PANEL_TOP_MOST: &str = "ControlPanelTopMost";
    pub const CONTROL_PANEL_BOUNDS: &str = "ControlPanelBounds";
    pub const NOTIFICATIONS_ENABLED: &str = "NotificationsEnabled";
    pub const FUNCTION_HOTKEYS_ENABLED: &str = "FunctionHotkeysEnabled";
    pub const STARTUP_DEFAULT_APPLIED: &str = "StartupDefaultApplied";
    pub const WALLPAPER_SYNC: &str = "WallpaperSync";
    pub const WALLPAPER_LIGHT: &str = "WallpaperLight";
    pub const WALLPAPER_DARK: &str = "WallpaperDark";
}

// ---------------------------------------------------------------------------
// Enumerations
// ---------------------------------------------------------------------------

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "PascalCase")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                let text = text.trim();
                if text.is_empty() {
                    return None;
                }
                Self::ALL
                    .iter()
                    .copied()
                    .find(|value| value.as_str().eq_ignore_ascii_case(text))
            }
        }
    };
}

macro_rules! numeric_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $num:expr => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[repr(i32)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "PascalCase")]
        pub enum $name { $($variant = $num),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn raw(self) -> i32 {
                self as i32
            }

            pub fn from_raw(raw: i32) -> Option<Self> {
                match raw { $($num => Some(Self::$variant),)+ _ => None }
            }

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                let text = text.trim();
                if text.is_empty() {
                    return None;
                }
                if let Ok(raw) = text.parse::<i32>() {
                    return Self::from_raw(raw);
                }
                Self::ALL
                    .iter()
                    .copied()
                    .find(|value| value.as_str().eq_ignore_ascii_case(text))
            }
        }
    };
}

string_enum!(AppThemeMode {
    System => "System",
    Dark => "Dark",
    Light => "Light",
});

impl Default for AppThemeMode {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum AppLanguage {
    English,
    Russian,
    Chinese,
}

impl AppLanguage {
    pub const ALL: &'static [Self] = &[Self::English, Self::Russian, Self::Chinese];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Russian => "Russian",
            Self::Chinese => "Chinese",
        }
    }

    /// Accepts the setting enum names and the common two-letter locale codes.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "english" | "en" | "en-us" | "en-gb" | "en_us" | "en_gb" => Some(Self::English),
            "russian" | "ru" | "ru-ru" | "ru_ru" => Some(Self::Russian),
            "chinese" | "zh" | "zh-cn" | "zh_cn" | "zh-tw" | "zh_tw" | "zh-hans" | "zh_cn_x" => {
                Some(Self::Chinese)
            }
            _ => None,
        }
    }
}

impl Default for AppLanguage {
    fn default() -> Self {
        Self::English
    }
}

string_enum!(ControlPanelPlacement {
    Docked => "Docked",
    Floating => "Floating",
    DockedLeft => "DockedLeft",
});

impl Default for ControlPanelPlacement {
    fn default() -> Self {
        Self::Docked
    }
}

numeric_enum!(FnLockMode {
    Multimedia = 1 => "Multimedia",
    FunctionKeys = 2 => "FunctionKeys",
});

numeric_enum!(KeyboardBacklightLevel {
    Off = 0 => "Off",
    Low = 1 => "Low",
    High = 2 => "High",
});

impl KeyboardBacklightLevel {
    /// Raw EC `0x1306` backlight mode: 0x02 off, 0x03 low, 0x04 high.
    pub fn raw_mode(self) -> i32 {
        match self {
            Self::Off => 0x02,
            Self::Low => 0x03,
            Self::High => 0x04,
        }
    }

    pub fn from_raw_mode(raw: i32) -> Option<Self> {
        match raw {
            0x02 => Some(Self::Off),
            0x03 => Some(Self::Low),
            0x04 => Some(Self::High),
            _ => None,
        }
    }

    /// EC write timeout clamp: values above 300 s are clamped on write, not on read.
    pub fn clamp_timeout(seconds: u16) -> u16 {
        seconds.min(MAX_BACKLIGHT_TIMEOUT_SECONDS)
    }

    /// Fallback brightness when the EC rejects the level with error code 1.
    pub fn fallback_for_error(self, error_code: i32) -> Option<(u8, u8)> {
        if error_code != 1 {
            return None;
        }
        let brightness = match self {
            Self::Off => 0,
            Self::Low => 50,
            Self::High => 100,
        };
        Some((0x10, brightness))
    }
}

pub const MAX_BACKLIGHT_TIMEOUT_SECONDS: u16 = 300;

numeric_enum!(TouchpadHapticsLevel {
    Low = 0 => "Low",
    Medium = 1 => "Medium",
    High = 2 => "High",
});

numeric_enum!(TouchpadPressureSensitivity {
    Low = 0 => "Low",
    High = 1 => "High",
});

numeric_enum!(TouchpadEdgeGesture {
    Brightness = 0x07 => "Brightness",
    Volume = 0x08 => "Volume",
    ControlCenter = 0x09 => "ControlCenter",
    WindowCorners = 0x0A => "WindowCorners",
});

numeric_enum!(EyeCareTemperature {
    Cool = 0 => "Cool",
    Standard = 1 => "Standard",
    Warm = 2 => "Warm",
});

numeric_enum!(EyeCareColorMode {
    Off = 0 => "Off",
    Ebook = 1 => "Ebook",
    Comfort = 2 => "Comfort",
});

numeric_enum!(EyeCareColorSpace {
    Native = 0 => "Native",
    Srgb = 1 => "Srgb",
    P3 = 2 => "P3",
    CinemaD65 = 3 => "CinemaD65",
    CinemaDci = 4 => "CinemaDci",
    GraphicDesign = 5 => "GraphicDesign",
    Hdtv = 6 => "Hdtv",
    Sdtv = 7 => "Sdtv",
    Sdtv9300 = 8 => "Sdtv9300",
    SdtvPal = 9 => "SdtvPal",
    PhotographyPrinting = 10 => "PhotographyPrinting",
    GamePro = 11 => "GamePro",
    MagicP3 = 12 => "MagicP3",
    MagicVivid = 13 => "MagicVivid",
});

numeric_enum!(KeepAwakeDuration {
    Indefinite = 0 => "Indefinite",
    Minutes30 = 30 => "Minutes30",
    Minutes60 = 60 => "Minutes60",
    Minutes120 = 120 => "Minutes120",
});

numeric_enum!(MicrophoneScene {
    Single = 2 => "Single",
    Group = 3 => "Group",
    Ambient = 19 => "Ambient",
});

numeric_enum!(AudioProfile {
    Smart = 0 => "Smart",
    Movie = 1 => "Movie",
    Music = 2 => "Music",
    Game = 3 => "Game",
    Call = 4 => "Call",
});

string_enum!(HotkeyKey {
    F7 => "F7",
    F8 => "F8",
    F10 => "F10",
    F12 => "F12",
    FnR => "FnR",
    Yoyo => "Yoyo",
});

string_enum!(HotkeyAction {
    None => "None",
    MicMute => "MicMute",
    Camera => "Camera",
    Screenshot => "Screenshot",
    ControlPanel => "ControlPanel",
    RefreshRate => "RefreshRate",
    PerformanceMode => "PerformanceMode",
    EyeCare => "EyeCare",
    BrightnessUp => "BrightnessUp",
    BrightnessDown => "BrightnessDown",
    BacklightCycle => "BacklightCycle",
    Touchscreen => "Touchscreen",
    VolumeUp => "VolumeUp",
    VolumeDown => "VolumeDown",
    VolumeMute => "VolumeMute",
    PlayPause => "PlayPause",
    NextTrack => "NextTrack",
    PreviousTrack => "PreviousTrack",
    LockScreen => "LockScreen",
    ScreenOff => "ScreenOff",
    Calculator => "Calculator",
    SystemTheme => "SystemTheme",
    KeepAwake => "KeepAwake",
    WinKeyLock => "WinKeyLock",
});

string_enum!(WinKeyLockMode {
    Normal => "Normal",
    BlockStandalone => "BlockStandalone",
    BlockAll => "BlockAll",
});

/// The action a key keeps while no other one is stored.
pub fn default_hotkey_action(key: HotkeyKey) -> HotkeyAction {
    match key {
        HotkeyKey::F7 => HotkeyAction::MicMute,
        HotkeyKey::F8 => HotkeyAction::Camera,
        HotkeyKey::F10 => HotkeyAction::ControlPanel,
        HotkeyKey::F12 => HotkeyAction::Screenshot,
        HotkeyKey::FnR => HotkeyAction::RefreshRate,
        HotkeyKey::Yoyo => HotkeyAction::ControlPanel,
    }
}

/// The registry value name for a remappable function key (`Hotkey.<Key>`).
pub fn hotkey_binding_key(key: HotkeyKey) -> String {
    format!("{}{}", keys::HOTKEY_BINDING_PREFIX, key.as_str())
}

/// The registry value name for a touchpad edge gesture (`TouchpadEdgeGesture.<Gesture>`).
pub fn touchpad_edge_gesture_key(gesture: TouchpadEdgeGesture) -> String {
    format!("{}{}", keys::TOUCHPAD_EDGE_GESTURE_PREFIX, gesture.as_str())
}

// ---------------------------------------------------------------------------
// Setting codec trait and generic helpers
// ---------------------------------------------------------------------------

/// String codec for settings stored as C# enum names.
pub trait SettingCodec: Sized + Copy {
    fn parse_setting(text: &str) -> Option<Self>;
    fn setting_name(self) -> &'static str;
}

macro_rules! impl_setting_codec {
    ($($name:ty),+ $(,)?) => {
        $(impl SettingCodec for $name {
            fn parse_setting(text: &str) -> Option<Self> {
                Self::parse(text)
            }

            fn setting_name(self) -> &'static str {
                self.as_str()
            }
        })+
    };
}

impl_setting_codec!(
    AppThemeMode,
    AppLanguage,
    ControlPanelPlacement,
    FnLockMode,
    KeyboardBacklightLevel,
    TouchpadHapticsLevel,
    TouchpadPressureSensitivity,
    TouchpadEdgeGesture,
    EyeCareTemperature,
    EyeCareColorMode,
    EyeCareColorSpace,
    KeepAwakeDuration,
    MicrophoneScene,
    AudioProfile,
    HotkeyKey,
    HotkeyAction,
    WinKeyLockMode,
    BatteryProtectionMode,
    WindowsPowerMode,
    FanNoiseMode,
);

pub fn parse_setting<T: SettingCodec>(value: Option<&str>) -> Option<T> {
    value.and_then(T::parse_setting)
}

pub fn encode_setting<T: SettingCodec>(value: T) -> &'static str {
    value.setting_name()
}

// ---------------------------------------------------------------------------
// Defaults and typed decode helpers
// ---------------------------------------------------------------------------

/// Defaults applied when a value is absent or unreadable (see `HardwareSettings.cs`).
pub mod defaults {
    use super::*;

    pub const THEME_MODE: AppThemeMode = AppThemeMode::System;
    pub const CONTROL_PANEL_PLACEMENT: ControlPanelPlacement = ControlPanelPlacement::Docked;
    pub const CONTROL_PANEL_TOP_MOST: bool = true;
    pub const NOTIFICATIONS_ENABLED: bool = true;
    pub const FUNCTION_HOTKEYS_ENABLED: bool = true;
    pub const STARTUP_DEFAULT_APPLIED: bool = false;
    pub const WALLPAPER_SYNC: bool = false;
    pub const EYE_CARE_ENABLED: bool = false;
    pub const EYE_CARE_TEMPERATURE: EyeCareTemperature = EyeCareTemperature::Standard;
    pub const EYE_CARE_SCHEDULE_ENABLED: bool = false;
    pub const EYE_CARE_ON_HOUR: u8 = 19;
    pub const EYE_CARE_OFF_HOUR: u8 = 7;
    pub const EYE_CARE_NATURAL_LIGHT: bool = false;
    pub const EYE_CARE_COLOR_MODE: EyeCareColorMode = EyeCareColorMode::Off;
    pub const EYE_CARE_COLOR_SPACE: EyeCareColorSpace = EyeCareColorSpace::Native;
    pub const BACKLIGHT_SCHEDULE_ENABLED: bool = false;
    pub const BACKLIGHT_ON_HOUR: u8 = 18;
    pub const BACKLIGHT_OFF_HOUR: u8 = 6;
    pub const BACKLIGHT_SCHEDULE_LEVEL: KeyboardBacklightLevel = KeyboardBacklightLevel::Low;
    pub const KEYBOARD_BACKLIGHT_TIMEOUT: u16 = 60;
    pub const REFRESH_RATE_SWITCH: bool = false;
    pub const BATTERY_REFRESH_RATE: u32 = 60;
    pub const AC_REFRESH_RATE: u32 = 120;
    pub const SKIP_REFRESH_RATE_IN_FULL_SCREEN: bool = true;
    pub const EXTERNAL_BRIGHTNESS_SYNC: bool = false;
    pub const KEEP_AWAKE_DURATION: KeepAwakeDuration = KeepAwakeDuration::Indefinite;
    pub const KEEP_AWAKE_STOP_ON_UNPLUG: bool = true;
    pub const WINDOWS_POWER_MODE_AUTO_SWITCH: bool = false;
    pub const WINDOWS_POWER_MODE_ON_BATTERY: WindowsPowerMode = WindowsPowerMode::BestPowerEfficiency;
    pub const WINDOWS_POWER_MODE_ON_AC: WindowsPowerMode = WindowsPowerMode::Balanced;
    pub const LOW_BATTERY_ALERT_ENABLED: bool = false;
    pub const LOW_BATTERY_ALERT_PERCENT: u8 = 20;
    pub const LOW_POWER_CHARGER_ALERT_ENABLED: bool = false;
    pub const WIN_KEY_LOCK_MODE: WinKeyLockMode = WinKeyLockMode::Normal;
    pub const WIN_KEY_LAST_DISABLED_MODE: WinKeyLockMode = WinKeyLockMode::BlockAll;
    pub const WIN_KEY_TOGGLE_SHORTCUT_ENABLED: bool = true;
    pub const PRIVILEGED_TASK_VERSION: i32 = 0;
    pub const CURRENT_STATE_REVISION: i32 = 0;
}

/// Typed readers with the exact fallback rules of `HardwareSettings`.
pub mod codec {
    use super::*;

    // --- Booleans (DWORD 0/1) ---

    /// Absent or nonzero is true (`ReadInt(name) is not { } value || value != 0`).
    pub fn decode_bool_default_true(raw: Option<i32>) -> bool {
        raw.is_none_or(|value| value != 0)
    }

    /// Only a stored nonzero value is true.
    pub fn decode_bool_default_false(raw: Option<i32>) -> bool {
        matches!(raw, Some(value) if value != 0)
    }

    pub fn decode_optional_bool(raw: Option<i32>) -> Option<bool> {
        raw.map(|value| value != 0)
    }

    pub fn encode_bool(value: bool) -> i32 {
        i32::from(value)
    }

    pub fn notifications_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_true(raw)
    }

    pub fn function_hotkeys_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_true(raw)
    }

    pub fn control_panel_topmost(raw: Option<i32>) -> bool {
        decode_bool_default_true(raw)
    }

    pub fn skip_refresh_rate_in_full_screen(raw: Option<i32>) -> bool {
        decode_bool_default_true(raw)
    }

    pub fn win_key_toggle_shortcut_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_true(raw)
    }

    pub fn keep_awake_stop_on_unplug(raw: Option<i32>) -> bool {
        decode_bool_default_true(raw)
    }

    pub fn startup_default_applied(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn wallpaper_sync_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn eye_care_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn eye_care_schedule_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn eye_care_natural_light(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn refresh_rate_switch(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn external_brightness_sync(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn backlight_schedule_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn performance_mode_active(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn hunter_mode_active(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn preferred_performance_mode(raw: Option<i32>) -> Option<bool> {
        decode_optional_bool(raw)
    }

    pub fn gpu_overclock_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn windows_power_mode_auto_switch(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn low_battery_alert_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn low_power_charger_alert_enabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn honor_core_services_disabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    pub fn honor_security_services_disabled(raw: Option<i32>) -> bool {
        decode_bool_default_false(raw)
    }

    // --- Enumerations ---

    pub fn theme_mode(raw: Option<&str>) -> AppThemeMode {
        parse_setting(raw).unwrap_or(defaults::THEME_MODE)
    }

    pub fn interface_language(raw: Option<&str>) -> Option<AppLanguage> {
        parse_setting(raw)
    }

    pub fn control_panel_placement(raw: Option<&str>) -> ControlPanelPlacement {
        parse_setting(raw).unwrap_or(defaults::CONTROL_PANEL_PLACEMENT)
    }

    pub fn battery_protection(raw: Option<&str>) -> Option<BatteryProtectionMode> {
        parse_setting(raw)
    }

    pub fn preferred_battery_protection(raw: Option<&str>) -> Option<BatteryProtectionMode> {
        parse_setting(raw)
    }

    pub fn one_time_full_charge_restore(raw: Option<&str>) -> Option<BatteryProtectionMode> {
        parse_setting(raw)
    }

    pub fn keyboard_backlight(raw: Option<&str>) -> Option<KeyboardBacklightLevel> {
        parse_setting(raw)
    }

    pub fn preferred_keyboard_backlight(raw: Option<&str>) -> Option<KeyboardBacklightLevel> {
        parse_setting(raw)
    }

    /// The schedule never turns the backlight on at Off; Off is replaced with Low.
    pub fn backlight_schedule_level(raw: Option<&str>) -> KeyboardBacklightLevel {
        match parse_setting::<KeyboardBacklightLevel>(raw) {
            Some(level) if level != KeyboardBacklightLevel::Off => level,
            _ => defaults::BACKLIGHT_SCHEDULE_LEVEL,
        }
    }

    pub fn encode_backlight_schedule_level(level: KeyboardBacklightLevel) -> KeyboardBacklightLevel {
        if level == KeyboardBacklightLevel::Off {
            KeyboardBacklightLevel::Low
        } else {
            level
        }
    }

    pub fn fn_lock(raw: Option<&str>) -> Option<FnLockMode> {
        parse_setting(raw)
    }

    pub fn preferred_fn_lock(raw: Option<&str>) -> Option<FnLockMode> {
        parse_setting(raw)
    }

    pub fn fn_lock_supported(raw: Option<i32>) -> Option<bool> {
        decode_optional_bool(raw)
    }

    pub fn lid_open_power_on(raw: Option<i32>) -> Option<bool> {
        decode_optional_bool(raw)
    }

    pub fn lid_open_power_on_supported(raw: Option<i32>) -> Option<bool> {
        decode_optional_bool(raw)
    }

    pub fn eye_care_temperature(raw: Option<&str>) -> EyeCareTemperature {
        parse_setting(raw).unwrap_or(defaults::EYE_CARE_TEMPERATURE)
    }

    pub fn eye_care_color_mode(raw: Option<&str>) -> EyeCareColorMode {
        parse_setting(raw).unwrap_or(defaults::EYE_CARE_COLOR_MODE)
    }

    pub fn eye_care_color_space(raw: Option<&str>) -> EyeCareColorSpace {
        parse_setting(raw).unwrap_or(defaults::EYE_CARE_COLOR_SPACE)
    }

    pub fn touchpad_haptics(raw: Option<&str>) -> Option<TouchpadHapticsLevel> {
        parse_setting(raw)
    }

    pub fn touchpad_pressure(raw: Option<&str>) -> Option<TouchpadPressureSensitivity> {
        parse_setting(raw)
    }

    pub fn keep_awake_duration(raw: Option<&str>) -> KeepAwakeDuration {
        parse_setting(raw).unwrap_or(defaults::KEEP_AWAKE_DURATION)
    }

    pub fn win_key_lock_mode(raw: Option<&str>) -> WinKeyLockMode {
        parse_setting(raw).unwrap_or(defaults::WIN_KEY_LOCK_MODE)
    }

    /// Only `BlockStandalone` survives; everything else means the historical `BlockAll`.
    pub fn win_key_last_disabled_mode(raw: Option<&str>) -> WinKeyLockMode {
        match parse_setting::<WinKeyLockMode>(raw) {
            Some(WinKeyLockMode::BlockStandalone) => WinKeyLockMode::BlockStandalone,
            _ => WinKeyLockMode::BlockAll,
        }
    }

    pub fn encode_win_key_last_disabled_mode(mode: WinKeyLockMode) -> WinKeyLockMode {
        match mode {
            WinKeyLockMode::BlockStandalone => WinKeyLockMode::BlockStandalone,
            _ => WinKeyLockMode::BlockAll,
        }
    }

    pub fn gpu_mode_pending(raw: Option<i32>) -> Option<GpuMode> {
        match raw {
            Some(value) if (0..=2).contains(&value) => GpuMode::from_raw(value as u8),
            _ => None,
        }
    }

    pub fn fan_noise_mode(raw: Option<i32>) -> Option<FanNoiseMode> {
        raw.and_then(FanNoiseMode::from_raw)
    }

    pub fn performance_mode(performance_active: Option<i32>, hunter_active: Option<i32>) -> PerformanceMode {
        PerformanceMode::from_flags(
            performance_mode_active(performance_active),
            hunter_mode_active(hunter_active),
        )
    }

    pub fn windows_power_mode_on_battery(raw: Option<&str>) -> WindowsPowerMode {
        match parse_setting::<WindowsPowerMode>(raw) {
            Some(WindowsPowerMode::BestPowerEfficiency) => WindowsPowerMode::BestPowerEfficiency,
            Some(WindowsPowerMode::Balanced) => WindowsPowerMode::Balanced,
            Some(WindowsPowerMode::BestPerformance) => WindowsPowerMode::Balanced,
            None => defaults::WINDOWS_POWER_MODE_ON_BATTERY,
        }
    }

    pub fn encode_windows_power_mode_on_battery(mode: WindowsPowerMode) -> WindowsPowerMode {
        if mode == WindowsPowerMode::BestPerformance {
            WindowsPowerMode::Balanced
        } else {
            mode
        }
    }

    pub fn windows_power_mode_on_ac(raw: Option<&str>) -> WindowsPowerMode {
        parse_setting(raw).unwrap_or(defaults::WINDOWS_POWER_MODE_ON_AC)
    }

    pub fn windows_power_mode_before_performance(raw: Option<&str>) -> Option<WindowsPowerMode> {
        parse_setting::<WindowsPowerMode>(raw).filter(|mode| *mode != WindowsPowerMode::BestPerformance)
    }

    // --- Numbers, paths and text payloads ---

    pub fn wallpaper_path(raw: Option<&str>) -> Option<&str> {
        raw.filter(|path| !path.is_empty())
    }

    pub fn keyboard_backlight_timeout(raw: Option<i32>) -> u16 {
        match raw {
            Some(value) if (0..=u16::MAX as i32).contains(&value) => value as u16,
            _ => defaults::KEYBOARD_BACKLIGHT_TIMEOUT,
        }
    }

    pub fn has_stored_keyboard_backlight_timeout(raw: Option<i32>) -> bool {
        matches!(raw, Some(value) if (0..=u16::MAX as i32).contains(&value))
    }

    pub fn clamp_hour(value: i32) -> u8 {
        value.clamp(0, 23) as u8
    }

    /// Read values keep the stored hour unchanged, like the C# getter; use `clamp_hour`
    /// when persisting a choice.
    pub fn backlight_on_hour(raw: Option<i32>) -> i32 {
        raw.unwrap_or(defaults::BACKLIGHT_ON_HOUR as i32)
    }

    pub fn backlight_off_hour(raw: Option<i32>) -> i32 {
        raw.unwrap_or(defaults::BACKLIGHT_OFF_HOUR as i32)
    }

    pub fn eye_care_on_hour(raw: Option<i32>) -> i32 {
        raw.unwrap_or(defaults::EYE_CARE_ON_HOUR as i32)
    }

    pub fn eye_care_off_hour(raw: Option<i32>) -> i32 {
        raw.unwrap_or(defaults::EYE_CARE_OFF_HOUR as i32)
    }

    fn decode_refresh_rate(raw: Option<i32>, fallback: u32) -> u32 {
        match raw {
            Some(value) if value >= 0 => value as u32,
            _ => fallback,
        }
    }

    pub fn has_stored_battery_refresh_rate(raw: Option<i32>) -> bool {
        matches!(raw, Some(value) if value >= 0)
    }

    pub fn has_stored_ac_refresh_rate(raw: Option<i32>) -> bool {
        matches!(raw, Some(value) if value >= 0)
    }

    pub fn battery_refresh_rate(raw: Option<i32>) -> u32 {
        decode_refresh_rate(raw, defaults::BATTERY_REFRESH_RATE)
    }

    pub fn ac_refresh_rate(raw: Option<i32>) -> u32 {
        decode_refresh_rate(raw, defaults::AC_REFRESH_RATE)
    }

    pub fn gpu_overclock_core_offset(raw: Option<i32>) -> i32 {
        raw.unwrap_or(0)
    }

    pub fn gpu_overclock_memory_offset(raw: Option<i32>) -> i32 {
        raw.unwrap_or(0)
    }

    pub fn fan_level(raw: Option<i32>) -> Option<i32> {
        raw
    }

    pub fn low_battery_alert_percent(raw: Option<i32>) -> u8 {
        match raw {
            Some(value @ (15 | 20 | 25)) => value as u8,
            _ => defaults::LOW_BATTERY_ALERT_PERCENT,
        }
    }

    pub fn encode_low_battery_alert_percent(value: i32) -> u8 {
        match value {
            15 | 20 | 25 => value as u8,
            _ => defaults::LOW_BATTERY_ALERT_PERCENT,
        }
    }

    pub fn privileged_task_version(raw: Option<i32>) -> i32 {
        raw.unwrap_or(defaults::PRIVILEGED_TASK_VERSION)
    }

    pub fn current_state_revision(raw: Option<i32>) -> i32 {
        raw.unwrap_or(defaults::CURRENT_STATE_REVISION)
    }

    pub fn call_noise_reduction_preferred(raw: Option<i32>) -> Option<bool> {
        decode_optional_bool(raw)
    }

    pub fn encode_call_noise_reduction_preferred(value: Option<bool>) -> Option<i32> {
        value.map(encode_bool)
    }

    pub fn touchpad_edge_gesture(raw: Option<i32>) -> Option<bool> {
        decode_optional_bool(raw)
    }

    pub fn encode_touchpad_edge_gesture(value: Option<bool>) -> Option<i32> {
        value.map(encode_bool)
    }

    pub fn stored_hotkey_binding(raw: Option<&str>) -> Option<HotkeyAction> {
        parse_setting(raw)
    }

    /// Stored assignment or the key's historical default when absent/unreadable.
    pub fn resolve_hotkey_binding(key: HotkeyKey, raw: Option<&str>) -> HotkeyAction {
        stored_hotkey_binding(raw).unwrap_or_else(|| default_hotkey_action(key))
    }

    /// Assigning the default clears the registry value (returns `None`).
    pub fn hotkey_assign_value(key: HotkeyKey, action: HotkeyAction) -> Option<&'static str> {
        if action == default_hotkey_action(key) {
            None
        } else {
            Some(action.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_paths_and_keys_match_csharp() {
        assert_eq!(REGISTRY_PATH, r"Software\HonorMagicBookHelper");
        assert_eq!(TASK_NAME, "Honor MagicBook Helper Privileged Hardware");
        assert_eq!(TASK_ARGUMENT, "--run-pending-hardware-command");
        assert_eq!(TASK_VERSION, 2);
        assert_eq!(keys::PREFERRED_PERFORMANCE_MODE, "PreferredPerformanceModeActive");
        assert_eq!(keys::ONE_TIME_FULL_CHARGE_RESTORE, "OneTimeFullChargeRestoreMode");
        assert_eq!(keys::HOTKEY_BINDING_PREFIX, "Hotkey.");
        assert_eq!(keys::TOUCHPAD_EDGE_GESTURE_PREFIX, "TouchpadEdgeGesture.");
    }

    #[test]
    fn enum_codecs_round_trip_csharp_names() {
        assert_eq!(AppThemeMode::parse("dark"), Some(AppThemeMode::Dark));
        assert_eq!(encode_setting(AppThemeMode::Light), "Light");
        assert_eq!(ControlPanelPlacement::parse("DockedLeft"), Some(ControlPanelPlacement::DockedLeft));
        assert_eq!(AppLanguage::parse("zh-cn"), Some(AppLanguage::Chinese));
        assert_eq!(encode_setting(AppLanguage::Russian), "Russian");
        assert_eq!(FnLockMode::parse("2"), Some(FnLockMode::FunctionKeys));
        assert_eq!(FnLockMode::parse("multimedia"), Some(FnLockMode::Multimedia));
        assert_eq!(FnLockMode::from_raw(3), None);
        assert_eq!(KeyboardBacklightLevel::parse("High"), Some(KeyboardBacklightLevel::High));
        assert_eq!(KeyboardBacklightLevel::from_raw_mode(0x03), Some(KeyboardBacklightLevel::Low));
        assert_eq!(KeyboardBacklightLevel::High.raw_mode(), 0x04);
        assert_eq!(KeyboardBacklightLevel::from_raw_mode(0x10), None);
        assert_eq!(TouchpadHapticsLevel::parse("Medium"), Some(TouchpadHapticsLevel::Medium));
        assert_eq!(TouchpadPressureSensitivity::parse("high"), Some(TouchpadPressureSensitivity::High));
        assert_eq!(TouchpadEdgeGesture::from_raw(0x09), Some(TouchpadEdgeGesture::ControlCenter));
        assert_eq!(EyeCareTemperature::parse("warm"), Some(EyeCareTemperature::Warm));
        assert_eq!(EyeCareColorMode::parse("Ebook"), Some(EyeCareColorMode::Ebook));
        assert_eq!(EyeCareColorSpace::parse("P3"), Some(EyeCareColorSpace::P3));
        assert_eq!(EyeCareColorSpace::from_raw(13), Some(EyeCareColorSpace::MagicVivid));
        assert_eq!(EyeCareColorSpace::from_raw(14), None);
        assert_eq!(KeepAwakeDuration::parse("Minutes60"), Some(KeepAwakeDuration::Minutes60));
        assert_eq!(KeepAwakeDuration::parse("minutes60"), Some(KeepAwakeDuration::Minutes60));
        assert_eq!(KeepAwakeDuration::parse("45"), None);
        assert_eq!(MicrophoneScene::from_raw(19), Some(MicrophoneScene::Ambient));
        assert_eq!(MicrophoneScene::from_raw(1), None);
        assert_eq!(AudioProfile::from_raw(4), Some(AudioProfile::Call));
        assert_eq!(HotkeyAction::parse("WinKeyLock"), Some(HotkeyAction::WinKeyLock));
        assert_eq!(WinKeyLockMode::parse("BlockStandalone"), Some(WinKeyLockMode::BlockStandalone));
        assert_eq!(BatteryProtectionMode::parse("travel"), Some(BatteryProtectionMode::Travel));
        assert_eq!(WindowsPowerMode::parse("Balanced"), Some(WindowsPowerMode::Balanced));
        assert_eq!(FanNoiseMode::parse("Noisy"), Some(FanNoiseMode::Noisy));
        assert_eq!(AppThemeMode::parse("bogus"), None);
        assert_eq!(parse_setting::<AppThemeMode>(None), None);
        assert_eq!(parse_setting(Some("System")), Some(AppThemeMode::System));
    }

    #[test]
    fn bool_and_enum_defaults_follow_hardware_settings() {
        assert!(codec::decode_bool_default_true(None));
        assert!(codec::decode_bool_default_true(Some(1)));
        assert!(!codec::decode_bool_default_true(Some(0)));
        assert!(!codec::decode_bool_default_false(None));
        assert!(codec::decode_bool_default_false(Some(-1)));
        assert!(!codec::decode_bool_default_false(Some(0)));
        assert_eq!(codec::decode_optional_bool(None), None);
        assert_eq!(codec::decode_optional_bool(Some(0)), Some(false));
        assert_eq!(codec::encode_bool(true), 1);

        assert!(codec::notifications_enabled(None));
        assert!(codec::function_hotkeys_enabled(None));
        assert!(codec::control_panel_topmost(None));
        assert!(!codec::control_panel_topmost(Some(0)));
        assert!(!codec::startup_default_applied(None));
        assert_eq!(codec::theme_mode(None), AppThemeMode::System);
        assert_eq!(codec::theme_mode(Some("Light")), AppThemeMode::Light);
        assert_eq!(codec::theme_mode(Some("bad")), AppThemeMode::System);
        assert_eq!(codec::interface_language(None), None);
        assert_eq!(codec::interface_language(Some("Chinese")), Some(AppLanguage::Chinese));
        assert_eq!(codec::control_panel_placement(None), ControlPanelPlacement::Docked);
        assert_eq!(codec::control_panel_placement(Some("Floating")), ControlPanelPlacement::Floating);
        assert_eq!(codec::battery_protection(Some("Office")), Some(BatteryProtectionMode::Office));
        assert_eq!(codec::battery_protection(Some("99")), None);
        assert_eq!(codec::keyboard_backlight(Some("Low")), Some(KeyboardBacklightLevel::Low));
        assert_eq!(codec::backlight_schedule_level(None), KeyboardBacklightLevel::Low);
        assert_eq!(
            codec::backlight_schedule_level(Some("Off")),
            KeyboardBacklightLevel::Low
        );
        assert_eq!(
            codec::encode_backlight_schedule_level(KeyboardBacklightLevel::Off),
            KeyboardBacklightLevel::Low
        );
        assert_eq!(codec::fn_lock(Some("FunctionKeys")), Some(FnLockMode::FunctionKeys));
        assert_eq!(codec::fn_lock(Some("bad")), None);
        assert_eq!(codec::eye_care_temperature(None), EyeCareTemperature::Standard);
        assert_eq!(codec::eye_care_temperature(Some("Cool")), EyeCareTemperature::Cool);
        assert_eq!(codec::eye_care_color_mode(None), EyeCareColorMode::Off);
        assert_eq!(codec::eye_care_color_space(None), EyeCareColorSpace::Native);
        assert_eq!(codec::keep_awake_duration(None), KeepAwakeDuration::Indefinite);
        assert_eq!(codec::keep_awake_duration(Some("Minutes120")), KeepAwakeDuration::Minutes120);
        assert_eq!(codec::win_key_lock_mode(None), WinKeyLockMode::Normal);
        assert_eq!(codec::win_key_last_disabled_mode(Some("BlockStandalone")), WinKeyLockMode::BlockStandalone);
        assert_eq!(codec::win_key_last_disabled_mode(Some("BlockAll")), WinKeyLockMode::BlockAll);
        assert_eq!(codec::win_key_last_disabled_mode(None), WinKeyLockMode::BlockAll);
        assert_eq!(codec::win_key_last_disabled_mode(Some("Normal")), WinKeyLockMode::BlockAll);
        assert_eq!(
            codec::encode_win_key_last_disabled_mode(WinKeyLockMode::BlockStandalone),
            WinKeyLockMode::BlockStandalone
        );
        assert_eq!(
            codec::encode_win_key_last_disabled_mode(WinKeyLockMode::Normal),
            WinKeyLockMode::BlockAll
        );
        assert_eq!(codec::gpu_mode_pending(Some(2)), Some(GpuMode::Hybrid));
        assert_eq!(codec::gpu_mode_pending(Some(3)), None);
        assert_eq!(codec::fan_noise_mode(Some(1)), Some(FanNoiseMode::Quiet));
        assert_eq!(codec::fan_noise_mode(Some(4)), None);
    }

    #[test]
    fn windows_power_and_performance_projection() {
        assert_eq!(codec::performance_mode(None, None), PerformanceMode::Smart);
        assert_eq!(
            codec::performance_mode(Some(1), None),
            PerformanceMode::Performance
        );
        assert_eq!(
            codec::performance_mode(Some(1), Some(1)),
            PerformanceMode::Hunter
        );
        assert_eq!(codec::performance_mode(Some(0), Some(1)), PerformanceMode::Hunter);

        assert_eq!(
            codec::windows_power_mode_on_battery(None),
            WindowsPowerMode::BestPowerEfficiency
        );
        assert_eq!(
            codec::windows_power_mode_on_battery(Some("BestPerformance")),
            WindowsPowerMode::Balanced
        );
        assert_eq!(
            codec::windows_power_mode_on_battery(Some("BestPowerEfficiency")),
            WindowsPowerMode::BestPowerEfficiency
        );
        assert_eq!(
            codec::encode_windows_power_mode_on_battery(WindowsPowerMode::BestPerformance),
            WindowsPowerMode::Balanced
        );
        assert_eq!(codec::windows_power_mode_on_ac(None), WindowsPowerMode::Balanced);
        assert_eq!(
            codec::windows_power_mode_on_ac(Some("BestPerformance")),
            WindowsPowerMode::BestPerformance
        );
        assert_eq!(
            codec::windows_power_mode_before_performance(Some("BestPerformance")),
            None
        );
        assert_eq!(
            codec::windows_power_mode_before_performance(Some("Balanced")),
            Some(WindowsPowerMode::Balanced)
        );
        assert_eq!(codec::windows_power_mode_before_performance(Some("bad")), None);
    }

    #[test]
    fn numeric_and_path_codecs() {
        assert_eq!(codec::wallpaper_path(None), None);
        assert_eq!(codec::wallpaper_path(Some("")), None);
        assert_eq!(codec::wallpaper_path(Some(r"C:\w.jpg")), Some(r"C:\w.jpg"));
        assert_eq!(codec::keyboard_backlight_timeout(None), 60);
        assert_eq!(codec::keyboard_backlight_timeout(Some(0)), 0);
        assert_eq!(codec::keyboard_backlight_timeout(Some(300)), 300);
        assert_eq!(codec::keyboard_backlight_timeout(Some(70000)), 60);
        assert_eq!(codec::keyboard_backlight_timeout(Some(-1)), 60);
        assert!(codec::has_stored_keyboard_backlight_timeout(Some(0)));
        assert!(!codec::has_stored_keyboard_backlight_timeout(Some(70000)));
        assert_eq!(KeyboardBacklightLevel::clamp_timeout(600), 300);
        assert_eq!(KeyboardBacklightLevel::clamp_timeout(0), 0);
        assert_eq!(KeyboardBacklightLevel::Low.fallback_for_error(1), Some((0x10, 50)));
        assert_eq!(KeyboardBacklightLevel::High.fallback_for_error(1), Some((0x10, 100)));
        assert_eq!(KeyboardBacklightLevel::Off.fallback_for_error(1), Some((0x10, 0)));
        assert_eq!(KeyboardBacklightLevel::High.fallback_for_error(2), None);
        assert_eq!(codec::clamp_hour(-1), 0);
        assert_eq!(codec::clamp_hour(30), 23);
        assert_eq!(codec::backlight_on_hour(None), 18);
        assert_eq!(codec::backlight_on_hour(Some(27)), 27);
        assert_eq!(codec::backlight_off_hour(Some(5)), 5);
        assert_eq!(codec::eye_care_on_hour(None), 19);
        assert_eq!(codec::eye_care_off_hour(None), 7);
        assert_eq!(codec::battery_refresh_rate(None), 60);
        assert_eq!(codec::battery_refresh_rate(Some(-1)), 60);
        assert_eq!(codec::battery_refresh_rate(Some(0)), 0);
        assert!(codec::has_stored_battery_refresh_rate(Some(0)));
        assert!(!codec::has_stored_battery_refresh_rate(Some(-1)));
        assert!(codec::has_stored_ac_refresh_rate(Some(120)));
        assert_eq!(codec::ac_refresh_rate(None), 120);
        assert_eq!(codec::ac_refresh_rate(Some(165)), 165);
        assert_eq!(codec::gpu_overclock_core_offset(None), 0);
        assert_eq!(codec::gpu_overclock_memory_offset(Some(300)), 300);
        assert_eq!(codec::low_battery_alert_percent(None), 20);
        assert_eq!(codec::low_battery_alert_percent(Some(15)), 15);
        assert_eq!(codec::low_battery_alert_percent(Some(30)), 20);
        assert_eq!(codec::encode_low_battery_alert_percent(25), 25);
        assert_eq!(codec::encode_low_battery_alert_percent(99), 20);
        assert_eq!(codec::encode_call_noise_reduction_preferred(Some(true)), Some(1));
        assert_eq!(codec::encode_call_noise_reduction_preferred(None), None);
        assert_eq!(codec::call_noise_reduction_preferred(Some(0)), Some(false));
        assert_eq!(codec::encode_touchpad_edge_gesture(Some(false)), Some(0));
        assert_eq!(codec::touchpad_edge_gesture(None), None);
        assert_eq!(codec::privileged_task_version(None), 0);
        assert_eq!(codec::current_state_revision(Some(7)), 7);
    }

    #[test]
    fn hotkey_and_gesture_keys_and_defaults() {
        assert_eq!(hotkey_binding_key(HotkeyKey::F7), "Hotkey.F7");
        assert_eq!(hotkey_binding_key(HotkeyKey::FnR), "Hotkey.FnR");
        assert_eq!(
            touchpad_edge_gesture_key(TouchpadEdgeGesture::WindowCorners),
            "TouchpadEdgeGesture.WindowCorners"
        );
        assert_eq!(default_hotkey_action(HotkeyKey::F7), HotkeyAction::MicMute);
        assert_eq!(default_hotkey_action(HotkeyKey::F8), HotkeyAction::Camera);
        assert_eq!(default_hotkey_action(HotkeyKey::F10), HotkeyAction::ControlPanel);
        assert_eq!(default_hotkey_action(HotkeyKey::F12), HotkeyAction::Screenshot);
        assert_eq!(default_hotkey_action(HotkeyKey::FnR), HotkeyAction::RefreshRate);
        assert_eq!(default_hotkey_action(HotkeyKey::Yoyo), HotkeyAction::ControlPanel);
        assert_eq!(
            codec::resolve_hotkey_binding(HotkeyKey::F7, None),
            HotkeyAction::MicMute
        );
        assert_eq!(
            codec::resolve_hotkey_binding(HotkeyKey::F7, Some("Camera")),
            HotkeyAction::Camera
        );
        assert_eq!(
            codec::resolve_hotkey_binding(HotkeyKey::F7, Some("bad")),
            HotkeyAction::MicMute
        );
        assert_eq!(
            codec::hotkey_assign_value(HotkeyKey::F7, HotkeyAction::MicMute),
            None
        );
        assert_eq!(
            codec::hotkey_assign_value(HotkeyKey::F7, HotkeyAction::Camera),
            Some("Camera")
        );
    }
}

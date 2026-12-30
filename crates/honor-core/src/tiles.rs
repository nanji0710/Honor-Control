//! Overview shortcut tiles: stable IDs, persistence, ordering and cycling rules.

use serde::{Deserialize, Serialize};

use crate::battery::BatteryProtectionMode;
use crate::performance::WindowsPowerMode;
use crate::settings::{
    AudioProfile, EyeCareColorMode, EyeCareColorSpace, FnLockMode, KeyboardBacklightLevel,
    MicrophoneScene, TouchpadHapticsLevel, TouchpadPressureSensitivity, WinKeyLockMode,
};

pub const MAX_TILES: usize = 8;
pub const MIN_TILE_COLUMN_WIDTH: i32 = 200;
pub const TILE_ANIM_INTERVAL_MS: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum OverviewTileKind {
    Battery,
    Backlight,
    RefreshRate,
    Performance,
    KeepAwake,
    EyeCare,
    WinKeyLock,
    BacklightSchedule,
    FnLock,
    LidOpenPowerOn,
    CallNoiseReduction,
    ExternalBrightness,
    ColorMode,
    Touchscreen,
    EyeCareColorMode,
    NaturalLight,
    RefreshRateAutoSwitch,
    FunctionHotkeys,
    LowChargerAlert,
    LowBatteryAlert,
    Notifications,
    TouchpadGestureBrightness,
    TouchpadGestureVolume,
    TouchpadGestureControlCenter,
    TouchpadGestureWindowCorners,
    TouchpadPressure,
    TouchpadHaptics,
    AutoStart,
    WindowTopMost,
    SpeakerProfile,
    MicScene,
    WindowsTheme,
    MicMute,
    CameraMute,
    WindowsPowerMode,
    OneTimeFullCharge,
}

impl OverviewTileKind {
    /// The 36 enum members in their stable numeric order.
    pub const ALL: [OverviewTileKind; 36] = [
        Self::Battery,
        Self::Backlight,
        Self::RefreshRate,
        Self::Performance,
        Self::KeepAwake,
        Self::EyeCare,
        Self::WinKeyLock,
        Self::BacklightSchedule,
        Self::FnLock,
        Self::LidOpenPowerOn,
        Self::CallNoiseReduction,
        Self::ExternalBrightness,
        Self::ColorMode,
        Self::Touchscreen,
        Self::EyeCareColorMode,
        Self::NaturalLight,
        Self::RefreshRateAutoSwitch,
        Self::FunctionHotkeys,
        Self::LowChargerAlert,
        Self::LowBatteryAlert,
        Self::Notifications,
        Self::TouchpadGestureBrightness,
        Self::TouchpadGestureVolume,
        Self::TouchpadGestureControlCenter,
        Self::TouchpadGestureWindowCorners,
        Self::TouchpadPressure,
        Self::TouchpadHaptics,
        Self::AutoStart,
        Self::WindowTopMost,
        Self::SpeakerProfile,
        Self::MicScene,
        Self::WindowsTheme,
        Self::MicMute,
        Self::CameraMute,
        Self::WindowsPowerMode,
        Self::OneTimeFullCharge,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    /// Stable snake_case id stored in the `OverviewTiles` registry value.
    pub fn id(self) -> &'static str {
        match self {
            Self::Battery => "battery",
            Self::Backlight => "backlight",
            Self::RefreshRate => "refresh_rate",
            Self::Performance => "performance",
            Self::KeepAwake => "keep_awake",
            Self::EyeCare => "eye_care",
            Self::WinKeyLock => "win_key_lock",
            Self::BacklightSchedule => "backlight_schedule",
            Self::FnLock => "fn_lock",
            Self::LidOpenPowerOn => "lid_open_power_on",
            Self::CallNoiseReduction => "call_noise_reduction",
            Self::ExternalBrightness => "external_brightness",
            Self::ColorMode => "color_mode",
            Self::Touchscreen => "touchscreen",
            Self::EyeCareColorMode => "eye_care_mode",
            Self::NaturalLight => "natural_light",
            Self::RefreshRateAutoSwitch => "refresh_rate_auto",
            Self::FunctionHotkeys => "function_hotkeys",
            Self::LowChargerAlert => "low_charger_alert",
            Self::LowBatteryAlert => "low_battery_alert",
            Self::Notifications => "notifications",
            Self::TouchpadGestureBrightness => "gesture_brightness",
            Self::TouchpadGestureVolume => "gesture_volume",
            Self::TouchpadGestureControlCenter => "gesture_control_center",
            Self::TouchpadGestureWindowCorners => "gesture_corners",
            Self::TouchpadPressure => "touchpad_pressure",
            Self::TouchpadHaptics => "touchpad_haptics",
            Self::AutoStart => "auto_start",
            Self::WindowTopMost => "window_topmost",
            Self::SpeakerProfile => "speaker_profile",
            Self::MicScene => "mic_scene",
            Self::WindowsTheme => "windows_theme",
            Self::MicMute => "mic_mute",
            Self::CameraMute => "camera_mute",
            Self::WindowsPowerMode => "windows_power_mode",
            Self::OneTimeFullCharge => "one_time_full_charge",
        }
    }

    /// Matches tile IDs case-insensitively; enum names and numbers are not IDs.
    pub fn from_id(id: &str) -> Option<Self> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.id().eq_ignore_ascii_case(id))
    }

    /// Panel page a tile click jumps to; microphone and camera mute stay on the overview.
    pub fn jump_page(self) -> Option<PanelPageKind> {
        match self {
            Self::Battery => Some(PanelPageKind::Power),
            Self::Backlight => Some(PanelPageKind::Keyboard),
            Self::RefreshRate => Some(PanelPageKind::Display),
            Self::Performance => Some(PanelPageKind::Power),
            Self::KeepAwake => Some(PanelPageKind::Display),
            Self::EyeCare => Some(PanelPageKind::EyeCare),
            Self::WinKeyLock => Some(PanelPageKind::Keyboard),
            Self::BacklightSchedule => Some(PanelPageKind::Keyboard),
            Self::FnLock => Some(PanelPageKind::Keyboard),
            Self::LidOpenPowerOn => Some(PanelPageKind::Power),
            Self::CallNoiseReduction => Some(PanelPageKind::Audio),
            Self::ExternalBrightness => Some(PanelPageKind::Display),
            Self::ColorMode => Some(PanelPageKind::Display),
            Self::Touchscreen => Some(PanelPageKind::Touchpad),
            Self::EyeCareColorMode => Some(PanelPageKind::EyeCare),
            Self::NaturalLight => Some(PanelPageKind::EyeCare),
            Self::RefreshRateAutoSwitch => Some(PanelPageKind::Display),
            Self::FunctionHotkeys => Some(PanelPageKind::HonorServices),
            Self::LowChargerAlert => Some(PanelPageKind::Power),
            Self::LowBatteryAlert => Some(PanelPageKind::Power),
            Self::Notifications => Some(PanelPageKind::Settings),
            Self::TouchpadGestureBrightness => Some(PanelPageKind::Touchpad),
            Self::TouchpadGestureVolume => Some(PanelPageKind::Touchpad),
            Self::TouchpadGestureControlCenter => Some(PanelPageKind::Touchpad),
            Self::TouchpadGestureWindowCorners => Some(PanelPageKind::Touchpad),
            Self::TouchpadPressure => Some(PanelPageKind::Touchpad),
            Self::TouchpadHaptics => Some(PanelPageKind::Touchpad),
            Self::AutoStart => Some(PanelPageKind::Settings),
            Self::WindowTopMost => Some(PanelPageKind::Settings),
            Self::SpeakerProfile => Some(PanelPageKind::Audio),
            Self::MicScene => Some(PanelPageKind::Audio),
            Self::WindowsTheme => Some(PanelPageKind::Settings),
            Self::MicMute => None,
            Self::CameraMute => None,
            Self::WindowsPowerMode => Some(PanelPageKind::Power),
            Self::OneTimeFullCharge => Some(PanelPageKind::Power),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum PanelPageKind {
    Overview,
    Power,
    Keyboard,
    Touchpad,
    Display,
    EyeCare,
    Audio,
    HonorServices,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum OverviewTileGroup {
    BatteryAndPower,
    DisplayAndEyeCare,
    KeyboardAndKeys,
    TouchAndGestures,
    AudioAndSystem,
}

pub const GROUP_DEFINITIONS: [(OverviewTileGroup, &[OverviewTileKind]); 5] = [
    (
        OverviewTileGroup::BatteryAndPower,
        &[
            OverviewTileKind::Battery,
            OverviewTileKind::OneTimeFullCharge,
            OverviewTileKind::Performance,
            OverviewTileKind::WindowsPowerMode,
            OverviewTileKind::KeepAwake,
            OverviewTileKind::LidOpenPowerOn,
        ],
    ),
    (
        OverviewTileGroup::DisplayAndEyeCare,
        &[
            OverviewTileKind::RefreshRate,
            OverviewTileKind::RefreshRateAutoSwitch,
            OverviewTileKind::ColorMode,
            OverviewTileKind::EyeCare,
            OverviewTileKind::EyeCareColorMode,
            OverviewTileKind::NaturalLight,
            OverviewTileKind::ExternalBrightness,
        ],
    ),
    (
        OverviewTileGroup::KeyboardAndKeys,
        &[
            OverviewTileKind::Backlight,
            OverviewTileKind::BacklightSchedule,
            OverviewTileKind::FnLock,
            OverviewTileKind::WinKeyLock,
        ],
    ),
    (
        OverviewTileGroup::TouchAndGestures,
        &[
            OverviewTileKind::Touchscreen,
            OverviewTileKind::TouchpadPressure,
            OverviewTileKind::TouchpadHaptics,
            OverviewTileKind::TouchpadGestureBrightness,
            OverviewTileKind::TouchpadGestureVolume,
            OverviewTileKind::TouchpadGestureControlCenter,
            OverviewTileKind::TouchpadGestureWindowCorners,
        ],
    ),
    (
        OverviewTileGroup::AudioAndSystem,
        &[
            OverviewTileKind::WindowsTheme,
            OverviewTileKind::MicMute,
            OverviewTileKind::CameraMute,
            OverviewTileKind::SpeakerProfile,
            OverviewTileKind::MicScene,
            OverviewTileKind::CallNoiseReduction,
        ],
    ),
];

/// Default six-tile overview order.
pub const DEFAULT_IDS: [OverviewTileKind; 6] = [
    OverviewTileKind::Battery,
    OverviewTileKind::Performance,
    OverviewTileKind::RefreshRate,
    OverviewTileKind::EyeCare,
    OverviewTileKind::Backlight,
    OverviewTileKind::WindowsTheme,
];

pub fn resolve_column_count(tile_count: i32, available_width_points: i32) -> i32 {
    resolve_column_count_with_min(tile_count, available_width_points, MIN_TILE_COLUMN_WIDTH)
}

pub fn resolve_column_count_with_min(
    tile_count: i32,
    available_width_points: i32,
    min_column_width_points: i32,
) -> i32 {
    if tile_count <= 1 {
        return 1;
    }
    let fit = (available_width_points / min_column_width_points.max(1)).max(1);
    let desired = if tile_count <= 4 {
        2
    } else if tile_count <= 7 {
        3
    } else {
        4
    };
    desired.min(fit)
}

pub fn move_focus_index(
    index: i32,
    count: i32,
    columns: i32,
    row_delta: i32,
    col_delta: i32,
) -> Option<i32> {
    if index < 0 || index >= count || columns <= 0 {
        return None;
    }
    let col = index % columns;
    if col_delta < 0 {
        return (col > 0).then_some(index - 1);
    }
    if col_delta > 0 {
        return (col + 1 < columns && index + 1 < count).then_some(index + 1);
    }
    if row_delta < 0 {
        return (index - columns >= 0).then_some(index - columns);
    }
    if row_delta > 0 {
        return (index + columns < count).then_some(index + columns);
    }
    None
}

pub fn compute_insert_destination(
    source_visible_index: i32,
    target_visible_index: i32,
    insert_after: bool,
) -> i32 {
    let insert_before = target_visible_index + i32::from(insert_after);
    if insert_before == source_visible_index || insert_before == source_visible_index + 1 {
        return source_visible_index;
    }
    if insert_before > source_visible_index {
        insert_before - 1
    } else {
        insert_before
    }
}

/// Parses a comma-separated id list: trims, ignores unknown/empty duplicates, keeps the
/// first occurrence and caps at `MAX_TILES`.
pub fn parse(raw: &str) -> Vec<OverviewTileKind> {
    let mut result = Vec::new();
    let mut seen = Vec::new();
    for segment in raw.split(',') {
        if result.len() >= MAX_TILES {
            break;
        }
        let id = segment.trim();
        if id.is_empty() {
            continue;
        }
        if let Some(kind) = OverviewTileKind::from_id(id) {
            if !seen.contains(&kind) {
                seen.push(kind);
                result.push(kind);
            }
        }
    }
    result
}

/// `None` means no registry value exists and yields defaults; an empty string is a
/// deliberate "no tiles".
pub fn resolve_configured(raw: Option<&str>) -> Vec<OverviewTileKind> {
    match raw {
        None => DEFAULT_IDS.to_vec(),
        Some(raw) => parse(raw),
    }
}

pub fn serialize(configured: &[OverviewTileKind]) -> String {
    configured
        .iter()
        .map(|kind| kind.id())
        .collect::<Vec<_>>()
        .join(",")
}

pub fn add(configured: &[OverviewTileKind], kind: OverviewTileKind) -> Vec<OverviewTileKind> {
    if configured.contains(&kind) || configured.len() >= MAX_TILES {
        return configured.to_vec();
    }
    let mut result = configured.to_vec();
    result.push(kind);
    result
}

pub fn replace_at(
    configured: &[OverviewTileKind],
    raw_index: i32,
    kind: OverviewTileKind,
) -> Vec<OverviewTileKind> {
    let mut result = configured.to_vec();
    if raw_index < 0
        || raw_index as usize >= result.len()
        || configured.contains(&kind)
    {
        return result;
    }
    result[raw_index as usize] = kind;
    result
}

pub fn remove_at(configured: &[OverviewTileKind], raw_index: i32) -> Vec<OverviewTileKind> {
    let mut result = configured.to_vec();
    if raw_index < 0 || raw_index as usize >= result.len() {
        return result;
    }
    result.remove(raw_index as usize);
    result
}

pub fn move_visible(
    configured: &[OverviewTileKind],
    raw_index: i32,
    delta: i32,
    is_visible: impl Fn(OverviewTileKind) -> bool,
) -> Vec<OverviewTileKind> {
    let mut result = configured.to_vec();
    if raw_index < 0 || raw_index as usize >= result.len() || delta == 0 {
        return result;
    }
    let visible_indices: Vec<usize> = result
        .iter()
        .enumerate()
        .filter(|(_, kind)| is_visible(**kind))
        .map(|(index, _)| index)
        .collect();
    let Some(pos) = visible_indices.iter().position(|index| *index == raw_index as usize) else {
        return result;
    };
    let target_pos = if delta < 0 {
        pos.checked_sub(1)
    } else {
        Some(pos + 1).filter(|target| *target < visible_indices.len())
    };
    let Some(target_pos) = target_pos else {
        return result;
    };
    let a = visible_indices[pos];
    let b = visible_indices[target_pos];
    result.swap(a, b);
    result
}

/// Drag-and-drop reorder: shifts only visible items across visible slots so hidden items
/// keep their exact raw index.
pub fn move_visible_to(
    configured: &[OverviewTileKind],
    from_raw_index: i32,
    to_raw_index: i32,
    is_visible: impl Fn(OverviewTileKind) -> bool,
) -> Vec<OverviewTileKind> {
    let mut result = configured.to_vec();
    if from_raw_index < 0
        || from_raw_index as usize >= result.len()
        || to_raw_index < 0
        || to_raw_index as usize >= result.len()
        || from_raw_index == to_raw_index
    {
        return result;
    }
    let visible_indices: Vec<usize> = result
        .iter()
        .enumerate()
        .filter(|(_, kind)| is_visible(**kind))
        .map(|(index, _)| index)
        .collect();
    let from_pos = visible_indices
        .iter()
        .position(|index| *index == from_raw_index as usize);
    let to_pos = visible_indices
        .iter()
        .position(|index| *index == to_raw_index as usize);
    let (Some(from_pos), Some(to_pos)) = (from_pos, to_pos) else {
        return result;
    };
    if from_pos == to_pos {
        return result;
    }
    let mut visible_items: Vec<OverviewTileKind> =
        visible_indices.iter().map(|index| result[*index]).collect();
    let moved = visible_items.remove(from_pos);
    visible_items.insert(to_pos, moved);
    for (slot, item) in visible_indices.iter().zip(visible_items) {
        result[*slot] = item;
    }
    result
}

pub fn visible_entries(
    configured: &[OverviewTileKind],
    is_supported: impl Fn(OverviewTileKind) -> bool,
) -> Vec<(OverviewTileKind, usize)> {
    configured
        .iter()
        .enumerate()
        .filter(|(_, kind)| is_supported(**kind))
        .map(|(index, kind)| (*kind, index))
        .collect()
}

pub fn candidates_grouped(
    configured: &[OverviewTileKind],
    is_supported: impl Fn(OverviewTileKind) -> bool,
) -> Vec<(OverviewTileGroup, Vec<OverviewTileKind>)> {
    let mut result = Vec::new();
    for (group, kinds) in GROUP_DEFINITIONS {
        let candidates: Vec<OverviewTileKind> = kinds
            .iter()
            .copied()
            .filter(|kind| !configured.contains(kind) && is_supported(*kind))
            .collect();
        if !candidates.is_empty() {
            result.push((group, candidates));
        }
    }
    result
}

pub fn reset_to_default() -> Vec<OverviewTileKind> {
    DEFAULT_IDS.to_vec()
}

pub fn can_commit_tile_result(
    started_generation: i64,
    current_generation: i64,
    tile_present: bool,
) -> bool {
    started_generation == current_generation && tile_present
}

pub fn is_gesture_tile_supported(touchpad_supported: bool, gesture_capable: bool) -> bool {
    touchpad_supported && gesture_capable
}

pub fn is_eye_care_color_mode_supported(pixel_transformation_available: bool) -> bool {
    pixel_transformation_available
}

pub fn is_color_mode_supported(color_mode_supported: bool, any_color_space_available: bool) -> bool {
    color_mode_supported && any_color_space_available
}

pub fn is_auto_refresh_rate_supported(rate_count: usize) -> bool {
    rate_count > 1
}

// ---------------------------------------------------------------------------
// Cycling helpers
// ---------------------------------------------------------------------------

pub fn next_windows_power_mode(
    current: Option<WindowsPowerMode>,
    include_best_performance: bool,
) -> WindowsPowerMode {
    match current {
        Some(WindowsPowerMode::BestPowerEfficiency) => WindowsPowerMode::Balanced,
        Some(WindowsPowerMode::Balanced) => {
            if include_best_performance {
                WindowsPowerMode::BestPerformance
            } else {
                WindowsPowerMode::BestPowerEfficiency
            }
        }
        Some(WindowsPowerMode::BestPerformance) => WindowsPowerMode::BestPowerEfficiency,
        None => WindowsPowerMode::Balanced,
    }
}

pub fn next_battery_mode(current: Option<BatteryProtectionMode>) -> BatteryProtectionMode {
    match current {
        Some(BatteryProtectionMode::Office) => BatteryProtectionMode::Home,
        Some(BatteryProtectionMode::Home) => BatteryProtectionMode::Travel,
        Some(BatteryProtectionMode::Travel) => BatteryProtectionMode::Office,
        _ => BatteryProtectionMode::Office,
    }
}

/// Cycling an unknown state would write a real mode; gate clicks on a known reading.
pub fn can_cycle_battery_mode(current: Option<BatteryProtectionMode>) -> bool {
    current.is_some()
}

pub fn can_cycle_backlight(current: Option<KeyboardBacklightLevel>) -> bool {
    current.is_some()
}

pub fn can_cycle_fn_lock(current: Option<FnLockMode>) -> bool {
    current.is_some()
}

pub fn can_toggle_one_time_full_charge(
    current_mode: Option<BatteryProtectionMode>,
    restore_mode: Option<BatteryProtectionMode>,
) -> bool {
    restore_mode.is_some()
        || matches!(current_mode, Some(mode) if mode != BatteryProtectionMode::Disabled)
}

pub fn next_backlight_level(current: Option<KeyboardBacklightLevel>) -> KeyboardBacklightLevel {
    match current {
        Some(KeyboardBacklightLevel::Off) => KeyboardBacklightLevel::Low,
        Some(KeyboardBacklightLevel::Low) => KeyboardBacklightLevel::High,
        Some(KeyboardBacklightLevel::High) => KeyboardBacklightLevel::Off,
        None => KeyboardBacklightLevel::Off,
    }
}

pub fn next_win_key_lock_mode(current: WinKeyLockMode) -> WinKeyLockMode {
    match current {
        WinKeyLockMode::Normal => WinKeyLockMode::BlockStandalone,
        WinKeyLockMode::BlockStandalone => WinKeyLockMode::Normal,
        _ => WinKeyLockMode::Normal,
    }
}

pub fn next_fn_lock_mode(current: Option<FnLockMode>) -> FnLockMode {
    match current {
        Some(FnLockMode::Multimedia) => FnLockMode::FunctionKeys,
        Some(FnLockMode::FunctionKeys) => FnLockMode::Multimedia,
        None => FnLockMode::Multimedia,
    }
}

pub fn next_eye_care_color_mode(current: EyeCareColorMode) -> EyeCareColorMode {
    match current {
        EyeCareColorMode::Off => EyeCareColorMode::Ebook,
        EyeCareColorMode::Ebook => EyeCareColorMode::Comfort,
        EyeCareColorMode::Comfort => EyeCareColorMode::Off,
    }
}

pub fn next_color_space(
    current: EyeCareColorSpace,
    available: &[EyeCareColorSpace],
) -> EyeCareColorSpace {
    if available.is_empty() {
        return current;
    }
    match available.iter().position(|space| *space == current) {
        Some(index) if index == available.len() - 1 => available[0],
        Some(index) => available[index + 1],
        None => available[0],
    }
}

pub fn next_touchpad_pressure(
    current: Option<TouchpadPressureSensitivity>,
) -> TouchpadPressureSensitivity {
    match current {
        Some(TouchpadPressureSensitivity::Low) => TouchpadPressureSensitivity::High,
        Some(TouchpadPressureSensitivity::High) => TouchpadPressureSensitivity::Low,
        None => TouchpadPressureSensitivity::Low,
    }
}

pub fn next_touchpad_haptics(current: Option<TouchpadHapticsLevel>) -> TouchpadHapticsLevel {
    match current {
        Some(TouchpadHapticsLevel::Low) => TouchpadHapticsLevel::Medium,
        Some(TouchpadHapticsLevel::Medium) => TouchpadHapticsLevel::High,
        Some(TouchpadHapticsLevel::High) => TouchpadHapticsLevel::Low,
        None => TouchpadHapticsLevel::Low,
    }
}

/// Scene cycle order uses the underlying values 2, 3, 19 (not contiguous).
pub const MICROPHONE_SCENE_ORDER: [MicrophoneScene; 3] = [
    MicrophoneScene::Single,
    MicrophoneScene::Group,
    MicrophoneScene::Ambient,
];

pub fn next_microphone_scene(current: Option<MicrophoneScene>) -> MicrophoneScene {
    let index = current.and_then(|scene| {
        MICROPHONE_SCENE_ORDER
            .iter()
            .position(|candidate| *candidate == scene)
    });
    match index {
        Some(index) => MICROPHONE_SCENE_ORDER[(index + 1) % MICROPHONE_SCENE_ORDER.len()],
        None => MicrophoneScene::Single,
    }
}

pub fn next_speaker_profile(
    current: Option<AudioProfile>,
    profiles: &[AudioProfile],
) -> Option<AudioProfile> {
    if profiles.is_empty() {
        return None;
    }
    match current.and_then(|profile| profiles.iter().position(|candidate| *candidate == profile)) {
        Some(index) => Some(profiles[(index + 1) % profiles.len()]),
        None => Some(profiles[0]),
    }
}

/// Overview tile animation timer delay: spinner frames run at 16 ms while busy and
/// animatable, otherwise a single wake-up at the nearest future expiry.
pub fn compute_tile_anim_delay_milliseconds(
    has_busy_feedback: bool,
    can_animate_frames: bool,
    now_ticks: i64,
    expiry_ticks: &[i64],
    frequency: i64,
) -> i32 {
    if has_busy_feedback && can_animate_frames {
        return TILE_ANIM_INTERVAL_MS;
    }
    let mut nearest = i64::MAX;
    for expiry in expiry_ticks {
        if *expiry != i64::MAX && *expiry > now_ticks && *expiry < nearest {
            nearest = *expiry;
        }
    }
    if nearest == i64::MAX || frequency <= 0 {
        return 0;
    }
    let remaining_ticks = (nearest - now_ticks) as f64;
    let milliseconds = remaining_ticks * 1000.0 / frequency as f64;
    milliseconds.ceil().clamp(1.0, i32::MAX as f64) as i32
}

/// Uses the same 30-second freshness window as `HardwareSensorSnapshot::is_fresh_at`.
pub fn has_fresh_snapshot(
    has_hardware_state: bool,
    sampled_at_ticks: Option<i64>,
    now_ticks: i64,
) -> bool {
    let Some(sampled_at_ticks) = sampled_at_ticks else {
        return false;
    };
    let fresh = match now_ticks.checked_sub(sampled_at_ticks) {
        Some(age) => (0..crate::snapshot::FRESH_WINDOW_TICKS).contains(&age),
        None => false,
    };
    has_hardware_state && fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_ids_and_pages_match_golden() {
        assert_eq!(OverviewTileKind::ALL.len(), 36);
        for (index, kind) in OverviewTileKind::ALL.iter().enumerate() {
            assert_eq!(kind.index(), index);
            let id = kind.id();
            assert!(!id.is_empty());
            assert!(id.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_'));
            assert_eq!(OverviewTileKind::from_id(id), Some(*kind));
            assert_eq!(OverviewTileKind::from_id(&id.to_uppercase()), Some(*kind));
            if matches!(kind, OverviewTileKind::MicMute | OverviewTileKind::CameraMute) {
                assert_eq!(kind.jump_page(), None);
            } else {
                assert!(kind.jump_page().is_some());
            }
        }
        let unique: std::collections::HashSet<_> = OverviewTileKind::ALL.iter().map(|kind| kind.id()).collect();
        assert_eq!(unique.len(), 36);
        assert_eq!(OverviewTileKind::from_id("999"), None);
        assert_eq!(OverviewTileKind::from_id("RefreshRate"), None);
        assert_eq!(OverviewTileKind::from_id("unknown_kind"), None);
        assert_eq!(
            OverviewTileKind::EyeCareColorMode.id(),
            "eye_care_mode"
        );
    }

    #[test]
    fn parse_serialize_and_defaults() {
        assert_eq!(resolve_configured(None), DEFAULT_IDS.to_vec());
        assert_eq!(resolve_configured(None).len(), 6);
        assert!(resolve_configured(Some("")).is_empty());
        assert!(resolve_configured(Some("   ")).is_empty());
        assert!(parse("").is_empty());

        assert_eq!(
            resolve_configured(Some(
                " Battery, backLIGHT ,999,-1,unknown_kind, battery ,refresh_rate "
            )),
            vec![
                OverviewTileKind::Battery,
                OverviewTileKind::Backlight,
                OverviewTileKind::RefreshRate
            ]
        );
        assert_eq!(
            parse("Battery,Button,True"),
            vec![OverviewTileKind::Battery]
        );
        assert!(parse("RefreshRate,KeepAwake,FnLock,TouchpadPressure,SpeakerProfile").is_empty());

        let oversized = "unknown,battery,battery,backlight,refresh_rate,performance,keep_awake,eye_care,win_key_lock,fn_lock,lid_open_power_on,touchscreen";
        let capped = resolve_configured(Some(oversized));
        assert_eq!(capped.len(), MAX_TILES);
        assert_eq!(
            capped,
            vec![
                OverviewTileKind::Battery,
                OverviewTileKind::Backlight,
                OverviewTileKind::RefreshRate,
                OverviewTileKind::Performance,
                OverviewTileKind::KeepAwake,
                OverviewTileKind::EyeCare,
                OverviewTileKind::WinKeyLock,
                OverviewTileKind::FnLock
            ]
        );

        let default_serialized = serialize(&DEFAULT_IDS);
        assert_eq!(
            default_serialized,
            "battery,performance,refresh_rate,eye_care,backlight,windows_theme"
        );
        assert_eq!(resolve_configured(Some(&default_serialized)), DEFAULT_IDS.to_vec());
        assert_eq!(parse(&default_serialized), DEFAULT_IDS.to_vec());
        assert_eq!(serialize(&[]), "");
        assert_eq!(reset_to_default(), DEFAULT_IDS.to_vec());
    }

    #[test]
    fn multi_step_edit_loop() {
        let default_serialized =
            "battery,performance,refresh_rate,eye_care,backlight,windows_theme";
        let mut store: Option<String> = None;
        let mut current = resolve_configured(store.as_deref());
        assert_eq!(current, DEFAULT_IDS.to_vec());

        let next = add(&current, OverviewTileKind::ExternalBrightness);
        store = Some(serialize(&next));
        current = resolve_configured(store.as_deref());

        let next = add(&current, OverviewTileKind::KeepAwake);
        store = Some(serialize(&next));
        current = resolve_configured(store.as_deref());
        assert_eq!(current.len(), 8);

        let next = replace_at(&current, 1, OverviewTileKind::FnLock);
        store = Some(serialize(&next));
        current = resolve_configured(store.as_deref());
        assert_eq!(current[1], OverviewTileKind::FnLock);

        let visible = |kind: OverviewTileKind| kind != OverviewTileKind::ExternalBrightness;
        let next = move_visible(&current, 7, -1, visible);
        store = Some(serialize(&next));
        current = resolve_configured(store.as_deref());
        assert_eq!(current[6], OverviewTileKind::ExternalBrightness);

        let next = move_visible(&current, 6, 1, visible);
        assert_eq!(next, current);

        while !current.is_empty() {
            let next = remove_at(&current, current.len() as i32 - 1);
            store = Some(serialize(&next));
            current = resolve_configured(store.as_deref());
        }
        assert_eq!(store.as_deref(), Some(""));
        assert!(resolve_configured(store.as_deref()).is_empty());

        let defaults = reset_to_default();
        store = Some(serialize(&defaults));
        assert_eq!(store.as_deref(), Some(default_serialized));
    }

    #[test]
    fn candidate_groups_match_golden() {
        let groups = candidates_grouped(&[], |_| true);
        assert_eq!(groups.len(), 5);
        let counts: Vec<usize> = groups.iter().map(|(_, kinds)| kinds.len()).collect();
        assert_eq!(counts, vec![6, 7, 4, 7, 6]);
        for (index, (group, _)) in groups.iter().enumerate() {
            assert_eq!(*group as usize, index);
        }
        let flat: Vec<OverviewTileKind> = groups
            .iter()
            .flat_map(|(_, kinds)| kinds.iter().copied())
            .collect();
        assert_eq!(flat.len(), 30);
        let unique: std::collections::HashSet<_> = flat.iter().copied().collect();
        assert_eq!(unique.len(), 30);
        for retired in [
            OverviewTileKind::FunctionHotkeys,
            OverviewTileKind::LowChargerAlert,
            OverviewTileKind::LowBatteryAlert,
            OverviewTileKind::Notifications,
            OverviewTileKind::AutoStart,
            OverviewTileKind::WindowTopMost,
        ] {
            assert!(!flat.contains(&retired));
        }
        // Retired ids still parse for existing configs.
        let legacy = parse(
            "window_topmost,auto_start,notifications,low_battery_alert,low_charger_alert,function_hotkeys",
        );
        assert_eq!(legacy.len(), 6);

        let excluded = [
            OverviewTileKind::Battery,
            OverviewTileKind::Touchscreen,
            OverviewTileKind::MicScene,
        ];
        let filtered = candidates_grouped(&excluded, |kind| {
            kind != OverviewTileKind::ColorMode && kind != OverviewTileKind::TouchpadHaptics
        });
        let flat_filtered: Vec<_> = filtered
            .iter()
            .flat_map(|(_, kinds)| kinds.iter().copied())
            .collect();
        assert_eq!(flat_filtered.len(), 25);
        for banned in excluded
            .iter()
            .copied()
            .chain([OverviewTileKind::ColorMode, OverviewTileKind::TouchpadHaptics])
        {
            assert!(!flat_filtered.contains(&banned));
        }

        let audio_system_excluded = [
            OverviewTileKind::WindowsTheme,
            OverviewTileKind::MicMute,
            OverviewTileKind::CameraMute,
            OverviewTileKind::SpeakerProfile,
            OverviewTileKind::MicScene,
            OverviewTileKind::CallNoiseReduction,
        ];
        let without_audio = candidates_grouped(&audio_system_excluded, |_| true);
        assert!(without_audio
            .iter()
            .all(|(group, _)| *group != OverviewTileGroup::AudioAndSystem));
        assert_eq!(
            without_audio
                .iter()
                .map(|(group, _)| *group as usize)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        assert_eq!(
            without_audio.iter().map(|(_, kinds)| kinds.len()).collect::<Vec<_>>(),
            vec![6, 7, 4, 7]
        );
    }

    #[test]
    fn move_helpers_match_golden() {
        use OverviewTileKind::*;
        let configured = vec![Battery, ExternalBrightness, Backlight, FnLock, EyeCare];
        let is_visible = |kind: OverviewTileKind| kind != ExternalBrightness && kind != FnLock;

        let moved = move_visible(&configured, 2, -1, is_visible);
        assert_eq!(
            moved,
            vec![Backlight, ExternalBrightness, Battery, FnLock, EyeCare]
        );
        assert_eq!(moved[1], ExternalBrightness);
        assert_eq!(moved[3], FnLock);
        assert_eq!(parse(&serialize(&moved)), moved);

        assert_eq!(move_visible(&configured, 0, -1, is_visible), configured);
        assert_eq!(move_visible(&configured, 4, 1, is_visible), configured);
        assert_eq!(move_visible(&configured, 1, -1, is_visible), configured);
        assert_eq!(move_visible(&configured, 1, 1, is_visible), configured);
        assert_eq!(move_visible(&configured, -1, 1, is_visible), configured);
        assert_eq!(move_visible(&configured, 99, 1, is_visible), configured);
        assert_eq!(move_visible(&configured, 2, 0, is_visible), configured);

        let entries = visible_entries(&configured, is_visible);
        assert_eq!(
            entries,
            vec![(Battery, 0), (Backlight, 2), (EyeCare, 4)]
        );

        assert_eq!(
            remove_at(&configured, 3),
            vec![Battery, ExternalBrightness, Backlight, EyeCare]
        );
        assert_eq!(replace_at(&configured, -1, KeepAwake), configured);
        assert_eq!(replace_at(&configured, 99, KeepAwake), configured);
        assert_eq!(replace_at(&configured, 0, Backlight), configured);
        assert_eq!(replace_at(&configured, 0, EyeCare), configured);
        assert_eq!(
            replace_at(&configured, 0, KeepAwake),
            vec![KeepAwake, ExternalBrightness, Backlight, FnLock, EyeCare]
        );

        let eight = vec![
            Battery, Backlight, RefreshRate, Performance, KeepAwake, EyeCare, WinKeyLock, FnLock,
        ];
        assert_eq!(add(&eight, LidOpenPowerOn), eight);
        assert_eq!(add(&eight[..5], Battery), eight[..5].to_vec());
        let replaced_full = replace_at(&eight, 0, LidOpenPowerOn);
        assert_eq!(replaced_full.len(), 8);
        assert_eq!(replaced_full[0], LidOpenPowerOn);
        assert_eq!(
            move_visible(&eight, 1, -1, |_| true),
            vec![
                Backlight, Battery, RefreshRate, Performance, KeepAwake, EyeCare, WinKeyLock, FnLock
            ]
        );
        assert_eq!(remove_at(&eight, 0).len(), 7);

        let shifted_forward = move_visible_to(&configured, 0, 4, is_visible);
        assert_eq!(
            shifted_forward,
            vec![Backlight, ExternalBrightness, EyeCare, FnLock, Battery]
        );
        assert_eq!(move_visible_to(&shifted_forward, 4, 0, is_visible), configured);
        assert_eq!(move_visible_to(&configured, 1, 2, is_visible), configured);
        assert_eq!(move_visible_to(&configured, 0, 3, is_visible), configured);
        assert_eq!(move_visible_to(&configured, 0, 0, is_visible), configured);
        assert_eq!(move_visible_to(&configured, -1, 2, is_visible), configured);
        assert_eq!(move_visible_to(&configured, 0, 99, is_visible), configured);
    }

    #[test]
    fn support_gates_and_commit_generation() {
        assert!(!is_gesture_tile_supported(false, true));
        assert!(!is_gesture_tile_supported(true, false));
        assert!(is_gesture_tile_supported(true, true));
        assert!(!is_eye_care_color_mode_supported(false));
        assert!(is_eye_care_color_mode_supported(true));
        assert!(is_color_mode_supported(true, true));
        assert!(!is_color_mode_supported(true, false));
        assert!(!is_color_mode_supported(false, true));
        assert!(!is_auto_refresh_rate_supported(0));
        assert!(!is_auto_refresh_rate_supported(1));
        assert!(is_auto_refresh_rate_supported(2));

        assert!(can_commit_tile_result(5, 5, true));
        assert!(!can_commit_tile_result(5, 6, true));
        assert!(!can_commit_tile_result(5, 5, false));
    }

    #[test]
    fn cycling_helpers_match_golden() {
        use BatteryProtectionMode as Battery;
        use EyeCareColorMode as Eye;
        use EyeCareColorSpace as Space;
        use KeyboardBacklightLevel as Backlight;

        assert_eq!(next_battery_mode(Some(Battery::Office)), Battery::Home);
        assert_eq!(next_battery_mode(Some(Battery::Home)), Battery::Travel);
        assert_eq!(next_battery_mode(Some(Battery::Travel)), Battery::Office);
        assert_eq!(next_battery_mode(Some(Battery::Disabled)), Battery::Office);
        assert_eq!(next_battery_mode(None), Battery::Office);
        for _ in 0..20 {
            let next = next_battery_mode(Some(Battery::Travel));
            assert_ne!(next, Battery::Disabled);
        }
        assert!(!can_cycle_battery_mode(None));
        assert!(can_cycle_battery_mode(Some(Battery::Home)));

        assert_eq!(
            next_backlight_level(Some(Backlight::Off)),
            Backlight::Low
        );
        assert_eq!(
            next_backlight_level(Some(Backlight::Low)),
            Backlight::High
        );
        assert_eq!(
            next_backlight_level(Some(Backlight::High)),
            Backlight::Off
        );
        assert_eq!(next_backlight_level(None), Backlight::Off);
        assert!(!can_cycle_backlight(None));
        assert!(can_cycle_backlight(Some(Backlight::Low)));
        assert!(!can_cycle_fn_lock(None));
        assert!(can_cycle_fn_lock(Some(FnLockMode::Multimedia)));

        assert_eq!(
            next_win_key_lock_mode(WinKeyLockMode::Normal),
            WinKeyLockMode::BlockStandalone
        );
        assert_eq!(
            next_win_key_lock_mode(WinKeyLockMode::BlockStandalone),
            WinKeyLockMode::Normal
        );
        assert_eq!(
            next_win_key_lock_mode(WinKeyLockMode::BlockAll),
            WinKeyLockMode::Normal
        );

        assert_eq!(
            next_fn_lock_mode(Some(FnLockMode::Multimedia)),
            FnLockMode::FunctionKeys
        );
        assert_eq!(
            next_fn_lock_mode(Some(FnLockMode::FunctionKeys)),
            FnLockMode::Multimedia
        );
        assert_eq!(next_fn_lock_mode(None), FnLockMode::Multimedia);

        assert_eq!(next_eye_care_color_mode(Eye::Off), Eye::Ebook);
        assert_eq!(next_eye_care_color_mode(Eye::Ebook), Eye::Comfort);
        assert_eq!(next_eye_care_color_mode(Eye::Comfort), Eye::Off);

        let spaces = [Space::Native, Space::Srgb, Space::P3];
        assert_eq!(next_color_space(Space::Native, &spaces), Space::Srgb);
        assert_eq!(next_color_space(Space::Srgb, &spaces), Space::P3);
        assert_eq!(next_color_space(Space::P3, &spaces), Space::Native);
        assert_eq!(next_color_space(Space::MagicVivid, &spaces), Space::Native);
        assert_eq!(next_color_space(Space::P3, &[]), Space::P3);

        use TouchpadHapticsLevel as Haptics;
        use TouchpadPressureSensitivity as Pressure;
        assert_eq!(
            next_touchpad_pressure(Some(Pressure::Low)),
            Pressure::High
        );
        assert_eq!(
            next_touchpad_pressure(Some(Pressure::High)),
            Pressure::Low
        );
        assert_eq!(next_touchpad_pressure(None), Pressure::Low);
        assert_eq!(
            next_touchpad_haptics(Some(Haptics::Low)),
            Haptics::Medium
        );
        assert_eq!(
            next_touchpad_haptics(Some(Haptics::Medium)),
            Haptics::High
        );
        assert_eq!(
            next_touchpad_haptics(Some(Haptics::High)),
            Haptics::Low
        );
        assert_eq!(next_touchpad_haptics(None), Haptics::Low);

        assert_eq!(
            next_microphone_scene(Some(MicrophoneScene::Single)),
            MicrophoneScene::Group
        );
        assert_eq!(
            next_microphone_scene(Some(MicrophoneScene::Group)),
            MicrophoneScene::Ambient
        );
        assert_eq!(
            next_microphone_scene(Some(MicrophoneScene::Ambient)),
            MicrophoneScene::Single
        );
        assert_eq!(next_microphone_scene(None), MicrophoneScene::Single);

        let profiles = [AudioProfile::Smart, AudioProfile::Game, AudioProfile::Music];
        assert_eq!(next_speaker_profile(None, &profiles), Some(AudioProfile::Smart));
        assert_eq!(
            next_speaker_profile(Some(AudioProfile::Smart), &profiles),
            Some(AudioProfile::Game)
        );
        assert_eq!(
            next_speaker_profile(Some(AudioProfile::Music), &profiles),
            Some(AudioProfile::Smart)
        );
        assert_eq!(
            next_speaker_profile(Some(AudioProfile::Movie), &profiles),
            Some(AudioProfile::Smart)
        );
        assert_eq!(next_speaker_profile(Some(AudioProfile::Smart), &[]), None);

        use WindowsPowerMode as Power;
        assert_eq!(
            next_windows_power_mode(Some(Power::BestPowerEfficiency), true),
            Power::Balanced
        );
        assert_eq!(
            next_windows_power_mode(Some(Power::Balanced), true),
            Power::BestPerformance
        );
        assert_eq!(
            next_windows_power_mode(Some(Power::BestPerformance), true),
            Power::BestPowerEfficiency
        );
        assert_eq!(
            next_windows_power_mode(Some(Power::Balanced), false),
            Power::BestPowerEfficiency
        );
        assert_eq!(
            next_windows_power_mode(None, true),
            Power::Balanced
        );

        assert!(can_toggle_one_time_full_charge(Some(Battery::Home), None));
        assert!(can_toggle_one_time_full_charge(Some(Battery::Office), None));
        assert!(can_toggle_one_time_full_charge(Some(Battery::Travel), None));
        assert!(!can_toggle_one_time_full_charge(Some(Battery::Disabled), None));
        assert!(!can_toggle_one_time_full_charge(None, None));
        assert!(can_toggle_one_time_full_charge(
            Some(Battery::Disabled),
            Some(Battery::Office)
        ));
    }

    #[test]
    fn adaptive_grid_helpers() {
        assert_eq!(resolve_column_count(0, 1000), 1);
        assert_eq!(resolve_column_count(1, 1000), 1);
        assert_eq!(resolve_column_count(4, 1000), 2);
        assert_eq!(resolve_column_count(7, 1000), 3);
        assert_eq!(resolve_column_count(8, 1000), 4);
        assert_eq!(resolve_column_count(8, 300), 1);
        assert_eq!(resolve_column_count(8, 450), 2);
        assert_eq!(resolve_column_count_with_min(8, 1000, 0), 4);

        assert_eq!(move_focus_index(1, 6, 3, 0, 1), Some(2));
        assert_eq!(move_focus_index(2, 6, 3, 0, 1), None);
        assert_eq!(move_focus_index(1, 6, 3, 0, -1), Some(0));
        assert_eq!(move_focus_index(0, 6, 3, 0, -1), None);
        assert_eq!(move_focus_index(1, 6, 3, 1, 0), Some(4));
        assert_eq!(move_focus_index(4, 6, 3, 1, 0), None);
        assert_eq!(move_focus_index(4, 6, 3, -1, 0), Some(1));
        assert_eq!(move_focus_index(1, 6, 3, -1, 0), None);
        assert_eq!(move_focus_index(-1, 6, 3, 0, 1), None);
        assert_eq!(move_focus_index(6, 6, 3, 0, 1), None);
        assert_eq!(move_focus_index(0, 6, 0, 0, 1), None);
        assert_eq!(move_focus_index(0, 6, 3, 0, 0), None);

        assert_eq!(compute_insert_destination(2, 3, false), 2);
        assert_eq!(compute_insert_destination(2, 2, false), 2);
        assert_eq!(compute_insert_destination(2, 2, true), 2);
        assert_eq!(compute_insert_destination(0, 4, true), 4);
        assert_eq!(compute_insert_destination(4, 0, false), 0);
        assert_eq!(compute_insert_destination(4, 0, true), 1);
    }

    #[test]
    fn tile_animation_delay_matches_golden() {
        assert_eq!(
            compute_tile_anim_delay_milliseconds(true, true, 1000, &[], 1000),
            16
        );
        assert_eq!(
            compute_tile_anim_delay_milliseconds(true, false, 1000, &[i64::MAX], 1000),
            0
        );
        assert_eq!(
            compute_tile_anim_delay_milliseconds(true, false, 1000, &[2500], 1000),
            1500
        );
        assert_eq!(
            compute_tile_anim_delay_milliseconds(false, true, 1000, &[1500], 1000),
            500
        );
        assert_eq!(
            compute_tile_anim_delay_milliseconds(false, true, 1000, &[1500, 1200], 1000),
            200
        );
        assert_eq!(
            compute_tile_anim_delay_milliseconds(false, false, 1000, &[900, 1000, i64::MAX], 1000),
            0
        );
    }

    #[test]
    fn fresh_snapshot_helper() {
        let now = 638_000_000_000_000_000;
        assert!(has_fresh_snapshot(true, Some(now - 10 * 10_000_000), now));
        assert!(!has_fresh_snapshot(true, Some(now - 31 * 10_000_000), now));
        assert!(!has_fresh_snapshot(false, Some(now), now));
        assert!(!has_fresh_snapshot(true, None, now));
    }
}

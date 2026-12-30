//! Pure performance-mode, Windows power-mode and GPU-mode protocol logic.

use serde::{Deserialize, Serialize};

/// The three performance modes of the HONOR firmware.
///
/// The raw values are what the EC reports from `0x0E04` and accepts in byte 2 of the
/// `0x0F04` write payload: 0 smart, 1 high performance, 3 HUNTER (狂战).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum PerformanceMode {
    Smart,
    Performance,
    Hunter,
}

impl PerformanceMode {
    pub const ALL: [PerformanceMode; 3] = [Self::Smart, Self::Performance, Self::Hunter];
    pub const GET_COMMAND: u64 = 0x0000_0E04;

    pub fn raw(self) -> u8 {
        match self {
            Self::Smart => 0,
            Self::Performance => 1,
            Self::Hunter => 3,
        }
    }

    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Smart),
            1 => Some(Self::Performance),
            3 => Some(Self::Hunter),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Smart => Self::Performance,
            Self::Performance => Self::Hunter,
            Self::Hunter => Self::Smart,
        }
    }

    /// The 64-bit `0x0F04` command with the mode byte in bits 16-23.
    pub fn command(self) -> u64 {
        0x0000_0F04 | ((self.raw() as u64) << 16)
    }

    /// The two legacy boolean registry flags projected from this three-state mode.
    pub fn flags(self) -> (bool, bool) {
        match self {
            Self::Smart => (false, false),
            Self::Performance => (true, false),
            Self::Hunter => (false, true),
        }
    }

    /// Projects the legacy flags; HUNTER wins when both are set.
    pub fn from_flags(performance_active: bool, hunter_active: bool) -> Self {
        if hunter_active {
            Self::Hunter
        } else if performance_active {
            Self::Performance
        } else {
            Self::Smart
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smart => "Smart",
            Self::Performance => "Performance",
            Self::Hunter => "Hunter",
        }
    }

    /// Accepts enum names (case-insensitive), the Chinese UI names, the legacy boolean
    /// values ("true" high performance, "false" smart) and the raw firmware values 0/1/3.
    /// Raw value 2 is retired and rejected.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        match text.to_ascii_lowercase().as_str() {
            "smart" | "false" | "0" | "智能" | "умный" => Some(Self::Smart),
            "performance" | "high" | "true" | "1" | "高能" | "высокая" | "высокая производительность" => {
                Some(Self::Performance)
            }
            "hunter" | "3" | "狂战" | "hunter (狂战)" | "режим hunter" => Some(Self::Hunter),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceBlockReason {
    /// Performance mode is available only while the charger is connected.
    AcPowerRequired,
    /// Performance mode requires at least 20% battery charge.
    BatteryBelowMinimum,
}

pub const MIN_PERFORMANCE_BATTERY_PERCENT: u8 = 20;

/// Reads the raw mode byte from a `0x0E04` response (byte 1); unknown values are ignored.
pub fn parse_performance_mode_response(output: &[u8]) -> Option<PerformanceMode> {
    output
        .get(1)
        .copied()
        .and_then(PerformanceMode::from_raw)
}

/// `PerformanceModePolicy.CanEnable`: AC power is required, and a known battery level must
/// be at least 20%. An unknown level is allowed because the machine is already on AC.
pub fn can_enable_performance(ac_online: bool, battery_percent: Option<u8>) -> bool {
    performance_block_reason(ac_online, battery_percent).is_none()
}

pub fn performance_block_reason(
    ac_online: bool,
    battery_percent: Option<u8>,
) -> Option<PerformanceBlockReason> {
    if !ac_online {
        return Some(PerformanceBlockReason::AcPowerRequired);
    }
    if matches!(battery_percent, Some(percent) if percent < MIN_PERFORMANCE_BATTERY_PERCENT) {
        return Some(PerformanceBlockReason::BatteryBelowMinimum);
    }
    None
}

/// Whether startup should re-apply a manual performance-mode preference.
pub fn should_restore_manual_performance_at_startup(
    auto_switch_enabled: bool,
    preferred_performance: Option<bool>,
    current_performance: bool,
    hunter_active: bool,
    can_enable: bool,
) -> bool {
    !auto_switch_enabled
        && preferred_performance == Some(true)
        && !current_performance
        && !hunter_active
        && can_enable
}

/// Windows 10/11 power-mode slider values (also stored in the settings registry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum WindowsPowerMode {
    BestPowerEfficiency,
    Balanced,
    BestPerformance,
}

impl WindowsPowerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BestPowerEfficiency => "BestPowerEfficiency",
            Self::Balanced => "Balanced",
            Self::BestPerformance => "BestPerformance",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "bestpowerefficiency" | "bestefficiency" | "efficiency" | "0" => {
                Some(Self::BestPowerEfficiency)
            }
            "balanced" | "1" => Some(Self::Balanced),
            "bestperformance" | "performance" | "2" => Some(Self::BestPerformance),
            _ => None,
        }
    }

    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::BestPowerEfficiency),
            1 => Some(Self::Balanced),
            2 => Some(Self::BestPerformance),
            _ => None,
        }
    }

    pub fn raw(self) -> u8 {
        match self {
            Self::BestPowerEfficiency => 0,
            Self::Balanced => 1,
            Self::BestPerformance => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerLineStatus {
    Online,
    Offline,
    Unknown,
}

/// High performance requires AC power, so battery auto-switch never holds BestPerformance.
pub fn normalize_battery_power_mode(mode: WindowsPowerMode) -> WindowsPowerMode {
    if mode == WindowsPowerMode::BestPerformance {
        WindowsPowerMode::Balanced
    } else {
        mode
    }
}

pub fn resolve_target_for_power_line(
    auto_switch: bool,
    power_line: PowerLineStatus,
    on_battery: WindowsPowerMode,
    on_ac: WindowsPowerMode,
) -> Option<WindowsPowerMode> {
    if !auto_switch {
        return None;
    }
    match power_line {
        PowerLineStatus::Online => Some(on_ac),
        PowerLineStatus::Offline => Some(normalize_battery_power_mode(on_battery)),
        PowerLineStatus::Unknown => None,
    }
}

/// Chooses the Windows power mode to restore when leaving BIOS high performance, so
/// Windows never stays on BestPerformance while Standard mode is active.
pub fn resolve_restore_power_mode(
    auto_switch: bool,
    power_line: PowerLineStatus,
    on_battery: WindowsPowerMode,
    on_ac: WindowsPowerMode,
    previous_before_performance: Option<WindowsPowerMode>,
) -> WindowsPowerMode {
    if auto_switch {
        if power_line == PowerLineStatus::Offline {
            return normalize_battery_power_mode(on_battery);
        }
        if power_line == PowerLineStatus::Online && on_ac != WindowsPowerMode::BestPerformance {
            return on_ac;
        }
    }
    if let Some(previous) = previous_before_performance {
        if previous != WindowsPowerMode::BestPerformance {
            return previous;
        }
    }
    WindowsPowerMode::Balanced
}

pub fn should_retry_ac_performance_on_status_change(
    pending_ac_performance: bool,
    auto_switch: bool,
    on_ac: WindowsPowerMode,
    previous_power_line: PowerLineStatus,
    current_power_line: PowerLineStatus,
    can_enable_performance: bool,
) -> bool {
    if !auto_switch || current_power_line != PowerLineStatus::Online || on_ac != WindowsPowerMode::BestPerformance {
        return false;
    }
    if previous_power_line != PowerLineStatus::Online {
        return can_enable_performance;
    }
    pending_ac_performance && can_enable_performance
}

pub fn should_commit_auto_switch(
    start_auto_generation: i32,
    current_auto_generation: i32,
    auto_switch_enabled: bool,
    start_target: Option<WindowsPowerMode>,
    current_target: Option<WindowsPowerMode>,
) -> bool {
    auto_switch_enabled
        && start_auto_generation == current_auto_generation
        && start_target.is_some()
        && start_target == current_target
}

/// Snapshot to keep before switching into high performance; `None` when the overlay is
/// unsupported, the active plan is not Balanced, or the current mode is already performance.
pub fn remember_power_mode_before_performance(
    overlay_supported: bool,
    balanced_scheme_active: bool,
    current_mode: Option<WindowsPowerMode>,
) -> Option<WindowsPowerMode> {
    if !overlay_supported || !balanced_scheme_active {
        return None;
    }
    match current_mode {
        Some(mode) if mode != WindowsPowerMode::BestPerformance => Some(mode),
        _ => None,
    }
}

pub const BALANCED_SCHEME_GUID: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
pub const BEST_POWER_EFFICIENCY_OVERLAY_GUID: &str = "961cc777-2547-4f9d-8174-7d86181b8a7a";
pub const BALANCED_OVERLAY_GUID: &str = "00000000-0000-0000-0000-000000000000";
pub const BEST_PERFORMANCE_OVERLAY_GUID: &str = "ded574b5-45a0-4f42-8737-46345c09c238";

fn compact_guid(guid: &str) -> String {
    guid.trim()
        .trim_matches(|ch| ch == '{' || ch == '}')
        .chars()
        .filter(|ch| *ch != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn is_balanced_scheme_guid(guid: &str) -> bool {
    compact_guid(guid) == compact_guid(BALANCED_SCHEME_GUID)
}

pub fn overlay_guid(mode: WindowsPowerMode) -> &'static str {
    match mode {
        WindowsPowerMode::BestPowerEfficiency => BEST_POWER_EFFICIENCY_OVERLAY_GUID,
        WindowsPowerMode::Balanced => BALANCED_OVERLAY_GUID,
        WindowsPowerMode::BestPerformance => BEST_PERFORMANCE_OVERLAY_GUID,
    }
}

pub fn power_mode_from_overlay_guid(guid: &str) -> WindowsPowerMode {
    let compact = compact_guid(guid);
    if compact == compact_guid(BEST_POWER_EFFICIENCY_OVERLAY_GUID) {
        WindowsPowerMode::BestPowerEfficiency
    } else if compact == compact_guid(BEST_PERFORMANCE_OVERLAY_GUID) {
        WindowsPowerMode::BestPerformance
    } else {
        WindowsPowerMode::Balanced
    }
}

/// Graphics modes stored in the firmware: 0 integrated, 1 discrete (MUX), 2 hybrid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum GpuMode {
    Integrated,
    Discrete,
    Hybrid,
}

impl GpuMode {
    pub const ALL: [GpuMode; 3] = [Self::Integrated, Self::Discrete, Self::Hybrid];

    pub fn raw(self) -> u8 {
        match self {
            Self::Integrated => 0,
            Self::Discrete => 1,
            Self::Hybrid => 2,
        }
    }

    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Integrated),
            1 => Some(Self::Discrete),
            2 => Some(Self::Hybrid),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integrated => "Integrated",
            Self::Discrete => "Discrete",
            Self::Hybrid => "Hybrid",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "integrated" | "igpu" | "0" => Some(Self::Integrated),
            "discrete" | "dgpu" | "mux" | "1" => Some(Self::Discrete),
            "hybrid" | "2" => Some(Self::Hybrid),
            _ => None,
        }
    }
}

pub const IOCTL_MN_DEVICE: u32 = 0x8000_2000;
pub const GPU_MODE_QUERY_COMMAND: u32 = 0x0000_2B06;
pub const GPU_MODE_SET_COMMAND: u32 = 0x0000_3A06;
pub const GPU_MODE_DEVICE_PATH: &str = r"\\.\MNDevice";
pub const GPU_MODE_HELPER_DIRECTORY: &str = "GpuModeHelper";
pub const GPU_MODE_HELPER_NAME: &str = "HnPerfPowerNexus.exe";
pub const GPU_MODE_HELPER_TIMEOUT_MS: u32 = 8_000;

pub fn build_gpu_mode_query_input() -> u32 {
    GPU_MODE_QUERY_COMMAND
}

pub fn build_gpu_mode_set_packed(mode: GpuMode) -> u32 {
    GPU_MODE_SET_COMMAND | ((mode.raw() as u32) << 16)
}

/// Packs the 8-byte IOCTL input: version 1 followed by the packed command, both LE.
pub fn pack_gpu_mode_ioctl_input(packed: u32) -> [u8; 8] {
    let mut input = [0u8; 8];
    input[..4].copy_from_slice(&1u32.to_le_bytes());
    input[4..].copy_from_slice(&packed.to_le_bytes());
    input
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuModeQueryResult {
    pub ok: bool,
    pub mode: Option<GpuMode>,
    pub raw: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuModeSetResult {
    pub ok: bool,
    pub next_mode: Option<GpuMode>,
    pub raw: u32,
}

/// Decodes the 32-bit query output: function result in byte 0, mode in byte 1.
pub fn decode_gpu_mode_query(raw: u32) -> GpuModeQueryResult {
    let function_result = (raw & 0xFF) as u8;
    let mode_raw = ((raw >> 8) & 0xFF) as u8;
    match (function_result, GpuMode::from_raw(mode_raw)) {
        (0, Some(mode)) => GpuModeQueryResult {
            ok: true,
            mode: Some(mode),
            raw,
        },
        _ => GpuModeQueryResult {
            ok: false,
            mode: None,
            raw,
        },
    }
}

/// Decodes the 32-bit set output: function result in byte 0, next-boot mode in byte 1.
pub fn decode_gpu_mode_set(requested: GpuMode, raw: u32) -> GpuModeSetResult {
    let function_result = (raw & 0xFF) as u8;
    let next_raw = ((raw >> 8) & 0xFF) as u8;
    if function_result == 0 && next_raw == requested.raw() {
        GpuModeSetResult {
            ok: true,
            next_mode: Some(requested),
            raw,
        }
    } else {
        GpuModeSetResult {
            ok: false,
            next_mode: None,
            raw,
        }
    }
}

// GPU overclock offsets through HONOR HNSDK (values in MHz; the SDK takes kHz).
pub const DEFAULT_GPU_CORE_OFFSET_MHZ: i32 = 150;
pub const DEFAULT_GPU_MEMORY_OFFSET_MHZ: i32 = 300;
pub const MAX_GPU_CORE_OFFSET_MHZ: i32 = 200;
pub const MAX_GPU_MEMORY_OFFSET_MHZ: i32 = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuOverclockOffsets {
    pub core_mhz: i32,
    pub memory_mhz: i32,
}

impl Default for GpuOverclockOffsets {
    fn default() -> Self {
        Self {
            core_mhz: DEFAULT_GPU_CORE_OFFSET_MHZ,
            memory_mhz: DEFAULT_GPU_MEMORY_OFFSET_MHZ,
        }
    }
}

impl GpuOverclockOffsets {
    pub fn new(core_mhz: i32, memory_mhz: i32) -> Self {
        Self {
            core_mhz,
            memory_mhz,
        }
    }

    pub fn normalized(self) -> Self {
        Self {
            core_mhz: normalize_gpu_core_offset(self.core_mhz),
            memory_mhz: normalize_gpu_memory_offset(self.memory_mhz),
        }
    }

    /// Applies zero targets when overclock is disabled.
    pub fn targets(self, enabled: bool) -> (i32, i32) {
        let normalized = self.normalized();
        if enabled {
            (normalized.core_mhz, normalized.memory_mhz)
        } else {
            (0, 0)
        }
    }

    pub fn format_payload(self) -> String {
        format!("{},{}", self.core_mhz, self.memory_mhz)
    }
}

pub fn normalize_gpu_core_offset(value: i32) -> i32 {
    value.clamp(0, MAX_GPU_CORE_OFFSET_MHZ)
}

pub fn normalize_gpu_memory_offset(value: i32) -> i32 {
    value.clamp(0, MAX_GPU_MEMORY_OFFSET_MHZ)
}

/// Parses `"core,memory"` and rejects values outside the allowed ranges.
pub fn parse_gpu_overclock_offsets(value: &str) -> Option<GpuOverclockOffsets> {
    let parts: Vec<&str> = value.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        return None;
    }
    let core = parts[0].parse::<i32>().ok()?;
    let memory = parts[1].parse::<i32>().ok()?;
    if core != normalize_gpu_core_offset(core) || memory != normalize_gpu_memory_offset(memory) {
        return None;
    }
    Some(GpuOverclockOffsets {
        core_mhz: core,
        memory_mhz: memory,
    })
}

/// Resolves defaults from XML values (0/absent falls back to the vendor defaults).
pub fn gpu_overclock_defaults_from_xml_values(
    core_mhz: Option<i32>,
    memory_mhz: Option<i32>,
) -> GpuOverclockOffsets {
    let core = core_mhz.filter(|value| *value > 0).unwrap_or(DEFAULT_GPU_CORE_OFFSET_MHZ);
    let memory = memory_mhz
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_GPU_MEMORY_OFFSET_MHZ);
    GpuOverclockOffsets {
        core_mhz: normalize_gpu_core_offset(core),
        memory_mhz: normalize_gpu_memory_offset(memory),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_mode_parse_follows_firmware_contract() {
        assert_eq!(PerformanceMode::parse("Smart"), Some(PerformanceMode::Smart));
        assert_eq!(
            PerformanceMode::parse("performance"),
            Some(PerformanceMode::Performance)
        );
        assert_eq!(PerformanceMode::parse("HUNTER"), Some(PerformanceMode::Hunter));
        assert_eq!(PerformanceMode::parse("true"), Some(PerformanceMode::Performance));
        assert_eq!(PerformanceMode::parse("false"), Some(PerformanceMode::Smart));
        assert_eq!(PerformanceMode::parse(" True "), Some(PerformanceMode::Performance));
        assert_eq!(PerformanceMode::parse("1"), Some(PerformanceMode::Performance));
        assert_eq!(PerformanceMode::parse("3"), Some(PerformanceMode::Hunter));
        assert_eq!(PerformanceMode::parse("狂战"), Some(PerformanceMode::Hunter));
        assert_eq!(PerformanceMode::parse("高能"), Some(PerformanceMode::Performance));
        assert_eq!(PerformanceMode::parse("智能"), Some(PerformanceMode::Smart));
        assert_eq!(PerformanceMode::parse("2"), None);
        assert_eq!(PerformanceMode::parse(""), None);
        assert_eq!(PerformanceMode::parse("   "), None);
        assert_eq!(PerformanceMode::parse("turbo"), None);
    }

    #[test]
    fn performance_mode_commands_and_cycles() {
        assert_eq!(PerformanceMode::Smart.command(), 0x0000_0F04);
        assert_eq!(PerformanceMode::GET_COMMAND, 0x0000_0E04);
        assert_eq!(parse_performance_mode_response(&[0x00, 0x00]), Some(PerformanceMode::Smart));
        assert_eq!(parse_performance_mode_response(&[0x00, 0x01]), Some(PerformanceMode::Performance));
        assert_eq!(parse_performance_mode_response(&[0x00, 0x03]), Some(PerformanceMode::Hunter));
        assert_eq!(parse_performance_mode_response(&[0x00, 0x02]), None);
        assert_eq!(parse_performance_mode_response(&[0x00]), None);
        assert_eq!(PerformanceMode::Performance.command(), 0x0001_0F04);
        assert_eq!(PerformanceMode::Hunter.command(), 0x0003_0F04);
        assert_eq!(PerformanceMode::Smart.next(), PerformanceMode::Performance);
        assert_eq!(PerformanceMode::Performance.next(), PerformanceMode::Hunter);
        assert_eq!(PerformanceMode::Hunter.next(), PerformanceMode::Smart);
        assert_eq!(PerformanceMode::from_raw(2), None);
        assert_eq!(PerformanceMode::from_flags(false, true), PerformanceMode::Hunter);
        assert_eq!(PerformanceMode::Hunter.flags(), (false, true));
        assert_eq!(PerformanceMode::Performance.flags(), (true, false));
    }

    #[test]
    fn performance_policy_matches_ac_and_charge_rules() {
        assert!(can_enable_performance(true, Some(20)));
        assert!(can_enable_performance(true, Some(80)));
        assert!(can_enable_performance(true, None));
        assert!(!can_enable_performance(false, Some(100)));
        assert!(!can_enable_performance(true, Some(19)));
        assert_eq!(
            performance_block_reason(false, Some(100)),
            Some(PerformanceBlockReason::AcPowerRequired)
        );
        assert_eq!(
            performance_block_reason(true, Some(10)),
            Some(PerformanceBlockReason::BatteryBelowMinimum)
        );

        assert!(should_restore_manual_performance_at_startup(
            false,
            Some(true),
            false,
            false,
            true
        ));
        assert!(!should_restore_manual_performance_at_startup(
            true,
            Some(true),
            false,
            false,
            true
        ));
        assert!(!should_restore_manual_performance_at_startup(
            false,
            Some(false),
            false,
            false,
            true
        ));
        assert!(!should_restore_manual_performance_at_startup(
            false,
            Some(true),
            true,
            false,
            true
        ));
        assert!(!should_restore_manual_performance_at_startup(
            false,
            Some(true),
            false,
            true,
            true
        ));
        assert!(!should_restore_manual_performance_at_startup(
            false,
            Some(true),
            false,
            false,
            false
        ));
    }

    #[test]
    fn windows_power_mode_rules_match_golden_cases() {
        use WindowsPowerMode::*;
        assert_eq!(normalize_battery_power_mode(BestPerformance), Balanced);
        assert_eq!(normalize_battery_power_mode(BestPowerEfficiency), BestPowerEfficiency);

        assert_eq!(
            resolve_target_for_power_line(false, PowerLineStatus::Online, BestPowerEfficiency, BestPerformance),
            None
        );
        assert_eq!(
            resolve_target_for_power_line(true, PowerLineStatus::Online, BestPowerEfficiency, BestPerformance),
            Some(BestPerformance)
        );
        assert_eq!(
            resolve_target_for_power_line(true, PowerLineStatus::Offline, BestPerformance, BestPerformance),
            Some(Balanced)
        );
        assert_eq!(
            resolve_target_for_power_line(true, PowerLineStatus::Unknown, Balanced, Balanced),
            None
        );

        assert_eq!(
            resolve_restore_power_mode(true, PowerLineStatus::Offline, BestPowerEfficiency, Balanced, Some(Balanced)),
            BestPowerEfficiency
        );
        assert_eq!(
            resolve_restore_power_mode(true, PowerLineStatus::Online, BestPowerEfficiency, Balanced, Some(BestPowerEfficiency)),
            Balanced
        );
        assert_eq!(
            resolve_restore_power_mode(
                true,
                PowerLineStatus::Online,
                BestPowerEfficiency,
                BestPerformance,
                Some(BestPowerEfficiency)
            ),
            BestPowerEfficiency
        );
        assert_eq!(
            resolve_restore_power_mode(false, PowerLineStatus::Online, BestPowerEfficiency, Balanced, Some(BestPerformance)),
            Balanced
        );

        assert!(should_retry_ac_performance_on_status_change(
            false,
            true,
            BestPerformance,
            PowerLineStatus::Offline,
            PowerLineStatus::Online,
            true
        ));
        assert!(!should_retry_ac_performance_on_status_change(
            false,
            true,
            BestPerformance,
            PowerLineStatus::Online,
            PowerLineStatus::Online,
            true
        ));
        assert!(should_retry_ac_performance_on_status_change(
            true,
            true,
            BestPerformance,
            PowerLineStatus::Online,
            PowerLineStatus::Online,
            true
        ));
        assert!(!should_retry_ac_performance_on_status_change(
            true,
            true,
            BestPerformance,
            PowerLineStatus::Online,
            PowerLineStatus::Online,
            false
        ));

        assert!(should_commit_auto_switch(1, 1, true, Some(BestPerformance), Some(BestPerformance)));
        assert!(!should_commit_auto_switch(1, 2, true, Some(BestPerformance), Some(BestPerformance)));
        assert!(!should_commit_auto_switch(1, 1, false, Some(BestPerformance), Some(BestPerformance)));
        assert!(!should_commit_auto_switch(1, 1, true, Some(BestPerformance), Some(Balanced)));

        assert_eq!(
            remember_power_mode_before_performance(true, true, Some(BestPowerEfficiency)),
            Some(BestPowerEfficiency)
        );
        assert_eq!(remember_power_mode_before_performance(true, true, Some(BestPerformance)), None);
        assert_eq!(remember_power_mode_before_performance(false, true, Some(Balanced)), None);
        assert_eq!(remember_power_mode_before_performance(true, false, Some(Balanced)), None);
    }

    #[test]
    fn windows_power_mode_guid_mapping() {
        assert!(is_balanced_scheme_guid("{381B4222-F694-41F0-9685-FF5BB260DF2E}"));
        assert!(!is_balanced_scheme_guid(BEST_PERFORMANCE_OVERLAY_GUID));
        assert_eq!(
            power_mode_from_overlay_guid(BEST_POWER_EFFICIENCY_OVERLAY_GUID),
            WindowsPowerMode::BestPowerEfficiency
        );
        assert_eq!(
            power_mode_from_overlay_guid(BEST_PERFORMANCE_OVERLAY_GUID),
            WindowsPowerMode::BestPerformance
        );
        assert_eq!(power_mode_from_overlay_guid(BALANCED_OVERLAY_GUID), WindowsPowerMode::Balanced);
        assert_eq!(power_mode_from_overlay_guid("unknown"), WindowsPowerMode::Balanced);
        assert_eq!(WindowsPowerMode::parse("BestPerformance"), Some(WindowsPowerMode::BestPerformance));
        assert_eq!(WindowsPowerMode::parse("bogus"), None);
    }

    #[test]
    fn gpu_mode_protocol_round_trips() {
        assert_eq!(build_gpu_mode_query_input(), 0x0000_2B06);
        assert_eq!(build_gpu_mode_set_packed(GpuMode::Integrated), 0x0000_3A06);
        assert_eq!(build_gpu_mode_set_packed(GpuMode::Discrete), 0x0001_3A06);
        assert_eq!(build_gpu_mode_set_packed(GpuMode::Hybrid), 0x0002_3A06);
        assert_eq!(
            pack_gpu_mode_ioctl_input(0x0001_3A06),
            [1, 0, 0, 0, 0x06, 0x3A, 0x01, 0x00]
        );

        let ok = decode_gpu_mode_query(0x0000_0100);
        assert!(ok.ok);
        assert_eq!(ok.mode, Some(GpuMode::Discrete));
        assert!(!decode_gpu_mode_query(0x0000_0105).ok);
        assert!(!decode_gpu_mode_query(0x0000_0300).ok);
        assert_eq!(decode_gpu_mode_query(0x0000_0000).mode, Some(GpuMode::Integrated));
        assert_eq!(decode_gpu_mode_query(0x0000_0200).mode, Some(GpuMode::Hybrid));

        let set_ok = decode_gpu_mode_set(GpuMode::Hybrid, 0x0000_0200);
        assert!(set_ok.ok);
        assert_eq!(set_ok.next_mode, Some(GpuMode::Hybrid));
        assert!(!decode_gpu_mode_set(GpuMode::Hybrid, 0x0000_0100).ok);
        assert!(!decode_gpu_mode_set(GpuMode::Hybrid, 0x0000_0201).ok);
        assert_eq!(GpuMode::parse("discrete"), Some(GpuMode::Discrete));
        assert_eq!(GpuMode::parse("9"), None);
    }

    #[test]
    fn gpu_overclock_ranges_and_parse() {
        assert_eq!(normalize_gpu_core_offset(999), MAX_GPU_CORE_OFFSET_MHZ);
        assert_eq!(normalize_gpu_memory_offset(-4), 0);
        assert_eq!(
            parse_gpu_overclock_offsets("150,300"),
            Some(GpuOverclockOffsets::new(150, 300))
        );
        assert_eq!(
            parse_gpu_overclock_offsets(" 0 , 0 "),
            Some(GpuOverclockOffsets::new(0, 0))
        );
        assert_eq!(parse_gpu_overclock_offsets("201,300"), None);
        assert_eq!(parse_gpu_overclock_offsets("150,-1"), None);
        assert_eq!(parse_gpu_overclock_offsets("150"), None);
        assert_eq!(parse_gpu_overclock_offsets("150,300,0"), None);
        assert_eq!(parse_gpu_overclock_offsets("abc,300"), None);

        let offsets = GpuOverclockOffsets::new(250, 500).normalized();
        assert_eq!(offsets, GpuOverclockOffsets::new(200, 400));
        assert_eq!(offsets.targets(false), (0, 0));
        assert_eq!(offsets.targets(true), (200, 400));
        assert_eq!(offsets.format_payload(), "200,400");

        assert_eq!(
            gpu_overclock_defaults_from_xml_values(Some(180), Some(320)),
            GpuOverclockOffsets::new(180, 320)
        );
        assert_eq!(
            gpu_overclock_defaults_from_xml_values(Some(0), None),
            GpuOverclockOffsets::default()
        );
        assert_eq!(GpuOverclockOffsets::default(), GpuOverclockOffsets::new(150, 300));
    }
}

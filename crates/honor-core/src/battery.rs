//! Battery protection modes, charge thresholds, capacity parsing and charger helpers.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum BatteryProtectionMode {
    Disabled,
    Home,
    Office,
    Travel,
}

impl BatteryProtectionMode {
    pub const ALL: [BatteryProtectionMode; 4] = [
        Self::Disabled,
        Self::Home,
        Self::Office,
        Self::Travel,
    ];

    pub fn raw(self) -> u8 {
        match self {
            Self::Disabled => 0,
            Self::Home => 1,
            Self::Office => 2,
            Self::Travel => 3,
        }
    }

    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Disabled),
            1 => Some(Self::Home),
            2 => Some(Self::Office),
            3 => Some(Self::Travel),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Home => "Home",
            Self::Office => "Office",
            Self::Travel => "Travel",
        }
    }

    /// Accepts enum names case-insensitively and the defined numeric values 0..=3.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if let Ok(raw) = text.parse::<i32>() {
            return u8::try_from(raw).ok().and_then(Self::from_raw);
        }
        match text.to_ascii_lowercase().as_str() {
            "disabled" => Some(Self::Disabled),
            "home" => Some(Self::Home),
            "office" => Some(Self::Office),
            "travel" => Some(Self::Travel),
            _ => None,
        }
    }

    /// Charge start and end thresholds that the mode writes to the EC.
    pub fn thresholds(self) -> (u8, u8) {
        match self {
            Self::Home => (40, 70),
            Self::Office => (70, 90),
            Self::Travel => (95, 100),
            Self::Disabled => (0, 100),
        }
    }

    /// Mode for the thresholds read from the EC; `None` when the pair is not one of ours.
    pub fn from_thresholds(start: u8, end: u8) -> Option<Self> {
        match (start, end) {
            (40, 70) => Some(Self::Home),
            (70, 90) => Some(Self::Office),
            (95, 100) => Some(Self::Travel),
            (0, 100) => Some(Self::Disabled),
            _ => None,
        }
    }

    /// Same mapping for optional EC readings (`None` when either byte is missing).
    pub fn from_thresholds_opt(start: Option<i32>, end: Option<i32>) -> Option<Self> {
        match (start, end) {
            (Some(40), Some(70)) => Some(Self::Home),
            (Some(70), Some(90)) => Some(Self::Office),
            (Some(95), Some(100)) => Some(Self::Travel),
            (Some(0), Some(100)) => Some(Self::Disabled),
            _ => None,
        }
    }

    /// 64-bit `0x1003` command with start in bits 16-23 and end in bits 24-31.
    pub fn command_for(start: u8, end: u8) -> u64 {
        0x0000_1003 | ((start as u64) << 16) | ((end as u64) << 24)
    }

    pub fn command(self) -> u64 {
        let (start, end) = self.thresholds();
        Self::command_for(start, end)
    }
}

/// `(0, 0)` is the transient pair written while turning the limit off; it is never a mode.
pub fn is_transitional_thresholds(start: Option<i32>, end: Option<i32>) -> bool {
    matches!((start, end), (Some(0), Some(0)))
}

/// Resolves the reported mode from fresh thresholds, keeping the transient `(0, 0)` pair
/// unknown instead of falling back to the stored mode.
pub fn resolve_battery_mode(
    fresh: bool,
    charge_start: Option<i32>,
    charge_end: Option<i32>,
    stored: Option<BatteryProtectionMode>,
) -> Option<BatteryProtectionMode> {
    if !fresh || charge_start.is_none() || charge_end.is_none() {
        return stored;
    }
    BatteryProtectionMode::from_thresholds_opt(charge_start, charge_end).or_else(|| {
        if is_transitional_thresholds(charge_start, charge_end) {
            None
        } else {
            stored
        }
    })
}

/// Parses a command-line value such as `"40,80"`. Rejects `(0,0)`, out-of-range pairs and
/// inverted pairs.
pub fn parse_battery_thresholds(value: &str) -> Option<(u8, u8)> {
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() != 2 {
        return None;
    }
    let start = parts[0].trim().parse::<i32>().ok()?;
    let end = parts[1].trim().parse::<i32>().ok()?;
    if start == 0 && end == 0 {
        return None;
    }
    if !(0..=100).contains(&start) || !(0..=100).contains(&end) || start > end {
        return None;
    }
    Some((start as u8, end as u8))
}

/// Guard for a silent one-time full charge restore that awaited a privileged write.
pub fn should_commit_one_time_restore(
    start_battery_generation: i32,
    current_battery_generation: i32,
    pending_mode: BatteryProtectionMode,
    current_one_time_mode: Option<BatteryProtectionMode>,
) -> bool {
    start_battery_generation == current_battery_generation
        && current_one_time_mode == Some(pending_mode)
}

/// Whether a pending one-time full charge should be restored now (unplugged or rebooted).
pub fn should_restore_one_time_full_charge(active: bool, unplugged: bool, rebooted: bool) -> bool {
    active && (unplugged || rebooted)
}

/// The mode a post-wake restore should write; `Empty` when no preferred mode is stored.
/// While one-time full charge stays active and plugged in, the limit stays Disabled.
pub fn desired_resume_mode(
    preferred: Option<BatteryProtectionMode>,
    one_time_full_charge_active: bool,
) -> Option<BatteryProtectionMode> {
    preferred.map(|mode| {
        if one_time_full_charge_active {
            BatteryProtectionMode::Disabled
        } else {
            mode
        }
    })
}

/// Builds the `bootid:<id>` stamp, or the legacy `bootUtcTicks|tick` stamp when the Windows
/// BootId value is unavailable.
pub fn format_boot_stamp(boot_id: Option<i32>, boot_utc_ticks: i64, tick_ms: i64) -> String {
    match boot_id {
        Some(id) => format!("bootid:{id}"),
        None => format!("{boot_utc_ticks}|{tick_ms}"),
    }
}

/// .NET ticks per millisecond (`Environment.TickCount64` is in milliseconds).
const TICKS_PER_MILLISECOND: i128 = 10_000;
/// Two minutes in .NET ticks: allowed skew between boot time estimates.
const MAX_LEGACY_BOOT_SKEW_TICKS: i128 = 2 * 60 * 10_000_000;

/// Pure form of `BatteryProtectionService.HasRebootedSince`.
///
/// A missing or malformed stamp is treated as rebooted so a restore is never skipped.
pub fn has_rebooted_since(
    stamp: Option<&str>,
    current_boot_id: Option<i32>,
    now_tick_ms: i64,
    now_utc_ticks: i64,
) -> bool {
    let Some(stamp) = stamp else {
        return true;
    };
    if stamp.is_empty() {
        return true;
    }
    if let Some(rest) = stamp.strip_prefix("bootid:") {
        let Ok(saved_boot_id) = rest.parse::<i32>() else {
            return true;
        };
        return current_boot_id != Some(saved_boot_id);
    }

    let parts: Vec<&str> = stamp.split('|').collect();
    if parts.len() != 2 {
        return true;
    }
    let (Ok(saved_boot_utc_ticks), Ok(saved_tick)) =
        (parts[0].parse::<i64>(), parts[1].parse::<i64>())
    else {
        return true;
    };
    if now_tick_ms < saved_tick {
        return true;
    }
    let current_boot_utc_ticks =
        now_utc_ticks as i128 - (now_tick_ms as i128) * TICKS_PER_MILLISECOND;
    let difference = (current_boot_utc_ticks - saved_boot_utc_ticks as i128).abs();
    difference > MAX_LEGACY_BOOT_SKEW_TICKS
}

// Battery percentage from Windows PowerStatus (BatteryChargeStatus bit values).
pub const BATTERY_CHARGE_STATUS_HIGH: u32 = 0x01;
pub const BATTERY_CHARGE_STATUS_LOW: u32 = 0x02;
pub const BATTERY_CHARGE_STATUS_CRITICAL: u32 = 0x04;
pub const BATTERY_CHARGE_STATUS_CHARGING: u32 = 0x08;
pub const BATTERY_CHARGE_STATUS_NO_SYSTEM_BATTERY: u32 = 0x80;
pub const BATTERY_CHARGE_STATUS_UNKNOWN: u32 = 0xFF;

pub(crate) fn round_half_even(value: f64) -> i64 {
    let floor = value.floor();
    let fraction = value - floor;
    if (fraction - 0.5).abs() <= 1e-9 {
        let floor_int = floor as i64;
        if floor_int % 2 == 0 {
            floor_int
        } else {
            floor_int + 1
        }
    } else {
        value.round() as i64
    }
}

/// Reads the reported battery percentage when Windows actually knows it.
///
/// `Unknown` is `0xFF` (all bits set), so it must be compared for equality rather than
/// masked; `NoSystemBattery` (`0x80`) is a real flag and blocks the reading.
pub fn battery_percent(status_flags: u32, life_percent: f32) -> Option<u8> {
    if status_flags == BATTERY_CHARGE_STATUS_UNKNOWN
        || (status_flags & BATTERY_CHARGE_STATUS_NO_SYSTEM_BATTERY) != 0
    {
        return None;
    }
    if !(0.0..=1.0).contains(&life_percent) {
        return None;
    }
    let rounded = round_half_even(life_percent as f64 * 100.0);
    Some(rounded.clamp(0, 100) as u8)
}

// Battery capacity IOCTL layouts.
pub const BATTERY_INFORMATION_SIZE: usize = 36;
pub const BATTERY_STATUS_SIZE: usize = 16;
pub const BATTERY_CAPACITY_RELATIVE_FLAG: u32 = 0x4000_0000;
pub const MAX_PLAUSIBLE_MILLIWATTS: i32 = 500_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryCapacity {
    pub design_milliwatt_hours: i64,
    pub full_charge_milliwatt_hours: i64,
    pub cycle_count: Option<i32>,
}

impl BatteryCapacity {
    /// Share of design capacity a full charge still holds, in percent, capped at 100.
    pub fn health_percent(self) -> Option<i32> {
        if self.design_milliwatt_hours <= 0 {
            return None;
        }
        let value = self.full_charge_milliwatt_hours as f64 * 100.0
            / self.design_milliwatt_hours as f64;
        Some(round_half_even(value).clamp(0, 100) as i32)
    }
}

pub fn is_relative_capacity(capabilities: u32) -> bool {
    (capabilities & BATTERY_CAPACITY_RELATIVE_FLAG) != 0
}

/// Parses a raw 36-byte `BATTERY_INFORMATION` buffer. Rejects relative-unit batteries and
/// zero capacities; omits cycle counts of 0 or less.
pub fn parse_battery_information(buffer: &[u8]) -> Option<BatteryCapacity> {
    if buffer.len() < BATTERY_INFORMATION_SIZE {
        return None;
    }
    let u32_at = |offset: usize| {
        u32::from_le_bytes([
            buffer[offset],
            buffer[offset + 1],
            buffer[offset + 2],
            buffer[offset + 3],
        ])
    };
    let capabilities = u32_at(0);
    if is_relative_capacity(capabilities) {
        return None;
    }
    let design = u32_at(12);
    let full = u32_at(16);
    let cycles = u32_at(32);
    if design == 0 || full == 0 {
        return None;
    }
    let cycle_count = if cycles > 0 && cycles <= i32::MAX as u32 {
        Some(cycles as i32)
    } else {
        None
    };
    Some(BatteryCapacity {
        design_milliwatt_hours: design as i64,
        full_charge_milliwatt_hours: full as i64,
        cycle_count,
    })
}

/// Parses a raw 16-byte `BATTERY_STATUS` buffer into charge/discharge watts.
pub fn parse_battery_status_rate(buffer: &[u8]) -> Option<f64> {
    if buffer.len() < BATTERY_STATUS_SIZE {
        return None;
    }
    let rate = i32::from_le_bytes([buffer[12], buffer[13], buffer[14], buffer[15]]);
    if rate == i32::MIN || rate == -1 || (rate as i64).abs() > MAX_PLAUSIBLE_MILLIWATTS as i64 {
        return None;
    }
    Some(rate as f64 / 1000.0)
}

// Power alert pure helpers.
pub const LOW_POWER_CHARGER_THRESHOLD_WATTS: i32 = 60;

pub fn is_low_power_charger(charger_watts: Option<i32>) -> bool {
    matches!(charger_watts, Some(watts) if watts > 0 && watts < LOW_POWER_CHARGER_THRESHOLD_WATTS)
}

/// Percentage at or above which the charger alert assumes the charge limit is intentionally
/// pausing charging. One-time full charge and an unknown mode both use 100%.
pub fn charger_alert_ceiling(
    one_time_full_charge_active: bool,
    mode: Option<BatteryProtectionMode>,
) -> u8 {
    if one_time_full_charge_active {
        return 100;
    }
    mode.map(|mode| mode.thresholds().1).unwrap_or(100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_mode_thresholds_and_commands() {
        assert_eq!(BatteryProtectionMode::Home.thresholds(), (40, 70));
        assert_eq!(BatteryProtectionMode::Office.thresholds(), (70, 90));
        assert_eq!(BatteryProtectionMode::Travel.thresholds(), (95, 100));
        assert_eq!(BatteryProtectionMode::Disabled.thresholds(), (0, 100));
        assert_eq!(
            BatteryProtectionMode::from_thresholds(70, 90),
            Some(BatteryProtectionMode::Office)
        );
        assert_eq!(BatteryProtectionMode::from_thresholds(50, 80), None);
        assert_eq!(
            BatteryProtectionMode::from_thresholds_opt(Some(95), Some(100)),
            Some(BatteryProtectionMode::Travel)
        );

        assert_eq!(BatteryProtectionMode::parse("Office"), Some(BatteryProtectionMode::Office));
        assert_eq!(BatteryProtectionMode::parse("home"), Some(BatteryProtectionMode::Home));
        assert_eq!(BatteryProtectionMode::parse("3"), Some(BatteryProtectionMode::Travel));
        assert_eq!(BatteryProtectionMode::parse("99"), None);
        assert_eq!(BatteryProtectionMode::parse(""), None);

        assert_eq!(
            BatteryProtectionMode::Home.command(),
            0x0000_1003 | (40u64 << 16) | (70u64 << 24)
        );
        assert_eq!(BatteryProtectionMode::Disabled.command(), 0x6400_1003);
        assert_eq!(BatteryProtectionMode::command_for(45, 85), 0x552D_1003);
    }

    #[test]
    fn thresholds_parse_and_transitional_rules() {
        assert_eq!(parse_battery_thresholds("45,85"), Some((45, 85)));
        assert_eq!(parse_battery_thresholds(" 0 , 100 "), Some((0, 100)));
        assert_eq!(parse_battery_thresholds("85,45"), None);
        assert_eq!(parse_battery_thresholds("0,0"), None);
        assert_eq!(parse_battery_thresholds("0,101"), None);
        assert_eq!(parse_battery_thresholds("-1,50"), None);
        assert_eq!(parse_battery_thresholds("45"), None);
        assert_eq!(parse_battery_thresholds("a,b"), None);

        assert!(is_transitional_thresholds(Some(0), Some(0)));
        assert!(!is_transitional_thresholds(Some(0), Some(100)));
        assert!(!is_transitional_thresholds(None, None));

        assert_eq!(
            resolve_battery_mode(true, Some(40), Some(70), None),
            Some(BatteryProtectionMode::Home)
        );
        assert_eq!(
            resolve_battery_mode(true, Some(40), Some(70), Some(BatteryProtectionMode::Office)),
            Some(BatteryProtectionMode::Home)
        );
        assert_eq!(
            resolve_battery_mode(true, Some(0), Some(0), Some(BatteryProtectionMode::Home)),
            None
        );
        assert_eq!(
            resolve_battery_mode(false, Some(0), Some(0), Some(BatteryProtectionMode::Home)),
            Some(BatteryProtectionMode::Home)
        );
        assert_eq!(
            resolve_battery_mode(true, Some(10), Some(20), Some(BatteryProtectionMode::Office)),
            Some(BatteryProtectionMode::Office)
        );
        assert_eq!(
            resolve_battery_mode(true, None, None, Some(BatteryProtectionMode::Office)),
            Some(BatteryProtectionMode::Office)
        );
    }

    #[test]
    fn one_time_full_charge_semantics() {
        assert!(should_commit_one_time_restore(
            5,
            5,
            BatteryProtectionMode::Office,
            Some(BatteryProtectionMode::Office)
        ));
        assert!(!should_commit_one_time_restore(
            5,
            6,
            BatteryProtectionMode::Office,
            Some(BatteryProtectionMode::Office)
        ));
        assert!(!should_commit_one_time_restore(5, 5, BatteryProtectionMode::Office, None));
        assert!(!should_commit_one_time_restore(
            5,
            5,
            BatteryProtectionMode::Office,
            Some(BatteryProtectionMode::Home)
        ));

        assert!(should_restore_one_time_full_charge(true, true, false));
        assert!(should_restore_one_time_full_charge(true, false, true));
        assert!(!should_restore_one_time_full_charge(true, false, false));
        assert!(!should_restore_one_time_full_charge(false, true, true));

        assert_eq!(
            desired_resume_mode(Some(BatteryProtectionMode::Home), false),
            Some(BatteryProtectionMode::Home)
        );
        assert_eq!(
            desired_resume_mode(Some(BatteryProtectionMode::Home), true),
            Some(BatteryProtectionMode::Disabled)
        );
        assert_eq!(desired_resume_mode(None, true), None);

        assert_eq!(format_boot_stamp(Some(42), 100, 200), "bootid:42");
        assert_eq!(format_boot_stamp(None, 100, 200), "100|200");
    }

    #[test]
    fn boot_stamp_reboot_detection() {
        assert!(has_rebooted_since(None, Some(1), 10, 1000));
        assert!(has_rebooted_since(Some(""), Some(1), 10, 1000));
        assert!(!has_rebooted_since(Some("bootid:7"), Some(7), 10, 1000));
        assert!(has_rebooted_since(Some("bootid:7"), Some(8), 10, 1000));
        assert!(has_rebooted_since(Some("bootid:7"), None, 10, 1000));
        assert!(has_rebooted_since(Some("bootid:x"), Some(7), 10, 1000));

        // Legacy stamp: bootUtcTicks = 1_000_000 | tick = 1000; now 5s later, same boot.
        let now_tick = 6_000_i64;
        let now_utc = 1_000_000_i64 + now_tick * 10_000;
        assert!(!has_rebooted_since(Some("1000000|1000"), None, now_tick, now_utc));
        // Current tick lower than saved tick means the tick counter reset (reboot).
        assert!(has_rebooted_since(Some("1000000|1000"), None, 500, now_utc));
        // Boot time estimate differs by more than two minutes.
        assert!(has_rebooted_since(Some("1000000|1000"), None, now_tick, now_utc + 3 * 60 * 10_000_000));
        assert!(has_rebooted_since(Some("broken"), None, 10, 1000));
    }

    #[test]
    fn battery_percent_matches_charge_status_rules() {
        assert_eq!(
            battery_percent(BATTERY_CHARGE_STATUS_HIGH | BATTERY_CHARGE_STATUS_CHARGING, 0.9),
            Some(90)
        );
        assert_eq!(battery_percent(BATTERY_CHARGE_STATUS_CHARGING, 0.5), Some(50));
        assert_eq!(battery_percent(BATTERY_CHARGE_STATUS_HIGH, 0.85), Some(85));
        assert_eq!(battery_percent(BATTERY_CHARGE_STATUS_LOW, 0.25), Some(25));
        assert_eq!(battery_percent(BATTERY_CHARGE_STATUS_CRITICAL, 0.04), Some(4));
        assert_eq!(battery_percent(0, 0.55), Some(55));
        assert_eq!(battery_percent(BATTERY_CHARGE_STATUS_UNKNOWN, 1.0), None);
        assert_eq!(battery_percent(BATTERY_CHARGE_STATUS_NO_SYSTEM_BATTERY, 0.0), None);
        assert_eq!(
            battery_percent(BATTERY_CHARGE_STATUS_HIGH | BATTERY_CHARGE_STATUS_NO_SYSTEM_BATTERY, 0.8),
            None
        );
        assert_eq!(battery_percent(0, -0.01), None);
        assert_eq!(battery_percent(0, 1.01), None);
    }

    #[test]
    fn battery_capacity_and_rate_parsing() {
        fn info(capabilities: u32, design: u32, full: u32, cycles: u32) -> [u8; 36] {
            let mut buffer = [0u8; 36];
            buffer[0..4].copy_from_slice(&capabilities.to_le_bytes());
            buffer[12..16].copy_from_slice(&design.to_le_bytes());
            buffer[16..20].copy_from_slice(&full.to_le_bytes());
            buffer[32..36].copy_from_slice(&cycles.to_le_bytes());
            buffer
        }
        fn status(rate: i32) -> [u8; 16] {
            let mut buffer = [0u8; 16];
            buffer[12..16].copy_from_slice(&rate.to_le_bytes());
            buffer
        }

        assert!(parse_battery_information(&[0u8; 35]).is_none());
        assert!(parse_battery_information(&info(BATTERY_CAPACITY_RELATIVE_FLAG, 60000, 58000, 12)).is_none());
        assert!(parse_battery_information(&info(0, 0, 58000, 12)).is_none());
        assert!(parse_battery_information(&info(0, 60000, 0, 12)).is_none());

        let zero_cycles = parse_battery_information(&info(0, 60000, 61500, 0)).unwrap();
        assert_eq!(zero_cycles.design_milliwatt_hours, 60000);
        assert_eq!(zero_cycles.full_charge_milliwatt_hours, 61500);
        assert_eq!(zero_cycles.cycle_count, None);
        assert_eq!(zero_cycles.health_percent(), Some(100));

        let normal = parse_battery_information(&info(0, 60000, 54000, 87)).unwrap();
        assert_eq!(normal.cycle_count, Some(87));
        assert_eq!(normal.health_percent(), Some(90));
        assert_eq!(
            BatteryCapacity {
                design_milliwatt_hours: 0,
                full_charge_milliwatt_hours: 1,
                cycle_count: None
            }
            .health_percent(),
            None
        );

        assert!(parse_battery_status_rate(&[0u8; 15]).is_none());
        assert!(parse_battery_status_rate(&status(i32::MIN)).is_none());
        assert!(parse_battery_status_rate(&status(-1)).is_none());
        assert!(parse_battery_status_rate(&status(600_000)).is_none());
        assert_eq!(parse_battery_status_rate(&status(45_500)), Some(45.5));
        assert_eq!(parse_battery_status_rate(&status(-12_300)), Some(-12.3));
        assert_eq!(parse_battery_status_rate(&status(0)), Some(0.0));
    }

    #[test]
    fn charger_helpers() {
        assert!(is_low_power_charger(Some(45)));
        assert!(is_low_power_charger(Some(20)));
        assert!(!is_low_power_charger(Some(60)));
        assert!(!is_low_power_charger(Some(65)));
        assert!(!is_low_power_charger(Some(100)));
        assert!(!is_low_power_charger(None));
        assert_eq!(charger_alert_ceiling(false, None), 100);
        assert_eq!(charger_alert_ceiling(false, Some(BatteryProtectionMode::Home)), 70);
        assert_eq!(charger_alert_ceiling(false, Some(BatteryProtectionMode::Office)), 90);
        assert_eq!(charger_alert_ceiling(true, Some(BatteryProtectionMode::Home)), 100);
    }
}

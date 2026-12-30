//! Hardware sensor snapshot pipe format and pure sensor parsing helpers.

use serde::{Deserialize, Serialize};

use crate::battery::round_half_even;
use crate::settings::KeyboardBacklightLevel;

/// .NET ticks (100 ns) per second.
pub const TICKS_PER_SECOND: i64 = 10_000_000;
/// .NET ticks at the Unix epoch (1970-01-01T00:00:00Z).
pub const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
/// `DateTime.MaxValue.Ticks`; larger values are rejected instead of panicking.
pub const MAX_DATE_TIME_TICKS: i64 = 3_155_378_975_999_999_999;
/// A snapshot is fresh for 30 seconds after it was sampled.
pub const FRESH_WINDOW_SECONDS: i64 = 30;
pub const FRESH_WINDOW_TICKS: i64 = FRESH_WINDOW_SECONDS * TICKS_PER_SECOND;

/// Current UTC time in .NET-compatible 100 ns ticks since year 1.
pub fn current_utc_ticks() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            UNIX_EPOCH_TICKS
                + duration.as_secs() as i64 * TICKS_PER_SECOND
                + (duration.subsec_nanos() as i64) / 100
        }
        Err(_) => 0,
    }
}

/// Sensor snapshot written by the privileged task and read by the tray.
///
/// The pipe format has a fixed prefix of 9 fields and grew additively; historical
/// snapshots with 9, 12, 13, 14, 15 or 16 fields are accepted. Null values serialize
/// as empty fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareSensorSnapshot {
    /// UTC timestamp in .NET ticks.
    pub sampled_at_ticks: i64,
    pub fan1_rpm: Option<i32>,
    pub fan2_rpm: Option<i32>,
    pub cpu_temperature: Option<i32>,
    pub battery_temperature: Option<i32>,
    pub keyboard_backlight_mode: Option<i32>,
    pub charge_start: Option<i32>,
    pub charge_end: Option<i32>,
    pub fan1_target_rpm: Option<i32>,
    pub fan2_target_rpm: Option<i32>,
    pub performance_mode: Option<i32>,
    pub fn_lock_mode: Option<i32>,
    pub lid_open_power_on: Option<i32>,
    /// Retained for parsing old 15-field snapshots; charger wattage is no longer polled here.
    pub charger_watts: Option<i32>,
    pub keyboard_backlight_timeout: Option<i32>,
}

impl HardwareSensorSnapshot {
    pub const FIELD_COUNT: usize = 16;

    pub fn is_fresh_at(&self, utc_now_ticks: i64) -> bool {
        match utc_now_ticks.checked_sub(self.sampled_at_ticks) {
            Some(age) => age >= 0 && age < FRESH_WINDOW_TICKS,
            None => false,
        }
    }

    pub fn is_fresh_now(&self) -> bool {
        self.is_fresh_at(current_utc_ticks())
    }

    /// Serializes the 16-field pipe format with the given request id in field 0.
    pub fn serialize(&self, request_id: &str) -> String {
        let field = |value: Option<i32>| value.map(|v| v.to_string()).unwrap_or_default();
        [
            request_id.to_string(),
            self.sampled_at_ticks.to_string(),
            field(self.fan1_rpm),
            field(self.fan2_rpm),
            field(self.cpu_temperature),
            field(self.battery_temperature),
            field(self.keyboard_backlight_mode),
            field(self.charge_start),
            field(self.charge_end),
            field(self.fan1_target_rpm),
            field(self.fan2_target_rpm),
            field(self.performance_mode),
            field(self.fn_lock_mode),
            field(self.lid_open_power_on),
            field(self.charger_watts),
            field(self.keyboard_backlight_timeout),
        ]
        .join("|")
    }

    /// Parses a 9/12/13/14/15/16-field snapshot. Returns `None` for malformed counts,
    /// invalid timestamps and (per the historical contract) unreadable field layouts.
    pub fn parse(value: &str) -> Option<Self> {
        let parts: Vec<&str> = value.split('|').collect();
        if !matches!(parts.len(), 9 | 12 | 13 | 14 | 15 | 16) {
            return None;
        }
        let ticks = parts[1].trim().parse::<i64>().ok()?;
        if !(0..=MAX_DATE_TIME_TICKS).contains(&ticks) {
            return None;
        }
        let field = |index: usize| -> Option<i32> {
            parts
                .get(index)
                .and_then(|text| text.trim().parse::<i32>().ok())
        };
        let extended = parts.len() >= 12;
        Some(Self {
            sampled_at_ticks: ticks,
            fan1_rpm: field(2),
            fan2_rpm: field(3),
            cpu_temperature: field(4),
            battery_temperature: field(5),
            keyboard_backlight_mode: field(6),
            charge_start: field(7),
            charge_end: field(8),
            fan1_target_rpm: if extended { field(9) } else { None },
            fan2_target_rpm: if extended { field(10) } else { None },
            performance_mode: if extended { field(11) } else { None },
            fn_lock_mode: if parts.len() >= 13 { field(12) } else { None },
            lid_open_power_on: if parts.len() >= 14 { field(13) } else { None },
            charger_watts: if parts.len() >= 15 { field(14) } else { None },
            keyboard_backlight_timeout: if parts.len() >= 16 { field(15) } else { None },
        })
    }

    pub fn with_battery_thresholds(mut self, start: i32, end: i32) -> Self {
        self.charge_start = Some(start);
        self.charge_end = Some(end);
        self
    }

    pub fn with_backlight_mode(mut self, raw_mode: i32) -> Self {
        self.keyboard_backlight_mode = Some(raw_mode);
        self
    }

    pub fn with_backlight_timeout(mut self, seconds: u16) -> Self {
        self.keyboard_backlight_timeout = Some(seconds as i32);
        self
    }

    pub fn with_fn_lock_mode(mut self, raw_mode: i32) -> Self {
        self.fn_lock_mode = Some(raw_mode);
        self
    }

    pub fn with_lid_open_power_on(mut self, raw: i32) -> Self {
        self.lid_open_power_on = Some(raw);
        self
    }
}

/// Returns the request id stored in field 0 of a raw snapshot string.
pub fn snapshot_request_id(raw: &str) -> Option<&str> {
    let mut parts = raw.split('|');
    let first = parts.next()?;
    if first.is_empty() || parts.next().is_none() {
        None
    } else {
        Some(first)
    }
}

/// Applies values from a cached snapshot taken around a write over the freshly read one.
/// Missing cached fields never erase a fresh reading.
pub fn keep_written_settings(
    fresh: &HardwareSensorSnapshot,
    cached: &HardwareSensorSnapshot,
) -> HardwareSensorSnapshot {
    HardwareSensorSnapshot {
        keyboard_backlight_mode: cached.keyboard_backlight_mode.or(fresh.keyboard_backlight_mode),
        keyboard_backlight_timeout: cached
            .keyboard_backlight_timeout
            .or(fresh.keyboard_backlight_timeout),
        charge_start: cached.charge_start.or(fresh.charge_start),
        charge_end: cached.charge_end.or(fresh.charge_end),
        performance_mode: cached.performance_mode.or(fresh.performance_mode),
        fn_lock_mode: cached.fn_lock_mode.or(fresh.fn_lock_mode),
        lid_open_power_on: cached.lid_open_power_on.or(fresh.lid_open_power_on),
        ..*fresh
    }
}

/// Preserves newer event-driven performance-mode and backlight state after a sensor read.
pub fn reconcile_snapshot_with_registry(
    snapshot: &HardwareSensorSnapshot,
    hunter_active: bool,
    performance_active: bool,
    backlight: Option<KeyboardBacklightLevel>,
) -> HardwareSensorSnapshot {
    let raw_mode = if hunter_active {
        3
    } else if performance_active {
        1
    } else {
        0
    };
    let raw_backlight = match backlight {
        Some(level) => Some(level.raw_mode()),
        None => snapshot.keyboard_backlight_mode,
    };
    HardwareSensorSnapshot {
        performance_mode: Some(raw_mode),
        keyboard_backlight_mode: raw_backlight,
        ..*snapshot
    }
}

// Sensor response parsing helpers from HardwareSensors.cs.
pub const FAN_SPEED_GET_COMMAND: u64 = 0x0000_0802;
pub const TEMPERATURE_GET_COMMAND: u64 = 0x0000_0202;
pub const BACKGROUND_BACKLIGHT_MODE_OFF: i32 = 0x02;
pub const BACKGROUND_BACKLIGHT_MODE_LOW: i32 = 0x03;
pub const BACKGROUND_BACKLIGHT_MODE_HIGH: i32 = 0x04;

/// Parses `0x1206` (`KeyboardBacklightTimeoutGetCommand`): status 0 and LE uint16 seconds.
pub fn parse_keyboard_backlight_timeout(output: &[u8]) -> Option<u16> {
    if output.len() < 3 || output[0] != 0x00 {
        return None;
    }
    Some(u16::from_le_bytes([output[1], output[2]]))
}

/// A running CPU never genuinely reports 0 °C, so zero (and negatives) mean unknown.
pub fn normalize_cpu_temperature(value: Option<i32>) -> Option<i32> {
    value.filter(|value| *value > 0)
}

/// Parses a `02 02` temperature response: byte 1 is the negative sign marker, byte 2 magnitude.
pub fn parse_signed_temperature(output: &[u8]) -> Option<i32> {
    if output.len() < 3 {
        return None;
    }
    Some(if output[1] == 1 {
        -(output[2] as i32)
    } else {
        output[2] as i32
    })
}

/// Parses a `0x3C06` 200 W charger flag: status 0, flag nonzero.
pub fn parse_charger_200w_flag(output: &[u8]) -> Option<i32> {
    if output.len() >= 2 && output[0] == 0x00 && output[1] != 0x00 {
        Some(200)
    } else {
        None
    }
}

/// Rounds microwatts to whole watts; plausible charger range is 1..=400 W.
pub fn compute_charger_watts(microwatts: i64) -> Option<i32> {
    let watts = round_half_even(microwatts as f64 / 1_000_000.0);
    if (1..=400).contains(&watts) {
        Some(watts as i32)
    } else {
        None
    }
}

/// Parses signed USB-PD voltage/current words: byte 0 status, byte 1 sign, bytes 2-3 magnitude LE.
pub fn parse_signed_word(output: &[u8]) -> i32 {
    if output.len() < 4 || output[0] != 0x00 {
        return 0;
    }
    let magnitude = (output[2] as i32) | ((output[3] as i32) << 8);
    if output[1] == 1 {
        -magnitude
    } else {
        magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 638_000_000_000_000_000;

    fn sample_snapshot() -> HardwareSensorSnapshot {
        HardwareSensorSnapshot {
            sampled_at_ticks: NOW,
            fan1_rpm: Some(2100),
            fan2_rpm: Some(2200),
            cpu_temperature: Some(48),
            battery_temperature: Some(32),
            keyboard_backlight_mode: Some(1),
            charge_start: Some(70),
            charge_end: Some(90),
            fan1_target_rpm: Some(2000),
            fan2_target_rpm: Some(2000),
            performance_mode: Some(0),
            fn_lock_mode: Some(1),
            lid_open_power_on: Some(1),
            charger_watts: Some(100),
            keyboard_backlight_timeout: Some(60),
        }
    }

    #[test]
    fn snapshot_16_field_roundtrip() {
        let snapshot = sample_snapshot();
        let line = snapshot.serialize("req-1");
        assert_eq!(
            line,
            format!("req-1|{NOW}|2100|2200|48|32|1|70|90|2000|2000|0|1|1|100|60")
        );
        assert_eq!(HardwareSensorSnapshot::parse(&line), Some(snapshot));
        assert_eq!(snapshot_request_id(&line), Some("req-1"));
    }

    #[test]
    fn snapshot_accepts_historical_field_counts() {
        let legacy15 = format!("req-legacy15|{NOW}|2100|2200|48|32|1|70|90|2000|2000|0|1|1|100");
        let parsed15 = HardwareSensorSnapshot::parse(&legacy15).unwrap();
        assert_eq!(parsed15.keyboard_backlight_timeout, None);
        assert_eq!(parsed15.charger_watts, Some(100));
        assert_eq!(parsed15.lid_open_power_on, Some(1));

        let legacy14 = format!("req-legacy14|{NOW}|2100|2200|48|32|1|70|90|2000|2000|0|1|1");
        let parsed14 = HardwareSensorSnapshot::parse(&legacy14).unwrap();
        assert_eq!(parsed14.charger_watts, None);
        assert_eq!(parsed14.keyboard_backlight_timeout, None);
        assert_eq!(parsed14.lid_open_power_on, Some(1));

        let legacy13 = format!("req-legacy|{NOW}|2100|2200|48|32|1|70|90|2000|2000|0|1");
        let parsed13 = HardwareSensorSnapshot::parse(&legacy13).unwrap();
        assert_eq!(parsed13.lid_open_power_on, None);
        assert_eq!(parsed13.charger_watts, None);
        assert_eq!(parsed13.fn_lock_mode, Some(1));

        let legacy12 = format!("req-legacy12|{NOW}|2100|2200|48|32|1|70|90|2000|2000|1");
        let parsed12 = HardwareSensorSnapshot::parse(&legacy12).unwrap();
        assert_eq!(parsed12.performance_mode, Some(1));
        assert_eq!(parsed12.fn_lock_mode, None);
        assert_eq!(parsed12.fan1_target_rpm, Some(2000));

        let legacy9 = format!("req-legacy9|{NOW}|2100|2200|48|32|1|70|90");
        let parsed9 = HardwareSensorSnapshot::parse(&legacy9).unwrap();
        assert_eq!(parsed9.fan2_rpm, Some(2200));
        assert_eq!(parsed9.charge_end, Some(90));
        assert_eq!(parsed9.fan1_target_rpm, None);
        assert_eq!(parsed9.fan2_target_rpm, None);
        assert_eq!(parsed9.performance_mode, None);
    }

    #[test]
    fn snapshot_rejects_malformed_inputs() {
        assert!(HardwareSensorSnapshot::parse("").is_none());
        assert!(HardwareSensorSnapshot::parse("req|1|2").is_none());
        let ten = format!("req|{NOW}|1|2|3|4|5|6|7|8");
        assert!(HardwareSensorSnapshot::parse(&ten).is_none());
        let eleven = format!("req|{NOW}|1|2|3|4|5|6|7|8|9");
        assert!(HardwareSensorSnapshot::parse(&eleven).is_none());
        let seventeen = format!("req|{NOW}|1|2|3|4|5|6|7|8|9|10|11|12|13|14|15");
        assert!(HardwareSensorSnapshot::parse(&seventeen).is_none());
        assert!(HardwareSensorSnapshot::parse("req|not-a-tick|1|2|3|4|5|6|7").is_none());
        assert!(HardwareSensorSnapshot::parse(&format!("req|{}|1|2|3|4|5|6|7", i64::MAX)).is_none());
        assert!(HardwareSensorSnapshot::parse(&format!("req|-1|1|2|3|4|5|6|7")).is_none());
        // Null/empty optional fields parse as None, junk fields also become None.
        let line = format!("req|{NOW}|||x|32|||||||");
        let parsed = HardwareSensorSnapshot::parse(&line).unwrap();
        assert_eq!(parsed.fan1_rpm, None);
        assert_eq!(parsed.cpu_temperature, None);
        assert_eq!(parsed.battery_temperature, Some(32));
        assert_eq!(parsed.performance_mode, None);
    }

    #[test]
    fn snapshot_freshness_window() {
        let snapshot = sample_snapshot();
        assert!(snapshot.is_fresh_at(NOW));
        assert!(snapshot.is_fresh_at(NOW + 29 * TICKS_PER_SECOND + 9_000_000));
        assert!(!snapshot.is_fresh_at(NOW + 30 * TICKS_PER_SECOND));
        assert!(!snapshot.is_fresh_at(NOW - 1));
        assert!(!snapshot.is_fresh_at(NOW - 35 * TICKS_PER_SECOND));
        assert!(!snapshot.is_fresh_at(i64::MAX));
        assert!(!snapshot.is_fresh_at(i64::MIN));
    }

    #[test]
    fn keep_written_settings_preserves_fresh_fields() {
        let now = NOW;
        let cached_legacy = HardwareSensorSnapshot {
            sampled_at_ticks: now,
            fan1_rpm: Some(2100),
            fan2_rpm: Some(2200),
            cpu_temperature: Some(48),
            battery_temperature: Some(32),
            keyboard_backlight_mode: Some(1),
            charge_start: Some(70),
            charge_end: Some(90),
            fan1_target_rpm: Some(2000),
            fan2_target_rpm: Some(2000),
            performance_mode: Some(0),
            fn_lock_mode: Some(1),
            lid_open_power_on: Some(1),
            charger_watts: Some(100),
            keyboard_backlight_timeout: None,
        };
        let freshly_read = HardwareSensorSnapshot {
            keyboard_backlight_timeout: Some(60),
            ..cached_legacy
        };
        assert_eq!(
            keep_written_settings(&freshly_read, &cached_legacy).keyboard_backlight_timeout,
            Some(60)
        );
        let cached_timeout = HardwareSensorSnapshot {
            keyboard_backlight_timeout: Some(30),
            ..cached_legacy
        };
        assert_eq!(
            keep_written_settings(&freshly_read, &cached_timeout).keyboard_backlight_timeout,
            Some(30)
        );
        assert_eq!(
            keep_written_settings(&cached_legacy, &cached_timeout).keyboard_backlight_timeout,
            Some(30)
        );

        let cached_missing = HardwareSensorSnapshot {
            keyboard_backlight_mode: None,
            charge_start: None,
            charge_end: None,
            performance_mode: None,
            fn_lock_mode: None,
            lid_open_power_on: None,
            keyboard_backlight_timeout: None,
            ..cached_legacy
        };
        let fresh = HardwareSensorSnapshot {
            keyboard_backlight_mode: Some(4),
            charge_start: Some(40),
            charge_end: Some(70),
            performance_mode: Some(1),
            fn_lock_mode: Some(2),
            lid_open_power_on: Some(1),
            keyboard_backlight_timeout: Some(60),
            ..cached_legacy
        };
        let kept = keep_written_settings(&fresh, &cached_missing);
        assert_eq!(kept.keyboard_backlight_mode, Some(4));
        assert_eq!(kept.charge_start, Some(40));
        assert_eq!(kept.charge_end, Some(70));
        assert_eq!(kept.performance_mode, Some(1));
        assert_eq!(kept.fn_lock_mode, Some(2));
        assert_eq!(kept.lid_open_power_on, Some(1));
        assert_eq!(kept.keyboard_backlight_timeout, Some(60));
    }

    #[test]
    fn reconcile_snapshot_merges_registry_state() {
        let stale = HardwareSensorSnapshot {
            keyboard_backlight_mode: Some(0x02),
            performance_mode: Some(0x00),
            cpu_temperature: Some(50),
            ..sample_snapshot()
        };
        let reconciled =
            reconcile_snapshot_with_registry(&stale, false, true, Some(KeyboardBacklightLevel::High));
        assert_eq!(reconciled.performance_mode, Some(0x01));
        assert_eq!(reconciled.keyboard_backlight_mode, Some(0x04));
        assert_eq!(reconciled.cpu_temperature, Some(50));

        let hunter = reconcile_snapshot_with_registry(&stale, true, true, None);
        assert_eq!(hunter.performance_mode, Some(0x03));
        assert_eq!(hunter.keyboard_backlight_mode, Some(0x02));
        let smart = reconcile_snapshot_with_registry(&stale, false, false, Some(KeyboardBacklightLevel::Off));
        assert_eq!(smart.performance_mode, Some(0x00));
        assert_eq!(smart.keyboard_backlight_mode, Some(0x02));
    }

    #[test]
    fn sensor_response_parsers() {
        assert_eq!(parse_keyboard_backlight_timeout(&[0x00, 0x00, 0x00]), Some(0));
        assert_eq!(parse_keyboard_backlight_timeout(&[0x00, 0x3C, 0x00]), Some(60));
        assert_eq!(parse_keyboard_backlight_timeout(&[0x00, 0x2C, 0x01]), Some(300));
        assert_eq!(parse_keyboard_backlight_timeout(&[0x00, 0x58, 0x02]), Some(600));
        assert_eq!(parse_keyboard_backlight_timeout(&[0x00, 0xFF, 0xFF]), Some(65535));
        assert_eq!(parse_keyboard_backlight_timeout(&[0x01, 0x3C, 0x00]), None);
        assert_eq!(parse_keyboard_backlight_timeout(&[0x00, 0x3C]), None);

        assert_eq!(parse_signed_temperature(&[0x00, 0x00, 48]), Some(48));
        assert_eq!(parse_signed_temperature(&[0x00, 0x00, 0]), Some(0));
        assert_eq!(parse_signed_temperature(&[0x00, 0x01, 5]), Some(-5));
        assert_eq!(parse_signed_temperature(&[0x00, 0x00]), None);

        assert_eq!(parse_signed_word(&[0x00, 0x00, 0x20, 0x4E]), 20000);
        assert_eq!(parse_signed_word(&[0x00, 0x01, 0xE8, 0x03]), -1000);
        assert_eq!(parse_signed_word(&[0x01, 0x00, 0x20, 0x4E]), 0);
        assert_eq!(parse_signed_word(&[0x00, 0x00, 0x20]), 0);

        assert_eq!(parse_charger_200w_flag(&[0x00, 0x01]), Some(200));
        assert_eq!(parse_charger_200w_flag(&[0x00, 0x00]), None);
        assert_eq!(parse_charger_200w_flag(&[0x01, 0x01]), None);
        assert_eq!(parse_charger_200w_flag(&[0x00]), None);

        assert_eq!(normalize_cpu_temperature(Some(0)), None);
        assert_eq!(normalize_cpu_temperature(Some(-1)), None);
        assert_eq!(normalize_cpu_temperature(Some(52)), Some(52));
        assert_eq!(normalize_cpu_temperature(None), None);

        assert_eq!(compute_charger_watts(65_000_000), Some(65));
        assert_eq!(compute_charger_watts(0), None);
        assert_eq!(compute_charger_watts(500_000), None);
        assert_eq!(compute_charger_watts(401_000_000), None);
    }
}

//! Fan noise modes, HNSDK fan levels and EC fan speed parsing.

use serde::{Deserialize, Serialize};

/// Fan noise environment modes written through WMI command `0x0C07`.
///
/// The WMI write carries a zero-based level in byte 2: 1 quiet, 2 standard, 3 noisy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum FanNoiseMode {
    Quiet = 1,
    Standard = 2,
    Noisy = 3,
}

impl FanNoiseMode {
    pub const ALL: [FanNoiseMode; 3] = [Self::Quiet, Self::Standard, Self::Noisy];

    pub fn raw(self) -> u8 {
        self as u8
    }

    pub fn from_raw(raw: i32) -> Option<Self> {
        match raw {
            1 => Some(Self::Quiet),
            2 => Some(Self::Standard),
            3 => Some(Self::Noisy),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Standard => "Standard",
            Self::Noisy => "Noisy",
        }
    }

    /// Accepts the enum names case-insensitively and the raw values 1..=3.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if let Ok(raw) = text.parse::<i32>() {
            return Self::from_raw(raw);
        }
        match text.to_ascii_lowercase().as_str() {
            "quiet" => Some(Self::Quiet),
            "standard" => Some(Self::Standard),
            "noisy" => Some(Self::Noisy),
            _ => None,
        }
    }

    /// The 64-bit OemWMIfun input prefix: `0x0C07 | ((level - 1) << 16)`.
    pub fn command(self) -> u64 {
        0x0000_0C07 | (((self as u64) - 1) << 16)
    }
}

/// Clamps a fan level into `0..=max_level`.
pub fn normalize_fan_level(level: i32, max_level: i32) -> i32 {
    level.clamp(0, max_level.max(0))
}

/// Parses a fan level and rejects values that would need clamping.
pub fn parse_fan_level(value: &str, max_level: i32) -> Option<i32> {
    let level = value.trim().parse::<i32>().ok()?;
    (level == normalize_fan_level(level, max_level)).then_some(level)
}

/// Reads `FanLevelLast` from `<HunterCamp><SmartFan FanLevelLast="4" /></HunterCamp>`.
pub fn parse_fan_level_xml(xml: &str) -> Option<i32> {
    let root = crate::xml::parse(xml).ok()?;
    let value = root.child("SmartFan")?.attr("FanLevelLast")?;
    value.trim().parse::<i32>().ok()
}

/// Maximum plausible fan speed reported by the EC; higher values are torn reads.
pub const MAX_PLAUSIBLE_FAN_RPM: u32 = 8_000;

/// Keeps `0..=8000` RPM (0 means the fan is stopped); rejects negative and torn readings.
pub fn normalize_fan_rpm(raw: i64) -> Option<u32> {
    if (0..=MAX_PLAUSIBLE_FAN_RPM as i64).contains(&raw) {
        Some(raw as u32)
    } else {
        None
    }
}

/// Parses a `02 08` fan response: bytes 1-2 actual speed, bytes 3-4 target speed (both LE).
pub fn parse_fan_response(output: &[u8]) -> (Option<u32>, Option<u32>) {
    let actual = if output.len() >= 3 {
        normalize_fan_rpm((output[1] as i64) | ((output[2] as i64) << 8))
    } else {
        None
    };
    let target = if output.len() >= 5 {
        normalize_fan_rpm((output[3] as i64) | ((output[4] as i64) << 8))
    } else {
        None
    };
    (actual, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_noise_parse_and_commands() {
        assert_eq!(FanNoiseMode::parse("Quiet"), Some(FanNoiseMode::Quiet));
        assert_eq!(FanNoiseMode::parse("2"), Some(FanNoiseMode::Standard));
        assert_eq!(FanNoiseMode::parse("noisy"), Some(FanNoiseMode::Noisy));
        assert_eq!(FanNoiseMode::parse(" STANDARD "), Some(FanNoiseMode::Standard));
        assert_eq!(FanNoiseMode::parse("0"), None);
        assert_eq!(FanNoiseMode::parse("4"), None);
        assert_eq!(FanNoiseMode::parse(""), None);

        assert_eq!(FanNoiseMode::Quiet.command(), 0x0000_0C07);
        assert_eq!(FanNoiseMode::Standard.command(), 0x0001_0C07);
        assert_eq!(FanNoiseMode::Noisy.command(), 0x0002_0C07);
        assert_eq!(FanNoiseMode::from_raw(3), Some(FanNoiseMode::Noisy));
        assert_eq!(FanNoiseMode::from_raw(4), None);
    }

    #[test]
    fn fan_level_xml_and_clamp() {
        let xml = r#"<HunterCamp><SmartFan FanLevelLast="4" /></HunterCamp>"#;
        assert_eq!(parse_fan_level_xml(xml), Some(4));
        assert_eq!(parse_fan_level_xml(r#"<HunterCamp><SmartFan /></HunterCamp>"#), None);
        assert_eq!(parse_fan_level_xml(r#"<HunterCamp><SmartFan FanLevelLast="x" /></HunterCamp>"#), None);
        assert_eq!(parse_fan_level_xml("not xml"), None);
        assert_eq!(parse_fan_level_xml(r#"<Other><SmartFan FanLevelLast="2" /></Other>"#), Some(2));

        assert_eq!(normalize_fan_level(9, 4), 4);
        assert_eq!(normalize_fan_level(-1, 4), 0);
        assert_eq!(normalize_fan_level(3, 4), 3);
        assert_eq!(normalize_fan_level(3, -1), 0);
        assert_eq!(parse_fan_level("4", 4), Some(4));
        assert_eq!(parse_fan_level(" 0 ", 4), Some(0));
        assert_eq!(parse_fan_level("5", 4), None);
        assert_eq!(parse_fan_level("-1", 4), None);
        assert_eq!(parse_fan_level("abc", 4), None);
    }

    #[test]
    fn fan_rpm_filter_and_response_parsing() {
        assert_eq!(normalize_fan_rpm(0), Some(0));
        assert_eq!(normalize_fan_rpm(2450), Some(2450));
        assert_eq!(normalize_fan_rpm(8000), Some(8000));
        assert_eq!(normalize_fan_rpm(8001), None);
        assert_eq!(normalize_fan_rpm(12269), None);
        assert_eq!(normalize_fan_rpm(53645), None);
        assert_eq!(normalize_fan_rpm(-1), None);

        assert_eq!(
            parse_fan_response(&[0x00, 0x40, 0x09, 0x50, 0x0C]),
            (Some(0x0940), Some(0x0C50))
        );
        assert_eq!(
            parse_fan_response(&[0x00, 0x40, 0x09, 0x01, 0x39]),
            (Some(0x0940), None)
        );
        assert_eq!(parse_fan_response(&[0x00, 0x40, 0x09]), (Some(0x0940), None));
        assert_eq!(parse_fan_response(&[]), (None, None));
    }
}

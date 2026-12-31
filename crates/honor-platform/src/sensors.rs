//! HONOR BIOS sensor commands and the pipe-format snapshot consumed by the
//! tray/UI, compatible with `State/HardwareSensors.cs`.
//!
//! Everything that can be decided without hardware access is a pure function
//! here; the `read_*`/`write_*` helpers take a `WmiSession` and never retry a
//! write beyond what the C# reference does.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::wmi::{WmiError, WmiSession};

// Read commands (low word; index/zone lives in bits 16-23).
pub const FAN_SPEED_GET_COMMAND: u64 = 0x0000_0802;
pub const TEMPERATURE_GET_COMMAND: u64 = 0x0000_0202;
pub const CHARGER_CONTRACT_GET_COMMAND: u64 = 0x0000_0902;
pub const CHARGER_CONTRACT_PORT1_VOLTAGE_ALT_COMMAND: u64 = 0x0000_1902;
pub const CHARGER_200W_FLAG_GET_COMMAND: u64 = 0x0000_3C06;
pub const KEYBOARD_BACKLIGHT_MODE_GET_COMMAND: u64 = 0x0000_1306;
pub const KEYBOARD_BACKLIGHT_TIMEOUT_GET_COMMAND: u64 = 0x0000_1206;
pub const BATTERY_THRESHOLDS_GET_COMMAND: u64 = 0x0000_1103;
pub const PERFORMANCE_MODE_GET_COMMAND: u64 = 0x0000_0E04;
pub const FN_LOCK_GET_COMMAND: u64 = 0x0000_0604;
pub const LID_OPEN_POWER_ON_GET_COMMAND: u64 = 0x0000_1E06;

// Write commands.
pub const BATTERY_THRESHOLDS_SET_COMMAND: u64 = 0x0000_1003;
pub const PERFORMANCE_MODE_SET_COMMAND: u64 = 0x0000_0F04;
pub const FAN_NOISE_SET_COMMAND: u64 = 0x0000_0C07;
pub const KEYBOARD_BACKLIGHT_SET_MODE_COMMAND: u64 = 0x0000_1406;
pub const KEYBOARD_BACKLIGHT_SET_AUTO_LEVEL_COMMAND: u64 = 0x0000_1506;
pub const KEYBOARD_BACKLIGHT_SET_TIMEOUT_COMMAND: u64 = 0x0000_1106;
pub const FN_LOCK_SET_COMMAND: u64 = 0x0000_0704;
pub const LID_OPEN_POWER_ON_SET_COMMAND: u64 = 0x0000_1D06;

pub const MAX_FAN_PLAUSIBLE_RPM: i32 = 8000;
pub const MAX_BACKLIGHT_TIMEOUT_SECONDS: u16 = 300;

const BACKLIGHT_MODE_OFF: u8 = 0x02;
const BACKLIGHT_MODE_LOW: u8 = 0x03;
const BACKLIGHT_MODE_HIGH: u8 = 0x04;
const BACKLIGHT_MODE_AUTO: u8 = 0x10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PerformanceMode {
    Smart = 0,
    Performance = 1,
    Hunter = 3,
}

impl PerformanceMode {
    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Smart),
            1 => Some(Self::Performance),
            3 => Some(Self::Hunter),
            _ => None,
        }
    }

    pub fn as_byte(self) -> u8 {
        self as u8
    }

    /// Accepts names, Chinese UI names, legacy booleans and raw 0/1/3 values.
    pub fn try_parse(value: &str) -> Option<Self> {
        let text = value.trim();
        if text.is_empty() {
            return None;
        }
        if text.eq_ignore_ascii_case("true") {
            return Some(Self::Performance);
        }
        if text.eq_ignore_ascii_case("false") {
            return Some(Self::Smart);
        }
        match text {
            "狂战" => return Some(Self::Hunter),
            "高能" => return Some(Self::Performance),
            "智能" => return Some(Self::Smart),
            _ => {}
        }
        if let Ok(raw) = text.parse::<u8>() {
            return Self::from_raw(raw);
        }
        if text.eq_ignore_ascii_case("smart") {
            Some(Self::Smart)
        } else if text.eq_ignore_ascii_case("performance") {
            Some(Self::Performance)
        } else if text.eq_ignore_ascii_case("hunter") {
            Some(Self::Hunter)
        } else {
            None
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Smart => Self::Performance,
            Self::Performance => Self::Hunter,
            Self::Hunter => Self::Smart,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FanNoiseMode {
    Quiet = 1,
    Standard = 2,
    Noisy = 3,
}

impl FanNoiseMode {
    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Quiet),
            2 => Some(Self::Standard),
            3 => Some(Self::Noisy),
            _ => None,
        }
    }

    pub fn try_parse(value: &str) -> Option<Self> {
        let text = value.trim();
        if text.is_empty() {
            return None;
        }
        if let Ok(raw) = text.parse::<u8>() {
            return Self::from_raw(raw);
        }
        if text.eq_ignore_ascii_case("quiet") {
            Some(Self::Quiet)
        } else if text.eq_ignore_ascii_case("standard") {
            Some(Self::Standard)
        } else if text.eq_ignore_ascii_case("noisy") {
            Some(Self::Noisy)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FnLockMode {
    Multimedia = 1,
    FunctionKeys = 2,
}

impl FnLockMode {
    pub fn from_raw(raw: i32) -> Option<Self> {
        match raw {
            1 => Some(Self::Multimedia),
            2 => Some(Self::FunctionKeys),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u8 {
        self as u8
    }

    pub fn try_parse(value: &str) -> Option<Self> {
        let text = value.trim();
        if text.is_empty() || text.contains(',') {
            return None;
        }
        if let Ok(raw) = text.parse::<i32>() {
            return Self::from_raw(raw);
        }
        if text.eq_ignore_ascii_case("multimedia") {
            Some(Self::Multimedia)
        } else if text.eq_ignore_ascii_case("functionkeys") {
            Some(Self::FunctionKeys)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardBacklightLevel {
    Off,
    Low,
    High,
}

impl KeyboardBacklightLevel {
    pub fn try_parse(value: &str) -> Option<Self> {
        let text = value.trim();
        if text.is_empty() || text.contains(',') {
            return None;
        }
        if let Ok(raw) = text.parse::<i32>() {
            return match raw {
                0 => Some(Self::Off),
                1 => Some(Self::Low),
                2 => Some(Self::High),
                _ => None,
            };
        }
        if text.eq_ignore_ascii_case("off") {
            Some(Self::Off)
        } else if text.eq_ignore_ascii_case("low") {
            Some(Self::Low)
        } else if text.eq_ignore_ascii_case("high") {
            Some(Self::High)
        } else {
            None
        }
    }

    pub fn to_raw_byte(self) -> u8 {
        match self {
            Self::Off => BACKLIGHT_MODE_OFF,
            Self::Low => BACKLIGHT_MODE_LOW,
            Self::High => BACKLIGHT_MODE_HIGH,
        }
    }

    pub fn from_raw_byte(mode: i32) -> Option<Self> {
        match mode {
            0x02 => Some(Self::Off),
            0x03 => Some(Self::Low),
            0x04 => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SensorWriteError {
    #[error(transparent)]
    Wmi(#[from] WmiError),
    #[error("BIOS did not keep the power-on-lid-open setting")]
    NotConfirmed,
}

// ---------------------------------------------------------------------------
// Command builders
// ---------------------------------------------------------------------------

pub fn fan_speed_get_command(index: u8) -> u64 {
    FAN_SPEED_GET_COMMAND | ((index as u64) << 16)
}

pub fn temperature_get_command(zone: u8) -> u64 {
    TEMPERATURE_GET_COMMAND | ((zone as u64) << 16)
}

pub fn battery_thresholds_set_command(start: u8, end: u8) -> u64 {
    BATTERY_THRESHOLDS_SET_COMMAND | ((start as u64) << 16) | ((end as u64) << 24)
}

pub fn performance_mode_set_command(mode: PerformanceMode) -> u64 {
    PERFORMANCE_MODE_SET_COMMAND | ((mode.as_byte() as u64) << 16)
}

/// Zero-based fan noise level in byte 2 (1 quiet -> 0, 2 standard -> 1, 3 noisy -> 2).
pub fn fan_noise_set_command(mode: FanNoiseMode) -> u64 {
    FAN_NOISE_SET_COMMAND | (((mode as u8 - 1) as u64) << 16)
}

pub fn backlight_set_mode_command(mode: u8) -> u64 {
    KEYBOARD_BACKLIGHT_SET_MODE_COMMAND | ((mode as u64) << 16)
}

pub fn backlight_set_auto_level_command(brightness: u8) -> u64 {
    KEYBOARD_BACKLIGHT_SET_AUTO_LEVEL_COMMAND | ((brightness as u64) << 16)
}

pub fn backlight_level_set_command(level: KeyboardBacklightLevel) -> u64 {
    backlight_set_mode_command(level.to_raw_byte())
}

pub fn clamp_backlight_timeout(seconds: u16) -> u16 {
    seconds.min(MAX_BACKLIGHT_TIMEOUT_SECONDS)
}

pub fn backlight_timeout_set_command(seconds: u16) -> u64 {
    let clamped = clamp_backlight_timeout(seconds);
    KEYBOARD_BACKLIGHT_SET_TIMEOUT_COMMAND | ((clamped as u64) << 16)
}

/// Firmware fallback for older backlight controllers: error code 1 means the
/// direct level was refused, so the controller accepts auto mode + brightness.
pub fn backlight_fallback_for_error(
    level: KeyboardBacklightLevel,
    error_code: u8,
) -> Option<(u8, u8)> {
    if error_code != 1 {
        return None;
    }
    let brightness = match level {
        KeyboardBacklightLevel::Off => 0,
        KeyboardBacklightLevel::Low => 50,
        KeyboardBacklightLevel::High => 100,
    };
    Some((BACKLIGHT_MODE_AUTO, brightness))
}

pub fn fn_lock_set_command(mode: FnLockMode) -> u64 {
    FN_LOCK_SET_COMMAND | ((mode.to_raw() as u64) << 16)
}

pub fn lid_open_power_on_set_command(enabled: bool) -> u64 {
    LID_OPEN_POWER_ON_SET_COMMAND | ((enabled as u64) << 16)
}

// ---------------------------------------------------------------------------
// Pure parsers
// ---------------------------------------------------------------------------

pub fn normalize_fan_rpm(rpm: Option<i32>) -> Option<i32> {
    match rpm {
        Some(value) if (0..=MAX_FAN_PLAUSIBLE_RPM).contains(&value) => Some(value),
        _ => None,
    }
}

/// Parses a `02 08` response: bytes 1-2 actual speed, bytes 3-4 target speed.
pub fn parse_fan_response(output: &[u8]) -> (Option<i32>, Option<i32>) {
    let actual = if output.len() >= 3 {
        Some(output[1] as i32 | ((output[2] as i32) << 8))
    } else {
        None
    };
    let target = if output.len() >= 5 {
        Some(output[3] as i32 | ((output[4] as i32) << 8))
    } else {
        None
    };
    (normalize_fan_rpm(actual), normalize_fan_rpm(target))
}

pub fn normalize_cpu_temperature(value: Option<i32>) -> Option<i32> {
    value.filter(|temperature| *temperature > 0)
}

/// Parses a `02 02` response: byte 1 sign flag (1 = negative), byte 2 magnitude.
pub fn parse_signed_temperature(output: &[u8]) -> Option<i32> {
    if output.len() < 3 {
        return None;
    }
    let magnitude = output[2] as i32;
    if output[1] == 1 {
        Some(-magnitude)
    } else {
        Some(magnitude)
    }
}

/// Parses the USB-PD charger contract word (bytes 0 status, 1 sign flag,
/// 2-3 little-endian magnitude), matching `HardwareSdk.dll` and
/// `HardwareSensorController.ParseSignedWord`.
pub fn parse_signed_word(output: &[u8]) -> i32 {
    if output.len() < 4 || output[0] != 0 {
        return 0;
    }
    let magnitude = i32::from(output[2]) | (i32::from(output[3]) << 8);
    if output[1] == 1 {
        -magnitude
    } else {
        magnitude
    }
}

/// Computes the charger wattage from raw WMI responses: the 200 W adapter flag
/// wins, otherwise the best positive `millivolts * milliamps` across port 0 and
/// port 1 (with the alternate port-1 voltage command) is rounded to watts.
pub fn compute_charger_watts_from_readings(
    flag: Option<&[u8]>,
    port0_voltage: Option<&[u8]>,
    port0_current: Option<&[u8]>,
    port1_voltage: Option<&[u8]>,
    port1_current: Option<&[u8]>,
    port1_alt_voltage: Option<&[u8]>,
) -> Option<i32> {
    if let Some(watts) = flag.and_then(honor_core::snapshot::parse_charger_200w_flag) {
        return Some(watts);
    }
    let mut best: i64 = 0;
    let port0_millivolts = port0_voltage.map(parse_signed_word).unwrap_or(0);
    let port0_milliamps = port0_current.map(parse_signed_word).unwrap_or(0);
    if port0_millivolts > 0 && port0_milliamps > 0 {
        best = best.max(i64::from(port0_millivolts) * i64::from(port0_milliamps));
    }
    let port1_millivolts = match port1_voltage.map(parse_signed_word).unwrap_or(0) {
        0 => port1_alt_voltage.map(parse_signed_word).unwrap_or(0),
        value => value,
    };
    let port1_milliamps = port1_current.map(parse_signed_word).unwrap_or(0);
    if port1_millivolts > 0 && port1_milliamps > 0 {
        best = best.max(i64::from(port1_millivolts) * i64::from(port1_milliamps));
    }
    honor_core::snapshot::compute_charger_watts(best)
}

/// Both charge thresholds arrive in one `11 03` response.
pub fn parse_charge_thresholds(output: &[u8]) -> (Option<i32>, Option<i32>) {
    let start = if output.len() > 1 {
        Some(output[1] as i32)
    } else {
        None
    };
    let end = if output.len() > 2 {
        Some(output[2] as i32)
    } else {
        None
    };
    (start, end)
}

/// `12 06`: out[0] == 0, then a little-endian uint16 timeout in seconds.
pub fn parse_backlight_timeout(output: &[u8]) -> Option<u16> {
    if output.len() < 3 || output[0] != 0 {
        return None;
    }
    Some(u16::from(output[1]) | (u16::from(output[2]) << 8))
}

/// `0E 04`: raw performance mode is byte 1.
pub fn parse_performance_mode(output: &[u8]) -> Option<u8> {
    output.get(1).copied()
}

/// `06 04`: byte 1 is 1 (multimedia) or 2 (function keys).
pub fn parse_fn_lock_mode(output: &[u8]) -> Option<FnLockMode> {
    output
        .get(1)
        .copied()
        .and_then(|raw| FnLockMode::from_raw(raw as i32))
}

/// `1E 06`: byte 1 is 1 (enabled) or 0 (disabled).
pub fn parse_lid_open_power_on(output: &[u8]) -> Option<bool> {
    match output.get(1).copied() {
        Some(1) => Some(true),
        Some(0) => Some(false),
        _ => None,
    }
}

/// Byte 1 of the backlight-mode read (`13 06`).
pub fn parse_backlight_mode_value(output: &[u8]) -> Option<u8> {
    output.get(1).copied()
}

/// Parses `"40,70"` thresholds, rejecting `(0,0)` and invalid ranges.
pub fn parse_thresholds(value: &str) -> Option<(u8, u8)> {
    let mut parts = value.split(',');
    let start: i32 = parts.next()?.trim().parse().ok()?;
    let end: i32 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if start == 0 && end == 0 {
        return None;
    }
    if !(0..=100).contains(&start) || !(0..=100).contains(&end) || start > end {
        return None;
    }
    Some((start as u8, end as u8))
}

// ---------------------------------------------------------------------------
// Runtime reads
// ---------------------------------------------------------------------------

pub fn read_fan(
    session: &mut WmiSession,
    index: u8,
) -> Result<(Option<i32>, Option<i32>), WmiError> {
    let output = session.call(fan_speed_get_command(index))?;
    Ok(parse_fan_response(&output))
}

pub fn read_temperature(session: &mut WmiSession, zone: u8) -> Result<Option<i32>, WmiError> {
    let output = session.call(temperature_get_command(zone))?;
    Ok(parse_signed_temperature(&output))
}

pub fn read_cpu_temperature(session: &mut WmiSession) -> Result<Option<i32>, WmiError> {
    Ok(normalize_cpu_temperature(read_temperature(session, 0x00)?))
}

pub fn read_battery_temperature(session: &mut WmiSession) -> Result<Option<i32>, WmiError> {
    read_temperature(session, 0x0E)
}

/// Reads the negotiated USB-PD charger contract once on demand (boot on AC or
/// plug-in), never on routine sensor polls. Mirrors
/// `HardwareSensorController.ReadChargerWatts`.
pub fn read_charger_watts_session(session: &mut WmiSession) -> Option<i32> {
    let flag = session.call(CHARGER_200W_FLAG_GET_COMMAND).ok();
    if let Some(watts) = flag
        .as_deref()
        .and_then(honor_core::snapshot::parse_charger_200w_flag)
    {
        return Some(watts);
    }
    let read = |session: &mut WmiSession, command: u64| session.call(command).ok();
    let port0_voltage = read(session, CHARGER_CONTRACT_GET_COMMAND);
    let port0_current = read(session, CHARGER_CONTRACT_GET_COMMAND | (0x10u64 << 16));
    let port1_voltage = read(session, CHARGER_CONTRACT_GET_COMMAND | (1u64 << 16));
    let port1_alt_voltage =
        if port1_voltage.as_deref().map(parse_signed_word).unwrap_or(0) == 0 {
            read(session, CHARGER_CONTRACT_PORT1_VOLTAGE_ALT_COMMAND)
        } else {
            None
        };
    let port1_current = read(session, CHARGER_CONTRACT_GET_COMMAND | ((1u64 | 0x10) << 16));
    compute_charger_watts_from_readings(
        flag.as_deref(),
        port0_voltage.as_deref(),
        port0_current.as_deref(),
        port1_voltage.as_deref(),
        port1_current.as_deref(),
        port1_alt_voltage.as_deref(),
    )
}

pub fn read_charger_watts() -> Option<i32> {
    let mut session = WmiSession::new();
    read_charger_watts_session(&mut session)
}

pub fn read_battery_thresholds(
    session: &mut WmiSession,
) -> Result<(Option<i32>, Option<i32>), WmiError> {
    let output = session.call(BATTERY_THRESHOLDS_GET_COMMAND)?;
    Ok(parse_charge_thresholds(&output))
}

pub fn read_performance_mode(session: &mut WmiSession) -> Result<Option<u8>, WmiError> {
    let output = session.call(PERFORMANCE_MODE_GET_COMMAND)?;
    Ok(parse_performance_mode(&output))
}

pub fn read_fn_lock_mode(session: &mut WmiSession) -> Result<Option<FnLockMode>, WmiError> {
    let output = session.call(FN_LOCK_GET_COMMAND)?;
    Ok(parse_fn_lock_mode(&output))
}

pub fn read_lid_open_power_on(session: &mut WmiSession) -> Result<Option<bool>, WmiError> {
    let output = session.call(LID_OPEN_POWER_ON_GET_COMMAND)?;
    Ok(parse_lid_open_power_on(&output))
}

pub fn read_backlight_mode(session: &mut WmiSession) -> Result<Option<u8>, WmiError> {
    let output = session.call(KEYBOARD_BACKLIGHT_MODE_GET_COMMAND)?;
    Ok(parse_backlight_mode_value(&output))
}

pub fn read_backlight_timeout(session: &mut WmiSession) -> Result<Option<u16>, WmiError> {
    let output = session.call(KEYBOARD_BACKLIGHT_TIMEOUT_GET_COMMAND)?;
    Ok(parse_backlight_timeout(&output))
}

/// Read-only support probe for the BIOS WMI commands the capabilities depend
/// on. `None` means the probe could not decide (for example access denied or a
/// timeout); callers must not treat that as "unsupported".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BiosProbe {
    pub interface: Option<bool>,
    pub performance_mode: Option<bool>,
    pub performance_mode_raw: Option<u8>,
    pub battery_thresholds: Option<bool>,
    pub backlight_mode: Option<bool>,
    pub backlight_timeout: Option<bool>,
    pub fn_lock: Option<bool>,
    pub lid_open_power_on: Option<bool>,
    pub fan_read: Option<bool>,
    pub temperature_read: Option<bool>,
    pub fan_indices: u8,
}

fn classify_probe(
    result: Result<bool, WmiError>,
    interface: &mut Option<bool>,
) -> Option<bool> {
    match result {
        Ok(supported) => {
            *interface = Some(true);
            Some(supported)
        }
        Err(WmiError::BiosRejected(_)) => {
            *interface = Some(true);
            Some(false)
        }
        Err(WmiError::InterfaceNotFound) => {
            if interface.is_none() {
                *interface = Some(false);
            }
            Some(false)
        }
        Err(_) => None,
    }
}

fn classify_opt<T>(
    result: Result<Option<T>, WmiError>,
    interface: &mut Option<bool>,
) -> Option<bool> {
    classify_probe(result.map(|value| value.is_some()), interface)
}

/// Probes all known read commands once. Safe to call without elevation: no
/// write commands are issued and every helper is read-only.
pub fn probe_bios_capabilities(session: &mut WmiSession) -> BiosProbe {
    let mut interface = None;
    let performance = read_performance_mode(session);
    let performance_mode_raw = performance.as_ref().ok().copied().flatten();
    let performance_mode = classify_opt(performance, &mut interface);
    if interface == Some(false) {
        return BiosProbe {
            interface,
            ..Default::default()
        };
    }
    let battery_thresholds = classify_probe(
        read_battery_thresholds(session).map(|(start, end)| start.is_some() && end.is_some()),
        &mut interface,
    );
    let backlight_mode = classify_opt(read_backlight_mode(session), &mut interface);
    let backlight_timeout = classify_opt(read_backlight_timeout(session), &mut interface);
    let fn_lock = classify_opt(read_fn_lock_mode(session), &mut interface);
    let lid_open_power_on = classify_opt(read_lid_open_power_on(session), &mut interface);
    let mut fan_indices = 0u8;
    let mut fan_read = None;
    for index in 0..4u8 {
        let result = read_fan(session, index);
        let supported = classify_probe(
            result.map(|(rpm, target)| rpm.is_some() || target.is_some()),
            &mut interface,
        );
        if fan_read.is_none() && supported.is_some() {
            fan_read = supported;
        }
        if supported == Some(true) {
            fan_indices = fan_indices.saturating_add(1);
        }
    }
    if fan_indices > 0 {
        fan_read = Some(true);
    }
    let temperature_read = classify_opt(read_cpu_temperature(session), &mut interface);
    BiosProbe {
        interface,
        performance_mode,
        performance_mode_raw,
        battery_thresholds,
        backlight_mode,
        backlight_timeout,
        fn_lock,
        lid_open_power_on,
        fan_read,
        temperature_read,
        fan_indices,
    }
}

/// Best-effort read of all fields in one session; unsupported commands leave
/// their field as `None` (mirrors `HardwareSensorController.ReadAndStore`).
pub fn read_sensor_snapshot(session: &mut WmiSession) -> HardwareSensorSnapshot {
    let backlight_mode = read_backlight_mode(session).ok().flatten().map(i32::from);
    let backlight_timeout = read_backlight_timeout(session)
        .ok()
        .flatten()
        .map(i32::from);
    let (charge_start, charge_end) = read_battery_thresholds(session).unwrap_or((None, None));
    let (fan1, fan1_target) = read_fan(session, 0).unwrap_or((None, None));
    let (fan2, fan2_target) = read_fan(session, 1).unwrap_or((None, None));
    let performance_mode = read_performance_mode(session).ok().flatten().map(i32::from);
    let fn_lock_mode = read_fn_lock_mode(session)
        .ok()
        .flatten()
        .map(|mode| i32::from(mode.to_raw()));
    let lid_open_power_on = read_lid_open_power_on(session)
        .ok()
        .flatten()
        .map(|enabled| i32::from(enabled));
    let cpu_temperature = read_cpu_temperature(session).ok().flatten();
    let battery_temperature = read_battery_temperature(session).ok().flatten();

    HardwareSensorSnapshot {
        sampled_at_ticks: now_dotnet_ticks(),
        fan1_rpm: fan1,
        fan2_rpm: fan2,
        cpu_temperature,
        battery_temperature,
        keyboard_backlight_mode: backlight_mode,
        charge_start,
        charge_end,
        fan1_target_rpm: fan1_target,
        fan2_target_rpm: fan2_target,
        performance_mode,
        fn_lock_mode,
        lid_open_power_on,
        charger_watts: None,
        keyboard_backlight_timeout: backlight_timeout,
    }
}

// ---------------------------------------------------------------------------
// Runtime writes
// ---------------------------------------------------------------------------

pub fn write_battery_thresholds(
    session: &mut WmiSession,
    start: u8,
    end: u8,
) -> Result<(), WmiError> {
    session
        .call(battery_thresholds_set_command(start, end))
        .map(|_| ())
}

pub fn write_performance_mode(
    session: &mut WmiSession,
    mode: PerformanceMode,
) -> Result<(), WmiError> {
    session
        .call(performance_mode_set_command(mode))
        .map(|_| ())
}

pub fn write_fan_noise_mode(
    session: &mut WmiSession,
    mode: FanNoiseMode,
) -> Result<(), WmiError> {
    session.call(fan_noise_set_command(mode)).map(|_| ())
}

pub fn write_fn_lock(session: &mut WmiSession, mode: FnLockMode) -> Result<(), WmiError> {
    session.call(fn_lock_set_command(mode)).map(|_| ())
}

pub fn write_backlight_level(
    session: &mut WmiSession,
    level: KeyboardBacklightLevel,
) -> Result<(), WmiError> {
    match session.call(backlight_level_set_command(level)) {
        Ok(_) => Ok(()),
        Err(WmiError::BiosRejected(code))
            if backlight_fallback_for_error(level, code).is_some() =>
        {
            let (mode, brightness) = backlight_fallback_for_error(level, code)
                .expect("checked fallback availability");
            session.call(backlight_set_mode_command(mode))?;
            std::thread::sleep(Duration::from_millis(10));
            session.call(backlight_set_auto_level_command(brightness))?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub fn write_backlight_timeout(session: &mut WmiSession, seconds: u16) -> Result<(), WmiError> {
    session
        .call(backlight_timeout_set_command(seconds))
        .map(|_| ())
}

pub fn write_backlight_state(
    session: &mut WmiSession,
    level: KeyboardBacklightLevel,
    seconds: u16,
) -> Result<(), WmiError> {
    write_backlight_level(session, level)?;
    write_backlight_timeout(session, seconds)
}

/// Writes the lid-open power-on flag and confirms it by reading it back;
/// BIOS may accept the write without keeping the value.
pub fn write_lid_open_power_on(
    session: &mut WmiSession,
    enabled: bool,
) -> Result<(), SensorWriteError> {
    session.call(lid_open_power_on_set_command(enabled))?;
    // A refusal of the confirmation read is treated like a mismatch.
    let readback = match read_lid_open_power_on(session) {
        Ok(value) => value,
        Err(WmiError::BiosRejected(_)) => None,
        Err(error) => return Err(error.into()),
    };
    if readback != Some(enabled) {
        return Err(SensorWriteError::NotConfirmed);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Snapshot pipe format
// ---------------------------------------------------------------------------

/// .NET `DateTime.Ticks` per second.
pub const DOTNET_TICKS_PER_SECOND: i64 = 10_000_000;
/// Freshness window used by `HardwareSensorSnapshot.IsFreshAt`.
pub const SNAPSHOT_FRESH_TICKS: i64 = 30 * DOTNET_TICKS_PER_SECOND;
/// Seconds between 0001-01-01 and the Unix epoch.
pub const DOTNET_EPOCH_OFFSET_SECONDS: i64 = 62_135_596_800;
/// `DateTime.MaxValue.Ticks`.
pub const MAX_DOTNET_TICKS: i64 = 3_155_378_975_999_999_999;

pub fn unix_to_dotnet_ticks(seconds: i64, subsec_nanos: u32) -> i64 {
    (seconds + DOTNET_EPOCH_OFFSET_SECONDS) * DOTNET_TICKS_PER_SECOND
        + i64::from(subsec_nanos / 100)
}

pub fn now_dotnet_ticks() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => unix_to_dotnet_ticks(
            duration.as_secs() as i64,
            duration.subsec_nanos(),
        ),
        Err(error) => -unix_to_dotnet_ticks(
            error.duration().as_secs() as i64,
            error.duration().subsec_nanos(),
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HardwareSensorSnapshot {
    /// UTC timestamp in .NET `DateTime.Ticks` (100 ns since 0001-01-01).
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
    pub charger_watts: Option<i32>,
    pub keyboard_backlight_timeout: Option<i32>,
}

fn parse_nullable_i32(value: &str) -> Option<i32> {
    value.trim().parse::<i32>().ok()
}

fn format_nullable(value: Option<i32>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn parse_snapshot_fields(value: &str) -> Option<(String, HardwareSensorSnapshot)> {
    let parts: Vec<&str> = value.split('|').collect();
    if !matches!(parts.len(), 9 | 12 | 13 | 14 | 15 | 16) {
        return None;
    }
    let ticks = parts[1].trim().parse::<i64>().ok()?;
    if !(0..=MAX_DOTNET_TICKS).contains(&ticks) {
        return None;
    }

    let extended = parts.len() >= 12;
    let snapshot = HardwareSensorSnapshot {
        sampled_at_ticks: ticks,
        fan1_rpm: parse_nullable_i32(parts[2]),
        fan2_rpm: parse_nullable_i32(parts[3]),
        cpu_temperature: parse_nullable_i32(parts[4]),
        battery_temperature: parse_nullable_i32(parts[5]),
        keyboard_backlight_mode: parse_nullable_i32(parts[6]),
        charge_start: parse_nullable_i32(parts[7]),
        charge_end: parse_nullable_i32(parts[8]),
        fan1_target_rpm: if extended {
            parse_nullable_i32(parts[9])
        } else {
            None
        },
        fan2_target_rpm: if extended {
            parse_nullable_i32(parts[10])
        } else {
            None
        },
        performance_mode: if extended {
            parse_nullable_i32(parts[11])
        } else {
            None
        },
        fn_lock_mode: if parts.len() >= 13 {
            parse_nullable_i32(parts[12])
        } else {
            None
        },
        lid_open_power_on: if parts.len() >= 14 {
            parse_nullable_i32(parts[13])
        } else {
            None
        },
        charger_watts: if parts.len() >= 15 {
            parse_nullable_i32(parts[14])
        } else {
            None
        },
        keyboard_backlight_timeout: if parts.len() >= 16 {
            parse_nullable_i32(parts[15])
        } else {
            None
        },
    };
    Some((parts[0].to_string(), snapshot))
}

impl HardwareSensorSnapshot {
    pub fn is_fresh_at(&self, now_ticks: i64) -> bool {
        let age = now_ticks - self.sampled_at_ticks;
        age >= 0 && age < SNAPSHOT_FRESH_TICKS
    }

    pub fn is_fresh(&self) -> bool {
        self.is_fresh_at(now_dotnet_ticks())
    }

    /// Serializes all 16 fields in the exact C# `Serialize` order.
    pub fn serialize(&self, request_id: &str) -> String {
        [
            request_id.to_string(),
            self.sampled_at_ticks.to_string(),
            format_nullable(self.fan1_rpm),
            format_nullable(self.fan2_rpm),
            format_nullable(self.cpu_temperature),
            format_nullable(self.battery_temperature),
            format_nullable(self.keyboard_backlight_mode),
            format_nullable(self.charge_start),
            format_nullable(self.charge_end),
            format_nullable(self.fan1_target_rpm),
            format_nullable(self.fan2_target_rpm),
            format_nullable(self.performance_mode),
            format_nullable(self.fn_lock_mode),
            format_nullable(self.lid_open_power_on),
            format_nullable(self.charger_watts),
            format_nullable(self.keyboard_backlight_timeout),
        ]
        .join("|")
    }

    pub fn try_parse(value: &str) -> Option<Self> {
        parse_snapshot_fields(value).map(|(_, snapshot)| snapshot)
    }

    pub fn parse_with_request_id(value: &str) -> Option<(String, Self)> {
        parse_snapshot_fields(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_response_filters_torn_values() {
        let output = [0u8, 0xD0, 0x07, 0xE8, 0x03]; // actual 2000, target 1000
        assert_eq!(parse_fan_response(&output), (Some(2000), Some(1000)));

        let torn = [0u8, 0xCD, 0x2F, 0x00, 0x00]; // 12237 actual
        assert_eq!(parse_fan_response(&torn), (None, Some(0)));

        assert_eq!(normalize_fan_rpm(Some(8000)), Some(8000));
        assert_eq!(normalize_fan_rpm(Some(8001)), None);
        assert_eq!(normalize_fan_rpm(Some(-1)), None);
        assert_eq!(normalize_fan_rpm(None), None);

        assert_eq!(parse_fan_response(&[0, 1]), (None, None));
        assert_eq!(
            parse_fan_response(&[0, 0x40, 0x1F, 0x40, 0x1F]),
            (Some(8000), Some(8000))
        );
    }

    #[test]
    fn signed_temperature_handles_negative_flag() {
        assert_eq!(parse_signed_temperature(&[0, 0, 45]), Some(45));
        assert_eq!(parse_signed_temperature(&[0, 1, 5]), Some(-5));
        assert_eq!(parse_signed_temperature(&[0, 0]), None);
        assert_eq!(normalize_cpu_temperature(Some(0)), None);
        assert_eq!(normalize_cpu_temperature(Some(42)), Some(42));
    }

    fn signed_word(value: i32) -> Vec<u8> {
        let negative = value < 0;
        let magnitude = value.unsigned_abs() as u16;
        vec![
            0,
            if negative { 1 } else { 0 },
            (magnitude & 0xFF) as u8,
            (magnitude >> 8) as u8,
        ]
    }

    #[test]
    fn signed_word_matches_csharp_parse() {
        assert_eq!(parse_signed_word(&[0, 0, 0x34, 0x12]), 0x1234);
        assert_eq!(parse_signed_word(&[0, 1, 0x34, 0x12]), -0x1234);
        assert_eq!(parse_signed_word(&[1, 0, 0x34, 0x12]), 0);
        assert_eq!(parse_signed_word(&[0, 0, 0x34]), 0);
        assert_eq!(parse_signed_word(&[]), 0);
        // Only byte 1 == 1 marks a negative reading.
        assert_eq!(parse_signed_word(&[0, 2, 0x34, 0x12]), 0x1234);
    }

    #[test]
    fn charger_watts_readings_use_flag_and_best_port() {
        assert_eq!(CHARGER_CONTRACT_GET_COMMAND, 0x0000_0902);
        assert_eq!(CHARGER_CONTRACT_PORT1_VOLTAGE_ALT_COMMAND, 0x0000_1902);
        assert_eq!(CHARGER_200W_FLAG_GET_COMMAND, 0x0000_3C06);

        let flag_200 = [0u8, 1];
        assert_eq!(
            compute_charger_watts_from_readings(
                Some(&flag_200),
                Some(&signed_word(20_000)),
                Some(&signed_word(3_000)),
                None,
                None,
                None,
            ),
            Some(200)
        );
        // 20 V * 3.25 A = 65 W on port 0.
        assert_eq!(
            compute_charger_watts_from_readings(
                None,
                Some(&signed_word(20_000)),
                Some(&signed_word(3_250)),
                None,
                None,
                None,
            ),
            Some(65)
        );
        // Port 0 is idle; port 1 falls back to the alternate voltage command.
        assert_eq!(
            compute_charger_watts_from_readings(
                Some(&[0, 0]),
                Some(&signed_word(0)),
                Some(&signed_word(3_000)),
                Some(&signed_word(0)),
                Some(&signed_word(3_000)),
                Some(&signed_word(15_000)),
            ),
            Some(45)
        );
        // Port 1 primary voltage wins when nonzero; the larger port contract wins.
        assert_eq!(
            compute_charger_watts_from_readings(
                None,
                Some(&signed_word(9_000)),
                Some(&signed_word(3_000)),
                Some(&signed_word(20_000)),
                Some(&signed_word(5_000)),
                Some(&signed_word(5_000)),
            ),
            Some(100)
        );
        // Negative readings, failed reads and implausible wattage yield None.
        assert_eq!(
            compute_charger_watts_from_readings(
                Some(&[1, 1]),
                Some(&signed_word(-20_000)),
                Some(&signed_word(3_000)),
                Some(&signed_word(5_000)),
                Some(&signed_word(-3_000)),
                None,
            ),
            None
        );
        assert_eq!(
            compute_charger_watts_from_readings(
                None,
                Some(&signed_word(50_000)),
                Some(&signed_word(10_000)),
                None,
                None,
                None,
            ),
            None
        );
        assert_eq!(
            compute_charger_watts_from_readings(None, None, None, None, None, None),
            None
        );
    }

    #[test]
    fn thresholds_and_backlight_timeout_parse() {
        assert_eq!(
            parse_charge_thresholds(&[0, 40, 70]),
            (Some(40), Some(70))
        );
        assert_eq!(parse_charge_thresholds(&[0, 40]), (Some(40), None));
        assert_eq!(parse_backlight_timeout(&[0, 0x2C, 0x01]), Some(300));
        assert_eq!(parse_backlight_timeout(&[1, 0x2C, 0x01]), None);
        assert_eq!(parse_backlight_timeout(&[0, 0x2C]), None);
        assert_eq!(clamp_backlight_timeout(301), 300);
        assert_eq!(clamp_backlight_timeout(60), 60);
        assert_eq!(parse_backlight_timeout(&[0, 0x01, 0x01]), Some(257));
    }

    #[test]
    fn commands_match_csharp_packing() {
        assert_eq!(fan_speed_get_command(0), 0x0000_0802);
        assert_eq!(fan_speed_get_command(1), 0x0001_0802);
        assert_eq!(temperature_get_command(0), 0x0000_0202);
        assert_eq!(temperature_get_command(0x0E), 0x000E_0202);
        // 0x1003 | 40<<16 | 70<<24 = 0x4628_1003
        assert_eq!(battery_thresholds_set_command(40, 70), 0x4628_1003);
        assert_eq!(
            performance_mode_set_command(PerformanceMode::Hunter),
            0x0003_0F04
        );
        assert_eq!(fan_noise_set_command(FanNoiseMode::Quiet), 0x0000_0C07);
        assert_eq!(fan_noise_set_command(FanNoiseMode::Standard), 0x0001_0C07);
        assert_eq!(fan_noise_set_command(FanNoiseMode::Noisy), 0x0002_0C07);
        assert_eq!(
            backlight_level_set_command(KeyboardBacklightLevel::Off),
            0x0002_1406
        );
        assert_eq!(
            backlight_level_set_command(KeyboardBacklightLevel::Low),
            0x0003_1406
        );
        assert_eq!(
            backlight_level_set_command(KeyboardBacklightLevel::High),
            0x0004_1406
        );
        assert_eq!(backlight_timeout_set_command(400), 0x012C_1106);
        assert_eq!(fn_lock_set_command(FnLockMode::Multimedia), 0x0001_0704);
        assert_eq!(fn_lock_set_command(FnLockMode::FunctionKeys), 0x0002_0704);
        assert_eq!(lid_open_power_on_set_command(false), 0x0000_1D06);
        assert_eq!(lid_open_power_on_set_command(true), 0x0001_1D06);
    }

    #[test]
    fn enum_parsing_matches_cli_compatibility() {
        assert_eq!(PerformanceMode::try_parse("true"), Some(PerformanceMode::Performance));
        assert_eq!(PerformanceMode::try_parse("FALSE"), Some(PerformanceMode::Smart));
        assert_eq!(PerformanceMode::try_parse("狂战"), Some(PerformanceMode::Hunter));
        assert_eq!(PerformanceMode::try_parse("3"), Some(PerformanceMode::Hunter));
        assert_eq!(PerformanceMode::try_parse("2"), None);
        assert_eq!(PerformanceMode::try_parse("hunter"), Some(PerformanceMode::Hunter));
        assert_eq!(PerformanceMode::next(PerformanceMode::Hunter), PerformanceMode::Smart);

        assert_eq!(FnLockMode::try_parse("Multimedia"), Some(FnLockMode::Multimedia));
        assert_eq!(FnLockMode::try_parse("functionkeys"), Some(FnLockMode::FunctionKeys));
        assert_eq!(FnLockMode::try_parse("3"), None);
        assert_eq!(KeyboardBacklightLevel::try_parse("high"), Some(KeyboardBacklightLevel::High));
        assert_eq!(KeyboardBacklightLevel::try_parse("1"), Some(KeyboardBacklightLevel::Low));
        assert_eq!(KeyboardBacklightLevel::try_parse("off,low"), None);
        assert_eq!(FanNoiseMode::try_parse("Noisy"), Some(FanNoiseMode::Noisy));
        assert_eq!(FanNoiseMode::try_parse("0"), None);
    }

    #[test]
    fn fallback_for_older_backlight_controllers() {
        assert_eq!(
            backlight_fallback_for_error(KeyboardBacklightLevel::Low, 1),
            Some((0x10, 50))
        );
        assert_eq!(
            backlight_fallback_for_error(KeyboardBacklightLevel::Off, 1),
            Some((0x10, 0))
        );
        assert_eq!(backlight_fallback_for_error(KeyboardBacklightLevel::High, 2), None);
    }

    #[test]
    fn thresholds_cli_validation() {
        assert_eq!(parse_thresholds("40,70"), Some((40, 70)));
        assert_eq!(parse_thresholds(" 0 , 100 "), Some((0, 100)));
        assert_eq!(parse_thresholds("0,0"), None);
        assert_eq!(parse_thresholds("70,40"), None);
        assert_eq!(parse_thresholds("101,100"), None);
        assert_eq!(parse_thresholds("40"), None);
        assert_eq!(parse_thresholds("40,70,10"), None);
    }

    #[test]
    fn snapshot_serializes_sixteen_fields_in_csharp_order() {
        let snapshot = HardwareSensorSnapshot {
            sampled_at_ticks: 638_000_000_000_000_000,
            fan1_rpm: Some(1200),
            fan2_rpm: Some(0),
            cpu_temperature: Some(45),
            battery_temperature: Some(36),
            keyboard_backlight_mode: Some(3),
            charge_start: Some(40),
            charge_end: Some(70),
            fan1_target_rpm: Some(1300),
            fan2_target_rpm: None,
            performance_mode: Some(1),
            fn_lock_mode: Some(2),
            lid_open_power_on: Some(1),
            charger_watts: Some(65),
            keyboard_backlight_timeout: Some(60),
        };
        let raw = snapshot.serialize("req123");
        let parts: Vec<&str> = raw.split('|').collect();
        assert_eq!(parts.len(), 16);
        assert_eq!(parts[0], "req123");
        assert_eq!(parts[1], "638000000000000000");
        assert_eq!(parts[10], "");
        assert_eq!(parts[15], "60");
        assert_eq!(
            raw,
            "req123|638000000000000000|1200|0|45|36|3|40|70|1300||1|2|1|65|60"
        );
        let (request_id, parsed) =
            HardwareSensorSnapshot::parse_with_request_id(&raw).expect("roundtrip");
        assert_eq!(request_id, "req123");
        assert_eq!(parsed, snapshot);
    }

    #[test]
    fn snapshot_parses_legacy_field_counts() {
        let base = "id|1000000|1200||45|36|3|40|70";
        let snapshot = HardwareSensorSnapshot::try_parse(base).expect("9 fields");
        assert_eq!(snapshot.fan1_rpm, Some(1200));
        assert_eq!(snapshot.fan2_rpm, None);
        assert_eq!(snapshot.cpu_temperature, Some(45));
        assert_eq!(snapshot.battery_temperature, Some(36));
        assert_eq!(snapshot.keyboard_backlight_mode, Some(3));
        assert_eq!(snapshot.charge_start, Some(40));
        assert_eq!(snapshot.charge_end, Some(70));
        assert_eq!(snapshot.fan1_target_rpm, None);
        assert_eq!(snapshot.performance_mode, None);

        let twelve = format!("{base}|1300||1");
        let snapshot = HardwareSensorSnapshot::try_parse(&twelve).expect("12 fields");
        assert_eq!(snapshot.fan1_target_rpm, Some(1300));
        assert_eq!(snapshot.fan2_target_rpm, None);
        assert_eq!(snapshot.performance_mode, Some(1));
        assert_eq!(snapshot.fn_lock_mode, None);

        let thirteen = format!("{twelve}|2");
        let snapshot = HardwareSensorSnapshot::try_parse(&thirteen).expect("13 fields");
        assert_eq!(snapshot.fn_lock_mode, Some(2));
        assert_eq!(snapshot.lid_open_power_on, None);

        let fourteen = format!("{thirteen}|1");
        let snapshot = HardwareSensorSnapshot::try_parse(&fourteen).expect("14 fields");
        assert_eq!(snapshot.lid_open_power_on, Some(1));
        assert_eq!(snapshot.charger_watts, None);

        let fifteen = format!("{fourteen}|65");
        let snapshot = HardwareSensorSnapshot::try_parse(&fifteen).expect("15 fields");
        assert_eq!(snapshot.charger_watts, Some(65));
        assert_eq!(snapshot.keyboard_backlight_timeout, None);

        let sixteen = format!("{fifteen}|60");
        let snapshot = HardwareSensorSnapshot::try_parse(&sixteen).expect("16 fields");
        assert_eq!(snapshot.keyboard_backlight_timeout, Some(60));
    }

    #[test]
    fn snapshot_rejects_malformed_input_and_bad_ticks() {
        assert!(HardwareSensorSnapshot::try_parse("id|1000|1|2|3|4|5|6|7|8").is_none());
        assert!(HardwareSensorSnapshot::try_parse("id|abc|1|2|3|4|5|6|7").is_none());
        assert!(HardwareSensorSnapshot::try_parse("id|-1|1|2|3|4|5|6|7").is_none());
        assert!(HardwareSensorSnapshot::try_parse(
            "id|3155378976000000000|1|2|3|4|5|6|7"
        )
        .is_none());
        assert!(HardwareSensorSnapshot::try_parse("id|1000|1|2|3|4|5|6|7").is_some());

        // Non-numeric optional fields are simply absent, like int.TryParse.
        let parsed = HardwareSensorSnapshot::try_parse("id|1000|x||3|4|5|6|7")
            .expect("optional fields nullable");
        assert_eq!(parsed.fan1_rpm, None);
        assert_eq!(parsed.cpu_temperature, Some(3));
    }

    #[test]
    fn freshness_window_is_thirty_seconds() {
        let snapshot = HardwareSensorSnapshot {
            sampled_at_ticks: 1_000_000_000,
            ..Default::default()
        };
        assert!(snapshot.is_fresh_at(1_000_000_000));
        assert!(snapshot.is_fresh_at(1_000_000_000 + SNAPSHOT_FRESH_TICKS - 1));
        assert!(!snapshot.is_fresh_at(1_000_000_000 + SNAPSHOT_FRESH_TICKS));
        assert!(!snapshot.is_fresh_at(999_999_999));
    }

    #[test]
    fn unix_epoch_converts_to_dotnet_ticks() {
        assert_eq!(
            unix_to_dotnet_ticks(0, 0),
            DOTNET_EPOCH_OFFSET_SECONDS * DOTNET_TICKS_PER_SECOND
        );
        assert_eq!(unix_to_dotnet_ticks(1, 500), 621_355_968_010_000_005);
    }

    #[test]
    fn bios_probe_classification_distinguishes_refusal_and_unknown() {
        let mut interface = None;
        assert_eq!(
            classify_probe(Err(WmiError::InterfaceNotFound), &mut interface),
            Some(false)
        );
        assert_eq!(interface, Some(false));

        let mut interface = None;
        assert_eq!(
            classify_probe(Err(WmiError::BiosRejected(1)), &mut interface),
            Some(false)
        );
        assert_eq!(interface, Some(true));

        let mut interface = None;
        assert_eq!(
            classify_probe(Err(WmiError::AccessDenied), &mut interface),
            None
        );
        assert_eq!(interface, None);

        // A successful command keeps interface=true even if a later command
        // cannot be classified.
        let mut interface = Some(true);
        assert_eq!(
            classify_probe(Err(WmiError::InterfaceNotFound), &mut interface),
            Some(false)
        );
        assert_eq!(interface, Some(true));

        let probe = BiosProbe {
            interface: Some(true),
            performance_mode: Some(true),
            ..Default::default()
        };
        let value = serde_json::to_value(probe).unwrap();
        assert_eq!(value["backlightMode"], serde_json::Value::Null);
        let parsed: BiosProbe = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, probe);
    }
}

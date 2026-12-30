//! Privileged command-slot protocol, elevation argument rewriting and payload parsing.
//!
//! The registry slot is shared between the unelevated tray and the elevated scheduled
//! task, so its formats are part of the cross-version contract.

use crate::battery::{self, BatteryProtectionMode};
use crate::fan::{self, FanNoiseMode};
use crate::performance::{
    self, GpuOverclockOffsets, PerformanceMode,
};
use crate::settings::{FnLockMode, KeyboardBacklightLevel};
use crate::snapshot::HardwareSensorSnapshot;
use crate::tuning::{CpuLimitValues, PerformanceTuningProfile};

pub use crate::settings::{TASK_ARGUMENT, TASK_NAME, TASK_VERSION};

pub const COMMAND_SEPARATOR: char = '\u{001F}';
pub const COMMAND_SEPARATOR_STR: &str = "\u{001F}";
pub const LEGACY_TASK_NAMES: [&str; 2] = [
    "Honor Magic Book Helper Privileged Hardware",
    "Honor PC Helper Privileged Hardware",
];
pub const TASK_TIME_LIMIT: &str = "PT5M";
pub const TASK_INSTANCES_QUEUE: u32 = 1;
pub const TASK_STATE_RUNNING: u32 = 4;
pub const RUNNING_TASK_WAIT_MS: u32 = 5_000;
pub const TASK_STATE_POLL_MS: u32 = 50;
pub const PICKUP_TIMEOUT_MS: u32 = 15_000;
pub const RESULT_TIMEOUT_MS: u32 = 30_000;
pub const LONG_RUNNING_RESULT_TIMEOUT_MS: u32 = 120_000;
pub const STALE_SLOT_MS: i64 = 120_000;
pub const LOCK_WAIT_MS: u32 = 2_000;
pub const SLOT_MUTEX_NAME: &str = r"Local\HonorMagicBookHelper.CommandSlot";

pub const BACKLIGHT_STATE_ARGUMENT: &str = "--apply-keyboard-backlight-state";
pub const RESUME_STATE_ARGUMENT: &str = "--apply-resume-state";
pub const FN_LOCK_ARGUMENT: &str = "--apply-fn-lock";
pub const LID_OPEN_POWER_ON_ARGUMENT: &str = "--apply-lid-open-power-on";
pub const READ_CHARGER_WATTS_ARGUMENT: &str = "--read-charger-watts";
pub const BATTERY_THRESHOLDS_ARGUMENT: &str = "--apply-battery-thresholds";
pub const POWER_UNLOCK_TASK_ARGUMENT: &str = "--apply-power-unlock";
pub const POWER_UNLOCK_ELEVATION_ARGUMENT: &str = "--apply-power-unlock-elevated";
pub const FAN_NOISE_TASK_ARGUMENT: &str = "--apply-noise-mode";
pub const FAN_LEVEL_TASK_ARGUMENT: &str = "--apply-fan-level";
pub const PERFORMANCE_TUNING_TASK_ARGUMENT: &str = "--apply-performance-tuning";
pub const GPU_OVERCLOCK_TASK_ARGUMENT: &str = "--apply-gpu-overclock";
pub const CPU_POWER_LIMIT_TASK_ARGUMENT: &str = "--apply-cpu-power-limits";
pub const SENSOR_READ_ARGUMENT: &str = "--read-sensors";
pub const BATTERY_REPORT_ARGUMENT: &str = "--write-battery-report";
pub const ENABLE_DIAGNOSTIC_POLICY_ARGUMENT: &str = "--enable-diagnostic-policy";
pub const HONOR_SERVICES_ARGUMENT: &str = "--apply-honor-services";
pub const HONOR_SECURITY_SDK_ARGUMENT: &str = "--apply-honor-security-sdk";
pub const BIOS_COLOR_RESTORE_ARGUMENT: &str = "--apply-bios-color-profile";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    Interactive,
    UnlessDeclined,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareApplyOutcome {
    Applied,
    Declined,
    Busy,
    Failed,
}

pub fn can_elevate(elevation: Elevation, elevation_declined: bool) -> bool {
    match elevation {
        Elevation::Interactive => true,
        Elevation::UnlessDeclined => !elevation_declined,
        Elevation::Never => false,
    }
}

/// Background post-wake restores retry while `Elevation::Never`; sensor reads yield immediately.
pub fn reserve_attempts(elevation: Elevation, is_sensor_read: bool) -> u32 {
    if elevation == Elevation::Never && !is_sensor_read {
        3
    } else {
        1
    }
}

/// Result wait budget: long-running system tools get 120s instead of 30s.
pub fn result_timeout_ms(argument: &str) -> u32 {
    match argument {
        BATTERY_REPORT_ARGUMENT
        | ENABLE_DIAGNOSTIC_POLICY_ARGUMENT
        | HONOR_SERVICES_ARGUMENT
        | HONOR_SECURITY_SDK_ARGUMENT
        | BIOS_COLOR_RESTORE_ARGUMENT => LONG_RUNNING_RESULT_TIMEOUT_MS,
        _ => RESULT_TIMEOUT_MS,
    }
}

// ---------------------------------------------------------------------------
// Slot and result formats
// ---------------------------------------------------------------------------

/// `requestId<US>argument<US>value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCommand {
    pub request_id: String,
    pub argument: String,
    pub value: String,
}

impl PendingCommand {
    pub fn new(
        request_id: impl Into<String>,
        argument: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            argument: argument.into(),
            value: value.into(),
        }
    }

    pub fn format(&self) -> String {
        format!(
            "{}{}{}{}{}",
            self.request_id, COMMAND_SEPARATOR, self.argument, COMMAND_SEPARATOR, self.value
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        parse_pending_command(raw)
    }
}

pub fn build_pending_command(request_id: &str, argument: &str, value: &str) -> String {
    format!("{request_id}{COMMAND_SEPARATOR}{argument}{COMMAND_SEPARATOR}{value}")
}

/// Parses a three-field slot value; rejects any other field count and an empty request id.
pub fn parse_pending_command(raw: &str) -> Option<PendingCommand> {
    let parts: Vec<&str> = raw.split(COMMAND_SEPARATOR).collect();
    if parts.len() != 3 || parts[0].is_empty() {
        return None;
    }
    Some(PendingCommand {
        request_id: parts[0].to_string(),
        argument: parts[1].to_string(),
        value: parts[2].to_string(),
    })
}

/// Request id from the first slot field, mirroring `TryTakePendingCommand`.
pub fn pending_request_id(raw: &str) -> Option<&str> {
    let separator = raw.find(COMMAND_SEPARATOR)?;
    if separator == 0 {
        None
    } else {
        Some(&raw[..separator])
    }
}

/// Whether the raw slot value belongs to `request_id`.
pub fn slot_owned_by(raw: &str, request_id: &str) -> bool {
    let prefix = format!("{request_id}{COMMAND_SEPARATOR}");
    raw.starts_with(&prefix)
}

/// Whether a reserved slot value is a sensor read (allows detection without parsing).
pub fn is_sensor_read_slot(raw: &str) -> bool {
    raw.contains(&format!(
        "{COMMAND_SEPARATOR}{SENSOR_READ_ARGUMENT}{COMMAND_SEPARATOR}"
    ))
}

/// `requestId<US>exitCode[<US>message]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub request_id: String,
    pub exit_code: i32,
    pub message: Option<String>,
}

impl CommandResult {
    pub fn is_success(&self) -> bool {
        self.exit_code == 0
    }

    /// 0 applied, 1 hardware failure with a message, anything else not executed.
    pub fn outcome(&self, default_error: &str) -> CommandOutcome {
        match self.exit_code {
            0 => CommandOutcome::Applied,
            1 => CommandOutcome::HardwareFailed(
                self.message
                    .clone()
                    .filter(|message| !message.trim().is_empty())
                    .unwrap_or_else(|| default_error.to_string()),
            ),
            _ => CommandOutcome::NotExecuted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    Applied,
    HardwareFailed(String),
    NotExecuted,
}

pub fn build_command_result(request_id: &str, exit_code: i32, message: Option<&str>) -> String {
    match message {
        Some(message) => format!(
            "{request_id}{COMMAND_SEPARATOR}{exit_code}{COMMAND_SEPARATOR}{message}"
        ),
        None => format!("{request_id}{COMMAND_SEPARATOR}{exit_code}"),
    }
}

pub fn parse_command_result(raw: &str) -> Option<CommandResult> {
    let parts: Vec<&str> = raw.split(COMMAND_SEPARATOR).collect();
    if parts.len() < 2 || parts[0].is_empty() {
        return None;
    }
    let exit_code = parts[1].trim().parse::<i32>().ok()?;
    let message = parts
        .get(2)
        .filter(|message| !message.trim().is_empty())
        .map(|message| (*message).to_string());
    Some(CommandResult {
        request_id: parts[0].to_string(),
        exit_code,
        message,
    })
}

// ---------------------------------------------------------------------------
// Stale slot rules
// ---------------------------------------------------------------------------

/// A slot is fresh only when its stamp exists, is not ahead of `now` (a value from
/// before a reboot resets the tick counter) and is younger than 120 seconds.
pub fn is_slot_stamp_fresh(stamp_ticks: Option<i64>, now_ticks: i64) -> bool {
    let Some(written) = stamp_ticks else {
        return false;
    };
    if written > now_ticks {
        return false;
    }
    (now_ticks as i128 - written as i128) < STALE_SLOT_MS as i128
}

pub fn is_slot_stale(stamp_ticks: Option<i64>, now_ticks: i64) -> bool {
    !is_slot_stamp_fresh(stamp_ticks, now_ticks)
}

/// A present slot whose stamp is absent/stale must be discarded before reserving again.
pub fn should_clear_stale_slot(slot_present: bool, stamp_ticks: Option<i64>, now_ticks: i64) -> bool {
    slot_present && is_slot_stale(stamp_ticks, now_ticks)
}

/// Whether a non-empty slot still counts as an in-flight command.
pub fn is_command_slot_pending(
    slot: Option<&str>,
    stamp_ticks: Option<i64>,
    now_ticks: i64,
) -> bool {
    slot.is_some_and(|value| !value.is_empty()) && is_slot_stamp_fresh(stamp_ticks, now_ticks)
}

/// Conflict argument resolution: slot occupant argument wins, then the in-flight fallback.
pub fn resolve_conflict_argument(occupant: Option<&str>, fallback_argument: Option<&str>) -> String {
    if let Some(occupant) = occupant {
        let parts: Vec<&str> = occupant.split(COMMAND_SEPARATOR).collect();
        if parts.len() >= 2 && !parts[1].trim().is_empty() {
            return parts[1].to_string();
        }
    }
    match fallback_argument {
        Some(argument) if !argument.trim().is_empty() => argument.to_string(),
        _ => "unknown".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Elevation argument rewriting
// ---------------------------------------------------------------------------

/// UAC fallback arguments use `--set-*`; performance unlock has a hardware-only entry
/// (`--apply-power-unlock-elevated`) that must not select the manual preference command.
pub fn resolve_elevation_argument(argument: &str) -> String {
    if argument == POWER_UNLOCK_TASK_ARGUMENT {
        POWER_UNLOCK_ELEVATION_ARGUMENT.to_string()
    } else {
        argument.replace("--apply-", "--set-")
    }
}

// ---------------------------------------------------------------------------
// Command payload parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BacklightState {
    pub level: KeyboardBacklightLevel,
    pub seconds: u16,
}

/// Parses `"Level,seconds"` where level is a defined `KeyboardBacklightLevel`.
pub fn parse_backlight_state(value: &str) -> Option<BacklightState> {
    let separator = value.find(',')?;
    if separator == 0 {
        return None;
    }
    let level = KeyboardBacklightLevel::parse(&value[..separator])?;
    let seconds = value[separator + 1..].trim().parse::<u16>().ok()?;
    Some(BacklightState { level, seconds })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeState {
    pub level: Option<KeyboardBacklightLevel>,
    pub seconds: u16,
    pub battery_mode: Option<BatteryProtectionMode>,
    pub fn_lock_mode: Option<FnLockMode>,
}

impl ResumeState {
    pub fn is_noop(&self) -> bool {
        self.level.is_none() && self.battery_mode.is_none() && self.fn_lock_mode.is_none()
    }

    /// Formats `level,seconds,battery[,fnLock]` with `"none"` placeholders.
    pub fn format(&self) -> String {
        let level = self
            .level
            .map(|level| level.as_str().to_string())
            .unwrap_or_else(|| "none".to_string());
        let battery = self
            .battery_mode
            .map(|mode| mode.as_str().to_string())
            .unwrap_or_else(|| "none".to_string());
        match self.fn_lock_mode {
            Some(fn_lock) => format!(
                "{},{},{},{}",
                level,
                self.seconds,
                battery,
                fn_lock.as_str()
            ),
            None => format!("{level},{},{}", self.seconds, battery),
        }
    }
}

/// Parses `"Level,seconds,Battery"` or `"Level,seconds,Battery,FnLock"` where `none`
/// omits a piece. At least one of level/battery/FnLock must be present.
pub fn parse_resume_state(value: &str) -> Option<ResumeState> {
    let parts: Vec<&str> = value.split(',').collect();
    if !matches!(parts.len(), 3 | 4) {
        return None;
    }
    let seconds = parts[1].trim().parse::<u16>().ok()?;

    let level = if parts[0].eq_ignore_ascii_case("none") {
        None
    } else {
        Some(KeyboardBacklightLevel::parse(parts[0])?)
    };
    let battery_mode = if parts[2].eq_ignore_ascii_case("none") {
        None
    } else {
        Some(BatteryProtectionMode::parse(parts[2])?)
    };
    let fn_lock_mode = if parts.len() == 4 && !parts[3].eq_ignore_ascii_case("none") {
        Some(FnLockMode::parse(parts[3])?)
    } else {
        None
    };

    if level.is_none() && battery_mode.is_none() && fn_lock_mode.is_none() {
        return None;
    }
    Some(ResumeState {
        level,
        seconds,
        battery_mode,
        fn_lock_mode,
    })
}

/// Strict bool parser matching `bool.TryParse` (only true/false, case-insensitive).
pub fn parse_bool_text(value: &str) -> Option<bool> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub fn parse_performance_mode_payload(value: &str) -> Option<PerformanceMode> {
    PerformanceMode::parse(value)
}

pub fn parse_battery_mode_payload(value: &str) -> Option<BatteryProtectionMode> {
    BatteryProtectionMode::parse(value)
}

pub fn parse_battery_thresholds_payload(value: &str) -> Option<(u8, u8)> {
    battery::parse_battery_thresholds(value)
}

pub fn parse_fan_noise_payload(value: &str) -> Option<FanNoiseMode> {
    FanNoiseMode::parse(value)
}

pub fn parse_fan_level_payload(value: &str, max_level: i32) -> Option<i32> {
    fan::parse_fan_level(value, max_level)
}

pub fn parse_gpu_overclock_payload(value: &str) -> Option<GpuOverclockOffsets> {
    performance::parse_gpu_overclock_offsets(value)
}

pub fn parse_cpu_limits_payload(
    profile: &PerformanceTuningProfile,
    value: &str,
) -> Option<CpuLimitValues> {
    profile.try_parse_cpu_limits(value)
}

pub fn parse_tuning_values_payload(
    profile: &PerformanceTuningProfile,
    value: &str,
) -> Option<[i32; 10]> {
    profile.try_parse_values(value)
}

/// Accepts only the canonical battery-report path owned by this application, rejecting
/// relative paths and `\\?\` / `\\.\` device prefixes.
pub fn is_allowed_battery_report_path(
    candidate: Option<&str>,
    canonical_output_path: &str,
) -> bool {
    let Some(candidate) = candidate.filter(|value| !value.trim().is_empty()) else {
        return false;
    };
    if candidate.starts_with(r"\\?\") || candidate.starts_with(r"\\.\") {
        return false;
    }
    // The canonical path is absolute; exact case-insensitive equality is intentionally
    // stricter than Path.GetFullPath so traversal or relative names never pass.
    candidate.eq_ignore_ascii_case(canonical_output_path)
}

pub fn validate_performance_command(value: &str) -> bool {
    PerformanceMode::parse(value).is_some()
}

pub fn validate_battery_mode_command(value: &str) -> bool {
    BatteryProtectionMode::parse(value).is_some()
}

pub fn validate_battery_thresholds_command(value: &str) -> bool {
    battery::parse_battery_thresholds(value).is_some()
}

pub fn validate_fan_noise_command(value: &str) -> bool {
    FanNoiseMode::parse(value).is_some()
}

pub fn validate_fan_level_command(value: &str, max_level: i32) -> bool {
    fan::parse_fan_level(value, max_level).is_some()
}

pub fn validate_gpu_overclock_command(value: &str) -> bool {
    performance::parse_gpu_overclock_offsets(value).is_some()
}

// ---------------------------------------------------------------------------
// Snapshot patch after a write
// ---------------------------------------------------------------------------

/// Applies the written setting to the cached snapshot so the EC's stale readback does
/// not immediately move the UI back. Mirrors `PrivilegedHardware.SnapshotPatchFor`.
pub fn snapshot_patch_for(
    snapshot: &HardwareSensorSnapshot,
    argument: &str,
    value: &str,
) -> Option<HardwareSensorSnapshot> {
    match argument {
        "--apply-keyboard-backlight" => {
            let level = KeyboardBacklightLevel::parse(value)?;
            let raw = level.raw_mode();
            Some(snapshot.with_backlight_mode(raw))
        }
        "--apply-keyboard-backlight-timeout" => {
            let seconds = value.trim().parse::<u16>().ok()?;
            let clamped = KeyboardBacklightLevel::clamp_timeout(seconds);
            Some(snapshot.with_backlight_timeout(clamped))
        }
        BACKLIGHT_STATE_ARGUMENT => {
            let state = parse_backlight_state(value)?;
            let clamped = KeyboardBacklightLevel::clamp_timeout(state.seconds);
            Some(
                snapshot
                    .with_backlight_mode(state.level.raw_mode())
                    .with_backlight_timeout(clamped),
            )
        }
        RESUME_STATE_ARGUMENT => {
            let state = parse_resume_state(value)?;
            let mut result = *snapshot;
            if let Some(level) = state.level {
                result = result
                    .with_backlight_mode(level.raw_mode())
                    .with_backlight_timeout(KeyboardBacklightLevel::clamp_timeout(state.seconds));
            }
            if let Some(mode) = state.battery_mode {
                let (start, end) = mode.thresholds();
                result = result.with_battery_thresholds(start as i32, end as i32);
            }
            if let Some(fn_lock) = state.fn_lock_mode {
                result = result.with_fn_lock_mode(fn_lock.raw() as i32);
            }
            Some(result)
        }
        "--apply-battery-mode" => {
            let mode = BatteryProtectionMode::parse(value)?;
            let (start, end) = mode.thresholds();
            Some(snapshot.with_battery_thresholds(start as i32, end as i32))
        }
        BATTERY_THRESHOLDS_ARGUMENT => {
            let (start, end) = battery::parse_battery_thresholds(value)?;
            Some(snapshot.with_battery_thresholds(start as i32, end as i32))
        }
        FN_LOCK_ARGUMENT => {
            let mode = FnLockMode::parse(value)?;
            Some(snapshot.with_fn_lock_mode(mode.raw()))
        }
        LID_OPEN_POWER_ON_ARGUMENT => {
            let enabled = parse_bool_text(value)?;
            Some(snapshot.with_lid_open_power_on(i32::from(enabled)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_command_format_and_parse() {
        let raw = build_pending_command("req1", "--apply-battery-mode", "Office");
        assert_eq!(raw, "req1\u{1F}--apply-battery-mode\u{1F}Office");
        let parsed = parse_pending_command(&raw).unwrap();
        assert_eq!(parsed.request_id, "req1");
        assert_eq!(parsed.argument, "--apply-battery-mode");
        assert_eq!(parsed.value, "Office");
        assert_eq!(
            PendingCommand::new("req1", "--apply-battery-mode", "Office").format(),
            raw
        );
        assert_eq!(pending_request_id(&raw), Some("req1"));
        assert_eq!(pending_request_id("no-separator"), None);
        assert_eq!(pending_request_id("\u{1F}arg\u{1F}val"), None);

        assert!(parse_pending_command("req1\u{1F}arg").is_none());
        assert!(parse_pending_command("req1\u{1F}arg\u{1F}val\u{1F}extra").is_none());
        assert!(parse_pending_command("\u{1F}arg\u{1F}val").is_none());
        assert_eq!(parse_pending_command("req1\u{1F}--read-charger-watts\u{1F}").unwrap().value, "");
        assert!(slot_owned_by(&raw, "req1"));
        assert!(!slot_owned_by(&raw, "req11"));
        assert!(is_sensor_read_slot("r\u{1F}--read-sensors\u{1F}x"));
        assert!(!is_sensor_read_slot("r\u{1F}--apply-battery-mode\u{1F}Home"));
    }

    #[test]
    fn command_result_format_and_parse() {
        let ok = build_command_result("req1", 0, None);
        assert_eq!(ok, "req1\u{1F}0");
        let parsed = parse_command_result(&ok).unwrap();
        assert!(parsed.is_success());
        assert_eq!(parsed.message, None);
        assert_eq!(parsed.outcome("default"), CommandOutcome::Applied);

        let failed = build_command_result("req1", 1, Some("hardware said no"));
        assert_eq!(failed, "req1\u{1F}1\u{1F}hardware said no");
        let parsed_failed = parse_command_result(&failed).unwrap();
        assert_eq!(parsed_failed.exit_code, 1);
        assert_eq!(parsed_failed.message.as_deref(), Some("hardware said no"));
        assert_eq!(
            parsed_failed.outcome("default"),
            CommandOutcome::HardwareFailed("hardware said no".into())
        );

        let empty_message = parse_command_result("req1\u{1F}1\u{1F} ").unwrap();
        assert_eq!(empty_message.message, None);
        assert_eq!(
            empty_message.outcome("fallback"),
            CommandOutcome::HardwareFailed("fallback".into())
        );
        let not_run = parse_command_result("req1\u{1F}2").unwrap();
        assert_eq!(not_run.outcome("x"), CommandOutcome::NotExecuted);

        assert!(parse_command_result("").is_none());
        assert!(parse_command_result("req1").is_none());
        assert!(parse_command_result("\u{1F}0").is_none());
        assert!(parse_command_result("req1\u{1F}abc").is_none());
    }

    #[test]
    fn stale_slot_rules() {
        let now = 1_000_000_i64;
        assert!(is_slot_stamp_fresh(Some(now), now));
        assert!(is_slot_stamp_fresh(Some(now - STALE_SLOT_MS + 1), now));
        assert!(!is_slot_stamp_fresh(Some(now - STALE_SLOT_MS), now));
        assert!(!is_slot_stamp_fresh(Some(now + 1), now));
        assert!(!is_slot_stamp_fresh(None, now));
        assert!(is_slot_stale(None, now));
        assert!(is_slot_stale(Some(now + 1), now));
        assert!(is_slot_stale(Some(now - STALE_SLOT_MS), now));
        assert!(!is_slot_stale(Some(now - 1000), now));

        assert!(should_clear_stale_slot(true, None, now));
        assert!(should_clear_stale_slot(true, Some(now - STALE_SLOT_MS), now));
        assert!(!should_clear_stale_slot(true, Some(now), now));
        assert!(!should_clear_stale_slot(false, None, now));

        assert!(is_command_slot_pending(Some("slot"), Some(now), now));
        assert!(!is_command_slot_pending(Some("slot"), Some(now - STALE_SLOT_MS), now));
        assert!(!is_command_slot_pending(Some(""), Some(now), now));
        assert!(!is_command_slot_pending(None, Some(now), now));
    }

    #[test]
    fn elevation_rewrite_rules() {
        assert_eq!(
            resolve_elevation_argument(POWER_UNLOCK_TASK_ARGUMENT),
            POWER_UNLOCK_ELEVATION_ARGUMENT
        );
        assert_ne!(
            resolve_elevation_argument(POWER_UNLOCK_TASK_ARGUMENT),
            "--set-power-unlock"
        );
        assert_eq!(
            resolve_elevation_argument("--apply-battery-mode"),
            "--set-battery-mode"
        );
        assert_eq!(resolve_elevation_argument("--read-sensors"), "--read-sensors");
        assert_eq!(
            resolve_elevation_argument("--apply-keyboard-backlight-state"),
            "--set-keyboard-backlight-state"
        );
    }

    #[test]
    fn timeout_and_elevation_helpers() {
        assert_eq!(result_timeout_ms("--apply-battery-mode"), 30_000);
        assert_eq!(result_timeout_ms(BATTERY_REPORT_ARGUMENT), 120_000);
        assert_eq!(result_timeout_ms(HONOR_SERVICES_ARGUMENT), 120_000);
        assert_eq!(result_timeout_ms(BIOS_COLOR_RESTORE_ARGUMENT), 120_000);
        assert_eq!(reserve_attempts(Elevation::Never, false), 3);
        assert_eq!(reserve_attempts(Elevation::Never, true), 1);
        assert_eq!(reserve_attempts(Elevation::Interactive, false), 1);
        assert!(can_elevate(Elevation::Interactive, true));
        assert!(!can_elevate(Elevation::UnlessDeclined, true));
        assert!(can_elevate(Elevation::UnlessDeclined, false));
        assert!(!can_elevate(Elevation::Never, false));
    }

    #[test]
    fn conflict_argument_resolution() {
        assert_eq!(
            resolve_conflict_argument(Some("req1\u{1F}--apply-battery-mode\u{1F}Office"), Some("--read-sensors")),
            "--apply-battery-mode"
        );
        assert_eq!(
            resolve_conflict_argument(None, Some("--read-sensors")),
            "--read-sensors"
        );
        assert_eq!(resolve_conflict_argument(None, None), "unknown");
        assert_eq!(resolve_conflict_argument(Some("malformed"), Some(" ")), "unknown");
        assert_eq!(
            resolve_conflict_argument(Some("req\u{1F}\u{1F}val"), Some("--apply-x")),
            "--apply-x"
        );
    }

    #[test]
    fn backlight_state_and_resume_payload_parsing() {
        assert_eq!(
            parse_backlight_state("High,300"),
            Some(BacklightState {
                level: KeyboardBacklightLevel::High,
                seconds: 300
            })
        );
        assert_eq!(
            parse_backlight_state("1, 30"),
            Some(BacklightState {
                level: KeyboardBacklightLevel::Low,
                seconds: 30
            })
        );
        assert_eq!(parse_backlight_state(",30"), None);
        assert_eq!(parse_backlight_state("High"), None);
        assert_eq!(parse_backlight_state("Bogus,30"), None);
        assert_eq!(parse_backlight_state("High,70000"), None);

        let combined = parse_resume_state("Low,30,Office").unwrap();
        assert_eq!(combined.level, Some(KeyboardBacklightLevel::Low));
        assert_eq!(combined.seconds, 30);
        assert_eq!(combined.battery_mode, Some(BatteryProtectionMode::Office));
        assert_eq!(combined.fn_lock_mode, None);

        let battery_only = parse_resume_state("none,0,Travel").unwrap();
        assert_eq!(battery_only.level, None);
        assert_eq!(battery_only.seconds, 0);
        assert_eq!(battery_only.battery_mode, Some(BatteryProtectionMode::Travel));
        assert!(parse_resume_state("none,0,none").is_none());
        assert!(parse_resume_state("none,0,none,none").is_none());
        assert!(parse_resume_state("none,0,none,InvalidMode").is_none());
        assert!(parse_resume_state("Low,abc,Home").is_none());
        assert!(parse_resume_state("Low,30").is_none());
        assert!(parse_resume_state("Low,30,Home,FunctionKeys,extra").is_none());

        let with_fn = parse_resume_state("Low,0,none,FunctionKeys").unwrap();
        assert_eq!(with_fn.level, Some(KeyboardBacklightLevel::Low));
        assert_eq!(with_fn.battery_mode, None);
        assert_eq!(with_fn.fn_lock_mode, Some(FnLockMode::FunctionKeys));
        let fn_only = parse_resume_state("none,0,none,Multimedia").unwrap();
        assert_eq!(fn_only.fn_lock_mode, Some(FnLockMode::Multimedia));
        assert!(!fn_only.is_noop());

        assert_eq!(
            parse_resume_state("Low,15,Home,FunctionKeys").unwrap().format(),
            "Low,15,Home,FunctionKeys"
        );
        assert_eq!(parse_resume_state("none,0,Travel").unwrap().format(), "none,0,Travel");
    }

    #[test]
    fn payload_validators() {
        assert!(validate_performance_command("Hunter"));
        assert!(!validate_performance_command("2"));
        assert!(validate_battery_mode_command("Office"));
        assert!(!validate_battery_mode_command("99"));
        assert!(validate_battery_thresholds_command("45,85"));
        assert!(!validate_battery_thresholds_command("85,45"));
        assert!(validate_fan_noise_command("Quiet"));
        assert!(!validate_fan_noise_command("0"));
        assert!(validate_fan_level_command("4", 4));
        assert!(!validate_fan_level_command("5", 4));
        assert!(validate_gpu_overclock_command("150,300"));
        assert!(!validate_gpu_overclock_command("201,300"));
        assert_eq!(parse_bool_text("True"), Some(true));
        assert_eq!(parse_bool_text(" false "), Some(false));
        assert_eq!(parse_bool_text("1"), None);
        assert_eq!(
            parse_performance_mode_payload("3"),
            Some(PerformanceMode::Hunter)
        );
    }

    #[test]
    fn snapshot_patch_matches_golden_cases() {
        let base = HardwareSensorSnapshot {
            sampled_at_ticks: 638_000_000_000_000_000,
            fan1_rpm: None,
            fan2_rpm: None,
            cpu_temperature: None,
            battery_temperature: None,
            keyboard_backlight_mode: None,
            charge_start: None,
            charge_end: None,
            fan1_target_rpm: None,
            fan2_target_rpm: None,
            performance_mode: None,
            fn_lock_mode: None,
            lid_open_power_on: None,
            charger_watts: None,
            keyboard_backlight_timeout: None,
        };

        let resume = snapshot_patch_for(&base, RESUME_STATE_ARGUMENT, "High,15,Home").unwrap();
        assert_eq!(resume.keyboard_backlight_mode, Some(4));
        assert_eq!(resume.keyboard_backlight_timeout, Some(15));
        assert_eq!(resume.charge_start, Some(40));
        assert_eq!(resume.charge_end, Some(70));

        let timeout = snapshot_patch_for(&base, "--apply-keyboard-backlight-timeout", "300").unwrap();
        assert_eq!(timeout.keyboard_backlight_timeout, Some(300));
        let timeout_clamped =
            snapshot_patch_for(&base, "--apply-keyboard-backlight-timeout", "65535").unwrap();
        assert_eq!(timeout_clamped.keyboard_backlight_timeout, Some(300));

        let fn_patch = snapshot_patch_for(&base, RESUME_STATE_ARGUMENT, "Low,0,none,FunctionKeys").unwrap();
        assert_eq!(fn_patch.keyboard_backlight_mode, Some(3));
        assert_eq!(fn_patch.fn_lock_mode, Some(2));
        assert_eq!(fn_patch.charge_start, None);

        let lid_on = snapshot_patch_for(&base, LID_OPEN_POWER_ON_ARGUMENT, "True").unwrap();
        assert_eq!(lid_on.lid_open_power_on, Some(1));
        let lid_off = snapshot_patch_for(&base, LID_OPEN_POWER_ON_ARGUMENT, "False").unwrap();
        assert_eq!(lid_off.lid_open_power_on, Some(0));
        assert!(snapshot_patch_for(&base, LID_OPEN_POWER_ON_ARGUMENT, "invalid").is_none());

        let battery_mode = snapshot_patch_for(&base, "--apply-battery-mode", "Office").unwrap();
        assert_eq!(battery_mode.charge_start, Some(70));
        assert_eq!(battery_mode.charge_end, Some(90));
        assert!(snapshot_patch_for(&base, "--apply-battery-mode", "99").is_none());

        let thresholds = snapshot_patch_for(&base, BATTERY_THRESHOLDS_ARGUMENT, "45,85").unwrap();
        assert_eq!(thresholds.charge_start, Some(45));
        assert_eq!(thresholds.charge_end, Some(85));

        let fn_lock = snapshot_patch_for(&base, FN_LOCK_ARGUMENT, "FunctionKeys").unwrap();
        assert_eq!(fn_lock.fn_lock_mode, Some(2));

        let backlight = snapshot_patch_for(&base, "--apply-keyboard-backlight", "High").unwrap();
        assert_eq!(backlight.keyboard_backlight_mode, Some(4));
        let state = snapshot_patch_for(&base, BACKLIGHT_STATE_ARGUMENT, "Low,600").unwrap();
        assert_eq!(state.keyboard_backlight_mode, Some(3));
        assert_eq!(state.keyboard_backlight_timeout, Some(300));
        assert!(snapshot_patch_for(&base, BACKLIGHT_STATE_ARGUMENT, "Low,70000").is_none());

        assert!(snapshot_patch_for(&base, "--read-sensors", "x").is_none());
        assert!(is_allowed_battery_report_path(
            Some(r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"),
            r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"
        ));
        assert!(is_allowed_battery_report_path(
            Some(r"C:\USERS\A\APPDATA\LOCAL\HONORMAGICBOOKHELPER\BATTERY-REPORT.HTML"),
            r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"
        ));
        assert!(!is_allowed_battery_report_path(
            Some(r"C:\Windows\Temp\evil.html"),
            r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"
        ));
        assert!(!is_allowed_battery_report_path(
            Some(r"\\?\C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"),
            r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"
        ));
        assert!(!is_allowed_battery_report_path(
            Some("battery-report.html"),
            r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"
        ));
        assert!(!is_allowed_battery_report_path(
            None,
            r"C:\Users\A\AppData\Local\HonorMagicBookHelper\battery-report.html"
        ));
    }
}

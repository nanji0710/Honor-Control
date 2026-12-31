//! Hardware command implementations shared by the elevated task worker and the
//! `--set-*` / `--apply-*` entry points.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use honor_core::battery::{self, BatteryProtectionMode};
use honor_core::performance::parse_gpu_overclock_offsets;
use honor_core::settings::{keys, FnLockMode as CoreFnLock, KeyboardBacklightLevel as CoreBacklight};
use honor_core::tuning::PerformanceTuningProfile;
use honor_platform::gpu::{self, GpuMode, HnSdk};
use honor_platform::sensors::{self, FnLockMode, KeyboardBacklightLevel, PerformanceMode};
use honor_platform::shell;
use honor_platform::wmi::WmiSession;

use crate::log;
use crate::store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    /// The argument or its value was not recognised (exit code 2 in the C# build).
    Unparsed,
    /// The hardware refused or the operation failed.
    Failed(String),
}

impl ApplyError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

fn wmi_failed(error: impl std::fmt::Display) -> ApplyError {
    ApplyError::Failed(error.to_string())
}

fn session() -> WmiSession {
    WmiSession::new()
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Applies a `--apply-*` command that needs physical hardware but no platform service.
///
/// Audio, device and service handlers are layered on top by the caller; when this
/// returns `Unparsed` the caller may still have a handler for the argument.
pub fn apply_core(argument: &str, value: &str) -> Result<(), ApplyError> {
    match argument {
        "--apply-battery-mode" => apply_battery_mode(value, false),
        "--apply-battery-thresholds" => apply_battery_thresholds(value, false),
        "--apply-power-unlock" | "--apply-power-unlock-elevated" => apply_power_mode(value, false),
        "--apply-noise-mode" => apply_noise_mode(value, false),
        "--apply-fan-level" => apply_fan_level(value, false),
        "--apply-performance-tuning" => apply_performance_tuning(value, false),
        "--apply-cpu-power-limits" => apply_cpu_power_limits(value, false),
        "--apply-gpu-overclock" => apply_gpu_overclock(value, false),
        "--apply-keyboard-backlight" => apply_backlight(value, false),
        "--apply-keyboard-backlight-timeout" => apply_backlight_timeout(value, false),
        "--apply-backlight-state" => apply_backlight_state(value, false),
        "--apply-resume-state" => apply_resume_state(value, false),
        "--apply-fn-lock" => apply_fn_lock(value, false),
        "--apply-lid-open-power-on" => apply_lid_open_power_on(value, false),
        "--apply-audio-profile" => apply_audio_profile(value),
        "--apply-microphone-scene" => apply_microphone_scene(value),
        "--apply-camera-off" => apply_camera_off(value),
        "--apply-touchscreen-off" => apply_touchscreen_off(value),
        "--apply-honor-services" => apply_honor_services(value),
        "--apply-honor-security-sdk" => apply_honor_security_sdk(value),
        "--grant-camera-access" => apply_grant_camera_access(),
        "--grant-brightness-access" => apply_grant_brightness_access(),
        "--write-battery-report" => apply_write_battery_report(value),
        "--enable-diagnostic-policy" => {
            crate::services::enable_diagnostic_service().map_err(ApplyError::Failed)
        }
        "--read-charger-watts" => apply_read_charger_watts(),
        "--read-sensors" => apply_read_sensors(value, false),
        _ => Err(ApplyError::Unparsed),
    }
}

/// Applies a `--set-*` command and persists the preference fields exactly like the C# CLI.
pub fn set_core(argument: &str, value: &str) -> Result<(), ApplyError> {
    match argument {
        "--set-battery-mode" => apply_battery_mode(value, true),
        "--set-battery-thresholds" => apply_battery_thresholds(value, true),
        "--set-power-unlock" => apply_power_mode(value, true),
        "--apply-power-unlock-elevated" => apply_power_mode(value, false),
        "--set-noise-mode" => apply_noise_mode(value, true),
        "--set-fan-level" => apply_fan_level(value, true),
        "--set-performance-tuning" => apply_performance_tuning(value, true),
        "--set-cpu-power-limits" => apply_cpu_power_limits(value, true),
        "--set-gpu-overclock" => apply_gpu_overclock(value, true),
        "--set-keyboard-backlight" => apply_backlight(value, true),
        "--set-keyboard-backlight-timeout" => apply_backlight_timeout(value, true),
        "--set-fn-lock" => apply_fn_lock(value, true),
        "--set-lid-open-power-on" => apply_lid_open_power_on(value, false),
        "--set-audio-profile" => apply_audio_profile(value),
        "--set-microphone-scene" => apply_microphone_scene(value),
        "--set-camera-off" => apply_camera_off(value),
        "--set-touchscreen-off" => apply_touchscreen_off(value),
        "--set-honor-services" => apply_honor_services(value),
        "--set-honor-security-sdk" => apply_honor_security_sdk(value),
        "--read-charger-watts" => apply_read_charger_watts(),
        "--read-sensors" => apply_read_sensors(value, false),
        _ => Err(ApplyError::Unparsed),
    }
}

fn apply_battery_mode(value: &str, persist: bool) -> Result<(), ApplyError> {
    let mode = BatteryProtectionMode::parse(value).ok_or(ApplyError::Unparsed)?;
    let (start, end) = mode.thresholds();
    let mut wmi = session();
    if mode == BatteryProtectionMode::Disabled {
        sensors::write_battery_thresholds(&mut wmi, 0, 0).map_err(wmi_failed)?;
        thread::sleep(Duration::from_millis(1000));
        if let Err(first) = sensors::write_battery_thresholds(&mut wmi, start, end) {
            log::error(&format!(
                "Turning the charge limit off failed between the two writes: {first}"
            ));
            sensors::write_battery_thresholds(&mut wmi, start, end).map_err(wmi_failed)?;
        }
    } else {
        sensors::write_battery_thresholds(&mut wmi, start, end).map_err(wmi_failed)?;
    }
    store::patch_snapshot(|snapshot| {
        snapshot.charge_start = Some(i32::from(start));
        snapshot.charge_end = Some(i32::from(end));
    });
    if persist {
        store::delete_value(keys::ONE_TIME_FULL_CHARGE_RESTORE);
        store::delete_value(keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP);
        store::write_enum(keys::BATTERY_PROTECTION, mode);
        store::write_enum(keys::PREFERRED_BATTERY_PROTECTION, mode);
    }
    Ok(())
}

fn apply_battery_thresholds(value: &str, persist: bool) -> Result<(), ApplyError> {
    let (start, end) = battery::parse_battery_thresholds(value).ok_or(ApplyError::Unparsed)?;
    let mut wmi = session();
    sensors::write_battery_thresholds(&mut wmi, start, end).map_err(wmi_failed)?;
    store::patch_snapshot(|snapshot| {
        snapshot.charge_start = Some(i32::from(start));
        snapshot.charge_end = Some(i32::from(end));
    });
    if persist {
        store::delete_value(keys::ONE_TIME_FULL_CHARGE_RESTORE);
        store::delete_value(keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP);
        let matched = BatteryProtectionMode::from_thresholds(start, end);
        store::write_optional_enum(keys::BATTERY_PROTECTION, matched);
        store::write_optional_enum(keys::PREFERRED_BATTERY_PROTECTION, matched);
    }
    Ok(())
}

fn apply_power_mode(value: &str, persist: bool) -> Result<(), ApplyError> {
    let mode = PerformanceMode::try_parse(value).ok_or(ApplyError::Unparsed)?;
    let mut wmi = session();
    sensors::write_performance_mode(&mut wmi, mode).map_err(wmi_failed)?;
    store::patch_snapshot(|snapshot| {
        snapshot.performance_mode = Some(i32::from(mode.as_byte()));
    });
    if persist {
        let core_mode =
            honor_core::performance::PerformanceMode::parse(value).ok_or(ApplyError::Unparsed)?;
        let (performance, hunter) = core_mode.flags();
        store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, performance);
        store::write_bool(keys::HUNTER_MODE_ACTIVE, hunter);
        store::write_optional_bool(
            keys::PREFERRED_PERFORMANCE_MODE,
            Some(core_mode == honor_core::performance::PerformanceMode::Performance),
        );
    }
    Ok(())
}

fn apply_noise_mode(value: &str, persist: bool) -> Result<(), ApplyError> {
    let mode = sensors::FanNoiseMode::try_parse(value).ok_or(ApplyError::Unparsed)?;
    let mut wmi = session();
    sensors::write_fan_noise_mode(&mut wmi, mode).map_err(wmi_failed)?;
    if persist {
        let raw = match mode {
            sensors::FanNoiseMode::Quiet => 1,
            sensors::FanNoiseMode::Standard => 2,
            sensors::FanNoiseMode::Noisy => 3,
        };
        store::write_i32(keys::FAN_NOISE_MODE, raw);
    }
    Ok(())
}

fn apply_fan_level(value: &str, persist: bool) -> Result<(), ApplyError> {
    let requested: i32 = value.trim().parse().map_err(|_| ApplyError::Unparsed)?;
    let sdk = HnSdk::load_candidates()
        .ok_or_else(|| ApplyError::failed("HONOR HNSDK is not available."))?;
    if !sdk.is_fan_level_supported() {
        let caps = sdk.capabilities();
        if caps.fan_level_enable
            && (caps.hunter_mode_able || caps.high_performance_mode_able)
        {
            return Err(ApplyError::failed(
                "Fan levels are only available in HUNTER mode.",
            ));
        }
        return Err(ApplyError::failed("Fan level control is not supported."));
    }
    let max = sdk.fan_level_max().max(0);
    let normalized = requested.clamp(0, max);
    if normalized != requested {
        return Err(ApplyError::Unparsed);
    }
    let (ok, status) = sdk.adjust_fan_level(normalized);
    if !ok || status != 0 {
        return Err(ApplyError::failed("Could not apply the fan level."));
    }
    if persist {
        store::write_i32(keys::FAN_LEVEL, normalized);
    }
    Ok(())
}

fn tuning_candidate_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(app_data) = std::env::var_os("APPDATA") {
        paths.push(
            PathBuf::from(app_data)
                .join("GameHelper")
                .join("HunterCampCustomMode.xml"),
        );
    }
    if let Some(sdk) = HnSdk::load_candidates() {
        if let Some(directory) = sdk.resolved_path().parent() {
            paths.push(directory.join("Xml").join("HunterCampCustomMode.xml"));
        }
    }
    for program_files in shell::program_files_dirs() {
        for vendor in ["Honor", "HONOR"] {
            let candidate = program_files
                .join(vendor)
                .join("HunterCamp")
                .join("Xml")
                .join("HunterCampCustomMode.xml");
            if !paths.contains(&candidate) {
                paths.push(candidate);
            }
        }
    }
    paths
}

fn load_tuning_profile() -> Option<(PerformanceTuningProfile, HnSdk)> {
    let sdk = HnSdk::load_candidates()?;
    let gpu_name = gpu::probe_gpu_name();
    for path in tuning_candidate_paths() {
        let Ok(xml) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(profile) = PerformanceTuningProfile::try_parse(&xml, gpu_name.as_deref()) {
            return Some((profile, sdk));
        }
    }
    None
}

fn apply_performance_tuning(value: &str, persist: bool) -> Result<(), ApplyError> {
    let (profile, sdk) = load_tuning_profile()
        .ok_or_else(|| ApplyError::failed("Could not read the HunterCamp custom mode profile."))?;
    let values = profile.try_parse_values(value).ok_or(ApplyError::Unparsed)?;
    if !sdk.is_basic_tuning_supported() {
        return Err(ApplyError::failed("Custom performance tuning is not supported."));
    }
    let (ok, status) = sdk.set_basic_optimize_items(values);
    if !ok || status != 0 {
        return Err(ApplyError::failed("Could not apply the performance tuning values."));
    }
    if persist {
        store::write_string(
            keys::PERFORMANCE_TUNING_VALUES,
            &PerformanceTuningProfile::serialize(&values),
        );
    }
    Ok(())
}

fn apply_cpu_power_limits(value: &str, persist: bool) -> Result<(), ApplyError> {
    let (profile, sdk) = load_tuning_profile()
        .ok_or_else(|| ApplyError::failed("Could not read the HunterCamp custom mode profile."))?;
    if !sdk.is_cpu_power_limit_supported() {
        return Err(ApplyError::failed("CPU power limits are not supported."));
    }
    let limits = profile.try_parse_cpu_limits(value).ok_or(ApplyError::Unparsed)?;
    let serialized = PerformanceTuningProfile::serialize_cpu_limits(limits);
    let (pl1, pl2, tau, tcc) =
        gpu::parse_cpu_power_values(&serialized).ok_or(ApplyError::Unparsed)?;
    gpu::apply_cpu_power_limits_via_helper(pl1, pl2, tau, tcc).map_err(ApplyError::failed)?;
    if persist {
        store::write_string(keys::CPU_POWER_TUNING_VALUES, &serialized);
    }
    Ok(())
}

fn gpu_overclock_profile_enabled() -> Option<bool> {
    for path in tuning_candidate_paths() {
        let Ok(xml) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(enabled) = PerformanceTuningProfile::try_read_gpu_overclock_enabled(&xml) {
            return Some(enabled);
        }
    }
    None
}

fn apply_gpu_overclock(value: &str, persist: bool) -> Result<(), ApplyError> {
    let offsets = parse_gpu_overclock_offsets(value).ok_or(ApplyError::Unparsed)?;
    let sdk = HnSdk::load_candidates()
        .ok_or_else(|| ApplyError::failed("HONOR HNSDK is not available."))?;
    if !sdk.is_gpu_overclock_supported() {
        return Err(ApplyError::failed("GPU overclocking is not supported."));
    }
    if gpu_overclock_profile_enabled() != Some(true) {
        return Err(ApplyError::failed(
            "GPU overclocking is not enabled in the HunterCamp profile.",
        ));
    }
    let (ok, status) = sdk.set_gpu_overclock(offsets.core_mhz, offsets.memory_mhz);
    if !ok || status != 0 {
        return Err(ApplyError::failed("Could not apply the GPU overclock."));
    }
    if persist {
        store::write_i32(keys::GPU_OVERCLOCK_CORE, offsets.core_mhz);
        store::write_i32(keys::GPU_OVERCLOCK_MEMORY, offsets.memory_mhz);
    }
    Ok(())
}

fn parse_platform_level(value: &str) -> Option<(KeyboardBacklightLevel, CoreBacklight)> {
    let level = KeyboardBacklightLevel::try_parse(value)?;
    let core = match level {
        KeyboardBacklightLevel::Off => CoreBacklight::Off,
        KeyboardBacklightLevel::Low => CoreBacklight::Low,
        KeyboardBacklightLevel::High => CoreBacklight::High,
    };
    Some((level, core))
}

fn apply_backlight(value: &str, persist: bool) -> Result<(), ApplyError> {
    let (level, core) = parse_platform_level(value).ok_or(ApplyError::Unparsed)?;
    let mut wmi = session();
    sensors::write_backlight_level(&mut wmi, level).map_err(wmi_failed)?;
    store::patch_snapshot(|snapshot| {
        snapshot.keyboard_backlight_mode = Some(core.raw_mode());
    });
    if persist {
        store::write_enum(keys::KEYBOARD_BACKLIGHT, core);
        store::write_enum(keys::PREFERRED_KEYBOARD_BACKLIGHT, core);
    }
    Ok(())
}

fn apply_backlight_timeout(value: &str, persist: bool) -> Result<(), ApplyError> {
    let seconds: u16 = value.trim().parse().map_err(|_| ApplyError::Unparsed)?;
    let clamped = CoreBacklight::clamp_timeout(seconds);
    let mut wmi = session();
    sensors::write_backlight_timeout(&mut wmi, clamped).map_err(wmi_failed)?;
    store::patch_snapshot(|snapshot| {
        snapshot.keyboard_backlight_timeout = Some(i32::from(clamped));
    });
    if persist {
        store::write_i32(keys::KEYBOARD_BACKLIGHT_TIMEOUT, i32::from(clamped));
    }
    Ok(())
}

fn apply_backlight_state(value: &str, persist: bool) -> Result<(), ApplyError> {
    let (level_text, seconds_text) = value.split_once(',').ok_or(ApplyError::Unparsed)?;
    let (level, core) = parse_platform_level(level_text).ok_or(ApplyError::Unparsed)?;
    let seconds: u16 = seconds_text.trim().parse().map_err(|_| ApplyError::Unparsed)?;
    let clamped = CoreBacklight::clamp_timeout(seconds);
    let mut wmi = session();
    sensors::write_backlight_state(&mut wmi, level, clamped).map_err(wmi_failed)?;
    store::patch_snapshot(|snapshot| {
        snapshot.keyboard_backlight_mode = Some(core.raw_mode());
        snapshot.keyboard_backlight_timeout = Some(i32::from(clamped));
    });
    if persist {
        store::write_enum(keys::KEYBOARD_BACKLIGHT, core);
        store::write_i32(keys::KEYBOARD_BACKLIGHT_TIMEOUT, i32::from(clamped));
    }
    Ok(())
}

fn apply_fn_lock(value: &str, persist: bool) -> Result<(), ApplyError> {
    let mode = FnLockMode::try_parse(value).ok_or(ApplyError::Unparsed)?;
    let mut wmi = session();
    sensors::write_fn_lock(&mut wmi, mode).map_err(wmi_failed)?;
    let core = match mode {
        FnLockMode::Multimedia => CoreFnLock::Multimedia,
        FnLockMode::FunctionKeys => CoreFnLock::FunctionKeys,
    };
    store::patch_snapshot(|snapshot| {
        snapshot.fn_lock_mode = Some(i32::from(core.raw() as u8));
    });
    if persist {
        store::write_enum(keys::FN_LOCK, core);
        store::write_enum(keys::PREFERRED_FN_LOCK, core);
    }
    Ok(())
}

fn apply_lid_open_power_on(value: &str, _persist: bool) -> Result<(), ApplyError> {
    let enabled = parse_bool(value).ok_or(ApplyError::Unparsed)?;
    let mut wmi = session();
    sensors::write_lid_open_power_on(&mut wmi, enabled).map_err(wmi_failed)?;
    store::patch_snapshot(|snapshot| {
        snapshot.lid_open_power_on = Some(i32::from(enabled));
    });
    Ok(())
}

fn apply_resume_state(value: &str, _persist: bool) -> Result<(), ApplyError> {
    // Format: level,timeout,batteryMode[,fnLock], each "none" when not restored.
    let parts: Vec<&str> = value.split(',').collect();
    if !(parts.len() == 3 || parts.len() == 4) {
        return Err(ApplyError::Unparsed);
    }
    let seconds: u16 = parts[1].trim().parse().map_err(|_| ApplyError::Unparsed)?;
    let level = if parts[0].eq_ignore_ascii_case("none") {
        None
    } else {
        Some(parse_platform_level(parts[0]).ok_or(ApplyError::Unparsed)?)
    };
    let battery_mode = if parts[2].eq_ignore_ascii_case("none") {
        None
    } else {
        Some(BatteryProtectionMode::parse(parts[2]).ok_or(ApplyError::Unparsed)?)
    };
    let fn_lock = if parts.len() == 4 && !parts[3].eq_ignore_ascii_case("none") {
        Some(FnLockMode::try_parse(parts[3]).ok_or(ApplyError::Unparsed)?)
    } else {
        None
    };
    if level.is_none() && battery_mode.is_none() && fn_lock.is_none() {
        return Err(ApplyError::Unparsed);
    }

    if let Some((level, core)) = level {
        let mut wmi = session();
        let clamped = CoreBacklight::clamp_timeout(seconds);
        sensors::write_backlight_state(&mut wmi, level, clamped).map_err(wmi_failed)?;
        store::patch_snapshot(|snapshot| {
            snapshot.keyboard_backlight_mode = Some(core.raw_mode());
            snapshot.keyboard_backlight_timeout = Some(i32::from(clamped));
        });
    }
    if let Some(mode) = battery_mode {
        let (start, end) = mode.thresholds();
        let mut wmi = session();
        let current = sensors::read_battery_thresholds(&mut wmi).map_err(wmi_failed)?;
        if current != (Some(i32::from(start)), Some(i32::from(end))) {
            apply_battery_mode(mode.as_str(), false)?;
        }
    }
    if let Some(mode) = fn_lock {
        let wanted = if mode == FnLockMode::FunctionKeys {
            CoreFnLock::FunctionKeys
        } else {
            CoreFnLock::Multimedia
        };
        let mut wmi = session();
        let current = sensors::read_fn_lock_mode(&mut wmi).map_err(wmi_failed)?;
        if current != Some(mode) {
            sensors::write_fn_lock(&mut wmi, mode).map_err(wmi_failed)?;
            store::patch_snapshot(|snapshot| {
                snapshot.fn_lock_mode = Some(i32::from(wanted.raw() as u8));
            });
        }
    }
    Ok(())
}

fn apply_audio_profile(value: &str) -> Result<(), ApplyError> {
    let profile = honor_core::settings::AudioProfile::parse(value).ok_or(ApplyError::Unparsed)?;
    honor_audio::speakers::write(profile).map_err(|error| ApplyError::failed(error.to_string()))
}

fn apply_microphone_scene(value: &str) -> Result<(), ApplyError> {
    let scene =
        honor_core::settings::MicrophoneScene::parse(value).ok_or(ApplyError::Unparsed)?;
    if honor_audio::microphone::write(scene) {
        Ok(())
    } else {
        Err(ApplyError::failed(
            "The driver did not accept the microphone pickup mode.",
        ))
    }
}

fn apply_honor_services(value: &str) -> Result<(), ApplyError> {
    let enabled = parse_bool(value).ok_or(ApplyError::Unparsed)?;
    if crate::services::set_enabled(enabled) {
        Ok(())
    } else {
        Err(ApplyError::failed(if enabled {
            "Not all HONOR services could be re-enabled."
        } else {
            "Not all HONOR services or processes could be stopped."
        }))
    }
}

fn apply_honor_security_sdk(value: &str) -> Result<(), ApplyError> {
    let enabled = parse_bool(value).ok_or(ApplyError::Unparsed)?;
    if crate::services::set_security_sdk_enabled(enabled) {
        Ok(())
    } else {
        Err(ApplyError::failed(if enabled {
            "Could not re-enable QiAnXin protection."
        } else {
            "Could not disable QiAnXin protection."
        }))
    }
}

fn apply_write_battery_report(value: &str) -> Result<(), ApplyError> {
    let canonical = shell::local_data_dir().join("battery-report.html");
    if !value.trim().is_empty() {
        let candidate = std::path::PathBuf::from(value);
        let direct = candidate
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(
                canonical
                    .to_string_lossy()
                    .replace('/', "\\")
                    .trim_end_matches('\\'),
            );
        let canonical_match = candidate
            .canonicalize()
            .ok()
            .zip(canonical.canonicalize().ok())
            .map(|(left, right)| left == right)
            .unwrap_or(false);
        if !direct && !canonical_match {
            return Err(ApplyError::Unparsed);
        }
    }
    let status = std::process::Command::new("powercfg")
        .arg("/batteryreport")
        .arg("/duration")
        .arg("14")
        .arg("/output")
        .arg(&canonical)
        .status();
    match status {
        Ok(status) if status.success() && canonical.is_file() => Ok(()),
        Ok(status) => Err(ApplyError::failed(format!(
            "powercfg /batteryreport exited with {status}"
        ))),
        Err(error) => Err(ApplyError::failed(format!(
            "Could not start powercfg: {error}"
        ))),
    }
}

fn apply_touchscreen_off(value: &str) -> Result<(), ApplyError> {
    let off = parse_bool(value).ok_or(ApplyError::Unparsed)?;
    honor_devices::input::TouchscreenController::set_off(off)
        .map_err(|error| ApplyError::failed(error.to_string()))
}

fn apply_camera_off(value: &str) -> Result<(), ApplyError> {
    let off = parse_bool(value).ok_or(ApplyError::Unparsed)?;
    crate::events::camera_mute_set_off_privileged(off).map_err(ApplyError::Failed)
}

fn apply_grant_camera_access() -> Result<(), ApplyError> {
    if crate::uninstall::grant_camera_access() {
        Ok(())
    } else {
        Err(ApplyError::failed("Could not grant camera switch access."))
    }
}

fn apply_grant_brightness_access() -> Result<(), ApplyError> {
    if crate::uninstall::grant_acpi_access() {
        Ok(())
    } else {
        Err(ApplyError::failed("Could not grant Honor ACPI access."))
    }
}

fn apply_read_charger_watts() -> Result<(), ApplyError> {
    let mut wmi = session();
    match sensors::read_charger_watts_session(&mut wmi) {
        Some(watts) => {
            if !store::write_u32(keys::LAST_CHARGER_WATTS, watts as u32) {
                log::error("Could not store the charger wattage");
            }
        }
        None => {
            store::delete_value(keys::LAST_CHARGER_WATTS);
        }
    }
    Ok(())
}

fn apply_read_sensors(value: &str, _persist: bool) -> Result<(), ApplyError> {
    if value.is_empty() {
        return Err(ApplyError::Unparsed);
    }
    let mut wmi = session();
    let snapshot = sensors::read_sensor_snapshot(&mut wmi);
    let core = honor_core::snapshot::HardwareSensorSnapshot {
        sampled_at_ticks: snapshot.sampled_at_ticks,
        fan1_rpm: snapshot.fan1_rpm,
        fan2_rpm: snapshot.fan2_rpm,
        cpu_temperature: snapshot.cpu_temperature,
        battery_temperature: snapshot.battery_temperature,
        keyboard_backlight_mode: snapshot.keyboard_backlight_mode,
        charge_start: snapshot.charge_start,
        charge_end: snapshot.charge_end,
        fan1_target_rpm: snapshot.fan1_target_rpm,
        fan2_target_rpm: snapshot.fan2_target_rpm,
        performance_mode: snapshot.performance_mode,
        fn_lock_mode: snapshot.fn_lock_mode,
        lid_open_power_on: snapshot.lid_open_power_on,
        charger_watts: snapshot.charger_watts,
        keyboard_backlight_timeout: snapshot.keyboard_backlight_timeout,
    };
    if !store::write_snapshot(value, &core) {
        return Err(ApplyError::failed("Could not store the sensor snapshot."));
    }
    Ok(())
}

/// Saves the pending graphics mode after a successful device switch.
pub fn remember_gpu_mode_pending(mode: GpuMode) {
    store::write_i32(keys::GPU_MODE_PENDING, i32::from(mode.as_u8()));
}

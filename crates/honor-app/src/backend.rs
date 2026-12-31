//! Tauri backend: JSON state assembly and command execution.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use honor_core::battery::{self, BatteryProtectionMode};
use honor_core::performance::{
    self, GpuMode as CoreGpuMode, PerformanceMode, WindowsPowerMode,
};
use honor_core::settings::{
    keys, AppLanguage, AppThemeMode, ControlPanelPlacement, EyeCareColorMode, EyeCareColorSpace,
    EyeCareTemperature, FnLockMode as CoreFnLock, KeyboardBacklightLevel as CoreBacklight,
    MicrophoneScene, AudioProfile,
};
use honor_core::snapshot::HardwareSensorSnapshot;
use honor_core::tiles;
use honor_core::tuning::PerformanceTuningProfile;
use honor_devices::color::{self, ColorError};
use honor_devices::eyecare::{self, BrightnessRhythm, EyeCareToneController, RhythmTickOutcome};
use honor_platform::gpu::{self, GpuMode};
use honor_platform::privileged::{self, CommandOutcome, Elevation, PrivilegedTaskState};
use honor_platform::shell;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::hardware;
use crate::log;
use crate::prefs;
use crate::store;
use crate::system;

pub struct Backend {
    session_revision: AtomicU32,
}

impl Backend {
    pub fn new() -> Self {
        Self {
            session_revision: AtomicU32::new(1),
        }
    }

    fn next_revision(&self) -> u32 {
        let stored = store::bump_revision();
        let local = self.session_revision.fetch_add(1, Ordering::SeqCst) + 1;
        stored.max(local)
    }

    pub fn current_revision(&self) -> u32 {
        store::revision().max(self.session_revision.load(Ordering::SeqCst))
    }
}

static CAPABILITY_SNAPSHOT: OnceLock<Mutex<Option<CapabilitySnapshot>>> = OnceLock::new();
const CAPABILITY_FILE: &str = "capability-snapshot.json";
const CAPABILITY_SNAPSHOT_VERSION: u32 = 1;
const CAPABILITY_TRANSIENT_RETRY_SECONDS: u64 = 30;

pub fn capabilities_json() -> Value {
    let hnsdk = hnsdk_probe();
    let bios = bios_probe();
    let bios_available = bios.interface != Some(false);
    let performance_modes = current_performance_modes();
    let charge_limit = bios.battery_thresholds.unwrap_or(bios_available);
    let battery_power = crate::system::read_power_status();
    let battery_present = battery_power.battery_percent.is_some();
    let backlight = bios.backlight_mode.unwrap_or(bios_available);
    let backlight_timeout = bios.backlight_timeout.unwrap_or(backlight);
    let fn_lock = bios.fn_lock.unwrap_or(bios_available);
    let lid_open_power_on = bios.lid_open_power_on.unwrap_or(bios_available);
    let gpu_mode = gpu::is_gpu_mode_supported();
    let wmi_events = crate::events::wmi_events_available();
    let display_caps = display_capabilities();
    let color_modes = display_caps.color_modes;
    let screen_modes = display_caps.screen_modes;
    let eye_care = display_caps.eye_care;
    let natural_light = display_caps.natural_light;
    let speaker = honor_audio::speakers::is_available();
    let microphone = honor_audio::microphone::is_available();
    let call_noise = !matches!(
        honor_audio::call_noise::active_backend(),
        honor_audio::CallNoiseReductionBackendKind::None
    );
    let (touchpad, force_pad, gestures) = crate::devices::touchpad_capabilities();
    let (honor_services, qianxin) = crate::services::capabilities();
    let fan_level = hnsdk.fan_level
        || (hnsdk.available
            && hnsdk.fan_level_enable
            && (hnsdk.hunter_mode || hnsdk.high_performance_mode));
    let fan_level_max = if fan_level {
        if hnsdk.fan_level_max > 0 {
            hnsdk.fan_level_max
        } else {
            let hint = read_fan_level_hint();
            if hint > 0 { hint } else { FALLBACK_FAN_LEVEL_MAX }
        }
    } else {
        0
    };
    // HONOR's newer Hunter firmware rejects the legacy 0x0C07 noise command;
    // only offer it on platforms the SDK does not identify as Hunter/custom.
    let hunter_platform = hnsdk.available
        && (hnsdk.hunter_mode
            || hnsdk.basic_tuning
            || honor_platform::gpu::supports_basic_tuning(hnsdk.support_mode));
    let fan_noise = !fan_level && !hunter_platform;
    let tuning_profile_present = tuning_profile().is_some();
    let gpu_overclock_enabled =
        hnsdk.gpu_overclock && gpu_overclock_xml_enabled().unwrap_or(false);
    json!({
        "chargeLimit": charge_limit && battery_present,
        "oneTimeCharge": charge_limit && battery_present,
        "batteryReport": battery_present,
        "lidOpenPowerOn": lid_open_power_on,
        "performanceModes": !performance_modes.is_empty(),
        "performanceModeList": performance_modes,
        "gpuMode": gpu_mode,
        "fanNoise": fan_noise,
        "fanLevel": fan_level,
        "fanLevelMax": fan_level_max,
        "cpuLimits": hnsdk.cpu_limits && tuning_profile_present,
        "gpuOverclock": gpu_overclock_enabled,
        "windowsPowerMode": true,
        "powerAlerts": battery_present,
        "backlight": backlight,
        "backlightTimeout": backlight_timeout,
        "backlightSchedule": backlight,
        "fnLock": fn_lock,
        "hotkeys": wmi_events,
        "winKeyLock": true,
        "touchpad": touchpad,
        "forcePad": force_pad,
        "gestureBrightness": touchpad && gestures[0],
        "gestureVolume": touchpad && gestures[1],
        "gestureControlCenter": touchpad && gestures[2],
        "gestureWindowCorners": touchpad && gestures[3],
        "touchscreen": crate::devices::touchscreen_supported(),
        "refreshRate": display_caps.refresh_rate,
        "refreshRateAuto": display_caps.refresh_rate_auto,
        "keepAwake": true,
        "externalBrightness": display_caps.external_brightness,
        "colorModes": color_modes,
        "eyeCare": eye_care,
        "naturalLight": natural_light,
        "eyeCareSchedule": eye_care,
        "screenModes": screen_modes,
        "speaker": speaker,
        "microphone": microphone,
        "callNoise": call_noise,
        "honorServices": honor_services,
        "qianxin": qianxin,
        "hardwareHotkeys": wmi_events,
        "drivers": true,
    })
}

#[derive(Debug, Clone, Copy)]
struct DisplayCapabilities {
    refresh_rate: bool,
    refresh_rate_auto: bool,
    external_brightness: bool,
    color_modes: bool,
    screen_modes: bool,
    eye_care: bool,
    natural_light: bool,
}

fn display_capabilities() -> DisplayCapabilities {
    static CACHE: OnceLock<Mutex<Option<(DisplayCapabilities, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((value, at)) = *guard {
            if at.elapsed() < Duration::from_secs(10) {
                return value;
            }
        }
    }
    let rates = honor_devices::display::query_internal_mode()
        .map(|mode| {
            honor_devices::display::normalize_refresh_rates(
                &honor_devices::display::available_refresh_rates(&mode),
            )
        })
        .unwrap_or_default();
    let external_brightness = honor_devices::display::probe_external_monitors()
        .iter()
        .any(|monitor| monitor.supports_brightness);
    let color_pipeline = color::is_color_pipeline_supported();
    let value = DisplayCapabilities {
        refresh_rate: !rates.is_empty(),
        refresh_rate_auto: rates.len() > 1,
        external_brightness,
        color_modes: color_pipeline && color::is_color_space_available(),
        screen_modes: color::is_screen_mode_supported(),
        eye_care: eyecare::is_eye_care_supported(),
        natural_light: eyecare::is_natural_light_supported(),
    };
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((value, Instant::now()));
    }
    value
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HnProbe {
    available: bool,
    fan_level: bool,
    fan_level_enable: bool,
    fan_level_max: u32,
    system_fan: bool,
    high_performance_mode: bool,
    hunter_mode: bool,
    mode_flags_available: bool,
    basic_tuning: bool,
    cpu_limits: bool,
    gpu_overclock: bool,
    support_mode: i32,
    gpu_name: Option<String>,
    resolved_path: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum PerformanceWriteEvidence {
    #[default]
    None,
    Confirmed,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BiosSnapshotRecord {
    probe: honor_platform::sensors::BiosProbe,
    checked_at: u64,
    last_attempt_at: u64,
    complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HnsdkSnapshotRecord {
    probe: HnProbe,
    checked_at: u64,
    last_attempt_at: u64,
    complete: bool,
}

/// Unified read/write capability snapshot, separate from the legacy
/// `SensorSnapshot`. It is keyed by the machine/BIOS fingerprint so a model
/// or BIOS change invalidates stale capability evidence, and transient probe
/// failures stay retryable instead of hiding features permanently.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapabilitySnapshot {
    version: u32,
    fingerprint: String,
    updated_at: u64,
    #[serde(default)]
    bios: Option<BiosSnapshotRecord>,
    #[serde(default)]
    hnsdk: Option<HnsdkSnapshotRecord>,
    #[serde(default)]
    performance_write: PerformanceWriteEvidence,
    #[serde(default)]
    last_error: Option<String>,
}

impl CapabilitySnapshot {
    fn new(fingerprint: String, now: u64) -> Self {
        Self {
            version: CAPABILITY_SNAPSHOT_VERSION,
            fingerprint,
            updated_at: now,
            bios: None,
            hnsdk: None,
            performance_write: PerformanceWriteEvidence::None,
            last_error: None,
        }
    }
}

fn capability_snapshot_path() -> std::path::PathBuf {
    log::data_dir().join(CAPABILITY_FILE)
}

fn normalize_identity_part(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("To be filled by O.E.M.")
        || trimmed.eq_ignore_ascii_case("Default string")
        || trimmed.eq_ignore_ascii_case("Unknown")
    {
        return "UNKNOWN".to_string();
    }
    trimmed
        .replace('|', "_")
        .replace('~', "_")
        .replace(['\r', '\n'], " ")
        .to_ascii_uppercase()
}

/// Model/BIOS identity used to invalidate cached capability evidence.
fn current_hardware_fingerprint() -> String {
    static FINGERPRINT: OnceLock<String> = OnceLock::new();
    FINGERPRINT
        .get_or_init(|| {
            let info = crate::drivers::read_machine_info();
            [
                normalize_identity_part(&info.model),
                normalize_identity_part(&info.bios_version),
                normalize_identity_part(&info.device_type_ex),
                normalize_identity_part(&info.c_version),
            ]
            .join("~")
        })
        .clone()
}

fn load_capability_snapshot_file(fingerprint: &str) -> Option<CapabilitySnapshot> {
    let text = std::fs::read_to_string(capability_snapshot_path()).ok()?;
    let snapshot: CapabilitySnapshot = serde_json::from_str(&text).ok()?;
    if snapshot.version != CAPABILITY_SNAPSHOT_VERSION
        || snapshot.fingerprint != fingerprint
        || snapshot.fingerprint.is_empty()
    {
        return None;
    }
    Some(snapshot)
}

fn ensure_capability_snapshot<'a>(
    slot: &'a mut Option<CapabilitySnapshot>,
) -> &'a mut CapabilitySnapshot {
    let fingerprint = current_hardware_fingerprint();
    let now = unix_now_seconds();
    let needs_load = slot.is_none();
    if needs_load {
        *slot = load_capability_snapshot_file(&fingerprint);
    } else if slot
        .as_ref()
        .map(|snapshot| snapshot.fingerprint != fingerprint)
        .unwrap_or(true)
    {
        *slot = None;
    }
    slot.get_or_insert_with(|| CapabilitySnapshot::new(fingerprint, now))
}

fn write_capability_snapshot(snapshot: &CapabilitySnapshot) {
    let _ = std::fs::create_dir_all(log::data_dir());
    if let Ok(text) = serde_json::to_string(snapshot) {
        let _ = std::fs::write(capability_snapshot_path(), text);
    }
}

fn bios_probe_is_complete(probe: &honor_platform::sensors::BiosProbe) -> bool {
    if probe.interface == Some(false) {
        return true;
    }
    probe.interface.is_some()
        && probe.performance_mode.is_some()
        && probe.battery_thresholds.is_some()
        && probe.backlight_mode.is_some()
        && probe.backlight_timeout.is_some()
        && probe.fn_lock.is_some()
        && probe.lid_open_power_on.is_some()
        && probe.fan_read.is_some()
        && probe.temperature_read.is_some()
}

fn bios_snapshot_valid(record: &BiosSnapshotRecord, now: u64) -> bool {
    if record.complete {
        now.saturating_sub(record.checked_at) < BIOS_PROBE_TTL_SECONDS
    } else {
        now.saturating_sub(record.last_attempt_at) < CAPABILITY_TRANSIENT_RETRY_SECONDS
    }
}

fn hnsdk_snapshot_valid(record: &HnsdkSnapshotRecord, now: u64) -> bool {
    if let Some(path) = &record.probe.resolved_path {
        if !std::path::Path::new(path).is_file() {
            return false;
        }
    }
    if record.complete {
        now.saturating_sub(record.checked_at) < HN_PROBE_TTL_SECONDS
    } else {
        now.saturating_sub(record.last_attempt_at) < CAPABILITY_TRANSIENT_RETRY_SECONDS
    }
}

fn performance_write_evidence() -> PerformanceWriteEvidence {
    let cache = CAPABILITY_SNAPSHOT.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return PerformanceWriteEvidence::None;
    };
    ensure_capability_snapshot(&mut guard).performance_write
}

/// Records whether a `0x0F04` performance-mode write was confirmed or
/// explicitly rejected by the firmware, so capability exposure and automatic
/// activation can avoid retrying a rejected path.
pub fn record_performance_mode_write(applied: bool, message: Option<&str>) {
    let cache = CAPABILITY_SNAPSHOT.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return;
    };
    let now = unix_now_seconds();
    let snapshot = ensure_capability_snapshot(&mut guard);
    let next = if applied {
        Some(PerformanceWriteEvidence::Confirmed)
    } else if message.is_some_and(|text| text.contains("BIOS rejected")) {
        Some(PerformanceWriteEvidence::Rejected)
    } else {
        None
    };
    if let Some(evidence) = next {
        snapshot.performance_write = evidence;
        snapshot.updated_at = now;
        write_capability_snapshot(snapshot);
    }
}

pub fn capability_snapshot_fingerprint() -> String {
    current_hardware_fingerprint()
}

pub fn capability_snapshot_summary() -> Vec<String> {
    let now = unix_now_seconds();
    let cache = CAPABILITY_SNAPSHOT.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return Vec::new();
    };
    let snapshot = ensure_capability_snapshot(&mut guard);
    let mut lines = vec![format!("fingerprint={}", snapshot.fingerprint)];
    match &snapshot.bios {
        Some(entry) => {
            let age = now.saturating_sub(entry.checked_at);
            let state = if !entry.complete {
                "transient"
            } else if bios_snapshot_valid(entry, now) {
                "fresh"
            } else {
                "stale"
            };
            lines.push(format!(
                "bios: state={state} complete={} age={age}s interface={:?} performance={:?} raw={:?}",
                entry.complete,
                entry.probe.interface,
                entry.probe.performance_mode,
                entry.probe.performance_mode_raw
            ));
        }
        None => lines.push("bios: not probed".to_string()),
    }
    match &snapshot.hnsdk {
        Some(entry) => {
            let age = now.saturating_sub(entry.checked_at);
            let state = if !entry.complete {
                "transient"
            } else if hnsdk_snapshot_valid(entry, now) {
                "fresh"
            } else {
                "stale"
            };
            lines.push(format!(
                "hnsdk: state={state} complete={} age={age}s available={} path={}",
                entry.complete,
                entry.probe.available,
                entry
                    .probe
                    .resolved_path
                    .as_deref()
                    .unwrap_or("not installed")
            ));
        }
        None => lines.push("hnsdk: not probed".to_string()),
    }
    lines.push(format!(
        "performanceWrite={:?}",
        snapshot.performance_write
    ));
    if let Some(error) = &snapshot.last_error {
        lines.push(format!("lastError={error}"));
    }
    lines
}

fn current_performance_modes() -> Vec<&'static str> {
    let hnsdk = hnsdk_probe();
    let bios = bios_probe();
    let bios_available = bios.interface != Some(false);
    let perf_supported = bios.performance_mode.unwrap_or(bios_available)
        && performance_write_evidence() != PerformanceWriteEvidence::Rejected;
    supported_performance_modes(&hnsdk, &bios, perf_supported)
}

/// Builds the ordered performance-mode list from the BIOS read probe and the
/// installed HNSDK. Smart is always present when the firmware answers 0E04.
fn supported_performance_modes(
    hnsdk: &HnProbe,
    bios: &honor_platform::sensors::BiosProbe,
    perf_supported: bool,
) -> Vec<&'static str> {
    if !perf_supported {
        return Vec::new();
    }
    let mut modes = vec!["Smart"];
    let raw = bios.performance_mode_raw;
    if hnsdk.available && hnsdk.mode_flags_available {
        if hnsdk.high_performance_mode {
            modes.push("Performance");
        }
        if hnsdk.hunter_mode {
            modes.push("Hunter");
        }
        if modes.len() == 1 {
            if raw == Some(3) {
                modes.push("Performance");
                modes.push("Hunter");
            } else if raw == Some(1) {
                modes.push("Performance");
            }
        }
    } else {
        modes.push("Performance");
        if raw == Some(3) {
            modes.push("Hunter");
        }
    }
    modes
}

fn parse_hnsdk_probe(value: &Value) -> Option<HnProbe> {
    if value.get("version").and_then(Value::as_u64).unwrap_or(0) != 3 {
        return None;
    }
    let resolved_path = value
        .get("resolvedPath")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(path) = &resolved_path {
        if let Ok(meta) = std::fs::metadata(path) {
            let size_ok = value
                .get("resolvedSize")
                .and_then(Value::as_u64)
                .map(|size| size == meta.len())
                .unwrap_or(true);
            if !size_ok {
                return None;
            }
        } else {
            return None;
        }
    }
    Some(HnProbe {
        available: value.get("available").and_then(Value::as_bool).unwrap_or(false),
        fan_level: value.get("fanLevel").and_then(Value::as_bool).unwrap_or(false),
        fan_level_enable: value
            .get("fanLevelEnable")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        fan_level_max: value
            .get("fanLevelMax")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u64::from(u32::MAX)) as u32,
        system_fan: value.get("systemFan").and_then(Value::as_bool).unwrap_or(false),
        high_performance_mode: value
            .get("highPerformanceMode")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        hunter_mode: value.get("hunterMode").and_then(Value::as_bool).unwrap_or(false),
        mode_flags_available: value
            .get("modeFlagsAvailable")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        basic_tuning: value.get("basicTuning").and_then(Value::as_bool).unwrap_or(false),
        cpu_limits: value.get("cpuLimits").and_then(Value::as_bool).unwrap_or(false),
        gpu_overclock: value.get("gpuOverclock").and_then(Value::as_bool).unwrap_or(false),
        support_mode: value
            .get("supportMode")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32,
        gpu_name: value.get("gpuName").and_then(Value::as_str).map(str::to_string),
        resolved_path,
    })
}

const HN_PROBE_TTL_SECONDS: u64 = 60;
const BIOS_PROBE_TTL_SECONDS: u64 = 24 * 3600;
// Used only when current performance mode hides the SDK's level count; the
// observed maximum is remembered on disk once the SDK reports it.
const FALLBACK_FAN_LEVEL_MAX: u32 = 4;

fn read_fan_level_hint() -> u32 {
    std::fs::read_to_string(log::data_dir().join("hnsdk-fan-level-max.txt"))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn save_fan_level_hint(max: u32) {
    if max == 0 {
        return;
    }
    let path = log::data_dir().join("hnsdk-fan-level-max.txt");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, max.to_string());
}

fn unix_now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hnsdk_probe() -> HnProbe {
    let now = unix_now_seconds();
    let cache = CAPABILITY_SNAPSHOT.get_or_init(|| Mutex::new(None));
    let previous = {
        let Ok(mut guard) = cache.lock() else {
            return HnProbe::default();
        };
        let snapshot = ensure_capability_snapshot(&mut guard);
        if let Some(entry) = snapshot.hnsdk.as_ref() {
            if hnsdk_snapshot_valid(entry, now) {
                save_fan_level_hint(entry.probe.fan_level_max);
                return entry.probe.clone();
            }
        }
        snapshot.hnsdk.as_ref().map(|entry| entry.probe.clone())
    };
    let candidates_present = gpu::hnsdk_candidate_paths_default()
        .iter()
        .any(|path| path.is_file());
    let result = probe_hnsdk_process();
    save_fan_level_hint(
        result
            .as_ref()
            .map(|probe| probe.fan_level_max)
            .unwrap_or(0),
    );
    if let Ok(mut guard) = cache.lock() {
        let snapshot = ensure_capability_snapshot(&mut guard);
        match &result {
            Ok(probe) => {
                let complete = if candidates_present {
                    probe.available
                        && probe
                            .resolved_path
                            .as_deref()
                            .is_some_and(|path| std::path::Path::new(path).is_file())
                } else {
                    !probe.available
                };
                snapshot.hnsdk = Some(HnsdkSnapshotRecord {
                    probe: probe.clone(),
                    checked_at: now,
                    last_attempt_at: now,
                    complete,
                });
                snapshot.last_error = None;
            }
            Err(error) => {
                log::error(&format!("HNSDK capability probe failed: {error}"));
                snapshot.hnsdk = Some(HnsdkSnapshotRecord {
                    probe: previous.clone().unwrap_or_default(),
                    checked_at: 0,
                    last_attempt_at: now,
                    complete: false,
                });
                snapshot.last_error = Some(error.clone());
            }
        }
        snapshot.updated_at = now;
        write_capability_snapshot(snapshot);
        return snapshot
            .hnsdk
            .as_ref()
            .map(|entry| entry.probe.clone())
            .unwrap_or_default();
    }
    result.unwrap_or_else(|_| previous.unwrap_or_default())
}

fn probe_hnsdk_process() -> Result<HnProbe, String> {
    if !gpu::hnsdk_candidate_paths_default()
        .iter()
        .any(|path| path.is_file())
    {
        return Ok(HnProbe::default());
    }
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot locate current executable: {error}"))?;
    let output = std::process::Command::new(exe)
        .arg("--probe-hnsdk")
        .output()
        .map_err(|error| format!("cannot start --probe-hnsdk: {error}"))?;
    if !output.status.success() {
        return Err(format!("--probe-hnsdk exited with {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let value = serde_json::from_str::<Value>(text.trim())
        .map_err(|error| format!("invalid --probe-hnsdk output: {error}"))?;
    Ok(parse_hnsdk_probe_unchecked(&value))
}

fn parse_hnsdk_probe_unchecked(value: &Value) -> HnProbe {
    let mut wrapped = value.clone();
    if wrapped.get("version").and_then(Value::as_u64).is_none() {
        wrapped["version"] = json!(3);
    }
    parse_hnsdk_probe(&wrapped).unwrap_or_else(|| HnProbe {
        available: value.get("available").and_then(Value::as_bool).unwrap_or(false),
        gpu_name: value.get("gpuName").and_then(Value::as_str).map(str::to_string),
        ..HnProbe::default()
    })
}

/// Forgets cached HNSDK capabilities after hardware mode changes so the next
/// state refresh re-queries the SDK while keeping the BIOS part of the snapshot.
pub fn invalidate_hnsdk_probe() {
    let now = unix_now_seconds();
    if let Some(cache) = CAPABILITY_SNAPSHOT.get() {
        if let Ok(mut guard) = cache.lock() {
            let snapshot = ensure_capability_snapshot(&mut guard);
            snapshot.hnsdk = None;
            snapshot.updated_at = now;
            write_capability_snapshot(snapshot);
        }
    }
    let _ = std::fs::remove_file(log::data_dir().join("hnsdk-probe.json"));
}

fn bios_probe() -> honor_platform::sensors::BiosProbe {
    let now = unix_now_seconds();
    let cache = CAPABILITY_SNAPSHOT.get_or_init(|| Mutex::new(None));
    let previous = {
        let Ok(mut guard) = cache.lock() else {
            return honor_platform::sensors::BiosProbe::default();
        };
        let snapshot = ensure_capability_snapshot(&mut guard);
        if let Some(entry) = snapshot.bios.as_ref() {
            if bios_snapshot_valid(entry, now) {
                return entry.probe;
            }
        }
        snapshot.bios.as_ref().map(|entry| entry.probe)
    };
    let result = probe_bios_process();
    if let Ok(mut guard) = cache.lock() {
        let snapshot = ensure_capability_snapshot(&mut guard);
        match result {
            Ok(probe) => {
                snapshot.bios = Some(BiosSnapshotRecord {
                    probe,
                    checked_at: now,
                    last_attempt_at: now,
                    complete: bios_probe_is_complete(&probe),
                });
                snapshot.last_error = None;
            }
            Err(error) => {
                log::error(&format!("BIOS capability probe failed: {error}"));
                snapshot.bios = Some(BiosSnapshotRecord {
                    probe: previous.unwrap_or_default(),
                    checked_at: 0,
                    last_attempt_at: now,
                    complete: false,
                });
                snapshot.last_error = Some(error);
            }
        }
        snapshot.updated_at = now;
        write_capability_snapshot(snapshot);
        return snapshot
            .bios
            .as_ref()
            .map(|entry| entry.probe)
            .unwrap_or_default();
    }
    previous.unwrap_or_default()
}

fn probe_bios_process() -> Result<honor_platform::sensors::BiosProbe, String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot locate current executable: {error}"))?;
    let output = std::process::Command::new(exe)
        .arg("--probe-bios")
        .output()
        .map_err(|error| format!("cannot start --probe-bios: {error}"))?;
    if !output.status.success() {
        return Err(format!("--probe-bios exited with {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str::<honor_platform::sensors::BiosProbe>(text.trim())
        .map_err(|error| format!("invalid --probe-bios output: {error}"))
}

/// Refreshes stale capability evidence before an automatic performance switch.
pub fn performance_switch_allowed() -> bool {
    let bios = bios_probe();
    let bios_available = bios.interface != Some(false);
    bios.performance_mode.unwrap_or(bios_available)
        && performance_write_evidence() != PerformanceWriteEvidence::Rejected
}

fn locale_from_language(language: Option<AppLanguage>) -> &'static str {
    match language {
        Some(AppLanguage::English) => "en-US",
        Some(AppLanguage::Russian) => "ru-RU",
        Some(AppLanguage::Chinese) => "zh-CN",
        None => {
            // Follow the Windows user UI language like the C# build.
            let lang = windows_locale();
            if lang.starts_with("ru") {
                "ru-RU"
            } else if lang.starts_with("zh") {
                "zh-CN"
            } else if lang.starts_with("en") {
                "en-US"
            } else {
                "zh-CN"
            }
        }
    }
}

fn windows_locale() -> String {
    let lang_id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x03FF;
    match lang_id {
        0x0004 => "zh-CN".to_string(),
        0x0019 => "ru-RU".to_string(),
        _ => "en-US".to_string(),
    }
}

fn ui_theme_name(mode: AppThemeMode) -> &'static str {
    match mode {
        AppThemeMode::Light => "light",
        AppThemeMode::Dark => "dark",
        AppThemeMode::System => "system",
    }
}

fn ui_language_name(language: Option<AppLanguage>) -> &'static str {
    match locale_from_language(language) {
        "en-US" => "en",
        "ru-RU" => "ru",
        _ => "zh",
    }
}

fn ui_placement_name(placement: ControlPanelPlacement) -> &'static str {
    match placement {
        ControlPanelPlacement::Docked => "center",
        ControlPanelPlacement::DockedLeft => "left",
        ControlPanelPlacement::Floating => "floating",
    }
}

fn parse_ui_theme(value: &str) -> Option<AppThemeMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "system" => Some(AppThemeMode::System),
        "light" => Some(AppThemeMode::Light),
        "dark" => Some(AppThemeMode::Dark),
        _ => None,
    }
}

fn parse_ui_language(value: &str) -> Option<AppLanguage> {
    AppLanguage::parse(value)
}

fn parse_ui_placement(value: &str) -> Option<ControlPanelPlacement> {
    match value.trim().to_ascii_lowercase().as_str() {
        "center" | "docked" => Some(ControlPanelPlacement::Docked),
        "left" | "dockedleft" | "docked_left" => Some(ControlPanelPlacement::DockedLeft),
        "floating" => Some(ControlPanelPlacement::Floating),
        _ => None,
    }
}


// ---------------------------------------------------------------------------
// State assembly
// ---------------------------------------------------------------------------

fn parse_hhmm_hour(text: &str) -> Option<u8> {
    let value = text.trim();
    if value.is_empty() {
        return None;
    }
    let first = value.split(':').next().unwrap_or(value);
    first.parse::<u8>().ok().map(|hour| hour.min(23))
}

fn format_hour(hour: u8) -> String {
    format!("{:02}:00", hour.min(23))
}

fn snapshot_or_default() -> HardwareSensorSnapshot {
    store::read_snapshot().unwrap_or_else(|| HardwareSensorSnapshot {
        sampled_at_ticks: 0,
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
    })
}

fn fresh_snapshot(snapshot: &HardwareSensorSnapshot) -> Option<&HardwareSensorSnapshot> {
    snapshot.is_fresh_now().then_some(snapshot)
}

fn stored_performance_mode() -> PerformanceMode {
    let performance = store::bool_default_false(keys::PERFORMANCE_MODE_ACTIVE);
    let hunter = store::bool_default_false(keys::HUNTER_MODE_ACTIVE);
    PerformanceMode::from_flags(performance, hunter)
}

fn performance_mode_json(mode: PerformanceMode) -> &'static str {
    mode.as_str()
}

fn resolve_performance_mode(snapshot: &HardwareSensorSnapshot, fresh: bool) -> PerformanceMode {
    if fresh {
        if let Some(raw) = snapshot.performance_mode {
            if let Some(mode) = PerformanceMode::from_raw(raw as u8) {
                return mode;
            }
        }
    }
    stored_performance_mode()
}

fn stored_backlight() -> Option<CoreBacklight> {
    store::read_enum::<CoreBacklight>(keys::KEYBOARD_BACKLIGHT)
}

fn resolve_backlight(snapshot: &HardwareSensorSnapshot, fresh: bool) -> CoreBacklight {
    if fresh {
        if let Some(mode) = snapshot.keyboard_backlight_mode {
            if let Some(level) = CoreBacklight::from_raw_mode(mode) {
                return level;
            }
        }
    }
    stored_backlight().unwrap_or(CoreBacklight::Off)
}

fn stored_fn_lock() -> Option<CoreFnLock> {
    store::read_enum::<CoreFnLock>(keys::FN_LOCK)
}

fn resolve_fn_lock(snapshot: &HardwareSensorSnapshot, fresh: bool) -> CoreFnLock {
    if fresh {
        if let Some(raw) = snapshot.fn_lock_mode {
            if let Some(mode) = CoreFnLock::from_raw(raw) {
                return mode;
            }
        }
    }
    stored_fn_lock().unwrap_or(CoreFnLock::Multimedia)
}

fn battery_mode(snapshot: &HardwareSensorSnapshot, fresh: bool) -> Option<BatteryProtectionMode> {
    let stored = store::read_enum::<BatteryProtectionMode>(keys::BATTERY_PROTECTION);
    battery::resolve_battery_mode(
        fresh,
        snapshot.charge_start,
        snapshot.charge_end,
        stored,
    )
}

fn battery_thresholds(
    snapshot: &HardwareSensorSnapshot,
    fresh: bool,
    mode: Option<BatteryProtectionMode>,
) -> (u8, u8) {
    if fresh {
        if let (Some(start), Some(end)) = (snapshot.charge_start, snapshot.charge_end) {
            if (0..=100).contains(&start) && (0..=100).contains(&end) {
                return (start as u8, end as u8);
            }
        }
    }
    mode.map(|mode| mode.thresholds()).unwrap_or((0, 100))
}

fn fan_noise_mode() -> &'static str {
    match store::read_u32(keys::FAN_NOISE_MODE) {
        Some(1) => "Quiet",
        Some(3) => "Noisy",
        _ => "Standard",
    }
}

fn gpu_overclock_defaults() -> (i32, i32) {
    for path in tuning_paths() {
        if let Ok(xml) = std::fs::read_to_string(&path) {
            if let Some((core, memory)) =
                PerformanceTuningProfile::try_read_gpu_overclock_defaults(&xml)
            {
                return (core.clamp(0, 200), memory.clamp(0, 400));
            }
        }
    }
    (0, 0)
}

/// Reads the XML overclocking switch; `None` when no HunterCamp profile exists.
fn gpu_overclock_xml_enabled() -> Option<bool> {
    for path in tuning_paths() {
        if let Ok(xml) = std::fs::read_to_string(&path) {
            if let Some(enabled) = PerformanceTuningProfile::try_read_gpu_overclock_enabled(&xml) {
                return Some(enabled);
            }
        }
    }
    None
}

fn tuning_profile() -> Option<PerformanceTuningProfile> {
    let gpu_name = hnsdk_probe().gpu_name;
    for path in tuning_paths() {
        let Ok(xml) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(profile) = PerformanceTuningProfile::try_parse(&xml, gpu_name.as_deref()) {
            return Some(profile);
        }
    }
    None
}

fn tuning_paths() -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Some(app_data) = std::env::var_os("APPDATA") {
        paths.push(
            std::path::PathBuf::from(app_data)
                .join("GameHelper")
                .join("HunterCampCustomMode.xml"),
        );
    }
    if let Some(path) = hnsdk_probe()
        .resolved_path
        .or_else(|| {
            gpu::hnsdk_candidate_paths_default()
                .into_iter()
                .find(|path| path.is_file())
                .map(|path| path.to_string_lossy().to_string())
        })
    {
        if let Some(directory) = std::path::Path::new(&path).parent() {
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

fn cpu_limits_json() -> (Value, Value, Value) {
    let profile = tuning_profile();
    let defaults = profile
        .as_ref()
        .map(|profile| profile.default_cpu_limits())
        .unwrap_or(honor_core::tuning::CpuLimitValues::new(0, 0, 0, 0));
    let default_value = json!({
        "pl1": defaults.pl1,
        "pl2": defaults.pl2,
        "tau": defaults.tau,
        "tcc": defaults.tcc,
    });
    let range_value = match profile.as_ref() {
        Some(profile) => {
            use honor_core::tuning::TuningParameter;
            let range = |parameter| {
                let range = profile.range(parameter);
                json!({"min": range.min, "max": range.max, "step": range.step})
            };
            json!({
                "pl1": range(TuningParameter::CpuSinglePl1),
                "pl2": range(TuningParameter::CpuSinglePl2),
                "tau": range(TuningParameter::CpuTau),
                "tcc": range(TuningParameter::CpuTcc),
            })
        }
        None => Value::Null,
    };
    let current = store::read_string(keys::CPU_POWER_TUNING_VALUES)
        .and_then(|text| honor_platform::gpu::parse_cpu_power_values(&text))
        .map(|(pl1, pl2, tau, tcc)| json!({"pl1": pl1, "pl2": pl2, "tau": tau, "tcc": tcc}))
        .unwrap_or_else(|| default_value.clone());
    (current, default_value, range_value)
}

fn gpu_mode_cached() -> (String, Option<String>) {
    let pending = store::read_u32(keys::GPU_MODE_PENDING)
        .and_then(|raw| u8::try_from(raw).ok())
        .and_then(gpu::GpuMode::from_u8);
    let current = if gpu::is_gpu_mode_supported() {
        let cache = GPU_MODE_CACHE.get_or_init(|| Mutex::new(None));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        match *guard {
            Some((mode, at)) if at.elapsed() < Duration::from_secs(30) => mode,
            _ => match gpu::query_gpu_mode() {
                Ok(mode) => {
                    *guard = Some((mode, Instant::now()));
                    mode
                }
                Err(_) => pending.unwrap_or(GpuMode::Hybrid),
            },
        }
    } else {
        pending.unwrap_or(GpuMode::Hybrid)
    };
    let pending_out = pending.filter(|mode| *mode != current).map(|mode| {
        match mode {
            GpuMode::Integrated => "Integrated",
            GpuMode::Discrete => "Discrete",
            GpuMode::Hybrid => "Hybrid",
        }
        .to_string()
    });
    let current_out = match current {
        GpuMode::Integrated => "Integrated",
        GpuMode::Discrete => "Discrete",
        GpuMode::Hybrid => "Hybrid",
    }
    .to_string();
    (current_out, pending_out)
}

static TASK_STATUS_CACHE: OnceLock<Mutex<Option<(serde_json::Value, Instant)>>> = OnceLock::new();

fn invalidate_task_status_cache() {
    if let Some(cache) = TASK_STATUS_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn task_status_cached() -> Value {
    let cache = TASK_STATUS_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((value, at)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return value.clone();
        }
    }
    let inspection = privileged::inspect_task();
    let task_version = store::read_u32(keys::PRIVILEGED_TASK_VERSION).unwrap_or(0);
    let value = json!({
        "taskReady": inspection.state == PrivilegedTaskState::Ready,
        "taskVersion": task_version,
        "boundPath": inspection.state == PrivilegedTaskState::Ready,
        "lastWrite": null,
    });
    *guard = Some((value.clone(), Instant::now()));
    value
}

static SELF_TEST_STATE: OnceLock<Mutex<Option<Value>>> = OnceLock::new();

fn self_test_state_json() -> Value {
    SELF_TEST_STATE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or(Value::Null)
}

pub fn self_test_report_path() -> std::path::PathBuf {
    honor_platform::shell::local_data_dir().join("hardware-self-test.txt")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelfTestStatus {
    Supported,
    Unsupported,
    NotPresent,
    Unavailable,
    Unverified,
    Attention,
}

impl SelfTestStatus {
    fn tag(self) -> &'static str {
        match self {
            Self::Supported => "OK",
            Self::Unsupported => "--",
            Self::NotPresent => "NP",
            Self::Unavailable => "UA",
            Self::Unverified => "UV",
            Self::Attention => "!",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SelfTestCounts {
    supported: i32,
    unsupported: i32,
    not_present: i32,
    unavailable: i32,
    unverified: i32,
    attention: i32,
}

impl SelfTestCounts {
    fn record(&mut self, status: SelfTestStatus) {
        match status {
            SelfTestStatus::Supported => self.supported += 1,
            SelfTestStatus::Unsupported => self.unsupported += 1,
            SelfTestStatus::NotPresent => self.not_present += 1,
            SelfTestStatus::Unavailable => self.unavailable += 1,
            SelfTestStatus::Unverified => self.unverified += 1,
            SelfTestStatus::Attention => self.attention += 1,
        }
    }
}

fn sanitize_self_test_text(text: &str) -> String {
    text.replace(['\r', '\n', '|'], " / ")
        .chars()
        .take(480)
        .collect()
}

fn add_self_test_line(
    lines: &mut Vec<String>,
    counts: &mut SelfTestCounts,
    status: SelfTestStatus,
    area: &str,
    detail: impl AsRef<str>,
) {
    counts.record(status);
    lines.push(format!(
        "[{}] {}: {}",
        status.tag(),
        sanitize_self_test_text(area),
        sanitize_self_test_text(detail.as_ref())
    ));
}

fn registry_key_exists(subkey: &str) -> Option<bool> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    let sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR(sub.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        )
    };
    if status == ERROR_SUCCESS {
        unsafe {
            let _ = RegCloseKey(key);
        }
        Some(true)
    } else if status == ERROR_FILE_NOT_FOUND {
        Some(false)
    } else {
        None
    }
}

fn bios_feature_status(value: Option<bool>) -> SelfTestStatus {
    match value {
        Some(true) => SelfTestStatus::Supported,
        Some(false) => SelfTestStatus::Unsupported,
        None => SelfTestStatus::Unavailable,
    }
}

fn run_self_test() -> Value {
    use honor_platform::privileged::{self, PrivilegedTaskState};
    let mut counts = SelfTestCounts::default();
    let mut lines: Vec<String> = Vec::new();

    let snapshot_lines = capability_snapshot_summary();
    let snapshot_text = snapshot_lines.join("; ");
    let snapshot_status = if snapshot_lines
        .iter()
        .any(|line| line.contains("state=transient"))
    {
        SelfTestStatus::Unavailable
    } else if snapshot_lines
        .iter()
        .any(|line| line.contains("state=stale"))
    {
        SelfTestStatus::Attention
    } else if snapshot_lines
        .iter()
        .filter(|line| line.contains("state=fresh"))
        .count()
        == 2
    {
        SelfTestStatus::Supported
    } else {
        SelfTestStatus::Unverified
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        snapshot_status,
        "Capability snapshot",
        snapshot_text,
    );

    let hnsdk = hnsdk_probe();
    let (hnsdk_status, hnsdk_detail) = match hnsdk.resolved_path.as_deref() {
        Some(path) if hnsdk.available => (
            SelfTestStatus::Supported,
            format!(
                "available=true path={path} fanLevelMax={} highPerf={} hunter={} cpuLimits={} gpuOverclock={} basicTuning={}",
                hnsdk.fan_level_max,
                hnsdk.high_performance_mode,
                hnsdk.hunter_mode,
                hnsdk.cpu_limits,
                hnsdk.gpu_overclock,
                hnsdk.basic_tuning,
            ),
        ),
        Some(path) => (
            SelfTestStatus::Unavailable,
            format!("resolved={path} but SDK initialization/capabilities unavailable; retry allowed"),
        ),
        None => (
            SelfTestStatus::NotPresent,
            "HONOR HNSDK not installed (HONOR PC Manager/HunterCamp not found)".to_string(),
        ),
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        hnsdk_status,
        "HONOR HNSDK",
        hnsdk_detail,
    );

    let bios = bios_probe();
    let (interface_status, interface_detail) = match bios.interface {
        Some(true) => (SelfTestStatus::Supported, "OemWMIfun instance available".to_string()),
        Some(false) => (SelfTestStatus::Unsupported, "OemWMIfun class or instance not found".to_string()),
        None => (
            SelfTestStatus::Unavailable,
            "read-only probe could not decide (access denied/timeout); retry allowed".to_string(),
        ),
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        interface_status,
        "BIOS WMI interface (OemWMIfun)",
        interface_detail,
    );
    add_self_test_line(
        &mut lines,
        &mut counts,
        bios_feature_status(bios.performance_mode),
        "Performance mode read (0x0E04)",
        match bios.performance_mode_raw {
            Some(raw) => format!("readable, raw mode={raw}"),
            None => "not readable".to_string(),
        },
    );
    let write_status = if performance_write_evidence() == PerformanceWriteEvidence::Rejected {
        SelfTestStatus::Unsupported
    } else if bios.performance_mode == Some(false) {
        SelfTestStatus::Unsupported
    } else if bios.performance_mode.is_none() && bios.interface != Some(false) {
        SelfTestStatus::Unavailable
    } else {
        SelfTestStatus::Supported
    };
    let write_detail = match performance_write_evidence() {
        PerformanceWriteEvidence::Rejected => "BIOS rejected a 0x0F04 write".to_string(),
        PerformanceWriteEvidence::Confirmed => "0x0F04 write confirmed on this BIOS".to_string(),
        PerformanceWriteEvidence::None => {
            "supported by default across HONOR models; write not separately confirmed".to_string()
        }
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        write_status,
        "Performance mode write (0x0F04)",
        write_detail,
    );
    for (name, value, command) in [
        ("Battery thresholds read", bios.battery_thresholds, "0x1103"),
        ("Backlight mode read", bios.backlight_mode, "0x1306"),
        ("Backlight timeout read", bios.backlight_timeout, "0x1206"),
        ("Fn lock read", bios.fn_lock, "0x0604"),
        ("Lid-open power-on read", bios.lid_open_power_on, "0x1E06"),
    ] {
        add_self_test_line(
            &mut lines,
            &mut counts,
            bios_feature_status(value),
            &format!("{name} ({command})"),
            match value {
                Some(true) => "accepted".to_string(),
                Some(false) => "rejected by firmware".to_string(),
                None => "unavailable (access denied/timeout); retry allowed".to_string(),
            },
        );
    }
    add_self_test_line(
        &mut lines,
        &mut counts,
        bios_feature_status(bios.fan_read),
        "BIOS fan telemetry read",
        format!("fanIndices={}", bios.fan_indices),
    );
    add_self_test_line(
        &mut lines,
        &mut counts,
        bios_feature_status(bios.temperature_read),
        "BIOS temperature read",
        "CPU temperature command",
    );

    let task = privileged::inspect_task();
    let (task_status, task_detail) = if task.state == PrivilegedTaskState::Ready {
        (SelfTestStatus::Supported, "privileged task is bound and ready".to_string())
    } else {
        (
            SelfTestStatus::Unavailable,
            format!(
                "state={:?}{}",
                task.state,
                task.error
                    .as_deref()
                    .map(|error| format!(", error={error}"))
                    .unwrap_or_default()
            ),
        )
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        task_status,
        "Privileged task",
        task_detail,
    );

    let snapshot = snapshot_or_default();
    let fresh_snapshot = fresh_snapshot(&snapshot);
    let (sensor_status, sensor_detail) = match fresh_snapshot {
        Some(snapshot) => (
            SelfTestStatus::Supported,
            format!(
                "fresh, cpuTemp={:?}, fan1={:?}, fan2={:?}, performanceMode={:?}, chargerWatts={:?}",
                snapshot.cpu_temperature,
                snapshot.fan1_rpm,
                snapshot.fan2_rpm,
                snapshot.performance_mode,
                snapshot.charger_watts
            ),
        ),
        None if snapshot.sampled_at_ticks > 0 => (
            SelfTestStatus::Unavailable,
            "stale sensor snapshot; waiting for a fresh privileged read".to_string(),
        ),
        None => (
            SelfTestStatus::Unavailable,
            "no sensor snapshot recorded yet".to_string(),
        ),
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        sensor_status,
        "Privileged sensor snapshot",
        sensor_detail,
    );

    let power = system::read_power_status();
    let (battery_status, battery_detail) = match power.battery_percent {
        Some(percent) => (
            SelfTestStatus::Supported,
            format!("percent={percent}%, acOnline={}, charging={}", power.ac_online, power.charging),
        ),
        None => (
            SelfTestStatus::NotPresent,
            "battery telemetry unavailable or no battery present".to_string(),
        ),
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        battery_status,
        "Battery telemetry",
        battery_detail,
    );

    let (rapl_status, rapl_detail) = match system::read_cpu_package_watts() {
        Some(watts) => (SelfTestStatus::Supported, format!("cpuPackageWatts={watts:.1}")),
        None => (
            SelfTestStatus::Unsupported,
            "PDH RAPL energy meter unavailable".to_string(),
        ),
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        rapl_status,
        "CPU energy meter (RAPL/PDH)",
        rapl_detail,
    );

    let gpu_mode = gpu::is_gpu_mode_supported();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if gpu_mode { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "Graphics mode device",
        if gpu_mode { "\\\\.\\MNDevice available" } else { "\\\\.\\MNDevice not available" },
    );

    let touchpad = crate::devices::touchpad_snapshot();
    let candidate_27c6 = registry_key_exists(r"SYSTEM\CurrentControlSet\Enum\HID\VID_27C6&PID_01E0");
    let candidate_text = match candidate_27c6 {
        Some(true) => "present",
        Some(false) => "absent",
        None => "unknown",
    };
    let pad_discovery = crate::devices::touchpad_link().describe_discovery();
    let pad_detail = if touchpad.supported {
        format!("forcePad={}, {}; 27C6:01E0 candidate={candidate_text}", touchpad.force_pad, pad_discovery)
    } else {
        format!("no HONOR touchpad vendor collection matched ({pad_discovery}); 27C6:01E0 candidate={candidate_text}")
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        if touchpad.supported { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "Touchpad vendor HID",
        pad_detail,
    );

    let touchscreen = crate::devices::touchscreen_supported();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if touchscreen { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "Touchscreen controller",
        if touchscreen { "controller found" } else { "controller not present" },
    );

    let events_available = crate::events::wmi_events_available();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if events_available { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "Firmware event class (OemWMIEvent)",
        if events_available { "available" } else { "class or instance not found" },
    );
    let camera_supported = crate::events::camera_mute_supported();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if camera_supported { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "Camera privacy switch (ASvidDMFT)",
        if camera_supported { "settings key present" } else { "settings key not present" },
    );

    let (honor_services, qianxin) = crate::services::capabilities();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if honor_services { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "HONOR PC Manager services",
        format!("core={honor_services}, qianxin={qianxin}"),
    );

    let ambient = registry_key_exists(r"SYSTEM\CurrentControlSet\Enum\ACPI\ACPI0008");
    let (ambient_status, ambient_detail) = match ambient {
        Some(true) => (
            SelfTestStatus::Unverified,
            "ACPI0008 present; live ambient-light backend pending".to_string(),
        ),
        Some(false) => (SelfTestStatus::NotPresent, "ACPI0008 not present".to_string()),
        None => (SelfTestStatus::Unavailable, "probe failed".to_string()),
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        ambient_status,
        "Ambient light sensor",
        ambient_detail,
    );

    let display = honor_devices::display::query_internal_mode();
    match display.as_ref() {
        Some(mode) => {
            let rates = honor_devices::display::normalize_refresh_rates(
                &honor_devices::display::available_refresh_rates(mode),
            );
            add_self_test_line(
                &mut lines,
                &mut counts,
                SelfTestStatus::Supported,
                "Internal display",
                format!("{}x{}@{}Hz", mode.width, mode.height, mode.hertz),
            );
            add_self_test_line(
                &mut lines,
                &mut counts,
                if rates.is_empty() { SelfTestStatus::Unsupported } else { SelfTestStatus::Supported },
                "Built-in refresh rates",
                if rates.is_empty() {
                    "no refresh rates enumerated".to_string()
                } else {
                    format!("rates={rates:?}")
                },
            );
        }
        None => {
            add_self_test_line(
                &mut lines,
                &mut counts,
                SelfTestStatus::Unavailable,
                "Internal display",
                "display topology query unavailable",
            );
            add_self_test_line(
                &mut lines,
                &mut counts,
                SelfTestStatus::Unavailable,
                "Built-in refresh rates",
                "display topology query unavailable",
            );
        }
    }

    let monitors = honor_devices::display::probe_external_monitors();
    let bright_monitors: Vec<_> = monitors
        .iter()
        .filter(|monitor| monitor.supports_brightness)
        .collect();
    let (ddc_status, ddc_detail) = if monitors.is_empty() {
        (
            SelfTestStatus::NotPresent,
            "no external monitor connected or readable".to_string(),
        )
    } else if bright_monitors.is_empty() {
        (
            SelfTestStatus::Unsupported,
            format!("{} external monitor(s), none expose DDC/CI brightness", monitors.len()),
        )
    } else {
        let names: Vec<&str> = bright_monitors
            .iter()
            .map(|monitor| monitor.display_name.as_str())
            .collect();
        (
            SelfTestStatus::Supported,
            format!("DDC/CI brightness on {} monitor(s): {}", bright_monitors.len(), names.join(", ")),
        )
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        ddc_status,
        "External DDC/CI brightness",
        ddc_detail,
    );

    let hdr = honor_devices::display::is_advanced_color_enabled();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if hdr { SelfTestStatus::Attention } else { SelfTestStatus::Supported },
        "Advanced colour / HDR",
        if hdr {
            "enabled; may block gamma ramp and 3D LUT eye-comfort"
        } else {
            "disabled"
        },
    );
    let color_profile = honor_devices::display::is_color_profile_available();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if color_profile { SelfTestStatus::Supported } else { SelfTestStatus::NotPresent },
        "Panel colour profile (ICC)",
        if color_profile {
            "HonorNative.icc present"
        } else {
            "HonorNative.icc not found"
        },
    );
    let color_pipeline = color::is_color_pipeline_supported();
    let color_backup = color::has_color_pipeline_backup();
    let (color_status, color_detail) = if color_pipeline {
        (SelfTestStatus::Supported, "Intel IGCL 3D LUT pipeline available".to_string())
    } else if color_backup {
        (SelfTestStatus::Unverified, "3D LUT unavailable; colour pipeline backup available".to_string())
    } else {
        (SelfTestStatus::Unsupported, "3D LUT/colour pipeline unavailable".to_string())
    };
    add_self_test_line(
        &mut lines,
        &mut counts,
        color_status,
        "Colour pipeline",
        color_detail,
    );
    add_self_test_line(
        &mut lines,
        &mut counts,
        if color::is_screen_mode_supported() {
            SelfTestStatus::Supported
        } else {
            SelfTestStatus::Unsupported
        },
        "Screen modes (e-book/comfort)",
        "colour controller probe",
    );
    add_self_test_line(
        &mut lines,
        &mut counts,
        if eyecare::is_eye_care_supported() {
            SelfTestStatus::Supported
        } else {
            SelfTestStatus::Unsupported
        },
        "Eye comfort backend",
        "colour temperature controller probe",
    );
    add_self_test_line(
        &mut lines,
        &mut counts,
        if eyecare::is_natural_light_supported() {
            SelfTestStatus::Supported
        } else {
            SelfTestStatus::Unsupported
        },
        "Natural-light brightness control",
        "internal brightness probe",
    );

    let speakers = honor_audio::speakers::probe_for_self_test();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if speakers.backend == honor_audio::speakers::SpeakerBackendKind::None {
            SelfTestStatus::NotPresent
        } else {
            SelfTestStatus::Supported
        },
        "Speaker effect backend",
        format!("backend={:?}; {}", speakers.backend, speakers.detail),
    );
    let microphone = honor_audio::microphone::probe_for_self_test();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if microphone.backend == honor_audio::microphone::MicrophoneBackendKind::None {
            SelfTestStatus::NotPresent
        } else {
            SelfTestStatus::Supported
        },
        "Microphone pickup backend",
        format!("backend={:?}; {}", microphone.backend, microphone.detail),
    );
    let call_noise = honor_audio::call_noise::probe_for_self_test();
    add_self_test_line(
        &mut lines,
        &mut counts,
        if call_noise.backend == honor_audio::call_noise::CallNoiseReductionBackendKind::None {
            SelfTestStatus::NotPresent
        } else {
            SelfTestStatus::Supported
        },
        "Call noise reduction backend",
        format!(
            "backend={:?}, enabled={:?}; {}",
            call_noise.backend, call_noise.enabled, call_noise.detail
        ),
    );

    let path = self_test_report_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let summary = format!(
        "Summary: Supported={}, Unsupported={}, NotPresent={}, Unavailable={}, Unverified={}, Attention={}",
        counts.supported,
        counts.unsupported,
        counts.not_present,
        counts.unavailable,
        counts.unverified,
        counts.attention
    );
    let report = format!(
        "HonorMagicBook Helper self-test\nVersion: {}\nFingerprint: {}\n{}\nTags: [OK]=Supported [--]=Unsupported [NP]=NotPresent [UA]=Unavailable [UV]=Unverified [!]=Attention\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        capability_snapshot_fingerprint(),
        summary,
        lines.join("\n")
    );
    let _ = std::fs::write(&path, &report);
    let time = {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let secs = now % 86_400;
        format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    };
    let value = json!({
        "supported": counts.supported,
        "unsupported": counts.unsupported,
        "notPresent": counts.not_present,
        "unavailable": counts.unavailable,
        "unverified": counts.unverified,
        "attention": counts.attention,
        "reportPath": path.to_string_lossy(),
        "time": time,
    });
    if let Ok(mut guard) = SELF_TEST_STATE
        .get_or_init(|| Mutex::new(None))
        .lock()
    {
        *guard = Some(value.clone());
    }
    value
}

fn settings_json(_preferences: &prefs::Preferences) -> Value {
    let language = store::read_enum::<AppLanguage>(keys::INTERFACE_LANGUAGE);
    let topmost = store::bool_default_true(keys::CONTROL_PANEL_TOP_MOST);
    let notifications = store::bool_default_true(keys::NOTIFICATIONS_ENABLED);
    let placement = store::read_enum::<ControlPanelPlacement>(keys::CONTROL_PANEL_PLACEMENT)
        .unwrap_or(ControlPanelPlacement::Docked);
    let theme = store::read_enum::<AppThemeMode>(keys::THEME_MODE).unwrap_or(AppThemeMode::System);
    json!({
        "theme": ui_theme_name(theme),
        "language": ui_language_name(language),
        "windowsTheme": system::read_windows_theme(),
        "wallpapers": {
            "light": store::read_string(keys::WALLPAPER_LIGHT),
            "dark": store::read_string(keys::WALLPAPER_DARK),
        },
        "placement": ui_placement_name(placement),
        "topmost": topmost,
        "startup": shell::is_autostart_enabled(),
        "notifications": notifications,
        "updates": crate::updater::update_state_json(),
        "selfTest": self_test_state_json(),
        "privileged": task_status_cached(),
    })
}

fn device_json(snapshot: &HardwareSensorSnapshot, fresh: bool, sys: &system::SystemReadings) -> Value {
    let performance_mode = resolve_performance_mode(snapshot, fresh);
    let mode = battery_mode(snapshot, fresh);
    let (charge_start, charge_end) = battery_thresholds(snapshot, fresh, mode);
    let backlight = resolve_backlight(snapshot, fresh);
    let fn_lock = resolve_fn_lock(snapshot, fresh);
    let lid = if fresh {
        snapshot.lid_open_power_on.map(|raw| raw != 0)
    } else {
        None
    }
    .or_else(|| {
        store::read_u32(keys::LID_OPEN_POWER_ON).map(|value| value != 0)
    })
    .unwrap_or(false);
    let backlight_timeout = if fresh {
        snapshot.keyboard_backlight_timeout.filter(|value| (0..=65535).contains(value))
    } else {
        None
    }
    .or_else(|| store::read_u32(keys::KEYBOARD_BACKLIGHT_TIMEOUT).map(|value| value as i32))
    .unwrap_or(60);
    let one_time = store::read_string(keys::ONE_TIME_FULL_CHARGE_RESTORE).is_some();
    let gpu_oc_enabled = store::bool_default_false(keys::GPU_OVERCLOCK_ENABLED);
    let (default_core, default_memory) = gpu_overclock_defaults();
    let oc_core = store::read_u32(keys::GPU_OVERCLOCK_CORE)
        .map(|value| value as i32)
        .unwrap_or(default_core);
    let oc_memory = store::read_u32(keys::GPU_OVERCLOCK_MEMORY)
        .map(|value| value as i32)
        .unwrap_or(default_memory);
    let (gpu_mode, gpu_pending) = gpu_mode_cached();
    let (cpu_limits, cpu_defaults, cpu_ranges) = cpu_limits_json();

    let hotkeys = {
        let mut map = Map::new();
        let keys_list = ["F7", "F8", "F10", "F12", "FnR", "Yoyo"];
        for key in keys_list {
            let setting_key = honor_core::settings::HotkeyKey::parse(key);
            let value = setting_key
                .and_then(|k| {
                    store::read_string(&honor_core::settings::hotkey_binding_key(k))
                        .and_then(|text| honor_core::settings::HotkeyAction::parse(&text))
                })
                .or_else(|| setting_key.map(honor_core::settings::default_hotkey_action));
            map.insert(
                key.to_string(),
                Value::String(value.map(|a| a.as_str()).unwrap_or("None").to_string()),
            );
        }
        Value::Object(map)
    };

    let schedule_enabled = store::bool_default_false(keys::BACKLIGHT_SCHEDULE_ENABLED);
    let schedule_on = store::read_u32(keys::BACKLIGHT_ON_HOUR).unwrap_or(18).min(23);
    let schedule_off = store::read_u32(keys::BACKLIGHT_OFF_HOUR).unwrap_or(6).min(23);
    let schedule_level = store::read_enum::<CoreBacklight>(keys::BACKLIGHT_SCHEDULE_LEVEL)
        .unwrap_or(CoreBacklight::Low);

    let win_key_lock = store::read_string(keys::WIN_KEY_LOCK_MODE)
        .and_then(|text| honor_core::settings::WinKeyLockMode::parse(&text))
        .unwrap_or(honor_core::settings::WinKeyLockMode::Normal);
    let one_time_restore = store::read_enum::<BatteryProtectionMode>(keys::ONE_TIME_FULL_CHARGE_RESTORE);

    json!({
        "performanceMode": performance_mode_json(performance_mode),
        "batteryMode": mode.map(|m| m.as_str()).unwrap_or(if one_time { "Disabled" } else { "Disabled" }),
        "chargeStart": charge_start,
        "chargeEnd": charge_end,
        "batteryPercent": sys.power.battery_percent.unwrap_or(0),
        "batteryCharging": sys.power.charging,
        "batteryHealthPercent": crate::battery_info::read().capacity.and_then(|capacity| capacity.health_percent()).unwrap_or(0),
        "cycleCount": crate::battery_info::read().capacity.and_then(|capacity| capacity.cycle_count).unwrap_or(0),
        "oneTimeCharge": one_time,
        "cpuTemp": fresh.then(|| snapshot.cpu_temperature).flatten().unwrap_or(0),
        "batteryTemp": fresh.then(|| snapshot.battery_temperature).flatten().unwrap_or(0),
        "fan1Rpm": fresh.then(|| snapshot.fan1_rpm).flatten().unwrap_or(0),
        "fan2Rpm": fresh.then(|| snapshot.fan2_rpm).flatten().unwrap_or(0),
        "fan1TargetRpm": fresh.then(|| snapshot.fan1_target_rpm).flatten().unwrap_or(0),
        "fan2TargetRpm": fresh.then(|| snapshot.fan2_target_rpm).flatten().unwrap_or(0),
        "fnLock": fn_lock.as_str(),
        "lidOpenPowerOn": lid,
        "backlightLevel": backlight.as_str(),
        "backlightTimeoutSec": backlight_timeout,
        "backlightSchedule": {
            "enabled": schedule_enabled,
            "start": format_hour(schedule_on as u8),
            "end": format_hour(schedule_off as u8),
            "level": schedule_level.as_str(),
        },
        "winKeyLock": win_key_lock.as_str(),
        "ctrlWinToggle": store::bool_default_true(keys::WIN_KEY_TOGGLE_SHORTCUT_ENABLED),
        "hotkeys": hotkeys,
        "fanNoiseMode": fan_noise_mode(),
        "fanLevel": store::read_u32(keys::FAN_LEVEL).map(|v| v as i32).unwrap_or(0),
        "gpuMode": gpu_mode,
        "gpuModePending": gpu_pending,
        "cpuLimits": cpu_limits,
        "cpuLimitsDefault": cpu_defaults,
        "cpuLimitRanges": cpu_ranges,
        "gpuOverclock": {
            "enabled": gpu_oc_enabled,
            "core": oc_core,
            "memory": oc_memory,
        },
        "windowsPowerMode": system::active_windows_power_mode().as_str(),
        "powerAutoSwitch": store::bool_default_false(keys::WINDOWS_POWER_MODE_AUTO_SWITCH),
        "powerAcMode": store::read_enum::<WindowsPowerMode>(keys::WINDOWS_POWER_MODE_ON_AC)
            .unwrap_or(WindowsPowerMode::Balanced).as_str(),
        "powerBatteryMode": store::read_enum::<WindowsPowerMode>(keys::WINDOWS_POWER_MODE_ON_BATTERY)
            .unwrap_or(WindowsPowerMode::BestPowerEfficiency).as_str(),
        "alerts": {
            "lowBattery": store::bool_default_false(keys::LOW_BATTERY_ALERT_ENABLED),
            "lowBatteryThreshold": store::read_u32(keys::LOW_BATTERY_ALERT_PERCENT).map(|v| v.min(100)).unwrap_or(20),
            "lowCharger": store::bool_default_false(keys::LOW_POWER_CHARGER_ALERT_ENABLED),
        },
        "touchpad": crate::devices::touchpad_json(),
        "touchscreen": crate::devices::touchscreen_enabled(),
        "_oneTimeRestoreMode": one_time_restore.map(|m| m.as_str()),
    })
}

fn read_gpu_sensors_via_helper() -> Option<honor_platform::gpu::GpuSensorValues> {
    let exe = std::env::current_exe().ok()?;
    let output = std::process::Command::new(exe)
        .arg("--read-gpu-sensors")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(text.trim()).ok()?;
    Some(honor_platform::gpu::GpuSensorValues {
        memory_used_bytes: value.get("memoryUsedBytes").and_then(Value::as_u64),
        memory_total_bytes: value.get("memoryTotalBytes").and_then(Value::as_u64),
        temperature_c: value.get("temperatureC").and_then(Value::as_i64).map(|v| v as i32),
        utilization_percent: value.get("utilizationPercent").and_then(Value::as_i64).map(|v| v as i32),
        power_watts: value.get("powerWatts").and_then(Value::as_f64),
    })
}

fn gpu_sensors_cached() -> honor_platform::gpu::GpuSensorValues {
    static CACHE: OnceLock<Mutex<Option<(honor_platform::gpu::GpuSensorValues, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((value, at)) = guard.as_ref() {
            if at.elapsed() < Duration::from_millis(5000) {
                return *value;
            }
        }
    }
    let value = read_gpu_sensors_via_helper().unwrap_or_default();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((value, Instant::now()));
    }
    value
}

fn system_json(sys: &system::SystemReadings) -> Value {
    let gpu = gpu_sensors_cached();
    let (down, up) = system::read_network_rates();
    json!({
        "cpuLoadPercent": sys.cpu_load_percent,
        "memoryUsedBytes": sys.memory_used_bytes.unwrap_or(0),
        "memoryTotalBytes": sys.memory_total_bytes.unwrap_or(0),
        "gpuMemoryUsedBytes": gpu.memory_used_bytes.unwrap_or(0),
        "gpuMemoryTotalBytes": gpu.memory_total_bytes.unwrap_or(0),
        "gpuTemperatureC": gpu.temperature_c.unwrap_or(0),
        "gpuUtilizationPercent": gpu.utilization_percent.unwrap_or(0),
        "gpuPowerWatts": gpu.power_watts.unwrap_or(0.0),
        "networkDownBytesPerSecond": down.unwrap_or(0.0),
        "networkUpBytesPerSecond": up.unwrap_or(0.0),
        "batteryPowerWatts": crate::battery_info::read().watts.unwrap_or(0.0),
        "cpuPackageWatts": system::read_cpu_package_watts().unwrap_or(0.0),
    })
}

// ---------------------------------------------------------------------------
// Eye-care and colour coordination
// ---------------------------------------------------------------------------

static TONE_CONTROLLER: OnceLock<EyeCareToneController> = OnceLock::new();
static LAST_COLOR_PIPELINE: OnceLock<Mutex<Option<(EyeCareColorSpace, EyeCareColorMode)>>> =
    OnceLock::new();
static NATURAL_LIGHT_RHYTHM: OnceLock<Mutex<BrightnessRhythm>> = OnceLock::new();
static EYE_CARE_LAST_HOUR: OnceLock<Mutex<Option<i32>>> = OnceLock::new();
static DISPLAY_CACHE: OnceLock<Mutex<Option<(Value, Instant)>>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EyeCareScheduleMode {
    Off,
    Sun,
    Custom,
}

impl EyeCareScheduleMode {
    const SUN_ON_HOUR: u8 = 19;
    const SUN_OFF_HOUR: u8 = 7;

    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Sun => "sun",
            Self::Custom => "custom",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "sun" => Some(Self::Sun),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// Resolves the stored schedule subtype. Older builds only know the enabled
/// boolean, so an absent mode key maps an enabled schedule to `custom`.
fn resolve_schedule_mode(stored_mode: Option<&str>, legacy_enabled: bool) -> EyeCareScheduleMode {
    match stored_mode.and_then(EyeCareScheduleMode::parse) {
        Some(mode) => mode,
        None if legacy_enabled => EyeCareScheduleMode::Custom,
        None => EyeCareScheduleMode::Off,
    }
}

fn stored_eye_care_schedule_mode() -> EyeCareScheduleMode {
    let stored = store::read_string(keys::EYE_CARE_SCHEDULE_MODE);
    let enabled = store::bool_default_false(keys::EYE_CARE_SCHEDULE_ENABLED);
    resolve_schedule_mode(stored.as_deref(), enabled)
}

fn schedule_hours_for(
    mode: EyeCareScheduleMode,
    stored_on: Option<u32>,
    stored_off: Option<u32>,
) -> (u8, u8) {
    match mode {
        EyeCareScheduleMode::Sun => (
            EyeCareScheduleMode::SUN_ON_HOUR,
            EyeCareScheduleMode::SUN_OFF_HOUR,
        ),
        _ => (
            stored_on.unwrap_or(19).min(23) as u8,
            stored_off.unwrap_or(7).min(23) as u8,
        ),
    }
}

fn eye_care_schedule_hours(mode: EyeCareScheduleMode) -> (u8, u8) {
    schedule_hours_for(
        mode,
        store::read_u32(keys::EYE_CARE_ON_HOUR),
        store::read_u32(keys::EYE_CARE_OFF_HOUR),
    )
}

fn write_eye_care_schedule(mode: EyeCareScheduleMode, start: Option<u8>, end: Option<u8>) {
    // Keep the old boolean and hour values in sync so the C# build still
    // sees a working schedule after a downgrade.
    store::write_bool(
        keys::EYE_CARE_SCHEDULE_ENABLED,
        mode != EyeCareScheduleMode::Off,
    );
    store::write_string(keys::EYE_CARE_SCHEDULE_MODE, mode.as_str());
    match mode {
        EyeCareScheduleMode::Sun => {
            store::write_u32(
                keys::EYE_CARE_ON_HOUR,
                u32::from(EyeCareScheduleMode::SUN_ON_HOUR),
            );
            store::write_u32(
                keys::EYE_CARE_OFF_HOUR,
                u32::from(EyeCareScheduleMode::SUN_OFF_HOUR),
            );
        }
        EyeCareScheduleMode::Custom => {
            if let Some(hour) = start {
                store::write_u32(keys::EYE_CARE_ON_HOUR, u32::from(hour));
            }
            if let Some(hour) = end {
                store::write_u32(keys::EYE_CARE_OFF_HOUR, u32::from(hour));
            }
        }
        EyeCareScheduleMode::Off => {}
    }
}

fn stored_color_space() -> EyeCareColorSpace {
    store::read_enum::<EyeCareColorSpace>(keys::EYE_CARE_COLOR_SPACE)
        .unwrap_or(EyeCareColorSpace::Native)
}

fn stored_color_mode() -> EyeCareColorMode {
    store::read_enum::<EyeCareColorMode>(keys::EYE_CARE_COLOR_MODE)
        .unwrap_or(EyeCareColorMode::Off)
}

fn color_space_ui_id(space: EyeCareColorSpace) -> &'static str {
    match space {
        EyeCareColorSpace::Native => "native",
        EyeCareColorSpace::Srgb => "srgb",
        EyeCareColorSpace::P3 => "p3",
        EyeCareColorSpace::CinemaD65 => "cinema_d65",
        EyeCareColorSpace::CinemaDci => "cinema_dci",
        EyeCareColorSpace::GraphicDesign => "graphic_design",
        EyeCareColorSpace::Hdtv => "hdtv",
        EyeCareColorSpace::Sdtv => "sdtv",
        EyeCareColorSpace::Sdtv9300 => "sdtv_9300",
        EyeCareColorSpace::SdtvPal => "sdtv_pal",
        EyeCareColorSpace::PhotographyPrinting => "photo_print",
        EyeCareColorSpace::GamePro => "game_pro",
        EyeCareColorSpace::MagicP3 => "magic_p3",
        EyeCareColorSpace::MagicVivid => "magic_vivid",
    }
}

fn color_space_from_ui_id(id: &str) -> Option<EyeCareColorSpace> {
    match id.trim().to_ascii_lowercase().as_str() {
        "native" => Some(EyeCareColorSpace::Native),
        "srgb" => Some(EyeCareColorSpace::Srgb),
        "p3" => Some(EyeCareColorSpace::P3),
        "cinema_d65" => Some(EyeCareColorSpace::CinemaD65),
        "cinema_dci" => Some(EyeCareColorSpace::CinemaDci),
        "graphic_design" => Some(EyeCareColorSpace::GraphicDesign),
        "hdtv" => Some(EyeCareColorSpace::Hdtv),
        "sdtv" => Some(EyeCareColorSpace::Sdtv),
        "sdtv_9300" => Some(EyeCareColorSpace::Sdtv9300),
        "sdtv_pal" => Some(EyeCareColorSpace::SdtvPal),
        "photo_print" => Some(EyeCareColorSpace::PhotographyPrinting),
        "game_pro" => Some(EyeCareColorSpace::GamePro),
        "magic_p3" => Some(EyeCareColorSpace::MagicP3),
        "magic_vivid" => Some(EyeCareColorSpace::MagicVivid),
        _ => EyeCareColorSpace::parse(id),
    }
}

fn tone_controller() -> &'static EyeCareToneController {
    TONE_CONTROLLER.get_or_init(EyeCareToneController::new)
}

fn last_color_pipeline() -> &'static Mutex<Option<(EyeCareColorSpace, EyeCareColorMode)>> {
    LAST_COLOR_PIPELINE.get_or_init(|| Mutex::new(None))
}

fn set_last_color_pipeline(value: Option<(EyeCareColorSpace, EyeCareColorMode)>) {
    let mut guard = last_color_pipeline()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = value;
}

fn eye_care_schedule_state() -> (bool, bool, i32, i32, i32, EyeCareScheduleMode) {
    let enabled = store::bool_default_false(keys::EYE_CARE_ENABLED);
    let schedule_enabled = store::bool_default_false(keys::EYE_CARE_SCHEDULE_ENABLED);
    let mode = stored_eye_care_schedule_mode();
    let (on, off) = eye_care_schedule_hours(mode);
    let hour = color::local_hour();
    let wants = eyecare::eye_care_wants_effect(
        enabled,
        schedule_enabled,
        hour,
        i32::from(on),
        i32::from(off),
    );
    (
        wants,
        schedule_enabled,
        hour,
        i32::from(on),
        i32::from(off),
        mode,
    )
}

fn sync_eye_care_tone(force: bool) -> Result<bool, ColorError> {
    let (wants, _, _, _, _, _) = eye_care_schedule_state();
    let temperature = store::read_enum::<EyeCareTemperature>(keys::EYE_CARE_TEMPERATURE)
        .unwrap_or(EyeCareTemperature::Standard);
    let want_comfort = stored_color_mode() == EyeCareColorMode::Comfort;
    tone_controller().sync(wants, temperature, want_comfort, force)
}

fn sync_color_pipeline(force: bool) -> Result<(), ColorError> {
    let space = stored_color_space();
    let mode = stored_color_mode();
    let current = (space, mode);
    if !force {
        let cached = *last_color_pipeline()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cached == Some(current) {
            return Ok(());
        }
    }
    let result = if space == EyeCareColorSpace::Native && mode == EyeCareColorMode::Off {
        if color::is_color_pipeline_supported() || color::has_color_pipeline_backup() {
            color::restore_native_color_pipeline()
        } else {
            Ok(())
        }
    } else if !color::is_color_pipeline_supported() {
        Err(ColorError::Unavailable)
    } else {
        color::apply_color_pipeline(space, mode).map(|_| ())
    };
    match result {
        Ok(()) => {
            set_last_color_pipeline(Some(current));
            Ok(())
        }
        Err(error) => {
            set_last_color_pipeline(None);
            Err(error)
        }
    }
}

fn sync_eye_care_and_color(force: bool) -> Result<(), String> {
    let color_error = if color::is_color_pipeline_supported() || color::has_color_pipeline_backup()
    {
        sync_color_pipeline(force)
            .err()
            .map(|error| error.to_string())
    } else {
        None
    };
    let tone_error = match sync_eye_care_tone(force) {
        Ok(_) => None,
        Err(error) => Some(error.to_string()),
    };
    match (color_error, tone_error) {
        (Some(color_error), Some(tone_error)) => {
            Err(format!("{color_error}; eye comfort: {tone_error}"))
        }
        (Some(error), None) | (None, Some(error)) => Err(error),
        (None, None) => Ok(()),
    }
}

fn monotonic_ms() -> i64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() as i64 }
}

fn stop_natural_light_rhythm() {
    if let Some(mutex) = NATURAL_LIGHT_RHYTHM.get() {
        let mut rhythm = mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if rhythm.is_active() {
            rhythm.stop();
        }
    }
}

fn sync_natural_light_rhythm(start: bool, force_read: bool) -> Result<(), String> {
    let enabled = store::bool_default_false(keys::EYE_CARE_NATURAL_LIGHT);
    let mutex = NATURAL_LIGHT_RHYTHM.get_or_init(|| Mutex::new(BrightnessRhythm::new()));
    let mut rhythm = mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !enabled || !eyecare::is_natural_light_supported() {
        if rhythm.is_active() {
            rhythm.stop();
        }
        return Ok(());
    }
    let now = monotonic_ms();
    if force_read && rhythm.is_active() {
        rhythm.stop();
    }
    if start || !rhythm.is_active() {
        if !rhythm.start(now) {
            return Err("Brightness control is unavailable on this display.".to_string());
        }
        let baseline = rhythm.baseline();
        if baseline < eyecare::RHYTHM_MIN_BRIGHTNESS
            || baseline >= eyecare::RHYTHM_MAX_BRIGHTNESS
        {
            rhythm.stop();
            return Err(format!(
                "Natural light only runs when display brightness is between {}% and {}% (current {}%).",
                eyecare::RHYTHM_MIN_BRIGHTNESS,
                eyecare::RHYTHM_MAX_BRIGHTNESS - 1,
                baseline
            ));
        }
    }
    let tick = rhythm.tick_system(now);
    match tick.outcome {
        RhythmTickOutcome::ReadFailed => {
            Err("Could not read the display brightness.".to_string())
        }
        RhythmTickOutcome::WriteFailed => {
            Err("The display rejected the natural-light brightness adjustment.".to_string())
        }
        _ => Ok(()),
    }
}

fn invalidate_eye_care_hour_cache() {
    if let Some(cache) = EYE_CARE_LAST_HOUR.get() {
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }
}

/// Refreshes schedule-driven eye-care/colour state and the natural-light
/// brightness rhythm. Called by the background poller every ten seconds.
#[allow(dead_code)] // Wired by the app poller alongside the other scheduled checks.
pub fn check_eye_care_schedule() {
    let hour = color::local_hour();
    let changed = {
        let cache = EYE_CARE_LAST_HOUR.get_or_init(|| Mutex::new(None));
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard == Some(hour) {
            false
        } else {
            *guard = Some(hour);
            true
        }
    };
    if changed {
        let has_color_setting = stored_color_space() != EyeCareColorSpace::Native
            || stored_color_mode() != EyeCareColorMode::Off;
        let relevant = store::bool_default_false(keys::EYE_CARE_ENABLED)
            || has_color_setting
            || color::has_color_pipeline_backup()
            || color::has_one_d_lut_backup();
        if relevant {
            if stored_color_mode() == EyeCareColorMode::Ebook {
                // The e-book matrix changes at 06:00/12:00/18:00; drop the
                // cache so the LUT is rebuilt for the new hour block.
                set_last_color_pipeline(None);
            }
            if let Err(error) = sync_eye_care_and_color(false) {
                log::error(&format!("Eye-care schedule sync failed: {error}"));
            }
        }
    }
    if let Err(error) = sync_natural_light_rhythm(false, false) {
        log::error(&format!("Natural-light rhythm tick failed: {error}"));
    }
}

/// Restores the driver colour pipeline and eye-care tone backends on clean exit.
#[allow(dead_code)] // Wired by the app exit path.
pub fn shutdown_eye_care() {
    stop_natural_light_rhythm();
    if color::is_color_pipeline_supported() || color::has_color_pipeline_backup() {
        match color::restore_native_color_pipeline() {
            Ok(()) => {
                set_last_color_pipeline(Some((
                    EyeCareColorSpace::Native,
                    EyeCareColorMode::Off,
                )));
            }
            Err(error) => log::error(&format!(
                "Could not restore the native colour pipeline on exit: {error}"
            )),
        }
    }
    if let Err(error) = tone_controller().restore() {
        log::error(&format!(
            "Could not restore the eye-care display tone on exit: {error}"
        ));
    }
}

fn restore_eye_care_startup() {
    let mode = stored_color_mode();
    let (wants_effect, _, _, _, _, _) = eye_care_schedule_state();
    if !wants_effect && mode != EyeCareColorMode::Comfort && color::has_one_d_lut_backup() {
        if !color::restore_one_d_lut_native() {
            log::error("Could not restore the leftover 1D LUT on startup.");
        }
    }
    if let Err(error) = sync_eye_care_and_color(true) {
        log::error(&format!(
            "Could not apply eye-care settings on startup: {error}"
        ));
    }
    if store::bool_default_false(keys::EYE_CARE_NATURAL_LIGHT) {
        if let Err(error) = sync_natural_light_rhythm(true, false) {
            log::error(&format!("Could not start natural light on startup: {error}"));
            store::write_bool(keys::EYE_CARE_NATURAL_LIGHT, false);
        }
    }
}

fn eye_care_json() -> Value {
    let enabled = store::bool_default_false(keys::EYE_CARE_ENABLED);
    let temperature = store::read_enum::<EyeCareTemperature>(keys::EYE_CARE_TEMPERATURE)
        .unwrap_or(EyeCareTemperature::Standard);
    let natural_light = store::bool_default_false(keys::EYE_CARE_NATURAL_LIGHT);
    let schedule_mode = stored_eye_care_schedule_mode();
    let (on_hour, off_hour) = eye_care_schedule_hours(schedule_mode);
    let temperature_value = match temperature {
        EyeCareTemperature::Cool => 30,
        EyeCareTemperature::Standard => 50,
        EyeCareTemperature::Warm => 75,
    };
    json!({
        "enabled": enabled,
        "temperature": temperature_value,
        "preset": temperature.as_str(),
        "naturalLight": natural_light,
        "schedule": {
            "mode": schedule_mode.as_str(),
            "start": format_hour(on_hour),
            "end": format_hour(off_hour),
        },
    })
}

fn invalidate_display_cache() {
    if let Some(cache) = DISPLAY_CACHE.get() {
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }
}

fn display_json() -> Value {
    let cache = DISPLAY_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((value, at)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(2) {
                return value.clone();
            }
        }
    }

    let mode = honor_devices::display::query_internal_mode();
    let (width, height, current_rate, rates) = match mode.as_ref() {
        Some(mode) => {
            let rates = honor_devices::display::normalize_refresh_rates(
                &honor_devices::display::available_refresh_rates(mode),
            );
            (mode.width, mode.height, mode.hertz, rates)
        }
        None => (0, 0, 0, Vec::new()),
    };
    let refresh_auto = store::bool_default_false(keys::REFRESH_RATE_SWITCH);
    let stored_battery = store::read_u32(keys::BATTERY_REFRESH_RATE);
    let stored_ac = store::read_u32(keys::AC_REFRESH_RATE);
    let battery_rate = stored_battery
        .or_else(|| rates.first().copied())
        .unwrap_or(current_rate);
    let ac_rate = stored_ac
        .or_else(|| rates.last().copied())
        .unwrap_or(current_rate);
    let stored_minutes = store::read_u32(keys::KEEP_AWAKE_DURATION).unwrap_or(0);
    let keep_awake_enabled = crate::keepawake::is_active();
    let keep_awake_display_minutes = if stored_minutes == 0 && !keep_awake_enabled {
        30
    } else {
        stored_minutes
    };

    let monitors: Vec<Value> = honor_devices::display::probe_external_monitors()
        .into_iter()
        .filter(|monitor| monitor.supports_brightness)
        .map(|monitor| {
            let device_mode = honor_devices::display::query_device_mode(&monitor.device_name);
            let (resolution, rate) = match device_mode {
                Some(mode) => (format!("{} × {}", mode.width, mode.height), mode.hertz),
                None => (String::new(), 0),
            };
            json!({
                "id": monitor.key,
                "name": monitor.display_name,
                "resolution": resolution,
                "rate": rate,
                "connection": monitor.device_name,
                "brightness": monitor.percent,
            })
        })
        .collect();

    let eye_care = eye_care_json();
    let color_modes_available: Vec<Value> = color::available_color_spaces()
        .into_iter()
        .map(|space| Value::String(color_space_ui_id(space).to_string()))
        .collect();
    let color_mode = color_space_ui_id(stored_color_space());
    let color_profile_missing = !honor_devices::display::is_color_profile_available();
    let screen_mode = stored_color_mode();

    let value = json!({
        "currentRate": current_rate,
        "width": width,
        "height": height,
        "bitDepth": 8,
        "supportedRates": rates,
        "refreshAuto": refresh_auto,
        "batteryRate": battery_rate,
        "acRate": ac_rate,
        "skipFullscreen": store::bool_default_true(keys::SKIP_REFRESH_RATE_IN_FULL_SCREEN),
        "keepAwake": {
            "enabled": keep_awake_enabled,
            "minutes": keep_awake_display_minutes,
            "stopOnUnplug": store::bool_default_true(keys::KEEP_AWAKE_STOP_ON_UNPLUG),
        },
        "externalMonitors": monitors,
        "externalSync": store::bool_default_false(keys::EXTERNAL_BRIGHTNESS_SYNC),
        "colorModesAvailable": color_modes_available,
        "colorMode": color_mode,
        "colorProfileMissing": color_profile_missing,
        "hdrEnabled": honor_devices::display::is_advanced_color_enabled(),
        "eyeCare": eye_care,
        "screenMode": screen_mode.as_str(),
    });
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((value.clone(), Instant::now()));
    }
    value
}

static AUDIO_CACHE: OnceLock<Mutex<Option<(Value, Instant)>>> = OnceLock::new();

fn audio_json() -> Value {
    let cache = AUDIO_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((value, at)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(2) {
                return value.clone();
            }
        }
    }
    let speaker_available = honor_audio::speakers::is_available();
    let profiles: Vec<&str> = if speaker_available {
        vec!["smart", "movie", "music", "game", "call"]
    } else {
        Vec::new()
    };
    let speaker_profile = honor_audio::speakers::current()
        .map(|profile| profile.as_str().to_ascii_lowercase())
        .unwrap_or_else(|| "smart".to_string());
    let mic_available = honor_audio::microphone::is_available();
    let mic_scene = honor_audio::microphone::read()
        .or_else(honor_audio::microphone::cached_scene)
        .map(|scene| scene.as_str().to_string())
        .unwrap_or_else(|| "Single".to_string());
    let call_noise = honor_audio::call_noise::read()
        .or_else(honor_audio::call_noise::cached_enabled)
        .unwrap_or(false);
    let value = json!({
        "speakerProfiles": profiles,
        "speakerProfile": speaker_profile,
        "micScene": if mic_available { mic_scene } else { "Single".to_string() },
        "callNoise": call_noise,
    });
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((value.clone(), Instant::now()));
    }
    value
}

fn invalidate_audio_cache() {
    if let Some(cache) = AUDIO_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn driver_service() -> &'static Mutex<crate::drivers::DriverService> {
    static SERVICE: OnceLock<Mutex<crate::drivers::DriverService>> = OnceLock::new();
    SERVICE.get_or_init(|| Mutex::new(crate::drivers::DriverService::new()))
}

fn drivers_json() -> Value {
    static INITIALIZED: OnceLock<()> = OnceLock::new();
    let Ok(mut service) = driver_service().lock() else {
        return Value::Null;
    };
    if INITIALIZED.set(()).is_ok() {
        service.refresh();
    }
    serde_json::to_value(service.state()).unwrap_or(Value::Null)
}

fn run_driver_transfer(export: bool, folder_mode: bool) -> Result<ExecResult, String> {
    use honor_platform::elevation::{run_elevated_and_wait, ElevationOutcome};
    use std::time::Duration;
    let kind = if export {
        crate::drivers::DriverTransferKind::Export
    } else {
        crate::drivers::DriverTransferKind::Import
    };
    let path = if export {
        let model = driver_service()
            .lock()
            .ok()
            .map(|service| service.state().model.clone())
            .unwrap_or_default();
        let now = {
            let st = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
            format!("{:04}{:02}{:02}", st.wYear, st.wMonth, st.wDay)
        };
        if folder_mode {
            match crate::dialogs::pick_folder("Back up drivers to folder") {
                Some(parent) => {
                    let name = crate::drivers::default_export_folder_name(&model, &now);
                    std::path::Path::new(&parent)
                        .join(name)
                        .to_string_lossy()
                        .to_string()
                }
                None => return Ok(ExecResult::Status("declined".to_string(), None)),
            }
        } else {
            let default_name = crate::drivers::default_export_file_name(&model, &now);
            match crate::dialogs::pick_save_file(
                "Back up drivers",
                &default_name,
                "ZIP archive",
                "*.zip",
            ) {
                Some(mut path) => {
                    if !path.to_ascii_lowercase().ends_with(".zip") {
                        path.push_str(".zip");
                    }
                    path
                }
                None => return Ok(ExecResult::Status("declined".to_string(), None)),
            }
        }
    } else if folder_mode {
        match crate::dialogs::pick_folder("Restore drivers from folder") {
            Some(path) => path,
            None => return Ok(ExecResult::Status("declined".to_string(), None)),
        }
    } else {
        match crate::dialogs::pick_file(
            "Restore drivers",
            "Driver package",
            "*.zip;*.inf;*.exe",
        ) {
            Some(path) => path,
            None => return Ok(ExecResult::Status("declined".to_string(), None)),
        }
    };
    {
        let mut service = driver_service().lock().map_err(|_| "Driver service lock poisoned.")?;
        service.begin_transfer(kind);
        service.update_transfer_progress_detail(5, 0, 0, None);
    }
    let exe = shell::current_exe_path().map_err(|error| error.to_string())?;
    let run_id = shell::new_guid_hex();
    let argument = if export {
        "--export-drivers"
    } else {
        "--import-drivers"
    };
    let args = vec![argument.to_string(), path.clone(), run_id.clone()];
    let started_at_nanos = crate::drivers::now_utc_nanos();
    let stop_progress = Arc::new(AtomicBool::new(false));
    let progress_watcher = {
        let stop = Arc::clone(&stop_progress);
        let watch_id = run_id.clone();
        std::thread::Builder::new()
            .name("honor-driver-progress".to_string())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(record) = crate::drivers::read_transfer_progress(&watch_id) {
                        let percent = crate::drivers::transfer_progress_percent(&record);
                        if let Ok(mut service) = driver_service().lock() {
                            if service.state().transfer_kind.is_some() {
                                service.update_transfer_progress_detail(
                                    percent,
                                    record.processed_count,
                                    record.total_count,
                                    record.current_package.clone(),
                                );
                            }
                        }
                    }
                    for _ in 0..6 {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            })
            .ok()
    };
    let outcome = run_elevated_and_wait(&exe, &args, Duration::from_secs(28 * 60));
    stop_progress.store(true, Ordering::Relaxed);
    if let Some(watcher) = progress_watcher {
        let _ = watcher.join();
    }
    let mut service = driver_service().lock().map_err(|_| "Driver service lock poisoned.")?;
    match outcome {
        Ok(ElevationOutcome::Exited { exit_code }) => {
            if let Some(transfer) = crate::drivers::read_transfer_result(
                Some(&run_id),
                started_at_nanos,
                exit_code.min(i32::MAX as u32) as i32,
            ) {
                let success = transfer.succeeded && exit_code == 0;
                let error = transfer.error.clone();
                let last = crate::drivers::last_result_from_transfer(kind, &transfer);
                service.finish_transfer(Some(last));
                if success {
                    return Ok(ExecResult::Applied(None));
                }
                return Ok(ExecResult::failed(error.unwrap_or_else(|| {
                    "The driver transfer failed.".to_string()
                })));
            }
            if exit_code == 0 {
                service.finish_transfer(Some(crate::drivers::DriverLastResult::ok(if export {
                    "drivers.result.exported"
                } else {
                    "drivers.result.imported"
                })));
                return Ok(ExecResult::Applied(None));
            }
            let message = format!("The driver transfer failed (exit code {exit_code}).");
            service.finish_transfer(Some(crate::drivers::DriverLastResult::error(
                message.clone(),
            )));
            Ok(ExecResult::failed(message))
        }
        Ok(ElevationOutcome::Declined) => {
            service.finish_transfer(Some(crate::drivers::DriverLastResult::error(
                "The elevation prompt was cancelled.",
            )));
            Ok(ExecResult::Status("declined".to_string(), None))
        }
        Ok(ElevationOutcome::Timeout) => {
            let message = "The driver transfer timed out.".to_string();
            service.finish_transfer(Some(crate::drivers::DriverLastResult::error(
                message.clone(),
            )));
            Ok(ExecResult::failed(message))
        }
        Err(error) => {
            let message = error.to_string();
            service.finish_transfer(Some(crate::drivers::DriverLastResult::error(
                message.clone(),
            )));
            Ok(ExecResult::failed(message))
        }
    }
}

fn tiles_json() -> Value {
    let stored = store::read_string(keys::OVERVIEW_TILES);
    let configured = tiles::resolve_configured(stored.as_deref());
    let ids: Vec<Value> = configured
        .iter()
        .map(|kind| Value::String(kind.id().to_string()))
        .collect();
    Value::Array(ids)
}

pub fn state_json() -> Value {
    let preferences = prefs::read_preferences();
    let snapshot = snapshot_or_default();
    let fresh_snapshot = fresh_snapshot(&snapshot);
    let fresh = fresh_snapshot.is_some();
    let sys = system::read_system();
    let device = device_json(&snapshot, fresh, &sys);
    json!({
        "revision": store::revision().max(1),
        "device": device,
        "system": system_json(&sys),
        "display": display_json(),
        "audio": audio_json(),
        "services": crate::services::services_json(),
        "settings": settings_json(&preferences),
        "tiles": tiles_json(),
        "drivers": drivers_json(),
        "capabilities": capabilities_json(),
        "sensorsFreshness": if fresh { "fresh" } else { "stale" },
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn outcome_to_status(outcome: CommandOutcome) -> (String, Option<String>) {
    match outcome {
        CommandOutcome::Applied { message } => ("applied".to_string(), message),
        CommandOutcome::Failed { message, .. } => (
            "failed".to_string(),
            Some(message.unwrap_or_else(|| "The hardware command failed.".to_string())),
        ),
        CommandOutcome::Declined => ("declined".to_string(), None),
        CommandOutcome::Busy { message, .. } => ("busy".to_string(), Some(message)),
        CommandOutcome::Unconfirmed { message, .. } => ("unconfirmed".to_string(), Some(message)),
    }
}

fn run_task(argument: &str, value: &str, long: bool) -> (String, Option<String>) {
    let outcome = if long {
        privileged::run_privileged_command_long(argument, value, Elevation::Interactive)
    } else {
        privileged::run_privileged_command_short(argument, value, Elevation::Interactive)
    };
    outcome_to_status(outcome)
}

/// Applies the keyboard backlight schedule at the hour boundaries.
pub fn check_backlight_schedule() {
    static LAST_MODE: OnceLock<Mutex<Option<&'static str>>> = OnceLock::new();
    if !store::bool_default_false(keys::BACKLIGHT_SCHEDULE_ENABLED) {
        return;
    }
    let hour = unsafe { windows::Win32::System::SystemInformation::GetLocalTime().wHour };
    let on_hour = store::read_u32(keys::BACKLIGHT_ON_HOUR).unwrap_or(18).min(23) as u16;
    let off_hour = store::read_u32(keys::BACKLIGHT_OFF_HOUR).unwrap_or(6).min(23) as u16;
    let active = if on_hour > off_hour {
        hour >= on_hour || hour < off_hour
    } else if on_hour < off_hour {
        hour >= on_hour && hour < off_hour
    } else {
        false
    };
    let desired = if active {
        store::read_enum::<CoreBacklight>(keys::BACKLIGHT_SCHEDULE_LEVEL)
            .unwrap_or(CoreBacklight::Low)
            .as_str()
    } else {
        "Off"
    };
    let cache = LAST_MODE.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return;
    };
    if *guard == Some(desired) {
        return;
    }
    *guard = Some(desired);
    drop(guard);
    let value = desired.to_string();
    let applied = std::thread::spawn(move || {
        let outcome = privileged::run_privileged_command_short(
            "--apply-keyboard-backlight",
            &value,
            Elevation::Never,
        );
        outcome.is_applied()
    })
    .join()
    .unwrap_or(false);
    if !applied {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

/// Watches the Windows light/dark mode and keeps a synced desktop wallpaper current.
pub fn check_scheduled_settings() {
    check_backlight_schedule();
    static LAST_DARK: OnceLock<Mutex<Option<bool>>> = OnceLock::new();
    if !store::bool_default_false(keys::WALLPAPER_SYNC) {
        return;
    }
    let dark = system::read_windows_theme() == "dark";
    let cache = LAST_DARK.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return;
    };
    let changed = guard.map(|previous| previous != dark).unwrap_or(false);
    if guard.is_none() || changed {
        *guard = Some(dark);
        if changed {
            apply_wallpaper_switch();
        }
    } else {
        *guard = Some(dark);
    }
}

pub fn restore_startup_settings() {
    if !store::bool_default_false(keys::STARTUP_DEFAULT_APPLIED) {
        if shell::should_enable_autostart_by_default(false, shell::has_existing_autostart_entry()) {
            let _ = shell::set_autostart_enabled(true);
        }
        store::write_bool(keys::STARTUP_DEFAULT_APPLIED, true);
    }
    if let Ok(target) = shell::current_exe_path() {
        honor_net::update::remove_update_leftovers(&target);
    }
    if store::bool_default_false(keys::WALLPAPER_SYNC) {
        let light = store::read_string(keys::WALLPAPER_LIGHT);
        let dark = store::read_string(keys::WALLPAPER_DARK);
        std::thread::spawn(move || {
            let _ = honor_devices::wallpaper::reconcile_at_startup(
                true,
                light.as_deref(),
                dark.as_deref(),
            );
        });
    }
    restore_eye_care_startup();
    if store::bool_default_false(keys::REFRESH_RATE_SWITCH) {
        apply_refresh_policy_if_enabled();
    }
    if store::bool_default_false(keys::GPU_OVERCLOCK_ENABLED)
        && gpu_overclock_xml_enabled() == Some(true)
    {
        let (default_core, default_memory) = gpu_overclock_defaults();
        let core = store::read_u32(keys::GPU_OVERCLOCK_CORE)
            .map(|value| value as i32)
            .unwrap_or(default_core);
        let memory = store::read_u32(keys::GPU_OVERCLOCK_MEMORY)
            .map(|value| value as i32)
            .unwrap_or(default_memory);
        if core > 0 || memory > 0 {
            let value = format!("{core},{memory}");
            std::thread::spawn(move || {
                let _ = privileged::run_privileged_command_short(
                    "--apply-gpu-overclock",
                    &value,
                    Elevation::Never,
                );
            });
        }
    }
}

/// Ends a one-time full charge once the charger is unplugged or after a reboot.
pub fn check_one_time_restore() {
    let Some(restore) =
        store::read_enum::<BatteryProtectionMode>(keys::ONE_TIME_FULL_CHARGE_RESTORE)
    else {
        return;
    };
    if !privileged::are_tasks_available() {
        return;
    }
    let power = system::read_power_status();
    let stamp = store::read_string(keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP);
    let rebooted = system::rebooted_since(stamp.as_deref());
    if power.ac_online && !rebooted {
        return;
    }
    log::info(&format!(
        "Ending one-time full charge (unplugged={}, rebooted={rebooted}), restoring {}",
        !power.ac_online,
        restore.as_str()
    ));
    let outcome = privileged::run_privileged_command_short(
        "--apply-battery-mode",
        restore.as_str(),
        Elevation::Never,
    );
    if outcome.is_applied()
        && store::read_enum::<BatteryProtectionMode>(keys::ONE_TIME_FULL_CHARGE_RESTORE)
            == Some(restore)
    {
        store::delete_value(keys::ONE_TIME_FULL_CHARGE_RESTORE);
        store::delete_value(keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP);
        store::write_enum(keys::BATTERY_PROTECTION, restore);
        store::write_enum(keys::PREFERRED_BATTERY_PROTECTION, restore);
    }
}

fn apply_wallpaper_switch() {
    let light = store::read_string(keys::WALLPAPER_LIGHT);
    let dark = store::read_string(keys::WALLPAPER_DARK);
    let sync = store::bool_default_false(keys::WALLPAPER_SYNC);
    if !sync {
        return;
    }
    std::thread::spawn(move || {
        let _ = honor_devices::wallpaper::switch_to_current_mode(
            false,
            true,
            light.as_deref(),
            dark.as_deref(),
        );
    });
}

fn apply_refresh_policy_if_enabled() {
    if !store::bool_default_false(keys::REFRESH_RATE_SWITCH) {
        return;
    }
    let Some(mode) = honor_devices::display::query_internal_mode() else {
        return;
    };
    let rates = honor_devices::display::normalize_refresh_rates(
        &honor_devices::display::available_refresh_rates(&mode),
    );
    let status = system::read_power_status();
    let target = honor_devices::display::resolve_policy_target(
        &rates,
        true,
        false,
        !status.ac_online,
        store::read_u32(keys::BATTERY_REFRESH_RATE),
        store::read_u32(keys::AC_REFRESH_RATE),
        store::bool_default_true(keys::SKIP_REFRESH_RATE_IN_FULL_SCREEN),
    );
    if let Some(target) = target {
        if target != mode.hertz {
            let _ = honor_devices::display::try_set_refresh_rate(&mode, target);
        }
    }
}

fn parse_audio_profile_ui(text: &str) -> Option<AudioProfile> {
    match text.trim().to_ascii_lowercase().as_str() {
        "auto" | "dynamic" | "standard" | "smart" => Some(AudioProfile::Smart),
        "movie" => Some(AudioProfile::Movie),
        "music" => Some(AudioProfile::Music),
        "game" => Some(AudioProfile::Game),
        "call" => Some(AudioProfile::Call),
        _ => AudioProfile::parse(text),
    }
}

fn value_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn value_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        Value::Number(number) => Some(number.as_i64().unwrap_or(0) != 0),
        _ => None,
    }
}

fn value_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|v| v.round() as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

enum ExecResult {
    Applied(Option<String>),
    Status(String, Option<String>),
}

impl ExecResult {
    fn failed(message: impl Into<String>) -> Self {
        Self::Status("failed".to_string(), Some(message.into()))
    }
    fn from_task((outcome, message): (String, Option<String>)) -> Self {
        if outcome == "applied" {
            Self::Applied(message)
        } else {
            Self::Status(outcome, message)
        }
    }
}

impl Backend {
    pub fn execute(&self, command: &str, value: Option<&Value>) -> Value {
        let value = value.cloned().unwrap_or(Value::Null);
        if command.starts_with("audio.") {
            invalidate_audio_cache();
        }
        let result = match self.dispatch(command, &value) {
            Ok(result) => result,
            Err(message) => ExecResult::failed(message),
        };
        let (outcome, message, revision) = match result {
            ExecResult::Applied(message) => {
                let revision = self.next_revision();
                ("applied".to_string(), message, revision)
            }
            ExecResult::Status(outcome, message) => {
                let revision = self.current_revision().max(1);
                (outcome, message, revision)
            }
        };
        // Rebuild a normalized response without borrowing a temporary status string.
        let mut response = json!({
            "outcome": outcome,
            "revision": revision,
        });
        if let Some(message) = message {
            response["message"] = Value::String(message);
        }
        response
    }

    fn dispatch(&self, command: &str, value: &Value) -> Result<ExecResult, String> {
        match command {
            // ---- power & battery ----
            "power.set_performance_mode" => {
                let text = value_string(value).ok_or("Invalid performance mode.")?;
                let mode = PerformanceMode::parse(&text).ok_or("Invalid performance mode.")?;
                let allowed = current_performance_modes();
                if !allowed.iter().any(|supported| supported.eq_ignore_ascii_case(mode.as_str())) {
                    return Ok(ExecResult::failed(
                        "This performance mode is not supported by the firmware.",
                    ));
                }
                if mode != PerformanceMode::Smart {
                    let power = system::read_power_status();
                    if let Some(reason) = performance::performance_block_reason(
                        power.ac_online,
                        power.battery_percent,
                    ) {
                        return Ok(ExecResult::failed(match reason {
                            performance::PerformanceBlockReason::AcPowerRequired => {
                                "Performance mode requires AC power."
                            }
                            performance::PerformanceBlockReason::BatteryBelowMinimum => {
                                "Battery must be at least 20% for performance mode."
                            }
                        }));
                    }
                }
                let payload = match mode {
                    PerformanceMode::Smart => "Smart",
                    PerformanceMode::Performance => "Performance",
                    PerformanceMode::Hunter => "Hunter",
                };
                let was_smart = stored_performance_mode() == PerformanceMode::Smart;
                let remember = mode != PerformanceMode::Smart && was_smart;
                if remember {
                    crate::background::remember_current_before_performance();
                }
                let result = run_task("--apply-power-unlock", payload, false);
                if result.0 == "applied" {
                    record_performance_mode_write(true, None);
                } else if result.0 != "unconfirmed" {
                    record_performance_mode_write(false, result.1.as_deref());
                }
                if result.0 == "applied" || result.0 == "unconfirmed" {
                    // HNSDK mode-dependent capabilities (fan levels) can change
                    // with the active performance mode; re-query on next state.
                    invalidate_hnsdk_probe();
                }
                if result.0 == "applied" {
                    let (performance_active, hunter_active) = mode.flags();
                    store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, performance_active);
                    store::write_bool(keys::HUNTER_MODE_ACTIVE, hunter_active);
                    store::write_optional_bool(
                        keys::PREFERRED_PERFORMANCE_MODE,
                        Some(mode == PerformanceMode::Performance),
                    );
                    store::patch_snapshot(|snapshot| {
                        snapshot.performance_mode = Some(i32::from(mode.raw()));
                    });
                    if !crate::background::sync_for_performance_mode(
                        mode != PerformanceMode::Smart,
                        "manual",
                    ) {
                        // The BIOS mode is already confirmed; keep it and let
                        // the UI show that the overlay could not be applied.
                        return Ok(ExecResult::Applied(Some(
                            "Could not apply the power mode.".to_string(),
                        )));
                    }
                } else if remember && result.0 != "unconfirmed" {
                    // The remote write did not start; drop the snapshot saved
                    // for a transition that never happened.
                    store::delete_value(keys::WINDOWS_POWER_MODE_BEFORE_PERFORMANCE);
                }
                Ok(ExecResult::from_task(result))
            }
            "power.set_battery_mode" => {
                let text = value_string(value).ok_or("Invalid battery mode.")?;
                let mode = BatteryProtectionMode::parse(&text).ok_or("Invalid battery mode.")?;
                let result = run_task("--apply-battery-mode", mode.as_str(), false);
                if result.0 == "applied" {
                    store::delete_value(keys::ONE_TIME_FULL_CHARGE_RESTORE);
                    store::delete_value(keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP);
                    store::write_enum(keys::BATTERY_PROTECTION, mode);
                    store::write_enum(keys::PREFERRED_BATTERY_PROTECTION, mode);
                }
                Ok(ExecResult::from_task(result))
            }
            "power.set_charge_once" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                if enabled {
                    let restore = store::read_enum::<BatteryProtectionMode>(
                        keys::PREFERRED_BATTERY_PROTECTION,
                    )
                    .or_else(|| {
                        store::read_enum::<BatteryProtectionMode>(keys::BATTERY_PROTECTION)
                    })
                    .filter(|mode| *mode != BatteryProtectionMode::Disabled);
                    let Some(restore) = restore else {
                        return Ok(ExecResult::failed(
                            "Select a charge limit before enabling a one-time full charge.",
                        ));
                    };
                    let result = run_task("--apply-battery-mode", "Disabled", false);
                    if result.0 == "applied" {
                        store::write_enum(keys::ONE_TIME_FULL_CHARGE_RESTORE, restore);
                        store::write_string(
                            keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP,
                            &system::current_boot_stamp(),
                        );
                        store::write_enum(keys::BATTERY_PROTECTION, BatteryProtectionMode::Disabled);
                        store::write_enum(keys::PREFERRED_BATTERY_PROTECTION, restore);
                    }
                    Ok(ExecResult::from_task(result))
                } else {
                    let restore = store::read_enum::<BatteryProtectionMode>(
                        keys::ONE_TIME_FULL_CHARGE_RESTORE,
                    )
                    .or_else(|| {
                        store::read_enum::<BatteryProtectionMode>(
                            keys::PREFERRED_BATTERY_PROTECTION,
                        )
                    })
                    .unwrap_or(BatteryProtectionMode::Disabled);
                    let result = run_task("--apply-battery-mode", restore.as_str(), false);
                    if result.0 == "applied" {
                        store::delete_value(keys::ONE_TIME_FULL_CHARGE_RESTORE);
                        store::delete_value(keys::ONE_TIME_FULL_CHARGE_BOOT_STAMP);
                        store::write_enum(keys::BATTERY_PROTECTION, restore);
                        store::write_enum(keys::PREFERRED_BATTERY_PROTECTION, restore);
                    }
                    Ok(ExecResult::from_task(result))
                }
            }
            "power.set_gpu_mode" => {
                let text = value_string(value).ok_or("Invalid graphics mode.")?;
                let mode = match text.trim().to_ascii_lowercase().as_str() {
                    "integrated" | "igpu" | "0" => GpuMode::Integrated,
                    "discrete" | "dgpu" | "1" => GpuMode::Discrete,
                    "hybrid" | "2" => GpuMode::Hybrid,
                    _ => return Ok(ExecResult::failed("Invalid graphics mode.")),
                };
                match gpu::set_gpu_mode(mode) {
                    Ok(confirmed) => {
                        hardware::remember_gpu_mode_pending(confirmed);
                        if let Some(cache) = GPU_MODE_CACHE.get() {
                            if let Ok(mut guard) = cache.lock() {
                                *guard = Some((confirmed, Instant::now()));
                            }
                        }
                        Ok(ExecResult::Applied(None))
                    }
                    Err(error) => Ok(ExecResult::failed(error)),
                }
            }
            "power.set_fan_noise" => {
                let text = value_string(value).ok_or("Invalid fan noise mode.")?;
                let mode = honor_core::fan::FanNoiseMode::parse(&text)
                    .ok_or("Invalid fan noise mode.")?;
                let result = run_task("--apply-noise-mode", mode.as_str(), false);
                if result.0 == "applied" {
                    let raw = match mode {
                        honor_core::fan::FanNoiseMode::Quiet => 1,
                        honor_core::fan::FanNoiseMode::Standard => 2,
                        honor_core::fan::FanNoiseMode::Noisy => 3,
                    };
                    store::write_i32(keys::FAN_NOISE_MODE, raw);
                }
                Ok(ExecResult::from_task(result))
            }
            "power.set_fan_level" => {
                let level = value_i64(value).ok_or("Invalid fan level.")?;
                let result = run_task("--apply-fan-level", &level.to_string(), false);
                if result.0 == "applied" {
                    store::write_i32(keys::FAN_LEVEL, level as i32);
                }
                Ok(ExecResult::from_task(result))
            }
            "power.set_cpu_limits" => {
                let object = value.as_object().ok_or("Invalid CPU limits.")?;
                let pl1 = object.get("pl1").and_then(value_i64).ok_or("Missing PL1.")?;
                let pl2 = object.get("pl2").and_then(value_i64).ok_or("Missing PL2.")?;
                let tau = object.get("tau").and_then(value_i64).ok_or("Missing Tau.")?;
                let tcc = object.get("tcc").and_then(value_i64).ok_or("Missing TCC.")?;
                let payload = format!("{pl1},{pl2},{tau},{tcc}");
                let result = run_task("--apply-cpu-power-limits", &payload, false);
                if result.0 == "applied" {
                    store::write_string(keys::CPU_POWER_TUNING_VALUES, &payload);
                }
                Ok(ExecResult::from_task(result))
            }
            "power.set_gpu_overclock" => {
                let object = value.as_object().ok_or("Invalid overclock settings.")?;
                let enabled = object.get("enabled").and_then(value_bool).unwrap_or(false);
                let core = object.get("core").and_then(value_i64).unwrap_or(0).clamp(0, 200);
                let memory = object
                    .get("memory")
                    .and_then(value_i64)
                    .unwrap_or(0)
                    .clamp(0, 400);
                let (target_core, target_memory) = if enabled { (core, memory) } else { (0, 0) };
                let payload = format!("{target_core},{target_memory}");
                let result = run_task("--apply-gpu-overclock", &payload, false);
                if result.0 == "applied" {
                    store::write_bool(keys::GPU_OVERCLOCK_ENABLED, enabled);
                    if core > 0 || memory > 0 {
                        store::write_i32(keys::GPU_OVERCLOCK_CORE, core as i32);
                        store::write_i32(keys::GPU_OVERCLOCK_MEMORY, memory as i32);
                    }
                }
                Ok(ExecResult::from_task(result))
            }
            "power.set_windows_power_mode" => {
                let text = value_string(value).ok_or("Invalid power mode.")?;
                let mode = WindowsPowerMode::parse(&text).ok_or("Invalid power mode.")?;
                match system::set_windows_power_mode(mode) {
                    Ok(()) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error)),
                }
            }
            "power.set_power_auto_switch" => {
                match value {
                    Value::Bool(enabled) => {
                        store::write_bool(keys::WINDOWS_POWER_MODE_AUTO_SWITCH, *enabled);
                    }
                    Value::Object(object) => {
                        if let Some(enabled) = object.get("enabled").and_then(value_bool) {
                            store::write_bool(keys::WINDOWS_POWER_MODE_AUTO_SWITCH, enabled);
                        }
                        if let Some(mode) = object
                            .get("batteryMode")
                            .and_then(value_string)
                            .and_then(|text| WindowsPowerMode::parse(&text))
                        {
                            store::write_enum(keys::WINDOWS_POWER_MODE_ON_BATTERY, mode);
                        }
                        if let Some(mode) = object
                            .get("acMode")
                            .and_then(value_string)
                            .and_then(|text| WindowsPowerMode::parse(&text))
                        {
                            store::write_enum(keys::WINDOWS_POWER_MODE_ON_AC, mode);
                        }
                    }
                    _ => return Ok(ExecResult::failed("Invalid value.")),
                }
                Ok(ExecResult::Applied(None))
            }
            "power.set_alerts" => {
                let object = value.as_object().ok_or("Invalid alert settings.")?;
                if let Some(flag) = object.get("lowBattery").and_then(value_bool) {
                    store::write_bool(keys::LOW_BATTERY_ALERT_ENABLED, flag);
                }
                if let Some(threshold) = object.get("lowBatteryThreshold").and_then(value_i64) {
                    store::write_u32(
                        keys::LOW_BATTERY_ALERT_PERCENT,
                        threshold.clamp(1, 100) as u32,
                    );
                }
                if let Some(flag) = object.get("lowCharger").and_then(value_bool) {
                    store::write_bool(keys::LOW_POWER_CHARGER_ALERT_ENABLED, flag);
                }
                Ok(ExecResult::Applied(None))
            }
            "power.set_lid_open_power_on" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                let result = run_task("--apply-lid-open-power-on", &enabled.to_string(), false);
                if result.0 == "applied" {
                    store::write_bool(keys::LID_OPEN_POWER_ON, enabled);
                    store::write_bool(keys::LID_OPEN_POWER_ON_SUPPORTED, true);
                }
                Ok(ExecResult::from_task(result))
            }
            "power.export_battery_report" => {
                let path = shell::local_data_dir().join("battery-report.html");
                let result = run_task(
                    "--write-battery-report",
                    &path.to_string_lossy(),
                    false,
                );
                match result {
                    (outcome, _message) if outcome == "applied" => Ok(ExecResult::Applied(Some(
                        path.to_string_lossy().to_string(),
                    ))),
                    other => Ok(ExecResult::from_task(other)),
                }
            }

            // ---- keyboard ----
            "keyboard.set_backlight" => {
                let text = value_string(value).ok_or("Invalid backlight level.")?;
                let level = CoreBacklight::parse(&text).ok_or("Invalid backlight level.")?;
                let result = run_task("--apply-keyboard-backlight", level.as_str(), false);
                if result.0 == "applied" {
                    store::write_enum(keys::KEYBOARD_BACKLIGHT, level);
                    store::write_enum(keys::PREFERRED_KEYBOARD_BACKLIGHT, level);
                }
                Ok(ExecResult::from_task(result))
            }
            "keyboard.set_backlight_timeout" => {
                let seconds = value_i64(value).ok_or("Invalid timeout.")?;
                let clamped = seconds.clamp(0, 65535) as u16;
                let result = run_task("--apply-keyboard-backlight-timeout", &clamped.to_string(), false);
                if result.0 == "applied" {
                    store::write_u32(keys::KEYBOARD_BACKLIGHT_TIMEOUT, u32::from(clamped));
                }
                Ok(ExecResult::from_task(result))
            }
            "keyboard.set_backlight_schedule" => {
                let object = value.as_object().ok_or("Invalid schedule.")?;
                if let Some(enabled) = object.get("enabled").and_then(value_bool) {
                    store::write_bool(keys::BACKLIGHT_SCHEDULE_ENABLED, enabled);
                }
                if let Some(hour) = object
                    .get("start")
                    .and_then(value_string)
                    .and_then(|text| parse_hhmm_hour(&text))
                {
                    store::write_u32(keys::BACKLIGHT_ON_HOUR, u32::from(hour));
                }
                if let Some(hour) = object
                    .get("end")
                    .and_then(value_string)
                    .and_then(|text| parse_hhmm_hour(&text))
                {
                    store::write_u32(keys::BACKLIGHT_OFF_HOUR, u32::from(hour));
                }
                if let Some(level) = object
                    .get("level")
                    .and_then(value_string)
                    .and_then(|text| CoreBacklight::parse(&text))
                {
                    store::write_enum(keys::BACKLIGHT_SCHEDULE_LEVEL, level);
                }
                Ok(ExecResult::Applied(None))
            }
            "keyboard.set_fn_lock" => {
                let text = value_string(value).ok_or("Invalid value.")?;
                let mode = CoreFnLock::parse(&text).ok_or("Invalid Fn lock mode.")?;
                let result = run_task("--apply-fn-lock", mode.as_str(), false);
                if result.0 == "applied" {
                    store::write_enum(keys::FN_LOCK, mode);
                    store::write_enum(keys::PREFERRED_FN_LOCK, mode);
                }
                Ok(ExecResult::from_task(result))
            }
            "keyboard.set_hotkey" => {
                let object = value.as_object().ok_or("Invalid hotkey.")?;
                let key = object
                    .get("key")
                    .and_then(value_string)
                    .and_then(|text| honor_core::settings::HotkeyKey::parse(&text))
                    .ok_or("Unknown hotkey.")?;
                let action = object
                    .get("action")
                    .and_then(value_string)
                    .and_then(|text| honor_core::settings::HotkeyAction::parse(&text))
                    .ok_or("Unknown hotkey action.")?;
                store::write_string(
                    &honor_core::settings::hotkey_binding_key(key),
                    action.as_str(),
                );
                Ok(ExecResult::Applied(None))
            }
            "keyboard.set_win_key_lock" => {
                let text = value_string(value).ok_or("Invalid value.")?;
                let mode = honor_core::settings::WinKeyLockMode::parse(&text)
                    .ok_or("Invalid Windows key lock mode.")?;
                match crate::hooks::set_mode(mode) {
                    Ok(()) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error)),
                }
            }
            "keyboard.set_ctrl_win_toggle" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                match crate::hooks::set_toggle_shortcut(enabled) {
                    Ok(()) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error)),
                }
            }

            // ---- touchpad & touchscreen ----
            "touchpad.set_pressure" => {
                let text = value_string(value).ok_or("Invalid pressure level.")?;
                let level = honor_core::settings::TouchpadPressureSensitivity::parse(&text)
                    .ok_or("Invalid pressure level.")?;
                if crate::devices::touchpad_force_pad_device().is_none() {
                    return Ok(ExecResult::failed("The touchpad pressure control is not available."));
                };
                let link = crate::devices::touchpad_link();
                match link.send(0x01, level.raw() as u8) {
                    Ok(()) => {
                        store::write_enum(keys::TOUCHPAD_PRESSURE, level);
                        Ok(ExecResult::Applied(None))
                    }
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "touchpad.set_haptics" => {
                let text = value_string(value).ok_or("Invalid haptics level.")?;
                let level = honor_core::settings::TouchpadHapticsLevel::parse(&text)
                    .ok_or("Invalid haptics level.")?;
                if crate::devices::touchpad_force_pad_device().is_none() {
                    return Ok(ExecResult::failed("The touchpad haptics control is not available."));
                }
                let link = crate::devices::touchpad_link();
                match link.send(0x02, level.raw() as u8) {
                    Ok(()) => {
                        store::write_enum(keys::TOUCHPAD_HAPTICS, level);
                        Ok(ExecResult::Applied(None))
                    }
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "touchpad.set_gesture" => {
                let object = value.as_object().ok_or("Invalid gesture setting.")?;
                let gesture_name = object
                    .get("gesture")
                    .and_then(value_string)
                    .ok_or("Missing gesture.")?;
                let gesture = match gesture_name.as_str() {
                    "brightness" => honor_core::settings::TouchpadEdgeGesture::Brightness,
                    "volume" => honor_core::settings::TouchpadEdgeGesture::Volume,
                    "controlCenter" => honor_core::settings::TouchpadEdgeGesture::ControlCenter,
                    "windowCorners" => honor_core::settings::TouchpadEdgeGesture::WindowCorners,
                    _ => return Ok(ExecResult::failed("Unknown gesture.")),
                };
                let enabled = object.get("enabled").and_then(value_bool).unwrap_or(false);
                if !crate::devices::gesture_supported(gesture) {
                    return Ok(ExecResult::failed("This gesture is not supported by the touchpad."));
                }
                let link = crate::devices::touchpad_link();
                match link.send(gesture.raw() as u8, u8::from(enabled)) {
                    Ok(()) => {
                        let key = honor_core::settings::touchpad_edge_gesture_key(gesture);
                        store::write_bool(&key, enabled);
                        Ok(ExecResult::Applied(None))
                    }
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "touchpad.set_touchscreen" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                let result = run_task(
                    "--apply-touchscreen-off",
                    &(!enabled).to_string(),
                    false,
                );
                Ok(ExecResult::from_task(result))
            }

            // ---- audio ----
            "audio.set_speaker_profile" => {
                let text = value_string(value).ok_or("Invalid speaker profile.")?;
                let profile = parse_audio_profile_ui(&text).ok_or("Invalid speaker profile.")?;
                match honor_audio::speakers::write_direct(profile) {
                    honor_audio::SpeakerWriteStatus::Applied => Ok(ExecResult::Applied(None)),
                    honor_audio::SpeakerWriteStatus::NeedsElevation => {
                        Ok(ExecResult::from_task(run_task(
                            "--apply-audio-profile",
                            profile.as_str(),
                            false,
                        )))
                    }
                    honor_audio::SpeakerWriteStatus::Unsupported => {
                        Ok(ExecResult::failed("The audio driver is not available."))
                    }
                    honor_audio::SpeakerWriteStatus::Failed => {
                        Ok(ExecResult::failed("Could not apply the audio profile."))
                    }
                }
            }
            "audio.set_mic_scene" => {
                let text = value_string(value).ok_or("Invalid microphone scene.")?;
                let scene = MicrophoneScene::parse(&text).ok_or("Invalid microphone scene.")?;
                match honor_audio::microphone::write_direct(scene) {
                    honor_audio::MicrophoneWriteStatus::Applied => Ok(ExecResult::Applied(None)),
                    honor_audio::MicrophoneWriteStatus::NeedsElevation => {
                        Ok(ExecResult::from_task(run_task(
                            "--apply-microphone-scene",
                            scene.as_str(),
                            false,
                        )))
                    }
                    honor_audio::MicrophoneWriteStatus::Unsupported => {
                        Ok(ExecResult::failed("The microphone driver is not available."))
                    }
                    honor_audio::MicrophoneWriteStatus::Failed => {
                        Ok(ExecResult::failed("The driver did not accept the microphone mode."))
                    }
                }
            }
            "audio.set_call_noise" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                match honor_audio::call_noise::write_direct(enabled) {
                    honor_audio::CallNoiseReductionWriteStatus::Applied => {
                        Ok(ExecResult::Applied(None))
                    }
                    honor_audio::CallNoiseReductionWriteStatus::Unsupported => {
                        Ok(ExecResult::failed(
                            "The current output device does not support call noise reduction.",
                        ))
                    }
                    _ => Ok(ExecResult::failed(
                        "The driver did not accept the call noise reduction setting.",
                    )),
                }
            }

            // ---- display & eye care ----
            "eyecare.set_enabled" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                store::write_bool(keys::EYE_CARE_ENABLED, enabled);
                invalidate_display_cache();
                match sync_eye_care_tone(true) {
                    Ok(_) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "eyecare.set_temperature" => {
                let raw = value_i64(value).ok_or("Invalid temperature.")?;
                let preset = if raw <= 40 {
                    EyeCareTemperature::Cool
                } else if raw >= 70 {
                    EyeCareTemperature::Warm
                } else {
                    EyeCareTemperature::Standard
                };
                store::write_enum(keys::EYE_CARE_TEMPERATURE, preset);
                invalidate_display_cache();
                if !store::bool_default_false(keys::EYE_CARE_ENABLED) {
                    return Ok(ExecResult::Applied(None));
                }
                match sync_eye_care_tone(true) {
                    Ok(_) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "eyecare.set_preset" => {
                let text = value_string(value).ok_or("Invalid preset.")?;
                let preset = EyeCareTemperature::parse(&text).ok_or("Invalid preset.")?;
                store::write_enum(keys::EYE_CARE_TEMPERATURE, preset);
                invalidate_display_cache();
                if !store::bool_default_false(keys::EYE_CARE_ENABLED) {
                    return Ok(ExecResult::Applied(None));
                }
                match sync_eye_care_tone(true) {
                    Ok(_) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "eyecare.set_natural_light" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                if enabled && !eyecare::is_natural_light_supported() {
                    return Ok(ExecResult::failed(
                        "This display does not support natural light.",
                    ));
                }
                store::write_bool(keys::EYE_CARE_NATURAL_LIGHT, enabled);
                if enabled {
                    if let Err(error) = sync_natural_light_rhythm(true, true) {
                        store::write_bool(keys::EYE_CARE_NATURAL_LIGHT, false);
                        stop_natural_light_rhythm();
                        invalidate_display_cache();
                        return Ok(ExecResult::failed(error));
                    }
                } else {
                    stop_natural_light_rhythm();
                }
                invalidate_display_cache();
                Ok(ExecResult::Applied(None))
            }
            "eyecare.set_schedule" => {
                let object = value.as_object().ok_or("Invalid schedule.")?;
                let mode_text = object
                    .get("mode")
                    .and_then(value_string)
                    .unwrap_or_else(|| "off".to_string());
                let mode = EyeCareScheduleMode::parse(&mode_text)
                    .ok_or("Invalid schedule mode.")?;
                let start = object
                    .get("start")
                    .and_then(value_string)
                    .and_then(|text| parse_hhmm_hour(&text));
                let end = object
                    .get("end")
                    .and_then(value_string)
                    .and_then(|text| parse_hhmm_hour(&text));
                write_eye_care_schedule(mode, start, end);
                invalidate_eye_care_hour_cache();
                invalidate_display_cache();
                match sync_eye_care_and_color(false) {
                    Ok(()) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error)),
                }
            }
            "eyecare.set_screen_mode" => {
                let text = value_string(value).ok_or("Invalid value.")?;
                let mode = EyeCareColorMode::parse(&text).ok_or("Invalid screen mode.")?;
                if mode != EyeCareColorMode::Off && !color::is_screen_mode_supported() {
                    return Ok(ExecResult::failed(
                        "This display does not support screen modes on this graphics card.",
                    ));
                }
                let space = stored_color_space();
                let pipeline_available =
                    color::is_color_pipeline_supported() || color::has_color_pipeline_backup();
                if pipeline_available {
                    let outcome =
                        if mode == EyeCareColorMode::Off && space == EyeCareColorSpace::Native {
                            color::restore_native_color_pipeline()
                        } else {
                            color::apply_color_pipeline(space, mode).map(|_| ())
                        };
                    if let Err(error) = outcome {
                        return Ok(ExecResult::failed(error.to_string()));
                    }
                    set_last_color_pipeline(Some((space, mode)));
                }
                store::write_enum(keys::EYE_CARE_COLOR_MODE, mode);
                invalidate_display_cache();
                match sync_eye_care_tone(true) {
                    Ok(_) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "display.set_color_mode" => {
                let text = value_string(value).ok_or("Invalid colour mode.")?;
                let space = color_space_from_ui_id(&text).ok_or("Invalid colour mode.")?;
                if !color::is_color_pipeline_supported()
                    || (space != EyeCareColorSpace::Native
                        && !color::color_space_is_supported(space))
                {
                    return Ok(ExecResult::failed(
                        "Colour modes are not available on this graphics card.",
                    ));
                }
                let screen_mode = stored_color_mode();
                let outcome = if space == EyeCareColorSpace::Native
                    && screen_mode == EyeCareColorMode::Off
                {
                    color::restore_native_color_pipeline().map(|_| ())
                } else {
                    color::apply_color_pipeline(space, screen_mode).map(|_| ())
                };
                if let Err(error) = outcome {
                    return Ok(ExecResult::failed(error.to_string()));
                }
                store::write_enum(keys::EYE_CARE_COLOR_SPACE, space);
                set_last_color_pipeline(Some((space, screen_mode)));
                invalidate_display_cache();
                Ok(ExecResult::Applied(None))
            }
            "display.restore_color_profile" => {
                if !honor_devices::display::is_color_profile_available() {
                    return Ok(ExecResult::failed(
                        "The factory colour profile is missing. Restore it from BIOS in HONOR PC Manager first.",
                    ));
                }
                match color::restore_native_color_pipeline() {
                    Ok(()) => {
                        set_last_color_pipeline(Some((
                            EyeCareColorSpace::Native,
                            EyeCareColorMode::Off,
                        )));
                        invalidate_display_cache();
                        Ok(ExecResult::Applied(None))
                    }
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "display.set_refresh_rate" => {
                let hertz = value_i64(value).ok_or("Invalid refresh rate.")?;
                if hertz <= 0 {
                    return Ok(ExecResult::failed("Invalid refresh rate."));
                }
                let Some(mode) = honor_devices::display::query_internal_mode() else {
                    return Ok(ExecResult::failed("The internal display was not found."));
                };
                if honor_devices::display::try_set_refresh_rate(&mode, hertz as u32) {
                    Ok(ExecResult::Applied(None))
                } else {
                    Ok(ExecResult::failed("The display rejected the refresh rate."))
                }
            }
            "display.set_refresh_rules" => {
                let object = value.as_object().ok_or("Invalid refresh rules.")?;
                if let Some(auto) = object.get("auto").and_then(value_bool) {
                    store::write_bool(keys::REFRESH_RATE_SWITCH, auto);
                }
                if let Some(rate) = object.get("batteryRate").and_then(value_i64) {
                    store::write_u32(keys::BATTERY_REFRESH_RATE, rate.max(0) as u32);
                }
                if let Some(rate) = object.get("acRate").and_then(value_i64) {
                    store::write_u32(keys::AC_REFRESH_RATE, rate.max(0) as u32);
                }
                if let Some(skip) = object.get("skipFullscreen").and_then(value_bool) {
                    store::write_bool(keys::SKIP_REFRESH_RATE_IN_FULL_SCREEN, skip);
                }
                Ok(ExecResult::Applied(None))
            }
            "display.set_keep_awake" => {
                let object = value.as_object().ok_or("Invalid keep awake settings.")?;
                let enabled = object.get("enabled").and_then(value_bool).unwrap_or(false);
                let minutes = object.get("minutes").and_then(value_i64).unwrap_or(0).clamp(0, 600);
                store::write_u32(keys::KEEP_AWAKE_DURATION, minutes as u32);
                if let Some(stop) = object.get("stopOnUnplug").and_then(value_bool) {
                    store::write_bool(keys::KEEP_AWAKE_STOP_ON_UNPLUG, stop);
                }
                crate::keepawake::apply(enabled, minutes as u32);
                Ok(ExecResult::Applied(None))
            }
            "display.set_external_brightness" => {
                let object = value.as_object().ok_or("Invalid brightness setting.")?;
                let id = object
                    .get("id")
                    .and_then(value_string)
                    .ok_or("Missing monitor id.")?;
                let brightness = object
                    .get("brightness")
                    .and_then(value_i64)
                    .ok_or("Missing brightness.")?
                    .clamp(0, 100) as i32;
                let Some(monitor) = honor_devices::display::probe_external_monitors()
                    .into_iter()
                    .find(|monitor| monitor.key == id)
                else {
                    return Ok(ExecResult::failed("Monitor is no longer connected."));
                };
                let result = honor_devices::display::try_set_external_brightness(
                    &monitor.device_name,
                    monitor.physical_index,
                    brightness,
                );
                if result.success {
                    Ok(ExecResult::Applied(None))
                } else {
                    Ok(ExecResult::failed(
                        result
                            .error
                            .unwrap_or_else(|| "Monitor rejected the brightness change.".to_string()),
                    ))
                }
            }
            "display.set_external_sync" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                store::write_bool(keys::EXTERNAL_BRIGHTNESS_SYNC, enabled);
                Ok(ExecResult::Applied(None))
            }

            // ---- settings ----
            "settings.set_theme" => {
                let text = value_string(value).ok_or("Invalid theme.")?;
                let mode = parse_ui_theme(&text).ok_or("Invalid theme.")?;
                store::write_enum(keys::THEME_MODE, mode);
                Ok(ExecResult::Applied(None))
            }
            "settings.set_language" => {
                let text = value_string(value).ok_or("Invalid language.")?;
                let language = parse_ui_language(&text).ok_or("Invalid language.")?;
                store::write_enum(keys::INTERFACE_LANGUAGE, language);
                Ok(ExecResult::Applied(None))
            }
            "settings.set_windows_theme" => {
                let text = value_string(value).ok_or("Invalid theme.")?;
                match system::set_windows_theme(&text) {
                    Ok(()) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error)),
                }
            }
            "settings.choose_wallpaper" => {
                let object = value.as_object().ok_or("Invalid wallpaper request.")?;
                let dark = object.get("dark").and_then(value_bool).unwrap_or(false);
                let Some(path) = crate::dialogs::pick_file(
                    if dark { "Choose dark wallpaper" } else { "Choose light wallpaper" },
                    "Images",
                    "*.png;*.jpg;*.jpeg;*.bmp;*.webp",
                ) else {
                    return Ok(ExecResult::Status("declined".to_string(), None));
                };
                let key = if dark { keys::WALLPAPER_DARK } else { keys::WALLPAPER_LIGHT };
                store::write_string(key, &path);
                store::write_bool(keys::WALLPAPER_SYNC, true);
                apply_wallpaper_switch();
                Ok(ExecResult::Applied(Some(path)))
            }
            "settings.set_wallpaper" => {
                let object = value.as_object().ok_or("Invalid wallpaper request.")?;
                let dark = object.get("dark").and_then(value_bool).unwrap_or(false);
                let key = if dark { keys::WALLPAPER_DARK } else { keys::WALLPAPER_LIGHT };
                if object.get("clear").and_then(value_bool).unwrap_or(false) {
                    store::delete_value(key);
                } else if let Some(path) = object.get("path").and_then(value_string) {
                    store::write_string(key, &path);
                }
                apply_wallpaper_switch();
                Ok(ExecResult::Applied(None))
            }
            "settings.set_placement" => {
                let text = value_string(value).ok_or("Invalid placement.")?;
                let placement = parse_ui_placement(&text).ok_or("Invalid placement.")?;
                store::write_enum(keys::CONTROL_PANEL_PLACEMENT, placement);
                Ok(ExecResult::Applied(None))
            }
            "settings.set_startup" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                shell::set_autostart_enabled(enabled)
                    .map_err(|error| format!("Could not update startup: {error}"))?;
                store::write_bool(keys::STARTUP_DEFAULT_APPLIED, true);
                Ok(ExecResult::Applied(None))
            }
            "settings.set_notifications" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                store::write_bool(keys::NOTIFICATIONS_ENABLED, enabled);
                Ok(ExecResult::Applied(None))
            }
            "settings.rebind_privileged_task" => {
                use honor_platform::elevation::{run_elevated_and_wait, ElevationOutcome};
                if privileged::inspect_task().state == PrivilegedTaskState::Ready {
                    return Ok(ExecResult::Applied(None));
                }
                let exe = shell::current_exe_path().map_err(|error| error.to_string())?;
                let args = vec!["--install-privileged-tasks".to_string()];
                match run_elevated_and_wait(&exe, &args, Duration::from_secs(300)) {
                    Ok(ElevationOutcome::Exited { exit_code: 0 }) => {
                        privileged::invalidate_task_cache();
                        invalidate_task_status_cache();
                        Ok(ExecResult::Applied(None))
                    }
                    Ok(ElevationOutcome::Declined) => {
                        Ok(ExecResult::Status("declined".to_string(), None))
                    }
                    Ok(ElevationOutcome::Exited { exit_code }) => Ok(ExecResult::failed(format!(
                        "Could not register the privileged task (exit code {exit_code})."
                    ))),
                    Ok(ElevationOutcome::Timeout) => {
                        Ok(ExecResult::failed("Registering the privileged task timed out."))
                    }
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "services.set_honor_services" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                let result = run_task(
                    "--apply-honor-services",
                    &enabled.to_string(),
                    true,
                );
                crate::services::invalidate_state_cache();
                Ok(ExecResult::from_task(result))
            }
            "services.set_qianxin" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                let result = run_task(
                    "--apply-honor-security-sdk",
                    &enabled.to_string(),
                    true,
                );
                crate::services::invalidate_state_cache();
                Ok(ExecResult::from_task(result))
            }
            "services.set_hardware_hotkeys" => {
                let enabled = value_bool(value).ok_or("Invalid value.")?;
                store::write_bool(keys::FUNCTION_HOTKEYS_ENABLED, enabled);
                Ok(ExecResult::Applied(None))
            }
            // ---- drivers & BIOS ----
            "drivers.refresh" => {
                let mut service = driver_service()
                    .lock()
                    .map_err(|_| "Driver service lock poisoned.".to_string())?;
                service.refresh();
                Ok(ExecResult::Applied(None))
            }
            "drivers.check_updates" => {
                let mut service = driver_service()
                    .lock()
                    .map_err(|_| "Driver service lock poisoned.".to_string())?;
                let outcome = service.check_updates();
                if outcome.platform_succeeded
                    || outcome.is_complete
                    || outcome.all_components_answered
                    || outcome.update_count > 0
                {
                    Ok(ExecResult::Applied(None))
                } else {
                    Ok(ExecResult::failed(
                        "Could not reach the HONOR update service.",
                    ))
                }
            }
            "drivers.download" => {
                let id = value
                    .as_object()
                    .and_then(|object| object.get("id"))
                    .and_then(value_string)
                    .ok_or("Missing driver id.")?;
                let mut service = driver_service()
                    .lock()
                    .map_err(|_| "Driver service lock poisoned.".to_string())?;
                match service.download_entry(&id) {
                    Ok(_) => Ok(ExecResult::Applied(None)),
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            "drivers.export" => run_driver_transfer(true, false),
            "drivers.export_folder" => run_driver_transfer(true, true),
            "drivers.import" => run_driver_transfer(false, false),
            "drivers.import_folder" => run_driver_transfer(false, true),
            "tiles.set" => {
                let list: Vec<String> = match value {
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                    Value::String(text) => text
                        .split(',')
                        .map(|part| part.trim().to_string())
                        .filter(|part| !part.is_empty())
                        .collect(),
                    _ => return Ok(ExecResult::failed("Invalid tiles.")),
                };
                let mut parsed: Vec<tiles::OverviewTileKind> = Vec::new();
                for id in list {
                    if parsed.len() >= tiles::MAX_TILES {
                        break;
                    }
                    if let Some(kind) = tiles::OverviewTileKind::from_id(id.trim()) {
                        if !parsed.contains(&kind) {
                            parsed.push(kind);
                        }
                    }
                }
                store::write_string(keys::OVERVIEW_TILES, &tiles::serialize(&parsed));
                Ok(ExecResult::Applied(None))
            }
            "settings.run_self_test" => {
                let value = run_self_test();
                Ok(ExecResult::Applied(Some(
                    value
                        .get("reportPath")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                )))
            }
            "settings.copy_self_test_report" => {
                let path = self_test_report_path();
                let text = std::fs::read_to_string(&path)
                    .map_err(|_| "Run the self-test first.".to_string())?;
                use std::io::Write;
                if let Ok(mut child) = std::process::Command::new("clip.exe")
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                {
                    if let Some(stdin) = child.stdin.as_mut() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    let _ = child.wait();
                    Ok(ExecResult::Applied(None))
                } else {
                    Ok(ExecResult::failed("Could not copy the self-test report."))
                }
            }
            "settings.open_self_test_report" => {
                let path = self_test_report_path();
                if !path.is_file() {
                    return Ok(ExecResult::failed("Run the self-test first."));
                }
                let _ = std::process::Command::new("explorer.exe")
                    .arg(format!("/select,{}", path.to_string_lossy()))
                    .spawn();
                Ok(ExecResult::Applied(None))
            }
            "settings.check_update" => match crate::updater_bridge::check_update() {
                Ok(message) => Ok(ExecResult::Applied(message)),
                Err(message) => Ok(ExecResult::failed(message)),
            },
            "settings.install_update" => match crate::updater_bridge::install_update() {
                Ok(message) => Ok(ExecResult::Applied(message)),
                Err(message) => Ok(ExecResult::failed(message)),
            },
            "settings.open_releases" => {
                let _ = std::process::Command::new("explorer.exe")
                    .arg(honor_net::update::RELEASES_PAGE_URL)
                    .spawn();
                Ok(ExecResult::Applied(None))
            }
            "settings.cleanup_and_exit" => {
                use honor_platform::elevation::{run_elevated_and_wait, ElevationOutcome};
                log::info("Cleanup and exit requested from control panel");
                let exe = shell::current_exe_path().map_err(|error| error.to_string())?;
                let args = vec!["--remove-privileged-task".to_string()];
                match run_elevated_and_wait(&exe, &args, Duration::from_secs(120)) {
                    Ok(ElevationOutcome::Exited { exit_code: 0 }) => {
                        privileged::invalidate_task_cache();
                        invalidate_task_status_cache();
                        Ok(ExecResult::Status(
                            "applied".to_string(),
                            Some("cleanup-exit".to_string()),
                        ))
                    }
                    Ok(ElevationOutcome::Declined) => {
                        Ok(ExecResult::Status("declined".to_string(), None))
                    }
                    Ok(ElevationOutcome::Exited { exit_code }) => Ok(ExecResult::failed(format!(
                        "Could not remove the privileged task (exit code {exit_code})."
                    ))),
                    Ok(ElevationOutcome::Timeout) => {
                        Ok(ExecResult::failed("Removing the privileged task timed out."))
                    }
                    Err(error) => Ok(ExecResult::failed(error.to_string())),
                }
            }
            _ => Ok(ExecResult::failed(format!(
                "Command is not wired in the Rust backend yet: {command}"
            ))),
        }
    }
}

static GPU_MODE_CACHE: OnceLock<Mutex<Option<(GpuMode, Instant)>>> = OnceLock::new();

pub fn init_gpu_cache() {
    let _ = GPU_MODE_CACHE.get_or_init(|| Mutex::new(None));
}

#[allow(dead_code)]
fn _anchor(_: AudioProfile, _: MicrophoneScene, _: CoreGpuMode, _: performance::PerformanceMode) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_ui_ids_round_trip() {
        let expected = [
            (EyeCareColorSpace::Native, "native"),
            (EyeCareColorSpace::Srgb, "srgb"),
            (EyeCareColorSpace::P3, "p3"),
            (EyeCareColorSpace::CinemaD65, "cinema_d65"),
            (EyeCareColorSpace::CinemaDci, "cinema_dci"),
            (EyeCareColorSpace::GraphicDesign, "graphic_design"),
            (EyeCareColorSpace::Hdtv, "hdtv"),
            (EyeCareColorSpace::Sdtv, "sdtv"),
            (EyeCareColorSpace::Sdtv9300, "sdtv_9300"),
            (EyeCareColorSpace::SdtvPal, "sdtv_pal"),
            (EyeCareColorSpace::PhotographyPrinting, "photo_print"),
            (EyeCareColorSpace::GamePro, "game_pro"),
            (EyeCareColorSpace::MagicP3, "magic_p3"),
            (EyeCareColorSpace::MagicVivid, "magic_vivid"),
        ];
        for (space, id) in expected {
            assert_eq!(color_space_ui_id(space), id);
            assert_eq!(color_space_from_ui_id(id), Some(space));
        }
        assert_eq!(color_space_from_ui_id(" SRGB "), Some(EyeCareColorSpace::Srgb));
        assert_eq!(color_space_from_ui_id("unknown"), None);
    }

    #[test]
    fn schedule_mode_resolution_keeps_legacy_bool() {
        assert_eq!(EyeCareScheduleMode::parse("off"), Some(EyeCareScheduleMode::Off));
        assert_eq!(EyeCareScheduleMode::parse("SUN"), Some(EyeCareScheduleMode::Sun));
        assert_eq!(EyeCareScheduleMode::parse(" Custom "), Some(EyeCareScheduleMode::Custom));
        assert_eq!(EyeCareScheduleMode::parse("other"), None);
        assert_eq!(EyeCareScheduleMode::Sun.as_str(), "sun");

        assert_eq!(resolve_schedule_mode(None, false), EyeCareScheduleMode::Off);
        assert_eq!(
            resolve_schedule_mode(None, true),
            EyeCareScheduleMode::Custom
        );
        assert_eq!(
            resolve_schedule_mode(Some("sun"), true),
            EyeCareScheduleMode::Sun
        );
        assert_eq!(
            resolve_schedule_mode(Some("custom"), true),
            EyeCareScheduleMode::Custom
        );
        assert_eq!(
            resolve_schedule_mode(Some("off"), false),
            EyeCareScheduleMode::Off
        );
        assert_eq!(
            resolve_schedule_mode(Some("bogus"), true),
            EyeCareScheduleMode::Custom
        );
        assert_eq!(
            resolve_schedule_mode(Some("bogus"), false),
            EyeCareScheduleMode::Off
        );
    }

    #[test]
    fn performance_modes_follow_bios_and_sdk_flags() {
        let bios_absent = honor_platform::sensors::BiosProbe {
            interface: Some(false),
            ..Default::default()
        };
        assert!(supported_performance_modes(&HnProbe::default(), &bios_absent, false).is_empty());

        let bios_ok = honor_platform::sensors::BiosProbe {
            interface: Some(true),
            performance_mode: Some(true),
            performance_mode_raw: Some(1),
            ..Default::default()
        };
        assert_eq!(
            supported_performance_modes(&HnProbe::default(), &bios_ok, true),
            vec!["Smart", "Performance"]
        );

        let sdk = HnProbe {
            available: true,
            mode_flags_available: true,
            high_performance_mode: true,
            hunter_mode: true,
            ..Default::default()
        };
        assert_eq!(
            supported_performance_modes(&sdk, &bios_ok, true),
            vec!["Smart", "Performance", "Hunter"]
        );

        let hunter_only = HnProbe {
            available: true,
            mode_flags_available: true,
            high_performance_mode: false,
            hunter_mode: true,
            ..Default::default()
        };
        assert_eq!(
            supported_performance_modes(&hunter_only, &bios_ok, true),
            vec!["Smart", "Hunter"]
        );

        let legacy_bios = honor_platform::sensors::BiosProbe {
            performance_mode_raw: Some(3),
            ..bios_ok.clone()
        };
        assert_eq!(
            supported_performance_modes(&HnProbe::default(), &legacy_bios, true),
            vec!["Smart", "Performance", "Hunter"]
        );

        let legacy_sdk = HnProbe {
            available: true,
            mode_flags_available: false,
            ..Default::default()
        };
        assert_eq!(
            supported_performance_modes(&legacy_sdk, &legacy_bios, true),
            vec!["Smart", "Performance", "Hunter"]
        );
    }

    #[test]
    fn hnsdk_probe_cache_requires_current_version() {
        let value = json!({
            "version": 1,
            "available": true,
            "fanLevel": true
        });
        assert!(parse_hnsdk_probe(&value).is_none());

        let value = json!({
            "version": 3,
            "available": true,
            "fanLevel": false,
            "fanLevelEnable": true,
            "fanLevelMax": 0,
            "highPerformanceMode": true,
            "hunterMode": true,
            "modeFlagsAvailable": true,
            "cpuLimits": true,
            "gpuOverclock": false,
            "supportMode": 0
        });
        let parsed = parse_hnsdk_probe(&value).expect("v3 probe");
        assert!(!parsed.fan_level);
        assert!(parsed.fan_level_enable);
        assert_eq!(parsed.fan_level_max, 0);
        assert!(parsed.high_performance_mode);
        assert!(parsed.hunter_mode);
    }

    #[test]
    fn capability_snapshot_invalidates_on_fingerprint_change() {
        let snapshot = CapabilitySnapshot::new("A~1~X~Y".to_string(), 100);
        assert_eq!(snapshot.version, CAPABILITY_SNAPSHOT_VERSION);
        assert_eq!(snapshot.fingerprint, "A~1~X~Y");
        let json = serde_json::to_value(&snapshot).expect("snapshot serializes");
        assert_eq!(json["fingerprint"], "A~1~X~Y");
        assert_eq!(json["version"], CAPABILITY_SNAPSHOT_VERSION);
        assert_eq!(normalize_identity_part("  "), "UNKNOWN");
        assert_eq!(normalize_identity_part("To be filled by O.E.M."), "UNKNOWN");
        assert_eq!(normalize_identity_part(" nwb2-g "), "NWB2-G");
    }

    #[test]
    fn capability_snapshot_distinguishes_transient_and_complete() {
        let empty = honor_platform::sensors::BiosProbe::default();
        assert!(!bios_probe_is_complete(&empty));
        let missing = honor_platform::sensors::BiosProbe {
            interface: Some(false),
            ..Default::default()
        };
        assert!(bios_probe_is_complete(&missing));
        let complete = honor_platform::sensors::BiosProbe {
            interface: Some(true),
            performance_mode: Some(true),
            performance_mode_raw: Some(1),
            battery_thresholds: Some(true),
            backlight_mode: Some(true),
            backlight_timeout: Some(true),
            fn_lock: Some(true),
            lid_open_power_on: Some(true),
            fan_read: Some(true),
            temperature_read: Some(true),
            fan_indices: 2,
        };
        assert!(bios_probe_is_complete(&complete));
        let transient = BiosSnapshotRecord {
            probe: empty,
            checked_at: 1_000,
            last_attempt_at: 1_000,
            complete: false,
        };
        assert!(bios_snapshot_valid(&transient, 1_020));
        assert!(!bios_snapshot_valid(&transient, 1_031));
        let stable = BiosSnapshotRecord {
            probe: complete,
            checked_at: 1_000,
            last_attempt_at: 1_000,
            complete: true,
        };
        assert!(bios_snapshot_valid(&stable, 1_000 + BIOS_PROBE_TTL_SECONDS - 1));
        assert!(!bios_snapshot_valid(&stable, 1_000 + BIOS_PROBE_TTL_SECONDS));
    }

    #[test]
    fn self_test_status_counts_cover_six_states() {
        let mut counts = SelfTestCounts::default();
        for status in [
            SelfTestStatus::Supported,
            SelfTestStatus::Unsupported,
            SelfTestStatus::NotPresent,
            SelfTestStatus::Unavailable,
            SelfTestStatus::Unverified,
            SelfTestStatus::Attention,
        ] {
            counts.record(status);
        }
        assert_eq!(counts.supported, 1);
        assert_eq!(counts.unsupported, 1);
        assert_eq!(counts.not_present, 1);
        assert_eq!(counts.unavailable, 1);
        assert_eq!(counts.unverified, 1);
        assert_eq!(counts.attention, 1);
    }

    #[test]
    fn schedule_hours_use_sun_window_and_clamp_custom() {
        assert_eq!(
            schedule_hours_for(EyeCareScheduleMode::Sun, Some(9), Some(17)),
            (19, 7)
        );
        assert_eq!(
            schedule_hours_for(EyeCareScheduleMode::Custom, Some(21), Some(7)),
            (21, 7)
        );
        assert_eq!(
            schedule_hours_for(EyeCareScheduleMode::Custom, None, None),
            (19, 7)
        );
        assert_eq!(
            schedule_hours_for(EyeCareScheduleMode::Off, Some(6), Some(23)),
            (6, 23)
        );
        assert_eq!(
            schedule_hours_for(EyeCareScheduleMode::Custom, Some(99), Some(50)),
            (23, 23)
        );
    }
}

//! Display subsystem: topology, advanced colour, gamma ramps, external monitor
//! DDC/CI brightness, internal WMI brightness, refresh rates, ICC profiles and
//! factory calibration tables.
//!
//! Pure math/protocol helpers live at the top level and are covered by unit
//! tests; Win32 and COM calls are isolated in the `platform` helper
//! functions below them.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum DisplayError {
    #[error("Win32 error {code}: {message}")]
    Win32 { code: u32, message: String },
    #[error("display configuration error (code {0})")]
    DisplayConfig(i32),
    #[error("{0}")]
    Message(String),
}

// ===========================================================================
// Display topology (QueryDisplayConfig)
// ===========================================================================

pub const QUERY_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
const MAX_PATHS: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayPath {
    pub source_device_name: String,
    pub friendly_name: String,
    pub output_technology: u32,
    pub is_internal: bool,
    pub is_clone: bool,
    /// Adapter LUID of the source path.
    pub adapter_low: u32,
    pub adapter_high: i32,
    pub source_id: u32,
    pub target_id: u32,
}

/// True for the built-in laptop panel output technologies.
pub fn is_internal_output(technology: u32) -> bool {
    matches!(technology, 0x8000_0000 | 11 | 13 | 6)
}

/// Returns the active display paths (targets available on the active topology).
pub fn query_active_paths() -> Vec<DisplayPath> {
    match try_query_active_paths() {
        Ok(paths) => paths,
        Err(_) => Vec::new(),
    }
}

/// Finds the first active internal path, if any.
pub fn find_internal_path() -> Option<DisplayPath> {
    query_active_paths().into_iter().find(|path| path.is_internal)
}

#[cfg(windows)]
pub fn try_query_active_paths() -> Result<Vec<DisplayPath>, DisplayError> {
    let raw = platform::query_raw_paths()?;
    let mut source_counts: std::collections::HashMap<(u32, i32, u32), usize> =
        std::collections::HashMap::new();
    for path in &raw {
        if !path.target_available {
            continue;
        }
        *source_counts
            .entry((
                path.source_adapter_low,
                path.source_adapter_high,
                path.source_id,
            ))
            .or_insert(0) += 1;
    }

    let mut result = Vec::with_capacity(raw.len());
    for path in raw {
        if !path.target_available {
            continue;
        }
        let source_name = platform::read_source_device_name(
            platform::Luid {
                low: path.source_adapter_low,
                high: path.source_adapter_high,
            },
            path.source_id,
        );
        if source_name.is_empty() {
            continue;
        }
        let friendly_name = platform::read_target_friendly_name(
            platform::Luid {
                low: path.target_adapter_low,
                high: path.target_adapter_high,
            },
            path.target_id,
        );
        let is_clone = source_counts
            .get(&(
                path.source_adapter_low,
                path.source_adapter_high,
                path.source_id,
            ))
            .copied()
            .unwrap_or(0)
            > 1;
        result.push(DisplayPath {
            source_device_name: source_name,
            friendly_name,
            output_technology: path.output_technology,
            is_internal: is_internal_output(path.output_technology),
            is_clone,
            adapter_low: path.source_adapter_low,
            adapter_high: path.source_adapter_high,
            source_id: path.source_id,
            target_id: path.target_id,
        });
    }
    Ok(result)
}

#[cfg(not(windows))]
pub fn try_query_active_paths() -> Result<Vec<DisplayPath>, DisplayError> {
    Ok(Vec::new())
}

// ===========================================================================
// Advanced colour (HDR / ACM)
// ===========================================================================

const ADVANCED_COLOR_ENABLED_FLAG: u32 = 0x0000_0002;

/// Pure classification of the `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO` bitfield.
pub fn advanced_color_enabled_from_value(value: u32) -> bool {
    value & ADVANCED_COLOR_ENABLED_FLAG != 0
}

pub fn is_advanced_color_enabled() -> bool {
    matches!(try_is_advanced_color_enabled(), Ok(true))
}

/// Queries whether Windows composes the internal panel in an advanced colour mode
/// (HDR or automatic colour management). Any query failure answers "not enabled",
/// matching the C# behaviour where readback remains authoritative.
#[cfg(windows)]
pub fn try_is_advanced_color_enabled() -> Result<bool, DisplayError> {
    let paths = try_query_active_paths()?;
    if let Some(internal) = paths.iter().find(|path| path.is_internal) {
        return platform::query_advanced_color_enabled(
            platform::Luid {
                low: internal.adapter_low,
                high: internal.adapter_high,
            },
            internal.target_id,
        );
    }

    // No internal path identified: fall back to checking every active target.
    let mut queried = 0;
    let mut succeeded = 0;
    let mut last_failure = 0;
    for path in &paths {
        // The C# fallback checks every active path; do the same.
        queried += 1;
        match platform::query_advanced_color_enabled(
            platform::Luid {
                low: path.adapter_low,
                high: path.adapter_high,
            },
            path.target_id,
        ) {
            Ok(enabled) => {
                succeeded += 1;
                if enabled {
                    return Ok(true);
                }
            }
            Err(DisplayError::DisplayConfig(code)) => last_failure = code,
            Err(error) => return Err(error),
        }
    }
    if queried > 0 && succeeded == 0 {
        return Err(DisplayError::DisplayConfig(last_failure));
    }
    Ok(false)
}

#[cfg(not(windows))]
pub fn try_is_advanced_color_enabled() -> Result<bool, DisplayError> {
    Ok(false)
}

// ===========================================================================
// Gamma ramp
// ===========================================================================

pub const GAMMA_ENTRIES: usize = 256;
pub const GAMMA_VALUES: usize = GAMMA_ENTRIES * 3;
/// Two neighbouring steps of a 10-bit ramp in the 16-bit space.
pub const GAMMA_TOLERANCE: i32 = 2 * 65535 / 1023;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GammaRampOutcome {
    Applied,
    Unsupported,
    WriteFailed,
    NoDisplay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GammaRampResult {
    pub outcome: GammaRampOutcome,
    pub displays: i32,
}

/// Builds the per-channel identity curve scaled by the given channel factors.
pub fn build_gamma_curve(red: f64, green: f64, blue: f64) -> Vec<u16> {
    let mut curve = vec![0u16; GAMMA_VALUES];
    let scale = |value: f64| -> u16 {
        (value.clamp(0.0, 1.0) * 65535.0).round_ties_even() as u16
    };
    for i in 0..GAMMA_ENTRIES {
        let level = i as f64 / (GAMMA_ENTRIES - 1) as f64;
        curve[i] = scale(level * red);
        curve[GAMMA_ENTRIES + i] = scale(level * green);
        curve[GAMMA_ENTRIES * 2 + i] = scale(level * blue);
    }
    curve
}

pub fn classify_gamma_apply_result(
    total_devices: i32,
    write_failures: i32,
    verified: i32,
) -> GammaRampOutcome {
    if total_devices <= 0 {
        return GammaRampOutcome::NoDisplay;
    }
    if write_failures > 0 {
        return GammaRampOutcome::WriteFailed;
    }
    if verified == total_devices {
        GammaRampOutcome::Applied
    } else {
        GammaRampOutcome::Unsupported
    }
}

/// Pure readback comparison with the 10-bit quantisation tolerance.
pub fn gamma_ramp_matches(readback: &[u16], expected: &[u16]) -> bool {
    if readback.len() != expected.len() {
        return false;
    }
    readback
        .iter()
        .zip(expected)
        .all(|(&actual, &wanted)| (actual as i32 - wanted as i32).abs() <= GAMMA_TOLERANCE)
}

#[cfg(windows)]
fn gamma_captured() -> &'static Mutex<std::collections::HashMap<String, Vec<u16>>> {
    use std::sync::OnceLock;
    static CAPTURED: OnceLock<Mutex<std::collections::HashMap<String, Vec<u16>>>> = OnceLock::new();
    CAPTURED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
fn gamma_key(device: &str) -> String {
    device.to_ascii_uppercase()
}

/// Writes the curve to every active display and verifies it by readback.
/// On any write or verification failure all displays written in this pass are
/// rolled back to the original curve captured before the first write.
#[cfg(windows)]
pub fn apply_gamma_ramp(curve: &[u16]) -> GammaRampResult {
    if curve.len() != GAMMA_VALUES {
        return GammaRampResult {
            outcome: GammaRampOutcome::WriteFailed,
            displays: 0,
        };
    }
    let Ok(mut captured) = gamma_captured().lock() else {
        return GammaRampResult {
            outcome: GammaRampOutcome::WriteFailed,
            displays: 0,
        };
    };
    let devices = platform::active_display_devices();
    if devices.is_empty() {
        return GammaRampResult {
            outcome: GammaRampOutcome::NoDisplay,
            displays: 0,
        };
    }

    let mut written_devices = Vec::new();
    let mut write_failures = 0;
    let mut verified = 0;
    for device in &devices {
        let Some(dc) = platform::create_display_dc(device) else {
            write_failures += 1;
            continue;
        };
        let key = gamma_key(device);
        let mut write_ok = true;
        if !captured.contains_key(&key) {
            let mut original = vec![0u16; GAMMA_VALUES];
            if platform::get_device_gamma_ramp(dc, &mut original) {
                captured.insert(key.clone(), original);
            } else {
                write_failures += 1;
                write_ok = false;
            }
        }
        if write_ok {
            if platform::set_device_gamma_ramp(dc, curve) {
                written_devices.push(device.clone());
                let mut readback = vec![0u16; GAMMA_VALUES];
                if platform::get_device_gamma_ramp(dc, &mut readback)
                    && gamma_ramp_matches(&readback, curve)
                {
                    verified += 1;
                }
            } else {
                write_failures += 1;
            }
        }
        platform::delete_dc(dc);
    }

    let outcome = classify_gamma_apply_result(
        devices.len() as i32,
        write_failures,
        verified,
    );
    if outcome != GammaRampOutcome::Applied && !written_devices.is_empty() {
        for device in &written_devices {
            restore_gamma_device_locked(&mut captured, device);
        }
        return GammaRampResult {
            outcome,
            displays: 0,
        };
    }
    GammaRampResult {
        outcome,
        displays: if outcome == GammaRampOutcome::Applied {
            verified
        } else {
            0
        },
    }
}

#[cfg(windows)]
fn restore_gamma_device_locked(
    captured: &mut std::collections::HashMap<String, Vec<u16>>,
    device: &str,
) -> bool {
    let key = gamma_key(device);
    let Some(original) = captured.get(&key).cloned() else {
        return true;
    };
    let Some(dc) = platform::create_display_dc(device) else {
        return false;
    };
    let ok = platform::set_device_gamma_ramp(dc, &original);
    platform::delete_dc(dc);
    if ok {
        captured.remove(&key);
        true
    } else {
        false
    }
}

/// Puts each active display back to the curve captured before the first apply.
#[cfg(windows)]
pub fn restore_gamma_ramp() -> bool {
    let Ok(mut captured) = gamma_captured().lock() else {
        return false;
    };
    let mut all_restored = true;
    for device in platform::active_display_devices() {
        if !captured.contains_key(&gamma_key(&device)) {
            continue;
        }
        if !restore_gamma_device_locked(&mut captured, &device) {
            all_restored = false;
        }
    }
    all_restored
}

#[cfg(windows)]
pub fn probe_gamma_ramp_read_support() -> (usize, usize) {
    let devices = platform::active_display_devices();
    if devices.is_empty() {
        return (0, 0);
    }
    let mut readable = 0;
    let mut curve = vec![0u16; GAMMA_VALUES];
    for device in &devices {
        let Some(dc) = platform::create_display_dc(device) else {
            continue;
        };
        if platform::get_device_gamma_ramp(dc, &mut curve) {
            readable += 1;
        }
        platform::delete_dc(dc);
    }
    (devices.len(), readable)
}

// ===========================================================================
// External monitor brightness (DDC/CI via dxva2)
// ===========================================================================

pub const MCCAPS_BRIGHTNESS: u32 = 0x0000_0002;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorSnapshot {
    pub key: String,
    pub display_name: String,
    pub device_name: String,
    pub physical_index: i32,
    pub supports_brightness: bool,
    pub min: u32,
    pub max: u32,
    pub percent: i32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrightnessSetResult {
    pub success: bool,
    pub applied_percent: i32,
    pub error: Option<String>,
}

pub fn brightness_to_percent(current: u32, min: u32, max: u32) -> i32 {
    if max <= min {
        return 0;
    }
    let ratio = (current.saturating_sub(min)) as f64 / (max - min) as f64;
    (ratio * 100.0).round_ties_even().clamp(0.0, 100.0) as i32
}

pub fn brightness_from_percent(percent: i32, min: u32, max: u32) -> u32 {
    if max <= min {
        return min;
    }
    let ratio = percent.clamp(0, 100) as f64 / 100.0;
    min + (ratio * (max - min) as f64).round_ties_even() as u32
}

/// DDC/CI readback acceptance: allow a 3 % rounding window or one raw step on
/// coarse-range monitors (for example 0..10).
pub fn is_brightness_readback_accepted(
    requested_percent: i32,
    actual_raw: u32,
    min: u32,
    max: u32,
) -> bool {
    if max <= min {
        return false;
    }
    let expected_raw = brightness_from_percent(requested_percent, min, max);
    let actual_percent = brightness_to_percent(actual_raw, min, max);
    if (actual_percent - requested_percent).abs() <= 3 {
        return true;
    }
    let step_diff = actual_raw.abs_diff(expected_raw);
    step_diff <= 1
}

fn resolve_monitor_name(friendly_name: &str, description: Option<&str>) -> String {
    let friendly = friendly_name.trim();
    if !friendly.is_empty() {
        return friendly.to_string();
    }
    if let Some(description) = description {
        let cleaned = description.trim();
        if !cleaned.is_empty()
            && !cleaned.eq_ignore_ascii_case("Generic PnP Monitor")
            && cleaned != "通用即插即用监视器"
        {
            return cleaned.to_string();
        }
    }
    "External display".to_string()
}

#[cfg(windows)]
pub fn probe_external_monitors() -> Vec<MonitorSnapshot> {
    let active_paths = query_active_paths();
    let monitors = platform::enum_monitor_handles();
    if monitors.is_empty() {
        return Vec::new();
    }

    let mut results = Vec::new();
    for (handle, device_name) in monitors {
        let source_paths: Vec<&DisplayPath> = active_paths
            .iter()
            .filter(|path| {
                path.source_device_name
                    .eq_ignore_ascii_case(&device_name)
            })
            .collect();
        if !source_paths.is_empty() && source_paths.iter().all(|path| path.is_internal) {
            continue;
        }
        let external_paths: Vec<&&DisplayPath> = source_paths
            .iter()
            .filter(|path| !path.is_internal)
            .collect();
        if external_paths.is_empty() {
            continue;
        }

        let count = match platform::physical_monitor_count(handle) {
            Ok(count) if count > 0 => count,
            _ => continue,
        };
        let physicals = match platform::physical_monitors(handle, count) {
            Some(physicals) => physicals,
            None => continue,
        };

        let has_internal = source_paths.iter().any(|path| path.is_internal);
        for (index, physical) in physicals.iter().enumerate() {
            let hint_index = if external_paths.len() == physicals.len() {
                index
            } else {
                index.min(external_paths.len() - 1)
            };
            let path_hint = external_paths[hint_index];
            let description = platform::physical_monitor_description(physical);
            let name = resolve_monitor_name(&path_hint.friendly_name, Some(&description));
            let key = format!("{device_name}#{index}:{name}");
            let physical_handle = platform::physical_monitor_handle(physical);

            match platform::monitor_capabilities(physical_handle) {
                Err(error_code) => {
                    if has_internal
                        && physicals.len() > external_paths.len()
                        && index == 0
                    {
                        continue;
                    }
                    results.push(MonitorSnapshot {
                        key,
                        display_name: name,
                        device_name: device_name.clone(),
                        physical_index: index as i32,
                        supports_brightness: false,
                        min: 0,
                        max: 100,
                        percent: 0,
                        error: Some(crate::win::error_message(error_code)),
                    });
                    continue;
                }
                Ok(caps) => {
                    if caps & MCCAPS_BRIGHTNESS == 0 {
                        results.push(MonitorSnapshot {
                            key,
                            display_name: name,
                            device_name: device_name.clone(),
                            physical_index: index as i32,
                            supports_brightness: false,
                            min: 0,
                            max: 100,
                            percent: 0,
                            error: None,
                        });
                        continue;
                    }
                }
            }

            match platform::monitor_brightness(physical_handle) {
                Ok((min, current, max)) => {
                    let percent = brightness_to_percent(current, min, max);
                    results.push(MonitorSnapshot {
                        key,
                        display_name: name,
                        device_name: device_name.clone(),
                        physical_index: index as i32,
                        supports_brightness: true,
                        min,
                        max,
                        percent,
                        error: None,
                    });
                }
                Err(error_code) => {
                    results.push(MonitorSnapshot {
                        key,
                        display_name: name,
                        device_name: device_name.clone(),
                        physical_index: index as i32,
                        supports_brightness: false,
                        min: 0,
                        max: 100,
                        percent: 0,
                        error: Some(crate::win::error_message(error_code)),
                    });
                }
            }
        }
        platform::destroy_physical_monitors(physicals);
    }
    results
}

#[cfg(not(windows))]
pub fn probe_external_monitors() -> Vec<MonitorSnapshot> {
    Vec::new()
}

/// Reads a monitor, writes the requested percentage and retries the readback a
/// few times because docks and monitors apply DDC/CI asynchronously.
#[cfg(windows)]
pub fn try_set_external_brightness(
    device_name: &str,
    physical_index: i32,
    percent: i32,
) -> BrightnessSetResult {
    let clamped = percent.clamp(0, 100);
    let failure = |error: &str| BrightnessSetResult {
        success: false,
        applied_percent: clamped,
        error: Some(error.to_string()),
    };
    for (handle, name) in platform::enum_monitor_handles() {
        if !name.eq_ignore_ascii_case(device_name) {
            continue;
        }
        let count = match platform::physical_monitor_count(handle) {
            Ok(count) if physical_index >= 0 && (physical_index as u32) < count => count,
            _ => return failure("Monitor is no longer connected."),
        };
        let physicals = match platform::physical_monitors(handle, count) {
            Some(physicals) => physicals,
            None => {
                return failure(&crate::win::error_message(crate::win::last_error_code()));
            }
        };
        let physical = &physicals[physical_index as usize];
        let physical_handle = platform::physical_monitor_handle(physical);
        let range = match platform::monitor_brightness(physical_handle) {
            Ok((min, _, max)) if max > min => (min, max),
            _ => {
                platform::destroy_physical_monitors(physicals);
                return failure("Monitor did not report brightness range.");
            }
        };
        let raw = brightness_from_percent(clamped, range.0, range.1);
        match platform::set_monitor_brightness(physical_handle, raw) {
            Ok(()) => {}
            Err(error_code) => {
                platform::destroy_physical_monitors(physicals);
                return failure(&crate::win::error_message(error_code));
            }
        }

        let mut actual_percent = clamped;
        let mut verified_readback = false;
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(80));
            }
            if let Ok((rb_min, rb_current, rb_max)) =
                platform::monitor_brightness(physical_handle)
            {
                if rb_max > rb_min {
                    verified_readback = true;
                    actual_percent = brightness_to_percent(rb_current, rb_min, rb_max);
                    if is_brightness_readback_accepted(
                        clamped,
                        rb_current,
                        rb_min,
                        rb_max,
                    ) {
                        platform::destroy_physical_monitors(physicals);
                        return BrightnessSetResult {
                            success: true,
                            applied_percent: actual_percent,
                            error: None,
                        };
                    }
                }
            }
        }
        platform::destroy_physical_monitors(physicals);
        let message = if verified_readback {
            "Monitor rejected DDC/CI brightness."
        } else {
            "Monitor did not verify DDC/CI brightness."
        };
        return BrightnessSetResult {
            success: false,
            applied_percent: actual_percent,
            error: Some(message.to_string()),
        };
    }
    failure("Monitor handle not found.")
}

#[cfg(not(windows))]
pub fn try_set_external_brightness(
    _device_name: &str,
    _physical_index: i32,
    percent: i32,
) -> BrightnessSetResult {
    BrightnessSetResult {
        success: false,
        applied_percent: percent.clamp(0, 100),
        error: Some("Monitor handle not found.".to_string()),
    }
}

// ===========================================================================
// Internal panel brightness through WMI (WmiMonitorBrightness)
// ===========================================================================

/// Internal panel brightness via `root\WMI` (`WmiMonitorBrightness` /
/// `WmiMonitorBrightnessMethods`). Every call runs on a dedicated MTA worker
/// thread that caches the COM objects, mirroring the C# static cache.
pub struct BrightnessController;

impl BrightnessController {
    /// Current brightness percentage, or `None` when no panel reports one.
    pub fn read() -> Option<i32> {
        #[cfg(windows)]
        {
            platform::wmi_brightness_read()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Sets an absolute brightness percentage. `true` when at least one method
    /// invocation reported success.
    pub fn set(level: i32) -> bool {
        #[cfg(windows)]
        {
            platform::wmi_brightness_set(level)
        }
        #[cfg(not(windows))]
        {
            let _ = level;
            false
        }
    }

    /// Changes brightness by `delta` and returns the new percentage, or `None`
    /// when the monitor is unavailable (the C# `-1` result).
    pub fn change(delta: i32) -> Option<i32> {
        #[cfg(windows)]
        {
            platform::wmi_brightness_change(delta)
        }
        #[cfg(not(windows))]
        {
            let _ = delta;
            None
        }
    }
}

// ===========================================================================
// Refresh rate
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMode {
    pub device_name: String,
    pub width: u32,
    pub height: u32,
    pub hertz: u32,
}

/// Drops NTSC-truncated twins (59→60, 119→120, 143/164/239 alongside
/// 144/165/240) while keeping distinct panel rates intact.
pub fn normalize_refresh_rates(raw_rates: &[u32]) -> Vec<u32> {
    let mut sorted: Vec<u32> = raw_rates.iter().copied().filter(|&r| r > 0).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::with_capacity(sorted.len());
    for &rate in &sorted {
        // Fold only known NTSC-truncated twins (e.g. 59/60, 119/120), never
        // distinct adjacent video rates such as 24p and 25p.
        if matches!(rate, 59 | 119 | 143 | 164 | 239)
            && sorted.binary_search(&(rate + 1)).is_ok()
        {
            continue;
        }
        result.push(rate);
    }
    result
}

/// Nearest supported refresh rate, preferring the smaller distance; ties keep
/// the first (lower) rate, matching the C# loop.
pub fn nearest_refresh_rate(available: &[u32], desired: u32) -> Option<u32> {
    let first = *available.first()?;
    let mut best = first;
    for &rate in available {
        let rate_diff = (rate as i64 - desired as i64).abs();
        let best_diff = (best as i64 - desired as i64).abs();
        if rate_diff < best_diff {
            best = rate;
        }
    }
    Some(best)
}

/// Resolves the target rate for the current power source.
pub fn resolve_refresh_rate(
    available: &[u32],
    switch_enabled: bool,
    single_display: bool,
    allow_multi_display: bool,
    on_battery: bool,
    stored_battery_rate: Option<u32>,
    stored_ac_rate: Option<u32>,
    skip_full_screen: bool,
    is_full_screen: bool,
) -> Option<u32> {
    if !switch_enabled {
        return None;
    }
    if !allow_multi_display && !single_display {
        return None;
    }
    if available.is_empty() {
        return None;
    }
    let target = if on_battery {
        stored_battery_rate.unwrap_or_else(|| available.first().copied().unwrap_or(0))
    } else {
        stored_ac_rate.unwrap_or_else(|| available.last().copied().unwrap_or(0))
    };
    if target == 0 {
        return None;
    }
    if skip_full_screen && is_full_screen {
        return None;
    }
    Some(target)
}

pub fn is_single_display() -> bool {
    #[cfg(windows)]
    {
        match find_internal_path() {
            Some(internal) if !internal.is_clone => {
                match platform::single_display_device() {
                    Some(only) => only.eq_ignore_ascii_case(&internal.source_device_name),
                    None => false,
                }
            }
            _ => false,
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Current mode of the internal panel, or `None` when inactive or cloned.
pub fn query_internal_mode() -> Option<DisplayMode> {
    let path = find_internal_path()?;
    if path.is_clone {
        return None;
    }
    query_device_mode(&path.source_device_name)
}

pub fn query_device_mode(device: &str) -> Option<DisplayMode> {
    #[cfg(windows)]
    {
        platform::query_device_mode(device)
    }
    #[cfg(not(windows))]
    {
        let _ = device;
        None
    }
}

pub fn available_refresh_rates(mode: &DisplayMode) -> Vec<u32> {
    #[cfg(windows)]
    {
        platform::available_refresh_rates(mode)
    }
    #[cfg(not(windows))]
    {
        let _ = mode;
        Vec::new()
    }
}

/// Switches the rate within the current resolution and verifies the result by
/// reading the mode back.
pub fn try_set_refresh_rate(mode: &DisplayMode, hertz: u32) -> bool {
    #[cfg(windows)]
    {
        platform::try_set_refresh_rate(mode, hertz)
    }
    #[cfg(not(windows))]
    {
        let _ = (mode, hertz);
        false
    }
}

/// Whether a full-screen D3D application or presentation mode is on screen.
pub fn is_full_screen_application() -> bool {
    #[cfg(windows)]
    {
        platform::is_full_screen_application()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Full policy evaluation mirroring `RefreshRatePolicy.Target`.
pub fn resolve_policy_target(
    available: &[u32],
    switch_enabled: bool,
    allow_multi_display: bool,
    on_battery: bool,
    stored_battery_rate: Option<u32>,
    stored_ac_rate: Option<u32>,
    skip_full_screen: bool,
) -> Option<u32> {
    let single = is_single_display();
    let full_screen = if skip_full_screen && allow_multi_display {
        is_full_screen_application()
    } else if skip_full_screen && single {
        is_full_screen_application()
    } else {
        false
    };
    resolve_refresh_rate(
        available,
        switch_enabled,
        single,
        allow_multi_display,
        on_battery,
        stored_battery_rate,
        stored_ac_rate,
        skip_full_screen,
        full_screen,
    )
}

// ===========================================================================
// ICC colour profile and panel primaries
// ===========================================================================

pub type Matrix3 = [[f64; 3]; 3];

pub const NATIVE_PROFILE: &str = "HonorNative.icc";

/// Windows colour directory from `GetColorDirectoryW` (usually
/// `%SystemRoot%\System32\spool\drivers\color`), resolved at runtime so a
/// relocated Windows installation still finds ICC profiles.
pub fn color_directory_path() -> &'static str {
    static DIRECTORY: OnceLock<String> = OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            #[cfg(windows)]
            {
                use windows::core::PWSTR;
                use windows::Win32::UI::ColorSystem::GetColorDirectoryW;
                let mut size = 0u32;
                unsafe {
                    let _ = GetColorDirectoryW(windows::core::PCWSTR::null(), None, &mut size);
                }
                if size > 0 {
                    let mut buffer = vec![0u16; size as usize + 1];
                    if unsafe {
                        GetColorDirectoryW(
                            windows::core::PCWSTR::null(),
                            Some(PWSTR(buffer.as_mut_ptr())),
                            &mut size,
                        )
                    }
                    .as_bool()
                    {
                        let len = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
                        let path = String::from_utf16_lossy(&buffer[..len]);
                        if !path.trim().is_empty() {
                            return path;
                        }
                    }
                }
            }
            let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            format!(r"{system_root}\System32\spool\drivers\color")
        })
        .as_str()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IccHeader {
    pub declared_size: u32,
    pub tag_count: u32,
}

fn read_u32_be(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_fixed16(bytes: &[u8], offset: usize) -> f64 {
    read_u32_be(bytes, offset) as i32 as f64 / 65536.0
}

/// Pure ICC header consistency checks used before trusting tag offsets.
pub fn parse_icc_header(bytes: &[u8]) -> Option<IccHeader> {
    if bytes.len() < 132 {
        return None;
    }
    let declared_size = read_u32_be(bytes, 0);
    let tag_count = read_u32_be(bytes, 128);
    if declared_size < 132 || declared_size as usize > bytes.len() {
        return None;
    }
    if tag_count > 64 {
        return None;
    }
    let table_end = 132usize.checked_add((tag_count as usize).checked_mul(12)?)?;
    if table_end > declared_size as usize {
        return None;
    }
    // "acsp" at offset 36 is the ICC profile file signature.
    if &bytes[36..40] != b"acsp" {
        return None;
    }
    Some(IccHeader {
        declared_size,
        tag_count,
    })
}

pub fn read_chad_matrix(bytes: &[u8], offset: usize) -> Option<Matrix3> {
    if offset.checked_add(44)? > bytes.len() {
        return None;
    }
    if &bytes[offset..offset + 4] != b"sf32" {
        return None;
    }
    let mut matrix = [[0.0f64; 3]; 3];
    for index in 0..9 {
        matrix[index / 3][index % 3] = read_fixed16(bytes, offset + 8 + index * 4);
    }
    Some(matrix)
}

pub fn multiply_matrix3(left: &Matrix3, right: &Matrix3) -> Matrix3 {
    let mut result = [[0.0f64; 3]; 3];
    for (row, result_row) in result.iter_mut().enumerate() {
        for (column, value) in result_row.iter_mut().enumerate() {
            let mut sum = 0.0;
            for inner in 0..3 {
                sum += left[row][inner] * right[inner][column];
            }
            *value = sum;
        }
    }
    result
}

pub fn invert_matrix3(source: &Matrix3) -> Option<Matrix3> {
    let mut matrix = *source;
    let mut inverse = [[0.0f64; 3]; 3];
    for (index, row) in inverse.iter_mut().enumerate() {
        row[index] = 1.0;
    }

    for column in 0..3 {
        let mut pivot = column;
        for row in (column + 1)..3 {
            if matrix[row][column].abs() > matrix[pivot][column].abs() {
                pivot = row;
            }
        }
        if matrix[pivot][column].abs() < 1e-12 {
            return None;
        }
        if pivot != column {
            matrix.swap(column, pivot);
            inverse.swap(column, pivot);
        }
        let divisor = matrix[column][column];
        for index in 0..3 {
            matrix[column][index] /= divisor;
            inverse[column][index] /= divisor;
        }
        for row in 0..3 {
            if row == column {
                continue;
            }
            let factor = matrix[row][column];
            if factor == 0.0 {
                continue;
            }
            for index in 0..3 {
                let pivot_value = matrix[column][index];
                let pivot_inverse = inverse[column][index];
                matrix[row][index] -= factor * pivot_value;
                inverse[row][index] -= factor * pivot_inverse;
            }
        }
    }
    Some(inverse)
}

/// Parses rXYZ / gXYZ / bXYZ (and the optional `chad` adaptation) from an
/// in-memory ICC profile, returning the linear RGB → XYZ matrix adapted to D50.
pub fn read_primaries_from_bytes(bytes: &[u8]) -> Option<Matrix3> {
    if bytes.len() < 132 {
        return None;
    }
    let count = read_u32_be(bytes, 128);
    if count == 0 || count > 64 {
        return None;
    }
    let mut red: Option<[f64; 3]> = None;
    let mut green: Option<[f64; 3]> = None;
    let mut blue: Option<[f64; 3]> = None;
    let mut chad: Option<Matrix3> = None;

    for index in 0..count as usize {
        let entry = 132 + index * 12;
        if entry + 12 > bytes.len() {
            break;
        }
        let signature = &bytes[entry..entry + 4];
        let offset = read_u32_be(bytes, entry + 4);
        if offset > i32::MAX as u32 || (offset as u64) + 20 > bytes.len() as u64 {
            continue;
        }
        let offset = offset as usize;
        if signature == b"chad" {
            chad = read_chad_matrix(bytes, offset);
            continue;
        }
        if &bytes[offset..offset + 4] != b"XYZ " {
            continue;
        }
        let value = [
            read_fixed16(bytes, offset + 8),
            read_fixed16(bytes, offset + 12),
            read_fixed16(bytes, offset + 16),
        ];
        match signature {
            b"rXYZ" => red = Some(value),
            b"gXYZ" => green = Some(value),
            b"bXYZ" => blue = Some(value),
            _ => {}
        }
    }

    let (red, green, blue) = (red?, green?, blue?);
    let adapted = [
        [red[0], green[0], blue[0]],
        [red[1], green[1], blue[1]],
        [red[2], green[2], blue[2]],
    ];
    match chad.as_ref().and_then(invert_matrix3) {
        Some(inverted) => Some(multiply_matrix3(&inverted, &adapted)),
        None => Some(adapted),
    }
}

pub fn native_profile_path() -> std::path::PathBuf {
    std::path::Path::new(color_directory_path()).join(NATIVE_PROFILE)
}

struct PrimariesCache {
    primaries: Option<Matrix3>,
    read: bool,
}

fn primaries_cache() -> &'static Mutex<PrimariesCache> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<PrimariesCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(PrimariesCache {
            primaries: None,
            read: false,
        })
    })
}

pub fn read_primaries_from_file(path: &std::path::Path) -> Option<Matrix3> {
    let bytes = std::fs::read(path).ok()?;
    read_primaries_from_bytes(&bytes)
}

fn ensure_primaries(cache: &mut PrimariesCache) {
    if cache.read {
        return;
    }
    match read_primaries_from_file(&native_profile_path()) {
        Some(matrix) => {
            cache.primaries = Some(matrix);
            // Only mark read after a clean read so transient IO errors retry.
            cache.read = true;
        }
        None => {
            if !native_profile_path().exists() {
                cache.primaries = None;
                cache.read = true;
            }
        }
    }
}

pub fn is_color_profile_available() -> bool {
    match primaries_cache().lock() {
        Ok(mut cache) => {
            ensure_primaries(&mut cache);
            cache.primaries.is_some()
        }
        Err(_) => false,
    }
}

pub fn panel_primaries() -> Option<Matrix3> {
    match primaries_cache().lock() {
        Ok(mut cache) => {
            ensure_primaries(&mut cache);
            cache.primaries
        }
        Err(_) => None,
    }
}

pub fn invalidate_color_profile_cache() {
    if let Ok(mut cache) = primaries_cache().lock() {
        cache.primaries = None;
        cache.read = false;
    }
}

pub fn is_profile_installed(profile_name: &str) -> bool {
    std::path::Path::new(color_directory_path())
        .join(profile_name)
        .is_file()
}

#[cfg(windows)]
pub fn get_associated_color_profile() -> Option<String> {
    let (luid, source_id) = platform::internal_display_identity()?;
    platform::color_profile_get_display_default(luid, source_id)
}

#[cfg(not(windows))]
pub fn get_associated_color_profile() -> Option<String> {
    None
}

#[cfg(windows)]
pub fn try_associate_color_profile(profile_name: &str) -> bool {
    if !is_profile_installed(profile_name) {
        return false;
    }
    let Some((luid, source_id)) = platform::internal_display_identity() else {
        return false;
    };
    if !platform::color_profile_set_display_default(profile_name, luid, source_id) {
        return false;
    }
    get_associated_color_profile()
        .map(|associated| associated.eq_ignore_ascii_case(profile_name))
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub fn try_associate_color_profile(_profile_name: &str) -> bool {
    false
}

// ===========================================================================
// Factory calibration tables
// ===========================================================================

pub const CALIBRATION_SAMPLES: usize = 17;
pub const CALIBRATION_VALUES: usize = CALIBRATION_SAMPLES * CALIBRATION_SAMPLES * CALIBRATION_SAMPLES * 3;
pub const CALIBRATION_FULL_SCALE: i32 = 4095;

fn calibration_cache() -> &'static Mutex<std::collections::HashMap<i32, Vec<f64>>> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<std::collections::HashMap<i32, Vec<f64>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub fn invalidate_factory_calibration_cache() {
    if let Ok(mut cache) = calibration_cache().lock() {
        cache.clear();
    }
}

fn find_declared_mode(xml: &str) -> Option<i32> {
    let start = xml.find("<Mode>")? + "<Mode>".len();
    let rest = &xml[start..];
    let end = rest.find("</Mode>")?;
    let inner = rest[..end].trim();
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    inner.parse::<i32>().ok()
}

/// Parses one `*_display_factory_calibration_<mode>.xml` document.
pub fn parse_factory_calibration(xml: &str, mode: i32) -> Option<Vec<f64>> {
    if let Some(declared) = find_declared_mode(xml) {
        if declared != mode {
            return None;
        }
    }
    const OPEN: &str = "<GMP_Feature>";
    const CLOSE: &str = "</GMP_Feature>";
    let start = xml.find(OPEN)? + OPEN.len();
    let end = xml[start..].find(CLOSE)? + start;
    let block = &xml[start..end];

    let mut numbers = Vec::new();
    let mut current: Option<u32> = None;
    for ch in block.chars() {
        if let Some(digit) = ch.to_digit(10) {
            let next = current.unwrap_or(0).saturating_mul(10).saturating_add(digit);
            current = Some(next);
        } else if let Some(value) = current.take() {
            numbers.push(value);
        }
    }
    if let Some(value) = current {
        numbers.push(value);
    }
    if numbers.len() < CALIBRATION_VALUES {
        return None;
    }
    let mut table = vec![0.0f64; CALIBRATION_VALUES];
    for (index, value) in numbers.into_iter().take(CALIBRATION_VALUES).enumerate() {
        if value > CALIBRATION_FULL_SCALE as u32 {
            return None;
        }
        table[index] = value as f64 / CALIBRATION_FULL_SCALE as f64;
    }
    Some(table)
}

fn read_text_auto_encoding(path: &std::path::Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    Some(String::from_utf8_lossy(slice).into_owned())
}

pub fn load_factory_calibration(mode: i32) -> Option<Vec<f64>> {
    let directory = std::path::Path::new(color_directory_path());
    if !directory.is_dir() {
        return None;
    }
    let suffix = format!("_display_factory_calibration_{mode}.xml").to_ascii_lowercase();
    let mut matches: Vec<std::path::PathBuf> = std::fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase().ends_with(&suffix))
                .unwrap_or(false)
        })
        .collect();
    matches.sort();
    let file = matches.into_iter().next()?;
    let text = read_text_auto_encoding(&file)?;
    parse_factory_calibration(&text, mode)
}

/// The table for a mode index (0-12), or `None` when the panel has none.
/// Only successful loads are cached so transient IO errors retry.
pub fn factory_calibration_for_mode(mode: i32) -> Option<Vec<f64>> {
    let Ok(mut cache) = calibration_cache().lock() else {
        return None;
    };
    if let Some(cached) = cache.get(&mode) {
        return Some(cached.clone());
    }
    let table = load_factory_calibration(mode);
    if let Some(table) = &table {
        cache.insert(mode, table.clone());
    }
    table
}

// ===========================================================================
// Windows platform wrappers
// ===========================================================================

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;

    use windows::core::{BOOL, BSTR, GUID, Interface, PCWSTR};
    use windows::Win32::Devices::Display::{
        DestroyPhysicalMonitors, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        GetMonitorBrightness, GetMonitorCapabilities, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, QueryDisplayConfig, SetMonitorBrightness,
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, PHYSICAL_MONITOR, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID, LPARAM, RECT,
    };
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, CreateDCW, DeleteDC, DISPLAY_DEVICEW,
        DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DM_DISPLAYFLAGS, DM_DISPLAYFREQUENCY, DM_INTERLACED,
        DEVMODEW, DEVMODE_FIELD_FLAGS, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
        EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, HDC,
        HMONITOR, MONITORINFO, MONITORINFOEXW, CDS_TEST, CDS_UPDATEREGISTRY,
        DISP_CHANGE_SUCCESSFUL,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
        CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_DEFAULT,
        RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Variant::{
        VariantClear, VARIANT, VARIANT_0_0, VT_BOOL, VT_BSTR, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT,
        VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT,
    };
    use windows::Win32::System::Wmi::{
        IEnumWbemClassObject, IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices,
        WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE,
    };
    use windows::Win32::UI::ColorSystem::{
        ColorProfileGetDisplayDefault, ColorProfileSetDisplayDefaultAssociation,
        GetDeviceGammaRamp, SetDeviceGammaRamp, COLORPROFILESUBTYPE, COLORPROFILETYPE,
        WCS_PROFILE_MANAGEMENT_SCOPE,
    };
    use windows::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    };

    use crate::display::{
        DisplayError, DisplayMode, advanced_color_enabled_from_value, normalize_refresh_rates,
    };
    use crate::win::{from_wide, wide};

    const CLSID_WBEM_LOCATOR: GUID = GUID::from_u128(0x4590_f811_1d3a_11d0_891f_00aa004b2e24);

    #[derive(Debug, Clone, Copy)]
    pub(super) struct Luid {
        pub low: u32,
        pub high: i32,
    }

    impl Luid {
        fn to_luid(self) -> LUID {
            LUID {
                LowPart: self.low,
                HighPart: self.high,
            }
        }
    }

    #[derive(Debug, Clone)]
    pub(super) struct RawPath {
        pub source_adapter_low: u32,
        pub source_adapter_high: i32,
        pub source_id: u32,
        pub target_adapter_low: u32,
        pub target_adapter_high: i32,
        pub target_id: u32,
        pub output_technology: u32,
        pub target_available: bool,
    }

    pub(super) fn query_raw_paths() -> Result<Vec<RawPath>, DisplayError> {
        for _attempt in 0..3 {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            let size_result = unsafe {
                GetDisplayConfigBufferSizes(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    &mut mode_count,
                )
            };
            if size_result != ERROR_SUCCESS {
                return Err(DisplayError::Message(format!(
                    "GetDisplayConfigBufferSizes failed (code {})",
                    size_result.0
                )));
            }
            if path_count == 0 {
                return Ok(Vec::new());
            }
            if path_count > crate::display::MAX_PATHS {
                return Err(DisplayError::Message(format!(
                    "GetDisplayConfigBufferSizes returned invalid path count {path_count}"
                )));
            }

            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count.max(1) as usize];
            let result = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    None,
                )
            };
            if result == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if result != ERROR_SUCCESS {
                return Err(DisplayError::Message(format!(
                    "QueryDisplayConfig failed (code {})",
                    result.0
                )));
            }
            if path_count > crate::display::MAX_PATHS {
                return Err(DisplayError::Message(format!(
                    "QueryDisplayConfig returned invalid path count {path_count}"
                )));
            }
            let raw = paths[..path_count as usize]
                .iter()
                .map(|path| RawPath {
                    source_adapter_low: path.sourceInfo.adapterId.LowPart,
                    source_adapter_high: path.sourceInfo.adapterId.HighPart,
                    source_id: path.sourceInfo.id,
                    target_adapter_low: path.targetInfo.adapterId.LowPart,
                    target_adapter_high: path.targetInfo.adapterId.HighPart,
                    target_id: path.targetInfo.id,
                    output_technology: path.targetInfo.outputTechnology.0 as u32,
                    target_available: path.targetInfo.targetAvailable.as_bool(),
                })
                .collect();
            return Ok(raw);
        }
        Err(DisplayError::Message(
            "QueryDisplayConfig retry limit exceeded (ERROR_INSUFFICIENT_BUFFER)".to_string(),
        ))
    }

    pub(super) fn read_source_device_name(adapter: Luid, source_id: u32) -> String {
        let mut info = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        info.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        info.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        info.header.adapterId = adapter.to_luid();
        info.header.id = source_id;
        let result = unsafe {
            DisplayConfigGetDeviceInfo(
                &mut info.header as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER
            )
        };
        if result == 0 {
            from_wide(&info.viewGdiDeviceName)
        } else {
            String::new()
        }
    }

    pub(super) fn read_target_friendly_name(adapter: Luid, target_id: u32) -> String {
        let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        info.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        info.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        info.header.adapterId = adapter.to_luid();
        info.header.id = target_id;
        let result = unsafe {
            DisplayConfigGetDeviceInfo(
                &mut info.header as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER
            )
        };
        if result == 0 {
            from_wide(&info.monitorFriendlyDeviceName)
                .trim()
                .to_string()
        } else {
            String::new()
        }
    }

    pub(super) fn query_advanced_color_enabled(
        adapter: Luid,
        target_id: u32,
    ) -> Result<bool, DisplayError> {
        let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
        info.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
        info.header.size = size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
        info.header.adapterId = adapter.to_luid();
        info.header.id = target_id;
        let result = unsafe {
            DisplayConfigGetDeviceInfo(
                &mut info.header as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER
            )
        };
        if result != 0 {
            return Err(DisplayError::DisplayConfig(result));
        }
        let value = unsafe { info.Anonymous.value };
        Ok(advanced_color_enabled_from_value(value))
    }

    fn wide_string(buffer: &[u16]) -> String {
        from_wide(buffer)
    }

    pub(super) fn internal_display_identity() -> Option<(Luid, u32)> {
        let raw = query_raw_paths().ok()?;
        let path = raw.into_iter().find(|path| {
            path.target_available && crate::display::is_internal_output(path.output_technology)
        })?;
        Some((
            Luid {
                low: path.source_adapter_low,
                high: path.source_adapter_high,
            },
            path.source_id,
        ))
    }

    pub(super) fn color_profile_get_display_default(
        luid: Luid,
        source_id: u32,
    ) -> Option<String> {
        let result = unsafe {
            ColorProfileGetDisplayDefault(
                WCS_PROFILE_MANAGEMENT_SCOPE(1),
                luid.to_luid(),
                source_id,
                COLORPROFILETYPE(0),
                COLORPROFILESUBTYPE(7),
            )
        };
        match result {
            Ok(name) => unsafe { crate::win::take_local_wide_string(name) },
            Err(_) => None,
        }
    }

    pub(super) fn color_profile_set_display_default(
        profile_name: &str,
        luid: Luid,
        source_id: u32,
    ) -> bool {
        let name = wide(profile_name);
        unsafe {
            ColorProfileSetDisplayDefaultAssociation(
                WCS_PROFILE_MANAGEMENT_SCOPE(1),
                PCWSTR(name.as_ptr()),
                COLORPROFILETYPE(0),
                COLORPROFILESUBTYPE(7),
                luid.to_luid(),
                source_id,
            )
        }
        .is_ok()
    }

    // --- Gamma ramp / monitor enumeration ---------------------------------

    pub(super) fn active_display_devices() -> Vec<String> {
        enum_monitor_handles()
            .into_iter()
            .map(|(_, name)| name)
            .collect()
    }

    struct MonitorEnumContext {
        monitors: Vec<(HMONITOR, String)>,
    }

    unsafe extern "system" fn monitor_enum_proc(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let context = unsafe { &mut *(data.0 as *mut MonitorEnumContext) };
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if unsafe {
                GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut MONITORINFO)
            }
            .as_bool()
            {
                let device_name = from_wide(&info.szDevice);
                if !device_name.is_empty() {
                    context.monitors.push((monitor, device_name));
                }
            }
        }));
        if result.is_err() {
            return BOOL(0);
        }
        BOOL(1)
    }

    pub(super) fn enum_monitor_handles() -> Vec<(HMONITOR, String)> {
        let mut context = MonitorEnumContext {
            monitors: Vec::new(),
        };
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(monitor_enum_proc),
                LPARAM(&mut context as *mut MonitorEnumContext as isize),
            );
        }
        context.monitors
    }

    pub(super) fn create_display_dc(device: &str) -> Option<HDC> {
        let name = wide(device);
        let dc = unsafe {
            CreateDCW(
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                None,
            )
        };
        if dc.is_invalid() {
            None
        } else {
            Some(dc)
        }
    }

    pub(super) fn delete_dc(dc: HDC) {
        unsafe {
            let _ = DeleteDC(dc);
        }
    }

    pub(super) fn get_device_gamma_ramp(dc: HDC, ramp: &mut [u16]) -> bool {
        unsafe { GetDeviceGammaRamp(dc, ramp.as_mut_ptr().cast::<c_void>()) }.as_bool()
    }

    pub(super) fn set_device_gamma_ramp(dc: HDC, ramp: &[u16]) -> bool {
        unsafe { SetDeviceGammaRamp(dc, ramp.as_ptr().cast::<c_void>()) }.as_bool()
    }

    // --- External monitors (dxva2) ----------------------------------------

    pub(super) fn physical_monitor_count(handle: HMONITOR) -> Result<u32, u32> {
        let mut count = 0u32;
        match unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(handle, &mut count) } {
            Ok(()) => Ok(count),
            Err(error) => {
                let hr = error.code().0 as u32;
                let code = if hr & 0xFFFF_0000 == 0x8007_0000 {
                    hr & 0xFFFF
                } else {
                    hr
                };
                Err(code)
            }
        }
    }

    pub(super) fn physical_monitors(
        handle: HMONITOR,
        count: u32,
    ) -> Option<Vec<PHYSICAL_MONITOR>> {
        let mut physicals = vec![PHYSICAL_MONITOR::default(); count as usize];
        unsafe { GetPhysicalMonitorsFromHMONITOR(handle, &mut physicals) }
            .ok()
            .map(|_| physicals)
    }

    pub(super) fn destroy_physical_monitors(physicals: Vec<PHYSICAL_MONITOR>) {
        unsafe {
            let _ = DestroyPhysicalMonitors(&physicals);
        }
    }

    pub(super) fn physical_monitor_handle(physical: &PHYSICAL_MONITOR) -> windows::Win32::Foundation::HANDLE {
        unsafe { ptr::addr_of!(physical.hPhysicalMonitor).read_unaligned() }
    }

    pub(super) fn physical_monitor_description(physical: &PHYSICAL_MONITOR) -> String {
        let array: [u16; 128] = unsafe {
            ptr::addr_of!(physical.szPhysicalMonitorDescription).read_unaligned()
        };
        wide_string(&array)
    }

    pub(super) fn monitor_capabilities(
        handle: windows::Win32::Foundation::HANDLE,
    ) -> Result<u32, u32> {
        let mut caps = 0u32;
        let mut temperatures = 0u32;
        let result = unsafe { GetMonitorCapabilities(handle, &mut caps, &mut temperatures) };
        if result == 0 {
            Err(crate::win::last_error_code())
        } else {
            Ok(caps)
        }
    }

    pub(super) fn monitor_brightness(
        handle: windows::Win32::Foundation::HANDLE,
    ) -> Result<(u32, u32, u32), u32> {
        let mut min = 0u32;
        let mut current = 0u32;
        let mut max = 0u32;
        let result = unsafe { GetMonitorBrightness(handle, &mut min, &mut current, &mut max) };
        if result == 0 {
            Err(crate::win::last_error_code())
        } else {
            Ok((min, current, max))
        }
    }

    pub(super) fn set_monitor_brightness(
        handle: windows::Win32::Foundation::HANDLE,
        value: u32,
    ) -> Result<(), u32> {
        let result = unsafe { SetMonitorBrightness(handle, value) };
        if result == 0 {
            Err(crate::win::last_error_code())
        } else {
            Ok(())
        }
    }

    // --- Refresh rate ------------------------------------------------------

    fn new_devmode() -> DEVMODEW {
        let mut mode = DEVMODEW::default();
        mode.dmSize = size_of::<DEVMODEW>() as u16;
        mode
    }

    fn new_display_device() -> DISPLAY_DEVICEW {
        let mut device = DISPLAY_DEVICEW::default();
        device.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        device
    }

    pub(super) fn query_device_mode(device: &str) -> Option<DisplayMode> {
        let name = wide(device);
        let mut mode = new_devmode();
        let ok = unsafe {
            EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode)
        };
        if !ok.as_bool() || mode.dmDisplayFrequency == 0 {
            return None;
        }
        Some(DisplayMode {
            device_name: device.to_string(),
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            hertz: mode.dmDisplayFrequency,
        })
    }

    pub(super) fn available_refresh_rates(mode: &DisplayMode) -> Vec<u32> {
        let name = wide(&mode.device_name);
        let mut raw = Vec::new();
        let mut index = 0u32;
        loop {
            let mut candidate = new_devmode();
            let ok = unsafe {
                EnumDisplaySettingsW(
                    PCWSTR(name.as_ptr()),
                    ENUM_DISPLAY_SETTINGS_MODE(index),
                    &mut candidate,
                )
            };
            if !ok.as_bool() {
                break;
            }
            index += 1;
            if candidate.dmPelsWidth != mode.width || candidate.dmPelsHeight != mode.height {
                continue;
            }
            if candidate.dmBitsPerPel != 32 {
                continue;
            }
            let display_flags = unsafe { candidate.Anonymous2.dmDisplayFlags };
            if display_flags & DM_INTERLACED.0 != 0 {
                continue;
            }
            if candidate.dmDisplayFrequency == 0 {
                continue;
            }
            raw.push(candidate.dmDisplayFrequency);
        }
        normalize_refresh_rates(&raw)
    }

    pub(super) fn try_set_refresh_rate(mode: &DisplayMode, hertz: u32) -> bool {
        let name = wide(&mode.device_name);
        let mut requested = new_devmode();
        let ok = unsafe {
            EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut requested)
        };
        if !ok.as_bool() {
            return false;
        }
        requested.dmDisplayFrequency = hertz;
        let display_flags = unsafe { requested.Anonymous2.dmDisplayFlags };
        let cleared = display_flags & !DM_INTERLACED.0;
        requested.Anonymous2.dmDisplayFlags = cleared;
        requested.dmFields = DEVMODE_FIELD_FLAGS(
            requested.dmFields.0 | DM_DISPLAYFREQUENCY.0 | DM_DISPLAYFLAGS.0,
        );
        let test = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                Some(&requested),
                None,
                CDS_TEST,
                None,
            )
        };
        if test != DISP_CHANGE_SUCCESSFUL {
            return false;
        }
        let result = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                Some(&requested),
                None,
                CDS_UPDATEREGISTRY,
                None,
            )
        };
        if result != DISP_CHANGE_SUCCESSFUL {
            return false;
        }
        query_device_mode(&mode.device_name)
            .map(|applied| applied.hertz == hertz)
            .unwrap_or(false)
    }

    fn attached_monitor_count(adapter_name: &str) -> i32 {
        let name = wide(adapter_name);
        let mut count = 0;
        let mut index = 0u32;
        loop {
            let mut monitor = new_display_device();
            let ok = unsafe {
                EnumDisplayDevicesW(PCWSTR(name.as_ptr()), index, &mut monitor, 0)
            };
            if !ok.as_bool() {
                break;
            }
            index += 1;
            if monitor.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP.0 != 0 {
                count += 1;
            }
        }
        count
    }

    pub(super) fn single_display_device() -> Option<String> {
        let mut only: Option<String> = None;
        let mut displays = 0;
        let mut index = 0u32;
        loop {
            let mut adapter = new_display_device();
            let ok = unsafe {
                EnumDisplayDevicesW(PCWSTR::null(), index, &mut adapter, 0)
            };
            if !ok.as_bool() {
                break;
            }
            index += 1;
            if adapter.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP.0 == 0 {
                continue;
            }
            let adapter_name = from_wide(&adapter.DeviceName);
            let monitors = attached_monitor_count(&adapter_name);
            if monitors == 0 {
                continue;
            }
            if monitors > 1 {
                return None;
            }
            only = Some(adapter_name);
            displays += 1;
            if displays > 1 {
                return None;
            }
        }
        if displays == 1 {
            only
        } else {
            None
        }
    }

    pub(super) fn is_full_screen_application() -> bool {
        match unsafe { SHQueryUserNotificationState() } {
            Ok(state) => {
                state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE
            }
            Err(_) => false,
        }
    }

    // --- WMI internal brightness -----------------------------------------

    struct ComGuard {
        should_uninitialize: bool,
    }

    impl ComGuard {
        fn init_mta() -> Self {
            const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.0 >= 0 {
                Self {
                    should_uninitialize: true,
                }
            } else if hr.0 == RPC_E_CHANGED_MODE {
                Self {
                    should_uninitialize: false,
                }
            } else {
                Self {
                    should_uninitialize: false,
                }
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninitialize {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct VariantGuard(VARIANT);

    impl Drop for VariantGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }

    fn variant_payload(variant: &VARIANT) -> &VARIANT_0_0 {
        unsafe { &*(variant as *const VARIANT as *const VARIANT_0_0) }
    }

    fn variant_i32(variant: &VARIANT) -> Option<i32> {
        let payload = variant_payload(variant);
        match payload.vt {
            VT_I1 => Some(unsafe { payload.Anonymous.cVal as i32 }),
            VT_UI1 => Some(unsafe { payload.Anonymous.bVal as i32 }),
            VT_I2 => Some(unsafe { payload.Anonymous.iVal as i32 }),
            VT_UI2 => Some(unsafe { payload.Anonymous.uiVal as i32 }),
            VT_I4 | VT_INT => Some(unsafe { payload.Anonymous.lVal }),
            VT_UI4 | VT_UINT => Some(unsafe { payload.Anonymous.ulVal as i32 }),
            VT_I8 => Some(unsafe { payload.Anonymous.llVal as i32 }),
            VT_UI8 => Some(unsafe { payload.Anonymous.ullVal as i32 }),
            VT_BOOL => Some(if unsafe { payload.Anonymous.boolVal.0 } != 0 {
                1
            } else {
                0
            }),
            _ => None,
        }
    }

    fn variant_bstr(variant: &VARIANT) -> Option<String> {
        let payload = variant_payload(variant);
        if payload.vt != VT_BSTR {
            return None;
        }
        let bstr_ptr = std::ptr::addr_of!(payload.Anonymous.bstrVal) as *const BSTR;
        let bstr = unsafe { &*bstr_ptr };
        Some(bstr.to_string())
    }

    fn make_variant_ui1(value: u8) -> VARIANT {
        let mut variant = VARIANT::default();
        let payload = unsafe { &mut *(&mut variant as *mut VARIANT as *mut VARIANT_0_0) };
        payload.vt = VT_UI1;
        payload.Anonymous.bVal = value;
        variant
    }

    fn make_variant_ui4(value: u32) -> VARIANT {
        let mut variant = VARIANT::default();
        let payload = unsafe { &mut *(&mut variant as *mut VARIANT as *mut VARIANT_0_0) };
        payload.vt = VT_UI4;
        payload.Anonymous.ulVal = value;
        variant
    }

    fn get_property_variant(
        object: &IWbemClassObject,
        name: &str,
    ) -> Result<Option<VARIANT>, windows::core::Error> {
        let name_wide = wide(name);
        let mut variant = VARIANT::default();
        let result = unsafe {
            object.Get(
                PCWSTR(name_wide.as_ptr()),
                0,
                &mut variant,
                None,
                None,
            )
        };
        match result {
            Ok(()) => Ok(Some(variant)),
            Err(error) => {
                unsafe {
                    let _ = VariantClear(&mut variant);
                }
                Err(error)
            }
        }
    }

    fn get_property_bstr(object: &IWbemClassObject, name: &str) -> Option<String> {
        let variant = get_property_variant(object, name).ok()??;
        let guard = VariantGuard(variant);
        variant_bstr(&guard.0)
    }

    fn get_property_i32(
        object: &IWbemClassObject,
        name: &str,
    ) -> Result<Option<i32>, windows::core::Error> {
        let Some(variant) = get_property_variant(object, name)? else {
            return Ok(None);
        };
        let guard = VariantGuard(variant);
        Ok(variant_i32(&guard.0))
    }

    struct WmiBrightnessState {
        services: IWbemServices,
        brightness: Option<IWbemClassObject>,
        methods: Vec<IWbemClassObject>,
        class_object: Option<IWbemClassObject>,
    }

    impl WmiBrightnessState {
        fn connect() -> Result<Self, windows::core::Error> {
            let locator: IWbemLocator = unsafe {
                CoCreateInstance(&CLSID_WBEM_LOCATOR, None, CLSCTX_INPROC_SERVER)?
            };
            let namespace = BSTR::from(r"ROOT\WMI");
            let empty = BSTR::from("");
            let services = unsafe {
                locator.ConnectServer(
                    &namespace,
                    &empty,
                    &empty,
                    &empty,
                    0,
                    &empty,
                    None::<&IWbemContext>,
                )?
            };
            if let Ok(unknown) = services.cast::<windows::core::IUnknown>() {
                let _ = unsafe {
                    CoSetProxyBlanket(
                        &unknown,
                        10,
                        0,
                        PCWSTR::null(),
                        RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                        RPC_C_IMP_LEVEL_IMPERSONATE,
                        None,
                        EOAC_NONE,
                    )
                };
            }
            let brightness = query_all(
                &services,
                "SELECT * FROM WmiMonitorBrightness WHERE Active=True",
            )?
            .into_iter()
            .next();
            let methods = query_all(
                &services,
                "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=True",
            )?;
            let mut class_opt: Option<IWbemClassObject> = None;
            if unsafe {
                services.GetObject(
                    &BSTR::from("WmiMonitorBrightnessMethods"),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None::<&IWbemContext>,
                    Some(&mut class_opt as *mut _),
                    None,
                )
            }
            .is_err()
            {
                class_opt = None;
            }
            Ok(Self {
                services,
                brightness,
                methods,
                class_object: class_opt,
            })
        }

        fn current_brightness(&self) -> Result<Option<i32>, windows::core::Error> {
            let Some(object) = self.brightness.as_ref() else {
                return Ok(None);
            };
            get_property_i32(object, "CurrentBrightness")
        }

        fn read(&self) -> Result<Option<i32>, windows::core::Error> {
            self.current_brightness()
        }

        fn set(&self, level: i32) -> Result<bool, windows::core::Error> {
            let target = level.clamp(0, 100) as u8;
            let mut any_applied = false;
            for method in &self.methods {
                let status = self.invoke_set_brightness(method, target)?;
                if let Some(status) = status {
                    if status != 0 {
                        continue;
                    }
                }
                any_applied = true;
            }
            Ok(any_applied)
        }

        fn change(&self, delta: i32) -> Result<Option<i32>, windows::core::Error> {
            let Some(current) = self.current_brightness()? else {
                return Ok(None);
            };
            let target = (current + delta).clamp(0, 100) as u8;
            for method in &self.methods {
                let _ = self.invoke_set_brightness(method, target)?;
            }
            Ok(Some(target as i32))
        }

        fn invoke_set_brightness(
            &self,
            method: &IWbemClassObject,
            target: u8,
        ) -> Result<Option<u32>, windows::core::Error> {
            let path = get_property_bstr(method, "__PATH").ok_or_else(|| {
                windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "WmiMonitorBrightnessMethods instance has no __PATH",
                )
            })?;
            let class_object = match self.class_object.as_ref() {
                Some(object) => object,
                None => {
                    return Err(windows::core::Error::new(
                        windows::Win32::Foundation::E_FAIL,
                        "WmiMonitorBrightnessMethods class object unavailable",
                    ))
                }
            };
            let method_name = wide("WmiSetBrightness");
            let mut in_signature: Option<IWbemClassObject> = None;
            let mut out_signature: Option<IWbemClassObject> = None;
            unsafe {
                class_object.GetMethod(
                    PCWSTR(method_name.as_ptr()),
                    0,
                    &mut in_signature,
                    &mut out_signature,
                )?;
            }
            let Some(in_signature) = in_signature else {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "WmiSetBrightness signature unavailable",
                ));
            };
            let in_params = unsafe { in_signature.SpawnInstance(0)? };
            let timeout_name = wide("Timeout");
            let brightness_name = wide("Brightness");
            let timeout = make_variant_ui4(0);
            let brightness = make_variant_ui1(target);
            unsafe {
                in_params.Put(PCWSTR(timeout_name.as_ptr()), 0, &timeout, 0)?;
                in_params.Put(PCWSTR(brightness_name.as_ptr()), 0, &brightness, 0)?;
            }
            unsafe {
                let _ = VariantClear(&mut { timeout });
                let _ = VariantClear(&mut { brightness });
            }
            let mut out_params: Option<IWbemClassObject> = None;
            unsafe {
                self.services.ExecMethod(
                    &BSTR::from(path.as_str()),
                    &BSTR::from("WmiSetBrightness"),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None::<&IWbemContext>,
                    &in_params,
                    Some(&mut out_params as *mut _),
                    None,
                )?;
            }
            if let Some(out_params) = out_params {
                if let Some(value) = get_property_i32(&out_params, "ReturnValue")? {
                    return Ok(Some(value.max(0) as u32));
                }
            }
            Ok(None)
        }
    }

    fn query_all(
        services: &IWbemServices,
        query: &str,
    ) -> Result<Vec<IWbemClassObject>, windows::core::Error> {
        let enumerator: IEnumWbemClassObject = unsafe {
            services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_GENERIC_FLAG_TYPE(
                    WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
                ),
                None::<&IWbemContext>,
            )?
        };
        let mut result = Vec::new();
        loop {
            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            let hr = unsafe { enumerator.Next(WBEM_INFINITE, &mut objects, &mut returned) };
            if hr.0 < 0 {
                return Err(windows::core::Error::from(hr));
            }
            if returned == 0 {
                break;
            }
            if let Some(object) = objects[0].take() {
                result.push(object);
            }
        }
        Ok(result)
    }

    enum WmiCommand {
        Read(std::sync::mpsc::Sender<Option<i32>>),
        Set(i32, std::sync::mpsc::Sender<bool>),
        Change(i32, std::sync::mpsc::Sender<Option<i32>>),
    }

    fn wmi_sender() -> Option<&'static std::sync::mpsc::Sender<WmiCommand>> {
        use std::sync::OnceLock;
        static SENDER: OnceLock<Option<std::sync::mpsc::Sender<WmiCommand>>> = OnceLock::new();
        SENDER
            .get_or_init(|| {
                let (sender, receiver) = std::sync::mpsc::channel::<WmiCommand>();
                std::thread::Builder::new()
                    .name("honor-devices-wmi-brightness".to_string())
                    .spawn(move || wmi_worker_loop(receiver))
                    .ok()
                    .map(|_| sender)
            })
            .as_ref()
    }

    fn wmi_worker_loop(receiver: std::sync::mpsc::Receiver<WmiCommand>) {
        // The cached COM objects belong to this MTA worker thread only.
        let _com = ComGuard::init_mta();
        static COM_SECURITY: std::sync::Once = std::sync::Once::new();
        COM_SECURITY.call_once(|| unsafe {
            let _ = CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_DEFAULT,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
                None,
            );
        });
        let mut state: Option<WmiBrightnessState> = None;
        while let Ok(command) = receiver.recv() {
            match command {
                WmiCommand::Read(reply) => {
                    let _ = reply.send(wmi_read(&mut state));
                }
                WmiCommand::Set(level, reply) => {
                    let _ = reply.send(wmi_set(&mut state, level));
                }
                WmiCommand::Change(delta, reply) => {
                    let _ = reply.send(wmi_change(&mut state, delta));
                }
            }
        }
    }

    fn ensure_connected(
        state: &mut Option<WmiBrightnessState>,
    ) -> Result<&mut WmiBrightnessState, windows::core::Error> {
        if state.is_none() {
            *state = Some(WmiBrightnessState::connect()?);
        }
        Ok(state.as_mut().expect("state initialized above"))
    }

    fn wmi_read(state: &mut Option<WmiBrightnessState>) -> Option<i32> {
        match ensure_connected(state).and_then(|state| state.read()) {
            Ok(value) => value,
            Err(_) => {
                *state = None;
                None
            }
        }
    }

    fn wmi_set(state: &mut Option<WmiBrightnessState>, level: i32) -> bool {
        match ensure_connected(state).and_then(|state| {
            if state.methods.is_empty() {
                return Ok(false);
            }
            state.set(level)
        }) {
            Ok(value) => value,
            Err(_) => {
                *state = None;
                false
            }
        }
    }

    fn wmi_change(state: &mut Option<WmiBrightnessState>, delta: i32) -> Option<i32> {
        for attempt in 0..2 {
            match ensure_connected(state).and_then(|state| state.change(delta)) {
                Ok(value) => return value,
                Err(_) => {
                    // Stale cache (monitor change, WMI restart): reconnect and retry once.
                    *state = None;
                    if attempt == 1 {
                        return None;
                    }
                }
            }
        }
        None
    }

    pub(super) fn wmi_brightness_read() -> Option<i32> {
        let sender = wmi_sender()?;
        let (reply, receiver) = std::sync::mpsc::channel();
        sender.send(WmiCommand::Read(reply)).ok()?;
        receiver.recv().ok().flatten()
    }

    pub(super) fn wmi_brightness_set(level: i32) -> bool {
        let Some(sender) = wmi_sender() else {
            return false;
        };
        let (reply, receiver) = std::sync::mpsc::channel();
        if sender.send(WmiCommand::Set(level, reply)).is_err() {
            return false;
        }
        receiver.recv().unwrap_or(false)
    }

    pub(super) fn wmi_brightness_change(delta: i32) -> Option<i32> {
        let sender = wmi_sender()?;
        let (reply, receiver) = std::sync::mpsc::channel();
        sender.send(WmiCommand::Change(delta, reply)).ok()?;
        receiver.recv().ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_output_technologies() {
        assert!(is_internal_output(0x8000_0000));
        assert!(is_internal_output(11));
        assert!(is_internal_output(13));
        assert!(is_internal_output(6));
        assert!(!is_internal_output(10)); // DisplayPort external
        assert!(!is_internal_output(0));
    }

    #[test]
    fn advanced_color_flag_decode() {
        assert!(!advanced_color_enabled_from_value(0));
        assert!(advanced_color_enabled_from_value(0x2));
        assert!(advanced_color_enabled_from_value(0x3));
        assert!(!advanced_color_enabled_from_value(0x1));
        assert!(!advanced_color_enabled_from_value(0xFFFF_FFFD));
    }

    #[test]
    fn gamma_curve_scaling_and_shape() {
        let identity = build_gamma_curve(1.0, 1.0, 1.0);
        assert_eq!(identity.len(), GAMMA_VALUES);
        assert_eq!(identity[0], 0);
        assert_eq!(identity[GAMMA_ENTRIES - 1], 65535);
        assert_eq!(identity[GAMMA_ENTRIES], 0);
        assert_eq!(identity[GAMMA_ENTRIES * 2], 0);
        assert_eq!(identity[GAMMA_ENTRIES * 2 + GAMMA_ENTRIES - 1], 65535);

        let warm = build_gamma_curve(1.0, 0.8, 0.5);
        let red_end = warm[GAMMA_ENTRIES - 1];
        let green_end = warm[GAMMA_ENTRIES * 2 - 1];
        let blue_end = warm[GAMMA_ENTRIES * 3 - 1];
        assert_eq!(red_end, 65535);
        assert!(green_end < red_end);
        assert!(blue_end < green_end);
        let clamped = build_gamma_curve(-1.0, 2.0, 0.0);
        assert_eq!(clamped[0], 0);
        assert_eq!(clamped[GAMMA_ENTRIES - 1], 0);
        assert_eq!(clamped[GAMMA_ENTRIES * 2 - 1], 65535);
        assert_eq!(clamped[GAMMA_ENTRIES * 2 + GAMMA_ENTRIES - 1], 0);
        assert_eq!(clamped[GAMMA_ENTRIES * 3 - 1], 0);
    }

    #[test]
    fn gamma_apply_classification() {
        assert_eq!(
            classify_gamma_apply_result(0, 0, 0),
            GammaRampOutcome::NoDisplay
        );
        assert_eq!(
            classify_gamma_apply_result(2, 1, 2),
            GammaRampOutcome::WriteFailed
        );
        assert_eq!(
            classify_gamma_apply_result(2, 0, 2),
            GammaRampOutcome::Applied
        );
        assert_eq!(
            classify_gamma_apply_result(2, 0, 1),
            GammaRampOutcome::Unsupported
        );
        assert_eq!(GAMMA_TOLERANCE, 128);
    }

    #[test]
    fn gamma_readback_tolerance() {
        let expected = vec![100u16, 200, 65535, 0];
        let within = vec![(100 + 128) as u16, 200 - 128, 65535, 0];
        assert!(gamma_ramp_matches(&within, &expected));
        let outside = vec![(100 + 129) as u16, 200, 65535, 0];
        assert!(!gamma_ramp_matches(&outside, &expected));
        assert!(!gamma_ramp_matches(&expected[..2], &expected));
    }

    #[test]
    fn external_monitor_brightness_math() {
        assert_eq!(brightness_to_percent(50, 0, 100), 50);
        assert_eq!(brightness_to_percent(0, 0, 100), 0);
        assert_eq!(brightness_to_percent(100, 0, 100), 100);
        assert_eq!(brightness_to_percent(5, 0, 0), 0);
        assert_eq!(brightness_from_percent(50, 0, 100), 50);
        assert_eq!(brightness_from_percent(150, 10, 20), 20);
        assert_eq!(brightness_from_percent(-10, 10, 20), 10);
        assert_eq!(brightness_from_percent(50, 5, 5), 5);

        // Coarse 0..10 range: 50 % maps to 5 and one raw step is accepted.
        assert_eq!(brightness_from_percent(50, 0, 10), 5);
        assert!(is_brightness_readback_accepted(50, 5, 0, 10));
        assert!(is_brightness_readback_accepted(50, 6, 0, 10));
        assert!(!is_brightness_readback_accepted(50, 9, 0, 10));
        // Standard range: 3 % window.
        assert!(is_brightness_readback_accepted(50, 47, 0, 100));
        assert!(is_brightness_readback_accepted(50, 53, 0, 100));
        assert!(!is_brightness_readback_accepted(50, 44, 0, 100));
        assert!(!is_brightness_readback_accepted(50, 50, 10, 10));
    }

    #[test]
    fn monitor_name_resolution() {
        assert_eq!(
            resolve_monitor_name("  Dell U2720Q  ", Some("Generic PnP Monitor")),
            "Dell U2720Q"
        );
        assert_eq!(
            resolve_monitor_name("", Some("Generic PnP Monitor")),
            "External display"
        );
        assert_eq!(
            resolve_monitor_name("   ", Some("通用即插即用监视器")),
            "External display"
        );
        assert_eq!(resolve_monitor_name("", Some("LG HDR 4K")), "LG HDR 4K");
    }

    #[test]
    fn refresh_rate_normalization() {
        assert_eq!(normalize_refresh_rates(&[]), Vec::<u32>::new());
        assert_eq!(normalize_refresh_rates(&[0]), Vec::<u32>::new());
        assert_eq!(
            normalize_refresh_rates(&[60, 59, 120, 119, 144, 143, 165, 164, 240, 239]),
            vec![60, 120, 144, 165, 240]
        );
        // Distinct adjacent rates (24/25) are kept.
        assert_eq!(normalize_refresh_rates(&[24, 25]), vec![24, 25]);
        // 59 without 60 stays.
        assert_eq!(normalize_refresh_rates(&[48, 59]), vec![48, 59]);
        // Duplicates and unsorted input.
        assert_eq!(
            normalize_refresh_rates(&[90, 60, 60, 90, 119, 120]),
            vec![60, 90, 120]
        );
    }

    #[test]
    fn nearest_refresh_rate_selection() {
        assert_eq!(nearest_refresh_rate(&[], 60), None);
        assert_eq!(nearest_refresh_rate(&[48, 60, 90], 120), Some(90));
        assert_eq!(nearest_refresh_rate(&[60, 120], 60), Some(60));
        // A tie keeps the first (lower) rate as in the C# loop.
        assert_eq!(nearest_refresh_rate(&[60, 120], 90), Some(60));
        assert_eq!(nearest_refresh_rate(&[90], 60), Some(90));
    }

    #[test]
    fn refresh_rate_policy_resolution() {
        let rates = [48, 60, 90];
        // Feature disabled.
        assert_eq!(
            resolve_refresh_rate(&rates, false, true, false, true, None, None, false, false),
            None
        );
        // Multi-display during an automatic pass is skipped.
        assert_eq!(
            resolve_refresh_rate(&rates, true, false, false, true, None, None, false, false),
            None
        );
        // Battery default uses the lowest supported rate.
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, true, None, None, false, false),
            Some(48)
        );
        assert_eq!(
            resolve_refresh_rate(&[], true, true, false, true, None, None, false, false),
            None
        );
        assert_eq!(
            resolve_refresh_rate(&[], true, true, false, false, None, None, false, false),
            None
        );
        // AC default highest supported rate.
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, false, None, None, false, false),
            Some(90)
        );
        // Stored values win.
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, true, Some(48), None, false, false),
            Some(48)
        );
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, false, None, Some(60), false, false),
            Some(60)
        );
        // 0 means "do not switch".
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, true, Some(0), None, false, false),
            None
        );
        // Full screen skip.
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, false, None, None, true, true),
            None
        );
        assert_eq!(
            resolve_refresh_rate(&rates, true, true, false, false, None, None, true, false),
            Some(90)
        );
        // allow_multi_display permits switching with a secondary screen.
        assert_eq!(
            resolve_refresh_rate(&rates, true, false, true, true, None, None, false, false),
            Some(48)
        );
    }

    // --- ICC helpers ------------------------------------------------------

    fn fixed16_bytes(value: f64) -> [u8; 4] {
        ((value * 65536.0).round() as i32).to_be_bytes()
    }

    fn build_icc(chad: Option<[[f64; 3]; 3]>, entries: &[(&[u8; 4], [f64; 3])]) -> Vec<u8> {
        let tag_count = entries.len() + usize::from(chad.is_some());
        let header_and_tags = 132 + tag_count * 12;
        let mut bytes = vec![0u8; header_and_tags];
        bytes[36..40].copy_from_slice(b"acsp");
        bytes[128..132].copy_from_slice(&(tag_count as u32).to_be_bytes());
        let mut offset = header_and_tags;
        let mut tag_index = 0usize;
        let mut push_tag = |bytes: &mut Vec<u8>, sig: &[u8; 4], data: &[u8]| {
            let entry = 132 + tag_index * 12;
            bytes[entry..entry + 4].copy_from_slice(sig);
            bytes[entry + 4..entry + 8].copy_from_slice(&(offset as u32).to_be_bytes());
            bytes.extend_from_slice(data);
            offset += data.len();
            tag_index += 1;
        };
        if let Some(matrix) = chad {
            let mut data = Vec::with_capacity(44);
            data.extend_from_slice(b"sf32");
            data.extend_from_slice(&[0u8; 4]);
            for row in matrix {
                for value in row {
                    data.extend_from_slice(&fixed16_bytes(value));
                }
            }
            push_tag(&mut bytes, b"chad", &data);
        }
        for (signature, xyz) in entries {
            let mut data = Vec::with_capacity(20);
            data.extend_from_slice(b"XYZ ");
            data.extend_from_slice(&[0u8; 4]);
            for value in xyz {
                data.extend_from_slice(&fixed16_bytes(*value));
            }
            push_tag(&mut bytes, signature, &data);
        }
        let size = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&size.to_be_bytes());
        bytes
    }

    #[test]
    fn icc_header_validation() {
        let bytes = build_icc(None, &[]);
        let header = parse_icc_header(&bytes).expect("valid header");
        assert_eq!(header.tag_count, 0);
        assert!(parse_icc_header(&bytes[..100]).is_none());
        let mut bad_sig = bytes.clone();
        bad_sig[36] = b'x';
        assert!(parse_icc_header(&bad_sig).is_none());
        let mut bad_count = bytes.clone();
        bad_count[128..132].copy_from_slice(&65u32.to_be_bytes());
        assert!(parse_icc_header(&bad_count).is_none());
        let mut bad_size = bytes.clone();
        bad_size[0..4].copy_from_slice(&200u32.to_be_bytes());
        assert!(parse_icc_header(&bad_size).is_none());
    }

    #[test]
    fn icc_primaries_parsing() {
        let red = [0.5, 0.25, 0.125];
        let green = [0.2, 0.6, 0.1];
        let blue = [0.1, 0.2, 0.7];
        let bytes = build_icc(None, &[(b"rXYZ", red), (b"gXYZ", green), (b"bXYZ", blue)]);
        let primaries = read_primaries_from_bytes(&bytes).expect("primaries");
        // Matrix rows are [rX gX bX], [rY gY bY], [rZ gZ bZ].
        assert!((primaries[0][0] - 0.5).abs() < 1e-4);
        assert!((primaries[0][1] - 0.2).abs() < 1e-4);
        assert!((primaries[0][2] - 0.1).abs() < 1e-4);
        assert!((primaries[1][0] - 0.25).abs() < 1e-4);
        assert!((primaries[1][1] - 0.6).abs() < 1e-4);
        assert!((primaries[1][2] - 0.2).abs() < 1e-4);
        assert!((primaries[2][0] - 0.125).abs() < 1e-4);
        assert!((primaries[2][1] - 0.1).abs() < 1e-4);
        assert!((primaries[2][2] - 0.7).abs() < 1e-4);
    }

    #[test]
    fn icc_chad_adaptation_is_applied() {
        let chad = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let red = [0.5, 0.25, 0.0];
        let green = [0.0, 0.5, 0.25];
        let blue = [0.25, 0.0, 0.5];
        let bytes = build_icc(
            Some(chad),
            &[(b"rXYZ", red), (b"gXYZ", green), (b"bXYZ", blue)],
        );
        let primaries = read_primaries_from_bytes(&bytes).expect("primaries");
        assert!((primaries[0][0] - 0.5).abs() < 1e-4);
        assert!((primaries[0][1] - 0.0).abs() < 1e-4);
        assert!((primaries[0][2] - 0.25).abs() < 1e-4);

        // Missing one colourant yields None.
        let partial = build_icc(None, &[(b"rXYZ", red), (b"gXYZ", green)]);
        assert!(read_primaries_from_bytes(&partial).is_none());
        // Too short.
        assert!(read_primaries_from_bytes(&[0u8; 16]).is_none());
    }

    #[test]
    fn matrix_inverse_and_multiply() {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(invert_matrix3(&identity), Some(identity));
        assert_eq!(
            invert_matrix3(&[[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            None
        );
        let matrix = [[2.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0, 0.0, 0.5]];
        let inverse = invert_matrix3(&matrix).unwrap();
        assert!((inverse[0][0] - 0.5).abs() < 1e-12);
        assert!((inverse[1][1] - 0.25).abs() < 1e-12);
        assert!((inverse[2][2] - 2.0).abs() < 1e-12);
        let product = multiply_matrix3(&matrix, &inverse);
        for (row, product_row) in product.iter().enumerate() {
            for (column, value) in product_row.iter().enumerate() {
                let expected = if row == column { 1.0 } else { 0.0 };
                assert!((value - expected).abs() < 1e-12);
            }
        }
        let rotation = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let rotation_inverse = invert_matrix3(&rotation).unwrap();
        assert!((rotation_inverse[0][1] - 1.0).abs() < 1e-12);
        assert!((rotation_inverse[1][0] + 1.0).abs() < 1e-12);
    }

    // --- Factory calibration ---------------------------------------------

    fn calibration_xml(mode: i32, count: usize, fill: impl Fn(usize) -> i32) -> String {
        let mut numbers = String::new();
        for index in 0..count {
            if index > 0 {
                numbers.push(',');
            }
            numbers.push_str(&fill(index).to_string());
        }
        format!(
            "<Calibration><Mode>{mode}</Mode><GMP_Feature>{numbers}</GMP_Feature></Calibration>"
        )
    }

    #[test]
    fn factory_calibration_parsing() {
        let xml = calibration_xml(3, CALIBRATION_VALUES, |index| (index % 4096) as i32);
        let table = parse_factory_calibration(&xml, 3).expect("table");
        assert_eq!(table.len(), CALIBRATION_VALUES);
        assert_eq!(table[0], 0.0);
        assert!((table[4095] - 1.0).abs() < 1e-12);
        assert!((table[4096] - 0.0).abs() < 1e-12);

        // Mode mismatch rejects the file.
        assert!(parse_factory_calibration(&xml, 4).is_none());
        // Too few values rejects the file.
        let short = calibration_xml(3, CALIBRATION_VALUES - 1, |_| 0);
        assert!(parse_factory_calibration(&short, 3).is_none());
        // Out-of-range value rejects the file.
        let overflow = calibration_xml(3, CALIBRATION_VALUES, |index| {
            if index == 10 {
                4096
            } else {
                0
            }
        });
        assert!(parse_factory_calibration(&overflow, 3).is_none());
        // Missing block.
        assert!(parse_factory_calibration("<Calibration/>", 3).is_none());
        // Digits only inside the GMP block.
        let mode_spaced = "<Mode> 7 </Mode><GMP_Feature>-1,2,3</GMP_Feature>";
        assert!(parse_factory_calibration(mode_spaced, 7).is_none());
    }
}

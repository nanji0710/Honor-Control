//! Eye-care temperature, schedule and the natural-light brightness rhythm.
//!
//! Mirrors the original C# `EyeCareController`, `EyeCareSchedule`,
//! `BrightnessRhythm` and the tone-backend selection of `EyeCareService`.
//! Pure policy is kept in plain functions so it can be unit tested without
//! hardware; the brightness rhythm helper accepts injected read/write
//! closures, with a convenience wrapper around `display::BrightnessController`.

use std::sync::{Mutex, MutexGuard};

use crate::color::{self, AmdAdlOutcome, ColorError, PixelTransformationOutcome};
use crate::display;

pub use honor_core::settings::EyeCareTemperature;

// ===========================================================================
// Eye-care temperature and gamma fallback
// ===========================================================================

/// Room-temperature RGB gains calibrated against PC Manager's IGCL 1D LUT
/// outputs: all three positions keep red and green at unity and only
/// attenuate blue (cool 0.96850, standard 0.91024, warm 0.81900).
pub fn gains(temperature: EyeCareTemperature) -> (f64, f64, f64) {
    match temperature {
        EyeCareTemperature::Cool => (1.00, 1.00, 0.96850),
        EyeCareTemperature::Warm => (1.00, 1.00, 0.81900),
        EyeCareTemperature::Standard => (1.00, 1.00, 0.91024),
    }
}

/// A display is all eye comfort needs: the curve goes to the driver, not the
/// firmware, so there is no per-model check to make.
pub fn is_eye_care_supported() -> bool {
    !display::query_active_paths().is_empty()
}

/// Applies the warm gamma-ramp curve for the stored temperature.
pub fn apply_gamma(temperature: EyeCareTemperature) -> display::GammaRampResult {
    let (red, green, blue) = gains(temperature);
    let curve = display::build_gamma_curve(red, green, blue);
    display::apply_gamma_ramp(&curve)
}

// ===========================================================================
// Eye-care schedule
// ===========================================================================

/// The eye-care interval, in whole hours. It may cross midnight (21:00 to
/// 07:00), and equal hours mean "all day".
pub fn eye_care_schedule_is_active(now_hour: i32, on_hour: i32, off_hour: i32) -> bool {
    if on_hour == off_hour {
        return true;
    }
    if on_hour < off_hour {
        now_hour >= on_hour && now_hour < off_hour
    } else {
        now_hour >= on_hour || now_hour < off_hour
    }
}

/// Whether the eye-care effect should currently be applied.
pub fn eye_care_wants_effect(
    enabled: bool,
    schedule_enabled: bool,
    now_hour: i32,
    on_hour: i32,
    off_hour: i32,
) -> bool {
    enabled && (!schedule_enabled || eye_care_schedule_is_active(now_hour, on_hour, off_hour))
}

/// True when the feature is enabled but the schedule window is closed.
pub fn eye_care_is_scheduled_off(
    enabled: bool,
    schedule_enabled: bool,
    now_hour: i32,
    on_hour: i32,
    off_hour: i32,
) -> bool {
    enabled && schedule_enabled && !eye_care_schedule_is_active(now_hour, on_hour, off_hour)
}

// ===========================================================================
// Natural light (brightness rhythm)
// ===========================================================================

pub const RHYTHM_MIN_BRIGHTNESS: i32 = 53;
pub const RHYTHM_MAX_BRIGHTNESS: i32 = 93;
pub const RHYTHM_MAX_RISE: i32 = 5;
pub const RHYTHM_MIN_BATTERY_PERCENT: u8 = 60;
pub const RHYTHM_CYCLE_SECONDS: i32 = 60;

/// How often the slider is read back during the active cycle. Fifteen
/// seconds cuts WMI wakeups while still picking up a manual change inside
/// every minute.
pub const RHYTHM_READ_INTERVAL_MS: i64 = 15_000;
pub const RHYTHM_PAUSED_INTERVAL_MS: i64 = 60_000;
pub const RHYTHM_MIN_TIMER_DELAY_MS: i64 = 100;

/// Mirror of `SYSTEM_POWER_STATUS` used by the rhythm policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemPowerStatus {
    pub ac_line_status: u8,
    pub battery_flags: u8,
    pub battery_life_percent: u8,
    pub system_status: u8,
    pub battery_life_time: u32,
    pub battery_full_life_time: u32,
}

pub fn read_power_status() -> Option<SystemPowerStatus> {
    #[cfg(windows)]
    {
        let mut raw = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
        if unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut raw) }.is_err() {
            return None;
        }
        Some(SystemPowerStatus {
            ac_line_status: raw.ACLineStatus,
            battery_flags: raw.BatteryFlag,
            battery_life_percent: raw.BatteryLifePercent,
            system_status: raw.SystemStatusFlag,
            battery_life_time: raw.BatteryLifeTime,
            battery_full_life_time: raw.BatteryFullLifeTime,
        })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Natural light requires a working internal-panel brightness control.
pub fn is_natural_light_supported() -> bool {
    display::BrightnessController::read().is_some()
}

/// Returns why the rhythm is paused, or `None` when it may run.
pub fn rhythm_block_reason(status: Option<&SystemPowerStatus>) -> Option<&'static str> {
    let Some(status) = status else {
        return Some("power status is unavailable");
    };
    // SystemStatusFlag bit 0: battery saver is on.
    if (status.system_status & 1) != 0 {
        return Some("battery saver is on");
    }
    if status.ac_line_status == 1 {
        return None;
    }
    if status.battery_life_percent == 255
        || status.battery_life_percent < RHYTHM_MIN_BATTERY_PERCENT
    {
        return Some("battery is below 60 %");
    }
    None
}

pub fn rhythm_should_run(status: Option<&SystemPowerStatus>) -> bool {
    rhythm_block_reason(status).is_none()
}

/// 0 for the first half of the minute, a cosine rise over ten seconds, then
/// a slower fall over twenty.
pub fn rhythm_rise_at(elapsed_seconds: f64) -> f64 {
    let seconds = ((elapsed_seconds % 60.0) + 60.0) % 60.0;
    let phase = if seconds < 30.0 {
        0.0
    } else if seconds < 40.0 {
        (seconds - 30.0) / 10.0
    } else {
        (60.0 - seconds) / 20.0
    };
    (1.0 - (phase * std::f64::consts::PI).cos()) / 2.0
}

pub fn rhythm_target(baseline: i32, elapsed_seconds: f64) -> i32 {
    let rise_range = RHYTHM_MAX_RISE.min(RHYTHM_MAX_BRIGHTNESS - baseline);
    baseline + (rise_range as f64 * rhythm_rise_at(elapsed_seconds)).round_ties_even() as i32
}

fn transition_to_step_up_ms(current_step: i32, rise_range: i32) -> i64 {
    let threshold = ((current_step as f64 + 0.5) / rise_range as f64).clamp(0.0, 1.0);
    let phase = (1.0 - 2.0 * threshold).clamp(-1.0, 1.0).acos() / std::f64::consts::PI;
    (30_000.0 + phase * 10_000.0).ceil() as i64 + 50
}

fn transition_to_step_down_ms(current_step: i32, rise_range: i32) -> i64 {
    let threshold = ((current_step as f64 - 0.5) / rise_range as f64).clamp(0.0, 1.0);
    let phase = (1.0 - 2.0 * threshold).clamp(-1.0, 1.0).acos() / std::f64::consts::PI;
    (60_000.0 - phase * 20_000.0).ceil() as i64 + 50
}

/// Delay until the next integer brightness step transition.
pub fn rhythm_next_step_transition_ms(elapsed_ms: i64, rise_range: i32) -> i64 {
    if rise_range <= 0 {
        return RHYTHM_READ_INTERVAL_MS;
    }
    let first_up_ms = transition_to_step_up_ms(0, rise_range);
    if elapsed_ms < 30_000 {
        return first_up_ms - elapsed_ms;
    }
    let phase = if elapsed_ms < 40_000 {
        (elapsed_ms - 30_000) as f64 / 10_000.0
    } else {
        (60_000 - elapsed_ms) as f64 / 20_000.0
    };
    let current_step = (rise_range as f64 * ((1.0 - (phase * std::f64::consts::PI).cos()) / 2.0))
        .round_ties_even() as i32;

    if elapsed_ms < 40_000 {
        if current_step < rise_range {
            RHYTHM_MIN_TIMER_DELAY_MS
                .max(transition_to_step_up_ms(current_step, rise_range) - elapsed_ms)
        } else {
            RHYTHM_MIN_TIMER_DELAY_MS
                .max(transition_to_step_down_ms(rise_range, rise_range) - elapsed_ms)
        }
    } else if current_step > 0 {
        RHYTHM_MIN_TIMER_DELAY_MS
            .max(transition_to_step_down_ms(current_step, rise_range) - elapsed_ms)
    } else {
        RHYTHM_MIN_TIMER_DELAY_MS.max((60_000 - elapsed_ms) + first_up_ms)
    }
}

/// Arms a one-shot timer for the earlier of the next manual-slider poll or
/// the next integer brightness step transition; backs off while paused.
pub fn rhythm_next_delay_ms(
    now_ms: i64,
    cycle_start_ms: i64,
    last_read_ms: i64,
    baseline: i32,
    paused: bool,
) -> i64 {
    if paused {
        return RHYTHM_PAUSED_INTERVAL_MS;
    }
    let until_read = (RHYTHM_READ_INTERVAL_MS - (now_ms - last_read_ms)).max(0);
    if baseline < RHYTHM_MIN_BRIGHTNESS || baseline >= RHYTHM_MAX_BRIGHTNESS {
        return until_read.clamp(RHYTHM_MIN_TIMER_DELAY_MS, RHYTHM_READ_INTERVAL_MS);
    }
    let rise_range = RHYTHM_MAX_RISE.min(RHYTHM_MAX_BRIGHTNESS - baseline);
    let period_ms = i64::from(RHYTHM_CYCLE_SECONDS) * 1000;
    let mut elapsed_ms = (now_ms - cycle_start_ms) % period_ms;
    if elapsed_ms < 0 {
        elapsed_ms += period_ms;
    }
    let until_step = rhythm_next_step_transition_ms(elapsed_ms, rise_range);
    until_read
        .min(until_step)
        .clamp(RHYTHM_MIN_TIMER_DELAY_MS, RHYTHM_READ_INTERVAL_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RhythmTickOutcome {
    Inactive,
    Paused,
    Idle,
    Wrote(i32),
    BaselineAdopted(i32),
    ReadFailed,
    WriteFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RhythmTickResult {
    pub outcome: RhythmTickOutcome,
    pub paused: bool,
    pub next_delay_ms: Option<i64>,
}

/// State machine behind the natural-light brightness rhythm.
///
/// The caller drives it periodically (the returned `next_delay_ms` is the
/// delay until the next interesting moment). A manual brightness change is
/// adopted as the new baseline instead of being fought.
#[derive(Debug, Clone)]
pub struct BrightnessRhythm {
    baseline: i32,
    written: i32,
    cycle_start_ms: i64,
    last_read_ms: i64,
    active: bool,
    driving: bool,
    paused: bool,
    generation: u64,
}

impl Default for BrightnessRhythm {
    fn default() -> Self {
        Self {
            baseline: 0,
            written: 0,
            cycle_start_ms: 0,
            last_read_ms: 0,
            active: false,
            driving: false,
            paused: false,
            generation: 0,
        }
    }
}

impl BrightnessRhythm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn is_driving(&self) -> bool {
        self.driving
    }

    pub fn baseline(&self) -> i32 {
        self.baseline
    }

    pub fn written(&self) -> i32 {
        self.written
    }

    /// Starts the rhythm by reading the current hardware brightness once.
    pub fn start(&mut self, now_ms: i64) -> bool {
        if self.active {
            return true;
        }
        let Some(level) = display::BrightnessController::read() else {
            return false;
        };
        self.start_with_level(level, now_ms);
        true
    }

    /// Starts from an already-read brightness level.
    pub fn start_with_level(&mut self, level: i32, now_ms: i64) -> bool {
        if self.active {
            return false;
        }
        self.baseline = level;
        self.written = level;
        self.cycle_start_ms = now_ms;
        self.last_read_ms = now_ms;
        self.active = true;
        self.driving = false;
        self.paused = false;
        true
    }

    fn detach_for_restore(&mut self) -> Option<(i32, i32)> {
        self.generation = self.generation.wrapping_add(1);
        let pending = if self.active && self.driving {
            Some((self.baseline, self.written))
        } else {
            None
        };
        self.active = false;
        self.driving = false;
        self.paused = false;
        pending
    }

    /// Stops the rhythm and restores the baseline unless the person changed
    /// the brightness in the meantime.
    pub fn stop(&mut self) -> bool {
        let mut read = || display::BrightnessController::read();
        let mut set = |level| display::BrightnessController::set(level);
        self.stop_with(&mut read, &mut set)
    }

    pub fn stop_with(
        &mut self,
        read: &mut dyn FnMut() -> Option<i32>,
        set: &mut dyn FnMut(i32) -> bool,
    ) -> bool {
        let pending = self.detach_for_restore();
        let Some((baseline, written)) = pending else {
            return false;
        };
        // Only undo what this component wrote: if the person set another
        // level in the meantime, restoring the old baseline would surprise.
        if read() == Some(written) {
            set(baseline)
        } else {
            false
        }
    }

    /// One tick using the system power status and `display::BrightnessController`.
    pub fn tick_system(&mut self, now_ms: i64) -> RhythmTickResult {
        let power = read_power_status();
        let mut read = || display::BrightnessController::read();
        let mut set = |level| display::BrightnessController::set(level);
        self.tick_with(now_ms, power.as_ref(), &mut read, &mut set)
    }

    pub fn tick_with(
        &mut self,
        now_ms: i64,
        power: Option<&SystemPowerStatus>,
        read: &mut dyn FnMut() -> Option<i32>,
        set: &mut dyn FnMut(i32) -> bool,
    ) -> RhythmTickResult {
        if !self.active {
            return RhythmTickResult {
                outcome: RhythmTickOutcome::Inactive,
                paused: self.paused,
                next_delay_ms: None,
            };
        }

        let generation = self.generation;
        let mut baseline = self.baseline;
        let mut written = self.written;
        let mut cycle_start = self.cycle_start_ms;
        let mut last_read = self.last_read_ms;
        let driving = self.driving;
        let mut paused = false;
        let mut outcome = RhythmTickOutcome::Idle;

        if rhythm_block_reason(power).is_some() {
            paused = true;
            outcome = RhythmTickOutcome::Paused;
            if driving && set(baseline) && self.active && generation == self.generation {
                self.written = baseline;
                self.driving = false;
            }
        } else {
            if now_ms - last_read >= RHYTHM_READ_INTERVAL_MS {
                last_read = now_ms;
                match read() {
                    None => {
                        if self.active && generation == self.generation {
                            self.last_read_ms = last_read;
                        }
                        outcome = RhythmTickOutcome::ReadFailed;
                    }
                    Some(level) => {
                        // Somebody moved the slider: the new level becomes the
                        // baseline and the cycle restarts.
                        if level != written {
                            baseline = level;
                            written = level;
                            cycle_start = now_ms;
                        }
                        if self.active && generation == self.generation {
                            self.last_read_ms = last_read;
                            self.baseline = baseline;
                            self.written = written;
                            self.cycle_start_ms = cycle_start;
                        }
                    }
                }
            }

            if outcome != RhythmTickOutcome::ReadFailed {
                if baseline < RHYTHM_MIN_BRIGHTNESS || baseline >= RHYTHM_MAX_BRIGHTNESS {
                    if driving && self.active && generation == self.generation {
                        self.driving = false;
                        self.written = baseline;
                    }
                } else {
                    let target = rhythm_target(baseline, (now_ms - cycle_start) as f64 / 1000.0);
                    if target != written {
                        // Read live brightness right before writing a stepped
                        // target so a manual change inside the poll gap becomes
                        // the new baseline instead of being overwritten.
                        match read() {
                            None => outcome = RhythmTickOutcome::ReadFailed,
                            Some(live_level) => {
                                if live_level != written {
                                    if self.active && generation == self.generation {
                                        self.baseline = live_level;
                                        self.written = live_level;
                                        self.cycle_start_ms = now_ms;
                                        self.last_read_ms = now_ms;
                                        self.driving = false;
                                    }
                                    outcome = RhythmTickOutcome::BaselineAdopted(live_level);
                                } else if self.active && generation == self.generation {
                                    if set(target) {
                                        if self.active && generation == self.generation {
                                            self.written = target;
                                            self.driving = true;
                                        }
                                        outcome = RhythmTickOutcome::Wrote(target);
                                    } else {
                                        outcome = RhythmTickOutcome::WriteFailed;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let next_delay_ms = if self.active {
            Some(rhythm_next_delay_ms(
                now_ms,
                self.cycle_start_ms,
                self.last_read_ms,
                self.baseline,
                paused,
            ))
        } else {
            None
        };
        if self.active {
            self.paused = paused;
        }
        RhythmTickResult {
            outcome,
            paused,
            next_delay_ms,
        }
    }

    /// Arms the next wake-up relative to `now_ms`, or `None` when inactive.
    pub fn next_delay_ms(&self, now_ms: i64) -> Option<i64> {
        if !self.active {
            None
        } else {
            Some(rhythm_next_delay_ms(
                now_ms,
                self.cycle_start_ms,
                self.last_read_ms,
                self.baseline,
                self.paused,
            ))
        }
    }
}

// ===========================================================================
// Eye-care tone backend selection (1D LUT B / AMD ADL / gamma ramp)
// ===========================================================================

#[derive(Debug, Clone, Default, PartialEq)]
struct ToneState {
    applied: bool,
    gamma_applied: bool,
    adl_applied: bool,
    adl_temperature: Option<EyeCareTemperature>,
    one_d_lut_active: bool,
    one_d_lut_eye_care: bool,
    one_d_lut_temperature: Option<EyeCareTemperature>,
    one_d_lut_comfort: bool,
    last_error: Option<ColorError>,
}

fn fail_tone(state: &mut ToneState, error: ColorError) -> Result<bool, ColorError> {
    state.last_error = Some(error.clone());
    Err(error)
}

fn gamma_error(outcome: display::GammaRampOutcome) -> ColorError {
    match outcome {
        display::GammaRampOutcome::NoDisplay => ColorError::NoDisplay,
        display::GammaRampOutcome::WriteFailed => ColorError::ToneRejected,
        display::GammaRampOutcome::Unsupported => ColorError::HdrActive,
        display::GammaRampOutcome::Applied => {
            ColorError::Message("unexpected gamma outcome".to_string())
        }
    }
}

fn restore_adl_locked(state: &mut ToneState) -> bool {
    if color::amd_adl_restore() {
        state.adl_applied = false;
        state.applied = false;
        true
    } else {
        // Keep the applied flag set so disabling eye care or exiting retries.
        state.adl_applied = true;
        state.applied = false;
        false
    }
}

fn can_reuse_adl_state(
    force: bool,
    adl_applied: bool,
    applied: bool,
    error_none: bool,
    saved_temperature: Option<EyeCareTemperature>,
    temperature: EyeCareTemperature,
) -> bool {
    !force && adl_applied && applied && error_none && saved_temperature == Some(temperature)
}

fn sync_one_d_lut_locked(
    state: &mut ToneState,
    want_eye_care: bool,
    temperature: EyeCareTemperature,
    want_comfort: bool,
    force: bool,
) -> Result<bool, ColorError> {
    if !want_eye_care && !want_comfort {
        if !state.one_d_lut_active {
            if color::has_one_d_lut_backup() && color::restore_one_d_lut_native_raw() {
                color::clear_one_d_lut_active();
            }
            state.applied = false;
            if let Some(error) = state.last_error.clone() {
                return Err(error);
            }
            return Ok(false);
        }
        if !color::restore_one_d_lut_native_raw() {
            return fail_tone(state, ColorError::RestoreFailed);
        }
        color::clear_one_d_lut_active();
        state.one_d_lut_active = false;
        state.one_d_lut_eye_care = false;
        state.one_d_lut_comfort = false;
        state.applied = false;
        state.last_error = None;
        return Ok(false);
    }

    if !force
        && state.one_d_lut_active
        && state.last_error.is_none()
        && state.one_d_lut_eye_care == want_eye_care
        && state.one_d_lut_temperature == Some(temperature)
        && state.one_d_lut_comfort == want_comfort
        && (!want_eye_care || state.applied)
    {
        return Ok(true);
    }

    color::mark_one_d_lut_active();
    let result = color::apply_one_d_lut_eye_care(want_eye_care, temperature, want_comfort);
    if result.outcome == PixelTransformationOutcome::Applied {
        state.one_d_lut_active = true;
        state.one_d_lut_eye_care = want_eye_care;
        state.one_d_lut_temperature = Some(temperature);
        state.one_d_lut_comfort = want_comfort;
        state.applied = want_eye_care;
        state.last_error = None;
        return Ok(true);
    }
    state.applied = false;
    let error = match result.outcome {
        PixelTransformationOutcome::Unavailable => ColorError::OneDLutUnavailable,
        _ => {
            if result.error.is_finite() {
                ColorError::ReadbackMismatch {
                    max_error: result.error,
                }
            } else {
                ColorError::ToneRejected
            }
        }
    };
    fail_tone(state, error)
}

fn sync_adl_locked(
    state: &mut ToneState,
    want_eye_care: bool,
    temperature: EyeCareTemperature,
    force: bool,
) -> Result<bool, ColorError> {
    if !want_eye_care {
        if !state.adl_applied && !color::amd_adl_has_pending_originals() {
            state.applied = false;
            if let Some(error) = state.last_error.clone() {
                return Err(error);
            }
            return Ok(false);
        }
        if restore_adl_locked(state) {
            state.applied = false;
            state.last_error = None;
            return Ok(false);
        }
        return fail_tone(state, ColorError::AmdAdlRestoreFailed);
    }

    if can_reuse_adl_state(
        force,
        state.adl_applied,
        state.applied,
        state.last_error.is_none(),
        state.adl_temperature,
        temperature,
    ) {
        return Ok(true);
    }

    let result = color::amd_adl_apply(temperature);
    if result.outcome == AmdAdlOutcome::Applied {
        state.adl_applied = true;
        state.adl_temperature = Some(temperature);
        state.applied = true;
        state.last_error = None;
        return Ok(true);
    }

    let mut restore_failed = false;
    if result.outcome == AmdAdlOutcome::HdrActive
        && (state.adl_applied || color::amd_adl_has_pending_originals())
    {
        restore_failed = !restore_adl_locked(state);
    }
    state.applied = false;
    if color::amd_adl_has_pending_originals() {
        state.adl_applied = true;
    }
    let error = if restore_failed {
        ColorError::AmdAdlRestoreFailed
    } else {
        match result.outcome {
            AmdAdlOutcome::HdrActive => ColorError::HdrActive,
            AmdAdlOutcome::NoDisplay => ColorError::NoDisplay,
            AmdAdlOutcome::Failed => ColorError::ToneRejected,
            AmdAdlOutcome::Unavailable | AmdAdlOutcome::Applied => ColorError::AmdAdlUnavailable,
        }
    };
    fail_tone(state, error)
}

fn sync_tone_locked(
    state: &mut ToneState,
    want_eye_care: bool,
    temperature: EyeCareTemperature,
    want_comfort: bool,
    force: bool,
) -> Result<bool, ColorError> {
    // Prefer Intel's 3-channel 1D LUT B: eye comfort and comfort display share
    // it while the 3D LUT remains free for colour spaces.
    if color::one_d_lut_available() {
        if state.gamma_applied {
            if !display::restore_gamma_ramp() {
                return fail_tone(state, ColorError::GammaRestoreFailed);
            }
            state.gamma_applied = false;
        }
        if state.adl_applied || color::amd_adl_has_pending_originals() {
            if !restore_adl_locked(state) {
                return fail_tone(state, ColorError::AmdAdlRestoreFailed);
            }
            state.last_error = None;
        }
        return sync_one_d_lut_locked(state, want_eye_care, temperature, want_comfort, force);
    }

    if state.one_d_lut_active {
        if !color::restore_one_d_lut_native_raw() {
            return fail_tone(state, ColorError::RestoreFailed);
        }
        color::clear_one_d_lut_active();
        state.one_d_lut_active = false;
        state.one_d_lut_eye_care = false;
        state.one_d_lut_comfort = false;
    }

    if color::amd_adl_is_available() {
        if state.gamma_applied {
            if !display::restore_gamma_ramp() {
                return fail_tone(state, ColorError::GammaRestoreFailed);
            }
            state.gamma_applied = false;
        }
        return sync_adl_locked(state, want_eye_care, temperature, force);
    }

    if state.adl_applied || color::amd_adl_has_pending_originals() {
        if !restore_adl_locked(state) {
            return fail_tone(state, ColorError::AmdAdlRestoreFailed);
        }
        state.last_error = None;
    }

    if !force && want_eye_care == state.gamma_applied {
        if let Some(error) = state.last_error.clone() {
            return Err(error);
        }
        return Ok(state.gamma_applied);
    }

    if want_eye_care {
        let result = apply_gamma(temperature);
        if result.outcome == display::GammaRampOutcome::Applied {
            state.gamma_applied = true;
            state.applied = true;
            state.last_error = None;
            return Ok(true);
        }
        state.gamma_applied = false;
        state.applied = false;
        return fail_tone(state, gamma_error(result.outcome));
    }

    if !state.gamma_applied {
        if let Some(error) = state.last_error.clone() {
            return Err(error);
        }
        return Ok(false);
    }
    if !display::restore_gamma_ramp() {
        return fail_tone(state, ColorError::GammaRestoreFailed);
    }
    state.gamma_applied = false;
    state.applied = false;
    state.last_error = None;
    Ok(false)
}

/// Stateful coordinator for the eye-care tone backends, mirroring the backend
/// selection in C# `EyeCareService`.
///
/// Typical use:
/// * call [`sync`](Self::sync) with the stored eye-care enabled flag,
///   temperature and whether the screen mode is `Comfort`, whenever settings
///   change, on resume and on display changes (pass `force = true` for the
///   last two);
/// * call [`restore`](Self::restore) on exit.
#[derive(Debug, Default)]
pub struct EyeCareToneController {
    state: Mutex<ToneState>,
}

impl EyeCareToneController {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_state(&self) -> MutexGuard<'_, ToneState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// True when the last sync produced an effective eye-care tone.
    pub fn is_applied(&self) -> bool {
        self.lock_state().applied
    }

    pub fn is_gamma_applied(&self) -> bool {
        self.lock_state().gamma_applied
    }

    pub fn is_adl_applied(&self) -> bool {
        self.lock_state().adl_applied
    }

    pub fn is_one_d_lut_active(&self) -> bool {
        self.lock_state().one_d_lut_active
    }

    pub fn last_error(&self) -> Option<ColorError> {
        self.lock_state().last_error.clone()
    }

    /// Brings the active tone backend in line with the requested settings.
    /// Returns `true` when the backend reports the requested effect applied
    /// (`C# EyeCareOutcome.Applied`).
    pub fn sync(
        &self,
        want_eye_care: bool,
        temperature: EyeCareTemperature,
        want_comfort: bool,
        force: bool,
    ) -> Result<bool, ColorError> {
        let mut state = self.lock_state();
        sync_tone_locked(&mut state, want_eye_care, temperature, want_comfort, force)
    }

    /// Restores every backend that may still be applied, matching C# Dispose.
    pub fn restore(&self) -> Result<(), ColorError> {
        let mut state = self.lock_state();
        let mut first_error = None;

        if state.gamma_applied {
            if display::restore_gamma_ramp() {
                state.gamma_applied = false;
            } else if first_error.is_none() {
                first_error = Some(ColorError::GammaRestoreFailed);
            }
        }
        if state.adl_applied || color::amd_adl_has_pending_originals() {
            if !restore_adl_locked(&mut state) && first_error.is_none() {
                first_error = Some(ColorError::AmdAdlRestoreFailed);
            }
        }
        if state.one_d_lut_active {
            if color::restore_one_d_lut_native_raw() {
                color::clear_one_d_lut_active();
                state.one_d_lut_active = false;
                state.one_d_lut_eye_care = false;
                state.one_d_lut_comfort = false;
            } else if first_error.is_none() {
                first_error = Some(ColorError::RestoreFailed);
            }
        }
        state.applied = false;
        match first_error {
            Some(error) => {
                state.last_error = Some(error.clone());
                Err(error)
            }
            None => {
                state.last_error = None;
                Ok(())
            }
        }
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_gains() {
        assert_eq!(gains(EyeCareTemperature::Cool), (1.0, 1.0, 0.96850));
        assert_eq!(gains(EyeCareTemperature::Standard), (1.0, 1.0, 0.91024));
        assert_eq!(gains(EyeCareTemperature::Warm), (1.0, 1.0, 0.81900));
    }

    #[test]
    fn schedule_windows_and_midnight() {
        // Equal hours mean all day.
        for hour in 0..24 {
            assert!(eye_care_schedule_is_active(hour, 5, 5));
        }
        // Daytime interval.
        assert!(!eye_care_schedule_is_active(8, 9, 17));
        assert!(eye_care_schedule_is_active(9, 9, 17));
        assert!(eye_care_schedule_is_active(16, 9, 17));
        assert!(!eye_care_schedule_is_active(17, 9, 17));
        // Overnight interval.
        assert!(eye_care_schedule_is_active(21, 21, 7));
        assert!(eye_care_schedule_is_active(23, 21, 7));
        assert!(eye_care_schedule_is_active(0, 21, 7));
        assert!(eye_care_schedule_is_active(6, 21, 7));
        assert!(!eye_care_schedule_is_active(7, 21, 7));
        assert!(!eye_care_schedule_is_active(20, 21, 7));
    }

    #[test]
    fn effect_wants_and_scheduled_off() {
        assert!(eye_care_wants_effect(true, false, 0, 9, 17));
        assert!(eye_care_wants_effect(true, true, 10, 9, 17));
        assert!(!eye_care_wants_effect(true, true, 20, 9, 17));
        assert!(!eye_care_wants_effect(false, false, 0, 9, 17));
        assert!(eye_care_is_scheduled_off(true, true, 20, 9, 17));
        assert!(!eye_care_is_scheduled_off(true, false, 20, 9, 17));
        assert!(!eye_care_is_scheduled_off(false, true, 20, 9, 17));
    }

    #[test]
    fn rhythm_shape_and_targets() {
        assert_eq!(rhythm_rise_at(0.0), 0.0);
        assert_eq!(rhythm_rise_at(30.0), 0.0);
        assert!((rhythm_rise_at(35.0) - 0.5).abs() < 1e-12);
        assert!((rhythm_rise_at(40.0) - 1.0).abs() < 1e-12);
        assert!((rhythm_rise_at(50.0) - 0.5).abs() < 1e-12);
        assert!((rhythm_rise_at(60.0) - 0.0).abs() < 1e-12);
        assert!((rhythm_rise_at(-25.0) - rhythm_rise_at(35.0)).abs() < 1e-12);

        assert_eq!(rhythm_target(53, 0.0), 53);
        assert_eq!(rhythm_target(53, 35.0), 55);
        assert_eq!(rhythm_target(53, 40.0), 58);
        // Banker's rounding: 5 * 0.5 = 2.5 rounds to 2.
        assert_eq!(rhythm_target(60, 35.0), 62);
        // Near the upper bound the rise is clamped to the remaining room.
        assert_eq!(rhythm_target(92, 40.0), 93);
        assert_eq!(rhythm_target(90, 40.0), 93);
    }

    #[test]
    fn rhythm_next_delay_and_step_transitions() {
        assert_eq!(
            rhythm_next_delay_ms(0, 0, 0, 60, true),
            RHYTHM_PAUSED_INTERVAL_MS
        );
        // Fresh cycle: the 15 s read poll is earlier than the first step.
        assert_eq!(rhythm_next_delay_ms(0, 0, 0, 60, false), 15_000);
        // Out-of-range baseline still polls on the read interval.
        assert_eq!(rhythm_next_delay_ms(0, 0, 0, 52, false), 15_000);
        assert_eq!(rhythm_next_delay_ms(5_000, 0, 0, 52, false), 10_000);
        // Clamp to the minimum timer delay.
        assert_eq!(rhythm_next_delay_ms(14_999, 0, 0, 52, false), 100);

        // First step up is around 32.1 s; at that point the delay is tiny and
        // gets clamped to the minimum.
        let first_up = rhythm_next_step_transition_ms(0, 5);
        assert!(first_up > 30_000 && first_up < 35_000);
        let delay_at_boundary = rhythm_next_delay_ms(first_up - 51, 0, first_up - 51, 60, false);
        assert_eq!(delay_at_boundary, RHYTHM_MIN_TIMER_DELAY_MS);

        // No room to rise means no step transition; fall back to read poll.
        assert_eq!(
            rhythm_next_step_transition_ms(35_000, 0),
            RHYTHM_READ_INTERVAL_MS
        );
        // Delay never leaves the allowed range.
        for elapsed in (0..60_000).step_by(1_000) {
            let delay = rhythm_next_step_transition_ms(elapsed, 5);
            assert!(delay >= RHYTHM_MIN_TIMER_DELAY_MS);
            let poll_delay = rhythm_next_delay_ms(elapsed, 0, elapsed, 60, false);
            assert!((100..=15_000).contains(&poll_delay));
        }
    }

    #[test]
    fn rhythm_power_status_policy() {
        assert_eq!(
            rhythm_block_reason(None),
            Some("power status is unavailable")
        );
        let base = SystemPowerStatus {
            ac_line_status: 1,
            battery_flags: 0,
            battery_life_percent: 100,
            system_status: 0,
            battery_life_time: 0,
            battery_full_life_time: 0,
        };
        assert!(rhythm_should_run(Some(&base)));

        let saver = SystemPowerStatus {
            system_status: 1,
            ..base
        };
        assert_eq!(
            rhythm_block_reason(Some(&saver)),
            Some("battery saver is on")
        );
        assert!(!rhythm_should_run(Some(&saver)));

        let battery_ok = SystemPowerStatus {
            ac_line_status: 0,
            battery_life_percent: 60,
            ..base
        };
        assert!(rhythm_should_run(Some(&battery_ok)));
        let battery_low = SystemPowerStatus {
            battery_life_percent: 59,
            ..battery_ok
        };
        assert_eq!(
            rhythm_block_reason(Some(&battery_low)),
            Some("battery is below 60 %")
        );
        let battery_unknown = SystemPowerStatus {
            battery_life_percent: 255,
            ..battery_ok
        };
        assert!(rhythm_block_reason(Some(&battery_unknown)).is_some());
    }

    #[test]
    fn rhythm_state_machine_curve_manual_change_and_pause() {
        use std::cell::{Cell, RefCell};

        let ac = SystemPowerStatus {
            ac_line_status: 1,
            battery_life_percent: 100,
            ..SystemPowerStatus::default()
        };
        let current = Cell::new(60i32);
        let writes = RefCell::new(Vec::<i32>::new());
        let mut read = || Some(current.get());
        let mut set = |level: i32| {
            current.set(level);
            writes.borrow_mut().push(level);
            true
        };

        let mut rhythm = BrightnessRhythm::new();
        assert!(rhythm.start_with_level(60, 0));
        assert!(rhythm.is_active());
        assert!(!rhythm.is_driving());

        // At t=0 the target equals the baseline, so nothing is written.
        let result = rhythm.tick_with(0, Some(&ac), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::Idle);
        assert!(!result.paused);
        assert!(writes.borrow().is_empty());

        // At t=40 s the target is 65 and is written.
        let result = rhythm.tick_with(40_000, Some(&ac), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::Wrote(65));
        assert_eq!(*writes.borrow(), vec![65]);
        assert!(rhythm.is_driving());
        assert_eq!(rhythm.written(), 65);
        assert_eq!(rhythm.baseline(), 60);

        // A manual change inside the 15 s poll gap is adopted, not fought.
        current.set(70);
        let result = rhythm.tick_with(45_000, Some(&ac), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::BaselineAdopted(70));
        assert_eq!(rhythm.baseline(), 70);
        assert_eq!(rhythm.written(), 70);
        assert!(!rhythm.is_driving());
        assert_eq!(*writes.borrow(), vec![65]);

        // Battery saver pauses and restores the baseline.
        let current = Cell::new(60i32);
        let writes = RefCell::new(Vec::<i32>::new());
        let mut read = || Some(current.get());
        let mut set = |level: i32| {
            current.set(level);
            writes.borrow_mut().push(level);
            true
        };
        let mut rhythm = BrightnessRhythm::new();
        rhythm.start_with_level(60, 0);
        let result = rhythm.tick_with(40_000, Some(&ac), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::Wrote(65));
        let paused = SystemPowerStatus {
            system_status: 1,
            ..ac
        };
        let result = rhythm.tick_with(55_000, Some(&paused), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::Paused);
        assert!(result.paused);
        assert_eq!(result.next_delay_ms, Some(60_000));
        assert_eq!(current.get(), 60);
        assert!(!rhythm.is_driving());

        // Stop restores the baseline only when nobody changed the slider.
        let mut rhythm = BrightnessRhythm::new();
        rhythm.start_with_level(60, 0);
        let result = rhythm.tick_with(40_000, Some(&ac), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::Wrote(65));
        assert!(rhythm.stop_with(&mut read, &mut set));
        assert_eq!(current.get(), 60);
        assert!(!rhythm.is_active());

        let mut rhythm = BrightnessRhythm::new();
        rhythm.start_with_level(60, 0);
        let result = rhythm.tick_with(40_000, Some(&ac), &mut read, &mut set);
        assert_eq!(result.outcome, RhythmTickOutcome::Wrote(65));
        current.set(70);
        assert!(!rhythm.stop_with(&mut read, &mut set));
        assert_eq!(current.get(), 70);
    }

    #[test]
    fn adl_reuse_state_rules() {
        assert!(can_reuse_adl_state(
            false,
            true,
            true,
            true,
            Some(EyeCareTemperature::Warm),
            EyeCareTemperature::Warm
        ));
        assert!(!can_reuse_adl_state(
            true,
            true,
            true,
            true,
            Some(EyeCareTemperature::Warm),
            EyeCareTemperature::Warm
        ));
        assert!(!can_reuse_adl_state(
            false,
            false,
            true,
            true,
            Some(EyeCareTemperature::Warm),
            EyeCareTemperature::Warm
        ));
        assert!(!can_reuse_adl_state(
            false,
            true,
            false,
            true,
            Some(EyeCareTemperature::Warm),
            EyeCareTemperature::Warm
        ));
        assert!(!can_reuse_adl_state(
            false,
            true,
            true,
            false,
            Some(EyeCareTemperature::Warm),
            EyeCareTemperature::Warm
        ));
        assert!(!can_reuse_adl_state(
            false,
            true,
            true,
            true,
            Some(EyeCareTemperature::Cool),
            EyeCareTemperature::Warm
        ));
    }
}

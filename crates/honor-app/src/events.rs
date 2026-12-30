//! HONOR `OemWMIEvent` dispatch, hardware function keys and mute-key controls.
//!
//! Ports the behavior of `Features/Performance/PowerModeEventService.cs`,
//! `Features/Keyboard/HotkeyBindings.cs`, `Features/Keyboard/SystemKeys.cs`,
//! `Features/MediaKeys/MicMuteService.cs` / `MicMuteLedController.cs` and
//! `Features/MediaKeys/CameraMuteService.cs` / `CameraMuteController.cs`.
//!
//! Pure decision helpers (event debounce, hotkey resolution, microphone LED
//! epoch rules, camera grant state) live at the top so they can be unit-tested
//! without hardware. Runtime work is split across dedicated threads:
//!
//! * the WMI watcher thread from `honor_platform::wmi_events` only enqueues codes;
//! * the dispatch thread applies state changes and starts hotkey actions;
//! * the microphone worker owns the thread-affine Core Audio COM objects;
//! * the camera worker serializes registry toggles and access grants.

#![allow(dead_code)]

use std::collections::{BTreeSet, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use honor_audio::core_audio::{
    ComApartment, DeviceEnumerator, DeviceNotificationClient, DeviceNotificationHandler,
    VolumeNotificationClient, VolumeNotificationHandler, DATA_FLOW_CAPTURE, ERROR_NOT_FOUND_HR,
    ROLE_CONSOLE,
};
use honor_core::performance::{performance_block_reason, PerformanceBlockReason};
use honor_core::settings::{
    codec, keys, FnLockMode, HotkeyAction, HotkeyKey, KeepAwakeDuration,
    KeyboardBacklightLevel, WinKeyLockMode,
};
use honor_devices::input::{system_keys, TouchscreenController};
use honor_platform::privileged;
use honor_platform::wmi::{WmiError, WmiSession, DEFAULT_METHOD};
use honor_platform::wmi_events::{
    self, ChargerEventKind, EventLogLevel, HotkeyEventAction,
};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SAM_FLAGS, REG_VALUE_TYPE,
};

use crate::log;
use crate::store;

pub const HOTKEY_DEBOUNCE_MS: u64 = 400;
pub const POWER_MODE_DEBOUNCE_MS: u64 = 500;
pub const TOGGLE_AFTER_EXPLICIT_SUPPRESS_MS: u64 = 1_500;
pub const RESUME_SETTLE_MS: u64 = 2_000;
pub const RESUME_DEBOUNCE_MS: u64 = 10_000;
pub const ACPI_GRANT_RETRY_MS: u64 = 5 * 60 * 1_000;

const ACPI_GROUP_POWER: u8 = 0x04;
const ACPI_COMMAND_MIC_MUTE_LED: u8 = 0x0B;
const ACPI_GROUP_DISPLAY: u8 = 0x06;
const ACPI_COMMAND_BRIGHTNESS: u8 = 0x35;
const ACPI_BRIGHTNESS_UP: u8 = 0x00;
const ACPI_BRIGHTNESS_DOWN: u8 = 0x01;

const CAMERA_SETTINGS_PATH: &str = r"SOFTWARE\HONOR\ASvidDMFT\Settings";
const CAMERA_STATUS_VALUE: &str = "CameraStatus";

// Win32 virtual-key codes for SystemKeys.Press.
const VK_VOLUME_MUTE: u8 = 0xAD;
const VK_VOLUME_DOWN: u8 = 0xAE;
const VK_VOLUME_UP: u8 = 0xAF;
const VK_MEDIA_NEXT_TRACK: u8 = 0xB0;
const VK_MEDIA_PREV_TRACK: u8 = 0xB1;
const VK_MEDIA_PLAY_PAUSE: u8 = 0xB3;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// A shell-card request produced by a hardware key or event.
///
/// The host formats and localizes the actual text/icon; only the semantic
/// result is carried here, matching the C# `ShowNotification` call sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventNotification {
    PerformanceMode(bool),
    PerformanceModeBlocked(PerformanceBlockReason),
    Backlight(KeyboardBacklightLevel),
    MicrophoneMuted(bool),
    CameraOff(bool),
    CameraUnsupported,
    TouchpadDisabled(bool),
    RefreshRate { hertz: u32, rates: Vec<u32> },
    TouchscreenOff(bool),
    WinKeyLock(WinKeyLockMode),
}

/// Host callbacks. Required closure fields cover the actions every event
/// handler needs; optional fields let the app supply privileged/UI flows.
///
/// * `run_privileged(argument, value)` runs one queued hardware command through
///   the single privileged slot (`Elevation::Interactive`) and returns whether
///   the hardware write was applied. Arguments used here are `--apply-keyboard-backlight`,
///   `--apply-power-unlock` and `--apply-touchscreen-off`.
/// * `grant_camera_access(interactive)` runs the privileged ACL grant for
///   `HKLM\SOFTWARE\HONOR\ASvidDMFT\Settings` (`--grant-camera-access`) and
///   returns true on success.
/// * `set_camera_off_privileged(off)` writes `CameraStatus` from the privileged
///   task (`--apply-camera-off`) and returns true on success.
/// * `grant_acpi_access(interactive)` runs the privileged ACPI data-block grant
///   (`--grant-brightness-access`) and returns true on success.
pub struct EventHandlers {
    pub show_panel: Arc<dyn Fn() + Send + Sync>,
    pub notify: Arc<dyn Fn(EventNotification) + Send + Sync>,
    pub refresh_state: Arc<dyn Fn() + Send + Sync>,
    pub run_privileged: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
    pub toggle_performance_mode: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called after a `0x2A0`/`0x2A1` event with `(enabled, from_key)`.
    pub on_performance_mode_changed: Option<Arc<dyn Fn(bool, bool) + Send + Sync>>,
    pub grant_camera_access: Option<Arc<dyn Fn(bool) -> bool + Send + Sync>>,
    pub set_camera_off_privileged: Option<Arc<dyn Fn(bool) -> bool + Send + Sync>>,
    pub grant_acpi_access: Option<Arc<dyn Fn(bool) -> bool + Send + Sync>>,
    pub request_mode_readback: Option<Arc<dyn Fn() + Send + Sync>>,
    pub request_silent_mode_refresh: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_charger_event: Option<Arc<dyn Fn(ChargerEventKind) + Send + Sync>>,
    pub on_power_line_changed: Option<Arc<dyn Fn(bool, bool) + Send + Sync>>,
    pub on_display_resume: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_display_off: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_touchpad_changed: Option<Arc<dyn Fn(bool) + Send + Sync>>,
}

impl EventHandlers {
    pub fn new(
        show_panel: impl Fn() + Send + Sync + 'static,
        notify: impl Fn(EventNotification) + Send + Sync + 'static,
        refresh_state: impl Fn() + Send + Sync + 'static,
        run_privileged: impl Fn(&str, &str) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            show_panel: Arc::new(show_panel),
            notify: Arc::new(notify),
            refresh_state: Arc::new(refresh_state),
            run_privileged: Arc::new(run_privileged),
            toggle_performance_mode: None,
            on_performance_mode_changed: None,
            grant_camera_access: None,
            set_camera_off_privileged: None,
            grant_acpi_access: None,
            request_mode_readback: None,
            request_silent_mode_refresh: None,
            on_charger_event: None,
            on_power_line_changed: None,
            on_display_resume: None,
            on_display_off: None,
            on_touchpad_changed: None,
        }
    }

    pub fn with_toggle_performance_mode(
        mut self,
        handler: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        self.toggle_performance_mode = Some(Arc::new(handler));
        self
    }

    pub fn with_performance_mode_changed(
        mut self,
        handler: impl Fn(bool, bool) + Send + Sync + 'static,
    ) -> Self {
        self.on_performance_mode_changed = Some(Arc::new(handler));
        self
    }

    pub fn with_camera_access(
        mut self,
        grant: impl Fn(bool) -> bool + Send + Sync + 'static,
        set_privileged: impl Fn(bool) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.grant_camera_access = Some(Arc::new(grant));
        self.set_camera_off_privileged = Some(Arc::new(set_privileged));
        self
    }

    pub fn with_grant_camera_access(
        mut self,
        grant: impl Fn(bool) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.grant_camera_access = Some(Arc::new(grant));
        self
    }

    pub fn with_set_camera_off_privileged(
        mut self,
        set_privileged: impl Fn(bool) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.set_camera_off_privileged = Some(Arc::new(set_privileged));
        self
    }

    pub fn with_acpi_grant(mut self, grant: impl Fn(bool) -> bool + Send + Sync + 'static) -> Self {
        self.grant_acpi_access = Some(Arc::new(grant));
        self
    }

    pub fn with_mode_readbacks(
        mut self,
        request_mode: impl Fn() + Send + Sync + 'static,
        request_silent: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        self.request_mode_readback = Some(Arc::new(request_mode));
        self.request_silent_mode_refresh = Some(Arc::new(request_silent));
        self
    }

    pub fn with_charger_handler(
        mut self,
        handler: impl Fn(ChargerEventKind) + Send + Sync + 'static,
    ) -> Self {
        self.on_charger_event = Some(Arc::new(handler));
        self
    }

    pub fn with_power_line_handler(
        mut self,
        handler: impl Fn(bool, bool) + Send + Sync + 'static,
    ) -> Self {
        self.on_power_line_changed = Some(Arc::new(handler));
        self
    }

    pub fn with_display_handlers(
        mut self,
        resume: impl Fn() + Send + Sync + 'static,
        off: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        self.on_display_resume = Some(Arc::new(resume));
        self.on_display_off = Some(Arc::new(off));
        self
    }

    pub fn with_touchpad_handler(
        mut self,
        handler: impl Fn(bool) + Send + Sync + 'static,
    ) -> Self {
        self.on_touchpad_changed = Some(Arc::new(handler));
        self
    }
}

// ---------------------------------------------------------------------------
// Pure state machines and helpers
// ---------------------------------------------------------------------------

/// Hotkey binding resolution: stored `Hotkey.<Key>` value or the key's default.
pub fn resolve_hotkey_action(key: HotkeyKey, stored_raw: Option<&str>) -> HotkeyAction {
    codec::resolve_hotkey_binding(key, stored_raw)
}

/// Sliding debounce used by C# `Accept` and the Fn+P burst filter. A suppressed
/// event still pushes the window forward, so a burst yields exactly one action.
pub fn accept_debounced(last: &mut Option<u64>, now_ms: u64, threshold_ms: u64) -> bool {
    match last.replace(now_ms) {
        Some(previous) => now_ms.saturating_sub(previous) >= threshold_ms,
        None => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicLedUpdateDecision {
    Apply,
    AlreadyCurrent,
    Superseded,
}

/// Exact port of `MicMuteService.EvaluateLedUpdate`.
pub fn evaluate_led_update(
    captured_epoch: u64,
    current_epoch: u64,
    current_led_state: Option<bool>,
    target_muted: bool,
    force: bool,
) -> MicLedUpdateDecision {
    if captured_epoch != current_epoch {
        return MicLedUpdateDecision::Superseded;
    }
    if force || current_led_state != Some(target_muted) {
        MicLedUpdateDecision::Apply
    } else {
        MicLedUpdateDecision::AlreadyCurrent
    }
}

pub fn should_apply_led_update(
    captured_epoch: u64,
    current_epoch: u64,
    current_led_state: Option<bool>,
    target_muted: bool,
    force: bool,
) -> bool {
    evaluate_led_update(
        captured_epoch,
        current_epoch,
        current_led_state,
        target_muted,
        force,
    ) == MicLedUpdateDecision::Apply
}

pub fn should_report_toggle(decision: MicLedUpdateDecision) -> bool {
    decision != MicLedUpdateDecision::Superseded
}

pub fn is_stable_epoch_snapshot(epoch_before: u64, epoch_after: u64) -> bool {
    epoch_before == epoch_after
}

pub fn should_keep_toggle_after_supersede(live_mute: Option<bool>, target: bool) -> bool {
    live_mute == Some(target)
}

/// State-machine core of `MicMuteService` (single-threaded worker only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MicMuteCore {
    /// `None` means the LED state is unknown (-1 in the C# build).
    pub led_state: Option<bool>,
    pub last_notified_mute: Option<bool>,
    pub epoch: u64,
}

impl MicMuteCore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes one audio-engine notification. Returns true when the mute flag
    /// actually flipped (the epoch advanced and listeners should refresh).
    pub fn on_volume_notify(&mut self, muted: bool) -> bool {
        let previous = self.last_notified_mute.replace(muted);
        let changed = previous != Some(muted);
        if changed {
            self.epoch = self.epoch.wrapping_add(1);
        }
        changed
    }

    /// Marks our own toggle target before advancing the epoch; audio-engine
    /// echo notifications then see an equal value and do not advance it again.
    pub fn mark_toggle_target(&mut self, target: bool) -> u64 {
        self.last_notified_mute = Some(target);
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }

    pub fn should_refresh_led(&self, muted: bool) -> bool {
        self.led_state != Some(muted)
    }
}

/// Pure port of `CameraMuteController.IsCameraOff` value decoding: missing
/// value means the camera is on, only an explicit DWORD 0 means off.
pub fn camera_off_from_status_value(raw: Option<u32>) -> bool {
    matches!(raw, Some(0))
}

pub fn camera_toggle_target(currently_off: bool) -> bool {
    !currently_off
}

/// Session-level grant bookkeeping from `CameraMuteService.GrantAccessOnce`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CameraGrantState {
    access_requested: bool,
}

impl CameraGrantState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_requested(&self) -> bool {
        self.access_requested
    }

    pub fn should_prepare(
        &self,
        supported: bool,
        write_allowed: bool,
        tasks_available: bool,
    ) -> bool {
        !self.access_requested && supported && !write_allowed && tasks_available
    }

    /// Returns true only for the caller that is allowed to start a grant.
    pub fn begin_grant(&mut self) -> bool {
        if self.access_requested {
            false
        } else {
            self.access_requested = true;
            true
        }
    }

    /// Records the grant result. A failure clears the flag so a later press
    /// retries; a success keeps the fast path marked ready.
    pub fn complete(&mut self, succeeded: bool) -> bool {
        if !succeeded {
            self.access_requested = false;
        }
        succeeded
    }
}

// ---------------------------------------------------------------------------
// Camera mute registry controller
// ---------------------------------------------------------------------------

fn wide_utf16(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_camera_key(access: REG_SAM_FLAGS) -> Option<HKEY> {
    let path = wide_utf16(CAMERA_SETTINGS_PATH);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(path.as_ptr()),
            None,
            access,
            &mut key,
        )
    };
    if status.0 == 0 {
        Some(key)
    } else {
        None
    }
}

fn close_key(key: HKEY) {
    unsafe {
        let _ = RegCloseKey(key);
    }
}

fn read_camera_status_raw() -> Option<u32> {
    let key = open_camera_key(KEY_READ)?;
    let value_name = wide_utf16(CAMERA_STATUS_VALUE);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut data = [0u8; 4];
    let mut size = data.len() as u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(data.as_mut_ptr()),
            Some(&mut size),
        )
    };
    close_key(key);
    if status.0 == 0 && value_type == REG_DWORD && size >= 4 {
        Some(u32::from_le_bytes(data))
    } else {
        None
    }
}

pub fn camera_mute_supported() -> bool {
    match open_camera_key(KEY_READ) {
        Some(key) => {
            close_key(key);
            true
        }
        None => false,
    }
}

pub fn camera_off_state() -> Option<bool> {
    if !camera_mute_supported() {
        return None;
    }
    Some(camera_off_from_status_value(read_camera_status_raw()))
}

pub fn camera_mute_write_allowed() -> bool {
    match open_camera_key(KEY_QUERY_VALUE | KEY_SET_VALUE) {
        Some(key) => {
            close_key(key);
            true
        }
        None => false,
    }
}

pub fn camera_mute_try_set(off: bool) -> bool {
    let Some(key) = open_camera_key(KEY_QUERY_VALUE | KEY_SET_VALUE) else {
        return false;
    };
    let value_name = wide_utf16(CAMERA_STATUS_VALUE);
    let data = (if off { 0u32 } else { 1u32 }).to_le_bytes();
    let status = unsafe {
        RegSetValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            REG_DWORD,
            Some(&data),
        )
    };
    close_key(key);
    if status.0 == 0 {
        true
    } else {
        log::error(&format!(
            "Could not write the camera switch (Win32 error {})",
            status.0
        ));
        false
    }
}

/// Elevated write used by the privileged task (`--apply-camera-off`).
pub fn camera_mute_set_off_privileged(off: bool) -> Result<(), String> {
    if !camera_mute_supported() {
        return Err("The camera switch is not supported by this driver.".to_string());
    }
    let key = open_camera_key(KEY_QUERY_VALUE | KEY_SET_VALUE)
        .ok_or_else(|| "Could not open the camera switch settings key.".to_string())?;
    let value_name = wide_utf16(CAMERA_STATUS_VALUE);
    let data = (if off { 0u32 } else { 1u32 }).to_le_bytes();
    let status = unsafe {
        RegSetValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            REG_DWORD,
            Some(&data),
        )
    };
    close_key(key);
    if status.0 == 0 {
        Ok(())
    } else {
        Err(format!(
            "Could not write the camera switch (Win32 error {}).",
            status.0
        ))
    }
}

struct CameraWorker {
    handlers: Arc<EventHandlers>,
    grant: CameraGrantState,
}

impl CameraWorker {
    fn new(handlers: Arc<EventHandlers>) -> Self {
        Self {
            handlers,
            grant: CameraGrantState::new(),
        }
    }

    fn prepare(&mut self) {
        if !self
            .grant
            .should_prepare(true, camera_mute_write_allowed(), privileged::are_tasks_available())
            || !camera_mute_supported()
        {
            return;
        }
        let Some(grant) = self.handlers.grant_camera_access.clone() else {
            return;
        };
        if !self.grant.begin_grant() {
            return;
        }
        let succeeded =
            catch_unwind(AssertUnwindSafe(|| grant(false))).unwrap_or(false);
        self.grant.complete(succeeded);
        if succeeded {
            log::info("Camera switch write access granted");
        } else {
            log::error("Could not prepare camera switch access");
        }
    }

    fn grant_access_once(&mut self, interactive: bool) -> bool {
        let Some(grant) = self.handlers.grant_camera_access.clone() else {
            return false;
        };
        if !self.grant.begin_grant() {
            return false;
        }
        let succeeded =
            catch_unwind(AssertUnwindSafe(|| grant(interactive))).unwrap_or(false);
        self.grant.complete(succeeded);
        if succeeded {
            log::info("Camera switch write access granted");
        }
        succeeded
    }

    fn apply(&mut self, off: bool) -> bool {
        if camera_mute_try_set(off) {
            return true;
        }
        if self.grant_access_once(true) && camera_mute_try_set(off) {
            return true;
        }
        if let Some(callback) = self.handlers.set_camera_off_privileged.clone() {
            let succeeded = catch_unwind(AssertUnwindSafe(|| callback(off))).unwrap_or(false);
            if succeeded {
                return true;
            }
        }
        log::error("Could not switch the camera");
        false
    }

    fn toggle(&mut self) {
        if !camera_mute_supported() {
            log::info("Camera switch skipped: ASvidDMFT settings key is missing");
            notify_card(&self.handlers, EventNotification::CameraUnsupported);
            return;
        }
        let target = camera_toggle_target(camera_off_state().unwrap_or(false));
        if !self.apply(target) {
            return;
        }
        log::info(&format!(
            "Camera {} by Fn key",
            if target { "disabled" } else { "enabled" }
        ));
        bump_and_refresh(&self.handlers);
        notify_card(&self.handlers, EventNotification::CameraOff(target));
    }
}

enum CameraCommand {
    Prepare,
    Toggle,
    Stop,
}

pub struct CameraMuteService {
    tx: mpsc::Sender<CameraCommand>,
    worker: Mutex<Option<JoinHandle<()>>>,
    stop_requested: AtomicBool,
}

impl CameraMuteService {
    fn new(handlers: Arc<EventHandlers>) -> Self {
        let (tx, rx) = mpsc::channel::<CameraCommand>();
        let worker = thread::Builder::new()
            .name("honor-camera-mute".to_string())
            .spawn(move || {
                let mut worker = CameraWorker::new(handlers);
                while let Ok(command) = rx.recv() {
                    match command {
                        CameraCommand::Prepare => worker.prepare(),
                        CameraCommand::Toggle => worker.toggle(),
                        CameraCommand::Stop => break,
                    }
                }
            })
            .ok();
        Self {
            tx,
            worker: Mutex::new(worker),
            stop_requested: AtomicBool::new(false),
        }
    }

    pub fn request_prepare(&self) {
        let _ = self.tx.send(CameraCommand::Prepare);
    }

    pub fn request_toggle(&self) {
        let _ = self.tx.send(CameraCommand::Toggle);
    }

    fn shutdown(&self) {
        if !self.stop_requested.swap(true, Ordering::SeqCst) {
            let _ = self.tx.send(CameraCommand::Stop);
        }
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for CameraMuteService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Direct ACPI-WMI calls (mic LED, brightness step)
// ---------------------------------------------------------------------------

struct AcpiDirectState {
    access_denied: bool,
    grant_requested: bool,
    next_interactive_attempt_ms: u64,
    next_background_attempt_ms: u64,
}

struct AcpiDirect {
    handlers: Arc<EventHandlers>,
    state: Mutex<AcpiDirectState>,
}

impl AcpiDirect {
    fn new(handlers: Arc<EventHandlers>) -> Self {
        Self {
            handlers,
            state: Mutex::new(AcpiDirectState {
                access_denied: false,
                grant_requested: false,
                next_interactive_attempt_ms: 0,
                next_background_attempt_ms: 0,
            }),
        }
    }

    fn try_call(
        self: &Arc<Self>,
        group: u8,
        command: u8,
        value: u8,
        allow_elevation: bool,
    ) -> bool {
        let denied = self
            .state
            .lock()
            .map(|state| state.access_denied)
            .unwrap_or(false);
        if denied {
            self.request_access_once(allow_elevation);
            return false;
        }

        let mut input = [0u8; 64];
        input[0] = group;
        input[1] = command;
        input[2] = value;
        let mut session = WmiSession::with_timeout(Duration::from_secs(10));
        match session.call_buffer(&input, DEFAULT_METHOD) {
            Ok(_) => true,
            Err(WmiError::AccessDenied) => {
                log::error(&format!(
                    "Honor ACPI direct command {group:02X} {command:02X} needs access"
                ));
                if let Ok(mut state) = self.state.lock() {
                    state.access_denied = true;
                }
                self.request_access_once(allow_elevation);
                false
            }
            Err(error) => {
                log::error(&format!(
                    "Honor ACPI direct command {group:02X} {command:02X} failed: {error}"
                ));
                false
            }
        }
    }

    fn request_access_once(self: &Arc<Self>, allow_elevation: bool) {
        let Some(grant) = self.handlers.grant_acpi_access.clone() else {
            return;
        };
        if !allow_elevation && !privileged::are_tasks_available() {
            return;
        }
        let now = tick_ms();
        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let next_allowed = if allow_elevation {
                state.next_interactive_attempt_ms
            } else {
                state.next_background_attempt_ms
            };
            if now < next_allowed || state.grant_requested {
                return;
            }
            state.grant_requested = true;
        }
        let this = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("honor-acpi-grant".to_string())
            .spawn(move || {
                let succeeded =
                    catch_unwind(AssertUnwindSafe(|| grant(allow_elevation))).unwrap_or(false);
                let retry_at = tick_ms().saturating_add(ACPI_GRANT_RETRY_MS);
                let mut granted = false;
                if let Ok(mut state) = this.state.lock() {
                    if allow_elevation {
                        state.next_interactive_attempt_ms = retry_at;
                    } else {
                        state.next_background_attempt_ms = retry_at;
                    }
                    state.grant_requested = false;
                    if succeeded {
                        state.access_denied = false;
                        state.next_interactive_attempt_ms = 0;
                        state.next_background_attempt_ms = 0;
                        granted = true;
                    }
                }
                if granted {
                    log::info("Honor ACPI direct access granted");
                } else {
                    log::error("Could not grant Honor ACPI direct access");
                }
            });
    }
}

fn mic_mute_led_try_set(acpi: &Arc<AcpiDirect>, on: bool, allow_elevation: bool) -> bool {
    acpi.try_call(
        ACPI_GROUP_POWER,
        ACPI_COMMAND_MIC_MUTE_LED,
        u8::from(on),
        allow_elevation,
    )
}

// ---------------------------------------------------------------------------
// Microphone mute + LED service
// ---------------------------------------------------------------------------

struct MicDeviceNotification {
    tx: mpsc::Sender<MicCommand>,
}

impl DeviceNotificationHandler for MicDeviceNotification {
    fn on_device_removed(&self, device_id: &str) {
        let _ = self
            .tx
            .send(MicCommand::DeviceRemoved(device_id.to_string()));
    }

    fn on_default_device_changed(&self, flow: i32, role: i32, _default_device_id: Option<&str>) {
        if flow == DATA_FLOW_CAPTURE && role == ROLE_CONSOLE {
            let _ = self.tx.send(MicCommand::DefaultDeviceChanged);
        }
    }
}

struct MicVolumeNotification {
    tx: mpsc::Sender<MicCommand>,
}

impl VolumeNotificationHandler for MicVolumeNotification {
    fn on_volume_notification(&self, muted: bool) {
        let _ = self.tx.send(MicCommand::VolumeNotify(muted));
    }
}

enum MicCommand {
    Toggle,
    Sync,
    ReadMuted(mpsc::SyncSender<Option<bool>>),
    VolumeNotify(bool),
    DeviceRemoved(String),
    DefaultDeviceChanged,
    Stop,
}

struct MicWorker {
    handlers: Arc<EventHandlers>,
    tx: mpsc::Sender<MicCommand>,
    acpi: Arc<AcpiDirect>,
    cached: Arc<AtomicI8>,
    com_ready: bool,
    core: MicMuteCore,
    enumerator: Option<DeviceEnumerator>,
    volume: Option<honor_audio::core_audio::AudioEndpointVolume>,
    volume_callback: Option<VolumeNotificationClient>,
    device_client: Option<DeviceNotificationClient>,
    endpoint_id: Option<String>,
    failure_logged: bool,
    disposed: bool,
}

impl MicWorker {
    fn new(
        handlers: Arc<EventHandlers>,
        tx: mpsc::Sender<MicCommand>,
        acpi: Arc<AcpiDirect>,
        cached: Arc<AtomicI8>,
        com_ready: bool,
    ) -> Self {
        Self {
            handlers,
            tx,
            acpi,
            cached,
            com_ready,
            core: MicMuteCore::new(),
            enumerator: None,
            volume: None,
            volume_callback: None,
            device_client: None,
            endpoint_id: None,
            failure_logged: false,
            disposed: false,
        }
    }

    fn log_failure_once(&mut self, message: String) {
        if self.failure_logged {
            return;
        }
        self.failure_logged = true;
        log::error(&message);
    }

    fn release_volume(&mut self) {
        if let Some(volume) = self.volume.as_ref() {
            if let Some(callback) = self.volume_callback.as_ref() {
                let _ = volume.unregister_control_change_notify(callback);
            }
        }
        self.volume = None;
        self.volume_callback = None;
        self.endpoint_id = None;
    }

    fn release_enumerator(&mut self) {
        if let Some(enumerator) = self.enumerator.as_ref() {
            if let Some(client) = self.device_client.as_ref() {
                let _ = enumerator.unregister_notification_client(client);
            }
        }
        self.device_client = None;
        self.enumerator = None;
    }

    fn resolve(&mut self) -> bool {
        if !self.com_ready {
            return false;
        }
        if self.enumerator.is_none() {
            match DeviceEnumerator::create() {
                Ok(enumerator) => {
                    let client = DeviceNotificationClient::new(MicDeviceNotification {
                        tx: self.tx.clone(),
                    });
                    if let Err(status) = client.register(&enumerator) {
                        self.log_failure_once(format!(
                            "Could not subscribe to audio device notifications (0x{:08X})",
                            status as u32
                        ));
                    }
                    self.enumerator = Some(enumerator);
                    self.device_client = Some(client);
                }
                Err(status) => {
                    self.log_failure_once(format!(
                        "Microphone mute is unavailable: Core Audio enumerator failed (0x{:08X})",
                        status as u32
                    ));
                    return false;
                }
            }
        }
        let device = {
            let Some(enumerator) = self.enumerator.as_ref() else {
                return false;
            };
            match enumerator.default_audio_endpoint(DATA_FLOW_CAPTURE, ROLE_CONSOLE) {
                Ok(device) => device,
                Err(status) => {
                    if status != ERROR_NOT_FOUND_HR {
                        self.log_failure_once(format!(
                            "No default capture endpoint (0x{:08X})",
                            status as u32
                        ));
                    }
                    self.release_volume();
                    return false;
                }
            }
        };
        let id = match device.id() {
            Ok(id) => id,
            Err(_) => {
                self.release_volume();
                return false;
            }
        };
        if self.volume.is_some() && self.endpoint_id.as_deref() == Some(id.as_str()) {
            return true;
        }
        self.release_volume();
        match device.activate_endpoint_volume() {
            Ok(volume) => {
                let callback = VolumeNotificationClient::new(MicVolumeNotification {
                    tx: self.tx.clone(),
                });
                match volume.register_control_change_notify(&callback) {
                    Ok(()) => {
                        self.volume_callback = Some(callback);
                    }
                    Err(status) => {
                        log::error(&format!(
                            "Could not register microphone mute callback (0x{:08X})",
                            status as u32
                        ));
                    }
                }
                self.volume = Some(volume);
                self.endpoint_id = Some(id);
                self.failure_logged = false;
                true
            }
            Err(status) => {
                self.log_failure_once(format!(
                    "Could not activate the capture endpoint volume (0x{:08X})",
                    status as u32
                ));
                false
            }
        }
    }

    fn try_read_mute_stable(&self) -> Option<(bool, u64)> {
        for _ in 0..4 {
            let before = self.core.epoch;
            let muted = self.volume.as_ref()?.get_mute().ok()?;
            let after = self.core.epoch;
            if is_stable_epoch_snapshot(before, after) {
                return Some((muted, after));
            }
        }
        None
    }

    fn live_muted(&mut self) -> Option<bool> {
        if !self.resolve() {
            return None;
        }
        self.volume.as_ref()?.get_mute().ok()
    }

    fn update_cached(&self) {
        if let Some(muted) = self.core.last_notified_mute {
            self.cached
                .store(if muted { 1 } else { 0 }, Ordering::SeqCst);
        }
    }

    fn raise_mute_changed(&self) {
        call_refresh(&self.handlers);
    }

    fn update_led(
        &mut self,
        muted: bool,
        force: bool,
        allow_elevation: bool,
        captured_epoch: u64,
    ) -> MicLedUpdateDecision {
        if self.disposed {
            return MicLedUpdateDecision::Superseded;
        }
        let decision = evaluate_led_update(
            captured_epoch,
            self.core.epoch,
            self.core.led_state,
            muted,
            force,
        );
        if decision != MicLedUpdateDecision::Apply {
            return decision;
        }
        self.core.led_state = Some(muted);
        if !mic_mute_led_try_set(&self.acpi, muted, allow_elevation) {
            if self.core.led_state == Some(muted) {
                self.core.led_state = None;
            }
        }
        decision
    }

    fn sync(&mut self) {
        if self.disposed {
            return;
        }
        if !self.resolve() {
            self.raise_mute_changed();
            return;
        }
        let Some((muted, epoch)) = self.try_read_mute_stable() else {
            return;
        };
        if self.core.last_notified_mute.is_none() {
            self.core.last_notified_mute = Some(muted);
        }
        self.update_cached();
        self.raise_mute_changed();
        self.update_led(muted, true, false, epoch);
    }

    fn toggle(&mut self) -> Option<bool> {
        if self.disposed || !self.resolve() {
            return None;
        }
        enum Step {
            Ready { target: bool },
            ReadFailed(i32),
            SetFailed(i32),
        }
        let step = match self.volume.as_ref() {
            Some(volume) => match volume.get_mute() {
                Ok(muted) => match volume.set_mute(!muted) {
                    Ok(()) => Step::Ready { target: !muted },
                    Err(status) => Step::SetFailed(status),
                },
                Err(status) => Step::ReadFailed(status),
            },
            None => return None,
        };
        let target = match step {
            Step::Ready { target } => target,
            Step::ReadFailed(status) => {
                log::error(&format!(
                    "Could not read microphone mute state (0x{:08X})",
                    status as u32
                ));
                self.release_volume();
                return None;
            }
            Step::SetFailed(status) => {
                log::error(&format!(
                    "Could not set microphone mute state (0x{:08X})",
                    status as u32
                ));
                self.release_volume();
                return None;
            }
        };
        let epoch = self.core.mark_toggle_target(target);
        self.update_cached();
        let decision = self.update_led(target, false, true, epoch);
        if !should_report_toggle(decision) {
            let live = self.live_muted();
            if !should_keep_toggle_after_supersede(live, target) {
                log::info(&format!(
                    "Microphone toggle to {} was superseded by a newer state change",
                    if target { "muted" } else { "unmuted" }
                ));
                return None;
            }
        }
        log::info(&format!(
            "Microphone {} by Fn key",
            if target { "muted" } else { "unmuted" }
        ));
        Some(target)
    }

    fn on_volume_notify(&mut self, muted: bool) {
        if self.disposed {
            return;
        }
        let advanced = self.core.on_volume_notify(muted);
        if advanced {
            self.update_cached();
            self.raise_mute_changed();
        }
        if self.core.should_refresh_led(muted) && self.resolve() {
            if let Some((live, epoch)) = self.try_read_mute_stable() {
                if self.core.last_notified_mute.is_none() {
                    self.core.last_notified_mute = Some(live);
                }
                self.cached
                    .store(if live { 1 } else { 0 }, Ordering::SeqCst);
                self.update_led(live, false, false, epoch);
            }
        }
    }

    fn on_device_removed(&mut self, device_id: &str) {
        let matches = self
            .endpoint_id
            .as_deref()
            .is_some_and(|endpoint| endpoint.eq_ignore_ascii_case(device_id));
        if matches {
            self.sync();
        }
    }

    fn dispose(&mut self) {
        if self.disposed {
            return;
        }
        self.disposed = true;
        self.release_volume();
        self.release_enumerator();
    }
}

pub struct MicMuteService {
    tx: mpsc::Sender<MicCommand>,
    cached: Arc<AtomicI8>,
    worker: Mutex<Option<JoinHandle<()>>>,
    stop_requested: AtomicBool,
}

impl MicMuteService {
    fn new(handlers: Arc<EventHandlers>, acpi: Arc<AcpiDirect>) -> Self {
        let (tx, rx) = mpsc::channel::<MicCommand>();
        let worker_tx = tx.clone();
        let cached = Arc::new(AtomicI8::new(-1));
        let worker_cached = Arc::clone(&cached);
        let worker = thread::Builder::new()
            .name("honor-mic-mute".to_string())
            .spawn(move || {
                let com_ready = match ComApartment::init_mta() {
                    Ok(_com) => true,
                    Err(code) => {
                        log::error(&format!(
                            "Could not initialize COM for microphone mute (0x{code:08X})"
                        ));
                        false
                    }
                };
                let mut worker =
                    MicWorker::new(handlers, worker_tx, acpi, worker_cached, com_ready);
                while let Ok(command) = rx.recv() {
                    match command {
                        MicCommand::Toggle => {
                            if let Some(muted) = worker.toggle() {
                                worker.update_cached();
                                worker.raise_mute_changed();
                                notify_card(
                                    &worker.handlers,
                                    EventNotification::MicrophoneMuted(muted),
                                );
                            }
                        }
                        MicCommand::Sync => worker.sync(),
                        MicCommand::ReadMuted(reply) => {
                            let _ = reply.send(worker.live_muted());
                        }
                        MicCommand::VolumeNotify(muted) => worker.on_volume_notify(muted),
                        MicCommand::DeviceRemoved(device_id) => {
                            worker.on_device_removed(&device_id)
                        }
                        MicCommand::DefaultDeviceChanged => worker.sync(),
                        MicCommand::Stop => {
                            worker.dispose();
                            break;
                        }
                    }
                }
                worker.dispose();
            })
            .ok();
        Self {
            tx,
            cached,
            worker: Mutex::new(worker),
            stop_requested: AtomicBool::new(false),
        }
    }

    pub fn request_sync(&self) {
        let _ = self.tx.send(MicCommand::Sync);
    }

    pub fn request_toggle(&self) {
        let _ = self.tx.send(MicCommand::Toggle);
    }

    /// Last observed mute state (-1 unknown -> `None`), updated on every real
    /// transition and successful toggle.
    pub fn cached_muted(&self) -> Option<bool> {
        match self.cached.load(Ordering::SeqCst) {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    /// Reads the live default capture endpoint mute state without touching the LED.
    pub fn read_muted(&self) -> Option<bool> {
        if self.stop_requested.load(Ordering::SeqCst) {
            return None;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self.tx.send(MicCommand::ReadMuted(reply_tx)).is_err() {
            return None;
        }
        reply_rx.recv_timeout(Duration::from_secs(5)).ok().flatten()
    }

    fn shutdown(&self) {
        if !self.stop_requested.swap(true, Ordering::SeqCst) {
            let _ = self.tx.send(MicCommand::Stop);
        }
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for MicMuteService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Event state / debouncing
// ---------------------------------------------------------------------------

#[derive(Default)]
struct DebounceState {
    last_mic_mute_key: Option<u64>,
    last_camera_key: Option<u64>,
    last_screenshot_key: Option<u64>,
    last_touchpad_key: Option<u64>,
    last_refresh_rate_key: Option<u64>,
    last_control_panel_key: Option<u64>,
    last_yoyo_key: Option<u64>,
    last_power_mode_event: Option<u64>,
    last_explicit_power_mode: Option<u64>,
    last_silent_mode_refresh: Option<u64>,
    last_resume_restore: Option<u64>,
    suppress_backlight_events_until: u64,
    last_power_line: Option<bool>,
    logged_known_codes: HashSet<u16>,
    reported_unknown_codes: BTreeSet<u16>,
}

struct Shared {
    handlers: Arc<EventHandlers>,
    mic: Arc<MicMuteService>,
    camera: Arc<CameraMuteService>,
    acpi: Arc<AcpiDirect>,
    state: Mutex<DebounceState>,
}

impl Shared {
    fn bump_and_refresh(&self) {
        bump_and_refresh(&self.handlers);
    }
}

#[derive(Clone, Copy)]
enum DebounceSlot {
    Mic,
    Camera,
    Screenshot,
    Touchpad,
    RefreshRate,
    ControlPanel,
    Yoyo,
}

fn debounce_slot(state: &mut DebounceState, slot: DebounceSlot) -> &mut Option<u64> {
    match slot {
        DebounceSlot::Mic => &mut state.last_mic_mute_key,
        DebounceSlot::Camera => &mut state.last_camera_key,
        DebounceSlot::Screenshot => &mut state.last_screenshot_key,
        DebounceSlot::Touchpad => &mut state.last_touchpad_key,
        DebounceSlot::RefreshRate => &mut state.last_refresh_rate_key,
        DebounceSlot::ControlPanel => &mut state.last_control_panel_key,
        DebounceSlot::Yoyo => &mut state.last_yoyo_key,
    }
}

fn take_hotkey_debounce(shared: &Shared, slot: DebounceSlot, now: u64) -> bool {
    let Ok(mut state) = shared.state.lock() else {
        return false;
    };
    let last = debounce_slot(&mut state, slot);
    accept_debounced(last, now, HOTKEY_DEBOUNCE_MS)
}

fn log_known_once(shared: &Shared, code: u16, message: String) {
    let should_log = shared
        .state
        .lock()
        .map(|mut state| state.logged_known_codes.insert(code))
        .unwrap_or(false);
    if should_log {
        log::info(&message);
    }
}

fn log_unknown_once(shared: &Shared, code: u16) {
    let should_log = shared
        .state
        .lock()
        .map(|mut state| state.reported_unknown_codes.insert(code))
        .unwrap_or(false);
    if should_log {
        log::info(&format!("Unhandled HONOR WMI event 0x{code:X}"));
    }
}

// ---------------------------------------------------------------------------
// Callback helpers
// ---------------------------------------------------------------------------

fn call_refresh(handlers: &EventHandlers) {
    let _ = catch_unwind(AssertUnwindSafe(|| (handlers.refresh_state)()));
}

fn bump_and_refresh(handlers: &EventHandlers) {
    store::bump_revision();
    call_refresh(handlers);
}

fn notify_card(handlers: &EventHandlers, notification: EventNotification) {
    if !store::bool_default_true(keys::NOTIFICATIONS_ENABLED) {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| (handlers.notify)(notification)));
}

fn run_privileged(handlers: &EventHandlers, argument: &str, value: &str) -> bool {
    catch_unwind(AssertUnwindSafe(|| (handlers.run_privileged)(argument, value)))
        .unwrap_or(false)
}

fn spawn_action<F>(shared: &Arc<Shared>, action: F)
where
    F: FnOnce(Arc<Shared>) + Send + 'static,
{
    let shared = Arc::clone(shared);
    let _ = thread::Builder::new()
        .name("honor-hotkey-action".to_string())
        .spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(|| action(shared)));
        });
}

fn tick_ms() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

// ---------------------------------------------------------------------------
// Event processing
// ---------------------------------------------------------------------------

fn process_event(shared: &Arc<Shared>, code: u16, now: u64) {
    let handlers = &shared.handlers;
    let hotkeys_enabled = store::bool_default_true(keys::FUNCTION_HOTKEYS_ENABLED);
    let event_action = wmi_events::classify_event(code, hotkeys_enabled);
    if wmi_events::is_remappable_key_code(code) && event_action == HotkeyEventAction::Ignore {
        return;
    }

    match code {
        wmi_events::MIC_MUTE_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::Mic, now) {
                dispatch_hotkey(shared, HotkeyKey::F7);
            }
        }
        wmi_events::CAMERA_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::Camera, now) {
                dispatch_hotkey(shared, HotkeyKey::F8);
            }
        }
        wmi_events::SCREENSHOT_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::Screenshot, now) {
                dispatch_hotkey(shared, HotkeyKey::F12);
            }
        }
        wmi_events::TOUCHPAD_OFF_KEY_CODE | wmi_events::TOUCHPAD_ON_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::Touchpad, now) {
                handle_touchpad_changed(shared, code == wmi_events::TOUCHPAD_OFF_KEY_CODE);
            }
        }
        wmi_events::REFRESH_RATE_KEY_CODE | wmi_events::LEGACY_REFRESH_RATE_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::RefreshRate, now) {
                dispatch_hotkey(shared, HotkeyKey::FnR);
            }
        }
        wmi_events::WEAK_CHARGER_EVENT_CODE | wmi_events::THUNDERBOLT_POWER_ERROR_EVENT_CODE => {
            if let Some(kind) = wmi_events::map_charger_event(code) {
                log::info(&format!(
                    "HONOR WMI power event 0x{code:X} ({})",
                    charger_kind_name(kind)
                ));
                if let Some(callback) = handlers.on_charger_event.clone() {
                    let _ = catch_unwind(AssertUnwindSafe(|| callback(kind)));
                }
            }
        }
        wmi_events::AMBIGUOUS_USB_C_OR_BACKLIGHT_EVENT_CODE => log_known_once(
            shared,
            code,
            format!(
                "HONOR WMI event 0x{code:X} (ambiguous USB-C power error vs KEY_KBDILLUMTOGGLE/ALS, log-only)"
            ),
        ),
        wmi_events::CAMERA_SLOT_REMOVED_EVENT_CODE | wmi_events::CAMERA_SLOT_STORED_EVENT_CODE => {
            let state = if code == wmi_events::CAMERA_SLOT_REMOVED_EVENT_CODE {
                "removed from slot"
            } else {
                "stored in slot"
            };
            log_known_once(
                shared,
                code,
                format!("HONOR WMI camera slot event 0x{code:X} ({state})"),
            );
        }
        wmi_events::CAMERA_ORIENTATION_FACE_USER_EVENT_CODE
        | wmi_events::CAMERA_ORIENTATION_FACE_AWAY_EVENT_CODE => {
            let state = if code == wmi_events::CAMERA_ORIENTATION_FACE_USER_EVENT_CODE {
                "facing user"
            } else {
                "facing away"
            };
            log_known_once(
                shared,
                code,
                format!("HONOR WMI magnetic camera event 0x{code:X} ({state})"),
            );
        }
        wmi_events::KEYBOARD_BACKLIGHT_AUTO_EVENT_CODE => log_known_once(
            shared,
            code,
            format!("HONOR WMI event 0x{code:X} (keyboard backlight auto mode, log-only)"),
        ),
        wmi_events::PERFORMANCE_MODE_FAILED_EVENT_CODE => log_known_once(
            shared,
            code,
            format!(
                "HONOR WMI event 0x{code:X} (performance mode failure or status notice, log-only)"
            ),
        ),
        0x2E5..=0x2E8 => log_known_once(
            shared,
            code,
            format!("HONOR WMI EC notification 0x{code:X} (ignored)"),
        ),
        wmi_events::CONTROL_PANEL_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::ControlPanel, now) {
                dispatch_hotkey(shared, HotkeyKey::F10);
            }
        }
        wmi_events::YOYO_KEY_CODE => {
            if take_hotkey_debounce(shared, DebounceSlot::Yoyo, now) {
                dispatch_hotkey(shared, HotkeyKey::Yoyo);
            }
        }
        wmi_events::BACKLIGHT_OFF_EVENT_CODE
        | wmi_events::BACKLIGHT_LOW_EVENT_CODE
        | wmi_events::BACKLIGHT_HIGH_EVENT_CODE => {
            if code == wmi_events::BACKLIGHT_OFF_EVENT_CODE {
                let suppress_until = shared
                    .state
                    .lock()
                    .map(|state| state.suppress_backlight_events_until)
                    .unwrap_or(0);
                if now < suppress_until {
                    return;
                }
            }
            let level = match code {
                wmi_events::BACKLIGHT_OFF_EVENT_CODE => KeyboardBacklightLevel::Off,
                wmi_events::BACKLIGHT_LOW_EVENT_CODE => KeyboardBacklightLevel::Low,
                _ => KeyboardBacklightLevel::High,
            };
            store::write_enum(keys::KEYBOARD_BACKLIGHT, level);
            store::write_enum(keys::PREFERRED_KEYBOARD_BACKLIGHT, level);
            store::patch_snapshot(|snapshot| {
                snapshot.keyboard_backlight_mode = Some(level.raw_mode());
            });
            shared.bump_and_refresh();
            if hotkeys_enabled {
                notify_card(handlers, EventNotification::Backlight(level));
            }
        }
        wmi_events::POWER_MODE_HUNTER_SILENT_CODE => {
            let accepted = {
                let Ok(mut state) = shared.state.lock() else {
                    return;
                };
                accept_debounced(
                    &mut state.last_silent_mode_refresh,
                    now,
                    POWER_MODE_DEBOUNCE_MS,
                )
            };
            if !accepted {
                return;
            }
            log::info(&format!(
                "HONOR WMI event 0x{code:X}; requesting silent performance mode readback"
            ));
            if let Some(callback) = handlers.request_silent_mode_refresh.clone() {
                let _ = catch_unwind(AssertUnwindSafe(|| callback()));
            }
        }
        wmi_events::POWER_MODE_SMART_OFF_CODE
        | wmi_events::POWER_MODE_PERFORMANCE_ON_CODE
        | wmi_events::POWER_MODE_TOGGLE_CODE => {
            let explicit_state = {
                let Ok(mut state) = shared.state.lock() else {
                    return;
                };
                if !accept_debounced(
                    &mut state.last_power_mode_event,
                    now,
                    POWER_MODE_DEBOUNCE_MS,
                ) {
                    return;
                }
                if code == wmi_events::POWER_MODE_SMART_OFF_CODE
                    || code == wmi_events::POWER_MODE_PERFORMANCE_ON_CODE
                {
                    state.last_explicit_power_mode = Some(now);
                    Some(code == wmi_events::POWER_MODE_PERFORMANCE_ON_CODE)
                } else {
                    let trailing = state
                        .last_explicit_power_mode
                        .is_some_and(|previous| {
                            now.saturating_sub(previous) < TOGGLE_AFTER_EXPLICIT_SUPPRESS_MS
                        });
                    if trailing {
                        return;
                    }
                    None
                }
            };
            let Some(enabled) = explicit_state else {
                log::info(&format!(
                    "HONOR WMI event 0x{code:X}; requesting performance mode readback"
                ));
                if let Some(callback) = handlers.request_mode_readback.clone() {
                    let _ = catch_unwind(AssertUnwindSafe(|| callback()));
                }
                return;
            };
            // Do not persist PreferredPerformanceMode here; the host records it only
            // after its AC / battery / HUNTER policy check.
            store::write_bool(keys::HUNTER_MODE_ACTIVE, false);
            store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, enabled);
            store::bump_revision();
            let from_key = event_action == HotkeyEventAction::Handle;
            if let Some(callback) = handlers.on_performance_mode_changed.clone() {
                // The host owns the AC/battery policy check and any card it shows.
                let _ = catch_unwind(AssertUnwindSafe(|| callback(enabled, from_key)));
                call_refresh(handlers);
            } else {
                call_refresh(handlers);
                if from_key {
                    notify_card(handlers, EventNotification::PerformanceMode(enabled));
                }
            }
        }
        other if wmi_events::describe_diagnostic_event(other).is_some() => {
            let description = wmi_events::describe_diagnostic_event(other).unwrap_or("");
            log_known_once(
                shared,
                other,
                format!("HONOR WMI event 0x{other:X} ({description}, log-only)"),
            );
        }
        other => log_unknown_once(shared, other),
    }
}

fn charger_kind_name(kind: ChargerEventKind) -> &'static str {
    match kind {
        ChargerEventKind::WeakCharger => "WeakCharger",
        ChargerEventKind::ThunderboltPowerError => "ThunderboltPowerError",
    }
}

fn handle_touchpad_changed(shared: &Arc<Shared>, disabled: bool) {
    log::info(&format!(
        "Touchpad {} by F3 key",
        if disabled { "disabled" } else { "enabled" }
    ));
    if let Some(callback) = shared.handlers.on_touchpad_changed.clone() {
        let _ = catch_unwind(AssertUnwindSafe(|| callback(disabled)));
    }
    notify_card(
        &shared.handlers,
        EventNotification::TouchpadDisabled(disabled),
    );
}

// ---------------------------------------------------------------------------
// Hotkey dispatch and actions
// ---------------------------------------------------------------------------

fn dispatch_hotkey(shared: &Arc<Shared>, key: HotkeyKey) {
    let stored = store::read_string(&honor_core::settings::hotkey_binding_key(key));
    let action = resolve_hotkey_action(key, stored.as_deref());
    if action != honor_core::settings::default_hotkey_action(key) {
        log::info(&format!(
            "Function key {} is mapped to {}",
            key.as_str(),
            action.as_str()
        ));
    }
    match action {
        HotkeyAction::None => {
            log::info(&format!("Function key {} does nothing", key.as_str()));
        }
        HotkeyAction::MicMute => shared.mic.request_toggle(),
        HotkeyAction::Camera => shared.camera.request_toggle(),
        HotkeyAction::Screenshot => spawn_action(shared, |_| open_screenshot()),
        HotkeyAction::ControlPanel => {
            let handlers = &shared.handlers;
            let _ = catch_unwind(AssertUnwindSafe(|| (handlers.show_panel)()));
        }
        HotkeyAction::RefreshRate => spawn_action(shared, cycle_refresh_rate),
        HotkeyAction::PerformanceMode => spawn_action(shared, toggle_performance_mode),
        HotkeyAction::EyeCare => spawn_action(shared, toggle_eye_care),
        HotkeyAction::BrightnessUp => spawn_action(shared, |shared| step_brightness(&shared, true)),
        HotkeyAction::BrightnessDown => {
            spawn_action(shared, |shared| step_brightness(&shared, false))
        }
        HotkeyAction::BacklightCycle => spawn_action(shared, cycle_backlight),
        HotkeyAction::Touchscreen => spawn_action(shared, toggle_touchscreen),
        HotkeyAction::VolumeUp => system_keys::press_key(VK_VOLUME_UP),
        HotkeyAction::VolumeDown => system_keys::press_key(VK_VOLUME_DOWN),
        HotkeyAction::VolumeMute => system_keys::press_key(VK_VOLUME_MUTE),
        HotkeyAction::PlayPause => system_keys::press_key(VK_MEDIA_PLAY_PAUSE),
        HotkeyAction::NextTrack => system_keys::press_key(VK_MEDIA_NEXT_TRACK),
        HotkeyAction::PreviousTrack => system_keys::press_key(VK_MEDIA_PREV_TRACK),
        HotkeyAction::LockScreen => system_keys::lock_screen(),
        HotkeyAction::ScreenOff => spawn_action(shared, |_| system_keys::turn_off_screen()),
        HotkeyAction::Calculator => spawn_action(shared, |_| system_keys::open_calculator()),
        HotkeyAction::SystemTheme => spawn_action(shared, toggle_system_theme),
        HotkeyAction::KeepAwake => spawn_action(shared, toggle_keep_awake),
        HotkeyAction::WinKeyLock => spawn_action(shared, toggle_win_key_lock),
    }
}

fn open_screenshot() {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let operation = wide_utf16("open");
    let uri = wide_utf16("ms-screenclip:");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(uri.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        log::error("Screen snip launch failed");
    }
}

fn cycle_refresh_rate(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    let Some(mode) = honor_devices::display::query_internal_mode() else {
        return;
    };
    let rates = honor_devices::display::normalize_refresh_rates(
        &honor_devices::display::available_refresh_rates(&mode),
    );
    if rates.len() < 2 {
        return;
    }
    let next = rates
        .iter()
        .copied()
        .find(|rate| *rate > mode.hertz)
        .unwrap_or(rates[0]);
    let mut applied = false;
    for attempt in 0..2 {
        if honor_devices::display::try_set_refresh_rate(&mode, next) {
            applied = true;
            break;
        }
        log::info(&format!(
            "Refresh rate switch to {next} Hz failed, attempt {} (function-key)",
            attempt + 1
        ));
        if attempt == 0 {
            thread::sleep(Duration::from_millis(500));
        }
    }
    if !applied {
        log::error(&format!(
            "Refresh rate switch to {next} Hz by a function key failed"
        ));
        return;
    }
    log::info(&format!(
        "Refresh rate {} -> {} Hz at {}x{} (function-key)",
        mode.hertz, next, mode.width, mode.height
    ));
    bump_and_refresh(handlers);
    notify_card(
        handlers,
        EventNotification::RefreshRate { hertz: next, rates },
    );
}

fn toggle_performance_mode(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    if let Some(callback) = handlers.toggle_performance_mode.clone() {
        let _ = catch_unwind(AssertUnwindSafe(|| callback()));
        return;
    }
    let current = store::bool_default_false(keys::PERFORMANCE_MODE_ACTIVE);
    let target = !current;
    if target {
        let power = crate::system::read_power_status();
        if let Some(reason) =
            performance_block_reason(power.ac_online, power.battery_percent)
        {
            log::info(&format!("Performance mode refused: {reason:?}"));
            notify_card(handlers, EventNotification::PerformanceModeBlocked(reason));
            return;
        }
    }
    let value = if target { "Performance" } else { "Smart" };
    if !run_privileged(handlers, "--apply-power-unlock", value) {
        log::error("Could not change the performance mode by a function key");
        return;
    }
    store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, target);
    store::write_bool(keys::HUNTER_MODE_ACTIVE, false);
    store::write_bool(keys::PREFERRED_PERFORMANCE_MODE, target);
    store::patch_snapshot(|snapshot| {
        snapshot.performance_mode = Some(if target { 1 } else { 0 });
    });
    bump_and_refresh(handlers);
    notify_card(handlers, EventNotification::PerformanceMode(target));
}

fn toggle_eye_care(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    let enabled = store::bool_default_false(keys::EYE_CARE_ENABLED);
    let next = !enabled;
    let backend = crate::backend::Backend::new();
    let result = backend.execute("eyecare.set_enabled", Some(&serde_json::json!(next)));
    if result.get("outcome").and_then(|v| v.as_str()) != Some("applied") {
        log::error("Eye comfort toggle by a function key failed");
    }
    bump_and_refresh(handlers);
}

fn step_brightness(shared: &Arc<Shared>, up: bool) {
    let direct = shared.acpi.try_call(
        ACPI_GROUP_DISPLAY,
        ACPI_COMMAND_BRIGHTNESS,
        if up { ACPI_BRIGHTNESS_UP } else { ACPI_BRIGHTNESS_DOWN },
        true,
    );
    let delta = if up { 10 } else { -10 };
    if !direct {
        let _ = honor_devices::display::BrightnessController::change(delta);
    }
    if store::bool_default_false(keys::EXTERNAL_BRIGHTNESS_SYNC) {
        for monitor in honor_devices::display::probe_external_monitors() {
            if !monitor.supports_brightness {
                continue;
            }
            let percent = (monitor.percent + delta).clamp(0, 100);
            let _ = honor_devices::display::try_set_external_brightness(
                &monitor.device_name,
                monitor.physical_index,
                percent,
            );
        }
    }
    call_refresh(&shared.handlers);
}

fn cycle_backlight(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    let current =
        store::read_enum::<KeyboardBacklightLevel>(keys::KEYBOARD_BACKLIGHT)
            .unwrap_or(KeyboardBacklightLevel::Off);
    let next = match current {
        KeyboardBacklightLevel::Off => KeyboardBacklightLevel::Low,
        KeyboardBacklightLevel::Low => KeyboardBacklightLevel::High,
        KeyboardBacklightLevel::High => KeyboardBacklightLevel::Off,
    };
    if !run_privileged(handlers, "--apply-keyboard-backlight", next.as_str()) {
        log::error("Could not change the keyboard backlight.");
        return;
    }
    store::write_enum(keys::KEYBOARD_BACKLIGHT, next);
    store::write_enum(keys::PREFERRED_KEYBOARD_BACKLIGHT, next);
    store::patch_snapshot(|snapshot| {
        snapshot.keyboard_backlight_mode = Some(next.raw_mode());
    });
    bump_and_refresh(handlers);
    notify_card(handlers, EventNotification::Backlight(next));
}

fn toggle_touchscreen(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    let off = TouchscreenController::is_enabled() != Some(false);
    if !run_privileged(
        handlers,
        "--apply-touchscreen-off",
        if off { "true" } else { "false" },
    ) {
        log::error("Could not switch the touchscreen.");
        return;
    }
    bump_and_refresh(handlers);
    notify_card(handlers, EventNotification::TouchscreenOff(off));
}

fn toggle_system_theme(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    let next = if honor_devices::wallpaper::system_theme_is_dark() {
        "light"
    } else {
        "dark"
    };
    match crate::system::set_windows_theme(next) {
        Ok(()) => bump_and_refresh(handlers),
        Err(error) => log::error(&format!(
            "Windows theme toggle by a function key failed: {error}"
        )),
    }
}

fn toggle_keep_awake(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    if crate::keepawake::is_active() {
        crate::keepawake::apply(false, 0);
    } else {
        let duration = store::read_enum::<KeepAwakeDuration>(keys::KEEP_AWAKE_DURATION)
            .unwrap_or(KeepAwakeDuration::Indefinite);
        let minutes = honor_devices::keepawake::duration_minutes(duration).unwrap_or(0);
        if !crate::keepawake::apply(true, minutes) {
            log::error("Could not start keep awake by a function key");
        }
    }
    bump_and_refresh(handlers);
}

fn toggle_win_key_lock(shared: Arc<Shared>) {
    let handlers = &shared.handlers;
    let current = store::read_enum::<WinKeyLockMode>(keys::WIN_KEY_LOCK_MODE)
        .unwrap_or(WinKeyLockMode::Normal);
    let target = if current == WinKeyLockMode::Normal {
        store::read_enum::<WinKeyLockMode>(keys::WIN_KEY_LAST_DISABLED_MODE)
            .unwrap_or(WinKeyLockMode::BlockAll)
    } else {
        WinKeyLockMode::Normal
    };
    match crate::hooks::set_mode(target) {
        Ok(()) => {
            if target != WinKeyLockMode::Normal {
                store::write_enum(keys::WIN_KEY_LAST_DISABLED_MODE, target);
            }
            bump_and_refresh(handlers);
            notify_card(handlers, EventNotification::WinKeyLock(target));
        }
        Err(error) => log::error(&format!(
            "Windows key lock toggle by a function key failed: {error}"
        )),
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

pub struct EventRuntime {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    watcher: Mutex<Option<wmi_events::WmiEventWatcher>>,
    dispatch_thread: Mutex<Option<JoinHandle<()>>>,
}

/// Starts the WMI event watcher, the dispatch thread and the mute services.
pub fn start(handlers: Arc<EventHandlers>) -> Arc<EventRuntime> {
    let acpi = Arc::new(AcpiDirect::new(Arc::clone(&handlers)));
    let mic = Arc::new(MicMuteService::new(Arc::clone(&handlers), Arc::clone(&acpi)));
    let camera = Arc::new(CameraMuteService::new(Arc::clone(&handlers)));
    let shared = Arc::new(Shared {
        handlers,
        mic,
        camera,
        acpi,
        state: Mutex::new(DebounceState::default()),
    });

    let (event_tx, event_rx) = mpsc::channel::<u16>();
    let stop = Arc::new(AtomicBool::new(false));
    let dispatch_shared = Arc::clone(&shared);
    let dispatch_stop = Arc::clone(&stop);
    let dispatch_thread = thread::Builder::new()
        .name("honor-wmi-event-dispatch".to_string())
        .spawn(move || {
            while !dispatch_stop.load(Ordering::SeqCst) {
                match event_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(code) => process_event(&dispatch_shared, code, tick_ms()),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();

    let watcher = wmi_events::WmiEventWatcher::spawn(
        move |code| {
            let _ = event_tx.send(code);
        },
        |level, message| match level {
            EventLogLevel::Info => log::info(message),
            EventLogLevel::Error => log::error(message),
        },
    );

    let runtime = Arc::new(EventRuntime {
        shared,
        stop,
        watcher: Mutex::new(Some(watcher)),
        dispatch_thread: Mutex::new(dispatch_thread),
    });
    // Mirrors the C# startup calls: restore the microphone LED and prepare
    // camera write access without blocking the tray.
    runtime.shared.mic.request_sync();
    runtime.shared.camera.request_prepare();
    runtime
}

impl EventRuntime {
    pub fn handlers(&self) -> &Arc<EventHandlers> {
        &self.shared.handlers
    }

    pub fn mic_muted(&self) -> Option<bool> {
        self.shared.mic.cached_muted()
    }

    pub fn read_mic_muted(&self) -> Option<bool> {
        self.shared.mic.read_muted()
    }

    pub fn camera_off(&self) -> Option<bool> {
        camera_off_state()
    }

    pub fn observed_unknown_codes(&self) -> Vec<u16> {
        self.shared
            .state
            .lock()
            .map(|state| state.reported_unknown_codes.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn notify_display_on_off(&self, display_on: bool) {
        notify_display_on_off(self, display_on);
    }

    pub fn notify_power_line_changed(&self, ac_online: bool) {
        notify_power_line_changed(self, ac_online);
    }

    pub fn stop(&self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.watcher.lock() {
            if let Some(mut watcher) = guard.take() {
                watcher.stop();
            }
        }
        if let Ok(mut guard) = self.dispatch_thread.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
        self.shared.mic.shutdown();
        self.shared.camera.shutdown();
    }
}

impl Drop for EventRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Display on/off notification from the host's `WM_POWERBROADCAST` handler
/// (`GUID_CONSOLE_DISPLAY_STATE`).
pub fn notify_display_on_off(runtime: &EventRuntime, display_on: bool) {
    if display_on {
        log::info("Display turned on, restoring keyboard backlight");
        restore_after_resume(runtime);
    } else {
        log::info("Display turned off");
        if let Some(callback) = runtime.shared.handlers.on_display_off.clone() {
            let _ = catch_unwind(AssertUnwindSafe(|| callback()));
        }
    }
}

fn restore_after_resume(runtime: &EventRuntime) {
    let now = tick_ms();
    {
        let Ok(mut state) = runtime.shared.state.lock() else {
            return;
        };
        if let Some(previous) = state.last_resume_restore {
            if now.saturating_sub(previous) < RESUME_DEBOUNCE_MS {
                return;
            }
        }
        state.last_resume_restore = Some(now);
        state.suppress_backlight_events_until = now.saturating_add(RESUME_SETTLE_MS);
    }
    runtime.shared.mic.request_sync();
    if let Some(callback) = runtime.shared.handlers.on_display_resume.clone() {
        let _ = catch_unwind(AssertUnwindSafe(|| callback()));
    }
    runtime.shared.bump_and_refresh();
}

/// Power-line status change (charger plugged/unplugged or battery percentage
/// event). `changed` is true only when the AC online flag flipped.
pub fn notify_power_line_changed(runtime: &EventRuntime, ac_online: bool) {
    let changed = {
        let Ok(mut state) = runtime.shared.state.lock() else {
            return;
        };
        let previous = state.last_power_line.replace(ac_online);
        previous != Some(ac_online)
    };
    if let Some(callback) = runtime.shared.handlers.on_power_line_changed.clone() {
        let _ = catch_unwind(AssertUnwindSafe(|| callback(ac_online, changed)));
    }
    if changed {
        runtime.shared.bump_and_refresh();
    }
}

// ---------------------------------------------------------------------------
// Capability queries and state readbacks
// ---------------------------------------------------------------------------

/// True when the firmware exposes the `OemWMIEvent` WMI class. Cached briefly
/// so capability queries never hit WMI repeatedly.
pub fn wmi_events_available() -> bool {
    static CACHE: OnceLock<Mutex<Option<(bool, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((value, at)) = *guard {
            if at.elapsed() < Duration::from_secs(30) {
                return value;
            }
        }
    }
    let available = wmi_events::probe_available(Duration::from_secs(2));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((available, Instant::now()));
    }
    available
}

/// True when the default capture endpoint exists and can be muted.
pub fn mic_mute_supported() -> bool {
    let Ok(_com) = ComApartment::init_mta() else {
        return false;
    };
    let Ok(enumerator) = DeviceEnumerator::create() else {
        return false;
    };
    enumerator
        .default_audio_endpoint(DATA_FLOW_CAPTURE, ROLE_CONSOLE)
        .is_ok()
}

/// Current live mute state of the default capture endpoint.
pub fn mic_mute_state() -> Option<bool> {
    let _com = ComApartment::init_mta().ok()?;
    let enumerator = DeviceEnumerator::create().ok()?;
    let device = enumerator
        .default_audio_endpoint(DATA_FLOW_CAPTURE, ROLE_CONSOLE)
        .ok()?;
    let volume = device.activate_endpoint_volume().ok()?;
    volume.get_mute().ok()
}

/// Direct BIOS readback of the performance mode (may require the ACPI grant).
pub fn read_performance_mode_state() -> Option<honor_core::performance::PerformanceMode> {
    let mut session = WmiSession::new();
    let raw = honor_platform::sensors::read_performance_mode(&mut session)
        .ok()
        .flatten()?;
    honor_core::performance::PerformanceMode::from_raw(raw)
}

/// Direct BIOS readback of the keyboard backlight level.
pub fn read_keyboard_backlight_state() -> Option<KeyboardBacklightLevel> {
    let mut session = WmiSession::new();
    let raw = honor_platform::sensors::read_backlight_mode(&mut session)
        .ok()
        .flatten()?;
    KeyboardBacklightLevel::from_raw_mode(i32::from(raw))
}

/// Direct BIOS readback of the Fn lock mode.
pub fn read_fn_lock_state() -> Option<FnLockMode> {
    let mut session = WmiSession::new();
    let mode = honor_platform::sensors::read_fn_lock_mode(&mut session)
        .ok()
        .flatten()?;
    Some(match mode {
        honor_platform::sensors::FnLockMode::Multimedia => FnLockMode::Multimedia,
        honor_platform::sensors::FnLockMode::FunctionKeys => FnLockMode::FunctionKeys,
    })
}

/// Cached keyboard backlight level from the freshest available registry/snapshot.
pub fn cached_backlight_level() -> Option<KeyboardBacklightLevel> {
    store::read_snapshot()
        .and_then(|snapshot| snapshot.keyboard_backlight_mode)
        .and_then(KeyboardBacklightLevel::from_raw_mode)
        .or_else(|| store::read_enum::<KeyboardBacklightLevel>(keys::KEYBOARD_BACKLIGHT))
}

/// Cached Fn lock mode from the freshest available registry/snapshot.
pub fn cached_fn_lock_mode() -> Option<FnLockMode> {
    store::read_snapshot()
        .and_then(|snapshot| snapshot.fn_lock_mode)
        .and_then(|raw| match raw {
            1 => Some(FnLockMode::Multimedia),
            2 => Some(FnLockMode::FunctionKeys),
            _ => None,
        })
        .or_else(|| store::read_enum::<FnLockMode>(keys::FN_LOCK))
}

/// Cached performance mode from the freshest available registry/snapshot.
pub fn cached_performance_mode() -> Option<honor_core::performance::PerformanceMode> {
    if let Some(snapshot) = store::read_snapshot() {
        if let Some(raw) = snapshot.performance_mode {
            if let Some(mode) = honor_core::performance::PerformanceMode::from_raw(raw as u8) {
                return Some(mode);
            }
        }
    }
    let performance = store::bool_default_false(keys::PERFORMANCE_MODE_ACTIVE);
    let hunter = store::bool_default_false(keys::HUNTER_MODE_ACTIVE);
    if performance || hunter {
        Some(honor_core::performance::PerformanceMode::from_flags(
            performance,
            hunter,
        ))
    } else {
        Some(honor_core::performance::PerformanceMode::Smart)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_resolution_uses_stored_binding_or_default() {
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F7, None),
            HotkeyAction::MicMute
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F8, None),
            HotkeyAction::Camera
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F10, None),
            HotkeyAction::ControlPanel
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F12, None),
            HotkeyAction::Screenshot
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::FnR, None),
            HotkeyAction::RefreshRate
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::Yoyo, None),
            HotkeyAction::ControlPanel
        );

        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F7, Some("Camera")),
            HotkeyAction::Camera
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::FnR, Some("VolumeUp")),
            HotkeyAction::VolumeUp
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::Yoyo, Some("None")),
            HotkeyAction::None
        );
        // Unreadable/unknown stored values fall back to the key default.
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F8, Some("NotAnAction")),
            HotkeyAction::Camera
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F8, Some("")),
            HotkeyAction::Camera
        );
    }

    #[test]
    fn hotkey_debounce_accepts_first_and_slides_on_suppressed_events() {
        let mut last = None;
        // First press passes even right after boot (TickCount64 < threshold).
        assert!(accept_debounced(&mut last, 100, HOTKEY_DEBOUNCE_MS));
        assert!(!accept_debounced(&mut last, 300, HOTKEY_DEBOUNCE_MS));
        // Suppressed events still move the window forward.
        assert!(!accept_debounced(&mut last, 650, HOTKEY_DEBOUNCE_MS));
        assert!(!accept_debounced(&mut last, 900, HOTKEY_DEBOUNCE_MS));
        assert!(accept_debounced(&mut last, 1_300, HOTKEY_DEBOUNCE_MS));
    }

    #[test]
    fn mic_led_update_decisions_match_csharp() {
        assert_eq!(
            evaluate_led_update(1, 2, None, true, false),
            MicLedUpdateDecision::Superseded
        );
        assert_eq!(
            evaluate_led_update(1, 1, None, true, false),
            MicLedUpdateDecision::Apply
        );
        assert_eq!(
            evaluate_led_update(1, 1, Some(false), true, false),
            MicLedUpdateDecision::Apply
        );
        assert_eq!(
            evaluate_led_update(1, 1, Some(true), true, false),
            MicLedUpdateDecision::AlreadyCurrent
        );
        assert_eq!(
            evaluate_led_update(1, 1, Some(true), true, true),
            MicLedUpdateDecision::Apply
        );
        assert_eq!(
            evaluate_led_update(1, 1, Some(true), false, false),
            MicLedUpdateDecision::Apply
        );
        assert!(should_apply_led_update(1, 1, Some(true), false, false));
        assert!(!should_apply_led_update(1, 1, Some(false), false, false));
        assert!(!should_apply_led_update(1, 2, Some(false), false, true));
        assert!(!should_report_toggle(MicLedUpdateDecision::Superseded));
        assert!(should_report_toggle(MicLedUpdateDecision::Apply));
        assert!(is_stable_epoch_snapshot(3, 3));
        assert!(!is_stable_epoch_snapshot(3, 4));
        assert!(should_keep_toggle_after_supersede(Some(true), true));
        assert!(!should_keep_toggle_after_supersede(Some(false), true));
        assert!(!should_keep_toggle_after_supersede(None, false));
    }

    #[test]
    fn mic_mute_core_tracks_epoch_only_on_real_flips() {
        let mut core = MicMuteCore::new();
        assert!(core.on_volume_notify(false));
        assert_eq!(core.epoch, 1);
        assert_eq!(core.last_notified_mute, Some(false));
        // A volume-slider notification repeats the same mute flag.
        assert!(!core.on_volume_notify(false));
        assert_eq!(core.epoch, 1);

        let epoch = core.mark_toggle_target(true);
        assert_eq!(epoch, 2);
        assert_eq!(core.last_notified_mute, Some(true));
        // Our own SetMute echo sees an equal value and does not advance the epoch.
        assert!(!core.on_volume_notify(true));
        assert_eq!(core.epoch, 2);

        // A stale notification that flips the flag advances the epoch and
        // supersedes a LED write captured before it.
        assert!(core.on_volume_notify(false));
        assert_eq!(core.epoch, 3);
        assert_eq!(
            evaluate_led_update(epoch, core.epoch, core.led_state, true, false),
            MicLedUpdateDecision::Superseded
        );

        core.led_state = Some(false);
        assert!(!core.should_refresh_led(false));
        assert!(core.should_refresh_led(true));
    }

    #[test]
    fn camera_state_machine_grant_and_toggle() {
        assert!(!camera_off_from_status_value(None));
        assert!(!camera_off_from_status_value(Some(1)));
        assert!(camera_off_from_status_value(Some(0)));
        assert!(!camera_off_from_status_value(Some(2)));
        assert!(!camera_off_from_status_value(Some(0xFFFF_FFFF)));

        assert!(camera_toggle_target(false));
        assert!(!camera_toggle_target(true));

        let mut grant = CameraGrantState::new();
        assert!(!grant.is_requested());
        // Already writable: no ACL grant is prepared.
        assert!(!grant.should_prepare(true, true, true));
        // Driver unsupported or task scheduler unavailable: skip.
        assert!(!grant.should_prepare(false, false, true));
        assert!(!grant.should_prepare(true, false, false));
        assert!(grant.should_prepare(true, false, true));

        assert!(grant.begin_grant());
        assert!(grant.is_requested());
        // A second press while the grant is in flight does not start another.
        assert!(!grant.begin_grant());
        assert!(!grant.should_prepare(true, false, true));
        // Failed grant clears the flag so the next press retries.
        assert!(!grant.complete(false));
        assert!(!grant.is_requested());
        assert!(grant.begin_grant());
        // Successful grant keeps the fast path marked ready.
        assert!(grant.complete(true));
        assert!(grant.is_requested());
    }
}

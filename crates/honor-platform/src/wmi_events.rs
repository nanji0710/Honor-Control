//! Resilient HONOR `OemWMIEvent` watcher and pure event-code decoding.
//!
//! Mirrors `Hardware/ResilientWmiWatcher.cs` and the event parsing parts of
//! `Features/Performance/PowerModeEventService.cs`. The COM connection and the
//! event enumerator live on a dedicated MTA worker thread; callbacks never run
//! on the caller's thread. Reconnection uses the same bounded backoff as the C#
//! build and a healthy run of 60 s resets the retry ladder.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{Interface, BSTR, GUID, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeSecurity, CoSetProxyBlanket, CLSCTX_INPROC_SERVER, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::{
    VariantClear, VARIANT, VARIANT_0_0, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I4, VT_I8, VT_NULL, VT_R8,
    VT_UI4, VT_UI8,
};
use windows::Win32::System::Wmi::{
    IEnumWbemClassObject, IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices,
    WBEM_E_ACCESS_DENIED, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT,
};

use crate::com::ComInit;

/// WMI event class emitted by the HONOR EC firmware.
pub const EVENT_CLASS: &str = "OemWMIEvent";
/// WQL query used by `PowerModeEventService`.
pub const EVENT_QUERY: &str = "SELECT * FROM OemWMIEvent";
/// Property of the event object that carries the 16-bit event code.
pub const FORCE_PROPERTY: &str = "Force";
/// Only the low 16 bits of the raw property are significant.
pub const EVENT_CODE_MASK: u32 = 0xFFFF;

// Event codes from Features/Performance/PowerModeEventService.cs.
pub const MIC_MUTE_KEY_CODE: u16 = 0x287;
pub const CAMERA_KEY_CODE: u16 = 0x288;
pub const SCREENSHOT_KEY_CODE: u16 = 0x28E;
pub const TOUCHPAD_OFF_KEY_CODE: u16 = 0x2A3;
pub const TOUCHPAD_ON_KEY_CODE: u16 = 0x283;
pub const REFRESH_RATE_KEY_CODE: u16 = 0x2A7;
pub const LEGACY_REFRESH_RATE_KEY_CODE: u16 = 0x2C0;
pub const WEAK_CHARGER_EVENT_CODE: u16 = 0x296;
pub const AMBIGUOUS_USB_C_OR_BACKLIGHT_EVENT_CODE: u16 = 0x293;
pub const THUNDERBOLT_POWER_ERROR_EVENT_CODE: u16 = 0x2C2;
pub const PERFORMANCE_MODE_FAILED_EVENT_CODE: u16 = 0x2A5;
pub const KEYBOARD_BACKLIGHT_AUTO_EVENT_CODE: u16 = 0x2B4;
pub const CAMERA_SLOT_REMOVED_EVENT_CODE: u16 = 0x2E0;
pub const CAMERA_SLOT_STORED_EVENT_CODE: u16 = 0x2E1;
pub const CAMERA_ORIENTATION_FACE_USER_EVENT_CODE: u16 = 0x2E2;
pub const CAMERA_ORIENTATION_FACE_AWAY_EVENT_CODE: u16 = 0x2E3;
pub const CONTROL_PANEL_KEY_CODE: u16 = 0x28A;
pub const YOYO_KEY_CODE: u16 = 0x28B;

pub const POWER_MODE_SMART_OFF_CODE: u16 = 0x2A0;
pub const POWER_MODE_PERFORMANCE_ON_CODE: u16 = 0x2A1;
pub const POWER_MODE_TOGGLE_CODE: u16 = 0x2A6;
pub const POWER_MODE_HUNTER_SILENT_CODE: u16 = 0x2A8;

pub const BACKLIGHT_OFF_EVENT_CODE: u16 = 0x2B1;
pub const BACKLIGHT_LOW_EVENT_CODE: u16 = 0x2B2;
pub const BACKLIGHT_HIGH_EVENT_CODE: u16 = 0x2B3;

/// Reconnection ladder from `ResilientWmiWatcher`.
pub const RECONNECT_DELAYS_MS: [u64; 5] = [2_000, 5_000, 15_000, 30_000, 30_000];
/// A watcher that ran at least this long resets the retry ladder.
pub const HEALTHY_RUN_MS: u64 = 60_000;

const CLSID_WBEM_LOCATOR: GUID = GUID::from_u128(0x4590f811_1d3a_11d0_891f_00aa004b2e24);
const E_ACCESS_DENIED_HR: i32 = 0x8007_0005u32 as i32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventLogLevel {
    Info,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEventAction {
    Ignore,
    SyncOnly,
    Handle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargerEventKind {
    WeakCharger,
    ThunderboltPowerError,
}

/// Typed view of a WMI `Force` property value.
#[derive(Debug, Clone, PartialEq)]
pub enum ForceField {
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Double(f64),
    Bool(bool),
    Text(String),
    Null,
}

/// Raw event payload as a little-endian integer image (tests and diagnostics).
pub fn decode_force_code_bytes_le(bytes: &[u8]) -> Option<u16> {
    match bytes.len() {
        4 => {
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Some((raw & EVENT_CODE_MASK) as u16)
        }
        8 => {
            let raw = u64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            if raw > u32::MAX as u64 {
                None
            } else {
                Some(((raw as u32) & EVENT_CODE_MASK) as u16)
            }
        }
        _ => None,
    }
}

/// Applies the C# `Convert.ToUInt32(value) & 0xFFFF` conversion rules.
pub fn decode_force_code(value: &ForceField) -> Option<u16> {
    let raw = match value {
        ForceField::UInt32(value) => *value,
        ForceField::Int32(value) => u32::try_from(*value).ok()?,
        ForceField::UInt64(value) => u32::try_from(*value).ok()?,
        ForceField::Int64(value) => u32::try_from(*value).ok()?,
        ForceField::Double(value) => {
            if !value.is_finite() || *value < 0.0 || *value > u32::MAX as f64 {
                return None;
            }
            let rounded = value.round_ties_even();
            if !(0.0..=u32::MAX as f64).contains(&rounded) {
                return None;
            }
            rounded as u32
        }
        ForceField::Bool(value) => u32::from(*value),
        ForceField::Text(text) => {
            let parsed = text.trim().parse::<i128>().ok()?;
            if !(0..=u32::MAX as i128).contains(&parsed) {
                return None;
            }
            parsed as u32
        }
        ForceField::Null => return None,
    };
    Some((raw & EVENT_CODE_MASK) as u16)
}

/// True for codes whose actions are gated by the `FunctionHotkeysEnabled` setting.
pub fn is_remappable_key_code(code: u16) -> bool {
    matches!(
        code,
        MIC_MUTE_KEY_CODE
            | CAMERA_KEY_CODE
            | SCREENSHOT_KEY_CODE
            | TOUCHPAD_OFF_KEY_CODE
            | TOUCHPAD_ON_KEY_CODE
            | REFRESH_RATE_KEY_CODE
            | LEGACY_REFRESH_RATE_KEY_CODE
            | CONTROL_PANEL_KEY_CODE
            | YOYO_KEY_CODE
    )
}

/// Log-only firmware notifications documented by the C# service.
pub fn describe_diagnostic_event(code: u16) -> Option<&'static str> {
    match code {
        0x297 => Some("voltage abnormal"),
        0x298 => Some("current abnormal"),
        0x299 => Some("notify ID message"),
        0x29A => Some("cell voltage abnormal"),
        0x29B => Some("charging abnormal"),
        0x29C => Some("NTC temperature abnormal"),
        0x29D => Some("cell voltage high"),
        0x29E => Some("battery permanent failure status"),
        0x29F => Some("power policy status notice"),
        0x2A9 => Some("heat protection entered"),
        0x2AA => Some("heat protection exited"),
        0x2E9 => Some("power policy notice"),
        0x279 => Some("HDMI mux to dGPU"),
        0x27A => Some("HDMI mux to iGPU"),
        0x27B => Some("HDMI plugged in"),
        0x27C => Some("HDMI plugged out"),
        _ => None,
    }
}

/// Exact port of `PowerModeEventService.ClassifyEvent`.
pub fn classify_event(code: u16, hotkeys_enabled: bool) -> HotkeyEventAction {
    if matches!(
        code,
        PERFORMANCE_MODE_FAILED_EVENT_CODE
            | POWER_MODE_TOGGLE_CODE
            | POWER_MODE_HUNTER_SILENT_CODE
            | WEAK_CHARGER_EVENT_CODE
            | AMBIGUOUS_USB_C_OR_BACKLIGHT_EVENT_CODE
            | THUNDERBOLT_POWER_ERROR_EVENT_CODE
            | KEYBOARD_BACKLIGHT_AUTO_EVENT_CODE
            | CAMERA_SLOT_REMOVED_EVENT_CODE
            | CAMERA_SLOT_STORED_EVENT_CODE
            | CAMERA_ORIENTATION_FACE_USER_EVENT_CODE
            | CAMERA_ORIENTATION_FACE_AWAY_EVENT_CODE
            | 0x2E5
            | 0x2E6
            | 0x2E7
            | 0x2E8
    ) || describe_diagnostic_event(code).is_some()
    {
        return HotkeyEventAction::SyncOnly;
    }

    if matches!(
        code,
        BACKLIGHT_OFF_EVENT_CODE
            | BACKLIGHT_LOW_EVENT_CODE
            | BACKLIGHT_HIGH_EVENT_CODE
            | POWER_MODE_SMART_OFF_CODE
            | POWER_MODE_PERFORMANCE_ON_CODE
    ) {
        return if hotkeys_enabled {
            HotkeyEventAction::Handle
        } else {
            HotkeyEventAction::SyncOnly
        };
    }

    if hotkeys_enabled {
        HotkeyEventAction::Handle
    } else {
        HotkeyEventAction::Ignore
    }
}

pub fn map_charger_event(code: u16) -> Option<ChargerEventKind> {
    match code {
        WEAK_CHARGER_EVENT_CODE => Some(ChargerEventKind::WeakCharger),
        THUNDERBOLT_POWER_ERROR_EVENT_CODE => Some(ChargerEventKind::ThunderboltPowerError),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Reconnect policy (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Exact port of `ResilientWmiWatcher.ComputeNextReconnectAttempt`.
pub fn compute_next_reconnect_attempt(
    started_at_ms: u64,
    stopped_at_ms: u64,
    current_attempt: usize,
) -> usize {
    if stopped_at_ms.saturating_sub(started_at_ms) >= HEALTHY_RUN_MS {
        0
    } else {
        current_attempt
    }
}

pub fn should_schedule_initial_reconnect(throw_on_error: bool, max_attempts: usize) -> bool {
    !throw_on_error && max_attempts > 0
}

pub fn reconnect_delay(attempt: usize) -> Option<Duration> {
    RECONNECT_DELAYS_MS
        .get(attempt)
        .map(|milliseconds| Duration::from_millis(*milliseconds))
}

// ---------------------------------------------------------------------------
// Watcher
// ---------------------------------------------------------------------------

type EventCallback = Arc<dyn Fn(u16) + Send + Sync>;
type LogCallback = Arc<dyn Fn(EventLogLevel, &str) + Send + Sync>;

/// Background `OemWMIEvent` subscription. Dropping it cancels the async call
/// and joins the worker thread.
pub struct WmiEventWatcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    connected: Arc<AtomicBool>,
}

impl WmiEventWatcher {
    /// Starts the MTA worker. `on_event` must return quickly (the actual work
    /// belongs on the application's action queue).
    pub fn spawn<F, L>(on_event: F, on_log: L) -> Self
    where
        F: Fn(u16) + Send + Sync + 'static,
        L: Fn(EventLogLevel, &str) + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));
        let on_event: EventCallback = Arc::new(on_event);
        let on_log: LogCallback = Arc::new(on_log);
        let worker_stop = Arc::clone(&stop);
        let worker_connected = Arc::clone(&connected);
        let thread = thread::Builder::new()
            .name("honor-wmi-events".to_string())
            .spawn(move || watcher_worker(on_event, on_log, worker_stop, worker_connected))
            .ok();
        Self {
            stop,
            thread,
            connected,
        }
    }

    /// True while an `OemWMIEvent` subscription is active.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.connected.store(false, Ordering::SeqCst);
    }
}

impl Drop for WmiEventWatcher {
    fn drop(&mut self) {
        self.stop();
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

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn variant_payload(variant: &VARIANT) -> &VARIANT_0_0 {
    unsafe { &*(variant as *const VARIANT as *const VARIANT_0_0) }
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

fn variant_to_force_field(variant: &VARIANT) -> Option<ForceField> {
    let payload = variant_payload(variant);
    let field = match payload.vt {
        VT_I4 => ForceField::Int32(unsafe { payload.Anonymous.lVal }),
        VT_UI4 => ForceField::UInt32(unsafe { payload.Anonymous.ulVal }),
        VT_I8 => ForceField::Int64(unsafe { payload.Anonymous.llVal }),
        VT_UI8 => ForceField::UInt64(unsafe { payload.Anonymous.ullVal }),
        VT_R8 => ForceField::Double(unsafe { payload.Anonymous.dblVal }),
        VT_BOOL => ForceField::Bool(unsafe { payload.Anonymous.boolVal.as_bool() }),
        VT_BSTR => ForceField::Text(variant_bstr(variant)?),
        VT_EMPTY | VT_NULL => ForceField::Null,
        _ => return None,
    };
    Some(field)
}

/// Reads and decodes the `Force` property of an event instance.
pub fn event_code_from_object(object: &IWbemClassObject) -> Option<u16> {
    let name_wide = wide(FORCE_PROPERTY);
    let mut variant = VARIANT::default();
    let get = unsafe {
        object.Get(
            PCWSTR(name_wide.as_ptr()),
            0,
            &mut variant,
            None,
            None,
        )
    };
    if get.is_err() {
        return None;
    }
    let guard = VariantGuard(variant);
    let field = variant_to_force_field(&guard.0)?;
    decode_force_code(&field)
}

/// Enables every privilege already present in the process token, mirroring
/// System.Management's `EnablePrivileges = true`.
fn enable_token_privileges() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, GetTokenInformation, TokenPrivileges, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .is_err()
        {
            return;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenPrivileges, None, 0, &mut needed);
        if needed >= 4 {
            let mut buffer = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenPrivileges,
                Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let count =
                    u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
                for index in 0..count {
                    let offset = 4 + index * 12 + 8;
                    if offset + 4 <= buffer.len() {
                        let current = u32::from_le_bytes([
                            buffer[offset],
                            buffer[offset + 1],
                            buffer[offset + 2],
                            buffer[offset + 3],
                        ]);
                        let updated = (current | SE_PRIVILEGE_ENABLED.0).to_le_bytes();
                        buffer[offset..offset + 4].copy_from_slice(&updated);
                    }
                }
                let _ = AdjustTokenPrivileges(
                    token,
                    false,
                    Some(buffer.as_ptr()
                        as *const windows::Win32::Security::TOKEN_PRIVILEGES),
                    0,
                    None,
                    None,
                );
            }
        }
        let _ = CloseHandle(token);
    }
}

fn init_com_security() {
    static COM_SECURITY: Once = Once::new();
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
}

fn map_com_error(error: windows::core::Error) -> String {
    let hr = error.code().0;
    if hr == WBEM_E_ACCESS_DENIED.0 || hr == E_ACCESS_DENIED_HR {
        format!("access denied (0x{:08X})", hr as u32)
    } else {
        format!("0x{:08X} {}", hr as u32, error.message())
    }
}

fn connect_event_services() -> Result<IWbemServices, String> {
    let locator: IWbemLocator =
        unsafe { CoCreateInstance(&CLSID_WBEM_LOCATOR, None, CLSCTX_INPROC_SERVER) }
            .map_err(map_com_error)?;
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
        )
    }
    .map_err(map_com_error)?;

    if let Ok(unknown) = services.cast::<windows::core::IUnknown>() {
        if let Err(error) = unsafe {
            CoSetProxyBlanket(
                &unknown,
                10, // RPC_C_AUTHN_WINNT
                0,  // RPC_C_AUTHZ_NONE
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
        } {
            return Err(format!(
                "blanket failed: 0x{:08X} {}",
                error.code().0 as u32,
                error.message()
            ));
        }
    }
    Ok(services)
}

/// Runs one subscription until the provider stops it or `stop` is raised.
fn subscribe(
    on_event: &EventCallback,
    on_log: &LogCallback,
    restore: bool,
    stop: &Arc<AtomicBool>,
    connected: &Arc<AtomicBool>,
) -> Result<String, String> {
    let services = connect_event_services()?;
    let enumerator: IEnumWbemClassObject = unsafe {
        services.ExecNotificationQuery(
            &BSTR::from("WQL"),
            &BSTR::from(EVENT_QUERY),
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_RETURN_IMMEDIATELY.0 | WBEM_FLAG_FORWARD_ONLY.0),
            None::<&IWbemContext>,
        )
    }
    .map_err(map_com_error)?;
    connected.store(true, Ordering::SeqCst);
    if restore {
        log(
            on_log,
            EventLogLevel::Info,
            "HONOR WMI event monitoring restored".to_string(),
        );
    }
    loop {
        if stop.load(Ordering::SeqCst) {
            connected.store(false, Ordering::SeqCst);
            return Ok("subscription stopped".to_string());
        }
        let mut objects: [Option<IWbemClassObject>; 8] = std::array::from_fn(|_| None);
        let mut returned = 0u32;
        let hr = unsafe { enumerator.Next(250, &mut objects, &mut returned) };
        if hr.0 < 0 {
            connected.store(false, Ordering::SeqCst);
            return Err(format!("event query failed (0x{:08X})", hr.0 as u32));
        }
        if returned > 0 {
            for object in objects.iter_mut().take(returned as usize) {
                if let Some(object) = object.take() {
                    if let Some(code) = event_code_from_object(&object) {
                        let on_event = Arc::clone(on_event);
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            on_event(code)
                        }));
                    }
                }
            }
            continue;
        }
        if hr.0 == WBEM_S_TIMEDOUT.0 {
            continue;
        }
        connected.store(false, Ordering::SeqCst);
        return Ok(format!("watcher stopped (0x{:08X})", hr.0 as u32));
    }
}

fn sleep_interruptible(duration: Duration, stop: &Arc<AtomicBool>) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    !stop.load(Ordering::SeqCst)
}

fn now_ms() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

fn log(on_log: &LogCallback, level: EventLogLevel, message: String) {
    on_log(level, &message);
}

fn watcher_worker(
    on_event: EventCallback,
    on_log: LogCallback,
    stop: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
) {
    enable_token_privileges();
    let _com = match ComInit::init_mta() {
        Ok(com) => com,
        Err(code) => {
            log(
                &on_log,
                EventLogLevel::Error,
                format!("Could not initialize COM for HONOR WMI events (0x{code:08X})"),
            );
            return;
        }
    };
    init_com_security();

    let mut attempt = 0usize;
    let mut restore = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let started_at = now_ms();
        match subscribe(&on_event, &on_log, restore, &stop, &connected) {
            Ok(reason) => {
                restore = true;
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                log(
                    &on_log,
                    EventLogLevel::Error,
                    format!("HONOR WMI event {reason}"),
                );
                let stopped_at = now_ms();
                attempt = compute_next_reconnect_attempt(started_at, stopped_at, attempt);
            }
            Err(error) => {
                restore = true;
                if attempt == 0 {
                    log(
                        &on_log,
                        EventLogLevel::Error,
                        format!("Could not subscribe to HONOR WMI events: {error}"),
                    );
                } else {
                    log(
                        &on_log,
                        EventLogLevel::Error,
                        format!("HONOR WMI event reconnect attempt {attempt} failed: {error}"),
                    );
                }
            }
        }

        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Some(delay) = reconnect_delay(attempt) else {
            log(
                &on_log,
                EventLogLevel::Error,
                "HONOR WMI event monitoring could not be restored after retries".to_string(),
            );
            return;
        };
        log(
            &on_log,
            EventLogLevel::Error,
            format!(
                "HONOR WMI event watcher stopped; reconnecting in {} ms",
                delay.as_millis()
            ),
        );
        if !sleep_interruptible(delay, &stop) {
            return;
        }
        attempt += 1;
    }
}

fn probe_once() -> bool {
    let services = match connect_event_services() {
        Ok(services) => services,
        Err(_) => return false,
    };
    let query = BSTR::from("SELECT * FROM meta_class WHERE __CLASS = 'OemWMIEvent'");
    let enumerator: IEnumWbemClassObject = match unsafe {
        services.ExecQuery(
            &BSTR::from("WQL"),
            &query,
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0),
            None::<&IWbemContext>,
        )
    } {
        Ok(enumerator) => enumerator,
        Err(_) => return false,
    };
    let mut objects: [Option<IWbemClassObject>; 1] = [None];
    let mut returned = 0u32;
    let hr = unsafe { enumerator.Next(2_000, &mut objects, &mut returned) };
    hr.0 >= 0 && returned > 0
}

/// Probes whether the `OemWMIEvent` class exists; bounded by `timeout` so the
/// caller (capability query) is never blocked by a stalled WMI provider.
pub fn probe_available(timeout: Duration) -> bool {
    let (tx, rx) = mpsc::sync_channel::<bool>(1);
    let spawned = thread::Builder::new()
        .name("honor-wmi-event-probe".to_string())
        .spawn(move || {
            let _com = ComInit::init_mta();
            enable_token_privileges();
            init_com_security();
            let _ = tx.send(probe_once());
        });
    if spawned.is_err() {
        return false;
    }
    rx.recv_timeout(timeout).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_force_code_matches_convert_touint32() {
        assert_eq!(decode_force_code(&ForceField::UInt32(0x287)), Some(0x287));
        // Only the low 16 bits survive the C# mask.
        assert_eq!(
            decode_force_code(&ForceField::UInt32(0x0001_0287)),
            Some(0x287)
        );
        assert_eq!(decode_force_code(&ForceField::Int32(647)), Some(0x287));
        assert_eq!(decode_force_code(&ForceField::Int32(-1)), None);
        assert_eq!(decode_force_code(&ForceField::Int64(0x287)), Some(0x287));
        assert_eq!(decode_force_code(&ForceField::Int64(-5)), None);
        assert_eq!(
            decode_force_code(&ForceField::UInt64(0x1_0000_0287)),
            None
        );
        assert_eq!(decode_force_code(&ForceField::Double(647.0)), Some(0x287));
        assert_eq!(decode_force_code(&ForceField::Double(-1.0)), None);
        assert_eq!(decode_force_code(&ForceField::Double(f64::NAN)), None);
        assert_eq!(decode_force_code(&ForceField::Bool(true)), Some(1));
        assert_eq!(decode_force_code(&ForceField::Bool(false)), Some(0));
        assert_eq!(
            decode_force_code(&ForceField::Text(" 647 ".to_string())),
            Some(0x287)
        );
        assert_eq!(
            decode_force_code(&ForceField::Text("0x287".to_string())),
            None
        );
        assert_eq!(decode_force_code(&ForceField::Text("".to_string())), None);
        assert_eq!(decode_force_code(&ForceField::Text("-1".to_string())), None);
        assert_eq!(decode_force_code(&ForceField::Null), None);
    }

    #[test]
    fn decode_force_code_from_payload_bytes() {
        let payload = [0x87u8, 0x02, 0x00, 0x00];
        assert_eq!(decode_force_code_bytes_le(&payload), Some(0x287));
        let payload = [0x8E, 0x02, 0x00, 0x00];
        assert_eq!(decode_force_code_bytes_le(&payload), Some(0x28E));
        let payload = [0x87, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(decode_force_code_bytes_le(&payload), Some(0x287));
        assert_eq!(decode_force_code_bytes_le(&[0x87, 0x02]), None);
        assert_eq!(decode_force_code_bytes_le(&[]), None);
    }

    #[test]
    fn classify_event_matches_csharp_table() {
        assert_eq!(classify_event(0x287, true), HotkeyEventAction::Handle);
        assert_eq!(classify_event(0x287, false), HotkeyEventAction::Ignore);
        assert_eq!(classify_event(0x28A, true), HotkeyEventAction::Handle);
        assert_eq!(classify_event(0x28B, true), HotkeyEventAction::Handle);
        assert_eq!(classify_event(0x2A7, true), HotkeyEventAction::Handle);
        assert_eq!(classify_event(0x2C0, true), HotkeyEventAction::Handle);

        for sync_only in [
            0x2A5, 0x2A6, 0x2A8, 0x296, 0x293, 0x2C2, 0x2B4, 0x2E0, 0x2E1, 0x2E2, 0x2E3, 0x2E5,
            0x2E6, 0x2E7, 0x2E8, 0x297, 0x27C,
        ] {
            assert_eq!(
                classify_event(sync_only, true),
                HotkeyEventAction::SyncOnly,
                "code 0x{sync_only:X}"
            );
            assert_eq!(
                classify_event(sync_only, false),
                HotkeyEventAction::SyncOnly,
                "code 0x{sync_only:X}"
            );
        }

        for conditional in [0x2B1, 0x2B2, 0x2B3, 0x2A0, 0x2A1] {
            assert_eq!(
                classify_event(conditional, true),
                HotkeyEventAction::Handle,
                "code 0x{conditional:X}"
            );
            assert_eq!(
                classify_event(conditional, false),
                HotkeyEventAction::SyncOnly,
                "code 0x{conditional:X}"
            );
        }

        // An unknown code still passes the catch-all classification; the
        // handler logs it once and does nothing else.
        assert_eq!(classify_event(0x1234, true), HotkeyEventAction::Handle);
        assert_eq!(classify_event(0x1234, false), HotkeyEventAction::Ignore);
    }

    #[test]
    fn remappable_key_codes_cover_every_handler_key() {
        for code in [
            MIC_MUTE_KEY_CODE,
            CAMERA_KEY_CODE,
            SCREENSHOT_KEY_CODE,
            TOUCHPAD_OFF_KEY_CODE,
            TOUCHPAD_ON_KEY_CODE,
            REFRESH_RATE_KEY_CODE,
            LEGACY_REFRESH_RATE_KEY_CODE,
            CONTROL_PANEL_KEY_CODE,
            YOYO_KEY_CODE,
        ] {
            assert!(is_remappable_key_code(code), "code 0x{code:X}");
        }
        assert!(!is_remappable_key_code(0x2A0));
        assert!(!is_remappable_key_code(0x2B1));
    }

    #[test]
    fn diagnostic_and_charger_mapping() {
        assert_eq!(describe_diagnostic_event(0x297), Some("voltage abnormal"));
        assert_eq!(describe_diagnostic_event(0x27B), Some("HDMI plugged in"));
        assert_eq!(describe_diagnostic_event(0x2E9), Some("power policy notice"));
        assert_eq!(describe_diagnostic_event(0x1234), None);
        assert_eq!(
            map_charger_event(WEAK_CHARGER_EVENT_CODE),
            Some(ChargerEventKind::WeakCharger)
        );
        assert_eq!(
            map_charger_event(THUNDERBOLT_POWER_ERROR_EVENT_CODE),
            Some(ChargerEventKind::ThunderboltPowerError)
        );
        assert_eq!(map_charger_event(0x293), None);
    }

    #[test]
    fn reconnect_backoff_matches_resilient_watcher() {
        assert_eq!(compute_next_reconnect_attempt(0, 59_999, 3), 3);
        assert_eq!(compute_next_reconnect_attempt(0, 60_000, 3), 0);
        assert_eq!(compute_next_reconnect_attempt(1_000, 61_000, 4), 0);
        assert_eq!(compute_next_reconnect_attempt(1_000, 60_999, 4), 4);
        assert_eq!(reconnect_delay(0), Some(Duration::from_millis(2_000)));
        assert_eq!(reconnect_delay(1), Some(Duration::from_millis(5_000)));
        assert_eq!(reconnect_delay(2), Some(Duration::from_millis(15_000)));
        assert_eq!(reconnect_delay(3), Some(Duration::from_millis(30_000)));
        assert_eq!(reconnect_delay(4), Some(Duration::from_millis(30_000)));
        assert_eq!(reconnect_delay(5), None);
        assert!(should_schedule_initial_reconnect(false, 5));
        assert!(!should_schedule_initial_reconnect(true, 5));
        assert!(!should_schedule_initial_reconnect(false, 0));
    }
}

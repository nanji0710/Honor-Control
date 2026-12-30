//! Windows Task Scheduler integration and the single-slot privileged command
//! protocol compatible with `Privileged/PrivilegedHardware.cs`.
//!
//! Choice of Task Scheduler backend: the `windows` crate's COM bindings
//! (`ITaskService` / `ITaskFolder` / `ITaskDefinition` / `IRegisteredTask`) are
//! used directly. COM gives exact, locale-independent values for action path,
//! arguments, principal, run level and settings, and registering through
//! `RegisterTaskDefinition` produces the same definition as the C# build
//! without XML escaping or `schtasks` output parsing.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use honor_core::settings::{keys, REGISTRY_PATH};
use windows::core::{Interface, BSTR, GUID, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE, WAIT_ABANDONED,
    WAIT_OBJECT_0,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_NOTIFY_CHANGE_LAST_SET,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::TaskScheduler::{
    IExecAction, IRegisteredTask, ITaskService, TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE,
    TASK_INSTANCES_QUEUE, TASK_LOGON_INTERACTIVE_TOKEN, TASK_LOGON_TYPE, TASK_RUNLEVEL_HIGHEST,
    TASK_RUNLEVEL_TYPE, TASK_STATE_RUNNING,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenMutexW, ReleaseMutex, ResetEvent, WaitForSingleObject,
    MUTEX_ALL_ACCESS,
};
use windows::Win32::System::Variant::VARIANT;

use crate::com::ComInit;
use crate::elevation::{self, ElevationOutcome};
use crate::registry::{self, RegistryError, SettingsStore};
use crate::shell;

pub const TASK_NAME: &str = "Honor MagicBook Helper Privileged Hardware";
pub const LEGACY_TASK_NAMES: [&str; 2] = [
    "Honor Magic Book Helper Privileged Hardware",
    "Honor PC Helper Privileged Hardware",
];
pub const TASK_ARGUMENT: &str = "--run-pending-hardware-command";
pub const TASK_DESCRIPTION: &str = "Honor MagicBook Helper privileged hardware control";
pub const TASK_TIME_LIMIT: &str = "PT5M";
pub const TASK_VERSION: u32 = 2;

pub const SLOT_MUTEX_NAME: &str = r"Local\HonorMagicBookHelper.CommandSlot";
pub const COMMAND_SEPARATOR: char = '\u{001F}';

pub const PICKUP_TIMEOUT: Duration = Duration::from_secs(15);
pub const RESULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const LONG_RESULT_TIMEOUT: Duration = Duration::from_secs(120);
pub const STALE_SLOT_MS: u64 = 120_000;
pub const LOCK_WAIT: Duration = Duration::from_secs(2);
pub const RUNNING_TASK_WAIT: Duration = Duration::from_secs(5);
pub const ELEVATION_TIMEOUT: Duration = Duration::from_secs(300);

pub const MESSAGE_BUSY_SENSORS: &str =
    "Refreshing hardware sensors. Wait a moment and try again.";
pub const MESSAGE_BUSY_OTHER: &str =
    "Another setting is still being applied. Wait a moment and try again.";
pub const MESSAGE_UNCONFIRMED: &str =
    "The setting may still be applying. Check its state in a few seconds.";
pub const MESSAGE_NOT_PICKED_UP: &str =
    "The background task did not respond in time and the command was cancelled. Please try again.";
pub const MESSAGE_HARDWARE_FAILED: &str = "The hardware command failed.";

const CLSID_TASK_SCHEDULER: GUID = GUID::from_u128(0x0f87369f_a4e5_4cfc_bd3e_73e6154572dd);
const TASK_STATE_RUNNING_VALUE: i32 = 4;
const SLOT_LOCK_MILLIS: u32 = 2_000;
const TASK_RUN_POLL_MILLIS: u64 = 50;

#[derive(Debug, thiserror::Error)]
pub enum PrivilegedError {
    #[error("task scheduler error: {0}")]
    TaskScheduler(String),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error("COM initialization failed (0x{0:08X})")]
    ComInit(i32),
    #[error("{0}")]
    Other(String),
}

impl From<windows::core::Error> for PrivilegedError {
    fn from(error: windows::core::Error) -> Self {
        PrivilegedError::TaskScheduler(error.message())
    }
}

// ===========================================================================
// Public data types
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrivilegedTaskState {
    Ready,
    NotRegistered,
    PathMismatch,
    InvalidArguments,
    Disabled,
    NotElevated,
    PrincipalMismatch,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivilegedTaskInspection {
    pub state: PrivilegedTaskState,
    pub registered_path: Option<String>,
    pub expected_path: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Elevation {
    /// The command goes only through the task: a human did not initiate it.
    Never,
    /// The UAC prompt is allowed until a human declines it in this session.
    UnlessDeclined,
    /// A user action: asking is always allowed.
    Interactive,
}

/// Result of a privileged command, suitable for the Tauri command layer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CommandOutcome {
    Applied {
        message: Option<String>,
    },
    Failed {
        exit_code: i32,
        message: Option<String>,
    },
    Declined,
    Busy {
        occupant: Option<String>,
        message: String,
    },
    Unconfirmed {
        /// True when the slot was still ours and was withdrawn because the
        /// task never picked the command up; false when it may still run.
        cancelled_unpicked: bool,
        message: String,
    },
}

impl CommandOutcome {
    pub fn is_applied(&self) -> bool {
        matches!(self, CommandOutcome::Applied { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCommand {
    pub request_id: String,
    pub argument: String,
    pub value: String,
}

impl PendingCommand {
    pub fn encode(&self) -> String {
        format!(
            "{}{COMMAND_SEPARATOR}{}{COMMAND_SEPARATOR}{}",
            self.request_id, self.argument, self.value
        )
    }

    /// Requires exactly three fields and a non-empty request id, like
    /// `RunPendingCommand` after `TryTakePendingCommand`.
    pub fn parse(raw: &str) -> Option<Self> {
        let parts: Vec<&str> = raw.split(COMMAND_SEPARATOR).collect();
        if parts.len() != 3 || parts[0].is_empty() {
            return None;
        }
        Some(Self {
            request_id: parts[0].to_string(),
            argument: parts[1].to_string(),
            value: parts[2].to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub request_id: String,
    pub exit_code: i32,
    pub message: Option<String>,
}

impl CommandResult {
    pub fn parse(raw: &str) -> Option<Self> {
        let parts: Vec<&str> = raw.split(COMMAND_SEPARATOR).collect();
        if parts.len() < 2 || parts[0].is_empty() {
            return None;
        }
        let exit_code = parts[1].trim().parse::<i32>().ok()?;
        let message = parts
            .get(2)
            .copied()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string);
        Some(Self {
            request_id: parts[0].to_string(),
            exit_code,
            message,
        })
    }

    pub fn encode(&self) -> String {
        match &self.message {
            Some(message) => format!(
                "{}{COMMAND_SEPARATOR}{}{COMMAND_SEPARATOR}{message}",
                self.request_id, self.exit_code
            ),
            None => format!("{}{COMMAND_SEPARATOR}{}", self.request_id, self.exit_code),
        }
    }
}

/// Result returned by the app-provided handler of `run_pending_command_with`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandHandlerResult {
    pub exit_code: i32,
    pub message: Option<String>,
}

impl CommandHandlerResult {
    pub fn applied() -> Self {
        Self {
            exit_code: 0,
            message: None,
        }
    }

    pub fn applied_with_message(message: impl Into<String>) -> Self {
        Self {
            exit_code: 0,
            message: Some(message.into()),
        }
    }

    /// Same as `Execute` returning false in the C# build.
    pub fn unparsed() -> Self {
        Self {
            exit_code: 2,
            message: None,
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            exit_code: 1,
            message: Some(message.into()),
        }
    }
}

// ===========================================================================
// Pure protocol rules
// ===========================================================================

/// Missing stamp, a future stamp (before reboot), or a stamp at least 120 s
/// old means the slot value was left behind by a dead owner.
pub fn is_slot_fresh(stamp: Option<u64>, now_ms: u64) -> bool {
    matches!(stamp, Some(written) if written <= now_ms && now_ms - written < STALE_SLOT_MS)
}

pub fn is_slot_stale(stamp: Option<u64>, now_ms: u64) -> bool {
    !is_slot_fresh(stamp, now_ms)
}

pub fn evaluate_task_readiness(
    path_matches: bool,
    args_valid: bool,
    enabled: bool,
    logon_type: Option<i32>,
    run_level: Option<i32>,
    user_id: Option<&str>,
    current_user_sid: Option<&str>,
    current_user_name: Option<&str>,
) -> PrivilegedTaskState {
    evaluate_task_readiness_with(
        path_matches,
        args_valid,
        enabled,
        logon_type,
        run_level,
        user_id,
        current_user_sid,
        current_user_name,
        None,
    )
}

/// Same as `evaluate_task_readiness`, with an optional account-to-SID resolver
/// for task principals stored as a bare user name (`nanji` instead of
/// `PC\nanji`), matching the C# `NTAccount.Translate` fallback.
pub fn evaluate_task_readiness_with(
    path_matches: bool,
    args_valid: bool,
    enabled: bool,
    logon_type: Option<i32>,
    run_level: Option<i32>,
    user_id: Option<&str>,
    current_user_sid: Option<&str>,
    current_user_name: Option<&str>,
    resolve_account_to_sid: Option<&dyn Fn(&str) -> Option<String>>,
) -> PrivilegedTaskState {
    if !path_matches {
        return PrivilegedTaskState::PathMismatch;
    }
    if !args_valid {
        return PrivilegedTaskState::InvalidArguments;
    }
    if !enabled {
        return PrivilegedTaskState::Disabled;
    }
    // TASK_RUNLEVEL_HIGHEST = 1.
    if let Some(level) = run_level {
        if level != TASK_RUNLEVEL_HIGHEST.0 {
            return PrivilegedTaskState::NotElevated;
        }
    }
    // TASK_LOGON_INTERACTIVE_TOKEN = 3.
    if let Some(logon) = logon_type {
        if logon != TASK_LOGON_INTERACTIVE_TOKEN.0 {
            return PrivilegedTaskState::PrincipalMismatch;
        }
    }
    if let Some(user_id) = user_id {
        if !user_id.trim().is_empty()
            && !is_same_principal_with(
                user_id,
                current_user_sid,
                current_user_name,
                resolve_account_to_sid,
            )
        {
            return PrivilegedTaskState::PrincipalMismatch;
        }
    }
    PrivilegedTaskState::Ready
}

pub fn is_same_principal(
    task_user_id: &str,
    current_user_sid: Option<&str>,
    current_user_name: Option<&str>,
) -> bool {
    is_same_principal_with(task_user_id, current_user_sid, current_user_name, None)
}

pub fn is_same_principal_with(
    task_user_id: &str,
    current_user_sid: Option<&str>,
    current_user_name: Option<&str>,
    resolve_account_to_sid: Option<&dyn Fn(&str) -> Option<String>>,
) -> bool {
    let trimmed = task_user_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let sid = current_user_sid.filter(|value| !value.is_empty());
    if let Some(sid) = sid {
        if trimmed.eq_ignore_ascii_case(sid) {
            return true;
        }
    }
    if let Some(name) = current_user_name.filter(|value| !value.is_empty()) {
        if trimmed.eq_ignore_ascii_case(name) {
            return true;
        }
    }
    let Some(sid) = sid else {
        return false;
    };
    let Some(resolver) = resolve_account_to_sid else {
        return false;
    };
    resolver(trimmed)
        .map(|resolved| resolved.eq_ignore_ascii_case(sid))
        .unwrap_or(false)
}

/// Task argument of the UAC fallback launch, mirroring `ResolveElevationArgument`.
pub fn resolve_elevation_argument(argument: &str) -> String {
    if argument == "--apply-power-unlock" {
        "--apply-power-unlock-elevated".to_string()
    } else {
        argument.replace("--apply-", "--set-")
    }
}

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

fn busy_outcome(occupant: Option<&str>, fallback_argument: Option<&str>) -> CommandOutcome {
    let argument = resolve_conflict_argument(occupant, fallback_argument);
    let message = if argument.eq_ignore_ascii_case("--read-sensors") {
        MESSAGE_BUSY_SENSORS
    } else {
        MESSAGE_BUSY_OTHER
    };
    CommandOutcome::Busy {
        occupant: Some(argument),
        message: message.to_string(),
    }
}

// ===========================================================================
// Registry slot helpers
// ===========================================================================

fn now_tick() -> u64 {
    unsafe { GetTickCount64() }
}

fn pending_command() -> Option<String> {
    registry::read_string_value(REGISTRY_PATH, keys::PENDING_HARDWARE_COMMAND)
        .filter(|value| !value.is_empty())
}

fn set_pending_command(value: Option<&str>) -> Result<(), RegistryError> {
    registry::write_string_value(REGISTRY_PATH, keys::PENDING_HARDWARE_COMMAND, value)
}

pub fn pending_command_stamp() -> Option<u64> {
    registry::read_string_value(REGISTRY_PATH, keys::PENDING_HARDWARE_COMMAND_STAMP)
        .and_then(|text| text.trim().parse::<u64>().ok())
}

fn set_pending_command_stamp(value: Option<u64>) -> Result<(), RegistryError> {
    let text = value.map(|stamp| stamp.to_string());
    registry::write_string_value(
        REGISTRY_PATH,
        keys::PENDING_HARDWARE_COMMAND_STAMP,
        text.as_deref(),
    )
}

pub fn hardware_command_result() -> Option<String> {
    registry::read_string_value(REGISTRY_PATH, keys::HARDWARE_COMMAND_RESULT)
}

pub fn set_hardware_command_result(value: Option<&str>) -> Result<(), PrivilegedError> {
    registry::write_string_value(REGISTRY_PATH, keys::HARDWARE_COMMAND_RESULT, value)?;
    Ok(())
}

fn clear_stale_slot_locked() -> Result<(), RegistryError> {
    if pending_command().is_none() {
        return Ok(());
    }
    let now = now_tick();
    let stamp = pending_command_stamp();
    if is_slot_fresh(stamp, now) {
        return Ok(());
    }
    set_pending_command(None)?;
    set_pending_command_stamp(None)?;
    Ok(())
}

// ===========================================================================
// Named command-slot mutex
// ===========================================================================

static TRAY_MUTEX_HANDLE: OnceLock<usize> = OnceLock::new();

fn tray_slot_mutex() -> Result<windows::Win32::Foundation::HANDLE, PrivilegedError> {
    let stored = TRAY_MUTEX_HANDLE.get_or_init(|| {
        let name = registry::wide(SLOT_MUTEX_NAME);
        match unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) } {
            Ok(handle) => handle.0 as usize,
            Err(_) => 0,
        }
    });
    if *stored == 0 {
        return Err(PrivilegedError::Other(
            "Could not create the command slot mutex".to_string(),
        ));
    }
    Ok(windows::Win32::Foundation::HANDLE(
        *stored as *mut core::ffi::c_void
    ))
}

/// Creates the tray-owned command-slot mutex (and keeps it alive for the
/// process lifetime) so the elevated worker finds an existing object.
pub fn ensure_tray_slot_mutex() -> Result<(), PrivilegedError> {
    let _ = tray_slot_mutex()?;
    Ok(())
}

struct TraySlotGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

impl Drop for TraySlotGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.handle);
        }
    }
}

fn lock_tray_slot() -> Option<TraySlotGuard> {
    let handle = tray_slot_mutex().ok()?;
    let wait = unsafe { WaitForSingleObject(handle, SLOT_LOCK_MILLIS) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        Some(TraySlotGuard { handle })
    } else {
        None
    }
}

fn with_slot_lock<T>(action: impl FnOnce() -> T) -> Option<T> {
    let _guard = lock_tray_slot()?;
    Some(action())
}

enum WorkerSlotLock {
    /// The tray is gone (no named mutex); reading/clearing unlocked is allowed.
    Absent,
    Acquired(WorkerSlotGuard),
    Timeout,
}

struct WorkerSlotGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

fn acquire_worker_slot_lock() -> WorkerSlotLock {
    let name = registry::wide(SLOT_MUTEX_NAME);
    // Workers only open an existing tray-created object so a high-integrity
    // process never creates the named mutex with a DACL the tray cannot open.
    let handle = match unsafe { OpenMutexW(MUTEX_ALL_ACCESS, false, PCWSTR(name.as_ptr())) } {
        Ok(handle) => handle,
        Err(_) => return WorkerSlotLock::Absent,
    };
    let wait = unsafe { WaitForSingleObject(handle, SLOT_LOCK_MILLIS) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        WorkerSlotLock::Acquired(WorkerSlotGuard { handle })
    } else {
        unsafe {
            let _ = CloseHandle(handle);
        }
        WorkerSlotLock::Timeout
    }
}

// ===========================================================================
// Registry change notification waits
// ===========================================================================

fn open_settings_key_for_notify() -> Option<HKEY> {
    let path = registry::wide(REGISTRY_PATH);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if status == ERROR_SUCCESS {
        Some(key)
    } else {
        None
    }
}

fn poll_until_completed<F: FnMut() -> bool>(completed: &mut F, deadline: Instant) -> bool {
    let mut delay_ms = 5u64;
    loop {
        if completed() {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remaining = deadline - now;
        std::thread::sleep(Duration::from_millis(delay_ms).min(remaining));
        if delay_ms < 50 {
            delay_ms *= 2;
        }
    }
}

/// Waits for a registry change: arms `RegNotifyChangeKeyValue` before checking
/// the predicate so a write between the two is not missed. Falls back to
/// exponential polling when the key cannot be watched.
fn wait_until_completed<F: FnMut() -> bool>(timeout: Duration, mut completed: F) -> bool {
    let deadline = Instant::now() + timeout;
    let Some(key) = open_settings_key_for_notify() else {
        return poll_until_completed(&mut completed, deadline);
    };
    let event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) } {
        Ok(handle) => handle,
        Err(_) => {
            unsafe {
                let _ = RegCloseKey(key);
            }
            return poll_until_completed(&mut completed, deadline);
        }
    };

    let result = loop {
        unsafe {
            let _ = ResetEvent(event);
        }
        let notify = unsafe {
            RegNotifyChangeKeyValue(
                key,
                false,
                REG_NOTIFY_CHANGE_LAST_SET,
                Some(event),
                true,
            )
        };
        if notify != ERROR_SUCCESS {
            break poll_until_completed(&mut completed, deadline);
        }
        if completed() {
            break true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break false;
        }
        let wait_ms = remaining.as_millis().min(u32::MAX as u128).max(1) as u32;
        unsafe {
            let _ = WaitForSingleObject(event, wait_ms);
        }
    };

    unsafe {
        let _ = CloseHandle(event);
        let _ = RegCloseKey(key);
    }
    result
}

// ===========================================================================
// Slot reservation / pickup / result waits
// ===========================================================================

fn try_reserve_slot(
    command: &str,
    elevation: Elevation,
) -> Result<Option<String>, PrivilegedError> {
    let is_sensor_read = command.contains(&format!(
        "{COMMAND_SEPARATOR}--read-sensors{COMMAND_SEPARATOR}"
    ));
    let attempts = if elevation == Elevation::Never && !is_sensor_read {
        3
    } else {
        1
    };
    for attempt in 1..=attempts {
        let occupant = with_slot_lock(|| -> Result<Option<String>, RegistryError> {
            clear_stale_slot_locked()?;
            let current = pending_command();
            if current.is_none() {
                set_pending_command(Some(command))?;
                set_pending_command_stamp(Some(now_tick()))?;
                Ok(None)
            } else {
                Ok(current)
            }
        });
        let occupant = match occupant {
            Some(Ok(occupant)) => occupant,
            Some(Err(error)) => return Err(PrivilegedError::Registry(error)),
            None => return Ok(Some("mutex-timeout".to_string())),
        };
        match occupant {
            None => return Ok(None),
            Some(current) => {
                if attempt >= attempts {
                    return Ok(Some(current));
                }
                std::thread::sleep(Duration::from_millis(700));
            }
        }
    }
    Ok(Some("unknown".to_string()))
}

fn release_pending_command(request_id: &str) -> bool {
    let result = with_slot_lock(|| -> bool {
        let Some(current) = pending_command() else {
            return false;
        };
        let prefix = format!("{request_id}{COMMAND_SEPARATOR}");
        if current.starts_with(&prefix) {
            let _ = set_pending_command(None);
            let _ = set_pending_command_stamp(None);
            true
        } else {
            false
        }
    });
    result.unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickupOutcome {
    PickedUp,
    Replaced(String),
    Timeout,
}

/// Waits until the slot is empty (picked up) or holds someone else's command.
pub fn wait_for_pickup(command: &str, timeout: Duration) -> PickupOutcome {
    let mut occupant: Option<String> = None;
    let mut picked = wait_until_completed(timeout, || match pending_command() {
        None => true,
        Some(current) if current == command => false,
        Some(current) => {
            occupant = Some(current);
            true
        }
    });
    if !picked && pending_command().is_none() {
        // The slot could have emptied at the interval boundary.
        picked = true;
    }
    if !picked {
        return PickupOutcome::Timeout;
    }
    match occupant {
        Some(current) => PickupOutcome::Replaced(current),
        None => PickupOutcome::PickedUp,
    }
}

/// Waits for `HardwareCommandResult` to carry a result for `request_id`.
pub fn wait_for_result(request_id: &str, timeout: Duration) -> Option<CommandResult> {
    let mut parsed: Option<CommandResult> = None;
    let matched = wait_until_completed(timeout, || {
        if let Some(raw) = hardware_command_result() {
            if let Some(result) = CommandResult::parse(&raw) {
                if result.request_id == request_id {
                    parsed = Some(result);
                    return true;
                }
            }
        }
        false
    });
    if matched {
        parsed
    } else {
        None
    }
}

/// Clears a slot left behind by a process that died between reserving the slot
/// and starting the task. Called by the tray once at startup.
pub fn clear_pending_command() -> bool {
    let result = with_slot_lock(|| {
        let had_command = pending_command().is_some();
        let _ = set_pending_command(None);
        let _ = set_pending_command_stamp(None);
        had_command
    });
    result.unwrap_or(false)
}

/// Removes the pending command and its stamp with the worker-side mutex rules
/// and returns the raw slot value. `Ok(None)` means there was nothing to run.
pub fn take_pending_command() -> Result<Option<String>, PrivilegedError> {
    let guard = match acquire_worker_slot_lock() {
        WorkerSlotLock::Acquired(guard) => Some(guard),
        WorkerSlotLock::Absent => None,
        WorkerSlotLock::Timeout => {
            return Err(PrivilegedError::Other(
                "Privileged hardware task could not acquire command slot mutex within 2 s; skipping slot read"
                    .to_string(),
            ));
        }
    };

    let result = (|| -> Result<Option<String>, PrivilegedError> {
        let Some(command) = pending_command() else {
            return Ok(None);
        };
        set_pending_command(None)?;
        set_pending_command_stamp(None)?;
        Ok(Some(command))
    })();
    drop(guard);
    result
}

// ===========================================================================
// Task Scheduler COM
// ===========================================================================

fn create_service() -> Result<ITaskService, PrivilegedError> {
    let service: ITaskService = unsafe {
        CoCreateInstance(&CLSID_TASK_SCHEDULER, None, CLSCTX_INPROC_SERVER)
    }?;
    let empty = VARIANT::default();
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }?;
    Ok(service)
}

fn delete_task_if_present(
    folder: &windows::Win32::System::TaskScheduler::ITaskFolder,
    name: &str,
) -> Result<bool, PrivilegedError> {
    match unsafe { folder.DeleteTask(&BSTR::from(name), 0) } {
        Ok(()) => Ok(true),
        Err(error) if crate::win32_error_code(&error) == 2 => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn delete_legacy_tasks(folder: &windows::Win32::System::TaskScheduler::ITaskFolder) {
    for name in LEGACY_TASK_NAMES {
        let _ = delete_task_if_present(folder, name);
    }
}

static TASKS_VERIFIED: AtomicBool = AtomicBool::new(false);

/// Resets the cached readiness result (for example after a task start failed).
pub fn invalidate_task_cache() {
    TASKS_VERIFIED.store(false, Ordering::SeqCst);
}

static LAST_TASK_ARGUMENT: Mutex<Option<String>> = Mutex::new(None);

fn set_last_task_argument(argument: &str) {
    if let Ok(mut guard) = LAST_TASK_ARGUMENT.lock() {
        *guard = Some(argument.to_string());
    }
}

fn last_task_argument() -> Option<String> {
    LAST_TASK_ARGUMENT.lock().ok().and_then(|guard| guard.clone())
}

/// Registers the privileged task for the current executable and deletes the
/// legacy task names. Requires an elevated caller.
pub fn ensure_registered() -> Result<(), PrivilegedError> {
    let exe = shell::current_exe_path().map_err(|error| PrivilegedError::Other(error.to_string()))?;
    ensure_registered_for(&exe)
}

pub fn ensure_registered_for(exe: &Path) -> Result<(), PrivilegedError> {
    let _com = ComInit::init_mta().map_err(PrivilegedError::ComInit)?;
    let service = create_service()?;
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }?;
    let definition = unsafe { service.NewTask(0) }?;

    let registration = unsafe { definition.RegistrationInfo() }?;
    unsafe { registration.SetDescription(&BSTR::from(TASK_DESCRIPTION)) }?;

    let principal = unsafe { definition.Principal() }?;
    let user_name = shell::current_user_name();
    unsafe { principal.SetUserId(&BSTR::from(user_name.as_str())) }?;
    unsafe { principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN) }?;
    unsafe { principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST) }?;

    let settings = unsafe { definition.Settings() }?;
    unsafe { settings.SetEnabled(VARIANT_TRUE) }?;
    unsafe { settings.SetAllowDemandStart(VARIANT_TRUE) }?;
    unsafe { settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE) }?;
    unsafe { settings.SetStopIfGoingOnBatteries(VARIANT_FALSE) }?;
    unsafe { settings.SetExecutionTimeLimit(&BSTR::from(TASK_TIME_LIMIT)) }?;
    unsafe { settings.SetMultipleInstances(TASK_INSTANCES_QUEUE) }?;

    let actions = unsafe { definition.Actions() }?;
    let action = unsafe { actions.Create(TASK_ACTION_EXEC) }?;
    let exec: IExecAction = action.cast()?;
    let exe_text = exe.to_string_lossy().to_string();
    unsafe { exec.SetPath(&BSTR::from(exe_text.as_str())) }?;
    unsafe { exec.SetArguments(&BSTR::from(TASK_ARGUMENT)) }?;

    let empty = VARIANT::default();
    unsafe {
        folder.RegisterTaskDefinition(
            &BSTR::from(TASK_NAME),
            &definition,
            TASK_CREATE_OR_UPDATE.0,
            &empty,
            &empty,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &empty,
        )
    }?;

    TASKS_VERIFIED.store(true, Ordering::SeqCst);
    let _ = LAST_TASK_ARGUMENT.lock().map(|mut guard| *guard = None);

    // Record the schema version inside the now-registered elevated task so an
    // older task can self-upgrade without another UAC prompt.
    let store = SettingsStore::open()?;
    store.write_u32(keys::PRIVILEGED_TASK_VERSION, TASK_VERSION)?;

    // After the current task: a refused legacy deletion must not undo the registration.
    delete_legacy_tasks(&folder);
    Ok(())
}

/// Deletes the current and legacy task names. Missing tasks are ignored.
pub fn remove_registered() -> Result<(), PrivilegedError> {
    let _com = ComInit::init_mta().map_err(PrivilegedError::ComInit)?;
    let service = create_service()?;
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }?;
    invalidate_task_cache();
    let _ = delete_task_if_present(&folder, TASK_NAME)?;
    delete_legacy_tasks(&folder);
    Ok(())
}

fn inspect_task_core(expected: &Path) -> PrivilegedTaskInspection {
    let expected_text = expected.to_string_lossy().to_string();
    let unavailable = |message: String| PrivilegedTaskInspection {
        state: PrivilegedTaskState::Unavailable,
        registered_path: None,
        expected_path: expected_text.clone(),
        error: Some(message),
    };

    let _com = match ComInit::init_mta() {
        Ok(com) => com,
        Err(code) => return unavailable(format!("COM initialization failed (0x{code:08X})")),
    };
    let service = match create_service() {
        Ok(service) => service,
        Err(error) => return unavailable(error.to_string()),
    };
    let folder = match unsafe { service.GetFolder(&BSTR::from("\\")) } {
        Ok(folder) => folder,
        Err(error) => return unavailable(error.message()),
    };
    let task = match unsafe { folder.GetTask(&BSTR::from(TASK_NAME)) } {
        Ok(task) => task,
        Err(error) if crate::win32_error_code(&error) == 2 => {
            return PrivilegedTaskInspection {
                state: PrivilegedTaskState::NotRegistered,
                registered_path: None,
                expected_path: expected_text,
                error: None,
            };
        }
        Err(error) => return unavailable(error.message()),
    };

    let definition = match unsafe { task.Definition() } {
        Ok(definition) => definition,
        Err(error) => return unavailable(error.message()),
    };
    let action = match unsafe { definition.Actions() }
        .and_then(|actions| unsafe { actions.get_Item(1) })
        .and_then(|action| action.cast::<IExecAction>())
    {
        Ok(action) => action,
        Err(error) => return unavailable(error.message()),
    };

    let mut path_bstr = BSTR::default();
    if let Err(error) = unsafe { action.Path(&mut path_bstr) } {
        return unavailable(error.message());
    }
    let registered_path = path_bstr.to_string();
    let mut args_bstr = BSTR::default();
    if let Err(error) = unsafe { action.Arguments(&mut args_bstr) } {
        return unavailable(error.message());
    }
    let arguments = args_bstr.to_string();

    let path_matches = !registered_path.trim().is_empty()
        && Path::new(&registered_path).is_file()
        && shell::paths_equal(Path::new(&registered_path), expected);
    let args_valid = arguments.trim() == TASK_ARGUMENT;

    let metadata = (|| -> Result<(bool, i32, i32, String), windows::core::Error> {
        let settings = unsafe { definition.Settings() }?;
        let principal = unsafe { definition.Principal() }?;

        let mut enabled = VARIANT_BOOL::default();
        unsafe { settings.Enabled(&mut enabled) }?;
        let mut logon = TASK_LOGON_TYPE(0);
        unsafe { principal.LogonType(&mut logon) }?;
        let mut run_level = TASK_RUNLEVEL_TYPE(0);
        unsafe { principal.RunLevel(&mut run_level) }?;
        let mut user = BSTR::default();
        unsafe { principal.UserId(&mut user) }?;
        Ok((enabled.0 != 0, logon.0, run_level.0, user.to_string()))
    })();

    let (enabled, logon_type, run_level, user_id) = match metadata {
        Ok(values) => values,
        Err(error) => {
            return PrivilegedTaskInspection {
                state: PrivilegedTaskState::Unavailable,
                registered_path: Some(registered_path),
                expected_path: expected_text,
                error: Some(error.message()),
            };
        }
    };

    let current_sid = shell::current_user_sid();
    let current_name = shell::current_user_name();
    let resolve_account = |account: &str| shell::resolve_account_to_sid(account);
    let state = evaluate_task_readiness_with(
        path_matches,
        args_valid,
        enabled,
        Some(logon_type),
        Some(run_level),
        if user_id.is_empty() {
            None
        } else {
            Some(user_id.as_str())
        },
        current_sid.as_deref(),
        if current_name.is_empty() {
            None
        } else {
            Some(current_name.as_str())
        },
        Some(&resolve_account),
    );
    PrivilegedTaskInspection {
        state,
        registered_path: Some(registered_path),
        expected_path: expected_text,
        error: None,
    }
}

/// Inspects the registered task against the current executable.
pub fn inspect_task() -> PrivilegedTaskInspection {
    let expected = match shell::current_exe_path() {
        Ok(path) => path,
        Err(error) => {
            return PrivilegedTaskInspection {
                state: PrivilegedTaskState::Unavailable,
                registered_path: None,
                expected_path: String::new(),
                error: Some(error.to_string()),
            };
        }
    };
    let inspection = inspect_task_core(&expected);
    TASKS_VERIFIED.store(inspection.state == PrivilegedTaskState::Ready, Ordering::SeqCst);
    inspection
}

/// Inspects the registered task against an explicit executable path without
/// touching the cached readiness flag.
pub fn inspect_task_for(expected: &Path) -> PrivilegedTaskInspection {
    inspect_task_core(expected)
}

/// Whether the privileged task is registered and ready for this executable;
/// the result is cached until a run fails or the cache is invalidated.
pub fn are_tasks_available() -> bool {
    if TASKS_VERIFIED.load(Ordering::SeqCst) {
        return true;
    }
    let expected = match shell::current_exe_path() {
        Ok(path) => path,
        Err(_) => return false,
    };
    let inspection = inspect_task_core(&expected);
    let ready = inspection.state == PrivilegedTaskState::Ready;
    TASKS_VERIFIED.store(ready, Ordering::SeqCst);
    ready
}

/// True while a registered task instance is executing another command.
pub fn is_task_running() -> Result<bool, PrivilegedError> {
    let _com = ComInit::init_mta().map_err(PrivilegedError::ComInit)?;
    let service = create_service()?;
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }?;
    let task = match unsafe { folder.GetTask(&BSTR::from(TASK_NAME)) } {
        Ok(task) => task,
        Err(error) if crate::win32_error_code(&error) == 2 => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    Ok(unsafe { task.State() }? == TASK_STATE_RUNNING)
}

fn task_state_is_running(task: &IRegisteredTask) -> bool {
    match unsafe { task.State() } {
        Ok(state) => state.0 == TASK_STATE_RUNNING_VALUE,
        // A state that cannot be read is not a reason to refuse the command.
        Err(_) => false,
    }
}

/// Whether the slot holds a fresh command, an elevated fallback is active, or
/// the task is currently running.
pub fn is_command_pending(fail_closed_on_task_query_error: bool) -> bool {
    if ACTIVE_ELEVATED_FALLBACKS.load(Ordering::SeqCst) > 0 {
        return true;
    }
    if pending_command().is_some() && is_slot_fresh(pending_command_stamp(), now_tick()) {
        return true;
    }
    match is_task_running() {
        Ok(running) => running,
        Err(_) => fail_closed_on_task_query_error,
    }
}

// ===========================================================================
// Elevated UAC fallback
// ===========================================================================

static ACTIVE_ELEVATED_FALLBACKS: AtomicU32 = AtomicU32::new(0);
static ELEVATION_DECLINED: AtomicBool = AtomicBool::new(false);

struct FallbackGuard;

impl Drop for FallbackGuard {
    fn drop(&mut self) {
        ACTIVE_ELEVATED_FALLBACKS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn note_elevation_declined() {
    ELEVATION_DECLINED.store(true, Ordering::SeqCst);
}

pub fn elevation_declined() -> bool {
    ELEVATION_DECLINED.load(Ordering::SeqCst)
}

pub fn reset_elevation_declined() {
    ELEVATION_DECLINED.store(false, Ordering::SeqCst);
}

fn can_elevate(elevation: Elevation) -> bool {
    match elevation {
        Elevation::Interactive => true,
        Elevation::UnlessDeclined => !elevation_declined(),
        Elevation::Never => false,
    }
}

fn run_elevated_and_install(argument: &str, value: &str) -> CommandOutcome {
    let exe = match shell::current_exe_path() {
        Ok(exe) => exe,
        Err(error) => {
            return CommandOutcome::Failed {
                exit_code: -1,
                message: Some(error.to_string()),
            };
        }
    };
    let elevation_argument = resolve_elevation_argument(argument);
    let args = vec![elevation_argument, value.to_string()];
    ACTIVE_ELEVATED_FALLBACKS.fetch_add(1, Ordering::SeqCst);
    let _guard = FallbackGuard;
    match elevation::run_elevated_and_wait(&exe, &args, ELEVATION_TIMEOUT) {
        Ok(ElevationOutcome::Exited { exit_code: 0 }) => CommandOutcome::Applied { message: None },
        Ok(ElevationOutcome::Exited { exit_code }) => CommandOutcome::Failed {
            exit_code: exit_code as i32,
            message: Some(format!(
                "The elevated hardware command exited with code {exit_code}."
            )),
        },
        Ok(ElevationOutcome::Declined) => {
            note_elevation_declined();
            CommandOutcome::Declined
        }
        Ok(ElevationOutcome::Timeout) => CommandOutcome::Unconfirmed {
            cancelled_unpicked: false,
            message: MESSAGE_UNCONFIRMED.to_string(),
        },
        Err(error) => CommandOutcome::Failed {
            exit_code: -1,
            message: Some(error.to_string()),
        },
    }
}

static RUN_LOCK: Mutex<()> = Mutex::new(());

fn acquire_run_lock(wait: Duration) -> Option<std::sync::MutexGuard<'static, ()>> {
    let deadline = Instant::now() + wait;
    loop {
        match RUN_LOCK.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

/// Hands a command to the background task and waits for its outcome.
///
/// Reserves the single slot, starts the task, waits for pickup (15 s) and the
/// result (30 s, or 120 s for long commands), and falls back to UAC only when
/// the task was unavailable or failed before `Run` was entered. Once the task
/// has been started, a missing pickup/result is reported as `Unconfirmed` and
/// never retried through UAC.
pub fn run_privileged_command(
    argument: &str,
    value: &str,
    elevation: Elevation,
    result_timeout: Duration,
) -> CommandOutcome {
    let Some(_run_guard) = acquire_run_lock(LOCK_WAIT) else {
        let occupant = pending_command();
        return busy_outcome(occupant.as_deref(), Some(argument));
    };

    if !are_tasks_available() {
        if can_elevate(elevation) {
            return run_elevated_and_install(argument, value);
        }
        return CommandOutcome::Failed {
            exit_code: -1,
            message: Some("The privileged hardware task is not available.".to_string()),
        };
    }

    let request_id = shell::new_guid_hex();
    let command = PendingCommand {
        request_id: request_id.clone(),
        argument: argument.to_string(),
        value: value.to_string(),
    }
    .encode();

    match try_reserve_slot(&command, elevation) {
        Ok(None) => {}
        Ok(Some(occupant)) => return busy_outcome(Some(&occupant), None),
        Err(error) => {
            invalidate_task_cache();
            release_pending_command(&request_id);
            if can_elevate(elevation) {
                return run_elevated_and_install(argument, value);
            }
            return CommandOutcome::Failed {
                exit_code: -1,
                message: Some(error.to_string()),
            };
        }
    }

    let mut task_started = false;
    let run_result: Result<CommandOutcome, PrivilegedError> = (|| {
        let _com = ComInit::init_mta().map_err(PrivilegedError::ComInit)?;
        let service = create_service()?;
        let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }?;
        let task = unsafe { folder.GetTask(&BSTR::from(TASK_NAME)) }?;

        // Wait for a previous instance to finish before starting this one.
        let running_deadline = Instant::now() + RUNNING_TASK_WAIT;
        while task_state_is_running(&task) {
            if Instant::now() >= running_deadline {
                let last = last_task_argument();
                return Ok(busy_outcome(None, last.as_deref().or(Some(argument))));
            }
            std::thread::sleep(Duration::from_millis(TASK_RUN_POLL_MILLIS));
        }

        set_hardware_command_result(None)?;
        set_last_task_argument(argument);
        let empty = VARIANT::default();
        let _running_task = unsafe { task.Run(&empty) }?;
        task_started = true;

        match wait_for_pickup(&command, PICKUP_TIMEOUT) {
            PickupOutcome::PickedUp => {}
            PickupOutcome::Replaced(occupant) => {
                return Ok(busy_outcome(Some(&occupant), None));
            }
            PickupOutcome::Timeout => {
                let cleared = release_pending_command(&request_id);
                invalidate_task_cache();
                if elevation == Elevation::Interactive {
                    let message = if cleared {
                        MESSAGE_NOT_PICKED_UP
                    } else {
                        MESSAGE_UNCONFIRMED
                    };
                    return Ok(CommandOutcome::Unconfirmed {
                        cancelled_unpicked: cleared,
                        message: message.to_string(),
                    });
                }
                return Ok(CommandOutcome::Unconfirmed {
                    cancelled_unpicked: cleared,
                    message: MESSAGE_NOT_PICKED_UP.to_string(),
                });
            }
        }

        match wait_for_result(&request_id, result_timeout) {
            Some(result) => {
                let _ = set_hardware_command_result(None);
                if result.exit_code == 0 {
                    Ok(CommandOutcome::Applied {
                        message: result.message,
                    })
                } else if result.exit_code == 1 {
                    Ok(CommandOutcome::Failed {
                        exit_code: 1,
                        message: Some(
                            result
                                .message
                                .unwrap_or_else(|| MESSAGE_HARDWARE_FAILED.to_string()),
                        ),
                    })
                } else {
                    Ok(CommandOutcome::Failed {
                        exit_code: result.exit_code,
                        message: result.message,
                    })
                }
            }
            None => {
                let own_prefix = format!("{request_id}{COMMAND_SEPARATOR}");
                if let Some(current) = pending_command() {
                    if !current.starts_with(&own_prefix) && elevation == Elevation::Interactive {
                        return Ok(busy_outcome(Some(&current), Some(argument)));
                    }
                }
                Ok(CommandOutcome::Unconfirmed {
                    cancelled_unpicked: false,
                    message: MESSAGE_UNCONFIRMED.to_string(),
                })
            }
        }
    })();

    // Runs on every task path, after the result has been observed.
    release_pending_command(&request_id);

    match run_result {
        Ok(outcome) => outcome,
        Err(error) => {
            invalidate_task_cache();
            if task_started {
                // The task may still execute/write: never repeat through UAC.
                CommandOutcome::Unconfirmed {
                    cancelled_unpicked: false,
                    message: MESSAGE_UNCONFIRMED.to_string(),
                }
            } else if can_elevate(elevation) {
                run_elevated_and_install(argument, value)
            } else {
                CommandOutcome::Failed {
                    exit_code: -1,
                    message: Some(error.to_string()),
                }
            }
        }
    }
}

/// Convenience wrapper for normal commands (30 s result budget).
pub fn run_privileged_command_short(
    argument: &str,
    value: &str,
    elevation: Elevation,
) -> CommandOutcome {
    run_privileged_command(argument, value, elevation, RESULT_TIMEOUT)
}

/// Convenience wrapper for long commands such as HONOR service stop/start
/// (120 s result budget).
pub fn run_privileged_command_long(
    argument: &str,
    value: &str,
    elevation: Elevation,
) -> CommandOutcome {
    run_privileged_command(argument, value, elevation, LONG_RESULT_TIMEOUT)
}

// ===========================================================================
// Worker entry point
// ===========================================================================

/// Writes one result line set into `HardwareCommandResult`.
pub fn write_command_result(
    request_id: &str,
    exit_code: i32,
    message: Option<&str>,
) -> Result<(), PrivilegedError> {
    let raw = match message {
        Some(text) => format!(
            "{request_id}{COMMAND_SEPARATOR}{exit_code}{COMMAND_SEPARATOR}{text}"
        ),
        None => format!("{request_id}{COMMAND_SEPARATOR}{exit_code}"),
    };
    set_hardware_command_result(Some(&raw))
}

/// Re-registers an outdated task definition from inside the already-elevated
/// task process, avoiding a UAC prompt on upgrades.
pub fn upgrade_registration_if_needed() -> bool {
    let version = SettingsStore::open()
        .and_then(|store| store.read_u32(keys::PRIVILEGED_TASK_VERSION))
        .ok()
        .flatten()
        .unwrap_or(0);
    if version >= TASK_VERSION {
        return false;
    }
    ensure_registered().is_ok()
}

/// Entry point of the background task with an app-supplied command handler.
///
/// Mirrors `PrivilegedHardware.RunPendingCommand`: takes the pending command
/// (clearing slot and stamp), writes `requestId\x1fexitCode[\x1fmessage]`,
/// then self-upgrades the task registration when needed. Returns the process
/// exit code: 0 applied, 1 handler failure, 2 missing/malformed command.
pub fn run_pending_command_with<F>(handler: F) -> i32
where
    F: FnOnce(&PendingCommand) -> CommandHandlerResult,
{
    let raw = match take_pending_command() {
        Ok(Some(raw)) => raw,
        _ => return 2,
    };
    let Some(command) = PendingCommand::parse(&raw) else {
        return 2;
    };

    let result = handler(&command);
    let _ = write_command_result(
        &command.request_id,
        result.exit_code,
        result.message.as_deref(),
    );
    let _ = upgrade_registration_if_needed();
    result.exit_code
}

/// Default worker entry point used until the app registers its command
/// handlers: takes the command and reports exit code 2 (not handled), matching
/// the C# `Execute` default branch for an unknown argument.
pub fn run_pending_command() -> i32 {
    run_pending_command_with(|_| CommandHandlerResult::unparsed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_command_roundtrip_and_separator_rules() {
        let command = PendingCommand {
            request_id: "abc123".to_string(),
            argument: "--apply-noise-mode".to_string(),
            value: "Quiet".to_string(),
        };
        let raw = command.encode();
        assert_eq!(raw, "abc123\u{1f}--apply-noise-mode\u{1f}Quiet");
        assert_eq!(PendingCommand::parse(&raw), Some(command));

        assert!(PendingCommand::parse("abc123\u{1f}--apply-fn-lock").is_none());
        assert!(PendingCommand::parse("abc123\u{1f}a\u{1f}b\u{1f}c").is_none());
        assert!(PendingCommand::parse("\u{1f}a\u{1f}b").is_none());
        assert!(PendingCommand::parse("").is_none());
    }

    #[test]
    fn command_result_roundtrip_with_and_without_message() {
        let with_message = CommandResult {
            request_id: "id1".to_string(),
            exit_code: 1,
            message: Some("refused".to_string()),
        };
        let raw = with_message.encode();
        assert_eq!(raw, "id1\u{1f}1\u{1f}refused");
        assert_eq!(CommandResult::parse(&raw), Some(with_message));

        let without = CommandResult {
            request_id: "id2".to_string(),
            exit_code: 0,
            message: None,
        };
        let raw = without.encode();
        assert_eq!(raw, "id2\u{1f}0");
        assert_eq!(CommandResult::parse(&raw), Some(without));

        // Whitespace/empty third field is not a message.
        assert_eq!(
            CommandResult::parse("id3\u{1f}1\u{1f}  "),
            Some(CommandResult {
                request_id: "id3".to_string(),
                exit_code: 1,
                message: None
            })
        );
        assert!(CommandResult::parse("id4").is_none());
        assert!(CommandResult::parse("id5\u{1f}x").is_none());
        assert!(CommandResult::parse("\u{1f}0").is_none());
    }

    #[test]
    fn stale_slot_rules_match_csharp() {
        assert!(is_slot_fresh(Some(1_000), 1_000));
        assert!(is_slot_fresh(Some(1_000), 1_000 + STALE_SLOT_MS - 1));
        assert!(!is_slot_fresh(Some(1_000), 1_000 + STALE_SLOT_MS));
        assert!(!is_slot_fresh(Some(1_000), 999)); // future / before reboot
        assert!(!is_slot_fresh(None, 1_000)); // missing stamp
        assert!(is_slot_stale(None, 1_000));
        assert!(is_slot_stale(Some(2_000), 1_000));
        assert!(is_slot_stale(Some(0), STALE_SLOT_MS));
        assert!(!is_slot_stale(Some(0), STALE_SLOT_MS - 1));
    }

    #[test]
    fn readiness_matrix() {
        let sid = Some("S-1-5-21-1");
        let name = Some("PC\\user");
        assert_eq!(
            evaluate_task_readiness(false, true, true, Some(3), Some(1), name, sid, name),
            PrivilegedTaskState::PathMismatch
        );
        assert_eq!(
            evaluate_task_readiness(true, false, true, Some(3), Some(1), name, sid, name),
            PrivilegedTaskState::InvalidArguments
        );
        assert_eq!(
            evaluate_task_readiness(true, true, false, Some(3), Some(1), name, sid, name),
            PrivilegedTaskState::Disabled
        );
        assert_eq!(
            evaluate_task_readiness(true, true, true, Some(3), Some(0), name, sid, name),
            PrivilegedTaskState::NotElevated
        );
        assert_eq!(
            evaluate_task_readiness(true, true, true, Some(1), Some(1), name, sid, name),
            PrivilegedTaskState::PrincipalMismatch
        );
        assert_eq!(
            evaluate_task_readiness(
                true,
                true,
                true,
                Some(3),
                Some(1),
                Some("PC\\other"),
                sid,
                name
            ),
            PrivilegedTaskState::PrincipalMismatch
        );
        // Missing user id is not a mismatch (old definition), matching C#.
        assert_eq!(
            evaluate_task_readiness(true, true, true, Some(3), Some(1), None, sid, name),
            PrivilegedTaskState::Ready
        );
        // Missing optional metadata is treated like C# null values.
        assert_eq!(
            evaluate_task_readiness(true, true, true, None, None, name, sid, name),
            PrivilegedTaskState::Ready
        );
        assert_eq!(
            evaluate_task_readiness(true, true, true, Some(3), Some(1), Some("s-1-5-21-1"), sid, name),
            PrivilegedTaskState::Ready
        );
        assert_eq!(
            evaluate_task_readiness(true, true, true, Some(3), Some(1), Some("pc\\USER"), sid, name),
            PrivilegedTaskState::Ready
        );
    }

    #[test]
    fn principal_matching_accepts_sid_name_and_resolved_account() {
        let sid = Some("S-1-5-21-1");
        let name = Some("PC\\user");
        assert!(is_same_principal("S-1-5-21-1", sid, name));
        assert!(is_same_principal("pc\\user", sid, name));
        assert!(is_same_principal("  PC\\user  ", sid, name));
        assert!(!is_same_principal("PC\\other", sid, name));
        assert!(!is_same_principal("", sid, name));
        assert!(!is_same_principal("PC\\other", None, name));

        let resolver = |account: &str| -> Option<String> {
            if account.eq_ignore_ascii_case("PC\\alias") {
                Some("S-1-5-21-1".to_string())
            } else {
                None
            }
        };
        assert!(is_same_principal_with(
            "PC\\alias",
            sid,
            name,
            Some(&resolver)
        ));
        assert!(!is_same_principal_with(
            "PC\\nope",
            sid,
            name,
            Some(&resolver)
        ));
        assert!(is_same_principal_with("PC\\user", None, name, None));
    }

    #[test]
    fn readiness_accepts_bare_username_via_resolver() {
        let resolve = |account: &str| -> Option<String> {
            if account.eq_ignore_ascii_case("nanji") {
                Some("S-1-5-21-1".to_string())
            } else {
                None
            }
        };
        let sid = Some("S-1-5-21-1");
        let name = Some("PC\\nanji");
        assert_eq!(
            evaluate_task_readiness_with(
                true,
                true,
                true,
                Some(3),
                Some(1),
                Some("nanji"),
                sid,
                name,
                Some(&resolve)
            ),
            PrivilegedTaskState::Ready
        );
        assert_eq!(
            evaluate_task_readiness_with(
                true,
                true,
                true,
                Some(3),
                Some(1),
                Some("someoneelse"),
                sid,
                name,
                Some(&resolve)
            ),
            PrivilegedTaskState::PrincipalMismatch
        );
    }

    #[test]
    fn elevation_argument_resolution_matches_csharp() {
        assert_eq!(
            resolve_elevation_argument("--apply-keyboard-backlight"),
            "--set-keyboard-backlight"
        );
        assert_eq!(
            resolve_elevation_argument("--apply-battery-mode"),
            "--set-battery-mode"
        );
        assert_eq!(
            resolve_elevation_argument("--apply-power-unlock"),
            "--apply-power-unlock-elevated"
        );
        assert_eq!(resolve_elevation_argument("--read-sensors"), "--read-sensors");
        assert_eq!(
            resolve_elevation_argument("--grant-brightness-access"),
            "--grant-brightness-access"
        );
    }

    #[test]
    fn conflict_argument_comes_from_occupant_or_fallback() {
        assert_eq!(
            resolve_conflict_argument(Some("id\u{1f}--read-sensors\u{1f}req"), None),
            "--read-sensors"
        );
        assert_eq!(
            resolve_conflict_argument(Some("id\u{1f}--apply-noise-mode\u{1f}Quiet"), None),
            "--apply-noise-mode"
        );
        assert_eq!(
            resolve_conflict_argument(Some("malformed"), Some("--apply-fn-lock")),
            "--apply-fn-lock"
        );
        assert_eq!(resolve_conflict_argument(None, None), "unknown");
    }

    #[test]
    fn busy_outcome_message_depends_on_sensor_occupant() {
        match busy_outcome(Some("id\u{1f}--read-sensors\u{1f}req"), None) {
            CommandOutcome::Busy {
                occupant, message, ..
            } => {
                assert_eq!(occupant.as_deref(), Some("--read-sensors"));
                assert_eq!(message, MESSAGE_BUSY_SENSORS);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        match busy_outcome(None, Some("--apply-fn-lock")) {
            CommandOutcome::Busy {
                occupant, message, ..
            } => {
                assert_eq!(occupant.as_deref(), Some("--apply-fn-lock"));
                assert_eq!(message, MESSAGE_BUSY_OTHER);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn handler_result_constructors_map_to_csharp_exit_codes() {
        assert_eq!(CommandHandlerResult::applied().exit_code, 0);
        assert_eq!(CommandHandlerResult::unparsed().exit_code, 2);
        assert_eq!(CommandHandlerResult::failed("boom").exit_code, 1);
        assert_eq!(
            CommandHandlerResult::failed("boom").message.as_deref(),
            Some("boom")
        );
    }
}

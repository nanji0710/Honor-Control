//! Call noise reduction (`CallEndNoiseReduction`, downlink playback noise
//! reduction on the call/headphone path), ported from
//! `Hardware/CallNoiseReductionController.cs`.
//!
//! Backends are probed in the same strict order as
//! `AdjustSmartAudioScenes.dll`:
//! 1. Realtek `RtkAudioUniversalService` COM server (`0x10000225/226/227`)
//! 2. Senary Elevoc local RPC (`ElevocRpcEndpoint`, `downlink` / `app_downlink`),
//!    gated on `APOAlgoType == 1`
//!
//! Probing is completely independent of [`crate::microphone`] and
//! [`crate::speakers`] so mixed-vendor laptops still match cleanly. Successful
//! writes mirror `CallNoiseStatus` into
//! `HKCU\SOFTWARE\HONOR\PCManager\SmartAudio` only when that key already
//! exists.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::Serialize;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::core_audio::{
    DeviceEnumerator, DATA_FLOW_RENDER, DEVICE_STATE_ACTIVE, ROLE_MULTIMEDIA,
};
use crate::local_rpc::{RPC_ACCESS_DENIED, RPC_SUCCESS};
use crate::microphone;
use crate::registry::RegKey;
use crate::senary;

pub const PC_MANAGER_SMART_AUDIO_KEY_PATH: &str = r"SOFTWARE\HONOR\PCManager\SmartAudio";
pub const PC_MANAGER_CALL_NOISE_STATUS_VALUE: &str = "CallNoiseStatus";
pub const FALSE_PROBE_COOLDOWN_MILLISECONDS: i64 = 5_000;
pub const PROBE_STUCK_THRESHOLD_MILLISECONDS: i64 = 15_000;
pub const MAX_STUCK_BACKGROUND_PROBES: u32 = 2;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "PascalCase")]
#[repr(u8)]
pub enum CallNoiseReductionBackendKind {
    None = 0,
    RealtekCom = 1,
    SenaryElevocRpc = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallNoiseReductionWriteStatus {
    Applied,
    Unsupported,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownlinkSupportQuery {
    ContainsDownlink,
    ExplicitlyAbsent,
    MissingOrEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallNoiseProbeScheduleStatus {
    AlreadyResolved,
    Started,
    InFlight,
    Cooldown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenaryEndpointSupportStatus {
    Supported,
    Unsupported,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallNoiseReductionSelfTestProbe {
    pub backend: CallNoiseReductionBackendKind,
    pub enabled: Option<bool>,
    pub detail: String,
}

#[derive(Serialize)]
struct CheckDeviceSupportRequest<'a> {
    request: &'static str,
    endpoint: &'a str,
}

#[derive(Serialize)]
struct GetGlobalFunctionsRequest {
    request: &'static str,
}

#[derive(Serialize)]
struct GetDeviceTypeRequest<'a> {
    request: &'static str,
    endpoint: &'a str,
}

#[derive(Serialize)]
struct GetDownlinkModeRequest<'a> {
    request: &'static str,
    link: &'static str,
    endpoint: &'a str,
}

#[derive(Serialize)]
struct SetDownlinkModeRequest<'a> {
    request: &'static str,
    link: &'static str,
    mode: &'static str,
    #[serde(rename = "CALLER")]
    caller: &'static str,
    endpoint: &'a str,
}

pub fn build_check_device_support_request(endpoint_id: &str) -> String {
    serde_json::to_string(&CheckDeviceSupportRequest {
        request: "CheckDeviceSupport",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

pub fn build_get_global_functions_request() -> String {
    serde_json::to_string(&GetGlobalFunctionsRequest {
        request: "GetFunctions",
    })
    .unwrap_or_default()
}

pub fn build_get_device_type_request(endpoint_id: &str) -> String {
    serde_json::to_string(&GetDeviceTypeRequest {
        request: "GetDeviceType",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

pub fn build_get_downlink_mode_request(endpoint_id: &str) -> String {
    serde_json::to_string(&GetDownlinkModeRequest {
        request: "GetMode",
        link: "app_downlink",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

pub fn build_set_downlink_mode_request(endpoint_id: &str, enabled: bool) -> String {
    serde_json::to_string(&SetDownlinkModeRequest {
        request: "SetMode",
        link: "downlink",
        mode: if enabled { "enable" } else { "disable" },
        caller: "SDK",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

fn parse_object(text: Option<&str>) -> Option<serde_json::Value> {
    let text = text?;
    if text.trim().is_empty() {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    if value.is_object() {
        Some(value)
    } else {
        None
    }
}

fn content_object(value: &serde_json::Value) -> Option<&serde_json::Map<String, serde_json::Value>> {
    value.as_object()?.get("Content")?.as_object()
}

pub fn try_parse_device_supported(json: Option<&str>) -> Option<bool> {
    let value = parse_object(json)?;
    let content = content_object(&value)?;
    content.get("is_supported")?.as_bool()
}

pub fn try_parse_supports_downlink(json: Option<&str>) -> Option<DownlinkSupportQuery> {
    let value = parse_object(json)?;
    let Some(content) = content_object(&value) else {
        return Some(DownlinkSupportQuery::MissingOrEmpty);
    };
    let Some(functions) = content.get("supported_functions").and_then(|v| v.as_array()) else {
        return Some(DownlinkSupportQuery::MissingOrEmpty);
    };
    let mut count = 0usize;
    for item in functions {
        count += 1;
        if item
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("downlink"))
        {
            return Some(DownlinkSupportQuery::ContainsDownlink);
        }
    }
    Some(if count == 0 {
        DownlinkSupportQuery::MissingOrEmpty
    } else {
        DownlinkSupportQuery::ExplicitlyAbsent
    })
}

pub fn parse_supports_downlink(json: Option<&str>) -> DownlinkSupportQuery {
    try_parse_supports_downlink(json).unwrap_or(DownlinkSupportQuery::MissingOrEmpty)
}

pub fn try_parse_connection_type_payload(json: Option<&str>) -> Option<Option<String>> {
    let value = parse_object(json)?;
    let content = content_object(&value)?;
    match content.get("connection_type") {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        Some(_) => None,
    }
}

pub fn try_parse_connection_type(json: Option<&str>) -> Option<String> {
    try_parse_connection_type_payload(json).flatten()
}

/// Matches `SenaryInterface.dll::QuerySupportedByEndpoint`: only falls back to
/// global `GetFunctions` when `GetFunctionsByEndpoint` was missing/empty and
/// the endpoint type is empty, `"unknown"`, or `"3.5mm"`.
pub fn should_fallback_to_global_functions(
    endpoint_result: DownlinkSupportQuery,
    connection_type: Option<&str>,
) -> bool {
    if endpoint_result != DownlinkSupportQuery::MissingOrEmpty {
        return false;
    }
    match connection_type {
        None => true,
        Some(text) => {
            text.trim().is_empty()
                || text.eq_ignore_ascii_case("unknown")
                || text.eq_ignore_ascii_case("3.5mm")
        }
    }
}

pub fn classify_check_device_support(
    call_succeeded: bool,
    support_json: Option<&str>,
    call_status: u32,
) -> (SenaryEndpointSupportStatus, u32) {
    if !call_succeeded {
        return (SenaryEndpointSupportStatus::Failed, call_status);
    }
    match try_parse_device_supported(support_json) {
        None => (SenaryEndpointSupportStatus::Failed, RPC_SUCCESS),
        Some(true) => (SenaryEndpointSupportStatus::Supported, RPC_SUCCESS),
        Some(false) => (SenaryEndpointSupportStatus::Unsupported, RPC_SUCCESS),
    }
}

pub fn classify_senary_downlink_support<C, G>(
    endpoint_call_succeeded: bool,
    endpoint_functions_json: Option<&str>,
    read_connection_type: C,
    read_global_functions: G,
) -> (SenaryEndpointSupportStatus, DownlinkSupportQuery, u32)
where
    C: FnOnce() -> (bool, Option<String>, u32),
    G: FnOnce() -> (bool, DownlinkSupportQuery, u32),
{
    let endpoint_result = if endpoint_call_succeeded {
        parse_supports_downlink(endpoint_functions_json)
    } else {
        DownlinkSupportQuery::MissingOrEmpty
    };

    if endpoint_result == DownlinkSupportQuery::ContainsDownlink {
        return (SenaryEndpointSupportStatus::Supported, endpoint_result, RPC_SUCCESS);
    }
    if endpoint_result == DownlinkSupportQuery::ExplicitlyAbsent {
        return (
            SenaryEndpointSupportStatus::Unsupported,
            endpoint_result,
            RPC_SUCCESS,
        );
    }

    let (type_ok, connection_type, type_status) = read_connection_type();
    if !type_ok {
        return (SenaryEndpointSupportStatus::Failed, endpoint_result, type_status);
    }
    if !should_fallback_to_global_functions(endpoint_result, connection_type.as_deref()) {
        return (
            SenaryEndpointSupportStatus::Unsupported,
            endpoint_result,
            RPC_SUCCESS,
        );
    }

    let (global_ok, global_query, global_status) = read_global_functions();
    if !global_ok {
        return (SenaryEndpointSupportStatus::Failed, endpoint_result, global_status);
    }
    let status = if global_query == DownlinkSupportQuery::ContainsDownlink {
        SenaryEndpointSupportStatus::Supported
    } else {
        SenaryEndpointSupportStatus::Unsupported
    };
    (status, endpoint_result, RPC_SUCCESS)
}

pub fn resolve_senary_downlink_support<C, G>(
    endpoint_call_succeeded: bool,
    endpoint_functions_json: Option<&str>,
    read_connection_type: C,
    read_global_functions: G,
) -> (bool, DownlinkSupportQuery)
where
    C: FnOnce() -> Option<String>,
    G: FnOnce() -> DownlinkSupportQuery,
{
    let (status, endpoint_result, _) = classify_senary_downlink_support(
        endpoint_call_succeeded,
        endpoint_functions_json,
        || (true, read_connection_type(), RPC_SUCCESS),
        || (true, read_global_functions(), RPC_SUCCESS),
    );
    (status == SenaryEndpointSupportStatus::Supported, endpoint_result)
}

pub fn evaluate_realtek_write_outcome(
    default_failed: bool,
    applied_count: usize,
    failed_count: usize,
) -> CallNoiseReductionWriteStatus {
    if default_failed {
        return CallNoiseReductionWriteStatus::Failed;
    }
    if applied_count > 0 {
        return CallNoiseReductionWriteStatus::Applied;
    }
    if failed_count > 0 {
        CallNoiseReductionWriteStatus::Failed
    } else {
        CallNoiseReductionWriteStatus::Unsupported
    }
}

pub fn evaluate_senary_write_outcome(
    applied_count: usize,
    failed_count: usize,
) -> CallNoiseReductionWriteStatus {
    if applied_count > 0 {
        CallNoiseReductionWriteStatus::Applied
    } else if failed_count > 0 {
        CallNoiseReductionWriteStatus::Failed
    } else {
        CallNoiseReductionWriteStatus::Unsupported
    }
}

pub fn try_parse_downlink_enabled(json: Option<&str>) -> Option<bool> {
    let value = parse_object(json)?;
    let content = content_object(&value)?;
    let mode = content.get("mode")?.as_str()?;
    if mode.eq_ignore_ascii_case("enable") {
        return Some(true);
    }
    if mode.trim().is_empty()
        || mode.eq_ignore_ascii_case("disable")
        || mode.eq_ignore_ascii_case("off")
        || mode.eq_ignore_ascii_case("default")
        || mode.eq_ignore_ascii_case("none")
        || mode.eq_ignore_ascii_case("close")
    {
        return Some(false);
    }
    None
}

pub fn should_allow_background_probe_retry(
    started_tick: i64,
    now_tick: i64,
    stuck_count: u32,
) -> bool {
    started_tick > 0
        && now_tick - started_tick >= PROBE_STUCK_THRESHOLD_MILLISECONDS
        && stuck_count < MAX_STUCK_BACKGROUND_PROBES
}

pub fn should_accept_probe_result(
    probe_id: u32,
    active_probe_id: u32,
    current_cached: CallNoiseReductionBackendKind,
) -> bool {
    current_cached == CallNoiseReductionBackendKind::None
        && (probe_id == 0 || probe_id == active_probe_id)
}

pub fn reconcile_self_test_backend(
    cached: CallNoiseReductionBackendKind,
    fresh: CallNoiseReductionBackendKind,
) -> (CallNoiseReductionBackendKind, bool) {
    if fresh != CallNoiseReductionBackendKind::None {
        if cached != CallNoiseReductionBackendKind::None && fresh > cached {
            return (cached, false);
        }
        return (fresh, fresh != cached);
    }
    (cached, false)
}

pub fn should_mirror_pc_manager_call_noise_status(
    sub_key_exists: bool,
    status: CallNoiseReductionWriteStatus,
) -> bool {
    sub_key_exists && status == CallNoiseReductionWriteStatus::Applied
}

pub fn backend_display_name(backend: CallNoiseReductionBackendKind) -> &'static str {
    match backend {
        CallNoiseReductionBackendKind::RealtekCom => "Realtek COM",
        CallNoiseReductionBackendKind::SenaryElevocRpc => "Senary Elevoc RPC",
        CallNoiseReductionBackendKind::None => "none",
    }
}

// ---------------------------------------------------------------------------
// State cache and probe state
// ---------------------------------------------------------------------------

fn encode_cached(value: Option<bool>) -> i32 {
    match value {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    }
}

fn decode_cached(raw: i32) -> Option<bool> {
    match raw {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

struct StateCache {
    cached_raw: i32,
    generation: u64,
}

impl StateCache {
    fn new() -> Self {
        Self {
            cached_raw: -1,
            generation: 0,
        }
    }
}

fn state_cache_lock() -> MutexGuard<'static, StateCache> {
    static CACHE: OnceLock<Mutex<StateCache>> = OnceLock::new();
    CACHE
        .get_or_init(|| Mutex::new(StateCache::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn state_cache_capture_generation() -> u64 {
    state_cache_lock().generation
}

fn state_cache_begin_write() -> u64 {
    let mut cache = state_cache_lock();
    cache.generation = cache.generation.wrapping_add(1);
    cache.generation
}

fn state_cache_try_commit_read(captured_generation: u64, value: Option<bool>) -> bool {
    let mut cache = state_cache_lock();
    if captured_generation != cache.generation {
        return false;
    }
    cache.cached_raw = encode_cached(value);
    true
}

fn state_cache_commit_write(value: Option<bool>) {
    let mut cache = state_cache_lock();
    cache.generation = cache.generation.wrapping_add(1);
    cache.cached_raw = encode_cached(value);
}

pub fn cached_enabled() -> Option<bool> {
    decode_cached(state_cache_lock().cached_raw)
}

struct ProbeState {
    cached_backend: CallNoiseReductionBackendKind,
    last_false_probe_tick: i64,
    probe_in_flight: bool,
    probe_started_tick: i64,
    active_probe_id: u32,
    in_flight_probe_id: u32,
    stuck_probe_count: u32,
}

impl ProbeState {
    fn new() -> Self {
        Self {
            cached_backend: CallNoiseReductionBackendKind::None,
            last_false_probe_tick: 0,
            probe_in_flight: false,
            probe_started_tick: 0,
            active_probe_id: 0,
            in_flight_probe_id: 0,
            stuck_probe_count: 0,
        }
    }
}

fn probe_lock() -> MutexGuard<'static, ProbeState> {
    static STATE: OnceLock<Mutex<ProbeState>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(ProbeState::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

static READ_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct ReadGuard;

impl Drop for ReadGuard {
    fn drop(&mut self) {
        READ_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

fn tick_count() -> i64 {
    unsafe { GetTickCount64() as i64 }
}

pub fn cached_backend() -> CallNoiseReductionBackendKind {
    probe_lock().cached_backend
}

pub fn is_background_probe_in_flight() -> bool {
    probe_lock().probe_in_flight
}

pub fn remaining_probe_cooldown_milliseconds() -> i64 {
    let last_false = probe_lock().last_false_probe_tick;
    if last_false == 0 {
        return 0;
    }
    let remaining = FALSE_PROBE_COOLDOWN_MILLISECONDS - (tick_count() - last_false);
    if remaining > 0 {
        remaining + 200
    } else {
        0
    }
}

pub fn is_available_cached() -> bool {
    if cached_backend() != CallNoiseReductionBackendKind::None {
        return true;
    }
    let _ = try_start_background_probe();
    false
}

pub fn start_background_probe_if_needed() -> CallNoiseProbeScheduleStatus {
    try_start_background_probe().0
}

pub fn try_start_background_probe() -> (CallNoiseProbeScheduleStatus, i64) {
    if cached_backend() != CallNoiseReductionBackendKind::None {
        return (CallNoiseProbeScheduleStatus::AlreadyResolved, 0);
    }

    let now = tick_count();
    let last_false = probe_lock().last_false_probe_tick;
    if last_false != 0 && now - last_false < FALSE_PROBE_COOLDOWN_MILLISECONDS {
        return (
            CallNoiseProbeScheduleStatus::Cooldown,
            FALSE_PROBE_COOLDOWN_MILLISECONDS - (now - last_false) + 200,
        );
    }

    let probe_id;
    {
        let mut state = probe_lock();
        if state.cached_backend != CallNoiseReductionBackendKind::None {
            return (CallNoiseProbeScheduleStatus::AlreadyResolved, 0);
        }
        if state.probe_in_flight {
            if !should_allow_background_probe_retry(
                state.probe_started_tick,
                now,
                state.stuck_probe_count,
            ) {
                return (CallNoiseProbeScheduleStatus::InFlight, 0);
            }
            state.stuck_probe_count = state.stuck_probe_count.wrapping_add(1);
        }
        state.probe_in_flight = true;
        state.probe_started_tick = now;
        state.active_probe_id = state.active_probe_id.wrapping_add(1);
        probe_id = state.active_probe_id;
        state.in_flight_probe_id = probe_id;
    }

    let _ = std::thread::spawn(move || {
        let resolved = resolve_backend(Some(probe_id)) != CallNoiseReductionBackendKind::None;
        let mut is_latest = false;
        {
            let mut state = probe_lock();
            if probe_id == state.in_flight_probe_id {
                state.probe_in_flight = false;
                state.probe_started_tick = 0;
                state.stuck_probe_count = 0;
                is_latest = true;
            }
        }
        if is_latest
            && !resolved
            && cached_backend() == CallNoiseReductionBackendKind::None
        {
            // BackgroundProbeFailed has no UI subscriber in the library; the
            // next IsAvailableCached call re-enters after the cooldown.
        }
    });

    (CallNoiseProbeScheduleStatus::Started, 0)
}

pub fn probe_for_self_test() -> CallNoiseReductionSelfTestProbe {
    {
        let mut state = probe_lock();
        state.active_probe_id = state.active_probe_id.wrapping_add(1);
    }

    let probe_state_generation = state_cache_capture_generation();
    let (realtek_supported, realtek_enabled, realtek_summary) = probe_realtek_diagnostics();
    let (elevoc_supported, elevoc_enabled, elevoc_summary) = probe_senary_diagnostics();
    let fresh = if realtek_supported {
        CallNoiseReductionBackendKind::RealtekCom
    } else if elevoc_supported {
        CallNoiseReductionBackendKind::SenaryElevocRpc
    } else {
        CallNoiseReductionBackendKind::None
    };
    let fresh_enabled = if realtek_supported {
        realtek_enabled
    } else if elevoc_supported {
        elevoc_enabled
    } else {
        None
    };
    let mut detail = format!("realtek=({realtek_summary}); elevoc=({elevoc_summary})");

    let effective;
    {
        let mut state = probe_lock();
        let cached = state.cached_backend;
        let (reconciled, replace) = reconcile_self_test_backend(cached, fresh);
        effective = reconciled;
        if replace {
            state.cached_backend = fresh;
            state.last_false_probe_tick = 0;
        } else if fresh == CallNoiseReductionBackendKind::None {
            state.last_false_probe_tick = tick_count();
            if cached != CallNoiseReductionBackendKind::None {
                detail = format!(
                    "cached={} (re-probe failed); {detail}",
                    backend_display_name(cached)
                );
            }
        }
    }

    let reported_enabled = if effective == fresh && fresh_enabled.is_some() {
        if state_cache_try_commit_read(probe_state_generation, fresh_enabled) {
            fresh_enabled
        } else {
            cached_enabled()
        }
    } else {
        cached_enabled()
    };

    CallNoiseReductionSelfTestProbe {
        backend: effective,
        enabled: reported_enabled,
        detail,
    }
}

fn probe_backends() -> (CallNoiseReductionBackendKind, Option<bool>) {
    let (realtek_supported, realtek_enabled, _) = probe_realtek_diagnostics();
    if realtek_supported {
        return (CallNoiseReductionBackendKind::RealtekCom, realtek_enabled);
    }
    let (elevoc_supported, elevoc_enabled, _) = probe_senary_diagnostics();
    if elevoc_supported {
        return (
            CallNoiseReductionBackendKind::SenaryElevocRpc,
            elevoc_enabled,
        );
    }
    (CallNoiseReductionBackendKind::None, None)
}

fn resolve_backend(probe_id: Option<u32>) -> CallNoiseReductionBackendKind {
    {
        let state = probe_lock();
        if state.cached_backend != CallNoiseReductionBackendKind::None {
            return state.cached_backend;
        }
        if state.last_false_probe_tick != 0
            && tick_count() - state.last_false_probe_tick < FALSE_PROBE_COOLDOWN_MILLISECONDS
        {
            return CallNoiseReductionBackendKind::None;
        }
    }

    let probe_state_generation = state_cache_capture_generation();
    let (detected, detected_enabled) = probe_backends();
    let now = tick_count();
    let mut state = probe_lock();
    let cached = state.cached_backend;
    let active_probe_id = state.active_probe_id;
    if cached != CallNoiseReductionBackendKind::None {
        cached
    } else if !should_accept_probe_result(probe_id.unwrap_or(0), active_probe_id, cached) {
        cached
    } else if detected != CallNoiseReductionBackendKind::None {
        state.cached_backend = detected;
        if let Some(enabled) = detected_enabled {
            let _ = state_cache_try_commit_read(probe_state_generation, Some(enabled));
        }
        state.last_false_probe_tick = 0;
        detected
    } else {
        state.last_false_probe_tick = now;
        CallNoiseReductionBackendKind::None
    }
}

pub fn active_backend() -> CallNoiseReductionBackendKind {
    resolve_backend(None)
}

pub fn read() -> Option<bool> {
    if READ_IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return cached_enabled();
    }
    let _guard = ReadGuard;

    let state_generation = state_cache_capture_generation();
    let backend = resolve_backend(None);
    let enabled = match backend {
        CallNoiseReductionBackendKind::RealtekCom => read_realtek(),
        CallNoiseReductionBackendKind::SenaryElevocRpc => read_senary(),
        CallNoiseReductionBackendKind::None => None,
    };
    if state_cache_try_commit_read(state_generation, enabled) {
        enabled
    } else {
        cached_enabled()
    }
}

pub fn write_direct(enabled: bool) -> CallNoiseReductionWriteStatus {
    let backend = resolve_backend(None);
    let _ = state_cache_begin_write();

    let status = match backend {
        CallNoiseReductionBackendKind::RealtekCom => write_realtek(enabled),
        CallNoiseReductionBackendKind::SenaryElevocRpc => write_senary(enabled),
        CallNoiseReductionBackendKind::None => CallNoiseReductionWriteStatus::Unsupported,
    };

    if status == CallNoiseReductionWriteStatus::Applied {
        state_cache_commit_write(Some(enabled));
        mirror_pc_manager_call_noise_status_if_key_exists(enabled);
    } else if status == CallNoiseReductionWriteStatus::Unsupported {
        state_cache_commit_write(None);
    }
    status
}

pub fn sync_preferred_state(target: bool) -> Option<CallNoiseReductionWriteStatus> {
    let backend = cached_backend();
    if backend == CallNoiseReductionBackendKind::None {
        return None;
    }
    let state_generation = state_cache_begin_write();
    let result = match backend {
        CallNoiseReductionBackendKind::RealtekCom => {
            sync_realtek_preferred(target, state_generation)
        }
        CallNoiseReductionBackendKind::SenaryElevocRpc => {
            sync_senary_preferred(target, state_generation)
        }
        CallNoiseReductionBackendKind::None => None,
    };
    if result == Some(CallNoiseReductionWriteStatus::Applied) {
        state_cache_commit_write(Some(target));
    }
    result
}

fn mirror_pc_manager_call_noise_status_if_key_exists(enabled: bool) {
    let key = RegKey::open_writable(HKEY_CURRENT_USER, PC_MANAGER_SMART_AUDIO_KEY_PATH).ok();
    if !should_mirror_pc_manager_call_noise_status(
        key.is_some(),
        CallNoiseReductionWriteStatus::Applied,
    ) {
        return;
    }
    if let Some(key) = key {
        let _ = key.write_dword(
            PC_MANAGER_CALL_NOISE_STATUS_VALUE,
            if enabled { 1 } else { 0 },
        );
    }
}

// ---------------------------------------------------------------------------
// Realtek diagnostics and operations
// ---------------------------------------------------------------------------

fn probe_realtek_diagnostics() -> (bool, Option<bool>, String) {
    if !microphone::is_realtek_service_registered() {
        return (false, None, "clsid absent".to_string());
    }
    let (endpoints, _) = active_render_endpoints();
    if endpoints.is_empty() {
        return (false, None, "no active render endpoint".to_string());
    }
    let Some(client) = microphone::open_realtek_service() else {
        return (false, None, "service unavailable or access denied".to_string());
    };
    let mut any_support_flag = false;
    for endpoint_id in &endpoints {
        if !client.supports_call_noise_reduction(endpoint_id) {
            continue;
        }
        any_support_flag = true;
        if let Some(enabled) = client.try_get_call_noise_reduction(endpoint_id) {
            return (true, Some(enabled), format!("ok, enabled={enabled}"));
        }
    }
    if any_support_flag {
        (
            false,
            None,
            "0x10000225 ok but 0x10000226 failed".to_string(),
        )
    } else {
        (false, None, "no supported render endpoint".to_string())
    }
}

fn read_realtek() -> Option<bool> {
    let client = microphone::open_realtek_service()?;
    let (endpoints, _) = active_render_endpoints();
    for endpoint_id in &endpoints {
        if !client.supports_call_noise_reduction(endpoint_id) {
            continue;
        }
        if let Some(enabled) = client.try_get_call_noise_reduction(endpoint_id) {
            return Some(enabled);
        }
    }
    None
}

fn write_realtek(enabled: bool) -> CallNoiseReductionWriteStatus {
    let Some(client) = microphone::open_realtek_service() else {
        return CallNoiseReductionWriteStatus::Failed;
    };
    let (endpoints, default_endpoint_id) = active_render_endpoints();
    let mut applied_count = 0usize;
    let mut failed_count = 0usize;
    let mut default_failed = false;
    for endpoint_id in &endpoints {
        if !client.supports_call_noise_reduction(endpoint_id) {
            continue;
        }
        let is_default = default_endpoint_id
            .as_deref()
            .is_some_and(|default| default.eq_ignore_ascii_case(endpoint_id));
        if !client.try_set_call_noise_reduction(endpoint_id, enabled) {
            failed_count += 1;
            if is_default {
                default_failed = true;
                break;
            }
            continue;
        }
        let readback = client.try_get_call_noise_reduction(endpoint_id);
        if readback != Some(enabled) {
            failed_count += 1;
            if is_default {
                default_failed = true;
                break;
            }
            continue;
        }
        applied_count += 1;
    }
    evaluate_realtek_write_outcome(default_failed, applied_count, failed_count)
}

fn sync_realtek_preferred(
    target: bool,
    state_generation: u64,
) -> Option<CallNoiseReductionWriteStatus> {
    let client = microphone::open_realtek_service()?;
    let (endpoints, default_endpoint_id) = active_render_endpoints();
    let mut applied_count = 0usize;
    let mut failed_count = 0usize;
    let mut default_failed = false;
    let mut already_matched = 0usize;
    for endpoint_id in &endpoints {
        if !client.supports_call_noise_reduction(endpoint_id) {
            continue;
        }
        if client.try_get_call_noise_reduction(endpoint_id) == Some(target) {
            already_matched += 1;
            continue;
        }
        let is_default = default_endpoint_id
            .as_deref()
            .is_some_and(|default| default.eq_ignore_ascii_case(endpoint_id));
        let write_ok = client.try_set_call_noise_reduction(endpoint_id, target)
            && client.try_get_call_noise_reduction(endpoint_id) == Some(target);
        if !write_ok {
            failed_count += 1;
            if is_default {
                default_failed = true;
                break;
            }
            continue;
        }
        applied_count += 1;
    }
    if applied_count == 0 && failed_count == 0 {
        if already_matched > 0 {
            let _ = state_cache_try_commit_read(state_generation, Some(target));
        }
        return None;
    }
    Some(evaluate_realtek_write_outcome(
        default_failed,
        applied_count,
        failed_count,
    ))
}

// ---------------------------------------------------------------------------
// Senary Elevoc downlink operations
// ---------------------------------------------------------------------------

fn supports_senary_downlink(
    binding: &crate::local_rpc::RpcBinding,
    endpoint_id: &str,
    global_query_result: &mut Option<DownlinkSupportQuery>,
) -> (SenaryEndpointSupportStatus, u32) {
    let (check_ok, support_json, check_status) =
        match senary::try_call_json(binding, &build_check_device_support_request(endpoint_id)) {
            Ok(json) => (true, Some(json), RPC_SUCCESS),
            Err(error) => (false, None, error.status()),
        };
    let (check_result, rpc_status) =
        classify_check_device_support(check_ok, support_json.as_deref(), check_status);
    if check_result != SenaryEndpointSupportStatus::Supported {
        return (check_result, rpc_status);
    }

    let endpoint_call = senary::try_call_json(
        binding,
        &senary::build_get_functions_request(endpoint_id),
    );
    let endpoint_call_ok = endpoint_call.is_ok();
    let endpoint_functions = endpoint_call.as_deref().ok();
    let endpoint_result = if endpoint_call_ok {
        parse_supports_downlink(endpoint_functions)
    } else {
        DownlinkSupportQuery::MissingOrEmpty
    };

    if endpoint_result == DownlinkSupportQuery::ContainsDownlink {
        return (SenaryEndpointSupportStatus::Supported, RPC_SUCCESS);
    }
    if endpoint_result == DownlinkSupportQuery::ExplicitlyAbsent {
        return (SenaryEndpointSupportStatus::Unsupported, RPC_SUCCESS);
    }

    let (type_ok, connection_type, type_status) =
        match senary::try_call_json(binding, &build_get_device_type_request(endpoint_id)) {
            Ok(json) => match try_parse_connection_type_payload(Some(&json)) {
                Some(connection_type) => (true, connection_type, RPC_SUCCESS),
                None => (false, None, RPC_SUCCESS),
            },
            Err(error) => (false, None, error.status()),
        };
    if !type_ok {
        return (SenaryEndpointSupportStatus::Failed, type_status);
    }
    if !should_fallback_to_global_functions(endpoint_result, connection_type.as_deref()) {
        return (SenaryEndpointSupportStatus::Unsupported, RPC_SUCCESS);
    }

    let (global_ok, global_query, global_status) =
        if let Some(existing) = *global_query_result {
            (true, existing, RPC_SUCCESS)
        } else {
            match senary::try_call_json(binding, &build_get_global_functions_request()) {
                Ok(json) => match try_parse_supports_downlink(Some(&json)) {
                    Some(parsed) => {
                        *global_query_result = Some(parsed);
                        (true, parsed, RPC_SUCCESS)
                    }
                    None => (
                        false,
                        DownlinkSupportQuery::MissingOrEmpty,
                        RPC_SUCCESS,
                    ),
                },
                Err(error) => (
                    false,
                    DownlinkSupportQuery::MissingOrEmpty,
                    error.status(),
                ),
            }
        };
    if !global_ok {
        return (SenaryEndpointSupportStatus::Failed, global_status);
    }
    if global_query == DownlinkSupportQuery::ContainsDownlink {
        (
            SenaryEndpointSupportStatus::Supported,
            RPC_SUCCESS,
        )
    } else {
        (
            SenaryEndpointSupportStatus::Unsupported,
            RPC_SUCCESS,
        )
    }
}

fn try_read_senary_downlink(
    binding: &crate::local_rpc::RpcBinding,
    endpoint_id: &str,
) -> (bool, bool, u32) {
    match senary::try_call_json(binding, &build_get_downlink_mode_request(endpoint_id)) {
        Ok(json) => match try_parse_downlink_enabled(Some(&json)) {
            Some(enabled) => (true, enabled, RPC_SUCCESS),
            None => (false, false, RPC_SUCCESS),
        },
        Err(error) => (false, false, error.status()),
    }
}

fn probe_senary_diagnostics() -> (bool, Option<bool>, String) {
    let algo_type = senary::read_apo_algo_type();
    if algo_type != Some(1) {
        let described = algo_type
            .map(|value| value.to_string())
            .unwrap_or_else(|| "absent".to_string());
        return (false, None, format!("APOAlgoType={described}"));
    }
    let binding = match senary::try_open_binding() {
        Ok(binding) => binding,
        Err(bind_status) => {
            return (
                false,
                None,
                format!("APOAlgoType=1, bind failed (status {bind_status})"),
            );
        }
    };
    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return (
            false,
            None,
            format!("APOAlgoType=1, server offline (status {listen_status})"),
        );
    }
    let (endpoints, _) = active_render_endpoints();
    if endpoints.is_empty() {
        return (
            false,
            None,
            "APOAlgoType=1, no active render endpoint".to_string(),
        );
    }

    let mut global_query_result = None;
    let mut saw_downlink_support = false;
    let mut saw_support_failure = false;
    let mut last_rpc_error = RPC_SUCCESS;
    for endpoint_id in &endpoints {
        let (support, rpc_status) =
            supports_senary_downlink(&binding, endpoint_id, &mut global_query_result);
        if support != SenaryEndpointSupportStatus::Supported {
            if support == SenaryEndpointSupportStatus::Failed {
                saw_support_failure = true;
            }
            if rpc_status != RPC_SUCCESS {
                last_rpc_error = rpc_status;
            }
            continue;
        }
        saw_downlink_support = true;
        let (ok, enabled, get_status) = try_read_senary_downlink(&binding, endpoint_id);
        if ok {
            return (
                true,
                Some(enabled),
                format!("APOAlgoType=1, downlink ready (enabled={enabled})"),
            );
        }
        if get_status != RPC_SUCCESS {
            last_rpc_error = get_status;
        }
    }

    if saw_downlink_support {
        return (
            false,
            None,
            if last_rpc_error != RPC_SUCCESS {
                format!("APOAlgoType=1, downlink read failed (status {last_rpc_error})")
            } else {
                "APOAlgoType=1, downlink mode unreadable".to_string()
            },
        );
    }
    if saw_support_failure {
        return (
            false,
            None,
            if last_rpc_error != RPC_SUCCESS {
                format!("APOAlgoType=1, RPC status {last_rpc_error}")
            } else {
                "APOAlgoType=1, invalid support response".to_string()
            },
        );
    }
    (false, None, "APOAlgoType=1, no downlink endpoint".to_string())
}

fn read_senary() -> Option<bool> {
    if senary::read_apo_algo_type() != Some(1) {
        return None;
    }
    let binding = senary::try_open_binding().ok()?;
    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return None;
    }
    let mut global_query_result = None;
    let (endpoints, _) = active_render_endpoints();
    for endpoint_id in &endpoints {
        if supports_senary_downlink(&binding, endpoint_id, &mut global_query_result).0
            != SenaryEndpointSupportStatus::Supported
        {
            continue;
        }
        let (ok, enabled, _) = try_read_senary_downlink(&binding, endpoint_id);
        if ok {
            return Some(enabled);
        }
    }
    None
}

fn write_senary(enabled: bool) -> CallNoiseReductionWriteStatus {
    if senary::read_apo_algo_type() != Some(1) {
        return CallNoiseReductionWriteStatus::Unsupported;
    }
    let binding = match senary::try_open_binding() {
        Ok(binding) => binding,
        Err(_) => return CallNoiseReductionWriteStatus::Failed,
    };
    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return CallNoiseReductionWriteStatus::Failed;
    }

    let mut applied_count = 0usize;
    let mut failed_count = 0usize;
    let mut global_query_result = None;
    let (endpoints, _) = active_render_endpoints();
    for endpoint_id in &endpoints {
        let (support, _) =
            supports_senary_downlink(&binding, endpoint_id, &mut global_query_result);
        if support == SenaryEndpointSupportStatus::Unsupported {
            continue;
        }
        if support == SenaryEndpointSupportStatus::Failed {
            failed_count += 1;
            continue;
        }
        let request = build_set_downlink_mode_request(endpoint_id, enabled);
        if senary::try_call_json(&binding, &request).is_err() {
            failed_count += 1;
            continue;
        }
        let (ok, readback, _) = try_read_senary_downlink(&binding, endpoint_id);
        if !ok || readback != enabled {
            failed_count += 1;
            continue;
        }
        applied_count += 1;
    }
    evaluate_senary_write_outcome(applied_count, failed_count)
}

fn sync_senary_preferred(
    target: bool,
    state_generation: u64,
) -> Option<CallNoiseReductionWriteStatus> {
    if senary::read_apo_algo_type() != Some(1) {
        return None;
    }
    let binding = senary::try_open_binding().ok()?;
    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return None;
    }

    let mut applied_count = 0usize;
    let mut failed_count = 0usize;
    let mut already_matched = 0usize;
    let mut global_query_result = None;
    let (endpoints, _) = active_render_endpoints();
    for endpoint_id in &endpoints {
        let (support, _) =
            supports_senary_downlink(&binding, endpoint_id, &mut global_query_result);
        if support == SenaryEndpointSupportStatus::Unsupported {
            continue;
        }
        if support == SenaryEndpointSupportStatus::Failed {
            failed_count += 1;
            continue;
        }
        let (current_ok, current, _) = try_read_senary_downlink(&binding, endpoint_id);
        if current_ok && current == target {
            already_matched += 1;
            continue;
        }
        let request = build_set_downlink_mode_request(endpoint_id, target);
        let set_ok = senary::try_call_json(&binding, &request).is_ok();
        let (read_ok, readback, _) = try_read_senary_downlink(&binding, endpoint_id);
        if !set_ok || !read_ok || readback != target {
            failed_count += 1;
            continue;
        }
        applied_count += 1;
    }

    if applied_count == 0 && failed_count == 0 {
        if already_matched > 0 {
            let _ = state_cache_try_commit_read(state_generation, Some(target));
        }
        return None;
    }
    Some(evaluate_senary_write_outcome(applied_count, failed_count))
}

/// Active render endpoints with the default multimedia endpoint first, deduped
/// case-insensitively while preserving enumeration order.
fn active_render_endpoints() -> (Vec<String>, Option<String>) {
    let mut ids = Vec::new();
    let mut default_endpoint_id = None;
    let mut seen = HashSet::new();
    let Ok(enumerator) = DeviceEnumerator::create() else {
        return (ids, default_endpoint_id);
    };

    if let Ok(device) = enumerator.default_audio_endpoint(DATA_FLOW_RENDER, ROLE_MULTIMEDIA) {
        if let Ok(default_id) = device.id() {
            if !default_id.is_empty() && seen.insert(default_id.to_ascii_lowercase()) {
                default_endpoint_id = Some(default_id.clone());
                ids.push(default_id);
            }
        }
    }

    if let Ok(collection) =
        enumerator.enum_audio_endpoints(DATA_FLOW_RENDER, DEVICE_STATE_ACTIVE)
    {
        for device in collection.devices() {
            if let Ok(id) = device.id() {
                if !id.is_empty() && seen.insert(id.to_ascii_lowercase()) {
                    ids.push(id);
                }
            }
        }
    }

    (ids, default_endpoint_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_builders_match_system_text_json_output() {
        assert_eq!(
            build_check_device_support_request("ep"),
            r#"{"request":"CheckDeviceSupport","endpoint":"ep"}"#
        );
        assert_eq!(
            build_get_global_functions_request(),
            r#"{"request":"GetFunctions"}"#
        );
        assert_eq!(
            build_get_device_type_request("ep"),
            r#"{"request":"GetDeviceType","endpoint":"ep"}"#
        );
        assert_eq!(
            build_get_downlink_mode_request("ep"),
            r#"{"request":"GetMode","link":"app_downlink","endpoint":"ep"}"#
        );
        assert_eq!(
            build_set_downlink_mode_request("ep", true),
            r#"{"request":"SetMode","link":"downlink","mode":"enable","CALLER":"SDK","endpoint":"ep"}"#
        );
        assert_eq!(
            build_set_downlink_mode_request("ep", false),
            r#"{"request":"SetMode","link":"downlink","mode":"disable","CALLER":"SDK","endpoint":"ep"}"#
        );
    }

    #[test]
    fn parses_device_supported_flag_strictly() {
        assert_eq!(
            try_parse_device_supported(Some(r#"{"Content":{"is_supported":true}}"#)),
            Some(true)
        );
        assert_eq!(
            try_parse_device_supported(Some(r#"{"Content":{"is_supported":false}}"#)),
            Some(false)
        );
        assert_eq!(
            try_parse_device_supported(Some(r#"{"Content":{"is_supported":1}}"#)),
            None
        );
        assert_eq!(
            try_parse_device_supported(Some(r#"{"Content":{}}"#)),
            None
        );
        assert_eq!(
            try_parse_device_supported(Some(r#"{"content":{"is_supported":true}}"#)),
            None
        );
        assert_eq!(try_parse_device_supported(Some(r#"[]"#)), None);
        assert_eq!(try_parse_device_supported(Some("not json")), None);
        assert_eq!(try_parse_device_supported(Some("  ")), None);
        assert_eq!(try_parse_device_supported(None), None);
    }

    #[test]
    fn parses_downlink_function_support_variants() {
        assert_eq!(
            try_parse_supports_downlink(Some(
                r#"{"Content":{"supported_functions":["downlink","uplink"]}}"#
            )),
            Some(DownlinkSupportQuery::ContainsDownlink)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(
                r#"{"Content":{"supported_functions":["DownLink"]}}"#
            )),
            Some(DownlinkSupportQuery::ContainsDownlink)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(
                r#"{"Content":{"supported_functions":["uplink"]}}"#
            )),
            Some(DownlinkSupportQuery::ExplicitlyAbsent)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(r#"{"Content":{"supported_functions":[1]}}"#)),
            Some(DownlinkSupportQuery::ExplicitlyAbsent)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(r#"{"Content":{"supported_functions":[]}}"#)),
            Some(DownlinkSupportQuery::MissingOrEmpty)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(r#"{"Content":{}}"#)),
            Some(DownlinkSupportQuery::MissingOrEmpty)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(r#"{"Content":[]}"#)),
            Some(DownlinkSupportQuery::MissingOrEmpty)
        );
        assert_eq!(
            try_parse_supports_downlink(Some(r#"{"Content":{"supported_functions":"downlink"}}"#)),
            Some(DownlinkSupportQuery::MissingOrEmpty)
        );
        assert_eq!(try_parse_supports_downlink(Some(r#"{"Content":{}}"#)), Some(
            DownlinkSupportQuery::MissingOrEmpty
        ));
        assert_eq!(try_parse_supports_downlink(Some("not json")), None);
        assert_eq!(try_parse_supports_downlink(Some(" ")), None);
        assert_eq!(try_parse_supports_downlink(None), None);
        assert_eq!(
            parse_supports_downlink(Some("not json")),
            DownlinkSupportQuery::MissingOrEmpty
        );
    }

    #[test]
    fn parses_connection_type_payload() {
        assert_eq!(
            try_parse_connection_type_payload(Some(r#"{"Content":{"connection_type":"USB"}}"#)),
            Some(Some("USB".to_string()))
        );
        assert_eq!(
            try_parse_connection_type_payload(Some(r#"{"Content":{"connection_type":null}}"#)),
            Some(None)
        );
        assert_eq!(
            try_parse_connection_type_payload(Some(r#"{"Content":{}}"#)),
            Some(None)
        );
        assert_eq!(
            try_parse_connection_type_payload(Some(r#"{"Content":{"connection_type":5}}"#)),
            None
        );
        assert_eq!(try_parse_connection_type_payload(Some("[]")), None);
        assert_eq!(try_parse_connection_type_payload(None), None);
        assert_eq!(
            try_parse_connection_type(Some(r#"{"Content":{"connection_type":"3.5mm"}}"#)),
            Some("3.5mm".to_string())
        );
        assert_eq!(
            try_parse_connection_type(Some(r#"{"Content":{"connection_type":null}}"#)),
            None
        );
    }

    #[test]
    fn global_fallback_policy_matches_senary_interface() {
        use DownlinkSupportQuery::*;
        assert!(!should_fallback_to_global_functions(ContainsDownlink, Some("3.5mm")));
        assert!(!should_fallback_to_global_functions(ExplicitlyAbsent, Some("unknown")));
        for connection_type in [None, Some(""), Some("  "), Some("unknown"), Some("UNKNOWN"), Some("3.5mm"), Some("3.5MM")] {
            assert!(should_fallback_to_global_functions(MissingOrEmpty, connection_type));
        }
        for connection_type in [Some("usb"), Some("bluetooth"), Some("bth")] {
            assert!(!should_fallback_to_global_functions(MissingOrEmpty, connection_type));
        }
    }

    #[test]
    fn check_device_support_classification() {
        assert_eq!(
            classify_check_device_support(false, None, 5),
            (SenaryEndpointSupportStatus::Failed, 5)
        );
        assert_eq!(
            classify_check_device_support(true, Some("bad"), 0),
            (SenaryEndpointSupportStatus::Failed, 0)
        );
        assert_eq!(
            classify_check_device_support(
                true,
                Some(r#"{"Content":{"is_supported":true}}"#),
                0
            ),
            (SenaryEndpointSupportStatus::Supported, 0)
        );
        assert_eq!(
            classify_check_device_support(
                true,
                Some(r#"{"Content":{"is_supported":false}}"#),
                0
            ),
            (SenaryEndpointSupportStatus::Unsupported, 0)
        );
    }

    #[test]
    fn senary_downlink_support_classification_matrix() {
        use DownlinkSupportQuery::*;
        use SenaryEndpointSupportStatus::*;

        let (status, query, rpc) = classify_senary_downlink_support(
            true,
            Some(r#"{"Content":{"supported_functions":["downlink"]}}"#),
            || panic!("connection type must not be queried"),
            || panic!("global functions must not be queried"),
        );
        assert_eq!((status, query, rpc), (Supported, ContainsDownlink, 0));

        let (status, query, rpc) = classify_senary_downlink_support(
            true,
            Some(r#"{"Content":{"supported_functions":["uplink"]}}"#),
            || panic!("connection type must not be queried"),
            || panic!("global functions must not be queried"),
        );
        assert_eq!((status, query, rpc), (Unsupported, ExplicitlyAbsent, 0));

        let (status, query, rpc) = classify_senary_downlink_support(
            true,
            Some(r#"{"Content":{"supported_functions":[]}}"#),
            || (true, Some("3.5mm".to_string()), 0),
            || (true, ContainsDownlink, 0),
        );
        assert_eq!((status, query, rpc), (Supported, MissingOrEmpty, 0));

        let (status, query, rpc) = classify_senary_downlink_support(
            false,
            None,
            || (true, Some("usb".to_string()), 0),
            || panic!("external endpoint must not query global functions"),
        );
        assert_eq!((status, query, rpc), (Unsupported, MissingOrEmpty, 0));

        let (status, query, rpc) = classify_senary_downlink_support(
            false,
            None,
            || (false, None, 1722),
            || panic!("failed connection type must not query global functions"),
        );
        assert_eq!((status, query, rpc), (Failed, MissingOrEmpty, 1722));

        let (status, query, rpc) = classify_senary_downlink_support(
            false,
            None,
            || (true, Some("unknown".to_string()), 0),
            || (false, MissingOrEmpty, 1726),
        );
        assert_eq!((status, query, rpc), (Failed, MissingOrEmpty, 1726));

        let (status, query, rpc) = classify_senary_downlink_support(
            true,
            Some(r#"{"other":1}"#),
            || (true, None, 0),
            || (true, ExplicitlyAbsent, 0),
        );
        assert_eq!((status, query, rpc), (Unsupported, MissingOrEmpty, 0));
    }

    #[test]
    fn resolve_senary_downlink_support_wrapper() {
        let (supported, endpoint) = resolve_senary_downlink_support(
            true,
            Some(r#"{"Content":{"supported_functions":["downlink"]}}"#),
            || panic!("must not read type"),
            || panic!("must not read globals"),
        );
        assert!(supported);
        assert_eq!(endpoint, DownlinkSupportQuery::ContainsDownlink);

        let (supported, endpoint) = resolve_senary_downlink_support(
            false,
            None,
            || Some("3.5mm".to_string()),
            || DownlinkSupportQuery::ContainsDownlink,
        );
        assert!(supported);
        assert_eq!(endpoint, DownlinkSupportQuery::MissingOrEmpty);
    }

    #[test]
    fn write_outcome_evaluation() {
        assert_eq!(
            evaluate_realtek_write_outcome(true, 5, 0),
            CallNoiseReductionWriteStatus::Failed
        );
        assert_eq!(
            evaluate_realtek_write_outcome(false, 1, 5),
            CallNoiseReductionWriteStatus::Applied
        );
        assert_eq!(
            evaluate_realtek_write_outcome(false, 0, 2),
            CallNoiseReductionWriteStatus::Failed
        );
        assert_eq!(
            evaluate_realtek_write_outcome(false, 0, 0),
            CallNoiseReductionWriteStatus::Unsupported
        );

        assert_eq!(
            evaluate_senary_write_outcome(2, 1),
            CallNoiseReductionWriteStatus::Applied
        );
        assert_eq!(
            evaluate_senary_write_outcome(0, 1),
            CallNoiseReductionWriteStatus::Failed
        );
        assert_eq!(
            evaluate_senary_write_outcome(0, 0),
            CallNoiseReductionWriteStatus::Unsupported
        );
    }

    #[test]
    fn parses_downlink_enabled_mode_names() {
        assert_eq!(
            try_parse_downlink_enabled(Some(r#"{"Content":{"mode":"enable"}}"#)),
            Some(true)
        );
        assert_eq!(
            try_parse_downlink_enabled(Some(r#"{"Content":{"mode":"ENABLE"}}"#)),
            Some(true)
        );
        for mode in ["disable", "off", "default", "none", "close", "", "   "] {
            assert_eq!(
                try_parse_downlink_enabled(Some(&format!(
                    r#"{{"Content":{{"mode":"{mode}"}}}}"#
                ))),
                Some(false),
                "mode {mode:?}"
            );
        }
        assert_eq!(
            try_parse_downlink_enabled(Some(r#"{"Content":{"mode":"private"}}"#)),
            None
        );
        assert_eq!(
            try_parse_downlink_enabled(Some(r#"{"Content":{"mode":" enable "}}"#)),
            None
        );
        assert_eq!(
            try_parse_downlink_enabled(Some(r#"{"Content":{"mode":true}}"#)),
            None
        );
        assert_eq!(
            try_parse_downlink_enabled(Some(r#"{"Content":{}}"#)),
            None
        );
        assert_eq!(try_parse_downlink_enabled(Some("not json")), None);
        assert_eq!(try_parse_downlink_enabled(None), None);
    }

    #[test]
    fn cached_enabled_encoding_and_mirror_policy() {
        assert_eq!(encode_cached(Some(true)), 1);
        assert_eq!(encode_cached(Some(false)), 0);
        assert_eq!(encode_cached(None), -1);
        assert_eq!(decode_cached(1), Some(true));
        assert_eq!(decode_cached(0), Some(false));
        assert_eq!(decode_cached(-1), None);
        assert_eq!(decode_cached(7), None);

        assert!(should_mirror_pc_manager_call_noise_status(
            true,
            CallNoiseReductionWriteStatus::Applied
        ));
        assert!(!should_mirror_pc_manager_call_noise_status(
            false,
            CallNoiseReductionWriteStatus::Applied
        ));
        assert!(!should_mirror_pc_manager_call_noise_status(
            true,
            CallNoiseReductionWriteStatus::Failed
        ));
        assert!(!should_mirror_pc_manager_call_noise_status(
            true,
            CallNoiseReductionWriteStatus::Unsupported
        ));
    }

    #[test]
    fn backend_reconciliation_and_probe_rules() {
        use CallNoiseReductionBackendKind::*;
        assert_eq!(reconcile_self_test_backend(None, RealtekCom), (RealtekCom, true));
        assert_eq!(
            reconcile_self_test_backend(RealtekCom, SenaryElevocRpc),
            (RealtekCom, false)
        );
        assert_eq!(
            reconcile_self_test_backend(SenaryElevocRpc, RealtekCom),
            (RealtekCom, true)
        );
        assert_eq!(
            reconcile_self_test_backend(RealtekCom, RealtekCom),
            (RealtekCom, false)
        );
        assert_eq!(reconcile_self_test_backend(RealtekCom, None), (RealtekCom, false));

        assert!(should_accept_probe_result(0, 3, None));
        assert!(should_accept_probe_result(3, 3, None));
        assert!(!should_accept_probe_result(2, 3, None));
        assert!(!should_accept_probe_result(3, 3, RealtekCom));

        assert!(!should_allow_background_probe_retry(0, 20_000, 0));
        assert!(!should_allow_background_probe_retry(1_000, 15_999, 0));
        assert!(should_allow_background_probe_retry(1_000, 16_000, 0));
        assert!(should_allow_background_probe_retry(1_000, 16_000, 1));
        assert!(!should_allow_background_probe_retry(1_000, 16_000, 2));

        assert_eq!(
            backend_display_name(CallNoiseReductionBackendKind::RealtekCom),
            "Realtek COM"
        );
        assert_eq!(
            backend_display_name(CallNoiseReductionBackendKind::SenaryElevocRpc),
            "Senary Elevoc RPC"
        );
        assert_eq!(backend_display_name(CallNoiseReductionBackendKind::None), "none");
    }
}

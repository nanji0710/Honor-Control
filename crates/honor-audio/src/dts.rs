//! DTS:X Ultra speaker preset control, ported from `Hardware/DtsAudioRpc.cs`.
//!
//! Talks to `DtsApo4Service` over the fixed `ncalrpc` endpoint
//! `DtsApoControllerRpcEndpoint` (interface `ebfbd919-9b6f-4f03-a7a7-b6357f2f2d7c`
//! v1.10), using only the verified core procedures: Proc 0 Connect, Proc 1
//! Disconnect, Proc 3 SetOperatingMode and Proc 4 GetOperatingMode.
//!
//! All calls run in user mode first; only `RPC_E_ACCESSDENIED` (status 5) is
//! surfaced as [`SpeakerWriteStatus::NeedsElevation`]. The service is never
//! started or restarted.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::core::GUID;
use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::local_rpc::{
    self, RpcBinding, RPC_ACCESS_DENIED, RPC_SUCCESS,
};
use crate::service::{self, QueriedServiceStatus};
use crate::{AudioProfile, SpeakerWriteStatus};

pub const SERVICE_NAME: &str = "DtsApo4Service";
pub const ENDPOINT: &str = "DtsApoControllerRpcEndpoint";
pub const INTERFACE_UUID: GUID = GUID::from_u128(0xebfbd919_9b6f_4f03_a7a7_b6357f2f2d7c);
pub const INTERFACE_MAJOR_VERSION: u16 = 1;
pub const INTERFACE_MINOR_VERSION: u16 = 10;

pub const PROC_CONNECT: u32 = 0;
pub const PROC_DISCONNECT: u32 = 1;
pub const PROC_SET_OPERATING_MODE: u32 = 3;
pub const PROC_GET_OPERATING_MODE: u32 = 4;

pub const CONTEXT_HANDLE_LENGTH: usize = 20;
pub const CALL_TIMEOUT_MILLISECONDS: u32 = 2_000;
pub const MAX_RESPONSE_BYTES: usize = 256;

pub const MODE_MUSIC: u16 = 0;
pub const MODE_MOVIE: u16 = 1;
pub const MODE_VOICE: u16 = 2;
pub const MODE_GAME1: u16 = 3;
pub const MODE_GAME2: u16 = 4;
pub const MODE_GAME3: u16 = 5;
pub const MODE_AUTOMATIC: u16 = 8;

pub const UNPROBED_SUMMARY: &str = "unprobed";
const FALSE_PROBE_COOLDOWN_MILLISECONDS: i64 = 60_000;
const STUCK_PROBE_THRESHOLD_MILLISECONDS: i64 = 15_000;
pub const MAX_STUCK_BACKGROUND_PROBES: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtsServiceStatus {
    Running,
    NotRunning,
    Absent,
    QueryError,
}

/// How a single DTS:X Ultra probe observed the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtsProbeOutcome {
    /// Service reachable and operating mode is 0..8.
    Ready,
    /// Service exists, but RPC denied user-mode access; a privileged write can succeed.
    NeedsElevation,
    /// Service exists but is not running (stopped/paused/pending).
    ServiceStopped,
    /// Service is not installed; no probe retry is scheduled.
    ServiceAbsent,
    /// Mode above 8 (unlicensed/not ready), treated as unsupported until it changes.
    NotReady,
    /// Temporary RPC/exception failure; keep the last confirmed availability/profile.
    TransientFailure,
}

/// Result of a synchronous DTS:X Ultra probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DtsProbeResult {
    pub available: bool,
    pub needs_elevation: bool,
    pub profile: Option<AudioProfile>,
    pub summary: String,
}

impl DtsProbeResult {
    pub fn supported(&self) -> bool {
        self.available
    }
}

/// Cacheable availability snapshot, kept pure so transitions can be
/// regression-tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DtsAvailabilityState {
    pub service_absent: bool,
    pub ready: bool,
    pub needs_elevation: bool,
    pub profile: Option<AudioProfile>,
    pub summary: String,
    pub last_false_probe_tick: i64,
}

impl DtsAvailabilityState {
    pub fn initial() -> Self {
        Self {
            service_absent: false,
            ready: false,
            needs_elevation: false,
            profile: None,
            summary: UNPROBED_SUMMARY.to_string(),
            last_false_probe_tick: 0,
        }
    }

    pub fn available(&self) -> bool {
        self.ready || self.needs_elevation
    }
}

impl Default for DtsAvailabilityState {
    fn default() -> Self {
        Self::initial()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DtsEncodeError {
    #[error("Context handle must be {CONTEXT_HANDLE_LENGTH} bytes.")]
    InvalidContextHandleLength,
}

pub fn should_allow_background_probe_retry(
    started_tick: i64,
    now_tick: i64,
    stuck_count: u32,
) -> bool {
    started_tick != 0
        && now_tick - started_tick >= STUCK_PROBE_THRESHOLD_MILLISECONDS
        && stuck_count < MAX_STUCK_BACKGROUND_PROBES
}

pub fn should_retry_probe_after_failure(
    service_absent: bool,
    last_false_tick: i64,
    now_tick: i64,
) -> bool {
    !service_absent
        && (last_false_tick == 0
            || now_tick - last_false_tick >= FALSE_PROBE_COOLDOWN_MILLISECONDS)
}

pub fn is_active_probe_result(probe_id: u32, active_probe_id: u32) -> bool {
    probe_id == active_probe_id
}

pub fn should_store_cached_profile(captured_generation: u64, current_generation: u64) -> bool {
    captured_generation == current_generation
}

pub fn should_fallback_to_cached_profile(rpc_status: u32) -> bool {
    rpc_status == RPC_ACCESS_DENIED
}

/// Maps the shared five presets to DTS `OperatingModeEnum` values.
pub fn mode_for(profile: AudioProfile) -> u16 {
    match profile {
        AudioProfile::Music => MODE_MUSIC,
        AudioProfile::Movie => MODE_MOVIE,
        AudioProfile::Call => MODE_VOICE,
        AudioProfile::Game => MODE_GAME3,
        AudioProfile::Smart => MODE_AUTOMATIC,
    }
}

/// PC Manager accepts operating modes 0..8; 9+ (unlicensed/not ready) must not
/// make the backend look ready. Mode 8 (Automatic) stays supported.
pub fn is_supported_mode(mode: i32) -> bool {
    (0..=MODE_AUTOMATIC as i32).contains(&mode)
}

/// Maps a DTS `OperatingModeEnum` value back to the shared preset, or `None`
/// for Off/Custom/Unlicensed.
pub fn profile_from_mode(mode: i32) -> Option<AudioProfile> {
    match mode {
        0 => Some(AudioProfile::Music),
        1 => Some(AudioProfile::Movie),
        2 => Some(AudioProfile::Call),
        3 | 4 | 5 => Some(AudioProfile::Game),
        8 => Some(AudioProfile::Smart),
        _ => None,
    }
}

/// Applies one probe outcome to the cached availability state.
pub fn apply_probe_outcome(
    previous: &DtsAvailabilityState,
    outcome: DtsProbeOutcome,
    summary: impl Into<String>,
    profile: Option<AudioProfile>,
    now_tick: i64,
) -> DtsAvailabilityState {
    let summary = summary.into();
    match outcome {
        DtsProbeOutcome::Ready => DtsAvailabilityState {
            service_absent: false,
            ready: true,
            needs_elevation: false,
            profile,
            summary,
            last_false_probe_tick: 0,
        },
        DtsProbeOutcome::NeedsElevation => DtsAvailabilityState {
            service_absent: false,
            ready: false,
            needs_elevation: true,
            profile: previous.profile,
            summary,
            last_false_probe_tick: 0,
        },
        DtsProbeOutcome::ServiceAbsent => DtsAvailabilityState {
            service_absent: true,
            ready: false,
            needs_elevation: false,
            profile: None,
            summary,
            last_false_probe_tick: 0,
        },
        DtsProbeOutcome::ServiceStopped | DtsProbeOutcome::NotReady => DtsAvailabilityState {
            service_absent: false,
            ready: false,
            needs_elevation: false,
            profile: None,
            summary,
            last_false_probe_tick: now_tick,
        },
        DtsProbeOutcome::TransientFailure => DtsAvailabilityState {
            service_absent: previous.service_absent,
            ready: previous.ready,
            needs_elevation: previous.needs_elevation,
            profile: profile.or(previous.profile),
            summary,
            last_false_probe_tick: if previous.available() {
                previous.last_false_probe_tick
            } else {
                now_tick
            },
        },
    }
}

/// Encodes Proc 3 (`SetOperatingMode`): 20-byte context handle + `u16` LE
/// `FC_ENUM16`.
pub fn encode_set_mode_request(
    context_handle: &[u8],
    mode: u16,
) -> Result<Vec<u8>, DtsEncodeError> {
    if context_handle.len() != CONTEXT_HANDLE_LENGTH {
        return Err(DtsEncodeError::InvalidContextHandleLength);
    }
    let mut buffer = vec![0u8; CONTEXT_HANDLE_LENGTH + 2];
    buffer[..CONTEXT_HANDLE_LENGTH].copy_from_slice(context_handle);
    buffer[CONTEXT_HANDLE_LENGTH..].copy_from_slice(&mode.to_le_bytes());
    Ok(buffer)
}

/// Decodes Proc 3 response (`FC_SMALL` boolean return value).
pub fn try_decode_set_mode_response(payload: &[u8]) -> Option<bool> {
    payload.first().map(|&byte| local_rpc::decode_small_bool(byte))
}

/// Decodes Proc 4 response (`FC_ENUM16 mode` + `FC_SMALL` boolean return value).
pub fn try_decode_get_mode_response(payload: &[u8]) -> Option<(u16, bool)> {
    if payload.len() < 3 {
        return None;
    }
    let mode = u16::from_le_bytes([payload[0], payload[1]]);
    let succeeded = local_rpc::decode_small_bool(payload[2]);
    Some((mode, succeeded))
}

pub fn is_valid_context_handle(payload: &[u8]) -> bool {
    payload.len() >= CONTEXT_HANDLE_LENGTH && payload[..CONTEXT_HANDLE_LENGTH].iter().any(|&b| b != 0)
}

// ---------------------------------------------------------------------------
// Live service/rpc state
// ---------------------------------------------------------------------------

struct CacheState {
    state: DtsAvailabilityState,
    profile_generation: u64,
    probe_in_flight: bool,
    probe_started_tick: i64,
    active_probe_id: u32,
    in_flight_probe_id: u32,
    stuck_probe_count: u32,
}

impl CacheState {
    fn new() -> Self {
        Self {
            state: DtsAvailabilityState::initial(),
            profile_generation: 0,
            probe_in_flight: false,
            probe_started_tick: 0,
            active_probe_id: 0,
            in_flight_probe_id: 0,
            stuck_probe_count: 0,
        }
    }
}

fn cache_lock() -> MutexGuard<'static, CacheState> {
    static CACHE: OnceLock<Mutex<CacheState>> = OnceLock::new();
    CACHE
        .get_or_init(|| Mutex::new(CacheState::new()))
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

fn profile_text(profile: Option<AudioProfile>) -> &'static str {
    profile.map(AudioProfile::as_str).unwrap_or("other")
}

fn query_service_status() -> (DtsServiceStatus, String) {
    match service::query_service(SERVICE_NAME) {
        QueriedServiceStatus::Running => (DtsServiceStatus::Running, "Running".to_string()),
        QueriedServiceStatus::NotRunning(state) => (DtsServiceStatus::NotRunning, state),
        QueriedServiceStatus::Absent => (DtsServiceStatus::Absent, "absent".to_string()),
        QueriedServiceStatus::QueryError(message) => (DtsServiceStatus::QueryError, message),
    }
}

struct DtsSession {
    binding: RpcBinding,
    context: [u8; CONTEXT_HANDLE_LENGTH],
}

impl DtsSession {
    fn context_bytes(&self) -> &[u8] {
        &self.context
    }

    fn get_mode(&self) -> Result<(u16, bool), u32> {
        let response = self.binding.call(
            INTERFACE_UUID,
            INTERFACE_MAJOR_VERSION,
            INTERFACE_MINOR_VERSION,
            PROC_GET_OPERATING_MODE,
            self.context_bytes(),
            MAX_RESPONSE_BYTES,
        )?;
        try_decode_get_mode_response(&response).ok_or(RPC_SUCCESS)
    }
}

impl Drop for DtsSession {
    fn drop(&mut self) {
        // Best-effort disconnect: the binding is still alive here and is freed
        // by `RpcBinding::drop` afterwards.
        let _ = self.binding.call(
            INTERFACE_UUID,
            INTERFACE_MAJOR_VERSION,
            INTERFACE_MINOR_VERSION,
            PROC_DISCONNECT,
            self.context_bytes(),
            MAX_RESPONSE_BYTES,
        );
    }
}

fn try_open_session() -> Result<DtsSession, u32> {
    let binding = RpcBinding::open(
        Some(ENDPOINT),
        INTERFACE_UUID,
        INTERFACE_MAJOR_VERSION,
        INTERFACE_MINOR_VERSION,
        CALL_TIMEOUT_MILLISECONDS,
    )?;

    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return Err(listen_status);
    }

    let connect_response = binding.call(
        INTERFACE_UUID,
        INTERFACE_MAJOR_VERSION,
        INTERFACE_MINOR_VERSION,
        PROC_CONNECT,
        &[],
        MAX_RESPONSE_BYTES,
    )?;
    if !is_valid_context_handle(&connect_response) {
        // The C# reference leaves `status` at the successful call's value (0)
        // when the returned context handle is invalid.
        return Err(RPC_SUCCESS);
    }

    let mut context = [0u8; CONTEXT_HANDLE_LENGTH];
    context.copy_from_slice(&connect_response[..CONTEXT_HANDLE_LENGTH]);
    Ok(DtsSession { binding, context })
}

fn store_probe(
    probe_id: u32,
    outcome: DtsProbeOutcome,
    summary: String,
    profile: Option<AudioProfile>,
) -> Option<DtsAvailabilityState> {
    let mut cache = cache_lock();
    if probe_id != 0 && !is_active_probe_result(probe_id, cache.active_probe_id) {
        return None;
    }
    if probe_id == 0 {
        cache.active_probe_id = cache.active_probe_id.wrapping_add(1);
    }
    let previous = cache.state.clone();
    let next = apply_probe_outcome(&previous, outcome, summary, profile, tick_count());
    cache.state = next.clone();
    cache.profile_generation = cache.profile_generation.wrapping_add(1);
    Some(next)
}

fn store_read_observation(
    profile_generation: u64,
    outcome: DtsProbeOutcome,
    summary: String,
    profile: Option<AudioProfile>,
) {
    let mut cache = cache_lock();
    if !should_store_cached_profile(profile_generation, cache.profile_generation) {
        return;
    }
    cache.active_probe_id = cache.active_probe_id.wrapping_add(1);
    let previous = cache.state.clone();
    let next = apply_probe_outcome(&previous, outcome, summary, profile, tick_count());
    cache.state = next;
    cache.profile_generation = cache.profile_generation.wrapping_add(1);
}

fn probe_diagnostics_with_id(probe_id: u32) -> DtsProbeResult {
    let mut outcome = DtsProbeOutcome::TransientFailure;
    let summary: String;
    let mut profile = None;

    let (status, state) = query_service_status();
    match status {
        DtsServiceStatus::QueryError => {
            summary = format!("service query error ({state})");
        }
        DtsServiceStatus::Absent => {
            outcome = DtsProbeOutcome::ServiceAbsent;
            summary = format!("service={state}");
        }
        DtsServiceStatus::NotRunning => {
            outcome = DtsProbeOutcome::ServiceStopped;
            summary = format!("service={state}");
        }
        DtsServiceStatus::Running => match try_open_session() {
            Err(status) => {
                outcome = if status == RPC_ACCESS_DENIED {
                    DtsProbeOutcome::NeedsElevation
                } else {
                    DtsProbeOutcome::TransientFailure
                };
                summary = format!("connect failed (status {status})");
            }
            Ok(session) => match session.get_mode() {
                Err(get_status) => {
                    outcome = if get_status == RPC_ACCESS_DENIED {
                        DtsProbeOutcome::NeedsElevation
                    } else {
                        DtsProbeOutcome::TransientFailure
                    };
                    summary = format!("query failed (status {get_status})");
                }
                Ok((raw_mode, false)) => {
                    outcome = DtsProbeOutcome::TransientFailure;
                    summary = format!("query rejected (raw={raw_mode})");
                }
                Ok((raw_mode, true)) => {
                    if !is_supported_mode(raw_mode as i32) {
                        outcome = DtsProbeOutcome::NotReady;
                        summary = format!("not ready (raw={raw_mode})");
                    } else {
                        outcome = DtsProbeOutcome::Ready;
                        profile = profile_from_mode(raw_mode as i32);
                        summary = format!(
                            "ready (raw={raw_mode}, profile={})",
                            profile_text(profile)
                        );
                    }
                }
            },
        },
    }

    let stored = store_probe(probe_id, outcome, summary.clone(), profile);
    if let Some(accepted) = stored {
        DtsProbeResult {
            available: accepted.available(),
            needs_elevation: accepted.needs_elevation,
            profile: accepted.profile,
            summary,
        }
    } else {
        DtsProbeResult {
            available: matches!(
                outcome,
                DtsProbeOutcome::Ready | DtsProbeOutcome::NeedsElevation
            ),
            needs_elevation: outcome == DtsProbeOutcome::NeedsElevation,
            profile,
            summary,
        }
    }
}

/// Synchronous probe that always reports the current backend state and becomes
/// the newest probe generation, so an older background probe cannot overwrite
/// its result.
pub fn probe_diagnostics() -> DtsProbeResult {
    let probe_id = {
        let mut cache = cache_lock();
        cache.active_probe_id = cache.active_probe_id.wrapping_add(1);
        cache.active_probe_id
    };
    probe_diagnostics_with_id(probe_id)
}

pub fn is_available_cached() -> bool {
    {
        let cache = cache_lock();
        if cache.state.service_absent {
            return false;
        }
        if cache.state.available() {
            return true;
        }
    }
    start_background_probe_if_needed();
    false
}

pub fn is_confirmed_available() -> bool {
    cache_lock().state.available()
}

pub fn cached_profile() -> Option<AudioProfile> {
    cache_lock().state.profile
}

pub fn start_background_probe_if_needed() {
    let now = tick_count();
    let probe_id;
    {
        let mut cache = cache_lock();
        if cache.state.service_absent || cache.state.available() {
            return;
        }
        if !should_retry_probe_after_failure(
            cache.state.service_absent,
            cache.state.last_false_probe_tick,
            now,
        ) {
            return;
        }
        if cache.probe_in_flight {
            if !should_allow_background_probe_retry(
                cache.probe_started_tick,
                now,
                cache.stuck_probe_count,
            ) {
                return;
            }
            cache.stuck_probe_count = cache.stuck_probe_count.wrapping_add(1);
        }
        cache.probe_in_flight = true;
        cache.probe_started_tick = now;
        cache.active_probe_id = cache.active_probe_id.wrapping_add(1);
        probe_id = cache.active_probe_id;
        cache.in_flight_probe_id = probe_id;
    }

    let _ = std::thread::spawn(move || {
        let _ = probe_diagnostics_with_id(probe_id);
        let mut cache = cache_lock();
        if probe_id == cache.in_flight_probe_id {
            cache.probe_in_flight = false;
            cache.probe_started_tick = 0;
            cache.stuck_probe_count = 0;
        }
    });
}

pub fn read() -> Option<AudioProfile> {
    // A deadlocked DtsApo4Service blocks the native call forever; do not let
    // each menu open or panel refresh create another stuck thread.
    if READ_IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return cached_profile();
    }
    let _guard = ReadGuard;
    read_core()
}

fn read_core() -> Option<AudioProfile> {
    let profile_generation = cache_lock().profile_generation;

    let (status, state) = query_service_status();
    match status {
        DtsServiceStatus::Absent => {
            store_probe(
                0,
                DtsProbeOutcome::ServiceAbsent,
                "service=absent".to_string(),
                None,
            );
            return None;
        }
        DtsServiceStatus::NotRunning => {
            store_probe(
                0,
                DtsProbeOutcome::ServiceStopped,
                format!("service={state}"),
                None,
            );
            return None;
        }
        DtsServiceStatus::QueryError => {
            store_probe(
                0,
                DtsProbeOutcome::TransientFailure,
                format!("service query error ({state})"),
                None,
            );
            return None;
        }
        DtsServiceStatus::Running => {}
    }

    let session = match try_open_session() {
        Ok(session) => session,
        Err(open_status) => {
            return if should_fallback_to_cached_profile(open_status) {
                cached_profile()
            } else {
                None
            };
        }
    };

    let (raw_mode, ok) = match session.get_mode() {
        Ok(value) => value,
        Err(get_status) => {
            return if should_fallback_to_cached_profile(get_status) {
                cached_profile()
            } else {
                None
            };
        }
    };
    if !ok {
        return None;
    }
    if !is_supported_mode(raw_mode as i32) {
        store_read_observation(
            profile_generation,
            DtsProbeOutcome::NotReady,
            format!("not ready (raw={raw_mode})"),
            None,
        );
        return None;
    }
    let profile = profile_from_mode(raw_mode as i32);
    store_read_observation(
        profile_generation,
        DtsProbeOutcome::Ready,
        format!(
            "ready (raw={raw_mode}, profile={})",
            profile_text(profile)
        ),
        profile,
    );
    profile
}

pub fn write(profile: AudioProfile) -> SpeakerWriteStatus {
    let target_mode = mode_for(profile);
    let (status, state) = query_service_status();
    match status {
        DtsServiceStatus::Absent => {
            store_probe(
                0,
                DtsProbeOutcome::ServiceAbsent,
                "service=absent".to_string(),
                None,
            );
            return SpeakerWriteStatus::Unsupported;
        }
        DtsServiceStatus::NotRunning => {
            store_probe(
                0,
                DtsProbeOutcome::ServiceStopped,
                format!("service={state}"),
                None,
            );
            return SpeakerWriteStatus::Failed;
        }
        DtsServiceStatus::QueryError => {
            store_probe(
                0,
                DtsProbeOutcome::TransientFailure,
                format!("service query error ({state})"),
                None,
            );
            return SpeakerWriteStatus::Failed;
        }
        DtsServiceStatus::Running => {}
    }

    let session = match try_open_session() {
        Ok(session) => session,
        Err(open_status) => {
            return if open_status == RPC_ACCESS_DENIED {
                SpeakerWriteStatus::NeedsElevation
            } else {
                SpeakerWriteStatus::Failed
            };
        }
    };

    let request = match encode_set_mode_request(session.context_bytes(), target_mode) {
        Ok(request) => request,
        Err(_) => return SpeakerWriteStatus::Failed,
    };
    let response = match session.binding.call(
        INTERFACE_UUID,
        INTERFACE_MAJOR_VERSION,
        INTERFACE_MINOR_VERSION,
        PROC_SET_OPERATING_MODE,
        &request,
        MAX_RESPONSE_BYTES,
    ) {
        Ok(response) => response,
        Err(rpc_status) => {
            return if rpc_status == RPC_ACCESS_DENIED {
                SpeakerWriteStatus::NeedsElevation
            } else {
                SpeakerWriteStatus::Failed
            };
        }
    };

    if try_decode_set_mode_response(&response) != Some(true) {
        return SpeakerWriteStatus::Failed;
    }

    let (read_mode, read_ok) = match session.get_mode() {
        Ok(value) => value,
        Err(_) => return SpeakerWriteStatus::Failed,
    };
    if !read_ok {
        return SpeakerWriteStatus::Failed;
    }
    if profile_from_mode(read_mode as i32) != Some(profile) {
        return SpeakerWriteStatus::Failed;
    }

    store_probe(
        0,
        DtsProbeOutcome::Ready,
        format!("ready (raw={read_mode}, profile={})", profile.as_str()),
        Some(profile),
    );
    SpeakerWriteStatus::Applied
}

/// Records a profile confirmed by the privileged task's verified write and
/// marks the backend ready again, superseding earlier NotReady/Stopped
/// observations.
pub fn record_confirmed_profile(profile: AudioProfile) {
    let _ = store_probe(
        0,
        DtsProbeOutcome::Ready,
        format!("ready (confirmed, profile={})", profile.as_str()),
        Some(profile),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn initial() -> DtsAvailabilityState {
        DtsAvailabilityState::initial()
    }

    #[test]
    fn profile_modes_match_csharp_mapping() {
        assert_eq!(mode_for(AudioProfile::Music), 0);
        assert_eq!(mode_for(AudioProfile::Movie), 1);
        assert_eq!(mode_for(AudioProfile::Call), 2);
        assert_eq!(mode_for(AudioProfile::Game), 5);
        assert_eq!(mode_for(AudioProfile::Smart), 8);

        assert_eq!(profile_from_mode(0), Some(AudioProfile::Music));
        assert_eq!(profile_from_mode(1), Some(AudioProfile::Movie));
        assert_eq!(profile_from_mode(2), Some(AudioProfile::Call));
        assert_eq!(profile_from_mode(3), Some(AudioProfile::Game));
        assert_eq!(profile_from_mode(4), Some(AudioProfile::Game));
        assert_eq!(profile_from_mode(5), Some(AudioProfile::Game));
        assert_eq!(profile_from_mode(8), Some(AudioProfile::Smart));
        assert_eq!(profile_from_mode(6), None);
        assert_eq!(profile_from_mode(7), None);
        assert_eq!(profile_from_mode(9), None);
        assert_eq!(profile_from_mode(-1), None);
    }

    #[test]
    fn supported_mode_range_is_zero_through_eight() {
        assert!(!is_supported_mode(-1));
        for mode in 0..=8 {
            assert!(is_supported_mode(mode));
        }
        assert!(!is_supported_mode(9));
        assert!(!is_supported_mode(100));
    }

    #[test]
    fn apply_probe_outcome_matches_all_csharp_transitions() {
        let base = initial();

        let ready = apply_probe_outcome(
            &base,
            DtsProbeOutcome::Ready,
            "ready",
            Some(AudioProfile::Music),
            500,
        );
        assert!(ready.available());
        assert!(ready.ready && !ready.needs_elevation);
        assert_eq!(ready.profile, Some(AudioProfile::Music));
        assert_eq!(ready.last_false_probe_tick, 0);

        let elevation = apply_probe_outcome(
            &ready,
            DtsProbeOutcome::NeedsElevation,
            "denied",
            None,
            600,
        );
        assert!(elevation.available());
        assert!(elevation.needs_elevation && !elevation.ready);
        assert_eq!(elevation.profile, Some(AudioProfile::Music));
        assert_eq!(elevation.last_false_probe_tick, 0);

        let absent = apply_probe_outcome(
            &elevation,
            DtsProbeOutcome::ServiceAbsent,
            "absent",
            None,
            700,
        );
        assert!(absent.service_absent);
        assert!(!absent.available());
        assert_eq!(absent.profile, None);
        assert_eq!(absent.last_false_probe_tick, 0);

        let stopped = apply_probe_outcome(
            &ready,
            DtsProbeOutcome::ServiceStopped,
            "stopped",
            None,
            800,
        );
        assert!(!stopped.available());
        assert_eq!(stopped.profile, None);
        assert_eq!(stopped.last_false_probe_tick, 800);

        let not_ready = apply_probe_outcome(
            &ready,
            DtsProbeOutcome::NotReady,
            "not ready",
            None,
            900,
        );
        assert!(!not_ready.available());
        assert_eq!(not_ready.last_false_probe_tick, 900);
    }

    #[test]
    fn transient_failure_preserves_confirmed_profile_and_cooldown_behavior() {
        let ready = apply_probe_outcome(
            &initial(),
            DtsProbeOutcome::Ready,
            "ready",
            Some(AudioProfile::Game),
            100,
        );
        let transient = apply_probe_outcome(
            &ready,
            DtsProbeOutcome::TransientFailure,
            "timeout",
            None,
            200,
        );
        assert!(transient.available());
        assert_eq!(transient.profile, Some(AudioProfile::Game));
        assert_eq!(transient.last_false_probe_tick, 0);
        assert_eq!(transient.summary, "timeout");

        let failed = apply_probe_outcome(
            &initial(),
            DtsProbeOutcome::TransientFailure,
            "timeout",
            Some(AudioProfile::Movie),
            250,
        );
        assert!(!failed.available());
        assert_eq!(failed.profile, Some(AudioProfile::Movie));
        assert_eq!(failed.last_false_probe_tick, 250);
    }

    #[test]
    fn probe_retry_and_serialization_helpers() {
        assert!(!should_allow_background_probe_retry(0, 20_000, 0));
        assert!(!should_allow_background_probe_retry(1_000, 15_999, 0));
        assert!(should_allow_background_probe_retry(1_000, 16_000, 0));
        assert!(should_allow_background_probe_retry(1_000, 20_000, 1));
        assert!(!should_allow_background_probe_retry(1_000, 20_000, 2));

        assert!(!should_retry_probe_after_failure(true, 0, 100_000));
        assert!(should_retry_probe_after_failure(false, 0, 100));
        assert!(!should_retry_probe_after_failure(false, 1_000, 60_999));
        assert!(should_retry_probe_after_failure(false, 1_000, 61_000));

        assert!(is_active_probe_result(4, 4));
        assert!(!is_active_probe_result(4, 5));
        assert!(should_store_cached_profile(7, 7));
        assert!(!should_store_cached_profile(7, 8));
        assert!(should_fallback_to_cached_profile(RPC_ACCESS_DENIED));
        assert!(!should_fallback_to_cached_profile(RPC_SUCCESS));
    }

    #[test]
    fn set_mode_request_golden_bytes_and_context_validation() {
        let context: Vec<u8> = (0..20).collect();
        let request = encode_set_mode_request(&context, 0x0102).unwrap();
        assert_eq!(request.len(), 22);
        assert_eq!(&request[..20], &context[..]);
        assert_eq!(&request[20..], &[0x02, 0x01]);

        assert_eq!(
            encode_set_mode_request(&context[..19], 0),
            Err(DtsEncodeError::InvalidContextHandleLength)
        );
        assert_eq!(
            encode_set_mode_request(&[0u8; 21], 0),
            Err(DtsEncodeError::InvalidContextHandleLength)
        );
    }

    #[test]
    fn response_decoders_follow_csharp_bounds_and_small_bool() {
        assert_eq!(try_decode_set_mode_response(&[]), None);
        assert_eq!(try_decode_set_mode_response(&[0]), Some(false));
        assert_eq!(try_decode_set_mode_response(&[1]), Some(true));
        assert_eq!(try_decode_set_mode_response(&[0xFF]), Some(true));

        assert_eq!(try_decode_get_mode_response(&[0, 0]), None);
        assert_eq!(try_decode_get_mode_response(&[0, 0, 0]), Some((0, false)));
        assert_eq!(try_decode_get_mode_response(&[5, 0, 1]), Some((5, true)));
        assert_eq!(
            try_decode_get_mode_response(&[0x08, 0x00, 0xFF]),
            Some((8, true))
        );
    }

    #[test]
    fn context_handle_validation_requires_20_bytes_and_nonzero() {
        assert!(!is_valid_context_handle(&[]));
        assert!(!is_valid_context_handle(&[1u8; 19]));
        assert!(!is_valid_context_handle(&[0u8; 20]));
        let mut value = [0u8; 20];
        value[19] = 1;
        assert!(is_valid_context_handle(&value));
        assert!(is_valid_context_handle(&[0xFFu8; 21]));
    }
}

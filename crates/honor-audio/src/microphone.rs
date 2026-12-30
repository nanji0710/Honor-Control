//! Microphone pickup zones, ported from `Hardware/MicrophoneSceneController.cs`
//! and `Hardware/SenaryPropertyStore.cs`.
//!
//! Backends are tried in strict priority order:
//! 1. Realtek `RtkAudioUniversalService` COM server (`0x10000220/222/223`), user mode
//! 2. Senary Elevoc local RPC (`ElevocRpcEndpoint`), gated on `APOAlgoType == 1`
//! 3. Senary native Core Audio `IPropertyStore` (`{0664584f-...}`), escalating on `E_ACCESSDENIED`
//! 4. ForteMedia `FMAPOService` dynamic local RPC, user mode
//!
//! If none of the four probes succeeds the controller reports
//! [`MicrophoneBackendKind::None`] so the UI can hide the control.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::core::{GUID, HRESULT};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_READ};
use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::core_audio::{
    DeviceEnumerator, PropertyKey, PropVariant, DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE,
    ERROR_ACCESS_DENIED_HR, STGM_READ_VALUE, STGM_READWRITE_VALUE,
};
use crate::registry::{parse_guid, RegKey};
use crate::{forte, senary, MicrophoneScene, MicrophoneWriteStatus};

pub const SERVICE_CLSID_TEXT: &str = "{615AC66B-72C3-4DEB-8F22-19B372142787}";
pub const SERVICE_CLSID: GUID = GUID::from_u128(0x615ac66b_72c3_4deb_8f22_19b372142787);
pub const SERVICE_IID: GUID = GUID::from_u128(0x5ff6484c_1bc1_49e6_b61f_a207d656cbdc);

pub const CLSCTX_LOCAL_SERVER_VALUE: u32 = 4;
pub const ACCESS_CODE: i32 = 0x009C_6BE2;

pub const CMD_QUERY_SUPPORT: u32 = 0x1000_0220;
pub const CMD_GET_SCENE: u32 = 0x1000_0222;
pub const CMD_SET_SCENE: u32 = 0x1000_0223;
pub const CMD_CALL_NOISE_SUPPORT: u32 = 0x1000_0225;
pub const CMD_CALL_NOISE_GET: u32 = 0x1000_0226;
pub const CMD_CALL_NOISE_SET: u32 = 0x1000_0227;
pub const CMD_POST_GROUP: u32 = 0x1000_0229;
pub const CMD_POST_OTHER: u32 = 0x1000_022B;

pub const SCENE_VALUE_NAME: &str = "{16b04f29-43a8-4bf5-81e8-3a2c52be0913},0";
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
pub enum MicrophoneBackendKind {
    None = 0,
    RealtekCom = 1,
    SenaryElevocRpc = 2,
    SenaryPropertyStore = 3,
    ForteMediaRpc = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicrophoneSelfTestProbe {
    pub backend: MicrophoneBackendKind,
    pub detail: String,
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
    current_cached: MicrophoneBackendKind,
) -> bool {
    current_cached == MicrophoneBackendKind::None
        && (probe_id == 0 || probe_id == active_probe_id)
}

/// Keeps a higher-priority cached backend (lower enum ordinal) against
/// transient fallback hits during self-test re-probing.
pub fn reconcile_self_test_backend(
    cached: MicrophoneBackendKind,
    fresh: MicrophoneBackendKind,
) -> (MicrophoneBackendKind, bool) {
    if fresh != MicrophoneBackendKind::None {
        if cached != MicrophoneBackendKind::None && fresh > cached {
            return (cached, false);
        }
        return (fresh, fresh != cached);
    }
    (cached, false)
}

pub fn resolve_backend_priority(
    realtek: bool,
    elevoc: bool,
    senary_props: bool,
    forte: bool,
) -> MicrophoneBackendKind {
    if realtek {
        MicrophoneBackendKind::RealtekCom
    } else if elevoc {
        MicrophoneBackendKind::SenaryElevocRpc
    } else if senary_props {
        MicrophoneBackendKind::SenaryPropertyStore
    } else if forte {
        MicrophoneBackendKind::ForteMediaRpc
    } else {
        MicrophoneBackendKind::None
    }
}

pub fn backend_display_name(backend: MicrophoneBackendKind) -> &'static str {
    match backend {
        MicrophoneBackendKind::RealtekCom => "Realtek COM",
        MicrophoneBackendKind::SenaryElevocRpc => "Senary Elevoc RPC",
        MicrophoneBackendKind::SenaryPropertyStore => "Senary PropertyStore",
        MicrophoneBackendKind::ForteMediaRpc => "ForteMedia RPC",
        MicrophoneBackendKind::None => "none",
    }
}

pub fn scene_from_realtek_raw(raw: i32) -> Option<MicrophoneScene> {
    match raw {
        2 | 3 | 19 => MicrophoneScene::from_raw(raw),
        _ => None,
    }
}

/// Follow-up command issued by PC Manager after switching; failure is non-fatal.
pub fn post_switch_command(scene: MicrophoneScene) -> u32 {
    if scene == MicrophoneScene::Group {
        CMD_POST_GROUP
    } else {
        CMD_POST_OTHER
    }
}

/// Packed arguments for `ServiceCommandIntWithIndex` (the COM method takes
/// path, command, index, inValue).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealtekIntCommand {
    pub command: u32,
    pub index: i32,
    pub in_value: i32,
}

pub fn scene_set_command(scene: MicrophoneScene) -> RealtekIntCommand {
    RealtekIntCommand {
        command: CMD_SET_SCENE,
        index: 0,
        in_value: scene.raw(),
    }
}

pub fn call_noise_set_command(enabled: bool) -> RealtekIntCommand {
    RealtekIntCommand {
        command: CMD_CALL_NOISE_SET,
        index: 0,
        in_value: if enabled { 1 } else { 0 },
    }
}

pub fn post_switch_int_command(scene: MicrophoneScene) -> RealtekIntCommand {
    RealtekIntCommand {
        command: post_switch_command(scene),
        index: 1,
        in_value: 0,
    }
}

// ---------------------------------------------------------------------------
// Realtek COM service
// ---------------------------------------------------------------------------

type RawSlot = usize;

#[repr(C)]
struct ComVtablePrefix {
    _query_interface: RawSlot,
    _add_ref: RawSlot,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _dispatch_slots: [RawSlot; 4],
}

#[repr(C)]
struct RtkAudUServiceVtbl {
    _prefix: ComVtablePrefix,
    allow_access: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
    service_command_with_index: unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        u32,
        i32,
        *const c_void,
        u32,
        *mut c_void,
        u32,
        *mut u32,
    ) -> HRESULT,
    service_command_int_with_index:
        unsafe extern "system" fn(*mut c_void, *const u16, u32, i32, i32, *mut i32) -> HRESULT,
}

struct ComPtr {
    ptr: *mut c_void,
}

unsafe fn vtable_ref<'a, T>(ptr: *mut c_void) -> &'a T {
    let table = unsafe { *(ptr as *const *const T) };
    unsafe { &*table }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let vtable = vtable_ref::<ComVtablePrefix>(self.ptr);
                let _ = (vtable.release)(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        rclsid: *const GUID,
        punk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT;
}

/// Safe wrapper around the Realtek `IRtkAudUServiceCOMObject` dual interface.
///
/// Invalid or denied calls on this COM server can return `S_FALSE` (0x1), so
/// every command requires `hr == 0` rather than `hr >= 0`.
pub struct RealtekServiceClient {
    ptr: ComPtr,
}

impl RealtekServiceClient {
    pub fn open() -> Option<Self> {
        let mut raw: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &SERVICE_CLSID,
                ptr::null_mut(),
                CLSCTX_LOCAL_SERVER_VALUE,
                &SERVICE_IID,
                &mut raw,
            )
        };
        if hr.0 != 0 || raw.is_null() {
            return None;
        }
        let client = Self {
            ptr: ComPtr { ptr: raw },
        };
        let access_hr = unsafe {
            let vtable = vtable_ref::<RtkAudUServiceVtbl>(client.ptr.ptr);
            (vtable.allow_access)(client.ptr.ptr, ACCESS_CODE)
        };
        if access_hr.0 != 0 {
            return None;
        }
        Some(client)
    }

    pub fn service_command_with_index(
        &self,
        endpoint_id: &str,
        command: u32,
        index: i32,
        in_buffer: &[u8],
        out_buffer: &mut [u8],
    ) -> Result<u32, i32> {
        let path: Vec<u16> = endpoint_id
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let in_pointer = if in_buffer.is_empty() {
            ptr::null()
        } else {
            in_buffer.as_ptr().cast::<c_void>()
        };
        let out_pointer = if out_buffer.is_empty() {
            ptr::null_mut()
        } else {
            out_buffer.as_mut_ptr().cast::<c_void>()
        };
        let mut bytes_returned = 0u32;
        let hr = unsafe {
            let vtable = vtable_ref::<RtkAudUServiceVtbl>(self.ptr.ptr);
            (vtable.service_command_with_index)(
                self.ptr.ptr,
                path.as_ptr(),
                command,
                index,
                in_pointer,
                in_buffer.len() as u32,
                out_pointer,
                out_buffer.len() as u32,
                &mut bytes_returned,
            )
        };
        if hr.0 == 0 {
            Ok(bytes_returned)
        } else {
            Err(hr.0)
        }
    }

    pub fn service_command_int_with_index(
        &self,
        endpoint_id: &str,
        command: u32,
        index: i32,
        in_value: i32,
    ) -> Result<i32, i32> {
        let path: Vec<u16> = endpoint_id
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut out_value = 0i32;
        let hr = unsafe {
            let vtable = vtable_ref::<RtkAudUServiceVtbl>(self.ptr.ptr);
            (vtable.service_command_int_with_index)(
                self.ptr.ptr,
                path.as_ptr(),
                command,
                index,
                in_value,
                &mut out_value,
            )
        };
        if hr.0 == 0 {
            Ok(out_value)
        } else {
            Err(hr.0)
        }
    }

    pub fn supports_mic_algorithm(&self, endpoint_id: &str) -> bool {
        matches!(
            self.service_command_int_with_index(endpoint_id, CMD_QUERY_SUPPORT, 0, 0),
            Ok(value) if value != 0
        )
    }

    pub fn supports_call_noise_reduction(&self, endpoint_id: &str) -> bool {
        matches!(
            self.service_command_int_with_index(endpoint_id, CMD_CALL_NOISE_SUPPORT, 0, 0),
            Ok(value) if value != 0
        )
    }

    pub fn try_get_call_noise_reduction(&self, endpoint_id: &str) -> Option<bool> {
        self.service_command_int_with_index(endpoint_id, CMD_CALL_NOISE_GET, 0, 0)
            .ok()
            .map(|raw| raw != 0)
    }

    pub fn try_set_call_noise_reduction(&self, endpoint_id: &str, enabled: bool) -> bool {
        let command = call_noise_set_command(enabled);
        self.service_command_int_with_index(
            endpoint_id,
            command.command,
            command.index,
            command.in_value,
        )
        .is_ok()
    }

    pub fn try_get_scene(&self, endpoint_id: &str) -> Option<MicrophoneScene> {
        let raw = self
            .service_command_int_with_index(endpoint_id, CMD_GET_SCENE, 0, 0)
            .ok()?;
        scene_from_realtek_raw(raw)
    }

    pub fn try_set_scene(&self, endpoint_id: &str, scene: MicrophoneScene) -> bool {
        let command = scene_set_command(scene);
        self.service_command_int_with_index(
            endpoint_id,
            command.command,
            command.index,
            command.in_value,
        )
        .is_ok()
    }

    pub fn send_post_switch_best_effort(&self, endpoint_id: &str, scene: MicrophoneScene) {
        let command = post_switch_int_command(scene);
        let _ = self.service_command_int_with_index(
            endpoint_id,
            command.command,
            command.index,
            command.in_value,
        );
    }
}

pub fn open_realtek_service() -> Option<RealtekServiceClient> {
    RealtekServiceClient::open()
}

pub fn is_realtek_service_registered() -> bool {
    let path = format!(r"SOFTWARE\Classes\CLSID\{SERVICE_CLSID_TEXT}");
    RegKey::open_read(HKEY_LOCAL_MACHINE, &path).is_ok()
}

fn realtek_candidate_endpoint_ids() -> Vec<String> {
    let mut ids = Vec::new();
    for (device_id, registry_id) in active_capture_endpoints() {
        let fx_path = format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{registry_id}\FxProperties"
        );
        let Ok(fx) = RegKey::open_read(HKEY_LOCAL_MACHINE, &fx_path) else {
            continue;
        };
        let mut matched = false;
        for name in fx.subkeys() {
            if parse_guid(&name).is_none() {
                continue;
            }
            for scope in ["User", "Default", "Volatile"] {
                let Ok(key) = fx.open_subkey(&format!(r"{name}\{scope}"), KEY_READ) else {
                    continue;
                };
                if key.read_dword(SCENE_VALUE_NAME).is_some() {
                    ids.push(device_id.clone());
                    matched = true;
                    break;
                }
            }
            if matched {
                break;
            }
        }
    }
    ids
}

/// Active capture endpoints with both the full Core Audio ID and the registry
/// key ID (the trailing `{...}` segment).
fn active_capture_endpoints() -> Vec<(String, String)> {
    let mut ids = Vec::new();
    let Ok(enumerator) = DeviceEnumerator::create() else {
        return ids;
    };
    let Ok(collection) =
        enumerator.enum_audio_endpoints(DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE)
    else {
        return ids;
    };
    for device in collection.devices() {
        let Ok(device_id) = device.id() else {
            continue;
        };
        if device_id.is_empty() {
            continue;
        }
        let registry_id = device_id
            .rfind('{')
            .map(|start| device_id[start..].to_string())
            .unwrap_or_else(|| device_id.clone());
        ids.push((device_id, registry_id));
    }
    ids
}

fn probe_realtek_support() -> bool {
    if !is_realtek_service_registered() {
        return false;
    }
    let endpoints = realtek_candidate_endpoint_ids();
    if endpoints.is_empty() {
        return false;
    }
    let Some(client) = RealtekServiceClient::open() else {
        return false;
    };
    endpoints.iter().any(|endpoint_id| {
        client.supports_mic_algorithm(endpoint_id) && client.try_get_scene(endpoint_id).is_some()
    })
}

fn read_realtek() -> Option<MicrophoneScene> {
    let client = RealtekServiceClient::open()?;
    for endpoint_id in realtek_candidate_endpoint_ids() {
        if let Some(scene) = client.try_get_scene(&endpoint_id) {
            return Some(scene);
        }
    }
    None
}

fn write_realtek(scene: MicrophoneScene) -> MicrophoneWriteStatus {
    let Some(client) = RealtekServiceClient::open() else {
        return MicrophoneWriteStatus::Failed;
    };
    let mut found_supported = false;
    for endpoint_id in realtek_candidate_endpoint_ids() {
        if !client.supports_mic_algorithm(&endpoint_id) {
            continue;
        }
        found_supported = true;
        if !client.try_set_scene(&endpoint_id, scene) {
            continue;
        }
        match client.try_get_scene(&endpoint_id) {
            Some(readback) if readback == scene => {
                client.send_post_switch_best_effort(&endpoint_id, scene);
                return MicrophoneWriteStatus::Applied;
            }
            _ => return MicrophoneWriteStatus::Failed,
        }
    }
    if found_supported {
        MicrophoneWriteStatus::Failed
    } else {
        MicrophoneWriteStatus::Unsupported
    }
}

// ---------------------------------------------------------------------------
// Backend state, probing and read/write entry points
// ---------------------------------------------------------------------------

struct ControllerState {
    cached_backend: MicrophoneBackendKind,
    last_false_probe_tick: i64,
    probe_in_flight: bool,
    probe_started_tick: i64,
    active_probe_id: u32,
    in_flight_probe_id: u32,
    stuck_probe_count: u32,
}

impl ControllerState {
    fn new() -> Self {
        Self {
            cached_backend: MicrophoneBackendKind::None,
            last_false_probe_tick: 0,
            probe_in_flight: false,
            probe_started_tick: 0,
            active_probe_id: 0,
            in_flight_probe_id: 0,
            stuck_probe_count: 0,
        }
    }
}

struct SceneState {
    cached_scene: i32,
    scene_version: u64,
}

impl SceneState {
    fn new() -> Self {
        Self {
            cached_scene: -1,
            scene_version: 0,
        }
    }
}

fn state_lock() -> MutexGuard<'static, ControllerState> {
    static STATE: OnceLock<Mutex<ControllerState>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(ControllerState::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn scene_lock() -> MutexGuard<'static, SceneState> {
    static SCENE: OnceLock<Mutex<SceneState>> = OnceLock::new();
    SCENE
        .get_or_init(|| Mutex::new(SceneState::new()))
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

pub fn cached_scene() -> Option<MicrophoneScene> {
    let state = scene_lock();
    MicrophoneScene::from_raw(state.cached_scene)
}

pub fn cached_backend() -> MicrophoneBackendKind {
    state_lock().cached_backend
}

pub fn active_backend() -> MicrophoneBackendKind {
    resolve_backend(0)
}

pub fn is_available() -> bool {
    resolve_backend(0) != MicrophoneBackendKind::None
}

pub fn is_available_cached() -> bool {
    if cached_backend() != MicrophoneBackendKind::None {
        return true;
    }
    start_background_probe_if_needed();
    false
}

pub fn start_background_probe_if_needed() {
    if cached_backend() != MicrophoneBackendKind::None {
        return;
    }
    let now = tick_count();
    let probe_id;
    {
        let mut state = state_lock();
        if state.cached_backend != MicrophoneBackendKind::None {
            return;
        }
        if state.last_false_probe_tick != 0
            && now - state.last_false_probe_tick < FALSE_PROBE_COOLDOWN_MILLISECONDS
        {
            return;
        }
        if state.probe_in_flight {
            if !should_allow_background_probe_retry(
                state.probe_started_tick,
                now,
                state.stuck_probe_count,
            ) {
                return;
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
        let _ = resolve_backend(probe_id);
        let mut state = state_lock();
        if probe_id == state.in_flight_probe_id {
            state.probe_in_flight = false;
            state.probe_started_tick = 0;
            state.stuck_probe_count = 0;
        }
    });
}

pub fn probe_diagnostics_summary() -> String {
    probe_for_self_test().detail
}

fn dword_flag(value: bool) -> &'static str {
    if value {
        "ok"
    } else {
        "no"
    }
}

/// Fresh synchronous probe for the self-test: ignores the failure cooldown,
/// supersedes any stalled background probe, and keeps the reported backend
/// aligned with the cache that read/write actually use.
pub fn probe_for_self_test() -> MicrophoneSelfTestProbe {
    {
        let mut state = state_lock();
        state.active_probe_id = state.active_probe_id.wrapping_add(1);
    }

    let realtek = probe_realtek_support();
    let (elevoc_supported, elevoc_summary) = senary::probe_diagnostics();
    let (prop_supported, prop_summary) = senary_property_store::probe_diagnostics();
    let (forte_supported, forte_summary) = forte::probe_diagnostics();
    let fresh = resolve_backend_priority(
        realtek,
        elevoc_supported,
        prop_supported,
        forte_supported,
    );
    let mut detail = format!(
        "realtek={}; elevoc=({elevoc_summary}); senaryProps=({prop_summary}); fortemedia=({forte_summary})",
        dword_flag(realtek)
    );

    let effective;
    {
        let mut state = state_lock();
        let cached = state.cached_backend;
        let (reconciled, replace_cache) = reconcile_self_test_backend(cached, fresh);
        effective = reconciled;
        if replace_cache {
            state.cached_backend = fresh;
            state.last_false_probe_tick = 0;
        } else if fresh == MicrophoneBackendKind::None {
            state.last_false_probe_tick = tick_count();
            if cached != MicrophoneBackendKind::None {
                detail = format!(
                    "cached={} (re-probe failed); {detail}",
                    backend_display_name(cached)
                );
            }
        }
    }

    MicrophoneSelfTestProbe {
        backend: effective,
        detail,
    }
}

fn probe_backends() -> MicrophoneBackendKind {
    if probe_realtek_support() {
        MicrophoneBackendKind::RealtekCom
    } else if senary::is_supported() {
        MicrophoneBackendKind::SenaryElevocRpc
    } else if senary_property_store::is_supported() {
        MicrophoneBackendKind::SenaryPropertyStore
    } else if forte::is_supported() {
        MicrophoneBackendKind::ForteMediaRpc
    } else {
        MicrophoneBackendKind::None
    }
}

fn resolve_backend(probe_id: u32) -> MicrophoneBackendKind {
    {
        let state = state_lock();
        if state.cached_backend != MicrophoneBackendKind::None {
            return state.cached_backend;
        }
        if state.last_false_probe_tick != 0
            && tick_count() - state.last_false_probe_tick < FALSE_PROBE_COOLDOWN_MILLISECONDS
        {
            return MicrophoneBackendKind::None;
        }
    }

    let detected = probe_backends();
    let now = tick_count();
    let mut state = state_lock();
    let cached = state.cached_backend;
    let active_probe_id = state.active_probe_id;
    if cached != MicrophoneBackendKind::None {
        cached
    } else if !should_accept_probe_result(probe_id, active_probe_id, cached) {
        cached
    } else if detected != MicrophoneBackendKind::None {
        state.cached_backend = detected;
        state.last_false_probe_tick = 0;
        detected
    } else {
        state.last_false_probe_tick = now;
        MicrophoneBackendKind::None
    }
}

pub fn can_commit_read(captured_version: u64, current_version: u64) -> bool {
    captured_version == current_version
}

pub fn commit_applied_write(scene: MicrophoneScene) {
    let mut state = scene_lock();
    state.cached_scene = scene.raw();
    state.scene_version = state.scene_version.wrapping_add(1);
}

/// The mode reported by the active microphone backend.
pub fn read() -> Option<MicrophoneScene> {
    if READ_IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return cached_scene();
    }
    let _guard = ReadGuard;

    let version_before = scene_lock().scene_version;
    let backend = resolve_backend(0);
    let scene = match backend {
        MicrophoneBackendKind::RealtekCom => read_realtek(),
        MicrophoneBackendKind::SenaryElevocRpc => senary::read_scene(),
        MicrophoneBackendKind::SenaryPropertyStore => senary_property_store::read_scene(),
        MicrophoneBackendKind::ForteMediaRpc => forte::read_scene(),
        MicrophoneBackendKind::None => None,
    };

    let mut state = scene_lock();
    if !can_commit_read(version_before, state.scene_version) {
        return MicrophoneScene::from_raw(state.cached_scene);
    }
    state.cached_scene = scene.map(MicrophoneScene::raw).unwrap_or(-1);
    scene
}

/// Attempts a direct write in the current process security context.
pub fn write_direct(scene: MicrophoneScene) -> MicrophoneWriteStatus {
    let backend = resolve_backend(0);
    let status = match backend {
        MicrophoneBackendKind::RealtekCom => write_realtek(scene),
        MicrophoneBackendKind::SenaryElevocRpc => senary::write_scene(scene),
        MicrophoneBackendKind::SenaryPropertyStore => senary_property_store::write_scene(scene),
        MicrophoneBackendKind::ForteMediaRpc => forte::write_scene(scene),
        MicrophoneBackendKind::None => MicrophoneWriteStatus::Unsupported,
    };
    if status == MicrophoneWriteStatus::Applied {
        commit_applied_write(scene);
    }
    status
}

/// Convenience wrapper returning true only when the write was applied and verified.
pub fn write(scene: MicrophoneScene) -> bool {
    write_direct(scene) == MicrophoneWriteStatus::Applied
}

pub mod senary_property_store {
    use super::*;

    pub const SENARY_FORMAT_ID: GUID =
        GUID::from_u128(0x0664584f_180d_7e4a_5a33_58e820ef7d3e);
    pub const ENDPOINT_TYPE_FORMAT_ID: GUID =
        GUID::from_u128(0xeae55ec0_b6b2_4066_afdc_9d1659cd0210);

    pub const PID_ENABLE_BASE: u32 = 0;
    pub const PID_ENABLE_STRENGTH: u32 = 10;
    pub const PID_ENABLE_STATE: u32 = 11;
    pub const PID_PICKUP_MODE: u32 = 30;
    pub const PID_ENDPOINT_TYPE: u32 = 0;
    pub const ENDPOINT_TYPE_HEADSET_35MM: u32 = 2;

    pub const KEY_ENDPOINT_TYPE: PropertyKey =
        PropertyKey::new(ENDPOINT_TYPE_FORMAT_ID, PID_ENDPOINT_TYPE);

    pub fn key(property_id: u32) -> PropertyKey {
        PropertyKey::new(SENARY_FORMAT_ID, property_id)
    }

    /// Decodes Senary PID 11 and PID 30 values into a pickup mode.
    pub fn decode_scene(pid11: u32, pid30: u32) -> Option<MicrophoneScene> {
        if pid11 == 0 {
            return Some(MicrophoneScene::Ambient);
        }
        match pid30 {
            0 => Some(MicrophoneScene::Group),
            1 => Some(MicrophoneScene::Single),
            _ => None,
        }
    }

    /// Maps the requested scene to the effective scene for the target endpoint:
    /// on a 3.5 mm headset microphone, Group degrades to Single.
    pub fn effective_scene(scene: MicrophoneScene, is_headset_35mm: bool) -> MicrophoneScene {
        if is_headset_35mm && scene == MicrophoneScene::Group {
            MicrophoneScene::Single
        } else {
            scene
        }
    }

    /// PID 0 and PID 10 are optional companion enable keys.
    pub fn is_optional_enable_key(property_id: u32) -> bool {
        property_id == PID_ENABLE_BASE || property_id == PID_ENABLE_STRENGTH
    }

    /// Returns the ordered `(PID, value)` writes required to switch a Senary
    /// endpoint: enable group (PID 11, 0, 10) first, followed by pickup mode
    /// (PID 30).
    pub fn encode_values(scene: MicrophoneScene, is_headset_35mm: bool) -> Vec<(u32, u32)> {
        let effective = effective_scene(scene, is_headset_35mm);
        let enable = effective != MicrophoneScene::Ambient;
        vec![
            (PID_ENABLE_STATE, if enable { 2 } else { 0 }),
            (PID_ENABLE_BASE, if enable { 1 } else { 0 }),
            (PID_ENABLE_STRENGTH, if enable { 25 } else { 0 }),
            (
                PID_PICKUP_MODE,
                if effective == MicrophoneScene::Single {
                    1
                } else {
                    0
                },
            ),
        ]
    }

    pub fn enumerate_targets() -> Vec<(String, bool)> {
        let mut targets = Vec::new();
        let Ok(enumerator) = DeviceEnumerator::create() else {
            return targets;
        };
        let Ok(collection) =
            enumerator.enum_audio_endpoints(DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE)
        else {
            return targets;
        };
        for device in collection.devices() {
            let Ok(device_id) = device.id() else {
                continue;
            };
            if device_id.is_empty() {
                continue;
            }
            let Ok(store) = device.open_property_store(STGM_READ_VALUE) else {
                continue;
            };
            if store.read_u32(key(PID_ENABLE_STATE)).is_none()
                || store.read_u32(key(PID_PICKUP_MODE)).is_none()
            {
                continue;
            }
            let is_headset_35mm =
                store.read_u32(KEY_ENDPOINT_TYPE) == Some(ENDPOINT_TYPE_HEADSET_35MM);
            targets.push((device_id, is_headset_35mm));
        }
        targets
    }

    pub fn probe_diagnostics() -> (bool, String) {
        let targets = enumerate_targets();
        let primary = targets.iter().filter(|(_, is_headset)| !*is_headset).count();
        if primary > 0 {
            return (
                true,
                format!(
                    "primary={primary}, headset35={}",
                    targets.len() - primary
                ),
            );
        }
        if !targets.is_empty() {
            return (
                false,
                format!(
                    "only 3.5mm headset matched (count={})",
                    targets.len()
                ),
            );
        }
        (false, "keys absent".to_string())
    }

    pub fn is_supported() -> bool {
        enumerate_targets()
            .iter()
            .any(|(_, is_headset)| !*is_headset)
    }

    pub fn try_read_scene(device_id: &str) -> Option<MicrophoneScene> {
        let enumerator = DeviceEnumerator::create().ok()?;
        let device = enumerator.device(device_id).ok()?;
        let store = device.open_property_store(STGM_READ_VALUE).ok()?;
        let pid11 = store.read_u32(key(PID_ENABLE_STATE))?;
        let pid30 = store.read_u32(key(PID_PICKUP_MODE))?;
        decode_scene(pid11, pid30)
    }

    pub fn read_scene() -> Option<MicrophoneScene> {
        for (device_id, is_headset) in enumerate_targets() {
            if is_headset {
                continue;
            }
            if let Some(scene) = try_read_scene(&device_id) {
                return Some(scene);
            }
        }
        None
    }

    struct OpenedStore {
        device_id: String,
        is_headset: bool,
        _device: crate::core_audio::AudioDevice,
        store: crate::core_audio::PropertyStore,
    }

    pub fn write_scene(scene: MicrophoneScene) -> MicrophoneWriteStatus {
        let targets = enumerate_targets();
        if !targets.iter().any(|(_, is_headset)| !*is_headset) {
            return MicrophoneWriteStatus::Unsupported;
        }

        let Ok(enumerator) = DeviceEnumerator::create() else {
            return MicrophoneWriteStatus::Failed;
        };
        let mut opened = Vec::new();
        for (device_id, is_headset) in targets {
            let Ok(device) = enumerator.device(&device_id) else {
                continue;
            };
            match device.open_property_store(STGM_READWRITE_VALUE) {
                Ok(store) => opened.push(OpenedStore {
                    device_id,
                    is_headset,
                    _device: device,
                    store,
                }),
                Err(hr) if hr == ERROR_ACCESS_DENIED_HR => {
                    return MicrophoneWriteStatus::NeedsElevation;
                }
                Err(_) => return MicrophoneWriteStatus::Failed,
            }
        }

        if !opened.iter().any(|entry| !entry.is_headset) {
            return MicrophoneWriteStatus::Unsupported;
        }

        let mut written_targets = Vec::new();
        for entry in &opened {
            for (property_id, value) in encode_values(scene, entry.is_headset) {
                let property_key = key(property_id);
                let optional = is_optional_enable_key(property_id);
                if optional {
                    match entry.store.value_exists(property_key) {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(hr) if hr == ERROR_ACCESS_DENIED_HR => {
                            return MicrophoneWriteStatus::NeedsElevation;
                        }
                        Err(_) => continue,
                    }
                }

                let variant = PropVariant::from_u32(value);
                match entry.store.set_value(property_key, &variant) {
                    Ok(()) => {}
                    Err(hr) if hr == ERROR_ACCESS_DENIED_HR => {
                        return MicrophoneWriteStatus::NeedsElevation;
                    }
                    Err(_) if optional => continue,
                    Err(_) => return MicrophoneWriteStatus::Failed,
                }
            }

            match entry.store.commit() {
                Ok(()) => {}
                Err(hr) if hr == ERROR_ACCESS_DENIED_HR => {
                    return MicrophoneWriteStatus::NeedsElevation;
                }
                Err(_) => return MicrophoneWriteStatus::Failed,
            }

            written_targets.push((entry.device_id.clone(), entry.is_headset));
        }
        drop(opened);

        for (device_id, is_headset) in written_targets {
            let expected = effective_scene(scene, is_headset);
            match try_read_scene(&device_id) {
                Some(actual) if actual == expected => {}
                _ => return MicrophoneWriteStatus::Failed,
            }
        }

        MicrophoneWriteStatus::Applied
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn realtek_vtable_slots_follow_dual_interface_layout() {
        let slot = size_of::<usize>();
        assert_eq!(offset_of!(RtkAudUServiceVtbl, allow_access), 7 * slot);
        assert_eq!(
            offset_of!(RtkAudUServiceVtbl, service_command_with_index),
            8 * slot
        );
        assert_eq!(
            offset_of!(RtkAudUServiceVtbl, service_command_int_with_index),
            9 * slot
        );
    }

    #[test]
    fn realtek_command_constants_match_csharp() {
        assert_eq!(ACCESS_CODE, 0x9C6BE2);
        assert_eq!(CMD_QUERY_SUPPORT, 0x10000220);
        assert_eq!(CMD_GET_SCENE, 0x10000222);
        assert_eq!(CMD_SET_SCENE, 0x10000223);
        assert_eq!(CMD_CALL_NOISE_SUPPORT, 0x10000225);
        assert_eq!(CMD_CALL_NOISE_GET, 0x10000226);
        assert_eq!(CMD_CALL_NOISE_SET, 0x10000227);
        assert_eq!(CMD_POST_GROUP, 0x10000229);
        assert_eq!(CMD_POST_OTHER, 0x1000022B);
        assert_eq!(CLSCTX_LOCAL_SERVER_VALUE, 4);
        assert_eq!(
            SERVICE_CLSID,
            parse_guid("{615AC66B-72C3-4DEB-8F22-19B372142787}").unwrap()
        );
        assert_eq!(
            SERVICE_IID,
            parse_guid("5FF6484C-1BC1-49E6-B61F-A207D656CBDC").unwrap()
        );
    }

    #[test]
    fn realtek_scene_values_only_accept_known_modes() {
        assert_eq!(scene_from_realtek_raw(2), Some(MicrophoneScene::Single));
        assert_eq!(scene_from_realtek_raw(3), Some(MicrophoneScene::Group));
        assert_eq!(scene_from_realtek_raw(19), Some(MicrophoneScene::Ambient));
        for raw in [-1, 0, 1, 4, 18, 20, 100] {
            assert_eq!(scene_from_realtek_raw(raw), None);
        }
    }

    #[test]
    fn post_switch_command_matches_scene() {
        assert_eq!(post_switch_command(MicrophoneScene::Group), CMD_POST_GROUP);
        assert_eq!(post_switch_command(MicrophoneScene::Single), CMD_POST_OTHER);
        assert_eq!(post_switch_command(MicrophoneScene::Ambient), CMD_POST_OTHER);
    }

    #[test]
    fn realtek_int_command_packing() {
        assert_eq!(
            scene_set_command(MicrophoneScene::Single),
            RealtekIntCommand {
                command: CMD_SET_SCENE,
                index: 0,
                in_value: 2,
            }
        );
        assert_eq!(
            scene_set_command(MicrophoneScene::Group),
            RealtekIntCommand {
                command: CMD_SET_SCENE,
                index: 0,
                in_value: 3,
            }
        );
        assert_eq!(
            scene_set_command(MicrophoneScene::Ambient),
            RealtekIntCommand {
                command: CMD_SET_SCENE,
                index: 0,
                in_value: 19,
            }
        );
        assert_eq!(
            call_noise_set_command(true),
            RealtekIntCommand {
                command: CMD_CALL_NOISE_SET,
                index: 0,
                in_value: 1,
            }
        );
        assert_eq!(
            call_noise_set_command(false),
            RealtekIntCommand {
                command: CMD_CALL_NOISE_SET,
                index: 0,
                in_value: 0,
            }
        );
        assert_eq!(
            post_switch_int_command(MicrophoneScene::Group),
            RealtekIntCommand {
                command: CMD_POST_GROUP,
                index: 1,
                in_value: 0,
            }
        );
        assert_eq!(
            post_switch_int_command(MicrophoneScene::Single),
            RealtekIntCommand {
                command: CMD_POST_OTHER,
                index: 1,
                in_value: 0,
            }
        );
    }

    #[test]
    fn backend_priority_order_is_realtek_then_elevoc_then_senary_then_forte() {
        assert_eq!(
            resolve_backend_priority(true, true, true, true),
            MicrophoneBackendKind::RealtekCom
        );
        assert_eq!(
            resolve_backend_priority(false, true, true, true),
            MicrophoneBackendKind::SenaryElevocRpc
        );
        assert_eq!(
            resolve_backend_priority(false, false, true, true),
            MicrophoneBackendKind::SenaryPropertyStore
        );
        assert_eq!(
            resolve_backend_priority(false, false, false, true),
            MicrophoneBackendKind::ForteMediaRpc
        );
        assert_eq!(
            resolve_backend_priority(false, false, false, false),
            MicrophoneBackendKind::None
        );
    }

    #[test]
    fn self_test_reconcile_keeps_higher_priority_cached_backend() {
        use MicrophoneBackendKind::*;
        assert_eq!(reconcile_self_test_backend(None, RealtekCom), (RealtekCom, true));
        assert_eq!(reconcile_self_test_backend(None, None), (None, false));
        assert_eq!(
            reconcile_self_test_backend(RealtekCom, RealtekCom),
            (RealtekCom, false)
        );
        assert_eq!(
            reconcile_self_test_backend(RealtekCom, SenaryElevocRpc),
            (RealtekCom, false)
        );
        assert_eq!(
            reconcile_self_test_backend(SenaryElevocRpc, RealtekCom),
            (RealtekCom, true)
        );
        assert_eq!(
            reconcile_self_test_backend(ForteMediaRpc, SenaryPropertyStore),
            (SenaryPropertyStore, true)
        );
        assert_eq!(
            reconcile_self_test_backend(RealtekCom, None),
            (RealtekCom, false)
        );
    }

    #[test]
    fn probe_acceptance_and_retry_rules() {
        use MicrophoneBackendKind::*;
        assert!(should_accept_probe_result(0, 7, None));
        assert!(should_accept_probe_result(7, 7, None));
        assert!(!should_accept_probe_result(6, 7, None));
        assert!(!should_accept_probe_result(0, 7, RealtekCom));
        assert!(!should_accept_probe_result(7, 7, RealtekCom));

        assert!(!should_allow_background_probe_retry(0, 20_000, 0));
        assert!(!should_allow_background_probe_retry(1, 15_000, 0));
        assert!(should_allow_background_probe_retry(1_000, 16_000, 0));
        assert!(should_allow_background_probe_retry(1_000, 16_000, 1));
        assert!(!should_allow_background_probe_retry(1_000, 16_000, 2));
    }

    #[test]
    fn backend_display_names_match_csharp() {
        assert_eq!(backend_display_name(MicrophoneBackendKind::RealtekCom), "Realtek COM");
        assert_eq!(
            backend_display_name(MicrophoneBackendKind::SenaryElevocRpc),
            "Senary Elevoc RPC"
        );
        assert_eq!(
            backend_display_name(MicrophoneBackendKind::SenaryPropertyStore),
            "Senary PropertyStore"
        );
        assert_eq!(
            backend_display_name(MicrophoneBackendKind::ForteMediaRpc),
            "ForteMedia RPC"
        );
        assert_eq!(backend_display_name(MicrophoneBackendKind::None), "none");
    }

    #[test]
    fn senary_property_store_scene_decoding() {
        use senary_property_store::*;
        assert_eq!(decode_scene(0, 0), Some(MicrophoneScene::Ambient));
        assert_eq!(decode_scene(0, 1), Some(MicrophoneScene::Ambient));
        assert_eq!(decode_scene(0, 99), Some(MicrophoneScene::Ambient));
        assert_eq!(decode_scene(2, 0), Some(MicrophoneScene::Group));
        assert_eq!(decode_scene(2, 1), Some(MicrophoneScene::Single));
        assert_eq!(decode_scene(2, 2), None);
        assert_eq!(decode_scene(1, 30), None);
    }

    #[test]
    fn senary_property_store_effective_scene_degrades_group_on_headset() {
        use senary_property_store::*;
        assert_eq!(
            effective_scene(MicrophoneScene::Group, true),
            MicrophoneScene::Single
        );
        assert_eq!(
            effective_scene(MicrophoneScene::Group, false),
            MicrophoneScene::Group
        );
        assert_eq!(
            effective_scene(MicrophoneScene::Single, true),
            MicrophoneScene::Single
        );
        assert_eq!(
            effective_scene(MicrophoneScene::Ambient, true),
            MicrophoneScene::Ambient
        );
    }

    #[test]
    fn senary_property_store_write_order_and_values() {
        use senary_property_store::*;
        assert_eq!(
            encode_values(MicrophoneScene::Single, false),
            vec![(11, 2), (0, 1), (10, 25), (30, 1)]
        );
        assert_eq!(
            encode_values(MicrophoneScene::Group, false),
            vec![(11, 2), (0, 1), (10, 25), (30, 0)]
        );
        assert_eq!(
            encode_values(MicrophoneScene::Ambient, false),
            vec![(11, 0), (0, 0), (10, 0), (30, 0)]
        );
        assert_eq!(
            encode_values(MicrophoneScene::Group, true),
            vec![(11, 2), (0, 1), (10, 25), (30, 1)]
        );
        assert!(is_optional_enable_key(PID_ENABLE_BASE));
        assert!(is_optional_enable_key(PID_ENABLE_STRENGTH));
        assert!(!is_optional_enable_key(PID_ENABLE_STATE));
        assert!(!is_optional_enable_key(PID_PICKUP_MODE));
    }

    #[test]
    fn senary_property_store_keys_match_fmtids() {
        use senary_property_store::*;
        assert_eq!(
            KEY_ENDPOINT_TYPE,
            PropertyKey::new(
                parse_guid("eae55ec0-b6b2-4066-afdc-9d1659cd0210").unwrap(),
                0
            )
        );
        assert_eq!(
            key(PID_ENABLE_STATE),
            PropertyKey::new(
                parse_guid("0664584f-180d-7e4a-5a33-58e820ef7d3e").unwrap(),
                11
            )
        );
    }
}

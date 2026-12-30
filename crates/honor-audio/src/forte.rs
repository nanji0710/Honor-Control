//! ForteMedia microphone pickup zones over the dynamic `FMAPOService` local RPC
//! endpoint (interface `944be8cf-bd2b-46e4-90a9-2b947b152a6d` v1.0), ported
//! from `Hardware/ForteMediaRpc.cs`.
//!
//! Unlike Elevoc, the binding is resolved through the RPC Endpoint Mapper
//! (`RpcEpResolveBinding`) and requests pass the default capture endpoint's
//! `PKEY_AudioEndpoint_GUID` (`{xxxxxxxx-...}`) rather than the full MMDevice
//! ID. Every call stays in user mode and never restarts `FMAPOService`.

use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::core_audio::{
    DeviceEnumerator, DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE,
    KEY_AUDIO_ENDPOINT_FORM_FACTOR, KEY_AUDIO_ENDPOINT_GUID, KEY_DEVICE_ENUMERATOR_NAME,
    ROLE_MULTIMEDIA, STGM_READ_VALUE,
};
use crate::local_rpc::{self, NdrStringError, RpcBinding, RPC_ACCESS_DENIED, RPC_SUCCESS};
use crate::microphone::senary_property_store;
use crate::registry::RegKey;
use crate::service::{self, QueriedServiceStatus};
use crate::{MicrophoneScene, MicrophoneWriteStatus};

pub const REGISTRY_KEY_PATH: &str = r"SOFTWARE\Fortemedia";
pub const SERVICE_NAME: &str = "FMAPOService";
pub const INTERFACE_UUID: windows::core::GUID =
    windows::core::GUID::from_u128(0x944be8cf_bd2b_46e4_90a9_2b947b152a6d);
pub const INTERFACE_MAJOR_VERSION: u16 = 1;
pub const INTERFACE_MINOR_VERSION: u16 = 0;

pub const PROC_CONNECT: u32 = 0;
pub const PROC_DISCONNECT: u32 = 1;
pub const PROC_SET_FUNCTION_STATUS: u32 = 5;
pub const PROC_GET_FUNCTION_STATUS: u32 = 6;

pub const FUNC_BEAMFORMING: u32 = 0;
pub const FUNC_NOISE_REDUCTION: u32 = 1;
pub const FUNC_BYPASS: u32 = 6;

pub const CONTEXT_HANDLE_LENGTH: usize = 20;
pub const CALL_TIMEOUT_MILLISECONDS: u32 = 2_000;
pub const MAX_RESPONSE_BYTES: usize = 4096;

const FORM_FACTOR_HEADSET: u32 = 5;
const EXTERNAL_ENUMERATORS: [&str; 3] = ["USB", "BTHENUM", "BTHHFENUM"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForteEncodeError {
    #[error("Context handle must be {CONTEXT_HANDLE_LENGTH} bytes.")]
    InvalidContextHandleLength,
    #[error(transparent)]
    Ndr(#[from] NdrStringError),
}

/// Decodes ForteMedia beamforming, noise-reduction and bypass flags into a
/// scene.
pub fn decode_scene(
    beamforming: bool,
    noise_reduction: bool,
    bypass: bool,
) -> Option<MicrophoneScene> {
    if bypass {
        return Some(MicrophoneScene::Ambient);
    }
    if noise_reduction && beamforming {
        return Some(MicrophoneScene::Single);
    }
    if noise_reduction && !beamforming {
        return Some(MicrophoneScene::Group);
    }
    None
}

/// Returns the ordered `SetFMFunctionStatus` calls matching HONOR PC Manager.
pub fn encode_set_calls(scene: MicrophoneScene) -> Vec<(u32, u32)> {
    match scene {
        MicrophoneScene::Single => vec![
            (FUNC_BYPASS, 0),
            (FUNC_BEAMFORMING, 1),
            (FUNC_NOISE_REDUCTION, 1),
        ],
        MicrophoneScene::Group => vec![
            (FUNC_BYPASS, 0),
            (FUNC_BEAMFORMING, 0),
            (FUNC_NOISE_REDUCTION, 1),
        ],
        MicrophoneScene::Ambient => vec![(FUNC_BYPASS, 1)],
    }
}

/// Encodes Proc 5 (`SetFMFunctionStatus`) request payload in NDR 2.0 layout.
pub fn encode_set_status_request(
    context_handle: &[u8],
    device_guid: &str,
    func_id: u32,
    enable: u32,
) -> Result<Vec<u8>, ForteEncodeError> {
    if context_handle.len() != CONTEXT_HANDLE_LENGTH {
        return Err(ForteEncodeError::InvalidContextHandleLength);
    }
    let encoded_id = local_rpc::encode_conformant_w_string(device_guid, None)?;
    let mut buffer = Vec::with_capacity(CONTEXT_HANDLE_LENGTH + encoded_id.len() + 8);
    buffer.extend_from_slice(context_handle);
    buffer.extend_from_slice(&encoded_id);
    buffer.extend_from_slice(&func_id.to_le_bytes());
    buffer.extend_from_slice(&enable.to_le_bytes());
    Ok(buffer)
}

/// Encodes Proc 6 (`GetFMFunctionStatus`) request payload in NDR 2.0 layout.
pub fn encode_get_status_request(
    context_handle: &[u8],
    device_guid: &str,
    func_id: u32,
) -> Result<Vec<u8>, ForteEncodeError> {
    if context_handle.len() != CONTEXT_HANDLE_LENGTH {
        return Err(ForteEncodeError::InvalidContextHandleLength);
    }
    let encoded_id = local_rpc::encode_conformant_w_string(device_guid, None)?;
    let mut buffer = Vec::with_capacity(CONTEXT_HANDLE_LENGTH + encoded_id.len() + 4);
    buffer.extend_from_slice(context_handle);
    buffer.extend_from_slice(&encoded_id);
    buffer.extend_from_slice(&func_id.to_le_bytes());
    Ok(buffer)
}

/// Decodes Proc 5 response (`int32 returnValue`; non-zero indicates success).
pub fn try_decode_set_status_response(payload: &[u8]) -> Option<i32> {
    let bytes: [u8; 4] = payload.get(..4)?.try_into().ok()?;
    Some(i32::from_le_bytes(bytes))
}

/// Decodes Proc 6 response (`uint32 status`, `int32 returnValue`).
pub fn try_decode_get_status_response(payload: &[u8]) -> Option<(bool, i32)> {
    if payload.len() < 8 {
        return None;
    }
    let enabled = u32::from_le_bytes(payload[0..4].try_into().ok()?) != 0;
    let return_value = i32::from_le_bytes(payload[4..8].try_into().ok()?);
    Some((enabled, return_value))
}

pub fn is_valid_context_handle(payload: &[u8]) -> bool {
    payload.len() >= CONTEXT_HANDLE_LENGTH
        && payload[..CONTEXT_HANDLE_LENGTH].iter().any(|&byte| byte != 0)
}

pub fn is_built_in_capture_endpoint(
    is_headset_35mm: bool,
    form_factor: Option<u32>,
    enumerator_name: Option<&str>,
) -> bool {
    if is_headset_35mm || form_factor == Some(FORM_FACTOR_HEADSET) {
        return false;
    }
    if let Some(name) = enumerator_name {
        if !name.trim().is_empty()
            && EXTERNAL_ENUMERATORS
                .iter()
                .any(|external| name.eq_ignore_ascii_case(external))
        {
            return false;
        }
    }
    true
}

fn service_running() -> (bool, String) {
    match service::query_service(SERVICE_NAME) {
        QueriedServiceStatus::Running => (true, "Running".to_string()),
        QueriedServiceStatus::NotRunning(state) => (false, state),
        QueriedServiceStatus::Absent => (false, "absent".to_string()),
        QueriedServiceStatus::QueryError(message) => (false, message),
    }
}

struct ForteSession {
    binding: RpcBinding,
    context: [u8; CONTEXT_HANDLE_LENGTH],
}

impl ForteSession {
    fn context_bytes(&self) -> &[u8] {
        &self.context
    }
}

impl Drop for ForteSession {
    fn drop(&mut self) {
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

fn try_open_session() -> Result<ForteSession, u32> {
    let binding = RpcBinding::open(
        None,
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
        return Err(RPC_SUCCESS);
    }

    let mut context = [0u8; CONTEXT_HANDLE_LENGTH];
    context.copy_from_slice(&connect_response[..CONTEXT_HANDLE_LENGTH]);
    Ok(ForteSession { binding, context })
}

fn try_get_flag(
    session: &ForteSession,
    endpoint_guid: &str,
    func_id: u32,
) -> Result<bool, u32> {
    let request = encode_get_status_request(session.context_bytes(), endpoint_guid, func_id)
        .map_err(|_| RPC_SUCCESS)?;
    let response = session.binding.call(
        INTERFACE_UUID,
        INTERFACE_MAJOR_VERSION,
        INTERFACE_MINOR_VERSION,
        PROC_GET_FUNCTION_STATUS,
        &request,
        MAX_RESPONSE_BYTES,
    )?;
    let (enabled, return_value) = try_decode_get_status_response(&response).ok_or(RPC_SUCCESS)?;
    if return_value == 0 {
        return Err(RPC_SUCCESS);
    }
    Ok(enabled)
}

fn try_read_flags(
    session: &ForteSession,
    endpoint_guid: &str,
) -> Result<(bool, bool, bool), u32> {
    let beamforming = try_get_flag(session, endpoint_guid, FUNC_BEAMFORMING)?;
    let noise_reduction = try_get_flag(session, endpoint_guid, FUNC_NOISE_REDUCTION)?;
    let bypass = try_get_flag(session, endpoint_guid, FUNC_BYPASS)?;
    Ok((beamforming, noise_reduction, bypass))
}

pub fn probe_diagnostics() -> (bool, String) {
    match RegKey::open_read(HKEY_LOCAL_MACHINE, REGISTRY_KEY_PATH) {
        Ok(_) => {}
        Err(code) if code == 2 => return (false, "key absent".to_string()),
        Err(code) => return (false, format!("probe error (Win32 error {code})")),
    }

    let (running, state) = service_running();
    if !running {
        return (false, format!("service={state}"));
    }

    let candidates = candidate_endpoint_guids();
    if candidates.is_empty() {
        return (false, "no built-in capture endpoint".to_string());
    }

    let session = match try_open_session() {
        Ok(session) => session,
        Err(status) => return (false, format!("connect failed (status {status})")),
    };

    let mut last_status = RPC_SUCCESS;
    for endpoint_guid in candidates {
        match try_read_flags(&session, &endpoint_guid) {
            Ok((beamforming, noise_reduction, bypass)) => {
                let scene = decode_scene(beamforming, noise_reduction, bypass);
                let scene_text = scene.map(MicrophoneScene::as_str).unwrap_or("custom");
                return (
                    true,
                    format!(
                        "ready (bf={beamforming}, nr={noise_reduction}, bypass={bypass}, scene={scene_text})"
                    ),
                );
            }
            Err(status) => last_status = status,
        }
    }

    (false, format!("query failed (status {last_status})"))
}

pub fn is_supported() -> bool {
    probe_diagnostics().0
}

pub fn read_scene() -> Option<MicrophoneScene> {
    let (running, _) = service_running();
    if !running {
        return None;
    }
    let candidates = candidate_endpoint_guids();
    if candidates.is_empty() {
        return None;
    }
    let session = try_open_session().ok()?;
    for endpoint_guid in candidates {
        if let Ok((beamforming, noise_reduction, bypass)) = try_read_flags(&session, &endpoint_guid) {
            return decode_scene(beamforming, noise_reduction, bypass);
        }
    }
    None
}

pub fn write_scene(scene: MicrophoneScene) -> MicrophoneWriteStatus {
    let calls = encode_set_calls(scene);
    if calls.is_empty() {
        return MicrophoneWriteStatus::Failed;
    }

    match RegKey::open_read(HKEY_LOCAL_MACHINE, REGISTRY_KEY_PATH) {
        Ok(_) => {}
        Err(code) if code == 2 => return MicrophoneWriteStatus::Unsupported,
        Err(_) => return MicrophoneWriteStatus::Failed,
    }

    let (running, _) = service_running();
    if !running {
        return MicrophoneWriteStatus::Failed;
    }

    let candidates = candidate_endpoint_guids();
    if candidates.is_empty() {
        return MicrophoneWriteStatus::Unsupported;
    }

    let session = match try_open_session() {
        Ok(session) => session,
        Err(_) => return MicrophoneWriteStatus::Failed,
    };

    let mut target_guid = None;
    for candidate in &candidates {
        if try_read_flags(&session, candidate).is_ok() {
            target_guid = Some(candidate.clone());
            break;
        }
    }
    let Some(target_guid) = target_guid else {
        return MicrophoneWriteStatus::Unsupported;
    };

    for (func_id, enable) in calls {
        let request = match encode_set_status_request(
            session.context_bytes(),
            &target_guid,
            func_id,
            enable,
        ) {
            Ok(request) => request,
            Err(_) => return MicrophoneWriteStatus::Failed,
        };
        let response = match session.binding.call(
            INTERFACE_UUID,
            INTERFACE_MAJOR_VERSION,
            INTERFACE_MINOR_VERSION,
            PROC_SET_FUNCTION_STATUS,
            &request,
            MAX_RESPONSE_BYTES,
        ) {
            Ok(response) => response,
            Err(_) => return MicrophoneWriteStatus::Failed,
        };
        match try_decode_set_status_response(&response) {
            Some(return_value) if return_value != 0 => {}
            _ => return MicrophoneWriteStatus::Failed,
        }
    }

    let Ok((beamforming, noise_reduction, bypass)) = try_read_flags(&session, &target_guid) else {
        return MicrophoneWriteStatus::Failed;
    };
    if decode_scene(beamforming, noise_reduction, bypass) != Some(scene) {
        return MicrophoneWriteStatus::Failed;
    }
    MicrophoneWriteStatus::Applied
}

fn candidate_endpoint_guids() -> Vec<String> {
    let mut results: Vec<(String, bool)> = Vec::new();
    let Ok(enumerator) = DeviceEnumerator::create() else {
        return Vec::new();
    };

    let default_id = enumerator
        .default_audio_endpoint(DATA_FLOW_CAPTURE, ROLE_MULTIMEDIA)
        .ok()
        .and_then(|device| device.id().ok());

    let Ok(collection) =
        enumerator.enum_audio_endpoints(DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE)
    else {
        return Vec::new();
    };

    for device in collection.devices() {
        let device_id = match device.id() {
            Ok(id) => id,
            Err(_) => continue,
        };
        let Ok(store) = device.open_property_store(STGM_READ_VALUE) else {
            continue;
        };
        let Some(guid) = store.read_string(KEY_AUDIO_ENDPOINT_GUID) else {
            continue;
        };
        if guid.trim().is_empty() {
            continue;
        }

        let endpoint_type = store.read_u32(senary_property_store::KEY_ENDPOINT_TYPE);
        let form_factor = store.read_u32(KEY_AUDIO_ENDPOINT_FORM_FACTOR);
        let enumerator_name = store.read_string(KEY_DEVICE_ENUMERATOR_NAME);
        let is_headset_35mm =
            endpoint_type == Some(senary_property_store::ENDPOINT_TYPE_HEADSET_35MM);

        if !is_built_in_capture_endpoint(is_headset_35mm, form_factor, enumerator_name.as_deref()) {
            continue;
        }

        let is_default = default_id
            .as_deref()
            .is_some_and(|default| default.eq_ignore_ascii_case(&device_id));
        if !results
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(&guid))
        {
            results.push((guid, is_default));
        }
    }

    // Stable sort keeps enumeration order among endpoints with the same flag.
    results.sort_by(|left, right| right.1.cmp(&left.1));
    results.into_iter().map(|(guid, _)| guid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_decoding_matches_csharp_truth_table() {
        assert_eq!(decode_scene(false, false, true), Some(MicrophoneScene::Ambient));
        assert_eq!(decode_scene(true, true, true), Some(MicrophoneScene::Ambient));
        assert_eq!(decode_scene(true, true, false), Some(MicrophoneScene::Single));
        assert_eq!(decode_scene(false, true, false), Some(MicrophoneScene::Group));
        assert_eq!(decode_scene(true, false, false), None);
        assert_eq!(decode_scene(false, false, false), None);
    }

    #[test]
    fn set_calls_match_pc_manager_order() {
        assert_eq!(
            encode_set_calls(MicrophoneScene::Single),
            vec![(6, 0), (0, 1), (1, 1)]
        );
        assert_eq!(
            encode_set_calls(MicrophoneScene::Group),
            vec![(6, 0), (0, 0), (1, 1)]
        );
        assert_eq!(encode_set_calls(MicrophoneScene::Ambient), vec![(6, 1)]);
    }

    #[test]
    fn set_status_request_golden_bytes() {
        let context: Vec<u8> = (1..=20).collect();
        let request = encode_set_status_request(&context, "dev", 5, 1).unwrap();
        assert_eq!(request.len(), 20 + 20 + 8);
        assert_eq!(&request[..20], &context[..]);
        // NDR FC_C_WSTRING for "dev": ActualCount=4, MaxCount=4.
        assert_eq!(
            &request[20..40],
            &[
                0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, b'd',
                0x00, b'e', 0x00, b'v', 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(&request[40..44], &5u32.to_le_bytes());
        assert_eq!(&request[44..48], &1u32.to_le_bytes());

        let too_small = encode_set_status_request(&context[..19], "dev", 5, 1);
        assert_eq!(too_small, Err(ForteEncodeError::InvalidContextHandleLength));
    }

    #[test]
    fn get_status_request_golden_bytes() {
        let context = [0xABu8; 20];
        let request = encode_get_status_request(&context, "g", 6).unwrap();
        assert_eq!(request.len(), 20 + 16 + 4);
        assert_eq!(&request[20..36], &{
            let mut expected = [0u8; 16];
            expected[0..4].copy_from_slice(&2u32.to_le_bytes());
            expected[8..12].copy_from_slice(&2u32.to_le_bytes());
            expected[12] = b'g';
            expected
        });
        assert_eq!(&request[36..40], &6u32.to_le_bytes());

        assert_eq!(
            encode_get_status_request(&context[..1], "g", 6),
            Err(ForteEncodeError::InvalidContextHandleLength)
        );
    }

    #[test]
    fn status_response_decoders() {
        assert_eq!(try_decode_set_status_response(&[]), None);
        assert_eq!(try_decode_set_status_response(&[0, 0, 0]), None);
        assert_eq!(try_decode_set_status_response(&1i32.to_le_bytes()), Some(1));
        assert_eq!(
            try_decode_set_status_response(&(-5i32).to_le_bytes()),
            Some(-5)
        );

        assert_eq!(try_decode_get_status_response(&[0u8; 7]), None);
        assert_eq!(
            try_decode_get_status_response(&[0, 0, 0, 0, 2, 0, 0, 0]),
            Some((false, 2))
        );
        assert_eq!(
            try_decode_get_status_response(&[1, 0, 0, 0, 0xFE, 0xFF, 0xFF, 0xFF]),
            Some((true, -2))
        );
    }

    #[test]
    fn context_handle_validation() {
        assert!(!is_valid_context_handle(&[0u8; 19]));
        assert!(!is_valid_context_handle(&[0u8; 20]));
        assert!(is_valid_context_handle(&[1u8; 20]));
        assert!(!is_valid_context_handle(&[1u8; 19]));
    }

    #[test]
    fn built_in_capture_endpoint_filters_external_devices() {
        assert!(!is_built_in_capture_endpoint(true, None, None));
        assert!(!is_built_in_capture_endpoint(false, Some(5), None));
        assert!(!is_built_in_capture_endpoint(false, None, Some("USB")));
        assert!(!is_built_in_capture_endpoint(false, None, Some("bthenum")));
        assert!(!is_built_in_capture_endpoint(
            false,
            None,
            Some("BTHHFENUM")
        ));
        assert!(is_built_in_capture_endpoint(false, Some(4), Some("HDAUDIO")));
        assert!(is_built_in_capture_endpoint(false, None, None));
        assert!(is_built_in_capture_endpoint(false, Some(1), Some("   ")));
    }
}

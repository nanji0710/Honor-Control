//! Senary/Elevoc microphone pickup zones over the `ElevocRpcEndpoint` local
//! RPC service (interface `6f761170-1054-4339-a573-063dd08c7e16` v4.0,
//! Proc 0 JSON), ported from `Hardware/SenaryElevocRpc.cs`.
//!
//! The request is an NDR 2.0 `FC_C_WSTRING` with the fixed `MaxCount 0x5000`
//! required by the server's `[size_is(20480)]` correlation check. The
//! protocol-level helpers are pure; the live entry points use [`RpcBinding`].

use serde::Serialize;

use crate::core_audio::{
    DeviceEnumerator, DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE, STGM_READ_VALUE,
};
use crate::local_rpc::{
    self, NdrStringError, RpcBinding, DEFAULT_MAX_RESPONSE_BYTES, RPC_ACCESS_DENIED, RPC_SUCCESS,
};
use crate::microphone::senary_property_store;
use crate::registry::RegKey;
use crate::{MicrophoneScene, MicrophoneWriteStatus};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_READ};

pub const SOUND_CLASS_KEY_PATH: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e96c-e325-11ce-bfc1-08002be10318}";
pub const ENDPOINT_NAME: &str = "ElevocRpcEndpoint";
pub const INTERFACE_UUID: windows::core::GUID =
    windows::core::GUID::from_u128(0x6f761170_1054_4339_a573_063dd08c7e16);
pub const INTERFACE_MAJOR_VERSION: u16 = 4;
pub const INTERFACE_MINOR_VERSION: u16 = 0;
pub const CALL_TIMEOUT_MILLISECONDS: u32 = 2_000;
/// 20480 `wchar_t`: `[size_is(20480)]` server correlation requirement.
pub const MAX_STRING_CHARS: u32 = 0x5000;
pub const MAX_RESPONSE_BYTES: usize = DEFAULT_MAX_RESPONSE_BYTES;

const ALGO_TYPE_VALUE_NAME: &str = "APOAlgoType";

#[derive(Serialize)]
struct GetFunctionsByEndpointRequest<'a> {
    request: &'static str,
    endpoint: &'a str,
}

#[derive(Serialize)]
struct GetModeRequest<'a> {
    request: &'static str,
    link: &'static str,
    endpoint: &'a str,
}

#[derive(Serialize)]
struct SetModeRequest<'a> {
    request: &'static str,
    link: &'static str,
    mode: &'static str,
    #[serde(rename = "CALLER")]
    caller: &'static str,
    endpoint: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JsonRpcError {
    #[error("RPC call failed with status {0}")]
    Rpc(u32),
    #[error("could not encode request: {0}")]
    Encode(String),
    #[error("could not decode response string")]
    Decode,
}

impl JsonRpcError {
    pub fn status(&self) -> u32 {
        match self {
            Self::Rpc(status) => *status,
            _ => 0,
        }
    }
}

pub fn build_get_functions_request(endpoint_id: &str) -> String {
    serde_json::to_string(&GetFunctionsByEndpointRequest {
        request: "GetFunctionsByEndpoint",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

pub fn build_get_mode_request(endpoint_id: &str) -> String {
    serde_json::to_string(&GetModeRequest {
        request: "GetMode",
        link: "app_uplink",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

pub fn build_set_mode_request(endpoint_id: &str, scene: MicrophoneScene) -> String {
    serde_json::to_string(&SetModeRequest {
        request: "SetMode",
        link: "uplink",
        mode: scene_to_mode_name(scene),
        caller: "SDK",
        endpoint: endpoint_id,
    })
    .unwrap_or_default()
}

pub fn scene_to_mode_name(scene: MicrophoneScene) -> &'static str {
    match scene {
        MicrophoneScene::Single => "private",
        MicrophoneScene::Group => "shared",
        MicrophoneScene::Ambient => "environmental",
    }
}

pub fn is_known_elevoc_mode(mode: &str) -> bool {
    matches!(
        mode,
        "environmental" | "shared" | "private" | "special" | "voiceid"
    )
}

pub fn mode_name_to_scene(mode: &str) -> Option<MicrophoneScene> {
    match mode {
        "private" => Some(MicrophoneScene::Single),
        "shared" => Some(MicrophoneScene::Group),
        "environmental" => Some(MicrophoneScene::Ambient),
        _ => None,
    }
}

fn parse_content_object(value: &serde_json::Value) -> Option<&serde_json::Map<String, serde_json::Value>> {
    value
        .as_object()?
        .get("Content")?
        .as_object()
}

pub fn try_parse_supports_uplink(json: Option<&str>) -> bool {
    let Some(text) = json else {
        return false;
    };
    if text.trim().is_empty() {
        return false;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    let Some(content) = parse_content_object(&value) else {
        return false;
    };
    let Some(functions) = content.get("supported_functions").and_then(|v| v.as_array()) else {
        return false;
    };
    functions
        .iter()
        .any(|item| item.as_str().is_some_and(|name| name.eq_ignore_ascii_case("uplink")))
}

/// Parses `Content.mode` when it is any mode recognized by Elevoc (including
/// `special` and `voiceid`, which are valid active states even though they do
/// not map to one of the three UI radio buttons).
pub fn try_parse_known_mode(json: Option<&str>) -> Option<String> {
    let text = json?;
    if text.trim().is_empty() {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let content = parse_content_object(&value)?;
    let mode = content.get("mode")?.as_str()?;
    if !is_known_elevoc_mode(mode) {
        return None;
    }
    Some(mode.to_string())
}

pub fn try_parse_mode(json: Option<&str>) -> Option<MicrophoneScene> {
    let mode = try_parse_known_mode(json)?;
    mode_name_to_scene(&mode)
}

/// Encodes a UTF-16 string as an NDR 2.0 conformant varying wide string
/// (`FC_C_WSTRING`) with `MaxCount = 0x5000`.
pub fn encode_ndr_conformant_w_string(text: &str) -> Result<Vec<u8>, NdrStringError> {
    local_rpc::encode_conformant_w_string(text, Some(MAX_STRING_CHARS))
}

pub fn try_decode_ndr_conformant_w_string(payload: &[u8]) -> Option<String> {
    local_rpc::try_decode_conformant_w_string(payload, MAX_RESPONSE_BYTES)
}

pub fn format_log_snippet(json: Option<&str>) -> String {
    format_log_snippet_with_limit(json, 240)
}

pub fn format_log_snippet_with_limit(json: Option<&str>, max_length: usize) -> String {
    let Some(text) = json else {
        return "(empty)".to_string();
    };
    if text.trim().is_empty() {
        return "(empty)".to_string();
    }
    let single_line = text.replace(['\r', '\n'], " ");
    let single_line = single_line.trim();
    if single_line.chars().count() <= max_length {
        single_line.to_string()
    } else {
        let prefix: String = single_line.chars().take(max_length).collect();
        format!("{prefix}...")
    }
}

/// Parses the decimal `REG_SZ` form of `APOAlgoType` (`int.TryParse`).
pub fn parse_algo_type_i32(text: &str) -> Option<i32> {
    text.trim().parse::<i32>().ok()
}

fn read_algo_type_value(key: &RegKey) -> Option<i32> {
    if let Some(value) = key.read_dword(ALGO_TYPE_VALUE_NAME) {
        return Some(value);
    }
    key.read_string(ALGO_TYPE_VALUE_NAME)
        .and_then(|text| parse_algo_type_i32(&text))
}

fn try_find_algo_type_one(key: &RegKey, remaining_depth: i32, fallback: &mut Option<i32>) -> bool {
    if let Some(value) = read_algo_type_value(key) {
        if value == 1 {
            return true;
        }
        if fallback.is_none() {
            *fallback = Some(value);
        }
    }

    if remaining_depth <= 0 {
        return false;
    }

    for child_name in key.subkeys() {
        if let Ok(child) = key.open_subkey(&child_name, KEY_READ) {
            if try_find_algo_type_one(&child, remaining_depth - 1, fallback) {
                return true;
            }
        }
    }
    false
}

/// Reads `APOAlgoType` under the Windows sound driver class key. Returns `1`
/// when Elevoc is selected, another integer if present, or `None` if absent.
pub fn read_apo_algo_type() -> Option<i32> {
    let class_key = RegKey::open_read(HKEY_LOCAL_MACHINE, SOUND_CLASS_KEY_PATH).ok()?;
    let mut fallback = None;
    for subkey_name in class_key.subkeys() {
        if subkey_name.len() != 4 || !subkey_name.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let Ok(adapter) = class_key.open_subkey(&subkey_name, KEY_READ) else {
            continue;
        };

        if let Ok(oem) = adapter.open_subkey(r"Settings\OEM", KEY_READ) {
            if let Some(value) = read_algo_type_value(&oem) {
                if value == 1 {
                    return Some(1);
                }
                if fallback.is_none() {
                    fallback = Some(value);
                }
            }
        }

        if try_find_algo_type_one(&adapter, 2, &mut fallback) {
            return Some(1);
        }
    }
    fallback
}

pub fn try_open_binding() -> Result<RpcBinding, u32> {
    RpcBinding::open(
        Some(ENDPOINT_NAME),
        INTERFACE_UUID,
        INTERFACE_MAJOR_VERSION,
        INTERFACE_MINOR_VERSION,
        CALL_TIMEOUT_MILLISECONDS,
    )
}

pub fn try_call_json(binding: &RpcBinding, request_json: &str) -> Result<String, JsonRpcError> {
    let payload = encode_ndr_conformant_w_string(request_json)
        .map_err(|error| JsonRpcError::Encode(error.to_string()))?;
    let response_payload = binding
        .call(
            INTERFACE_UUID,
            INTERFACE_MAJOR_VERSION,
            INTERFACE_MINOR_VERSION,
            0,
            &payload,
            MAX_RESPONSE_BYTES,
        )
        .map_err(JsonRpcError::Rpc)?;
    try_decode_ndr_conformant_w_string(&response_payload).ok_or(JsonRpcError::Decode)
}

fn candidate_endpoints() -> Vec<(String, bool)> {
    let mut primary = Vec::new();
    let mut headset = Vec::new();

    let Ok(enumerator) = DeviceEnumerator::create() else {
        return primary;
    };
    let Ok(collection) =
        enumerator.enum_audio_endpoints(DATA_FLOW_CAPTURE, DEVICE_STATE_ACTIVE)
    else {
        return primary;
    };

    for device in collection.devices() {
        let Ok(device_id) = device.id() else {
            continue;
        };
        if device_id.is_empty() {
            continue;
        }
        let mut is_headset = false;
        if let Ok(store) = device.open_property_store(STGM_READ_VALUE) {
            if store.read_u32(senary_property_store::KEY_ENDPOINT_TYPE)
                == Some(senary_property_store::ENDPOINT_TYPE_HEADSET_35MM)
            {
                is_headset = true;
            }
        }
        if is_headset {
            headset.push((device_id, true));
        } else {
            primary.push((device_id, false));
        }
    }

    primary.extend(headset);
    primary
}

pub fn probe_diagnostics() -> (bool, String) {
    let algo_type = read_apo_algo_type();
    if algo_type != Some(1) {
        let described = algo_type
            .map(|value| value.to_string())
            .unwrap_or_else(|| "absent".to_string());
        return (false, format!("APOAlgoType={described}"));
    }

    let binding = match try_open_binding() {
        Ok(binding) => binding,
        Err(bind_status) => {
            return (
                false,
                format!("APOAlgoType=1, bind failed (status {bind_status})"),
            );
        }
    };

    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return (
            false,
            format!("APOAlgoType=1, server offline (status {listen_status})"),
        );
    }

    let endpoints = candidate_endpoints();
    if endpoints.is_empty() {
        return (false, "APOAlgoType=1, no active capture endpoint".to_string());
    }

    for (endpoint_id, _) in endpoints {
        let mut rpc_status = RPC_SUCCESS;
        let mut uplink_ready = false;
        let mut current_mode = None;

        match try_call_json(&binding, &build_get_functions_request(&endpoint_id)) {
            Ok(fn_json) => {
                if try_parse_supports_uplink(Some(&fn_json)) {
                    if let Ok(mode_json) =
                        try_call_json(&binding, &build_get_mode_request(&endpoint_id))
                    {
                        if let Some(mode) = try_parse_known_mode(Some(&mode_json)) {
                            uplink_ready = true;
                            current_mode = Some(mode);
                        }
                    }
                }
            }
            Err(JsonRpcError::Rpc(status)) => rpc_status = status,
            Err(JsonRpcError::Encode(message)) => {
                return (false, format!("probe error ({message})"));
            }
            Err(JsonRpcError::Decode) => rpc_status = RPC_SUCCESS,
        }

        if uplink_ready {
            if let Some(mode) = current_mode {
                return (true, format!("APOAlgoType=1, uplink ready (mode={mode})"));
            }
        }

        if rpc_status != RPC_SUCCESS {
            return (false, format!("APOAlgoType=1, RPC status {rpc_status}"));
        }
    }

    (false, "APOAlgoType=1, no uplink endpoint".to_string())
}

pub fn is_supported() -> bool {
    probe_diagnostics().0
}

pub fn read_scene() -> Option<MicrophoneScene> {
    if read_apo_algo_type() != Some(1) {
        return None;
    }
    let binding = try_open_binding().ok()?;
    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return None;
    }

    for (endpoint_id, _) in candidate_endpoints() {
        let Ok(fn_json) = try_call_json(&binding, &build_get_functions_request(&endpoint_id)) else {
            continue;
        };
        if !try_parse_supports_uplink(Some(&fn_json)) {
            continue;
        }
        if let Ok(mode_json) = try_call_json(&binding, &build_get_mode_request(&endpoint_id)) {
            if let Some(scene) = try_parse_mode(Some(&mode_json)) {
                return Some(scene);
            }
        }
    }
    None
}

pub fn write_scene(scene: MicrophoneScene) -> MicrophoneWriteStatus {
    if read_apo_algo_type() != Some(1) {
        return MicrophoneWriteStatus::Unsupported;
    }

    let binding = match try_open_binding() {
        Ok(binding) => binding,
        Err(_) => return MicrophoneWriteStatus::Failed,
    };

    let listen_status = binding.check_server_listening();
    if listen_status != RPC_SUCCESS && listen_status != RPC_ACCESS_DENIED {
        return MicrophoneWriteStatus::Failed;
    }

    let mut applied_endpoints = 0usize;
    let mut failed_endpoints = 0usize;
    for (endpoint_id, is_headset_35mm) in candidate_endpoints() {
        let Ok(fn_json) = try_call_json(&binding, &build_get_functions_request(&endpoint_id)) else {
            continue;
        };
        if !try_parse_supports_uplink(Some(&fn_json)) {
            continue;
        }

        let effective_scene = senary_property_store::effective_scene(scene, is_headset_35mm);
        let request = build_set_mode_request(&endpoint_id, effective_scene);
        if try_call_json(&binding, &request).is_err() {
            failed_endpoints += 1;
            continue;
        }

        let readback_ok = try_call_json(&binding, &build_get_mode_request(&endpoint_id))
            .ok()
            .and_then(|mode_json| try_parse_mode(Some(&mode_json)))
            .is_some_and(|readback| readback == effective_scene);
        if !readback_ok {
            failed_endpoints += 1;
            continue;
        }

        applied_endpoints += 1;
    }

    if failed_endpoints > 0 {
        return MicrophoneWriteStatus::Failed;
    }
    if applied_endpoints > 0 {
        MicrophoneWriteStatus::Applied
    } else {
        MicrophoneWriteStatus::Unsupported
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_builders_match_system_text_json_output() {
        assert_eq!(
            build_get_functions_request("endpoint-1"),
            r#"{"request":"GetFunctionsByEndpoint","endpoint":"endpoint-1"}"#
        );
        assert_eq!(
            build_get_mode_request("endpoint-1"),
            r#"{"request":"GetMode","link":"app_uplink","endpoint":"endpoint-1"}"#
        );
        assert_eq!(
            build_set_mode_request("endpoint-1", MicrophoneScene::Single),
            r#"{"request":"SetMode","link":"uplink","mode":"private","CALLER":"SDK","endpoint":"endpoint-1"}"#
        );
        assert_eq!(
            build_set_mode_request("e", MicrophoneScene::Group),
            r#"{"request":"SetMode","link":"uplink","mode":"shared","CALLER":"SDK","endpoint":"e"}"#
        );
        assert_eq!(
            build_set_mode_request("e", MicrophoneScene::Ambient),
            r#"{"request":"SetMode","link":"uplink","mode":"environmental","CALLER":"SDK","endpoint":"e"}"#
        );
    }

    #[test]
    fn scene_mode_names_and_known_modes() {
        assert_eq!(scene_to_mode_name(MicrophoneScene::Single), "private");
        assert_eq!(scene_to_mode_name(MicrophoneScene::Group), "shared");
        assert_eq!(scene_to_mode_name(MicrophoneScene::Ambient), "environmental");
        for mode in ["environmental", "shared", "private", "special", "voiceid"] {
            assert!(is_known_elevoc_mode(mode));
        }
        assert!(!is_known_elevoc_mode("enable"));
        assert!(!is_known_elevoc_mode("PRIVATE"));
        assert_eq!(mode_name_to_scene("private"), Some(MicrophoneScene::Single));
        assert_eq!(mode_name_to_scene("shared"), Some(MicrophoneScene::Group));
        assert_eq!(
            mode_name_to_scene("environmental"),
            Some(MicrophoneScene::Ambient)
        );
        assert_eq!(mode_name_to_scene("special"), None);
    }

    #[test]
    fn parses_uplink_support_and_modes() {
        assert!(!try_parse_supports_uplink(None));
        assert!(!try_parse_supports_uplink(Some("  ")));
        assert!(!try_parse_supports_uplink(Some("not json")));
        assert!(!try_parse_supports_uplink(Some(r#"[]"#)));
        assert!(!try_parse_supports_uplink(Some(r#"{"Content":[]}"#)));
        assert!(!try_parse_supports_uplink(
            Some(r#"{"Content":{"supported_functions":["downlink"]}}"#)
        ));
        assert!(try_parse_supports_uplink(
            Some(r#"{"Content":{"supported_functions":["downlink","UpLink"]}}"#)
        ));
        assert!(!try_parse_supports_uplink(
            Some(r#"{"content":{"supported_functions":["uplink"]}}"#)
        ));

        assert_eq!(
            try_parse_known_mode(Some(r#"{"Content":{"mode":"special"}}"#)),
            Some("special".to_string())
        );
        assert_eq!(
            try_parse_known_mode(Some(r#"{"Content":{"mode":"voiceid"}}"#)),
            Some("voiceid".to_string())
        );
        assert_eq!(
            try_parse_known_mode(Some(r#"{"Content":{"mode":"private"}}"#)),
            Some("private".to_string())
        );
        assert_eq!(
            try_parse_known_mode(Some(r#"{"Content":{"mode":"PRIVATE"}}"#)),
            None
        );
        assert_eq!(
            try_parse_known_mode(Some(r#"{"Content":{"mode":1}}"#)),
            None
        );
        assert_eq!(try_parse_known_mode(Some("")), None);

        assert_eq!(
            try_parse_mode(Some(r#"{"Content":{"mode":"private"}}"#)),
            Some(MicrophoneScene::Single)
        );
        assert_eq!(
            try_parse_mode(Some(r#"{"Content":{"mode":"shared"}}"#)),
            Some(MicrophoneScene::Group)
        );
        assert_eq!(
            try_parse_mode(Some(r#"{"Content":{"mode":"environmental"}}"#)),
            Some(MicrophoneScene::Ambient)
        );
        assert_eq!(
            try_parse_mode(Some(r#"{"Content":{"mode":"special"}}"#)),
            None
        );
    }

    #[test]
    fn log_snippet_matches_formatting_and_truncation() {
        assert_eq!(format_log_snippet(None), "(empty)");
        assert_eq!(format_log_snippet(Some(" \t\n")), "(empty)");
        assert_eq!(
            format_log_snippet(Some("  {\r\n\"a\":1}\n ")),
            "{  \"a\":1}"
        );
        assert_eq!(format_log_snippet_with_limit(Some("abcdef"), 3), "abc...");
        assert_eq!(format_log_snippet_with_limit(Some("abc"), 3), "abc");
    }

    #[test]
    fn ndr_wstring_uses_senary_max_count() {
        let encoded = encode_ndr_conformant_w_string("{\"a\":1}").unwrap();
        assert_eq!(&encoded[0..4], &0x5000u32.to_le_bytes());
        let actual = u32::from_le_bytes(encoded[8..12].try_into().unwrap());
        assert_eq!(actual, 8);
        assert_eq!(encoded.len(), 12 + 16);
        assert_eq!(
            try_decode_ndr_conformant_w_string(&encoded),
            Some("{\"a\":1}".to_string())
        );

        let too_long = "a".repeat(MAX_STRING_CHARS as usize);
        assert!(encode_ndr_conformant_w_string(&too_long).is_err());
    }

    #[test]
    fn algo_type_string_parsing_matches_int_try_parse() {
        assert_eq!(parse_algo_type_i32("1"), Some(1));
        assert_eq!(parse_algo_type_i32(" 42 "), Some(42));
        assert_eq!(parse_algo_type_i32("-3"), Some(-3));
        assert_eq!(parse_algo_type_i32("1.0"), None);
        assert_eq!(parse_algo_type_i32(""), None);
        assert_eq!(parse_algo_type_i32("abc"), None);
    }
}

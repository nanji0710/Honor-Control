//! Shared minimal local RPC (`ncalrpc`) transport built on the raw `rpcrt4`
//! runtime entry points (`I_RpcGetBuffer` / `I_RpcSendReceive` / `I_RpcFreeBuffer`)
//! with explicit DCE NDR 2.0 wire encoding, ported from
//! `Hardware/LocalRpcClient.cs`.
//!
//! Using the raw `I_Rpc*` calls instead of generated NDR client stubs avoids
//! uncatchable native SEH exceptions when a vendor audio service is stopped and
//! removes the fragile `MIDL_STUB_DESC` / `midl_user_allocate` callback wiring.
//!
//! The encoder helpers in this module are pure and covered by unit tests; the
//! binding/call wrappers are thin safe shells over the documented raw ABI.

use std::ffi::c_void;
use std::ptr;

use windows::core::GUID;

pub const PROTOCOL_SEQUENCE: &str = "ncalrpc";
pub const NDR_LOCAL_DATA_REPRESENTATION: u32 = 0x0000_0010;
/// `rpcdce.h`: `#define RPC_C_OPT_CALL_TIMEOUT 12` (the C# reference's earlier
/// code mistakenly passed 5). Per Microsoft Docs this option is ignored on
/// `ncalrpc`; callers must not assume it cancels a deadlocked local service.
pub const RPC_OPT_CALL_TIMEOUT: u32 = 12;
pub const RPC_SUCCESS: u32 = 0;
pub const RPC_ACCESS_DENIED: u32 = 5;
pub const RPC_S_INVALID_BOUND: u32 = 1734;
pub const ERROR_OUTOFMEMORY: u32 = 14;
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub const NDR20_TRANSFER_SYNTAX_UUID: GUID =
    GUID::from_u128(0x8a885d04_1ceb_11c9_9fe8_08002b104860);
pub const NDR20_MAJOR_VERSION: u16 = 2;
pub const NDR20_MINOR_VERSION: u16 = 0;

/// `RPC_SYNTAX_IDENTIFIER` / `RpcSyntaxIdentifier` wire layout.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RpcSyntaxIdentifier {
    pub syntax_guid: GUID,
    pub major_version: u16,
    pub minor_version: u16,
}

/// `RPC_CLIENT_INTERFACE` / `RPC_CLIENT_INTERFACE` layout used by
/// `RpcEpResolveBinding` and `I_RpcGetBuffer`.
#[repr(C)]
pub struct RpcClientInterface {
    pub length: u32,
    pub interface_id: RpcSyntaxIdentifier,
    pub transfer_syntax: RpcSyntaxIdentifier,
    pub dispatch_table: *const c_void,
    pub rpc_protseq_endpoint_count: u32,
    pub rpc_protseq_endpoint: *const c_void,
    pub reserved: usize,
    pub interpreter_info: *const c_void,
    pub flags: u32,
}

/// `RPC_MESSAGE` / `RpcMessage` layout passed to the raw `I_Rpc*` calls.
#[repr(C)]
struct RpcMessage {
    handle: *mut c_void,
    data_representation: u32,
    buffer: *mut u8,
    buffer_length: u32,
    proc_num: u32,
    transfer_syntax: *const c_void,
    rpc_interface_information: *const c_void,
    reserved_for_runtime: *mut c_void,
    manager_epv: *mut c_void,
    import_context: *mut c_void,
    rpc_flags: u32,
}

pub const fn create_ndr20_transfer_syntax() -> RpcSyntaxIdentifier {
    RpcSyntaxIdentifier {
        syntax_guid: NDR20_TRANSFER_SYNTAX_UUID,
        major_version: NDR20_MAJOR_VERSION,
        minor_version: NDR20_MINOR_VERSION,
    }
}

pub fn create_client_interface(
    interface_uuid: GUID,
    major_version: u16,
    minor_version: u16,
    transfer_syntax: RpcSyntaxIdentifier,
) -> RpcClientInterface {
    RpcClientInterface {
        length: std::mem::size_of::<RpcClientInterface>() as u32,
        interface_id: RpcSyntaxIdentifier {
            syntax_guid: interface_uuid,
            major_version,
            minor_version,
        },
        transfer_syntax,
        dispatch_table: ptr::null(),
        rpc_protseq_endpoint_count: 0,
        rpc_protseq_endpoint: ptr::null(),
        reserved: 0,
        interpreter_info: ptr::null(),
        flags: 0,
    }
}

#[link(name = "rpcrt4")]
unsafe extern "system" {
    fn RpcStringBindingComposeW(
        obj_uuid: *const u16,
        protseq: *const u16,
        network_addr: *const u16,
        endpoint: *const u16,
        options: *const u16,
        string_binding: *mut *mut u16,
    ) -> u32;
    fn RpcBindingFromStringBindingW(
        string_binding: *const u16,
        binding: *mut *mut c_void,
    ) -> u32;
    fn RpcEpResolveBinding(binding: *mut c_void, if_spec: *const RpcClientInterface) -> u32;
    fn RpcBindingSetOption(binding: *mut c_void, option: u32, option_value: usize) -> u32;
    fn RpcMgmtIsServerListening(binding: *mut c_void) -> u32;
    fn RpcStringFreeW(string_ptr: *mut *mut u16) -> u32;
    fn RpcBindingFree(binding: *mut *mut c_void) -> u32;
    fn I_RpcGetBuffer(message: *mut RpcMessage) -> u32;
    fn I_RpcSendReceive(message: *mut RpcMessage) -> u32;
    fn I_RpcFreeBuffer(message: *mut RpcMessage) -> u32;
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

struct ComposedStringBinding(*mut u16);

impl Drop for ComposedStringBinding {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let mut pointer = self.0;
            unsafe {
                let _ = RpcStringFreeW(&mut pointer);
            }
            self.0 = ptr::null_mut();
        }
    }
}

/// Owned `ncalrpc` binding handle. The handle is released on drop.
///
/// RPC bindings are thread-affine in the same way as the C# `IntPtr` binding:
/// open, call and drop it on one thread.
pub struct RpcBinding {
    handle: *mut c_void,
}

impl Drop for RpcBinding {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let mut handle = self.handle;
            unsafe {
                let _ = RpcBindingFree(&mut handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

impl RpcBinding {
    /// Opens an `ncalrpc` binding handle. When `endpoint` is `None` (dynamic
    /// endpoint), resolves it through the RPC Endpoint Mapper using the
    /// interface UUID and version.
    pub fn open(
        endpoint: Option<&str>,
        interface_uuid: GUID,
        major_version: u16,
        minor_version: u16,
        call_timeout_ms: u32,
    ) -> Result<Self, u32> {
        let protseq = wide(PROTOCOL_SEQUENCE);
        let endpoint_wide = endpoint.map(wide);
        let mut string_binding: *mut u16 = ptr::null_mut();
        let status = unsafe {
            RpcStringBindingComposeW(
                ptr::null(),
                protseq.as_ptr(),
                ptr::null(),
                endpoint_wide
                    .as_ref()
                    .map_or(ptr::null(), |value| value.as_ptr()),
                ptr::null(),
                &mut string_binding,
            )
        };
        if status != RPC_SUCCESS {
            return Err(status);
        }
        let string_binding = ComposedStringBinding(string_binding);

        let mut raw_binding: *mut c_void = ptr::null_mut();
        let status = unsafe { RpcBindingFromStringBindingW(string_binding.0, &mut raw_binding) };
        if status != RPC_SUCCESS {
            return Err(status);
        }
        let binding = Self {
            handle: raw_binding,
        };

        if endpoint.is_none() {
            let transfer_syntax = create_ndr20_transfer_syntax();
            let client_interface = create_client_interface(
                interface_uuid,
                major_version,
                minor_version,
                transfer_syntax,
            );
            let status = unsafe { RpcEpResolveBinding(binding.handle, &client_interface) };
            if status != RPC_SUCCESS {
                return Err(status);
            }
        }

        if call_timeout_ms > 0 {
            // The C# reference treats a failure here as informational because
            // ncalrpc ignores RPC_C_OPT_CALL_TIMEOUT.
            let _ = unsafe {
                RpcBindingSetOption(binding.handle, RPC_OPT_CALL_TIMEOUT, call_timeout_ms as usize)
            };
        }

        Ok(binding)
    }

    /// Returns the raw `RPC_STATUS` of `RpcMgmtIsServerListening`.
    pub fn check_server_listening(&self) -> u32 {
        unsafe { RpcMgmtIsServerListening(self.handle) }
    }

    /// Executes one synchronous RPC procedure and returns the copied response
    /// payload bytes.
    pub fn call(
        &self,
        interface_uuid: GUID,
        major_version: u16,
        minor_version: u16,
        proc_num: u32,
        request_payload: &[u8],
        max_response_bytes: usize,
    ) -> Result<Vec<u8>, u32> {
        let transfer_syntax = create_ndr20_transfer_syntax();
        let client_interface = create_client_interface(
            interface_uuid,
            major_version,
            minor_version,
            transfer_syntax,
        );
        let request_length = u32::try_from(request_payload.len()).map_err(|_| RPC_S_INVALID_BOUND)?;
        let mut message = RpcMessage {
            handle: self.handle,
            data_representation: NDR_LOCAL_DATA_REPRESENTATION,
            buffer: ptr::null_mut(),
            buffer_length: request_length,
            proc_num,
            transfer_syntax: (&transfer_syntax as *const RpcSyntaxIdentifier).cast(),
            rpc_interface_information: (&client_interface as *const RpcClientInterface).cast(),
            reserved_for_runtime: ptr::null_mut(),
            manager_epv: ptr::null_mut(),
            import_context: ptr::null_mut(),
            rpc_flags: 0,
        };

        let status = unsafe { I_RpcGetBuffer(&mut message) };
        if status != RPC_SUCCESS {
            return Err(status);
        }

        let outcome = (|| {
            if !request_payload.is_empty() {
                if message.buffer.is_null() {
                    return Err(ERROR_OUTOFMEMORY);
                }
                unsafe {
                    ptr::copy_nonoverlapping(
                        request_payload.as_ptr(),
                        message.buffer,
                        request_payload.len(),
                    );
                }
            }

            let status = unsafe { I_RpcSendReceive(&mut message) };
            if status != RPC_SUCCESS {
                return Err(status);
            }

            if message.buffer_length == 0 {
                return Ok(Vec::new());
            }

            if message.buffer.is_null() || message.buffer_length as usize > max_response_bytes {
                return Err(RPC_S_INVALID_BOUND);
            }

            let mut response = vec![0u8; message.buffer_length as usize];
            unsafe {
                ptr::copy_nonoverlapping(message.buffer, response.as_mut_ptr(), response.len());
            }
            Ok(response)
        })();

        if !message.buffer.is_null() {
            unsafe {
                let _ = I_RpcFreeBuffer(&mut message);
            }
        }

        outcome
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NdrStringError {
    #[error("RPC string exceeds {max_count} UTF-16 characters")]
    StringTooLong { max_count: u32 },
}

/// Rounds a byte count up to the next 4-byte boundary.
pub const fn ndr_align4(length: usize) -> usize {
    (length + 3) & !3
}

/// Encodes an NDR 2.0 (`FC_ENUM16`) enum value, which is a little-endian `u16`.
pub const fn encode_enum16(value: u16) -> [u8; 2] {
    value.to_le_bytes()
}

/// Decodes an NDR 2.0 (`FC_ENUM16`) enum value from the start of a payload.
pub fn decode_enum16(payload: &[u8]) -> Option<u16> {
    let bytes: [u8; 2] = payload.get(..2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

/// Encodes an NDR 2.0 (`FC_SMALL`) boolean value.
pub const fn encode_small_bool(value: bool) -> u8 {
    if value { 1 } else { 0 }
}

/// Decodes an NDR 2.0 (`FC_SMALL`) boolean value: any non-zero byte is true.
pub const fn decode_small_bool(byte: u8) -> bool {
    byte != 0
}

/// Encodes a UTF-16 string as an NDR 2.0 conformant varying wide string
/// (`FC_C_WSTRING`), padded to a 4-byte boundary.
///
/// The layout is the 12-byte header (`MaxCount`, byte `Offset`, `ActualCount`),
/// then `ActualCount` UTF-16 code units including the terminating NUL, then
/// zero padding. When `fixed_max_count` is supplied (such as Elevoc's
/// `[size_is(20480)]`), it is written as `MaxCount` instead of
/// `text.encode_utf16().count() + 1`.
pub fn encode_conformant_w_string(
    text: &str,
    fixed_max_count: Option<u32>,
) -> Result<Vec<u8>, NdrStringError> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let actual_count = u32::try_from(units.len() + 1).map_err(|_| NdrStringError::StringTooLong {
        max_count: u32::MAX,
    })?;
    let max_count = fixed_max_count.unwrap_or(actual_count);
    if actual_count > max_count {
        return Err(NdrStringError::StringTooLong { max_count });
    }

    let unpadded_length = 12usize
        .checked_add(actual_count as usize * 2)
        .ok_or(NdrStringError::StringTooLong { max_count })?;
    let padded_length = ndr_align4(unpadded_length);
    let mut buffer = vec![0u8; padded_length];
    buffer[0..4].copy_from_slice(&max_count.to_le_bytes());
    buffer[4..8].copy_from_slice(&0u32.to_le_bytes());
    buffer[8..12].copy_from_slice(&actual_count.to_le_bytes());
    for (index, unit) in units.iter().enumerate() {
        let offset = 12 + index * 2;
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
    }
    Ok(buffer)
}

/// Decodes an NDR 2.0 conformant varying wide string (`FC_C_WSTRING`) response
/// payload. Mirrors `LocalRpcClient.TryDecodeConformantWString`: the offset has
/// to be zero, `ActualCount` has to be non-zero and bounded by
/// `max_response_bytes`, and the decoded text stops at the first NUL.
pub fn try_decode_conformant_w_string(
    payload: &[u8],
    max_response_bytes: usize,
) -> Option<String> {
    if payload.len() < 12 {
        return None;
    }
    let offset = u32::from_le_bytes(payload[4..8].try_into().ok()?);
    let actual_count = u32::from_le_bytes(payload[8..12].try_into().ok()?);
    if offset != 0 || actual_count == 0 {
        return None;
    }

    let byte_length = actual_count as u64 * 2;
    if byte_length > max_response_bytes as u64
        || 12u64 + byte_length > payload.len() as u64
    {
        return None;
    }

    let byte_length = byte_length as usize;
    let mut units = Vec::with_capacity(byte_length / 2);
    for chunk in payload[12..12 + byte_length].chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    let null_index = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..null_index]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn ndr_structures_match_win64_layout() {
        assert_eq!(std::mem::size_of::<RpcSyntaxIdentifier>(), 20);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<RpcClientInterface>(), 96);
            assert_eq!(std::mem::size_of::<RpcMessage>(), 80);
        }
    }

    #[test]
    fn conformant_wstring_matches_golden_ndr_bytes() {
        let encoded = encode_conformant_w_string("hi", None).unwrap();
        assert_eq!(
            hex(&encoded),
            "0300000000000000030000006800690000000000"
        );
        assert_eq!(encoded.len(), 20);
    }

    #[test]
    fn conformant_wstring_empty_and_fixed_max_count() {
        let empty = encode_conformant_w_string("", None).unwrap();
        assert_eq!(hex(&empty), "01000000000000000100000000000000");

        let senary = encode_conformant_w_string("a", Some(0x5000)).unwrap();
        assert_eq!(hex(&senary), "00500000000000000200000061000000");
    }

    #[test]
    fn conformant_wstring_counts_utf16_code_units_and_rejects_overflow() {
        // U+1F600 is two UTF-16 code units, so ActualCount is 3 (2 + NUL).
        let emoji = encode_conformant_w_string("\u{1F600}", None).unwrap();
        assert_eq!(&emoji[8..12], &3u32.to_le_bytes());
        assert_eq!(emoji.len(), 20);

        let error = encode_conformant_w_string("abc", Some(3)).unwrap_err();
        assert_eq!(error, NdrStringError::StringTooLong { max_count: 3 });
        assert!(encode_conformant_w_string("abc", Some(4)).is_ok());
    }

    #[test]
    fn conformant_wstring_decoding_validates_bounds_and_offset() {
        let encoded = encode_conformant_w_string("hello", Some(0x5000)).unwrap();
        assert_eq!(
            try_decode_conformant_w_string(&encoded, DEFAULT_MAX_RESPONSE_BYTES),
            Some("hello".to_string())
        );
        // Decoding stops at the first NUL embedded in ActualCount text.
        let mut embedded = encode_conformant_w_string("ab", None).unwrap();
        embedded[12] = b'x';
        embedded[13] = 0;
        embedded[14] = 0;
        embedded[15] = 0;
        assert_eq!(
            try_decode_conformant_w_string(&embedded, DEFAULT_MAX_RESPONSE_BYTES),
            Some("x".to_string())
        );

        assert_eq!(try_decode_conformant_w_string(&[0u8; 11], 1024), None);

        let mut bad_offset = encoded.clone();
        bad_offset[4] = 1;
        assert_eq!(try_decode_conformant_w_string(&bad_offset, 1024), None);

        let mut zero_count = encoded.clone();
        zero_count[8..12].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(try_decode_conformant_w_string(&zero_count, 1024), None);

        assert_eq!(try_decode_conformant_w_string(&encoded, 4), None);
        assert_eq!(try_decode_conformant_w_string(&encoded[..16], 1024), None);
    }

    #[test]
    fn enum_and_small_helpers_follow_ndr_layout() {
        assert_eq!(encode_enum16(0x1234), [0x34, 0x12]);
        assert_eq!(decode_enum16(&[0x34, 0x12, 0xFF]), Some(0x1234));
        assert_eq!(decode_enum16(&[0x34]), None);
        assert_eq!(encode_small_bool(false), 0);
        assert_eq!(encode_small_bool(true), 1);
        assert!(decode_small_bool(2));
        assert!(!decode_small_bool(0));
        assert_eq!(ndr_align4(12), 12);
        assert_eq!(ndr_align4(13), 16);
        assert_eq!(ndr_align4(14), 16);
    }

    #[test]
    fn transfer_syntax_and_client_interface_are_populated() {
        let syntax = create_ndr20_transfer_syntax();
        assert_eq!(syntax.syntax_guid, NDR20_TRANSFER_SYNTAX_UUID);
        assert_eq!((syntax.major_version, syntax.minor_version), (2, 0));
        let interface_uuid = GUID::from_u128(0x12345678_1234_5678_9abc_def012345678);
        let client = create_client_interface(interface_uuid, 4, 5, syntax);
        assert_eq!(client.length as usize, std::mem::size_of::<RpcClientInterface>());
        assert_eq!(client.interface_id.syntax_guid, interface_uuid);
        assert_eq!(client.interface_id.major_version, 4);
        assert_eq!(client.interface_id.minor_version, 5);
        assert_eq!(client.transfer_syntax.syntax_guid, NDR20_TRANSFER_SYNTAX_UUID);
    }
}

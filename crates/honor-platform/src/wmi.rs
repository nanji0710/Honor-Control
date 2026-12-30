//! HONOR BIOS WMI session compatible with `Hardware/HonorWmi.cs`.
//!
//! A session owns a worker thread that initializes COM in an MTA, connects to
//! `ROOT\WMI`, selects `OemWMIMethod.InstanceName="HWMI_0"` (falling back to
//! the first instance) and keeps that COM connection alive across commands.
//! COM objects never leave the worker thread. Each call waits for the worker
//! with a timeout; after a timeout the worker is abandoned (a hung WMI provider
//! cannot be cancelled safely) and the next call reconnects on a fresh thread.
//! A WMI invoke is never retried once `ExecMethod` has been entered, because a
//! timeout can arrive after the BIOS already executed a write.

use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::Duration;

use windows::core::{Interface, BSTR, GUID, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeSecurity, CoSetProxyBlanket, CLSCTX_INPROC_SERVER, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetLBound,
    SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VariantClear, VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VT_ARRAY, VT_BSTR, VT_UI1,
};
use windows::Win32::System::Wmi::{
    IEnumWbemClassObject, IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices,
    WBEM_E_ACCESS_DENIED, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE,
};

use crate::com::ComInit;

/// Default method for 64-byte inputs.
pub const DEFAULT_METHOD: &str = "OemWMIfun";
/// Extended method used for up to 4128-byte calibration buffers.
pub const EXTENDED_METHOD: &str = "OemWMIfunEx";
/// Same per-call timeout as `HonorWmiSession.CallTimeout`.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(20);

const CLSID_WBEM_LOCATOR: GUID = GUID::from_u128(0x4590f811_1d3a_11d0_891f_00aa004b2e24);
const E_ACCESS_DENIED_HR: i32 = 0x8007_0005u32 as i32;
const PREFERRED_INSTANCE_SUFFIX: &str = "hwmi_0";

#[derive(Debug, thiserror::Error)]
pub enum WmiError {
    #[error("BIOS rejected the command (code {0})")]
    BiosRejected(u8),
    #[error("administrator privileges are required to access HONOR BIOS")]
    AccessDenied,
    #[error("HONOR BIOS WMI interface was not found")]
    InterfaceNotFound,
    #[error("BIOS did not return a response")]
    EmptyResponse,
    #[error("WMI call timed out")]
    Timeout,
    #[error("invalid WMI input: {0}")]
    InvalidInput(&'static str),
    #[error("HONOR BIOS WMI error: {0}")]
    Wmi(String),
    #[error("COM error: {0}")]
    Com(String),
}

impl WmiError {
    /// True for a refusal produced by the firmware (`u8Output[0] != 0`).
    pub fn bios_error_code(&self) -> Option<u8> {
        match self {
            WmiError::BiosRejected(code) => Some(*code),
            _ => None,
        }
    }
}

/// Builds the 64-byte `OemWMIfun` input buffer from a command word.
pub fn encode_command(command: u64) -> [u8; 64] {
    let mut input = [0u8; 64];
    input[..8].copy_from_slice(&command.to_le_bytes());
    input
}

/// True when `InstanceName` names the preferred `HWMI_0` object.
pub fn is_preferred_instance_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(PREFERRED_INSTANCE_SUFFIX)
}

/// Escapes an instance name into an `OemWMIMethod.InstanceName="..."` object path.
pub fn build_instance_path(instance_name: &str) -> String {
    let escaped = instance_name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("OemWMIMethod.InstanceName=\"{escaped}\"")
}

/// Classifies the `u8Output` array of an invoked method.
///
/// A missing variant is "no response"; an empty array is treated like the C#
/// build as BIOS error code 255; byte 0 non-zero is the firmware refusal code.
pub fn classify_bios_output(output: Option<&[u8]>) -> Result<Vec<u8>, WmiError> {
    let Some(bytes) = output else {
        return Err(WmiError::EmptyResponse);
    };
    if bytes.is_empty() {
        return Err(WmiError::BiosRejected(255));
    }
    if bytes[0] == 0 {
        Ok(bytes.to_vec())
    } else {
        Err(WmiError::BiosRejected(bytes[0]))
    }
}

pub(crate) fn map_com_error(error: windows::core::Error) -> WmiError {
    let hr = error.code().0;
    if hr == WBEM_E_ACCESS_DENIED.0 || hr == E_ACCESS_DENIED_HR {
        WmiError::AccessDenied
    } else {
        WmiError::Wmi(error.message())
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

struct VariantGuard(VARIANT);

impl Drop for VariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

/// Standard VARIANT payload view (VARIANT starts with the VARIANT_0_0 layout).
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

fn variant_byte_array(variant: &VARIANT) -> Option<Vec<u8>> {
    let payload = variant_payload(variant);
    if payload.vt.0 != (VT_ARRAY.0 | VT_UI1.0) {
        return None;
    }
    let safe_array = unsafe { payload.Anonymous.parray };
    if safe_array.is_null() {
        return Some(Vec::new());
    }
    unsafe {
        let lower = SafeArrayGetLBound(safe_array, 1).ok()?;
        let upper = SafeArrayGetUBound(safe_array, 1).ok()?;
        if upper < lower {
            return Some(Vec::new());
        }
        let count = (upper as i64 - lower as i64 + 1) as usize;
        let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
        SafeArrayAccessData(safe_array, &mut data).ok()?;
        let bytes = std::slice::from_raw_parts(data as *const u8, count).to_vec();
        let _ = SafeArrayUnaccessData(safe_array);
        Some(bytes)
    }
}

fn byte_array_variant(data: &[u8]) -> Result<VariantGuard, WmiError> {
    let safe_array = unsafe { SafeArrayCreateVector(VT_UI1, 0, data.len() as u32) };
    if safe_array.is_null() {
        return Err(WmiError::Com("SafeArrayCreateVector failed".into()));
    }
    let fill = (|| -> Result<(), WmiError> {
        let mut data_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe { SafeArrayAccessData(safe_array, &mut data_ptr) }.map_err(map_com_error)?;
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), data_ptr as *mut u8, data.len());
            let _ = SafeArrayUnaccessData(safe_array);
        }
        Ok(())
    })();
    if let Err(error) = fill {
        unsafe {
            let _ = SafeArrayDestroy(safe_array);
        }
        return Err(error);
    }
    let mut inner = VARIANT_0_0::default();
    inner.vt = VARENUM(VT_ARRAY.0 | VT_UI1.0);
    inner.Anonymous.parray = safe_array;
    let variant = VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(inner),
        },
    };
    Ok(VariantGuard(variant))
}

fn get_property_bstr(object: &IWbemClassObject, name: &str) -> Option<String> {
    let name_wide = wide(name);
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
    variant_bstr(&guard.0)
}

struct WmiConnection {
    services: IWbemServices,
    class_object: IWbemClassObject,
    instance_path: BSTR,
}

impl WmiConnection {
    fn connect() -> Result<Self, WmiError> {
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
                return Err(WmiError::Wmi(format!(
                    "blanket failed: 0x{:08X} {}",
                    error.code().0 as u32,
                    error.message()
                )));
            }
        }

        let enumerator: IEnumWbemClassObject = unsafe {
            services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT * FROM OemWMIMethod"),
                WBEM_GENERIC_FLAG_TYPE(
                    WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
                ),
                None::<&IWbemContext>,
            )
        }
        .map_err(map_com_error)?;

        let mut selected: Option<IWbemClassObject> = None;
        let mut selected_name: Option<String> = None;
        let mut selected_preferred = false;
        loop {
            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            let hr = unsafe { enumerator.Next(WBEM_INFINITE, &mut objects, &mut returned) };
            if hr.0 < 0 {
                return Err(map_com_error(windows::core::Error::from(hr)));
            }
            if returned == 0 {
                break;
            }
            let Some(object) = objects[0].take() else {
                continue;
            };
            let name = get_property_bstr(&object, "InstanceName");
            let preferred = name
                .as_deref()
                .map(is_preferred_instance_name)
                .unwrap_or(false);
            if selected.is_none() || (!selected_preferred && preferred) {
                selected = Some(object);
                selected_name = name;
                selected_preferred = preferred;
            }
        }

        let Some(instance) = selected else {
            return Err(WmiError::InterfaceNotFound);
        };

        let instance_path = match get_property_bstr(&instance, "__PATH") {
            Some(path) if !path.is_empty() => BSTR::from(path.as_str()),
            _ => match selected_name.as_deref() {
                Some(name) => BSTR::from(build_instance_path(name).as_str()),
                None => return Err(WmiError::InterfaceNotFound),
            },
        };
        drop(instance);

        let mut class_opt: Option<IWbemClassObject> = None;
        unsafe {
            services.GetObject(
                &BSTR::from("OemWMIMethod"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                Some(&mut class_opt as *mut _),
                None,
            )
        }
        .map_err(map_com_error)?;
        let class_object = class_opt.ok_or(WmiError::InterfaceNotFound)?;

        Ok(Self {
            services,
            class_object,
            instance_path,
        })
    }
}

/// Runs one invoke. The boolean says whether `ExecMethod` was entered; when it
/// is true the outcome must not be retried.
fn invoke_once(
    connection: &WmiConnection,
    input: &[u8],
    method_name: &str,
) -> (Result<Vec<u8>, WmiError>, bool) {
    let method_wide = wide(method_name);
    let mut in_signature: Option<IWbemClassObject> = None;
    let mut out_signature: Option<IWbemClassObject> = None;
    if let Err(error) = unsafe {
        connection.class_object.GetMethod(
            PCWSTR(method_wide.as_ptr()),
            0,
            &mut in_signature,
            &mut out_signature,
        )
    } {
        return (Err(map_com_error(error)), false);
    }
    let Some(in_signature) = in_signature else {
        return (
            Err(WmiError::Wmi(format!(
                "method {method_name} has no input signature"
            ))),
            false,
        );
    };
    let in_params = match unsafe { in_signature.SpawnInstance(0) } {
        Ok(params) => params,
        Err(error) => return (Err(map_com_error(error)), false),
    };
    let input_variant = match byte_array_variant(input) {
        Ok(variant) => variant,
        Err(error) => return (Err(error), false),
    };
    let input_name = wide("u8Input");
    if let Err(error) =
        unsafe { in_params.Put(PCWSTR(input_name.as_ptr()), 0, &input_variant.0, 0) }
    {
        return (Err(map_com_error(error)), false);
    }
    drop(input_variant);

    let mut out_params: Option<IWbemClassObject> = None;
    let method_bstr = BSTR::from(method_name);
    let exec = unsafe {
        connection.services.ExecMethod(
            &connection.instance_path,
            &method_bstr,
            WBEM_GENERIC_FLAG_TYPE(0),
            None::<&IWbemContext>,
            &in_params,
            Some(&mut out_params as *mut _),
            None,
        )
    };
    if let Err(error) = exec {
        return (Err(map_com_error(error)), true);
    }
    let Some(out_params) = out_params else {
        return (Err(WmiError::EmptyResponse), true);
    };
    let output_name = wide("u8Output");
    let mut output_variant = VARIANT::default();
    let get = unsafe {
        out_params.Get(
            PCWSTR(output_name.as_ptr()),
            0,
            &mut output_variant,
            None,
            None,
        )
    };
    if get.is_err() {
        return (Err(WmiError::EmptyResponse), true);
    }
    let guard = VariantGuard(output_variant);
    let bytes = variant_byte_array(&guard.0);
    let result = classify_bios_output(bytes.as_deref());
    (result, true)
}

fn execute_request(
    connection: &mut Option<WmiConnection>,
    input: &[u8],
    method_name: &str,
) -> Result<Vec<u8>, WmiError> {
    let mut last_error: Option<WmiError> = None;
    for _attempt in 0..2 {
        if connection.is_none() {
            match WmiConnection::connect() {
                Ok(connected) => *connection = Some(connected),
                Err(error) => {
                    // A missing interface or a denied connection will not become
                    // available on a second attempt in the same call.
                    if matches!(error, WmiError::InterfaceNotFound | WmiError::AccessDenied) {
                        return Err(error);
                    }
                    last_error = Some(error);
                    continue;
                }
            }
        }
        let Some(connected) = connection.as_ref() else {
            continue;
        };
        let (result, invoked) = invoke_once(connected, input, method_name);
        match result {
            Ok(output) => return Ok(output),
            Err(error) => {
                if invoked
                    || matches!(
                        error,
                        WmiError::AccessDenied
                            | WmiError::InterfaceNotFound
                            | WmiError::BiosRejected(_)
                            | WmiError::EmptyResponse
                            | WmiError::InvalidInput(_)
                    )
                {
                    return Err(error);
                }
                *connection = None;
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| WmiError::Wmi("BIOS command was not executed".into())))
}

struct WorkerRequest {
    input: Vec<u8>,
    method_name: String,
    reply: SyncSender<Result<Vec<u8>, WmiError>>,
}

/// Enables every privilege already present in the process token (the equivalent of
/// System.Management's ManagementScopeOptions.EnablePrivileges = true). HONOR's WMI
/// provider refuses access while the administrator token's privileges remain disabled.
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
                let count = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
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
                    Some(buffer.as_ptr() as *const windows::Win32::Security::TOKEN_PRIVILEGES),
                    0,
                    None,
                    None,
                );
            }
        }
        let _ = CloseHandle(token);
    }
}

fn worker_main(rx: mpsc::Receiver<WorkerRequest>) {
    enable_token_privileges();
    let _com = match ComInit::init_mta() {
        Ok(com) => com,
        Err(code) => {
            while let Ok(request) = rx.recv() {
                let _ = request
                    .reply
                    .send(Err(WmiError::Com(format!(
                        "COM initialization failed (0x{code:08X})"
                    ))));
            }
            return;
        }
    };
    static COM_SECURITY: std::sync::Once = std::sync::Once::new();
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
    let mut connection: Option<WmiConnection> = None;
    while let Ok(request) = rx.recv() {
        let result = execute_request(&mut connection, &request.input, &request.method_name);
        if request.reply.send(result).is_err() {
            break;
        }
    }
}

/// Reusable HONOR BIOS WMI session (thread-affine COM behind a worker thread).
pub struct WmiSession {
    tx: Option<Sender<WorkerRequest>>,
    timeout: Duration,
}

impl Default for WmiSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WmiSession {
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_CALL_TIMEOUT)
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        let mut session = Self {
            tx: None,
            timeout,
        };
        session.spawn_worker();
        session
    }

    fn spawn_worker(&mut self) {
        let (tx, rx) = mpsc::channel::<WorkerRequest>();
        match thread::Builder::new()
            .name("honor-wmi".to_string())
            .spawn(move || worker_main(rx))
        {
            Ok(_handle) => self.tx = Some(tx),
            Err(_) => self.tx = None,
        }
    }

    /// Invokes `OemWMIfun` with a 64-byte buffer holding `command` little-endian.
    pub fn call(&mut self, command: u64) -> Result<Vec<u8>, WmiError> {
        let input = encode_command(command);
        self.call_buffer(&input, DEFAULT_METHOD)
    }

    /// Invokes `method_name` (`OemWMIfun` or `OemWMIfunEx`) with a caller-sized buffer.
    pub fn call_buffer(&mut self, input: &[u8], method_name: &str) -> Result<Vec<u8>, WmiError> {
        if input.is_empty() {
            return Err(WmiError::InvalidInput(
                "WMI input buffer must not be empty",
            ));
        }
        if method_name.trim().is_empty() {
            return Err(WmiError::InvalidInput("method name must not be empty"));
        }
        if self.tx.is_none() {
            self.spawn_worker();
        }
        let Some(tx) = self.tx.as_ref() else {
            return Err(WmiError::Com("WMI worker thread is unavailable".into()));
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let request = WorkerRequest {
            input: input.to_vec(),
            method_name: method_name.to_string(),
            reply: reply_tx,
        };
        if tx.send(request).is_err() {
            self.tx = None;
            return Err(WmiError::Com("WMI worker thread is unavailable".into()));
        }
        match reply_rx.recv_timeout(self.timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                // Drop the sender so the worker exits if it ever returns from the
                // hung provider call; the next call gets a fresh connection.
                self.tx = None;
                Err(WmiError::Timeout)
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.tx = None;
                Err(WmiError::Com("WMI worker thread exited".into()))
            }
        }
    }
}

/// One-shot `OemWMIfun` call with a fresh session.
pub fn call_once(command: u64) -> Result<Vec<u8>, WmiError> {
    WmiSession::new().call(command)
}

/// One-shot `call_buffer` with a fresh session.
pub fn call_buffer_once(input: &[u8], method_name: &str) -> Result<Vec<u8>, WmiError> {
    WmiSession::new().call_buffer(input, method_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_command_is_little_endian_and_zero_padded() {
        let input = encode_command(0x0000_0E04);
        assert_eq!(&input[..8], &[0x04, 0x0E, 0, 0, 0, 0, 0, 0]);
        assert!(input[8..].iter().all(|b| *b == 0));

        let input = encode_command(0x0001_0802);
        assert_eq!(&input[..4], &[0x02, 0x08, 0x01, 0x00]);
    }

    #[test]
    fn preferred_instance_suffix_is_case_insensitive() {
        assert!(is_preferred_instance_name("HWMI_0"));
        assert!(is_preferred_instance_name("ACPI\\HWMI_0"));
        assert!(is_preferred_instance_name("hwmi_0"));
        assert!(!is_preferred_instance_name("HWMI_1"));
        assert!(!is_preferred_instance_name("HWMI_00"));
    }

    #[test]
    fn instance_path_escapes_backslash_and_quote() {
        assert_eq!(
            build_instance_path("HWMI_0"),
            r#"OemWMIMethod.InstanceName="HWMI_0""#
        );
        assert_eq!(
            build_instance_path(r#"A\B"C"#),
            r#"OemWMIMethod.InstanceName="A\\B\"C""#
        );
    }

    #[test]
    fn classify_output_matches_csharp_error_codes() {
        assert_eq!(
            classify_bios_output(Some(&[0, 1, 2])).unwrap(),
            vec![0, 1, 2]
        );
        assert!(matches!(
            classify_bios_output(Some(&[0xEE, 0])),
            Err(WmiError::BiosRejected(0xEE))
        ));
        assert!(matches!(
            classify_bios_output(Some(&[])),
            Err(WmiError::BiosRejected(255))
        ));
        assert!(matches!(
            classify_bios_output(None),
            Err(WmiError::EmptyResponse)
        ));
    }

    #[test]
    fn empty_input_is_rejected_before_spawning_work() {
        let mut session = WmiSession::with_timeout(Duration::from_millis(10));
        assert!(matches!(
            session.call_buffer(&[], DEFAULT_METHOD),
            Err(WmiError::InvalidInput(_))
        ));
        assert!(matches!(
            session.call_buffer(&[0; 64], "  "),
            Err(WmiError::InvalidInput(_))
        ));
    }
}

//! Driver and BIOS update service for the Tauri application.
//!
//! This module is deliberately self-contained and synchronous: every network call in
//! `honor-net` blocks, so callers run the heavy methods on a worker thread. It ports the
//! application-side half of the C# `Features/Drivers` implementation: machine identity from
//! the registry (with PowerShell CIM fallback), SetupAPI/ConfigMgr device discovery,
//! orchestration of the HONOR platform and support catalog, driver package
//! download/extraction/signature checks and the elevated `pnputil` export/import worker.
//!
//! No model or machine identifier is hardcoded here. The verified dev-machine shortcut
//! lives in `honor-net`'s catalog scoring code.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use honor_core::i18n::Locale;
use honor_net::drivers::{
    add_missing_catalog_components, are_all_components_answered, check_driver_package_availability,
    check_platform, collect_answered_component_ids, compare_version_parts, compare_versions,
    driver_package_directory, evaluate_support_match, extract_archive,
    extract_archive_with_budget, extract_nested_archives_safely, get_download_url,
    get_support_json, has_conflicting_tied_offerings, is_comparable_version, is_newer_version,
    is_offline_revocation_status, is_pe_executable, is_zip_package, known_support_offerings,
    normalize_release_date, normalize_support_title, parse_catalog_categories,
    parse_service_packages, parse_support_products, parse_transfer_result_json,
    pnputil_export_arguments, pnputil_failure_detail, pnputil_import_arguments,
    preferred_support_endpoints, program_data_result_directory, run_pnputil,
    should_accept_result, should_paint_row_as_updated,
    stable_support_component_id, support_component_id, transfer_result_file, try_product_list,
    version_parts, DriverAvailability, DriverCheckResult, DriverComponent, DriverDownloadPhase,
    DriverDownloadProgress, DriverUpdate, ExtractionBudget, MachineIdentity, SupportEndpoint,
    SupportPackage, UiLanguage, CHINESE_PACKAGE_ENDPOINT, COMPONENT_CATALOG, LAPTOP_PRODUCT_ID,
    MAX_ARCHIVE_ENTRIES, MAX_ENTRY_BYTES, PNPUTIL_TIMEOUT, REBOOT_REQUIRED_EXIT_CODE,
    SUPPORT_REQUEST_CONCURRENCY,
};
pub use honor_net::drivers::{DriverError, DriverTransferResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ===========================================================================
// UI state model
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverEntryKind {
    Bios,
    Driver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverEntryStatus {
    Update,
    Updated,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverTransferKind {
    Export,
    Import,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverResultKind {
    Ok,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverLastResult {
    pub kind: DriverResultKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_count: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reboot_required: Option<bool>,
}

impl DriverLastResult {
    pub fn ok(text_key: impl Into<String>) -> Self {
        Self {
            kind: DriverResultKind::Ok,
            text_key: Some(text_key.into()),
            text: None,
            package_count: None,
            reboot_required: None,
        }
    }

    pub fn ok_with_count(
        text_key: impl Into<String>,
        package_count: i32,
        reboot_required: bool,
    ) -> Self {
        Self {
            kind: DriverResultKind::Ok,
            text_key: Some(text_key.into()),
            text: None,
            package_count: Some(package_count),
            reboot_required: Some(reboot_required),
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            kind: DriverResultKind::Error,
            text_key: None,
            text: Some(text.into()),
            package_count: None,
            reboot_required: None,
        }
    }
}

/// One row of the drivers page. `update` carries the download metadata in memory and is
/// never serialized, keeping the JSON shape exactly what `ui/js/pages/drivers.js` expects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: DriverEntryKind,
    pub category: String,
    pub device_key: Option<String>,
    pub device: String,
    pub date: String,
    pub current: String,
    pub latest: String,
    pub status: DriverEntryStatus,
    pub downloaded: bool,
    #[serde(skip)]
    pub update: Option<DriverUpdate>,
}

/// JSON shape consumed by `ui/js/pages/drivers.js` (`state.drivers`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DriverState {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub bios_version: String,
    #[serde(default)]
    pub checked_at: Option<String>,
    #[serde(default)]
    pub progress: Option<u8>,
    #[serde(default)]
    pub transfer_kind: Option<DriverTransferKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_processed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_total: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_current: Option<String>,
    #[serde(default)]
    pub last_result: Option<DriverLastResult>,
    #[serde(default)]
    pub entries: Vec<DriverEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverCheckOutcome {
    pub state: DriverState,
    pub is_complete: bool,
    pub platform_succeeded: bool,
    pub all_components_answered: bool,
    pub update_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedDriver {
    pub directory: PathBuf,
    pub package_path: PathBuf,
    pub size: u64,
    pub extracted_directory: Option<PathBuf>,
    pub installer_path: Option<PathBuf>,
}

// ===========================================================================
// Machine identity and installed driver discovery
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MachineInfo {
    pub model: String,
    pub serial: String,
    pub bios_version: String,
    pub bios_release_date: String,
    pub sku: String,
    pub family: String,
    pub board_product: String,
    pub system_version: String,
    pub processor_name: String,
    pub memory_gb: i32,
    pub device_type_ex: String,
    pub c_version: String,
    pub identifiers: Vec<String>,
}

impl MachineInfo {
    pub fn machine_identity(&self) -> MachineIdentity {
        let device_name = if !self.device_type_ex.trim().is_empty() {
            self.device_type_ex.trim().to_string()
        } else if !self.model.trim().is_empty() {
            self.model.trim().to_string()
        } else {
            "HONOR".to_string()
        };
        let c_version = if !self.c_version.trim().is_empty() {
            self.c_version.trim().to_string()
        } else {
            self.sku.trim().to_string()
        };
        MachineIdentity {
            device_name,
            c_version,
            processor_name: self.processor_name.clone(),
            memory_gb: self.memory_gb,
            identifiers: self.identifiers.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnpDriver {
    pub name: String,
    pub device_id: String,
    pub version: String,
    pub provider: String,
    pub device_class: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDevice {
    pub name: String,
    pub device_id: String,
    pub pnp_class: String,
}

// ---------------------------------------------------------------------------
// Registry access (HKLM\HARDWARE\DESCRIPTION\System\BIOS and friends)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum RegValue {
    Text(String),
    Multi(Vec<String>),
    Dword(u32),
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn decode_reg_sz(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&units[..len]))
}

fn decode_reg_multi_sz(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let mut result = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for &unit in &units {
        if unit == 0 {
            if current.is_empty() {
                if !result.is_empty() {
                    break;
                }
            } else {
                result.push(String::from_utf16_lossy(&current));
                current.clear();
            }
        } else {
            current.push(unit);
        }
    }
    if !current.is_empty() {
        result.push(String::from_utf16_lossy(&current));
    }
    result
}

fn query_registry(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    name: &str,
) -> Option<RegValue> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_DWORD, REG_EXPAND_SZ,
        REG_MULTI_SZ, REG_SZ, REG_VALUE_TYPE,
    };

    let subkey_w = wide(subkey);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            root,
            windows::core::PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let value_name = wide(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            windows::core::PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || size == 0 {
        unsafe {
            let _ = RegCloseKey(key);
        }
        return None;
    }

    let mut buffer = vec![0u8; size as usize];
    let status = unsafe {
        RegQueryValueExW(
            key,
            windows::core::PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status != ERROR_SUCCESS {
        return None;
    }
    buffer.truncate(size as usize);

    if value_type == REG_SZ || value_type == REG_EXPAND_SZ {
        decode_reg_sz(&buffer).map(RegValue::Text)
    } else if value_type == REG_MULTI_SZ {
        Some(RegValue::Multi(decode_reg_multi_sz(&buffer)))
    } else if value_type == REG_DWORD && buffer.len() >= 4 {
        Some(RegValue::Dword(u32::from_le_bytes([
            buffer[0], buffer[1], buffer[2], buffer[3],
        ])))
    } else {
        None
    }
}

fn query_text(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    name: &str,
) -> Option<String> {
    match query_registry(root, subkey, name)? {
        RegValue::Text(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        RegValue::Dword(value) => Some(value.to_string()),
        RegValue::Multi(_) => None,
    }
}

fn is_placeholder(value: &str) -> bool {
    const PLACEHOLDERS: [&str; 4] = [
        "to be filled by o.e.m.",
        "default string",
        "system product name",
        "system serial number",
    ];
    trimmed_if_placeholder(value).is_empty()
}

fn trimmed_if_placeholder(value: &str) -> String {
    const PLACEHOLDERS: [&str; 4] = [
        "to be filled by o.e.m.",
        "default string",
        "system product name",
        "system serial number",
    ];
    let trimmed = value.trim();
    if trimmed.is_empty()
        || PLACEHOLDERS
            .iter()
            .any(|placeholder| trimmed.eq_ignore_ascii_case(placeholder))
    {
        String::new()
    } else {
        trimmed.to_string()
    }
}

fn clean_value(value: Option<String>) -> String {
    value.map(|text| trimmed_if_placeholder(&text)).unwrap_or_default()
}

fn add_identity(identifiers: &mut Vec<String>, value: &str) {
    let cleaned = trimmed_if_placeholder(value);
    if cleaned.is_empty() {
        return;
    }
    if !identifiers
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&cleaned))
    {
        identifiers.push(cleaned);
    }
}

fn bios_version_from_registry(value: Option<&RegValue>) -> String {
    match value {
        Some(RegValue::Text(text)) => text.trim().to_string(),
        Some(RegValue::Multi(lines)) => lines
            .iter()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

fn total_memory_gb() -> i32 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return 0;
    }
    (status.ullTotalPhys as f64 / 1_073_741_824.0).round() as i32
}

fn read_registry_machine_info() -> MachineInfo {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let bios_key = r"HARDWARE\DESCRIPTION\System\BIOS";
    let honor_key = r"SOFTWARE\HONOR\BIOS";
    let cpu_key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";

    let model = clean_value(query_text(HKEY_LOCAL_MACHINE, bios_key, "SystemProductName"));
    let serial = clean_value(query_text(HKEY_LOCAL_MACHINE, bios_key, "SystemSerialNumber"));
    let bios_raw = query_registry(HKEY_LOCAL_MACHINE, bios_key, "BIOSVersion");
    let bios_version = clean_value(Some(bios_version_from_registry(bios_raw.as_ref())));
    let bios_release_date = clean_value(query_text(
        HKEY_LOCAL_MACHINE,
        bios_key,
        "BIOSReleaseDate",
    ));
    let sku = clean_value(query_text(HKEY_LOCAL_MACHINE, bios_key, "SystemSKU"));
    let family = clean_value(query_text(HKEY_LOCAL_MACHINE, bios_key, "SystemFamily"));
    let board_product = clean_value(query_text(
        HKEY_LOCAL_MACHINE,
        bios_key,
        "BaseBoardProduct",
    ));
    let system_version = clean_value(query_text(HKEY_LOCAL_MACHINE, bios_key, "SystemVersion"));
    let device_type_ex = clean_value(query_text(HKEY_LOCAL_MACHINE, honor_key, "DeviceTypeEx"));
    let c_version = clean_value(query_text(HKEY_LOCAL_MACHINE, honor_key, "CVersion"));
    let processor_name = clean_value(query_text(
        HKEY_LOCAL_MACHINE,
        cpu_key,
        "ProcessorNameString",
    ));

    let _ = HKEY_CURRENT_USER;

    let mut identifiers = Vec::new();
    for value in [
        device_type_ex.as_str(),
        c_version.as_str(),
        model.as_str(),
        family.as_str(),
        sku.as_str(),
        board_product.as_str(),
        system_version.as_str(),
    ] {
        add_identity(&mut identifiers, value);
    }

    MachineInfo {
        model,
        serial,
        bios_version,
        bios_release_date,
        sku,
        family,
        board_product,
        system_version,
        processor_name,
        memory_gb: total_memory_gb(),
        device_type_ex,
        c_version,
        identifiers,
    }
}

// ---------------------------------------------------------------------------
// PowerShell / CIM fallback used only when registry values are missing
// ---------------------------------------------------------------------------

fn run_capture(program: &str, args: &[&str], timeout: Duration) -> Option<(i32, String)> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().ok()?;
    let stdout_handle = child.stdout.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let stderr_handle = child.stderr.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child.wait().ok();
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let stdout = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if timed_out {
        return None;
    }
    let mut text = String::from_utf8_lossy(&stdout).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&stderr).into_owned();
    }
    Some((status.and_then(|status| status.code()).unwrap_or(-1), text))
}

fn powershell_executable() -> String {
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let candidate = system_root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if candidate.is_file() {
        candidate.to_string_lossy().into_owned()
    } else {
        "powershell.exe".to_string()
    }
}

fn run_powershell(script: &str, timeout: Duration) -> Option<String> {
    let prefixed = format!(
        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; $ProgressPreference='SilentlyContinue'; {script}"
    );
    let executable = powershell_executable();
    let args = [
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        prefixed.as_str(),
    ];
    let (code, output) = run_capture(&executable, &args, timeout)?;
    if code != 0 {
        return None;
    }
    let trimmed = output
        .trim()
        .trim_start_matches('\u{feff}')
        .trim()
        .to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn json_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct WmiMachineFallback {
    serial: String,
    bios: String,
    model: String,
    sku: String,
    family: String,
}

fn parse_wmi_machine_json(text: &str) -> Option<WmiMachineFallback> {
    let root: Value = serde_json::from_str(text.trim()).ok()?;
    let object = root.as_object()?;
    let field = |name: &str| {
        object
            .get(name)
            .and_then(|value| match value {
                Value::String(text) => Some(text.trim().to_string()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
            .unwrap_or_default()
    };
    Some(WmiMachineFallback {
        serial: field("Serial"),
        bios: field("Bios"),
        model: field("Model"),
        sku: field("Sku"),
        family: field("Family"),
    })
}

fn query_wmi_machine_fallback() -> WmiMachineFallback {
    let script = "$b=Get-CimInstance Win32_BIOS -ErrorAction SilentlyContinue; \
        $c=Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue; \
        [pscustomobject]@{Serial=$b.SerialNumber;Bios=$b.SMBIOSBIOSVersion;Model=$c.Model;Sku=$c.SystemSKUNumber;Family=$c.SystemFamily} | ConvertTo-Json -Compress";
    run_powershell(script, Duration::from_secs(20))
        .and_then(|text| parse_wmi_machine_json(&text))
        .unwrap_or_default()
}

/// Reads model, serial, BIOS version, processor and catalog identity strings. Registry
/// values are authoritative; a single CIM query fills whichever registry values are absent.
pub fn read_machine_info() -> MachineInfo {
    let mut info = read_registry_machine_info();
    if info.serial.is_empty() || info.bios_version.is_empty() || info.model.is_empty() {
        let fallback = query_wmi_machine_fallback();
        for value in [
            fallback.model.as_str(),
            fallback.sku.as_str(),
            fallback.family.as_str(),
        ] {
            add_identity(&mut info.identifiers, value);
        }
        if info.serial.is_empty() {
            info.serial = clean_value(Some(fallback.serial));
        }
        if info.bios_version.is_empty() {
            info.bios_version = clean_value(Some(fallback.bios));
        }
        if info.model.is_empty() {
            info.model = clean_value(Some(fallback.model));
        }
        if info.sku.is_empty() {
            info.sku = clean_value(Some(fallback.sku));
        }
        if info.family.is_empty() {
            info.family = clean_value(Some(fallback.family));
        }
    }
    if info.model.is_empty() {
        info.model = "HONOR".to_string();
    }
    info
}

// ---------------------------------------------------------------------------
// Native SetupAPI + CfgMgr32 enumeration
// ---------------------------------------------------------------------------

#[repr(C)]
struct DevPropKey {
    fmt_id: windows::core::GUID,
    pid: u32,
}

#[repr(C)]
struct SpDevInfoData {
    cb_size: u32,
    class_guid: windows::core::GUID,
    dev_inst: u32,
    reserved: usize,
}

const DIGCF_PRESENT: u32 = 0x0000_0002;
const DIGCF_ALLCLASSES: u32 = 0x0000_0004;
const INVALID_HANDLE_VALUE: isize = -1;
const DEVPROP_TYPE_STRING: u32 = 18;
const DN_HAS_PROBLEM: u32 = 0x0000_0400;
const CM_PROB_FAILED_INSTALL: u32 = 28;

const fn devpropkey(fmt_id: u128, pid: u32) -> DevPropKey {
    DevPropKey {
        fmt_id: windows::core::GUID::from_u128(fmt_id),
        pid,
    }
}

const DEV_PKEY_NAME: DevPropKey = devpropkey(0xb725f130_47ef_101a_a5f1_02608c9eebac, 10);
const DEV_PKEY_DEVICE_DESC: DevPropKey = devpropkey(0xa45c254e_df1c_4efd_8020_67d146a850e0, 2);
const DEV_PKEY_DEVICE_CLASS: DevPropKey = devpropkey(0xa45c254e_df1c_4efd_8020_67d146a850e0, 9);
const DEV_PKEY_DEVICE_DRIVER_VERSION: DevPropKey =
    devpropkey(0xa8b865dd_2e3d_4094_ad97_e593a70c75d6, 3);
const DEV_PKEY_DEVICE_DRIVER_DESC: DevPropKey =
    devpropkey(0xa8b865dd_2e3d_4094_ad97_e593a70c75d6, 4);
const DEV_PKEY_DEVICE_DRIVER_PROVIDER: DevPropKey =
    devpropkey(0xa8b865dd_2e3d_4094_ad97_e593a70c75d6, 9);

#[link(name = "setupapi")]
unsafe extern "system" {
    fn SetupDiGetClassDevsW(
        class_guid: *const windows::core::GUID,
        enumerator: *const u16,
        hwnd_parent: isize,
        flags: u32,
    ) -> isize;
    fn SetupDiEnumDeviceInfo(
        device_info_set: isize,
        member_index: u32,
        device_info_data: *mut SpDevInfoData,
    ) -> i32;
    fn SetupDiGetDeviceInstanceIdW(
        device_info_set: isize,
        device_info_data: *const SpDevInfoData,
        device_instance_id: *mut u16,
        device_instance_id_size: u32,
        required_size: *mut u32,
    ) -> i32;
    fn SetupDiGetDevicePropertyW(
        device_info_set: isize,
        device_info_data: *const SpDevInfoData,
        property_key: *const DevPropKey,
        property_type: *mut u32,
        property_buffer: *mut u8,
        property_buffer_size: u32,
        required_size: *mut u32,
        flags: u32,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(device_info_set: isize) -> i32;
}

#[link(name = "cfgmgr32")]
unsafe extern "system" {
    fn CM_Get_DevNode_Status(
        status: *mut u32,
        problem_number: *mut u32,
        dev_inst: u32,
        flags: u32,
    ) -> u32;
}

fn read_device_string_property(set: isize, info: &SpDevInfoData, key: &DevPropKey) -> String {
    let mut buffer = vec![0u16; 1024];
    let mut property_type = 0u32;
    let mut required = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            set,
            info,
            key,
            &mut property_type,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 2) as u32,
            &mut required,
            0,
        )
    };
    if ok == 0 || property_type != DEVPROP_TYPE_STRING {
        return String::new();
    }
    let units = ((required as usize) / 2).min(buffer.len());
    let slice = &buffer[..units];
    let len = slice.iter().position(|&unit| unit == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

fn read_device_instance_id(set: isize, info: &SpDevInfoData) -> String {
    let mut buffer = vec![0u16; 1024];
    let mut required = 0u32;
    let ok = unsafe {
        SetupDiGetDeviceInstanceIdW(
            set,
            info,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            &mut required,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let units = ((required as usize) / 2).min(buffer.len());
    let slice = &buffer[..units];
    let len = slice.iter().position(|&unit| unit == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

fn enumerate_pnp_devices_native() -> Option<(Vec<PnpDriver>, Vec<MissingDevice>)> {
    let set = unsafe {
        SetupDiGetClassDevsW(
            std::ptr::null(),
            std::ptr::null(),
            0,
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    };
    if set == INVALID_HANDLE_VALUE || set == 0 {
        return None;
    }

    let mut drivers = Vec::new();
    let mut missing = Vec::new();
    let mut info = SpDevInfoData {
        cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
        class_guid: windows::core::GUID::default(),
        dev_inst: 0,
        reserved: 0,
    };
    let mut index = 0u32;
    loop {
        let ok = unsafe { SetupDiEnumDeviceInfo(set, index, &mut info) };
        if ok == 0 {
            break;
        }
        let device_id = read_device_instance_id(set, &info);
        let version = read_device_string_property(set, &info, &DEV_PKEY_DEVICE_DRIVER_VERSION);
        if !version.trim().is_empty() {
            let mut name = read_device_string_property(set, &info, &DEV_PKEY_DEVICE_DRIVER_DESC);
            if name.is_empty() {
                name = read_device_string_property(set, &info, &DEV_PKEY_NAME);
            }
            let device_class = read_device_string_property(set, &info, &DEV_PKEY_DEVICE_CLASS);
            let provider = read_device_string_property(set, &info, &DEV_PKEY_DEVICE_DRIVER_PROVIDER);
            drivers.push(PnpDriver {
                name,
                device_id: device_id.clone(),
                version,
                provider,
                device_class,
            });
        }

        let mut status = 0u32;
        let mut problem = 0u32;
        let status_code = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, info.dev_inst, 0) };
        if status_code == 0 && (status & DN_HAS_PROBLEM) != 0 && problem == CM_PROB_FAILED_INSTALL {
            let mut name = read_device_string_property(set, &info, &DEV_PKEY_NAME);
            if name.is_empty() {
                name = read_device_string_property(set, &info, &DEV_PKEY_DEVICE_DESC);
            }
            let pnp_class = read_device_string_property(set, &info, &DEV_PKEY_DEVICE_CLASS);
            missing.push(MissingDevice {
                name,
                device_id,
                pnp_class,
            });
        }
        index += 1;
    }
    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    Some((drivers, missing))
}

fn parse_wmi_drivers_json(text: &str) -> Vec<PnpDriver> {
    let Ok(root) = serde_json::from_str::<Value>(text.trim()) else {
        return Vec::new();
    };
    let items: Vec<&Value> = match &root {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![&root],
        _ => Vec::new(),
    };
    let mut drivers = Vec::new();
    for item in items {
        let version = json_text(item, "DriverVersion").unwrap_or_default();
        if version.trim().is_empty() {
            continue;
        }
        drivers.push(PnpDriver {
            name: json_text(item, "DeviceName").unwrap_or_default(),
            device_id: json_text(item, "DeviceID").unwrap_or_default(),
            version,
            provider: json_text(item, "DriverProviderName").unwrap_or_default(),
            device_class: json_text(item, "DeviceClass").unwrap_or_default(),
        });
    }
    drivers
}

fn parse_wmi_missing_json(text: &str) -> Vec<MissingDevice> {
    let Ok(root) = serde_json::from_str::<Value>(text.trim()) else {
        return Vec::new();
    };
    let items: Vec<&Value> = match &root {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![&root],
        _ => Vec::new(),
    };
    items
        .into_iter()
        .map(|item| MissingDevice {
            name: json_text(item, "Name").unwrap_or_default(),
            device_id: json_text(item, "DeviceID").unwrap_or_default(),
            pnp_class: json_text(item, "PNPClass").unwrap_or_default(),
        })
        .collect()
}

fn enumerate_pnp_devices_wmi() -> (Vec<PnpDriver>, Vec<MissingDevice>) {
    let drivers_script = "Get-CimInstance -ClassName Win32_PnPSignedDriver -ErrorAction SilentlyContinue \
        | Where-Object { $_.DriverVersion } \
        | Select-Object DeviceName,DeviceID,DriverVersion,DriverProviderName,DeviceClass \
        | ConvertTo-Json -Compress";
    let missing_script = "Get-CimInstance -ClassName Win32_PnPEntity -ErrorAction SilentlyContinue \
        | Where-Object { $_.ConfigManagerErrorCode -eq 28 } \
        | Select-Object Name,DeviceID,PNPClass \
        | ConvertTo-Json -Compress";
    let drivers = run_powershell(drivers_script, Duration::from_secs(60))
        .map(|text| parse_wmi_drivers_json(&text))
        .unwrap_or_default();
    let missing = run_powershell(missing_script, Duration::from_secs(60))
        .map(|text| parse_wmi_missing_json(&text))
        .unwrap_or_default();
    (drivers, missing)
}

fn enumerate_pnp_devices() -> (Vec<PnpDriver>, Vec<MissingDevice>) {
    if let Some(result) = enumerate_pnp_devices_native() {
        return result;
    }
    crate::log::error("SetupAPI device enumeration failed; falling back to PowerShell CIM");
    enumerate_pnp_devices_wmi()
}

// ---------------------------------------------------------------------------
// Component matching (pure, unit-tested)
// ---------------------------------------------------------------------------

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn has_word(text: &str, value: &str) -> bool {
    let haystack = text.to_lowercase();
    let needle = value.to_lowercase();
    if needle.is_empty() {
        return true;
    }
    let mut start = 0usize;
    while start <= haystack.len() {
        let Some(offset) = haystack[start..].find(&needle) else {
            return false;
        };
        let index = start + offset;
        let end = index + needle.len();
        let before_ok = haystack[..index]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric());
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = index + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

fn has(driver: &PnpDriver, value: &str) -> bool {
    let short_word = value.chars().count() <= 4 && value.chars().all(|ch| ch.is_alphanumeric());
    if short_word {
        has_word(&driver.name, value)
    } else {
        contains_ignore_case(&driver.name, value)
    }
}

fn id_has(driver: &PnpDriver, value: &str) -> bool {
    contains_ignore_case(&driver.device_id, value)
}

fn class_is(driver: &PnpDriver, value: &str) -> bool {
    driver.device_class.eq_ignore_ascii_case(value)
}

fn starts_with_ignore_case(value: &str, prefix: &str) -> bool {
    value.len() >= prefix.len()
        && value
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_generic_provider(driver: &PnpDriver) -> bool {
    driver.provider.trim().is_empty()
        || contains_ignore_case(&driver.provider, "Microsoft")
        || contains_ignore_case(&driver.provider, "Standard")
}

fn is_display_adapter(driver: &PnpDriver, vendor_id: &str) -> bool {
    (class_is(driver, "DISPLAY") || has(driver, "graphics") || has(driver, "arc(tm)"))
        && id_has(driver, vendor_id)
        && !is_generic_provider(driver)
}

fn find_vid_pid(device_id: &str) -> Option<String> {
    let lower = device_id.to_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0usize;
    while index + 14 <= bytes.len() {
        if &bytes[index..index + 4] == b"vid_" {
            let is_hex = |range: std::ops::Range<usize>| {
                bytes[range].iter().all(|byte| byte.is_ascii_hexdigit())
            };
            if index + 14 <= bytes.len()
                && is_hex(index + 4..index + 8)
                && &bytes[index + 8..index + 13] == b"&pid_"
                && is_hex(index + 13..index + 17)
            {
                return Some(device_id[index..index + 17].to_ascii_uppercase());
            }
        }
        index += 1;
    }
    None
}

fn fingerprint_package_type(driver: &PnpDriver) -> String {
    find_vid_pid(&driver.device_id).unwrap_or_default()
}

fn select_representative<'a>(matches: &[&'a PnpDriver]) -> Option<&'a PnpDriver> {
    if matches.is_empty() {
        return None;
    }
    let vendor_matches: Vec<&PnpDriver> = matches
        .iter()
        .copied()
        .filter(|driver| !is_generic_provider(driver))
        .collect();
    let candidates = if vendor_matches.is_empty() {
        matches.to_vec()
    } else {
        vendor_matches
    };

    let mut groups: Vec<(String, Vec<&PnpDriver>)> = Vec::new();
    for driver in candidates {
        if let Some((_, list)) = groups
            .iter_mut()
            .find(|(version, _)| version.eq_ignore_ascii_case(&driver.version))
        {
            list.push(driver);
        } else {
            groups.push((driver.version.clone(), vec![driver]));
        }
    }
    groups.sort_by(|left, right| {
        right
            .1
            .len()
            .cmp(&left.1.len())
            .then_with(|| {
                compare_version_parts(&version_parts(&right.0), &version_parts(&left.0))
            })
    });
    let group = &groups.first()?.1;
    group
        .iter()
        .copied()
        .min_by(|left, right| {
            left.name
                .to_ascii_lowercase()
                .cmp(&right.name.to_ascii_lowercase())
        })
}

fn add_matched(
    components: &mut Vec<DriverComponent>,
    drivers: &[PnpDriver],
    id: i32,
    name: &str,
    display_name: &str,
    predicates: &[fn(&PnpDriver) -> bool],
    package_type: Option<fn(&PnpDriver) -> String>,
    app_name: Option<&str>,
) {
    for predicate in predicates {
        let matches: Vec<&PnpDriver> = drivers.iter().filter(|driver| predicate(driver)).collect();
        let Some(representative) = select_representative(&matches) else {
            continue;
        };
        let mut component = DriverComponent::new(
            id,
            name,
            display_name,
            representative.version.clone(),
            package_type
                .map(|resolver| resolver(representative))
                .unwrap_or_default(),
        );
        if !representative.name.trim().is_empty() {
            component.device_name = Some(representative.name.clone());
        }
        component.app_name = app_name.map(str::to_string);
        components.push(component);
        return;
    }
}

/// Pure port of `DriverUpdateService.ReadInstalledComponents` after enumeration.
pub fn build_installed_components(
    drivers: &[PnpDriver],
    missing: &[MissingDevice],
    bios_version: &str,
    bios_package_type: &str,
) -> Vec<DriverComponent> {
    let mut components = Vec::new();
    add_matched(
        &mut components,
        drivers,
        87,
        "VDisplay",
        "Virtual Display",
        &[|driver| has(driver, "virtual display")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        88,
        "VHID",
        "Virtual HID",
        &[|driver| has(driver, "virtual hid")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        12,
        "WDT",
        "Watchdog",
        &[
            |driver| has(driver, "wdtdevice"),
            |driver| id_has(driver, "WDT0001"),
        ],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        1,
        "Chipset",
        "Chipset",
        &[
            |driver| has(driver, "lpc"),
            |driver| has(driver, "espi"),
            |driver| has(driver, "smbus"),
            |driver| has(driver, "chipset"),
        ],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        2,
        "ME",
        "Intel Management Engine",
        &[|driver| has(driver, "management engine interface")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        3,
        "Graphics",
        "Graphics",
        &[
            |driver| is_display_adapter(driver, "VEN_8086"),
            |driver| is_display_adapter(driver, "VEN_1002"),
            |driver| is_display_adapter(driver, "VEN_10DE"),
        ],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        4,
        "SerialIO",
        "Serial IO",
        &[|driver| has(driver, "serial io")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        6,
        "DPTF",
        "Platform framework",
        &[
            |driver| has(driver, "innovation platform framework manager"),
            |driver| has(driver, "dynamic platform and thermal framework"),
        ],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        14,
        "Audio",
        "Audio",
        &[|driver| id_has(driver, "FUNC_01") && has(driver, "audio")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        15,
        "WiFi",
        "Wi-Fi",
        &[|driver| {
            class_is(driver, "NET")
                && (starts_with_ignore_case(&driver.device_id, "PCI\\")
                    || starts_with_ignore_case(&driver.device_id, "USB\\"))
                && (has(driver, "wi-fi")
                    || has(driver, "wifi")
                    || has(driver, "wireless")
                    || has(driver, "wlan"))
                && !has(driver, "virtual")
                && !is_generic_provider(driver)
        }],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        16,
        "BT",
        "Bluetooth",
        &[|driver| {
            (class_is(driver, "BLUETOOTH") || has(driver, "bluetooth"))
                && !is_generic_provider(driver)
        }],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        18,
        "EgisFingerPrint",
        "Fingerprint",
        &[|driver| class_is(driver, "BIOMETRIC") || has(driver, "fingerprint")],
        Some(fingerprint_package_type),
        None,
    );
    add_matched(
        &mut components,
        drivers,
        41,
        "Monitor",
        "Monitor",
        &[|driver| {
            (class_is(driver, "MONITOR")
                || starts_with_ignore_case(&driver.device_id, "DISPLAY\\")
                || starts_with_ignore_case(&driver.device_id, "MONITOR\\"))
                && !is_generic_provider(driver)
        }],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        52,
        "NFC",
        "NFC",
        &[
            |driver| has(driver, "nfc"),
            |driver| id_has(driver, "NTAG"),
        ],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        55,
        "PPM",
        "Intel PPM",
        &[|driver| has(driver, "ppm provisioning")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        56,
        "TXT",
        "Intel TXT",
        &[|driver| has(driver, "txt authenticated")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        65,
        "ISST",
        "Intel Smart Sound",
        &[|driver| has(driver, "smart sound")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        73,
        "iPMT",
        "Intel PMT",
        &[|driver| has(driver, "platform monitoring technology")],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        74,
        "NPU",
        "Intel NPU",
        &[|driver| {
            !has(driver, "gaussian")
                && !has(driver, "gna")
                && (class_is(driver, "COMPUTEACCELERATOR")
                    || class_is(driver, "NEURALPROCESSOR")
                    || has(driver, "npu")
                    || has(driver, "neural processor")
                    || has(driver, "ai boost"))
        }],
        None,
        None,
    );
    add_matched(
        &mut components,
        drivers,
        76,
        "LuxvisionsCameraDrv",
        "Camera",
        &[|driver| {
            (class_is(driver, "CAMERA") || class_is(driver, "IMAGE") || has(driver, "camera"))
                && !is_generic_provider(driver)
        }],
        None,
        Some("HonorCamera"),
    );
    add_matched(
        &mut components,
        drivers,
        78,
        "MEP",
        "Windows Studio Effects",
        &[|driver| {
            id_has(driver, "MEP_")
                && (has(driver, "windows camera effects")
                    || has(driver, "windows studio effects"))
        }],
        None,
        None,
    );

    let bios_version = bios_version.trim();
    if !bios_version.is_empty() {
        components.push(DriverComponent::new(
            23,
            "BIOS",
            "BIOS",
            bios_version,
            bios_package_type.trim(),
        ));
    }

    let mut sorted_missing: Vec<&MissingDevice> = missing.iter().collect();
    sorted_missing.sort_by(|left, right| {
        left.device_id
            .to_ascii_lowercase()
            .cmp(&right.device_id.to_ascii_lowercase())
    });
    let mut missing_id = -1i32;
    for device in sorted_missing {
        let display_name = if device.name.trim().is_empty() {
            "Unknown device".to_string()
        } else {
            device.name.clone()
        };
        let mut component = DriverComponent::new(
            missing_id,
            "MissingDevice",
            display_name,
            "0",
            device.pnp_class.clone(),
        );
        component.device_name = Some(device.device_id.clone());
        components.push(component);
        missing_id -= 1;
    }

    let mut seen = BTreeSet::new();
    components.retain(|component| seen.insert(component.id));
    components
}

fn read_installed_components_with(info: &MachineInfo) -> Vec<DriverComponent> {
    let (drivers, missing) = enumerate_pnp_devices();
    build_installed_components(&drivers, &missing, &info.bios_version, &info.model)
}

/// Enumerates installed driver components (same set as the C# `ReadInstalledComponents`).
pub fn read_installed_components() -> Vec<DriverComponent> {
    let info = read_machine_info();
    read_installed_components_with(&info)
}

// ===========================================================================
// Update check orchestration
// ===========================================================================

fn platform_language(locale: Locale) -> &'static str {
    match locale {
        Locale::Zh => "zh-CN",
        Locale::Ru => "ru-RU",
        Locale::En => "en-US",
    }
}

fn support_language(locale: Locale) -> UiLanguage {
    match locale {
        Locale::Zh => UiLanguage::Chinese,
        Locale::Ru => UiLanguage::Russian,
        Locale::En => UiLanguage::English,
    }
}

fn format_local_hms(hour: u16, minute: u16, second: u16) -> String {
    format!("{hour:02}:{minute:02}:{second:02}")
}

fn local_time_hms() -> String {
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format_local_hms(now.wHour, now.wMinute, now.wSecond)
}

fn format_date_parts(year: u16, month: u16, day: u16) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

fn local_date_ymd() -> String {
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format_date_parts(now.wYear, now.wMonth, now.wDay)
}

fn format_utc_timestamp(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
) -> String {
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milliseconds:03}Z"
    )
}

fn utc_now_iso() -> String {
    let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
    format_utc_timestamp(
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
        now.wMilliseconds,
    )
}

/// Nanoseconds since the Unix epoch of the current UTC time, matching the timestamp parser
/// used by the transfer result acceptance check.
pub fn now_utc_nanos() -> i128 {
    honor_net::drivers::parse_utc_timestamp_nanos(&utc_now_iso()).unwrap_or(0)
}

fn format_os_version(major: u32, minor: u32, build: &str) -> String {
    let build = build.trim();
    if build.is_empty() {
        format!("Microsoft Windows NT {major}.{minor}")
    } else {
        format!("Microsoft Windows NT {major}.{minor}.{build}")
    }
}

fn windows_version_string() -> String {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let major = match query_registry(HKEY_LOCAL_MACHINE, key, "CurrentMajorVersionNumber") {
        Some(RegValue::Dword(value)) => value,
        _ => 10,
    };
    let minor = match query_registry(HKEY_LOCAL_MACHINE, key, "CurrentMinorVersionNumber") {
        Some(RegValue::Dword(value)) => value,
        _ => 0,
    };
    let build = query_text(HKEY_LOCAL_MACHINE, key, "CurrentBuildNumber").unwrap_or_default();
    format_os_version(major, minor, &build)
}

/// Interface language used for catalog selection and platform requests.
pub fn detect_ui_locale() -> Locale {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    if let Some(text) = query_text(HKEY_CURRENT_USER, r"Software\HonorMagicBookHelper", "InterfaceLanguage")
    {
        if let Some(locale) = Locale::parse(&text) {
            return locale;
        }
    }
    let _ = HKEY_LOCAL_MACHINE;
    let system = query_text(HKEY_CURRENT_USER, r"Control Panel\International", "LocaleName")
        .unwrap_or_default();
    if system.trim().is_empty() {
        Locale::En
    } else {
        Locale::from_system_language(&system)
    }
}

fn parallel_map_ordered<T, R, F>(items: &[T], limit: usize, function: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let worker_count = limit.max(1).min(items.len());
    let next_index = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = (0..items.len()).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                let index = next_index.fetch_add(1, Ordering::SeqCst);
                if index >= items.len() {
                    break;
                }
                let value = function(&items[index]);
                if let Ok(mut slot) = results[index].lock() {
                    *slot = Some(value);
                }
            });
        }
    });
    results
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .ok()
                .flatten()
                .expect("worker produced a result for every item")
        })
        .collect()
}

fn select_best_update(mut group: Vec<&DriverUpdate>) -> Option<DriverUpdate> {
    group.sort_by(|left, right| {
        let left_comparable =
            is_comparable_version(&left.version, &left.component.current_version);
        let right_comparable =
            is_comparable_version(&right.version, &right.component.current_version);
        right_comparable
            .cmp(&left_comparable)
            .then_with(|| {
                compare_version_parts(&version_parts(&right.version), &version_parts(&left.version))
            })
    });
    group.first().map(|update| (*update).clone())
}

fn merge_updates(api: &[DriverUpdate], site: &[DriverUpdate]) -> Vec<DriverUpdate> {
    let mut groups: Vec<(i32, Vec<&DriverUpdate>)> = Vec::new();
    for update in api.iter().chain(site.iter()) {
        if let Some((_, list)) = groups
            .iter_mut()
            .find(|(id, _)| *id == update.component.id)
        {
            list.push(update);
        } else {
            groups.push((update.component.id, vec![update]));
        }
    }
    groups
        .into_iter()
        .filter_map(|(_, group)| select_best_update(group))
        .collect()
}

fn merge_components(
    request_components: &[DriverComponent],
    site_components: &[DriverComponent],
) -> Vec<DriverComponent> {
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for component in request_components.iter().chain(site_components.iter()) {
        if seen.insert(component.id) {
            result.push(component.clone());
        }
    }
    result
}

fn filter_available_updates(updates: &[DriverUpdate]) -> (Vec<DriverUpdate>, bool) {
    let mut resolved: Vec<Option<String>> = vec![None; updates.len()];
    let mut groups: Vec<(String, usize)> = Vec::new();
    let mut group_index: BTreeMap<String, usize> = BTreeMap::new();
    for (index, update) in updates.iter().enumerate() {
        match get_download_url(&update.download_base_url) {
            Ok(url) => {
                let key = url.as_str().to_string();
                resolved[index] = Some(key.clone());
                if !group_index.contains_key(&key) {
                    group_index.insert(key.clone(), groups.len());
                    groups.push((key, index));
                }
            }
            Err(error) => {
                crate::log::error(&format!(
                    "Ignoring driver package with invalid URL: {} {} ({error})",
                    update.component.name, update.version
                ));
            }
        }
    }

    let probes = parallel_map_ordered(&groups, SUPPORT_REQUEST_CONCURRENCY, |(url, first_index)| {
        match check_driver_package_availability(&updates[*first_index]) {
            Ok(DriverAvailability::Available) => (true, false),
            Ok(DriverAvailability::Missing) => {
                crate::log::info(&format!(
                    "Ignoring missing driver package: {} {} on {url}",
                    updates[*first_index].component.name, updates[*first_index].version
                ));
                (false, false)
            }
            Ok(DriverAvailability::Unverified) => (true, true),
            Err(error) => {
                crate::log::error(&format!(
                    "Driver package availability check failed for {url}: {error}"
                ));
                (true, true)
            }
        }
    });

    let mut keep_group = vec![false; groups.len()];
    let mut unverified = false;
    for (index, (keep, probe_unverified)) in probes.into_iter().enumerate() {
        keep_group[index] = keep;
        unverified |= probe_unverified;
    }

    let mut kept = Vec::new();
    for (index, update) in updates.iter().enumerate() {
        let Some(key) = resolved[index].as_ref() else {
            continue;
        };
        let Some(&group) = group_index.get(key) else {
            continue;
        };
        if keep_group[group] {
            kept.push(update.clone());
        }
    }
    (kept, unverified)
}

fn resolve_support_offerings(
    endpoint: SupportEndpoint,
    machine: &MachineIdentity,
) -> Vec<String> {
    let params = [
        ("productLevel", "lv3"),
        ("productId", LAPTOP_PRODUCT_ID),
    ];
    let series =
        match get_support_json(endpoint, "/ccpc/queryNewCommodityList/1000", &params) {
            Ok(root) => root,
            Err(error) => {
                crate::log::error(&format!(
                    "HONOR support product tree failed for {}: {error}",
                    endpoint.country_code
                ));
                return Vec::new();
            }
        };
    let Some(list) = try_product_list(&series) else {
        return Vec::new();
    };
    let product_ids: Vec<String> = list
        .iter()
        .filter_map(|item| json_text(item, "productId"))
        .filter(|id| !id.trim().is_empty())
        .collect();
    let fetched = parallel_map_ordered(&product_ids, SUPPORT_REQUEST_CONCURRENCY, |product_id| {
        let params = [
            ("productLevel", "lv5"),
            ("productId", product_id.as_str()),
        ];
        match get_support_json(endpoint, "/ccpc/queryNewCommodityList/1000", &params) {
            Ok(root) => parse_support_products(&root),
            Err(error) => {
                crate::log::error(&format!(
                    "HONOR support product list failed for {}: {error}",
                    endpoint.country_code
                ));
                Vec::new()
            }
        }
    });
    let products = fetched.into_iter().flatten().collect::<Vec<_>>();
    let diagnosis = evaluate_support_match(&products, machine);
    if diagnosis.offerings.is_empty() {
        crate::log::info(&format!(
            "HONOR support match on {}: basis={}, ambiguous={}, reason={}",
            endpoint.country_code,
            diagnosis.basis,
            diagnosis.ambiguous,
            diagnosis.reason.as_deref().unwrap_or("none")
        ));
    }
    diagnosis.offerings
}

fn component_for_support_package(
    package: &SupportPackage,
    installed: &BTreeMap<i32, &DriverComponent>,
) -> (i32, DriverComponent, bool) {
    let mut id = support_component_id(&package.title, &package.category_id);
    if id > 0 {
        if let Some(component) = installed.get(&id) {
            return (id, (*component).clone(), false);
        }
    }
    if id <= 0 {
        id = stable_support_component_id(&format!("{}|{}", package.category_id, package.title));
    }
    let catalog_item = COMPONENT_CATALOG.iter().find(|item| item.id == id);
    let name = catalog_item
        .map(|item| item.name)
        .unwrap_or(package.title.as_str());
    let display_name = catalog_item
        .map(|item| item.display_name)
        .unwrap_or(package.category_name.as_str());
    let mut component = DriverComponent::new(id, name, display_name, "0", "");
    component.device_name = Some(normalize_support_title(&package.title, &package.version));
    component.app_name = catalog_item.and_then(|item| item.app_name).map(str::to_string);
    (id, component, true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OfferingPackages {
    discovered: Vec<DriverComponent>,
    updates: Vec<DriverUpdate>,
    versions: BTreeMap<i32, String>,
    incomplete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SupportPackagesResult {
    components: Vec<DriverComponent>,
    updates: Vec<DriverUpdate>,
    available_versions: BTreeMap<i32, String>,
    ambiguous: bool,
    incomplete: bool,
}

fn read_support_packages(
    endpoint: SupportEndpoint,
    offering_codes: &[String],
    installed_components: &[DriverComponent],
) -> Result<SupportPackagesResult, ()> {
    let by_id: BTreeMap<i32, &DriverComponent> = installed_components
        .iter()
        .map(|component| (component.id, component))
        .collect();
    let mut per_offering: Vec<OfferingPackages> = Vec::with_capacity(offering_codes.len());
    let mut incomplete = false;

    for offering_code in offering_codes {
        let catalog_params = [
            ("knowTypeId", "63"),
            ("orderType", "1"),
            ("page", "1"),
            ("pageSize", "100"),
            ("offeringCode", offering_code.as_str()),
            ("cflag", "1"),
        ];
        let catalog = get_support_json(
            endpoint,
            "/knowledgeBase/getKnowCatalog/1000",
            &catalog_params,
        )
        .map_err(|error| {
            crate::log::error(&format!(
                "HONOR support catalog failed for {offering_code} ({}): {error}",
                endpoint.country_code
            ));
        })?;
        let Some(categories) = parse_catalog_categories(&catalog) else {
            incomplete = true;
            crate::log::error(&format!(
                "HONOR support catalog response for offering '{offering_code}' was missing catalogList"
            ));
            continue;
        };

        let package_results = parallel_map_ordered(
            &categories,
            SUPPORT_REQUEST_CONCURRENCY,
            |category| -> Result<Option<Vec<SupportPackage>>, ()> {
                let params = [
                    ("knowTypeId", category.id.as_str()),
                    ("orderType", "1"),
                    ("page", "1"),
                    ("pageSize", "999"),
                    ("offeringCode", offering_code.as_str()),
                    ("driverDown", "true"),
                    ("cflag", "1"),
                ];
                let root = get_support_json(
                    CHINESE_PACKAGE_ENDPOINT,
                    "/knowledgeBase/getServicePolicy/1000",
                    &params,
                )
                .map_err(|error| {
                    crate::log::error(&format!(
                        "HONOR support package list failed for '{offering_code}' category '{}': {error}",
                        category.id
                    ));
                })?;
                Ok(parse_service_packages(&root, &category.id, &category.name))
            },
        );

        let mut discovered = Vec::new();
        let mut updates = Vec::new();
        let mut versions: BTreeMap<i32, String> = BTreeMap::new();
        for (category, result) in categories.iter().zip(package_results.into_iter()) {
            let Some(packages) = result? else {
                incomplete = true;
                crate::log::error(&format!(
                    "HONOR support package list for offering '{offering_code}' category '{}' was missing detailList",
                    category.id
                ));
                continue;
            };
            for package in packages {
                let (id, component, is_discovered) =
                    component_for_support_package(&package, &by_id);
                if is_discovered {
                    discovered.push(component.clone());
                }
                let replace = versions
                    .get(&id)
                    .is_none_or(|known| compare_versions(&package.version, known) > 0);
                if replace {
                    versions.insert(id, package.version.clone());
                }
                let title = normalize_support_title(&package.title, &package.version);
                updates.push(DriverUpdate {
                    component,
                    is_update: is_newer_version(
                        &package.version,
                        // `component` above owns the version; re-read the current version
                        // from the installed map when present.
                        installed_components
                            .iter()
                            .find(|installed| installed.id == id)
                            .map(|installed| installed.current_version.as_str())
                            .unwrap_or("0"),
                    ),
                    version: package.version.clone(),
                    version_id: String::new(),
                    download_base_url: package.url.clone(),
                    size: 0,
                    sha256: None,
                    release_date: normalize_release_date(package.update_time.as_deref()),
                    package_title: Some(title),
                });
            }
        }
        per_offering.push(OfferingPackages {
            discovered,
            updates,
            versions,
            incomplete: false,
        });
    }

    let per_offering_versions: Vec<BTreeMap<i32, String>> = per_offering
        .iter()
        .map(|offering| offering.versions.clone())
        .collect();
    if has_conflicting_tied_offerings(&per_offering_versions) {
        crate::log::error(&format!(
            "Ambiguous tied HONOR support offerings ({}) disagreed on BIOS or board drivers; skipping support catalog merge",
            offering_codes.join(", ")
        ));
        return Ok(SupportPackagesResult {
            components: Vec::new(),
            updates: Vec::new(),
            available_versions: BTreeMap::new(),
            ambiguous: true,
            incomplete: false,
        });
    }

    let mut discovered: BTreeMap<i32, DriverComponent> = BTreeMap::new();
    let mut updates = Vec::new();
    let mut versions: BTreeMap<i32, String> = BTreeMap::new();
    for offering in per_offering {
        for component in offering.discovered {
            discovered.entry(component.id).or_insert(component);
        }
        for (id, version) in offering.versions {
            let replace = versions
                .get(&id)
                .is_none_or(|known| compare_versions(&version, known) > 0);
            if replace {
                versions.insert(id, version);
            }
        }
        updates.extend(offering.updates);
    }
    Ok(SupportPackagesResult {
        components: discovered.into_values().collect(),
        updates,
        available_versions: versions,
        ambiguous: false,
        incomplete: !offering_codes.is_empty() && incomplete,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SupportSiteCheck {
    components: Vec<DriverComponent>,
    updates: Vec<DriverUpdate>,
    available_versions: BTreeMap<i32, String>,
    is_complete: bool,
}

impl SupportSiteCheck {
    fn empty() -> Self {
        Self {
            components: Vec::new(),
            updates: Vec::new(),
            available_versions: BTreeMap::new(),
            is_complete: false,
        }
    }
}

fn check_support_site(
    machine: &MachineIdentity,
    components: &[DriverComponent],
    locale: Locale,
) -> SupportSiteCheck {
    let endpoints = preferred_support_endpoints(support_language(locale));
    let known_offerings = known_support_offerings(machine);
    let mut had_failure = false;
    for endpoint in endpoints {
        let offerings = if known_offerings.is_empty() {
            resolve_support_offerings(endpoint, machine)
        } else {
            known_offerings.clone()
        };
        if offerings.is_empty() {
            continue;
        }
        match read_support_packages(endpoint, &offerings, components) {
            Err(()) => {
                had_failure = true;
            }
            Ok(result) => {
                if result.ambiguous {
                    had_failure = true;
                    continue;
                }
                if !result.updates.is_empty() {
                    crate::log::info(&format!(
                        "Official HONOR support matched {}; {} package(s) (incomplete={})",
                        offerings.join(","),
                        result.updates.len(),
                        result.incomplete
                    ));
                    return SupportSiteCheck {
                        components: result.components,
                        updates: result.updates,
                        available_versions: result.available_versions,
                        is_complete: !result.incomplete,
                    };
                }
                if result.incomplete {
                    had_failure = true;
                    break;
                }
            }
        }
    }
    crate::log::info(&format!(
        "Official HONOR support has no catalog match for {}/{} (hadFailure={had_failure})",
        machine.device_name, machine.c_version
    ));
    SupportSiteCheck::empty()
}

/// Runs the platform check and the support catalog check, merging their answers exactly like
/// `DriverUpdateService.CheckAsync`. Individual network failures are reported through
/// `platform_succeeded` / `is_complete` instead of aborting; the returned result carries the
/// merged component list, best update per component and answered component ids.
pub fn check_driver_updates(
    installed: &[DriverComponent],
    machine: &MachineIdentity,
    helper_version: &str,
    locale: Locale,
    os_version: &str,
) -> DriverCheckResult {
    let request_components = add_missing_catalog_components(installed);
    let server_components: Vec<DriverComponent> = request_components
        .iter()
        .filter(|component| component.id > 0)
        .cloned()
        .collect();
    crate::log::info(&format!(
        "Checking HONOR driver updates for {}/{}; {} detected, {} requested",
        machine.device_name,
        machine.c_version,
        installed.len(),
        server_components.len()
    ));

    let platform_result = check_platform(
        &server_components,
        machine,
        helper_version,
        platform_language(locale),
        os_version,
    );
    let (api_updates, api_versions, platform_succeeded) = match platform_result {
        Ok((updates, versions)) => (updates, versions, true),
        Err(error) => {
            crate::log::info(&format!(
                "HONOR update platform request failed; using support catalog: {error}"
            ));
            (Vec::new(), BTreeMap::new(), false)
        }
    };

    let (available_api_updates, platform_unverified) = filter_available_updates(&api_updates);
    let platform_has_missing =
        available_api_updates.len() < api_updates.len() || platform_unverified;
    let platform_covered_ids: BTreeSet<i32> = available_api_updates
        .iter()
        .map(|update| update.component.id)
        .collect();
    let platform_covers_request = server_components
        .iter()
        .all(|component| platform_covered_ids.contains(&component.id));

    let site = if platform_succeeded
        && !platform_has_missing
        && platform_covers_request
        && (!available_api_updates.is_empty() || !api_versions.is_empty())
    {
        crate::log::info("HONOR update platform covered every requested component; skipping support catalog");
        SupportSiteCheck {
            components: Vec::new(),
            updates: Vec::new(),
            available_versions: BTreeMap::new(),
            is_complete: true,
        }
    } else {
        check_support_site(machine, &server_components, locale)
    };

    let (available_site_updates, _site_unverified) = filter_available_updates(&site.updates);
    let updates = merge_updates(&available_api_updates, &available_site_updates);

    let api_version_ids: Vec<i32> = api_versions.keys().copied().collect();
    let api_update_ids: Vec<i32> = available_api_updates
        .iter()
        .map(|update| update.component.id)
        .collect();
    let site_version_ids: Vec<i32> = site.available_versions.keys().copied().collect();
    let site_update_ids: Vec<i32> = available_site_updates
        .iter()
        .map(|update| update.component.id)
        .collect();
    let sources: [&[i32]; 4] = [
        api_version_ids.as_slice(),
        api_update_ids.as_slice(),
        site_version_ids.as_slice(),
        site_update_ids.as_slice(),
    ];
    let answered_component_ids = collect_answered_component_ids(&sources);

    let mut available_versions = api_versions;
    for (id, version) in &site.available_versions {
        let replace = available_versions
            .get(id)
            .is_none_or(|known| compare_versions(version, known) > 0);
        if replace {
            available_versions.insert(*id, version.clone());
        }
    }

    let components = merge_components(&request_components, &site.components);
    let update_count = updates.iter().filter(|update| update.is_update).count();
    crate::log::info(&format!(
        "HONOR driver update check completed; {update_count} update(s), {} package(s)",
        updates.len()
    ));

    DriverCheckResult {
        components,
        updates,
        available_versions,
        is_complete: site.is_complete,
        platform_succeeded,
        answered_component_ids,
    }
}

// ===========================================================================
// State mapping (pure)
// ===========================================================================

fn is_readable_version(version: &str) -> bool {
    let trimmed = version.trim();
    !trimmed.is_empty() && trimmed != "0"
}

/// Row category label matching the frontend translation keys (`drivers.cat.*`).
pub fn category_label(component: &DriverComponent) -> String {
    match component.id {
        1 | 2 | 4 | 6 | 12 | 55 | 56 | 65 | 73 | 74 => "Chipset".to_string(),
        3 | 87 => "Graphics".to_string(),
        14 => "Audio".to_string(),
        15 => "Networking".to_string(),
        16 => "Bluetooth".to_string(),
        18 => "Fingerprint".to_string(),
        41 => "Monitor".to_string(),
        52 => "NFC".to_string(),
        76 | 78 => "Camera".to_string(),
        88 => "Software and utilities".to_string(),
        23 => "BIOS".to_string(),
        _ => component.display_name.clone(),
    }
}

fn component_title(component: &DriverComponent) -> String {
    match component.id {
        1 => "Chipset".to_string(),
        2 => "Intel Management Engine".to_string(),
        3 => "Graphics".to_string(),
        4 => "Serial IO".to_string(),
        6 => "Platform framework".to_string(),
        12 => "Watchdog".to_string(),
        14 => "Audio".to_string(),
        15 => "Wi-Fi".to_string(),
        16 => "Bluetooth".to_string(),
        18 => "Fingerprint".to_string(),
        23 => "BIOS".to_string(),
        41 => "Monitor".to_string(),
        52 => "NFC".to_string(),
        55 => "Intel PPM".to_string(),
        56 => "Intel TXT".to_string(),
        65 => "Intel Smart Sound".to_string(),
        73 => "Intel PMT".to_string(),
        74 => "Intel NPU".to_string(),
        76 => "Camera".to_string(),
        78 => "Windows Studio Effects".to_string(),
        87 => "Virtual Display".to_string(),
        88 => "Virtual HID".to_string(),
        _ => component.display_name.clone(),
    }
}

pub fn row_title(component: &DriverComponent) -> String {
    match component
        .device_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(name) => name.to_string(),
        None => component_title(component),
    }
}

pub fn entry_id_for(component: &DriverComponent) -> String {
    if component.id == 23 {
        format!("bios-{}", component.id)
    } else {
        format!("driver-{}", component.id)
    }
}

pub fn download_key(entry_id: &str, version: &str) -> String {
    format!("{entry_id}@{version}")
}

/// Maps a component plus its online result to one UI row.
pub fn build_entry(
    component: &DriverComponent,
    update: Option<&DriverUpdate>,
    available_version: Option<&str>,
    answered: bool,
    fully_checked: bool,
    downloaded: bool,
) -> DriverEntry {
    let locally_readable = is_readable_version(&component.current_version);
    let current = if locally_readable {
        component.current_version.trim().to_string()
    } else {
        String::new()
    };
    let update_available = update.is_some_and(|update| update.is_update);
    let status = if !locally_readable {
        DriverEntryStatus::Unknown
    } else if update_available {
        DriverEntryStatus::Update
    } else if should_paint_row_as_updated(
        locally_readable,
        update_available,
        answered,
        fully_checked,
    ) {
        DriverEntryStatus::Updated
    } else {
        DriverEntryStatus::Unknown
    };
    let latest = if let Some(version) = available_version
        .map(str::trim)
        .filter(|version| !version.is_empty())
    {
        version.to_string()
    } else if let Some(update) = update {
        update.version.clone()
    } else if answered || fully_checked {
        current.clone()
    } else {
        String::new()
    };
    let id = entry_id_for(component);
    DriverEntry {
        id,
        kind: if component.id == 23 {
            DriverEntryKind::Bios
        } else {
            DriverEntryKind::Driver
        },
        category: category_label(component),
        device_key: (component.id == 23).then(|| "drivers.dev.bios".to_string()),
        device: row_title(component),
        date: update
            .and_then(|update| update.release_date.clone())
            .unwrap_or_default(),
        current,
        latest,
        status,
        downloaded,
        update: update.cloned(),
    }
}

fn shown_components(components: &[DriverComponent]) -> Vec<&DriverComponent> {
    let mut bios = Vec::new();
    let mut drivers = Vec::new();
    for component in components {
        if component.id == 23 {
            bios.push(component);
        } else if component.id > 0 && component.id != 87 && component.id != 88 {
            drivers.push(component);
        }
    }
    drivers.sort_by(|left, right| {
        let left_category = category_label(left).to_ascii_lowercase();
        let right_category = category_label(right).to_ascii_lowercase();
        left_category
            .cmp(&right_category)
            .then_with(|| {
                left.display_name
                    .to_ascii_lowercase()
                    .cmp(&right.display_name.to_ascii_lowercase())
            })
    });
    bios.extend(drivers);
    bios
}

/// Builds the unchecked base state shown after enumerating devices.
pub fn state_from_components(info: &MachineInfo, components: &[DriverComponent]) -> DriverState {
    let entries = shown_components(components)
        .into_iter()
        .map(|component| build_entry(component, None, None, false, false, false))
        .collect();
    DriverState {
        model: info.model.clone(),
        serial: info.serial.clone(),
        bios_version: info.bios_version.clone(),
        checked_at: None,
        progress: None,
        transfer_kind: None,
        transfer_processed: None,
        transfer_total: None,
        transfer_current: None,
        last_result: None,
        entries,
    }
}

/// Builds the state from a completed update check.
pub fn state_from_check_result(
    info: &MachineInfo,
    result: &DriverCheckResult,
    fully_checked: bool,
    downloaded_keys: &BTreeSet<String>,
) -> DriverState {
    let mut groups: BTreeMap<i32, Vec<&DriverUpdate>> = BTreeMap::new();
    for update in &result.updates {
        groups
            .entry(update.component.id)
            .or_default()
            .push(update);
    }
    let best_updates: BTreeMap<i32, DriverUpdate> = groups
        .into_iter()
        .filter_map(|(id, group)| select_best_update(group).map(|update| (id, update)))
        .collect();

    let entries = shown_components(&result.components)
        .into_iter()
        .map(|component| {
            let update = best_updates.get(&component.id);
            let available = result
                .available_versions
                .get(&component.id)
                .map(String::as_str);
            let answered = result.answered_component_ids.contains(&component.id);
            let id = entry_id_for(component);
            let downloaded = update.is_some_and(|update| {
                downloaded_keys.contains(&download_key(&id, &update.version))
            });
            build_entry(component, update, available, answered, fully_checked, downloaded)
        })
        .collect();

    DriverState {
        model: info.model.clone(),
        serial: info.serial.clone(),
        bios_version: info.bios_version.clone(),
        checked_at: None,
        progress: None,
        transfer_kind: None,
        transfer_processed: None,
        transfer_total: None,
        transfer_current: None,
        last_result: None,
        entries,
    }
}

// ===========================================================================
// Download, extraction and signature verification
// ===========================================================================

fn progress_percent(progress: DriverDownloadProgress) -> u8 {
    match progress.phase {
        DriverDownloadPhase::Verifying => 100,
        _ => match progress.total_bytes {
            Some(total) if total > 0 => {
                ((progress.bytes_written.min(total) as u128 * 100 / total as u128) as u8).min(100)
            }
            _ => 0,
        },
    }
}

fn collect_files_recursive(directory: &Path, output: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    for path in entries {
        let metadata = fs::symlink_metadata(&path)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_files_recursive(&path, output)?;
        } else if file_type.is_file() {
            output.push(path);
        }
    }
    Ok(())
}

fn find_largest_exe(directory: &Path) -> Option<PathBuf> {
    let mut files = Vec::new();
    if collect_files_recursive(directory, &mut files).is_err() {
        return None;
    }
    let mut best: Option<(u64, PathBuf)> = None;
    for path in files {
        let is_exe = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        if !is_exe {
            continue;
        }
        let size = fs::metadata(&path).map(|metadata| metadata.len()).unwrap_or(0);
        let replace = match &best {
            Some((best_size, best_path)) => {
                size > *best_size || (size == *best_size && path < *best_path)
            }
            None => true,
        };
        if replace {
            best = Some((size, path));
        }
    }
    best.map(|(_, path)| path)
}

// --- WinVerifyTrust (wintrust.dll) -----------------------------------------

const WINTRUST_ACTION_GENERIC_VERIFY_V2: windows::core::GUID =
    windows::core::GUID::from_u128(0x00aac56b_cd44_11d0_8cc2_00c04fc295ee);
const WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x0000_0080;
const WTD_REVOCATION_CHECK_NONE: u32 = 0x0000_0010;
const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_1000;

#[repr(C)]
struct WinTrustFileInfo {
    cb_struct: u32,
    pcwsz_file_path: *const u16,
    h_file: isize,
    pg_known_subject: *const c_void,
}

#[repr(C)]
struct WinTrustData {
    cb_struct: u32,
    p_policy_callback_data: *mut c_void,
    p_sip_client_data: *mut c_void,
    dw_ui_choice: u32,
    dw_revocation_checks: u32,
    dw_union_choice: u32,
    p_file: *const WinTrustFileInfo,
    dw_state_action: u32,
    p_state_data: *mut c_void,
    pwsz_url_reference: *const u16,
    dw_provider_flags: u32,
    dw_ui_context: u32,
}

#[link(name = "wintrust")]
unsafe extern "system" {
    fn WinVerifyTrust(
        hwnd: *mut c_void,
        action_id: *const windows::core::GUID,
        data: *mut WinTrustData,
    ) -> i32;
}

fn win_verify_trust_status(path: &Path, provider_flags: u32) -> u32 {
    let path_w: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let file_info = WinTrustFileInfo {
        cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
        pcwsz_file_path: path_w.as_ptr(),
        h_file: 0,
        pg_known_subject: std::ptr::null(),
    };
    let mut data = WinTrustData {
        cb_struct: std::mem::size_of::<WinTrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: 2,
        dw_revocation_checks: 0,
        dw_union_choice: 1,
        p_file: &file_info,
        dw_state_action: 0,
        p_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null(),
        dw_provider_flags: provider_flags,
        dw_ui_context: 0,
    };
    unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            &WINTRUST_ACTION_GENERIC_VERIFY_V2,
            &mut data,
        ) as u32
    }
}

/// Verifies the Authenticode signature of an installer, retrying without revocation
/// lookups only when the first attempt failed because CRL/OCSP servers were unreachable.
pub fn verify_installer_signature(path: &Path) -> bool {
    let status = win_verify_trust_status(path, WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT);
    if status == 0 {
        return true;
    }
    if is_offline_revocation_status(status) {
        let offline = win_verify_trust_status(
            path,
            WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        );
        if offline == 0 {
            crate::log::info(&format!(
                "Installer signature valid, but revocation check could not reach server (0x{status:08X}) for {}",
                path.file_name().and_then(|name| name.to_str()).unwrap_or("")
            ));
            return true;
        }
        crate::log::error(&format!(
            "Installer signature verification failed (0x{status:08X}, offline recheck 0x{offline:08X}) for {}",
            path.file_name().and_then(|name| name.to_str()).unwrap_or("")
        ));
        return false;
    }
    crate::log::error(&format!(
        "Installer signature verification failed (0x{status:08X}) for {}",
        path.file_name().and_then(|name| name.to_str()).unwrap_or("")
    ));
    false
}

/// Downloads a `DriverUpdate` into `DriverUpdates\<id>_<version>`, validates size/SHA-256
/// (in `honor-net`), safely extracts a ZIP package and verifies the installer signature.
pub fn download_update<P: FnMut(DriverDownloadProgress)>(
    update: &DriverUpdate,
    progress: P,
) -> Result<DownloadedDriver, DriverError> {
    let package = honor_net::drivers::download_driver_package(update, Some(progress))?;
    let outcome = (|| -> Result<DownloadedDriver, DriverError> {
        let mut extracted_directory = None;
        let mut installer_path = None;
        let mut candidate = package.package_path.clone();
        if is_zip_package(&package.package_path) {
            let extract_dir = package.directory.join("package");
            let mut budget = ExtractionBudget::new();
            extract_archive_with_budget(&package.package_path, &extract_dir, &mut budget)?;
            extract_nested_archives_safely(&extract_dir, &mut budget)?;
            if let Some(installer) = find_largest_exe(&extract_dir) {
                candidate = installer.clone();
                installer_path = Some(installer);
            }
            extracted_directory = Some(extract_dir);
        }
        let executable = candidate
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("exe") || extension.eq_ignore_ascii_case("msi")
            });
        if executable || is_pe_executable(&candidate) {
            if !verify_installer_signature(&candidate) {
                return Err(DriverError::InvalidData(
                    "The installer digital signature is invalid.".to_string(),
                ));
            }
        }
        Ok(DownloadedDriver {
            directory: package.directory.clone(),
            package_path: package.package_path.clone(),
            size: package.size,
            extracted_directory,
            installer_path,
        })
    })();
    if outcome.is_err() {
        let _ = fs::remove_dir_all(&package.directory);
    }
    outcome
}

/// Downloads the update attached to a UI entry.
pub fn download<P: FnMut(DriverDownloadProgress)>(
    entry: &DriverEntry,
    progress: P,
) -> Result<DownloadedDriver, DriverError> {
    let update = entry.update.as_ref().ok_or_else(|| {
        DriverError::InvalidData("No downloadable update for this entry.".to_string())
    })?;
    download_update(update, progress)
}

/// True when a complete (non-`.part`) package already exists in the staging directory.
pub fn package_is_downloaded(component_id: i32, version: &str) -> bool {
    let directory = driver_package_directory(component_id, version);
    let Ok(entries) = fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        name.starts_with("package.")
            && !name.ends_with(".part")
            && entry.path().is_file()
    })
}

// ===========================================================================
// Service wrapper
// ===========================================================================

#[derive(Default)]
pub struct DriverService {
    state: DriverState,
    downloaded: BTreeSet<String>,
    last_check: Option<DriverCheckResult>,
}

impl DriverService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> &DriverState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut DriverState {
        &mut self.state
    }

    pub fn last_check_result(&self) -> Option<&DriverCheckResult> {
        self.last_check.as_ref()
    }

    /// Re-enumerates devices and machine identity and returns the unchecked base state.
    pub fn refresh(&mut self) -> DriverState {
        let info = read_machine_info();
        let installed = read_installed_components_with(&info);
        let components = add_missing_catalog_components(&installed);
        let mut state = state_from_components(&info, &components);
        state.last_result = self.state.last_result.clone();
        self.state = state.clone();
        self.last_check = None;
        state
    }

    /// Runs the full online update check and stores the resulting state.
    pub fn check_updates(&mut self) -> DriverCheckOutcome {
        let info = read_machine_info();
        let installed = read_installed_components_with(&info);
        let locale = detect_ui_locale();
        let os_version = windows_version_string();
        let identity = info.machine_identity();
        let result = check_driver_updates(
            &installed,
            &identity,
            env!("CARGO_PKG_VERSION"),
            locale,
            &os_version,
        );
        let all_components_answered =
            are_all_components_answered(&result.components, &result.answered_component_ids);
        let fully_checked =
            result.is_complete && result.platform_succeeded && all_components_answered;
        let mut state = state_from_check_result(&info, &result, fully_checked, &self.downloaded);
        state.last_result = self.state.last_result.clone();
        let got_answer = result.platform_succeeded
            || result.is_complete
            || !result.answered_component_ids.is_empty();
        state.checked_at = if got_answer {
            Some(local_time_hms())
        } else {
            self.state.checked_at.clone()
        };
        for entry in &mut state.entries {
            if entry.downloaded {
                continue;
            }
            if let Some(update) = &entry.update {
                if package_is_downloaded(update.component.id, &update.version) {
                    entry.downloaded = true;
                    self.downloaded
                        .insert(download_key(&entry.id, &update.version));
                }
            }
        }
        let update_count = result.updates.iter().filter(|update| update.is_update).count();
        let is_complete = result.is_complete;
        let platform_succeeded = result.platform_succeeded;
        self.state = state.clone();
        self.last_check = Some(result);
        DriverCheckOutcome {
            state,
            is_complete,
            platform_succeeded,
            all_components_answered,
            update_count,
        }
    }

    pub fn begin_transfer(&mut self, kind: DriverTransferKind) {
        self.state.transfer_kind = Some(kind);
        self.state.progress = Some(0);
        self.state.transfer_processed = None;
        self.state.transfer_total = None;
        self.state.transfer_current = None;
        self.state.last_result = None;
    }

    pub fn update_transfer_progress(&mut self, percent: u8) {
        self.state.progress = Some(percent.min(100));
    }

    pub fn update_transfer_progress_detail(
        &mut self,
        percent: u8,
        processed: u32,
        total: u32,
        current: Option<String>,
    ) {
        self.state.progress = Some(percent.min(100));
        self.state.transfer_processed = (total > 0).then_some(processed.min(total));
        self.state.transfer_total = (total > 0).then_some(total);
        self.state.transfer_current = current
            .filter(|text| !text.is_empty())
            .map(|text| text.chars().take(120).collect());
    }

    pub fn finish_transfer(&mut self, result: Option<DriverLastResult>) {
        self.state.transfer_kind = None;
        self.state.progress = None;
        self.state.transfer_processed = None;
        self.state.transfer_total = None;
        self.state.transfer_current = None;
        self.state.last_result = result;
    }

    /// Downloads the entry by its UI id while publishing percentage progress to the state.
    pub fn download_entry(&mut self, entry_id: &str) -> Result<DownloadedDriver, DriverError> {
        self.download_entry_with_progress(entry_id, |_| {})
    }

    pub fn download_entry_with_progress<F>(
        &mut self,
        entry_id: &str,
        mut notify: F,
    ) -> Result<DownloadedDriver, DriverError>
    where
        F: FnMut(DriverDownloadProgress),
    {
        let (index, entry) = self
            .state
            .entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.id == entry_id)
            .map(|(index, entry)| (index, entry.clone()))
            .ok_or_else(|| {
                DriverError::InvalidData(format!("Unknown driver entry: {entry_id}"))
            })?;
        let update = entry.update.clone().ok_or_else(|| {
            DriverError::InvalidData("No downloadable update for this entry.".to_string())
        })?;
        self.state.progress = Some(0);
        let result = {
            let progress_slot = &mut self.state.progress;
            download_update(&update, |progress| {
                *progress_slot = Some(progress_percent(progress));
                notify(progress);
            })
        };
        self.state.progress = None;
        match result {
            Ok(downloaded) => {
                self.downloaded
                    .insert(download_key(&entry.id, &update.version));
                if let Some(slot) = self.state.entries.get_mut(index) {
                    slot.downloaded = true;
                }
                Ok(downloaded)
            }
            Err(error) => Err(error),
        }
    }
}

/// Maps a transfer result to the `lastResult` object expected by the UI.
pub fn last_result_from_transfer(
    kind: DriverTransferKind,
    result: &DriverTransferResult,
) -> DriverLastResult {
    if result.succeeded {
        DriverLastResult::ok_with_count(
            match kind {
                DriverTransferKind::Export => "drivers.result.exported",
                DriverTransferKind::Import => "drivers.result.imported",
            },
            result.package_count,
            result.reboot_required,
        )
    } else {
        DriverLastResult::error(
            result
                .error
                .clone()
                .unwrap_or_else(|| "The drivers could not be transferred.".to_string()),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DriverTransferProgressRecord {
    pub phase: String,
    #[serde(default)]
    pub processed_count: u32,
    #[serde(default)]
    pub total_count: u32,
    #[serde(default)]
    pub current_package: Option<String>,
    #[serde(default)]
    pub written_at_utc: Option<String>,
}

fn valid_progress_run_id(run_id: &str) -> bool {
    run_id.len() == 32 && run_id.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn transfer_progress_path(run_id: Option<&str>) -> Option<PathBuf> {
    let run_id = run_id.filter(|value| valid_progress_run_id(value))?;
    Some(program_data_result_directory().join(format!("driver-transfer-progress-{run_id}.json")))
}

pub fn read_transfer_progress(run_id: &str) -> Option<DriverTransferProgressRecord> {
    let path = transfer_progress_path(Some(run_id))?;
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn transfer_progress_percent(record: &DriverTransferProgressRecord) -> u8 {
    let base = match record.phase.as_str() {
        "preparing" => 5,
        "exporting" => 10,
        "extracting" => 30,
        "installing" => 60,
        "packing" | "saving" => {
            if record.total_count > 0 {
                let ratio = record.processed_count.min(record.total_count) as f64
                    / record.total_count as f64;
                (10.0 + ratio * 89.0).round() as u8
            } else {
                30
            }
        }
        _ => 10,
    };
    base.clamp(1, 99)
}

fn write_transfer_progress(
    run_id: Option<&str>,
    phase: &str,
    processed: u32,
    total: u32,
    current: Option<&str>,
) {
    let Some(path) = transfer_progress_path(run_id) else {
        return;
    };
    let record = DriverTransferProgressRecord {
        phase: phase.to_string(),
        processed_count: processed,
        total_count: total,
        current_package: current.map(str::to_string),
        written_at_utc: Some(utc_now_iso()),
    };
    let Ok(bytes) = serde_json::to_vec(&record) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let temp = path.with_extension(format!("{}.tmp", honor_platform::shell::new_guid_hex()));
    let wrote = (|| -> io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    })();
    if wrote.is_err() {
        let _ = fs::remove_file(&temp);
    }
}

fn remove_transfer_progress(run_id: Option<&str>) {
    if let Some(path) = transfer_progress_path(run_id) {
        let _ = fs::remove_file(path);
    }
}

// ===========================================================================
// Driver export/import (elevated child process)
// ===========================================================================

fn sanitize_file_name(value: &str) -> String {
    let replaced: String = value
        .chars()
        .map(|ch| {
            if ch < ' ' || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = replaced.trim().trim_end_matches('.').trim();
    if trimmed.is_empty() {
        "Honor".to_string()
    } else {
        trimmed.to_string()
    }
}

/// `{model}-drivers-{date}.zip`, matching the C# SaveFileDialog default name.
pub fn default_export_file_name(model: &str, date: &str) -> String {
    format!("{}-drivers-{}.zip", sanitize_file_name(model), date)
}

/// Destination subfolder name for a folder driver backup.
pub fn default_export_folder_name(model: &str, date: &str) -> String {
    format!("{}-drivers-{}", sanitize_file_name(model), date)
}

fn documents_directory() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let documents = PathBuf::from(&profile).join("Documents");
        if documents.is_dir() {
            return documents;
        }
        return PathBuf::from(profile);
    }
    honor_platform::shell::local_data_dir()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverTransferPaths {
    pub export_archive: PathBuf,
    pub import_directory: PathBuf,
}

/// Default paths for file pickers: a dated archive under Documents and the Documents
/// directory as the starting point for imports.
pub fn default_transfer_paths() -> DriverTransferPaths {
    let info = read_machine_info();
    let date = local_date_ymd();
    let directory = documents_directory();
    DriverTransferPaths {
        export_archive: directory.join(default_export_file_name(&info.model, &date)),
        import_directory: directory,
    }
}

pub fn default_export_path() -> PathBuf {
    default_transfer_paths().export_archive
}

pub fn default_import_directory() -> PathBuf {
    documents_directory()
}

fn count_inf_files(directory: &Path) -> i32 {
    let mut files = Vec::new();
    if collect_files_recursive(directory, &mut files).is_err() {
        return 0;
    }
    files
        .iter()
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("inf"))
        })
        .count() as i32
}

fn is_inf_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("inf"))
}

fn create_staging_directory(label: &str) -> Result<PathBuf, String> {
    let root = program_data_result_directory().join("Staging");
    fs::create_dir_all(&root)
        .map_err(|error| format!("Could not create the driver staging directory: {error}"))?;
    let path = root.join(format!("{label}-{}", honor_platform::shell::new_guid_hex()));
    fs::create_dir_all(&path)
        .map_err(|error| format!("Could not create the driver staging directory: {error}"))?;
    Ok(path)
}

fn success_result(package_count: i32, reboot_required: bool) -> DriverTransferResult {
    DriverTransferResult {
        succeeded: true,
        package_count,
        reboot_required,
        error: None,
        written_at_utc: None,
    }
}

fn failure_result(error: impl Into<String>) -> DriverTransferResult {
    DriverTransferResult {
        succeeded: false,
        package_count: 0,
        reboot_required: false,
        error: Some(error.into()),
        written_at_utc: None,
    }
}

fn write_transfer_result_file(path: &Path, result: &mut DriverTransferResult) -> bool {
    result.written_at_utc = Some(utc_now_iso());
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            crate::log::error(&format!(
                "Refusing to write driver transfer result through a reparse point: {}",
                path.display()
            ));
            return false;
        }
    }
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let Ok(bytes) = serde_json::to_vec(result) else {
        return false;
    };
    let write = || -> io::Result<()> {
        let mut file = File::create(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    };
    if let Err(error) = write() {
        crate::log::error(&format!(
            "Could not write driver transfer result {}: {error}",
            path.display()
        ));
        false
    } else {
        true
    }
}

/// Reads and validates the child process result file written by `--export-drivers` /
/// `--import-drivers`, deleting it afterwards. Stale timestamps and forged success payloads
/// conflicting with a failing exit code are rejected by `honor_net::drivers::should_accept_result`.
pub fn read_transfer_result(
    run_id: Option<&str>,
    started_at_utc_nanos: i128,
    process_exit_code: i32,
) -> Option<DriverTransferResult> {
    let path = transfer_result_file(&program_data_result_directory(), run_id);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if metadata.file_type().is_symlink() {
        crate::log::error("Refusing driver transfer result file because it is a reparse point");
        let _ = fs::remove_file(&path);
        return None;
    }
    let bytes = fs::read(&path).ok();
    let _ = fs::remove_file(&path);
    let bytes = bytes?;
    let result = parse_transfer_result_json(&bytes).ok()?;
    if should_accept_result(Some(&result), process_exit_code, started_at_utc_nanos) {
        Some(result)
    } else {
        None
    }
}

fn write_le_u16<W: Write>(writer: &mut W, value: u16) -> io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}

fn write_le_u32<W: Write>(writer: &mut W, value: u32) -> io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn update_crc32(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    crc
}

struct ZipEntryRecord {
    name: String,
    crc: u32,
    size: u32,
    local_offset: u32,
}

/// Writes a stored (uncompressed) ZIP archive from `source_directory`.
///
/// `honor-app` does not depend on the `zip` crate, and the archive only has to be readable
/// by the safe extractor in `honor-net` / Windows Explorer, so a small deterministic writer
/// avoids a new dependency.
const TRANSFER_FILE_LOOP_TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub fn write_zip_directory(source_directory: &Path, destination: &Path) -> Result<(), String> {
    write_zip_directory_with_progress(source_directory, destination, None)
}

fn check_zip_export_limits(files: &[PathBuf]) -> Result<u64, String> {
    if files.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "Too many driver files for a zip backup ({}; archive limit is {MAX_ARCHIVE_ENTRIES}). Back up to a folder instead.",
            files.len()
        ));
    }
    let mut total: u64 = 0;
    for path in files {
        let length = fs::metadata(path)
            .map_err(|error| format!("Could not inspect staged driver file: {error}"))?
            .len();
        if length > MAX_ENTRY_BYTES {
            return Err(
                "A driver file exceeds the zip archive limit (2 GiB). Back up to a folder instead."
                    .to_string(),
            );
        }
        total = total.saturating_add(length);
        if total > u32::MAX as u64 {
            return Err(
                "Total driver size exceeds the zip archive limit. Back up to a folder instead."
                    .to_string(),
            );
        }
    }
    Ok(total)
}

fn write_zip_directory_with_progress(
    source_directory: &Path,
    destination: &Path,
    run_id: Option<&str>,
) -> Result<(), String> {
    let mut files = Vec::new();
    collect_files_recursive(source_directory, &mut files)
        .map_err(|error| format!("Could not enumerate staged drivers: {error}"))?;
    check_zip_export_limits(&files)?;
    let total_files = files.len();
    write_transfer_progress(run_id, "packing", 0, total_files as u32, None);
    let deadline = Instant::now() + TRANSFER_FILE_LOOP_TIMEOUT;
    let mut last_progress = Instant::now() - Duration::from_secs(1);
    let mut writer = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(destination)
        .map_err(|error| format!("Could not create the driver archive: {error}"))?;
    let mut records: Vec<ZipEntryRecord> = Vec::with_capacity(files.len());

    for (index, file) in files.iter().enumerate() {
        if Instant::now() >= deadline {
            return Err("Writing the driver backup took too long.".to_string());
        }
        let relative = file
            .strip_prefix(source_directory)
            .map_err(|error| format!("Could not resolve staged file path: {error}"))?;
        let name = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if name.is_empty() || name.len() > u16::MAX as usize {
            return Err("Invalid file name in the driver archive.".to_string());
        }
        if index == 0 || last_progress.elapsed() >= Duration::from_millis(150) {
            last_progress = Instant::now();
            let current = relative
                .file_name()
                .and_then(|name| name.to_str());
            write_transfer_progress(
                run_id,
                "packing",
                (index + 1) as u32,
                total_files as u32,
                current,
            );
        }
        let name_bytes = name.as_bytes();
        let local_offset = writer
            .stream_position()
            .map_err(|error| format!("Could not write the driver archive: {error}"))?;
        if local_offset > u32::MAX as u64 {
            return Err("The driver archive is too large.".to_string());
        }
        // Local file header with zeroed CRC/sizes, patched after streaming the file.
        write_le_u32(&mut writer, 0x0403_4b50).map_err(io_message)?;
        write_le_u16(&mut writer, 20).map_err(io_message)?;
        write_le_u16(&mut writer, 0x0800).map_err(io_message)?; // UTF-8 names
        write_le_u16(&mut writer, 0).map_err(io_message)?; // stored
        write_le_u16(&mut writer, 0).map_err(io_message)?; // DOS time
        write_le_u16(&mut writer, 0x0021).map_err(io_message)?; // 1980-01-01
        write_le_u32(&mut writer, 0).map_err(io_message)?;
        write_le_u32(&mut writer, 0).map_err(io_message)?;
        write_le_u32(&mut writer, 0).map_err(io_message)?;
        write_le_u16(&mut writer, name_bytes.len() as u16).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        writer.write_all(name_bytes).map_err(io_message)?;

        let mut source = File::open(file)
            .map_err(|error| format!("Could not read staged driver file: {error}"))?;
        let mut crc = 0xFFFF_FFFFu32;
        let mut size: u64 = 0;
        let mut buffer = vec![0u8; 81_920];
        loop {
            let read = source
                .read(&mut buffer)
                .map_err(|error| format!("Could not read staged driver file: {error}"))?;
            if read == 0 {
                break;
            }
            size = size.saturating_add(read as u64);
            if size > MAX_ENTRY_BYTES {
                return Err(
                    "A staged driver file is too large for the zip archive. Back up to a folder instead."
                        .to_string(),
                );
            }
            crc = update_crc32(crc, &buffer[..read]);
            writer.write_all(&buffer[..read]).map_err(io_message)?;
        }
        let crc = !crc;
        let size = size as u32;

        writer
            .seek(SeekFrom::Start(local_offset + 14))
            .map_err(io_message)?;
        write_le_u32(&mut writer, crc).map_err(io_message)?;
        write_le_u32(&mut writer, size).map_err(io_message)?;
        write_le_u32(&mut writer, size).map_err(io_message)?;
        writer.seek(SeekFrom::End(0)).map_err(io_message)?;

        records.push(ZipEntryRecord {
            name,
            crc,
            size,
            local_offset: local_offset as u32,
        });
    }
    write_transfer_progress(run_id, "packing", total_files as u32, total_files as u32, None);

    let central_offset = writer
        .stream_position()
        .map_err(|error| format!("Could not write the driver archive: {error}"))?;
    if central_offset > u32::MAX as u64 {
        return Err("The driver archive is too large.".to_string());
    }
    for record in &records {
        let name_bytes = record.name.as_bytes();
        write_le_u32(&mut writer, 0x0201_4b50).map_err(io_message)?;
        write_le_u16(&mut writer, 20).map_err(io_message)?;
        write_le_u16(&mut writer, 20).map_err(io_message)?;
        write_le_u16(&mut writer, 0x0800).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        write_le_u16(&mut writer, 0x0021).map_err(io_message)?;
        write_le_u32(&mut writer, record.crc).map_err(io_message)?;
        write_le_u32(&mut writer, record.size).map_err(io_message)?;
        write_le_u32(&mut writer, record.size).map_err(io_message)?;
        write_le_u16(&mut writer, name_bytes.len() as u16).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        write_le_u16(&mut writer, 0).map_err(io_message)?;
        write_le_u32(&mut writer, 0).map_err(io_message)?;
        write_le_u32(&mut writer, record.local_offset).map_err(io_message)?;
        writer.write_all(name_bytes).map_err(io_message)?;
    }
    let central_end = writer
        .stream_position()
        .map_err(|error| format!("Could not write the driver archive: {error}"))?;
    let central_size = central_end - central_offset;
    if central_size > u32::MAX as u64 {
        return Err("The driver archive is too large.".to_string());
    }
    write_le_u32(&mut writer, 0x0605_4b50).map_err(io_message)?;
    write_le_u16(&mut writer, 0).map_err(io_message)?;
    write_le_u16(&mut writer, 0).map_err(io_message)?;
    write_le_u16(&mut writer, records.len() as u16).map_err(io_message)?;
    write_le_u16(&mut writer, records.len() as u16).map_err(io_message)?;
    write_le_u32(&mut writer, central_size as u32).map_err(io_message)?;
    write_le_u32(&mut writer, central_offset as u32).map_err(io_message)?;
    write_le_u16(&mut writer, 0).map_err(io_message)?;
    writer.flush().map_err(io_message)?;
    writer.sync_all().map_err(io_message)?;
    Ok(())
}

fn io_message(error: io::Error) -> String {
    format!("Could not write the driver archive: {error}")
}

fn move_replace(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(first) => {
            if destination.exists() {
                fs::remove_file(destination)?;
                fs::rename(source, destination)
            } else {
                Err(first)
            }
        }
    }
}

fn is_zip_export_target(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
}

fn validate_export_folder_target(path: &Path) -> Result<(), String> {
    if path.parent().is_none() {
        return Err("Cannot back up drivers directly to a drive root.".to_string());
    }
    if path.file_name().is_none() {
        return Err("The destination folder name is invalid.".to_string());
    }
    if path.exists() {
        return Err("The destination folder already exists.".to_string());
    }
    Ok(())
}

fn copy_directory_with_progress(
    source_directory: &Path,
    destination: &Path,
    run_id: Option<&str>,
) -> Result<(), String> {
    let mut files = Vec::new();
    collect_files_recursive(source_directory, &mut files)
        .map_err(|error| format!("Could not enumerate staged drivers: {error}"))?;
    let total = files.len() as u32;
    write_transfer_progress(run_id, "saving", 0, total, None);
    let deadline = Instant::now() + TRANSFER_FILE_LOOP_TIMEOUT;
    let mut last_progress = Instant::now() - Duration::from_secs(1);
    fs::create_dir_all(destination)
        .map_err(|error| format!("Could not create the destination folder: {error}"))?;
    let mut buffer = vec![0u8; 81_920];
    for (index, file) in files.iter().enumerate() {
        if Instant::now() >= deadline {
            return Err("Writing the driver backup took too long.".to_string());
        }
        let relative = file
            .strip_prefix(source_directory)
            .map_err(|error| format!("Could not resolve staged file path: {error}"))?;
        if index == 0 || last_progress.elapsed() >= Duration::from_millis(150) {
            last_progress = Instant::now();
            let current = relative.file_name().and_then(|name| name.to_str());
            write_transfer_progress(
                run_id,
                "saving",
                (index + 1) as u32,
                total,
                current,
            );
        }
        let target = destination.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create the backup folder: {error}"))?;
        }
        let mut source = File::open(file)
            .map_err(|error| format!("Could not read staged driver file: {error}"))?;
        let mut dest = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|error| format!("Could not write the backup folder: {error}"))?;
        loop {
            let read = source
                .read(&mut buffer)
                .map_err(|error| format!("Could not read staged driver file: {error}"))?;
            if read == 0 {
                break;
            }
            dest.write_all(&buffer[..read])
                .map_err(|error| format!("Could not write the backup folder: {error}"))?;
        }
        dest.sync_all()
            .map_err(|error| format!("Could not finish the backup folder: {error}"))?;
    }
    write_transfer_progress(run_id, "saving", total, total, None);
    Ok(())
}

fn execute_export(archive_path: &Path, run_id: Option<&str>) -> Result<i32, String> {
    if archive_path.as_os_str().is_empty() {
        return Err("No archive path was specified.".to_string());
    }
    let is_zip = is_zip_export_target(archive_path);
    if !is_zip {
        validate_export_folder_target(archive_path)?;
    }
    write_transfer_progress(run_id, "preparing", 0, 0, None);
    let staging = create_staging_directory("DriverExport")?;
    let outcome = (|| -> Result<i32, String> {
        write_transfer_progress(run_id, "exporting", 0, 0, None);
        let arguments = pnputil_export_arguments(&staging);
        crate::log::info(&format!(
            "Running pnputil /export-driver * {}",
            staging.display()
        ));
        let output = run_pnputil(&arguments, PNPUTIL_TIMEOUT)
            .map_err(|error| format!("Could not start pnputil: {error}"))?;
        if output.timed_out {
            return Err("pnputil timed out while exporting drivers.".to_string());
        }
        if output.exit_code != 0 {
            return Err(format!(
                "Windows could not export all third-party drivers.{}",
                pnputil_failure_detail(output.exit_code, &output.output)
            ));
        }
        let packages = count_inf_files(&staging);
        if packages == 0 {
            return Err(format!(
                "Windows returned no third-party drivers to export.{}",
                pnputil_failure_detail(output.exit_code, &output.output)
            ));
        }
        let parent_directory = archive_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent_directory)
            .map_err(|error| format!("Could not create the export folder: {error}"))?;
        let file_name = archive_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Invalid backup path.".to_string())?;
        if is_zip {
            let temp_path = parent_directory.join(format!(
                ".{file_name}.{}.tmp",
                honor_platform::shell::new_guid_hex()
            ));
            if let Err(error) = write_zip_directory_with_progress(&staging, &temp_path, run_id) {
                let _ = fs::remove_file(&temp_path);
                return Err(error);
            }
            if let Err(error) = move_replace(&temp_path, archive_path) {
                let _ = fs::remove_file(&temp_path);
                return Err(format!("Could not save the driver archive: {error}"));
            }
        } else {
            let temp_folder = parent_directory.join(format!(
                ".{file_name}.{}.tmp",
                honor_platform::shell::new_guid_hex()
            ));
            if let Err(error) = copy_directory_with_progress(&staging, &temp_folder, run_id) {
                let _ = fs::remove_dir_all(&temp_folder);
                return Err(error);
            }
            if let Err(error) = fs::rename(&temp_folder, archive_path) {
                let _ = fs::remove_dir_all(&temp_folder);
                return Err(format!("Could not create the backup folder: {error}"));
            }
        }
        crate::log::info(&format!(
            "Exported {packages} driver package(s) to {}",
            archive_path.display()
        ));
        Ok(packages)
    })();
    let _ = fs::remove_dir_all(&staging);
    remove_transfer_progress(run_id);
    outcome
}

fn execute_import(source_path: &Path, run_id: Option<&str>) -> Result<(i32, bool), String> {
    if source_path.as_os_str().is_empty() {
        return Err("No driver source was specified.".to_string());
    }
    write_transfer_progress(run_id, "preparing", 0, 0, None);
    let mut staging: Option<PathBuf> = None;
    let outcome = (|| -> Result<(i32, bool), String> {
        write_transfer_progress(run_id, "extracting", 0, 0, None);
        let (arguments, packages) = if is_inf_file(source_path) {
            (pnputil_import_arguments(source_path, true), 1)
        } else {
            let directory = if source_path.is_file() {
                let staging_dir = create_staging_directory("DriverImport")?;
                staging = Some(staging_dir.clone());
                extract_archive(source_path, &staging_dir)
                    .map_err(|error| format!("Could not extract the driver archive: {error}"))?;
                staging_dir
            } else if source_path.is_dir() {
                source_path.to_path_buf()
            } else {
                return Err("The driver file or folder was not found.".to_string());
            };
            let packages = count_inf_files(&directory);
            if packages == 0 {
                return Err("The selected source contains no driver files (*.inf).".to_string());
            }
            (pnputil_import_arguments(&directory, false), packages)
        };
        write_transfer_progress(run_id, "installing", 0, packages.max(0) as u32, None);
        crate::log::info(&format!(
            "Running pnputil {}",
            arguments
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        ));
        let output = run_pnputil(&arguments, PNPUTIL_TIMEOUT)
            .map_err(|error| format!("Could not start pnputil: {error}"))?;
        if output.timed_out {
            return Err("pnputil timed out while importing drivers.".to_string());
        }
        let reboot_required = output.exit_code == REBOOT_REQUIRED_EXIT_CODE;
        if output.exit_code != 0 && !reboot_required {
            return Err(format!(
                "Windows rejected the driver installation.{}",
                pnputil_failure_detail(output.exit_code, &output.output)
            ));
        }
        write_transfer_progress(
            run_id,
            "installing",
            packages.max(0) as u32,
            packages.max(0) as u32,
            None,
        );
        crate::log::info(&format!(
            "Imported {packages} driver package(s) from {}",
            source_path.display()
        ));
        Ok((packages, reboot_required))
    })();
    if let Some(staging) = staging {
        let _ = fs::remove_dir_all(staging);
    }
    remove_transfer_progress(run_id);
    outcome
}

fn export_internal(path: &Path, run_id: Option<&str>) -> (DriverTransferResult, bool) {
    let result_path = transfer_result_file(&program_data_result_directory(), run_id);
    let mut result = match execute_export(path, run_id) {
        Ok(packages) => success_result(packages, false),
        Err(message) => {
            crate::log::error(&format!("Driver export failed: {message}"));
            failure_result(message)
        }
    };
    let wrote = write_transfer_result_file(&result_path, &mut result);
    (result, wrote)
}

fn import_internal(path: &Path, run_id: Option<&str>) -> (DriverTransferResult, bool) {
    let result_path = transfer_result_file(&program_data_result_directory(), run_id);
    let mut result = match execute_import(path, run_id) {
        Ok((packages, reboot_required)) => success_result(packages, reboot_required),
        Err(message) => {
            crate::log::error(&format!("Driver import failed: {message}"));
            failure_result(message)
        }
    };
    let wrote = write_transfer_result_file(&result_path, &mut result);
    (result, wrote)
}

/// Child-process entry for `--export-drivers <archive> [runId]`: dumps third-party drivers
/// with `pnputil`, packs them into a ZIP, writes the result JSON and returns it.
pub fn export_drivers(path: impl AsRef<Path>, run_id: Option<&str>) -> DriverTransferResult {
    export_internal(path.as_ref(), run_id).0
}

/// Child-process entry for `--import-drivers <archive|inf|folder> [runId]`.
pub fn import_drivers(path: impl AsRef<Path>, run_id: Option<&str>) -> DriverTransferResult {
    import_internal(path.as_ref(), run_id).0
}

/// CLI wrapper that also maps a failed result write (or missing path) to a non-zero exit
/// code, like the C# `DriverTransferService.Export`.
pub fn export_drivers_cli(path: Option<&str>, run_id: Option<&str>) -> i32 {
    let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) else {
        crate::log::error("Driver export requires an archive path");
        return 2;
    };
    let (result, wrote) = export_internal(Path::new(path), run_id);
    if result.succeeded && wrote {
        0
    } else {
        1
    }
}

/// CLI wrapper for `--import-drivers`.
pub fn import_drivers_cli(path: Option<&str>, run_id: Option<&str>) -> i32 {
    let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) else {
        crate::log::error("Driver import requires a source path");
        return 2;
    };
    let (result, wrote) = import_internal(Path::new(path), run_id);
    if result.succeeded && wrote {
        0
    } else {
        1
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    fn temp_dir(label: &str) -> TempDir {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "honor-app-drivers-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    impl TempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn utf16_bytes(units: &[u16]) -> Vec<u8> {
        units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    }

    #[test]
    fn registry_strings_decode() {
        let single = utf16_bytes(&[0x0048, 0x004F, 0x004E, 0x004F, 0x0052, 0]);
        assert_eq!(decode_reg_sz(&single).as_deref(), Some("HONOR"));
        assert_eq!(decode_reg_sz(&utf16_bytes(&[0])), None);

        // BIOSVersion is a REG_MULTI_SZ in Windows: first non-empty line wins.
        let multi = utf16_bytes(&[
            0x0055, 0x0045, 0x0046, 0x0049, 0, // UEFI
            0x0031, 0x002E, 0x0031, 0x0032, 0, // 1.12
            0,
        ]);
        let lines = decode_reg_multi_sz(&multi);
        assert_eq!(lines, vec!["UEFI".to_string(), "1.12".to_string()]);
        assert_eq!(
            bios_version_from_registry(Some(&RegValue::Multi(lines))),
            "UEFI"
        );
        let single_version = RegValue::Text("  1.12  ".to_string());
        assert_eq!(
            bios_version_from_registry(Some(&single_version)),
            "1.12"
        );
        assert_eq!(bios_version_from_registry(None), "");
    }

    #[test]
    fn placeholders_are_filtered() {
        assert_eq!(
            trimmed_if_placeholder("To be filled by O.E.M."),
            String::new()
        );
        assert_eq!(trimmed_if_placeholder("Default string"), String::new());
        assert_eq!(trimmed_if_placeholder("  ZQC-P  "), "ZQC-P");
        let mut ids = Vec::new();
        add_identity(&mut ids, "ZQC-P");
        add_identity(&mut ids, "zqc-p");
        add_identity(&mut ids, "Default string");
        assert_eq!(ids.len(), 1);
    }

    #[test]
    fn short_keywords_match_whole_words_only() {
        assert!(!has_word("Microsoft Input Configuration Device", "npu"));
        assert!(has_word("Intel(R) NPU", "npu"));
        assert!(has_word("Intel NPU", "NPU"));
        let driver = PnpDriver {
            name: "Realtek High Definition Audio".to_string(),
            device_id: "HDAUDIO\\FUNC_01&VEN_10EC&DEV_0255".to_string(),
            version: "6.0.9.12".to_string(),
            provider: "Realtek".to_string(),
            device_class: "MEDIA".to_string(),
        };
        assert!(has(&driver, "audio"));
        assert!(id_has(&driver, "FUNC_01"));
        assert!(contains_ignore_case("Intel Management Engine Interface", "management engine"));
    }

    #[test]
    fn representative_prefers_vendor_and_majority_version() {
        let make = |name: &str, version: &str, provider: &str| PnpDriver {
            name: name.to_string(),
            device_id: "PCI\\VEN_8086&DEV_1234".to_string(),
            version: version.to_string(),
            provider: provider.to_string(),
            device_class: "DISPLAY".to_string(),
        };
        let first = make("Intel(R) Arc(TM) Graphics", "32.0.101.6000", "Intel Corporation");
        let second = make("Intel(R) Graphics", "32.0.101.6000", "Intel Corporation");
        let odd = make("Other Display", "31.0.101.1000", "Intel Corporation");
        let microsoft = make("Microsoft Basic Display Adapter", "10.0.1.1", "Microsoft");
        let refs = [&first, &second, &odd, &microsoft];
        let selected = select_representative(&refs).unwrap();
        assert_eq!(selected.version, "32.0.101.6000");
        assert_eq!(selected.name, "Intel(R) Arc(TM) Graphics");
    }

    #[test]
    fn fingerprint_package_type_extracts_vid_pid() {
        let driver = PnpDriver {
            name: "Egis Fingerprint Sensor".to_string(),
            device_id: "USB\\VID_1C7A&PID_0574&MI_00".to_string(),
            version: "3.4.1".to_string(),
            provider: "Egis Technology".to_string(),
            device_class: "BIOMETRIC".to_string(),
        };
        assert_eq!(fingerprint_package_type(&driver), "VID_1C7A&PID_0574");
    }

    #[test]
    fn installed_components_detect_hardware_and_bios() {
        let driver = |name: &str,
                      id: &str,
                      version: &str,
                      provider: &str,
                      class: &str| PnpDriver {
            name: name.to_string(),
            device_id: id.to_string(),
            version: version.to_string(),
            provider: provider.to_string(),
            device_class: class.to_string(),
        };
        let drivers = vec![
            driver(
                "Intel(R) Wi-Fi 7 BE201 320MHz",
                "PCI\\VEN_8086&DEV_2725&SUBSYS_00000000",
                "23.80.2.4",
                "Intel Corporation",
                "NET",
            ),
            driver(
                "Realtek High Definition Audio",
                "HDAUDIO\\FUNC_01&VEN_10EC&DEV_0255",
                "6.0.9.12",
                "Realtek",
                "MEDIA",
            ),
            driver(
                "Intel(R) Arc(TM) 140V Graphics",
                "PCI\\VEN_8086&DEV_7D55",
                "32.0.101.6000",
                "Intel Corporation",
                "DISPLAY",
            ),
            driver(
                "Intel(R) Chipset SMBus Controller",
                "PCI\\VEN_8086&DEV_7E22",
                "10.1.19.5",
                "Intel",
                "SYSTEM",
            ),
            driver(
                "Microsoft Basic Display Adapter",
                "PCI\\VEN_8086&DEV_0001",
                "10.0.1.1",
                "Microsoft",
                "DISPLAY",
            ),
            driver(
                "Virtual Display Device",
                "ROOT\\DISPLAY\\0000",
                "1.0.0.0",
                "Microsoft",
                "DISPLAY",
            ),
        ];
        let missing = vec![MissingDevice {
            name: "".to_string(),
            device_id: "ACPI\\INT3450".to_string(),
            pnp_class: "HIDClass".to_string(),
        }];
        let components =
            build_installed_components(&drivers, &missing, "1.12", "ZQC-P");
        let by_id: BTreeMap<i32, &DriverComponent> =
            components.iter().map(|component| (component.id, component)).collect();
        assert_eq!(by_id[&15].current_version, "23.80.2.4");
        assert_eq!(by_id[&14].current_version, "6.0.9.12");
        assert_eq!(by_id[&3].current_version, "32.0.101.6000");
        assert_eq!(by_id[&1].current_version, "10.1.19.5");
        assert_eq!(by_id[&23].current_version, "1.12");
        assert_eq!(by_id[&23].package_type, "ZQC-P");
        assert_eq!(by_id[&87].current_version, "1.0.0.0");
        let missing_component = by_id[&-1];
        assert_eq!(missing_component.display_name, "Unknown device");
        assert_eq!(
            missing_component.device_name.as_deref(),
            Some("ACPI\\INT3450")
        );
    }

    #[test]
    fn entry_status_and_display_mapping() {
        let component = |current: &str| DriverComponent {
            id: 3,
            name: "Graphics".to_string(),
            display_name: "Graphics".to_string(),
            current_version: current.to_string(),
            package_type: String::new(),
            device_name: Some("Intel(R) Arc(TM) Graphics".to_string()),
            app_name: None,
        };
        let update = |version: &str, is_update: bool| DriverUpdate {
            component: component("32.0.101.6000"),
            version: version.to_string(),
            version_id: String::new(),
            download_base_url: "https://update.hihonorcdn.com/f1/".to_string(),
            size: 0,
            sha256: None,
            release_date: Some("2026-10-02".to_string()),
            is_update,
            package_title: None,
        };

        let available = update("32.0.102.0000", true);
        let entry = build_entry(
            &component("32.0.101.6000"),
            Some(&available),
            Some("32.0.102.0000"),
            true,
            true,
            false,
        );
        assert_eq!(entry.id, "driver-3");
        assert_eq!(entry.kind, DriverEntryKind::Driver);
        assert_eq!(entry.category, "Graphics");
        assert_eq!(entry.device, "Intel(R) Arc(TM) Graphics");
        assert_eq!(entry.current, "32.0.101.6000");
        assert_eq!(entry.latest, "32.0.102.0000");
        assert_eq!(entry.status, DriverEntryStatus::Update);
        assert_eq!(entry.date, "2026-10-02");
        assert!(entry.update.is_some());

        let same = update("6.0.9.12", false);
        let updated = build_entry(
            &component("6.0.9.12"),
            Some(&same),
            Some("6.0.9.12"),
            true,
            true,
            false,
        );
        assert_eq!(updated.status, DriverEntryStatus::Updated);

        let unchecked = build_entry(&component("6.0.9.12"), None, None, false, false, false);
        assert_eq!(unchecked.status, DriverEntryStatus::Unknown);
        assert_eq!(unchecked.latest, "");

        let unknown_local = build_entry(&component("0"), None, Some("23.80.2.4"), true, true, false);
        assert_eq!(unknown_local.status, DriverEntryStatus::Unknown);
        assert_eq!(unknown_local.current, "");
        assert_eq!(unknown_local.latest, "23.80.2.4");
    }

    #[test]
    fn state_from_check_result_builds_ui_rows() {
        let info = MachineInfo {
            model: "HONOR MagicBook Pro 14 2026 (ZQC-P)".to_string(),
            serial: "SN-123".to_string(),
            bios_version: "1.12".to_string(),
            ..Default::default()
        };
        let component = |id: i32, name: &str, display: &str, current: &str| DriverComponent {
            id,
            name: name.to_string(),
            display_name: display.to_string(),
            current_version: current.to_string(),
            package_type: String::new(),
            device_name: if id == 3 {
                Some("Intel(R) Arc(TM) Graphics".to_string())
            } else {
                None
            },
            app_name: None,
        };
        let components = vec![
            component(23, "BIOS", "BIOS", "1.12"),
            component(3, "Graphics", "Graphics", "32.0.101.6000"),
            component(14, "Audio", "Audio", "6.0.9.12"),
            component(15, "WiFi", "Wi-Fi", "0"),
            component(1, "Chipset", "Chipset", "10.1.19.5"),
            component(87, "VDisplay", "Virtual Display", "1.0.0.0"),
        ];
        let bios_update = DriverUpdate {
            component: components[0].clone(),
            version: "1.14".to_string(),
            version_id: String::new(),
            download_base_url: "https://update.hihonorcdn.com/bios/".to_string(),
            size: 0,
            sha256: None,
            release_date: Some("2026-11-18".to_string()),
            is_update: true,
            package_title: Some("BIOS 1.14".to_string()),
        };
        let graphics_update = DriverUpdate {
            component: components[1].clone(),
            version: "32.0.101.6200".to_string(),
            version_id: String::new(),
            download_base_url: "https://update.hihonorcdn.com/gpu/".to_string(),
            size: 0,
            sha256: None,
            release_date: Some("2026-10-02".to_string()),
            is_update: true,
            package_title: None,
        };
        let audio_update = DriverUpdate {
            component: components[2].clone(),
            version: "6.0.9.12".to_string(),
            version_id: String::new(),
            download_base_url: "https://update.hihonorcdn.com/audio/".to_string(),
            size: 0,
            sha256: None,
            release_date: Some("2026-09-20".to_string()),
            is_update: false,
            package_title: None,
        };
        let result = DriverCheckResult {
            components,
            updates: vec![bios_update, graphics_update, audio_update],
            available_versions: BTreeMap::from([
                (23, "1.14".to_string()),
                (3, "32.0.101.6200".to_string()),
                (14, "6.0.9.12".to_string()),
                (15, "23.80.2.4".to_string()),
                (1, "10.1.19.5".to_string()),
            ]),
            is_complete: true,
            platform_succeeded: true,
            answered_component_ids: BTreeSet::from([23, 3, 14, 15, 1]),
        };
        let mut downloaded = BTreeSet::new();
        downloaded.insert(download_key("driver-3", "32.0.101.6200"));
        let state = state_from_check_result(&info, &result, true, &downloaded);
        assert_eq!(state.model, "HONOR MagicBook Pro 14 2026 (ZQC-P)");
        assert_eq!(state.serial, "SN-123");
        assert_eq!(state.bios_version, "1.12");
        assert_eq!(state.entries.len(), 5);
        let bios = &state.entries[0];
        assert_eq!(bios.kind, DriverEntryKind::Bios);
        assert_eq!(bios.device_key.as_deref(), Some("drivers.dev.bios"));
        assert_eq!(bios.current, "1.12");
        assert_eq!(bios.latest, "1.14");
        assert_eq!(bios.status, DriverEntryStatus::Update);
        assert_eq!(bios.date, "2026-11-18");

        let by_id: BTreeMap<&str, &DriverEntry> = state
            .entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        assert!(!by_id.contains_key("driver-87"));
        let graphics = by_id["driver-3"];
        assert_eq!(graphics.status, DriverEntryStatus::Update);
        assert!(graphics.downloaded);
        let audio = by_id["driver-14"];
        assert_eq!(audio.status, DriverEntryStatus::Updated);
        let wifi = by_id["driver-15"];
        assert_eq!(wifi.status, DriverEntryStatus::Unknown);
        assert_eq!(wifi.current, "");
        assert_eq!(wifi.latest, "23.80.2.4");
        let chipset = by_id["driver-1"];
        assert_eq!(chipset.status, DriverEntryStatus::Updated);
        assert_eq!(chipset.current, "10.1.19.5");
        assert_eq!(chipset.latest, "10.1.19.5");
    }

    #[test]
    fn driver_state_serializes_camel_case_ui_shape() {
        let mut state = DriverState::default();
        state.model = "HONOR MagicBook".to_string();
        state.serial = "SN-1".to_string();
        state.bios_version = "1.12".to_string();
        state.checked_at = Some("19:20:01".to_string());
        state.progress = Some(42);
        state.transfer_kind = Some(DriverTransferKind::Export);
        state.last_result = Some(DriverLastResult::ok("drivers.result.exported"));
        state.entries.push(DriverEntry {
            id: "bios-23".to_string(),
            kind: DriverEntryKind::Bios,
            category: "BIOS".to_string(),
            device_key: Some("drivers.dev.bios".to_string()),
            device: "BIOS".to_string(),
            date: "2026-11-18".to_string(),
            current: "1.12".to_string(),
            latest: "1.14".to_string(),
            status: DriverEntryStatus::Update,
            downloaded: false,
            update: Some(DriverUpdate {
                component: DriverComponent::new(23, "BIOS", "BIOS", "1.12", ""),
                version: "1.14".to_string(),
                version_id: String::new(),
                download_base_url: "https://update.hihonorcdn.com/bios/".to_string(),
                size: 0,
                sha256: None,
                release_date: Some("2026-11-18".to_string()),
                is_update: true,
                package_title: None,
            }),
        });
        let value = serde_json::to_value(&state).unwrap();
        let object = value.as_object().unwrap();
        for key in [
            "model",
            "serial",
            "biosVersion",
            "checkedAt",
            "progress",
            "transferKind",
            "lastResult",
            "entries",
        ] {
            assert!(object.contains_key(key), "missing key {key}");
        }
        assert_eq!(object["transferKind"], "export");
        assert_eq!(object["lastResult"]["kind"], "ok");
        assert_eq!(object["lastResult"]["textKey"], "drivers.result.exported");
        let entry = object["entries"][0].as_object().unwrap();
        assert_eq!(entry["type"], "bios");
        assert_eq!(entry["deviceKey"], "drivers.dev.bios");
        assert_eq!(entry["status"], "update");
        assert_eq!(entry["downloaded"], false);
        assert!(!entry.contains_key("update"), "download metadata must stay internal");
        // Round-trip through serde keeps the public shape (update is skipped).
        let round_tripped: DriverState = serde_json::from_value(value).unwrap();
        assert_eq!(round_tripped.entries[0].id, "bios-23");
        assert!(round_tripped.entries[0].update.is_none());
    }

    #[test]
    fn best_update_prefers_comparable_versions() {
        let base = DriverComponent {
            id: 14,
            name: "Audio".to_string(),
            display_name: "Audio".to_string(),
            current_version: "6.0.9.12".to_string(),
            package_type: String::new(),
            device_name: None,
            app_name: None,
        };
        let date_code = DriverUpdate {
            component: base.clone(),
            version: "20260615".to_string(),
            version_id: String::new(),
            download_base_url: "https://example.invalid/date".to_string(),
            size: 0,
            sha256: None,
            release_date: None,
            is_update: false,
            package_title: None,
        };
        let real = DriverUpdate {
            component: base,
            version: "6.0.9.13".to_string(),
            version_id: String::new(),
            download_base_url: "https://example.invalid/real".to_string(),
            size: 0,
            sha256: None,
            release_date: None,
            is_update: true,
            package_title: None,
        };
        let selected = select_best_update(vec![&date_code, &real]).unwrap();
        assert_eq!(selected.version, "6.0.9.13");
        // merge_updates keeps one package per component.
        let merged = merge_updates(&[date_code.clone()], &[real.clone()]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].version, "6.0.9.13");
    }

    #[test]
    fn support_package_mapping_reuses_installed_and_discovers_new() {
        let installed = DriverComponent::new(1, "Chipset", "Chipset", "10.1.19.5", "");
        let installed_map: BTreeMap<i32, &DriverComponent> = BTreeMap::from([(1, &installed)]);
        let chipset = SupportPackage {
            title: "Chipset 10.1.56.27".to_string(),
            version: "10.1.56.27".to_string(),
            url: "https://download-cn.honor.com/chipset.exe".to_string(),
            update_time: Some("2026-07-30".to_string()),
            category_id: "631".to_string(),
            category_name: "Driver".to_string(),
        };
        let (id, component, discovered) =
            component_for_support_package(&chipset, &installed_map);
        assert_eq!(id, 1);
        assert_eq!(component.current_version, "10.1.19.5");
        assert!(!discovered);

        let camera = SupportPackage {
            title: "Camera Firmware".to_string(),
            version: "1.2.3".to_string(),
            url: "https://download-cn.honor.com/camera.exe".to_string(),
            update_time: Some("2026-06-15T10:00:00".to_string()),
            category_id: "639".to_string(),
            category_name: "Audio".to_string(),
        };
        let (id, component, discovered) = component_for_support_package(&camera, &installed_map);
        assert_eq!(id, 76);
        assert_eq!(component.name, "LuxvisionsCameraDrv");
        assert_eq!(component.app_name.as_deref(), Some("HonorCamera"));
        assert_eq!(component.device_name.as_deref(), Some("Camera"));
        assert!(discovered);

        let unknown = SupportPackage {
            title: "Mystery Tool".to_string(),
            version: "9.9".to_string(),
            url: "https://download-cn.honor.com/tool.exe".to_string(),
            update_time: None,
            category_id: "999".to_string(),
            category_name: "Software".to_string(),
        };
        let (id, component, discovered) = component_for_support_package(&unknown, &installed_map);
        assert!(id >= 1000);
        assert_eq!(component.name, "Mystery Tool");
        assert!(discovered);
    }

    #[test]
    fn wmi_json_fallbacks_parse() {
        let drivers = parse_wmi_drivers_json(
            r#"[{"DeviceName":"Intel Wi-Fi","DeviceID":"PCI\\VEN_8086","DriverVersion":"23.1","DriverProviderName":"Intel","DeviceClass":"NET"},{"DeviceName":"No Driver","DeviceID":"X","DriverVersion":null,"DriverProviderName":"","DeviceClass":""}]"#,
        );
        assert_eq!(drivers.len(), 1);
        assert_eq!(drivers[0].version, "23.1");
        assert_eq!(drivers[0].device_class, "NET");
        let single = parse_wmi_missing_json(
            r#"{"Name":"Unknown device","DeviceID":"ACPI\\INT1","PNPClass":"HIDClass"}"#,
        );
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].device_id, "ACPI\\INT1");

        let machine = parse_wmi_machine_json(
            r#"{"Serial":"SN-WMI","Bios":"1.12","Model":"HONOR MagicBook","Sku":"SKU-1","Family":"MagicBook"}"#,
        )
        .unwrap();
        assert_eq!(machine.serial, "SN-WMI");
        assert_eq!(machine.bios, "1.12");
        assert_eq!(machine.model, "HONOR MagicBook");
    }

    #[test]
    fn zip_archive_round_trips_through_honor_net_extractor() {
        let root = temp_dir("zip");
        let source = root.path().join("source");
        fs::create_dir_all(source.join("sub")).unwrap();
        fs::write(source.join("a.inf"), b"[Version]\nSignature=\"$WINDOWS NT$\"\n").unwrap();
        fs::write(source.join("sub").join("b.sys"), vec![0x7Fu8; 150_000]).unwrap();
        let archive = root.path().join("drivers.zip");
        write_zip_directory(&source, &archive).unwrap();
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let extracted = root.path().join("extracted");
        extract_archive(&archive, &extracted).unwrap();
        assert_eq!(
            fs::read(extracted.join("a.inf")).unwrap(),
            fs::read(source.join("a.inf")).unwrap()
        );
        assert_eq!(
            fs::read(extracted.join("sub").join("b.sys")).unwrap(),
            fs::read(source.join("sub").join("b.sys")).unwrap()
        );
    }

    #[test]
    fn transfer_result_and_timestamps_validate() {
        let timestamp = format_utc_timestamp(2026, 12, 30, 19, 20, 21, 123);
        assert_eq!(timestamp, "2026-12-30T19:20:21.123Z");
        assert!(honor_net::drivers::parse_utc_timestamp_nanos(&timestamp).is_some());
        let written = honor_net::drivers::parse_utc_timestamp_nanos(&timestamp).unwrap();

        let mut result = success_result(7, false);
        result.written_at_utc = Some(timestamp.clone());
        let bytes = serde_json::to_vec(&result).unwrap();
        let parsed = parse_transfer_result_json(&bytes).unwrap();
        assert!(parsed.succeeded);
        assert_eq!(parsed.package_count, 7);
        assert!(!parsed.reboot_required);
        assert!(should_accept_result(Some(&parsed), 0, written - 1));
        assert!(!should_accept_result(Some(&parsed), 1, written - 1));
        assert!(!should_accept_result(Some(&parsed), 0, written + 1));

        let failed = failure_result("boom");
        let parsed_failed = parse_transfer_result_json(&serde_json::to_vec(&failed).unwrap()).unwrap();
        assert!(!parsed_failed.succeeded);
        assert_eq!(parsed_failed.error.as_deref(), Some("boom"));
    }

    #[test]
    fn default_names_and_os_version_strings() {
        assert_eq!(
            default_export_file_name("HONOR MagicBook Pro 14 (ZQC-P)", "2026-12-30"),
            "HONOR MagicBook Pro 14 (ZQC-P)-drivers-2026-12-30.zip"
        );
        assert_eq!(default_export_file_name("a/b:c", "2026-01-01"), "a_b_c-drivers-2026-01-01.zip");
        assert_eq!(default_export_file_name("   ", "2026-01-01"), "Honor-drivers-2026-01-01.zip");
        assert_eq!(
            format_os_version(10, 0, "26100"),
            "Microsoft Windows NT 10.0.26100"
        );
        assert_eq!(format_os_version(10, 0, ""), "Microsoft Windows NT 10.0");
        assert_eq!(format_local_hms(9, 5, 7), "09:05:07");
        assert_eq!(format_date_parts(2026, 1, 2), "2026-01-02");
    }

    #[test]
    fn folder_backup_copy_preserves_tree() {
        let root = temp_dir("folder-copy");
        let source = root.path().join("source");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("a.inf"), b"[Version]\n").unwrap();
        fs::write(source.join("nested").join("b.sys"), b"driver-bytes").unwrap();
        let destination = root.path().join("backup");
        copy_directory_with_progress(&source, &destination, None).unwrap();
        assert_eq!(fs::read(destination.join("a.inf")).unwrap(), b"[Version]\n");
        assert_eq!(
            fs::read(destination.join("nested").join("b.sys")).unwrap(),
            b"driver-bytes"
        );
    }

    #[test]
    fn folder_backup_validation_and_progress_helpers() {
        assert_eq!(
            default_export_folder_name("HONOR MagicBook Pro 14 (ZQC-P)", "2026-12-30"),
            "HONOR MagicBook Pro 14 (ZQC-P)-drivers-2026-12-30"
        );
        assert!(validate_export_folder_target(Path::new(r"C:\")).is_err());
        let root = temp_dir("folder-target");
        let existing = root.path().join("existing");
        fs::create_dir_all(&existing).unwrap();
        assert!(validate_export_folder_target(&existing).is_err());
        let fresh = root.path().join("fresh-folder");
        assert!(validate_export_folder_target(&fresh).is_ok());

        let record = DriverTransferProgressRecord {
            phase: "packing".to_string(),
            processed_count: 5,
            total_count: 10,
            current_package: Some("a.inf".to_string()),
            written_at_utc: None,
        };
        assert_eq!(transfer_progress_percent(&record), 55);
        let preparing = DriverTransferProgressRecord {
            phase: "preparing".to_string(),
            ..Default::default()
        };
        assert_eq!(transfer_progress_percent(&preparing), 5);
    }

    #[test]
    fn transfer_last_result_carries_package_count() {
        let exported = success_result(7, false);
        let last = last_result_from_transfer(DriverTransferKind::Export, &exported);
        assert_eq!(last.package_count, Some(7));
        assert_eq!(last.reboot_required, Some(false));
        assert_eq!(last.text_key.as_deref(), Some("drivers.result.exported"));
        let imported = success_result(3, true);
        let last = last_result_from_transfer(DriverTransferKind::Import, &imported);
        assert_eq!(last.package_count, Some(3));
        assert_eq!(last.reboot_required, Some(true));
        assert_eq!(last.text_key.as_deref(), Some("drivers.result.imported"));
    }

    #[test]
    fn zip_export_limits_match_restore_budget() {
        let too_many: Vec<PathBuf> = (0..=MAX_ARCHIVE_ENTRIES)
            .map(|index| PathBuf::from(format!("file-{index}.inf")))
            .collect();
        let error = check_zip_export_limits(&too_many).unwrap_err();
        assert!(error.contains("folder"));
    }

    #[test]
    fn win_trust_struct_layout_matches_native_headers() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<WinTrustFileInfo>(), 32);
            assert_eq!(std::mem::size_of::<WinTrustData>(), 80);
        }
        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(std::mem::size_of::<WinTrustFileInfo>(), 16);
            assert_eq!(std::mem::size_of::<WinTrustData>(), 48);
        }
        assert_eq!(std::mem::size_of::<SpDevInfoData>(), if cfg!(target_pointer_width = "64") { 32 } else { 28 });
        let _ = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    }
}

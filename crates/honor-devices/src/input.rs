//! Input devices and keyboard control.
//!
//! This module contains the HID enumeration, the Honor touchpad vendor
//! channel and its overlapped report monitor, the touchscreen controller
//! switch, the Windows-key hook filter/service, and the standard key helpers.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use honor_core::settings::{HotkeyAction, HotkeyKey, TouchpadEdgeGesture, WinKeyLockMode};

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum InputError {
    #[error("Win32 error {code}: {message}")]
    Win32 { code: u32, message: String },
    #[error("no compatible Honor touchpad was found")]
    TouchpadNotFound,
    #[error("{0}")]
    Message(String),
}

#[cfg(windows)]
pub(crate) fn win32_code_from_error(error: &windows::core::Error) -> u32 {
    let hr = error.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

#[cfg(windows)]
fn win32_error(code: u32, context: &str) -> InputError {
    InputError::Win32 {
        code,
        message: format!("{context} ({})", crate::win::error_message(code)),
    }
}

#[cfg(windows)]
fn error_as_win32(error: &windows::core::Error, context: &str) -> InputError {
    let code = {
        let extracted = win32_code_from_error(error);
        if extracted == 0 {
            crate::win::last_error_code()
        } else {
            extracted
        }
    };
    win32_error(code, context)
}

// ===========================================================================
// HID enumeration and handles
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidDeviceInfo {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_length: u16,
    pub output_report_length: u16,
}

impl HidDeviceInfo {
    /// Opens the collection for asynchronous reads (`FILE_FLAG_OVERLAPPED`).
    #[cfg(windows)]
    pub fn open_for_reading(&self) -> Result<HidHandle, InputError> {
        HidHandle::open(
            &self.path,
            windows::Win32::Foundation::GENERIC_READ.0,
            windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED,
        )
    }

    #[cfg(not(windows))]
    pub fn open_for_reading(&self) -> Result<HidHandle, InputError> {
        Err(InputError::Message(
            "HID is only available on Windows".to_string(),
        ))
    }

    /// Opens the collection for read/write output reports (not overlapped).
    #[cfg(windows)]
    pub fn open_for_write(&self) -> Result<HidHandle, InputError> {
        HidHandle::open(
            &self.path,
            windows::Win32::Foundation::GENERIC_READ.0
                | windows::Win32::Foundation::GENERIC_WRITE.0,
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
        )
    }

    #[cfg(not(windows))]
    pub fn open_for_write(&self) -> Result<HidHandle, InputError> {
        Err(InputError::Message(
            "HID is only available on Windows".to_string(),
        ))
    }
}

/// Owned HID device handle. Never leaves its creator thread.
pub struct HidHandle {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

impl HidHandle {
    #[cfg(windows)]
    fn open(
        path: &str,
        desired_access: u32,
        flags: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
    ) -> Result<Self, InputError> {
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        let wide = crate::win::wide(path);
        let handle = unsafe {
            CreateFileW(
                windows::core::PCWSTR(wide.as_ptr()),
                desired_access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        }
        .map_err(|error| error_as_win32(&error, "Could not open the HID device"))?;
        Ok(Self { handle })
    }

    #[cfg(windows)]
    pub fn raw_handle(&self) -> windows::Win32::Foundation::HANDLE {
        self.handle
    }

    /// Sends an output report through `HidD_SetOutputReport` (required for the
    /// 33-byte 2026 touchpad generation, where WriteFile returns
    /// ERROR_INVALID_PARAMETER).
    #[cfg(windows)]
    pub fn set_output_report(&self, report: &[u8]) -> Result<(), InputError> {
        let ok = unsafe {
            windows::Win32::Devices::HumanInterfaceDevice::HidD_SetOutputReport(
                self.handle,
                report.as_ptr().cast(),
                report.len() as u32,
            )
        };
        if ok {
            Ok(())
        } else {
            Err(win32_error(
                crate::win::last_error_code(),
                "Could not write the setting to the touchpad.",
            ))
        }
    }

    /// Writes an output report through WriteFile and returns the byte count.
    #[cfg(windows)]
    pub fn write_report(&self, report: &[u8]) -> Result<u32, InputError> {
        let mut written = 0u32;
        let result = unsafe {
            windows::Win32::Storage::FileSystem::WriteFile(
                self.handle,
                Some(report),
                Some(&mut written),
                None,
            )
        };
        match result {
            Ok(()) => Ok(written),
            Err(error) => Err(error_as_win32(
                &error,
                "Could not write the setting to the touchpad.",
            )),
        }
    }

    #[cfg(not(windows))]
    pub fn set_output_report(&self, _report: &[u8]) -> Result<(), InputError> {
        Err(InputError::Message(
            "HID is only available on Windows".to_string(),
        ))
    }

    #[cfg(not(windows))]
    pub fn write_report(&self, _report: &[u8]) -> Result<u32, InputError> {
        Err(InputError::Message(
            "HID is only available on Windows".to_string(),
        ))
    }
}

#[cfg(windows)]
impl Drop for HidHandle {
    fn drop(&mut self) {
        if self.handle.0 != windows::Win32::Foundation::INVALID_HANDLE_VALUE.0
            && !self.handle.0.is_null()
        {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

/// Enumerates all present HID interfaces. Only ERROR_NO_MORE_ITEMS (259) ends
/// the enumeration; other errors are returned so a transient failure is not
/// cached as "no device".
pub fn enumerate_hid_devices() -> Result<Vec<HidDeviceInfo>, InputError> {
    #[cfg(windows)]
    {
        enumerate_hid_devices_windows()
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

#[cfg(windows)]
fn enumerate_hid_devices_windows() -> Result<Vec<HidDeviceInfo>, InputError> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SETUP_DI_GET_CLASS_DEVS_FLAGS,
        SP_DEVICE_INTERFACE_DATA,
    };
    use windows::Win32::Devices::HumanInterfaceDevice::{
        HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
        HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, PHIDP_PREPARSED_DATA,
    };

    let hid_guid = unsafe { HidD_GetHidGuid() };
    let flags = SETUP_DI_GET_CLASS_DEVS_FLAGS(DIGCF_PRESENT.0 | DIGCF_DEVICEINTERFACE.0);
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(&hid_guid),
            windows::core::PCWSTR::null(),
            None,
            flags,
        )
    }
    .map_err(|error| error_as_win32(&error, "SetupDiGetClassDevsW(HID) failed"))?;
    if set.is_invalid() {
        return Err(win32_error(
            crate::win::last_error_code(),
            "SetupDiGetClassDevsW(HID) returned an invalid handle",
        ));
    }

    let mut devices = Vec::new();
    let result = (|| -> Result<(), InputError> {
        let mut index = 0u32;
        loop {
            let mut interface = SP_DEVICE_INTERFACE_DATA::default();
            interface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            match unsafe {
                SetupDiEnumDeviceInterfaces(set, None, &hid_guid, index, &mut interface)
            } {
                Ok(()) => {}
                Err(error) => {
                    let code = win32_code_from_error(&error);
                    let code = if code == 0 {
                        crate::win::last_error_code()
                    } else {
                        code
                    };
                    if code == 259 {
                        // ERROR_NO_MORE_ITEMS
                        break;
                    }
                    return Err(win32_error(code, "SetupDiEnumDeviceInterfaces failed"));
                }
            }
            index += 1;

            let Some(path) = get_device_path(set, &interface) else {
                // A node can disappear between enumeration and detail query.
                continue;
            };
            let Some(handle) = open_for_attributes(&path) else {
                continue;
            };

            let mut attributes = HIDD_ATTRIBUTES {
                Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            if !unsafe { HidD_GetAttributes(handle.raw_handle(), &mut attributes) } {
                continue;
            }

            let mut usage_page = 0u16;
            let mut usage = 0u16;
            let mut input_length = 64u16;
            let mut output_length = 0u16;
            let mut preparsed = PHIDP_PREPARSED_DATA(0);
            if unsafe { HidD_GetPreparsedData(handle.raw_handle(), &mut preparsed) } {
                let mut caps = HIDP_CAPS::default();
                let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
                if status.0 == 0x0011_0000 {
                    usage_page = caps.UsagePage;
                    usage = caps.Usage;
                    input_length = caps.InputReportByteLength;
                    output_length = caps.OutputReportByteLength;
                }
                unsafe {
                    let _ = HidD_FreePreparsedData(preparsed);
                }
            }

            devices.push(HidDeviceInfo {
                path,
                vendor_id: attributes.VendorID,
                product_id: attributes.ProductID,
                usage_page,
                usage,
                input_report_length: input_length,
                output_report_length: output_length,
            });
        }
        Ok(())
    })();

    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    result?;
    Ok(devices)
}

#[cfg(windows)]
fn open_for_attributes(path: &str) -> Option<HidHandle> {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let wide = crate::win::wide(path);
    let handle = unsafe {
        CreateFileW(
            windows::core::PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;
    Some(HidHandle { handle })
}

#[cfg(windows)]
fn get_device_path(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    interface: &windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVICE_INTERFACE_DATA,
) -> Option<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiGetDeviceInterfaceDetailW, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    let mut required = 0u32;
    let _ = unsafe {
        SetupDiGetDeviceInterfaceDetailW(set, interface, None, 0, Some(&mut required), None)
    };
    if required == 0 {
        return None;
    }
    let header_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
    if required < header_size || required < 4 {
        return None;
    }
    let mut buffer = vec![0u8; required as usize];
    let cb_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
    unsafe {
        std::ptr::write_unaligned(buffer.as_mut_ptr() as *mut u32, cb_size);
    }
    let result = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            set,
            interface,
            Some(buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W),
            required,
            None,
            None,
        )
    };
    if result.is_err() {
        return None;
    }
    let units: Vec<u16> = buffer[4..]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let path = crate::win::from_wide(&units);
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

// ===========================================================================
// Honor touchpad vendor link
// ===========================================================================

pub const TOUCHPAD_REPORT_ID: u8 = 0x0E;
pub const TOUCHPAD_PRESSURE_SENSITIVITY_COMMAND: u8 = 0x01;
pub const TOUCHPAD_HAPTICS_COMMAND: u8 = 0x02;
pub const TOUCHPAD_GESTURE_EVENT_COMMAND: u8 = 0x03;
pub const TOUCHPAD_VOLUME_EVENT_COMMAND: u8 = 0x04;
pub const TOUCHPAD_TELEMETRY_STATUS_EVENT_COMMAND: u8 = 0x0E;
pub const TOUCHPAD_EDGE_BRIGHTNESS_COMMAND: u8 = 0x07;
pub const TOUCHPAD_EDGE_VOLUME_COMMAND: u8 = 0x08;
pub const TOUCHPAD_EDGE_CONTROL_CENTER_COMMAND: u8 = 0x09;
pub const TOUCHPAD_WINDOW_CORNER_COMMAND: u8 = 0x0A;
pub const TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND: u8 = 0xF0;
pub const TOUCHPAD_CONTROL_CENTER_EVENT_COMMAND: u8 = 0x0A;
pub const TOUCHPAD_CONTROL_CENTER_EVENT_VALUE: u8 = 0x03;
pub const TOUCHPAD_TOP_LEFT_CORNER_EVENT_COMMAND: u8 = 0x08;
pub const TOUCHPAD_TOP_RIGHT_CORNER_EVENT_COMMAND: u8 = 0x09;
pub const TOUCHPAD_CORNER_EVENT_VALUE: u8 = 0x00;

pub const KNOWN_GESTURE_IDS: [i32; 13] = [1, 2, 3, 4, 5, 6, 15, 16, 17, 18, 20, 26, 27];

pub const TOUCHPAD_DEFAULT_REPORT_LENGTH: usize = 9;
const TOUCHPAD_MINIMUM_CAPABILITY_REPORT_LENGTH: usize = 5;
const TOUCHPAD_VENDOR_USAGE_PAGE: u16 = 0xFF00;
const TOUCHPAD_VENDOR_USAGE: u16 = 0x0001;
const TOUCHPAD_ENUMERATION_RETRY_DELAY: Duration = Duration::from_secs(5);
const TOUCHPAD_HWID_MARKERS: [&str; 3] = ["forcepad", "touchpad", "goodix"];
const HONOR_HWID_KEY_PATH: &str = r"SOFTWARE\HONOR\HWID";

/// True for the 9-byte force-pad layout carrying pressure (0x01) and haptics (0x02).
pub fn force_pad_feel_supported(output_report_length: u16) -> bool {
    output_report_length > 0 && output_report_length <= 9
}

/// Builds the fixed-size vendor output report `<0E> <command> <value> 0...`.
pub fn build_touchpad_report(output_report_length: u16, command: u8, value: u8) -> Vec<u8> {
    let length = if output_report_length > 0 {
        output_report_length as usize
    } else {
        TOUCHPAD_DEFAULT_REPORT_LENGTH
    }
    .max(3);
    let mut report = vec![0u8; length];
    report[0] = TOUCHPAD_REPORT_ID;
    report[1] = command;
    report[2] = value;
    report
}

/// The 33-byte 2026 generation rejects WriteFile with ERROR_INVALID_PARAMETER;
/// it needs HidD_SetOutputReport instead.
pub fn uses_hid_set_output_report(output_report_length: u16) -> bool {
    output_report_length as usize > TOUCHPAD_DEFAULT_REPORT_LENGTH
}

fn find_hex_token(segment: &str, prefix: &str) -> Option<u16> {
    let lower_segment = segment.to_ascii_lowercase();
    let lower_prefix = prefix.to_ascii_lowercase();
    let mut search_start = 0usize;
    while let Some(relative) = lower_segment[search_start..].find(&lower_prefix) {
        let start = search_start + relative + lower_prefix.len();
        let rest = &segment[start..];
        if rest.len() >= 4 && rest.as_bytes()[..4].iter().all(|byte| byte.is_ascii_hexdigit()) {
            return u16::from_str_radix(&rest[..4], 16).ok();
        }
        search_start = start;
    }
    None
}

/// Extracts unique VID/PID pairs from `HKLM\SOFTWARE\HONOR\HWID` entries
/// whose name mentions a touchpad marker. Every semicolon/comma segment is
/// parsed independently so a VID from one token never pairs with a PID from
/// another. Unknown touchpads are still found by the live HID probe.
pub fn parse_touchpad_hardware_ids(entries: &[(String, String)]) -> Vec<(u16, u16)> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for (name, value) in entries {
        let lower_name = name.to_ascii_lowercase();
        if name.trim().is_empty()
            || !TOUCHPAD_HWID_MARKERS
                .iter()
                .any(|marker| lower_name.contains(marker))
            || value.trim().is_empty()
        {
            continue;
        }
        for segment in value.split([';', ',']) {
            let segment = segment.trim();
            if segment.is_empty() {
                continue;
            }
            let Some(vendor) = find_hex_token(segment, "VID_") else {
                continue;
            };
            let Some(product) = find_hex_token(segment, "PID_") else {
                continue;
            };
            if vendor == 0 || product == 0 {
                continue;
            }
            if seen.insert((vendor, product)) {
                result.push((vendor, product));
            }
        }
    }
    result
}

/// Decodes one gesture bit from a `0E F0` capability report using the vendor
/// bitmap layout: `maxBits = len * 8 - 16`, bit `(id % 8)` of byte `(id / 8) + 2`.
pub fn is_gesture_id_supported(report: &[u8], gesture_id: i32) -> bool {
    if gesture_id < 0
        || report.len() < 3
        || report[0] != TOUCHPAD_REPORT_ID
        || report[1] != TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND
    {
        return false;
    }
    let max_bits = (report.len() * 8) as i32 - 16;
    if gesture_id >= max_bits {
        return false;
    }
    let byte_index = (gesture_id / 8) as usize + 2;
    byte_index < report.len() && report[byte_index] & (1 << (gesture_id % 8)) != 0
}

pub fn is_edge_gesture_supported(report: &[u8], gesture: TouchpadEdgeGesture) -> bool {
    match gesture {
        TouchpadEdgeGesture::Brightness => {
            is_gesture_id_supported(report, 3) || is_gesture_id_supported(report, 4)
        }
        TouchpadEdgeGesture::Volume => {
            is_gesture_id_supported(report, 5) || is_gesture_id_supported(report, 6)
        }
        TouchpadEdgeGesture::ControlCenter => is_gesture_id_supported(report, 18),
        TouchpadEdgeGesture::WindowCorners => {
            is_gesture_id_supported(report, 15) || is_gesture_id_supported(report, 16)
        }
    }
}

pub fn decode_supported_gesture_ids(report: &[u8]) -> Vec<i32> {
    if report.len() < 3
        || report[0] != TOUCHPAD_REPORT_ID
        || report[1] != TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND
    {
        return Vec::new();
    }
    KNOWN_GESTURE_IDS
        .iter()
        .copied()
        .filter(|&id| is_gesture_id_supported(report, id))
        .collect()
}

/// True when the report is a plausible `0E F0` bitmap: at least three bitmap
/// bytes and at least one supported bit set. Bare echoes and all-zero replies
/// are treated as unknown rather than "nothing supported".
pub fn is_plausible_capability_report(report: &[u8]) -> bool {
    if report.len() < TOUCHPAD_MINIMUM_CAPABILITY_REPORT_LENGTH
        || report[0] != TOUCHPAD_REPORT_ID
        || report[1] != TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND
    {
        return false;
    }
    report[2..].iter().any(|&value| value != 0)
}

fn is_touchpad_vendor_collection(device: &HidDeviceInfo) -> bool {
    device.usage_page == TOUCHPAD_VENDOR_USAGE_PAGE
        && device.usage == TOUCHPAD_VENDOR_USAGE
        && device.output_report_length >= 3
}

/// Sends `0E F0 00` to a vendor collection and waits briefly for a plausible
/// capability reply. Returns `(write_succeeded, report)`; the report is only
/// returned when it is a valid `0E F0` bitmap.
#[cfg(windows)]
fn probe_vendor_collection(device: &HidDeviceInfo) -> (bool, Option<Vec<u8>>) {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::Storage::FileSystem::ReadFile;
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let Ok(read_handle) = device.open_for_reading() else {
        return (false, None);
    };
    let Ok(write_handle) = device.open_for_write() else {
        return (false, None);
    };
    let Ok(event) = (unsafe {
        CreateEventW(None, false, false, windows::core::PCWSTR::null())
    }) else {
        return (false, None);
    };
    let _event_guard = EventHandle(event);
    let mut buffer = vec![0u8; device.input_report_length.max(64) as usize];
    let mut overlapped = OVERLAPPED::default();
    overlapped.hEvent = event;
    let mut bytes = 0u32;
    let read_result = unsafe {
        ReadFile(
            read_handle.raw_handle(),
            Some(&mut buffer),
            Some(&mut bytes),
            Some(&mut overlapped),
        )
    };
    let pending = match &read_result {
        Ok(()) => false,
        Err(error) => win32_code_from_error(error) == 997,
    };
    let report = build_touchpad_report(
        device.output_report_length,
        TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND,
        0,
    );
    let write_ok = if uses_hid_set_output_report(device.output_report_length) {
        write_handle.set_output_report(&report).is_ok()
    } else {
        write_handle
            .write_report(&report)
            .map(|written| written as usize == report.len())
            .unwrap_or(false)
    };
    let cancel_read = || unsafe {
        let _ = CancelIoEx(read_handle.raw_handle(), Some(&overlapped));
        let mut transferred = 0u32;
        let _ = GetOverlappedResult(read_handle.raw_handle(), &overlapped, &mut transferred, true);
    };
    let mut capability = None;
    if write_ok {
        let signaled = if !pending && read_result.is_ok() {
            true
        } else {
            unsafe { WaitForSingleObject(event, 250) == WAIT_OBJECT_0 }
        };
        if signaled {
            let mut transferred = 0u32;
            let got = unsafe {
                GetOverlappedResult(
                    read_handle.raw_handle(),
                    &overlapped,
                    &mut transferred,
                    false,
                )
            };
            if got.is_ok() {
                let count = transferred as usize;
                if count >= 3
                    && count <= buffer.len()
                    && is_plausible_capability_report(&buffer[..count])
                {
                    capability = Some(buffer[..count].to_vec());
                }
            }
        } else if pending {
            cancel_read();
        }
    } else if pending {
        cancel_read();
    }
    (write_ok, capability)
}

#[cfg(not(windows))]
fn probe_vendor_collection(_device: &HidDeviceInfo) -> (bool, Option<Vec<u8>>) {
    (false, None)
}

/// Picks a touchpad among vendor collections. A device that answers the
/// capability query wins; otherwise the first vendor collection that accepted
/// the query write is used (firmware without a capability reply, such as the
/// 2026 generation).
fn discover_by_probe(
    collections: &[HidDeviceInfo],
) -> (Option<HidDeviceInfo>, Option<Vec<u8>>) {
    let mut write_only = None;
    for device in collections {
        let (wrote, report) = probe_vendor_collection(device);
        if wrote {
            if let Some(report) = report {
                return (Some(device.clone()), Some(report));
            }
            if write_only.is_none() {
                write_only = Some(device.clone());
            }
        }
    }
    (write_only, None)
}

struct LinkState {
    cached_device: Option<HidDeviceInfo>,
    cache_valid: bool,
    candidates: Option<Vec<(u16, u16)>>,
    registry_devices: Option<Vec<(u16, u16)>>,
    capability_report: Option<Vec<u8>>,
    capability_generation: u64,
    next_enumeration: Option<Instant>,
}

/// Control channel for the Honor touchpad firmware (Goodix force pad).
pub struct TouchpadVendorLink {
    state: Mutex<LinkState>,
    send_lock: Mutex<()>,
}

impl Default for TouchpadVendorLink {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchpadVendorLink {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(LinkState {
                cached_device: None,
                cache_valid: false,
                candidates: None,
                registry_devices: None,
                capability_report: None,
                capability_generation: 0,
                next_enumeration: None,
            }),
            send_lock: Mutex::new(()),
        }
    }

    /// Reads `HKLM\SOFTWARE\HONOR\HWID` and parses touchpad-marker entries.
    pub fn read_registry_force_pad_devices() -> Vec<(u16, u16)> {
        #[cfg(windows)]
        {
            let entries = crate::win::enum_string_values(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                HONOR_HWID_KEY_PATH,
            );
            parse_touchpad_hardware_ids(&entries)
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// VID/PID pairs advertised by the machine's HWID registry key, cached for the run.
    pub fn candidate_devices(&self) -> Vec<(u16, u16)> {
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(_) => return Vec::new(),
        };
        if let Some(cached) = &state.candidates {
            return cached.clone();
        }
        let registry_devices = Self::read_registry_force_pad_devices();
        state.registry_devices = Some(registry_devices.clone());
        state.candidates = Some(registry_devices.clone());
        registry_devices
    }

    /// Sanitized discovery summary for self-test reports.
    pub fn describe_discovery(&self) -> String {
        let registry_devices = self.registry_devices();
        let matched = self.find_device();
        let source = match &matched {
            None => "none",
            Some(device) => {
                if registry_devices.contains(&(device.vendor_id, device.product_id)) {
                    "HWID"
                } else {
                    "hid-probe"
                }
            }
        };
        let hwid_text = if registry_devices.is_empty() {
            "absent".to_string()
        } else {
            registry_devices
                .iter()
                .map(|(vendor, product)| format!("VID_{vendor:04X}&PID_{product:04X}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let caps_text = self.describe_capabilities();
        match matched {
            Some(device) => format!(
                "source={source}, hwid=[{hwid_text}], device={:04X}:{:04X}, report={}, caps=[{caps_text}]",
                device.vendor_id,
                device.product_id,
                device.output_report_length,
            ),
            None => format!("source=none, hwid=[{hwid_text}]"),
        }
    }

    fn registry_devices(&self) -> Vec<(u16, u16)> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.registry_devices.clone())
            .unwrap_or_default()
    }

    pub fn find_device(&self) -> Option<HidDeviceInfo> {
        {
            let Ok(state) = self.state.lock() else {
                return None;
            };
            if state.cache_valid {
                return state.cached_device.clone();
            }
            if let Some(retry_at) = state.next_enumeration {
                if Instant::now() < retry_at {
                    return None;
                }
            }
        }

        let registry = self.candidate_devices();
        let enumerated = enumerate_hid_devices();
        let (found, probed_report) = match enumerated {
            Ok(devices) => {
                let mut collections: Vec<HidDeviceInfo> = devices
                    .into_iter()
                    .filter(is_touchpad_vendor_collection)
                    .collect();
                // Registry-declared devices come first and need no probe.
                collections.sort_by_key(|device| {
                    !registry.contains(&(device.vendor_id, device.product_id))
                });
                let registry_device = collections.iter().find(|device| {
                    registry.contains(&(device.vendor_id, device.product_id))
                }).cloned();
                if let Some(device) = registry_device {
                    (Some(device), None)
                } else {
                    discover_by_probe(&collections)
                }
            }
            Err(_) => {
                if let Ok(mut state) = self.state.lock() {
                    state.next_enumeration = Some(Instant::now() + TOUCHPAD_ENUMERATION_RETRY_DELAY);
                }
                return None;
            }
        };

        let mut state = self.state.lock().ok()?;
        if let Some(device) = found {
            if let Some(report) = probed_report {
                if is_plausible_capability_report(&report) {
                    state.capability_report = Some(report);
                }
            }
            state.cached_device = Some(device.clone());
            state.cache_valid = true;
            state.next_enumeration = None;
            Some(device)
        } else {
            state.next_enumeration = Some(Instant::now() + TOUCHPAD_ENUMERATION_RETRY_DELAY);
            None
        }
    }

    pub fn is_supported(&self) -> bool {
        self.find_device().is_some()
    }

    /// True for the 9-byte force-pad layout that supports pressure and haptics.
    pub fn supports_force_pad_feel(&self) -> bool {
        self.find_device()
            .map(|device| force_pad_feel_supported(device.output_report_length))
            .unwrap_or(false)
    }

    pub fn capability_generation(&self) -> u64 {
        self.state
            .lock()
            .map(|state| state.capability_generation)
            .unwrap_or(0)
    }

    pub fn advance_capability_generation(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.capability_generation = state.capability_generation.wrapping_add(1);
        }
    }

    pub fn invalidate_device_path(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.cached_device = None;
            state.cache_valid = false;
            state.next_enumeration = None;
        }
    }

    /// Resets the device path, HWID candidates and gesture capabilities.
    /// Returns true when a capability bitmap was previously stored.
    pub fn invalidate_cache(&self) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let had_capabilities = state.capability_report.is_some();
        state.capability_generation = state.capability_generation.wrapping_add(1);
        state.cached_device = None;
        state.cache_valid = false;
        state.next_enumeration = None;
        state.candidates = None;
        state.registry_devices = None;
        state.capability_report = None;
        had_capabilities
    }

    pub fn try_store_capabilities(&self, report: &[u8], generation: u64) -> bool {
        if !is_plausible_capability_report(report) {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if generation != state.capability_generation {
            return false;
        }
        state.capability_report = Some(report.to_vec());
        true
    }

    pub fn try_store_capabilities_current(&self, report: &[u8]) -> bool {
        let generation = self.capability_generation();
        self.try_store_capabilities(report, generation)
    }

    /// Defaults to true until a `0E F0` bitmap arrives, so older firmware
    /// without query support keeps every gesture available.
    pub fn is_gesture_supported(&self, gesture: TouchpadEdgeGesture) -> bool {
        let Ok(state) = self.state.lock() else {
            return true;
        };
        match &state.capability_report {
            None => true,
            Some(report) => is_edge_gesture_supported(report, gesture),
        }
    }

    pub fn get_supported_gesture_ids(&self) -> Option<Vec<i32>> {
        let state = self.state.lock().ok()?;
        state
            .capability_report
            .as_ref()
            .map(|report| decode_supported_gesture_ids(report))
    }

    pub fn describe_capabilities(&self) -> String {
        match self.get_supported_gesture_ids() {
            Some(ids) => {
                if ids.is_empty() {
                    "none".to_string()
                } else {
                    ids.iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                }
            }
            None => "unknown".to_string(),
        }
    }

    /// Sends `0E F0 00` best-effort.
    pub fn try_query_capabilities(&self) {
        let _ = self.send(TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND, 0x00);
    }

    /// Writes a subcommand to the firmware, retrying once with a fresh
    /// enumeration if the cached path went dead.
    pub fn send(&self, command: u8, value: u8) -> Result<(), InputError> {
        let _send_guard = self
            .send_lock
            .lock()
            .map_err(|_| InputError::Message("touchpad send lock poisoned".to_string()))?;
        for attempt in 0..2 {
            let device = self.find_device().ok_or(InputError::TouchpadNotFound)?;
            match self.try_send(&device, command, value) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    self.invalidate_device_path();
                    if attempt > 0 {
                        return Err(error);
                    }
                }
            }
        }
        Err(InputError::TouchpadNotFound)
    }

    fn try_send(
        &self,
        device: &HidDeviceInfo,
        command: u8,
        value: u8,
    ) -> Result<(), InputError> {
        let handle = device.open_for_write().map_err(|error| match error {
            InputError::Win32 { code, .. } => {
                win32_error(code, "Could not open the touchpad for writing.")
            }
            other => other,
        })?;
        let report = build_touchpad_report(device.output_report_length, command, value);
        if uses_hid_set_output_report(device.output_report_length) {
            return handle.set_output_report(&report);
        }
        let written = handle.write_report(&report)?;
        if written as usize != report.len() {
            return Err(win32_error(
                29, // ERROR_WRITE_FAULT; WriteFile returned true so last-error is stale
                &format!(
                    "Short write to the touchpad ({written}/{} bytes).",
                    report.len()
                ),
            ));
        }
        Ok(())
    }
}

// ===========================================================================
// Touchpad report classification and overlapped reader
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchpadWindowCorner {
    TopLeft,
    TopRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchpadReportKind {
    Unknown,
    Capabilities,
    TelemetryStatus,
    TopLeftCorner,
    TopRightCorner,
    ControlCenter,
    BrightnessUp,
    BrightnessDown,
    VolumeUp,
    VolumeDown,
}

pub fn classify_touchpad_report(report_type: u8, value: u8) -> TouchpadReportKind {
    if report_type == TOUCHPAD_GESTURE_SUPPORT_QUERY_COMMAND {
        return TouchpadReportKind::Capabilities;
    }
    if report_type == TOUCHPAD_TELEMETRY_STATUS_EVENT_COMMAND {
        return TouchpadReportKind::TelemetryStatus;
    }
    if value == TOUCHPAD_CORNER_EVENT_VALUE {
        if report_type == TOUCHPAD_TOP_LEFT_CORNER_EVENT_COMMAND {
            return TouchpadReportKind::TopLeftCorner;
        }
        if report_type == TOUCHPAD_TOP_RIGHT_CORNER_EVENT_COMMAND {
            return TouchpadReportKind::TopRightCorner;
        }
    }
    if report_type == TOUCHPAD_CONTROL_CENTER_EVENT_COMMAND
        && value == TOUCHPAD_CONTROL_CENTER_EVENT_VALUE
    {
        return TouchpadReportKind::ControlCenter;
    }
    if report_type == TOUCHPAD_GESTURE_EVENT_COMMAND {
        if value == 0x01 {
            return TouchpadReportKind::BrightnessUp;
        }
        if value == 0x02 {
            return TouchpadReportKind::BrightnessDown;
        }
    }
    if report_type == TOUCHPAD_VOLUME_EVENT_COMMAND {
        if value == 0x01 {
            return TouchpadReportKind::VolumeUp;
        }
        if value == 0x02 {
            return TouchpadReportKind::VolumeDown;
        }
    }
    TouchpadReportKind::Unknown
}

/// Pure check-and-update for one report type.
pub fn is_repeat_report(
    last_by_type: &mut HashMap<u8, (u8, i64)>,
    report_type: u8,
    value: u8,
    now: i64,
    window_ms: i64,
) -> bool {
    if let Some(&(last_value, last_time)) = last_by_type.get(&report_type) {
        if last_value == value && now - last_time < window_ms {
            return true;
        }
    }
    last_by_type.insert(report_type, (value, now));
    false
}

/// Extracts the hardware ID segment from a HID interface/instance path
/// (e.g. `\\?\HID#TOPS010&COL07#5&...#{guid}` -> `TOPS010&COL07`).
pub fn extract_device_id_prefix(device_path: &str) -> Option<String> {
    if device_path.trim().is_empty() {
        return None;
    }
    let normalized = device_path.trim().replace('\\', "#");
    let lower = normalized.to_ascii_lowercase();
    let marker = "hid#";
    let start = lower.find(marker)? + marker.len();
    let rest = &normalized[start..];
    let end = rest.find('#').unwrap_or(rest.len());
    let segment = &rest[..end];
    if segment.is_empty() {
        None
    } else {
        Some(segment.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TouchpadEvent {
    Capabilities {
        report: Vec<u8>,
        supported_ids: Vec<i32>,
    },
    Telemetry(Vec<u8>),
    Corner(TouchpadWindowCorner),
    ControlCenter,
    BrightnessUp,
    BrightnessDown,
    VolumeUp,
    VolumeDown,
    Unknown(Vec<u8>),
    ForeignReport {
        report_id: u8,
        usage_page: u16,
        usage: u16,
        report: Vec<u8>,
    },
}

/// Callback bundle for the touchpad monitor. Callbacks run on reader threads,
/// so they must not touch UI controls directly.
#[derive(Clone)]
pub struct TouchpadCallbacks {
    pub on_event: Arc<dyn Fn(TouchpadEvent) + Send + Sync>,
    pub on_error: Arc<dyn Fn(&str) + Send + Sync>,
}

impl TouchpadCallbacks {
    pub fn new(
        on_event: impl Fn(TouchpadEvent) + Send + Sync + 'static,
        on_error: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            on_event: Arc::new(on_event),
            on_error: Arc::new(on_error),
        }
    }
}

const REPEAT_SUPPRESS_MS: i64 = 150;
const CORNER_SUPPRESS_MS: i64 = 400;
const UNKNOWN_REPORT_LOG_INTERVAL_MS: i64 = 1_000;
const CAPABILITY_QUERY_ATTEMPTS: usize = 3;
const CAPABILITY_QUERY_RETRY_DELAY: Duration = Duration::from_secs(3);

fn monotonic_ms() -> i64 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

struct StopSignal {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for StopSignal {}
#[cfg(windows)]
unsafe impl Sync for StopSignal {}

impl StopSignal {
    #[cfg(windows)]
    fn new() -> Result<Self, InputError> {
        let handle = unsafe {
            windows::Win32::System::Threading::CreateEventW(
                None,
                true,
                false,
                windows::core::PCWSTR::null(),
            )
        }
        .map_err(|error| error_as_win32(&error, "CreateEventW failed"))?;
        Ok(Self { handle })
    }

    #[cfg(not(windows))]
    fn new() -> Result<Self, InputError> {
        Err(InputError::Message(
            "Touchpad monitor is only available on Windows".to_string(),
        ))
    }

    #[cfg(windows)]
    fn set(&self) {
        unsafe {
            let _ = windows::Win32::System::Threading::SetEvent(self.handle);
        }
    }

    #[cfg(not(windows))]
    fn set(&self) {}

    #[cfg(windows)]
    fn raw(&self) -> windows::Win32::Foundation::HANDLE {
        self.handle
    }
}

#[cfg(windows)]
impl Drop for StopSignal {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

struct MonitorRuntime {
    stop: AtomicBool,
    stop_event: StopSignal,
    last_by_type: Mutex<HashMap<u8, (u8, i64)>>,
    last_unknown: Mutex<Option<Instant>>,
    telemetry_emitted: AtomicBool,
    foreign_last: Mutex<HashMap<u8, Instant>>,
    retry_started: AtomicBool,
}

impl MonitorRuntime {
    fn new() -> Result<Self, InputError> {
        Ok(Self {
            stop: AtomicBool::new(false),
            stop_event: StopSignal::new()?,
            last_by_type: Mutex::new(HashMap::new()),
            last_unknown: Mutex::new(None),
            telemetry_emitted: AtomicBool::new(false),
            foreign_last: Mutex::new(HashMap::new()),
            retry_started: AtomicBool::new(false),
        })
    }

    fn is_repeat(&self, report_type: u8, value: u8, window_ms: i64) -> bool {
        let Ok(mut last) = self.last_by_type.lock() else {
            return false;
        };
        is_repeat_report(&mut last, report_type, value, monotonic_ms(), window_ms)
    }

    fn should_emit_unknown(&self) -> bool {
        let Ok(mut last) = self.last_unknown.lock() else {
            return false;
        };
        let now = Instant::now();
        if let Some(previous) = *last {
            if now.duration_since(previous)
                < Duration::from_millis(UNKNOWN_REPORT_LOG_INTERVAL_MS as u64)
            {
                return false;
            }
        }
        *last = Some(now);
        true
    }

    fn should_emit_foreign(&self, report_id: u8) -> bool {
        let Ok(mut last) = self.foreign_last.lock() else {
            return false;
        };
        let now = Instant::now();
        if let Some(previous) = last.get(&report_id) {
            if now.duration_since(*previous) < Duration::from_millis(5_000) {
                return false;
            }
        }
        last.insert(report_id, now);
        true
    }
}

/// Reads touchpad input reports on dedicated overlapped-I/O threads, classifies
/// them and invokes callbacks. Threading design:
///
/// * One reader thread is spawned per candidate vendor collection. Each opens
///   its own `FILE_FLAG_OVERLAPPED` handle and loops `ReadFile` with a per-handle
///   completion event plus the monitor's stop event via `WaitForMultipleObjects`.
///   On stop the pending read is cancelled with `CancelIoEx` before the handle
///   closes.
/// * The control collection sends the `0E F0 00` capability query right after
///   queuing the first read (with two timed retries) so a reply cannot race
///   ahead of the reader.
/// * Callbacks run on the reader threads; hosts must marshal to their UI thread.
pub struct TouchpadMonitor {
    link: Arc<TouchpadVendorLink>,
    callbacks: TouchpadCallbacks,
    runtime: Option<Arc<MonitorRuntime>>,
    handles: Vec<std::thread::JoinHandle<()>>,
    known_prefixes: Mutex<HashSet<String>>,
}

impl TouchpadMonitor {
    pub fn new(link: Arc<TouchpadVendorLink>, callbacks: TouchpadCallbacks) -> Self {
        Self {
            link,
            callbacks,
            runtime: None,
            handles: Vec::new(),
            known_prefixes: Mutex::new(HashSet::new()),
        }
    }

    pub fn is_running(&self) -> bool {
        self.runtime.is_some()
    }

    /// Starts the reader for the detected touchpad vendor collection.
    pub fn start(&mut self) -> Result<bool, InputError> {
        if self.runtime.is_some() {
            return Ok(!self.handles.is_empty());
        }
        let candidates: Vec<HidDeviceInfo> = self.link.find_device().into_iter().collect();
        self.remember_device_ids(candidates.iter().map(|device| device.path.as_str()));
        if candidates.is_empty() {
            return Ok(false);
        }

        let runtime = Arc::new(MonitorRuntime::new()?);
        let generation = self.link.capability_generation();
        let mut handles = Vec::with_capacity(candidates.len());
        for device in candidates {
            let thread_runtime = Arc::clone(&runtime);
            let link = Arc::clone(&self.link);
            let callbacks = self.callbacks.clone();
            let thread_name = format!(
                "honor-touchpad-{:04X}-{:04X}",
                device.usage_page, device.usage
            );
            match std::thread::Builder::new()
                .name(thread_name)
                .spawn(move || reader_loop(device, link, callbacks, thread_runtime, generation))
            {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    runtime.stop.store(true, Ordering::SeqCst);
                    runtime.stop_event.set();
                    for handle in handles {
                        let _ = handle.join();
                    }
                    return Err(InputError::Message(format!(
                        "Could not start touchpad reader: {error}"
                    )));
                }
            }
        }
        self.runtime = Some(runtime);
        self.handles = handles;
        Ok(true)
    }

    /// Stops all readers and joins their threads.
    pub fn stop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.stop.store(true, Ordering::SeqCst);
            runtime.stop_event.set();
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }

    /// Recreates readers after a device change, invalidating old capability
    /// replies via a generation bump.
    pub fn restart(&mut self) -> Result<bool, InputError> {
        self.stop();
        self.link.advance_capability_generation();
        self.start()
    }

    fn remember_device_ids<'a>(&self, paths: impl Iterator<Item = &'a str>) {
        if let Ok(mut known) = self.known_prefixes.lock() {
            for path in paths {
                if let Some(prefix) = extract_device_id_prefix(path) {
                    known.insert(prefix.to_ascii_lowercase());
                }
            }
        }
    }

    /// True when a `WM_DEVICECHANGE` HID path belongs to a supported touchpad.
    /// Cold-plugged I2C touchpads have no VID/PID in the path; their learned
    /// hardware-ID prefix is matched instead.
    pub fn is_supported_device_path(&self, device_path: &str) -> bool {
        let Some(prefix) = extract_device_id_prefix(device_path) else {
            return false;
        };
        let lower_prefix = prefix.to_ascii_lowercase();
        {
            let Ok(known) = self.known_prefixes.lock() else {
                return false;
            };
            if known.contains(&lower_prefix) {
                return true;
            }
        }
        let Some(device) = self.link.find_device() else {
            return false;
        };
        let matches = extract_device_id_prefix(&device.path)
            .map(|learned| learned.eq_ignore_ascii_case(&prefix))
            .unwrap_or(false);
        if matches {
            self.remember_device_ids(std::iter::once(device.path.as_str()));
        }
        matches
    }
}

impl Drop for TouchpadMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
fn reader_loop(
    device: HidDeviceInfo,
    link: Arc<TouchpadVendorLink>,
    callbacks: TouchpadCallbacks,
    runtime: Arc<MonitorRuntime>,
    capability_generation: u64,
) {
    let handle = match device.open_for_reading() {
        Ok(handle) => handle,
        Err(error) => {
            (callbacks.on_error)(&format!(
                "Touchpad reader could not open [{:04X}:{:04X}] ({error})",
                device.usage_page, device.usage
            ));
            return;
        }
    };

    let is_control_collection =
        device.usage_page == TOUCHPAD_VENDOR_USAGE_PAGE && device.usage == TOUCHPAD_VENDOR_USAGE;
    let buffer_len = device.input_report_length.max(64) as usize;
    let mut buffer = vec![0u8; buffer_len];

    let read_event = unsafe {
        windows::Win32::System::Threading::CreateEventW(
            None,
            false,
            false,
            windows::core::PCWSTR::null(),
        )
    };
    let Ok(read_event) = read_event else {
        (callbacks.on_error)("Touchpad reader could not create its completion event");
        return;
    };
    let _read_event_guard = EventHandle(read_event);
    let mut queried_capabilities = false;

    while !runtime.stop.load(Ordering::SeqCst) {
        unsafe {
            let _ = windows::Win32::System::Threading::ResetEvent(read_event);
        }
        let mut overlapped = windows::Win32::System::IO::OVERLAPPED::default();
        overlapped.hEvent = read_event;
        let mut bytes_read = 0u32;
        let read_result = unsafe {
            windows::Win32::Storage::FileSystem::ReadFile(
                handle.raw_handle(),
                Some(&mut buffer),
                Some(&mut bytes_read),
                Some(&mut overlapped),
            )
        };

        if is_control_collection && !queried_capabilities {
            queried_capabilities = true;
            let link_for_query = Arc::clone(&link);
            let _ = std::thread::Builder::new()
                .name("honor-touchpad-cap-query".to_string())
                .spawn(move || link_for_query.try_query_capabilities());
            if !runtime.retry_started.swap(true, Ordering::SeqCst) {
                spawn_capability_retries(Arc::clone(&link), Arc::clone(&runtime));
            }
        }

        let count = match read_result {
            Ok(()) => bytes_read as usize,
            Err(error) => {
                const ERROR_IO_PENDING: u32 = 997;
                let code = win32_code_from_error(&error);
                if code != ERROR_IO_PENDING {
                    (callbacks.on_error)(&format!("Touchpad reader stopped: {error}"));
                    break;
                }
                let wait = unsafe {
                    windows::Win32::System::Threading::WaitForMultipleObjects(
                        &[read_event, runtime.stop_event.raw()],
                        false,
                        windows::Win32::System::Threading::INFINITE,
                    )
                };
                if wait.0 == windows::Win32::Foundation::WAIT_OBJECT_0.0 {
                    let mut transferred = 0u32;
                    match unsafe {
                        windows::Win32::System::IO::GetOverlappedResult(
                            handle.raw_handle(),
                            &overlapped,
                            &mut transferred,
                            false,
                        )
                    } {
                        Ok(()) => transferred as usize,
                        Err(_) => break,
                    }
                } else {
                    // Stop requested: cancel the pending read and drain it.
                    unsafe {
                        let _ = windows::Win32::System::IO::CancelIoEx(
                            handle.raw_handle(),
                            Some(&overlapped),
                        );
                        let mut transferred = 0u32;
                        let _ = windows::Win32::System::IO::GetOverlappedResult(
                            handle.raw_handle(),
                            &overlapped,
                            &mut transferred,
                            true,
                        );
                    }
                    break;
                }
            }
        };

        if runtime.stop.load(Ordering::SeqCst) {
            break;
        }
        if count == 0 {
            break;
        }
        if count >= 3 && buffer[0] == TOUCHPAD_REPORT_ID {
            process_touchpad_report(
                &buffer[..count],
                &link,
                &callbacks,
                &runtime,
                capability_generation,
            );
        } else {
            log_foreign_report(&buffer[..count], &device, &callbacks, &runtime);
        }
    }
}

#[cfg(windows)]
struct EventHandle(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
fn reader_loop(
    _device: HidDeviceInfo,
    _link: Arc<TouchpadVendorLink>,
    _callbacks: TouchpadCallbacks,
    runtime: Arc<MonitorRuntime>,
    _capability_generation: u64,
) {
    runtime.stop.store(true, Ordering::SeqCst);
}

fn spawn_capability_retries(link: Arc<TouchpadVendorLink>, runtime: Arc<MonitorRuntime>) {
    let _ = std::thread::Builder::new()
        .name("honor-touchpad-cap-retry".to_string())
        .spawn(move || {
            for _attempt in 2..=CAPABILITY_QUERY_ATTEMPTS {
                // Sleep in slices so stop interrupts the wait promptly.
                let mut slept = Duration::ZERO;
                while slept < CAPABILITY_QUERY_RETRY_DELAY {
                    if runtime.stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let slice = Duration::from_millis(100);
                    std::thread::sleep(slice);
                    slept += slice;
                }
                if runtime.stop.load(Ordering::SeqCst) {
                    return;
                }
                if link.get_supported_gesture_ids().is_some() {
                    return;
                }
                link.try_query_capabilities();
            }
        });
}

fn process_touchpad_report(
    report: &[u8],
    link: &Arc<TouchpadVendorLink>,
    callbacks: &TouchpadCallbacks,
    runtime: &Arc<MonitorRuntime>,
    capability_generation: u64,
) {
    if report.len() < 3 {
        return;
    }
    let report_type = report[1];
    let value = report[2];
    let kind = classify_touchpad_report(report_type, value);
    match kind {
        TouchpadReportKind::Capabilities => {
            if link.try_store_capabilities(report, capability_generation) {
                let supported_ids = link.get_supported_gesture_ids().unwrap_or_default();
                (callbacks.on_event)(TouchpadEvent::Capabilities {
                    report: report.to_vec(),
                    supported_ids,
                });
            }
        }
        TouchpadReportKind::TelemetryStatus => {
            if !runtime.telemetry_emitted.swap(true, Ordering::SeqCst) {
                (callbacks.on_event)(TouchpadEvent::Telemetry(report.to_vec()));
            }
        }
        TouchpadReportKind::TopLeftCorner | TouchpadReportKind::TopRightCorner => {
            if runtime.is_repeat(report_type, value, CORNER_SUPPRESS_MS) {
                return;
            }
            let corner = if kind == TouchpadReportKind::TopLeftCorner {
                TouchpadWindowCorner::TopLeft
            } else {
                TouchpadWindowCorner::TopRight
            };
            (callbacks.on_event)(TouchpadEvent::Corner(corner));
        }
        TouchpadReportKind::ControlCenter => {
            if runtime.is_repeat(report_type, value, REPEAT_SUPPRESS_MS) {
                return;
            }
            (callbacks.on_event)(TouchpadEvent::ControlCenter);
        }
        TouchpadReportKind::VolumeUp | TouchpadReportKind::VolumeDown => {
            if runtime.is_repeat(report_type, value, REPEAT_SUPPRESS_MS) {
                return;
            }
            (callbacks.on_event)(if kind == TouchpadReportKind::VolumeUp {
                TouchpadEvent::VolumeUp
            } else {
                TouchpadEvent::VolumeDown
            });
        }
        TouchpadReportKind::BrightnessUp | TouchpadReportKind::BrightnessDown => {
            // Brightness gating (TouchpadGesturesController.IsActive) and the
            // ACPI/WMI step are host responsibilities; emit the event.
            if runtime.is_repeat(report_type, value, REPEAT_SUPPRESS_MS) {
                return;
            }
            (callbacks.on_event)(if kind == TouchpadReportKind::BrightnessUp {
                TouchpadEvent::BrightnessUp
            } else {
                TouchpadEvent::BrightnessDown
            });
        }
        TouchpadReportKind::Unknown => {
            if runtime.should_emit_unknown() {
                (callbacks.on_event)(TouchpadEvent::Unknown(report.to_vec()));
            }
        }
    }
}

fn log_foreign_report(
    report: &[u8],
    device: &HidDeviceInfo,
    callbacks: &TouchpadCallbacks,
    runtime: &Arc<MonitorRuntime>,
) {
    let Some(&report_id) = report.first() else {
        return;
    };
    if !runtime.should_emit_foreign(report_id) {
        return;
    }
    (callbacks.on_event)(TouchpadEvent::ForeignReport {
        report_id,
        usage_page: device.usage_page,
        usage: device.usage,
        report: report.to_vec(),
    });
}

// ===========================================================================
// Touchscreen controller switch (SetupAPI + CfgMgr32)
// ===========================================================================

const TOUCHSCREEN_HARDWARE_ID: &str = "UP:000D_U:0004";
const MACHINE_REGISTRY_PATH: &str = r"SOFTWARE\HonorMagicBookHelper";
const TOUCHSCREEN_CONTROLLER_ID_VALUE: &str = "TouchscreenControllerId";
const CM_PROB_DISABLED_NUMBER: u32 = 22;
const DN_HAS_PROBLEM_FLAG: u32 = 0x0000_0400;

/// Maps `CM_Get_DevNode_Status` output to "disabled". A failed query returns
/// `None` (unknown) rather than claiming the device is enabled.
pub fn map_dev_node_disabled_state(config_ret: u32, status: u32, problem: u32) -> Option<bool> {
    if config_ret != 0 {
        None
    } else {
        Some(status & DN_HAS_PROBLEM_FLAG != 0 && problem == CM_PROB_DISABLED_NUMBER)
    }
}

pub fn contains_touchscreen_hardware_id(ids: &[String]) -> bool {
    let needle = TOUCHSCREEN_HARDWARE_ID.to_ascii_lowercase();
    ids.iter()
        .any(|id| id.to_ascii_lowercase().contains(&needle))
}

/// Touchscreen switch. The controller node (the parent of the HID collection,
/// typically `ACPI\FTSC1000\2`) is disabled with CM_DISABLE_PERSIST so the
/// choice survives a reboot; enabling it re-enumerates the child collections.
pub struct TouchscreenController;

impl TouchscreenController {
    pub fn is_supported() -> bool {
        Self::find_controller_id(false).is_some()
    }

    /// `Some(true)` when the touchscreen works, `Some(false)` when disabled,
    /// `None` when there is no device or its state cannot be read.
    pub fn is_enabled() -> Option<bool> {
        let controller_id = Self::find_controller_id(false)?;
        let device_instance = Self::locate(&controller_id)?;
        Self::is_disabled(device_instance).map(|disabled| !disabled)
    }

    /// Disables (`off = true`) or enables the touchscreen controller. Requires
    /// administrator rights; called only from the privileged instance.
    pub fn set_off(off: bool) -> Result<(), InputError> {
        let controller_id = Self::find_controller_id(true)
            .ok_or_else(|| InputError::Message("No touchscreen was found.".to_string()))?;
        let device_instance = Self::locate(&controller_id).ok_or_else(|| {
            InputError::Message("Could not open the touchscreen device.".to_string())
        })?;
        let result = cfg_result(device_instance, off)?;
        if result != 0 {
            return Err(InputError::Message(format!(
                "Could not switch the touchscreen (code {result})."
            )));
        }
        if !off {
            Self::reenumerate_sub_devices(device_instance);
        }
        Ok(())
    }

    /// Re-enables the recorded controller if disabled, then removes the HKLM
    /// record during uninstall cleanup. If re-enabling fails the record is
    /// kept so the device can still be recovered.
    pub fn cleanup_machine_state() -> bool {
        #[cfg(windows)]
        {
            if let Some(stored) = Self::read_stored_controller_id() {
                if let Some(device_instance) = Self::locate(&stored) {
                    match Self::is_disabled(device_instance) {
                        None => return false,
                        Some(true) => {
                            if cfg_result(device_instance, false).unwrap_or(1) != 0 {
                                return false;
                            }
                            Self::reenumerate_sub_devices(device_instance);
                        }
                        Some(false) => {}
                    }
                }
            }
            let _ = crate::win::delete_value(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                MACHINE_REGISTRY_PATH,
                TOUCHSCREEN_CONTROLLER_ID_VALUE,
            );
            crate::win::delete_key_if_empty(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                MACHINE_REGISTRY_PATH,
            )
            .is_ok()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Resolves the controller (parent of the collection) ID in the same order
    /// as the C# code: live present collection, stored HKLM record, phantom
    /// collection whose parent is still present and disabled.
    pub fn find_controller_id(persist_to_machine: bool) -> Option<String> {
        if let Some(collection) = Self::discover_collection_id() {
            let controller = Self::parent_id_of(&collection).unwrap_or(collection);
            if persist_to_machine {
                Self::write_stored_controller_id(&controller);
            }
            return Some(controller);
        }
        if let Some(stored) = Self::read_stored_controller_id() {
            if !stored.is_empty() && Self::locate(&stored).is_some() {
                return Some(stored);
            }
        }
        let disabled = Self::discover_disabled_controller_id()?;
        if persist_to_machine {
            Self::write_stored_controller_id(&disabled);
        }
        Some(disabled)
    }

    fn read_stored_controller_id() -> Option<String> {
        #[cfg(windows)]
        {
            crate::win::read_string_value(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                MACHINE_REGISTRY_PATH,
                TOUCHSCREEN_CONTROLLER_ID_VALUE,
            )
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn write_stored_controller_id(controller_id: &str) {
        #[cfg(windows)]
        {
            let _ = crate::win::write_string_value(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                MACHINE_REGISTRY_PATH,
                TOUCHSCREEN_CONTROLLER_ID_VALUE,
                controller_id,
            );
        }
        #[cfg(not(windows))]
        {
            let _ = controller_id;
        }
    }

    fn discover_collection_id() -> Option<String> {
        #[cfg(windows)]
        {
            let guid = windows::core::GUID::from_u128(0x745a_17a0_74d3_11d0_b6fe_00a0c90f57da);
            use windows::Win32::Devices::DeviceAndDriverInstallation::{
                SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
                DIGCF_PRESENT, SETUP_DI_GET_CLASS_DEVS_FLAGS, SP_DEVINFO_DATA,
            };
            let set = unsafe {
                SetupDiGetClassDevsW(
                    Some(&guid),
                    windows::core::PCWSTR::null(),
                    None,
                    SETUP_DI_GET_CLASS_DEVS_FLAGS(DIGCF_PRESENT.0),
                )
            }
            .ok()?;
            if set.is_invalid() {
                return None;
            }
            let mut result = None;
            let mut index = 0u32;
            loop {
                let mut info = SP_DEVINFO_DATA::default();
                info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
                if unsafe { SetupDiEnumDeviceInfo(set, index, &mut info) }.is_err() {
                    break;
                }
                index += 1;
                let ids = read_hardware_ids(set, &info);
                if !contains_touchscreen_hardware_id(&ids) {
                    continue;
                }
                result = read_instance_id(set, &info);
                break;
            }
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(set);
            }
            result
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn discover_disabled_controller_id() -> Option<String> {
        #[cfg(windows)]
        {
            let guid = windows::core::GUID::from_u128(0x745a_17a0_74d3_11d0_b6fe_00a0c90f57da);
            use windows::Win32::Devices::DeviceAndDriverInstallation::{
                SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
                SETUP_DI_GET_CLASS_DEVS_FLAGS, SP_DEVINFO_DATA,
            };
            let set = unsafe {
                SetupDiGetClassDevsW(
                    Some(&guid),
                    windows::core::PCWSTR::null(),
                    None,
                    SETUP_DI_GET_CLASS_DEVS_FLAGS(0),
                )
            }
            .ok()?;
            if set.is_invalid() {
                return None;
            }
            let mut result = None;
            let mut index = 0u32;
            loop {
                let mut info = SP_DEVINFO_DATA::default();
                info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
                if unsafe { SetupDiEnumDeviceInfo(set, index, &mut info) }.is_err() {
                    break;
                }
                index += 1;
                let ids = read_hardware_ids(set, &info);
                if !contains_touchscreen_hardware_id(&ids) {
                    continue;
                }
                let Some(parent_id) = Self::parent_id_of_instance(info.DevInst) else {
                    continue;
                };
                if let Some(parent_instance) = Self::locate(&parent_id) {
                    if Self::is_disabled(parent_instance) == Some(true) {
                        result = Some(parent_id);
                        break;
                    }
                }
            }
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(set);
            }
            result
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn locate(instance_id: &str) -> Option<u32> {
        #[cfg(windows)]
        {
            use windows::Win32::Devices::DeviceAndDriverInstallation::{
                CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL,
            };
            let wide = crate::win::wide(instance_id);
            let mut device_instance = 0u32;
            let result = unsafe {
                CM_Locate_DevNodeW(
                    &mut device_instance,
                    windows::core::PCWSTR(wide.as_ptr()),
                    CM_LOCATE_DEVNODE_NORMAL,
                )
            };
            if result.0 == 0 {
                Some(device_instance)
            } else {
                None
            }
        }
        #[cfg(not(windows))]
        {
            let _ = instance_id;
            None
        }
    }

    fn parent_id_of(instance_id: &str) -> Option<String> {
        let device_instance = Self::locate(instance_id)?;
        Self::parent_id_of_instance(device_instance)
    }

    fn parent_id_of_instance(device_instance: u32) -> Option<String> {
        #[cfg(windows)]
        {
            use windows::Win32::Devices::DeviceAndDriverInstallation::{
                CM_Get_Device_IDW, CM_Get_Parent,
            };
            let mut parent = 0u32;
            if unsafe { CM_Get_Parent(&mut parent, device_instance, 0) }.0 != 0 {
                return None;
            }
            let mut buffer = vec![0u16; 200];
            if unsafe { CM_Get_Device_IDW(parent, &mut buffer, 0) }.0 != 0 {
                return None;
            }
            let id = crate::win::from_wide(&buffer);
            if id.is_empty() {
                None
            } else {
                Some(id)
            }
        }
        #[cfg(not(windows))]
        {
            let _ = device_instance;
            None
        }
    }

    fn is_disabled(device_instance: u32) -> Option<bool> {
        #[cfg(windows)]
        {
            use windows::Win32::Devices::DeviceAndDriverInstallation::{
                CM_Get_DevNode_Status, CM_DEVNODE_STATUS_FLAGS, CM_PROB,
            };
            let mut status = CM_DEVNODE_STATUS_FLAGS(0);
            let mut problem = CM_PROB(0);
            let result =
                unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, device_instance, 0) };
            map_dev_node_disabled_state(result.0, status.0, problem.0)
        }
        #[cfg(not(windows))]
        {
            let _ = device_instance;
            None
        }
    }

    fn reenumerate_sub_devices(device_instance: u32) {
        #[cfg(windows)]
        {
            use windows::Win32::Devices::DeviceAndDriverInstallation::{
                CM_Reenumerate_DevNode, CM_REENUMERATE_FLAGS, CM_REENUMERATE_RETRY_INSTALLATION,
                CM_REENUMERATE_SYNCHRONOUS,
            };
            let flags = CM_REENUMERATE_FLAGS(
                CM_REENUMERATE_SYNCHRONOUS.0 | CM_REENUMERATE_RETRY_INSTALLATION.0,
            );
            // An error does not cancel the enable; the node is already working.
            let _ = unsafe { CM_Reenumerate_DevNode(device_instance, flags) };
        }
        #[cfg(not(windows))]
        {
            let _ = device_instance;
        }
    }
}

#[cfg(windows)]
fn cfg_result(device_instance: u32, off: bool) -> Result<u32, InputError> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Disable_DevNode, CM_Enable_DevNode, CM_DISABLE_PERSIST,
    };
    let result = unsafe {
        if off {
            CM_Disable_DevNode(device_instance, CM_DISABLE_PERSIST)
        } else {
            CM_Enable_DevNode(device_instance, 0)
        }
    };
    Ok(result.0)
}

#[cfg(not(windows))]
fn cfg_result(_device_instance: u32, _off: bool) -> Result<u32, InputError> {
    Err(InputError::Message(
        "Touchscreen switch is only available on Windows".to_string(),
    ))
}

#[cfg(windows)]
fn read_hardware_ids(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA,
) -> Vec<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiGetDeviceRegistryPropertyW, SPDRP_HARDWAREID,
    };
    let mut size = 0u32;
    let _ = unsafe {
        SetupDiGetDeviceRegistryPropertyW(set, info, SPDRP_HARDWAREID, None, None, Some(&mut size))
    };
    if size == 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u8; size as usize];
    let mut actual = size;
    let result = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            set,
            info,
            SPDRP_HARDWAREID,
            None,
            Some(&mut buffer),
            Some(&mut actual),
        )
    };
    if result.is_err() {
        return Vec::new();
    }
    let units: Vec<u16> = buffer
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let mut values = Vec::new();
    let mut start = 0usize;
    while start < units.len() {
        let Some(len) = units[start..].iter().position(|&unit| unit == 0) else {
            break;
        };
        if len == 0 {
            break;
        }
        values.push(String::from_utf16_lossy(&units[start..start + len]));
        start += len + 1;
    }
    values
}

#[cfg(windows)]
fn read_instance_id(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA,
) -> Option<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::SetupDiGetDeviceInstanceIdW;
    let mut required = 0u32;
    let _ = unsafe { SetupDiGetDeviceInstanceIdW(set, info, None, Some(&mut required)) };
    if required == 0 {
        return None;
    }
    let mut buffer = vec![0u16; required as usize];
    let result = unsafe { SetupDiGetDeviceInstanceIdW(set, info, Some(&mut buffer), None) };
    if result.is_err() {
        return None;
    }
    let id = crate::win::from_wide(&buffer);
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

// ===========================================================================
// Windows-key hook filter (pure) and low-level hook service
// ===========================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WinKeyHookDecision {
    pub suppress: bool,
    pub emit_mask_key_before_pass_through: bool,
    pub toggle_lock_mode: bool,
}

/// Pure key-sequence state machine for blocking the Windows key and
/// recognizing the Ctrl + Win toggle shortcut without interfering with
/// Ctrl + Win + Left/Right/D or leaving stuck modifier state.
#[derive(Debug, Clone, Default)]
pub struct WinKeyHookFilter {
    suppressed_lwin: bool,
    suppressed_rwin: bool,
    passed_down_lwin: bool,
    passed_down_rwin: bool,
    unsuppressed_lwin: bool,
    unsuppressed_rwin: bool,
    saw_other_key_during_win: bool,
    mask_start_menu_on_next_lwin_up: bool,
    mask_start_menu_on_next_rwin_up: bool,
    ctrl_win_pending: bool,
    ctrl_win_third_key: bool,
    ctrl_win_key: i32,
}

impl WinKeyHookFilter {
    pub const VK_LWIN: i32 = 0x5B;
    pub const VK_RWIN: i32 = 0x5C;
    pub const VK_LCONTROL: i32 = 0xA2;
    pub const VK_RCONTROL: i32 = 0xA3;
    pub const VK_LSHIFT: i32 = 0xA0;
    pub const VK_RSHIFT: i32 = 0xA1;
    pub const VK_LMENU: i32 = 0xA4;
    pub const VK_RMENU: i32 = 0xA5;
    pub const VK_MASK: u16 = 0xE8;
    pub const OWN_EXTRA_INFO: u64 = 0x484D_4257; // "HMBW"

    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_active_state(&self) -> bool {
        self.suppressed_lwin
            || self.suppressed_rwin
            || self.passed_down_lwin
            || self.passed_down_rwin
            || self.unsuppressed_lwin
            || self.unsuppressed_rwin
            || self.mask_start_menu_on_next_lwin_up
            || self.mask_start_menu_on_next_rwin_up
            || self.ctrl_win_pending
    }

    pub fn is_ctrl_win_pending(&self) -> bool {
        self.ctrl_win_pending
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn is_win_key(vk_code: i32) -> bool {
        vk_code == Self::VK_LWIN || vk_code == Self::VK_RWIN
    }

    pub fn is_ctrl_key(vk_code: i32) -> bool {
        vk_code == Self::VK_LCONTROL || vk_code == Self::VK_RCONTROL
    }

    #[allow(clippy::too_many_arguments)]
    pub fn process_key(
        &mut self,
        mode: WinKeyLockMode,
        toggle_shortcut_enabled: bool,
        vk_code: i32,
        is_key_down: bool,
        is_key_up: bool,
        is_injected: bool,
        extra_info: u64,
        is_any_ctrl_down: bool,
        is_other_ctrl_down: bool,
        is_shift_or_alt_down: bool,
        is_target_key_already_down: bool,
    ) -> WinKeyHookDecision {
        // Never intercept our own injected mask key events.
        if is_injected && extra_info == Self::OWN_EXTRA_INFO {
            return WinKeyHookDecision::default();
        }

        let is_lwin = vk_code == Self::VK_LWIN;
        let is_rwin = vk_code == Self::VK_RWIN;
        if !is_lwin && !is_rwin {
            return self.process_non_win_key(
                mode,
                vk_code,
                is_key_down,
                is_key_up,
                is_other_ctrl_down,
            );
        }

        let mut toggle = false;

        if is_key_down {
            let was_suppressed = if is_lwin {
                self.suppressed_lwin
            } else {
                self.suppressed_rwin
            };
            let was_passed_down = if is_lwin {
                self.passed_down_lwin
            } else {
                self.passed_down_rwin
            };
            let was_already_held = was_suppressed || was_passed_down || is_target_key_already_down;

            if toggle_shortcut_enabled
                && is_any_ctrl_down
                && !is_shift_or_alt_down
                && !was_already_held
            {
                self.ctrl_win_pending = true;
                self.ctrl_win_third_key = false;
                self.ctrl_win_key = vk_code;
            }

            // Keep swallowing auto-repeats if the initial KeyDown was swallowed,
            // so Down/Up stay paired even if the mode flipped back to Normal.
            if was_suppressed {
                return WinKeyHookDecision {
                    suppress: true,
                    ..Default::default()
                };
            }

            // A Down already reached the OS; BlockAll may swallow repeats without
            // flipping suppressed or clearing unsuppressed so KeyUp still releases Win.
            if was_passed_down {
                return if mode == WinKeyLockMode::BlockAll {
                    WinKeyHookDecision {
                        suppress: true,
                        ..Default::default()
                    }
                } else {
                    WinKeyHookDecision::default()
                };
            }

            if mode == WinKeyLockMode::BlockAll {
                if is_lwin {
                    self.suppressed_lwin = true;
                    self.unsuppressed_lwin = false;
                } else {
                    self.suppressed_rwin = true;
                    self.unsuppressed_rwin = false;
                }
                return WinKeyHookDecision {
                    suppress: true,
                    ..Default::default()
                };
            }

            if is_lwin {
                self.passed_down_lwin = true;
                self.unsuppressed_lwin = true;
            } else {
                self.passed_down_rwin = true;
                self.unsuppressed_rwin = true;
            }
            if !was_already_held {
                self.saw_other_key_during_win = false;
            }
            return WinKeyHookDecision::default();
        }

        if is_key_up {
            if self.ctrl_win_pending && vk_code == self.ctrl_win_key {
                toggle = !self.ctrl_win_third_key;
                self.clear_ctrl_win_pending();
            }

            // If KeyDown was swallowed by BlockAll, KeyUp must also be swallowed
            // even if the mode just flipped back to Normal.
            let was_suppressed = if is_lwin {
                self.suppressed_lwin
            } else {
                self.suppressed_rwin
            };
            if was_suppressed {
                if is_lwin {
                    self.suppressed_lwin = false;
                    self.passed_down_lwin = false;
                    self.mask_start_menu_on_next_lwin_up = false;
                } else {
                    self.suppressed_rwin = false;
                    self.passed_down_rwin = false;
                    self.mask_start_menu_on_next_rwin_up = false;
                }
                return WinKeyHookDecision {
                    suppress: true,
                    emit_mask_key_before_pass_through: false,
                    toggle_lock_mode: toggle,
                };
            }

            let was_unsuppressed = if is_lwin {
                self.unsuppressed_lwin
            } else {
                self.unsuppressed_rwin
            };
            let force_mask = if is_lwin {
                self.mask_start_menu_on_next_lwin_up
            } else {
                self.mask_start_menu_on_next_rwin_up
            };
            if is_lwin {
                self.passed_down_lwin = false;
                self.unsuppressed_lwin = false;
                self.mask_start_menu_on_next_lwin_up = false;
            } else {
                self.passed_down_rwin = false;
                self.unsuppressed_rwin = false;
                self.mask_start_menu_on_next_rwin_up = false;
            }

            let standalone_needs_mask = mode == WinKeyLockMode::BlockStandalone
                && was_unsuppressed
                && !self.saw_other_key_during_win
                && !is_any_ctrl_down;
            let emit_mask = force_mask || standalone_needs_mask;
            if !self.unsuppressed_lwin && !self.unsuppressed_rwin {
                self.saw_other_key_during_win = false;
            }
            return WinKeyHookDecision {
                suppress: false,
                emit_mask_key_before_pass_through: emit_mask,
                toggle_lock_mode: toggle,
            };
        }

        WinKeyHookDecision::default()
    }

    fn process_non_win_key(
        &mut self,
        _mode: WinKeyLockMode,
        vk_code: i32,
        is_key_down: bool,
        is_key_up: bool,
        is_other_ctrl_down: bool,
    ) -> WinKeyHookDecision {
        if self.unsuppressed_lwin || self.unsuppressed_rwin {
            self.saw_other_key_during_win = true;
        }
        if !self.ctrl_win_pending {
            return WinKeyHookDecision::default();
        }
        if Self::is_ctrl_key(vk_code) {
            if is_key_up && !is_other_ctrl_down {
                let toggle = !self.ctrl_win_third_key;
                // Ctrl was lifted slightly before Win; if Win KeyDown was passed
                // through, mask the imminent Win KeyUp so releasing Win alone does
                // not pop open the Start menu.
                if toggle {
                    if self.ctrl_win_key == Self::VK_LWIN && self.unsuppressed_lwin {
                        self.mask_start_menu_on_next_lwin_up = true;
                    } else if self.ctrl_win_key == Self::VK_RWIN && self.unsuppressed_rwin {
                        self.mask_start_menu_on_next_rwin_up = true;
                    }
                }
                self.clear_ctrl_win_pending();
                return WinKeyHookDecision {
                    suppress: false,
                    emit_mask_key_before_pass_through: false,
                    toggle_lock_mode: toggle,
                };
            }
            return WinKeyHookDecision::default();
        }

        // Any third key pressed (e.g. Left/Right/D) disarms the toggle.
        if is_key_down {
            self.ctrl_win_third_key = true;
        }
        WinKeyHookDecision::default()
    }

    fn clear_ctrl_win_pending(&mut self) {
        self.ctrl_win_pending = false;
        self.ctrl_win_third_key = false;
        self.ctrl_win_key = 0;
    }
}

/// Host callbacks for [`WinKeyLockService`]. The low-level hook callback must
/// not perform registry writes or UI work; `post_to_ui` must dispatch the task
/// asynchronously and never execute it inline on the hook thread.
pub trait WinKeyLockHandler: Send + Sync {
    fn post_to_ui(&self, task: Box<dyn FnOnce() + Send>);
    fn notify(&self, mode: WinKeyLockMode);
    fn state_changed(&self);
    fn report_error(&self, _message: &str) {}
}

/// Default handler: runs posted tasks on a fresh thread and ignores UI
/// notifications. Safe for headless / test hosts.
pub struct DefaultWinKeyLockHandler;

impl WinKeyLockHandler for DefaultWinKeyLockHandler {
    fn post_to_ui(&self, task: Box<dyn FnOnce() + Send>) {
        let _ = std::thread::Builder::new()
            .name("honor-winkey-task".to_string())
            .spawn(task);
    }

    fn notify(&self, _mode: WinKeyLockMode) {}
    fn state_changed(&self) {}
}

pub fn win_key_mode_name(mode: WinKeyLockMode) -> &'static str {
    match mode {
        WinKeyLockMode::BlockStandalone => "Single press only",
        WinKeyLockMode::BlockAll => "Completely off",
        WinKeyLockMode::Normal => "Enabled",
    }
}

pub fn win_key_notification_text(mode: WinKeyLockMode) -> &'static str {
    match mode {
        WinKeyLockMode::BlockStandalone => "Single Windows press disabled",
        WinKeyLockMode::BlockAll => "Windows key disabled",
        WinKeyLockMode::Normal => "Windows key enabled",
    }
}

struct HookState {
    filter: WinKeyHookFilter,
    mode: WinKeyLockMode,
    toggle_shortcut_enabled: bool,
    last_disabled_mode: WinKeyLockMode,
    disposed: bool,
}

struct SyncRequest {
    reply: std::sync::mpsc::Sender<Result<(), InputError>>,
}

struct HookShared {
    state: Mutex<HookState>,
    handler: Arc<dyn WinKeyLockHandler>,
    hook_handle: AtomicIsize,
    desktop_hook_handle: AtomicIsize,
    thread_id: AtomicU32,
    sync_queue: Mutex<std::collections::VecDeque<SyncRequest>>,
}

static ACTIVE_HOOK_SHARED: Mutex<Option<Arc<HookShared>>> = Mutex::new(None);

fn active_hook_shared() -> Option<Arc<HookShared>> {
    ACTIVE_HOOK_SHARED.lock().ok().and_then(|guard| guard.clone())
}

/// Manages the low-level keyboard hook on a dedicated message-loop thread.
pub struct WinKeyLockService {
    shared: Arc<HookShared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WinKeyLockService {
    pub fn new(
        mode: WinKeyLockMode,
        toggle_shortcut_enabled: bool,
        last_disabled_mode: WinKeyLockMode,
        handler: Arc<dyn WinKeyLockHandler>,
    ) -> Self {
        Self {
            shared: Arc::new(HookShared {
                state: Mutex::new(HookState {
                    filter: WinKeyHookFilter::new(),
                    mode,
                    toggle_shortcut_enabled,
                    last_disabled_mode,
                    disposed: false,
                }),
                handler,
                hook_handle: AtomicIsize::new(0),
                desktop_hook_handle: AtomicIsize::new(0),
                thread_id: AtomicU32::new(0),
                sync_queue: Mutex::new(std::collections::VecDeque::new()),
            }),
            thread: None,
        }
    }

    pub fn mode(&self) -> WinKeyLockMode {
        self.shared
            .state
            .lock()
            .map(|state| state.mode)
            .unwrap_or(WinKeyLockMode::Normal)
    }

    pub fn toggle_shortcut_enabled(&self) -> bool {
        self.shared
            .state
            .lock()
            .map(|state| state.toggle_shortcut_enabled)
            .unwrap_or(false)
    }

    pub fn last_disabled_mode(&self) -> WinKeyLockMode {
        self.shared
            .state
            .lock()
            .map(|state| state.last_disabled_mode)
            .unwrap_or(WinKeyLockMode::BlockAll)
    }

    /// Spawns the hook thread and installs (or removes, when not needed) the
    /// initial hook. Rolls back to Normal/no-shortcut on installation failure.
    pub fn start(&mut self) -> Result<(), InputError> {
        if self.thread.is_some() {
            return Ok(());
        }
        {
            let Ok(mut state) = self.shared.state.lock() else {
                return Err(InputError::Message("hook state lock poisoned".to_string()));
            };
            state.disposed = false;
        }
        if let Ok(mut active) = ACTIVE_HOOK_SHARED.lock() {
            *active = Some(Arc::clone(&self.shared));
        }
        let (started_tx, started_rx) = std::sync::mpsc::channel::<Result<(), InputError>>();
        let shared = Arc::clone(&self.shared);
        let thread = std::thread::Builder::new()
            .name("honor-winkey-hook".to_string())
            .spawn(move || hook_thread_main(shared, started_tx))
            .map_err(|error| InputError::Message(format!("Could not start hook thread: {error}")))?;
        self.thread = Some(thread);
        let initial = started_rx
            .recv()
            .unwrap_or_else(|_| Err(InputError::Message("hook thread exited".to_string())));
        if let Err(error) = initial {
            // Mirror the C# rollback: without a hook neither blocking nor the
            // toggle shortcut can be claimed.
            if let Ok(mut state) = self.shared.state.lock() {
                state.mode = WinKeyLockMode::Normal;
                state.toggle_shortcut_enabled = false;
            }
            self.stop();
            return Err(error);
        }
        Ok(())
    }

    fn ensure_started(&mut self) -> Result<(), InputError> {
        if self.thread.is_some() {
            Ok(())
        } else {
            self.start()
        }
    }

    pub fn set_mode(
        &mut self,
        mode: WinKeyLockMode,
        show_notification: bool,
    ) -> Result<(), InputError> {
        self.ensure_started()?;
        set_mode_shared(&self.shared, mode, show_notification)
    }

    pub fn set_toggle_shortcut_enabled(&mut self, enabled: bool) -> Result<(), InputError> {
        self.ensure_started()?;
        let previous = {
            let mut state = self
                .shared
                .state
                .lock()
                .map_err(|_| InputError::Message("hook state lock poisoned".to_string()))?;
            if state.disposed {
                return Err(InputError::Message("service is disposed".to_string()));
            }
            let previous = state.toggle_shortcut_enabled;
            state.toggle_shortcut_enabled = enabled;
            previous
        };
        match post_sync(&self.shared) {
            Ok(()) => {
                self.shared.handler.state_changed();
                Ok(())
            }
            Err(error) => {
                if let Ok(mut state) = self.shared.state.lock() {
                    state.toggle_shortcut_enabled = previous;
                }
                let _ = post_sync(&self.shared);
                self.shared.handler.state_changed();
                Err(error)
            }
        }
    }

    /// Toggles between Normal and the last chosen disabled mode.
    pub fn toggle(&mut self) -> Result<(), InputError> {
        self.ensure_started()?;
        toggle_shared(&self.shared)
    }

    /// Stops the hook thread, uninstalling the hook and resetting filter state.
    pub fn stop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.disposed = true;
        }
        if let Ok(mut active) = ACTIVE_HOOK_SHARED.lock() {
            if let Some(existing) = active.as_ref() {
                if Arc::ptr_eq(existing, &self.shared) {
                    *active = None;
                }
            }
        }
        let thread_id = self.shared.thread_id.load(Ordering::SeqCst);
        if thread_id != 0 && self.thread.is_some() {
            #[cfg(windows)]
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                    thread_id,
                    windows::Win32::UI::WindowsAndMessaging::WM_QUIT,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for WinKeyLockService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn set_mode_shared(
    shared: &Arc<HookShared>,
    mode: WinKeyLockMode,
    show_notification: bool,
) -> Result<(), InputError> {
    let previous = {
        let mut state = shared
            .state
            .lock()
            .map_err(|_| InputError::Message("hook state lock poisoned".to_string()))?;
        if state.disposed {
            return Err(InputError::Message("service is disposed".to_string()));
        }
        let previous = state.mode;
        state.mode = mode;
        previous
    };
    match post_sync(shared) {
        Ok(()) => {
            if let Ok(mut state) = shared.state.lock() {
                if mode != WinKeyLockMode::Normal {
                    state.last_disabled_mode = mode;
                }
            }
            if show_notification {
                shared.handler.notify(mode);
            }
            shared.handler.state_changed();
            Ok(())
        }
        Err(error) => {
            if let Ok(mut state) = shared.state.lock() {
                state.mode = previous;
            }
            let _ = post_sync(shared);
            shared.handler.state_changed();
            Err(error)
        }
    }
}

fn toggle_shared(shared: &Arc<HookShared>) -> Result<(), InputError> {
    let (mode, last_disabled) = {
        let state = shared
            .state
            .lock()
            .map_err(|_| InputError::Message("hook state lock poisoned".to_string()))?;
        (state.mode, state.last_disabled_mode)
    };
    let target = if mode == WinKeyLockMode::Normal {
        last_disabled
    } else {
        WinKeyLockMode::Normal
    };
    set_mode_shared(shared, target, true)
}

fn post_sync(shared: &Arc<HookShared>) -> Result<(), InputError> {
    #[cfg(windows)]
    let tid = shared.thread_id.load(Ordering::SeqCst);
    #[cfg(windows)]
    if tid == 0 {
        return Err(InputError::Message("hook thread is not running".to_string()));
    }
    #[cfg(windows)]
    if unsafe { windows::Win32::System::Threading::GetCurrentThreadId() } == tid {
        return install_or_uninstall_hook(shared);
    }

    let (reply, receiver) = std::sync::mpsc::channel();
    {
        let Ok(mut queue) = shared.sync_queue.lock() else {
            return Err(InputError::Message("hook sync queue poisoned".to_string()));
        };
        queue.push_back(SyncRequest { reply });
    }
    #[cfg(windows)]
    {
        const WM_APP_SYNC: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
        if let Err(error) = unsafe {
            windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                tid,
                WM_APP_SYNC,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            )
        } {
            return Err(error_as_win32(&error, "PostThreadMessageW(hook sync) failed"));
        }
        receiver
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| InputError::Message("hook sync timed out".to_string()))?
    }
    #[cfg(not(windows))]
    {
        let _ = receiver;
        Err(InputError::Message(
            "Windows-only hook service".to_string(),
        ))
    }
}

#[cfg(windows)]
fn hook_thread_main(
    shared: Arc<HookShared>,
    started: std::sync::mpsc::Sender<Result<(), InputError>>,
) {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, PeekMessageW, TranslateMessage, MSG, PM_NOREMOVE,
    };
    let thread_id = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    shared.thread_id.store(thread_id, Ordering::SeqCst);
    // Force creation of this thread's message queue before hooks are installed.
    let mut message = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
    }
    let initial = install_or_uninstall_hook(&shared);
    let _ = started.send(initial);
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }
        if message.message == windows::Win32::UI::WindowsAndMessaging::WM_APP + 1 {
            loop {
                let request = shared
                    .sync_queue
                    .lock()
                    .ok()
                    .and_then(|mut queue| queue.pop_front());
                match request {
                    Some(request) => {
                        let result = install_or_uninstall_hook(&shared);
                        let _ = request.reply.send(result);
                    }
                    None => break,
                }
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            let _ = DispatchMessageW(&message);
        }
    }
    uninstall_hooks(&shared);
    if let Ok(mut state) = shared.state.lock() {
        state.filter.reset();
    }
    shared.thread_id.store(0, Ordering::SeqCst);
}

#[cfg(not(windows))]
fn hook_thread_main(
    shared: Arc<HookShared>,
    started: std::sync::mpsc::Sender<Result<(), InputError>>,
) {
    shared.thread_id.store(1, Ordering::SeqCst);
    let _ = started.send(Err(InputError::Message(
        "Windows-key hook is only available on Windows".to_string(),
    )));
}

#[cfg(windows)]
fn uninstall_hooks(shared: &HookShared) {
    use windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx;
    let hook_value = shared.hook_handle.swap(0, Ordering::SeqCst);
    if hook_value != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(windows::Win32::UI::WindowsAndMessaging::HHOOK(
                hook_value as *mut std::ffi::c_void,
            ));
        }
    }
    let desktop_value = shared.desktop_hook_handle.swap(0, Ordering::SeqCst);
    if desktop_value != 0 {
        unsafe {
            let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(
                windows::Win32::UI::Accessibility::HWINEVENTHOOK(
                    desktop_value as *mut std::ffi::c_void,
                ),
            );
        }
    }
    if let Ok(mut state) = shared.state.lock() {
        state.filter.reset();
    }
}

#[cfg(windows)]
fn install_or_uninstall_hook(shared: &HookShared) -> Result<(), InputError> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Accessibility::SetWinEventHook;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowsHookExW, EVENT_SYSTEM_DESKTOPSWITCH, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT,
    };
    let (should_be_hooked, disposed) = {
        let state = shared
            .state
            .lock()
            .map_err(|_| InputError::Message("hook state lock poisoned".to_string()))?;
        (
            state.mode != WinKeyLockMode::Normal || state.toggle_shortcut_enabled,
            state.disposed,
        )
    };
    if disposed || !should_be_hooked {
        uninstall_hooks(shared);
        return Ok(());
    }

    if shared.hook_handle.load(Ordering::SeqCst) == 0 {
        let module = unsafe { GetModuleHandleW(windows::core::PCWSTR::null()) }
            .ok()
            .map(|module| windows::Win32::Foundation::HINSTANCE(module.0));
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), module, 0) }
            .map_err(|error| error_as_win32(&error, "SetWindowsHookExW(WH_KEYBOARD_LL) failed"))?;
        shared.hook_handle.store(hook.0 as isize, Ordering::SeqCst);
    }

    if shared.desktop_hook_handle.load(Ordering::SeqCst) == 0 {
        let desktop = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_DESKTOPSWITCH,
                EVENT_SYSTEM_DESKTOPSWITCH,
                None,
                Some(desktop_switch_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if !desktop.0.is_null() {
            shared
                .desktop_hook_handle
                .store(desktop.0 as isize, Ordering::SeqCst);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_async_key_down(vk_code: i32) -> bool {
    let state = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk_code) };
    (state as u16 & 0x8000) != 0
}

#[cfg(windows)]
fn send_mask_key(shared: &HookShared) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
        VIRTUAL_KEY,
    };
    let extra = WinKeyHookFilter::OWN_EXTRA_INFO as usize;
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(WinKeyHookFilter::VK_MASK),
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: extra,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(WinKeyHookFilter::VK_MASK),
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(KEYEVENTF_KEYUP.0),
                    time: 0,
                    dwExtraInfo: extra,
                },
            },
        },
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        let error = crate::win::last_error_code();
        let message = format!(
            "WinKey mask SendInput sent {sent}/{} event(s) (Win32 error {error})",
            inputs.len()
        );
        let handler = Arc::clone(&shared.handler);
        shared
            .handler
            .post_to_ui(Box::new(move || handler.report_error(&message)));
    }
}

#[cfg(windows)]
unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
        WM_SYSKEYUP,
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        let next = || unsafe { CallNextHookEx(None, code, wparam, lparam) };
        if code < 0 {
            return next();
        }
        let Some(shared) = active_hook_shared() else {
            return next();
        };
        let message = wparam.0 as u32;
        let is_key_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let is_key_up = message == WM_KEYUP || message == WM_SYSKEYUP;
        if !is_key_down && !is_key_up {
            return next();
        }
        let info = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let is_injected = info.flags.0 & LLKHF_INJECTED.0 != 0;
        let extra_info = info.dwExtraInfo as u64;
        if is_injected && extra_info == WinKeyHookFilter::OWN_EXTRA_INFO {
            return next();
        }
        let vk = info.vkCode as i32;
        let is_win_key = WinKeyHookFilter::is_win_key(vk);

        let decision = {
            let Ok(mut state) = shared.state.lock() else {
                return next();
            };
            if state.disposed {
                return next();
            }
            if !is_win_key && !state.filter.has_active_state() {
                return next();
            }
            let mut is_any_ctrl_down = false;
            let mut is_other_ctrl_down = false;
            let mut is_shift_or_alt_down = false;
            let mut is_target_already_down = false;
            if is_win_key {
                let is_lcontrol_down = is_async_key_down(WinKeyHookFilter::VK_LCONTROL);
                let is_rcontrol_down = is_async_key_down(WinKeyHookFilter::VK_RCONTROL);
                is_any_ctrl_down = is_lcontrol_down || is_rcontrol_down;
                is_other_ctrl_down = is_any_ctrl_down;
                is_shift_or_alt_down = is_async_key_down(WinKeyHookFilter::VK_LSHIFT)
                    || is_async_key_down(WinKeyHookFilter::VK_RSHIFT)
                    || is_async_key_down(WinKeyHookFilter::VK_LMENU)
                    || is_async_key_down(WinKeyHookFilter::VK_RMENU);
                is_target_already_down = is_key_down && is_async_key_down(vk);
            } else if state.filter.is_ctrl_win_pending() && WinKeyHookFilter::is_ctrl_key(vk) {
                let other_ctrl = if vk == WinKeyHookFilter::VK_LCONTROL {
                    WinKeyHookFilter::VK_RCONTROL
                } else {
                    WinKeyHookFilter::VK_LCONTROL
                };
                is_other_ctrl_down = is_async_key_down(other_ctrl);
            }
            let mode = state.mode;
            let toggle_shortcut_enabled = state.toggle_shortcut_enabled;
            state.filter.process_key(
                mode,
                toggle_shortcut_enabled,
                vk,
                is_key_down,
                is_key_up,
                is_injected,
                extra_info,
                is_any_ctrl_down,
                is_other_ctrl_down,
                is_shift_or_alt_down,
                is_target_already_down,
            )
        };

        if decision.toggle_lock_mode {
            // Apply outside the low-level hook callback so registry writes and OSD
            // display never risk tripping LowLevelHooksTimeout.
            let task_shared = Arc::clone(&shared);
            let task_handler = Arc::clone(&shared.handler);
            task_handler.post_to_ui(Box::new(move || {
                let disposed = task_shared
                    .state
                    .lock()
                    .map(|state| state.disposed)
                    .unwrap_or(true);
                if !disposed {
                    let _ = toggle_shared(&task_shared);
                }
            }));
        }
        if decision.suppress {
            return LRESULT(1);
        }
        if decision.emit_mask_key_before_pass_through {
            send_mask_key(&shared);
        }
        next()
    }));
    result.unwrap_or_else(|_| unsafe { CallNextHookEx(None, code, wparam, lparam) })
}

#[cfg(windows)]
unsafe extern "system" fn desktop_switch_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    _window: windows::Win32::Foundation::HWND,
    _object_id: i32,
    _child_id: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(shared) = active_hook_shared() {
            if let Ok(mut state) = shared.state.lock() {
                if !state.disposed {
                    state.filter.reset();
                }
            }
        }
    }));
}

// ===========================================================================
// System keys and hotkey binding constants
// ===========================================================================

pub mod system_keys {
    /// Standard media/system keys that only need a synthetic key press.
    pub const KEY_EVENT_EXTENDED: u32 = 0x0001;
    pub const KEY_EVENT_KEY_UP: u32 = 0x0002;

    pub fn press_key(vk: u8) {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::UI::Input::KeyboardAndMouse::{
                keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
            };
            keybd_event(vk, 0, KEYBD_EVENT_FLAGS(KEYEVENTF_EXTENDEDKEY.0), 0);
            keybd_event(
                vk,
                0,
                KEYBD_EVENT_FLAGS(KEYEVENTF_EXTENDEDKEY.0 | KEYEVENTF_KEYUP.0),
                0,
            );
        }
        #[cfg(not(windows))]
        {
            let _ = vk;
        }
    }

    pub fn lock_screen() {
        #[cfg(windows)]
        unsafe {
            let _ = windows::Win32::System::Shutdown::LockWorkStation();
        }
    }

    /// Turns the panel off without sleeping; any input turns it back on.
    pub fn turn_off_screen() {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{
                SendMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND,
            };
            let _ = SendMessageW(
                HWND_BROADCAST,
                WM_SYSCOMMAND,
                Some(WPARAM(SC_MONITORPOWER as usize)),
                Some(LPARAM(2)),
            );
        }
    }

    pub fn open_calculator() {
        let _ = std::process::Command::new("calc.exe").spawn();
    }
}

pub const HOTKEY_KEYS: [HotkeyKey; 6] = [
    HotkeyKey::F7,
    HotkeyKey::F8,
    HotkeyKey::F10,
    HotkeyKey::F12,
    HotkeyKey::FnR,
    HotkeyKey::Yoyo,
];

pub const HOTKEY_ACTION_GROUPS: &[&[HotkeyAction]] = &[
    &[
        HotkeyAction::MicMute,
        HotkeyAction::Camera,
        HotkeyAction::Screenshot,
        HotkeyAction::ControlPanel,
        HotkeyAction::RefreshRate,
        HotkeyAction::PerformanceMode,
        HotkeyAction::EyeCare,
    ],
    &[
        HotkeyAction::BrightnessUp,
        HotkeyAction::BrightnessDown,
        HotkeyAction::BacklightCycle,
        HotkeyAction::Touchscreen,
    ],
    &[
        HotkeyAction::VolumeUp,
        HotkeyAction::VolumeDown,
        HotkeyAction::VolumeMute,
        HotkeyAction::PlayPause,
        HotkeyAction::NextTrack,
        HotkeyAction::PreviousTrack,
    ],
    &[
        HotkeyAction::LockScreen,
        HotkeyAction::ScreenOff,
        HotkeyAction::Calculator,
        HotkeyAction::SystemTheme,
        HotkeyAction::KeepAwake,
        HotkeyAction::WinKeyLock,
    ],
    &[HotkeyAction::None],
];

pub fn default_hotkey_action(key: HotkeyKey) -> HotkeyAction {
    honor_core::settings::default_hotkey_action(key)
}

/// The action a key performs now: the stored binding or its default.
pub fn resolve_hotkey_action(key: HotkeyKey, stored: Option<HotkeyAction>) -> HotkeyAction {
    stored.unwrap_or_else(|| default_hotkey_action(key))
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touchpad_report_bytes() {
        let report = build_touchpad_report(9, TOUCHPAD_PRESSURE_SENSITIVITY_COMMAND, 1);
        assert_eq!(report, vec![0x0E, 0x01, 0x01, 0, 0, 0, 0, 0, 0]);
        let report = build_touchpad_report(33, TOUCHPAD_EDGE_BRIGHTNESS_COMMAND, 0);
        assert_eq!(report.len(), 33);
        assert_eq!(&report[..3], &[0x0E, 0x07, 0x00]);
        assert!(report[3..].iter().all(|&b| b == 0));
        let default = build_touchpad_report(0, TOUCHPAD_HAPTICS_COMMAND, 2);
        assert_eq!(default.len(), TOUCHPAD_DEFAULT_REPORT_LENGTH);
        assert_eq!(&default[..3], &[0x0E, 0x02, 0x02]);
        // Short carry lengths never panic and keep the header.
        let tiny = build_touchpad_report(1, 0x09, 1);
        assert_eq!(tiny, vec![0x0E, 0x09, 0x01]);
    }

    #[test]
    fn touchpad_output_transport_selection() {
        assert!(!uses_hid_set_output_report(0));
        assert!(!uses_hid_set_output_report(9));
        assert!(uses_hid_set_output_report(33));
        assert!(uses_hid_set_output_report(10));
        assert!(uses_hid_set_output_report(11));
        assert!(force_pad_feel_supported(9));
        assert!(force_pad_feel_supported(3));
        assert!(!force_pad_feel_supported(0));
        assert!(!force_pad_feel_supported(33));
    }

    #[test]
    fn gesture_bitmap_decode_live_capture() {
        // Live ZQC-P capture: 0E F0 78 80 15 08 00 00 00.
        let report = [0x0E, 0xF0, 0x78, 0x80, 0x15, 0x08, 0x00, 0x00, 0x00];
        assert!(is_plausible_capability_report(&report));
        let ids = decode_supported_gesture_ids(&report);
        assert_eq!(ids, vec![3, 4, 5, 6, 15, 16, 18, 20, 27]);
        assert!(is_gesture_id_supported(&report, 3));
        assert!(!is_gesture_id_supported(&report, 1));
        assert!(!is_gesture_id_supported(&report, 2));
        assert!(is_gesture_id_supported(&report, 15));
        assert!(!is_gesture_id_supported(&report, 26));
        assert!(!is_gesture_id_supported(&report, 56));
        assert!(!is_gesture_id_supported(&report, -1));
        assert!(is_edge_gesture_supported(
            &report,
            TouchpadEdgeGesture::Brightness
        ));
        assert!(is_edge_gesture_supported(
            &report,
            TouchpadEdgeGesture::Volume
        ));
        assert!(is_edge_gesture_supported(
            &report,
            TouchpadEdgeGesture::ControlCenter
        ));
        assert!(is_edge_gesture_supported(
            &report,
            TouchpadEdgeGesture::WindowCorners
        ));
    }

    #[test]
    fn gesture_bitmap_edges_and_invalid_reports() {
        assert!(decode_supported_gesture_ids(&[]).is_empty());
        assert_eq!(
            decode_supported_gesture_ids(&[0x0E, 0xF0, 0x00]),
            Vec::<i32>::new()
        );
        // Wrong report id/header.
        assert!(!is_gesture_id_supported(&[0x0F, 0xF0, 0xFF], 3));
        assert!(!is_gesture_id_supported(&[0x0E, 0x0E, 0xFF], 3));
        assert!(!is_plausible_capability_report(&[0x0E, 0xF0, 0x00]));
        assert!(!is_plausible_capability_report(&[0x0E, 0xF0, 0x00, 0x00, 0x00]));
        assert!(!is_plausible_capability_report(&[0x0E, 0xF0, 0x01]));
        assert!(is_plausible_capability_report(&[0x0E, 0xF0, 0, 0, 1]));
        // Brightness absent but control-center present.
        let report = [0x0E, 0xF0, 0x00, 0x00, 0x04];
        assert!(!is_edge_gesture_supported(
            &report,
            TouchpadEdgeGesture::Brightness
        ));
        assert!(is_edge_gesture_supported(
            &report,
            TouchpadEdgeGesture::ControlCenter
        ));
        // Highest addressable bit in a 5-byte report: maxBits = 24, id 23.
        let edge = [0x0E, 0xF0, 0x00, 0x00, 0x80];
        assert!(is_gesture_id_supported(&edge, 23));
        assert!(!is_gesture_id_supported(&edge, 24));
    }

    #[test]
    fn hardware_id_parsing() {
        let entries = vec![
            (
                "Device1GoodixForcePad".to_string(),
                "HID\\VID_27C6&PID_0F9A; HID\\VID_35CC&PID_0104".to_string(),
            ),
            (
                "Device2goodixforcepad".to_string(),
                "VID_347D&PID_7853, VID_0000&PID_1234".to_string(),
            ),
            (
                "OtherDevice".to_string(),
                "VID_1111&PID_2222".to_string(),
            ),
            ("GoodixForcePadEmpty".to_string(), "  ".to_string()),
            (
                "GoodixForcePadBad".to_string(),
                "VID_27C6; PID_0F9A; VID_ZZZZ&PID_1234".to_string(),
            ),
            (
                "GoodixForcePadDup".to_string(),
                "VID_27c6&PID_0f9a".to_string(),
            ),
        ];
        let parsed = parse_touchpad_hardware_ids(&entries);
        assert_eq!(
            parsed,
            vec![(0x27C6, 0x0F9A), (0x35CC, 0x0104), (0x347D, 0x7853)]
        );
    }

    #[test]
    fn hardware_id_parsing_uses_markers_and_generic_probe() {
        let entries = vec![
            (
                "Device1GoodixForcePad".to_string(),
                "HID\\VID_27C6&PID_0F9A; HID\\VID_35CC&PID_0104".to_string(),
            ),
            (
                "TouchpadNewGen".to_string(),
                "VID_347D&PID_7853, VID_0000&PID_1234".to_string(),
            ),
            (
                "OtherDevice".to_string(),
                "PCI\\VEN_8086&DEV_7F70".to_string(),
            ),
        ];
        let parsed = parse_touchpad_hardware_ids(&entries);
        assert_eq!(
            parsed,
            vec![(0x27C6, 0x0F9A), (0x35CC, 0x0104), (0x347D, 0x7853)]
        );

        let device = |usage_page, usage, output_report_length| HidDeviceInfo {
            path: String::new(),
            vendor_id: 0,
            product_id: 0,
            usage_page,
            usage,
            input_report_length: 64,
            output_report_length,
        };
        assert!(is_touchpad_vendor_collection(&device(0xFF00, 0x0001, 9)));
        assert!(is_touchpad_vendor_collection(&device(0xFF00, 0x0001, 33)));
        assert!(!is_touchpad_vendor_collection(&device(0xFF00, 0x0001, 2)));
        assert!(!is_touchpad_vendor_collection(&device(0x0001, 0x0002, 64)));
    }

    #[test]
    fn device_id_prefix_extraction() {
        assert_eq!(
            extract_device_id_prefix(
                r"\\?\HID#TOPS010&COL07#5&2f2b#7&1a2b3c4d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
            ),
            Some("TOPS010&COL07".to_string())
        );
        assert_eq!(
            extract_device_id_prefix(r"HID\TOPS010&COL07\5&2f2b"),
            Some("TOPS010&COL07".to_string())
        );
        assert_eq!(
            extract_device_id_prefix(r"\\?\USB#VID_27C6&PID_0F9A#5"),
            None
        );
        assert_eq!(extract_device_id_prefix("   "), None);
        assert_eq!(extract_device_id_prefix(r"\\?\HID#"), None);
    }

    #[test]
    fn report_classification() {
        assert_eq!(
            classify_touchpad_report(0xF0, 0),
            TouchpadReportKind::Capabilities
        );
        assert_eq!(
            classify_touchpad_report(0x0E, 3),
            TouchpadReportKind::TelemetryStatus
        );
        assert_eq!(
            classify_touchpad_report(0x08, 0x00),
            TouchpadReportKind::TopLeftCorner
        );
        assert_eq!(
            classify_touchpad_report(0x09, 0x00),
            TouchpadReportKind::TopRightCorner
        );
        assert_eq!(
            classify_touchpad_report(0x08, 0x01),
            TouchpadReportKind::Unknown
        );
        assert_eq!(
            classify_touchpad_report(0x0A, 0x03),
            TouchpadReportKind::ControlCenter
        );
        assert_eq!(
            classify_touchpad_report(0x0A, 0x00),
            TouchpadReportKind::Unknown
        );
        assert_eq!(
            classify_touchpad_report(0x03, 0x01),
            TouchpadReportKind::BrightnessUp
        );
        assert_eq!(
            classify_touchpad_report(0x03, 0x02),
            TouchpadReportKind::BrightnessDown
        );
        assert_eq!(
            classify_touchpad_report(0x03, 0x03),
            TouchpadReportKind::Unknown
        );
        assert_eq!(
            classify_touchpad_report(0x04, 0x01),
            TouchpadReportKind::VolumeUp
        );
        assert_eq!(
            classify_touchpad_report(0x04, 0x02),
            TouchpadReportKind::VolumeDown
        );
    }

    #[test]
    fn repeat_suppression_per_type() {
        let mut last = HashMap::new();
        assert!(!is_repeat_report(&mut last, 0x03, 0x01, 1_000, 150));
        // Same report within window is suppressed.
        assert!(is_repeat_report(&mut last, 0x03, 0x01, 1_100, 150));
        // Different direction resets.
        assert!(!is_repeat_report(&mut last, 0x03, 0x02, 1_110, 150));
        // Another report type does not reset the brightness window.
        assert!(!is_repeat_report(&mut last, 0x0A, 0x03, 1_120, 150));
        assert!(is_repeat_report(&mut last, 0x0A, 0x03, 1_200, 150));
        // Same type after the window passes.
        assert!(!is_repeat_report(&mut last, 0x03, 0x02, 1_300, 150));
        // Corner window is longer.
        let mut corners = HashMap::new();
        assert!(!is_repeat_report(&mut corners, 0x08, 0x00, 10_000, 400));
        assert!(is_repeat_report(&mut corners, 0x08, 0x00, 10_350, 400));
        assert!(!is_repeat_report(&mut corners, 0x08, 0x00, 10_400, 400));
    }

    #[test]
    fn dev_node_disabled_state_mapping() {
        assert_eq!(map_dev_node_disabled_state(1, 0x400, 22), None);
        assert_eq!(map_dev_node_disabled_state(0, 0x400, 22), Some(true));
        assert_eq!(map_dev_node_disabled_state(0, 0, 22), Some(false));
        assert_eq!(map_dev_node_disabled_state(0, 0x400, 28), Some(false));
        assert!(contains_touchscreen_hardware_id(&[
            "HID\\VID_1234".to_string(),
            "HID\\VID_2575&UP:000D_U:0004".to_string(),
        ]));
        assert!(!contains_touchscreen_hardware_id(&[
            "HID\\VID_2575&UP:0001_U:0002".to_string()
        ]));
    }

    // --- WinKey hook filter ----------------------------------------------

    fn down(filter: &mut WinKeyHookFilter, mode: WinKeyLockMode, vk: i32) -> WinKeyHookDecision {
        filter.process_key(mode, false, vk, true, false, false, 0, false, false, false, false)
    }

    fn up(filter: &mut WinKeyHookFilter, mode: WinKeyLockMode, vk: i32) -> WinKeyHookDecision {
        filter.process_key(mode, false, vk, false, true, false, 0, false, false, false, false)
    }

    #[test]
    fn winkey_normal_passes_through() {
        let mut filter = WinKeyHookFilter::new();
        let d = down(&mut filter, WinKeyLockMode::Normal, WinKeyHookFilter::VK_LWIN);
        assert_eq!(d, WinKeyHookDecision::default());
        assert!(filter.has_active_state());
        let u = up(&mut filter, WinKeyLockMode::Normal, WinKeyHookFilter::VK_LWIN);
        assert_eq!(u, WinKeyHookDecision::default());
        assert!(!filter.has_active_state());
    }

    #[test]
    fn winkey_block_all_suppresses_down_and_up() {
        let mut filter = WinKeyHookFilter::new();
        let d = down(&mut filter, WinKeyLockMode::BlockAll, WinKeyHookFilter::VK_LWIN);
        assert!(d.suppress);
        assert!(!d.emit_mask_key_before_pass_through);
        assert!(!d.toggle_lock_mode);
        // Auto-repeat also swallowed.
        let repeat = down(&mut filter, WinKeyLockMode::BlockAll, WinKeyHookFilter::VK_LWIN);
        assert!(repeat.suppress);
        // Even if mode flips back to Normal, the matching KeyUp stays swallowed.
        let u = up(&mut filter, WinKeyLockMode::Normal, WinKeyHookFilter::VK_LWIN);
        assert!(u.suppress);
        assert!(!u.emit_mask_key_before_pass_through);
        assert!(!filter.has_active_state());
        // Next press in Normal goes through.
        let next = down(&mut filter, WinKeyLockMode::Normal, WinKeyHookFilter::VK_LWIN);
        assert!(!next.suppress);
    }

    #[test]
    fn winkey_block_standalone_masks_only_standalone_release() {
        let mut filter = WinKeyHookFilter::new();
        let d = down(
            &mut filter,
            WinKeyLockMode::BlockStandalone,
            WinKeyHookFilter::VK_LWIN,
        );
        assert!(!d.suppress);
        let u = up(
            &mut filter,
            WinKeyLockMode::BlockStandalone,
            WinKeyHookFilter::VK_LWIN,
        );
        assert!(!u.suppress);
        assert!(u.emit_mask_key_before_pass_through);
        assert!(!filter.has_active_state());

        // Holding Win and pressing another key must not mask the release.
        let mut filter = WinKeyHookFilter::new();
        let d = down(
            &mut filter,
            WinKeyLockMode::BlockStandalone,
            WinKeyHookFilter::VK_LWIN,
        );
        assert!(!d.suppress);
        let other = filter.process_key(
            WinKeyLockMode::BlockStandalone,
            false,
            0x44, // D
            true,
            false,
            false,
            0,
            false,
            false,
            false,
            false,
        );
        assert_eq!(other, WinKeyHookDecision::default());
        let u = up(
            &mut filter,
            WinKeyLockMode::BlockStandalone,
            WinKeyHookFilter::VK_LWIN,
        );
        assert!(!u.emit_mask_key_before_pass_through);
    }

    #[test]
    fn winkey_block_standalone_ctrl_win_does_not_mask_shortcut() {
        let mut filter = WinKeyHookFilter::new();
        let d = filter.process_key(
            WinKeyLockMode::BlockStandalone,
            true,
            WinKeyHookFilter::VK_LWIN,
            true,
            false,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        assert!(!d.suppress);
        let u = filter.process_key(
            WinKeyLockMode::BlockStandalone,
            true,
            WinKeyHookFilter::VK_LWIN,
            false,
            true,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        assert!(!u.emit_mask_key_before_pass_through);
    }

    #[test]
    fn ctrl_win_toggle_on_win_release() {
        let mut filter = WinKeyHookFilter::new();
        let d = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            true,
            false,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        assert!(!d.suppress);
        assert!(filter.is_ctrl_win_pending());
        let u = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            false,
            true,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        assert!(u.toggle_lock_mode);
        assert!(!u.suppress);
        assert!(!filter.is_ctrl_win_pending());
    }

    #[test]
    fn ctrl_win_toggle_on_ctrl_release_masks_win_up() {
        let mut filter = WinKeyHookFilter::new();
        let _ = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            true,
            false,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        let ctrl_up = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LCONTROL,
            false,
            true,
            false,
            0,
            false,
            false,
            false,
            false,
        );
        assert!(ctrl_up.toggle_lock_mode);
        assert!(!filter.is_ctrl_win_pending());
        let win_up = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            false,
            true,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        assert!(win_up.emit_mask_key_before_pass_through);
        assert!(!win_up.toggle_lock_mode);
    }

    #[test]
    fn ctrl_win_third_key_disarms_toggle() {
        let mut filter = WinKeyHookFilter::new();
        let _ = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            true,
            false,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        let _ = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            0x44,
            true,
            false,
            false,
            0,
            false,
            false,
            false,
            false,
        );
        let win_up = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            false,
            true,
            false,
            0,
            true,
            true,
            false,
            false,
        );
        assert!(!win_up.toggle_lock_mode);
        assert!(!win_up.emit_mask_key_before_pass_through);
        assert!(!filter.is_ctrl_win_pending());
    }

    #[test]
    fn ctrl_win_shortcut_not_armed_with_shift_or_alt() {
        let mut filter = WinKeyHookFilter::new();
        let _ = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            true,
            false,
            false,
            0,
            true,
            true,
            true,
            false,
        );
        assert!(!filter.is_ctrl_win_pending());
        let win_up = filter.process_key(
            WinKeyLockMode::Normal,
            true,
            WinKeyHookFilter::VK_LWIN,
            false,
            true,
            false,
            0,
            true,
            true,
            true,
            false,
        );
        assert!(!win_up.toggle_lock_mode);
    }

    #[test]
    fn injected_own_mask_events_are_ignored() {
        let mut filter = WinKeyHookFilter::new();
        let decision = filter.process_key(
            WinKeyLockMode::BlockAll,
            true,
            WinKeyHookFilter::VK_MASK as i32,
            true,
            false,
            true,
            WinKeyHookFilter::OWN_EXTRA_INFO,
            false,
            false,
            false,
            false,
        );
        assert_eq!(decision, WinKeyHookDecision::default());
        assert!(!filter.has_active_state());
    }

    #[test]
    fn winkey_block_all_repeat_does_not_disturb_passed_down() {
        let mut filter = WinKeyHookFilter::new();
        let d = down(
            &mut filter,
            WinKeyLockMode::BlockStandalone,
            WinKeyHookFilter::VK_LWIN,
        );
        assert!(!d.suppress);
        assert!(filter.has_active_state());
        let repeat = down(&mut filter, WinKeyLockMode::BlockAll, WinKeyHookFilter::VK_LWIN);
        assert!(repeat.suppress);
        let u = up(&mut filter, WinKeyLockMode::BlockAll, WinKeyHookFilter::VK_LWIN);
        assert!(!u.suppress);
        assert!(!filter.has_active_state());
    }

    #[test]
    fn winkey_right_key_is_tracked_separately() {
        let mut filter = WinKeyHookFilter::new();
        let d = down(&mut filter, WinKeyLockMode::BlockAll, WinKeyHookFilter::VK_RWIN);
        assert!(d.suppress);
        let u = up(&mut filter, WinKeyLockMode::BlockAll, WinKeyHookFilter::VK_RWIN);
        assert!(u.suppress);
        assert!(!filter.has_active_state());
        let l = down(
            &mut filter,
            WinKeyLockMode::BlockStandalone,
            WinKeyHookFilter::VK_LWIN,
        );
        assert!(!l.suppress);
        assert!(filter.has_active_state());
        filter.reset();
        assert!(!filter.has_active_state());
    }

    #[test]
    fn hotkey_defaults_and_groups() {
        assert_eq!(HOTKEY_KEYS.len(), 6);
        assert_eq!(HOTKEY_ACTION_GROUPS.len(), 5);
        assert_eq!(default_hotkey_action(HotkeyKey::F7), HotkeyAction::MicMute);
        assert_eq!(default_hotkey_action(HotkeyKey::F8), HotkeyAction::Camera);
        assert_eq!(
            default_hotkey_action(HotkeyKey::F10),
            HotkeyAction::ControlPanel
        );
        assert_eq!(
            default_hotkey_action(HotkeyKey::F12),
            HotkeyAction::Screenshot
        );
        assert_eq!(
            default_hotkey_action(HotkeyKey::FnR),
            HotkeyAction::RefreshRate
        );
        assert_eq!(
            default_hotkey_action(HotkeyKey::Yoyo),
            HotkeyAction::ControlPanel
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F7, Some(HotkeyAction::Calculator)),
            HotkeyAction::Calculator
        );
        assert_eq!(
            resolve_hotkey_action(HotkeyKey::F7, None),
            HotkeyAction::MicMute
        );
        let actions: Vec<HotkeyAction> = HOTKEY_ACTION_GROUPS
            .iter()
            .flat_map(|group| group.iter().copied())
            .collect();
        assert_eq!(actions.len(), 24);
        assert!(actions.contains(&HotkeyAction::WinKeyLock));
        assert!(actions.contains(&HotkeyAction::KeepAwake));
    }
}

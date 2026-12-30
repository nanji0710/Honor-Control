//! Battery capacity/health/cycle count and live charge power via the Windows
//! battery class IOCTLs (no elevation, ~1 minute cache for capacity).

use std::time::{Duration, Instant};
use std::sync::{Mutex, OnceLock};

use honor_core::battery::{
    parse_battery_information, parse_battery_status_rate, BatteryCapacity,
    BATTERY_INFORMATION_SIZE, BATTERY_STATUS_SIZE,
};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_READ, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

const GUID_DEVICE_BATTERY: GUID = GUID::from_u128(0x72631e54_78a4_11d0_bcf7_00aa00b7b32a);
const IOCTL_BATTERY_QUERY_TAG: u32 = 0x0029_4040;
const IOCTL_BATTERY_QUERY_INFORMATION: u32 = 0x0029_4044;
const IOCTL_BATTERY_QUERY_STATUS: u32 = 0x0029_404C;
const BATTERY_INFORMATION_LEVEL: i32 = 0;

#[derive(Debug, Clone, Copy, Default)]
pub struct BatteryInfo {
    pub capacity: Option<BatteryCapacity>,
    pub watts: Option<f64>,
}

fn ioctl(
    handle: HANDLE,
    code: u32,
    input: &[u8],
    output: &mut [u8],
) -> Option<usize> {
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            code,
            Some(input.as_ptr() as *const core::ffi::c_void),
            input.len() as u32,
            Some(output.as_mut_ptr() as *mut core::ffi::c_void),
            output.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    if ok.is_ok() && returned as usize >= output.len().min(1) {
        Some(returned as usize)
    } else {
        None
    }
}

fn query_first_battery<T>(mut query: impl FnMut(HANDLE, u32) -> Option<T>) -> Option<T> {
    unsafe {
        let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
        let set = SetupDiGetClassDevsW(
            Some(&GUID_DEVICE_BATTERY),
            PCWSTR::null(),
            None,
            flags,
        )
        .ok()?;
        let result = (|| {
            for index in 0u32.. {
                let mut data = SP_DEVICE_INTERFACE_DATA {
                    cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInterfaces(
                    set,
                    None,
                    &GUID_DEVICE_BATTERY,
                    index,
                    &mut data,
                )
                .is_err()
                {
                    break;
                }
                let mut required = 0u32;
                let _ = SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &data,
                    None,
                    0,
                    Some(&mut required),
                    None,
                );
                if required < 6 {
                    continue;
                }
                let mut buffer = vec![0u8; required as usize];
                let detail = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &data,
                    Some(detail),
                    required,
                    None,
                    None,
                )
                .is_err()
                {
                    continue;
                }
                let path_ptr = (*detail).DevicePath.as_ptr();
                let mut len = 0usize;
                while *path_ptr.add(len) != 0 && len < 1024 {
                    len += 1;
                }
                let path = std::slice::from_raw_parts(path_ptr, len);
                let handle = CreateFileW(
                    PCWSTR(path.as_ptr()),
                    GENERIC_READ.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                );
                let Ok(handle) = handle else {
                    continue;
                };
                let tag_result = (|| {
                    let input = [0u8; 4];
                    let mut output = [0u8; 4];
                    let size = ioctl(handle, IOCTL_BATTERY_QUERY_TAG, &input, &mut output)?;
                    if size < 4 {
                        return None;
                    }
                    let tag = u32::from_le_bytes(output);
                    if tag == 0 {
                        return None;
                    }
                    query(handle, tag)
                })();
                let _ = CloseHandle(handle);
                if tag_result.is_some() {
                    return tag_result;
                }
            }
            None
        })();
        let _ = SetupDiDestroyDeviceInfoList(set);
        result
    }
}

fn read_capacity() -> Option<BatteryCapacity> {
    query_first_battery(|handle, tag| {
        let mut input = [0u8; 12];
        input[0..4].copy_from_slice(&tag.to_le_bytes());
        input[4..8].copy_from_slice(&BATTERY_INFORMATION_LEVEL.to_le_bytes());
        let mut output = [0u8; BATTERY_INFORMATION_SIZE];
        let size = ioctl(handle, IOCTL_BATTERY_QUERY_INFORMATION, &input, &mut output)?;
        if size < BATTERY_INFORMATION_SIZE {
            return None;
        }
        parse_battery_information(&output)
    })
}

fn read_watts() -> Option<f64> {
    query_first_battery(|handle, tag| {
        let mut info_input = [0u8; 12];
        info_input[0..4].copy_from_slice(&tag.to_le_bytes());
        info_input[4..8].copy_from_slice(&BATTERY_INFORMATION_LEVEL.to_le_bytes());
        let mut info_output = [0u8; BATTERY_INFORMATION_SIZE];
        if let Some(size) = ioctl(
            handle,
            IOCTL_BATTERY_QUERY_INFORMATION,
            &info_input,
            &mut info_output,
        ) {
            if size >= BATTERY_INFORMATION_SIZE {
                let caps = u32::from_le_bytes([
                    info_output[0],
                    info_output[1],
                    info_output[2],
                    info_output[3],
                ]);
                if honor_core::battery::is_relative_capacity(caps) {
                    return None;
                }
            }
        }
        let mut wait_status = [0u8; 20];
        wait_status[0..4].copy_from_slice(&tag.to_le_bytes());
        let mut status_output = [0u8; BATTERY_STATUS_SIZE];
        let size = ioctl(
            handle,
            IOCTL_BATTERY_QUERY_STATUS,
            &wait_status,
            &mut status_output,
        )?;
        if size < BATTERY_STATUS_SIZE {
            return None;
        }
        parse_battery_status_rate(&status_output[..size])
    })
}

pub fn read() -> BatteryInfo {
    static CAPACITY: OnceLock<Mutex<Option<(Option<BatteryCapacity>, Instant)>>> = OnceLock::new();
    static WATTS: OnceLock<Mutex<Option<(Option<f64>, Instant)>>> = OnceLock::new();

    let capacity = {
        let cache = CAPACITY.get_or_init(|| Mutex::new(None));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let stale = guard
            .as_ref()
            .map(|(_, at)| at.elapsed() >= Duration::from_secs(60))
            .unwrap_or(true);
        if stale {
            *guard = Some((read_capacity(), Instant::now()));
        }
        guard.as_ref().and_then(|(value, _)| *value)
    };
    let watts = {
        let cache = WATTS.get_or_init(|| Mutex::new(None));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let stale = guard
            .as_ref()
            .map(|(_, at)| at.elapsed() >= Duration::from_secs(2))
            .unwrap_or(true);
        if stale {
            *guard = Some((read_watts(), Instant::now()));
        }
        guard.as_ref().and_then(|(value, _)| *value)
    };
    BatteryInfo { capacity, watts }
}

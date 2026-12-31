//! Shared Win32 helpers for the device controllers.
//!
//! Everything in this module is private to the crate; public modules expose
//! safe typed wrappers instead of raw handles and error codes.

use std::ffi::c_void;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_SUCCESS, HLOCAL};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW,
    RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW, HKEY, KEY_READ, KEY_WRITE, REG_DWORD,
    REG_EXPAND_SZ, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
};

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn from_wide(buffer: &[u16]) -> String {
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

pub(crate) fn last_error_code() -> u32 {
    unsafe { GetLastError().0 }
}

pub(crate) fn error_message(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

/// Reads a NUL-terminated UTF-16 string allocated by the system and releases it with
/// `LocalFree`. Used for `ColorProfileGetDisplayDefault`.
pub(crate) unsafe fn take_local_wide_string(ptr: windows::core::PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let text = unsafe { ptr.to_string() }.ok();
    unsafe {
        windows::Win32::Foundation::LocalFree(Some(HLOCAL(ptr.as_ptr().cast::<c_void>())));
    }
    text
}

fn open_key(root: HKEY, subkey: &str, access: REG_SAM_FLAGS) -> Result<HKEY, u32> {
    let path = wide(subkey);
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, access, &mut key) };
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    Ok(key)
}

fn close_key(key: HKEY) {
    unsafe {
        let _ = RegCloseKey(key);
    }
}

pub(crate) fn read_string_value(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    let key = open_key(root, subkey, KEY_READ).ok()?;
    let result = read_string_from_key(key, name);
    close_key(key);
    result
}

fn read_string_from_key(key: HKEY, name: &str) -> Option<String> {
    let value_name = wide(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || size == 0 {
        return None;
    }
    if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let mut bytes = size;
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buffer.as_mut_ptr().cast::<u8>()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    Some(from_wide(&buffer))
}

pub(crate) fn read_dword_value(root: HKEY, subkey: &str, name: &str) -> Option<u32> {
    let key = open_key(root, subkey, KEY_READ).ok()?;
    let value_name = wide(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut data = [0u8; 4];
    let mut size = data.len() as u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(data.as_mut_ptr()),
            Some(&mut size),
        )
    };
    close_key(key);
    if status != ERROR_SUCCESS || value_type != REG_DWORD || size < 4 {
        return None;
    }
    Some(u32::from_le_bytes(data))
}

/// Enumerates the string values of a key, matching `RegistryKey.GetValueNames()` filtered
/// to `string` values.
pub(crate) fn enum_string_values(root: HKEY, subkey: &str) -> Vec<(String, String)> {
    let Ok(key) = open_key(root, subkey, KEY_READ) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name_len = 256u32;
        let mut name_buf = vec![0u16; name_len as usize + 1];
        let mut value_type = REG_VALUE_TYPE::default();
        let mut data_len = 0u32;
        // First call gets the value size and type.
        let status = unsafe {
            RegEnumValueW(
                key,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut value_type.0),
                None,
                Some(&mut data_len),
            )
        };
        if status.0 == 259 {
            // ERROR_NO_MORE_ITEMS
            break;
        }
        if status != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if value_type == REG_SZ || value_type == REG_EXPAND_SZ || value_type == REG_MULTI_SZ {
            let mut data_buf = vec![0u16; (data_len as usize).div_ceil(2).max(1)];
            let mut bytes = data_len;
            let status = unsafe {
                RegEnumValueW(
                    key,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut value_type.0),
                    Some(data_buf.as_mut_ptr().cast::<u8>()),
                    Some(&mut bytes),
                )
            };
            if status == ERROR_SUCCESS {
                if value_type == REG_MULTI_SZ {
                    let usable = (bytes as usize / 2).min(data_buf.len());
                    for part in data_buf[..usable].split(|unit| *unit == 0) {
                        if part.is_empty() {
                            continue;
                        }
                        result.push((name.clone(), String::from_utf16_lossy(part)));
                    }
                } else {
                    result.push((name, from_wide(&data_buf)));
                }
            }
        }
        index += 1;
    }
    close_key(key);
    result
}

pub(crate) fn write_string_value(
    root: HKEY,
    subkey: &str,
    name: &str,
    value: &str,
) -> Result<(), u32> {
    let path = wide(subkey);
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(path.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    let value_name = wide(name);
    let data = wide(value);
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
    let status = unsafe {
        RegSetValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            REG_SZ,
            Some(bytes),
        )
    };
    close_key(key);
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status.0)
    }
}

pub(crate) fn delete_value(root: HKEY, subkey: &str, name: &str) -> Result<(), u32> {
    let key = open_key(root, subkey, KEY_WRITE)?;
    let value_name = wide(name);
    let status = unsafe { RegDeleteValueW(key, PCWSTR(value_name.as_ptr())) };
    close_key(key);
    if status == ERROR_SUCCESS || status.0 == 2 {
        // ERROR_FILE_NOT_FOUND is fine: the value is already gone.
        Ok(())
    } else {
        Err(status.0)
    }
}

/// Deletes the key only when it has no values and no subkeys, matching the C# cleanup.
pub(crate) fn delete_key_if_empty(root: HKEY, subkey: &str) -> Result<(), u32> {
    let Ok(key) = open_key(root, subkey, KEY_READ) else {
        return Ok(());
    };
    let mut values = 0u32;
    let mut subkeys = 0u32;
    let status = unsafe {
        RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    close_key(key);
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    if values != 0 || subkeys != 0 {
        return Ok(());
    }
    let path = wide(subkey);
    let status = unsafe { RegDeleteKeyW(root, PCWSTR(path.as_ptr())) };
    if status == ERROR_SUCCESS || status.0 == 2 {
        Ok(())
    } else {
        Err(status.0)
    }
}

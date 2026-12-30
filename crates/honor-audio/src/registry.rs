//! Small registry helpers for the audio backends.
//!
//! `honor-platform` owns the application's HKCU settings store; the audio
//! subsystem also has to read and write vendor keys under HKLM (Nahimic,
//! HONOR Histen, Awinic, ForteMedia, Realtek device properties) and mirror one
//! value under HKCU. The API here mirrors the .NET `RegistryKey` checks used by
//! the C# reference: a value has to exist with the right `REG_*` type, keys are
//! opened without being created implicitly, and writes verify through a
//! separate read where the caller requires it.

use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
    RegSetValueExW, HKEY, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ,
    REG_VALUE_TYPE,
};

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_code(status: WIN32_ERROR) -> u32 {
    status.0
}

/// Owned registry key handle closed on drop.
pub(crate) struct RegKey {
    handle: HKEY,
}

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.handle);
        }
    }
}

impl RegKey {
    pub(crate) fn open(root: HKEY, subkey: &str, access: REG_SAM_FLAGS) -> Result<Self, u32> {
        let path = wide(subkey);
        let mut handle = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(path.as_ptr()),
                None,
                access,
                &mut handle,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_code(status));
        }
        Ok(Self { handle })
    }

    pub(crate) fn open_read(root: HKEY, subkey: &str) -> Result<Self, u32> {
        Self::open(root, subkey, KEY_READ)
    }

    /// Opens a child key relative to this key handle.
    pub(crate) fn open_subkey(&self, subkey: &str, access: REG_SAM_FLAGS) -> Result<Self, u32> {
        let path = wide(subkey);
        let mut handle = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                self.handle,
                PCWSTR(path.as_ptr()),
                None,
                access,
                &mut handle,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_code(status));
        }
        Ok(Self { handle })
    }

    /// Opens an existing key without creating it, matching
    /// `RegistryKey.OpenSubKey(path, writable: true)`.
    pub(crate) fn open_writable(root: HKEY, subkey: &str) -> Result<Self, u32> {
        Self::open(root, subkey, KEY_READ | KEY_SET_VALUE)
    }

    pub(crate) fn read_string(&self, name: &str) -> Option<String> {
        let value_name = wide(name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                self.handle,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
            return None;
        }
        let mut bytes = vec![0u8; size as usize];
        if size > 0 {
            let mut read_size = size;
            let status = unsafe {
                RegQueryValueExW(
                    self.handle,
                    PCWSTR(value_name.as_ptr()),
                    None,
                    Some(&mut value_type),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut read_size),
                )
            };
            if status != ERROR_SUCCESS {
                return None;
            }
            bytes.truncate(read_size as usize);
        }
        decode_reg_string(&bytes)
    }

    pub(crate) fn read_dword(&self, name: &str) -> Option<i32> {
        let value_name = wide(name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                self.handle,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS || value_type != REG_DWORD || size != 4 {
            return None;
        }
        let mut bytes = [0u8; 4];
        let mut read_size = bytes.len() as u32;
        let status = unsafe {
            RegQueryValueExW(
                self.handle,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                Some(bytes.as_mut_ptr()),
                Some(&mut read_size),
            )
        };
        if status != ERROR_SUCCESS || read_size != 4 {
            return None;
        }
        decode_dword(&bytes)
    }

    pub(crate) fn write_string(&self, name: &str, value: &str) -> Result<(), u32> {
        let value_name = wide(name);
        let data = wide(value);
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * std::mem::size_of::<u16>())
        };
        let status = unsafe {
            RegSetValueExW(
                self.handle,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_SZ,
                Some(bytes),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_code(status));
        }
        Ok(())
    }

    pub(crate) fn write_dword(&self, name: &str, value: i32) -> Result<(), u32> {
        let value_name = wide(name);
        let bytes = encode_dword(value);
        let status = unsafe {
            RegSetValueExW(
                self.handle,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_DWORD,
                Some(&bytes),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_code(status));
        }
        Ok(())
    }

    pub(crate) fn subkeys(&self) -> Vec<String> {
        let mut count = 0u32;
        let mut max_name_len = 0u32;
        let status = unsafe {
            RegQueryInfoKeyW(
                self.handle,
                None,
                None,
                None,
                Some(&mut count),
                Some(&mut max_name_len),
                None,
                None,
                None,
                None,
                None,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut names = Vec::new();
        for index in 0..count {
            let mut buffer = vec![0u16; max_name_len as usize + 2];
            loop {
                let mut length = buffer.len() as u32;
                let status = unsafe {
                    RegEnumKeyExW(
                        self.handle,
                        index,
                        Some(PWSTR(buffer.as_mut_ptr())),
                        &mut length,
                        None,
                        None,
                        None,
                        None,
                    )
                };
                if status == ERROR_SUCCESS {
                    let name = String::from_utf16_lossy(&buffer[..length as usize]);
                    names.push(name);
                    break;
                }
                if status == ERROR_NO_MORE_ITEMS {
                    return names;
                }
                if length as usize >= buffer.len() {
                    buffer.resize(length as usize + 2, 0);
                    continue;
                }
                break;
            }
        }
        names
    }

    pub(crate) fn value_names(&self) -> Vec<String> {
        let mut count = 0u32;
        let mut max_name_len = 0u32;
        let status = unsafe {
            RegQueryInfoKeyW(
                self.handle,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&mut count),
                Some(&mut max_name_len),
                None,
                None,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut names = Vec::new();
        for index in 0..count {
            let mut buffer = vec![0u16; max_name_len as usize + 2];
            loop {
                let mut length = buffer.len() as u32;
                let status = unsafe {
                    RegEnumValueW(
                        self.handle,
                        index,
                        Some(PWSTR(buffer.as_mut_ptr())),
                        &mut length,
                        None,
                        None,
                        None,
                        None,
                    )
                };
                if status == ERROR_SUCCESS {
                    let name = String::from_utf16_lossy(&buffer[..length as usize]);
                    names.push(name);
                    break;
                }
                if status == ERROR_NO_MORE_ITEMS {
                    return names;
                }
                if length as usize >= buffer.len() {
                    buffer.resize(length as usize + 2, 0);
                    continue;
                }
                break;
            }
        }
        names
    }
}

/// Decodes a `REG_DWORD` little-endian payload.
pub(crate) fn decode_dword(bytes: &[u8]) -> Option<i32> {
    let array: [u8; 4] = bytes.try_into().ok()?;
    Some(u32::from_le_bytes(array) as i32)
}

/// Encodes a `REG_DWORD` little-endian payload.
pub(crate) fn encode_dword(value: i32) -> [u8; 4] {
    (value as u32).to_le_bytes()
}

/// Decodes a UTF-16LE `REG_SZ` / `REG_EXPAND_SZ` payload up to the first NUL.
pub(crate) fn decode_reg_string(bytes: &[u8]) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// Parses the GUID forms accepted by `Guid.TryParse` for registry key names:
/// 32 hex digits, optionally wrapped in `{}` / `()` and separated by dashes.
pub(crate) fn parse_guid(text: &str) -> Option<GUID> {
    let trimmed = text.trim();
    let body = if let Some(rest) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        rest
    } else if let Some(rest) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        rest
    } else {
        trimmed
    };
    let hex: String = body.chars().filter(|&ch| ch != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let value = u128::from_str_radix(&hex, 16).ok()?;
    Some(GUID::from_u128(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dword_conversion_round_trips_and_keeps_bits() {
        assert_eq!(encode_dword(0x0102_0304), [0x04, 0x03, 0x02, 0x01]);
        assert_eq!(decode_dword(&[0x04, 0x03, 0x02, 0x01]), Some(0x0102_0304));
        assert_eq!(decode_dword(&[0xFF, 0xFF, 0xFF, 0xFF]), Some(-1));
        assert_eq!(encode_dword(-2), [0xFE, 0xFF, 0xFF, 0xFF]);
        assert_eq!(decode_dword(&[0x01, 0x02, 0x03]), None);
    }

    #[test]
    fn registry_string_decoding_stops_at_nul_and_requires_even_length() {
        let bytes = [b'h', 0, b'i', 0, 0, 0];
        assert_eq!(decode_reg_string(&bytes), Some("hi".to_string()));
        assert_eq!(decode_reg_string(&[0, 0]), Some(String::new()));
        assert_eq!(decode_reg_string(&[b'a', 0, b'b']), None);
        assert_eq!(
            decode_reg_string(&[0x41, 0, 0x42, 0, 0x43, 0]),
            Some("ABC".to_string())
        );
    }

    #[test]
    fn guid_parsing_supports_common_registry_forms() {
        let dashed = "8ac497f0-3975-4018-a9ef-b08cf31379bd";
        let braced = "{8AC497F0-3975-4018-A9EF-B08CF31379BD}";
        let plain = "8AC497F039754018A9EFB08CF31379BD";
        let expected = GUID::from_u128(0x8ac497f0_3975_4018_a9ef_b08cf31379bd);
        assert_eq!(parse_guid(dashed), Some(expected));
        assert_eq!(parse_guid(braced), Some(expected));
        assert_eq!(parse_guid(plain), Some(expected));
        assert_eq!(parse_guid("(8ac497f0-3975-4018-a9ef-b08cf31379bd)"), Some(expected));
        assert_eq!(parse_guid("not-a-guid"), None);
        assert_eq!(parse_guid("{8ac497f0-3975-4018-a9ef-b08cf31379b}"), None);
        assert_eq!(parse_guid("{8ac497f0-3975-4018-a9ef-b08cf31379bg}"), None);
    }
}

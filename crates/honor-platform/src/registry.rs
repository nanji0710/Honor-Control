use honor_core::settings::REGISTRY_PATH;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_BINARY, REG_DWORD, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
};

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("registry operation failed with Win32 error {0}")]
    Win32(u32),
}

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_key(subkey: &str, access: REG_SAM_FLAGS) -> Result<HKEY, RegistryError> {
    let path = wide(subkey);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            access,
            &mut key,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(RegistryError::Win32(status.0));
    }
    Ok(key)
}

fn create_key(subkey: &str, access: REG_SAM_FLAGS) -> Result<HKEY, RegistryError> {
    let path = wide(subkey);
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            access,
            None,
            &mut key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(RegistryError::Win32(status.0));
    }
    Ok(key)
}

/// Reads a REG_SZ / REG_EXPAND_SZ value without creating the key.
pub(crate) fn read_string_value(subkey: &str, name: &str) -> Option<String> {
    let key = open_key(subkey, KEY_READ).ok()?;
    let result = read_string_from_key(key, name);
    unsafe {
        let _ = RegCloseKey(key);
    }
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
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// Reads a REG_BINARY value without creating the key.
pub(crate) fn read_binary_value(subkey: &str, name: &str) -> Option<Vec<u8>> {
    let key = open_key(subkey, KEY_READ).ok()?;
    let result = (|| {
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
        if status != ERROR_SUCCESS || value_type != REG_BINARY {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let status = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                Some(buffer.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        buffer.truncate(size as usize);
        Some(buffer)
    })();
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

/// Writes or deletes (None) a REG_SZ value, creating the key when needed.
pub(crate) fn write_string_value(
    subkey: &str,
    name: &str,
    value: Option<&str>,
) -> Result<(), RegistryError> {
    let key = create_key(subkey, KEY_READ | KEY_SET_VALUE)?;
    let result = match value {
        Some(text) => write_string_to_key(key, name, text),
        None => delete_value_from_key(key, name),
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

fn write_string_to_key(key: HKEY, name: &str, value: &str) -> Result<(), RegistryError> {
    let value_name = wide(name);
    let data = wide(value);
    let bytes =
        unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
    let status = unsafe { RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_SZ, Some(bytes)) };
    if status != ERROR_SUCCESS {
        return Err(RegistryError::Win32(status.0));
    }
    Ok(())
}

fn delete_value_from_key(key: HKEY, name: &str) -> Result<(), RegistryError> {
    let value_name = wide(name);
    let status = unsafe { RegDeleteValueW(key, PCWSTR(value_name.as_ptr())) };
    if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
        return Err(RegistryError::Win32(status.0));
    }
    Ok(())
}

/// Deletes a value under HKCU without creating the key when it is missing.
pub(crate) fn delete_value(subkey: &str, name: &str) -> Result<(), RegistryError> {
    match open_key(subkey, KEY_SET_VALUE) {
        Ok(key) => {
            let result = delete_value_from_key(key, name);
            unsafe {
                let _ = RegCloseKey(key);
            }
            result
        }
        Err(RegistryError::Win32(code)) if code == ERROR_FILE_NOT_FOUND.0 => Ok(()),
        Err(error) => Err(error),
    }
}

/// Safe handle to HKCU\Software\HonorMagicBookHelper.
pub struct SettingsStore {
    key: HKEY,
}

impl Drop for SettingsStore {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.key);
        }
    }
}

impl SettingsStore {
    pub fn open() -> Result<Self, RegistryError> {
        let key = create_key(REGISTRY_PATH, KEY_READ | KEY_SET_VALUE)?;
        Ok(Self { key })
    }

    pub fn read_string(&self, name: &str) -> Result<Option<String>, RegistryError> {
        Ok(read_string_from_key(self.key, name))
    }

    pub fn write_string(&self, name: &str, value: &str) -> Result<(), RegistryError> {
        write_string_to_key(self.key, name, value)
    }

    pub fn write_bytes(&self, name: &str, value: &[u8]) -> Result<(), RegistryError> {
        let value_name = wide(name);
        let status = unsafe {
            RegSetValueExW(
                self.key,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_SZ,
                Some(value),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(RegistryError::Win32(status.0));
        }
        Ok(())
    }

    pub fn read_u32(&self, name: &str) -> Result<Option<u32>, RegistryError> {
        let value_name = wide(name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut data = [0u8; 4];
        let mut size = data.len() as u32;
        let status = unsafe {
            RegQueryValueExW(
                self.key,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS || value_type != REG_DWORD || size != 4 {
            return Ok(None);
        }
        Ok(Some(u32::from_le_bytes(data)))
    }

    pub fn write_u32(&self, name: &str, value: u32) -> Result<(), RegistryError> {
        let value_name = wide(name);
        let data = value.to_le_bytes();
        let status = unsafe {
            RegSetValueExW(
                self.key,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_DWORD,
                Some(&data),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(RegistryError::Win32(status.0));
        }
        Ok(())
    }

    pub fn delete(&self, name: &str) -> Result<(), RegistryError> {
        delete_value_from_key(self.key, name)
    }
}

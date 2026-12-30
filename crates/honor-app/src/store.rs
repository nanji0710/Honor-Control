//! Typed read/write helpers over the shared `HKCU\Software\HonorMagicBookHelper` store.
//!
//! C# and Rust builds must see the same values in the same types, so booleans are
//! DWORDs, enums are their C# names, and missing values fall back to the documented
//! defaults instead of failing the caller.

use honor_core::settings::{codec, keys};
use honor_core::snapshot::HardwareSensorSnapshot;
use honor_platform::SettingsStore;

fn open() -> Option<SettingsStore> {
    SettingsStore::open().ok()
}

pub fn read_string(name: &str) -> Option<String> {
    open().and_then(|store| store.read_string(name).ok().flatten())
}

pub fn write_string(name: &str, value: &str) -> bool {
    open()
        .map(|store| store.write_string(name, value).is_ok())
        .unwrap_or(false)
}

pub fn delete_value(name: &str) -> bool {
    open()
        .map(|store| store.delete(name).is_ok())
        .unwrap_or(false)
}

pub fn read_u32(name: &str) -> Option<u32> {
    open().and_then(|store| store.read_u32(name).ok().flatten())
}

fn read_i32(name: &str) -> Option<i32> {
    read_u32(name).map(|value| value as i32)
}

pub fn write_u32(name: &str, value: u32) -> bool {
    open()
        .map(|store| store.write_u32(name, value).is_ok())
        .unwrap_or(false)
}

pub fn write_i32(name: &str, value: i32) -> bool {
    write_u32(name, value as u32)
}

#[allow(dead_code)]
pub fn write_optional_i32(name: &str, value: Option<i32>) -> bool {
    match value {
        Some(value) => write_i32(name, value),
        None => delete_value(name),
    }
}

pub fn write_enum<T: honor_core::settings::SettingCodec>(name: &str, value: T) -> bool {
    write_string(name, honor_core::settings::encode_setting(value))
}

pub fn write_optional_enum<T: honor_core::settings::SettingCodec>(name: &str, value: Option<T>) -> bool {
    match value {
        Some(value) => write_enum(name, value),
        None => delete_value(name),
    }
}

pub fn read_enum<T: honor_core::settings::SettingCodec>(name: &str) -> Option<T> {
    read_string(name).and_then(|text| honor_core::settings::parse_setting(Some(&text)))
}

// --- Common boolean helpers matching HardwareSettings.cs defaults ---

pub fn bool_default_true(name: &str) -> bool {
    codec::decode_bool_default_true(read_i32(name))
}

pub fn bool_default_false(name: &str) -> bool {
    codec::decode_bool_default_false(read_i32(name))
}

pub fn write_bool(name: &str, value: bool) -> bool {
    write_i32(name, if value { 1 } else { 0 })
}

pub fn write_optional_bool(name: &str, value: Option<bool>) -> bool {
    match value {
        Some(value) => write_bool(name, value),
        None => delete_value(name),
    }
}

// --- Sensor snapshot stored as the exact C# pipe string ---

pub fn read_snapshot_raw() -> Option<(String, HardwareSensorSnapshot)> {
    let raw = read_string(keys::SENSOR_SNAPSHOT)?;
    let request_id = honor_core::snapshot::snapshot_request_id(&raw)?.to_string();
    let snapshot = HardwareSensorSnapshot::parse(&raw)?;
    Some((request_id, snapshot))
}

pub fn read_snapshot() -> Option<HardwareSensorSnapshot> {
    read_snapshot_raw().map(|(_, snapshot)| snapshot)
}

pub fn write_snapshot(request_id: &str, snapshot: &HardwareSensorSnapshot) -> bool {
    write_string(keys::SENSOR_SNAPSHOT, &snapshot.serialize(request_id))
}

pub fn patch_snapshot<F: FnOnce(&mut HardwareSensorSnapshot)>(update: F) {
    let Some((request_id, mut snapshot)) = read_snapshot_raw() else {
        return;
    };
    update(&mut snapshot);
    write_snapshot(&request_id, &snapshot);
}

pub fn bump_revision() -> u32 {
    let next = read_u32(keys::CURRENT_STATE_REVISION).unwrap_or(0).wrapping_add(1);
    write_u32(keys::CURRENT_STATE_REVISION, next);
    next
}

pub fn revision() -> u32 {
    read_u32(keys::CURRENT_STATE_REVISION).unwrap_or(0)
}

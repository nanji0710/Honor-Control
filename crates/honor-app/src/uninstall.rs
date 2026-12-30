#![allow(dead_code)]
//! Privileged machine-state cleanup for the uninstall flow
//! (`--remove-privileged-task` and `--uninstall-privileged-tasks`).
//!
//! Ports `HonorAcpiDirect.RevokeAccess`, `CameraMuteController.RevokeAccess`,
//! `TouchscreenController.CleanupMachineState`, the HKLM helper-record cleanup and
//! `DriverTransferService.CleanupProgramData` from the C# build. Only state this
//! application created is removed: hardware charge limits, HONOR services and
//! user files are left untouched.

use std::fs;

use honor_platform::privileged;
use honor_platform::shell;

use crate::log;

/// Exit code used when a hardware command or driver transfer is still active.
pub const BUSY_EXIT_CODE: i32 = 3;

const HELPER_MACHINE_KEY: &str = r"SOFTWARE\HonorMagicBookHelper";
const GRANTED_ACPI_SID_VALUE: &str = "GrantedAcpiSid";
const GRANTED_CAMERA_SID_VALUE: &str = "GrantedCameraSid";

const WMI_SECURITY_KEY: &str = r"SYSTEM\CurrentControlSet\Control\WMI\Security";
const DATA_BLOCK_GUID: &str = "abbc0f5b-8ea1-11d1-a000-c90629100000";
const CAMERA_SETTINGS_KEY: &str = r"SOFTWARE\HONOR\ASvidDMFT\Settings";

/// `0x2001f`: query/set value plus the permissions HonorAcpiDirect grants.
const ACPI_GRANT_MASK: u32 = 0x0002_001f;
/// `RegistryRights.QueryValues | RegistryRights.SetValue` used by CameraMuteController.
const CAMERA_GRANT_MASK: u32 = 0x0000_0003;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x00;
const SE_SELF_RELATIVE: u16 = 0x8000;
const SE_DACL_PRESENT: u16 = 0x0004;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RevokePolicy {
    Acpi,
    Camera,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DescriptorEdit {
    bytes: Vec<u8>,
    removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DescriptorGrant {
    bytes: Vec<u8>,
    changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DescriptorError {
    Invalid,
    NoDacl,
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn sid_length(bytes: &[u8], offset: usize) -> Option<usize> {
    if *bytes.get(offset)? != 1 {
        return None;
    }
    let count = *bytes.get(offset + 1)? as usize;
    let length = 8 + count * 4;
    if offset + length > bytes.len() {
        return None;
    }
    Some(length)
}

/// Converts a binary SID to its `S-1-...` string form.
fn sid_to_string(sid: &[u8]) -> Option<String> {
    if sid.len() < 8 || sid[0] != 1 {
        return None;
    }
    let count = sid[1] as usize;
    if sid.len() < 8 + count * 4 {
        return None;
    }
    let authority = u64::from_be_bytes([0, 0, sid[2], sid[3], sid[4], sid[5], sid[6], sid[7]]);
    let mut text = format!("S-1-{authority}");
    for index in 0..count {
        let start = 8 + index * 4;
        let subauthority =
            u32::from_le_bytes([sid[start], sid[start + 1], sid[start + 2], sid[start + 3]]);
        text.push('-');
        text.push_str(&subauthority.to_string());
    }
    Some(text)
}

/// Parses `S-1-<authority>-<subauthority>...` into a binary SID: revision 1, a
/// 6-byte big-endian authority and little-endian u32 sub-authorities.
fn sid_bytes_from_string(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.trim().split('-');
    if !parts.next()?.eq_ignore_ascii_case("S") {
        return None;
    }
    let revision = parts.next()?.trim().parse::<u8>().ok()?;
    if revision != 1 {
        return None;
    }
    let authority = parts.next()?.trim().parse::<u64>().ok()?;
    if authority > 0x0000_FFFF_FFFF_FFFF {
        return None;
    }
    let mut subauthorities = Vec::new();
    for part in parts {
        if subauthorities.len() >= 255 {
            return None;
        }
        subauthorities.push(part.trim().parse::<u32>().ok()?);
    }
    if subauthorities.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(8 + subauthorities.len() * 4);
    output.push(1);
    output.push(subauthorities.len() as u8);
    output.extend_from_slice(&authority.to_be_bytes()[2..]);
    for subauthority in subauthorities {
        output.extend_from_slice(&subauthority.to_le_bytes());
    }
    Some(output)
}

/// C# `HonorAcpiDirect.ShouldRevokeRecordedAce`: both SIDs are required and
/// compared case-insensitively.
fn should_revoke_recorded_ace(recorded_sid: Option<&str>, candidate_sid: Option<&str>) -> bool {
    match (recorded_sid, candidate_sid) {
        (Some(recorded), Some(candidate)) => {
            !recorded.is_empty()
                && !candidate.is_empty()
                && recorded.eq_ignore_ascii_case(candidate)
        }
        _ => false,
    }
}

fn ace_matches(ace: &[u8], recorded_sid: &str, policy: RevokePolicy) -> bool {
    if ace.len() < 8 {
        return false;
    }
    let ace_type = ace[0];
    let flags = ace[1];
    let size = u16::from_le_bytes([ace[2], ace[3]]) as usize;
    if ace_type != ACCESS_ALLOWED_ACE_TYPE || flags != 0 || size != ace.len() || size < 8 {
        return false;
    }
    let mask = u32::from_le_bytes([ace[4], ace[5], ace[6], ace[7]]);
    let expected_mask = match policy {
        RevokePolicy::Acpi => ACPI_GRANT_MASK,
        RevokePolicy::Camera => CAMERA_GRANT_MASK,
    };
    if mask != expected_mask {
        return false;
    }
    let Some(candidate) = sid_to_string(&ace[8..]) else {
        return false;
    };
    should_revoke_recorded_ace(Some(recorded_sid), Some(&candidate))
}

/// Parses a self-relative security descriptor, removes the recorded ACEs and
/// rebuilds the descriptor. Pure function so the selection rules are testable.
fn remove_aces_from_security_descriptor(
    bytes: &[u8],
    recorded_sid: &str,
    policy: RevokePolicy,
) -> Result<DescriptorEdit, DescriptorError> {
    if bytes.len() < 20 || bytes[0] != 1 {
        return Err(DescriptorError::Invalid);
    }
    let control = read_u16(bytes, 2).ok_or(DescriptorError::Invalid)?;
    if control & SE_SELF_RELATIVE == 0 {
        return Err(DescriptorError::Invalid);
    }
    let owner_offset = read_u32(bytes, 4).ok_or(DescriptorError::Invalid)? as usize;
    let group_offset = read_u32(bytes, 8).ok_or(DescriptorError::Invalid)? as usize;
    let sacl_offset = read_u32(bytes, 12).ok_or(DescriptorError::Invalid)? as usize;
    let dacl_offset = read_u32(bytes, 16).ok_or(DescriptorError::Invalid)? as usize;
    if control & SE_DACL_PRESENT == 0 || dacl_offset == 0 {
        return Err(DescriptorError::NoDacl);
    }
    if dacl_offset + 8 > bytes.len() {
        return Err(DescriptorError::Invalid);
    }
    let acl_revision = bytes[dacl_offset];
    let acl_sbz1 = bytes[dacl_offset + 1];
    let acl_size = read_u16(bytes, dacl_offset + 2).ok_or(DescriptorError::Invalid)? as usize;
    let ace_count = read_u16(bytes, dacl_offset + 4).ok_or(DescriptorError::Invalid)? as usize;
    let acl_sbz2 = read_u16(bytes, dacl_offset + 6).ok_or(DescriptorError::Invalid)?;
    if acl_size < 8 || dacl_offset + acl_size > bytes.len() {
        return Err(DescriptorError::Invalid);
    }
    let acl_end = dacl_offset + acl_size;
    let mut kept: Vec<&[u8]> = Vec::with_capacity(ace_count);
    let mut position = dacl_offset + 8;
    let mut removed = 0usize;
    for _ in 0..ace_count {
        if position + 4 > acl_end {
            return Err(DescriptorError::Invalid);
        }
        let ace_size = read_u16(bytes, position + 2).ok_or(DescriptorError::Invalid)? as usize;
        if ace_size < 4 || position + ace_size > acl_end {
            return Err(DescriptorError::Invalid);
        }
        let ace = &bytes[position..position + ace_size];
        if ace_matches(ace, recorded_sid, policy) {
            removed += 1;
        } else {
            kept.push(ace);
        }
        position += ace_size;
    }
    if removed == 0 {
        return Ok(DescriptorEdit {
            bytes: bytes.to_vec(),
            removed: 0,
        });
    }

    let new_acl_size = 8 + kept.iter().map(|ace| ace.len()).sum::<usize>();
    let new_acl_size_u16 = u16::try_from(new_acl_size).map_err(|_| DescriptorError::Invalid)?;
    let kept_count_u16 = u16::try_from(kept.len()).map_err(|_| DescriptorError::Invalid)?;
    let mut new_acl = Vec::with_capacity(new_acl_size);
    new_acl.push(acl_revision);
    new_acl.push(acl_sbz1);
    new_acl.extend_from_slice(&new_acl_size_u16.to_le_bytes());
    new_acl.extend_from_slice(&kept_count_u16.to_le_bytes());
    new_acl.extend_from_slice(&acl_sbz2.to_le_bytes());
    for ace in &kept {
        new_acl.extend_from_slice(ace);
    }

    let owner = if owner_offset != 0 {
        let length = sid_length(bytes, owner_offset).ok_or(DescriptorError::Invalid)?;
        &bytes[owner_offset..owner_offset + length]
    } else {
        &[][..]
    };
    let group = if group_offset != 0 {
        let length = sid_length(bytes, group_offset).ok_or(DescriptorError::Invalid)?;
        &bytes[group_offset..group_offset + length]
    } else {
        &[][..]
    };
    let sacl = if sacl_offset != 0 {
        if sacl_offset + 8 > bytes.len() {
            return Err(DescriptorError::Invalid);
        }
        let size = read_u16(bytes, sacl_offset + 2).ok_or(DescriptorError::Invalid)? as usize;
        if size < 8 || sacl_offset + size > bytes.len() {
            return Err(DescriptorError::Invalid);
        }
        &bytes[sacl_offset..sacl_offset + size]
    } else {
        &[][..]
    };

    let owner_off = if owner.is_empty() { 0usize } else { 20 };
    let group_off = if group.is_empty() {
        0
    } else {
        20 + owner.len()
    };
    let sacl_off = if sacl.is_empty() {
        0
    } else {
        20 + owner.len() + group.len()
    };
    let dacl_off = 20 + owner.len() + group.len() + sacl.len();
    let owner_off = u32::try_from(owner_off).map_err(|_| DescriptorError::Invalid)?;
    let group_off = u32::try_from(group_off).map_err(|_| DescriptorError::Invalid)?;
    let sacl_off = u32::try_from(sacl_off).map_err(|_| DescriptorError::Invalid)?;
    let dacl_off = u32::try_from(dacl_off).map_err(|_| DescriptorError::Invalid)?;

    let mut output = Vec::with_capacity(dacl_off as usize + new_acl.len());
    output.push(bytes[0]);
    output.push(bytes[1]);
    output.extend_from_slice(&control.to_le_bytes());
    output.extend_from_slice(&owner_off.to_le_bytes());
    output.extend_from_slice(&group_off.to_le_bytes());
    output.extend_from_slice(&sacl_off.to_le_bytes());
    output.extend_from_slice(&dacl_off.to_le_bytes());
    output.extend_from_slice(owner);
    output.extend_from_slice(group);
    output.extend_from_slice(sacl);
    output.extend_from_slice(&new_acl);
    Ok(DescriptorEdit {
        bytes: output,
        removed,
    })
}

fn allowed_ace_bytes(mask: u32, sid: &[u8]) -> Option<Vec<u8>> {
    let size = u16::try_from(8usize.checked_add(sid.len())?).ok()?;
    let mut ace = Vec::with_capacity(usize::from(size));
    ace.push(ACCESS_ALLOWED_ACE_TYPE);
    ace.push(0);
    ace.extend_from_slice(&size.to_le_bytes());
    ace.extend_from_slice(&mask.to_le_bytes());
    ace.extend_from_slice(sid);
    Some(ace)
}

/// True when `ace` is an explicit `ACCESS_ALLOWED_ACE` (type 0, flags 0) for
/// `sid` whose mask covers every bit of `required_mask`.
fn allowed_ace_covers(ace: &[u8], sid: &[u8], required_mask: u32) -> bool {
    if ace.len() < 8 || ace[0] != ACCESS_ALLOWED_ACE_TYPE || ace[1] != 0 {
        return false;
    }
    let size = u16::from_le_bytes([ace[2], ace[3]]) as usize;
    if size != ace.len() {
        return false;
    }
    let mask = u32::from_le_bytes([ace[4], ace[5], ace[6], ace[7]]);
    if mask & required_mask != required_mask {
        return false;
    }
    match sid_length(ace, 8) {
        Some(length) => length == sid.len() && &ace[8..8 + length] == sid,
        None => false,
    }
}

fn read_component_sid(bytes: &[u8], offset: usize) -> Result<&[u8], DescriptorError> {
    if offset == 0 {
        return Ok(&[]);
    }
    let length = sid_length(bytes, offset).ok_or(DescriptorError::Invalid)?;
    Ok(&bytes[offset..offset + length])
}

fn read_component_acl(bytes: &[u8], offset: usize) -> Result<&[u8], DescriptorError> {
    if offset == 0 {
        return Ok(&[]);
    }
    if offset + 8 > bytes.len() {
        return Err(DescriptorError::Invalid);
    }
    let size = read_u16(bytes, offset + 2).ok_or(DescriptorError::Invalid)? as usize;
    if size < 8 || offset + size > bytes.len() {
        return Err(DescriptorError::Invalid);
    }
    Ok(&bytes[offset..offset + size])
}

/// C# `HonorAcpiDirect.CreateDefaultDescriptor`:
/// `O:BAG:BAD:(A;;0x1fffff;;;SY)(A;;0x1fffff;;;BA)`.
fn default_acpi_security_descriptor() -> Option<Vec<u8>> {
    let owner = sid_bytes_from_string("S-1-5-32-544")?;
    let system = sid_bytes_from_string("S-1-5-18")?;
    let admins = sid_bytes_from_string("S-1-5-32-544")?;
    let system_ace = allowed_ace_bytes(0x001F_FFFF, &system)?;
    let admins_ace = allowed_ace_bytes(0x001F_FFFF, &admins)?;
    let acl_size = 8 + system_ace.len() + admins_ace.len();
    let acl_size_u16 = u16::try_from(acl_size).ok()?;
    let mut acl = Vec::with_capacity(acl_size);
    acl.push(2);
    acl.push(0);
    acl.extend_from_slice(&acl_size_u16.to_le_bytes());
    acl.extend_from_slice(&2u16.to_le_bytes());
    acl.extend_from_slice(&0u16.to_le_bytes());
    acl.extend_from_slice(&system_ace);
    acl.extend_from_slice(&admins_ace);

    let owner_offset = 20u32;
    let group_offset = u32::try_from(owner_offset as usize + owner.len()).ok()?;
    let dacl_offset = u32::try_from(group_offset as usize + owner.len()).ok()?;
    let mut output = Vec::with_capacity(dacl_offset as usize + acl.len());
    output.push(1);
    output.push(0);
    output.extend_from_slice(&(SE_SELF_RELATIVE | SE_DACL_PRESENT).to_le_bytes());
    output.extend_from_slice(&owner_offset.to_le_bytes());
    output.extend_from_slice(&group_offset.to_le_bytes());
    output.extend_from_slice(&0u32.to_le_bytes());
    output.extend_from_slice(&dacl_offset.to_le_bytes());
    output.extend_from_slice(&owner);
    output.extend_from_slice(&owner);
    output.extend_from_slice(&acl);
    Some(output)
}

/// Parses a self-relative security descriptor and appends an explicit
/// `ACCESS_ALLOWED_ACE` for `sid_str` unless an explicit ACE for that SID
/// already covers `required_mask`. Preserves owner, group, SACL and all other
/// ACEs; a missing DACL is replaced by an ACL holding only the new ACE, matching
/// `RawSecurityDescriptor.DiscretionaryAcl ??= new RawAcl(...)`.
fn add_ace_to_security_descriptor(
    bytes: &[u8],
    sid_str: &str,
    required_mask: u32,
    grant_mask: u32,
) -> Result<DescriptorGrant, DescriptorError> {
    if bytes.len() < 20 || bytes[0] != 1 {
        return Err(DescriptorError::Invalid);
    }
    let control = read_u16(bytes, 2).ok_or(DescriptorError::Invalid)?;
    if control & SE_SELF_RELATIVE == 0 {
        return Err(DescriptorError::Invalid);
    }
    let target_sid = sid_bytes_from_string(sid_str).ok_or(DescriptorError::Invalid)?;
    let owner_offset = read_u32(bytes, 4).ok_or(DescriptorError::Invalid)? as usize;
    let group_offset = read_u32(bytes, 8).ok_or(DescriptorError::Invalid)? as usize;
    let sacl_offset = read_u32(bytes, 12).ok_or(DescriptorError::Invalid)? as usize;
    let dacl_offset = read_u32(bytes, 16).ok_or(DescriptorError::Invalid)? as usize;

    let (acl_revision, acl_sbz1, acl_sbz2, existing_aces) =
        if control & SE_DACL_PRESENT != 0 && dacl_offset != 0 {
            if dacl_offset + 8 > bytes.len() {
                return Err(DescriptorError::Invalid);
            }
            let revision = bytes[dacl_offset];
            let sbz1 = bytes[dacl_offset + 1];
            let acl_size =
                read_u16(bytes, dacl_offset + 2).ok_or(DescriptorError::Invalid)? as usize;
            let ace_count =
                read_u16(bytes, dacl_offset + 4).ok_or(DescriptorError::Invalid)? as usize;
            let sbz2 = read_u16(bytes, dacl_offset + 6).ok_or(DescriptorError::Invalid)?;
            if acl_size < 8 || dacl_offset + acl_size > bytes.len() {
                return Err(DescriptorError::Invalid);
            }
            let acl_end = dacl_offset + acl_size;
            let mut aces = Vec::with_capacity(ace_count);
            let mut position = dacl_offset + 8;
            for _ in 0..ace_count {
                if position + 4 > acl_end {
                    return Err(DescriptorError::Invalid);
                }
                let ace_size =
                    read_u16(bytes, position + 2).ok_or(DescriptorError::Invalid)? as usize;
                if ace_size < 4 || position + ace_size > acl_end {
                    return Err(DescriptorError::Invalid);
                }
                aces.push(&bytes[position..position + ace_size]);
                position += ace_size;
            }
            (revision, sbz1, sbz2, aces)
        } else {
            (2u8, 0u8, 0u16, Vec::new())
        };

    if existing_aces
        .iter()
        .any(|ace| allowed_ace_covers(ace, &target_sid, required_mask))
    {
        return Ok(DescriptorGrant {
            bytes: bytes.to_vec(),
            changed: false,
        });
    }

    let new_ace = allowed_ace_bytes(grant_mask, &target_sid).ok_or(DescriptorError::Invalid)?;
    let owner = read_component_sid(bytes, owner_offset)?;
    let group = read_component_sid(bytes, group_offset)?;
    let sacl = read_component_acl(bytes, sacl_offset)?;

    let acl_size = 8
        + existing_aces.iter().map(|ace| ace.len()).sum::<usize>()
        + new_ace.len();
    let acl_size_u16 = u16::try_from(acl_size).map_err(|_| DescriptorError::Invalid)?;
    let ace_count_u16 =
        u16::try_from(existing_aces.len() + 1).map_err(|_| DescriptorError::Invalid)?;
    let mut acl = Vec::with_capacity(acl_size);
    acl.push(acl_revision);
    acl.push(acl_sbz1);
    acl.extend_from_slice(&acl_size_u16.to_le_bytes());
    acl.extend_from_slice(&ace_count_u16.to_le_bytes());
    acl.extend_from_slice(&acl_sbz2.to_le_bytes());
    for ace in &existing_aces {
        acl.extend_from_slice(ace);
    }
    acl.extend_from_slice(&new_ace);

    let owner_off = if owner.is_empty() { 0usize } else { 20 };
    let group_off = if group.is_empty() {
        0usize
    } else {
        20 + owner.len()
    };
    let sacl_off = if sacl.is_empty() {
        0usize
    } else {
        20 + owner.len() + group.len()
    };
    let dacl_off = 20 + owner.len() + group.len() + sacl.len();
    let owner_off = u32::try_from(owner_off).map_err(|_| DescriptorError::Invalid)?;
    let group_off = u32::try_from(group_off).map_err(|_| DescriptorError::Invalid)?;
    let sacl_off = u32::try_from(sacl_off).map_err(|_| DescriptorError::Invalid)?;
    let dacl_off = u32::try_from(dacl_off).map_err(|_| DescriptorError::Invalid)?;

    let mut output = Vec::with_capacity(dacl_off as usize + acl.len());
    output.push(bytes[0]);
    output.push(bytes[1]);
    output.extend_from_slice(&(control | SE_DACL_PRESENT).to_le_bytes());
    output.extend_from_slice(&owner_off.to_le_bytes());
    output.extend_from_slice(&group_off.to_le_bytes());
    output.extend_from_slice(&sacl_off.to_le_bytes());
    output.extend_from_slice(&dacl_off.to_le_bytes());
    output.extend_from_slice(owner);
    output.extend_from_slice(group);
    output.extend_from_slice(sacl);
    output.extend_from_slice(&acl);
    Ok(DescriptorGrant {
        bytes: output,
        changed: true,
    })
}

// ===========================================================================
// Win32 registry helpers (HKLM, elevation required)
// ===========================================================================

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS,
    };
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_BINARY,
        REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegGetKeySecurity, RegOpenKeyExW,
        RegQueryInfoKeyW, RegQueryValueExW, RegSetKeySecurity, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    // READ_CONTROL | WRITE_DAC, enough to read and replace a key DACL.
    const READ_CONTROL_WRITE_DAC: REG_SAM_FLAGS = REG_SAM_FLAGS(0x0002_0000 | 0x0004_0000);

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_key(subkey: &str, access: REG_SAM_FLAGS) -> Option<HKEY> {
        let path = wide(subkey);
        let mut key = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(path.as_ptr()),
                None,
                access,
                &mut key,
            )
        };
        (status == ERROR_SUCCESS).then_some(key)
    }

    fn close_key(key: HKEY) {
        unsafe {
            let _ = RegCloseKey(key);
        }
    }

    pub fn key_exists(subkey: &str) -> bool {
        match open_key(subkey, KEY_READ) {
            Some(key) => {
                close_key(key);
                true
            }
            None => false,
        }
    }

    pub fn read_value(subkey: &str, name: &str) -> Option<(u32, Vec<u8>)> {
        let key = open_key(subkey, KEY_READ)?;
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
            if status != ERROR_SUCCESS {
                return None;
            }
            if size == 0 {
                return Some((value_type.0, Vec::new()));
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
            Some((value_type.0, buffer))
        })();
        close_key(key);
        result
    }

    pub fn read_string(subkey: &str, name: &str) -> Option<String> {
        let (value_type, bytes) = read_value(subkey, name)?;
        if value_type != REG_SZ.0 {
            return None;
        }
        let mut units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        Some(String::from_utf16_lossy(&units))
    }

    pub fn write_binary(subkey: &str, name: &str, data: &[u8]) -> bool {
        let Some(key) = open_key(subkey, KEY_SET_VALUE) else {
            return false;
        };
        let value_name = wide(name);
        let status = unsafe {
            RegSetValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_BINARY,
                Some(data),
            )
        };
        close_key(key);
        status == ERROR_SUCCESS
    }

    /// Creates the key if needed and writes a NUL-terminated `REG_SZ` value.
    pub fn write_string(subkey: &str, name: &str, value: &str) -> bool {
        let path = wide(subkey);
        let mut key = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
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
            return false;
        }
        let value_name = wide(name);
        let mut data = Vec::with_capacity(value.len() * 2 + 2);
        for unit in wide(value) {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        let status = unsafe {
            RegSetValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_SZ,
                Some(&data),
            )
        };
        close_key(key);
        status == ERROR_SUCCESS
    }

    pub fn delete_value(subkey: &str, name: &str) -> bool {
        let Some(key) = open_key(subkey, KEY_SET_VALUE) else {
            // Missing key means the value is already gone.
            return true;
        };
        let value_name = wide(name);
        let status = unsafe { RegDeleteValueW(key, PCWSTR(value_name.as_ptr())) };
        close_key(key);
        status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND
    }

    pub fn delete_key_if_empty(subkey: &str) -> bool {
        let Some(key) = open_key(subkey, KEY_READ) else {
            return true;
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
            return false;
        }
        if values != 0 || subkeys != 0 {
            return true;
        }
        let path = wide(subkey);
        let status = unsafe { RegDeleteKeyW(HKEY_LOCAL_MACHINE, PCWSTR(path.as_ptr())) };
        status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND
    }

    pub fn read_key_security_dacl(subkey: &str) -> Option<Vec<u8>> {
        let key = open_key(subkey, READ_CONTROL_WRITE_DAC)?;
        let result = (|| {
            let mut needed = 0u32;
            let status =
                unsafe { RegGetKeySecurity(key, DACL_SECURITY_INFORMATION, None, &mut needed) };
            if status != ERROR_INSUFFICIENT_BUFFER && status != ERROR_SUCCESS {
                return None;
            }
            if needed == 0 {
                return None;
            }
            let mut buffer = vec![0u8; needed as usize];
            let status = unsafe {
                RegGetKeySecurity(
                    key,
                    DACL_SECURITY_INFORMATION,
                    Some(PSECURITY_DESCRIPTOR(buffer.as_mut_ptr().cast())),
                    &mut needed,
                )
            };
            if status != ERROR_SUCCESS {
                return None;
            }
            buffer.truncate(needed as usize);
            Some(buffer)
        })();
        close_key(key);
        result
    }

    pub fn write_key_security_dacl(subkey: &str, descriptor: &[u8]) -> bool {
        let Some(key) = open_key(subkey, READ_CONTROL_WRITE_DAC) else {
            return false;
        };
        let status = unsafe {
            RegSetKeySecurity(
                key,
                DACL_SECURITY_INFORMATION,
                PSECURITY_DESCRIPTOR(descriptor.as_ptr() as *mut c_void),
            )
        };
        close_key(key);
        status == ERROR_SUCCESS
    }
}

// ===========================================================================
// Revocation and cleanup
// ===========================================================================

#[cfg(windows)]
fn revoke_acpi_access() -> bool {
    let Some(recorded) = win::read_string(HELPER_MACHINE_KEY, GRANTED_ACPI_SID_VALUE) else {
        return true;
    };
    if recorded.trim().is_empty() {
        return true;
    }
    let Some((value_type, existing)) = win::read_value(WMI_SECURITY_KEY, DATA_BLOCK_GUID) else {
        // No security descriptor: the C# code clears the stale record.
        return win::delete_value(HELPER_MACHINE_KEY, GRANTED_ACPI_SID_VALUE);
    };
    if value_type != windows::Win32::System::Registry::REG_BINARY.0 || existing.is_empty() {
        return win::delete_value(HELPER_MACHINE_KEY, GRANTED_ACPI_SID_VALUE);
    }
    match remove_aces_from_security_descriptor(&existing, &recorded, RevokePolicy::Acpi) {
        Ok(edit) => {
            if edit.removed > 0
                && !win::write_binary(WMI_SECURITY_KEY, DATA_BLOCK_GUID, &edit.bytes)
            {
                log::error("Could not write the ACPI-WMI security descriptor during cleanup");
                return false;
            }
            if !win::delete_value(HELPER_MACHINE_KEY, GRANTED_ACPI_SID_VALUE) {
                log::error("Could not clear the recorded ACPI SID during cleanup");
                return false;
            }
            true
        }
        Err(DescriptorError::NoDacl) => {
            // C# leaves the recorded SID when the descriptor has no DACL.
            true
        }
        Err(DescriptorError::Invalid) => {
            // Keeping the record is safer than clearing it on a descriptor we could not parse.
            log::error("Could not parse the ACPI-WMI security descriptor during cleanup");
            true
        }
    }
}

#[cfg(not(windows))]
fn revoke_acpi_access() -> bool {
    true
}

#[cfg(windows)]
fn revoke_camera_access() -> bool {
    let Some(recorded) = win::read_string(HELPER_MACHINE_KEY, GRANTED_CAMERA_SID_VALUE) else {
        return true;
    };
    if recorded.trim().is_empty() {
        return true;
    }
    let key_existed = win::key_exists(CAMERA_SETTINGS_KEY);
    let Some(descriptor) = win::read_key_security_dacl(CAMERA_SETTINGS_KEY) else {
        if key_existed {
            log::error("Could not read the camera settings security descriptor during cleanup");
            return false;
        }
        // Key absent: the driver is not installed; clear the stale record like C#.
        return win::delete_value(HELPER_MACHINE_KEY, GRANTED_CAMERA_SID_VALUE);
    };
    match remove_aces_from_security_descriptor(&descriptor, &recorded, RevokePolicy::Camera) {
        Ok(edit) => {
            if edit.removed > 0 && !win::write_key_security_dacl(CAMERA_SETTINGS_KEY, &edit.bytes) {
                log::error(
                    "Could not write the camera settings security descriptor during cleanup",
                );
                return false;
            }
            if !win::delete_value(HELPER_MACHINE_KEY, GRANTED_CAMERA_SID_VALUE) {
                log::error("Could not clear the recorded camera SID during cleanup");
                return false;
            }
            true
        }
        Err(DescriptorError::NoDacl) => {
            if !win::delete_value(HELPER_MACHINE_KEY, GRANTED_CAMERA_SID_VALUE) {
                log::error("Could not clear the recorded camera SID during cleanup");
                return false;
            }
            true
        }
        Err(DescriptorError::Invalid) => {
            log::error("Could not parse the camera settings security descriptor during cleanup");
            true
        }
    }
}

#[cfg(not(windows))]
fn revoke_camera_access() -> bool {
    true
}

// ===========================================================================
// Grants
// ===========================================================================

#[cfg(windows)]
fn grant_acpi_ace_on_default(sid: &str) -> Option<DescriptorGrant> {
    let descriptor = default_acpi_security_descriptor()?;
    add_ace_to_security_descriptor(&descriptor, sid, ACPI_GRANT_MASK, ACPI_GRANT_MASK).ok()
}

/// Grants the current user the camera switch value rights on
/// `HKLM\SOFTWARE\HONOR\ASvidDMFT\Settings` (`--grant-camera-access`). Requires
/// elevation. Returns false when the driver key is absent or the ACL cannot be
/// updated; records the SID only after the ACL write succeeds.
#[cfg(windows)]
pub fn grant_camera_access() -> bool {
    if !win::key_exists(CAMERA_SETTINGS_KEY) {
        log::error("The camera switch is not supported by this driver.");
        return false;
    }
    let Some(sid) = shell::current_user_sid() else {
        log::error("Could not determine the current user SID for the camera grant");
        return false;
    };
    let Some(descriptor) = win::read_key_security_dacl(CAMERA_SETTINGS_KEY) else {
        log::error("Could not read the camera settings security descriptor");
        return false;
    };
    let edit = match add_ace_to_security_descriptor(
        &descriptor,
        &sid,
        CAMERA_GRANT_MASK,
        CAMERA_GRANT_MASK,
    ) {
        Ok(edit) => edit,
        Err(_) => {
            log::error("Could not parse the camera settings security descriptor");
            return false;
        }
    };
    if !edit.changed {
        return true;
    }
    if !win::write_key_security_dacl(CAMERA_SETTINGS_KEY, &edit.bytes) {
        log::error("Could not write the camera settings security descriptor");
        return false;
    }
    if !win::write_string(HELPER_MACHINE_KEY, GRANTED_CAMERA_SID_VALUE, &sid) {
        log::error("Could not record the granted camera SID");
    }
    true
}

#[cfg(not(windows))]
pub fn grant_camera_access() -> bool {
    true
}

/// Grants the current user the ACPI-WMI data block permissions
/// (`--grant-brightness-access`). Falls back to the C# default descriptor when
/// the stored security value is missing or unparseable. Records the SID only
/// after the descriptor write succeeds.
#[cfg(windows)]
pub fn grant_acpi_access() -> bool {
    let Some(sid) = shell::current_user_sid() else {
        log::error("Could not determine the current user SID for the ACPI grant");
        return false;
    };
    let existing = win::read_value(WMI_SECURITY_KEY, DATA_BLOCK_GUID).and_then(
        |(value_type, bytes)| {
            if value_type == windows::Win32::System::Registry::REG_BINARY.0 && !bytes.is_empty() {
                Some(bytes)
            } else {
                None
            }
        },
    );
    let edit = match existing {
        Some(bytes) => match add_ace_to_security_descriptor(
            &bytes,
            &sid,
            ACPI_GRANT_MASK,
            ACPI_GRANT_MASK,
        ) {
            Ok(edit) => edit,
            Err(_) => match grant_acpi_ace_on_default(&sid) {
                Some(edit) => edit,
                None => {
                    log::error("Could not prepare the ACPI-WMI security descriptor");
                    return false;
                }
            },
        },
        None => match grant_acpi_ace_on_default(&sid) {
            Some(edit) => edit,
            None => {
                log::error("Could not prepare the ACPI-WMI security descriptor");
                return false;
            }
        },
    };
    if !edit.changed {
        return true;
    }
    if !win::write_binary(WMI_SECURITY_KEY, DATA_BLOCK_GUID, &edit.bytes) {
        log::error("Could not write the ACPI-WMI security descriptor");
        return false;
    }
    if !win::write_string(HELPER_MACHINE_KEY, GRANTED_ACPI_SID_VALUE, &sid) {
        log::error("Could not record the granted ACPI SID");
    }
    true
}

#[cfg(not(windows))]
pub fn grant_acpi_access() -> bool {
    true
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    (metadata.file_attributes() & 0x400) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Removes driver-transfer result files, the elevated staging directory and an
/// empty `%ProgramData%\HonorMagicBookHelper` left by this application.
fn cleanup_program_data() -> bool {
    let directory = shell::program_data_dir();
    if !directory.exists() {
        return true;
    }
    let metadata = match fs::symlink_metadata(&directory) {
        Ok(metadata) => metadata,
        Err(_) => return false,
    };
    if is_reparse_point(&metadata) {
        log::error(&format!(
            "Refusing to clean driver transfer state through a reparse point: {}",
            directory.display()
        ));
        return false;
    }
    let mut ok = true;
    let staging = directory.join("Staging");
    if staging.exists() {
        if let Err(error) = fs::remove_dir_all(&staging) {
            log::error(&format!(
                "Could not remove driver staging directory {}: {error}",
                staging.display()
            ));
            ok = false;
        }
    }
    match fs::read_dir(&directory) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let is_result = name.starts_with("driver-transfer") && name.ends_with(".json");
                let is_lock = name == "driver-transfer.lock";
                if is_result || is_lock {
                    if let Err(error) = fs::remove_file(entry.path()) {
                        log::error(&format!(
                            "Could not remove driver transfer file {}: {error}",
                            entry.path().display()
                        ));
                        ok = false;
                    }
                }
            }
        }
        Err(error) => {
            log::error(&format!(
                "Could not enumerate program data directory {}: {error}",
                directory.display()
            ));
            ok = false;
        }
    }
    if ok {
        if let Ok(mut entries) = fs::read_dir(&directory) {
            if entries.next().is_none() {
                if let Err(error) = fs::remove_dir(&directory) {
                    log::error(&format!(
                        "Could not remove empty program data directory {}: {error}",
                        directory.display()
                    ));
                    ok = false;
                }
            }
        }
    }
    ok
}

#[cfg(windows)]
fn delete_helper_machine_key_if_empty() -> bool {
    win::delete_key_if_empty(HELPER_MACHINE_KEY)
}

#[cfg(not(windows))]
fn delete_helper_machine_key_if_empty() -> bool {
    true
}

/// Revokes the HKLM grants/records this application created, re-enables a
/// touchscreen controller it disabled and cleans its ProgramData transfer state.
///
/// Requires elevation. Does not touch the hardware charge limit, HONOR services,
/// the camera driver key itself or any user files. Returns `true` when every
/// cleanup step succeeded.
pub fn cleanup_privileged_state() -> bool {
    let mut ok = true;
    if !revoke_acpi_access() {
        ok = false;
    }
    if !revoke_camera_access() {
        ok = false;
    }
    if !honor_devices::input::TouchscreenController::cleanup_machine_state() {
        log::error("Could not clean up touchscreen controller state during uninstall");
        ok = false;
    }
    if !delete_helper_machine_key_if_empty() {
        log::error("Could not remove the empty HKLM helper key during uninstall");
        ok = false;
    }
    if !cleanup_program_data() {
        ok = false;
    }
    if ok {
        log::info("Privileged machine state cleaned up");
    }
    ok
}

/// `--remove-privileged-task`: refuses while a hardware command is pending,
/// removes the scheduled task through the platform layer and then cleans the
/// machine state. Exit codes match the C# build: 0 success, 2 failure, 3 busy.
pub fn remove_privileged_task_exit_code() -> i32 {
    if privileged::is_command_pending(true) {
        log::info("Refusing elevated uninstall cleanup while work is still active");
        return BUSY_EXIT_CODE;
    }
    match privileged::remove_registered() {
        Ok(()) => {}
        Err(error) => {
            log::error(&format!("Could not remove the privileged task: {error}"));
            return 2;
        }
    }
    if cleanup_privileged_state() {
        0
    } else {
        log::error("Privileged state cleanup did not complete");
        2
    }
}

/// `--uninstall-privileged-tasks`: removes the task and revokes the machine
/// state best-effort. Exit code 0 on success, 1 on any failure.
pub fn uninstall_privileged_tasks_exit_code() -> i32 {
    match privileged::remove_registered() {
        Ok(()) => {}
        Err(error) => {
            log::error(&format!("Could not remove the privileged task: {error}"));
            return 1;
        }
    }
    if cleanup_privileged_state() {
        0
    } else {
        log::error("Privileged state cleanup did not complete");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid_bytes(subauths: &[u32]) -> Vec<u8> {
        let mut output = vec![1, subauths.len() as u8, 0, 0, 0, 0, 0, 5];
        for sub in subauths {
            output.extend_from_slice(&sub.to_le_bytes());
        }
        output
    }

    fn allowed_ace(mask: u32, sid: &[u8]) -> Vec<u8> {
        let size = 8 + sid.len();
        let mut output = Vec::with_capacity(size);
        output.push(0);
        output.push(0);
        output.extend_from_slice(&(size as u16).to_le_bytes());
        output.extend_from_slice(&mask.to_le_bytes());
        output.extend_from_slice(sid);
        output
    }

    fn allowed_ace_with_flags(mask: u32, flags: u8, sid: &[u8]) -> Vec<u8> {
        let mut output = allowed_ace(mask, sid);
        output[1] = flags;
        output
    }

    fn build_descriptor(aces: &[Vec<u8>]) -> Vec<u8> {
        let owner = sid_bytes(&[32, 544]);
        let group = sid_bytes(&[32, 544]);
        let acl_size = 8 + aces.iter().map(Vec::len).sum::<usize>();
        let mut acl = Vec::with_capacity(acl_size);
        acl.push(2);
        acl.push(0);
        acl.extend_from_slice(&(acl_size as u16).to_le_bytes());
        acl.extend_from_slice(&(aces.len() as u16).to_le_bytes());
        acl.extend_from_slice(&0u16.to_le_bytes());
        for ace in aces {
            acl.extend_from_slice(ace);
        }
        let owner_offset = 20u32;
        let group_offset = owner_offset + owner.len() as u32;
        let dacl_offset = group_offset + group.len() as u32;
        let mut output = Vec::new();
        output.push(1);
        output.push(0);
        output.extend_from_slice(&(SE_SELF_RELATIVE | SE_DACL_PRESENT).to_le_bytes());
        output.extend_from_slice(&owner_offset.to_le_bytes());
        output.extend_from_slice(&group_offset.to_le_bytes());
        output.extend_from_slice(&0u32.to_le_bytes());
        output.extend_from_slice(&dacl_offset.to_le_bytes());
        output.extend_from_slice(&owner);
        output.extend_from_slice(&group);
        output.extend_from_slice(&acl);
        output
    }

    fn parse_descriptor_aces(bytes: &[u8]) -> (u16, Vec<Vec<u8>>) {
        assert!(bytes.len() >= 20);
        assert_eq!(bytes[0], 1);
        let control = read_u16(bytes, 2).unwrap();
        let dacl = read_u32(bytes, 16).unwrap() as usize;
        let acl_size = read_u16(bytes, dacl + 2).unwrap() as usize;
        let count = read_u16(bytes, dacl + 4).unwrap() as usize;
        assert!(dacl + acl_size <= bytes.len());
        let mut aces = Vec::new();
        let mut position = dacl + 8;
        for _ in 0..count {
            let size = read_u16(bytes, position + 2).unwrap() as usize;
            aces.push(bytes[position..position + size].to_vec());
            position += size;
        }
        (control, aces)
    }

    const SYSTEM_SID: &str = "S-1-5-18";
    // S-1-5-21-1111111111-2222222222-3333333333-1001
    fn user_sid() -> String {
        "S-1-5-21-1111111111-2222222222-3333333333-1001".to_string()
    }

    fn user_sid_bytes() -> Vec<u8> {
        sid_bytes(&[21, 1_111_111_111, 2_222_222_222, 3_333_333_333, 1001])
    }

    #[test]
    fn sid_string_formatting() {
        assert_eq!(
            sid_to_string(&sid_bytes(&[18])).as_deref(),
            Some(SYSTEM_SID)
        );
        assert_eq!(
            sid_to_string(&user_sid_bytes()).as_deref(),
            Some(user_sid().as_str())
        );
        assert_eq!(sid_to_string(&[1, 0]), None);
        assert_eq!(sid_to_string(&[]), None);
    }

    #[test]
    fn recorded_ace_selection_is_case_insensitive_and_requires_both() {
        assert!(should_revoke_recorded_ace(
            Some("S-1-5-21-1"),
            Some("s-1-5-21-1")
        ));
        assert!(!should_revoke_recorded_ace(Some("S-1-5-21-1"), None));
        assert!(!should_revoke_recorded_ace(None, Some("S-1-5-21-1")));
        assert!(!should_revoke_recorded_ace(Some(""), Some("")));
        assert!(!should_revoke_recorded_ace(
            Some("S-1-5-21-1"),
            Some("S-1-5-21-2")
        ));
    }

    #[test]
    fn acpi_revoke_removes_only_recorded_mask_flags_and_sid() {
        let user = user_sid();
        let descriptor = build_descriptor(&[
            allowed_ace(0x001F_FFFF, &sid_bytes(&[18])),
            allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
            allowed_ace(ACPI_GRANT_MASK, &user_sid_bytes()),
            // Same SID but a different mask is not ours to remove.
            allowed_ace(0x000F_0000, &user_sid_bytes()),
            // Inherited ACE is not ours.
            allowed_ace_with_flags(ACPI_GRANT_MASK, 0x10, &user_sid_bytes()),
        ]);
        let edit = remove_aces_from_security_descriptor(&descriptor, &user, RevokePolicy::Acpi)
            .expect("descriptor should parse");
        assert_eq!(edit.removed, 1);
        let (control, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(control & SE_SELF_RELATIVE, SE_SELF_RELATIVE);
        assert_eq!(aces.len(), 4);
        assert!(
            aces.iter()
                .any(|ace| sid_to_string(&ace[8..]).as_deref() == Some(SYSTEM_SID))
        );
        assert!(
            aces.iter()
                .any(|ace| { sid_to_string(&ace[8..]).as_deref() == Some("S-1-5-32-544") })
        );
        // The different-mask ACE remains.
        assert!(aces.iter().any(|ace| {
            u32::from_le_bytes([ace[4], ace[5], ace[6], ace[7]]) == 0x000F_0000
                && sid_to_string(&ace[8..]).as_deref() == Some(user.as_str())
        }));
        // Second pass is a no-op.
        let second = remove_aces_from_security_descriptor(&edit.bytes, &user, RevokePolicy::Acpi)
            .expect("rebuilt descriptor should parse");
        assert_eq!(second.removed, 0);
        assert_eq!(second.bytes, edit.bytes);
    }

    #[test]
    fn camera_revoke_removes_query_set_value_ace_only() {
        let user = user_sid();
        let descriptor = build_descriptor(&[
            allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
            allowed_ace(CAMERA_GRANT_MASK, &user_sid_bytes()),
            allowed_ace(0x001F_FFFF, &user_sid_bytes()),
        ]);
        let edit = remove_aces_from_security_descriptor(&descriptor, &user, RevokePolicy::Camera)
            .expect("descriptor should parse");
        assert_eq!(edit.removed, 1);
        let (_, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(aces.len(), 2);
        assert!(aces.iter().any(|ace| {
            u32::from_le_bytes([ace[4], ace[5], ace[6], ace[7]]) == 0x001F_FFFF
                && sid_to_string(&ace[8..]).as_deref() == Some(user.as_str())
        }));
    }

    #[test]
    fn revoke_handles_missing_and_malformed_descriptors() {
        assert_eq!(
            remove_aces_from_security_descriptor(&[], SYSTEM_SID, RevokePolicy::Acpi),
            Err(DescriptorError::Invalid)
        );
        // SE_SELF_RELATIVE clear.
        let mut bad = build_descriptor(&[]);
        let control = read_u16(&bad, 2).unwrap() & !SE_SELF_RELATIVE;
        bad[2..4].copy_from_slice(&control.to_le_bytes());
        assert_eq!(
            remove_aces_from_security_descriptor(&bad, SYSTEM_SID, RevokePolicy::Acpi),
            Err(DescriptorError::Invalid)
        );
        // DACL not present.
        let mut no_dacl = build_descriptor(&[]);
        let control = read_u16(&no_dacl, 2).unwrap() & !SE_DACL_PRESENT;
        no_dacl[2..4].copy_from_slice(&control.to_le_bytes());
        assert_eq!(
            remove_aces_from_security_descriptor(&no_dacl, SYSTEM_SID, RevokePolicy::Acpi),
            Err(DescriptorError::NoDacl)
        );
        // ACE size runs past the ACL end.
        let mut broken = build_descriptor(&[allowed_ace(ACPI_GRANT_MASK, &user_sid_bytes())]);
        let dacl = read_u32(&broken, 16).unwrap() as usize;
        let ace_size = read_u16(&broken, dacl + 8 + 2).unwrap();
        broken[dacl + 8 + 2..dacl + 8 + 4].copy_from_slice(&(ace_size + 4).to_le_bytes());
        assert_eq!(
            remove_aces_from_security_descriptor(&broken, &user_sid(), RevokePolicy::Acpi),
            Err(DescriptorError::Invalid)
        );
    }

    #[test]
    fn descriptor_without_owner_group_still_round_trips() {
        let user = user_sid();
        let ace = allowed_ace(ACPI_GRANT_MASK, &user_sid_bytes());
        let acl_size = 8 + ace.len();
        let mut acl = Vec::new();
        acl.push(2);
        acl.push(0);
        acl.extend_from_slice(&(acl_size as u16).to_le_bytes());
        acl.extend_from_slice(&1u16.to_le_bytes());
        acl.extend_from_slice(&0u16.to_le_bytes());
        acl.extend_from_slice(&ace);
        let mut descriptor = Vec::new();
        descriptor.push(1);
        descriptor.push(0);
        descriptor.extend_from_slice(&(SE_SELF_RELATIVE | SE_DACL_PRESENT).to_le_bytes());
        descriptor.extend_from_slice(&0u32.to_le_bytes());
        descriptor.extend_from_slice(&0u32.to_le_bytes());
        descriptor.extend_from_slice(&0u32.to_le_bytes());
        descriptor.extend_from_slice(&20u32.to_le_bytes());
        descriptor.extend_from_slice(&acl);

        let edit = remove_aces_from_security_descriptor(&descriptor, &user, RevokePolicy::Acpi)
            .expect("descriptor should parse");
        assert_eq!(edit.removed, 1);
        let (_, aces) = parse_descriptor_aces(&edit.bytes);
        assert!(aces.is_empty());
        assert_eq!(edit.bytes.len(), 20 + 8);
    }

    #[test]
    fn sid_bytes_from_string_round_trips_and_rejects_malformed() {
        assert_eq!(
            sid_bytes_from_string("S-1-5-18"),
            Some(sid_bytes(&[18]))
        );
        assert_eq!(
            sid_bytes_from_string("s-1-5-32-544"),
            Some(sid_bytes(&[32, 544]))
        );
        assert_eq!(
            sid_bytes_from_string(&user_sid()),
            Some(user_sid_bytes())
        );
        assert_eq!(
            sid_bytes_from_string("  S-1-5-18  "),
            Some(sid_bytes(&[18]))
        );
        // The 6-byte authority is big-endian: max 48-bit value keeps all bytes.
        let high = sid_bytes_from_string("S-1-281474976710655-1").expect("max authority");
        assert_eq!(high, vec![1, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0]);
        assert_eq!(
            sid_to_string(&high).as_deref(),
            Some("S-1-281474976710655-1")
        );

        for malformed in [
            "",
            "S",
            "S-1",
            "S-1-5",
            "S-2-5-18",
            "S-1-5-x",
            "S-1-5-18-",
            "X-1-5-18",
            "S-1-281474976710656-1",
            "S-1-5-4294967296",
            "S-1--5",
            "S-1-5--1",
        ] {
            assert_eq!(sid_bytes_from_string(malformed), None, "{malformed}");
        }
    }

    fn build_descriptor_with_sacl(aces: &[Vec<u8>], sacl: &[u8]) -> Vec<u8> {
        let owner = sid_bytes(&[32, 544]);
        let group = sid_bytes(&[32, 544]);
        let acl_size = 8 + aces.iter().map(Vec::len).sum::<usize>();
        let mut acl = Vec::with_capacity(acl_size);
        acl.push(2);
        acl.push(0);
        acl.extend_from_slice(&(acl_size as u16).to_le_bytes());
        acl.extend_from_slice(&(aces.len() as u16).to_le_bytes());
        acl.extend_from_slice(&0u16.to_le_bytes());
        for ace in aces {
            acl.extend_from_slice(ace);
        }
        let owner_offset = 20u32;
        let group_offset = owner_offset + owner.len() as u32;
        let sacl_offset = if sacl.is_empty() {
            0
        } else {
            group_offset + group.len() as u32
        };
        let dacl_offset = group_offset + group.len() as u32 + sacl.len() as u32;
        let mut output = Vec::new();
        output.push(1);
        output.push(0);
        let mut control = SE_SELF_RELATIVE | SE_DACL_PRESENT;
        if !sacl.is_empty() {
            control |= 0x0010; // SE_SACL_PRESENT
        }
        output.extend_from_slice(&control.to_le_bytes());
        output.extend_from_slice(&owner_offset.to_le_bytes());
        output.extend_from_slice(&group_offset.to_le_bytes());
        output.extend_from_slice(&sacl_offset.to_le_bytes());
        output.extend_from_slice(&dacl_offset.to_le_bytes());
        output.extend_from_slice(&owner);
        output.extend_from_slice(&group);
        output.extend_from_slice(sacl);
        output.extend_from_slice(&acl);
        output
    }

    #[test]
    fn add_ace_appends_and_preserves_owner_group_sacl_and_existing_aces() {
        let user = user_sid();
        let existing = vec![
            allowed_ace(0x001F_FFFF, &sid_bytes(&[18])),
            allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
            allowed_ace(0x000F_0000, &sid_bytes(&[21, 1, 2, 3, 4])),
        ];
        let sacl = [2u8, 0, 8, 0, 0, 0, 0, 0];
        let descriptor = build_descriptor_with_sacl(&existing, &sacl);
        let edit = add_ace_to_security_descriptor(
            &descriptor,
            &user,
            CAMERA_GRANT_MASK,
            CAMERA_GRANT_MASK,
        )
        .expect("descriptor should parse");
        assert!(edit.changed);
        let (control, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(control & SE_SELF_RELATIVE, SE_SELF_RELATIVE);
        assert_eq!(control & SE_DACL_PRESENT, SE_DACL_PRESENT);
        assert_eq!(aces.len(), existing.len() + 1);
        for (index, ace) in existing.iter().enumerate() {
            assert_eq!(&aces[index], ace);
        }
        assert_eq!(
            aces.last(),
            Some(&allowed_ace(CAMERA_GRANT_MASK, &user_sid_bytes()))
        );
        // Owner and group keep the original BA SID.
        let owner_offset = read_u32(&edit.bytes, 4).expect("owner offset") as usize;
        let group_offset = read_u32(&edit.bytes, 8).expect("group offset") as usize;
        let owner_len = sid_length(&edit.bytes, owner_offset).expect("owner SID");
        let group_len = sid_length(&edit.bytes, group_offset).expect("group SID");
        assert_eq!(
            sid_to_string(&edit.bytes[owner_offset..owner_offset + owner_len]).as_deref(),
            Some("S-1-5-32-544")
        );
        assert_eq!(
            sid_to_string(&edit.bytes[group_offset..group_offset + group_len]).as_deref(),
            Some("S-1-5-32-544")
        );
        // The SACL bytes survived unchanged.
        let sacl_offset = read_u32(&edit.bytes, 12).expect("sacl offset") as usize;
        let sacl_size = read_u16(&edit.bytes, sacl_offset + 2).expect("sacl size") as usize;
        assert_eq!(&edit.bytes[sacl_offset..sacl_offset + sacl_size], &sacl);
    }

    #[test]
    fn add_ace_is_idempotent_only_when_an_explicit_ace_covers_the_mask() {
        let user = user_sid();
        let descriptor = build_descriptor(&[
            allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
            allowed_ace(CAMERA_GRANT_MASK, &user_sid_bytes()),
        ]);
        let first =
            add_ace_to_security_descriptor(&descriptor, &user, CAMERA_GRANT_MASK, CAMERA_GRANT_MASK)
                .expect("descriptor should parse");
        assert!(!first.changed);
        assert_eq!(first.bytes, descriptor);

        // A superset mask covers the required rights too.
        let superset = build_descriptor(&[allowed_ace(0x7, &user_sid_bytes())]);
        let covered =
            add_ace_to_security_descriptor(&superset, &user, CAMERA_GRANT_MASK, CAMERA_GRANT_MASK)
                .expect("descriptor should parse");
        assert!(!covered.changed);
        assert_eq!(covered.bytes, superset);

        // The same SID with a narrower mask is preserved and a new ACE is appended.
        let narrower = build_descriptor(&[
            allowed_ace(0x1, &user_sid_bytes()),
            allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
        ]);
        let edit =
            add_ace_to_security_descriptor(&narrower, &user, CAMERA_GRANT_MASK, CAMERA_GRANT_MASK)
                .expect("descriptor should parse");
        assert!(edit.changed);
        let (_, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(aces.len(), 3);
        assert_eq!(aces[0], allowed_ace(0x1, &user_sid_bytes()));
        assert_eq!(aces[1], allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])));
        assert_eq!(aces[2], allowed_ace(CAMERA_GRANT_MASK, &user_sid_bytes()));

        // An inherited ACE does not count as the explicit grant we own.
        let inherited = build_descriptor(&[allowed_ace_with_flags(
            CAMERA_GRANT_MASK,
            0x10,
            &user_sid_bytes(),
        )]);
        let edit =
            add_ace_to_security_descriptor(&inherited, &user, CAMERA_GRANT_MASK, CAMERA_GRANT_MASK)
                .expect("descriptor should parse");
        assert!(edit.changed);
        let (_, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(aces.len(), 2);
        assert_eq!(aces[0][1], 0x10);
        assert_eq!(aces[1], allowed_ace(CAMERA_GRANT_MASK, &user_sid_bytes()));
    }

    #[test]
    fn add_ace_handles_missing_dacl_and_rejects_malformed_input() {
        assert_eq!(
            add_ace_to_security_descriptor(&[], SYSTEM_SID, 1, 1),
            Err(DescriptorError::Invalid)
        );
        assert_eq!(
            add_ace_to_security_descriptor(
                &build_descriptor(&[]),
                "not-a-sid",
                1,
                1
            ),
            Err(DescriptorError::Invalid)
        );
        let mut bad = build_descriptor(&[]);
        let control = read_u16(&bad, 2).unwrap() & !SE_SELF_RELATIVE;
        bad[2..4].copy_from_slice(&control.to_le_bytes());
        assert_eq!(
            add_ace_to_security_descriptor(&bad, SYSTEM_SID, 1, 1),
            Err(DescriptorError::Invalid)
        );
        let mut broken = build_descriptor(&[allowed_ace(1, &user_sid_bytes())]);
        let dacl = read_u32(&broken, 16).unwrap() as usize;
        let ace_size = read_u16(&broken, dacl + 8 + 2).unwrap();
        broken[dacl + 8 + 2..dacl + 8 + 4].copy_from_slice(&(ace_size + 4).to_le_bytes());
        assert_eq!(
            add_ace_to_security_descriptor(&broken, &user_sid(), 1, 1),
            Err(DescriptorError::Invalid)
        );

        // No DACL present: a new ACL with only the user ACE is created.
        let mut no_dacl = Vec::new();
        no_dacl.push(1);
        no_dacl.push(0);
        no_dacl.extend_from_slice(&SE_SELF_RELATIVE.to_le_bytes());
        for _ in 0..4 {
            no_dacl.extend_from_slice(&0u32.to_le_bytes());
        }
        let edit = add_ace_to_security_descriptor(
            &no_dacl,
            &user_sid(),
            CAMERA_GRANT_MASK,
            CAMERA_GRANT_MASK,
        )
        .expect("missing DACL should be created");
        assert!(edit.changed);
        let (control, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(control & SE_DACL_PRESENT, SE_DACL_PRESENT);
        assert_eq!(aces, vec![allowed_ace(CAMERA_GRANT_MASK, &user_sid_bytes())]);
    }

    #[test]
    fn default_acpi_descriptor_matches_csharp_sddl_and_accepts_grant() {
        let descriptor = default_acpi_security_descriptor().expect("default descriptor");
        assert_eq!(descriptor.len(), 104);
        let owner_offset = read_u32(&descriptor, 4).unwrap() as usize;
        let group_offset = read_u32(&descriptor, 8).unwrap() as usize;
        let owner_len = sid_length(&descriptor, owner_offset).unwrap();
        let group_len = sid_length(&descriptor, group_offset).unwrap();
        assert_eq!(
            sid_to_string(&descriptor[owner_offset..owner_offset + owner_len]).as_deref(),
            Some("S-1-5-32-544")
        );
        assert_eq!(
            sid_to_string(&descriptor[group_offset..group_offset + group_len]).as_deref(),
            Some("S-1-5-32-544")
        );
        let (control, aces) = parse_descriptor_aces(&descriptor);
        assert_eq!(control, SE_SELF_RELATIVE | SE_DACL_PRESENT);
        assert_eq!(
            aces,
            vec![
                allowed_ace(0x001F_FFFF, &sid_bytes(&[18])),
                allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
            ]
        );

        let user = user_sid();
        let edit = add_ace_to_security_descriptor(
            &descriptor,
            &user,
            ACPI_GRANT_MASK,
            ACPI_GRANT_MASK,
        )
        .expect("default descriptor should parse");
        assert!(edit.changed);
        let (_, aces) = parse_descriptor_aces(&edit.bytes);
        assert_eq!(
            aces,
            vec![
                allowed_ace(0x001F_FFFF, &sid_bytes(&[18])),
                allowed_ace(0x001F_FFFF, &sid_bytes(&[32, 544])),
                allowed_ace(ACPI_GRANT_MASK, &user_sid_bytes()),
            ]
        );
        let second = add_ace_to_security_descriptor(
            &edit.bytes,
            &user,
            ACPI_GRANT_MASK,
            ACPI_GRANT_MASK,
        )
        .expect("rebuilt descriptor should parse");
        assert!(!second.changed);
        assert_eq!(second.bytes, edit.bytes);
        let revoked =
            remove_aces_from_security_descriptor(&edit.bytes, &user, RevokePolicy::Acpi)
                .expect("granted descriptor should parse");
        assert_eq!(revoked.removed, 1);
        assert_eq!(revoked.bytes, descriptor);
    }
}

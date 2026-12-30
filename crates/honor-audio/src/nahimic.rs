//! Nahimic APO4 speaker presets, ported from `Hardware/NahimicAudio.cs`.
//!
//! Reading and availability checks use the registry key
//! `HKLM\SOFTWARE\Nahimic\NahimicAPO4\A-Volute.Nahimic\NahimicSettings\Applications\Default`.
//! Writing prefers the `NSControl` dual COM interface from `NahimicAPO4API.dll`
//! (`CNSApplication::SetProfile` refreshes active streams and emits the
//! `ApplicationChanged` notification in one step) and falls back to writing
//! `ProfileId` plus best-effort `NotificationClients\*\ApplicationChanged`
//! timestamp values.
//!
//! # Unsafe boundary
//!
//! Vendors only ship the COM type library, not Rust bindings. The raw dual
//! vtable wrappers below mirror the declaration order of the C# interfaces:
//! seven `IDispatch` slots (`IUnknown` 3 + `IDispatch` 4) precede the first
//! declared method. Vtable slot offsets are asserted in unit tests. All the
//! `unsafe` calls are confined to this module and exposed through safe typed
//! functions.

use std::ffi::c_void;
use std::ptr;

use windows::core::{BSTR, GUID, HRESULT};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};

use crate::core_audio::ComApartment;
use crate::registry::RegKey;
use crate::AudioProfile;

const KEY_PATH: &str =
    r"SOFTWARE\Nahimic\NahimicAPO4\A-Volute.Nahimic\NahimicSettings\Applications\Default";
const NOTIFICATION_CLIENTS_PATH: &str = r"SOFTWARE\Nahimic\NahimicAPO4\A-Volute.Nahimic\NahimicSettings\NotificationClients";
const PRODUCT_ID: &str = "A-Volute.Nahimic";
const VALUE_NAME: &str = "ProfileId";
const APP_ID_VALUE_NAME: &str = "AppId";

const NS_CONTROL_CLSID: GUID = GUID::from_u128(0x7e4ef2c1_2862_11e9_b56e_0800200c9a66);
const NS_CONTROL_IID: GUID = GUID::from_u128(0x7e4ef2c0_2862_11e9_b56e_0800200c9a66);
const CLSCTX_INPROC_LOCAL_SERVER: u32 = 1 | 4;

pub const SMART_PROFILE_ID: &str = "{8AC497F0-3975-4018-A9EF-B08CF31379BD}";
pub const MOVIE_PROFILE_ID: &str = "{77F15D11-D6B9-11E7-8F1A-0800200C9A66}";
pub const MUSIC_PROFILE_ID: &str = "{77F15D10-D6B9-11E7-8F1A-0800200C9A66}";
pub const GAME_PROFILE_ID: &str = "{77F18421-D6B9-11E7-8F1A-0800200C9A66}";
pub const CALL_PROFILE_ID: &str = "{77F18420-D6B9-11E7-8F1A-0800200C9A66}";

const SMART_PROFILE_GUID: GUID = GUID::from_u128(0x8ac497f0_3975_4018_a9ef_b08cf31379bd);
const MOVIE_PROFILE_GUID: GUID = GUID::from_u128(0x77f15d11_d6b9_11e7_8f1a_0800200c9a66);
const MUSIC_PROFILE_GUID: GUID = GUID::from_u128(0x77f15d10_d6b9_11e7_8f1a_0800200c9a66);
const GAME_PROFILE_GUID: GUID = GUID::from_u128(0x77f18421_d6b9_11e7_8f1a_0800200c9a66);
const CALL_PROFILE_GUID: GUID = GUID::from_u128(0x77f18420_d6b9_11e7_8f1a_0800200c9a66);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NahimicWriteError {
    #[error("Could not open the Nahimic settings for writing.")]
    OpenSettings,
    #[error("Could not write the Nahimic settings.")]
    WriteFailed,
    #[error("The audio profile did not read back as written.")]
    ReadbackMismatch,
}

pub fn profile_id(profile: AudioProfile) -> &'static str {
    match profile {
        AudioProfile::Smart => SMART_PROFILE_ID,
        AudioProfile::Movie => MOVIE_PROFILE_ID,
        AudioProfile::Music => MUSIC_PROFILE_ID,
        AudioProfile::Game => GAME_PROFILE_ID,
        AudioProfile::Call => CALL_PROFILE_ID,
    }
}

pub fn profile_guid(profile: AudioProfile) -> GUID {
    match profile {
        AudioProfile::Smart => SMART_PROFILE_GUID,
        AudioProfile::Movie => MOVIE_PROFILE_GUID,
        AudioProfile::Music => MUSIC_PROFILE_GUID,
        AudioProfile::Game => GAME_PROFILE_GUID,
        AudioProfile::Call => CALL_PROFILE_GUID,
    }
}

pub fn profile_from_id(id: &str) -> Option<AudioProfile> {
    AudioProfile::ALL
        .iter()
        .copied()
        .find(|profile| profile_id(*profile).eq_ignore_ascii_case(id))
}

/// True when the Nahimic settings key carries a string `ProfileId`; unknown
/// profile IDs still count as available so the section stays visible.
pub fn is_available() -> bool {
    RegKey::open_read(HKEY_LOCAL_MACHINE, KEY_PATH)
        .ok()
        .and_then(|key| key.read_string(VALUE_NAME))
        .is_some()
}

/// The profile in use, or `None` when the value is absent or unknown.
pub fn current() -> Option<AudioProfile> {
    read_current_profile_id().and_then(|id| profile_from_id(&id))
}

fn read_current_profile_id() -> Option<String> {
    RegKey::open_read(HKEY_LOCAL_MACHINE, KEY_PATH)
        .ok()
        .and_then(|key| key.read_string(VALUE_NAME))
}

pub fn write(profile: AudioProfile) -> Result<(), NahimicWriteError> {
    write_core(
        profile,
        try_apply_via_com,
        write_registry_fallback,
        read_current_profile_id,
        |_| {},
    )
}

/// Testable orchestration matching `NahimicAudio.WriteCore`: try COM first,
/// verify the registry readback, and fall back to a direct registry write when
/// COM fails or the readback does not match.
pub fn write_core<C, R, F, L>(
    profile: AudioProfile,
    apply_via_com: C,
    write_registry_fallback: R,
    read_profile_id: F,
    mut log_info: L,
) -> Result<(), NahimicWriteError>
where
    C: FnOnce(GUID) -> bool,
    R: FnOnce(AudioProfile) -> Result<(), NahimicWriteError>,
    F: FnOnce() -> Option<String>,
    L: FnMut(&str),
{
    let wanted = profile_id(profile);
    let wanted_guid = profile_guid(profile);

    if apply_via_com(wanted_guid) {
        if read_profile_id().is_some_and(|id| id.eq_ignore_ascii_case(wanted)) {
            return Ok(());
        }
        log_info(&format!(
            "Nahimic NSControl SetProfile succeeded for {}, but readback did not match; falling back to registry write",
            profile.as_str()
        ));
    } else {
        log_info(&format!(
            "Falling back to direct Nahimic registry write for {}",
            profile.as_str()
        ));
    }

    write_registry_fallback(profile)
}

fn write_registry_fallback(profile: AudioProfile) -> Result<(), NahimicWriteError> {
    let key = RegKey::open_writable(HKEY_LOCAL_MACHINE, KEY_PATH)
        .map_err(|_| NahimicWriteError::OpenSettings)?;
    let wanted = profile_id(profile);
    key.write_string(VALUE_NAME, wanted)
        .map_err(|_| NahimicWriteError::WriteFailed)?;
    if !key
        .read_string(VALUE_NAME)
        .is_some_and(|id| id.eq_ignore_ascii_case(wanted))
    {
        return Err(NahimicWriteError::ReadbackMismatch);
    }

    if let Some(app_id) = key.read_string(APP_ID_VALUE_NAME) {
        if !app_id.trim().is_empty() {
            notify_application_changed_best_effort(&app_id);
        }
    }
    Ok(())
}

fn parse_timestamp_name(name: &str) -> Option<i64> {
    name.trim().parse::<i64>().ok()
}

fn next_notification_stamp<'a>(
    base_stamp: i64,
    existing_names: impl IntoIterator<Item = &'a str>,
) -> i64 {
    let mut next_stamp = base_stamp;
    for existing in existing_names {
        if let Some(parsed) = parse_timestamp_name(existing) {
            if parsed >= next_stamp {
                next_stamp = parsed.saturating_add(1);
            }
        }
    }
    next_stamp
}

fn qpc_now() -> i64 {
    let mut value = 0i64;
    let _ = unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&mut value) };
    value
}

fn notify_application_changed_best_effort(app_id: &str) {
    let Ok(clients) = RegKey::open_read(HKEY_LOCAL_MACHINE, NOTIFICATION_CLIENTS_PATH) else {
        return;
    };
    let stamp = qpc_now();
    for client_name in clients.subkeys() {
        let path = format!(r"{client_name}\ApplicationChanged");
        let Ok(changed) = clients.open_subkey(&path, KEY_READ | KEY_SET_VALUE) else {
            continue;
        };
        let existing = changed.value_names();
        let next_stamp = next_notification_stamp(stamp, existing.iter().map(String::as_str));
        let _ = changed.write_string(&next_stamp.to_string(), app_id);
    }
}

// ---------------------------------------------------------------------------
// Raw COM dual-interface bindings
// ---------------------------------------------------------------------------

type RawSlot = usize;

#[repr(C)]
struct ComVtablePrefix {
    _query_interface: RawSlot,
    _add_ref: RawSlot,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _dispatch_slots: [RawSlot; 4],
}

struct ComPtr {
    ptr: *mut c_void,
}

unsafe fn vtable_ref<'a, T>(ptr: *mut c_void) -> &'a T {
    let table = unsafe { *(ptr as *const *const T) };
    unsafe { &*table }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let vtable = vtable_ref::<ComVtablePrefix>(self.ptr);
                let _ = (vtable.release)(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
    }
}

#[repr(C)]
struct NsProfileVtbl {
    _prefix: ComVtablePrefix,
    get_id: unsafe extern "system" fn(*mut c_void, *mut GUID) -> HRESULT,
    _get_name: RawSlot,
}

#[repr(C)]
struct NsApplicationVtbl {
    _prefix: ComVtablePrefix,
    _get_id: RawSlot,
    _get_exe_name: RawSlot,
    _get_full_path: RawSlot,
    _get_name: RawSlot,
    _get_icon_path: RawSlot,
    _set_icon_path: RawSlot,
    _get_profile: RawSlot,
    set_profile: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    _get_stream_count: RawSlot,
}

#[repr(C)]
struct NsControlVtbl {
    _prefix: ComVtablePrefix,
    _get_stream_count: RawSlot,
    _get_application_count: RawSlot,
    _get_application: RawSlot,
    _add_application: RawSlot,
    _remove_application: RawSlot,
    _open_application: RawSlot,
    open_default_application: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    get_profile_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    get_profile: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT,
    _add_profile: RawSlot,
    _remove_profile: RawSlot,
    _open_profile: RawSlot,
    _open_default_profile: RawSlot,
    _open_store: RawSlot,
    _get_setting_source: RawSlot,
    _get_vu_meter_energy: RawSlot,
    _get_nahimic_form_factor_override: RawSlot,
    _set_nahimic_form_factor_override: RawSlot,
    _register_notification_client: RawSlot,
    _unregister_notification_client: RawSlot,
    _open_application_by_id: RawSlot,
    _duplicate_profile: RawSlot,
    _open_eq_preset_store: RawSlot,
    _add_eq_preset: RawSlot,
    _get_capture_eq_preset_count: RawSlot,
    _get_capture_eq_preset_name: RawSlot,
    _set_current_capture_eq_preset: RawSlot,
    _get_current_capture_eq_preset: RawSlot,
    _set_use_global_profile: RawSlot,
    _get_use_global_profile: RawSlot,
    _add_profile_from_guid: RawSlot,
    _set_global_profile: RawSlot,
    _get_global_profile: RawSlot,
    _add_application_with_id: RawSlot,
    initialize: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        rclsid: *const GUID,
        punk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT;
}

struct NsProfile {
    ptr: ComPtr,
}

impl NsProfile {
    fn get_id(&self) -> Result<GUID, i32> {
        let mut id = GUID::zeroed();
        let hr = unsafe {
            let vtable = vtable_ref::<NsProfileVtbl>(self.ptr.ptr);
            (vtable.get_id)(self.ptr.ptr, &mut id)
        };
        if hr.0 == 0 {
            Ok(id)
        } else {
            Err(hr.0)
        }
    }
}

struct NsApplication {
    ptr: ComPtr,
}

impl NsApplication {
    fn set_profile(&self, profile: &NsProfile) -> Result<(), i32> {
        let hr = unsafe {
            let vtable = vtable_ref::<NsApplicationVtbl>(self.ptr.ptr);
            (vtable.set_profile)(self.ptr.ptr, profile.ptr.ptr)
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr.0)
        }
    }
}

struct NsControl {
    ptr: ComPtr,
}

impl NsControl {
    fn create() -> Option<Self> {
        let mut raw: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &NS_CONTROL_CLSID,
                ptr::null_mut(),
                CLSCTX_INPROC_LOCAL_SERVER,
                &NS_CONTROL_IID,
                &mut raw,
            )
        };
        if hr.0 != 0 || raw.is_null() {
            return None;
        }
        Some(Self {
            ptr: ComPtr { ptr: raw },
        })
    }

    fn initialize(&self, product_id: &str) -> Result<(), i32> {
        let bstr = BSTR::from(product_id);
        let hr = unsafe {
            let vtable = vtable_ref::<NsControlVtbl>(self.ptr.ptr);
            (vtable.initialize)(self.ptr.ptr, bstr.as_ptr())
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr.0)
        }
    }

    fn get_profile_count(&self) -> Result<i32, i32> {
        let mut count = 0i32;
        let hr = unsafe {
            let vtable = vtable_ref::<NsControlVtbl>(self.ptr.ptr);
            (vtable.get_profile_count)(self.ptr.ptr, &mut count)
        };
        if hr.0 == 0 {
            Ok(count)
        } else {
            Err(hr.0)
        }
    }

    fn get_profile(&self, index: i32) -> Result<Option<NsProfile>, i32> {
        let mut raw: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            let vtable = vtable_ref::<NsControlVtbl>(self.ptr.ptr);
            (vtable.get_profile)(self.ptr.ptr, index, &mut raw)
        };
        if hr.0 != 0 {
            return Err(hr.0);
        }
        if raw.is_null() {
            return Ok(None);
        }
        Ok(Some(NsProfile {
            ptr: ComPtr { ptr: raw },
        }))
    }

    fn open_default_application(&self) -> Result<Option<NsApplication>, i32> {
        let mut raw: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            let vtable = vtable_ref::<NsControlVtbl>(self.ptr.ptr);
            (vtable.open_default_application)(self.ptr.ptr, &mut raw)
        };
        if hr.0 != 0 {
            return Err(hr.0);
        }
        if raw.is_null() {
            return Ok(None);
        }
        Ok(Some(NsApplication {
            ptr: ComPtr { ptr: raw },
        }))
    }
}

fn try_apply_via_com(target_profile_id: GUID) -> bool {
    if ComApartment::init_mta().is_err() {
        return false;
    }
    let Some(control) = NsControl::create() else {
        return false;
    };
    if control.initialize(PRODUCT_ID).is_err() {
        return false;
    }
    let Ok(profile_count) = control.get_profile_count() else {
        return false;
    };

    let mut target_profile = None;
    for index in 0..profile_count {
        let candidate = match control.get_profile(index) {
            Ok(Some(candidate)) => candidate,
            Ok(None) => continue,
            Err(_) => return false,
        };
        match candidate.get_id() {
            Ok(id) if id == target_profile_id => {
                target_profile = Some(candidate);
                break;
            }
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    let Some(target_profile) = target_profile else {
        return false;
    };

    let application = match control.open_default_application() {
        Ok(Some(application)) => application,
        _ => return false,
    };
    application.set_profile(&target_profile).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn profile_ids_match_csharp_values() {
        assert_eq!(profile_id(AudioProfile::Smart), "{8AC497F0-3975-4018-A9EF-B08CF31379BD}");
        assert_eq!(profile_id(AudioProfile::Movie), "{77F15D11-D6B9-11E7-8F1A-0800200C9A66}");
        assert_eq!(profile_id(AudioProfile::Music), "{77F15D10-D6B9-11E7-8F1A-0800200C9A66}");
        assert_eq!(profile_id(AudioProfile::Game), "{77F18421-D6B9-11E7-8F1A-0800200C9A66}");
        assert_eq!(profile_id(AudioProfile::Call), "{77F18420-D6B9-11E7-8F1A-0800200C9A66}");
    }

    #[test]
    fn profile_guids_match_profile_id_strings() {
        for profile in AudioProfile::ALL.iter().copied() {
            assert_eq!(
                crate::registry::parse_guid(profile_id(profile)),
                Some(profile_guid(profile)),
                "GUID mismatch for {profile:?}"
            );
        }
    }

    #[test]
    fn profile_id_lookup_is_case_insensitive() {
        assert_eq!(
            profile_from_id("{8ac497f0-3975-4018-a9ef-b08cf31379bd}"),
            Some(AudioProfile::Smart)
        );
        assert_eq!(profile_from_id("unknown"), None);
        assert_eq!(profile_from_id(""), None);
    }

    #[test]
    fn raw_dual_vtables_put_methods_after_seven_dispatch_slots() {
        let slot = size_of::<usize>();
        assert_eq!(offset_of!(NsProfileVtbl, get_id), 7 * slot);
        assert_eq!(offset_of!(NsApplicationVtbl, set_profile), 14 * slot);
        assert_eq!(offset_of!(NsControlVtbl, open_default_application), 13 * slot);
        assert_eq!(offset_of!(NsControlVtbl, get_profile_count), 14 * slot);
        assert_eq!(offset_of!(NsControlVtbl, get_profile), 15 * slot);
        assert_eq!(offset_of!(NsControlVtbl, initialize), 41 * slot);
    }

    #[test]
    fn write_core_prefers_verified_com_and_skips_fallback() {
        let mut com_target = None;
        let mut logs = Vec::new();
        let result = write_core(
            AudioProfile::Game,
            |guid| {
                com_target = Some(guid);
                true
            },
            |_| panic!("registry fallback must not run"),
            || Some("{77f18421-d6b9-11e7-8f1a-0800200c9a66}".to_string()),
            |message| logs.push(message.to_string()),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(com_target, Some(GAME_PROFILE_GUID));
        assert!(logs.is_empty());
    }

    #[test]
    fn write_core_falls_back_on_com_failure_and_readback_mismatch() {
        let mut fallback_calls = Vec::new();

        let result = write_core(
            AudioProfile::Music,
            |_| false,
            |profile| {
                fallback_calls.push(profile);
                Ok(())
            },
            || Some(MUSIC_PROFILE_ID.to_string()),
            |message| assert!(message.contains("Falling back")),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(fallback_calls, vec![AudioProfile::Music]);

        fallback_calls.clear();
        let mut logged = Vec::new();
        let result = write_core(
            AudioProfile::Call,
            |_| true,
            |profile| {
                fallback_calls.push(profile);
                Ok(())
            },
            || Some(MUSIC_PROFILE_ID.to_string()),
            |message| logged.push(message.to_string()),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(fallback_calls, vec![AudioProfile::Call]);
        assert_eq!(logged.len(), 1);
        assert!(logged[0].contains("readback did not match"));

        let error = write_core(
            AudioProfile::Movie,
            |_| false,
            |_| Err(NahimicWriteError::ReadbackMismatch),
            || None,
            |_| {},
        );
        assert_eq!(error, Err(NahimicWriteError::ReadbackMismatch));
    }

    #[test]
    fn notification_timestamp_advances_past_existing_values() {
        let names = ["100", "200", "not-a-number", "-5", "150"];
        assert_eq!(next_notification_stamp(50, names), 201);
        assert_eq!(next_notification_stamp(500, names), 500);
        assert_eq!(next_notification_stamp(200, names), 201);
        assert_eq!(next_notification_stamp(10, std::iter::empty()), 10);
        assert_eq!(parse_timestamp_name(" 42 "), Some(42));
        assert_eq!(parse_timestamp_name("x"), None);
    }
}

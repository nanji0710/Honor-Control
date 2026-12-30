//! Minimal Core Audio COM interop, ported from `Hardware/CoreAudio.cs` and the
//! COM-facing parts of `Features/MediaKeys/MicMuteService.cs`.
//!
//! # COM lifecycle and apartment rules
//!
//! Every COM interface wrapper in this module is **thread-affine**: it borrows
//! a COM pointer owned by the current apartment and must be created, used and
//! dropped on the same thread. Callers must initialize an apartment on that
//! thread first by holding a [`ComApartment`] guard (for example
//! `let _com = ComApartment::init_mta()?;`). A guard is lightweight and safe to
//! nest; if the thread already belongs to another apartment, the guard does
//! not change it and leaves it initialized on drop.
//!
//! Notification callbacks (`IMMNotificationClient`,
//! `IAudioEndpointVolumeCallback`) are invoked by the audio engine on its own
//! threads. The callback objects therefore only hold a `Send + Sync` handler
//! behind an [`std::sync::Arc`] and catch panics at the COM boundary; the
//! handler itself is responsible for dispatching work that needs the UI thread.
//!
//! The methods used here are the same minimal subset as the C# declarations:
//! the tail of `IAudioEndpointVolume` is intentionally omitted (the vtable
//! prefix layout is unchanged).

use std::ptr;
use std::sync::Arc;

use windows::core::{implement, Interface, BOOL, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{PROPERTYKEY, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMDevice, IMMDeviceCollection,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT,
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, STGM,
};
use windows::Win32::System::Variant::{VT_EMPTY, VT_LPWSTR, VT_UI4};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

pub const DATA_FLOW_RENDER: i32 = 0;
pub const DATA_FLOW_CAPTURE: i32 = 1;
pub const DEVICE_STATE_ACTIVE: u32 = 1;
/// `eConsole` — the default device shown by Windows sound settings.
pub const ROLE_CONSOLE: i32 = 0;
pub const ROLE_MULTIMEDIA: i32 = 1;
pub const ROLE_COMMUNICATIONS: i32 = 2;
pub const CLSCTX_INPROC_SERVER_VALUE: u32 = 1;
pub const STGM_READ_VALUE: u32 = 0;
pub const STGM_READWRITE_VALUE: u32 = 2;

pub const ERROR_ACCESS_DENIED_HR: i32 = 0x8007_0005u32 as i32;
pub const ERROR_NOT_FOUND_HR: i32 = 0x8007_0490u32 as i32;

/// `CLSID_MMDeviceEnumerator` from `Hardware/CoreAudio.cs`.
pub const MM_DEVICE_ENUMERATOR_CLSID: GUID =
    GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
/// `IID_IAudioEndpointVolume`.
pub const AUDIO_ENDPOINT_VOLUME_IID: GUID =
    GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);

/// Offset of `bMuted` in `AUDIO_VOLUME_NOTIFICATION_DATA`:
/// `guidEventContext` (16 bytes), then `BOOL bMuted`.
pub const MUTED_OFFSET: usize = 16;

/// `PROPERTYKEY` companion used by the audio property stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PropertyKey {
    pub format_id: GUID,
    pub property_id: u32,
}

impl PropertyKey {
    pub const fn new(format_id: GUID, property_id: u32) -> Self {
        Self {
            format_id,
            property_id,
        }
    }
}

impl From<PropertyKey> for PROPERTYKEY {
    fn from(key: PropertyKey) -> Self {
        Self {
            fmtid: key.format_id,
            pid: key.property_id,
        }
    }
}

impl From<PROPERTYKEY> for PropertyKey {
    fn from(key: PROPERTYKEY) -> Self {
        Self {
            format_id: key.fmtid,
            property_id: key.pid,
        }
    }
}

pub const KEY_AUDIO_ENDPOINT_FORM_FACTOR: PropertyKey = PropertyKey::new(
    GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    0,
);
pub const KEY_AUDIO_ENDPOINT_GUID: PropertyKey = PropertyKey::new(
    GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    4,
);
pub const KEY_DEVICE_ENUMERATOR_NAME: PropertyKey = PropertyKey::new(
    GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    24,
);

fn hr_error(hr: HRESULT) -> i32 {
    hr.0
}

fn win_error(error: windows::core::Error) -> i32 {
    error.code().0
}

/// RAII COM apartment guard for the current thread.
///
/// Mirrors `honor-platform`'s `ComInit`: if the thread is already in another
/// apartment, `CoInitializeEx` returns `RPC_E_CHANGED_MODE`; COM is usable and
/// the guard must not call `CoUninitialize` on drop.
pub struct ComApartment {
    should_uninitialize: bool,
}

impl ComApartment {
    pub fn init_mta() -> Result<Self, i32> {
        Self::init(COINIT_MULTITHREADED)
    }

    pub fn init_sta() -> Result<Self, i32> {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    fn init(mode: COINIT) -> Result<Self, i32> {
        let hr = unsafe { CoInitializeEx(None, mode) };
        if hr.0 >= 0 {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(hr.0)
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

unsafe fn take_pwstr(pointer: PWSTR) -> String {
    if pointer.0.is_null() {
        return String::new();
    }
    let mut length = 0usize;
    while unsafe { *pointer.0.add(length) } != 0 {
        length += 1;
    }
    let units = unsafe { std::slice::from_raw_parts(pointer.0, length) };
    let text = String::from_utf16_lossy(units);
    unsafe {
        CoTaskMemFree(Some(pointer.0.cast()));
    }
    text
}

unsafe fn pcwstr_to_string(pointer: PCWSTR) -> String {
    if pointer.0.is_null() {
        return String::new();
    }
    let mut length = 0usize;
    while unsafe { *pointer.0.add(length) } != 0 {
        length += 1;
    }
    let units = unsafe { std::slice::from_raw_parts(pointer.0, length) };
    String::from_utf16_lossy(units)
}

unsafe fn pcwstr_to_option(pointer: PCWSTR) -> Option<String> {
    if pointer.0.is_null() {
        None
    } else {
        Some(unsafe { pcwstr_to_string(pointer) })
    }
}

/// Safe wrapper around `IPropertyStore` with `HRESULT == 0` semantics.
///
/// The C# reference treats every non-zero HRESULT as a failure (including
/// positive codes such as `S_FALSE`), so the vtable methods are invoked directly
/// rather than through `windows::core::Result`, which treats positive HRESULTs
/// as success.
pub struct PropertyStore {
    inner: IPropertyStore,
}

impl PropertyStore {
    pub fn get_count(&self) -> Result<u32, i32> {
        let mut count = 0u32;
        let hr = unsafe {
            (Interface::vtable(&self.inner).GetCount)(
                Interface::as_raw(&self.inner),
                &mut count,
            )
        };
        if hr.0 == 0 {
            Ok(count)
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn get_at(&self, index: u32) -> Result<PropertyKey, i32> {
        let mut key = PROPERTYKEY::default();
        let hr = unsafe {
            (Interface::vtable(&self.inner).GetAt)(
                Interface::as_raw(&self.inner),
                index,
                &mut key,
            )
        };
        if hr.0 == 0 {
            Ok(PropertyKey::from(key))
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn get_value(&self, key: PropertyKey) -> Result<PropVariant, i32> {
        let raw_key: PROPERTYKEY = key.into();
        let mut raw = PROPVARIANT::default();
        let hr = unsafe {
            (Interface::vtable(&self.inner).GetValue)(
                Interface::as_raw(&self.inner),
                &raw_key,
                &mut raw,
            )
        };
        if hr.0 == 0 {
            Ok(PropVariant { raw })
        } else {
            unsafe {
                let _ = PropVariantClear(&mut raw);
            }
            Err(hr_error(hr))
        }
    }

    pub fn set_value(&self, key: PropertyKey, value: &PropVariant) -> Result<(), i32> {
        let raw_key: PROPERTYKEY = key.into();
        let hr = unsafe {
            (Interface::vtable(&self.inner).SetValue)(
                Interface::as_raw(&self.inner),
                &raw_key,
                &value.raw,
            )
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn commit(&self) -> Result<(), i32> {
        let hr = unsafe {
            (Interface::vtable(&self.inner).Commit)(Interface::as_raw(&self.inner))
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }

    /// Reads a `VT_UI4` value; missing values and type mismatches return `None`.
    pub fn read_u32(&self, key: PropertyKey) -> Option<u32> {
        self.get_value(key).ok()?.try_get_u32()
    }

    /// Reads a `VT_LPWSTR` value; missing values and type mismatches return `None`.
    pub fn read_string(&self, key: PropertyKey) -> Option<String> {
        self.get_value(key).ok()?.try_get_string()
    }

    /// True when `GetValue` succeeds with a non-`VT_EMPTY` variant.
    pub fn value_exists(&self, key: PropertyKey) -> Result<bool, i32> {
        let value = self.get_value(key)?;
        Ok(!value.is_empty())
    }

    pub fn has_u32(&self, key: PropertyKey) -> bool {
        self.read_u32(key).is_some()
    }
}

/// Safe ownership wrapper for a `PROPVARIANT`; cleared on drop.
pub struct PropVariant {
    raw: PROPVARIANT,
}

impl PropVariant {
    pub fn empty() -> Self {
        Self {
            raw: PROPVARIANT::default(),
        }
    }

    pub fn from_u32(value: u32) -> Self {
        let mut raw = PROPVARIANT::default();
        unsafe {
            let inner = &mut raw.Anonymous.Anonymous;
            inner.vt = VT_UI4;
            inner.Anonymous.ulVal = value;
        }
        Self { raw }
    }

    pub fn vt(&self) -> u16 {
        unsafe { self.raw.Anonymous.Anonymous.vt.0 }
    }

    pub fn is_empty(&self) -> bool {
        unsafe { self.raw.Anonymous.Anonymous.vt == VT_EMPTY }
    }

    pub fn try_get_u32(&self) -> Option<u32> {
        unsafe {
            let inner = &self.raw.Anonymous.Anonymous;
            if inner.vt == VT_UI4 {
                Some(inner.Anonymous.ulVal)
            } else {
                None
            }
        }
    }

    pub fn try_get_string(&self) -> Option<String> {
        unsafe {
            let inner = &self.raw.Anonymous.Anonymous;
            if inner.vt != VT_LPWSTR {
                return None;
            }
            let pointer = inner.Anonymous.pwszVal;
            if pointer.0.is_null() {
                return None;
            }
            let mut length = 0usize;
            while *pointer.0.add(length) != 0 {
                length += 1;
            }
            if length == 0 {
                return None;
            }
            let units = std::slice::from_raw_parts(pointer.0, length);
            Some(String::from_utf16_lossy(units))
        }
    }
}

impl Default for PropVariant {
    fn default() -> Self {
        Self::empty()
    }
}

impl Drop for PropVariant {
    fn drop(&mut self) {
        let _ = unsafe { PropVariantClear(&mut self.raw) };
    }
}

/// Safe wrapper around `IMMDevice`.
pub struct AudioDevice {
    inner: IMMDevice,
}

impl AudioDevice {
    pub fn id(&self) -> Result<String, i32> {
        let pointer = unsafe { self.inner.GetId() }.map_err(win_error)?;
        Ok(unsafe { take_pwstr(pointer) })
    }

    pub fn state(&self) -> Result<u32, i32> {
        unsafe { self.inner.GetState() }.map(|state| state.0).map_err(win_error)
    }

    pub fn open_property_store(&self, access: u32) -> Result<PropertyStore, i32> {
        let store = unsafe { self.inner.OpenPropertyStore(STGM(access)) }.map_err(win_error)?;
        Ok(PropertyStore { inner: store })
    }

    pub fn activate_endpoint_volume(&self) -> Result<AudioEndpointVolume, i32> {
        let volume = unsafe {
            self.inner
                .Activate::<IAudioEndpointVolume>(CLSCTX_INPROC_SERVER, None)
        }
        .map_err(win_error)?;
        Ok(AudioEndpointVolume { inner: volume })
    }
}

/// Safe wrapper around `IMMDeviceCollection`.
pub struct DeviceCollection {
    inner: IMMDeviceCollection,
}

impl DeviceCollection {
    pub fn count(&self) -> Result<u32, i32> {
        unsafe { self.inner.GetCount() }.map_err(win_error)
    }

    pub fn item(&self, index: u32) -> Result<AudioDevice, i32> {
        let device = unsafe { self.inner.Item(index) }.map_err(win_error)?;
        Ok(AudioDevice { inner: device })
    }

    /// Returns every readable device, skipping individual `Item` failures.
    pub fn devices(&self) -> Vec<AudioDevice> {
        let count = self.count().unwrap_or(0);
        (0..count)
            .filter_map(|index| self.item(index).ok())
            .collect()
    }
}

/// Safe wrapper around `IMMDeviceEnumerator`.
pub struct DeviceEnumerator {
    inner: IMMDeviceEnumerator,
}

impl DeviceEnumerator {
    pub fn create() -> Result<Self, i32> {
        let inner: IMMDeviceEnumerator = unsafe {
            CoCreateInstance(
                &MM_DEVICE_ENUMERATOR_CLSID,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )
        }
        .map_err(win_error)?;
        Ok(Self { inner })
    }

    pub fn enum_audio_endpoints(
        &self,
        data_flow: i32,
        state_mask: u32,
    ) -> Result<DeviceCollection, i32> {
        let collection = unsafe {
            self.inner
                .EnumAudioEndpoints(EDataFlow(data_flow), DEVICE_STATE(state_mask))
        }
        .map_err(win_error)?;
        Ok(DeviceCollection { inner: collection })
    }

    pub fn default_audio_endpoint(&self, data_flow: i32, role: i32) -> Result<AudioDevice, i32> {
        let device = unsafe {
            self.inner.GetDefaultAudioEndpoint(EDataFlow(data_flow), ERole(role))
        }
        .map_err(win_error)?;
        Ok(AudioDevice { inner: device })
    }

    pub fn device(&self, id: &str) -> Result<AudioDevice, i32> {
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let device = unsafe { self.inner.GetDevice(PCWSTR(wide.as_ptr())) }.map_err(win_error)?;
        Ok(AudioDevice { inner: device })
    }

    pub fn register_notification_client(
        &self,
        client: &DeviceNotificationClient,
    ) -> Result<(), i32> {
        let hr = unsafe {
            (Interface::vtable(&self.inner).RegisterEndpointNotificationCallback)(
                Interface::as_raw(&self.inner),
                Interface::as_raw(&client.inner),
            )
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn unregister_notification_client(
        &self,
        client: &DeviceNotificationClient,
    ) -> Result<(), i32> {
        let hr = unsafe {
            (Interface::vtable(&self.inner).UnregisterEndpointNotificationCallback)(
                Interface::as_raw(&self.inner),
                Interface::as_raw(&client.inner),
            )
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }
}

/// Safe wrapper around `IAudioEndpointVolume` (mute get/set and callbacks).
pub struct AudioEndpointVolume {
    inner: IAudioEndpointVolume,
}

impl AudioEndpointVolume {
    pub fn get_mute(&self) -> Result<bool, i32> {
        let mut muted = BOOL(0);
        let hr = unsafe {
            (Interface::vtable(&self.inner).GetMute)(
                Interface::as_raw(&self.inner),
                &mut muted,
            )
        };
        if hr.0 == 0 {
            Ok(muted.as_bool())
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn set_mute(&self, muted: bool) -> Result<(), i32> {
        let value = BOOL::from(muted);
        let hr = unsafe {
            (Interface::vtable(&self.inner).SetMute)(
                Interface::as_raw(&self.inner),
                value,
                ptr::null(),
            )
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn register_control_change_notify(
        &self,
        client: &VolumeNotificationClient,
    ) -> Result<(), i32> {
        let hr = unsafe {
            (Interface::vtable(&self.inner).RegisterControlChangeNotify)(
                Interface::as_raw(&self.inner),
                Interface::as_raw(&client.inner),
            )
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }

    pub fn unregister_control_change_notify(
        &self,
        client: &VolumeNotificationClient,
    ) -> Result<(), i32> {
        let hr = unsafe {
            (Interface::vtable(&self.inner).UnregisterControlChangeNotify)(
                Interface::as_raw(&self.inner),
                Interface::as_raw(&client.inner),
            )
        };
        if hr.0 == 0 {
            Ok(())
        } else {
            Err(hr_error(hr))
        }
    }
}

/// Callback sink for `IMMNotificationClient`.
///
/// Methods run on the audio engine thread. Keep them short and hand work off
/// to another thread when it touches the UI or hardware.
pub trait DeviceNotificationHandler: Send + Sync + 'static {
    fn on_device_state_changed(&self, _device_id: &str, _new_state: u32) {}
    fn on_device_added(&self, _device_id: &str) {}
    fn on_device_removed(&self, _device_id: &str) {}
    fn on_default_device_changed(
        &self,
        _flow: i32,
        _role: i32,
        _default_device_id: Option<&str>,
    ) {
    }
    fn on_property_value_changed(&self, _device_id: &str, _key: PropertyKey) {}
}

#[implement(IMMNotificationClient)]
struct NotificationClientObject {
    handler: Arc<dyn DeviceNotificationHandler>,
}

impl IMMNotificationClient_Impl for NotificationClientObject_Impl {
    fn OnDeviceStateChanged(
        &self,
        pwstrdeviceid: &PCWSTR,
        dwnewstate: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        let device_id = unsafe { pcwstr_to_string(*pwstrdeviceid) };
        let handler = &self.handler;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler.on_device_state_changed(&device_id, dwnewstate.0);
        }));
        Ok(())
    }

    fn OnDeviceAdded(&self, pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        let device_id = unsafe { pcwstr_to_string(*pwstrdeviceid) };
        let handler = &self.handler;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler.on_device_added(&device_id);
        }));
        Ok(())
    }

    fn OnDeviceRemoved(&self, pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        let device_id = unsafe { pcwstr_to_string(*pwstrdeviceid) };
        let handler = &self.handler;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler.on_device_removed(&device_id);
        }));
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        let device_id = unsafe { pcwstr_to_option(*pwstrdefaultdeviceid) };
        let handler = &self.handler;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler.on_default_device_changed(flow.0, role.0, device_id.as_deref());
        }));
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        pwstrdeviceid: &PCWSTR,
        key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        let device_id = unsafe { pcwstr_to_string(*pwstrdeviceid) };
        let property_key = PropertyKey::from(*key);
        let handler = &self.handler;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler.on_property_value_changed(&device_id, property_key);
        }));
        Ok(())
    }
}

/// Owned COM `IMMNotificationClient` callback object.
pub struct DeviceNotificationClient {
    inner: IMMNotificationClient,
}

impl DeviceNotificationClient {
    pub fn new(handler: impl DeviceNotificationHandler) -> Self {
        let object = NotificationClientObject {
            handler: Arc::new(handler),
        };
        let inner: IMMNotificationClient = object.into();
        Self { inner }
    }

    pub fn register(&self, enumerator: &DeviceEnumerator) -> Result<(), i32> {
        enumerator.register_notification_client(self)
    }

    pub fn unregister(&self, enumerator: &DeviceEnumerator) -> Result<(), i32> {
        enumerator.unregister_notification_client(self)
    }
}

/// Callback sink for `IAudioEndpointVolumeCallback`.
pub trait VolumeNotificationHandler: Send + Sync + 'static {
    fn on_volume_notification(&self, muted: bool);
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallbackObject {
    handler: Arc<dyn VolumeNotificationHandler>,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallbackObject_Impl {
    fn OnNotify(
        &self,
        pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA,
    ) -> windows::core::Result<()> {
        if pnotify.is_null() {
            return Ok(());
        }
        let muted = unsafe { (*pnotify).bMuted.as_bool() };
        let handler = &self.handler;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler.on_volume_notification(muted);
        }));
        Ok(())
    }
}

/// Owned COM `IAudioEndpointVolumeCallback` callback object.
pub struct VolumeNotificationClient {
    inner: IAudioEndpointVolumeCallback,
}

impl VolumeNotificationClient {
    pub fn new(handler: impl VolumeNotificationHandler) -> Self {
        let object = VolumeCallbackObject {
            handler: Arc::new(handler),
        };
        let inner: IAudioEndpointVolumeCallback = object.into();
        Self { inner }
    }
}

/// Reads `bMuted` out of a raw `AUDIO_VOLUME_NOTIFICATION_DATA` byte image.
/// Kept as a pure helper so [`MUTED_OFFSET`] is covered by tests.
pub fn muted_from_notification_bytes(bytes: &[u8]) -> Option<bool> {
    let raw: [u8; 4] = bytes
        .get(MUTED_OFFSET..MUTED_OFFSET + 4)?
        .try_into()
        .ok()?;
    Some(i32::from_le_bytes(raw) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_key_round_trips_through_propertykey() {
        let key = KEY_AUDIO_ENDPOINT_GUID;
        let raw: PROPERTYKEY = key.into();
        assert_eq!(PropertyKey::from(raw), key);
        assert_eq!(raw.pid, 4);
        assert_eq!(raw.fmtid, GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e));
    }

    #[test]
    fn known_property_keys_match_csharp_guids() {
        assert_eq!(KEY_AUDIO_ENDPOINT_FORM_FACTOR.property_id, 0);
        assert_eq!(KEY_AUDIO_ENDPOINT_GUID.property_id, 4);
        assert_eq!(KEY_DEVICE_ENUMERATOR_NAME.property_id, 24);
        assert_eq!(
            KEY_DEVICE_ENUMERATOR_NAME.format_id,
            GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0)
        );
    }

    #[test]
    fn propvariant_u32_and_empty_helpers() {
        let variant = PropVariant::from_u32(0x1234_5678);
        assert_eq!(variant.vt(), 0x13);
        assert_eq!(variant.try_get_u32(), Some(0x1234_5678));
        assert!(!variant.is_empty());
        assert_eq!(variant.try_get_string(), None);

        let empty = PropVariant::empty();
        assert!(empty.is_empty());
        assert_eq!(empty.vt(), 0);
        assert_eq!(empty.try_get_u32(), None);
        assert_eq!(empty.try_get_string(), None);
    }

    #[test]
    fn muted_notification_field_is_at_offset_16() {
        let mut bytes = [0u8; 32];
        assert_eq!(muted_from_notification_bytes(&bytes), Some(false));
        bytes[MUTED_OFFSET] = 1;
        assert_eq!(muted_from_notification_bytes(&bytes), Some(true));
        bytes[MUTED_OFFSET..MUTED_OFFSET + 4].copy_from_slice(&2i32.to_le_bytes());
        assert_eq!(muted_from_notification_bytes(&bytes), Some(true));
        assert_eq!(muted_from_notification_bytes(&bytes[..19]), None);
    }

    #[test]
    fn constants_match_core_audio_contract() {
        assert_eq!(DATA_FLOW_RENDER, 0);
        assert_eq!(DATA_FLOW_CAPTURE, 1);
        assert_eq!(DEVICE_STATE_ACTIVE, 1);
        assert_eq!(ROLE_CONSOLE, 0);
        assert_eq!(ROLE_MULTIMEDIA, 1);
        assert_eq!(ROLE_COMMUNICATIONS, 2);
        assert_eq!(ERROR_ACCESS_DENIED_HR, -2147024891);
        assert_eq!(ERROR_NOT_FOUND_HR, -2147023728);
        assert_eq!(
            AUDIO_ENDPOINT_VOLUME_IID,
            GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a)
        );
        assert_eq!(
            MM_DEVICE_ENUMERATOR_CLSID,
            GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e)
        );
    }
}

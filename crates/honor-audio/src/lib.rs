//! Audio subsystem for HonorMagicBook Helper, ported from the C# hardware
//! audio files:
//!
//! - [`core_audio`]: Core Audio COM wrappers (`IMMDeviceEnumerator`,
//!   `IMMDevice`, `IAudioEndpointVolume`, `IPropertyStore`, notifications)
//! - [`local_rpc`]: raw `ncalrpc` transport over `rpcrt4` plus pure DCE NDR 2.0
//!   encoders
//! - [`dts`]: DTS:X Ultra preset RPC and pure probe state machine
//! - [`senary`]: Senary/Elevoc JSON-over-RPC microphone scene control
//! - [`forte`]: ForteMedia `FMAPOService` microphone scene control
//! - [`nahimic`]: Nahimic APO4 speaker profiles (COM + registry fallback)
//! - [`speakers`]: speaker backend selection, HONOR Histen / Awinic writes
//! - [`microphone`]: microphone backend selection, Realtek COM, Senary
//!   `IPropertyStore`
//! - [`call_noise`]: call noise reduction backends and downlink protocol
//!
//! Pure protocol encoders and policy functions are unit-tested; live hardware
//! operations require Windows and the matching vendor services.

pub mod call_noise;
pub mod core_audio;
pub mod dts;
pub mod forte;
pub mod local_rpc;
pub mod microphone;
pub mod nahimic;
pub mod senary;
pub mod speakers;

mod registry;
mod service;

pub use honor_core::settings::{AudioProfile, MicrophoneScene};

pub use call_noise::{
    CallNoiseReductionBackendKind, CallNoiseReductionSelfTestProbe,
    CallNoiseReductionWriteStatus, CallNoiseProbeScheduleStatus, DownlinkSupportQuery,
    SenaryEndpointSupportStatus,
};
pub use core_audio::{
    AudioDevice, AudioEndpointVolume, ComApartment, DeviceCollection, DeviceEnumerator,
    DeviceNotificationClient, DeviceNotificationHandler, PropertyKey, PropertyStore, PropVariant,
    VolumeNotificationClient, VolumeNotificationHandler,
};
pub use dts::{
    DtsAvailabilityState, DtsEncodeError, DtsProbeOutcome, DtsProbeResult, DtsServiceStatus,
};
pub use forte::ForteEncodeError;
pub use local_rpc::{NdrStringError, RpcBinding};
pub use microphone::{MicrophoneBackendKind, MicrophoneSelfTestProbe, RealtekServiceClient};
pub use nahimic::NahimicWriteError;
pub use speakers::{
    HistenAwinicError, HistenModeKind, SpeakerBackendKind, SpeakerSelfTestProbe,
    SpeakerWriteError,
};

/// Result of writing a speaker preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum SpeakerWriteStatus {
    Applied,
    NeedsElevation,
    Unsupported,
    Failed,
}

/// Result of writing a microphone pickup scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum MicrophoneWriteStatus {
    Applied,
    NeedsElevation,
    Unsupported,
    Failed,
}

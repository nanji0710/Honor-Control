//! Speaker sound-effect backend selection and writing, ported from
//! `Hardware/SpeakerEffectController.cs`.
//!
//! Backend priority is strict:
//! 1. Nahimic APO4 (`SOFTWARE\Nahimic\...\Default\ProfileId`)
//! 2. HONOR Histen (`SOFTWARE\HonorAPO\HonorAlgoMode`), syncing Awinic APO when present
//! 3. Awinic APO standalone (`SOFTWARE\AwinicAPO\mode\mode`)
//! 4. DTS:X Ultra (`DtsApo4Service` local RPC, user mode first)
//!
//! Registry-backed backends write under HKLM and are meant to run inside the
//! privileged task; DTS:X Ultra runs in user mode and only escalates on access
//! denied.

use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::registry::RegKey;
use crate::{dts, nahimic, AudioProfile, SpeakerWriteStatus};

pub const HISTEN_KEY_PATH: &str = r"SOFTWARE\HonorAPO";
pub const HISTEN_HEADPHONE_KEY_PATH: &str = r"SOFTWARE\HonorHpAPO";
pub const HISTEN_VALUE_NAME: &str = "HonorAlgoMode";
pub const AWINIC_KEY_PATH: &str = r"SOFTWARE\AwinicAPO\mode";
pub const AWINIC_VALUE_NAME: &str = "mode";

pub const HISTEN_MAX_MODE: i32 = 18;
pub const HISTEN_HEADPHONE_MAX_MODE: i32 = 14;
pub const HISTEN_STEREO_MODE: i32 = 8;
pub const HISTEN_SPATIAL_MODE: i32 = 11;
pub const HISTEN_HEADPHONE_SPATIAL_MODE: i32 = 5;
pub const AWINIC_MAX_MODE: i32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
#[repr(u8)]
pub enum SpeakerBackendKind {
    None = 0,
    Nahimic = 1,
    HonorHisten = 2,
    Awinic = 3,
    DtsXUltra = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum HistenModeKind {
    Unknown,
    Preset,
    Stereo,
    Spatial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerSelfTestProbe {
    pub backend: SpeakerBackendKind,
    pub profile: Option<AudioProfile>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HistenAwinicError {
    #[error("{0}")]
    Histen(String),
    #[error("Awinic APO update failed; HONOR Histen was restored to its previous mode.")]
    AwinicRolledBack { awinic: String },
    #[error(
        "Awinic APO update failed and HONOR Histen rollback also failed: {awinic}; rollback: {rollback}"
    )]
    RollbackFailed { awinic: String, rollback: String },
    #[error("Partial apply: HONOR Histen changed, but Awinic APO failed to update.")]
    PartialNoRollback { awinic: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpeakerWriteError {
    #[error("Could not open {0} settings for writing.")]
    OpenSettings(&'static str),
    #[error("Could not write {0} settings.")]
    WriteFailed(&'static str),
    #[error("The audio profile did not read back as written.")]
    ReadbackMismatch,
    #[error("Unsupported audio profile value.")]
    UnsupportedProfileValue,
    #[error("DTS:X Ultra did not accept the audio profile.")]
    DtsRejected,
    #[error("No compatible speaker effect backend was found.")]
    NoBackend,
    #[error("HONOR Histen write failed: {0}")]
    HistenFailed(String),
    #[error("Awinic APO update failed; HONOR Histen was restored to its previous mode.")]
    AwinicRolledBack,
    #[error("Partial apply: HONOR Histen changed, but Awinic APO failed to update.")]
    AwinicPartial,
    #[error(transparent)]
    Nahimic(#[from] nahimic::NahimicWriteError),
}

pub fn resolve_backend_kind(
    has_nahimic: bool,
    has_histen: bool,
    has_awinic: bool,
    probe_dts: impl FnOnce() -> bool,
) -> SpeakerBackendKind {
    if has_nahimic {
        SpeakerBackendKind::Nahimic
    } else if has_histen {
        SpeakerBackendKind::HonorHisten
    } else if has_awinic {
        SpeakerBackendKind::Awinic
    } else if probe_dts() {
        SpeakerBackendKind::DtsXUltra
    } else {
        SpeakerBackendKind::None
    }
}

pub fn resolve_backend_kind_flags(
    has_nahimic: bool,
    has_histen: bool,
    has_awinic: bool,
    has_dts: bool,
) -> SpeakerBackendKind {
    resolve_backend_kind(has_nahimic, has_histen, has_awinic, || has_dts)
}

pub fn is_valid_histen_mode(value: i32) -> bool {
    (0..=HISTEN_MAX_MODE).contains(&value)
}

pub fn is_valid_histen_headphone_mode(value: i32) -> bool {
    (0..=HISTEN_HEADPHONE_MAX_MODE).contains(&value)
}

/// Classifies an `HonorAPO\HonorAlgoMode` speaker value per
/// `SpatialForManagerApi.dll`: 1..5 are shared presets, 8 is dual-mode stereo,
/// 11 is spatial audio.
pub fn classify_histen_speaker_mode(value: i32) -> HistenModeKind {
    match value {
        1..=5 => HistenModeKind::Preset,
        HISTEN_STEREO_MODE => HistenModeKind::Stereo,
        HISTEN_SPATIAL_MODE => HistenModeKind::Spatial,
        _ => HistenModeKind::Unknown,
    }
}

/// Remaps raw `HonorHpAPO\HonorAlgoMode` values matching `SwsGetHpMode`:
/// 10..13 map to 1..4, out-of-range values return -1, others pass through.
pub fn remap_histen_headphone_mode(raw: i32) -> i32 {
    if raw < 0 || raw > HISTEN_HEADPHONE_MAX_MODE {
        return -1;
    }
    match raw {
        10 => 1,
        11 => 2,
        12 => 3,
        13 => 4,
        _ => raw,
    }
}

pub fn is_histen_headphone_spatial(remapped_mode: i32) -> bool {
    remapped_mode == HISTEN_HEADPHONE_SPATIAL_MODE
}

pub fn is_valid_awinic_mode(value: i32) -> bool {
    (0..=AWINIC_MAX_MODE).contains(&value)
}

/// Maps the shared five presets to PC Manager's `HonorAlgoMode` / Awinic IDs.
pub fn histen_value_for(profile: AudioProfile) -> i32 {
    match profile {
        AudioProfile::Music => 1,
        AudioProfile::Game => 2,
        AudioProfile::Movie => 3,
        AudioProfile::Call => 4,
        AudioProfile::Smart => 5,
    }
}

/// Decodes `HonorAlgoMode` / Awinic IDs back into a preset, or `None` for
/// unknown/extended values.
pub fn profile_from_histen_value(value: i32) -> Option<AudioProfile> {
    match value {
        1 => Some(AudioProfile::Music),
        2 => Some(AudioProfile::Game),
        3 => Some(AudioProfile::Movie),
        4 => Some(AudioProfile::Call),
        5 => Some(AudioProfile::Smart),
        _ => None,
    }
}

fn read_raw_dword(key_path: &str, value_name: &str) -> Option<i32> {
    RegKey::open_read(HKEY_LOCAL_MACHINE, key_path)
        .ok()
        .and_then(|key| key.read_dword(value_name))
}

fn has_dword_value(key_path: &str, value_name: &str) -> bool {
    read_raw_dword(key_path, value_name).is_some()
}

fn has_histen_key() -> bool {
    has_dword_value(HISTEN_KEY_PATH, HISTEN_VALUE_NAME)
}

fn has_histen_headphone_key() -> bool {
    has_dword_value(HISTEN_HEADPHONE_KEY_PATH, HISTEN_VALUE_NAME)
}

fn has_awinic_key() -> bool {
    has_dword_value(AWINIC_KEY_PATH, AWINIC_VALUE_NAME)
}

pub fn has_registry_backend() -> bool {
    nahimic::is_available() || has_histen_key() || has_awinic_key()
}

pub fn active_backend() -> SpeakerBackendKind {
    resolve_backend_kind(
        nahimic::is_available(),
        has_histen_key(),
        has_awinic_key(),
        || dts::is_available_cached(),
    )
}

pub fn is_available() -> bool {
    active_backend() != SpeakerBackendKind::None
}

pub fn backend_display_name_with_awinic(
    backend: SpeakerBackendKind,
    has_awinic: bool,
) -> &'static str {
    match backend {
        SpeakerBackendKind::Nahimic => "Nahimic APO4",
        SpeakerBackendKind::HonorHisten => {
            if has_awinic {
                "HONOR Histen + Awinic"
            } else {
                "HONOR Histen"
            }
        }
        SpeakerBackendKind::Awinic => "Awinic APO",
        SpeakerBackendKind::DtsXUltra => "DTS:X Ultra",
        SpeakerBackendKind::None => "none",
    }
}

pub fn backend_display_name(backend: SpeakerBackendKind) -> &'static str {
    backend_display_name_with_awinic(backend, has_awinic_key())
}

fn read_dword_profile(
    key_path: &str,
    value_name: &str,
    is_valid: fn(i32) -> bool,
) -> Option<AudioProfile> {
    let raw = read_raw_dword(key_path, value_name)?;
    if !is_valid(raw) {
        return None;
    }
    profile_from_histen_value(raw)
}

fn read_profile_for_backend(backend: SpeakerBackendKind) -> Option<AudioProfile> {
    match backend {
        SpeakerBackendKind::Nahimic => nahimic::current(),
        SpeakerBackendKind::HonorHisten => {
            read_dword_profile(HISTEN_KEY_PATH, HISTEN_VALUE_NAME, is_valid_histen_mode)
        }
        SpeakerBackendKind::Awinic => {
            read_dword_profile(AWINIC_KEY_PATH, AWINIC_VALUE_NAME, is_valid_awinic_mode)
        }
        _ => None,
    }
}

fn dword_flag(value: bool) -> &'static str {
    if value {
        "ok"
    } else {
        "no"
    }
}

pub fn probe_diagnostics_summary() -> String {
    probe_for_self_test().detail
}

/// Probes the active backend synchronously once and returns the classification
/// together with the same observation as detail text.
pub fn probe_for_self_test() -> SpeakerSelfTestProbe {
    let nahimic_available = nahimic::is_available();
    let histen = has_histen_key();
    let histen_hp = has_histen_headphone_key();
    let awinic = has_awinic_key();
    let registry_backend =
        resolve_backend_kind(nahimic_available, histen, awinic, || false);
    if registry_backend != SpeakerBackendKind::None {
        return SpeakerSelfTestProbe {
            backend: registry_backend,
            profile: read_profile_for_backend(registry_backend),
            detail: format!(
                "nahimic={}; histen={}; histenHp={}; awinic={}; dts=skipped (registry backend)",
                dword_flag(nahimic_available),
                dword_flag(histen),
                dword_flag(histen_hp),
                dword_flag(awinic)
            ),
        };
    }

    let dts_probe = dts::probe_diagnostics();
    if dts_probe.available {
        return SpeakerSelfTestProbe {
            backend: SpeakerBackendKind::DtsXUltra,
            profile: dts_probe.profile,
            detail: format!("dts={}", dts_probe.summary),
        };
    }

    SpeakerSelfTestProbe {
        backend: SpeakerBackendKind::None,
        profile: None,
        detail: format!(
            "nahimic=no; histen=no; histenHp={}; awinic=no; dts={}",
            dword_flag(histen_hp),
            dts_probe.summary
        ),
    }
}

/// Formats a readable fallback label for self-test diagnostics when the active
/// Histen value is a non-preset dual-mode state (8 = Stereo, 11 = Spatial),
/// plus 3.5 mm headphone `HonorHpAPO` status when present.
pub fn format_self_test_detail(profile: Option<AudioProfile>) -> String {
    let mut parts = Vec::new();
    let histen_raw = if profile.is_none() && active_backend() == SpeakerBackendKind::HonorHisten {
        read_raw_dword(HISTEN_KEY_PATH, HISTEN_VALUE_NAME).filter(|&raw| is_valid_histen_mode(raw))
    } else {
        None
    };

    if let Some(current) = profile {
        parts.push(format!("current={}", current.as_str()));
    } else if let Some(raw) = histen_raw {
        let label = match classify_histen_speaker_mode(raw) {
            HistenModeKind::Stereo => format!("Stereo ({raw})"),
            HistenModeKind::Spatial => format!("Spatial ({raw})"),
            _ => format!("raw={raw}"),
        };
        parts.push(format!("current={label}"));
    } else {
        parts.push("current=default".to_string());
    }

    if let Some(hp_raw) = read_raw_dword(HISTEN_HEADPHONE_KEY_PATH, HISTEN_VALUE_NAME) {
        let remapped = remap_histen_headphone_mode(hp_raw);
        let hp_text = if remapped < 0 {
            format!("invalid({hp_raw})")
        } else if is_histen_headphone_spatial(remapped) {
            format!("Spatial({remapped})")
        } else {
            remapped.to_string()
        };
        parts.push(format!("histenHp={hp_text}"));
    }

    parts.join(", ")
}

pub fn current() -> Option<AudioProfile> {
    match active_backend() {
        SpeakerBackendKind::Nahimic => nahimic::current(),
        SpeakerBackendKind::HonorHisten => {
            read_profile_for_backend(SpeakerBackendKind::HonorHisten)
        }
        SpeakerBackendKind::Awinic => read_profile_for_backend(SpeakerBackendKind::Awinic),
        SpeakerBackendKind::DtsXUltra => dts::read(),
        SpeakerBackendKind::None => None,
    }
}

/// Attempts to write the preset in user mode. Only DTS:X Ultra RPC runs
/// without elevation; HKLM registry backends return `NeedsElevation`.
pub fn write_direct(profile: AudioProfile) -> SpeakerWriteStatus {
    if active_backend() == SpeakerBackendKind::DtsXUltra {
        dts::write(profile)
    } else {
        SpeakerWriteStatus::NeedsElevation
    }
}

/// Writes HONOR Histen and optionally Awinic APO, rolling Histen back to its
/// prior value if the paired Awinic write fails.
pub fn write_histen_with_awinic<H, A, L>(
    previous_histen: Option<i32>,
    value: i32,
    sync_awinic: bool,
    mut write_histen: H,
    write_awinic: A,
    mut log_error: L,
) -> Result<(), HistenAwinicError>
where
    H: FnMut(i32) -> Result<(), String>,
    A: FnOnce(i32) -> Result<(), String>,
    L: FnMut(&str),
{
    write_histen(value).map_err(HistenAwinicError::Histen)?;
    if !sync_awinic {
        return Ok(());
    }

    match write_awinic(value) {
        Ok(()) => Ok(()),
        Err(awinic_error) => {
            if let Some(previous) = previous_histen {
                match write_histen(previous) {
                    Ok(()) => {
                        log_error(&format!(
                            "Awinic APO write failed for mode={value}; HONOR Histen rolled back to {previous}: {awinic_error}"
                        ));
                        Err(HistenAwinicError::AwinicRolledBack {
                            awinic: awinic_error,
                        })
                    }
                    Err(rollback_error) => {
                        log_error(&format!(
                            "HONOR Histen/Awinic partial commit: Histen committed={value}, Awinic failed={awinic_error}, rollback=failed ({rollback_error})"
                        ));
                        Err(HistenAwinicError::RollbackFailed {
                            awinic: awinic_error,
                            rollback: rollback_error,
                        })
                    }
                }
            } else {
                log_error(&format!(
                    "HONOR Histen/Awinic partial commit: Histen committed={value}, Awinic failed={awinic_error}, rollback=skipped (no previous value)"
                ));
                Err(HistenAwinicError::PartialNoRollback {
                    awinic: awinic_error,
                })
            }
        }
    }
}

fn write_dword_and_verify(
    key_path: &str,
    value_name: &str,
    value: i32,
    backend_label: &'static str,
) -> Result<(), SpeakerWriteError> {
    let key = RegKey::open_writable(HKEY_LOCAL_MACHINE, key_path)
        .map_err(|_| SpeakerWriteError::OpenSettings(backend_label))?;
    key.write_dword(value_name, value)
        .map_err(|_| SpeakerWriteError::WriteFailed(backend_label))?;
    if key.read_dword(value_name) != Some(value) {
        return Err(SpeakerWriteError::ReadbackMismatch);
    }
    Ok(())
}

/// Runs inside the privileged instance and verifies readback on every written
/// key.
pub fn write(profile: AudioProfile) -> Result<(), SpeakerWriteError> {
    let mut backend = resolve_backend_kind(
        nahimic::is_available(),
        has_histen_key(),
        has_awinic_key(),
        || false,
    );
    if backend == SpeakerBackendKind::None && dts::probe_diagnostics().available {
        backend = SpeakerBackendKind::DtsXUltra;
    }

    match backend {
        SpeakerBackendKind::Nahimic => {
            nahimic::write(profile)?;
            Ok(())
        }
        SpeakerBackendKind::HonorHisten => {
            let value = histen_value_for(profile);
            let previous_histen = read_raw_dword(HISTEN_KEY_PATH, HISTEN_VALUE_NAME);
            let sync_awinic = has_awinic_key() && is_valid_awinic_mode(value);
            let result = write_histen_with_awinic(
                previous_histen,
                value,
                sync_awinic,
                |target| {
                    write_dword_and_verify(
                        HISTEN_KEY_PATH,
                        HISTEN_VALUE_NAME,
                        target,
                        "HONOR Histen",
                    )
                    .map_err(|error| error.to_string())
                },
                |target| {
                    write_dword_and_verify(
                        AWINIC_KEY_PATH,
                        AWINIC_VALUE_NAME,
                        target,
                        "Awinic APO",
                    )
                    .map_err(|error| error.to_string())
                },
                |_| {},
            );
            match result {
                Ok(()) => Ok(()),
                Err(HistenAwinicError::Histen(message)) => {
                    Err(SpeakerWriteError::HistenFailed(message))
                }
                Err(HistenAwinicError::AwinicRolledBack { .. }) => {
                    Err(SpeakerWriteError::AwinicRolledBack)
                }
                Err(HistenAwinicError::RollbackFailed { .. })
                | Err(HistenAwinicError::PartialNoRollback { .. }) => {
                    Err(SpeakerWriteError::AwinicPartial)
                }
            }
        }
        SpeakerBackendKind::Awinic => {
            let value = histen_value_for(profile);
            if !is_valid_awinic_mode(value) {
                return Err(SpeakerWriteError::UnsupportedProfileValue);
            }
            write_dword_and_verify(AWINIC_KEY_PATH, AWINIC_VALUE_NAME, value, "Awinic APO")
        }
        SpeakerBackendKind::DtsXUltra => {
            if dts::write(profile) == SpeakerWriteStatus::Applied {
                Ok(())
            } else {
                Err(SpeakerWriteError::DtsRejected)
            }
        }
        SpeakerBackendKind::None => Err(SpeakerWriteError::NoBackend),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn backend_priority_is_strict_and_lazy_for_dts() {
        let probes = Cell::new(0u32);
        let mut probe = || {
            probes.set(probes.get() + 1);
            true
        };
        assert_eq!(
            resolve_backend_kind(true, true, true, &mut probe),
            SpeakerBackendKind::Nahimic
        );
        assert_eq!(probes.get(), 0);

        assert_eq!(
            resolve_backend_kind(false, true, true, || {
                probes.set(probes.get() + 1);
                true
            }),
            SpeakerBackendKind::HonorHisten
        );
        assert_eq!(probes.get(), 0);

        assert_eq!(
            resolve_backend_kind(false, false, true, || {
                probes.set(probes.get() + 1);
                true
            }),
            SpeakerBackendKind::Awinic
        );
        assert_eq!(probes.get(), 0);

        assert_eq!(
            resolve_backend_kind(false, false, false, || {
                probes.set(probes.get() + 1);
                true
            }),
            SpeakerBackendKind::DtsXUltra
        );
        assert_eq!(probes.get(), 1);

        assert_eq!(
            resolve_backend_kind_flags(false, false, false, false),
            SpeakerBackendKind::None
        );
    }

    #[test]
    fn histen_and_awinic_mode_translation() {
        for profile in AudioProfile::ALL.iter().copied() {
            let value = histen_value_for(profile);
            assert_eq!(profile_from_histen_value(value), Some(profile));
        }
        assert_eq!(histen_value_for(AudioProfile::Music), 1);
        assert_eq!(histen_value_for(AudioProfile::Game), 2);
        assert_eq!(histen_value_for(AudioProfile::Movie), 3);
        assert_eq!(histen_value_for(AudioProfile::Call), 4);
        assert_eq!(histen_value_for(AudioProfile::Smart), 5);
        assert_eq!(profile_from_histen_value(0), None);
        assert_eq!(profile_from_histen_value(6), None);
        assert_eq!(profile_from_histen_value(8), None);
    }

    #[test]
    fn histen_mode_boundaries_and_classification() {
        assert!(!is_valid_histen_mode(-1));
        assert!(is_valid_histen_mode(0));
        assert!(is_valid_histen_mode(18));
        assert!(!is_valid_histen_mode(19));
        assert!(!is_valid_histen_headphone_mode(-1));
        assert!(is_valid_histen_headphone_mode(14));
        assert!(!is_valid_histen_headphone_mode(15));
        assert!(!is_valid_awinic_mode(-1));
        assert!(is_valid_awinic_mode(15));
        assert!(!is_valid_awinic_mode(16));

        assert_eq!(classify_histen_speaker_mode(0), HistenModeKind::Unknown);
        for value in 1..=5 {
            assert_eq!(
                classify_histen_speaker_mode(value),
                HistenModeKind::Preset
            );
        }
        assert_eq!(classify_histen_speaker_mode(6), HistenModeKind::Unknown);
        assert_eq!(classify_histen_speaker_mode(7), HistenModeKind::Unknown);
        assert_eq!(classify_histen_speaker_mode(8), HistenModeKind::Stereo);
        assert_eq!(classify_histen_speaker_mode(11), HistenModeKind::Spatial);
        assert_eq!(classify_histen_speaker_mode(18), HistenModeKind::Unknown);
    }

    #[test]
    fn headphone_mode_remapping_matches_sws_get_hp_mode() {
        assert_eq!(remap_histen_headphone_mode(-1), -1);
        assert_eq!(remap_histen_headphone_mode(0), 0);
        assert_eq!(remap_histen_headphone_mode(5), 5);
        assert_eq!(remap_histen_headphone_mode(10), 1);
        assert_eq!(remap_histen_headphone_mode(11), 2);
        assert_eq!(remap_histen_headphone_mode(12), 3);
        assert_eq!(remap_histen_headphone_mode(13), 4);
        assert_eq!(remap_histen_headphone_mode(14), 14);
        assert_eq!(remap_histen_headphone_mode(15), -1);
        assert!(is_histen_headphone_spatial(5));
        assert!(!is_histen_headphone_spatial(1));
    }

    #[test]
    fn backend_display_names() {
        assert_eq!(
            backend_display_name_with_awinic(SpeakerBackendKind::Nahimic, true),
            "Nahimic APO4"
        );
        assert_eq!(
            backend_display_name_with_awinic(SpeakerBackendKind::HonorHisten, true),
            "HONOR Histen + Awinic"
        );
        assert_eq!(
            backend_display_name_with_awinic(SpeakerBackendKind::HonorHisten, false),
            "HONOR Histen"
        );
        assert_eq!(
            backend_display_name_with_awinic(SpeakerBackendKind::Awinic, true),
            "Awinic APO"
        );
        assert_eq!(
            backend_display_name_with_awinic(SpeakerBackendKind::DtsXUltra, true),
            "DTS:X Ultra"
        );
        assert_eq!(
            backend_display_name_with_awinic(SpeakerBackendKind::None, true),
            "none"
        );
    }

    #[test]
    fn histen_write_order_and_awinic_rollback_paths() {
        let writes = RefCell::new(Vec::new());
        let logs = RefCell::new(Vec::new());
        let result = write_histen_with_awinic(
            Some(1),
            3,
            true,
            |value| {
                writes.borrow_mut().push(("histen", value));
                Ok(())
            },
            |value| {
                writes.borrow_mut().push(("awinic", value));
                Ok(())
            },
            |message| logs.borrow_mut().push(message.to_string()),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(
            *writes.borrow(),
            vec![("histen", 3), ("awinic", 3)]
        );
        assert!(logs.borrow().is_empty());
    }

    #[test]
    fn histen_write_without_awinic_sync_skips_awinic() {
        let writes = RefCell::new(Vec::new());
        let result = write_histen_with_awinic(
            Some(2),
            1,
            false,
            |value| {
                writes.borrow_mut().push(("histen", value));
                Ok(())
            },
            |_| panic!("awinic must not be called"),
            |_| panic!("no log expected"),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(*writes.borrow(), vec![("histen", 1)]);
    }

    #[test]
    fn awinic_failure_rolls_back_histen_to_previous_value() {
        let writes = RefCell::new(Vec::new());
        let logs = RefCell::new(Vec::new());
        let result = write_histen_with_awinic(
            Some(4),
            2,
            true,
            |value| {
                writes.borrow_mut().push(("histen", value));
                Ok(())
            },
            |value| {
                writes.borrow_mut().push(("awinic", value));
                Err("access denied".to_string())
            },
            |message| logs.borrow_mut().push(message.to_string()),
        );
        assert_eq!(
            result,
            Err(HistenAwinicError::AwinicRolledBack {
                awinic: "access denied".to_string()
            })
        );
        assert_eq!(
            *writes.borrow(),
            vec![("histen", 2), ("awinic", 2), ("histen", 4)]
        );
        assert!(logs.borrow()[0].contains("rolled back to 4"));
    }

    #[test]
    fn awinic_failure_without_previous_or_failed_rollback_reports_partial() {
        let writes = RefCell::new(Vec::new());
        let logs = RefCell::new(Vec::new());
        let result = write_histen_with_awinic(
            None,
            5,
            true,
            |value| {
                writes.borrow_mut().push(("histen", value));
                Ok(())
            },
            |_| Err("failed".to_string()),
            |message| logs.borrow_mut().push(message.to_string()),
        );
        assert_eq!(
            result,
            Err(HistenAwinicError::PartialNoRollback {
                awinic: "failed".to_string()
            })
        );
        assert_eq!(*writes.borrow(), vec![("histen", 5)]);
        assert!(logs.borrow()[0].contains("rollback=skipped"));

        let writes = RefCell::new(Vec::new());
        let logs = RefCell::new(Vec::new());
        let result = write_histen_with_awinic(
            Some(1),
            2,
            true,
            |value| {
                writes.borrow_mut().push(("histen", value));
                if value == 1 {
                    Err("rollback denied".to_string())
                } else {
                    Ok(())
                }
            },
            |_| Err("failed".to_string()),
            |message| logs.borrow_mut().push(message.to_string()),
        );
        assert_eq!(
            result,
            Err(HistenAwinicError::RollbackFailed {
                awinic: "failed".to_string(),
                rollback: "rollback denied".to_string()
            })
        );
        assert_eq!(*writes.borrow(), vec![("histen", 2), ("histen", 1)]);
        assert!(logs.borrow()[0].contains("rollback=failed"));
    }

    #[test]
    fn histen_write_failure_is_propagated_before_awinic() {
        let result = write_histen_with_awinic(
            Some(1),
            2,
            true,
            |_| Err("no write access".to_string()),
            |_| panic!("awinic must not run after histen failure"),
            |_| panic!("no log expected"),
        );
        assert_eq!(
            result,
            Err(HistenAwinicError::Histen("no write access".to_string()))
        );
    }
}

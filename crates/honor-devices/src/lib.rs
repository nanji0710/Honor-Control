//! Windows device and feature controllers for HonorMagicBook Helper.
//!
//! Every submodule mirrors a subsystem of the original C# application:
//!
//! * [`display`] – display topology, advanced colour, gamma ramps, DDC/CI
//!   brightness, internal WMI brightness, refresh rates, ICC profiles and the
//!   factory calibration tables.
//! * [`color`] – the IGCL 3D-LUT colour pipeline, colour-space mode table and
//!   screen-mode composition, plus the AMD ADL white point backend.
//! * [`eyecare`] – eye-care temperature gains, schedule and the natural-light
//!   brightness rhythm.
//! * [`input`] – HID enumeration, the Honor touchpad vendor channel and its
//!   report monitor, the touchscreen controller switch, the Windows-key hook
//!   service and standard key helpers.
//! * [`keepawake`] – `SetThreadExecutionState` hold with timed expiry and
//!   unplug policy.
//! * [`wallpaper`] – light/dark desktop wallpaper switching.
//!
//! Pure protocol and state-machine logic is kept in plain functions so it can
//! be tested without hardware. All `unsafe` Win32/COM calls live in private
//! platform helpers behind safe typed APIs.

pub mod color;
pub mod display;
pub mod eyecare;
pub mod input;
pub mod keepawake;
pub mod wallpaper;

pub use color::{
    ColorApplyOutcome, ColorError, EyeCareColorMode, EyeCareColorSpace, apply_color_pipeline,
    apply_screen_mode, available_color_spaces, build_color_lut, color_space_is_supported,
    is_color_pipeline_supported, is_screen_mode_supported, restore_native_color_pipeline,
};
pub use eyecare::{
    BrightnessRhythm, EyeCareTemperature, EyeCareToneController, RhythmTickOutcome,
    RhythmTickResult, SystemPowerStatus, eye_care_is_scheduled_off, eye_care_schedule_is_active,
    eye_care_wants_effect, is_natural_light_supported,
};

#[cfg(windows)]
pub(crate) mod win;

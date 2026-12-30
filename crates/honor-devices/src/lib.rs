//! Windows device and feature controllers for HonorMagicBook Helper.
//!
//! Every submodule mirrors a subsystem of the original C# application:
//!
//! * [`display`] – display topology, advanced colour, gamma ramps, DDC/CI
//!   brightness, internal WMI brightness, refresh rates, ICC profiles and the
//!   factory calibration tables.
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

pub mod display;
pub mod input;
pub mod keepawake;
pub mod wallpaper;

#[cfg(windows)]
pub(crate) mod win;

//! Pure domain logic for HonorMagicBook Helper.
//!
//! This crate has no Windows dependencies. Protocol encoding, parsers, state
//! machines and settings schemas live here so they can be unit-tested offline.

pub mod battery;
pub mod fan;
pub mod i18n;
pub mod performance;
pub mod privileged;
pub mod settings;
pub mod snapshot;
pub mod tiles;
pub mod tuning;
pub mod update;

mod xml;

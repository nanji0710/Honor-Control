//! Shared device discovery helpers (touchpad vendor link, touchscreen).

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use honor_devices::input::{TouchpadVendorLink, TouchscreenController};
use honor_core::settings::TouchpadEdgeGesture;
use serde_json::{json, Value};

pub fn touchpad_link() -> Arc<TouchpadVendorLink> {
    static LINK: OnceLock<Arc<TouchpadVendorLink>> = OnceLock::new();
    LINK.get_or_init(|| Arc::new(TouchpadVendorLink::new()))
        .clone()
}

#[derive(Debug, Clone, Copy)]
pub struct TouchpadSnapshot {
    pub supported: bool,
    pub force_pad: bool,
    pub gestures: [bool; 4],
}

pub fn touchpad_snapshot() -> TouchpadSnapshot {
    static CACHE: OnceLock<Mutex<Option<(TouchpadSnapshot, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((snapshot, at)) = *guard {
            if at.elapsed() < Duration::from_secs(5) {
                return snapshot;
            }
        }
    }
    let link = touchpad_link();
    let supported = link.is_supported();
    let force_pad = supported && link.supports_force_pad_feel();
    let gestures = [
        link.is_gesture_supported(TouchpadEdgeGesture::Brightness),
        link.is_gesture_supported(TouchpadEdgeGesture::Volume),
        link.is_gesture_supported(TouchpadEdgeGesture::ControlCenter),
        link.is_gesture_supported(TouchpadEdgeGesture::WindowCorners),
    ];
    let snapshot = TouchpadSnapshot {
        supported,
        force_pad,
        gestures,
    };
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((snapshot, Instant::now()));
    }
    snapshot
}

pub fn touchscreen_supported() -> bool {
    static CACHE: OnceLock<Mutex<Option<(bool, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((value, at)) = *guard {
            if at.elapsed() < Duration::from_secs(10) {
                return value;
            }
        }
    }
    let supported = TouchscreenController::is_supported();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((supported, Instant::now()));
    }
    supported
}

pub fn touchscreen_enabled() -> bool {
    if !touchscreen_supported() {
        return false;
    }
    TouchscreenController::is_enabled().unwrap_or(true)
}

pub fn init_device_probe() {
    std::thread::spawn(|| {
        let link = touchpad_link();
        link.try_query_capabilities();
        let _ = TouchscreenController::is_supported();
    });
}

pub fn touchpad_json() -> Value {
    let snapshot = touchpad_snapshot();
    let pressure = crate::store::read_string(
        honor_core::settings::keys::TOUCHPAD_PRESSURE,
    )
    .and_then(|text| honor_core::settings::TouchpadPressureSensitivity::parse(&text))
    .unwrap_or(honor_core::settings::TouchpadPressureSensitivity::High);
    let haptics = crate::store::read_string(honor_core::settings::keys::TOUCHPAD_HAPTICS)
        .and_then(|text| honor_core::settings::TouchpadHapticsLevel::parse(&text))
        .unwrap_or(honor_core::settings::TouchpadHapticsLevel::Medium);
    let gesture_enabled = |gesture: TouchpadEdgeGesture| {
        let key = honor_core::settings::touchpad_edge_gesture_key(gesture);
        match crate::store::read_u32(&key) {
            Some(value) => value != 0,
            None => true,
        }
    };
    let generation = if snapshot.supported && !snapshot.force_pad {
        "new"
    } else {
        "legacy"
    };
    json!({
        "generation": generation,
        "pressure": pressure.as_str(),
        "haptics": haptics.as_str(),
        "gestures": {
            "brightness": snapshot.supported && snapshot.gestures[0] && gesture_enabled(TouchpadEdgeGesture::Brightness),
            "volume": snapshot.supported && snapshot.gestures[1] && gesture_enabled(TouchpadEdgeGesture::Volume),
            "controlCenter": snapshot.supported && snapshot.gestures[2] && gesture_enabled(TouchpadEdgeGesture::ControlCenter),
            "windowCorners": snapshot.supported && snapshot.gestures[3] && gesture_enabled(TouchpadEdgeGesture::WindowCorners),
        },
    })
}

pub fn touchpad_capabilities() -> (bool, bool, [bool; 4]) {
    let snapshot = touchpad_snapshot();
    let supported = snapshot.supported;
    (supported, snapshot.force_pad, snapshot.gestures)
}

pub fn gesture_supported(gesture: TouchpadEdgeGesture) -> bool {
    let link = touchpad_link();
    link.is_supported() && link.is_gesture_supported(gesture)
}

pub fn touchpad_force_pad_device() -> Option<()> {
    touchpad_snapshot().force_pad.then_some(())
}

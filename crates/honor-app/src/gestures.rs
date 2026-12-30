//! Touchpad vendor gesture monitor and the user-mode actions the firmware leaves
//! to the host (brightness, volume, control panel, window corners).

use std::sync::{Arc, Mutex, OnceLock};

use honor_devices::input::{
    system_keys, TouchpadCallbacks, TouchpadEvent, TouchpadMonitor, TouchpadWindowCorner,
};

use crate::log;

static MONITOR: OnceLock<Mutex<Option<TouchpadMonitor>>> = OnceLock::new();

pub fn start(show_panel: impl Fn() + Send + Sync + 'static) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let show_panel = Arc::new(show_panel);
    std::thread::spawn(move || {
        loop {
            let link = crate::devices::touchpad_link();
            if !link.is_supported() {
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
            reapply_gestures();
            let callback_panel = show_panel.clone();
            let callbacks = TouchpadCallbacks::new(
                move |event| match event {
                    TouchpadEvent::BrightnessUp => {
                        let _ = honor_devices::display::BrightnessController::change(10);
                    }
                    TouchpadEvent::BrightnessDown => {
                        let _ = honor_devices::display::BrightnessController::change(-10);
                    }
                    TouchpadEvent::VolumeUp => system_keys::press_key(0xAF),
                    TouchpadEvent::VolumeDown => system_keys::press_key(0xAE),
                    TouchpadEvent::ControlCenter => callback_panel(),
                    TouchpadEvent::Corner(corner) => apply_corner_action(corner),
                    TouchpadEvent::Unknown(report) => {
                        log::info(&format!("Unhandled touchpad report: {report:02x?}"));
                    }
                    TouchpadEvent::Capabilities { supported_ids, .. } => {
                        log::info(&format!("Touchpad gestures supported: {supported_ids:?}"));
                    }
                    TouchpadEvent::Telemetry(_) | TouchpadEvent::ForeignReport { .. } => {}
                },
                |error| log::error(&format!("Touchpad reader error: {error}")),
            );
            let mut monitor = TouchpadMonitor::new(link, callbacks);
            match monitor.start() {
                Ok(true) => {
                    if let Ok(mut guard) = MONITOR
                        .get_or_init(|| Mutex::new(None))
                        .lock()
                    {
                        *guard = Some(monitor);
                    }
                    return;
                }
                Ok(false) => {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                }
                Err(error) => {
                    log::error(&format!("Could not start the touchpad monitor: {error}"));
                    return;
                }
            }
        }
    });
}

/// Restores the saved edge/corner gesture switches in the touchpad firmware.
/// The firmware can reset them on reconnect or resume, and defaults are on.
pub fn reapply_gestures() {
    use honor_core::settings::{touchpad_edge_gesture_key, TouchpadEdgeGesture};
    let link = crate::devices::touchpad_link();
    if !link.is_supported() {
        return;
    }
    for gesture in [
        TouchpadEdgeGesture::Brightness,
        TouchpadEdgeGesture::Volume,
        TouchpadEdgeGesture::ControlCenter,
        TouchpadEdgeGesture::WindowCorners,
    ] {
        if !link.is_gesture_supported(gesture) {
            continue;
        }
        let key = touchpad_edge_gesture_key(gesture);
        let stored = crate::store::read_u32(&key).map(|value| value != 0);
        let enabled = stored.unwrap_or(true);
        log::info(&format!(
            "Touchpad edge gesture {} = {} (0x{:02X})",
            gesture.as_str(),
            if enabled { "on" } else { "off" },
            gesture.raw()
        ));
        match link.send(gesture.raw() as u8, u8::from(enabled)) {
            Ok(()) => {
                if stored.is_none() {
                    crate::store::write_bool(&key, enabled);
                }
            }
            Err(error) => log::error(&format!(
                "Could not apply touchpad gesture {}: {error}",
                gesture.as_str()
            )),
        }
    }
}

fn apply_corner_action(corner: TouchpadWindowCorner) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindow, GetWindowLongW, IsIconic, IsWindowVisible,
        PostMessageW, GWL_STYLE, GW_OWNER, SC_CLOSE, SC_MINIMIZE, WM_CLOSE, WM_SYSCOMMAND,
        WS_MINIMIZEBOX,
    };
    unsafe {
        let window = GetForegroundWindow();
        if window.0.is_null() || !IsWindowVisible(window).as_bool() {
            return;
        }
        if !GetWindow(window, GW_OWNER).is_ok_and(|owner| owner.0.is_null()) {
            return;
        }
        if GetWindowLongW(window, GWL_STYLE) & WS_MINIMIZEBOX.0 as i32 == 0 {
            return;
        }
        if corner == TouchpadWindowCorner::TopLeft {
            if !IsIconic(window).as_bool() {
                let _ = PostMessageW(Some(window), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
            }
            return;
        }
        let process = foreground_process_name(window).unwrap_or_default();
        match process.as_str() {
            "msedge" | "chrome" | "goobrowser" => send_ctrl_w(),
            "qqlive" | "qyclient" => {
                let _ = PostMessageW(
                    Some(window),
                    WM_SYSCOMMAND,
                    WPARAM(SC_CLOSE as usize),
                    LPARAM(0),
                );
            }
            _ => {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn foreground_process_name(window: windows::Win32::Foundation::HWND) -> Option<String> {
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(process);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buffer[..size as usize]);
        let file = path.rsplit('\\').next().unwrap_or(&path);
        Some(
            file.trim_end_matches(".exe")
                .trim_end_matches(".EXE")
                .to_ascii_lowercase(),
        )
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
    fn GetAsyncKeyState(vk: i32) -> i16;
}

fn send_ctrl_w() {
    const VK_CONTROL: u8 = 0x11;
    const VK_W: u8 = 0x57;
    const VK_LWIN: i32 = 0x5B;
    const VK_RWIN: i32 = 0x5C;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    unsafe {
        // Sending Ctrl+W while the Windows key is held would trigger Win+Ctrl+W and
        // release into Start; skip instead of closing the wrong thing.
        if GetAsyncKeyState(VK_LWIN) < 0 || GetAsyncKeyState(VK_RWIN) < 0 {
            return;
        }
        keybd_event(VK_CONTROL, 0, 0, 0);
        keybd_event(VK_W, 0, 0, 0);
        keybd_event(VK_W, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_CONTROL, 0, KEYEVENTF_KEYUP, 0);
    }
}

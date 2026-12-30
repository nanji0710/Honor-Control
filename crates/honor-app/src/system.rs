//! User-mode system readings shared by the overview and status pages.

use std::sync::Mutex;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Debug, Clone, Copy, Default)]
pub struct PowerStatus {
    pub ac_online: bool,
    pub battery_percent: Option<u8>,
    pub charging: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemReadings {
    pub cpu_load_percent: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub power: PowerStatus,
}

struct CpuTimes {
    idle: u64,
    kernel: u64,
    user: u64,
    load: Option<f64>,
}

static CPU_STATE: Mutex<Option<CpuTimes>> = Mutex::new(None);

fn filetime_u64(value: FILETIME) -> u64 {
    (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
}

pub fn read_power_status() -> PowerStatus {
    let mut raw = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut raw) }.is_err() {
        return PowerStatus::default();
    }
    let battery_flag = raw.BatteryFlag;
    // 128 means no system battery; 255 means unknown.
    let has_battery = battery_flag != 128 && battery_flag != 255;
    let battery_percent = if has_battery && raw.BatteryLifePercent <= 100 {
        Some(raw.BatteryLifePercent)
    } else {
        None
    };
    PowerStatus {
        ac_online: raw.ACLineStatus == 1,
        battery_percent,
        charging: has_battery && (battery_flag & 0x08) != 0,
    }
}

pub fn read_memory() -> (Option<u64>, Option<u64>) {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return (None, None);
    }
    let total = status.ullTotalPhys;
    let used = total.saturating_sub(status.ullAvailPhys);
    (Some(used), Some(total))
}

/// Updates the CPU utilization estimate from kernel/user/idle tick deltas.
pub fn read_cpu_load_percent() -> Option<f64> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    if unsafe {
        GetSystemTimes(
            Some(&mut idle),
            Some(&mut kernel),
            Some(&mut user),
        )
    }
    .is_err()
    {
        return None;
    }
    let idle = filetime_u64(idle);
    let kernel = filetime_u64(kernel);
    let user = filetime_u64(user);
    let mut guard = CPU_STATE.lock().ok()?;
    let load = match guard.as_ref() {
        Some(previous) => {
            let idle_delta = idle.saturating_sub(previous.idle) as f64;
            let kernel_delta = kernel.saturating_sub(previous.kernel) as f64;
            let user_delta = user.saturating_sub(previous.user) as f64;
            // Kernel time includes idle time.
            let total = kernel_delta + user_delta;
            if total > 0.0 {
                Some(((1.0 - idle_delta / total) * 100.0).clamp(0.0, 100.0))
            } else {
                previous.load
            }
        }
        None => None,
    };
    *guard = Some(CpuTimes {
        idle,
        kernel,
        user,
        load,
    });
    load
}

pub fn read_system() -> SystemReadings {
    let (memory_used_bytes, memory_total_bytes) = read_memory();
    SystemReadings {
        cpu_load_percent: read_cpu_load_percent(),
        memory_used_bytes,
        memory_total_bytes,
        power: read_power_status(),
    }
}

fn guid_to_string(guid: windows::core::GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7]
    )
}

fn guid_from_string(text: &str) -> Option<windows::core::GUID> {
    let parts: Vec<&str> = text.trim().split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let data1 = u32::from_str_radix(parts[0], 16).ok()?;
    let data2 = u16::from_str_radix(parts[1], 16).ok()?;
    let data3 = u16::from_str_radix(parts[2], 16).ok()?;
    let tail = format!("{}{}", parts[3], parts[4]);
    if tail.len() != 16 {
        return None;
    }
    let mut bytes = [0u8; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&tail[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(windows::core::GUID {
        data1,
        data2,
        data3,
        data4: bytes,
    })
}

#[link(name = "powrprof")]
unsafe extern "system" {
    fn PowerGetActualOverlayScheme(overlay_scheme_guid: *mut windows::core::GUID) -> u32;
    fn PowerSetActiveOverlayScheme(overlay_scheme_guid: *const windows::core::GUID) -> u32;
}

/// Reads the active Windows power mode overlay GUID, mapped through honor-core.
pub fn active_windows_power_mode() -> honor_core::performance::WindowsPowerMode {
    let mut guid = windows::core::GUID::default();
    let status = unsafe { PowerGetActualOverlayScheme(&mut guid) };
    if status != 0 {
        return honor_core::performance::WindowsPowerMode::Balanced;
    }
    honor_core::performance::power_mode_from_overlay_guid(&guid_to_string(guid))
}

/// Sets the Windows power mode overlay (effective, not user-default overlay).
pub fn set_windows_power_mode(mode: honor_core::performance::WindowsPowerMode) -> Result<(), String> {
    let guid_text = honor_core::performance::overlay_guid(mode);
    let guid = guid_from_string(guid_text).ok_or_else(|| "Invalid overlay GUID.".to_string())?;
    let status = unsafe { PowerSetActiveOverlayScheme(&guid) };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("Windows rejected the power mode (Win32 code 0x{status:08X})."))
    }
}

// ---------------------------------------------------------------------------
// Windows light/dark app theme
// ---------------------------------------------------------------------------

pub fn read_windows_theme() -> &'static str {
    if honor_devices::wallpaper::system_theme_is_dark() {
        "dark"
    } else {
        "light"
    }
}

/// Changes the Windows app and system light/dark mode and notifies shell apps.
pub fn set_windows_theme(mode: &str) -> Result<(), String> {
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    let value = match mode.trim().to_ascii_lowercase().as_str() {
        "dark" => 0u32,
        "light" => 1u32,
        // System means leaving the Windows mode unchanged; the window still
        // reports the actual light/dark state.
        "system" => return Ok(()),
        _ => return Err("Invalid Windows theme mode.".to_string()),
    };
    let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let names = ["AppsUseLightTheme", "SystemUsesLightTheme"];
    unsafe {
        for name in names {
            let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = value.to_le_bytes();
            let status = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                windows::core::PCWSTR(subkey.as_ptr()),
                windows::core::PCWSTR(name_w.as_ptr()),
                windows::Win32::System::Registry::REG_DWORD.0,
                Some(bytes.as_ptr() as *const core::ffi::c_void),
                bytes.len() as u32,
            );
            if status.0 != 0 {
                return Err(format!(
                    "Windows rejected the theme setting (code {}).",
                    status.0
                ));
            }
        }
        let area: Vec<u16> = "ImmersiveColorSet"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut result = 0usize;
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(area.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut result),
        );
    }
    Ok(())
}

/// Windows BootId used to detect a reboot for one-time full charge restoration.
pub fn read_windows_boot_id() -> Option<i32> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        REG_DWORD, REG_VALUE_TYPE,
    };
    let subkey: Vec<u16> = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value: Vec<u16> = "BootId".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        );
        if status.0 != 0 {
            return None;
        }
        let mut ty = REG_VALUE_TYPE::default();
        let mut data = [0u8; 4];
        let mut size = 4u32;
        let query = RegQueryValueExW(
            key,
            windows::core::PCWSTR(value.as_ptr()),
            None,
            Some(&mut ty),
            Some(data.as_mut_ptr()),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if query.0 == 0 && ty == REG_DWORD && size >= 4 {
            Some(i32::from_le_bytes(data))
        } else {
            None
        }
    }
}

pub fn current_boot_stamp() -> String {
    let boot_id = read_windows_boot_id();
    let tick_ms = get_tick_count64() as i64;
    // Use the uptime-free UTC fallback only when BootId is absent.
    let now_utc_ticks = honor_core::snapshot::current_utc_ticks();
    honor_core::battery::format_boot_stamp(boot_id, now_utc_ticks, tick_ms)
}

pub fn rebooted_since(stamp: Option<&str>) -> bool {
    let tick_ms = get_tick_count64() as i64;
    honor_core::battery::has_rebooted_since(
        stamp,
        read_windows_boot_id(),
        tick_ms,
        honor_core::snapshot::current_utc_ticks(),
    )
}

fn get_tick_count64() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

// ---------------------------------------------------------------------------
// Network throughput (default-route adapter only)
// ---------------------------------------------------------------------------

use windows::Win32::NetworkManagement::IpHelper::{
    GetBestInterface, GetIfEntry2, MIB_IF_ROW2, IF_TYPE_SOFTWARE_LOOPBACK,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;

struct NetSample {
    interface_index: u32,
    received: u64,
    sent: u64,
    at: std::time::Instant,


}

static NET_STATE: Mutex<Option<NetSample>> = Mutex::new(None);

fn active_interface_index() -> Option<u32> {
    let destination = u32::from_be_bytes([1, 1, 1, 1]);
    let mut index = 0u32;
    let status = unsafe { GetBestInterface(destination, &mut index) };
    (status == 0 && index != 0).then_some(index)
}

fn read_interface_octets(index: u32) -> Option<(u64, u64)> {
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: index,
        ..Default::default()
    };
    let status = unsafe { GetIfEntry2(&mut row) };
    if status.0 != 0 || row.OperStatus != IfOperStatusUp || row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
        return None;
    }
    Some((row.InOctets, row.OutOctets))
}

/// Returns (download bytes/s, upload bytes/s), `None` until a baseline exists.
pub fn read_network_rates() -> (Option<f64>, Option<f64>) {
    let Some(index) = active_interface_index() else {
        if let Ok(mut guard) = NET_STATE.lock() {
            *guard = None;
        }
        return (None, None);
    };
    let Some((received, sent)) = read_interface_octets(index) else {
        if let Ok(mut guard) = NET_STATE.lock() {
            *guard = None;
        }
        return (None, None);
    };
    let now = std::time::Instant::now();
    let Ok(mut guard) = NET_STATE.lock() else {
        return (None, None);
    };
    let previous = guard.take();
    let rates = match previous {
        Some(previous)
            if previous.interface_index == index
                && received >= previous.received
                && sent >= previous.sent
                && now.duration_since(previous.at).as_secs_f64() > 0.1 =>
        {
            let elapsed = now.duration_since(previous.at).as_secs_f64();
            (
                Some((received - previous.received) as f64 / elapsed),
                Some((sent - previous.sent) as f64 / elapsed),
            )
        }
        _ => (None, None),
    };
    *guard = Some(NetSample {
        interface_index: index,
        received,
        sent,
        at: now,


    });
    rates
}

// ---------------------------------------------------------------------------
// CPU package power from the Windows RAPL energy meter counters (PDH)
// ---------------------------------------------------------------------------

#[repr(C)]
struct PdhFormattedCounterValue {
    status: u32,
    _padding: u32,
    value: f64,
}

#[link(name = "pdh")]
unsafe extern "system" {
    fn PdhOpenQueryW(data_source: *const u16, user_data: usize, query: *mut isize) -> u32;
    fn PdhAddEnglishCounterW(
        query: isize,
        path: *const u16,
        user_data: usize,
        counter: *mut isize,
    ) -> u32;
    fn PdhCollectQueryData(query: isize) -> u32;
    fn PdhGetFormattedCounterValue(
        counter: isize,
        format: u32,
        counter_type: *mut u32,
        value: *mut PdhFormattedCounterValue,
    ) -> u32;
    fn PdhCloseQuery(query: isize) -> u32;
}

unsafe impl Send for RaplCounter {}

struct RaplCounter {
    query: isize,
    counter: isize,
}

impl Drop for RaplCounter {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

static RAPL: Mutex<Option<Option<RaplCounter>>> = Mutex::new(None);
static RAPL_CACHE: Mutex<Option<(Option<f64>, std::time::Instant)>> = Mutex::new(None);

fn open_rapl_counter() -> Option<RaplCounter> {
    const INSTANCES: [&str; 4] = [
        "rapl_package0_pkg",
        "rapl_package1_pkg",
        "rapl_package2_pkg",
        "rapl_package3_pkg",
    ];
    for instance in INSTANCES {
        let mut query = 0isize;
        let status = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) };
        if status != 0 {
            return None;
        }
        let path: Vec<u16> = format!(r"\Energy Meter({instance})\Power")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut counter = 0isize;
        let added = unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) };
        if added == 0 {
            let _ = unsafe { PdhCollectQueryData(query) };
            return Some(RaplCounter { query, counter });
        }
        let _ = unsafe { PdhCloseQuery(query) };
    }
    None
}

/// CPU package power in watts, or `None` when RAPL counters are unavailable.
pub fn read_cpu_package_watts() -> Option<f64> {
    if let Ok(guard) = RAPL_CACHE.lock() {
        if let Some((value, at)) = *guard {
            if at.elapsed() < std::time::Duration::from_secs(2) {
                return value;
            }
        }
    }
    let Ok(mut rapl_guard) = RAPL.lock() else {
        return None;
    };
    if rapl_guard.is_none() {
        *rapl_guard = Some(open_rapl_counter());
    }
    let value = match rapl_guard.as_ref().and_then(Option::as_ref) {
        Some(counter) => {
            let collect = unsafe { PdhCollectQueryData(counter.query) };
            if collect != 0 {
                None
            } else {
                let mut formatted = PdhFormattedCounterValue {
                    status: 0,
                    _padding: 0,
                    value: 0.0,
                };
                let status = unsafe {
                    PdhGetFormattedCounterValue(counter.counter, 0x0000_0200, std::ptr::null_mut(), &mut formatted)
                };
                if status == 0 && (formatted.status == 0 || formatted.status == 1) {
                    let watts = formatted.value / 1000.0;
                    (watts.is_finite() && (0.0..300.0).contains(&watts)).then_some(watts)
                } else {
                    None
                }
            }
        }
        None => None,
    };
    drop(rapl_guard);
    if let Ok(mut guard) = RAPL_CACHE.lock() {
        *guard = Some((value, std::time::Instant::now()));
    }
    value
}

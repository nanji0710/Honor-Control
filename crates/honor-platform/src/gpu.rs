//! GPU/CPU vendor helpers: NVML sensor loading, HONOR HNSDK dynamic loading,
//! the staged CPU power-limit helper and the MNDevice graphics-mode helper.
//!
//! All vendor DLLs are loaded at runtime; nothing is statically linked. The
//! public API uses plain primitives and small local structs so parallel work on
//! `honor-core`/`honor-app` does not depend on internal types.

use std::ffi::{c_void, CString};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, CreateHardLinkW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LoadLibraryW, LOAD_WITH_ALTERED_SEARCH_PATH,
};

use crate::shell;

const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct DynamicLibrary {
    module: HMODULE,
}

// The module handle is only used to resolve symbols and to keep the DLL loaded;
// the Windows loader serializes LoadLibrary/GetProcAddress internally.
unsafe impl Send for DynamicLibrary {}
unsafe impl Sync for DynamicLibrary {}

impl DynamicLibrary {
    fn load(name: &str) -> Option<Self> {
        let wide_name = wide(name);
        let module = unsafe { LoadLibraryW(PCWSTR(wide_name.as_ptr())) }.ok()?;
        Some(Self { module })
    }

    fn load_with_altered_search_path(path: &Path) -> Option<Self> {
        let wide_path = wide(&path.to_string_lossy());
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR(wide_path.as_ptr()),
                None,
                LOAD_WITH_ALTERED_SEARCH_PATH,
            )
        }
        .ok()?;
        Some(Self { module })
    }

    fn symbol<T: Copy>(&self, name: &str) -> Option<T> {
        if std::mem::size_of::<T>() != std::mem::size_of::<usize>() {
            return None;
        }
        let c_name = CString::new(name).ok()?;
        let proc = unsafe {
            GetProcAddress(self.module, PCSTR(c_name.as_ptr().cast::<u8>()))
        }?;
        let raw = proc as usize;
        Some(unsafe { std::mem::transmute_copy::<usize, T>(&raw) })
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

fn wait_child(child: &mut Child, timeout: Duration) -> Result<bool, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(true),
            Ok(None) => {}
            Err(error) => return Err(error.to_string()),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn sync_file(source: &Path, destination: &Path) -> Result<(), String> {
    let source_meta = fs::metadata(source).map_err(|error| error.to_string())?;
    if let Ok(dest_meta) = fs::metadata(destination) {
        if dest_meta.len() == source_meta.len()
            && dest_meta.modified().ok() == source_meta.modified().ok()
        {
            return Ok(());
        }
        if let Err(error) = fs::remove_file(destination) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.to_string());
            }
        }
    }
    let dest_wide = wide(&destination.to_string_lossy());
    let src_wide = wide(&source.to_string_lossy());
    let linked = unsafe {
        CreateHardLinkW(
            PCWSTR(dest_wide.as_ptr()),
            PCWSTR(src_wide.as_ptr()),
            None,
        )
    }
    .is_ok();
    if !linked {
        fs::copy(source, destination).map_err(|error| error.to_string())?;
    }
    Ok(())
}

// ===========================================================================
// NVML GPU sensors
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuSensorValues {
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub temperature_c: Option<i32>,
    pub utilization_percent: Option<i32>,
    pub power_watts: Option<f64>,
}

impl GpuSensorValues {
    pub const EMPTY: Self = Self {
        memory_used_bytes: None,
        memory_total_bytes: None,
        temperature_c: None,
        utilization_percent: None,
        power_watts: None,
    };
}

impl Default for GpuSensorValues {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// NVML reports milliwatts; implausible values are rejected as missing.
pub fn parse_power_watts(milliwatts: u32) -> Option<f64> {
    if milliwatts > 1_000_000 {
        return None;
    }
    Some(((milliwatts as f64 / 1000.0) * 10.0).round() / 10.0)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type NvmlInitFn = unsafe extern "C" fn() -> i32;
type NvmlShutdownFn = unsafe extern "C" fn() -> i32;
type NvmlGetCountFn = unsafe extern "C" fn(*mut u32) -> i32;
type NvmlGetHandleFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type NvmlGetUtilizationFn = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type NvmlGetTemperatureFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type NvmlGetMemoryFn = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;
type NvmlGetPowerFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;

struct NvmlRuntime {
    _library: DynamicLibrary,
    device: usize,
    get_utilization: NvmlGetUtilizationFn,
    get_temperature: NvmlGetTemperatureFn,
    get_memory: NvmlGetMemoryFn,
    get_power: Option<NvmlGetPowerFn>,
    shutdown: NvmlShutdownFn,
    power_unsupported: bool,
}

impl NvmlRuntime {
    fn read(&mut self) -> GpuSensorValues {
        let device = self.device as *mut c_void;
        let mut values = GpuSensorValues::EMPTY;

        let mut memory = NvmlMemory::default();
        if unsafe { (self.get_memory)(device, &mut memory) } == 0 {
            values.memory_used_bytes = Some(memory.used);
            values.memory_total_bytes = Some(memory.total);
        }

        let mut temperature = 0u32;
        if unsafe { (self.get_temperature)(device, 0, &mut temperature) } == 0 && temperature <= 150 {
            values.temperature_c = Some(temperature as i32);
        }

        let mut utilization = NvmlUtilization::default();
        if unsafe { (self.get_utilization)(device, &mut utilization) } == 0 {
            values.utilization_percent = Some(utilization.gpu.min(100) as i32);
        }

        if !self.power_unsupported {
            match self.get_power {
                Some(get_power) => {
                    let mut milliwatts = 0u32;
                    if unsafe { get_power(device, &mut milliwatts) } == 0 {
                        values.power_watts = parse_power_watts(milliwatts);
                    }
                }
                None => self.power_unsupported = true,
            }
        }

        values
    }
}

impl Drop for NvmlRuntime {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
        }
    }
}

fn probe_nvml() -> Option<NvmlRuntime> {
    let library = DynamicLibrary::load("nvml.dll")?;
    let init: NvmlInitFn = library.symbol("nvmlInit_v2")?;
    let shutdown: NvmlShutdownFn = library.symbol("nvmlShutdown")?;
    let get_count: NvmlGetCountFn = library.symbol("nvmlDeviceGetCount_v2")?;
    let get_handle: NvmlGetHandleFn = library.symbol("nvmlDeviceGetHandleByIndex_v2")?;
    let get_utilization: NvmlGetUtilizationFn =
        library.symbol("nvmlDeviceGetUtilizationRates")?;
    let get_temperature: NvmlGetTemperatureFn =
        library.symbol("nvmlDeviceGetTemperature")?;
    let get_memory: NvmlGetMemoryFn = library.symbol("nvmlDeviceGetMemoryInfo")?;
    let get_power: Option<NvmlGetPowerFn> = library.symbol("nvmlDeviceGetPowerUsage");

    if unsafe { init() } != 0 {
        return None;
    }
    let mut count = 0u32;
    if unsafe { get_count(&mut count) } != 0 || count == 0 {
        unsafe {
            let _ = shutdown();
        }
        return None;
    }
    for index in 0..count {
        let mut device: *mut c_void = std::ptr::null_mut();
        if unsafe { get_handle(index, &mut device) } != 0 {
            continue;
        }
        let mut memory = NvmlMemory::default();
        if unsafe { get_memory(device, &mut memory) } == 0 && memory.total > 0 {
            return Some(NvmlRuntime {
                _library: library,
                device: device as usize,
                get_utilization,
                get_temperature,
                get_memory,
                get_power,
                shutdown,
                power_unsupported: get_power.is_none(),
            });
        }
    }
    unsafe {
        let _ = shutdown();
    }
    None
}

#[derive(Default)]
struct NvmlState {
    probed: bool,
    runtime: Option<NvmlRuntime>,
}

impl NvmlState {
    fn read(&mut self) -> GpuSensorValues {
        if !self.probed {
            self.probed = true;
            self.runtime = probe_nvml();
        }
        match self.runtime.as_mut() {
            Some(runtime) => runtime.read(),
            None => GpuSensorValues::EMPTY,
        }
    }
}

/// Dedicated NVML reader (probes once per instance, thread-safe).
pub struct GpuSensorReader {
    state: Mutex<NvmlState>,
}

impl GpuSensorReader {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(NvmlState::default()),
        }
    }

    pub fn read(&self) -> GpuSensorValues {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.read()
    }
}

impl Default for GpuSensorReader {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide NVML reader, mirroring the C# static probe.
pub fn read_gpu_sensors() -> GpuSensorValues {
    static SHARED: OnceLock<Mutex<NvmlState>> = OnceLock::new();
    let state = SHARED.get_or_init(|| Mutex::new(NvmlState::default()));
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.read()
}

/// Reads the first NVIDIA adapter name through NVML. Only call this from a
/// short-lived helper: the main UI process must never load `nvml.dll`.
pub fn probe_gpu_name() -> Option<String> {
    type NvmlGetNameFn = unsafe extern "C" fn(*mut c_void, *mut std::ffi::c_char, u32) -> i32;
    let library = DynamicLibrary::load("nvml.dll")?;
    let init: NvmlInitFn = library.symbol("nvmlInit_v2")?;
    let shutdown: NvmlShutdownFn = library.symbol("nvmlShutdown")?;
    let get_count: NvmlGetCountFn = library.symbol("nvmlDeviceGetCount_v2")?;
    let get_handle: NvmlGetHandleFn = library.symbol("nvmlDeviceGetHandleByIndex_v2")?;
    let get_name: NvmlGetNameFn = library.symbol("nvmlDeviceGetName")?;
    if unsafe { init() } != 0 {
        return None;
    }
    let mut result = None;
    let mut count = 0u32;
    if unsafe { get_count(&mut count) } == 0 && count > 0 {
        for index in 0..count {
            let mut device: *mut c_void = std::ptr::null_mut();
            if unsafe { get_handle(index, &mut device) } != 0 {
                continue;
            }
            let mut buffer = [0i8; 128];
            if unsafe { get_name(device, buffer.as_mut_ptr(), buffer.len() as u32) } == 0 {
                let text = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
                    .to_string_lossy()
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    result = Some(text);
                    break;
                }
            }
        }
    }
    unsafe {
        let _ = shutdown();
    }
    result
}

// ===========================================================================
// HONOR HNSDK
// ===========================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HnSdkCapabilities {
    pub fan_level_enable: bool,
    pub fan_level_count: i32,
    pub system_fan_support: bool,
    pub high_performance_mode_able: bool,
    pub hunter_mode_able: bool,
    pub mode_flags_available: bool,
    pub is_5070ti_gpu: bool,
    pub support_mode: i32,
}

/// Custom mode is only exposed on NVWA platforms whose mask sets bit 11
/// (NVWA mode list) and bit 4 (Hunter/custom option).
pub fn supports_basic_tuning(support_mode: i32) -> bool {
    ((support_mode >> 11) & 1) == 1 && ((support_mode >> 4) & 1) == 1
}

type HnsdkInitFn = unsafe extern "C" fn(i32) -> i32;
type HnsdkBoolFn = unsafe extern "C" fn() -> u8;
type HnsdkIntFn = unsafe extern "C" fn() -> i32;
type HnsdkSetIntFn = unsafe extern "C" fn(i32) -> i32;
type HnsdkSetTwoIntsFn = unsafe extern "C" fn(i32, i32) -> i32;
type HnsdkSetBasicOptimizeFn =
    unsafe extern "C" fn(i32, i32, i32, i32, i32, i32, i32, i32, i32, i32) -> i32;
type HnsdkFanSpeedFn = unsafe extern "system" fn(u8) -> i64;

fn hnsdk_candidate_paths(program_files: &Path) -> Vec<PathBuf> {
    vec![
        program_files.join("Honor").join("HunterCamp").join("HNSDK.dll"),
        program_files.join("HONOR").join("HunterCamp").join("HNSDK.dll"),
        program_files.join("HONOR").join("PCManager").join("HNSDK.dll"),
    ]
}

/// Installed HNSDK.dll candidate paths in the same order as `HonorHnsdk`,
/// checked under every plausible Program Files root.
pub fn hnsdk_candidate_paths_default() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for root in shell::program_files_dirs() {
        for candidate in hnsdk_candidate_paths(&root) {
            if !paths.contains(&candidate) {
                paths.push(candidate);
            }
        }
    }
    paths
}

fn invoke_bool(function: Option<HnsdkBoolFn>) -> bool {
    function
        .map(|f| unsafe { f() } != 0)
        .unwrap_or(false)
}

fn invoke_int(function: Option<HnsdkIntFn>) -> i32 {
    function.map(|f| unsafe { f() }).unwrap_or(0)
}

/// Loaded HONOR HNSDK with cached capability flags.
pub struct HnSdk {
    _library: DynamicLibrary,
    resolved_path: PathBuf,
    init_status: i32,
    capabilities: HnSdkCapabilities,
    get_gpu_overclock_g: Option<HnsdkIntFn>,
    get_gpu_overclock_m: Option<HnsdkIntFn>,
    set_gpu_overclock_g: Option<HnsdkSetIntFn>,
    set_gpu_overclock_m: Option<HnsdkSetIntFn>,
    adjust_smart_fan: Option<HnsdkSetIntFn>,
    set_basic_optimize_items: Option<HnsdkSetBasicOptimizeFn>,
    get_fan_speed: Option<HnsdkFanSpeedFn>,
    set_cpu_plx: Option<HnsdkSetTwoIntsFn>,
    set_tau: Option<HnsdkSetIntFn>,
    set_tcc: Option<HnsdkSetIntFn>,
}

impl HnSdk {
    /// Loads the first candidate path that exists, initializes it and reads caps.
    pub fn load_candidates() -> Option<Self> {
        for path in hnsdk_candidate_paths_default() {
            if !path.is_file() {
                continue;
            }
            if let Some(sdk) = Self::load_path(&path) {
                return Some(sdk);
            }
        }
        None
    }

    /// Loads one specific HNSDK.dll; returns None when loading or Init(1) fails.
    pub fn load_path(path: &Path) -> Option<Self> {
        let library = DynamicLibrary::load_with_altered_search_path(path)?;
        let init: HnsdkInitFn = library.symbol("HNSDK_Init")?;
        let is_fan_level_enable: Option<HnsdkBoolFn> =
            library.symbol("HNSDK_IsFanLevelEnable");
        let get_supported_fan_levels: Option<HnsdkIntFn> =
            library.symbol("HNSDK_GetHunterSurpportFanLevel");
        let is_system_fan_support: Option<HnsdkBoolFn> =
            library.symbol("HNSDK_IsSystemFanSupport");
        let is_high_performance_mode_able: Option<HnsdkBoolFn> =
            library.symbol("HNSDK_IsHighPerformanceModAble");
        let is_hunter_mode_able: Option<HnsdkBoolFn> =
            library.symbol("HNSDK_IsHunterModAble");
        let is_5070ti_gpu: Option<HnsdkBoolFn> = library.symbol("HNSDK_Is5070TiGpu");
        let get_gpu_overclock_g: Option<HnsdkIntFn> =
            library.symbol("HNSDK_GetGpuOverClockG");
        let get_gpu_overclock_m: Option<HnsdkIntFn> =
            library.symbol("HNSDK_GetGpuOverClockM");
        let set_gpu_overclock_g: Option<HnsdkSetIntFn> =
            library.symbol("HNSDK_SetGpuOverClockG");
        let set_gpu_overclock_m: Option<HnsdkSetIntFn> =
            library.symbol("HNSDK_SetGpuOverClockM");
        let adjust_smart_fan: Option<HnsdkSetIntFn> =
            library.symbol("HNSDK_AdjustSmartFan");
        let get_support_mode: Option<HnsdkIntFn> =
            library.symbol("HNSDK_GetSupportMode");
        let set_basic_optimize_items: Option<HnsdkSetBasicOptimizeFn> =
            library.symbol("HNSDK_SetBasicOptimizeItems");
        let get_fan_speed: Option<HnsdkFanSpeedFn> =
            library.symbol("HNSDK_GetFanSpeed");
        let set_cpu_plx: Option<HnsdkSetTwoIntsFn> = library.symbol("HNSDK_SetCPUPLx");
        let set_tau: Option<HnsdkSetIntFn> = library.symbol("HNSDK_SetTau");
        let set_tcc: Option<HnsdkSetIntFn> = library.symbol("HNSDK_SetTcc");

        let init_status = unsafe { init(1) };
        if init_status != 0 {
            return None;
        }

        let capabilities = HnSdkCapabilities {
            fan_level_enable: invoke_bool(is_fan_level_enable),
            fan_level_count: invoke_int(get_supported_fan_levels),
            system_fan_support: invoke_bool(is_system_fan_support),
            high_performance_mode_able: invoke_bool(is_high_performance_mode_able),
            hunter_mode_able: invoke_bool(is_hunter_mode_able),
            mode_flags_available: is_high_performance_mode_able.is_some()
                || is_hunter_mode_able.is_some(),
            is_5070ti_gpu: invoke_bool(is_5070ti_gpu),
            support_mode: invoke_int(get_support_mode),
        };

        Some(Self {
            _library: library,
            resolved_path: path.to_path_buf(),
            init_status,
            capabilities,
            get_gpu_overclock_g,
            get_gpu_overclock_m,
            set_gpu_overclock_g,
            set_gpu_overclock_m,
            adjust_smart_fan,
            set_basic_optimize_items,
            get_fan_speed,
            set_cpu_plx,
            set_tau,
            set_tcc,
        })
    }

    pub fn resolved_path(&self) -> &Path {
        &self.resolved_path
    }

    pub fn init_status(&self) -> i32 {
        self.init_status
    }

    pub fn capabilities(&self) -> HnSdkCapabilities {
        self.capabilities
    }

    pub fn is_fan_level_supported(&self) -> bool {
        self.capabilities.fan_level_enable
            && self.adjust_smart_fan.is_some()
            && self.capabilities.fan_level_count >= 2
    }

    /// Highest valid fan level (inclusive); values are 0..=fan_level_max().
    pub fn fan_level_max(&self) -> i32 {
        if self.capabilities.fan_level_count >= 2 {
            (self.capabilities.fan_level_count - 1).min(15)
        } else {
            0
        }
    }

    pub fn is_system_fan_supported(&self) -> bool {
        self.capabilities.system_fan_support && self.get_fan_speed.is_some()
    }

    pub fn is_basic_tuning_supported(&self) -> bool {
        self.set_basic_optimize_items.is_some()
            && supports_basic_tuning(self.capabilities.support_mode)
    }

    pub fn is_cpu_power_limit_supported(&self) -> bool {
        self.set_cpu_plx.is_some()
            && self.set_tau.is_some()
            && self.set_tcc.is_some()
            && (self.capabilities.high_performance_mode_able
                || self.capabilities.hunter_mode_able)
    }

    pub fn is_gpu_overclock_supported(&self) -> bool {
        self.set_gpu_overclock_g.is_some() && self.set_gpu_overclock_m.is_some()
    }

    pub fn is_5070ti_gpu(&self) -> bool {
        self.capabilities.is_5070ti_gpu
    }

    pub fn supports_high_performance_mode(&self) -> bool {
        self.capabilities.high_performance_mode_able
    }

    pub fn supports_hunter_mode(&self) -> bool {
        self.capabilities.hunter_mode_able
    }

    /// False when the installed SDK predates the per-mode query exports; the
    /// caller then falls back to the BIOS mode read instead of treating both
    /// flags as unsupported.
    pub fn mode_flags_available(&self) -> bool {
        self.capabilities.mode_flags_available
    }

    pub fn support_mode(&self) -> i32 {
        self.capabilities.support_mode
    }

    pub fn fan_level_count(&self) -> i32 {
        self.capabilities.fan_level_count
    }

    /// Applies both GPU offsets in MHz (converted to kHz); a half-applied pair
    /// is cleared again before returning failure.
    pub fn set_gpu_overclock(&self, core_mhz: i32, memory_mhz: i32) -> (bool, i32) {
        let (Some(set_core), Some(set_memory)) =
            (self.set_gpu_overclock_g, self.set_gpu_overclock_m)
        else {
            return (false, -1);
        };
        let core_status = unsafe { set_core(core_mhz.saturating_mul(1000)) };
        let memory_status = unsafe { set_memory(memory_mhz.saturating_mul(1000)) };
        let _readback = self.gpu_overclock_readback();
        if core_status == 0 && memory_status == 0 {
            return (true, 0);
        }
        unsafe {
            let _ = set_core(0);
            let _ = set_memory(0);
        }
        (
            false,
            if core_status != 0 {
                core_status
            } else {
                memory_status
            },
        )
    }

    pub fn gpu_overclock_readback(&self) -> Option<(i32, i32)> {
        let get_g = self.get_gpu_overclock_g?;
        let get_m = self.get_gpu_overclock_m?;
        Some(unsafe { (get_g(), get_m()) })
    }

    pub fn adjust_fan_level(&self, level: i32) -> (bool, i32) {
        if !self.capabilities.fan_level_enable {
            return (false, -1);
        }
        let Some(adjust) = self.adjust_smart_fan else {
            return (false, -2);
        };
        if !(0..=self.fan_level_max()).contains(&level) {
            return (false, -2);
        }
        let status = unsafe { adjust(level) };
        (status == 0, status)
    }

    pub fn set_basic_optimize_items(&self, values: [i32; 10]) -> (bool, i32) {
        let Some(apply) = self.set_basic_optimize_items else {
            return (false, -1);
        };
        let status = unsafe {
            apply(
                values[0], values[1], values[2], values[3], values[4], values[5], values[6],
                values[7], values[8], values[9],
            )
        };
        (status == 0, status)
    }

    /// Fan speed by HNSDK index: 0 CPU, 1 GPU, 2 system when present.
    pub fn get_fan_speed(&self, fan_id: u8) -> Option<i32> {
        let read = self.get_fan_speed?;
        let speed = unsafe { read(fan_id) };
        if (0..100_000).contains(&speed) {
            Some(speed as i32)
        } else {
            None
        }
    }

    /// Applies PL1/PL2/Tau/TCC through the granular HNSDK exports. The caller
    /// must run this in a process whose directory contains OS2SOCService.dll.
    pub fn apply_cpu_power_limits(
        &self,
        pl1: i32,
        pl2: i32,
        tau: i32,
        tcc: i32,
    ) -> Result<(), String> {
        let (Some(set_plx), Some(set_tau), Some(set_tcc)) =
            (self.set_cpu_plx, self.set_tau, self.set_tcc)
        else {
            return Err("HNSDK CPU limit exports are unavailable".to_string());
        };
        let plx_status = unsafe { set_plx(pl1, pl2) };
        if plx_status != 0 {
            return Err(format!("HNSDK_SetCPUPLx returned {plx_status}"));
        }
        let tau_status = unsafe { set_tau(tau) };
        if tau_status != 0 {
            return Err(format!("HNSDK_SetTau returned {tau_status}"));
        }
        let tcc_status = unsafe { set_tcc(tcc) };
        if tcc_status != 0 {
            return Err(format!("HNSDK_SetTcc returned {tcc_status}"));
        }
        Ok(())
    }
}

// ===========================================================================
// CPU power limit helper staging
// ===========================================================================

pub const CPU_POWER_HELPER_ARGUMENT: &str = "--cpu-power-limits-helper";
pub const CPU_HELPER_DIR: &str = "CpuPowerHelper";
pub const CPU_HELPER_EXE_NAME: &str = "HonorMagicBookHelper.exe";
pub const OS2SOC_DLL_NAME: &str = "OS2SOCService.dll";
pub const CPU_HELPER_TIMEOUT: Duration = Duration::from_secs(15);

fn os2soc_candidate_paths(program_files: &Path, hnsdk_path: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(hnsdk) = hnsdk_path {
        if let Some(dir) = hnsdk.parent() {
            paths.push(dir.join(OS2SOC_DLL_NAME));
        }
    }
    paths.push(
        program_files
            .join("Honor")
            .join("HunterCamp")
            .join(OS2SOC_DLL_NAME),
    );
    paths.push(
        program_files
            .join("HONOR")
            .join("HunterCamp")
            .join(OS2SOC_DLL_NAME),
    );
    paths.push(
        program_files
            .join("Honor")
            .join("PCManager")
            .join("plugins")
            .join(OS2SOC_DLL_NAME),
    );
    paths.push(
        program_files
            .join("HONOR")
            .join("PCManager")
            .join("plugins")
            .join(OS2SOC_DLL_NAME),
    );
    paths.push(
        program_files
            .join("Honor")
            .join("BasicService")
            .join("plugins")
            .join(OS2SOC_DLL_NAME),
    );
    paths
}

/// Locates OS2SOCService.dll next to HNSDK (explicitly given or found in a
/// standard install location) or in the standard
/// HunterCamp/PCManager/BasicService install locations.
pub fn resolve_os2soc_path(hnsdk_path: Option<&Path>) -> Option<PathBuf> {
    let program_files = shell::program_files_dir();
    if let Some(path) = hnsdk_path {
        if let Some(found) = os2soc_candidate_paths(&program_files, Some(path))
            .into_iter()
            .find(|candidate| candidate.is_file())
        {
            return Some(found);
        }
    }
    let detected_hnsdk = hnsdk_candidate_paths(&program_files)
        .into_iter()
        .find(|candidate| candidate.is_file());
    os2soc_candidate_paths(&program_files, detected_hnsdk.as_deref())
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Parses the comma-separated `PL1,PL2,Tau,TCC` helper/task value.
pub fn parse_cpu_power_values(text: &str) -> Option<(i32, i32, i32, i32)> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
        parts[3].parse().ok()?,
    ))
}

pub fn format_cpu_power_values(pl1: i32, pl2: i32, tau: i32, tcc: i32) -> String {
    format!("{pl1},{pl2},{tau},{tcc}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuHelperResult {
    pub ok: bool,
    pub error: Option<String>,
}

pub fn encode_cpu_helper_result(ok: bool, error: Option<&str>) -> String {
    if ok {
        "ok\r\n".to_string()
    } else {
        let detail = error
            .unwrap_or("")
            .replace('\r', " ")
            .replace('\n', " ");
        format!("err\r\n{detail}\r\n")
    }
}

pub fn parse_cpu_helper_result(content: &str) -> CpuHelperResult {
    let lines: Vec<&str> = content.lines().collect();
    if lines.first().copied() == Some("ok") {
        return CpuHelperResult {
            ok: true,
            error: None,
        };
    }
    let detail = lines
        .get(1)
        .copied()
        .filter(|line| !line.trim().is_empty());
    CpuHelperResult {
        ok: false,
        error: Some(
            detail
                .map(str::to_string)
                .unwrap_or_else(|| "The CPU power limit helper failed.".to_string()),
        ),
    }
}

/// Entry point of the staged CPU helper. `args` are the process arguments
/// after the executable name: `[--cpu-power-limits-helper, PL1,PL2,Tau,TCC, resultFile]`.
pub fn run_cpu_power_helper_from_args(args: &[String]) -> i32 {
    if args.len() < 3 {
        return 2;
    }
    let Some((pl1, pl2, tau, tcc)) = parse_cpu_power_values(&args[1]) else {
        return 2;
    };
    let (ok, error) = match HnSdk::load_candidates() {
        Some(sdk) => match sdk.apply_cpu_power_limits(pl1, pl2, tau, tcc) {
            Ok(()) => (true, None),
            Err(message) => (false, Some(message)),
        },
        None => (
            false,
            Some("HNSDK CPU limit exports are unavailable".to_string()),
        ),
    };
    let encoded = encode_cpu_helper_result(ok, error.as_deref());
    let _ = fs::write(&args[2], encoded);
    0
}

pub fn cpu_helper_paths(data_dir: &Path) -> (PathBuf, PathBuf) {
    let helper_dir = data_dir.join(CPU_HELPER_DIR);
    (
        helper_dir.join(CPU_HELPER_EXE_NAME),
        helper_dir.join(OS2SOC_DLL_NAME),
    )
}

/// Stages the current exe and OS2SOCService.dll under
/// `%LOCALAPPDATA%\HonorMagicBookHelper\CpuPowerHelper`.
pub fn stage_cpu_power_helper() -> Result<PathBuf, String> {
    let source = shell::current_exe_path().map_err(|error| error.to_string())?;
    let os2soc = resolve_os2soc_path(None).ok_or_else(|| "OS2SOCService.dll was not found.".to_string())?;
    let (helper, helper_dll) = cpu_helper_paths(&shell::local_data_dir());
    let helper_dir = helper
        .parent()
        .ok_or_else(|| "Could not prepare the CPU power limit helper.".to_string())?;
    fs::create_dir_all(helper_dir)
        .map_err(|error| format!("Could not stage the CPU power limit helper: {error}"))?;
    sync_file(&source, &helper)
        .map_err(|_| "Could not update the CPU power limit helper.".to_string())?;
    sync_file(&os2soc, &helper_dll).map_err(|_| {
        "Could not copy OS2SOCService.dll next to the CPU power limit helper.".to_string()
    })?;
    Ok(helper)
}

/// Runs the staged helper in the current token and parses its result file.
pub fn apply_cpu_power_limits_via_helper(
    pl1: i32,
    pl2: i32,
    tau: i32,
    tcc: i32,
) -> Result<(), String> {
    let helper = stage_cpu_power_helper()?;
    let result_file = std::env::temp_dir().join(format!(
        "HonorMagicBookHelper.cpulimit.{}.txt",
        shell::new_guid_hex()
    ));
    let outcome = (|| -> Result<(), String> {
        let mut command = Command::new(&helper);
        command
            .arg(CPU_POWER_HELPER_ARGUMENT)
            .arg(format_cpu_power_values(pl1, pl2, tau, tcc))
            .arg(&result_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW_FLAG);
        let mut child = command
            .spawn()
            .map_err(|_| "Could not start the CPU power limit helper.".to_string())?;
        if !wait_child(&mut child, CPU_HELPER_TIMEOUT)? {
            return Err("The CPU power limit helper did not respond.".to_string());
        }
        if !result_file.is_file() {
            return Err("The CPU power limit helper returned no result.".to_string());
        }
        let content = fs::read_to_string(&result_file).map_err(|error| error.to_string())?;
        let result = parse_cpu_helper_result(&content);
        if result.ok {
            Ok(())
        } else {
            Err(result
                .error
                .unwrap_or_else(|| "The CPU power limit helper failed.".to_string()))
        }
    })();
    let _ = fs::remove_file(&result_file);
    outcome
}

// ===========================================================================
// MNDevice graphics mode helper
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GpuMode {
    Integrated = 0,
    Discrete = 1,
    Hybrid = 2,
}

impl GpuMode {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Integrated),
            1 => Some(Self::Discrete),
            2 => Some(Self::Hybrid),
            _ => None,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_i32(raw: i32) -> Option<Self> {
        u8::try_from(raw).ok().and_then(Self::from_u8)
    }
}

pub const GPU_MODE_HELPER_ARGUMENT: &str = "--gpu-mode-helper";
pub const GPU_MODE_HELPER_DIR: &str = "GpuModeHelper";
pub const GPU_MODE_HELPER_NAME: &str = "HnPerfPowerNexus.exe";
pub const MN_DEVICE_PATH: &str = r"\\.\MNDevice";
pub const IOCTL_MN_DEVICE: u32 = 0x8000_2000;
pub const GPU_MODE_QUERY_COMMAND: u32 = 0x0000_2B06;
pub const GPU_MODE_SET_COMMAND: u32 = 0x0000_3A06;
pub const GPU_MODE_HELPER_TIMEOUT: Duration = Duration::from_secs(8);

pub fn build_query_packed() -> u32 {
    GPU_MODE_QUERY_COMMAND
}

pub fn build_set_packed(mode: GpuMode) -> u32 {
    GPU_MODE_SET_COMMAND | ((mode.as_u8() as u32) << 16)
}

/// The 8-byte MNDevice input: version 1 followed by the packed command.
pub fn pack_ioctl_input(packed: u32) -> [u8; 8] {
    let mut input = [0u8; 8];
    input[..4].copy_from_slice(&1u32.to_le_bytes());
    input[4..].copy_from_slice(&packed.to_le_bytes());
    input
}

fn gpu_mode_failure(raw: u32) -> String {
    format!("The firmware rejected the graphics mode command (0x{raw:08X}).")
}

/// Decodes the 32-bit query output (function result byte 0, mode byte 1).
pub fn decode_query(raw: u32) -> Result<GpuMode, String> {
    let function_result = (raw & 0xFF) as u8;
    let mode = ((raw >> 8) & 0xFF) as u8;
    if function_result != 0 {
        return Err(gpu_mode_failure(raw));
    }
    GpuMode::from_u8(mode).ok_or_else(|| gpu_mode_failure(raw))
}

/// Decodes the 32-bit set output (function result byte 0, next-boot mode byte 1).
pub fn decode_set(requested: GpuMode, raw: u32) -> Result<GpuMode, String> {
    let function_result = (raw & 0xFF) as u8;
    let next = ((raw >> 8) & 0xFF) as u8;
    if function_result != 0 || next != requested.as_u8() {
        return Err(gpu_mode_failure(raw));
    }
    Ok(requested)
}

/// A missing device (Win32 2/3) means unsupported; any other open error means
/// the driver exists but refused this image path, which still counts as supported.
pub fn gpu_mode_available_from_open_code(open_error_code: u32) -> bool {
    !matches!(
        open_error_code,
        code if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_PATH_NOT_FOUND.0
    )
}

/// True when `\\.\MNDevice` is present (driver refusal of this image path is
/// not treated as unsupported).
pub fn is_gpu_mode_supported() -> bool {
    let path_wide = wide(MN_DEVICE_PATH);
    match unsafe {
        CreateFileW(
            PCWSTR(path_wide.as_ptr()),
            0xC000_0000,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        Ok(handle) => {
            let _guard = OwnedHandle(handle);
            true
        }
        Err(error) => gpu_mode_available_from_open_code(crate::win32_error_code(&error)),
    }
}

fn send_ioctl(packed: u32) -> Result<u32, String> {
    let path_wide = wide(MN_DEVICE_PATH);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path_wide.as_ptr()),
            0xC000_0000,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|error| format!("Could not open MNDevice (Win32 {}).", crate::win32_error_code(&error)))?;
    let _guard = OwnedHandle(handle);

    let input = pack_ioctl_input(packed);
    let mut output = [0u8; 4];
    let mut transferred = 0u32;
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_MN_DEVICE,
            Some(input.as_ptr().cast()),
            input.len() as u32,
            Some(output.as_mut_ptr().cast()),
            output.len() as u32,
            Some(&mut transferred),
            None,
        )
    }
    .map_err(|error| {
        format!(
            "The graphics mode command failed (Win32 {}).",
            crate::win32_error_code(&error)
        )
    })?;
    if transferred < 4 {
        return Err("The firmware returned a short response.".to_string());
    }
    Ok(u32::from_le_bytes(output))
}

pub fn query_gpu_mode_device() -> Result<GpuMode, String> {
    let raw = send_ioctl(build_query_packed())?;
    decode_query(raw)
}

pub fn set_gpu_mode_device(mode: GpuMode) -> Result<GpuMode, String> {
    let raw = send_ioctl(build_set_packed(mode))?;
    decode_set(mode, raw)
}

pub fn gpu_mode_helper_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join(GPU_MODE_HELPER_DIR)
        .join("HONOR")
        .join("PCManager")
        .join(GPU_MODE_HELPER_NAME)
}

/// Stages a hard link (or copy across volumes) of the current executable as
/// `HnPerfPowerNexus.exe`, the only image path MNDevice.sys accepts.
pub fn stage_gpu_mode_helper() -> Result<PathBuf, String> {
    let source = shell::current_exe_path().map_err(|error| error.to_string())?;
    let helper = gpu_mode_helper_path(&shell::local_data_dir());
    let helper_dir = helper
        .parent()
        .ok_or_else(|| "Could not stage the graphics mode helper.".to_string())?;
    fs::create_dir_all(helper_dir)
        .map_err(|error| format!("Could not stage the graphics mode helper: {error}"))?;
    sync_file(&source, &helper)
        .map_err(|error| format!("Could not stage the graphics mode helper: {error}"))?;
    Ok(helper)
}

fn write_gpu_helper_result(
    result_file: &Path,
    ok: bool,
    mode: Option<GpuMode>,
    error: Option<&str>,
) {
    let status = if ok { "ok" } else { "err" };
    let mode_text = mode
        .map(|value| value.as_u8().to_string())
        .unwrap_or_default();
    let error_text = error
        .unwrap_or("")
        .replace('\r', " ")
        .replace('\n', " ");
    let _ = fs::write(result_file, format!("{status}\r\n{mode_text}\r\n{error_text}"));
}

/// Entry point of the staged graphics-mode helper. `args` are the arguments
/// after the executable name: `[--gpu-mode-helper, get|set, [mode], resultFile]`.
pub fn run_gpu_mode_helper_from_args(args: &[String]) -> i32 {
    if args.len() < 3 {
        return 2;
    }
    match args[1].as_str() {
        "set" => {
            if args.len() < 4 {
                return 2;
            }
            let Some(raw) = args[2].trim().parse::<i32>().ok() else {
                return 2;
            };
            let Some(mode) = GpuMode::from_i32(raw) else {
                return 2;
            };
            match set_gpu_mode_device(mode) {
                Ok(confirmed) => {
                    write_gpu_helper_result(Path::new(&args[3]), true, Some(confirmed), None)
                }
                Err(error) => {
                    write_gpu_helper_result(Path::new(&args[3]), false, None, Some(&error))
                }
            }
            0
        }
        "get" => {
            match query_gpu_mode_device() {
                Ok(mode) => {
                    write_gpu_helper_result(Path::new(&args[2]), true, Some(mode), None)
                }
                Err(error) => {
                    write_gpu_helper_result(Path::new(&args[2]), false, None, Some(&error))
                }
            }
            0
        }
        _ => 2,
    }
}

/// Parses the three-line result file written by the staged helper.
pub fn parse_gpu_helper_result(content: &str) -> Result<GpuMode, String> {
    let lines: Vec<&str> = content.lines().collect();
    if lines.len() < 2 || lines[0] != "ok" {
        let detail = lines
            .get(2)
            .copied()
            .filter(|line| !line.trim().is_empty());
        return Err(detail
            .map(str::to_string)
            .unwrap_or_else(|| "The graphics mode command failed.".to_string()));
    }
    let mode_text = lines[1];
    if !mode_text.is_empty() {
        if let Ok(raw) = mode_text.trim().parse::<i32>() {
            if let Some(mode) = GpuMode::from_i32(raw) {
                return Ok(mode);
            }
        }
    }
    Err("The graphics mode helper returned an unknown mode.".to_string())
}

fn run_gpu_mode_helper(operation: &str, mode: Option<GpuMode>) -> Result<GpuMode, String> {
    let helper = stage_gpu_mode_helper()?;
    let result_file = std::env::temp_dir().join(format!(
        "HonorMagicBookHelper.gpu.{}.txt",
        shell::new_guid_hex()
    ));
    let outcome = (|| -> Result<GpuMode, String> {
        let mut command = Command::new(&helper);
        command
            .arg(GPU_MODE_HELPER_ARGUMENT)
            .arg(operation);
        if let Some(mode) = mode {
            command.arg(mode.as_u8().to_string());
        }
        command
            .arg(&result_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW_FLAG);
        let mut child = command
            .spawn()
            .map_err(|_| "Could not start the graphics mode helper.".to_string())?;
        if !wait_child(&mut child, GPU_MODE_HELPER_TIMEOUT)? {
            return Err("The graphics mode helper did not respond.".to_string());
        }
        if !result_file.is_file() {
            return Err("The graphics mode helper returned no result.".to_string());
        }
        let content = fs::read_to_string(&result_file).map_err(|error| error.to_string())?;
        parse_gpu_helper_result(&content)
    })();
    let _ = fs::remove_file(&result_file);
    outcome
}

/// Queries the current graphics mode through the staged HnPerfPowerNexus helper.
pub fn query_gpu_mode() -> Result<GpuMode, String> {
    let mode = run_gpu_mode_helper("get", None)?;
    Ok(mode)
}

/// Writes the next-boot graphics mode through the staged helper and confirms
/// the firmware reported the requested target.
pub fn set_gpu_mode(mode: GpuMode) -> Result<GpuMode, String> {
    let confirmed = run_gpu_mode_helper("set", Some(mode))?;
    if confirmed != mode {
        return Err("The helper did not confirm the graphics mode.".to_string());
    }
    Ok(confirmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvml_power_parsing_rounds_to_one_decimal_and_filters_garbage() {
        assert_eq!(parse_power_watts(0), Some(0.0));
        assert_eq!(parse_power_watts(12_500), Some(12.5));
        assert_eq!(parse_power_watts(12_340), Some(12.3));
        assert_eq!(parse_power_watts(12_360), Some(12.4));
        assert_eq!(parse_power_watts(1_000_000), Some(1000.0));
        assert_eq!(parse_power_watts(1_000_001), None);
    }

    #[test]
    fn basic_tuning_requires_nvwa_bits_11_and_4() {
        assert!(supports_basic_tuning(0x810));
        assert!(!supports_basic_tuning(0x800));
        assert!(!supports_basic_tuning(0x010));
        assert!(!supports_basic_tuning(0));
    }

    #[test]
    fn gpu_mode_packing_matches_csharp() {
        assert_eq!(build_query_packed(), 0x2B06);
        assert_eq!(build_set_packed(GpuMode::Integrated), 0x3A06);
        assert_eq!(build_set_packed(GpuMode::Discrete), 0x0001_3A06);
        assert_eq!(build_set_packed(GpuMode::Hybrid), 0x0002_3A06);
        assert_eq!(
            pack_ioctl_input(0x0001_3A06),
            [1, 0, 0, 0, 0x06, 0x3A, 0x01, 0x00]
        );
    }

    #[test]
    fn gpu_mode_query_decode() {
        assert_eq!(decode_query(0x0000_0000), Ok(GpuMode::Integrated));
        assert_eq!(decode_query(0x0000_0100), Ok(GpuMode::Discrete));
        assert_eq!(decode_query(0x0000_0200), Ok(GpuMode::Hybrid));
        assert!(decode_query(0x0000_0300).is_err());
        assert!(decode_query(0x0000_0001).is_err());
    }

    #[test]
    fn gpu_mode_set_decode_requires_requested_next_mode() {
        assert_eq!(
            decode_set(GpuMode::Discrete, 0x0000_0100),
            Ok(GpuMode::Discrete)
        );
        assert!(decode_set(GpuMode::Discrete, 0x0000_0000).is_err());
        assert!(decode_set(GpuMode::Discrete, 0x0000_0101).is_err());
    }

    #[test]
    fn gpu_mode_support_ignores_driver_path_refusal() {
        assert!(!gpu_mode_available_from_open_code(2));
        assert!(!gpu_mode_available_from_open_code(3));
        assert!(gpu_mode_available_from_open_code(537));
        assert!(gpu_mode_available_from_open_code(5));
    }

    #[test]
    fn helper_paths_are_staged_under_local_app_data() {
        let data = Path::new(r"C:\Users\u\AppData\Local\HonorMagicBookHelper");
        let gpu = gpu_mode_helper_path(data);
        assert_eq!(
            gpu,
            data.join("GpuModeHelper")
                .join("HONOR")
                .join("PCManager")
                .join("HnPerfPowerNexus.exe")
        );
        let (helper, dll) = cpu_helper_paths(data);
        assert_eq!(helper, data.join("CpuPowerHelper").join("HonorMagicBookHelper.exe"));
        assert_eq!(dll, data.join("CpuPowerHelper").join("OS2SOCService.dll"));
    }

    #[test]
    fn hnsdk_and_os2soc_candidates_follow_csharp_order() {
        let pf = Path::new(r"C:\Program Files");
        let hnsdk = hnsdk_candidate_paths(pf);
        assert_eq!(hnsdk[0], pf.join("Honor").join("HunterCamp").join("HNSDK.dll"));
        assert_eq!(hnsdk[1], pf.join("HONOR").join("HunterCamp").join("HNSDK.dll"));
        assert_eq!(hnsdk[2], pf.join("HONOR").join("PCManager").join("HNSDK.dll"));

        let os2soc = os2soc_candidate_paths(pf, Some(Path::new(r"C:\Custom\HNSDK.dll")));
        assert_eq!(os2soc[0], Path::new(r"C:\Custom\OS2SOCService.dll"));
        assert_eq!(
            os2soc[1],
            pf.join("Honor").join("HunterCamp").join("OS2SOCService.dll")
        );
        assert_eq!(
            os2soc.last().unwrap(),
            &pf.join("Honor")
                .join("BasicService")
                .join("plugins")
                .join("OS2SOCService.dll")
        );
    }

    #[test]
    fn cpu_helper_values_roundtrip() {
        assert_eq!(parse_cpu_power_values("45,65,28,95"), Some((45, 65, 28, 95)));
        assert_eq!(
            parse_cpu_power_values(" 45 , 65 , 28 , 95 "),
            Some((45, 65, 28, 95))
        );
        assert_eq!(parse_cpu_power_values("45,65,28"), None);
        assert_eq!(parse_cpu_power_values("45,65,28,x"), None);
        assert_eq!(format_cpu_power_values(45, 65, 28, 95), "45,65,28,95");
    }

    #[test]
    fn cpu_helper_result_file_format() {
        let ok = encode_cpu_helper_result(true, None);
        assert_eq!(
            parse_cpu_helper_result(&ok),
            CpuHelperResult {
                ok: true,
                error: None
            }
        );
        let err = encode_cpu_helper_result(false, Some("line1\nline2"));
        let parsed = parse_cpu_helper_result(&err);
        assert!(!parsed.ok);
        assert_eq!(parsed.error.as_deref(), Some("line1 line2"));
        let parsed = parse_cpu_helper_result("err\r\n");
        assert!(!parsed.ok);
        assert_eq!(
            parsed.error.as_deref(),
            Some("The CPU power limit helper failed.")
        );
    }

    #[test]
    fn gpu_helper_result_format() {
        assert_eq!(parse_gpu_helper_result("ok\r\n1\r\n"), Ok(GpuMode::Discrete));
        assert_eq!(
            parse_gpu_helper_result("err\r\n\r\nfirmware rejected"),
            Err("firmware rejected".to_string())
        );
        assert_eq!(
            parse_gpu_helper_result("err\r\n"),
            Err("The graphics mode command failed.".to_string())
        );
        assert_eq!(
            parse_gpu_helper_result("ok\r\n9\r\n"),
            Err("The graphics mode helper returned an unknown mode.".to_string())
        );
    }

    #[test]
    fn gpu_mode_arg_values_accept_only_zero_to_two() {
        assert_eq!(GpuMode::from_i32(0), Some(GpuMode::Integrated));
        assert_eq!(GpuMode::from_i32(2), Some(GpuMode::Hybrid));
        assert_eq!(GpuMode::from_i32(3), None);
        assert_eq!(GpuMode::from_i32(-1), None);
    }
}

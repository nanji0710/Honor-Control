#![allow(unsafe_op_in_unsafe_fn)]
//! Native Win32 panel, tray bridge and background UI thread.
//!
//! Everything in this module runs on one GUI thread. Background workers
//! (events, update watcher, power poller, commands) only post `UiEvent`s to a
//! channel and wake the thread with `WM_APP_WAKE`.

pub mod gfx;
pub mod i18n;
pub mod pages;
pub mod theme;
pub mod widgets;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use honor_core::settings::keys;
use honor_platform::privileged::{self, Elevation};
use serde_json::{json, Value};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient, UpdateWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowRect, IsIconic, LoadCursorW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT,
    HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOP, HWND_TOPMOST, HWND_NOTOPMOST, IDC_ARROW, MINMAXINFO,
    MSG, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, SWP_NOMOVE, SWP_NOSIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, WM_APP,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_NCPAINT, WM_PAINT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

use crate::backend::{self, Backend};
use crate::background::{self, NotifyFn, UpdateWatchEvent};
use crate::events::{self, EventHandlers, EventNotification, EventRuntime};
use crate::instance::{self, SingleInstanceGuard};
use crate::log;
use crate::native::gfx::{BackBuffer, Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::{tr, trf, Lang};
use crate::native::pages::{cmd as pcmd, Drafts, CpuDraft, OcDraft};
use crate::native::theme::Theme;
use crate::native::pages::{confirm as page_confirm, cmd_action as page_cmd_action};
use crate::native::widgets::{
    Action, ConfirmSpec, Hit, SliderId, SliderSpec, StatusEntry, StatusKind,
    StatusMap, TimeField, WindowAction,
};
use crate::store;
use crate::system;
use crate::tray::{self, TrayAction, TrayState};

struct PageDef {
    id: &'static str,
    icon: &'static str,
}

const PAGE_DEFS: &[PageDef] = &[
    PageDef { id: "overview", icon: "layout-grid" },
    PageDef { id: "power", icon: "battery-charging" },
    PageDef { id: "keyboard", icon: "keyboard" },
    PageDef { id: "display", icon: "monitor" },
    PageDef { id: "audio", icon: "volume-2" },
    PageDef { id: "services", icon: "shield-check" },
    PageDef { id: "settings", icon: "settings" },
    PageDef { id: "drivers", icon: "hard-drive" },
];

const WM_APP_WAKE: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_TRAY_MENU: u32 = WM_APP + 3;

// A tray right-click is deferred until the shell notification returns, and
// duplicate right-clicks while a menu is already open are coalesced instead of
// nesting a second modal menu on the UI thread.
static TRAY_MENU_PENDING: AtomicBool = AtomicBool::new(false);
static TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);

const TITLE_H: f32 = 38.0;
const HEADER_H: f32 = 86.0;

const HOTKEY_ACTIONS: &[&str] = &[
    "None", "MicMute", "Camera", "Screenshot", "ControlPanel", "RefreshRate", "PerformanceMode",
    "EyeCare", "BrightnessUp", "BrightnessDown", "BacklightCycle", "Touchscreen", "VolumeUp",
    "VolumeDown", "VolumeMute", "PlayPause", "NextTrack", "PreviousTrack", "LockScreen",
    "ScreenOff", "Calculator", "SystemTheme", "KeepAwake", "WinKeyLock",
];

#[derive(Debug)]
enum UiEvent {
    StateReady(Value),
    RefreshRequest,
    ShowPanel,
    Notify { title: String, body: String },
    ExecDone {
        page: &'static str,
        status_key: &'static str,
        command: String,
        value: Value,
        result: Value,
        state: Value,
    },
    Quit,
}

#[derive(Clone)]
struct UiBridge {
    tx: mpsc::Sender<UiEvent>,
    wake_hwnd: Arc<AtomicIsize>,
}

impl UiBridge {
    fn post(&self, event: UiEvent) {
        let _ = self.tx.send(event);
        let raw = self.wake_hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut core::ffi::c_void)),
                    WM_APP_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

struct PendingConfirm {
    spec: ConfirmSpec,
    action: Action,
}

struct SliderDrag {
    spec: SliderSpec,
    rect: Rect,
}

struct Frame {
    chrome_hits: Vec<Hit>,
    content_hits: Vec<Hit>,
    overlay_hits: Vec<Hit>,
}

struct Inner {
    state: Value,
    page: &'static str,
    scroll: HashMap<&'static str, f32>,
    max_scroll: f32,
    statuses: StatusMap,
    drafts: Drafts,
    confirm: Option<PendingConfirm>,
    slider_drag: Option<SliderDrag>,
    pending_menu: Option<(Action, Rect)>,
    mouse: (f32, f32),
    hover_hit: Option<usize>,
    frame: Option<Frame>,
    content_rect: Rect,
    gfx: Option<Gfx>,
    back: Option<BackBuffer>,
    scale: f32,
    logical_w: f32,
    logical_h: f32,
    maximized: bool,
    restore_rect: Option<RECT>,
    lang: Lang,
    theme_dark: bool,
    toast: Option<(String, bool, Instant)>,
}

impl Inner {
    fn new(lang: Lang, theme_dark: bool) -> Self {
        Self {
            state: Value::Null,
            page: "overview",
            scroll: HashMap::new(),
            max_scroll: 0.0,
            statuses: HashMap::new(),
            drafts: Drafts::default(),
            confirm: None,
            slider_drag: None,
            pending_menu: None,
            mouse: (0.0, 0.0),
            hover_hit: None,
            frame: None,
            content_rect: Rect::default(),
            gfx: None,
            back: None,
            scale: 1.0,
            logical_w: 1100.0,
            logical_h: 740.0,
            maximized: false,
            restore_rect: None,
            lang,
            theme_dark,
            toast: None,
        }
    }
}

struct App {
    backend: Arc<Backend>,
    bridge: UiBridge,
    tray_hwnd: Arc<AtomicIsize>,
    panel_hwnd: Arc<AtomicIsize>,
    inner: Mutex<Inner>,
    refreshing: AtomicBool,
    events: Mutex<Option<Arc<EventRuntime>>>,
    update_watcher: Mutex<Option<background::UpdateWatcher>>,
}

static APP: OnceLock<Arc<App>> = OnceLock::new();

fn app() -> Option<Arc<App>> {
    APP.get().cloned()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn initial_lang() -> Lang {
    match store::read_enum::<honor_core::settings::AppLanguage>(keys::INTERFACE_LANGUAGE) {
        Some(honor_core::settings::AppLanguage::Chinese) => Lang::Zh,
        Some(honor_core::settings::AppLanguage::Russian) => Lang::Ru,
        Some(honor_core::settings::AppLanguage::English) => Lang::En,
        None => {
            let lang_id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x03FF;
            match lang_id {
                0x0004 => Lang::Zh,
                0x0019 => Lang::Ru,
                _ => Lang::En,
            }
        }
    }
}

fn initial_theme_dark() -> bool {
    let mode = store::read_enum::<honor_core::settings::AppThemeMode>(keys::THEME_MODE)
        .unwrap_or(honor_core::settings::AppThemeMode::System);
    match mode {
        honor_core::settings::AppThemeMode::Dark => true,
        honor_core::settings::AppThemeMode::Light => false,
        honor_core::settings::AppThemeMode::System => {
            crate::system::read_windows_theme() == "dark"
        }
    }
}

fn update_lang_and_theme(inner: &mut Inner) {
    let language = inner
        .state
        .pointer("/settings/language")
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(language, "zh" | "en" | "ru") {
        inner.lang = Lang::from_code(language);
    }
    let theme = inner
        .state
        .pointer("/settings/theme")
        .and_then(Value::as_str)
        .unwrap_or("system");
    let windows_theme = inner
        .state
        .pointer("/settings/windowsTheme")
        .and_then(Value::as_str)
        .unwrap_or("dark");
    inner.theme_dark = match theme {
        "dark" => true,
        "light" => false,
        _ => windows_theme != "light",
    };
}

fn invalidate_panel(app: &App) {
    let raw = app.panel_hwnd.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = InvalidateRect(Some(HWND(raw as *mut core::ffi::c_void)), None, false);
        }
    }
}

fn panel_open() -> bool {
    APP.get()
        .map(|app| app.panel_hwnd.load(Ordering::SeqCst) != 0)
        .unwrap_or(false)
}

fn refresh_if_panel(bridge: &UiBridge) {
    if panel_open() {
        bridge.post(UiEvent::RefreshRequest);
    }
}

fn request_refresh(app: &App) {
    if app.refreshing.swap(true, Ordering::SeqCst) {
        return;
    }
    let bridge = app.bridge.clone();
    let panel_hwnd = Arc::clone(&app.panel_hwnd);
    let _ = std::thread::Builder::new()
        .name("honor-state-refresh".to_string())
        .spawn(move || {
            let state = backend::state_json();
            // Only reclaim pages while the panel is closed; trimming during
            // active rendering causes the next frame to fault everything back in.
            if panel_hwnd.load(Ordering::SeqCst) == 0 {
                unsafe {
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
            }
            bridge.post(UiEvent::StateReady(state));
        });
}

fn apply_state(inner: &mut Inner, state: Value) {
    inner.state = state;
    update_lang_and_theme(inner);
}

/// Fields that only the overview page renders live. Every other page only
/// reads the stable configuration/device sections, so a sensor-only update
/// should not rebuild and repaint a page the user is interacting with.
fn state_stable_changed(old: &Value, new: &Value) -> bool {
    if old.is_null() || new.is_null() {
        return true;
    }
    for key in ["revision", "tiles", "capabilities", "display", "audio", "services", "settings", "drivers"] {
        if old.get(key) != new.get(key) {
            return true;
        }
    }
    match (old.get("device"), new.get("device")) {
        (Some(Value::Object(a)), Some(Value::Object(b))) => {
            if a.len() != b.len() {
                return true;
            }
            for (key, value) in a {
                if matches!(
                    key.as_str(),
                    "cpuTemp"
                        | "batteryTemp"
                        | "fan1Rpm"
                        | "fan2Rpm"
                        | "fan1TargetRpm"
                        | "fan2TargetRpm"
                ) {
                    continue;
                }
                if b.get(key) != Some(value) {
                    return true;
                }
            }
            false
        }
        (None, None) => false,
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// Window procedure helpers
// ---------------------------------------------------------------------------

fn dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).clamp(1.0, 3.0)
    }
}

fn register_window_classes() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let tray = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: w!("HonorControlTray"),
            ..Default::default()
        };
        let panel = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(panel_wnd_proc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: w!("HonorControlPanel"),
            ..Default::default()
        };
        RegisterClassExW(&tray) != 0 && RegisterClassExW(&panel) != 0
    })
}

fn apply_dwm_theme(hwnd: HWND, dark: bool) {
    unsafe {
        let value: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let corner: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        // WS_THICKFRAME keeps resizing working with a custom frame, but
        // Windows 11 draws a 1 px DWM border over the client edge by default.
        let border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn lparam_to_logical(lparam: LPARAM, scale: f32) -> (f32, f32) {
    (
        ((lparam.0 & 0xFFFF) as i16 as i32) as f32 / scale,
        (((lparam.0 >> 16) & 0xFFFF) as i16 as i32) as f32 / scale,
    )
}

fn window_rect_physical(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rect).ok()?;
    }
    Some((rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top))
}

// ---------------------------------------------------------------------------
// Tray window
// ---------------------------------------------------------------------------

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A panic crossing a Win32 callback is not unwind-safe on GNU Windows and
    // aborts the whole process instead of reaching the thread boundary.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tray_wnd_proc_inner(hwnd, message, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => LRESULT(0),
    }
}

unsafe fn tray_wnd_proc_inner(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_APP_WAKE => LRESULT(0),
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == 0x0202 {
                // WM_LBUTTONUP
                if let Some(app) = app() {
                    show_panel(&app);
                }
            } else if event == 0x0205 {
                // WM_RBUTTONUP / context menu. Post a dedicated message so the
                // shell callback returns before the modal menu loop starts.
                if !TRAY_MENU_PENDING.swap(true, Ordering::SeqCst) {
                    let _ = PostMessageW(
                        Some(hwnd),
                        WM_APP_TRAY_MENU,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            LRESULT(0)
        }
        WM_APP_TRAY_MENU => {
            TRAY_MENU_PENDING.store(false, Ordering::SeqCst);
            if let Some(app) = app() {
                if !TRAY_MENU_OPEN.swap(true, Ordering::SeqCst) {
                    handle_tray_menu(&app, hwnd);
                    TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            tray::remove_tray(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn handle_tray_menu(app: &App, hwnd: HWND) {
    let (tray_state, lang, has_state) = {
        let inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        (
            TrayState::from_json(&inner.state),
            inner.lang,
            !inner.state.is_null(),
        )
    };
    if !has_state {
        // Never run the blocking state snapshot on the UI thread. Wait for the
        // in-flight/prewarm refresh and reopen the menu when its state arrives.
        TRAY_MENU_PENDING.store(true, Ordering::SeqCst);
        request_refresh(app);
        return;
    }
    let Some(action) = tray::show_menu(hwnd, &tray_state, lang) else {
        return;
    };
    handle_tray_action(app, action, tray_state);
}

fn handle_tray_action(app: &App, action: TrayAction, state: TrayState) {
    match action {
        TrayAction::Open => show_panel(app),
        TrayAction::Quit => begin_quit(app),
        TrayAction::OpenLog => tray::open_log_folder(),
        TrayAction::CleanupExit => {
            show_panel(app);
            let lang = app
                .inner
                .lock()
                .map(|inner| inner.lang)
                .unwrap_or(Lang::En);
            if let Ok(mut inner) = app.inner.lock() {
                inner.page = "settings";
                inner.confirm = Some(PendingConfirm {
                    spec: page_confirm(
                        lang,
                        "settings.uninstall.confirmTitle",
                        "settings.uninstall.confirmBody",
                        "settings.uninstall.button",
                        true,
                    ),
                    action: page_cmd_action(
                        pcmd::SETTINGS_CLEANUP_EXIT,
                        Value::Null,
                        "uninstall",
                    ),
                });
            }
            invalidate_panel(app);
        }
        TrayAction::SelfTest => {
            dispatch_command(app, "settings", "selftest", pcmd::SETTINGS_RUN_SELF_TEST, Value::Null);
        }
        TrayAction::CheckUpdate => {
            dispatch_command(app, "settings", "update", pcmd::SETTINGS_CHECK_UPDATE, Value::Null);
        }
        TrayAction::InstallUpdate => {
            dispatch_command(app, "settings", "update", pcmd::SETTINGS_INSTALL_UPDATE, Value::Null);
        }
        TrayAction::OpenReleases => {
            dispatch_command(app, "settings", "update", pcmd::SETTINGS_OPEN_RELEASES, Value::Null);
        }
        other => {
            let ac_online = system::read_power_status().ac_online;
            let (page, status) = tray_status(&other);
            for command in tray::command_for_action(&other, &state) {
                dispatch_command(app, page, status, command.command, command.value);
            }
            if let Some(rate) = tray::refresh_rate_after_action(&other, &state, ac_online) {
                dispatch_command(app, "display", "refresh", pcmd::DISPLAY_SET_REFRESH_RATE, json!(rate));
            }
            let _ = status;
        }
    }
}

fn tray_status(action: &TrayAction) -> (&'static str, &'static str) {
    match action {
        TrayAction::SetPerformance(_) => ("power", "perf"),
        TrayAction::SetBatteryMode(_) | TrayAction::SetChargeOnce(_) => ("power", "charge"),
        TrayAction::SetBacklight(_) | TrayAction::SetBacklightTimeout(_) => ("keyboard", "backlight"),
        TrayAction::SetWinKeyLock(_) => ("keyboard", "winkey"),
        TrayAction::SetFnLock(_) => ("keyboard", "fn"),
        TrayAction::SetEyeCare(_) | TrayAction::SetEyeCareTemperature(_) => ("display", "eye"),
        TrayAction::SetRefreshRate(_)
        | TrayAction::CycleRefreshRate
        | TrayAction::SetRefreshAuto(_)
        | TrayAction::SetBatteryRefreshRate(_)
        | TrayAction::SetAcRefreshRate(_)
        | TrayAction::SetSkipFullscreen(_) => ("display", "refresh"),
        TrayAction::SetKeepAwake { .. } | TrayAction::SetKeepAwakeStopOnUnplug(_) => ("display", "awake"),
        TrayAction::SetTouchscreen(_) => ("keyboard", "touchscreen"),
        TrayAction::SetStartup(_) => ("settings", "startup"),
        _ => ("overview", ""),
    }
}

// ---------------------------------------------------------------------------
// Panel window
// ---------------------------------------------------------------------------

fn create_panel_window(app: &App) -> Option<HWND> {
    if !register_window_classes() {
        return None;
    }
    let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let style = WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("HonorControlPanel"),
            w!("Honor Control"),
            style,
            0,
            0,
            1100,
            740,
            None,
            None,
            Some(windows::Win32::Foundation::HINSTANCE(instance.0)),
            None,
        )
    }
    .ok()?;
    let scale = dpi_scale(hwnd);
    let width = (1100.0 * scale).round() as i32;
    let height = (740.0 * scale).round() as i32;
    let mut work = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            &mut info,
        )
        .as_bool()
        {
            work = info.rcWork;
        }
    }
    let (placement, topmost) = {
        let inner = app.inner.lock().ok();
        let placement = inner
            .as_ref()
            .and_then(|i| i.state.pointer("/settings/placement"))
            .and_then(Value::as_str)
            .unwrap_or("center")
            .to_string();
        let topmost = store::bool_default_true(keys::CONTROL_PANEL_TOP_MOST);
        (placement, topmost)
    };
    let (x, y) = match placement.as_str() {
        "left" => (
            work.left + (24.0 * scale) as i32,
            work.top + ((work.bottom - work.top - height) / 2).max(0),
        ),
        "floating" => (
            work.left + (120.0 * scale) as i32,
            work.top + (80.0 * scale) as i32,
        ),
        _ => (
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
        ),
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(if topmost { HWND_TOPMOST } else { HWND_TOP }),
            x,
            y,
            width,
            height,
            SWP_FRAMECHANGED,
        );
    }
    let dark = app
        .inner
        .lock()
        .map(|inner| inner.theme_dark)
        .unwrap_or(true);
    apply_dwm_theme(hwnd, dark);
    app.panel_hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
    if let Ok(mut inner) = app.inner.lock() {
        inner.scale = scale;
        inner.logical_w = width as f32 / scale;
        inner.logical_h = height as f32 / scale;
        inner.hover_hit = None;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
    request_refresh(app);
    refresh_sensors_async(app);
    Some(hwnd)
}

fn show_panel(app: &App) {
    let raw = app.panel_hwnd.load(Ordering::SeqCst);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        request_refresh(app);
        refresh_sensors_async(app);
        invalidate_panel(app);
    } else {
        create_panel_window(app);
    }
}

fn close_panel(app: &App) {
    let raw = app.panel_hwnd.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut core::ffi::c_void));
        }
    }
}

fn begin_quit(app: &App) {
    if let Ok(runtime) = app.events.lock() {
        if let Some(runtime) = runtime.as_ref() {
            runtime.stop();
        }
    }
    if let Ok(mut watcher) = app.update_watcher.lock() {
        if let Some(watcher) = watcher.take() {
            watcher.stop();
        }
    }
    backend::shutdown_eye_care();
    close_panel(app);
    let raw = app.tray_hwnd.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut core::ffi::c_void));
        }
    }
    unsafe {
        PostQuitMessage(0);
    }
}

fn handle_window_action(app: &App, action: WindowAction) {
    let raw = app.panel_hwnd.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    match action {
        WindowAction::Minimize => unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        },
        WindowAction::Close => close_panel(app),
        WindowAction::ToggleTopmost => {
            let next = !store::bool_default_true(keys::CONTROL_PANEL_TOP_MOST);
            store::write_bool(keys::CONTROL_PANEL_TOP_MOST, next);
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(if next { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            let lang = app.inner.lock().map(|i| i.lang).unwrap_or(Lang::En);
            if let Ok(mut inner) = app.inner.lock() {
                inner.toast = Some((tr(lang, if next { "toast.topmostOn" } else { "toast.topmostOff" }), false, Instant::now()));
            }
            invalidate_panel(app);
            request_refresh(app);
        }
        WindowAction::ResetPosition => {
            let scale = app.inner.lock().map(|i| i.scale).unwrap_or(1.0);
            if let Some((_, _, width, height)) = window_rect_physical(hwnd) {
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                unsafe {
                    if GetMonitorInfoW(
                        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                        &mut info,
                    )
                    .as_bool()
                    {
                        let x = info.rcWork.left + (info.rcWork.right - info.rcWork.left - width) / 2;
                        let y = info.rcWork.top + (info.rcWork.bottom - info.rcWork.top - height) / 2;
                        let _ = SetWindowPos(hwnd, Some(HWND_TOP), x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
                    }
                }
            }
            let lang = app.inner.lock().map(|i| i.lang).unwrap_or(Lang::En);
            if let Ok(mut inner) = app.inner.lock() {
                inner.toast = Some((tr(lang, "toast.positionReset"), false, Instant::now()));
            }
            let _ = scale;
            invalidate_panel(app);
        }
        WindowAction::Maximize => {
            let maximized = app.inner.lock().map(|i| i.maximized).unwrap_or(false);
            if !maximized {
                if let Some((x, y, w, h)) = window_rect_physical(hwnd) {
                    if let Ok(mut inner) = app.inner.lock() {
                        inner.restore_rect = Some(RECT { left: x, top: y, right: x + w, bottom: y + h });
                        inner.maximized = true;
                    }
                }
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                unsafe {
                    if GetMonitorInfoW(
                        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                        &mut info,
                    )
                    .as_bool()
                    {
                        let work = info.rcWork;
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOP),
                            work.left,
                            work.top,
                            work.right - work.left,
                            work.bottom - work.top,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                }
            } else {
                let restore = app.inner.lock().ok().and_then(|mut inner| {
                    inner.maximized = false;
                    inner.restore_rect.take()
                });
                if let Some(rect) = restore {
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOP),
                            rect.left,
                            rect.top,
                            rect.right - rect.left,
                            rect.bottom - rect.top,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                }
            }
            invalidate_panel(app);
        }
        WindowAction::OpenLog => {
            let directory = log::data_dir();
            let _ = std::fs::create_dir_all(&directory);
            let _ = std::process::Command::new("explorer.exe").arg(directory).spawn();
            let lang = app.inner.lock().map(|i| i.lang).unwrap_or(Lang::En);
            if let Ok(mut inner) = app.inner.lock() {
                inner.toast = Some((tr(lang, "toast.logOpened"), false, Instant::now()));
            }
            invalidate_panel(app);
        }
        WindowAction::OpenDrivers => {
            if let Ok(mut inner) = app.inner.lock() {
                inner.page = "drivers";
                inner.scroll.insert("drivers", 0.0);
            }
            invalidate_panel(app);
        }
    }
}

// ---------------------------------------------------------------------------
// Layout and painting
// ---------------------------------------------------------------------------

struct LayoutResult {
    chrome: Vec<Cmd>,
    content: Vec<Cmd>,
    overlay: Vec<Cmd>,
    content_clip: Rect,
    frame: Frame,
    max_scroll: f32,
}

fn draw_caption_button(cmds: &mut Vec<Cmd>, theme: &Theme, x: f32, y: f32, kind: u8, hovered: bool) {
    let width = 46.0;
    let height = TITLE_H;
    let bg = if hovered {
        if kind == 2 {
            Some(crate::native::gfx::rgb(196, 43, 28))
        } else {
            Some(theme.hover)
        }
    } else {
        None
    };
    if let Some(bg) = bg {
        cmds.push(Cmd::Rect {
            rect: Rect::new(x, y, width, height),
            radius: 0.0,
            fill: Some(bg),
            stroke: None,
            gradient: None,
        });
    }
    let color = if hovered && kind == 2 {
        crate::native::gfx::rgb(255, 255, 255)
    } else {
        theme.sub
    };
    match kind {
        0 => {
            cmds.push(Cmd::Line { x1: x + 18.0, y1: y + 19.0, x2: x + 28.0, y2: y + 19.0, color, width: 1.2 });
        }
        1 => {
            cmds.push(Cmd::Rect {
                rect: Rect::new(x + 18.0, y + 14.0, 10.0, 10.0),
                radius: 0.0,
                fill: None,
                stroke: Some((color, 1.1)),
                gradient: None,
            });
        }
        _ => {
            cmds.push(Cmd::Line { x1: x + 17.0, y1: y + 13.0, x2: x + 29.0, y2: y + 25.0, color, width: 1.2 });
            cmds.push(Cmd::Line { x1: x + 29.0, y1: y + 13.0, x2: x + 17.0, y2: y + 25.0, color, width: 1.2 });
        }
    }
}

fn layout_inner(inner: &mut Inner, width: f32, height: f32) -> LayoutResult {
    let Inner {
        gfx,
        state,
        page,
        scroll,
        statuses,
        drafts,
        confirm,
        mouse,
        lang,
        theme_dark,
        toast,
        ..
    } = inner;
    let theme = Theme::new(*theme_dark);
    let lang_value = *lang;
    let mut chrome: Vec<Cmd> = Vec::new();
    let mut chrome_hits: Vec<Hit> = Vec::new();
    let mut overlay: Vec<Cmd> = Vec::new();
    let mut overlay_hits: Vec<Hit> = Vec::new();
    let mut content_commands: Vec<Cmd> = Vec::new();
    let mut content_hits: Vec<Hit> = Vec::new();
    let mut max_scroll = 0.0f32;

    let theme_bg = theme.bg_bottom;
    chrome.push(Cmd::Rect {
        rect: Rect::new(0.0, 0.0, width, height),
        radius: 0.0,
        fill: Some(theme_bg),
        stroke: None,
        gradient: Some((theme.bg_top, theme.bg_bottom)),
    });

    // Title bar.
    chrome.push(Cmd::Rect {
        rect: Rect::new(0.0, 0.0, width, TITLE_H),
        radius: 0.0,
        fill: Some(theme.titlebar),
        stroke: None,
        gradient: None,
    });
    chrome.push(Cmd::Line { x1: 0.0, y1: TITLE_H, x2: width, y2: TITLE_H, color: theme.stroke, width: 1.0 });
    chrome.push(Cmd::Rect {
        rect: Rect::new(14.0, 9.0, 20.0, 20.0),
        radius: 5.0,
        fill: Some(theme.accent),
        stroke: None,
        gradient: Some((theme.accent, theme.purple)),
    });
    chrome.push(Cmd::Text {
        rect: Rect::new(14.0, 9.0, 20.0, 20.0),
        text: crate::native::widgets::icon_glyph("zap").to_string(),
        size: 12.0,
        bold: false,
        color: crate::native::gfx::rgb(255, 255, 255),
        align: TextAlign::Center,
        valign: TextVAlign::Middle,
        wrap: false,
        icon: true,
    });
    let app_name = tr(lang_value, "app.name");
    chrome.push(Cmd::Text {
        rect: Rect::new(42.0, 0.0, (width - 190.0).max(80.0), TITLE_H),
        text: app_name,
        size: 12.0,
        bold: false,
        color: theme.text,
        align: TextAlign::Left,
        valign: TextVAlign::Middle,
        wrap: false,
        icon: false,
    });
    for (index, kind) in [0u8, 1u8, 2u8].into_iter().enumerate() {
        let bx = width - 46.0 * (3 - index) as f32;
        let hovered = mouse.0 >= bx && mouse.0 < bx + 46.0 && mouse.1 >= 0.0 && mouse.1 < TITLE_H;
        draw_caption_button(&mut chrome, &theme, bx, 0.0, kind, hovered);
        let action = match kind {
            0 => Action::Window(WindowAction::Minimize),
            1 => Action::Window(WindowAction::Maximize),
            _ => Action::Window(WindowAction::Close),
        };
        chrome_hits.push(Hit { rect: Rect::new(bx, 0.0, 46.0, TITLE_H), action });
    }

    // Navigation pane.
    let nav_w = if width < 900.0 { 64.0 } else { 198.0 };
    chrome.push(Cmd::Rect {
        rect: Rect::new(0.0, TITLE_H, nav_w, height - TITLE_H),
        radius: 0.0,
        fill: Some(theme.nav),
        stroke: None,
        gradient: None,
    });
    chrome.push(Cmd::Line { x1: nav_w, y1: TITLE_H, x2: nav_w, y2: height, color: theme.nav_line, width: 1.0 });

    if nav_w > 100.0 {
        let model = state
            .pointer("/drivers/model")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or("HONOR WIN H7");
        let bios = state
            .pointer("/drivers/biosVersion")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or("—");
        chrome.push(Cmd::Text {
            rect: Rect::new(16.0, TITLE_H + 14.0, nav_w - 28.0, 18.0),
            text: model.to_string(),
            size: 12.0,
            bold: true,
            color: theme.text,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: false,
            icon: false,
        });
        chrome.push(Cmd::Text {
            rect: Rect::new(16.0, TITLE_H + 32.0, nav_w - 28.0, 14.0),
            text: format!("BIOS {bios}"),
            size: 10.0,
            bold: false,
            color: theme.muted,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: false,
            icon: false,
        });
    }
    let nav_start = TITLE_H + if nav_w > 100.0 { 58.0 } else { 14.0 };
    for (index, def) in PAGE_DEFS.iter().enumerate() {
        let item_y = nav_start + index as f32 * 40.0;
        let selected = *page == def.id;
        let item_x = if nav_w > 100.0 { 8.0 } else { 10.0 };
        let item_w = nav_w - item_x * 2.0;
        let rect = Rect::new(item_x, item_y, item_w, 38.0);
        let hovered = rect.contains(mouse.0, mouse.1);
        if selected {
            chrome.push(Cmd::Rect {
                rect,
                radius: 5.0,
                fill: Some(theme.nav_selected),
                stroke: None,
                gradient: None,
            });
            chrome.push(Cmd::Rect {
                rect: Rect::new(item_x, item_y + 10.0, 3.0, 18.0),
                radius: 1.5,
                fill: Some(theme.accent),
                stroke: None,
                gradient: None,
            });
        } else if hovered {
            chrome.push(Cmd::Rect {
                rect,
                radius: 5.0,
                fill: Some(theme.hover),
                stroke: None,
                gradient: None,
            });
        }
        let icon_color = if selected { theme.accent } else { theme.sub };
        let icon_x = if nav_w > 100.0 { item_x + 10.0 } else { item_x + (item_w - 16.0) / 2.0 };
        chrome.push(Cmd::Text {
            rect: Rect::new(icon_x, item_y, 16.0, 38.0),
            text: crate::native::widgets::icon_glyph(def.icon).to_string(),
            size: 15.0,
            bold: false,
            color: icon_color,
            align: TextAlign::Center,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: true,
        });
        if nav_w > 100.0 {
            chrome.push(Cmd::Text {
                rect: Rect::new(item_x + 36.0, item_y, item_w - 40.0, 38.0),
                text: tr(lang_value, &format!("nav.{}", def.id)),
                size: 13.0,
                bold: selected,
                color: if selected { theme.text } else { theme.sub },
                align: TextAlign::Left,
                valign: TextVAlign::Middle,
                wrap: false,
                icon: false,
            });
        }
        chrome_hits.push(Hit {
            rect,
            action: Action::Nav(def.id),
        });
    }
    let task_ready = state
        .pointer("/settings/privileged/taskReady")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dot_x = if nav_w > 100.0 { 22.0 } else { nav_w / 2.0 };
    chrome.push(Cmd::Circle {
        cx: dot_x,
        cy: height - 26.0,
        r: 4.0,
        fill: Some(if task_ready { theme.green } else { theme.amber }),
        stroke: None,
    });
    if nav_w > 100.0 {
        let version = env!("CARGO_PKG_VERSION");
        chrome.push(Cmd::Text {
            rect: Rect::new(34.0, height - 38.0, nav_w - 44.0, 24.0),
            text: format!("v{version} · {}", tr(lang_value, if task_ready { "hw.ready" } else { "hw.needAuth" })),
            size: 10.0,
            bold: false,
            color: theme.muted,
            align: TextAlign::Left,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: false,
        });
    }

    // Page header.
    let header_x = nav_w;
    let title_key = format!("nav.{page}");
    let desc_key = format!("page.{page}.desc");
    chrome.push(Cmd::Text {
        rect: Rect::new(header_x + 24.0, TITLE_H + 12.0, width - header_x - 180.0, 32.0),
        text: tr(lang_value, &title_key),
        size: 24.0,
        bold: true,
        color: theme.text,
        align: TextAlign::Left,
        valign: TextVAlign::Middle,
        wrap: false,
        icon: false,
    });
    chrome.push(Cmd::Text {
        rect: Rect::new(header_x + 24.0, TITLE_H + 47.0, width - header_x - 180.0, 20.0),
        text: tr(lang_value, &desc_key),
        size: 11.0,
        bold: false,
        color: theme.muted,
        align: TextAlign::Left,
        valign: TextVAlign::Middle,
        wrap: false,
        icon: false,
    });
    if let (Some(pct), Some(charging)) = (
        state.pointer("/device/batteryPercent").and_then(Value::as_i64),
        state.pointer("/device/batteryCharging").and_then(Value::as_bool),
    ) {
        let state_text = if charging {
            tr(lang_value, "overview.batteryCharging")
        } else if pct >= 99 {
            tr(lang_value, "overview.batteryFull")
        } else {
            tr(lang_value, "overview.batteryDischarging")
        };
        let label = format!("{pct}% · {state_text}");
        let pill_w = label.chars().count() as f32 * 6.6 + 48.0;
        let pill_x = width - pill_w - 24.0;
        let (fg, bg) = if charging {
            (theme.green, theme.green_dim)
        } else {
            (theme.sub, theme.recessed)
        };
        chrome.push(Cmd::Rect {
            rect: Rect::new(pill_x, TITLE_H + 20.0, pill_w, 26.0),
            radius: 13.0,
            fill: Some(bg),
            stroke: Some((theme.stroke, 1.0)),
            gradient: None,
        });
        chrome.push(Cmd::Text {
            rect: Rect::new(pill_x + 10.0, TITLE_H + 20.0, 14.0, 26.0),
            text: crate::native::widgets::icon_glyph("battery-charging").to_string(),
            size: 12.0,
            bold: false,
            color: fg,
            align: TextAlign::Center,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: true,
        });
        chrome.push(Cmd::Text {
            rect: Rect::new(pill_x + 28.0, TITLE_H + 20.0, pill_w - 36.0, 26.0),
            text: label,
            size: 10.5,
            bold: false,
            color: fg,
            align: TextAlign::Left,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: false,
        });
    }

    let content_rect = Rect::new(
        nav_w,
        TITLE_H + HEADER_H,
        (width - nav_w).max(10.0),
        (height - TITLE_H - HEADER_H).max(10.0),
    );
    let scroll_y = scroll.get(*page).copied().unwrap_or(0.0).max(0.0);
    if state.is_null() {
        content_commands.push(Cmd::Text {
            rect: Rect::new(content_rect.x, content_rect.y, content_rect.w, content_rect.h),
            text: tr(lang_value, "app.loading"),
            size: 13.0,
            bold: false,
            color: theme.muted,
            align: TextAlign::Center,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: false,
        });
    } else if let Some(gfx) = gfx.as_mut() {
        let (cmds, hits, bottom) = pages::build_page(
            gfx,
            &theme,
            lang_value,
            page,
            state,
            statuses,
            drafts,
            content_rect,
            scroll_y,
            *mouse,
        );
        content_commands = cmds;
        content_hits = hits;
        let content_height = bottom - (content_rect.y + 12.0 - scroll_y);
        max_scroll = (content_height - (content_rect.h - 24.0)).max(0.0);
    }

    // Scrollbar.
    if max_scroll > 0.5 {
        let track_y = content_rect.y + 8.0;
        let track_h = (content_rect.h - 16.0).max(20.0);
        let content_height = content_rect.h + max_scroll - 24.0;
        let min_thumb = 28.0_f32.min(track_h);
        let thumb_h = (track_h * (content_rect.h / content_height.max(1.0))).clamp(min_thumb, track_h);
        let progress = (scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = track_y + (track_h - thumb_h) * progress;
        overlay.push(Cmd::Rect {
            rect: Rect::new(width - 12.0, thumb_y, 4.0, thumb_h),
            radius: 2.0,
            fill: Some(theme.stroke_strong),
            stroke: None,
            gradient: None,
        });
    }

    // Toast.
    if let Some((text, is_error, at)) = toast.as_ref() {
        if at.elapsed() < Duration::from_secs(3) && !text.is_empty() {
            let text_w = text.chars().count() as f32 * 7.0 + 32.0;
            let tx = (width - text_w) / 2.0;
            let ty = height - 48.0;
            overlay.push(Cmd::Rect {
                rect: Rect::new(tx, ty, text_w, 30.0),
                radius: 15.0,
                fill: Some(if *is_error { theme.red } else { theme.card_hover }),
                stroke: Some((theme.stroke_strong, 1.0)),
                gradient: None,
            });
            overlay.push(Cmd::Text {
                rect: Rect::new(tx, ty, text_w, 30.0),
                text: text.clone(),
                size: 11.0,
                bold: false,
                color: if *is_error { crate::native::gfx::rgb(255, 255, 255) } else { theme.text },
                align: TextAlign::Center,
                valign: TextVAlign::Middle,
                wrap: false,
                icon: false,
            });
        }
    }

    // Confirm modal.
    if let Some(pending) = confirm.as_ref() {
        overlay.push(Cmd::Rect {
            rect: Rect::new(0.0, 0.0, width, height),
            radius: 0.0,
            fill: Some(theme.modal_overlay),
            stroke: None,
            gradient: None,
        });
        let card_w = 420.0f32.min(width - 40.0);
        let body_w = card_w - 44.0;
        let body_h = if let Some(gfx) = gfx.as_mut() {
            gfx.measure_text(&pending.spec.body, 12.0, false, body_w).1
        } else {
            40.0
        };
        let card_h = 68.0 + body_h + 62.0;
        let card_x = (width - card_w) / 2.0;
        let card_y = (height - card_h) / 2.0;
        overlay.push(Cmd::Rect {
            rect: Rect::new(card_x, card_y, card_w, card_h),
            radius: 10.0,
            fill: Some(theme.card),
            stroke: Some((theme.stroke_strong, 1.0)),
            gradient: None,
        });
        overlay.push(Cmd::Text {
            rect: Rect::new(card_x + 22.0, card_y + 20.0, body_w, 26.0),
            text: pending.spec.title.clone(),
            size: 15.0,
            bold: true,
            color: theme.text,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: true,
            icon: false,
        });
        overlay.push(Cmd::Text {
            rect: Rect::new(card_x + 22.0, card_y + 52.0, body_w, body_h + 2.0),
            text: pending.spec.body.clone(),
            size: 12.0,
            bold: false,
            color: theme.sub,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: true,
            icon: false,
        });
        let ok_w = (pending.spec.ok.chars().count() as f32 * 7.0 + 32.0).max(76.0);
        let cancel_label = tr(lang_value, "common.cancel");
        let cancel_w = (cancel_label.chars().count() as f32 * 7.0 + 32.0).max(76.0);
        let btn_y = card_y + card_h - 44.0;
        let ok_x = card_x + card_w - 22.0 - ok_w;
        let cancel_x = ok_x - 10.0 - cancel_w;
        let cancel_hover = Rect::new(cancel_x, btn_y, cancel_w, 30.0).contains(mouse.0, mouse.1);
        overlay.push(Cmd::Rect {
            rect: Rect::new(cancel_x, btn_y, cancel_w, 30.0),
            radius: 5.0,
            fill: Some(if cancel_hover { theme.card_hover } else { theme.recessed }),
            stroke: Some((theme.stroke_strong, 1.0)),
            gradient: None,
        });
        overlay.push(Cmd::Text {
            rect: Rect::new(cancel_x, btn_y, cancel_w, 30.0),
            text: cancel_label,
            size: 11.5,
            bold: false,
            color: theme.text,
            align: TextAlign::Center,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: false,
        });
        overlay_hits.push(Hit {
            rect: Rect::new(cancel_x, btn_y, cancel_w, 30.0),
            action: Action::DismissModal,
        });
        let ok_hover = Rect::new(ok_x, btn_y, ok_w, 30.0).contains(mouse.0, mouse.1);
        let ok_bg = if pending.spec.danger {
            if ok_hover { theme.danger_button_hover } else { theme.danger_button }
        } else if ok_hover {
            crate::native::gfx::mix(theme.accent, crate::native::gfx::rgb(255, 255, 255), 0.12)
        } else {
            theme.accent
        };
        let ok_fg = if pending.spec.danger { crate::native::gfx::rgb(255, 255, 255) } else { theme.accent_fg };
        overlay.push(Cmd::Rect {
            rect: Rect::new(ok_x, btn_y, ok_w, 30.0),
            radius: 5.0,
            fill: Some(ok_bg),
            stroke: None,
            gradient: None,
        });
        overlay.push(Cmd::Text {
            rect: Rect::new(ok_x, btn_y, ok_w, 30.0),
            text: pending.spec.ok.clone(),
            size: 11.5,
            bold: true,
            color: ok_fg,
            align: TextAlign::Center,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: false,
        });
        overlay_hits.push(Hit {
            rect: Rect::new(ok_x, btn_y, ok_w, 30.0),
            action: Action::AcceptModal,
        });
    }

    LayoutResult {
        chrome,
        content: content_commands,
        overlay,
        content_clip: content_rect,
        frame: Frame {
            chrome_hits,
            content_hits,
            overlay_hits,
        },
        max_scroll,
    }
}

fn paint_panel(app: &App, hwnd: HWND) {
    let mut inner = match app.inner.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    if inner.gfx.is_none() {
        gfx::init_gdiplus();
        inner.gfx = Some(Gfx::new(1.0));
        inner.back = Some(BackBuffer::new());
    }
    let scale = inner.scale.max(1.0);
    let width = inner.logical_w.max(100.0);
    let height = inner.logical_h.max(100.0);
    if inner.state.is_null() {
        // First frame before state arrives: still paint the shell.
    }
    let layout = layout_inner(&mut inner, width, height);
    let theme = Theme::new(inner.theme_dark);
    let mut client = RECT::default();
    let (physical_w, physical_h) = if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
        (client.right - client.left, client.bottom - client.top)
    } else {
        (
            (width * scale).round() as i32,
            (height * scale).round() as i32,
        )
    };
    let mut paint = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
    let gfx_ptr: *mut Option<Gfx> = &mut inner.gfx;
    let back_ptr: *mut Option<BackBuffer> = &mut inner.back;
    let gfx_opt = unsafe { (*gfx_ptr).as_mut() };
    let back_opt = unsafe { (*back_ptr).as_mut() };
    if let (Some(gfx), Some(back)) = (gfx_opt, back_opt) {
        let clip = if layout.content_clip.w > 1.0 && layout.content_clip.h > 1.0 {
            Some(layout.content_clip)
        } else {
            None
        };
        gfx.present(
            hdc,
            back,
            physical_w,
            physical_h,
            scale,
            theme.bg_bottom,
            clip,
            &layout.chrome,
            &layout.content,
            &layout.overlay,
        );
    }
    unsafe {
        let _ = EndPaint(hwnd, &paint);
    }
    let page = inner.page;
    let current = inner.scroll.get(page).copied().unwrap_or(0.0);
    if current > layout.max_scroll {
        inner.scroll.insert(page, layout.max_scroll);
    }
    inner.max_scroll = layout.max_scroll;
    inner.content_rect = layout.content_clip;
    let _ = &layout.frame;
    inner.frame = Some(layout.frame);
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        panel_wnd_proc_inner(hwnd, message, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => LRESULT(0),
    }
}

unsafe fn panel_wnd_proc_inner(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        WM_NCPAINT => LRESULT(0),
        WM_NCACTIVATE => LRESULT(1),
        WM_NCHITTEST => {
            let Some(app) = app() else {
                return DefWindowProcW(hwnd, message, wparam, lparam);
            };
            let (scale, width, height, maximized) = app
                .inner
                .lock()
                .map(|i| (i.scale, i.logical_w, i.logical_h, i.maximized))
                .unwrap_or((1.0, 1100.0, 740.0, false));
            let mut point = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut point);
            let x = point.x as f32 / scale;
            let y = point.y as f32 / scale;
            if !maximized {
                let border = 6.0;
                let left = x < border;
                let right = x > width - border;
                let top = y < border;
                let bottom = y > height - border;
                let hit = match (left, right, top, bottom) {
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, _, _, _) => HTLEFT,
                    (_, true, _, _) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ => HTCLIENT,
                };
                if hit != HTCLIENT {
                    return LRESULT(hit as isize);
                }
            }
            if y < TITLE_H {
                if x >= width - 138.0 {
                    return LRESULT(HTCLIENT as isize);
                }
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_GETMINMAXINFO => {
            let app_opt = app();
            let scale = app_opt
                .as_ref()
                .and_then(|a| a.inner.lock().ok().map(|i| i.scale))
                .unwrap_or(1.0);
            let info = lparam.0 as *mut MINMAXINFO;
            if !info.is_null() {
                unsafe {
                    (*info).ptMinTrackSize.x = (760.0 * scale).round() as i32;
                    (*info).ptMinTrackSize.y = (520.0 * scale).round() as i32;
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let scale = ((wparam.0 >> 16) & 0xFFFF) as f32 / 96.0;
            let scale = scale.clamp(1.0, 3.0);
            if let Some(app) = app() {
                if let Ok(mut inner) = app.inner.lock() {
                    inner.scale = scale;
                }
            }
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let rect = unsafe { *suggested };
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOP),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let physical_w = (lparam.0 & 0xFFFF) as i32;
            let physical_h = ((lparam.0 >> 16) & 0xFFFF) as i32;
            if let Some(app) = app() {
                if let Ok(mut inner) = app.inner.lock() {
                    let scale = inner.scale.max(1.0);
                    inner.logical_w = (physical_w as f32 / scale).max(100.0);
                    inner.logical_h = (physical_h as f32 / scale).max(100.0);
                }
                invalidate_panel(&app);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            if let Some(app) = app() {
                paint_panel(&app, hwnd);
            } else {
                let paint = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                unsafe {
                    let _ = EndPaint(hwnd, &paint);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(app) = app() {
                let scale = app.inner.lock().map(|i| i.scale).unwrap_or(1.0);
                let (x, y) = lparam_to_logical(lparam, scale);
                update_mouse(&app, x, y);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(app) = app() {
                let scale = app.inner.lock().map(|i| i.scale).unwrap_or(1.0);
                let (x, y) = lparam_to_logical(lparam, scale);
                let capture = handle_click(&app, x, y);
                if capture {
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(app) = app() {
                let scale = app.inner.lock().map(|i| i.scale).unwrap_or(1.0);
                let (x, y) = lparam_to_logical(lparam, scale);
                // Menus must open after the button-up; opening during WM_LBUTTONDOWN
                // leaves TrackPopupMenuEx racing the release and often dismisses it.
                let pending = app
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut inner| inner.pending_menu.take())
                    .filter(|(_, rect)| rect.contains(x, y));
                let _ = ReleaseCapture();
                finish_slider_drag(&app);
                if let Some((action, rect)) = pending {
                    let mut point = POINT {
                        x: (rect.x * scale).round() as i32,
                        y: ((rect.y + rect.h + 2.0) * scale).round() as i32,
                    };
                    let anchor = if unsafe { ClientToScreen(hwnd, &mut point) }.as_bool() {
                        Some(point)
                    } else {
                        None
                    };
                    match action {
                        Action::TimeSelect(field) => show_time_menu(&app, field, anchor),
                        Action::HotkeySelect(key) => show_hotkey_menu(&app, key, anchor),
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(app) = app() {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                scroll_by(&app, -(delta as f32 / 120.0) * 72.0);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(app) = app() {
                match wparam.0 as u32 {
                    0x1B => {
                        let handled = app
                            .inner
                            .lock()
                            .map(|mut inner| {
                                if inner.confirm.is_some() {
                                    inner.confirm = None;
                                    true
                                } else if inner.drafts.tiles_edit {
                                    inner.drafts.tiles_edit = false;
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if !handled {
                            close_panel(&app);
                        } else {
                            invalidate_panel(&app);
                        }
                    }
                    0x26 => scroll_by(&app, -64.0),
                    0x28 => scroll_by(&app, 64.0),
                    0x21 => scroll_by(&app, -420.0),
                    0x22 => scroll_by(&app, 420.0),
                    0x24 => scroll_by(&app, -100000.0),
                    0x23 => scroll_by(&app, 100000.0),
                    0x74 => request_refresh(&app),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(app) = app() {
                let expired = app
                    .inner
                    .lock()
                    .map(|mut inner| {
                        if let Some((_, _, at)) = inner.toast {
                            if at.elapsed() >= Duration::from_secs(3) {
                                inner.toast = None;
                                return true;
                            }
                        }
                        false
                    })
                    .unwrap_or(false);
                if expired {
                    invalidate_panel(&app);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(app) = app() {
                close_panel(&app);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(app) = app() {
                if app.panel_hwnd.load(Ordering::SeqCst) == hwnd.0 as isize {
                    app.panel_hwnd.store(0, Ordering::SeqCst);
                }
                if let Ok(mut inner) = app.inner.lock() {
                    inner.gfx = None;
                    inner.back = None;
                    inner.frame = None;
                    inner.hover_hit = None;
                    inner.slider_drag = None;
                    inner.pending_menu = None;
                }
                unsafe {
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn hit_test(inner: &Inner, x: f32, y: f32) -> Option<(u8, usize)> {
    let frame = inner.frame.as_ref()?;
    if inner.confirm.is_some() {
        for (index, hit) in frame.overlay_hits.iter().enumerate().rev() {
            if hit.rect.contains(x, y) {
                return Some((2, index));
            }
        }
        return None;
    }
    if inner.content_rect.contains(x, y) {
        for (index, hit) in frame.content_hits.iter().enumerate().rev() {
            if hit.rect.contains(x, y) {
                return Some((1, index));
            }
        }
    }
    for (index, hit) in frame.chrome_hits.iter().enumerate().rev() {
        if hit.rect.contains(x, y) {
            return Some((0, index));
        }
    }
    None
}

fn hit_action(inner: &Inner, group: u8, index: usize) -> Option<Action> {
    let frame = inner.frame.as_ref()?;
    match group {
        2 => frame.overlay_hits.get(index).map(|h| h.action.clone()),
        1 => frame.content_hits.get(index).map(|h| h.action.clone()),
        _ => frame.chrome_hits.get(index).map(|h| h.action.clone()),
    }
}

fn update_mouse(app: &App, x: f32, y: f32) {
    let mut need_paint = false;
    let mut finish_slider = false;
    let started_slider = {
        let mut inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        inner.mouse = (x, y);
        let dragging = inner.slider_drag.is_some();
        if let Some(drag) = inner.slider_drag.as_ref() {
            let spec = drag.spec;
            let rect = drag.rect;
            let ratio = if rect.w > 0.0 { ((x - rect.x) / rect.w).clamp(0.0, 1.0) } else { 0.0 };
            let raw = spec.min + (spec.max - spec.min) * ratio;
            let value = if spec.step > 0.0 {
                ((raw / spec.step).round() * spec.step).clamp(spec.min, spec.max)
            } else {
                raw
            };
            apply_slider_value(&mut inner, spec.id, value);
            need_paint = true;
        } else {
            let current = hit_test(&inner, x, y);
            let index = current.map(|(group, i)| (group as usize) << 24 | i);
            if index != inner.hover_hit {
                inner.hover_hit = index;
                need_paint = true;
            }
        }
        dragging
    };
    let _ = (finish_slider, started_slider);
    if need_paint {
        invalidate_panel(app);
    }
    if update_mouse_check_capture(app) {
        finish_slider = true;
        let _ = finish_slider;
    }
}

fn update_mouse_check_capture(_app: &App) -> bool {
    false
}

fn apply_slider_value(inner: &mut Inner, id: SliderId, value: f32) {
    let state = &inner.state;
    match id {
        SliderId::CpuPl1 | SliderId::CpuPl2 | SliderId::CpuTau | SliderId::CpuTcc => {
            if inner.drafts.cpu.is_none() {
                inner.drafts.cpu = Some(CpuDraft {
                    pl1: state.pointer("/device/cpuLimits/pl1").and_then(Value::as_f64).unwrap_or(45.0) as f32,
                    pl2: state.pointer("/device/cpuLimits/pl2").and_then(Value::as_f64).unwrap_or(65.0) as f32,
                    tau: state.pointer("/device/cpuLimits/tau").and_then(Value::as_f64).unwrap_or(28.0) as f32,
                    tcc: state.pointer("/device/cpuLimits/tcc").and_then(Value::as_f64).unwrap_or(95.0) as f32,
                });
            }
            if let Some(draft) = inner.drafts.cpu.as_mut() {
                match id {
                    SliderId::CpuPl1 => draft.pl1 = value,
                    SliderId::CpuPl2 => draft.pl2 = value,
                    SliderId::CpuTau => draft.tau = value,
                    SliderId::CpuTcc => draft.tcc = value,
                    _ => {}
                }
            }
        }
        SliderId::OcCore | SliderId::OcMem => {
            if inner.drafts.oc.is_none() {
                inner.drafts.oc = Some(OcDraft {
                    enabled: state.pointer("/device/gpuOverclock/enabled").and_then(Value::as_bool).unwrap_or(false),
                    core: state.pointer("/device/gpuOverclock/core").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    memory: state.pointer("/device/gpuOverclock/memory").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                });
            }
            if let Some(draft) = inner.drafts.oc.as_mut() {
                match id {
                    SliderId::OcCore => draft.core = value,
                    SliderId::OcMem => draft.memory = value,
                    _ => {}
                }
            }
        }
        SliderId::EyeTemp => {
            inner.drafts.eye_temp = Some(value);
        }
        SliderId::ExtBrightness(index) => {
            inner.drafts.ext_brightness.insert(index, value);
        }
    }
}

fn handle_click(app: &App, x: f32, y: f32) -> bool {
    let action = {
        let mut inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        inner.mouse = (x, y);
        inner.pending_menu = None;
        let Some((group, index)) = hit_test(&inner, x, y) else {
            return false;
        };
        let Some(action) = hit_action(&inner, group, index) else {
            return false;
        };
        if let Action::Slider(spec) = action {
            let rect = inner
                .frame
                .as_ref()
                .and_then(|frame| frame.content_hits.get(index))
                .map(|hit| hit.rect)
                .unwrap_or(Rect::default());
            let ratio = if rect.w > 0.0 { ((x - rect.x) / rect.w).clamp(0.0, 1.0) } else { 0.0 };
            let raw = spec.min + (spec.max - spec.min) * ratio;
            let value = if spec.step > 0.0 {
                ((raw / spec.step).round() * spec.step).clamp(spec.min, spec.max)
            } else {
                raw
            };
            apply_slider_value(&mut inner, spec.id, value);
            inner.slider_drag = Some(SliderDrag { spec, rect });
            drop(inner);
            invalidate_panel(app);
            return true;
        }
        if matches!(action, Action::TimeSelect(_) | Action::HotkeySelect(_)) {
            let rect = inner
                .frame
                .as_ref()
                .and_then(|frame| match group {
                    2 => frame.overlay_hits.get(index),
                    1 => frame.content_hits.get(index),
                    _ => frame.chrome_hits.get(index),
                })
                .map(|hit| hit.rect)
                .unwrap_or(Rect::default());
            inner.pending_menu = Some((action, rect));
            drop(inner);
            return true;
        }
        action
    };
    perform_action(app, action);
    false
}

fn finish_slider_drag(app: &App) {
    let pending = {
        let mut inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        inner.slider_drag.take()
    };
    let Some(drag) = pending else {
        return;
    };
    let (page, status, command, json_value) = {
        let inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        match drag.spec.id {
            SliderId::CpuPl1 | SliderId::CpuPl2 | SliderId::CpuTau | SliderId::CpuTcc => return,
            SliderId::OcCore | SliderId::OcMem => return,
            SliderId::EyeTemp => {
                let value = inner.drafts.eye_temp.unwrap_or(50.0).round();
                ("display", "eye", pcmd::EYECARE_SET_TEMPERATURE, json!(value as i64))
            }
            SliderId::ExtBrightness(index) => {
                let value = inner.drafts.ext_brightness.get(&index).copied().unwrap_or(0.0).round();
                let id = inner
                    .state
                    .pointer(&format!("/display/externalMonitors/{index}/id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                ("display", "external", pcmd::DISPLAY_SET_EXTERNAL_BRIGHTNESS, json!({ "id": id, "brightness": value as i64 }))
            }
        }
    };
    dispatch_command(app, page, status, command, json_value);
}

fn scroll_by(app: &App, delta: f32) {
    let changed = {
        let mut inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        let page = inner.page;
        let current = inner.scroll.get(page).copied().unwrap_or(0.0);
        let max = inner.max_scroll.max(0.0);
        let next = (current + delta).clamp(0.0, max);
        inner.scroll.insert(page, next);
        (next - current).abs() > 0.01
    };
    if changed {
        invalidate_panel(app);
    }
}

// ---------------------------------------------------------------------------
// Actions and commands
// ---------------------------------------------------------------------------

fn perform_action(app: &App, action: Action) {
    match action {
        Action::Cmd { cmd, value, status, confirm } => {
            if let Some(spec) = confirm {
                if let Ok(mut inner) = app.inner.lock() {
                    inner.confirm = Some(PendingConfirm {
                        spec,
                        action: Action::Cmd {
                            cmd,
                            value,
                            status,
                            confirm: None,
                        },
                    });
                }
                invalidate_panel(app);
            } else {
                let page = app
                    .inner
                    .lock()
                    .map(|inner| inner.page)
                    .unwrap_or("overview");
                dispatch_command(app, page, status, cmd, value);
            }
        }
        Action::Nav(page) => {
            if let Ok(mut inner) = app.inner.lock() {
                inner.page = page;
                inner.scroll.insert(page, 0.0);
                inner.mouse = (-100.0, -100.0);
                inner.drafts.tiles_edit = false;
            }
            invalidate_panel(app);
        }
        Action::Window(action) => handle_window_action(app, action),
        Action::Slider(_) => {}
        Action::OverviewTile(id) => {
            let edit = app
                .inner
                .lock()
                .map(|inner| inner.drafts.tiles_edit)
                .unwrap_or(false);
            if !edit {
                if let Some((command, value)) = overview_tile_command(app, &id) {
                    dispatch_command(app, "overview", "tile", command, value);
                }
            }
        }
        Action::TilesToggleEdit => {
            if let Ok(mut inner) = app.inner.lock() {
                inner.drafts.tiles_edit = !inner.drafts.tiles_edit;
            }
            invalidate_panel(app);
        }
        Action::TilesReset => {
            update_tiles(app, |_, _| honor_core::tiles::reset_to_default());
        }
        Action::TilesAdd(id) => {
            let Some(kind) = honor_core::tiles::OverviewTileKind::from_id(&id) else {
                return;
            };
            update_tiles(app, move |configured, _| {
                if configured.len() >= honor_core::tiles::MAX_TILES {
                    configured
                } else {
                    honor_core::tiles::add(&configured, kind)
                }
            });
        }
        Action::TilesRemove(id) => {
            let Some(kind) = honor_core::tiles::OverviewTileKind::from_id(&id) else {
                return;
            };
            update_tiles(app, move |configured, _| {
                match configured.iter().position(|item| *item == kind) {
                    Some(index) => honor_core::tiles::remove_at(&configured, index as i32),
                    None => configured,
                }
            });
        }
        Action::TilesMove { id, delta } => {
            let Some(kind) = honor_core::tiles::OverviewTileKind::from_id(&id) else {
                return;
            };
            update_tiles(app, move |configured, state| {
                match configured.iter().position(|item| *item == kind) {
                    Some(index) => honor_core::tiles::move_visible(
                        &configured,
                        index as i32,
                        delta,
                        |candidate| {
                            crate::native::pages::overview::tile_kind_supported(state, candidate)
                        },
                    ),
                    None => configured,
                }
            });
        }
        Action::ResetCpu => {
            if let Ok(mut inner) = app.inner.lock() {
                let state = inner.state.clone();
                inner.drafts.cpu = Some(CpuDraft {
                    pl1: state.pointer("/device/cpuLimitsDefault/pl1").and_then(Value::as_f64).unwrap_or(45.0) as f32,
                    pl2: state.pointer("/device/cpuLimitsDefault/pl2").and_then(Value::as_f64).unwrap_or(65.0) as f32,
                    tau: state.pointer("/device/cpuLimitsDefault/tau").and_then(Value::as_f64).unwrap_or(28.0) as f32,
                    tcc: state.pointer("/device/cpuLimitsDefault/tcc").and_then(Value::as_f64).unwrap_or(95.0) as f32,
                });
            }
            invalidate_panel(app);
        }
        Action::ToggleOc => {
            if let Ok(mut inner) = app.inner.lock() {
                if inner.drafts.oc.is_none() {
                    let state = &inner.state;
                    inner.drafts.oc = Some(OcDraft {
                        enabled: state.pointer("/device/gpuOverclock/enabled").and_then(Value::as_bool).unwrap_or(false),
                        core: state.pointer("/device/gpuOverclock/core").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                        memory: state.pointer("/device/gpuOverclock/memory").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    });
                }
                if let Some(draft) = inner.drafts.oc.as_mut() {
                    draft.enabled = !draft.enabled;
                }
            }
            invalidate_panel(app);
        }
        Action::DismissModal => {
            if let Ok(mut inner) = app.inner.lock() {
                inner.confirm = None;
            }
            invalidate_panel(app);
        }
        Action::AcceptModal => {
            let pending = app.inner.lock().ok().and_then(|mut inner| inner.confirm.take());
            invalidate_panel(app);
            if let Some(pending) = pending {
                if let Action::Cmd { cmd, value, status, .. } = pending.action {
                    let page = app.inner.lock().map(|inner| inner.page).unwrap_or("overview");
                    dispatch_command(app, page, status, cmd, value);
                }
            }
        }
        Action::TimeSelect(field) => show_time_menu(app, field, None),
        Action::HotkeySelect(key) => show_hotkey_menu(app, key, None),
    }
}

fn update_tiles(app: &App, update: impl FnOnce(Vec<honor_core::tiles::OverviewTileKind>, &Value) -> Vec<honor_core::tiles::OverviewTileKind>) {
    let state = match app.inner.lock() {
        Ok(inner) => inner.state.clone(),
        Err(_) => return,
    };
    if state.is_null() {
        return;
    }
    let configured: Vec<honor_core::tiles::OverviewTileKind> = match state
        .get("tiles")
        .and_then(Value::as_array)
    {
        Some(items) => items
            .iter()
            .filter_map(Value::as_str)
            .filter_map(honor_core::tiles::OverviewTileKind::from_id)
            .collect(),
        None => honor_core::tiles::DEFAULT_IDS.to_vec(),
    };
    let next = update(configured, &state);
    let value = json!(next
        .iter()
        .map(|kind| kind.id().to_string())
        .collect::<Vec<_>>());
    dispatch_command(app, "overview", "tiles", "tiles.set", value);
}

fn overview_tile_command(app: &App, id: &str) -> Option<(&'static str, Value)> {
    let state = app.inner.lock().ok()?.state.clone();
    let d = state.get("device")?;
    let disp = state.get("display").unwrap_or(&Value::Null);
    let audio = state.get("audio").unwrap_or(&Value::Null);
    let settings = state.get("settings").unwrap_or(&Value::Null);
    match id {
        "battery" => {
            let order = ["Disabled", "Home", "Office", "Travel"];
            let current = d.get("batteryMode").and_then(Value::as_str).unwrap_or("Disabled");
            let idx = order.iter().position(|m| *m == current).unwrap_or(0);
            Some((pcmd::POWER_SET_BATTERY_MODE, json!(order[(idx + 1) % order.len()])))
        }
        "performance" => {
            let order: Vec<String> = state
                .pointer("/capabilities/performanceModeList")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .filter(|modes: &Vec<String>| !modes.is_empty())
                .unwrap_or_else(|| {
                    vec![
                        "Smart".to_string(),
                        "Performance".to_string(),
                        "Hunter".to_string(),
                    ]
                });
            let current = d.get("performanceMode").and_then(Value::as_str).unwrap_or("Smart");
            let idx = order.iter().position(|m| m == current).unwrap_or(0);
            let next = &order[(idx + 1) % order.len()];
            Some((pcmd::POWER_SET_PERFORMANCE_MODE, json!(next)))
        }
        "refresh_rate" => {
            let rates: Vec<u32> = disp
                .get("supportedRates")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(|v| v.as_u64().map(|n| n as u32)).collect())
                .unwrap_or_default();
            if rates.is_empty() {
                return None;
            }
            let current = disp.get("currentRate").and_then(Value::as_u64).unwrap_or(0) as u32;
            let idx = rates.iter().position(|r| *r == current).unwrap_or(0);
            Some((pcmd::DISPLAY_SET_REFRESH_RATE, json!(rates[(idx + 1) % rates.len()])))
        }
        "eye_care" => {
            let enabled = disp.pointer("/eyeCare/enabled").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::EYECARE_SET_ENABLED, json!(!enabled)))
        }
        "backlight" => {
            let order = ["Off", "Low", "High"];
            let current = d.get("backlightLevel").and_then(Value::as_str).unwrap_or("Off");
            let idx = order.iter().position(|m| *m == current).unwrap_or(0);
            Some((pcmd::KEYBOARD_SET_BACKLIGHT, json!(order[(idx + 1) % order.len()])))
        }
        "windows_theme" => {
            let dark = settings.get("windowsTheme").and_then(Value::as_str).unwrap_or("dark") == "dark";
            Some((pcmd::SETTINGS_SET_WINDOWS_THEME, json!(if dark { "light" } else { "dark" })))
        }
        "keep_awake" => {
            let enabled = disp.pointer("/keepAwake/enabled").and_then(Value::as_bool).unwrap_or(false);
            let minutes = disp.pointer("/keepAwake/minutes").and_then(Value::as_i64).unwrap_or(30);
            let stop = disp.pointer("/keepAwake/stopOnUnplug").and_then(Value::as_bool).unwrap_or(true);
            Some((pcmd::DISPLAY_SET_KEEP_AWAKE, json!({ "enabled": !enabled, "minutes": minutes, "stopOnUnplug": stop })))
        }
        "windows_power_mode" => {
            let order = ["BestPowerEfficiency", "Balanced", "BestPerformance"];
            let current = d.get("windowsPowerMode").and_then(Value::as_str).unwrap_or("Balanced");
            let idx = order.iter().position(|m| *m == current).unwrap_or(1);
            Some((pcmd::POWER_SET_WINDOWS_POWER_MODE, json!(order[(idx + 1) % order.len()])))
        }
        "one_time_full_charge" => {
            let on = d.get("oneTimeCharge").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::POWER_SET_CHARGE_ONCE, json!(!on)))
        }
        "lid_open_power_on" => {
            let on = d.get("lidOpenPowerOn").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::POWER_SET_LID_OPEN_POWER_ON, json!(!on)))
        }
        "touchscreen" => {
            let on = d.get("touchscreen").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::TOUCHPAD_SET_TOUCHSCREEN, json!(!on)))
        }
        "color_mode" => {
            let modes: Vec<String> = disp
                .get("colorModesAvailable")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            if modes.is_empty() {
                return None;
            }
            let current = disp.get("colorMode").and_then(Value::as_str).unwrap_or("native");
            let idx = modes.iter().position(|m| m == current).unwrap_or(0);
            Some((pcmd::DISPLAY_SET_COLOR_MODE, json!(modes[(idx + 1) % modes.len()])))
        }
        "natural_light" => {
            let on = disp.pointer("/eyeCare/naturalLight").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::EYECARE_SET_NATURAL_LIGHT, json!(!on)))
        }
        "win_key_lock" => {
            let order = ["Normal", "BlockStandalone", "BlockAll"];
            let current = d.get("winKeyLock").and_then(Value::as_str).unwrap_or("Normal");
            let idx = order.iter().position(|m| *m == current).unwrap_or(0);
            Some((pcmd::KEYBOARD_SET_WIN_KEY_LOCK, json!(order[(idx + 1) % order.len()])))
        }
        "fn_lock" => {
            let current = d.get("fnLock").and_then(Value::as_str).unwrap_or("Multimedia");
            Some((pcmd::KEYBOARD_SET_FN_LOCK, json!(if current == "Multimedia" { "FunctionKeys" } else { "Multimedia" })))
        }
        "call_noise_reduction" => {
            let on = audio.get("callNoise").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::AUDIO_SET_CALL_NOISE, json!(!on)))
        }
        "mic_scene" => {
            let order = ["Single", "Group", "Ambient"];
            let current = audio.get("micScene").and_then(Value::as_str).unwrap_or("Single");
            let idx = order.iter().position(|m| *m == current).unwrap_or(0);
            Some((pcmd::AUDIO_SET_MIC_SCENE, json!(order[(idx + 1) % order.len()])))
        }
        "speaker_profile" => {
            let list: Vec<String> = audio
                .get("speakerProfiles")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            if list.is_empty() {
                return None;
            }
            let current = audio.get("speakerProfile").and_then(Value::as_str).unwrap_or("standard");
            let idx = list.iter().position(|p| p == current).unwrap_or(0);
            Some((pcmd::AUDIO_SET_SPEAKER_PROFILE, json!(list[(idx + 1) % list.len()])))
        }
        "auto_start" => {
            let on = settings.get("startup").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::SETTINGS_SET_STARTUP, json!(!on)))
        }
        "touchpad_pressure" => {
            let current = d.pointer("/touchpad/pressure").and_then(Value::as_str).unwrap_or("High");
            Some((pcmd::TOUCHPAD_SET_PRESSURE, json!(if current == "Low" { "High" } else { "Low" })))
        }
        "touchpad_haptics" => {
            let order = ["Low", "Medium", "High"];
            let current = d.pointer("/touchpad/haptics").and_then(Value::as_str).unwrap_or("Medium");
            let idx = order.iter().position(|m| *m == current).unwrap_or(1);
            Some((pcmd::TOUCHPAD_SET_HAPTICS, json!(order[(idx + 1) % order.len()])))
        }
        "gesture_brightness" | "gesture_volume" | "gesture_control_center" | "gesture_corners" => {
            let key = match id {
                "gesture_brightness" => "brightness",
                "gesture_volume" => "volume",
                "gesture_control_center" => "controlCenter",
                _ => "windowCorners",
            };
            let on = d.pointer(&format!("/touchpad/gestures/{key}")).and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::TOUCHPAD_SET_GESTURE, json!({ "gesture": key, "enabled": !on })))
        }
        "refresh_rate_auto" => {
            let auto = disp.get("refreshAuto").and_then(Value::as_bool).unwrap_or(false);
            let battery = disp.get("batteryRate").and_then(Value::as_i64).unwrap_or(60);
            let ac = disp.get("acRate").and_then(Value::as_i64).unwrap_or(120);
            let skip = disp.get("skipFullscreen").and_then(Value::as_bool).unwrap_or(true);
            Some((pcmd::DISPLAY_SET_REFRESH_RULES, json!({ "auto": !auto, "batteryRate": battery, "acRate": ac, "skipFullscreen": skip })))
        }
        "backlight_schedule" => {
            let enabled = d.pointer("/backlightSchedule/enabled").and_then(Value::as_bool).unwrap_or(false);
            let start = d.pointer("/backlightSchedule/start").and_then(Value::as_str).unwrap_or("19:00");
            let end = d.pointer("/backlightSchedule/end").and_then(Value::as_str).unwrap_or("23:00");
            let level = d.pointer("/backlightSchedule/level").and_then(Value::as_str).unwrap_or("Low");
            Some((pcmd::KEYBOARD_SET_BACKLIGHT_SCHEDULE, json!({ "enabled": !enabled, "start": start, "end": end, "level": level })))
        }
        "external_brightness" => {
            let on = disp.get("externalSync").and_then(Value::as_bool).unwrap_or(false);
            Some((pcmd::DISPLAY_SET_EXTERNAL_SYNC, json!(!on)))
        }
        "function_hotkeys" => {
            let on = state
                .pointer("/services/hotkeysEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            Some((pcmd::SERVICES_SET_HARDWARE_HOTKEYS, json!(!on)))
        }
        "low_charger_alert" => {
            let on = d
                .pointer("/alerts/lowCharger")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some((pcmd::POWER_SET_ALERTS, json!({ "lowCharger": !on })))
        }
        "low_battery_alert" => {
            let on = d
                .pointer("/alerts/lowBattery")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some((pcmd::POWER_SET_ALERTS, json!({ "lowBattery": !on })))
        }
        "notifications" => {
            let on = settings
                .get("notifications")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            Some((pcmd::SETTINGS_SET_NOTIFICATIONS, json!(!on)))
        }
        _ => None,
    }
}

fn dispatch_command(
    app: &App,
    page: &'static str,
    status_key: &'static str,
    command: &'static str,
    value: Value,
) {
    let busy_text = {
        let mut inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        let lang = inner.lang;
        if !status_key.is_empty() {
            inner.statuses.insert(
                format!("{page}|{status_key}"),
                StatusEntry {
                    kind: StatusKind::Busy,
                    text: tr(lang, "status.applying"),
                },
            );
        }
        tr(lang, "status.applying")
    };
    let _ = busy_text;
    invalidate_panel(app);
    let bridge = app.bridge.clone();
    let backend = Arc::clone(&app.backend);
    let key = format!("{page}|{status_key}|{command}|{value}");
    let _ = key;
    let _ = std::thread::Builder::new()
        .name("honor-ui-command".to_string())
        .spawn(move || {
            let result = backend.execute(command, Some(&value));
            let state = backend::state_json();
            bridge.post(UiEvent::ExecDone {
                page,
                status_key,
                command: command.to_string(),
                value,
                result,
                state,
            });
        });
}

fn show_time_menu(app: &App, field: TimeField, anchor: Option<POINT>) {
    let hwnd_raw = app.panel_hwnd.load(Ordering::SeqCst);
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let (selected_hour, current) = {
        let inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        match field {
            TimeField::BacklightStart => (
                parse_hour(inner.state.pointer("/device/backlightSchedule/start").and_then(Value::as_str)),
                inner.state.pointer("/device/backlightSchedule").cloned().unwrap_or(Value::Null),
            ),
            TimeField::BacklightEnd => (
                parse_hour(inner.state.pointer("/device/backlightSchedule/end").and_then(Value::as_str)),
                inner.state.pointer("/device/backlightSchedule").cloned().unwrap_or(Value::Null),
            ),
            TimeField::EyeStart => (
                parse_hour(inner.state.pointer("/display/eyeCare/schedule/start").and_then(Value::as_str)),
                inner.state.pointer("/display/eyeCare/schedule").cloned().unwrap_or(Value::Null),
            ),
            TimeField::EyeEnd => (
                parse_hour(inner.state.pointer("/display/eyeCare/schedule/end").and_then(Value::as_str)),
                inner.state.pointer("/display/eyeCare/schedule").cloned().unwrap_or(Value::Null),
            ),
        }
    };
    let items: Vec<(String, bool)> = (0..24u8)
        .map(|hour| (format!("{hour:02}:00"), Some(hour) == selected_hour))
        .collect();
    let Some(index) = pick_menu(hwnd, &items, anchor) else {
        return;
    };
    let hour_text = format!("{index:02}:00");
    match field {
        TimeField::BacklightStart | TimeField::BacklightEnd => {
            let enabled = current.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let mut start = current.get("start").and_then(Value::as_str).unwrap_or("19:00").to_string();
            let mut end = current.get("end").and_then(Value::as_str).unwrap_or("23:00").to_string();
            let level = current.get("level").and_then(Value::as_str).unwrap_or("Low").to_string();
            if matches!(field, TimeField::BacklightStart) {
                start = hour_text;
            } else {
                end = hour_text;
            }
            dispatch_command(
                app,
                "keyboard",
                "backlight",
                pcmd::KEYBOARD_SET_BACKLIGHT_SCHEDULE,
                json!({ "enabled": enabled, "start": start, "end": end, "level": level }),
            );
        }
        TimeField::EyeStart | TimeField::EyeEnd => {
            let mode = current.get("mode").and_then(Value::as_str).unwrap_or("custom").to_string();
            let mut start = current.get("start").and_then(Value::as_str).unwrap_or("19:00").to_string();
            let mut end = current.get("end").and_then(Value::as_str).unwrap_or("07:00").to_string();
            if matches!(field, TimeField::EyeStart) {
                start = hour_text;
            } else {
                end = hour_text;
            }
            dispatch_command(
                app,
                "display",
                "eye",
                pcmd::EYECARE_SET_SCHEDULE,
                json!({ "mode": mode, "start": start, "end": end }),
            );
        }
    }
}

fn show_hotkey_menu(app: &App, key: &'static str, anchor: Option<POINT>) {
    let hwnd_raw = app.panel_hwnd.load(Ordering::SeqCst);
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let (lang, current) = {
        let inner = match app.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        (
            inner.lang,
            inner
                .state
                .pointer(&format!("/device/hotkeys/{key}"))
                .and_then(Value::as_str)
                .unwrap_or("None")
                .to_string(),
        )
    };
    let items: Vec<(String, bool)> = HOTKEY_ACTIONS
        .iter()
        .map(|action| (tr(lang, &format!("hotkey.action.{action}")), *action == current))
        .collect();
    let Some(index) = pick_menu(hwnd, &items, anchor) else {
        return;
    };
    let action = HOTKEY_ACTIONS[index];
    dispatch_command(
        app,
        "keyboard",
        "hotkeys",
        pcmd::KEYBOARD_SET_HOTKEY,
        json!({ "key": key, "action": action }),
    );
}

fn parse_hour(text: Option<&str>) -> Option<u8> {
    let text = text?;
    text.split(':').next()?.trim().parse::<u8>().ok().filter(|h| *h < 24)
}

fn pick_menu(hwnd: HWND, items: &[(String, bool)], anchor: Option<POINT>) -> Option<usize> {
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_STRING, SetForegroundWindow,
        TrackPopupMenuEx, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
    };
    let menu = unsafe { CreatePopupMenu().ok()? };
    for (index, (label, checked)) in items.iter().enumerate() {
        let mut flags = MF_STRING;
        if *checked {
            flags |= MF_CHECKED;
        }
        let text = wide(label);
        let ok = unsafe { AppendMenuW(menu, flags, index + 1, PCWSTR(text.as_ptr())) };
        if ok.is_err() {
            unsafe {
                let _ = DestroyMenu(menu);
            }
            return None;
        }
    }
    let mut point = anchor.unwrap_or_default();
    unsafe {
        if anchor.is_none() {
            let _ = GetCursorPos(&mut point);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    let selected = unsafe {
        TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, point.x, point.y, hwnd, None)
    };
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
        );
        let _ = DestroyMenu(menu);
    }
    if selected.0 > 0 {
        u32::try_from(selected.0).ok().and_then(|id| (id as usize).checked_sub(1)).filter(|idx| *idx < items.len())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// UI event handling
// ---------------------------------------------------------------------------

fn status_for_result(lang: Lang, result: &Value) -> (StatusKind, String) {
    let outcome = result.get("outcome").and_then(Value::as_str).unwrap_or("failed");
    let message = result
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.is_empty());
    match outcome {
        "applied" => (
            StatusKind::Applied,
            message.unwrap_or_else(|| tr(lang, "status.applied")),
        ),
        "declined" => (StatusKind::Declined, tr(lang, "status.declined")),
        "busy" => (StatusKind::Busy, message.unwrap_or_else(|| tr(lang, "status.busy"))),
        "unconfirmed" => (StatusKind::Unconfirmed, message.unwrap_or_else(|| tr(lang, "status.unconfirmed"))),
        _ => (StatusKind::Failed, message.unwrap_or_else(|| tr(lang, "status.failed"))),
    }
}

fn handle_events_batch(app: &Arc<App>, receiver: &mpsc::Receiver<UiEvent>) {
    while let Ok(event) = receiver.try_recv() {
        match event {
            UiEvent::StateReady(state) => {
                app.refreshing.store(false, Ordering::SeqCst);
                let tray_state = TrayState::from_json(&state);
                let (lang_changed, theme_changed, state_changed, dark) = {
                    let mut inner = match app.inner.lock() {
                        Ok(guard) => guard,
                        Err(_) => continue,
                    };
                    let old_lang = inner.lang;
                    let old_dark = inner.theme_dark;
                    let page = inner.page;
                    let state_changed = if page == "overview" {
                        inner.state != state
                    } else {
                        state_stable_changed(&inner.state, &state)
                    };
                    apply_state(&mut inner, state);
                    (
                        inner.lang != old_lang,
                        inner.theme_dark != old_dark,
                        state_changed,
                        inner.theme_dark,
                    )
                };
                let raw = app.panel_hwnd.load(Ordering::SeqCst);
                if raw != 0 {
                    let hwnd = HWND(raw as *mut core::ffi::c_void);
                    if theme_changed {
                        apply_dwm_theme(hwnd, dark);
                    }
                    if state_changed || theme_changed || lang_changed {
                        invalidate_panel(app);
                    }
                }
                let tray_raw = app.tray_hwnd.load(Ordering::SeqCst);
                if tray_raw != 0 {
                    tray::update_tray(HWND(tray_raw as *mut core::ffi::c_void), &tray_state);
                }
                if TRAY_MENU_PENDING.swap(false, Ordering::SeqCst) && tray_raw != 0 {
                    let _ = unsafe {
                        PostMessageW(
                            Some(HWND(tray_raw as *mut core::ffi::c_void)),
                            WM_APP_TRAY_MENU,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                }
                let _ = lang_changed;
            }
            UiEvent::RefreshRequest => request_refresh(app),
            UiEvent::ShowPanel => show_panel(app),
            UiEvent::Notify { title, body } => {
                if store::bool_default_true(keys::NOTIFICATIONS_ENABLED) {
                    crate::notifications::show(&title, &body);
                }
            }
            UiEvent::ExecDone {
                page,
                status_key,
                command,
                value,
                result,
                state,
            } => {
                let outcome = result
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                    .to_string();
                let mut cleanup_exit = false;
                {
                    let mut inner = match app.inner.lock() {
                        Ok(guard) => guard,
                        Err(_) => continue,
                    };
                    let lang = inner.lang;
                    let (kind, text) = status_for_result(lang, &result);
                    if !status_key.is_empty() {
                        inner.statuses.insert(
                            format!("{page}|{status_key}"),
                            StatusEntry { kind, text: text.clone() },
                        );
                    }
                    if outcome == "applied" {
                        match command.as_str() {
                            "power.set_cpu_limits" => inner.drafts.cpu = None,
                            "power.set_gpu_overclock" => inner.drafts.oc = None,
                            "eyecare.set_temperature" => inner.drafts.eye_temp = None,
                            "display.set_external_brightness" => inner.drafts.ext_brightness.clear(),
                            "settings.set_placement" => {
                                if let Some(text) = value.as_str() {
                                    drop(inner);
                                    reposition_after_placement(app, text);
                                    inner = match app.inner.lock() {
                                        Ok(guard) => guard,
                                        Err(_) => continue,
                                    };
                                }
                            }
                            "settings.cleanup_and_exit" => cleanup_exit = true,
                            _ => {}
                        }
                    } else if command == "eyecare.set_temperature" {
                        inner.drafts.eye_temp = None;
                    } else if command == "display.set_external_brightness" {
                        inner.drafts.ext_brightness.clear();
                    }
                    apply_state(&mut inner, state);
                }
                if cleanup_exit {
                    let bridge = app.bridge.clone();
                    let _ = std::thread::Builder::new()
                        .name("honor-cleanup-exit".to_string())
                        .spawn(move || {
                            std::thread::sleep(Duration::from_millis(250));
                            let _ = honor_platform::shell::set_autostart_enabled(false);
                            let _ = std::process::Command::new("reg")
                                .args(["delete", r"HKCU\Software\HonorMagicBookHelper", "/f"])
                                .status();
                            let _ = std::fs::remove_dir_all(log::data_dir());
                            bridge.post(UiEvent::Quit);
                        });
                    continue;
                }
                if outcome == "applied" {
                    let page = page;
                    let status_key = status_key;
                    let _ = (page, status_key);
                    refresh_sensors_async(app);
                }
                invalidate_panel(app);
            }
            UiEvent::Quit => {
                begin_quit(app);
            }
        }
    }
}

fn refresh_sensors_async(app: &App) {
    if !privileged::are_tasks_available() {
        return;
    }
    let bridge = app.bridge.clone();
    let _ = std::thread::Builder::new()
        .name("honor-sensor-refresh".to_string())
        .spawn(move || {
            let _ = privileged::run_privileged_command_short(
                "--read-sensors",
                &honor_platform::shell::new_guid_hex(),
                Elevation::Never,
            );
            bridge.post(UiEvent::RefreshRequest);
        });
}

fn reposition_after_placement(app: &App, placement: &str) {
    let raw = app.panel_hwnd.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    let Some((_, _, width, height)) = window_rect_physical(hwnd) else {
        return;
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
            let work = info.rcWork;
            let (x, y) = match placement {
                "left" => (work.left + (24.0 * app.inner.lock().map(|i| i.scale).unwrap_or(1.0)) as i32, work.top + (work.bottom - work.top - height) / 2),
                "floating" => (work.left + 120, work.top + 80),
                _ => (work.left + (work.right - work.left - width) / 2, work.top + (work.bottom - work.top - height) / 2),
            };
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

// ---------------------------------------------------------------------------
// Background services
// ---------------------------------------------------------------------------

fn notify_sink(bridge: UiBridge) -> NotifyFn {
    Arc::new(move |message: &str| {
        log::info(&format!("Notification: {message}"));
        bridge.post(UiEvent::Notify {
            title: tr(initial_lang(), "app.name"),
            body: message.to_string(),
        });
    })
}

fn notification_text(lang: Lang, notification: &EventNotification) -> (String, String) {
    let title = tr(lang, "app.name");
    let body = match notification {
        EventNotification::PerformanceMode(enabled) => {
            let name = tr(lang, if *enabled { "perf.Performance" } else { "perf.Smart" });
            match lang {
                Lang::Zh => format!("已切换到{name}"),
                Lang::En => format!("Switched to {name}"),
                Lang::Ru => format!("Режим переключён: {name}"),
            }
        }
        EventNotification::PerformanceModeBlocked(reason) => match reason {
            honor_core::performance::PerformanceBlockReason::AcPowerRequired => match lang {
                Lang::Zh => "性能模式需要接通电源。".to_string(),
                Lang::En => "Performance mode requires AC power.".to_string(),
                Lang::Ru => "Для режима производительности нужно питание от сети.".to_string(),
            },
            honor_core::performance::PerformanceBlockReason::BatteryBelowMinimum => match lang {
                Lang::Zh => "电量低于 20%，无法开启性能模式。".to_string(),
                Lang::En => "Battery is below 20%; performance mode is unavailable.".to_string(),
                Lang::Ru => "Заряд ниже 20%: режим производительности недоступен.".to_string(),
            },
        },
        EventNotification::Backlight(level) => trf(lang, "keyboard.backlight.title", &[]) + " · " + &tr(lang, &format!("backlight.{}", level.as_str())),
        EventNotification::MicrophoneMuted(muted) => match lang {
            Lang::Zh => format!("麦克风已{}", if *muted { "静音" } else { "取消静音" }),
            Lang::En => format!("Microphone {}", if *muted { "muted" } else { "unmuted" }),
            Lang::Ru => format!("Микрофон {}", if *muted { "выключен" } else { "включён" }),
        },
        EventNotification::CameraOff(off) => match lang {
            Lang::Zh => format!("摄像头已{}", if *off { "关闭" } else { "开启" }),
            Lang::En => format!("Camera {}", if *off { "disabled" } else { "enabled" }),
            Lang::Ru => format!("Камера {}", if *off { "выключена" } else { "включена" }),
        },
        EventNotification::CameraUnsupported => match lang {
            Lang::Zh => "当前驱动不支持摄像头开关。".to_string(),
            Lang::En => "The camera switch is not supported by this driver.".to_string(),
            Lang::Ru => "Драйвер не поддерживает выключатель камеры.".to_string(),
        },
        EventNotification::TouchpadDisabled(disabled) => match lang {
            Lang::Zh => format!("触摸板已{}", if *disabled { "禁用" } else { "启用" }),
            Lang::En => format!("Touchpad {}", if *disabled { "disabled" } else { "enabled" }),
            Lang::Ru => format!("Тачпад {}", if *disabled { "отключён" } else { "включён" }),
        },
        EventNotification::RefreshRate { hertz, .. } => match lang {
            Lang::Zh => format!("刷新率已切换为 {hertz} Hz"),
            Lang::En => format!("Refresh rate set to {hertz} Hz"),
            Lang::Ru => format!("Частота обновления: {hertz} Гц"),
        },
        EventNotification::TouchscreenOff(off) => match lang {
            Lang::Zh => format!("触摸屏已{}", if *off { "关闭" } else { "开启" }),
            Lang::En => format!("Touchscreen {}", if *off { "disabled" } else { "enabled" }),
            Lang::Ru => format!("Сенсорный экран {}", if *off { "выключен" } else { "включён" }),
        },
        EventNotification::WinKeyLock(mode) => tr(lang, &format!("winkey.{}", mode.as_str())),
    };
    (title, body)
}

fn start_background_services(app: &Arc<App>, guard: SingleInstanceGuard) {
    let bridge = app.bridge.clone();
    let backend = Arc::clone(&app.backend);
    let show_bridge = bridge.clone();
    let notify_bridge = bridge.clone();
    let refresh_bridge = bridge.clone();
    let run_privileged_bridge = bridge.clone();
    let _ = run_privileged_bridge;
    let lang_of = |app: &App| app.inner.lock().map(|i| i.lang).unwrap_or(Lang::En);

    let app_for_notify = Arc::clone(app);
    let notify = move |notification: EventNotification| {
        let lang = lang_of(&app_for_notify);
        let (title, body) = notification_text(lang, &notification);
        log::info(&format!("Event notification: {body}"));
        notify_bridge.post(UiEvent::Notify { title, body });
    };

    let toggle_bridge = bridge.clone();
    let toggle_backend = Arc::clone(&backend);
    let toggle_lang = Arc::clone(app);
    let toggle_perf = move || {
        let bridge = toggle_bridge.clone();
        let backend = Arc::clone(&toggle_backend);
        let app = Arc::clone(&toggle_lang);
        let _ = std::thread::Builder::new()
            .name("honor-toggle-perf".to_string())
            .spawn(move || {
                let state = backend::state_json();
                let current = state
                    .pointer("/device/performanceMode")
                    .and_then(Value::as_str)
                    .unwrap_or("Smart");
                let target = if current == "Smart" { "Performance" } else { "Smart" };
                let result = backend.execute("power.set_performance_mode", Some(&json!(target)));
                let state = backend::state_json();
                let lang = app.inner.lock().map(|i| i.lang).unwrap_or(Lang::En);
                if result.get("outcome").and_then(Value::as_str) == Some("applied") {
                    let (title, body) = notification_text(
                        lang,
                        &EventNotification::PerformanceMode(target != "Smart"),
                    );
                    bridge.post(UiEvent::Notify { title, body });
                }
                bridge.post(UiEvent::ExecDone {
                    page: "power",
                    status_key: "perf",
                    command: "power.set_performance_mode".to_string(),
                    value: json!(target),
                    result,
                    state,
                });
            });
    };

    let perf_bridge = bridge.clone();
    let perf_handler = move |enabled: bool, from_key: bool| {
        let power = system::read_power_status();
        if enabled
            && honor_core::performance::performance_block_reason(power.ac_online, power.battery_percent)
                .is_some()
        {
            let _ = privileged::run_privileged_command_short(
                "--apply-power-unlock",
                "Smart",
                Elevation::Never,
            );
            store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, false);
            store::write_bool(keys::HUNTER_MODE_ACTIVE, false);
            store::patch_snapshot(|snapshot| {
                snapshot.performance_mode = Some(0);
            });
        } else {
            if enabled {
                background::remember_current_before_performance();
            }
            let _ = background::sync_for_performance_mode(enabled, "event");
            store::patch_snapshot(|snapshot| {
                snapshot.performance_mode = Some(if enabled { 1 } else { 0 });
            });
        }
        if from_key {
            let app_for_lang = APP.get().cloned();
            let lang = app_for_lang
                .and_then(|app| app.inner.lock().ok().map(|i| i.lang))
                .unwrap_or(Lang::En);
            let (title, body) = notification_text(lang, &EventNotification::PerformanceMode(enabled));
            perf_bridge.post(UiEvent::Notify { title, body });
        }
        backend::invalidate_hnsdk_probe();
        refresh_if_panel(&perf_bridge);
    };

    let camera_grant_bridge = bridge.clone();
    let camera_set_bridge = bridge.clone();
    let acpi_grant_bridge = bridge.clone();
    let mode_bridge = bridge.clone();
    let charger_bridge = bridge.clone();
    let power_bridge = bridge.clone();
    let display_bridge = bridge.clone();
    let touchpad_bridge = bridge.clone();

    let handlers = EventHandlers::new(
        move || show_bridge.post(UiEvent::ShowPanel),
        notify,
        move || refresh_if_panel(&refresh_bridge),
        move |argument, value| {
            privileged::run_privileged_command_short(argument, value, Elevation::Interactive)
                .is_applied()
        },
    )
    .with_toggle_performance_mode(toggle_perf)
    .with_performance_mode_changed(perf_handler)
    .with_grant_camera_access(move |interactive| {
        let elevation = if interactive { Elevation::Interactive } else { Elevation::Never };
        let applied = privileged::run_privileged_command_short("--grant-camera-access", "1", elevation)
            .is_applied();
        if applied {
            refresh_if_panel(&camera_grant_bridge);
        }
        applied
    })
    .with_set_camera_off_privileged(move |off| {
        let applied = privileged::run_privileged_command_short(
            "--apply-camera-off",
            if off { "true" } else { "false" },
            Elevation::Interactive,
        )
        .is_applied();
        if applied {
            refresh_if_panel(&camera_set_bridge);
        }
        applied
    })
    .with_acpi_grant(move |interactive| {
        let elevation = if interactive { Elevation::Interactive } else { Elevation::Never };
        let applied = privileged::run_privileged_command_short("--grant-brightness-access", "1", elevation)
            .is_applied();
        if applied {
            refresh_if_panel(&acpi_grant_bridge);
        }
        applied
    })
    .with_mode_readbacks(
        move || {
            let bridge = mode_bridge.clone();
            let _ = std::thread::Builder::new()
                .name("honor-mode-readback".to_string())
                .spawn(move || {
                    let _ = privileged::run_privileged_command_short(
                        "--read-sensors",
                        &honor_platform::shell::new_guid_hex(),
                        Elevation::Never,
                    );
                    refresh_if_panel(&bridge);
                });
        },
        || {},
    )
    .with_charger_handler(move |kind| {
        let notify = notify_sink(charger_bridge.clone());
        let _ = background::handle_wmi_charger_event(kind, &notify);
        refresh_if_panel(&charger_bridge);
    })
    .with_power_line_handler(move |ac_online, changed| {
        if changed {
            let notify = notify_sink(power_bridge.clone());
            let percent = system::read_power_status().battery_percent;
            let _ = background::on_power_status(ac_online, percent, &notify);
            refresh_if_panel(&power_bridge);
        }
    })
    .with_display_handlers(
        move || {
            backend::check_eye_care_schedule();
            refresh_if_panel(&display_bridge);
        },
        || {},
    )
    .with_touchpad_handler(move |_disabled| {
        refresh_if_panel(&touchpad_bridge);
    });

    let runtime = events::start(Arc::new(handlers));
    if let Ok(mut slot) = app.events.lock() {
        *slot = Some(runtime);
    }

    // Activation from a second instance.
    let activate_bridge = bridge.clone();
    instance::spawn_activation_listener(guard, move || {
        activate_bridge.post(UiEvent::ShowPanel);
    });

    // Background application update watcher.
    let update_bridge = bridge.clone();
    let watcher = background::start_update_watcher(Arc::new(move |event| match event {
        UpdateWatchEvent::Available { version } => {
            let lang = APP
                .get()
                .and_then(|app| app.inner.lock().ok().map(|i| i.lang))
                .unwrap_or(Lang::En);
            let body = match lang {
                Lang::Zh => format!("发现新版本 {version}"),
                Lang::En => format!("Version {version} is available"),
                Lang::Ru => format!("Доступна версия {version}"),
            };
            update_bridge.post(UiEvent::Notify {
                title: tr(lang, "app.name"),
                body,
            });
            refresh_if_panel(&update_bridge);
        }
        UpdateWatchEvent::Latest { .. } | UpdateWatchEvent::Failed { .. } | UpdateWatchEvent::Skipped => {
            refresh_if_panel(&update_bridge);
        }
    }));
    if let Ok(mut slot) = app.update_watcher.lock() {
        *slot = Some(watcher);
    }

    // 1-second power/keep-awake loop plus 10 s periodic work.
    let poll_bridge = bridge.clone();
    let poll_app = Arc::clone(app);
    let notify = notify_sink(bridge.clone());
    let _ = std::thread::Builder::new()
        .name("honor-poller".to_string())
        .spawn(move || {
            let mut seconds = 0u64;
            let mut last_ac: Option<bool> = None;
            let events_runtime = poll_app
                .events
                .lock()
                .ok()
                .and_then(|guard| guard.clone());
            loop {
                std::thread::sleep(Duration::from_secs(1));
                seconds += 1;
                let power = system::read_power_status();
                let stop_on_unplug = store::bool_default_true(keys::KEEP_AWAKE_STOP_ON_UNPLUG);
                if crate::keepawake::handle_power_status(power.ac_online, stop_on_unplug) {
                    refresh_if_panel(&poll_bridge);
                }
                let outcome = background::on_power_status(
                    power.ac_online,
                    power.battery_percent,
                    &notify,
                );
                if outcome.alerts.len() > 0 || outcome.ac_changed {
                    refresh_if_panel(&poll_bridge);
                }
                if let Some(runtime) = events_runtime.as_ref() {
                    if last_ac.is_some() && last_ac != Some(power.ac_online) {
                        runtime.notify_power_line_changed(power.ac_online);
                    }
                }
                last_ac = Some(power.ac_online);

                if seconds % 10 == 0 {
                    backend::check_one_time_restore();
                    backend::check_scheduled_settings();
                    backend::check_eye_care_schedule();
                }
                let has_panel = poll_app.panel_hwnd.load(Ordering::SeqCst) != 0;
                if has_panel {
                    let state = backend::state_json();
                    poll_bridge.post(UiEvent::StateReady(state));
                }
                if has_panel
                    && seconds % 30 == 0
                    && privileged::are_tasks_available()
                {
                    let _ = privileged::run_privileged_command_short(
                        "--read-sensors",
                        &honor_platform::shell::new_guid_hex(),
                        Elevation::Never,
                    );
                }
            }
        });
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Runs the GUI thread (tray + on-demand native panel) until Quit.
pub fn run(backend: Arc<Backend>, guard: SingleInstanceGuard) {
    honor_platform::init_process_security();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    gfx::init_gdiplus();
    if !register_window_classes() {
        log::error("Could not register native window classes");
        return;
    }
    let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let tray_hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("HonorControlTray"),
            w!("Honor Control"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(windows::Win32::Foundation::HINSTANCE(instance.0)),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            log::error(&format!("Could not create tray window: {error}"));
            return;
        }
    };
    let tray_raw = tray_hwnd.0 as isize;
    let (tx, rx) = mpsc::channel();
    let tray_atomic = Arc::new(AtomicIsize::new(tray_raw));
    let panel_atomic = Arc::new(AtomicIsize::new(0));
    let bridge = UiBridge {
        tx,
        wake_hwnd: Arc::clone(&tray_atomic),
    };
    let app = Arc::new(App {
        backend: Arc::clone(&backend),
        bridge: bridge.clone(),
        tray_hwnd: tray_atomic,
        panel_hwnd: panel_atomic,
        inner: Mutex::new(Inner::new(initial_lang(), initial_theme_dark())),
        refreshing: AtomicBool::new(false),
        events: Mutex::new(None),
        update_watcher: Mutex::new(None),
    });
    if APP.set(Arc::clone(&app)).is_err() {
        log::error("Native app state already initialized");
        return;
    }
    let initial_tray_state = TrayState::default();
    if !tray::create_tray(tray_hwnd, &initial_tray_state) {
        log::error("Could not create tray icon");
    }
    crate::devices::init_device_probe();
    crate::hooks::init();
    std::thread::spawn(|| {
        honor_audio::microphone::start_background_probe_if_needed();
        honor_audio::call_noise::start_background_probe_if_needed();
        backend::restore_startup_settings();
    });
    let gesture_bridge = bridge.clone();
    crate::gestures::start(move || gesture_bridge.post(UiEvent::ShowPanel));
    start_background_services(&app, guard);
    // Warm the state (including probe caches and capabilities) while the tray
    // starts, so the first panel open paints content immediately instead of a
    // long loading frame.
    request_refresh(&app);

    let mut msg = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        handle_events_batch(&app, &rx);
    }
    log::info("Honor Control exited");
}

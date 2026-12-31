#![allow(unsafe_op_in_unsafe_fn)]
//! Lightweight native notification card (no WebView2): an always-on-top GDI+
//! popup for 6 seconds in the top-right corner, dismissed on click or timeout.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipAddPathArc, GdipClosePathFigure, GdipCreateFont, GdipCreateFontFamilyFromName,
    GdipCreateFromHDC, GdipCreatePath, GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush,
    GdipDeleteFont, GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeleteStringFormat,
    GdipDrawString, GdipFillPath, GdipGraphicsClear, GdipSetStringFormatAlign,
    GdipSetStringFormatFlags, GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming,
    GdipSetTextRenderingHint, FillModeWinding, FontStyleBold, FontStyleRegular, GpBrush, GpFont,
    GpFontFamily, GpGraphics, GpPath, GpSolidFill, GpStringFormat, LineJoinRound, RectF,
    StringAlignmentNear, StringFormatFlagsNoWrap, StringTrimmingEllipsisCharacter,
    TextRenderingHintAntiAliasGridFit, UnitPixel,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, RegisterClassExW,
    SetTimer, ShowWindow, WNDCLASSEXW, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, SW_SHOWNOACTIVATE,
    WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_PAINT, WM_TIMER, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);
static CONTENT: OnceLock<Mutex<(String, String)>> = OnceLock::new();

fn content() -> &'static Mutex<(String, String)> {
    CONTENT.get_or_init(|| Mutex::new((String::new(), String::new())))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn register_class() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(notify_wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("HonorControlNotify"),
            ..Default::default()
        };
        RegisterClassExW(&class) != 0
    })
}

pub fn dismiss() {
    let raw = NOTIFY_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut core::ffi::c_void));
        }
    }
}

/// Shows or replaces the notification card. Must be called on the UI thread.
pub fn show(title: &str, body: &str) {
    if !register_class() {
        return;
    }
    dismiss();
    if let Ok(mut guard) = content().lock() {
        *guard = (title.to_string(), body.to_string());
    }
    let width = 360i32;
    let height = 104i32;
    let (x, y) = unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST),
            &mut info,
        );
        (info.rcWork.right - width - 18, info.rcWork.top + 24)
    };
    let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("HonorControlNotify"),
            w!("Honor Control"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(windows::Win32::Foundation::HINSTANCE(instance.0)),
            None,
        )
    };
    let Ok(hwnd) = hwnd else { return };
    NOTIFY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    unsafe {
        let corner: i32 = 2;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(Some(hwnd), None, true);
        SetTimer(Some(hwnd), 1, 6000, None);
    }
}

unsafe fn draw_card(hdc: windows::Win32::Graphics::Gdi::HDC, width: i32, height: i32) {
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g).0 != 0 || g.is_null() {
        return;
    }
    let _ = GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
    let _ = GdipGraphicsClear(g, 0xFF1C2534);
    // Subtle card background / accent bar.
    let mut brush: *mut GpSolidFill = std::ptr::null_mut();
    if GdipCreateSolidFill(0xFF263345, &mut brush).0 == 0 {
        let mut path: *mut GpPath = std::ptr::null_mut();
        let r = 8.0f32;
        let rect = RectF {
            X: 1.0,
            Y: 1.0,
            Width: width as f32 - 2.0,
            Height: height as f32 - 2.0,
        };
        if GdipCreatePath(FillModeWinding, &mut path).0 == 0 {
            let d = r * 2.0;
            GdipAddPathArc(path, rect.X, rect.Y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, rect.X + rect.Width - d, rect.Y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, rect.X + rect.Width - d, rect.Y + rect.Height - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, rect.X, rect.Y + rect.Height - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
            GdipFillPath(g, brush as *mut GpBrush, path);
            GdipDeletePath(path);
        }
        GdipDeleteBrush(brush as *mut GpBrush);
    }
    if GdipCreateSolidFill(0xFF60CDFF, &mut brush).0 == 0 {
        let mut path: *mut GpPath = std::ptr::null_mut();
        if GdipCreatePath(FillModeWinding, &mut path).0 == 0 {
            let r = 2.0f32;
            let x = 14.0f32;
            let y = 22.0f32;
            let w = 4.0f32;
            let h = height as f32 - 44.0;
            let d = r * 2.0;
            GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
            GdipFillPath(g, brush as *mut GpBrush, path);
            GdipDeletePath(path);
        }
        GdipDeleteBrush(brush as *mut GpBrush);
    }

    let name = wide_nul("Segoe UI Variable Text");
    let mut family: *mut GpFontFamily = std::ptr::null_mut();
    if GdipCreateFontFamilyFromName(PCWSTR(name.as_ptr()), std::ptr::null_mut(), &mut family).0 != 0 {
        let fallback = wide_nul("Segoe UI");
        let _ = GdipCreateFontFamilyFromName(PCWSTR(fallback.as_ptr()), std::ptr::null_mut(), &mut family);
    }
    let (title, body) = content()
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    let mut format: *mut GpStringFormat = std::ptr::null_mut();
    GdipCreateStringFormat(0, 0, &mut format);
    if !format.is_null() {
        GdipSetStringFormatAlign(format, StringAlignmentNear);
        GdipSetStringFormatLineAlign(format, StringAlignmentNear);
        GdipSetStringFormatFlags(format, StringFormatFlagsNoWrap.0);
        GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
    }
    if !family.is_null() {
        let mut font: *mut GpFont = std::ptr::null_mut();
        if GdipCreateFont(family, 13.5, FontStyleBold.0, UnitPixel, &mut font).0 == 0 {
            let units = wide(&title);
            if GdipCreateSolidFill(0xFFF5F7FA, &mut brush).0 == 0 {
                let rect = RectF { X: 28.0, Y: 16.0, Width: width as f32 - 44.0, Height: 22.0 };
                GdipDrawString(g, PCWSTR(units.as_ptr()), units.len() as i32, font, &rect, format, brush as *mut GpBrush);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
            GdipDeleteFont(font);
        }
        let mut font: *mut GpFont = std::ptr::null_mut();
        if GdipCreateFont(family, 12.0, FontStyleRegular.0, UnitPixel, &mut font).0 == 0 {
            let units = wide(&body);
            if GdipCreateSolidFill(0xFFC7D2DF, &mut brush).0 == 0 {
                let mut body_format: *mut GpStringFormat = std::ptr::null_mut();
                GdipCreateStringFormat(0, 0, &mut body_format);
                if !body_format.is_null() {
                    GdipSetStringFormatAlign(body_format, StringAlignmentNear);
                    GdipSetStringFormatLineAlign(body_format, StringAlignmentNear);
                }
                let rect = RectF { X: 28.0, Y: 42.0, Width: width as f32 - 44.0, Height: height as f32 - 56.0 };
                GdipDrawString(
                    g,
                    PCWSTR(units.as_ptr()),
                    units.len() as i32,
                    font,
                    &rect,
                    body_format,
                    brush as *mut GpBrush,
                );
                if !body_format.is_null() {
                    GdipDeleteStringFormat(body_format);
                }
                GdipDeleteBrush(brush as *mut GpBrush);
            }
            GdipDeleteFont(font);
        }
        GdipDeleteFontFamily(family);
    }
    if !format.is_null() {
        GdipDeleteStringFormat(format);
    }
    let _ = LineJoinRound;
    GdipDeleteGraphics(g);
}

unsafe extern "system" fn notify_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        notify_wnd_proc_inner(hwnd, message, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => LRESULT(0),
    }
}

unsafe fn notify_wnd_proc_inner(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            let mut rect = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
            draw_card(hdc, rect.right - rect.left, rect.bottom - rect.top);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), 1);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if NOTIFY_HWND.load(Ordering::SeqCst) == hwnd.0 as isize {
                NOTIFY_HWND.store(0, Ordering::SeqCst);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

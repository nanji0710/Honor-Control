//! Minimal GDI+ drawing and text-measurement layer for the native panel.
//!
//! Keeping all GDI+ FFI here lets the layout pages stay plain Rust: they append
//! [`Cmd`] values and never touch raw pointers. GDI+ is loaded from Windows
//! itself (no bundled DLLs), so the whole panel stays in-process and light.

use std::collections::HashMap;

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipAddPathArc, GdipClosePathFigure, GdipCreateFont, GdipCreateFontFamilyFromName,
    GdipCreateFromHDC, GdipCreateLineBrushFromRect, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDrawEllipse, GdipDrawLine, GdipDrawPath, GdipDrawString,
    GdipFillEllipse, GdipFillPath, GdipFillRectangle, GdipGraphicsClear, GdipMeasureString,
    GdipResetClip, GdipScaleWorldTransform, GdipSetClipRect, GdipSetStringFormatAlign, GdipSetStringFormatFlags,
    GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming, GdipSetTextRenderingHint,
    GdipSetSmoothingMode, GdipSetPixelOffsetMode, GdiplusStartup, GdiplusStartupInput,
    GdiplusStartupOutput, FillModeWinding, FontStyleBold, FontStyleRegular, GpBrush, GpFont,
    GpFontFamily, GpGraphics, GpLineGradient, GpPath, GpPen, GpSolidFill, GpStringFormat,
    LinearGradientModeVertical, LineCapRound, LineJoinRound, MatrixOrderPrepend, PixelOffsetModeHighQuality, RectF,
    SmoothingModeAntiAlias, StringAlignmentCenter, StringAlignmentFar, StringAlignmentNear,
    StringFormatFlagsNoWrap, StringTrimmingEllipsisCharacter, TextRenderingHintAntiAliasGridFit,
    UnitPixel,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipSetPenLineCap197819, GdipSetPenLineJoin,
};

pub type Argb = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Argb {
    0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Argb {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub fn mix(a: Argb, b: Argb, t: f32) -> Argb {
    let t = if t < 0.0 { 0.0 } else if t > 1.0 { 1.0 } else { t };
    let lerp = |x: u8, y: u8| -> u32 {
        let value = x as f32 + (y as f32 - x as f32) * t;
        (if value < 0.0 { 0.0 } else if value > 255.0 { 255.0 } else { value }) as u32
    };
    ((lerp((a >> 24) as u8, (b >> 24) as u8) as u32) << 24)
        | ((lerp((a >> 16) as u8, (b >> 16) as u8) as u32) << 16)
        | ((lerp((a >> 8) as u8, (b >> 8) as u8) as u32) << 8)
        | (lerp(a as u8, b as u8) as u32)
}

fn gp_ok(status: windows::Win32::Graphics::GdiPlus::Status) -> bool {
    status.0 == 0
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextVAlign {
    Top,
    Middle,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Rect {
        rect: Rect,
        radius: f32,
        fill: Option<Argb>,
        stroke: Option<(Argb, f32)>,
        gradient: Option<(Argb, Argb)>,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        fill: Option<Argb>,
        stroke: Option<(Argb, f32)>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Argb,
        width: f32,
    },
    Text {
        rect: Rect,
        text: String,
        size: f32,
        bold: bool,
        color: Argb,
        align: TextAlign,
        valign: TextVAlign,
        wrap: bool,
        icon: bool,
    },
}

impl Cmd {
}

pub fn init_gdiplus() {
    static TOKEN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| {
        let mut token = 0usize;
        unsafe {
            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                ..Default::default()
            };
            let mut output = GdiplusStartupOutput::default();
            let _ = GdiplusStartup(&mut token, &input, &mut output);
        }
        token
    });
}

struct Formats {
    left_wrap: *mut GpStringFormat,
    left_nowrap: *mut GpStringFormat,
    center_nowrap: *mut GpStringFormat,
    right_nowrap: *mut GpStringFormat,
}

// Raw GDI+ handles are only touched on the UI thread.
unsafe impl Send for Formats {}
unsafe impl Send for Gfx {}

pub struct Gfx {
    _token: usize,
    measure_dc: HDC,
    measure_g: *mut GpGraphics,
    family_regular: *mut GpFontFamily,
    family_bold: *mut GpFontFamily,
    family_icon: *mut GpFontFamily,
    fonts: HashMap<u32, *mut GpFont>,
    brushes: HashMap<Argb, *mut GpSolidFill>,
    pens: HashMap<(Argb, u32), *mut GpPen>,
    formats: Formats,
    pub dpi_scale: f32,
}

fn create_format(align: windows::Win32::Graphics::GdiPlus::StringAlignment, line_align: windows::Win32::Graphics::GdiPlus::StringAlignment, nowrap: bool) -> *mut GpStringFormat {
    let mut format: *mut GpStringFormat = std::ptr::null_mut();
    unsafe {
        GdipCreateStringFormat(0, 0, &mut format);
        if !format.is_null() {
            GdipSetStringFormatAlign(format, align);
            GdipSetStringFormatLineAlign(format, line_align);
            if nowrap {
                GdipSetStringFormatFlags(format, StringFormatFlagsNoWrap.0);
                GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
            }
        }
    }
    format
}

impl Gfx {
    pub fn new(scale: f32) -> Self {
        init_gdiplus();
        let token = 0usize;
        let measure_dc = unsafe { CreateCompatibleDC(None) };
        let mut measure_g: *mut GpGraphics = std::ptr::null_mut();
        unsafe {
            let _ = GdipCreateFromHDC(measure_dc, &mut measure_g);
            if !measure_g.is_null() {
                let _ = GdipSetTextRenderingHint(measure_g, TextRenderingHintAntiAliasGridFit);
            }
        }
        let mut family_regular = std::ptr::null_mut();
        let mut family_bold = std::ptr::null_mut();
        let mut family_icon = std::ptr::null_mut();
        unsafe {
            let name = wide_nul("Segoe UI Variable Text");
            if !gp_ok(GdipCreateFontFamilyFromName(
                PCWSTR(name.as_ptr()),
                std::ptr::null_mut(),
                &mut family_regular,
            )) {
                let fallback = wide_nul("Segoe UI");
                let _ = GdipCreateFontFamilyFromName(
                    PCWSTR(fallback.as_ptr()),
                    std::ptr::null_mut(),
                    &mut family_regular,
                );
            }
            let bold_name = wide_nul("Segoe UI Variable Display");
            if !gp_ok(GdipCreateFontFamilyFromName(
                PCWSTR(bold_name.as_ptr()),
                std::ptr::null_mut(),
                &mut family_bold,
            )) {
                let fallback = wide_nul("Segoe UI Semibold");
                if !gp_ok(GdipCreateFontFamilyFromName(
                    PCWSTR(fallback.as_ptr()),
                    std::ptr::null_mut(),
                    &mut family_bold,
                )) {
                    let fallback = wide_nul("Segoe UI");
                    let _ = GdipCreateFontFamilyFromName(
                        PCWSTR(fallback.as_ptr()),
                        std::ptr::null_mut(),
                        &mut family_bold,
                    );
                }
            }
            for name in ["Segoe Fluent Icons", "Segoe MDL2 Assets"] {
                let icon_name = wide_nul(name);
                if gp_ok(GdipCreateFontFamilyFromName(
                    PCWSTR(icon_name.as_ptr()),
                    std::ptr::null_mut(),
                    &mut family_icon,
                )) {
                    break;
                }
            }
        }
        let formats = Formats {
            left_wrap: create_format(StringAlignmentNear, StringAlignmentNear, false),
            left_nowrap: create_format(StringAlignmentNear, StringAlignmentNear, true),
            center_nowrap: create_format(StringAlignmentCenter, StringAlignmentCenter, true),
            right_nowrap: create_format(StringAlignmentFar, StringAlignmentNear, true),
        };
        Self {
            _token: token,
            measure_dc,
            measure_g,
            family_regular,
            family_bold,
            family_icon,
            fonts: HashMap::new(),
            brushes: HashMap::new(),
            pens: HashMap::new(),
            formats,
            dpi_scale: scale.clamp(0.8, 3.0),
        }
    }

    fn font(&mut self, size: f32, bold: bool, icon: bool) -> *mut GpFont {
        let px = (size * 10.0).round() as u32;
        let key = if icon { 0x8000_0000 } else if bold { 0x4000_0000 } else { 0 } | px;
        if let Some(existing) = self.fonts.get(&key) {
            return *existing;
        }
        let family = if icon {
            self.family_icon
        } else if bold {
            self.family_bold
        } else {
            self.family_regular
        };
        if family.is_null() {
            return std::ptr::null_mut();
        }
        let mut font: *mut GpFont = std::ptr::null_mut();
        let style = if bold { FontStyleBold } else { FontStyleRegular };
        unsafe {
            if !gp_ok(GdipCreateFont(family, px as f32 / 10.0, style.0, UnitPixel, &mut font)) {
                return std::ptr::null_mut();
            }
        }
        self.fonts.insert(key, font);
        font
    }

    fn brush(&mut self, color: Argb) -> *mut GpSolidFill {
        if let Some(existing) = self.brushes.get(&color) {
            return *existing;
        }
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        unsafe {
            if !gp_ok(GdipCreateSolidFill(color, &mut brush)) {
                return std::ptr::null_mut();
            }
        }
        self.brushes.insert(color, brush);
        brush
    }

    fn pen(&mut self, color: Argb, width: f32) -> *mut GpPen {
        let key = (color, (width.max(0.5) * 10.0).round() as u32);
        if let Some(existing) = self.pens.get(&key) {
            return *existing;
        }
        let mut pen: *mut GpPen = std::ptr::null_mut();
        unsafe {
            if !gp_ok(GdipCreatePen1(color, width.max(0.5), UnitPixel, &mut pen)) {
                return std::ptr::null_mut();
            }
            let _ = GdipSetPenLineCap197819(pen, LineCapRound, LineCapRound, windows::Win32::Graphics::GdiPlus::DashCapRound);
            let _ = GdipSetPenLineJoin(pen, LineJoinRound);
        }
        self.pens.insert(key, pen);
        pen
    }

    /// Measures wrapped text; returns `(width, height)` in logical pixels.
    pub fn measure_text(&mut self, text: &str, size: f32, bold: bool, max_width: f32) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, size * 1.35);
        }
        let font = self.font(size, bold, false);
        if self.measure_g.is_null() || font.is_null() {
            return (text.chars().count() as f32 * size * 0.55, size * 1.35);
        }
        let units = wide(text);
        let rect = RectF {
            X: 0.0,
            Y: 0.0,
            Width: (max_width.max(1.0)) / self.dpi_scale * self.dpi_scale,
            Height: 100000.0,
        };
        let mut bounds = RectF::default();
        let mut fitted = 0i32;
        let mut lines = 0i32;
        unsafe {
            let _ = GdipMeasureString(
                self.measure_g,
                PCWSTR(units.as_ptr()),
                units.len() as i32,
                font,
                &rect,
                self.formats.left_wrap,
                &mut bounds,
                &mut fitted,
                &mut lines,
            );
        }
        let width = if bounds.Width.is_finite() && bounds.Width > 0.0 {
            bounds.Width
        } else {
            0.0
        };
        let height = if bounds.Height.is_finite() && bounds.Height > 0.0 {
            bounds.Height
        } else {
            size * 1.35
        };
        (width.ceil(), height.ceil() + 1.0)
    }

    pub fn text_width(&mut self, text: &str, size: f32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let font = self.font(size, bold, false);
        if self.measure_g.is_null() || font.is_null() {
            return text.chars().count() as f32 * size * 0.55;
        }
        let units = wide(text);
        let rect = RectF {
            X: 0.0,
            Y: 0.0,
            Width: 10000.0,
            Height: 10000.0,
        };
        let mut bounds = RectF::default();
        let mut fitted = 0i32;
        let mut lines = 0i32;
        unsafe {
            let _ = GdipMeasureString(
                self.measure_g,
                PCWSTR(units.as_ptr()),
                units.len() as i32,
                font,
                &rect,
                self.formats.left_nowrap,
                &mut bounds,
                &mut fitted,
                &mut lines,
            );
        }
        if bounds.Width.is_finite() && bounds.Width > 0.0 {
            bounds.Width.ceil()
        } else {
            0.0
        }
    }


    pub fn icon_bounds(&mut self, text: &str, size: f32) -> (f32, f32, f32, f32) {
        let font = self.font(size, false, true);
        if self.measure_g.is_null() || font.is_null() {
            return (0.0, 0.0, size, size);
        }
        let units = wide(text);
        let rect = RectF { X: 0.0, Y: 0.0, Width: size * 3.0, Height: size * 3.0 };
        let mut bounds = RectF::default();
        let mut fitted = 0i32;
        let mut lines = 0i32;
        unsafe {
            let _ = GdipMeasureString(
                self.measure_g,
                PCWSTR(units.as_ptr()),
                units.len() as i32,
                font,
                &rect,
                self.formats.left_nowrap,
                &mut bounds,
                &mut fitted,
                &mut lines,
            );
        }
        if bounds.Width.is_finite() && bounds.Height.is_finite() && bounds.Width > 0.5 && bounds.Height > 0.5 {
            (bounds.X, bounds.Y, bounds.Width, bounds.Height)
        } else {
            (0.0, 0.0, size, size)
        }
    }

    fn rounded_path(rect: Rect, radius: f32) -> *mut GpPath {
        let mut path: *mut GpPath = std::ptr::null_mut();
        unsafe {
            if !gp_ok(GdipCreatePath(FillModeWinding, &mut path)) {
                return std::ptr::null_mut();
            }
            let r = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
            if r <= 0.5 {
                GdipAddPathArc(path, rect.x, rect.y, rect.w, rect.h, 0.0, 0.0);
                // A full rectangle via four arcs is overkill; use lines.
                let _ = GdipDeletePath(path);
                let mut p: *mut GpPath = std::ptr::null_mut();
                if gp_ok(GdipCreatePath(FillModeWinding, &mut p)) {
                    use windows::Win32::Graphics::GdiPlus::{GdipAddPathLine, GdipAddPathLine2, PointF};
                    let pts = [
                        PointF { X: rect.x, Y: rect.y },
                        PointF { X: rect.x + rect.w, Y: rect.y },
                        PointF { X: rect.x + rect.w, Y: rect.y + rect.h },
                        PointF { X: rect.x, Y: rect.y + rect.h },
                    ];
                    let _ = GdipAddPathLine2(p, pts.as_ptr(), pts.len() as i32);
                    GdipClosePathFigure(p);
                    let _ = GdipAddPathLine;
                    return p;
                }
                return std::ptr::null_mut();
            }
            let d = r * 2.0;
            GdipAddPathArc(path, rect.x, rect.y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, rect.x + rect.w - d, rect.y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, rect.x + rect.w - d, rect.y + rect.h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, rect.x, rect.y + rect.h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
        }
        path
    }

    fn paint_cmd(&mut self, g: *mut GpGraphics, cmd: &Cmd) {
        if g.is_null() {
            return;
        }
        match cmd {
            Cmd::Rect {
                rect,
                radius,
                fill,
                stroke,
                gradient,
            } => {
                if let Some((c1, c2)) = gradient {
                    unsafe {
                        let rf = RectF {
                            X: rect.x,
                            Y: rect.y,
                            Width: rect.w,
                            Height: rect.h,
                        };
                        let mut brush: *mut GpLineGradient = std::ptr::null_mut();
                        if gp_ok(GdipCreateLineBrushFromRect(
                            &rf,
                            *c1,
                            *c2,
                            LinearGradientModeVertical,
                            windows::Win32::Graphics::GdiPlus::WrapModeTile,
                            &mut brush,
                        )) {
                            let path = Self::rounded_path(*rect, *radius);
                            if !path.is_null() {
                                let _ = GdipFillPath(g, brush as *mut GpBrush, path);
                                let _ = GdipDeletePath(path);
                            } else {
                                let _ = GdipFillRectangle(
                                    g,
                                    brush as *mut GpBrush,
                                    rect.x,
                                    rect.y,
                                    rect.w,
                                    rect.h,
                                );
                            }
                            let _ = GdipDeleteBrush(brush as *mut GpBrush);
                        }
                    }
                } else if let Some(color) = fill {
                    let brush = self.brush(*color);
                    if !brush.is_null() {
                        unsafe {
                            let path = Self::rounded_path(*rect, *radius);
                            if !path.is_null() {
                                let _ = GdipFillPath(g, brush as *mut GpBrush, path);
                                let _ = GdipDeletePath(path);
                            }
                        }
                    }
                }
                if let Some((color, width)) = stroke {
                    let pen = self.pen(*color, *width);
                    if !pen.is_null() {
                        unsafe {
                            let path = Self::rounded_path(*rect, *radius);
                            if !path.is_null() {
                                let _ = GdipDrawPath(g, pen, path);
                                let _ = GdipDeletePath(path);
                            }
                        }
                    }
                }
            }
            Cmd::Circle {
                cx,
                cy,
                r,
                fill,
                stroke,
            } => unsafe {
                let rect = RectF {
                    X: cx - r,
                    Y: cy - r,
                    Width: r * 2.0,
                    Height: r * 2.0,
                };
                if let Some(color) = fill {
                    let brush = self.brush(*color);
                    if !brush.is_null() {
                        let _ = GdipFillEllipse(g, brush as *mut GpBrush, rect.X, rect.Y, rect.Width, rect.Height);
                    }
                }
                if let Some((color, width)) = stroke {
                    let pen = self.pen(*color, *width);
                    if !pen.is_null() {
                        let _ = GdipDrawEllipse(g, pen, rect.X, rect.Y, rect.Width, rect.Height);
                    }
                }
            },
            Cmd::Line {
                x1,
                y1,
                x2,
                y2,
                color,
                width,
            } => {
                let pen = self.pen(*color, *width);
                if !pen.is_null() {
                    unsafe {
                        let _ = GdipDrawLine(g, pen, *x1, *y1, *x2, *y2);
                    }
                }
            }
            Cmd::Text {
                rect,
                text,
                size,
                bold,
                color,
                align,
                valign,
                wrap,
                icon,
            } => {
                let font = self.font(*size, *bold, *icon);
                let brush = self.brush(*color);
                if font.is_null() || brush.is_null() {
                    return;
                }
                let units = wide(text);
                if units.is_empty() {
                    return;
                }
                if *icon {
                    let (bx, by, bw, bh) = self.icon_bounds(text, *size);
                    let draw_rect = RectF {
                        X: rect.x + (rect.w - bw) / 2.0 - bx,
                        Y: rect.y + (rect.h - bh) / 2.0 - by,
                        Width: bw + 4.0,
                        Height: bh + 4.0,
                    };
                    unsafe {
                        let _ = GdipDrawString(
                            g,
                            PCWSTR(units.as_ptr()),
                            units.len() as i32,
                            font,
                            &draw_rect,
                            self.formats.left_nowrap,
                            brush as *mut GpBrush,
                        );
                    }
                    return;
                }
                let format = if *wrap {
                    self.formats.left_wrap
                } else {
                    match align {
                        TextAlign::Left => self.formats.left_nowrap,
                        TextAlign::Center => self.formats.center_nowrap,
                        TextAlign::Right => self.formats.right_nowrap,
                    }
                };
                let mut draw_rect = RectF {
                    X: rect.x,
                    Y: rect.y,
                    Width: rect.w.max(1.0),
                    Height: rect.h.max(1.0),
                };
                if *valign == TextVAlign::Middle && !*icon {
                    let (_, measured_h) = self.measure_text(text, *size, *bold, rect.w.max(1.0));
                    let h = if *wrap { measured_h } else { (*size * 1.35).ceil() };
                    if h < rect.h {
                        draw_rect.Y += ((rect.h - h) / 2.0).floor();
                    }
                    draw_rect.Height = h.max(1.0);
                }
                unsafe {
                    let _ = GdipDrawString(
                        g,
                        PCWSTR(units.as_ptr()),
                        units.len() as i32,
                        font,
                        &draw_rect,
                        format,
                        brush as *mut GpBrush,
                    );
                }
            }
        }
    }

    /// Paints a command list into a memory DC-backed back buffer, then blits.
    pub fn present(
        &mut self,
        window_dc: HDC,
        back: &mut BackBuffer,
        width: i32,
        height: i32,
        scale: f32,
        background: Argb,
        content_clip: Option<Rect>,
        chrome: &[Cmd],
        content: &[Cmd],
        overlay: &[Cmd],
    ) {
        if width <= 0 || height <= 0 {
            return;
        }
        if back.width != width || back.height != height || back.bitmap.is_invalid() {
            back.resize(width, height);
        }
        if back.mem_dc.is_invalid() || back.bitmap.is_invalid() {
            return;
        }
        unsafe {
            let _ = SelectObject(back.mem_dc, HGDIOBJ(back.bitmap.0));
        }
        let mut g: *mut GpGraphics = std::ptr::null_mut();
        unsafe {
            if !gp_ok(GdipCreateFromHDC(back.mem_dc, &mut g)) {
                return;
            }
            let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            let _ = GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
            let _ = GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
            let _ = GdipGraphicsClear(g, background);
            if (scale - 1.0).abs() > 0.001 {
                let _ = GdipScaleWorldTransform(g, scale, scale, MatrixOrderPrepend);
            }
        }
        for cmd in chrome {
            self.paint_cmd(g, cmd);
        }
        if let Some(clip) = content_clip {
            unsafe {
                let _ = GdipSetClipRect(g, clip.x, clip.y, clip.w, clip.h, windows::Win32::Graphics::GdiPlus::CombineModeReplace);
            }
        }
        for cmd in content {
            self.paint_cmd(g, cmd);
        }
        if content_clip.is_some() {
            unsafe {
                let _ = GdipResetClip(g);
            }
        }
        for cmd in overlay {
            self.paint_cmd(g, cmd);
        }
        unsafe {
            let _ = GdipDeleteGraphics(g);
            let _ = BitBlt(window_dc, 0, 0, width, height, Some(back.mem_dc), 0, 0, SRCCOPY);
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            for (_, font) in self.fonts.drain() {
                if !font.is_null() {
                    let _ = GdipDeleteFont(font);
                }
            }
            for (_, brush) in self.brushes.drain() {
                if !brush.is_null() {
                    let _ = GdipDeleteBrush(brush as *mut GpBrush);
                }
            }
            for (_, pen) in self.pens.drain() {
                if !pen.is_null() {
                    let _ = GdipDeletePen(pen);
                }
            }
            for format in [
                self.formats.left_wrap,
                self.formats.left_nowrap,
                self.formats.center_nowrap,
                self.formats.right_nowrap,
            ] {
                if !format.is_null() {
                    let _ = GdipDeleteStringFormat(format);
                }
            }
            if !self.measure_g.is_null() {
                let _ = GdipDeleteGraphics(self.measure_g);
            }
            if !self.measure_dc.is_invalid() {
                let _ = DeleteDC(self.measure_dc);
            }
            for family in [self.family_regular, self.family_bold, self.family_icon] {
                if !family.is_null() {
                    let _ = GdipDeleteFontFamily(family);
                }
            }
        }
    }
}

unsafe impl Send for BackBuffer {}

pub struct BackBuffer {
    pub mem_dc: HDC,
    pub bitmap: HBITMAP,
    pub old_bitmap: HGDIOBJ,
    pub width: i32,
    pub height: i32,
}

impl BackBuffer {
    pub fn new() -> Self {
        Self {
            mem_dc: HDC::default(),
            bitmap: HBITMAP::default(),
            old_bitmap: HGDIOBJ::default(),
            width: 0,
            height: 0,
        }
    }

    fn release_bitmap(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() && !self.old_bitmap.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_bitmap);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
        }
        self.bitmap = HBITMAP::default();
        self.old_bitmap = HGDIOBJ::default();
        self.width = 0;
        self.height = 0;
    }

    fn resize(&mut self, width: i32, height: i32) {
        if self.mem_dc.is_invalid() {
            self.mem_dc = unsafe { CreateCompatibleDC(None) };
        }
        self.release_bitmap();
        if self.mem_dc.is_invalid() {
            return;
        }
        let screen = unsafe { GetDC(None) };
        let bitmap = unsafe { CreateCompatibleBitmap(screen, width, height) };
        unsafe { let _ = ReleaseDC(None, screen); };
        if bitmap.is_invalid() {
            return;
        }
        let old = unsafe { SelectObject(self.mem_dc, HGDIOBJ(bitmap.0)) };
        self.bitmap = bitmap;
        self.old_bitmap = old;
        self.width = width;
        self.height = height;
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        self.release_bitmap();
        if !self.mem_dc.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

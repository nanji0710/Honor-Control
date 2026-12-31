//! Immediate-layout widget toolkit for the native panel.
//!
//! Pages build a list of draw commands and hit regions with absolute window
//! coordinates. `card` creates a nested builder so the background can be
//! back-patched once the real content height is known.

use std::collections::HashMap;

use serde_json::Value;

use crate::native::gfx::{Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::{tr, trf, Lang};
use crate::native::theme::Theme;

pub const CARD_GAP: f32 = 14.0;
pub const CARD_PAD: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliderId {
    CpuPl1,
    CpuPl2,
    CpuTau,
    CpuTcc,
    OcCore,
    OcMem,
    EyeTemp,
    ExtBrightness(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct SliderSpec {
    pub id: SliderId,
    pub min: f32,
    pub max: f32,
    pub step: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeField {
    BacklightStart,
    BacklightEnd,
    EyeStart,
    EyeEnd,
}

#[derive(Debug, Clone)]
pub struct ConfirmSpec {
    pub title: String,
    pub body: String,
    pub ok: String,
    pub danger: bool,
}

#[derive(Debug, Clone)]
pub enum Action {
    Cmd {
        cmd: &'static str,
        value: Value,
        status: &'static str,
        confirm: Option<ConfirmSpec>,
    },
    Nav(&'static str),
    Window(WindowAction),
    Slider(SliderSpec),
    OverviewTile(String),
    TilesToggleEdit,
    TilesReset,
    TilesAdd(String),
    TilesRemove(String),
    TilesMove { id: String, delta: i32 },
    TimeSelect(TimeField),
    HotkeySelect(&'static str),
    ResetCpu,
    ToggleOc,
    DismissModal,
    AcceptModal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    Minimize,
    Maximize,
    Close,
    ToggleTopmost,
    ResetPosition,
    OpenLog,
    OpenDrivers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Busy,
    Applied,
    Failed,
    Declined,
    Unconfirmed,
}

#[derive(Debug, Clone)]
pub struct StatusEntry {
    pub kind: StatusKind,
    pub text: String,
}

pub type StatusMap = HashMap<String, StatusEntry>;

#[derive(Debug, Clone)]
pub struct Hit {
    pub rect: Rect,
    pub action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Danger,
}

pub struct SegOption {
    pub label: String,
    pub selected: bool,
    pub action: Option<Action>,
}

pub struct ChoiceTile {
    pub title: String,
    pub desc: String,
    pub icon: &'static str,
    pub color: &'static str,
    pub selected: bool,
    pub action: Action,
    pub swatch: Option<u32>,
}

pub fn icon_glyph(name: &str) -> &'static str {
    match name {
        "bolt" | "zap" | "performance" | "rocket" | "flame" | "fire" => "\u{E945}",
        "battery" | "battery-charging" | "battery-medium" => "\u{E83F}",
        "keyboard" => "\u{E765}",
        "monitor" | "display" | "window" | "laptop" => "\u{E7F4}",
        "volume" | "volume-2" | "speaker" => "\u{E767}",
        "shield" | "shield-check" => "\u{E83D}",
        "settings" => "\u{E713}",
        "hard-drive" | "download" => "\u{E896}",
        "layout-grid" | "grid" | "overview" => "\u{E80A}",
        "home" => "\u{E80F}",
        "panel-left" => "\u{E700}",
        "minus" => "\u{E738}",
        "x" | "close" => "\u{E711}",
        "chevron-down" => "\u{E70D}",
        "chevron-right" | "right" => "\u{E76C}",
        "chevron-left" | "left" => "\u{E76B}",
        "info" => "\u{E946}",
        "warning" => "\u{E7BA}",
        "check" => "\u{E73E}",
        "refresh" | "sync" | "rotate" | "restart" => "\u{E72C}",
        "lock" => "\u{E72E}",
        "touch" => "\u{E7C9}",
        "cpu" | "gpu" | "microchip" => "\u{E950}",
        "fan" | "gauge" | "pulse" | "speed" | "sparkle" | "sparkles" | "waves" => "\u{E9D9}",
        "thermometer" => "\u{E7A3}",
        "plug" | "plug-zap" => "\u{E83C}",
        "bell" => "\u{E7E7}",
        "eye" => "\u{E7B3}",
        "palette" => "\u{E790}",
        "sun" | "bright" => "\u{E706}",
        "moon" => "\u{E708}",
        "globe" | "lang" => "\u{E774}",
        "link" => "\u{E71B}",
        "trash" => "\u{E74D}",
        "folder" => "\u{E8B7}",
        "copy" => "\u{E8C8}",
        "mic" | "microphone" => "\u{E720}",
        "phone" => "\u{E717}",
        "music" => "\u{E8D6}",
        "film" => "\u{E714}",
        "gamepad" => "\u{E7FC}",
        "users" => "\u{E716}",
        "awake" => "\u{E916}",
        "upload" => "\u{E898}",
        "pin" => "\u{E718}",
        "sliders-horizontal" => "\u{E9E9}",
        "book" => "\u{E736}",
        "comfort" => "\u{E706}",
        _ => "\u{E946}",
    }
}

pub struct Builder<'a> {
    pub gfx: &'a mut Gfx,
    pub theme: &'a Theme,
    pub lang: Lang,
    pub page: &'static str,
    pub statuses: &'a StatusMap,
    pub left: f32,
    pub width: f32,
    pub y: f32,
    pub cmds: Vec<Cmd>,
    pub hits: Vec<Hit>,
    pub mouse: (f32, f32),
    pub scroll_y: f32,
}

impl<'a> Builder<'a> {
    pub fn new(
        gfx: &'a mut Gfx,
        theme: &'a Theme,
        lang: Lang,
        page: &'static str,
        statuses: &'a StatusMap,
        left: f32,
        width: f32,
        top: f32,
        mouse: (f32, f32),
    ) -> Self {
        Self {
            gfx,
            theme,
            lang,
            page,
            statuses,
            left,
            width,
            y: top,
            cmds: Vec::new(),
            hits: Vec::new(),
            mouse,
            scroll_y: top,
        }
    }

    pub fn finish(self) -> (Vec<Cmd>, Vec<Hit>, f32) {
        (self.cmds, self.hits, self.y)
    }

    fn hovered(&self, rect: Rect) -> bool {
        rect.contains(self.mouse.0, self.mouse.1)
    }

    pub fn add_hit(&mut self, rect: Rect, action: Action) {
        if rect.w > 0.0 && rect.h > 0.0 {
            self.hits.push(Hit { rect, action });
        }
    }

    pub fn rect(&mut self, rect: Rect, radius: f32, fill: Option<u32>, stroke: Option<(u32, f32)>) {
        self.cmds.push(Cmd::Rect {
            rect,
            radius,
            fill,
            stroke,
            gradient: None,
        });
    }

    pub fn gradient_rect(&mut self, rect: Rect, radius: f32, c1: u32, c2: u32) {
        self.cmds.push(Cmd::Rect {
            rect,
            radius,
            fill: None,
            stroke: None,
            gradient: Some((c1, c2)),
        });
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, fill: Option<u32>, stroke: Option<(u32, f32)>) {
        self.cmds.push(Cmd::Circle {
            cx,
            cy,
            r,
            fill,
            stroke,
        });
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, color: u32, width: f32) {
        self.cmds.push(Cmd::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        rect: Rect,
        text: &str,
        size: f32,
        color: u32,
        bold: bool,
        align: TextAlign,
        valign: TextVAlign,
        wrap: bool,
    ) {
        if text.is_empty() {
            return;
        }
        self.cmds.push(Cmd::Text {
            rect,
            text: text.to_string(),
            size,
            bold,
            color,
            align,
            valign,
            wrap,
            icon: false,
        });
    }

    pub fn icon(&mut self, rect: Rect, name: &str, size: f32, color: u32, align: TextAlign) {
        self.cmds.push(Cmd::Text {
            rect,
            text: icon_glyph(name).to_string(),
            size,
            bold: false,
            color,
            align,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: true,
        });
    }

    pub fn measure(&mut self, text: &str, size: f32, bold: bool, width: f32) -> (f32, f32) {
        self.gfx.measure_text(text, size, bold, width)
    }

    pub fn text_width(&mut self, text: &str, size: f32, bold: bool) -> f32 {
        self.gfx.text_width(text, size, bold)
    }

    pub fn t(&self, key: &str) -> String {
        tr(self.lang, key)
    }

    pub fn tf(&self, key: &str, vars: &[(&str, String)]) -> String {
        trf(self.lang, key, vars)
    }

    pub fn card<F>(&mut self, f: F) -> f32
    where
        F: FnOnce(&mut Builder<'_>),
    {
        let outer_left = self.left;
        let outer_width = self.width;
        let top = self.y;
        let bg_index = self.cmds.len();
        self.cmds.push(Cmd::Rect {
            rect: Rect::new(outer_left, top, outer_width, 10.0),
            radius: 8.0,
            fill: Some(self.theme.card),
            stroke: Some((self.theme.stroke, 1.0)),
            gradient: None,
        });
        let gfx_ptr: *mut Gfx = self.gfx as *mut Gfx;
        let mut inner = Builder {
            gfx: unsafe { &mut *gfx_ptr },
            theme: self.theme,
            lang: self.lang,
            page: self.page,
            statuses: self.statuses,
            left: outer_left + CARD_PAD,
            width: (outer_width - CARD_PAD * 2.0).max(10.0),
            y: top + 15.0,
            cmds: Vec::new(),
            hits: Vec::new(),
            mouse: self.mouse,
            scroll_y: self.scroll_y,
        };
        f(&mut inner);
        let bottom = inner.y;
        let height = (bottom - top + 15.0).max(44.0);
        self.cmds.extend(inner.cmds);
        self.hits.extend(inner.hits);
        self.cmds[bg_index] = Cmd::Rect {
            rect: Rect::new(outer_left, top, outer_width, height),
            radius: 8.0,
            fill: Some(self.theme.card),
            stroke: Some((self.theme.stroke, 1.0)),
            gradient: None,
        };
        self.y = top + height + CARD_GAP;
        height
    }

    pub fn card_head(&mut self, icon: &str, color: &str, title: &str, meta: Option<&str>) -> f32 {
        let y = self.y;
        let (fg, bg) = self.theme.tint(color);
        self.rect(Rect::new(self.left, y, 26.0, 26.0), 6.0, Some(bg), None);
        self.icon(Rect::new(self.left, y, 26.0, 26.0), icon, 14.0, fg, TextAlign::Center);
        let text_x = self.left + 35.0;
        let meta_width = if let Some(meta) = meta {
            self.text_width(meta, 10.5, false)
        } else {
            0.0
        };
        let title_width = (self.width - 35.0 - if meta_width > 0.0 { meta_width + 12.0 } else { 0.0 }).max(20.0);
        self.text(
            Rect::new(text_x, y, title_width, 26.0),
            title,
            13.5,
            self.theme.text,
            true,
            TextAlign::Left,
            TextVAlign::Middle,
            false,
        );
        if let Some(meta) = meta {
            self.text(
                Rect::new(self.left + self.width - meta_width - 2.0, y, meta_width + 2.0, 26.0),
                meta,
                10.5,
                self.theme.muted,
                false,
                TextAlign::Right,
                TextVAlign::Middle,
                false,
            );
        }
        self.y = y + 26.0 + 12.0;
        38.0
    }

    pub fn card_head_with_badge(&mut self, icon: &str, color: &str, title: &str, badge: Option<(&str, &str)>) -> f32 {
        let y = self.y;
        let (fg, bg) = self.theme.tint(color);
        self.rect(Rect::new(self.left, y, 26.0, 26.0), 6.0, Some(bg), None);
        self.icon(Rect::new(self.left, y, 26.0, 26.0), icon, 14.0, fg, TextAlign::Center);
        let badge_w = if let Some((text, _)) = badge {
            (self.text_width(text, 10.0, false) + 16.0).max(34.0)
        } else {
            0.0
        };
        let title_width = (self.width - 35.0 - if badge_w > 0.0 { badge_w + 10.0 } else { 0.0 }).max(20.0);
        self.text(
            Rect::new(self.left + 35.0, y, title_width, 26.0),
            title,
            13.5,
            self.theme.text,
            true,
            TextAlign::Left,
            TextVAlign::Middle,
            false,
        );
        if let Some((text, tone)) = badge {
            let bx = self.left + self.width - badge_w;
            let (b_fg, b_bg) = self.theme.tint(tone);
            let bg_color = if tone.is_empty() { self.theme.recessed } else { b_bg };
            let fg_color = if tone.is_empty() { self.theme.sub } else { b_fg };
            self.rect(Rect::new(bx, y + 3.0, badge_w, 20.0), 10.0, Some(bg_color), None);
            self.text(
                Rect::new(bx, y + 3.0, badge_w, 20.0),
                text,
                10.0,
                fg_color,
                false,
                TextAlign::Center,
                TextVAlign::Middle,
                false,
            );
        }
        self.y = y + 26.0 + 12.0;
        38.0
    }

    pub fn sub_label(&mut self, text: &str) {
        let h = self.measure(text, 11.0, true, self.width).1.max(16.0);
        let y = self.y;
        self.text(
            Rect::new(self.left, y, self.width, h),
            text,
            11.0,
            self.theme.muted,
            true,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        self.y = y + h + 6.0;
    }

    pub fn note(&mut self, text: &str) {
        let width = self.width.max(10.0);
        let (_, h) = self.measure(text, 10.5, false, width);
        let y = self.y + 2.0;
        self.text(
            Rect::new(self.left, y, width, h + 2.0),
            text,
            10.5,
            self.theme.muted,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        self.y = y + h + 8.0;
    }

    pub fn hint_box(&mut self, text: &str, warn: bool) {
        let width = self.width;
        let pad = 10.0;
        let (_, text_h) = self.measure(text, 10.5, false, width - pad * 2.0 - 20.0);
        let height = text_h + 16.0;
        let y = self.y;
        let (fg, bg) = if warn {
            (self.theme.amber, self.theme.amber_dim)
        } else {
            (self.theme.accent, self.theme.accent_soft)
        };
        self.rect(Rect::new(self.left, y, width, height), 6.0, Some(bg), None);
        self.icon(Rect::new(self.left + pad - 2.0, y, 16.0, height), if warn { "warning" } else { "info" }, 12.0, fg, TextAlign::Center);
        self.text(
            Rect::new(self.left + pad + 18.0, y + 7.0, (width - pad * 2.0 - 20.0).max(10.0), text_h + 2.0),
            text,
            10.5,
            if warn { self.theme.amber } else { self.theme.sub },
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        self.y = y + height + 9.0;
    }

    pub fn divider(&mut self) {
        let y = self.y;
        self.line(self.left, y, self.left + self.width, y, self.theme.stroke, 1.0);
        self.y = y + 1.0;
    }

    pub fn empty(&mut self, text: &str) {
        let h = 44.0;
        let y = self.y;
        self.rect(Rect::new(self.left, y, self.width, h), 6.0, Some(self.theme.recessed), None);
        self.text(
            Rect::new(self.left, y, self.width, h),
            text,
            11.5,
            self.theme.muted,
            false,
            TextAlign::Center,
            TextVAlign::Middle,
            false,
        );
        self.y = y + h + 8.0;
    }

    pub fn status_line(&mut self, key: &str) {
        let map_key = format!("{}|{}", self.page, key);
        let Some(entry) = self.statuses.get(&map_key) else {
            return;
        };
        let color = match entry.kind {
            StatusKind::Busy | StatusKind::Unconfirmed => self.theme.amber,
            StatusKind::Applied => self.theme.green,
            StatusKind::Failed => self.theme.red,
            StatusKind::Declined => self.theme.muted,
        };
        let text = &entry.text;
        let (_, h) = self.measure(text, 10.5, false, self.width);
        let y = self.y;
        self.text(
            Rect::new(self.left, y, self.width, h + 2.0),
            text,
            10.5,
            color,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        self.y = y + h + 8.0;
    }

    pub fn switch(&mut self, x: f32, y: f32, checked: bool, action: Option<Action>) {
        let rect = Rect::new(x, y, 40.0, 20.0);
        let hovered = self.hovered(rect);
        let bg = if checked {
            self.theme.accent
        } else if hovered {
            self.theme.card_hover
        } else {
            self.theme.switch_off_bg
        };
        let border = if checked {
            self.theme.accent
        } else {
            self.theme.switch_off_stroke
        };
        self.rect(rect, 10.0, Some(bg), Some((border, 1.0)));
        let knob_x = if checked { x + 24.0 } else { x + 10.0 };
        let knob_color = if checked { self.theme.accent_fg } else { self.theme.switch_knob };
        self.circle(knob_x, y + 10.0, 6.0, Some(knob_color), None);
        if let Some(action) = action {
            self.add_hit(Rect::new(x - 8.0, y - 8.0, 56.0, 36.0), action);
        }
    }

    pub fn button(&mut self, x: f32, y: f32, label: &str, icon: Option<&str>, style: ButtonStyle, action: Option<Action>, disabled: bool) -> (f32, f32) {
        let text_w = self.text_width(label, 11.5, style == ButtonStyle::Primary);
        let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
        let width = (text_w + icon_w + 24.0).max(64.0);
        let height = 30.0;
        let rect = Rect::new(x, y, width, height);
        let hovered = self.hovered(rect) && !disabled;
        let (bg, fg, border) = match style {
            ButtonStyle::Primary => (
                if hovered { crate::native::gfx::mix(self.theme.accent, crate::native::gfx::rgb(255, 255, 255), 0.12) } else { self.theme.accent },
                self.theme.accent_fg,
                None,
            ),
            ButtonStyle::Secondary => (
                if hovered { self.theme.card_hover } else { self.theme.card },
                if disabled { self.theme.muted } else { self.theme.text },
                Some((self.theme.stroke_strong, 1.0)),
            ),
            ButtonStyle::Danger => (
                if hovered { self.theme.danger_button_hover } else { self.theme.danger_button },
                crate::native::gfx::rgb(255, 255, 255),
                None,
            ),
        };
        self.rect(rect, 5.0, Some(bg), border);
        let content_w = text_w + icon_w;
        let start = x + (width - content_w) / 2.0;
        if let Some(icon_name) = icon {
            self.icon(Rect::new(start, y, icon_w, height), icon_name, 12.0, fg, TextAlign::Left);
        }
        self.text(
            Rect::new(start + icon_w, y, text_w + 2.0, height),
            label,
            11.5,
            fg,
            style == ButtonStyle::Primary,
            TextAlign::Left,
            TextVAlign::Middle,
            false,
        );
        if let Some(action) = action {
            if !disabled {
                self.add_hit(Rect::new(x, y, width, height), action);
            }
        }
        (width, height)
    }

    pub fn segmented(&mut self, options: &[SegOption], full: bool) {
        if options.is_empty() {
            return;
        }
        let height = 32.0;
        let y = self.y;
        if full {
            let count = options.len() as f32;
            let width = self.width;
            self.rect(Rect::new(self.left, y, width, height), 5.0, Some(self.theme.segmented_bg), Some((self.theme.stroke, 1.0)));
            let inner_w = (width - 4.0) / count;
            for (index, option) in options.iter().enumerate() {
                let bx = self.left + 2.0 + index as f32 * inner_w;
                let rect = Rect::new(bx, y + 2.0, inner_w - 1.0, height - 4.0);
                self.seg_item(rect, option);
            }
        } else {
            let mut text_widths = Vec::with_capacity(options.len());
            for option in options {
                text_widths.push(self.text_width(&option.label, 11.5, false) + 22.0);
            }
            let total: f32 = text_widths.iter().sum::<f32>() + 4.0;
            let width = total.min(self.width);
            self.rect(Rect::new(self.left, y, width, height), 5.0, Some(self.theme.segmented_bg), Some((self.theme.stroke, 1.0)));
            let mut x = self.left + 2.0;
            for (index, option) in options.iter().enumerate() {
                let w = if total > self.width {
                    (width - 4.0) / options.len() as f32
                } else {
                    text_widths[index]
                };
                let rect = Rect::new(x, y + 2.0, (w - 1.0).max(10.0), height - 4.0);
                self.seg_item(rect, option);
                x += w;
            }
        }
        self.y = y + height + 8.0;
    }

    fn seg_item(&mut self, rect: Rect, option: &SegOption) {
        let hovered = self.hovered(rect) && option.action.is_some();
        if option.selected {
            self.rect(
                rect,
                4.0,
                Some(self.theme.segmented_selected),
                Some((if self.theme.dark { self.theme.stroke_strong } else { self.theme.stroke }, 1.0)),
            );
        } else if hovered {
            self.rect(rect, 4.0, Some(self.theme.hover), None);
        }
        let color = if option.selected {
            self.theme.text
        } else {
            self.theme.sub
        };
        self.text(
            Rect::new(rect.x, rect.y, rect.w, rect.h),
            &option.label,
            11.5,
            color,
            option.selected,
            TextAlign::Center,
            TextVAlign::Middle,
            false,
        );
        if let Some(action) = &option.action {
            self.add_hit(rect, action.clone());
        }
    }

    pub fn segmented_row(&mut self, title: &str, sub: Option<&str>, options: &[SegOption]) {
        let y = self.y;
        let seg_total: f32 = options.iter().map(|o| self.text_width(&o.label, 11.5, false) + 22.0).sum::<f32>() + 4.0;
        let title_w = self.text_width(title, 12.0, true);
        let sub_h = sub.map(|s| self.measure(s, 10.5, false, (self.width - seg_total - 12.0).max(80.0)).1).unwrap_or(0.0);
        let stacked = seg_total + 12.0 + title_w > self.width * 0.62 || self.width < 360.0;
        if stacked {
            let text_w = self.width;
            let title_h = self.measure(title, 12.0, true, text_w).1;
            self.text(Rect::new(self.left, y, text_w, title_h), title, 12.0, self.theme.text, true, TextAlign::Left, TextVAlign::Top, true);
            let mut cy = y + title_h + 2.0;
            if let Some(sub) = sub {
                let (_, h) = self.measure(sub, 10.5, false, text_w);
                self.text(Rect::new(self.left, cy, text_w, h), sub, 10.5, self.theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
                cy += h + 6.0;
            }
            self.y = cy;
            self.segmented(options, false);
        } else {
            let text_w = self.width - seg_total - 12.0;
            let title_h = self.measure(title, 12.0, true, text_w).1;
            self.text(Rect::new(self.left, y + 2.0, text_w, title_h), title, 12.0, self.theme.text, true, TextAlign::Left, TextVAlign::Top, true);
            if let Some(sub) = sub {
                self.text(Rect::new(self.left, y + 2.0 + title_h + 1.0, text_w, sub_h + 1.0), sub, 10.5, self.theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
            }
            let saved_left = self.left;
            self.left = saved_left + self.width - seg_total;
            let saved_width = self.width;
            self.width = seg_total;
            self.y = y;
            self.segmented(options, false);
            self.left = saved_left;
            self.width = saved_width;
            self.y = (y + 32.0).max(y + 2.0 + title_h + if sub.is_some() { sub_h + 2.0 } else { 0.0 }) + 12.0;
        }
    }

    fn icon_tile(&mut self, x: f32, y: f32, size: f32, icon: &str, color: &str) {
        let (fg, bg) = self.theme.tint(color);
        self.rect(Rect::new(x, y, size, size), 6.0, Some(bg), None);
        self.icon(Rect::new(x, y, size, size), icon, 13.0, fg, TextAlign::Center);
    }

    pub fn row_switch(
        &mut self,
        icon: Option<(&str, &str)>,
        title: &str,
        sub: Option<&str>,
        checked: bool,
        action: Option<Action>,
    ) {
        let y = self.y;
        let row_width = self.width;
        let icon_w = if icon.is_some() { 28.0 + 10.0 } else { 0.0 };
        let text_w = row_width - icon_w - 52.0;
        let title_h = self.measure(title, 12.0, true, text_w).1;
        let sub_h = sub.map(|s| self.measure(s, 10.5, false, text_w).1).unwrap_or(0.0);
        let content_h = title_h + if sub.is_some() { 1.0 + sub_h } else { 0.0 };
        let row_h = content_h.max(28.0) + 10.0;
        let hover_rect = Rect::new(self.left, y, row_width, row_h);
        if action.is_some() && self.hovered(hover_rect) {
            self.rect(hover_rect, 20.0, Some(self.theme.hover), None);
        }
        let mut tx = self.left;
        if let Some((icon_name, color)) = icon {
            self.icon_tile(self.left + 2.0, y + (row_h - 28.0) / 2.0, 28.0, icon_name, color);
            tx += icon_w;
        }
        let ty = y + (row_h - content_h) / 2.0;
        self.text(Rect::new(tx, ty, text_w, title_h), title, 12.0, self.theme.text, true, TextAlign::Left, TextVAlign::Top, true);
        if let Some(sub) = sub {
            self.text(Rect::new(tx, ty + title_h + 1.0, text_w, sub_h + 1.0), sub, 10.5, self.theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
        }
        self.switch(self.left + row_width - 42.0, y + (row_h - 20.0) / 2.0, checked, action);
        self.y = y + row_h + 4.0;
    }

    pub fn row_button(
        &mut self,
        icon: Option<(&str, &str)>,
        title: &str,
        sub: Option<&str>,
        button_label: &str,
        style: ButtonStyle,
        action: Action,
        disabled: bool,
    ) {
        let y = self.y;
        let icon_w = if icon.is_some() { 38.0 } else { 0.0 };
        let btn_w = (self.text_width(button_label, 11.5, style == ButtonStyle::Primary) + 24.0).max(64.0);
        let text_w = (self.width - icon_w - btn_w - 12.0).max(60.0);
        let title_h = self.measure(title, 12.0, true, text_w).1;
        let sub_h = sub.map(|s| self.measure(s, 10.5, false, text_w).1).unwrap_or(0.0);
        let content_h = title_h + if sub.is_some() { 1.0 + sub_h } else { 0.0 };
        let row_h = content_h.max(30.0) + 10.0;
        let ty = y + (row_h - content_h) / 2.0;
        let mut tx = self.left;
        if let Some((icon_name, color)) = icon {
            self.icon_tile(self.left + 2.0, y + (row_h - 28.0) / 2.0, 28.0, icon_name, color);
            tx += icon_w;
        }
        self.text(Rect::new(tx, ty, text_w, title_h), title, 12.0, self.theme.text, true, TextAlign::Left, TextVAlign::Top, true);
        if let Some(sub) = sub {
            self.text(Rect::new(tx, ty + title_h + 1.0, text_w, sub_h + 1.0), sub, 10.5, self.theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
        }
        self.button(self.left + self.width - btn_w, y + (row_h - 30.0) / 2.0, button_label, None, style, Some(action), disabled);
        self.y = y + row_h + 4.0;
    }

    pub fn choice_tiles(&mut self, cols: usize, items: &[ChoiceTile]) {
        if items.is_empty() {
            return;
        }
        let cols = cols.max(1);
        let gap = 8.0;
        let tile_w = (self.width - gap * (cols as f32 - 1.0)) / cols as f32;
        let mut row_top = self.y;
        let mut index = 0usize;
        while index < items.len() {
            let row_items = &items[index..(index + cols).min(items.len())];
            let mut max_h = 0.0f32;
            for item in row_items {
                let desc_w = (tile_w - 20.0).max(20.0);
                let title_h = self.measure(&item.title, 12.0, true, desc_w).1;
                let desc_h = if item.desc.is_empty() {
                    0.0
                } else {
                    3.0 + self.measure(&item.desc, 10.0, false, desc_w).1
                };
                let h = 12.0 + 20.0 + 6.0 + title_h + desc_h + 12.0;
                max_h = max_h.max(h);
            }
            for (col, item) in row_items.iter().enumerate() {
                let x = self.left + col as f32 * (tile_w + gap);
                let rect = Rect::new(x, row_top, tile_w, max_h);
                let hovered = self.hovered(rect);
                let fill = if item.selected {
                    self.theme.accent_soft
                } else if hovered {
                    self.theme.card_hover
                } else {
                    self.theme.segmented_bg
                };
                let stroke = if item.selected {
                    (self.theme.accent_line, 1.0)
                } else {
                    (self.theme.stroke, 1.0)
                };
                self.rect(rect, 6.0, Some(fill), Some(stroke));
                let mut ty = row_top + 12.0;
                if let Some(swatch) = item.swatch {
                    self.gradient_rect(Rect::new(x + 10.0, ty, 20.0, 20.0), 5.0, swatch, crate::native::gfx::mix(swatch, self.theme.accent, 0.45));
                    let (fg, bg) = self.theme.tint(item.color);
                    let _ = (fg, bg);
                } else if !item.icon.is_empty() {
                    self.icon_tile(x + 10.0, ty, 20.0, item.icon, item.color);
                }
                if item.selected {
                    let (fg, bg) = self.theme.tint(item.color);
                    let _ = bg;
                    self.circle(x + tile_w - 14.0, row_top + 15.0, 5.0, Some(fg), None);
                }
                ty += 20.0 + 6.0;
                let title_h = self.measure(&item.title, 12.0, true, (tile_w - 20.0).max(20.0)).1;
                self.text(
                    Rect::new(x + 10.0, ty, tile_w - 20.0, title_h),
                    &item.title,
                    12.0,
                    self.theme.text,
                    true,
                    TextAlign::Left,
                    TextVAlign::Top,
                    true,
                );
                ty += title_h + 3.0;
                if !item.desc.is_empty() {
                    let desc_h = self.measure(&item.desc, 10.0, false, (tile_w - 20.0).max(20.0)).1;
                    self.text(
                        Rect::new(x + 10.0, ty, tile_w - 20.0, desc_h + 1.0),
                        &item.desc,
                        10.0,
                        self.theme.sub,
                        false,
                        TextAlign::Left,
                        TextVAlign::Top,
                        true,
                    );
                }
                self.add_hit(rect, item.action.clone());
            }
            row_top += max_h + gap;
            index += cols;
        }
        self.y = row_top + 3.0;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn slider(
        &mut self,
        id: SliderId,
        title: &str,
        desc: Option<&str>,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        unit: &str,
        prefix: &str,
        color: &str,
    ) {
        let (min, max) = if min <= max { (min, max) } else { (max, min) };
        let y = self.y;
        let value_text = format!("{prefix}{}{}", format_number(value), unit);
        let value_w = self.text_width(&value_text, 12.0, true) + 4.0;
        let text_w = (self.width - value_w - 8.0).max(60.0);
        let title_h = self.measure(title, 12.0, true, text_w).1;
        let desc_h = desc.map(|d| self.measure(d, 10.5, false, text_w).1).unwrap_or(0.0);
        self.text(Rect::new(self.left, y, text_w, title_h), title, 12.0, self.theme.text, true, TextAlign::Left, TextVAlign::Top, true);
        self.text(
            Rect::new(self.left + self.width - value_w, y, value_w, title_h),
            &value_text,
            12.0,
            self.theme.text,
            true,
            TextAlign::Right,
            TextVAlign::Top,
            false,
        );
        let mut cy = y + title_h + 1.0;
        if let Some(desc) = desc {
            self.text(Rect::new(self.left, cy, text_w, desc_h + 1.0), desc, 10.5, self.theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
            cy += desc_h + 3.0;
        }
        let track_y = cy + 11.0;
        let track_h = 4.0;
        self.rect(Rect::new(self.left, track_y, self.width, track_h), 2.0, Some(self.theme.track), None);
        let ratio = if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 };
        let fill_w = (self.width * ratio).max(0.0);
        if fill_w > 0.5 {
            let (fg, _) = self.theme.tint(color);
            self.rect(Rect::new(self.left, track_y, fill_w.max(4.0), track_h), 2.0, Some(fg), None);
            self.circle(self.left + fill_w, track_y + track_h / 2.0, 7.0, Some(self.theme.card), Some((fg, 2.0)));
        } else {
            self.circle(self.left, track_y + track_h / 2.0, 7.0, Some(self.theme.card), Some((self.theme.accent, 2.0)));
        }
        let hit_rect = Rect::new(self.left, track_y - 12.0, self.width, track_h + 24.0);
        self.add_hit(
            hit_rect,
            Action::Slider(SliderSpec {
                id,
                min,
                max,
                step,
            }),
        );
        self.y = track_y + track_h + 16.0;
    }

    pub fn progress_bar(&mut self, pct: f32, color: u32, height: f32) {
        let y = self.y;
        let pct = pct.clamp(0.0, 100.0);
        self.rect(Rect::new(self.left, y, self.width, height), height / 2.0, Some(self.theme.track), None);
        let fill_w = self.width * pct / 100.0;
        if fill_w > 0.5 {
            self.rect(Rect::new(self.left, y, fill_w.max(height), height), height / 2.0, Some(color), None);
        }
        self.y = y + height + 6.0;
    }

    pub fn combo(&mut self, x: f32, y: f32, width: f32, text: &str, action: Action, disabled: bool) -> (f32, f32) {
        let rect = Rect::new(x, y, width, 28.0);
        let hovered = self.hovered(rect) && !disabled;
        self.rect(rect, 5.0, Some(if hovered { self.theme.card_hover } else { self.theme.input }), Some((self.theme.stroke_strong, 1.0)));
        self.text(
            Rect::new(x + 9.0, y, (width - 30.0).max(20.0), 28.0),
            text,
            11.5,
            if disabled { self.theme.muted } else { self.theme.text },
            false,
            TextAlign::Left,
            TextVAlign::Middle,
            false,
        );
        self.icon(Rect::new(x + width - 24.0, y, 18.0, 28.0), "chevron-down", 10.0, self.theme.sub, TextAlign::Center);
        if !disabled {
            self.add_hit(rect, action);
        }
        (width, 28.0)
    }

    pub fn pill(&mut self, x: f32, y: f32, text: &str, color: &str) {
        let width = self.text_width(text, 10.0, false) + 16.0;
        let (fg, bg) = self.theme.tint(color);
        let (fg, bg) = if color.is_empty() { (self.theme.sub, self.theme.recessed) } else { (fg, bg) };
        self.rect(Rect::new(x, y, width, 20.0), 10.0, Some(bg), None);
        self.text(Rect::new(x, y, width, 20.0), text, 10.0, fg, false, TextAlign::Center, TextVAlign::Middle, false);
    }

    pub fn badge_width(&mut self, text: &str) -> f32 {
        self.text_width(text, 10.0, false) + 16.0
    }
}

pub fn format_number(value: f32) -> String {
    if (value.fract()).abs() < 0.001 {
        format!("{}", value.round() as i64)
    } else {
        format!("{:.1}", value)
    }
}

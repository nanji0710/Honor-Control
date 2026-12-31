//! Overview page: live sensors, quick tiles and the privileged-task card.

use serde_json::Value;

use crate::native::gfx::{Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::{tr, trf, Lang};
use crate::native::pages::{
    caps, format_gb, format_rate, region, sbool, sf64, si64, sstr, sstr_or, Drafts, StatusMap,
};
use crate::native::theme::Theme;
use crate::native::widgets::{Action, Hit};
use honor_core::tiles::{self, OverviewTileKind};

struct TileDef {
    id: &'static str,
    icon: &'static str,
    color: &'static str,
    cap: Option<&'static str>,
}

const TILE_DEFS: &[TileDef] = &[
    TileDef { id: "battery", icon: "battery", color: "green", cap: Some("chargeLimit") },
    TileDef { id: "one_time_full_charge", icon: "bolt", color: "green", cap: Some("oneTimeCharge") },
    TileDef { id: "performance", icon: "bolt", color: "red", cap: Some("performanceModes") },
    TileDef { id: "windows_power_mode", icon: "plug", color: "orange", cap: Some("windowsPowerMode") },
    TileDef { id: "keep_awake", icon: "awake", color: "teal", cap: Some("keepAwake") },
    TileDef { id: "lid_open_power_on", icon: "laptop", color: "orange", cap: Some("lidOpenPowerOn") },
    TileDef { id: "refresh_rate", icon: "rotate", color: "blue", cap: Some("refreshRate") },
    TileDef { id: "refresh_rate_auto", icon: "sync", color: "blue", cap: Some("refreshRateAuto") },
    TileDef { id: "color_mode", icon: "palette", color: "pink", cap: Some("colorModes") },
    TileDef { id: "eye_care", icon: "eye", color: "teal", cap: Some("eyeCare") },
    TileDef { id: "natural_light", icon: "sun", color: "teal", cap: Some("naturalLight") },
    TileDef { id: "backlight", icon: "keyboard", color: "purple", cap: Some("backlight") },
    TileDef { id: "backlight_schedule", icon: "awake", color: "purple", cap: Some("backlightSchedule") },
    TileDef { id: "fn_lock", icon: "keyboard", color: "blue", cap: Some("fnLock") },
    TileDef { id: "win_key_lock", icon: "lock", color: "red", cap: Some("winKeyLock") },
    TileDef { id: "external_brightness", icon: "monitor", color: "blue", cap: Some("externalBrightness") },
    TileDef { id: "touchscreen", icon: "touch", color: "teal", cap: Some("touchscreen") },
    TileDef { id: "touchpad_pressure", icon: "touch", color: "pink", cap: Some("forcePad") },
    TileDef { id: "touchpad_haptics", icon: "touch", color: "pink", cap: Some("forcePad") },
    TileDef { id: "gesture_brightness", icon: "bright", color: "teal", cap: Some("gestureBrightness") },
    TileDef { id: "gesture_volume", icon: "volume", color: "teal", cap: Some("gestureVolume") },
    TileDef { id: "gesture_control_center", icon: "window", color: "purple", cap: Some("gestureControlCenter") },
    TileDef { id: "gesture_corners", icon: "grid", color: "orange", cap: Some("gestureWindowCorners") },
    TileDef { id: "windows_theme", icon: "moon", color: "pink", cap: None },
    TileDef { id: "speaker_profile", icon: "volume", color: "orange", cap: Some("speaker") },
    TileDef { id: "mic_scene", icon: "mic", color: "green", cap: Some("microphone") },
    TileDef { id: "call_noise_reduction", icon: "phone", color: "red", cap: Some("callNoise") },
    TileDef { id: "auto_start", icon: "rocket", color: "green", cap: None },
    TileDef { id: "function_hotkeys", icon: "keyboard", color: "blue", cap: Some("hardwareHotkeys") },
    TileDef { id: "low_charger_alert", icon: "plug", color: "orange", cap: Some("powerAlerts") },
    TileDef { id: "low_battery_alert", icon: "battery", color: "red", cap: Some("powerAlerts") },
    TileDef { id: "notifications", icon: "bell", color: "purple", cap: None },
];

fn tile_def(id: &str) -> Option<&'static TileDef> {
    TILE_DEFS.iter().find(|def| def.id == id)
}

pub fn tile_kind_supported(state: &Value, kind: OverviewTileKind) -> bool {
    let Some(def) = tile_def(kind.id()) else {
        return false;
    };
    def.cap.map(|cap| caps(state, cap)).unwrap_or(true)
}

struct TileView {
    value: String,
    sub: String,
    on: bool,
}

fn tile_view(lang: Lang, state: &Value, def: &TileDef) -> TileView {
    let d = state.get("device").unwrap_or(&Value::Null);
    let _ = state.get("system");
    let disp = state.get("display").unwrap_or(&Value::Null);
    let audio = state.get("audio").unwrap_or(&Value::Null);
    let settings = state.get("settings").unwrap_or(&Value::Null);
    let services = state.get("services").unwrap_or(&Value::Null);
    let t = |key: &str| tr(lang, key);
    match def.id {
        "battery" => {
            let mode = sstr(d, &["batteryMode"]);
            let mode = if mode.is_empty() { "Disabled".to_string() } else { mode };
            let pct = si64(d, &["batteryPercent"]);
            TileView {
                value: t(&format!("battery.{mode}")),
                sub: format!("{pct}% · {}", t(&format!("battery.{mode}"))),
                on: mode != "Disabled" || sbool(d, &["oneTimeCharge"]),
            }
        }
        "performance" => {
            let mode = sstr_or(d, &["performanceMode"], "Smart");
            TileView {
                value: t(&format!("perf.{mode}")),
                sub: t("tile.performance.sub"),
                on: mode != "Smart",
            }
        }
        "refresh_rate" => {
            let rate = si64(disp, &["currentRate"]);
            let w = si64(disp, &["width"]);
            let h = si64(disp, &["height"]);
            let auto = sbool(disp, &["refreshAuto"]);
            TileView {
                value: format!("{rate} Hz"),
                sub: format!("{w} × {h}{}", if auto { format!(" · {}", t("tile.refresh_rate_auto.sub")) } else { String::new() }),
                on: auto,
            }
        }
        "eye_care" => {
            let enabled = sbool(disp, &["eyeCare", "enabled"]);
            let temp = si64(disp, &["eyeCare", "temperature"]);
            TileView {
                value: t(if enabled { "tile.stateOn" } else { "tile.stateOff" }),
                sub: if enabled {
                    trf(lang, "tile.eye_care.subOn", &[("temp", temp.to_string())])
                } else {
                    t("tile.eye_care.subOff")
                },
                on: enabled,
            }
        }
        "backlight" => {
            let level = sstr_or(d, &["backlightLevel"], "Off");
            let timeout = si64(d, &["backlightTimeoutSec"]);
            TileView {
                value: t(&format!("backlight.{level}")),
                sub: trf(lang, "common.seconds", &[("n", timeout.to_string())]),
                on: level != "Off",
            }
        }
        "windows_theme" => {
            let dark = sstr_or(settings, &["windowsTheme"], "dark") == "dark";
            TileView {
                value: t(if dark { "theme.dark" } else { "theme.light" }),
                sub: t(if dark { "tile.windows_theme.subOn" } else { "tile.windows_theme.subOff" }),
                on: dark,
            }
        }
        "keep_awake" => {
            let enabled = sbool(disp, &["keepAwake", "enabled"]);
            let minutes = si64(disp, &["keepAwake", "minutes"]) as u32;
            let duration = if minutes == 0 {
                t("common.forever")
            } else if minutes % 60 == 0 {
                trf(lang, "common.hours", &[("n", (minutes / 60).to_string())])
            } else {
                trf(lang, "common.minutes", &[("n", minutes.to_string())])
            };
            TileView {
                value: t(if enabled { "tile.stateOn" } else { "tile.stateOff" }),
                sub: if enabled {
                    if minutes == 0 {
                        t("tile.keep_awake.subForever")
                    } else {
                        trf(lang, "tile.keep_awake.subOn", &[("duration", duration)])
                    }
                } else {
                    t("tile.keep_awake.subOff")
                },
                on: enabled,
            }
        }
        "windows_power_mode" => {
            let mode = sstr_or(d, &["windowsPowerMode"], "Balanced");
            TileView {
                value: t(&format!("winpower.{mode}")),
                sub: t("tile.windows_power_mode.sub"),
                on: mode != "Balanced",
            }
        }
        "one_time_full_charge" => {
            let on = sbool(d, &["oneTimeCharge"]);
            let mode = sstr_or(d, &["batteryMode"], "Disabled");
            let end = si64(d, &["chargeEnd"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: if on {
                    trf(lang, "tile.one_time_full_charge.subOn", &[("mode", t(&format!("battery.{mode}")))])
                } else {
                    trf(lang, "tile.one_time_full_charge.subOff", &[("end", end.to_string())])
                },
                on,
            }
        }
        "lid_open_power_on" => {
            let on = sbool(d, &["lidOpenPowerOn"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.lid_open_power_on.sub"),
                on,
            }
        }
        "touchscreen" => {
            let on = sbool(d, &["touchscreen"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.touchscreen.sub"),
                on,
            }
        }
        "color_mode" => {
            let id = sstr_or(disp, &["colorMode"], "native");
            TileView {
                value: t(&format!("color.{id}.name")),
                sub: t(&format!("color.{id}.desc")),
                on: id != "native",
            }
        }
        "natural_light" => {
            let on = sbool(disp, &["eyeCare", "naturalLight"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("display.eye.natural"),
                on,
            }
        }
        "win_key_lock" => {
            let mode = sstr_or(d, &["winKeyLock"], "Normal");
            TileView {
                value: t(&format!("winkey.{mode}")),
                sub: t("tile.win_key_lock.sub"),
                on: mode != "Normal",
            }
        }
        "fn_lock" => {
            let mode = sstr_or(d, &["fnLock"], "Multimedia");
            TileView {
                value: t(&format!("fnlock.{mode}")),
                sub: t("keyboard.fn.meta"),
                on: mode == "FunctionKeys",
            }
        }
        "call_noise_reduction" => {
            let on = sbool(audio, &["callNoise"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.call_noise_reduction.sub"),
                on,
            }
        }
        "mic_scene" => {
            let scene = sstr_or(audio, &["micScene"], "Single");
            TileView {
                value: t(&format!("micScene.{scene}")),
                sub: t(&format!("micScene.{scene}.desc")),
                on: scene != "Single",
            }
        }
        "speaker_profile" => {
            let profile = sstr_or(audio, &["speakerProfile"], "standard");
            TileView {
                value: t(&format!("speaker.{profile}")),
                sub: t(&format!("speaker.{profile}.desc")),
                on: profile != "standard",
            }
        }
        "auto_start" => {
            let on = sbool(settings, &["startup"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.auto_start.sub"),
                on,
            }
        }
        "touchpad_pressure" => {
            let p = sstr_or(d, &["touchpad", "pressure"], "High");
            TileView {
                value: t(&format!("touch.feel.{}", p.to_lowercase())),
                sub: t("tile.touchpad_pressure.sub"),
                on: p == "High",
            }
        }
        "touchpad_haptics" => {
            let p = sstr_or(d, &["touchpad", "haptics"], "Medium");
            TileView {
                value: t(&format!("touch.feel.{}", p.to_lowercase())),
                sub: t("tile.touchpad_haptics.sub"),
                on: p != "Low",
            }
        }
        "gesture_brightness" | "gesture_volume" | "gesture_control_center" | "gesture_corners" => {
            let key = match def.id {
                "gesture_brightness" => "brightness",
                "gesture_volume" => "volume",
                "gesture_control_center" => "controlCenter",
                _ => "windowCorners",
            };
            let on = sbool(d, &["touchpad", "gestures", key]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t(&format!("gesture.{key}.desc")),
                on,
            }
        }
        "refresh_rate_auto" => {
            let on = sbool(disp, &["refreshAuto"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.refresh_rate_auto.sub"),
                on,
            }
        }
        "backlight_schedule" => {
            let on = sbool(d, &["backlightSchedule", "enabled"]);
            let start = sstr(d, &["backlightSchedule", "start"]);
            let end = sstr(d, &["backlightSchedule", "end"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: trf(lang, "tile.backlight_schedule.sub", &[("start", start), ("end", end)]),
                on,
            }
        }
        "external_brightness" => {
            let on = sbool(disp, &["externalSync"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.external_brightness.sub"),
                on,
            }
        }
        "function_hotkeys" => {
            let on = sbool(services, &["hotkeysEnabled"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.function_hotkeys.sub"),
                on,
            }
        }
        "low_charger_alert" => {
            let on = sbool(d, &["alerts", "lowCharger"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.low_charger_alert.sub"),
                on,
            }
        }
        "low_battery_alert" => {
            let on = sbool(d, &["alerts", "lowBattery"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.low_battery_alert.sub"),
                on,
            }
        }
        "notifications" => {
            let on = sbool(settings, &["notifications"]);
            TileView {
                value: t(if on { "tile.stateOn" } else { "tile.stateOff" }),
                sub: t("tile.notifications.sub"),
                on,
            }
        }
        _ => TileView {
            value: String::new(),
            sub: String::new(),
            on: false,
        },
    }
}

fn stat_card(
    gfx: &mut Gfx,
    theme: &Theme,
    lang: Lang,
    statuses: &StatusMap,
    _state: &Value,
    x: f32,
    y: f32,
    w: f32,
    mouse: (f32, f32),
    icon: &str,
    color: &str,
    title: &str,
    value: &str,
    unit: &str,
    sub: &str,
    meter: Option<f32>,
    out_cmds: &mut Vec<Cmd>,
    out_hits: &mut Vec<Hit>,
) -> f32 {
    let (cmd_list, hit_list, bottom) = region(gfx, theme, lang, "overview", statuses, x, y, w, mouse, |b| {
        let bg_idx = b.cmds.len();
        b.cmds.push(Cmd::Rect {
            rect: Rect::new(x, y, w, 10.0),
            radius: 8.0,
            fill: Some(theme.card),
            stroke: Some((theme.stroke, 1.0)),
            gradient: None,
        });
        let mut cy = y + 13.0;
        let (fg, bg) = theme.tint(color);
        b.rect(Rect::new(x + 13.0, cy, 24.0, 24.0), 6.0, Some(bg), None);
        b.icon(Rect::new(x + 13.0, cy, 24.0, 24.0), icon, 13.0, fg, TextAlign::Center);
        b.text(Rect::new(x + 45.0, cy, w - 56.0, 24.0), title, 11.0, theme.sub, false, TextAlign::Left, TextVAlign::Middle, false);
        cy += 32.0;
        let value_w = b.text_width(value, 21.0, true);
        b.text(Rect::new(x + 13.0, cy, w - 26.0, 26.0), value, 21.0, theme.text, true, TextAlign::Left, TextVAlign::Top, false);
        if !unit.is_empty() {
            b.text(Rect::new(x + 13.0 + value_w + 4.0, cy + 8.0, 40.0, 16.0), unit, 10.5, theme.sub, false, TextAlign::Left, TextVAlign::Top, false);
        }
        cy += 30.0;
        let sub_h = b.measure(sub, 10.0, false, w - 26.0).1;
        b.text(Rect::new(x + 13.0, cy, w - 26.0, sub_h + 1.0), sub, 10.0, theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
        cy += sub_h + 4.0;
        if let Some(pct) = meter {
            let saved = (b.left, b.width, b.y);
            b.left = x + 13.0;
            b.width = w - 26.0;
            b.y = cy + 4.0;
            b.progress_bar(pct, fg, 5.0);
            cy += 12.0;
            b.left = saved.0;
            b.width = saved.1;
            b.y = saved.2;
        }
        let height = (cy + 12.0 - y).max(104.0);
        b.cmds[bg_idx] = Cmd::Rect {
            rect: Rect::new(x, y, w, height),
            radius: 8.0,
            fill: Some(theme.card),
            stroke: Some((theme.stroke, 1.0)),
            gradient: None,
        };
        b.y = y + height;
    });
    out_cmds.extend(cmd_list);
    out_hits.extend(hit_list);
    bottom - y
}

#[allow(clippy::too_many_arguments)]
fn draw_small_button(
    gfx: &mut Gfx,
    theme: &Theme,
    cmds: &mut Vec<Cmd>,
    hits: &mut Vec<Hit>,
    mouse: (f32, f32),
    x: f32,
    y: f32,
    width: f32,
    label: &str,
    icon: Option<&str>,
    primary: bool,
    action: Action,
) {
    let height = 30.0;
    let rect = Rect::new(x, y, width, height);
    let hovered = rect.contains(mouse.0, mouse.1);
    let (bg, fg, border) = if primary {
        (
            if hovered {
                crate::native::gfx::mix(theme.accent, crate::native::gfx::rgb(255, 255, 255), 0.12)
            } else {
                theme.accent
            },
            theme.accent_fg,
            None,
        )
    } else {
        (
            if hovered { theme.card_hover } else { theme.card },
            theme.text,
            Some((theme.stroke_strong, 1.0)),
        )
    };
    cmds.push(Cmd::Rect {
        rect,
        radius: 5.0,
        fill: Some(bg),
        stroke: border,
        gradient: None,
    });
    let text_w = gfx.text_width(label, 11.5, primary);
    let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
    let start = x + (width - (text_w + icon_w)) / 2.0;
    if let Some(icon_name) = icon {
        cmds.push(Cmd::Text {
            rect: Rect::new(start, y, icon_w, height),
            text: crate::native::widgets::icon_glyph(icon_name).to_string(),
            size: 11.0,
            bold: false,
            color: fg,
            align: TextAlign::Left,
            valign: TextVAlign::Middle,
            wrap: false,
            icon: true,
        });
    }
    cmds.push(Cmd::Text {
        rect: Rect::new(start + icon_w, y, text_w + 2.0, height),
        text: label.to_string(),
        size: 11.5,
        bold: primary,
        color: fg,
        align: TextAlign::Left,
        valign: TextVAlign::Middle,
        wrap: false,
        icon: false,
    });
    hits.push(Hit { rect, action });
}

#[allow(clippy::too_many_arguments)]
fn draw_tile_control(
    theme: &Theme,
    cmds: &mut Vec<Cmd>,
    hits: &mut Vec<Hit>,
    mouse: (f32, f32),
    x: f32,
    y: f32,
    size: f32,
    icon: &str,
    enabled: bool,
    action: Action,
) {
    let rect = Rect::new(x, y, size, size);
    let hovered = enabled && rect.contains(mouse.0, mouse.1);
    let fill = if hovered { theme.card_hover } else { theme.segmented_bg };
    let color = if enabled { theme.sub } else { theme.muted };
    cmds.push(Cmd::Rect {
        rect,
        radius: 5.0,
        fill: Some(fill),
        stroke: Some((theme.stroke, 1.0)),
        gradient: None,
    });
    cmds.push(Cmd::Text {
        rect,
        text: crate::native::widgets::icon_glyph(icon).to_string(),
        size: 10.5,
        bold: false,
        color,
        align: TextAlign::Center,
        valign: TextVAlign::Middle,
        wrap: false,
        icon: true,
    });
    if enabled {
        hits.push(Hit { rect, action });
    }
}
pub fn build(
    gfx: &mut Gfx,
    theme: &Theme,
    lang: Lang,
    state: &Value,
    statuses: &StatusMap,
    drafts: &Drafts,
    left: f32,
    top: f32,
    width: f32,
    mouse: (f32, f32),
) -> (Vec<Cmd>, Vec<Hit>, f32) {
    let mut cmds = Vec::new();
    let mut hits = Vec::new();
    let gap = 14.0;
    let col_w = (width - gap * 2.0) / 3.0;
    let t = |key: &str| tr(lang, key);

    let device = state.get("device").unwrap_or(&Value::Null);
    let sys = state.get("system").unwrap_or(&Value::Null);
    let cpu_temp = si64(device, &["cpuTemp"]);
    let cpu_load = sf64(sys, &["cpuLoadPercent"]);
    let cpu_watts = sf64(sys, &["cpuPackageWatts"]);
    let gpu_used = sf64(sys, &["gpuMemoryUsedBytes"]);
    let gpu_total = sf64(sys, &["gpuMemoryTotalBytes"]);
    let gpu_temp = si64(sys, &["gpuTemperatureC"]);
    let gpu_util = sf64(sys, &["gpuUtilizationPercent"]);
    let gpu_watts = sf64(sys, &["gpuPowerWatts"]);
    let mem_used = sf64(sys, &["memoryUsedBytes"]);
    let mem_total = sf64(sys, &["memoryTotalBytes"]);
    let mem_pct = if mem_total > 0.0 { (mem_used / mem_total * 100.0) as f32 } else { 0.0 };
    let mem_avail = (mem_total - mem_used).max(0.0) / 1024.0 / 1024.0 / 1024.0;
    let battery_pct = si64(device, &["batteryPercent"]).clamp(0, 100);
    let battery_charging = sbool(device, &["batteryCharging"]);
    let battery_mode = sstr_or(device, &["batteryMode"], "Disabled");
    let battery_state = if battery_charging {
        t("overview.batteryCharging")
    } else if battery_pct >= 99 {
        t("overview.batteryFull")
    } else {
        t("overview.batteryDischarging")
    };
    let fan1 = si64(device, &["fan1Rpm"]);
    let fan2 = si64(device, &["fan2Rpm"]);
    let fan_avg = ((fan1 + fan2) as f64 / 2.0).round() as i64;
    let down = sf64(sys, &["networkDownBytesPerSecond"]);
    let up = sf64(sys, &["networkUpBytesPerSecond"]);

    let mut y = top;
    let row1 = [
        (
            "cpu", "blue", t("overview.stats.cpu"), format!("{cpu_temp}"), "°C".to_string(),
            trf(lang, "overview.cpuSub", &[("load", format!("{cpu_load:.0}")), ("power", format!("{cpu_watts:.1}"))]), None,
        ),
        (
            "gpu", "purple", t("overview.stats.gpu"), format!("{} / {}", format_gb(gpu_used), format!("{:.0}", gpu_total / 1024.0 / 1024.0 / 1024.0)), "GB".to_string(),
            format!("{gpu_temp} °C · {gpu_util:.0}% · {gpu_watts:.1} W"), None,
        ),
        (
            "memory", "teal", t("overview.stats.mem"), format!("{} / {}", format_gb(mem_used), format!("{:.0}", mem_total / 1024.0 / 1024.0 / 1024.0)), "GB".to_string(),
            trf(lang, "overview.memSub", &[("pct", format!("{mem_pct:.1}")), ("avail", format!("{mem_avail:.1}"))]), Some(mem_pct),
        ),
    ];
    let mut row_cards = Vec::with_capacity(row1.len());
    let mut row_max = 0.0f32;
    for (i, (icon, color, title, value, unit, sub, meter)) in row1.iter().enumerate() {
        let x = left + i as f32 * (col_w + gap);
        let start = cmds.len();
        let h = stat_card(gfx, theme, lang, statuses, state, x, y, col_w, mouse, icon, color, title, value, unit.as_str(), sub.as_str(), *meter, &mut cmds, &mut hits);
        row_cards.push(start);
        row_max = row_max.max(h);
    }
    for start in row_cards {
        if let Some(Cmd::Rect { rect, .. }) = cmds.get_mut(start) {
            rect.h = row_max;
        }
    }
    y += row_max + gap;

    let row2 = [
        (
            "battery", "green", t("overview.stats.battery"), format!("{battery_pct}"), "%".to_string(),
            format!("{battery_state} · {}", t(&format!("battery.{battery_mode}"))), Some(battery_pct as f32),
        ),
        (
            "fan", "teal", t("overview.stats.fan"), format!("{fan_avg}"), "RPM".to_string(),
            trf(lang, "overview.fanSub", &[("fan1", fan1.to_string()), ("fan2", fan2.to_string())]), None,
        ),
        (
            "globe", "orange", t("overview.stats.net"), format!("{} / {}", format_rate(down), format_rate(up)), "".to_string(),
            t("overview.netSub"), None,
        ),
    ];
    let mut row_cards = Vec::with_capacity(row2.len());
    let mut row_max = 0.0f32;
    for (i, (icon, color, title, value, unit, sub, meter)) in row2.iter().enumerate() {
        let x = left + i as f32 * (col_w + gap);
        let start = cmds.len();
        let h = stat_card(gfx, theme, lang, statuses, state, x, y, col_w, mouse, icon, color, title, value, unit, sub, *meter, &mut cmds, &mut hits);
        row_cards.push(start);
        row_max = row_max.max(h);
    }
    for start in row_cards {
        if let Some(Cmd::Rect { rect, .. }) = cmds.get_mut(start) {
            rect.h = row_max;
        }
    }
    y += row_max + 18.0;

    // Quick tiles.
    let tiles_edit = drafts.tiles_edit;
    let configured: Vec<OverviewTileKind> = match state.get("tiles").and_then(Value::as_array) {
        Some(items) => items
            .iter()
            .filter_map(Value::as_str)
            .filter_map(OverviewTileKind::from_id)
            .collect(),
        None => tiles::DEFAULT_IDS.to_vec(),
    };
    let visible: Vec<(OverviewTileKind, &'static TileDef, TileView)> = tiles::visible_entries(
        &configured,
        |kind| tile_kind_supported(state, kind),
    )
    .into_iter()
    .filter_map(|(kind, _raw)| {
        tile_def(kind.id()).map(|def| (kind, def, tile_view(lang, state, def)))
    })
    .take(tiles::MAX_TILES)
    .collect();

    // Quick section header with edit actions.
    let header_y = y;
    cmds.push(Cmd::Text {
        rect: Rect::new(left, header_y, width * 0.5, 20.0),
        text: t("overview.quick.title"),
        size: 13.0,
        bold: true,
        color: theme.text,
        align: TextAlign::Left,
        valign: TextVAlign::Top,
        wrap: false,
        icon: false,
    });
    let hint_text = if tiles_edit {
        t("overview.quick.editHint")
    } else {
        t("overview.quick.hint")
    };
    cmds.push(Cmd::Text {
        rect: Rect::new(left, header_y + 22.0, (width - 190.0).max(80.0), 16.0),
        text: hint_text,
        size: 10.0,
        bold: false,
        color: theme.muted,
        align: TextAlign::Left,
        valign: TextVAlign::Top,
        wrap: false,
        icon: false,
    });
    let button_width = |gfx: &mut Gfx, label: &str, icon: Option<&str>, primary: bool| -> f32 {
        let text_w = gfx.text_width(label, 11.5, primary);
        (text_w + if icon.is_some() { 15.0 } else { 0.0 } + 24.0).max(64.0)
    };
    let mut button_x = left + width;
    if tiles_edit {
        let done_label = t("overview.quick.done");
        let done_w = button_width(gfx, &done_label, Some("check"), true);
        button_x -= done_w;
        draw_small_button(
            gfx,
            theme,
            &mut cmds,
            &mut hits,
            mouse,
            button_x,
            header_y,
            done_w,
            &done_label,
            Some("check"),
            true,
            Action::TilesToggleEdit,
        );
        let reset_label = t("overview.quick.reset");
        let reset_w = button_width(gfx, &reset_label, Some("refresh"), false);
        button_x -= reset_w + 8.0;
        draw_small_button(
            gfx,
            theme,
            &mut cmds,
            &mut hits,
            mouse,
            button_x,
            header_y,
            reset_w,
            &reset_label,
            Some("refresh"),
            false,
            Action::TilesReset,
        );
    } else {
        let edit_label = t("overview.quick.edit");
        let edit_w = button_width(gfx, &edit_label, None, false);
        button_x -= edit_w;
        draw_small_button(
            gfx,
            theme,
            &mut cmds,
            &mut hits,
            mouse,
            button_x,
            header_y,
            edit_w,
            &edit_label,
            None,
            false,
            Action::TilesToggleEdit,
        );
    }
    y = header_y + 48.0;

    let cols = 3usize;
    let tile_w = (width - gap * (cols as f32 - 1.0)) / cols as f32;
    let tile_h = 96.0;
    let visible_count = visible.len();
    if visible.is_empty() && !tiles_edit {
        let empty = t("overview.quick.editHint");
        cmds.push(Cmd::Text {
            rect: Rect::new(left, y, width, 20.0),
            text: empty,
            size: 11.0,
            bold: false,
            color: theme.muted,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: false,
            icon: false,
        });
        y += 26.0;
    }
    let mut index = 0usize;
    while index < visible.len() {
        let row = &visible[index..(index + cols).min(visible.len())];
        for (col, (kind, def, view)) in row.iter().enumerate() {
            let visible_index = index + col;
            let x = left + col as f32 * (tile_w + gap);
            let rect = Rect::new(x, y, tile_w, tile_h);
            let hovered = rect.contains(mouse.0, mouse.1) && !tiles_edit;
            let (fg, bg) = theme.tint(def.color);
            let fill = if hovered { theme.card_hover } else { theme.card };
            let stroke = if tiles_edit || view.on {
                (theme.accent_line, 1.0)
            } else {
                (theme.stroke, 1.0)
            };
            cmds.push(Cmd::Rect {
                rect,
                radius: 8.0,
                fill: Some(fill),
                stroke: Some(stroke),
                gradient: None,
            });
            cmds.push(Cmd::Rect {
                rect: Rect::new(x + 12.0, y + 12.0, 26.0, 26.0),
                radius: 6.0,
                fill: Some(bg),
                stroke: None,
                gradient: None,
            });
            cmds.push(Cmd::Text {
                rect: Rect::new(x + 12.0, y + 12.0, 26.0, 26.0),
                text: crate::native::widgets::icon_glyph(def.icon).to_string(),
                size: 14.0,
                bold: false,
                color: fg,
                align: TextAlign::Center,
                valign: TextVAlign::Middle,
                wrap: false,
                icon: true,
            });
            if !tiles_edit {
                if view.on {
                    cmds.push(Cmd::Circle {
                        cx: x + tile_w - 18.0,
                        cy: y + 19.0,
                        r: 5.0,
                        fill: Some(theme.accent),
                        stroke: None,
                    });
                } else {
                    cmds.push(Cmd::Circle {
                        cx: x + tile_w - 18.0,
                        cy: y + 19.0,
                        r: 4.0,
                        fill: None,
                        stroke: Some((theme.stroke_strong, 1.0)),
                    });
                }
            }
            let name = t(&format!("tile.{}.name", def.id));
            cmds.push(Cmd::Text {
                rect: Rect::new(x + 12.0, y + 47.0, tile_w - 24.0, 16.0),
                text: name,
                size: 10.5,
                bold: false,
                color: theme.sub,
                align: TextAlign::Left,
                valign: TextVAlign::Top,
                wrap: false,
                icon: false,
            });
            cmds.push(Cmd::Text {
                rect: Rect::new(x + 12.0, y + 63.0, tile_w - 24.0, 20.0),
                text: view.value.clone(),
                size: 14.0,
                bold: true,
                color: theme.text,
                align: TextAlign::Left,
                valign: TextVAlign::Top,
                wrap: false,
                icon: false,
            });
            cmds.push(Cmd::Text {
                rect: Rect::new(x + 12.0, y + 82.0, tile_w - 24.0, 14.0),
                text: view.sub.clone(),
                size: 9.5,
                bold: false,
                color: theme.muted,
                align: TextAlign::Left,
                valign: TextVAlign::Top,
                wrap: false,
                icon: false,
            });
            if tiles_edit {
                let control = 22.0;
                let controls_y = y + 8.0;
                let remove_x = x + tile_w - 10.0 - control;
                let right_x = remove_x - 4.0 - control;
                let left_x = right_x - 4.0 - control;
                draw_tile_control(
                    theme,
                    &mut cmds,
                    &mut hits,
                    mouse,
                    left_x,
                    controls_y,
                    control,
                    "chevron-left",
                    visible_index > 0,
                    Action::TilesMove {
                        id: kind.id().to_string(),
                        delta: -1,
                    },
                );
                draw_tile_control(
                    theme,
                    &mut cmds,
                    &mut hits,
                    mouse,
                    right_x,
                    controls_y,
                    control,
                    "chevron-right",
                    visible_index + 1 < visible_count,
                    Action::TilesMove {
                        id: kind.id().to_string(),
                        delta: 1,
                    },
                );
                draw_tile_control(
                    theme,
                    &mut cmds,
                    &mut hits,
                    mouse,
                    remove_x,
                    controls_y,
                    control,
                    "close",
                    true,
                    Action::TilesRemove(kind.id().to_string()),
                );
            } else {
                hits.push(Hit {
                    rect,
                    action: Action::OverviewTile(def.id.to_string()),
                });
            }
        }
        y += tile_h + gap;
        index += cols;
    }

    if tiles_edit {
        let add_title = t("overview.quick.addLabel");
        cmds.push(Cmd::Text {
            rect: Rect::new(left, y, width, 20.0),
            text: add_title,
            size: 12.5,
            bold: true,
            color: theme.text,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: false,
            icon: false,
        });
        y += 24.0;
        if configured.len() >= tiles::MAX_TILES {
            let max_text = t("overview.quick.maxReached");
            cmds.push(Cmd::Text {
                rect: Rect::new(left, y, width, 18.0),
                text: max_text,
                size: 10.5,
                bold: false,
                color: theme.amber,
                align: TextAlign::Left,
                valign: TextVAlign::Top,
                wrap: false,
                icon: false,
            });
            y += 24.0;
        } else {
            let candidates: Vec<(&'static TileDef, OverviewTileKind)> = TILE_DEFS
                .iter()
                .filter_map(|def| {
                    let kind = OverviewTileKind::from_id(def.id)?;
                    if configured.contains(&kind) || !tile_kind_supported(state, kind) {
                        return None;
                    }
                    Some((def, kind))
                })
                .collect();
            if candidates.is_empty() {
                let all_added = t("overview.quick.allAdded");
                cmds.push(Cmd::Text {
                    rect: Rect::new(left, y, width, 18.0),
                    text: all_added,
                    size: 10.5,
                    bold: false,
                    color: theme.muted,
                    align: TextAlign::Left,
                    valign: TextVAlign::Top,
                    wrap: false,
                    icon: false,
                });
                y += 26.0;
            } else {
                let add_gap = 8.0;
                let add_w = (width - add_gap * 2.0) / 3.0;
                let add_h = 38.0;
                let mut cursor = 0usize;
                while cursor < candidates.len() {
                    let row = &candidates[cursor..(cursor + 3).min(candidates.len())];
                    for (col, (def, kind)) in row.iter().enumerate() {
                        let bx = left + col as f32 * (add_w + add_gap);
                        let rect = Rect::new(bx, y, add_w, add_h);
                        let hovered = rect.contains(mouse.0, mouse.1);
                        cmds.push(Cmd::Rect {
                            rect,
                            radius: 6.0,
                            fill: Some(if hovered { theme.card_hover } else { theme.card }),
                            stroke: Some((theme.stroke, 1.0)),
                            gradient: None,
                        });
                        let (fg, bg) = theme.tint(def.color);
                        cmds.push(Cmd::Rect {
                            rect: Rect::new(bx + 8.0, y + 8.0, 22.0, 22.0),
                            radius: 5.0,
                            fill: Some(bg),
                            stroke: None,
                            gradient: None,
                        });
                        cmds.push(Cmd::Text {
                            rect: Rect::new(bx + 8.0, y + 8.0, 22.0, 22.0),
                            text: crate::native::widgets::icon_glyph(def.icon).to_string(),
                            size: 12.0,
                            bold: false,
                            color: fg,
                            align: TextAlign::Center,
                            valign: TextVAlign::Middle,
                            wrap: false,
                            icon: true,
                        });
                        let name = t(&format!("tile.{}.name", def.id));
                        cmds.push(Cmd::Text {
                            rect: Rect::new(bx + 38.0, y, add_w - 62.0, add_h),
                            text: name,
                            size: 11.0,
                            bold: false,
                            color: theme.text,
                            align: TextAlign::Left,
                            valign: TextVAlign::Middle,
                            wrap: false,
                            icon: false,
                        });
                        cmds.push(Cmd::Text {
                            rect: Rect::new(bx + add_w - 26.0, y, 20.0, add_h),
                            text: "+".to_string(),
                            size: 16.0,
                            bold: true,
                            color: theme.accent,
                            align: TextAlign::Center,
                            valign: TextVAlign::Middle,
                            wrap: false,
                            icon: false,
                        });
                        hits.push(Hit {
                            rect,
                            action: Action::TilesAdd(kind.id().to_string()),
                        });
                    }
                    y += add_h + add_gap;
                    cursor += 3;
                }
                y += 4.0;
            }
        }
    }

    if let Some(entry) = statuses.get("overview|tiles") {
        let color = match entry.kind {
            crate::native::widgets::StatusKind::Applied => theme.green,
            crate::native::widgets::StatusKind::Failed => theme.red,
            crate::native::widgets::StatusKind::Declined => theme.muted,
            _ => theme.amber,
        };
        let (_, text_h) = gfx.measure_text(&entry.text, 10.5, false, width);
        cmds.push(Cmd::Text {
            rect: Rect::new(left, y, width, text_h + 2.0),
            text: entry.text.clone(),
            size: 10.5,
            bold: false,
            color,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            wrap: true,
            icon: false,
        });
        y += text_h + 10.0;
    }
    y += 4.0;
    // Privileged hardware task card.
    let priv_info = state.get("settings").and_then(|s| s.get("privileged"));
    let task_ready = priv_info
        .and_then(|p| p.get("taskReady"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let last_write = priv_info
        .and_then(|p| p.get("lastWrite"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let (c, h, bottom) = region(gfx, theme, lang, "overview", statuses, left, y, width, mouse, |b| {
        b.card(|c| {
            let hw_title = t("hw.title");
            let hw_badge = if task_ready { t("hw.ready") } else { t("hw.needAuth") };
            c.card_head("shield", "accent", &hw_title, Some(&hw_badge));
            let sub = if task_ready { t("hw.sub") } else { t("settings.task.needAuth") };
            c.text(Rect::new(c.left, c.y, c.width, 18.0), &sub, 10.5, if task_ready { theme.sub } else { theme.amber }, false, TextAlign::Left, TextVAlign::Top, true);
            c.y += 20.0;
            if let Some(time) = last_write {
                let line = trf(lang, "hw.lastWrite", &[("time", time)]);
                c.text(Rect::new(c.left, c.y, c.width, 16.0), &line, 10.0, theme.muted, false, TextAlign::Left, TextVAlign::Top, true);
                c.y += 18.0;
            }
            c.progress_bar(if task_ready { 100.0 } else { 35.0 }, if task_ready { theme.green } else { theme.amber }, 5.0);
            c.y += 2.0;
        });
    });
    cmds.extend(c);
    hits.extend(h);
    y = bottom;

    (cmds, hits, y)
}

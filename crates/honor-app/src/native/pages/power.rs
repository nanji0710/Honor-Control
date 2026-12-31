//! Battery, performance and power page for the native panel.

#![allow(clippy::too_many_arguments)]

use serde_json::{json, Value};

use crate::native::gfx::{Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::Lang;
use crate::native::pages::{
    caps, caps_list, cmd, cmd_action, region, sbool, seg, sstr, sstr_or, value_at, Drafts,
    StatusMap,
};
use crate::native::theme::Theme;
use crate::native::widgets::{
    format_number, Action, Builder, ButtonStyle, ChoiceTile, Hit, SliderId,
};

const BATTERY_MODES: [&str; 4] = ["Disabled", "Home", "Office", "Travel"];
const GPU_MODES: [&str; 3] = ["Integrated", "Hybrid", "Discrete"];
const FAN_NOISE_MODES: [&str; 3] = ["Quiet", "Standard", "Noisy"];
const WINDOWS_POWER_MODES: [&str; 3] = ["BestPowerEfficiency", "Balanced", "BestPerformance"];
const ALERT_THRESHOLDS: [i32; 5] = [10, 15, 20, 25, 30];

fn num_or(state: &Value, path: &[&str], fallback: f64) -> f64 {
    value_at(state, path)
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_i64().map(|number| number as f64))
        })
        .unwrap_or(fallback)
}

#[derive(Clone, Copy)]
struct CpuValues {
    pl1: f32,
    pl2: f32,
    tau: f32,
    tcc: f32,
}

#[derive(Clone, Copy)]
struct OcValues {
    enabled: bool,
    core: f32,
    memory: f32,
}

fn info_row(b: &mut Builder<'_>, icon: &str, color: &str, title: &str, sub: Option<&str>) {
    let y = b.y;
    let text_x = b.left + 38.0;
    let text_w = (b.width - 38.0).max(40.0);
    let title_h = b.measure(title, 12.0, true, text_w).1;
    let sub_h = sub
        .map(|text| b.measure(text, 10.5, false, text_w).1)
        .unwrap_or(0.0);
    let content_h = title_h + if sub.is_some() { 1.0 + sub_h } else { 0.0 };
    let row_h = content_h.max(28.0) + 10.0;
    let tile_y = y + (row_h - 28.0) / 2.0;
    let (fg, bg) = b.theme.tint(color);
    b.rect(
        Rect::new(b.left + 2.0, tile_y, 28.0, 28.0),
        6.0,
        Some(bg),
        None,
    );
    b.icon(
        Rect::new(b.left + 2.0, tile_y, 28.0, 28.0),
        icon,
        13.0,
        fg,
        TextAlign::Center,
    );
    let ty = y + (row_h - content_h) / 2.0;
    b.text(
        Rect::new(text_x, ty, text_w, title_h),
        title,
        12.0,
        b.theme.text,
        true,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    if let Some(sub) = sub {
        b.text(
            Rect::new(text_x, ty + title_h + 1.0, text_w, sub_h + 1.0),
            sub,
            10.5,
            b.theme.muted,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
    }
    b.y = y + row_h + 4.0;
}

fn sub_label_pair(b: &mut Builder<'_>, left_text: &str, right_text: &str) {
    let y = b.y;
    let right_w = if right_text.is_empty() {
        0.0
    } else {
        (b.text_width(right_text, 10.5, false) + 2.0).min(b.width * 0.55)
    };
    let left_w = (b.width - if right_w > 0.0 { right_w + 8.0 } else { 0.0 }).max(40.0);
    let left_h = b.measure(left_text, 11.0, true, left_w).1.max(16.0);
    let right_h = if right_text.is_empty() {
        0.0
    } else {
        b.measure(right_text, 10.5, false, right_w).1.max(16.0)
    };
    let height = left_h.max(right_h);
    b.text(
        Rect::new(b.left, y, left_w, left_h),
        left_text,
        11.0,
        b.theme.muted,
        true,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    if !right_text.is_empty() {
        b.text(
            Rect::new(b.left + b.width - right_w, y, right_w, right_h),
            right_text,
            10.5,
            b.theme.sub,
            false,
            TextAlign::Right,
            TextVAlign::Top,
            false,
        );
    }
    b.y = y + height + 6.0;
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
) -> (Vec<crate::native::gfx::Cmd>, Vec<Hit>, f32) {
    let gap = 14.0;
    let inner_total = (width - gap).max(0.0);
    let left_w = inner_total * 0.56;
    let right_x = left + left_w + gap;
    let right_w = (inner_total - left_w).max(0.0);

    let perf_mode = sstr_or(state, &["device", "performanceMode"], "Smart");
    let battery_mode = sstr_or(state, &["device", "batteryMode"], "Disabled");
    let charge_end = num_or(state, &["device", "chargeEnd"], 100.0) as f32;
    let one_time = sbool(state, &["device", "oneTimeCharge"]);
    let health_pct = num_or(state, &["device", "batteryHealthPercent"], 0.0);
    let cycle_count = num_or(state, &["device", "cycleCount"], 0.0);
    let gpu_mode = sstr_or(state, &["device", "gpuMode"], "Hybrid");
    let gpu_pending = sstr(state, &["device", "gpuModePending"]);
    let fan_noise = sstr_or(state, &["device", "fanNoiseMode"], "Standard");
    let fan_level = num_or(state, &["device", "fanLevel"], 0.0).round() as i32;
    let win_power = sstr_or(state, &["device", "windowsPowerMode"], "Balanced");
    let auto_switch = sbool(state, &["device", "powerAutoSwitch"]);
    let power_ac = sstr_or(state, &["device", "powerAcMode"], "Balanced");
    let power_battery = sstr_or(state, &["device", "powerBatteryMode"], "BestPowerEfficiency");
    let alert_low_battery = sbool(state, &["device", "alerts", "lowBattery"]);
    let alert_threshold =
        num_or(state, &["device", "alerts", "lowBatteryThreshold"], 20.0).round() as i32;
    let alert_low_charger = sbool(state, &["device", "alerts", "lowCharger"]);
    let lid_on = sbool(state, &["device", "lidOpenPowerOn"]);

    let cpu_state = CpuValues {
        pl1: num_or(state, &["device", "cpuLimits", "pl1"], 45.0) as f32,
        pl2: num_or(state, &["device", "cpuLimits", "pl2"], 65.0) as f32,
        tau: num_or(state, &["device", "cpuLimits", "tau"], 28.0) as f32,
        tcc: num_or(state, &["device", "cpuLimits", "tcc"], 95.0) as f32,
    };
    let cpu = drafts
        .cpu
        .map(|draft| CpuValues {
            pl1: draft.pl1,
            pl2: draft.pl2,
            tau: draft.tau,
            tcc: draft.tcc,
        })
        .unwrap_or(cpu_state);
    let oc_state = OcValues {
        enabled: sbool(state, &["device", "gpuOverclock", "enabled"]),
        core: num_or(state, &["device", "gpuOverclock", "core"], 0.0) as f32,
        memory: num_or(state, &["device", "gpuOverclock", "memory"], 0.0) as f32,
    };
    let oc = drafts
        .oc
        .map(|draft| OcValues {
            enabled: draft.enabled,
            core: draft.core,
            memory: draft.memory,
        })
        .unwrap_or(oc_state);

    let cap_perf = caps(state, "performanceModes");
    let cap_charge = caps(state, "chargeLimit");
    let cap_once = caps(state, "oneTimeCharge");
    let cap_report = caps(state, "batteryReport");
    let cap_cpu = caps(state, "cpuLimits");
    let cap_gpu = caps(state, "gpuMode");
    let cap_fan_noise = caps(state, "fanNoise");
    let cap_fan_level = caps(state, "fanLevel");
    let cap_oc = caps(state, "gpuOverclock");
    let cap_winpow = caps(state, "windowsPowerMode");
    let cap_alerts = caps(state, "powerAlerts");
    let cap_lid = caps(state, "lidOpenPowerOn");
    let mut perf_modes = caps_list(state, "performanceModeList");
    if perf_modes.is_empty() && cap_perf {
        perf_modes = vec!["Smart".to_string(), "Performance".to_string(), "Hunter".to_string()];
    }
    let fan_level_max = num_or(state, &["capabilities", "fanLevelMax"], 0.0).max(0.0) as i32;
    let cpu_range = |key: &str, fallback_min: f64, fallback_max: f64, fallback_step: f64| {
        let raw_min =
            num_or(state, &["device", "cpuLimitRanges", key, "min"], fallback_min) as f32;
        let raw_max =
            num_or(state, &["device", "cpuLimitRanges", key, "max"], fallback_max) as f32;
        let (min, max) = if raw_min <= raw_max {
            (raw_min, raw_max)
        } else {
            (raw_max, raw_min)
        };
        (
            min,
            max,
            num_or(state, &["device", "cpuLimitRanges", key, "step"], fallback_step)
                .max(1.0) as f32,
        )
    };
    let (pl1_min, pl1_max, pl1_step) = cpu_range("pl1", 25.0, 85.0, 1.0);
    let (pl2_min, pl2_max, pl2_step) = cpu_range("pl2", 35.0, 100.0, 1.0);
    let (tau_min, tau_max, tau_step) = cpu_range("tau", 10.0, 56.0, 1.0);
    let (tcc_min, tcc_max, tcc_step) = cpu_range("tcc", 75.0, 100.0, 1.0);

    let (mut cmds, mut hits, left_bottom) = region(
        gfx,
        theme,
        lang,
        "power",
        statuses,
        left,
        top,
        left_w,
        mouse,
        |b| {
            if cap_perf {
                b.card(|c| {
                    let title = c.t("power.perf.title");
                    let meta = c.t("power.perf.meta");
                    c.card_head("bolt", "orange", &title, Some(&meta));
                    let mode_style = |mode: &str| -> (&'static str, &'static str) {
                        match mode {
                            "Hunter" => ("flame", "red"),
                            "Performance" => ("bolt", "orange"),
                            _ => ("leaf", "teal"),
                        }
                    };
                    let mut tiles = Vec::new();
                    for mode in &perf_modes {
                        let (icon, color) = mode_style(mode);
                        tiles.push(ChoiceTile {
                            title: c.t(&format!("perf.{mode}")),
                            desc: c.t(&format!("perf.{mode}.desc")),
                            icon,
                            color,
                            selected: perf_mode.as_str() == mode.as_str(),
                            action: cmd_action(
                                cmd::POWER_SET_PERFORMANCE_MODE,
                                json!(mode),
                                "perf",
                            ),
                            swatch: None,
                        });
                    }
                    c.choice_tiles(tiles.len().clamp(1, 3), &tiles);
                    let note = c.t("power.perf.note");
                    c.note(&note);
                    c.status_line("perf");
                });
            }

            if cap_charge {
                b.card(|c| {
                    let title = c.t("power.charge.title");
                    let (badge, tone) = if one_time {
                        (c.t("tile.one_time_full_charge.name"), "orange")
                    } else if battery_mode.as_str() == "Disabled" {
                        (c.t("power.charge.noLimit"), "green")
                    } else {
                        (
                            c.tf(
                                "power.charge.cap",
                                &[("end", format_number(charge_end))],
                            ),
                            "green",
                        )
                    };
                    c.card_head_with_badge("battery", "green", &title, Some((&badge, tone)));
                    let mut options = Vec::new();
                    for mode in BATTERY_MODES {
                        let label = c.t(&format!("battery.{mode}"));
                        options.push(seg(
                            &label,
                            battery_mode.as_str() == mode,
                            Some(cmd_action(
                                cmd::POWER_SET_BATTERY_MODE,
                                json!(mode),
                                "charge",
                            )),
                        ));
                    }
                    c.segmented(&options, true);

                    // Charge range gauge: fill up to the active limit.
                    let end_pct = if one_time {
                        100.0
                    } else {
                        charge_end.clamp(0.0, 100.0)
                    };
                    let bar_y = c.y + 6.0;
                    let bar_h = 7.0;
                    c.rect(
                        Rect::new(c.left, bar_y, c.width, bar_h),
                        3.5,
                        Some(c.theme.track),
                        None,
                    );
                    let fill_w = (c.width * end_pct / 100.0).max(0.0);
                    let green = c.theme.green;
                    if fill_w > 0.5 {
                        c.rect(
                            Rect::new(c.left, bar_y, fill_w.max(bar_h), bar_h),
                            3.5,
                            Some(green),
                            None,
                        );
                        c.circle(
                            c.left + fill_w,
                            bar_y + bar_h / 2.0,
                            6.5,
                            Some(c.theme.card),
                            Some((green, 2.5)),
                        );
                    } else {
                        c.circle(
                            c.left,
                            bar_y + bar_h / 2.0,
                            6.5,
                            Some(c.theme.card),
                            Some((green, 2.5)),
                        );
                    }
                    let marks_y = bar_y + bar_h + 9.0;
                    let marks_h = 14.0;
                    c.text(
                        Rect::new(c.left, marks_y, 44.0, marks_h),
                        "0%",
                        10.0,
                        c.theme.muted,
                        false,
                        TextAlign::Left,
                        TextVAlign::Top,
                        false,
                    );
                    if end_pct < 99.5 {
                        let limit_text = format!("{}%", format_number(end_pct));
                        let label_w = 44.0;
                        let min_x = c.left + label_w;
                        let max_x = (c.left + c.width - label_w * 2.0).max(min_x);
                        let label_x = (c.left + fill_w - label_w / 2.0).clamp(min_x, max_x);
                        c.text(
                            Rect::new(label_x, marks_y, label_w, marks_h),
                            &limit_text,
                            10.0,
                            c.theme.muted,
                            false,
                            TextAlign::Center,
                            TextVAlign::Top,
                            false,
                        );
                    }
                    c.text(
                        Rect::new(c.left + c.width - 44.0, marks_y, 44.0, marks_h),
                        "100%",
                        10.0,
                        c.theme.muted,
                        false,
                        TextAlign::Right,
                        TextVAlign::Top,
                        false,
                    );
                    c.y = marks_y + marks_h + 10.0;

                    if cap_once {
                        let once_title = c.t("power.charge.once");
                        let once_desc = c.t("power.charge.onceDesc");
                        let button_label = if one_time {
                            c.t("power.charge.onceCancel")
                        } else {
                            c.t("power.charge.once")
                        };
                        let style = if one_time {
                            ButtonStyle::Secondary
                        } else {
                            ButtonStyle::Primary
                        };
                        c.row_button(
                            None,
                            &once_title,
                            Some(&once_desc),
                            &button_label,
                            style,
                            cmd_action(cmd::POWER_SET_CHARGE_ONCE, json!(!one_time), "charge"),
                            false,
                        );
                    }
                    let note = if one_time {
                        let mode_label = c.t(&format!("battery.{battery_mode}"));
                        c.tf("tile.one_time_full_charge.subOn", &[("mode", mode_label)])
                    } else {
                        c.t(&format!("power.charge.note.{battery_mode}"))
                    };
                    c.note(&note);
                    c.status_line("charge");
                });
            }

            if cap_report {
                b.card(|c| {
                    let title = c.t("power.health.title");
                    let health_text = format!("{:.0}", health_pct.round());
                    let badge = format!("{health_text}%");
                    c.card_head_with_badge("battery", "green", &title, Some((&badge, "green")));
                    let health_title = c.tf("power.health.health", &[("pct", health_text)]);
                    let cycles = format!("{:.0}", cycle_count.round());
                    let cycles_sub = c.tf("power.health.cycles", &[("n", cycles)]);
                    info_row(c, "pulse", "green", &health_title, Some(&cycles_sub));
                    let report_label = c.t("power.health.report");
                    let y = c.y;
                    let (_, h) = c.button(
                        c.left,
                        y,
                        &report_label,
                        Some("download"),
                        ButtonStyle::Secondary,
                        Some(cmd_action(
                            cmd::POWER_EXPORT_BATTERY_REPORT,
                            Value::Null,
                            "report",
                        )),
                        false,
                    );
                    c.y = y + h + 10.0;
                    let note = c.t("power.health.note");
                    c.note(&note);
                    c.status_line("report");
                });
            }

            if cap_cpu {
                b.card(|c| {
                    let title = c.t("power.cpu.title");
                    let badge = c.t("power.cpu.badge");
                    c.card_head_with_badge("cpu", "blue", &title, Some((&badge, "")));
                    let pl1_title = c.t("cpu.pl1");
                    let pl1_desc = c.t("cpu.pl1.desc");
                    let pl2_title = c.t("cpu.pl2");
                    let pl2_desc = c.t("cpu.pl2.desc");
                    let tau_title = c.t("cpu.tau");
                    let tau_desc = c.t("cpu.tau.desc");
                    let tcc_title = c.t("cpu.tcc");
                    let tcc_desc = c.t("cpu.tcc.desc");
                    let sec_unit = c.t("unit.second");
                    c.slider(
                        SliderId::CpuPl1,
                        &pl1_title,
                        Some(&pl1_desc),
                        cpu.pl1,
                        pl1_min,
                        pl1_max,
                        pl1_step,
                        "W",
                        "",
                        "blue",
                    );
                    c.slider(
                        SliderId::CpuPl2,
                        &pl2_title,
                        Some(&pl2_desc),
                        cpu.pl2,
                        pl2_min,
                        pl2_max,
                        pl2_step,
                        "W",
                        "",
                        "purple",
                    );
                    c.slider(
                        SliderId::CpuTau,
                        &tau_title,
                        Some(&tau_desc),
                        cpu.tau,
                        tau_min,
                        tau_max,
                        tau_step,
                        &sec_unit,
                        "",
                        "teal",
                    );
                    c.slider(
                        SliderId::CpuTcc,
                        &tcc_title,
                        Some(&tcc_desc),
                        cpu.tcc,
                        tcc_min,
                        tcc_max,
                        tcc_step,
                        "°C",
                        "",
                        "orange",
                    );
                    let note = c.t("power.cpu.note");
                    c.note(&note);
                    let reset_label = c.t("common.resetDefault");
                    let apply_label = c.t("common.apply");
                    let reset_w = (c.text_width(&reset_label, 11.5, false) + 24.0).max(64.0);
                    let apply_w =
                        (c.text_width(&apply_label, 11.5, true) + 15.0 + 24.0).max(64.0);
                    let btn_gap = 8.0;
                    let total = reset_w + btn_gap + apply_w;
                    let y = c.y + 4.0;
                    let mut x = c.left + (c.width - total).max(0.0);
                    let (reset_drawn, h) = c.button(
                        x,
                        y,
                        &reset_label,
                        None,
                        ButtonStyle::Secondary,
                        Some(Action::ResetCpu),
                        false,
                    );
                    x += reset_drawn + btn_gap;
                    let payload = json!({
                        "pl1": (cpu.pl1.round() as i64).clamp(pl1_min.round() as i64, pl1_max.round() as i64),
                        "pl2": (cpu.pl2.round() as i64).clamp(pl2_min.round() as i64, pl2_max.round() as i64),
                        "tau": (cpu.tau.round() as i64).clamp(tau_min.round() as i64, tau_max.round() as i64),
                        "tcc": (cpu.tcc.round() as i64).clamp(tcc_min.round() as i64, tcc_max.round() as i64),
                    });
                    c.button(
                        x,
                        y,
                        &apply_label,
                        Some("check"),
                        ButtonStyle::Primary,
                        Some(cmd_action(cmd::POWER_SET_CPU_LIMITS, payload, "cpu")),
                        false,
                    );
                    c.y = y + h + 10.0;
                    c.status_line("cpu");
                });
            }
        },
    );

    let (right_cmds, right_hits, right_bottom) = region(
        gfx,
        theme,
        lang,
        "power",
        statuses,
        right_x,
        top,
        right_w,
        mouse,
        |b| {
            if cap_gpu {
                b.card(|c| {
                    let title = c.t("power.gpu.title");
                    let badge = c.t("power.gpu.rebootBadge");
                    c.card_head_with_badge("gpu", "purple", &title, Some((&badge, "orange")));
                    let target = if gpu_pending.is_empty() {
                        gpu_mode.clone()
                    } else {
                        gpu_pending.clone()
                    };
                    let mut options = Vec::new();
                    for mode in GPU_MODES {
                        let label = c.t(&format!("gpu.{mode}"));
                        options.push(seg(
                            &label,
                            target.as_str() == mode,
                            Some(cmd_action(cmd::POWER_SET_GPU_MODE, json!(mode), "gpu")),
                        ));
                    }
                    c.segmented(&options, false);
                    let hint = if gpu_pending.is_empty() {
                        c.t(&format!("power.gpu.note.{gpu_mode}"))
                    } else {
                        let pending_label = c.t(&format!("gpu.{gpu_pending}"));
                        let current_label = c.t(&format!("gpu.{gpu_mode}"));
                        c.tf(
                            "power.gpu.pending",
                            &[("pending", pending_label), ("current", current_label)],
                        )
                    };
                    c.hint_box(&hint, false);
                    c.status_line("gpu");
                });
            }

            if cap_fan_noise || cap_fan_level {
                b.card(|c| {
                    let title = c.t("power.fan.title");
                    let meta = c.t("power.fan.meta");
                    c.card_head("fan", "teal", &title, Some(&meta));
                    if cap_fan_noise {
                        let noise_label = c.t("power.fan.noise");
                        c.sub_label(&noise_label);
                        let mut options = Vec::new();
                        for mode in FAN_NOISE_MODES {
                            let label = c.t(&format!("fan.{mode}"));
                            options.push(seg(
                                &label,
                                fan_noise.as_str() == mode,
                                Some(cmd_action(cmd::POWER_SET_FAN_NOISE, json!(mode), "fan")),
                            ));
                        }
                        c.segmented(&options, false);
                    }
                    if cap_fan_level {
                        let level_label = c.t("power.fan.level");
                        let level_text = if fan_level == 0 {
                            c.t("common.auto")
                        } else {
                            fan_level.to_string()
                        };
                        let level_value =
                            c.tf("power.fan.levelValue", &[("level", level_text)]);
                        sub_label_pair(c, &level_label, &level_value);
                        let mut options = Vec::new();
                        let max_level = fan_level_max.clamp(1, 32);
                        for level in 0..=max_level {
                            let label = if level == 0 {
                                c.t("common.auto")
                            } else {
                                level.to_string()
                            };
                            options.push(seg(
                                &label,
                                fan_level == level,
                                Some(cmd_action(cmd::POWER_SET_FAN_LEVEL, json!(level), "fan")),
                            ));
                        }
                        c.segmented(&options, false);
                    }
                    let note = if cap_fan_noise {
                        c.t(&format!("power.fan.note.{fan_noise}"))
                    } else {
                        c.t("power.fan.note")
                    };
                    c.note(&note);
                    c.status_line("fan");
                });
            }

            if cap_oc {
                b.card(|c| {
                    let title = c.t("power.oc.title");
                    let meta = c.t("power.oc.meta");
                    c.card_head("gauge", "pink", &title, Some(&meta));
                    let enable_title = c.t("power.oc.enable");
                    let enable_desc = c.t("power.oc.enableDesc");
                    c.row_switch(
                        Some(("bolt", "pink")),
                        &enable_title,
                        Some(&enable_desc),
                        oc.enabled,
                        Some(Action::ToggleOc),
                    );
                    let core_title = c.t("power.oc.core");
                    let core_desc = c.t("power.oc.coreDesc");
                    let mem_title = c.t("power.oc.mem");
                    let mem_desc = c.t("power.oc.memDesc");
                    c.slider(
                        SliderId::OcCore,
                        &core_title,
                        Some(&core_desc),
                        oc.core,
                        0.0,
                        200.0,
                        5.0,
                        "MHz",
                        "+",
                        "pink",
                    );
                    c.slider(
                        SliderId::OcMem,
                        &mem_title,
                        Some(&mem_desc),
                        oc.memory,
                        0.0,
                        400.0,
                        10.0,
                        "MHz",
                        "+",
                        "purple",
                    );
                    let note = c.t("power.oc.note");
                    c.note(&note);
                    let apply_label = c.t("power.oc.apply");
                    let apply_w =
                        (c.text_width(&apply_label, 11.5, true) + 15.0 + 24.0).max(64.0);
                    let y = c.y + 4.0;
                    let x = c.left + (c.width - apply_w).max(0.0);
                    let payload = json!({
                        "enabled": oc.enabled,
                        "core": (oc.core.round() as i64).clamp(0, 200),
                        "memory": (oc.memory.round() as i64).clamp(0, 400),
                    });
                    let (_, h) = c.button(
                        x,
                        y,
                        &apply_label,
                        Some("check"),
                        ButtonStyle::Primary,
                        Some(cmd_action(
                            cmd::POWER_SET_GPU_OVERCLOCK,
                            payload,
                            "oc",
                        )),
                        false,
                    );
                    c.y = y + h + 10.0;
                    c.status_line("oc");
                });
            }

            if cap_winpow {
                b.card(|c| {
                    let title = c.t("power.winpower.title");
                    let meta = c.t("power.winpower.meta");
                    c.card_head("plug", "orange", &title, Some(&meta));
                    let mut options = Vec::new();
                    for mode in WINDOWS_POWER_MODES {
                        let label = c.t(&format!("winpower.{mode}"));
                        options.push(seg(
                            &label,
                            win_power.as_str() == mode,
                            Some(cmd_action(
                                cmd::POWER_SET_WINDOWS_POWER_MODE,
                                json!(mode),
                                "winpower",
                            )),
                        ));
                    }
                    c.segmented(&options, false);
                    let auto_title = c.t("power.winpower.auto");
                    let auto_desc = c.t("power.winpower.autoDesc");
                    let toggle = json!({
                        "enabled": !auto_switch,
                        "batteryMode": power_battery.as_str(),
                        "acMode": power_ac.as_str(),
                    });
                    c.row_switch(
                        None,
                        &auto_title,
                        Some(&auto_desc),
                        auto_switch,
                        Some(cmd_action(
                            cmd::POWER_SET_POWER_AUTO_SWITCH,
                            toggle,
                            "winpower",
                        )),
                    );
                    if auto_switch {
                        let battery_label = c.t("power.winpower.onBattery");
                        c.sub_label(&battery_label);
                        let mut battery_options = Vec::new();
                        for mode in WINDOWS_POWER_MODES {
                            let label = c.t(&format!("winpower.{mode}"));
                            let payload = json!({
                                "enabled": true,
                                "batteryMode": mode,
                                "acMode": power_ac.as_str(),
                            });
                            battery_options.push(seg(
                                &label,
                                power_battery.as_str() == mode,
                                Some(cmd_action(
                                    cmd::POWER_SET_POWER_AUTO_SWITCH,
                                    payload,
                                    "winpower",
                                )),
                            ));
                        }
                        c.segmented(&battery_options, false);
                        let ac_label = c.t("power.winpower.onAc");
                        c.sub_label(&ac_label);
                        let mut ac_options = Vec::new();
                        for mode in WINDOWS_POWER_MODES {
                            let label = c.t(&format!("winpower.{mode}"));
                            let payload = json!({
                                "enabled": true,
                                "batteryMode": power_battery.as_str(),
                                "acMode": mode,
                            });
                            ac_options.push(seg(
                                &label,
                                power_ac.as_str() == mode,
                                Some(cmd_action(
                                    cmd::POWER_SET_POWER_AUTO_SWITCH,
                                    payload,
                                    "winpower",
                                )),
                            ));
                        }
                        c.segmented(&ac_options, false);
                    }
                    c.status_line("winpower");
                });
            }

            if cap_alerts {
                b.card(|c| {
                    let title = c.t("power.alerts.title");
                    c.card_head("bell", "orange", &title, None);
                    let low_battery_title = c.t("power.alerts.lowBattery");
                    let low_battery_desc = c.t("power.alerts.lowBatteryDesc");
                    let low_battery_payload = json!({
                        "lowBattery": !alert_low_battery,
                        "lowBatteryThreshold": alert_threshold,
                        "lowCharger": alert_low_charger,
                    });
                    c.row_switch(
                        None,
                        &low_battery_title,
                        Some(&low_battery_desc),
                        alert_low_battery,
                        Some(cmd_action(
                            cmd::POWER_SET_ALERTS,
                            low_battery_payload,
                            "alerts",
                        )),
                    );
                    let threshold_label = c.t("power.alerts.threshold");
                    c.sub_label(&threshold_label);
                    let mut options = Vec::new();
                    for threshold in ALERT_THRESHOLDS {
                        let label = format!("{threshold}%");
                        let payload = json!({
                            "lowBattery": alert_low_battery,
                            "lowBatteryThreshold": threshold,
                            "lowCharger": alert_low_charger,
                        });
                        options.push(seg(
                            &label,
                            alert_threshold == threshold,
                            Some(cmd_action(cmd::POWER_SET_ALERTS, payload, "alerts")),
                        ));
                    }
                    c.segmented(&options, false);
                    let low_charger_title = c.t("power.alerts.lowCharger");
                    let low_charger_desc = c.t("power.alerts.lowChargerDesc");
                    let low_charger_payload = json!({
                        "lowBattery": alert_low_battery,
                        "lowBatteryThreshold": alert_threshold,
                        "lowCharger": !alert_low_charger,
                    });
                    c.row_switch(
                        None,
                        &low_charger_title,
                        Some(&low_charger_desc),
                        alert_low_charger,
                        Some(cmd_action(
                            cmd::POWER_SET_ALERTS,
                            low_charger_payload,
                            "alerts",
                        )),
                    );
                    let note = c.t("power.alerts.note");
                    c.note(&note);
                    c.status_line("alerts");
                });
            }

            if cap_lid {
                b.card(|c| {
                    let title = c.t("power.lid.title");
                    c.card_head("window", "orange", &title, None);
                    let switch_title = c.t("power.lid.switch");
                    let desc = c.t("power.lid.desc");
                    c.row_switch(
                        Some(("laptop", "orange")),
                        &switch_title,
                        Some(&desc),
                        lid_on,
                        Some(cmd_action(
                            cmd::POWER_SET_LID_OPEN_POWER_ON,
                            json!(!lid_on),
                            "lid",
                        )),
                    );
                    c.status_line("lid");
                });
            }
        },
    );

    cmds.extend(right_cmds);
    hits.extend(right_hits);
    (cmds, hits, left_bottom.max(right_bottom))
}

//! Display & eye care page: refresh rate, keep-awake, external brightness,
//! colour modes, eye comfort and screen modes.

use serde_json::{json, Value};

use crate::native::gfx::{rgb, Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::{tr, trf, Lang};
use crate::native::theme::Theme;
use crate::native::widgets::{
    Action, Builder, ButtonStyle, ChoiceTile, Hit, SegOption, SliderId, StatusMap, TimeField,
};

use super::{
    caps, cmd, cmd_action, cmd_confirm, confirm, region, sbool, seg, sf64, si64, sstr, value_at,
    Drafts,
};

fn int_array(value: &Value, path: &[&str]) -> Vec<i64> {
    value_at(value, path)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.as_i64()
                        .or_else(|| item.as_f64().map(|number| number.round() as i64))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn string_array(value: &Value, path: &[&str]) -> Vec<String> {
    value_at(value, path)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn keep_awake_label(lang: Lang, minutes: i64) -> String {
    if minutes <= 0 {
        return tr(lang, "common.forever");
    }
    if minutes % 60 == 0 {
        return trf(lang, "common.hours", &[("n", (minutes / 60).to_string())]);
    }
    trf(lang, "common.minutes", &[("n", minutes.to_string())])
}

fn color_swatch(id: &str) -> Option<u32> {
    Some(match id {
        "native" => rgb(100, 116, 139),
        "srgb" => rgb(37, 99, 235),
        "p3" => rgb(236, 72, 153),
        "cinema_d65" => rgb(180, 83, 9),
        "cinema_dci" => rgb(251, 146, 60),
        "graphic_design" => rgb(20, 184, 166),
        "hdtv" => rgb(29, 78, 216),
        "sdtv" => rgb(124, 58, 237),
        "sdtv_9300" => rgb(15, 118, 110),
        "sdtv_pal" => rgb(185, 28, 28),
        "photo_print" => rgb(5, 150, 105),
        "game_pro" => rgb(220, 38, 38),
        "magic_p3" => rgb(168, 85, 247),
        "magic_vivid" => rgb(244, 63, 94),
        _ => return None,
    })
}

fn info_row(b: &mut Builder<'_>, icon: &str, color: &str, title: &str, sub: &str) {
    let y = b.y;
    let left = b.left;
    let width = b.width;
    let text_x = left + 38.0;
    let text_w = (width - 38.0).max(60.0);
    let title_h = b.measure(title, 12.0, true, text_w).1;
    let sub_h = b.measure(sub, 10.5, false, text_w).1;
    let content_h = title_h + 1.0 + sub_h;
    let row_h = content_h.max(28.0) + 10.0;
    let tile_y = y + (row_h - 28.0) / 2.0;
    let (fg, bg) = b.theme.tint(color);
    let text_color = b.theme.text;
    let muted = b.theme.muted;
    b.rect(Rect::new(left + 2.0, tile_y, 28.0, 28.0), 6.0, Some(bg), None);
    b.icon(Rect::new(left + 2.0, tile_y, 28.0, 28.0), icon, 13.0, fg, TextAlign::Center);
    let ty = y + (row_h - content_h) / 2.0;
    b.text(
        Rect::new(text_x, ty, text_w, title_h),
        title,
        12.0,
        text_color,
        true,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    b.text(
        Rect::new(text_x, ty + title_h + 1.0, text_w, sub_h + 1.0),
        sub,
        10.5,
        muted,
        false,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    b.y = y + row_h + 4.0;
}

fn refresh_card(b: &mut Builder<'_>, state: &Value) {
    let current = si64(state, &["display", "currentRate"]);
    let rates = int_array(state, &["display", "supportedRates"]);
    let refresh_auto = sbool(state, &["display", "refreshAuto"]);
    let battery_rate = si64(state, &["display", "batteryRate"]);
    let ac_rate = si64(state, &["display", "acRate"]);
    let skip_fullscreen = sbool(state, &["display", "skipFullscreen"]);
    let charging = sbool(state, &["device", "batteryCharging"]);
    let refresh_rate_auto = caps(state, "refreshRateAuto");

    b.card(|c| {
        let title = c.t("display.refresh.title");
        let meta_key = if charging {
            "display.refresh.metaAc"
        } else {
            "display.refresh.metaBattery"
        };
        let meta = c.t(meta_key);
        c.card_head("rotate", "blue", &title, Some(&meta));

        let y = c.y;
        let left = c.left;
        let width = c.width;
        let row_h = 34.0;
        let rate_text = current.to_string();
        let rate_w = c.text_width(&rate_text, 24.0, true);
        let blue = c.theme.blue;
        let sub_color = c.theme.sub;
        let muted = c.theme.muted;
        c.text(
            Rect::new(left, y, rate_w + 8.0, row_h),
            &rate_text,
            24.0,
            blue,
            true,
            TextAlign::Left,
            TextVAlign::Middle,
            false,
        );
        c.text(
            Rect::new(left + rate_w + 4.0, y, 28.0, row_h),
            "Hz",
            12.0,
            sub_color,
            true,
            TextAlign::Left,
            TextVAlign::Middle,
            false,
        );
        let display_w = si64(state, &["display", "width"]);
        let display_h = si64(state, &["display", "height"]);
        let bit_depth = si64(state, &["display", "bitDepth"]);
        let resolution = c.tf(
            "display.resolution",
            &[
                ("w", display_w.to_string()),
                ("h", display_h.to_string()),
                ("bits", bit_depth.to_string()),
            ],
        );
        let res_w = c.text_width(&resolution, 11.0, false);
        let res_x = (left + width - res_w).max(left + rate_w + 44.0);
        c.text(
            Rect::new(res_x, y, (left + width - res_x).max(20.0), row_h),
            &resolution,
            11.0,
            muted,
            false,
            TextAlign::Right,
            TextVAlign::Middle,
            false,
        );
        c.y = y + row_h + 6.0;

        let rate_options: Vec<SegOption> = rates
            .iter()
            .map(|rate| {
                seg(
                    &format!("{rate} Hz"),
                    current == *rate,
                    Some(cmd_action(
                        cmd::DISPLAY_SET_REFRESH_RATE,
                        json!(*rate),
                        "refresh",
                    )),
                )
            })
            .collect();
        c.segmented(&rate_options, true);

        if refresh_rate_auto {
        let auto_title = c.t("display.refresh.auto");
        let auto_desc = c.t("display.refresh.autoDesc");
        c.row_switch(
            None,
            &auto_title,
            Some(&auto_desc),
            refresh_auto,
            Some(cmd_action(
                cmd::DISPLAY_SET_REFRESH_RULES,
                json!({
                    "auto": !refresh_auto,
                    "batteryRate": battery_rate,
                    "acRate": ac_rate,
                    "skipFullscreen": skip_fullscreen
                }),
                "refresh",
            )),
        );

        if refresh_auto {
            let battery_label = c.t("display.refresh.onBattery");
            c.sub_label(&battery_label);
            let battery_options: Vec<SegOption> = rates
                .iter()
                .map(|rate| {
                    seg(
                        &format!("{rate} Hz"),
                        battery_rate == *rate,
                        Some(cmd_action(
                            cmd::DISPLAY_SET_REFRESH_RULES,
                            json!({
                                "auto": true,
                                "batteryRate": *rate,
                                "acRate": ac_rate,
                                "skipFullscreen": skip_fullscreen
                            }),
                            "refresh",
                        )),
                    )
                })
                .collect();
            c.segmented(&battery_options, true);

            let ac_label = c.t("display.refresh.onAc");
            c.sub_label(&ac_label);
            let ac_options: Vec<SegOption> = rates
                .iter()
                .map(|rate| {
                    seg(
                        &format!("{rate} Hz"),
                        ac_rate == *rate,
                        Some(cmd_action(
                            cmd::DISPLAY_SET_REFRESH_RULES,
                            json!({
                                "auto": true,
                                "batteryRate": battery_rate,
                                "acRate": *rate,
                                "skipFullscreen": skip_fullscreen
                            }),
                            "refresh",
                        )),
                    )
                })
                .collect();
            c.segmented(&ac_options, true);

            let skip_title = c.t("display.refresh.skipFullscreen");
            let skip_desc = c.t("display.refresh.skipFullscreenDesc");
            c.row_switch(
                None,
                &skip_title,
                Some(&skip_desc),
                skip_fullscreen,
                Some(cmd_action(
                    cmd::DISPLAY_SET_REFRESH_RULES,
                    json!({
                        "auto": refresh_auto,
                        "batteryRate": battery_rate,
                        "acRate": ac_rate,
                        "skipFullscreen": !skip_fullscreen
                    }),
                    "refresh",
                )),
            );
        }
        }

        let note = c.t("display.refresh.note");
        c.note(&note);
        c.status_line("refresh");
    });
}

fn keep_awake_card(b: &mut Builder<'_>, state: &Value) {
    let enabled = sbool(state, &["display", "keepAwake", "enabled"]);
    let minutes = si64(state, &["display", "keepAwake", "minutes"]);
    let stop_on_unplug = sbool(state, &["display", "keepAwake", "stopOnUnplug"]);

    b.card(|c| {
        let title = c.t("display.keepawake.title");
        c.card_head("awake", "teal", &title, None);
        let row_title = c.t("display.keepawake.title");
        let row_desc = c.t("display.keepawake.desc");
        c.row_switch(
            None,
            &row_title,
            Some(&row_desc),
            enabled,
            Some(cmd_action(
                cmd::DISPLAY_SET_KEEP_AWAKE,
                json!({
                    "enabled": !enabled,
                    "minutes": minutes,
                    "stopOnUnplug": stop_on_unplug
                }),
                "awake",
            )),
        );

        let duration = c.t("display.keepawake.duration");
        c.sub_label(&duration);
        let lang = c.lang;
        let options: Vec<SegOption> = [15_i64, 30, 60, 120, 0]
            .into_iter()
            .map(|value| {
                seg(
                    &keep_awake_label(lang, value),
                    minutes == value,
                    Some(cmd_action(
                        cmd::DISPLAY_SET_KEEP_AWAKE,
                        json!({
                            "enabled": enabled,
                            "minutes": value,
                            "stopOnUnplug": stop_on_unplug
                        }),
                        "awake",
                    )),
                )
            })
            .collect();
        c.segmented(&options, true);

        let stop_title = c.t("display.keepawake.stopUnplug");
        let stop_desc = c.t("display.keepawake.stopUnplugDesc");
        c.row_switch(
            None,
            &stop_title,
            Some(&stop_desc),
            stop_on_unplug,
            Some(cmd_action(
                cmd::DISPLAY_SET_KEEP_AWAKE,
                json!({
                    "enabled": enabled,
                    "minutes": minutes,
                    "stopOnUnplug": !stop_on_unplug
                }),
                "awake",
            )),
        );

        let note = c.t("display.keepawake.note");
        c.note(&note);
        c.status_line("awake");
    });
}

fn external_card(b: &mut Builder<'_>, state: &Value, drafts: &Drafts) {
    let monitors: Vec<&Value> = value_at(state, &["display", "externalMonitors"])
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    let connections: Vec<String> = monitors
        .iter()
        .map(|monitor| sstr(*monitor, &["connection"]))
        .filter(|text| !text.is_empty())
        .collect();
    let meta = if connections.is_empty() {
        None
    } else {
        Some(connections.join(" · "))
    };
    let external_sync = sbool(state, &["display", "externalSync"]);

    b.card(|c| {
        let title = c.t("display.external.title");
        c.card_head("display", "purple", &title, meta.as_deref());
        if monitors.is_empty() {
            let empty = c.t("display.external.empty");
            c.empty(&empty);
        } else {
            for (index, monitor) in monitors.iter().enumerate() {
                let raw_name = sstr(*monitor, &["name"]);
                let monitor_name = if raw_name.is_empty() {
                    sstr(*monitor, &["id"])
                } else {
                    raw_name
                };
                let resolution = sstr(*monitor, &["resolution"]);
                let rate = si64(*monitor, &["rate"]).to_string();
                let connection = sstr(*monitor, &["connection"]);
                let sub = c.tf(
                    "display.external.rate",
                    &[
                        ("res", resolution),
                        ("rate", rate),
                        ("conn", connection),
                    ],
                );
                info_row(c, "display", "purple", &monitor_name, &sub);
                let brightness = drafts
                    .ext_brightness
                    .get(&index)
                    .copied()
                    .unwrap_or_else(|| sf64(*monitor, &["brightness"]) as f32);
                let label = c.t("display.external.brightness");
                c.slider(
                    SliderId::ExtBrightness(index),
                    &label,
                    None,
                    brightness,
                    0.0,
                    100.0,
                    1.0,
                    "%",
                    "",
                    "orange",
                );
            }
        }

        let sync_title = c.t("display.external.sync");
        let sync_desc = c.t("display.external.syncDesc");
        c.row_switch(
            None,
            &sync_title,
            Some(&sync_desc),
            external_sync,
            Some(cmd_action(
                cmd::DISPLAY_SET_EXTERNAL_SYNC,
                json!(!external_sync),
                "external",
            )),
        );
        let note = c.t("display.external.note");
        c.note(&note);
        c.status_line("external");
    });
}

fn color_card(b: &mut Builder<'_>, state: &Value) {
    let available = string_array(state, &["display", "colorModesAvailable"]);
    let current = sstr(state, &["display", "colorMode"]);
    let missing = sbool(state, &["display", "colorProfileMissing"]);

    b.card(|c| {
        let title = c.t("color.title");
        let meta = c.t("color.meta");
        c.card_head("palette", "pink", &title, Some(&meta));
        let lang = c.lang;
        let tiles: Vec<ChoiceTile> = available
            .iter()
            .filter_map(|id| {
                let swatch = color_swatch(id)?;
                Some(ChoiceTile {
                    title: tr(lang, &format!("color.{id}.name")),
                    desc: tr(lang, &format!("color.{id}.desc")),
                    icon: "",
                    color: "pink",
                    selected: current == id.as_str(),
                    action: cmd_action(cmd::DISPLAY_SET_COLOR_MODE, json!(id.as_str()), "color"),
                    swatch: Some(swatch),
                })
            })
            .collect();
        c.choice_tiles(3, &tiles);

        c.y += 2.0;
        c.divider();
        c.y += 6.0;
        let profile_title = c.t("color.profile.title");
        let profile_status = c.t(if missing {
            "color.profile.missing"
        } else {
            "color.profile.ok"
        });
        let restore = c.t("color.profile.restore");
        let tone = if missing { "red" } else { "green" };
        let style = if missing {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        };
        let action = cmd_confirm(
            cmd::DISPLAY_RESTORE_COLOR_PROFILE,
            Value::Null,
            "color",
            confirm(
                c.lang,
                "color.confirmTitle",
                "color.confirmBody",
                "color.profile.restore",
                false,
            ),
        );
        c.row_button(
            Some(("shield", tone)),
            &profile_title,
            Some(&profile_status),
            &restore,
            style,
            action,
            false,
        );

        let note = c.t("color.note");
        c.note(&note);
        c.status_line("color");
    });
}

fn eye_card(b: &mut Builder<'_>, state: &Value, drafts: &Drafts) {
    let enabled = sbool(state, &["display", "eyeCare", "enabled"]);
    let preset = sstr(state, &["display", "eyeCare", "preset"]);
    let temperature = sf64(state, &["display", "eyeCare", "temperature"]) as f32;
    let natural_light = sbool(state, &["display", "eyeCare", "naturalLight"]);
    let schedule_mode = sstr(state, &["display", "eyeCare", "schedule", "mode"]);
    let schedule_start = sstr(state, &["display", "eyeCare", "schedule", "start"]);
    let schedule_end = sstr(state, &["display", "eyeCare", "schedule", "end"]);
    let hdr = sbool(state, &["display", "hdrEnabled"]);
    let natural_cap = caps(state, "naturalLight");
    let schedule_cap = caps(state, "eyeCareSchedule");
    let temp_value = drafts.eye_temp.unwrap_or(temperature);

    b.card(|c| {
        let title = c.t("display.eye.title");
        c.card_head("eye", "teal", &title, None);

        let enable_title = c.t("display.eye.enable");
        c.row_switch(
            None,
            &enable_title,
            None,
            enabled,
            Some(cmd_action(cmd::EYECARE_SET_ENABLED, json!(!enabled), "eye")),
        );
        if hdr {
            let notice = c.t("display.eye.hdrNotice");
            c.hint_box(&notice, true);
        }

        let preset_label = c.t("display.eye.preset");
        c.sub_label(&preset_label);
        let lang = c.lang;
        let preset_options: Vec<SegOption> = ["Cool", "Standard", "Warm"]
            .into_iter()
            .map(|value| {
                let label = tr(lang, &format!("display.eye.preset.{value}"));
                seg(
                    &label,
                    preset == value,
                    Some(cmd_action(
                        cmd::EYECARE_SET_PRESET,
                        json!(value),
                        "eye",
                    )),
                )
            })
            .collect();
        c.segmented(&preset_options, true);

        let temp_label = c.t("display.eye.temperature");
        let temp_desc = c.t("display.eye.temperatureDesc");
        c.slider(
            SliderId::EyeTemp,
            &temp_label,
            Some(&temp_desc),
            temp_value,
            0.0,
            100.0,
            1.0,
            "%",
            "",
            "teal",
        );

        if natural_cap {
            let natural_title = c.t("display.eye.natural");
            let natural_desc = c.t("display.eye.naturalDesc");
            c.row_switch(
                None,
                &natural_title,
                Some(&natural_desc),
                natural_light,
                Some(cmd_action(
                    cmd::EYECARE_SET_NATURAL_LIGHT,
                    json!(!natural_light),
                    "eye",
                )),
            );
        }

        if schedule_cap {
            let schedule_label = c.t("display.eye.schedule");
            c.sub_label(&schedule_label);
            let schedule_options: Vec<SegOption> = ["off", "sun", "custom"]
                .into_iter()
                .map(|mode| {
                    let label = tr(lang, &format!("display.eye.schedule.{mode}"));
                    seg(
                        &label,
                        schedule_mode == mode,
                        Some(cmd_action(
                            cmd::EYECARE_SET_SCHEDULE,
                            json!({
                                "mode": mode,
                                "start": &schedule_start,
                                "end": &schedule_end
                            }),
                            "eye",
                        )),
                    )
                })
                .collect();
            c.segmented(&schedule_options, true);

            if schedule_mode == "custom" {
                let left = c.left;
                let width = c.width;
                let y = c.y;
                let gap = 10.0;
                let col_w = ((width - gap) / 2.0).max(60.0);
                let label_h = 16.0;
                let start_label = c.t("display.eye.start");
                let end_label = c.t("display.eye.end");
                let muted = c.theme.muted;
                c.text(
                    Rect::new(left, y, col_w, label_h),
                    &start_label,
                    10.5,
                    muted,
                    false,
                    TextAlign::Left,
                    TextVAlign::Top,
                    false,
                );
                c.text(
                    Rect::new(left + col_w + gap, y, col_w, label_h),
                    &end_label,
                    10.5,
                    muted,
                    false,
                    TextAlign::Left,
                    TextVAlign::Top,
                    false,
                );
                c.combo(
                    left,
                    y + label_h,
                    col_w,
                    &schedule_start,
                    Action::TimeSelect(TimeField::EyeStart),
                    false,
                );
                c.combo(
                    left + col_w + gap,
                    y + label_h,
                    col_w,
                    &schedule_end,
                    Action::TimeSelect(TimeField::EyeEnd),
                    false,
                );
                c.y = y + label_h + 28.0 + 8.0;
            }
        }

        let note = c.t("display.eye.note");
        c.note(&note);
        c.status_line("eye");
    });
}

fn screen_mode_card(b: &mut Builder<'_>, state: &Value) {
    let current = sstr(state, &["display", "screenMode"]);

    b.card(|c| {
        let title = c.t("display.screenmode.title");
        c.card_head("book", "teal", &title, None);
        let lang = c.lang;
        let tiles: Vec<ChoiceTile> = [
            ("Off", "display", "blue"),
            ("Ebook", "book", "teal"),
            ("Comfort", "comfort", "orange"),
        ]
        .into_iter()
        .map(|(value, icon, color)| ChoiceTile {
            title: tr(lang, &format!("screenmode.{value}")),
            desc: tr(lang, &format!("screenmode.{value}.desc")),
            icon,
            color,
            selected: current == value,
            action: cmd_action(cmd::EYECARE_SET_SCREEN_MODE, json!(value), "screenmode"),
            swatch: None,
        })
        .collect();
        c.choice_tiles(3, &tiles);
        let note = c.t("display.screenmode.note");
        c.note(&note);
        c.status_line("screenmode");
    });
}

#[allow(clippy::too_many_arguments)]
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
    let gap = 16.0;
    let left_w = (width - gap) * 1.06 / 2.0;
    let right_w = (width - gap - left_w).max(0.0);
    let right_x = left + left_w + gap;

    let (mut cmds, mut hits, left_bottom) = region(
        gfx,
        theme,
        lang,
        "display",
        statuses,
        left,
        top,
        left_w,
        mouse,
        |b| {
            if caps(state, "refreshRate") {
                refresh_card(b, state);
            }
            if caps(state, "keepAwake") {
                keep_awake_card(b, state);
            }
            if caps(state, "externalBrightness") {
                external_card(b, state, drafts);
            }
        },
    );
    let (right_cmds, right_hits, right_bottom) = region(
        gfx,
        theme,
        lang,
        "display",
        statuses,
        right_x,
        top,
        right_w,
        mouse,
        |b| {
            if caps(state, "colorModes") {
                color_card(b, state);
            }
            if caps(state, "eyeCare") {
                eye_card(b, state, drafts);
            }
            if caps(state, "screenModes") {
                screen_mode_card(b, state);
            }
        },
    );
    cmds.extend(right_cmds);
    hits.extend(right_hits);
    (cmds, hits, left_bottom.max(right_bottom))
}

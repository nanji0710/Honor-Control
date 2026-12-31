//! Keyboard, backlight and touch input page for the native panel.

#![allow(clippy::too_many_arguments)]

use serde_json::{json, Value};

use crate::native::gfx::{Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::Lang;
use crate::native::pages::{
    caps, cmd, cmd_action, region, sbool, seg, sstr, sstr_or, value_at, StatusMap,
};
use crate::native::theme::Theme;
use crate::native::widgets::{Action, Builder, ChoiceTile, Hit, TimeField};

const BACKLIGHT_LEVELS: [&str; 3] = ["Off", "Low", "High"];
const TIMEOUT_CHOICES: [i32; 5] = [15, 30, 60, 120, 300];
const FN_MODES: [&str; 2] = ["Multimedia", "FunctionKeys"];
const WIN_KEY_MODES: [(&str, &str, &str); 3] = [
    ("Normal", "check", "green"),
    ("BlockStandalone", "lock", "orange"),
    ("BlockAll", "close", "red"),
];
const HOTKEY_KEYS: [&str; 6] = ["F7", "F8", "F10", "F12", "FnR", "Yoyo"];

fn default_hotkey_action(key: &str) -> &'static str {
    match key {
        "F7" => "MicMute",
        "F8" => "Camera",
        "F10" => "ControlPanel",
        "F12" => "Screenshot",
        "FnR" => "RefreshRate",
        "Yoyo" => "ControlPanel",
        _ => "None",
    }
}

fn int_at(state: &Value, path: &[&str], fallback: i64) -> i64 {
    value_at(state, path)
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_f64().map(|number| number.round() as i64))
        })
        .unwrap_or(fallback)
}

fn hotkey_row(
    b: &mut Builder<'_>,
    key_label: &str,
    title: &str,
    action_label: &str,
    action: Action,
) {
    let y = b.y;
    let chip_w = (b.text_width(key_label, 10.5, true) + 16.0).max(38.0);
    let chip_h = 26.0;
    let gap = 8.0;
    let combo_w = if b.width >= 340.0 { 150.0 } else { b.width * 0.42 };
    let combo_w = combo_w.min((b.width - chip_w - gap * 2.0).max(60.0));
    let title_w = (b.width - chip_w - combo_w - gap * 2.0).max(40.0);
    let title_h = b.measure(title, 12.0, true, title_w).1.max(16.0);
    let row_h = title_h.max(chip_h).max(28.0) + 10.0;
    let chip_y = y + (row_h - chip_h) / 2.0;
    let chip_bg = b.theme.segmented_bg;
    let border = b.theme.stroke;
    b.rect(
        Rect::new(b.left, chip_y, chip_w, chip_h),
        6.0,
        Some(chip_bg),
        Some((border, 1.0)),
    );
    b.text(
        Rect::new(b.left, chip_y, chip_w, chip_h),
        key_label,
        10.5,
        b.theme.sub,
        true,
        TextAlign::Center,
        TextVAlign::Middle,
        false,
    );
    let title_x = b.left + chip_w + gap;
    let title_y = y + (row_h - title_h) / 2.0;
    b.text(
        Rect::new(title_x, title_y, title_w, title_h),
        title,
        12.0,
        b.theme.text,
        true,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    let combo_x = b.left + b.width - combo_w;
    let combo_y = y + (row_h - 28.0) / 2.0;
    b.combo(combo_x, combo_y, combo_w, action_label, action, false);
    b.y = y + row_h + 4.0;
}

pub fn build(
    gfx: &mut Gfx,
    theme: &Theme,
    lang: Lang,
    state: &Value,
    statuses: &StatusMap,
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

    let backlight_level = sstr_or(state, &["device", "backlightLevel"], "Off");
    let backlight_timeout = int_at(state, &["device", "backlightTimeoutSec"], 60) as i32;
    let sched_enabled = sbool(state, &["device", "backlightSchedule", "enabled"]);
    let sched_start = sstr_or(state, &["device", "backlightSchedule", "start"], "18:00");
    let sched_end = sstr_or(state, &["device", "backlightSchedule", "end"], "06:00");
    let sched_level = sstr_or(state, &["device", "backlightSchedule", "level"], "Low");
    let fn_lock = sstr_or(state, &["device", "fnLock"], "Multimedia");
    let win_key_lock = sstr_or(state, &["device", "winKeyLock"], "Normal");
    let ctrl_win_toggle = sbool(state, &["device", "ctrlWinToggle"]);
    let touchpad_generation = sstr_or(state, &["device", "touchpad", "generation"], "legacy");
    let pressure = sstr_or(state, &["device", "touchpad", "pressure"], "High");
    let haptics = sstr_or(state, &["device", "touchpad", "haptics"], "Medium");
    let gesture_brightness = sbool(state, &["device", "touchpad", "gestures", "brightness"]);
    let gesture_volume = sbool(state, &["device", "touchpad", "gestures", "volume"]);
    let gesture_control_center =
        sbool(state, &["device", "touchpad", "gestures", "controlCenter"]);
    let gesture_window_corners =
        sbool(state, &["device", "touchpad", "gestures", "windowCorners"]);
    let touchscreen_on = sbool(state, &["device", "touchscreen"]);

    let mut hotkeys: Vec<(&'static str, String)> = Vec::new();
    for key in HOTKEY_KEYS {
        let stored = sstr(state, &["device", "hotkeys", key]);
        let action = if stored.is_empty() {
            default_hotkey_action(key).to_string()
        } else {
            stored
        };
        hotkeys.push((key, action));
    }

    let cap_backlight = caps(state, "backlight");
    let cap_backlight_timeout = caps(state, "backlightTimeout");
    let cap_backlight_schedule = caps(state, "backlightSchedule");
    let cap_fn_lock = caps(state, "fnLock");
    let cap_hotkeys = caps(state, "hotkeys");
    let cap_winkey = caps(state, "winKeyLock");
    let cap_touchpad = caps(state, "touchpad");
    let cap_force_pad = caps(state, "forcePad");
    let cap_touchscreen = caps(state, "touchscreen");
    let gesture_supported = [
        caps(state, "gestureBrightness"),
        caps(state, "gestureVolume"),
        caps(state, "gestureControlCenter"),
        caps(state, "gestureWindowCorners"),
    ];
    let any_gesture = gesture_supported.iter().any(|&supported| supported);

    let (mut cmds, mut hits, left_bottom) = region(
        gfx,
        theme,
        lang,
        "keyboard",
        statuses,
        left,
        top,
        left_w,
        mouse,
        |b| {
            if cap_fn_lock || cap_hotkeys {
                b.card(|c| {
                    let title = c.t("keyboard.fn.title");
                    let meta = c.t("keyboard.fn.meta");
                    c.card_head("sync", "blue", &title, Some(&meta));
                    if cap_fn_lock {
                        let mut options = Vec::new();
                        for mode in FN_MODES {
                            let label = c.t(&format!("fnlock.{mode}"));
                            options.push(seg(
                                &label,
                                fn_lock.as_str() == mode,
                                Some(cmd_action(
                                    cmd::KEYBOARD_SET_FN_LOCK,
                                    json!(mode),
                                    "fn",
                                )),
                            ));
                        }
                        c.segmented(&options, false);
                        let note = c.t("keyboard.fn.note");
                        c.note(&note);
                    }
                    if cap_hotkeys {
                        let hotkeys_title = c.t("keyboard.hotkeys.title");
                        c.sub_label(&hotkeys_title);
                        for (key, action) in &hotkeys {
                            let key_label = c.t(&format!("hotkeys.key.{key}"));
                            let default_title = c.t(&format!("hotkeys.default.{key}"));
                            let action_label = c.t(&format!("hotkey.action.{action}"));
                            hotkey_row(
                                c,
                                &key_label,
                                &default_title,
                                &action_label,
                                Action::HotkeySelect(*key),
                            );
                        }
                        let note = c.t("keyboard.hotkeys.note");
                        c.note(&note);
                    }
                    c.status_line("fn");
                    c.status_line("hotkeys");
                });
            }

            if cap_backlight {
                b.card(|c| {
                    let title = c.t("keyboard.backlight.title");
                    let badge_text = c.t(&format!("backlight.{backlight_level}"));
                    c.card_head_with_badge(
                        "keyboard",
                        "purple",
                        &title,
                        Some((&badge_text, "purple")),
                    );
                    let level_label = c.t("keyboard.backlight.level");
                    c.sub_label(&level_label);
                    let mut level_options = Vec::new();
                    for level in BACKLIGHT_LEVELS {
                        let label = c.t(&format!("backlight.{level}"));
                        level_options.push(seg(
                            &label,
                            backlight_level.as_str() == level,
                            Some(cmd_action(
                                cmd::KEYBOARD_SET_BACKLIGHT,
                                json!(level),
                                "backlight",
                            )),
                        ));
                    }
                    c.segmented(&level_options, false);

                    if cap_backlight_timeout {
                        let timeout_label = c.t("keyboard.backlight.timeout");
                        c.sub_label(&timeout_label);
                        let mut timeouts: Vec<i32> = TIMEOUT_CHOICES.to_vec();
                        if !timeouts.contains(&backlight_timeout) {
                            timeouts.push(backlight_timeout);
                            timeouts.sort_unstable();
                        }
                        let mut timeout_options = Vec::new();
                        for seconds in timeouts {
                            let label = c.tf("common.seconds", &[("n", seconds.to_string())]);
                            timeout_options.push(seg(
                                &label,
                                backlight_timeout == seconds,
                                Some(cmd_action(
                                    cmd::KEYBOARD_SET_BACKLIGHT_TIMEOUT,
                                    json!(seconds),
                                    "backlight",
                                )),
                            ));
                        }
                        c.segmented(&timeout_options, false);
                    }

                    if cap_backlight_schedule {
                        let schedule_enable_label =
                            c.t("keyboard.backlight.scheduleEnable");
                        let toggle = json!({
                            "enabled": !sched_enabled,
                            "start": sched_start.as_str(),
                            "end": sched_end.as_str(),
                            "level": sched_level.as_str(),
                        });
                        c.row_switch(
                            None,
                            &schedule_enable_label,
                            None,
                            sched_enabled,
                            Some(cmd_action(
                                cmd::KEYBOARD_SET_BACKLIGHT_SCHEDULE,
                                toggle,
                                "backlight",
                            )),
                        );
                        let start_label = c.t("keyboard.backlight.scheduleStart");
                        let end_label = c.t("keyboard.backlight.scheduleEnd");
                        let y = c.y;
                        let half = ((c.width - 8.0) / 2.0).max(60.0);
                        let label_h = 16.0;
                        let label_color = c.theme.muted;
                        c.text(
                            Rect::new(c.left, y, half, label_h),
                            &start_label,
                            11.0,
                            label_color,
                            true,
                            TextAlign::Left,
                            TextVAlign::Top,
                            false,
                        );
                        c.text(
                            Rect::new(c.left + half + 8.0, y, half, label_h),
                            &end_label,
                            11.0,
                            label_color,
                            true,
                            TextAlign::Left,
                            TextVAlign::Top,
                            false,
                        );
                        let combo_y = y + label_h + 2.0;
                        c.combo(
                            c.left,
                            combo_y,
                            half,
                            &sched_start,
                            Action::TimeSelect(TimeField::BacklightStart),
                            !sched_enabled,
                        );
                        c.combo(
                            c.left + half + 8.0,
                            combo_y,
                            half,
                            &sched_end,
                            Action::TimeSelect(TimeField::BacklightEnd),
                            !sched_enabled,
                        );
                        c.y = combo_y + 28.0 + 8.0;

                        let schedule_level_label =
                            c.t("keyboard.backlight.scheduleLevel");
                        c.sub_label(&schedule_level_label);
                        let mut schedule_level_options = Vec::new();
                        for level in BACKLIGHT_LEVELS {
                            let label = c.t(&format!("backlight.{level}"));
                            let payload = json!({
                                "enabled": sched_enabled,
                                "start": sched_start.as_str(),
                                "end": sched_end.as_str(),
                                "level": level,
                            });
                            schedule_level_options.push(seg(
                                &label,
                                sched_level.as_str() == level,
                                Some(cmd_action(
                                    cmd::KEYBOARD_SET_BACKLIGHT_SCHEDULE,
                                    payload,
                                    "backlight",
                                )),
                            ));
                        }
                        c.segmented(&schedule_level_options, false);
                    }
                    let note = c.t("keyboard.backlight.note");
                    c.note(&note);
                    c.status_line("backlight");
                });
            }

        },
    );

    let (right_cmds, right_hits, right_bottom) = region(
        gfx,
        theme,
        lang,
        "keyboard",
        statuses,
        right_x,
        top,
        right_w,
        mouse,
        |b| {
            if cap_winkey {
                b.card(|c| {
                    let title = c.t("keyboard.winkey.title");
                    let meta = c.t("keyboard.winkey.meta");
                    c.card_head("lock", "red", &title, Some(&meta));
                    let mut tiles = Vec::new();
                    for &(mode, icon, color) in &WIN_KEY_MODES {
                        tiles.push(ChoiceTile {
                            title: c.t(&format!("winkey.{mode}")),
                            desc: c.t(&format!("winkey.{mode}.desc")),
                            icon,
                            color,
                            selected: win_key_lock.as_str() == mode,
                            action: cmd_action(
                                cmd::KEYBOARD_SET_WIN_KEY_LOCK,
                                json!(mode),
                                "winkey",
                            ),
                            swatch: None,
                        });
                    }
                    c.choice_tiles(3, &tiles);
                    let ctrl_title = c.t("keyboard.winkey.ctrlWin");
                    let ctrl_desc = c.t("keyboard.winkey.ctrlWinDesc");
                    c.row_switch(
                        None,
                        &ctrl_title,
                        Some(&ctrl_desc),
                        ctrl_win_toggle,
                        Some(cmd_action(
                            cmd::KEYBOARD_SET_CTRL_WIN_TOGGLE,
                            json!(!ctrl_win_toggle),
                            "winkey",
                        )),
                    );
                    let note = c.t("keyboard.winkey.note");
                    c.note(&note);
                    c.status_line("winkey");
                });
            }

            if cap_touchpad && any_gesture {
                b.card(|c| {
                    let title = c.t("touch.gestures.title");
                    let meta = c.t("touch.gestures.meta");
                    c.card_head("touch", "teal", &title, Some(&meta));
                    if touchpad_generation.as_str() == "new" {
                        let hint = c.t("touch.gestures.newGenNote");
                        c.hint_box(&hint, false);
                    }
                    let gestures: [(&str, &str, &str, bool, bool); 4] = [
                        ("brightness", "bright", "blue", gesture_brightness, gesture_supported[0]),
                        ("volume", "volume", "teal", gesture_volume, gesture_supported[1]),
                        (
                            "controlCenter",
                            "window",
                            "purple",
                            gesture_control_center,
                            gesture_supported[2],
                        ),
                        (
                            "windowCorners",
                            "grid",
                            "orange",
                            gesture_window_corners,
                            gesture_supported[3],
                        ),
                    ];
                    for &(key, icon, color, enabled, supported) in &gestures {
                        if !supported {
                            continue;
                        }
                        let row_title = c.t(&format!("gesture.{key}"));
                        let row_desc = c.t(&format!("gesture.{key}.desc"));
                        let payload = json!({"gesture": key, "enabled": !enabled});
                        c.row_switch(
                            Some((icon, color)),
                            &row_title,
                            Some(&row_desc),
                            enabled,
                            Some(cmd_action(
                                cmd::TOUCHPAD_SET_GESTURE,
                                payload,
                                "gestures",
                            )),
                        );
                    }
                    let note = c.t("touch.gestures.note");
                    c.note(&note);
                    c.status_line("gestures");
                });
            }

            if cap_force_pad {
                b.card(|c| {
                    let title = c.t("touch.feel.title");
                    let meta = c.t("touch.feel.meta");
                    c.card_head("touch", "pink", &title, Some(&meta));
                    let pressure_label = c.t("touch.feel.pressure");
                    c.sub_label(&pressure_label);
                    let mut pressure_options = Vec::new();
                    for level in ["Low", "High"] {
                        let label =
                            c.t(&format!("touch.feel.{}", level.to_ascii_lowercase()));
                        pressure_options.push(seg(
                            &label,
                            pressure.as_str() == level,
                            Some(cmd_action(
                                cmd::TOUCHPAD_SET_PRESSURE,
                                json!(level),
                                "feel",
                            )),
                        ));
                    }
                    c.segmented(&pressure_options, false);

                    let haptics_label = c.t("touch.feel.haptics");
                    c.sub_label(&haptics_label);
                    let mut haptics_options = Vec::new();
                    for level in ["Low", "Medium", "High"] {
                        let label =
                            c.t(&format!("touch.feel.{}", level.to_ascii_lowercase()));
                        haptics_options.push(seg(
                            &label,
                            haptics.as_str() == level,
                            Some(cmd_action(
                                cmd::TOUCHPAD_SET_HAPTICS,
                                json!(level),
                                "feel",
                            )),
                        ));
                    }
                    c.segmented(&haptics_options, false);
                    let note = c.t("touch.feel.note");
                    c.note(&note);
                    c.status_line("feel");
                });
            }

            if cap_touchscreen {
                b.card(|c| {
                    let title = c.t("touch.touchscreen.title");
                    c.card_head("touch", "teal", &title, None);
                    let switch_title = c.t("touch.touchscreen.switch");
                    let desc = c.t("touch.touchscreen.desc");
                    c.row_switch(
                        Some(("touch", "teal")),
                        &switch_title,
                        Some(&desc),
                        touchscreen_on,
                        Some(cmd_action(
                            cmd::TOUCHPAD_SET_TOUCHSCREEN,
                            json!(!touchscreen_on),
                            "touchscreen",
                        )),
                    );
                    let note = c.t("touch.touchscreen.note");
                    c.note(&note);
                    c.status_line("touchscreen");
                });
            }
        },
    );

    cmds.extend(right_cmds);
    hits.extend(right_hits);
    (cmds, hits, left_bottom.max(right_bottom))
}

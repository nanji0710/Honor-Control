//! Settings page for the native panel.
//!
//! Mirrors `ui/js/pages/settings.js`: appearance, window, startup, self-test,
//! updates and cleanup. The page only emits draw commands and hit regions;
//! every action goes through the shared command slot in the backend.

use serde_json::{Value, json};

use crate::native::gfx::{Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::{Lang, tr, trf};
use crate::native::pages::{cmd, cmd_action, cmd_confirm, confirm, region, sbool, seg, sstr};
use crate::native::theme::Theme;
use crate::native::widgets::{
    Action, Builder, ButtonStyle, Hit, SegOption, StatusMap, WindowAction,
};

struct RowButton {
    label: String,
    icon: Option<&'static str>,
    style: ButtonStyle,
    action: Action,
    disabled: bool,
}

fn button_width(b: &mut Builder, label: &str, icon: Option<&str>, style: ButtonStyle) -> f32 {
    let text_w = b.text_width(label, 11.5, style == ButtonStyle::Primary);
    let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
    (text_w + icon_w + 24.0).max(64.0)
}

fn number_i64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().map(|n| n as i64))
}

fn basename(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn wallpaper_row(b: &mut Builder, lang: Lang, dark: bool, path: &str) {
    let row_h = 38.0;
    let y = b.y;
    let choose_label = tr(lang, "common.choose");
    let clear_label = tr(lang, "common.clear");
    let choose_w = button_width(b, &choose_label, Some("folder"), ButtonStyle::Secondary);
    let clear_w = button_width(b, &clear_label, Some("trash"), ButtonStyle::Secondary);
    let right = b.left + b.width;
    let clear_x = right - clear_w;
    let choose_x = clear_x - 8.0 - choose_w;

    let color = if dark { "purple" } else { "orange" };
    let icon_name = if dark { "moon" } else { "sun" };
    let (fg, bg) = b.theme.tint(color);
    let tile_y = y + (row_h - 28.0) / 2.0;
    b.rect(
        Rect::new(b.left + 2.0, tile_y, 28.0, 28.0),
        6.0,
        Some(bg),
        None,
    );
    b.icon(
        Rect::new(b.left + 2.0, tile_y, 28.0, 28.0),
        icon_name,
        13.0,
        fg,
        TextAlign::Center,
    );

    let text_x = b.left + 2.0 + 28.0 + 10.0;
    let text_w = (choose_x - 10.0 - text_x).max(60.0);
    let title = tr(
        lang,
        if dark {
            "settings.wallpaper.dark"
        } else {
            "settings.wallpaper.light"
        },
    );
    let sub = if path.is_empty() {
        tr(lang, "common.notChosen")
    } else {
        basename(path)
    };
    let block_h = 16.0 + 1.0 + 14.0;
    let ty = y + (row_h - block_h) / 2.0;
    let text_color = b.theme.text;
    let muted = b.theme.muted;
    b.text(
        Rect::new(text_x, ty, text_w, 16.0),
        &title,
        12.0,
        text_color,
        true,
        TextAlign::Left,
        TextVAlign::Middle,
        false,
    );
    b.text(
        Rect::new(text_x, ty + 17.0, text_w, 14.0),
        &sub,
        10.5,
        muted,
        false,
        TextAlign::Left,
        TextVAlign::Middle,
        false,
    );

    let by = y + (row_h - 30.0) / 2.0;
    b.button(
        choose_x,
        by,
        &choose_label,
        Some("folder"),
        ButtonStyle::Secondary,
        Some(cmd_action(
            cmd::SETTINGS_CHOOSE_WALLPAPER,
            json!({ "dark": dark }),
            "appearance",
        )),
        false,
    );
    b.button(
        clear_x,
        by,
        &clear_label,
        Some("trash"),
        ButtonStyle::Secondary,
        Some(cmd_action(
            cmd::SETTINGS_SET_WALLPAPER,
            json!({ "dark": dark, "clear": true }),
            "appearance",
        )),
        path.is_empty(),
    );
    b.y = y + row_h + 6.0;
}

fn action_row(
    b: &mut Builder,
    icon: &str,
    color: &str,
    title: &str,
    sub: &str,
    buttons: &[RowButton],
) {
    let y = b.y;
    let tile_size = 28.0;
    let tile_x = b.left + 2.0;
    let text_x = tile_x + tile_size + 10.0;
    let mut widths = Vec::with_capacity(buttons.len());
    let mut total_buttons_w = 0.0f32;
    for button in buttons {
        let w = button_width(b, &button.label, button.icon, button.style);
        widths.push(w);
        total_buttons_w += w;
    }
    if buttons.len() > 1 {
        total_buttons_w += 8.0 * (buttons.len() as f32 - 1.0);
    }
    let full_text_w = (b.left + b.width - text_x).max(60.0);
    let side_text_w = (b.left + b.width - text_x - total_buttons_w - 10.0).max(0.0);
    let wrap_buttons = !buttons.is_empty() && side_text_w < 120.0;
    let text_w = if buttons.is_empty() || wrap_buttons {
        full_text_w
    } else {
        side_text_w
    };
    let title_h = b.measure(title, 12.0, true, text_w).1;
    let sub_h = if sub.is_empty() {
        0.0
    } else {
        b.measure(sub, 10.5, false, text_w).1
    };
    let content_h = title_h + if sub.is_empty() { 0.0 } else { 1.0 + sub_h };
    let text_row_h = content_h.max(tile_size);
    let mut button_lines: Vec<Vec<(usize, f32)>> = Vec::new();
    if !buttons.is_empty() && wrap_buttons {
        let mut current: Vec<(usize, f32)> = Vec::new();
        let mut current_w = 0.0f32;
        for (index, w) in widths.iter().enumerate() {
            let extra = if current.is_empty() { *w } else { *w + 8.0 };
            if !current.is_empty() && current_w + extra > b.width {
                button_lines.push(std::mem::take(&mut current));
                current_w = 0.0;
            }
            let extra = if current.is_empty() { *w } else { *w + 8.0 };
            current.push((index, *w));
            current_w += extra;
        }
        if !current.is_empty() {
            button_lines.push(current);
        }
    }
    let buttons_h = if button_lines.is_empty() {
        0.0
    } else {
        button_lines.len() as f32 * 30.0 + (button_lines.len() as f32 - 1.0) * 8.0
    };
    let row_h = text_row_h + if wrap_buttons { 8.0 + buttons_h } else { 0.0 } + 10.0;

    let (fg, bg) = b.theme.tint(color);
    let tile_y = y + (text_row_h - tile_size) / 2.0;
    b.rect(
        Rect::new(tile_x, tile_y, tile_size, tile_size),
        6.0,
        Some(bg),
        None,
    );
    b.icon(
        Rect::new(tile_x, tile_y, tile_size, tile_size),
        icon,
        13.0,
        fg,
        TextAlign::Center,
    );

    let ty = y + (text_row_h - content_h) / 2.0;
    let text_color = b.theme.text;
    let muted = b.theme.muted;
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
    if !sub.is_empty() {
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
    }

    if wrap_buttons {
        let mut line_y = y + text_row_h + 8.0;
        for line in &button_lines {
            let line_w: f32 =
                line.iter().map(|(_, w)| *w).sum::<f32>() + 8.0 * (line.len() as f32 - 1.0);
            let mut x = (b.left + b.width - line_w).max(b.left);
            for (index, w) in line {
                let button = &buttons[*index];
                b.button(
                    x,
                    line_y,
                    &button.label,
                    button.icon,
                    button.style,
                    Some(button.action.clone()),
                    button.disabled,
                );
                x += *w + 8.0;
            }
            line_y += 30.0 + 8.0;
        }
    } else if !buttons.is_empty() {
        let by = y + (text_row_h - 30.0) / 2.0;
        let mut x = b.left + b.width - total_buttons_w;
        for (button, w) in buttons.iter().zip(widths.iter()) {
            b.button(
                x,
                by,
                &button.label,
                button.icon,
                button.style,
                Some(button.action.clone()),
                button.disabled,
            );
            x += *w + 8.0;
        }
    }
    b.y = y + row_h + 4.0;
}

fn button_flow(b: &mut Builder, buttons: &[RowButton], gap: f32) {
    let start_y = b.y;
    let mut x = b.left;
    let mut y = start_y;
    let mut row_h = 0.0f32;
    for button in buttons {
        let w = button_width(b, &button.label, button.icon, button.style);
        if x > b.left && x + w > b.left + b.width + 0.5 {
            x = b.left;
            y += row_h + 8.0;
            row_h = 0.0;
        }
        b.button(
            x,
            y,
            &button.label,
            button.icon,
            button.style,
            Some(button.action.clone()),
            button.disabled,
        );
        x += w + gap;
        row_h = row_h.max(30.0);
    }
    b.y = if row_h > 0.0 { y + row_h } else { start_y };
}

fn static_row(b: &mut Builder, icon: &str, color: &str, title: &str, sub: &str) {
    let y = b.y;
    let tile_size = 28.0;
    let tile_x = b.left + 2.0;
    let text_x = tile_x + tile_size + 10.0;
    let text_w = (b.left + b.width - text_x).max(60.0);
    let title_h = b.measure(title, 12.0, true, text_w).1;
    let sub_h = if sub.is_empty() {
        0.0
    } else {
        b.measure(sub, 10.5, false, text_w).1
    };
    let content_h = title_h + if sub.is_empty() { 0.0 } else { 1.0 + sub_h };
    let row_h = content_h.max(tile_size) + 10.0;
    let (fg, bg) = b.theme.tint(color);
    let tile_y = y + (row_h - tile_size) / 2.0;
    b.rect(
        Rect::new(tile_x, tile_y, tile_size, tile_size),
        6.0,
        Some(bg),
        None,
    );
    b.icon(
        Rect::new(tile_x, tile_y, tile_size, tile_size),
        icon,
        13.0,
        fg,
        TextAlign::Center,
    );
    let ty = y + (row_h - content_h) / 2.0;
    let text_color = b.theme.text;
    let muted = b.theme.muted;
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
    if !sub.is_empty() {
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
    }
    b.y = y + row_h + 4.0;
}

fn self_test_summary(b: &mut Builder, summary: &str, report_path: &str) {
    let y = b.y;
    let tile_x = b.left + 10.0;
    let text_x = tile_x + 28.0 + 10.0;
    let text_w = (b.left + b.width - 10.0 - text_x).max(80.0);
    let title_h = b.measure(summary, 12.0, true, text_w).1;
    let sub_h = if report_path.is_empty() {
        0.0
    } else {
        b.measure(report_path, 10.0, false, text_w).1
    };
    let content_h = title_h
        + if report_path.is_empty() {
            0.0
        } else {
            2.0 + sub_h
        };
    let row_h = content_h.max(28.0) + 20.0;
    let bg_color = b.theme.recessed;
    b.rect(
        Rect::new(b.left, y, b.width, row_h),
        6.0,
        Some(bg_color),
        None,
    );
    let (fg, bg) = b.theme.tint("green");
    let tile_y = y + (row_h - 28.0) / 2.0;
    b.rect(Rect::new(tile_x, tile_y, 28.0, 28.0), 6.0, Some(bg), None);
    b.icon(
        Rect::new(tile_x, tile_y, 28.0, 28.0),
        "check",
        13.0,
        fg,
        TextAlign::Center,
    );
    let ty = y + (row_h - content_h) / 2.0;
    let text_color = b.theme.text;
    let muted = b.theme.muted;
    b.text(
        Rect::new(text_x, ty, text_w, title_h),
        summary,
        12.0,
        text_color,
        true,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    if !report_path.is_empty() {
        b.text(
            Rect::new(text_x, ty + title_h + 2.0, text_w, sub_h + 1.0),
            report_path,
            10.0,
            muted,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
    }
    b.y = y + row_h + 10.0;
}

fn appearance_card(b: &mut Builder, lang: Lang, s: &Value) {
    let title = tr(lang, "settings.appearance.title");
    let modes = ["system", "light", "dark"];
    let languages = ["zh", "en", "ru"];

    let current_theme = sstr(s, &["theme"]);
    let theme_title = tr(lang, "settings.theme");
    let theme_sub = tr(lang, "settings.themeDesc");
    let theme_options: Vec<SegOption> = modes
        .iter()
        .map(|mode| {
            let label = tr(lang, &format!("theme.{mode}"));
            seg(
                &label,
                current_theme == *mode,
                Some(cmd_action(
                    cmd::SETTINGS_SET_THEME,
                    json!(*mode),
                    "appearance",
                )),
            )
        })
        .collect();

    let current_lang = sstr(s, &["language"]);
    let lang_title = tr(lang, "settings.language");
    let lang_sub = tr(lang, "settings.languageDesc");
    let lang_options: Vec<SegOption> = languages
        .iter()
        .map(|code| {
            let label = tr(lang, &format!("lang.{code}"));
            seg(
                &label,
                current_lang == *code,
                Some(cmd_action(
                    cmd::SETTINGS_SET_LANGUAGE,
                    json!(*code),
                    "appearance",
                )),
            )
        })
        .collect();

    let current_windows = sstr(s, &["windowsTheme"]);
    let windows_title = tr(lang, "settings.windowsTheme");
    let windows_sub = tr(lang, "settings.windowsThemeDesc");
    let windows_options: Vec<SegOption> = modes
        .iter()
        .map(|mode| {
            let label = tr(lang, &format!("theme.{mode}"));
            seg(
                &label,
                current_windows == *mode,
                Some(cmd_action(
                    cmd::SETTINGS_SET_WINDOWS_THEME,
                    json!(*mode),
                    "appearance",
                )),
            )
        })
        .collect();

    let light_path = sstr(s, &["wallpapers", "light"]);
    let dark_path = sstr(s, &["wallpapers", "dark"]);
    let wallpaper_note = tr(lang, "settings.wallpaper.note");

    b.card(|c| {
        c.card_head("sun", "accent", &title, None);
        c.segmented_row(&theme_title, Some(&theme_sub), &theme_options);
        c.segmented_row(&lang_title, Some(&lang_sub), &lang_options);
        c.segmented_row(&windows_title, Some(&windows_sub), &windows_options);
        wallpaper_row(c, lang, false, &light_path);
        wallpaper_row(c, lang, true, &dark_path);
        c.note(&wallpaper_note);
        c.status_line("appearance");
    });
}

fn window_card(b: &mut Builder, lang: Lang, s: &Value) {
    let title = tr(lang, "settings.window.title");
    let placements = ["center", "left", "floating"];
    let current = sstr(s, &["placement"]);
    let placement_title = tr(lang, "settings.placement");
    let placement_sub = tr(lang, "settings.placementDesc");
    let placement_options: Vec<SegOption> = placements
        .iter()
        .map(|placement| {
            let label = tr(lang, &format!("placement.{placement}"));
            seg(
                &label,
                current == *placement,
                Some(cmd_action(
                    cmd::SETTINGS_SET_PLACEMENT,
                    json!(*placement),
                    "window",
                )),
            )
        })
        .collect();
    let topmost = sbool(s, &["topmost"]);
    let topmost_title = tr(lang, "settings.topmost");
    let topmost_sub = tr(lang, "settings.topmostDesc");
    let reset_title = tr(lang, "settings.resetPosition");
    let reset_sub = tr(lang, "settings.resetPositionDesc");
    let placement_notes = format!(
        "{} · {} · {}",
        tr(lang, "placement.center.desc"),
        tr(lang, "placement.left.desc"),
        tr(lang, "placement.floating.desc")
    );

    b.card(|c| {
        c.card_head("window", "blue", &title, None);
        c.segmented_row(&placement_title, Some(&placement_sub), &placement_options);
        c.row_switch(
            Some(("pin", "orange")),
            &topmost_title,
            Some(&topmost_sub),
            topmost,
            Some(Action::Window(WindowAction::ToggleTopmost)),
        );
        c.row_button(
            Some(("rotate", "pink")),
            &reset_title,
            Some(&reset_sub),
            &reset_title,
            ButtonStyle::Secondary,
            Action::Window(WindowAction::ResetPosition),
            false,
        );
        c.sub_label(&placement_notes);
        c.status_line("window");
    });
}

fn startup_card(b: &mut Builder, lang: Lang, s: &Value) {
    let title = tr(lang, "settings.startup.title");
    let startup = sbool(s, &["startup"]);
    let startup_title = tr(lang, "settings.startup");
    let startup_sub = tr(lang, "settings.startupDesc");
    let notifications = sbool(s, &["notifications"]);
    let notif_title = tr(lang, "settings.notifications");
    let notif_sub = tr(lang, "settings.notificationsDesc");
    let task_ready = sbool(s, &["privileged", "taskReady"]);
    let task_title = tr(lang, "settings.task");
    let task_sub = format!(
        "{} · {}",
        tr(
            lang,
            if task_ready {
                "settings.task.ready"
            } else {
                "settings.task.needAuth"
            }
        ),
        tr(lang, "settings.task.desc")
    );
    let rebind_label = tr(lang, "settings.rebind");
    let rebind_action = cmd_confirm(
        cmd::SETTINGS_REBIND_TASK,
        json!(null),
        "startup",
        confirm(
            lang,
            "settings.rebind.confirmTitle",
            "settings.rebind.confirmBody",
            "settings.rebind",
            false,
        ),
    );
    let drivers_title = tr(lang, "settings.drivers");
    let drivers_sub = tr(lang, "settings.driversDesc");
    let open_label = tr(lang, "common.open");
    let task_note = tr(lang, "settings.task.note");

    b.card(|c| {
        c.card_head("rocket", "green", &title, None);
        c.row_switch(
            Some(("rocket", "green")),
            &startup_title,
            Some(&startup_sub),
            startup,
            Some(cmd_action(
                cmd::SETTINGS_SET_STARTUP,
                json!(!startup),
                "startup",
            )),
        );
        c.row_switch(
            Some(("bell", "orange")),
            &notif_title,
            Some(&notif_sub),
            notifications,
            Some(cmd_action(
                cmd::SETTINGS_SET_NOTIFICATIONS,
                json!(!notifications),
                "startup",
            )),
        );
        c.row_button(
            Some(("shield", "accent")),
            &task_title,
            Some(&task_sub),
            &rebind_label,
            ButtonStyle::Secondary,
            rebind_action,
            false,
        );
        c.row_button(
            Some(("download", "purple")),
            &drivers_title,
            Some(&drivers_sub),
            &open_label,
            ButtonStyle::Secondary,
            Action::Window(WindowAction::OpenDrivers),
            false,
        );
        c.note(&task_note);
        c.status_line("startup");
    });
}

fn selftest_card(b: &mut Builder, lang: Lang, s: &Value) {
    let title = tr(lang, "settings.selftest.title");
    let desc = tr(lang, "settings.selftest.desc");
    let run_label = tr(lang, "settings.selftest.run");
    let copy_label = tr(lang, "settings.selftest.copy");
    let open_label = tr(lang, "settings.selftest.open");
    let note_text = tr(lang, "settings.selftest.note");
    let has_test = s.get("selfTest").map(Value::is_object).unwrap_or(false);

    b.card(|c| {
        c.card_head("shield", "teal", &title, None);
        c.note(&desc);
        let buttons = [
            RowButton {
                label: run_label.clone(),
                icon: Some("pulse"),
                style: ButtonStyle::Secondary,
                action: cmd_action(cmd::SETTINGS_RUN_SELF_TEST, json!(null), "selftest"),
                disabled: false,
            },
            RowButton {
                label: copy_label.clone(),
                icon: Some("copy"),
                style: ButtonStyle::Secondary,
                action: cmd_action(cmd::SETTINGS_COPY_SELF_TEST, json!(null), "selftest"),
                disabled: !has_test,
            },
            RowButton {
                label: open_label.clone(),
                icon: Some("folder"),
                style: ButtonStyle::Secondary,
                action: cmd_action(cmd::SETTINGS_OPEN_SELF_TEST, json!(null), "selftest"),
                disabled: !has_test,
            },
        ];
        button_flow(c, &buttons, 8.0);
        if let Some(st) = s.get("selfTest").filter(|value| value.is_object()) {
            c.y += 8.0;
            let supported = st.get("supported").and_then(number_i64).unwrap_or(0);
            let unsupported = st.get("unsupported").and_then(number_i64).unwrap_or(0);
            let not_present = st.get("notPresent").and_then(number_i64).unwrap_or(0);
            let unavailable = st.get("unavailable").and_then(number_i64).unwrap_or(0);
            let unverified = st.get("unverified").and_then(number_i64).unwrap_or(0);
            let attention = st.get("attention").and_then(number_i64).unwrap_or(0);
            let summary = trf(
                lang,
                "settings.selftest.summary",
                &[
                    ("supported", supported.to_string()),
                    ("unsupported", unsupported.to_string()),
                    ("notPresent", not_present.to_string()),
                    ("unavailable", unavailable.to_string()),
                    ("unverified", unverified.to_string()),
                    ("attention", attention.to_string()),
                ],
            );
            let report_path = st.get("reportPath").and_then(Value::as_str).unwrap_or("");
            self_test_summary(c, &summary, report_path);
        } else {
            c.y += 6.0;
        }
        c.note(&note_text);
        c.status_line("selftest");
    });
}

fn about_card(b: &mut Builder, lang: Lang, s: &Value) {
    let version = env!("CARGO_PKG_VERSION");
    let title = tr(lang, "settings.about.title");
    let meta = format!("v{version}");
    let app_name = tr(lang, "app.name");
    let version_text = trf(
        lang,
        "settings.about.version",
        &[("version", version.to_string())],
    );

    let updates = s.get("updates").cloned().unwrap_or(Value::Null);
    let update_status = sstr(&updates, &["status"]);
    let latest_version = sstr(&updates, &["latestVersion"]);
    let update_message = sstr(&updates, &["message"]);

    let check_label = tr(lang, "settings.about.check");
    let install_label = tr(lang, "settings.about.install");
    let mut version_buttons = vec![RowButton {
        label: check_label,
        icon: Some("refresh"),
        style: ButtonStyle::Secondary,
        action: cmd_action(cmd::SETTINGS_CHECK_UPDATE, json!(null), "update"),
        disabled: false,
    }];
    if update_status == "available" {
        version_buttons.push(RowButton {
            label: install_label,
            icon: Some("download"),
            style: ButtonStyle::Primary,
            action: cmd_confirm(
                cmd::SETTINGS_INSTALL_UPDATE,
                json!(null),
                "update",
                confirm(
                    lang,
                    "settings.about.installConfirmTitle",
                    "settings.about.installConfirmBody",
                    "settings.about.install",
                    false,
                ),
            ),
            disabled: false,
        });
    }

    let license_text = tr(lang, "settings.about.license");
    let releases_title = tr(lang, "settings.about.releases");
    let open_label = tr(lang, "common.open");
    let log_label = tr(lang, "settings.about.log");
    let release_buttons = [
        RowButton {
            label: open_label,
            icon: None,
            style: ButtonStyle::Secondary,
            action: cmd_action(cmd::SETTINGS_OPEN_RELEASES, json!(null), "update"),
            disabled: false,
        },
        RowButton {
            label: log_label,
            icon: Some("folder"),
            style: ButtonStyle::Secondary,
            action: Action::Window(WindowAction::OpenLog),
            disabled: false,
        },
    ];
    let about_note = tr(lang, "settings.about.note");

    b.card(|c| {
        c.card_head("info", "purple", &title, Some(&meta));
        action_row(
            c,
            "pulse",
            "accent",
            &app_name,
            &version_text,
            &version_buttons,
        );
        static_row(c, "link", "purple", "MIT", &license_text);
        action_row(
            c,
            "globe",
            "pink",
            &releases_title,
            "GitHub Releases",
            &release_buttons,
        );
        if update_status == "available" {
            let hint = trf(
                lang,
                "settings.about.updateAvailable",
                &[("version", latest_version.clone())],
            );
            c.hint_box(&hint, false);
        } else if update_status == "latest" {
            let hint = tr(lang, "settings.about.latest");
            c.hint_box(&hint, false);
        } else if update_status == "checking" {
            let hint = tr(lang, "status.applying");
            c.hint_box(&hint, false);
        } else if update_status == "downloading" {
            let hint = tr(lang, "settings.about.installNote");
            c.hint_box(&hint, false);
        } else if update_status == "failed" && !update_message.is_empty() {
            c.hint_box(&update_message, true);
        }
        c.note(&about_note);
        c.status_line("update");
    });
}

fn uninstall_card(b: &mut Builder, lang: Lang) {
    let title = tr(lang, "settings.uninstall.title");
    let desc = tr(lang, "settings.uninstall.desc");
    let button_label = tr(lang, "settings.uninstall.button");
    let action = cmd_confirm(
        cmd::SETTINGS_CLEANUP_EXIT,
        json!(null),
        "uninstall",
        confirm(
            lang,
            "settings.uninstall.confirmTitle",
            "settings.uninstall.confirmBody",
            "settings.uninstall.button",
            true,
        ),
    );
    let note = tr(lang, "settings.uninstall.note");

    b.card(|c| {
        c.card_head("trash", "red", &title, None);
        c.note(&desc);
        let y = c.y;
        let (_, h) = c.button(
            c.left,
            y,
            &button_label,
            Some("trash"),
            ButtonStyle::Danger,
            Some(action),
            false,
        );
        c.y = y + h + 10.0;
        c.note(&note);
        c.status_line("uninstall");
    });
}

#[allow(clippy::too_many_arguments)]
pub fn build(
    gfx: &mut Gfx,
    theme: &Theme,
    lang: Lang,
    state: &serde_json::Value,
    statuses: &StatusMap,
    left: f32,
    top: f32,
    width: f32,
    mouse: (f32, f32),
) -> (Vec<Cmd>, Vec<Hit>, f32) {
    let settings = state.get("settings").cloned().unwrap_or(Value::Null);
    let two_columns = width >= 760.0;
    if !two_columns {
        return region(
            gfx,
            theme,
            lang,
            "settings",
            statuses,
            left,
            top,
            width,
            mouse,
            |b| {
                appearance_card(b, lang, &settings);
                window_card(b, lang, &settings);
                startup_card(b, lang, &settings);
                selftest_card(b, lang, &settings);
                about_card(b, lang, &settings);
                uninstall_card(b, lang);
            },
        );
    }

    let gap = 16.0f32;
    let column_width = ((width - gap) / 2.0).max(180.0);
    let right_left = left + column_width + gap;

    let (mut cmds, mut hits, left_bottom) = region(
        gfx,
        theme,
        lang,
        "settings",
        statuses,
        left,
        top,
        column_width,
        mouse,
        |b| {
            appearance_card(b, lang, &settings);
            startup_card(b, lang, &settings);
            about_card(b, lang, &settings);
        },
    );
    let (right_cmds, right_hits, right_bottom) = region(
        gfx,
        theme,
        lang,
        "settings",
        statuses,
        right_left,
        top,
        column_width,
        mouse,
        |b| {
            window_card(b, lang, &settings);
            selftest_card(b, lang, &settings);
            uninstall_card(b, lang);
        },
    );
    cmds.extend(right_cmds);
    hits.extend(right_hits);
    (cmds, hits, left_bottom.max(right_bottom))
}

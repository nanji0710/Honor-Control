//! Drivers and BIOS page for the native panel.
//!
//! Mirrors `ui/js/pages/drivers.js`: catalogue tables, download buttons and
//! elevated driver export/import. Rows only emit draw commands and hit
//! regions; every action is a command handled by the app backend.

use serde_json::{Value, json};

use crate::native::gfx::{Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::{Lang, has_key, tr, trf};
use crate::native::pages::{cmd, cmd_action, region, sbool, sstr};
use crate::native::theme::Theme;
use crate::native::widgets::{Builder, ButtonStyle, Hit, StatusMap};

fn button_width(b: &mut Builder, label: &str, icon: Option<&str>, style: ButtonStyle) -> f32 {
    let text_w = b.text_width(label, 11.5, style == ButtonStyle::Primary);
    let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
    (text_w + icon_w + 24.0).max(64.0)
}

fn top_card(b: &mut Builder, lang: Lang, drivers: &Value, entries: &[&Value], busy: bool) {
    let model = sstr(drivers, &["model"]);
    let bios = sstr(drivers, &["biosVersion"]);
    let serial = sstr(drivers, &["serial"]);
    let checked_at = sstr(drivers, &["checkedAt"]);
    let updates = entries
        .iter()
        .filter(|entry| sstr(entry, &["status"]) == "update" && !sbool(entry, &["downloaded"]))
        .count();

    let title = if model.trim().is_empty() {
        tr(lang, "app.name")
    } else {
        model
    };
    let bios_display = if bios.is_empty() {
        "—".to_string()
    } else {
        bios
    };
    let serial_display = if serial.is_empty() {
        "—".to_string()
    } else {
        serial
    };
    let serial_line = trf(lang, "drivers.footer.serial", &[("serial", serial_display)]);
    let sub = format!(
        "{} {} · {}",
        tr(lang, "drivers.biosVersion"),
        bios_display,
        serial_line
    );
    let refresh_label = tr(lang, "drivers.refresh");
    let check_label = tr(lang, "drivers.check");
    let refresh_w = button_width(b, &refresh_label, Some("refresh"), ButtonStyle::Secondary);
    let check_w = button_width(b, &check_label, Some("sync"), ButtonStyle::Primary);
    let total_buttons_w = refresh_w + 8.0 + check_w;
    let checked_text = if checked_at.is_empty() {
        tr(lang, "drivers.neverChecked")
    } else {
        trf(lang, "drivers.checkedAt", &[("time", checked_at)])
    };
    let badge_text = if updates > 0 {
        format!("{} · {}", updates, tr(lang, "drivers.status.update"))
    } else {
        tr(lang, "drivers.status.updated")
    };
    let badge_color = if updates > 0 { "orange" } else { "green" };
    let note_text = tr(lang, "drivers.note");

    b.card(|c| {
        let y = c.y;
        let tile_size = 28.0;
        let tile_x = c.left + 2.0;
        let text_x = tile_x + tile_size + 10.0;
        let full_text_w = (c.left + c.width - text_x).max(80.0);
        let side_text_w = (c.left + c.width - text_x - total_buttons_w - 10.0).max(0.0);
        let wrap_buttons = side_text_w < 160.0;
        let text_w = if wrap_buttons {
            full_text_w
        } else {
            side_text_w
        };
        let title_h = c.measure(&title, 13.5, true, text_w).1;
        let sub_h = c.measure(&sub, 10.5, false, text_w).1;
        let content_h = title_h + 2.0 + sub_h;
        let text_row_h = content_h.max(tile_size);
        let row_h = text_row_h + if wrap_buttons { 8.0 + 30.0 } else { 0.0 };

        let (fg, bg) = c.theme.tint("blue");
        let tile_y = y + (text_row_h - tile_size) / 2.0;
        c.rect(
            Rect::new(tile_x, tile_y, tile_size, tile_size),
            6.0,
            Some(bg),
            None,
        );
        c.icon(
            Rect::new(tile_x, tile_y, tile_size, tile_size),
            "download",
            13.0,
            fg,
            TextAlign::Center,
        );

        let ty = y + (text_row_h - content_h) / 2.0;
        let text_color = c.theme.text;
        let muted = c.theme.muted;
        c.text(
            Rect::new(text_x, ty, text_w, title_h),
            &title,
            13.5,
            text_color,
            true,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        c.text(
            Rect::new(text_x, ty + title_h + 2.0, text_w, sub_h + 1.0),
            &sub,
            10.5,
            muted,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );

        let actions_y = if wrap_buttons {
            y + text_row_h + 8.0
        } else {
            y + (text_row_h - 30.0) / 2.0
        };
        let refresh_x = c.left + c.width - total_buttons_w;
        c.button(
            refresh_x,
            actions_y,
            &refresh_label,
            Some("refresh"),
            ButtonStyle::Secondary,
            Some(cmd_action(cmd::DRIVERS_REFRESH, json!(null), "drivers")),
            busy,
        );
        c.button(
            refresh_x + refresh_w + 8.0,
            actions_y,
            &check_label,
            Some("sync"),
            ButtonStyle::Primary,
            Some(cmd_action(
                cmd::DRIVERS_CHECK_UPDATES,
                json!(null),
                "drivers",
            )),
            busy,
        );

        let mut meta_y = y + row_h + 12.0;
        let badge_w = c.badge_width(&badge_text);
        let badge_x = c.left + c.width - badge_w;
        let (badge_fg, badge_bg) = c.theme.tint(badge_color);
        c.rect(
            Rect::new(badge_x, meta_y, badge_w, 20.0),
            10.0,
            Some(badge_bg),
            None,
        );
        c.text(
            Rect::new(badge_x, meta_y, badge_w, 20.0),
            &badge_text,
            10.0,
            badge_fg,
            false,
            TextAlign::Center,
            TextVAlign::Middle,
            false,
        );
        let checked_w = (c.width - badge_w - 10.0).max(40.0);
        let muted2 = c.theme.muted;
        c.text(
            Rect::new(c.left, meta_y, checked_w, 20.0),
            &checked_text,
            10.5,
            muted2,
            false,
            TextAlign::Left,
            TextVAlign::Middle,
            true,
        );
        meta_y += 20.0 + 10.0;
        c.y = meta_y;
        c.note(&note_text);
        c.status_line("drivers");
    });
}

fn table_columns(left: f32, width: f32) -> [(f32, f32); 6] {
    let compact = width < 700.0;
    let fixed = if compact {
        [60.0f32, 0.0, 78.0, 78.0, 78.0, 104.0]
    } else {
        [90.0f32, 0.0, 110.0, 110.0, 100.0, 112.0]
    };
    let fixed_sum = fixed[0] + fixed[2] + fixed[3] + fixed[4] + fixed[5];
    let device_w = (width - fixed_sum).max(56.0);
    let mut widths = fixed;
    widths[1] = device_w;
    let total: f32 = widths.iter().sum();
    if total > width && total > 0.0 {
        let scale = width / total;
        for value in &mut widths {
            *value *= scale;
        }
    }
    let mut columns = [(0.0f32, 0.0f32); 6];
    let mut x = left;
    for (index, column) in columns.iter_mut().enumerate() {
        *column = (x, widths[index]);
        x += widths[index];
    }
    columns
}

fn render_table(b: &mut Builder, lang: Lang, entries: &[&Value]) {
    let cols = table_columns(b.left, b.width);
    let header_h = 26.0;
    let y = b.y;
    let header_bg = b.theme.recessed;
    b.rect(
        Rect::new(b.left, y, b.width, header_h),
        4.0,
        Some(header_bg),
        None,
    );
    let header_keys = [
        "drivers.col.category",
        "drivers.col.device",
        "drivers.col.current",
        "drivers.col.latest",
        "drivers.col.status",
        "drivers.col.action",
    ];
    for (index, key) in header_keys.iter().enumerate() {
        let (cx, cw) = cols[index];
        let label = tr(lang, key);
        let align = if index == 5 {
            TextAlign::Right
        } else {
            TextAlign::Left
        };
        let color = b.theme.muted;
        b.text(
            Rect::new(cx + 6.0, y, (cw - 12.0).max(10.0), header_h),
            &label,
            10.0,
            color,
            true,
            align,
            TextVAlign::Middle,
            false,
        );
    }
    let mut y = y + header_h;

    let (cat_x, cat_w) = cols[0];
    let (dev_x, dev_w) = cols[1];
    let (cur_x, cur_w) = cols[2];
    let (lat_x, lat_w) = cols[3];
    let (st_x, st_w) = cols[4];
    let (act_x, act_w) = cols[5];
    let cat_text_w = (cat_w - 12.0).max(10.0);
    let dev_text_w = (dev_w - 12.0).max(10.0);
    let cur_text_w = (cur_w - 12.0).max(10.0);
    let lat_text_w = (lat_w - 12.0).max(10.0);
    let st_text_w = (st_w - 22.0).max(10.0);

    for entry in entries {
        let category_raw = sstr(entry, &["category"]);
        let category_key = format!("drivers.cat.{category_raw}");
        let category = if has_key(&category_key) {
            tr(lang, &category_key)
        } else {
            category_raw
        };
        let device_key = sstr(entry, &["deviceKey"]);
        let device = if !device_key.is_empty() && has_key(&device_key) {
            tr(lang, &device_key)
        } else {
            sstr(entry, &["device"])
        };
        let current_raw = sstr(entry, &["current"]);
        let latest_raw = sstr(entry, &["latest"]);
        let current = if current_raw.is_empty() {
            "—".to_string()
        } else {
            current_raw
        };
        let latest = if latest_raw.is_empty() {
            "—".to_string()
        } else {
            latest_raw.clone()
        };
        let status_raw = sstr(entry, &["status"]);
        let status = if status_raw == "updated" {
            "updated"
        } else if status_raw == "update" {
            "update"
        } else {
            "unknown"
        };
        let status_text = tr(lang, &format!("drivers.status.{status}"));
        let downloaded = sbool(entry, &["downloaded"]);
        let show_download = !downloaded && status == "update" && !latest_raw.is_empty();
        let download_label = tr(lang, "drivers.download");
        let downloaded_label = tr(lang, "drivers.downloaded");

        let cat_h = b.measure(&category, 10.5, false, cat_text_w).1;
        let dev_h = b.measure(&device, 11.0, false, dev_text_w).1;
        let cur_h = b.measure(&current, 10.5, false, cur_text_w).1;
        let lat_h = b.measure(&latest, 10.5, true, lat_text_w).1;
        let st_h = b.measure(&status_text, 10.5, false, st_text_w).1;
        let mut content_h = 16.0f32;
        content_h = content_h
            .max(cat_h)
            .max(dev_h)
            .max(cur_h)
            .max(lat_h)
            .max(st_h);
        let download_btn_w = if show_download {
            content_h = content_h.max(30.0);
            button_width(b, &download_label, Some("download"), ButtonStyle::Secondary)
        } else {
            0.0
        };
        if downloaded {
            content_h = content_h.max(20.0);
        }
        let row_h = content_h + 16.0;

        let stroke = b.theme.stroke;
        b.line(b.left, y, b.left + b.width, y, stroke, 1.0);

        let sub_color = b.theme.sub;
        let text_color = b.theme.text;
        let muted = b.theme.muted;
        let red = b.theme.red;
        let green = b.theme.green;
        let version_color = match status {
            "update" => red,
            "unknown" => muted,
            _ => text_color,
        };
        b.text(
            Rect::new(cat_x + 6.0, y, cat_text_w, row_h),
            &category,
            10.5,
            sub_color,
            false,
            TextAlign::Left,
            TextVAlign::Middle,
            true,
        );
        b.text(
            Rect::new(dev_x + 6.0, y, dev_text_w, row_h),
            &device,
            11.0,
            text_color,
            false,
            TextAlign::Left,
            TextVAlign::Middle,
            true,
        );
        b.text(
            Rect::new(cur_x + 6.0, y, cur_text_w, row_h),
            &current,
            10.5,
            version_color,
            false,
            TextAlign::Left,
            TextVAlign::Middle,
            true,
        );
        b.text(
            Rect::new(lat_x + 6.0, y, lat_text_w, row_h),
            &latest,
            10.5,
            version_color,
            true,
            TextAlign::Left,
            TextVAlign::Middle,
            true,
        );
        let dot_color = match status {
            "updated" => green,
            "update" => red,
            _ => muted,
        };
        b.circle(st_x + 9.5, y + row_h / 2.0, 3.5, Some(dot_color), None);
        let status_color = if status == "unknown" {
            muted
        } else {
            sub_color
        };
        b.text(
            Rect::new(st_x + 16.0, y, st_text_w, row_h),
            &status_text,
            10.5,
            status_color,
            false,
            TextAlign::Left,
            TextVAlign::Middle,
            true,
        );
        if downloaded {
            let pill_w = b.text_width(&downloaded_label, 10.0, false) + 16.0;
            let px = (act_x + act_w - 6.0 - pill_w).max(act_x + 1.0);
            b.pill(px, y + (row_h - 20.0) / 2.0, &downloaded_label, "green");
        } else if show_download {
            let bx = (act_x + act_w - 6.0 - download_btn_w).max(act_x + 1.0);
            let id = sstr(entry, &["id"]);
            b.button(
                bx,
                y + (row_h - 30.0) / 2.0,
                &download_label,
                Some("download"),
                ButtonStyle::Secondary,
                Some(cmd_action(
                    cmd::DRIVERS_DOWNLOAD,
                    json!({ "id": id }),
                    "drivers",
                )),
                false,
            );
        }
        y += row_h;
    }
    let stroke = b.theme.stroke;
    b.line(b.left, y, b.left + b.width, y, stroke, 1.0);
    b.y = y + 4.0;
}

fn entries_card(
    b: &mut Builder,
    lang: Lang,
    icon: &str,
    color: &str,
    title: &str,
    badge: Option<(&str, &str)>,
    entries: &[&Value],
) {
    b.card(|c| {
        c.card_head_with_badge(icon, color, title, badge);
        if entries.is_empty() {
            let empty = tr(lang, "drivers.empty");
            c.empty(&empty);
        } else {
            render_table(c, lang, entries);
        }
    });
}

fn transfer_card(b: &mut Builder, lang: Lang, drivers: &Value, busy: bool, progress: Option<f64>) {
    let title = tr(lang, "drivers.transfer.title");
    let export_label = tr(lang, "drivers.transfer.export");
    let export_folder_label = tr(lang, "drivers.transfer.exportFolder");
    let export_desc = tr(lang, "drivers.transfer.exportDesc");
    let import_label = tr(lang, "drivers.transfer.import");
    let import_folder_label = tr(lang, "drivers.transfer.importFolder");
    let import_desc = tr(lang, "drivers.transfer.importDesc");
    let transfer_kind = sstr(drivers, &["transferKind"]);
    let last_result_text = drivers
        .get("lastResult")
        .filter(|value| value.is_object())
        .map(|result| {
            let key = result.get("textKey").and_then(Value::as_str).unwrap_or("");
            let count = result.get("packageCount").and_then(Value::as_i64);
            if key == "drivers.result.exported" {
                if let Some(count) = count {
                    return trf(
                        lang,
                        "drivers.result.exportedCount",
                        &[("count", count.to_string())],
                    );
                }
            }
            if key == "drivers.result.imported" {
                if let Some(count) = count {
                    return trf(
                        lang,
                        "drivers.result.importedCount",
                        &[("count", count.to_string())],
                    );
                }
            }
            if !key.is_empty() {
                tr(lang, key)
            } else {
                result
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            }
        })
        .unwrap_or_default();
    let uac_note = tr(lang, "drivers.transfer.uacNote");
    let download_note = tr(lang, "drivers.downloadNote");

    b.card(|c| {
        c.card_head("sync", "orange", &title, None);
        let y0 = c.y;
        let gap = 16.0;
        let col_w = ((c.width - gap) / 2.0).max(120.0);
        let left_x = c.left;
        let right_x = c.left + col_w + gap;

        let export_title_h = c.measure(&export_label, 12.0, true, col_w).1.max(16.0);
        let export_desc_h = c.measure(&export_desc, 10.5, false, col_w).1;
        let import_title_h = c.measure(&import_label, 12.0, true, col_w).1.max(16.0);
        let import_desc_h = c.measure(&import_desc, 10.5, false, col_w).1;

        let title_color = c.theme.sub;
        let muted = c.theme.muted;
        c.text(
            Rect::new(left_x, y0, col_w, export_title_h),
            &export_label,
            12.0,
            title_color,
            true,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        c.text(
            Rect::new(
                left_x,
                y0 + export_title_h + 4.0,
                col_w,
                export_desc_h + 1.0,
            ),
            &export_desc,
            10.5,
            muted,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        let export_btn_y = y0 + export_title_h + 4.0 + export_desc_h + 10.0;
        c.button(
            left_x,
            export_btn_y,
            &export_label,
            Some("upload"),
            ButtonStyle::Secondary,
            Some(cmd_action(cmd::DRIVERS_EXPORT, json!(null), "transfer")),
            busy,
        );
        let export_folder_btn_y = export_btn_y + 34.0;
        c.button(
            left_x,
            export_folder_btn_y,
            &export_folder_label,
            Some("folder"),
            ButtonStyle::Secondary,
            Some(cmd_action(cmd::DRIVERS_EXPORT_FOLDER, json!(null), "transfer")),
            busy,
        );

        c.text(
            Rect::new(right_x, y0, col_w, import_title_h),
            &import_label,
            12.0,
            title_color,
            true,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        c.text(
            Rect::new(
                right_x,
                y0 + import_title_h + 4.0,
                col_w,
                import_desc_h + 1.0,
            ),
            &import_desc,
            10.5,
            muted,
            false,
            TextAlign::Left,
            TextVAlign::Top,
            true,
        );
        let import_btn_y = y0 + import_title_h + 4.0 + import_desc_h + 10.0;
        c.button(
            right_x,
            import_btn_y,
            &import_label,
            Some("download"),
            ButtonStyle::Secondary,
            Some(cmd_action(cmd::DRIVERS_IMPORT, json!(null), "transfer")),
            busy,
        );
        let import_folder_btn_y = import_btn_y + 34.0;
        c.button(
            right_x,
            import_folder_btn_y,
            &import_folder_label,
            Some("folder"),
            ButtonStyle::Secondary,
            Some(cmd_action(cmd::DRIVERS_IMPORT_FOLDER, json!(null), "transfer")),
            busy,
        );

        c.y = (export_folder_btn_y + 30.0)
            .max(import_folder_btn_y + 30.0)
            + 14.0;

        if let Some(progress) = progress {
            let pct = progress.clamp(0.0, 100.0);
            let accent = c.theme.accent;
            c.progress_bar(pct as f32, accent, 6.0);
            let key = if transfer_kind == "export" {
                "drivers.transfer.progressExport"
            } else {
                "drivers.transfer.progressImport"
            };
            let label = trf(
                lang,
                key,
                &[("progress", format!("{}", pct.round() as i64))],
            );
            let h = c.measure(&label, 10.5, false, c.width).1;
            let y = c.y;
            let text_color = c.theme.sub;
            c.text(
                Rect::new(c.left, y, c.width, h + 1.0),
                &label,
                10.5,
                text_color,
                false,
                TextAlign::Left,
                TextVAlign::Top,
                true,
            );
            c.y = y + h + 8.0;
            let processed = drivers.get("transferProcessed").and_then(Value::as_u64);
            let total = drivers.get("transferTotal").and_then(Value::as_u64);
            if let (Some(processed), Some(total)) = (processed, total) {
                let current = sstr(drivers, &["transferCurrent"]);
                let detail = if current.is_empty() {
                    trf(
                        lang,
                        "drivers.transfer.count",
                        &[("processed", processed.to_string()), ("total", total.to_string())],
                    )
                } else {
                    trf(
                        lang,
                        "drivers.transfer.current",
                        &[
                            ("processed", processed.to_string()),
                            ("total", total.to_string()),
                            ("name", current),
                        ],
                    )
                };
                let detail_h = c.measure(&detail, 10.0, false, c.width).1;
                let detail_y = c.y;
                let muted = c.theme.muted;
                c.text(
                    Rect::new(c.left, detail_y, c.width, detail_h + 1.0),
                    &detail,
                    10.0,
                    muted,
                    false,
                    TextAlign::Left,
                    TextVAlign::Top,
                    true,
                );
                c.y = detail_y + detail_h + 8.0;
            }
        }
        if !last_result_text.is_empty() {
            c.hint_box(&last_result_text, false);
        }
        c.hint_box(&uac_note, true);
        c.note(&download_note);
        c.status_line("transfer");
    });
}

fn footer(b: &mut Builder, lang: Lang, drivers: &Value) {
    let model = sstr(drivers, &["model"]);
    let serial = sstr(drivers, &["serial"]);
    let model_text = trf(
        lang,
        "drivers.footer.model",
        &[(
            "model",
            if model.is_empty() {
                "—".to_string()
            } else {
                model
            },
        )],
    );
    let serial_text = trf(
        lang,
        "drivers.footer.serial",
        &[(
            "serial",
            if serial.is_empty() {
                "—".to_string()
            } else {
                serial
            },
        )],
    );
    let y = b.y;
    let half = ((b.width - 12.0) / 2.0).max(60.0);
    let h = b
        .measure(&model_text, 10.5, false, half)
        .1
        .max(b.measure(&serial_text, 10.5, false, half).1);
    let muted = b.theme.muted;
    b.text(
        Rect::new(b.left, y, half, h + 1.0),
        &model_text,
        10.5,
        muted,
        false,
        TextAlign::Left,
        TextVAlign::Top,
        true,
    );
    b.text(
        Rect::new(b.left + b.width - half, y, half, h + 1.0),
        &serial_text,
        10.5,
        muted,
        false,
        TextAlign::Right,
        TextVAlign::Top,
        true,
    );
    b.y = y + h + 6.0;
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
    let null = Value::Null;
    let drivers = state.get("drivers").unwrap_or(&null);
    let entries: Vec<&Value> = drivers
        .get("entries")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    let progress = drivers.get("progress").and_then(Value::as_f64);
    let busy = progress.is_some();
    let bios_entries: Vec<&Value> = entries
        .iter()
        .copied()
        .filter(|entry| sstr(entry, &["type"]) == "bios")
        .collect();
    let driver_entries: Vec<&Value> = entries
        .iter()
        .copied()
        .filter(|entry| sstr(entry, &["type"]) != "bios")
        .collect();
    let bios_version = sstr(drivers, &["biosVersion"]);
    let driver_count = format!("{}", driver_entries.len());

    region(
        gfx,
        theme,
        lang,
        "drivers",
        statuses,
        left,
        top,
        width,
        mouse,
        |b| {
            top_card(b, lang, drivers, &entries, busy);
            let bios_title = tr(lang, "drivers.biosTable");
            let bios_badge = if bios_version.is_empty() {
                None
            } else {
                Some((bios_version.as_str(), "blue"))
            };
            entries_card(
                b,
                lang,
                "cpu",
                "blue",
                &bios_title,
                bios_badge,
                &bios_entries,
            );
            let driver_title = tr(lang, "drivers.driverTable");
            entries_card(
                b,
                lang,
                "gpu",
                "purple",
                &driver_title,
                Some((driver_count.as_str(), "")),
                &driver_entries,
            );
            transfer_card(b, lang, drivers, busy, progress);
            footer(b, lang, drivers);
        },
    )
}

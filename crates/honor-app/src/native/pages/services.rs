//! HONOR services page: PC Manager services, QiAnXin protection, hardware
//! hotkey handling and the last operation result.

use serde_json::{json, Value};

use crate::native::gfx::{Cmd, Gfx, Rect, TextAlign, TextVAlign};
use crate::native::i18n::Lang;
use crate::native::theme::Theme;
use crate::native::widgets::{Builder, ButtonStyle, Hit, StatusMap};

use super::{caps, cmd, cmd_action, cmd_confirm, confirm, region, sbool, si64, value_at};

fn honor_card(b: &mut Builder<'_>, state: &Value) {
    let installed = sbool(state, &["services", "honor", "installed"]);
    let running = si64(state, &["services", "honor", "running"]);
    let total = si64(state, &["services", "honor", "total"]);
    let disabled = sbool(state, &["services", "honor", "disabled"]);

    b.card(|c| {
        let title = c.t("services.honor.title");
        let badge = if !installed {
            c.t("common.notInstalled")
        } else if disabled {
            c.t("services.honor.disabled")
        } else {
            c.tf(
                "services.honor.running",
                &[
                    ("running", running.to_string()),
                    ("total", total.to_string()),
                ],
            )
        };
        let tone = if !installed {
            ""
        } else if disabled {
            "orange"
        } else {
            "green"
        };
        c.card_head_with_badge("shield", "green", &title, Some((&badge, tone)));

        let desc = c.t("services.honor.desc");
        c.note(&desc);
        if !installed {
            let empty = c.t("services.notInstalled");
            c.empty(&empty);
        } else if disabled {
            let label = c.t("services.honor.enable");
            let y = c.y;
            let (_, height) = c.button(
                c.left,
                y,
                &label,
                Some("power"),
                ButtonStyle::Secondary,
                Some(cmd_action(
                    cmd::SERVICES_SET_HONOR,
                    json!(true),
                    "honor",
                )),
                false,
            );
            c.y = y + height + 10.0;
        } else {
            let label = c.t("services.honor.disable");
            let action = cmd_confirm(
                cmd::SERVICES_SET_HONOR,
                json!(false),
                "honor",
                confirm(
                    c.lang,
                    "services.honor.confirmTitle",
                    "services.honor.confirmBody",
                    "services.honor.disable",
                    true,
                ),
            );
            let y = c.y;
            let (_, height) = c.button(
                c.left,
                y,
                &label,
                Some("power"),
                ButtonStyle::Danger,
                Some(action),
                false,
            );
            c.y = y + height + 10.0;
        }
        let note = c.t("services.honor.note");
        c.note(&note);
        c.status_line("honor");
    });
}

fn qianxin_card(b: &mut Builder<'_>, state: &Value) {
    let installed = sbool(state, &["services", "qianxin", "installed"]);
    let enabled = sbool(state, &["services", "qianxin", "enabled"]);

    b.card(|c| {
        let title = c.t("services.qianxin.title");
        let badge = if !installed {
            c.t("common.notInstalled")
        } else if enabled {
            c.t("services.qianxin.enabled")
        } else {
            c.t("services.qianxin.disabled")
        };
        let tone = if !installed {
            ""
        } else if enabled {
            "green"
        } else {
            "orange"
        };
        c.card_head_with_badge("shield", "red", &title, Some((&badge, tone)));

        let desc = c.t("services.qianxin.desc");
        c.note(&desc);
        if !installed {
            let empty = c.t("services.notInstalled");
            c.empty(&empty);
        } else if enabled {
            let label = c.t("services.qianxin.disable");
            let action = cmd_confirm(
                cmd::SERVICES_SET_QIANXIN,
                json!(false),
                "qianxin",
                confirm(
                    c.lang,
                    "services.qianxin.confirmTitle",
                    "services.qianxin.confirmBody",
                    "services.qianxin.disable",
                    true,
                ),
            );
            let y = c.y;
            let (_, height) = c.button(
                c.left,
                y,
                &label,
                Some("power"),
                ButtonStyle::Danger,
                Some(action),
                false,
            );
            c.y = y + height + 10.0;
        } else {
            let label = c.t("services.qianxin.enable");
            let y = c.y;
            let (_, height) = c.button(
                c.left,
                y,
                &label,
                Some("power"),
                ButtonStyle::Secondary,
                Some(cmd_action(
                    cmd::SERVICES_SET_QIANXIN,
                    json!(true),
                    "qianxin",
                )),
                false,
            );
            c.y = y + height + 10.0;
        }
        c.status_line("qianxin");
    });
}

fn hotkeys_card(b: &mut Builder<'_>, state: &Value) {
    let enabled = sbool(state, &["services", "hotkeysEnabled"]);

    b.card(|c| {
        let title = c.t("services.hotkeys.title");
        c.card_head("power", "accent", &title, None);
        let desc = c.t("services.hotkeys.desc");
        c.note(&desc);
        let switch_title = c.t("services.hotkeys.switch");
        let switch_note = c.t("services.hotkeys.note");
        c.row_switch(
            Some(("keyboard", "accent")),
            &switch_title,
            Some(&switch_note),
            enabled,
            Some(cmd_action(
                cmd::SERVICES_SET_HARDWARE_HOTKEYS,
                json!(!enabled),
                "hotkeys",
            )),
        );
        c.status_line("hotkeys");
    });
}

fn last_card(b: &mut Builder<'_>, state: &Value) {
    let operation = value_at(state, &["services", "lastOperation"])
        .filter(|value| value.is_object());
    let time = operation
        .and_then(|value| value.get("time"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let text_key = operation
        .and_then(|value| value.get("textKey"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let text = operation
        .and_then(|value| value.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let outcome = operation
        .and_then(|value| value.get("outcome"))
        .and_then(Value::as_str)
        .unwrap_or("");

    b.card(|c| {
        let title = c.t("services.last.title");
        let meta = if time.is_empty() { None } else { Some(time) };
        c.card_head("pulse", "blue", &title, meta);
        match operation {
            Some(_) => {
                let body = if !text_key.is_empty() {
                    c.t(text_key)
                } else {
                    text.to_string()
                };
                if !body.is_empty() {
                    let (_, text_h) = c.measure(&body, 12.0, false, c.width);
                    let y = c.y;
                    let left = c.left;
                    let width = c.width;
                    let sub_color = c.theme.sub;
                    c.text(
                        Rect::new(left, y, width, text_h + 2.0),
                        &body,
                        12.0,
                        sub_color,
                        false,
                        TextAlign::Left,
                        TextVAlign::Top,
                        true,
                    );
                    c.y = y + text_h + 8.0;
                }
                let failed = outcome == "failed";
                let pill_text = c.t(if failed {
                    "status.failed"
                } else {
                    "status.applied"
                });
                let pill_y = c.y;
                c.pill(c.left, pill_y, &pill_text, if failed { "red" } else { "green" });
                c.y = pill_y + 20.0 + 8.0;
            }
            None => {
                let empty = c.t("services.last.empty");
                c.empty(&empty);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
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
) -> (Vec<Cmd>, Vec<Hit>, f32) {
    let gap = 16.0;
    let left_w = (width - gap) * 1.06 / 2.0;
    let right_w = (width - gap - left_w).max(0.0);
    let right_x = left + left_w + gap;

    let (mut cmds, mut hits, left_bottom) = region(
        gfx,
        theme,
        lang,
        "services",
        statuses,
        left,
        top,
        left_w,
        mouse,
        |b| {
            if caps(state, "honorServices") {
                honor_card(b, state);
            }
            if caps(state, "qianxin") {
                qianxin_card(b, state);
            }
        },
    );
    let (right_cmds, right_hits, right_bottom) = region(
        gfx,
        theme,
        lang,
        "services",
        statuses,
        right_x,
        top,
        right_w,
        mouse,
        |b| {
            if caps(state, "hardwareHotkeys") {
                hotkeys_card(b, state);
            }
            last_card(b, state);
        },
    );
    cmds.extend(right_cmds);
    hits.extend(right_hits);
    (cmds, hits, left_bottom.max(right_bottom))
}

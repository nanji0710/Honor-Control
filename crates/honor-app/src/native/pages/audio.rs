//! Audio page: speaker profiles, microphone pickup scenes and call noise
//! reduction.

use serde_json::{json, Value};

use crate::native::gfx::{Cmd, Gfx};
use crate::native::i18n::{tr, Lang};
use crate::native::theme::Theme;
use crate::native::widgets::{Builder, ChoiceTile, Hit, StatusMap};

use super::{caps, cmd, cmd_action, region, sbool, sstr, value_at};

fn speaker_meta(profile: &str) -> Option<(&'static str, &'static str)> {
    match profile {
        "dynamic" | "smart" | "auto" => Some(("sparkle", "teal")),
        "standard" => Some(("gauge", "blue")),
        "movie" => Some(("film", "orange")),
        "music" => Some(("music", "pink")),
        "game" => Some(("gamepad", "purple")),
        "call" => Some(("phone", "green")),
        _ => None,
    }
}

fn known_profiles(state: &Value) -> Vec<String> {
    value_at(state, &["audio", "speakerProfiles"])
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|profile| speaker_meta(profile).is_some())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn speaker_card(b: &mut Builder<'_>, state: &Value, profiles: &[String]) {
    let current = sstr(state, &["audio", "speakerProfile"]);

    b.card(|c| {
        let title = c.t("audio.speaker.title");
        let meta = if current.is_empty() {
            None
        } else {
            Some(c.t(&format!("speaker.{current}")))
        };
        c.card_head("volume", "orange", &title, meta.as_deref());
        let lang = c.lang;
        let tiles: Vec<ChoiceTile> = profiles
            .iter()
            .filter_map(|profile| {
                let (icon, color) = speaker_meta(profile)?;
                Some(ChoiceTile {
                    title: tr(lang, &format!("speaker.{profile}")),
                    desc: tr(lang, &format!("speaker.{profile}.desc")),
                    icon,
                    color,
                    selected: current == profile.as_str(),
                    action: cmd_action(
                        cmd::AUDIO_SET_SPEAKER_PROFILE,
                        json!(profile.as_str()),
                        "speaker",
                    ),
                    swatch: None,
                })
            })
            .collect();
        c.choice_tiles(3, &tiles);
        let note = c.t("audio.speaker.note");
        c.note(&note);
        c.status_line("speaker");
    });
}

fn mic_card(b: &mut Builder<'_>, state: &Value) {
    let current = sstr(state, &["audio", "micScene"]);

    b.card(|c| {
        let title = c.t("audio.mic.title");
        c.card_head("mic", "green", &title, None);
        let lang = c.lang;
        let tiles: Vec<ChoiceTile> = [
            ("Single", "mic", "green"),
            ("Group", "users", "blue"),
            ("Ambient", "waves", "purple"),
        ]
        .into_iter()
        .map(|(value, icon, color)| ChoiceTile {
            title: tr(lang, &format!("micScene.{value}")),
            desc: tr(lang, &format!("micScene.{value}.desc")),
            icon,
            color,
            selected: current == value,
            action: cmd_action(cmd::AUDIO_SET_MIC_SCENE, json!(value), "mic"),
            swatch: None,
        })
        .collect();
        c.choice_tiles(3, &tiles);
        let note = c.t("audio.mic.note");
        c.note(&note);
        c.status_line("mic");
    });
}

fn call_card(b: &mut Builder<'_>, state: &Value) {
    let call_noise = sbool(state, &["audio", "callNoise"]);

    b.card(|c| {
        let title = c.t("audio.callnoise.title");
        c.card_head("phone", "red", &title, None);
        let desc = c.t("audio.callnoise.desc");
        c.note(&desc);
        let switch_title = c.t("audio.callnoise.switch");
        let switch_note = c.t("audio.callnoise.note");
        c.row_switch(
            Some(("phone", "red")),
            &switch_title,
            Some(&switch_note),
            call_noise,
            Some(cmd_action(
                cmd::AUDIO_SET_CALL_NOISE,
                json!(!call_noise),
                "callnoise",
            )),
        );
        c.status_line("callnoise");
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
    let profiles = known_profiles(state);
    let show_speaker = caps(state, "speaker") && !profiles.is_empty();
    let show_mic = caps(state, "microphone");
    let show_call = caps(state, "callNoise");

    if !show_speaker && !show_mic && !show_call {
        return region(
            gfx,
            theme,
            lang,
            "audio",
            statuses,
            left,
            top,
            width,
            mouse,
            |b| {
                b.card(|c| {
                    let empty = c.t("common.notInstalled");
                    c.empty(&empty);
                });
            },
        );
    }

    let gap = 16.0;
    let left_w = (width - gap) * 1.06 / 2.0;
    let right_w = (width - gap - left_w).max(0.0);
    let right_x = left + left_w + gap;

    let (mut cmds, mut hits, left_bottom) = region(
        gfx,
        theme,
        lang,
        "audio",
        statuses,
        left,
        top,
        left_w,
        mouse,
        |b| {
            if show_speaker {
                speaker_card(b, state, &profiles);
            }
        },
    );
    let (right_cmds, right_hits, right_bottom) = region(
        gfx,
        theme,
        lang,
        "audio",
        statuses,
        right_x,
        top,
        right_w,
        mouse,
        |b| {
            if show_mic {
                mic_card(b, state);
            }
            if show_call {
                call_card(b, state);
            }
        },
    );
    cmds.extend(right_cmds);
    hits.extend(right_hits);
    (cmds, hits, left_bottom.max(right_bottom))
}

import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, cmdAttrs, choiceCard, switchBtn, cardHead, badge, note,
} from '../ui.js';

const SPEAKER_META = {
  dynamic: { icon: 'sparkle', color: 'cyan' },
  smart: { icon: 'sparkle', color: 'cyan' },
  auto: { icon: 'sparkle', color: 'cyan' },
  standard: { icon: 'gauge', color: 'blue' },
  movie: { icon: 'film', color: 'orange' },
  music: { icon: 'music', color: 'pink' },
  game: { icon: 'gamepad', color: 'purple' },
  call: { icon: 'phone', color: 'green' },
};
const MIC_SCENES = [
  { value: 'Single', icon: 'mic', color: 'green' },
  { value: 'Group', icon: 'users', color: 'blue' },
  { value: 'Ambient', icon: 'waves', color: 'purple' },
];

export default {
  id: 'audio',
  icon: 'volume',
  color: 'pink',
  titleKey: 'nav.audio',
  descKey: 'page.audio.desc',

  render(ctx) {
    const { t, state, caps } = ctx;
    const audio = state.audio;
    const profiles = (audio.speakerProfiles || []).filter((p) => SPEAKER_META[p]);

    const speakerCard = caps.speaker && profiles.length ? `<div class="card">
      ${cardHead({ iconName: 'volume', color: 'orange', title: t('audio.speaker.title'), meta: badge(t(`speaker.${audio.speakerProfile}`), 'orange') })}
      <div class="choice-group cols3 audio-grid">
        ${profiles.map((p) => choiceCard({
          selected: audio.speakerProfile === p, color: SPEAKER_META[p].color, iconName: SPEAKER_META[p].icon,
          title: t(`speaker.${p}`), desc: t(`speaker.${p}.desc`),
          attrs: cmdAttrs(CMD.AUDIO_SET_SPEAKER_PROFILE, p, { statusKey: 'speaker' }),
        })).join('')}
      </div>
      ${note(esc(t('audio.speaker.note')))}
      ${ctx.statusHtml('speaker')}
    </div>` : '';

    const micCard = caps.microphone ? `<div class="card">
      ${cardHead({ iconName: 'mic', color: 'green', title: t('audio.mic.title') })}
      <div class="choice-group cols3">
        ${MIC_SCENES.map((m) => choiceCard({
          selected: audio.micScene === m.value, color: m.color, iconName: m.icon,
          title: t(`micScene.${m.value}`), desc: t(`micScene.${m.value}.desc`),
          attrs: cmdAttrs(CMD.AUDIO_SET_MIC_SCENE, m.value, { statusKey: 'mic' }),
        })).join('')}
      </div>
      ${note(esc(t('audio.mic.note')))}
      ${ctx.statusHtml('mic')}
    </div>` : '';

    const callCard = caps.callNoise ? `<div class="card">
      ${cardHead({ iconName: 'phone', color: 'red', title: t('audio.callnoise.title') })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('audio.callnoise.desc'))}</span></p>
      <div class="row" style="padding-top:0">
        <span class="tile red">${icon('phone')}</span>
        <div class="row-t"><b>${esc(t('audio.callnoise.switch'))}</b><small>${esc(t('audio.callnoise.note'))}</small></div>
        ${switchBtn({
          checked: audio.callNoise, label: t('audio.callnoise.switch'),
          attrs: cmdAttrs(CMD.AUDIO_SET_CALL_NOISE, !audio.callNoise, { statusKey: 'callnoise' }),
        })}
      </div>
      ${ctx.statusHtml('callnoise')}
    </div>` : '';

    if (!speakerCard && !micCard && !callCard) return `<div class="card"><div class="empty">${esc(t('common.notInstalled'))}</div></div>`;

    return `<div class="two-col">
      <div class="stack">${speakerCard}</div>
      <div class="stack">${micCard}${callCard}</div>
    </div>`;
  },

  bind() {},
  reset() {},
};

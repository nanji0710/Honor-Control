import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, escAttr, cmdAttrs, seg, choiceCard, switchBtn, sliderRow, cardHead, badge, note, hintBox,
} from '../ui.js';

const COLOR_MODES = [
  { id: 'native', grad: 'linear-gradient(135deg,#64748b,#94a3b8 55%,#cbd5e1)' },
  { id: 'srgb', grad: 'linear-gradient(135deg,#2563eb,#0ea5e9 52%,#8b5cf6)' },
  { id: 'p3', grad: 'linear-gradient(135deg,#ec4899,#8b5cf6 38%,#06b6d4 72%,#22c55e)' },
  { id: 'cinema_d65', grad: 'linear-gradient(135deg,#0f172a,#b45309 55%,#fbbf24)' },
  { id: 'cinema_dci', grad: 'linear-gradient(135deg,#1e1b4b,#be123c 55%,#fb923c)' },
  { id: 'graphic_design', grad: 'linear-gradient(135deg,#0ea5e9,#14b8a6 55%,#22c55e)' },
  { id: 'hdtv', grad: 'linear-gradient(135deg,#1d4ed8,#0284c7 55%,#38bdf8)' },
  { id: 'sdtv', grad: 'linear-gradient(135deg,#7c3aed,#db2777 55%,#f59e0b)' },
  { id: 'sdtv_9300', grad: 'linear-gradient(135deg,#0f766e,#0ea5e9 55%,#a78bfa)' },
  { id: 'sdtv_pal', grad: 'linear-gradient(135deg,#b91c1c,#f59e0b 55%,#fde68a)' },
  { id: 'photo_print', grad: 'linear-gradient(135deg,#059669,#84cc16 55%,#f59e0b)' },
  { id: 'game_pro', grad: 'linear-gradient(135deg,#dc2626,#f97316 45%,#7c3aed)' },
  { id: 'magic_p3', grad: 'linear-gradient(135deg,#2563eb,#a855f7 50%,#ec4899)' },
  { id: 'magic_vivid', grad: 'linear-gradient(135deg,#f43f5e,#f59e0b 45%,#22c55e 80%,#0ea5e9)' },
];
const COLOR_MAP = new Map(COLOR_MODES.map((m) => [m.id, m]));
const KEEP_AWAKE_MINUTES = [15, 30, 60, 120, 0];
const EYE_PRESETS = ['Cool', 'Standard', 'Warm'];
const EYE_SCHEDULE = ['off', 'sun', 'custom'];
const SCREEN_MODES = [
  { value: 'Off', icon: 'display', color: 'blue' },
  { value: 'Ebook', icon: 'book', color: 'teal' },
  { value: 'Comfort', icon: 'comfort', color: 'orange' },
];

function keepAwakeLabel(minutes, t) {
  if (!minutes) return t('common.forever');
  if (minutes % 60 === 0) return t('common.hours', { n: minutes / 60 });
  return t('common.minutes', { n: minutes });
}

export default {
  id: 'display',
  icon: 'display',
  color: 'cyan',
  titleKey: 'nav.display',
  descKey: 'page.display.desc',

  render(ctx) {
    const { t, state, caps } = ctx;
    const disp = state.display;
    const eye = disp.eyeCare;
    const rates = disp.supportedRates || [];

    // --- refresh rate ---
    const refreshCard = caps.refreshRate ? `<div class="card">
      ${cardHead({
        iconName: 'rotate', color: 'blue', title: t('display.refresh.title'),
        meta: badge(state.device.batteryCharging ? t('display.refresh.metaAc') : t('display.refresh.metaBattery'), state.device.batteryCharging ? 'blue' : 'orange'),
      })}
      <div class="big-read"><b>${Number(disp.currentRate)}</b><span>Hz</span><i>${esc(t('display.resolution', { w: disp.width, h: disp.height, bits: disp.bitDepth }))}</i></div>
      ${seg({
        label: t('display.refresh.title'),
        options: rates.map((r) => ({
          text: `${r} Hz`, selected: Number(disp.currentRate) === Number(r),
          attrs: cmdAttrs(CMD.DISPLAY_SET_REFRESH_RATE, Number(r), { statusKey: 'refresh' }),
        })),
      })}
      <div class="row" style="margin-top:8px">
        <div class="row-t"><b>${esc(t('display.refresh.auto'))}</b><small>${esc(t('display.refresh.autoDesc'))}</small></div>
        ${switchBtn({
          checked: disp.refreshAuto, label: t('display.refresh.auto'),
          attrs: cmdAttrs(CMD.DISPLAY_SET_REFRESH_RULES, { auto: !disp.refreshAuto, batteryRate: disp.batteryRate, acRate: disp.acRate, skipFullscreen: disp.skipFullscreen }, { statusKey: 'refresh' }),
        })}
      </div>
      ${disp.refreshAuto ? `<div class="sub-label">${esc(t('display.refresh.onBattery'))}</div>
      ${seg({
        label: t('display.refresh.onBattery'),
        options: rates.map((r) => ({
          text: `${r} Hz`, selected: Number(disp.batteryRate) === Number(r),
          attrs: cmdAttrs(CMD.DISPLAY_SET_REFRESH_RULES, { auto: true, batteryRate: Number(r), acRate: disp.acRate, skipFullscreen: disp.skipFullscreen }, { statusKey: 'refresh' }),
        })),
      })}
      <div class="sub-label">${esc(t('display.refresh.onAc'))}</div>
      ${seg({
        label: t('display.refresh.onAc'),
        options: rates.map((r) => ({
          text: `${r} Hz`, selected: Number(disp.acRate) === Number(r),
          attrs: cmdAttrs(CMD.DISPLAY_SET_REFRESH_RULES, { auto: true, batteryRate: disp.batteryRate, acRate: Number(r), skipFullscreen: disp.skipFullscreen }, { statusKey: 'refresh' }),
        })),
      })}
      <div class="row">
        <div class="row-t"><b>${esc(t('display.refresh.skipFullscreen'))}</b><small>${esc(t('display.refresh.skipFullscreenDesc'))}</small></div>
        ${switchBtn({
          checked: disp.skipFullscreen, label: t('display.refresh.skipFullscreen'),
          attrs: cmdAttrs(CMD.DISPLAY_SET_REFRESH_RULES, { auto: disp.refreshAuto, batteryRate: disp.batteryRate, acRate: disp.acRate, skipFullscreen: !disp.skipFullscreen }, { statusKey: 'refresh' }),
        })}
      </div>` : ''}
      ${note(esc(t('display.refresh.note')))}
      ${ctx.statusHtml('refresh')}
    </div>` : '';

    // --- keep awake ---
    const k = disp.keepAwake;
    const keepCard = caps.keepAwake ? `<div class="card">
      ${cardHead({
        iconName: 'awake', color: 'cyan', title: t('display.keepawake.title'),
        right: switchBtn({
          checked: k.enabled, label: t('display.keepawake.enable'),
          attrs: cmdAttrs(CMD.DISPLAY_SET_KEEP_AWAKE, { ...k, enabled: !k.enabled }, { statusKey: 'awake' }),
        }),
      })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('display.keepawake.desc'))}</span></p>
      <div class="sub-label" style="margin-top:0">${esc(t('display.keepawake.duration'))}</div>
      ${seg({
        label: t('display.keepawake.duration'),
        options: KEEP_AWAKE_MINUTES.map((m) => ({
          text: esc(keepAwakeLabel(m, t)), selected: Number(k.minutes) === m,
          attrs: cmdAttrs(CMD.DISPLAY_SET_KEEP_AWAKE, { ...k, minutes: m }, { statusKey: 'awake' }),
        })),
      })}
      <div class="row">
        <div class="row-t"><b>${esc(t('display.keepawake.stopUnplug'))}</b><small>${esc(t('display.keepawake.stopUnplugDesc'))}</small></div>
        ${switchBtn({
          checked: k.stopOnUnplug, label: t('display.keepawake.stopUnplug'),
          attrs: cmdAttrs(CMD.DISPLAY_SET_KEEP_AWAKE, { ...k, stopOnUnplug: !k.stopOnUnplug }, { statusKey: 'awake' }),
        })}
      </div>
      ${note(esc(t('display.keepawake.note')))}
      ${ctx.statusHtml('awake')}
    </div>` : '';

    // --- external monitors ---
    const monitors = disp.externalMonitors || [];
    const externalCard = caps.externalBrightness ? `<div class="card">
      ${cardHead({ iconName: 'display', color: 'purple', title: t('display.external.title'), meta: monitors.length ? badge(monitors.map((m) => m.connection).join(' · '), 'green') : '' })}
      ${monitors.length === 0 ? `<div class="empty">${esc(t('display.external.empty'))}</div>` : monitors.map((mon) => `
        <div class="row" style="padding-top:0">
          <span class="tile purple">${icon('display')}</span>
          <div class="row-t"><b>${esc(mon.name)}</b><small>${esc(t('display.external.rate', { res: mon.resolution, rate: mon.rate, conn: mon.connection }))}</small></div>
        </div>
        ${sliderRow({
          color: 'orange', label: t('display.external.brightness'), out: `ext-${mon.id}`,
          min: 0, max: 100, step: 1, value: mon.brightness, unit: '%',
          inputAttrs: ` data-cmd="${CMD.DISPLAY_SET_EXTERNAL_BRIGHTNESS}" data-value-key="brightness" data-extra="${escAttr(JSON.stringify({ id: mon.id }))}" data-status-key="external"`,
        })}`).join('')}
      <div class="row">
        <div class="row-t"><b>${esc(t('display.external.sync'))}</b><small>${esc(t('display.external.syncDesc'))}</small></div>
        ${switchBtn({
          checked: disp.externalSync, label: t('display.external.sync'),
          attrs: cmdAttrs(CMD.DISPLAY_SET_EXTERNAL_SYNC, !disp.externalSync, { statusKey: 'external' }),
        })}
      </div>
      ${note(esc(t('display.external.note')))}
      ${ctx.statusHtml('external')}
    </div>` : '';

    // --- colour modes ---
    const availableColors = (disp.colorModesAvailable || []).map((id) => COLOR_MAP.get(id)).filter(Boolean);
    const colorCard = caps.colorModes ? `<div class="card">
      ${cardHead({ iconName: 'palette', color: 'pink', title: t('color.title'), meta: t('color.meta') })}
      <div class="color-grid">
        ${availableColors.map((mode) => choiceCard({
          selected: disp.colorMode === mode.id, color: 'pink', swatch: mode.grad,
          title: t(`color.${mode.id}.name`), desc: t(`color.${mode.id}.desc`), className: 'cmode',
          attrs: cmdAttrs(CMD.DISPLAY_SET_COLOR_MODE, mode.id, { statusKey: 'color' }),
        })).join('')}
      </div>
      <div class="profile-row">
        <span class="tile ${disp.colorProfileMissing ? 'red' : 'green'}">${icon('shield')}</span>
        <div class="row-t"><b>${esc(t('color.profile.title'))}</b><small>${esc(disp.colorProfileMissing ? t('color.profile.missing') : t('color.profile.ok'))}</small></div>
        <button type="button" class="btn sm ${disp.colorProfileMissing ? 'pri' : 'sec'}"${cmdAttrs(CMD.DISPLAY_RESTORE_COLOR_PROFILE, null, {
          statusKey: 'color',
          confirm: { title: t('color.confirmTitle'), body: t('color.confirmBody'), ok: t('color.profile.restore') },
        })}>${esc(t('color.profile.restore'))}</button>
      </div>
      ${note(esc(t('color.note')))}
      ${ctx.statusHtml('color')}
    </div>` : '';

    // --- eye comfort ---
    const eyeCard = caps.eyeCare ? `<div class="card">
      ${cardHead({
        iconName: 'eye', color: 'teal', title: t('display.eye.title'),
        right: switchBtn({
          checked: eye.enabled, label: t('display.eye.enable'),
          attrs: cmdAttrs(CMD.EYECARE_SET_ENABLED, !eye.enabled, { statusKey: 'eye' }),
        }),
      })}
      ${disp.hdrEnabled ? hintBox(esc(t('display.eye.hdrNotice')), { warn: true }) : ''}
      <div class="eye-preview">
        <div class="ep cool"><span>${esc(t('display.eye.previewCool'))}</span></div>
        <div class="ep warm"><span>${esc(t('display.eye.previewWarm'))}</span></div>
      </div>
      <div class="sub-label" style="margin-top:0">${esc(t('display.eye.preset'))}</div>
      ${seg({
        label: t('display.eye.preset'),
        options: EYE_PRESETS.map((p) => ({
          text: esc(t(`display.eye.preset.${p}`)), selected: eye.preset === p,
          attrs: cmdAttrs(CMD.EYECARE_SET_PRESET, p, { statusKey: 'eye' }),
        })),
      })}
      ${sliderRow({
        color: 'cyan', label: t('display.eye.temperature'), desc: t('display.eye.temperatureDesc'),
        out: 'eye-temp', min: 0, max: 100, step: 1, value: eye.temperature, unit: '%',
        inputAttrs: ` data-cmd="${CMD.EYECARE_SET_TEMPERATURE}" data-status-key="eye"`,
      })}
      ${caps.naturalLight ? `<div class="row">
        <div class="row-t"><b>${esc(t('display.eye.natural'))}</b><small>${esc(t('display.eye.naturalDesc'))}</small></div>
        ${switchBtn({
          checked: eye.naturalLight, label: t('display.eye.natural'),
          attrs: cmdAttrs(CMD.EYECARE_SET_NATURAL_LIGHT, !eye.naturalLight, { statusKey: 'eye' }),
        })}
      </div>` : ''}
      ${caps.eyeCareSchedule ? `<div class="sub-label">${esc(t('display.eye.schedule'))}<span class="r">${esc(t('display.eye.scheduleDesc'))}</span></div>
      ${seg({
        label: t('display.eye.schedule'),
        options: EYE_SCHEDULE.map((m) => ({
          text: esc(t(`display.eye.schedule.${m}`)), selected: eye.schedule.mode === m,
          attrs: cmdAttrs(CMD.EYECARE_SET_SCHEDULE, { ...eye.schedule, mode: m }, { statusKey: 'eye' }),
        })),
      })}
      ${eye.schedule.mode === 'custom' ? `<div class="time-row">
        <input class="input-time" type="time" value="${escAttr(eye.schedule.start)}" data-eye-field="start" aria-label="${escAttr(t('display.eye.start'))}">
        <span class="sep">–</span>
        <input class="input-time" type="time" value="${escAttr(eye.schedule.end)}" data-eye-field="end" aria-label="${escAttr(t('display.eye.end'))}">
      </div>` : ''}` : ''}
      ${note(esc(t('display.eye.note')))}
      ${ctx.statusHtml('eye')}
    </div>` : '';

    // --- screen modes ---
    const screenModeCard = caps.screenModes ? `<div class="card">
      ${cardHead({ iconName: 'book', color: 'teal', title: t('display.screenmode.title') })}
      <div class="choice-group cols3">
        ${SCREEN_MODES.map((m) => choiceCard({
          selected: disp.screenMode === m.value, color: m.color, iconName: m.icon,
          title: t(`screenmode.${m.value}`), desc: t(`screenmode.${m.value}.desc`),
          attrs: cmdAttrs(CMD.EYECARE_SET_SCREEN_MODE, m.value, { statusKey: 'screenmode' }),
        })).join('')}
      </div>
      ${note(esc(t('display.screenmode.note')))}
      ${ctx.statusHtml('screenmode')}
    </div>` : '';

    return `<div class="two-col">
      <div class="stack">${refreshCard}${keepCard}${externalCard}</div>
      <div class="stack">${colorCard}${eyeCard}${screenModeCard}</div>
    </div>`;
  },

  bind(host, ctx) {
    host.addEventListener('change', (e) => {
      const el = e.target;
      if (el.matches('input[data-eye-field]')) {
        const sched = ctx.state.display.eyeCare.schedule;
        ctx.run(CMD.EYECARE_SET_SCHEDULE, { ...sched, [el.dataset.eyeField]: el.value }, { statusKey: 'eye' });
      }
    });
  },

  reset() {},
};

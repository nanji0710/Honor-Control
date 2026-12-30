import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, escAttr, cmdAttrs, seg, choiceCard, switchBtn, cardHead, badge, note, hintBox,
} from '../ui.js';

const BACKLIGHT = ['Off', 'Low', 'High'];
const TIMEOUTS = [15, 30, 60, 120, 300];
const FN_MODES = ['Multimedia', 'FunctionKeys'];
const WIN_MODES = ['Normal', 'BlockStandalone', 'BlockAll'];
const HOTKEY_KEYS = ['F7', 'F8', 'F10', 'F12', 'FnR', 'Yoyo'];
const HOTKEY_ACTIONS = [
  'None', 'MicMute', 'Camera', 'Screenshot', 'ControlPanel', 'RefreshRate', 'PerformanceMode',
  'EyeCare', 'BrightnessUp', 'BrightnessDown', 'BacklightCycle', 'Touchscreen', 'VolumeUp',
  'VolumeDown', 'VolumeMute', 'PlayPause', 'NextTrack', 'PreviousTrack', 'LockScreen',
  'ScreenOff', 'Calculator', 'SystemTheme', 'KeepAwake', 'WinKeyLock',
];
const GESTURES = [
  { key: 'brightness', icon: 'bright', color: 'blue' },
  { key: 'volume', icon: 'volume', color: 'cyan' },
  { key: 'controlCenter', icon: 'window', color: 'purple' },
  { key: 'windowCorners', icon: 'grid', color: 'orange' },
];
const KEYCAPS = [
  { label: 'Esc', text: 'Esc' },
  { label: 'F1', icon: 'mute' }, { label: 'F2', icon: 'volume' }, { label: 'F3', icon: 'volume' },
  { label: 'F4', icon: 'mic' }, { label: 'F5', icon: 'bright' }, { label: 'F6', icon: 'bright' },
  { label: 'F7', icon: 'display', mapped: true }, { label: 'F8', icon: 'plane', mapped: true },
  { label: 'F9', icon: 'settings' }, { label: 'F10', icon: 'shot', mapped: true },
  { label: 'F11', icon: 'lock' }, { label: 'F12', icon: 'rocket', mapped: true },
  { label: 'Del', icon: 'close' },
];

export default {
  id: 'keyboard',
  icon: 'keyboard',
  color: 'purple',
  titleKey: 'nav.keyboard',
  descKey: 'page.keyboard.desc',

  render(ctx) {
    const { t, state, caps } = ctx;
    const d = state.device;
    const sched = d.backlightSchedule;

    // --- backlight ---
    const timeoutList = TIMEOUTS.includes(d.backlightTimeoutSec) ? TIMEOUTS : [...TIMEOUTS, d.backlightTimeoutSec].sort((a, b) => a - b);
    const backlightCard = caps.backlight ? `<div class="card">
      ${cardHead({ iconName: 'keyboard', color: 'purple', title: t('keyboard.backlight.title'), meta: badge(t(`backlight.${d.backlightLevel}`), 'purple') })}
      <div class="kb">
        <div class="kb-grid">
          ${KEYCAPS.map((k) => `<div class="key${k.mapped ? ' mapped' : ''}"><span class="kl">${esc(k.label)}</span>${k.icon ? icon(k.icon) : `<span class="ktx">${esc(k.text)}</span>`}</div>`).join('')}
        </div>
        <div class="kb-legend">${esc(t('keyboard.backlight.legend'))}</div>
      </div>
      <div class="sub-label">${esc(t('keyboard.backlight.level'))}</div>
      ${seg({
        label: t('keyboard.backlight.level'),
        options: BACKLIGHT.map((lv) => ({
          text: esc(t(`backlight.${lv}`)), selected: d.backlightLevel === lv,
          attrs: cmdAttrs(CMD.KEYBOARD_SET_BACKLIGHT, lv, { statusKey: 'backlight' }),
        })),
      })}
      <div class="sub-label">${esc(t('keyboard.backlight.timeout'))}<span class="r">${esc(t('keyboard.backlight.timeoutDesc'))}</span></div>
      ${seg({
        label: t('keyboard.backlight.timeout'),
        options: timeoutList.map((sec) => ({
          text: esc(t('common.seconds', { n: sec })), selected: Number(d.backlightTimeoutSec) === sec,
          attrs: cmdAttrs(CMD.KEYBOARD_SET_BACKLIGHT_TIMEOUT, sec, { statusKey: 'backlight' }),
        })),
      })}
      ${caps.backlightSchedule ? `<div class="sub-label">${esc(t('keyboard.backlight.schedule'))}<span class="r">${esc(t('keyboard.backlight.scheduleDesc'))}</span></div>
      <div class="row" style="padding-top:0">
        <div class="row-t"><b>${esc(t('keyboard.backlight.scheduleEnable'))}</b></div>
        ${switchBtn({
          checked: sched.enabled, label: t('keyboard.backlight.scheduleEnable'),
          attrs: cmdAttrs(CMD.KEYBOARD_SET_BACKLIGHT_SCHEDULE, { ...sched, enabled: !sched.enabled }, { statusKey: 'backlight' }),
        })}
      </div>
      <div class="schedule-grid">
        <label>${esc(t('keyboard.backlight.scheduleStart'))}<input class="input-time" type="time" value="${escAttr(sched.start)}" data-sched-field="start" aria-label="${escAttr(t('keyboard.backlight.scheduleStart'))}"${sched.enabled ? '' : ' disabled'}></label>
        <label>${esc(t('keyboard.backlight.scheduleEnd'))}<input class="input-time" type="time" value="${escAttr(sched.end)}" data-sched-field="end" aria-label="${escAttr(t('keyboard.backlight.scheduleEnd'))}"${sched.enabled ? '' : ' disabled'}></label>
      </div>
      <div class="sub-label">${esc(t('keyboard.backlight.scheduleLevel'))}</div>
      ${seg({
        label: t('keyboard.backlight.scheduleLevel'),
        options: BACKLIGHT.map((lv) => ({
          text: esc(t(`backlight.${lv}`)), selected: sched.level === lv,
          attrs: cmdAttrs(CMD.KEYBOARD_SET_BACKLIGHT_SCHEDULE, { ...sched, level: lv }, { statusKey: 'backlight' }),
        })),
      })}` : ''}
      ${note(esc(t('keyboard.backlight.note')))}
      ${ctx.statusHtml('backlight')}
    </div>` : '';

    // --- Fn & hotkeys ---
    const fnCard = (caps.fnLock || caps.hotkeys) ? `<div class="card">
      ${cardHead({ iconName: 'sync', color: 'blue', title: t('keyboard.fn.title'), meta: t('keyboard.fn.meta') })}
      ${caps.fnLock ? `${seg({
        label: t('keyboard.fn.title'),
        options: FN_MODES.map((m) => ({
          text: esc(t(`fnlock.${m}`)), selected: d.fnLock === m,
          attrs: cmdAttrs(CMD.KEYBOARD_SET_FN_LOCK, m, { statusKey: 'fn' }),
        })),
      })}
      ${note(esc(t('keyboard.fn.note')))}` : ''}
      ${caps.hotkeys ? `<div class="sub-label">${esc(t('keyboard.hotkeys.title'))}<span class="r">${esc(t('keyboard.hotkeys.meta'))}</span></div>
      <div class="rows">
        ${HOTKEY_KEYS.map((key) => `<div class="row">
          <span class="keychip">${esc(t(`hotkeys.key.${key}`))}</span>
          <div class="row-t"><b>${esc(t(`hotkeys.default.${key}`))}</b></div>
          <span class="select-wrap"><select data-hotkey="${key}" aria-label="${escAttr(`${t(`hotkeys.key.${key}`)}: ${t(`hotkeys.default.${key}`)}`)}">
            ${HOTKEY_ACTIONS.map((a) => `<option value="${a}"${d.hotkeys[key] === a ? ' selected' : ''}>${esc(t(`hotkey.action.${a}`))}</option>`).join('')}
          </select>${icon('chevron')}</span>
        </div>`).join('')}
      </div>
      ${note(esc(t('keyboard.hotkeys.note')))}` : ''}
      ${ctx.statusHtml('fn')}
      ${ctx.statusHtml('hotkeys')}
    </div>` : '';

    // --- Windows key ---
    const winkeyCard = caps.winKeyLock ? `<div class="card">
      ${cardHead({ iconName: 'lock', color: 'red', title: t('keyboard.winkey.title'), meta: t('keyboard.winkey.meta') })}
      <div class="choice-group cols3">
        ${WIN_MODES.map((m, i) => choiceCard({
          selected: d.winKeyLock === m,
          color: ['green', 'orange', 'red'][i],
          iconName: ['check', 'lock', 'close'][i],
          title: t(`winkey.${m}`), desc: t(`winkey.${m}.desc`),
          attrs: cmdAttrs(CMD.KEYBOARD_SET_WIN_KEY_LOCK, m, { statusKey: 'winkey' }),
        })).join('')}
      </div>
      <div class="row" style="margin-top:6px">
        <div class="row-t"><b>${esc(t('keyboard.winkey.ctrlWin'))}</b><small>${esc(t('keyboard.winkey.ctrlWinDesc'))}</small></div>
        ${switchBtn({
          checked: d.ctrlWinToggle, label: t('keyboard.winkey.ctrlWin'),
          attrs: cmdAttrs(CMD.KEYBOARD_SET_CTRL_WIN_TOGGLE, !d.ctrlWinToggle, { statusKey: 'winkey' }),
        })}
      </div>
      ${note(esc(t('keyboard.winkey.note')))}
      ${ctx.statusHtml('winkey')}
    </div>` : '';

    // --- gestures ---
    const gesturesCard = caps.touchpad ? `<div class="card">
      ${cardHead({ iconName: 'touch', color: 'teal', title: t('touch.gestures.title'), meta: t('touch.gestures.meta') })}
      ${d.touchpad.generation === 'new' ? hintBox(esc(t('touch.gestures.newGenNote'))) : ''}
      <div class="rows">
        ${GESTURES.map((g) => {
          const on = !!d.touchpad.gestures[g.key];
          return `<div class="row">
            <span class="tile ${g.color}">${icon(g.icon)}</span>
            <div class="row-t"><b>${esc(t(`gesture.${g.key}`))}</b><small>${esc(t(`gesture.${g.key}.desc`))}</small></div>
            ${switchBtn({
              checked: on, label: t(`gesture.${g.key}`),
              attrs: cmdAttrs(CMD.TOUCHPAD_SET_GESTURE, { gesture: g.key, enabled: !on }, { statusKey: 'gestures' }),
            })}
          </div>`;
        }).join('')}
      </div>
      ${note(esc(t('touch.gestures.note')))}
      ${ctx.statusHtml('gestures')}
    </div>` : '';

    // --- ForcePad feel ---
    const feelCard = caps.forcePad ? `<div class="card">
      ${cardHead({ iconName: 'touch', color: 'pink', title: t('touch.feel.title'), meta: t('touch.feel.meta') })}
      <div class="sub-label" style="margin-top:0">${esc(t('touch.feel.pressure'))}</div>
      ${seg({
        label: t('touch.feel.pressure'),
        options: ['Low', 'High'].map((lv) => ({
          text: esc(t(`touch.feel.${lv.toLowerCase()}`)), selected: d.touchpad.pressure === lv,
          attrs: cmdAttrs(CMD.TOUCHPAD_SET_PRESSURE, lv, { statusKey: 'feel' }),
        })),
      })}
      <div class="sub-label">${esc(t('touch.feel.haptics'))}</div>
      ${seg({
        label: t('touch.feel.haptics'),
        options: ['Low', 'Medium', 'High'].map((lv) => ({
          text: esc(t(`touch.feel.${lv.toLowerCase()}`)), selected: d.touchpad.haptics === lv,
          attrs: cmdAttrs(CMD.TOUCHPAD_SET_HAPTICS, lv, { statusKey: 'feel' }),
        })),
      })}
      ${note(esc(t('touch.feel.note')))}
      ${ctx.statusHtml('feel')}
    </div>` : '';

    // --- touchscreen ---
    const touchscreenCard = caps.touchscreen ? `<div class="card">
      ${cardHead({ iconName: 'touch', color: 'cyan', title: t('touch.touchscreen.title') })}
      <div class="row" style="padding-top:0">
        <span class="tile cyan">${icon('touch')}</span>
        <div class="row-t"><b>${esc(t('touch.touchscreen.switch'))}</b><small>${esc(t('touch.touchscreen.desc'))}</small></div>
        ${switchBtn({
          checked: d.touchscreen, label: t('touch.touchscreen.switch'),
          attrs: cmdAttrs(CMD.TOUCHPAD_SET_TOUCHSCREEN, !d.touchscreen, { statusKey: 'touchscreen' }),
        })}
      </div>
      ${note(esc(t('touch.touchscreen.note')))}
      ${ctx.statusHtml('touchscreen')}
    </div>` : '';

    return `<div class="two-col">
      <div class="stack">${backlightCard}${fnCard}${winkeyCard}</div>
      <div class="stack">${gesturesCard}${feelCard}${touchscreenCard}</div>
    </div>`;
  },

  bind(host, ctx) {
    host.addEventListener('change', (e) => {
      const el = e.target;
      if (el.matches('select[data-hotkey]')) {
        ctx.run(CMD.KEYBOARD_SET_HOTKEY, { key: el.dataset.hotkey, action: el.value }, { statusKey: 'hotkeys' });
      } else if (el.matches('input[data-sched-field]')) {
        const sched = ctx.state.device.backlightSchedule;
        ctx.run(CMD.KEYBOARD_SET_BACKLIGHT_SCHEDULE, { ...sched, [el.dataset.schedField]: el.value }, { statusKey: 'backlight' });
      }
    });
  },

  reset() {},
};

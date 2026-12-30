import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, cmdAttrs, switchBtn, cardHead, badge, note,
} from '../ui.js';

function serviceBadge(installed, disabled, running, total, t) {
  if (!installed) return badge(t('common.notInstalled'), '', true);
  if (disabled) return badge(t('services.honor.disabled'), 'orange');
  return badge(t('services.honor.running', { running, total }), 'green');
}

export default {
  id: 'services',
  icon: 'shield',
  color: 'green',
  titleKey: 'nav.services',
  descKey: 'page.services.desc',

  render(ctx) {
    const { t, state, caps } = ctx;
    const svc = state.services;
    const honor = svc.honor;
    const qx = svc.qianxin;

    const honorCard = caps.honorServices ? `<div class="card">
      ${cardHead({ iconName: 'shield', color: 'green', title: t('services.honor.title'), meta: serviceBadge(honor.installed, honor.disabled, honor.running, honor.total, t) })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('services.honor.desc'))}</span></p>
      ${!honor.installed ? `<div class="empty">${esc(t('services.notInstalled'))}</div>` : honor.disabled
        ? `<div class="btn-row" style="margin-top:0"><button type="button" class="btn sec"${cmdAttrs(CMD.SERVICES_SET_HONOR, true, { statusKey: 'honor' })}>${icon('power')}${esc(t('services.honor.enable'))}</button></div>`
        : `<div class="btn-row" style="margin-top:0"><button type="button" class="btn dan"${cmdAttrs(CMD.SERVICES_SET_HONOR, false, {
            statusKey: 'honor',
            confirm: { title: t('services.honor.confirmTitle'), body: t('services.honor.confirmBody'), ok: t('services.honor.disable'), danger: true },
          })}>${icon('power')}${esc(t('services.honor.disable'))}</button></div>`}
      ${note(esc(t('services.honor.note')))}
      ${ctx.statusHtml('honor')}
    </div>` : '';

    const qianxinCard = caps.qianxin ? `<div class="card">
      ${cardHead({
        iconName: 'shield', color: 'red', title: t('services.qianxin.title'),
        meta: !qx.installed ? badge(t('common.notInstalled'), '', true) : qx.enabled ? badge(t('services.qianxin.enabled'), 'green') : badge(t('services.qianxin.disabled'), 'orange'),
      })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('services.qianxin.desc'))}</span></p>
      ${!qx.installed ? `<div class="empty">${esc(t('services.notInstalled'))}</div>` : qx.enabled
        ? `<div class="btn-row" style="margin-top:0"><button type="button" class="btn dan"${cmdAttrs(CMD.SERVICES_SET_QIANXIN, false, {
            statusKey: 'qianxin',
            confirm: { title: t('services.qianxin.confirmTitle'), body: t('services.qianxin.confirmBody'), ok: t('services.qianxin.disable'), danger: true },
          })}>${icon('power')}${esc(t('services.qianxin.disable'))}</button></div>`
        : `<div class="btn-row" style="margin-top:0"><button type="button" class="btn sec"${cmdAttrs(CMD.SERVICES_SET_QIANXIN, true, { statusKey: 'qianxin' })}>${icon('power')}${esc(t('services.qianxin.enable'))}</button></div>`}
      ${ctx.statusHtml('qianxin')}
    </div>` : '';

    const hotkeysCard = caps.hardwareHotkeys ? `<div class="card">
      ${cardHead({ iconName: 'power', color: 'accent', title: t('services.hotkeys.title') })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('services.hotkeys.desc'))}</span></p>
      <div class="row" style="padding-top:0">
        <span class="tile accent">${icon('keyboard')}</span>
        <div class="row-t"><b>${esc(t('services.hotkeys.switch'))}</b><small>${esc(t('services.hotkeys.note'))}</small></div>
        ${switchBtn({
          checked: svc.hotkeysEnabled, label: t('services.hotkeys.switch'),
          attrs: cmdAttrs(CMD.SERVICES_SET_HARDWARE_HOTKEYS, !svc.hotkeysEnabled, { statusKey: 'hotkeys' }),
        })}
      </div>
      ${ctx.statusHtml('hotkeys')}
    </div>` : '';

    const op = svc.lastOperation;
    const opText = op ? (op.textKey ? t(op.textKey) : op.text || '') : '';
    const lastCard = `<div class="card">
      ${cardHead({ iconName: 'pulse', color: 'blue', title: t('services.last.title'), meta: op ? `<span class="mono">${esc(op.time || '')}</span>` : '' })}
      ${op
        ? `<div class="last-op"><div>${esc(opText)}</div><div class="badge-row">${badge(op.outcome === 'failed' ? t('status.failed') : t('status.applied'), op.outcome === 'failed' ? 'red' : 'green')}</div></div>`
        : `<div class="empty">${esc(t('services.last.empty'))}</div>`}
    </div>`;

    return `<div class="two-col">
      <div class="stack">${honorCard}${qianxinCard}</div>
      <div class="stack">${hotkeysCard}${lastCard}</div>
    </div>`;
  },

  bind() {},
  reset() {},
};

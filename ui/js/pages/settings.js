import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, escAttr, cmdAttrs, seg, switchBtn, cardHead, badge, note,
} from '../ui.js';

const THEMES = ['system', 'light', 'dark'];
const LANGS = ['zh', 'en', 'ru'];
const PLACEMENTS = ['center', 'left', 'floating'];

function basename(path) {
  if (!path) return '';
  const parts = String(path).split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export default {
  id: 'settings',
  icon: 'settings',
  color: 'green',
  titleKey: 'nav.settings',
  descKey: 'page.settings.desc',

  render(ctx) {
    const { t, state, caps, version } = ctx;
    const s = state.settings;
    const priv = s.privileged || {};

    // --- appearance ---
    const wallpaperRow = (dark) => {
      const key = dark ? 'dark' : 'light';
      const path = s.wallpapers?.[key] || '';
      return `<div class="set-row">
        <span class="tile ${dark ? 'purple' : 'orange'}">${icon(dark ? 'moon' : 'sun')}</span>
        <div class="row-t"><b>${esc(t(`settings.wallpaper.${key}`))}</b><small>${esc(path ? basename(path) : t('common.notChosen'))}</small></div>
        <div class="btn-row" style="margin-top:0">
          <button type="button" class="btn sm sec"${cmdAttrs(CMD.SETTINGS_CHOOSE_WALLPAPER, { dark }, { statusKey: 'appearance' })}>${icon('folder')}${esc(t('common.choose'))}</button>
          <button type="button" class="btn sm sec icon" aria-label="${escAttr(t('common.clear'))}" title="${escAttr(t('common.clear'))}"${cmdAttrs(CMD.SETTINGS_SET_WALLPAPER, { dark, clear: true }, { statusKey: 'appearance', disabled: !path })}>${icon('trash')}</button>
        </div>
      </div>`;
    };
    const appearanceCard = `<div class="card">
      ${cardHead({ iconName: 'sun', color: 'accent', title: t('settings.appearance.title') })}
      <div class="set-row">
        <span class="tile accent">${icon(s.theme === 'dark' ? 'moon' : s.theme === 'light' ? 'sun' : 'display')}</span>
        <div class="row-t"><b>${esc(t('settings.theme'))}</b><small>${esc(t('settings.themeDesc'))}</small></div>
        ${seg({
          label: t('settings.theme'), full: false,
          options: THEMES.map((m) => ({
            text: esc(t(`theme.${m}`)), selected: s.theme === m,
            attrs: cmdAttrs(CMD.SETTINGS_SET_THEME, m, { statusKey: 'appearance' }),
          })),
        })}
      </div>
      <div class="set-row">
        <span class="tile cyan">${icon('lang')}</span>
        <div class="row-t"><b>${esc(t('settings.language'))}</b><small>${esc(t('settings.languageDesc'))}</small></div>
        ${seg({
          label: t('settings.language'), full: false,
          options: LANGS.map((l) => ({
            text: esc(t(`lang.${l}`)), selected: s.language === l,
            attrs: cmdAttrs(CMD.SETTINGS_SET_LANGUAGE, l, { statusKey: 'appearance' }),
          })),
        })}
      </div>
      <div class="set-row">
        <span class="tile purple">${icon('palette')}</span>
        <div class="row-t"><b>${esc(t('settings.windowsTheme'))}</b><small>${esc(t('settings.windowsThemeDesc'))}</small></div>
        ${seg({
          label: t('settings.windowsTheme'), full: false,
          options: THEMES.map((m) => ({
            text: esc(t(`theme.${m}`)), selected: s.windowsTheme === m,
            attrs: cmdAttrs(CMD.SETTINGS_SET_WINDOWS_THEME, m, { statusKey: 'appearance' }),
          })),
        })}
      </div>
      ${wallpaperRow(false)}
      ${wallpaperRow(true)}
      ${note(esc(t('settings.wallpaper.note')))}
      ${ctx.statusHtml('appearance')}
    </div>`;

    // --- window ---
    const windowCard = `<div class="card">
      ${cardHead({ iconName: 'window', color: 'blue', title: t('settings.window.title') })}
      <div class="set-row">
        <span class="tile blue">${icon('window')}</span>
        <div class="row-t"><b>${esc(t('settings.placement'))}</b><small>${esc(t('settings.placementDesc'))}</small></div>
        ${seg({
          label: t('settings.placement'), full: false,
          options: PLACEMENTS.map((p) => ({
            text: esc(t(`placement.${p}`)), selected: s.placement === p,
            attrs: cmdAttrs(CMD.SETTINGS_SET_PLACEMENT, p, { statusKey: 'window' }),
          })),
        })}
      </div>
      <div class="set-row">
        <span class="tile orange">${icon('pin')}</span>
        <div class="row-t"><b>${esc(t('settings.topmost'))}</b><small>${esc(t('settings.topmostDesc'))}</small></div>
        ${switchBtn({ checked: !!s.topmost, label: t('settings.topmost'), attrs: ' data-window-action="toggle_topmost"' })}
      </div>
      <div class="set-row">
        <span class="tile pink">${icon('rotate')}</span>
        <div class="row-t"><b>${esc(t('settings.resetPosition'))}</b><small>${esc(t('settings.resetPositionDesc'))}</small></div>
        <button type="button" class="btn sm sec" data-window-action="reset_position">${icon('restart')}${esc(t('settings.resetPosition'))}</button>
      </div>
      <div class="sub-label" style="margin-bottom:0">${esc(t('placement.center.desc'))} · ${esc(t('placement.left.desc'))} · ${esc(t('placement.floating.desc'))}</div>
      ${ctx.statusHtml('window')}
    </div>`;

    // --- startup & notifications ---
    const startupCard = `<div class="card">
      ${cardHead({ iconName: 'rocket', color: 'green', title: t('settings.startup.title') })}
      <div class="set-row">
        <span class="tile green">${icon('rocket')}</span>
        <div class="row-t"><b>${esc(t('settings.startup'))}</b><small>${esc(t('settings.startupDesc'))}</small></div>
        ${switchBtn({ checked: !!s.startup, label: t('settings.startup'), attrs: cmdAttrs(CMD.SETTINGS_SET_STARTUP, !s.startup, { statusKey: 'startup' }) })}
      </div>
      <div class="set-row">
        <span class="tile orange">${icon('bell')}</span>
        <div class="row-t"><b>${esc(t('settings.notifications'))}</b><small>${esc(t('settings.notificationsDesc'))}</small></div>
        ${switchBtn({ checked: !!s.notifications, label: t('settings.notifications'), attrs: cmdAttrs(CMD.SETTINGS_SET_NOTIFICATIONS, !s.notifications, { statusKey: 'startup' }) })}
      </div>
      <div class="set-row">
        <span class="tile accent">${icon('shield')}</span>
        <div class="row-t"><b>${esc(t('settings.task'))}</b><small>${esc(`${priv.taskReady ? t('settings.task.ready') : t('settings.task.needAuth')} · ${t('settings.task.desc')}`)}</small></div>
        <button type="button" class="btn sm sec"${cmdAttrs(CMD.SETTINGS_REBIND_TASK, null, {
          statusKey: 'startup',
          confirm: { title: t('settings.rebind.confirmTitle'), body: t('settings.rebind.confirmBody'), ok: t('settings.rebind') },
        })}>${esc(t('settings.rebind'))}</button>
      </div>
      <div class="set-row">
        <span class="tile purple">${icon('download')}</span>
        <div class="row-t"><b>${esc(t('settings.drivers'))}</b><small>${esc(t('settings.driversDesc'))}</small></div>
        <button type="button" class="btn sm sec" data-window-action="open_drivers">${esc(t('common.open'))}</button>
      </div>
      ${note(esc(t('settings.task.note')))}
      ${ctx.statusHtml('startup')}
    </div>`;

    // --- self-test ---
    const st = s.selfTest;
    const selfTestCard = `<div class="card">
      ${cardHead({ iconName: 'shield', color: 'cyan', title: t('settings.selftest.title') })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('settings.selftest.desc'))}</span></p>
      <div class="btn-row" style="margin-top:0">
        <button type="button" class="btn sec"${cmdAttrs(CMD.SETTINGS_RUN_SELF_TEST, null, { statusKey: 'selftest' })}>${icon('pulse')}${esc(t('settings.selftest.run'))}</button>
        <button type="button" class="btn sm sec"${cmdAttrs(CMD.SETTINGS_COPY_SELF_TEST, null, { statusKey: 'selftest', disabled: !st })}>${icon('copy')}${esc(t('settings.selftest.copy'))}</button>
        <button type="button" class="btn sm sec"${cmdAttrs(CMD.SETTINGS_OPEN_SELF_TEST, null, { statusKey: 'selftest', disabled: !st })}>${icon('folder')}${esc(t('settings.selftest.open'))}</button>
      </div>
      ${st ? `<div class="svc-status" style="margin-top:12px;margin-bottom:0">
        <span class="tile green">${icon('check')}</span>
        <div class="row-t"><b>${esc(t('settings.selftest.summary', { supported: st.supported, unsupported: st.unsupported, attention: st.attention }))}</b><small class="mono">${esc(st.reportPath || '')}</small></div>
      </div>` : ''}
      ${note(esc(t('settings.selftest.note')))}
      ${ctx.statusHtml('selftest')}
    </div>`;

    // --- about & updates ---
    const upd = s.updates || { status: 'idle' };
    const updateHint = upd.status === 'available'
      ? `<div class="hint-box"><span class="tile orange" style="width:24px;height:24px;border-radius:7px">${icon('download')}</span><span>${esc(t('settings.about.updateAvailable', { version: upd.latestVersion || '' }))}</span></div>`
      : upd.status === 'latest'
        ? `<div class="hint-box"><span class="tile green" style="width:24px;height:24px;border-radius:7px">${icon('check')}</span><span>${esc(t('settings.about.latest'))}</span></div>`
        : upd.status === 'checking' || upd.status === 'downloading'
          ? `<div class="hint-box"><span class="tile accent" style="width:24px;height:24px;border-radius:7px">${icon('sync')}</span><span>${esc(upd.status === 'checking' ? t('status.applying') : t('settings.about.installNote'))}</span></div>`
          : '';
    const aboutCard = `<div class="card">
      ${cardHead({ iconName: 'info', color: 'purple', title: t('settings.about.title'), meta: `v${esc(version || '')}` })}
      <div class="set-row">
        <span class="tile accent">${icon('pulse')}</span>
        <div class="row-t"><b>HonorMagicBook Helper</b><small>${esc(t('settings.about.version', { version: version || '' }))}</small></div>
        <div class="btn-row" style="margin-top:0">
          <button type="button" class="btn sm sec"${cmdAttrs(CMD.SETTINGS_CHECK_UPDATE, null, { statusKey: 'update' })}>${icon('refresh')}${esc(t('settings.about.check'))}</button>
          ${upd.status === 'available' ? `<button type="button" class="btn sm pri"${cmdAttrs(CMD.SETTINGS_INSTALL_UPDATE, null, {
            statusKey: 'update',
            confirm: { title: t('settings.about.installConfirmTitle'), body: t('settings.about.installConfirmBody'), ok: t('settings.about.install') },
          })}>${icon('download')}${esc(t('settings.about.install'))}</button>` : ''}
        </div>
      </div>
      <div class="set-row">
        <span class="tile purple">${icon('link')}</span>
        <div class="row-t"><b>MIT</b><small>${esc(t('settings.about.license'))}</small></div>
      </div>
      <div class="set-row">
        <span class="tile pink">${icon('globe')}</span>
        <div class="row-t"><b>${esc(t('settings.about.releases'))}</b><small>GitHub Releases</small></div>
        <div class="btn-row" style="margin-top:0">
          <button type="button" class="btn sm sec"${cmdAttrs(CMD.SETTINGS_OPEN_RELEASES, null, { statusKey: 'update' })}>${esc(t('common.open'))}</button>
          <button type="button" class="btn sm sec" data-window-action="open_log">${icon('folder')}${esc(t('settings.about.log'))}</button>
        </div>
      </div>
      ${updateHint}
      ${note(esc(t('settings.about.note')))}
      ${ctx.statusHtml('update')}
    </div>`;

    // --- uninstall ---
    const uninstallCard = `<div class="card">
      ${cardHead({ iconName: 'trash', color: 'red', title: t('settings.uninstall.title') })}
      <p class="note" style="margin:0 0 12px">${icon('info')}<span>${esc(t('settings.uninstall.desc'))}</span></p>
      <div class="btn-row" style="margin-top:0">
        <button type="button" class="btn dan"${cmdAttrs(CMD.SETTINGS_CLEANUP_EXIT, null, {
          statusKey: 'uninstall',
          confirm: { title: t('settings.uninstall.confirmTitle'), body: t('settings.uninstall.confirmBody'), ok: t('settings.uninstall.button'), danger: true },
        })}>${icon('trash')}${esc(t('settings.uninstall.button'))}</button>
      </div>
      ${note(esc(t('settings.uninstall.note')))}
      ${ctx.statusHtml('uninstall')}
    </div>`;

    return `<div class="settings-grid">
      ${appearanceCard}${windowCard}${startupCard}${selfTestCard}${aboutCard}${uninstallCard}
    </div>`;
  },

  bind() {},
  reset() {},
};

import { CMD } from '../api.js';
import { icon } from '../icons.js';
import { t as translate, hasKey } from '../i18n.js';
import {
  esc, escAttr, cmdAttrs, cardHead, badge, note, hintBox,
} from '../ui.js';

function categoryLabel(entry) {
  const key = `drivers.cat.${entry.category}`;
  return hasKey(key) ? translate(key) : entry.category;
}

function deviceLabel(entry) {
  if (entry.deviceKey && hasKey(entry.deviceKey)) return translate(entry.deviceKey);
  return entry.device || '';
}

function renderTable(entries, t, emptyText) {
  if (!entries.length) return `<div class="empty">${esc(emptyText)}</div>`;
  return `<div class="table-wrap"><table class="data-table">
    <thead><tr>
      <th>${esc(t('drivers.col.category'))}</th>
      <th>${esc(t('drivers.col.device'))}</th>
      <th class="col-date">${esc(t('drivers.col.date'))}</th>
      <th>${esc(t('drivers.col.current'))}</th>
      <th>${esc(t('drivers.col.latest'))}</th>
      <th>${esc(t('drivers.col.status'))}</th>
      <th class="cell-action">${esc(t('drivers.col.action'))}</th>
    </tr></thead>
    <tbody>
      ${entries.map((e) => {
        const status = e.status === 'updated' ? 'updated' : e.status === 'update' ? 'update' : 'unknown';
        const statusText = t(`drivers.status.${status}`);
        const cur = e.current || '—';
        const latest = e.latest || '—';
        let action = '';
        if (e.downloaded) action = badge(t('drivers.downloaded'), 'green');
        else if (status === 'update' && e.latest) action = `<button type="button" class="btn sm sec"${cmdAttrs(CMD.DRIVERS_DOWNLOAD, { id: e.id }, { statusKey: 'drivers' })}>${icon('download')}${esc(t('drivers.download'))}</button>`;
        return `<tr>
          <td class="cell-cat">${esc(categoryLabel(e))}</td>
          <td class="cell-device">${esc(deviceLabel(e))}</td>
          <td class="cell-date col-date">${esc(e.date || '—')}</td>
          <td class="cell-ver${status === 'unknown' ? ' unknown' : status === 'update' ? ' update' : ''}">${esc(cur)}</td>
          <td class="cell-latest${status === 'unknown' ? ' unknown' : status === 'update' ? ' update' : ''}">${esc(latest)}</td>
          <td><span class="dot ${status}"></span>${esc(statusText)}</td>
          <td class="cell-action">${action}</td>
        </tr>`;
      }).join('')}
    </tbody>
  </table></div>`;
}

export default {
  id: 'drivers',
  icon: 'download',
  color: 'blue',
  titleKey: 'nav.drivers',
  descKey: 'page.drivers.desc',

  render(ctx) {
    const { t, state } = ctx;
    const drv = state.drivers || { entries: [] };
    const entries = drv.entries || [];
    const biosEntries = entries.filter((e) => e.type === 'bios');
    const driverEntries = entries.filter((e) => e.type !== 'bios');
    const busy = drv.progress !== null && drv.progress !== undefined;
    const updates = entries.filter((e) => e.status === 'update' && !e.downloaded).length;

    const topCard = `<div class="card">
      <div class="drv-top">
        <span class="tile blue">${icon('download')}</span>
        <div class="row-t">
          <b>${esc(drv.model || t('app.name'))}</b>
          <small>${esc(`${t('drivers.biosVersion')} ${drv.biosVersion || '—'} · ${t('drivers.footer.serial', { serial: drv.serial || '—' })}`)}</small>
        </div>
        <div class="drv-actions">
          <button type="button" class="btn sec"${cmdAttrs(CMD.DRIVERS_REFRESH, null, { statusKey: 'drivers', disabled: busy })}>${icon('refresh')}${esc(t('drivers.refresh'))}</button>
          <button type="button" class="btn pri"${cmdAttrs(CMD.DRIVERS_CHECK_UPDATES, null, { statusKey: 'drivers', disabled: busy })}>${icon('sync')}${esc(t('drivers.check'))}</button>
        </div>
      </div>
      <div class="drv-meta">
        <span>${esc(drv.checkedAt ? t('drivers.checkedAt', { time: drv.checkedAt }) : t('drivers.neverChecked'))}</span>
        ${updates > 0 ? badge(`${updates} · ${t('drivers.status.update')}`, 'orange') : badge(t('drivers.status.updated'), 'green')}
      </div>
      ${note(esc(t('drivers.note')))}
      ${ctx.statusHtml('drivers')}
    </div>`;

    const biosCard = `<div class="card">
      ${cardHead({ iconName: 'cpu', color: 'blue', title: t('drivers.biosTable'), meta: drv.biosVersion ? badge(drv.biosVersion, 'blue') : '' })}
      ${renderTable(biosEntries, t, t('drivers.empty'))}
    </div>`;

    const driverCard = `<div class="card">
      ${cardHead({ iconName: 'gpu', color: 'purple', title: t('drivers.driverTable'), meta: badge(String(driverEntries.length), '', true) })}
      ${renderTable(driverEntries, t, t('drivers.empty'))}
    </div>`;

    const progress = busy ? Math.max(0, Math.min(100, Number(drv.progress))) : null;
    const transferCard = `<div class="card">
      ${cardHead({ iconName: 'sync', color: 'orange', title: t('drivers.transfer.title') })}
      <div class="two-col">
        <div>
          <div class="sub-label" style="margin-top:0">${esc(t('drivers.transfer.export'))}</div>
          <p class="note" style="margin:0 0 10px">${icon('info')}<span>${esc(t('drivers.transfer.exportDesc'))}</span></p>
          <button type="button" class="btn sec"${cmdAttrs(CMD.DRIVERS_EXPORT, null, { statusKey: 'transfer', disabled: busy })}>${icon('upload')}${esc(t('drivers.transfer.export'))}</button>
        </div>
        <div>
          <div class="sub-label" style="margin-top:0">${esc(t('drivers.transfer.import'))}</div>
          <p class="note" style="margin:0 0 10px">${icon('info')}<span>${esc(t('drivers.transfer.importDesc'))}</span></p>
          <button type="button" class="btn sec"${cmdAttrs(CMD.DRIVERS_IMPORT, null, { statusKey: 'transfer', disabled: busy })}>${icon('download')}${esc(t('drivers.transfer.import'))}</button>
        </div>
      </div>
      ${progress !== null ? `<div class="progress-wrap">
        <div class="progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${Math.round(progress)}" aria-label="${escAttr(t(drv.transferKind === 'export' ? 'drivers.transfer.export' : 'drivers.transfer.import'))}"><i style="width:${progress}%"></i></div>
        <div class="progress-label">${esc(t(drv.transferKind === 'export' ? 'drivers.transfer.progressExport' : 'drivers.transfer.progressImport', { progress: Math.round(progress) }))}</div>
      </div>` : ''}
      ${drv.lastResult ? hintBox(esc(drv.lastResult.textKey ? t(drv.lastResult.textKey) : drv.lastResult.text || ''), { iconName: 'check' }) : ''}
      ${hintBox(esc(t('drivers.transfer.uacNote')), { warn: true, iconName: 'shield' })}
      ${note(esc(t('drivers.downloadNote')))}
      ${ctx.statusHtml('transfer')}
    </div>`;

    return `<div class="stack">
      ${topCard}
      ${biosCard}
      ${driverCard}
      ${transferCard}
      <div class="drv-foot">
        <span>${esc(t('drivers.footer.model', { model: drv.model || '—' }))}</span>
        <span>${esc(t('drivers.footer.serial', { serial: drv.serial || '—' }))}</span>
      </div>
    </div>`;
  },

  bind() {},
  reset() {},
};

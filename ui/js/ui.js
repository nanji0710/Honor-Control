import { icon } from './icons.js';

export const GiB = 1024 ** 3;
const ESC_MAP = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };

export function esc(value) {
  return String(value ?? '').replace(/[&<>"']/g, (ch) => ESC_MAP[ch]);
}
export const escAttr = esc;

export function gb(bytes) {
  return (Number(bytes || 0) / GiB).toFixed(1);
}

export function fmtRate(bytesPerSecond) {
  const v = Number(bytesPerSecond || 0);
  if (v >= 1024 ** 2) return `${(v / 1024 ** 2).toFixed(1)} MB/s`;
  if (v >= 1024) return `${Math.round(v / 1024)} KB/s`;
  return `${Math.round(v)} B/s`;
}

export function fmtNum(n) {
  const v = Number(n || 0);
  return v.toLocaleString('en-US');
}

export function pct(value, min, max) {
  if (max <= min) return 0;
  return Math.max(0, Math.min(100, ((value - min) / (max - min)) * 100));
}

export function rangeStyle(value, min, max) {
  return `--p:${pct(value, min, max).toFixed(1)}%`;
}

/** Build data attributes for a command trigger. Value types: string | number | bool | json. */
export function cmdAttrs(cmd, value, opts = {}) {
  let out = ` data-cmd="${escAttr(cmd)}"`;
  if (value !== undefined) {
    const type = opts.type || (typeof value === 'boolean' ? 'bool' : typeof value === 'number' ? 'number' : typeof value === 'object' && value !== null ? 'json' : 'string');
    out += ` data-value-type="${type}" data-value="${escAttr(type === 'json' ? JSON.stringify(value) : String(value))}"`;
  }
  if (opts.statusKey) out += ` data-status-key="${escAttr(opts.statusKey)}"`;
  if (opts.confirm) {
    out += ` data-confirm="1" data-confirm-title="${escAttr(opts.confirm.title || '')}" data-confirm-body="${escAttr(opts.confirm.body || '')}" data-confirm-ok="${escAttr(opts.confirm.ok || '')}" data-confirm-danger="${opts.confirm.danger ? '1' : '0'}"`;
  }
  if (opts.disabled) out += ' disabled';
  return out;
}

export function seg({ label, options, full = true }) {
  const html = options.map((o) => {
    const selected = !!o.selected;
    const attrs = o.attrs || '';
    return `<button type="button" class="${selected ? 'on' : ''}" aria-pressed="${selected ? 'true' : 'false'}"${attrs}${o.disabled ? ' disabled' : ''}>${o.text}</button>`;
  }).join('');
  return `<div class="seg${full ? ' full' : ''}" role="group" aria-label="${escAttr(label)}">${html}</div>`;
}

export function choiceCard({ selected, attrs = '', color = '', iconName = '', swatch = '', title, desc, className = '' }) {
  const top = swatch
    ? `<span class="csw" style="background:${escAttr(swatch)}"></span>`
    : iconName ? `<span class="mode-ico">${icon(iconName)}</span>` : '';
  const descHtml = desc ? `<small>${esc(desc)}</small>` : '';
  return `<button type="button" class="choice-card ${color}${selected ? ' on' : ''}${className ? ` ${className}` : ''}" aria-pressed="${selected ? 'true' : 'false'}"${attrs}>
    <span class="chk">${icon('check')}</span>${top}<b>${esc(title)}</b>${descHtml}</button>`;
}

export function switchBtn({ checked, attrs = '', label, className = '', disabled = false }) {
  return `<button type="button" class="sw${className ? ` ${className}` : ''}" role="switch" aria-checked="${checked ? 'true' : 'false'}" aria-label="${escAttr(label)}"${attrs}${disabled ? ' disabled' : ''}></button>`;
}

export function sliderRow({ color = 'blue', label, desc = '', out, min, max, step = 1, value, unit = '', prefix = '', inputAttrs = '', disabled = false }) {
  return `<div class="slider-row ${color}">
    <div class="srow-top">
      <div><b>${esc(label)}</b>${desc ? `<small>${esc(desc)}</small>` : ''}</div>
      <span class="sval"><b data-val="${escAttr(out)}">${prefix}${esc(value)}</b><i>${esc(unit)}</i></span>
    </div>
    <input class="range" type="range" min="${min}" max="${max}" step="${step}" value="${value}" style="${rangeStyle(value, min, max)}" data-out="${escAttr(out)}" aria-label="${escAttr(label)}"${inputAttrs}${disabled ? ' disabled' : ''}>
  </div>`;
}

export function syncRange(input) {
  const min = parseFloat(input.min) || 0;
  const max = parseFloat(input.max) || 100;
  const value = parseFloat(input.value) || 0;
  input.style.setProperty('--p', `${pct(value, min, max).toFixed(1)}%`);
  const out = input.dataset.out;
  if (out) {
    const label = input.closest('.slider-row')?.querySelector(`[data-val="${CSS.escape(out)}"]`);
    if (label) label.textContent = `${input.dataset.prefix || ''}${value}`;
  }
}

/** SVG sparkline paths for a series (values in arbitrary units). */
export function sparkPaths(points, W = 100, H = 30, pad = 3.5) {
  if (!Array.isArray(points) || points.length === 0) return { line: '', area: '' };
  if (points.length === 1) {
    const y = H / 2;
    return { line: `M${pad},${y} L${W - pad},${y}`, area: '' };
  }
  let min = Math.min(...points);
  let max = Math.max(...points);
  if (max - min < 1e-6) max = min + 1;
  const n = points.length;
  const xs = points.map((_, i) => pad + (i * (W - 2 * pad)) / (n - 1));
  const ys = points.map((v) => H - pad - ((v - min) / (max - min)) * (H - 2 * pad));
  let d = `M${xs[0].toFixed(1)},${ys[0].toFixed(1)}`;
  for (let i = 1; i < n - 1; i += 1) {
    const mx = (xs[i] + xs[i + 1]) / 2;
    const my = (ys[i] + ys[i + 1]) / 2;
    d += ` Q${xs[i].toFixed(1)},${ys[i].toFixed(1)} ${mx.toFixed(1)},${my.toFixed(1)}`;
  }
  d += ` L${xs[n - 1].toFixed(1)},${ys[n - 1].toFixed(1)}`;
  const area = `${d} L${xs[n - 1].toFixed(1)},${H} L${xs[0].toFixed(1)},${H} Z`;
  return { line: d, area };
}

export function sparkContent({ points, color, area = true, points2, color2 }) {
  let html = '';
  const first = sparkPaths(points);
  if (!first.line) return '';
  if (area) html += `<path class="area" d="${first.area}" fill="url(#sg-${color})"/>`;
  html += `<path class="line lc-${color}" d="${first.line}"/>`;
  if (Array.isArray(points2) && points2.length > 1) {
    const second = sparkPaths(points2);
    html += `<path class="line lc-${color2 || 'pink'}" d="${second.line}"/>`;
  }
  return html;
}

export function badge(text, color = '', neutral = false) {
  const cls = `${color ? ` ${color}` : ''}${neutral ? ' neutral' : ''}`;
  return `<span class="badge${cls}">${esc(text)}</span>`;
}

export function note(text, iconName = 'info') {
  return `<p class="note">${icon(iconName)}<span>${text}</span></p>`;
}

export function hintBox(text, { warn = false, iconName } = {}) {
  return `<div class="hint-box${warn ? ' warn' : ''}">${icon(iconName || (warn ? 'warning' : 'info'))}<span>${text}</span></div>`;
}

export function cardHead({ iconName, color = 'blue', title, meta = '', right = '', id = '' }) {
  return `<div class="card-head">
    <span class="tile ${color}">${icon(iconName)}</span>
    <span class="ct"${id ? ` id="${escAttr(id)}"` : ''}>${esc(title)}</span>
    ${meta ? `<span class="cmeta">${meta}</span>` : ''}${right}
  </div>`;
}

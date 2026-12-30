import { CMD } from '../api.js';
import { icon } from '../icons.js';
import {
  esc, escAttr, cmdAttrs, seg, choiceCard, switchBtn, sliderRow, cardHead, badge, note, hintBox,
} from '../ui.js';

let cpuDraft = null;
let ocDraft = null;

const PERF = [
  { value: 'Smart', color: 'cyan', icon: 'leaf' },
  { value: 'Performance', color: 'orange', icon: 'gauge' },
  { value: 'Hunter', color: 'red', icon: 'rocket' },
];
const BATTERY = ['Disabled', 'Home', 'Office', 'Travel'];
const GPU = ['Integrated', 'Hybrid', 'Discrete'];
const FAN_NOISE = ['Quiet', 'Standard', 'Noisy'];
const WIN_POWER = ['BestPowerEfficiency', 'Balanced', 'BestPerformance'];
const ALERT_THRESHOLDS = [10, 15, 20, 25, 30];

export default {
  id: 'power',
  icon: 'bolt',
  color: 'orange',
  titleKey: 'nav.power',
  descKey: 'page.power.desc',

  render(ctx) {
    const { t, state, caps } = ctx;
    const d = state.device;
    const cl = cpuDraft || d.cpuLimits;
    const oc = ocDraft || d.gpuOverclock;
    const alerts = d.alerts;

    // --- performance ---
    const perfCard = caps.performanceModes ? `<div class="card">
      ${cardHead({ iconName: 'bolt', color: 'orange', title: t('power.perf.title'), meta: t('power.perf.meta') })}
      <div class="choice-group cols3">
        ${PERF.map((p) => choiceCard({
          selected: d.performanceMode === p.value,
          color: p.color, iconName: p.icon,
          title: t(`perf.${p.value}`), desc: t(`perf.${p.value}.desc`),
          attrs: cmdAttrs(CMD.POWER_SET_PERFORMANCE_MODE, p.value, { statusKey: 'perf' }),
        })).join('')}
      </div>
      ${note(esc(t('power.perf.note')))}
      ${ctx.statusHtml('perf')}
    </div>` : '';

    // --- charge range ---
    const chargeEnd = d.oneTimeCharge ? 100 : d.chargeEnd;
    const chargeBadge = d.oneTimeCharge
      ? badge(t('tile.one_time_full_charge.name'), 'orange')
      : d.batteryMode === 'Disabled'
        ? badge(t('power.charge.noLimit'), 'green')
        : badge(t('power.charge.cap', { end: d.chargeEnd }), 'green');
    const chargeNote = d.oneTimeCharge
      ? t('tile.one_time_full_charge.subOn', { mode: t(`battery.${d.batteryMode}`) })
      : t(`power.charge.note.${d.batteryMode}`);
    const chargeCard = caps.chargeLimit ? `<div class="card">
      ${cardHead({ iconName: 'battery', color: 'green', title: t('power.charge.title'), meta: chargeBadge })}
      ${seg({
        label: t('power.charge.title'),
        options: BATTERY.map((m) => ({
          value: m, text: esc(t(`battery.${m}`)), selected: d.batteryMode === m,
          attrs: cmdAttrs(CMD.POWER_SET_BATTERY_MODE, m, { statusKey: 'charge' }),
        })),
      })}
      <div class="gauge green">
        <div class="gauge-bar"><i style="width:${chargeEnd}%"></i></div>
        <div class="gauge-marks"><span>0%</span><span>70%</span><span>90%</span><span>100%</span></div>
      </div>
      ${caps.oneTimeCharge ? `<div class="row">
        <div class="row-t"><b>${esc(t('power.charge.once'))}</b><small>${esc(t('power.charge.onceDesc'))}</small></div>
        <button type="button" class="btn sm ${d.oneTimeCharge ? 'sec' : 'pri'}"${cmdAttrs(CMD.POWER_SET_CHARGE_ONCE, !d.oneTimeCharge, { statusKey: 'charge' })}>${esc(d.oneTimeCharge ? t('power.charge.onceCancel') : t('power.charge.once'))}</button>
      </div>` : ''}
      ${note(esc(chargeNote))}
      ${ctx.statusHtml('charge')}
    </div>` : '';

    // --- battery health ---
    const healthCard = caps.batteryReport ? `<div class="card">
      ${cardHead({ iconName: 'battery', color: 'green', title: t('power.health.title'), meta: badge(`${Math.round(d.batteryHealthPercent)}%`, 'green') })}
      <div class="rows">
        <div class="row" style="padding-top:0">
          <span class="tile green">${icon('pulse')}</span>
          <div class="row-t"><b>${esc(t('power.health.health', { pct: Math.round(d.batteryHealthPercent) }))}</b><small>${esc(t('power.health.cycles', { n: d.cycleCount }))}</small></div>
        </div>
      </div>
      <div class="btn-row">
        <button type="button" class="btn sec sm"${cmdAttrs(CMD.POWER_EXPORT_BATTERY_REPORT, null, { statusKey: 'report' })}>${icon('download')}${esc(t('power.health.report'))}</button>
      </div>
      ${note(esc(t('power.health.note')))}
      ${ctx.statusHtml('report')}
    </div>` : '';

    // --- CPU limits ---
    const cpuCard = caps.cpuLimits ? `<div class="card">
      ${cardHead({ iconName: 'cpu', color: 'blue', title: t('power.cpu.title'), meta: badge(t('power.cpu.badge'), '', true) })}
      <div class="slider-list">
        ${sliderRow({ color: 'blue', label: t('cpu.pl1'), desc: t('cpu.pl1.desc'), out: 'pl1', min: 25, max: 85, step: 1, value: cl.pl1, unit: 'W', inputAttrs: ' data-cpu-field="pl1"' })}
        ${sliderRow({ color: 'purple', label: t('cpu.pl2'), desc: t('cpu.pl2.desc'), out: 'pl2', min: 35, max: 100, step: 1, value: cl.pl2, unit: 'W', inputAttrs: ' data-cpu-field="pl2"' })}
        ${sliderRow({ color: 'cyan', label: t('cpu.tau'), desc: t('cpu.tau.desc'), out: 'tau', min: 10, max: 56, step: 1, value: cl.tau, unit: t('unit.second'), inputAttrs: ' data-cpu-field="tau"' })}
        ${sliderRow({ color: 'orange', label: t('cpu.tcc'), desc: t('cpu.tcc.desc'), out: 'tcc', min: 75, max: 100, step: 1, value: cl.tcc, unit: '°C', inputAttrs: ' data-cpu-field="tcc"' })}
      </div>
      ${note(esc(t('power.cpu.note')))}
      <div class="slider-actions">
        <button type="button" class="btn sec" data-cpu-reset>${esc(t('common.resetDefault'))}</button>
        <button type="button" class="btn pri" data-cpu-apply>${icon('check')}${esc(t('common.apply'))}</button>
      </div>
      ${ctx.statusHtml('cpu')}
    </div>` : '';

    // --- GPU mode ---
    const gpuTarget = d.gpuModePending || d.gpuMode;
    const gpuHint = d.gpuModePending
      ? hintBox(esc(t('power.gpu.pending', { pending: t(`gpu.${d.gpuModePending}`), current: t(`gpu.${d.gpuMode}`) })), { iconName: 'restart' })
      : hintBox(esc(t(`power.gpu.note.${d.gpuMode}`)), { iconName: 'restart' });
    const gpuCard = caps.gpuMode ? `<div class="card">
      ${cardHead({ iconName: 'gpu', color: 'purple', title: t('power.gpu.title'), meta: badge(t('power.gpu.rebootBadge'), 'orange') })}
      ${seg({
        label: t('power.gpu.title'),
        options: GPU.map((m) => ({
          text: esc(t(`gpu.${m}`)), selected: gpuTarget === m,
          attrs: cmdAttrs(CMD.POWER_SET_GPU_MODE, m, { statusKey: 'gpu' }),
        })),
      })}
      <div class="reboot-hint">${gpuHint}</div>
      ${ctx.statusHtml('gpu')}
    </div>` : '';

    // --- fans ---
    const hasFan = caps.fanNoise || caps.fanLevel;
    const fanCard = hasFan ? `<div class="card">
      ${cardHead({ iconName: 'fan', color: 'cyan', title: t('power.fan.title'), meta: t('power.fan.meta') })}
      ${caps.fanNoise ? `<div class="sub-label" style="margin-top:0">${esc(t('power.fan.noise'))}</div>
        ${seg({
          label: t('power.fan.noise'),
          options: FAN_NOISE.map((m) => ({
            text: esc(t(`fan.${m}`)), selected: d.fanNoiseMode === m,
            attrs: cmdAttrs(CMD.POWER_SET_FAN_NOISE, m, { statusKey: 'fan' }),
          })),
        })}` : ''}
      ${caps.fanLevel ? `<div class="sub-label">${esc(t('power.fan.level'))}<span class="r">${esc(t('power.fan.levelValue', { level: d.fanLevel === 0 ? t('common.auto') : d.fanLevel }))}</span></div>
        ${seg({
          label: t('power.fan.level'),
          options: [0, 1, 2, 3, 4].map((lv) => ({
            text: lv === 0 ? esc(t('common.auto')) : String(lv), selected: Number(d.fanLevel) === lv,
            attrs: cmdAttrs(CMD.POWER_SET_FAN_LEVEL, lv, { statusKey: 'fan' }),
          })),
        })}` : ''}
      ${note(esc(caps.fanNoise ? t(`power.fan.note.${d.fanNoiseMode}`) : t('power.fan.note')))}
      ${ctx.statusHtml('fan')}
    </div>` : '';

    // --- GPU overclock ---
    const ocCard = caps.gpuOverclock ? `<div class="card">
      ${cardHead({ iconName: 'gauge', color: 'pink', title: t('power.oc.title'), meta: t('power.oc.meta') })}
      <div class="row" style="padding-top:0">
        <span class="tile pink">${icon('bolt')}</span>
        <div class="row-t"><b>${esc(t('power.oc.enable'))}</b><small>${esc(t('power.oc.enableDesc'))}</small></div>
        ${switchBtn({ checked: oc.enabled, label: t('power.oc.enable'), attrs: ' data-oc-toggle' })}
      </div>
      <div class="slider-list" style="margin-top:4px">
        ${sliderRow({ color: 'pink', label: t('power.oc.core'), desc: t('power.oc.coreDesc'), out: 'oc-core', min: 0, max: 200, step: 5, value: oc.core, unit: 'MHz', prefix: '+', inputAttrs: ' data-oc-field="core"' })}
        ${sliderRow({ color: 'purple', label: t('power.oc.mem'), desc: t('power.oc.memDesc'), out: 'oc-mem', min: 0, max: 400, step: 10, value: oc.memory, unit: 'MHz', prefix: '+', inputAttrs: ' data-oc-field="memory"' })}
      </div>
      ${note(esc(t('power.oc.note')))}
      <div class="slider-actions">
        <button type="button" class="btn pri" data-oc-apply>${icon('check')}${esc(t('power.oc.apply'))}</button>
      </div>
      ${ctx.statusHtml('oc')}
    </div>` : '';

    // --- Windows power mode ---
    const auto = d.powerAutoSwitch;
    const winPowerCard = caps.windowsPowerMode ? `<div class="card">
      ${cardHead({ iconName: 'plug', color: 'orange', title: t('power.winpower.title'), meta: t('power.winpower.meta') })}
      ${seg({
        label: t('power.winpower.title'),
        options: WIN_POWER.map((m) => ({
          text: esc(t(`winpower.${m}`)), selected: d.windowsPowerMode === m,
          attrs: cmdAttrs(CMD.POWER_SET_WINDOWS_POWER_MODE, m, { statusKey: 'winpower' }),
        })),
      })}
      <div class="row" style="margin-top:6px">
        <div class="row-t"><b>${esc(t('power.winpower.auto'))}</b><small>${esc(t('power.winpower.autoDesc'))}</small></div>
        ${switchBtn({
          checked: auto, label: t('power.winpower.auto'),
          attrs: cmdAttrs(CMD.POWER_SET_POWER_AUTO_SWITCH, { enabled: !auto, batteryMode: d.powerBatteryMode, acMode: d.powerAcMode }, { statusKey: 'winpower' }),
        })}
      </div>
      ${auto ? `${seg({
        label: t('power.winpower.onBattery'),
        options: WIN_POWER.map((m) => ({
          text: esc(t(`winpower.${m}`)), selected: d.powerBatteryMode === m,
          attrs: cmdAttrs(CMD.POWER_SET_POWER_AUTO_SWITCH, { enabled: true, batteryMode: m, acMode: d.powerAcMode }, { statusKey: 'winpower' }),
        })),
      })}
      <div class="sub-label">${esc(t('power.winpower.onAc'))}</div>
      ${seg({
        label: t('power.winpower.onAc'),
        options: WIN_POWER.map((m) => ({
          text: esc(t(`winpower.${m}`)), selected: d.powerAcMode === m,
          attrs: cmdAttrs(CMD.POWER_SET_POWER_AUTO_SWITCH, { enabled: true, batteryMode: d.powerBatteryMode, acMode: m }, { statusKey: 'winpower' }),
        })),
      })}` : ''}
      ${ctx.statusHtml('winpower')}
    </div>` : '';

    // --- alerts ---
    const alertsCard = caps.powerAlerts ? `<div class="card">
      ${cardHead({ iconName: 'bell', color: 'orange', title: t('power.alerts.title') })}
      <div class="row" style="padding-top:0">
        <div class="row-t"><b>${esc(t('power.alerts.lowBattery'))}</b><small>${esc(t('power.alerts.lowBatteryDesc'))}</small></div>
        ${switchBtn({
          checked: alerts.lowBattery, label: t('power.alerts.lowBattery'),
          attrs: cmdAttrs(CMD.POWER_SET_ALERTS, { ...alerts, lowBattery: !alerts.lowBattery }, { statusKey: 'alerts' }),
        })}
      </div>
      <div class="sub-label">${esc(t('power.alerts.threshold'))}</div>
      ${seg({
        label: t('power.alerts.threshold'),
        options: ALERT_THRESHOLDS.map((v) => ({
          text: `${v}%`, selected: Number(alerts.lowBatteryThreshold) === v,
          attrs: cmdAttrs(CMD.POWER_SET_ALERTS, { ...alerts, lowBatteryThreshold: v }, { statusKey: 'alerts' }),
        })),
      })}
      <div class="row">
        <div class="row-t"><b>${esc(t('power.alerts.lowCharger'))}</b><small>${esc(t('power.alerts.lowChargerDesc'))}</small></div>
        ${switchBtn({
          checked: alerts.lowCharger, label: t('power.alerts.lowCharger'),
          attrs: cmdAttrs(CMD.POWER_SET_ALERTS, { ...alerts, lowCharger: !alerts.lowCharger }, { statusKey: 'alerts' }),
        })}
      </div>
      ${note(esc(t('power.alerts.note')))}
      ${ctx.statusHtml('alerts')}
    </div>` : '';

    // --- lid open power on ---
    const lidCard = caps.lidOpenPowerOn ? `<div class="card">
      ${cardHead({ iconName: 'window', color: 'orange', title: t('power.lid.title') })}
      <div class="row" style="padding-top:0">
        <span class="tile orange">${icon('laptop')}</span>
        <div class="row-t"><b>${esc(t('power.lid.switch'))}</b><small>${esc(t('power.lid.desc'))}</small></div>
        ${switchBtn({
          checked: d.lidOpenPowerOn, label: t('power.lid.switch'),
          attrs: cmdAttrs(CMD.POWER_SET_LID_OPEN_POWER_ON, !d.lidOpenPowerOn, { statusKey: 'lid' }),
        })}
      </div>
      ${ctx.statusHtml('lid')}
    </div>` : '';

    return `<div class="two-col">
      <div class="stack">${perfCard}${chargeCard}${healthCard}${cpuCard}</div>
      <div class="stack">${gpuCard}${fanCard}${ocCard}${winPowerCard}${alertsCard}${lidCard}</div>
    </div>`;
  },

  bind(host, ctx) {
    const { t, state } = ctx;
    host.addEventListener('input', (e) => {
      const el = e.target;
      if (el.matches('[data-cpu-field]')) {
        const base = cpuDraft || { ...state.device.cpuLimits };
        cpuDraft = { ...base, [el.dataset.cpuField]: Number(el.value) };
      } else if (el.matches('[data-oc-field]')) {
        const base = ocDraft || { ...state.device.gpuOverclock };
        const key = el.dataset.ocField === 'core' ? 'core' : 'memory';
        ocDraft = { ...base, [key]: Number(el.value) };
      }
    });
    host.onclick = async (e) => {
      const btn = e.target.closest('button');
      if (!btn || !host.contains(btn)) return;
      if (btn.matches('[data-cpu-reset]')) {
        cpuDraft = { ...state.device.cpuLimitsDefault };
        ctx.rerender();
        ctx.setStatus('cpu', '', t('power.cpu.resetHint'));
        return;
      }
      if (btn.matches('[data-cpu-apply]')) {
        const payload = cpuDraft || { ...state.device.cpuLimits };
        const res = await ctx.run(CMD.POWER_SET_CPU_LIMITS, payload, { statusKey: 'cpu' });
        if (res.outcome === 'applied') { cpuDraft = null; ctx.rerender(); }
        else { cpuDraft = payload; ctx.rerender(); }
        return;
      }
      if (btn.matches('[data-oc-toggle]')) {
        const base = ocDraft || { ...state.device.gpuOverclock };
        ocDraft = { ...base, enabled: !base.enabled };
        ctx.rerender();
        return;
      }
      if (btn.matches('[data-oc-apply]')) {
        const payload = ocDraft || { ...state.device.gpuOverclock };
        const res = await ctx.run(CMD.POWER_SET_GPU_OVERCLOCK, payload, { statusKey: 'oc' });
        if (res.outcome === 'applied') { ocDraft = null; ctx.rerender(); }
        else { ocDraft = payload; ctx.rerender(); }
      }
    };
  },

  reset() {
    cpuDraft = null;
    ocDraft = null;
  },
};

namespace HonorMagicBookHelper;

using System.Diagnostics;
using System.Globalization;

/// <summary>
/// Power: the four charge limit modes and the high performance mode.
///
/// The charge limit is the setting that stays in the controller; performance mode is the
/// other power decision on this machine, and it has the same AC/battery constraints, so it
/// is the second card here instead of a page of its own. The condition card is the one
/// number that changes over months rather than minutes: the share of the design capacity a
/// full charge still holds.
/// </summary>
internal sealed class BatteryPage : ControlPanelPage
{
    private static readonly (BatteryProtectionMode Mode, PanelIcon Icon, string Ru, string En, string Zh, string RuSub, string EnSub, string ZhSub)[] Modes =
    [
        (BatteryProtectionMode.Disabled, PanelIcon.BatteryFull,
            "Отключено", "Off", "关闭",
            "до 100 %", "up to 100%", "充满至 100%"),
        (BatteryProtectionMode.Home, PanelIcon.Home,
            "Дом", "Home", "居家",
            "40–70 %", "40–70%", "40–70%"),
        (BatteryProtectionMode.Office, PanelIcon.Briefcase,
            "Офис", "Office", "办公",
            "70–90 %", "70–90%", "70–90%"),
        (BatteryProtectionMode.Travel, PanelIcon.Suitcase,
            "Путешествия", "Travel", "出行",
            "95–100 %", "95–100%", "95–100%")
    ];

    private readonly List<(BatteryProtectionMode Mode, RadioButton Button)> _buttons = [];
    private readonly Label _titleStatus;
    private readonly RangeBar _rangeBar;
    private readonly InfoRow _conclusion;
    private readonly Button _oneTimeButton;
    private readonly Label _status;
    private Card? _batteryConditionSection;
    private Label _healthValue = null!;
    private Label _healthNote = null!;
    private Label _reportStatus = null!;
    private Button _reportButton = null!;
    private Button _enableDiagnosticsButton = null!;
    private Label _performanceHint = null!;
    private Label _performanceStatus = null!;
    private Label _performanceTitleStatus = null!;
    private readonly List<(PerformanceMode Mode, RadioButton Button)> _performanceModes = [];
    private readonly List<(WindowsPowerMode Mode, RadioButton Button)> _powerModeButtons = [];
    private readonly List<(WindowsPowerMode Mode, RadioButton Button)> _batteryPowerModeButtons = [];
    private readonly List<(WindowsPowerMode Mode, RadioButton Button)> _acPowerModeButtons = [];
    private Label? _powerModeTitleStatus;
    private InfoRow? _powerPlanNote;
    private Button? _switchBalancedButton;
    private CheckBox? _powerModeAutoSwitch;
    private Control? _powerModeAutoPanel;
    private Label? _powerModeStatus;
    private readonly List<(int Percent, RadioButton Button)> _lowBatteryThresholds = [];
    private CheckBox _lowBatteryAlertSwitch = null!;
    private CheckBox _lowChargerAlertSwitch = null!;
    private Label _alertsStatus = null!;
    private CheckBox? _lidOpenSwitch;
    private Label? _lidOpenStatus;
    private bool _lidOpenBusy;
    private readonly List<(GpuMode Mode, RadioButton Button)> _gpuModeButtons = [];
    private Label? _gpuModeTitleStatus;
    private Label? _gpuModeNote;
    private Label? _gpuModeStatus;
    private bool _gpuModeBusy;
    private bool _gpuModeQuerying;
    private long _lastGpuModeQuery = long.MinValue;
    private int _gpuModeGeneration;
    private GpuMode? _gpuModeCurrent;
    private const long GpuModeQueryIntervalMilliseconds = 15_000;
    private readonly List<(FanNoiseMode Mode, RadioButton Button)> _fanNoiseButtons = [];
    private Label? _fanNoiseTitleStatus;
    private Label? _fanNoiseNote;
    private Label? _fanNoiseStatus;
    private bool _fanNoiseBusy;
    private FlatSlider? _fanLevelSlider;
    private Label? _fanLevelValue;
    private Button? _fanLevelApplyButton;
    private Label? _fanLevelStatus;
    private bool _fanLevelBusy;
    private bool _fanLevelInitialized;
    private readonly Dictionary<TuningParameter, FlatSlider> _tuningSliders = [];
    private readonly Dictionary<TuningParameter, Label> _tuningValues = [];
    private PerformanceTuningProfile? _tuningProfile;
    private bool _tuningCpuOnly;
    private Button? _tuningApplyButton;
    private Button? _tuningResetButton;
    private Label? _tuningStatus;
    private bool _tuningBusy;
    private CheckBox? _gpuOverclockSwitch;
    private FlatSlider? _gpuOverclockCoreSlider;
    private FlatSlider? _gpuOverclockMemorySlider;
    private Label? _gpuOverclockCoreValue;
    private Label? _gpuOverclockMemoryValue;
    private Button? _gpuOverclockApplyButton;
    private Label? _gpuOverclockStatus;
    private bool _gpuOverclockBusy;
    private bool _reportBusy;
    private bool _performanceBusy;
    private bool _updating;
    private bool _busy;
    private bool _probing;
    private bool _probePending;
    private int _probeGeneration;

    internal BatteryPage(ControlPanelForm owner) : base(owner)
    {
        BuildHeader(
            L.T("Батарея и производительность", "Battery & performance", "电池与性能"));

        var section = CreateSection(
            L.T("Диапазон заряда", "Charge range", "充电范围"),
            L.T("Ограничение заряда продлевает срок службы батареи.",
                "Limiting the charge extends battery lifespan.",
                "限制充电上限，延长电池寿命。"),
            out _titleStatus, PanelIcon.Range);

        var choices = new List<RadioButton>();
        foreach (var (mode, icon, ru, en, zh, ruSub, enSub, zhSub) in Modes)
        {
            var button = CreateChoice(L.T(ru, en, zh), TintFor(mode), L.T(ruSub, enSub, zhSub), icon);
            button.CheckedChanged += (_, _) =>
            {
                if (!_updating && button.Checked)
                    _ = ApplyAsync(mode);
            };
            _buttons.Add((mode, button));
            choices.Add(button);
        }
        section.Controls.Add(CreateChoiceGroup(choices, Metrics.RowHeightWithSub));

        // The scale shows the same range as the button labels: "40–70 %"
        // in words and "40–70 %" on the axis - two different representations of the same fact.
        _rangeBar = new RangeBar
        {
            Height = AppTheme.LegendFont.Height * 2 + Owner.Scale(Metrics.RangeBarTopPadding),
            Margin = new Padding(0, Owner.Scale(Metrics.Space4), 0, Owner.Scale(Metrics.Space2))
        };
        section.Controls.Add(_rangeBar);

        _conclusion = CreateInfoRow(AppTheme.Accent);
        section.Controls.Add(_conclusion);

        var startOneTimeText = L.T("Зарядить до 100% один раз", "Charge to 100% once", "临时充满一次");
        var cancelOneTimeText = L.T("Отменить и вернуть лимит", "Cancel and restore limit", "取消临时充满");
        var oneTimeWidth = ActionButtonWidth(startOneTimeText, cancelOneTimeText);
        var oneTimeRow = CreateRow();
        _oneTimeButton = CreateActionButton(startOneTimeText, oneTimeWidth, icon: PanelIcon.BatteryFull);
        _oneTimeButton.Click += async (_, _) => await ToggleOneTimeFullChargeAsync();
        oneTimeRow.Controls.Add(_oneTimeButton);
        section.Controls.Add(oneTimeRow);

        _status = CreateStatusLabel();
        section.Controls.Add(_status);

        BuildPowerAlertsCard();
        BuildPerformanceCard();
        if (PerformanceTuningController.IsSupported() || CpuPowerLimitController.IsSupported())
            BuildPerformanceTuningCard();
        if (GpuModeController.IsSupported())
            BuildGpuModeCard();
        BuildFanNoiseCard();
        if (FanLevelController.IsSupported())
            BuildFanLevelCard();
        if (GpuOverclockController.IsSupported())
            BuildGpuOverclockCard();
        if (WindowsPowerModeController.IsOverlaySupported)
            BuildWindowsPowerModeCard();
        if (LidOpenPowerOnController.IsSupported())
            BuildLidOpenPowerOnCard();
        BuildBatteryConditionCard();
    }

    /// <summary>
    /// Battery condition sits at the very bottom after all active charge, alert, performance,
    /// and power-on controls. The export button shares the reading row on the right so the
    /// card stays compact.
    /// </summary>
    private void BuildBatteryConditionCard()
    {
        var condition = CreateSection(
            L.T("Состояние батареи", "Battery condition", "电池健康"),
            null,
            PanelIcon.Battery);
        _batteryConditionSection = condition;

        var body = new Panel
        {
            AutoSize = false,
            BackColor = AppTheme.Card,
            Margin = Padding.Empty
        };

        _healthValue = new Label
        {
            Text = "—",
            Font = AppTheme.ValueFont,
            ForeColor = AppTheme.Foreground,
            BackColor = AppTheme.Card,
            AutoSize = false,
            Height = AppTheme.ValueFont.Height,
            Margin = Padding.Empty
        };
        body.Controls.Add(_healthValue);

        _healthNote = CreateDescription(string.Empty);
        _healthNote.Margin = Padding.Empty;
        body.Controls.Add(_healthNote);

        // The report is an export of this card: same numbers, plus the ones the card has
        // no room for (cycles, voltage, model). It sits on the right side of the reading row
        // rather than taking a separate line underneath.
        var reportText = L.T("Выгрузить отчёт", "Export report", "导出报告");
        var enableText = L.T("Включить службу диагностики и повторить", "Enable Diagnostic Policy Service and retry", "启用诊断策略服务并重试");

        _reportButton = CreateActionButton(reportText, ActionButtonWidth(reportText), icon: PanelIcon.Download);
        _reportButton.Margin = Padding.Empty;
        _reportButton.Click += async (_, _) => await ExportReportAsync();
        body.Controls.Add(_reportButton);

        void AlignBody()
        {
            var gap = Owner.Scale(Metrics.Space12);
            var space2 = Owner.Scale(Metrics.Space2);
            var leftWidth = Math.Max(
                Owner.Scale(Metrics.MinDescriptionWidth),
                body.ClientSize.Width - _reportButton.Width - gap);
            var noteMeasured = string.IsNullOrEmpty(_healthNote.Text)
                ? Size.Empty
                : TextRenderer.MeasureText(
                    _healthNote.Text, _healthNote.Font, new Size(leftWidth, int.MaxValue),
                    TextFormatFlags.WordBreak | TextFormatFlags.TextBoxControl | TextFormatFlags.Left);
            var noteHeight = noteMeasured.Height > 0 ? noteMeasured.Height + space2 : 0;

            _healthValue.SetBounds(0, 0, leftWidth, AppTheme.ValueFont.Height);
            _healthNote.SetBounds(0, _healthValue.Bottom + space2, leftWidth, noteHeight);

            var leftBottom = noteHeight > 0 ? _healthNote.Bottom : _healthValue.Bottom;
            var targetHeight = Math.Max(leftBottom, _reportButton.Height);
            _reportButton.Location = new Point(
                Math.Max(0, body.ClientSize.Width - _reportButton.Width),
                Math.Max(0, (targetHeight - _reportButton.Height) / 2));
            if (body.Height != targetHeight)
                body.Height = targetHeight;
        }

        body.Resize += (_, _) => AlignBody();
        body.HandleCreated += (_, _) => AlignBody();
        _healthNote.TextChanged += (_, _) => AlignBody();
        AlignBody();
        condition.Controls.Add(body);

        _reportStatus = CreateStatusLabel();
        condition.Controls.Add(_reportStatus);

        // The one thing that stops the export, and the one the card can repair itself: when
        // the Diagnostic Policy Service is disabled, powercfg cannot start it and the report
        // fails with 0x422. The button is hidden until that state is read, and the change it
        // makes is spelled out in its confirmation - the application does not touch system
        // services on its own.
        _enableDiagnosticsButton = CreateActionButton(enableText, ActionButtonWidth(enableText), icon: PanelIcon.Restore);
        _enableDiagnosticsButton.Margin = new Padding(
            0, Owner.Scale(Metrics.Space4), Owner.Scale(Metrics.ActionButtonGap), 0);
        _enableDiagnosticsButton.Visible = false;
        _enableDiagnosticsButton.Click += async (_, _) => await EnableDiagnosticsAndRetryAsync();
        condition.Controls.Add(_enableDiagnosticsButton);
    }

    /// <summary>
    /// Firmware lid-open power-on switch. Only shown once the privileged sensor read confirms
    /// BIOS supports 0x1E06, so unsupported models never display a dead card.
    /// </summary>
    private void BuildLidOpenPowerOnCard()
    {
        var section = CreateSection(
            L.T("Включение при открытии крышки", "Power on when lid opens", "开盖开机"),
            L.T("Автоматически включает ноутбук при открытии экрана.",
                "Powers on the laptop automatically when the lid is opened.",
                "打开屏幕盖子时自动开机。"),
            PanelIcon.Power);

        _lidOpenSwitch = CreateSwitch(
            L.T("Включать при открытии крышки", "Enable power on when lid opens", "启用开盖开机"),
            PanelIcon.Power);
        _lidOpenSwitch.CheckedChanged += (_, _) =>
        {
            if (!_updating && _lidOpenSwitch is not null)
                _ = ApplyLidOpenPowerOnAsync(_lidOpenSwitch.Checked);
        };
        section.Controls.Add(_lidOpenSwitch);

        _lidOpenStatus = CreateStatusLabel();
        section.Controls.Add(_lidOpenStatus);

        // When BIOS support is discovered lazily on the first sensor refresh, keep
        // Battery condition anchored at the very bottom of the page.
        if (_batteryConditionSection is not null)
            PlaceBefore(section, _batteryConditionSection);
    }

    private void RefreshLidOpenPowerOn(DeviceState state)
    {
        if (!LidOpenPowerOnController.IsSupported())
            return;

        if (_lidOpenSwitch is null)
            BuildLidOpenPowerOnCard();

        if (_lidOpenSwitch is null)
            return;

        _updating = true;
        _lidOpenSwitch.Enabled = !_lidOpenBusy;
        if (!_lidOpenBusy && state.LidOpenPowerOn is { } enabled)
            _lidOpenSwitch.Checked = enabled;
        _updating = false;
    }

    private async Task ApplyLidOpenPowerOnAsync(bool enabled)
    {
        if (_lidOpenBusy || _lidOpenSwitch is null || _lidOpenStatus is null)
            return;

        var previous = HardwareSettings.LidOpenPowerOn;
        _lidOpenBusy = true;
        _lidOpenSwitch.Enabled = false;
        SetBusy(_lidOpenStatus, L.T("Применяется…", "Applying…", "正在应用…"));

        var (outcome, error) = await BatteryApplyService.ApplyLidOpenPowerOnAsync(enabled);
        _lidOpenBusy = false;

        if (IsDisposed)
            return;

        _lidOpenSwitch.Enabled = true;
        if (outcome == HardwareApplyOutcome.Applied)
        {
            SetApplied(_lidOpenStatus);
            RefreshLidOpenPowerOn(DeviceState.Read());
            return;
        }

        SetStatus(_lidOpenStatus, DescribeOutcome(outcome, error),
            outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
        if (previous is { } rollback)
        {
            _updating = true;
            _lidOpenSwitch.Checked = rollback;
            _updating = false;
        }
    }

    /// <summary>
    /// Performance mode: smart, high performance and HUNTER (狂战). The three options are
    /// the same set the Windows battery page offers on the gaming models; high and HUNTER
    /// share the AC / 20 % charge constraint.
    /// </summary>
    private void BuildPerformanceCard()
    {
        var section = CreateSection(
            L.T("Режим производительности", "Performance mode", "性能模式"),
            L.T("Умный, высокопроизводительный или HUNTER (狂战). Высокая и HUNTER требуют питания от сети.",
                "Smart, high performance or HUNTER. High and HUNTER need AC power.",
                "智能、高能或狂战模式。高能与狂战需要接通电源。"),
            out _performanceTitleStatus,
            PanelIcon.Bolt);

        var items = new (PerformanceMode Mode, string Ru, string En, string Zh, string RuSub, string EnSub, string ZhSub, PanelIcon Icon, Tone Tone)[]
        {
            (PerformanceMode.Smart, "Умный", "Smart", "智能模式", "баланс", "balanced", "均衡", PanelIcon.BoltOff, Tone.Info),
            (PerformanceMode.Performance, "Высокая", "High", "高能模式", "производительность", "performance", "高能释放", PanelIcon.Bolt, Tone.Accent),
            (PerformanceMode.Hunter, "HUNTER", "HUNTER", "狂战模式", "максимум", "maximum", "满血性能", PanelIcon.Bolt, Tone.Accent)
        };
        var choices = new List<RadioButton>();
        foreach (var item in items)
        {
            var mode = item.Mode;
            var button = CreateChoice(L.T(item.Ru, item.En, item.Zh), item.Tone, L.T(item.RuSub, item.EnSub, item.ZhSub), item.Icon);
            button.CheckedChanged += (_, _) =>
            {
                if (!_updating && button.Checked)
                    _ = ApplyPerformanceAsync(mode);
            };
            _performanceModes.Add((mode, button));
            choices.Add(button);
        }
        section.Controls.Add(CreateChoiceGroup(choices, Metrics.RowHeightWithSub));

        _performanceHint = new Label
        {
            AutoSize = false,
            Height = LineHeight(AppTheme.LegendFont),
            Font = AppTheme.LegendFont,
            ForeColor = AppTheme.Muted,
            BackColor = AppTheme.Card,
            Margin = new Padding(0, 0, 0, 0)
        };
        section.Controls.Add(_performanceHint);

        _performanceStatus = CreateStatusLabel();
        section.Controls.Add(_performanceStatus);
    }

    /// <summary>
    /// Graphics mode: integrated, hybrid or discrete direct (MUX). The firmware stores the
    /// choice for the next boot; until the reboot the query still returns the current mode,
    /// so the pending target is kept in the settings registry and shown under the choices.
    /// </summary>
    private void BuildGpuModeCard()
    {
        var section = CreateSection(
            L.T("Режим видеокарты", "GPU mode", "显卡模式"),
            L.T("Интегрированная, гибридная или дискретная (MUX) графика. Изменение вступает в силу после перезагрузки.",
                "Integrated, hybrid or discrete (MUX) graphics. Changes take effect after a restart.",
                "集显、混合或独显直连。切换后需要重启生效。"),
            out _gpuModeTitleStatus,
            PanelIcon.Chip);
        _gpuModeTitleStatus.Text = "—";

        var items = new (GpuMode Mode, string Ru, string En, string Zh, string RuSub, string EnSub, string ZhSub, Tone Tone)[]
        {
            (GpuMode.Integrated, "Встроенная", "Integrated", "集显模式", "энергосбережение", "power saving", "省电", Tone.Info),
            (GpuMode.Hybrid, "Гибридная", "Hybrid", "混合模式", "Optimus", "Optimus", "自动切换", Tone.Accent),
            (GpuMode.Discrete, "Дискретная", "Discrete", "独显直连", "MUX", "MUX", "独显直连", Tone.Accent)
        };
        var choices = new List<RadioButton>();
        foreach (var item in items)
        {
            var mode = item.Mode;
            var button = CreateChoice(L.T(item.Ru, item.En, item.Zh), item.Tone,
                L.T(item.RuSub, item.EnSub, item.ZhSub), PanelIcon.Chip);
            button.CheckedChanged += (_, _) =>
            {
                if (!_updating && button.Checked)
                    _ = ApplyGpuModeAsync(mode);
            };
            _gpuModeButtons.Add((mode, button));
            choices.Add(button);
        }
        section.Controls.Add(CreateChoiceGroup(choices, Metrics.RowHeightWithSub));

        _gpuModeNote = new Label
        {
            AutoSize = false,
            Height = LineHeight(AppTheme.LegendFont),
            Font = AppTheme.LegendFont,
            ForeColor = AppTheme.Muted,
            BackColor = AppTheme.Card,
            Margin = new Padding(0, 0, 0, 0)
        };
        section.Controls.Add(_gpuModeNote);

        _gpuModeStatus = CreateStatusLabel();
        section.Controls.Add(_gpuModeStatus);
    }

    private static string GpuModeName(GpuMode mode) => mode switch
    {
        GpuMode.Integrated => L.T("Встроенная", "Integrated", "集显模式"),
        GpuMode.Discrete => L.T("Дискретная", "Discrete", "独显直连"),
        _ => L.T("Гибридная", "Hybrid", "混合模式")
    };

    private async Task RefreshGpuModeAsync()
    {
        if (_gpuModeBusy || _gpuModeQuerying || _gpuModeStatus is null)
            return;

        var now = Environment.TickCount64;
        if (_lastGpuModeQuery != long.MinValue
            && now - _lastGpuModeQuery < GpuModeQueryIntervalMilliseconds)
            return;

        _lastGpuModeQuery = now;
        _gpuModeQuerying = true;
        var generation = ++_gpuModeGeneration;
        GpuModeQueryResult result;
        try
        {
            result = await GpuModeController.QueryAsync();
        }
        catch (Exception exception)
        {
            AppLog.Error("Graphics mode query failed", exception);
            result = new GpuModeQueryResult(false, null, exception.Message);
        }
        finally
        {
            _gpuModeQuerying = false;
        }

        if (IsDisposed || generation != _gpuModeGeneration || _gpuModeBusy)
            return;

        if (!result.Ok || result.Mode is not { } current)
        {
            if (_gpuModeStatus is not null)
                SetStatus(_gpuModeStatus, result.Error ?? L.T(
                    "Не удалось прочитать режим видеокарты.",
                    "Could not read the graphics mode.",
                    "无法读取显卡模式。"), AppTheme.Danger);
            return;
        }

        _gpuModeCurrent = current;
        var pending = HardwareSettings.GpuModePending;
        if (pending is { } promised && promised == current)
        {
            // The reboot applied the pending target; stop showing it.
            HardwareSettings.GpuModePending = null;
            pending = null;
        }

        _updating = true;
        var shown = pending ?? current;
        foreach (var (mode, button) in _gpuModeButtons)
        {
            button.Enabled = true;
            button.Checked = mode == shown;
        }
        _updating = false;

        if (_gpuModeTitleStatus is not null)
            _gpuModeTitleStatus.Text = GpuModeName(current);
        if (_gpuModeNote is not null)
        {
            _gpuModeNote.Text = pending is { } pendingMode
                ? string.Format(L.T("Выбран режим «{0}». Он применится после перезагрузки; сейчас активен «{1}».",
                    "{0} is selected and will apply after a restart; {1} is active now.",
                    "已选择「{0}」，重启后生效；当前为「{1}」。"), GpuModeName(pendingMode), GpuModeName(current))
                : L.T("Изменение вступает в силу после перезагрузки.",
                    "A change takes effect after a restart.",
                    "切换后需要重启生效。");
        }
    }

    private async Task ApplyGpuModeAsync(GpuMode target)
    {
        if (_gpuModeBusy || _gpuModeStatus is null)
            return;

        _gpuModeBusy = true;
        _lastGpuModeQuery = long.MinValue;
        foreach (var (_, button) in _gpuModeButtons)
            button.Enabled = false;
        SetBusy(_gpuModeStatus, L.T("Применяется…", "Applying…", "正在应用…"));
        GpuModeSetResult result;
        try
        {
            result = await GpuModeController.SetAsync(target);
        }
        catch (Exception exception)
        {
            AppLog.Error("Applying the graphics mode failed", exception);
            result = new GpuModeSetResult(false, null, exception.Message);
        }
        finally
        {
            _gpuModeBusy = false;
        }

        if (IsDisposed)
            return;

        if (result.Ok)
        {
            if (_gpuModeCurrent is { } active && active == target)
            {
                HardwareSettings.GpuModePending = null;
                SetStatus(_gpuModeStatus, string.Format(L.T("«{0}» уже активен.",
                    "{0} is already active.",
                    "当前已是「{0}」。"), GpuModeName(target)), null);
            }
            else
            {
                // A write to a different mode stores the target for the next boot; the
                // current boot keeps reporting the old mode until the reboot.
                HardwareSettings.GpuModePending = target;
                SetStatus(_gpuModeStatus, string.Format(L.T("«{0}» будет применён после перезагрузки.",
                    "{0} will apply after a restart.",
                    "「{0}」将在重启后生效。"), GpuModeName(target)), null);
            }
        }
        else
        {
            SetStatus(_gpuModeStatus, result.Error ?? L.T(
                "Не удалось переключить режим видеокарты.",
                "Could not change the graphics mode.",
                "无法切换显卡模式。"), AppTheme.Danger);
        }

        var pending = HardwareSettings.GpuModePending;
        if (_gpuModeCurrent is { } current)
        {
            _updating = true;
            var shown = pending ?? current;
            foreach (var (mode, button) in _gpuModeButtons)
            {
                button.Enabled = true;
                button.Checked = mode == shown;
            }
            _updating = false;
            if (_gpuModeNote is not null)
            {
                _gpuModeNote.Text = pending is { } pendingMode
                    ? string.Format(L.T("Выбран режим «{0}». Он применится после перезагрузки; сейчас активен «{1}».",
                        "{0} is selected and will apply after a restart; {1} is active now.",
                        "已选择「{0}」，重启后生效；当前为「{1}」。"), GpuModeName(pendingMode), GpuModeName(current))
                    : L.T("Изменение вступает в силу после перезагрузки.",
                        "A change takes effect after a restart.",
                        "切换后需要重启生效。");
            }
        }
        else
        {
            foreach (var (_, button) in _gpuModeButtons)
                button.Enabled = true;
        }
    }

    /// <summary>
    /// Fan noise mode. The firmware command has no verified read counterpart, so the chosen
    /// level is persisted locally and shown as the current selection.
    /// </summary>
    private void BuildFanNoiseCard()
    {
        var section = CreateSection(
            L.T("Режим вентиляторов", "Fan noise mode", "风扇噪音模式"),
            L.T("Выберите окружение, под которое подстраивается вентилятор: тише или быстрее.",
                "Pick the environment the fan adapts to: quieter or faster.",
                "选择风扇适应的使用环境：更安静或更强劲。"),
            out _fanNoiseTitleStatus,
            PanelIcon.Fan);
        _fanNoiseTitleStatus.Text = "—";

        var items = new (FanNoiseMode Mode, string Ru, string En, string Zh, string RuSub, string EnSub, string ZhSub, Tone Tone)[]
        {
            (FanNoiseMode.Quiet, "Тихая среда", "Quiet", "安静环境", "минимум шума", "minimum noise", "最低噪音", Tone.Info),
            (FanNoiseMode.Standard, "Обычная среда", "Standard", "常规环境", "баланс", "balanced", "平衡", Tone.Info),
            (FanNoiseMode.Noisy, "Шумная среда", "Noisy", "嘈杂环境", "максимум охлаждения", "maximum cooling", "更强散热", Tone.Accent)
        };
        var choices = new List<RadioButton>();
        foreach (var item in items)
        {
            var mode = item.Mode;
            var button = CreateChoice(L.T(item.Ru, item.En, item.Zh), item.Tone,
                L.T(item.RuSub, item.EnSub, item.ZhSub), PanelIcon.Fan);
            button.CheckedChanged += (_, _) =>
            {
                if (!_updating && button.Checked)
                    _ = ApplyFanNoiseAsync(mode);
            };
            _fanNoiseButtons.Add((mode, button));
            choices.Add(button);
        }
        section.Controls.Add(CreateChoiceGroup(choices, Metrics.RowHeightWithSub));

        _fanNoiseNote = new Label
        {
            AutoSize = false,
            Height = LineHeight(AppTheme.LegendFont),
            Font = AppTheme.LegendFont,
            ForeColor = AppTheme.Muted,
            BackColor = AppTheme.Card,
            Margin = new Padding(0, 0, 0, 0)
        };
        section.Controls.Add(_fanNoiseNote);

        _fanNoiseStatus = CreateStatusLabel();
        section.Controls.Add(_fanNoiseStatus);
    }

    private void RefreshFanNoise()
    {
        if (_fanNoiseTitleStatus is null)
            return;

        _updating = true;
        var stored = HardwareSettings.FanNoiseMode is { } raw && raw is >= 1 and <= 3
            ? (FanNoiseMode)raw
            : (FanNoiseMode?)null;
        foreach (var (mode, button) in _fanNoiseButtons)
        {
            button.Enabled = !_fanNoiseBusy;
            if (!_fanNoiseBusy)
                button.Checked = stored == mode;
        }
        _fanNoiseTitleStatus.Text = stored is { } selected ? FanNoiseController.Name(selected) : "—";
        if (_fanNoiseNote is not null)
        {
            _fanNoiseNote.Text = stored is null
                ? L.T("Режим ещё не выбран. Нажмите вариант ниже, чтобы применить его.",
                    "No mode chosen yet. Pick one below to apply it.",
                    "尚未选择模式，点击下方选项应用。")
                : L.T("Выбор сохраняется в настройках приложения.",
                    "The choice is kept in the application settings.",
                    "所选模式保存在应用设置中。");
        }
        _updating = false;
    }

    private async Task ApplyFanNoiseAsync(FanNoiseMode target)
    {
        if (_fanNoiseBusy || _fanNoiseStatus is null)
            return;

        _fanNoiseBusy = true;
        _updating = true;
        foreach (var (_, button) in _fanNoiseButtons)
            button.Enabled = false;
        _updating = false;
        SetBusy(_fanNoiseStatus, L.T("Применяется…", "Applying…", "正在应用…"));
        try
        {
            var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
                () => PrivilegedHardware.TryRunFanNoiseTaskAsync(target),
                "--set-noise-mode",
                target.ToString());
            if (IsDisposed)
                return;
            if (outcome == HardwareApplyOutcome.Applied)
            {
                HardwareSettings.FanNoiseMode = (int)target;
                SetApplied(_fanNoiseStatus);
            }
            else
            {
                SetStatus(_fanNoiseStatus, DescribeOutcome(outcome, error),
                    outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
            }
        }
        catch (Exception exception)
        {
            if (!IsDisposed)
                SetStatus(_fanNoiseStatus, exception.Message, AppTheme.Danger);
        }
        finally
        {
            _fanNoiseBusy = false;
            if (!IsDisposed)
                RefreshFanNoise();
        }
    }

    /// <summary>
    /// A labelled slider row: caption and live value above a FlatSlider. The slider snaps
    /// through the caller's ValueChanged handler; this helper only builds the layout.
    /// </summary>
    private (FlatSlider Slider, Label ValueLabel) AddValueSliderRow(
        Card section, string label, string accessibleName, int minimum, int maximum, int value, string unit)
    {
        var header = new TableLayoutPanel
        {
            ColumnCount = 2,
            RowCount = 1,
            AutoSize = false,
            Height = LineHeight(AppTheme.BaseFont),
            BackColor = AppTheme.Card,
            Margin = new Padding(0, Owner.Scale(Metrics.Space2), 0, Owner.Scale(Metrics.Space2)),
            Padding = Padding.Empty
        };
        header.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100F));
        header.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute, Owner.Scale(Metrics.SliderValueWidth * 2)));
        header.RowStyles.Add(new RowStyle(SizeType.Percent, 100F));

        var nameLabel = new FlatLabel
        {
            Text = label,
            Font = AppTheme.BaseFont,
            ForeColor = AppTheme.Foreground,
            BackColor = AppTheme.Card,
            Dock = DockStyle.Fill,
            TextAlign = ContentAlignment.MiddleLeft,
            Margin = Padding.Empty
        };
        var valueLabel = new Label
        {
            Font = AppTheme.LegendFont,
            ForeColor = AppTheme.Muted,
            BackColor = AppTheme.Card,
            Dock = DockStyle.Fill,
            TextAlign = ContentAlignment.MiddleRight,
            Margin = Padding.Empty
        };
        header.Controls.Add(nameLabel, 0, 0);
        header.Controls.Add(valueLabel, 1, 0);
        section.Controls.Add(header);

        var slider = new FlatSlider
        {
            AccessibleName = accessibleName,
            ValueUnit = unit,
            Minimum = minimum,
            Maximum = maximum,
            Value = value,
            Height = Owner.Scale(Metrics.SliderHeight),
            Margin = new Padding(0, 0, 0, Owner.Scale(Metrics.Space4))
        };
        section.Controls.Add(slider);
        return (slider, valueLabel);
    }

    private static string FormatMegahertzOffset(int value)
        => value > 0 ? $"+{value} MHz" : "0 MHz";

    /// <summary>
    /// Fan level from HNSDK_AdjustSmartFan. The level count and the initial level come from
    /// the SDK and the installed HunterCampSmartFan.xml, so another supported model gets its
    /// own range rather than the five positions of one machine.
    /// </summary>
    private void BuildFanLevelCard()
    {
        var maxLevel = FanLevelController.MaxLevel;
        var saved = HardwareSettings.FanLevel;
        var initial = FanLevelController.Normalize(
            saved ?? FanLevelController.LoadDefaultLevel() ?? 0, maxLevel);

        var section = CreateSection(
            L.T("Уровень вентиляторов", "Fan level", "风扇档位"),
            L.T("Официальная интеллектуальная регулировка HONOR. Уровень 0 тише, старший уровень даёт максимальные обороты.",
                "HONOR smart fan levels. Level 0 favours quiet high performance; the highest level is full speed.",
                "荣耀智能风扇档位。0 档偏向安静高性能，最高档为满血转速。"),
            PanelIcon.Fan);

        var (slider, valueLabel) = AddValueSliderRow(
            section,
            L.T("Уровень", "Level", "档位"),
            L.T("Уровень вентиляторов", "Fan level", "风扇档位"),
            0, maxLevel, initial, string.Empty);
        _fanLevelSlider = slider;
        _fanLevelValue = valueLabel;
        _fanLevelValue.Text = $"{initial} / {maxLevel}";
        slider.ValueChanged += (_, _) =>
        {
            if (_updating || _fanLevelSlider is null || _fanLevelValue is null)
                return;
            _fanLevelValue.Text = $"{_fanLevelSlider.Value} / {maxLevel}";
        };

        var applyText = L.T("Применить уровень", "Apply level", "应用档位");
        var row = CreateRow();
        _fanLevelApplyButton = CreateActionButton(applyText, ActionButtonWidth(applyText), icon: PanelIcon.Fan);
        _fanLevelApplyButton.Click += async (_, _) =>
        {
            if (_fanLevelSlider is not null)
                await ApplyFanLevelAsync(_fanLevelSlider.Value);
        };
        row.Controls.Add(_fanLevelApplyButton);
        section.Controls.Add(row);

        _fanLevelStatus = CreateStatusLabel();
        section.Controls.Add(_fanLevelStatus);
        _fanLevelInitialized = true;
    }

    private void RefreshFanLevel()
    {
        if (_fanLevelSlider is null || _fanLevelApplyButton is null)
            return;

        _updating = true;
        _fanLevelSlider.Enabled = !_fanLevelBusy;
        _fanLevelApplyButton.Enabled = !_fanLevelBusy;
        if (!_fanLevelBusy && !_fanLevelInitialized && HardwareSettings.FanLevel is { } saved)
        {
            var normalized = FanLevelController.Normalize(saved, FanLevelController.MaxLevel);
            _fanLevelSlider.Value = normalized;
            if (_fanLevelValue is not null)
                _fanLevelValue.Text = $"{normalized} / {FanLevelController.MaxLevel}";
        }
        _fanLevelInitialized = true;
        _updating = false;
    }

    private async Task ApplyFanLevelAsync(int level)
    {
        if (_fanLevelBusy || _fanLevelApplyButton is null || _fanLevelStatus is null)
            return;

        _fanLevelBusy = true;
        _updating = true;
        if (_fanLevelSlider is not null)
            _fanLevelSlider.Enabled = false;
        _fanLevelApplyButton.Enabled = false;
        _updating = false;
        SetBusy(_fanLevelStatus, L.T("Применяется…", "Applying…", "正在应用…"));
        try
        {
            var (outcome, error) = await FanLevelController.ApplyAsync(level);
            if (IsDisposed)
                return;
            if (outcome == HardwareApplyOutcome.Applied)
            {
                SetApplied(_fanLevelStatus);
            }
            else
            {
                SetStatus(_fanLevelStatus, DescribeOutcome(outcome, error),
                    outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
            }
        }
        catch (Exception exception)
        {
            if (!IsDisposed)
                SetStatus(_fanLevelStatus, exception.Message, AppTheme.Danger);
        }
        finally
        {
            _fanLevelBusy = false;
            if (!IsDisposed)
                RefreshFanLevel();
        }
    }

    /// <summary>
    /// CPU/GPU power limits from HunterCampCustomMode.xml. On custom-mode platforms all ten
    /// fields go through HNSDK_SetBasicOptimizeItems; on platforms without that WMI packet
    /// the four CPU limits (PL1/PL2/Tau/TCC) go through the granular MMIO setters instead.
    /// </summary>
    private void BuildPerformanceTuningCard()
    {
        if (!PerformanceTuningProfile.TryLoad(out var profile) || profile is null)
            return;

        var fullTuning = HonorHnsdk.IsBasicTuningSupported;
        if (!fullTuning && !CpuPowerLimitController.IsSupported())
            return;
        _tuningCpuOnly = !fullTuning;
        var parameters = _tuningCpuOnly
            ? PerformanceTuningProfile.CpuParameters
            : PerformanceTuningProfile.Ordered;

        var section = CreateSection(
            _tuningCpuOnly
                ? L.T("Лимиты мощности ЦП", "CPU power limits", "CPU 功耗限制")
                : L.T("Настройка мощности", "Power limits", "功耗调节"),
            _tuningCpuOnly
                ? L.T("Долгосрочные и кратковременные лимиты ЦП (PL1/PL2/Tau/TCC). Диапазоны берутся из установленного HunterCamp.",
                    "Long- and short-term CPU limits (PL1/PL2/Tau/TCC). Ranges come from the installed HunterCamp configuration.",
                    "调整 CPU 长时/短时功耗与温度墙，范围来自本机 HunterCamp 配置。")
                : L.T("Долгосрочные и краткосрочные лимиты ЦП и ГП. Диапазоны берутся из установленного HunterCamp.",
                    "Long and short term CPU/GPU power limits. Ranges come from the installed HunterCamp configuration.",
                    "调整处理器与显卡的功耗和温度上限，范围来自本机 HunterCamp 配置。"),
            PanelIcon.Bolt);

        _tuningProfile = profile;
        var values = ResolveTuningValues(profile);
        foreach (var parameter in parameters)
        {
            var range = profile.Range(parameter);
            var unit = PerformanceTuningProfile.Unit(parameter);
            var label = TuningParameterName(parameter);
            var (slider, valueLabel) = AddValueSliderRow(
                section, label, label, range.Min, range.Max, values[(int)parameter], unit);
            slider.ValueChanged += (_, _) =>
            {
                if (_updating || _tuningBusy || _tuningProfile is null)
                    return;
                var snapped = _tuningProfile.Normalize(parameter, slider.Value);
                if (slider.Value != snapped)
                    slider.Value = snapped;
                valueLabel.Text = $"{snapped} {unit}";
            };
            valueLabel.Text = $"{values[(int)parameter]} {unit}";
            _tuningSliders[parameter] = slider;
            _tuningValues[parameter] = valueLabel;
        }

        section.Controls.Add(CreateRule());

        var resetText = L.T("Сбросить", "Restore defaults", "恢复默认");
        var applyText = L.T("Применить", "Apply", "应用");
        var buttonWidth = ActionButtonWidth(resetText, applyText);
        var row = CreateRow();
        _tuningResetButton = CreateActionButton(resetText, buttonWidth, icon: PanelIcon.Restore);
        _tuningResetButton.Click += (_, _) =>
        {
            if (_tuningBusy || _tuningProfile is null)
                return;
            SetTuningSliders(_tuningProfile, _tuningProfile.DefaultValues);
            if (_tuningStatus is not null)
                SetStatus(_tuningStatus, L.T("Значения по умолчанию выбраны, нажмите «Применить».",
                    "Default values selected; press Apply.",
                    "已填入默认值，点击应用后生效。"));
        };
        row.Controls.Add(_tuningResetButton);

        _tuningApplyButton = CreateActionButton(applyText, buttonWidth, variant: ActionButtonVariant.Primary, icon: PanelIcon.Bolt);
        _tuningApplyButton.Click += async (_, _) => await ApplyPerformanceTuningAsync();
        row.Controls.Add(_tuningApplyButton);
        section.Controls.Add(row);

        _tuningStatus = CreateStatusLabel();
        section.Controls.Add(_tuningStatus);
    }

    private int[] ResolveTuningValues(PerformanceTuningProfile profile)
    {
        if (_tuningCpuOnly)
        {
            if (HardwareSettings.CpuPowerTuningValues is { Length: > 0 } storedCpu
                && profile.TryParseCpuValues(storedCpu, out var storedCpuValues))
                return storedCpuValues;
            return profile.ExpandCpuLimits(profile.InitialCpuLimits);
        }

        if (HardwareSettings.PerformanceTuningValues is { Length: > 0 } stored
            && profile.TryParseValues(stored, out var storedValues))
            return storedValues;
        return [.. profile.InitialValues];
    }

    private void SetTuningSliders(PerformanceTuningProfile profile, IReadOnlyList<int> values)
    {
        var normalized = profile.NormalizeAll(values);
        _updating = true;
        try
        {
            foreach (var parameter in PerformanceTuningProfile.Ordered)
            {
                if (!_tuningSliders.TryGetValue(parameter, out var slider))
                    continue;
                var value = normalized[(int)parameter];
                slider.Value = value;
                if (_tuningValues.TryGetValue(parameter, out var label))
                    label.Text = $"{value} {PerformanceTuningProfile.Unit(parameter)}";
            }
        }
        finally
        {
            _updating = false;
        }
    }

    private int[] CurrentTuningValues()
    {
        var result = new int[PerformanceTuningProfile.Ordered.Length];
        foreach (var parameter in PerformanceTuningProfile.Ordered)
        {
            if (_tuningSliders.TryGetValue(parameter, out var slider))
                result[(int)parameter] = slider.Value;
        }
        return result;
    }

    private void SetTuningControlsEnabled(bool enabled)
    {
        _updating = true;
        try
        {
            foreach (var slider in _tuningSliders.Values)
                slider.Enabled = enabled;
            if (_tuningApplyButton is not null)
                _tuningApplyButton.Enabled = enabled;
            if (_tuningResetButton is not null)
                _tuningResetButton.Enabled = enabled;
        }
        finally
        {
            _updating = false;
        }
    }

    private async Task ApplyPerformanceTuningAsync()
    {
        if (_tuningBusy || _tuningProfile is null || _tuningStatus is null)
            return;

        var values = CurrentTuningValues();
        _tuningBusy = true;
        SetTuningControlsEnabled(false);
        SetBusy(_tuningStatus, L.T("Применяется…", "Applying…", "正在应用…"));
        try
        {
            var (outcome, error) = _tuningCpuOnly
                ? await CpuPowerLimitController.ApplyAsync(_tuningProfile, values)
                : await PerformanceTuningController.ApplyAsync(_tuningProfile, values);
            if (IsDisposed)
                return;
            if (outcome == HardwareApplyOutcome.Applied)
            {
                SetApplied(_tuningStatus);
            }
            else
            {
                SetStatus(_tuningStatus, DescribeOutcome(outcome, error),
                    outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
            }
        }
        catch (Exception exception)
        {
            if (!IsDisposed)
                SetStatus(_tuningStatus, exception.Message, AppTheme.Danger);
        }
        finally
        {
            _tuningBusy = false;
            if (!IsDisposed)
                SetTuningControlsEnabled(true);
        }
    }

    private static string TuningParameterName(TuningParameter parameter) => parameter switch
    {
        TuningParameter.CpuSinglePl1 => L.T("ЦП: длительный PL1", "CPU long-term PL1", "CPU 长时运行功耗（PL1）"),
        TuningParameter.CpuDualPl1 => L.T("ЦП: PL1 при общей нагрузке", "CPU PL1 under cross load", "双满载 CPU 长时运行功耗"),
        TuningParameter.CpuSinglePl2 => L.T("ЦП: кратковременный PL2", "CPU short-term PL2", "CPU 短时运行功耗（PL2）"),
        TuningParameter.CpuTau => L.T("Время Turbo PL2", "PL2 hold time (Tau)", "PL2 持续时间（Tau）"),
        TuningParameter.CpuTcc => L.T("Температурный порог ЦП", "CPU temperature limit", "CPU 温度墙"),
        TuningParameter.GpuNvidiaDb => L.T("Dynamic Boost ГП", "GPU Dynamic Boost", "显卡动态调节功耗值（DB）"),
        TuningParameter.GpuCpuMaxPower => L.T("Dynamic Boost ГП для ЦП", "GPU to CPU Dynamic Boost", "显卡可分配到 CPU 的动态调节功耗"),
        TuningParameter.GpuMaxTgp => L.T("Лимит TGP", "Configurable TGP", "显卡可调节功耗值"),
        TuningParameter.GpuMaxTemperature => L.T("Температурный порог ГП", "GPU temperature limit", "GPU 温度墙"),
        TuningParameter.GpuCpuWattage => L.T("Общий лимит ЦП от сети", "Total CPU power target on AC", "触发动态分配的 CPU 功耗"),
        _ => "—"
    };

    private void BuildGpuOverclockCard()
    {
        var (defaultCore, defaultMemory) = GpuOverclockController.DefaultOffsets();
        var savedCore = GpuOverclockController.NormalizeCore(HardwareSettings.GpuOverclockCoreOffset);
        var savedMemory = GpuOverclockController.NormalizeMemory(HardwareSettings.GpuOverclockMemoryOffset);
        var core = savedCore > 0 || savedMemory > 0 ? savedCore : defaultCore;
        var memory = savedCore > 0 || savedMemory > 0 ? savedMemory : defaultMemory;

        var section = CreateSection(
            L.T("Разгон GPU", "GPU overclock", "GPU 超频"),
            L.T("Смещение частоты ядра и памяти через HONOR HNSDK. Сбрасывается после перезагрузки.",
                "Core and memory clock offsets via HONOR HNSDK. Reset after a restart.",
                "通过荣耀 HNSDK 调整核心与显存频率偏移，重启后失效。"),
            PanelIcon.Chip);

        _gpuOverclockSwitch = CreateSwitch(
            L.T("Включить разгон GPU", "Enable GPU overclock", "启用 GPU 超频"),
            PanelIcon.Chip);
        _gpuOverclockSwitch.CheckedChanged += (_, _) =>
        {
            if (!_updating && _gpuOverclockSwitch is not null && _gpuOverclockSwitch.Enabled)
                _ = ApplyGpuOverclockAsync(_gpuOverclockSwitch.Checked);
        };
        section.Controls.Add(_gpuOverclockSwitch);

        var (coreSlider, coreValue) = AddValueSliderRow(
            section,
            L.T("Смещение ядра", "Core offset", "核心偏移"),
            L.T("Смещение частоты ядра", "Core clock offset", "核心频率偏移"),
            0, GpuOverclockController.MaxCoreOffsetMhz, core, "MHz");
        _gpuOverclockCoreSlider = coreSlider;
        _gpuOverclockCoreValue = coreValue;
        coreValue.Text = FormatMegahertzOffset(core);
        coreSlider.ValueChanged += (_, _) =>
        {
            if (_updating || _gpuOverclockCoreSlider is null || _gpuOverclockCoreValue is null)
                return;
            _gpuOverclockCoreValue.Text = FormatMegahertzOffset(_gpuOverclockCoreSlider.Value);
        };

        var (memorySlider, memoryValue) = AddValueSliderRow(
            section,
            L.T("Смещение памяти", "Memory offset", "显存偏移"),
            L.T("Смещение частоты памяти", "Memory clock offset", "显存频率偏移"),
            0, GpuOverclockController.MaxMemoryOffsetMhz, memory, "MHz");
        _gpuOverclockMemorySlider = memorySlider;
        _gpuOverclockMemoryValue = memoryValue;
        memoryValue.Text = FormatMegahertzOffset(memory);
        memorySlider.ValueChanged += (_, _) =>
        {
            if (_updating || _gpuOverclockMemorySlider is null || _gpuOverclockMemoryValue is null)
                return;
            _gpuOverclockMemoryValue.Text = FormatMegahertzOffset(_gpuOverclockMemorySlider.Value);
        };

        var applyText = L.T("Применить разгон", "Apply overclock", "应用超频");
        var row = CreateRow();
        _gpuOverclockApplyButton = CreateActionButton(applyText, ActionButtonWidth(applyText), icon: PanelIcon.Bolt);
        _gpuOverclockApplyButton.Click += async (_, _) =>
        {
            if (_gpuOverclockSwitch is not null)
                await ApplyGpuOverclockAsync(_gpuOverclockSwitch.Checked);
        };
        row.Controls.Add(_gpuOverclockApplyButton);
        section.Controls.Add(row);

        _gpuOverclockStatus = CreateStatusLabel();
        section.Controls.Add(_gpuOverclockStatus);
    }

    private void RefreshGpuOverclock()
    {
        if (_gpuOverclockSwitch is null)
            return;

        _updating = true;
        _gpuOverclockSwitch.Enabled = !_gpuOverclockBusy;
        if (!_gpuOverclockBusy)
            _gpuOverclockSwitch.Checked = HardwareSettings.GpuOverclockEnabled;
        if (_gpuOverclockCoreSlider is not null)
            _gpuOverclockCoreSlider.Enabled = !_gpuOverclockBusy;
        if (_gpuOverclockMemorySlider is not null)
            _gpuOverclockMemorySlider.Enabled = !_gpuOverclockBusy;
        if (_gpuOverclockApplyButton is not null)
            _gpuOverclockApplyButton.Enabled = !_gpuOverclockBusy;
        _updating = false;
    }

    private async Task ApplyGpuOverclockAsync(bool enabled)
    {
        if (_gpuOverclockBusy || _gpuOverclockSwitch is null || _gpuOverclockStatus is null)
            return;

        var core = _gpuOverclockCoreSlider?.Value ?? 0;
        var memory = _gpuOverclockMemorySlider?.Value ?? 0;
        _gpuOverclockBusy = true;
        _updating = true;
        _gpuOverclockSwitch.Enabled = false;
        if (_gpuOverclockCoreSlider is not null)
            _gpuOverclockCoreSlider.Enabled = false;
        if (_gpuOverclockMemorySlider is not null)
            _gpuOverclockMemorySlider.Enabled = false;
        if (_gpuOverclockApplyButton is not null)
            _gpuOverclockApplyButton.Enabled = false;
        _updating = false;
        SetBusy(_gpuOverclockStatus, L.T("Применяется…", "Applying…", "正在应用…"));
        try
        {
            var (outcome, error) = await GpuOverclockController.ApplyAsync(enabled, core, memory);
            if (IsDisposed)
                return;
            if (outcome == HardwareApplyOutcome.Applied)
            {
                SetApplied(_gpuOverclockStatus);
            }
            else
            {
                SetStatus(_gpuOverclockStatus, DescribeOutcome(outcome, error),
                    outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
            }
        }
        catch (Exception exception)
        {
            if (!IsDisposed)
                SetStatus(_gpuOverclockStatus, exception.Message, AppTheme.Danger);
        }
        finally
        {
            _gpuOverclockBusy = false;
            if (!IsDisposed)
                RefreshGpuOverclock();
        }
    }

    private void BuildWindowsPowerModeCard()
    {
        var section = CreateSection(
            L.T("Режим питания Windows", "Windows power mode", "Windows 电源模式"),
            L.T("Выбор «Производительности» включает высокую производительность.",
                "Controls the Windows power mode. Best performance also turns on high performance.",
                "调节 Windows 电源模式。选择最佳性能会同步开启高性能模式。"),
            out var titleStatus,
            PanelIcon.Power);
        _powerModeTitleStatus = titleStatus;

        _powerPlanNote = CreateInfoRow(AppTheme.Caution);
        _powerPlanNote.Visible = false;
        section.Controls.Add(_powerPlanNote);

        var switchBalancedText = L.T("Переключить на «Сбалансированную»", "Switch to Balanced plan", "切回平衡电源计划");
        var balancedRow = CreateRow();
        _switchBalancedButton = CreateActionButton(
            switchBalancedText, ActionButtonWidth(switchBalancedText), icon: PanelIcon.Restore);
        _switchBalancedButton.Visible = false;
        _switchBalancedButton.Click += async (_, _) =>
        {
            if (_performanceBusy)
                return;
            if (!WindowsPowerModeController.TrySwitchToBalancedScheme())
            {
                SetStatus(_powerModeStatus!, L.T(
                    "Не удалось переключить схему питания.",
                    "Could not switch the power plan.",
                    "无法切换电源计划。"), AppTheme.Danger);
                RefreshWindowsPowerMode();
                return;
            }

            if (HardwareSettings.WindowsPowerModeAutoSwitch)
            {
                await ApplyAutoSwitchFromPanelAsync("balanced");
            }
            else if (HardwareSettings.PerformanceMode != PerformanceMode.Smart)
            {
                WindowsPowerModeService.SyncForPerformanceMode(true, "balanced");
                SetApplied(_powerModeStatus!);
                RefreshWindowsPowerMode();
            }
            else
            {
                SetApplied(_powerModeStatus!);
                RefreshWindowsPowerMode();
            }
        };
        balancedRow.Controls.Add(_switchBalancedButton);
        section.Controls.Add(balancedRow);

        var currentChoices = BuildPowerModeChoices(_powerModeButtons, mode =>
            _ = ApplyWindowsPowerModeAsync(mode, "panel"), includeBestPerformance: true);
        section.Controls.Add(CreateChoiceGroup(currentChoices));

        section.Controls.Add(CreateRule());

        _powerModeAutoSwitch = CreateSwitch(
            L.T("Переключать при смене питания", "Switch automatically on AC / battery", "插拔电源时自动切换"),
            PanelIcon.Plug);
        _powerModeAutoSwitch.CheckedChanged += async (_, _) =>
        {
            if (_updating)
                return;
            if (_performanceBusy)
            {
                RefreshWindowsPowerMode();
                return;
            }

            HardwareSettings.WindowsPowerModeAutoSwitch = _powerModeAutoSwitch.Checked;
            if (_powerModeAutoSwitch.Checked)
            {
                await ApplyAutoSwitchFromPanelAsync("panel");
            }
            else
            {
                SetApplied(_powerModeStatus!);
                RefreshWindowsPowerMode();
            }
        };
        section.Controls.Add(_powerModeAutoSwitch);

        var autoPanel = new VerticalStack { BackColor = AppTheme.Card };
        var batteryChoices = BuildPowerModeChoices(
            _batteryPowerModeButtons,
            mode => _ = ApplyAutoRuleChoiceAsync(mode, isAc: false),
            includeBestPerformance: false);
        autoPanel.Controls.Add(CreateLabeledChoiceGroup(
            L.T("От батареи", "On battery", "电池供电"), batteryChoices));

        var acChoices = BuildPowerModeChoices(
            _acPowerModeButtons,
            mode => _ = ApplyAutoRuleChoiceAsync(mode, isAc: true),
            includeBestPerformance: true);
        autoPanel.Controls.Add(CreateLabeledChoiceGroup(
            L.T("От сети", "On AC power", "接通电源"), acChoices));

        _powerModeAutoPanel = autoPanel;
        section.Controls.Add(autoPanel);

        _powerModeStatus = CreateStatusLabel();
        section.Controls.Add(_powerModeStatus);
    }

    private void BuildPowerAlertsCard()
    {
        var section = CreateSection(
            L.T("Уведомления о питании", "Battery & power alerts", "电量与供电提醒"),
            null,
            PanelIcon.Notifications);

        _lowBatteryAlertSwitch = CreateSwitch(
            L.T("Предупреждать о низком заряде", "Low battery alert", "低电量提醒"),
            PanelIcon.Battery);
        _lowBatteryAlertSwitch.CheckedChanged += (_, _) =>
        {
            if (_updating)
                return;

            HardwareSettings.LowBatteryAlertEnabled = _lowBatteryAlertSwitch.Checked;
            SetApplied(_alertsStatus);
            RefreshPowerAlerts();
        };
        section.Controls.Add(_lowBatteryAlertSwitch);

        var thresholdChoices = new List<RadioButton>();
        foreach (var threshold in new[] { 15, 20, 25 })
        {
            var value = threshold;
            var button = CreateChoice($"{value}%");
            button.CheckedChanged += (_, _) =>
            {
                if (_updating || !button.Checked)
                    return;

                HardwareSettings.LowBatteryAlertPercent = value;
                SetApplied(_alertsStatus);
            };
            _lowBatteryThresholds.Add((value, button));
            thresholdChoices.Add(button);
        }
        section.Controls.Add(CreateLabeledChoiceGroup(
            L.T("Порог заряда", "Threshold", "提醒阈值"), thresholdChoices));

        section.Controls.Add(CreateRule());

        _lowChargerAlertSwitch = CreateSwitch(
            L.T("Предупреждать о слабой зарядке", "Alert when charger power is insufficient", "充电器功率不足时提醒"),
            PanelIcon.Plug);
        _lowChargerAlertSwitch.CheckedChanged += (_, _) =>
        {
            if (_updating)
                return;

            HardwareSettings.LowPowerChargerAlertEnabled = _lowChargerAlertSwitch.Checked;
            SetApplied(_alertsStatus);
        };
        section.Controls.Add(_lowChargerAlertSwitch);

        section.Controls.Add(CreateDescription(L.T(
            "Проверяет мощность один раз при подключении или запуске от сети и предупреждает, если её не хватает.",
            "Checks once when plugging in or booting on AC, and alerts if power is low or the battery still drains.",
            "插入充电器或接电开机时检测一次，功率偏低或仍持续掉电时提醒。")));

        _alertsStatus = CreateStatusLabel();
        section.Controls.Add(_alertsStatus);
    }

    private void RefreshPowerAlerts()
    {
        _updating = true;
        var lowEnabled = HardwareSettings.LowBatteryAlertEnabled;
        _lowBatteryAlertSwitch.Checked = lowEnabled;
        var threshold = HardwareSettings.LowBatteryAlertPercent;
        foreach (var (percent, button) in _lowBatteryThresholds)
        {
            button.Enabled = lowEnabled;
            button.Checked = percent == threshold;
        }
        _lowChargerAlertSwitch.Checked = HardwareSettings.LowPowerChargerAlertEnabled;
        _updating = false;
    }

    private List<RadioButton> BuildPowerModeChoices(
        List<(WindowsPowerMode Mode, RadioButton Button)> target,
        Action<WindowsPowerMode> onSelected,
        bool includeBestPerformance)
    {
        var choices = new List<RadioButton>();
        var items = includeBestPerformance
            ? new[]
              {
                  (WindowsPowerMode.BestPowerEfficiency, Tone.Accent),
                  (WindowsPowerMode.Balanced, Tone.Info),
                  (WindowsPowerMode.BestPerformance, Tone.Accent)
              }
            : new[]
              {
                  (WindowsPowerMode.BestPowerEfficiency, Tone.Accent),
                  (WindowsPowerMode.Balanced, Tone.Info)
              };
        foreach (var (mode, tone) in items)
        {
            var value = mode;
            var button = CreateChoice(WindowsPowerModeController.ModeName(value), tone);
            button.CheckedChanged += (_, _) =>
            {
                if (!_updating && button.Checked)
                    onSelected(value);
            };
            target.Add((value, button));
            choices.Add(button);
        }
        return choices;
    }

    private void RefreshWindowsPowerMode()
    {
        if (_powerModeTitleStatus is null)
            return;

        var activeScheme = WindowsPowerModeController.GetActiveScheme();
        var isBalanced = activeScheme == WindowsPowerModeController.BalancedSchemeGuid;
        var currentMode = WindowsPowerModeController.GetCurrentMode();

        if (!isBalanced)
        {
            var planName = activeScheme is { } id
                ? WindowsPowerModeController.GetActiveSchemeName(id) ?? L.T("Другая схема", "Custom plan", "自定义计划")
                : L.T("Другая схема", "Custom plan", "自定义计划");
            _powerModeTitleStatus.Text = planName;
            _powerPlanNote!.SetText(string.Format(
                L.T("Сейчас активна схема «{0}». Режим питания работает только в «Сбалансированной».",
                    "Active plan is {0}. Power mode only takes effect on the Balanced plan.",
                    "当前计划为「{0}」，切回「平衡」后电源模式才会生效。"),
                planName));
            _powerPlanNote.Visible = true;
            _switchBalancedButton!.Visible = true;
        }
        else
        {
            _powerModeTitleStatus.Text = currentMode is { } mode
                ? WindowsPowerModeController.ModeName(mode)
                : string.Empty;
            _powerPlanNote!.Visible = false;
            _switchBalancedButton!.Visible = false;
        }

        _updating = true;
        foreach (var (windowsMode, button) in _powerModeButtons)
        {
            button.Enabled = isBalanced && !_performanceBusy;
            if (!_performanceBusy)
                button.Checked = isBalanced && currentMode == windowsMode;
        }

        if (_switchBalancedButton is not null)
            _switchBalancedButton.Enabled = !_performanceBusy;

        var auto = HardwareSettings.WindowsPowerModeAutoSwitch;
        _powerModeAutoSwitch!.Enabled = !_performanceBusy;
        _powerModeAutoSwitch.Checked = auto;
        _powerModeAutoPanel!.Visible = auto;
        var onBattery = HardwareSettings.WindowsPowerModeOnBattery;
        foreach (var (mode, button) in _batteryPowerModeButtons)
        {
            button.Enabled = !_performanceBusy;
            button.Checked = mode == onBattery;
        }
        var onAc = HardwareSettings.WindowsPowerModeOnAc;
        foreach (var (mode, button) in _acPowerModeButtons)
        {
            button.Enabled = !_performanceBusy;
            button.Checked = mode == onAc;
        }
        _updating = false;
    }

    /// <summary>
    /// Tone of the selected mode: grey for "off" and accent for every active preset.
    /// Office and Travel used to differ from Home, which made one row look like two kinds
    /// of choice. Only the border is tinted.
    /// </summary>
    private static Tone TintFor(BatteryProtectionMode mode) => mode switch
    {
        BatteryProtectionMode.Disabled => Tone.Muted,
        BatteryProtectionMode.Home => Tone.Accent,
        BatteryProtectionMode.Office => Tone.Accent,
        _ => Tone.Accent
    };

    internal override void RefreshState()
    {
        if (IsDisposed)
            return;

        var state = DeviceState.Read();
        // Performance first: the charge block below returns early when the controller does
        // not answer, and the performance switch must still show its own state.
        RefreshPerformance(state);
        if (_gpuModeStatus is not null)
            _ = RefreshGpuModeAsync();
        RefreshFanNoise();
        RefreshFanLevel();
        RefreshGpuOverclock();
        RefreshWindowsPowerMode();
        RefreshPowerAlerts();
        RefreshLidOpenPowerOn(state);

        var power = SystemInformation.PowerStatus;
        var percentValue = DeviceState.BatteryPercent(power);
        var percent = percentValue is { } value ? $"{value}%" : "—";
        _titleStatus.Text = $"{percent} · {PowerWord(power)}";
        _rangeBar.SetMarker(percentValue);
        _ = RefreshBatteryAndDiagnosticsAsync();

        if (_busy)
            return;

        _updating = true;
        foreach (var (mode, button) in _buttons)
            button.Checked = state.BatteryMode == mode;
        _updating = false;

        var oneTimeRestore = HardwareSettings.OneTimeFullChargeRestoreMode;
        if (oneTimeRestore is { } restoreMode
            && state.BatteryMode is null or BatteryProtectionMode.Disabled)
        {
            _oneTimeButton.Text = L.T("Отменить и вернуть лимит", "Cancel and restore limit", "取消临时充满");
            _oneTimeButton.Visible = true;
            _rangeBar.Visible = true;
            _rangeBar.SetRange(0, 100);
            _conclusion.BarColor = AppTheme.Caution;
            _conclusion.SetText(string.Format(
                L.T("Временный заряд до 100% · вернёт «{0}» после отключения питания или перезагрузки",
                    "Charging to 100% once · restores {0} when unplugged or restarted",
                    "临时充满至 100% · 拔掉电源或下次开机后恢复为{0}"),
                ModeName(restoreMode)));
            return;
        }

        _oneTimeButton.Text = L.T("Зарядить до 100% один раз", "Charge to 100% once", "临时充满一次");
        _oneTimeButton.Visible = state.BatteryMode is not null and not BatteryProtectionMode.Disabled;

        if (state.BatteryMode is null)
        {
            _rangeBar.Visible = false;
            _conclusion.BarColor = AppTheme.Muted;
            _conclusion.SetText(L.T(
                "Текущий режим не прочитан.",
                "The current mode could not be read.",
                "未读取到当前模式。"));
            return;
        }

        var range = state.ChargeStart.HasValue && state.ChargeEnd.HasValue
            ? (Start: state.ChargeStart.Value, End: state.ChargeEnd.Value, Nominal: false)
            : DeviceState.NominalRange(state.BatteryMode) is { } nominal
                ? (Start: nominal.Start, End: nominal.End, Nominal: true)
                : (Start: 0, End: 100, Nominal: true);

        _rangeBar.Visible = true;
        _rangeBar.SetRange(range.Start, range.End);
        // The bar takes the colour of the selected mode, the same tint the option's
        // border has: the line is the answer to "what is the charge doing", not a caption.
        _conclusion.BarColor = AppTheme.ToneColor(TintFor(state.BatteryMode.Value));

        var text = string.Format(
            L.T("{0} · заряд до {1}%",
                "{0} · charge stops at {1}%",
                "{0} · 充至 {1}% 停止"),
            ModeName(state.BatteryMode), range.End);
        if (range.Nominal)
            text += L.T(" · номинал", " · nominal", " · 标称");
        _conclusion.SetText(text);
    }

    /// <summary>
    /// The three performance choices, the hint and the title value in one place.
    /// </summary>
    private void RefreshPerformance(DeviceState state)
    {
        _updating = true;
        var mode = state.PerformanceMode;
        foreach (var (candidate, button) in _performanceModes)
        {
            button.Enabled = !_performanceBusy;
            if (!_performanceBusy)
                button.Checked = candidate == mode;
        }
        _performanceTitleStatus.Text = PerformanceModes.ShortName(mode);
        _performanceHint.Text = L.T(
            "Высокая и HUNTER требуют питания от сети и заряда не менее 20 %.",
            "High and HUNTER need AC power and at least 20% battery charge.",
            "高能与狂战需要接通电源且电量不低于 20%。");
        _updating = false;
    }

    private async Task ApplyPerformanceAsync(PerformanceMode target)
    {
        if (_performanceBusy)
            return;

        if (target != PerformanceMode.Smart && !PerformanceModePolicy.CanEnable(out var reason))
        {
            // The tray menu shows a dialog here because a menu cannot hold a line of text;
            // the card has room, so the reason stays inline and the layout does not move.
            _updating = true;
            var current = HardwareSettings.PerformanceMode;
            foreach (var (mode, button) in _performanceModes)
                button.Checked = mode == current;
            _updating = false;
            SetStatus(_performanceStatus, reason, AppTheme.Danger);
            return;
        }

        await ApplyPerformanceBindingAsync(
            target,
            targetWindowsMode: null,
            _performanceStatus,
            _powerModeStatus,
            "panel");
    }

    private async Task ApplyWindowsPowerModeAsync(WindowsPowerMode target, string trigger, bool manual = true)
    {
        if (_performanceBusy || _powerModeStatus is null)
            return;

        if (target == WindowsPowerMode.BestPerformance)
        {
            if (HardwareSettings.PerformanceMode == PerformanceMode.Smart)
            {
                if (!PerformanceModePolicy.CanEnable(out var reason))
                {
                    // BP-02: arm the AC retry flag when auto-switch is blocked below 20% on AC.
                    if (!manual && SystemInformation.PowerStatus.PowerLineStatus == PowerLineStatus.Online)
                        Owner.MarkPendingAcPerformanceOnCharge();
                    SetStatus(_powerModeStatus, reason, AppTheme.Danger);
                    RefreshWindowsPowerMode();
                    return;
                }

                await ApplyPerformanceBindingAsync(
                    PerformanceMode.Performance,
                    targetWindowsMode: WindowsPowerMode.BestPerformance,
                    _powerModeStatus,
                    _performanceStatus,
                    trigger,
                    manual);
                return;
            }
        }
        else if (HardwareSettings.PerformanceMode != PerformanceMode.Smart)
        {
            await ApplyPerformanceBindingAsync(
                PerformanceMode.Smart,
                targetWindowsMode: target,
                _powerModeStatus,
                _performanceStatus,
                trigger,
                manual);
            return;
        }

        var applied = WindowsPowerModeService.TrySetOverlayIfBalanced(target, trigger);
        Owner.NotifyPerformanceModeChanged();
        if (applied)
        {
            SetApplied(_powerModeStatus);
            SetStatus(_performanceStatus, string.Empty);
        }
        else
        {
            SetStatus(_powerModeStatus, L.T(
                "Не удалось применить режим питания.",
                "Could not apply the power mode.",
                "无法应用电源模式。"), AppTheme.Danger);
        }
        RefreshWindowsPowerMode();
    }

    private Task ApplyAutoRuleChoiceAsync(WindowsPowerMode mode, bool isAc)
    {
        if (_performanceBusy)
        {
            RefreshWindowsPowerMode();
            return Task.CompletedTask;
        }

        if (isAc)
            HardwareSettings.WindowsPowerModeOnAc = mode;
        else
            HardwareSettings.WindowsPowerModeOnBattery = mode;

        var expectedLine = isAc ? PowerLineStatus.Online : PowerLineStatus.Offline;
        if (HardwareSettings.WindowsPowerModeAutoSwitch
            && SystemInformation.PowerStatus.PowerLineStatus == expectedLine)
        {
            return ApplyAutoSwitchFromPanelAsync("panel");
        }

        SetApplied(_powerModeStatus!);
        RefreshWindowsPowerMode();
        return Task.CompletedTask;
    }

    private async Task ApplyAutoSwitchFromPanelAsync(string trigger)
    {
        if (_performanceBusy || _powerModeStatus is null)
            return;

        if (!HardwareSettings.WindowsPowerModeAutoSwitch
            || !WindowsPowerModeController.IsBalancedSchemeActive()
            || WindowsPowerModeService.ResolveTargetForPowerLine(
                true,
                SystemInformation.PowerStatus.PowerLineStatus,
                HardwareSettings.WindowsPowerModeOnBattery,
                HardwareSettings.WindowsPowerModeOnAc) is not { } target)
        {
            SetApplied(_powerModeStatus);
            RefreshWindowsPowerMode();
            return;
        }

        // BP-01: auto-switching must never mutate the user's manual PreferredPerformanceMode.
        await ApplyWindowsPowerModeAsync(target, trigger, manual: false);
    }

    private async Task ApplyPerformanceBindingAsync(
        PerformanceMode target,
        WindowsPowerMode? targetWindowsMode,
        Label statusLabel,
        Label? secondaryStatusLabel,
        string trigger,
        bool manual = true)
    {
        if (_performanceBusy)
            return;

        _performanceBusy = true;
        RefreshPerformance(DeviceState.Read());
        RefreshWindowsPowerMode();
        SetBusy(statusLabel, L.T("Применяется…", "Applying…", "正在应用…"));
        try
        {
            var result = await PerformanceApplyService.ApplyPerformanceModeAsync(
                target, targetWindowsMode, trigger, manual, Owner.NotifyPerformanceModeChanged, Owner.RequestSensorRefresh);
            // Reset before UI refresh so switches re-enable just like the original inline apply.
            _performanceBusy = false;
            if (IsDisposed)
                return;

            ShowPerformanceResult(statusLabel, secondaryStatusLabel, result);
            RefreshState();
        }
        finally
        {
            _performanceBusy = false;
        }
    }

    private void ShowPerformanceResult(Label label, Label? secondaryLabel, PerformanceApplyResult result)
    {
        switch (result.Kind)
        {
            case PerformanceApplyKind.Applied:
                SetApplied(label);
                if (secondaryLabel is not null) SetStatus(secondaryLabel, string.Empty);
                break;
            case PerformanceApplyKind.PowerModeSyncFailed:
                SetStatus(label, L.T("Не удалось применить режим питания.", "Could not apply the power mode.", "无法应用电源模式。"), AppTheme.Danger);
                if (secondaryLabel is not null) SetStatus(secondaryLabel, string.Empty);
                break;
            case PerformanceApplyKind.ConditionsChanged:
                SetStatus(label, L.T("Условия изменились, режим не применён.", "Conditions changed; mode was not applied.", "条件已变化，未应用高性能模式。"), AppTheme.Danger);
                break;
            default: // PerformanceApplyKind.Rejected
                SetStatus(label, DescribeOutcome(result.Outcome, result.Error),
                    result.Outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
                break;
        }
    }

    /// <summary>
    /// Wear is derived from two capacity readings, so it is only meaningful when both are
    /// there. A machine that does not expose them says so in words instead of leaving a
    /// dash with no explanation.
    /// </summary>
    private async Task RefreshBatteryAndDiagnosticsAsync()
    {
        if (_probing)
            return;

        _probing = true;
        var generation = ++_probeGeneration;
        BatteryCapacity? capacity;
        bool diagnosticDisabled;
        try
        {
            (capacity, diagnosticDisabled) = await Task.Run(() =>
                (BatteryCapacityReader.Read(), BatteryReport.DiagnosticServiceDisabled));
        }
        catch (Exception exception)
        {
            AppLog.Error("Background battery capacity probe failed", exception);
            return;
        }
        finally
        {
            _probing = false;
        }

        if (IsDisposed)
            return;

        if (generation != _probeGeneration || _reportBusy)
        {
            // BP-08: remember that a probe result was superseded so report completion restarts it.
            _probePending = true;
            return;
        }

        ApplyCapacity(capacity);
        _enableDiagnosticsButton.Visible = diagnosticDisabled;
    }

    private void ApplyCapacity(BatteryCapacity? capacity)
    {
        if (capacity is { HealthPercent: { } health } data)
        {
            _healthValue.Text = $"{health}%";
            var summary = string.Format(
                L.T("Полный заряд {0} Вт·ч · проектная ёмкость {1} Вт·ч",
                    "Full charge {0} Wh · design capacity {1} Wh",
                    "满充 {0} Wh · 设计容量 {1} Wh"),
                WattHours(data.FullChargeMilliwattHours),
                WattHours(data.DesignMilliwattHours));
            if (data.CycleCount is > 0 and var cycles)
            {
                summary += string.Format(
                    L.T(" · циклов {0}",
                        " · {0} cycles",
                        " · 循环 {0} 次"),
                    cycles);
            }
            _healthNote.Text = summary;
            _batteryConditionSection?.Arrange();
            return;
        }

        _healthValue.Text = "—";
        _healthNote.Text = L.T(
            "Ёмкость батареи не прочитана, прошивка её не сообщает.",
            "The battery capacity could not be read, the firmware does not report it.",
            "未读取到电池容量，固件未提供这项数据。");
        _batteryConditionSection?.Arrange();
    }

    private static string WattHours(long milliwattHours)
        => (milliwattHours / 1000d).ToString("0.0", CultureInfo.CurrentCulture);

    /// <summary>
    /// Runs powercfg through the privileged task and reveals the file it wrote. The
    /// pre-check runs here, before anything is elevated: a disabled Diagnostic Policy
    /// Service is the usual reason the export fails, and powercfg's 0x422 does not say so.
    /// </summary>
    private async Task ExportReportAsync()
    {
        if (_reportBusy)
            return;

        if (BatteryReport.UnavailableReason() is { } reason)
        {
            UpdateDiagnosticsButton();
            SetStatus(_reportStatus, reason, AppTheme.Danger);
            return;
        }

        await RunReportAsync();
    }

    /// <summary>
    /// The repair the card offers when the Diagnostic Policy Service is disabled: the
    /// person asked for a report, and the service is the only thing between them and the
    /// file. The confirmation says exactly what will change - the application does not
    /// modify system services on its own - and the export continues in the same click.
    /// </summary>
    private async Task EnableDiagnosticsAndRetryAsync()
    {
        if (_reportBusy)
            return;

        if (!BatteryReport.DiagnosticServiceDisabled)
        {
            // Fixed by hand while the card was open: there is nothing to repair.
            await ExportReportAsync();
            return;
        }

        var confirmed = MessageBox.Show(
            Owner,
            L.T(
                "Для отчёта о батарее нужна служба диагностической политики, сейчас она отключена.\n\nВключить её? Вернуть настройку можно в службах Windows.",
                "The battery report needs the Diagnostic Policy Service, which is disabled.\n\nTurn it on? You can change it back in Windows Services.",
                "生成电池报告需要「诊断策略服务」，它目前已被禁用。\n\n要启用它吗？之后可在 Windows 服务中改回。"),
            "Honor MagicBook Helper",
            MessageBoxButtons.YesNo,
            MessageBoxIcon.Warning);
        if (confirmed != DialogResult.Yes)
            return;

        _reportBusy = true;
        _probeGeneration++;
        _reportButton.Enabled = false;
        _enableDiagnosticsButton.Enabled = false;
        try
        {
            SetBusy(_reportStatus, L.T("Включаю…", "Enabling…", "正在启用诊断策略服务…"));
            var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
                () => PrivilegedHardware.TryRunEnableDiagnosticsTaskAsync(),
                BatteryReport.EnableDiagnosticServiceArgument,
                "1");

            if (IsDisposed)
                return;

            if (outcome != HardwareApplyOutcome.Applied)
            {
                var text = outcome == HardwareApplyOutcome.Failed
                    ? L.T("Не удалось включить службу: ", "Could not enable the service: ",
                        "无法启用诊断策略服务：")
                        + (error ?? L.T("см. журнал", "see the log", "详见日志"))
                    : DescribeOutcome(outcome, error);
                SetStatus(_reportStatus, text,
                    outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
                return;
            }

            if (BatteryReport.UnavailableReason() is { } reason)
            {
                SetStatus(_reportStatus, reason, AppTheme.Danger);
                return;
            }
        }
        finally
        {
            _reportBusy = false;
            if (!IsDisposed)
            {
                _reportButton.Enabled = true;
                _enableDiagnosticsButton.Enabled = true;
                UpdateDiagnosticsButton();
                if (_probePending)
                {
                    _probePending = false;
                    _ = RefreshBatteryAndDiagnosticsAsync();
                }
            }
        }

        if (IsDisposed)
            return;

        await RunReportAsync();
    }

    /// <summary>Writes the report; the pre-checks have already passed.</summary>
    private async Task RunReportAsync()
    {
        _reportBusy = true;
        _probeGeneration++;
        _reportButton.Enabled = false;
        _enableDiagnosticsButton.Enabled = false;
        SetBusy(_reportStatus, L.T("Формируется…", "Generating…", "正在生成…"));
        try
        {
            var path = BatteryReport.OutputPath;
            var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
                () => PrivilegedHardware.TryRunBatteryReportTaskAsync(path),
                BatteryReport.Argument,
                path);

            if (IsDisposed)
                return;

            if (outcome == HardwareApplyOutcome.Applied)
            {
                RevealInExplorer(path);
                SetStatus(
                    _reportStatus,
                    L.T("Отчёт сохранён: ", "Report saved: ", "报告已保存：") + path,
                    AppTheme.Accent);
                return;
            }

            var text = outcome == HardwareApplyOutcome.Failed
                ? L.T("Отчёт не создан: ", "The report was not created: ", "报告未生成：")
                    + (error ?? L.T("см. журнал", "see the log", "详见日志"))
                : DescribeOutcome(outcome, error);
            SetStatus(_reportStatus, text, outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
        }
        finally
        {
            _reportBusy = false;
            if (!IsDisposed)
            {
                _reportButton.Enabled = true;
                _enableDiagnosticsButton.Enabled = true;
                UpdateDiagnosticsButton();
                if (_probePending)
                {
                    _probePending = false;
                    _ = RefreshBatteryAndDiagnosticsAsync();
                }
            }
        }
    }

    /// <summary>
    /// The repair button exists only while there is something to repair: a stopped but
    /// enabled service starts on demand, so only the disabled state needs an action.
    /// </summary>
    private void UpdateDiagnosticsButton()
    {
        if (!IsDisposed)
            _enableDiagnosticsButton.Visible = BatteryReport.DiagnosticServiceDisabled;
    }

    /// <summary>
    /// The file is selected rather than its folder opened: the folder also holds the log,
    /// and the export is what the click was about.
    /// </summary>
    private static void RevealInExplorer(string path)
    {
        try
        {
            using var _ = Process.Start(new ProcessStartInfo("explorer.exe")
            {
                Arguments = $"/select,\"{path}\"",
                UseShellExecute = true
            });
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not open the battery report in Explorer", exception);
        }
    }

    private async Task ApplyAsync(BatteryProtectionMode mode)
    {
        if (_busy)
            return;

        var previous = DeviceState.Read().BatteryMode;
        _busy = true;
        SetBusy(_status, L.T("Применяется…", "Applying…", "正在应用…"));
        SetButtonsEnabled(false);
        _oneTimeButton.Enabled = false;
        var (outcome, error) = await BatteryApplyService.ApplyBatteryModeAsync(mode);
        _busy = false;

        if (IsDisposed)
            return;

        SetButtonsEnabled(true);
        _oneTimeButton.Enabled = true;

        if (outcome == HardwareApplyOutcome.Applied)
        {
            SetApplied(_status);
            Owner.RefreshOverview();
            RefreshState();
            return;
        }

        SetStatus(_status, DescribeOutcome(outcome, error), outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
        RestoreSelection(previous);
    }

    private async Task ToggleOneTimeFullChargeAsync()
    {
        if (_busy)
            return;

        if (HardwareSettings.OneTimeFullChargeRestoreMode is { } restore)
        {
            await ApplyAsync(restore);
            return;
        }

        var current = DeviceState.Read().BatteryMode;
        if (current is not { } restoreMode || restoreMode == BatteryProtectionMode.Disabled)
            return;

        _busy = true;
        SetBusy(_status, L.T("Применяется…", "Applying…", "正在应用…"));
        SetButtonsEnabled(false);
        _oneTimeButton.Enabled = false;
        var (outcome, error) = await BatteryApplyService.ApplyOneTimeFullChargeAsync(restoreMode);
        _busy = false;

        if (IsDisposed)
            return;

        SetButtonsEnabled(true);
        _oneTimeButton.Enabled = true;

        if (outcome == HardwareApplyOutcome.Applied)
        {
            SetApplied(_status);
            Owner.RefreshOverview();
            RefreshState();
            return;
        }

        SetStatus(_status, DescribeOutcome(outcome, error), outcome == HardwareApplyOutcome.Declined ? null : AppTheme.Danger);
        RefreshState();
    }

    private void RestoreSelection(BatteryProtectionMode? previous)
    {
        _updating = true;
        foreach (var (mode, button) in _buttons)
            button.Checked = previous == mode;
        _updating = false;
    }

    private void SetButtonsEnabled(bool enabled)
    {
        foreach (var (_, button) in _buttons)
            button.Enabled = enabled;
    }
}

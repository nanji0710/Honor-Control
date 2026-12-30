namespace HonorMagicBookHelper;

internal static class PowerUnlockMenu
{
    internal static void Build(NativePopupMenu menu, Action modeChanged, Action requestReadback)
    {
        var submenu = menu.AddSubMenu(
            L.T("Режим производительности", "Performance mode", "性能模式"),
            L.T("Умный, высокопроизводительный или HUNTER (狂战).",
                "Smart, high performance or HUNTER.",
                "智能、高能或狂战模式。"));

        var current = HardwareSettings.PerformanceMode;
        foreach (var mode in new[] { PerformanceMode.Smart, PerformanceMode.Performance, PerformanceMode.Hunter })
        {
            var target = mode;
            submenu.AddItem(
                PerformanceModes.FullName(target),
                () => _ = SwitchToAsync(target, modeChanged, requestReadback),
                @checked: current == target,
                tooltip: target switch
                {
                    PerformanceMode.Performance => L.T(
                        "Также переключается клавишами Fn+P.",
                        "Also toggled with Fn+P.",
                        "也可按 Fn+P 切换。"),
                    PerformanceMode.Hunter => L.T(
                        "Максимальная производительность, только от сети.",
                        "Maximum performance, AC power only.",
                        "最高性能释放，仅接通电源时可用。"),
                    _ => L.T(
                        "Обычный сбалансированный режим.",
                        "Default balanced mode.",
                        "默认均衡模式。")
                });
        }
    }

    /// <summary>The tray item and the function-key action share one switch.</summary>
    internal static async Task ApplyModeAsync(Action modeChanged, Action requestReadback)
    {
        // The shortcut keeps the original two-state toggle; HUNTER is chosen explicitly in
        // the performance menu or the panel so a game key never lands in the extreme mode.
        if (HardwareSettings.HunterModeActive)
            return;

        var target = HardwareSettings.PerformanceModeActive
            ? PerformanceMode.Smart
            : PerformanceMode.Performance;
        await SwitchToAsync(target, modeChanged, requestReadback);
    }

    internal static async Task SwitchToAsync(PerformanceMode target, Action modeChanged, Action requestReadback)
    {
        if (HardwareSettings.PerformanceMode == target)
            return;

        var enable = target != PerformanceMode.Smart;
        if (enable && !PerformanceModePolicy.CanEnable(out var reason))
        {
            MessageBox.Show(reason, "Honor MagicBook Helper", MessageBoxButtons.OK, MessageBoxIcon.Information);
            return;
        }

        var performanceGen = HardwareSettings.PerformancePreferenceGeneration;
        if (enable)
            WindowsPowerModeService.RememberCurrentBeforePerformance();

        var applied = false;
        await HardwareCommand.ApplyAsync(
            () => PrivilegedHardware.TryRunPowerUnlockTaskAsync(target),
            PrivilegedHardware.PowerUnlockElevationArgument,
            target.ToString(),
            L.T("Не удалось изменить режим производительности.",
                "Could not change performance mode.",
                "无法切换性能模式。"),
            () => applied = true);

        if (!applied)
        {
            // PA-02: never leave a stale pre-performance snapshot behind after a failed or cancelled enable.
            if (enable && HardwareSettings.PerformanceMode == PerformanceMode.Smart)
                HardwareSettings.WindowsPowerModeBeforePerformance = null;
            return;
        }

        // PA-01: re-verify power, battery threshold and preference generation after awaiting elevation.
        if (enable && (SystemInformation.PowerStatus.PowerLineStatus != PowerLineStatus.Online
                || !PerformanceModePolicy.CanEnable(out _)
                || HardwareSettings.PerformancePreferenceGeneration != performanceGen))
        {
            var rollback = await PerformanceApplyService.RollbackInvalidEnableAsync("menu", requestReadback, target);
            HardwareCommand.RunAppliedCallbackSafely(modeChanged);
            if (rollback.Error is { } error)
                MessageBox.Show(error, "Honor MagicBook Helper", MessageBoxButtons.OK, MessageBoxIcon.Information);
            return;
        }

        HardwareSettings.PerformanceMode = target;
        HardwareSettings.PreferredPerformanceMode = target == PerformanceMode.Performance;
        _ = WindowsPowerModeService.SyncForPerformanceMode(enable, "menu");
        modeChanged();
    }
}

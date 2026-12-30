using System.Windows.Forms;

namespace HonorMagicBookHelper;

internal enum PerformanceApplyKind { Applied, PowerModeSyncFailed, ConditionsChanged, Rejected }

internal readonly record struct PerformanceApplyResult(
    PerformanceApplyKind Kind,
    HardwareApplyOutcome Outcome,
    string? Error);

/// <summary>
/// Shared EC performance unlock and Windows power-mode binding core. Keeps the post-elevation
/// condition checks and rollback intact for both the battery page and overview tiles.
/// </summary>
internal static class PerformanceApplyService
{
    private static readonly SemaphoreSlim _performanceGate = new(1, 1);

    public static Task<PerformanceApplyResult> ApplyPerformanceAsync(
        bool enablePerformance,
        WindowsPowerMode? targetWindowsMode,
        string trigger,
        bool manual,
        Action notifyPerformanceModeChanged,
        Action requestReadback)
        => ApplyPerformanceModeAsync(
            enablePerformance ? PerformanceMode.Performance : PerformanceMode.Smart,
            targetWindowsMode, trigger, manual, notifyPerformanceModeChanged, requestReadback);

    public static async Task<PerformanceApplyResult> ApplyPerformanceModeAsync(
        PerformanceMode mode,
        WindowsPowerMode? targetWindowsMode,
        string trigger,
        bool manual,
        Action notifyPerformanceModeChanged,
        Action requestReadback)
    {
        if (!await _performanceGate.WaitAsync(0))
            return new PerformanceApplyResult(PerformanceApplyKind.Rejected, HardwareApplyOutcome.Busy, null);

        var enable = mode != PerformanceMode.Smart;
        try
        {
            var startPerformanceGen = HardwareSettings.PerformancePreferenceGeneration;
            var startAutoGen = HardwareSettings.AutoPowerModeGeneration;
            var startMode = HardwareSettings.PerformanceMode;
            if (enable)
                WindowsPowerModeService.RememberCurrentBeforePerformance();

            var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
                () => PrivilegedHardware.TryRunPowerUnlockTaskAsync(mode),
                PrivilegedHardware.PowerUnlockElevationArgument,
                mode.ToString());

            if (outcome == HardwareApplyOutcome.Applied)
            {
                // BP-03 / BP-04: re-check power policy, HUNTER, and preference/auto-switch
                // generation after awaiting elevation; roll back EC if the conditions changed.
                var currentTarget = !manual
                    ? WindowsPowerModeService.ResolveTargetForPowerLine(
                        HardwareSettings.WindowsPowerModeAutoSwitch,
                        SystemInformation.PowerStatus.PowerLineStatus,
                        HardwareSettings.WindowsPowerModeOnBattery,
                        HardwareSettings.WindowsPowerModeOnAc)
                    : targetWindowsMode;
                var autoStillValid = manual || WindowsPowerModeService.ShouldCommitAutoSwitch(
                    startAutoGen,
                    HardwareSettings.AutoPowerModeGeneration,
                    HardwareSettings.WindowsPowerModeAutoSwitch,
                    targetWindowsMode,
                    currentTarget);
                var manualStillValid = !manual
                    || HardwareSettings.PerformancePreferenceGeneration == startPerformanceGen;
                // Another writer (PC Manager, a firmware key, a sensor read) could have put the
                // hardware into the *other* mode while the elevated command was in flight. The
                // mode we came from is not a conflict: it is the value the EC may still report
                // until the post-write readback arrives.
                var conflictingMode = (mode == PerformanceMode.Performance
                        && startMode != PerformanceMode.Hunter
                        && HardwareSettings.PerformanceMode == PerformanceMode.Hunter)
                    || (mode == PerformanceMode.Hunter
                        && startMode != PerformanceMode.Performance
                        && HardwareSettings.PerformanceMode == PerformanceMode.Performance);
                var powerStillValid = !enable
                    || (SystemInformation.PowerStatus.PowerLineStatus == PowerLineStatus.Online
                        && PerformanceModePolicy.CanEnable(out _)
                        && !conflictingMode);

                if (enable && (!powerStillValid || !autoStillValid || !manualStillValid))
                {
                    var rollback = await RollbackInvalidEnableAsync(trigger, requestReadback, mode);
                    HardwareCommand.RunAppliedCallbackSafely(notifyPerformanceModeChanged);
                    return rollback;
                }

                HardwareSettings.PerformanceMode = mode;
                if (manual)
                    HardwareSettings.PreferredPerformanceMode = mode == PerformanceMode.Performance;

                var winApplied = true;
                if (targetWindowsMode is { } explicitMode)
                {
                    if (!manual && !autoStillValid)
                    {
                        winApplied = false;
                    }
                    else
                    {
                        // BP-06: write the target overlay before clearing the restore snapshot so a
                        // failed write leaves recovery metadata intact.
                        winApplied = !WindowsPowerModeController.IsBalancedSchemeActive()
                            || WindowsPowerModeService.TrySetOverlayIfBalanced(explicitMode, trigger);
                        if (!enable && winApplied)
                            HardwareSettings.WindowsPowerModeBeforePerformance = null;
                    }
                }
                else
                {
                    winApplied = WindowsPowerModeService.SyncForPerformanceMode(enable, trigger);
                }

                notifyPerformanceModeChanged();

                return winApplied
                    ? new PerformanceApplyResult(PerformanceApplyKind.Applied, HardwareApplyOutcome.Applied, null)
                    : new PerformanceApplyResult(
                        PerformanceApplyKind.PowerModeSyncFailed,
                        HardwareApplyOutcome.Applied,
                        PowerModeSyncError());
            }

            if (enable && outcome != HardwareApplyOutcome.Busy && HardwareSettings.PerformanceMode == startMode)
                HardwareSettings.WindowsPowerModeBeforePerformance = null;

            return new PerformanceApplyResult(PerformanceApplyKind.Rejected, outcome, error);
        }
        finally
        {
            _performanceGate.Release();
        }
    }

    internal static Task<PerformanceApplyResult> RollbackInvalidEnableAsync(string trigger, Action requestReadback)
        => RollbackInvalidEnableAsync(trigger, requestReadback, PerformanceMode.Performance);

    internal static Task<PerformanceApplyResult> RollbackInvalidEnableAsync(
        string trigger, Action requestReadback, PerformanceMode attemptedMode)
        => RollbackInvalidEnableAsync(
            () => PrivilegedHardware.TryRunPowerUnlockTaskAsync(PerformanceMode.Smart, Elevation.Never),
            active => HardwareSettings.PerformanceMode = active ? attemptedMode : PerformanceMode.Smart,
            () => WindowsPowerModeService.SyncForPerformanceMode(false, trigger),
            requestReadback);

    internal static async Task<PerformanceApplyResult> RollbackInvalidEnableAsync(
        Func<Task<bool>> tryDisable,
        Action<bool> publishActive,
        Func<bool> restoreWindowsMode,
        Action requestReadback)
    {
        // The enable was confirmed. Keep that state until the rollback or a readback confirms otherwise.
        HardwareCommand.RunAppliedCallbackSafely(() => publishActive(true));
        bool disabled = false;
        try
        {
            disabled = await tryDisable();
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not roll back the performance mode enable", exception);
        }

        if (!disabled)
        {
            AppLog.Info("Performance mode rollback was not confirmed; keeping the Windows power mode snapshot");
            HardwareCommand.RunAppliedCallbackSafely(requestReadback);
            return new PerformanceApplyResult(PerformanceApplyKind.Rejected, HardwareApplyOutcome.Busy, L.T(
                "Условия изменились. Не удалось подтвердить выход из производительного режима.",
                "Conditions changed. Leaving high performance mode could not be confirmed.",
                "条件已变化，无法确认已退出高性能模式。"));
        }

        HardwareCommand.RunAppliedCallbackSafely(() => publishActive(false));
        try
        {
            if (restoreWindowsMode())
                return new PerformanceApplyResult(PerformanceApplyKind.ConditionsChanged, HardwareApplyOutcome.Failed, null);
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not restore the Windows power mode after rolling back high performance", exception);
        }

        return new PerformanceApplyResult(PerformanceApplyKind.PowerModeSyncFailed, HardwareApplyOutcome.Failed, PowerModeSyncError());
    }

    private static string PowerModeSyncError()
        => L.T("Не удалось применить режим питания.", "Could not apply the power mode.", "无法应用电源模式。");
}

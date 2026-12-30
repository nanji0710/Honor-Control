namespace HonorMagicBookHelper;

/// <summary>
/// Applies the CPU/GPU power-limit profile through HNSDK_SetBasicOptimizeItems. The
/// supported flag and parameter ranges come from HNSDK and the installed HunterCamp XML;
/// the elevated command re-reads the XML so it applies the same validated profile.
/// </summary>
internal static class PerformanceTuningController
{
    internal static bool IsSupported()
        => HonorHnsdk.IsBasicTuningSupported
            && PerformanceTuningProfile.TryLoad(out _);

    internal static (bool Ok, int Status) Apply(IReadOnlyList<int> values)
        => HonorHnsdk.SetBasicOptimizeItems(values);

    internal static async Task<(HardwareApplyOutcome Outcome, string? Error)> ApplyAsync(
        PerformanceTuningProfile profile, IReadOnlyList<int> values)
    {
        var normalized = profile.NormalizeAll(values);
        var serialized = PerformanceTuningProfile.Serialize(normalized);
        var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
            () => PrivilegedHardware.TryRunPerformanceTuningTaskAsync(serialized),
            "--set-performance-tuning",
            serialized);
        if (outcome == HardwareApplyOutcome.Applied)
            HardwareSettings.PerformanceTuningValues = serialized;
        return (outcome, error);
    }

    internal static string FailureMessage => L.T(
        "Устройство не приняло пределы мощности.",
        "The device did not accept the power limits.",
        "设备没有接受功耗限制设置。");
}

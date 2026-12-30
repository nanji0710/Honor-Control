namespace HonorMagicBookHelper;

/// <summary>
/// GPU overclock offsets through HONOR's own HNSDK (HNSDK.dll, installed with HONOR
/// HunterCamp / 电脑管家). HNSDK_SetGpuOverClockG / HNSDK_SetGpuOverClockM take kHz, so
/// the UI/XML values in MHz are multiplied by 1000. The call needs an elevated process
/// (a standard user gets the SDK FAILURE status), therefore writes go through the
/// privileged task like the other hardware settings.
///
/// Defaults come from the installed HunterCampCustomMode.xml (EVGAPrecision /
/// VideoMemoryOverclocking); when that file is unavailable the vendor frontend defaults
/// are used. The offsets are volatile (a reboot or driver reset clears them), so the
/// saved state is re-applied at startup.
/// </summary>
internal static class GpuOverclockController
{
    internal const int DefaultCoreOffsetMhz = 150;
    internal const int DefaultMemoryOffsetMhz = 300;
    internal const int MaxCoreOffsetMhz = 200;
    internal const int MaxMemoryOffsetMhz = 400;

    internal static bool IsSupported() => HonorHnsdk.IsGpuOverclockSupported;

    internal static int NormalizeCore(int value) => Math.Clamp(value, 0, MaxCoreOffsetMhz);

    internal static int NormalizeMemory(int value) => Math.Clamp(value, 0, MaxMemoryOffsetMhz);

    internal static (int Core, int Memory) DefaultOffsets()
    {
        foreach (var path in PerformanceTuningProfile.CandidatePaths())
        {
            try
            {
                if (!File.Exists(path))
                    continue;
                if (PerformanceTuningProfile.TryReadGpuOverclockDefaults(File.ReadAllText(path), out var core, out var memory))
                {
                    return (
                        NormalizeCore(core > 0 ? core : DefaultCoreOffsetMhz),
                        NormalizeMemory(memory > 0 ? memory : DefaultMemoryOffsetMhz));
                }
            }
            catch (Exception exception)
            {
                AppLog.Error($"Could not read GPU overclock defaults from {path}", exception);
            }
        }

        return (DefaultCoreOffsetMhz, DefaultMemoryOffsetMhz);
    }

    internal static bool TryParseOffsets(string? value, out int coreMhz, out int memoryMhz)
    {
        coreMhz = memoryMhz = 0;
        var parts = value?.Split(',', StringSplitOptions.TrimEntries);
        if (parts is not { Length: 2 }
            || !int.TryParse(parts[0], out coreMhz)
            || !int.TryParse(parts[1], out memoryMhz))
            return false;

        return coreMhz == NormalizeCore(coreMhz) && memoryMhz == NormalizeMemory(memoryMhz);
    }

    /// <summary>
    /// Applies the offsets in the current (already elevated) process. Returns the SDK
    /// status; the caller reports failure with <see cref="FailureMessage"/>.
    /// </summary>
    internal static (bool Ok, int Status) ApplyOffsets(int coreMhz, int memoryMhz)
    {
        var core = NormalizeCore(coreMhz);
        var memory = NormalizeMemory(memoryMhz);
        return HonorHnsdk.SetGpuOverclock(core, memory);
    }

    internal static async Task<(HardwareApplyOutcome Outcome, string? Error)> ApplyAsync(
        bool enabled, int coreMhz, int memoryMhz)
    {
        var core = NormalizeCore(coreMhz);
        var memory = NormalizeMemory(memoryMhz);
        var targetCore = enabled ? core : 0;
        var targetMemory = enabled ? memory : 0;
        var value = $"{targetCore},{targetMemory}";
        var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
            () => PrivilegedHardware.TryRunGpuOverclockTaskAsync(targetCore, targetMemory),
            "--set-gpu-overclock",
            value);
        if (outcome == HardwareApplyOutcome.Applied)
        {
            HardwareSettings.GpuOverclockEnabled = enabled;
            if (core > 0 || memory > 0)
            {
                HardwareSettings.GpuOverclockCoreOffset = core;
                HardwareSettings.GpuOverclockMemoryOffset = memory;
            }
        }
        return (outcome, error);
    }

    /// <summary>Quietly re-applies the saved offsets after login; never shows UAC.</summary>
    internal static async Task ReapplyOnStartupAsync()
    {
        if (!HardwareSettings.GpuOverclockEnabled || !IsSupported())
            return;
        if (!PrivilegedHardware.AreTasksAvailable())
            return;

        var core = NormalizeCore(HardwareSettings.GpuOverclockCoreOffset);
        var memory = NormalizeMemory(HardwareSettings.GpuOverclockMemoryOffset);
        if (core == 0 && memory == 0)
        {
            var defaults = DefaultOffsets();
            core = defaults.Core;
            memory = defaults.Memory;
        }

        try
        {
            var ok = await PrivilegedHardware.TryRunGpuOverclockTaskAsync(core, memory, Elevation.Never);
            if (!ok)
                AppLog.Info("Saved GPU overclock could not be re-applied at startup");
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not re-apply the saved GPU overclock", exception);
        }
    }

    internal static string FailureMessage => L.T(
        "Видеокарта не приняла настройку разгона.",
        "The graphics driver did not accept the overclock.",
        "显卡驱动没有接受超频设置。");
}

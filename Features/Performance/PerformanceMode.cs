namespace HonorMagicBookHelper;

/// <summary>
/// The three performance modes of the HONOR firmware. The raw values are what the EC
/// reports from 0x0E04 (byte 1) and accepts in byte 2 of the 0x0F04 write payload:
/// 0 - smart, 1 - high performance, 3 - HUNTER (狂战 on the WIN gaming laptops).
/// </summary>
internal enum PerformanceMode : byte
{
    Smart = 0,
    Performance = 1,
    Hunter = 3
}

/// <summary>
/// Parsing and cycling rules for <see cref="PerformanceMode"/>. Kept as pure functions so
/// the CLI parser and verify.ps1 can test them without touching the firmware.
/// </summary>
internal static class PerformanceModes
{
    /// <summary>
    /// Accepts the enum names (case-insensitive), the Chinese UI names, the legacy
    /// bool values used by the CLI ("true" - high performance, "false" - smart) and
    /// the raw integers the firmware uses. Unknown values, including the retired raw
    /// value 2, are rejected.
    /// </summary>
    internal static bool TryParse(string? value, out PerformanceMode mode)
    {
        mode = PerformanceMode.Smart;
        if (string.IsNullOrWhiteSpace(value))
            return false;

        var text = value.Trim();
        if (bool.TryParse(text, out var enabled))
        {
            mode = enabled ? PerformanceMode.Performance : PerformanceMode.Smart;
            return true;
        }

        if (text == "狂战")
        {
            mode = PerformanceMode.Hunter;
            return true;
        }

        if (text == "高能")
        {
            mode = PerformanceMode.Performance;
            return true;
        }

        if (text == "智能")
        {
            mode = PerformanceMode.Smart;
            return true;
        }

        if (int.TryParse(text, out var raw) && raw is 0 or 1 or 3)
        {
            mode = (PerformanceMode)raw;
            return true;
        }

        return Enum.TryParse(text, ignoreCase: true, out mode) && Enum.IsDefined(mode);
    }

    /// <summary>Queue order used by the overview tile: smart -> high -> hunter -> smart.</summary>
    internal static PerformanceMode Next(PerformanceMode mode) => mode switch
    {
        PerformanceMode.Smart => PerformanceMode.Performance,
        PerformanceMode.Performance => PerformanceMode.Hunter,
        _ => PerformanceMode.Smart
    };

    internal static string ShortName(PerformanceMode mode) => mode switch
    {
        PerformanceMode.Performance => L.T("Высокая", "High", "高能"),
        PerformanceMode.Hunter => "HUNTER",
        _ => L.T("Умный", "Smart", "智能")
    };

    internal static string FullName(PerformanceMode mode) => mode switch
    {
        PerformanceMode.Performance => L.T("Высокая производительность", "High performance", "高能模式"),
        PerformanceMode.Hunter => L.T("Режим HUNTER", "HUNTER mode", "狂战模式"),
        _ => L.T("Умный режим", "Smart mode", "智能模式")
    };
}

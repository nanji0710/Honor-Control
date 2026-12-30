namespace HonorMagicBookHelper;

/// <summary>
/// Fan noise modes exposed by HONOR PC Manager's quiet fan control. The WMI write is the
/// 0x0C07 command with a zero-based level in byte 2: 1 - quiet, 2 - standard, 3 - noisy.
/// The command only sets the level; no matching read command was verified on the tested
/// models, so the chosen level is stored in the application settings.
/// </summary>
internal enum FanNoiseMode
{
    Quiet = 1,
    Standard = 2,
    Noisy = 3
}

internal static class FanNoiseController
{
    private const ulong FanNoiseSetCommand = 0x00000C07;

    internal static bool TryParse(string? value, out FanNoiseMode mode)
    {
        mode = FanNoiseMode.Standard;
        if (string.IsNullOrWhiteSpace(value))
            return false;

        var text = value.Trim();
        if (int.TryParse(text, out var raw) && raw is >= 1 and <= 3)
        {
            mode = (FanNoiseMode)raw;
            return true;
        }

        return Enum.TryParse(text, ignoreCase: true, out mode) && Enum.IsDefined(mode);
    }

    /// <summary>The 64-bit OemWMIfun input prefix for a level: 0x0C07 | ((level - 1) &lt;&lt; 16).</summary>
    internal static ulong CommandFor(FanNoiseMode mode)
    {
        if (!Enum.IsDefined(mode))
            throw new ArgumentOutOfRangeException(nameof(mode));

        return FanNoiseSetCommand | ((ulong)((int)mode - 1) << 16);
    }

    internal static void Set(FanNoiseMode mode) => HonorWmi.Call(CommandFor(mode));

    internal static string Name(FanNoiseMode mode) => mode switch
    {
        FanNoiseMode.Quiet => L.T("Тихая среда", "Quiet", "安静环境"),
        FanNoiseMode.Noisy => L.T("Шумная среда", "Noisy", "嘈杂环境"),
        _ => L.T("Обычная среда", "Standard", "常规环境")
    };
}

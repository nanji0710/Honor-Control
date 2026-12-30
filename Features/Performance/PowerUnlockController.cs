namespace HonorMagicBookHelper;

internal sealed class PowerUnlockController
{
    private const ulong PowerUnlockSetCommand = 0x00000F04;

    /// <summary>
    /// The 64-bit value sent as the first bytes of the OemWMIfun input buffer: the
    /// 0x0F04 command in the low word and the mode byte in bits 16-23. The byte layout
    /// matches HONOR's own TurboMode::SetTurboMode (group 4, command 0x0F, mode value).
    /// </summary>
    internal static ulong CommandFor(PerformanceMode mode)
    {
        if (!Enum.IsDefined(mode))
            throw new ArgumentOutOfRangeException(nameof(mode));

        return PowerUnlockSetCommand | ((ulong)(byte)mode << 16);
    }

    internal void SetMode(PerformanceMode mode) => HonorWmi.Call(CommandFor(mode));

    internal void SetEnabled(bool enabled)
        => SetMode(enabled ? PerformanceMode.Performance : PerformanceMode.Smart);
}

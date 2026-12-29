namespace HonorMagicBookHelper;

/// <summary>Keeps touchscreen readings and writes bound to the current overview tile.</summary>
internal sealed class TouchscreenShortcut(
    Func<Task<bool?>> read,
    Func<bool, Task<(HardwareApplyOutcome Outcome, string? Error)>> applyOff)
{
    private bool _present;
    private bool _writing;
    private int _generation;

    internal bool? Enabled { get; private set; }

    internal void SetPresent(bool present)
    {
        if (_present == present)
            return;

        _present = present;
        if (!present)
        {
            Enabled = null;
            ++_generation;
        }
    }

    /// <summary>Returns a result only if the write still belongs to the visible tile.</summary>
    internal async Task<(HardwareApplyOutcome Outcome, string? Error)?> ToggleAsync(Action beginWrite)
    {
        if (!_present || _writing || Enabled is not { } on)
            return null;

        var generation = ++_generation;
        _writing = true;
        try
        {
            beginWrite();
            var result = await applyOff(on);
            if (!CanCommit(generation))
                return null;

            if (result.Outcome == HardwareApplyOutcome.Applied)
                Enabled = !on;

            return result;
        }
        finally
        {
            _writing = false;
        }
    }

    internal async Task<bool> RefreshAsync()
    {
        if (!_present || _writing)
            return false;

        var generation = ++_generation;
        bool? enabled;
        try
        {
            enabled = await read();
        }
        catch (Exception exception)
        {
            AppLog.Error("Overview touchscreen state query failed", exception);
            enabled = null;
        }

        if (_writing || !CanCommit(generation))
            return false;

        Enabled = enabled;
        return true;
    }

    private bool CanCommit(int generation)
        => OverviewTileLayout.CanCommitTileResult(generation, _generation, _present);
}

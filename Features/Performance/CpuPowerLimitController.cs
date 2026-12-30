using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;

namespace HonorMagicBookHelper;

/// <summary>
/// CPU package power limits (PL1/PL2, Tau, TCC) through HNSDK's granular MMIO/MSR setters.
/// Unlike the custom-mode WMI packet (which this BIOS rejects with 0xEE), these setters
/// load OS2SOCService.dll from the calling executable's directory. The app therefore
/// stages a copy/link of itself with the installed OS2SOCService.dll beside it under
/// LocalAppData and runs the actual HNSDK calls in that helper process.
/// </summary>
internal static class CpuPowerLimitController
{
    private const string HelperArgument = "--cpu-power-limits-helper";
    private const string HelperDirectory = "CpuPowerHelper";
    private const string HelperName = "HonorMagicBookHelper.exe";
    private const string Os2SocName = "OS2SOCService.dll";
    private const int HelperTimeoutMilliseconds = 15_000;

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CreateHardLinkW(string link, string existing, IntPtr security);

    internal static bool IsSupported()
        => HonorHnsdk.IsCpuPowerLimitSupported && ResolveOs2SocPath() is not null;

    internal static string? ResolveOs2SocPath()
    {
        foreach (var path in Os2SocCandidates())
        {
            if (File.Exists(path))
                return path;
        }
        return null;
    }

    private static IEnumerable<string> Os2SocCandidates()
    {
        if (HonorHnsdk.ResolvedPath is { } hnsdk)
        {
            var directory = Path.GetDirectoryName(hnsdk);
            if (!string.IsNullOrEmpty(directory))
                yield return Path.Combine(directory, Os2SocName);
        }

        var programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        yield return Path.Combine(programFiles, "Honor", "HunterCamp", Os2SocName);
        yield return Path.Combine(programFiles, "HONOR", "HunterCamp", Os2SocName);
        yield return Path.Combine(programFiles, "Honor", "PCManager", "plugins", Os2SocName);
        yield return Path.Combine(programFiles, "HONOR", "PCManager", "plugins", Os2SocName);
        yield return Path.Combine(programFiles, "Honor", "BasicService", "plugins", Os2SocName);
    }

    /// <summary>Parses the comma-separated PL1,PL2,Tau,TCC helper/task value.</summary>
    internal static bool TryParseValues(string? text, out int pl1, out int pl2, out int tau, out int tcc)
    {
        pl1 = pl2 = tau = tcc = 0;
        var parts = text?.Split(',', StringSplitOptions.TrimEntries);
        return parts is { Length: 4 }
            && int.TryParse(parts[0], NumberStyles.Integer, CultureInfo.InvariantCulture, out pl1)
            && int.TryParse(parts[1], NumberStyles.Integer, CultureInfo.InvariantCulture, out pl2)
            && int.TryParse(parts[2], NumberStyles.Integer, CultureInfo.InvariantCulture, out tau)
            && int.TryParse(parts[3], NumberStyles.Integer, CultureInfo.InvariantCulture, out tcc);
    }

    /// <summary>Entry point of the staged helper: args[1] is PL1,PL2,Tau,TCC and args[2] the result file.</summary>
    internal static int RunHelperFromArguments(string[] args)
    {
        if (args.Length < 3 || !TryParseValues(args[1], out var pl1, out var pl2, out var tau, out var tcc))
            return 2;

        var (ok, error) = HonorHnsdk.ApplyCpuPowerLimits(pl1, pl2, tau, tcc);
        WriteHelperResult(args[2], ok, error);
        return 0;
    }

    private static void WriteHelperResult(string resultFile, bool ok, string? error)
    {
        try
        {
            var lines = ok
                ? new[] { "ok" }
                : new[] { "err", (error ?? string.Empty).Replace('\r', ' ').Replace('\n', ' ') };
            File.WriteAllLines(resultFile, lines);
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not write the CPU power limit helper result", exception);
        }
    }

    /// <summary>
    /// Runs the staged helper in the current (already elevated) process token. Used from
    /// the privileged task handler and from the UAC fallback.
    /// </summary>
    internal static (bool Ok, string? Error) ApplyViaHelper(int pl1, int pl2, int tau, int tcc)
    {
        var helper = EnsureHelper(out var stagingError);
        if (helper is null)
            return (false, stagingError);

        var resultFile = Path.Combine(Path.GetTempPath(),
            "HonorMagicBookHelper.cpulimit." + Guid.NewGuid().ToString("N") + ".txt");
        try
        {
            var startInfo = new ProcessStartInfo(helper)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true
            };
            startInfo.ArgumentList.Add(HelperArgument);
            startInfo.ArgumentList.Add(string.Join(',', pl1, pl2, tau, tcc));
            startInfo.ArgumentList.Add(resultFile);

            using var process = Process.Start(startInfo);
            if (process is null)
                return (false, "Could not start the CPU power limit helper.");

            if (!process.WaitForExit(HelperTimeoutMilliseconds))
            {
                try { process.Kill(entireProcessTree: true); }
                catch (Exception exception) { AppLog.Error("Could not stop the stalled CPU power limit helper", exception); }
                return (false, "The CPU power limit helper did not respond.");
            }

            if (!File.Exists(resultFile))
                return (false, "The CPU power limit helper returned no result.");

            var lines = File.ReadAllLines(resultFile);
            if (lines.Length >= 1 && lines[0] == "ok")
                return (true, null);

            var detail = lines.Length >= 2 && !string.IsNullOrWhiteSpace(lines[1])
                ? lines[1]
                : "The CPU power limit helper failed.";
            AppLog.Error($"CPU power limit helper failed: {detail}");
            return (false, detail);
        }
        catch (Exception exception)
        {
            AppLog.Error("CPU power limit helper failed", exception);
            return (false, exception.Message);
        }
        finally
        {
            try { File.Delete(resultFile); } catch (IOException) { } catch (UnauthorizedAccessException) { }
        }
    }

    private static string? EnsureHelper(out string? error)
    {
        error = null;
        var source = Environment.ProcessPath;
        if (string.IsNullOrEmpty(source))
        {
            error = "Could not determine the application path.";
            return null;
        }

        var os2soc = ResolveOs2SocPath();
        if (os2soc is null)
        {
            error = "OS2SOCService.dll was not found.";
            return null;
        }

        var dataDir = Path.GetDirectoryName(AppLog.FilePath) ?? Path.GetTempPath();
        var helperDir = Path.Combine(dataDir, HelperDirectory);
        var helper = Path.Combine(helperDir, HelperName);
        var helperDll = Path.Combine(helperDir, Os2SocName);
        try
        {
            Directory.CreateDirectory(helperDir);
            if (!SyncFile(source, helper))
            {
                error = "Could not update the CPU power limit helper.";
                return null;
            }
            if (!SyncFile(os2soc, helperDll))
            {
                error = "Could not copy OS2SOCService.dll next to the CPU power limit helper.";
                return null;
            }
            return helper;
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not stage the CPU power limit helper", exception);
            error = exception.Message;
            return null;
        }
    }

    private static bool SyncFile(string source, string destination)
    {
        try
        {
            var sourceInfo = new FileInfo(source);
            if (File.Exists(destination))
            {
                var destinationInfo = new FileInfo(destination);
                if (destinationInfo.Length == sourceInfo.Length
                    && destinationInfo.LastWriteTimeUtc == sourceInfo.LastWriteTimeUtc)
                    return true;
                File.Delete(destination);
            }

            if (!CreateHardLinkW(destination, source, IntPtr.Zero))
                File.Copy(source, destination, overwrite: true);
            return true;
        }
        catch (Exception exception)
        {
            AppLog.Error($"Could not stage {source} -> {destination}", exception);
            return false;
        }
    }

    internal static async Task<(HardwareApplyOutcome Outcome, string? Error)> ApplyAsync(
        PerformanceTuningProfile profile, IReadOnlyList<int> values)
    {
        var limits = profile.NormalizeCpuLimits(profile.ExtractCpuLimits(values));
        var serialized = PerformanceTuningProfile.SerializeCpuLimits(limits);
        var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
            () => PrivilegedHardware.TryRunCpuPowerLimitTaskAsync(serialized),
            "--set-cpu-power-limits",
            serialized);
        if (outcome == HardwareApplyOutcome.Applied)
            HardwareSettings.CpuPowerTuningValues = serialized;
        return (outcome, error);
    }

    internal static string FailureMessage => L.T(
        "Устройство не приняло лимиты мощности ЦП.",
        "The device did not accept the CPU power limits.",
        "设备没有接受 CPU 功耗限制设置。");
}

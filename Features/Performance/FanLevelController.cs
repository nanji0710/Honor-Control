using System.Globalization;
using System.Xml.Linq;

namespace HonorMagicBookHelper;

/// <summary>
/// Smart fan level exposed by HNSDK_AdjustSmartFan. Level 0 is the vendor's
/// silent/high-performance preset and the highest level is the full-speed curve; the
/// number of levels comes from HNSDK_GetHunterSurpportFanLevel. The default level is
/// read from the installed HunterCampSmartFan.xml (FanLevelLast), not assumed.
/// </summary>
internal static class FanLevelController
{
    internal static bool IsSupported() => HonorHnsdk.IsFanLevelSupported;

    internal static int MaxLevel => HonorHnsdk.FanLevelMax;

    internal static int Normalize(int level, int maxLevel)
        => Math.Clamp(level, 0, Math.Max(0, maxLevel));

    internal static bool TryParse(string? value, out int level, out int maxLevel)
    {
        maxLevel = HonorHnsdk.FanLevelMax;
        level = 0;
        return int.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out level)
            && level == Normalize(level, maxLevel);
    }

    internal static int? LoadDefaultLevel()
    {
        var maxLevel = MaxLevel;
        foreach (var path in CandidatePaths())
        {
            try
            {
                if (!File.Exists(path))
                    continue;
                if (TryReadFanLevel(File.ReadAllText(path), out var parsed))
                    return Normalize(parsed, maxLevel);
            }
            catch (Exception exception)
            {
                AppLog.Error($"Could not read fan level from {path}", exception);
            }
        }

        return null;
    }

    internal static bool TryReadFanLevel(string xml, out int level)
    {
        level = 0;
        try
        {
            var document = XDocument.Parse(xml);
            return int.TryParse(
                (string?)document.Root?.Element("SmartFan")?.Attribute("FanLevelLast"),
                NumberStyles.Integer,
                CultureInfo.InvariantCulture,
                out level);
        }
        catch (Exception)
        {
            return false;
        }
    }

    private static IEnumerable<string> CandidatePaths()
    {
        var appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
        if (!string.IsNullOrEmpty(appData))
            yield return Path.Combine(appData, "GameHelper", "HunterCampSmartFan.xml");

        if (HonorHnsdk.ResolvedPath is { } hnsdk)
        {
            var directory = Path.GetDirectoryName(hnsdk);
            if (!string.IsNullOrEmpty(directory))
                yield return Path.Combine(directory, "Xml", "HunterCampSmartFan.xml");
        }

        var programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        yield return Path.Combine(programFiles, "Honor", "HunterCamp", "Xml", "HunterCampSmartFan.xml");
        yield return Path.Combine(programFiles, "HONOR", "HunterCamp", "Xml", "HunterCampSmartFan.xml");
    }

    internal static (bool Ok, int Status) Apply(int level) => HonorHnsdk.AdjustFanLevel(level);

    internal static async Task<(HardwareApplyOutcome Outcome, string? Error)> ApplyAsync(int level)
    {
        var normalized = Normalize(level, MaxLevel);
        var (outcome, error) = await HardwareCommand.ApplyInlineAsync(
            () => PrivilegedHardware.TryRunFanLevelTaskAsync(normalized),
            "--set-fan-level",
            normalized.ToString(CultureInfo.InvariantCulture));
        if (outcome == HardwareApplyOutcome.Applied)
            HardwareSettings.FanLevel = normalized;
        return (outcome, error);
    }

    internal static string FailureMessage => L.T(
        "Не удалось применить уровень вентилятора.",
        "Could not apply the fan level.",
        "无法应用风扇档位。");
}

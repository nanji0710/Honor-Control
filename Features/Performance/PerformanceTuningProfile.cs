using System.Globalization;
using System.Xml.Linq;

namespace HonorMagicBookHelper;

/// <summary>
/// The ten CPU/GPU power-limit values that HNSDK_SetBasicOptimizeItems accepts. The
/// declaration order is the order of the SDK arguments and of the serialized value list.
/// </summary>
internal enum TuningParameter
{
    CpuSinglePl1 = 0,
    CpuDualPl1 = 1,
    CpuSinglePl2 = 2,
    CpuTau = 3,
    CpuTcc = 4,
    GpuNvidiaDb = 5,
    GpuCpuMaxPower = 6,
    GpuMaxTgp = 7,
    GpuMaxTemperature = 8,
    GpuCpuWattage = 9
}

internal readonly record struct TuningRange(int Min, int Max, int Step)
{
    internal bool IsValid => Min <= Max && Step >= 1;

    /// <summary>Clamps into the range and snaps onto the vendor step grid measured from Min.</summary>
    internal int Normalize(int value)
    {
        var clamped = Math.Clamp(value, Min, Max);
        if (Step <= 1)
            return clamped;

        var steps = (int)Math.Round((clamped - Min) / (double)Step, MidpointRounding.AwayFromZero);
        var snapped = Min + steps * Step;
        if (snapped > Max)
            snapped -= Step;
        if (snapped < Min)
            snapped = Min;
        return Math.Clamp(snapped, Min, Max);
    }

    internal static bool TryParse(string? text, out TuningRange range)
    {
        range = default;
        if (string.IsNullOrWhiteSpace(text))
            return false;

        var step = 1;
        var body = text.Trim();
        var slash = body.IndexOf('/');
        if (slash >= 0)
        {
            if (!int.TryParse(body[(slash + 1)..].Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out step))
                return false;
            body = body[..slash];
        }

        var dash = body.IndexOf('-');
        if (dash <= 0)
            return false;

        if (!int.TryParse(body[..dash].Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out var min)
            || !int.TryParse(body[(dash + 1)..].Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out var max))
            return false;

        range = new TuningRange(min, max, Math.Max(1, step));
        return range.IsValid;
    }
}

/// <summary>
/// Parameter ranges and defaults read from the installed HunterCampCustomMode.xml. No
/// values are hardcoded for a specific GPU: the SDK tells which GPU block applies and the
/// vendor XML supplies its ranges, steps and default values.
/// </summary>
internal sealed class PerformanceTuningProfile
{
    internal static readonly TuningParameter[] Ordered =
    [
        TuningParameter.CpuSinglePl1,
        TuningParameter.CpuDualPl1,
        TuningParameter.CpuSinglePl2,
        TuningParameter.CpuTau,
        TuningParameter.CpuTcc,
        TuningParameter.GpuNvidiaDb,
        TuningParameter.GpuCpuMaxPower,
        TuningParameter.GpuMaxTgp,
        TuningParameter.GpuMaxTemperature,
        TuningParameter.GpuCpuWattage
    ];

    internal static readonly TuningParameter[] CpuParameters =
    [
        TuningParameter.CpuSinglePl1,
        TuningParameter.CpuSinglePl2,
        TuningParameter.CpuTau,
        TuningParameter.CpuTcc
    ];

    private readonly TuningRange[] _ranges;
    private readonly int[] _defaults;
    private readonly int[] _initialValues;

    private PerformanceTuningProfile(TuningRange[] ranges, int[] defaults, int[] initialValues)
    {
        _ranges = ranges;
        _defaults = defaults;
        _initialValues = initialValues;
    }

    internal TuningRange Range(TuningParameter parameter) => _ranges[(int)parameter];

    internal IReadOnlyList<int> DefaultValues => _defaults;

    internal IReadOnlyList<int> InitialValues => _initialValues;

    internal int Normalize(TuningParameter parameter, int value) => _ranges[(int)parameter].Normalize(value);

    internal int[] NormalizeAll(IReadOnlyList<int> values)
    {
        var result = new int[Ordered.Length];
        for (var index = 0; index < result.Length; index++)
        {
            var source = index < values.Count ? values[index] : _defaults[index];
            result[index] = _ranges[index].Normalize(source);
        }
        return result;
    }

    internal static string Serialize(IReadOnlyList<int> values)
        => string.Join(',', values.Select(value => value.ToString(CultureInfo.InvariantCulture)));

    /// <summary>The four CPU limits exposed by the granular HNSDK setters.</summary>
    internal readonly record struct CpuLimitValues(int Pl1, int Pl2, int Tau, int Tcc);

    internal CpuLimitValues DefaultCpuLimits => new(
        _defaults[(int)TuningParameter.CpuSinglePl1],
        _defaults[(int)TuningParameter.CpuSinglePl2],
        _defaults[(int)TuningParameter.CpuTau],
        _defaults[(int)TuningParameter.CpuTcc]);

    internal CpuLimitValues InitialCpuLimits => new(
        _initialValues[(int)TuningParameter.CpuSinglePl1],
        _initialValues[(int)TuningParameter.CpuSinglePl2],
        _initialValues[(int)TuningParameter.CpuTau],
        _initialValues[(int)TuningParameter.CpuTcc]);

    internal CpuLimitValues NormalizeCpuLimits(CpuLimitValues values) => new(
        _ranges[(int)TuningParameter.CpuSinglePl1].Normalize(values.Pl1),
        _ranges[(int)TuningParameter.CpuSinglePl2].Normalize(values.Pl2),
        _ranges[(int)TuningParameter.CpuTau].Normalize(values.Tau),
        _ranges[(int)TuningParameter.CpuTcc].Normalize(values.Tcc));

    internal CpuLimitValues ExtractCpuLimits(IReadOnlyList<int> values) => new(
        values[(int)TuningParameter.CpuSinglePl1],
        values[(int)TuningParameter.CpuSinglePl2],
        values[(int)TuningParameter.CpuTau],
        values[(int)TuningParameter.CpuTcc]);

    internal int[] ExpandCpuLimits(CpuLimitValues values)
    {
        var result = (int[])_defaults.Clone();
        result[(int)TuningParameter.CpuSinglePl1] = values.Pl1;
        result[(int)TuningParameter.CpuSinglePl2] = values.Pl2;
        result[(int)TuningParameter.CpuTau] = values.Tau;
        result[(int)TuningParameter.CpuTcc] = values.Tcc;
        return result;
    }

    internal static string SerializeCpuLimits(CpuLimitValues values)
        => string.Join(',', new[] { values.Pl1, values.Pl2, values.Tau, values.Tcc }
            .Select(value => value.ToString(CultureInfo.InvariantCulture)));

    internal bool TryParseCpuLimits(string? text, out CpuLimitValues values)
    {
        values = default;
        var parts = text?.Split(',', StringSplitOptions.TrimEntries);
        if (parts is not { Length: 4 })
            return false;

        var parsed = new int[4];
        for (var index = 0; index < parts.Length; index++)
        {
            if (!int.TryParse(parts[index], NumberStyles.Integer, CultureInfo.InvariantCulture, out parsed[index]))
                return false;
        }

        var candidate = new CpuLimitValues(parsed[0], parsed[1], parsed[2], parsed[3]);
        if (NormalizeCpuLimits(candidate) != candidate)
            return false;

        values = candidate;
        return true;
    }

    internal bool TryParseCpuValues(string? text, out int[] values)
    {
        values = [];
        if (!TryParseCpuLimits(text, out var limits))
            return false;
        values = ExpandCpuLimits(limits);
        return true;
    }

    internal bool TryParseValues(string? text, out int[] values)
    {
        values = [];
        var parts = text?.Split(',', StringSplitOptions.TrimEntries);
        if (parts is not { Length: 10 })
            return false;

        var parsed = new int[10];
        for (var index = 0; index < parts.Length; index++)
        {
            if (!int.TryParse(parts[index], NumberStyles.Integer, CultureInfo.InvariantCulture, out parsed[index]))
                return false;
            if (parsed[index] != _ranges[index].Normalize(parsed[index]))
                return false;
        }

        values = parsed;
        return true;
    }

    internal static bool TryLoad(out PerformanceTuningProfile? profile)
    {
        profile = null;
        var is5070Ti = HonorHnsdk.Is5070TiGpu;
        foreach (var path in CandidatePaths())
        {
            try
            {
                if (!File.Exists(path))
                    continue;
                if (TryParse(File.ReadAllText(path), is5070Ti, out profile))
                    return true;
            }
            catch (Exception exception)
            {
                AppLog.Error($"Could not read HunterCamp custom mode file {path}", exception);
            }
        }

        return false;
    }

    internal static IEnumerable<string> CandidatePaths()
    {
        var appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
        if (!string.IsNullOrEmpty(appData))
            yield return Path.Combine(appData, "GameHelper", "HunterCampCustomMode.xml");

        if (HonorHnsdk.ResolvedPath is { } hnsdk)
        {
            var directory = Path.GetDirectoryName(hnsdk);
            if (!string.IsNullOrEmpty(directory))
                yield return Path.Combine(directory, "Xml", "HunterCampCustomMode.xml");
        }

        var programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        yield return Path.Combine(programFiles, "Honor", "HunterCamp", "Xml", "HunterCampCustomMode.xml");
        yield return Path.Combine(programFiles, "HONOR", "HunterCamp", "Xml", "HunterCampCustomMode.xml");
    }

    internal static bool TryParse(string xml, bool is5070Ti, out PerformanceTuningProfile? profile)
    {
        profile = null;
        XDocument document;
        try
        {
            document = XDocument.Parse(xml);
        }
        catch (Exception)
        {
            return false;
        }

        var customDefault = document.Root?.Element("CustomDefault");
        if (customDefault is null)
            return false;

        var cpuDefault = SelectGpuBlock(customDefault.Elements("CPUBase"), is5070Ti);
        var gpuDefault = SelectGpuBlock(customDefault.Elements("GPUBase"), is5070Ti);
        if (cpuDefault is null || gpuDefault is null)
            return false;

        var ranges = new TuningRange[Ordered.Length];
        var defaults = new int[Ordered.Length];
        for (var index = 0; index < Ordered.Length; index++)
        {
            var metadata = Metadata(Ordered[index]);
            var element = metadata.Section == SectionKind.Cpu ? cpuDefault : gpuDefault;
            if (!TuningRange.TryParse((string?)element.Attribute(metadata.RangeAttribute), out var range))
                return false;
            if (!int.TryParse((string?)element.Attribute(metadata.ValueAttribute), NumberStyles.Integer, CultureInfo.InvariantCulture, out var defaultValue))
                return false;

            ranges[index] = range;
            defaults[index] = range.Normalize(defaultValue);
        }

        var initial = (int[])defaults.Clone();
        if (customDefault.Parent?.Element("CustomState") is { } customState)
        {
            var cpuState = SelectNamedBlock(customState.Elements("CPUBase"), (string?)cpuDefault.Attribute("Name"));
            var gpuState = SelectNamedBlock(customState.Elements("GPUBase"), (string?)gpuDefault.Attribute("Name"));
            if (cpuState is not null && gpuState is not null)
            {
                for (var index = 0; index < Ordered.Length; index++)
                {
                    var metadata = Metadata(Ordered[index]);
                    var element = metadata.Section == SectionKind.Cpu ? cpuState : gpuState;
                    if (int.TryParse((string?)element.Attribute(metadata.ValueAttribute), NumberStyles.Integer, CultureInfo.InvariantCulture, out var saved))
                        initial[index] = ranges[index].Normalize(saved);
                }
            }
        }

        profile = new PerformanceTuningProfile(ranges, defaults, initial);
        return true;
    }

    /// <summary>Reads the default GPU offsets from the same vendor XML; false when absent.</summary>
    internal static bool TryReadGpuOverclockDefaults(string xml, out int coreMhz, out int memoryMhz)
    {
        coreMhz = 0;
        memoryMhz = 0;
        try
        {
            var document = XDocument.Parse(xml);
            var advanced = document.Root?.Element("CustomDefault")?.Element("GPUAdvanced");
            if (advanced is null)
                return false;

            return int.TryParse((string?)advanced.Attribute("EVGAPrecision"), NumberStyles.Integer, CultureInfo.InvariantCulture, out coreMhz)
                && int.TryParse((string?)advanced.Attribute("VideoMemoryOverclocking"), NumberStyles.Integer, CultureInfo.InvariantCulture, out memoryMhz);
        }
        catch (Exception)
        {
            return false;
        }
    }

    private enum SectionKind
    {
        Cpu,
        Gpu
    }

    private readonly record struct ParameterMetadata(SectionKind Section, string ValueAttribute, string RangeAttribute, string Unit);

    private static ParameterMetadata Metadata(TuningParameter parameter) => parameter switch
    {
        TuningParameter.CpuSinglePl1 => new(SectionKind.Cpu, "SinglePL1", "SinglePL1Range", "W"),
        TuningParameter.CpuDualPl1 => new(SectionKind.Cpu, "DoublePL1", "DoublePL1Range", "W"),
        TuningParameter.CpuSinglePl2 => new(SectionKind.Cpu, "SinglePL2", "SinglePL2Range", "W"),
        TuningParameter.CpuTau => new(SectionKind.Cpu, "Tau", "TauRange", "s"),
        TuningParameter.CpuTcc => new(SectionKind.Cpu, "TCC", "TCCRange", "°C"),
        TuningParameter.GpuNvidiaDb => new(SectionKind.Gpu, "NvidiaDB", "NvidiaDBRange", "W"),
        TuningParameter.GpuCpuMaxPower => new(SectionKind.Gpu, "CPUMaxPower", "CPUMaxPowerRange", "W"),
        TuningParameter.GpuMaxTgp => new(SectionKind.Gpu, "MaxTGP", "MaxTGPRange", "W"),
        TuningParameter.GpuMaxTemperature => new(SectionKind.Gpu, "MaxTemperature", "MaxTemperatureRange", "°C"),
        TuningParameter.GpuCpuWattage => new(SectionKind.Gpu, "CPUWattage", "CPUWattageRange", "W"),
        _ => throw new ArgumentOutOfRangeException(nameof(parameter))
    };

    internal static string Unit(TuningParameter parameter) => Metadata(parameter).Unit;

    internal static string LabelKey(TuningParameter parameter) => parameter switch
    {
        TuningParameter.CpuSinglePl1 => "cpuSinglePl1",
        TuningParameter.CpuDualPl1 => "cpuDualPl1",
        TuningParameter.CpuSinglePl2 => "cpuSinglePl2",
        TuningParameter.CpuTau => "cpuTau",
        TuningParameter.CpuTcc => "cpuTcc",
        TuningParameter.GpuNvidiaDb => "gpuNvidiaDb",
        TuningParameter.GpuCpuMaxPower => "gpuCpuMaxPower",
        TuningParameter.GpuMaxTgp => "gpuMaxTgp",
        TuningParameter.GpuMaxTemperature => "gpuMaxTemperature",
        TuningParameter.GpuCpuWattage => "gpuCpuWattage",
        _ => "tuning"
    };

    private static XElement? SelectGpuBlock(IEnumerable<XElement> blocks, bool is5070Ti)
    {
        var list = blocks.ToList();
        if (list.Count == 0)
            return null;

        if (is5070Ti)
            return list.FirstOrDefault(element => ((string?)element.Attribute("Name"))?.Contains("5070Ti", StringComparison.OrdinalIgnoreCase) == true)
                ?? list[0];

        return list.FirstOrDefault(element => ((string?)element.Attribute("Name"))?.Contains("5070Ti", StringComparison.OrdinalIgnoreCase) != true)
            ?? list[0];
    }

    private static XElement? SelectNamedBlock(IEnumerable<XElement> blocks, string? name)
    {
        var list = blocks.ToList();
        if (list.Count == 0)
            return null;
        if (!string.IsNullOrEmpty(name))
        {
            var match = list.FirstOrDefault(element =>
                string.Equals((string?)element.Attribute("Name"), name, StringComparison.OrdinalIgnoreCase));
            if (match is not null)
                return match;
        }
        return list[0];
    }
}

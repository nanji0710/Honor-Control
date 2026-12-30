using System.Runtime.InteropServices;

namespace HonorMagicBookHelper;

/// <summary>
/// Loads the HONOR HNSDK.dll that ships with HunterCamp / PC Manager and exposes the
/// capability-gated controls of the gaming platform. Nothing here identifies the machine
/// model: every feature asks the SDK whether the installed unit supports it, and the
/// parameter ranges come from the installed HunterCamp XML.
///
/// Writes through the SDK require an elevated process (the GPU offset call returns the
/// SDK FAILURE status when started as a standard user), so callers route them through
/// <see cref="HardwareCommand"/> and the privileged task.
/// </summary>
internal static class HonorHnsdk
{
    internal const int StatusSuccess = 0;

    private const uint LoadWithAlteredSearchPath = 0x00000008;

    private static readonly string[] CandidatePaths =
    [
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Honor", "HunterCamp", "HNSDK.dll"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "HONOR", "HunterCamp", "HNSDK.dll"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "HONOR", "PCManager", "HNSDK.dll")
    ];

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Ansi)]
    private static extern IntPtr GetProcAddress(IntPtr module, string name);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int InitProc(int flag);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int ZeroArgIntProc();

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate byte ZeroArgBoolProc();

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int IntProc(int value);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int TwoIntProc(int first, int second);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int SetBasicOptimizeProc(
        int singlePl1, int dualPl1, int singlePl2, int tau, int tcc,
        int nvidiaDb, int cpuMaxPower, int maxTgp, int maxTemperature, int cpuWattage);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate long FanSpeedProc(byte fanId);

    private static readonly object Gate = new();
    private static bool _probed;
    private static bool _available;
    private static string? _resolvedPath;
    private static InitProc? _init;
    private static ZeroArgBoolProc? _isFanLevelEnable;
    private static ZeroArgIntProc? _getSupportedFanLevels;
    private static ZeroArgBoolProc? _isSystemFanSupport;
    private static ZeroArgBoolProc? _isHighPerformanceModAble;
    private static ZeroArgBoolProc? _isHunterModAble;
    private static ZeroArgBoolProc? _is5070TiGpu;
    private static ZeroArgIntProc? _getGpuOverclockG;
    private static ZeroArgIntProc? _getGpuOverclockM;
    private static IntProc? _setGpuOverclockG;
    private static IntProc? _setGpuOverclockM;
    private static IntProc? _adjustSmartFan;
    private static ZeroArgIntProc? _getSupportMode;
    private static SetBasicOptimizeProc? _setBasicOptimizeItems;
    private static FanSpeedProc? _getFanSpeed;
    private static TwoIntProc? _setCpuPlx;
    private static IntProc? _setTau;
    private static IntProc? _setTcc;

    private static bool _initialized;
    private static int _initStatus = -1;
    private static bool _fanLevelEnable;
    private static int _fanLevelCount;
    private static bool _systemFanSupport;
    private static bool _highPerformanceModAble;
    private static bool _hunterModAble;
    private static bool _is5070Ti;
    private static int _supportMode;

    internal static void WarmUp()
    {
        lock (Gate)
            EnsureProbed();
    }

    internal static bool IsAvailable
    {
        get
        {
            lock (Gate)
                return EnsureProbed();
        }
    }

    internal static string? ResolvedPath
    {
        get
        {
            lock (Gate)
            {
                EnsureProbed();
                return _resolvedPath;
            }
        }
    }

    /// <summary>
    /// True when the SDK reports configurable fan levels and exposes the voter call.
    /// The number of levels comes from the SDK (count includes level 0), not a fixed UI list.
    /// </summary>
    internal static bool IsFanLevelSupported
    {
        get
        {
            lock (Gate)
                return EnsureProbed()
                    && _fanLevelEnable
                    && _adjustSmartFan is not null
                    && _fanLevelCount >= 2;
        }
    }

    /// <summary>Highest valid fan level (inclusive); valid values are 0..FanLevelMax.</summary>
    internal static int FanLevelMax
    {
        get
        {
            lock (Gate)
            {
                EnsureProbed();
                return _fanLevelCount >= 2 ? Math.Min(_fanLevelCount - 1, 15) : 0;
            }
        }
    }

    internal static bool IsSystemFanSupported
    {
        get
        {
            lock (Gate)
                return EnsureProbed() && _systemFanSupport && _getFanSpeed is not null;
        }
    }

    internal static bool IsBasicTuningSupported
    {
        get
        {
            lock (Gate)
                return EnsureProbed()
                    && _setBasicOptimizeItems is not null
                    && SupportsBasicTuning(_supportMode);
        }
    }

    /// <summary>
    /// Custom mode (the Hunter/MY mode in HunterCamp) is only exposed on NVWA platforms
    /// whose support mask sets bit 11 (NVWA mode list) and bit 4 (Hunter/custom option).
    /// On other platforms the SDK accepts the call but the firmware rejects the write, so
    /// the card must stay hidden instead of reporting a failure the user cannot fix.
    /// </summary>
    internal static bool SupportsBasicTuning(int supportMode)
        => ((supportMode >> 11) & 1) == 1 && ((supportMode >> 4) & 1) == 1;

    /// <summary>
    /// CPU package limits (PL1/PL2/Tau/TCC) use the granular MMIO/MSR setters instead of
    /// the custom-mode WMI packet. They need the Intel OS2SOC helper DLL (staged next to
    /// the process executable) and only exist on performance-capable Hunter platforms.
    /// </summary>
    internal static bool IsCpuPowerLimitSupported
    {
        get
        {
            lock (Gate)
                return EnsureProbed()
                    && _setCpuPlx is not null
                    && _setTau is not null
                    && _setTcc is not null
                    && (_highPerformanceModAble || _hunterModAble);
        }
    }

    internal static bool IsGpuOverclockSupported
    {
        get
        {
            lock (Gate)
                return EnsureProbed()
                    && _setGpuOverclockG is not null
                    && _setGpuOverclockM is not null;
        }
    }

    internal static bool Is5070TiGpu
    {
        get
        {
            lock (Gate)
            {
                EnsureProbed();
                return _is5070Ti;
            }
        }
    }

    /// <summary>Applies both GPU offsets in MHz through the SDK (converted to kHz).</summary>
    internal static (bool Ok, int Status) SetGpuOverclock(int coreMhz, int memoryMhz)
    {
        IntProc? setCore;
        IntProc? setMemory;
        lock (Gate)
        {
            if (!EnsureProbed())
                return (false, -1);
            setCore = _setGpuOverclockG;
            setMemory = _setGpuOverclockM;
        }

        if (setCore is null || setMemory is null)
            return (false, -1);

        try
        {
            var coreStatus = setCore(coreMhz * 1000);
            var memoryStatus = setMemory(memoryMhz * 1000);
            var readback = ReadGpuOverclock();
            if (coreStatus == StatusSuccess && memoryStatus == StatusSuccess)
            {
                AppLog.Info($"HNSDK GPU overclock ({coreMhz}, {memoryMhz}) applied, readback {readback}");
                return (true, StatusSuccess);
            }
            AppLog.Info($"HNSDK GPU overclock ({coreMhz}, {memoryMhz}) returned {coreStatus}/{memoryStatus}, readback {readback}");

            // The offsets live in the driver; a half-applied pair has to be cleared again.
            try
            {
                setCore(0);
                setMemory(0);
            }
            catch (Exception exception)
            {
                AppLog.Error("Could not clear a partially applied GPU overclock", exception);
            }

            return (false, coreStatus != StatusSuccess ? coreStatus : memoryStatus);
        }
        catch (Exception exception)
        {
            AppLog.Error("HNSDK GPU overclock call failed", exception);
            return (false, -1);
        }
    }

    private static string ReadGpuOverclock()
    {
        try
        {
            return $"{_getGpuOverclockG?.Invoke()}/{_getGpuOverclockM?.Invoke()}";
        }
        catch (Exception)
        {
            return "n/a";
        }
    }

    internal static (bool Ok, int Status) AdjustFanLevel(int level)
    {
        IntProc? adjust;
        lock (Gate)
        {
            if (!EnsureProbed() || !_fanLevelEnable)
                return (false, -1);
            adjust = _adjustSmartFan;
        }

        if (adjust is null || level < 0 || level > FanLevelMax)
            return (false, -2);

        try
        {
            var status = adjust(level);
            if (status != StatusSuccess)
                AppLog.Info($"HNSDK_AdjustSmartFan({level}) returned status {status}");
            return (status == StatusSuccess, status);
        }
        catch (Exception exception)
        {
            AppLog.Error("HNSDK fan level call failed", exception);
            return (false, -1);
        }
    }

    /// <summary>
    /// Applies the CPU package limits through the granular HNSDK exports. The caller must
    /// run this in a process whose directory contains the installed OS2SOCService.dll
    /// (see CpuPowerLimitController), otherwise HNSDK cannot load the Intel MMIO helper.
    /// </summary>
    internal static (bool Ok, string? Error) ApplyCpuPowerLimits(int pl1, int pl2, int tau, int tcc)
    {
        TwoIntProc? setPlx;
        IntProc? setTau;
        IntProc? setTcc;
        lock (Gate)
        {
            if (!EnsureProbed()
                || _setCpuPlx is null
                || _setTau is null
                || _setTcc is null)
                return (false, "HNSDK CPU limit exports are unavailable");
            setPlx = _setCpuPlx;
            setTau = _setTau;
            setTcc = _setTcc;
        }

        try
        {
            var plxStatus = setPlx(pl1, pl2);
            if (plxStatus != StatusSuccess)
            {
                AppLog.Info($"HNSDK_SetCPUPLx({pl1}, {pl2}) returned status {plxStatus}");
                return (false, $"HNSDK_SetCPUPLx returned {plxStatus}");
            }

            var tauStatus = setTau(tau);
            if (tauStatus != StatusSuccess)
            {
                AppLog.Info($"HNSDK_SetTau({tau}) returned status {tauStatus}");
                return (false, $"HNSDK_SetTau returned {tauStatus}");
            }

            var tccStatus = setTcc(tcc);
            if (tccStatus != StatusSuccess)
            {
                AppLog.Info($"HNSDK_SetTcc({tcc}) returned status {tccStatus}");
                return (false, $"HNSDK_SetTcc returned {tccStatus}");
            }

            AppLog.Info($"HNSDK CPU limits applied: PL1={pl1}, PL2={pl2}, Tau={tau}, TCC={tcc}");
            return (true, null);
        }
        catch (Exception exception)
        {
            AppLog.Error("HNSDK CPU power limit call failed", exception);
            return (false, exception.Message);
        }
    }

    /// <summary>Applies the ten CPU/GPU power limits through HNSDK_SetBasicOptimizeItems.</summary>
    internal static (bool Ok, int Status) SetBasicOptimizeItems(IReadOnlyList<int> values)
    {
        if (values.Count != 10)
            return (false, -2);

        SetBasicOptimizeProc? apply;
        lock (Gate)
        {
            if (!EnsureProbed())
                return (false, -1);
            apply = _setBasicOptimizeItems;
        }

        if (apply is null)
            return (false, -1);

        try
        {
            var status = apply(
                values[0], values[1], values[2], values[3], values[4],
                values[5], values[6], values[7], values[8], values[9]);
            if (status != StatusSuccess)
                AppLog.Info($"HNSDK_SetBasicOptimizeItems returned status {status}");
            return (status == StatusSuccess, status);
        }
        catch (Exception exception)
        {
            AppLog.Error("HNSDK power limit call failed", exception);
            return (false, -1);
        }
    }

    /// <summary>Fan speed by HNSDK index: 0 CPU, 1 GPU, 2 system when the unit has one.</summary>
    internal static int? GetFanSpeed(byte fanId)
    {
        FanSpeedProc? read;
        lock (Gate)
        {
            if (!EnsureProbed())
                return null;
            read = _getFanSpeed;
        }

        if (read is null)
            return null;

        try
        {
            var speed = read(fanId);
            return speed is >= 0 and < 100_000 ? (int)speed : null;
        }
        catch (Exception exception)
        {
            AppLog.Error($"HNSDK fan speed read failed for index {fanId}", exception);
            return null;
        }
    }

    private static bool EnsureProbed()
    {
        if (_probed)
            return _available;

        _probed = true;
        foreach (var path in CandidatePaths)
        {
            if (!File.Exists(path))
                continue;

            var module = LoadLibraryExW(path, IntPtr.Zero, LoadWithAlteredSearchPath);
            if (module == IntPtr.Zero)
                continue;

            var initAddress = GetProcAddress(module, "HNSDK_Init");
            if (initAddress == IntPtr.Zero)
                continue;

            _resolvedPath = path;
            _init = Marshal.GetDelegateForFunctionPointer<InitProc>(initAddress);
            _isFanLevelEnable = OptionalBool(module, "HNSDK_IsFanLevelEnable");
            _getSupportedFanLevels = OptionalInt(module, "HNSDK_GetHunterSurpportFanLevel");
            _isSystemFanSupport = OptionalBool(module, "HNSDK_IsSystemFanSupport");
            _isHighPerformanceModAble = OptionalBool(module, "HNSDK_IsHighPerformanceModAble");
            _isHunterModAble = OptionalBool(module, "HNSDK_IsHunterModAble");
            _is5070TiGpu = OptionalBool(module, "HNSDK_Is5070TiGpu");
            _getGpuOverclockG = OptionalInt(module, "HNSDK_GetGpuOverClockG");
            _getGpuOverclockM = OptionalInt(module, "HNSDK_GetGpuOverClockM");
            _setGpuOverclockG = OptionalIntProc(module, "HNSDK_SetGpuOverClockG");
            _setGpuOverclockM = OptionalIntProc(module, "HNSDK_SetGpuOverClockM");
            _adjustSmartFan = OptionalIntProc(module, "HNSDK_AdjustSmartFan");
            _getSupportMode = OptionalInt(module, "HNSDK_GetSupportMode");
            _setBasicOptimizeItems = OptionalDelegate<SetBasicOptimizeProc>(module, "HNSDK_SetBasicOptimizeItems");
            _getFanSpeed = OptionalDelegate<FanSpeedProc>(module, "HNSDK_GetFanSpeed");
            _setCpuPlx = OptionalDelegate<TwoIntProc>(module, "HNSDK_SetCPUPLx");
            _setTau = OptionalIntProc(module, "HNSDK_SetTau");
            _setTcc = OptionalIntProc(module, "HNSDK_SetTcc");

            try
            {
                _initStatus = _init(1);
                _initialized = _initStatus == StatusSuccess;
            }
            catch (Exception exception)
            {
                AppLog.Error("HNSDK initialization failed", exception);
                _initStatus = -1;
                _initialized = false;
            }

            if (!_initialized)
            {
                AppLog.Info($"HNSDK loaded from {path} but Init returned {_initStatus}");
                continue;
            }

            _available = true;
            ReadCapabilities();
            AppLog.Info($"HNSDK loaded from {path}: fanLevels={(_fanLevelEnable ? _fanLevelCount : 0)}, "
                + $"systemFan={_systemFanSupport}, supportMode=0x{_supportMode:X}, "
                + $"basicTuning={IsBasicTuningSupported}, cpuLimits={IsCpuPowerLimitSupported}, "
                + $"gpuOverclock={_setGpuOverclockG is not null && _setGpuOverclockM is not null}");
            return true;
        }

        return false;
    }

    private static void ReadCapabilities()
    {
        _fanLevelEnable = InvokeBool(_isFanLevelEnable);
        _fanLevelCount = _getSupportedFanLevels is not null ? InvokeInt(_getSupportedFanLevels) : 0;
        _systemFanSupport = InvokeBool(_isSystemFanSupport);
        _highPerformanceModAble = InvokeBool(_isHighPerformanceModAble);
        _hunterModAble = InvokeBool(_isHunterModAble);
        _is5070Ti = InvokeBool(_is5070TiGpu);
        _supportMode = InvokeInt(_getSupportMode);
    }

    private static bool InvokeBool(ZeroArgBoolProc? proc)
    {
        if (proc is null)
            return false;
        try
        {
            return proc() != 0;
        }
        catch (Exception exception)
        {
            AppLog.Error("HNSDK capability query failed", exception);
            return false;
        }
    }

    private static int InvokeInt(ZeroArgIntProc? proc)
    {
        if (proc is null)
            return 0;
        try
        {
            return proc();
        }
        catch (Exception exception)
        {
            AppLog.Error("HNSDK capability query failed", exception);
            return 0;
        }
    }

    private static ZeroArgBoolProc? OptionalBool(IntPtr module, string name)
        => OptionalDelegate<ZeroArgBoolProc>(module, name);

    private static ZeroArgIntProc? OptionalInt(IntPtr module, string name)
        => OptionalDelegate<ZeroArgIntProc>(module, name);

    private static IntProc? OptionalIntProc(IntPtr module, string name)
        => OptionalDelegate<IntProc>(module, name);

    private static T? OptionalDelegate<T>(IntPtr module, string name) where T : Delegate
    {
        var address = GetProcAddress(module, name);
        return address == IntPtr.Zero
            ? null
            : Marshal.GetDelegateForFunctionPointer<T>(address);
    }
}

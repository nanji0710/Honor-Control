using System.Runtime.InteropServices;

namespace HonorMagicBookHelper;

internal readonly record struct GpuSensorValues(
    long? MemoryUsedBytes,
    long? MemoryTotalBytes,
    int? TemperatureC,
    int? UtilizationPercent,
    double? PowerWatts = null)
{
    internal static GpuSensorValues Empty => default;
}

/// <summary>
/// GPU memory, temperature and utilization for the overview state card.
///
/// Reads NVIDIA's NVML (nvml.dll, installed with the display driver and found in the
/// system directory on the PATH search). The probe runs once; a machine without an NVIDIA
/// GPU fails it and every value stays null, which the card shows as a dash. The calls are
/// user-mode, thread-safe and take microseconds, so the one-second overview timer can
/// sample them directly.
/// </summary>
internal static class GpuSensors
{
    private const string Nvml = "nvml.dll";

    private static readonly Lock Gate = new();
    private static bool _probed;
    private static bool _ready;
    private static IntPtr _device;

    [StructLayout(LayoutKind.Sequential)]
    private struct NvmlUtilization
    {
        public uint Gpu;
        public uint Memory;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NvmlMemory
    {
        public ulong Total;
        public ulong Free;
        public ulong Used;
    }

    [DllImport(Nvml)]
    private static extern int nvmlInit_v2();

    [DllImport(Nvml)]
    private static extern int nvmlShutdown();

    [DllImport(Nvml)]
    private static extern int nvmlDeviceGetCount_v2(out uint count);

    [DllImport(Nvml)]
    private static extern int nvmlDeviceGetHandleByIndex_v2(uint index, out IntPtr device);

    [DllImport(Nvml)]
    private static extern int nvmlDeviceGetUtilizationRates(IntPtr device, out NvmlUtilization utilization);

    [DllImport(Nvml)]
    private static extern int nvmlDeviceGetTemperature(IntPtr device, uint sensorType, out uint temperature);

    [DllImport(Nvml)]
    private static extern int nvmlDeviceGetMemoryInfo(IntPtr device, out NvmlMemory memory);

    [DllImport(Nvml)]
    private static extern int nvmlDeviceGetPowerUsage(IntPtr device, out uint milliwatts);

    private static bool _powerUnsupported;

    /// <summary>NVML reports milliwatts; implausible values are rejected as missing.</summary>
    internal static double? ParsePowerWatts(uint milliwatts)
        => milliwatts <= 1_000_000 ? Math.Round(milliwatts / 1000.0, 1) : null;

    private static bool EnsureReady()
    {
        if (_probed)
            return _ready;

        _probed = true;
        try
        {
            if (nvmlInit_v2() != 0)
                return false;

            if (nvmlDeviceGetCount_v2(out var count) != 0 || count == 0)
            {
                nvmlShutdown();
                return false;
            }

            for (uint index = 0; index < count; index++)
            {
                if (nvmlDeviceGetHandleByIndex_v2(index, out var device) != 0)
                    continue;
                if (nvmlDeviceGetMemoryInfo(device, out var memory) == 0 && memory.Total > 0)
                {
                    _device = device;
                    _ready = true;
                    return true;
                }
            }

            nvmlShutdown();
            return false;
        }
        catch (Exception exception) when (exception is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException)
        {
            return false;
        }
    }

    internal static GpuSensorValues Read()
    {
        lock (Gate)
        {
            if (!EnsureReady())
                return GpuSensorValues.Empty;

            try
            {
                long? used = null;
                long? total = null;
                int? temperature = null;
                int? utilization = null;
                double? powerWatts = null;

                if (nvmlDeviceGetMemoryInfo(_device, out var memory) == 0)
                {
                    used = (long)memory.Used;
                    total = (long)memory.Total;
                }

                if (nvmlDeviceGetTemperature(_device, 0, out var temp) == 0 && temp <= 150)
                    temperature = (int)temp;

                if (nvmlDeviceGetUtilizationRates(_device, out var rates) == 0)
                    utilization = (int)Math.Min(rates.Gpu, 100);

                if (!_powerUnsupported)
                {
                    try
                    {
                        if (nvmlDeviceGetPowerUsage(_device, out var milliwatts) == 0)
                            powerWatts = ParsePowerWatts(milliwatts);
                    }
                    catch (EntryPointNotFoundException)
                    {
                        _powerUnsupported = true;
                    }
                }

                return new GpuSensorValues(used, total, temperature, utilization, powerWatts);
            }
            catch (Exception exception)
            {
                AppLog.Error("GPU sensor read failed", exception);
                return GpuSensorValues.Empty;
            }
        }
    }
}

using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace HonorMagicBookHelper;

/// <summary>
/// The graphics mode stored in the firmware: 0 - integrated only, 1 - discrete direct
/// (MUX), 2 - hybrid. Written through the HONOR MNDevice driver by a helper process named
/// HnPerfPowerNexus.exe; the driver rejects any other image path.
/// </summary>
internal enum GpuMode : byte
{
    Integrated = 0,
    Discrete = 1,
    Hybrid = 2
}

internal readonly record struct GpuModeQueryResult(bool Ok, GpuMode? Mode, string? Error);
internal readonly record struct GpuModeSetResult(bool Ok, GpuMode? NextMode, string? Error);

/// <summary>
/// Graphics mode switch of HONOR dual-graphics laptops. The firmware interface is the
/// WTDG ACPI method behind \\.\MNDevice (IOCTL 0x80002000, 8-byte input with version 1 and
/// a packed command, 4-byte output). MNDevice.sys only lets a process whose image path ends
/// with <c>\HONOR\PCManager\HnPerfPowerNexus.exe</c> open the device, so this application
/// stages a hard link (or a copy when the drive differs) of itself under that name and
/// launches it with <c>--gpu-mode-helper</c>; that helper is the only place the IOCTL runs.
///
/// Verified on the Win H7 (NWB2-G, BIOS 3.06): query 0x2B06 returns the mode of the
/// current boot, set 0x3A06 with the mode in bits 16-23 stores the next-boot target.
/// The switch takes effect only after a reboot; until then the query still reports the
/// current mode, so the pending target is kept in the settings registry for the UI.
/// </summary>
internal static class GpuModeController
{
    private const uint GenericReadWrite = 0xC0000000;
    private const uint OpenExisting = 3;
    private const uint IoctlMnDevice = 0x80002000;
    private const uint QueryCommand = 0x00002B06;
    private const uint SetCommand = 0x00003A06;
    private const string DevicePath = @"\\.\MNDevice";
    private const string HelperDirectory = "GpuModeHelper";
    private const string HelperName = "HnPerfPowerNexus.exe";
    private const int HelperTimeoutMilliseconds = 8_000;

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool DeviceIoControl(IntPtr device, uint code, byte[] input, int inputSize,
        byte[] output, int outputSize, out int transferred, IntPtr overlapped);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CreateHardLinkW(string link, string existing, IntPtr security);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr handle);

    /// <summary>
    /// True when the MNDevice interface is present. Opening from this executable is refused
    /// by the driver with an error other than file/path-not-found (537 on the tested model),
    /// so only a missing device is treated as unsupported.
    /// </summary>
    internal static bool IsSupported()
    {
        var handle = CreateFileW(DevicePath, GenericReadWrite, 0, IntPtr.Zero, OpenExisting, 0, IntPtr.Zero);
        if (handle != new IntPtr(-1))
        {
            CloseHandle(handle);
            return true;
        }

        var error = Marshal.GetLastWin32Error();
        return error is not (2 or 3);
    }

    internal static uint BuildQueryInput() => QueryCommand;

    internal static uint BuildSetPacked(GpuMode mode)
    {
        if (!Enum.IsDefined(mode))
            throw new ArgumentOutOfRangeException(nameof(mode));

        return SetCommand | ((uint)mode << 16);
    }

    /// <summary>Decodes the 32-bit output of the query command (function result in byte 0, mode in byte 1).</summary>
    internal static GpuModeQueryResult DecodeQuery(uint raw)
    {
        var functionResult = (byte)(raw & 0xFF);
        var mode = (byte)((raw >> 8) & 0xFF);
        if (functionResult != 0 || mode > (byte)GpuMode.Hybrid)
            return new GpuModeQueryResult(false, null, FormatFailure(raw));

        return new GpuModeQueryResult(true, (GpuMode)mode, null);
    }

    /// <summary>Decodes the 32-bit output of the set command (function result in byte 0, next-boot mode in byte 1).</summary>
    internal static GpuModeSetResult DecodeSet(GpuMode requested, uint raw)
    {
        var functionResult = (byte)(raw & 0xFF);
        var next = (byte)((raw >> 8) & 0xFF);
        if (functionResult != 0 || next != (byte)requested)
            return new GpuModeSetResult(false, null, FormatFailure(raw));

        return new GpuModeSetResult(true, requested, null);
    }

    private static string FormatFailure(uint raw)
        => string.Format(L.T("Прошивка отклонила команду видеокарты (0x{0:X8}).",
            "The firmware rejected the graphics mode command (0x{0:X8}).",
            "固件拒绝了显卡模式命令（0x{0:X8}）。"), raw);

    internal static Task<GpuModeQueryResult> QueryAsync() => Task.Run(QueryCore);

    internal static Task<GpuModeSetResult> SetAsync(GpuMode mode) => Task.Run(() => SetCore(mode));

    internal static GpuModeQueryResult QueryCore()
    {
        var (ok, mode, error) = RunHelperProcess("get", null);
        if (!ok)
            return new GpuModeQueryResult(false, null, error);
        return mode is { } m
            ? new GpuModeQueryResult(true, m, null)
            : new GpuModeQueryResult(false, null, error ?? "The helper returned no graphics mode.");
    }

    internal static GpuModeSetResult SetCore(GpuMode mode)
    {
        var (ok, next, error) = RunHelperProcess("set", ((byte)mode).ToString());
        if (!ok)
            return new GpuModeSetResult(false, null, error);
        return next is { } m && m == mode
            ? new GpuModeSetResult(true, m, null)
            : new GpuModeSetResult(false, null, error ?? "The helper did not confirm the graphics mode.");
    }

    /// <summary>Entry point of the staged helper process: args are get|set [mode] resultFile.</summary>
    internal static int RunHelperFromArguments(string[] args)
    {
        if (args.Length < 3)
            return 2;

        var operation = args[1];
        if (operation == "set")
        {
            if (args.Length < 4 || !int.TryParse(args[2], out var raw) || raw is < 0 or > 2)
                return 2;
            WriteHelperResult(args[3], SetDevice((GpuMode)raw));
            return 0;
        }

        if (operation == "get")
        {
            WriteHelperResult(args[2], QueryDevice());
            return 0;
        }

        return 2;
    }

    private static GpuModeQueryResult QueryDevice()
    {
        if (!SendIoctl(QueryCommand, out var raw, out var error))
            return new GpuModeQueryResult(false, null, error);

        return DecodeQuery(raw);
    }

    private static GpuModeSetResult SetDevice(GpuMode mode)
    {
        if (!SendIoctl(BuildSetPacked(mode), out var raw, out var error))
            return new GpuModeSetResult(false, null, error);

        return DecodeSet(mode, raw);
    }

    private static bool SendIoctl(uint packed, out uint outputValue, out string error)
    {
        outputValue = 0;
        error = string.Empty;
        var handle = CreateFileW(DevicePath, GenericReadWrite, 0, IntPtr.Zero, OpenExisting, 0, IntPtr.Zero);
        if (handle == new IntPtr(-1))
        {
            error = string.Format(L.T("Не удалось открыть MNDevice (Win32 {0}).",
                "Could not open MNDevice (Win32 {0}).",
                "无法打开 MNDevice（Win32 {0}）。"), Marshal.GetLastWin32Error());
            return false;
        }

        try
        {
            var input = new byte[8];
            BitConverter.GetBytes(1u).CopyTo(input, 0);
            BitConverter.GetBytes(packed).CopyTo(input, 4);
            var output = new byte[4];
            if (!DeviceIoControl(handle, IoctlMnDevice, input, input.Length, output, output.Length, out var transferred, IntPtr.Zero))
            {
                error = string.Format(L.T("Команда видеокарты не выполнена (Win32 {0}).",
                    "The graphics mode command failed (Win32 {0}).",
                    "显卡模式命令执行失败（Win32 {0}）。"), Marshal.GetLastWin32Error());
                return false;
            }

            if (transferred < 4)
            {
                error = L.T("Прошивка вернула неполный ответ.",
                    "The firmware returned a short response.",
                    "固件返回的响应不完整。");
                return false;
            }

            outputValue = BitConverter.ToUInt32(output, 0);
            return true;
        }
        finally
        {
            CloseHandle(handle);
        }
    }

    private static void WriteHelperResult(string resultFile, GpuModeQueryResult result)
        => WriteHelperResult(resultFile, result.Ok, result.Mode, result.Error);

    private static void WriteHelperResult(string resultFile, GpuModeSetResult result)
        => WriteHelperResult(resultFile, result.Ok, result.NextMode, result.Error);

    private static void WriteHelperResult(string resultFile, bool ok, GpuMode? mode, string? error)
    {
        try
        {
            File.WriteAllLines(resultFile,
            [
                ok ? "ok" : "err",
                mode is { } value ? ((int)value).ToString() : string.Empty,
                (error ?? string.Empty).Replace('\r', ' ').Replace('\n', ' ')
            ]);
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not write the graphics mode helper result", exception);
        }
    }

    /// <summary>Returns the staged helper path, refreshing the link/copy when the executable changed.</summary>
    internal static string? EnsureHelper(out string? error)
    {
        error = null;
        var source = Environment.ProcessPath;
        if (string.IsNullOrEmpty(source))
        {
            error = L.T("Не удалось определить путь к HonorMagicBookHelper.exe.",
                "Could not determine the path to HonorMagicBookHelper.exe.",
                "无法确定 HonorMagicBookHelper.exe 的路径。");
            return null;
        }

        var dataDir = Path.GetDirectoryName(AppLog.FilePath) ?? Path.GetTempPath();
        // The driver checks the full image path suffix: ...\HONOR\PCManager\HnPerfPowerNexus.exe.
        var helperDir = Path.Combine(dataDir, HelperDirectory, "HONOR", "PCManager");
        var helper = Path.Combine(helperDir, HelperName);
        try
        {
            Directory.CreateDirectory(helperDir);
            var sourceInfo = new FileInfo(source);
            var helperExists = File.Exists(helper);
            if (helperExists)
            {
                var helperInfo = new FileInfo(helper);
                if (helperInfo.Length == sourceInfo.Length
                    && helperInfo.LastWriteTimeUtc == sourceInfo.LastWriteTimeUtc)
                    return helper;
                File.Delete(helper);
            }

            if (!CreateHardLinkW(helper, source, IntPtr.Zero))
                File.Copy(source, helper, overwrite: true);
            return helper;
        }
        catch (Exception exception)
        {
            AppLog.Error("Could not stage the graphics mode helper", exception);
            error = string.Format(L.T("Не удалось подготовить помощник режима видеокарты: {0}",
                "Could not stage the graphics mode helper: {0}",
                "无法准备显卡模式辅助程序：{0}"), exception.Message);
            return null;
        }
    }

    private static (bool Ok, GpuMode? Mode, string? Error) RunHelperProcess(string operation, string? modeArg)
    {
        var helper = EnsureHelper(out var stagingError);
        if (helper is null)
            return (false, null, stagingError);

        var resultFile = Path.Combine(Path.GetTempPath(),
            "HonorMagicBookHelper.gpu." + Guid.NewGuid().ToString("N") + ".txt");
        try
        {
            var startInfo = new ProcessStartInfo(helper)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true
            };
            startInfo.ArgumentList.Add("--gpu-mode-helper");
            startInfo.ArgumentList.Add(operation);
            if (modeArg is not null)
                startInfo.ArgumentList.Add(modeArg);
            startInfo.ArgumentList.Add(resultFile);

            using var process = Process.Start(startInfo);
            if (process is null)
                return (false, null, L.T("Не удалось запустить помощник режима видеокарты.",
                    "Could not start the graphics mode helper.",
                    "无法启动显卡模式辅助程序。"));

            if (!process.WaitForExit(HelperTimeoutMilliseconds))
            {
                try { process.Kill(entireProcessTree: true); } catch (Exception exception) { AppLog.Error("Could not stop the stalled graphics mode helper", exception); }
                return (false, null, L.T("Помощник режима видеокарты не ответил.",
                    "The graphics mode helper did not respond.",
                    "显卡模式辅助程序未响应。"));
            }

            if (!File.Exists(resultFile))
                return (false, null, L.T("Помощник режима видеокарты не вернул результат.",
                    "The graphics mode helper returned no result.",
                    "显卡模式辅助程序没有返回结果。"));

            var lines = File.ReadAllLines(resultFile);
            if (lines.Length < 2 || lines[0] != "ok")
                return (false, null, lines.Length > 2 && !string.IsNullOrWhiteSpace(lines[2])
                    ? lines[2]
                    : L.T("Команда видеокарты не выполнена.",
                        "The graphics mode command failed.",
                        "显卡模式命令执行失败。"));

            if (lines[1].Length > 0 && int.TryParse(lines[1], out var raw) && raw is >= 0 and <= 2)
                return (true, (GpuMode)raw, null);

            return (false, null, L.T("Помощник режима видеокарты вернул неизвестный режим.",
                "The graphics mode helper returned an unknown mode.",
                "显卡模式辅助程序返回了未知模式。"));
        }
        catch (Exception exception)
        {
            AppLog.Error("Graphics mode helper failed", exception);
            return (false, null, exception.Message);
        }
        finally
        {
            try { File.Delete(resultFile); } catch (IOException) { } catch (UnauthorizedAccessException) { }
        }
    }
}

namespace HonorMagicBookHelper;

internal static class AppLog
{
    private const long MaxFileSize = 1024 * 1024;
    private static readonly object SyncRoot = new();
    private static bool _directoryCreated;

    private const string FileName = "HonorMagicBookHelper.log";

    internal static string FilePath { get; private set; } = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "HonorMagicBookHelper",
        FileName);

    internal static void UseDirectory(string directory)
    {
        lock (SyncRoot)
        {
            FilePath = Path.Combine(directory, FileName);
            _directoryCreated = false;
        }
    }

    internal static void Info(string message) => Write("INFO", message, null);

    internal static void Error(string message, Exception? exception = null)
        => Write("ERROR", message, exception);

    private static void Write(string level, string message, Exception? exception)
    {
        try
        {
            lock (SyncRoot)
            {
                if (!_directoryCreated)
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
                    _directoryCreated = true;
                }

                // An overflowing log moves to .1: when analysing a problem,
                // the previous entries are usually the most interesting ones.
                // A failed rotation must not lose the current entry or overwrite a prior .rotating file.
                TryRotateLog(FilePath, MaxFileSize);

                var details = exception is null ? string.Empty : $" | {exception}";
                var line = $"{DateTime.Now:yyyy-MM-dd HH:mm:ss.fff} [{level}] {message}{details}{Environment.NewLine}";
                // The same log is also written by the privileged task and by the instance
                // started for UAC: FileShare.Read would make the second write fail.
                using var stream = new FileStream(FilePath, FileMode.Append, FileAccess.Write, FileShare.ReadWrite);
                using var writer = new StreamWriter(stream);
                writer.Write(line);
            }
        }
        catch
        {
        }
    }

    internal static void TryRotateLog(string filePath, long maxFileSize)
    {
        var staged = filePath + ".rotating";
        if (File.Exists(staged))
            PromoteStaged(staged, filePath);

        var file = new FileInfo(filePath);
        if (!file.Exists || file.Length <= maxFileSize)
            return;

        // Never overwrite an unarchived .rotating file left by a prior failed rotation.
        if (File.Exists(staged))
            return;

        try
        {
            file.MoveTo(staged, overwrite: false);
        }
        catch (IOException)
        {
            return;
        }
        catch (UnauthorizedAccessException)
        {
            return;
        }

        if (!PromoteStaged(staged, filePath) && !File.Exists(filePath))
        {
            try { File.Move(staged, filePath, overwrite: false); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }

    private static bool PromoteStaged(string staged, string filePath)
    {
        try
        {
            var oldest = new FileInfo(filePath + ".3");
            if (oldest.Exists)
                oldest.Delete();
            for (var index = 2; index >= 1; index--)
            {
                var source = new FileInfo($"{filePath}.{index}");
                if (source.Exists)
                    source.MoveTo($"{filePath}.{index + 1}", overwrite: true);
            }
            File.Move(staged, filePath + ".1", overwrite: true);
            return true;
        }
        catch (IOException)
        {
            return false;
        }
        catch (UnauthorizedAccessException)
        {
            return false;
        }
    }
}

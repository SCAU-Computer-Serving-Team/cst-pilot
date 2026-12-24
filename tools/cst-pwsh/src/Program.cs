using System.Management.Automation;
using System.Text;
using System.Text.RegularExpressions;

namespace CstPwsh;

internal static class Program
{
    internal static int Main(string[] args)
    {
        if (args.Length != 1)
        {
            WriteUsageError("参数错误：仅允许传入单一模式开关（--sandbox、--runbook 或 --shell）。");
            return 2;
        }

        return args[0] switch
        {
            "--sandbox" => SandboxHost.Run(),
            "--runbook" => RunbookHost.Run(),
            "--shell" => ShellHost.Run(),
            _ => RejectUnknownMode(args[0]),
        };
    }

    private static int RejectUnknownMode(string arg)
    {
        WriteUsageError($"不支持的模式参数：{arg}。仅允许 --sandbox、--runbook 或 --shell。");
        return 2;
    }

    private static void WriteUsageError(string message)
    {
        try
        {
            Console.Error.WriteLine(message);
        }
        catch
        {
            // Ignore broken stderr pipe on exit
        }
    }

    internal static void Drain<T>(PSDataCollection<T> stream, Action<T>? consume = null)
    {
        stream.DataAdded += (_, _) =>
        {
            foreach (var record in stream.ReadAll())
            {
                consume?.Invoke(record);
            }
        };
    }

    internal static void DiscardAuxiliaryStreams(PowerShell ps)
    {
        Drain(ps.Streams.Debug);
        Drain(ps.Streams.Progress);
        Drain(ps.Streams.Information);
        Drain(ps.Streams.Verbose);
    }

    internal static string GetBundledModulesRoot()
    {
        var baseDir = StripWindowsVerbatimPrefix(AppContext.BaseDirectory);
        return Path.GetFullPath(Path.Combine(baseDir, "Modules"));
    }

    private static readonly Regex AnsiEscapeRegex = new(
        @"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))",
        RegexOptions.Compiled);

    internal static string StripAnsi(string? text)
    {
        if (string.IsNullOrEmpty(text) || !text.Contains('\x1b'))
        {
            return text ?? string.Empty;
        }
        return AnsiEscapeRegex.Replace(text, string.Empty);
    }

    internal static string StripWindowsVerbatimPrefix(string path)
    {
        if (path.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase))
        {
            return @"\\" + path[8..];
        }
        if (path.StartsWith(@"\\?\", StringComparison.Ordinal))
        {
            return path[4..];
        }
        return path;
    }

    internal static string GetSystem32ModulesRoot()
    {
        var winDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        if (string.IsNullOrWhiteSpace(winDir))
        {
            winDir = Environment.GetEnvironmentVariable("SystemRoot") ?? @"C:\Windows";
        }
        return Path.GetFullPath(Path.Combine(winDir, @"System32\WindowsPowerShell\v1.0\Modules"));
    }

    internal static UTF8Encoding Utf8NoBom { get; } = new(encoderShouldEmitUTF8Identifier: false);
}

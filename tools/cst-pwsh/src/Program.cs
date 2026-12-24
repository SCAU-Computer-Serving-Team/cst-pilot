using System.Diagnostics.CodeAnalysis;
using System.Management.Automation;
using System.Numerics;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

namespace CstPwsh;

internal static class Program
{
    internal static int Main(string[] args)
    {
        PreserveScriptRuntimeApis();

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

    // Retain BCL APIs invoked dynamically by third-party CLI .ps1 shims (e.g. scoop.ps1)
    // and CsWinRT inbox modules (e.g. Appx WinRT.Projections) under TrimMode=partial.
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(File))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Directory))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Path))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(FileInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(DirectoryInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(StreamReader))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(StreamWriter))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Environment))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Encoding))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(UTF8Encoding))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Convert))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Uri))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Vector2))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Vector3))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Vector4))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Matrix3x2))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Matrix4x4))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Plane))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Quaternion))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Type))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Assembly))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MemberInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MethodBase))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MethodInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(ConstructorInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(FieldInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(PropertyInfo))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(CustomAttributeExtensions))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Marshal))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(MemoryMarshal))]
    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(Unsafe))]
    private static void PreserveScriptRuntimeApis() { }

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

    internal static string GetWindowsRoot()
    {
        var winDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        if (string.IsNullOrWhiteSpace(winDir))
        {
            winDir = Environment.GetEnvironmentVariable("SystemRoot") ?? @"C:\Windows";
        }
        return Path.GetFullPath(winDir);
    }

    internal static string GetSystem32ModulesRoot() =>
        Path.GetFullPath(Path.Combine(GetWindowsRoot(), @"System32\WindowsPowerShell\v1.0\Modules"));

    internal static UTF8Encoding Utf8NoBom { get; } = new(encoderShouldEmitUTF8Identifier: false);
}

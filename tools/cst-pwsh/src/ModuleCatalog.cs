using System.Collections.Concurrent;
using System.Diagnostics.CodeAnalysis;
using System.Management.Automation.Language;
using System.Text;

namespace CstPwsh;

/// <summary>
/// Static System32 WindowsPowerShell module export catalog used by --runbook and --shell
/// CommandNotFoundAction. Avoids full-text substring scans and rejects reparse points.
/// </summary>
[DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicMethods)]
public static class ModuleCatalog
{
    private const long MaxManifestBytes = 512 * 1024;

    private static readonly Lazy<CatalogSnapshot> Snapshot = new(BuildSnapshot, LazyThreadSafetyMode.ExecutionAndPublication);
    private static readonly ConcurrentDictionary<string, byte> NegativeCache = new(StringComparer.OrdinalIgnoreCase);

    private static readonly HashSet<string> SkippedCompatModules = new(StringComparer.OrdinalIgnoreCase)
    {
        "PSScheduledJob",
        "BestPractices",
        "UpdateServices",
        "Microsoft.PowerShell.Core",
        "Microsoft.PowerShell.Diagnostics",
        "Microsoft.PowerShell.Host",
        "Microsoft.PowerShell.Management",
        "Microsoft.PowerShell.Security",
        "Microsoft.PowerShell.Utility",
        "CimCmdlets",
        "PSReadLine",
        "PSDiagnostics",
        "ISE",
        "PSWorkflow",
        "PSWorkflowUtility",
        "ODataUtils",
    };

    /// <summary>
    /// Resolves a missing command or alias name to a verified non-reparse-point System32 .psd1/.psm1 path.
    /// Returns null if not found or untrusted.
    /// </summary>
    public static string? ResolveCommandModule(string? rawCommandName)
    {
        if (string.IsNullOrWhiteSpace(rawCommandName))
        {
            return null;
        }

        var key = rawCommandName.Trim();
        if (NegativeCache.ContainsKey(key))
        {
            return null;
        }

        var snap = Snapshot.Value;
        if (snap.CommandToManifestPath.TryGetValue(key, out var manifestPath))
        {
            return IsTrustedFile(manifestPath) ? manifestPath : null;
        }

        // Handle explicit ModuleName\CommandName format
        var slashIdx = key.IndexOf('\\');
        if (slashIdx > 0 && slashIdx < key.Length - 1)
        {
            var modPart = key[..slashIdx];
            if (snap.ModuleToManifestPath.TryGetValue(modPart, out var explicitPath))
            {
                return IsTrustedFile(explicitPath) ? explicitPath : null;
            }
        }

        NegativeCache.TryAdd(key, 0);
        return null;
    }

    internal static bool IsNotReparsePointDir(string path)
    {
        try
        {
            for (var dir = new DirectoryInfo(path); dir is not null; dir = dir.Parent)
            {
                if (!dir.Exists || (dir.Attributes & FileAttributes.ReparsePoint) != 0)
                {
                    return false;
                }
            }
            return true;
        }
        catch
        {
            return false;
        }
    }

    internal static bool IsTrustedFile(string path)
    {
        try
        {
            var info = new FileInfo(path);
            return info.Exists && (info.Attributes & FileAttributes.ReparsePoint) == 0 &&
                info.DirectoryName is { } parent && IsNotReparsePointDir(parent);
        }
        catch
        {
            return false;
        }
    }

    internal static string? ResolveModuleEntryFile(string modulesRoot, string moduleName)
    {
        if (!IsSafeModuleName(moduleName))
        {
            return null;
        }
        if (!IsNotReparsePointDir(modulesRoot))
        {
            return null;
        }

        var modDir = Path.Combine(modulesRoot, moduleName);
        if (!IsNotReparsePointDir(modDir))
        {
            return null;
        }

        var candidateDirs = new List<string> { modDir };
        var versionDirs = new List<(Version Ver, string Dir)>();
        try
        {
            foreach (var sub in Directory.EnumerateDirectories(modDir))
            {
                var name = Path.GetFileName(sub);
                if (IsNumericVersionDir(name, out var ver) && IsNotReparsePointDir(sub))
                {
                    versionDirs.Add((ver, sub));
                }
            }
        }
        catch
        {
            return null;
        }

        versionDirs.Sort((a, b) => b.Ver.CompareTo(a.Ver));
        foreach (var (_, dir) in versionDirs)
        {
            candidateDirs.Add(dir);
        }

        foreach (var dir in candidateDirs)
        {
            foreach (var ext in new[] { ".psd1", ".psm1" })
            {
                var candidate = Path.Combine(dir, moduleName + ext);
                if (IsTrustedFile(candidate))
                {
                    return Path.GetFullPath(candidate);
                }
            }
        }

        return null;
    }

    private static CatalogSnapshot BuildSnapshot()
    {
        var cmdMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var modMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

        var sysRoot = Program.GetSystem32ModulesRoot();
        if (!IsNotReparsePointDir(sysRoot))
        {
            return new CatalogSnapshot(cmdMap, modMap);
        }

        List<string> moduleDirs;
        try
        {
            moduleDirs = Directory.EnumerateDirectories(sysRoot)
                .OrderBy(static d => Path.GetFileName(d), StringComparer.OrdinalIgnoreCase)
                .ToList();
        }
        catch
        {
            return new CatalogSnapshot(cmdMap, modMap);
        }

        foreach (var modDir in moduleDirs)
        {
            var modName = Path.GetFileName(modDir);
            if (!IsSafeModuleName(modName) || SkippedCompatModules.Contains(modName))
            {
                continue;
            }
            if (!IsNotReparsePointDir(modDir))
            {
                continue;
            }

            var entryFile = ResolveModuleEntryFile(sysRoot, modName);
            if (entryFile is null)
            {
                continue;
            }

            modMap[modName] = entryFile;

            if (!entryFile.EndsWith(".psd1", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var exports = ParseManifestExports(entryFile);
            foreach (var exportName in exports)
            {
                if (string.IsNullOrWhiteSpace(exportName) || exportName.Contains('*'))
                {
                    continue;
                }
                cmdMap.TryAdd(exportName, entryFile);
                cmdMap[$"{modName}\\{exportName}"] = entryFile;
            }
        }

        if (cmdMap.TryGetValue("Test-NetConnection", out var netPath))
        {
            cmdMap.TryAdd("tnc", netPath);
        }

        return new CatalogSnapshot(cmdMap, modMap);
    }

    private static List<string> ParseManifestExports(string psd1Path)
    {
        var results = new List<string>();
        try
        {
            var info = new FileInfo(psd1Path);
            if (!info.Exists || info.Length > MaxManifestBytes || (info.Attributes & FileAttributes.ReparsePoint) != 0)
            {
                return results;
            }

            var content = File.ReadAllText(psd1Path, Encoding.UTF8);
            var ast = Parser.ParseInput(content, out _, out var errors);
            if (errors is { Length: > 0 })
            {
                return results;
            }

            var hashtables = ast.FindAll(static n => n is HashtableAst, searchNestedScriptBlocks: false);
            var rootTable = hashtables.OfType<HashtableAst>().FirstOrDefault();
            if (rootTable is null)
            {
                return results;
            }

            foreach (var pair in rootTable.KeyValuePairs)
            {
                if (pair.Item1 is not StringConstantExpressionAst keyAst)
                {
                    continue;
                }
                var key = keyAst.Value;
                if (!key.Equals("CmdletsToExport", StringComparison.OrdinalIgnoreCase) &&
                    !key.Equals("FunctionsToExport", StringComparison.OrdinalIgnoreCase) &&
                    !key.Equals("AliasesToExport", StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }

                foreach (var strAst in pair.Item2.FindAll(static n => n is StringConstantExpressionAst, searchNestedScriptBlocks: false).OfType<StringConstantExpressionAst>())
                {
                    var val = strAst.Value.Trim();
                    if (!string.IsNullOrEmpty(val) && val != "*")
                    {
                        results.Add(val);
                    }
                }
            }
        }
        catch
        {
            // Ignore malformed third-party or inbox manifests
        }

        return results;
    }

    internal static bool IsSafeModuleName(string name)
    {
        if (string.IsNullOrEmpty(name) || name.Length > 128 || name.EndsWith('.'))
        {
            return false;
        }
        foreach (var ch in name)
        {
            var ok = (ch >= 'a' && ch <= 'z')
                || (ch >= 'A' && ch <= 'Z')
                || (ch >= '0' && ch <= '9')
                || ch is '.' or '_' or '-';
            if (!ok)
            {
                return false;
            }
        }
        return true;
    }

    private static bool IsNumericVersionDir(string name, out Version version)
    {
        version = new Version(0, 0);
        var parts = name.Split('.');
        if (parts.Length < 2 || parts.Length > 4)
        {
            return false;
        }
        foreach (var p in parts)
        {
            if (p.Length == 0 || !p.All(char.IsAsciiDigit))
            {
                return false;
            }
        }
        return Version.TryParse(name, out version!);
    }

    private sealed record CatalogSnapshot(
        Dictionary<string, string> CommandToManifestPath,
        Dictionary<string, string> ModuleToManifestPath);
}

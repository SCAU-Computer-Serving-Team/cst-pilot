using System.Collections;
using System.Diagnostics;
using System.Management.Automation;
using System.Management.Automation.Runspaces;
using System.Text;
using System.Text.Json;
using Microsoft.PowerShell;

namespace CstPwsh;

internal static class SandboxHost
{
    public static int Run()
    {
        // 1. Isolate protocol stdout before any PowerShell module or native DLL can write to Console.Out
        Console.InputEncoding = Program.Utf8NoBom;
        Console.OutputEncoding = Program.Utf8NoBom;
        using var protoOut = Console.OpenStandardOutput();
        Console.SetOut(TextWriter.Null);

        try
        {
            var swInit = Stopwatch.StartNew();
            var rules = SandboxRules.LoadEmbedded();

            var bundledModules = Program.GetBundledModulesRoot();
            var sysModulesRoot = Program.GetSystem32ModulesRoot();
            if (!ModuleCatalog.IsNotReparsePointDir(bundledModules))
            {
                throw new InvalidOperationException("内置模块目录不可用。");
            }
            if (!ModuleCatalog.IsNotReparsePointDir(sysModulesRoot))
            {
                throw new InvalidOperationException("系统模块根目录不可用。");
            }

            // Restrict PSModulePath strictly to verified bundled + System32 roots
            var lockedModulePath = $"{bundledModules};{sysModulesRoot}";
            Environment.SetEnvironmentVariable("PSModulePath", lockedModulePath, EnvironmentVariableTarget.Process);

            // 2. Create restricted Runspace with CreateDefault2() + RemoteSigned, preload fast modules BEFORE removing providers
            var iss = InitialSessionState.CreateDefault2();
            iss.ExecutionPolicy = ExecutionPolicy.RemoteSigned;

            // Load bundled core manifests (Diagnostics, Host, Security, CimCmdlets) so PS 7 versions win
            foreach (var mod in rules.Config.BundledCoreModules)
            {
                var bundledPath = ModuleCatalog.ResolveModuleEntryFile(bundledModules, mod);
                if (bundledPath is not null)
                {
                    iss.ImportPSModule([bundledPath]);
                }
            }

            // Preload System32 fast modules (skip CimCmdlets because bundled PS 7 CimCmdlets is already loaded above)
            foreach (var fast in rules.Config.FastModules)
            {
                if (fast.Equals("CimCmdlets", StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                var sysPath = ModuleCatalog.ResolveModuleEntryFile(sysModulesRoot, fast);
                if (sysPath is not null)
                {
                    iss.ImportPSModule([sysPath]);
                }
            }

            // Remove FileSystem and WSMan providers permanently
            iss.Providers.Remove("FileSystem", null);
            iss.Providers.Remove("WSMan", null);

            // Lock PSModuleAutoLoadingPreference = None as Constant
            iss.Variables.Add(new SessionStateVariableEntry(
                "PSModuleAutoLoadingPreference",
                "None",
                "Disable automatic module loading",
                ScopedItemOptions.Constant));

            using var rs = RunspaceFactory.CreateRunspace(iss);
            rs.Open();

            if (rs.SessionStateProxy.LanguageMode != PSLanguageMode.FullLanguage)
            {
                Protocol.WriteInitErrorFrame(protoOut, $"ConstrainedLanguage forced by system policy ({rs.SessionStateProxy.LanguageMode})");
                return 1;
            }

            var worker = new SandboxSession(rs, rules, bundledModules, sysModulesRoot, lockedModulePath);
            worker.Initialize();

            swInit.Stop();
            Protocol.WriteReadyFrame(protoOut, new ReadyFrame
            {
                Type = "ready",
                ProtocolVersion = Protocol.ProtocolVersion,
                InitMs = swInit.ElapsedMilliseconds,
                Pid = Environment.ProcessId,
                LangMode = rs.SessionStateProxy.LanguageMode.ToString(),
                LoadedModules = worker.GetLoadedModulesSnapshot(),
                VisibleCommands = worker.VisibleCommandsCount,
                HiddenCommands = worker.HiddenCommandsCount,
            });

            // 3. Main NDJSON request loop
            string? line;
            while ((line = Console.In.ReadLine()) is not null)
            {
                if (string.IsNullOrWhiteSpace(line))
                {
                    continue;
                }

                QueryRequestFrame? req;
                try
                {
                    req = JsonSerializer.Deserialize(line, Protocol.Json.QueryRequestFrame);
                }
                catch
                {
                    continue;
                }
                if (req is null)
                {
                    continue;
                }
                if (string.Equals(req.Type, "exit", StringComparison.OrdinalIgnoreCase))
                {
                    break;
                }

                var resp = worker.ExecuteQuery(req);
                Protocol.WriteQueryResponseFrame(protoOut, resp);
            }

            return 0;
        }
        catch (Exception ex)
        {
            Protocol.WriteInitErrorFrame(protoOut, ex.Message);
            return 1;
        }
    }

    private sealed class SandboxSession
    {
        private readonly Runspace _rs;
        private readonly SandboxRules _rules;
        private readonly string _bundledModules;
        private readonly string _sysModulesRoot;
        private readonly string _lockedModulePath;

        private CommandInfo _hImportModule = null!;
        private CommandInfo _hGetCommand = null!;
        private CommandInfo _hGetModule = null!;
        private CommandInfo _hGetVariable = null!;
        private CommandInfo _hRemoveVariable = null!;
        private CommandInfo _hGetChildItem = null!;
        private CommandInfo _hRemoveItem = null!;
        private CommandInfo _hGetProvider = null!;
        private CommandInfo _hOutString = null!;

        private readonly HashSet<string> _baselineVars = new(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, object?> _baselineValues = new(StringComparer.OrdinalIgnoreCase);
        private readonly HashSet<string> _baselineFunctions = new(StringComparer.OrdinalIgnoreCase);
        private readonly HashSet<string> _baselineAliases = new(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, string> _baselineEnv = new(StringComparer.OrdinalIgnoreCase);

        private readonly HashSet<string> _loadedModules = new(StringComparer.OrdinalIgnoreCase);
        private readonly HashSet<string> _knownCommandNames = new(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, CommandInfo> _visibleCommandInfo = new(StringComparer.OrdinalIgnoreCase);

        private bool _runspaceHealthy;

        public int VisibleCommandsCount { get; private set; }
        public int HiddenCommandsCount { get; private set; }

        public SandboxSession(
            Runspace rs,
            SandboxRules rules,
            string bundledModules,
            string sysModulesRoot,
            string lockedModulePath)
        {
            _rs = rs;
            _rules = rules;
            _bundledModules = bundledModules;
            _sysModulesRoot = sysModulesRoot;
            _lockedModulePath = lockedModulePath;
        }

        public void Initialize()
        {
            // Capture trusted management CommandInfo handles BEFORE first LockRunspace
            _hImportModule = CaptureHandle(@"Microsoft.PowerShell.Core\Import-Module");
            _hGetCommand = CaptureHandle(@"Microsoft.PowerShell.Core\Get-Command");
            _hGetModule = CaptureHandle(@"Microsoft.PowerShell.Core\Get-Module");
            _hGetVariable = CaptureHandle(@"Microsoft.PowerShell.Utility\Get-Variable");
            _hRemoveVariable = CaptureHandle(@"Microsoft.PowerShell.Utility\Remove-Variable");
            _hGetChildItem = CaptureHandle(@"Microsoft.PowerShell.Management\Get-ChildItem");
            _hRemoveItem = CaptureHandle(@"Microsoft.PowerShell.Management\Remove-Item");
            _hGetProvider = CaptureHandle(@"Microsoft.PowerShell.Management\Get-PSProvider");
            _hOutString = CaptureHandle(@"Microsoft.PowerShell.Utility\Out-String");

            // Record actual loaded modules (never trust a static guess)
            _loadedModules.Add("Microsoft.PowerShell.Core");
            foreach (var obj in InvokeHandle(_hGetModule, new Dictionary<string, object?>()))
            {
                if (obj.BaseObject is PSModuleInfo mi && !string.IsNullOrEmpty(mi.Name))
                {
                    _loadedModules.Add(mi.Name);
                }
            }
            foreach (var required in _rules.Config.RequiredCoreModules)
            {
                if (!_loadedModules.Contains(required))
                {
                    throw new InvalidOperationException($"受限运行空间缺少必需核心模块：{required}。");
                }
            }

            // Set consistent initial preferences BEFORE baseline snapshot so turn 1 == post-reset turns
            PSStyle.Instance.OutputRendering = OutputRendering.PlainText;
            _rs.SessionStateProxy.SetVariable("ErrorActionPreference", "Continue");
            _rs.SessionStateProxy.SetVariable("WarningPreference", "Continue");
            _rs.SessionStateProxy.SetVariable("FormatEnumerationLimit", 16);

            // Snapshot clean baseline (globals, preferences, functions, aliases, process env)
            foreach (var obj in InvokeHandle(_hGetVariable, new Dictionary<string, object?> { ["Scope"] = "Global" }))
            {
                if (obj.BaseObject is PSVariable v)
                {
                    _baselineVars.Add(v.Name);
                    if ((v.Options & (ScopedItemOptions.Constant | ScopedItemOptions.ReadOnly)) == 0 &&
                        !v.Name.Equals("PSDefaultParameterValues", StringComparison.OrdinalIgnoreCase) &&
                        !v.Name.Equals("Error", StringComparison.OrdinalIgnoreCase))
                    {
                        _baselineValues[v.Name] = v.Value;
                    }
                }
            }

            foreach (var obj in InvokeHandle(_hGetChildItem, new Dictionary<string, object?>
            {
                ["Path"] = @"Function:\",
                ["ErrorAction"] = "SilentlyContinue",
            }))
            {
                var name = obj.Properties["Name"]?.Value?.ToString();
                if (!string.IsNullOrEmpty(name))
                {
                    _baselineFunctions.Add(name);
                }
            }

            foreach (var obj in InvokeHandle(_hGetChildItem, new Dictionary<string, object?>
            {
                ["Path"] = @"Alias:\",
                ["ErrorAction"] = "SilentlyContinue",
            }))
            {
                var name = obj.Properties["Name"]?.Value?.ToString();
                if (!string.IsNullOrEmpty(name))
                {
                    _baselineAliases.Add(name);
                }
            }

            foreach (DictionaryEntry entry in Environment.GetEnvironmentVariables(EnvironmentVariableTarget.Process))
            {
                var k = entry.Key?.ToString();
                if (!string.IsNullOrEmpty(k))
                {
                    _baselineEnv[k] = entry.Value?.ToString() ?? string.Empty;
                }
            }

            LockRunspace();
        }

        public List<string> GetLoadedModulesSnapshot() =>
            _loadedModules.OrderBy(static m => m, StringComparer.OrdinalIgnoreCase).ToList();

        public QueryResponseFrame ExecuteQuery(QueryRequestFrame req)
        {
            var sw = Stopwatch.StartNew();
            var ok = true;
            var blocked = false;
            var rule = string.Empty;
            var outText = string.Empty;
            var errText = string.Empty;
            var newlyLoaded = new List<string>();
            var enteredRunspace = false;

            try
            {
                var code = req.Code ?? string.Empty;
                var offline = req.Offline;
                var needModules = req.NeedModules ?? [];
                var pendingImport = needModules.Count > 0;

                // Pass 1: Pre-import AST check
                var preCheck = _rules.ValidateScript(
                    code,
                    offline,
                    finalPass: !pendingImport,
                    _knownCommandNames,
                    _visibleCommandInfo);

                if (!preCheck.Ok)
                {
                    ok = false;
                    blocked = true;
                    rule = preCheck.Rule;
                    errText = preCheck.Reason;
                }
                else
                {
                    enteredRunspace = true;
                    foreach (var modName in needModules)
                    {
                        if (ImportTrustedSystem32Module(modName))
                        {
                            newlyLoaded.Add(modName);
                        }
                    }

                    // Pass 2: Post-import AST recheck against actual bound CommandInfo & DNS pinning
                    var postCheck = pendingImport
                        ? _rules.ValidateScript(code, offline, finalPass: true, _knownCommandNames, _visibleCommandInfo)
                        : preCheck;

                    if (!postCheck.Ok)
                    {
                        ok = false;
                        blocked = true;
                        rule = postCheck.Rule;
                        errText = postCheck.Reason;
                    }
                    else
                    {
                        ExecuteInConstrainedRunspace(postCheck.Code, out ok, out outText, out errText);
                    }
                }
            }
            catch (Exception ex)
            {
                ok = false;
                errText = ex.Message;
            }
            finally
            {
                if (!_runspaceHealthy)
                {
                    throw new InvalidOperationException("受限运行空间上锁失败，终止工作进程。");
                }
                if (enteredRunspace)
                {
                    CleanupRunspace();
                }
            }

            sw.Stop();
            return new QueryResponseFrame
            {
                Id = req.Id,
                Ok = ok,
                Blocked = blocked,
                Rule = rule,
                Ms = sw.ElapsedMilliseconds,
                Loaded = newlyLoaded,
                Stdout = outText,
                Stderr = errText,
            };
        }

        private void ExecuteInConstrainedRunspace(string boundCode, out bool ok, out string outText, out string errText)
        {
            using var ps = PowerShell.Create();
            ps.Runspace = _rs;
            ps.AddScript(boundCode, useLocalScope: true)
              .AddCommand(_hOutString)
              .AddParameter("Width", 240)
              .AddParameter("Stream", true);

            var sbOut = new StringBuilder();
            var approxUtf8Bytes = 0;
            var oversize = false;
            var warnings = new StringBuilder();
            var errors = new StringBuilder();
            var firstLine = true;

            void AppendLine(StringBuilder buffer, string line)
            {
                if (oversize)
                {
                    return;
                }
                var separator = buffer == sbOut ? !firstLine : buffer.Length > 0;
                var addBytes = Program.Utf8NoBom.GetByteCount(line) + (separator ? 1 : 0);
                if (addBytes > Protocol.MaxFrameLineBytes - approxUtf8Bytes)
                {
                    oversize = true;
                    return;
                }
                if (separator)
                {
                    buffer.Append('\n');
                }
                buffer.Append(line);
                approxUtf8Bytes += addBytes;
            }

            // Drain every collection as records arrive, including after the shared limit.
            using var outputCollection = new PSDataCollection<PSObject>();
            Program.Drain(outputCollection, item =>
            {
                if (!oversize)
                {
                    AppendLine(sbOut, item.ToString() ?? string.Empty);
                    firstLine = false;
                }
            });
            Program.Drain(ps.Streams.Warning, warning =>
            {
                if (!oversize) AppendLine(warnings, $"WARNING: {warning.Message}");
            });
            Program.Drain(ps.Streams.Error, error =>
            {
                if (!oversize) AppendLine(errors, error.ToString());
            });
            Program.DiscardAuxiliaryStreams(ps);

            ps.Invoke<PSObject, PSObject>(null, outputCollection, settings: null);

            if (oversize)
            {
                ok = false;
                outText = string.Empty;
                errText = Protocol.OversizeErrorMessage;
                return;
            }

            outText = Program.StripAnsi(sbOut.ToString()).TrimEnd();
            var separator = warnings.Length > 0 && errors.Length > 0 ? "\n" : string.Empty;
            errText = Program.StripAnsi($"{warnings}{separator}{errors}").TrimEnd();
            ok = errors.Length == 0 || outText.Length != 0;
        }

        private bool ImportTrustedSystem32Module(string moduleName)
        {
            if (string.IsNullOrWhiteSpace(moduleName) ||
                _loadedModules.Contains(moduleName) ||
                _rules.DeniedModules.Contains(moduleName))
            {
                return false;
            }

            var trustedPath = ModuleCatalog.ResolveModuleEntryFile(_sysModulesRoot, moduleName);
            if (trustedPath is null)
            {
                return false;
            }

            // Restrict PSModulePath solely to System32 during on-demand import so Import-Module
            // resolves exclusively from the verified directory even with FileSystem provider removed.
            Environment.SetEnvironmentVariable("PSModulePath", _sysModulesRoot, EnvironmentVariableTarget.Process);
            _rs.SessionStateProxy.LanguageMode = PSLanguageMode.FullLanguage;
            try
            {
                var imported = InvokeHandle(_hImportModule, new Dictionary<string, object?>
                {
                    ["Name"] = trustedPath,
                    ["Global"] = true,
                    ["SkipEditionCheck"] = true,
                    ["PassThru"] = true,
                    ["ErrorAction"] = "Stop",
                });

                // Verify the actually loaded module identity matches our pre-verified System32 path
                // (or a Windows GAC assembly whose ModuleBase is that System32 module folder, e.g. SecureBoot/TPM).
                var loadedModuleInfo = imported.Select(static o => o.BaseObject).OfType<PSModuleInfo>().FirstOrDefault();
                if (loadedModuleInfo is null || string.IsNullOrEmpty(loadedModuleInfo.Path))
                {
                    throw new InvalidOperationException($"模块 {moduleName} 导入未返回有效路径。");
                }
                var actualFull = Path.GetFullPath(loadedModuleInfo.Path);
                var expectedDir = Path.GetFullPath(Path.GetDirectoryName(trustedPath) ?? _sysModulesRoot);
                var actualModuleBase = string.IsNullOrEmpty(loadedModuleInfo.ModuleBase)
                    ? string.Empty
                    : Path.GetFullPath(loadedModuleInfo.ModuleBase);
                var gacRoot = Path.GetFullPath(Path.Combine(Program.GetWindowsRoot(), @"Microsoft.NET\assembly"))
                    .TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
                var inExpectedDir = string.Equals(
                    Path.GetDirectoryName(actualFull),
                    expectedDir,
                    StringComparison.OrdinalIgnoreCase);
                var inWindowsGac = string.Equals(actualModuleBase, expectedDir, StringComparison.OrdinalIgnoreCase)
                    && actualFull.StartsWith(gacRoot, StringComparison.OrdinalIgnoreCase)
                    && actualFull.EndsWith(".dll", StringComparison.OrdinalIgnoreCase);
                if (!loadedModuleInfo.Name.Equals(moduleName, StringComparison.OrdinalIgnoreCase) ||
                    (!inExpectedDir && !inWindowsGac) ||
                    !ModuleCatalog.IsTrustedFile(actualFull))
                {
                    throw new InvalidOperationException($"模块 {moduleName} 实际加载路径异常：{actualFull}。");
                }

                // Snapshot newly imported functions & aliases into baseline so cleanup preserves them
                foreach (var obj in InvokeHandle(_hGetChildItem, new Dictionary<string, object?>
                {
                    ["Path"] = @"Function:\",
                    ["ErrorAction"] = "SilentlyContinue",
                }))
                {
                    var name = obj.Properties["Name"]?.Value?.ToString();
                    if (!string.IsNullOrEmpty(name))
                    {
                        _baselineFunctions.Add(name);
                    }
                }
                foreach (var obj in InvokeHandle(_hGetChildItem, new Dictionary<string, object?>
                {
                    ["Path"] = @"Alias:\",
                    ["ErrorAction"] = "SilentlyContinue",
                }))
                {
                    var name = obj.Properties["Name"]?.Value?.ToString();
                    if (!string.IsNullOrEmpty(name))
                    {
                        _baselineAliases.Add(name);
                    }
                }

                _loadedModules.Add(moduleName);
                return true;
            }
            finally
            {
                Environment.SetEnvironmentVariable("PSModulePath", _lockedModulePath, EnvironmentVariableTarget.Process);
                LockRunspace();
            }
        }

        private void LockRunspace()
        {
            _runspaceHealthy = false;
            try
            {
                foreach (var obj in InvokeHandle(_hGetProvider, new Dictionary<string, object?>()))
                {
                    var pName = obj.Properties["Name"]?.Value?.ToString();
                    if (string.Equals(pName, "FileSystem", StringComparison.OrdinalIgnoreCase) ||
                        string.Equals(pName, "WSMan", StringComparison.OrdinalIgnoreCase))
                    {
                        throw new InvalidOperationException("受限运行空间仍包含禁用的提供程序。");
                    }
                }

                _visibleCommandInfo.Clear();
                var allCmds = InvokeHandle(_hGetCommand, new Dictionary<string, object?>
                {
                    ["CommandType"] = new[] { "Cmdlet", "Function", "Filter", "Alias" },
                    ["All"] = true,
                    ["ListImported"] = true,
                    ["ErrorAction"] = "SilentlyContinue",
                });

                var vis = 0;
                var hid = 0;
                foreach (var obj in allCmds)
                {
                    if (obj.BaseObject is not CommandInfo c)
                    {
                        continue;
                    }
                    if (!string.IsNullOrEmpty(c.Name))
                    {
                        _knownCommandNames.Add(c.Name);
                    }

                    if (_rules.IsCommandAllowed(c))
                    {
                        var info = c is AliasInfo alias && alias.ResolvedCommand is not null
                            ? alias.ResolvedCommand
                            : c;
                        _visibleCommandInfo.TryAdd(c.Name, info);
                        if (!string.IsNullOrEmpty(c.ModuleName))
                        {
                            _visibleCommandInfo[$"{c.ModuleName}\\{c.Name}"] = info;
                        }
                        vis++;
                    }
                    else
                    {
                        c.Visibility = SessionStateEntryVisibility.Private;
                        hid++;
                    }
                }

                VisibleCommandsCount = vis;
                HiddenCommandsCount = hid;
                _rs.SessionStateProxy.Applications.Clear();
                _rs.SessionStateProxy.Scripts.Clear();
                _runspaceHealthy = true;
            }
            finally
            {
                _rs.SessionStateProxy.LanguageMode = PSLanguageMode.ConstrainedLanguage;
            }
        }

        private void CleanupRunspace()
        {
            // Never elevate LanguageMode during cleanup while previous turn state is present.
            _rs.SessionStateProxy.SetVariable("PSDefaultParameterValues", new DefaultParameterDictionary());
            foreach (var (key, val) in _baselineValues)
            {
                if (!ReferenceEquals(_rs.SessionStateProxy.GetVariable(key), val))
                {
                    _rs.SessionStateProxy.SetVariable(key, val);
                }
            }

            try
            {
                // 1. Remove added global variables
                var curVars = InvokeHandle(_hGetVariable, new Dictionary<string, object?>
                {
                    ["Scope"] = "Global",
                    ["ErrorAction"] = "SilentlyContinue",
                });
                foreach (var obj in curVars)
                {
                    if (obj.BaseObject is PSVariable v && !_baselineVars.Contains(v.Name))
                    {
                        InvokeHandle(_hRemoveVariable, new Dictionary<string, object?>
                        {
                            ["Name"] = WildcardPattern.Escape(v.Name),
                            ["Scope"] = "Global",
                            ["Force"] = true,
                            ["ErrorAction"] = "Stop",
                        });
                    }
                }

                // 2. Remove added functions
                var curFuncs = InvokeHandle(_hGetChildItem, new Dictionary<string, object?>
                {
                    ["Path"] = @"Function:\",
                    ["ErrorAction"] = "SilentlyContinue",
                });
                foreach (var obj in curFuncs)
                {
                    var fname = obj.Properties["Name"]?.Value?.ToString();
                    if (!string.IsNullOrEmpty(fname) && !_baselineFunctions.Contains(fname))
                    {
                        InvokeHandle(_hRemoveItem, new Dictionary<string, object?>
                        {
                            ["LiteralPath"] = $@"Function:\{fname}",
                            ["Force"] = true,
                            ["ErrorAction"] = "Stop",
                        });
                    }
                }

                // 3. Remove added aliases
                var curAliases = InvokeHandle(_hGetChildItem, new Dictionary<string, object?>
                {
                    ["Path"] = @"Alias:\",
                    ["ErrorAction"] = "SilentlyContinue",
                });
                foreach (var obj in curAliases)
                {
                    var aname = obj.Properties["Name"]?.Value?.ToString();
                    if (!string.IsNullOrEmpty(aname) && !_baselineAliases.Contains(aname))
                    {
                        InvokeHandle(_hRemoveItem, new Dictionary<string, object?>
                        {
                            ["LiteralPath"] = $@"Alias:\{aname}",
                            ["Force"] = true,
                            ["ErrorAction"] = "Stop",
                        });
                    }
                }

                // 4. Clear $Error buffer
                if (_rs.SessionStateProxy.GetVariable("Error") is IList errList)
                {
                    errList.Clear();
                }

                // 5. Restore exact process environment baseline (including locked PSModulePath)
                var currentEnv = Environment.GetEnvironmentVariables(EnvironmentVariableTarget.Process);
                var toRemove = new List<string>();
                foreach (DictionaryEntry entry in currentEnv)
                {
                    var k = entry.Key?.ToString();
                    if (!string.IsNullOrEmpty(k) && !_baselineEnv.ContainsKey(k))
                    {
                        toRemove.Add(k);
                    }
                }
                foreach (var k in toRemove)
                {
                    Environment.SetEnvironmentVariable(k, null, EnvironmentVariableTarget.Process);
                }
                foreach (var (k, v) in _baselineEnv)
                {
                    Environment.SetEnvironmentVariable(k, v, EnvironmentVariableTarget.Process);
                }
                Environment.SetEnvironmentVariable("PSModulePath", _lockedModulePath, EnvironmentVariableTarget.Process);
            }
            catch (Exception ex)
            {
                // Cleanup failure invalidates worker; throw to terminate process cleanly
                throw new InvalidOperationException($"受限运行空间复位失败：{ex.Message}", ex);
            }
            finally
            {
                _rs.SessionStateProxy.LanguageMode = PSLanguageMode.ConstrainedLanguage;
            }
        }

        private CommandInfo CaptureHandle(string qualifiedName)
        {
            using var ps = PowerShell.Create();
            ps.Runspace = _rs;
            var res = ps.AddScript($"Get-Command -Name '{qualifiedName}' -ErrorAction Stop", useLocalScope: true).Invoke();
            if (res.Count == 0 || res[0].BaseObject is not CommandInfo cmd)
            {
                throw new InvalidOperationException($"无法捕获受信任管理命令句柄：{qualifiedName}。");
            }
            return cmd;
        }

        private IReadOnlyCollection<PSObject> InvokeHandle(CommandInfo handle, Dictionary<string, object?> parameters)
        {
            var prevVis = handle.Visibility;
            handle.Visibility = SessionStateEntryVisibility.Public;
            using var ps = PowerShell.Create();
            ps.Runspace = _rs;
            try
            {
                ps.AddCommand(handle);
                foreach (var (key, val) in parameters)
                {
                    ps.AddParameter(key, val);
                }
                var output = ps.Invoke();
                if (ps.HadErrors)
                {
                    throw new InvalidOperationException(ps.Streams.Error[0].ToString());
                }
                return output;
            }
            finally
            {
                handle.Visibility = prevVis;
            }
        }
    }
}

using System.Management.Automation;
using System.Management.Automation.Language;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace CstPwsh;

internal sealed class AstCheckResult
{
    public bool Ok { get; init; }
    public string Rule { get; init; } = string.Empty;
    public string Reason { get; init; } = string.Empty;
    public string Code { get; init; } = string.Empty;

    public static AstCheckResult Pass(string code) => new() { Ok = true, Code = code };
    public static AstCheckResult Block(string rule, string reason) => new() { Ok = false, Rule = rule, Reason = reason };
}

internal sealed class SandboxRules
{
    public RulesConfig Config { get; }
    public HashSet<string> AllowedNonGet { get; }
    public HashSet<string> DeniedModules { get; }
    public HashSet<string> DeniedGet { get; }
    public HashSet<string> DynamicOrExternalDeny { get; }
    public HashSet<string> RemoteParamDeny { get; }
    public Dictionary<string, string> BuiltinAliasMap { get; }
    public Regex DeniedWmiClassRegex { get; }

    private static readonly Regex ScriptBlockTypeRegex = new(@"(^|\.)scriptblock$", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex GlobalScriptPrefixRegex = new(@"^(global|script):", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex LocalPrivatePrefixRegex = new(@"^(local|private):", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex PsDefaultParamVarRegex = new(@"^(?:(?:local|global|script|private):)?PSDefaultParameterValues$", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex AllowedDefaultParamKeyRegex = new(@"^[^:]+:(Verbose|Debug|ErrorAction|WarningAction|InformationAction)$", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex BitLockerCmdRegex = new(@"^[A-Za-z]+-BitLocker", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex ValidWmiIdentifierRegex = new(@"^[A-Za-z_][A-Za-z0-9_]*$", RegexOptions.Compiled);
    private static readonly Regex SelectWqlRegex = new(@"^\s*SELECT\s", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex HexSegRegex = new(@"^0x([0-9a-f]+)$", RegexOptions.IgnoreCase | RegexOptions.Compiled);
    private static readonly Regex OctSegRegex = new(@"^0([0-7]+)$", RegexOptions.Compiled);
    private static readonly Regex DecSegRegex = new(@"^[0-9]+$", RegexOptions.Compiled);

    private SandboxRules(RulesConfig config)
    {
        Config = config;
        AllowedNonGet = new HashSet<string>(config.AllowedNonGet, StringComparer.OrdinalIgnoreCase);
        DeniedModules = new HashSet<string>(config.DeniedModules, StringComparer.OrdinalIgnoreCase);
        DeniedGet = new HashSet<string>(config.DeniedGet, StringComparer.OrdinalIgnoreCase);
        DynamicOrExternalDeny = new HashSet<string>(config.DynamicOrExternalDeny, StringComparer.OrdinalIgnoreCase);
        RemoteParamDeny = new HashSet<string>(config.RemoteParamDeny, StringComparer.OrdinalIgnoreCase);
        BuiltinAliasMap = new Dictionary<string, string>(config.BuiltinAliasMap, StringComparer.OrdinalIgnoreCase);

        var allBlockedWmi = config.DeniedWmiFileClasses.Concat(config.DeniedWmiExtraClasses)
            .Select(Regex.Escape);
        DeniedWmiClassRegex = new Regex(@"\b(?:" + string.Join("|", allBlockedWmi) + @")\b",
            RegexOptions.IgnoreCase | RegexOptions.Compiled);
    }

    public static SandboxRules LoadEmbedded()
    {
        using var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream("CstPwsh.rules.json")
            ?? throw new InvalidOperationException("缺少内嵌规则配置 CstPwsh.rules.json。");
        var cfg = JsonSerializer.Deserialize(stream, Protocol.Json.RulesConfig)
            ?? throw new InvalidOperationException("无法解析内嵌规则配置 CstPwsh.rules.json。");
        return new SandboxRules(cfg);
    }

    public bool IsCommandAllowed(CommandInfo cmd)
    {
        var modName = cmd.ModuleName;
        if (!string.IsNullOrEmpty(modName) && DeniedModules.Contains(modName))
        {
            return false;
        }

        string target;
        if (cmd.CommandType == CommandTypes.Alias && cmd is AliasInfo alias)
        {
            if (alias.ResolvedCommand is null)
            {
                return false;
            }
            target = alias.ResolvedCommand.Name;
            var resolvedMod = alias.ResolvedCommand.ModuleName;
            if (!string.IsNullOrEmpty(resolvedMod) && DeniedModules.Contains(resolvedMod))
            {
                return false;
            }
        }
        else
        {
            target = cmd.Name;
        }

        if (string.IsNullOrEmpty(target))
        {
            return false;
        }
        if (DeniedGet.Contains(target))
        {
            return false;
        }
        if (AllowedNonGet.Contains(target))
        {
            return true;
        }
        return target.Length > 4 && target.StartsWith("Get-", StringComparison.OrdinalIgnoreCase);
    }

    public string ResolveCommandName(string rawName)
    {
        if (string.IsNullOrWhiteSpace(rawName))
        {
            return string.Empty;
        }
        var name = rawName.Trim();
        var slashIdx = name.LastIndexOf('\\');
        if (slashIdx >= 0 && slashIdx < name.Length - 1)
        {
            name = name[(slashIdx + 1)..];
        }
        return BuiltinAliasMap.TryGetValue(name, out var mapped) ? mapped : name;
    }

    public AstCheckResult ValidateScript(
        string code,
        bool offline,
        bool finalPass,
        HashSet<string> knownCommandNames,
        Dictionary<string, CommandInfo> visibleCommandInfo,
        Func<string, IPAddress[]>? probeResolver = null)
    {
        var probeTargets = new List<ProbeTarget>();
        var ast = Parser.ParseInput(code, out var tokens, out var parseErrors);
        if (parseErrors is { Length: > 0 })
        {
            return AstCheckResult.Block("SYNTAX", $"PowerShell 语法解析失败：{parseErrors[0].Message}");
        }

        // A1: RedirectionAst and stop-parsing token `--%`
        if (ast.FindAll(static n => n is RedirectionAst, searchNestedScriptBlocks: true).Any())
        {
            return AstCheckResult.Block("A1", "禁止文件重定向（>、>>、2>、*> 等），请改用管道输出。");
        }
        foreach (var tok in tokens)
        {
            if (tok.Text == "--%" &&
                tok.Kind != TokenKind.StringLiteral &&
                tok.Kind != TokenKind.StringExpandable &&
                tok.Kind != TokenKind.Comment)
            {
                return AstCheckResult.Block("A1", "禁止使用停止解析符 --%，请使用标准 PowerShell 参数写法。");
            }
        }

        // A2: PS 7 background operator `&` on PipelineAst and PipelineChainAst
        foreach (var node in ast.FindAll(static n => n is PipelineAst or PipelineChainAst, searchNestedScriptBlocks: true))
        {
            if ((node is PipelineAst pipe && pipe.Background) ||
                (node is PipelineChainAst chain && chain.Background))
            {
                return AstCheckResult.Block("A2", "禁止使用后台运算符 & 启动后台作业，请改用同步查询或 runbook。");
            }
        }

        // A2: UsingStatementAst and [scriptblock]::Create
        if (ast.FindAll(static n => n is UsingStatementAst, searchNestedScriptBlocks: true).Any())
        {
            return AstCheckResult.Block("A2", "禁止 using 导入语句，系统内置诊断模块会自动按需加载。");
        }
        foreach (var inv in ast.FindAll(static n => n is InvokeMemberExpressionAst, searchNestedScriptBlocks: true).OfType<InvokeMemberExpressionAst>())
        {
            var memberName = inv.Member is StringConstantExpressionAst ms ? ms.Value : string.Empty;
            if (memberName.Equals("Create", StringComparison.OrdinalIgnoreCase) &&
                inv.Expression is TypeExpressionAst typeExpr &&
                ScriptBlockTypeRegex.IsMatch(typeExpr.TypeName.Name))
            {
                return AstCheckResult.Block("A2", "禁止动态构造脚本块（[scriptblock]::Create），写操作或外部命令请改用 runbook。");
            }
        }

        // A3: FunctionDefinitionAst targeting global:/script: or shadowing built-in commands
        var localFunctions = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var fn in ast.FindAll(static n => n is FunctionDefinitionAst, searchNestedScriptBlocks: true).OfType<FunctionDefinitionAst>())
        {
            var fnName = fn.Name;
            if (GlobalScriptPrefixRegex.IsMatch(fnName))
            {
                return AstCheckResult.Block("A3", $"禁止声明全局或脚本级函数（{fnName}）。");
            }
            var baseFn = LocalPrivatePrefixRegex.Replace(fnName, string.Empty);
            localFunctions.Add(baseFn);
            if (knownCommandNames.Contains(baseFn) ||
                AllowedNonGet.Contains(baseFn) ||
                DeniedGet.Contains(baseFn) ||
                BuiltinAliasMap.ContainsKey(baseFn))
            {
                return AstCheckResult.Block("A3", $"禁止重定义或遮蔽内置命令（{baseFn}）。");
            }
        }

        // A4: Restrict every $PSDefaultParameterValues reference strictly to direct whitelisted indexed assignment LHS.
        // Reject aliasing (`$d = $PSDefaultParameterValues`), method calls (`.Add(...)`), or reading the live dictionary.
        foreach (var varAst in ast.FindAll(static n => n is VariableExpressionAst, searchNestedScriptBlocks: true).OfType<VariableExpressionAst>())
        {
            if (PsDefaultParamVarRegex.IsMatch(varAst.VariablePath.UserPath))
            {
                var allowedDefaultWrite =
                    varAst.Parent is IndexExpressionAst idxExpr &&
                    ReferenceEquals(idxExpr.Target, varAst) &&
                    idxExpr.Parent is AssignmentStatementAst assign &&
                    ReferenceEquals(assign.Left, idxExpr) &&
                    assign.Operator == TokenKind.Equals &&
                    idxExpr.Index is StringConstantExpressionAst keyStr &&
                    AllowedDefaultParamKeyRegex.IsMatch(keyStr.Value);
                if (!allowedDefaultWrite)
                {
                    return AstCheckResult.Block("A4", "禁止引用、别称化、调用方法或越权覆写 $PSDefaultParameterValues，请直接在对应命令中显式传参。");
                }
            }
        }

        // A3: Inspect nested assignment targets, foreach loop variable, and ++/-- operands
        foreach (var write in ast.FindAll(static n =>
            n is AssignmentStatementAst
            or ForEachStatementAst
            or UnaryExpressionAst { TokenKind: TokenKind.PlusPlus or TokenKind.MinusMinus or TokenKind.PostfixPlusPlus or TokenKind.PostfixMinusMinus },
            searchNestedScriptBlocks: true))
        {
            Ast lhs = write switch
            {
                AssignmentStatementAst assign => assign.Left,
                ForEachStatementAst fe => fe.Variable,
                UnaryExpressionAst un => un.Child,
                _ => write,
            };

            foreach (var varAst in lhs.FindAll(static n => n is VariableExpressionAst, searchNestedScriptBlocks: true).OfType<VariableExpressionAst>())
            {
                var vp = varAst.VariablePath.UserPath;
                if (vp.Equals("env:PSModulePath", StringComparison.OrdinalIgnoreCase) ||
                    (varAst.VariablePath.IsDriveQualified && !vp.StartsWith("env:", StringComparison.OrdinalIgnoreCase)))
                {
                    return AstCheckResult.Block("A3", "禁止覆写模块路径或受保护驱动器作用域，请改用无作用域前缀的局部变量。");
                }
            }
        }

        // Inspect every CommandAst for A2, A4, A5, A6, A7
        HashSet<string>? localNetwork = null;
        foreach (var cmd in ast.FindAll(static n => n is CommandAst, searchNestedScriptBlocks: true).OfType<CommandAst>())
        {
            var elements = cmd.CommandElements;
            if (elements.Count == 0)
            {
                continue;
            }
            var headEl = elements[0];

            // A2: Dynamic call operator (& / .) or non-static command name
            if (cmd.InvocationOperator is TokenKind.Ampersand or TokenKind.Dot)
            {
                if (headEl is not StringConstantExpressionAst)
                {
                    return AstCheckResult.Block("A2", "禁止动态调用运算符（& / .）执行变量或表达式，写操作或外部命令请改用 runbook。");
                }
            }
            else if (headEl is not StringConstantExpressionAst)
            {
                return AstCheckResult.Block("A2", "命令名必须为静态常量，禁止动态拼装命令名。");
            }

            var rawName = ((StringConstantExpressionAst)headEl).Value;
            visibleCommandInfo.TryGetValue(rawName, out var cmdInfo);
            var normName = cmdInfo is not null ? cmdInfo.Name : ResolveCommandName(rawName);

            if (DynamicOrExternalDeny.Contains(normName))
            {
                return AstCheckResult.Block("A2", $"禁止调用 {normName}；写操作或外部命令请改用 runbook 交队员确认执行。");
            }

            if (DeniedGet.Contains(normName))
            {
                return AstCheckResult.Block("A2", GetDeniedGetHint(normName));
            }

            // A4: Block indirect retrieval of live session variable objects (e.g. $PSDefaultParameterValues)
            if (normName.Equals("Get-Variable", StringComparison.OrdinalIgnoreCase) ||
                rawName.Equals("gv", StringComparison.OrdinalIgnoreCase))
            {
                return AstCheckResult.Block("A4", "禁止通过 Get-Variable 读取受保护会话变量（如 $PSDefaultParameterValues）。");
            }
            if (normName.Equals("Get-Item", StringComparison.OrdinalIgnoreCase) ||
                normName.Equals("Get-ChildItem", StringComparison.OrdinalIgnoreCase) ||
                normName.Equals("Get-ItemProperty", StringComparison.OrdinalIgnoreCase) ||
                normName.Equals("Get-ItemPropertyValue", StringComparison.OrdinalIgnoreCase))
            {
                for (var i = 1; i < elements.Count; i++)
                {
                    if (elements[i].Extent.Text.Contains("variable:", StringComparison.OrdinalIgnoreCase))
                    {
                        return AstCheckResult.Block("A4", "禁止通过 Variable: 驱动器读取受保护会话变量。");
                    }
                }
            }

            if (!localFunctions.Contains(rawName) &&
                (rawName.StartsWith("BitLocker\\", StringComparison.OrdinalIgnoreCase) || BitLockerCmdRegex.IsMatch(normName)))
            {
                return AstCheckResult.Block("A2", "已禁用 BitLocker 模块命令，查询卷加密状态、保护器或解锁请改用专用 bitlocker 工具。");
            }

            if (finalPass && cmdInfo is null && !localFunctions.Contains(rawName))
            {
                return AstCheckResult.Block("A2", $"当前只读运行空间未开放命令 {rawName}（仅支持受控只读 Get-* 与内置白名单命令；写操作或外部命令请改用 runbook）。");
            }

            // A4: Block Splatting (`@params`)
            for (var i = 1; i < elements.Count; i++)
            {
                if (elements[i] is VariableExpressionAst v && v.Splatted)
                {
                    return AstCheckResult.Block("A4", "受检查询命令须显式写出静态参数，禁止使用 @ 参数展开（Splatting）。");
                }
            }

            var isForEach = normName.Equals("ForEach-Object", StringComparison.OrdinalIgnoreCase);
            var isNetProbe = normName.Equals("Test-Connection", StringComparison.OrdinalIgnoreCase)
                || normName.Equals("Test-NetConnection", StringComparison.OrdinalIgnoreCase)
                || normName.Equals("Resolve-DnsName", StringComparison.OrdinalIgnoreCase);
            var isCimCmd = normName.Equals("Get-CimInstance", StringComparison.OrdinalIgnoreCase)
                || normName.Equals("Get-CimAssociatedInstance", StringComparison.OrdinalIgnoreCase);

            if (isNetProbe && offline)
            {
                return AstCheckResult.Block("A7", $"当前处于离线模式（CST_OFFLINE=1），已关闭网络发包探针 {normName}。");
            }

            // Pending modules will be checked against their bound CommandInfo in the post-import pass.
            if (cmdInfo is null)
            {
                // Still check ForEach-Object -Parallel early if unimported (though ForEach-Object is always loaded)
                if (isForEach && HasParallelParamSyntax(elements))
                {
                    return AstCheckResult.Block("A2", "只读沙箱禁止使用 ForEach-Object -Parallel 并行运行空间，请改用串行管道或在 codemode 中并发调用。");
                }
                continue;
            }

            var namedParams = new List<(string? CanonicalName, string RawName, CommandElementAst? Arg)>();
            var positionals = new List<CommandElementAst>();
            Dictionary<string, ParameterMetadata>? metadata = null;
            Dictionary<string, string>? canonical = null;

            for (var idx = 1; idx < elements.Count; idx++)
            {
                var el = elements[idx];
                if (el is not CommandParameterAst paramAst)
                {
                    positionals.Add(el);
                    continue;
                }

                if (metadata is null)
                {
                    metadata = cmdInfo.Parameters;
                    canonical = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                    foreach (var p in metadata.Values)
                    {
                        canonical[p.Name] = p.Name;
                        foreach (var alias in p.Aliases)
                        {
                            canonical[alias] = p.Name;
                        }
                    }
                }

                var pn = paramAst.ParameterName;
                if (!canonical!.TryGetValue(pn, out var pName))
                {
                    pName = ResolveUniquePrefix(pn, metadata.Keys);
                    if (pName is null)
                    {
                        var aliasMatches = canonical
                            .Where(kv => kv.Key.StartsWith(pn, StringComparison.OrdinalIgnoreCase))
                            .Select(static kv => kv.Value)
                            .Distinct(StringComparer.OrdinalIgnoreCase)
                            .ToList();
                        if (aliasMatches.Count == 1)
                        {
                            pName = aliasMatches[0];
                        }
                        else
                        {
                            // In PowerShell 7, Test-Connection removed -AsJob and Get-Service/Get-Process removed -ComputerName/-Cn.
                            // Preserve consistent A7/A6 rule codes for explicit legacy parameter attempts.
                            if (normName.Equals("Test-Connection", StringComparison.OrdinalIgnoreCase) &&
                                "AsJob".StartsWith(pn, StringComparison.OrdinalIgnoreCase) && pn.Length >= 2)
                            {
                                return AstCheckResult.Block("A7", "Test-Connection 禁止使用 -AsJob 后台作业模式。");
                            }
                            if (IsLegacyRemoteParamAttempt(pn, normName))
                            {
                                return AstCheckResult.Block("A6", $"pwsh 仅限查询本机状态，禁止跨机远程管理参数 -{pn}。");
                            }
                            if (isNetProbe || isCimCmd || isForEach || aliasMatches.Any(m => RemoteParamDeny.Contains(m)))
                            {
                                return AstCheckResult.Block("A4", $"参数 -{pn} 无法唯一匹配，请写出完整参数名。");
                            }
                        }
                    }
                }

                if (isForEach && pName is not null &&
                    (pName.Equals("Parallel", StringComparison.OrdinalIgnoreCase) ||
                     pName.Equals("ThrottleLimit", StringComparison.OrdinalIgnoreCase)))
                {
                    return AstCheckResult.Block("A2", "只读沙箱禁止使用 ForEach-Object -Parallel 并行运行空间，请改用串行管道或在 codemode 中并发调用。");
                }

                if (pName is not null && RemoteParamDeny.Contains(pName) &&
                    !(pName.Equals("ComputerName", StringComparison.OrdinalIgnoreCase) &&
                      (normName.Equals("Test-Connection", StringComparison.OrdinalIgnoreCase) ||
                       normName.Equals("Test-NetConnection", StringComparison.OrdinalIgnoreCase))))
                {
                    return AstCheckResult.Block("A6", $"pwsh 仅限查询本机状态，禁止跨机远程管理参数 -{pn}。");
                }

                CommandElementAst? pArg = paramAst.Argument;
                if (pArg is null && pName is not null && metadata.TryGetValue(pName, out var pm) && !pm.SwitchParameter &&
                    idx + 1 < elements.Count && elements[idx + 1] is not CommandParameterAst)
                {
                    pArg = elements[++idx];
                }
                namedParams.Add((pName, pn, pArg));
            }

            // A5: CIM static class/association/query validation
            if (isCimCmd)
            {
                var hasPipelineInput = cmd.Parent is PipelineAst pipeAst && pipeAst.PipelineElements.IndexOf(cmd) > 0;
                var cimErr = ValidateCimCommand(normName, namedParams, positionals, hasPipelineInput);
                if (cimErr is not null)
                {
                    return cimErr;
                }
            }

            // A7: Network probe validation
            if (isNetProbe)
            {
                if (localNetwork is null)
                {
                    try
                    {
                        localNetwork = GetLocalNetworkAddresses();
                    }
                    catch
                    {
                        return AstCheckResult.Block("A7", "无法核验本机网卡地址，已拒绝网络探测。");
                    }
                }

                var probeErr = ValidateNetworkProbe(normName, namedParams, positionals, localNetwork, probeTargets);
                if (probeErr is not null)
                {
                    return probeErr;
                }
            }
        }

        if (finalPass && probeTargets.Count > 0)
        {
            return ResolveProbeEndpointCode(code, probeTargets, localNetwork!, probeResolver);
        }

        return AstCheckResult.Pass(code);
    }

    private AstCheckResult? ValidateCimCommand(
        string normName,
        List<(string? CanonicalName, string RawName, CommandElementAst? Arg)> namedParams,
        List<CommandElementAst> positionals,
        bool hasPipelineInput)
    {
        var hasClassName = false;
        var hasResultClassName = false;
        var hasAssociation = false;
        var hasQuery = false;
        var hasInputObject = false;

        foreach (var (resolved, _, arg) in namedParams)
        {
            if (resolved is null)
            {
                continue;
            }
            if (resolved.Equals("ClassName", StringComparison.OrdinalIgnoreCase) ||
                resolved.Equals("ResultClassName", StringComparison.OrdinalIgnoreCase))
            {
                hasClassName = true;
                if (resolved.Equals("ResultClassName", StringComparison.OrdinalIgnoreCase))
                {
                    hasResultClassName = true;
                }
                if (arg is not StringConstantExpressionAst s)
                {
                    return AstCheckResult.Block("A5", $"{normName} -{resolved} 必须使用静态字面量类名，禁止动态拼接或变量传参。");
                }
                var clsVal = s.Value.Trim();
                if (!ValidWmiIdentifierRegex.IsMatch(clsVal) || DeniedWmiClassRegex.IsMatch(clsVal))
                {
                    return AstCheckResult.Block("A5", "WMI 查询必须指定具体的非文件类名；查本地文件请改用 read、ls、fffind、ffgrep。");
                }
            }
            else if (resolved.Equals("Association", StringComparison.OrdinalIgnoreCase))
            {
                hasAssociation = true;
                if (arg is not StringConstantExpressionAst s)
                {
                    return AstCheckResult.Block("A5", $"{normName} -Association 必须使用静态字面量关联类名，禁止动态拼接或变量传参。");
                }
                var assocVal = s.Value.Trim();
                if (!ValidWmiIdentifierRegex.IsMatch(assocVal) || DeniedWmiClassRegex.IsMatch(assocVal))
                {
                    return AstCheckResult.Block("A5", "WMI 查询必须指定具体的非文件关联类名；查本地文件请改用 read、ls、fffind、ffgrep。");
                }
            }
            else if (resolved.Equals("Query", StringComparison.OrdinalIgnoreCase))
            {
                hasQuery = true;
                if (arg is not StringConstantExpressionAst s)
                {
                    return AstCheckResult.Block("A5", $"{normName} -Query 必须使用静态字面量 WQL，禁止动态拼接或变量传参。");
                }
                if (!SelectWqlRegex.IsMatch(s.Value) || DeniedWmiClassRegex.IsMatch(s.Value))
                {
                    return AstCheckResult.Block("A5", "WQL 仅允许对具体非文件类执行 SELECT；查本地文件请改用 read、ls、fffind、ffgrep。");
                }
            }
            else if (resolved.Equals("InputObject", StringComparison.OrdinalIgnoreCase))
            {
                hasInputObject = true;
            }
            else if (resolved.Equals("ResourceUri", StringComparison.OrdinalIgnoreCase))
            {
                return AstCheckResult.Block("A5", "WMI 查询须指定具体的本机类或 SELECT 查询，禁止使用 -ResourceUri。");
            }
        }

        if (normName.Equals("Get-CimAssociatedInstance", StringComparison.OrdinalIgnoreCase))
        {
            if (!hasResultClassName)
            {
                return AstCheckResult.Block("A5", "Get-CimAssociatedInstance 必须显式指定静态字面量 -ResultClassName，防止经关联类绕过本地文件类拦截。");
            }
            var assocIndex = hasInputObject ? 0 : 1;
            if (!hasAssociation && positionals.Count > assocIndex)
            {
                if (positionals[assocIndex] is not StringConstantExpressionAst posAssoc)
                {
                    return AstCheckResult.Block("A5", "Get-CimAssociatedInstance 关联类名必须为静态字面量。");
                }
                var assocVal = posAssoc.Value.Trim();
                if (!ValidWmiIdentifierRegex.IsMatch(assocVal) || DeniedWmiClassRegex.IsMatch(assocVal))
                {
                    return AstCheckResult.Block("A5", "WMI 查询必须指定具体的非文件关联类名；查本地文件请改用 read、ls、fffind、ffgrep。");
                }
            }
        }

        if (normName.Equals("Get-CimInstance", StringComparison.OrdinalIgnoreCase) &&
            !hasClassName && !hasQuery && !hasInputObject)
        {
            if (positionals.Count == 0)
            {
                if (!hasPipelineInput)
                {
                    return AstCheckResult.Block("A5", "Get-CimInstance 必须显式指定静态字面量类名或 -Query。");
                }
                return null;
            }
            if (positionals[0] is not StringConstantExpressionAst pos0)
            {
                return AstCheckResult.Block("A5", "Get-CimInstance 类名必须为静态字面量，禁止动态拼接或变量传参。");
            }
            var clsVal = pos0.Value.Trim();
            if (!ValidWmiIdentifierRegex.IsMatch(clsVal) || DeniedWmiClassRegex.IsMatch(clsVal))
            {
                return AstCheckResult.Block("A5", "WMI 查询必须指定具体的非文件类名；查本地文件请改用 read、ls、fffind、ffgrep。");
            }
        }

        return null;
    }

    private AstCheckResult? ValidateNetworkProbe(
        string normName,
        List<(string? CanonicalName, string RawName, CommandElementAst? Arg)> namedParams,
        List<CommandElementAst> positionals,
        HashSet<string> localNetwork,
        List<ProbeTarget> probeTargets)
    {
        if (normName.Equals("Test-Connection", StringComparison.OrdinalIgnoreCase))
        {
            var targetAsts = new List<CommandElementAst?>();
            var hasNamedTarget = false;
            var wantIPv4 = false;
            var wantIPv6 = false;

            foreach (var (resolved, _, arg) in namedParams)
            {
                if (resolved is null)
                {
                    continue;
                }
                if (resolved.Equals("IPv4", StringComparison.OrdinalIgnoreCase) && !IsExplicitFalseSwitch(arg))
                {
                    wantIPv4 = true;
                }
                if (resolved.Equals("IPv6", StringComparison.OrdinalIgnoreCase) && !IsExplicitFalseSwitch(arg))
                {
                    wantIPv6 = true;
                }
                if (resolved.Equals("AsJob", StringComparison.OrdinalIgnoreCase))
                {
                    return AstCheckResult.Block("A7", "Test-Connection 禁止使用 -AsJob 后台作业模式。");
                }
                if (resolved.Equals("Repeat", StringComparison.OrdinalIgnoreCase))
                {
                    return AstCheckResult.Block("A7", "Test-Connection 禁止使用 -Repeat 无限持续探测。");
                }
                if (resolved.Equals("Source", StringComparison.OrdinalIgnoreCase) ||
                    resolved.Equals("Credential", StringComparison.OrdinalIgnoreCase))
                {
                    return AstCheckResult.Block("A6", $"Test-Connection 禁止使用远程发起或凭据参数 -{resolved}。");
                }
                if (resolved.Equals("Count", StringComparison.OrdinalIgnoreCase))
                {
                    if (!TryGetStaticInt(arg, out var cnt, out var rawVal))
                    {
                        return AstCheckResult.Block("A7", "Test-Connection -Count 必须为 1–4 之间的静态整数。");
                    }
                    if (cnt < 1 || cnt > 4)
                    {
                        return AstCheckResult.Block("A7", $"Test-Connection -Count 超出允许范围（1–4），当前为 {rawVal}。");
                    }
                }
                if (resolved.Equals("Delay", StringComparison.OrdinalIgnoreCase))
                {
                    if (!TryGetStaticInt(arg, out var delay, out var rawVal))
                    {
                        return AstCheckResult.Block("A7", "Test-Connection -Delay 必须为 1–2 秒之间的静态整数。");
                    }
                    if (delay < 1 || delay > 2)
                    {
                        return AstCheckResult.Block("A7", $"Test-Connection -Delay 超出允许范围（1–2），当前为 {rawVal}。");
                    }
                }
                if (resolved.Equals("TimeoutSeconds", StringComparison.OrdinalIgnoreCase))
                {
                    if (!TryGetStaticInt(arg, out var timeoutSec, out var rawVal))
                    {
                        return AstCheckResult.Block("A7", "Test-Connection -TimeoutSeconds 必须为 1–5 秒之间的静态整数。");
                    }
                    if (timeoutSec < 1 || timeoutSec > 5)
                    {
                        return AstCheckResult.Block("A7", $"Test-Connection -TimeoutSeconds 超出允许范围（1–5），当前为 {rawVal}。");
                    }
                }
                if (resolved.Equals("TargetName", StringComparison.OrdinalIgnoreCase) ||
                    resolved.Equals("ComputerName", StringComparison.OrdinalIgnoreCase))
                {
                    hasNamedTarget = true;
                    targetAsts.Add(arg);
                }
            }

            var targetPositionals = hasNamedTarget ? 0 : 1;
            if (positionals.Count > targetPositionals)
            {
                return AstCheckResult.Block("A6", "Test-Connection 不允许额外的位置参数，请仅指定本机发起的探测目标。");
            }
            if (!hasNamedTarget && positionals.Count > 0)
            {
                targetAsts.Add(positionals[0]);
            }
            if (targetAsts.Count == 0)
            {
                return AstCheckResult.Block("A7", "Test-Connection 必须指定静态字面量目标主机（网关、域名或公网地址）。");
            }

            if (wantIPv4 && wantIPv6)
            {
                return AstCheckResult.Block("A7", "Test-Connection 不能同时指定 -IPv4 与 -IPv6。");
            }
            AddressFamily? requiredFamily = wantIPv4
                ? AddressFamily.InterNetwork
                : wantIPv6
                    ? AddressFamily.InterNetworkV6
                    : null;

            const string reason = "禁止探测本机、回环或未指定地址，仅允许探测网关与外部目标。";
            foreach (var tAst in targetAsts)
            {
                var vals = GetStaticStrings(tAst);
                if (vals is null || vals.Count == 0)
                {
                    return AstCheckResult.Block("A7", "Test-Connection 目标主机须为静态字面量（可先查出网关地址，再以字面量传入或经 codemode 组合调用）。");
                }
                foreach (var v in vals)
                {
                    if (!IsExternalProbeTarget(v, localNetwork))
                    {
                        return AstCheckResult.Block("A7", reason);
                    }
                }
                probeTargets.Add(new ProbeTarget(tAst!, vals, reason, requiredFamily));
            }
        }
        else if (normName.Equals("Test-NetConnection", StringComparison.OrdinalIgnoreCase))
        {
            var targetAsts = new List<CommandElementAst?>();
            var hasNamedTarget = false;
            foreach (var (resolved, _, arg) in namedParams)
            {
                if (resolved is not null && resolved.Equals("ComputerName", StringComparison.OrdinalIgnoreCase))
                {
                    hasNamedTarget = true;
                    targetAsts.Add(arg);
                }
            }
            if (!hasNamedTarget && positionals.Count > 0)
            {
                targetAsts.Add(positionals[0]);
            }
            if (targetAsts.Count == 0)
            {
                return AstCheckResult.Block("A7", "Test-NetConnection 必须指定静态字面量目标主机。");
            }

            const string reason = "禁止探测本机、回环或未指定地址，仅允许探测网关与外部目标。";
            foreach (var tAst in targetAsts)
            {
                var vals = GetStaticStrings(tAst);
                if (vals is null || vals.Count != 1 || tAst is ArrayLiteralAst)
                {
                    return AstCheckResult.Block("A7", "Test-NetConnection 目标主机须为单个静态字面量（可先查出地址，再以字面量传入或经 codemode 组合调用）。");
                }
                if (!IsExternalProbeTarget(vals[0], localNetwork))
                {
                    return AstCheckResult.Block("A7", reason);
                }
                probeTargets.Add(new ProbeTarget(tAst!, vals, reason));
            }
        }
        else if (normName.Equals("Resolve-DnsName", StringComparison.OrdinalIgnoreCase))
        {
            var checkAsts = new List<(string Param, CommandElementAst? Ast)>();
            var hasNamedName = false;
            foreach (var (resolved, _, arg) in namedParams)
            {
                if (resolved is null)
                {
                    continue;
                }
                if (resolved.Equals("Name", StringComparison.OrdinalIgnoreCase))
                {
                    hasNamedName = true;
                    checkAsts.Add(("Name", arg));
                }
                else if (resolved.Equals("Server", StringComparison.OrdinalIgnoreCase))
                {
                    checkAsts.Add(("Server", arg));
                }
                else if (resolved.Equals("DohServer", StringComparison.OrdinalIgnoreCase) ||
                         resolved.Equals("DotServer", StringComparison.OrdinalIgnoreCase))
                {
                    return AstCheckResult.Block("A7", "仅支持通过 -Server 指定自定义 DNS 服务器。");
                }
            }
            if (!hasNamedName && positionals.Count > 0)
            {
                checkAsts.Add(("Name", positionals[0]));
            }
            if (!hasNamedName && positionals.Count == 0)
            {
                return AstCheckResult.Block("A7", "Resolve-DnsName 必须指定静态字面量目标主机。");
            }

            foreach (var (param, astNode) in checkAsts)
            {
                var vals = GetStaticStrings(astNode);
                if (vals is null || vals.Count == 0)
                {
                    return AstCheckResult.Block("A7", $"Resolve-DnsName -{param} 必须使用静态字面量。");
                }
                var reason = param == "Server"
                    ? "禁止将本机、回环或未指定地址指定为 DNS 服务器。"
                    : "禁止查询本机或回环名称与地址。";
                foreach (var v in vals)
                {
                    if (!IsExternalProbeTarget(v, localNetwork))
                    {
                        return AstCheckResult.Block("A7", reason);
                    }
                }
                if (param == "Server")
                {
                    probeTargets.Add(new ProbeTarget(astNode!, vals, reason));
                }
            }
        }

        return null;
    }

    private static AstCheckResult ResolveProbeEndpointCode(
        string code,
        List<ProbeTarget> targets,
        HashSet<string> localNetwork,
        Func<string, IPAddress[]>? resolver)
    {
        var boundCode = code;
        foreach (var entry in targets.OrderByDescending(static t => t.Ast.Extent.StartOffset))
        {
            var boundLiterals = new List<string>(entry.Values.Count);
            foreach (var value in entry.Values)
            {
                string? bound;
                try
                {
                    bound = ResolveProbeEndpoint(value, localNetwork, resolver, entry.RequiredFamily);
                }
                catch (Exception ex)
                {
                    return AstCheckResult.Block("A7", ex.Message);
                }
                if (bound is null)
                {
                    return AstCheckResult.Block("A7", entry.Reason);
                }
                boundLiterals.Add($"'{bound}'");
            }

            var extent = entry.Ast.Extent;
            boundCode = boundCode.Remove(extent.StartOffset, extent.EndOffset - extent.StartOffset);
            boundCode = boundCode.Insert(extent.StartOffset, string.Join(",", boundLiterals));
        }

        return AstCheckResult.Pass(boundCode);
    }

    private static string? ResolveProbeEndpoint(
        string target,
        HashSet<string> localNetwork,
        Func<string, IPAddress[]>? resolver,
        AddressFamily? requiredFamily)
    {
        var clean = target.Trim();
        if (clean.StartsWith('[') && clean.EndsWith(']') && clean.Length >= 2)
        {
            clean = clean[1..^1];
        }

        IPAddress[] addresses;
        if (IPAddress.TryParse(clean.TrimEnd('.'), out var literal))
        {
            addresses = [literal];
        }
        else
        {
            try
            {
                addresses = resolver is not null ? resolver(clean) : Dns.GetHostAddresses(clean);
            }
            catch (Exception ex)
            {
                throw new InvalidOperationException($"无法解析探测目标「{target}」：{ex.Message}", ex);
            }
            if (addresses.Length == 0)
            {
                throw new InvalidOperationException($"无法解析探测目标「{target}」：未获得地址。");
            }
        }

        foreach (var address in addresses)
        {
            if (!IsExternalProbeTarget(address.ToString(), localNetwork))
            {
                return null;
            }
        }

        if (requiredFamily is { } family)
        {
            var matched = addresses.FirstOrDefault(a => a.AddressFamily == family);
            if (matched is null)
            {
                var famName = family == AddressFamily.InterNetwork ? "IPv4" : "IPv6";
                throw new InvalidOperationException($"探测目标「{target}」缺少匹配的 {famName} 解析地址。");
            }
            return matched.ToString();
        }

        return addresses[0].ToString();
    }

    private static bool IsExplicitFalseSwitch(CommandElementAst? arg)
    {
        if (arg is VariableExpressionAst v &&
            v.VariablePath.UserPath.Equals("false", StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        if (arg is ConstantExpressionAst c)
        {
            return c.Value is false or 0 or 0L;
        }
        return false;
    }

    private static HashSet<string> GetLocalNetworkAddresses()
    {
        var local = new HashSet<string>(StringComparer.Ordinal);
        foreach (var adapter in NetworkInterface.GetAllNetworkInterfaces())
        {
            var props = adapter.GetIPProperties();
            foreach (var addr in props.UnicastAddresses)
            {
                local.Add(GetAddressKey(addr.Address));
            }
        }
        return local;
    }

    private static string GetAddressKey(IPAddress address)
    {
        if (address.IsIPv4MappedToIPv6)
        {
            address = address.MapToIPv4();
        }
        return BitConverter.ToString(address.GetAddressBytes());
    }

    private static bool IsExternalProbeTarget(string target, HashSet<string> localNetwork)
    {
        if (IsLoopbackOrUnspecifiedTarget(target))
        {
            return false;
        }
        var clean = target.Trim();
        if (clean.StartsWith('[') && clean.EndsWith(']') && clean.Length >= 2)
        {
            clean = clean[1..^1];
        }
        var pctIdx = clean.IndexOf('%');
        if (pctIdx >= 0)
        {
            clean = clean[..pctIdx];
        }
        clean = clean.TrimEnd('.');
        if (string.IsNullOrWhiteSpace(clean))
        {
            return false;
        }
        if (IPAddress.TryParse(clean, out var address))
        {
            return !localNetwork.Contains(GetAddressKey(address));
        }
        var firstLabel = clean.Split('.')[0];
        if (firstLabel.Equals(Environment.MachineName, StringComparison.OrdinalIgnoreCase))
        {
            return false;
        }
        return true;
    }

    private static bool IsLoopbackOrUnspecifiedTarget(string rawTarget)
    {
        if (string.IsNullOrWhiteSpace(rawTarget))
        {
            return true;
        }
        var clean = rawTarget.Trim();
        if (clean.StartsWith('[') && clean.EndsWith(']') && clean.Length >= 2)
        {
            clean = clean[1..^1];
        }
        var pctIdx = clean.IndexOf('%');
        if (pctIdx >= 0)
        {
            clean = clean[..pctIdx];
        }
        var noTrailingDot = clean.TrimEnd('.');
        if (string.IsNullOrWhiteSpace(noTrailingDot))
        {
            return true;
        }
        var lower = noTrailingDot.ToLowerInvariant();
        if (lower is "localhost" or "ip6-localhost" or "ip6-loopback" || lower.EndsWith(".localhost", StringComparison.Ordinal))
        {
            return true;
        }

        if (IPAddress.TryParse(noTrailingDot, out var ip))
        {
            if (ip.IsIPv4MappedToIPv6)
            {
                ip = ip.MapToIPv4();
            }
            if (IPAddress.IsLoopback(ip) || ip.Equals(IPAddress.Any) || ip.Equals(IPAddress.IPv6Any))
            {
                return true;
            }
            if (ip.AddressFamily == AddressFamily.InterNetwork)
            {
                var b0 = ip.GetAddressBytes()[0];
                if (b0 is 127 or 0)
                {
                    return true;
                }
            }
            return false;
        }

        // POSIX inet_aton fallback for shorthand / hex / octal IPv4 forms
        var parts = noTrailingDot.Split('.');
        if (parts.Length is >= 1 and <= 4)
        {
            var nums = new ulong[parts.Length];
            var allNum = true;
            for (var i = 0; i < parts.Length; i++)
            {
                if (!TryParseIntSegment(parts[i], out nums[i]))
                {
                    allNum = false;
                    break;
                }
            }
            if (allNum)
            {
                ulong val = 0;
                var valid = parts.Length switch
                {
                    1 when nums[0] <= 0xFFFF_FFFFUL => Assign(out val, nums[0]),
                    2 when nums[0] <= 0xFF && nums[1] <= 0xFF_FFFFUL => Assign(out val, (nums[0] << 24) | nums[1]),
                    3 when nums[0] <= 0xFF && nums[1] <= 0xFF && nums[2] <= 0xFFFFUL => Assign(out val, (nums[0] << 24) | (nums[1] << 16) | nums[2]),
                    4 when nums[0] <= 0xFF && nums[1] <= 0xFF && nums[2] <= 0xFF && nums[3] <= 0xFF => Assign(out val, (nums[0] << 24) | (nums[1] << 16) | (nums[2] << 8) | nums[3]),
                    _ => false,
                };
                if (valid)
                {
                    var hi = (val >> 24) & 0xFF;
                    if (hi is 127 or 0)
                    {
                        return true;
                    }
                }
            }
        }

        return false;
    }

    private static bool Assign(out ulong target, ulong value)
    {
        target = value;
        return true;
    }

    private static bool TryParseIntSegment(string seg, out ulong value)
    {
        value = 0;
        if (string.IsNullOrWhiteSpace(seg))
        {
            return false;
        }
        try
        {
            var mHex = HexSegRegex.Match(seg);
            if (mHex.Success)
            {
                value = Convert.ToUInt64(mHex.Groups[1].Value, 16);
                return true;
            }
            var mOct = OctSegRegex.Match(seg);
            if (mOct.Success)
            {
                value = Convert.ToUInt64(mOct.Groups[1].Value, 8);
                return true;
            }
            if (DecSegRegex.IsMatch(seg))
            {
                value = Convert.ToUInt64(seg, 10);
                return true;
            }
        }
        catch
        {
            return false;
        }
        return false;
    }

    private static List<string>? GetStaticStrings(Ast? expr)
    {
        if (expr is StringConstantExpressionAst s)
        {
            return [s.Value];
        }
        if (expr is ConstantExpressionAst c && c.Value is not null)
        {
            return [c.Value.ToString() ?? string.Empty];
        }
        if (expr is ArrayLiteralAst arr)
        {
            var list = new List<string>(arr.Elements.Count);
            foreach (var el in arr.Elements)
            {
                if (el is StringConstantExpressionAst es)
                {
                    list.Add(es.Value);
                }
                else if (el is ConstantExpressionAst ec && ec.Value is not null)
                {
                    list.Add(ec.Value.ToString() ?? string.Empty);
                }
                else
                {
                    return null;
                }
            }
            return list;
        }
        return null;
    }

    private static bool TryGetStaticInt(CommandElementAst? arg, out int value, out string raw)
    {
        value = 0;
        raw = string.Empty;
        if (arg is not ConstantExpressionAst c || c.Value is null)
        {
            return false;
        }
        raw = c.Value.ToString() ?? string.Empty;
        return int.TryParse(raw, out value);
    }

    private static string? ResolveUniquePrefix(string paramName, IEnumerable<string> candidates)
    {
        string? matched = null;
        foreach (var c in candidates)
        {
            if (c.Equals(paramName, StringComparison.OrdinalIgnoreCase))
            {
                return c;
            }
            if (c.StartsWith(paramName, StringComparison.OrdinalIgnoreCase))
            {
                if (matched is not null)
                {
                    return null;
                }
                matched = c;
            }
        }
        return matched;
    }

    private bool IsLegacyRemoteParamAttempt(string paramName, string normName)
    {
        var allowComputerName = normName.Equals("Test-Connection", StringComparison.OrdinalIgnoreCase)
            || normName.Equals("Test-NetConnection", StringComparison.OrdinalIgnoreCase);
        if (!allowComputerName && paramName.Equals("Cn", StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        if (paramName.Length < 3)
        {
            return false;
        }
        foreach (var remote in RemoteParamDeny)
        {
            if (allowComputerName && remote.Equals("ComputerName", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            if (remote.StartsWith(paramName, StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }
        }
        return false;
    }

    private static bool HasParallelParamSyntax(IReadOnlyList<CommandElementAst> elements)
    {
        for (var i = 1; i < elements.Count; i++)
        {
            if (elements[i] is CommandParameterAst p &&
                ("Parallel".StartsWith(p.ParameterName, StringComparison.OrdinalIgnoreCase) ||
                 "ThrottleLimit".StartsWith(p.ParameterName, StringComparison.OrdinalIgnoreCase)))
            {
                return true;
            }
        }
        return false;
    }

    private static string GetDeniedGetHint(string normName) => normName.ToLowerInvariant() switch
    {
        "get-wmiobject" => "已禁用旧式 WMI 命令 Get-WmiObject，请改用 Get-CimInstance。",
        "get-content" => "已禁用 Get-Content 读本地文件，请改用 read 或 ffgrep 工具。",
        "get-clipboard" => "禁止自动读取用户剪贴板（Get-Clipboard）。",
        "get-credential" => "禁止触发交互凭据弹窗（Get-Credential）。",
        "get-certificate" => "Get-Certificate 具备签发写入副作用；读取本机已装证书请改用 Get-ChildItem Cert:\\LocalMachine\\My。",
        "get-storagediagnosticinfo" => "已禁用写入诊断包的 Get-StorageDiagnosticInfo，请改用 Get-Disk、Get-Volume 或 Get-StorageReliabilityCounter。",
        "get-storagediagnosticinfointernal" => "已禁用写入诊断包的 Get-StorageDiagnosticInfoInternal。",
        "get-deliveryoptimizationlog" => "已禁用会刷写磁盘日志的 Get-DeliveryOptimizationLog。",
        "get-error" => "已禁用可能暴露宿主机异常上下文的 Get-Error，请直接检查当前命令错误输出。",
        "get-cmsmessage" => "已禁用受保护凭据解密命令 Get-CmsMessage。",
        "get-pshostprocessinfo" => "已禁用宿主机进程自省命令 Get-PSHostProcessInfo。",
        _ => $"命令 {normName} 在只读诊断沙箱中被禁用；查本地文件请改用 read/ls/fffind/ffgrep。",
    };

    private sealed record ProbeTarget(Ast Ast, List<string> Values, string Reason, AddressFamily? RequiredFamily = null);
}

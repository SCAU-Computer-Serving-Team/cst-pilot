# CST Pilot Read-Only PowerShell 5.1 Sandbox Bootstrap (L1b AST + L2 Hardened Runspace)
# Executed via `-File` under Win32 Restricted Token (Medium IL) + single-process Job Object.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

# 1. Isolate protocol stdout before any module/DLL can write to Console.Out
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
[Console]::InputEncoding = $utf8NoBom
[Console]::OutputEncoding = $utf8NoBom
$protoOut = [System.IO.StreamWriter]::new([Console]::OpenStandardOutput(), $utf8NoBom)
$protoOut.AutoFlush = $true
[Console]::SetOut([System.IO.TextWriter]::Null)

function Write-ProtoFrame {
    param([hashtable]$Payload)
    $limit = 4MB
    $json = $null
    if ($Payload.stdout.Length + $Payload.stderr.Length -le $limit) {
        $json = $Payload | ConvertTo-Json -Depth 6 -Compress
    }
    # Never emit a partial string or cut through a JSON escape / credential.
    if ($null -eq $json -or $utf8NoBom.GetByteCount($json) + 2 -gt $limit) {
        $json = @{
            id = $Payload.id
            ok = $false
            loaded = $Payload.loaded
            stderr = 'PowerShell 响应超过 4 MiB，请缩小查询范围。'
        } | ConvertTo-Json -Depth 3 -Compress
    }
    $protoOut.WriteLine($json)
}

try {
    if ($ExecutionContext.SessionState.LanguageMode -ne [System.Management.Automation.PSLanguageMode]::FullLanguage) {
        Write-ProtoFrame @{
            type   = 'init_error'
            reason = "ConstrainedLanguage forced by system policy ($($ExecutionContext.SessionState.LanguageMode))"
        }
        exit 1
    }

    $swInit = [System.Diagnostics.Stopwatch]::StartNew()

    # 2. Force process PSModulePath strictly to trusted System32 inbox modules
    $script:SysModulesRoot = [System.IO.Path]::GetFullPath((Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules'))
    [System.Environment]::SetEnvironmentVariable('PSModulePath', $script:SysModulesRoot, 'Process')

    # --- RULE LISTS (must stay 1:1 identical with crates/cst-kit/src/pwsh/module_index.rs) ---

    # CST_PWSH_RULE_START:ALLOWED_NON_GET
    $script:AllowedNonGetList = @(
        # Pipeline & object processing (28)
        'ForEach-Object',
        'Where-Object',
        'Select-Object',
        'Sort-Object',
        'Group-Object',
        'Measure-Object',
        'Measure-Command',
        'Compare-Object',
        'Format-Table',
        'Format-List',
        'Format-Wide',
        'Format-Custom',
        'ConvertTo-Json',
        'ConvertFrom-Json',
        'ConvertTo-Csv',
        'ConvertFrom-Csv',
        'ConvertTo-Xml',
        'ConvertTo-Html',
        'ConvertFrom-StringData',
        'ConvertFrom-SddlString',
        'Select-String',
        'Out-String',
        'Out-Default',
        'Out-Null',
        'Write-Output',
        'Write-Warning',
        'Write-Error',
        'New-TimeSpan',
        # Path & registry helpers (4)
        'Test-Path',
        'Resolve-Path',
        'Join-Path',
        'Split-Path',
        # Network & security diagnostics (9)
        'Test-Connection',
        'Test-NetConnection',
        'Resolve-DnsName',
        'Find-NetRoute',
        'Find-NetIPsecRule',
        'Show-NetFirewallRule',
        'Show-NetIPsecRule',
        'Confirm-SecureBootUEFI',
        'Test-Certificate'
    )
    # CST_PWSH_RULE_END:ALLOWED_NON_GET

    # CST_PWSH_RULE_START:DENIED_MODULES
    $script:DeniedModulesList = @(
        'BitLocker',
        'LAPS',
        'Kds',
        'Microsoft.WSMan.Management',
        'PSDesiredStateConfiguration',
        'WindowsUpdate'
    )
    # CST_PWSH_RULE_END:DENIED_MODULES

    # CST_PWSH_RULE_START:DENIED_GET
    $script:DeniedGetList = @(
        'Get-WmiObject',
        'Get-Content',
        'Get-FileHash',
        'Get-PfxCertificate',
        'Get-PfxData',
        'Get-AppLockerFileInformation',
        'Get-AuthenticodeSignature',
        'Get-Certificate',
        'Get-StorageDiagnosticInfo',
        'Get-StorageDiagnosticInfoInternal',
        'Get-DeliveryOptimizationLog',
        'Get-Clipboard',
        'Get-Credential',
        'Get-PSSession'
    )
    # CST_PWSH_RULE_END:DENIED_GET

    # CST_PWSH_RULE_START:DENIED_WMI_FILE_CLASSES
    $script:DeniedWmiFileClassesList = @(
        'CIM_LogicalFile',
        'CIM_DataFile',
        'CIM_Directory',
        'Win32_Directory',
        'Win32_ShortcutFile',
        'Win32_CodecFile',
        'Win32_PageFile',
        'Win32_PageFileUsage',
        'Win32_NTEventLogFile'
    )
    # CST_PWSH_RULE_END:DENIED_WMI_FILE_CLASSES

    $script:AllowedNonGet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($n in $script:AllowedNonGetList) { [void]$script:AllowedNonGet.Add($n) }

    $script:DeniedModules = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($m in $script:DeniedModulesList) { [void]$script:DeniedModules.Add($m) }

    $script:DeniedGet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($d in $script:DeniedGetList) { [void]$script:DeniedGet.Add($d) }

    $blockedWmiNames = $script:DeniedWmiFileClassesList + @(
        'Win32_LogicalDiskRootDirectory', 'CIM_DirectoryContainsFile', 'Win32_SubDirectory',
        'CIM_ManagedElement', 'CIM_ManagedSystemElement', 'CIM_LogicalElement'
    )
    $script:DeniedWmiClassRegex = '(?i)\b(?:' + (($blockedWmiNames | ForEach-Object { [regex]::Escape($_) }) -join '|') + ')\b'

    $script:DynamicOrExternalDeny = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($x in @(
        'Invoke-Expression', 'iex',
        'Add-Type',
        'New-Object',
        'Start-Process', 'saps', 'start',
        'Invoke-Command', 'icm',
        'Import-Module', 'ipmo'
    )) { [void]$script:DynamicOrExternalDeny.Add($x) }

    $script:BuiltinAliasMap = @{
        'gc'    = 'Get-Content'
        'cat'   = 'Get-Content'
        'type'  = 'Get-Content'
        'gwmi'  = 'Get-WmiObject'
        'gcim'  = 'Get-CimInstance'
        'tnc'   = 'Test-NetConnection'
        'iex'   = 'Invoke-Expression'
        'saps'  = 'Start-Process'
        'start' = 'Start-Process'
        'icm'   = 'Invoke-Command'
        'ipmo'  = 'Import-Module'
        'gcb'   = 'Get-Clipboard'
        'gsn'   = 'Get-PSSession'
    }

    function Test-NotReparsePoint {
        param([string]$Path)
        $info = [System.IO.DirectoryInfo]::new($Path)
        if (-not $info.Exists) { return $false }
        return (($info.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -eq 0)
    }

    function Resolve-TrustedModulePath {
        param([string]$ModuleName)
        if ($ModuleName -notmatch '^[A-Za-z0-9._-]+$' -or $ModuleName.EndsWith('.')) { return $null }
        if ($script:DeniedModules.Contains($ModuleName)) { return $null }
        $modDir = Join-Path $script:SysModulesRoot $ModuleName
        if (-not (Test-NotReparsePoint -Path $modDir)) { return $null }
        $versions = Get-ChildItem -LiteralPath $modDir -Directory -ErrorAction Stop |
            Where-Object {
                $parsedVersion = $null
                $_.Name -match '^[0-9]+(\.[0-9]+){1,3}$' -and
                    [version]::TryParse($_.Name, [ref]$parsedVersion) -and
                    (Test-NotReparsePoint $_.FullName)
            } |
            Sort-Object { [version]$_.Name } -Descending
        foreach ($dir in @($modDir) + @($versions | ForEach-Object { $_.FullName })) {
            if (-not $dir) { continue }
            foreach ($ext in @('psd1', 'psm1')) {
                $file = [System.IO.FileInfo]::new((Join-Path $dir "$ModuleName.$ext"))
                if (-not $file.Exists) { continue }
                if ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { return $null }
                return $file.FullName
            }
        }
        return $null
    }

    # 3. Create restricted Runspace with 4 fast inbox modules, removing FileSystem and WSMan providers
    if (([System.IO.DirectoryInfo]::new($script:SysModulesRoot).Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw '系统模块根目录不可用。'
    }
    $iss = [System.Management.Automation.Runspaces.InitialSessionState]::CreateDefault()
    $script:FastModules = @('CimCmdlets', 'PnpDevice', 'ScheduledTasks', 'Appx')
    foreach ($name in $script:FastModules) {
        $trustedPath = Resolve-TrustedModulePath $name
        if ($trustedPath) { $iss.ImportPSModule([string[]]@($trustedPath)) }
    }
    foreach ($pName in @('FileSystem', 'WSMan')) {
        $iss.Providers.Remove($pName, $null)
    }
    $iss.Variables.Add(
        [System.Management.Automation.Runspaces.SessionStateVariableEntry]::new(
            'PSModuleAutoloadingPreference',
            'None',
            'Disable automatic module loading',
            [System.Management.Automation.ScopedItemOptions]::Constant
        )
    )

    $rs = [System.Management.Automation.Runspaces.RunspaceFactory]::CreateRunspace($iss)
    $rs.Open()

    # 4. Pre-capture trusted CommandInfo handles BEFORE first Lock-Runspace
    function Get-BootCommandHandle {
        param([string]$QualifiedName)
        $p = [System.Management.Automation.PowerShell]::Create()
        $p.Runspace = $rs
        try {
            $cmd = $p.AddScript("Get-Command -Name '$QualifiedName' -ErrorAction Stop", $true).Invoke() | Select-Object -First 1
            if ($null -eq $cmd) {
                throw "Failed to capture management command handle: $QualifiedName"
            }
            return $cmd
        } finally {
            $p.Dispose()
        }
    }

    $script:hImportModule = Get-BootCommandHandle 'Microsoft.PowerShell.Core\Import-Module'
    $script:hGetCommand = Get-BootCommandHandle 'Microsoft.PowerShell.Core\Get-Command'
    $script:hGetVariable = Get-BootCommandHandle 'Microsoft.PowerShell.Utility\Get-Variable'
    $script:hRemoveVariable = Get-BootCommandHandle 'Microsoft.PowerShell.Utility\Remove-Variable'
    $script:hGetChildItem = Get-BootCommandHandle 'Microsoft.PowerShell.Management\Get-ChildItem'
    $script:hRemoveItem = Get-BootCommandHandle 'Microsoft.PowerShell.Management\Remove-Item'
    $script:hGetProvider = Get-BootCommandHandle 'Microsoft.PowerShell.Management\Get-PSProvider'
    $script:hOutString = Get-BootCommandHandle 'Microsoft.PowerShell.Utility\Out-String'

    function Invoke-CapturedHandle {
        param(
            [System.Management.Automation.CommandInfo]$Handle,
            [hashtable]$Parameters = @{}
        )
        $prevVis = $Handle.Visibility
        $Handle.Visibility = [System.Management.Automation.SessionStateEntryVisibility]::Public
        $ps = [System.Management.Automation.PowerShell]::Create()
        $ps.Runspace = $rs
        try {
            [void]$ps.AddCommand($Handle)
            foreach ($entry in $Parameters.GetEnumerator()) {
                [void]$ps.AddParameter($entry.Key, $entry.Value)
            }
            $out = $ps.Invoke()
            if ($ps.HadErrors) {
                throw ($ps.Streams.Error[0].ToString())
            }
            return $out
        } finally {
            $ps.Dispose()
            $Handle.Visibility = $prevVis
        }
    }

    # Snapshot initial global vars, functions, aliases, and process environment as clean reset baseline
    $rs.SessionStateProxy.SetVariable('FormatEnumerationLimit', 16)
    $script:BaselinePreferences = @{}
    $script:BaselineVars = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($v in (Invoke-CapturedHandle -Handle $script:hGetVariable -Parameters @{ Scope = 'Global' })) {
        [void]$script:BaselineVars.Add([string]$v.Name)
        if ($v.Name -match 'Preference$|^FormatEnumerationLimit$' -and $v.Name -ne 'PSModuleAutoLoadingPreference') {
            $script:BaselinePreferences[$v.Name] = $v.Value
        }
    }

    $script:BaselineFunctions = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($f in (Invoke-CapturedHandle -Handle $script:hGetChildItem -Parameters @{ Path = 'Function:\'; ErrorAction = 'SilentlyContinue' })) {
        [void]$script:BaselineFunctions.Add([string]$f.Name)
    }

    $script:BaselineAliases = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($a in (Invoke-CapturedHandle -Handle $script:hGetChildItem -Parameters @{ Path = 'Alias:\'; ErrorAction = 'SilentlyContinue' })) {
        [void]$script:BaselineAliases.Add([string]$a.Name)
    }

    $script:BaselineEnv = @{}
    foreach ($entry in [System.Environment]::GetEnvironmentVariables('Process').GetEnumerator()) {
        $script:BaselineEnv[[string]$entry.Key] = [string]$entry.Value
    }

    $script:DefaultRunspaceModules = @(
        'Microsoft.PowerShell.Core',
        'Microsoft.PowerShell.Diagnostics',
        'Microsoft.PowerShell.Host',
        'Microsoft.PowerShell.Management',
        'Microsoft.PowerShell.Security',
        'Microsoft.PowerShell.Utility'
    )
    $script:LoadedModules = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($m in ($script:FastModules + $script:DefaultRunspaceModules)) {
        [void]$script:LoadedModules.Add($m)
    }

    $script:KnownCommandNames = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    $script:VisibleCommandsCount = 0
    $script:HiddenCommandsCount = 0

    function Test-CommandAllowed {
        param([System.Management.Automation.CommandInfo]$Cmd)
        $modName = [string]$Cmd.ModuleName
        if ($modName -and $script:DeniedModules.Contains($modName)) {
            return $false
        }
        if ($Cmd.CommandType -eq [System.Management.Automation.CommandTypes]::Alias) {
            $target = [string]$Cmd.ResolvedCommand.Name
            if ([string]::IsNullOrEmpty($target)) { return $false }
            if ($null -ne $Cmd.ResolvedCommand) {
                $resolvedMod = [string]$Cmd.ResolvedCommand.ModuleName
                if ($resolvedMod -and $script:DeniedModules.Contains($resolvedMod)) {
                    return $false
                }
            }
        } else {
            $target = [string]$Cmd.Name
        }
        if ([string]::IsNullOrEmpty($target)) { return $false }
        if ($script:DeniedGet.Contains($target)) { return $false }
        if ($script:AllowedNonGet.Contains($target)) { return $true }
        if ($target -match '^(?i)Get-.+') { return $true }
        return $false
    }

    function Lock-Runspace {
        $script:RunspaceHealthy = $false
        try {
            foreach ($provider in (Invoke-CapturedHandle -Handle $script:hGetProvider)) {
                if ($provider.Name -in @('FileSystem', 'WSMan')) { throw '受限运行空间仍包含禁用的提供程序。' }
            }
            $script:VisibleCommandInfo = @{}
            $allCmds = Invoke-CapturedHandle -Handle $script:hGetCommand -Parameters @{
                CommandType = @('Cmdlet', 'Function', 'Filter', 'Alias')
                All = $true
                ListImported = $true
                ErrorAction = 'SilentlyContinue'
            }
            $vis = 0
            $hid = 0
            foreach ($c in $allCmds) {
                if ($c.Name) {
                    [void]$script:KnownCommandNames.Add([string]$c.Name)
                }
                if (Test-CommandAllowed -Cmd $c) {
                    $info = if ($c.CommandType -eq 'Alias') { $c.ResolvedCommand } else { $c }
                    if (-not $script:VisibleCommandInfo.ContainsKey($c.Name)) {
                        $script:VisibleCommandInfo[$c.Name] = $info
                    }
                    if ($c.ModuleName) {
                        $script:VisibleCommandInfo["$($c.ModuleName)\$($c.Name)"] = $info
                    }
                    $vis++
                } else {
                    $c.Visibility = [System.Management.Automation.SessionStateEntryVisibility]::Private
                    $hid++
                }
            }
            $script:VisibleCommandsCount = $vis
            $script:HiddenCommandsCount = $hid
            $rs.SessionStateProxy.Applications.Clear()
            $rs.SessionStateProxy.Scripts.Clear()
            $script:RunspaceHealthy = $true
        } finally {
            $rs.SessionStateProxy.LanguageMode = [System.Management.Automation.PSLanguageMode]::ConstrainedLanguage
        }
    }

    function Invoke-RunspaceCleanup {
        # Restore defaults before invoking any cleanup command. Do not elevate
        # the language mode while the previous request's state is still present.
        $rs.SessionStateProxy.SetVariable('PSDefaultParameterValues', [System.Management.Automation.DefaultParameterDictionary]::new())
        foreach ($entry in $script:BaselinePreferences.GetEnumerator()) {
            $rs.SessionStateProxy.SetVariable($entry.Key, $entry.Value)
        }
        try {
            $curVars = Invoke-CapturedHandle -Handle $script:hGetVariable -Parameters @{ Scope = 'Global'; ErrorAction = 'SilentlyContinue' }
            foreach ($v in $curVars) {
                $name = [string]$v.Name
                if (-not $script:BaselineVars.Contains($name)) {
                    [void](Invoke-CapturedHandle -Handle $script:hRemoveVariable -Parameters @{
                        Name = [System.Management.Automation.WildcardPattern]::Escape($name)
                        Scope = 'Global'
                        Force = $true
                        ErrorAction = 'Stop'
                    })
                }
            }

            # Remove any functions added during user execution
            $curFuncs = Invoke-CapturedHandle -Handle $script:hGetChildItem -Parameters @{ Path = 'Function:\'; ErrorAction = 'SilentlyContinue' }
            foreach ($f in $curFuncs) {
                $fname = [string]$f.Name
                if (-not $script:BaselineFunctions.Contains($fname)) {
                    [void](Invoke-CapturedHandle -Handle $script:hRemoveItem -Parameters @{
                        LiteralPath = "Function:\$fname"
                        Force = $true
                        ErrorAction = 'Stop'
                    })
                }
            }

            # Remove any aliases added during user execution
            $curAliases = Invoke-CapturedHandle -Handle $script:hGetChildItem -Parameters @{ Path = 'Alias:\'; ErrorAction = 'SilentlyContinue' }
            foreach ($a in $curAliases) {
                $aname = [string]$a.Name
                if (-not $script:BaselineAliases.Contains($aname)) {
                    [void](Invoke-CapturedHandle -Handle $script:hRemoveItem -Parameters @{
                        LiteralPath = "Alias:\$aname"
                        Force = $true
                        ErrorAction = 'Stop'
                    })
                }
            }

            # Reset preference variables, error buffer, and default parameters directly via SessionStateProxy
            $errList = $rs.SessionStateProxy.GetVariable('Error')
            if ($null -ne $errList) { $errList.Clear() }

            # Restore exact process environment baseline (including PSModulePath)
            $currentEnv = [System.Environment]::GetEnvironmentVariables('Process')
            $toRemove = @()
            foreach ($k in $currentEnv.Keys) {
                $ks = [string]$k
                if (-not $script:BaselineEnv.ContainsKey($ks)) {
                    $toRemove += $ks
                }
            }
            foreach ($k in $toRemove) {
                [System.Environment]::SetEnvironmentVariable($k, $null, 'Process')
            }
            foreach ($entry in $script:BaselineEnv.GetEnumerator()) {
                [System.Environment]::SetEnvironmentVariable($entry.Key, $entry.Value, 'Process')
            }
            [System.Environment]::SetEnvironmentVariable('PSModulePath', $script:SysModulesRoot, 'Process')
        } finally {
            $rs.SessionStateProxy.LanguageMode = [System.Management.Automation.PSLanguageMode]::ConstrainedLanguage
        }
    }

    function Import-TrustedSystem32Module {
        param([string]$ModuleName)
        if ([string]::IsNullOrWhiteSpace($ModuleName)) { return $false }
        if ($script:LoadedModules.Contains($ModuleName)) { return $false }
        if ($script:DeniedModules.Contains($ModuleName)) { return $false }
        $trustedPath = Resolve-TrustedModulePath -ModuleName $ModuleName
        if ($null -eq $trustedPath) { return $false }

        [System.Environment]::SetEnvironmentVariable('PSModulePath', $script:SysModulesRoot, 'Process')
        $rs.SessionStateProxy.LanguageMode = [System.Management.Automation.PSLanguageMode]::FullLanguage
        try {
            [void](Invoke-CapturedHandle -Handle $script:hImportModule -Parameters @{
                Name        = $trustedPath
                Global      = $true
                ErrorAction = 'Stop'
            })
            # Snapshot functions & aliases introduced by trusted module into baseline so cleanup keeps them
            foreach ($f in (Invoke-CapturedHandle -Handle $script:hGetChildItem -Parameters @{ Path = 'Function:\'; ErrorAction = 'SilentlyContinue' })) {
                [void]$script:BaselineFunctions.Add([string]$f.Name)
            }
            foreach ($a in (Invoke-CapturedHandle -Handle $script:hGetChildItem -Parameters @{ Path = 'Alias:\'; ErrorAction = 'SilentlyContinue' })) {
                [void]$script:BaselineAliases.Add([string]$a.Name)
            }
            [void]$script:LoadedModules.Add($ModuleName)
            return $true
        } finally {
            Lock-Runspace
        }
    }

    # --- L1b Official PowerShell 5.1 AST Validator (Rules A1-A7) ---

    function Resolve-CommandName {
        param([string]$RawName)
        if ([string]::IsNullOrWhiteSpace($RawName)) { return '' }
        $name = $RawName.Trim()
        $slashIdx = $name.LastIndexOf('\')
        if ($slashIdx -ge 0 -and $slashIdx -lt ($name.Length - 1)) {
            $name = $name.Substring($slashIdx + 1)
        }
        if ($script:BuiltinAliasMap.ContainsKey($name)) {
            return $script:BuiltinAliasMap[$name]
        }
        return $name
    }

    function Resolve-ParamPrefix {
        param(
            [string]$ParamName,
            [string[]]$Candidates
        )
        foreach ($c in $Candidates) {
            if ($c.Equals($ParamName, [System.StringComparison]::OrdinalIgnoreCase)) {
                return @{ matched = $c; ambiguous = $false }
            }
        }
        $hits = @($Candidates | Where-Object { $_.StartsWith($ParamName, [System.StringComparison]::OrdinalIgnoreCase) })
        if ($hits.Count -eq 1) {
            return @{ matched = $hits[0]; ambiguous = $false }
        }
        if ($hits.Count -gt 1) {
            return @{ matched = $null; ambiguous = $true }
        }
        return @{ matched = $null; ambiguous = $false }
    }

    function ConvertFrom-IntSegment {
        param([string]$Seg)
        if ([string]::IsNullOrWhiteSpace($Seg)) { return $null }
        try {
            if ($Seg -match '^(?i)0x([0-9a-f]+)$') {
                return [System.Convert]::ToUInt64($Matches[1], 16)
            }
            if ($Seg -match '^0([0-7]+)$') {
                return [System.Convert]::ToUInt64($Matches[1], 8)
            }
            if ($Seg -match '^[0-9]+$') {
                return [System.Convert]::ToUInt64($Seg, 10)
            }
        } catch {
            return $null
        }
        return $null
    }

    function Test-IsLoopbackOrUnspecifiedTarget {
        param([string]$RawTarget)
        if ([string]::IsNullOrWhiteSpace($RawTarget)) { return $true }
        $clean = $RawTarget.Trim()
        if ($clean.StartsWith('[') -and $clean.EndsWith(']') -and $clean.Length -ge 2) {
            $clean = $clean.Substring(1, $clean.Length - 2)
        }
        $pctIdx = $clean.IndexOf('%')
        if ($pctIdx -ge 0) {
            $clean = $clean.Substring(0, $pctIdx)
        }
        $noTrailingDot = $clean.TrimEnd('.')
        if ([string]::IsNullOrWhiteSpace($noTrailingDot)) { return $true }
        $lower = $noTrailingDot.ToLowerInvariant()
        if ($lower -eq 'localhost' -or $lower.EndsWith('.localhost') -or $lower -eq 'ip6-localhost' -or $lower -eq 'ip6-loopback') {
            return $true
        }

        # Check .NET IPAddress parsing (covers IPv6, IPv4-mapped IPv6, shorthand 127.1, decimal/hex/octal)
        $ip = $null
        if ([System.Net.IPAddress]::TryParse($noTrailingDot, [ref]$ip)) {
            if ($ip.IsIPv4MappedToIPv6) {
                $ip = $ip.MapToIPv4()
            }
            if ([System.Net.IPAddress]::IsLoopback($ip)) { return $true }
            if ($ip.Equals([System.Net.IPAddress]::Any) -or $ip.Equals([System.Net.IPAddress]::IPv6Any)) { return $true }
            if ($ip.AddressFamily -eq [System.Net.Sockets.AddressFamily]::InterNetwork) {
                $b0 = $ip.GetAddressBytes()[0]
                if ($b0 -eq 127 -or $b0 -eq 0) { return $true }
            }
            return $false
        }

        # Fallback POSIX inet_aton parser for mixed hex/octal/shorthand IPv4 forms
        $parts = $noTrailingDot.Split('.')
        if ($parts.Count -ge 1 -and $parts.Count -le 4) {
            $nums = @()
            $allNum = $true
            foreach ($p in $parts) {
                $v = ConvertFrom-IntSegment -Seg $p
                if ($null -eq $v) { $allNum = $false; break }
                $nums += $v
            }
            if ($allNum) {
                [uint64]$val = 0
                $valid = $true
                switch ($nums.Count) {
                    1 {
                        if ($nums[0] -gt 0xFFFFFFFF) { $valid = $false } else { $val = $nums[0] }
                    }
                    2 {
                        if ($nums[0] -gt 0xFF -or $nums[1] -gt 0xFFFFFF) { $valid = $false }
                        else { $val = ($nums[0] -shl 24) -bor $nums[1] }
                    }
                    3 {
                        if ($nums[0] -gt 0xFF -or $nums[1] -gt 0xFF -or $nums[2] -gt 0xFFFF) { $valid = $false }
                        else { $val = ($nums[0] -shl 24) -bor ($nums[1] -shl 16) -bor $nums[2] }
                    }
                    4 {
                        if ($nums[0] -gt 0xFF -or $nums[1] -gt 0xFF -or $nums[2] -gt 0xFF -or $nums[3] -gt 0xFF) { $valid = $false }
                        else { $val = ($nums[0] -shl 24) -bor ($nums[1] -shl 16) -bor ($nums[2] -shl 8) -bor $nums[3] }
                    }
                }
                if ($valid) {
                    $hi = ($val -shr 24) -band 0xFF
                    if ($hi -eq 127 -or $hi -eq 0) { return $true }
                }
            }
        }
        return $false
    }

    function Get-AddressKey {
        param([System.Net.IPAddress]$Address)
        if ($Address.IsIPv4MappedToIPv6) { $Address = $Address.MapToIPv4() }
        # Compare the address bytes independently of IPv6 zone identifiers.
        return [System.BitConverter]::ToString($Address.GetAddressBytes())
    }

    function Get-LocalNetworkSnapshot {
        $local = [System.Collections.Generic.HashSet[string]]::new()
        foreach ($adapter in [System.Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
            $properties = $adapter.GetIPProperties()
            foreach ($address in $properties.UnicastAddresses) {
                [void]$local.Add((Get-AddressKey $address.Address))
            }
        }
        return @{ addresses = $local }
    }

    function Test-ExternalProbeTarget {
        param([string]$Target, $LocalNetwork)
        if (Test-IsLoopbackOrUnspecifiedTarget -RawTarget $Target) { return $false }
        $clean = $Target.Trim()
        if ($clean.StartsWith('[') -and $clean.EndsWith(']') -and $clean.Length -ge 2) {
            $clean = $clean.Substring(1, $clean.Length - 2)
        }
        $pctIdx = $clean.IndexOf('%')
        if ($pctIdx -ge 0) {
            $clean = $clean.Substring(0, $pctIdx)
        }
        $clean = $clean.TrimEnd('.')
        if ([string]::IsNullOrWhiteSpace($clean)) { return $false }
        $address = $null
        if ([System.Net.IPAddress]::TryParse($clean, [ref]$address)) {
            return (-not $LocalNetwork.addresses.Contains((Get-AddressKey $address)))
        }
        if ($clean.Split('.')[0] -ieq [System.Environment]::MachineName) { return $false }
        return $true
    }

    function Resolve-ProbeEndpoint {
        param(
            [string]$Target,
            $LocalNetwork,
            [scriptblock]$Resolver = { param($Name) [System.Net.Dns]::GetHostAddresses($Name) }
        )
        # Accept literals in canonical numeric form, retaining the IPv6 zone for execution.
        $clean = $Target.Trim()
        if ($clean.StartsWith('[') -and $clean.EndsWith(']')) {
            $clean = $clean.Substring(1, $clean.Length - 2)
        }
        $literal = $null
        if ([System.Net.IPAddress]::TryParse($clean.TrimEnd('.'), [ref]$literal)) {
            $addresses = @($literal)
        } else {
            try { $addresses = @(& $Resolver $clean) } catch {
                throw "无法解析探测目标「$Target」：$($_.Exception.Message)"
            }
            if ($addresses.Count -eq 0) { throw "无法解析探测目标「$Target」：未获得地址。" }
        }
        foreach ($address in $addresses) {
            if (-not (Test-ExternalProbeTarget -Target $address.ToString() -LocalNetwork $LocalNetwork)) {
                return $null
            }
        }
        # One numeric destination per requested target. Never pass a checked hostname back to a cmdlet.
        return $addresses[0].ToString()
    }

    function Resolve-ProbeEndpointCode {
        param([string]$Code, $Targets, $LocalNetwork, [scriptblock]$Resolver)
        $boundCode = $Code
        $resolveParams = @{ LocalNetwork = $LocalNetwork }
        if ($null -ne $Resolver) { $resolveParams['Resolver'] = $Resolver }
        foreach ($entry in @($Targets | Sort-Object { $_.ast.Extent.StartOffset } -Descending)) {
            $addresses = foreach ($value in $entry.values) {
                $bound = Resolve-ProbeEndpoint -Target $value @resolveParams
                if ($null -eq $bound) {
                    return @{ ok = $false; rule = 'A7'; reason = $entry.reason }
                }
                "'$bound'"
            }
            $extent = $entry.ast.Extent
            $boundCode = $boundCode.Remove($extent.StartOffset, $extent.EndOffset - $extent.StartOffset)
            $boundCode = $boundCode.Insert($extent.StartOffset, ($addresses -join ','))
        }
        return @{ ok = $true; code = $boundCode }
    }

    function Get-StaticString {
        param([System.Management.Automation.Language.Ast]$Expr)
        if ($Expr -is [System.Management.Automation.Language.StringConstantExpressionAst]) {
            return , @([string]$Expr.Value)
        }
        if ($Expr -is [System.Management.Automation.Language.ConstantExpressionAst]) {
            return , @([string]$Expr.Value)
        }
        if ($Expr -is [System.Management.Automation.Language.ArrayLiteralAst]) {
            $vals = @()
            foreach ($el in $Expr.Elements) {
                if ($el -is [System.Management.Automation.Language.StringConstantExpressionAst]) {
                    $vals += [string]$el.Value
                } elseif ($el -is [System.Management.Automation.Language.ConstantExpressionAst]) {
                    $vals += [string]$el.Value
                } else {
                    return $null
                }
            }
            return , $vals
        }
        return $null
    }

    function Test-ScriptAst {
        param(
            [string]$Code,
            [bool]$Offline,
            [switch]$FinalPass,
            [scriptblock]$ProbeResolver
        )
        $probeTargets = [System.Collections.Generic.List[hashtable]]::new()
        $tokens = $null
        $parseErrors = $null
        $ast = [System.Management.Automation.Language.Parser]::ParseInput($Code, [ref]$tokens, [ref]$parseErrors)
        if ($null -ne $parseErrors -and $parseErrors.Count -gt 0) {
            return @{
                ok     = $false
                rule   = 'SYNTAX'
                reason = "PowerShell 语法解析失败：$($parseErrors[0].Message)"
            }
        }

        # A1: RedirectionAst and stop-parsing token `--%`
        $redirs = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.RedirectionAst] }, $true)
        if ($redirs.Count -gt 0) {
            return @{
                ok     = $false
                rule   = 'A1'
                reason = '禁止文件重定向（>、>>、2>、*> 等），请改用管道输出。'
            }
        }
        foreach ($tok in $tokens) {
            if ($tok.Text -eq '--%' -and
                $tok.Kind -ne [System.Management.Automation.Language.TokenKind]::StringLiteral -and
                $tok.Kind -ne [System.Management.Automation.Language.TokenKind]::StringExpandable -and
                $tok.Kind -ne [System.Management.Automation.Language.TokenKind]::Comment) {
                return @{
                    ok     = $false
                    rule   = 'A1'
                    reason = '禁止使用停止解析符 --%，请使用标准 PowerShell 参数写法。'
                }
            }
        }

        # A2: UsingStatementAst and [scriptblock]::Create
        $usings = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.UsingStatementAst] }, $true)
        if ($usings.Count -gt 0) {
            return @{
                ok     = $false
                rule   = 'A2'
                reason = '禁止 using 导入语句，系统内置诊断模块会自动按需加载。'
            }
        }
        $invokes = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.InvokeMemberExpressionAst] }, $true)
        foreach ($inv in $invokes) {
            $memberName = if ($inv.Member -is [System.Management.Automation.Language.StringConstantExpressionAst]) { $inv.Member.Value } else { '' }
            if ($memberName -ieq 'Create' -and $inv.Expression -is [System.Management.Automation.Language.TypeExpressionAst]) {
                $typeName = $inv.Expression.TypeName.Name
                if ($typeName -match '(?i)(^|\.)scriptblock$') {
                    return @{
                        ok     = $false
                        rule   = 'A2'
                        reason = '禁止动态构造脚本块（[scriptblock]::Create），写操作或外部命令请改用 runbook。'
                    }
                }
            }
        }

        # A3: FunctionDefinitionAst targeting global:/script: or shadowing built-in commands
        $funcs = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)
        $localFunctions = @{}
        foreach ($fn in $funcs) {
            $fnName = [string]$fn.Name
            if ($fnName -match '(?i)^(global|script):') {
                return @{
                    ok     = $false
                    rule   = 'A3'
                    reason = "禁止声明全局或脚本级函数（$fnName）。"
                }
            }
            $baseFn = $fnName -replace '(?i)^(local|private):', ''
            $localFunctions[$baseFn] = $true
            if ($script:KnownCommandNames.Contains($baseFn) -or
                $script:AllowedNonGet.Contains($baseFn) -or
                $script:DeniedGet.Contains($baseFn) -or
                $script:BuiltinAliasMap.ContainsKey($baseFn)) {
                return @{
                    ok     = $false
                    rule   = 'A3'
                    reason = "禁止重定义或遮蔽内置命令（$baseFn）。"
                }
            }
        }

        # A3: inspect nested assignment targets as well as a single variable.
        $writes = $ast.FindAll({ param($n)
            $n -is [System.Management.Automation.Language.AssignmentStatementAst] -or
            $n -is [System.Management.Automation.Language.ForEachStatementAst] -or
            ($n -is [System.Management.Automation.Language.UnaryExpressionAst] -and
                $n.TokenKind -in @('PlusPlus', 'MinusMinus', 'PostfixPlusPlus', 'PostfixMinusMinus'))
        }, $true)
        foreach ($write in $writes) {
            $lhs = if ($write -is [System.Management.Automation.Language.AssignmentStatementAst]) {
                $write.Left
            } elseif ($write -is [System.Management.Automation.Language.ForEachStatementAst]) {
                $write.Variable
            } else { $write.Child }
            foreach ($var in $lhs.FindAll({ param($n) $n -is [System.Management.Automation.Language.VariableExpressionAst] }, $true)) {
                $vp = [string]$var.VariablePath.UserPath
                if ($vp -match '^(?:(?:local|global|script|private):)?PSDefaultParameterValues$') {
                    # Only common diagnostics defaults are independent of an individual cmdlet's aliases.
                    if ($lhs -isnot [System.Management.Automation.Language.IndexExpressionAst] -or
                        $lhs.Index -isnot [System.Management.Automation.Language.StringConstantExpressionAst] -or
                        $lhs.Index.Value -notmatch '^[^:]+:(Verbose|Debug|ErrorAction|WarningAction|InformationAction)$') {
                        return @{ ok = $false; rule = 'A4'; reason = '禁止通过 $PSDefaultParameterValues 预设或整表覆盖受检参数，请直接在对应命令中显式传参。' }
                    }
                }
                if ($vp -eq 'env:PSModulePath' -or ($var.VariablePath.IsDriveQualified -and $vp -notmatch '^env:')) {
                    return @{ ok = $false; rule = 'A3'; reason = '禁止覆写模块路径或受保护驱动器作用域，请改用无作用域前缀的局部变量。' }
                }
            }
        }

        # Inspect every CommandAst for A2, A4, A5, A6, A7
        $localNetwork = $null
        $commands = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true)
        foreach ($cmd in $commands) {
            $elements = $cmd.CommandElements
            if ($null -eq $elements -or $elements.Count -eq 0) { continue }
            $headEl = $elements[0]

            # A2: Dynamic call operator (& / .) or non-static command name
            if ($cmd.InvocationOperator -eq [System.Management.Automation.Language.TokenKind]::Ampersand -or
                $cmd.InvocationOperator -eq [System.Management.Automation.Language.TokenKind]::Dot) {
                if ($headEl -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                    return @{
                        ok     = $false
                        rule   = 'A2'
                        reason = '禁止动态调用运算符（& / .）执行变量或表达式，写操作或外部命令请改用 runbook。'
                    }
                }
            } elseif ($headEl -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                return @{
                    ok     = $false
                    rule   = 'A2'
                    reason = '命令名必须为静态常量，禁止动态拼装命令名。'
                }
            }

            $rawName = [string]$headEl.Value
            $cmdInfo = $script:VisibleCommandInfo[$rawName]
            $normName = if ($null -ne $cmdInfo) { $cmdInfo.Name } else { Resolve-CommandName -RawName $rawName }

            if ($script:DynamicOrExternalDeny.Contains($normName)) {
                return @{
                    ok     = $false
                    rule   = 'A2'
                    reason = "禁止调用 $normName；写操作或外部命令请改用 runbook 交队员确认执行。"
                }
            }

            # Direct block for special denied Get-* commands (with actionable hints)
            if ($script:DeniedGet.Contains($normName)) {
                $hint = switch -Exact ($normName) {
                    'Get-WmiObject' { '已禁用旧式 WMI 命令 Get-WmiObject，请改用 Get-CimInstance。' }
                    'Get-Content'   { '已禁用 Get-Content 读本地文件，请改用 read 或 ffgrep 工具。' }
                    'Get-Clipboard' { '禁止自动读取用户剪贴板（Get-Clipboard）。' }
                    'Get-Credential'{ '禁止触发交互凭据弹窗（Get-Credential）。' }
                    'Get-Certificate' { 'Get-Certificate 具备签发写入副作用；读取本机已装证书请改用 Get-ChildItem Cert:\LocalMachine\My。' }
                    'Get-StorageDiagnosticInfo' { '已禁用写入诊断包的 Get-StorageDiagnosticInfo，请改用 Get-Disk、Get-Volume 或 Get-StorageReliabilityCounter。' }
                    'Get-StorageDiagnosticInfoInternal' { '已禁用写入诊断包的 Get-StorageDiagnosticInfoInternal。' }
                    'Get-DeliveryOptimizationLog' { '已禁用会刷写磁盘日志的 Get-DeliveryOptimizationLog。' }
                    default { "命令 $normName 在只读诊断沙箱中被禁用；查本地文件请改用 read/ls/fffind/ffgrep。" }
                }
                return @{
                    ok     = $false
                    rule   = 'A2'
                    reason = $hint
                }
            }

            # Direct block for BitLocker module commands with dedicated tool pointer
            if (-not $localFunctions.ContainsKey($rawName) -and
                ($rawName -match '^(?i)BitLocker\\' -or $normName -match '^(?i)[A-Za-z]+-BitLocker')) {
                return @{
                    ok     = $false
                    rule   = 'A2'
                    reason = '已禁用 BitLocker 模块命令，查询卷加密状态、保护器或解锁请改用专用 bitlocker 工具。'
                }
            }

            if ($FinalPass -and $null -eq $cmdInfo -and -not $localFunctions.ContainsKey($rawName)) {
                return @{
                    ok     = $false
                    rule   = 'A2'
                    reason = "当前只读运行空间未开放命令 $rawName（仅支持受控只读 Get-* 与内置白名单命令；写操作或外部命令请改用 runbook）。"
                }
            }

            # A4: Block Splatting (`@params`) on commands so parameters cannot bypass A5/A6/A7
            for ($i = 1; $i -lt $elements.Count; $i++) {
                $el = $elements[$i]
                if ($el -is [System.Management.Automation.Language.VariableExpressionAst] -and $el.Splatted) {
                    return @{
                        ok     = $false
                        rule   = 'A4'
                        reason = '受检查询命令须显式写出静态参数，禁止使用 @ 参数展开（Splatting）。'
                    }
                }
            }

            $isNetProbe = $normName -in @('Test-Connection', 'Test-NetConnection', 'Resolve-DnsName')
            $isCimCmd = $normName -in @('Get-CimInstance', 'Get-CimAssociatedInstance')
            if ($isNetProbe -and $Offline) {
                return @{ ok = $false; rule = 'A7'; reason = "当前处于离线模式（CST_OFFLINE=1），已关闭网络发包探针 $normName。" }
            }
            # Pending modules are checked against their own CommandInfo after import.
            if ($null -eq $cmdInfo) { continue }

            $namedParams = @()
            $positionals = @()
            $metadata = $null
            for ($idx = 1; $idx -lt $elements.Count; $idx++) {
                $el = $elements[$idx]
                if ($el -isnot [System.Management.Automation.Language.CommandParameterAst]) {
                    $positionals += $el
                    continue
                }
                if ($null -eq $metadata) {
                    $metadata = $cmdInfo.Parameters
                    $canonical = @{}
                    foreach ($parameter in $metadata.Values) {
                        $canonical[$parameter.Name] = $parameter.Name
                        foreach ($alias in $parameter.Aliases) { $canonical[$alias] = $parameter.Name }
                    }
                }
                $pn = [string]$el.ParameterName
                $pName = $canonical[$pn]
                if (-not $pName) {
                    $prefix = Resolve-ParamPrefix -ParamName $pn -Candidates @($metadata.Keys)
                    $pName = $prefix.matched
                    if (-not $pName) {
                        $names = @($canonical.Keys | Where-Object { $_.StartsWith($pn, [System.StringComparison]::OrdinalIgnoreCase) } |
                            ForEach-Object { $canonical[$_] } | Sort-Object -Unique)
                        if ($names.Count -eq 1) { $pName = $names[0] }
                        elseif ($isNetProbe -or $isCimCmd -or
                            @($names | Where-Object { $_ -in $script:RemoteParamDeny }).Count -gt 0) {
                            return @{ ok = $false; rule = 'A4'; reason = "参数 -$pn 无法唯一匹配，请写出完整参数名。" }
                        }
                    }
                }
                if ($pName -in $script:RemoteParamDeny -and
                    -not ($pName -eq 'ComputerName' -and $normName -in @('Test-Connection', 'Test-NetConnection'))) {
                    return @{ ok = $false; rule = 'A6'; reason = "pwsh 仅限查询本机状态，禁止跨机远程管理参数 -$pn。" }
                }
                $pArg = $el.Argument
                if ($null -eq $pArg -and $pName -and -not $metadata[$pName].SwitchParameter -and
                    ($idx + 1) -lt $elements.Count -and
                    $elements[$idx + 1] -isnot [System.Management.Automation.Language.CommandParameterAst]) {
                    $pArg = $elements[++$idx]
                }
                $namedParams += @{ name = $pName; arg = $pArg }
            }

            # A5: Static ClassName/ResultClassName/Association/Query and WMI file-class block for Get-CimInstance / Get-CimAssociatedInstance
            if ($isCimCmd) {
                $hasClassName = $false
                $hasResultClassName = $false
                $hasAssociation = $false
                $hasQuery = $false
                $hasInputObject = $false
                foreach ($np in $namedParams) {
                    $resolved = $np.name
                    if ($resolved -eq 'ClassName' -or $resolved -eq 'ResultClassName') {
                        $hasClassName = $true
                        if ($resolved -eq 'ResultClassName') { $hasResultClassName = $true }
                        if ($null -eq $np.arg -or $np.arg -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = "$normName -$resolved 必须使用静态字面量类名，禁止动态拼接或变量传参。"
                            }
                        }
                        $clsVal = ([string]$np.arg.Value).Trim()
                        if ($clsVal -notmatch '^[A-Za-z_][A-Za-z0-9_]*$' -or $clsVal -match $script:DeniedWmiClassRegex) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = 'WMI 查询必须指定具体的非文件类名；查本地文件请改用 read、ls、fffind、ffgrep。'
                            }
                        }
                    } elseif ($resolved -eq 'Association') {
                        $hasAssociation = $true
                        if ($null -eq $np.arg -or $np.arg -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = "$normName -Association 必须使用静态字面量关联类名，禁止动态拼接或变量传参。"
                            }
                        }
                        $assocVal = ([string]$np.arg.Value).Trim()
                        if ($assocVal -notmatch '^[A-Za-z_][A-Za-z0-9_]*$' -or $assocVal -match $script:DeniedWmiClassRegex) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = 'WMI 查询必须指定具体的非文件关联类名；查本地文件请改用 read、ls、fffind、ffgrep。'
                            }
                        }
                    } elseif ($resolved -eq 'Query') {
                        $hasQuery = $true
                        if ($null -eq $np.arg -or $np.arg -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = "$normName -Query 必须使用静态字面量 WQL，禁止动态拼接或变量传参。"
                            }
                        }
                        $qVal = [string]$np.arg.Value
                        if ($qVal -notmatch '^\s*SELECT\s' -or $qVal -match $script:DeniedWmiClassRegex) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = 'WQL 仅允许对具体非文件类执行 SELECT；查本地文件请改用 read、ls、fffind、ffgrep。'
                            }
                        }
                    } elseif ($resolved -eq 'InputObject') {
                        $hasInputObject = $true
                    } elseif ($resolved -eq 'ResourceUri') {
                        return @{ ok = $false; rule = 'A5'; reason = 'WMI 查询须指定具体的本机类或 SELECT 查询，禁止使用 -ResourceUri。' }
                    }
                }
                # Get-CimAssociatedInstance must declare explicit static -ResultClassName and cannot pass file associations positionally
                if ($normName -ieq 'Get-CimAssociatedInstance') {
                    if (-not $hasResultClassName) {
                        return @{
                            ok     = $false
                            rule   = 'A5'
                            reason = 'Get-CimAssociatedInstance 必须显式指定静态字面量 -ResultClassName，防止经关联类绕过本地文件类拦截。'
                        }
                    }
                    $assocIndex = if ($hasInputObject) { 0 } else { 1 }
                    if (-not $hasAssociation -and $positionals.Count -gt $assocIndex) {
                        $posAssoc = $positionals[$assocIndex]
                        if ($posAssoc -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = 'Get-CimAssociatedInstance 关联类名必须为静态字面量。'
                            }
                        }
                        $assocVal = ([string]$posAssoc.Value).Trim()
                        if ($assocVal -notmatch '^[A-Za-z_][A-Za-z0-9_]*$' -or $assocVal -match $script:DeniedWmiClassRegex) {
                            return @{
                                ok     = $false
                                rule   = 'A5'
                                reason = 'WMI 查询必须指定具体的非文件关联类名；查本地文件请改用 read、ls、fffind、ffgrep。'
                            }
                        }
                    }
                }
                # Positional argument 0 maps to -ClassName for Get-CimInstance when neither -ClassName/-Query/-InputObject is given
                if ($normName -ieq 'Get-CimInstance' -and -not $hasClassName -and -not $hasQuery -and -not $hasInputObject -and $positionals.Count -gt 0) {
                    $pos0 = $positionals[0]
                    if ($pos0 -isnot [System.Management.Automation.Language.StringConstantExpressionAst]) {
                        return @{
                            ok     = $false
                            rule   = 'A5'
                            reason = 'Get-CimInstance 类名必须为静态字面量，禁止动态拼接或变量传参。'
                        }
                    }
                    $clsVal = ([string]$pos0.Value).Trim()
                    if ($clsVal -notmatch '^[A-Za-z_][A-Za-z0-9_]*$' -or $clsVal -match $script:DeniedWmiClassRegex) {
                        return @{
                            ok     = $false
                            rule   = 'A5'
                            reason = 'WMI 查询必须指定具体的非文件类名；查本地文件请改用 read、ls、fffind、ffgrep。'
                        }
                    }
                }
            }

            # A7: Network probe offline, count/AsJob limits, static target & loopback/local-host guard
            if ($isNetProbe) {
                if ($null -eq $localNetwork) {
                    try { $localNetwork = Get-LocalNetworkSnapshot } catch {
                        return @{ ok = $false; rule = 'A7'; reason = '无法核验本机网卡地址，已拒绝网络探测。' }
                    }
                }
                if ($normName -ieq 'Test-Connection') {
                    $targetAsts = @()
                    $hasNamedTarget = $false
                    foreach ($np in $namedParams) {
                        $resolved = $np.name
                        if ($resolved -eq 'AsJob') {
                            return @{ ok = $false; rule = 'A7'; reason = 'Test-Connection 禁止使用 -AsJob 后台作业模式。' }
                        }
                        if ($resolved -eq 'Source' -or $resolved -eq 'Credential') {
                            return @{ ok = $false; rule = 'A6'; reason = "Test-Connection 禁止使用远程发起或凭据参数 -$resolved。" }
                        }
                        if ($resolved -eq 'Count') {
                            if ($null -eq $np.arg -or $np.arg -isnot [System.Management.Automation.Language.ConstantExpressionAst]) {
                                return @{ ok = $false; rule = 'A7'; reason = 'Test-Connection -Count 必须为 1–4 之间的静态整数。' }
                            }
                            $cnt = 0
                            if (-not [int]::TryParse([string]$np.arg.Value, [ref]$cnt) -or $cnt -lt 1 -or $cnt -gt 4) {
                                return @{ ok = $false; rule = 'A7'; reason = "Test-Connection -Count 超出允许范围（1–4），当前为 $($np.arg.Value)。" }
                            }
                        }
                        if ($resolved -eq 'ComputerName') {
                            $hasNamedTarget = $true
                            $targetAsts += $np.arg
                        }
                    }
                    $targetPositionals = if ($hasNamedTarget) { 0 } else { 1 }
                    if ($positionals.Count -gt $targetPositionals) {
                        return @{ ok = $false; rule = 'A6'; reason = 'Test-Connection 不允许额外的位置参数，请仅指定本机发起的探测目标。' }
                    }
                    if (-not $hasNamedTarget -and $positionals.Count -gt 0) {
                        $targetAsts += $positionals[0]
                    }
                    if ($targetAsts.Count -eq 0) {
                        return @{ ok = $false; rule = 'A7'; reason = 'Test-Connection 必须指定静态字面量目标主机（网关、域名或公网地址）。' }
                    }
                    foreach ($tAst in $targetAsts) {
                        $vals = Get-StaticString -Expr $tAst
                        if ($null -eq $vals -or $vals.Count -eq 0) {
                            return @{ ok = $false; rule = 'A7'; reason = 'Test-Connection 目标主机须为静态字面量（可先查出网关地址，再以字面量传入或经 codemode 组合调用）。' }
                        }
                        $reason = '禁止探测本机、回环或未指定地址，仅允许探测网关与外部目标。'
                        foreach ($v in $vals) {
                            if (-not (Test-ExternalProbeTarget -Target $v -LocalNetwork $localNetwork)) {
                                return @{ ok = $false; rule = 'A7'; reason = $reason }
                            }
                        }
                        $probeTargets.Add(@{ ast = $tAst; values = $vals; reason = $reason })
                    }
                } elseif ($normName -ieq 'Test-NetConnection') {
                    $targetAsts = @()
                    $hasNamedTarget = $false
                    foreach ($np in $namedParams) {
                        if ($np.name -eq 'ComputerName') {
                            $hasNamedTarget = $true
                            $targetAsts += $np.arg
                        }
                    }
                    if (-not $hasNamedTarget -and $positionals.Count -gt 0) {
                        $targetAsts += $positionals[0]
                    }
                    if ($targetAsts.Count -eq 0) {
                        return @{ ok = $false; rule = 'A7'; reason = 'Test-NetConnection 必须指定静态字面量目标主机。' }
                    }
                    foreach ($tAst in $targetAsts) {
                        $vals = Get-StaticString -Expr $tAst
                        if ($null -eq $vals -or $vals.Count -ne 1 -or
                            $tAst -is [System.Management.Automation.Language.ArrayLiteralAst]) {
                            return @{ ok = $false; rule = 'A7'; reason = 'Test-NetConnection 目标主机须为单个静态字面量（可先查出地址，再以字面量传入或经 codemode 组合调用）。' }
                        }
                        $reason = '禁止探测本机、回环或未指定地址，仅允许探测网关与外部目标。'
                        if (-not (Test-ExternalProbeTarget -Target $vals[0] -LocalNetwork $localNetwork)) {
                            return @{ ok = $false; rule = 'A7'; reason = $reason }
                        }
                        $probeTargets.Add(@{ ast = $tAst; values = $vals; reason = $reason })
                    }
                } elseif ($normName -ieq 'Resolve-DnsName') {
                    $checkAsts = @()
                    $hasNamedName = $false
                    foreach ($np in $namedParams) {
                        if ($np.name -eq 'Name') {
                            $hasNamedName = $true
                            $checkAsts += @{ param = 'Name'; ast = $np.arg }
                        } elseif ($np.name -eq 'Server') {
                            $checkAsts += @{ param = 'Server'; ast = $np.arg }
                        } elseif ($np.name -in @('DohServer', 'DotServer')) {
                            return @{ ok = $false; rule = 'A7'; reason = '仅支持通过 -Server 指定自定义 DNS 服务器。' }
                        }
                    }
                    if (-not $hasNamedName -and $positionals.Count -gt 0) {
                        $checkAsts += @{ param = 'Name'; ast = $positionals[0] }
                    }
                    if (-not $hasNamedName -and $positionals.Count -eq 0) {
                        return @{ ok = $false; rule = 'A7'; reason = 'Resolve-DnsName 必须指定静态字面量目标主机。' }
                    }
                    foreach ($item in $checkAsts) {
                        $vals = Get-StaticString -Expr $item.ast
                        if ($null -eq $vals -or $vals.Count -eq 0) {
                            return @{ ok = $false; rule = 'A7'; reason = "Resolve-DnsName -$($item.param) 必须使用静态字面量。" }
                        }
                        $reason = if ($item.param -eq 'Server') {
                            '禁止将本机、回环或未指定地址指定为 DNS 服务器。'
                        } else { '禁止查询本机或回环名称与地址。' }
                        foreach ($v in $vals) {
                            if (-not (Test-ExternalProbeTarget -Target $v -LocalNetwork $localNetwork)) {
                                return @{ ok = $false; rule = 'A7'; reason = $reason }
                            }
                        }
                        if ($item.param -eq 'Server') {
                            $probeTargets.Add(@{ ast = $item.ast; values = $vals; reason = $reason })
                        }
                    }
                }
            }
        }

        if ($FinalPass -and $probeTargets.Count -gt 0) {
            return Resolve-ProbeEndpointCode -Code $Code -Targets $probeTargets -LocalNetwork $localNetwork -Resolver $ProbeResolver
        }
        return @{ ok = $true; code = $Code }
    }

    $script:RemoteParamDeny = @('ComputerName', 'CimSession', 'PSSession')

    # Initial Runspace preference baseline & lock (keeps turn 1 identical to post-reset turns)
    $rs.SessionStateProxy.SetVariable('ErrorActionPreference', 'Continue')
    $rs.SessionStateProxy.SetVariable('WarningPreference', 'Continue')
    $rs.SessionStateProxy.SetVariable('FormatEnumerationLimit', 16)
    Lock-Runspace
    $swInit.Stop()

    Write-ProtoFrame @{
        type            = 'ready'
        initMs          = [int64]$swInit.ElapsedMilliseconds
        pid             = $PID
        langMode        = $rs.SessionStateProxy.LanguageMode.ToString()
        visibleCommands = $script:VisibleCommandsCount
        hiddenCommands  = $script:HiddenCommandsCount
    }

    # Main JSON-Line request loop
    while ($null -ne ($line = [Console]::In.ReadLine())) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        $req = $null
        try {
            $req = $line | ConvertFrom-Json
        } catch {
            continue
        }
        if ($req.type -eq 'exit') { break }

        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $ok = $true
        $blocked = $false
        $rule = ''
        $outText = ''
        $errText = ''
        $newlyLoaded = @()
        $enteredRunspace = $false


        try {
            $code = [string]$req.code
            $offline = [bool]$req.offline

            # L1b Official AST Guard
            $pendingImport = $null -ne $req.needModules -and $req.needModules.Count -gt 0
            $astCheck = Test-ScriptAst -Code $code -Offline $offline -FinalPass:(-not $pendingImport)
            if (-not $astCheck.ok) {
                $ok = $false
                $blocked = $true
                $rule = [string]$astCheck.rule
                $errText = [string]$astCheck.reason
            } else {
                $enteredRunspace = $true
                # Controlled on-demand loading of trusted System32 modules
                if ($null -ne $req.needModules) {
                    foreach ($m in @($req.needModules)) {
                        $modName = [string]$m
                        if (Import-TrustedSystem32Module -ModuleName $modName) {
                            $newlyLoaded += $modName
                        }
                    }
                }

                # Recheck aliases, parameters and function names against the locked command set.
                $postCheck = if ($pendingImport) {
                    Test-ScriptAst -Code $code -Offline $offline -FinalPass
                } else { $astCheck }
                if (-not $postCheck.ok) {
                    $ok = $false
                    $blocked = $true
                    $rule = [string]$postCheck.rule
                    $errText = [string]$postCheck.reason
                } else {
                    # Execute user script inside ConstrainedLanguage + local scope
                    $ps = [System.Management.Automation.PowerShell]::Create()
                    $ps.Runspace = $rs
                    try {
                        # Format objects in the constrained runspace. Only strings cross into the protocol host.
                        [void]$ps.AddScript($postCheck.code, $true).AddCommand($script:hOutString).AddParameter('Width', 240).AddParameter('Stream')
                        $results = $ps.Invoke()
                        $errors = @($ps.Streams.Error | ForEach-Object { $_.ToString() })
                        $warnings = @($ps.Streams.Warning | ForEach-Object { "WARNING: $($_.Message)" })
                        $outText = ($results -join "`n").TrimEnd()
                        $diagLines = @()
                        if ($warnings.Count -gt 0) { $diagLines += $warnings }
                        if ($errors.Count -gt 0) { $diagLines += $errors }
                        if ($diagLines.Count -gt 0) {
                            $errText = ($diagLines -join "`n").TrimEnd()
                        }
                        if ($errors.Count -gt 0 -and [string]::IsNullOrEmpty($outText)) {
                            $ok = $false
                        }
                    } finally {
                        $ps.Dispose()
                    }
                }
            }
        } catch {
            $ok = $false
            $errText = $_.Exception.Message
        } finally {
            if (-not $script:RunspaceHealthy) { throw '受限运行空间上锁失败。' }
            if ($enteredRunspace) { Invoke-RunspaceCleanup }
        }

        $sw.Stop()
        Write-ProtoFrame @{
            id      = $req.id
            ok      = $ok
            blocked = $blocked
            rule    = $rule
            ms      = [int64]$sw.ElapsedMilliseconds
            loaded  = $newlyLoaded
            stdout  = $outText
            stderr  = $errText
        }
    }

    $rs.Dispose()
} catch {
    Write-ProtoFrame @{
        type   = 'init_error'
        reason = $_.Exception.Message
    }
    exit 1
}

param([Parameter(Mandatory)][string]$Bootstrap)
$ErrorActionPreference = 'Stop'

# Import just the trusted guard functions. Never launch the worker or send a probe.
$ast = [System.Management.Automation.Language.Parser]::ParseFile($Bootstrap, [ref]$null, [ref]$null)
foreach ($definition in $ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -in @(
        'ConvertFrom-IntSegment', 'Test-IsLoopbackOrUnspecifiedTarget', 'Get-AddressKey',
        'Test-ExternalProbeTarget', 'Resolve-ProbeEndpoint', 'Resolve-ProbeEndpointCode',
        'Get-StaticString', 'Resolve-ParamPrefix', 'Test-ScriptAst')
}, $true)) {
    . ([scriptblock]::Create($definition.Extent.Text))
}
$script:DynamicOrExternalDeny = [System.Collections.Generic.HashSet[string]]::new()
$script:DeniedGet = [System.Collections.Generic.HashSet[string]]::new()
$script:RemoteParamDeny = @('ComputerName', 'CimSession', 'PSSession')
$script:VisibleCommandInfo = @{}
foreach ($name in @('Test-Connection', 'Test-NetConnection', 'Resolve-DnsName')) {
    $script:VisibleCommandInfo[$name] = Get-Command $name
}
$script:LocalAddresses = [System.Collections.Generic.HashSet[string]]::new()
[void]$script:LocalAddresses.Add((Get-AddressKey ([ipaddress]'192.0.2.99')))
function Get-LocalNetworkSnapshot { return @{ addresses = $script:LocalAddresses } }

$script:Lookups = @{}
$resolver = { param($Name)
    $script:Lookups[$Name]++
    switch ($Name) {
        'external.test' {
            if ($script:Lookups[$Name] -gt 1) { return [ipaddress]'127.0.0.3' }
            [ipaddress]'192.0.2.10'
            [ipaddress]'2001:db8::10'
        }
        'v6.test' { [ipaddress]'2001:db8::20' }
        'local.test' { [ipaddress]'192.0.2.99' }
        'loop.test' { [ipaddress]'::1' }
        'mixed.test' { [ipaddress]'192.0.2.10'; [ipaddress]'::ffff:127.0.0.9' }
        'empty.test' { [ipaddress]'::' }
        'zero.test' { [ipaddress]'0.0.0.0' }
        default { throw 'fixture DNS resolution failure' }
    }
}

# Verify actual argument binding and native result shape with no-network stand-ins.
Set-Item Function:\Test-Connection {
    param([string[]]$ComputerName, [int]$Count)
    foreach ($target in $ComputerName) { [pscustomobject]@{ Address = $target; Count = $Count } }
}
Set-Item Function:\Test-NetConnection {
    param([string]$ComputerName, [int]$Port)
    [pscustomobject]@{ RemoteAddress = [ipaddress]$ComputerName; RemotePort = $Port; TcpTestSucceeded = $true }
}
Set-Item Function:\Resolve-DnsName {
    param([string]$Name, [string[]]$Server)
    [pscustomobject]@{ Name = $Name; Server = $Server }
}
function Invoke-BoundScript([string]$Code) {
    $check = Test-ScriptAst -Code $Code -Offline $false -FinalPass -ProbeResolver $resolver
    if (-not $check.ok) { throw "Guard rejected fixture: $($check.rule) $($check.reason)" }
    & ([scriptblock]::Create($check.code))
}

$source = "Test-Connection -ComputerName:'external.test','v6.test' -Count 2; Test-NetConnection 'v6.test' -Port 443; Resolve-DnsName -Name 'local.test' -Server 'v6.test','192.0.2.30'"
$pre = Test-ScriptAst -Code $source -Offline $false -ProbeResolver $resolver
if (-not $pre.ok -or $script:Lookups.Count -ne 0) { throw 'pre-import pass performed a lookup' }
$ping1, $ping2, $tcp, $dns = Invoke-BoundScript $source
if ($ping1.Address -ne '192.0.2.10' -or $ping1.Count -ne 2 -or $ping2.Address -ne '2001:db8::20' -or
    $tcp.RemoteAddress.ToString() -ne '2001:db8::20' -or $tcp.RemotePort -ne 443 -or -not $tcp.TcpTestSucceeded -or
    $dns.Name -ne 'local.test' -or ($dns.Server -join ',') -ne '2001:db8::20,192.0.2.30' -or
    $script:Lookups['external.test'] -ne 1 -or $script:Lookups.ContainsKey('local.test')) {
    throw 'validated addresses, literal query name, port, or array binding changed'
}

foreach ($target in 'local.test', 'loop.test', 'mixed.test', 'empty.test', 'zero.test') {
    foreach ($probe in "Test-Connection '$target'", "Test-NetConnection '$target' -Port 443", "Resolve-DnsName example.test -Server '$target'") {
        $check = Test-ScriptAst -Code $probe -Offline $false -FinalPass -ProbeResolver $resolver
        if ($check.ok -or $check.rule -ne 'A7') { throw "unsafe synthetic DNS answer accepted: $probe" }
    }
}
foreach ($probe in 'Test-Connection unavailable.test', 'Test-NetConnection unavailable.test -Port 443', 'Resolve-DnsName example.test -Server unavailable.test') {
    $reason = try { $null = Test-ScriptAst -Code $probe -Offline $false -FinalPass -ProbeResolver $resolver; '' } catch { $_.Exception.Message }
    if ($reason -notlike '*fixture DNS resolution failure*') { throw "DNS failure was lost: $probe" }
}

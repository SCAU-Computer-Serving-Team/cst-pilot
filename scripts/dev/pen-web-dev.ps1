<#
.SYNOPSIS
    CST Pilot Pen 画布 Web 开发调试统一启动与桥接控制器。
    支持三种入口：
      1. 单独启动 Web 端调试（-Mode standalone，默认连接仓库根目录，行为与 pi-web.cmd 一致）
      2. 桌面端 Shift+网页 移交（-Mode desktop-handoff -BackendPort <port> -Ticket <ticket>）
      3. Pen 画布未连接页点击按钮经 cst-pilot-dev://start-web 协议拉起（-ProtocolUri <uri>）
#>
[CmdletBinding()]
param(
    [ValidateSet('standalone', 'desktop-handoff')]
    [string]$Mode = 'standalone',
    [int]$BackendPort = 18432,
    [int]$FrontendPort = 18431,
    [string]$Ticket = '',
    [string]$KitRoot = '',
    [string]$ProtocolUri = '',
    [switch]$Stop,
    [switch]$NoProtocolEnsure
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$stateDir = Join-Path $repoRoot '.state'
$bridgeStateFile = Join-Path $stateDir 'pen-dev-bridge.json'
$pidFile = Join-Path $stateDir 'pen-dev-pids.json'
$serverLogFile = Join-Path $stateDir 'pen-dev-server.log'
$viteLogFile = Join-Path $stateDir 'pen-dev-vite.log'
$frontendDir = Join-Path $repoRoot 'src\web\frontend'
$protocolScript = Join-Path $PSScriptRoot 'pen-protocol.ps1'

New-Item -ItemType Directory -Force -Path $stateDir | Out-Null

# 严格白名单解析自定义协议参数，拒绝任意命令注入
if ($ProtocolUri) {
    $normalized = $ProtocolUri.Trim().TrimEnd('/').ToLowerInvariant()
    switch ($normalized) {
        'cst-pilot-dev://start-web' {
            $Mode = 'standalone'
        }
        'cst-pilot-dev://stop-web' {
            $Stop = $true
        }
        default {
            throw "拒绝未授权的协议指令：$ProtocolUri"
        }
    }
}

# Start-Process joins ArgumentList with spaces. Windows paths cannot contain
# quotes; double trailing backslashes before the closing quote (e.g. C:\).
function Format-QuotedNativePath([string]$Path) {
    return '"' + ($Path -replace '(\\+)$', '$1$1') + '"'
}

function Test-HttpOk {
    param([string]$Url, [int]$TimeoutMs = 900)
    try {
        $req = [System.Net.HttpWebRequest]::Create($Url)
        $req.Method = 'GET'
        $req.Timeout = $TimeoutMs
        $req.ReadWriteTimeout = $TimeoutMs
        $resp = $req.GetResponse()
        try {
            return ([int]$resp.StatusCode -lt 500)
        } finally {
            $resp.Close()
        }
    } catch [System.Net.WebException] {
        if ($_.Exception.Response) {
            $code = [int]$_.Exception.Response.StatusCode
            $_.Exception.Response.Close()
            return ($code -lt 500)
        }
        return $false
    } catch {
        return $false
    }
}

function Wait-HttpReady {
    param([string]$Url, [int]$MaxWaitSec = 20)
    $deadline = (Get-Date).AddSeconds($MaxWaitSec)
    while ((Get-Date) -lt $deadline) {
        if (Test-HttpOk -Url $Url) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}

function Read-PidRecord {
    if (-not (Test-Path $pidFile)) { return @{} }
    try {
        $raw = Get-Content -Path $pidFile -Raw -Encoding utf8 | ConvertFrom-Json
        $map = @{}
        foreach ($prop in $raw.PSObject.Properties) {
            $map[$prop.Name] = $prop.Value
        }
        return $map
    } catch {
        return @{}
    }
}

function Write-PidRecord {
    param([hashtable]$Record)
    $tmp = "$pidFile.tmp"
    ($Record | ConvertTo-Json -Depth 4) | Set-Content -Path $tmp -Encoding utf8
    Move-Item -Path $tmp -Destination $pidFile -Force
}

function Stop-TrackedProcess {
    [CmdletBinding(SupportsShouldProcess)]
    param([int]$ProcessId)
    if ($ProcessId -le 0) { return }
    try {
        $proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
        if ($proc -and $PSCmdlet.ShouldProcess("PID $ProcessId", 'Stop process')) {
            Stop-Process -Id $ProcessId -Force -ErrorAction SilentlyContinue
        }
    } catch {
        $null = $_
    }
}

function Write-BridgeState {
    param(
        [string]$BridgeMode,
        [int]$Port,
        [string]$LaunchTicket
    )
    $payload = [ordered]@{
        mode = $BridgeMode
        backendPort = $Port
        ticket = if ($LaunchTicket) { $LaunchTicket } else { $null }
        ticketRedeemed = $false
        updatedAt = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    }
    $tmp = "$bridgeStateFile.tmp"
    ($payload | ConvertTo-Json -Depth 4) | Set-Content -Path $tmp -Encoding utf8
    Move-Item -Path $tmp -Destination $bridgeStateFile -Force
}

function Resolve-CstServerExe {
    $candidates = @(
        (Join-Path $repoRoot 'target\release\cst-server.exe'),
        (Join-Path $repoRoot 'target\debug\cst-server.exe')
    )
    foreach ($p in $candidates) {
        if (Test-Path $p) { return $p }
    }
    throw '未找到 target\release\cst-server.exe 或 target\debug\cst-server.exe，请先编译 cst-server。'
}

function Resolve-NodeExe {
    $cmd = Get-Command 'node.exe' -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source) { return $cmd.Source }
    throw '未找到 node.exe。'
}

# 单实例跨进程互斥锁，避免画布连续点击导致并发重复拉起
$mutex = New-Object System.Threading.Mutex($false, 'Local\CST_PILOT_PEN_WEB_DEV_LOCK')
$lockAcquired = $false
try {
    $lockAcquired = $mutex.WaitOne([TimeSpan]::FromSeconds(15))
    if (-not $lockAcquired) {
        throw '等待 Pen 调试启动锁超时。'
    }

    if ($Stop) {
        $pids = Read-PidRecord
        if ($pids.ContainsKey('vitePid')) { Stop-TrackedProcess -ProcessId ([int]$pids['vitePid']) }
        if ($pids.ContainsKey('serverPid')) { Stop-TrackedProcess -ProcessId ([int]$pids['serverPid']) }
        if (Test-Path $pidFile) { Remove-Item -Path $pidFile -Force -ErrorAction SilentlyContinue }
        if (Test-Path $bridgeStateFile) { Remove-Item -Path $bridgeStateFile -Force -ErrorAction SilentlyContinue }
        Write-Output '已停止 Pen Web 开发调试服务。'
        exit 0
    }

    # 常驻维护 cst-pilot-dev:// 协议注册
    if (-not $NoProtocolEnsure -and (Test-Path $protocolScript)) {
        & $protocolScript -Install -Quiet
    }

    $effectiveKitRoot = if ($KitRoot) { (Resolve-Path -LiteralPath $KitRoot).Path } else { $repoRoot }
    $pids = Read-PidRecord

    if ($Mode -eq 'standalone') {
        $healthUrl = "http://127.0.0.1:$BackendPort/api/health"
        if (-not (Test-HttpOk -Url $healthUrl)) {
            $serverExe = Resolve-CstServerExe
            $env:CST_PILOT_ROOT = $effectiveKitRoot
            $serverArgs = @(
                '--standalone-web',
                '--port', "$BackendPort",
                '--kit-root', (Format-QuotedNativePath $effectiveKitRoot)
            )
            $serverProc = Start-Process `
                -FilePath $serverExe `
                -ArgumentList $serverArgs `
                -WorkingDirectory $repoRoot `
                -WindowStyle Hidden `
                -RedirectStandardOutput $serverLogFile `
                -RedirectStandardError "$serverLogFile.err" `
                -PassThru
            $pids['serverPid'] = $serverProc.Id
            Write-PidRecord -Record $pids
            if (-not (Wait-HttpReady -Url $healthUrl -MaxWaitSec 20)) {
                throw "cst-server 在端口 $BackendPort 启动超时，请查看 $serverLogFile"
            }
        }
        Write-BridgeState -BridgeMode 'standalone' -Port $BackendPort -LaunchTicket ''
    } else {
        if ($BackendPort -le 0) {
            throw 'desktop-handoff 模式必须提供有效的 -BackendPort。'
        }
        Write-BridgeState -BridgeMode 'desktop-handoff' -Port $BackendPort -LaunchTicket $Ticket
    }

    $viteStatusUrl = "http://127.0.0.1:$FrontendPort/__pen_dev_status"
    if (-not (Test-HttpOk -Url $viteStatusUrl)) {
        $nodeExe = Resolve-NodeExe
        $rrBin = Join-Path $frontendDir 'node_modules\@react-router\dev\bin.js'
        if (-not (Test-Path $rrBin)) {
            throw "未找到 React Router CLI：$rrBin，请先在 src\web\frontend 安装依赖。"
        }
        $env:CST_PEN_DEV_BRIDGE = '1'
        $env:VITE_CST_PEN_DEV = '1'
        $env:CST_PEN_DEV_STATE_FILE = $bridgeStateFile
        $viteProc = Start-Process `
            -FilePath $nodeExe `
            -ArgumentList @((Format-QuotedNativePath $rrBin), 'dev', '--host', '127.0.0.1', '--port', "$FrontendPort") `
            -WorkingDirectory $frontendDir `
            -WindowStyle Hidden `
            -RedirectStandardOutput $viteLogFile `
            -RedirectStandardError "$viteLogFile.err" `
            -PassThru
        $pids['vitePid'] = $viteProc.Id
        Write-PidRecord -Record $pids
        if (-not (Wait-HttpReady -Url $viteStatusUrl -MaxWaitSec 25)) {
            throw "Vite 开发桥接在端口 $FrontendPort 启动超时，请查看 $viteLogFile"
        }
    }

    Write-Output "Pen Web 调试已就绪：http://127.0.0.1:$FrontendPort (mode=$Mode, backend=$BackendPort)"
} finally {
    if ($lockAcquired) {
        try {
            $mutex.ReleaseMutex()
        } catch {
            $null = $_
        }
    }
    $mutex.Dispose()
}

<#
.SYNOPSIS
    注册、查询或卸载本机 `cst-pilot-dev://` 自定义 URL 协议（仅写入当前用户 HKCU，无需管理员权限）。
#>
[CmdletBinding()]
param(
    [switch]$Install,
    [switch]$Uninstall,
    [switch]$Status,
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$devScript = Join-Path $repoRoot 'scripts\dev\pen-web-dev.ps1'
$regRoot = 'HKCU:\Software\Classes\cst-pilot-dev'
$cmdKey = Join-Path $regRoot 'shell\open\command'

function Resolve-PwshPath {
    $pwsh = Get-Command 'pwsh.exe' -ErrorAction SilentlyContinue
    if ($pwsh -and $pwsh.Source) {
        return $pwsh.Source
    }
    $ps = Get-Command 'powershell.exe' -ErrorAction SilentlyContinue
    if ($ps -and $ps.Source) {
        return $ps.Source
    }
    return 'pwsh.exe'
}

$expectedCommand = '"{0}" -NoProfile -WindowStyle Hidden -File "{1}" -ProtocolUri "%1"' -f (Resolve-PwshPath), $devScript

if ($Uninstall) {
    if (Test-Path $regRoot) {
        Remove-Item -Path $regRoot -Recurse -Force
        if (-not $Quiet) { Write-Output '已卸载 cst-pilot-dev:// 协议注册。' }
    } elseif (-not $Quiet) {
        Write-Output '当前未注册 cst-pilot-dev:// 协议。'
    }
    exit 0
}

if ($Status) {
    if (Test-Path $cmdKey) {
        $current = (Get-ItemProperty -Path $cmdKey -Name '(Default)' -ErrorAction SilentlyContinue).'(Default)'
        [pscustomobject]@{
            Installed = $true
            MatchesRepo = ($current -eq $expectedCommand)
            Command = $current
        } | Format-List
    } else {
        [pscustomobject]@{
            Installed = $false
            MatchesRepo = $false
            Command = $null
        } | Format-List
    }
    exit 0
}

# 默认执行安装/修复（幂等）
$null = $Install
if (-not (Test-Path $devScript)) {
    throw "未找到启动脚本：$devScript"
}

$currentCmd = $null
if (Test-Path $cmdKey) {
    $currentCmd = (Get-ItemProperty -Path $cmdKey -Name '(Default)' -ErrorAction SilentlyContinue).'(Default)'
}

if ($currentCmd -ne $expectedCommand) {
    New-Item -Path $regRoot -Force | Out-Null
    Set-ItemProperty -Path $regRoot -Name '(Default)' -Value 'URL:CST Pilot Pen Dev Protocol'
    Set-ItemProperty -Path $regRoot -Name 'URL Protocol' -Value ''
    New-Item -Path $cmdKey -Force | Out-Null
    Set-ItemProperty -Path $cmdKey -Name '(Default)' -Value $expectedCommand
    if (-not $Quiet) {
        Write-Output "已常驻注册 cst-pilot-dev:// 协议 -> $devScript"
    }
} elseif (-not $Quiet) {
    Write-Output 'cst-pilot-dev:// 协议已注册且指向当前仓库。'
}

#Requires -Version 7.0
<#
.SYNOPSIS
    Explicit-consent entrypoint for L3 real DeepSeek (`deepseek-flash`) E2E validation.
.DESCRIPTION
    Displays model/budget caps (`deepseek-flash`, max 8 requests, 90s timeout), requires explicit
    interactive confirmation (`YES`), injects per-run consent env vars only for the Cargo child
    process, and runs ignored tests in `crates/cst-e2e/tests/live_ds_e2e.rs`.
#>
[CmdletBinding()]
param(
    [string]$Filter = '',

    [switch]$NoNextest,

    [switch]$Unlocked
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$cargoSafe = Join-Path $PSScriptRoot 'cargo-safe.ps1'
if (-not (Test-Path $cargoSafe)) {
    throw "Missing required cargo wrapper: $cargoSafe"
}

if ([string]::IsNullOrWhiteSpace($env:DEEPSEEK_API_KEY)) {
    throw 'DEEPSEEK_API_KEY 未设置，已终止实网 DeepSeek E2E。'
}

Write-Information -InformationAction Continue -MessageData '=== L3 真实模型 E2E 授权确认 ==='
Write-Information -InformationAction Continue -MessageData '提供商 / 模型：deepseek / deepseek-flash'
Write-Information -InformationAction Continue -MessageData '硬性预算上限：单轮最多 8 次请求，总超时 90 秒（将产生真实模型 API 费用）'
$answer = Read-Host -Prompt '确认本次调用真实 DeepSeek API？请输入大写 YES 继续'
if ($answer -cne 'YES') {
    Write-Information -InformationAction Continue -MessageData '未收到明确 YES 授权，已取消执行。'
    exit 2
}

$hasNextest = (-not $NoNextest) -and ($null -ne (Get-Command 'cargo-nextest' -ErrorAction SilentlyContinue))
$prevConsent = $env:CST_E2E_LIVE_DS_CONSENT
$prevToken = $env:CST_E2E_LIVE_DS_SESSION_TOKEN
$prevNoProxy = $env:NO_PROXY
$prevPiOffline = $env:PI_OFFLINE

$loopbackBypass = '127.0.0.1,localhost,::1'
if ([string]::IsNullOrWhiteSpace($prevNoProxy)) {
    $env:NO_PROXY = $loopbackBypass
} elseif ($prevNoProxy -notmatch '127\.0\.0\.1') {
    $env:NO_PROXY = "$prevNoProxy,$loopbackBypass"
}
Remove-Item Env:PI_OFFLINE -ErrorAction SilentlyContinue
$env:CST_E2E_LIVE_DS_CONSENT = 'YES'
$env:CST_E2E_LIVE_DS_SESSION_TOKEN = "live-ds-$([guid]::NewGuid().ToString('N'))"

Push-Location $repoRoot
try {
    $cargoArgs = [Collections.Generic.List[string]]::new()
    if ($hasNextest) {
        $cargoArgs.Add('nextest')
        $cargoArgs.Add('run')
        $cargoArgs.Add('--run-ignored')
        $cargoArgs.Add('ignored-only')
    } else {
        $cargoArgs.Add('test')
    }

    $cargoArgs.Add('-p')
    $cargoArgs.Add('cst-e2e')
    if (-not $Unlocked) {
        $cargoArgs.Add('--locked')
    }
    $cargoArgs.Add('--features')
    $cargoArgs.Add('live-ds')
    $cargoArgs.Add('--test')
    $cargoArgs.Add('live_ds_e2e')

    if ($hasNextest) {
        if (-not [string]::IsNullOrWhiteSpace($Filter)) {
            $cargoArgs.Add($Filter)
        }
    } else {
        $cargoArgs.Add('--')
        $cargoArgs.Add('--ignored')
        $cargoArgs.Add('--test-threads=1')
        if (-not [string]::IsNullOrWhiteSpace($Filter)) {
            $cargoArgs.Add($Filter)
        }
    }

    & pwsh -NoProfile -File $cargoSafe @cargoArgs
    exit $LASTEXITCODE
} finally {
    Pop-Location
    if ($null -eq $prevConsent) {
        Remove-Item Env:CST_E2E_LIVE_DS_CONSENT -ErrorAction SilentlyContinue
    } else {
        $env:CST_E2E_LIVE_DS_CONSENT = $prevConsent
    }
    if ($null -eq $prevToken) {
        Remove-Item Env:CST_E2E_LIVE_DS_SESSION_TOKEN -ErrorAction SilentlyContinue
    } else {
        $env:CST_E2E_LIVE_DS_SESSION_TOKEN = $prevToken
    }
    $env:NO_PROXY = $prevNoProxy
    if ($null -eq $prevPiOffline) {
        Remove-Item Env:PI_OFFLINE -ErrorAction SilentlyContinue
    } else {
        $env:PI_OFFLINE = $prevPiOffline
    }
}

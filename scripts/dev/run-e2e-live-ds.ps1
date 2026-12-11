#Requires -Version 7.0
<#
.SYNOPSIS
    Explicit-consent entrypoint for L3 real DeepSeek (`deepseek-flash`) E2E validation.
.DESCRIPTION
    Displays model/budget caps (`deepseek-flash`, max 8 real outbound requests, max_tokens <= 512,
    hard 90s deadline), requires explicit interactive `YES`, issues a short-lived single-use JSON
    consent receipt consumed by `live_ds_gate::require_live_ds_consent()`, and routes outbound
    calls through the RAM-only enforcing proxy so `DEEPSEEK_API_KEY` is never written to disk.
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
Write-Information -InformationAction Continue -MessageData '提供商 / 模型：deepseek / deepseek-flash（RAM 代理注入密钥，不写盘）'
Write-Information -InformationAction Continue -MessageData '硬性预算上限：出站最多 8 次请求，max_tokens <= 512，总超时 90 秒（将产生真实 API 费用）'
$answer = Read-Host -Prompt '确认本次调用真实 DeepSeek API？请输入大写 YES 继续'
if ($answer -cne 'YES') {
    Write-Information -InformationAction Continue -MessageData '未收到明确 YES 授权，已取消执行。'
    exit 2
}

$hasNextest = (-not $NoNextest) -and ($null -ne (Get-Command 'cargo-nextest' -ErrorAction SilentlyContinue))
$prevConsent = $env:CST_E2E_LIVE_DS_CONSENT
$prevToken = $env:CST_E2E_LIVE_DS_SESSION_TOKEN
$prevReceiptFile = $env:CST_E2E_LIVE_DS_CONSENT_FILE
$prevNoProxy = $env:NO_PROXY
$prevPiOffline = $env:PI_OFFLINE

$loopbackBypass = '127.0.0.1,localhost,::1'
if ([string]::IsNullOrWhiteSpace($prevNoProxy)) {
    $env:NO_PROXY = $loopbackBypass
} elseif ($prevNoProxy -notmatch '127\.0\.0\.1') {
    $env:NO_PROXY = "$prevNoProxy,$loopbackBypass"
}
Remove-Item Env:PI_OFFLINE -ErrorAction SilentlyContinue

$sessionToken = "live-ds-$([guid]::NewGuid().ToString('N'))"
$nowUnix = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$receiptPath = Join-Path ([IO.Path]::GetTempPath()) "cst-e2e-live-ds-consent-$sessionToken.json"
$receiptPayload = [pscustomobject]@{
    token         = $sessionToken
    issuedAtUnix  = $nowUnix
    expiresAtUnix = $nowUnix + 120
} | ConvertTo-Json -Compress
[IO.File]::WriteAllText($receiptPath, $receiptPayload, [Text.UTF8Encoding]::new($false))

$env:CST_E2E_LIVE_DS_CONSENT = 'YES'
$env:CST_E2E_LIVE_DS_SESSION_TOKEN = $sessionToken
$env:CST_E2E_LIVE_DS_CONSENT_FILE = $receiptPath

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
    Remove-Item -LiteralPath $receiptPath -Force -ErrorAction SilentlyContinue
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
    if ($null -eq $prevReceiptFile) {
        Remove-Item Env:CST_E2E_LIVE_DS_CONSENT_FILE -ErrorAction SilentlyContinue
    } else {
        $env:CST_E2E_LIVE_DS_CONSENT_FILE = $prevReceiptFile
    }
    $env:NO_PROXY = $prevNoProxy
    if ($null -eq $prevPiOffline) {
        Remove-Item Env:PI_OFFLINE -ErrorAction SilentlyContinue
    } else {
        $env:PI_OFFLINE = $prevPiOffline
    }
}

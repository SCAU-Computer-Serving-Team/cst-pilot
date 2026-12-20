#Requires -Version 7.0
<#
.SYNOPSIS
    Single AE-friendly entrypoint for CST Pilot E2E suites (`crates/cst-e2e`).
.DESCRIPTION
    Runs isolated E2E lanes via `scripts/dev/cargo-safe.ps1`, prefers `cargo nextest` when
    installed, configures loopback `NO_PROXY`, and prints a machine-readable JSON summary.
#>
[CmdletBinding()]
param(
    [ValidateSet('base', 'desktop', 'tui', 'web', 'process', 'all')]
    [string]$Scope = 'all',

    [string]$Filter = '',

    [ValidateSet('default', 'ci')]
    [string]$NextestProfile = 'default',

    [switch]$NoNextest,

    [switch]$BuildBinaries,

    [switch]$Unlocked
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$cargoSafe = Join-Path $PSScriptRoot 'cargo-safe.ps1'
$inCi = ($env:CI -eq 'true') -or ($env:GITHUB_ACTIONS -eq 'true')
if ((-not $inCi) -and (-not (Test-Path $cargoSafe))) {
    throw "Missing required cargo wrapper: $cargoSafe"
}

function Invoke-Cargo {
    param([string[]]$CargoArgs)
    if ($inCi) {
        & cargo @CargoArgs
    } else {
        & pwsh -NoProfile -File $cargoSafe @CargoArgs
    }
}

$hasNextest = (-not $NoNextest) -and ($null -ne (Get-Command 'cargo-nextest' -ErrorAction SilentlyContinue))
$runnerName = if ($hasNextest) { 'cargo-nextest' } else { 'cargo-test' }

$prevNoProxy = $env:NO_PROXY
$prevPiOffline = $env:PI_OFFLINE
$loopbackBypass = '127.0.0.1,localhost,::1'
if ([string]::IsNullOrWhiteSpace($prevNoProxy)) {
    $env:NO_PROXY = $loopbackBypass
} elseif ($prevNoProxy -notmatch '127\.0\.0\.1') {
    $env:NO_PROXY = "$prevNoProxy,$loopbackBypass"
}
$env:PI_OFFLINE = '1'
# Regular E2E lanes use fixture credentials only.
$isolatedEnv = @{}
$exactBlockedEnv = @(
    'HF_TOKEN',
    'COPILOT_GITHUB_TOKEN',
    'GH_TOKEN',
    'GITHUB_TOKEN',
    'CST_PILOT_DATA_DIR',
    'CST_PILOT_ROOT',
    'CST_RELEASE_PRIVATE_KEY_FILE',
    'CST_RELEASE_ADMIN_TOKEN',
    'GOOGLE_APPLICATION_CREDENTIALS',
    'CST_E2E_LIVE_DS_CONSENT',
    'CST_E2E_LIVE_DS_SESSION_TOKEN',
    'CST_E2E_LIVE_DS_CONSENT_FILE'
)
Get-ChildItem Env: | Where-Object {
    $_.Name -match '(_API_KEY|_AUTH_TOKEN|_OAUTH_TOKEN|_API_TOKEN|_BEARER_TOKEN)$' -or
    $_.Name -in $exactBlockedEnv
} | ForEach-Object {
    $isolatedEnv[$_.Name] = $_.Value
    Remove-Item -LiteralPath "Env:$($_.Name)"
}
# An explicit missing ADC path prevents discovery in APPDATA and the home directory.
$env:GOOGLE_APPLICATION_CREDENTIALS = Join-Path ([IO.Path]::GetTempPath()) "cst-e2e-no-adc-$([guid]::NewGuid()).json"
$prevBinDir = $env:CST_E2E_BIN_DIR

$lanes = switch ($Scope) {
    'base' {
        @(
            @{ name = 'base'; features = ''; targetFlag = '--lib'; targetName = '' }
        )
    }
    'desktop' {
        @(
            @{ name = 'desktop'; features = 'desktop'; targetFlag = '--test'; targetName = 'desktop_tui_e2e' }
        )
    }
    'tui' {
        @(
            @{ name = 'tui'; features = 'desktop'; targetFlag = '--test'; targetName = 'desktop_tui_e2e' }
        )
    }
    'web' {
        @(
            @{ name = 'web'; features = 'web'; targetFlag = '--test'; targetName = 'web_e2e' }
        )
    }
    'process' {
        @(
            @{ name = 'process'; features = 'process'; targetFlag = '--test'; targetName = 'process_e2e'; includeIgnored = $true }
        )
    }
    'all' {
        @(
            @{ name = 'base'; features = ''; targetFlag = '--lib'; targetName = ''; includeIgnored = $false },
            @{ name = 'desktop'; features = 'desktop'; targetFlag = '--test'; targetName = 'desktop_tui_e2e'; includeIgnored = $false },
            @{ name = 'web'; features = 'web'; targetFlag = '--test'; targetName = 'web_e2e'; includeIgnored = $false },
            @{ name = 'process'; features = 'process'; targetFlag = '--test'; targetName = 'process_e2e'; includeIgnored = $false }
        )
    }
}

$results = [Collections.Generic.List[object]]::new()
$overallExit = 0
$totalSw = [Diagnostics.Stopwatch]::StartNew()

Push-Location $repoRoot
try {
    if ($BuildBinaries -and $Scope -eq 'process') {
        $buildArgs = [Collections.Generic.List[string]]::new()
        $buildArgs.Add('build')
        if (-not $Unlocked) {
            $buildArgs.Add('--locked')
        }
        $buildArgs.Add('--bin')
        $buildArgs.Add('cst-server')
        $buildArgs.Add('--bin')
        $buildArgs.Add('cst-pilot')
        Invoke-Cargo -CargoArgs $buildArgs.ToArray()
        if ($LASTEXITCODE -ne 0) {
            exit $LASTEXITCODE
        }
        $targetBase = if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
            Join-Path $repoRoot 'target'
        } else {
            $env:CARGO_TARGET_DIR
        }
        $env:CST_E2E_BIN_DIR = Join-Path $targetBase 'debug'
    }

    foreach ($lane in $lanes) {
        $laneSw = [Diagnostics.Stopwatch]::StartNew()
        $cargoArgs = [Collections.Generic.List[string]]::new()
        $includeIgnored = $lane.ContainsKey('includeIgnored') -and [bool]$lane.includeIgnored

        if ($hasNextest) {
            $cargoArgs.Add('nextest')
            $cargoArgs.Add('run')
            $cargoArgs.Add('--profile')
            $cargoArgs.Add($NextestProfile)
            if ($includeIgnored) {
                $cargoArgs.Add('--run-ignored')
                $cargoArgs.Add('all')
            }
        } else {
            $cargoArgs.Add('test')
        }

        $cargoArgs.Add('-p')
        $cargoArgs.Add('cst-e2e')
        if (-not $Unlocked) {
            $cargoArgs.Add('--locked')
        }
        if (-not [string]::IsNullOrWhiteSpace($lane.features)) {
            $cargoArgs.Add('--features')
            $cargoArgs.Add($lane.features)
        }
        $cargoArgs.Add($lane.targetFlag)
        if (-not [string]::IsNullOrWhiteSpace($lane.targetName)) {
            $cargoArgs.Add($lane.targetName)
        }

        if ($hasNextest) {
            if (-not [string]::IsNullOrWhiteSpace($Filter)) {
                $cargoArgs.Add($Filter)
            }
        } else {
            $extraArgs = [Collections.Generic.List[string]]::new()
            if ($includeIgnored) {
                $extraArgs.Add('--include-ignored')
                $extraArgs.Add('--test-threads=1')
            } elseif ($lane.name -in @('web', 'desktop', 'tui')) {
                $extraArgs.Add('--test-threads=4')
            }
            if (-not [string]::IsNullOrWhiteSpace($Filter)) {
                $extraArgs.Add($Filter)
            }
            if ($extraArgs.Count -gt 0) {
                $cargoArgs.Add('--')
                foreach ($arg in $extraArgs) {
                    $cargoArgs.Add($arg)
                }
            }
        }

        Invoke-Cargo -CargoArgs $cargoArgs.ToArray()
        $code = $LASTEXITCODE
        $laneSw.Stop()

        $results.Add([pscustomobject]@{
            lane       = $lane.name
            exitCode   = $code
            durationMs = [int]$laneSw.ElapsedMilliseconds
        })

        if ($code -ne 0) {
            $overallExit = $code
            break
        }
    }
} finally {
    Pop-Location
    $env:NO_PROXY = $prevNoProxy
    $env:PI_OFFLINE = $prevPiOffline
    if ($null -eq $prevBinDir) {
        Remove-Item Env:CST_E2E_BIN_DIR -ErrorAction SilentlyContinue
    } else {
        $env:CST_E2E_BIN_DIR = $prevBinDir
    }
    Remove-Item Env:GOOGLE_APPLICATION_CREDENTIALS -ErrorAction SilentlyContinue
    foreach ($name in $isolatedEnv.Keys) {
        Set-Item -LiteralPath "Env:$name" -Value $isolatedEnv[$name]
    }
}

$totalSw.Stop()
$summary = [pscustomobject]@{
    type       = 'cst_e2e_summary'
    scope      = $Scope
    runner     = $runnerName
    filter     = $Filter
    ok         = ($overallExit -eq 0)
    durationMs = [int]$totalSw.ElapsedMilliseconds
    lanes      = $results
}
Write-Output ($summary | ConvertTo-Json -Compress -Depth 4)
exit $overallExit

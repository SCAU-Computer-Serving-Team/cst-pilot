[CmdletBinding()]
param(
    [ValidateSet('balanced', 'conservative')]
    [string]$TrimProfile = 'balanced',

    [string]$OutDir = '',

    [string]$DotnetExe = '',

    [string]$ModulesSourceDir = '',

    [string]$OfficialZip = '',

    [string]$NugetPackagesDir = '',

    [switch]$UpdateLockFile,

    [switch]$AuditTrimWarnings
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$projDir = $PSScriptRoot
$lockPath = Join-Path $projDir 'runtime.lock.json'
$lock = Get-Content -Raw -Encoding UTF8 $lockPath | ConvertFrom-Json

function Resolve-Dotnet10 {
    param([string]$Explicit, [string]$ProjectDir)
    $candidates = @()
    if ($Explicit) { $candidates += $Explicit }
    if ($env:CST_DOTNET10_EXE) { $candidates += $env:CST_DOTNET10_EXE }
    if ($env:DOTNET_ROOT) {
        $fromRoot = Join-Path $env:DOTNET_ROOT 'dotnet.exe'
        if (Test-Path -LiteralPath $fromRoot) { $candidates += $fromRoot }
    }
    $cmd = Get-Command dotnet -ErrorAction SilentlyContinue
    if ($cmd) { $candidates += $cmd.Source }
    if (Test-Path 'E:\tmp\2026-12-23\dotnet10\dotnet.exe') {
        $candidates += 'E:\tmp\2026-12-23\dotnet10\dotnet.exe'
    }

    $prevNoLogo = $env:DOTNET_NOLOGO
    $prevTelemetry = $env:DOTNET_CLI_TELEMETRY_OPTOUT
    $env:DOTNET_NOLOGO = 'true'
    $env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
    Push-Location -LiteralPath $ProjectDir
    try {
        foreach ($cand in ($candidates | Select-Object -Unique)) {
            if (-not (Test-Path -LiteralPath $cand)) { continue }
            $lines = @(& $cand --version 2>$null)
            foreach ($line in $lines) {
                if ($line -and $line.Trim() -match '^(10\.\d+\.\d+[^\s]*)$') {
                    return @{ Exe = (Resolve-Path -LiteralPath $cand).Path; Version = $Matches[1] }
                }
            }
            $sdks = @(& $cand --list-sdks 2>$null)
            foreach ($sdkLine in $sdks) {
                if ($sdkLine -and $sdkLine.Trim() -match '^(10\.\d+\.\d+[^\s]*)\s+\[') {
                    return @{ Exe = (Resolve-Path -LiteralPath $cand).Path; Version = $Matches[1] }
                }
            }
        }
    } finally {
        Pop-Location
        $env:DOTNET_NOLOGO = $prevNoLogo
        $env:DOTNET_CLI_TELEMETRY_OPTOUT = $prevTelemetry
    }
    throw "未找到 .NET 10 SDK（需要 10.x）。请安装 .NET 10 SDK 或设置环境变量 CST_DOTNET10_EXE / 参数 -DotnetExe。"
}

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Copy-VerifiedModuleSet {
    param(
        [object]$LockObj,
        [string]$TargetModulesDir,
        [string]$SourceModulesDir,
        [string]$ZipPath
    )

    if (Test-Path -LiteralPath $TargetModulesDir) {
        Remove-Item -LiteralPath $TargetModulesDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $TargetModulesDir -Force | Out-Null

    $resolvedSource = $SourceModulesDir
    if (-not $resolvedSource -and $env:CST_PWSH_MODULES_SOURCE -and (Test-Path -LiteralPath $env:CST_PWSH_MODULES_SOURCE)) {
        $resolvedSource = $env:CST_PWSH_MODULES_SOURCE
    }
    if (-not $resolvedSource -and -not $ZipPath -and (Test-Path 'E:\tmp\2026-12-23\cst-pwsh-proto\Modules')) {
        $resolvedSource = 'E:\tmp\2026-12-23\cst-pwsh-proto\Modules'
    }

    if ($resolvedSource) {
        Write-Information -MessageData "[build-runtime] Copying and verifying 25 module files from: $resolvedSource" -InformationAction Continue
        foreach ($entry in $LockObj.moduleFiles) {
            $subRel = $entry.path -replace '^Modules/', ''
            $srcFile = Join-Path $resolvedSource ($subRel -replace '/', '\')
            if (-not (Test-Path -LiteralPath $srcFile)) {
                throw "模块源目录缺少文件：$srcFile"
            }
            $actualBytes = (Get-Item -LiteralPath $srcFile).Length
            $actualHash = Get-FileSha256Lower -Path $srcFile
            if ($actualBytes -ne [long]$entry.bytes -or $actualHash -ne $entry.sha256) {
                throw "模块文件校验失败：$($entry.path)（期望 $($entry.bytes)B / $($entry.sha256)，实际 ${actualBytes}B / $actualHash）"
            }
            $dstFile = Join-Path $TargetModulesDir ($subRel -replace '/', '\')
            New-Item -ItemType Directory -Path (Split-Path -Parent $dstFile) -Force | Out-Null
            Copy-Item -LiteralPath $srcFile -Destination $dstFile -Force
        }
        return
    }

    # Extract exact 25 module files from official PowerShell-7.6.11-win-x64.zip (downloading if needed)
    $archivePath = $ZipPath
    if (-not $archivePath) {
        $cacheDir = Join-Path ([System.IO.Path]::GetTempPath()) 'cst-pwsh-cache'
        New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null
        $archivePath = Join-Path $cacheDir $LockObj.officialReleaseArchive.fileName
        if (-not (Test-Path -LiteralPath $archivePath)) {
            Write-Information -MessageData "[build-runtime] Downloading $($LockObj.officialReleaseArchive.url)..." -InformationAction Continue
            Invoke-WebRequest -Uri $LockObj.officialReleaseArchive.url -OutFile $archivePath -UseBasicParsing
        }
    }
    if (-not (Test-Path -LiteralPath $archivePath)) {
        throw "官方归档不存在：$archivePath"
    }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($archivePath)
    try {
        foreach ($entry in $LockObj.moduleFiles) {
            $zipEntry = $zip.GetEntry($entry.path)
            if ($null -eq $zipEntry) {
                throw "官方归档缺少模块条目：$($entry.path)"
            }
            $subRel = $entry.path -replace '^Modules/', ''
            $dstFile = Join-Path $TargetModulesDir ($subRel -replace '/', '\')
            New-Item -ItemType Directory -Path (Split-Path -Parent $dstFile) -Force | Out-Null
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($zipEntry, $dstFile, $true)
            $actualBytes = (Get-Item -LiteralPath $dstFile).Length
            $actualHash = Get-FileSha256Lower -Path $dstFile
            if ($actualBytes -ne [long]$entry.bytes -or $actualHash -ne $entry.sha256) {
                throw "解压模块校验失败：$($entry.path)（期望 $($entry.bytes)B / $($entry.sha256)，实际 ${actualBytes}B / $actualHash）"
            }
        }
    } finally {
        $zip.Dispose()
    }
}

function Test-Pe64Cui {
    param([string]$ExePath)
    $bytes = [System.IO.File]::ReadAllBytes($ExePath)
    if ($bytes.Length -lt 0x100 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "无效 PE 头：$ExePath"
    }
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ([BitConverter]::ToUInt32($bytes, $peOffset) -ne 0x00004550) {
        throw "无效 PE 签名：$ExePath"
    }
    $machine = [BitConverter]::ToUInt16($bytes, $peOffset + 4)
    $optMagic = [BitConverter]::ToUInt16($bytes, $peOffset + 24)
    $subsystem = [BitConverter]::ToUInt16($bytes, $peOffset + 24 + 68)
    if ($machine -ne 0x8664 -or $optMagic -ne 0x020B -or $subsystem -ne 3) {
        throw "PE 属性不符（期望 x64/PE32+/CUI=3，实际 machine=0x$($machine.ToString('X')) magic=0x$($optMagic.ToString('X')) subsystem=$subsystem）"
    }
}

$dotnet = Resolve-Dotnet10 -Explicit $DotnetExe -ProjectDir $projDir
Write-Information -MessageData "[build-runtime] Using dotnet $($dotnet.Version) at $($dotnet.Exe)" -InformationAction Continue

if (-not $OutDir) {
    $today = Get-Date -Format 'yyyy-MM-dd'
    $OutDir = "E:\tmp\$today\cst-pwsh-build\$TrimProfile"
}
if (-not [System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir = Join-Path (Get-Location).Path $OutDir
}
$OutDir = [System.IO.Path]::GetFullPath($OutDir)

# Stage verified modules first so CstPwsh.csproj can root PSReadLine DLLs during ILLink
$stageRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("cst-pwsh-stage-" + [Guid]::NewGuid().ToString('N'))
$stageModules = Join-Path $stageRoot 'Modules'
try {
    Copy-VerifiedModuleSet -LockObj $lock -TargetModulesDir $stageModules -SourceModulesDir $ModulesSourceDir -ZipPath $OfficialZip
    $psrlDir = Join-Path $stageModules 'PSReadLine'

    if (Test-Path -LiteralPath $OutDir) {
        Remove-Item -LiteralPath $OutDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

    $prevNuget = $env:NUGET_PACKAGES
    $prevTelemetry = $env:DOTNET_CLI_TELEMETRY_OPTOUT
    $env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
    if ($NugetPackagesDir) {
        $env:NUGET_PACKAGES = $NugetPackagesDir
    } elseif (-not $env:NUGET_PACKAGES -and (Test-Path 'E:\tmp\2026-12-23\nuget-cache')) {
        $env:NUGET_PACKAGES = 'E:\tmp\2026-12-23\nuget-cache'
    }

    try {
        $csproj = Join-Path $projDir 'CstPwsh.csproj'
        $lockFile = Join-Path $projDir 'packages.lock.json'
        $restoreArgs = @('restore', $csproj, '-r', 'win-x64', "-p:TrimProfile=$TrimProfile", "-p:PSReadLineModuleDir=$psrlDir")
        if ((Test-Path -LiteralPath $lockFile) -and (-not $UpdateLockFile)) {
            $restoreArgs += '--locked-mode'
        } else {
            $restoreArgs += '--force-evaluate'
        }

        Push-Location -LiteralPath $projDir
        try {
            Write-Information -MessageData "[build-runtime] Running dotnet restore ($TrimProfile)..." -InformationAction Continue
            & $dotnet.Exe @restoreArgs
            if ($LASTEXITCODE -ne 0) { throw "dotnet restore 失败（exit=$LASTEXITCODE）。" }

            $pubArgs = @(
                'publish', $csproj,
                '-c', 'Release',
                '-r', 'win-x64',
                '--no-restore',
                '-o', $OutDir,
                "-p:TrimProfile=$TrimProfile",
                "-p:PSReadLineModuleDir=$psrlDir"
            )
            if ($AuditTrimWarnings) {
                $pubArgs += '-p:AuditTrimWarnings=true'
            }

            Write-Information -MessageData "[build-runtime] Running dotnet publish ($TrimProfile) -> $OutDir" -InformationAction Continue
            & $dotnet.Exe @pubArgs
            if ($LASTEXITCODE -ne 0) { throw "dotnet publish 失败（exit=$LASTEXITCODE）。" }
        } finally {
            Pop-Location
        }
    } finally {
        $env:NUGET_PACKAGES = $prevNuget
        $env:DOTNET_CLI_TELEMETRY_OPTOUT = $prevTelemetry
    }

    # Copy verified 25 module files into OutDir\Modules
    $outModules = Join-Path $OutDir 'Modules'
    Copy-Item -LiteralPath $stageModules -Destination $outModules -Recurse -Force

    # Verify exact 31-file layout (zero missing, zero extra)
    $expectedSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($f in $lock.expectedRootFiles) { [void]$expectedSet.Add($f) }
    foreach ($m in $lock.moduleFiles) { [void]$expectedSet.Add($m.path) }

    $actualFiles = Get-ChildItem -LiteralPath $OutDir -Recurse -File | ForEach-Object {
        $_.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
    }
    $actualSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($a in $actualFiles) { [void]$actualSet.Add($a) }

    $missing = @($expectedSet | Where-Object { -not $actualSet.Contains($_) })
    $extra = @($actualSet | Where-Object { -not $expectedSet.Contains($_) })
    if ($missing.Count -gt 0 -or $extra.Count -gt 0) {
        throw "输出文件集合不匹配。缺失=[$($missing -join ', ')] 多余=[$($extra -join ', ')]"
    }

    Test-Pe64Cui -ExePath (Join-Path $OutDir 'cst-pwsh.exe')

    $totalBytes = (Get-ChildItem -LiteralPath $OutDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
    $exeBytes = (Get-Item -LiteralPath (Join-Path $OutDir 'cst-pwsh.exe')).Length
    $exeHash = Get-FileSha256Lower -Path (Join-Path $OutDir 'cst-pwsh.exe')
    Write-Information -MessageData ("[build-runtime] OK: {0} files, total={1:N2} MB, cst-pwsh.exe={2:N2} MB, sha256={3}" -f `
        $actualSet.Count, ($totalBytes / 1MB), ($exeBytes / 1MB), $exeHash) -InformationAction Continue
} finally {
    if (Test-Path -LiteralPath $stageRoot) {
        Remove-Item -LiteralPath $stageRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}

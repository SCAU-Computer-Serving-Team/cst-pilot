[CmdletBinding()]
param(
    [string]$OutDir = '',

    [string]$ArchivePath = '',

    [string]$CacheDir = '',

    [string]$Url = '',

    [string]$LockFile = '',

    [string]$XtaskExe = '',

    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$projDir = $PSScriptRoot
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $projDir '..\..'))
if (-not $LockFile) {
    $LockFile = Join-Path $projDir 'runtime.lock.json'
}
if (-not $OutDir) {
    $OutDir = Join-Path $repoRoot 'app\tools\pwsh'
} elseif (-not [System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir = Join-Path (Get-Location).Path $OutDir
}
$OutDir = [System.IO.Path]::GetFullPath($OutDir)

if (-not $CacheDir) {
    if ($env:CST_PWSH_RUNTIME_CACHE) {
        $CacheDir = $env:CST_PWSH_RUNTIME_CACHE
    } else {
        $CacheDir = Join-Path ([System.IO.Path]::GetTempPath()) 'cst-pwsh-runtime-cache'
    }
}
$CacheDir = [System.IO.Path]::GetFullPath($CacheDir)

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Test-IsReparsePoint {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        return $false
    }
    $item = Get-Item -LiteralPath $Path -Force
    return (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
}

function Test-HexDigest {
    param([string]$Value, [int]$Length)
    return ($null -ne $Value -and $Value -cmatch "^[0-9a-f]{$Length}$")
}

function Test-VerifiedRuntimeDirectory {
    param(
        [string]$Dir,
        [object]$LockObj
    )

    if (-not (Test-Path -LiteralPath $Dir -PathType Container)) {
        return $false
    }
    if (Test-IsReparsePoint -Path $Dir) {
        return $false
    }
    $manifestPath = Join-Path $Dir 'runtime-manifest.json'
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf) -or (Test-IsReparsePoint -Path $manifestPath)) {
        return $false
    }

    $presigned = $LockObj.presignedArchive
    $actualManifestSha = Get-FileSha256Lower -Path $manifestPath
    if ($actualManifestSha -ne $presigned.manifestSha256) {
        return $false
    }

    $envelope = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if (-not $envelope.payload -or -not $envelope.signature) {
        return $false
    }
    $payload = $envelope.payload | ConvertFrom-Json
    if ([int]$payload.schemaVersion -ne 1 -or
        $payload.runtimeVersion -ne $LockObj.runtimeVersion -or
        $payload.platform -ne $LockObj.platform -or
        [int]$payload.protocolVersion -ne [int]$LockObj.protocolVersion -or
        $payload.trimProfile -ne $LockObj.defaultTrimProfile) {
        return $false
    }

    $expectedMap = @{}
    foreach ($prop in $payload.files.PSObject.Properties) {
        $expectedMap[$prop.Name] = $prop.Value
    }
    if ($expectedMap.Count -ne [int]$presigned.fileCount) {
        return $false
    }

    foreach ($rootFile in $LockObj.expectedRootFiles) {
        if (-not $expectedMap.ContainsKey($rootFile)) {
            return $false
        }
    }
    foreach ($mod in $LockObj.moduleFiles) {
        if (-not $expectedMap.ContainsKey($mod.path)) {
            return $false
        }
        $entry = $expectedMap[$mod.path]
        if ([long]$entry.bytes -ne [long]$mod.bytes -or $entry.sha256 -ne $mod.sha256) {
            return $false
        }
    }

    $allDirs = @(Get-ChildItem -LiteralPath $Dir -Recurse -Directory -Force)
    foreach ($subDir in $allDirs) {
        if (($subDir.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            return $false
        }
    }

    $actualFiles = @(Get-ChildItem -LiteralPath $Dir -Recurse -File -Force)
    $seenCount = 0
    [long]$totalBytes = 0
    foreach ($file in $actualFiles) {
        if (($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            return $false
        }
        $rel = [System.IO.Path]::GetRelativePath($Dir, $file.FullName).Replace('\', '/')
        if ($rel -eq 'runtime-manifest.json') {
            continue
        }
        if (-not $expectedMap.ContainsKey($rel)) {
            return $false
        }
        $expected = $expectedMap[$rel]
        if ($file.Length -ne [long]$expected.bytes) {
            return $false
        }
        $actualHash = Get-FileSha256Lower -Path $file.FullName
        if ($actualHash -ne $expected.sha256) {
            return $false
        }
        $totalBytes += $file.Length
        $seenCount++
    }

    if ($seenCount -ne $expectedMap.Count -or $totalBytes -ne [long]$presigned.totalBytes) {
        return $false
    }
    return $true
}

function Invoke-ArchiveDownload {
    param(
        [string]$DownloadUrl,
        [string]$DestinationPath,
        [long]$ExpectedBytes,
        [string]$ExpectedSha256
    )

    $uri = [Uri]$DownloadUrl
    if ($uri.Scheme -ne 'https' -or -not [string]::IsNullOrEmpty($uri.Query) -or -not [string]::IsNullOrEmpty($uri.Fragment)) {
        throw "预签发运行时下载地址必须是无查询串的 HTTPS 地址：$DownloadUrl"
    }

    $destDir = Split-Path -Parent $DestinationPath
    New-Item -ItemType Directory -Path $destDir -Force | Out-Null
    $tempFile = Join-Path $destDir ('.download-' + [Guid]::NewGuid().ToString('N') + '.zip')
    try {
        $headers = @{ 'User-Agent' = 'cst-pilot-fetch-runtime/1' }
        Write-Information -MessageData "[fetch-runtime] Downloading $DownloadUrl ..." -InformationAction Continue
        Invoke-WebRequest -Uri $DownloadUrl -Headers $headers -OutFile $tempFile -UseBasicParsing
        $actualBytes = (Get-Item -LiteralPath $tempFile).Length
        $actualSha = Get-FileSha256Lower -Path $tempFile
        if ($actualBytes -ne $ExpectedBytes -or $actualSha -ne $ExpectedSha256) {
            throw "下载的预签发运行时归档校验失败（期望 ${ExpectedBytes}B / $ExpectedSha256，实际 ${actualBytes}B / $actualSha）。"
        }
        Move-Item -LiteralPath $tempFile -Destination $DestinationPath -Force
    } finally {
        if (Test-Path -LiteralPath $tempFile) {
            Remove-Item -LiteralPath $tempFile -Force -ErrorAction SilentlyContinue
        }
    }
}

function Expand-VerifiedRuntimeArchive {
    param(
        [string]$ZipPath,
        [string]$StageDir,
        [object]$LockObj
    )

    $expectedSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($rootFile in $LockObj.expectedRootFiles) { [void]$expectedSet.Add($rootFile) }
    foreach ($mod in $LockObj.moduleFiles) { [void]$expectedSet.Add($mod.path) }
    [void]$expectedSet.Add('runtime-manifest.json')

    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
    $stageFull = [System.IO.Path]::GetFullPath($StageDir)
    if (-not $stageFull.EndsWith([System.IO.Path]::DirectorySeparatorChar)) {
        $stageFull += [System.IO.Path]::DirectorySeparatorChar
    }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        $seen = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName
            if ($name.EndsWith('/')) {
                continue
            }
            if ($name.Contains('\') -or $name.StartsWith('/') -or $name -match '(^|/)\.\.(/|$)') {
                throw "预签发运行时 ZIP 包含非法路径条目：$name"
            }
            if (-not $expectedSet.Contains($name)) {
                throw "预签发运行时 ZIP 包含未登记条目：$name"
            }
            if (-not $seen.Add($name)) {
                throw "预签发运行时 ZIP 存在重复或大小写冲突条目：$name"
            }

            $dstPath = [System.IO.Path]::GetFullPath((Join-Path $StageDir ($name -replace '/', '\')))
            if (-not $dstPath.StartsWith($stageFull, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "预签发运行时 ZIP 解压目标越界：$name"
            }
            New-Item -ItemType Directory -Path (Split-Path -Parent $dstPath) -Force | Out-Null
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $dstPath, $true)
        }

        if ($seen.Count -ne $expectedSet.Count) {
            $missing = @($expectedSet | Where-Object { -not $seen.Contains($_) })
            throw "预签发运行时 ZIP 缺少条目：$($missing -join ', ')"
        }
    } finally {
        $zip.Dispose()
    }

    if (-not (Test-VerifiedRuntimeDirectory -Dir $StageDir -LockObj $LockObj)) {
        throw "解压后的预签发运行时目录未能通过清单与文件摘要校验：$StageDir"
    }
}

function Invoke-XtaskVerify {
    param([string]$ExePath, [string]$RuntimeDir, [string]$LockPath)
    if (-not $ExePath) {
        return
    }
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        throw "指定的 xtask 可执行文件不存在：$ExePath"
    }
    & $ExePath verify-pwsh-runtime --dir $RuntimeDir --check-lock --lock-file $LockPath
    if ($LASTEXITCODE -ne 0) {
        throw "xtask verify-pwsh-runtime 验签失败（exit=$LASTEXITCODE）。"
    }
}

$lock = Get-Content -LiteralPath $LockFile -Raw -Encoding UTF8 | ConvertFrom-Json
if (-not ($lock.PSObject.Properties.Name -contains 'presignedArchive') -or $null -eq $lock.presignedArchive) {
    throw "runtime.lock.json 缺少 presignedArchive 配置，无法拉取预签发运行时。"
}
$presigned = $lock.presignedArchive
if ([string]::IsNullOrWhiteSpace($presigned.fileName) -or
    [string]::IsNullOrWhiteSpace($presigned.url) -or
    [long]$presigned.bytes -le 0 -or
    -not (Test-HexDigest -Value $presigned.sha256 -Length 64) -or
    -not (Test-HexDigest -Value $presigned.manifestSha256 -Length 64) -or
    -not (Test-HexDigest -Value $presigned.keyFingerprint -Length 16)) {
    throw "runtime.lock.json 的 presignedArchive 字段不完整或摘要格式无效。"
}

if (-not $Force -and (Test-VerifiedRuntimeDirectory -Dir $OutDir -LockObj $lock)) {
    Invoke-XtaskVerify -ExePath $XtaskExe -RuntimeDir $OutDir -LockPath $LockFile
    Write-Information -MessageData "[fetch-runtime] Ready (verified cache hit): $OutDir (version=$($lock.runtimeVersion), manifestSha256=$($presigned.manifestSha256))" -InformationAction Continue
    exit 0
}

$zipToUse = ''
if ($ArchivePath) {
    if (-not (Test-Path -LiteralPath $ArchivePath -PathType Leaf)) {
        throw "指定的离线预签发运行时归档不存在：$ArchivePath"
    }
    $actualBytes = (Get-Item -LiteralPath $ArchivePath).Length
    $actualSha = Get-FileSha256Lower -Path $ArchivePath
    if ($actualBytes -ne [long]$presigned.bytes -or $actualSha -ne $presigned.sha256) {
        throw "离线预签发运行时归档校验失败（期望 $($presigned.bytes)B / $($presigned.sha256)，实际 ${actualBytes}B / $actualSha）。"
    }
    $zipToUse = (Resolve-Path -LiteralPath $ArchivePath).Path
} else {
    $cachedZip = Join-Path $CacheDir $presigned.fileName
    $cacheValid = $false
    if (Test-Path -LiteralPath $cachedZip -PathType Leaf) {
        $cachedBytes = (Get-Item -LiteralPath $cachedZip).Length
        $cachedSha = Get-FileSha256Lower -Path $cachedZip
        if ($cachedBytes -eq [long]$presigned.bytes -and $cachedSha -eq $presigned.sha256) {
            $cacheValid = $true
        } else {
            Remove-Item -LiteralPath $cachedZip -Force -ErrorAction SilentlyContinue
        }
    }
    if (-not $cacheValid) {
        $downloadUrl = if ($Url) { $Url } else { $presigned.url }
        Invoke-ArchiveDownload -DownloadUrl $downloadUrl -DestinationPath $cachedZip -ExpectedBytes ([long]$presigned.bytes) -ExpectedSha256 $presigned.sha256
    }
    $zipToUse = $cachedZip
}

$parentDir = Split-Path -Parent $OutDir
New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
$stageDir = Join-Path $parentDir ('.pwsh-runtime-stage-' + [Guid]::NewGuid().ToString('N'))
$backupDir = Join-Path $parentDir ('.pwsh-runtime-old-' + [Guid]::NewGuid().ToString('N'))
$swapped = $false
try {
    Expand-VerifiedRuntimeArchive -ZipPath $zipToUse -StageDir $stageDir -LockObj $lock
    Invoke-XtaskVerify -ExePath $XtaskExe -RuntimeDir $stageDir -LockPath $LockFile

    if (Test-Path -LiteralPath $OutDir) {
        if (Test-IsReparsePoint -Path $OutDir) {
            throw "目标运行时路径为符号链接或重解析点，拒绝替换：$OutDir"
        }
        Move-Item -LiteralPath $OutDir -Destination $backupDir -Force
    }
    try {
        [System.IO.Directory]::Move($stageDir, $OutDir)
        $swapped = $true
    } catch {
        if ((Test-Path -LiteralPath $backupDir) -and -not (Test-Path -LiteralPath $OutDir)) {
            try {
                [System.IO.Directory]::Move($backupDir, $OutDir)
            } catch {
                Write-Verbose $_.Exception.Message
            }
        }
        throw
    }

    if (Test-Path -LiteralPath $backupDir) {
        Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Information -MessageData "[fetch-runtime] Ready: $OutDir (version=$($lock.runtimeVersion), files=$($presigned.fileCount), manifestSha256=$($presigned.manifestSha256))" -InformationAction Continue
} finally {
    if (-not $swapped -and (Test-Path -LiteralPath $stageDir)) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

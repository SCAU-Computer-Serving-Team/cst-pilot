#Requires -Version 7.0
<#
.SYNOPSIS
    Runs `cargo` with process CPU affinity reserving 2 logical cores for the host OS.
#>
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$keep = [Math]::Min(62, [Math]::Max(1, [Environment]::ProcessorCount - 2))
(Get-Process -Id $PID).ProcessorAffinity = [IntPtr](([int64]1 -shl $keep) - 1)
& cargo @args
exit $LASTEXITCODE

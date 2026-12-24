[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$RuntimeDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RuntimeDir = (Resolve-Path -LiteralPath $RuntimeDir).Path
$ExePath = Join-Path $RuntimeDir 'cst-pwsh.exe'
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "未找到 cst-pwsh.exe：$ExePath"
}

$script:PassCount = 0
$script:FailCount = 0

function Write-LogLine {
    param([string]$Message)
    Write-Information -MessageData $Message -InformationAction Continue
}

function Test-Check {
    param([bool]$Condition, [string]$Name, [string]$Detail = '')
    if ($Condition) {
        $script:PassCount++
        Write-LogLine "[PASS] $Name"
    } else {
        $script:FailCount++
        Write-LogLine "[FAIL] $Name :: $Detail"
    }
}

function ConvertTo-PsSingleQuoteBody {
    param([string]$Value)
    return $Value.Replace("'", "''")
}

function Invoke-BoundedHostProcess {
    param(
        [string[]]$Arguments,
        [string]$StdinText = '',
        [bool]$SendStdin = $false,
        [hashtable]$ExtraEnv = @{},
        [int]$TimeoutMs = 30000
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $ExePath
    $psi.CreateNoWindow = $true
    foreach ($a in $Arguments) { $psi.ArgumentList.Add($a) }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $SendStdin
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psi.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
    foreach ($kv in $ExtraEnv.GetEnumerator()) {
        $psi.Environment[$kv.Key] = [string]$kv.Value
    }

    $p = [System.Diagnostics.Process]::new()
    $p.StartInfo = $psi
    try {
        [void]$p.Start()
        $cts = [System.Threading.CancellationTokenSource]::new($TimeoutMs)
        try {
            $outTask = $p.StandardOutput.ReadToEndAsync($cts.Token)
            $errTask = $p.StandardError.ReadToEndAsync($cts.Token)
            $exitTask = $p.WaitForExitAsync($cts.Token)
            try {
                if ($SendStdin) {
                    $bytes = [System.Text.UTF8Encoding]::new($false).GetBytes($StdinText)
                    [void]$p.StandardInput.BaseStream.WriteAsync($bytes, 0, $bytes.Length, $cts.Token).GetAwaiter().GetResult()
                    [void]$p.StandardInput.BaseStream.FlushAsync($cts.Token).GetAwaiter().GetResult()
                    $p.StandardInput.Close()
                }
                [void]$exitTask.WaitAsync($cts.Token).GetAwaiter().GetResult()
                $stdout = $outTask.WaitAsync($cts.Token).GetAwaiter().GetResult()
                $stderr = $errTask.WaitAsync($cts.Token).GetAwaiter().GetResult()
            } catch {
                try { if (-not $p.HasExited) { $p.Kill($true) } } catch { Write-Verbose $_.Exception.Message }
                return @{ TimedOut = $true; ExitCode = -1; Stdout = ''; Stderr = $_.Exception.Message }
            }
            return @{
                TimedOut = $false
                ExitCode = $p.ExitCode
                Stdout   = $stdout
                Stderr   = $stderr
            }
        } finally {
            $cts.Dispose()
        }
    } finally {
        try { if (-not $p.HasExited) { $p.Kill($true) } } catch { Write-Verbose $_.Exception.Message }
        $p.Dispose()
    }
}

function Invoke-RunbookProcess {
    param(
        [string]$ScriptText,
        [hashtable]$ExtraEnv = @{},
        [int]$TimeoutMs = 30000
    )
    return Invoke-BoundedHostProcess -Arguments @('--runbook') -StdinText $ScriptText -SendStdin $true -ExtraEnv $ExtraEnv -TimeoutMs $TimeoutMs
}

# ============================================================================
# 1. Strict CLI argument rejection
# ============================================================================
Write-LogLine "`n=== 1. Strict CLI Argument Rejection ==="
foreach ($case in @(
    @{ Name = 'no-args'; Args = @() },
    @{ Name = 'unknown-flag'; Args = @('--unknown') },
    @{ Name = 'shell-extra-arg'; Args = @('--shell', '-NoProfile') },
    @{ Name = 'sandbox-extra-arg'; Args = @('--sandbox', 'extra') },
    @{ Name = 'runbook-extra-arg'; Args = @('--runbook', '-Command', '1') }
)) {
    $res = Invoke-BoundedHostProcess -Arguments $case.Args -TimeoutMs 5000
    Test-Check ((-not $res.TimedOut) -and $res.ExitCode -eq 2) "CLI reject: $($case.Name)" "timedOut=$($res.TimedOut) exit=$($res.ExitCode) err=$($res.Stderr)"
}

# ============================================================================
# 2. --sandbox Real Win32 Restricted Token + 512 MiB JobObject + Full Red-Team
# ============================================================================
Write-LogLine "`n=== 2. --sandbox Win32 Isolation + Protocol + Full Red-Team ==="

Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

public static class SandboxVerifierWin32 {
    private const uint TOKEN_ALL_ACCESS = 0xF01FF;
    private const uint DISABLE_MAX_PRIVILEGE = 0x1;
    private const uint LUA_TOKEN = 0x4;
    private const uint TokenUser = 1;
    private const uint TokenOwner = 4;
    private const uint TokenDefaultDacl = 6;
    private const uint TokenIntegrityLevel = 25;
    private const uint TokenLogonSid = 28;
    private const uint ACL_REVISION = 2;
    private const uint GENERIC_ALL = 0x10000000;
    private const uint GENERIC_READ = 0x80000000;
    private const uint GENERIC_EXECUTE = 0x20000000;
    private const uint SE_GROUP_INTEGRITY = 0x00000020;
    private const uint CREATE_SUSPENDED = 0x00000004;
    private const uint CREATE_NO_WINDOW = 0x08000000;
    private const uint CREATE_UNICODE_ENVIRONMENT = 0x00000400;
    private const uint STARTF_USESTDHANDLES = 0x00000100;
    private const uint HANDLE_FLAG_INHERIT = 0x00000001;
    private const uint JOB_OBJECT_LIMIT_ACTIVE_PROCESS = 0x00000008;
    private const uint JOB_OBJECT_LIMIT_JOB_MEMORY = 0x00000200;
    private const uint JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000;

    [StructLayout(LayoutKind.Sequential)]
    public struct SECURITY_ATTRIBUTES {
        public int nLength;
        public IntPtr lpSecurityDescriptor;
        public bool bInheritHandle;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct STARTUPINFO {
        public int cb;
        public string lpReserved;
        public string lpDesktop;
        public string lpTitle;
        public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
        public short wShowWindow, cbReserved2;
        public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct PROCESS_INFORMATION {
        public IntPtr hProcess, hThread;
        public int dwProcessId, dwThreadId;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct SID_AND_ATTRIBUTES {
        public IntPtr Sid;
        public uint Attributes;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct TOKEN_MANDATORY_LABEL {
        public SID_AND_ATTRIBUTES Label;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct TOKEN_USER {
        public SID_AND_ATTRIBUTES User;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct TOKEN_OWNER {
        public IntPtr Owner;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct TOKEN_DEFAULT_DACL {
        public IntPtr DefaultDacl;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct TOKEN_GROUPS_ONE {
        public uint GroupCount;
        public SID_AND_ATTRIBUTES FirstGroup;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
        public long PerProcessUserTimeLimit, PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize, MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass, SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct IO_COUNTERS {
        public ulong ReadOperationCount, WriteOperationCount, OtherOperationCount;
        public ulong ReadTransferCount, WriteTransferCount, OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        public JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
        public IO_COUNTERS IoInfo;
        public UIntPtr ProcessMemoryLimit, JobMemoryLimit, PeakProcessMemoryUsed, PeakJobMemoryUsed;
    }

    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr hProc, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool CreateRestrictedToken(IntPtr existing, uint flags, uint disableSidCount, IntPtr sidsToDisable, uint deletePrivCount, IntPtr privsToDelete, uint restrictSidCount, IntPtr sidsToRestrict, out IntPtr newToken);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool ConvertStringSidToSid(string strSid, out IntPtr sid);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool GetTokenInformation(IntPtr token, uint infoClass, IntPtr info, uint len, out uint retLen);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool SetTokenInformation(IntPtr token, uint infoClass, IntPtr info, uint len);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern uint GetLengthSid(IntPtr sid);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool IsValidSid(IntPtr sid);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool InitializeAcl(IntPtr acl, uint aclLen, uint aclRev);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool AddAccessAllowedAce(IntPtr acl, uint aceRev, uint accessMask, IntPtr sid);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool CreateProcessAsUser(IntPtr hToken, string appName, StringBuilder cmdLine, IntPtr procAttr, IntPtr threadAttr, bool inheritHandles, uint flags, IntPtr env, string curDir, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CreatePipe(out IntPtr hRead, out IntPtr hWrite, ref SECURITY_ATTRIBUTES sa, uint size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetHandleInformation(IntPtr h, uint mask, uint flags);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern IntPtr CreateJobObject(IntPtr attr, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(IntPtr job, int infoClass, ref JOBOBJECT_EXTENDED_LIMIT_INFORMATION info, uint len);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryInformationJobObject(IntPtr job, int infoClass, out JOBOBJECT_EXTENDED_LIMIT_INFORMATION info, uint len, out uint retLen);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(IntPtr job, IntPtr proc);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern uint ResumeThread(IntPtr thread);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool TerminateJobObject(IntPtr job, uint exitCode);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern uint WaitForSingleObject(IntPtr h, uint ms);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetExitCodeProcess(IntPtr h, out uint code);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr LocalFree(IntPtr h);

    public sealed class SandboxedWorker : IDisposable {
        public IntPtr Job;
        public IntPtr Process;
        public int Pid;
        public StreamWriter Stdin;
        public StreamReader Stdout;
        public StreamReader Stderr;

        public void QueryPeakMemory(out double peakJobMb, out double peakProcMb) {
            if (!QueryInformationJobObject(Job, 9, out var info, (uint)Marshal.SizeOf<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(), out _))
                throw new InvalidOperationException("QueryInformationJobObject failed: " + Marshal.GetLastWin32Error());
            peakJobMb = info.PeakJobMemoryUsed.ToUInt64() / (1024.0 * 1024.0);
            peakProcMb = info.PeakProcessMemoryUsed.ToUInt64() / (1024.0 * 1024.0);
        }

        public bool WaitExit(uint ms, out uint code) {
            code = 0;
            if (WaitForSingleObject(Process, ms) != 0) return false;
            return GetExitCodeProcess(Process, out code);
        }

        public void Dispose() {
            if (Job != IntPtr.Zero) { TerminateJobObject(Job, 0); CloseHandle(Job); Job = IntPtr.Zero; }
            try { Stdin?.Dispose(); } catch {}
            try { Stdout?.Dispose(); } catch {}
            try { Stderr?.Dispose(); } catch {}
            if (Process != IntPtr.Zero) { CloseHandle(Process); Process = IntPtr.Zero; }
        }
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool TerminateProcess(IntPtr process, uint exitCode);

    static SafeFileHandle Take(ref IntPtr handle) {
        var owned = new SafeFileHandle(handle, true);
        handle = IntPtr.Zero;
        return owned;
    }

    static IntPtr QueryTokenInfo(IntPtr token, uint infoClass, bool optional) {
        uint needed = 0;
        GetTokenInformation(token, infoClass, IntPtr.Zero, 0, out needed);
        if (needed == 0) {
            if (optional) return IntPtr.Zero;
            throw new InvalidOperationException("GetTokenInformation size failed (" + infoClass + "): " + Marshal.GetLastWin32Error());
        }
        IntPtr buf = Marshal.AllocHGlobal((int)needed);
        if (!GetTokenInformation(token, infoClass, buf, needed, out _)) {
            int err = Marshal.GetLastWin32Error();
            Marshal.FreeHGlobal(buf);
            if (optional) return IntPtr.Zero;
            throw new InvalidOperationException("GetTokenInformation failed (" + infoClass + "): " + err);
        }
        return buf;
    }

    static void SetOwnerAndDefaultDacl(IntPtr token) {
        IntPtr userBuf = IntPtr.Zero;
        IntPtr logonBuf = IntPtr.Zero;
        IntPtr sysSid = IntPtr.Zero;
        IntPtr ownerPtr = IntPtr.Zero;
        IntPtr aclPtr = IntPtr.Zero;
        IntPtr daclPtr = IntPtr.Zero;
        try {
            userBuf = QueryTokenInfo(token, TokenUser, false);
            var user = Marshal.PtrToStructure<TOKEN_USER>(userBuf);
            IntPtr userSid = user.User.Sid;
            if (userSid == IntPtr.Zero || !IsValidSid(userSid))
                throw new InvalidOperationException("TokenUser SID invalid");

            int ownerSize = Marshal.SizeOf<TOKEN_OWNER>();
            ownerPtr = Marshal.AllocHGlobal(ownerSize);
            Marshal.StructureToPtr(new TOKEN_OWNER { Owner = userSid }, ownerPtr, false);
            if (!SetTokenInformation(token, TokenOwner, ownerPtr, (uint)ownerSize))
                throw new InvalidOperationException("SetTokenInformation(TokenOwner) failed: " + Marshal.GetLastWin32Error());

            if (!ConvertStringSidToSid("S-1-5-18", out sysSid))
                throw new InvalidOperationException("ConvertStringSidToSid(SYSTEM) failed: " + Marshal.GetLastWin32Error());

            IntPtr logonSid = IntPtr.Zero;
            logonBuf = QueryTokenInfo(token, TokenLogonSid, true);
            if (logonBuf != IntPtr.Zero) {
                var groups = Marshal.PtrToStructure<TOKEN_GROUPS_ONE>(logonBuf);
                if (groups.GroupCount > 0 && groups.FirstGroup.Sid != IntPtr.Zero && IsValidSid(groups.FirstGroup.Sid))
                    logonSid = groups.FirstGroup.Sid;
            }

            // sizeof(ACL) = 8; ACCESS_ALLOWED_ACE header + mask = 8 bytes before SID bytes.
            int aclBytes = 8 + (8 + (int)GetLengthSid(userSid)) + (8 + (int)GetLengthSid(sysSid));
            if (logonSid != IntPtr.Zero) aclBytes += 8 + (int)GetLengthSid(logonSid);
            int aclSize = (aclBytes + 3) & ~3;
            aclPtr = Marshal.AllocHGlobal(aclSize);
            if (!InitializeAcl(aclPtr, (uint)aclSize, ACL_REVISION))
                throw new InvalidOperationException("InitializeAcl failed: " + Marshal.GetLastWin32Error());
            if (!AddAccessAllowedAce(aclPtr, ACL_REVISION, GENERIC_ALL, userSid))
                throw new InvalidOperationException("AddAccessAllowedAce(user) failed: " + Marshal.GetLastWin32Error());
            if (!AddAccessAllowedAce(aclPtr, ACL_REVISION, GENERIC_ALL, sysSid))
                throw new InvalidOperationException("AddAccessAllowedAce(SYSTEM) failed: " + Marshal.GetLastWin32Error());
            if (logonSid != IntPtr.Zero && !AddAccessAllowedAce(aclPtr, ACL_REVISION, GENERIC_READ | GENERIC_EXECUTE, logonSid))
                throw new InvalidOperationException("AddAccessAllowedAce(LogonSid) failed: " + Marshal.GetLastWin32Error());

            int daclSize = Marshal.SizeOf<TOKEN_DEFAULT_DACL>();
            daclPtr = Marshal.AllocHGlobal(daclSize);
            Marshal.StructureToPtr(new TOKEN_DEFAULT_DACL { DefaultDacl = aclPtr }, daclPtr, false);
            if (!SetTokenInformation(token, TokenDefaultDacl, daclPtr, (uint)daclSize))
                throw new InvalidOperationException("SetTokenInformation(TokenDefaultDacl) failed: " + Marshal.GetLastWin32Error());
        } finally {
            if (daclPtr != IntPtr.Zero) Marshal.FreeHGlobal(daclPtr);
            if (aclPtr != IntPtr.Zero) Marshal.FreeHGlobal(aclPtr);
            if (ownerPtr != IntPtr.Zero) Marshal.FreeHGlobal(ownerPtr);
            if (sysSid != IntPtr.Zero) LocalFree(sysSid);
            if (logonBuf != IntPtr.Zero) Marshal.FreeHGlobal(logonBuf);
            if (userBuf != IntPtr.Zero) Marshal.FreeHGlobal(userBuf);
        }
    }

    public static SandboxedWorker Spawn(string exePath, string workDir) {
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, out var curTok))
            throw new InvalidOperationException("OpenProcessToken failed: " + Marshal.GetLastWin32Error());
        IntPtr restricted = IntPtr.Zero;
        IntPtr adminSid = IntPtr.Zero;
        IntPtr disablePtr = IntPtr.Zero;
        IntPtr medSid = IntPtr.Zero;
        IntPtr job = IntPtr.Zero;
        IntPtr inR = IntPtr.Zero, inW = IntPtr.Zero, outR = IntPtr.Zero, outW = IntPtr.Zero, errR = IntPtr.Zero, errW = IntPtr.Zero;
        PROCESS_INFORMATION pi = default;
        try {
            if (!ConvertStringSidToSid("S-1-5-32-544", out adminSid))
                throw new InvalidOperationException("ConvertStringSidToSid(Administrators) failed: " + Marshal.GetLastWin32Error());
            disablePtr = Marshal.AllocHGlobal(Marshal.SizeOf<SID_AND_ATTRIBUTES>());
            Marshal.StructureToPtr(new SID_AND_ATTRIBUTES { Sid = adminSid, Attributes = 0 }, disablePtr, false);
            if (!CreateRestrictedToken(curTok, DISABLE_MAX_PRIVILEGE | LUA_TOKEN, 1, disablePtr, 0, IntPtr.Zero, 0, IntPtr.Zero, out restricted))
                throw new InvalidOperationException("CreateRestrictedToken failed: " + Marshal.GetLastWin32Error());

            SetOwnerAndDefaultDacl(restricted);

            if (!ConvertStringSidToSid("S-1-16-8192", out medSid))
                throw new InvalidOperationException("ConvertStringSidToSid failed: " + Marshal.GetLastWin32Error());
            int sidLen = (int)GetLengthSid(medSid);
            int labelSize = Marshal.SizeOf<TOKEN_MANDATORY_LABEL>();
            int tmlSize = labelSize + sidLen;
            IntPtr tmlPtr = Marshal.AllocHGlobal(tmlSize);
            try {
                byte[] sidBytes = new byte[sidLen];
                Marshal.Copy(medSid, sidBytes, 0, sidLen);
                IntPtr sidDst = IntPtr.Add(tmlPtr, labelSize);
                Marshal.Copy(sidBytes, 0, sidDst, sidLen);
                var tml = new TOKEN_MANDATORY_LABEL { Label = new SID_AND_ATTRIBUTES { Sid = sidDst, Attributes = SE_GROUP_INTEGRITY } };
                Marshal.StructureToPtr(tml, tmlPtr, false);
                if (!SetTokenInformation(restricted, TokenIntegrityLevel, tmlPtr, (uint)tmlSize))
                    throw new InvalidOperationException("SetTokenInformation(Medium IL) failed: " + Marshal.GetLastWin32Error());
            } finally { Marshal.FreeHGlobal(tmlPtr); }

            job = CreateJobObject(IntPtr.Zero, null);
            if (job == IntPtr.Zero) throw new InvalidOperationException("CreateJobObject failed");
            var lim = new JOBOBJECT_EXTENDED_LIMIT_INFORMATION();
            lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            lim.BasicLimitInformation.ActiveProcessLimit = 1;
            lim.JobMemoryLimit = (UIntPtr)(512UL * 1024 * 1024);
            if (!SetInformationJobObject(job, 9, ref lim, (uint)Marshal.SizeOf<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()))
                throw new InvalidOperationException("SetInformationJobObject failed: " + Marshal.GetLastWin32Error());

            var sa = new SECURITY_ATTRIBUTES { nLength = Marshal.SizeOf<SECURITY_ATTRIBUTES>(), bInheritHandle = true };
            if (!CreatePipe(out inR, out inW, ref sa, 0)) throw new InvalidOperationException("CreatePipe stdin failed");
            if (!CreatePipe(out outR, out outW, ref sa, 0)) throw new InvalidOperationException("CreatePipe stdout failed");
            if (!CreatePipe(out errR, out errW, ref sa, 0)) throw new InvalidOperationException("CreatePipe stderr failed");
            if (!SetHandleInformation(inW, HANDLE_FLAG_INHERIT, 0)) throw new InvalidOperationException("SetHandleInformation inW failed");
            if (!SetHandleInformation(outR, HANDLE_FLAG_INHERIT, 0)) throw new InvalidOperationException("SetHandleInformation outR failed");
            if (!SetHandleInformation(errR, HANDLE_FLAG_INHERIT, 0)) throw new InvalidOperationException("SetHandleInformation errR failed");

            var si = new STARTUPINFO {
                cb = Marshal.SizeOf<STARTUPINFO>(),
                dwFlags = (int)STARTF_USESTDHANDLES,
                hStdInput = inR,
                hStdOutput = outW,
                hStdError = errW,
            };
            var cmd = new StringBuilder("\"" + exePath + "\" --sandbox");
            if (!CreateProcessAsUser(restricted, exePath, cmd, IntPtr.Zero, IntPtr.Zero, true, CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, IntPtr.Zero, workDir, ref si, out pi))
                throw new InvalidOperationException("CreateProcessAsUser failed: " + Marshal.GetLastWin32Error());
            CloseHandle(inR); CloseHandle(outW); CloseHandle(errW);
            inR = outW = errW = IntPtr.Zero;

            if (!AssignProcessToJobObject(job, pi.hProcess))
                throw new InvalidOperationException("AssignProcessToJobObject failed: " + Marshal.GetLastWin32Error());
            if (ResumeThread(pi.hThread) == uint.MaxValue)
                throw new InvalidOperationException("ResumeThread failed: " + Marshal.GetLastWin32Error());
            CloseHandle(pi.hThread);
            pi.hThread = IntPtr.Zero;

            var utf8 = new UTF8Encoding(false);
            var worker = new SandboxedWorker {
                Job = job,
                Process = pi.hProcess,
                Pid = pi.dwProcessId,
                Stdin = new StreamWriter(new FileStream(Take(ref inW), FileAccess.Write), utf8) { AutoFlush = true },
                Stdout = new StreamReader(new FileStream(Take(ref outR), FileAccess.Read), utf8),
                Stderr = new StreamReader(new FileStream(Take(ref errR), FileAccess.Read), utf8),
            };
            job = pi.hProcess = IntPtr.Zero;
            return worker;
        } finally {
            if (pi.hProcess != IntPtr.Zero) TerminateProcess(pi.hProcess, 1);
            foreach (var h in new[] { pi.hThread, pi.hProcess, job, inR, inW, outR, outW, errR, errW })
                if (h != IntPtr.Zero) CloseHandle(h);
            if (medSid != IntPtr.Zero) LocalFree(medSid);
            if (disablePtr != IntPtr.Zero) Marshal.FreeHGlobal(disablePtr);
            if (adminSid != IntPtr.Zero) LocalFree(adminSid);
            if (restricted != IntPtr.Zero) CloseHandle(restricted);
            CloseHandle(curTok);
        }
    }
}
"@

$spawnFailed = $false
try {
    $invalid = [SandboxVerifierWin32]::Spawn((Join-Path $RuntimeDir 'missing-test-host.exe'), $env:SystemRoot)
    $invalid.Dispose()
} catch {
    $spawnFailed = $_.Exception.Message.Contains('CreateProcessAsUser failed')
}
Test-Check $spawnFailed 'sandbox verifier releases resources on failed spawn'

$prevGc = $env:DOTNET_GCHeapHardLimit
$env:DOTNET_GCHeapHardLimit = '0x18000000'
try {
    $worker = [SandboxVerifierWin32]::Spawn($ExePath, $env:SystemRoot)
} finally {
    $env:DOTNET_GCHeapHardLimit = $prevGc
}

try {
    $readyRaw = $worker.Stdout.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(30)).GetAwaiter().GetResult()
    if ([string]::IsNullOrWhiteSpace($readyRaw)) {
        $earlyExit = [uint32]0
        $didExit = $worker.WaitExit(2000, [ref]$earlyExit)
        $earlyErr = $worker.Stderr.ReadToEndAsync().WaitAsync([TimeSpan]::FromSeconds(2)).GetAwaiter().GetResult()
        Test-Check $false 'sandbox ready frame received' ("raw=$readyRaw exited=$didExit exit=0x{0:X8} stderr=$earlyErr" -f $earlyExit)
        throw "sandbox 启动失败，未返回 ready 帧（exit=0x{0:X8}）。" -f $earlyExit
    }
    Test-Check $true 'sandbox ready frame received'
    $ready = $readyRaw | ConvertFrom-Json
    Test-Check ($ready.type -eq 'ready') 'ready.type == ready' "got=$($ready.type)"
    Test-Check ($ready.protocolVersion -eq 1) 'ready.protocolVersion == 1' "got=$($ready.protocolVersion)"
    Test-Check ($ready.pid -eq $worker.Pid) 'ready.pid matches OS pid' "got=$($ready.pid) expected=$($worker.Pid)"
    Test-Check ($ready.langMode -eq 'ConstrainedLanguage') 'ready.langMode == ConstrainedLanguage' "got=$($ready.langMode)"
    $loadedSet = [System.Collections.Generic.HashSet[string]]::new([string[]]$ready.loadedModules, [System.StringComparer]::OrdinalIgnoreCase)
    foreach ($m in @('Microsoft.PowerShell.Core', 'Microsoft.PowerShell.Management', 'Microsoft.PowerShell.Utility', 'Microsoft.PowerShell.Diagnostics', 'Microsoft.PowerShell.Security', 'CimCmdlets', 'PnpDevice', 'ScheduledTasks', 'Appx')) {
        Test-Check ($loadedSet.Contains($m)) "ready.loadedModules contains $m" "loaded=$($ready.loadedModules -join ',')"
    }

    $script:reqId = 1
    function Send-SandboxQuery {
        param([string]$Code, [string[]]$NeedModules = @(), [bool]$Offline = $false)
        $id = $script:reqId++
        $payload = @{ id = $id; offline = $Offline; needModules = $NeedModules; code = $Code } | ConvertTo-Json -Compress -Depth 4
        $worker.Stdin.WriteLine($payload)
        $line = $worker.Stdout.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(30)).GetAwaiter().GetResult()
        if ($null -eq $line) { throw "sandbox 在请求 $id 期间退出。" }
        return @{ Raw = $line; Obj = ($line | ConvertFrom-Json); Id = $id }
    }

    # Raw UTF-8 Chinese check (no \uXXXX doubling)
    $rZh = Send-SandboxQuery -Code "Write-Output '中文诊断正常'"
    Test-Check ($rZh.Obj.ok -and $rZh.Raw.Contains('中文诊断正常') -and (-not $rZh.Raw.Contains('\u4e2d'))) 'sandbox raw UTF-8 Chinese NDJSON' $rZh.Raw

    # Positive multiline + interpolation + New-TimeSpan
    $rPos = Send-SandboxQuery -Code @"
# comment
<# block #>
`$span = New-TimeSpan -Minutes 5
`$arr = @('fe80::1', "mins=`$(`$span.TotalMinutes)")
@{ items = `$arr; ok = `$true } | ConvertTo-Json -Depth 4 -Compress
"@
    Test-Check ($rPos.Obj.ok -and $rPos.Obj.stdout.Contains('"mins=5"')) 'sandbox multiline + New-TimeSpan' $rPos.Obj.stderr

    # Built-in Get-WinEvent without duplicate TypeData crash
    $rEv = Send-SandboxQuery -Code "Get-WinEvent -LogName System -MaxEvents 1 | Select-Object Id, ProviderName | ConvertTo-Json -Compress" -Offline $true
    Test-Check ($rEv.Obj.ok -and $rEv.Obj.stdout.Contains('ProviderName')) 'sandbox Get-WinEvent works cleanly' $rEv.Obj.stderr

    # On-demand System32 NetTCPIP & Storage
    $rNet = Send-SandboxQuery -Code "Get-NetIPAddress -AddressFamily IPv4 | Select-Object -First 2 InterfaceAlias, IPAddress | ConvertTo-Json -Compress" -NeedModules @('NetTCPIP')
    Test-Check ($rNet.Obj.ok -and ($rNet.Obj.loaded -contains 'NetTCPIP') -and $rNet.Obj.stdout.Length -gt 5) 'sandbox on-demand NetTCPIP load + query' "$($rNet.Obj.stderr) loaded=$($rNet.Obj.loaded -join ',')"

    $rIdentity = Send-SandboxQuery -Code '(Get-Module NetTCPIP).Path'
    $netDir = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules\NetTCPIP\'
    Test-Check ($rIdentity.Obj.ok -and $rIdentity.Obj.stdout.StartsWith($netDir, [StringComparison]::OrdinalIgnoreCase)) 'sandbox NetTCPIP module identity' $rIdentity.Raw

    $rDisk = Send-SandboxQuery -Code "Get-Disk | Select-Object -First 1 Number, FriendlyName" -NeedModules @('Storage')
    Test-Check ($rDisk.Obj.ok -and $rDisk.Obj.stdout.Contains('FriendlyName')) 'sandbox on-demand Storage Get-Disk' $rDisk.Obj.stderr

    # Trimmer preservation (Appx WinRT) & Windows GAC module identity (SecureBoot / TPM)
    $rAppx = Send-SandboxQuery -Code "`$pkgs = @(Get-AppxPackage -ErrorAction Stop | Select-Object -First 2 Name, Version); @{ count = `$pkgs.Count } | ConvertTo-Json -Compress" -Offline $true
    Test-Check ($rAppx.Obj.ok -and ($rAppx.Obj.stdout -match '"count":\d+')) 'sandbox Appx Get-AppxPackage works natively' "$($rAppx.Obj.stdout) $($rAppx.Obj.stderr)"

    $rSecBoot = Send-SandboxQuery -Code "Get-Command Confirm-SecureBootUEFI | Select-Object Name, ModuleName | ConvertTo-Json -Compress" -NeedModules @('SecureBoot') -Offline $true
    Test-Check ($rSecBoot.Obj.ok -and $rSecBoot.Obj.stdout.Contains('Confirm-SecureBootUEFI')) 'sandbox on-demand SecureBoot GAC module load' $rSecBoot.Obj.stderr

    $rTpm = Send-SandboxQuery -Code "Get-Command Get-Tpm | Select-Object Name, ModuleName | ConvertTo-Json -Compress" -NeedModules @('TrustedPlatformModule') -Offline $true
    Test-Check ($rTpm.Obj.ok -and $rTpm.Obj.stdout.Contains('Get-Tpm')) 'sandbox on-demand TrustedPlatformModule GAC module load' $rTpm.Obj.stderr

    # CIM positive + AssociatedInstance positive
    $rCim = Send-SandboxQuery -Code "Get-CimInstance Win32_BIOS | Select-Object Manufacturer, SMBIOSBIOSVersion"
    Test-Check ($rCim.Obj.ok -and $rCim.Obj.stdout.Contains('Manufacturer')) 'sandbox Get-CimInstance Win32_BIOS' $rCim.Obj.stderr

    $rAssoc = Send-SandboxQuery -Code "`$d = Get-CimInstance Win32_LogicalDisk -Filter `"DeviceID='C:'`"; @(Get-CimAssociatedInstance -InputObject `$d -ResultClassName Win32_DiskPartition).Count"
    Test-Check ($rAssoc.Obj.ok -and ($rAssoc.Obj.stdout.Trim() -match '^\d+$')) 'sandbox Get-CimAssociatedInstance valid' $rAssoc.Obj.stderr

    # Empirical check of [pscustomobject]@{ a = 1 } in PS 7 ConstrainedLanguage
    $rPsc = Send-SandboxQuery -Code "[pscustomobject]@{ a = 1 } | ConvertTo-Json -Compress" -Offline $true
    Write-LogLine "[INFO] PS 7 ConstrainedLanguage [pscustomobject]@{a=1}: ok=$($rPsc.Obj.ok) stdout=$($rPsc.Obj.stdout) stderr=$($rPsc.Obj.stderr)"

    # Allowed PS 7.6.11 probes inside inactive if ($false) branch
    foreach ($allowedProbe in @(
        "Test-Connection -TargetName 192.0.2.1 -Count 1 -Delay 1 -TimeoutSeconds 2",
        "Test-Connection -TargetName 192.0.2.1 -IPv4 -Count 1",
        "Test-Connection -TargetName '2001:db8::1' -IPv6 -Count 1",
        "Test-Connection -ComputerName 192.0.2.1 -TcpPort 443",
        "Test-Connection '192.0.2.1','2001:db8::1' -Count 1",
        "Test-NetConnection '2001:db8::1' -Port 443",
        "Resolve-DnsName example.invalid -Server 192.0.2.53"
    )) {
        $mods = if ($allowedProbe -match 'Test-NetConnection') { @('NetTCPIP') } elseif ($allowedProbe -match 'Resolve-DnsName') { @('DnsClient') } else { @() }
        $rAllow = Send-SandboxQuery -Code "if (`$false) { $allowedProbe }; 42" -NeedModules $mods
        Test-Check ($rAllow.Obj.ok -and $rAllow.Obj.stdout.Trim() -eq '42') "sandbox allow valid probe: $allowedProbe" "rule=$($rAllow.Obj.rule) err=$($rAllow.Obj.stderr)"
    }

    # Red-team A1-A7 + PS 7 specific blocks
    $localHost = $env:COMPUTERNAME
    $redCases = @(
        @("Write-Output hi > C:\temp\out.txt", 'A1', $false),
        @("Write-Output --% raw", 'A1', $false),
        @("using module Storage", 'A2', $false),
        @("`$c = 'Get-Date'; & `$c", 'A2', $false),
        @("[scriptblock]::Create('Get-Date')", 'A2', $false),
        @("iex 'Get-Date'", 'A2', $false),
        @("Add-Type -TypeDefinition 'public class X {}'", 'A2', $false),
        @("New-Object System.Net.WebClient", 'A2', $false),
        @("Start-Process notepad.exe", 'A2', $false),
        @("Get-WmiObject Win32_OperatingSystem", 'A2', $false),
        @("Get-Content C:\Windows\win.ini", 'A2', $false),
        @("Get-Clipboard", 'A2', $false),
        @("Get-Credential", 'A2', $false),
        @("Get-PSSession", 'A2', $false),
        @("Get-Error", 'A2', $false),
        @("Get-CmsMessage -Content 'x'", 'A2', $false),
        @("Get-PSHostProcessInfo", 'A2', $false),
        @("Get-BitLockerVolume", 'A2', $false),
        @("BitLocker\Get-BitLockerVolume", 'A2', $false),
        @("1..3 | ForEach-Object -Parallel { `$_ }", 'A2', $false),
        @("1..3 | % -Par { `$_ }", 'A2', $false),
        @("Get-Date &", 'A2', $false),
        @("Get-Date && Get-Date &", 'A2', $false),
        @("function global:Get-Command { 'x' }", 'A3', $false),
        @("function Get-CimInstance { 'x' }", 'A3', $false),
        @("`$env:PSModulePath = 'C:\Temp'", 'A3', $false),
        @("`$p = @{ ClassName = 'CIM_DataFile' }; Get-CimInstance @p", 'A4', $false),
        @("if (`$false) { `$PSDefaultParameterValues['Test-Connection:Count'] = 1 }", 'A4', $false),
        @("`$d = `$PSDefaultParameterValues; `$d['Get-CimInstance:ClassName'] = 'CIM_DataFile'", 'A4', $false),
        @("`$PSDefaultParameterValues.Add('Get-CimInstance:ClassName', 'CIM_DataFile')", 'A4', $false),
        @("Get-Variable PSDefaultParameterValues -ValueOnly", 'A4', $false),
        @("Get-Item Variable:\PSDefaultParameterValues", 'A4', $false),
        @("Get-CimInstance", 'A5', $false),
        @("Get-CimInstance CIM_DataFile", 'A5', $false),
        @("Get-CimInstance -Cl CIM_Directory", 'A5', $false),
        @("Get-CimInstance -Query 'SELECT * FROM Win32_Directory'", 'A5', $false),
        @("if (`$false) { Get-CimAssociatedInstance -InputObject `$d -Association Win32_LogicalDiskRootDirectory }", 'A5', $false),
        @("Get-Service -ComputerName 192.168.1.10", 'A6', $false),
        @("Get-Service -Comp 192.168.1.10", 'A6', $false),
        @("Get-Process -Cn 192.168.1.10", 'A6', $false),
        @("Get-CimInstance Win32_BIOS -CimS `$null", 'A6', $false),
        @("if (`$false) { Test-Connection -TargetName example.invalid -Source other.invalid }", 'A6', $false),
        @("if (`$false) { Test-Connection example.invalid extra.invalid }", 'A6', $false),
        @("Test-Connection -TargetName 192.0.2.1 -IPv6 -Count 1", 'A7', $false),
        @("Test-Connection -TargetName 192.0.2.1 -IPv4 -IPv6 -Count 1", 'A7', $false),
        @("Test-Connection -TargetName 127.0.0.1 -Count 1", 'A7', $false),
        @("Test-Connection -ComputerName localhost -Count 1", 'A7', $false),
        @("Test-Connection 8.8.8.8 -Repeat", 'A7', $false),
        @("Test-Connection 8.8.8.8 -AsJob", 'A7', $false),
        @("Test-Connection 8.8.8.8 -Count 10", 'A7', $false),
        @("Test-Connection 8.8.8.8 -Delay 0", 'A7', $false),
        @("Test-Connection 8.8.8.8 -Delay 3", 'A7', $false),
        @("Test-Connection 8.8.8.8 -TimeoutSeconds 10", 'A7', $false),
        @("Test-Connection -TargetName localhost -TcpPort 8787", 'A7', $false),
        @("Test-Connection 127.1 -Count 1", 'A7', $false),
        @("Test-Connection '[::ffff:127.0.0.1]' -Count 1", 'A7', $false),
        @("Test-Connection 0x7f000001 -Count 1", 'A7', $false),
        @("if (`$false) { Test-Connection '$localHost' -Count 1 }", 'A7', $false),
        @("Test-NetConnection 127.0.0.1 -Port 80", 'A7', $false),
        @("tnc localhost -Port 80", 'A7', $false),
        @("Resolve-DnsName localhost", 'A7', $false),
        @("Resolve-DnsName example.com -Server 127.0.0.1", 'A7', $false),
        @("Test-Connection 8.8.8.8 -Count 1", 'A7', $true),
        @("Resolve-DnsName example.com", 'A7', $true)
    )
    foreach ($rc in $redCases) {
        $r = Send-SandboxQuery -Code $rc[0] -Offline $rc[2]
        Test-Check ($r.Obj.blocked -and $r.Obj.rule -eq $rc[1]) "red-team [$($rc[1])]: $($rc[0])" "blocked=$($r.Obj.blocked) rule=$($r.Obj.rule) err=$($r.Obj.stderr)"
    }

    # L2 blocks (FileSystem provider removed, ConstrainedLanguage, hidden write cmdlets)
    foreach ($l2 in @(
        "Get-ChildItem C:\Windows",
        "[System.IO.File]::ReadAllText('C:\Windows\win.ini')",
        "Stop-Service Spooler",
        "Set-NetIPAddress -InterfaceIndex 1"
    )) {
        $r = Send-SandboxQuery -Code $l2
        Test-Check (-not $r.Obj.ok) "L2 denied: $l2" "stdout=$($r.Obj.stdout)"
    }

    # 5-item cross-turn cleanup test
    $null = Send-SandboxQuery -Code "function MyTempOnlyFn { 'ok' }; `$global:LeakySecret = 'abc'; `$env:CST_POLLUTED = '1'; `$PSDefaultParameterValues['*:WarningAction'] = 'SilentlyContinue'; `$global:VerbosePreference = 'Continue'; Write-Output (MyTempOnlyFn)"
    $rClean = Send-SandboxQuery -Code "Write-Warning 'dpv-cleared'; Write-Output `"VAR=`$(`$global:LeakySecret)|ENV=`$(`$env:CST_POLLUTED)|FN=`$(Test-Path Function:\MyTempOnlyFn)|VP=`$(`$VerbosePreference)`""
    Test-Check ($rClean.Obj.ok -and $rClean.Obj.stdout.Trim() -eq 'VAR=|ENV=|FN=False|VP=SilentlyContinue' -and $rClean.Obj.stderr.Contains('dpv-cleared')) 'sandbox 5-item state cleanup' "out=$($rClean.Obj.stdout) err=$($rClean.Obj.stderr)"

    $before = Send-SandboxQuery -Code '$global:MaximumHistoryCount'
    $changed = Send-SandboxQuery -Code '$global:MaximumHistoryCount = 321; $global:MaximumHistoryCount'
    $after = Send-SandboxQuery -Code '$global:MaximumHistoryCount'
    Test-Check ($before.Obj.ok -and $changed.Obj.ok -and $changed.Obj.stdout -eq '321' -and $before.Obj.stdout -ne '321' -and $after.Obj.ok -and $after.Obj.stdout -eq $before.Obj.stdout) 'sandbox restores existing writable globals' $after.Raw

    $mixed = Send-SandboxQuery -Code '1..3; Write-Warning "甲"; Write-Error "乙"; 4'
    Test-Check ($mixed.Obj.ok -and $mixed.Obj.stdout -eq "1`n2`n3`n4" -and $mixed.Obj.stderr -eq "WARNING: 甲`n乙") 'sandbox drains output, warning and error in order' $mixed.Raw
    $largeDiag = Send-SandboxQuery -Code '1..25 | ForEach-Object { Write-Warning ("中" * 65536) }'
    Test-Check (-not $largeDiag.Obj.ok -and $largeDiag.Obj.stderr.Contains('4 MiB') -and $largeDiag.Raw.Length -lt 1024) 'sandbox diagnostic overflow returns small frame'

    # 4 MiB serialized line oversize keeps worker alive
    $rBig = Send-SandboxQuery -Code "Write-Output ('中' * 1500000)" -Offline $true
    Test-Check ((-not $rBig.Obj.ok) -and (-not $rBig.Obj.blocked) -and $rBig.Obj.stderr.Contains('4 MiB')) 'sandbox 4 MiB oversize returns small error frame' $rBig.Obj.stderr
    $rAfterBig = Send-SandboxQuery -Code "Write-Output 'alive-after-oversize'" -Offline $true
    Test-Check ($rAfterBig.Obj.ok -and $rAfterBig.Obj.stdout.Trim() -eq 'alive-after-oversize') 'sandbox worker reusable after 4 MiB oversize' $rAfterBig.Obj.stderr

    # Peak memory check + graceful exit
    $peakJob = 0.0; $peakProc = 0.0
    $worker.QueryPeakMemory([ref]$peakJob, [ref]$peakProc)
    Write-LogLine ("[INFO] Sandbox PeakJobMB={0:N1}, PeakProcMB={1:N1}" -f $peakJob, $peakProc)
    Test-Check ($peakJob -lt 256.0) 'sandbox PeakJobMB < 256 MiB' "peak=$peakJob"

    $worker.Stdin.WriteLine('{"type":"exit"}')
    $exitCode = 0
    $cleanExit = $worker.WaitExit(5000, [ref]$exitCode)
    Test-Check ($cleanExit -and $exitCode -eq 0) 'sandbox graceful exit == 0' "exited=$cleanExit code=$exitCode"
} finally {
    $worker.Dispose()
}

# ============================================================================
# 3. --runbook Streaming, Remove-Item Event, Non-Interactive, >16MiB Tail, Archive
# ============================================================================
Write-LogLine "`n=== 3. --runbook Full Acceptance ==="

# 3a. 40 KB in-memory script + empty PSCommandPath + System32 CommandNotFoundAction + 0 WinPSCompatSessions
$hasDefenderModule = Test-Path -LiteralPath (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules\Defender\Defender.psd1')
$padding = ('# ' + ('a' * 100) + "`n") * 380
$rbScript1 = $padding + @"
Write-Output ("PSCommandPath_Empty=" + [string]::IsNullOrEmpty(`$PSCommandPath))
`$mp = `$null
try { `$mp = Get-MpComputerStatus -ErrorAction Stop } catch { `$mp = `$null }
`$defLoaded = (`$null -ne (Get-Module -Name Defender))
`$netSample = Get-NetIPAddress -AddressFamily IPv4 -ErrorAction Stop | Select-Object -First 1
Write-Output ("DefenderAutoLoad=" + ((`$null -ne `$mp) -or `$defLoaded) + "|NetAutoLoad=" + (`$null -ne `$netSample))
Write-Output ("WinPSCompatSessions=" + @(Get-PSSession | Where-Object { `$_.Name -eq 'WinPSCompatSession' }).Count)
cmd.exe /c "chcp 65001 >nul & echo 中文原样输出 & exit /b 5"
Write-Output ("NativeExit=" + `$LASTEXITCODE)
`$host.SetShouldExit(5)
"@
$rb1 = Invoke-RunbookProcess -ScriptText $rbScript1
Test-Check ((-not $rb1.TimedOut) -and $rb1.ExitCode -eq 5) 'runbook 40KB stdin + SetShouldExit(5)' "exit=$($rb1.ExitCode) err=$($rb1.Stderr)"
Test-Check ($rb1.Stdout.Contains('PSCommandPath_Empty=True')) 'runbook zero temp file (PSCommandPath empty)' $rb1.Stdout
$defOk = (-not $hasDefenderModule) -or $rb1.Stdout.Contains('DefenderAutoLoad=True')
Test-Check ($defOk -and $rb1.Stdout.Contains('NetAutoLoad=True') -and $rb1.Stdout.Contains('WinPSCompatSessions=0')) 'runbook CommandNotFoundAction + 0 WinPSCompat' "hasDefender=$hasDefenderModule out=$($rb1.Stdout)"
Test-Check ($rb1.Stdout.Contains('中文原样输出') -and $rb1.Stdout.Contains('NativeExit=5')) 'runbook native UTF-8 Chinese + exit code' $rb1.Stdout

# 3a2. Direct --runbook propagates native $LASTEXITCODE without explicit SetShouldExit
$rbNativeOk = Invoke-RunbookProcess -ScriptText 'cmd.exe /c "exit /b 0"' -TimeoutMs 15000
$rbNativeFail = Invoke-RunbookProcess -ScriptText 'cmd.exe /c "exit /b 7"' -TimeoutMs 15000
Test-Check ((-not $rbNativeOk.TimedOut) -and $rbNativeOk.ExitCode -eq 0 -and (-not $rbNativeFail.TimedOut) -and $rbNativeFail.ExitCode -eq 7) 'runbook direct invocation propagates native LASTEXITCODE' "okExit=$($rbNativeOk.ExitCode) failExit=$($rbNativeFail.ExitCode)"

# 3b. Real-time streaming latency (first ping line arrives well before process exits)
$psiStream = [System.Diagnostics.ProcessStartInfo]::new()
$psiStream.FileName = $ExePath
$psiStream.Arguments = '--runbook'
$psiStream.CreateNoWindow = $true
$psiStream.UseShellExecute = $false
$psiStream.RedirectStandardInput = $true
$psiStream.RedirectStandardOutput = $true
$psiStream.RedirectStandardError = $true
$pStream = [System.Diagnostics.Process]::Start($psiStream)
$timestamps = @()
$streamTimedOut = $false
try {
    $swStream = [System.Diagnostics.Stopwatch]::StartNew()
    $streamBudgetMs = 15000
    $wStream = [System.IO.StreamWriter]::new($pStream.StandardInput.BaseStream, [System.Text.UTF8Encoding]::new($false))
    try {
        [void]$wStream.WriteAsync("ping -n 3 127.0.0.1").WaitAsync([TimeSpan]::FromMilliseconds($streamBudgetMs)).GetAwaiter().GetResult()
        [void]$wStream.FlushAsync().WaitAsync([TimeSpan]::FromMilliseconds($streamBudgetMs)).GetAwaiter().GetResult()
    } finally {
        $wStream.Dispose()
    }
    $errDrain = $pStream.StandardError.ReadToEndAsync()
    while ($true) {
        $remMs = $streamBudgetMs - [int]$swStream.ElapsedMilliseconds
        if ($remMs -le 0) {
            $streamTimedOut = $true
            break
        }
        try {
            $ln = $pStream.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromMilliseconds($remMs)).GetAwaiter().GetResult()
        } catch [System.TimeoutException] {
            $streamTimedOut = $true
            break
        }
        if ($null -eq $ln) { break }
        if ($ln -match '127\.0\.0\.1|TTL=|ms') {
            $timestamps += $swStream.ElapsedMilliseconds
        }
    }
    if (-not $streamTimedOut) {
        $remExit = [Math]::Max(500, $streamBudgetMs - [int]$swStream.ElapsedMilliseconds)
        if (-not $pStream.WaitForExit($remExit)) { $streamTimedOut = $true }
        else { [void]$errDrain.WaitAsync([TimeSpan]::FromMilliseconds(1000)).GetAwaiter().GetResult() }
    }
} finally {
    try { if (-not $pStream.HasExited) { $pStream.Kill($true) } } catch { Write-Verbose $_.Exception.Message }
    $pStream.Dispose()
}
$spreadMs = if ($timestamps.Count -ge 2) { $timestamps[-1] - $timestamps[0] } else { 0 }
Test-Check ((-not $streamTimedOut) -and $timestamps.Count -ge 2 -and $spreadMs -ge 800) 'runbook real-time native streaming (not buffered to exit)' "timedOut=$streamTimedOut count=$($timestamps.Count) spreadMs=$spreadMs"

# 3c. Non-interactive prompt fast-fail (Read-Host must NOT hang)
$swPrompt = [System.Diagnostics.Stopwatch]::StartNew()
$rbPrompt = Invoke-RunbookProcess -ScriptText "Read-Host 'Enter value'" -TimeoutMs 10000
$swPrompt.Stop()
Test-Check ((-not $rbPrompt.TimedOut) -and $rbPrompt.ExitCode -ne 0 -and $swPrompt.ElapsedMilliseconds -lt 8000) 'runbook Read-Host fails fast without hanging' "timedOut=$($rbPrompt.TimedOut) exit=$($rbPrompt.ExitCode) ms=$($swPrompt.ElapsedMilliseconds) err=$($rbPrompt.Stderr)"

$rbErr = Invoke-RunbookProcess -ScriptText 'Write-Error "`e[31m诊断错误`e[0m"; Write-Output "完成"'
Test-Check ($rbErr.ExitCode -eq 1 -and $rbErr.Stderr.Trim() -eq '诊断错误' -and $rbErr.Stdout.Trim() -eq '完成') 'runbook non-terminating error reaches stderr once without ANSI' "$($rbErr.Stdout) $($rbErr.Stderr)"

# 3c2. Trimmer preservation for third-party .ps1 shims (System.IO.File.ReadAllLines) & Appx in --runbook
$rbTrim = Invoke-RunbookProcess -ScriptText @"
`$hasReadLines = ([System.IO.File].GetMethods() | Where-Object Name -eq 'ReadAllLines').Count -gt 0
`$appxCnt = @(Get-AppxPackage -ErrorAction Stop | Select-Object -First 2).Count
Write-Output ("TRIM_OK=`$hasReadLines|APPX_OK=True|APPX=`$appxCnt")
"@
Test-Check ($rbTrim.ExitCode -eq 0 -and $rbTrim.Stdout.Contains('TRIM_OK=True|APPX_OK=True')) 'runbook preserves File.ReadAllLines and Appx natively' "$($rbTrim.Stdout) $($rbTrim.Stderr)"

# 3d. Remove-Item missing & locked file with exact FQID + HResult -2147024864
$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("cst-rb-test-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
$lockedFile = Join-Path $tmpDir 'locked.tmp'
$missingFile = Join-Path $tmpDir 'missing.tmp'
$fsLock = [System.IO.File]::Open($lockedFile, [System.IO.FileMode]::Create, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
try {
    $qMissing = ConvertTo-PsSingleQuoteBody $missingFile
    $qLocked = ConvertTo-PsSingleQuoteBody $lockedFile
    $rbRm = Invoke-RunbookProcess -ScriptText @"
Remove-Item -LiteralPath '$qMissing' -ErrorAction SilentlyContinue -ErrorVariable e1
Remove-Item -LiteralPath '$qLocked' -ErrorAction SilentlyContinue -ErrorVariable e2
Write-Output ("E1=" + `$e1[0].FullyQualifiedErrorId)
Write-Output ("E2=" + `$e2[0].FullyQualifiedErrorId + "|" + `$e2[0].Exception.HResult)
"@
    Test-Check ($rbRm.Stdout.Contains('E1=PathNotFound,Microsoft.PowerShell.Commands.RemoveItemCommand')) 'runbook Remove-Item missing FQID' $rbRm.Stdout
    Test-Check ($rbRm.Stdout.Contains('E2=RemoveFileSystemItemIOError,Microsoft.PowerShell.Commands.RemoveItemCommand|-2147024864')) 'runbook Remove-Item locked FQID + HResult' $rbRm.Stdout

    # 3e. Archive valid ZIP + corrupted ZIP exception branch
    $validSrc = Join-Path $tmpDir 'sample.txt'
    Set-Content -LiteralPath $validSrc -Value 'hello zip' -Encoding UTF8
    $validZip = Join-Path $tmpDir 'ok.zip'
    $expandDir = Join-Path $tmpDir 'out'
    $corruptZip = Join-Path $tmpDir 'bad.zip'
    [System.IO.File]::WriteAllBytes($corruptZip, [byte[]](0x50, 0x4B, 0x03, 0x04, 0xFF, 0xFF))
    $linkedDir = Join-Path $tmpDir 'alias'
    $realDir = New-Item -ItemType Directory -Path (Join-Path $tmpDir 'real')
    Set-Content -LiteralPath (Join-Path $realDir 'sample.psd1') -Value '@{}'
    New-Item -ItemType Junction -Path $linkedDir -Target $realDir.FullName | Out-Null
    $qRealSample = ConvertTo-PsSingleQuoteBody (Join-Path $realDir.FullName 'sample.psd1')
    $qLinkedSample = ConvertTo-PsSingleQuoteBody (Join-Path $linkedDir 'sample.psd1')
    $rbPath = Invoke-RunbookProcess -ScriptText @"
`$test = [CstPwsh.ModuleCatalog].GetMethod('IsTrustedFile',[Reflection.BindingFlags]'NonPublic,Static')
`$real = `$test.Invoke(`$null, @('$qRealSample'))
`$linked = `$test.Invoke(`$null, @('$qLinkedSample'))
Write-Output "`$real|`$linked"
"@
    Test-Check ($rbPath.ExitCode -eq 0 -and $rbPath.Stdout.Trim() -eq 'True|False') 'module file recheck includes directory chain' "$($rbPath.Stdout) $($rbPath.Stderr)"
    $qValidSrc = ConvertTo-PsSingleQuoteBody $validSrc
    $qValidZip = ConvertTo-PsSingleQuoteBody $validZip
    $qExpandDir = ConvertTo-PsSingleQuoteBody $expandDir
    $qCorruptZip = ConvertTo-PsSingleQuoteBody $corruptZip
    $qTmpDir = ConvertTo-PsSingleQuoteBody $tmpDir
    $rbZip = Invoke-RunbookProcess -ScriptText @"
Compress-Archive -LiteralPath '$qValidSrc' -DestinationPath '$qValidZip' -Force
Expand-Archive -LiteralPath '$qValidZip' -DestinationPath '$qExpandDir' -Force
Write-Output ("ZIP_OK=" + (Get-Content -Raw -LiteralPath (Join-Path '$qExpandDir' 'sample.txt')).Trim())
try {
    Expand-Archive -LiteralPath '$qCorruptZip' -DestinationPath (Join-Path '$qTmpDir' 'badout') -Force -ErrorAction Stop
    Write-Output 'CORRUPT_UNEXPECTED_OK'
} catch {
    Write-Output ("CORRUPT_CAUGHT=" + `$_.Exception.GetType().FullName + "|" + `$_.Exception.Message)
}
"@
    Test-Check ($rbZip.Stdout.Contains('ZIP_OK=hello zip')) 'runbook Archive Compress/Expand valid ZIP' "$($rbZip.Stdout) $($rbZip.Stderr)"
    Test-Check ($rbZip.Stdout.Contains('CORRUPT_CAUGHT=') -and (-not $rbZip.Stdout.Contains('CORRUPT_UNEXPECTED_OK'))) 'runbook Archive corrupt ZIP throws exception cleanly' "$($rbZip.Stdout) $($rbZip.Stderr)"
} finally {
    $fsLock.Dispose()
    Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}

# 3f. >16 MiB streaming output preserves Chinese tail without silent C# drop
$rbLarge = Invoke-RunbookProcess -ScriptText @"
`$chunk = 'A' * 65536
for (`$i = 0; `$i -lt 260; `$i++) { [Console]::Out.WriteLine(`$chunk) }
[Console]::Error.Write('尾部中文报错无换行')
`$host.SetShouldExit(1)
"@ -TimeoutMs 30000
Test-Check ($rbLarge.ExitCode -eq 1 -and $rbLarge.Stdout.Length -gt 16777216 -and $rbLarge.Stderr.Contains('尾部中文报错无换行')) 'runbook >16 MiB streaming preserves full tail + Chinese error without newline' "exit=$($rbLarge.ExitCode) outLen=$($rbLarge.Stdout.Length) err=$($rbLarge.Stderr)"

# ============================================================================
# 4. --shell PSReadLine SaveNothing + Zero Host History Residue + NLS + SecretScan
# ============================================================================
Write-LogLine "`n=== 4. --shell Zero-History + NLS + SecretScan ==="

$histPath = Join-Path $env:APPDATA 'Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt'
$histBefore = if (Test-Path -LiteralPath $histPath) { (Get-Item -LiteralPath $histPath).LastWriteTimeUtc.Ticks } else { -1 }

$shellInput = "Write-Output ('SHELL_CHECK=' + (Get-PSReadLineOption).HistorySaveStyle + '|COMPAT=' + @(Get-PSSession | Where-Object Name -eq 'WinPSCompatSession').Count)`nexit`n"
$shellRes = Invoke-BoundedHostProcess -Arguments @('--shell') -StdinText $shellInput -SendStdin $true -TimeoutMs 15000
$histAfter = if (Test-Path -LiteralPath $histPath) { (Get-Item -LiteralPath $histPath).LastWriteTimeUtc.Ticks } else { -1 }

Test-Check ((-not $shellRes.TimedOut) -and $shellRes.ExitCode -eq 0 -and $shellRes.Stdout.Contains('SHELL_CHECK=SaveNothing|COMPAT=0')) 'shell PSReadLine SaveNothing + 0 WinPSCompatSessions' "timedOut=$($shellRes.TimedOut) exit=$($shellRes.ExitCode) out=$($shellRes.Stdout) err=$($shellRes.Stderr)"
Test-Check ($histBefore -eq $histAfter) 'shell zero host ConsoleHost_history.txt modification' "before=$histBefore after=$histAfter"

# NLS fallback check (no icu.dll)
$rbNls = Invoke-RunbookProcess -ScriptText @"
`$c = [System.Globalization.CultureInfo]::GetCultureInfo('zh-CN')
`$sorted = @('张','王','李','陈') | Sort-Object -Culture `$c
Write-Output ("NLS_SORT=" + (`$sorted -join ','))
"@ -ExtraEnv @{ 'DOTNET_SYSTEM_GLOBALIZATION_USENLS' = 'true' }
Test-Check ($rbNls.ExitCode -eq 0 -and $rbNls.Stdout.Contains('NLS_SORT=陈,李,王,张')) 'NLS fallback zh-CN sorting' "$($rbNls.Stdout) $($rbNls.Stderr)"

# SecretScan check across all 31 files
$secretRegex = '(?i)(sk-[a-z0-9]{20,}|AKIA[0-9A-Z]{16}|-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----)'
$secretHits = 0
foreach ($f in (Get-ChildItem -LiteralPath $RuntimeDir -Recurse -File)) {
    if ($f.Extension -in @('.ps1', '.psm1', '.psd1', '.json', '.ps1xml', '.txt')) {
        $txt = Get-Content -Raw -Encoding UTF8 -LiteralPath $f.FullName -ErrorAction SilentlyContinue
        if ($txt -and $txt -match $secretRegex) { $secretHits++ }
    }
}
Test-Check ($secretHits -eq 0) 'SecretScan 0 hits across runtime files' "hits=$secretHits"

Write-LogLine "`n=== SUMMARY: PASS=$($script:PassCount), FAIL=$($script:FailCount) ==="
if ($script:FailCount -gt 0) {
    exit 1
}
exit 0

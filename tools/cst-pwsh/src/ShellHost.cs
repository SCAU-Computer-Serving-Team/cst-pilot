using System.Management.Automation.Runspaces;
using System.Runtime.InteropServices;
using System.Security.Principal;
using Microsoft.PowerShell;

namespace CstPwsh;

internal static class ShellHost
{
    private const int StdOutputHandle = -11;
    private const uint Utf8CodePage = 65001;
    private const uint EnableVirtualTerminalProcessing = 0x0004;
    private const uint TrueTypeModernFontFamily = 54; // FF_MODERN (48) | TMPF_TRUETYPE (4) | TMPF_VECTOR (2)
    private const int DwmwaUseImmersiveDarkMode = 20;
    private const short DefaultFontPixelHeight = 18;

    private readonly record struct ConsoleFontCandidate(string RequestFace, string[] AcceptedFaces);

    // Classic conhost.exe renders via GDI single-font selection without per-process CJK FontLink API.
    // A Latin-only font (e.g. JetBrains Mono) causes Chinese Windows conhost to fall back to SimSun (宋体).
    // Prioritize fixed-pitch CJK monospace fonts (including built-in SimHei / 黑体) before Latin-only fallbacks.
    private static readonly ConsoleFontCandidate[] PreferredCjkConsoleFonts =
    [
        new("Sarasa Term SC", ["Sarasa Term SC", "更纱黑体 Term SC"]),
        new("Sarasa Fixed SC", ["Sarasa Fixed SC", "更纱黑体 Fixed SC"]),
        new("Sarasa Mono SC", ["Sarasa Mono SC", "更纱黑体 Mono SC"]),
        new("Sarasa Term CL", ["Sarasa Term CL", "更纱黑体 Term CL"]),
        new("Maple Mono NF CN", ["Maple Mono NF CN"]),
        new("Maple Mono SC NF", ["Maple Mono SC NF"]),
        new("Maple Mono CN", ["Maple Mono CN"]),
        new("LXGW WenKai Mono", ["LXGW WenKai Mono", "霞鹜文楷等宽"]),
        new("YaHei Consolas Hybrid", ["YaHei Consolas Hybrid"]),
        new("Noto Sans Mono CJK SC", ["Noto Sans Mono CJK SC"]),
        new("Source Han Mono SC", ["Source Han Mono SC", "思源等宽 CN"]),
        new("SimHei", ["SimHei", "黑体"]),
    ];

    private static readonly ConsoleFontCandidate[] FallbackLatinConsoleFonts =
    [
        new("JetBrainsMonoNL NFM", ["JetBrainsMonoNL NFM"]),
        new("JetBrains Mono", ["JetBrains Mono"]),
        new("Cascadia Mono", ["Cascadia Mono"]),
        new("Consolas", ["Consolas"]),
    ];

    // CST Pilot Eigengrau dark palette in Win32 COLORREF (0x00BBGGRR)
    private static readonly uint[] ModernDarkColorTable =
    [
        0x001D1616, // 0: Black / Background  #16161D ($bg-workspace)
        0x00F7864F, // 1: DarkBlue            #4F86F7
        0x005EC522, // 2: DarkGreen           #22C55E
        0x00F8BD38, // 3: DarkCyan            #38BDF8
        0x004D48E5, // 4: DarkRed             #E5484D
        0x00FC84C0, // 5: DarkMagenta         #C084FC
        0x000B9EF5, // 6: DarkYellow          #F59E0B
        0x00ECE8E8, // 7: Gray / Foreground   #E8E8EC ($text-primary dark)
        0x007C7070, // 8: DarkGray / Muted    #70707C ($text-muted dark)
        0x00FFA06B, // 9: Blue                #6BA0FF
        0x0080DE4A, // 10: Green              #4ADE80
        0x00FCD37D, // 11: Cyan               #7DD3FC
        0x007171F8, // 12: Red                #F87171
        0x00FEB4D8, // 13: Magenta            #D8B4FE
        0x004DD3FC, // 14: Yellow             #FCD34D
        0x00F8F4F4, // 15: White              #F4F4F8
    ];

    private static readonly object FontLock = new();
    private static readonly List<string> SelfLoadedFontPaths = [];
    private static ConsoleCtrlDelegate? _ctrlHandlerRef;

    public static int Run()
    {
        var bundledModules = Program.GetBundledModulesRoot();
        var sysModulesRoot = Program.GetSystem32ModulesRoot();
        Environment.SetEnvironmentVariable("PSModulePath", $"{bundledModules};{sysModulesRoot}", EnvironmentVariableTarget.Process);

        ConfigureModernInteractiveConsole();

        var isAdmin = IsProcessElevated();
        var privLabel = isAdmin ? "管理员" : "普通权限";
        var psReadLineManifest = Path.Combine(bundledModules, "PSReadLine", "PSReadLine.psd1");
        var escapedManifest = psReadLineManifest.Replace("'", "''");

        // All console startup flags (-NoProfile, -NoLogo, -NoExit, -Command) are constructed strictly internally.
        var startupScript = $$"""
            $Host.UI.RawUI.WindowTitle = 'CST Pilot 内置Pwsh7（{{privLabel}} · 无痕模式）'
            $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
            [Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
            [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

            $__cst_psrl_ok = $false
            try {
                if (Test-Path -LiteralPath '{{escapedManifest}}') {
                    Microsoft.PowerShell.Core\Import-Module -Name '{{escapedManifest}}' -Global -ErrorAction Stop
                    Set-PSReadLineOption -HistorySaveStyle SaveNothing -ErrorAction Stop
                    $__cst_opt = Get-PSReadLineOption -ErrorAction Stop
                    if ($__cst_opt.HistorySaveStyle -eq [Microsoft.PowerShell.HistorySaveStyle]::SaveNothing) {
                        $__cst_psrl_ok = $true
                    }
                }
            } catch {
                $__cst_psrl_ok = $false
            }
            if (-not $__cst_psrl_ok) {
                Microsoft.PowerShell.Core\Remove-Module -Name PSReadLine -Force -ErrorAction SilentlyContinue
                Write-Warning 'PSReadLine 无痕初始化失败，已回退基础命令行输入（不保存历史）。'
            }

            $ExecutionContext.InvokeCommand.CommandNotFoundAction = {
                param($CommandName, $CommandLookupEventArgs)
                $resolved = [CstPwsh.ModuleCatalog]::ResolveCommandModule($CommandName)
                if (-not [string]::IsNullOrEmpty($resolved)) {
                    try {
                        Microsoft.PowerShell.Core\Import-Module -Name $resolved -SkipEditionCheck -Scope Global -ErrorAction Stop
                        $cmd = Microsoft.PowerShell.Core\Get-Command -Name $CommandName -ErrorAction SilentlyContinue | Microsoft.PowerShell.Utility\Select-Object -First 1
                        if ($null -ne $cmd) {
                            $CommandLookupEventArgs.Command = $cmd
                            $CommandLookupEventArgs.StopSearch = $true
                        }
                    } catch {}
                }
            }

            Write-Host "CST Pilot 内置Pwsh7（{{privLabel}} · 不保存命令历史）"
            Remove-Variable -Name __cst_psrl_ok, __cst_opt -ErrorAction SilentlyContinue
            $Error.Clear()
            """;

        try
        {
            var iss = InitialSessionState.CreateDefault2();
            iss.ExecutionPolicy = ExecutionPolicy.RemoteSigned;
            return ConsoleShell.Start(
                iss,
                bannerText: string.Empty,
                helpText: string.Empty,
                args:
                [
                    "-NoProfile",
                    "-NoLogo",
                    "-NoExit",
                    "-ExecutionPolicy",
                    "RemoteSigned",
                    "-Command",
                    startupScript,
                ]);
        }
        finally
        {
            ReleaseSelfLoadedFonts();
        }
    }

    private static void ConfigureModernInteractiveConsole()
    {
        if (Console.IsOutputRedirected || Console.IsInputRedirected)
        {
            return;
        }

        try
        {
            // Switch console codepage to UTF-8 first so Chinese Windows conhost (CP 936)
            // allows non-DBCS TrueType monospace fonts such as JetBrainsMonoNL NFM.
            _ = SetConsoleCP(Utf8CodePage);
            _ = SetConsoleOutputCP(Utf8CodePage);

            var hOut = GetStdHandle(StdOutputHandle);
            if (hOut == IntPtr.Zero || hOut == new IntPtr(-1))
            {
                return;
            }

            if (GetConsoleMode(hOut, out var mode))
            {
                _ = SetConsoleMode(hOut, mode | EnableVirtualTerminalProcessing);
            }

            // Respect user-configured Windows Terminal profile when hosted inside WT.
            if (!string.IsNullOrEmpty(Environment.GetEnvironmentVariable("WT_SESSION")))
            {
                return;
            }

            var fontApplied = false;
            foreach (var candidate in PreferredCjkConsoleFonts)
            {
                if (TryApplyConsoleFont(hOut, candidate))
                {
                    fontApplied = true;
                    break;
                }
            }

            if (!fontApplied)
            {
                RegisterBundledFontsFallback();
                foreach (var candidate in FallbackLatinConsoleFonts)
                {
                    if (TryApplyConsoleFont(hOut, candidate))
                    {
                        break;
                    }
                }
            }

            ApplyModernDarkPalette(hOut);
            TryEnableDarkTitleBar();
        }
        catch
        {
            // Never block interactive shell startup if a stripped OS / WinPE lacks a console visual API.
        }
    }

    private static bool TryApplyConsoleFont(IntPtr hOut, ConsoleFontCandidate candidate)
    {
        var req = new ConsoleFontInfoEx
        {
            cbSize = (uint)Marshal.SizeOf<ConsoleFontInfoEx>(),
            nFont = 0,
            dwFontSize = new Coord { X = 0, Y = DefaultFontPixelHeight },
            FontFamily = TrueTypeModernFontFamily,
            FontWeight = 400,
            FaceName = candidate.RequestFace,
        };
        if (!SetCurrentConsoleFontEx(hOut, false, ref req))
        {
            return false;
        }

        var actual = new ConsoleFontInfoEx
        {
            cbSize = (uint)Marshal.SizeOf<ConsoleFontInfoEx>(),
        };
        if (!GetCurrentConsoleFontEx(hOut, false, ref actual))
        {
            return false;
        }

        foreach (var accepted in candidate.AcceptedFaces)
        {
            if (string.Equals(actual.FaceName, accepted, StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }
        }
        return false;
    }

    private static void RegisterBundledFontsFallback()
    {
        var baseDir = Program.StripWindowsVerbatimPrefix(AppContext.BaseDirectory);
        string[] candidateDirs =
        [
            Path.GetFullPath(Path.Combine(baseDir, "..", "..", "fonts")),
            Path.GetFullPath(Path.Combine(baseDir, "..", "..", "..", "assets", "fonts")),
        ];
        string[] fontFiles =
        [
            "JetBrainsMonoNLNerdFontMono-Regular.ttf",
            "JetBrainsMono-Regular.ttf",
        ];

        var addedAny = false;
        lock (FontLock)
        {
            foreach (var dir in candidateDirs)
            {
                if (!Directory.Exists(dir))
                {
                    continue;
                }
                foreach (var file in fontFiles)
                {
                    var fullPath = Path.Combine(dir, file);
                    if (!File.Exists(fullPath) || SelfLoadedFontPaths.Contains(fullPath))
                    {
                        continue;
                    }
                    if (AddFontResourceW(fullPath) > 0)
                    {
                        SelfLoadedFontPaths.Add(fullPath);
                        addedAny = true;
                    }
                }
                if (addedAny)
                {
                    break;
                }
            }

            if (addedAny && _ctrlHandlerRef is null)
            {
                _ctrlHandlerRef = static ctrlType =>
                {
                    if (ctrlType is 2 or 5 or 6) // CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT
                    {
                        ReleaseSelfLoadedFonts();
                    }
                    return false;
                };
                _ = SetConsoleCtrlHandler(_ctrlHandlerRef, true);
            }
        }
    }

    private static void ReleaseSelfLoadedFonts()
    {
        lock (FontLock)
        {
            foreach (var path in SelfLoadedFontPaths)
            {
                try
                {
                    _ = RemoveFontResourceW(path);
                }
                catch
                {
                    // Ignore shutdown font release failures.
                }
            }
            SelfLoadedFontPaths.Clear();
        }
    }

    private static void ApplyModernDarkPalette(IntPtr hOut)
    {
        var info = new ConsoleScreenBufferInfoEx
        {
            cbSize = (uint)Marshal.SizeOf<ConsoleScreenBufferInfoEx>(),
            ColorTable = new uint[16],
        };
        if (!GetConsoleScreenBufferInfoEx(hOut, ref info))
        {
            return;
        }

        // Win32 quirk: GetConsoleScreenBufferInfoEx returns inclusive srWindow bounds,
        // whereas SetConsoleScreenBufferInfoEx expects Right/Bottom to be exclusive (+1).
        info.srWindow.Right += 1;
        info.srWindow.Bottom += 1;
        for (var i = 0; i < 16; i++)
        {
            info.ColorTable[i] = ModernDarkColorTable[i];
        }
        info.wAttributes = 0x0007; // Light foreground (#E8E8EC) on Eigengrau background (#16161D)
        _ = SetConsoleScreenBufferInfoEx(hOut, ref info);
    }

    private static void TryEnableDarkTitleBar()
    {
        var hwnd = GetConsoleWindow();
        if (hwnd == IntPtr.Zero)
        {
            return;
        }
        var enabled = 1;
        try
        {
            _ = DwmSetWindowAttribute(hwnd, DwmwaUseImmersiveDarkMode, ref enabled, sizeof(int));
        }
        catch
        {
            // Ignore on older Windows builds / WinPE without dwmapi.dll.
        }
    }

    private static bool IsProcessElevated()
    {
        try
        {
            using var identity = WindowsIdentity.GetCurrent();
            var principal = new WindowsPrincipal(identity);
            return principal.IsInRole(WindowsBuiltInRole.Administrator);
        }
        catch
        {
            return false;
        }
    }

    private delegate bool ConsoleCtrlDelegate(uint ctrlType);

    [StructLayout(LayoutKind.Sequential)]
    private struct Coord
    {
        public short X;
        public short Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SmallRect
    {
        public short Left;
        public short Top;
        public short Right;
        public short Bottom;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ConsoleFontInfoEx
    {
        public uint cbSize;
        public uint nFont;
        public Coord dwFontSize;
        public uint FontFamily;
        public uint FontWeight;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)]
        public string FaceName;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ConsoleScreenBufferInfoEx
    {
        public uint cbSize;
        public Coord dwSize;
        public Coord dwCursorPosition;
        public ushort wAttributes;
        public SmallRect srWindow;
        public Coord dwMaximumWindowSize;
        public ushort wPopupAttributes;
        public int bFullscreenSupported;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 16)]
        public uint[] ColorTable;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr GetStdHandle(int nStdHandle);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetConsoleCP(uint wCodePageId);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetConsoleOutputCP(uint wCodePageId);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetConsoleMode(IntPtr hConsoleHandle, out uint lpMode);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetConsoleMode(IntPtr hConsoleHandle, uint dwMode);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool GetCurrentConsoleFontEx(
        IntPtr hConsoleOutput,
        bool bMaximumWindow,
        ref ConsoleFontInfoEx lpConsoleCurrentFontEx);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetCurrentConsoleFontEx(
        IntPtr hConsoleOutput,
        bool bMaximumWindow,
        ref ConsoleFontInfoEx lpConsoleCurrentFontEx);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetConsoleScreenBufferInfoEx(
        IntPtr hConsoleOutput,
        ref ConsoleScreenBufferInfoEx lpConsoleScreenBufferInfoEx);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetConsoleScreenBufferInfoEx(
        IntPtr hConsoleOutput,
        ref ConsoleScreenBufferInfoEx lpConsoleScreenBufferInfoEx);

    [DllImport("kernel32.dll")]
    private static extern IntPtr GetConsoleWindow();

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetConsoleCtrlHandler(ConsoleCtrlDelegate handler, bool add);

    [DllImport("gdi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern int AddFontResourceW(string lpFileName);

    [DllImport("gdi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool RemoveFontResourceW(string lpFileName);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);
}

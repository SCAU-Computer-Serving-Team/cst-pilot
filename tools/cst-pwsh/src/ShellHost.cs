using System.Management.Automation.Runspaces;
using System.Security.Principal;
using Microsoft.PowerShell;

namespace CstPwsh;

internal static class ShellHost
{
    public static int Run()
    {
        var bundledModules = Program.GetBundledModulesRoot();
        var sysModulesRoot = Program.GetSystem32ModulesRoot();
        Environment.SetEnvironmentVariable("PSModulePath", $"{bundledModules};{sysModulesRoot}", EnvironmentVariableTarget.Process);

        var isAdmin = IsProcessElevated();
        var privLabel = isAdmin ? "管理员" : "普通权限";
        var psReadLineManifest = Path.Combine(bundledModules, "PSReadLine", "PSReadLine.psd1");
        var escapedManifest = psReadLineManifest.Replace("'", "''");

        // All console startup flags (-NoProfile, -NoLogo, -NoExit, -Command) are constructed strictly internally.
        var startupScript = $$"""
            $Host.UI.RawUI.WindowTitle = 'CST Pilot 内置 PowerShell 7.6 LTS（{{privLabel}} · 无痕模式）'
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

            Write-Host "CST Pilot 内置 PowerShell 7.6 LTS（{{privLabel}} · 不保存命令历史）"
            Remove-Variable -Name __cst_psrl_ok, __cst_opt -ErrorAction SilentlyContinue
            $Error.Clear()
            """;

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
}

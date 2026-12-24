using System.Collections.ObjectModel;
using System.Globalization;
using System.Management.Automation;
using System.Management.Automation.Host;
using System.Management.Automation.Runspaces;
using System.Security;
using System.Text;
using Microsoft.PowerShell;

namespace CstPwsh;

internal static class RunbookHost
{
    private const int MaxScriptChars = 1024 * 1024;

    public static int Run()
    {
        Console.InputEncoding = Program.Utf8NoBom;
        Console.OutputEncoding = Program.Utf8NoBom;

        string script;
        try
        {
            script = ReadBoundedStdin(MaxScriptChars);
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"读取命令清单脚本失败：{ex.Message}");
            return 1;
        }

        if (string.IsNullOrWhiteSpace(script))
        {
            Console.Error.WriteLine("命令清单脚本为空。");
            return 1;
        }

        var bundledModules = Program.GetBundledModulesRoot();
        var sysModulesRoot = Program.GetSystem32ModulesRoot();
        Environment.SetEnvironmentVariable("PSModulePath", $"{bundledModules};{sysModulesRoot}", EnvironmentVariableTarget.Process);

        var host = new NonInteractiveRunbookHost();
        var iss = InitialSessionState.CreateDefault2();
        iss.ExecutionPolicy = ExecutionPolicy.RemoteSigned;

        using var rs = RunspaceFactory.CreateRunspace(host, iss);
        rs.Open();

        // Install indexed CommandNotFoundAction (zero WinPSCompatSession) and disable ANSI sequences
        // so structured card output stays clean plain text.
        PSStyle.Instance.OutputRendering = OutputRendering.PlainText;
        using (var initPs = PowerShell.Create())
        {
            initPs.Runspace = rs;
            initPs.AddScript(
                """
                $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
                $PSStyle.OutputRendering = [System.Management.Automation.OutputRendering]::PlainText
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
                """).Invoke();
        }

        using var ps = PowerShell.Create();
        ps.Runspace = rs;
        // Out-Default formats success output. Non-terminating errors use a separate stream.
        Program.Drain(ps.Streams.Error, record => host.UI.WriteErrorLine(record.ToString()));
        Program.Drain(ps.Streams.Warning); // Warnings already reach the host UI.
        Program.DiscardAuxiliaryStreams(ps);
        ps.AddScript(script).AddCommand("Out-Default");

        try
        {
            ps.Invoke();
        }
        catch (Exception ex)
        {
            host.UI.WriteErrorLine(ex.Message);
            if (!host.ShouldExit)
            {
                return 1;
            }
        }

        if (host.ShouldExit)
        {
            return host.ExitCode;
        }
        var nativeCode = rs.SessionStateProxy.GetVariable("LASTEXITCODE");
        if (nativeCode is int code && code != 0)
        {
            return code;
        }
        return ps.HadErrors ? 1 : 0;
    }

    private static string ReadBoundedStdin(int maxChars)
    {
        var sb = new StringBuilder();
        var buffer = new char[4096];
        int read;
        while ((read = Console.In.Read(buffer, 0, buffer.Length)) > 0)
        {
            if (sb.Length + read > maxChars)
            {
                throw new InvalidOperationException($"输入脚本超过 {maxChars} 字符上限。");
            }
            sb.Append(buffer, 0, read);
        }
        return sb.ToString();
    }

    private sealed class NonInteractiveRunbookHost : PSHost
    {
        private readonly Guid _instanceId = Guid.NewGuid();
        private readonly NonInteractiveRunbookUI _ui = new();

        public bool ShouldExit { get; private set; }
        public int ExitCode { get; private set; }

        public override string Name => "CstPilotRunbookHost";
        public override Version Version => new(1, 0, 0, 0);
        public override Guid InstanceId => _instanceId;
        public override PSHostUserInterface UI => _ui;
        public override CultureInfo CurrentCulture => CultureInfo.CurrentCulture;
        public override CultureInfo CurrentUICulture => CultureInfo.CurrentUICulture;

        public override void SetShouldExit(int exitCode)
        {
            ShouldExit = true;
            ExitCode = exitCode;
        }

        public override void EnterNestedPrompt() => throw new PSInvalidOperationException("命令清单非交互执行模式不支持嵌套提示。");
        public override void ExitNestedPrompt() => throw new PSInvalidOperationException("命令清单非交互执行模式不支持嵌套提示。");
        public override void NotifyBeginApplication() { }
        public override void NotifyEndApplication() { }
    }

    private sealed class NonInteractiveRunbookUI : PSHostUserInterface
    {
        private readonly object _ioLock = new();
        private readonly NonInteractiveRawUI _rawUi = new();

        public override PSHostRawUserInterface RawUI => _rawUi;

        public override string ReadLine() =>
            throw new PSInvalidOperationException("命令清单非交互执行模式不支持终端输入提示（ReadLine）。");

        public override SecureString ReadLineAsSecureString() =>
            throw new PSInvalidOperationException("命令清单非交互执行模式不支持安全输入提示（ReadLineAsSecureString）。");

        public override Dictionary<string, PSObject> Prompt(string caption, string message, Collection<FieldDescription> descriptions) =>
            throw new PSInvalidOperationException($"命令清单非交互执行模式拒绝交互提示：{message}");

        public override PSCredential PromptForCredential(string caption, string message, string userName, string targetName) =>
            throw new PSInvalidOperationException("命令清单非交互执行模式不支持交互凭据输入。");

        public override PSCredential PromptForCredential(string caption, string message, string userName, string targetName, PSCredentialTypes allowedCredentialTypes, PSCredentialUIOptions options) =>
            throw new PSInvalidOperationException("命令清单非交互执行模式不支持交互凭据输入。");

        public override int PromptForChoice(string caption, string message, Collection<ChoiceDescription> choices, int defaultChoice) =>
            throw new PSInvalidOperationException($"命令清单非交互执行模式拒绝确认弹窗：{message}");

        public override void Write(string value)
        {
            lock (_ioLock)
            {
                Console.Out.Write(Program.StripAnsi(value));
                Console.Out.Flush();
            }
        }

        public override void Write(ConsoleColor foregroundColor, ConsoleColor backgroundColor, string value) => Write(value);

        public override void WriteLine(string value)
        {
            lock (_ioLock)
            {
                Console.Out.WriteLine(Program.StripAnsi(value));
                Console.Out.Flush();
            }
        }

        public override void WriteLine(ConsoleColor foregroundColor, ConsoleColor backgroundColor, string value) => WriteLine(value);

        public override void WriteErrorLine(string value)
        {
            lock (_ioLock)
            {
                Console.Error.WriteLine(Program.StripAnsi(value));
                Console.Error.Flush();
            }
        }

        public override void WriteWarningLine(string value) => WriteLine($"WARNING: {value}");
        public override void WriteDebugLine(string message) { }
        public override void WriteVerboseLine(string message) { }
        public override void WriteProgress(long sourceId, ProgressRecord record) { }
    }

    private sealed class NonInteractiveRawUI : PSHostRawUserInterface
    {
        public override ConsoleColor ForegroundColor { get; set; } = ConsoleColor.Gray;
        public override ConsoleColor BackgroundColor { get; set; } = ConsoleColor.Black;
        public override Coordinates CursorPosition { get; set; }
        public override Coordinates WindowPosition { get; set; }
        public override int CursorSize { get; set; } = 25;
        public override Size BufferSize { get; set; } = new(240, 50);
        public override Size WindowSize { get; set; } = new(240, 50);
        public override Size MaxWindowSize => new(240, 50);
        public override Size MaxPhysicalWindowSize => new(240, 50);
        public override bool KeyAvailable => false;
        public override string WindowTitle { get; set; } = "CstPilotRunbook";

        public override KeyInfo ReadKey(ReadKeyOptions options) =>
            throw new PSInvalidOperationException("命令清单非交互执行模式不支持按键读取。");

        public override void FlushInputBuffer() { }
        public override void SetBufferContents(Coordinates origin, BufferCell[,] contents) { }
        public override void SetBufferContents(Rectangle rectangle, BufferCell fill) { }
        public override BufferCell[,] GetBufferContents(Rectangle rectangle) => new BufferCell[0, 0];
        public override void ScrollBufferContents(Rectangle source, Coordinates destination, Rectangle clip, BufferCell fill) { }
    }
}

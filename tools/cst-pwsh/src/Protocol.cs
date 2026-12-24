using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace CstPwsh;

internal static class Protocol
{
    public const int ProtocolVersion = 1;
    public const int MaxFrameLineBytes = 4 * 1024 * 1024;
    public const string OversizeErrorMessage = "PowerShell 响应超过 4 MiB，请缩小查询范围。";

    public static readonly ProtocolJsonContext Json = new(new JsonSerializerOptions
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    });

    public static void WriteReadyFrame(Stream output, ReadyFrame frame)
    {
        var bytes = JsonSerializer.SerializeToUtf8Bytes(frame, Json.ReadyFrame);
        WriteRawLine(output, bytes);
    }

    public static void WriteInitErrorFrame(Stream output, string reason)
    {
        var frame = new InitErrorFrame
        {
            Type = "init_error",
            ProtocolVersion = ProtocolVersion,
            Reason = reason,
        };
        var bytes = JsonSerializer.SerializeToUtf8Bytes(frame, Json.InitErrorFrame);
        WriteRawLine(output, bytes);
    }

    public static void WriteQueryResponseFrame(Stream output, QueryResponseFrame frame)
    {
        byte[]? bytes = null;
        // Quick pre-check before serialization to avoid huge allocations
        var approxChars = (frame.Stdout?.Length ?? 0) + (frame.Stderr?.Length ?? 0);
        if (approxChars <= MaxFrameLineBytes)
        {
            var candidate = JsonSerializer.SerializeToUtf8Bytes(frame, Json.QueryResponseFrame);
            // Count full serialized UTF-8 line including trailing '\n'
            if (candidate.Length + 1 <= MaxFrameLineBytes)
            {
                bytes = candidate;
            }
        }

        if (bytes is null)
        {
            var fallback = new QueryResponseFrame
            {
                Id = frame.Id,
                Ok = false,
                Blocked = false,
                Rule = string.Empty,
                Ms = frame.Ms,
                Loaded = frame.Loaded,
                Stdout = string.Empty,
                Stderr = OversizeErrorMessage,
            };
            bytes = JsonSerializer.SerializeToUtf8Bytes(fallback, Json.QueryResponseFrame);
        }

        WriteRawLine(output, bytes);
    }

    private static void WriteRawLine(Stream output, byte[] utf8Json)
    {
        output.Write(utf8Json, 0, utf8Json.Length);
        output.WriteByte((byte)'\n');
        output.Flush();
    }
}

internal sealed class ReadyFrame
{
    public string Type { get; set; } = "ready";
    public int ProtocolVersion { get; set; } = Protocol.ProtocolVersion;
    public long InitMs { get; set; }
    public int Pid { get; set; }
    public string LangMode { get; set; } = string.Empty;
    public List<string> LoadedModules { get; set; } = [];
    public int VisibleCommands { get; set; }
    public int HiddenCommands { get; set; }
}

internal sealed class InitErrorFrame
{
    public string Type { get; set; } = "init_error";
    public int ProtocolVersion { get; set; } = Protocol.ProtocolVersion;
    public string Reason { get; set; } = string.Empty;
}

internal sealed class QueryRequestFrame
{
    public string? Type { get; set; }
    public ulong Id { get; set; }
    public bool Offline { get; set; }
    public List<string>? NeedModules { get; set; }
    public string? Code { get; set; }
}

internal sealed class QueryResponseFrame
{
    public ulong Id { get; set; }
    public bool Ok { get; set; }
    public bool Blocked { get; set; }
    public string Rule { get; set; } = string.Empty;
    public long Ms { get; set; }
    public List<string> Loaded { get; set; } = [];
    public string Stdout { get; set; } = string.Empty;
    public string Stderr { get; set; } = string.Empty;
}

internal sealed class RulesConfig
{
    public int SchemaVersion { get; set; }
    public int ProtocolVersion { get; set; }
    public List<string> FastModules { get; set; } = [];
    public List<string> RequiredCoreModules { get; set; } = [];
    public List<string> BundledCoreModules { get; set; } = [];
    public List<string> DefaultRunspaceModules { get; set; } = [];
    public List<string> AllowedNonGet { get; set; } = [];
    public List<string> DeniedModules { get; set; } = [];
    public List<string> DeniedGet { get; set; } = [];
    public List<string> DeniedWmiFileClasses { get; set; } = [];
    public List<string> DeniedWmiExtraClasses { get; set; } = [];
    public List<string> DynamicOrExternalDeny { get; set; } = [];
    public Dictionary<string, string> BuiltinAliasMap { get; set; } = [];
    public List<string> RemoteParamDeny { get; set; } = [];
}

[JsonSerializable(typeof(ReadyFrame))]
[JsonSerializable(typeof(InitErrorFrame))]
[JsonSerializable(typeof(QueryRequestFrame))]
[JsonSerializable(typeof(QueryResponseFrame))]
[JsonSerializable(typeof(RulesConfig))]
internal sealed partial class ProtocolJsonContext : JsonSerializerContext;

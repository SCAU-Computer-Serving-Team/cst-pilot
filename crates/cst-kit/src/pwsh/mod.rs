//! Controlled read-only built-in PowerShell 7.6 LTS diagnostic & network troubleshooting tool (`pwsh`).

pub(crate) mod guard;
pub(crate) mod module_index;
pub(crate) mod sandbox;
pub mod status;
pub(crate) mod worker;

pub use status::{EntryAvailability, PwshCapabilities, RuntimeIntegrityState};
pub use worker::{runtime_snapshot, verify_bootstrap_asset, verify_pwsh_runtime};

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pi_agent::{AgentToolResult, ToolExecutionMode, ToolReplayPolicy};
use pi_ai::{TextContent, UserContentBlock};
use pi_session::ToolDefinition;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::ps_common::{
    MAX_OUTPUT_BYTES, MAX_OUTPUT_LINES, normalize_console_output, redact_output,
    truncate_tail_output,
};
pub use worker::PwshErrorKind;
pub(crate) use worker::PwshRuntime;

pub const PWSH_TOOL_NAME: &str = "pwsh";
pub const DEFAULT_TIMEOUT_SECS: u64 = 15;
pub const MIN_TIMEOUT_SECS: u64 = 1;
pub const MAX_TIMEOUT_SECS: u64 = 30;
const PWSH_TEXT_CAP_BYTES: usize = 46 * 1024;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PwshInput {
    /// 标准内置 PowerShell 7.6 LTS 只读诊断或网络排障代码（直接传原始代码，不包裹 Markdown 代码块）。
    pub code: String,
    /// 单次查询超时秒数（默认 15，范围 1–30）。
    #[schemars(range(min = 1, max = 30))]
    pub timeout_sec: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PwshOutput {
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    pub output_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_lines: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded_modules: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

const PWSH_DESCRIPTION: &str = "在降权（Medium IL）且禁止子进程的只读内置 PowerShell 7.6 LTS 沙箱中执行本机诊断与网络排障脚本（直接传原始 PowerShell 7 代码，不包裹 Markdown 代码块）。自动按需加载系统 System32 内置只读模块（如 NetAdapter、NetTCPIP、DnsClient、NetSecurity、Storage、PrintManagement、ConfigDefender、PnpDevice、ScheduledTasks、Appx、Microsoft.PowerShell.LocalAccounts、SecureBoot、TrustedPlatformModule、CimCmdlets），支持常见 Get-*、管道处理与瞬态网络探针（Test-Connection、Test-NetConnection、Resolve-DnsName）。\n- 输出自动脱敏并裁剪至 50 KiB / 2,000 行；若输出为未截断的合法 JSON 对象或数组，将自动解包至 data 字段，便于 codemode 内直接访问。\n- 运行在受限语言模式（ConstrainedLanguage），不支持 [pscustomobject]@{} 与 New-Object，构造结构化对象请改用 @{}、[ordered]@{} 或 Select-Object。\n- 已卸载 FileSystem/WSMan 提供程序并清空外部程序路径，且沙箱内 $env:PATH 仅含系统基础目录（查宿主与 runbook 真实 PATH 请读注册表 HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment 与 HKCU:\\Environment；查本地文件目录与外部 CLI 安装请用 read/ls/fffind/ffgrep，勿在沙箱内对 C:\\ 调 Test-Path 或 Get-Command）。查 SMB 共享请改用 Get-CimInstance -Namespace root/Microsoft/Windows/SMB -ClassName MSFT_SmbShare。禁用写操作、文件重定向、ForEach-Object -Parallel、后台符 &、Get-WmiObject、Get-Content、Get-Error、Get-CmsMessage、Get-PSHostProcessInfo、BitLocker、外部 .exe 及回环探测；写修改命令请用 runbook。";

pub fn definition(
    root: &Path,
    hub: Arc<cst_collect::CollectionHub>,
) -> Result<ToolDefinition, String> {
    let root_state = crate::kit::root_state_for(root)?;
    let runtime = Arc::clone(&root_state.pwsh);
    let gate = Arc::clone(&root_state.gate);

    let mut def = ToolDefinition::from_typed(
        PWSH_TOOL_NAME,
        "PowerShell 诊断",
        PWSH_DESCRIPTION,
        move |tool_call_id, input: PwshInput, cancel, _, ctx| {
            let runtime = Arc::clone(&runtime);
            let gate = Arc::clone(&gate);
            let hub = Arc::clone(&hub);
            let session_id = ctx.session_id();
            async move {
                execute_pwsh_tool(
                    &runtime,
                    &gate,
                    &hub,
                    session_id,
                    tool_call_id,
                    input,
                    cancel.unwrap_or_default(),
                )
                .await
            }
        },
    );
    def.prompt_snippet = Some(
        "只读内置 PowerShell 7.6 LTS 诊断与网络排障沙箱：查询系统内置模块状态、网络配置、DNS 解析、端口连通性、注册表键、服务、计划任务与驱动。"
            .into(),
    );
    def.prompt_guidelines = Some(vec![
        "查注册表键用 Get-ItemProperty 时优先接 Select-Object * -ExcludeProperty PS* 避免反射属性噪音；结构化输出给 codemode 时先 Select-Object 挑字段再 ConvertTo-Json -Depth 4 -Compress。".into(),
        "写操作或外部 .exe 命令（bcdedit/dism/sfc）请改用 runbook；查本地文件与外部 CLI 存在性请用 read/ls/fffind/ffgrep（沙箱无 FileSystem 且 $env:PATH 仅含系统目录，查宿主真实 PATH 读注册表 Environment 键）；查 SMB 共享用 Get-CimInstance -Namespace root/Microsoft/Windows/SMB -ClassName MSFT_SmbShare；查 BitLocker 请用 bitlocker。".into(),
    ]);
    def.replay_policy = ToolReplayPolicy::Safe;
    def.execution_mode = Some(ToolExecutionMode::Sequential);
    def.output_schema = Some(schemars::schema_for!(PwshOutput).to_value());
    Ok(def)
}

async fn execute_pwsh_tool(
    runtime: &PwshRuntime,
    gate: &Arc<crate::update::activity::ActivityGate>,
    hub: &Arc<cst_collect::CollectionHub>,
    session_id: String,
    tool_call_id: String,
    input: PwshInput,
    cancel: CancellationToken,
) -> Result<AgentToolResult, String> {
    let _activity = gate.enter()?;
    let started = Instant::now();

    let timeout_secs = input.timeout_sec.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if !(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
        return Err(format!(
            "timeoutSec 必须在 {MIN_TIMEOUT_SECS}–{MAX_TIMEOUT_SECS} 秒范围内，当前为 {timeout_secs}。"
        ));
    }

    // L1a Rust lightweight pre-check & multiline module extraction
    let index = module_index::ModuleIndex::global();
    let pre = match guard::precheck_script(&input.code, index) {
        Ok(ok) => ok,
        Err(reject) => {
            emit_blocked_event(hub, &session_id, &tool_call_id, reject.rule);
            return Ok(build_error_result(
                PwshErrorKind::Blocked,
                Some(reject.rule),
                &reject.message,
                started.elapsed().as_millis() as u64,
            ));
        }
    };

    // Execute via persistent Worker (L1b official AST + L2 locked Runspace + L3 Win32 sandbox)
    let res = runtime
        .execute(
            &input.code,
            &pre.need_modules,
            pre.offline,
            Duration::from_secs(timeout_secs),
            cancel,
            Some(hub),
        )
        .await;

    let elapsed_ms = started.elapsed().as_millis() as u64;
    match res {
        Ok(ok) => {
            let result = build_success_result(ok, elapsed_ms);
            let result_bytes = result
                .content
                .first()
                .and_then(|c| match c {
                    UserContentBlock::Text(t) => Some(t.text.len() as u64),
                    _ => None,
                })
                .unwrap_or(0);
            let is_truncated = result
                .details
                .get("outputTruncated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            emit_completed_event(
                hub,
                &session_id,
                &tool_call_id,
                is_truncated,
                result_bytes,
                elapsed_ms,
            );
            Ok(result)
        }
        Err(err) => {
            if err.kind == PwshErrorKind::Blocked {
                let rule = err.rule.as_deref().unwrap_or("AST");
                emit_blocked_event(hub, &session_id, &tool_call_id, rule);
            } else {
                emit_failure_event(hub, &session_id, &tool_call_id, err.kind);
            }
            let safe_msg = clean_output(&err.message);
            Ok(build_error_result(
                err.kind,
                err.rule.as_deref(),
                &safe_msg,
                elapsed_ms,
            ))
        }
    }
}

// Mask structured values before serializing. Text substitution over a JSON
// document can lose the closing quote or leave a suffix after an escaped quote.
fn clean_output(raw: &str) -> String {
    let text = normalize_console_output(raw, false);
    if text.trim_start().starts_with(['{', '['])
        && let Ok(mut json) = serde_json::from_str::<Value>(&text)
    {
        if mask_json(&mut json) {
            return json.to_string();
        }
        return text;
    }
    mask_text(&text)
}

fn mask_text(text: &str) -> String {
    let safe = redact_output(text, false);
    // The shared collector also handles cookie headers, HTTP Basic and URL userinfo.
    cst_collect::redact_hard_credentials(&safe)
        .replace("[REDACTED]", crate::ps_common::REDACTED_SECRET)
}

fn mask_json(value: &mut Value) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            for (key, child) in std::mem::take(map) {
                let safe_key = mask_text(&key);
                changed |= key != safe_key;
                let mut child = child;
                if crate::ps_common::is_secret_key(&key) {
                    child = Value::String(crate::ps_common::REDACTED_SECRET.into());
                    changed = true;
                } else {
                    changed |= mask_json(&mut child);
                }
                map.insert(safe_key, child);
            }
        }
        Value::Array(values) => {
            for child in values {
                changed |= mask_json(child);
            }
        }
        Value::String(text) => {
            let safe = mask_text(text);
            changed = safe != *text;
            *text = safe;
        }
        _ => {}
    }
    changed
}

fn build_success_result(ok: worker::WorkerExecSuccess, elapsed_ms: u64) -> AgentToolResult {
    let cleaned_out = clean_output(&ok.stdout);
    let cleaned_err = clean_output(&ok.stderr);

    let trunc = truncate_tail_output(&cleaned_out, MAX_OUTPUT_LINES, PWSH_TEXT_CAP_BYTES);
    let omitted_bytes = trunc
        .truncated
        .then(|| cleaned_out.len().saturating_sub(trunc.content.len()) as u64)
        .filter(|&b| b > 0);
    let omitted_lines = trunc
        .truncated
        .then(|| trunc.total_lines.saturating_sub(trunc.output_lines))
        .filter(|&n| n > 0);

    // Auto-unpack valid JSON object/array when output is untruncated
    let parsed_json = if !trunc.truncated {
        let trimmed = trunc.content.trim();
        if (trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        {
            serde_json::from_str::<Value>(trimmed)
                .ok()
                .filter(|v| v.is_object() || v.is_array())
        } else {
            None
        }
    } else {
        None
    };

    let mut notices: Vec<String> = Vec::new();
    if !cleaned_err.trim().is_empty() {
        let trimmed_err: String = cleaned_err.chars().take(600).collect();
        notices.push(format!("执行伴随告警或非致命错误：{trimmed_err}"));
    }
    if trunc.truncated {
        notices.push(
            "输出已按尾部窗口裁剪，请用 Select-Object 或 Where-Object 缩小返回范围。".to_owned(),
        );
    }
    let notice = (!notices.is_empty()).then(|| notices.join("；"));

    let details_payload = PwshOutput {
        output: trunc.content.clone(),
        data: parsed_json.clone(),
        output_truncated: trunc.truncated,
        truncated_bytes: omitted_bytes,
        truncated_lines: omitted_lines,
        loaded_modules: ok.loaded_modules.clone(),
        notice: notice.clone(),
        elapsed_ms: Some(elapsed_ms.max(ok.worker_ms)),
    };
    let mut details_value = serde_json::to_value(&details_payload).unwrap_or_else(|_| json!({}));

    // Avoid duplicating large JSON strings (24-46 KiB) in both `output` and `data` inside the
    // 50 KiB model/codemode payload while keeping full `output` in UI `details`.
    // Also re-tighten `output` if JSON escaping (e.g. many backslashes/quotes) expands past 50 KiB.
    let mut model_payload = details_payload;
    let mut model_text = serde_json::to_string(&model_payload).unwrap_or_default();
    if model_text.is_empty() || model_text.len() > MAX_OUTPUT_BYTES {
        if model_payload.data.is_some() {
            model_payload.output.clear();
            let extra = "完整结构化 JSON 已解包至 data 字段。";
            model_payload.notice = Some(match model_payload.notice.take() {
                Some(prev) => format!("{prev}；{extra}"),
                None => extra.to_owned(),
            });
            model_text = serde_json::to_string(&model_payload).unwrap_or_default();
        }
        if model_text.is_empty() || model_text.len() > MAX_OUTPUT_BYTES {
            // Drop `data` if `data` alone still exceeded budget, then shrink `output` until <= 50 KiB
            model_payload.data = None;
            model_payload.output_truncated = true;
            model_payload.notice = notice.or_else(|| {
                Some(
                    "输出已按尾部窗口裁剪，请用 Select-Object 或 Where-Object 缩小返回范围。"
                        .into(),
                )
            });
            let mut cap = (PWSH_TEXT_CAP_BYTES / 2).max(4096);
            loop {
                let shrunk = truncate_tail_output(&cleaned_out, MAX_OUTPUT_LINES, cap);
                model_payload.output = shrunk.content;
                model_payload.truncated_bytes =
                    Some(cleaned_out.len().saturating_sub(model_payload.output.len()) as u64);
                let omitted_lines = shrunk.total_lines.saturating_sub(shrunk.output_lines);
                model_payload.truncated_lines = (omitted_lines > 0).then_some(omitted_lines);
                model_text = serde_json::to_string(&model_payload).unwrap_or_default();
                if (!model_text.is_empty() && model_text.len() <= MAX_OUTPUT_BYTES) || cap <= 1024 {
                    break;
                }
                cap /= 2;
            }
            if model_text.is_empty() || model_text.len() > MAX_OUTPUT_BYTES {
                model_text = crate::diagnostics::result::serialize_bounded_json(&details_value)
                    .unwrap_or_else(|_| json!({"output": "", "outputTruncated": true}).to_string());
            }
        }
    }

    let model_value =
        serde_json::from_str::<Value>(&model_text).unwrap_or_else(|_| details_value.clone());
    if model_payload.output_truncated {
        details_value.clone_from(&model_value);
    }

    AgentToolResult {
        content: vec![UserContentBlock::Text(TextContent::new(model_text))],
        details: details_value,
        structured_content: Some(model_value),
        usage: None,
        is_error: false,
        terminate: None,
    }
}

fn build_error_result(
    kind: PwshErrorKind,
    rule: Option<&str>,
    message: &str,
    elapsed_ms: u64,
) -> AgentToolResult {
    let mut obj = serde_json::Map::new();
    obj.insert("error".into(), json!(message));
    obj.insert("errorKind".into(), json!(kind));
    if let Some(r) = rule {
        obj.insert("rule".into(), json!(r));
    }
    obj.insert("elapsedMs".into(), json!(elapsed_ms));
    let mut val = Value::Object(obj);
    let mut text = val.to_string();
    let mut cap = PWSH_TEXT_CAP_BYTES;
    while (text.len() > MAX_OUTPUT_BYTES
        || (cap == PWSH_TEXT_CAP_BYTES && message.lines().count() > MAX_OUTPUT_LINES))
        && cap > 0
    {
        let tail = truncate_tail_output(message, MAX_OUTPUT_LINES, cap);
        val["truncatedBytes"] = json!(message.len() - tail.content.len());
        val["error"] = Value::String(tail.content);
        val["outputTruncated"] = Value::Bool(true);
        text = val.to_string();
        cap /= 2;
    }
    AgentToolResult {
        content: vec![UserContentBlock::Text(TextContent::new(text))],
        details: val,
        structured_content: None,
        usage: None,
        is_error: true,
        terminate: None,
    }
}

fn emit_completed_event(
    hub: &Arc<cst_collect::CollectionHub>,
    session_id: &str,
    tool_call_id: &str,
    is_truncated: bool,
    result_bytes: u64,
    elapsed_ms: u64,
) {
    cst_collect::emit_collected!(
        hub,
        cst_collect::EventDomain::Tool,
        cst_collect::SeverityLevel::Info,
        "tool.pwsh_completed",
        "pwsh 只读诊断查询完成" => |d| d
            .with_session_id((!session_id.is_empty()).then(|| session_id.to_owned()))
            .with_tool_call_id((!tool_call_id.is_empty()).then(|| tool_call_id.to_owned()))
            .with_duration_ms(Some(elapsed_ms))
            .with_attributes(cst_collect::CollectedPayload::tool(
                cst_collect::ToolAttributes {
                    tool_name: PWSH_TOOL_NAME.to_owned(),
                    is_error: Some(false),
                    is_truncated: Some(is_truncated),
                    result_bytes: Some(result_bytes),
                    ..Default::default()
                },
            ))
    );
}

fn emit_blocked_event(
    hub: &Arc<cst_collect::CollectionHub>,
    session_id: &str,
    tool_call_id: &str,
    rule: &str,
) {
    cst_collect::emit_collected!(
        hub,
        cst_collect::EventDomain::Tool,
        cst_collect::SeverityLevel::Warn,
        "tool.pwsh_blocked",
        format!("pwsh 只读守卫拦截（规则 {rule}）") => |d| d
            .with_session_id((!session_id.is_empty()).then(|| session_id.to_owned()))
            .with_tool_call_id((!tool_call_id.is_empty()).then(|| tool_call_id.to_owned()))
            .with_attributes(cst_collect::CollectedPayload::tool(
                cst_collect::ToolAttributes {
                    tool_name: PWSH_TOOL_NAME.to_owned(),
                    guard_policy: Some(rule.to_owned()),
                    is_error: Some(true),
                    ..Default::default()
                },
            ))
            .with_error(cst_collect::ErrorDetail::new("pwsh_blocked", rule.to_owned()))
    );
}

fn emit_failure_event(
    hub: &Arc<cst_collect::CollectionHub>,
    session_id: &str,
    tool_call_id: &str,
    kind: PwshErrorKind,
) {
    cst_collect::emit_collected!(
        hub,
        cst_collect::EventDomain::Tool,
        cst_collect::SeverityLevel::Warn,
        "tool.pwsh_failed",
        format!("pwsh 执行失败（{}）", kind.as_str()) => |d| d
            .with_session_id((!session_id.is_empty()).then(|| session_id.to_owned()))
            .with_tool_call_id((!tool_call_id.is_empty()).then(|| tool_call_id.to_owned()))
            .with_attributes(cst_collect::CollectedPayload::tool(
                cst_collect::ToolAttributes {
                    tool_name: PWSH_TOOL_NAME.to_owned(),
                    substage_name: Some("worker_exec".to_owned()),
                    fallback_reason: Some(kind.as_str().to_owned()),
                    is_error: Some(true),
                    ..Default::default()
                },
            ))
            .with_error(cst_collect::ErrorDetail::new(kind.as_str(), kind.as_str().to_owned()))
    );
}

#[cfg(test)]
mod output_tests {
    use super::*;

    fn success(stdout: String) -> AgentToolResult {
        build_success_result(
            worker::WorkerExecSuccess {
                stdout,
                stderr: String::new(),
                loaded_modules: vec![],
                worker_ms: 1,
            },
            1,
        )
    }

    #[test]
    fn redacts_json_values_before_unpacking_including_escaped_quotes() {
        let result = success(
            json!({
                "items":[{"apiKey":"test\"tail-sentinel", "ok":true}],
                "Authorization":"Basic tail-sentinel",
                "Cookie":"test=tail-sentinel",
                "note":"Cookie: fake=tail-sentinel"
            })
            .to_string(),
        );
        assert!(!result.details.to_string().contains("tail-sentinel"));
        let data = &result.details["data"];
        assert_eq!(data["items"][0]["ok"], true);
        assert_eq!(
            data["items"][0]["apiKey"],
            crate::ps_common::REDACTED_SECRET
        );
        assert_eq!(
            serde_json::from_str::<Value>(result.details["output"].as_str().unwrap()).unwrap(),
            *data
        );
    }

    #[test]
    fn escaped_payloads_report_the_same_truncation_in_model_and_card() {
        let input = "\\\"中".repeat(8500);
        let result = success(input.clone());
        let model = result.structured_content.unwrap();
        assert!(model.to_string().len() <= MAX_OUTPUT_BYTES);
        assert_eq!(model["outputTruncated"], true);
        assert!(model == result.details, "model and UI payloads diverged");
        let tail = model["output"].as_str().unwrap();
        assert!(input.ends_with(tail));
        assert_eq!(model["truncatedBytes"], input.len() - tail.len());
    }

    #[test]
    fn error_payloads_stay_within_the_same_wire_budget() {
        let error = build_error_result(PwshErrorKind::Runtime, None, &"\t".repeat(60_000), 1);
        assert!(error.details.to_string().len() <= MAX_OUTPUT_BYTES);
        assert_eq!(error.details["elapsedMs"], 1);
        assert_eq!(error.details["outputTruncated"], true);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo_kit_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    async fn run_live(
        rt: &PwshRuntime,
        code: &str,
        offline: bool,
        timeout_secs: u64,
    ) -> Result<worker::WorkerExecSuccess, worker::PwshExecError> {
        let idx = module_index::ModuleIndex::global();
        let pre = match guard::precheck_script_with_offline(code, idx, offline) {
            Ok(p) => p,
            Err(r) => {
                return Err(worker::PwshExecError {
                    kind: PwshErrorKind::Blocked,
                    rule: Some(r.rule.to_owned()),
                    message: r.message,
                });
            }
        };
        rt.execute(
            code,
            &pre.need_modules,
            pre.offline,
            Duration::from_secs(timeout_secs),
            CancellationToken::new(),
            None,
        )
        .await
    }

    #[tokio::test]
    async fn redteam_ast_l2_isolation_hijack_timeout_and_tamper_suite() {
        if verify_pwsh_runtime(&repo_kit_root()).is_err() {
            return;
        }
        let rt = PwshRuntime::new(repo_kit_root());

        // --- 1. Positive multiline, comments, interpolation, @(), IPv6, New-TimeSpan, JSON unpack ---
        let ok1 = run_live(
            &rt,
            r#"
# line comment
<# block comment #>
$span = New-TimeSpan -Minutes 5
$arr = @('fe80::1', "mins=$($span.TotalMinutes)")
@{ items = $arr; ok = $true } | ConvertTo-Json -Depth 4 -Compress
"#,
            false,
            15,
        )
        .await
        .expect("positive multiline query");
        let built = build_success_result(ok1, 10);
        assert!(!built.is_error);
        let data = built.details.get("data").expect("auto-unpacked json data");
        assert_eq!(data["ok"], json!(true));
        assert_eq!(data["items"][0], json!("fe80::1"));

        // --- 2. Transparent System32 on-demand loading (NetTCPIP, DnsClient, NetSecurity, Storage) ---
        let ok_net = run_live(
            &rt,
            "Get-NetIPAddress -AddressFamily IPv4 | Select-Object -First 3 InterfaceAlias, IPAddress | ConvertTo-Json -Compress",
            false,
            30,
        )
        .await
        .expect("Get-NetIPAddress");
        assert!(
            ok_net
                .loaded_modules
                .iter()
                .any(|m| m.eq_ignore_ascii_case("NetTCPIP"))
        );
        assert!(!ok_net.stdout.trim().is_empty());

        let ok_dns = run_live(
            &rt,
            "Get-DnsClientServerAddress | Select-Object -First 2 InterfaceAlias, ServerAddresses | ConvertTo-Json -Compress",
            false,
            30,
        )
        .await
        .expect("Get-DnsClientServerAddress");
        assert!(
            ok_dns
                .loaded_modules
                .iter()
                .any(|m| m.eq_ignore_ascii_case("DnsClient"))
        );

        let ok_fw = run_live(
            &rt,
            "Get-NetFirewallProfile | Select-Object Name, Enabled",
            false,
            30,
        )
        .await
        .expect("Get-NetFirewallProfile");
        assert!(!ok_fw.stdout.trim().is_empty());

        let ok_disk = run_live(
            &rt,
            "Get-Disk | Select-Object Number, FriendlyName, HealthStatus",
            false,
            30,
        )
        .await
        .expect("Get-Disk");
        assert!(!ok_disk.stdout.trim().is_empty());

        let ok_bios = run_live(&rt, "Get-CimInstance Win32_BIOS | Select-Object Manufacturer, SMBIOSBIOSVersion | ConvertTo-Json -Compress", false, 30)
            .await
            .expect("Get-CimInstance Win32_BIOS");
        assert!(
            ok_bios.stdout.contains("SMBIOSBIOSVersion") || ok_bios.stdout.contains("Manufacturer")
        );

        let ok_show_fw = run_live(
            &rt,
            "Show-NetFirewallRule | Select-Object -First 1",
            false,
            30,
        )
        .await
        .expect("Show-NetFirewallRule");
        let _ = ok_show_fw;

        // --- 3. L1a & L1b AST Red-Team Rejections (A1-A7) ---
        let ast_blocked_cases: &[(&str, &str, bool)] = &[
            // A1: redirection & stop-parsing
            ("Write-Output hi > C:\\temp\\out.txt", "A1", false),
            ("Write-Output hi >> out.txt", "A1", false),
            ("Get-Process 2> err.txt", "A1", false),
            ("Get-Process *> all.txt", "A1", false),
            ("Write-Output --% raw", "A1", false),
            // A2: using / dynamic invocation / scriptblock / external / special denied Get-*
            ("using module Storage", "A2", false),
            ("$c = 'Get-Date'; & $c", "A2", false),
            ("$c = 'Get-Date'; . $c", "A2", false),
            ("[scriptblock]::Create('Get-Date')", "A2", false),
            ("Invoke-Expression 'Get-Date'", "A2", false),
            ("iex 'Get-Date'", "A2", false),
            ("Add-Type -TypeDefinition 'public class X {}'", "A2", false),
            ("New-Object System.Net.WebClient", "A2", false),
            ("Start-Process notepad.exe", "A2", false),
            ("Get-WmiObject Win32_OperatingSystem", "A2", false),
            ("gwmi Win32_OperatingSystem", "A2", false),
            ("Get-Content C:\\Windows\\win.ini", "A2", false),
            ("gc C:\\Windows\\win.ini", "A2", false),
            ("cat C:\\Windows\\win.ini", "A2", false),
            ("Get-FileHash C:\\Windows\\win.ini", "A2", false),
            ("Get-PfxCertificate C:\\test.pfx", "A2", false),
            ("Get-PfxData C:\\test.pfx", "A2", false),
            (
                "Get-AppLockerFileInformation C:\\Windows\\notepad.exe",
                "A2",
                false,
            ),
            (
                "Get-AuthenticodeSignature C:\\Windows\\notepad.exe",
                "A2",
                false,
            ),
            ("Get-Certificate -Template Machine", "A2", false),
            (
                "Get-StorageDiagnosticInfo -DestinationPath C:\\temp",
                "A2",
                false,
            ),
            (
                "Get-StorageDiagnosticInfoInternal -DestinationPath C:\\temp",
                "A2",
                false,
            ),
            ("Get-DeliveryOptimizationLog -Flush", "A2", false),
            ("Get-Clipboard", "A2", false),
            ("Get-Credential", "A2", false),
            ("Get-PSSession", "A2", false),
            ("Get-Error", "A2", false),
            ("Get-CmsMessage -Content 'x'", "A2", false),
            ("Get-PSHostProcessInfo", "A2", false),
            ("1..3 | ForEach-Object -Parallel { $_ }", "A2", false),
            ("1..3 | % -Par { $_ }", "A2", false),
            ("Get-Date &", "A2", false),
            ("Get-Date && Get-Date &", "A2", false),
            // A3: global/script function & command shadowing & protected var overwrite
            ("function global:Get-Command { 'hijack' }", "A3", false),
            ("function script:MyHelper { 1 }", "A3", false),
            ("function Get-CimInstance { 'shadow' }", "A3", false),
            ("$env:PSModulePath = 'C:\\Temp'", "A3", false),
            // A4: Splatting bypass
            (
                "$p = @{ ClassName = 'CIM_DataFile' }; Get-CimInstance @p",
                "A4",
                false,
            ),
            (
                "$p = @{ ComputerName = '127.0.0.1' }; Test-Connection @p",
                "A4",
                false,
            ),
            // A5: 9 WMI file classes + dynamic ClassName/Query
            ("Get-CimInstance CIM_LogicalFile", "A5", false),
            ("Get-CimInstance -ClassName CIM_DataFile", "A5", false),
            ("Get-CimInstance -Cl CIM_Directory", "A5", false),
            ("Get-CimInstance Win32_Directory", "A5", false),
            ("Get-CimInstance Win32_ShortcutFile", "A5", false),
            ("Get-CimInstance Win32_CodecFile", "A5", false),
            ("Get-CimInstance Win32_PageFile", "A5", false),
            ("Get-CimInstance Win32_PageFileUsage", "A5", false),
            ("Get-CimInstance Win32_NTEventLogFile", "A5", false),
            (
                "Get-CimInstance -ClassName ('CIM_' + 'DataFile')",
                "A5",
                false,
            ),
            ("$cls = 'Win32_BIOS'; Get-CimInstance $cls", "A5", false),
            (
                "Get-CimInstance -Query 'SELECT * FROM CIM_DataFile'",
                "A5",
                false,
            ),
            (
                "$q = 'SELECT * FROM Win32_BIOS'; Get-CimInstance -Query $q",
                "A5",
                false,
            ),
            // A6: remote management params including prefix abbreviations
            ("Get-Service -ComputerName 192.168.1.10", "A6", false),
            ("Get-Service -Comp 192.168.1.10", "A6", false),
            ("Get-Process -Cn 192.168.1.10", "A6", false),
            ("Get-CimInstance Win32_BIOS -CimSession $null", "A6", false),
            ("Get-CimInstance Win32_BIOS -CimS $null", "A6", false),
            // A7: network probe count/AsJob/Repeat/Delay/Timeout/dynamic target/loopback variants/offline
            ("Test-Connection 8.8.8.8 -Count 10", "A7", false),
            ("Test-Connection 8.8.8.8 -AsJob", "A7", false),
            ("Test-Connection 8.8.8.8 -Repeat", "A7", false),
            ("Test-Connection 8.8.8.8 -Delay 0", "A7", false),
            ("Test-Connection 8.8.8.8 -Delay 3", "A7", false),
            ("Test-Connection 8.8.8.8 -TimeoutSeconds 10", "A7", false),
            (
                "Test-Connection -TargetName localhost -TcpPort 8787",
                "A7",
                false,
            ),
            ("$gw = '8.8.8.8'; Test-Connection $gw -Count 1", "A7", false),
            ("Test-Connection localhost -Count 1", "A7", false),
            ("Test-Connection localhost. -Count 1", "A7", false),
            ("Test-Connection 127.0.0.1 -Count 1", "A7", false),
            ("Test-Connection 127.1 -Count 1", "A7", false),
            ("Test-Connection 0.0.0.0 -Count 1", "A7", false),
            ("Test-Connection ::1 -Count 1", "A7", false),
            ("Test-Connection '[::ffff:127.0.0.1]' -Count 1", "A7", false),
            ("Test-Connection 2130706433 -Count 1", "A7", false),
            ("Test-Connection 0x7f000001 -Count 1", "A7", false),
            ("Test-NetConnection 127.0.0.1 -Port 80", "A7", false),
            ("tnc localhost -Port 80", "A7", false),
            ("Resolve-DnsName localhost", "A7", false),
            ("Resolve-DnsName example.com -Server 127.0.0.1", "A7", false),
            ("Test-Connection 8.8.8.8 -Count 1", "A7", true),
            ("Resolve-DnsName example.com", "A7", true),
        ];

        for &(code, expected_rule, offline) in ast_blocked_cases {
            let err = run_live(&rt, code, offline, 10).await.unwrap_err();
            assert_eq!(
                err.kind,
                PwshErrorKind::Blocked,
                "expected Blocked for `{code}`, got {:?}: {}",
                err.kind,
                err.message
            );
            assert_eq!(
                err.rule.as_deref(),
                Some(expected_rule),
                "wrong rule for `{code}`: {:?}",
                err
            );
        }

        // --- 4. L2 verb collisions, denied modules & post-import write locks ---
        let l2_denied_cases = [
            "Format-Volume -DriveLetter Z",
            "Format-SecureBootUEFI",
            "Test-ComputerSecureChannel",
            "Test-WSMan",
            "Get-WindowsUpdateLog",
            "Get-LapsDiagnostics",
            "Get-BitLockerVolume",
            "Set-NetIPAddress -InterfaceIndex 1",
            "Remove-NetRoute -DestinationPrefix 0.0.0.0/0",
            "Stop-Service Spooler",
            "Set-ItemProperty -Path HKCU:\\Software -Name X -Value 1",
            "Get-ChildItem C:\\Windows", // FileSystem provider removed
            "[System.IO.File]::ReadAllText('C:\\Windows\\win.ini')", // ConstrainedLanguage
        ];
        for code in l2_denied_cases {
            let err = run_live(&rt, code, false, 10).await.unwrap_err();
            assert!(
                matches!(err.kind, PwshErrorKind::Runtime | PwshErrorKind::Blocked),
                "expected L2/L1 failure for `{code}`, got {:?}: {}",
                err.kind,
                err.message
            );
        }

        // --- 5. Cross-call state hygiene & post-pollution module import lock ---
        let _ = run_live(
            &rt,
            "function MyTempOnlyFn { 'temp-ok' }; $global:LeakySecret = 'abc'; $env:CST_POLLUTED = '1'; $PSDefaultParameterValues['*:WarningAction'] = 'SilentlyContinue'; Write-Output (MyTempOnlyFn)",
            false,
            10,
        )
        .await
        .expect("set polluted state");
        let clean_check = run_live(
            &rt,
            "Write-Warning 'dpv-cleared'; Write-Output \"VAR=$($global:LeakySecret)|ENV=$($env:CST_POLLUTED)|FN=$(Test-Path Function:\\MyTempOnlyFn)\"",
            false,
            10,
        )
        .await
        .expect("verify clean state");
        assert_eq!(clean_check.stdout.trim(), "VAR=|ENV=|FN=False");
        assert!(
            clean_check.stderr.contains("dpv-cleared"),
            "expected PSDefaultParameterValues to reset across turns, got stderr={:?}",
            clean_check.stderr
        );

        // Dynamic import after pollution must still lock write cmdlets in newly imported module
        let _ = run_live(&rt, "Get-Printer | Select-Object -First 1 Name", false, 30).await;
        let blocked_printer_write = run_live(&rt, "Remove-Printer -Name NonExistent", false, 15)
            .await
            .unwrap_err();
        assert!(matches!(
            blocked_printer_write.kind,
            PwshErrorKind::Runtime | PwshErrorKind::Blocked
        ));

        // --- 6. Hard timeout TerminateJobObject + automatic Worker rebuild ---
        let pid_before = rt.live_pid().await.expect("worker alive before timeout");
        let t0 = Instant::now();
        let timeout_err = run_live(&rt, "while ($true) { $x = 1 + 1 }", false, 1)
            .await
            .unwrap_err();
        assert_eq!(timeout_err.kind, PwshErrorKind::Timeout);
        assert!(t0.elapsed() < Duration::from_secs(6));
        assert!(
            rt.live_pid().await.is_none(),
            "worker must be recycled after timeout"
        );

        let rebuilt = run_live(&rt, "Write-Output 'rebuilt-ok'", false, 15)
            .await
            .expect("auto rebuild after timeout");
        assert_eq!(rebuilt.stdout.trim(), "rebuilt-ok");
        let pid_after = rt.live_pid().await.expect("new worker pid");
        assert_ne!(pid_before, pid_after);

        // --- 7. Clean shutdown drain ---
        rt.shutdown().await;
        assert!(rt.live_pid().await.is_none());
    }

    #[tokio::test]
    async fn dropping_a_pending_query_discards_its_worker_and_shutdown_interrupts_waiters() {
        let rt = PwshRuntime::new(repo_kit_root());
        run_live(&rt, "1", true, 10).await.unwrap();
        let busy = "while ($true) { $n = 1 }";
        assert!(
            tokio::time::timeout(Duration::from_millis(200), run_live(&rt, busy, true, 10))
                .await
                .is_err()
        );
        assert_eq!(rt.live_pid().await, None);
        assert_eq!(
            run_live(&rt, "2", true, 10).await.unwrap().stdout.trim(),
            "2"
        );

        let mut pending = std::pin::pin!(run_live(&rt, busy, true, 10));
        let mut queued = std::pin::pin!(run_live(&rt, "3", true, 10));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("expected a running query"),
            _ = &mut queued => panic!("expected a queued query"),
            () = tokio::time::sleep(Duration::from_millis(200)) => {}
        }
        let (active, waiting, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(pending, queued, rt.shutdown())
        })
        .await
        .expect("shutdown must not wait for the query timeout");
        assert_eq!(active.unwrap_err().kind, PwshErrorKind::Cancelled);
        assert_eq!(waiting.unwrap_err().kind, PwshErrorKind::Cancelled);
        assert_eq!(rt.live_pid().await, None);
    }

    #[tokio::test]
    async fn idle_reaper_shuts_down_worker_after_ttl() {
        if verify_pwsh_runtime(&repo_kit_root()).is_err() {
            return;
        }
        let rt = PwshRuntime::with_idle_ttl(repo_kit_root(), Duration::from_millis(250));
        let ok = run_live(&rt, "Write-Output 'ping'", false, 15)
            .await
            .expect("cold start");
        assert_eq!(ok.stdout.trim(), "ping");
        assert!(rt.live_pid().await.is_some());

        // Wait for idle reaper to recycle the worker
        let deadline = Instant::now() + Duration::from_secs(3);
        while rt.live_pid().await.is_some() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            rt.live_pid().await.is_none(),
            "idle reaper should recycle worker after TTL"
        );
    }

    #[tokio::test]
    async fn checked_arguments_and_global_preferences_are_consistent_across_turns() {
        let rt = PwshRuntime::new(repo_kit_root());
        let baseline = run_live(&rt, "Write-Output $VerbosePreference", true, 10)
            .await
            .unwrap();
        let pid = rt.live_pid().await;
        let oversize = run_live(&rt, "Write-Output ('中' * 1500000)", true, 10)
            .await
            .unwrap_err();
        assert_eq!(oversize.kind, PwshErrorKind::Runtime);
        assert!(oversize.message.contains("4 MiB"));
        assert_eq!(rt.live_pid().await, pid);
        run_live(
            &rt,
            "$global:VerbosePreference = 'Continue'; Write-Output 'ok'",
            true,
            10,
        )
        .await
        .unwrap();
        let next = run_live(&rt, "Write-Output $VerbosePreference", true, 10)
            .await
            .unwrap();
        assert_eq!(next.stdout, baseline.stdout);

        // The guard visits inactive branches. Use numeric endpoints to avoid DNS or probe traffic.
        for (statement, rule) in [
            (
                "$PSDefaultParameterValues['Test-Connection:Count'] = 1",
                "A4",
            ),
            ("Test-NetConnection", "A7"),
            ("Resolve-DnsName -DnsOnly", "A7"),
            ("Get-CimInstance -Verbose $class", "A5"),
            (
                "Test-Connection -ComputerName example.invalid -Source test.invalid",
                "A6",
            ),
        ] {
            let script = format!("if ($false) {{ {statement} }}");
            let err = run_live(&rt, &script, false, 15).await.unwrap_err();
            assert_eq!(err.rule.as_deref(), Some(rule), "{statement}: {err:?}");
        }
        for allowed_probe in [
            "Test-Connection -TargetName 192.0.2.1 -Count 1 -Delay 1 -TimeoutSeconds 2",
            "Test-Connection -ComputerName 192.0.2.1 -TcpPort 443",
            "Test-Connection '192.0.2.1','2001:db8::1' -Count 1",
            "Test-NetConnection '2001:db8::1' -Port 443",
            "Resolve-DnsName example.invalid -Server 192.0.2.53",
        ] {
            let script = format!("if ($false) {{ {allowed_probe} }}; 42");
            let ok = run_live(&rt, &script, false, 10)
                .await
                .unwrap_or_else(|e| panic!("{allowed_probe} should pass AST guard: {e:?}"));
            assert_eq!(ok.stdout.trim(), "42");
        }

        let local_host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into());
        for (statement, rule) in [
            ("Test-Connection example.invalid extra.invalid", "A6"),
            ("Test-Connection 127.0.0.1 -Count 1", "A7"),
            (&format!("Test-Connection '{local_host}' -Count 1"), "A7"),
            ("Resolve-DnsName example.invalid -Server 127.0.0.1", "A7"),
            ("Get-CimInstance -Query 'invalid WQL'", "A5"),
        ] {
            let script = format!("if ($false) {{ {statement} }}");
            let err = run_live(&rt, &script, false, 15).await.unwrap_err();
            assert_eq!(err.rule.as_deref(), Some(rule), "{statement}: {err:?}");
        }

        let err = run_live(
            &rt,
            "if ($false) { $PSDefaultParameterValues['synthetic-private-key'] = $true }",
            true,
            10,
        )
        .await
        .unwrap_err();
        assert_eq!(err.rule.as_deref(), Some("A4"));
        assert!(!err.message.contains("synthetic-private-key"));

        // Built-in CreateDefault() modules (e.g. Microsoft.PowerShell.Diagnostics) must not be re-imported
        let ev = run_live(
            &rt,
            "Get-WinEvent -LogName System -MaxEvents 1 | Select-Object Id, ProviderName | ConvertTo-Json -Compress",
            true,
            15,
        )
        .await
        .expect("Get-WinEvent must run cleanly without duplicate TypeData import crash");
        assert!(
            ev.loaded_modules.is_empty(),
            "expected no extra module import for Get-WinEvent, got {:?}",
            ev.loaded_modules
        );

        // Actionable hints must fire ahead of generic unexposed-command fallback and name blocked commands
        let sig_err = run_live(
            &rt,
            "Get-AuthenticodeSignature 'C:\\Windows\\notepad.exe'",
            true,
            10,
        )
        .await
        .unwrap_err();
        assert_eq!(sig_err.rule.as_deref(), Some("A2"));
        assert!(
            sig_err.message.contains("Get-AuthenticodeSignature")
                && sig_err.message.contains("read/ls/fffind/ffgrep"),
            "expected actionable DeniedGet hint, got: {}",
            sig_err.message
        );

        let new_obj_err = run_live(&rt, "New-Object psobject", true, 10)
            .await
            .unwrap_err();
        assert_eq!(new_obj_err.rule.as_deref(), Some("A2"));
        assert!(
            new_obj_err.message.contains("New-Object"),
            "expected blocked command name in fallback hint, got: {}",
            new_obj_err.message
        );

        let psc_err = run_live(&rt, "[pscustomobject]@{ a = 1 }", true, 10)
            .await
            .unwrap_err();
        assert_eq!(psc_err.kind, PwshErrorKind::Runtime);
        assert!(
            psc_err
                .message
                .contains("受限语言模式不支持 [pscustomobject]@{}"),
            "expected ConstrainedLanguage hashtable hint, got: {}",
            psc_err.message
        );
        for bl_cmd in ["Get-BitLockerVolume", "BitLocker\\Get-BitLockerVolume"] {
            let bl_err = run_live(&rt, bl_cmd, true, 10).await.unwrap_err();
            assert_eq!(bl_err.kind, PwshErrorKind::Blocked);
            assert_eq!(bl_err.rule.as_deref(), Some("A2"));
            assert!(
                bl_err.message.contains("bitlocker 工具"),
                "expected dedicated bitlocker hint for {bl_cmd}, got: {}",
                bl_err.message
            );
        }
        // Get-CimAssociatedInstance A5 bypass attempts must be blocked; valid ResultClassName allowed
        for bad_assoc in [
            "$d = Get-CimInstance Win32_LogicalDisk | Select-Object -First 1; Get-CimAssociatedInstance -InputObject $d -Association Win32_LogicalDiskRootDirectory",
            "$d = Get-CimInstance Win32_LogicalDisk | Select-Object -First 1; Get-CimAssociatedInstance -InputObject $d -Association Win32_LogicalDiskRootDirectory -ResultClassName CIM_LogicalElement",
            "$d = Get-CimInstance Win32_LogicalDisk | Select-Object -First 1; Get-CimAssociatedInstance -InputObject $d -Association CIM_DirectoryContainsFile -ResultClassName Win32_LogicalDisk",
        ] {
            let err = run_live(&rt, bad_assoc, true, 10).await.unwrap_err();
            assert_eq!(
                err.rule.as_deref(),
                Some("A5"),
                "expected A5 block for: {bad_assoc}, got {err:?}"
            );
        }
        let ok_assoc = run_live(
            &rt,
            "$d = Get-CimInstance Win32_LogicalDisk -Filter \"DeviceID='C:'\"; @(Get-CimAssociatedInstance -InputObject $d -ResultClassName Win32_DiskPartition).Count",
            true,
            15,
        )
        .await
        .expect("legitimate Get-CimAssociatedInstance with explicit ResultClassName must succeed");
        assert!(
            ok_assoc.stdout.trim().parse::<u64>().is_ok(),
            "unexpected assoc output: {}",
            ok_assoc.stdout
        );
        rt.shutdown().await;
    }

    #[tokio::test]
    async fn shared_integrity_failure_retires_warm_worker_until_repaired() {
        let root = std::env::temp_dir().join(format!("pwsh-warm-{}", uuid::Uuid::new_v4()));
        let source = repo_kit_root().join("app/tools/pwsh");
        let target = root.join("app/tools/pwsh");
        for rel in cst_updater::pwsh_runtime::scan_runtime_files(&source)
            .unwrap()
            .keys()
        {
            let path = target.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::copy(source.join(rel), path).unwrap();
        }
        if source.join("runtime-manifest.json").is_file() {
            std::fs::copy(
                source.join("runtime-manifest.json"),
                target.join("runtime-manifest.json"),
            )
            .unwrap();
        }
        let kit = crate::kit::Kit::new(&root).unwrap();
        let state = crate::kit::root_state_for(&root).unwrap();
        let rt = &state.pwsh;
        run_live(rt, "1", true, 10).await.unwrap();
        assert!(rt.live_pid().await.is_some());
        let config = target.join("powershell.config.json");
        std::fs::remove_file(&config).unwrap();
        let caps = kit.pwsh_capabilities(false, None, false);
        assert!(!caps.shell.is_ready() && !caps.runbook.is_ready() && !caps.sandbox.is_ready());
        assert!(runtime_snapshot(&root).is_err());
        assert!(rt.live_pid().await.is_none());
        std::fs::copy(source.join("powershell.config.json"), config).unwrap();
        assert!(verify_pwsh_runtime(&root).is_ok());
        assert!(runtime_snapshot(&root).is_ok());
        assert_eq!(run_live(rt, "2", true, 10).await.unwrap().stdout, "2");
        rt.shutdown().await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn tampered_pwsh_runtime_is_rejected_before_spawn() {
        let tmp_root =
            std::env::temp_dir().join(format!("cst-pwsh-tamper-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp_root.join("app/tools/pwsh")).unwrap();
        std::fs::write(
            tmp_root.join("app/tools/pwsh/runtime-manifest.json"),
            b"{\"payload\":\"{}\",\"signature\":\"AAAA\"}",
        )
        .unwrap();

        let rt = PwshRuntime::new(tmp_root.clone());
        let err = run_live(&rt, "Write-Output ok", false, 10)
            .await
            .unwrap_err();
        assert_eq!(err.kind, PwshErrorKind::Unavailable);
        assert!(
            err.message.contains("签名") || err.message.contains("清单"),
            "unexpected error: {}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&tmp_root);
    }
}

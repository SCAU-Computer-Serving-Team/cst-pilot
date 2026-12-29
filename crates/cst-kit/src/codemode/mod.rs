pub mod bridge;
pub mod format;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use pi_agent::{AgentToolResult, ToolExecutionMode, ToolReplayPolicy};
use pi_ai::{JsonValue, TextContent, UserContentBlock};
use pi_runtime::codemode::{
    CodemodeExecuteOptions, CodemodeSandbox, CodemodeSandboxOptions, CodemodeStoreWrites,
    DEFAULT_MAX_STACK_SIZE_BYTES, DEFAULT_MEMORY_LIMIT_BYTES, parse_codemode_source,
    render_tool_output_type, to_codemode_identifier,
};
use pi_session::{SessionEntry, ToolDefinition, ToolExposure, ToolLoadout, ToolLoadoutChanges};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;

use crate::codemode::bridge::{NestedCallTracker, build_discovery_globals, build_sandbox_tools};
use crate::codemode::format::{
    collect_redacted_console_lines, count_script_lines, extract_script_title,
    format_codemode_output, format_error_for_ui_and_model, redact_store_writes, redact_text,
};
use crate::update::activity::ActivityGate;

pub const CODEMODE_TOOL_NAME: &str = "codemode";
pub const CODEMODE_STORE_ENTRY_TYPE: &str = "codemode-store";

pub const DEFAULT_TIMEOUT_MS: u64 = 90_000;
pub const MIN_TIMEOUT_MS: u64 = 1_000;
pub const MAX_TIMEOUT_MS: u64 = 120_000;
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 6_000;
pub const MAX_OUTPUT_TOKENS: u64 = 12_000;
pub const DEFAULT_INTERRUPT_BUDGET: u64 = 200_000;
pub const MAX_WORKERS: usize = 2;
pub const WORKER_SLOT_WAIT_MS: u64 = 30_000;
pub const MAX_NESTED_CALLS: usize = 64;
pub const MAX_CONCURRENT_NESTED_CALLS: usize = 8;
pub const MAX_CUMULATIVE_READ_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_IMAGES: usize = 8;
pub const MAX_TOTAL_IMAGE_BASE64_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_NESTED_DETAIL_BYTES: usize = 4 * 1024;

pub const ALLOWED_NESTED_TOOLS: &[&str] = &[
    "read",
    "ls",
    "fffind",
    "ffgrep",
    "disk",
    "sys",
    "startup",
    "eventlog",
    "driver",
    "pwsh",
    "web_search",
    "web_fetch",
    "get_search_content",
];

const CODEMODE_DESCRIPTION: &str = "在只读 QuickJS 沙箱中执行 JavaScript 异步脚本体（直接传原始 JS 代码，不包裹 Markdown 代码块，支持顶层 await 与 return）。沙箱为纯 JavaScript 环境，无 Node 或浏览器 API（无 `process`、`require`、`fs`、`fetch` 或定时器）；文件读取、命令执行与联网均通过工具调用完成，可用于纯 JS 运算、并发调用只读诊断/检索/联网工具、聚合大日志或读取本机图片。
- 调用子工具：`await tools.<name>({ ...args })`，JSON 输出自动解包为 JS 对象；`tools.read` 读文本上限放宽至 2 MiB / 20,000 行，读图片返回 `{ type: \"image\", data, mimeType, path, bytes, ... }` 可直接传给 `image()`。
- 禁用子工具：`runbook`、`bitlocker`、`codemode` 不可在沙箱内调用。
- 首行可选配置：`// @options: {\"max_output_tokens\": 6000, \"timeout_ms\": 90000}`（超时 1000–120000 ms，输出上限 0–12000 tokens）。
- 全局辅助：`text(value)`、`image(imgOrDataUri)`、`console.log(...)`、`exit()`、`store(key, value)` / `load(key)`（跨调用持久化，分支隔离）、`ALL_TOOLS`、`await searchTools(query)`、`await describeTool(name)`。";

tokio::task_local! {
    static IN_CODEMODE_NESTED_CALL: bool;
}

pub fn is_nested_call() -> bool {
    IN_CODEMODE_NESTED_CALL.try_with(|v| *v).unwrap_or(false)
}

pub(crate) async fn scope_nested_call<F: std::future::Future>(fut: F) -> F::Output {
    IN_CODEMODE_NESTED_CALL.scope(true, fut).await
}

fn is_false_bool(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeNestedCallRecord {
    pub id: String,
    pub name: String,
    pub args_preview: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_indices: Vec<usize>,
    /// 在 4 KiB 截断前从结构化结果提取的真实降级标记，避免长输出截断 JSON 后丢失降级证据（R3-P1-07）。
    #[serde(default, skip_serializing_if = "is_false_bool")]
    pub degraded: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeDetails {
    pub title: String,
    pub line_count: usize,
    pub calls: Vec<CodemodeNestedCallRecord>,
    pub output_truncated: bool,
    pub image_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub console_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub store_keys_written: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

fn global_worker_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(MAX_WORKERS)))
}

pub(crate) fn reconstruct_store_from_branch(
    branch: &[SessionEntry],
) -> BTreeMap<String, JsonValue> {
    let mut store = BTreeMap::new();
    for entry in branch {
        if let SessionEntry::Custom(custom) = entry
            && custom.custom_type == CODEMODE_STORE_ENTRY_TYPE
            && let Some(data) = &custom.data
            && let Ok(writes) = serde_json::from_value::<CodemodeStoreWrites>(data.clone())
        {
            for key in writes.delete {
                store.remove(&key);
            }
            for (key, value) in writes.set {
                store.insert(key, value);
            }
        }
    }
    store
}

fn prepare_codemode_loadout(loadout: &ToolLoadout) -> Option<ToolLoadoutChanges> {
    let allowed: BTreeSet<&str> = ALLOWED_NESTED_TOOLS.iter().copied().collect();
    let mut descriptions = BTreeMap::new();
    for tool in &loadout.declared_tools {
        if !allowed.contains(tool.name.as_str()) {
            continue;
        }
        let out = render_tool_output_type(tool.output_schema.as_ref());
        let out_type = if out == "unknown" {
            "object | string".to_owned()
        } else {
            out
        };
        descriptions.insert(
            tool.name.clone(),
            format!(
                "{}\n\nCodemode: `await tools.{}(args)` 解析为 `{out_type}`。",
                tool.description,
                to_codemode_identifier(&tool.name)
            ),
        );
    }
    Some(ToolLoadoutChanges {
        descriptions,
        hidden_declarations: Vec::new(),
    })
}

fn structured_error_result(
    title: String,
    line_count: usize,
    calls: Vec<CodemodeNestedCallRecord>,
    console_lines: Vec<String>,
    error_kind: &str,
    error_summary: String,
    model_message: String,
) -> AgentToolResult {
    let details = CodemodeDetails {
        title,
        line_count,
        calls,
        output_truncated: false,
        image_count: 0,
        console_lines,
        store_keys_written: Vec::new(),
        error_kind: Some(error_kind.to_owned()),
        error_summary: Some(error_summary),
        elapsed_ms: None,
    };
    AgentToolResult {
        content: vec![UserContentBlock::Text(TextContent::new(redact_text(
            &model_message,
        )))],
        details: serde_json::to_value(&details).unwrap_or_else(|_| json!({})),
        structured_content: None,
        usage: None,
        is_error: true,
        terminate: None,
    }
}

pub fn definition(gate: Arc<ActivityGate>) -> ToolDefinition {
    let parameters = json!({
        "type": "object",
        "properties": {
            "code": {
                "type": "string",
                "description": "要执行的原始 JavaScript 异步函数体源码。"
            }
        },
        "required": ["code"],
        "additionalProperties": false
    });

    let prepare_loadout = Arc::new(prepare_codemode_loadout);

    let mut definition = ToolDefinition::new(
        CODEMODE_TOOL_NAME,
        CODEMODE_TOOL_NAME,
        CODEMODE_DESCRIPTION,
        parameters,
        Arc::new(move |_tool_call_id, args, cancel_token, on_update, ctx| {
            let gate = gate.clone();
            Box::pin(async move {
                let raw_code = args
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                let title = extract_script_title(&raw_code);
                let line_count = count_script_lines(&raw_code);

                let parsed = match parse_codemode_source(&raw_code) {
                    Ok(p) => p,
                    Err(e) => {
                        return Ok(structured_error_result(
                            title,
                            line_count,
                            Vec::new(),
                            Vec::new(),
                            "script",
                            "脚本源码或 @options 格式无效。".to_owned(),
                            e.to_string(),
                        ));
                    }
                };

                let timeout_ms = parsed.options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
                if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
                    let msg = format!(
                        "@options.timeout_ms 必须在 {MIN_TIMEOUT_MS}..={MAX_TIMEOUT_MS} ms 范围内，当前为 {timeout_ms} ms。"
                    );
                    return Ok(structured_error_result(
                        title,
                        line_count,
                        Vec::new(),
                        Vec::new(),
                        "script",
                        "脚本超时配置超出允许范围。".to_owned(),
                        msg,
                    ));
                }

                let max_output_tokens = parsed
                    .options
                    .max_output_tokens
                    .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
                if max_output_tokens > MAX_OUTPUT_TOKENS {
                    let msg = format!(
                        "@options.max_output_tokens 不能超过 {MAX_OUTPUT_TOKENS}，当前为 {max_output_tokens}。"
                    );
                    return Ok(structured_error_result(
                        title,
                        line_count,
                        Vec::new(),
                        Vec::new(),
                        "script",
                        "脚本输出预算配置超出允许范围。".to_owned(),
                        msg,
                    ));
                }

                if let Err(gate_err) = gate.check() {
                    return Ok(structured_error_result(
                        title,
                        line_count,
                        Vec::new(),
                        Vec::new(),
                        "aborted",
                        gate_err.clone(),
                        gate_err,
                    ));
                }

                let cancel_token = cancel_token.unwrap_or_default();
                let sem = global_worker_semaphore().clone();
                let permit = tokio::select! {
                    biased;
                    () = cancel_token.cancelled() => {
                        return Ok(structured_error_result(
                            title,
                            line_count,
                            Vec::new(),
                            Vec::new(),
                            "aborted",
                            "脚本执行已中止。".to_owned(),
                            "脚本执行已中止。".to_owned(),
                        ));
                    }
                    acquired = tokio::time::timeout(
                        Duration::from_millis(WORKER_SLOT_WAIT_MS),
                        sem.acquire_owned(),
                    ) => match acquired {
                        Ok(Ok(permit)) => permit,
                        Ok(Err(_)) => {
                            return Ok(structured_error_result(
                                title,
                                line_count,
                                Vec::new(),
                                Vec::new(),
                                "sandbox",
                                "脚本沙箱并发队列已关闭。".to_owned(),
                                "脚本沙箱并发队列已关闭。".to_owned(),
                            ));
                        }
                        Err(_) => {
                            let msg = format!(
                                "等待脚本沙箱执行槽位超时（>{}s，当前最多并发 {MAX_WORKERS} 个脚本）。",
                                WORKER_SLOT_WAIT_MS / 1000
                            );
                            return Ok(structured_error_result(
                                title,
                                line_count,
                                Vec::new(),
                                Vec::new(),
                                "timeout",
                                "脚本沙箱排队超时，请稍后重试。".to_owned(),
                                msg,
                            ));
                        }
                    }
                };

                let tracker = NestedCallTracker::new(title.clone(), line_count, on_update);
                tracker.emit_progress();

                let store_snapshot = reconstruct_store_from_branch(&ctx.session_branch());
                let sandbox_tools = build_sandbox_tools(&ctx, &tracker);
                let all_tool_infos = ctx.runtime().get_all_tools().unwrap_or_default();
                let discovery_globals = build_discovery_globals(all_tool_infos);

                let sandbox = match CodemodeSandbox::new(CodemodeSandboxOptions {
                    tools: sandbox_tools,
                    globals: discovery_globals,
                    timeout_ms: Some(timeout_ms),
                    memory_limit_bytes: Some(DEFAULT_MEMORY_LIMIT_BYTES),
                    max_stack_size: Some(DEFAULT_MAX_STACK_SIZE_BYTES),
                    interrupt_budget: Some(DEFAULT_INTERRUPT_BUDGET),
                    max_calls_per_target: Some(MAX_NESTED_CALLS),
                }) {
                    Ok(sb) => sb,
                    Err(e) => {
                        return Ok(structured_error_result(
                            title,
                            line_count,
                            Vec::new(),
                            Vec::new(),
                            "sandbox",
                            "脚本沙箱初始化失败。".to_owned(),
                            e,
                        ));
                    }
                };

                let result = sandbox
                    .execute_reserved(
                        &parsed.code,
                        CodemodeExecuteOptions {
                            timeout_ms: Some(timeout_ms),
                            cancel_token: Some(cancel_token),
                            store: store_snapshot,
                        },
                        Some(permit),
                    )
                    .await;

                if !result.ok {
                    let calls = tracker.finalize_calls(&[]);
                    let console_lines = collect_redacted_console_lines(&result.output);
                    let (error_kind, error_summary, model_msg) = match &result.error {
                        Some(err) => format_error_for_ui_and_model(err, &calls),
                        None => (
                            "sandbox".to_owned(),
                            "脚本执行失败。".to_owned(),
                            "脚本执行异常结束且未提供错误详情，请简化逻辑并检查并发子调用。"
                                .to_owned(),
                        ),
                    };
                    return Ok(structured_error_result(
                        title,
                        line_count,
                        calls,
                        console_lines,
                        &error_kind,
                        error_summary,
                        model_msg,
                    ));
                }

                let current_model = ctx.model();
                let mut formatted = match format_codemode_output(
                    &result.output,
                    result.value.as_ref(),
                    max_output_tokens,
                    current_model.as_ref(),
                ) {
                    Ok(f) => f,
                    Err(budget_err) => {
                        let calls = tracker.finalize_calls(&[]);
                        let console_lines = collect_redacted_console_lines(&result.output);
                        return Ok(structured_error_result(
                            title,
                            line_count,
                            calls,
                            console_lines,
                            "script",
                            budget_err.clone(),
                            budget_err,
                        ));
                    }
                };

                let child_warnings = tracker.take_child_warnings();
                if !child_warnings.is_empty()
                    && let Some(UserContentBlock::Text(text_block)) = formatted.content.first_mut()
                {
                    let footer = child_warnings
                        .iter()
                        .map(|w| format!("- {w}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    text_block
                        .text
                        .push_str(&format!("\n\n[子工具系统提醒]\n{footer}"));
                }

                let mut store_keys_written: Vec<String> = Vec::new();
                if let Some(writes) = &result.store_writes
                    && (!writes.set.is_empty() || !writes.delete.is_empty())
                {
                    let scrubbed = redact_store_writes(writes);
                    for key in scrubbed.set.keys() {
                        store_keys_written.push(key.clone());
                    }
                    for key in &scrubbed.delete {
                        if !store_keys_written.contains(key) {
                            store_keys_written.push(key.clone());
                        }
                    }
                    if let Ok(val) = serde_json::to_value(&scrubbed)
                        && let Err(e) = ctx.runtime().append_entry(CODEMODE_STORE_ENTRY_TYPE, Some(val))
                    {
                        let calls = tracker.finalize_calls(&[]);
                        return Ok(structured_error_result(
                            title,
                            line_count,
                            calls,
                            formatted.console_lines,
                            "sandbox",
                            "脚本状态持久化失败。".to_owned(),
                            e,
                        ));
                    }
                }

                let calls = tracker.finalize_calls(&formatted.image_hashes);
                let details = CodemodeDetails {
                    title,
                    line_count,
                    calls,
                    output_truncated: formatted.output_truncated,
                    image_count: formatted.image_count,
                    console_lines: formatted.console_lines,
                    store_keys_written,
                    error_kind: None,
                    error_summary: None,
                    elapsed_ms: None,
                };

                Ok(AgentToolResult {
                    content: formatted.content,
                    details: serde_json::to_value(&details).unwrap_or_else(|_| json!({})),
                    structured_content: None,
                    usage: None,
                    is_error: false,
                    terminate: None,
                })
            })
        }),
    )
    .with_prompt_snippet(
        "首选只读 QuickJS 脚本沙箱：并发编排只读与联网工具、在内存中过滤大日志、做数值统计、跨步复用状态并透传本机图片。",
    )
    .with_prompt_guidelines(vec![
        "排查涉及多源并发采集、大日志过滤、数值统计或跨步复用数据时，首选 codemode 一次完成并只返回精简摘要；涉及写盘修复与解锁时退回顶层调用 runbook 或 bitlocker。".to_owned(),
    ])
    .with_exposure(ToolExposure::ModelOnly)
    .with_replay_policy(ToolReplayPolicy::Safe)
    .with_prepare_loadout(prepare_loadout)
    .with_direct_call_error(Arc::new(|name, loadout| {
        if loadout.declared_tools.iter().any(|t| t.name == name) {
            return None;
        }
        if !ALLOWED_NESTED_TOOLS.contains(&name) {
            return None;
        }
        let tool = loadout.all_tools.iter().find(|tool| tool.name == name)?;
        let callable = matches!(tool.exposure, ToolExposure::Codemode | ToolExposure::Deferred)
            || (tool.exposure == ToolExposure::Direct && loadout.active_tool_names.iter().any(|active| active == name));
        if !callable {
            return None;
        }
        Some(format!(
            "Tool {name} is not available as a direct tool call: call it from a {CODEMODE_TOOL_NAME} script, as `await tools.{}(args)`",
            to_codemode_identifier(name)
        ))
    }));
    // Calls in the same assistant message share branch state; nested calls still run concurrently.
    definition.execution_mode = Some(ToolExecutionMode::Sequential);
    definition
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_call_hint_requires_a_callable_nested_tool() {
        let hint = definition(ActivityGate::new()).direct_call_error.unwrap();
        let mut read = definition(ActivityGate::new());
        read.name = "read".into();
        read.exposure = ToolExposure::Direct;
        let mut loadout = ToolLoadout {
            all_tools: vec![read],
            active_tool_names: vec![CODEMODE_TOOL_NAME.into()],
            declared_tools: Vec::new(),
        };
        assert!(hint("read", &loadout).is_none());
        loadout.active_tool_names.push("read".into());
        assert!(
            hint("read", &loadout)
                .unwrap()
                .contains("await tools.read(args)")
        );
        loadout.active_tool_names.pop();
        for exposure in [ToolExposure::Codemode, ToolExposure::Deferred] {
            loadout.all_tools[0].exposure = exposure;
            assert!(hint("read", &loadout).is_some());
        }
        loadout.all_tools[0].exposure = ToolExposure::Hidden;
        assert!(hint("read", &loadout).is_none());
    }
}

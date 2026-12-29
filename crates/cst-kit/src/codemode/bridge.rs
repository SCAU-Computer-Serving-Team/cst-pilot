use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use pi_agent::{AgentToolResult, AgentToolUpdateCallback};
use pi_ai::{JsonValue, TextContent, UserContentBlock};
use pi_runtime::codemode::{
    CodemodeDeclarationItem, CodemodeTool, render_tool_signature, to_codemode_identifier,
};
use pi_runtime::extensions::tool_search::{
    Bm25Ranker, DEFAULT_TOOL_SEARCH_LIMIT, ToolRanker, create_tool_search_document,
};
use pi_session::{ExtensionToolContext, NestedToolCallOptions, ToolInfo};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;

use crate::codemode::format::{
    format_args_preview, format_nested_detail, hash_base64_image, redact_text,
};
use crate::codemode::{
    ALLOWED_NESTED_TOOLS, CodemodeDetails, CodemodeNestedCallRecord, MAX_CONCURRENT_NESTED_CALLS,
    MAX_CUMULATIVE_READ_BYTES, MAX_NESTED_CALLS, scope_nested_call,
};

const READ_BUDGET_ERROR: &str =
    "单次脚本累计 tools.read 读取量超过 16 MiB 上限，请改用 tools.ffgrep 过滤或分段读取。";

pub fn is_allowed_nested_tool(name: &str) -> bool {
    ALLOWED_NESTED_TOOLS.contains(&name)
}

const MAX_CHILD_WARNINGS: usize = 6;

#[derive(Debug, Default)]
struct TrackerInner {
    calls: Vec<CodemodeNestedCallRecord>,
    read_image_hashes: BTreeMap<[u8; 32], Vec<usize>>,
    child_warnings: Vec<String>,
}

pub struct NestedCallTracker {
    title: String,
    line_count: usize,
    inner: Mutex<TrackerInner>,
    progress_finalized: Mutex<bool>,
    on_update: Option<AgentToolUpdateCallback>,
    total_calls: AtomicUsize,
    cumulative_read_bytes: AtomicUsize,
    concurrency_sem: Arc<Semaphore>,
}

impl NestedCallTracker {
    pub fn new(
        title: String,
        line_count: usize,
        on_update: Option<AgentToolUpdateCallback>,
    ) -> Arc<Self> {
        Arc::new(Self {
            title,
            line_count,
            inner: Mutex::new(TrackerInner::default()),
            progress_finalized: Mutex::new(false),
            on_update,
            total_calls: AtomicUsize::new(0),
            cumulative_read_bytes: AtomicUsize::new(0),
            concurrency_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_NESTED_CALLS)),
        })
    }

    pub fn emit_progress(&self) {
        let Some(sink) = &self.on_update else {
            return;
        };
        // Hold the publication lock through the callback so concurrent completions cannot
        // deliver an older snapshot after a newer one, or deliver progress after finalization.
        let finalized = self
            .progress_finalized
            .lock()
            .expect("nested progress lock");
        if *finalized {
            return;
        }
        let calls = self.snapshot_calls();
        let details = CodemodeDetails {
            title: self.title.clone(),
            line_count: self.line_count,
            calls,
            output_truncated: false,
            image_count: 0,
            console_lines: Vec::new(),
            store_keys_written: Vec::new(),
            error_kind: None,
            error_summary: None,
            elapsed_ms: None,
        };
        if let Ok(details_val) = serde_json::to_value(&details) {
            sink(AgentToolResult {
                content: vec![UserContentBlock::Text(TextContent::new(String::new()))],
                details: details_val,
                structured_content: None,
                usage: None,
                is_error: false,
                terminate: None,
            });
        }
    }

    pub fn reserve_call_slot(&self) -> Result<usize, String> {
        let prev = self.total_calls.fetch_add(1, Ordering::SeqCst);
        if prev >= MAX_NESTED_CALLS {
            self.total_calls.fetch_sub(1, Ordering::SeqCst);
            return Err(format!(
                "单次脚本嵌套工具调用超过上限（最多 {MAX_NESTED_CALLS} 次），请精简循环或改用检索过滤工具。"
            ));
        }
        Ok(prev + 1)
    }

    pub fn record_start(&self, call_seq: usize, name: &str, args: &Value) -> usize {
        let mut guard = self.inner.lock().expect("nested tracker lock");
        let idx = guard.calls.len();
        guard.calls.push(CodemodeNestedCallRecord {
            id: format!("cm-{call_seq}"),
            name: name.to_owned(),
            args_preview: format_args_preview(args),
            status: "running".to_owned(),
            duration_ms: None,
            detail: None,
            image_indices: Vec::new(),
            degraded: false,
        });
        drop(guard);
        self.emit_progress();
        idx
    }

    pub fn record_finish(
        &self,
        idx: usize,
        status: &str,
        duration_ms: u64,
        detail: Option<String>,
        image_hash: Option<[u8; 32]>,
    ) {
        self.record_finish_with_degraded(idx, status, duration_ms, detail, image_hash, false);
    }

    pub fn record_finish_with_degraded(
        &self,
        idx: usize,
        status: &str,
        duration_ms: u64,
        detail: Option<String>,
        image_hash: Option<[u8; 32]>,
        degraded: bool,
    ) {
        let mut guard = self.inner.lock().expect("nested tracker lock");
        if let Some(rec) = guard.calls.get_mut(idx) {
            rec.status = status.to_owned();
            rec.duration_ms = Some(duration_ms);
            rec.detail = detail;
            rec.degraded = degraded;
        }
        if let Some(hash) = image_hash {
            guard.read_image_hashes.entry(hash).or_default().push(idx);
        }
        drop(guard);
        self.emit_progress();
    }

    pub fn add_read_bytes(&self, bytes: usize) -> Result<(), String> {
        let next = self
            .cumulative_read_bytes
            .fetch_add(bytes, Ordering::SeqCst)
            .saturating_add(bytes);
        if next > MAX_CUMULATIVE_READ_BYTES {
            return Err(READ_BUDGET_ERROR.to_owned());
        }
        Ok(())
    }

    pub fn finalize_calls(
        &self,
        returned_image_hashes: &[(usize, [u8; 32])],
    ) -> Vec<CodemodeNestedCallRecord> {
        let mut finalized = self
            .progress_finalized
            .lock()
            .expect("nested progress lock");
        *finalized = true;
        let mut guard = self.inner.lock().expect("nested tracker lock");
        for rec in &mut guard.calls {
            if rec.status == "running" {
                rec.status = "cancelled".to_owned();
            }
        }
        let hashes_map = guard.read_image_hashes.clone();
        for (img_idx, hash) in returned_image_hashes {
            if let Some(call_indices) = hashes_map.get(hash) {
                for &call_idx in call_indices {
                    if let Some(rec) = guard.calls.get_mut(call_idx)
                        && !rec.image_indices.contains(img_idx)
                    {
                        rec.image_indices.push(*img_idx);
                    }
                }
            }
        }
        guard.calls.clone()
    }

    pub fn snapshot_calls(&self) -> Vec<CodemodeNestedCallRecord> {
        self.inner
            .lock()
            .expect("nested tracker lock")
            .calls
            .clone()
    }

    pub fn record_child_warnings(&self, tool_name: &str, value: &Value) {
        let extracted = extract_child_warnings(tool_name, value);
        if extracted.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().expect("nested tracker lock");
        for line in extracted {
            if guard.child_warnings.len() >= MAX_CHILD_WARNINGS {
                break;
            }
            if !guard.child_warnings.contains(&line) {
                guard.child_warnings.push(line);
            }
        }
    }

    pub fn take_child_warnings(&self) -> Vec<String> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .expect("nested tracker lock")
                .child_warnings,
        )
    }
}

fn collect_object_warnings(
    tool_name: &str,
    scope: Option<&str>,
    obj: &Map<String, Value>,
    out: &mut Vec<String>,
) {
    let label = match scope {
        Some(s) => format!("{tool_name}({s})"),
        None => tool_name.to_owned(),
    };
    let cov_truncated = obj
        .get("coverageTruncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if cov_truncated {
        let mut channels = Vec::new();
        if let Some(arr) = obj.get("channelCoverage").and_then(Value::as_array) {
            for item in arr {
                if item.get("coversWindow").and_then(Value::as_bool) == Some(false) {
                    let log = item.get("log").and_then(Value::as_str).unwrap_or("?");
                    let oldest = item
                        .get("oldestTime")
                        .and_then(Value::as_str)
                        .unwrap_or("?");
                    let hours = item
                        .get("retentionHours")
                        .and_then(Value::as_f64)
                        .map(|h| format!("{h:.2}h"))
                        .unwrap_or_else(|| "?".to_owned());
                    channels.push(format!("{log} 最早 {oldest}，仅覆盖约 {hours}"));
                }
            }
        }
        if channels.is_empty() {
            out.push(format!(
                "{label}: coverageTruncated=true（日志留存短于请求窗口，不可据此断定无事件或短时爆发）"
            ));
        } else {
            out.push(format!(
                "{label}: coverageTruncated=true（{}；更早记录已被环形日志覆盖，不可据此断定窗口内无事件或仅为短时爆发）",
                channels.join("；")
            ));
        }
    }

    if obj
        .get("outputTruncated")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        out.push(format!(
            "{label}: outputTruncated=true（子工具输出超 50 KiB 已裁剪，禁止基于裁剪片段交付命令）"
        ));
    }

    if obj
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !cov_truncated
    {
        let detail = obj
            .get("degradedFrom")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                obj.get("collectionErrors")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|first| {
                        first
                            .get("message")
                            .and_then(Value::as_str)
                            .or_else(|| first.as_str())
                    })
                    .map(ToOwned::to_owned)
            });
        match detail {
            Some(reason) => out.push(format!(
                "{label}: degraded=true（{}）",
                redact_text(&reason)
            )),
            None => out.push(format!("{label}: degraded=true（存在采集降级或缺失）")),
        }
    }
}

fn extract_child_warnings(tool_name: &str, value: &Value) -> Vec<String> {
    let Some(obj) = value.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_object_warnings(tool_name, None, obj, &mut out);
    for (key, child) in obj {
        if let Some(child_obj) = child.as_object() {
            collect_object_warnings(tool_name, Some(key), child_obj, &mut out);
        }
    }
    out
}

fn tool_result_to_text(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            UserContentBlock::Text(t) => Some(t.text.as_str()),
            UserContentBlock::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn unwrap_image_result(result: &AgentToolResult) -> Option<(JsonValue, String, [u8; 32])> {
    let image = result.content.iter().find_map(|block| match block {
        UserContentBlock::Image(img) => Some(img),
        UserContentBlock::Text(_) => None,
    })?;

    let mut obj = result
        .content
        .iter()
        .find_map(|block| match block {
            UserContentBlock::Text(t) => serde_json::from_str::<Value>(&t.text)
                .ok()
                .and_then(|v| v.as_object().cloned()),
            UserContentBlock::Image(_) => None,
        })
        .or_else(|| result.details.as_object().cloned())
        .unwrap_or_else(Map::new);

    let meta_summary = serde_json::to_string(&Value::Object(obj.clone())).unwrap_or_default();
    let img_hash = hash_base64_image(&image.data);

    obj.insert("type".to_owned(), Value::String("image".to_owned()));
    obj.insert("data".to_owned(), Value::String(image.data.clone()));
    obj.insert(
        "mimeType".to_owned(),
        Value::String(image.mime_type.clone()),
    );

    Some((Value::Object(obj), meta_summary, img_hash))
}

fn unwrap_error_message(tool_name: &str, result: &AgentToolResult) -> String {
    let text = tool_result_to_text(result);
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text)
        && let Some(err) = map.get("error").and_then(Value::as_str)
    {
        return redact_text(err);
    }
    if text.trim().is_empty() {
        format!(
            "子工具 {tool_name} 返回空错误，请调用 describeTool('{tool_name}') 核对参数或改为顶层调用。"
        )
    } else {
        redact_text(&text)
    }
}

pub fn build_sandbox_tools(
    ctx: &ExtensionToolContext,
    tracker: &Arc<NestedCallTracker>,
) -> Vec<CodemodeTool> {
    let callable_tools = ctx.tools();
    let mut sandbox_tools = Vec::new();

    for agent_tool in callable_tools {
        if !is_allowed_nested_tool(&agent_tool.name) {
            continue;
        }
        let tool_name = agent_tool.name.clone();
        let tool_desc = agent_tool.description.clone();
        let input_schema = agent_tool.parameters().clone();
        let output_schema = agent_tool.output_schema.clone();
        let ctx_clone = ctx.clone();
        let tracker_clone = tracker.clone();

        let mut cm_tool = CodemodeTool::new(tool_name.clone(), move |call_args, call_cancel| {
            let ctx_inner = ctx_clone.clone();
            let name_inner = tool_name.clone();
            let tracker_inner = tracker_clone.clone();
            async move {
                if call_cancel.is_cancelled() {
                    return Err("子调用已取消。".to_owned());
                }
                let call_seq = tracker_inner.reserve_call_slot()?;
                let normalized_args = call_args.unwrap_or_else(|| json!({}));

                let sem = tracker_inner.concurrency_sem.clone();
                let _conc_permit = tokio::select! {
                    biased;
                    () = call_cancel.cancelled() => return Err("子调用已取消。".to_owned()),
                    permit = sem.acquire_owned() => permit.map_err(|_| "嵌套调用并发信号量已关闭。".to_owned())?,
                };

                let record_idx =
                    tracker_inner.record_start(call_seq, &name_inner, &normalized_args);
                if name_inner == "read"
                    && tracker_inner.cumulative_read_bytes.load(Ordering::SeqCst)
                        >= MAX_CUMULATIVE_READ_BYTES
                {
                    tracker_inner.record_finish(
                        record_idx,
                        "error",
                        0,
                        Some(READ_BUDGET_ERROR.to_owned()),
                        None,
                    );
                    return Err(READ_BUDGET_ERROR.to_owned());
                }
                let started = Instant::now();

                let outcome = scope_nested_call(ctx_inner.execute_tool(
                    &name_inner,
                    normalized_args,
                    NestedToolCallOptions {
                        cancel_token: Some(call_cancel.clone()),
                        on_update: None,
                        omit_from_trace: true,
                    },
                ))
                .await;

                let duration_ms = started.elapsed().as_millis() as u64;

                if call_cancel.is_cancelled() && outcome.is_error {
                    let msg = unwrap_error_message(&name_inner, &outcome.result);
                    tracker_inner.record_finish(
                        record_idx,
                        "cancelled",
                        duration_ms,
                        Some(format_nested_detail(&msg)),
                        None,
                    );
                    return Err(msg);
                }

                if outcome.is_error {
                    let msg = unwrap_error_message(&name_inner, &outcome.result);
                    tracker_inner.record_finish(
                        record_idx,
                        "error",
                        duration_ms,
                        Some(format_nested_detail(&msg)),
                        None,
                    );
                    return Err(msg);
                }

                if let Some((img_obj, meta_summary, img_hash)) =
                    unwrap_image_result(&outcome.result)
                {
                    if name_inner == "read"
                        && let Some(bytes) = img_obj.get("bytes").and_then(Value::as_u64)
                        && let Err(budget_err) = tracker_inner.add_read_bytes(bytes as usize)
                    {
                        tracker_inner.record_finish(
                            record_idx,
                            "error",
                            duration_ms,
                            Some(format_nested_detail(&budget_err)),
                            None,
                        );
                        return Err(budget_err);
                    }
                    tracker_inner.record_finish(
                        record_idx,
                        "ok",
                        duration_ms,
                        Some(format_nested_detail(&meta_summary)),
                        Some(img_hash),
                    );
                    return Ok(Some(img_obj));
                }

                if let Some(sc) = outcome.result.structured_content {
                    let degraded = !extract_child_warnings(&name_inner, &sc).is_empty();
                    tracker_inner.record_child_warnings(&name_inner, &sc);
                    let preview = serde_json::to_string(&sc).unwrap_or_default();
                    tracker_inner.record_finish_with_degraded(
                        record_idx,
                        "ok",
                        duration_ms,
                        Some(format_nested_detail(&preview)),
                        None,
                        degraded,
                    );
                    return Ok(Some(sc));
                }

                let raw_text = tool_result_to_text(&outcome.result);
                if name_inner == "read"
                    && let Err(budget_err) = tracker_inner.add_read_bytes(raw_text.len())
                {
                    tracker_inner.record_finish(
                        record_idx,
                        "error",
                        duration_ms,
                        Some(format_nested_detail(&budget_err)),
                        None,
                    );
                    return Err(budget_err);
                }

                let js_value = match serde_json::from_str::<JsonValue>(&raw_text) {
                    Ok(parsed) => parsed,
                    Err(_) => JsonValue::String(raw_text.clone()),
                };

                let detail_text = if name_inner == "read"
                    && let Some(obj) = js_value.as_object()
                {
                    let mut summary_obj = obj.clone();
                    if let Some(Value::String(c)) = summary_obj.get("content")
                        && c.len() > 1024
                    {
                        let safe = redact_text(c);
                        let preview = crate::codemode::format::clip_utf8_bytes(&safe, 1024);
                        summary_obj.insert("content".to_owned(), Value::String(preview));
                    }
                    serde_json::to_string(&Value::Object(summary_obj)).unwrap_or(raw_text)
                } else {
                    raw_text
                };

                let degraded = !extract_child_warnings(&name_inner, &js_value).is_empty();
                tracker_inner.record_child_warnings(&name_inner, &js_value);
                tracker_inner.record_finish_with_degraded(
                    record_idx,
                    "ok",
                    duration_ms,
                    Some(format_nested_detail(&detail_text)),
                    None,
                    degraded,
                );
                Ok(Some(js_value))
            }
        });
        cm_tool.description = Some(tool_desc);
        cm_tool.input_schema = Some(input_schema);
        cm_tool.output_schema = output_schema;
        sandbox_tools.push(cm_tool);
    }

    sandbox_tools
}

pub fn build_discovery_globals(all_tools: Vec<ToolInfo>) -> Vec<CodemodeTool> {
    let allowed_tools: Vec<ToolInfo> = all_tools
        .into_iter()
        .filter(|t| is_allowed_nested_tool(&t.name))
        .collect();

    let tools_for_search = allowed_tools.clone();
    let search_tool = CodemodeTool {
        name: "searchTools".to_owned(),
        js_name: None,
        description: None,
        input_schema: None,
        output_schema: None,
        signature: Some(
            "(query: string, options?: { limit?: number }): Promise<Array<{ name: string; description: string; declaration: string }>>"
                .to_owned(),
        ),
        spread: true,
        execute: Arc::new(move |args_opt, _cancel| {
            let tools = tools_for_search.clone();
            Box::pin(async move {
                let args_arr = args_opt
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default();
                let query = args_arr
                    .first()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if query.is_empty() {
                    return Err("searchTools(query) requires a non-empty query string".to_owned());
                }
                let limit = args_arr
                    .get(1)
                    .and_then(|v| v.as_object())
                    .and_then(|o| o.get("limit"))
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(DEFAULT_TOOL_SEARCH_LIMIT);

                let docs: Vec<_> = tools
                    .iter()
                    .map(|t| {
                        create_tool_search_document(
                            &t.name,
                            &t.description,
                            &t.parameters,
                            t.namespace.as_ref(),
                        )
                    })
                    .collect();
                let matches = Bm25Ranker::default().rank(&query, &docs, limit);
                let out: Vec<JsonValue> = matches
                    .into_iter()
                    .filter_map(|m| {
                        let info = tools.iter().find(|t| t.name == m.name)?;
                        let decl_item = CodemodeDeclarationItem {
                            name: info.name.clone(),
                            description: Some(info.description.clone()),
                            input_schema: Some(info.parameters.clone()),
                            output_schema: info.output_schema.clone(),
                            signature: None,
                        };
                        Some(json!({
                            "name": to_codemode_identifier(&info.name),
                            "description": info.description,
                            "declaration": format!("declare const tools: {{ {} }};", render_tool_signature(&decl_item, None)),
                        }))
                    })
                    .collect();
                Ok(Some(JsonValue::Array(out)))
            })
        }),
    };

    let tools_for_describe = allowed_tools;
    let describe_tool = CodemodeTool {
        name: "describeTool".to_owned(),
        js_name: None,
        description: None,
        input_schema: None,
        output_schema: None,
        signature: Some(
            "(name: string): Promise<{ name: string; description: string; declaration: string } | null>"
                .to_owned(),
        ),
        spread: false,
        execute: Arc::new(move |args_opt, _cancel| {
            let tools = tools_for_describe.clone();
            Box::pin(async move {
                let wanted = args_opt
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if wanted.is_empty() {
                    return Err("describeTool(name) requires a tool name string".to_owned());
                }
                let found = tools
                    .iter()
                    .find(|t| t.name == wanted || to_codemode_identifier(&t.name) == wanted);
                let Some(info) = found else {
                    return Ok(Some(JsonValue::Null));
                };
                let decl_item = CodemodeDeclarationItem {
                    name: info.name.clone(),
                    description: Some(info.description.clone()),
                    input_schema: Some(info.parameters.clone()),
                    output_schema: info.output_schema.clone(),
                    signature: None,
                };
                Ok(Some(json!({
                    "name": to_codemode_identifier(&info.name),
                    "description": info.description,
                    "declaration": format!("declare const tools: {{ {} }};", render_tool_signature(&decl_item, None)),
                })))
            })
        }),
    };

    vec![search_tool, describe_tool]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_child_warnings_captures_nested_coverage_and_degraded_flags() {
        let ev = json!({
            "query": {
                "total": 12432,
                "coverageTruncated": true,
                "degraded": true,
                "channelCoverage": [{
                    "log": "System",
                    "oldestTime": "2026-12-08T00:10:56+08:00",
                    "retentionHours": 0.07,
                    "coversWindow": false
                }]
            }
        });
        let warnings = extract_child_warnings("eventlog", &ev);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("eventlog(query): coverageTruncated=true"));
        assert!(warnings[0].contains("0.07h"));

        let degraded = json!({
            "usage": {
                "degraded": true,
                "degradedFrom": "native-mft: 权限不足"
            }
        });
        let warnings2 = extract_child_warnings("disk", &degraded);
        assert_eq!(warnings2.len(), 1);
        assert!(warnings2[0].contains("disk(usage): degraded=true"));
        assert!(warnings2[0].contains("权限不足"));
    }
}

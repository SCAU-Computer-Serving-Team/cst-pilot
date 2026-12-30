use bytes::Bytes;
use http::{HeaderMap, Method, Response, StatusCode};
use pi_runtime::parse_model_thinking_level_cli;
use pi_session::NavigateTreeOptions;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::mode::CallerIdentity;
use crate::routes::models::get_supported_thinking_levels;
use crate::routes::{
    ApiError, MaybeOmitted, SseOrBytesBody, bytes_response, json_response, read_json_body,
    sse_response,
};
use crate::runbook::{
    export_from_slot_and_maybe_open, extract_runbook_plan_snapshot,
    resolve_or_find_exported_runbook_file, resolve_runbook_card, validate_and_open_runbook,
};
use crate::session::attachments::{is_valid_session_id_key, is_valid_sha256_hex};
use crate::session::auto_title::TitleGenerationMode;
use crate::session::events::browser_json_value;
use crate::session::inbox::{Delivery, QueueEdit};
use crate::session::interactions::UiRespondError;
use crate::session::receipts::{ReceiptStatus, is_valid_idempotency_key};
use crate::session::{SessionPoolError, default_model_reference, require_model_credentials};
use crate::state::ServerState;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateSessionRequest {
    #[serde(default)]
    provider: MaybeOmitted<String>,
    #[serde(default)]
    model_id: MaybeOmitted<String>,
    #[serde(default)]
    thinking_level: MaybeOmitted<String>,
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_sessions_route(
    state: &ServerState,
    caller: CallerIdentity,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
    conn_cancel: CancellationToken,
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    // 1. `/api/sessions`, `/api/sessions/search` & `/api/sessions/creation/:requestKey`
    if pathname == "/api/sessions" && (*method == Method::GET || *method == Method::HEAD) {
        let rows = state.pool.list().await.map_err(ApiError::from)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "sessions": rows }),
            method,
        )));
    }

    if pathname == "/api/sessions/search" && (*method == Method::GET || *method == Method::HEAD) {
        let mut q = String::new();
        let mut active_session_id: Option<String> = None;
        let mut title_offset: usize = 0;
        let mut title_limit: usize = 10;
        let mut content_offset: usize = 0;
        let mut content_limit: usize = 10;
        let mut snapshot_token: Option<String> = None;

        if let Some(raw_q) = query {
            for (k, v) in url::form_urlencoded::parse(raw_q.as_bytes()) {
                match k.as_ref() {
                    "q" => q = v.into_owned(),
                    "activeSessionId" => {
                        let s = v.trim();
                        if !s.is_empty() && is_valid_session_id_key(s) {
                            active_session_id = Some(s.to_owned());
                        }
                    }
                    "titleOffset" => {
                        if let Ok(n) = v.parse::<usize>() {
                            title_offset = n;
                        }
                    }
                    "titleLimit" => {
                        if let Ok(n) = v.parse::<usize>() {
                            title_limit = n.clamp(1, 50);
                        }
                    }
                    "contentOffset" => {
                        if let Ok(n) = v.parse::<usize>() {
                            content_offset = n;
                        }
                    }
                    "contentLimit" => {
                        if let Ok(n) = v.parse::<usize>() {
                            content_limit = n.clamp(1, 50);
                        }
                    }
                    "snapshotToken" => {
                        let s = v.trim();
                        if !s.is_empty() && s.len() <= 64 {
                            snapshot_token = Some(s.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }

        let resp = state
            .pool
            .search_sessions(crate::session::search_index::SearchQueryParams {
                query: &q,
                active_session_id: active_session_id.as_deref(),
                title_offset,
                title_limit,
                content_offset,
                content_limit,
                snapshot_token: snapshot_token.as_deref(),
            })
            .await;
        let body = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
        return Ok(Some(json_response(StatusCode::OK, &body, method)));
    }

    if let Some(req_key) = pathname.strip_prefix("/api/sessions/creation/")
        && (*method == Method::GET || *method == Method::HEAD)
    {
        if !is_valid_idempotency_key(req_key) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "去重键无效",
            ));
        }
        let receipt = state
            .pool
            .receipts
            .lookup::<Value>(req_key)
            .await
            .map_err(ApiError::from)?;
        let resp = match receipt {
            None => json!({ "status": "missing" }),
            Some(rec) => match rec.status {
                ReceiptStatus::Started => json!({ "status": "started" }),
                ReceiptStatus::Done => {
                    let sid = rec
                        .result
                        .as_ref()
                        .and_then(|r| r.get("id"))
                        .and_then(Value::as_str);
                    match sid {
                        Some(id) => json!({ "status": "done", "sessionId": id }),
                        None => json!({ "status": "done" }),
                    }
                }
            },
        };
        return Ok(Some(json_response(StatusCode::OK, &resp, method)));
    }

    if pathname == "/api/sessions" && *method == Method::POST {
        let Some(idem_key) = headers
            .get("idempotency-key")
            .and_then(|v| v.to_str().ok())
            .filter(|k| is_valid_idempotency_key(k))
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "缺少有效的去重键",
            ));
        };

        let body = read_json_body(raw_body, 128 * 1024)?;
        if !body.is_object() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的新会话配置无效",
            ));
        }
        let req: CreateSessionRequest = serde_json::from_value(body.clone()).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的新会话配置无效",
            )
        })?;
        if req.provider.is_present() != req.model_id.is_present() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的新会话配置无效",
            ));
        }
        let initial_model = match (req.provider.into_option(), req.model_id.into_option()) {
            (None, None) => None,
            (Some(p), Some(m)) => Some((p, m)),
            _ => unreachable!("checked pair presence"),
        };
        let initial_thinking_str = req.thinking_level.into_option();

        let settings = state
            .pool
            .refresh_services()
            .await
            .map_err(ApiError::from)?;
        let runtime = state.host.auth().runtime().clone();
        if let Some((ref p, ref m)) = initial_model
            && runtime.get_model(p, m).is_none()
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的模型不存在",
            ));
        }

        let (target_prov, target_mid) = initial_model
            .clone()
            .unwrap_or_else(|| default_model_reference(&settings));
        let checked_model = require_model_credentials(
            &runtime,
            &state.pool.invalid_auth,
            &target_prov,
            &target_mid,
        )
        .await
        .map_err(ApiError::from)?;

        let initial_thinking = if let Some(ref lvl_str) = initial_thinking_str {
            let Some(parsed) = parse_model_thinking_level_cli(lvl_str) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的思考强度无效",
                ));
            };
            let supported = get_supported_thinking_levels(Some(&checked_model));
            if !supported.contains(&parsed) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的思考强度无效",
                ));
            }
            Some(parsed)
        } else {
            None
        };

        let key_for_create = idem_key.clone();
        let result = state
            .write_once(
                caller,
                method.as_str(),
                pathname,
                &body,
                Some(headers),
                || async move {
                    let slot = state
                        .pool
                        .create_with_key(&key_for_create, initial_model, initial_thinking)
                        .await
                        .map_err(ApiError::from)?;
                    state
                        .pool
                        .global_events
                        .publish("state", &json!({ "type": "sessions_changed" }));
                    Ok(json!({ "id": slot.id }))
                },
            )
            .await?;

        let created_id = result
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if let Err(err) = state.pool.open_saved(&created_id).await {
            if matches!(err, SessionPoolError::NotFound(_)) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "conflict",
                    "创建请求对应的会话已删除",
                ));
            }
            return Err(ApiError::from(err));
        }

        return Ok(Some(json_response(StatusCode::CREATED, &result, method)));
    }

    // 3. `/api/sessions/:id[/...]`
    let Some(rest) = pathname.strip_prefix("/api/sessions/") else {
        return Ok(None);
    };
    let (id, suffix) = match rest.split_once('/') {
        Some((id, s)) => (id, s),
        None => (rest, ""),
    };
    if !is_valid_session_id_key(id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "请求的会话 ID 无效",
        ));
    }

    if suffix == "runbook/export" && *method == Method::POST {
        let body = read_json_body(raw_body, 4096)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定命令方案记录",
            ));
        };
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "entryId" | "toolCallId" | "open"))
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求参数包含不支持的字段",
            ));
        }
        let Some(entry_id) = obj
            .get("entryId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定命令方案记录",
            ));
        };
        let Some(tool_call_id) = obj
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定命令方案记录",
            ));
        };
        let open = match obj.get("open") {
            None => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "open 参数必须为布尔值",
                ));
            }
        };
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    export_from_slot_and_maybe_open(
                        &slot,
                        state.kit_root(),
                        state.artifacts_root(),
                        &entry_id,
                        &tool_call_id,
                        open,
                        &state.open_runbook,
                    )
                    .await
                    .map_err(ApiError::from)
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "runbook/open" && *method == Method::POST {
        let body = read_json_body(raw_body, 4096)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定清单交付记录",
            ));
        };
        if obj.len() != 2 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定清单交付记录",
            ));
        }
        let Some(entry_id) = obj
            .get("entryId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定清单交付记录",
            ));
        };
        let Some(tool_call_id) = obj
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定清单交付记录",
            ));
        };
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    let file = resolve_or_find_exported_runbook_file(
                        &slot,
                        state.kit_root(),
                        &entry_id,
                        &tool_call_id,
                    )
                    .await?;
                    validate_and_open_runbook(
                        &file,
                        state.kit_root(),
                        state.artifacts_root(),
                        &state.open_runbook,
                    )
                    .await
                    .map_err(ApiError::from)
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "runbook/run" && *method == Method::POST {
        let body = read_json_body(raw_body, 4096)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定命令步骤信息",
            ));
        };
        if !obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "entryId" | "toolCallId" | "stepIndex" | "confirmed"
            )
        }) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "命令执行请求包含未支持字段",
            ));
        }
        let Some(entry_id) = obj
            .get("entryId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求缺少有效的 entryId",
            ));
        };
        let Some(tool_call_id) = obj
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求缺少有效的 toolCallId",
            ));
        };
        let Some(step_index) = obj
            .get("stepIndex")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&v| v < cst_kit::runbook::model::MAX_RUNBOOK_ITEMS)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求缺少有效的 stepIndex",
            ));
        };
        let confirmed = match obj.get("confirmed") {
            None => false,
            Some(Value::Bool(v)) => *v,
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "confirmed 参数必须是布尔值",
                ));
            }
        };

        let run = || async move {
            // Share the session mutation lock with delete, compact and tree navigation through registration.
            let slot = state
                .pool
                .open_saved_pinned(id)
                .await
                .map_err(ApiError::from)?;

            let session = slot.session();
            let card = session.with_session_manager(|sm| {
                resolve_runbook_card(&sm.get_branch(None), &entry_id, &tool_call_id)
            })?;
            let Some(plan) = extract_runbook_plan_snapshot(&card) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "runbook_plan_unavailable",
                    "命令方案快照缺失或损坏，请重新生成",
                ));
            };
            let runbook_id = plan.runbook_id.clone();
            let version = plan.version;
            let Some(step) = plan.commands.get(step_index).cloned() else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的命令步骤索引超出范围",
                ));
            };
            if state.is_runbook_exec_disabled() {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "runbook_exec_disabled",
                    "已通过配置禁用命令清单运行，仅支持复制命令",
                ));
            }
            if plan.engine.as_deref() != Some(cst_kit::runbook::model::BUNDLED_PWSH7_ENGINE) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "runbook_legacy_engine",
                    "该命令清单基于旧版 PowerShell 5.1 生成，请让助手重新生成后再运行",
                ));
            }
            if state.runbook_executor.is_none() && !state.is_runbook_exec_available() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "runbook_exec_unavailable",
                    "当前内置 PowerShell 7 运行时不可用，暂禁用卡片运行",
                ));
            }
            if !cst_kit::runbook::exec::plan_matches_current_machine(
                plan.machine_fingerprint.as_deref(),
            ) {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "runbook_machine_mismatch",
                    "该命令清单生成于其他设备，已禁用本机运行，仅支持复制",
                ));
            }

            let decision = cst_kit::runbook::guard::inspect_for_execution(
                &step,
                plan.level,
                Some(state.kit_root()),
            );
            let (acceptance, activity) = state
                .mode
                .admit_write(caller, Some(state.host.kit().activity_gate()))
                .await?
                .into_parts();
            match decision {
                cst_kit::runbook::guard::GuardDecision::Block { reason } => {
                    if step.shell != cst_kit::runbook::model::Shell::Powershell {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "runbook_shell_not_executable",
                            reason,
                        ));
                    }
                    let (branch_anchor, _receipt) = session.with_session_manager(|sm| {
                        let branch = sm.get_branch(None);
                        resolve_runbook_card(&branch, &entry_id, &tool_call_id)?;
                        let branch_anchor = branch
                            .last()
                            .map(pi_session::SessionEntry::id)
                            .unwrap_or(&entry_id)
                            .to_owned();
                        Ok::<_, crate::error::ServiceError>((
                            branch_anchor,
                            slot.runbook_execs.track_blocked_receipt()?,
                        ))
                    })?;
                    let blocked = cst_kit::runbook::exec::build_blocked_details(
                        uuid::Uuid::new_v4().to_string(),
                        runbook_id,
                        version,
                        step_index,
                        Some(entry_id.clone()),
                        Some(tool_call_id),
                        "powershell".to_owned(),
                        step.command,
                        reason,
                    );
                    drop(acceptance);
                    let published = crate::session::runbook_exec::finish_and_record_execution(
                        &slot,
                        state.host.collection_hub(),
                        &branch_anchor,
                        &blocked,
                    )
                    .await;
                    Ok(
                        json!({ "runId": published.run_id, "status": "blocked", "execution": published }),
                    )
                }
                cst_kit::runbook::guard::GuardDecision::Allow {
                    requires_confirm,
                    heavy_timeout,
                } => {
                    if requires_confirm && !confirmed {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "confirmation_required",
                            "此命令有不可逆的影响，请确认是否选择运行",
                        ));
                    }
                    let (branch_anchor, (initial_snap, run_lease)) =
                        session.with_session_manager(|sm| {
                            let branch = sm.get_branch(None);
                            resolve_runbook_card(&branch, &entry_id, &tool_call_id)?;
                            let branch_anchor = branch
                                .last()
                                .map(pi_session::SessionEntry::id)
                                .unwrap_or(&entry_id)
                                .to_owned();
                            let registration = slot.runbook_execs.try_register_on_branch(
                                (entry_id.clone(), &branch_anchor),
                                tool_call_id.clone(),
                                step_index,
                                runbook_id.clone(),
                                version,
                                step.command.clone(),
                            )?;
                            Ok::<_, crate::error::ServiceError>((branch_anchor, registration))
                        })?;
                    drop(acceptance);

                    slot.events.publish(
                        "session",
                        &json!({
                            "type": "runbook_exec_start",
                            "execution": initial_snap,
                        }),
                    );

                    let hub = state.host.collection_hub().clone();
                    cst_collect::emit_collected!(
                        &hub,
                        cst_collect::EventDomain::Session,
                        cst_collect::SeverityLevel::Info,
                        "runbook.step_started",
                        format!(
                            "开始执行命令清单步骤：step={} timeout_secs={}",
                            step_index + 1,
                            if heavy_timeout {
                                cst_kit::runbook::exec::HEAVY_TIMEOUT_SECS
                            } else {
                                cst_kit::runbook::exec::DEFAULT_TIMEOUT_SECS
                            }
                        ) => |d| d.with_session_id(Some(slot.id.clone()))
                    );

                    let run_id_ret = initial_snap.run_id.clone();
                    let snap_ret = initial_snap.clone();
                    let kit_root = state.kit_root().to_path_buf();
                    let timeout = std::time::Duration::from_secs(if heavy_timeout {
                        cst_kit::runbook::exec::HEAVY_TIMEOUT_SECS
                    } else {
                        cst_kit::runbook::exec::DEFAULT_TIMEOUT_SECS
                    });

                    let locks = state.locks.clone();
                    let custom_executor = state.runbook_executor.clone();
                    tokio::spawn(async move {
                        let _activity = activity;
                        let cancel = run_lease.cancellation_token();
                        let run_id = initial_snap.run_id.clone();
                        let runbook_id_cb = runbook_id.clone();
                        let entry_id_cb = entry_id.clone();
                        let tool_call_id_cb = tool_call_id.clone();
                        let registry_cb = slot.runbook_execs.clone();
                        let events_cb = slot.events.clone();
                        let run_id_cb = run_id.clone();
                        let on_output: cst_kit::runbook::exec::StreamOutputCallback =
                            std::sync::Arc::new(move |preview: &str| {
                                registry_cb.update_preview(&run_id_cb, preview);
                                events_cb.publish(
                                    "session",
                                    &json!({
                                        "type": "runbook_exec_update",
                                        "runId": run_id_cb,
                                        "runbookId": runbook_id_cb,
                                        "version": version,
                                        "stepIndex": step_index,
                                        "entryId": entry_id_cb,
                                        "toolCallId": tool_call_id_cb,
                                        "output": preview,
                                    }),
                                );
                            });

                        let exec_req = cst_kit::runbook::exec::RunbookExecRequest {
                            run_id: run_id.clone(),
                            runbook_id: runbook_id.clone(),
                            version,
                            step_index,
                            entry_id: Some(entry_id.clone()),
                            tool_call_id: Some(tool_call_id.clone()),
                            command: step.command.clone(),
                            kit_root,
                            timeout,
                            cancel,
                        };
                        let exec_outcome = if let Some(executor) = custom_executor {
                            executor(exec_req, Some(on_output)).await
                        } else {
                            cst_kit::runbook::exec::execute_powershell_step(
                                exec_req,
                                Some(on_output),
                            )
                            .await
                        };

                        let details = match exec_outcome {
                            Ok(d) => d,
                            Err(err_msg) => {
                                let finished_at = chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                                cst_kit::runbook::exec::RunbookExecutionDetails {
                                    run_id: run_id.clone(),
                                    runbook_id,
                                    version,
                                    step_index,
                                    entry_id: Some(entry_id.clone()),
                                    tool_call_id: Some(tool_call_id),
                                    shell: "powershell".to_owned(),
                                    command: step.command,
                                    status: "failed".to_owned(),
                                    exit_code: None,
                                    duration_ms: 0,
                                    started_at: initial_snap.started_at,
                                    finished_at,
                                    output: String::new(),
                                    truncated: false,
                                    truncated_bytes: None,
                                    truncated_lines: None,
                                    raw_overflow_bytes: None,
                                    full_output_path: None,
                                    error_summary: Some(err_msg),
                                    status_note: None,
                                }
                            }
                        };

                        let _mutation = locks.lock(format!("session:{}", slot.id)).await;
                        let origin = run_lease.branch_anchor().unwrap_or(branch_anchor);
                        crate::session::runbook_exec::finish_and_record_execution(
                            &slot, &hub, &origin, &details,
                        )
                        .await;
                        drop(run_lease);
                    });

                    Ok(json!({ "runId": run_id_ret, "status": "running", "execution": snap_ret }))
                }
            }
        };
        let result = state
            .write_once_for_session(caller, method.as_str(), pathname, &body, headers, id, run)
            .await
            .map_err(ApiError::from);
        match result {
            Ok(result) => return Ok(Some(json_response(StatusCode::OK, &result, method))),
            Err(error) if error.code == "confirmation_required" => {
                return Ok(Some(json_response(
                    error.status,
                    &json!({
                        "error": { "code": error.code, "message": error.message },
                        "requiresConfirm": true,
                    }),
                    method,
                )));
            }
            Err(error) => return Err(error),
        }
    }

    if suffix == "runbook/cancel" && *method == Method::POST {
        let body = read_json_body(raw_body, 4096)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须指定 runId",
            ));
        };
        let Some(run_id) = obj
            .get("runId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求缺少有效的 runId",
            ));
        };
        if obj.len() != 1 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "中止请求仅支持 runId",
            ));
        }
        let response = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
                    let _acceptance = state.mode.admit_write(caller, None).await?;
                    let cancelled = slot.runbook_execs.cancel_run(&run_id);
                    Ok(json!({ "runId": run_id, "cancelled": cancelled }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &response, method)));
    }

    if suffix == "bitlocker" && (*method == Method::GET || *method == Method::HEAD) {
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        let snap = slot.bitlocker.snapshot();
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(snap).unwrap_or(Value::Null),
            method,
        )));
    }

    if let Some(request_id) = suffix.strip_prefix("bitlocker/")
        && *method == Method::POST
    {
        if !is_valid_session_id_key(request_id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "BitLocker 请求 ID 无效",
            ));
        }
        let mut body = read_json_body(raw_body, 4096)?;
        struct ZeroizeBitLockerBody<'a>(&'a mut Value);
        impl Drop for ZeroizeBitLockerBody<'_> {
            fn drop(&mut self) {
                use zeroize::Zeroize as _;
                if let Some(obj) = self.0.as_object_mut()
                    && let Some(Value::String(pw)) = obj.get_mut("password")
                {
                    pw.zeroize();
                }
            }
        }
        let body_guard = ZeroizeBitLockerBody(&mut body);
        // Check mode + ActivityGate without persisting to MutationReceipts, then release ModeController read lock.
        let (mode_guard, _activity_lease) = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?
            .into_parts();
        drop(mode_guard);
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        // There is no durable receipt for a sensitive response; consume it under channel admission.
        let _acceptance = state.mode.admit_write(caller, None).await?;
        let respond_res = slot.bitlocker.respond(request_id, body_guard.0);
        drop(body_guard);
        respond_res.map_err(ApiError::from)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "answered": true }),
            method,
        )));
    }

    if suffix.is_empty() && (*method == Method::GET || *method == Method::HEAD) {
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        let snap = slot.full_snapshot().await.map_err(ApiError::from)?;
        return Ok(Some(json_response(StatusCode::OK, &snap, method)));
    }

    if suffix.is_empty() && *method == Method::DELETE {
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &Value::Null,
                headers,
                id,
                || async move {
                    state
                        .pool
                        .delete_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    Ok(json!({ "deleted": true }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix.is_empty() && *method == Method::PATCH {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的会话名称无效",
            ));
        };
        let Some(name) = obj.get("name").and_then(Value::as_str).map(str::to_owned) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的会话名称无效",
            ));
        };
        if obj.len() != 1 || name.trim().is_empty() || name.chars().count() > 160 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的会话名称无效",
            ));
        }
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    let updated_name = state
                        .pool
                        .rename_session(&slot, &name)
                        .map_err(ApiError::from)?;
                    Ok(json!({
                        "id": id_owned,
                        "name": updated_name,
                    }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "reset-title" && *method == Method::POST {
        if !raw_body.iter().all(|b| b.is_ascii_whitespace()) {
            let body = read_json_body(raw_body, 16 * 1024)?;
            let Some(obj) = body.as_object() else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求参数无效",
                ));
            };
            if !obj.is_empty() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "AI 重命名接口不接受额外参数",
                ));
            }
        }
        let idem_key = match headers.get("idempotency-key").and_then(|v| v.to_str().ok()) {
            Some(raw) if is_valid_idempotency_key(raw) => Some(raw.to_owned()),
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "缺少有效的去重键",
                ));
            }
            None => None,
        };

        let initial_admission = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let initial_epoch = initial_admission.channel_epoch();
        let (mode_guard, _activity_lease) = initial_admission.into_parts();

        let id_owned = id.to_owned();
        let run_reset = async |acceptance: Option<
            tokio::sync::OwnedRwLockReadGuard<crate::mode::ModeState>,
        >|
               -> Result<Value, ApiError> {
            drop(acceptance);
            let slot = state
                .pool
                .open_saved(&id_owned)
                .await
                .map_err(ApiError::from)?;
            let branch = slot
                .session()
                .with_session_manager(|sm| sm.get_branch(None));
            drop(slot);

            let settings_mgr = state
                .pool
                .refresh_services()
                .await
                .map_err(ApiError::from)?;
            let invalid = state
                .pool
                .invalid_auth
                .lock()
                .expect("invalid_auth lock")
                .clone();

            let cancel = state.server_stop.child_token();
            let _cancel_guard = cancel.clone().drop_guard();
            let (gen_result, invoked_provider) = tokio::select! {
                biased;
                _ = conn_cancel.cancelled() => {
                    cancel.cancel();
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "cancelled",
                        "已取消本次生成。",
                    ));
                }
                res = state.auto_title.generate_for_branch(
                    &branch,
                    TitleGenerationMode::Manual,
                    &settings_mgr,
                    &invalid,
                    cancel.clone(),
                ) => res,
            };

            if invoked_provider.as_deref() == Some("cstoa")
                && state.host.auth().invalidate_provider_account("cstoa")
            {
                state.pool.global_events.publish(
                    "state",
                    &json!({
                        "type": "quota_changed",
                        "providerId": "cstoa",
                    }),
                );
            }

            let output = gen_result.map_err(|err| {
                ApiError::new(err.http_status(), err.code(), err.user_facing_reason())
            })?;

            let _guard = state.locks.lock(format!("session:{id_owned}")).await;
            let _commit_admission = state
                .mode
                .admit_write_at_epoch(
                    caller,
                    Some(state.host.kit().activity_gate()),
                    initial_epoch,
                )
                .await
                .map_err(ApiError::from)?;
            let live_slot = state
                .pool
                .open_saved(&id_owned)
                .await
                .map_err(ApiError::from)?;
            let updated_name = state
                .pool
                .rename_session(&live_slot, &output.title)
                .map_err(ApiError::from)?;
            Ok(json!({
                "id": id_owned,
                "name": updated_name,
                "retried": output.retried,
                "truncated": output.truncated,
            }))
        };

        let payload = if let Some(key) = idem_key {
            let signature = crate::session::receipts::compute_request_signature(
                method.as_str(),
                pathname,
                &json!({}),
            );
            state
                .pool
                .receipts
                .once_value_with_acceptance_clearing_on_err(
                    &key,
                    &signature,
                    mode_guard,
                    || async move {
                        run_reset(None).await.map_err(|api_err| {
                            crate::session::receipts::ReceiptError::StructuredAction {
                                status: api_err.status.as_u16(),
                                code: api_err.code,
                                message: api_err.message,
                            }
                        })
                    },
                )
                .await
                .map_err(ApiError::from)?
        } else {
            run_reset(Some(mode_guard)).await?
        };
        return Ok(Some(json_response(StatusCode::OK, &payload, method)));
    }

    if suffix == "fork" && *method == Method::POST {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的分支节点无效",
            ));
        };
        let Some(entry_id) = obj
            .get("entryId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的分支节点无效",
            ));
        };
        if obj.len() != 1 || entry_id.trim().is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的分支节点无效",
            ));
        }
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let forked = state
                        .pool
                        .fork(&id_owned, &entry_id)
                        .await
                        .map_err(ApiError::from)?;
                    state
                        .pool
                        .global_events
                        .publish("state", &json!({ "type": "sessions_changed" }));
                    Ok(json!({ "id": forked.id }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::CREATED, &result, method)));
    }

    if suffix == "tree" && (*method == Method::GET || *method == Method::HEAD) {
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        if query.is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .any(|(key, value)| key == "format" && value == "flat")
        }) {
            let payload = slot.session().with_session_manager(|sm| {
                let entries: Vec<_> = sm
                    .get_entries()
                    .into_iter()
                    .map(|entry| json!({ "label": sm.get_label(entry.id()), "entry": entry }))
                    .collect();
                json!({ "entries": entries, "leafId": sm.get_leaf_id() })
            });
            return Ok(Some(json_response(StatusCode::OK, &payload, method)));
        }
        let (tree, leaf_id) = slot
            .session()
            .with_session_manager(|sm| (sm.get_tree(), sm.get_leaf_id().map(str::to_owned)));
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "tree": tree,
                "leafId": leaf_id,
            }),
            method,
        )));
    }

    if suffix == "tree/navigate" && *method == Method::POST {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的分支导航参数无效",
            ));
        };
        let summarize = match obj.get("summarize") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的总结开关无效",
                ));
            }
        };
        let custom_instructions = match obj.get("customInstructions") {
            None => None,
            Some(Value::String(s)) if s.chars().count() <= 20_000 => Some(s.clone()),
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的总结提示无效",
                ));
            }
        };
        let Some(entry_id) = obj
            .get("entryId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的分支节点不存在",
            ));
        };

        let expected_leaf = match obj.get("expectedLeafId") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(id)) if !id.is_empty() => Some(Some(id.as_str())),
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的当前分支节点无效",
                ));
            }
        };
        if expected_leaf.is_some() && (summarize || custom_instructions.is_some()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "定位历史分支时不能生成总结",
            ));
        }

        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    if expected_leaf.is_some() {
                        if slot.inbox.has_delivering().await.map_err(ApiError::from)? {
                            return Err(ApiError::new(
                                StatusCode::CONFLICT,
                                "conflict",
                                "会话正在执行",
                            ));
                        }
                    } else if slot.session().is_streaming() {
                        slot.inbox.pause().await.map_err(ApiError::from)?;
                        slot.session().abort().await;
                    }
                    let exists = slot
                        .session()
                        .with_session_manager(|sm| sm.get_entry(&entry_id).is_some());
                    if !exists {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            "请求的分支节点不存在",
                        ));
                    }
                    slot.session().with_session_manager(|sm| {
                        sm.with_branch_refs(None, |branch| {
                            slot.runbook_execs.pin_running_to_branch_tip(branch)
                        });
                    });
                    let nav = match expected_leaf {
                        Some(expected) => {
                            slot.session()
                                .navigate_tree_to_leaf(&entry_id, expected)
                                .await
                        }
                        None => {
                            slot.session()
                                .navigate_tree(
                                    &entry_id,
                                    NavigateTreeOptions {
                                        summarize,
                                        custom_instructions,
                                        replace_instructions: false,
                                        label: None,
                                    },
                                )
                                .await
                        }
                    }
                    .map_err(|msg| ApiError::new(StatusCode::CONFLICT, "conflict", msg))?;
                    if nav.cancelled && expected_leaf.is_some() {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "conflict",
                            "历史分支切换已取消",
                        ));
                    }

                    state.pool.search.upsert_from_slot(&slot);

                    slot.events
                        .publish("session", &json!({ "type": "session_tree" }));
                    slot.context_monitor
                        .refresh_and_publish(slot.session(), &slot.events);
                    state.pool.global_events.publish(
                        "state",
                        &json!({
                            "type": "usage_changed",
                            "sessionId": id_owned,
                        }),
                    );
                    state.pool.global_events.publish(
                        "state",
                        &json!({
                            "type": "sessions_changed",
                            "sessionId": id_owned,
                        }),
                    );

                    if nav.cancelled {
                        Ok(json!({
                            "id": id_owned,
                            "entryId": entry_id,
                            "cancelled": true,
                        }))
                    } else {
                        Ok(json!({
                            "id": id_owned,
                            "entryId": entry_id,
                            "cancelled": false,
                            "editorText": nav.editor_text,
                            "summaryEntryId": nav.summary_entry.map(|s| s.id),
                        }))
                    }
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "tree/label" && *method == Method::POST {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的节点标记参数无效",
            ));
        };
        let Some(entry_id) = obj
            .get("entryId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
        else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的分支节点不存在",
            ));
        };
        let label_opt = match obj.get("label") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.chars().count() > 120 {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "节点标记不能超过 120 个字符",
                    ));
                } else {
                    Some(trimmed.to_owned())
                }
            }
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的节点标记格式无效",
                ));
            }
        };

        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    let exists = slot
                        .session()
                        .with_session_manager(|sm| sm.get_entry(&entry_id).is_some());
                    if !exists {
                        return Err(ApiError::new(
                            StatusCode::NOT_FOUND,
                            "not_found",
                            "请求的分支节点不存在",
                        ));
                    }
                    slot.session()
                        .with_session_manager_mut(|sm| {
                            sm.append_label_change(&entry_id, label_opt.clone())
                        })
                        .map_err(|err| match err {
                            pi_session::SessionStoreError::InvalidOperation(ref msg)
                                if msg == &format!("Entry {entry_id} not found") =>
                            {
                                ApiError::new(
                                    StatusCode::NOT_FOUND,
                                    "not_found",
                                    "请求的分支节点不存在",
                                )
                            }
                            pi_session::SessionStoreError::InvalidOperation(msg)
                                if msg.contains("closed") || msg.contains("closing") =>
                            {
                                ApiError::new(
                                    StatusCode::CONFLICT,
                                    "session_closed",
                                    format!("会话已关闭，无法保存节点标记：{msg}"),
                                )
                            }
                            other => ApiError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "session_store_error",
                                format!("保存节点标记失败：{other}"),
                            ),
                        })?;
                    slot.events
                        .publish("session", &json!({ "type": "session_tree" }));
                    Ok(json!({
                        "ok": true,
                        "entryId": entry_id,
                        "label": label_opt,
                    }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "tree/abort" && *method == Method::POST {
        if let Some(slot) = state.pool.get_loaded(id).await {
            slot.session().request_abort();
        }
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "aborted": true }),
            method,
        )));
    }

    if suffix == "compact" && *method == Method::POST {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的压缩提示无效",
            ));
        };
        let instructions = match obj.get("instructions") {
            None => None,
            Some(Value::String(s)) if s.chars().count() <= 20_000 => Some(s.clone()),
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的压缩提示无效",
                ));
            }
        };
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    slot.compact(instructions).await.map_err(ApiError::from)?;
                    state.pool.search.upsert_from_slot(&slot);
                    Ok(json!({
                        "id": id_owned,
                        "compacted": true,
                    }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if let Some(rest_ui) = suffix.strip_prefix("ui/")
        && let Some(request_id) = rest_ui.strip_suffix("/response")
        && *method == Method::POST
    {
        if !is_valid_session_id_key(request_id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "提问 ID 无效",
            ));
        }
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "回答格式无效",
            ));
        };
        if obj.len() != 1 || !obj.contains_key("value") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "回答格式无效",
            ));
        }
        let val = obj.get("value").cloned().unwrap_or(Value::Null);
        let id_owned = id.to_owned();
        let req_id_owned = request_id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    slot.ui
                        .respond(&req_id_owned, &val)
                        .map_err(|err| match err {
                            UiRespondError::Expired(msg) => {
                                ApiError::new(StatusCode::CONFLICT, "conflict", msg)
                            }
                            UiRespondError::InvalidInput(msg) => {
                                ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", msg)
                            }
                        })?;
                    Ok(json!({ "answered": true }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "events" && *method == Method::GET {
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        let _admission = state
            .mode
            .admit_events(caller, false)
            .await
            .map_err(ApiError::from)?;
        let last_event_id = headers.get("last-event-id").and_then(|v| v.to_str().ok());
        let sse_body = slot
            .events
            .subscribe_single(caller, last_event_id, conn_cancel, None);
        return Ok(Some(sse_response(sse_body)));
    }

    if suffix == "open" && *method == Method::POST {
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &Value::Null,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    Ok(json!({
                        "id": slot.id,
                        "running": slot.session().is_streaming(),
                    }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "close" && *method == Method::POST {
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &Value::Null,
                headers,
                id,
                || async move { Ok(json!({ "closed": true })) },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if let Some(msg_id) = suffix.strip_prefix("messages/")
        && (*method == Method::GET || *method == Method::HEAD)
    {
        if !is_valid_session_id_key(msg_id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "消息 ID 无效",
            ));
        }
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        let snap = slot.inbox.snapshot().await.map_err(ApiError::from)?;
        let found = snap.items.into_iter().find(|item| item.id == msg_id);
        let out = browser_json_value(&json!({ "item": found }));
        return Ok(Some(json_response(StatusCode::OK, &out, method)));
    }

    if suffix == "messages" && *method == Method::POST {
        let body = read_json_body(raw_body, 17 * 1024 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "消息格式无效",
            ));
        };
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "id" | "text" | "delivery" | "images" | "skill"))
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "消息字段不受支持",
            ));
        }
        let Some(message_id) = obj.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "消息格式无效",
            ));
        };
        let Some(text) = obj.get("text").and_then(Value::as_str).map(str::to_owned) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "消息格式无效",
            ));
        };
        let delivery = match obj.get("delivery").and_then(Value::as_str) {
            Some("queue") => Delivery::Queue,
            Some("steer") => Delivery::Steer,
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "消息格式无效",
                ));
            }
        };
        let skill = match obj.get("skill") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "消息格式无效",
                ));
            }
        };
        let images_val = obj.get("images").cloned().unwrap_or_else(|| json!([]));

        let id_owned = id.to_owned();
        let item = state
            .locks
            .serialize(format!("session:{id_owned}"), || async move {
                let (mode_guard, _activity_lease) = state
                    .mode
                    .admit_write(caller, Some(state.host.kit().activity_gate()))
                    .await
                    .map_err(ApiError::from)?
                    .into_parts();
                drop(mode_guard);
                state
                    .pool
                    .refresh_services()
                    .await
                    .map_err(ApiError::from)?;
                let slot = state
                    .pool
                    .open_saved(&id_owned)
                    .await
                    .map_err(ApiError::from)?;
                let current_model = slot.session().model();
                require_model_credentials(
                    state.host.auth().runtime(),
                    &state.pool.invalid_auth,
                    &current_model.provider,
                    &current_model.id,
                )
                .await
                .map_err(ApiError::from)?;
                // Preparation can outlast the caller's channel. Keep admission through the
                // durable inbox write, which serves as the acceptance point for this route.
                let _acceptance = state.mode.admit_write(caller, None).await?;
                slot.inbox
                    .accept_with_raw_images(&message_id, &text, delivery, &images_val, skill)
                    .await
                    .map_err(ApiError::from)
            })
            .await?;

        cst_collect::emit_collected!(
            state.host.collection_hub(),
            cst_collect::EventDomain::Server,
            cst_collect::SeverityLevel::Info,
            "inbox.state_changed",
            format!("会话收件箱接收消息：{:?}", item.status) => |d| d
                .with_session_id(Some(id.to_owned()))
                .with_http_request_id(crate::routes::current_http_request_id())
                .with_attributes(cst_collect::CollectedPayload::server(
                    cst_collect::ServerAttributes {
                        inbox_item_id: Some(item.id.clone()),
                        inbox_status: Some(format!("{:?}", item.status).to_ascii_lowercase()),
                        ..Default::default()
                    },
                ))
        );
        state.pool.global_events.publish(
            "state",
            &json!({
                "type": "sessions_changed",
                "sessionId": id,
            }),
        );
        return Ok(Some(json_response(
            StatusCode::ACCEPTED,
            &json!({ "item": item }),
            method,
        )));
    }

    if let Some(att_id) = suffix.strip_prefix("attachments/")
        && (*method == Method::GET || *method == Method::HEAD)
    {
        if !is_valid_sha256_hex(att_id) {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "图片不存在",
            ));
        }
        let slot = state.pool.open_saved(id).await.map_err(ApiError::from)?;
        let snap = slot.inbox.snapshot().await.map_err(ApiError::from)?;
        let Some(img_ref) = snap
            .items
            .into_iter()
            .flat_map(|item| item.images)
            .find(|img| img.id == att_id)
        else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "图片不存在",
            ));
        };
        let bytes = state
            .pool
            .images
            .read(id, &img_ref.id)
            .await
            .map_err(ApiError::from)?;
        let len = bytes.len();
        let body_bytes = if *method == Method::HEAD {
            Bytes::new()
        } else {
            Bytes::from(bytes)
        };
        return Ok(Some(bytes_response(
            StatusCode::OK,
            &img_ref.mime_type,
            "no-store",
            len,
            body_bytes,
        )));
    }

    if suffix == "abort" && *method == Method::POST {
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &Value::Null,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    slot.inbox.pause().await.map_err(ApiError::from)?;
                    slot.session().abort().await;
                    Ok(json!({ "paused": true }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if suffix == "queue/order" && *method == Method::PUT {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "队列排序格式无效",
            ));
        };
        let Some(version) = obj.get("version").and_then(Value::as_u64) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "队列排序格式无效",
            ));
        };
        let Some(ids_arr) = obj.get("ids").and_then(Value::as_array) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "队列排序格式无效",
            ));
        };
        let mut ids = Vec::with_capacity(ids_arr.len());
        for v in ids_arr {
            let Some(s) = v.as_str() else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "队列排序格式无效",
                ));
            };
            ids.push(s.to_owned());
        }
        let id_owned = id.to_owned();
        let result = state
            .write_once_for_session(
                caller,
                method.as_str(),
                pathname,
                &body,
                headers,
                id,
                || async move {
                    let slot = state
                        .pool
                        .open_saved(&id_owned)
                        .await
                        .map_err(ApiError::from)?;
                    let queue = slot
                        .inbox
                        .reorder(&ids, version)
                        .await
                        .map_err(ApiError::from)?;
                    Ok(json!({ "queue": queue }))
                },
            )
            .await?;
        return Ok(Some(json_response(StatusCode::OK, &result, method)));
    }

    if let Some(rest_queue) = suffix.strip_prefix("queue/") {
        let (item_id, action_opt) = match rest_queue.split_once('/') {
            Some((iid, act)) => (iid, Some(act)),
            None => (rest_queue, None),
        };
        if !is_valid_session_id_key(item_id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "队列条目 ID 无效",
            ));
        }
        if matches!(*method, Method::PATCH | Method::DELETE | Method::POST) {
            let body = read_json_body(raw_body, 128 * 1024)?;
            let Some(obj) = body.as_object() else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "缺少队列版本",
                ));
            };
            let Some(version) = obj.get("version").and_then(Value::as_u64) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "缺少队列版本",
                ));
            };
            let edit = match (method.clone(), action_opt) {
                (Method::DELETE, None) => QueueEdit {
                    remove: true,
                    ..Default::default()
                },
                (Method::POST, Some("retry")) => QueueEdit {
                    retry: true,
                    ..Default::default()
                },
                (Method::POST, Some("steer")) => QueueEdit {
                    delivery: Some(Delivery::Steer),
                    ..Default::default()
                },
                (Method::PATCH, None) => {
                    let Some(text) = obj.get("text").and_then(Value::as_str).map(str::to_owned)
                    else {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            "操作无效",
                        ));
                    };
                    QueueEdit {
                        text: Some(text),
                        ..Default::default()
                    }
                }
                _ => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "操作无效",
                    ));
                }
            };

            let id_owned = id.to_owned();
            let item_id_owned = item_id.to_owned();
            let result = state
                .write_once_for_session(
                    caller,
                    method.as_str(),
                    pathname,
                    &body,
                    headers,
                    id,
                    || async move {
                        let slot = state
                            .pool
                            .open_saved(&id_owned)
                            .await
                            .map_err(ApiError::from)?;
                        let queue = slot
                            .inbox
                            .change(&item_id_owned, version, edit)
                            .await
                            .map_err(ApiError::from)?;
                        Ok(json!({ "queue": queue }))
                    },
                )
                .await?;
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
    }

    Ok(None)
}

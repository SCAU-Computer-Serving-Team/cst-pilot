use http::{Method, Response, StatusCode};
use serde_json::{Value, json};

use crate::mode::{CallerIdentity, ChannelMode};
use crate::routes::{ApiError, SseOrBytesBody, json_response, read_json_body};
use crate::state::ServerState;

fn state_commands(kit: &cst_kit::Kit) -> Vec<String> {
    let mut skills: Vec<&str> = kit.enabled_skill_names().collect();
    skills.sort_unstable();
    let mut commands = vec![
        "/shell".to_owned(),
        "/compact".to_owned(),
        "/fork".to_owned(),
        "/tree".to_owned(),
    ];
    commands.extend(skills.into_iter().map(|skill| format!("/skill:{skill}")));
    commands
}

pub async fn handle_lifecycle_route(
    state: &ServerState,
    caller: CallerIdentity,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    raw_body: &[u8],
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if pathname == "/api/health" && (*method == Method::GET || *method == Method::HEAD) {
        let runbook_exec_available = state.is_runbook_exec_available();
        let machine_fingerprint = cst_kit::runbook::exec::current_machine_fingerprint();
        let active_shells = state.pwsh_shells.active_count();
        let pwsh_capabilities = state.pwsh_capabilities();
        let payload = match caller {
            CallerIdentity::App => json!({
                "connected": true,
                "stopping": state.mode.is_stopping(),
                "pid": std::process::id(),
                "processCreated": state.process_created(),
                "kitRoot": state.kit_root().to_string_lossy(),
                "dataDir": state.host.kit().layout().display_data_dir().to_string_lossy(),
                "version": state.kit_version(),
                "elevated": state.is_elevated(),
                "runbookExecAvailable": runbook_exec_available,
                "activeShells": active_shells,
                "pwshCapabilities": pwsh_capabilities,
                "machineFingerprint": machine_fingerprint,
            }),
            CallerIdentity::Web { .. } => json!({
                "connected": true,
                "stopping": state.mode.is_stopping(),
                "elevated": state.is_elevated(),
                "runbookExecAvailable": runbook_exec_available,
                "activeShells": active_shells,
                "pwshCapabilities": pwsh_capabilities,
                "machineFingerprint": machine_fingerprint,
            }),
        };
        return Ok(Some(json_response(StatusCode::OK, &payload, method)));
    }

    if pathname == "/api/state" && (*method == Method::GET || *method == Method::HEAD) {
        let mode_snap = state.mode.mode_snapshot().await;
        let is_browser_in_app_mode = matches!(caller, CallerIdentity::Web { .. })
            && mode_snap.mode == ChannelMode::AppActive;
        let (sessions_json, stage) = if is_browser_in_app_mode {
            (json!([]), "app_active")
        } else {
            let rows = state.pool.list().await.map_err(ApiError::from)?;
            (serde_json::to_value(rows).unwrap_or(json!([])), "ready")
        };
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "version": state.kit_version(),
                "sessions": sessions_json,
                "stage": stage,
                "channelMode": mode_snap.mode.as_str(),
                "desktopAttached": !state.mode.is_standalone_web(),
                "multiplexStream": true,
                "connected": true,
                "elevated": state.is_elevated(),
                "runbookExecAvailable": state.is_runbook_exec_available(),
                "activeShells": state.pwsh_shells.active_count(),
                "pwshCapabilities": state.pwsh_capabilities(),
                "commands": state_commands(state.host.kit()),
            }),
            method,
        )));
    }

    if pathname == "/api/lifecycle" && (*method == Method::GET || *method == Method::HEAD) {
        let stopping = state.mode.is_stopping();
        let sessions = state.pool.lifecycle_snapshot(stopping).await;
        let active_exports = state.exports.active_count();
        let active_runbook_runs: usize = sessions.iter().map(|s| s.active_runbook_runs).sum();
        let active_shells = state.pwsh_shells.active_count();
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "stopping": stopping,
                "version": state.kit_version(),
                "activeExports": active_exports,
                "activeRunbookRuns": active_runbook_runs,
                "activeShells": active_shells,
                "sessions": sessions,
            }),
            method,
        )));
    }

    if pathname == "/api/pwsh/shell" && *method == Method::POST {
        if query.is_some_and(|q| !q.is_empty()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "内置 PowerShell 终端入口不接受查询参数",
            ));
        }
        if !raw_body.iter().all(|b| b.is_ascii_whitespace()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "内置 PowerShell 终端入口不接受请求体参数",
            ));
        }
        let _admission = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await?;
        let launched = state
            .pwsh_shells
            .launch(state.kit_root(), state.is_elevated())
            .map_err(|(status, code, msg)| ApiError::new(status, code, msg))?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "pid": launched.pid,
                "activeShells": launched.active_shells,
                "elevated": launched.elevated,
            }),
            method,
        )));
    }

    if pathname == "/api/pwsh/shell/close-all" && *method == Method::POST {
        if query.is_some_and(|q| !q.is_empty()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "关闭内置终端入口不接受查询参数",
            ));
        }
        if !raw_body.iter().all(|b| b.is_ascii_whitespace()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "关闭内置终端入口不接受请求体参数",
            ));
        }
        let _admission = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await?;
        let closed = state.pwsh_shells.close_all();
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "closed": closed,
                "activeShells": state.pwsh_shells.active_count(),
            }),
            method,
        )));
    }

    if pathname == "/api/lifecycle/telemetry" && *method == Method::POST {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let reason = body.get("reason").and_then(Value::as_str).unwrap_or("");
        if !matches!(reason, "pagehide" | "pageshow" | "online") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_hint",
                "无效的遥测提示",
            ));
        }
        if !state.mode.is_stopping()
            && let Some(telemetry) = state.host.telemetry()
        {
            telemetry.hint();
        }
        return Ok(Some(json_response(
            StatusCode::ACCEPTED,
            &json!({ "accepted": true }),
            method,
        )));
    }

    if pathname == "/api/lifecycle/return-desktop" && *method == Method::POST {
        if state.mode.is_standalone_web() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "standalone_web",
                "当前为独立网页模式，没有可返回的桌面端窗口",
            ));
        }
        crate::routes::app::switch_to_app_active(state).await?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "mode": "app_active",
                "returned": true,
            }),
            method,
        )));
    }

    if pathname == "/api/lifecycle/exit" && *method == Method::POST {
        if matches!(caller, CallerIdentity::Web { .. }) && !state.mode.is_standalone_web() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "desktop_attached",
                "当前网页端由桌面端托管，请返回桌面端后再退出程序",
            ));
        }
        let body = read_json_body(raw_body, 128 * 1024)?;
        if body.get("confirm").and_then(Value::as_str) != Some("stop") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求须明确确认停止任务",
            ));
        }
        state.execute_shutdown().await?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "exited": true }),
            method,
        )));
    }

    if state.mode.is_stopping() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "stopping",
            "程序正在退出，请勿继续提交操作",
        ));
    }

    Ok(None)
}

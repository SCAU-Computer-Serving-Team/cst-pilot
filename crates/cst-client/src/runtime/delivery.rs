use std::sync::Arc;

use serde_json::Value;
use tokio::sync::watch;

use crate::error::ClientError;
use crate::outbox::OutboxItem;
use crate::workspace::{ComposerDraft, DraftKey};

use super::{ReconcileReport, SendSubmissionOutcome, SharedClientCore, bump_revision};

pub(super) fn release_staged(core: &SharedClientCore, item: &OutboxItem) {
    let ids: std::collections::HashSet<_> = item
        .images
        .iter()
        .filter_map(|i| i.capture_id().map(str::to_owned))
        .collect();
    if ids.is_empty() {
        return;
    }
    let http = core.http.clone();
    core.rt_handle.spawn(async move {
        for id in ids {
            for attempt in 0..3 {
                if http.delete_staged_capture(&id).await.is_ok() {
                    break;
                }
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            }
        }
    });
}

// A queue snapshot, SSE receipt and HTTP response may race. Only the one
// removing the live item takes responsibility for the staged files.
pub(super) fn receipt_may_start_turn(item: &Value) -> bool {
    matches!(
        item.get("status").and_then(Value::as_str),
        Some("pending" | "delivering")
    ) && item.get("uncertain").and_then(Value::as_bool) != Some(true)
}

pub(super) fn accept(core: &SharedClientCore, sid: &str, id: &str, may_start: bool) -> bool {
    let running_or_paused = core
        .snapshot
        .lock()
        .expect("snapshot lock")
        .loaded_sessions
        .get(sid)
        .is_some_and(|snap| {
            snap.running
                || snap
                    .queue
                    .as_ref()
                    .and_then(|queue| queue.get("paused"))
                    .and_then(Value::as_bool)
                    == Some(true)
        });
    let removed = {
        let mut outbox = core.outbox.lock().expect("outbox lock");
        let item = outbox.remove_item(sid, id);
        if let Some(ref accepted) = item
            && accepted.state.is_in_flight()
            && may_start
            && !running_or_paused
        {
            outbox.record_accepted_turn_start(sid, accepted.attempt_started_ms);
        }
        item
    };
    if let Some(item) = removed {
        release_staged(core, &item);
        true
    } else {
        false
    }
}

fn build_message_post_body(item: &OutboxItem) -> Value {
    let mut msg_body = serde_json::Map::new();
    msg_body.insert("id".into(), Value::String(item.client_message_id.clone()));
    msg_body.insert("text".into(), Value::String(item.text.clone()));
    msg_body.insert(
        "delivery".into(),
        Value::String(item.send_mode.as_api_delivery().to_owned()),
    );
    if let Some(ref skill) = item.skill {
        msg_body.insert("skill".into(), Value::String(skill.clone()));
    }
    if !item.images.is_empty() {
        let imgs: Vec<Value> = item.images.iter().map(|h| h.to_base64_payload()).collect();
        msg_body.insert("images".into(), Value::Array(imgs));
    }
    Value::Object(msg_body)
}

pub(super) async fn execute_send_draft(
    core: &Arc<SharedClientCore>,
    revision_tx: &watch::Sender<u64>,
    target: DraftKey,
    draft: &ComposerDraft,
    previous: Option<watch::Receiver<()>>,
    preserve_workspace_draft: bool,
    activation_generation: u64,
) -> Result<SendSubmissionOutcome, ClientError> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let initial_session_id = match &target {
        DraftKey::Session(sid) => Some(sid.clone()),
        DraftKey::NewSession => None,
    };
    let item = OutboxItem::from_draft(initial_session_id.clone(), draft, now_ms)?;
    let client_message_id = item.client_message_id.clone();

    let (session_id, bound_item, _created_tail) = match initial_session_id {
        Some(sid) => {
            core.outbox
                .lock()
                .expect("outbox lock")
                .enqueue_session(&sid, item.clone());
            bump_revision(core, revision_tx);
            if let Some(mut previous) = previous {
                let _ = previous.changed().await;
            }
            if core
                .outbox
                .lock()
                .expect("outbox lock")
                .is_session_paused(&sid)
            {
                return Err(ClientError::StorageFull(
                    "本机磁盘空间已满，当前会话后续消息已暂停发送。".into(),
                ));
            }
            (sid, item, None)
        }
        None => {
            let req_key = item
                .creation_request_key
                .clone()
                .expect("home item has creation_request_key");
            let queued = core
                .outbox
                .lock()
                .expect("outbox lock")
                .enqueue_home(item.clone());
            if let Err(err) = queued {
                let _ = core
                    .workspace
                    .lock()
                    .expect("workspace lock")
                    .restore_draft_if_empty(DraftKey::NewSession, draft.clone());
                return Err(err);
            }
            bump_revision(core, revision_tx);

            match core
                .http
                .create_session(
                    &req_key,
                    draft.selected_provider.as_deref(),
                    draft.selected_model_id.as_deref(),
                    draft.selected_thinking_level.as_deref(),
                )
                .await
            {
                Ok(created_sid) => {
                    // Register a send-chain tail BEFORE switching `active_session` so a rapid
                    // follow-up send in the new session waits for this first POST `/messages`.
                    let (tail_tx, prev_tail) = core.enqueue_send_tail(&created_sid);
                    if let Some(mut prev) = prev_tail {
                        let _ = prev.changed().await;
                    }
                    let bound = core
                        .outbox
                        .lock()
                        .expect("outbox lock")
                        .bind_home_to_session(&created_sid)
                        .unwrap_or(item);
                    {
                        let mut ws = core.workspace.lock().expect("workspace lock");
                        if ws.active_session_id().is_none()
                            && ws.activation_generation() == activation_generation
                            && !ws
                                .draft(&DraftKey::NewSession)
                                .is_some_and(ComposerDraft::has_unsent_content)
                        {
                            ws.set_active_session(Some(created_sid.clone()));
                        }
                    }
                    bump_revision(core, revision_tx);
                    (created_sid, bound, Some(tail_tx))
                }
                Err(err) if err.is_disconnected() => {
                    core.outbox
                        .lock()
                        .expect("outbox lock")
                        .mark_home_uncertain(err.to_string());
                    if let Some(hub) = core.http.collection_hub() {
                        cst_collect::emit_collected!(
                            hub,
                            cst_collect::EventDomain::Client,
                            cst_collect::SeverityLevel::Warn,
                            "client.outbox_receipt",
                            "新建会话请求断连，发件箱进入待核验态" => |d| d.with_attributes(
                                cst_collect::CollectedPayload::client(cst_collect::ClientAttributes {
                                    receipt_status: Some("uncertain".to_owned()),
                                    ..Default::default()
                                })
                            )
                        );
                    }
                    bump_revision(core, revision_tx);
                    return Err(err);
                }
                Err(err) => {
                    // Restore to NewSession composer ONLY if the user hasn't started typing new content;
                    // otherwise retain the failed item in `home_pending` so neither draft is lost!
                    let restored = core
                        .workspace
                        .lock()
                        .expect("workspace lock")
                        .restore_draft_if_empty(DraftKey::NewSession, draft.clone());
                    {
                        let mut ob = core.outbox.lock().expect("outbox lock");
                        if restored {
                            ob.clear_home();
                        } else {
                            ob.mark_home_failed(&err);
                        }
                    }
                    if let Some(hub) = core.http.collection_hub() {
                        cst_collect::emit_collected!(
                            hub,
                            cst_collect::EventDomain::Client,
                            cst_collect::SeverityLevel::Error,
                            "client.outbox_receipt",
                            "新建会话请求失败" => |d| d
                                .with_attributes(cst_collect::CollectedPayload::client(
                                    cst_collect::ClientAttributes {
                                        receipt_status: Some("failed".to_owned()),
                                        ..Default::default()
                                    },
                                ))
                                .with_error(cst_collect::ErrorDetail::new(
                                    "outbox_create_failed",
                                    err.to_string(),
                                ))
                        );
                    }
                    bump_revision(core, revision_tx);
                    return Err(err);
                }
            }
        }
    };

    let msg_body = build_message_post_body(&bound_item);
    match core
        .http
        .post_session_message(&session_id, &client_message_id, &msg_body)
        .await
    {
        Ok(receipt) => {
            let may_start = receipt.get("item").is_some_and(receipt_may_start_turn);
            accept(core, &session_id, &client_message_id, may_start);
            if let Some(hub) = core.http.collection_hub() {
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Client,
                    cst_collect::SeverityLevel::Info,
                    "client.outbox_receipt",
                    "发件箱消息已由服务端签收" => |d| d
                        .with_session_id(Some(session_id.clone()))
                        .with_attributes(cst_collect::CollectedPayload::client(
                            cst_collect::ClientAttributes {
                                receipt_status: Some("accepted".to_owned()),
                                ..Default::default()
                            },
                        ))
                );
            }
            bump_revision(core, revision_tx);
            Ok(SendSubmissionOutcome {
                session_id,
                client_message_id,
            })
        }
        Err(err) => {
            if err.is_credentials_required() && !preserve_workspace_draft {
                let target_for_restore = match &target {
                    DraftKey::NewSession => DraftKey::Session(session_id.clone()),
                    other => other.clone(),
                };
                let restored = core
                    .workspace
                    .lock()
                    .expect("workspace lock")
                    .restore_draft_if_empty(target_for_restore, draft.clone());
                let mut ob = core.outbox.lock().expect("outbox lock");
                if restored {
                    ob.remove_item(&session_id, &client_message_id);
                } else {
                    ob.mark_session_error(&session_id, &client_message_id, &err);
                }
            } else {
                core.outbox.lock().expect("outbox lock").mark_session_error(
                    &session_id,
                    &client_message_id,
                    &err,
                );
            }
            if let Some(hub) = core.http.collection_hub() {
                let status = if err.is_disconnected() {
                    "uncertain"
                } else {
                    "failed"
                };
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Client,
                    cst_collect::SeverityLevel::Warn,
                    "client.outbox_receipt",
                    format!("发件箱消息投递未确认：{status}") => |d| d
                        .with_session_id(Some(session_id.clone()))
                        .with_attributes(cst_collect::CollectedPayload::client(
                            cst_collect::ClientAttributes {
                                receipt_status: Some(status.to_owned()),
                                ..Default::default()
                            },
                        ))
                        .with_error(cst_collect::ErrorDetail::new(
                            "outbox_delivery_error",
                            err.to_string(),
                        ))
                );
            }
            bump_revision(core, revision_tx);
            Err(err)
        }
    }
}

pub(super) async fn execute_retry_outbox(
    core: &Arc<SharedClientCore>,
    revision_tx: &watch::Sender<u64>,
    session_id: Option<String>,
    client_message_id: &str,
    previous: Option<watch::Receiver<()>>,
    activation_generation: u64,
) -> Result<SendSubmissionOutcome, ClientError> {
    let (target_sid, item, check_receipt_first, _created_tail) = match session_id {
        None => {
            let (home_item, was_uncertain) = core
                .outbox
                .lock()
                .expect("outbox lock")
                .prepare_home_retry(client_message_id)?;
            bump_revision(core, revision_tx);
            let req_key = home_item
                .creation_request_key
                .clone()
                .expect("home retry has request_key");

            let created_sid = if was_uncertain {
                match core.http.check_session_creation(&req_key).await {
                    Ok((status, Some(sid))) if status == "done" => {
                        if let Some(hub) = core.http.collection_hub() {
                            cst_collect::emit_collected!(
                                hub,
                                cst_collect::EventDomain::Client,
                                cst_collect::SeverityLevel::Info,
                                "client.outbox_receipt",
                                "重投前核验发现会话已在服务端创建完成" => |d| d
                                    .with_session_id(Some(sid.clone()))
                                    .with_attributes(cst_collect::CollectedPayload::client(
                                        cst_collect::ClientAttributes {
                                            receipt_status: Some("reconciled".to_owned()),
                                            ..Default::default()
                                        },
                                    ))
                            );
                        }
                        Some(sid)
                    }
                    Ok((status, _)) if status == "started" => {
                        core.outbox
                            .lock()
                            .expect("outbox lock")
                            .mark_home_uncertain("会话仍在创建中，请稍后重试。".into());
                        bump_revision(core, revision_tx);
                        return Err(ClientError::Conflict {
                            code: "session_creation_in_progress".into(),
                            message: "会话仍在创建中，请稍后重试。".into(),
                        });
                    }
                    Ok(_) => None,
                    Err(err) => {
                        if err.is_disconnected() {
                            core.outbox
                                .lock()
                                .expect("outbox lock")
                                .mark_home_uncertain(err.to_string());
                        } else {
                            core.outbox
                                .lock()
                                .expect("outbox lock")
                                .mark_home_failed(&err);
                        }
                        bump_revision(core, revision_tx);
                        return Err(err);
                    }
                }
            } else {
                None
            };

            let sid = match created_sid {
                Some(sid) => sid,
                None => match core
                    .http
                    .create_session(
                        &req_key,
                        home_item.provider.as_deref(),
                        home_item.model_id.as_deref(),
                        home_item.thinking_level.as_deref(),
                    )
                    .await
                {
                    Ok(sid) => sid,
                    Err(err) if err.is_disconnected() => {
                        core.outbox
                            .lock()
                            .expect("outbox lock")
                            .mark_home_uncertain(err.to_string());
                        bump_revision(core, revision_tx);
                        return Err(err);
                    }
                    Err(err) => {
                        core.outbox
                            .lock()
                            .expect("outbox lock")
                            .mark_home_failed(&err);
                        bump_revision(core, revision_tx);
                        return Err(err);
                    }
                },
            };

            let (tail_tx, prev_tail) = core.enqueue_send_tail(&sid);
            if let Some(mut prev) = prev_tail {
                let _ = prev.changed().await;
            }
            let bound = core
                .outbox
                .lock()
                .expect("outbox lock")
                .bind_home_to_session(&sid)
                .unwrap_or(home_item);
            {
                let mut ws = core.workspace.lock().expect("workspace lock");
                if ws.active_session_id().is_none()
                    && ws.activation_generation() == activation_generation
                    && !ws
                        .draft(&DraftKey::NewSession)
                        .is_some_and(ComposerDraft::has_unsent_content)
                {
                    ws.set_active_session(Some(sid.clone()));
                }
            }
            bump_revision(core, revision_tx);
            (sid, bound, was_uncertain, Some(tail_tx))
        }
        Some(sid) => {
            let (sess_item, was_uncertain) = core
                .outbox
                .lock()
                .expect("outbox lock")
                .prepare_session_retry(&sid, client_message_id)?;
            bump_revision(core, revision_tx);
            if let Some(mut previous) = previous {
                let _ = previous.changed().await;
            }
            (sid, sess_item, was_uncertain, None)
        }
    };

    if check_receipt_first
        && let Ok(Some(receipt)) = core
            .http
            .check_message_receipt(&target_sid, &item.client_message_id)
            .await
    {
        accept(
            core,
            &target_sid,
            &item.client_message_id,
            receipt_may_start_turn(&receipt),
        );
        bump_revision(core, revision_tx);
        return Ok(SendSubmissionOutcome {
            session_id: target_sid,
            client_message_id: item.client_message_id,
        });
    }

    let msg_body = build_message_post_body(&item);
    match core
        .http
        .post_session_message(&target_sid, &item.client_message_id, &msg_body)
        .await
    {
        Ok(receipt) => {
            let may_start = receipt.get("item").is_some_and(receipt_may_start_turn);
            accept(core, &target_sid, &item.client_message_id, may_start);
            bump_revision(core, revision_tx);
            Ok(SendSubmissionOutcome {
                session_id: target_sid,
                client_message_id: item.client_message_id,
            })
        }
        Err(err) => {
            core.outbox.lock().expect("outbox lock").mark_session_error(
                &target_sid,
                &item.client_message_id,
                &err,
            );
            bump_revision(core, revision_tx);
            Err(err)
        }
    }
}

/// Read-only receipt reconciliation after a disconnect (`GET /api/sessions/creation/<key>`
/// and `GET /api/sessions/<id>/messages/<msgId>`). Never auto-resends unaccepted payloads!
pub(super) async fn reconcile_uncertain_items(
    core: &Arc<SharedClientCore>,
) -> Result<ReconcileReport, ClientError> {
    let items = core.outbox.lock().expect("outbox lock").uncertain_items();
    let mut report = ReconcileReport::default();
    let mut first_error: Option<ClientError> = None;

    for (maybe_sid, item) in items {
        match maybe_sid {
            None => {
                if let Some(req_key) = &item.creation_request_key {
                    let (status, created_sid) =
                        match core.http.check_session_creation(req_key).await {
                            Ok(res) => res,
                            Err(err) => {
                                if first_error.is_none() {
                                    first_error = Some(err);
                                }
                                continue;
                            }
                        };
                    if status == "done"
                        && let Some(sid) = created_sid
                    {
                        let already_accepted = match core
                            .http
                            .check_message_receipt(&sid, &item.client_message_id)
                            .await
                        {
                            Ok(found) => found.is_some(),
                            Err(err @ ClientError::NotFound { .. }) => {
                                let applied = core
                                    .outbox
                                    .lock()
                                    .expect("outbox lock")
                                    .reconcile_home_bound(&item, &sid, false, &err);
                                if applied {
                                    report.resolved_count += 1;
                                }
                                continue;
                            }
                            Err(err) => {
                                if first_error.is_none() {
                                    first_error = Some(err);
                                }
                                continue;
                            }
                        };
                        let not_delivered = ClientError::NotFound {
                            code: "message_not_delivered".into(),
                            message: "会话已创建，首条消息未送达，请点击重试。".into(),
                        };
                        let applied = core
                            .outbox
                            .lock()
                            .expect("outbox lock")
                            .reconcile_home_bound(&item, &sid, already_accepted, &not_delivered);
                        if applied {
                            if already_accepted {
                                release_staged(core, &item);
                            }
                            // Background receipt checks update the outbox, never navigation.
                            report.recovered_home_session_id = Some(sid);
                            report.resolved_count += 1;
                        }
                    } else if status == "missing" {
                        let not_created = ClientError::NotFound {
                            code: "session_not_created".into(),
                            message: "连接中断前会话尚未创建，可重试或移除。".into(),
                        };
                        // Hold both locks through the attempt check and the draft transfer.
                        // Match edit_outbox_item's workspace -> outbox order.
                        let mut workspace = core.workspace.lock().expect("workspace lock");
                        let mut outbox = core.outbox.lock().expect("outbox lock");
                        if outbox.is_home_uncertain(&item) {
                            let restored = workspace.restore_draft_if_empty(
                                DraftKey::NewSession,
                                item.to_composer_draft(),
                            );
                            outbox.reconcile_home_missing(&item, restored, &not_created);
                            report.restored_home_draft |= restored;
                            report.resolved_count += 1;
                        }
                    }
                }
            }
            Some(sid) => match core
                .http
                .check_message_receipt(&sid, &item.client_message_id)
                .await
            {
                Ok(Some(_server_item)) => {
                    if core
                        .outbox
                        .lock()
                        .expect("outbox lock")
                        .reconcile_session_uncertain(&sid, &item, true, None)
                    {
                        release_staged(core, &item);
                        report.resolved_count += 1;
                    }
                }
                Ok(None) => {
                    let not_received = ClientError::NotFound {
                        code: "message_not_received".into(),
                        message: "网络中断前服务端未收到该消息，可手动重试或编辑。".into(),
                    };
                    if core
                        .outbox
                        .lock()
                        .expect("outbox lock")
                        .reconcile_session_uncertain(&sid, &item, false, Some(&not_received))
                    {
                        report.resolved_count += 1;
                    }
                }
                Err(err @ ClientError::NotFound { .. }) => {
                    if core
                        .outbox
                        .lock()
                        .expect("outbox lock")
                        .reconcile_session_uncertain(&sid, &item, false, Some(&err))
                    {
                        report.resolved_count += 1;
                    }
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            },
        }
    }

    if report.resolved_count > 0 {
        Ok(report)
    } else if let Some(err) = first_error {
        Err(err)
    } else {
        Ok(report)
    }
}

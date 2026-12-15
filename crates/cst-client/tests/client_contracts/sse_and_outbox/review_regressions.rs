use super::controlled_http::{RawReply, spawn_controlled_server};
use cst_client::{
    ClientHandle, ComposerDraft, DesktopSettingsPatchDto, OutboxItemState, ThemeModeDto,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::{Notify, mpsc};

use super::*;

fn client(port: u16, fixture: &TempKit) -> ClientHandle {
    let process = ProcessIdentity::current().unwrap();
    CstClient::from_verified_endpoint(
        &tokio::runtime::Handle::current(),
        VerifiedServerEndpoint {
            kit_root: fixture.0.clone(),
            pid: process.pid,
            process_created: process.created,
            port,
            version: "v0.9.5".into(),
            http: AppHttpClient::new(port, "test-token").unwrap(),
            spawned_by_client: false,
        },
        None,
    )
    .unwrap()
}

fn ok(body: serde_json::Value) -> RawReply {
    RawReply::Json { status: 200, body }
}

async fn wait_for(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

fn sse(frame: &str, held: &std::sync::Mutex<Vec<mpsc::UnboundedSender<String>>>) -> RawReply {
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(frame.into()).unwrap();
    held.lock().unwrap().push(tx);
    RawReply::SseStream(rx)
}

#[tokio::test]
async fn first_sse_repairs_a_failed_state_read_from_before_subscription() {
    let fixture = server_fixture();
    let first_state = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let streams = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (port, _) = spawn_controlled_server(move |req| {
        let (first_state, calls, streams) = (first_state.clone(), calls.clone(), streams.clone());
        async move {
            match req.target.as_str() {
                "/api/app/events" => {
                    first_state.notified().await;
                    sse("event: heartbeat\ndata: {}\n\n", &streams)
                }
                "/api/state" if calls.fetch_add(1, Ordering::SeqCst) == 0 => {
                    first_state.notify_one();
                    RawReply::Json { status: 500, body: json!({"error":{"code":"startup","message":"state unavailable"}}) }
                }
                "/api/state" => ok(json!({"channelMode":"web_active", "sessions":[{"id":"s1", "title":"from post-SSE state"}]})),
                _ => ok(json!({})),
            }
        }
    }).await;
    let handle = client(port, &fixture);
    wait_for(|| {
        let state = handle.snapshot();
        state.connected
            && state.channel_mode == ChannelModeDto::WebActive
            && state.sessions.iter().any(|s| s.id == "s1")
    })
    .await;
    handle.stop();
}

#[tokio::test]
async fn both_web_return_paths_resubscribe_and_reload_the_active_session() {
    for explicit_close in [false, true] {
        let fixture = server_fixture();
        let web_active = Arc::new(AtomicBool::new(false));
        let edited_in_web = Arc::new(AtomicBool::new(false));
        let subscriptions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app_streams = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mux_streams = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (port, _) = spawn_controlled_server({
            let (web_active, edited_in_web) = (web_active.clone(), edited_in_web.clone());
            let (subscriptions, app_streams) = (subscriptions.clone(), app_streams.clone());
            move |req| {
                let (web_active, edited_in_web) = (web_active.clone(), edited_in_web.clone());
                let (subscriptions, app_streams) = (subscriptions.clone(), app_streams.clone());
                let mux_streams = mux_streams.clone();
                async move {
                    match (req.method.as_str(), req.target.as_str()) {
                        ("GET", "/api/app/events") => sse("event: heartbeat\ndata: {}\n\n", &app_streams),
                        ("GET", p) if p.starts_with("/api/events/stream?") => sse(
                            "event: state\ndata: {\"type\":\"stream_ready\",\"subscribedSessions\":[]}\n\n",
                            &mux_streams,
                        ),
                        ("GET", "/api/state") => ok(json!({
                            "channelMode": if web_active.load(Ordering::SeqCst) {"web_active"} else {"app_active"},
                            "sessions": []
                        })),
                        ("POST", "/api/app/web/close") => {
                            web_active.store(false, Ordering::SeqCst);
                            ok(json!({"mode": "app_active"}))
                        }
                        ("PUT", p) if p.ends_with("/subscriptions") => {
                            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                            subscriptions.lock().unwrap().push((p.to_owned(), body.clone()));
                            ok(json!({"subscribedSessions": body["sessions"]}))
                        }
                        ("GET", "/api/sessions/inactive") => ok(json!({"id": "inactive"})),
                        ("GET", "/api/sessions/active") => {
                            if edited_in_web.load(Ordering::SeqCst) {
                                let requests = subscriptions.lock().unwrap();
                                let (path, sub) = requests.last().expect("subscribe before reload");
                                assert_ne!(requests[0].0, *path, "restore on a fresh multiplex slot");
                                assert_eq!(sub["sessions"], json!(["active"]));
                                assert!(sub["lastEventIds"].as_object().is_none_or(|ids| ids.is_empty()));
                                ok(json!({"id": "active", "leafId": "edited-in-web", "eventCursor": "epoch:2"}))
                            } else {
                                ok(json!({"id": "active", "leafId": "before-web", "eventCursor": "epoch:1"}))
                            }
                        }
                        _ => ok(json!({})),
                    }
                }
            }
        }).await;
        let handle = client(port, &fixture);
        wait_for(|| handle.snapshot().connected).await;
        handle
            .activate_session(Some("inactive".into()))
            .await
            .unwrap()
            .unwrap();
        handle
            .activate_session(Some("active".into()))
            .await
            .unwrap()
            .unwrap();
        assert!(handle.snapshot().loaded_sessions.contains_key("inactive"));
        assert_eq!(
            handle.snapshot().loaded_sessions["active"]
                .leaf_id
                .as_deref(),
            Some("before-web")
        );
        let emit_mode = |mode: &str| {
            app_streams.lock().unwrap().last().unwrap().send(format!(
                "event: state\ndata: {{\"type\":\"channel_mode_changed\",\"mode\":\"{mode}\"}}\n\n",
            )).unwrap();
        };
        web_active.store(true, Ordering::SeqCst);
        emit_mode("web_active");
        wait_for(|| handle.snapshot().channel_mode == ChannelModeDto::WebActive).await;
        edited_in_web.store(true, Ordering::SeqCst);
        if explicit_close {
            handle.close_web().await.unwrap();
        } else {
            web_active.store(false, Ordering::SeqCst);
            emit_mode("app_active");
        }
        wait_for(|| {
            handle
                .snapshot()
                .loaded_sessions
                .get("active")
                .and_then(|session| session.leaf_id.as_deref())
                == Some("edited-in-web")
        })
        .await;
        assert_eq!(handle.snapshot().channel_mode, ChannelModeDto::AppActive);
        assert!(!handle.snapshot().loaded_sessions.contains_key("inactive"));
        handle.stop();
    }
}

#[tokio::test]
async fn desktop_patch_is_serial_and_wins_over_a_read_started_while_saving() {
    let fixture = server_fixture();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let patch_count = Arc::new(AtomicUsize::new(0));
    let reconcile_read = Arc::new(Notify::new());
    let streams = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (port, _) = spawn_controlled_server({
        let (started, release, patch_count, reconcile_read) = (
            started.clone(),
            release.clone(),
            patch_count.clone(),
            reconcile_read.clone(),
        );
        move |req| {
            let (started, release, patch_count, reconcile_read, streams) = (
                started.clone(),
                release.clone(),
                patch_count.clone(),
                reconcile_read.clone(),
                streams.clone(),
            );
            async move {
                match (req.method.as_str(), req.target.as_str()) {
                    ("GET", "/api/app/events") => sse("event: heartbeat\ndata: {}\n\n", &streams),
                    ("GET", "/api/state") => ok(json!({"channelMode":"app_active", "sessions":[]})),
                    ("PATCH", "/api/app/settings") => {
                        if patch_count.fetch_add(1, Ordering::SeqCst) == 0 {
                            started.notify_one();
                            release.notified().await;
                        }
                        ok(serde_json::from_slice(&req.body).unwrap())
                    }
                    ("GET", "/api/app/settings") => {
                        if patch_count.load(Ordering::SeqCst) == 0 {
                            ok(json!({"theme":"light"}))
                        } else {
                            reconcile_read.notify_one();
                            ok(json!({"theme":"dark"}))
                        }
                    }
                    _ => ok(json!({})),
                }
            }
        }
    })
    .await;
    let handle = client(port, &fixture);
    wait_for(|| {
        handle.snapshot().connected
            && handle.snapshot().desktop_settings.theme == ThemeModeDto::Light
    })
    .await;
    // Start the PATCH late enough to overlap the five-second configuration poll.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let h = handle.clone();
    let first = tokio::spawn(async move {
        h.patch_desktop_settings(DesktopSettingsPatchDto {
            theme: Some(ThemeModeDto::Light),
            ..Default::default()
        })
        .await
        .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    let h = handle.clone();
    let second = tokio::spawn(async move {
        h.patch_desktop_settings(DesktopSettingsPatchDto {
            theme: Some(ThemeModeDto::Light),
            ..Default::default()
        })
        .await
        .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(4), reconcile_read.notified())
        .await
        .unwrap();
    let old = handle.query_desktop_settings().await.unwrap();
    assert_eq!(old.value.theme, ThemeModeDto::Dark);
    assert!(!old.applied_to_snapshot);
    assert_eq!(
        handle.snapshot().desktop_settings.theme,
        ThemeModeDto::Light
    );
    assert_eq!(patch_count.load(Ordering::SeqCst), 1);
    release.notify_one();
    assert!(first.await.unwrap().applied_to_snapshot);
    assert!(second.await.unwrap().applied_to_snapshot);
    assert_eq!(
        handle.snapshot().desktop_settings.theme,
        ThemeModeDto::Light
    );
    handle.stop();
}

#[tokio::test]
async fn default_model_receipt_keeps_a_new_model_selection_and_recovered_items_can_be_edited_or_removed()
 {
    let fixture = server_fixture();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (port, _) = spawn_controlled_server({
        let (started, release) = (started.clone(), release.clone());
        move |req| {
            let (started, release) = (started.clone(), release.clone());
            async move {
                if req.target == "/api/models/default" {
                    started.notify_one();
                    release.notified().await;
                }
                ok(json!({"models":[]}))
            }
        }
    })
    .await;
    let handle = client(port, &fixture);
    handle.with_workspace_mut(|ws| {
        let draft = ws.draft_model_mut(DraftKey::NewSession);
        draft.selected_provider = Some("p".into());
        draft.selected_model_id = Some("old".into());
        draft.selected_thinking_level = Some("low".into());
    });
    let h = handle.clone();
    let saving = tokio::spawn(async move {
        h.set_default_model("p".into(), "saved".into())
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    handle.with_workspace_mut(|ws| {
        let draft = ws.draft_model_mut(DraftKey::NewSession);
        draft.selected_model_id = Some("new".into());
        draft.selected_thinking_level = Some("high".into());
    });
    release.notify_one();
    saving.await.unwrap();
    handle.with_workspace(|ws| {
        let draft = ws.draft(&DraftKey::NewSession).unwrap();
        assert_eq!(draft.selected_model_id.as_deref(), Some("new"));
        assert_eq!(draft.selected_thinking_level.as_deref(), Some("high"));
    });

    let sid = "s1";
    let draft = ComposerDraft {
        text: "取回的内容".into(),
        ..Default::default()
    };
    let key = DraftKey::Session(sid.into());
    handle.with_workspace_mut(|ws| ws.draft_mut(key.clone()).text = "当前草稿".into());
    for edit in [true, false] {
        handle.retain_recovered_payload(sid, &draft).unwrap();
        let item = handle.with_outbox(|outbox| outbox.session_items(sid)[0].clone());
        assert_eq!(item.state, OutboxItemState::Recovered);
        assert!(
            handle
                .retry_outbox_item(Some(sid.into()), item.client_message_id.clone())
                .await
                .is_err()
        );
        if edit {
            assert!(
                handle
                    .edit_outbox_item(Some(sid), &item.client_message_id, false)
                    .is_err()
            );
            handle.with_workspace_mut(|ws| ws.take_draft(&key));
            assert_eq!(
                handle
                    .edit_outbox_item(Some(sid), &item.client_message_id, false)
                    .unwrap()
                    .text,
                draft.text
            );
        } else {
            assert_eq!(
                handle
                    .remove_outbox_item(Some(sid), &item.client_message_id)
                    .unwrap()
                    .text,
                draft.text
            );
        }
        assert!(handle.with_outbox(|outbox| outbox.session_items(sid).is_empty()));
    }
    handle.stop();
}

#[tokio::test]
async fn background_preload_waits_for_the_first_foreground_cold_open() {
    let fixture = server_fixture();
    let preloading = Arc::new(Notify::new());
    let release_preload = Arc::new(Notify::new());
    let foreground = Arc::new(Notify::new());
    let release_foreground = Arc::new(Notify::new());
    let next_preload = Arc::new(AtomicBool::new(false));
    let streams = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (port, _) = spawn_controlled_server({
        let preloading = preloading.clone();
        let release_preload = release_preload.clone();
        let foreground = foreground.clone();
        let release_foreground = release_foreground.clone();
        let next_preload = next_preload.clone();
        move |req| {
            let (preloading, release_preload) = (preloading.clone(), release_preload.clone());
            let (foreground, release_foreground) = (foreground.clone(), release_foreground.clone());
            let (next_preload, streams) = (next_preload.clone(), streams.clone());
            async move {
                match (req.method.as_str(), req.target.as_str()) {
                    ("GET", "/api/app/events") => sse("event: heartbeat\ndata: {}\n\n", &streams),
                    ("GET", p) if p.starts_with("/api/events/stream?") => sse("event: state\ndata: {\"type\":\"stream_ready\",\"subscribedSessions\":[]}\n\n", &streams),
                    ("GET", "/api/state") => ok(json!({"channelMode":"app_active", "sessions":[{"id":"a","title":"A"},{"id":"c","title":"C"}]})),
                    ("PUT", p) if p.ends_with("/subscriptions") => {
                        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                        ok(json!({"subscribedSessions":body["sessions"]}))
                    }
                    ("GET", "/api/sessions/a") => {
                        preloading.notify_one();
                        release_preload.notified().await;
                        ok(json!({"id":"a"}))
                    }
                    ("GET", "/api/sessions/b") => {
                        foreground.notify_one();
                        release_foreground.notified().await;
                        ok(json!({"id":"b"}))
                    }
                    ("GET", "/api/sessions/c") => {
                        next_preload.store(true, Ordering::SeqCst);
                        ok(json!({"id":"c"}))
                    }
                    _ => ok(json!({})),
                }
            }
        }
    }).await;
    let handle = client(port, &fixture);
    tokio::time::timeout(Duration::from_secs(2), preloading.notified())
        .await
        .unwrap();
    let h = handle.clone();
    let opening = tokio::spawn(async move { h.activate_session(Some("b".into())).await.unwrap() });
    tokio::time::timeout(Duration::from_secs(2), foreground.notified())
        .await
        .unwrap();
    release_preload.notify_one();
    wait_for(|| handle.snapshot().loaded_sessions.contains_key("a")).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!next_preload.load(Ordering::SeqCst));
    release_foreground.notify_one();
    assert!(opening.await.unwrap().is_some());
    wait_for(|| handle.snapshot().loaded_sessions.contains_key("c")).await;
    handle.stop();
}

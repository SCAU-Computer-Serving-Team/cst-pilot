#[path = "sdk_and_runtime/image_filtering.rs"]
mod image_filtering;

#[path = "sdk_and_runtime/cache_warming.rs"]
mod cache_warming;
#[path = "sdk_and_runtime/cache_warming_sdk.rs"]
mod cache_warming_sdk;
#[path = "sdk_and_runtime/lifecycle_followup.rs"]
mod lifecycle_followup;

use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use pi_agent::AgentMessage;
use pi_ai::{Models, UserMessage};
use pi_session::{AgentSession, AgentSessionOptions, InlineExtension, SessionManager};
use tokio::sync::Notify;

async fn runtime_services() -> pi_runtime::AgentSessionServices {
    use pi_runtime::*;
    let root = std::env::temp_dir()
        .join("pi-runtime-tests")
        .join(format!("runtime-{}", pi_ai::uuid_v7()));
    std::fs::create_dir_all(&root).unwrap();
    create_agent_session_services(CreateAgentSessionServicesOptions {
        cwd: root.clone(),
        agent_dir: Some(root.join("agent")),
        model_runtime: Some(
            ModelRuntime::create(CreateModelRuntimeOptions {
                include_builtins: Some(false),
                refresh_on_create: Some(false),
                ..Default::default()
            })
            .await,
        ),
        resource_loader_options: Some(DefaultResourceLoaderOptions {
            no_extensions: true,
            no_skills: true,
            no_context_files: true,
            no_prompt_templates: true,
            ..Default::default()
        }),
        ..Default::default()
    })
    .await
}

fn persistent_session(options: impl FnOnce(&mut AgentSessionOptions)) -> (AgentSession, PathBuf) {
    let dir = std::env::temp_dir()
        .join("pi-runtime-tests")
        .join(format!("shutdown-{}", pi_ai::uuid_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let cwd = dir.to_string_lossy().into_owned();
    let mut sm = SessionManager::create(&cwd, &dir, None).unwrap();
    sm.append_message(AgentMessage::User(UserMessage::new("persisted")))
        .unwrap();
    let path = sm.get_session_file().unwrap().to_path_buf();
    let mut opts = AgentSessionOptions::new_unconfigured(cwd, Arc::new(Models::default()), sm);
    options(&mut opts);
    (AgentSession::new(opts).unwrap(), path)
}

#[tokio::test]
async fn dropping_shutdown_waiter_does_not_cancel_shared_close() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let (session, path) = persistent_session(|opts| {
        let (entered, release, shutdowns) = (entered.clone(), release.clone(), shutdowns.clone());
        opts.extensions.push(Box::new(InlineExtension::new(
            "<shutdown-test>",
            move |api| {
                let (entered, release, shutdowns) =
                    (entered.clone(), release.clone(), shutdowns.clone());
                api.on_lifecycle("session_shutdown", move |_, _| {
                    let (entered, release, shutdowns) =
                        (entered.clone(), release.clone(), shutdowns.clone());
                    async move {
                        shutdowns.fetch_add(1, Ordering::SeqCst);
                        entered.notify_one();
                        release.notified().await;
                        Ok(pi_session::SessionBeforeEventOutput::None)
                    }
                });
                Ok(())
            },
        )));
    });
    let old_clone = session.clone();
    let closer = tokio::spawn(async move { old_clone.shutdown().await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    closer.abort();
    let _ = closer.await;
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !session.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("closing task must survive a dropped caller");
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
    session.shutdown().await.unwrap();
    assert!(
        SessionManager::open(&path, None, None).is_ok(),
        "retained clone must not retain store lock"
    );
}

#[tokio::test]
async fn idle_dispose_uses_the_same_shutdown_lifecycle() {
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let closing = Arc::new(AtomicUsize::new(0));
    let (session, path) = persistent_session(|opts| {
        let closing = closing.clone();
        opts.on_session_closing = Some(Arc::new(move || {
            closing.fetch_add(1, Ordering::SeqCst);
        }));
        let shutdowns = shutdowns.clone();
        opts.extensions.push(Box::new(InlineExtension::new(
            "<dispose-test>",
            move |api| {
                let shutdowns = shutdowns.clone();
                api.on_lifecycle("session_shutdown", move |_, _| {
                    shutdowns.fetch_add(1, Ordering::SeqCst);
                    async { Ok(pi_session::SessionBeforeEventOutput::None) }
                });
                Ok(())
            },
        )));
    });
    session.dispose();
    session.shutdown().await.unwrap();
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
    assert_eq!(closing.load(Ordering::SeqCst), 1);
    assert!(SessionManager::open(path, None, None).is_ok());
}

#[tokio::test]
async fn concurrent_close_shares_failure_and_emits_one_shutdown() {
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let (session, path) = persistent_session(|opts| {
        let shutdowns = shutdowns.clone();
        opts.extensions.push(Box::new(InlineExtension::new(
            "<close-failure-test>",
            move |api| {
                let shutdowns = shutdowns.clone();
                api.on_lifecycle("session_shutdown", move |_, _| {
                    shutdowns.fetch_add(1, Ordering::SeqCst);
                    async { Ok(pi_session::SessionBeforeEventOutput::None) }
                });
                Ok(())
            },
        )));
    });
    session.set_fatal_runtime_error("injected storage failure");
    let (first, second) = tokio::join!(session.shutdown(), session.shutdown());
    assert_eq!(first, Err("injected storage failure".to_owned()));
    assert_eq!(first, second);
    assert_eq!(session.shutdown().await, first);
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
    assert!(SessionManager::open(path, None, None).is_ok());
}

#[tokio::test]
async fn shutdown_callback_reentrant_wait_is_rejected() {
    let holder = Arc::new(std::sync::Mutex::new(None::<AgentSession>));
    let (session, _) = persistent_session(|opts| {
        let holder = holder.clone();
        opts.extensions.push(Box::new(InlineExtension::new(
            "<reentrant-close-test>",
            move |api| {
                let holder = holder.clone();
                api.on_lifecycle("session_shutdown", move |_, _| {
                    let session = holder.lock().unwrap().as_ref().unwrap().clone();
                    async move {
                        assert!(
                            session
                                .shutdown()
                                .await
                                .unwrap_err()
                                .contains("own session callback")
                        );
                        session.dispose();
                        Ok(pi_session::SessionBeforeEventOutput::None)
                    }
                });
                Ok(())
            },
        )));
    });
    *holder.lock().unwrap() = Some(session.clone());
    tokio::time::timeout(Duration::from_secs(3), session.shutdown())
        .await
        .unwrap()
        .unwrap();
    holder.lock().unwrap().take();
}

#[tokio::test]
async fn none_model_does_not_revive_historical_identity() {
    let (session, _) = persistent_session(|opts| {
        let reg = pi_ai::faux::register_faux_provider(&opts.models);
        opts.session_manager
            .append_model_change(&reg.model.provider, &reg.model.id)
            .unwrap();
        opts.model = None;
    });
    assert!(session.configured_model().is_none());
    assert!(session.prompt("needs model", None).await.is_err());
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_rejects_mutator_callbacks_from_old_clones() {
    let (session, _) = persistent_session(|_| {});
    let old = session.clone();
    session.dispose();
    assert!(
        old.with_session_manager_mut(|_| {
            panic!("closed session manager callback must not run");
            #[allow(unreachable_code)]
            Ok(())
        })
        .unwrap_err()
        .to_string()
        .contains("AgentSession is closed")
    );
    assert!(
        old.with_execution_log_mut(|_| {
            panic!("closed execution log callback must not run");
            #[allow(unreachable_code)]
            Ok(())
        })
        .unwrap_err()
        .to_string()
        .contains("AgentSession is closed")
    );
    session.shutdown().await.unwrap();
    assert!(old.set_session_name("closed").is_err());
    assert!(
        old.prompt("closed", None)
            .await
            .unwrap_err()
            .contains("AgentSession is closed")
    );
}

#[tokio::test]
async fn shutdown_waits_for_started_tool_and_persists_its_result() {
    use pi_ai::faux::{
        FauxResponseStep, faux_assistant_message, faux_tool_call, register_faux_provider,
    };
    use pi_session::ToolDefinition;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (session, path) = persistent_session(|opts| {
        let reg = register_faux_provider(&opts.models);
        opts.model = Some(reg.model.clone());
        reg.set_responses(vec![FauxResponseStep::Static(faux_assistant_message(
            vec![faux_tool_call(
                "settle",
                Default::default(),
                Some("settle-call".to_owned()),
            )],
            Some(pi_ai::StopReason::ToolUse),
        ))]);
        let (entered, release) = (entered.clone(), release.clone());
        opts.base_tools.push(ToolDefinition::new(
            "settle",
            "Settle",
            "Wait for disk settlement",
            serde_json::json!({"type":"object", "properties":{}}),
            Arc::new(move |_, _, _, _, _| {
                let (entered, release) = (entered.clone(), release.clone());
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(pi_agent::AgentToolResult::text("settled result"))
                })
            }),
        ));
        opts.initial_active_tool_names = Some(vec!["settle".to_owned()]);
    });
    let s = session.clone();
    let running = tokio::spawn(async move { s.prompt("run tool", None).await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    running.abort();
    let _ = running.await;
    session.dispose();
    assert!(!session.is_closed());
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), session.shutdown())
        .await
        .unwrap()
        .unwrap();
    let sm = SessionManager::open(path, None, None).unwrap();
    let text = serde_json::to_string(&sm.get_entries()).unwrap();
    assert!(text.contains("settled result"));
    assert!(text.contains("settle-call"));
}

#[tokio::test]
async fn dropped_tree_waiter_is_cancelled_by_shutdown() {
    let entered = Arc::new(Notify::new());
    let (session, path) = persistent_session(|opts| {
        opts.session_manager
            .append_message(AgentMessage::User(UserMessage::new("second")))
            .unwrap();
        let entered = entered.clone();
        opts.extensions.push(Box::new(InlineExtension::new(
            "<tree-close-test>",
            move |api| {
                let entered = entered.clone();
                api.on_lifecycle("session_before_tree", move |_, _| {
                    let entered = entered.clone();
                    async move {
                        entered.notify_one();
                        std::future::pending::<()>().await;
                        Ok(pi_session::SessionBeforeEventOutput::None)
                    }
                });
                Ok(())
            },
        )));
    });
    let target = session.with_session_manager(|sm| sm.get_entries()[0].id().to_owned());
    let s = session.clone();
    let caller = tokio::spawn(async move { s.navigate_tree(&target, Default::default()).await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    caller.abort();
    let _ = caller.await;
    tokio::time::timeout(Duration::from_secs(3), session.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(SessionManager::open(path, None, None).is_ok());
}

#[tokio::test]
async fn dropped_compaction_waiter_is_cancelled_by_shutdown() {
    let entered = Arc::new(Notify::new());
    let (session, path) = persistent_session(|opts| {
        let reg = pi_ai::faux::register_faux_provider(&opts.models);
        opts.model = Some(reg.model.clone());
        for _ in 0..12 {
            opts.session_manager
                .append_message(AgentMessage::User(UserMessage::new("message ".repeat(300))))
                .unwrap();
            opts.session_manager
                .append_message(AgentMessage::Assistant(pi_ai::faux::faux_text_message(
                    "answer ".repeat(300),
                )))
                .unwrap();
        }
        let entered = entered.clone();
        opts.extensions.push(Box::new(InlineExtension::new(
            "<compaction-close-test>",
            move |api| {
                let entered = entered.clone();
                api.on_lifecycle("session_before_compact", move |_, _| {
                    let entered = entered.clone();
                    async move {
                        entered.notify_one();
                        std::future::pending::<()>().await;
                        Ok(pi_session::SessionBeforeEventOutput::None)
                    }
                });
                Ok(())
            },
        )));
    });
    let s = session.clone();
    let caller = tokio::spawn(async move { s.compact(None).await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    caller.abort();
    let _ = caller.await;
    tokio::time::timeout(Duration::from_secs(3), session.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(SessionManager::open(path, None, None).is_ok());
}

#[tokio::test]
async fn dropping_bash_caller_still_settles_and_releases_store() {
    use pi_session::{BashResult, ExecuteBashOptions};
    let entered = Arc::new(Notify::new());
    let (session, path) = persistent_session(|opts| {
        let entered = entered.clone();
        opts.default_bash_executor = Some(Arc::new(move |req| {
            let entered = entered.clone();
            Box::pin(async move {
                entered.notify_one();
                req.cancel_token.cancelled().await;
                Ok(BashResult {
                    output: "cancelled and settled".to_owned(),
                    cancelled: true,
                    ..Default::default()
                })
            })
        }));
    });
    let s = session.clone();
    let caller =
        tokio::spawn(async move { s.execute_bash("mock", ExecuteBashOptions::default()).await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    caller.abort();
    let _ = caller.await;
    tokio::time::timeout(Duration::from_secs(3), session.shutdown())
        .await
        .expect("dropped Bash caller must not leak active-operation registration")
        .unwrap();
    let sm = SessionManager::open(path, None, None).unwrap();
    assert!(
        serde_json::to_string(&sm.get_entries())
            .unwrap()
            .contains("cancelled and settled")
    );
}

#[tokio::test]
async fn agent_spawned_tool_hooks_and_execute_reject_own_shutdown_wait() {
    use pi_ai::faux::*;
    let holder = Arc::new(std::sync::Mutex::new(None::<AgentSession>));
    let checks = Arc::new(AtomicUsize::new(0));
    let (session, _) = persistent_session(|opts| {
        let faux = register_faux_provider(&opts.models);
        opts.model = Some(faux.model.clone());
        faux.set_responses(vec![
            faux_assistant_message(
                vec![faux_tool_call("self_wait", Default::default(), None)],
                Some(pi_ai::StopReason::ToolUse),
            )
            .into(),
            faux_text_message("finished").into(),
        ]);
        let (tool_holder, tool_checks) = (holder.clone(), checks.clone());
        opts.base_tools.push(pi_session::ToolDefinition::new(
            "self_wait",
            "Self wait",
            "verify own context",
            serde_json::json!({"type":"object","properties":{}}),
            Arc::new(move |_, _, _, _, _| {
                let (session, checks) = (
                    tool_holder.lock().unwrap().as_ref().unwrap().clone(),
                    tool_checks.clone(),
                );
                Box::pin(async move {
                    assert!(
                        session
                            .shutdown()
                            .await
                            .unwrap_err()
                            .contains("own session callback")
                    );
                    checks.fetch_add(1, Ordering::SeqCst);
                    Ok(pi_agent::AgentToolResult::text("tool returned"))
                })
            }),
        ));
        opts.initial_active_tool_names = Some(vec!["self_wait".into()]);
        let (holder, checks) = (holder.clone(), checks.clone());
        opts.extensions.push(Box::new(InlineExtension::new(
            "<self-wait-hook>",
            move |api| {
                let (call_holder, call_checks) = (holder.clone(), checks.clone());
                api.on_tool_call(move |_, _| {
                    let (session, checks) = (
                        call_holder.lock().unwrap().as_ref().unwrap().clone(),
                        call_checks.clone(),
                    );
                    async move {
                        assert!(
                            session
                                .shutdown()
                                .await
                                .unwrap_err()
                                .contains("own session callback")
                        );
                        checks.fetch_add(1, Ordering::SeqCst);
                        Ok(None)
                    }
                });
                let (result_holder, result_checks) = (holder.clone(), checks.clone());
                api.on_tool_result(move |_, _| {
                    let (session, checks) = (
                        result_holder.lock().unwrap().as_ref().unwrap().clone(),
                        result_checks.clone(),
                    );
                    async move {
                        assert!(
                            session
                                .shutdown()
                                .await
                                .unwrap_err()
                                .contains("own session callback")
                        );
                        checks.fetch_add(1, Ordering::SeqCst);
                        Ok(None)
                    }
                });
                Ok(())
            },
        )));
    });
    *holder.lock().unwrap() = Some(session.clone());
    tokio::time::timeout(Duration::from_secs(3), session.prompt("run", None))
        .await
        .expect("spawned callbacks must not await their own shutdown")
        .unwrap();
    assert_eq!(checks.load(Ordering::SeqCst), 3);
    holder.lock().unwrap().take();
    session.shutdown().await.unwrap();
}

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pi_ai::Models;
use pi_ai::api::strict_tool_rejections::{
    have_strict_tools_been_rejected, mark_strict_tools_rejected,
};
use pi_ai::faux::{FauxResponseStep, faux_text_message, register_faux_provider};
use pi_session::*;
use tokio::sync::Notify;

fn options() -> AgentSessionOptions {
    let models = Arc::new(Models::default());
    let faux = register_faux_provider(&models);
    faux.set_responses(vec![FauxResponseStep::Static(faux_text_message("ok")); 4]);
    AgentSessionOptions::new(
        ".",
        faux.model,
        models,
        SessionManager::in_memory(".", None, None).unwrap(),
    )
}

fn input(id: &str, behavior: Option<StreamingInputBehavior>) -> PromptOptions {
    PromptOptions {
        client_message_id: Some(id.into()),
        streaming_behavior: behavior,
        ..Default::default()
    }
}

fn assert_empty(session: &AgentSession) {
    assert_eq!(session.pending_message_count(), 0);
    assert!(!session.agent().has_queued_messages());
}

#[tokio::test]
async fn cancelled_preflight_blocks_plain_tree_and_fails_delivery_before_callback() {
    let entered = Arc::new(Notify::new());
    let signal = entered.clone();
    let mut opts = options();
    let target = opts
        .session_manager
        .append_custom_entry("target", None)
        .unwrap();
    opts.extensions
        .push(Box::new(InlineExtension::new("wait-input", move |api| {
            let signal = signal.clone();
            api.on_input(move |_, _| {
                signal.notify_one();
                std::future::pending()
            });
            Ok(())
        })));
    let session = AgentSession::new(opts).unwrap();
    let mut prompt = input("cancelled", None);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let probe = session.clone();
    prompt.on_admitted = Some(Arc::new(move |result| {
        let status = probe
            .with_execution_log_mut(|log| Ok(log.get_input("cancelled").unwrap().status.clone()))
            .unwrap();
        tx.send((result, status)).unwrap();
    }));
    let worker = session.clone();
    let task = tokio::spawn(async move { worker.prompt("hello", Some(prompt)).await });
    entered.notified().await;
    assert!(
        session
            .navigate_tree(&target, Default::default())
            .await
            .is_err()
    );
    session.request_abort();
    let error = task.await.unwrap().unwrap_err();
    assert_eq!(
        rx.try_recv().unwrap(),
        (
            Err(error.clone()),
            InputDeliveryStatus::Failed {
                error: error.clone()
            }
        )
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(
        session
            .prompt("hello", Some(input("cancelled", None)))
            .await,
        Err(error)
    );
    assert!(session.is_idle());
}

#[tokio::test]
async fn reload_rejection_allows_admission_callback_to_reenter_the_log() {
    let entered = Arc::new(Notify::new());
    let signal = entered.clone();
    let mut opts = options();
    opts.on_reload = Some(Arc::new(move || {
        signal.notify_one();
        Box::pin(std::future::pending())
    }));
    let session = AgentSession::new(opts).unwrap();
    let worker = session.clone();
    let task = tokio::spawn(async move { worker.reload().await });
    entered.notified().await;
    let probe = session.clone();
    let called = Arc::new(AtomicBool::new(false));
    let flag = called.clone();
    let mut prompt = input("reload", None);
    prompt.on_admitted = Some(Arc::new(move |result| {
        assert!(!flag.swap(true, Ordering::SeqCst));
        let error = result.unwrap_err();
        probe
            .with_execution_log_mut(|log| {
                assert_eq!(
                    log.get_input("reload").unwrap().status,
                    InputDeliveryStatus::Failed { error }
                );
                Ok(())
            })
            .unwrap();
    }));
    assert_eq!(
        session.prompt("hello", Some(prompt)).await.unwrap_err(),
        "Session reload in progress"
    );
    assert!(called.load(Ordering::SeqCst));
    session.request_abort();
    assert!(task.await.unwrap().is_err());
}

struct RejectStart;

impl ExecutionStateStore for RejectStart {
    fn load(&self) -> Result<PersistedExecutionLog, SessionStoreError> {
        Ok(Default::default())
    }

    fn save(&mut self, state: &PersistedExecutionLog) -> Result<(), SessionStoreError> {
        if matches!(state.active_run, Some(RunExecutionState::Running { .. })) {
            return Err(SessionStoreError::Io("start failed".into()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn preparation_cancel_and_log_start_failure_clear_all_deliveries() {
    for cancel in [true, false] {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (signal, gate) = (entered.clone(), release.clone());
        let mut opts = options();
        opts.execution_log = Some(ExecutionLogController::new(Box::new(RejectStart)).unwrap());
        opts.extensions
            .push(Box::new(InlineExtension::new("hold-start", move |api| {
                let (signal, gate) = (signal.clone(), gate.clone());
                api.on_before_agent_start(Arc::new(move |_, _| {
                    let gate = gate.clone();
                    signal.notify_one();
                    Box::pin(async move {
                        gate.notified().await;
                        Ok(None)
                    })
                }));
                Ok(())
            })));
        let session = AgentSession::new(opts).unwrap();
        let worker = session.clone();
        let task =
            tokio::spawn(async move { worker.prompt("first", Some(input("first", None))).await });
        entered.notified().await;
        session
            .prompt(
                "steer",
                Some(input("steer", Some(StreamingInputBehavior::Steer))),
            )
            .await
            .unwrap();
        session
            .prompt(
                "follow",
                Some(input("follow", Some(StreamingInputBehavior::FollowUp))),
            )
            .await
            .unwrap();
        assert_eq!(session.pending_message_count(), 2);
        if cancel {
            session.request_abort();
        } else {
            release.notify_one();
        }
        let err = task.await.unwrap().unwrap_err();
        assert!(
            err.contains(if cancel { "cancelled" } else { "start failed" }),
            "{err}"
        );
        assert_empty(&session);
        session.with_execution_log(|log| {
            for id in ["first", "steer", "follow"] {
                assert_eq!(
                    log.get_input(id).unwrap().status,
                    InputDeliveryStatus::Failed { error: err.clone() }
                );
            }
        });
    }
}

#[tokio::test]
async fn late_prompt_is_consumed_or_failed_in_the_old_log_on_replacement() {
    for replace in [false, true] {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (signal, gate) = (entered.clone(), release.clone());
        let mut opts = options();
        let store = InMemoryExecutionStateStore::new();
        opts.execution_log = Some(ExecutionLogController::new(Box::new(store.clone())).unwrap());
        opts.extensions
            .push(Box::new(InlineExtension::new("settle", move |api| {
                let (signal, gate) = (signal.clone(), gate.clone());
                let first = AtomicBool::new(true);
                api.on_agent_before_settle(move |_, _| {
                    let wait = first.swap(false, Ordering::SeqCst);
                    let (signal, gate) = (signal.clone(), gate.clone());
                    async move {
                        if wait {
                            signal.notify_one();
                            gate.notified().await;
                        }
                        Ok(None)
                    }
                });
                Ok(())
            })));
        let session = AgentSession::new(opts).unwrap();
        let worker = session.clone();
        let task = tokio::spawn(async move { worker.prompt("initial", None).await });
        entered.notified().await;
        let queue_seen = Arc::new(AtomicBool::new(false));
        let seen = queue_seen.clone();
        let probe = session.clone();
        let unsubscribe = session.subscribe(Arc::new(move |event| {
            if matches!(event, AgentSessionEvent::QueueUpdate { .. }) {
                probe.with_execution_log_mut(|_| Ok(())).unwrap();
                seen.store(probe.agent().has_queued_messages(), Ordering::SeqCst);
            }
        }));
        let mut late = input("late", Some(StreamingInputBehavior::FollowUp));
        let probe = session.clone();
        late.on_admitted = Some(Arc::new(move |result| {
            assert_eq!(result, Ok(PromptDisposition::FollowedUp));
            probe.with_execution_log_mut(|_| Ok(())).unwrap();
        }));
        session.prompt("late", Some(late)).await.unwrap();
        unsubscribe();
        assert!(queue_seen.load(Ordering::SeqCst));
        if replace {
            session.request_abort();
        }
        release.notify_one();
        task.await.unwrap().unwrap();
        if replace {
            session.new_session(None).await.unwrap();
            assert!(matches!(
                store.snapshot().inputs["late"].status,
                InputDeliveryStatus::Failed { .. }
            ));
            assert!(session.with_execution_log(|log| log.get_input("late").is_none()));
        } else {
            assert!(matches!(
                store.snapshot().inputs["late"].status,
                InputDeliveryStatus::Accepted {
                    disposition: PromptDisposition::FollowedUp,
                    ..
                }
            ));
        }
        assert_empty(&session);
    }
}

#[tokio::test]
async fn replacement_and_drop_release_only_the_previous_session_cache() {
    let session = AgentSession::new(options()).unwrap();
    let other = AgentSession::new(options()).unwrap();
    let other_id = other.session_id();
    mark_strict_tools_rejected(Some(&other_id));
    let dir = crate::common::temp_dir("replacement-cleanup");
    for action in ["new", "fork", "switch"] {
        let old = session.session_id();
        mark_strict_tools_rejected(Some(&old));
        session.steer("old", None).await.unwrap();
        session.follow_up("old", None).await.unwrap();
        let replaced = match action {
            "new" => session.new_session(None).await,
            "fork" => {
                let id = session
                    .with_session_manager_mut(|sm| sm.append_custom_entry("leaf", None))
                    .unwrap();
                session
                    .fork(
                        &id,
                        ForkSessionOptions {
                            position: Some("at".into()),
                        },
                    )
                    .await
            }
            _ => session.switch_session(dir.join("target.jsonl")).await,
        }
        .unwrap();
        assert!(replaced);
        assert_ne!(old, session.session_id());
        assert_empty(&session);
        assert!(!have_strict_tools_been_rejected(Some(&old)));
        assert!(have_strict_tools_been_rejected(Some(&other_id)));
    }
    drop(other);
    assert!(!have_strict_tools_been_rejected(Some(&other_id)));
    drop(session);
    let _ = std::fs::remove_dir_all(dir);
}

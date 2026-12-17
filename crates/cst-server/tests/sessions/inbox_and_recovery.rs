use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use cst_server::session::attachments::{AttachmentError, ImageRef, ImageStore};
use cst_server::session::inbox::{
    Delivery, InboxError, InboxExecutor, InboxSnapshot, ItemDelivery, ItemStatus, QueueEdit,
    SessionInbox,
};
use cst_server::session::receipts::{
    MutationReceipts, ReceiptError, ReceiptStatus, compute_request_signature,
};
use pi_agent::BoxFuture;
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

struct MockInboxExecutor {
    busy: AtomicBool,
    hold_prompt: Notify,
    prompt_started: Notify,
    events: Mutex<Vec<String>>,
    accepted_ids: Mutex<Vec<String>>,
    fail_before_accept: AtomicBool,
    fail_after_accept: AtomicBool,
}

impl Default for MockInboxExecutor {
    fn default() -> Self {
        Self {
            busy: AtomicBool::new(false),
            hold_prompt: Notify::new(),
            prompt_started: Notify::new(),
            events: Mutex::new(Vec::new()),
            accepted_ids: Mutex::new(Vec::new()),
            fail_before_accept: AtomicBool::new(false),
            fail_after_accept: AtomicBool::new(false),
        }
    }
}

impl InboxExecutor for MockInboxExecutor {
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn prompt(
        &self,
        text: String,
        _images: Vec<ImageRef>,
        _skill: Option<String>,
        message_id: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let fail = self.fail_before_accept.load(Ordering::SeqCst);
        let fail_after_accept = self.fail_after_accept.load(Ordering::SeqCst);
        let events_ptr = &self.events as *const Mutex<Vec<String>> as usize;
        let accepted_ptr = &self.accepted_ids as *const Mutex<Vec<String>> as usize;
        let busy_ptr = &self.busy as *const AtomicBool as usize;
        let started_ptr = &self.prompt_started as *const Notify as usize;
        let hold_ptr = &self.hold_prompt as *const Notify as usize;

        Box::pin(async move {
            // Simulate async attachment preparation before session enters busy state
            tokio::time::sleep(Duration::from_millis(20)).await;
            if fail {
                return Err("模拟发送前失败".to_owned());
            }
            // SAFETY: SessionInbox::deliver holds the executor Arc while awaiting the prompt;
            // the referenced fields live on that allocation and their shared access is synchronized.
            unsafe {
                (*(busy_ptr as *const AtomicBool)).store(true, Ordering::SeqCst);
                (*(accepted_ptr as *const Mutex<Vec<String>>))
                    .lock()
                    .unwrap()
                    .push(message_id.clone());
                (*(events_ptr as *const Mutex<Vec<String>>))
                    .lock()
                    .unwrap()
                    .push(format!("prompt:{message_id}:{text}"));
                // Each prompt has one observer; retain a permit until it starts waiting.
                (*(started_ptr as *const Notify)).notify_one();
                (*(hold_ptr as *const Notify)).notified().await;
                (*(busy_ptr as *const AtomicBool)).store(false, Ordering::SeqCst);
            }
            if fail_after_accept {
                Err("模型回复失败".into())
            } else {
                Ok(())
            }
        })
    }

    fn steer(
        &self,
        text: String,
        _images: Vec<ImageRef>,
        _skill: Option<String>,
        message_id: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        self.events
            .lock()
            .unwrap()
            .push(format!("steer:{message_id}:{text}"));
        self.accepted_ids.lock().unwrap().push(message_id);
        Box::pin(async { Ok(()) })
    }

    fn was_accepted(&self, id: &str) -> bool {
        self.accepted_ids.lock().unwrap().iter().any(|x| x == id)
    }
}

#[tokio::test]
async fn inbox_direct_queue_steer_ordering_and_versioned_mutations() {
    let dir = std::env::temp_dir().join(format!("cst-server-inbox-{}", Uuid::new_v4()));
    let exec = Arc::new(MockInboxExecutor::default());
    let inbox = SessionInbox::new(&dir, "sess-1", exec.clone(), None).unwrap();

    // 1. First idle queue submission becomes `direct` and starts `prompting`
    let first = inbox
        .accept("msg-1", "first prompt", Delivery::Queue, vec![], None)
        .await
        .unwrap();
    assert_eq!(first.delivery, ItemDelivery::Direct);

    // 2. Immediately submit a `steer` and two `queue` items while `msg-1` is preparing/running
    let steer_item = inbox
        .accept("msg-steer", "urgent steer", Delivery::Steer, vec![], None)
        .await
        .unwrap();
    assert_eq!(steer_item.delivery, ItemDelivery::Steer);

    let q2 = inbox
        .accept("msg-2", "second queue", Delivery::Queue, vec![], None)
        .await
        .unwrap();
    let q3 = inbox
        .accept("msg-3", "third queue", Delivery::Queue, vec![], None)
        .await
        .unwrap();
    assert_eq!(q2.delivery, ItemDelivery::Queue);
    assert_eq!(q3.delivery, ItemDelivery::Queue);

    // Wait for `msg-1` to enter busy and `msg-steer` to be delivered after `msg-1`
    // Observe prompt startup before registering the waiter to cover slow CI scheduling.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !exec.is_busy() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first prompt must start");
    tokio::time::timeout(Duration::from_secs(5), exec.prompt_started.notified())
        .await
        .expect("prompt startup notification must survive a late waiter");
    inbox.wake();
    let _ = wait_for_item_status(&inbox, "msg-steer", ItemStatus::Delivered).await;

    {
        let events = exec.events.lock().unwrap().clone();
        assert_eq!(
            events,
            vec![
                "prompt:msg-1:first prompt".to_owned(),
                "steer:msg-steer:urgent steer".to_owned(),
            ],
            "steer must not overtake initial prompt during attachment preparation"
        );
    }

    // 3. Reorder pending queue items (`[msg-3, msg-2]`) and edit `msg-3` while `msg-1` is still running
    let snap = inbox.snapshot().await.unwrap();
    let reordered = inbox
        .reorder(&["msg-3".to_owned(), "msg-2".to_owned()], snap.version)
        .await
        .unwrap();
    let edited = inbox
        .change(
            "msg-3",
            reordered.version,
            QueueEdit {
                text: Some("third queue edited".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Stale version must be rejected with Conflict
    assert!(matches!(
        inbox
            .change(
                "msg-2",
                snap.version,
                QueueEdit {
                    remove: true,
                    ..Default::default()
                }
            )
            .await,
        Err(InboxError::Conflict(_))
    ));

    // Cancel `msg-2` with the current version
    inbox
        .change(
            "msg-2",
            edited.version,
            QueueEdit {
                remove: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Release `msg-1` and `msg-3`
    exec.hold_prompt.notify_one();
    tokio::time::timeout(Duration::from_secs(5), exec.prompt_started.notified())
        .await
        .expect("queued prompt must start");
    exec.hold_prompt.notify_one();
    inbox.close().await;

    let final_events = exec.events.lock().unwrap().clone();
    assert_eq!(
        final_events,
        vec![
            "prompt:msg-1:first prompt".to_owned(),
            "steer:msg-steer:urgent steer".to_owned(),
            "prompt:msg-3:third queue edited".to_owned(),
        ]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn crashed_delivering_inbox_item_is_marked_uncertain_on_restart_and_never_replayed() {
    let dir = std::env::temp_dir().join(format!("cst-server-uncertain-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();

    // Simulate a leftover inbox file where `msg-crash` was in `delivering` state when the process died
    let crashed = json!({
        "version": 2,
        "nextSequence": 2,
        "paused": false,
        "items": [{
            "id": "msg-crash",
            "sequence": 1,
            "text": "did this run?",
            "delivery": "direct",
            "acceptedText": "did this run?",
            "acceptedDelivery": "queue",
            "images": [],
            "status": "delivering",
            "acceptedAt": 1700000000000u64
        }]
    });
    fs::write(
        dir.join("sess-crash.json"),
        serde_json::to_vec(&crashed).unwrap(),
    )
    .unwrap();

    let exec = Arc::new(MockInboxExecutor::default());
    let inbox = SessionInbox::new(&dir, "sess-crash", exec.clone(), None).unwrap();
    let snap = inbox.snapshot().await.unwrap();
    assert_eq!(snap.version, 3);
    assert_eq!(snap.items[0].status, ItemStatus::Failed);
    assert_eq!(snap.items[0].uncertain, Some(true));
    assert_eq!(snap.items[0].text, "did this run?");
    assert_eq!(
        inbox
            .accept("msg-crash", "did this run?", Delivery::Queue, vec![], None)
            .await
            .unwrap(),
        snap.items[0]
    );
    assert!(
        inbox
            .change(
                "msg-crash",
                snap.version,
                QueueEdit {
                    retry: true,
                    ..Default::default()
                }
            )
            .await
            .is_err()
    );
    inbox.close().await;
    assert!(exec.events.lock().unwrap().is_empty());
    let persisted: InboxSnapshot =
        serde_json::from_slice(&fs::read(inbox.file_path()).unwrap()).unwrap();
    assert_eq!(persisted, snap);

    let reopened = SessionInbox::new(&dir, "sess-crash", exec.clone(), None).unwrap();
    let removed = reopened
        .change(
            "msg-crash",
            snap.version,
            QueueEdit {
                remove: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(removed.unresolved_count(), 0);
    reopened.close().await;

    // The same crash after the user message was journaled resolves as delivered.
    fs::write(inbox.file_path(), serde_json::to_vec(&crashed).unwrap()).unwrap();
    exec.accepted_ids
        .lock()
        .unwrap()
        .push("msg-crash".to_owned());
    let reopened = SessionInbox::new(&dir, "sess-crash", exec.clone(), None).unwrap();
    assert_eq!(
        reopened.snapshot().await.unwrap().items[0].status,
        ItemStatus::Delivered
    );
    reopened.wake();
    reopened.close().await;
    assert!(exec.events.lock().unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn failed_delivery_keeps_input_without_blocking_queue_and_accepted_errors_are_delivered() {
    let dir = std::env::temp_dir().join(format!("cst-server-failed-{}", Uuid::new_v4()));
    let exec = Arc::new(MockInboxExecutor::default());
    exec.fail_before_accept.store(true, Ordering::SeqCst);
    let inbox = SessionInbox::new(&dir, "s1", exec.clone(), None).unwrap();
    let image = ImageRef {
        id: "unreadable-image".into(),
        mime_type: "image/png".into(),
        bytes: 64,
        env_context: None,
    };
    inbox
        .accept(
            "fail",
            "keep this",
            Delivery::Queue,
            vec![image.clone()],
            None,
        )
        .await
        .unwrap();
    let failed = wait_for_item_status(&inbox, "fail", ItemStatus::Failed).await;
    assert_eq!(failed.items[0].text, "keep this");
    assert_eq!(failed.items[0].images, [image]);
    assert!(failed.items[0].error.is_some());

    // Pause before accepting the next input so it is classified as Queue (not Direct).
    inbox.pause().await.unwrap();
    exec.fail_before_accept.store(false, Ordering::SeqCst);
    exec.fail_after_accept.store(true, Ordering::SeqCst);
    let queued = inbox
        .accept("next", "still progresses", Delivery::Queue, vec![], None)
        .await
        .unwrap();
    assert_eq!(queued.delivery, ItemDelivery::Queue);
    tokio::time::timeout(Duration::from_secs(3), exec.prompt_started.notified())
        .await
        .unwrap();
    exec.hold_prompt.notify_one();
    let delivered = wait_for_item_status(&inbox, "next", ItemStatus::Delivered).await;
    assert_eq!(delivered.items[0].status, ItemStatus::Failed);
    assert_eq!(delivered.items[1].error, None);
    let removed = inbox
        .change(
            "fail",
            delivered.version,
            QueueEdit {
                remove: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(removed.unresolved_count(), 0);
    inbox.close().await;
    fs::remove_dir_all(dir).unwrap();
}

async fn wait_for_item_status(inbox: &SessionInbox, id: &str, status: ItemStatus) -> InboxSnapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = inbox.snapshot().await.unwrap();
            if snapshot
                .items
                .iter()
                .any(|item| item.id == id && item.status == status)
            {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn mutation_receipts_deduplicate_and_reject_mismatched_or_crashed_started_keys() {
    let dir = std::env::temp_dir().join(format!("cst-server-receipts-{}", Uuid::new_v4()));
    let receipts = MutationReceipts::new(&dir);

    let sig1 = compute_request_signature(
        "POST",
        "/api/sessions",
        &json!({"provider":"deepseek","modelId":"deepseek-flash"}),
    );
    let sig2 = compute_request_signature(
        "POST",
        "/api/sessions",
        &json!({"provider":"openai","modelId":"gpt-4o"}),
    );

    let v1 = receipts
        .once_value("key-1", &sig1, || async { Ok(json!({"id": "s-100"})) })
        .await
        .unwrap();
    assert_eq!(v1, json!({"id": "s-100"}));

    // Same key + same signature returns cached result without running action again
    let v2 = receipts
        .once_value("key-1", &sig1, || async {
            Err(ReceiptError::Action("should not execute".to_owned()))
        })
        .await
        .unwrap();
    assert_eq!(v2, json!({"id": "s-100"}));

    // Same key + different signature returns Conflict
    let conflict = receipts
        .once_value("key-1", &sig2, || async { Ok(json!({})) })
        .await
        .unwrap_err();
    assert!(conflict.is_conflict());

    // Simulate a crashed `status: "started"` receipt on disk
    let lookup = receipts
        .lookup::<serde_json::Value>("key-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lookup.status, ReceiptStatus::Done);

    let crashed_sig = compute_request_signature("DELETE", "/api/sessions/s-100", &json!(null));
    let _ = receipts
        .once_value("key-crashed", &crashed_sig, || async {
            Err(ReceiptError::Action("abort before done".to_owned()))
        })
        .await;
    // Now `key-crashed` is persisted with `status: "started"`; subsequent retry must return Conflict and never replay!
    let replay_attempt = receipts
        .once_value("key-crashed", &crashed_sig, || async {
            Ok(json!({"replayed": true}))
        })
        .await
        .unwrap_err();
    assert!(replay_attempt.is_conflict());

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cancelled_receipt_owner_wakes_waiters_and_never_replays_the_action() {
    let dir = std::env::temp_dir().join(format!("cst-server-cancelled-receipt-{}", Uuid::new_v4()));
    let receipts = MutationReceipts::new(&dir);
    let owner_store = receipts.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    let owner = tokio::spawn(async move {
        owner_store
            .once_value("cancelled-key", "signature", || async move {
                started.send(()).unwrap();
                std::future::pending().await
            })
            .await
    });
    ready.await.unwrap();
    let mut waiter = Box::pin(receipts.once_value("cancelled-key", "signature", || async {
        panic!("an uncertain mutation must never be replayed")
    }));
    assert!(futures_util::poll!(waiter.as_mut()).is_pending());
    owner.abort();
    assert!(owner.await.unwrap_err().is_cancelled());
    let error = tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("cancelled owner must wake existing waiters")
        .unwrap_err();
    assert!(error.is_conflict());
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        receipts.once_value("cancelled-key", "signature", || async {
            panic!("uncertain retry must not execute")
        }),
    )
    .await
    .expect("later retries must settle")
    .unwrap_err();
    assert!(error.is_conflict());
    assert_eq!(
        receipts
            .lookup::<serde_json::Value>("cancelled-key")
            .await
            .unwrap()
            .unwrap()
            .status,
        ReceiptStatus::Started
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn image_store_validates_magic_headers_and_stores_by_sha256() {
    let dir = std::env::temp_dir().join(format!("cst-server-images-{}", Uuid::new_v4()));
    let store = ImageStore::new(&dir);

    let valid_png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR";
    let b64_png = base64::engine::general_purpose::STANDARD.encode(valid_png);

    let refs = store
        .accept(
            "sess-img",
            &json!([{
                "mimeType": "image/png",
                "data": b64_png,
            }]),
        )
        .await
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].bytes, valid_png.len());

    let loaded = store.read("sess-img", &refs[0].id).await.unwrap();
    assert_eq!(loaded, valid_png);

    // Wrong magic header for image/png must be rejected
    let bad_b64 = base64::engine::general_purpose::STANDARD.encode(b"not-a-png-file");
    let err = store
        .accept(
            "sess-img",
            &json!([{
                "mimeType": "image/png",
                "data": bad_b64,
            }]),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AttachmentError::InvalidInput(_)));

    store.delete_session_attachments("sess-img").await;
    assert!(matches!(
        store.read("sess-img", &refs[0].id).await,
        Err(AttachmentError::NotFound)
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cold_start_inbox_recovery_preserves_newly_accepted_image_attachment() {
    struct ColdRecoveryExec;
    impl InboxExecutor for ColdRecoveryExec {
        fn is_busy(&self) -> bool {
            true
        }
        fn prompt(
            &self,
            _text: String,
            _images: Vec<cst_server::session::attachments::ImageRef>,
            _skill: Option<String>,
            _message_id: String,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'static>> {
            Box::pin(async { Ok(()) })
        }
        fn steer(
            &self,
            _text: String,
            _images: Vec<cst_server::session::attachments::ImageRef>,
            _skill: Option<String>,
            _message_id: String,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'static>> {
            Box::pin(async { Ok(()) })
        }
        fn was_accepted(&self, id: &str) -> bool {
            id == "old"
        }
    }

    let dir = std::env::temp_dir().join(format!("cst-server-cold-inbox-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let images = ImageStore::new(dir.join("attachments"));
    let sid = "cold-sess";
    let inbox = SessionInbox::new(&dir, sid, Arc::new(ColdRecoveryExec), None)
        .unwrap()
        .with_image_store(images.clone());
    // Seed an on-disk inbox containing a stale `delivering` item whose message was already accepted.
    let old = json!({
        "id": "old",
        "sequence": 1,
        "text": "seen",
        "delivery": "direct",
        "acceptedText": "seen",
        "acceptedDelivery": "queue",
        "status": "delivering",
        "images": [],
        "acceptedAt": 123
    });
    fs::write(
        inbox.file_path(),
        serde_json::to_vec(&json!({
            "version": 1,
            "nextSequence": 2,
            "items": [old],
            "paused": true
        }))
        .unwrap(),
    )
    .unwrap();

    // Immediately accept a brand-new message with an image BEFORE calling `snapshot()`.
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let raw_images = json!([{ "mimeType": "image/png", "data": png_b64 }]);
    let item = inbox
        .accept_with_raw_images("new-msg", "new", Delivery::Queue, &raw_images, None)
        .await
        .expect("cold-start accept must succeed");
    assert_eq!(item.images.len(), 1);
    let bytes = images
        .read(sid, &item.images[0].id)
        .await
        .expect("cold-start recovery pruning must NEVER delete newly accepted attachment");
    assert!(!bytes.is_empty());

    // Conflicting duplicate ID must fail without leaving orphan files behind.
    let err = inbox
        .accept_with_raw_images("old", "different", Delivery::Queue, &raw_images, None)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        cst_server::session::inbox::InboxError::Conflict(_)
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn steer_racing_natural_turn_end_rolls_back_to_pending_and_runs_ahead_of_queued_items() {
    struct TurnEndRaceExec {
        busy: AtomicBool,
        streaming: AtomicBool,
        steer_calls: std::sync::atomic::AtomicUsize,
        prompt_events: Mutex<Vec<String>>,
        accepted_ids: Mutex<Vec<String>>,
        fail_steer_with_turn_end: AtomicBool,
    }

    impl InboxExecutor for TurnEndRaceExec {
        fn is_busy(&self) -> bool {
            self.busy.load(Ordering::SeqCst)
        }
        fn is_streaming(&self) -> bool {
            self.streaming.load(Ordering::SeqCst)
        }
        fn prompt(
            &self,
            text: String,
            _images: Vec<ImageRef>,
            _skill: Option<String>,
            message_id: String,
        ) -> BoxFuture<'static, Result<(), String>> {
            self.accepted_ids.lock().unwrap().push(message_id.clone());
            self.prompt_events
                .lock()
                .unwrap()
                .push(format!("{message_id}:{text}"));
            Box::pin(async { Ok(()) })
        }
        fn steer(
            &self,
            _text: String,
            _images: Vec<ImageRef>,
            _skill: Option<String>,
            _message_id: String,
        ) -> BoxFuture<'static, Result<(), String>> {
            self.steer_calls.fetch_add(1, Ordering::SeqCst);
            let fail = self.fail_steer_with_turn_end.load(Ordering::SeqCst);
            // Simulate turn ending right as steer enters: streaming turns false while session is still settling (busy=true).
            self.streaming.store(false, Ordering::SeqCst);
            Box::pin(async move {
                if fail {
                    Err("本轮对话已结束，消息未插入。".to_owned())
                } else {
                    Ok(())
                }
            })
        }
        fn was_accepted(&self, id: &str) -> bool {
            self.accepted_ids.lock().unwrap().iter().any(|x| x == id)
        }
    }

    // Race A: `steer()` hits Err("本轮对话已结束，消息未插入。") while settling (`busy=true, streaming=false`).
    let dir_a = std::env::temp_dir().join(format!("cst-server-steer-race-a-{}", Uuid::new_v4()));
    let exec_a = Arc::new(TurnEndRaceExec {
        busy: AtomicBool::new(true),
        streaming: AtomicBool::new(true),
        steer_calls: std::sync::atomic::AtomicUsize::new(0),
        prompt_events: Mutex::new(Vec::new()),
        accepted_ids: Mutex::new(Vec::new()),
        fail_steer_with_turn_end: AtomicBool::new(true),
    });
    let inbox_a = SessionInbox::new(&dir_a, "race-a", exec_a.clone(), None).unwrap();
    inbox_a
        .accept("q-old", "older queued", Delivery::Queue, vec![], None)
        .await
        .unwrap();
    inbox_a
        .accept("q-steer", "promoted steer", Delivery::Steer, vec![], None)
        .await
        .unwrap();

    // Wait for steer rollback to Pending while session is still settling (busy=true, streaming=false).
    let rolled_back = wait_for_item_status(&inbox_a, "q-steer", ItemStatus::Pending).await;
    assert_eq!(rolled_back.items[1].error, None);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        exec_a.steer_calls.load(Ordering::SeqCst),
        1,
        "must not spin calling steer() while busy && !streaming"
    );

    // Once settlement finishes (`busy=false`), wake inbox -> promoted steer runs FIRST via prompt(), then older queue item.
    exec_a.busy.store(false, Ordering::SeqCst);
    inbox_a.wake();
    let _ = wait_for_item_status(&inbox_a, "q-steer", ItemStatus::Delivered).await;
    let _ = wait_for_item_status(&inbox_a, "q-old", ItemStatus::Delivered).await;
    assert_eq!(
        *exec_a.prompt_events.lock().unwrap(),
        vec![
            "q-steer:promoted steer".to_owned(),
            "q-old:older queued".to_owned(),
        ]
    );
    inbox_a.close().await;
    let _ = fs::remove_dir_all(&dir_a);

    // Race B: `steer()` returned Ok(()) (awaiting_steers), then turn settled naturally without consuming it (`!paused`).
    let dir_b = std::env::temp_dir().join(format!("cst-server-steer-race-b-{}", Uuid::new_v4()));
    let exec_b = Arc::new(TurnEndRaceExec {
        busy: AtomicBool::new(true),
        streaming: AtomicBool::new(true),
        steer_calls: std::sync::atomic::AtomicUsize::new(0),
        prompt_events: Mutex::new(Vec::new()),
        accepted_ids: Mutex::new(Vec::new()),
        fail_steer_with_turn_end: AtomicBool::new(false),
    });
    let inbox_b = SessionInbox::new(&dir_b, "race-b", exec_b.clone(), None).unwrap();
    inbox_b
        .accept("q-steer-b", "awaiting steer", Delivery::Steer, vec![], None)
        .await
        .unwrap();
    let _ = wait_for_item_status(&inbox_b, "q-steer-b", ItemStatus::Pending).await;
    exec_b.busy.store(false, Ordering::SeqCst);
    inbox_b.wake();
    let _ = wait_for_item_status(&inbox_b, "q-steer-b", ItemStatus::Delivered).await;
    assert_eq!(
        *exec_b.prompt_events.lock().unwrap(),
        vec!["q-steer-b:awaiting steer".to_owned()]
    );
    inbox_b.close().await;
    let _ = fs::remove_dir_all(&dir_b);
}

#[tokio::test]
async fn stop_while_steer_pending_or_delivering_demotes_or_fails_safely_and_preserves_images() {
    struct StopSteerExec {
        busy: AtomicBool,
        streaming: AtomicBool,
        prompt_events: Mutex<Vec<String>>,
        accepted_ids: Mutex<Vec<String>>,
    }

    impl InboxExecutor for StopSteerExec {
        fn is_busy(&self) -> bool {
            self.busy.load(Ordering::SeqCst)
        }
        fn is_streaming(&self) -> bool {
            self.streaming.load(Ordering::SeqCst)
        }
        fn prompt(
            &self,
            text: String,
            _images: Vec<ImageRef>,
            _skill: Option<String>,
            message_id: String,
        ) -> BoxFuture<'static, Result<(), String>> {
            self.accepted_ids.lock().unwrap().push(message_id.clone());
            self.prompt_events
                .lock()
                .unwrap()
                .push(format!("{message_id}:{text}"));
            Box::pin(async { Ok(()) })
        }
        fn steer(
            &self,
            _text: String,
            _images: Vec<ImageRef>,
            _skill: Option<String>,
            _message_id: String,
        ) -> BoxFuture<'static, Result<(), String>> {
            // Accepted into awaiting_steers, not yet committed to session JSONL.
            Box::pin(async { Ok(()) })
        }
        fn was_accepted(&self, id: &str) -> bool {
            self.accepted_ids.lock().unwrap().iter().any(|x| x == id)
        }
    }

    let dir = std::env::temp_dir().join(format!("cst-server-stop-steer-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let images = ImageStore::new(dir.join("attachments"));
    let exec = Arc::new(StopSteerExec {
        busy: AtomicBool::new(true),
        streaming: AtomicBool::new(true),
        prompt_events: Mutex::new(Vec::new()),
        accepted_ids: Mutex::new(Vec::new()),
    });
    let sid = "stop-steer-sess";
    let inbox = SessionInbox::new(&dir, sid, exec.clone(), None)
        .unwrap()
        .with_image_store(images.clone());

    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let raw_images = json!([{ "mimeType": "image/png", "data": png_b64 }]);
    let s1 = inbox
        .accept_with_raw_images(
            "steer-img",
            "with image",
            Delivery::Steer,
            &raw_images,
            None,
        )
        .await
        .unwrap();
    let img_id = s1.images[0].id.clone();
    let _ = wait_for_item_status(&inbox, "steer-img", ItemStatus::Delivering).await;

    // Match real Stop order (`routes/sessions.rs`): pause inbox BEFORE aborting the active stream.
    inbox.pause().await.unwrap();
    exec.streaming.store(false, Ordering::SeqCst);
    inbox.wake();

    let after_stop = wait_for_item_status(&inbox, "steer-img", ItemStatus::Failed).await;
    assert!(after_stop.paused);
    let bytes = images
        .read(sid, &img_id)
        .await
        .expect("Failed steer item's staged image must remain on disk for retry");
    assert!(!bytes.is_empty());

    // A not-yet-dispatched Pending+Steer item (e.g. during busy && !streaming settling/compacting)
    // must be demoted back to Pending+Queue on `pause()` so no spinning "打断中" row remains paused.
    let _ = inbox
        .accept(
            "steer-pending",
            "not dispatched yet",
            Delivery::Steer,
            vec![],
            None,
        )
        .await
        .unwrap();
    inbox.pause().await.unwrap();
    let paused_snap = inbox.snapshot().await.unwrap();
    let pending_item = paused_snap
        .items
        .iter()
        .find(|i| i.id == "steer-pending")
        .unwrap();
    assert_eq!(pending_item.status, ItemStatus::Pending);
    assert_eq!(
        pending_item.delivery,
        ItemDelivery::Queue,
        "pause() must demote Pending+Steer back to Queue so no spinning 打断中 remains while paused"
    );

    // User retries the failed steer item after session becomes idle -> executes cleanly.
    exec.busy.store(false, Ordering::SeqCst);
    inbox
        .change(
            "steer-img",
            paused_snap.version,
            QueueEdit {
                retry: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let _ = wait_for_item_status(&inbox, "steer-img", ItemStatus::Delivered).await;
    assert!(
        exec.prompt_events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "steer-img:with image")
    );

    inbox.close().await;
    let _ = fs::remove_dir_all(&dir);
}

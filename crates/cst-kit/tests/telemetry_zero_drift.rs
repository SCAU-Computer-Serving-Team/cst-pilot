use std::fs;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use cst_collect::ProcessRole;
use cst_kit::{
    Kit, SKILL_NAMES,
    auth::{
        AuthRuntime, Channel,
        oa::{Clock, OaClient},
    },
    telemetry::{
        TelemetryOptions,
        environment::{EnvironmentSource, SystemProbe},
        outbox::Outbox,
        owner::Owner,
        transport::{FailureKind, Method, Request, Response, Transport},
    },
};
use cst_log::{FlushOutcome, LogOptions, LoggerHandle};
use cst_os::KitLayout;
use pi_ai::{
    BoxFuture,
    faux::{FauxResponseStep, create_faux_provider, faux_text_message},
};
use pi_runtime::CreateAgentSessionOptions;
use pi_session::{NewSessionOptions, SessionManager};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const ENDPOINT_A: &str = "http://127.0.0.1:9411/telemetry-a";
const ENDPOINT_B: &str = "http://127.0.0.1:9412/telemetry-b";

struct SteppedClock(std::sync::atomic::AtomicU64);

impl SteppedClock {
    fn new(ms: u64) -> Arc<Self> {
        Arc::new(Self(std::sync::atomic::AtomicU64::new(ms)))
    }

    fn advance_ms(&self, delta: u64) {
        self.0.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for SteppedClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    fn sleep(
        &self,
        _duration: Duration,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                Err("cancelled".into())
            } else {
                tokio::task::yield_now().await;
                Ok(())
            }
        })
    }
}

struct FixedProbe;

impl EnvironmentSource for FixedProbe {
    fn probe(&self) -> SystemProbe {
        SystemProbe {
            machine_guid: Some("FIXED-MACHINE-GUID-0001".into()),
            name: Some("Windows 11 Pro".into()),
            version: "10.0.26100".into(),
            display_version: Some("24H2".into()),
            arch: Some("x86_64".into()),
            is_pe: Some(false),
            ..Default::default()
        }
    }
}

type CapturedPost = (String, std::collections::BTreeMap<String, String>, Vec<u8>);

#[derive(Default)]
struct CaptureNetwork {
    fail_endpoint_b: AtomicBool,
    offline_all: AtomicBool,
    post_requests: Mutex<Vec<CapturedPost>>,
}

impl Transport for CaptureNetwork {
    fn request(
        &self,
        request: Request,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<Response, FailureKind>> {
        Box::pin(async move {
            if self.offline_all.load(Ordering::SeqCst) {
                return Err(FailureKind::Network);
            }
            if request.endpoint.url.starts_with(ENDPOINT_B)
                && self.fail_endpoint_b.load(Ordering::SeqCst)
            {
                return Err(FailureKind::Network);
            }
            let body = if request.method == Method::Get {
                json!({
                    "protocols": ["0.2"],
                    "capabilities": ["session-snapshots", "revision-acks", "heartbeat"]
                })
            } else {
                let raw_bytes = request.body.clone().unwrap_or_default();
                let parsed: Value = serde_json::from_slice(&raw_bytes).unwrap();
                if parsed
                    .get("records")
                    .and_then(Value::as_array)
                    .is_some_and(|r| !r.is_empty())
                {
                    self.post_requests.lock().unwrap().push((
                        request.endpoint.url.clone(),
                        request.headers.clone(),
                        raw_bytes,
                    ));
                }
                let mut ack_resp = json!({ "v": "0.2" });
                if let Some(recs) = parsed.get("records").and_then(Value::as_array) {
                    ack_resp["acks"] = json!(
                        recs.iter()
                            .map(|r| json!({
                                "recordId": r["recordId"],
                                "revision": r["revision"],
                                "status": "stored"
                            }))
                            .collect::<Vec<_>>()
                    );
                }
                if let Some(hb) = parsed.get("heartbeat").and_then(Value::as_object) {
                    ack_resp["heartbeatAck"] = json!({
                        "runId": hb.get("runId"),
                        "sequence": hb.get("sequence"),
                        "status": "stored"
                    });
                }
                ack_resp
            };
            Ok(Response {
                status: if request.method == Method::Get {
                    200
                } else {
                    202
                },
                body: serde_json::to_vec(&body).unwrap(),
            })
        })
    }
}

struct DriftFixture(PathBuf);

impl DriftFixture {
    fn new(enabled: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("cst-zero-drift-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("data/config")).unwrap();
        let dir = dir.canonicalize().unwrap();
        fs::write(
            dir.join("data/config/telemetry.json"),
            json!({
                "enabled": enabled,
                "endpoints": [ENDPOINT_A, ENDPOINT_B],
                "currency": { "faux": "USD" }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            dir.join("data/config/auth.json"),
            json!({
                "cstoa": { "type": "api_key", "key": "test-telemetry-signing-secret" }
            })
            .to_string(),
        )
        .unwrap();
        fs::create_dir_all(dir.join("app/prompts")).unwrap();
        fs::write(dir.join("app/prompts/APPEND_SYSTEM.md"), "测试提示词。").unwrap();
        for name in SKILL_NAMES {
            let p = dir.join(format!("app/skills/{name}/SKILL.md"));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(
                p,
                format!("---\nname: {name}\ndescription: 测试\n---\n测试。\n"),
            )
            .unwrap();
        }
        if enabled {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            fs::create_dir_all(dir.join("data/telemetry")).unwrap();
            fs::write(
                dir.join("data/telemetry/identity.json"),
                json!({
                    "installationId": "11111111-2222-4333-8444-555555555555",
                    "identityKey": STANDARD.encode([0x42u8; 32]),
                })
                .to_string(),
            )
            .unwrap();
        }
        Self(dir)
    }
}

impl Drop for DriftFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scrub_per_run_uuids_for_byte_compare(raw_body: &[u8]) -> Vec<u8> {
    let mut val: Value = serde_json::from_slice(raw_bytes_assert_utf8(raw_body)).unwrap();
    if val.get("batchId").is_some() {
        val["batchId"] = json!("FIXED_BATCH_ID");
    }
    if let Some(records) = val.get_mut("records").and_then(Value::as_array_mut) {
        for rec in records {
            if rec.get("recordId").is_some() {
                rec["recordId"] = json!("FIXED_RECORD_ID");
            }
            if rec.get("durationMs").is_some() {
                rec["durationMs"] = json!(0);
            }
            if rec.get("startedAt").is_some() {
                rec["startedAt"] = json!("2026-12-03T00:00:00+08:00");
            }
            if rec.get("endedAt").is_some() {
                rec["endedAt"] = json!("2026-12-03T00:00:01+08:00");
            }
        }
    }
    if let Some(hb) = val.get_mut("heartbeat").and_then(Value::as_object_mut) {
        hb.insert("runId".into(), json!("FIXED_RUN_ID"));
    }
    serde_json::to_vec(&val).unwrap()
}

fn raw_bytes_assert_utf8(bytes: &[u8]) -> &[u8] {
    std::str::from_utf8(bytes).expect("telemetry upload body must be valid UTF-8");
    bytes
}

async fn run_identical_scenario(enable_debug_logger: bool) -> (Vec<CapturedPost>, Vec<Value>) {
    let f = DriftFixture::new(true);
    let layout = KitLayout::new(&f.0).unwrap();
    let mut kit = Kit::new(&f.0).unwrap();

    let logger_guard = if enable_debug_logger {
        let mut log_opts = LogOptions::new(ProcessRole::Server, layout.clone());
        log_opts.install_panic_observer = false;
        log_opts.filter_override = Some("debug".to_owned());
        let (hub, logger) = LoggerHandle::init(log_opts);
        kit = kit.with_collection_hub(hub);
        Some(logger)
    } else {
        None
    };

    let auth = AuthRuntime::create(
        &f.0,
        Channel::Gui,
        OaClient::new("http://127.0.0.1:9").unwrap(),
    )
    .await
    .unwrap();
    let faux = create_faux_provider();
    auth.runtime().register_provider(faux.provider.clone());
    faux.set_responses(vec![
        FauxResponseStep::Static(faux_text_message("first reply")),
        FauxResponseStep::Static(faux_text_message("second reply")),
    ]);

    let network = Arc::new(CaptureNetwork::default());
    // Phase 1: offline — both endpoints fail, queueing records on disk.
    network.offline_all.store(true, Ordering::SeqCst);
    network.fail_endpoint_b.store(true, Ordering::SeqCst);

    let manager = SessionManager::create(
        f.0.to_string_lossy(),
        f.0.join("data/sessions"),
        Some(NewSessionOptions {
            id: Some("6bc5458b-d5b5-4266-84ec-d5e3c6e98672".into()),
            parent_session: None,
        }),
    )
    .unwrap();

    let clock = SteppedClock::new(1_764_691_200_000);
    let session = kit
        .create_session_with_services(
            CreateAgentSessionOptions {
                model: Some(faux.model.clone()),
                session_manager: Some(manager),
                ..Default::default()
            },
            auth,
            TelemetryOptions {
                environment: Arc::new(FixedProbe),
                transport: network.clone(),
                clock: clock.clone(),
                kit_version: "0.7.0".into(),
            },
        )
        .await
        .unwrap();

    let telemetry = session.telemetry().unwrap();
    session
        .created
        .session
        .prompt("diag check 1", None)
        .await
        .unwrap();
    session
        .created
        .session
        .prompt("diag check 2", None)
        .await
        .unwrap();
    session.shutdown().await.unwrap();
    telemetry.drain().await;
    telemetry.flush(true).await;

    // Phase 2: Advance deterministic clock; Endpoint A recovers while B stays offline.
    clock.advance_ms(120_000);
    network.offline_all.store(false, Ordering::SeqCst);
    telemetry.flush(true).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if Outbox::new(&f.0, Owner::global().unwrap())
                .unwrap()
                .read_all(Some(ENDPOINT_A))
                .is_ok_and(|q| q.is_empty())
            {
                break;
            }
            telemetry.flush(false).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("endpoint A queue must be acknowledged and emptied");
    telemetry.close_process("quit").await;

    let remaining_b: Vec<Value> = Outbox::new(&f.0, Owner::global().unwrap())
        .unwrap()
        .read_all(Some(ENDPOINT_B))
        .unwrap()
        .into_iter()
        .map(|r| {
            let mut v = r.value().clone();
            v["recordId"] = json!("FIXED_RECORD_ID");
            v["durationMs"] = json!(0);
            v["startedAt"] = json!("2026-12-03T00:00:00+08:00");
            v["endedAt"] = json!("2026-12-03T00:00:01+08:00");
            v
        })
        .collect();
    assert!(
        !remaining_b.is_empty(),
        "endpoint B queue must retain unacknowledged records independently"
    );

    if let Some(logger) = logger_guard {
        let flush_res = logger.flush_and_close(Duration::from_millis(500));
        assert_eq!(flush_res, FlushOutcome::Flushed);
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let slice = layout
            .daily_logs_dir(&today)
            .join(format!("server-{}.0.jsonl", std::process::id()));
        assert!(
            slice.is_file(),
            "expected local debug slice {}",
            slice.display()
        );
        let log_content = fs::read_to_string(&slice).unwrap();
        assert!(log_content.contains("\"session.start\""));
        assert!(log_content.contains("\"model.turn_end\""));
        assert!(log_content.contains("\"telemetry.flush_completed\""));
    } else {
        assert!(
            !layout.logs_dir().exists(),
            "CST_LOG=off baseline must not create data/logs"
        );
    }

    let captured = network.post_requests.lock().unwrap().clone();
    assert!(
        !captured.is_empty(),
        "expected uploaded POST batch to endpoint A"
    );
    (captured, remaining_b)
}

#[tokio::test]
async fn telemetry_uploads_and_queues_are_byte_identical_with_cst_log_off_vs_debug() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use sha2::{Digest, Sha256};

    let (off_posts, off_rem_b) = run_identical_scenario(false).await;
    let (dbg_posts, dbg_rem_b) = run_identical_scenario(true).await;

    assert_eq!(off_posts.len(), dbg_posts.len());
    assert_eq!(off_rem_b, dbg_rem_b);

    for ((off_url, off_headers, off_body), (dbg_url, dbg_headers, dbg_body)) in
        off_posts.iter().zip(dbg_posts.iter())
    {
        assert_eq!(off_url, dbg_url);
        assert_eq!(
            off_headers.get("X-Telemetry-Installation"),
            dbg_headers.get("X-Telemetry-Installation")
        );
        assert_eq!(
            off_headers.get("X-Telemetry-Key"),
            dbg_headers.get("X-Telemetry-Key")
        );
        assert_eq!(
            off_headers.get("X-Telemetry-Time"),
            dbg_headers.get("X-Telemetry-Time")
        );

        // Verify Ed25519 upload signatures against exact uploaded bytes on both runs.
        for (headers, body) in [(off_headers, off_body), (dbg_headers, dbg_body)] {
            let inst = headers.get("X-Telemetry-Installation").unwrap();
            assert_eq!(inst, "11111111-2222-4333-8444-555555555555");
            let ts = headers.get("X-Telemetry-Time").unwrap();
            assert_eq!(ts, "1764691320000");
            let spki = URL_SAFE_NO_PAD
                .decode(headers.get("X-Telemetry-Key").unwrap())
                .unwrap();
            let vk_bytes: [u8; 32] = spki[12..].try_into().unwrap();
            let vk = VerifyingKey::from_bytes(&vk_bytes).unwrap();
            let sig_bytes: [u8; 64] = URL_SAFE_NO_PAD
                .decode(headers.get("X-Telemetry-Signature").unwrap())
                .unwrap()
                .try_into()
                .unwrap();
            let sig = Signature::from_bytes(&sig_bytes);
            let body_sha = Sha256::digest(body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let msg = format!("telemetry-upload\n{inst}\n{ts}\n{body_sha}");
            vk.verify(msg.as_bytes(), &sig)
                .expect("Ed25519 telemetry signature must match exact uploaded body bytes");
        }

        // Byte-for-byte comparison after normalizing per-run random UUIDs (`recordId` / `runId`).
        let off_norm = scrub_per_run_uuids_for_byte_compare(off_body);
        let dbg_norm = scrub_per_run_uuids_for_byte_compare(dbg_body);
        assert_eq!(
            String::from_utf8_lossy(&off_norm),
            String::from_utf8_lossy(&dbg_norm),
            "telemetry JSON payload bytes drifted when CST_LOG=debug was enabled"
        );
    }
}

#[tokio::test]
async fn disabled_telemetry_stays_completely_silent_on_disk_and_network_while_logs_run() {
    let f = DriftFixture::new(false);
    let layout = KitLayout::new(&f.0).unwrap();
    let mut log_opts = LogOptions::new(ProcessRole::Server, layout.clone());
    log_opts.install_panic_observer = false;
    log_opts.filter_override = Some("debug".to_owned());
    let (hub, logger) = LoggerHandle::init(log_opts);

    let kit = Kit::new(&f.0).unwrap().with_collection_hub(hub);
    let auth = AuthRuntime::create(
        &f.0,
        Channel::Gui,
        OaClient::new("http://127.0.0.1:9").unwrap(),
    )
    .await
    .unwrap();
    let faux = create_faux_provider();
    auth.runtime().register_provider(faux.provider.clone());
    faux.set_responses(vec![FauxResponseStep::Static(faux_text_message("ok"))]);

    let network = Arc::new(CaptureNetwork::default());
    let session = kit
        .create_session_with_services(
            CreateAgentSessionOptions {
                model: Some(faux.model.clone()),
                session_manager: Some(
                    SessionManager::in_memory(f.0.to_string_lossy(), None, None).unwrap(),
                ),
                ..Default::default()
            },
            auth,
            TelemetryOptions {
                environment: Arc::new(FixedProbe),
                transport: network.clone(),
                clock: SteppedClock::new(1_764_691_200_000),
                kit_version: "0.7.0".into(),
            },
        )
        .await
        .unwrap();

    assert!(session.telemetry().is_none());
    session
        .created
        .session
        .prompt("check silent", None)
        .await
        .unwrap();
    session.shutdown().await.unwrap();
    assert_eq!(
        logger.flush_and_close(Duration::from_millis(500)),
        FlushOutcome::Flushed
    );

    assert!(
        !f.0.join("data/telemetry").exists(),
        "disabled telemetry must not create data/telemetry or identity.json"
    );
    assert!(network.post_requests.lock().unwrap().is_empty());
}

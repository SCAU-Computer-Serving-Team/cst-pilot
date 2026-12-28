use crate::common::{TempDir, write_kit_resources};
use std::fs;
use std::path::PathBuf;

use cst_kit::auth::{AuthRuntime, Channel, oa::OaClient};
use cst_kit::telemetry::TelemetryOptions;
use cst_kit::update::service::UpdateOptions;
use cst_kit::{Kit, KitHost};
use cst_server::{RunningServer, ServerConfig};
use serde_json::{Value, json};

fn test_kit_dir() -> TempDir {
    let dir = TempDir::new("cst-server-usage");
    let root = &dir.0;
    write_kit_resources(root);
    fs::create_dir_all(root.join("data/config")).unwrap();
    dir
}

async fn start_server(fixture: &TempDir) -> RunningServer {
    let oa = OaClient::new("https://oa.example").unwrap();
    let kit = Kit::new(&fixture.0).unwrap();
    let auth = AuthRuntime::create(&fixture.0, Channel::Gui, oa)
        .await
        .unwrap();
    let host = KitHost::new(
        kit,
        auth,
        TelemetryOptions::default(),
        UpdateOptions::Disabled,
    )
    .await
    .unwrap();
    let mut cfg = ServerConfig::new(&fixture.0);
    cfg.port = Some(0);
    cfg.cwd = Some(fixture.0.clone());
    cfg.acquire_instance_lock = false;
    RunningServer::start(host, cfg).await.unwrap()
}

fn build_branching_session_jsonl(session_id: &str, cwd: &str) -> String {
    let lines = vec![
        json!({
            "type": "session",
            "version": 3,
            "id": session_id,
            "timestamp": "2026-11-24T00:00:00.000Z",
            "cwd": cwd,
        }),
        json!({
            "type": "model_change",
            "id": "m0",
            "parentId": null,
            "timestamp": "2026-11-24T00:00:00.100Z",
            "provider": "deepseek",
            "modelId": "deepseek-flash",
        }),
        json!({
            "type": "message",
            "id": "u1",
            "parentId": "m0",
            "timestamp": "2026-11-24T00:00:01.000Z",
            "message": {
                "role": "user",
                "content": "问题 1",
                "timestamp": 1000
            }
        }),
        json!({
            "type": "message",
            "id": "a1",
            "parentId": "u1",
            "timestamp": "2026-11-24T00:00:02.000Z",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "分支 A 回复"}],
                "api": "openai-completions",
                "provider": "deepseek",
                "model": "deepseek-flash",
                "usage": {
                    "input": 2000,
                    "output": 200,
                    "cacheRead": 2000,
                    "cacheWrite": 0,
                    "totalTokens": 4200,
                    "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
                },
                "stopReason": "stop",
                "timestamp": 2000
            }
        }),
        // Side branch off u1 with a different cache hit rate (80%).
        json!({
            "type": "message",
            "id": "a1b",
            "parentId": "u1",
            "timestamp": "2026-11-24T00:00:02.500Z",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "分支 B 回复"}],
                "api": "openai-completions",
                "provider": "deepseek",
                "model": "deepseek-flash",
                "usage": {
                    "input": 1000,
                    "output": 100,
                    "cacheRead": 4000,
                    "cacheWrite": 0,
                    "totalTokens": 5100,
                    "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
                },
                "stopReason": "stop",
                "timestamp": 2500
            }
        }),
        // Continue on branch A -> compaction -> post-compaction reply (81.16%).
        json!({
            "type": "compaction",
            "id": "c1",
            "parentId": "a1",
            "timestamp": "2026-11-24T00:00:03.000Z",
            "summary": "压缩摘要",
            "firstKeptEntryId": "a1",
            "tokensBefore": 21071
        }),
        json!({
            "type": "message",
            "id": "u2",
            "parentId": "c1",
            "timestamp": "2026-11-24T00:00:04.000Z",
            "message": {
                "role": "user",
                "content": "压缩后的新问题",
                "timestamp": 4000
            }
        }),
        json!({
            "type": "message",
            "id": "a2",
            "parentId": "u2",
            "timestamp": "2026-11-24T00:00:05.000Z",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "压缩后的新回复"}],
                "api": "openai-completions",
                "provider": "deepseek",
                "model": "deepseek-flash",
                "usage": {
                    "input": 1307,
                    "output": 136,
                    "cacheRead": 5632,
                    "cacheWrite": 0,
                    "totalTokens": 7075,
                    "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
                },
                "stopReason": "stop",
                "timestamp": 5000
            }
        }),
    ];
    lines
        .into_iter()
        .map(|v| serde_json::to_string(&v).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[tokio::test]
async fn session_usage_endpoint_tracks_active_branch_and_compaction_boundaries() {
    let fixture = test_kit_dir();
    let server = start_server(&fixture).await;
    let client = reqwest::Client::new();
    let host_header = format!("127.0.0.1:{}", server.port());
    let auth_header = format!("Bearer {}", server.app_token());

    let session_id = "01a20927-1668-71fb-b50e-f0001f03f3be";
    let clean_cwd_str = fixture
        .0
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or_else(|| fixture.0.to_string_lossy().into_owned());
    let clean_cwd = PathBuf::from(&clean_cwd_str);
    let session_dir =
        pi_runtime::get_default_session_dir_in(&clean_cwd, &clean_cwd.join("data/sessions"));
    fs::create_dir_all(&session_dir).unwrap();
    let session_file = session_dir.join(format!("2026-11-24T00-00-00-000Z_{session_id}.jsonl"));
    // A regular session open repairs this tail; the read-only usage endpoint must leave it alone.
    let mut original = format!(
        "{}\n{{\"type\":",
        build_branching_session_jsonl(session_id, &clean_cwd_str)
    )
    .into_bytes();
    original.push(0xff);
    fs::write(&session_file, &original).unwrap();

    // 1. Default leaf is `a2` (post-compaction reply on branch A): 5632 / (1307 + 5632)
    let resp = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["sessionId"], session_id);
    assert_eq!(body["leafId"], "a2");
    assert_eq!(fs::read(&session_file).unwrap(), original);
    assert_eq!(body["usage"]["scope"], "last_assistant");
    assert_eq!(body["usage"]["sourceEntryId"], "a2");
    let expected_a2 = 5632.0 / (1307.0 + 5632.0);
    assert!((body["usage"]["cacheHitRate"].as_f64().unwrap() - expected_a2).abs() < 1e-9);
    assert_eq!(body["contextUsage"]["tokens"], 7075);

    let head = client
        .head(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert!(head.bytes().await.unwrap().is_empty());
    assert_eq!(fs::read(&session_file).unwrap(), original);
    assert_eq!(server.state.pool.active_slot_count().await, 0);

    // The regular session index requires UTF-8; keep its fixture's tail truncated but valid UTF-8.
    original.pop();
    fs::write(&session_file, original).unwrap();

    // 2. Navigate tree to `c1` (compaction boundary with no post-compaction assistant reply) -> null cacheHitRate & heuristic estimated tokens
    let nav_c1 = client
        .post(format!(
            "{}/api/sessions/{session_id}/tree/navigate",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .header("Idempotency-Key", "nav-c1")
        .json(&json!({ "entryId": "c1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(nav_c1.status(), 200);

    let after_c1: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_c1["leafId"], "c1");
    assert!(after_c1["usage"]["cacheHitRate"].is_null());
    assert!(after_c1["contextUsage"]["tokens"].as_u64().unwrap() > 0);
    assert_eq!(after_c1["contextUsage"]["source"], "estimated");
    assert!(
        after_c1["contextUsage"]["breakdown"]["compactionSummary"]
            .as_u64()
            .unwrap()
            > 0
    );

    // 3. Navigate tree to side branch `a1b`: must reflect branch B (80%), never mixing branch A!
    let nav_a1b = client
        .post(format!(
            "{}/api/sessions/{session_id}/tree/navigate",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .header("Idempotency-Key", "nav-a1b")
        .json(&json!({ "entryId": "a1b" }))
        .send()
        .await
        .unwrap();
    assert_eq!(nav_a1b.status(), 200);

    let after_a1b: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_a1b["leafId"], "a1b");
    assert_eq!(after_a1b["usage"]["sourceEntryId"], "a1b");
    assert!((after_a1b["usage"]["cacheHitRate"].as_f64().unwrap() - 0.8).abs() < 1e-9);
    assert_eq!(after_a1b["contextUsage"]["tokens"], 5100);

    // 4. Navigate tree to root user message `u1`: no prior assistant reply -> null cacheHitRate
    let nav_u1 = client
        .post(format!(
            "{}/api/sessions/{session_id}/tree/navigate",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .header("Idempotency-Key", "nav-u1")
        .json(&json!({ "entryId": "u1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(nav_u1.status(), 200);

    let after_u1: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(after_u1["usage"]["cacheHitRate"].is_null());

    server.shutdown().await;
}

#[tokio::test]
async fn cold_usage_ignores_linked_transcripts_and_rejects_duplicate_ids() {
    let fixture = test_kit_dir();
    let server = start_server(&fixture).await;
    let session_id = "01a20927-1668-71fb-b50e-f0001f03f3bf";
    let session_dir = fixture.0.join("data/sessions/project");
    fs::create_dir_all(&session_dir).unwrap();
    let external = fixture.0.join("outside-sessions.jsonl");
    let transcript = build_branching_session_jsonl(session_id, &fixture.0.to_string_lossy());
    fs::write(&external, &transcript).unwrap();
    let first = session_dir.join("one.jsonl");
    fs::hard_link(&external, &first).unwrap();
    let client = reqwest::Client::new();
    let request = || {
        client
            .get(format!(
                "{}/api/sessions/{session_id}/usage",
                server.base_url()
            ))
            .header("Host", format!("127.0.0.1:{}", server.port()))
            .bearer_auth(server.app_token())
    };
    assert_eq!(request().send().await.unwrap().status(), 404);
    fs::remove_file(&first).unwrap();
    fs::write(&first, &transcript).unwrap();
    assert_eq!(request().send().await.unwrap().status(), 200);
    fs::write(session_dir.join("two.jsonl"), &transcript).unwrap();
    assert_eq!(request().send().await.unwrap().status(), 404);
    assert_eq!(server.state.pool.active_slot_count().await, 0);
    server.shutdown().await;
}

#[tokio::test]
async fn settings_persist_keyboard_focus_style_for_desktop_and_web() {
    let fixture = test_kit_dir();
    let server = start_server(&fixture).await;
    let client = reqwest::Client::new();
    let host_header = format!("127.0.0.1:{}", server.port());
    let auth_header = format!("Bearer {}", server.app_token());

    // Desktop settings default to `brackets`, persist `rail`, and round-trip cleanly.
    let initial_app: Value = client
        .get(format!("{}/api/app/settings", server.base_url()))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial_app["keyboardFocusStyle"], "brackets");

    let patched_app: Value = client
        .patch(format!("{}/api/app/settings", server.base_url()))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .json(&json!({ "keyboardFocusStyle": "rail" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched_app["keyboardFocusStyle"], "rail");

    // Web settings default to `brackets` and support updating `keyboardFocusStyle` independently of `theme`.
    let initial_web: Value = client
        .get(format!("{}/api/settings", server.base_url()))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial_web["theme"], "light");
    assert_eq!(initial_web["keyboardFocusStyle"], "brackets");

    let patched_web: Value = client
        .patch(format!("{}/api/settings", server.base_url()))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .header("Idempotency-Key", "web-kbd-rail")
        .json(&json!({ "keyboardFocusStyle": "rail" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched_web["theme"], "light");
    assert_eq!(patched_web["keyboardFocusStyle"], "rail");

    let bad_web = client
        .patch(format!("{}/api/settings", server.base_url()))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .header("Idempotency-Key", "web-kbd-invalid")
        .json(&json!({ "keyboardFocusStyle": "glow" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_web.status(), 400);

    server.shutdown().await;
}

#[tokio::test]
async fn insights_overview_session_and_usage_totals_http_contract() {
    let fixture = test_kit_dir();
    let server = start_server(&fixture).await;
    let client = reqwest::Client::new();
    let host_header = format!("127.0.0.1:{}", server.port());
    let auth_header = format!("Bearer {}", server.app_token());

    let session_id = "01a20927-1668-71fb-b50e-f0001f03f3bf";
    let clean_cwd_str = fixture
        .0
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or_else(|| fixture.0.to_string_lossy().into_owned());
    let clean_cwd = PathBuf::from(&clean_cwd_str);
    let session_dir =
        pi_runtime::get_default_session_dir_in(&clean_cwd, &clean_cwd.join("data/sessions"));
    fs::create_dir_all(&session_dir).unwrap();
    let session_file = session_dir.join(format!("2026-11-24T00-00-00-000Z_{session_id}.jsonl"));
    fs::write(
        &session_file,
        build_branching_session_jsonl(session_id, &clean_cwd_str),
    )
    .unwrap();

    // 1. `/api/sessions/:id/usage` exposes `sessionTotals` alongside `usage` & `contextUsage`.
    let usage_body: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(usage_body["sessionTotals"]["cstoaUsed"], false);
    assert!(usage_body["sessionTotals"]["apiCost"]["cny"].is_number());
    assert!(usage_body["sessionTotals"]["cacheHitRate"].is_number());

    // 2. `/api/insights/overview` aggregates local sessions & filters by date.
    let overview_resp = client
        .get(format!(
            "{}/api/insights/overview?date=2026-11-24&tzOffsetMinutes=0",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(overview_resp.status(), 200);
    let overview: Value = overview_resp.json().await.unwrap();
    assert_eq!(overview["range"]["sessionCount"], 1);
    assert!(overview["kpi"]["totalTokens"].as_u64().unwrap() > 0);
    assert_eq!(overview["cstoa"]["usedInRange"], false);
    assert!(overview["cstoa"]["balance"].is_null());
    assert_eq!(overview["activityHeatmap"].as_array().unwrap().len(), 182);
    assert_eq!(overview["tokenComposition"].as_array().unwrap().len(), 8);
    assert_eq!(
        overview["timeBreakdown"]["segments"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(overview["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(overview["sessions"][0]["id"], session_id);

    let empty_day: Value = client
        .get(format!(
            "{}/api/insights/overview?date=2026-11-25&tzOffsetMinutes=0",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty_day["range"]["sessionCount"], 0);

    // 3. `/api/insights/sessions/:id` returns capacity, evolution, breakdown groups, DNA, and steps.
    let detail_resp = client
        .get(format!(
            "{}/api/insights/sessions/{session_id}",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(detail_resp.status(), 200);
    let detail: Value = detail_resp.json().await.unwrap();
    assert_eq!(detail["sessionId"], session_id);
    assert_eq!(detail["capacity"]["reserveCompactTokens"], 16384);
    assert_eq!(detail["cstoa"]["used"], false);
    assert!(!detail["branches"].as_array().unwrap().is_empty());
    assert!(!detail["evolution"].as_array().unwrap().is_empty());
    assert!(!detail["breakdownGroups"].as_array().unwrap().is_empty());
    assert!(!detail["dna"].as_array().unwrap().is_empty());
    assert!(!detail["steps"].as_array().unwrap().is_empty());

    // 4. Unknown session ID returns 404.
    let not_found = client
        .get(format!(
            "{}/api/insights/sessions/does-not-exist",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(not_found.status(), 404);

    // 5. Invalid date / out-of-range tzOffsetMinutes returns 400 (R3-P2-01).
    let bad_date = client
        .get(format!(
            "{}/api/insights/overview?date=2026-02-30&tzOffsetMinutes=0",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_date.status(), 400);

    let bad_tz = client
        .get(format!(
            "{}/api/insights/overview?tzOffsetMinutes=9999",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_tz.status(), 400);

    // 6. Explicit empty query parameters must be rejected with 400 (R3-P2-01).
    for url in [
        format!("{}/api/insights/overview?from=", server.base_url()),
        format!("{}/api/insights/overview?to=", server.base_url()),
        format!("{}/api/insights/overview?date=", server.base_url()),
        format!(
            "{}/api/insights/overview?tzOffsetMinutes=",
            server.base_url()
        ),
        format!(
            "{}/api/insights/sessions/{session_id}?leafId=",
            server.base_url()
        ),
    ] {
        let resp = client
            .get(&url)
            .header("Host", &host_header)
            .header("Authorization", &auth_header)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            400,
            "explicit empty param must return 400: {url}"
        );
    }

    // 7. R3-P0-02: Duplicate session ID where one file has leading blank lines must be rejected
    // consistently by BOTH overview and detail; an invalid header ID file must not break overview.
    let dup_id = "01a20927-1668-71fb-b50e-f0001f03f3c0";
    let dup_jsonl = build_branching_session_jsonl(dup_id, &clean_cwd_str);
    fs::write(
        session_dir.join(format!("2026-11-24T00-01-00-000Z_{dup_id}.jsonl")),
        &dup_jsonl,
    )
    .unwrap();
    fs::write(
        session_dir.join(format!("2026-11-24T00-02-00-000Z_{dup_id}_dup.jsonl")),
        format!("\n   \n{dup_jsonl}"),
    )
    .unwrap();
    fs::write(
        session_dir.join("2026-11-24T00-03-00-000Z_invalid_id.jsonl"),
        format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":\"../bad-id\",\"timestamp\":\"2026-11-24T00:00:00.000Z\",\"cwd\":\"{}\"}}\n",
            clean_cwd_str.replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let overview_after_dup: Value = client
        .get(format!(
            "{}/api/insights/overview?date=2026-11-24&tzOffsetMinutes=0",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let returned_ids: Vec<&str> = overview_after_dup["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(
        returned_ids,
        vec![session_id],
        "duplicate ID with leading blank line must be excluded and invalid ID must not break overview"
    );

    let dup_detail = client
        .get(format!(
            "{}/api/insights/sessions/{dup_id}",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(dup_detail.status(), 404);

    // 8. R3-P0-02 (loaded slot): Load `session_id` into memory via GET /api/sessions/:id,
    // verify /api/models?sessionId matches /usage (R1-P1-02), then drop a duplicate JSONL
    // with the same ID into another project directory and confirm ALL THREE endpoints
    // (/usage, /api/insights/overview, /api/insights/sessions/:id) reject/exclude it!
    let load_resp = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(load_resp.status(), 200);

    let models_with_sess: Value = client
        .get(format!(
            "{}/api/models?sessionId={session_id}",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let usage_before_dup: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        models_with_sess["contextUsage"]["breakdown"],
        usage_before_dup["contextUsage"]["breakdown"],
        "R1-P1-02: /api/models?sessionId must share context_monitor verified breakdown with /usage"
    );

    let other_proj_dir = server
        .state
        .kit_root()
        .join("data")
        .join("sessions")
        .join("other-project");
    fs::create_dir_all(&other_proj_dir).unwrap();
    fs::write(
        other_proj_dir.join(format!("2026-11-24T00-09-00-000Z_{session_id}.jsonl")),
        build_branching_session_jsonl(session_id, &clean_cwd_str),
    )
    .unwrap();

    let usage_after_dup = client
        .get(format!(
            "{}/api/sessions/{session_id}/usage",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(
        usage_after_dup.status(),
        404,
        "loaded session slot must still reject duplicate disk session ID on /usage"
    );

    let detail_after_dup = client
        .get(format!(
            "{}/api/insights/sessions/{session_id}",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(
        detail_after_dup.status(),
        404,
        "loaded session slot must still reject duplicate disk session ID on /api/insights/sessions/:id"
    );

    let overview_after_loaded_dup: Value = client
        .get(format!(
            "{}/api/insights/overview?date=2026-11-24&tzOffsetMinutes=0",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        overview_after_loaded_dup["sessions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "loaded session slot with duplicate disk ID must also be excluded from overview"
    );

    server.shutdown().await;
}

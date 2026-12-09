use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chrono::Local;
use cst_kit::runbook::{
    DirectoryLock, RunbookStore,
    model::{DeliverInput, Plan, PlanInput, RunbookToolInput},
};
use pi_agent::AgentMessage;
use pi_ai::{
    AssistantMessage, ContentBlock, StopReason, TextContent, ToolCall, ToolResultMessage,
    UserContentBlock,
};
use pi_session::{SessionEntry, SessionMessageEntry};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cst-step3-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        Self(root.canonicalize().unwrap())
    }
    fn store(&self) -> RunbookStore {
        RunbookStore::new(&self.0).unwrap()
    }
    fn path(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.0.join(relative)
    }
    fn put(&self, relative: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
    fn today_dir(&self) -> PathBuf {
        let day = Local::now().format("%Y-%m-%d").to_string();
        self.path(format!("artifacts/{day}/runbook"))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn input() -> Value {
    json!({"title":"清理临时文件","level":"safe","items":[
        {"summary":"清理指定测试目录的缓存，已打开的文件可能无法删除。","command":"  echo manual-only  ","shell":"powershell"}
    ]})
}
fn decode<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}
fn file(result: &Value) -> PathBuf {
    PathBuf::from(result["runbook"]["file"].as_str().unwrap())
}
fn entries(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}
fn make_branch_with_plan(plan: &Value) -> Vec<SessionEntry> {
    let model = pi_ai::builtin_providers()
        .into_iter()
        .find(|p| p.id() == "openai")
        .unwrap()
        .get_models()
        .pop()
        .unwrap();
    let mut assistant = AssistantMessage::new_pending(&model);
    assistant.content = vec![ContentBlock::ToolCall(ToolCall {
        id: "tc-1".to_owned(),
        name: "runbook".to_owned(),
        arguments: json!({"action":"plan"}).as_object().unwrap().clone(),
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })];
    assistant.stop_reason = StopReason::ToolUse;
    vec![
        SessionEntry::Message(SessionMessageEntry {
            id: "a1".into(),
            parent_id: None,
            timestamp: "2026-12-09T00:00:00Z".into(),
            message: AgentMessage::Assistant(assistant),
        }),
        SessionEntry::Message(SessionMessageEntry {
            id: "t1".into(),
            parent_id: Some("a1".into()),
            timestamp: "2026-12-09T00:00:01Z".into(),
            message: AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-1".into(),
                tool_name: "runbook".into(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(plan.clone()),
                is_error: false,
                timestamp: 1,
                usage: None,
                nested_calls: None,
                duration_ms: Some(1),
            }),
        }),
    ]
}

#[tokio::test]
async fn plan_creates_distinct_ephemeral_runbooks_without_writing_data_plans() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let first = store
        .plan(decode(input()), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first["runbook"]["action"], "planned");
    assert_eq!(first["runbook"]["version"], 1);
    assert_eq!(first["runbook"]["items"], 1);
    assert_eq!(first["runbook"]["commands"][0]["admin"], false);
    assert_eq!(
        first["runbook"]["commands"][0]["command"],
        "echo manual-only"
    );
    assert!(!fixture.path("data/plans").exists());
    assert!(!fixture.path("artifacts").exists());

    let second = store
        .plan(decode(input()), CancellationToken::new())
        .await
        .unwrap();
    assert_ne!(
        first["runbook"]["runbookId"],
        second["runbook"]["runbookId"]
    );

    let plan_snapshot: Plan = serde_json::from_value(first["runbook"].clone()).unwrap();
    let exported = store
        .export_plan_snapshot(plan_snapshot, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(exported["runbook"]["action"], "exported");
    assert!(file(&exported).is_file());
    assert!(!fixture.path("data/plans").exists());
}

#[tokio::test]
async fn repeated_export_uses_snapshot_time_and_preserves_manual_edits() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut plan = store
        .plan(decode(input()), CancellationToken::new())
        .await
        .unwrap();
    plan["runbook"]["timeText"] = json!("2024-02-29 23:59");
    plan["runbook"]["createdAt"] = json!("2024-03-01T07:59:00.000Z");
    let branch = make_branch_with_plan(&plan);
    let deliver = DeliverInput {
        runbook_id: plan["runbook"]["runbookId"].as_str().unwrap().to_owned(),
    };
    let first = store
        .deliver_in_branch(deliver, &branch, CancellationToken::new())
        .await
        .unwrap();
    let path = file(&first);
    let bytes = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let second = fixture
        .store()
        .deliver_in_branch(
            DeliverInput {
                runbook_id: plan["runbook"]["runbookId"].as_str().unwrap().to_owned(),
            },
            &branch,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .contains("2024-02-29 23:59")
    );
    fs::write(&path, "队员现场补充").unwrap();
    assert!(
        store
            .deliver_in_branch(
                DeliverInput {
                    runbook_id: plan["runbook"]["runbookId"].as_str().unwrap().to_owned(),
                },
                &branch,
                CancellationToken::new(),
            )
            .await
            .unwrap_err()
            .contains("被修改")
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "队员现场补充");
}

#[tokio::test]
async fn legacy_plan_in_data_plans_remains_readonly_exportable_while_outbox_is_ignored() {
    let fixture = Fixture::new();
    let id = uuid::Uuid::new_v4().to_string();
    let today = Local::now().format("%Y-%m-%d").to_string();
    let raw = json!({"runbookId":id,"version":7,"day":today,"createdAt":"2026-01-01T00:00:00.000Z",
    "timeText":"2026-01-01 08:00","title":"已有方案","level":"low","commands":[
        {"summary":"保留已有配置，需手动核对。","command":"echo existing","shell":"cmd"}
    ]});
    // Legacy `outbox/.plans` is completely ignored.
    let legacy_id = uuid::Uuid::new_v4().to_string();
    fixture.put(
        format!("outbox/.plans/{legacy_id}/v7.json"),
        serde_json::to_vec(&raw).unwrap(),
    );
    assert!(
        fixture
            .store()
            .deliver(
                decode(json!({"runbookId":legacy_id})),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let legacy = fixture.put(
        format!("data/plans/{id}/v7.json"),
        serde_json::to_vec(&raw).unwrap(),
    );
    let mut newer = raw.clone();
    newer["runbookId"] = json!(id);
    newer["version"] = json!(8);
    newer["title"] = json!("其他分支的版本");
    fixture.put(
        format!("data/plans/{id}/v8.json"),
        serde_json::to_vec(&newer).unwrap(),
    );
    let store = fixture.store();
    let request = || decode(json!({"runbookId":id}));
    assert!(
        store
            .deliver(request(), CancellationToken::new())
            .await
            .is_err()
    );
    let branch = make_branch_with_plan(&json!({ "runbook": {"runbookId": id, "version": 7} }));
    let delivered = store
        .deliver_in_branch(request(), &branch, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(delivered["runbook"]["commands"][0]["admin"], false);
    assert_eq!(delivered["runbook"]["version"], 7);
    assert_eq!(delivered["runbook"]["title"], "已有方案");
    let listed = store
        .execute_in_branch(
            decode(json!({"action": "list"})),
            &branch,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(listed["runbook"]["items"][0]["title"], "已有方案");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(legacy).unwrap()).unwrap(),
        raw
    );
}

#[tokio::test]
async fn invalid_snapshot_dates_and_identifiers_cannot_redirect_exports() {
    for (field, value) in [
        ("day", json!("../../outside")),
        ("runbookId", json!("../other")),
        ("version", json!(0)),
    ] {
        let fixture = Fixture::new();
        let store = fixture.store();
        let plan = store
            .plan(decode(input()), CancellationToken::new())
            .await
            .unwrap();
        let mut parsed: Plan = serde_json::from_value(plan["runbook"].clone()).unwrap();
        match field {
            "day" => parsed.day = value.as_str().unwrap().to_owned(),
            "runbookId" => parsed.runbook_id = value.as_str().unwrap().to_owned(),
            "version" => parsed.version = value.as_u64().unwrap(),
            _ => unreachable!(),
        }
        assert!(
            store
                .export_plan_snapshot(parsed, CancellationToken::new())
                .await
                .is_err(),
            "{field}"
        );
        assert!(!fixture.path("artifacts").exists());
    }
}

#[tokio::test]
async fn validation_rejects_multiline_out_of_range_and_mismatched_action_fields() {
    let fixture = Fixture::new();
    let store = fixture.store();
    for (field, value) in [
        ("title", json!(" ")),
        ("title", json!("a".repeat(49))),
        ("items", json!([])),
        ("items", json!(vec![input()["items"][0].clone(); 21])),
    ] {
        let mut bad = input();
        bad[field] = value;
        assert!(
            store
                .plan(decode(bad), CancellationToken::new())
                .await
                .is_err(),
            "{field}"
        );
    }
    for field in ["summary", "command"] {
        for text in [
            "",
            "\necho x",
            "echo x\r\necho y",
            "echo\0x",
            "echo\u{2028}x",
        ] {
            let mut bad = input();
            bad["items"][0][field] = json!(text);
            assert!(
                store
                    .plan(decode(bad), CancellationToken::new())
                    .await
                    .is_err()
            );
        }
    }
    for (field, len) in [("summary", 301), ("command", 2001)] {
        let mut bad = input();
        bad["items"][0][field] = json!("文".repeat(len));
        assert!(
            store
                .plan(decode(bad), CancellationToken::new())
                .await
                .is_err()
        );
    }
    for (field, value) in [
        ("level", json!("danger")),
        (
            "items",
            json!([{"shell":"bash","command":"echo x","summary":"说明"}]),
        ),
        (
            "items",
            json!([{"shell":"cmd","command":"echo x","summary":"说明","admin":"yes"}]),
        ),
    ] {
        let mut bad = input();
        bad[field] = value;
        assert!(serde_json::from_value::<PlanInput>(bad).is_err());
    }
    assert!(
        serde_json::from_value::<RunbookToolInput>(json!({
            "action": "plan",
            "title": "a",
            "level": "safe",
            "items": input()["items"],
            "date": "2026-11-08"
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<RunbookToolInput>(json!({
            "action": "plan",
            "title": "a",
            "level": "safe",
            "items": input()["items"],
            "baseVersion": 1
        }))
        .is_err()
    );
    assert!(!fixture.path("agent").exists());
}

#[tokio::test]
async fn foreign_ids_and_overlong_deprecate_reasons_are_rejected() {
    let fixture = Fixture::new();
    let store = fixture.store();
    for id in [
        "../outside",
        "A0000000-0000-0000-0000-000000000000",
        "missing",
    ] {
        assert!(
            store
                .deliver(decode(json!({"runbookId":id})), CancellationToken::new())
                .await
                .is_err()
        );
    }
    let plan = store
        .plan(decode(input()), CancellationToken::new())
        .await
        .unwrap();
    let id = &plan["runbook"]["runbookId"];
    let branch = make_branch_with_plan(&plan);
    for reason in ["因".repeat(81), " \t ".into(), "旧\n新".into()] {
        let err = store
            .execute_in_branch(
                decode(json!({"action": "deprecate", "runbookId": id, "reason": reason})),
                &branch,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("废弃原因"));
    }
    let dep = decode(json!({"action": "deprecate", "runbookId": id, "reason": "因".repeat(80)}));
    assert_eq!(
        store
            .execute_in_branch(dep, &branch, CancellationToken::new())
            .await
            .unwrap()["runbook"]["deprecated"],
        true
    );
}

#[tokio::test]
async fn unified_runbook_encoding_sequence_and_version_naming() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut source = input();
    source["title"] = json!("清/理:*?<缓存>.  ");
    source["items"][0]["admin"] = json!(true);
    source["export"] = json!(true);
    let first = store
        .plan(decode(source), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first["runbook"]["sequence"], 1);
    assert_eq!(first["runbook"]["version"], 1);
    assert_eq!(first["runbook"]["action"], "exported");
    assert_eq!(first["runbook"]["title"], "清理缓存");
    assert_eq!(first["runbook"]["commands"][0]["shell"], "powershell");
    assert_eq!(first["runbook"]["name"], "01-安全-清理缓存-v1.txt");
    assert_eq!(file(&first).parent().unwrap(), fixture.today_dir());
    let bytes = fs::read(file(&first)).unwrap();
    assert_eq!(&bytes[..3], b"\xef\xbb\xbf");
    assert_eq!(first["runbook"]["bytes"], bytes.len());
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.replace("\r\n", "").contains(['\r', '\n']));
    let lines: Vec<_> = text.split("\r\n").collect();
    assert_eq!(
        lines[1],
        format!(
            "清单 ID：{}",
            first["runbook"]["runbookId"].as_str().unwrap()
        )
    );
    assert_eq!(
        &lines[3..7],
        [
            "环境：PowerShell（管理员）",
            "说明：清理指定测试目录的缓存，已打开的文件可能无法删除。",
            "命令：",
            "echo manual-only"
        ]
    );
    let mut second_req = input();
    second_req["title"] = json!("新标题");
    second_req["level"] = json!("confirm");
    second_req["export"] = json!(true);
    let second = store
        .plan(decode(second_req), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(second["runbook"]["sequence"], 2);
    assert_eq!(second["runbook"]["version"], 1);
    assert_eq!(second["runbook"]["action"], "exported");
    assert_eq!(second["runbook"]["name"], "02-需确认-新标题-v1.txt");
    assert!(file(&first).is_file());
    assert!(file(&second).is_file());
    assert_eq!(entries(&fixture.today_dir()).len(), 2);
}

#[tokio::test]
async fn parallel_export_allocations_assign_unique_daily_sequences() {
    let fixture = Fixture::new();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let cloned = fixture.store();
        tasks.push(tokio::spawn(async move {
            let mut req = input();
            req["export"] = json!(true);
            cloned
                .plan(decode(req), CancellationToken::new())
                .await
                .unwrap()["runbook"]["sequence"]
                .as_u64()
                .unwrap()
        }));
    }
    let mut numbers = Vec::new();
    for task in tasks {
        numbers.push(task.await.unwrap());
    }
    numbers.sort();
    assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
    assert_eq!(entries(&fixture.today_dir()).len(), 8);
}

#[tokio::test]
async fn concurrent_requests_reuse_only_the_same_runbook_and_reopen_edited_exports() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::new();
    let plan = {
        let store = fixture.store();
        let result = store.plan(decode(input()), cancel.clone()).await.unwrap();
        let plan: Plan = decode(result["runbook"].clone());
        let (first, second) = tokio::join!(
            store.export_plan_snapshot(plan.clone(), cancel.clone()),
            store.export_plan_snapshot(plan.clone(), cancel.clone()),
        );
        assert_eq!(file(&first.unwrap()), file(&second.unwrap()));
        plan
    };
    // A fresh store finds the previous export on disk; identical content with another ID is distinct.
    let store = fixture.store();
    let original = store
        .find_exported_file_for_plan(plan.clone(), cancel.clone())
        .await
        .unwrap()
        .unwrap();
    let mut other = plan.clone();
    other.runbook_id = uuid::Uuid::new_v4().to_string();
    assert!(
        store
            .find_exported_file_for_plan(other.clone(), cancel.clone())
            .await
            .unwrap()
            .is_none()
    );
    let exported = store
        .export_plan_snapshot(other, cancel.clone())
        .await
        .unwrap();
    assert_eq!(exported["runbook"]["sequence"], 2);
    assert_ne!(file(&exported), original);
    let edited = format!("{}\r\n现场备注", fs::read_to_string(&original).unwrap());
    fs::write(&original, &edited).unwrap();
    drop(store);
    let store = fixture.store();
    assert_eq!(
        store
            .find_exported_file_for_plan(plan.clone(), cancel.clone())
            .await
            .unwrap(),
        Some(original.clone())
    );
    assert!(
        store
            .export_plan_snapshot(plan, cancel)
            .await
            .unwrap_err()
            .contains("被修改")
    );
    assert_eq!(fs::read_to_string(original).unwrap(), edited);
}

#[tokio::test]
async fn export_today_does_not_reuse_the_sequence_of_an_older_day() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let cancel = CancellationToken::new();
    let planned = store.plan(decode(input()), cancel.clone()).await.unwrap();
    let mut plan: Plan = decode(planned["runbook"].clone());
    plan.day = "2024-02-29".into();
    let old = store
        .export_plan_snapshot(plan.clone(), cancel.clone())
        .await
        .unwrap();
    let mut other = plan.clone();
    other.runbook_id = uuid::Uuid::new_v4().to_string();
    let first_today = store
        .export_plan_today(other, cancel.clone())
        .await
        .unwrap();
    assert_eq!(first_today["runbook"]["sequence"], 1);
    let today = store
        .export_plan_today(decode(old["runbook"].clone()), cancel.clone())
        .await
        .unwrap();
    let new_file = file(&today);
    assert_eq!(today["runbook"]["sequence"], 2);
    assert_ne!(new_file, file(&old));
    assert_eq!(
        store
            .find_exported_file_for_plan(plan, cancel)
            .await
            .unwrap(),
        Some(new_file)
    );
}

#[tokio::test]
async fn exhausted_daily_sequence_slots_are_rejected_without_changes() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let today = Local::now().format("%Y-%m-%d").to_string();
    fixture.put(
        format!("artifacts/{today}/runbook/999-安全-full-v1.txt"),
        "full",
    );
    let mut req = input();
    req["export"] = json!(true);
    assert!(
        store
            .plan(decode(req), CancellationToken::new())
            .await
            .unwrap_err()
            .contains("999")
    );
    assert_eq!(entries(&fixture.today_dir()).len(), 1);
}

#[tokio::test]
async fn cancelled_requests_do_not_create_files_or_propagate_cancellation_to_the_caller() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        store
            .plan(decode(input()), cancel.clone())
            .await
            .unwrap_err()
            .contains("取消")
    );
    assert!(!fixture.path("agent").exists());
    assert!(!fixture.path("artifacts").exists());
    let parent = CancellationToken::new();
    store.plan(decode(input()), parent.clone()).await.unwrap();
    assert!(!parent.is_cancelled());
}

#[tokio::test]
async fn hardlinks_to_exported_files_are_rejected_without_touching_the_alias() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut req = input();
    req["export"] = json!(true);
    let exported = store
        .plan(decode(req), CancellationToken::new())
        .await
        .unwrap();
    let mut plan: Plan = serde_json::from_value(exported["runbook"].clone()).unwrap();
    plan.commands[0].command = "echo modified".into();
    let alias = fixture.path("outside.txt");
    fs::hard_link(file(&exported), &alias).unwrap();
    let text = fs::read(&alias).unwrap();
    assert!(
        store
            .export_plan_snapshot(plan, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fs::read(&alias).unwrap(), text);
}

#[cfg(windows)]
#[tokio::test]
async fn junctions_at_artifacts_boundaries_are_rejected_before_any_outside_write() {
    let today = Local::now().format("%Y-%m-%d").to_string();
    for relative in [
        "artifacts".to_owned(),
        format!("artifacts/{today}"),
        format!("artifacts/{today}/runbook"),
    ] {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        let path = fixture.path(&relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let status = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&path)
            .arg(&outside.0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let mut req = input();
        req["export"] = json!(true);
        let result = fixture
            .store()
            .plan(decode(req), CancellationToken::new())
            .await;
        assert!(result.is_err(), "{relative}");
        assert!(entries(&outside.0).is_empty(), "{relative}");
        fs::remove_dir(path).unwrap();
    }
}

#[test]
#[ignore = "helper process for directory-lock tests"]
fn directory_lock_child() {
    let dir = std::env::var_os("CST_RUNBOOK_LOCK_DIR").expect("isolated test directory");
    let ready = std::env::var_os("CST_RUNBOOK_LOCK_READY").expect("readiness file");
    let _guard = DirectoryLock::acquire(Path::new(&dir)).unwrap();
    fs::write(ready, b"ready").unwrap();
    std::thread::sleep(Duration::from_secs(60));
}
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn lock_child(directory: &Path, ready: &Path) -> ChildGuard {
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "directory_lock_child",
            "--nocapture",
        ])
        .env("CST_RUNBOOK_LOCK_DIR", directory)
        .env("CST_RUNBOOK_LOCK_READY", ready)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let child = ChildGuard(child);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(
            Instant::now() < deadline,
            "lock helper did not become ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}
#[tokio::test]
async fn independent_process_locks_detect_contention_and_release_on_exit() {
    let fixture = Fixture::new();
    let dir = fixture.path("data/plans");
    fs::create_dir_all(&dir).unwrap();
    let child = lock_child(&dir, &fixture.path("ready"));
    match DirectoryLock::acquire(&dir) {
        Err(err) => assert!(err.contains("另一进程")),
        Ok(_) => panic!("expected directory lock contention"),
    }
    assert!(entries(&dir).is_empty());
    drop(child);
    assert!(DirectoryLock::acquire(&dir).is_ok());
}

#[tokio::test]
async fn public_definitions_are_schema_checked_and_never_replay_writes() {
    let fixture = Fixture::new();
    let defs = cst_kit::runbook::definitions(&fixture.0).unwrap();
    assert_eq!(
        defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
        ["runbook"]
    );
    for definition in &defs {
        assert!(definition.prompt_snippet.is_some());
        assert!(!definition.prompt_guidelines.as_ref().unwrap().is_empty());
        assert_eq!(definition.replay_policy, pi_agent::ToolReplayPolicy::Never);
    }
    assert!(
        serde_json::from_value::<RunbookToolInput>(
            json!({"title":"a","level":"safe","items":[],"path":"../../outside"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<PlanInput>(
            json!({"title":"a","level":"safe","items":[],"file":"outside"})
        )
        .is_err()
    );
    assert!(serde_json::from_value::<DeliverInput>(json!({"runbookId":"x","version":1})).is_err());
}

#[tokio::test]
async fn execute_rejects_mismatched_action_fields_and_legacy_plan_gets_free_sequence() {
    let fixture = Fixture::new();
    let store = fixture.store();

    // action=export with plan-only fields must fail.
    let bad_export: RunbookToolInput = serde_json::from_value(json!({
        "action": "export",
        "runbookId": uuid::Uuid::new_v4().to_string(),
        "title": "unexpected"
    }))
    .unwrap();
    assert!(
        store
            .execute(bad_export, CancellationToken::new())
            .await
            .is_err()
    );

    // action=plan with runbookId must fail.
    let bad_plan: RunbookToolInput = serde_json::from_value(json!({
        "action": "plan",
        "title": "x",
        "level": "safe",
        "items": input()["items"],
        "runbookId": uuid::Uuid::new_v4().to_string()
    }))
    .unwrap();
    assert!(
        store
            .execute(bad_plan, CancellationToken::new())
            .await
            .is_err()
    );

    // Pre-seed sequence 01 today, then write a legacy v1.json without `sequence`.
    let mut seq1_req = input();
    seq1_req["export"] = json!(true);
    let first = store
        .plan(decode(seq1_req), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first["runbook"]["sequence"], 1);

    let today = Local::now().format("%Y-%m-%d").to_string();
    let legacy_id = uuid::Uuid::new_v4().to_string();
    let legacy_dir = fixture.path(format!("data/plans/{legacy_id}"));
    fs::create_dir_all(&legacy_dir).unwrap();
    fs::write(
        legacy_dir.join("v1.json"),
        serde_json::to_vec(&json!({
            "runbookId": legacy_id,
            "version": 1,
            "day": today,
            "createdAt": "2026-11-08T01:00:00.000Z",
            "timeText": "2026-11-08 09:00",
            "title": "旧版方案",
            "level": "safe",
            "levelLabel": "安全",
            "commands": [{
                "summary": "检查网络",
                "command": "ipconfig /all",
                "shell": "cmd",
                "admin": false
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // Exporting legacy plan without sequence allocates next free sequence (02), not colliding with 01.
    let exp1 = store
        .export_version(legacy_id.clone(), 1, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(exp1["runbook"]["sequence"], 2);
    assert_eq!(exp1["runbook"]["name"], "02-安全-旧版方案-v1.txt");

    // Re-exporting the same legacy plan is idempotent and reuses sequence 02.
    let exp2 = store
        .export_version(legacy_id, 1, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(exp2["runbook"]["sequence"], 2);
    assert_eq!(exp2["runbook"]["file"], exp1["runbook"]["file"]);
}

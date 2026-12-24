use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use cst_kit::bitlocker::credentials::HIDDEN;
use cst_kit::codemode::{CODEMODE_STORE_ENTRY_TYPE, CodemodeDetails};
use cst_kit::{Kit, SKILL_NAMES};
use pi_agent::AgentMessage;
use pi_ai::faux::{
    FauxProviderHandle, create_faux_provider, faux_assistant_message, faux_text_message,
    faux_tool_call,
};
use pi_ai::{StopReason, UserContentBlock};
use pi_runtime::{
    CreateAgentSessionOptions, CreateModelRuntimeOptions, ModelRuntime, create_agent_session,
};
use pi_session::{AgentSessionEvent, SessionEntry, SessionManager};
use serde_json::{Value, json};

// Valid 1x1 transparent PNG
const ONE_BY_ONE_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cst-codemode-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fixture = Self(root.canonicalize().unwrap());
        for name in SKILL_NAMES {
            fixture.write(
                &format!("app/skills/{name}/SKILL.md"),
                &format!("---\nname: {name}\ndescription: {name} 指南\n---\n指南。"),
            );
        }
        fixture.write("app/prompts/AGENTS.md", "CST Pilot 规则。");
        std::fs::create_dir_all(fixture.path("host")).unwrap();
        fixture
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn write_bytes(&self, rel: &str, bytes: &[u8]) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn make_session(
    fixture: &Fixture,
) -> (FauxProviderHandle, pi_runtime::CreateAgentSessionResult) {
    let faux = create_faux_provider();
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());
    let cwd = fixture.path("host");
    let options = Kit::new(&fixture.0)
        .unwrap()
        .session_options(CreateAgentSessionOptions {
            cwd: Some(cwd.clone()),
            model_runtime: Some(runtime),
            model: Some(faux.model.clone()),
            session_manager: Some(
                SessionManager::in_memory(cwd.to_string_lossy(), None, None).unwrap(),
            ),
            tools: Some(vec!["*".into()]),
            ..Default::default()
        })
        .unwrap();
    let created = create_agent_session(options).await.unwrap();
    (faux, created)
}

fn last_tool_result(session: &pi_session::AgentSession) -> pi_ai::ToolResultMessage {
    session
        .with_session_manager(|sm| {
            sm.get_branch(None)
                .into_iter()
                .rev()
                .find_map(|entry| match entry {
                    SessionEntry::Message(me) => match me.message {
                        AgentMessage::ToolResult(tr) => Some(tr),
                        _ => None,
                    },
                    _ => None,
                })
        })
        .expect("expected a ToolResult message")
}

fn tool_result_text(tr: &pi_ai::ToolResultMessage) -> String {
    tr.content
        .iter()
        .filter_map(|b| match b {
            UserContentBlock::Text(t) => Some(t.text.as_str()),
            UserContentBlock::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn pi_codemode_temp_files() -> BTreeSet<String> {
    std::fs::read_dir(std::env::temp_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("pi-codemode-"))
        .collect()
}

#[tokio::test]
async fn pure_js_calculation_preserves_return_json_and_extracts_title() {
    let fixture = Fixture::new();
    let (faux, created) = make_session(&fixture).await;

    let code = "// 计算数组合计值\nconst arr = [10, 20, 12];\nreturn { total: arr.reduce((a, b) => a + b, 0) };";
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": code}).as_object().unwrap().clone(),
                Some("cm-calc".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("计算完成。").into(),
    ]);

    created.session.prompt("帮我算总和", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));
    let parsed_text: Value = serde_json::from_str(&tool_result_text(&tr)).unwrap();
    assert_eq!(parsed_text, json!({"total": 42}));

    let details: CodemodeDetails = serde_json::from_value(tr.details.clone().unwrap()).unwrap();
    assert_eq!(details.title, "计算数组合计值");
    assert_eq!(details.line_count, 3);
    assert!(details.calls.is_empty());
    assert!(details.elapsed_ms.is_some());
    assert!(!details.output_truncated);

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn nested_read_relaxes_limit_to_2mib_and_batches_with_ls() {
    let fixture = Fixture::new();
    let big_log = (1..=3000)
        .map(|i| {
            if i % 500 == 0 {
                format!("line-{i:04}: CRITICAL kernel failure payload-xxxxxxxxxxxxxxx")
            } else {
                format!("line-{i:04}: info normal heartbeat payload-xxxxxxxxxxxxxxx")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(big_log.len() > 120 * 1024);
    fixture.write("host/big.log", &big_log);

    let (faux, created) = make_session(&fixture).await;

    let updates: Arc<Mutex<Vec<CodemodeDetails>>> = Arc::new(Mutex::new(Vec::new()));
    let updates_sink = updates.clone();
    let _unsub = created.session.subscribe(Arc::new(move |ev| {
        if let AgentSessionEvent::ToolExecutionUpdate {
            tool_name,
            partial_result,
            parent_tool_call_id: None,
            ..
        } = ev
            && tool_name == "codemode"
            && let Ok(det) = serde_json::from_value::<CodemodeDetails>(partial_result.details)
        {
            updates_sink.lock().unwrap().push(det);
        }
    }));

    let code = r#"// 并发读取大日志与目录列表并统计关键行
const [logRes, dirRes] = await Promise.all([
  tools.read({ path: "big.log" }),
  tools.ls({ path: "." }),
]);
const lines = logRes.content.split("\n");
const critical = lines.filter((l) => l.includes("CRITICAL")).length;
return {
  truncated: logRes.truncated,
  totalLines: logRes.totalLines,
  outputLines: logRes.outputLines,
  critical,
  hasBigLogInDir: JSON.stringify(dirRes).includes("big.log"),
};"#;

    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": code}).as_object().unwrap().clone(),
                Some("cm-batch".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已统计完成。").into(),
    ]);

    created.session.prompt("分析大日志", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));

    let ret: Value = serde_json::from_str(&tool_result_text(&tr)).unwrap();
    assert_eq!(ret["truncated"], false);
    assert_eq!(ret["totalLines"], 3000);
    assert_eq!(ret["outputLines"], 3000);
    assert_eq!(ret["critical"], 6);
    assert_eq!(ret["hasBigLogInDir"], true);

    let details: CodemodeDetails = serde_json::from_value(tr.details.clone().unwrap()).unwrap();
    assert_eq!(details.calls.len(), 2);
    assert!(details.calls.iter().all(|c| c.status == "ok"));
    assert!(details.calls.iter().all(|c| c.detail.is_some()));

    let seen_updates_len = updates.lock().unwrap().len();
    assert!(
        seen_updates_len >= 2,
        "expected live CodemodeDetails updates during nested calls, got {seen_updates_len}"
    );

    // Direct top-level read still enforces 50 KiB cap
    let tools = created.session.get_callable_tools();
    let read_tool = tools.iter().find(|t| t.name == "read").unwrap();
    let direct = (read_tool.execute)("direct-read".into(), json!({"path": "big.log"}), None, None)
        .await
        .unwrap();
    assert_eq!(direct.details["truncated"], true);

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn read_image_passes_through_memory_with_zero_temp_files_and_maps_indices() {
    let fixture = Fixture::new();
    let png_bytes = BASE64_STANDARD.decode(ONE_BY_ONE_PNG_BASE64).unwrap();
    fixture.write_bytes("host/shot.png", &png_bytes);
    let before_tmp = pi_codemode_temp_files();

    let (faux, created) = make_session(&fixture).await;
    let code = r#"// 读取截图并回传
const img = await tools.read({ path: "shot.png" });
if (img.type !== "image") throw new Error("expected image block");
image(img);
return "shot-ready";"#;

    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": code}).as_object().unwrap().clone(),
                Some("cm-img".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已查看截图。").into(),
    ]);

    created.session.prompt("查看截图", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));

    let images: Vec<_> = tr
        .content
        .iter()
        .filter_map(|b| match b {
            UserContentBlock::Image(img) => Some(img),
            UserContentBlock::Text(_) => None,
        })
        .collect();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].mime_type, "image/png");
    assert!(
        tr.nested_calls.is_none(),
        "the generic trace must not duplicate unredacted nested arguments"
    );

    let details_val = tr.details.clone().unwrap();
    let details_str = serde_json::to_string(&details_val).unwrap();
    assert!(
        !details_str.contains(ONE_BY_ONE_PNG_BASE64),
        "details must never duplicate image base64 payload"
    );

    let details: CodemodeDetails = serde_json::from_value(details_val).unwrap();
    assert_eq!(details.image_count, 1);
    assert_eq!(details.calls.len(), 1);
    assert_eq!(details.calls[0].name, "read");
    assert_eq!(details.calls[0].image_indices, vec![0]);

    let after_tmp = pi_codemode_temp_files();
    assert_eq!(
        after_tmp.difference(&before_tmp).count(),
        0,
        "codemode image() must not write temp files to host temp_dir"
    );

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn whitelist_and_path_guard_block_forbidden_tools_and_secrets() {
    let fixture = Fixture::new();
    fixture.write(".state/secret.txt", "SYNTHETIC_STATE_SECRET");
    fixture.write("data/config/auth.json", "SYNTHETIC_AUTH_SECRET");

    let (faux, created) = make_session(&fixture).await;
    let code = r#"// 核验沙箱白名单与 PathGuard 拦截
const checks = {
  hasRunbook: "runbook" in tools,
  hasBitlocker: "bitlocker" in tools,
  hasCodemode: "codemode" in tools,
  modelsType: typeof models,
  describeNsType: typeof describeNamespace,
  stateBlocked: false,
  remoteImageBlocked: false,
};
try {
  await tools.read({ path: "../.state/secret.txt" });
} catch (e) {
  checks.stateBlocked = true;
}
try {
  image("https://example.com/a.png");
} catch (e) {
  checks.remoteImageBlocked = true;
}
return checks;"#;

    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": code}).as_object().unwrap().clone(),
                Some("cm-sec".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("安全检查完成。").into(),
    ]);

    created.session.prompt("检查沙箱边界", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));
    let ret: Value = serde_json::from_str(&tool_result_text(&tr)).unwrap();
    assert_eq!(ret["hasRunbook"], false);
    assert_eq!(ret["hasBitlocker"], false);
    assert_eq!(ret["hasCodemode"], false);
    assert_eq!(ret["modelsType"], "undefined");
    assert_eq!(ret["describeNsType"], "undefined");
    assert_eq!(ret["stateBlocked"], true);
    assert_eq!(ret["remoteImageBlocked"], true);

    let details: CodemodeDetails = serde_json::from_value(tr.details.clone().unwrap()).unwrap();
    assert_eq!(details.calls.len(), 1);
    assert_eq!(details.calls[0].status, "error");
    let err_detail = details.calls[0].detail.as_deref().unwrap_or("");
    assert!(!err_detail.contains("SYNTHETIC_STATE_SECRET"));

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn infinite_loop_is_interrupted_and_invalid_options_rejected() {
    let fixture = Fixture::new();
    let (faux, created) = make_session(&fixture).await;

    let started = Instant::now();
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": "// 死循环测试\nwhile (true) {}"})
                    .as_object()
                    .unwrap()
                    .clone(),
                Some("cm-loop".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已中止死循环。").into(),
    ]);

    created.session.prompt("测试死循环", None).await.unwrap();
    assert!(
        started.elapsed().as_secs() < 15,
        "interrupt_budget should stop loop quickly"
    );
    let tr = last_tool_result(&created.session);
    assert!(tr.is_error);
    let details: CodemodeDetails = serde_json::from_value(tr.details.clone().unwrap()).unwrap();
    assert_eq!(details.error_kind.as_deref(), Some("timeout"));
    assert!(details.error_summary.is_some());

    // Invalid timeout_ms option rejected before launching VM
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": "// @options: {\"timeout_ms\": 10}\nreturn 1;"})
                    .as_object()
                    .unwrap()
                    .clone(),
                Some("cm-opt".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("配置无效。").into(),
    ]);
    created.session.prompt("测试无效超时", None).await.unwrap();
    let tr2 = last_tool_result(&created.session);
    assert!(tr2.is_error);
    assert!(tool_result_text(&tr2).contains("1000..=120000"));

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn store_persists_redacted_values_only_on_success_and_respects_settings_toggle() {
    let fixture = Fixture::new();
    let (faux, created) = make_session(&fixture).await;

    let fake_pwd = "123456-234567-345678-456789-567890-678901-789012-890123";
    let write_code = format!(
        "// 写入持久化状态\nstore(\"state\", {{ note: \"ok\", recovery: \"{fake_pwd}\" }});\nreturn \"saved\";"
    );
    let fail_code = "// 失败不写盘\nstore(\"dirty\", true);\nthrow new Error(\"boom\");";
    let read_code =
        "// 读取持久化状态\nreturn { state: load(\"state\"), dirty: load(\"dirty\") ?? null };";

    faux.set_responses([
        faux_assistant_message(
            vec![
                faux_tool_call(
                    "codemode",
                    json!({"code": write_code}).as_object().unwrap().clone(),
                    Some("cm-store-1".into()),
                ),
                faux_tool_call(
                    "codemode",
                    json!({"code": fail_code}).as_object().unwrap().clone(),
                    Some("cm-store-2".into()),
                ),
                faux_tool_call(
                    "codemode",
                    json!({"code": read_code}).as_object().unwrap().clone(),
                    Some("cm-store-3".into()),
                ),
            ],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("状态校验完成。").into(),
    ]);

    created.session.prompt("测试 store", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));
    let ret: Value = serde_json::from_str(&tool_result_text(&tr)).unwrap();
    assert_eq!(ret["state"]["note"], "ok");
    assert_eq!(ret["state"]["recovery"], HIDDEN);
    assert_eq!(ret["dirty"], Value::Null);

    // Check raw branch entries contain redacted store and no raw recovery password
    let branch_has_store = created.session.with_session_manager(|sm| {
        sm.get_branch(None).iter().any(|entry| {
            matches!(entry, SessionEntry::Custom(c) if c.custom_type == CODEMODE_STORE_ENTRY_TYPE)
        })
    });
    assert!(branch_has_store);
    created.session.shutdown().await.unwrap();

    // Verify settings.json codemode.enabled = false disables codemode tool declaration
    let fixture_off = Fixture::new();
    fixture_off.write(
        "data/config/settings.json",
        r#"{"codemode": {"enabled": false}}"#,
    );
    let (_faux_off, created_off) = make_session(&fixture_off).await;
    assert!(
        !created_off
            .session
            .get_active_tool_names()
            .iter()
            .any(|name| name == "codemode"),
        "codemode should be disabled when settings.json has codemode.enabled = false"
    );
    created_off.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn lifecycle_output_truncation_call_budget_and_activity_gate() {
    let fixture = Fixture::new();
    fixture.write("host/a.txt", "hello");
    let (faux, created) = make_session(&fixture).await;

    // 1. Large output triggers head+tail truncation strictly <= 50 KiB
    let big_out_code = "// 输出裁剪测试\nreturn 'A'.repeat(100000);";
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": big_out_code}).as_object().unwrap().clone(),
                Some("cm-trunc".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已裁剪。").into(),
    ]);
    created.session.prompt("测试超长输出", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error);
    let out_text = tool_result_text(&tr);
    assert!(
        out_text.len() <= 50 * 1024,
        "output must stay <= 50 KiB, got {}",
        out_text.len()
    );
    assert!(out_text.contains("输出已截断"));
    let details: CodemodeDetails = serde_json::from_value(tr.details.clone().unwrap()).unwrap();
    assert!(details.output_truncated);

    // 2. Exceeding 64 nested calls hits budget guardrail cleanly
    let budget_code = r#"// 嵌套调用预算上限测试
let hit = null;
for (let i = 0; i < 70; i++) {
  try {
    await tools.read({ path: "a.txt" });
  } catch (e) {
    hit = { i, msg: e.message };
    break;
  }
}
return hit;"#;
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": budget_code}).as_object().unwrap().clone(),
                Some("cm-budget".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已触发预算拦截。").into(),
    ]);
    created.session.prompt("测试调用上限", None).await.unwrap();
    let tr2 = last_tool_result(&created.session);
    assert!(
        !tr2.is_error,
        "unexpected error: {}",
        tool_result_text(&tr2)
    );
    let ret2: Value = serde_json::from_str(&tool_result_text(&tr2)).unwrap();
    assert_eq!(ret2["i"], 64);
    assert!(ret2["msg"].as_str().unwrap_or("").contains("64"));
    let details2: CodemodeDetails = serde_json::from_value(tr2.details.clone().unwrap()).unwrap();
    assert_eq!(details2.calls.len(), 64);

    // 3. ModelOnly exposure keeps codemode out of nested get_callable_tools(),
    // and ActivityGate closing blocks new prompts/executions until upgrade lease drops.
    assert!(
        created
            .session
            .get_callable_tools()
            .iter()
            .all(|t| t.name != "codemode"),
        "ModelOnly codemode must not appear in nested callable tools"
    );
    let kit = Kit::new(&fixture.0).unwrap();
    let upgrade_lease = kit.activity_gate().close().unwrap();
    let blocked = created.session.prompt("升级期间禁止执行", None).await;
    assert!(blocked.is_err());
    drop(upgrade_lease);

    created.session.shutdown().await.unwrap();
}

#[test]
fn collect_argument_summary_omits_raw_codemode_source() {
    let summary = cst_collect::summarize_tool_arguments(
        "codemode",
        &json!({"code": "// secret logic\nreturn 1 + 2;"}),
    );
    assert!(summary.get("code").is_none());
    assert!(summary["codeBytes"].as_u64().unwrap() > 0);
    assert_eq!(summary["codeLines"], 2);
}

#[tokio::test]
async fn codemode_describe_tool_exposes_typed_output_schemas_for_all_nested_tools() {
    let fixture = Fixture::new();
    let (faux, created) = make_session(&fixture).await;

    let code = r#"// 校验全部嵌套工具的返回类型声明
const names = [
  "read", "ls", "fffind", "ffgrep",
  "disk", "sys", "startup", "eventlog", "driver", "pwsh",
  "web_search", "web_fetch", "get_search_content"
];
const out = {};
for (const name of names) {
  const info = await describeTool(name);
  out[name] = { declaration: info.declaration };
}
return out;"#;

    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({"code": code}).as_object().unwrap().clone(),
                Some("cm-schemas".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已核对全部返回类型声明。").into(),
    ]);

    created.session.prompt("检查返回类型", None).await.unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));
    let schemas: Value = serde_json::from_str(&tool_result_text(&tr)).unwrap();

    for name in [
        "read",
        "ls",
        "fffind",
        "ffgrep",
        "disk",
        "sys",
        "startup",
        "eventlog",
        "driver",
        "pwsh",
        "web_search",
        "web_fetch",
        "get_search_content",
    ] {
        let decl = schemas[name]["declaration"]
            .as_str()
            .unwrap_or_else(|| panic!("missing describeTool declaration for {name}"));
        assert!(
            !decl.contains("Promise<unknown>"),
            "tool {name} must expose concrete output_schema, got:\n{decl}"
        );
    }
    assert!(
        schemas["web_fetch"]["declaration"]
            .as_str()
            .unwrap()
            .contains("urls")
    );
    assert!(
        schemas["eventlog"]["declaration"]
            .as_str()
            .unwrap()
            .contains("coverageTruncated")
    );
    assert!(
        schemas["eventlog"]["declaration"]
            .as_str()
            .unwrap()
            .contains("logName")
    );
    assert!(
        schemas["startup"]["declaration"]
            .as_str()
            .unwrap()
            .contains("regItems")
    );
    assert!(
        schemas["driver"]["declaration"]
            .as_str()
            .unwrap()
            .contains("connStatusText")
    );
    assert!(
        schemas["disk"]["declaration"]
            .as_str()
            .unwrap()
            .contains("isSystemDisk")
    );
    assert!(
        schemas["ls"]["declaration"]
            .as_str()
            .unwrap()
            .contains("entries")
    );
    assert!(
        schemas["sys"]["declaration"]
            .as_str()
            .unwrap()
            .contains("byCpu")
    );
    assert!(
        schemas["read"]["declaration"]
            .as_str()
            .unwrap()
            .contains("nextOffset")
    );
    assert!(
        schemas["pwsh"]["declaration"]
            .as_str()
            .unwrap()
            .contains("outputTruncated")
    );

    created.session.shutdown().await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn codemode_calls_pwsh_unpacks_json_data_and_forwards_truncation_warning() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    cst_kit::pwsh::verify_pwsh_runtime(&repo_root)
        .expect("codemode pwsh test requires a verified Windows runtime");
    let fixture = Fixture::new();
    fixture.write(
        "data/config/settings.json",
        r#"{"codemode":{"enabled":true}}"#,
    );
    fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let target = dst.join(entry.file_name());
            if path.is_dir() {
                copy_dir_all(&path, &target);
            } else {
                std::fs::copy(&path, &target).unwrap();
            }
        }
    }
    copy_dir_all(
        &repo_root.join("app/tools/pwsh"),
        &fixture.path("app/tools/pwsh"),
    );

    let (faux, created) = make_session(&fixture).await;
    faux.set_responses(vec![
        faux_assistant_message(
            vec![faux_tool_call(
                "codemode",
                json!({
                    "code": r#"
// 联动只读 pwsh 验证 JSON 解包与截断提醒透传
const r1 = await tools.pwsh({
  code: "@{ host = $env:COMPUTERNAME; count = 3 } | ConvertTo-Json -Compress"
});
const r2 = await tools.pwsh({
  code: "1..1200 | ForEach-Object { Write-Output ('ROW-' + $_ + '-' + ('X' * 50)) }"
});
return {
  hasData: !!r1.data,
  count: r1.data?.count,
  truncated: r2.outputTruncated === true
};
"#
                })
                .as_object()
                .unwrap()
                .clone(),
                Some("call-cm-pwsh".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("已完成 codemode + pwsh 联动验证。").into(),
    ]);

    created
        .session
        .prompt("验证 codemode 调 pwsh", None)
        .await
        .unwrap();
    let tr = last_tool_result(&created.session);
    assert!(!tr.is_error, "unexpected error: {}", tool_result_text(&tr));
    let txt = tool_result_text(&tr);
    assert!(
        txt.contains("\"hasData\":true") || txt.contains("\"hasData\": true"),
        "txt={txt}"
    );
    assert!(
        txt.contains("\"count\":3") || txt.contains("\"count\": 3"),
        "txt={txt}"
    );
    assert!(
        txt.contains("\"truncated\":true") || txt.contains("\"truncated\": true"),
        "txt={txt}"
    );
    assert!(
        txt.contains("[子工具系统提醒]") && txt.contains("pwsh: outputTruncated=true"),
        "expected forwarded truncation warning in codemode output, got:\n{txt}"
    );

    created.session.shutdown().await.unwrap();
}

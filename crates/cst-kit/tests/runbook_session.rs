use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cst_kit::{Kit, SKILL_NAMES};
use pi_ai::faux::{
    FauxResponseStep, create_faux_provider, faux_assistant_message, faux_text_message,
    faux_tool_call,
};
use pi_ai::{Message, StopReason, UserContentBlock};
use pi_runtime::{
    CreateAgentSessionOptions, CreateModelRuntimeOptions, ModelRuntime, create_agent_session,
};
use pi_session::SessionManager;
use serde_json::{Value, json};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[tokio::test]
async fn real_sdk_session_plans_and_exports_two_revisions_using_complete_tool_results() {
    let root = std::env::temp_dir().join(format!("cst-step3-session-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let fixture = Fixture(root.canonicalize().unwrap());
    for name in SKILL_NAMES {
        let skill = fixture.0.join(format!("app/skills/{name}/SKILL.md"));
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(
            skill,
            format!("---\nname: {name}\ndescription: 测试工具规范\n---\n仅测试。\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(fixture.0.join("app/prompts")).unwrap();
    fs::write(
        fixture.0.join("app/prompts/APPEND_SYSTEM.md"),
        "测试用维修交付规则。",
    )
    .unwrap();
    let faux = create_faux_provider();
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());
    let options = Kit::new(&fixture.0)
        .unwrap()
        .session_options(CreateAgentSessionOptions {
            cwd: Some(fixture.0.clone()),
            model_runtime: Some(runtime),
            model: Some(faux.model.clone()),
            session_manager: Some(
                SessionManager::in_memory(fixture.0.to_string_lossy(), None, None).unwrap(),
            ),
            ..Default::default()
        })
        .unwrap();
    let created = create_agent_session(options).await.unwrap();
    assert!(
        created
            .session
            .get_active_tool_names()
            .iter()
            .any(|tool| tool == "runbook")
    );
    assert!(
        !created
            .session
            .get_active_tool_names()
            .iter()
            .any(|tool| tool == "command_plan" || tool == "runbook_deliver")
    );
    let exported = Arc::new(Mutex::new(Vec::<Value>::new()));
    let collected = exported.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let response = FauxResponseStep::Dynamic(Arc::new(move |context, _, _| {
        let index = calls.fetch_add(1, Ordering::SeqCst);
        let runbooks: Vec<Value> = context
            .messages()
            .iter()
            .filter_map(|message| {
                let Message::ToolResult(result) = message else {
                    return None;
                };
                assert!(!result.is_error, "unexpected tool error: {result:?}");
                result.content.iter().find_map(|block| {
                    let UserContentBlock::Text(text) = block else {
                        return None;
                    };
                    serde_json::from_str::<Value>(&text.text)
                        .ok()
                        .map(|v| v["runbook"].clone())
                })
            })
            .collect();
        let latest = runbooks.last().cloned();
        let first_plan_id = runbooks
            .iter()
            .find(|r| r["action"] == "planned" || r["action"] == "exported")
            .and_then(|r| r["runbookId"].as_str())
            .map(str::to_owned);

        let (name, params) = match index {
            0 => (
                "runbook",
                json!({
                    "title": "测试命令第一批",
                    "level": "safe",
                    "items": [{"summary": "输出测试文字，无系统改动。", "command": "echo first", "shell": "cmd"}]
                }),
            ),
            1 => {
                let prev = latest.unwrap();
                assert_eq!(prev["action"], "planned");
                assert_eq!(prev["commands"][0]["admin"], false);
                (
                    "runbook",
                    json!({"action": "export", "runbookId": prev["runbookId"]}),
                )
            }
            2 => {
                let prev = latest.unwrap();
                assert_eq!(prev["action"], "exported");
                collected.lock().unwrap().push(prev);
                return faux_text_message("第一批清单已导出，请打开文本核对。");
            }
            3 => (
                "runbook",
                json!({
                    "action": "deprecate",
                    "runbookId": first_plan_id.unwrap(),
                    "reason": "目录权限已变更，请改用新清单"
                }),
            ),
            4 => {
                let prev = latest.unwrap();
                assert_eq!(prev["action"], "deprecated");
                assert_eq!(prev["reason"], "目录权限已变更，请改用新清单");
                (
                    "runbook",
                    json!({
                        "title": "测试命令第二批",
                        "level": "safe",
                        "export": true,
                        "items": [{"summary": "输出第二批测试文字。", "command": "echo second", "shell": "cmd"}]
                    }),
                )
            }
            5 => {
                let prev = latest.unwrap();
                assert_eq!(prev["action"], "exported");
                collected.lock().unwrap().push(prev);
                ("runbook", json!({ "action": "list" }))
            }
            _ => {
                let prev = latest.unwrap();
                assert_eq!(prev["action"], "listed");
                assert_eq!(prev["count"], 1);
                assert_eq!(prev["items"][0]["title"], "测试命令第二批");
                return faux_text_message("已废弃第一批并生成第二批清单。");
            }
        };
        faux_assistant_message(
            vec![faux_tool_call(
                name,
                params.as_object().unwrap().clone(),
                Some(format!("call-{index}")),
            )],
            Some(StopReason::ToolUse),
        )
    }));
    faux.set_responses(vec![response; 7]);
    created
        .session
        .prompt("准备并交付第一批命令，已核对。", None)
        .await
        .unwrap();
    created
        .session
        .prompt("废弃旧清单并另起第二批命令。", None)
        .await
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 7);
    let results = exported.lock().unwrap().clone();
    assert_eq!(results.len(), 2);
    assert_ne!(results[0]["runbookId"], results[1]["runbookId"]);
    assert!(!fixture.0.join("data/plans").exists());
    for (plan, expected) in results.iter().zip(["echo first", "echo second"]) {
        let file = PathBuf::from(plan["file"].as_str().unwrap());
        assert!(file.starts_with(&fixture.0));
        assert!(fs::read_to_string(file).unwrap().contains(expected));
    }
    created.session.shutdown().await.unwrap();
}

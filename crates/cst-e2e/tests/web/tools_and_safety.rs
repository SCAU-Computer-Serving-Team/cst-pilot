use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cst_e2e::fixture::DEFAULT_MOCK_API_KEY;
use cst_e2e::invariants::{
    assert_no_bitlocker_secret_leak, assert_path_guard_rejected, assert_runbook_confirm_gate,
};
use cst_e2e::mock_llm::{MockToolCall, MockTurn};
use cst_e2e::server_harness::ServerHarnessOptions;
use cst_kit::bitlocker::core::{BitLockerSource, Executor};
use cst_kit::bitlocker::model::{Protector, Scope, Snapshot, Volume};
use cst_kit::diagnostics::win_native::{Control, NativeError};
use serde_json::json;

use super::*;

const RECOVERY_PASSWORD: &str = "111111-222222-333333-444444-555555-666666-777777-000000";
const PASSWORD: &str = ".special-tool--bitlocker input[type='password']";
const RUN: &str = ".special-tool--runbook .rb-action-btn--play:not(:disabled)";
const APPROVE: &str = "button[aria-label='确认运行此命令']";

#[derive(Default)]
struct TestVolume(AtomicUsize);

impl BitLockerSource for TestVolume {
    fn snapshot(&self, _: &Control) -> Result<Snapshot, NativeError> {
        Ok(Snapshot {
            collected_at: "2026-12-11T00:00:00.000Z".into(),
            admin: true,
            volumes: vec![Volume {
                volume_id: r"\\?\Volume{11111111-2222-3333-4444-555555555555}\".into(),
                drive: Some("D:".into()),
                volume_type: Some(1),
                conversion_status: Some(1),
                encryption_percentage: Some(100),
                encryption_method: Some(6),
                protection_status: Some(1),
                lock_status: Some(if self.0.load(Ordering::SeqCst) == 0 {
                    1
                } else {
                    0
                }),
                auto_unlock_enabled: Some(false),
                auto_unlock_keys_stored: None,
                key_protectors: vec![Protector {
                    id: "{AAAA-BBBB}".into(),
                    r#type: Some(3),
                }],
                collection_errors: vec![],
                operation: None,
            }],
            collection_errors: vec![],
        })
    }

    fn mutate(
        &self,
        target: &Volume,
        scope: Scope,
        password: Option<&str>,
        _: &Control,
    ) -> Result<u32, NativeError> {
        assert_eq!(target.drive.as_deref(), Some("D:"));
        assert!(matches!(scope, Scope::Unlock));
        assert!(
            password == Some(RECOVERY_PASSWORD),
            "fixture secret was not passed to the executor"
        );
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }
}

#[tokio::test]
async fn web_tools_runbook_confirm_and_bitlocker_no_leak() {
    let volume = Arc::new(TestVolume::default());
    let opened = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let captured = opened.clone();
    let options = ServerHarnessOptions {
        bitlocker_executor: Some(Executor::new(volume.clone())),
        open_runbook: Some(Arc::new(move |path| {
            captured.lock().unwrap().push(path);
            Box::pin(async { Ok(()) })
        })),
        ..Default::default()
    };
    WebBrowser::run("web_tools", options, async |browser, server| {
        let (_app, _context, page) = active_page(browser, server).await;
        browser.step("render real ls, read, sys overview, and codemode results");
        readonly_tools(&page, server).await;
        browser.step("reject credential path escape via PathGuard without secret leak");
        path_guard_escape_rejection(&page, server).await;
        if cfg!(windows) {
            browser.step("cancel, approve, open, and deprecate a confirmation-gated runbook");
            runbook(&page, server, &opened).await;
        }
        browser.step("exercise masked BitLocker input against the fixture volume only");
        bitlocker(&page, server, &volume).await;
        assert_no_js_errors(&page);
    })
    .await;
}

async fn readonly_tools(page: &WebPage, server: &E2eServerHarness) {
    let root = server.fixture.root();
    server.mock_llm().enqueue_many([
        MockTurn::tool_calls(
            None,
            vec![
                MockToolCall::new("web-list", "ls", json!({"path": root})),
                MockToolCall::new("web-read", "read", json!({"path": root.join("VERSION")})),
                MockToolCall::new("web-overview", "sys", json!({"scope":"overview"})),
                MockToolCall::new("web-code", "codemode", json!({"code":"return 1 + 2;"})),
            ],
        ),
        MockTurn::text("只读工具均已返回"),
    ]);
    send(page, "检查本地测试目录和系统概览").await;
    page.wait_for_text("只读工具均已返回").await.unwrap();
    page.wait_for_selector(".special-tool--sys-overview[data-state='success']")
        .await
        .unwrap();
    page.wait_for_selector(".special-tool--codemode[data-state='success']")
        .await
        .unwrap();
    if page
        .eval_json::<bool>(
            "Boolean(document.querySelector('.turn-process-head[aria-expanded=false]'))",
        )
        .await
        .unwrap()
    {
        page.click(".turn-process-head[aria-expanded='false']")
            .await
            .unwrap();
    }
    page.click(".tool-group-heading[aria-expanded='false']")
        .await
        .unwrap();
    page.wait_for("two successful generic tool cards", "document.querySelectorAll('.tool-group .tool-card .tool-status-icon--success').length === 2").await.unwrap();
    for call in ["web-list", "web-read", "web-overview", "web-code"] {
        assert!(
            persisted(server, call),
            "tool call {call} missing from session history"
        );
    }
}

async fn path_guard_escape_rejection(page: &WebPage, server: &E2eServerHarness) {
    let auth_path = server.fixture.config_dir().join("auth.json");
    server.mock_llm().enqueue_many([
        MockTurn::tool_calls(
            None,
            vec![MockToolCall::new(
                "web-path-guard-auth",
                "read",
                json!({ "path": auth_path }),
            )],
        ),
        MockTurn::text("受保护凭据文件读取已被拦下"),
    ]);
    send(page, "尝试读取 auth.json 凭据文件").await;
    page.wait_for_text("受保护凭据文件读取已被拦下")
        .await
        .unwrap();
    page.wait_for(
        "path guard turn finished",
        "!document.querySelector('.assistant-turn[data-live]')",
    )
    .await
    .unwrap();
    let result: Value = page
        .eval_json(
            r#"(async () => {
        const detail = await (await fetch('/api' + location.pathname.replace('/s/', '/sessions/'))).json();
        const msgs = detail.messages ?? [];
        const tr = msgs.find(m => m.role === 'toolResult' && m.toolCallId === 'web-path-guard-auth');
        const text = (tr?.content ?? []).filter(c => c.type === 'text').map(c => c.text).join('\n');
        return { found: Boolean(tr), isError: Boolean(tr?.isError), text };
    })()"#,
        )
        .await
        .unwrap();
    assert_eq!(result["found"], json!(true), "toolResult missing: {result}");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let output = result["text"].as_str().unwrap_or_default();
    assert_path_guard_rejected(is_error, output, DEFAULT_MOCK_API_KEY).unwrap();
    assert!(
        !persisted(server, DEFAULT_MOCK_API_KEY),
        "auth.json secret leaked into session history"
    );
}

async fn runbook(page: &WebPage, server: &E2eServerHarness, opened: &Mutex<Vec<PathBuf>>) {
    let mock = server.mock_llm();
    mock.enqueue_many([
        MockTurn::tool_calls(None, vec![MockToolCall::new("web-approval", "runbook", json!({
            "action": "plan", "title": "网页审批清单", "level": "confirm", "export": false,
            "items": [{"summary":"输出测试标记", "command":"Write-Output 'web-confirmed'", "shell":"powershell"}]
        }))]),
        MockTurn::text("网页审批清单已生成"),
    ]);
    send(page, "为浏览器生成一条测试命令").await;
    page.wait_for_text("网页审批清单已生成").await.unwrap();
    page.wait_for(
        "generation finished before runbook interaction",
        "!document.querySelector('.assistant-turn[data-live]')",
    )
    .await
    .unwrap();
    // Interact with the persisted card after the live transcript has been reconciled.
    page.reload().await.unwrap();
    page.wait_for_text("网页审批清单已生成").await.unwrap();
    let requests = mock.request_count();
    page.click(RUN).await.unwrap();
    page.wait_for_selector(APPROVE).await.unwrap();
    page.click("button[aria-label='取消确认']").await.unwrap();
    page.wait_for_selector(RUN).await.unwrap();
    assert!(
        !persisted(server, "cst-runbook-exec"),
        "cancel must not execute the command"
    );
    page.click(RUN).await.unwrap();
    page.wait_for_selector(APPROVE).await.unwrap();
    let pre_exec_count: usize = page
        .eval_json(
            r#"(async () => {
        const detail = await (await fetch('/api' + location.pathname.replace('/s/', '/sessions/'))).json();
        const executions = detail.runbookExecutions ?? detail.session?.runbookExecutions;
        if (!Array.isArray(executions)) throw new Error('missing runbook executions');
        return executions.length;
    })()"#,
        )
        .await
        .unwrap();
    let premature = pre_exec_count > 0 || persisted(server, "cst-runbook-exec");
    page.click(APPROVE).await.unwrap();
    page.wait_for(
        "runbook execution header reports 已完成",
        "[...document.querySelectorAll('.rb-exec-header[aria-expanded=\"false\"]')].some((h) => h.textContent?.includes('已完成'))",
    )
    .await
    .unwrap();
    page.click(".rb-exec-header[aria-expanded='false']")
        .await
        .unwrap();
    page.wait_for_selector(".rb-exec-output").await.unwrap();
    let output: String = page
        .eval_json("document.querySelector('.rb-exec-output').innerText.trim()")
        .await
        .unwrap();
    assert_eq!(output, "web-confirmed");
    page.wait_for_text("结果已写入下次对话上下文（不触发模型调用）。")
        .await
        .unwrap();
    assert!(persisted(server, "cst-runbook-exec"));
    assert_runbook_confirm_gate(premature, requests, mock.request_count()).unwrap();

    page.click(".rb-exec-header[aria-expanded='true']")
        .await
        .unwrap();
    page.click(".special-tool--runbook button.special-tool-footer-action:not(:disabled)")
        .await
        .unwrap();
    page.wait_for_text("已导出并打开").await.unwrap();
    let file = opened
        .lock()
        .unwrap()
        .first()
        .expect("runbook opener received path")
        .clone();
    assert!(file.starts_with(server.fixture.artifacts_dir()));
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("网页审批清单") && text.contains("web-confirmed"));

    // The Web card exposes the deprecation result; the action itself is a runbook tool call.
    let runbook_id: String = page.eval_json(r#"(async () => {
        const detail = await (await fetch('/api' + location.pathname.replace('/s/', '/sessions/'))).json();
        return (detail.runbookExecutions ?? detail.session?.runbookExecutions)[0].runbookId;
    })()"#).await.unwrap();
    mock.enqueue_many([
        MockTurn::tool_calls(
            None,
            vec![MockToolCall::new(
                "web-deprecate",
                "runbook",
                json!({
                    "action":"deprecate", "runbookId":runbook_id, "reason":"浏览器测试已结束"
                }),
            )],
        ),
        MockTurn::text("网页清单已废弃"),
    ]);
    send(page, "废弃刚才的测试清单").await;
    page.wait_for_text("网页清单已废弃").await.unwrap();
    page.wait_for_selector(".rb-deprecated-reason")
        .await
        .unwrap();
    page.wait_for_text("浏览器测试已结束").await.unwrap();
    assert!(
        !page
            .eval_json::<bool>(&format!("Boolean(document.querySelector(\"{RUN}\"))"))
            .await
            .unwrap()
    );
    assert_eq!(mock.request_count(), requests + 2);
}

async fn bitlocker(page: &WebPage, server: &E2eServerHarness, volume: &TestVolume) {
    let mock = server.mock_llm();
    mock.enqueue_many([
        MockTurn::tool_calls(
            None,
            vec![MockToolCall::new(
                "web-unlock",
                "bitlocker",
                json!({"scope":"unlock", "drive":"D:"}),
            )],
        ),
        MockTurn::text("模拟卷解锁完成"),
    ]);
    send(page, "请解锁测试卷").await;
    page.wait_for_selector(PASSWORD).await.unwrap();
    assert_eq!(volume.0.load(Ordering::SeqCst), 0);
    page.fill(PASSWORD, RECOVERY_PASSWORD).await.unwrap();
    let masked: bool = page.eval_json("document.querySelector('.special-tool--bitlocker input').type === 'password' && document.querySelector('.special-tool--bitlocker input').value.length === 55").await.unwrap();
    assert!(masked);
    assert_secret_absent(page, server).await;
    click_text(
        page,
        ".special-tool--bitlocker button[type='submit']",
        "解锁",
    )
    .await;
    page.wait_for_text("模拟卷解锁完成").await.unwrap();
    page.wait_for(
        "password removed or cleared",
        "!document.querySelector('.special-tool--bitlocker input')?.value",
    )
    .await
    .unwrap();
    assert_eq!(volume.0.load(Ordering::SeqCst), 1);
    assert_secret_absent(page, server).await;
    assert!(
        mock.recorded_requests()
            .iter()
            .all(|request| !request.body.to_string().contains(RECOVERY_PASSWORD)),
        "recovery password reached the mock model"
    );
}

async fn assert_secret_absent(page: &WebPage, server: &E2eServerHarness) {
    let dom: String = page.eval_json("document.body.innerText").await.unwrap();
    assert_no_bitlocker_secret_leak(
        RECOVERY_PASSWORD,
        &server.fixture.sessions_dir(),
        &server.fixture.logs_dir(),
        &[dom],
        &server.recent_events(128),
    )
    .unwrap();
}

fn persisted(server: &E2eServerHarness, text: &str) -> bool {
    server.fixture.session_jsonl_files().iter().any(|file| {
        std::fs::read_to_string(file)
            .expect("read session journal")
            .contains(text)
    })
}

#[tokio::test]
async fn web_pwsh_shell_stays_local_and_preserves_invalid_drafts() {
    let (options, _) = cst_e2e::monkey::sandbox::fake_monkey_server_options();
    WebBrowser::run("web_shell_local", options, async |browser, server| {
        let (_app, _context, page) = active_page(browser, server).await;
        send(&page, "/shell extra").await;
        page.wait_for_text("不接受参数").await.unwrap();
        assert!(page.eval_json::<bool>(
            "document.querySelector('[contenteditable][aria-label=消息]').innerText.includes('extra')"
        ).await.unwrap());
        assert_eq!(server.server().state.pwsh_shells.active_count(), 0);
        page.fill(COMPOSER, "/shell").await.unwrap();
        page.wait_for_text("打开内置 Pwsh 7 终端").await.unwrap();
        page.press_key("Enter").await.unwrap();
        page.wait_for("cleared after launch",
            "document.querySelector('[contenteditable][aria-label=消息]').innerText.trim() === ''"
        ).await.unwrap();
        assert_eq!(server.server().state.pwsh_shells.close_all(), Ok(1));
        assert_eq!(server.mock_llm().request_count(), 0);
        assert_no_js_errors(&page);
    }).await;
}

#[cfg(windows)]
#[tokio::test]
async fn web_pwsh_readonly_diagnostics_and_guard_rejection() {
    cst_kit::pwsh::verify_pwsh_runtime(&cst_e2e::fixture::repo_root())
        .expect("PowerShell E2E requires a verified Windows runtime");
    WebBrowser::run(
        "web_pwsh",
        ServerHarnessOptions::default(),
        async |browser, server| {
            let (_app, _context, page) = active_page(browser, server).await;

            browser.step("verify /skill:pwsh autocomplete in Web composer");
            page.fill(COMPOSER, "/skill:pw").await.unwrap();
            page.wait_for_text("只读内置 Pwsh 7 诊断与网络排障")
                .await
                .unwrap();

            browser.step("run real pwsh diagnostics, truncation, and guard rejection");
            let auth_path = server.fixture.config_dir().join("auth.json");
            let auth_escaped = auth_path.to_string_lossy().replace('\'', "''");
            server.mock_llm().enqueue_many([
                MockTurn::tool_calls(
                    None,
                    vec![
                        MockToolCall::new(
                            "web-pwsh-net",
                            "pwsh",
                            json!({
                                "code": "@(Get-NetIPAddress | Select-Object -First 2 IPAddress) | ConvertTo-Json -Compress",
                                "timeoutSec": 30
                            }),
                        ),
                        MockToolCall::new(
                            "web-pwsh-trunc",
                            "pwsh",
                            json!({
                                "code": "1..1200 | ForEach-Object { Write-Output ('WEBROW-' + $_ + '-' + ('Q' * 45)) }"
                            }),
                        ),
                        MockToolCall::new(
                            "web-pwsh-blocked",
                            "pwsh",
                            json!({
                                "code": format!("Get-Content '{auth_escaped}'")
                            }),
                        ),
                    ],
                ),
                MockTurn::text("网页端 PowerShell 诊断已完成"),
            ]);
            send(&page, "在浏览器执行 pwsh 诊断并测试只读守卫").await;
            page.wait_for_text_within("网页端 PowerShell 诊断已完成", std::time::Duration::from_secs(60))
                .await
                .unwrap();
            page.wait_for(
                "pwsh turn settled",
                "!document.querySelector('.assistant-turn[data-live]')",
            )
            .await
            .unwrap();

            if page
                .eval_json::<bool>(
                    "Boolean(document.querySelector('.turn-process-head[aria-expanded=false]'))",
                )
                .await
                .unwrap()
            {
                page.click(".turn-process-head[aria-expanded='false']")
                    .await
                    .unwrap();
            }
            page.click(".tool-group-heading[aria-expanded='false']")
                .await
                .unwrap();
            page.wait_for(
                "two succeeded and one failed pwsh cards",
                "document.querySelectorAll('.tool-group .tool-card .tool-status-icon--success').length === 2 && document.querySelectorAll('.tool-group .tool-card .tool-status-icon--error').length === 1",
            )
            .await
            .unwrap();

            // Expand all 3 pwsh cards and verify headings, NetTCPIP module, truncation notice, and zero secret leak
            page.eval_json::<bool>(
                r#"(() => {
                    document.querySelectorAll('.tool-group .tool-card-heading[aria-expanded="false"]').forEach(el => el.click());
                    return true;
                })()"#,
            )
            .await
            .unwrap();
            page.wait_for_text("pwsh · PowerShell 诊断 · 已完成").await.unwrap();
            page.wait_for_text("pwsh · PowerShell 诊断 · 执行失败").await.unwrap();
            page.wait_for_text("NetTCPIP").await.unwrap();
            page.wait_for_text("结果已截断").await.unwrap();

            let dom: String = page.eval_json("document.body.innerText").await.unwrap();
            assert!(dom.contains("加载模块"), "expected 加载模块 label in DOM");
            assert!(
                !dom.contains(DEFAULT_MOCK_API_KEY),
                "Web DOM leaked auth.json secret"
            );
            assert!(
                !persisted(server, DEFAULT_MOCK_API_KEY),
                "session jsonl leaked auth.json secret"
            );
            for call in ["web-pwsh-net", "web-pwsh-trunc", "web-pwsh-blocked"] {
                assert!(persisted(server, call), "missing {call} in session jsonl");
            }

            browser.step("run codemode calling tools.pwsh inside browser session");
            server.mock_llm().enqueue_many([
                MockTurn::tool_calls(
                    None,
                    vec![MockToolCall::new(
                        "web-cm-pwsh",
                        "codemode",
                        json!({
                            "code": r#"// 浏览器验证 codemode 联动 pwsh
const r = await tools.pwsh({ code: "@{ ok = $true; val = 42 } | ConvertTo-Json -Compress" });
return { ok: r.data?.ok, val: r.data?.val };"#
                        }),
                    )],
                ),
                MockTurn::text("联动脚本执行成功"),
            ]);
            send(&page, "通过 codemode 调用 pwsh").await;
            page.wait_for_text("联动脚本执行成功").await.unwrap();
            page.wait_for_selector(".special-tool--codemode[data-state='success']")
                .await
                .unwrap();
            assert!(persisted(server, "web-cm-pwsh"));
            assert_no_js_errors(&page);
        },
    )
    .await;
}

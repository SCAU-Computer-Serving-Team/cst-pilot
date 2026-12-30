use cst_e2e::mock_llm::MockTurn;

use super::*;

const SEARCH: &str = "input[aria-label='搜索会话']";
const FIRST_REPLY: &str = "Alpha branch answer";
const OLD_REPLY: &str = "Original branch answer";
const NEW_REPLY: &str = "Alternate branch answer";

#[tokio::test]
async fn web_sessions_search_batch_delete_tree_fork_and_export() {
    WebBrowser::run(
        "web_sessions",
        Default::default(),
        async |browser, server| {
            let id = seed_session(server, "网络诊断记录").await;
            let remove_a = seed_session(server, "清理测试甲").await;
            let remove_b = seed_session(server, "清理测试乙").await;
            let (_app, _context, page) = active_page(browser, server).await;
            browser
                .step("find a session with pinyin and Chinese from the sessions route; rename it");
            search_and_rename(&page, server, &id).await;
            browser.step("switch branches after inspecting filtered tree; fork the new path");
            let fork = tree_and_fork(&page, server, &id).await;
            browser.step("render preview and generate a real offline HTML artifact");
            export_html(&page, server, &fork).await;
            browser.step("batch delete two selected sessions and verify persistence");
            batch_delete(&page, server, [&remove_a, &remove_b], &id).await;
            assert_eq!(server.mock_llm().request_count(), 3);
            assert_no_js_errors(&page);
        },
    )
    .await;
}

async fn search_and_rename(page: &WebPage, server: &E2eServerHarness, id: &str) {
    navigate(page, server, "/sessions").await;
    page.wait_for_selector("[aria-label='会话列表']")
        .await
        .unwrap();
    for query in ["wangluozhenduan", "网络诊断"] {
        page.fill(SEARCH, "").await.unwrap();
        page.wait_for(
            "previous search results gone",
            "!document.querySelector('[aria-label=\"标题匹配结果\"]')",
        )
        .await
        .unwrap();
        page.fill(SEARCH, query).await.unwrap();
        page.wait_for(&format!("title found for {query}"), "[...document.querySelectorAll('[aria-label=\"标题匹配结果\"] button')].some(e => e.innerText.includes('网络诊断记录'))").await.unwrap();
    }
    page.click("[aria-label='标题匹配结果'] .sidebar-search-title-row")
        .await
        .unwrap();
    page.wait_for(
        "search result opened expected session",
        &format!(
            "location.pathname === '/s/{id}' && Boolean(document.querySelector('.chat-loaded'))"
        ),
    )
    .await
    .unwrap();
    // Search mode temporarily replaces the recent-session actions.
    if page
        .eval_json::<bool>("Boolean(document.querySelector('button[aria-label=清空搜索]'))")
        .await
        .unwrap()
    {
        page.click("button[aria-label='清空搜索']").await.unwrap();
    }
    rename(page, "网络诊断记录", "网络诊断已归档").await;
}

async fn tree_and_fork(page: &WebPage, server: &E2eServerHarness, id: &str) -> String {
    for (prompt, answer) in [
        ("建立第一条分支记录", FIRST_REPLY),
        ("追加原始分支记录", OLD_REPLY),
    ] {
        server.mock_llm().enqueue(MockTurn::text(answer));
        send(page, prompt).await;
        page.wait_for_text(answer).await.unwrap();
        page.wait_for("chat idle before next action", "!document.querySelector('.assistant-turn[data-live], button[aria-label=\"停止生成\"]')").await.unwrap();
    }
    navigate(page, server, &format!("/s/{id}/tree")).await;
    page.wait_for_selector(".tree-row-assistant").await.unwrap();
    page.wait_for_text(OLD_REPLY).await.unwrap();
    page.click(".tree-filter-trigger").await.unwrap();
    click_text(page, ".tree-filter-option", "仅用户").await;
    page.wait_for("user-only filter hides assistant messages", "document.querySelectorAll('.tree-row-user').length === 2 && !document.querySelector('.tree-row-assistant')").await.unwrap();
    page.click(".tree-filter-trigger").await.unwrap();
    click_text(page, ".tree-filter-option", "全部").await;
    page.fill("input[aria-label='搜索条目']", FIRST_REPLY)
        .await
        .unwrap();
    page.wait_for("tree search narrows to earlier reply", "document.querySelectorAll('.tree-row').length === 1 && document.querySelector('.tree-row').innerText.includes('Alpha branch answer')").await.unwrap();
    page.click(".tree-row").await.unwrap();
    page.wait_for_selector("[role='dialog'][aria-label='选择']")
        .await
        .unwrap();
    click_text(page, ".summary-dialog button", "不总结").await;
    page.wait_for("navigation selects the historical branch", &format!("location.pathname === '/s/{id}' && document.body.innerText.includes('{FIRST_REPLY}') && !document.body.innerText.includes('{OLD_REPLY}')")).await.unwrap();
    server.mock_llm().enqueue(MockTurn::text(NEW_REPLY));
    send(page, "在历史节点追加另一个分支").await;
    page.wait_for_text(NEW_REPLY).await.unwrap();
    page.wait_for("chat idle with both fork actions", "document.querySelectorAll('button[aria-label=\"从此处分支新会话\"]:not(:disabled)').length === 2").await.unwrap();
    navigate(page, server, &format!("/s/{id}/tree")).await;
    page.wait_for_text(OLD_REPLY).await.unwrap();
    page.wait_for_text(NEW_REPLY).await.unwrap();
    page.click("button[aria-label='关闭分支树，返回会话']")
        .await
        .unwrap();
    page.wait_for_text(NEW_REPLY).await.unwrap();
    // Mark the fork action on the rendered turn, not by conversation position.
    page.wait_for("new branch can fork", &format!(r#"(() => {{
        const turn = [...document.querySelectorAll('.assistant-turn')].find(e => e.innerText.includes('{NEW_REPLY}'));
        const button = turn?.querySelector('button[aria-label="从此处分支新会话"]:not(:disabled)');
        button?.setAttribute('data-cst-e2e-fork', '');
        return !!button;
    }})()"#)).await.unwrap();
    page.click("button[data-cst-e2e-fork]").await.unwrap();
    page.wait_for("fork creates a different session", &format!("location.pathname.startsWith('/s/') && !location.pathname.endsWith('/{id}') && Boolean(document.querySelector('.chat-loaded'))")).await.unwrap();
    page.wait_for_text(NEW_REPLY).await.unwrap();
    assert!(
        !page
            .eval_json::<bool>(&format!("document.body.innerText.includes('{OLD_REPLY}')"))
            .await
            .unwrap()
    );
    page.snapshot().await.active_session_id.unwrap()
}

async fn export_html(page: &WebPage, server: &E2eServerHarness, id: &str) {
    navigate(page, server, &format!("/s/{id}/export")).await;
    page.click(".export-select-trigger").await.unwrap();
    click_text(
        page,
        "[role='listbox'][aria-label='格式'] [role='option']",
        "离线 HTML",
    )
    .await;
    page.wait_for("iframe preview contains new branch", &format!("[...document.querySelectorAll('iframe[title=\"会话导出预览\"][data-ready=true]')].some(f => f.contentDocument?.body?.innerText.includes('{NEW_REPLY}'))")).await.unwrap();
    page.click("button.export-generate:not(:disabled)")
        .await
        .unwrap();
    page.wait_for_selector("section[aria-label='导出结果']")
        .await
        .unwrap();
    page.wait_for_text("已保存 1 个文件").await.unwrap();
    let path: String = page
        .eval_json("document.querySelector('.export-result-path').innerText")
        .await
        .unwrap();
    let dir = std::path::Path::new(&path);
    assert!(
        dir.starts_with(server.fixture.artifacts_dir()),
        "unexpected export directory: {path}"
    );
    let file = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "html"))
        .expect("generated HTML file");
    let html = std::fs::read_to_string(file).unwrap();
    assert!(html.to_ascii_lowercase().contains("<!doctype html") && html.contains(NEW_REPLY));
    assert!(!html.contains(OLD_REPLY));
}

async fn batch_delete(
    page: &WebPage,
    server: &E2eServerHarness,
    removed: [&str; 2],
    retained: &str,
) {
    navigate(page, server, "/sessions").await;
    click_text(page, ".session-list-main button", "管理").await;
    for id in removed {
        page.click(&format!(
            ".session-list-content label[data-session-id='{id}']"
        ))
        .await
        .unwrap();
    }
    page.wait_for_text("已选择 2 个").await.unwrap();
    page.click(".session-list-delete:not(:disabled)")
        .await
        .unwrap();
    page.wait_for_text("删除 2 个会话？").await.unwrap();
    click_text(page, "dialog[open] button", "删除").await;
    page.wait_for_text("已删除 2 个会话").await.unwrap();
    let check = format!(
        "Boolean(document.querySelector('.session-list-content [data-session-id=\"{retained}\"]')) && !document.querySelector('.session-list-content [data-session-id=\"{}\"], .session-list-content [data-session-id=\"{}\"]')",
        removed[0], removed[1]
    );
    page.wait_for("only selected sessions removed", &check)
        .await
        .unwrap();
    page.reload().await.unwrap();
    page.wait_for("batch deletion persisted", &check)
        .await
        .unwrap();
}

#[tokio::test]
async fn web_auto_naming_and_manage_mode_alignment() {
    use cst_e2e::server_harness::ServerHarnessOptions;
    use cst_server::aux_llm::{AuxLlmError, AuxLlmExecutor, AuxLlmRequest};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct ScriptedTitleExecutor(Mutex<VecDeque<Result<String, AuxLlmError>>>);

    impl AuxLlmExecutor for ScriptedTitleExecutor {
        fn complete<'a>(
            &'a self,
            _model: &'a pi_ai::Model,
            _req: AuxLlmRequest<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, AuxLlmError>> + Send + 'a>,
        > {
            let next = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok("默认重命名".to_owned()));
            Box::pin(async move { next })
        }
    }

    let executor = Arc::new(ScriptedTitleExecutor(Mutex::new(VecDeque::from([
        Ok("排查网卡断流".to_owned()),
        Ok("无线网卡修复".to_owned()),
        Ok("磁盘清理排查".to_owned()),
        Ok("批量新标题一".to_owned()),
        Err(AuxLlmError::provider("simulated web batch failure")),
    ]))));
    let options = ServerHarnessOptions {
        auto_title_executor: Some(executor),
        ..Default::default()
    };

    WebBrowser::run("web_auto_naming", options, async |browser, server| {
        let (_app, _context, page) = active_page(browser, server).await;

        browser.step("first normal turn triggers automatic naming on Web");
        server
            .mock_llm()
            .enqueue(MockTurn::text("已检查无线网卡驱动版本。"));
        send(&page, "无线网老是掉线怎么办").await;
        page.wait_for_text("已检查无线网卡驱动版本。").await.unwrap();
        page.wait_for_text("排查网卡断流").await.unwrap();

        browser.step("Ctrl+P AI 重命名 updates title inside session");
        page.eval_json::<serde_json::Value>(
            "window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', ctrlKey: true, bubbles: true }))",
        )
        .await
        .unwrap();
        page.wait_for_selector("#palette-opt-cmd-ai-rename")
            .await
            .unwrap();
        page.click("#palette-opt-cmd-ai-rename").await.unwrap();
        page.wait_for_text("无线网卡修复").await.unwrap();

        // Create a second session so batch manage mode tests true multi-session mixed success + failure
        navigate(&page, server, "/").await;
        server
            .mock_llm()
            .enqueue(MockTurn::text("已统计 C 盘临时文件。"));
        send(&page, "帮我清理 C 盘临时文件").await;
        page.wait_for_text("已统计 C 盘临时文件。").await.unwrap();
        page.wait_for_text("磁盘清理排查").await.unwrap();

        browser.step("All Sessions manage mode keeps 0px vertical shift and runs batch right-click AI 重命名");
        navigate(&page, server, "/sessions").await;
        page.wait_for_text("无线网卡修复").await.unwrap();
        page.wait_for_text("磁盘清理排查").await.unwrap();
        let before_top: f64 = page
            .eval_json("document.querySelector('.session-list-content [data-session-id]').getBoundingClientRect().top")
            .await
            .unwrap();
        click_text(&page, ".session-list-header-actions button", "管理").await;
        page.wait_for_text("已选择 0 个").await.unwrap();
        let layout_check: serde_json::Value = page
            .eval_json(
                r#"(() => {
                    const rowTop = document.querySelector('.session-list-content [data-session-id]').getBoundingClientRect().top;
                    const btns = [...document.querySelectorAll('.session-list-header-actions button')];
                    const delBtn = btns.find(b => b.textContent?.trim() === '删除');
                    const doneBtn = btns.find(b => b.textContent?.trim() === '完成');
                    return {
                        rowTop,
                        delRight: delBtn?.getBoundingClientRect().right ?? 0,
                        doneLeft: doneBtn?.getBoundingClientRect().left ?? 0,
                    };
                })()"#,
            )
            .await
            .unwrap();
        let after_top = layout_check["rowTop"].as_f64().unwrap();
        assert!(
            (after_top - before_top).abs() < 0.5,
            "Web /sessions manage mode must keep 0px vertical shift: before={before_top}, after={after_top}"
        );
        assert!(
            layout_check["doneLeft"].as_f64().unwrap() > layout_check["delRight"].as_f64().unwrap(),
            "完成 button must be right of 删除 button: {layout_check}"
        );

        // Select all (2 sessions) and trigger batch right-click AI 重命名 -> 1 succeeds, 1 fails -> non-blocking X2gAh toast
        click_text(&page, ".session-list-header-actions button", "全选").await;
        page.wait_for_text("已选择 2 个").await.unwrap();
        page.eval_json::<serde_json::Value>(
            "document.querySelector('.session-list-content [data-session-id]').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 300, clientY: 220 }))",
        )
        .await
        .unwrap();
        page.wait_for_text("AI 重命名").await.unwrap();
        click_text(&page, "[role='menu'] button", "AI 重命名").await;
        page.wait_for_text("批量新标题一").await.unwrap();
        page.wait_for_selector(".notification[data-kind='danger']")
            .await
            .unwrap();
        page.wait_for_text("已完成 1 个会话，1 个失败").await.unwrap();
        let modal_count: u64 = page
            .eval_json("document.querySelectorAll('dialog[open], .tier-3-dialog').length")
            .await
            .unwrap();
        assert_eq!(modal_count, 0, "AI 重命名失败应使用顶部气泡，不得弹出阻断模态框");

        browser.step("Settings -> 常规 persists distinct 自动命名模型 override across reload");
        navigate(&page, server, "/settings/general").await;
        page.wait_for_text("自动命名模型").await.unwrap();
        page.click(".settings-autonaming-trigger").await.unwrap();
        page.wait_for_selector(".settings-autonaming-menu").await.unwrap();
        let chosen_id: String = page
            .eval_json(
                r#"(async () => {
                    const cur = await (await fetch('/api/settings/auto-naming')).json();
                    const defKey = `${cur.effectiveModel.provider}/${cur.effectiveModel.modelId}`;
                    const opts = [...document.querySelectorAll(".settings-autonaming-menu button[role='option']")];
                    const distinct = opts.find(b => b.dataset.optionId && b.dataset.optionId !== '__follow_default__' && b.dataset.optionId !== defKey)
                        ?? opts.find(b => b.dataset.optionId && b.dataset.optionId !== '__follow_default__');
                    distinct.click();
                    return distinct.dataset.optionId;
                })()"#,
            )
            .await
            .unwrap();
        let expected_model_id = chosen_id.split('/').nth(1).unwrap().to_owned();
        page.wait_for(
            "auto-naming saved explicitly with selected modelId",
            &format!(
                "(async () => {{ const j = await (await fetch('/api/settings/auto-naming')).json(); return j.followingDefault === false && j.model?.modelId === '{}'; }})()",
                expected_model_id
            ),
        )
        .await
        .unwrap();
        page.reload().await.unwrap();
        page.wait_for(
            "explicit auto-naming model survived reload with followingDefault === false",
            &format!(
                "(async () => {{ const j = await (await fetch('/api/settings/auto-naming')).json(); return j.followingDefault === false && j.model?.modelId === '{}'; }})()",
                expected_model_id
            ),
        )
        .await
        .unwrap();
        assert_no_js_errors(&page);
    })
    .await;
}

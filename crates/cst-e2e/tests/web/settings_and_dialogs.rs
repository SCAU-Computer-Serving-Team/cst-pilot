use std::time::Duration;

use cst_e2e::fixture::DEFAULT_MOCK_API_KEY;
use cst_e2e::web_driver::wait_until;

use super::*;

const PROVIDER_NAME: &str = "input[placeholder='如 本地网关']";
const CUSTOM_ROW: &str = "[data-provider='web-e2e-gateway'] a";
const DEFAULT_MODEL: &str = "button[aria-label='选择默认模型']";
const PRO_MODEL: &str = "[data-model-id='deepseek/deepseek-v4-pro']";

#[tokio::test]
async fn web_settings_persist_and_native_dialogs_dismiss() {
    WebBrowser::run(
        "web_settings",
        Default::default(),
        async |browser, server| {
            seed_session(server, "设置弹窗会话").await;
            let (_app, _context, page) = active_page(browser, server).await;
            browser.step("built-in provider key and /models probe only reach loopback");
            provider_key(&page, server).await;
            browser.step("create, edit and remove custom provider through settings routes");
            custom_provider(&page, server).await;
            browser.step("persist theme, model preferences and tool toggles through full reloads");
            persisted_settings(&page, server).await;
            browser
                .step("shortcuts open palettes and native modal prevents focus-layer interference");
            shortcuts_and_dialogs(&page, server).await;
            assert_eq!(
                server.mock_llm().request_count(),
                0,
                "settings do not invoke completions"
            );
            assert_no_js_errors(&page);
        },
    )
    .await;
}

async fn provider_key(page: &WebPage, server: &E2eServerHarness) {
    navigate(page, server, "/settings").await;
    page.click("[data-provider='deepseek'] a").await.unwrap();
    page.wait_for("DeepSeek settings", "location.pathname === '/settings/provider' && new URLSearchParams(location.search).get('provider') === 'deepseek'").await.unwrap();
    let endpoint: String = page.eval_json(r#"(async () => (await (await fetch('/api/auth')).json()).providers.find(x => x.id === 'deepseek').configuredBaseUrl)()"#).await.unwrap();
    assert_eq!(
        endpoint.trim_end_matches('/'),
        server.mock_llm().base_url().trim_end_matches('/')
    );
    click_text(page, "button", "更换密钥").await;
    page.fill(
        ".settings-credential-form input[type='password']",
        DEFAULT_MOCK_API_KEY,
    )
    .await
    .unwrap();
    let model_lists = server.mock_llm().model_list_request_count();
    click_text(page, ".settings-credential-form button", "测试连接").await;
    wait_until(
        "local /models endpoint received the probe",
        Duration::from_secs(10),
        || async { Ok(server.mock_llm().model_list_request_count() > model_lists) },
    )
    .await
    .unwrap();
    click_text(page, ".settings-credential-form button", "保存密钥").await;
    page.wait_for(
        "key editor closed",
        "!document.querySelector('.settings-credential-form')",
    )
    .await
    .unwrap();
    page.reload().await.unwrap();
    page.wait_for_selector("[aria-label='刷新可用模型']")
        .await
        .unwrap();
    page.wait_for_selector("[aria-label='可用模型列表'] [role='option']")
        .await
        .unwrap();
    click_text(page, ".settings-danger-zone button", "移除").await;
    page.wait_for_selector("dialog[open]").await.unwrap();
    page.press_key("Escape").await.unwrap();
    page.wait_for("credential dialog dismissed", NO_DIALOG)
        .await
        .unwrap();
}

async fn custom_provider(page: &WebPage, server: &E2eServerHarness) {
    navigate(page, server, "/settings").await;
    page.click("a[href='/settings/add']").await.unwrap();
    page.click("a[href='/settings/custom']").await.unwrap();
    page.fill(PROVIDER_NAME, "网页测试服务").await.unwrap();
    page.fill("input[placeholder='如 my-gateway']", "web-e2e-gateway")
        .await
        .unwrap();
    page.fill(
        "input[placeholder='https://api.example.com/v1']",
        &server.mock_llm().base_url(),
    )
    .await
    .unwrap();
    page.fill("input[aria-label='API Key']", DEFAULT_MOCK_API_KEY)
        .await
        .unwrap();
    page.fill("input[aria-label='模型 1 ID']", "web-e2e-model")
        .await
        .unwrap();
    page.fill("input[aria-label='模型 1 显示名称']", "网页测试模型")
        .await
        .unwrap();
    page.fill("input[aria-label='模型 1 最大输出 Token']", "16384")
        .await
        .unwrap();
    click_text(page, "button[type='submit']", "添加提供商").await;
    page.wait_for_selector(CUSTOM_ROW).await.unwrap();
    page.click(CUSTOM_ROW).await.unwrap();
    page.wait_for(
        "custom configuration loaded",
        "document.querySelector('input[placeholder=\"如 本地网关\"]')?.value === '网页测试服务'",
    )
    .await
    .unwrap();
    page.fill(PROVIDER_NAME, "已更新网页测试服务")
        .await
        .unwrap();
    click_text(page, "button[type='submit']", "保存").await;
    page.wait_for_text("已更新网页测试服务").await.unwrap();
    page.click(CUSTOM_ROW).await.unwrap();
    click_text(page, ".settings-custom-remove button", "移除").await;
    click_text(page, ".settings-custom-remove button", "确认移除").await;
    page.wait_for("custom provider removed", "location.pathname === '/settings' && !document.querySelector('[data-provider=web-e2e-gateway]')").await.unwrap();
    page.reload().await.unwrap();
    page.wait_for_selector("[data-provider='deepseek']")
        .await
        .unwrap();
    assert!(
        !page
            .eval_json::<bool>("Boolean(document.querySelector('[data-provider=web-e2e-gateway]'))")
            .await
            .unwrap()
    );
}

async fn persisted_settings(page: &WebPage, server: &E2eServerHarness) {
    navigate(page, server, "/settings/general").await;
    click_text(page, "[aria-label='界面主题'] button", "深色").await;
    page.wait_for(
        "server persisted theme",
        "(async () => (await (await fetch('/api/settings')).json()).theme === 'dark')()",
    )
    .await
    .unwrap();
    page.reload().await.unwrap();
    assert_pressed(page, "界面主题", "深色").await;
    assert_eq!(
        page.eval_json::<String>("document.documentElement.dataset.theme")
            .await
            .unwrap(),
        "dark"
    );

    navigate(page, server, "/settings/models").await;
    page.wait_for_selector(PRO_MODEL).await.unwrap();
    let enabled: bool = page
        .eval_json(&format!(
            "document.querySelector(\"{PRO_MODEL}\").dataset.enabled === 'true'"
        ))
        .await
        .unwrap();
    page.click(&format!("{PRO_MODEL} .settings-model-main"))
        .await
        .unwrap();
    assert_pro_model_enabled(page, !enabled).await;
    page.reload().await.unwrap();
    page.wait_for_selector(PRO_MODEL).await.unwrap();
    assert_eq!(
        page.eval_json::<bool>(&format!(
            "document.querySelector(\"{PRO_MODEL}\").dataset.enabled === 'true'"
        ))
        .await
        .unwrap(),
        !enabled
    );
    if enabled {
        page.click(&format!("{PRO_MODEL} .settings-model-main"))
            .await
            .unwrap();
        assert_pro_model_enabled(page, true).await;
    }
    page.click(DEFAULT_MODEL).await.unwrap();
    page.fill("input[aria-label='搜索已启用模型']", "deepseek")
        .await
        .unwrap();
    let option = "[data-option-id='deepseek/deepseek-v4-pro']";
    page.wait_for_selector(option).await.unwrap();
    let model: String = page
        .eval_json(&format!(
            "document.querySelector(\"{option}\").querySelector('.model-opt-name').innerText"
        ))
        .await
        .unwrap();
    page.click(option).await.unwrap();
    page.wait_for_text("已保存默认模型").await.unwrap();
    page.reload().await.unwrap();
    page.wait_for_selector(DEFAULT_MODEL).await.unwrap();
    assert_eq!(
        page.eval_json::<String>(&format!(
            "document.querySelector(\"{DEFAULT_MODEL}\").querySelector('.model-opt-trigger-primary').innerText"
        ))
        .await
        .unwrap(),
        model
    );

    navigate(page, server, "/settings/tools").await;
    assert!(
        !page
            .eval_json::<bool>("Boolean(document.querySelector(\"[aria-label='脚本沙箱']\"))")
            .await
            .unwrap(),
        "脚本沙箱不应再暴露在工具配置页"
    );
    for label in ["启用联网检索", "放行 TUN 代理网段"] {
        let switch = format!("button[role='switch'][aria-label='{label}']");
        page.wait_for_selector(&switch).await.unwrap();
        let previous: bool = page
            .eval_json(&format!(
                "document.querySelector(\"{switch}\").getAttribute('aria-checked') === 'true'"
            ))
            .await
            .unwrap();
        let desired = !previous;
        page.click(&switch).await.unwrap();
        assert_switch_checked(page, label, desired).await;
        page.reload().await.unwrap();
        assert_switch_checked(page, label, desired).await;
    }
}

async fn assert_pro_model_enabled(page: &WebPage, enabled: bool) {
    page.wait_for(
        "server persisted enabled model set",
        &format!(
            "(async () => {{
        const value = (await (await fetch('/api/models')).json()).enabled;
        return (value === null || value?.includes('deepseek/deepseek-v4-pro')) === {enabled};
    }})()"
        ),
    )
    .await
    .unwrap();
}

async fn assert_pressed(page: &WebPage, label: &str, text: &str) {
    page.wait_for(&format!("{label} persists as {text}"), &format!("document.querySelector('[aria-label=\"{label}\"] button[aria-pressed=true]')?.innerText.trim() === '{text}'")).await.unwrap();
}

async fn assert_switch_checked(page: &WebPage, label: &str, checked: bool) {
    page.wait_for(
        &format!("{label} persists as {checked}"),
        &format!(
            "document.querySelector('button[role=\"switch\"][aria-label=\"{label}\"]')?.getAttribute('aria-checked') === '{checked}'"
        ),
    )
    .await
    .unwrap();
}

async fn shortcuts_and_dialogs(page: &WebPage, server: &E2eServerHarness) {
    navigate(page, server, "/settings/shortcuts").await;
    page.wait_for_selector("[aria-label='快捷键列表']")
        .await
        .unwrap();
    for (shortcut, label) in [("Ctrl+p", "命令面板"), ("Ctrl+o", "快速打开面板")] {
        page.press_key(shortcut).await.unwrap();
        page.wait_for_selector(&format!("[role='dialog'][aria-label='{label}']"))
            .await
            .unwrap();
        page.press_key("Escape").await.unwrap();
        page.wait_for(
            "palette dismissed",
            "!document.querySelector('.palette-scrim')",
        )
        .await
        .unwrap();
    }
    navigate(page, server, "/").await;
    open_rename(page, "设置弹窗会话").await;
    assert_eq!(
        page.eval_json::<usize>("document.querySelectorAll('dialog[open]').length")
            .await
            .unwrap(),
        1
    );
    page.press_key("Ctrl+p").await.unwrap();
    assert!(
        !page
            .eval_json::<bool>("Boolean(document.querySelector('.palette-scrim'))")
            .await
            .unwrap()
    );
    page.press_key("Escape").await.unwrap();
    page.wait_for("rename modal dismissed", NO_DIALOG)
        .await
        .unwrap();
    rename(page, "设置弹窗会话", "设置已重命名").await;
}

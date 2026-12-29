use std::collections::BTreeSet;

use chromiumoxide::cdp::browser_protocol::network::CookieSameSite;
use cst_e2e::ui_tree::WEB_ROUTES;
use reqwest::{StatusCode, header};
use serde_json::Value;

use super::*;

#[tokio::test]
async fn web_late_actions_do_not_replace_new_drafts_or_settings() {
    WebBrowser::run("web_late_actions", Default::default(), async |browser, server| {
        let id = seed_session(server, "草稿隔离").await;
        let (_app, _context, page) = active_page(browser, server).await;
        page.add_init_script(r#"
            const originalFetch = window.fetch.bind(window);
            window.fetch = async (path, options) => {
                if (String(path).endsWith('/tree/navigate')) return Response.json({cancelled:true});
                if (path === '/api/auth/custom/second') return Response.json({
                    id:'second', name:'第二个服务', baseUrl:'http://localhost', api:'openai-completions',
                    models:[], apiKeySet:false, revision:'test'
                });
                if (path === '/api/settings/web-search/test') {
                    window.probe = options.signal;
                    return new Promise(resolve => window.finishProbe = () => resolve(Response.json({ok:false, message:'旧测试'})));
                }
                return originalFetch(path, options);
            };
        "#).await.unwrap();
        navigate(&page, server, &format!("/s/{id}?branch=test&mode=custom")).await;
        page.fill(COMPOSER, "保留这段提示词").await.unwrap();
        page.click("button[aria-label='开始分支总结']:not(:disabled)").await.unwrap();
        page.wait_for_text("已取消分支总结").await.unwrap();
        page.wait_for_selector("button[aria-label='开始分支总结']:not(:disabled)").await.unwrap();
        assert_eq!(page.eval_json::<String>("document.querySelector('.composer-input').textContent").await.unwrap(), "保留这段提示词");

        navigate(&page, server, "/settings/custom").await;
        page.fill("input[aria-label='API Key']", "local-only-test").await.unwrap();
        page.eval_json::<bool>("history.pushState({key:'second'}, '', '?provider=second'); dispatchEvent(new PopStateEvent('popstate'))").await.unwrap();
        page.wait_for("provider loaded", "document.querySelector('input[placeholder=\"如 本地网关\"]')?.value === '第二个服务'").await.unwrap();
        assert_eq!(page.eval_json::<String>("document.querySelector('input[aria-label=\"API Key\"]').value").await.unwrap(), "");

        navigate(&page, server, "/settings/tools").await;
        page.click(".settings-service-row:has([data-provider='exa']) .settings-inline-action").await.unwrap();
        click_text(&page, "button", "测试连接").await;
        page.wait_for("probe started", "!!window.finishProbe").await.unwrap();
        page.click(".settings-back").await.unwrap();
        page.click(".settings-service-row:has([data-provider='deepseek']) .settings-inline-action").await.unwrap();
        page.wait_for("old probe aborted", "!!window.probe?.aborted").await.unwrap();
        page.eval_json::<bool>("(window.finishProbe(), true)").await.unwrap();
        assert_no_js_errors(&page);
    }).await;
}

#[tokio::test]
async fn web_route_registry_renders_every_route() {
    WebBrowser::run("web_routes", Default::default(), async |browser, server| {
        let session = seed_session(server, "路由覆盖会话").await;
        let (_app, _context, page) = active_page(browser, server).await;
        let mut visited = BTreeSet::new();
        for (template, query, selector, text) in [
            ("/", "", COMPOSER, "我该如何协助您？"),
            (
                "/_export",
                "?preview=1",
                "html[data-export-receiver='ready']",
                "正在准备预览",
            ),
            ("/account", "", "h1", "账号信息"),
            ("/insights", "", "[aria-label='上下文洞察']", "上下文洞察"),
            ("/login", "", "main[aria-label='登录']", "登录"),
            ("/s/:sessionId", "", ".chat-loaded", "路由覆盖会话"),
            (
                "/s/:sessionId/export",
                "",
                "section[aria-label='导出预览']",
                "导出会话",
            ),
            (
                "/s/:sessionId/tree",
                "",
                "[aria-label='搜索条目']",
                "分支树",
            ),
            ("/sessions", "", "[aria-label='会话列表']", "全部会话"),
            ("/settings", "", "a[href='/settings/add']", "已配置"),
            ("/settings/add", "", "h2", "可添加的提供商"),
            (
                "/settings/capture",
                "",
                "[aria-label='截图与热键']",
                "截图与热键",
            ),
            ("/settings/custom", "", "h2", "服务连接"),
            ("/settings/general", "", "[aria-label='常规设置']", "常规"),
            (
                "/settings/models",
                "",
                "[aria-label='启用模型列表']",
                "启用模型",
            ),
            ("/settings/provider", "?provider=deepseek", "h2", "DeepSeek"),
            (
                "/settings/shortcuts",
                "",
                "[aria-label='快捷键列表']",
                "快捷键",
            ),
            (
                "/settings/tools",
                "",
                "section[aria-label='联网检索']",
                "启用联网检索",
            ),
            ("/settings/voice", "", ".settings-voice", "离线语音输入包"),
        ] {
            browser.step(format!("render {template}"));
            let path = template.replace(":sessionId", &session);
            navigate(&page, server, &format!("{path}{query}")).await;
            page.wait_for_selector(selector).await.unwrap();
            page.wait_for_text(text).await.unwrap();
            if template == "/s/:sessionId" {
                server
                    .mock_llm()
                    .enqueue(cst_e2e::mock_llm::MockTurn::text("路由覆盖的导出内容"));
                send(&page, "为导出预览写入会话内容").await;
                page.wait_for_text("路由覆盖的导出内容").await.unwrap();
                page.wait_for_selector(".assistant-turn:not([data-live])")
                    .await
                    .unwrap();
            }
            assert_eq!(page.snapshot().await.route, path);
            assert!(page.errors().is_empty(), "{template}: {:?}", page.errors());
            assert!(
                visited.insert(template),
                "duplicate route journey: {template}"
            );
        }
        assert_eq!(visited, WEB_ROUTES.iter().copied().collect());
    })
    .await;
}

#[tokio::test]
async fn web_auth_ticket_cookie_and_write_guards() {
    WebBrowser::run("web_auth", Default::default(), async |browser, server| {
        browser.step("app-active browser stays read-only");
        let (_standby_context, standby) = new_page(browser).await;
        navigate(&standby, server, "/").await;
        standby.wait_for_selector(STANDBY).await.unwrap();
        standby.wait_for_text("软件端正在使用中").await.unwrap();
        let blocked = web_write(&standby, true).await;
        assert_eq!(blocked["status"], 403);
        assert_eq!(blocked["body"]["error"]["code"], "web_mode_inactive");

        browser.step("redeem one-use desktop ticket in isolated cookie jar");
        let app = app_client(server);
        let (_context, page) = new_page(browser).await;
        let ticket = app.open_web().await.unwrap();
        assert!(ticket.url.contains("/?ticket="));
        // The production ticket navigation contract is 303 See Other.
        let (status, destination) = page.goto_redirect(&ticket.url).await.unwrap();
        assert_eq!(status, 303);
        assert_eq!(destination, format!("{}/", server.base_url()));
        page.wait_for_selector(COMPOSER).await.unwrap();
        let cookie = page
            .cookies()
            .await
            .unwrap()
            .into_iter()
            .find(|cookie| cookie.name == "cst-web-session")
            .expect("session cookie");
        assert!(cookie.http_only);
        assert_eq!(cookie.same_site, Some(CookieSameSite::Strict));
        assert!(
            standby
                .cookies()
                .await
                .unwrap()
                .iter()
                .all(|cookie| cookie.name != "cst-web-session")
        );

        browser.step("reject replay and non-same-origin writes");
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let replay = http.get(&ticket.url).send().await.unwrap();
        assert_eq!(replay.status(), StatusCode::FORBIDDEN);
        assert!(replay.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(
            replay.json::<Value>().await.unwrap()["error"]["code"],
            "web_mode_inactive"
        );

        let missing = web_write(&page, false).await;
        assert_eq!(missing["status"], 403);
        assert_eq!(missing["body"]["error"]["code"], "invalid_origin");
        // Browsers disallow setting Origin in JS; check the server's foreign-Origin rejection directly.
        let foreign = http
            .post(format!("{}/api/sessions", server.base_url()))
            .header(header::ORIGIN, "https://e2e.invalid")
            .header(header::COOKIE, format!("cst-web-session={}", cookie.value))
            .header("X-CST-Web-Request", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            foreign.json::<Value>().await.unwrap()["error"]["code"],
            "invalid_origin"
        );

        browser.step("accept authenticated UI write");
        server
            .mock_llm()
            .enqueue(cst_e2e::mock_llm::MockTurn::text("合法写入已完成"));
        send(&page, "验证浏览器写入").await;
        page.wait_for_text("合法写入已完成").await.unwrap();
        assert_eq!(server.mock_llm().request_count(), 1);
        assert_no_js_errors(&page);
    })
    .await;
}

use std::time::Duration;

use cst_client::ClientError;
use cst_e2e::mock_llm::{MockStreamSpec, MockTurn};
use cst_e2e::web_driver::wait_until;
use tokio::sync::Notify;

use super::*;

const OPEN_SIDEBAR: &str = "button[aria-label='展开侧栏']";
const DRAWER_OPEN: &str = ".sidebar-backdrop[data-open='true']";
const DRAWER_CLOSED: &str = ".sidebar-backdrop[data-open='false']";

#[tokio::test]
async fn web_responsive_sidebar_uses_docked_and_overlay_modes() {
    WebBrowser::run("web_responsive", Default::default(), async |browser, server| {
        let (app, context, wide) = active_page(browser, server).await;
        browser.step("1280x820: docked sidebar");
        wide.wait_for_selector("aside[aria-label='会话导航']").await.unwrap();
        wide.wait_for("docked workspace has sidebar gutter", "innerWidth === 1280 && document.querySelector('.workspace-content').getBoundingClientRect().left > 100").await.unwrap();
        assert!(!wide.eval_json::<bool>("matchMedia('(max-width: 960px)').matches").await.unwrap());
        app.close_web().await.unwrap();
        context.close(browser).await.unwrap();

        for (width, height) in [(900, 760), (480, 820)] {
            browser.step(format!("{width}x{height}: open and dismiss sidebar drawer"));
            let (context, page) = new_page(browser).await;
            page.set_viewport(width, height).await.unwrap();
            page.goto(&app.open_web().await.unwrap().url).await.unwrap();
            page.wait_for_selector(OPEN_SIDEBAR).await.unwrap();
            page.wait_for("collapsed overlay layout", &format!("innerWidth === {width} && innerHeight === {height} && document.querySelector('.workspace-content').getBoundingClientRect().left === 0")).await.unwrap();
            page.click(OPEN_SIDEBAR).await.unwrap();
            page.wait_for_selector(DRAWER_OPEN).await.unwrap();
            assert!(page.eval_json::<bool>("document.querySelector('.workspace-content').inert").await.unwrap());
            page.press_key("Escape").await.unwrap();
            page.wait_for_selector(OPEN_SIDEBAR).await.unwrap();
            page.wait_for("drawer closed and workspace interactive", &format!("Boolean(document.querySelector(\"{DRAWER_CLOSED}\")) && !document.querySelector('.workspace-content').inert")).await.unwrap();
            assert_no_js_errors(&page);
            app.close_web().await.unwrap();
            context.close(browser).await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn web_handoff_and_shared_worker_sync() {
    WebBrowser::run("web_cross_surface", Default::default(), async |browser, server| {
        let id = seed_session(server, "跨端测试会话").await;
        let (app, context, tab_a) = active_page(browser, server).await;
        browser.step("desktop writes blocked while web owns channel");
        let denied = app.rename_session(id.clone(), "禁止修改".into()).await.unwrap_err();
        assert!(matches!(denied, ClientError::WebModeActive(_)), "{denied}");

        browser.step("desktop reclaim closes native modal without navigating or losing draft");
        let before = navigation_epoch(&tab_a).await;
        tab_a.fill(COMPOSER, "跨端保留的草稿").await.unwrap();
        open_rename(&tab_a, "跨端测试会话").await;
        app.close_web().await.unwrap();
        tab_a.wait_for_selector(STANDBY).await.unwrap();
        tab_a.wait_for_text("软件端正在使用中").await.unwrap();
        tab_a.wait_for("native dialog closed by channel mode event", NO_DIALOG).await.unwrap();
        assert_eq!(navigation_epoch(&tab_a).await, before);
        assert_draft(&tab_a, "跨端保留的草稿").await;
        let denied = web_write(&tab_a, true).await;
        assert_eq!(denied["status"], 403);
        assert_eq!(denied["body"]["error"]["code"], "web_mode_inactive");

        browser.step("new ticket restores browser activity and the same draft");
        tab_a.goto(&app.open_web().await.unwrap().url).await.unwrap();
        tab_a.wait_for("workspace leaves standby", "!document.querySelector('.standby-scrim') && !!document.querySelector('.home-layout')").await.unwrap();
        assert_draft(&tab_a, "跨端保留的草稿").await;

        browser.step("two tabs share the active session and one SharedWorker");
        let path = format!("/s/{id}");
        navigate(&tab_a, server, &path).await;
        let tab_b = browser.page(&context).await.unwrap();
        tab_b.set_viewport(1280, 820).await.unwrap();
        navigate(&tab_b, server, &path).await;
        for page in [&tab_a, &tab_b] {
            page.wait_for_selector(".chat-loaded").await.unwrap();
        }
        let origin = server.base_url();
        wait_until("one active SharedWorker for both tabs", Duration::from_secs(10), || async {
            Ok(browser.shared_worker_count(&origin).await? == 1)
        }).await.unwrap();
        let epoch_b = navigation_epoch(&tab_b).await;
        tab_a.activate().await.unwrap();
        let hold = std::sync::Arc::new(Notify::new());
        server.mock_llm().enqueue(MockTurn::Stream(MockStreamSpec {
            content_chunks: vec!["双标签页同步回复".into()],
            hold_before_finish: Some(hold.clone()),
            ..Default::default()
        }));
        send(&tab_a, "测试标签页事件同步").await;
        tab_b.wait_for_text("双标签页同步回复").await.unwrap();
        hold.notify_one();
        tab_a.wait_for("tab A turn finished", "Boolean(document.querySelector('.assistant-turn:not([data-live])'))").await.unwrap();
        tab_b.wait_for("tab B turn finished", "Boolean(document.querySelector('.assistant-turn:not([data-live])'))").await.unwrap();
        assert_eq!(server.mock_llm().request_count(), 1);

        browser.step("rename in tab A propagates to tab B sidebar without reload");
        rename(&tab_a, "跨端测试会话", "两标签页同名").await;
        tab_b.wait_for_selector(".sidebar button[aria-label='会话操作：两标签页同名']").await.unwrap();
        assert_eq!(navigation_epoch(&tab_b).await, epoch_b);
        for page in [&tab_a, &tab_b] {
            assert_no_js_errors(page);
        }
    }).await;
}

async fn navigation_epoch(page: &WebPage) -> f64 {
    page.eval_json("performance.timeOrigin").await.unwrap()
}

async fn assert_draft(page: &WebPage, text: &str) {
    let selector = serde_json::to_string(COMPOSER).unwrap();
    let text = serde_json::to_string(text).unwrap();
    page.wait_for(
        "draft text preserved",
        &format!("document.querySelector({selector})?.innerText === {text}"),
    )
    .await
    .unwrap();
}

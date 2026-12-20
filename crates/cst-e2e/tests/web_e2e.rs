//! Real browser journeys against the built SPA and in-process server; no Desktop/GPUI dependency.

#[path = "web/monkey_property.rs"]
mod monkey_property;
#[path = "web/responsive_and_cross_surface.rs"]
mod responsive_and_cross_surface;
#[path = "web/routes_and_auth.rs"]
mod routes_and_auth;
#[path = "web/sessions_tree_export.rs"]
mod sessions_tree_export;
#[path = "web/settings_and_dialogs.rs"]
mod settings_and_dialogs;
#[path = "web/streaming_and_faults.rs"]
mod streaming_and_faults;
#[path = "web/tools_and_safety.rs"]
mod tools_and_safety;
#[path = "web/voice.rs"]
mod voice;

use cst_client::{AppHttpClient, ClientHandle};
use cst_e2e::server_harness::E2eServerHarness;
use cst_e2e::web_driver::{WebBrowser, WebContext, WebPage};
use serde_json::Value;

const COMPOSER: &str = "[contenteditable][aria-label='消息']";
const SEND: &str = "button[aria-label='发送消息']:not(:disabled)";
const STANDBY: &str = ".standby-scrim";
const NO_DIALOG: &str = "!document.querySelector('dialog[open]')";

fn app_client(server: &E2eServerHarness) -> ClientHandle {
    server
        .connect_app_client(&tokio::runtime::Handle::current())
        .unwrap()
}

async fn seed_session(server: &E2eServerHarness, name: &str) -> String {
    let http = AppHttpClient::new(server.port(), server.app_token()).unwrap();
    let id = http
        .create_session(
            &uuid::Uuid::new_v4().to_string(),
            Some("deepseek"),
            Some("deepseek-flash"),
            None,
        )
        .await
        .unwrap();
    http.rename_session(&id, name).await.unwrap();
    id
}

async fn new_page(browser: &mut WebBrowser) -> (WebContext, WebPage) {
    let context = browser.context().await.unwrap();
    let page = browser.page(&context).await.unwrap();
    page.set_viewport(1280, 820).await.unwrap();
    (context, page)
}

async fn active_page(
    browser: &mut WebBrowser,
    server: &E2eServerHarness,
) -> (ClientHandle, WebContext, WebPage) {
    let app = app_client(server);
    let (context, page) = new_page(browser).await;
    let ticket = app.open_web().await.unwrap();
    page.goto(&ticket.url).await.unwrap();
    page.wait_for(COMPOSER, "document.querySelector('[contenteditable][aria-label=\"消息\"]') && !document.querySelector('.standby-scrim')").await.unwrap();
    (app, context, page)
}

async fn navigate(page: &WebPage, server: &E2eServerHarness, path: &str) {
    page.goto(&format!("{}{path}", server.base_url()))
        .await
        .unwrap();
}

async fn send(page: &WebPage, prompt: &str) {
    page.fill(COMPOSER, prompt).await.unwrap();
    page.click(SEND).await.unwrap();
}

async fn web_write(page: &WebPage, with_web_header: bool) -> Value {
    let header = if with_web_header {
        ", 'X-CST-Web-Request': '1'"
    } else {
        ""
    };
    page.eval_json(&format!(
        r#"(async () => {{
        const response = await fetch('/api/sessions', {{ method: 'POST',
          headers: {{ 'Content-Type': 'application/json'{header} }}, body: '{{}}' }});
        return {{ status: response.status, body: await response.json() }};
    }})()"#
    ))
    .await
    .unwrap()
}

fn assert_no_js_errors(page: &WebPage) {
    let errors: Vec<_> = page
        .errors()
        .into_iter()
        .filter(|entry| entry.starts_with("uncaught JS:") || entry.starts_with("console.error:"))
        .collect();
    assert!(errors.is_empty(), "browser JS errors: {errors:?}");
}

async fn click_text(page: &WebPage, selector: &str, text: &str) {
    page.click_text(selector, text).await.unwrap();
}

async fn open_rename(page: &WebPage, title: &str) {
    page.click(&format!(".sidebar button[aria-label='会话操作：{title}']"))
        .await
        .unwrap();
    click_text(page, "button,[role='menuitem']", "重命名").await;
    page.wait_for_selector("dialog.session-rename-dialog[open]")
        .await
        .unwrap();
}

async fn rename(page: &WebPage, title: &str, new_title: &str) {
    open_rename(page, title).await;
    page.fill("dialog.session-rename-dialog[open] input", new_title)
        .await
        .unwrap();
    page.click("dialog.session-rename-dialog[open] button[type='submit']:not(:disabled)")
        .await
        .unwrap();
    page.wait_for("rename dialog closed", NO_DIALOG)
        .await
        .unwrap();
    page.wait_for_text(new_title).await.unwrap();
}

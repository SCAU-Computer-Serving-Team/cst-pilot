//! L1 real-browser Web E2E suite (`--features web`, zero GPUI compile dependency).
//!
//! Stage 1 verifies the in-process `RunningServer` serves the real built SPA (`build/client`) and
//! accepts authenticated API requests; Stage 3 will add the shared single-browser `chromiumoxide`
//! `BrowserContext` pool covering all 13 routes, J1-J7, and J6 cross-3-end coordination.

use cst_e2e::fixture::repo_web_static_dir;
use cst_e2e::server_harness::E2eServerHarness;

#[tokio::test]
async fn web_lane_real_server_serves_health_and_built_spa_when_present() {
    let harness = E2eServerHarness::start("web_lane_smoke")
        .await
        .expect("start real in-process server");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let health = client
        .get(format!("{}/api/health", harness.base_url()))
        .header("X-CST-Client", "app")
        .bearer_auth(harness.app_token())
        .send()
        .await
        .expect("GET /api/health");
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    if repo_web_static_dir().is_some() {
        let index = client
            .get(format!("{}/login", harness.base_url()))
            .header("Accept", "text/html")
            .send()
            .await
            .expect("GET /login");
        assert_eq!(index.status(), reqwest::StatusCode::OK);
        let html = index.text().await.expect("read SPA HTML");
        assert!(html.contains("<!DOCTYPE html>") || html.contains("<html"));
    }

    harness.shutdown().await;
}

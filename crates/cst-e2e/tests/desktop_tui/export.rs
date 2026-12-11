use super::{DesktopHarness, UI};
use cst_e2e::mock_llm::MockTurn;
use cst_e2e::server_harness::ServerHarnessOptions;
use cst_server::error::ServiceError;
use cst_server::exports::{ExportEmitFn, ExportRenderer};
use gpui_kit::TestAppContext;
use pi_ai::BoxFuture;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const PAYLOAD: &[u8] = b"<!DOCTYPE html><p>stage2 desktop export</p>";

#[derive(Default)]
struct Renderer {
    inputs: Mutex<Vec<Value>>,
}

impl ExportRenderer for Renderer {
    fn render<'a>(
        &'a self,
        snapshot: &'a Value,
        emit: ExportEmitFn<'a>,
        _: CancellationToken,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        self.inputs.lock().unwrap().push(snapshot.clone());
        emit("html", PAYLOAD.to_vec())
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[gpui_kit::test]
async fn export_preview_writes_artifact_and_appears_in_quick_open(cx: &mut TestAppContext) {
    let renderer = Arc::new(Renderer::default());
    let mut app = DesktopHarness::launch_with_options(
        cx,
        "desktop_export",
        ServerHarnessOptions {
            export_renderer: Some(renderer.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.enqueue_llm_turn(MockTurn::text("导出的会话正文"));
        app.send_prompt(cx, "导出测试").await;
        let id = app.wait_for_assistant_text(cx, "导出的会话正文", UI).await;
        app.click(cx, "session-header-more-btn");
        app.click(cx, "session-header-export-btn");
        app.wait_for_element(cx, "export-preview-turn-0", UI).await;
        app.click(cx, "export-format-html-btn");
        app.wait_for_element(cx, "export-preview-turn-0", UI).await;
        app.click(cx, "export-generate-save-btn");
        app.wait_for_element(cx, "export-open-dir-btn", UI).await;
        let exports = app
            .rt()
            .block_on(app.client.list_recent_exports(10))
            .unwrap();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].session_id, id);
        let html = exports[0]
            .files
            .iter()
            .find(|file| file.name.ends_with(".html"))
            .expect("HTML artifact listed");
        assert_eq!(html.bytes as usize, PAYLOAD.len());
        let path = std::fs::read_dir(app.backend.fixture.artifacts_dir())
            .unwrap()
            .map(|day| day.unwrap().path().join("sessions").join(&html.name))
            .find(|path| path.is_file())
            .expect("HTML artifact on disk");
        let artifact = std::fs::read(path).unwrap();
        assert_eq!(Sha256::digest(&artifact), Sha256::digest(PAYLOAD));
        assert!(
            renderer.inputs.lock().unwrap()[0]
                .to_string()
                .contains("导出的会话正文")
        );
        app.press(cx, "ctrl-o");
        app.wait_for_element(cx, "command-palette-modal-i70mz", UI)
            .await;
    })
    .await;
}

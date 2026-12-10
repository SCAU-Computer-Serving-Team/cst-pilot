//! Headless GPUI Desktop + built-in TUI harness wired directly to a real in-process `RunningServer`.
//!
//! Uses `reduce_motion = true` for deterministic instant transitions, drives real HTTP/SSE through
//! `CstClient` and `RunningServer`, and writes a structured `FailureBundle` on assertion failures.

use std::time::Duration;

use cst_client::{ClientHandle, WorkspaceView};
use cst_desktop::open_desktop_shell_window_with_handle;
use cst_desktop::shell::{AppShell, register_shell_keys};
use gpui::{AnyWindowHandle, AppContext as _, Entity, SharedString, Size, px};
use gpui_kit::TestAppContext;
use gpui_kit::test::{TestAppContextExt, TestWindowExt};

use crate::driver::{SurfaceCapabilities, SurfaceDriver, SurfaceKind, UiSnapshot};
use crate::failure_bundle::{FailureBundle, FailureBundleInput};
use crate::mock_llm::{MockLlmServer, MockTurn};
use crate::server_harness::{E2eServerHarness, ServerHarnessOptions};

pub struct DesktopHarness {
    case_name: String,
    rt: Option<tokio::runtime::Runtime>,
    pub backend: E2eServerHarness,
    pub client: ClientHandle,
    pub window: AnyWindowHandle,
    pub shell: Entity<AppShell>,
    step_trail: Vec<String>,
}

impl DesktopHarness {
    pub fn launch(cx: &mut TestAppContext, case_name: &str) -> Result<Self, String> {
        Self::launch_with_options(cx, case_name, ServerHarnessOptions::default())
    }

    pub fn launch_with_options(
        cx: &mut TestAppContext,
        case_name: &str,
        options: ServerHarnessOptions,
    ) -> Result<Self, String> {
        cx.executor().allow_parking();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("cst-e2e-desktop")
            .build()
            .map_err(|e| format!("无法创建 E2E Tokio 运行时: {e}"))?;

        let backend = rt.block_on(E2eServerHarness::start_with_options(case_name, options))?;
        let client = backend.connect_app_client(rt.handle())?;
        rt.block_on(client.refresh_globals())
            .map_err(|e| format!("初始化全局状态失败: {e}"))?;
        rt.block_on(client.refresh_models(None))
            .map_err(|e| format!("初始化模型列表失败: {e}"))?;

        let (window, shell) = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            register_shell_keys(cx);
            open_desktop_shell_window_with_handle(client.clone(), None, cx)
                .map_err(|e| format!("无法打开无头桌面窗口: {e}"))
        })?;

        cx.simulate_window_resize(window, Size::new(px(1280.0), px(820.0)));
        cx.update_window(window, |_, win, cx| {
            win.render_frame(cx);
        })
        .map_err(|e| format!("首帧渲染失败: {e}"))?;

        let mut harness = Self {
            case_name: case_name.to_owned(),
            rt: Some(rt),
            backend,
            client,
            window,
            shell,
            step_trail: vec!["launch_desktop_real_server".to_owned()],
        };
        harness.record_step("first_frame_rendered");
        Ok(harness)
    }

    pub fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().expect("desktop harness tokio runtime")
    }

    pub fn mock_llm(&self) -> &MockLlmServer {
        self.backend.mock_llm()
    }

    pub fn enqueue_llm_turn(&self, turn: MockTurn) {
        self.backend.mock_llm().enqueue(turn);
    }

    pub fn record_step(&mut self, step: impl Into<String>) {
        self.step_trail.push(step.into());
    }

    pub fn render_frame(&self, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, win, cx| {
            win.render_frame(cx);
        })
        .expect("render_frame");
    }

    pub async fn wait_connected(&mut self, cx: &mut TestAppContext, timeout: Duration) {
        self.record_step("wait_connected");
        let client = self.client.clone();
        cx.wait_for(self.window, timeout, move |_, _| {
            client.snapshot().connected
        })
        .await;
    }

    pub async fn wait_for_element(&mut self, cx: &mut TestAppContext, id: &str, timeout: Duration) {
        self.record_step(format!("wait_for_element:{id}"));
        let id_owned = SharedString::from(id.to_owned());
        cx.wait_for(self.window, timeout, move |win, _| {
            win.try_find(id_owned.clone())
                .is_some_and(|el| el.visible())
        })
        .await;
    }

    pub fn click(&mut self, cx: &mut TestAppContext, id: &str) {
        self.record_step(format!("click:{id}"));
        let id_owned = SharedString::from(id.to_owned());
        cx.update_window(self.window, |_, win, cx| {
            win.render_frame(cx);
            win.click(id_owned.clone(), cx);
            win.render_frame(cx);
        })
        .expect("click element");
    }

    pub fn press(&mut self, cx: &mut TestAppContext, keystroke: &str) {
        self.record_step(format!("press:{keystroke}"));
        let key = keystroke.to_owned();
        cx.update_window(self.window, |_, win, cx| {
            win.render_frame(cx);
            win.press(&key, cx);
            win.render_frame(cx);
        })
        .expect("press keystroke");
    }

    /// Types text into the currently active Home or Session composer and submits via Enter.
    pub fn send_prompt(&mut self, cx: &mut TestAppContext, prompt: &str) {
        self.record_step(format!("send_prompt:len={}", prompt.chars().count()));
        let shell = self.shell.clone();
        let text = prompt.to_owned();
        cx.update_window(self.window, |_, win, cx| {
            win.render_frame(cx);
            let wb = shell.read(cx).workbench().read(cx);
            let composer = if win.try_find("workspace-session-view").is_some() {
                wb.session_composer().clone()
            } else {
                wb.home_composer().clone()
            };
            let textarea = composer.read(cx).textarea_state().clone();
            textarea.update(cx, |st, cx| {
                st.focus(win, cx);
                st.set_value(&text, win, cx);
            });
            win.render_frame(cx);
            win.press("enter", cx);
            win.render_frame(cx);
        })
        .expect("send_prompt");
    }

    /// Switches the in-window workspace between GUI and built-in Ratatui TUI.
    pub fn switch_view(&mut self, cx: &mut TestAppContext, target: WorkspaceView) {
        self.record_step(format!("switch_view:{target:?}"));
        let shell = self.shell.clone();
        cx.update_window(self.window, |_, win, cx| {
            shell.update(cx, |s, cx| s.switch_workspace_view(target, win, cx));
            win.render_frame(cx);
        })
        .expect("switch_view");
    }

    /// Waits until the active session finishes running and contains at least one assistant text
    /// matching `expected_substring`.
    pub async fn wait_for_assistant_text(
        &mut self,
        cx: &mut TestAppContext,
        expected_substring: &str,
        timeout: Duration,
    ) -> String {
        self.record_step(format!("wait_for_assistant_text:{expected_substring}"));
        let client = self.client.clone();
        let needle = expected_substring.to_owned();
        cx.wait_for(self.window, timeout, move |_, _| {
            let snap = client.snapshot();
            let Some(sid) = client.with_workspace(|ws| ws.active_session_id().map(str::to_owned))
            else {
                return false;
            };
            let Some(view) = snap.loaded_sessions.get(&sid) else {
                return false;
            };
            if view.running {
                return false;
            }
            view.messages.iter().any(|msg| {
                msg.get("role").and_then(|r| r.as_str()) == Some("assistant")
                    && serde_json::to_string(msg).is_ok_and(|s| s.contains(&needle))
            })
        })
        .await;

        self.client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
            .expect("active session after assistant reply")
    }

    /// Writes a machine-readable `FailureBundle` on disk for fast diagnosis.
    pub fn write_failure_bundle(
        &self,
        failed_step: &str,
        assertion_message: &str,
    ) -> Result<std::path::PathBuf, String> {
        let events = self.backend.recent_events(20);
        let sse = self
            .backend
            .mock_llm
            .as_ref()
            .map(|m| m.recent_sse_frames(15))
            .unwrap_or_default();
        let bundle = FailureBundle::build(FailureBundleInput {
            case_name: &self.case_name,
            surface: self.surface().as_str(),
            failed_step,
            assertion_message,
            step_trail: self.step_trail.clone(),
            ui_snapshot: self.snapshot(),
            collected_events: &events,
            sse_frames: &sse,
            screenshot_path: None,
        });
        bundle.write_to_disk()
    }
}

impl SurfaceDriver for DesktopHarness {
    fn surface(&self) -> SurfaceKind {
        let is_tui = self
            .client
            .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui);
        if is_tui {
            SurfaceKind::Tui
        } else {
            SurfaceKind::Desktop
        }
    }

    fn capabilities(&self) -> SurfaceCapabilities {
        match self.surface() {
            SurfaceKind::Tui => SurfaceCapabilities::TUI,
            SurfaceKind::Desktop => SurfaceCapabilities::DESKTOP,
            SurfaceKind::Web => SurfaceCapabilities::WEB,
        }
    }

    fn snapshot(&self) -> UiSnapshot {
        let snap = self.client.snapshot();
        let active_session_id = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let active_view = self.client.with_workspace(|ws| ws.active_view());
        UiSnapshot {
            surface: self.surface().as_str().to_owned(),
            route: format!("{active_view:?}"),
            active_session_id,
            visible_nodes: Vec::new(),
            active_modals: Vec::new(),
            visible_texts: vec![format!(
                "connected={} channel={:?} sessions={}",
                snap.connected,
                snap.channel_mode,
                snap.sessions.len()
            )],
            console_errors: Vec::new(),
        }
    }
}

impl Drop for DesktopHarness {
    fn drop(&mut self) {
        // Non-blocking teardown only (`arch-boundaries` forbids `block_on` in `Drop`).
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

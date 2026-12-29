//! Headless GPUI Desktop + built-in TUI harness wired directly to a real in-process `RunningServer`.
//!
//! Uses `reduce_motion = true` for deterministic instant transitions, drives real HTTP/SSE through
//! `CstClient` and `RunningServer`, and writes a structured `FailureBundle` on assertion failures.

use std::panic::{AssertUnwindSafe, resume_unwind};
use std::time::{Duration, Instant};

use cst_client::{ClientHandle, WorkspaceView};
use cst_desktop::open_desktop_shell_window_with_handle;
use cst_desktop::shell::{AppShell, register_shell_keys};
use futures_util::FutureExt;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Entity, EntityInputHandler, SharedString, Size, Window,
    px,
};
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;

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

    /// Report a failed journey with the original assertion and live window state.
    pub async fn run(
        &mut self,
        cx: &mut TestAppContext,
        journey: impl AsyncFnOnce(&mut Self, &mut TestAppContext),
    ) {
        if let Err(panic) = AssertUnwindSafe(journey(self, cx)).catch_unwind().await {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("journey panicked");
            let mut snapshot = self.snapshot();
            let _ = cx.update_window(self.window, |_, window, cx| {
                snapshot.route = format!("{:?}", self.shell.read(cx).route());
                use gpui_kit::base::test_support::{snapshots, texts};
                for node in snapshots(window).into_iter().filter(|node| node.visible()) {
                    let path = format!("{:?}", node.path());
                    if node.role() == Some(gpui::Role::Dialog) {
                        snapshot.active_modals.push(path.clone());
                    }
                    snapshot.visible_nodes.push(path);
                }
                snapshot.visible_texts.extend(
                    texts(window)
                        .into_iter()
                        .filter(|text| text.visible())
                        .map(|text| text.text().to_owned()),
                );
                if self.surface() == SurfaceKind::Tui {
                    snapshot.visible_texts.extend(
                        self.shell
                            .read(cx)
                            .tui_view()
                            .read(cx)
                            .rendered_plain_lines()
                            .into_iter()
                            .filter(|line| !line.trim().is_empty()),
                    );
                }
            });
            let step = self
                .step_trail
                .last()
                .map(String::as_str)
                .unwrap_or("launch");
            match self.write_failure_bundle(step, message, snapshot) {
                Ok(path) => {
                    eprintln!("Failure bundle: {}", path.display());
                    {
                        let non_poll: Vec<String> = self
                            .backend
                            .recent_events(120)
                            .into_iter()
                            .filter(|e| {
                                !matches!(
                                    e.message.as_str(),
                                    "GET /api/app/tui-settings -> 200"
                                        | "GET /api/app/settings -> 200"
                                        | "GET /api/auth -> 200"
                                        | "GET /api/models -> 200"
                                        | "GET /api/settings/auto-naming -> 200"
                                )
                            })
                            .map(|e| match &e.error {
                                Some(err) => format!(
                                    "[{}] {}: {} [error {}: {}]",
                                    e.event_name,
                                    e.level.as_str(),
                                    e.message,
                                    err.error_code.as_deref().unwrap_or("-"),
                                    cst_collect::redact_hard_credentials(&err.error_message)
                                ),
                                None => format!(
                                    "[{}] {}: {}",
                                    e.event_name,
                                    e.level.as_str(),
                                    e.message
                                ),
                            })
                            .collect();
                        let snap = self.client.snapshot();
                        let sessions: Vec<String> = snap
                            .loaded_sessions
                            .iter()
                            .map(|(sid, s)| {
                                format!(
                                    "{sid}: running={} msgs={} runbook_execs={:?}",
                                    s.running,
                                    s.messages.len(),
                                    s.runbook_executions
                                        .iter()
                                        .map(|r| format!(
                                            "{}:{}:{:?}:{:?}:out={:?}",
                                            r.step_index,
                                            r.status,
                                            r.exit_code,
                                            r.error_summary,
                                            r.output
                                        ))
                                        .collect::<Vec<_>>()
                                )
                            })
                            .collect();
                        eprintln!(
                            "Failure summary: step={step} trail={:?} sessions={:?} non_poll_events={:?}",
                            self.step_trail, sessions, non_poll
                        );
                    }
                }
                Err(error) => eprintln!("Failure bundle: {error}"),
            }
            resume_unwind(panic);
        }
    }

    pub fn frame<T>(
        &self,
        cx: &mut TestAppContext,
        inspect: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        cx.update_window(self.window, |_, win, cx| {
            win.render_frame(cx);
            inspect(win, cx)
        })
        .expect("desktop window is open")
    }

    pub fn resize(&self, cx: &mut TestAppContext, width: f32, height: f32) {
        cx.simulate_window_resize(self.window, Size::new(px(width), px(height)));
        self.render_frame(cx);
    }

    pub fn active_session_id(&self) -> String {
        self.client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
            .expect("active session")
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

    /// Wait on a rendered predicate using a real deadline: the GPUI test clock
    /// does not advance on its own while parked for HTTP/SSE. Uses post-frame
    /// sleep instead of a burst interval so slow CI runners never busy-spin and
    /// starve external child processes (e.g. WMI / PowerShell 5.1).
    pub async fn wait_for(
        &self,
        cx: &mut TestAppContext,
        timeout: Duration,
        mut ready: impl FnMut(&mut Window, &mut App) -> bool,
    ) {
        let interval = Duration::from_millis(25);
        let deadline = Instant::now() + timeout;
        while !self.frame(cx, &mut ready) {
            assert!(
                Instant::now() < deadline,
                "UI condition timed out after {timeout:?}"
            );
            let sleep = {
                let _runtime = self.rt().enter();
                tokio::time::sleep(interval)
            };
            sleep.await;
            cx.executor().advance_clock(interval);
        }
    }

    pub async fn wait_connected(&mut self, cx: &mut TestAppContext, timeout: Duration) {
        self.record_step("wait_connected");
        let client = self.client.clone();
        self.wait_for(cx, timeout, move |_, _| client.snapshot().connected)
            .await;
    }

    pub async fn wait_for_element(&mut self, cx: &mut TestAppContext, id: &str, timeout: Duration) {
        self.record_step(format!("wait_for_element:{id}"));
        let id_owned = SharedString::from(id.to_owned());
        self.wait_for(cx, timeout, move |win, _| {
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

    /// Waits until the active composer finishes any in-flight submit or model-change continuation
    /// on the GPUI executor so the next Enter press is never silently dropped.
    pub async fn wait_composer_ready(&self, cx: &mut TestAppContext, timeout: Duration) {
        let shell = self.shell.clone();
        self.wait_for(cx, timeout, move |win, cx| {
            let wb = shell.read(cx).workbench().read(cx);
            let composer = if win.try_find("workspace-session-view").is_some() {
                wb.session_composer()
            } else {
                wb.home_composer()
            };
            !composer.read(cx).is_submitting()
        })
        .await;
    }

    pub async fn send_prompt(&mut self, cx: &mut TestAppContext, prompt: &str) {
        self.wait_composer_ready(cx, Duration::from_secs(15)).await;
        self.set_draft(cx, prompt);
        self.press(cx, "enter");
    }

    /// Replaces the active desktop draft via the real composer.
    pub fn set_draft(&mut self, cx: &mut TestAppContext, text: &str) {
        self.record_step(format!("set_draft:len={}", text.chars().count()));
        let shell = self.shell.clone();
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
                st.set_selected_range(0..st.value().len(), cx);
                EntityInputHandler::replace_text_in_range(st, None, text, win, cx);
            });
            win.render_frame(cx);
        })
        .expect("set desktop draft");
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

    /// Waits on client/server state without forcing an unoptimized GPUI layout and paint pass
    /// every 25ms, preventing debug-mode frame rendering from starving external Windows child
    /// processes (e.g. PowerShell 5.1 / WMI) on CI runners.
    pub async fn wait_for_client(
        &self,
        cx: &mut TestAppContext,
        timeout: Duration,
        mut ready: impl FnMut() -> bool,
    ) {
        self.render_frame(cx);
        let interval = Duration::from_millis(25);
        let frame_cadence = Duration::from_millis(500);
        let deadline = Instant::now() + timeout;
        let mut last_frame = Instant::now();
        loop {
            cx.executor().run_until_parked();
            if ready() {
                self.render_frame(cx);
                return;
            }
            if last_frame.elapsed() >= frame_cadence {
                self.render_frame(cx);
                last_frame = Instant::now();
                if ready() {
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "UI condition timed out after {timeout:?}"
            );
            let sleep = {
                let _runtime = self.rt().enter();
                tokio::time::sleep(interval)
            };
            sleep.await;
            cx.executor().advance_clock(interval);
        }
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
        self.wait_for_client(cx, timeout, move || {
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
    fn write_failure_bundle(
        &self,
        failed_step: &str,
        assertion_message: &str,
        ui_snapshot: UiSnapshot,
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
            ui_snapshot,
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
        self.backend.request_stop();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

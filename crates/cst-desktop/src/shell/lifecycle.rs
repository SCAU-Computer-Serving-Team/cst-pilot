use super::*;

impl AppShell {
    pub fn open_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_dialog.open || self.shutting_down {
            return;
        }
        self.update_dialog.open = true;
        self.update_dialog.busy_error = None;
        self.update_dialog.prior_focus = window.focused(cx);
        if self.exit_dialog.is_none()
            && self.snapshot.channel_mode != ChannelModeDto::WebActive
            && self.web_switch_confirm.is_none()
        {
            self.update_dismiss_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn update_handoff_active(&self) -> bool {
        self.update_dialog.handoff_locked
            || self.update_dialog.launch_pending
            || (self.update_dialog.open
                && self.snapshot.update_state.as_ref().is_some_and(|update| {
                    matches!(
                        update.status.phase,
                        UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired
                    )
                }))
    }

    pub(super) fn trigger_update_prepare(&mut self, cx: &mut Context<Self>) {
        if !self.update_dialog.open
            || self.update_dialog.prepare_pending
            || self.update_dialog.cancel_pending
            || self.update_handoff_active()
        {
            return;
        }
        self.update_dialog.prepare_pending = true;
        self.update_dialog.busy_error = None;
        self.update_dialog.auto_launch_when_ready = true;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.prepare_update().await;
            let _ = client.refresh_globals().await;
            let _ = weak.update(cx, |this, cx| {
                this.update_dialog.prepare_pending = false;
                if let Err(err) = res {
                    this.update_dialog.auto_launch_when_ready = false;
                    // Ignore expected conflict error when user explicitly cancelled an in-flight download.
                    let phase = this.snapshot.update_state.as_ref().map(|u| u.status.phase);
                    if phase == Some(UpdatePhaseDto::Failed) {
                        this.update_dialog.busy_error = Some(SharedString::from(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn trigger_update_cancel(&mut self, cx: &mut Context<Self>) {
        if self.update_dialog.cancel_pending || self.update_handoff_active() {
            return;
        }
        self.update_dialog.cancel_pending = true;
        self.update_dialog.auto_launch_when_ready = false;
        self.update_dialog.busy_error = None;
        let op_id = self
            .snapshot
            .update_state
            .as_ref()
            .and_then(|u| u.status.operation_id.clone());
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.cancel_update(op_id.as_deref()).await;
            let _ = client.refresh_globals().await;
            let _ = weak.update(cx, |this, cx| {
                this.update_dialog.cancel_pending = false;
                if let Err(err) = res {
                    this.show_workspace_error(err.to_string(), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn complete_update_handoff_exit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.allow_immediate_close && self.update_dialog.handoff_locked {
            return;
        }
        self.update_dialog.open = true;
        self.update_dialog.handoff_locked = true;
        self.update_dialog.launch_pending = false;
        self.allow_immediate_close = true;
        cx.notify();
        crate::flush_desktop_logger_before_quit("update_handoff", "update_dialog", cx);
        window.remove_window();
        cx.quit();
    }

    pub(super) fn trigger_update_launch_handoff(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.update_dialog.open
            || self.exit_check_pending
            || self.exit_dialog.is_some()
            || self.shutting_down
            || self.update_handoff_active()
            || self.snapshot.channel_mode == ChannelModeDto::WebActive
            || self.web_switch_confirm.is_some()
        {
            return;
        }
        self.update_dialog.auto_launch_when_ready = false;
        self.update_dialog.launch_pending = true;
        self.update_dialog.busy_error = None;
        self.update_trap_focus.focus(window, cx);
        cx.notify();
        let client = self.client.clone();
        let restart_ui = match self.client.with_workspace(|ws| ws.active_view()) {
            WorkspaceView::Tui => "tui",
            WorkspaceView::Gui => "desktop",
        };
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.launch_update(restart_ui).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.update_dialog.launch_pending = false;
                match res {
                    Ok(_) => {
                        this.complete_update_handoff_exit(window, cx);
                    }
                    Err(ClientError::Conflict { message, .. }) => {
                        this.update_dialog.open = true;
                        this.update_dialog.busy_error = Some(SharedString::from(message));
                        this.restore_surface_focus(None, window, cx);
                        cx.notify();
                    }
                    Err(err) => {
                        // If SSE already delivered the trusted ExitRequired receipt, finish exit rather than staying locked.
                        let has_exit_receipt =
                            this.snapshot.update_state.as_ref().is_some_and(|u| {
                                u.status.phase == UpdatePhaseDto::ExitRequired
                                    && u.status.launch.is_some()
                            });
                        if has_exit_receipt {
                            this.complete_update_handoff_exit(window, cx);
                            return;
                        }
                        this.update_dialog.open = true;
                        this.update_dialog.busy_error = Some(SharedString::from(err.to_string()));
                        this.restore_surface_focus(None, window, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn request_close_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exit_dialog.is_some()
            || self.exit_check_pending
            || self.shutting_down
            || self.update_handoff_active()
        {
            return;
        }
        self.exit_check_pending = true;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let check_res = cx
                .background_executor()
                .spawn({
                    let c = client.clone();
                    async move { c.check_exit().await }
                })
                .await;

            let report = check_res.unwrap_or_else(|_| {
                // A failed lifecycle query must not bypass confirmation for local drafts or active runbook steps.
                let local = client.check_web_switch();
                let active_runbook_runs = client
                    .snapshot()
                    .loaded_sessions
                    .values()
                    .flat_map(|s| s.runbook_executions.iter())
                    .filter(|e| e.status == "running")
                    .count();
                ExitCheckReport {
                    running_sessions: 0,
                    pending_server_inbox: 0,
                    active_exports: 0,
                    active_runbook_runs,
                    active_shells: 0,
                    unresolved_local_outbox: local.unresolved_local_outbox,
                    unsent_drafts: local.unsent_drafts,
                }
            });
            let _ = weak.update_in(cx, |this, window, cx| {
                this.exit_check_pending = false;
                if report.requires_confirmation() {
                    this.exit_dialog = Some(ExitDialogModalState {
                        report,
                        exiting: false,
                        prior_focus: window.focused(cx),
                    });
                    this.exit_cancel_focus.focus(window, cx);
                    cx.notify();
                } else {
                    this.execute_final_shutdown(window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn execute_final_shutdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shutting_down || self.update_handoff_active() {
            return;
        }
        self.shutting_down = true;
        self.clear_workspace_secrets(cx);
        if let Some(ref mut d) = self.exit_dialog {
            d.exiting = true;
            cx.notify();
        }
        let pending_patch = self.bounds_tracker.take_pending_patch();
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let _ = client
                .spawn_tokio({
                    let c = client.clone();
                    async move {
                        if let Some(patch) = pending_patch {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(200),
                                c.patch_desktop_settings(patch),
                            )
                            .await;
                        }
                        let _ = c.shutdown_and_exit().await;
                        Ok(())
                    }
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.allow_immediate_close = true;
                crate::flush_desktop_logger_before_quit("quit", "exit_dialog", cx);
                window.remove_window();
                cx.quit();
            });
        })
        .detach();
    }

    pub(super) fn trigger_open_web(
        &mut self,
        force: bool,
        pen_dev: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.web_transition_pending || self.shutting_down || self.update_handoff_active() {
            return;
        }
        let pen_dev_script = if pen_dev {
            resolve_pen_dev_script()
        } else {
            None
        };
        let effective_pen_dev = pen_dev_script.is_some();
        if !force && self.client.check_web_switch().requires_confirmation() {
            if self.web_switch_confirm.is_some() {
                return;
            }
            self.web_switch_confirm = Some(WebSwitchConfirmState {
                prior_focus: window.focused(cx),
                pen_dev: effective_pen_dev,
            });
            self.web_switch_cancel_focus.focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(confirm) = self.web_switch_confirm.take() {
            self.restore_surface_focus(confirm.prior_focus, window, cx);
            cx.notify();
        }
        self.web_transition_pending = true;
        self.web_open_in_pen_dev = effective_pen_dev;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res: Result<Option<String>, String> = cx
                .background_executor()
                .spawn(async move {
                    let opened = client.open_web().await.map_err(|e| e.to_string())?;
                    if let Some(script_path) = pen_dev_script {
                        let (port, ticket) = parse_loopback_web_launch_url(&opened.url)
                            .ok_or_else(|| "无法解析本机网页端调试入口与票据。".to_owned())?;
                        launch_pen_web_handoff(&script_path, port, &ticket)?;
                        Ok(None)
                    } else {
                        Ok(Some(opened.url))
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.web_transition_pending = false;
                match res {
                    Ok(Some(url)) => {
                        open_url_in_trusted_browser(&url);
                        cx.notify();
                    }
                    Ok(None) => {
                        this.show_top_notice("已切至 Pen 画布调试（127.0.0.1:18431）。", cx);
                        cx.notify();
                    }
                    Err(err) => {
                        this.web_open_in_pen_dev = false;
                        this.show_workspace_error(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn trigger_close_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.web_transition_pending
            || self.shutting_down
            || self.snapshot.channel_mode != ChannelModeDto::WebActive
        {
            return;
        }
        self.web_transition_pending = true;
        self.web_open_in_pen_dev = false;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { client.close_web().await })
                .await;
            let _ = weak.update_in(cx, |this, _, cx| {
                this.web_transition_pending = false;
                if let Err(err) = res {
                    this.show_workspace_error(err.to_string(), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn is_trusted_browser_url(url: &str) -> bool {
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return false;
    }
    let authority = |rest: &str| {
        rest.split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    if let Some(rest) = url.strip_prefix("http://127.0.0.1:") {
        let port = authority(rest);
        return port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|p| p != 0);
    }
    url.strip_prefix("https://").is_some_and(|rest| {
        let host = authority(rest);
        !host.is_empty() && !host.contains('@')
    })
}

pub fn open_url_in_trusted_browser(url: &str) {
    if !is_trusted_browser_url(url) {
        return;
    }
    #[cfg(all(windows, not(any(test, feature = "test-support"))))]
    {
        let owned_url = url.to_owned();
        // Run ShellExecuteW off the GPUI UI thread so Win32 COM/Shell message pumping
        // never re-enters WndProc while GPUI holds a mutable App RefCell borrow.
        let _ = std::thread::Builder::new()
            .name("cst-open-browser".into())
            .spawn(move || {
                use std::ffi::OsStr;
                use std::os::windows::ffi::OsStrExt;
                use windows::Win32::System::Com::{
                    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
                    CoUninitialize,
                };
                use windows::Win32::UI::Shell::ShellExecuteW;
                use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
                use windows::core::PCWSTR;

                // SAFETY: Initializes STA COM on this dedicated worker thread; paired with
                // `CoUninitialize` below only when initialization succeeds.
                let com_ok = unsafe {
                    CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok()
                };
                let verb: Vec<u16> = OsStr::new("open").encode_wide().chain([0]).collect();
                let target: Vec<u16> = OsStr::new(&owned_url).encode_wide().chain([0]).collect();
                // SAFETY: The verb and target are live NUL-terminated strings; optional arguments are null.
                let launched = unsafe {
                    let res = ShellExecuteW(
                        None,
                        PCWSTR(verb.as_ptr()),
                        PCWSTR(target.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                    (res.0 as isize) > 32
                };
                if com_ok {
                    // SAFETY: Matches successful `CoInitializeEx` on this worker thread.
                    unsafe {
                        CoUninitialize();
                    }
                }
                if !launched && let Ok(win_dir) = cst_os::windows_directory() {
                    let _ = std::process::Command::new(win_dir.join("explorer.exe"))
                        .arg(&owned_url)
                        .spawn();
                }
            });
    }
    #[cfg(any(not(windows), test, feature = "test-support"))]
    {
        let _ = url;
    }
}

fn is_pen_dev_repo_root(dir: &std::path::Path) -> bool {
    dir.join("scripts")
        .join("dev")
        .join("pen-web-dev.ps1")
        .is_file()
        && dir.join("design").join("cst-pilot-web.pen").is_file()
        && dir
            .join("src")
            .join("web")
            .join("frontend")
            .join("vite.config.ts")
            .is_file()
}

fn resolve_pen_dev_script() -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(root) = std::env::var("CST_PILOT_ROOT")
        && !root.trim().is_empty()
    {
        candidates.push(std::path::PathBuf::from(root));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cursor = exe.parent();
        for _ in 0..4 {
            if let Some(dir) = cursor {
                candidates.push(dir.to_path_buf());
                cursor = dir.parent();
            } else {
                break;
            }
        }
    }
    for root in candidates {
        if is_pen_dev_repo_root(&root) {
            return Some(root.join("scripts").join("dev").join("pen-web-dev.ps1"));
        }
    }
    None
}

fn parse_loopback_web_launch_url(url: &str) -> Option<(u16, String)> {
    let rest = url.strip_prefix("http://127.0.0.1:")?;
    let (port_str, tail) = rest.split_once('/')?;
    let port = port_str.parse::<u16>().ok()?;
    let query = tail.strip_prefix('?')?;
    for pair in query.split('&') {
        if let Some(ticket) = pair.strip_prefix("ticket=")
            && !ticket.is_empty()
            && ticket
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Some((port, ticket.to_owned()));
        }
    }
    None
}

fn launch_pen_web_handoff(
    script_path: &std::path::Path,
    backend_port: u16,
    ticket: &str,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let port_arg = backend_port.to_string();
        let script_str = script_path.to_string_lossy().into_owned();
        let args = [
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
            &script_str,
            "-Mode",
            "desktop-handoff",
            "-BackendPort",
            &port_arg,
            "-Ticket",
            ticket,
        ];
        let mut last_err = None;
        for shell in ["pwsh.exe", "powershell.exe"] {
            let mut cmd = std::process::Command::new(shell);
            cmd.args(args).creation_flags(CREATE_NO_WINDOW);
            match cmd.status() {
                Ok(status) if status.success() => return Ok(()),
                Ok(status) => {
                    last_err = Some(format!(
                        "Pen 调试桥接脚本退出码异常（{}）。",
                        status.code().unwrap_or(-1)
                    ));
                    break;
                }
                Err(err) => {
                    last_err = Some(format!("无法启动 {shell}：{err}"));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "无法启动 Pen 画布开发桥接脚本。".to_owned()))
    }
    #[cfg(not(windows))]
    {
        let _ = (script_path, backend_port, ticket);
        Err("当前平台暂不支持 Pen 画布移交启动。".to_owned())
    }
}

#[cfg(test)]
mod pen_dev_handoff_tests {
    use super::{is_trusted_browser_url, parse_loopback_web_launch_url};

    #[test]
    fn accepts_only_loopback_http_and_https_browser_urls() {
        assert!(is_trusted_browser_url("http://127.0.0.1:52831/?ticket=abc"));
        assert!(is_trusted_browser_url("https://example.com/docs"));
        assert!(!is_trusted_browser_url("http://example.com/insecure"));
        assert!(!is_trusted_browser_url("http://127.0.0.1:123@example.com/"));
        assert!(!is_trusted_browser_url("http://127.0.0.1:65536/"));
        assert!(!is_trusted_browser_url("https://example.com/\0hidden"));
        assert!(!is_trusted_browser_url("https:///"));
        assert!(!is_trusted_browser_url(
            "file:///C:/Windows/System32/cmd.exe"
        ));
        assert!(!is_trusted_browser_url("javascript:alert(1)"));
    }

    #[test]
    fn parses_valid_loopback_ticket_url() {
        assert_eq!(
            parse_loopback_web_launch_url("http://127.0.0.1:43210/?ticket=a1b2c3d4"),
            Some((43210, "a1b2c3d4".to_owned()))
        );
    }

    #[test]
    fn rejects_non_loopback_or_malformed_ticket_url() {
        assert_eq!(
            parse_loopback_web_launch_url("http://localhost:43210/?ticket=abc"),
            None
        );
        assert_eq!(
            parse_loopback_web_launch_url("http://127.0.0.1:43210/?ticket=bad;cmd"),
            None
        );
        assert_eq!(
            parse_loopback_web_launch_url("http://127.0.0.1:43210/"),
            None
        );
    }
}

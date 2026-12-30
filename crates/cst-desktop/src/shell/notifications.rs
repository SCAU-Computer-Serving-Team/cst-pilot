use super::*;

impl AppShell {
    fn schedule_banner_dismiss(
        &mut self,
        is_error: bool,
        deadline: BannerDeadline,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |weak, cx| {
            let executor = cx.background_executor();
            let wait = deadline.remaining_at(executor.now());
            executor.timer(wait).await;
            let _ = weak.update(cx, |this, cx| {
                let (timer, task, message) = if is_error {
                    (
                        &mut this.error_banner_timer,
                        &mut this.error_dismiss_task,
                        &mut this.workspace_error,
                    )
                } else {
                    (
                        &mut this.notice_banner_timer,
                        &mut this.notice_dismiss_task,
                        &mut this.top_notice,
                    )
                };
                if timer.expire(deadline, cx.background_executor().now()) {
                    *message = None;
                    *task = None;
                    if !is_error {
                        this.top_notice_warning = false;
                        this.top_notice_actions.clear();
                    }
                    cx.notify();
                }
            });
        });
        if is_error {
            self.error_dismiss_task = Some(task);
        } else {
            self.notice_dismiss_task = Some(task);
        }
    }

    pub(super) fn set_banner_hovered(
        &mut self,
        is_error: bool,
        generation: u64,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_error && self.workspace_error.is_some() {
            return;
        }
        let (timer, task) = if is_error {
            (&mut self.error_banner_timer, &mut self.error_dismiss_task)
        } else {
            (&mut self.notice_banner_timer, &mut self.notice_dismiss_task)
        };
        if timer.generation() != generation || timer.is_hovered() == hovered {
            return;
        }
        if let Some(deadline) = timer.set_hovered(hovered, cx.background_executor().now()) {
            self.schedule_banner_dismiss(is_error, deadline, cx);
        } else if timer.is_paused() {
            *task = None;
        }
    }

    pub(super) fn set_banner_focused(
        &mut self,
        is_error: bool,
        generation: u64,
        focused: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_error && self.workspace_error.is_some() {
            return;
        }
        let (timer, task) = if is_error {
            (&mut self.error_banner_timer, &mut self.error_dismiss_task)
        } else {
            (&mut self.notice_banner_timer, &mut self.notice_dismiss_task)
        };
        if timer.generation() != generation || timer.is_focused() == focused {
            return;
        }
        if let Some(deadline) = timer.set_focused(focused, cx.background_executor().now()) {
            self.schedule_banner_dismiss(is_error, deadline, cx);
        } else if timer.is_paused() {
            *task = None;
        }
    }

    pub fn show_workspace_error(
        &mut self,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.show_workspace_error_with_duration(message, motion::BANNER_AUTO_DISMISS, cx);
    }

    pub fn show_workspace_error_with_duration(
        &mut self,
        message: impl Into<SharedString>,
        duration: std::time::Duration,
        cx: &mut Context<Self>,
    ) {
        // The error replaces the notice hitbox. Unmounting it emits no leave.
        let notice_gen = self.notice_banner_timer.generation();
        self.set_banner_hovered(false, notice_gen, false, cx);
        self.set_banner_focused(false, notice_gen, false, cx);
        self.workspace_error = Some(message.into());
        let deadline = self
            .error_banner_timer
            .start_with_duration(cx.background_executor().now(), duration);
        self.schedule_banner_dismiss(true, deadline, cx);
        cx.notify();
    }

    pub fn show_top_notice(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.top_notice = Some(message.into());
        self.top_notice_warning = false;
        self.top_notice_actions.clear();
        let deadline = self
            .notice_banner_timer
            .start(cx.background_executor().now());
        self.schedule_banner_dismiss(false, deadline, cx);
        cx.notify();
    }

    pub(super) fn show_top_notice_with_action(
        &mut self,
        message: impl Into<SharedString>,
        action: TopNoticeAction,
        cx: &mut Context<Self>,
    ) {
        self.top_notice = Some(message.into());
        self.top_notice_warning = false;
        self.top_notice_actions = vec![action];
        let deadline = self
            .notice_banner_timer
            .start(cx.background_executor().now());
        self.schedule_banner_dismiss(false, deadline, cx);
        cx.notify();
    }

    pub(super) fn show_top_warning_with_actions(
        &mut self,
        message: impl Into<SharedString>,
        actions: Vec<TopNoticeAction>,
        duration: std::time::Duration,
        cx: &mut Context<Self>,
    ) {
        self.top_notice = Some(message.into());
        self.top_notice_warning = true;
        self.top_notice_actions = actions;
        let deadline = self
            .notice_banner_timer
            .start_with_duration(cx.background_executor().now(), duration);
        self.schedule_banner_dismiss(false, deadline, cx);
        cx.notify();
    }

    pub(super) fn render_active_or_exiting_banner(
        &mut self,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let active = if let Some(ref err_msg) = self.workspace_error {
            Some((
                true,
                false,
                err_msg.clone(),
                self.error_banner_timer.generation(),
            ))
        } else if let Some(ref notice) = self.top_notice {
            Some((
                false,
                self.top_notice_warning,
                notice.clone(),
                self.notice_banner_timer.generation(),
            ))
        } else {
            None
        };
        let is_open = active.is_some();
        if let Some((is_error, is_warning, ref msg, _)) = active {
            let act_labels = if is_error {
                Vec::new()
            } else {
                self.top_notice_actions
                    .iter()
                    .map(|a| a.label.clone())
                    .collect()
            };
            self.last_banner = Some((is_error, is_warning, msg.clone(), act_labels));
        }
        let progress = self
            .banner_presence
            .sample(
                if is_open { 1.0_f32 } else { 0.0 },
                Transition::new(if is_open {
                    motion::NORMAL
                } else {
                    motion::SURFACE_CLOSE
                })
                .ease(motion::ease_out()),
                window,
                cx,
            )
            .value
            .clamp(0.0, 1.0);
        if !is_open && progress <= 0.001 {
            self.last_banner = None;
            return None;
        }
        let (is_error, is_warning, msg, generation, cached_action_labels) = match active {
            Some((is_err, is_warn, msg, banner_gen)) => (is_err, is_warn, msg, banner_gen, None),
            None => {
                let (is_err, is_warn, msg, act_labels) = self.last_banner.clone()?;
                (is_err, is_warn, msg, 0, Some(act_labels))
            }
        };
        if is_open {
            if is_error {
                let focused_now = self.error_banner_focus.contains_focused(window, cx);
                if self.error_banner_timer.is_focused() != focused_now {
                    self.set_banner_focused(true, generation, focused_now, cx);
                }
            } else {
                let active_action_count = self
                    .top_notice_actions
                    .len()
                    .min(self.notice_action_focuses.len());
                let focused_now = self.notice_banner_focus.is_focused(window)
                    || self.notice_action_focuses[..active_action_count]
                        .iter()
                        .any(|fh| fh.is_focused(window));
                if self.notice_banner_timer.is_focused() != focused_now {
                    self.set_banner_focused(false, generation, focused_now, cx);
                }
            }
        }
        let has_subpage_header = !self.route.uses_sky_shader() && !self.shows_tui();
        let ent_hover = entity.clone();
        if is_error {
            Some(
                render_workspace_error_bar(
                    is_open,
                    has_subpage_header,
                    progress,
                    msg,
                    palette,
                    transparency_enabled,
                    scale_factor,
                    is_open.then_some(&self.error_banner_focus),
                    move |hovered, _, cx| {
                        ent_hover.update(cx, |this, cx| {
                            this.set_banner_hovered(true, generation, *hovered, cx)
                        });
                    },
                )
                .into_any_element(),
            )
        } else {
            while self.notice_action_focuses.len() < self.top_notice_actions.len() {
                self.notice_action_focuses
                    .push(cx.focus_handle().tab_stop(true));
            }
            let actions: Vec<(
                SharedString,
                Option<overlays::NoticeActionFn>,
                Option<FocusHandle>,
            )> = if is_open {
                self.top_notice_actions
                    .iter()
                    .enumerate()
                    .map(|(idx, act)| {
                        let act = act.clone();
                        let ent_act = entity.clone();
                        let cb: overlays::NoticeActionFn = match act.kind {
                            TopNoticeActionKind::UndoBranchSwitch {
                                session_id,
                                previous_leaf_id,
                                selected_leaf_id,
                            } => Rc::new(move |_, cx| {
                                let s = session_id.clone();
                                let leaf = previous_leaf_id.clone();
                                let expected = selected_leaf_id.clone();
                                ent_act.update(cx, |this, cx| {
                                    this.top_notice = None;
                                    this.top_notice_warning = false;
                                    this.top_notice_actions.clear();
                                    this.notice_dismiss_task = None;
                                    let client = this.client.clone();
                                    cx.spawn(async move |weak, cx| {
                                        let res = client
                                            .navigate_session_tree_to_leaf(
                                                s.clone(),
                                                leaf,
                                                Some(expected),
                                            )
                                            .await;
                                        let _ = weak.update(cx, |this, cx| match res {
                                            Ok(_) => {
                                                this.activate_session_by_id(s, cx);
                                                this.show_top_notice("已返回原分支", cx);
                                            }
                                            Err(err) => {
                                                this.show_workspace_error(err.to_string(), cx)
                                            }
                                        });
                                    })
                                    .detach();
                                    cx.notify();
                                });
                            }),
                            TopNoticeActionKind::OpenSavedCapture { capture_id } => {
                                Rc::new(move |_, cx| {
                                    let cid = capture_id.clone();
                                    ent_act.update(cx, |this, cx| {
                                        let client = this.client.clone();
                                        cx.spawn(async move |weak, cx| {
                                            if let Err(err) =
                                                client.open_saved_capture_directory(cid).await
                                            {
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.show_workspace_error(err.to_string(), cx);
                                                });
                                            }
                                        })
                                        .detach();
                                    });
                                })
                            }
                            TopNoticeActionKind::SwitchCapturePresetHigh => {
                                Rc::new(move |_, cx| {
                                    ent_act.update(cx, |this, cx| {
                                        this.top_notice = None;
                                        this.top_notice_warning = false;
                                        this.top_notice_actions.clear();
                                        this.notice_dismiss_task = None;
                                        let client = this.client.clone();
                                        cx.spawn(async move |weak, cx| {
                                            let res = client
                                                .patch_capture_settings(serde_json::json!({
                                                    "compression": { "preset": "high" }
                                                }))
                                                .await;
                                            let _ = weak.update(cx, |this, cx| match res {
                                                Ok(_) => {
                                                    this.show_top_notice(
                                                        "已切换图像质量为「高」，可重新截图",
                                                        cx,
                                                    );
                                                }
                                                Err(err) => {
                                                    this.show_workspace_error(err.to_string(), cx)
                                                }
                                            });
                                        })
                                        .detach();
                                        cx.notify();
                                    });
                                })
                            }
                        };
                        let action_focus = self.notice_action_focuses.get(idx).cloned();
                        (act.label, Some(cb), action_focus)
                    })
                    .collect()
            } else {
                cached_action_labels
                    .unwrap_or_default()
                    .into_iter()
                    .map(|label| (label, None, None))
                    .collect()
            };
            Some(
                render_top_notice_banner(
                    is_open,
                    has_subpage_header,
                    is_warning,
                    progress,
                    msg,
                    actions,
                    palette,
                    transparency_enabled,
                    scale_factor,
                    is_open.then_some(&self.notice_banner_focus),
                    window,
                    move |hovered, _, cx| {
                        ent_hover.update(cx, |this, cx| {
                            this.set_banner_hovered(false, generation, *hovered, cx)
                        });
                    },
                )
                .into_any_element(),
            )
        }
    }
}

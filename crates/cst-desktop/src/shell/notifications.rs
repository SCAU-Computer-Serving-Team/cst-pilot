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
                        this.top_notice_action = None;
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
        } else if timer.is_hovered() {
            *task = None;
        }
    }

    pub fn show_workspace_error(
        &mut self,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        // The error replaces the notice hitbox. Unmounting it emits no leave.
        self.set_banner_hovered(false, self.notice_banner_timer.generation(), false, cx);
        self.workspace_error = Some(message.into());
        let deadline = self
            .error_banner_timer
            .start(cx.background_executor().now());
        self.schedule_banner_dismiss(true, deadline, cx);
        cx.notify();
    }

    pub fn show_top_notice(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.top_notice = Some(message.into());
        self.top_notice_action = None;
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
        self.top_notice_action = Some(action);
        let deadline = self
            .notice_banner_timer
            .start(cx.background_executor().now());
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
            Some((true, err_msg.clone(), self.error_banner_timer.generation()))
        } else if let Some(ref notice) = self.top_notice {
            Some((false, notice.clone(), self.notice_banner_timer.generation()))
        } else {
            None
        };
        let is_open = active.is_some();
        if let Some((is_error, ref msg, _)) = active {
            let act_label = if is_error {
                None
            } else {
                self.top_notice_action.as_ref().map(|a| a.label.clone())
            };
            self.last_banner = Some((is_error, msg.clone(), act_label));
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
        let (is_error, msg, generation, cached_action_label) = match active {
            Some((is_err, msg, banner_gen)) => (is_err, msg, banner_gen, None),
            None => {
                let (is_err, msg, act_label) = self.last_banner.clone()?;
                (is_err, msg, 0, act_label)
            }
        };
        let ent_hover = entity.clone();
        if is_error {
            Some(
                render_workspace_error_bar(
                    is_open,
                    progress,
                    msg,
                    palette,
                    transparency_enabled,
                    scale_factor,
                    move |hovered, _, cx| {
                        ent_hover.update(cx, |this, cx| {
                            this.set_banner_hovered(true, generation, *hovered, cx)
                        });
                    },
                )
                .into_any_element(),
            )
        } else {
            let (action_label, on_action) = match self.top_notice_action.clone() {
                Some(act) if is_open => {
                    let ent_act = entity.clone();
                    let sid_back = act.session_id.clone();
                    let leaf_back = act.previous_leaf_id.clone();
                    let selected_leaf = act.selected_leaf_id.clone();
                    let cb: overlays::NoticeActionFn = Rc::new(move |_, cx| {
                        let s = sid_back.clone();
                        let leaf = leaf_back.clone();
                        let expected = selected_leaf.clone();
                        ent_act.update(cx, |this, cx| {
                            this.top_notice = None;
                            this.top_notice_action = None;
                            this.notice_dismiss_task = None;
                            let client = this.client.clone();
                            cx.spawn(async move |weak, cx| {
                                let res = client
                                    .navigate_session_tree_to_leaf(s.clone(), leaf, Some(expected))
                                    .await;
                                let _ = weak.update(cx, |this, cx| match res {
                                    Ok(_) => {
                                        this.activate_session_by_id(s, cx);
                                        this.show_top_notice("已返回原分支", cx);
                                    }
                                    Err(err) => this.show_workspace_error(err.to_string(), cx),
                                });
                            })
                            .detach();
                            cx.notify();
                        });
                    });
                    (Some(act.label), Some(cb))
                }
                _ => (cached_action_label, None),
            };
            Some(
                render_top_notice_banner(
                    is_open,
                    progress,
                    msg,
                    action_label,
                    on_action,
                    palette,
                    transparency_enabled,
                    scale_factor,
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

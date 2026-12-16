use super::*;

impl AppShell {
    pub fn sidebar_search_input(&self) -> &Entity<InputState> {
        &self.sidebar_search_input
    }

    pub fn sidebar_search_state(&self) -> &SidebarSearchState {
        &self.sidebar_search
    }

    pub(super) fn clear_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_selection_seq = self.search_selection_seq.wrapping_add(1);
        self.sidebar_search_debounce_task = None;
        self.sidebar_search_prefetch_title_task = None;
        self.sidebar_search_prefetch_content_task = None;
        self.sidebar_search.clear();
        self.sidebar_search_input.update(cx, |st, cx| {
            st.set_value("", window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn on_sidebar_search_changed(&mut self, cx: &mut Context<Self>) {
        let raw_query = self.sidebar_search_input.read(cx).value().to_string();
        let trimmed = raw_query.trim().to_owned();
        self.sidebar_search_debounce_task = None;
        self.sidebar_search_prefetch_title_task = None;
        self.sidebar_search_prefetch_content_task = None;

        if trimmed.is_empty() {
            self.sidebar_search.clear();
            cx.notify();
            return;
        }

        let active_sid = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let sessions = self.all_sessions_view.read(cx).visible_sessions();
        let local_preview = search_local_preloaded_sessions(
            &trimmed,
            active_sid.as_deref(),
            &sessions,
            &self.snapshot.loaded_sessions,
        );
        let seq = self
            .sidebar_search
            .begin_query(trimmed.clone(), local_preview);
        cx.notify();

        let client = self.client.clone();
        self.sidebar_search_debounce_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let res = client
                .search_sessions(
                    trimmed,
                    active_sid,
                    0,
                    SEARCH_PAGE_SIZE,
                    0,
                    SEARCH_PAGE_SIZE,
                    None,
                )
                .await;
            let _ = weak.update(cx, |this, cx| {
                if seq != this.sidebar_search.request_seq {
                    return;
                }
                this.sidebar_search_debounce_task = None;
                match res {
                    Ok(resp) => {
                        if let Some((next_title, next_content)) =
                            this.sidebar_search.apply_first_page(seq, resp)
                        {
                            if let Some(off) = next_title {
                                this.spawn_sidebar_search_prefetch_titles(seq, off, cx);
                            }
                            if let Some(off) = next_content {
                                this.spawn_sidebar_search_prefetch_contents(seq, off, cx);
                            }
                        }
                    }
                    Err(_) => {
                        this.sidebar_search.mark_first_page_failed(seq);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn spawn_sidebar_search_prefetch_titles(
        &mut self,
        seq: u64,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let query = self.sidebar_search.query.clone();
        if query.trim().is_empty() {
            return;
        }
        let token = self.sidebar_search.snapshot_token.clone();
        let active_sid = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let client = self.client.clone();
        self.sidebar_search_prefetch_title_task = Some(cx.spawn(async move |weak, cx| {
            let res = client
                .search_sessions(query, active_sid, offset, SEARCH_PAGE_SIZE, 0, 1, token)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if seq != this.sidebar_search.request_seq {
                    return;
                }
                this.sidebar_search_prefetch_title_task = None;
                match res {
                    Ok(resp) => {
                        if this.sidebar_search.snapshot_token.as_deref()
                            != Some(resp.snapshot_token.as_str())
                        {
                            this.on_sidebar_search_changed(cx);
                            return;
                        }
                        if let Some(next_off) = this.sidebar_search.finish_title_prefetch(
                            seq,
                            resp.title_matches,
                            resp.title_has_more,
                        ) {
                            this.spawn_sidebar_search_prefetch_titles(seq, next_off, cx);
                        }
                    }
                    Err(_) => this.sidebar_search.fail_title_prefetch(seq),
                }
                cx.notify();
            });
        }));
    }

    fn spawn_sidebar_search_prefetch_contents(
        &mut self,
        seq: u64,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let query = self.sidebar_search.query.clone();
        if query.trim().is_empty() {
            return;
        }
        let token = self.sidebar_search.snapshot_token.clone();
        let active_sid = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let client = self.client.clone();
        self.sidebar_search_prefetch_content_task = Some(cx.spawn(async move |weak, cx| {
            let res = client
                .search_sessions(query, active_sid, 0, 1, offset, SEARCH_PAGE_SIZE, token)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if seq != this.sidebar_search.request_seq {
                    return;
                }
                this.sidebar_search_prefetch_content_task = None;
                match res {
                    Ok(resp) => {
                        if this.sidebar_search.snapshot_token.as_deref()
                            != Some(resp.snapshot_token.as_str())
                        {
                            this.on_sidebar_search_changed(cx);
                            return;
                        }
                        if let Some(next_off) = this.sidebar_search.finish_content_prefetch(
                            seq,
                            resp.content_matches,
                            resp.content_has_more,
                        ) {
                            this.spawn_sidebar_search_prefetch_contents(seq, next_off, cx);
                        }
                    }
                    Err(_) => this.sidebar_search.fail_content_prefetch(seq),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn expand_sidebar_search_titles(&mut self, cx: &mut Context<Self>) {
        let seq = self.sidebar_search.request_seq;
        match self.sidebar_search.click_expand_titles() {
            ExpandAction::Appended {
                next_prefetch_offset: Some(next_off),
            } => {
                self.spawn_sidebar_search_prefetch_titles(seq, next_off, cx);
            }
            ExpandAction::FetchNow { offset } => {
                self.spawn_sidebar_search_prefetch_titles(seq, offset, cx);
            }
            ExpandAction::Appended {
                next_prefetch_offset: None,
            }
            | ExpandAction::WaitingInFlight
            | ExpandAction::None => {}
        }
        cx.notify();
    }

    pub(super) fn expand_sidebar_search_contents(&mut self, cx: &mut Context<Self>) {
        let seq = self.sidebar_search.request_seq;
        match self.sidebar_search.click_expand_contents() {
            ExpandAction::Appended {
                next_prefetch_offset: Some(next_off),
            } => {
                self.spawn_sidebar_search_prefetch_contents(seq, next_off, cx);
            }
            ExpandAction::FetchNow { offset } => {
                self.spawn_sidebar_search_prefetch_contents(seq, offset, cx);
            }
            ExpandAction::Appended {
                next_prefetch_offset: None,
            }
            | ExpandAction::WaitingInFlight
            | ExpandAction::None => {}
        }
        cx.notify();
    }

    fn open_session_tree_focus(
        &mut self,
        sid: String,
        focus_entry_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prior = window
            .focused(cx)
            .filter(|focus| focus != &self.root_focus)
            .or_else(|| Some(self.workbench.read(cx).session_composer_focus(cx)));
        self.set_workspace_route(ShellRoute::Session, SessionSubView::Tree, cx);
        self.session_subview_prior_focus = prior;
        self.branch_tree_view.update(cx, |view, cx| {
            view.set_session_id_and_focus(sid, focus_entry_id, window, cx);
        });
    }

    pub(super) fn select_sidebar_search_content(
        &mut self,
        hit: ContentSearchMatchDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_selection_seq = self.search_selection_seq.wrapping_add(1);
        let selection_seq = self.search_selection_seq;
        let sid = hit.session_id.clone();
        let entry_id = hit.best_hit.entry_id.clone();
        let query = self.sidebar_search.query.clone();

        if hit.best_hit.on_active_branch {
            self.activate_session_by_id(sid.clone(), cx);
            self.workbench
                .update(cx, |wb, cx| wb.locate_entry(sid, entry_id, query, cx));
            self.root_focus.focus(window, cx);
            return;
        }

        let is_running = self
            .snapshot
            .loaded_sessions
            .get(&sid)
            .is_some_and(|s| s.running)
            || self
                .snapshot
                .sessions
                .iter()
                .any(|s| s.id == sid && s.running);
        if is_running {
            self.activate_session_by_id(sid.clone(), cx);
            self.open_session_tree_focus(sid, entry_id, window, cx);
            self.show_top_notice("当前会话正在输出，已在分支树定位该节点。", cx);
            return;
        }

        let target_leaf = hit
            .best_hit
            .branch_leaf_id
            .clone()
            .unwrap_or_else(|| entry_id.clone());
        let client = self.client.clone();
        self.root_focus.focus(window, cx);
        cx.spawn_in(window, async move |weak, cx| {
            let tree = client.get_session_tree(sid.clone()).await;
            if !weak
                .update_in(cx, |this, _, _| this.search_selection_seq == selection_seq)
                .unwrap_or(false)
            {
                return;
            }
            let nav_res = async {
                let tree = tree?;
                let previous_leaf = tree["leafId"].as_str().map(str::to_owned);
                client
                    .navigate_session_tree_to_leaf(
                        sid.clone(),
                        target_leaf.clone(),
                        previous_leaf.clone(),
                    )
                    .await?;
                Ok::<_, cst_client::ClientError>(previous_leaf)
            }
            .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.search_selection_seq != selection_seq
                    || this.snapshot.channel_mode == ChannelModeDto::WebActive
                {
                    return;
                }
                match nav_res {
                    Ok(previous_leaf) => {
                        this.activate_session_by_id(sid.clone(), cx);
                        this.workbench.update(cx, |wb, cx| {
                            wb.locate_entry(sid.clone(), entry_id, query, cx);
                        });
                        if let Some(prev_leaf) = previous_leaf.filter(|prev| prev != &target_leaf) {
                            this.show_top_notice_with_action(
                                "已切换至历史分支",
                                TopNoticeAction {
                                    label: SharedString::from("返回原分支"),
                                    kind: TopNoticeActionKind::UndoBranchSwitch {
                                        session_id: sid,
                                        previous_leaf_id: prev_leaf,
                                        selected_leaf_id: target_leaf,
                                    },
                                },
                                cx,
                            );
                        } else {
                            this.show_top_notice("已切换至历史分支", cx);
                        }
                    }
                    Err(err) => {
                        this.activate_session_by_id(sid.clone(), cx);
                        this.open_session_tree_focus(sid, entry_id, window, cx);
                        this.show_top_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }
}

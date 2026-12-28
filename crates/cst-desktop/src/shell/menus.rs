use std::collections::BTreeSet;
use std::sync::Arc;

use cst_client::ThemeModeDto;

use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::{Icon, input::InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, MouseMoveEvent,
    ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::sessions::resolve_batch_context_targets;
use crate::theme::kbd_focus::{
    KbdDynamicSpec, KbdTone, pointer_moved_past_threshold, render_gliding_dynamic_indicator,
};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, layout, motion, radius, scale, space,
};

use super::sidebar::{MAX_RECENT_SIDEBAR_SESSIONS, ShellRoute, filter_recent_sidebar_sessions};
use super::title_failure_modal::{
    AI_RENAME_BATCH_CONCURRENCY, TitleFailureItem, TitleFailureModalState,
};
use super::{AppShell, RenameSessionModalState};

impl AppShell {
    fn sidebar_batch_menu_targets(&self, clicked_sid: &str, cx: &App) -> Vec<String> {
        let recent_ids: Vec<String> =
            filter_recent_sidebar_sessions(&self.all_sessions_view.read(cx).visible_sessions(), "")
                .into_iter()
                .map(|s| s.id)
                .collect();
        resolve_batch_context_targets(clicked_sid, &self.sidebar_selected_ids, &recent_ids)
    }

    pub(super) fn trigger_ai_rename_sessions(
        &mut self,
        session_ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut seen = BTreeSet::new();
        let visible = self.all_sessions_view.read(cx).visible_sessions();
        let mut targets: Vec<(String, String)> = Vec::new();
        for sid in session_ids {
            if !sid.is_empty()
                && !self.ai_rename_in_flight.contains(&sid)
                && seen.insert(sid.clone())
            {
                let title = visible
                    .iter()
                    .find(|s| s.id == sid)
                    .or_else(|| self.snapshot.sessions.iter().find(|s| s.id == sid))
                    .map(|s| s.title.clone())
                    .unwrap_or_default();
                targets.push((sid, title));
            }
        }
        if targets.is_empty() {
            return;
        }
        for (sid, _) in &targets {
            self.ai_rename_in_flight.insert(sid.clone());
        }

        let client = self.client.clone();
        let sem = Arc::clone(&self.ai_rename_semaphore);
        let run_epoch = *self.ai_rename_epoch_tx.borrow();
        let epoch_tx = self.ai_rename_epoch_tx.clone();

        if targets.len() == 1 {
            let (sid, title) = targets.remove(0);
            let done_sid = sid.clone();
            let mut epoch_rx = epoch_tx.subscribe();
            let client_refresh = client.clone();
            cx.spawn_in(window, async move |weak, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let permit = tokio::select! {
                            biased;
                            _ = epoch_rx.wait_for(|e| *e != run_epoch) => return None,
                            p = sem.acquire_owned() => p.ok()?,
                        };
                        let outcome = tokio::select! {
                            biased;
                            _ = epoch_rx.wait_for(|e| *e != run_epoch) => None,
                            r = client.reset_session_title(sid) => Some(r),
                        };
                        drop(permit);
                        outcome
                    })
                    .await;
                let succeeded = res.as_ref().is_some_and(Result::is_ok);
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.ai_rename_in_flight.remove(&done_sid);
                    if let Some(Err(err)) = res
                        && *this.ai_rename_epoch_tx.borrow() == run_epoch
                        && this.snapshot.channel_mode != cst_client::ChannelModeDto::WebActive
                    {
                        let prior = window.focused(cx);
                        this.show_title_failure_modal(
                            TitleFailureModalState::manual_single(
                                done_sid,
                                title,
                                err.to_string(),
                                prior,
                            ),
                            window,
                            cx,
                        );
                    }
                });
                if succeeded {
                    let _ = client_refresh.refresh_globals().await;
                }
            })
            .detach();
            return;
        }

        let total = targets.len();
        let tracked_ids: Vec<String> = targets.iter().map(|(sid, _)| sid.clone()).collect();
        let worker_count = AI_RENAME_BATCH_CONCURRENCY.min(total);
        let queue = Arc::new(std::sync::Mutex::new(
            targets
                .into_iter()
                .enumerate()
                .collect::<std::collections::VecDeque<_>>(),
        ));
        let mut workers = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let sem = Arc::clone(&sem);
            let client = client.clone();
            let mut epoch_rx = epoch_tx.subscribe();
            workers.push(cx.background_executor().spawn(async move {
                let mut local = Vec::new();
                loop {
                    if *epoch_rx.borrow() != run_epoch {
                        break;
                    }
                    let next = { queue.lock().expect("ai rename queue").pop_front() };
                    let Some((idx, (sid, title))) = next else {
                        break;
                    };
                    let permit = tokio::select! {
                        biased;
                        _ = epoch_rx.wait_for(|e| *e != run_epoch) => break,
                        p = Arc::clone(&sem).acquire_owned() => match p {
                            Ok(p) => p,
                            Err(_) => break,
                        },
                    };
                    if *epoch_rx.borrow() != run_epoch {
                        drop(permit);
                        break;
                    }
                    let res = tokio::select! {
                        biased;
                        _ = epoch_rx.wait_for(|e| *e != run_epoch) => {
                            drop(permit);
                            break;
                        }
                        r = client.reset_session_title(sid.clone()) => r,
                    };
                    drop(permit);
                    if res.is_ok() {
                        let _ = client.refresh_globals().await;
                    }
                    local.push((idx, sid, title, res));
                }
                local
            }));
        }

        cx.spawn_in(window, async move |weak, cx| {
            let mut results = Vec::with_capacity(total);
            for worker in workers {
                results.extend(worker.await);
            }
            results.sort_by_key(|(idx, _, _, _)| *idx);
            let completed_total = results.len();
            let failures: Vec<TitleFailureItem> = results
                .into_iter()
                .filter_map(|(_, sid, title, res)| {
                    res.err().map(|err| TitleFailureItem {
                        session_id: sid,
                        title,
                        reason: err.to_string(),
                    })
                })
                .collect();
            let _ = weak.update_in(cx, |this, window, cx| {
                for sid in &tracked_ids {
                    this.ai_rename_in_flight.remove(sid);
                }
                if !failures.is_empty()
                    && *this.ai_rename_epoch_tx.borrow() == run_epoch
                    && this.snapshot.channel_mode != cst_client::ChannelModeDto::WebActive
                {
                    let prior = window.focused(cx);
                    this.show_title_failure_modal(
                        TitleFailureModalState::manual_batch(completed_total, failures, prior),
                        window,
                        cx,
                    );
                }
            });
            let _ = client.refresh_globals().await;
        })
        .detach();
    }

    pub(super) fn activate_sidebar_menu_item(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((sid, _)) = self.sidebar_context_menu.clone() else {
            return;
        };
        if self.sidebar_batch_mode {
            let targets = self.sidebar_batch_menu_targets(&sid, cx);
            let clicked_in_selection = self.sidebar_selected_ids.contains(&sid);
            match idx {
                0 => {
                    self.dismiss_sidebar_menu(window, cx);
                    if clicked_in_selection {
                        self.sidebar_selected_ids.clear();
                        self.sidebar_batch_mode = false;
                        cx.notify();
                    }
                    self.trigger_ai_rename_sessions(targets, window, cx);
                }
                1 => {
                    let prior = self
                        .sidebar_menu_prior_focus
                        .take()
                        .or_else(|| Some(self.sidebar_collapse_focus.clone()));
                    self.sidebar_context_menu = None;
                    self.sidebar_menu_kbd_active = false;
                    if !targets.is_empty() {
                        self.sidebar_batch_delete_confirm =
                            Some(super::SidebarBatchDeleteModalState {
                                targets,
                                clear_batch_mode: clicked_in_selection,
                                prior_focus: prior,
                            });
                        self.sidebar_batch_delete_cancel_focus.focus(window, cx);
                    }
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        match idx {
            0 => {
                let prior = self
                    .sidebar_menu_prior_focus
                    .take()
                    .or_else(|| Some(self.sidebar_collapse_focus.clone()));
                self.sidebar_context_menu = None;
                self.sidebar_menu_kbd_active = false;
                let Some(session) = self
                    .all_sessions_view
                    .read(cx)
                    .visible_sessions()
                    .into_iter()
                    .find(|session| session.id == sid)
                else {
                    self.restore_surface_focus(prior, window, cx);
                    cx.notify();
                    return;
                };
                let input = cx.new(|cx| {
                    let mut st = InputState::new(window, cx).placeholder("输入新会话标题…");
                    st.set_value(session.title, window, cx);
                    st.focus(window, cx);
                    st
                });
                self.rename_modal = Some(RenameSessionModalState {
                    session_id: sid,
                    input,
                    prior_focus: prior,
                });
                cx.notify();
            }
            1 => {
                self.dismiss_sidebar_menu(window, cx);
                self.trigger_ai_rename_sessions(vec![sid], window, cx);
            }
            2 => {
                self.dismiss_sidebar_menu(window, cx);
                self.sidebar_batch_mode = true;
                self.sidebar_selected_ids.clear();
                cx.notify();
            }
            3 => {
                self.dismiss_sidebar_menu(window, cx);
                self.all_sessions_view.update(cx, |view, cx| {
                    view.delete_sessions_optimistic(vec![sid], false, cx)
                });
            }
            _ => {}
        }
    }

    pub(super) fn activate_account_menu_item(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let logged_in = self.snapshot.account.as_ref().is_some_and(|a| a.signed_in);
        match idx {
            0 => {
                self.account_menu_open = false;
                self.account_menu_kbd_active = false;
                self.set_route(
                    if logged_in {
                        ShellRoute::Account
                    } else {
                        ShellRoute::Login
                    },
                    cx,
                );
                cx.notify();
            }
            1 => {
                self.account_menu_open = false;
                self.account_menu_kbd_active = false;
                self.open_settings_route(None, true, window, cx);
            }
            2 => {
                self.cycle_theme_mode(window, cx);
            }
            3 => {
                self.close_account_menu(window, cx);
                super::open_url_in_trusted_browser(
                    "https://github.com/SCAU-Computer-Serving-Team/cst-pilot/issues/new",
                );
            }
            4 => {
                self.close_account_menu(window, cx);
                self.request_close_flow(window, cx);
            }
            _ => {}
        }
    }

    pub(super) fn activate_topbar_session_more_item(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sid) = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
        else {
            return;
        };
        match idx {
            0 => {
                self.topbar_session_more_open = false;
                self.topbar_session_more_kbd_active = false;
                self.topbar_session_more_prior_focus = None;
                self.open_session_tree(sid, true, window, cx);
            }
            1 => {
                self.topbar_session_more_open = false;
                self.topbar_session_more_kbd_active = false;
                self.topbar_session_more_prior_focus = None;
                self.open_session_export(sid, true, window, cx);
            }
            _ => {}
        }
    }

    /// Context menu `UWt8w` (single: `200px` wide, `4px` padding) and `fNUa6` (batch: `164px` wide, `6px` padding).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_sidebar_context_menu(
        &self,
        interactive: bool,
        progress: f32,
        _sid: &str,
        anchor_pos: Point<Pixels>,
        viewport_size: gpui_kit::Size<Pixels>,
        palette: &DesktopPalette,
        _transparency_enabled: bool,
        scale_factor: f32,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let batch_mode = self.sidebar_batch_mode;
        let ent_rename = entity.clone();
        let ent_ai_rename = entity.clone();
        let ent_manage = entity.clone();
        let ent_del = entity.clone();
        let ent_backdrop = entity.clone();
        let ent_move = entity.clone();
        let kbd_active = interactive && self.sidebar_menu_kbd_active;
        let kbd_style = self.snapshot.desktop_settings.keyboard_focus_style;
        self.sidebar_menu_tracker.clear();
        let tr_rename = self.sidebar_menu_tracker.clone();
        let tr_ai_rename = self.sidebar_menu_tracker.clone();
        let tr_manage = self.sidebar_menu_tracker.clone();
        let tr_delete = self.sidebar_menu_tracker.clone();
        let ai_rename_slot = if batch_mode { 0 } else { 1 };
        let del_slot = if batch_mode { 1 } else { 3 };
        let active_spec = kbd_active.then(|| {
            let idx = self.sidebar_menu_idx.min(del_slot);
            let tone = if idx == del_slot {
                KbdTone::Danger
            } else {
                KbdTone::Neutral
            };
            KbdDynamicSpec::row(format!("ctx-{idx}")).with_tone(tone)
        });

        let menu_w = if batch_mode { 164.0 } else { 200.0 };
        let est_h = if batch_mode { 84.0 } else { 152.0 };
        let raw_x = f32::from(anchor_pos.x);
        let raw_y = f32::from(anchor_pos.y);
        let max_x = (f32::from(viewport_size.width) - (menu_w + 8.0)).max(8.0);
        let max_y = (f32::from(viewport_size.height) - est_h - 8.0).max(8.0);
        let menu_x = if raw_x <= 0.5 && raw_y <= 0.5 {
            84.0
        } else {
            raw_x.clamp(8.0, max_x)
        };
        let menu_y = if raw_x <= 0.5 && raw_y <= 0.5 {
            160.0
        } else {
            raw_y.clamp(8.0, max_y)
        };

        let mut menu_box = div()
            .id(if interactive {
                "sidebar-session-context-menu"
            } else {
                "sidebar-session-context-menu-exit"
            })
            .opacity(0.01 + 0.99 * progress)
            .relative()
            .top(px(motion::snap_device_px(
                -4.0 * (1.0 - progress),
                scale_factor,
            )))
            .shadow(motion::scale_shadows(
                palette.flat_popover_shadows(),
                progress * progress,
            ))
            .w(px(menu_w))
            .p(if batch_mode { px(6.0) } else { space::XS })
            .rounded(radius::ROW)
            .bg(palette.bg_glass)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(space::MICRO);

        if !batch_mode {
            menu_box = menu_box.child(
                apply_scale(div(), scale::UI)
                    .id(if interactive {
                        "sidebar-ctx-rename"
                    } else {
                        "sidebar-ctx-rename-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .child(
                        Icon::new(IconName::Pencil)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("重命名"))
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .a11y_menuitem("sidebar-ctx-rename", "重命名")
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                .on_prepaint(move |bounds, _, _| tr_rename.set("ctx-0", bounds))
                                .on_click(move |_, window, cx| {
                                    ent_rename.update(cx, |this, cx| {
                                        this.activate_sidebar_menu_item(0, window, cx);
                                    });
                                })
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
            );
        }

        menu_box = menu_box.child(
            apply_scale(div(), scale::UI)
                .id(if interactive {
                    "sidebar-ctx-ai-rename"
                } else {
                    "sidebar-ctx-ai-rename-exit"
                })
                .relative()
                .h(height::CONTROL)
                .px(space::SM)
                .rounded(radius::CONTROL)
                .text_color(palette.text_primary)
                .flex()
                .items_center()
                .gap(space::SM)
                .child(
                    Icon::new(IconName::Sparkles)
                        .size(px(16.0))
                        .text_color(palette.text_secondary),
                )
                .child(cjk_inline_label("AI 重命名"))
                .map(|el| {
                    if interactive {
                        el.test_support()
                            .a11y_menuitem("sidebar-ctx-ai-rename", "AI 重命名")
                            .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                            .on_prepaint(move |bounds, _, _| {
                                tr_ai_rename.set(format!("ctx-{ai_rename_slot}"), bounds);
                            })
                            .on_click(move |_, window, cx| {
                                ent_ai_rename.update(cx, |this, cx| {
                                    this.activate_sidebar_menu_item(ai_rename_slot, window, cx);
                                });
                            })
                            .into_any_element()
                    } else {
                        el.into_any_element()
                    }
                }),
        );

        if !batch_mode {
            menu_box = menu_box.child(
                apply_scale(div(), scale::UI)
                    .id(if interactive {
                        "sidebar-ctx-manage"
                    } else {
                        "sidebar-ctx-manage-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .child(
                        Icon::new(IconName::ListChecks)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("管理"))
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .a11y_menuitem("sidebar-ctx-manage", "管理")
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                .on_prepaint(move |bounds, _, _| tr_manage.set("ctx-2", bounds))
                                .on_click(move |_, window, cx| {
                                    ent_manage.update(cx, |this, cx| {
                                        this.activate_sidebar_menu_item(2, window, cx);
                                    });
                                })
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
            );
        }

        menu_box = menu_box
            .child(
                div()
                    .relative()
                    .px(if batch_mode { space::SM } else { space::XS })
                    .py(space::MICRO)
                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .id(if interactive {
                        "sidebar-ctx-delete"
                    } else {
                        "sidebar-ctx-delete-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .text_color(palette.status_danger)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .child(
                        Icon::new(IconName::Trash)
                            .size(px(16.0))
                            .text_color(palette.status_danger),
                    )
                    .child(cjk_inline_label("删除"))
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .a11y_menuitem("sidebar-ctx-delete", "删除")
                                .when(!kbd_active, |el| {
                                    el.hover(|s| s.bg(palette.status_danger_subtle))
                                })
                                .on_prepaint(move |bounds, _, _| {
                                    tr_delete.set(format!("ctx-{del_slot}"), bounds);
                                })
                                .on_click(move |_, window, cx| {
                                    ent_del.update(cx, |this, cx| {
                                        this.activate_sidebar_menu_item(del_slot, window, cx);
                                    });
                                })
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
            );
        if interactive {
            menu_box = menu_box
                .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                    ent_move.update(cx, |this, cx| {
                        if this.sidebar_menu_kbd_active
                            && pointer_moved_past_threshold(
                                &mut this.sidebar_menu_last_pointer,
                                ev.position,
                            )
                        {
                            this.sidebar_menu_kbd_active = false;
                            cx.notify();
                        }
                    });
                })
                .child(render_gliding_dynamic_indicator(
                    "sidebar-ctx-menu-kbd",
                    kbd_style,
                    active_spec,
                    self.sidebar_menu_tracker.clone(),
                    palette,
                    window,
                    cx,
                ));
        }

        let menu_box = if interactive {
            menu_box
                .test_support()
                .role(gpui::Role::Menu)
                .accessibility_id("sidebar-session-context-menu")
                .aria_label("会话右键菜单")
                .track_focus(&self.sidebar_menu_focus)
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .into_any_element()
        } else {
            menu_box.into_any_element()
        };

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| {
                el.on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    ent_backdrop.update(cx, |this, cx| {
                        this.dismiss_sidebar_menu(window, cx);
                    });
                })
            })
            .child(
                div()
                    .absolute()
                    .top(px(menu_y))
                    .left(px(menu_x))
                    .child(menu_box),
            )
    }

    pub(super) fn render_recent_drawer_popover(
        &self,
        progress: f32,
        active_session_id: Option<&str>,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let scale_factor = window.scale_factor();
        let mut sorted: Vec<_> = self.snapshot.sessions.as_ref().clone();
        sorted.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        if sorted.len() > MAX_RECENT_SIDEBAR_SESSIONS {
            sorted.truncate(MAX_RECENT_SIDEBAR_SESSIONS);
        }

        let interactive = self.recent_drawer_open;
        let (rows_scroll, rows_smooth) =
            crate::theme::smooth_scroll::keyed_smooth_scroll_pair("recent-drawer-rows", window, cx);
        let mut rows = div()
            .id("recent-drawer-rows")
            .relative()
            .max_h(px(320.0))
            .when(interactive, |el| {
                el.overflow_y_scroll().track_scroll(&rows_scroll)
            })
            .when(!interactive, |el| el.overflow_hidden())
            .flex()
            .flex_col()
            .gap(space::MICRO);

        if sorted.is_empty() {
            rows = rows.child(
                apply_scale(div(), scale::UI)
                    .px(space::SM)
                    .py(space::MD)
                    .text_color(palette.text_muted)
                    .child("暂无历史会话"),
            );
        } else {
            for sess in &sorted {
                let sid = sess.id.clone();
                let is_active = matches!(self.route, ShellRoute::Session)
                    && active_session_id == Some(sid.as_str());
                let is_unread = !is_active && self.completed_unread.unread_ids().contains(&sid);
                let title = if sess.title.trim().is_empty() {
                    SharedString::from("新对话")
                } else {
                    SharedString::from(sess.title.clone())
                };
                let drawer_row_label = if is_unread {
                    SharedString::from(format!("{title}（已完成）"))
                } else {
                    title.clone()
                };
                let drawer_row_id = SharedString::from(format!("drawer-session-{sid}"));
                let ent = entity.clone();
                rows = rows.child(
                    apply_scale(
                        div(),
                        if is_active {
                            scale::UI_MEDIUM
                        } else {
                            scale::UI
                        },
                    )
                    .id(drawer_row_id.clone())
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .bg(if is_active {
                        palette.bg_item_active
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_color(if is_active {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::SM)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(cjk_inline_label(title)),
                    )
                    .children(is_unread.then(|| {
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(palette.accent_solid),
                            )
                    }))
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .a11y_listitem(drawer_row_id, drawer_row_label, is_active)
                                .hover(|s| {
                                    s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                                })
                                .on_click(move |_, window, cx| {
                                    ent.update(cx, |this, cx| {
                                        this.activate_session_by_id(sid.clone(), cx);
                                        this.root_focus.focus(window, cx);
                                    });
                                })
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
                );
            }
        }

        let ent_all = entity.clone();
        let ent_backdrop = entity.clone();

        let width = px(264.0);
        let anchor_x = self.recent_btn_anchor_x.get().max(16.0);
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| {
                el.occlude()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        ent_backdrop.update(cx, |this, cx| this.close_recent_drawer(window, cx));
                    })
            })
            .child(
                div().absolute().top(px(38.0)).left(px(anchor_x)).child(
                    div()
                        .id(if interactive {
                            "recent-sessions-drawer"
                        } else {
                            "recent-sessions-drawer-exit"
                        })
                        .opacity(0.01 + 0.99 * progress)
                        .relative()
                        .top(px(motion::snap_device_px(
                            -8.0 * (1.0 - progress),
                            scale_factor,
                        )))
                        .shadow(motion::scale_shadows(
                            palette.flat_popover_shadows(),
                            progress * progress,
                        ))
                        .w(width)
                        .p(space::XS)
                        .rounded(radius::ROW)
                        .bg(palette.bg_glass)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .flex_col()
                        .gap(space::MICRO)
                        .child(if interactive {
                            crate::theme::smooth_scroll::smooth_wheel_scroll(
                                &rows_scroll,
                                &rows_smooth,
                                cx.reduce_motion(),
                                rows,
                            )
                            .into_any_element()
                        } else {
                            rows.into_any_element()
                        })
                        .child(
                            div()
                                .relative()
                                .px(space::XS)
                                .py(space::MICRO)
                                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .id("drawer-open-all-sessions-btn")
                                .relative()
                                .h(height::CONTROL)
                                .px(space::SM)
                                .rounded(radius::CONTROL)
                                .text_color(palette.text_primary)
                                .flex()
                                .items_center()
                                .gap(space::SM)
                                .child(
                                    Icon::new(IconName::RotateCcwClock)
                                        .size(px(16.0))
                                        .text_color(palette.text_secondary),
                                )
                                .child(cjk_inline_label("查看全部会话"))
                                .map(|el| {
                                    if interactive {
                                        el.test_support()
                                            .a11y_button(
                                                "drawer-open-all-sessions-btn",
                                                "查看全部会话",
                                            )
                                            .hover(|s| s.bg(palette.bg_item_active))
                                            .on_click(move |_, window, cx| {
                                                ent_all.update(cx, |this, cx| {
                                                    this.close_recent_drawer(window, cx);
                                                    this.set_route(ShellRoute::AllSessions, cx);
                                                    this.all_sessions_view
                                                        .update(cx, |v, cx| v.focus(window, cx));
                                                });
                                            })
                                            .into_any_element()
                                    } else {
                                        el.into_any_element()
                                    }
                                }),
                        )
                        .map(|el| {
                            if interactive {
                                el.test_support()
                                    .a11y_dialog("recent-sessions-drawer", "最近会话抽屉")
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .into_any_element()
                            } else {
                                el.into_any_element()
                            }
                        }),
                ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_account_popover(
        &self,
        interactive: bool,
        progress: f32,
        palette: &DesktopPalette,
        _transparency_enabled: bool,
        scale_factor: f32,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let logged_in = self.snapshot.account.as_ref().is_some_and(|a| a.signed_in);
        let ent_auth = entity.clone();
        let ent_set = entity.clone();
        let ent_theme = entity.clone();
        let ent_feedback = entity.clone();
        let ent_exit = entity.clone();
        let ent_backdrop = entity.clone();
        let ent_move = entity.clone();
        let kbd_active = interactive && self.account_menu_kbd_active;
        let kbd_style = self.snapshot.desktop_settings.keyboard_focus_style;
        self.account_menu_tracker.clear();
        let tr_auth = self.account_menu_tracker.clone();
        let tr_set = self.account_menu_tracker.clone();
        let tr_theme = self.account_menu_tracker.clone();
        let tr_feedback = self.account_menu_tracker.clone();
        let tr_exit = self.account_menu_tracker.clone();
        let active_spec = kbd_active.then(|| {
            let idx = self.account_menu_idx.min(4);
            let tone = if idx == 4 {
                KbdTone::Danger
            } else {
                KbdTone::Neutral
            };
            KbdDynamicSpec::row(format!("acc-{idx}")).with_tone(tone)
        });

        let (theme_icon, theme_label) = match self.theme_preference {
            ThemeModeDto::System => (IconName::SunMoon, "跟随系统"),
            ThemeModeDto::Light => (IconName::Sun, "浅色"),
            ThemeModeDto::Dark => (IconName::Moon, "深色"),
        };

        let pos_div = if self.sidebar_collapsed {
            div().absolute().top(px(44.0)).right(px(124.0))
        } else {
            div()
                .absolute()
                .bottom(layout::SHELL_FRAME_INSET)
                .left(layout::SIDEBAR_WIDTH)
        };

        let account_identity = self
            .snapshot
            .account
            .as_ref()
            .filter(|a| a.signed_in)
            .map(|a| {
                let name = a.profile.name.as_deref().unwrap_or("已登录");
                match a.profile.student_id.as_deref().filter(|s| !s.is_empty()) {
                    Some(sid) => format!("{name} · {sid}"),
                    None => name.to_owned(),
                }
            });

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| {
                el.occlude()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        ent_backdrop.update(cx, |this, cx| {
                            this.close_account_menu(window, cx);
                        });
                    })
            })
            .child(
                pos_div.child(
                    div()
                        .id(if interactive {
                            "account-popover-menu"
                        } else {
                            "account-popover-menu-exit"
                        })
                        .opacity(0.01 + 0.99 * progress)
                        .relative()
                        .top(px(motion::snap_device_px(
                            if self.sidebar_collapsed { -6.0 } else { 6.0 } * (1.0 - progress),
                            scale_factor,
                        )))
                        .shadow(motion::scale_shadows(
                            palette.flat_popover_shadows(),
                            progress * progress,
                        ))
                        .w(px(224.0))
                        .p(space::XS)
                        .rounded(radius::ROW)
                        .bg(palette.bg_glass)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .flex_col()
                        .gap(space::MICRO)
                    .children(account_identity.map(|identity_label| {
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .id(if interactive {
                                        "account-menu-identity-header"
                                    } else {
                                        "account-menu-identity-header-exit"
                                    })
                                    .w_full()
                                    .px(space::SM)
                                    .py(space::SM)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(cjk_inline_label(identity_label))
                                    .map(|el| {
                                        if interactive {
                                            el.test_support().into_any_element()
                                        } else {
                                            el.into_any_element()
                                        }
                                    }),
                            )
                            .child(
                                div()
                                    .relative()
                                    .px(space::XS)
                                    .py(space::MICRO)
                                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
                            )
                    }))
                    .child(
                        apply_scale(div(), scale::UI)
                            .id(if interactive {
                                "account-menu-profile-btn"
                            } else {
                                "account-menu-profile-btn-exit"
                            })
                            .relative()
                            .h(height::CONTROL)
                            .px(space::SM)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                Icon::new(IconName::User)
                                    .size(px(15.0))
                                    .text_color(palette.text_secondary),
                            )
                            .child(cjk_inline_label(if logged_in {
                                "账号信息"
                            } else {
                                "登录 CSTOA"
                            }))
                            .map(|el| {
                                if interactive {
                                    el.test_support()
                                        .a11y_menuitem(
                                            "account-menu-profile-btn",
                                            if logged_in {
                                                "账号信息"
                                            } else {
                                                "登录 CSTOA"
                                            },
                                        )
                                        .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                        .on_prepaint(move |bounds, _, _| tr_auth.set("acc-0", bounds))
                                        .on_click(move |_, _, cx| {
                                            ent_auth.update(cx, |this, cx| {
                                                this.account_menu_open = false;
                                                this.account_menu_kbd_active = false;
                                                this.set_route(
                                                    if logged_in {
                                                        ShellRoute::Account
                                                    } else {
                                                        ShellRoute::Login
                                                    },
                                                    cx,
                                                );
                                                cx.notify();
                                            });
                                        })
                                        .into_any_element()
                                } else {
                                    el.into_any_element()
                                }
                            }),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .id(if interactive {
                                "account-menu-settings-btn"
                            } else {
                                "account-menu-settings-btn-exit"
                            })
                            .relative()
                            .h(height::CONTROL)
                            .px(space::SM)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                Icon::new(IconName::Settings)
                                    .size(px(15.0))
                                    .text_color(palette.text_secondary),
                            )
                            .child(cjk_inline_label("设置"))
                            .map(|el| {
                                if interactive {
                                    el.test_support()
                                        .a11y_menuitem("account-menu-settings-btn", "设置")
                                        .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                        .on_prepaint(move |bounds, _, _| tr_set.set("acc-1", bounds))
                                        .on_click(move |_, window, cx| {
                                            ent_set.update(cx, |this, cx| {
                                                this.account_menu_open = false;
                                                this.account_menu_kbd_active = false;
                                                this.open_settings_route(None, false, window, cx);
                                            });
                                        })
                                        .into_any_element()
                                } else {
                                    el.into_any_element()
                                }
                            }),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .id(if interactive {
                                "account-menu-theme-btn"
                            } else {
                                "account-menu-theme-btn-exit"
                            })
                            .relative()
                            .h(height::CONTROL)
                            .px(space::SM)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::SM)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::SM)
                                    .child(
                                        Icon::new(theme_icon)
                                            .size(px(15.0))
                                            .text_color(palette.text_secondary),
                                    )
                                    .child(cjk_inline_label("主题")),
                            )
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_muted)
                                    .child(cjk_inline_label(theme_label)),
                            )
                            .map(|el| {
                                if interactive {
                                    el.test_support()
                                        .a11y_menuitem(
                                            "account-menu-theme-btn",
                                            format!("主题：{theme_label}"),
                                        )
                                        .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                        .on_prepaint(move |bounds, _, _| tr_theme.set("acc-2", bounds))
                                        .on_click(move |_, window, cx| {
                                            ent_theme.update(cx, |this, cx| {
                                                this.account_menu_kbd_active = false;
                                                this.cycle_theme_mode(window, cx);
                                            });
                                        })
                                        .into_any_element()
                                } else {
                                    el.into_any_element()
                                }
                            }),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .id(if interactive {
                                "account-menu-feedback-btn"
                            } else {
                                "account-menu-feedback-btn-exit"
                            })
                            .relative()
                            .h(height::CONTROL)
                            .px(space::SM)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                Icon::new(IconName::MessageSquare)
                                    .size(px(15.0))
                                    .text_color(palette.text_secondary),
                            )
                            .child(cjk_inline_label("反馈问题"))
                            .map(|el| {
                                if interactive {
                                    el.test_support()
                                        .a11y_menuitem("account-menu-feedback-btn", "反馈问题")
                                        .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                        .on_prepaint(move |bounds, _, _| tr_feedback.set("acc-3", bounds))
                                        .on_click(move |_, window, cx| {
                                            ent_feedback.update(cx, |this, cx| {
                                                this.close_account_menu(window, cx);
                                            });
                                            super::open_url_in_trusted_browser(
                                                "https://github.com/SCAU-Computer-Serving-Team/cst-pilot/issues/new",
                                            );
                                        })
                                        .into_any_element()
                                } else {
                                    el.into_any_element()
                                }
                            }),
                    )
                    .child(
                        div()
                            .relative()
                            .px(space::XS)
                            .py(space::MICRO)
                            .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .id(if interactive {
                                "account-menu-exit-btn"
                            } else {
                                "account-menu-exit-btn-exit"
                            })
                            .relative()
                            .h(height::CONTROL)
                            .px(space::SM)
                            .rounded(radius::CONTROL)
                            .text_color(palette.status_danger)
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                Icon::new(IconName::LogOut)
                                    .size(px(15.0))
                                    .text_color(palette.status_danger),
                            )
                            .child(cjk_inline_label("退出 CST Pilot"))
                            .map(|el| {
                                if interactive {
                                    el.test_support()
                                        .a11y_menuitem("account-menu-exit-btn", "退出 CST Pilot")
                                        .when(!kbd_active, |el| {
                                            el.hover(|s| s.bg(palette.status_danger_subtle))
                                        })
                                        .on_prepaint(move |bounds, _, _| tr_exit.set("acc-4", bounds))
                                        .on_click(move |_, window, cx| {
                                            ent_exit.update(cx, |this, cx| {
                                                this.close_account_menu(window, cx);
                                                this.request_close_flow(window, cx);
                                            });
                                        })
                                        .into_any_element()
                                } else {
                                    el.into_any_element()
                                }
                            }),
                    )
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .role(gpui::Role::Menu)
                                .accessibility_id("account-popover-menu")
                                .aria_label("账号与偏好菜单")
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                                    ent_move.update(cx, |this, cx| {
                                        if this.account_menu_kbd_active
                                            && pointer_moved_past_threshold(
                                                &mut this.account_menu_last_pointer,
                                                ev.position,
                                            )
                                        {
                                            this.account_menu_kbd_active = false;
                                            cx.notify();
                                        }
                                    });
                                })
                                .child(render_gliding_dynamic_indicator(
                                    "account-menu-kbd",
                                    kbd_style,
                                    active_spec,
                                    self.account_menu_tracker.clone(),
                                    palette,
                                    window,
                                    cx,
                                ))
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
                ),
            )
    }

    /// Collapsed-sidebar session more menu (`分支树`, `导出会话`, `分享`) anchored beneath
    /// `topbar-session-more-btn` (`MKlBE` top-left).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_topbar_session_more_popover(
        &self,
        interactive: bool,
        progress: f32,
        session_id: &str,
        palette: &DesktopPalette,
        _transparency_enabled: bool,
        scale_factor: f32,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let sid_tree = session_id.to_owned();
        let sid_export = session_id.to_owned();
        let ent_tree = entity.clone();
        let ent_export = entity.clone();
        let ent_backdrop = entity.clone();
        let ent_move = entity.clone();
        let anchor_x = self.topbar_session_more_anchor_x.get().max(16.0);
        let kbd_active = interactive && self.topbar_session_more_kbd_active;
        let kbd_style = self.snapshot.desktop_settings.keyboard_focus_style;
        self.topbar_session_more_tracker.clear();
        let tr_tree = self.topbar_session_more_tracker.clone();
        let tr_export = self.topbar_session_more_tracker.clone();
        let active_spec = kbd_active.then(|| {
            let idx = self.topbar_session_more_idx.min(1);
            KbdDynamicSpec::row(format!("more-{idx}"))
        });

        let menu_card = div()
            .id(if interactive {
                "topbar-session-more-menu"
            } else {
                "topbar-session-more-menu-exit"
            })
            .opacity(0.01 + 0.99 * progress)
            .relative()
            .top(px(motion::snap_device_px(
                -6.0 * (1.0 - progress),
                scale_factor,
            )))
            .shadow(motion::scale_shadows(
                palette.flat_popover_shadows(),
                progress * progress,
            ))
            .w(px(200.0))
            .p(space::XS)
            .rounded(radius::ROW)
            .bg(palette.bg_glass)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(space::MICRO)
            .child(
                apply_scale(div(), scale::UI)
                    .id(if interactive {
                        "topbar-session-more-tree-btn"
                    } else {
                        "topbar-session-more-tree-btn-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .text_color(palette.text_primary)
                    .child(
                        Icon::new(IconName::GitBranch)
                            .size(px(15.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("分支树"))
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .a11y_menuitem("topbar-session-more-tree-btn", "分支树")
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                .on_prepaint(move |bounds, _, _| tr_tree.set("more-0", bounds))
                                .on_click(move |_, window, cx| {
                                    let target = sid_tree.clone();
                                    ent_tree.update(cx, |this, cx| {
                                        this.topbar_session_more_open = false;
                                        this.topbar_session_more_kbd_active = false;
                                        this.topbar_session_more_prior_focus = None;
                                        this.open_session_tree(target, false, window, cx);
                                    });
                                })
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .id(if interactive {
                        "topbar-session-more-export-btn"
                    } else {
                        "topbar-session-more-export-btn-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .text_color(palette.text_primary)
                    .child(
                        Icon::new(IconName::FileText)
                            .size(px(15.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("导出会话"))
                    .map(|el| {
                        if interactive {
                            el.test_support()
                                .a11y_menuitem("topbar-session-more-export-btn", "导出会话")
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_active)))
                                .on_prepaint(move |bounds, _, _| tr_export.set("more-1", bounds))
                                .on_click(move |_, window, cx| {
                                    let target = sid_export.clone();
                                    ent_export.update(cx, |this, cx| {
                                        this.topbar_session_more_open = false;
                                        this.topbar_session_more_kbd_active = false;
                                        this.topbar_session_more_prior_focus = None;
                                        this.open_session_export(target, false, window, cx);
                                    });
                                })
                                .into_any_element()
                        } else {
                            el.into_any_element()
                        }
                    }),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .my(space::MICRO)
                    .h(px(1.0))
                    .bg(palette.border_subtle),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .id(if interactive {
                        "topbar-session-more-share-disabled"
                    } else {
                        "topbar-session-more-share-disabled-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::SM)
                    .rounded(radius::CONTROL)
                    .opacity(0.45)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .text_color(palette.text_secondary)
                    .child(
                        Icon::new(IconName::ExternalLink)
                            .size(px(15.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("分享")),
            )
            .map(|el| {
                if interactive {
                    el.test_support()
                        .role(gpui::Role::Menu)
                        .accessibility_id("topbar-session-more-menu")
                        .aria_label("会话更多菜单")
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                            ent_move.update(cx, |this, cx| {
                                if this.topbar_session_more_kbd_active
                                    && pointer_moved_past_threshold(
                                        &mut this.topbar_session_more_last_pointer,
                                        ev.position,
                                    )
                                {
                                    this.topbar_session_more_kbd_active = false;
                                    cx.notify();
                                }
                            });
                        })
                        .child(render_gliding_dynamic_indicator(
                            "topbar-more-menu-kbd",
                            kbd_style,
                            active_spec,
                            self.topbar_session_more_tracker.clone(),
                            palette,
                            window,
                            cx,
                        ))
                        .into_any_element()
                } else {
                    el.into_any_element()
                }
            });

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| {
                el.occlude()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        ent_backdrop.update(cx, |this, cx| {
                            this.close_topbar_session_more(window, cx);
                        });
                    })
            })
            .child(
                div()
                    .absolute()
                    .top(px(38.0))
                    .left(px(anchor_x))
                    .child(menu_card),
            )
    }
}

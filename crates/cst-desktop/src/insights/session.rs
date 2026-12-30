use std::rc::Rc;
use std::sync::Arc;

use cst_client::InsightsSessionRowDto;
use gpui::{Context, Entity, Window, relative};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt, div, px,
};

use super::InsightsView;
use super::format::{
    BreakdownView, DEFAULT_LIST_FOLD_LIMIT, EvoMode, InsightColors, InsightsTopic,
    InsightsViewEvent, StepFilter, fmt_bytes, fmt_cost_inline, fmt_delta_tokens, fmt_duration_ms,
    fmt_percent, fmt_thousands, fmt_time_segment_label, fmt_tokens,
};
use super::widgets::{
    HoverKeyAction, SegStripPart, UiAction, accordion_rail_item, badge_pill, chapter_head,
    fold_toggle_row, kpi_vdiv, linked_row_opacity, mini_ratio_bar, render_insights_skeleton,
    seg_opt_btn, segmented_strip, stagger_band,
};
use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::PointerFlag;
use crate::theme::smooth_scroll::smooth_wheel_scroll;
use crate::theme::{DesktopPalette, apply_scale, cjk_inline_label, motion, radius, scale, space};

impl InsightsView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_session_tab(
        &mut self,
        sessions: &[InsightsSessionRowDto],
        palette: &DesktopPalette,
        colors: &InsightColors,
        mono_family: &SharedString,
        tabular: &gpui::FontFeatures,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut root = div().w_full().flex().flex_col().gap(px(48.0));
        let scale_factor = window.scale_factor();

        let active_sess_idx = self
            .selected_session_id
            .as_deref()
            .and_then(|sid| sessions.iter().position(|s| s.id == sid));
        let selected_title = active_sess_idx
            .and_then(|idx| sessions.get(idx))
            .map(|s| {
                if s.title.is_empty() {
                    "新对话".to_owned()
                } else {
                    s.title.clone()
                }
            })
            .or_else(|| {
                self.selected_session_id.as_deref().and_then(|sid| {
                    self.session_detail
                        .as_ref()
                        .filter(|d| d.session_id == sid)
                        .map(|d| {
                            if d.title.is_empty() {
                                "新对话".to_owned()
                            } else {
                                d.title.clone()
                            }
                        })
                        .or_else(|| Some(sid.to_owned()))
                })
            })
            .unwrap_or_else(|| "暂无会话".to_owned());

        // 严格核对明细归属，禁止将旧会话明细渲染在新选择下（R5-P1-01），直接借用 Arc 避免深拷贝
        let matched_detail = self
            .session_detail
            .as_ref()
            .filter(|d| self.selected_session_id.as_deref() == Some(d.session_id.as_str()));

        // 1. DBTyn 顶部控制行（会话玻璃浮层下拉 + 右侧分支玻璃浮层下拉 + $accent-solid 实心主按钮「打开对话 ↗」）
        let sess_open = self.session_picker_open;
        let sess_p = motion::surface_presence(
            "ci-sess-pop-pres",
            sess_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let e_pick = entity.clone();
        let active_sess_idx_copy = active_sess_idx;
        let (sess_btn_hov, sess_btn_hs) = PointerFlag::keyed("ci-sess-btn-hov", window, cx);
        let sess_btn_bg = if sess_open {
            palette.bg_item_hover
        } else {
            motion::lerp_hsla(
                palette.bg_surface,
                palette.bg_item_hover,
                motion::animated_state_progress("ci-sess-btn-bg", sess_btn_hov, window, cx),
            )
        };

        let mut sess_trigger = apply_scale(div(), scale::UI)
            .id("ci-session-picker-trigger")
            .track_focus(&self.session_picker_focus)
            .test_support()
            .a11y_button("ci-session-picker-trigger", "选择会话")
            .h(px(36.0))
            .max_w(px(440.0))
            .px(space::COMPONENT)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if sess_open {
                palette.border_strong
            } else {
                palette.border_subtle
            })
            .bg(sess_btn_bg)
            .text_color(palette.text_primary)
            .flex()
            .items_center()
            .gap(space::INLINE)
            .on_hover(move |h, w, cx| {
                if *h {
                    PointerFlag::enter(&sess_btn_hs, w, cx);
                } else {
                    PointerFlag::set(&sess_btn_hs, false, cx);
                }
            })
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, w, cx| {
                e_pick.update(cx, |this, cx| {
                    this.session_picker_open = !this.session_picker_open;
                    if this.session_picker_open {
                        this.date_menu_open = false;
                        this.branch_picker_open = false;
                        this.session_picker_focus_idx = active_sess_idx_copy.unwrap_or(0);
                        this.session_picker_menu_focus.focus(w, cx);
                    }
                    cx.notify();
                });
            })
            .child(
                Icon::new(IconName::MessageSquare)
                    .size(px(12.0))
                    .text_color(palette.text_secondary),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label(selected_title)),
            );
        if let Some(idx) = active_sess_idx {
            sess_trigger = sess_trigger.child(
                apply_scale(div(), scale::UI)
                    .font_features(tabular.clone())
                    .text_color(palette.text_muted)
                    .flex_shrink_0()
                    .child(SharedString::from(format!(
                        "{} / {}",
                        idx + 1,
                        sessions.len()
                    ))),
            );
        }
        sess_trigger = sess_trigger.child(motion::animated_chevron(
            "ci-sess-pick",
            sess_open,
            true,
            px(12.0),
            palette.text_secondary,
            window,
            cx,
        ));

        let sess_pop_opt = (sess_open || sess_p > 0.001).then(|| {
            let sess_ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
            let menu_focused = self.session_picker_menu_focus.is_focused(window);
            let e_menu_key = entity.clone();
            let mut list = div()
                .id(if sess_open {
                    "ci-session-picker-list"
                } else {
                    "ci-session-picker-list-exit"
                })
                .track_focus(&self.session_picker_menu_focus)
                .test_support()
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(move |ev, w, cx| {
                    let count = sess_ids.len();
                    if count == 0 {
                        return;
                    }
                    match ev.keystroke.key.as_str() {
                        "down" => {
                            cx.stop_propagation();
                            e_menu_key.update(cx, |this, cx| {
                                this.session_picker_focus_idx =
                                    (this.session_picker_focus_idx + 1).min(count - 1);
                                cx.notify();
                            });
                        }
                        "up" => {
                            cx.stop_propagation();
                            e_menu_key.update(cx, |this, cx| {
                                this.session_picker_focus_idx =
                                    this.session_picker_focus_idx.saturating_sub(1);
                                cx.notify();
                            });
                        }
                        "home" => {
                            cx.stop_propagation();
                            e_menu_key.update(cx, |this, cx| {
                                this.session_picker_focus_idx = 0;
                                cx.notify();
                            });
                        }
                        "end" => {
                            cx.stop_propagation();
                            e_menu_key.update(cx, |this, cx| {
                                this.session_picker_focus_idx = count - 1;
                                cx.notify();
                            });
                        }
                        "enter" | "space" => {
                            cx.stop_propagation();
                            e_menu_key.update(cx, |this, cx| {
                                let idx = this.session_picker_focus_idx.min(count - 1);
                                let sid = sess_ids[idx].clone();
                                this.session_picker_focus.focus(w, cx);
                                this.select_session_for_detail(sid, cx);
                            });
                        }
                        _ => {}
                    }
                })
                .w(px(360.0))
                .max_h(px(280.0))
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&self.session_picker_scroll)
                .p(space::TIGHT)
                .rounded(radius::ROW)
                .bg(palette.bg_glass)
                .border_1()
                .border_color(palette.border_hairline)
                .flex()
                .flex_col()
                .gap(px(2.0));
            if sessions.is_empty() {
                let empty_msg = if self.overview_loading {
                    "正在加载会话列表…"
                } else if self.overview_error.is_some() {
                    "会话列表加载失败"
                } else {
                    "当前筛选区间暂无会话"
                };
                list = list.child(
                    apply_scale(div(), scale::UI)
                        .px(space::INLINE)
                        .py(space::TIGHT)
                        .text_color(if self.overview_error.is_some() {
                            palette.status_danger
                        } else {
                            palette.text_muted
                        })
                        .child(empty_msg),
                );
            } else {
                for (item_idx, s) in sessions.iter().enumerate() {
                    let sid = s.id.clone();
                    let active = self.selected_session_id.as_deref() == Some(sid.as_str());
                    let kbd_hilite = menu_focused && self.session_picker_focus_idx == item_idx;
                    let title = if s.title.is_empty() {
                        "新对话".to_owned()
                    } else {
                        s.title.clone()
                    };
                    let e = entity.clone();
                    let pick_id = format!("ci-pick-sess-{sid}");
                    list = list.child(
                        apply_scale(div(), if active { scale::UI_MEDIUM } else { scale::UI })
                            .id(SharedString::from(pick_id.clone()))
                            .a11y_menuitem(
                                SharedString::from(pick_id),
                                SharedString::from(title.clone()),
                            )
                            .min_h(px(34.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(if kbd_hilite {
                                palette.border_focus
                            } else {
                                gpui::transparent_black()
                            })
                            .bg(if active {
                                palette.bg_item_active
                            } else if kbd_hilite {
                                palette.bg_item_hover
                            } else {
                                gpui::transparent_black()
                            })
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::COMPONENT)
                            .hover(|st| st.bg(palette.bg_item_hover))
                            .on_click(move |_, w, cx| {
                                e.update(cx, |this, cx| {
                                    this.session_picker_focus.focus(w, cx);
                                    this.select_session_for_detail(sid.clone(), cx);
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .font_family(mono_family.clone())
                                    .font_features(tabular.clone())
                                    .text_color(palette.text_muted)
                                    .flex_shrink_0()
                                    .child(SharedString::from(fmt_tokens(s.total_tokens))),
                            ),
                    );
                }
            }
            let wrapped_list = smooth_wheel_scroll(
                &self.session_picker_scroll,
                &self.session_picker_smooth,
                cx.reduce_motion(),
                motion::apply_popover_motion(
                    list,
                    sess_p,
                    -4.0,
                    scale_factor,
                    palette.craft_stack_shadows(),
                ),
            );
            gpui::deferred(
                div()
                    .absolute()
                    .left_0()
                    .top_full()
                    .pt(px(6.0))
                    .child(wrapped_list),
            )
            .with_priority(20)
        });

        let mut right_actions = div().flex().items_center().gap(space::INLINE);
        // 右侧分支玻璃浮层下拉（有分支时显示）
        if let Some(detail) = matched_detail
            && !detail.branches.is_empty()
        {
            let active_br_idx = detail
                .branches
                .iter()
                .position(|b| detail.leaf_id.as_deref() == Some(b.leaf_id.as_str()))
                .unwrap_or(0);
            let active_br = detail.branches.get(active_br_idx);
            let br_label = active_br
                .map(|b| format!("叶 #{}", b.leaf_index))
                .unwrap_or_else(|| "主分支".to_owned());
            let br_open = self.branch_picker_open;
            let br_p = motion::surface_presence(
                "ci-branch-pop-pres",
                br_open,
                motion::POPOVER_OPEN,
                window,
                cx,
            );
            let e_br = entity.clone();
            let br_trigger = apply_scale(div(), scale::UI)
                .id("ci-branch-picker-trigger")
                .track_focus(&self.branch_picker_focus)
                .test_support()
                .a11y_button("ci-branch-picker-trigger", "切换分支")
                .h(px(36.0))
                .px(px(10.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(if br_open {
                    palette.border_strong
                } else {
                    palette.border_subtle
                })
                .bg(if br_open {
                    palette.bg_item_hover
                } else {
                    gpui::transparent_black()
                })
                .text_color(palette.text_primary)
                .font_features(tabular.clone())
                .flex()
                .items_center()
                .gap(space::DETAIL)
                .hover(|st| st.bg(palette.bg_item_hover))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, w, cx| {
                    e_br.update(cx, |this, cx| {
                        this.branch_picker_open = !this.branch_picker_open;
                        if this.branch_picker_open {
                            this.session_picker_open = false;
                            this.date_menu_open = false;
                            this.branch_picker_focus_idx = active_br_idx;
                            this.branch_picker_menu_focus.focus(w, cx);
                        }
                        cx.notify();
                    });
                })
                .child(
                    Icon::new(IconName::GitBranch)
                        .size(px(12.0))
                        .text_color(palette.text_secondary),
                )
                .child(SharedString::from(br_label))
                .child(motion::animated_chevron(
                    "ci-branch-pick",
                    br_open,
                    true,
                    px(12.0),
                    palette.text_muted,
                    window,
                    cx,
                ));

            let br_pop_opt = (br_open || br_p > 0.001).then(|| {
                let br_ids: Vec<String> =
                    detail.branches.iter().map(|b| b.leaf_id.clone()).collect();
                let br_sid = detail.session_id.clone();
                let br_menu_focused = self.branch_picker_menu_focus.is_focused(window);
                let e_br_menu_key = entity.clone();
                let mut menu = div()
                    .id(if br_open {
                        "ci-branch-picker-list"
                    } else {
                        "ci-branch-picker-list-exit"
                    })
                    .track_focus(&self.branch_picker_menu_focus)
                    .test_support()
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(move |ev, w, cx| {
                        let count = br_ids.len();
                        if count == 0 {
                            return;
                        }
                        match ev.keystroke.key.as_str() {
                            "down" => {
                                cx.stop_propagation();
                                e_br_menu_key.update(cx, |this, cx| {
                                    this.branch_picker_focus_idx =
                                        (this.branch_picker_focus_idx + 1).min(count - 1);
                                    cx.notify();
                                });
                            }
                            "up" => {
                                cx.stop_propagation();
                                e_br_menu_key.update(cx, |this, cx| {
                                    this.branch_picker_focus_idx =
                                        this.branch_picker_focus_idx.saturating_sub(1);
                                    cx.notify();
                                });
                            }
                            "home" => {
                                cx.stop_propagation();
                                e_br_menu_key.update(cx, |this, cx| {
                                    this.branch_picker_focus_idx = 0;
                                    cx.notify();
                                });
                            }
                            "end" => {
                                cx.stop_propagation();
                                e_br_menu_key.update(cx, |this, cx| {
                                    this.branch_picker_focus_idx = count - 1;
                                    cx.notify();
                                });
                            }
                            "enter" | "space" => {
                                cx.stop_propagation();
                                e_br_menu_key.update(cx, |this, cx| {
                                    let idx = this.branch_picker_focus_idx.min(count - 1);
                                    let lid = br_ids[idx].clone();
                                    this.branch_picker_open = false;
                                    this.branch_picker_focus.focus(w, cx);
                                    if this.selected_session_id.as_deref() == Some(br_sid.as_str())
                                    {
                                        this.explicit_leaf_id = Some(lid.clone());
                                        this.step_filter = StepFilter::All;
                                        this.refresh_session_detail(br_sid.clone(), Some(lid), cx);
                                    }
                                });
                            }
                            _ => {}
                        }
                    })
                    .w(px(240.0))
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&self.branch_picker_scroll)
                    .p(space::TIGHT)
                    .rounded(radius::ROW)
                    .bg(palette.bg_glass)
                    .border_1()
                    .border_color(palette.border_hairline)
                    .flex()
                    .flex_col()
                    .gap(px(2.0));
                for (item_idx, br) in detail.branches.iter().enumerate() {
                    let lid = br.leaf_id.clone();
                    let sid = detail.session_id.clone();
                    let active = detail.leaf_id.as_deref() == Some(lid.as_str());
                    let kbd_hilite = br_menu_focused && self.branch_picker_focus_idx == item_idx;
                    let e = entity.clone();
                    let branch_id = format!("ci-branch-{lid}");
                    menu = menu.child(
                        apply_scale(div(), if active { scale::UI_MEDIUM } else { scale::UI })
                            .id(SharedString::from(branch_id.clone()))
                            .a11y_menuitem(
                                SharedString::from(branch_id),
                                SharedString::from(format!("叶 #{} {}", br.leaf_index, br.label)),
                            )
                            .min_h(px(34.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(if kbd_hilite {
                                palette.border_focus
                            } else {
                                gpui::transparent_black()
                            })
                            .bg(if active {
                                palette.bg_item_active
                            } else if kbd_hilite {
                                palette.bg_item_hover
                            } else {
                                gpui::transparent_black()
                            })
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::COMPONENT)
                            .hover(|st| st.bg(palette.bg_item_hover))
                            .on_click(move |_, w, cx| {
                                e.update(cx, |this, cx| {
                                    this.branch_picker_open = false;
                                    this.branch_picker_focus.focus(w, cx);
                                    if this.selected_session_id.as_deref() == Some(sid.as_str()) {
                                        this.explicit_leaf_id = Some(lid.clone());
                                        this.step_filter = StepFilter::All;
                                        this.refresh_session_detail(
                                            sid.clone(),
                                            Some(lid.clone()),
                                            cx,
                                        );
                                    }
                                });
                            })
                            .child(SharedString::from(format!("叶 #{}", br.leaf_index)))
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(SharedString::from(br.label.clone())),
                            ),
                    );
                }
                let wrapped_menu = smooth_wheel_scroll(
                    &self.branch_picker_scroll,
                    &self.branch_picker_smooth,
                    cx.reduce_motion(),
                    motion::apply_popover_motion(
                        menu,
                        br_p,
                        -4.0,
                        scale_factor,
                        palette.craft_stack_shadows(),
                    ),
                );
                gpui::deferred(
                    div()
                        .absolute()
                        .right_0()
                        .top_full()
                        .pt(px(6.0))
                        .child(wrapped_menu),
                )
                .with_priority(20)
            });

            right_actions =
                right_actions.child(div().relative().child(br_trigger).children(br_pop_opt));
        }

        if let Some(sid) = self.selected_session_id.clone() {
            let e_open = entity.clone();
            let (open_hov, open_hs) = PointerFlag::keyed("ci-open-chat-hov", window, cx);
            let open_t = motion::animated_state_progress("ci-open-chat-bg", open_hov, window, cx);
            let open_bg = motion::lerp_hsla(palette.accent_solid, palette.accent_hover, open_t);
            let ico_shift = motion::snap_device_px(2.0 * open_t, scale_factor);
            right_actions = right_actions.child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("ci-open-chat-btn")
                    .track_focus(&self.open_chat_focus)
                    .test_support()
                    .a11y_button("ci-open-chat-btn", "打开对话")
                    .h(px(36.0))
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .bg(open_bg)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_hover(move |h, w, cx| {
                        if *h {
                            PointerFlag::enter(&open_hs, w, cx);
                        } else {
                            PointerFlag::set(&open_hs, false, cx);
                        }
                    })
                    .on_click(move |_, _, cx| {
                        e_open.update(cx, |_, cx| {
                            cx.emit(InsightsViewEvent::OpenSessionChat(sid.clone()));
                        });
                    })
                    .child(cjk_inline_label("打开对话"))
                    .child(
                        div()
                            .relative()
                            .left(px(ico_shift))
                            .top(px(-ico_shift))
                            .child(
                                Icon::new(IconName::ArrowUpRight)
                                    .size(px(13.0))
                                    .text_color(palette.text_on_accent),
                            ),
                    ),
            );
        }

        let ctrl_bar = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::COMPONENT)
            .child(div().relative().child(sess_trigger).children(sess_pop_opt))
            .child(right_actions);

        if self.session_loading && matched_detail.is_none() {
            return root.child(ctrl_bar).child(render_insights_skeleton(
                InsightsTopic::Session,
                self.session_load_started_at,
                palette,
                window,
                cx,
            ));
        }
        if let Some(err) = &self.session_error {
            return root.child(ctrl_bar).child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.status_danger)
                    .child(err.clone()),
            );
        }
        let Some(detail) = matched_detail else {
            return root.child(ctrl_bar).child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_muted)
                    .child("请选择一个会话查看上下文明细"),
            );
        };

        // 2. KBnom 容量标尺（以实报 currentTokens 与窗口为准确定占用/空闲/可画预留，占用段内按分类权重分配）
        let b = &detail.capacity.breakdown;
        let used_items = [
            (
                "tr",
                "工具结果",
                b.tool_results,
                colors.cat_tool_result,
                false,
            ),
            (
                "dg",
                "对话",
                b.messages + b.thinking + b.tool_calls,
                colors.cat_dialog,
                false,
            ),
            (
                "sd",
                "系统与定义",
                b.system + b.tool_definitions,
                colors.cat_tool_def,
                false,
            ),
            ("hk", "Hooks 注入", b.hooks, colors.cat_inject, false),
            ("sk", "技能注入", b.skills, colors.cat_skill, false),
            (
                "cp",
                "压缩摘要",
                b.compaction_summary + b.branch_summary,
                colors.cat_summary,
                false,
            ),
        ];
        let res_items = [
            (
                "rc",
                "压缩预留",
                detail.capacity.reserve_compact_tokens,
                colors.reserve_compact,
                true,
            ),
            (
                "ro",
                "输出预留",
                detail.capacity.reserve_output_tokens,
                colors.reserve_output,
                true,
            ),
        ];
        let win = detail.capacity.context_window;
        let occupied = detail.capacity.current_tokens.min(win);
        let raw_used_sum: u64 = used_items.iter().map(|it| it.2).sum();
        let remaining = win.saturating_sub(occupied);
        let draw_ro = detail.capacity.reserve_output_tokens.min(remaining);
        let draw_rc = detail
            .capacity
            .reserve_compact_tokens
            .min(remaining.saturating_sub(draw_ro));
        let free_tokens = remaining.saturating_sub(draw_ro).saturating_sub(draw_rc);
        let reserves_clamped = detail
            .capacity
            .reserve_compact_tokens
            .saturating_add(detail.capacity.reserve_output_tokens)
            > remaining;

        let mut cap_parts: Vec<SegStripPart> = Vec::new();
        if occupied > 0 {
            if raw_used_sum > 0 {
                let scale_factor_occ = occupied as f64 / raw_used_sum as f64;
                for (k, lbl, tok, col, _) in used_items {
                    if tok > 0 {
                        cap_parts.push(SegStripPart {
                            key: Some(k.to_owned()),
                            weight: tok as f64 * scale_factor_occ,
                            color: col,
                            tooltip: Some(format!("{lbl} · {}", fmt_tokens(tok))),
                        });
                    }
                }
            } else {
                cap_parts.push(SegStripPart {
                    key: Some("occ".to_owned()),
                    weight: occupied as f64,
                    color: colors.bar[2],
                    tooltip: Some(format!("已占用（未拆分）· {}", fmt_tokens(occupied))),
                });
            }
        }
        if free_tokens > 0 {
            cap_parts.push(SegStripPart {
                key: None,
                weight: free_tokens as f64,
                color: gpui::transparent_black(),
                tooltip: None,
            });
        }
        if draw_rc > 0 {
            let suffix = if reserves_clamped && draw_rc < detail.capacity.reserve_compact_tokens {
                "（超出余量）"
            } else {
                ""
            };
            cap_parts.push(SegStripPart {
                key: Some("rc".to_owned()),
                weight: draw_rc as f64,
                color: colors.reserve_compact,
                tooltip: Some(format!(
                    "压缩预留 · {}{suffix}",
                    fmt_tokens(detail.capacity.reserve_compact_tokens)
                )),
            });
        }
        if draw_ro > 0 {
            let suffix = if reserves_clamped && draw_ro < detail.capacity.reserve_output_tokens {
                "（超出余量）"
            } else {
                ""
            };
            cap_parts.push(SegStripPart {
                key: Some("ro".to_owned()),
                weight: draw_ro as f64,
                color: colors.reserve_output,
                tooltip: Some(format!(
                    "输出预留 · {}{suffix}",
                    fmt_tokens(detail.capacity.reserve_output_tokens)
                )),
            });
        }

        let e_cap_link = entity.clone();
        let cap_cb: HoverKeyAction = Rc::new(move |k, cx| {
            e_cap_link.update(cx, |this, cx| {
                if this.hovered_cap_key != k {
                    this.hovered_cap_key = k;
                    cx.notify();
                }
            });
        });

        let mut visible_cap_items: Vec<(&str, &str, u64, gpui_kit::Hsla, bool)> = [
            used_items[0],
            used_items[1],
            used_items[2],
            used_items[3],
            used_items[4],
            used_items[5],
            res_items[0],
            res_items[1],
        ]
        .into_iter()
        .filter(|(_, _, tok, _, _)| *tok > 0)
        .collect();
        if occupied > 0 && raw_used_sum == 0 {
            visible_cap_items.insert(
                0,
                ("occ", "已占用（未拆分）", occupied, colors.bar[2], false),
            );
        }
        let mut cap_legend = div().w_full().flex().flex_col().gap(space::INLINE);
        let multi_row_cap = visible_cap_items.len() > 4;
        for chunk in visible_cap_items.chunks(4) {
            let mut row = div().w_full().flex().items_center().gap(space::SECTION);
            for &(k, lbl, tok, c, is_res) in chunk {
                let dimmed = self.hovered_cap_key.as_deref().is_some_and(|hot| hot != k);
                let is_hot = self.hovered_cap_key.as_deref() == Some(k);
                let op = linked_row_opacity(format!("cap-{k}"), dimmed, window, cx);
                let e_item = entity.clone();
                let sw = if is_res {
                    div().w(px(8.0)).h(px(6.0)).rounded(px(1.0)).bg(c)
                } else {
                    div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c)
                };
                row = row.child(
                    div()
                        .id(SharedString::from(format!("ci-cap-leg-{k}")))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .font_features(tabular.clone())
                        .opacity(op)
                        .on_hover(move |active, _, cx| {
                            e_item.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(k.to_owned())
                                } else if this.hovered_cap_key.as_deref() == Some(k) {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_cap_key != next {
                                    this.hovered_cap_key = next;
                                    cx.notify();
                                }
                            });
                        })
                        .child(sw)
                        .child(
                            apply_scale(div(), scale::UI)
                                .whitespace_nowrap()
                                .text_color(if is_hot {
                                    palette.text_primary
                                } else if is_res {
                                    palette.text_muted
                                } else {
                                    palette.text_secondary
                                })
                                .child(SharedString::from(format!("{lbl} {}", fmt_tokens(tok)))),
                        ),
                );
            }
            if multi_row_cap {
                for _ in chunk.len()..4 {
                    row = row.child(div().flex_1().min_w_0());
                }
            }
            cap_legend = cap_legend.child(row);
        }

        let kpi5_cell =
            |lbl: &'static str, val: String, ok_color: bool, first: bool, last: bool| {
                let mut el = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_muted)
                            .child(lbl),
                    )
                    .child(
                        div()
                            .text_size(px(20.0))
                            .line_height(px(24.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if ok_color {
                                palette.status_success
                            } else {
                                palette.text_primary
                            })
                            .child(SharedString::from(val)),
                    );
                if first {
                    el = el.pr(px(14.0));
                } else if last {
                    el = el.pl(px(18.0));
                } else {
                    el = el.pl(px(18.0)).pr(px(14.0));
                }
                el
            };

        let mut summary_band = div()
            .id("ci-session-detail-loaded")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .font_features(tabular.clone())
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(28.0))
                                    .line_height(px(32.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(fmt_tokens(
                                        detail.capacity.current_tokens,
                                    ))),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .pb(px(2.0))
                                    .text_color(palette.text_secondary)
                                    .child(SharedString::from(format!(
                                        "/ {} · {:.1}%",
                                        fmt_tokens(detail.capacity.context_window),
                                        detail.capacity.percent
                                    ))),
                            ),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .font_family(mono_family.clone())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!(
                                "{} ({}) · {}",
                                detail.model, detail.thinking_level, detail.provider
                            ))),
                    ),
            )
            .child(segmented_strip(
                "sess-cap",
                px(10.0),
                &cap_parts,
                self.hovered_cap_key.as_deref(),
                Some(cap_cb),
                palette,
                window,
                cx,
            ))
            .children((!visible_cap_items.is_empty()).then_some(cap_legend))
            .child(
                div()
                    .w_full()
                    .pt(px(10.0))
                    .flex()
                    .items_start()
                    .child(kpi5_cell(
                        "累计 Token",
                        fmt_tokens(detail.kpi.total_tokens),
                        false,
                        true,
                        false,
                    ))
                    .child(kpi_vdiv(px(44.0), palette))
                    .child(kpi5_cell(
                        "缓存命中",
                        fmt_percent(detail.kpi.cache_hit_rate),
                        detail.kpi.cache_hit_rate.is_some_and(|r| r >= 0.5),
                        false,
                        false,
                    ))
                    .child(kpi_vdiv(px(44.0), palette))
                    .child(kpi5_cell(
                        "活跃耗时",
                        fmt_duration_ms(detail.kpi.active_duration_ms),
                        false,
                        false,
                        false,
                    ))
                    .child(kpi_vdiv(px(44.0), palette))
                    .child(kpi5_cell(
                        "工具调用",
                        detail.kpi.tool_calls.to_string(),
                        false,
                        false,
                        false,
                    ))
                    .child(kpi_vdiv(px(44.0), palette))
                    .child(kpi5_cell(
                        "API计费",
                        fmt_cost_inline(&detail.kpi.api_cost),
                        false,
                        false,
                        true,
                    )),
            );

        if detail.cstoa.used {
            summary_band = summary_band.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle))
                    .child(
                        div()
                            .h(px(38.0))
                            .pt(space::COMPONENT)
                            .flex()
                            .items_center()
                            .gap(px(24.0))
                            .font_features(tabular.clone())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::INLINE)
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(palette.accent_solid),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(palette.text_secondary)
                                            .child("CSTOA 积分"),
                                    ),
                            )
                            .child(div().w(px(1.0)).h(px(11.0)).bg(palette.border_subtle))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::INLINE)
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(palette.text_muted)
                                            .child("消耗"),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(palette.text_primary)
                                            .child(SharedString::from(fmt_thousands(
                                                detail.cstoa.total_points,
                                            ))),
                                    ),
                            ),
                    ),
            );
        }

        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(22.0))
                .child(ctrl_bar)
                .child(summary_band),
            0,
            self.session_enter_at,
            window,
            cx,
        ));

        // 3. tYAuY 板块 01 · 上下文（演进柱状图与 DNA 连续条均为独立实体，悬停不触发整页重绘）
        let e_tot = entity.clone();
        let e_del = entity.clone();
        self.evolution_chart.update(cx, |evo, cx| {
            evo.sync(
                Arc::clone(detail),
                self.session_detail_version,
                self.evo_mode,
                cx,
            );
        });
        let dna_ext_hot = (self.breakdown_view == BreakdownView::Dna)
            .then_some(self.hovered_dna_idx)
            .flatten();
        self.dna_strip.update(cx, |dna, cx| {
            dna.sync(
                Arc::clone(detail),
                self.session_detail_version,
                dna_ext_hot,
                cx,
            );
        });
        let dna_strip_opt = (!detail.dna.is_empty()).then(|| self.dna_strip.clone());

        let (ctx_swap_op, ctx_swap_dy) = self.ctx_view_reveal.sample(window, cx);
        let mut bd_body = div()
            .relative()
            .top(ctx_swap_dy)
            .opacity(ctx_swap_op)
            .w_full()
            .flex()
            .flex_col();

        if self.breakdown_view == BreakdownView::Groups {
            let visible_groups: Vec<_> = detail
                .breakdown_groups
                .iter()
                .filter(|g| g.tokens > 0)
                .collect();
            let grp_len = visible_groups.len();
            for (idx, g) in visible_groups.into_iter().enumerate() {
                let has_items = !g.items.is_empty();
                let is_open = has_items && self.expanded_groups.contains(&g.key);
                let is_last = idx == grp_len - 1;
                let gkey = g.key.clone();
                let e_tog = entity.clone();
                let toggle_fn: Option<UiAction> = has_items.then(|| {
                    let e = e_tog.clone();
                    let gk = gkey.clone();
                    Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                        e.update(cx, |this, cx| {
                            if !this.expanded_groups.remove(&gk) {
                                this.expanded_groups.insert(gk.clone());
                            }
                            cx.notify();
                        });
                    }) as UiAction
                });

                let delta_str = fmt_delta_tokens(g.delta_tokens);
                let mut head_row = div()
                    .id(SharedString::from(format!("ci-grp-{}", g.key)))
                    .w_full()
                    .h(px(40.0))
                    .pl(space::INLINE)
                    .flex()
                    .items_center()
                    .justify_between()
                    .font_features(tabular.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .rounded(px(2.0))
                                    .bg(colors.token_cat(&g.key)),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(g.label.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::COMPONENT)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(64.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(if g.delta_tokens.is_some_and(|d| d < 0) {
                                        palette.status_success
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(SharedString::from(delta_str)),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(56.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(fmt_tokens(g.tokens))),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(52.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(palette.text_muted)
                                    .child(SharedString::from(format!("{:.1}%", g.share))),
                            ),
                    );
                if let Some(tog) = toggle_fn.clone() {
                    let grp_focus = self.session_item_focus_for(&format!("grp-{}", g.key), cx);
                    head_row = head_row
                        .track_focus(&grp_focus)
                        .a11y_button(
                            SharedString::from(format!("ci-grp-{}", g.key)),
                            SharedString::from(format!("展开或收起 {}", g.label)),
                        )
                        .on_click(move |_, w, cx| tog(w, cx));
                }

                let body_opt = has_items
                    .then(|| {
                        let items = g.items.as_slice();
                        let pal = *palette;
                        motion::animated_collapse_with_exit(
                            format!("ci-grp-body-{}", g.key),
                            is_open,
                            window,
                            cx,
                            move |_, _, _| {
                                let mut box_el = div()
                                    .w_full()
                                    .pt(space::TIGHT)
                                    .pb(space::COMPONENT)
                                    .pl(space::INLINE)
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .font_features(tabular.clone());
                                for it in items {
                                    let is_skill = it.label.trim().starts_with("+ skills");
                                    let val_txt = format!(
                                        "{}{}",
                                        if is_skill {
                                            "+"
                                        } else if it.estimated {
                                            "≈"
                                        } else {
                                            ""
                                        },
                                        fmt_tokens(it.tokens)
                                    );
                                    box_el = box_el.child(
                                        div()
                                            .h(px(28.0))
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(space::COMPONENT)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(space::INLINE)
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .font_family(mono_family.clone())
                                                            .text_color(if is_skill {
                                                                pal.status_success
                                                            } else {
                                                                pal.text_primary
                                                            })
                                                            .flex_shrink_0()
                                                            .child(SharedString::from(
                                                                it.label.clone(),
                                                            )),
                                                    )
                                                    .children((!it.detail.is_empty()).then(|| {
                                                        apply_scale(div(), scale::UI)
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_color(pal.text_muted)
                                                            .child(SharedString::from(
                                                                it.detail.clone(),
                                                            ))
                                                    })),
                                            )
                                            .child(
                                                apply_scale(div(), scale::UI)
                                                    .flex_shrink_0()
                                                    .text_color(if is_skill {
                                                        pal.status_success
                                                    } else {
                                                        pal.text_secondary
                                                    })
                                                    .child(SharedString::from(val_txt)),
                                            ),
                                    );
                                }
                                box_el.into_any_element()
                            },
                        )
                    })
                    .flatten();

                bd_body = bd_body.child(accordion_rail_item(
                    &format!("grp-{}", g.key),
                    has_items,
                    is_open,
                    is_last,
                    false,
                    false,
                    px(14.0),
                    palette,
                    toggle_fn,
                    head_row.into_any_element(),
                    None,
                    body_opt,
                    window,
                    cx,
                ));
            }
        } else {
            let shown_dna = if self.expand_all_dna_list {
                detail.dna.len()
            } else {
                detail.dna.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };
            for seg in &detail.dna[..shown_dna] {
                let dimmed = self.hovered_dna_idx.is_some_and(|hi| hi != seg.index);
                let op = linked_row_opacity(format!("dna-row-{}", seg.index), dimmed, window, cx);
                let seg_idx = seg.index;
                let e_row = entity.clone();
                bd_body = bd_body.child(
                    div()
                        .id(SharedString::from(format!("ci-dna-row-{}", seg.index)))
                        .h(px(32.0))
                        .w_full()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::COMPONENT)
                        .font_features(tabular.clone())
                        .opacity(op)
                        .on_hover(move |active, _, cx| {
                            e_row.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(seg_idx)
                                } else if this.hovered_dna_idx == Some(seg_idx) {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_dna_idx != next {
                                    this.hovered_dna_idx = next;
                                    cx.notify();
                                }
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(space::INLINE)
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(30.0))
                                        .flex_shrink_0()
                                        .font_family(mono_family.clone())
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(format!("#{:02}", seg.index))),
                                )
                                .child(
                                    div()
                                        .w(px(8.0))
                                        .h(px(8.0))
                                        .rounded(px(2.0))
                                        .bg(colors.token_cat(&seg.category)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .flex_shrink_0()
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(seg.label.clone())),
                                )
                                .children((!seg.preview.is_empty()).then(|| {
                                    apply_scale(div(), scale::UI)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(seg.preview.clone()))
                                })),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .flex_shrink_0()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(format!(
                                    "{}{}",
                                    if seg.estimated { "≈" } else { "" },
                                    fmt_tokens(seg.tokens)
                                ))),
                        ),
                );
            }
            if detail.dna.len() > DEFAULT_LIST_FOLD_LIMIT {
                let e_dfold = entity.clone();
                let focus = self.focus_for("ci-dna-fold-more", cx);
                bd_body = bd_body.child(fold_toggle_row(
                    "ci-dna-fold-more",
                    self.expand_all_dna_list,
                    detail.dna.len(),
                    palette,
                    &focus,
                    move |_, cx| {
                        e_dfold.update(cx, |this, cx| {
                            this.expand_all_dna_list = !this.expand_all_dna_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }
        }

        let e_grp = entity.clone();
        let e_dna = entity.clone();
        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(20.0))
                .child(chapter_head("上下文", palette))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::COMPONENT)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    apply_scale(div(), scale::BODY_SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child("上下文演进"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(space::TIGHT)
                                        .child(seg_opt_btn(
                                            "ci-evo-tot",
                                            "总量",
                                            self.evo_mode == EvoMode::Total,
                                            false,
                                            palette,
                                            &self.focus_for("ci-evo-tot", cx),
                                            move |_, cx| {
                                                e_tot.update(cx, |this, cx| {
                                                    this.evo_mode = EvoMode::Total;
                                                    cx.notify();
                                                });
                                            },
                                            window,
                                            cx,
                                        ))
                                        .child(seg_opt_btn(
                                            "ci-evo-del",
                                            "Delta",
                                            self.evo_mode == EvoMode::Delta,
                                            false,
                                            palette,
                                            &self.focus_for("ci-evo-del", cx),
                                            move |_, cx| {
                                                e_del.update(cx, |this, cx| {
                                                    this.evo_mode = EvoMode::Delta;
                                                    cx.notify();
                                                });
                                            },
                                            window,
                                            cx,
                                        )),
                                ),
                        )
                        .child(self.evolution_chart.clone()),
                )
                .child(
                    div()
                        .w_full()
                        .pt(px(20.0))
                        .flex()
                        .flex_col()
                        .gap(space::COMPONENT)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    apply_scale(div(), scale::BODY_SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child("上下文构成明细"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(space::TIGHT)
                                        .child(seg_opt_btn(
                                            "ci-bd-grp",
                                            "分类折叠",
                                            self.breakdown_view == BreakdownView::Groups,
                                            false,
                                            palette,
                                            &self.focus_for("ci-bd-grp", cx),
                                            move |_, cx| {
                                                e_grp.update(cx, |this, cx| {
                                                    if this.breakdown_view != BreakdownView::Groups
                                                    {
                                                        this.breakdown_view = BreakdownView::Groups;
                                                        this.ctx_view_reveal.start(
                                                            std::time::Duration::from_millis(160),
                                                            4.0,
                                                            0.01,
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    }
                                                });
                                            },
                                            window,
                                            cx,
                                        ))
                                        .child(seg_opt_btn(
                                            "ci-bd-dna",
                                            "DNA 顺序",
                                            self.breakdown_view == BreakdownView::Dna,
                                            false,
                                            palette,
                                            &self.focus_for("ci-bd-dna", cx),
                                            move |_, cx| {
                                                e_dna.update(cx, |this, cx| {
                                                    if this.breakdown_view != BreakdownView::Dna {
                                                        this.breakdown_view = BreakdownView::Dna;
                                                        this.ctx_view_reveal.start(
                                                            std::time::Duration::from_millis(160),
                                                            4.0,
                                                            0.01,
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    }
                                                });
                                            },
                                            window,
                                            cx,
                                        )),
                                ),
                        )
                        .children(dna_strip_opt)
                        .child(bd_body),
                ),
            1,
            self.session_enter_at,
            window,
            cx,
        ));

        // 4. wwjsz 板块 02 · 时间
        // 4a. NV6cj 耗时构成（零值默认隐藏，按非零项数动态单列或平衡双列，无幽灵空位）
        let non_zero_stime: Vec<cst_client::InsightsTimeSegmentDto> = detail
            .time_breakdown
            .segments
            .iter()
            .filter(|s| s.duration_ms > 0)
            .cloned()
            .collect();
        let stime_parts: Vec<SegStripPart> = non_zero_stime
            .iter()
            .map(|s| SegStripPart {
                key: Some(s.key.clone()),
                weight: s.duration_ms as f64,
                color: colors.time_seg(&s.key),
                tooltip: Some(format!(
                    "{} · {}",
                    fmt_time_segment_label(&s.key, &s.label),
                    fmt_duration_ms(s.duration_ms)
                )),
            })
            .collect();
        let e_st_link = entity.clone();
        let st_cb: HoverKeyAction = Rc::new(move |k, cx| {
            e_st_link.update(cx, |this, cx| {
                if this.hovered_session_time != k {
                    this.hovered_session_time = k;
                    cx.notify();
                }
            });
        });

        let build_time_col = |segs: &[cst_client::InsightsTimeSegmentDto],
                              window: &mut Window,
                              cx: &mut Context<Self>| {
            let mut col = div().flex_1().min_w_0().flex().flex_col();
            for s in segs {
                let dimmed = self
                    .hovered_session_time
                    .as_deref()
                    .is_some_and(|hot| hot != s.key.as_str());
                let op = linked_row_opacity(format!("stime-{}", s.key), dimmed, window, cx);
                let k_enter = s.key.clone();
                let k_leave = s.key.clone();
                let e_row = entity.clone();
                let cnt_txt = if s.count > 0 {
                    format!("{} 次", s.count)
                } else {
                    "—".to_owned()
                };
                col = col.child(
                    div()
                        .id(SharedString::from(format!("ci-stime-row-{}", s.key)))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_features(tabular.clone())
                        .opacity(op)
                        .on_hover(move |active, _, cx| {
                            e_row.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(k_enter.clone())
                                } else if this.hovered_session_time.as_deref()
                                    == Some(k_leave.as_str())
                                {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_session_time != next {
                                    this.hovered_session_time = next;
                                    cx.notify();
                                }
                            });
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::INLINE)
                                .child(
                                    div()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded_full()
                                        .bg(colors.time_seg(&s.key)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(
                                            fmt_time_segment_label(&s.key, &s.label).to_owned(),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::COMPONENT)
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(60.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(cnt_txt)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(72.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(fmt_duration_ms(s.duration_ms))),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(56.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_secondary)
                                        .child(SharedString::from(format!("{:.1}%", s.share))),
                                ),
                        ),
                );
            }
            col
        };

        let mut time_card = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::COMPONENT)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("耗时构成"),
                    )
                    .children(detail.time_breakdown.avg_output_tok_per_sec.map(|r| {
                        apply_scale(div(), scale::UI)
                            .font_features(tabular.clone())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!("平均输出 {r:.0} tok/s")))
                    })),
            );
        if non_zero_stime.is_empty() {
            time_card = time_card.child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_muted)
                    .child("暂无耗时记录"),
            );
        } else {
            let cols_box = if non_zero_stime.len() == 1 {
                build_time_col(&non_zero_stime, window, cx)
            } else {
                let mid = non_zero_stime.len().div_ceil(2);
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(36.0))
                    .child(build_time_col(&non_zero_stime[..mid], window, cx))
                    .child(build_time_col(&non_zero_stime[mid..], window, cx))
            };
            time_card = time_card
                .child(segmented_strip(
                    "sess-time",
                    px(8.0),
                    &stime_parts,
                    self.hovered_session_time.as_deref(),
                    Some(st_cb),
                    palette,
                    window,
                    cx,
                ))
                .child(cols_box)
                .child(
                    div()
                        .h(px(32.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_features(tabular.clone())
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .text_color(palette.text_primary)
                                .child("共计"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::COMPONENT)
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(fmt_duration_ms(
                                            detail.time_breakdown.total_ms,
                                        ))),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(56.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_muted)
                                        .child("100.0%"),
                                ),
                        ),
                );
        }

        // 4b. a3kn7r 逐轮步骤记录（复用缓存计数与筛选索引 + 作用域隔离展开键 + 正确模型/工具耗时分摊）
        let cnt_all = detail.steps.len();
        let (_, _, cnt_comp, cnt_anom, cnt_ev, ref filtered_step_indices) = self.cached_step_filter;
        let effective_sf = if self.step_filter == StepFilter::Event && cnt_ev == 0 {
            StepFilter::All
        } else {
            self.step_filter
        };
        let mut sf_seg = div().flex().gap(space::TIGHT);
        for (sf, id, lbl) in [
            (StepFilter::All, "ci-sf-all", format!("全部 {cnt_all}")),
            (
                StepFilter::Compaction,
                "ci-sf-comp",
                format!("压缩 {cnt_comp}"),
            ),
            (
                StepFilter::Anomaly,
                "ci-sf-anom",
                format!("异常 {cnt_anom}"),
            ),
            (StepFilter::Event, "ci-sf-ev", format!("事件 {cnt_ev}")),
        ] {
            if sf == StepFilter::Event && cnt_ev == 0 {
                continue;
            }
            let e = entity.clone();
            let focus = self.focus_for(id, cx);
            sf_seg = sf_seg.child(seg_opt_btn(
                id,
                lbl,
                effective_sf == sf,
                false,
                palette,
                &focus,
                move |_, cx| {
                    e.update(cx, |this, cx| {
                        if this.step_filter != sf {
                            this.step_filter = sf;
                            this.expand_all_steps_list = false;
                            this.step_list_reveal.start(
                                std::time::Duration::from_millis(160),
                                3.0,
                                0.01,
                                cx,
                            );
                            cx.notify();
                        }
                    });
                },
                window,
                cx,
            ));
        }

        let (st_op, st_dy) = self.step_list_reveal.sample(window, cx);
        let mut step_rows = div()
            .relative()
            .top(st_dy)
            .opacity(st_op)
            .w_full()
            .flex()
            .flex_col();

        let vis_steps_total = filtered_step_indices.len();
        let shown_steps_len = if self.expand_all_steps_list {
            vis_steps_total
        } else {
            vis_steps_total.min(DEFAULT_LIST_FOLD_LIMIT)
        };
        let shown_indices = &filtered_step_indices[..shown_steps_len];
        for (idx, &step_idx) in shown_indices.iter().enumerate() {
            let Some(st) = detail.steps.get(step_idx) else {
                continue;
            };
            let step_scope_key = (
                detail.session_id.clone(),
                detail.leaf_id.clone(),
                st.entry_id.clone(),
            );
            let is_open = self.expanded_steps.contains(&step_scope_key);
            let is_last = idx == shown_indices.len() - 1;
            let key_tog = step_scope_key.clone();
            let e_tog = entity.clone();
            let toggle_fn: UiAction = Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                e_tog.update(cx, |this, cx| {
                    if !this.expanded_steps.remove(&key_tog) {
                        this.expanded_steps.insert(key_tog.clone());
                    }
                    cx.notify();
                });
            });

            let (badge_bg, badge_fg) = match st.status.as_str() {
                "error" | "failed" | "compaction" | "blocked" | "worker_crash" => {
                    (colors.tint_danger, colors.tint_danger_text)
                }
                "length" | "degraded" | "truncated" | "timeout" | "timed_out" => {
                    (colors.tint_warning, palette.status_warning)
                }
                _ => (palette.bg_surface, palette.text_secondary),
            };
            let detail_is_danger = matches!(
                st.status.as_str(),
                "error" | "failed" | "compaction" | "blocked" | "worker_crash"
            );

            // 头部总时长与展开分项统一：模型请求时长 + 子工具执行总时长（不重复扣减工具耗时）
            let exec_ms: u64 = st.sub_calls.iter().filter_map(|c| c.duration_ms).sum();
            let step_total_ms = st
                .duration_ms
                .map(|d| d.saturating_add(exec_ms))
                .or_else(|| (exec_ms > 0).then_some(exec_ms));

            let tog_hdr = Rc::clone(&toggle_fn);
            let step_focus = self.session_item_focus_for(&format!("step-{}", st.entry_id), cx);
            let head_row = div()
                .id(SharedString::from(format!("ci-step-{}", st.entry_id)))
                .track_focus(&step_focus)
                .a11y_button(
                    SharedString::from(format!("ci-step-{}", st.entry_id)),
                    SharedString::from(format!("展开或收起步骤 #{} {}", st.step_number, st.title)),
                )
                .w_full()
                .h(px(42.0))
                .pl(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .font_features(tabular.clone())
                .on_click(move |_, w, cx| tog_hdr(w, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            apply_scale(div(), scale::UI)
                                .text_color(palette.text_muted)
                                .flex_shrink_0()
                                .child(SharedString::from(format!("#{:02}", st.step_number))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .truncate()
                                .text_color(palette.text_primary)
                                .child(SharedString::from(st.title.clone())),
                        )
                        .child(badge_pill(
                            st.status_label.clone(),
                            badge_bg,
                            badge_fg,
                            None,
                        )),
                )
                .child(
                    div()
                        .max_w(px(320.0))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .flex_shrink_0()
                        .children(st.status_detail.clone().map(|det| {
                            apply_scale(div(), scale::UI)
                                .min_w_0()
                                .truncate()
                                .font_family(mono_family.clone())
                                .text_color(if detail_is_danger {
                                    palette.status_danger
                                } else {
                                    palette.text_secondary
                                })
                                .child(SharedString::from(det))
                        }))
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(60.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_muted)
                                .child(SharedString::from(
                                    step_total_ms.map_or_else(|| "—".to_owned(), fmt_duration_ms),
                                )),
                        ),
                );

            let pal = *palette;
            let cols = *colors;
            let body_opt = motion::animated_collapse_with_exit(
                format!("ci-step-body-{}", st.entry_id),
                is_open,
                window,
                cx,
                move |_, _, _| {
                    let mut detail_box = div()
                        .w_full()
                        .pt(px(6.0))
                        .pb(px(14.0))
                        .pl(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .font_features(tabular.clone());

                    let model_known = st
                        .thinking_ms
                        .unwrap_or(0)
                        .saturating_add(st.ttft_ms.unwrap_or(0))
                        .saturating_add(st.reply_ms.unwrap_or(0))
                        .saturating_add(st.tool_args_ms.unwrap_or(0));
                    let other_ms = st.duration_ms.map_or(0, |d| d.saturating_sub(model_known));
                    let time_parts: Vec<(&str, u64, gpui_kit::Hsla)> = [
                        ("思考", st.thinking_ms.unwrap_or(0), cols.time_think),
                        ("等待", st.ttft_ms.unwrap_or(0), cols.time_wait),
                        ("回复", st.reply_ms.unwrap_or(0), cols.time_reply),
                        ("参数", st.tool_args_ms.unwrap_or(0), cols.time_args),
                        ("执行", exec_ms, cols.time_exec),
                        ("其他", other_ms, cols.time_other),
                    ]
                    .into_iter()
                    .filter(|(_, ms, _)| *ms > 0)
                    .collect();

                    if !time_parts.is_empty() {
                        let sum_ms: u64 = time_parts.iter().map(|p| p.1).sum::<u64>().max(1);
                        let mut mini_bar = div()
                            .w_full()
                            .h(px(4.0))
                            .rounded(radius::FULL)
                            .bg(pal.bg_surface)
                            .overflow_hidden()
                            .flex()
                            .gap(px(2.0));
                        let mut leg_row = div().flex().flex_wrap().items_center().gap(px(18.0));
                        for (lbl, ms, c) in time_parts {
                            mini_bar = mini_bar.child(
                                div()
                                    .h_full()
                                    .w(relative((ms as f64 / sum_ms as f64) as f32))
                                    .bg(c),
                            );
                            leg_row = leg_row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c))
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(pal.text_secondary)
                                            .child(lbl),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(pal.text_primary)
                                            .child(SharedString::from(fmt_duration_ms(ms))),
                                    ),
                            );
                        }
                        detail_box = detail_box.child(
                            div()
                                .w_full()
                                .flex()
                                .items_start()
                                .gap(space::COMPONENT)
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(56.0))
                                        .flex_shrink_0()
                                        .text_color(pal.text_muted)
                                        .child("耗时"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(space::INLINE)
                                        .child(mini_bar)
                                        .child(leg_row),
                                ),
                        );
                    }

                    let is_compaction = st.category == "compaction";
                    let total_input = st.total_input_tokens.or_else(|| {
                        if is_compaction {
                            None
                        } else {
                            st.input_tokens.map(|inp| {
                                inp.saturating_add(st.cache_read_tokens.unwrap_or(0))
                                    .saturating_add(st.cache_write_tokens.unwrap_or(0))
                            })
                        }
                    });
                    let hit_rate = st.cache_hit_rate.or_else(|| {
                        let denom = total_input?;
                        let cr = st.cache_read_tokens?;
                        (denom > 0).then(|| cr as f64 / denom as f64)
                    });
                    if st.context_tokens.is_some()
                        || total_input.is_some()
                        || st.output_tokens.is_some()
                    {
                        let mut ctx_vals = div().flex().flex_wrap().items_center().gap(px(24.0));
                        if is_compaction {
                            if let Some(t) = st.context_tokens {
                                ctx_vals = ctx_vals.child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_secondary)
                                                .child("压缩后"),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_primary)
                                                .child(SharedString::from(fmt_tokens(t))),
                                        ),
                                );
                            }
                        } else {
                            if let Some(inp) = total_input {
                                ctx_vals = ctx_vals.child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_secondary)
                                                .child("输入"),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_primary)
                                                .child(SharedString::from(fmt_tokens(inp))),
                                        ),
                                );
                            }
                            if let Some(o) = st.output_tokens {
                                ctx_vals = ctx_vals.child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_secondary)
                                                .child("输出"),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_primary)
                                                .child(SharedString::from(fmt_tokens(o))),
                                        ),
                                );
                            }
                            if let Some(ctx_t) = st.context_tokens {
                                ctx_vals = ctx_vals.child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_secondary)
                                                .child("上下文占用"),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_primary)
                                                .child(SharedString::from(fmt_tokens(ctx_t))),
                                        ),
                                );
                            }
                            if let Some(r) = hit_rate {
                                ctx_vals = ctx_vals.child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_secondary)
                                                .child("命中"),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.status_success)
                                                .child(SharedString::from(format!(
                                                    "{:.1}%",
                                                    (r * 100.0).clamp(0.0, 100.0)
                                                ))),
                                        ),
                                );
                            }
                        }
                        detail_box = detail_box.child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(space::COMPONENT)
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(56.0))
                                        .flex_shrink_0()
                                        .text_color(pal.text_muted)
                                        .child("上下文"),
                                )
                                .child(ctx_vals),
                        );
                    }

                    if !st.sub_calls.is_empty() {
                        let mut sc_col =
                            div().flex_1().min_w_0().flex().flex_col().gap(space::TIGHT);
                        for sc in &st.sub_calls {
                            let is_err = matches!(
                                sc.status.as_str(),
                                "error" | "failed" | "blocked" | "worker_crash"
                            );
                            let is_warn = matches!(
                                sc.status.as_str(),
                                "degraded" | "truncated" | "timeout" | "timed_out"
                            );
                            let dot_c = if is_err {
                                pal.status_danger
                            } else if is_warn {
                                pal.status_warning
                            } else {
                                pal.status_success
                            };
                            let st_c = if is_err {
                                pal.status_danger
                            } else if is_warn {
                                pal.status_warning
                            } else {
                                pal.text_secondary
                            };
                            sc_col = sc_col.child(
                                div()
                                    .h(px(26.0))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(space::COMPONENT)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(space::INLINE)
                                            .child(
                                                div()
                                                    .w(px(5.0))
                                                    .h(px(5.0))
                                                    .rounded_full()
                                                    .bg(dot_c),
                                            )
                                            .child(
                                                apply_scale(div(), scale::UI)
                                                    .font_family(mono_family.clone())
                                                    .text_color(pal.text_primary)
                                                    .flex_shrink_0()
                                                    .child(SharedString::from(sc.name.clone())),
                                            )
                                            .children(sc.scope.clone().map(|sp| {
                                                apply_scale(div(), scale::UI)
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font_family(mono_family.clone())
                                                    .truncate()
                                                    .text_color(pal.text_muted)
                                                    .child(SharedString::from(sp))
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(space::SECTION)
                                            .flex_shrink_0()
                                            .child(
                                                apply_scale(div(), scale::UI)
                                                    .w(px(60.0))
                                                    .flex()
                                                    .justify_end()
                                                    .text_color(pal.text_secondary)
                                                    .child(SharedString::from(
                                                        sc.duration_ms.map_or_else(
                                                            || "—".to_owned(),
                                                            fmt_duration_ms,
                                                        ),
                                                    )),
                                            )
                                            .child(
                                                apply_scale(div(), scale::UI)
                                                    .w(px(44.0))
                                                    .flex()
                                                    .justify_end()
                                                    .text_color(st_c)
                                                    .child(SharedString::from(
                                                        sc.status_label.clone(),
                                                    )),
                                            ),
                                    ),
                            );
                            for nc in &sc.nested_calls {
                                let n_dot = if nc.degraded {
                                    pal.status_warning
                                } else if matches!(nc.status.as_str(), "error" | "failed") {
                                    pal.status_danger
                                } else {
                                    pal.status_success
                                };
                                sc_col = sc_col.child(
                                    div()
                                        .h(px(24.0))
                                        .pl(space::SECTION)
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(space::INLINE)
                                                .child(
                                                    div()
                                                        .w(px(5.0))
                                                        .h(px(5.0))
                                                        .rounded_full()
                                                        .bg(n_dot),
                                                )
                                                .child(
                                                    apply_scale(div(), scale::CAPTION)
                                                        .font_family(mono_family.clone())
                                                        .text_color(pal.text_secondary)
                                                        .child(SharedString::from(nc.name.clone())),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(space::SECTION)
                                                .child(
                                                    apply_scale(div(), scale::CAPTION)
                                                        .w(px(60.0))
                                                        .flex()
                                                        .justify_end()
                                                        .text_color(pal.text_muted)
                                                        .child(SharedString::from(
                                                            nc.duration_ms.map_or_else(
                                                                || "—".to_owned(),
                                                                fmt_duration_ms,
                                                            ),
                                                        )),
                                                )
                                                .child(
                                                    apply_scale(div(), scale::CAPTION)
                                                        .w(px(44.0))
                                                        .flex()
                                                        .justify_end()
                                                        .text_color(if nc.degraded {
                                                            pal.status_warning
                                                        } else {
                                                            pal.text_secondary
                                                        })
                                                        .child(SharedString::from(
                                                            if nc.degraded {
                                                                "降级".to_owned()
                                                            } else {
                                                                nc.status_label.clone()
                                                            },
                                                        )),
                                                ),
                                        ),
                                );
                            }
                        }
                        detail_box = detail_box.child(
                            div()
                                .w_full()
                                .flex()
                                .items_start()
                                .gap(space::COMPONENT)
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(56.0))
                                        .flex_shrink_0()
                                        .text_color(pal.text_muted)
                                        .child("子调用"),
                                )
                                .child(sc_col),
                        );
                    }

                    detail_box.into_any_element()
                },
            );

            step_rows = step_rows.child(accordion_rail_item(
                &format!("step-{}", st.entry_id),
                true,
                is_open,
                is_last,
                false,
                true,
                px(15.0),
                palette,
                Some(toggle_fn),
                head_row.into_any_element(),
                None,
                body_opt,
                window,
                cx,
            ));
        }
        if vis_steps_total > DEFAULT_LIST_FOLD_LIMIT {
            let e_stfold = entity.clone();
            let focus = self.focus_for("ci-steps-fold-more", cx);
            step_rows = step_rows.child(fold_toggle_row(
                "ci-steps-fold-more",
                self.expand_all_steps_list,
                vis_steps_total,
                palette,
                &focus,
                move |_, cx| {
                    e_stfold.update(cx, |this, cx| {
                        this.expand_all_steps_list = !this.expand_all_steps_list;
                        cx.notify();
                    });
                },
                window,
                cx,
            ));
        }

        let step_section = div()
            .w_full()
            .pt(px(20.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("逐轮步骤记录"),
                    )
                    .child(sf_seg),
            )
            .child(step_rows);

        // 4c. wHm3h 本会话工具调用（精准 864px 7 列无框平铺表：无行下划线，仅保留表头细线）
        let mut st_tools_table = div()
            .w_full()
            .min_w(px(864.0))
            .flex()
            .flex_col()
            .child(
                apply_scale(div(), scale::UI)
                    .h(px(32.0))
                    .w_full()
                    .text_color(palette.text_muted)
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(266.0))
                            .pr(space::INLINE)
                            .child("工具"),
                    )
                    .child(
                        div()
                            .w(px(72.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("次数"),
                    )
                    .child(
                        div()
                            .w(px(162.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("总耗时"),
                    )
                    .child(
                        div()
                            .w(px(112.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("结果体积"),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("失败"),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("降级"),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("截断"),
                    ),
            )
            .child(div().w_full().h(px(1.0)).bg(palette.border_subtle));

        if detail.tools.is_empty() {
            st_tools_table = st_tools_table.child(
                apply_scale(div(), scale::UI)
                    .py(space::COMPONENT)
                    .text_color(palette.text_muted)
                    .child("本会话暂无工具调用"),
            );
        } else {
            let max_c = detail
                .tools
                .iter()
                .map(|t| t.calls)
                .max()
                .unwrap_or(1)
                .max(1);
            let mut sum_calls = 0u64;
            let mut sum_ms = 0u64;
            let mut sum_bytes = 0u64;
            let mut sum_fail = 0u64;
            let mut sum_deg = 0u64;
            let mut sum_trunc = 0u64;

            for t in &detail.tools {
                sum_calls = sum_calls.saturating_add(t.calls);
                sum_ms = sum_ms.saturating_add(t.total_ms);
                sum_bytes = sum_bytes.saturating_add(t.result_bytes);
                sum_fail = sum_fail.saturating_add(t.failures);
                sum_deg = sum_deg.saturating_add(t.degraded);
                sum_trunc = sum_trunc.saturating_add(t.truncated);
            }

            let visible_st_tools = if self.expand_all_session_tools_list {
                detail.tools.len()
            } else {
                detail.tools.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };
            for t in &detail.tools[..visible_st_tools] {
                let ratio = (t.calls as f32 / max_c as f32).clamp(0.04, 1.0);
                st_tools_table = st_tools_table.child(
                    div()
                        .h(px(34.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .font_features(tabular.clone())
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(266.0))
                                .pr(space::INLINE)
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .font_family(mono_family.clone())
                                        .text_color(palette.text_primary)
                                        .truncate()
                                        .child(SharedString::from(t.name.clone())),
                                )
                                .child(mini_ratio_bar(
                                    format!("ci-stbar-{}", t.name),
                                    px(204.0),
                                    ratio,
                                    palette.accent_solid,
                                    palette,
                                    window,
                                    cx,
                                )),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(72.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_primary)
                                .child(SharedString::from(format!("×{}", t.calls))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(162.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(fmt_duration_ms(t.total_ms))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(112.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(fmt_bytes(t.result_bytes))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(84.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(if t.failures > 0 {
                                    palette.status_danger
                                } else {
                                    palette.text_muted
                                })
                                .child(SharedString::from(if t.failures > 0 {
                                    t.failures.to_string()
                                } else {
                                    "—".to_owned()
                                })),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(84.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(if t.degraded > 0 {
                                    palette.status_warning
                                } else {
                                    palette.text_muted
                                })
                                .child(SharedString::from(if t.degraded > 0 {
                                    t.degraded.to_string()
                                } else {
                                    "—".to_owned()
                                })),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(84.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(if t.truncated > 0 {
                                    palette.status_warning
                                } else {
                                    palette.text_muted
                                })
                                .child(SharedString::from(if t.truncated > 0 {
                                    t.truncated.to_string()
                                } else {
                                    "—".to_owned()
                                })),
                        ),
                );
            }

            if detail.tools.len() > DEFAULT_LIST_FOLD_LIMIT {
                let e_st_tfold = entity.clone();
                let focus = self.focus_for("ci-st-tools-fold-more", cx);
                st_tools_table = st_tools_table.child(fold_toggle_row(
                    "ci-st-tools-fold-more",
                    self.expand_all_session_tools_list,
                    detail.tools.len(),
                    palette,
                    &focus,
                    move |_, cx| {
                        e_st_tfold.update(cx, |this, cx| {
                            this.expand_all_session_tools_list =
                                !this.expand_all_session_tools_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }

            st_tools_table = st_tools_table.child(
                div()
                    .h(px(34.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .flex_1()
                            .min_w(px(266.0))
                            .pr(space::INLINE)
                            .text_color(palette.text_primary)
                            .child(SharedString::from(format!(
                                "共计 · {} 类工具",
                                detail.tools.len()
                            ))),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(72.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(format!("×{sum_calls}"))),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(162.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(fmt_duration_ms(sum_ms))),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(112.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_secondary)
                            .child(SharedString::from(fmt_bytes(sum_bytes))),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(if sum_fail > 0 {
                                palette.status_danger
                            } else {
                                palette.text_muted
                            })
                            .child(SharedString::from(if sum_fail > 0 {
                                sum_fail.to_string()
                            } else {
                                "—".to_owned()
                            })),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(if sum_deg > 0 {
                                palette.status_warning
                            } else {
                                palette.text_muted
                            })
                            .child(SharedString::from(if sum_deg > 0 {
                                sum_deg.to_string()
                            } else {
                                "—".to_owned()
                            })),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(if sum_trunc > 0 {
                                palette.status_warning
                            } else {
                                palette.text_muted
                            })
                            .child(SharedString::from(if sum_trunc > 0 {
                                sum_trunc.to_string()
                            } else {
                                "—".to_owned()
                            })),
                    ),
            );
        }

        let st_tools = div()
            .w_full()
            .pt(px(20.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child("本会话工具调用"),
            )
            .child(
                div()
                    .id("ci-st-tools-scroll")
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(st_tools_table),
            );

        let time_sec = div()
            .w_full()
            .pt(px(8.0))
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(chapter_head("时间", palette))
            .child(time_card)
            .child(step_section)
            .child(st_tools);

        root.child(stagger_band(time_sec, 2, self.session_enter_at, window, cx))
    }
}

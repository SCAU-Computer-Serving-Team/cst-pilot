use std::rc::Rc;

use cst_client::ContextInsightsOverviewDto;
use gpui::{Context, Entity, Window};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px,
};

use super::InsightsView;
use super::format::{
    DEFAULT_LIST_FOLD_LIMIT, InsightColors, fmt_bytes, fmt_duration_ms, fmt_relative_time,
    fmt_time_segment_label, fmt_tokens,
};
use super::widgets::{
    HoverKeyAction, SegStripPart, fold_toggle_row, kpi_vdiv, linked_row_opacity, mini_ratio_bar,
    segmented_strip, stagger_band,
};
use crate::theme::{DesktopPalette, apply_scale, cjk_inline_label, scale, space};

impl InsightsView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_composition_tab(
        &self,
        data: &ContextInsightsOverviewDto,
        palette: &DesktopPalette,
        colors: &InsightColors,
        mono_family: &SharedString,
        tabular: &gpui::FontFeatures,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut root = div().w_full().flex().flex_col().gap(px(40.0));

        // 1. nfk91 Token 构成 + 耗时分布双列（0 值默认隐藏 + 8px 圆角分段条 + 悬停提示与联动）
        let visible_tok_rows: Vec<_> = data
            .token_composition
            .iter()
            .filter(|c| c.tokens > 0)
            .collect();
        let tok_total: u64 = visible_tok_rows.iter().map(|c| c.tokens).sum();
        let tok_parts: Vec<SegStripPart> = visible_tok_rows
            .iter()
            .map(|c| SegStripPart {
                key: Some(c.key.clone()),
                weight: c.tokens as f64,
                color: colors.token_cat(&c.key),
                tooltip: Some(format!("{} · {}", c.label, fmt_tokens(c.tokens))),
            })
            .collect();
        let e_tok_link = entity.clone();
        let tok_hover_cb: HoverKeyAction = Rc::new(move |k, cx| {
            e_tok_link.update(cx, |this, cx| {
                if this.hovered_tok_cat != k {
                    this.hovered_tok_cat = k;
                    cx.notify();
                }
            });
        });

        let mut tok_rows = div().w_full().flex().flex_col();
        if visible_tok_rows.is_empty() {
            tok_rows = tok_rows.child(
                apply_scale(div(), scale::UI)
                    .py(space::TIGHT)
                    .text_color(palette.text_muted)
                    .child("暂无 Token 构成数据"),
            );
        } else {
            for c in &visible_tok_rows {
                let dimmed = self
                    .hovered_tok_cat
                    .as_deref()
                    .is_some_and(|hot| hot != c.key.as_str());
                let is_hot = self.hovered_tok_cat.as_deref() == Some(c.key.as_str());
                let row_op = linked_row_opacity(format!("tok-{}", c.key), dimmed, window, cx);
                let k_enter = c.key.clone();
                let k_leave = c.key.clone();
                let e_row = entity.clone();
                tok_rows = tok_rows.child(
                    div()
                        .id(SharedString::from(format!("ci-tok-row-{}", c.key)))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_features(tabular.clone())
                        .opacity(row_op)
                        .on_hover(move |active, _, cx| {
                            e_row.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(k_enter.clone())
                                } else if this.hovered_tok_cat.as_deref() == Some(k_leave.as_str())
                                {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_tok_cat != next {
                                    this.hovered_tok_cat = next;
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
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(colors.token_cat(&c.key)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(if is_hot {
                                            palette.text_primary
                                        } else {
                                            palette.text_secondary
                                        })
                                        .child(SharedString::from(c.label.clone())),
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
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(fmt_tokens(c.tokens))),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(56.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(format!("{:.1}%", c.share))),
                                ),
                        ),
                );
            }
            tok_rows = tok_rows.child(
                div()
                    .h(px(28.0))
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
                                    .w(px(60.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(fmt_tokens(tok_total))),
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

        let tok_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::COMPONENT)
            .child(
                div().h(px(28.0)).flex().items_center().child(
                    apply_scale(div(), scale::TITLE)
                        .text_color(palette.text_primary)
                        .child("Token 构成"),
                ),
            )
            .child(segmented_strip(
                "comp-tok",
                px(8.0),
                &tok_parts,
                self.hovered_tok_cat.as_deref(),
                Some(tok_hover_cb),
                palette,
                window,
                cx,
            ))
            .child(tok_rows);

        let visible_time_rows: Vec<_> = data
            .time_breakdown
            .segments
            .iter()
            .filter(|s| s.duration_ms > 0)
            .collect();
        let time_parts: Vec<SegStripPart> = visible_time_rows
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
        let e_time_link = entity.clone();
        let time_hover_cb: HoverKeyAction = Rc::new(move |k, cx| {
            e_time_link.update(cx, |this, cx| {
                if this.hovered_time_seg != k {
                    this.hovered_time_seg = k;
                    cx.notify();
                }
            });
        });

        let mut time_rows = div().w_full().flex().flex_col();
        if visible_time_rows.is_empty() {
            time_rows = time_rows.child(
                apply_scale(div(), scale::UI)
                    .py(space::TIGHT)
                    .text_color(palette.text_muted)
                    .child("暂无耗时数据"),
            );
        } else {
            for s in &visible_time_rows {
                let dimmed = self
                    .hovered_time_seg
                    .as_deref()
                    .is_some_and(|hot| hot != s.key.as_str());
                let is_hot = self.hovered_time_seg.as_deref() == Some(s.key.as_str());
                let row_op = linked_row_opacity(format!("ctime-{}", s.key), dimmed, window, cx);
                let k_enter = s.key.clone();
                let k_leave = s.key.clone();
                let e_row = entity.clone();
                let cnt_str = if s.count > 0 {
                    format!("{} 次", s.count)
                } else {
                    "—".to_owned()
                };
                time_rows = time_rows.child(
                    div()
                        .id(SharedString::from(format!("ci-ctime-row-{}", s.key)))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_features(tabular.clone())
                        .opacity(row_op)
                        .on_hover(move |active, _, cx| {
                            e_row.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(k_enter.clone())
                                } else if this.hovered_time_seg.as_deref() == Some(k_leave.as_str())
                                {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_time_seg != next {
                                    this.hovered_time_seg = next;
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
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(colors.time_seg(&s.key)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(if is_hot {
                                            palette.text_primary
                                        } else {
                                            palette.text_secondary
                                        })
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
                                        .w(px(58.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(cnt_str)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(68.0))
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
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(format!("{:.1}%", s.share))),
                                ),
                        ),
                );
            }
            time_rows = time_rows.child(
                div()
                    .h(px(28.0))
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
                                apply_scale(div(), scale::UI)
                                    .w(px(58.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(palette.text_muted)
                                    .child("—"),
                            )
                            .child(
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .w(px(68.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(fmt_duration_ms(
                                        data.time_breakdown.total_ms,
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

        let time_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::COMPONENT)
            .child(
                div()
                    .h(px(28.0))
                    .flex()
                    .items_end()
                    .justify_between()
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child("耗时分布"),
                    )
                    .children(data.time_breakdown.avg_output_tok_per_sec.map(|r| {
                        apply_scale(div(), scale::UI)
                            .font_features(tabular.clone())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!("平均输出 {r:.0} tok/s")))
                    })),
            )
            .child(segmented_strip(
                "comp-time",
                px(8.0),
                &time_parts,
                self.hovered_time_seg.as_deref(),
                Some(time_hover_cb),
                palette,
                window,
                cx,
            ))
            .child(time_rows);

        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(36.0))
                .child(tok_col)
                .child(time_col),
            0,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 2. yYTf7 工具调用与耗时（精准 864px 8 列无框平铺表：不拆分 scope、无行下划线，仅保留表头细线）
        let tool_head = div().flex().items_center().justify_between().child(
            apply_scale(div(), scale::TITLE)
                .text_color(palette.text_primary)
                .child("工具调用与耗时"),
        );

        let mut tool_table = div()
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
                            .min_w(px(272.0))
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
                            .w(px(104.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("总耗时"),
                    )
                    .child(
                        div()
                            .w(px(104.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("结果体积"),
                    )
                    .child(
                        div()
                            .w(px(76.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("失败"),
                    )
                    .child(
                        div()
                            .w(px(76.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("降级"),
                    )
                    .child(
                        div()
                            .w(px(76.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("截断"),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("最近使用"),
                    ),
            )
            .child(div().w_full().h(px(1.0)).bg(palette.border_subtle));

        if data.tools.is_empty() {
            tool_table = tool_table.child(
                apply_scale(div(), scale::UI)
                    .py(space::SECTION)
                    .text_color(palette.text_muted)
                    .child("暂无工具调用记录"),
            );
        } else {
            let max_calls = data.tools.iter().map(|t| t.calls).max().unwrap_or(1).max(1);
            let mut sum_calls = 0u64;
            let mut sum_ms = 0u64;
            let mut sum_bytes = 0u64;
            let mut sum_fail = 0u64;
            let mut sum_deg = 0u64;
            let mut sum_trunc = 0u64;

            for t in &data.tools {
                sum_calls = sum_calls.saturating_add(t.calls);
                sum_ms = sum_ms.saturating_add(t.total_ms);
                sum_bytes = sum_bytes.saturating_add(t.result_bytes);
                sum_fail = sum_fail.saturating_add(t.failures);
                sum_deg = sum_deg.saturating_add(t.degraded);
                sum_trunc = sum_trunc.saturating_add(t.truncated);
            }

            let visible_tool_len = if self.expand_all_tools_list {
                data.tools.len()
            } else {
                data.tools.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };

            for t in &data.tools[..visible_tool_len] {
                let ratio = (t.calls as f32 / max_calls as f32).clamp(0.04, 1.0);
                let fail_txt = if t.failures > 0 {
                    t.failures.to_string()
                } else {
                    "—".to_owned()
                };
                let deg_txt = if t.degraded > 0 {
                    t.degraded.to_string()
                } else {
                    "—".to_owned()
                };
                let trunc_txt = if t.truncated > 0 {
                    t.truncated.to_string()
                } else {
                    "—".to_owned()
                };

                tool_table = tool_table.child(
                    div()
                        .id(SharedString::from(format!("ci-tool-{}", t.name)))
                        .w_full()
                        .h(px(38.0))
                        .flex()
                        .items_center()
                        .font_features(tabular.clone())
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(272.0))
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
                                    format!("ci-tbar-{}", t.name),
                                    px(196.0),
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
                                .w(px(104.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(fmt_duration_ms(t.total_ms))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(104.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(fmt_bytes(t.result_bytes))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(76.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(if t.failures > 0 {
                                    palette.status_danger
                                } else {
                                    palette.text_muted
                                })
                                .child(SharedString::from(fail_txt)),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(76.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(if t.degraded > 0 {
                                    palette.status_warning
                                } else {
                                    palette.text_muted
                                })
                                .child(SharedString::from(deg_txt)),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(76.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(if t.truncated > 0 {
                                    palette.status_warning
                                } else {
                                    palette.text_muted
                                })
                                .child(SharedString::from(trunc_txt)),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(84.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_muted)
                                .child(SharedString::from(fmt_relative_time(
                                    t.last_used_at.as_deref(),
                                ))),
                        ),
                );
            }

            if data.tools.len() > DEFAULT_LIST_FOLD_LIMIT {
                let fh = self.focus_for("fold-tools", cx);
                let e_fold = entity.clone();
                tool_table = tool_table.child(fold_toggle_row(
                    "insights-fold-tools",
                    self.expand_all_tools_list,
                    data.tools.len(),
                    palette,
                    &fh,
                    move |_, cx| {
                        e_fold.update(cx, |this, cx| {
                            this.expand_all_tools_list = !this.expand_all_tools_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }

            // 8 列共计行（无顶分隔线，与设计稿对齐）
            tool_table = tool_table.child(
                div()
                    .h(px(38.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .flex_1()
                            .min_w(px(272.0))
                            .pr(space::INLINE)
                            .text_color(palette.text_primary)
                            .child(SharedString::from(format!(
                                "共计 · {} 类工具",
                                data.tools.len()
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
                            .w(px(104.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(fmt_duration_ms(sum_ms))),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(104.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_secondary)
                            .child(SharedString::from(fmt_bytes(sum_bytes))),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(76.0))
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
                            .w(px(76.0))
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
                            .w(px(76.0))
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
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(84.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_muted)
                            .child("—"),
                    ),
            );
        }

        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(tool_head)
                .child(
                    div()
                        .id("ci-tools-scroll")
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .child(tool_table),
                ),
            1,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 3. DBmzA codemode 嵌套子调用 (max 350px) + Runbook 执行 (flex_1) 双列（去表头与最近使用，首词分组）
        let mut nested_col = div()
            .flex_1()
            .min_w(px(220.0))
            .max_w(px(350.0))
            .flex()
            .flex_col()
            .gap(space::COMPONENT)
            .child(
                apply_scale(div(), scale::TITLE)
                    .text_color(palette.text_primary)
                    .child("codemode 嵌套子调用"),
            );
        if data.nested_calls.is_empty() {
            nested_col = nested_col.child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_muted)
                    .child("暂无嵌套子调用记录"),
            );
        } else {
            let visible_nested_len = if self.expand_all_nested_list {
                data.nested_calls.len()
            } else {
                data.nested_calls.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };
            for nc in &data.nested_calls[..visible_nested_len] {
                nested_col = nested_col.child(
                    div()
                        .h(px(20.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_features(tabular.clone())
                        .child(
                            apply_scale(div(), scale::UI)
                                .font_family(mono_family.clone())
                                .text_color(palette.text_primary)
                                .child(SharedString::from(nc.name.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(fmt_duration_ms(nc.total_ms))),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(44.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_secondary)
                                        .child(SharedString::from(format!("×{}", nc.calls))),
                                ),
                        ),
                );
            }
            if data.nested_calls.len() > DEFAULT_LIST_FOLD_LIMIT {
                let fh = self.focus_for("fold-nested", cx);
                let e_fold = entity.clone();
                nested_col = nested_col.child(fold_toggle_row(
                    "insights-fold-nested",
                    self.expand_all_nested_list,
                    data.nested_calls.len(),
                    palette,
                    &fh,
                    move |_, cx| {
                        e_fold.update(cx, |this, cx| {
                            this.expand_all_nested_list = !this.expand_all_nested_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }
        }

        let show_rb_more = data.runbooks.len() > DEFAULT_LIST_FOLD_LIMIT;
        let rb_header = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::TITLE)
                    .text_color(palette.text_primary)
                    .child("Runbook 执行"),
            )
            .when(show_rb_more, |el| {
                let expanded = self.expand_all_runbooks_list;
                let e_more = entity.clone();
                let more_label = if expanded { "收起" } else { "更多" };
                el.child(
                    apply_scale(div(), scale::UI)
                        .id("insights-runbooks-more-btn")
                        .flex()
                        .items_center()
                        .gap(space::TIGHT)
                        .text_color(palette.accent_ink)
                        .hover(|s| s.text_color(palette.accent_hover))
                        .on_click(move |_, _, cx| {
                            e_more.update(cx, |this, cx| {
                                this.expand_all_runbooks_list = !this.expand_all_runbooks_list;
                                cx.notify();
                            });
                        })
                        .child(cjk_inline_label(more_label))
                        .child(
                            Icon::new(IconName::ArrowRight)
                                .size(px(12.0))
                                .text_color(palette.accent_ink),
                        ),
                )
            });

        let mut rb_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::COMPONENT)
            .child(rb_header);
        if data.runbooks.is_empty() {
            rb_col = rb_col.child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_muted)
                    .child("暂无 Runbook 执行记录"),
            );
        } else {
            let visible_rb_len = if self.expand_all_runbooks_list {
                data.runbooks.len()
            } else {
                data.runbooks.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };
            for rb in &data.runbooks[..visible_rb_len] {
                rb_col = rb_col.child(
                    div()
                        .h(px(20.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(space::COMPONENT)
                        .font_features(tabular.clone())
                        .child(
                            apply_scale(div(), scale::UI)
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_family.clone())
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(SharedString::from(rb.command.clone())),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(52.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(format!("×{}", rb.calls))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(68.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_muted)
                                .child(SharedString::from(fmt_duration_ms(rb.total_ms))),
                        ),
                );
            }
            if data.runbooks.len() > DEFAULT_LIST_FOLD_LIMIT {
                let fh = self.focus_for("fold-runbooks", cx);
                let e_fold = entity.clone();
                rb_col = rb_col.child(fold_toggle_row(
                    "insights-fold-runbooks",
                    self.expand_all_runbooks_list,
                    data.runbooks.len(),
                    palette,
                    &fh,
                    move |_, cx| {
                        e_fold.update(cx, |this, cx| {
                            this.expand_all_runbooks_list = !this.expand_all_runbooks_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }
        }
        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(40.0))
                .child(nested_col)
                .child(rb_col),
            2,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 4. Ykrsk 技能加载（3 列无框平铺表：无行下划线，仅保留表头细线）
        let mut skill_sec = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                apply_scale(div(), scale::TITLE)
                    .text_color(palette.text_primary)
                    .child("技能加载"),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        apply_scale(div(), scale::UI)
                            .h(px(32.0))
                            .w_full()
                            .text_color(palette.text_muted)
                            .flex()
                            .items_center()
                            .child(div().flex_1().min_w_0().child("技能"))
                            .child(
                                div()
                                    .w(px(140.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .child("加载次数"),
                            )
                            .child(
                                div()
                                    .w(px(144.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .child("最近加载"),
                            ),
                    )
                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
            );
        if data.skills.is_empty() {
            skill_sec = skill_sec.child(
                apply_scale(div(), scale::UI)
                    .py(space::INLINE)
                    .text_color(palette.text_muted)
                    .child("暂无技能加载记录"),
            );
        } else {
            let total_loads: u64 = data.skills.iter().map(|s| s.loads).sum();
            let visible_skill_len = if self.expand_all_skills_list {
                data.skills.len()
            } else {
                data.skills.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };
            for sk in &data.skills[..visible_skill_len] {
                skill_sec = skill_sec.child(
                    div()
                        .h(px(34.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .font_features(tabular.clone())
                        .child(
                            apply_scale(div(), scale::UI)
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_family.clone())
                                .text_color(palette.text_primary)
                                .child(SharedString::from(sk.name.clone())),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(140.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_primary)
                                .child(SharedString::from(format!("×{}", sk.loads))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(144.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_muted)
                                .child(SharedString::from(fmt_relative_time(
                                    sk.last_loaded_at.as_deref(),
                                ))),
                        ),
                );
            }
            if data.skills.len() > DEFAULT_LIST_FOLD_LIMIT {
                let fh = self.focus_for("fold-skills", cx);
                let e_fold = entity.clone();
                skill_sec = skill_sec.child(fold_toggle_row(
                    "insights-fold-skills",
                    self.expand_all_skills_list,
                    data.skills.len(),
                    palette,
                    &fh,
                    move |_, cx| {
                        e_fold.update(cx, |this, cx| {
                            this.expand_all_skills_list = !this.expand_all_skills_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }
            skill_sec = skill_sec.child(
                div()
                    .h(px(34.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .flex_1()
                            .min_w_0()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(format!(
                                "共计 · {} 个技能",
                                data.skills.len()
                            ))),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .w(px(140.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(format!("×{total_loads}"))),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(144.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(palette.text_muted)
                            .child("—"),
                    ),
            );
        }

        // 5. CWIMF 上下文压缩与分支（3 格竖分隔线 KPI）
        let comp_cell = |label: &'static str, count: u64, accent: bool, first: bool, last: bool| {
            let mut el = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(space::TIGHT)
                .font_features(tabular.clone())
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(20.0))
                        .line_height(px(24.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if accent && count > 0 {
                            palette.accent_ink
                        } else {
                            palette.text_primary
                        })
                        .child(SharedString::from(format!("{count} 次"))),
                );
            if first {
                el = el.pr(space::SECTION);
            } else if last {
                el = el.pl(px(20.0));
            } else {
                el = el.pl(px(20.0)).pr(space::SECTION);
            }
            el
        };

        let comp_sec = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                apply_scale(div(), scale::TITLE)
                    .text_color(palette.text_primary)
                    .child("上下文压缩与分支"),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .child(comp_cell(
                        "自动压缩",
                        data.compaction_stats.auto_compactions,
                        true,
                        true,
                        false,
                    ))
                    .child(kpi_vdiv(px(48.0), palette))
                    .child(comp_cell(
                        "上下文编辑",
                        data.compaction_stats.context_edits,
                        false,
                        false,
                        false,
                    ))
                    .child(kpi_vdiv(px(48.0), palette))
                    .child(comp_cell(
                        "分支摘要",
                        data.compaction_stats.branch_summaries,
                        false,
                        false,
                        true,
                    )),
            );

        root.child(stagger_band(
            skill_sec,
            3,
            self.overview_enter_at,
            window,
            cx,
        ))
        .child(stagger_band(
            comp_sec,
            4,
            self.overview_enter_at,
            window,
            cx,
        ))
    }
}

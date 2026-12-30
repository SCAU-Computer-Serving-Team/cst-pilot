use std::rc::Rc;
use std::sync::Arc;

use cst_client::{ContextInsightsOverviewDto, InsightsSessionRowDto};
use gpui::{Context, Entity, Focusable as _, Window, relative};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, TransitionId, transition};
use gpui_kit::component::Icon;
use gpui_kit::component::input::Input;
use gpui_kit::{
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt, div, px,
};

use super::InsightsView;
use super::format::{
    DEFAULT_LIST_FOLD_LIMIT, HeatMetric, InsightColors, SessionSort, TrendMetric, fmt_cost_inline,
    fmt_cost_parts, fmt_duration_ms, fmt_percent, fmt_relative_time, fmt_thousands, fmt_tokens,
};
use super::widgets::{
    HoverKeyAction, SegStripPart, UiAction, accordion_rail_item, badge_pill, expand_all_btn,
    fold_toggle_row, kpi_vdiv, linked_row_opacity, mini_ratio_bar, seg_opt_btn, segmented_strip,
    stagger_band,
};
use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::PointerFlag;
use crate::theme::{
    DesktopPalette, apply_scale, height, icon, layout, motion, radius, scale, space,
};

impl InsightsView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_overview_tab(
        &self,
        data: &Arc<ContextInsightsOverviewDto>,
        palette: &DesktopPalette,
        colors: &InsightColors,
        mono_family: &SharedString,
        tabular: &gpui::FontFeatures,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut root = div().w_full().flex().flex_col().gap(px(40.0));
        let scale_factor = window.scale_factor();

        // 1. Xi4Au 顶部四格 KPI（58px 竖分隔线 + 28px semibold）
        let (cost_primary, cost_secondary) = fmt_cost_parts(&data.kpi.api_cost);
        let priced_hint = (data.kpi.api_cost.total_models > 0
            && data.kpi.api_cost.priced_models < data.kpi.api_cost.total_models)
            .then(|| {
                format!(
                    "已计价 {}/{}",
                    data.kpi.api_cost.priced_models, data.kpi.api_cost.total_models
                )
            });

        let kpi_cell = |label: &'static str,
                        hint: Option<String>,
                        val: String,
                        sub: Option<String>,
                        first: bool,
                        last: bool| {
            let mut cell = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::DETAIL)
                        .child(
                            apply_scale(div(), scale::UI)
                                .text_color(palette.text_secondary)
                                .child(label),
                        )
                        .children(hint.map(|h| {
                            apply_scale(div(), scale::CAPTION)
                                .font_features(tabular.clone())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(h))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap(space::INLINE)
                        .font_features(tabular.clone())
                        .child(
                            apply_scale(div(), scale::KPI)
                                .text_color(palette.text_primary)
                                .child(SharedString::from(val)),
                        )
                        .children(sub.map(|s| {
                            apply_scale(div(), scale::UI)
                                .pb(px(3.0))
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(s))
                        })),
                );
            if first {
                cell = cell.pr(px(18.0));
            } else if last {
                cell = cell.pl(px(22.0));
            } else {
                cell = cell.pl(px(22.0)).pr(px(18.0));
            }
            cell
        };

        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .items_start()
                .child(kpi_cell(
                    "计费 Token",
                    None,
                    fmt_tokens(data.kpi.total_tokens),
                    None,
                    true,
                    false,
                ))
                .child(kpi_vdiv(px(58.0), palette))
                .child(kpi_cell(
                    "API计费",
                    priced_hint,
                    cost_primary,
                    cost_secondary,
                    false,
                    false,
                ))
                .child(kpi_vdiv(px(58.0), palette))
                .child(kpi_cell(
                    "平均缓存命中",
                    None,
                    fmt_percent(data.kpi.cache_hit_rate),
                    None,
                    false,
                    false,
                ))
                .child(kpi_vdiv(px(58.0), palette))
                .child(kpi_cell(
                    "工具调用",
                    None,
                    fmt_thousands(data.kpi.tool_calls),
                    None,
                    false,
                    true,
                )),
            0,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 2. Mx3Wa 每日趋势（独立实体隔离悬停重绘，支持虚拟化、真实横滚与无隙连续聚焦）
        let eff_metric = if self.trend_metric == TrendMetric::Points && !data.cstoa.used_in_range {
            TrendMetric::Tokens
        } else {
            self.trend_metric
        };
        self.daily_trend_chart.update(cx, |chart, cx| {
            chart.sync(Arc::clone(data), self.overview_version, eff_metric, cx);
        });

        let mut seg = div().flex().items_center().gap(space::TIGHT);
        for (m, id, lbl) in [
            (TrendMetric::Tokens, "insights-trend-tok", "Token"),
            (TrendMetric::Cache, "insights-trend-cache", "缓存命中"),
        ] {
            let e = entity.clone();
            let focus = self.focus_for(id, cx);
            seg = seg.child(seg_opt_btn(
                id,
                lbl,
                eff_metric == m,
                false,
                palette,
                &focus,
                move |_, cx| {
                    e.update(cx, |this, cx| {
                        this.trend_metric = m;
                        cx.notify();
                    });
                },
                window,
                cx,
            ));
        }
        if data.cstoa.used_in_range {
            let e = entity.clone();
            let focus = self.focus_for("insights-trend-pts", cx);
            seg = seg.child(seg_opt_btn(
                "insights-trend-pts",
                "积分",
                eff_metric == TrendMetric::Points,
                false,
                palette,
                &focus,
                move |_, cx| {
                    e.update(cx, |this, cx| {
                        this.trend_metric = TrendMetric::Points;
                        cx.notify();
                    });
                },
                window,
                cx,
            ));
        }

        root = root.child(stagger_band(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(space::SECTION)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("每日趋势"),
                        )
                        .child(seg),
                )
                .child(self.daily_trend_chart.clone()),
            1,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 3. x6593 CSTOA 积分与近半年活跃度（独立实体隔离悬停重绘 + 120ms 滑移浮标 + 方向键选日）
        self.activity_heatmap.update(cx, |heat, cx| {
            heat.sync(
                data,
                self.overview_version,
                self.heat_metric,
                self.selected_date.clone(),
                cx,
            );
        });

        let e_hs = entity.clone();
        let e_ht = entity.clone();
        let heat_col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("近半年活跃度"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(2.0))
                            .child(seg_opt_btn(
                                "ci-heat-session",
                                "会话",
                                self.heat_metric == HeatMetric::Session,
                                true,
                                palette,
                                &self.focus_for("ci-heat-session", cx),
                                move |_, cx| {
                                    e_hs.update(cx, |this, cx| {
                                        this.heat_metric = HeatMetric::Session;
                                        cx.notify();
                                    });
                                },
                                window,
                                cx,
                            ))
                            .child(seg_opt_btn(
                                "ci-heat-token",
                                "Token",
                                self.heat_metric == HeatMetric::Token,
                                true,
                                palette,
                                &self.focus_for("ci-heat-token", cx),
                                move |_, cx| {
                                    e_ht.update(cx, |this, cx| {
                                        this.heat_metric = HeatMetric::Token;
                                        cx.notify();
                                    });
                                },
                                window,
                                cx,
                            )),
                    ),
            )
            .child(self.activity_heatmap.clone());

        if data.cstoa.used_in_range {
            let bal_text = data
                .cstoa
                .balance
                .map_or_else(|| "—".to_owned(), fmt_thousands);
            let oa_parts: Vec<SegStripPart> = data
                .cstoa
                .models
                .iter()
                .enumerate()
                .filter(|(_, m)| m.points > 0)
                .map(|(idx, m)| SegStripPart {
                    key: Some(m.model.clone()),
                    weight: m.points as f64,
                    color: if idx == 0 {
                        colors.bar[4]
                    } else if idx == 1 {
                        colors.cat_dialog
                    } else {
                        colors.bar[2]
                    },
                    tooltip: Some(format!("{} · {} 积分", m.model, fmt_thousands(m.points))),
                })
                .collect();
            let e_oa_link = entity.clone();
            let oa_cb: HoverKeyAction = Rc::new(move |k, cx| {
                e_oa_link.update(cx, |this, cx| {
                    if this.hovered_oa_model != k {
                        this.hovered_oa_model = k;
                        cx.notify();
                    }
                });
            });

            let mut oa_rows = div().w_full().flex().flex_col();
            for (idx, m) in data.cstoa.models.iter().enumerate() {
                let c = if idx == 0 {
                    colors.bar[4]
                } else if idx == 1 {
                    colors.cat_dialog
                } else {
                    colors.bar[2]
                };
                let dimmed = self
                    .hovered_oa_model
                    .as_deref()
                    .is_some_and(|hot| hot != m.model.as_str());
                let row_op = linked_row_opacity(format!("oa-{}", m.model), dimmed, window, cx);
                let mk_enter = m.model.clone();
                let mk_leave = m.model.clone();
                let e_row = entity.clone();
                oa_rows = oa_rows.child(
                    div()
                        .id(SharedString::from(format!("ci-oa-row-{}", m.model)))
                        .h(px(38.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_features(tabular.clone())
                        .opacity(row_op)
                        .on_hover(move |active, _, cx| {
                            e_row.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(mk_enter.clone())
                                } else if this.hovered_oa_model.as_deref()
                                    == Some(mk_leave.as_str())
                                {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_oa_model != next {
                                    this.hovered_oa_model = next;
                                    cx.notify();
                                }
                            });
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::INLINE)
                                .child(div().w(px(6.0)).h(px(6.0)).rounded(px(2.0)).bg(c))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .font_family(mono_family.clone())
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(m.model.clone())),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(14.0))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(fmt_thousands(m.points))),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(52.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(format!("{:.1}%", m.share))),
                                ),
                        ),
                );
            }

            let oa_col = div()
                .id("insights-cstoa-col")
                .test_support()
                .w_full()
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
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("CSTOA 积分"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::DETAIL)
                                .font_features(tabular.clone())
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_muted)
                                        .child("当前余额"),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_secondary)
                                        .child(SharedString::from(bal_text)),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap(space::DETAIL)
                        .font_features(tabular.clone())
                        .child(
                            apply_scale(div(), scale::KPI)
                                .text_color(palette.text_primary)
                                .child(SharedString::from(fmt_thousands(data.cstoa.total_points))),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .pb(px(3.0))
                                .text_color(palette.text_muted)
                                .child("积分"),
                        ),
                )
                .child(segmented_strip(
                    "ov-oa",
                    px(6.0),
                    &oa_parts,
                    self.hovered_oa_model.as_deref(),
                    Some(oa_cb),
                    palette,
                    window,
                    cx,
                ))
                .child(oa_rows);

            root = root.child(stagger_band(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(40.0))
                    .child(oa_col)
                    .child(heat_col),
                2,
                self.overview_enter_at,
                window,
                cx,
            ));
        } else {
            root = root.child(stagger_band(
                heat_col,
                2,
                self.overview_enter_at,
                window,
                cx,
            ));
        }

        // 4. U4qr7y 模型使用（合并不同思考档位、去掉思考档位列、右对齐数值使 API计费 贴底线右缘）
        let visible_models_count = if self.expand_all_models_list {
            data.models.len()
        } else {
            data.models.len().min(DEFAULT_LIST_FOLD_LIMIT)
        };
        let visible_models = &data.models[..visible_models_count];
        let all_model_keys: Vec<String> = visible_models
            .iter()
            .map(|m| format!("{}/{}", m.provider, m.model))
            .collect();
        let all_models_open = !all_model_keys.is_empty()
            && all_model_keys
                .iter()
                .all(|k| self.expanded_models.contains(k));
        let e_mexp = entity.clone();
        let keys_clone = all_model_keys.clone();
        let mut model_head = div().flex().items_center().justify_between().child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .text_color(palette.text_primary)
                .child("模型使用"),
        );
        if !all_model_keys.is_empty() {
            let focus = self.focus_for("ci-mod-exp-all", cx);
            model_head = model_head.child(expand_all_btn(
                "ci-mod-exp-all",
                all_models_open,
                palette,
                &focus,
                move |_, cx| {
                    e_mexp.update(cx, |this, cx| {
                        if all_models_open {
                            this.expanded_models.clear();
                        } else {
                            for k in &keys_clone {
                                this.expanded_models.insert(k.clone());
                            }
                        }
                        cx.notify();
                    });
                },
                window,
                cx,
            ));
        }

        let mut model_table = div()
            .w_full()
            .min_w(layout::CENTER_COLUMN_MAX_WIDTH)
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
                            .min_w(px(384.0))
                            .pl(px(20.0))
                            .pr(space::INLINE)
                            .child("模型 / 提供商"),
                    )
                    .child(
                        div()
                            .w(px(108.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_start()
                            .child("轮次"),
                    )
                    .child(
                        div()
                            .w(px(112.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_start()
                            .child("Tokens"),
                    )
                    .child(
                        div()
                            .w(px(96.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_start()
                            .child("缓存命中"),
                    )
                    .child(
                        div()
                            .w(px(116.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child("API计费"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .pl(px(5.5))
                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
            );

        if data.models.is_empty() {
            model_table = model_table.child(
                apply_scale(div(), scale::UI)
                    .py(space::SECTION)
                    .text_color(palette.text_muted)
                    .child("暂无模型请求记录"),
            );
        } else {
            for (idx, m) in visible_models.iter().enumerate() {
                let row_key = format!("{}/{}", m.provider, m.model);
                let is_open = self.expanded_models.contains(&row_key);
                let is_last = idx == visible_models.len() - 1;
                let rk_click = row_key.clone();
                let e_tog = entity.clone();
                let toggle_fn: UiAction = Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                    e_tog.update(cx, |this, cx| {
                        if !this.expanded_models.remove(&rk_click) {
                            this.expanded_models.insert(rk_click.clone());
                        }
                        cx.notify();
                    });
                });

                let (prov_bg, prov_fg) = if m.provider == "cstoa" {
                    (palette.accent_subtle, palette.accent_ink)
                } else {
                    (palette.bg_surface, palette.text_secondary)
                };

                // 单节点摘要行竖直直滑动画（0px <-> +41px，240ms 开 / 180ms 关，零交叉淡出）
                let slide_y = transition(
                    TransitionId::from(SharedString::from(format!("ci-mod-slide-{row_key}"))),
                    if is_open { 41.0_f32 } else { 0.0_f32 },
                    Transition::new(if is_open {
                        motion::NORMAL
                    } else {
                        std::time::Duration::from_millis(180)
                    })
                    .ease(motion::ease_out()),
                    window,
                    cx,
                );
                let slide_top = motion::snap_device_px(7.0 + slide_y, scale_factor);

                let shared_vals = div()
                    .absolute()
                    .right_0()
                    .top(px(slide_top))
                    .w(px(432.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(108.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_start()
                            .text_color(palette.text_secondary)
                            .child(SharedString::from(fmt_thousands(m.requests))),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(112.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_start()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(fmt_tokens(m.total_tokens))),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(96.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_start()
                            .text_color(if m.cache_hit_rate.is_some_and(|r| r >= 0.5) {
                                palette.status_success
                            } else {
                                palette.text_secondary
                            })
                            .child(SharedString::from(fmt_percent(m.cache_hit_rate))),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(116.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .whitespace_nowrap()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(fmt_cost_inline(&m.api_cost))),
                    );

                let tog_hdr = Rc::clone(&toggle_fn);
                let mod_focus = self.overview_item_focus_for(&format!("mod-{row_key}"), cx);
                let head_row = div()
                    .id(SharedString::from(format!("ci-mod-{row_key}")))
                    .track_focus(&mod_focus)
                    .a11y_button(
                        SharedString::from(format!("ci-mod-{row_key}")),
                        SharedString::from(format!("展开或收起模型 {}", m.model)),
                    )
                    .w_full()
                    .h(px(42.0))
                    .flex()
                    .items_center()
                    .on_click(move |_, w, cx| tog_hdr(w, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(372.0))
                            .pl(space::INLINE)
                            .pr(px(440.0))
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .font_family(mono_family.clone())
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(SharedString::from(m.model.clone())),
                            )
                            .child(badge_pill(
                                m.provider.clone(),
                                prov_bg,
                                prov_fg,
                                Some(mono_family),
                            )),
                    );

                let pal = *palette;
                let cols = *colors;
                let body_opt = motion::animated_collapse_with_exit(
                    format!("ci-mod-body-{row_key}"),
                    is_open,
                    window,
                    cx,
                    move |_, _, _| {
                        let bar_parts: Vec<(&str, u64, gpui_kit::Hsla)> = [
                            ("缓存", m.cache_read_tokens, cols.cat_tool_result),
                            ("输入", m.input_tokens, cols.cat_dialog),
                            ("输出", m.output_tokens, cols.cat_thinking),
                        ]
                        .into_iter()
                        .filter(|(_, v, _)| *v > 0)
                        .collect();
                        let bar_sum: u64 = bar_parts.iter().map(|p| p.1).sum();
                        let mut mini_bar = div()
                            .w_full()
                            .h(px(4.0))
                            .rounded(radius::FULL)
                            .bg(pal.bg_surface)
                            .overflow_hidden()
                            .flex()
                            .gap(px(2.0));
                        if bar_sum > 0 {
                            for (_, v, c) in &bar_parts {
                                mini_bar = mini_bar.child(
                                    div()
                                        .h_full()
                                        .w(relative((*v as f64 / bar_sum as f64) as f32))
                                        .bg(*c),
                                );
                            }
                        }
                        // Token 图例对齐到右侧统一栅格（128 / 124 / 188，左缘依次对齐 轮次 / Tokens / 缓存命中）
                        let mut tok_legs = div().w_full().flex().items_center();
                        if bar_parts.is_empty() {
                            tok_legs = tok_legs.child(
                                apply_scale(div(), scale::UI)
                                    .text_color(pal.text_muted)
                                    .child("暂无 Token 明细"),
                            );
                        } else {
                            for (col_idx, (lbl, v, c)) in bar_parts.iter().enumerate() {
                                let col_w = match col_idx {
                                    0 => px(108.0),
                                    1 => px(112.0),
                                    _ => px(212.0),
                                };
                                tok_legs = tok_legs.child(
                                    div()
                                        .w(col_w)
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .whitespace_nowrap()
                                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(*c))
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_secondary)
                                                .child(*lbl),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .text_color(pal.text_primary)
                                                .child(SharedString::from(fmt_tokens(*v))),
                                        ),
                                );
                            }
                        }

                        let mut qual_vals =
                            div().w(px(432.0)).flex_shrink_0().flex().items_center();
                        let qual_items: Vec<(&str, u64, gpui_kit::Hsla)> = [
                            ("报错", m.error_count, pal.status_danger),
                            ("中止", m.aborted_count, pal.text_primary),
                            ("截断", m.truncated_count, pal.status_warning),
                        ]
                        .into_iter()
                        .filter(|(_, v, _)| *v > 0)
                        .collect();
                        if qual_items.is_empty() {
                            qual_vals = qual_vals.child(
                                apply_scale(div(), scale::UI)
                                    .text_color(pal.text_muted)
                                    .child("无异常"),
                            );
                        } else {
                            for (q_idx, (lbl, val, val_color)) in qual_items.into_iter().enumerate()
                            {
                                let slot = div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(pal.text_secondary)
                                            .child(lbl),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(val_color)
                                            .child(SharedString::from(val.to_string())),
                                    );
                                let slot = match q_idx {
                                    0 => slot.w(px(108.0)),
                                    1 => slot.w(px(112.0)),
                                    _ => slot.w(px(212.0)),
                                };
                                qual_vals = qual_vals.child(slot);
                            }
                        }
                        let qual_row = div()
                            .h(px(28.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .child(
                                apply_scale(div(), scale::UI)
                                    .flex_1()
                                    .min_w(px(364.0))
                                    .pr(space::INLINE)
                                    .text_color(pal.text_muted)
                                    .child("质量"),
                            )
                            .child(qual_vals);

                        div()
                            .w_full()
                            .pt(px(6.0))
                            .pb(px(14.0))
                            .pl(space::INLINE)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .font_features(tabular.clone())
                            // 基础行（滑下来的 shared_vals 恰好落在此行右侧 432px 栅格）
                            .child(
                                div().h(px(28.0)).w_full().flex().items_center().child(
                                    apply_scale(div(), scale::UI)
                                        .flex_1()
                                        .min_w(px(364.0))
                                        .pr(space::INLINE)
                                        .text_color(pal.text_muted)
                                        .child("基础"),
                                ),
                            )
                            // Token 行（4px 迷你分段条 + 统一 4 列栅格图例）
                            .child(
                                div()
                                    .w_full()
                                    .py(px(4.0))
                                    .flex()
                                    .items_start()
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .flex_1()
                                            .min_w(px(364.0))
                                            .pr(space::INLINE)
                                            .text_color(pal.text_muted)
                                            .child("Token"),
                                    )
                                    .child(
                                        div()
                                            .w(px(432.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .flex_col()
                                            .gap(space::INLINE)
                                            .child(mini_bar)
                                            .child(tok_legs),
                                    ),
                            )
                            // 性能行（TTFT / 思考 / 平均输出速率）
                            .child(
                                div()
                                    .h(px(28.0))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .flex_1()
                                            .min_w(px(364.0))
                                            .pr(space::INLINE)
                                            .text_color(pal.text_muted)
                                            .child("性能"),
                                    )
                                    .child(
                                        div()
                                            .w(px(432.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .w(px(108.0))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .text_color(pal.text_secondary)
                                                            .child("TTFT"),
                                                    )
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .text_color(pal.text_primary)
                                                            .child(SharedString::from(
                                                                m.avg_ttft_ms.map_or_else(
                                                                    || "—".to_owned(),
                                                                    fmt_duration_ms,
                                                                ),
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w(px(112.0))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .text_color(pal.text_secondary)
                                                            .child("思考"),
                                                    )
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .text_color(pal.text_primary)
                                                            .child(SharedString::from(
                                                                m.avg_thinking_ms.map_or_else(
                                                                    || "—".to_owned(),
                                                                    fmt_duration_ms,
                                                                ),
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w(px(212.0))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .text_color(pal.text_secondary)
                                                            .child("平均输出速率"),
                                                    )
                                                    .child(
                                                        apply_scale(div(), scale::UI)
                                                            .text_color(pal.text_primary)
                                                            .child(SharedString::from(
                                                                m.avg_output_tok_per_sec
                                                                    .map_or_else(
                                                                        || "—".to_owned(),
                                                                        |v| format!("{v:.0} tok/s"),
                                                                    ),
                                                            )),
                                                    ),
                                            ),
                                    ),
                            )
                            // 质量行
                            .child(qual_row)
                            .into_any_element()
                    },
                );

                model_table = model_table.child(accordion_rail_item(
                    &format!("mod-{row_key}"),
                    true,
                    is_open,
                    is_last,
                    false,
                    false,
                    px(15.0),
                    palette,
                    Some(toggle_fn),
                    head_row.into_any_element(),
                    Some(shared_vals.into_any_element()),
                    body_opt,
                    window,
                    cx,
                ));
            }
            if data.models.len() > DEFAULT_LIST_FOLD_LIMIT {
                let e_mfold = entity.clone();
                let focus = self.focus_for("ci-mod-fold-more", cx);
                model_table = model_table.child(fold_toggle_row(
                    "ci-mod-fold-more",
                    self.expand_all_models_list,
                    data.models.len(),
                    palette,
                    &focus,
                    move |_, cx| {
                        e_mfold.update(cx, |this, cx| {
                            this.expand_all_models_list = !this.expand_all_models_list;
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
                .flex_col()
                .gap(px(10.0))
                .child(model_head)
                .child(
                    div()
                        .id("ci-models-scroll")
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .child(model_table),
                ),
            3,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 5. uEtsL 异常与质量信号（零值默认隐藏，按非零项数动态布局，无幽灵空位）
        let q = &data.quality_signals;
        let q_items: Vec<(&str, &str, u64, gpui_kit::Hsla)> = [
            ("fail", "工具失败", q.tool_failures, palette.status_danger),
            (
                "trunc",
                "输出截断",
                q.output_truncated,
                palette.status_warning,
            ),
            ("err", "模型报错", q.model_errors, colors.signal_danger_soft),
            ("deg", "工具降级", q.tool_degraded, colors.cat_thinking),
            ("abort", "用户中止", q.user_aborted, colors.cat_tool_def),
        ]
        .into_iter()
        .filter(|(_, _, v, _)| *v > 0)
        .collect();
        let q_parts: Vec<SegStripPart> = q_items
            .iter()
            .map(|(k, lbl, v, c)| SegStripPart {
                key: Some((*k).to_owned()),
                weight: *v as f64,
                color: *c,
                tooltip: Some(format!("{lbl} · {v}")),
            })
            .collect();
        let e_q_link = entity.clone();
        let q_cb: HoverKeyAction = Rc::new(move |k, cx| {
            e_q_link.update(cx, |this, cx| {
                if this.hovered_quality != k {
                    this.hovered_quality = k;
                    cx.notify();
                }
            });
        });

        let mut qual_sec = div().w_full().flex().flex_col().gap(px(14.0)).child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .text_color(palette.text_primary)
                .child("异常与质量信号"),
        );
        if q_items.is_empty() {
            qual_sec = qual_sec.child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_muted)
                    .child("当前区间无异常信号"),
            );
        } else {
            let mut q_row = div()
                .w_full()
                .min_h(px(24.0))
                .flex()
                .flex_wrap()
                .items_center()
                .font_features(tabular.clone());
            q_row = if q_items.len() >= 4 {
                q_row.justify_between().gap(space::COMPONENT)
            } else {
                q_row.gap(px(28.0))
            };
            for (k, lbl, v, c) in q_items {
                let dimmed = self.hovered_quality.as_deref().is_some_and(|hot| hot != k);
                let is_hot = self.hovered_quality.as_deref() == Some(k);
                let op = linked_row_opacity(format!("qual-{k}"), dimmed, window, cx);
                let pct = if q.total > 0 {
                    format!("{:.1}%", (v as f64 / q.total as f64) * 100.0)
                } else {
                    "0.0%".to_owned()
                };
                let e_item = entity.clone();
                q_row = q_row.child(
                    div()
                        .id(SharedString::from(format!("ci-qual-{k}")))
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .opacity(op)
                        .on_hover(move |active, _, cx| {
                            e_item.update(cx, |this, cx| {
                                let next = if *active {
                                    Some(k.to_owned())
                                } else if this.hovered_quality.as_deref() == Some(k) {
                                    None
                                } else {
                                    return;
                                };
                                if this.hovered_quality != next {
                                    this.hovered_quality = next;
                                    cx.notify();
                                }
                            });
                        })
                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c))
                        .child(
                            apply_scale(div(), scale::UI)
                                .text_color(if is_hot {
                                    palette.text_primary
                                } else {
                                    palette.text_secondary
                                })
                                .child(lbl),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .text_color(palette.text_primary)
                                .child(SharedString::from(v.to_string())),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .text_color(palette.text_muted)
                                .child(SharedString::from(pct)),
                        ),
                );
            }
            qual_sec = qual_sec
                .child(segmented_strip(
                    "ov-qual",
                    px(6.0),
                    &q_parts,
                    self.hovered_quality.as_deref(),
                    Some(q_cb),
                    palette,
                    window,
                    cx,
                ))
                .child(q_row);
        }

        root = root.child(stagger_band(
            qual_sec,
            4,
            self.overview_enter_at,
            window,
            cx,
        ));

        // 6. RO0tn / bv459 全宽会话列表（无框细线流底线变蓝 + 88px 迷你条 + 计数胶囊 + FLIP 排序补位）
        let q_lower = self.search_query.trim().to_lowercase();
        let sessions: Vec<&InsightsSessionRowDto> = self
            .cached_session_order
            .4
            .iter()
            .filter_map(|&idx| data.sessions.get(idx))
            .collect();

        let mut sort_seg = div().flex().items_center().gap(space::TIGHT);
        for (sort_k, id, lbl) in [
            (SessionSort::Updated, "ci-sort-upd", "最近更新"),
            (SessionSort::Tokens, "ci-sort-tok", "Tokens"),
            (SessionSort::Context, "ci-sort-ctx", "当前 Context"),
        ] {
            let e = entity.clone();
            let focus = self.focus_for(id, cx);
            sort_seg = sort_seg.child(seg_opt_btn(
                id,
                lbl,
                self.session_sort == sort_k,
                false,
                palette,
                &focus,
                move |_, cx| {
                    e.update(cx, |this, cx| {
                        this.session_sort = sort_k;
                        cx.notify();
                    });
                },
                window,
                cx,
            ));
        }

        let search_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let search_ico_col = motion::lerp_hsla(
            palette.text_muted,
            palette.accent_ink,
            motion::animated_state_progress("ci-search-foc", search_focused, window, cx),
        );
        let e_clr = entity.clone();
        let mut search_box = div()
            .w(px(240.0))
            .h(height::CONTROL)
            .px(px(9.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if search_focused {
                palette.border_focus
            } else {
                palette.border_subtle
            })
            .bg(palette.bg_surface)
            .flex()
            .items_center()
            .gap(space::DETAIL)
            .child(
                Icon::new(IconName::Search)
                    .size(icon::XS)
                    .text_color(search_ico_col),
            )
            .child(
                apply_scale(div(), scale::UI).flex_1().min_w_0().child(
                    Input::new(&self.search_input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .p_0(),
                ),
            );
        if !self.search_query.is_empty() {
            search_box = search_box.child(
                div()
                    .id("ci-search-clear")
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(3.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|st| st.bg(palette.bg_item_hover))
                    .on_click(move |_, w, cx| {
                        e_clr.update(cx, |this, cx| {
                            this.search_query.clear();
                            this.remote_search_hits = None;
                            this.remote_search_ver = this.remote_search_ver.wrapping_add(1);
                            this.search_input
                                .update(cx, |st, cx| st.set_value("", w, cx));
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::X)
                            .size(icon::XS)
                            .text_color(palette.text_muted),
                    ),
            );
        }

        let mut sess_sec = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::COMPONENT)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::BODY_SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .child("会话"),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .px(px(7.0))
                                    .py(px(1.0))
                                    .rounded(radius::FULL)
                                    .bg(palette.bg_surface)
                                    .font_features(tabular.clone())
                                    .text_color(palette.text_secondary)
                                    .child(SharedString::from(if q_lower.is_empty() {
                                        sessions.len().to_string()
                                    } else {
                                        format!("{} / {}", sessions.len(), data.sessions.len())
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(search_box)
                            .child(sort_seg),
                    ),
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
                            .child(div().flex_1().min_w_0().child("标题 / 模型"))
                            .child(
                                div()
                                    .w(px(160.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .child("当前 Context"),
                            )
                            .child(
                                div()
                                    .w(px(96.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .child("Tokens"),
                            )
                            .child(
                                div()
                                    .w(px(104.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .child("API计费"),
                            )
                            .child(
                                div()
                                    .w(px(80.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .child("最近更新"),
                            ),
                    )
                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
            );

        let flip_scope = SharedString::from(format!("ov-sess-v{}", self.overview_version));
        if sessions.is_empty() {
            sess_sec = sess_sec.child(
                apply_scale(div(), scale::UI)
                    .h(px(58.0))
                    .w_full()
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.text_muted)
                    .child("暂无符合条件的会话"),
            );
        } else {
            let shown_sessions = if self.expand_all_sessions_list {
                sessions.len()
            } else {
                sessions.len().min(DEFAULT_LIST_FOLD_LIMIT)
            };
            let mut rows_wrap = div().w_full().flex().flex_col();
            for (row_idx, s) in sessions[..shown_sessions].iter().enumerate() {
                let sid = s.id.clone();
                let e_open = entity.clone();
                let row_y = px(row_idx as f32 * 58.0);
                let flip_dy = motion::flip_row_offset_y(
                    "ci-sess-flip",
                    &s.id,
                    &flip_scope,
                    row_y,
                    window,
                    cx,
                );
                let (row_hov, hov_state) =
                    motion::hairline_hover_state(format!("ci-sess-{}", s.id), window, cx);
                let border_col = motion::hairline_hover_color(
                    format!("ci-sess-bd-{}", s.id),
                    row_hov,
                    palette.border_subtle,
                    palette.accent_solid,
                    window,
                    cx,
                );
                let title_col = motion::lerp_hsla(
                    palette.text_primary,
                    palette.accent_ink,
                    motion::hairline_hover_progress(
                        format!("ci-sess-t-{}", s.id),
                        row_hov,
                        window,
                        cx,
                    ),
                );
                let ctx_ratio = (s.context_percent / 100.0).clamp(0.0, 1.0) as f32;
                let row_focus = self.overview_item_focus_for(&format!("sess-{}", s.id), cx);
                let row_focused = row_focus.is_focused(window);
                let effective_border = if row_focused {
                    palette.border_focus
                } else {
                    border_col
                };
                let title_display = if s.title.is_empty() {
                    "新对话".to_owned()
                } else {
                    s.title.clone()
                };

                rows_wrap = rows_wrap.child(
                    div()
                        .id(SharedString::from(format!("ci-sess-row-{}", s.id)))
                        .track_focus(&row_focus)
                        .a11y_button(
                            SharedString::from(format!("ci-sess-row-{}", s.id)),
                            SharedString::from(format!("查看会话 {title_display}")),
                        )
                        .relative()
                        .top(flip_dy)
                        .h(px(58.0))
                        .w_full()
                        .border_b_1()
                        .border_color(effective_border)
                        .flex()
                        .items_center()
                        .font_features(tabular.clone())
                        .on_hover(move |h, w, cx| {
                            if *h {
                                PointerFlag::enter(&hov_state, w, cx);
                            } else {
                                PointerFlag::set(&hov_state, false, cx);
                            }
                        })
                        .on_click(move |_, _, cx| {
                            e_open.update(cx, |this, cx| {
                                this.select_session_for_detail(sid.clone(), cx);
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .pr(space::COMPONENT)
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .truncate()
                                        .text_color(title_col)
                                        .child(SharedString::from(title_display)),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_muted)
                                        .truncate()
                                        .child(SharedString::from(s.model.clone())),
                                ),
                        )
                        .child(
                            div()
                                .w(px(160.0))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_end()
                                .gap(px(4.0))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_secondary)
                                        .child(SharedString::from(format!(
                                            "{} · {:.1}%",
                                            fmt_tokens(s.current_context_tokens),
                                            s.context_percent
                                        ))),
                                )
                                .child(mini_ratio_bar(
                                    format!("ci-sctx-{}", s.id),
                                    px(88.0),
                                    ctx_ratio,
                                    colors.cat_tool_result,
                                    palette,
                                    window,
                                    cx,
                                )),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(96.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_primary)
                                .child(SharedString::from(fmt_tokens(s.total_tokens))),
                        )
                        .child({
                            let (sess_cost_p, sess_cost_s) = fmt_cost_parts(&s.api_cost);
                            div()
                                .w(px(104.0))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_end()
                                .justify_center()
                                .gap(px(1.0))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(palette.text_secondary)
                                        .child(SharedString::from(sess_cost_p)),
                                )
                                .children(sess_cost_s.map(|sec| {
                                    apply_scale(div(), scale::CAPTION)
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(sec))
                                }))
                        })
                        .child(
                            apply_scale(div(), scale::UI)
                                .w(px(80.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(palette.text_muted)
                                .child(SharedString::from(fmt_relative_time(Some(
                                    s.updated_at.as_str(),
                                )))),
                        ),
                );
            }
            if sessions.len() > DEFAULT_LIST_FOLD_LIMIT {
                let e_sfold = entity.clone();
                let focus = self.focus_for("ci-sess-fold-more", cx);
                rows_wrap = rows_wrap.child(fold_toggle_row(
                    "ci-sess-fold-more",
                    self.expand_all_sessions_list,
                    sessions.len(),
                    palette,
                    &focus,
                    move |_, cx| {
                        e_sfold.update(cx, |this, cx| {
                            this.expand_all_sessions_list = !this.expand_all_sessions_list;
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                ));
            }
            sess_sec = sess_sec.child(rows_wrap);
        }

        root.child(stagger_band(
            sess_sec,
            5,
            self.overview_enter_at,
            window,
            cx,
        ))
    }
}

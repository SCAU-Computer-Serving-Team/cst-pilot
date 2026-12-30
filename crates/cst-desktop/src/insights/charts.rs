use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cst_client::{ContextInsightsOverviewDto, ContextInsightsSessionDto};
use gpui::{
    App, Context, FocusHandle, InteractiveElement as _, IntoElement, MouseMoveEvent,
    ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ScrollbarHandle as _;
use gpui_kit::base::motion::{Transition, TransitionId, transition};
use gpui_kit::component::ElementExt as _;

use super::format::{
    EvoMode, HeatMetric, InsightColors, TrendMetric, fmt_delta_tokens, fmt_md, fmt_thousands,
    fmt_tokens,
};
use super::widgets::linked_row_opacity;
use crate::accessibility::A11yElementExt as _;
use crate::theme::{DesktopThemeGlobal, apply_scale, layout, motion, radius, scale, space};

const VIRTUALIZE_THRESHOLD: usize = 96;
const VIRTUAL_SLOT_PX: f32 = 10.0;
const VIRTUAL_OVERSCAN: usize = 8;
const TIP_DWELL_MS: u64 = 80;
const TIP_SLIDE_MS: u64 = 120;
const SCRUB_GLIDE_MS: u64 = 140;
const HOVER_BRIDGE_MS: u64 = 48;
const DIMMED_BAR_OPACITY: f32 = 0.42;

type SelectDateAction = Rc<dyn Fn(String, &mut App)>;
type HoverDnaAction = Rc<dyn Fn(Option<usize>, &mut App)>;

fn nearest_bar_index(
    pointer_x: f32,
    stage_origin_x: f32,
    stage_width: f32,
    bar_centers: &HashMap<usize, f32>,
    visible_start: usize,
    visible_end: usize,
    total_bars: usize,
) -> Option<usize> {
    if total_bars == 0 {
        return None;
    }
    let mut best_idx = None;
    let mut best_dist = f32::INFINITY;
    for (&idx, &cx) in bar_centers {
        if idx >= visible_start && idx < visible_end && idx < total_bars {
            let d = (pointer_x - cx).abs();
            if d < best_dist {
                best_dist = d;
                best_idx = Some(idx);
            }
        }
    }
    if best_idx.is_some() {
        return best_idx;
    }
    let w = stage_width.max(1.0);
    let rel = ((pointer_x - stage_origin_x) / w).clamp(0.0, 0.999999);
    Some(((rel * total_bars as f32).floor() as usize).min(total_bars - 1))
}

fn tick_collides_with_hover(tick_cx: f32, hover_cx: f32, clear_radius: f32) -> bool {
    (tick_cx - hover_cx).abs() < clear_radius
}

fn delta_y_ticks(max_pos: u64, max_neg: u64) -> Vec<SharedString> {
    let pos_top = if max_pos > 0 {
        format!("+{}", fmt_tokens(max_pos))
    } else {
        "0".to_owned()
    };
    let pos_mid = if max_pos > 0 {
        format!("+{}", fmt_tokens(((max_pos as f64) / 2.0).round() as u64))
    } else {
        "0".to_owned()
    };
    let neg_mid = if max_neg > 0 {
        format!("-{}", fmt_tokens(((max_neg as f64) / 2.0).round() as u64))
    } else {
        "0".to_owned()
    };
    let neg_bot = if max_neg > 0 {
        format!("-{}", fmt_tokens(max_neg))
    } else {
        "0".to_owned()
    };
    vec![
        SharedString::from(pos_top),
        SharedString::from(pos_mid),
        SharedString::from("0"),
        SharedString::from(neg_mid),
        SharedString::from(neg_bot),
    ]
}

fn delta_stack_ratios(detail: &ContextInsightsSessionDto) -> [f32; 3] {
    let mut tool_w = 0u64;
    let mut dialog_w = 0u64;
    let mut other_w = 0u64;
    for g in &detail.breakdown_groups {
        match g.key.as_str() {
            "tool_results" | "tool_calls" | "tool_definitions" => {
                tool_w = tool_w.saturating_add(g.tokens);
            }
            "messages" | "dialog" => {
                dialog_w = dialog_w.saturating_add(g.tokens);
            }
            _ => {
                other_w = other_w.saturating_add(g.tokens);
            }
        }
    }
    let sum = tool_w.saturating_add(dialog_w).saturating_add(other_w);
    if sum == 0 {
        // Fallback proportions aligned with 10 > OegnX (20 : 9 : 7).
        return [20.0 / 36.0, 9.0 / 36.0, 7.0 / 36.0];
    }
    let r0 = (tool_w as f32 / sum as f32).clamp(0.15, 0.75);
    let r1 = (dialog_w as f32 / sum as f32).clamp(0.15, 0.55);
    let r2 = (1.0 - r0 - r1).max(0.10);
    let norm = r0 + r1 + r2;
    [r0 / norm, r1 / norm, r2 / norm]
}

/// 每日趋势交互柱状图独立实体（容器级连续擦洗 + 单刻度避让，悬停仅重绘本图表）。
pub(super) struct DailyTrendChartView {
    overview: Option<Arc<ContextInsightsOverviewDto>>,
    data_version: u64,
    metric: TrendMetric,
    vals: Vec<f64>,
    max_val: f64,
    peak_idx: Option<usize>,
    y_ticks: [SharedString; 4],
    x_indices: Vec<usize>,
    hovered_idx: Option<usize>,
    hover_epoch: u64,
    leave_generation: u64,
    leave_task: Option<Task<()>>,
    stage_origin_x: Rc<Cell<f32>>,
    stage_width: Rc<Cell<f32>>,
    bar_centers_x: Rc<RefCell<HashMap<usize, f32>>>,
    x_axis_origin_x: Rc<Cell<f32>>,
    tick_centers_x: Rc<RefCell<HashMap<usize, f32>>>,
    scroll_handle: ScrollHandle,
}

impl DailyTrendChartView {
    pub(super) fn new() -> Self {
        Self {
            overview: None,
            data_version: u64::MAX,
            metric: TrendMetric::Tokens,
            vals: Vec::new(),
            max_val: 1.0,
            peak_idx: None,
            y_ticks: [
                SharedString::from("0"),
                SharedString::from("0"),
                SharedString::from("0"),
                SharedString::from("0"),
            ],
            x_indices: Vec::new(),
            hovered_idx: None,
            hover_epoch: 0,
            leave_generation: 0,
            leave_task: None,
            stage_origin_x: Rc::new(Cell::new(0.0)),
            stage_width: Rc::new(Cell::new(800.0)),
            bar_centers_x: Rc::new(RefCell::new(HashMap::new())),
            x_axis_origin_x: Rc::new(Cell::new(0.0)),
            tick_centers_x: Rc::new(RefCell::new(HashMap::new())),
            scroll_handle: ScrollHandle::new(),
        }
    }

    fn cancel_leave_bridge(&mut self) {
        self.leave_generation = self.leave_generation.wrapping_add(1);
        self.leave_task = None;
    }

    fn schedule_clear_hover(&mut self, cx: &mut Context<Self>) {
        if self.hovered_idx.is_none() {
            return;
        }
        self.leave_generation = self.leave_generation.wrapping_add(1);
        let expected_gen = self.leave_generation;
        self.leave_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_BRIDGE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.leave_generation == expected_gen && this.hovered_idx.is_some() {
                    this.hovered_idx = None;
                    this.leave_task = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.cancel_leave_bridge();
        if self.hovered_idx.is_some() {
            self.hovered_idx = None;
            cx.notify();
        }
    }

    pub(super) fn sync(
        &mut self,
        overview: Arc<ContextInsightsOverviewDto>,
        version: u64,
        requested_metric: TrendMetric,
        cx: &mut Context<Self>,
    ) {
        let eff_metric = if requested_metric == TrendMetric::Points && !overview.cstoa.used_in_range
        {
            TrendMetric::Tokens
        } else {
            requested_metric
        };
        if self.data_version == version && self.metric == eff_metric && self.overview.is_some() {
            return;
        }
        if self.data_version != version {
            self.cancel_leave_bridge();
            self.hovered_idx = None;
            self.bar_centers_x.borrow_mut().clear();
            self.tick_centers_x.borrow_mut().clear();
        }
        self.data_version = version;
        self.metric = eff_metric;

        let buckets = &overview.daily_trend;
        self.vals = buckets
            .iter()
            .map(|b| match eff_metric {
                TrendMetric::Tokens => b.tokens as f64,
                TrendMetric::Cache => b.cache_hit_rate.map_or(0.0, |r| r * 100.0),
                TrendMetric::Points => b.cstoa_points as f64,
            })
            .collect();
        self.max_val = if eff_metric == TrendMetric::Cache {
            100.0
        } else {
            self.vals.iter().copied().fold(0.0f64, f64::max).max(1.0)
        };
        let mut peak_idx = None;
        let mut peak_val = 0.0f64;
        for (i, &v) in self.vals.iter().enumerate() {
            if v > peak_val {
                peak_val = v;
                peak_idx = Some(i);
            }
        }
        self.peak_idx = peak_idx;
        let mv = self.max_val;
        self.y_ticks = match eff_metric {
            TrendMetric::Cache => [
                SharedString::from("100%"),
                SharedString::from("75%"),
                SharedString::from("50%"),
                SharedString::from("0"),
            ],
            TrendMetric::Points => [
                SharedString::from(fmt_thousands(mv.round() as u64)),
                SharedString::from(fmt_thousands((mv * 2.0 / 3.0).round() as u64)),
                SharedString::from(fmt_thousands((mv / 3.0).round() as u64)),
                SharedString::from("0"),
            ],
            TrendMetric::Tokens => [
                SharedString::from(fmt_tokens(mv.round() as u64)),
                SharedString::from(fmt_tokens((mv * 2.0 / 3.0).round() as u64)),
                SharedString::from(fmt_tokens((mv / 3.0).round() as u64)),
                SharedString::from("0"),
            ],
        };
        let n = buckets.len();
        self.x_indices = if n == 0 {
            Vec::new()
        } else if n <= 8 {
            (0..n).collect()
        } else {
            let step = (n - 1).div_ceil(7);
            let mut v = Vec::new();
            let mut i = 0;
            while i < n - 1 {
                v.push(i);
                i += step;
            }
            if v.last().copied() != Some(n - 1) {
                v.push(n - 1);
            }
            v
        };
        self.overview = Some(overview);
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn scroll_handle(&self) -> ScrollHandle {
        self.scroll_handle.clone()
    }
}

impl Render for DailyTrendChartView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(overview) = self.overview.as_ref() else {
            return div().w_full();
        };
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let colors = InsightColors::for_palette(&palette);
        let tabular = motion::tabular_nums_features();
        let scale_factor = window.scale_factor();
        let entity = cx.entity();

        let buckets = &overview.daily_trend;
        let n = buckets.len();
        let virtualized = n > VIRTUALIZE_THRESHOLD;
        let has_bar_hover = self.hovered_idx.is_some();

        let (bar_gap_px, trend_min_w) = if virtualized {
            (0.0_f32, Some(px(n as f32 * VIRTUAL_SLOT_PX + 12.0)))
        } else if n > 30 {
            (2.0_f32, Some(px(n as f32 * 10.0 + 12.0)))
        } else if n > 14 {
            // 保证窄窗下 15..=30 天每根柱子仍保有可读宽度并在需要时平滑横滚
            (6.0_f32, Some(px(n as f32 * 18.0 + 12.0)))
        } else {
            (12.0_f32, None)
        };

        let (start_idx, end_idx) = if virtualized {
            let vp_w = f32::from(self.scroll_handle.viewport_bounds().size.width);
            let scroll_x = (-f32::from(self.scroll_handle.offset().x)).max(0.0);
            if vp_w > 1.0 {
                let first = ((scroll_x / VIRTUAL_SLOT_PX).floor() as usize)
                    .saturating_sub(VIRTUAL_OVERSCAN);
                let visible = ((vp_w / VIRTUAL_SLOT_PX).ceil() as usize) + VIRTUAL_OVERSCAN * 2;
                let end = (first + visible).min(n);
                (first.min(n), end)
            } else {
                (0, n.min(120))
            }
        } else {
            (0, n)
        };

        let e_leave = entity.clone();
        let e_move = entity.clone();
        let st_orig_move = self.stage_origin_x.clone();
        let st_w_move = self.stage_width.clone();
        let bar_ctrs_move = self.bar_centers_x.clone();
        let st_orig_pp = self.stage_origin_x.clone();
        let st_w_pp = self.stage_width.clone();
        let mut bars = div()
            .id("ci-trend-bars-stage")
            .w_full()
            .h(px(139.0))
            .px(px(6.0))
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_end()
            .gap(px(bar_gap_px))
            .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                let ptr_x = f32::from(ev.position.x);
                if let Some(idx) = nearest_bar_index(
                    ptr_x,
                    st_orig_move.get(),
                    st_w_move.get(),
                    &bar_ctrs_move.borrow(),
                    start_idx,
                    end_idx,
                    n,
                ) {
                    e_move.update(cx, |this, cx| {
                        this.cancel_leave_bridge();
                        if this.hovered_idx != Some(idx) {
                            if this.hovered_idx.is_none() {
                                this.hover_epoch = this.hover_epoch.wrapping_add(1);
                            }
                            this.hovered_idx = Some(idx);
                            cx.notify();
                        }
                    });
                }
            })
            .on_hover(move |active, _, cx| {
                e_leave.update(cx, |this, cx| {
                    if *active {
                        this.cancel_leave_bridge();
                    } else {
                        this.schedule_clear_hover(cx);
                    }
                });
            });

        if virtualized && start_idx > 0 {
            bars = bars.child(
                div()
                    .w(px(start_idx as f32 * VIRTUAL_SLOT_PX))
                    .h_full()
                    .flex_shrink_0(),
            );
        }

        for (idx, bucket) in buckets.iter().enumerate().take(end_idx).skip(start_idx) {
            let v = self.vals[idx];
            let ratio = (v / self.max_val).clamp(0.0, 1.0);
            let target_h = if v > 0.0 {
                (ratio * 116.0).max(4.0) as f32
            } else {
                0.0
            };
            let anim_h = if virtualized {
                target_h
            } else {
                transition(
                    TransitionId::from(SharedString::from(format!("ci-dbar-h-{idx}"))),
                    target_h,
                    Transition::new(motion::NORMAL).ease(motion::ease_out()),
                    window,
                    cx,
                )
                .clamp(0.0, 118.0)
            };
            let is_peak = self.peak_idx == Some(idx) && v > 0.0;
            let is_hov = self.hovered_idx == Some(idx);
            let dimmed = has_bar_hover && !is_hov;
            let col_op = if virtualized {
                if dimmed { DIMMED_BAR_OPACITY } else { 1.0_f32 }
            } else {
                transition(
                    TransitionId::from(SharedString::from(format!("ci-dbar-op-{idx}"))),
                    if dimmed { DIMMED_BAR_OPACITY } else { 1.0_f32 },
                    Transition::new(motion::FAST).ease(motion::ease_out()),
                    window,
                    cx,
                )
                .clamp(DIMMED_BAR_OPACITY, 1.0)
            };
            let bar_bg = match self.metric {
                TrendMetric::Cache => palette.status_success,
                _ if is_peak || is_hov => colors.bar[4],
                _ if ratio >= 0.4 => colors.bar[2],
                _ => colors.bar[1],
            };
            let show_val = is_hov || (!has_bar_hover && is_peak);
            let val_lbl = match self.metric {
                TrendMetric::Tokens => fmt_tokens(bucket.tokens),
                TrendMetric::Cache => bucket
                    .cache_hit_rate
                    .map_or_else(|| "—".to_owned(), |r| format!("{}%", (r * 100.0).round())),
                TrendMetric::Points => fmt_thousands(bucket.cstoa_points),
            };
            let val_top = (139.0 - anim_h - 23.0).max(0.0);
            let is_first_bar = idx == 0;
            let is_last_bar = idx + 1 == n;
            let ctrs_pp = self.bar_centers_x.clone();

            let mut slot = div()
                .id(SharedString::from(format!("ci-trend-bar-{idx}")))
                .relative()
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                .items_center()
                .opacity(col_op);
            slot = if virtualized {
                slot.w(px(VIRTUAL_SLOT_PX)).px(px(1.0)).flex_shrink_0()
            } else {
                slot.flex_1().min_w_0()
            };

            bars = bars.child(
                slot.children(show_val.then(|| {
                    let base = apply_scale(div(), scale::UI)
                        .absolute()
                        .top(px(motion::snap_device_px(val_top, scale_factor)))
                        .font_features(tabular.clone())
                        .whitespace_nowrap()
                        .text_color(palette.accent_ink)
                        .child(SharedString::from(val_lbl));
                    if is_last_bar && !is_first_bar {
                        base.right_0()
                    } else if is_first_bar && !is_last_bar {
                        base.left_0()
                    } else {
                        base.left_0().right_0().flex().justify_center()
                    }
                }))
                .child(
                    div()
                        .w_full()
                        .max_w(px(32.0))
                        .h(px(motion::snap_device_px(anim_h, scale_factor)))
                        .rounded_t(px(3.0))
                        .bg(bar_bg),
                )
                .on_prepaint(move |bounds, _, _| {
                    ctrs_pp.borrow_mut().insert(
                        idx,
                        f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5,
                    );
                }),
            );
        }

        if virtualized && end_idx < n {
            bars = bars.child(
                div()
                    .w(px((n - end_idx) as f32 * VIRTUAL_SLOT_PX))
                    .h_full()
                    .flex_shrink_0(),
            );
        }

        let bars = bars.on_prepaint(move |bounds, _, _| {
            st_orig_pp.set(f32::from(bounds.origin.x));
            st_w_pp.set(f32::from(bounds.size.width).max(1.0));
        });

        let stage_orig = self.stage_origin_x.get();
        let stage_w = self.stage_width.get().max(1.0);
        let hover_cx_opt = self.hovered_idx.map(|idx| {
            let raw_cx = self
                .bar_centers_x
                .borrow()
                .get(&idx)
                .map(|&abs_x| abs_x - stage_orig)
                .unwrap_or_else(|| {
                    if n > 0 {
                        ((idx as f32 + 0.5) / n as f32) * stage_w
                    } else {
                        stage_w * 0.5
                    }
                });
            raw_cx.clamp(22.0, (stage_w - 22.0).max(22.0))
        });

        // X 轴日期刻度：仅与悬停浮标碰撞的单个刻度透明避让，其余刻度轻度淡化保持可见
        let x_orig_pp = self.x_axis_origin_x.clone();
        let mut x_ticks = div()
            .w_full()
            .px(px(8.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .justify_between()
            .font_features(tabular.clone());
        let tick_count = self.x_indices.len();
        for (t_pos, &i) in self.x_indices.iter().enumerate() {
            if let Some(b) = buckets.get(i) {
                let is_peak_t = self.peak_idx == Some(i) && n > 1;
                let tick_cx = self
                    .tick_centers_x
                    .borrow()
                    .get(&i)
                    .copied()
                    .unwrap_or_else(|| {
                        if tick_count <= 1 {
                            stage_w * 0.5
                        } else {
                            8.0 + (t_pos as f32 / (tick_count - 1) as f32)
                                * (stage_w - 16.0).max(1.0)
                        }
                    });
                let collided =
                    hover_cx_opt.is_some_and(|hcx| tick_collides_with_hover(tick_cx, hcx, 46.0));
                let tick_op = if collided {
                    0.0_f32
                } else if has_bar_hover {
                    DIMMED_BAR_OPACITY
                } else {
                    1.0_f32
                };
                let tk_ctrs = self.tick_centers_x.clone();
                let x_orig_read = self.x_axis_origin_x.clone();
                x_ticks = x_ticks.child(
                    apply_scale(
                        div(),
                        if is_peak_t {
                            scale::UI_MEDIUM
                        } else {
                            scale::UI
                        },
                    )
                    .text_color(if is_peak_t {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    })
                    .opacity(tick_op)
                    .child(SharedString::from(fmt_md(&b.date)))
                    .on_prepaint(move |bounds, _, _| {
                        let cx_rel = f32::from(bounds.origin.x)
                            + f32::from(bounds.size.width) * 0.5
                            - x_orig_read.get();
                        tk_ctrs.borrow_mut().insert(i, cx_rel);
                    }),
                );
            }
        }
        let x_ticks = x_ticks.on_prepaint(move |bounds, _, _| {
            x_orig_pp.set(f32::from(bounds.origin.x));
        });

        let hover_x_indicator = self
            .hovered_idx
            .and_then(|idx| buckets.get(idx))
            .zip(hover_cx_opt)
            .map(|(b, target_cx)| {
                let anim_cx = if cx.reduce_motion() {
                    target_cx
                } else {
                    transition(
                        TransitionId::from(SharedString::from(format!(
                            "ci-trend-xhov-x-{}",
                            self.hover_epoch
                        ))),
                        target_cx,
                        Transition::new(Duration::from_millis(SCRUB_GLIDE_MS))
                            .ease(motion::ease_out()),
                        window,
                        cx,
                    )
                };
                let box_w = 84.0_f32;
                let left_px = motion::snap_device_px(anim_cx - box_w * 0.5, scale_factor);
                div()
                    .absolute()
                    .top_0()
                    .left(px(left_px))
                    .w(px(box_w))
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_features(tabular.clone())
                    .child(
                        div()
                            .absolute()
                            .top(px(-10.0))
                            .left(px(box_w * 0.5 - 0.5))
                            .w(px(1.0))
                            .h(px(4.0))
                            .bg(palette.text_primary)
                            .opacity(0.72),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .whitespace_nowrap()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(fmt_md(&b.date))),
                    )
            });

        let x_axis_wrap = div()
            .relative()
            .w_full()
            .h(px(20.0))
            .child(x_ticks)
            .children(hover_x_indicator);

        let mut scroll_inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(bars)
            .child(x_axis_wrap);
        if let Some(mw) = trend_min_w {
            scroll_inner = scroll_inner.min_w(mw);
        }

        let y_col = div()
            .w(px(40.0))
            .h(px(144.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .items_end()
            .font_features(tabular)
            .children(self.y_ticks.iter().cloned().map(|tk| {
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_muted)
                    .child(tk)
            }));

        div()
            .w_full()
            .flex()
            .items_start()
            .gap(space::COMPONENT)
            .child(y_col)
            .child(
                div().relative().flex_1().min_w_0().child(
                    div()
                        .id("ci-trend-scroll")
                        .test_support()
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&self.scroll_handle)
                        .child(scroll_inner),
                ),
            )
    }
}

struct HeatCellCache {
    date: String,
    level: usize,
    tip_label: SharedString,
    col: usize,
    row: usize,
}

/// 近半年活跃度热力图独立实体：
/// - 悬停仅重绘热力图本身，不触发外层 `InsightsView` 重绘
/// - 80ms 首次驻留 + 120ms 连续锚点滑移浮标（离开或滚动即隐藏）
/// - 单一 Tab 入口 + 方向键 / Home / End / Enter / Space 键盘选日
pub(super) struct ActivityHeatmapView {
    data_version: u64,
    metric: HeatMetric,
    selected_date: Option<String>,
    cells: Vec<HeatCellCache>,
    week_cols: usize,
    range_str: SharedString,
    hovered_idx: Option<usize>,
    tip_shown: bool,
    dwell_task: Option<Task<()>>,
    focused_idx: usize,
    grid_focus: FocusHandle,
    scroll_handle: ScrollHandle,
    on_select_date: SelectDateAction,
}

impl ActivityHeatmapView {
    pub(super) fn new(
        on_select_date: impl Fn(String, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            data_version: u64::MAX,
            metric: HeatMetric::Token,
            selected_date: None,
            cells: Vec::new(),
            week_cols: 0,
            range_str: SharedString::default(),
            hovered_idx: None,
            tip_shown: false,
            dwell_task: None,
            focused_idx: 0,
            grid_focus: cx.focus_handle().tab_stop(true),
            scroll_handle: ScrollHandle::new(),
            on_select_date: Rc::new(on_select_date),
        }
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.dwell_task = None;
        if self.hovered_idx.is_some() || self.tip_shown {
            self.hovered_idx = None;
            self.tip_shown = false;
            cx.notify();
        }
    }

    pub(super) fn sync(
        &mut self,
        overview: &ContextInsightsOverviewDto,
        version: u64,
        metric: HeatMetric,
        selected_date: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let data_changed = self.data_version != version || self.metric != metric;
        let sel_changed = self.selected_date != selected_date;
        if !data_changed && !sel_changed {
            return;
        }
        if self.data_version != version {
            self.hovered_idx = None;
            self.tip_shown = false;
            self.dwell_task = None;
        }
        self.selected_date = selected_date;
        if data_changed {
            self.data_version = version;
            self.metric = metric;
            let days = &overview.activity_heatmap;
            let max_heat = days
                .iter()
                .map(|d| match metric {
                    HeatMetric::Session => d.sessions as u64,
                    HeatMetric::Token => d.tokens,
                })
                .max()
                .unwrap_or(1)
                .max(1);
            self.week_cols = days.len().div_ceil(7);
            self.cells = days
                .iter()
                .enumerate()
                .map(|(idx, day)| {
                    let val = match metric {
                        HeatMetric::Session => day.sessions as u64,
                        HeatMetric::Token => day.tokens,
                    };
                    let level = if val == 0 {
                        0usize
                    } else {
                        let ratio = val as f64 / max_heat as f64;
                        if ratio <= 0.25 {
                            1
                        } else if ratio <= 0.5 {
                            2
                        } else if ratio <= 0.75 {
                            3
                        } else {
                            4
                        }
                    };
                    let tip_label = SharedString::from(format!(
                        "{} · {}",
                        day.date.replace('-', "/"),
                        match metric {
                            HeatMetric::Session => format!("{} 会话", day.sessions),
                            HeatMetric::Token => fmt_tokens(day.tokens),
                        }
                    ));
                    HeatCellCache {
                        date: day.date.clone(),
                        level,
                        tip_label,
                        col: idx / 7,
                        row: idx % 7,
                    }
                })
                .collect();
            self.range_str = match (days.first(), days.last()) {
                (Some(f), Some(l)) => {
                    if f.date.get(..4) != l.date.get(..4) {
                        SharedString::from(format!(
                            "{} – {}",
                            f.date.replace('-', "/"),
                            l.date.replace('-', "/")
                        ))
                    } else {
                        SharedString::from(format!("{} – {}", fmt_md(&f.date), fmt_md(&l.date)))
                    }
                }
                _ => SharedString::default(),
            };
            if self.focused_idx >= self.cells.len() {
                self.focused_idx = self.cells.len().saturating_sub(1);
            }
        }
        if let Some(sel) = self.selected_date.as_deref()
            && let Some(pos) = self.cells.iter().position(|c| c.date == sel)
        {
            self.focused_idx = pos;
        }
        cx.notify();
    }

    fn on_enter_cell(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.hovered_idx == Some(idx) {
            return;
        }
        let was_empty = self.hovered_idx.is_none();
        self.hovered_idx = Some(idx);
        if was_empty && !self.tip_shown {
            self.dwell_task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(TIP_DWELL_MS))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if this.hovered_idx.is_some() && !this.tip_shown {
                        this.tip_shown = true;
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }
}

impl Render for ActivityHeatmapView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let colors = InsightColors::for_palette(&palette);
        let tabular = motion::tabular_nums_features();
        let scale_factor = window.scale_factor();
        let entity = cx.entity();
        let grid_focused = self.grid_focus.is_focused(window);

        let e_leave = entity.clone();
        let e_key = entity.clone();
        let cell_count = self.cells.len();
        let mut heat_grid = div()
            .id("ci-heat-grid")
            .track_focus(&self.grid_focus)
            .test_support()
            .a11y_region("ci-heat-grid", "近半年活跃度热力图，方向键移动并按回车选日")
            .relative()
            .w_full()
            .min_w(layout::CENTER_COLUMN_MAX_WIDTH)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .on_hover(move |active, _, cx| {
                if !*active {
                    e_leave.update(cx, |this, cx| this.clear_hover(cx));
                }
            })
            .on_scroll({
                let e_scr = entity.clone();
                move |_, _, cx| {
                    e_scr.update(cx, |this, cx| this.clear_hover(cx));
                }
            })
            .on_key_down(move |ev, _, cx| {
                if cell_count == 0 {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "left" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            if this.focused_idx >= 7 {
                                this.focused_idx -= 7;
                                cx.notify();
                            }
                        });
                    }
                    "right" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            if this.focused_idx + 7 < this.cells.len() {
                                this.focused_idx += 7;
                                cx.notify();
                            }
                        });
                    }
                    "up" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            if this.focused_idx > 0 {
                                this.focused_idx -= 1;
                                cx.notify();
                            }
                        });
                    }
                    "down" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            if this.focused_idx + 1 < this.cells.len() {
                                this.focused_idx += 1;
                                cx.notify();
                            }
                        });
                    }
                    "home" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            this.focused_idx = 0;
                            cx.notify();
                        });
                    }
                    "end" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            this.focused_idx = this.cells.len().saturating_sub(1);
                            cx.notify();
                        });
                    }
                    "enter" | "space" => {
                        cx.stop_propagation();
                        e_key.update(cx, |this, cx| {
                            if let Some(cell) = this.cells.get(this.focused_idx) {
                                let d = cell.date.clone();
                                (this.on_select_date)(d, cx);
                            }
                        });
                    }
                    _ => {}
                }
            });

        let wd_labels = ["周一", "", "周三", "", "周五", "", "周日"];
        for (r, &wd_label) in wd_labels.iter().enumerate() {
            let mut row = div()
                .w_full()
                .h(px(26.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    apply_scale(div(), scale::UI)
                        .w(px(32.0))
                        .h(px(26.0))
                        .pr(px(4.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .text_color(palette.text_muted)
                        .child(wd_label),
                );
            for c in 0..self.week_cols {
                let idx = c * 7 + r;
                if let Some(cell) = self.cells.get(idx) {
                    let anim_lv = transition(
                        TransitionId::from(SharedString::from(format!("ci-heat-lv-{idx}"))),
                        cell.level as f32,
                        Transition::new(Duration::from_millis(180)).ease(motion::ease_out()),
                        window,
                        cx,
                    )
                    .clamp(0.0, 4.0);
                    let lo = (anim_lv.floor() as usize).min(4);
                    let hi = (lo + 1).min(4);
                    let cell_bg =
                        motion::lerp_hsla(colors.bar[lo], colors.bar[hi], anim_lv - lo as f32);
                    let is_sel = self.selected_date.as_deref() == Some(cell.date.as_str());
                    let is_hov = self.hovered_idx == Some(idx);
                    let is_kbd_foc = grid_focused && self.focused_idx == idx;
                    let border_c = if is_kbd_foc {
                        palette.border_focus
                    } else if is_sel {
                        palette.text_primary
                    } else if is_hov {
                        palette.text_secondary
                    } else {
                        gpui::transparent_black()
                    };
                    let date_click = cell.date.clone();
                    let on_sel = Rc::clone(&self.on_select_date);
                    let e_hov = entity.clone();
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("ci-heat-{idx}")))
                            .w(px(26.0))
                            .h(px(26.0))
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .bg(cell_bg)
                            .border_1()
                            .border_color(border_c)
                            .on_hover(move |active, _, cx| {
                                if *active {
                                    e_hov.update(cx, |this, cx| this.on_enter_cell(idx, cx));
                                }
                            })
                            .on_click(move |_, _, cx| {
                                on_sel(date_click.clone(), cx);
                            }),
                    );
                }
            }
            heat_grid = heat_grid.child(row);
        }

        // 连续 120ms 滑移浮标（鼠标悬停 80ms 后出现，或键盘聚焦热力格时立即显示）
        let active_tip_idx = if self.tip_shown {
            self.hovered_idx
        } else if grid_focused {
            (self.focused_idx < self.cells.len()).then_some(self.focused_idx)
        } else {
            None
        };
        if let Some(tip_idx) = active_tip_idx
            && let Some(cell) = self.cells.get(tip_idx)
        {
            let grid_w = (38.0 + self.week_cols as f32 * 32.0).max(816.0);
            let target_x = (38.0 + cell.col as f32 * 32.0 - 52.0).clamp(0.0, grid_w - 170.0);
            let target_y = if cell.row == 0 {
                32.0
            } else {
                (cell.row as f32 * 32.0) - 30.0
            };
            let tip_x = if cx.reduce_motion() {
                target_x
            } else {
                transition(
                    "ci-heat-tip-x",
                    target_x,
                    Transition::new(Duration::from_millis(TIP_SLIDE_MS)).ease(motion::ease_out()),
                    window,
                    cx,
                )
            };
            let tip_y = if cx.reduce_motion() {
                target_y
            } else {
                transition(
                    "ci-heat-tip-y",
                    target_y,
                    Transition::new(Duration::from_millis(TIP_SLIDE_MS)).ease(motion::ease_out()),
                    window,
                    cx,
                )
            };
            heat_grid = heat_grid.child(
                div()
                    .id("ci-heat-floating-tip")
                    .absolute()
                    .left(px(motion::snap_device_px(tip_x, scale_factor)))
                    .top(px(motion::snap_device_px(tip_y, scale_factor)))
                    .px(space::INLINE)
                    .py(space::TIGHT)
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(palette.craft_lift_shadows())
                    .whitespace_nowrap()
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_primary)
                            .child(cell.tip_label.clone()),
                    ),
            );
        }

        let mut heat_sws = div().flex().items_center().gap(px(4.0)).child(
            apply_scale(div(), scale::UI)
                .text_color(palette.text_muted)
                .child("少"),
        );
        for lv in 0..5 {
            heat_sws = heat_sws.child(
                div()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded(px(2.0))
                    .bg(colors.bar[lv]),
            );
        }
        heat_sws = heat_sws.child(
            apply_scale(div(), scale::UI)
                .text_color(palette.text_muted)
                .child("多"),
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .id("ci-heat-scroll")
                    .test_support()
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&self.scroll_handle)
                    .child(heat_grid),
            )
            .child(
                div()
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .font_features(tabular)
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_muted)
                            .child(self.range_str.clone()),
                    )
                    .child(heat_sws),
            )
    }
}

/// 会话上下文演进柱状图独立实体（容器级连续擦洗 + 单刻度避让 + Delta 5 档 Y 轴/4 辅线/3 色堆叠/压缩常驻红标）。
pub(super) struct EvolutionChartView {
    detail: Option<Arc<ContextInsightsSessionDto>>,
    data_version: u64,
    mode: EvoMode,
    max_tot: f64,
    max_pos_delta: u64,
    max_neg_delta: u64,
    delta_ratios: [f32; 3],
    y_ticks: Vec<SharedString>,
    tick_idxs: Vec<usize>,
    hovered_idx: Option<usize>,
    hover_epoch: u64,
    leave_generation: u64,
    leave_task: Option<Task<()>>,
    stage_origin_x: Rc<Cell<f32>>,
    stage_width: Rc<Cell<f32>>,
    bar_centers_x: Rc<RefCell<HashMap<usize, f32>>>,
    x_axis_origin_x: Rc<Cell<f32>>,
    tick_centers_x: Rc<RefCell<HashMap<usize, f32>>>,
    scroll_handle: ScrollHandle,
}

impl EvolutionChartView {
    pub(super) fn new() -> Self {
        Self {
            detail: None,
            data_version: u64::MAX,
            mode: EvoMode::Total,
            max_tot: 1.0,
            max_pos_delta: 0,
            max_neg_delta: 0,
            delta_ratios: [20.0 / 36.0, 9.0 / 36.0, 7.0 / 36.0],
            y_ticks: vec![
                SharedString::from("0"),
                SharedString::from("0"),
                SharedString::from("0"),
            ],
            tick_idxs: Vec::new(),
            hovered_idx: None,
            hover_epoch: 0,
            leave_generation: 0,
            leave_task: None,
            stage_origin_x: Rc::new(Cell::new(0.0)),
            stage_width: Rc::new(Cell::new(800.0)),
            bar_centers_x: Rc::new(RefCell::new(HashMap::new())),
            x_axis_origin_x: Rc::new(Cell::new(0.0)),
            tick_centers_x: Rc::new(RefCell::new(HashMap::new())),
            scroll_handle: ScrollHandle::new(),
        }
    }

    fn cancel_leave_bridge(&mut self) {
        self.leave_generation = self.leave_generation.wrapping_add(1);
        self.leave_task = None;
    }

    fn schedule_clear_hover(&mut self, cx: &mut Context<Self>) {
        if self.hovered_idx.is_none() {
            return;
        }
        self.leave_generation = self.leave_generation.wrapping_add(1);
        let expected_gen = self.leave_generation;
        self.leave_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_BRIDGE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.leave_generation == expected_gen && this.hovered_idx.is_some() {
                    this.hovered_idx = None;
                    this.leave_task = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.cancel_leave_bridge();
        if self.hovered_idx.is_some() {
            self.hovered_idx = None;
            cx.notify();
        }
    }

    pub(super) fn sync(
        &mut self,
        detail: Arc<ContextInsightsSessionDto>,
        version: u64,
        mode: EvoMode,
        cx: &mut Context<Self>,
    ) {
        if self.data_version == version && self.mode == mode && self.detail.is_some() {
            return;
        }
        if self.data_version != version {
            self.cancel_leave_bridge();
            self.hovered_idx = None;
            self.bar_centers_x.borrow_mut().clear();
            self.tick_centers_x.borrow_mut().clear();
        }
        self.data_version = version;
        self.mode = mode;

        let evo = &detail.evolution;
        self.max_tot = evo.iter().map(|e| e.tokens_after).max().unwrap_or(1).max(1) as f64;
        self.max_pos_delta = evo
            .iter()
            .filter_map(|e| (e.delta_tokens > 0).then_some(e.delta_tokens as u64))
            .max()
            .unwrap_or(0);
        self.max_neg_delta = evo
            .iter()
            .filter_map(|e| (e.delta_tokens < 0).then_some(e.delta_tokens.unsigned_abs()))
            .max()
            .unwrap_or(0);
        self.delta_ratios = delta_stack_ratios(&detail);
        self.y_ticks = if mode == EvoMode::Total {
            vec![
                SharedString::from(fmt_tokens(self.max_tot.round() as u64)),
                SharedString::from(fmt_tokens((self.max_tot / 2.0).round() as u64)),
                SharedString::from("0"),
            ]
        } else {
            delta_y_ticks(self.max_pos_delta, self.max_neg_delta)
        };
        let evo_len = evo.len();
        self.tick_idxs = if evo_len <= 6 {
            (0..evo_len).collect()
        } else {
            (0..6).map(|k| (k * (evo_len - 1) + 2) / 5).collect()
        };
        self.detail = Some(detail);
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn scroll_handle(&self) -> ScrollHandle {
        self.scroll_handle.clone()
    }
}

impl Render for EvolutionChartView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(detail) = self.detail.as_ref() else {
            return div().w_full();
        };
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let colors = InsightColors::for_palette(&palette);
        let tabular = motion::tabular_nums_features();
        let scale_factor = window.scale_factor();
        let entity = cx.entity();

        let evo = &detail.evolution;
        if evo.is_empty() {
            return apply_scale(div(), scale::UI)
                .text_color(palette.text_muted)
                .child("暂无轮次演进数据");
        }

        let evo_len = evo.len();
        let virtualized = evo_len > VIRTUALIZE_THRESHOLD;
        let has_evo_hov = self.hovered_idx.is_some();
        let is_delta = self.mode == EvoMode::Delta;
        let zero_line_op = transition(
            "ci-evo-zero-op",
            if is_delta { 1.0_f32 } else { 0.0_f32 },
            Transition::new(motion::FAST).ease(motion::ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);

        let (bar_gap_px, evo_min_w) = if virtualized {
            (0.0_f32, Some(px(evo_len as f32 * VIRTUAL_SLOT_PX + 8.0)))
        } else if evo_len > 48 {
            (2.0_f32, Some(px(evo_len as f32 * 10.0 + 8.0)))
        } else {
            (6.0_f32, None)
        };

        let (start_idx, end_idx) = if virtualized {
            let vp_w = f32::from(self.scroll_handle.viewport_bounds().size.width);
            let scroll_x = (-f32::from(self.scroll_handle.offset().x)).max(0.0);
            if vp_w > 1.0 {
                let first = ((scroll_x / VIRTUAL_SLOT_PX).floor() as usize)
                    .saturating_sub(VIRTUAL_OVERSCAN);
                let visible = ((vp_w / VIRTUAL_SLOT_PX).ceil() as usize) + VIRTUAL_OVERSCAN * 2;
                let end = (first + visible).min(evo_len);
                (first.min(evo_len), end)
            } else {
                (0, evo_len.min(120))
            }
        } else {
            (0, evo_len)
        };

        let stage_h = if is_delta { 172.0_f32 } else { 145.0_f32 };
        let slot_h = if is_delta { 172.0_f32 } else { 121.0_f32 };
        let delta_zero_y = 83.0_f32;

        let e_leave = entity.clone();
        let e_move = entity.clone();
        let st_orig_move = self.stage_origin_x.clone();
        let st_w_move = self.stage_width.clone();
        let bar_ctrs_move = self.bar_centers_x.clone();
        let st_orig_pp = self.stage_origin_x.clone();
        let st_w_pp = self.stage_width.clone();
        let mut bars_box = div()
            .id("ci-evo-bars-stage")
            .relative()
            .w_full()
            .h(px(stage_h))
            .pt(if is_delta { px(0.0) } else { px(24.0) })
            .px(px(4.0))
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_end()
            .gap(px(bar_gap_px))
            .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                let ptr_x = f32::from(ev.position.x);
                if let Some(idx) = nearest_bar_index(
                    ptr_x,
                    st_orig_move.get(),
                    st_w_move.get(),
                    &bar_ctrs_move.borrow(),
                    start_idx,
                    end_idx,
                    evo_len,
                ) {
                    e_move.update(cx, |this, cx| {
                        this.cancel_leave_bridge();
                        if this.hovered_idx != Some(idx) {
                            if this.hovered_idx.is_none() {
                                this.hover_epoch = this.hover_epoch.wrapping_add(1);
                            }
                            this.hovered_idx = Some(idx);
                            cx.notify();
                        }
                    });
                }
            })
            .on_hover(move |active, _, cx| {
                e_leave.update(cx, |this, cx| {
                    if *active {
                        this.cancel_leave_bridge();
                    } else {
                        this.schedule_clear_hover(cx);
                    }
                });
            });

        // 10 > OegnX: Delta 模式 4 条水平辅助网格线 + 零轴基线
        if is_delta || zero_line_op > 0.01 {
            for guide_y in [16.0_f32, 49.5_f32, 116.5_f32, 150.0_f32] {
                bars_box = bars_box.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(guide_y))
                        .h(px(1.0))
                        .bg(palette.border_hairline)
                        .opacity(zero_line_op),
                );
            }
            bars_box = bars_box.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(delta_zero_y))
                    .h(px(1.0))
                    .bg(palette.border_strong)
                    .opacity(zero_line_op),
            );
        }

        if virtualized && start_idx > 0 {
            bars_box = bars_box.child(
                div()
                    .w(px(start_idx as f32 * VIRTUAL_SLOT_PX))
                    .h(px(slot_h))
                    .flex_shrink_0(),
            );
        }

        let [r0, r1, _r2] = self.delta_ratios;

        for (idx, step) in evo.iter().enumerate().take(end_idx).skip(start_idx) {
            let is_last = idx == evo_len - 1;
            let is_hov = self.hovered_idx == Some(idx);
            let dimmed = has_evo_hov && !is_hov;
            let col_op = if virtualized {
                if dimmed { DIMMED_BAR_OPACITY } else { 1.0_f32 }
            } else {
                transition(
                    TransitionId::from(SharedString::from(format!("ci-evo-op-{idx}"))),
                    if dimmed { DIMMED_BAR_OPACITY } else { 1.0_f32 },
                    Transition::new(motion::FAST).ease(motion::ease_out()),
                    window,
                    cx,
                )
                .clamp(DIMMED_BAR_OPACITY, 1.0)
            };

            let (target_top, target_h, bar_col, val_lbl, is_compaction_tone) = if !is_delta {
                let h = if step.tokens_after > 0 {
                    ((step.tokens_after as f64 / self.max_tot) * 116.0).max(4.0) as f32
                } else {
                    0.0
                };
                let col = if step.is_compaction {
                    colors.cat_summary
                } else if is_last || is_hov {
                    palette.accent_solid
                } else {
                    colors.bar[2]
                };
                (
                    121.0 - h,
                    h,
                    col,
                    fmt_tokens(step.tokens_after),
                    step.is_compaction,
                )
            } else if step.delta_tokens < 0 {
                let denom = self.max_neg_delta.max(1) as f64;
                let h = ((step.delta_tokens.unsigned_abs() as f64 / denom) * 62.0).max(4.0) as f32;
                (
                    delta_zero_y + 1.0,
                    h,
                    colors.cat_summary,
                    fmt_delta_tokens(Some(step.delta_tokens)),
                    true,
                )
            } else if step.delta_tokens > 0 {
                let denom = self.max_pos_delta.max(1) as f64;
                let h = ((step.delta_tokens as f64 / denom) * 62.0).max(4.0) as f32;
                (
                    delta_zero_y - h,
                    h,
                    colors.cat_tool_result,
                    fmt_delta_tokens(Some(step.delta_tokens)),
                    false,
                )
            } else {
                (delta_zero_y, 0.0, colors.bar[2], "0".to_owned(), false)
            };

            let (anim_top, anim_h) = if virtualized {
                (target_top, target_h)
            } else {
                (
                    transition(
                        TransitionId::from(SharedString::from(format!("ci-evo-top-{idx}"))),
                        target_top,
                        Transition::new(motion::NORMAL).ease(motion::ease_out()),
                        window,
                        cx,
                    )
                    .clamp(0.0, slot_h),
                    transition(
                        TransitionId::from(SharedString::from(format!("ci-evo-h-{idx}"))),
                        target_h,
                        Transition::new(motion::NORMAL).ease(motion::ease_out()),
                        window,
                        cx,
                    )
                    .clamp(0.0, slot_h),
                )
            };
            let snapped_h = motion::snap_device_px(anim_h, scale_factor);
            let val_top = if is_delta && step.delta_tokens < 0 {
                (delta_zero_y - 22.0).max(0.0)
            } else if is_delta {
                (anim_top - 20.0).max(0.0)
            } else {
                (anim_top - 22.0).max(-22.0)
            };
            let is_first_bar = idx == 0;
            let is_last_bar = idx + 1 == evo_len;

            let bar_el = if is_delta && step.delta_tokens > 0 && snapped_h >= 3.0 {
                // 10 > OegnX: 正向增量 3 色分类堆叠柱（工具结果 + 对话消息 + 注入/摘要）
                let h0 = motion::snap_device_px((snapped_h * r0).max(1.0), scale_factor);
                let h1 = motion::snap_device_px(
                    (snapped_h * r1).max(1.0).min((snapped_h - h0).max(0.0)),
                    scale_factor,
                );
                let seg3_color = if step.kind == "branch_summary" || step.kind == "compaction" {
                    colors.cat_summary
                } else {
                    colors.cat_inject
                };
                div()
                    .w_full()
                    .max_w(px(36.0))
                    .h(px(snapped_h))
                    .rounded_t(px(3.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .h(px(h0))
                            .flex_shrink_0()
                            .bg(colors.cat_tool_result),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(h1))
                            .flex_shrink_0()
                            .bg(colors.cat_dialog),
                    )
                    .child(div().w_full().flex_1().bg(seg3_color))
            } else if is_delta && step.delta_tokens < 0 {
                div()
                    .w_full()
                    .max_w(px(36.0))
                    .h(px(snapped_h))
                    .rounded_b(px(3.0))
                    .bg(bar_col)
                    .opacity(0.85)
            } else {
                div()
                    .w_full()
                    .max_w(px(44.0))
                    .h(px(snapped_h))
                    .rounded_t(px(3.0))
                    .bg(bar_col)
            };

            let compaction_label =
                (is_delta && step.delta_tokens < 0 && step.is_compaction).then(|| {
                    let lbl = format!("压缩回收 {}", fmt_delta_tokens(Some(step.delta_tokens)));
                    let lbl_top = motion::snap_device_px(
                        (anim_top + snapped_h + 4.0).min(stage_h - 20.0),
                        scale_factor,
                    );
                    let base = apply_scale(div(), scale::CAPTION_MEDIUM)
                        .absolute()
                        .top(px(lbl_top))
                        .h(px(18.0))
                        .px(space::TIGHT)
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .font_features(tabular.clone())
                        .text_color(colors.cat_summary)
                        .child(SharedString::from(lbl));
                    if is_last_bar && !is_first_bar {
                        base.right_0().justify_end()
                    } else if is_first_bar && !is_last_bar {
                        base.left_0().justify_start()
                    } else {
                        base.left_0().right_0().justify_center()
                    }
                });

            let ctrs_pp = self.bar_centers_x.clone();
            let mut slot = div()
                .id(SharedString::from(format!("ci-evo-bar-{idx}")))
                .relative()
                .h(px(slot_h))
                .opacity(col_op);
            slot = if virtualized {
                slot.w(px(VIRTUAL_SLOT_PX)).px(px(1.0)).flex_shrink_0()
            } else {
                slot.flex_1().min_w(px(4.0))
            };

            bars_box = bars_box.child(
                slot.children(is_hov.then(|| {
                    let base = apply_scale(div(), scale::UI)
                        .absolute()
                        .top(px(motion::snap_device_px(val_top, scale_factor)))
                        .whitespace_nowrap()
                        .font_features(tabular.clone())
                        .text_color(if is_compaction_tone {
                            colors.cat_summary
                        } else {
                            palette.accent_ink
                        })
                        .child(SharedString::from(val_lbl));
                    if is_last_bar && !is_first_bar {
                        base.right_0()
                    } else if is_first_bar && !is_last_bar {
                        base.left_0()
                    } else {
                        base.left_0().right_0().flex().justify_center()
                    }
                }))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(motion::snap_device_px(anim_top, scale_factor)))
                        .flex()
                        .justify_center()
                        .child(bar_el),
                )
                .children(compaction_label)
                .on_prepaint(move |bounds, _, _| {
                    ctrs_pp.borrow_mut().insert(
                        idx,
                        f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5,
                    );
                }),
            );
        }

        if virtualized && end_idx < evo_len {
            bars_box = bars_box.child(
                div()
                    .w(px((evo_len - end_idx) as f32 * VIRTUAL_SLOT_PX))
                    .h(px(slot_h))
                    .flex_shrink_0(),
            );
        }

        let bars_box = bars_box.on_prepaint(move |bounds, _, _| {
            st_orig_pp.set(f32::from(bounds.origin.x));
            st_w_pp.set(f32::from(bounds.size.width).max(1.0));
        });

        let stage_orig = self.stage_origin_x.get();
        let stage_w = self.stage_width.get().max(1.0);
        let hover_cx_opt = self.hovered_idx.map(|idx| {
            let raw_cx = self
                .bar_centers_x
                .borrow()
                .get(&idx)
                .map(|&abs_x| abs_x - stage_orig)
                .unwrap_or_else(|| {
                    if evo_len > 0 {
                        ((idx as f32 + 0.5) / evo_len as f32) * stage_w
                    } else {
                        stage_w * 0.5
                    }
                });
            raw_cx.clamp(24.0, (stage_w - 24.0).max(24.0))
        });

        let x_orig_pp = self.x_axis_origin_x.clone();
        let mut evo_x_ticks = div()
            .w_full()
            .px(px(4.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .justify_between()
            .font_features(tabular.clone());
        let tick_count = self.tick_idxs.len();
        for (t_pos, &i) in self.tick_idxs.iter().enumerate() {
            if let Some(st) = evo.get(i) {
                let lbl = format!(
                    "第 {} 轮",
                    if st.turn_number > 0 {
                        st.turn_number
                    } else {
                        st.step_index
                    }
                );
                let tick_cx = self
                    .tick_centers_x
                    .borrow()
                    .get(&i)
                    .copied()
                    .unwrap_or_else(|| {
                        if tick_count <= 1 {
                            stage_w * 0.5
                        } else {
                            4.0 + (t_pos as f32 / (tick_count - 1) as f32)
                                * (stage_w - 8.0).max(1.0)
                        }
                    });
                let collided =
                    hover_cx_opt.is_some_and(|hcx| tick_collides_with_hover(tick_cx, hcx, 52.0));
                let tick_op = if collided {
                    0.0_f32
                } else if has_evo_hov {
                    DIMMED_BAR_OPACITY
                } else {
                    1.0_f32
                };
                let tk_ctrs = self.tick_centers_x.clone();
                let x_orig_read = self.x_axis_origin_x.clone();
                evo_x_ticks = evo_x_ticks.child(
                    apply_scale(
                        div(),
                        if st.is_compaction {
                            scale::UI_MEDIUM
                        } else {
                            scale::UI
                        },
                    )
                    .text_color(if st.is_compaction {
                        colors.cat_summary
                    } else {
                        palette.text_muted
                    })
                    .opacity(tick_op)
                    .child(SharedString::from(lbl))
                    .on_prepaint(move |bounds, _, _| {
                        let cx_rel = f32::from(bounds.origin.x)
                            + f32::from(bounds.size.width) * 0.5
                            - x_orig_read.get();
                        tk_ctrs.borrow_mut().insert(i, cx_rel);
                    }),
                );
            }
        }
        let evo_x_ticks = evo_x_ticks.on_prepaint(move |bounds, _, _| {
            x_orig_pp.set(f32::from(bounds.origin.x));
        });

        let hover_x_indicator = self
            .hovered_idx
            .and_then(|idx| evo.get(idx))
            .zip(hover_cx_opt)
            .map(|(st, target_cx)| {
                let anim_cx = if cx.reduce_motion() {
                    target_cx
                } else {
                    transition(
                        TransitionId::from(SharedString::from(format!(
                            "ci-evo-xhov-x-{}",
                            self.hover_epoch
                        ))),
                        target_cx,
                        Transition::new(Duration::from_millis(SCRUB_GLIDE_MS))
                            .ease(motion::ease_out()),
                        window,
                        cx,
                    )
                };
                let box_w = 88.0_f32;
                let left_px = motion::snap_device_px(anim_cx - box_w * 0.5, scale_factor);
                let fg = if st.is_compaction {
                    colors.cat_summary
                } else {
                    palette.text_primary
                };
                div()
                    .absolute()
                    .top_0()
                    .left(px(left_px))
                    .w(px(box_w))
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_features(tabular.clone())
                    .child(
                        div()
                            .absolute()
                            .top(px(-8.0))
                            .left(px(box_w * 0.5 - 0.5))
                            .w(px(1.0))
                            .h(px(4.0))
                            .bg(fg)
                            .opacity(0.72),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .whitespace_nowrap()
                            .text_color(fg)
                            .child(SharedString::from(format!("步 #{}", st.step_index))),
                    )
            });

        let x_axis_wrap = div()
            .relative()
            .w_full()
            .h(px(20.0))
            .child(evo_x_ticks)
            .children(hover_x_indicator);

        let mut scroll_inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::INLINE)
            .child(bars_box)
            .child(x_axis_wrap);
        if let Some(mw) = evo_min_w {
            scroll_inner = scroll_inner.min_w(mw);
        }

        let y_evo = div()
            .w(px(48.0))
            .h(if is_delta { px(150.0) } else { px(126.0) })
            .mt(if is_delta { px(8.0) } else { px(24.0) })
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .items_end()
            .font_features(tabular)
            .children(self.y_ticks.iter().cloned().map(|tk| {
                apply_scale(div(), scale::CAPTION)
                    .text_color(palette.text_muted)
                    .child(tk)
            }));

        div()
            .w_full()
            .flex()
            .items_start()
            .gap(px(10.0))
            .child(y_evo)
            .child(
                div().relative().flex_1().min_w_0().child(
                    div()
                        .id("ci-evo-scroll")
                        .test_support()
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&self.scroll_handle)
                        .child(scroll_inner),
                ),
            )
    }
}

/// DNA 连续条独立实体：80ms 驻留 + 120ms 水平连续滑移提示，隔离悬停重绘。
pub(super) struct DnaStripView {
    detail: Option<Arc<ContextInsightsSessionDto>>,
    data_version: u64,
    external_hot_idx: Option<usize>,
    hovered_idx: Option<usize>,
    tip_shown: bool,
    dwell_task: Option<Task<()>>,
    leave_generation: u64,
    leave_task: Option<Task<()>>,
    seg_x_centers: Rc<RefCell<HashMap<usize, f32>>>,
    bar_origin_x: Rc<RefCell<f32>>,
    bar_width: Rc<RefCell<f32>>,
    scroll_handle: ScrollHandle,
    on_hover_idx: HoverDnaAction,
}

impl DnaStripView {
    pub(super) fn new(on_hover_idx: impl Fn(Option<usize>, &mut App) + 'static) -> Self {
        Self {
            detail: None,
            data_version: u64::MAX,
            external_hot_idx: None,
            hovered_idx: None,
            tip_shown: false,
            dwell_task: None,
            leave_generation: 0,
            leave_task: None,
            seg_x_centers: Rc::new(RefCell::new(HashMap::new())),
            bar_origin_x: Rc::new(RefCell::new(0.0)),
            bar_width: Rc::new(RefCell::new(816.0)),
            scroll_handle: ScrollHandle::new(),
            on_hover_idx: Rc::new(on_hover_idx),
        }
    }

    pub(super) fn cancel_leave_bridge(&mut self) {
        self.leave_generation = self.leave_generation.wrapping_add(1);
        self.leave_task = None;
    }

    pub(super) fn clear_strip_leave_bridge(&mut self) {
        self.cancel_leave_bridge();
        self.hovered_idx = None;
        self.tip_shown = false;
        self.dwell_task = None;
    }

    fn schedule_clear_hover(&mut self, cx: &mut Context<Self>) {
        if self.hovered_idx.is_none() && !self.tip_shown {
            return;
        }
        self.leave_generation = self.leave_generation.wrapping_add(1);
        let expected_gen = self.leave_generation;
        self.leave_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_BRIDGE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.leave_generation == expected_gen {
                    this.leave_task = None;
                    this.dwell_task = None;
                    if this.hovered_idx.is_some() || this.tip_shown {
                        this.hovered_idx = None;
                        this.tip_shown = false;
                        (this.on_hover_idx)(None, cx);
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.cancel_leave_bridge();
        self.dwell_task = None;
        if self.hovered_idx.is_some() || self.tip_shown {
            self.hovered_idx = None;
            self.tip_shown = false;
            (self.on_hover_idx)(None, cx);
            cx.notify();
        }
    }

    pub(super) fn sync(
        &mut self,
        detail: Arc<ContextInsightsSessionDto>,
        version: u64,
        external_hot_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let data_changed = self.data_version != version || self.detail.is_none();
        let ext_changed = self.external_hot_idx != external_hot_idx;
        if !data_changed && !ext_changed {
            return;
        }
        if data_changed {
            self.cancel_leave_bridge();
            self.data_version = version;
            self.hovered_idx = None;
            self.tip_shown = false;
            self.dwell_task = None;
            self.seg_x_centers.borrow_mut().clear();
            self.detail = Some(detail);
        }
        self.external_hot_idx = external_hot_idx;
        cx.notify();
    }

    fn on_enter_seg(&mut self, seg_idx: usize, cx: &mut Context<Self>) {
        self.cancel_leave_bridge();
        if self.hovered_idx == Some(seg_idx) {
            return;
        }
        let was_empty = self.hovered_idx.is_none();
        self.hovered_idx = Some(seg_idx);
        (self.on_hover_idx)(Some(seg_idx), cx);
        if was_empty && !self.tip_shown {
            self.dwell_task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(TIP_DWELL_MS))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if this.hovered_idx.is_some() && !this.tip_shown {
                        this.tip_shown = true;
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }
}

impl Render for DnaStripView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(detail) = self.detail.as_ref() else {
            return div().w_full();
        };
        if detail.dna.is_empty() {
            return div().w_full();
        }
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let colors = InsightColors::for_palette(&palette);
        let tabular = motion::tabular_nums_features();
        let scale_factor = window.scale_factor();
        let entity = cx.entity();

        let dna_total: u64 = detail
            .dna
            .iter()
            .map(|d| d.tokens.max(1))
            .sum::<u64>()
            .max(1);
        let active_hot = self.hovered_idx.or(self.external_hot_idx);

        let bar_orig_w = self.bar_origin_x.clone();
        let bar_w_ref = self.bar_width.clone();
        let mut dna_bar = div()
            .w_full()
            .h(px(8.0))
            .rounded(radius::CONTROL)
            .bg(palette.bg_surface)
            .overflow_hidden()
            .flex()
            .gap(if detail.dna.len() > 100 {
                px(0.0)
            } else {
                px(1.0)
            })
            .on_prepaint(move |bounds, _, _| {
                *bar_orig_w.borrow_mut() = f32::from(bounds.origin.x);
                *bar_w_ref.borrow_mut() = f32::from(bounds.size.width).max(1.0);
            });
        if detail.dna.len() > 80 {
            dna_bar = dna_bar.min_w(px(detail.dna.len() as f32 * 5.0));
        }

        for seg in &detail.dna {
            let frac = (seg.tokens.max(1) as f64 / dna_total as f64) as f32;
            let dimmed = active_hot.is_some_and(|hi| hi != seg.index);
            let op = linked_row_opacity(format!("dna-seg-{}", seg.index), dimmed, window, cx);
            let seg_idx = seg.index;
            let e_dna = entity.clone();
            let centers = self.seg_x_centers.clone();
            let bar_orig = self.bar_origin_x.clone();
            dna_bar = dna_bar.child(
                div()
                    .id(SharedString::from(format!("ci-dna-seg-{}", seg.index)))
                    .h_full()
                    .w(relative(frac))
                    .min_w(px(2.0))
                    .bg(colors.token_cat(&seg.category))
                    .opacity(op)
                    .on_prepaint(move |bounds, _, _| {
                        let cx_rel = f32::from(bounds.origin.x)
                            + f32::from(bounds.size.width) * 0.5
                            - *bar_orig.borrow();
                        centers.borrow_mut().insert(seg_idx, cx_rel);
                    })
                    .on_hover(move |active, _, cx| {
                        if *active {
                            e_dna.update(cx, |this, cx| this.on_enter_seg(seg_idx, cx));
                        }
                    }),
            );
        }

        let tip_overlay = (self.tip_shown)
            .then_some(self.hovered_idx)
            .flatten()
            .and_then(|hi| detail.dna.iter().find(|s| s.index == hi))
            .map(|seg| {
                let bar_w = *self.bar_width.borrow();
                let center_x = self
                    .seg_x_centers
                    .borrow()
                    .get(&seg.index)
                    .copied()
                    .unwrap_or(bar_w * 0.5);
                let scroll_x = (-f32::from(self.scroll_handle.offset().x)).max(0.0);
                let vp_w = f32::from(self.scroll_handle.viewport_bounds().size.width).max(320.0);
                let target_x = (center_x - scroll_x - 80.0).clamp(0.0, (vp_w - 180.0).max(0.0));
                let anim_x = if cx.reduce_motion() {
                    target_x
                } else {
                    transition(
                        "ci-dna-tip-x",
                        target_x,
                        Transition::new(Duration::from_millis(TIP_SLIDE_MS))
                            .ease(motion::ease_out()),
                        window,
                        cx,
                    )
                };
                let tip_txt = format!(
                    "{} · {}{}",
                    seg.label,
                    if seg.estimated { "≈" } else { "" },
                    fmt_tokens(seg.tokens)
                );
                div()
                    .id("ci-dna-floating-tip")
                    .absolute()
                    .left(px(motion::snap_device_px(anim_x, scale_factor)))
                    .top(px(-30.0))
                    .px(space::INLINE)
                    .py(space::TIGHT)
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(palette.craft_lift_shadows())
                    .whitespace_nowrap()
                    .font_features(tabular)
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_primary)
                            .child(SharedString::from(tip_txt)),
                    )
            });

        let e_leave = entity.clone();
        let e_scr = entity.clone();
        div()
            .relative()
            .w_full()
            .child(
                div()
                    .id("ci-dna-bar-scroll")
                    .test_support()
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&self.scroll_handle)
                    .on_hover(move |active, _, cx| {
                        e_leave.update(cx, |this, cx| {
                            if *active {
                                this.cancel_leave_bridge();
                            } else {
                                this.schedule_clear_hover(cx);
                            }
                        });
                    })
                    .on_scroll(move |_, _, cx| {
                        e_scr.update(cx, |this, cx| this.clear_hover(cx));
                    })
                    .child(dna_bar),
            )
            .children(tip_overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_bar_scrub_snaps_across_gaps_and_collides_only_nearest_tick() {
        let mut centers = HashMap::new();
        centers.insert(0, 100.0);
        centers.insert(1, 160.0);
        centers.insert(2, 220.0);

        // Pointer in the gap between bar 0 (100) and bar 1 (160) snaps to nearest bar.
        assert_eq!(
            nearest_bar_index(125.0, 70.0, 200.0, &centers, 0, 3, 3),
            Some(0)
        );
        assert_eq!(
            nearest_bar_index(135.0, 70.0, 200.0, &centers, 0, 3, 3),
            Some(1)
        );

        // Only the tick within clear_radius fades out; neighboring ticks stay visible.
        assert!(tick_collides_with_hover(100.0, 118.0, 46.0));
        assert!(!tick_collides_with_hover(220.0, 118.0, 46.0));
    }

    #[test]
    fn delta_mode_builds_five_y_ticks_and_normalized_three_color_ratios() {
        let ticks = delta_y_ticks(30_000, 150_000);
        assert_eq!(ticks.len(), 5);
        assert_eq!(ticks[0].as_ref(), "+30.0k");
        assert_eq!(ticks[1].as_ref(), "+15.0k");
        assert_eq!(ticks[2].as_ref(), "0");
        assert_eq!(ticks[3].as_ref(), "-75.0k");
        assert_eq!(ticks[4].as_ref(), "-150k");

        let empty_detail = ContextInsightsSessionDto::default();
        let ratios = delta_stack_ratios(&empty_detail);
        assert!((ratios.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }
}

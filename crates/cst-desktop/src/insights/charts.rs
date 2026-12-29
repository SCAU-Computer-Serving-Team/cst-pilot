use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cst_client::{ContextInsightsOverviewDto, ContextInsightsSessionDto};
use gpui::{
    App, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    px, relative,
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
use crate::theme::{DesktopThemeGlobal, apply_scale, motion, radius, scale, space};

const VIRTUALIZE_THRESHOLD: usize = 96;
const VIRTUAL_SLOT_PX: f32 = 10.0;
const VIRTUAL_OVERSCAN: usize = 8;
const TIP_DWELL_MS: u64 = 80;
const TIP_SLIDE_MS: u64 = 120;

type SelectDateAction = Rc<dyn Fn(String, &mut App)>;
type HoverDnaAction = Rc<dyn Fn(Option<usize>, &mut App)>;

/// 每日趋势交互柱状图独立实体（悬停仅重绘本图表，不触发外层 `InsightsView` 重绘）。
pub(super) struct DailyTrendChartView {
    overview: Option<Arc<ContextInsightsOverviewDto>>,
    data_version: u64,
    metric: TrendMetric,
    vals: Vec<f64>,
    max_val: f64,
    peak_idx: Option<usize>,
    y_ticks: [SharedString; 4],
    x_indices: Vec<usize>,
    range_span: Option<SharedString>,
    hovered_idx: Option<usize>,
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
            range_span: None,
            hovered_idx: None,
            scroll_handle: ScrollHandle::new(),
        }
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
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
            self.hovered_idx = None;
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
        self.range_span = buckets
            .first()
            .zip(buckets.last())
            .map(|(f, l)| SharedString::from(format!("{} – {}", fmt_md(&f.date), fmt_md(&l.date))));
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
            .on_hover(move |active, _, cx| {
                if !*active {
                    e_leave.update(cx, |this, cx| {
                        if this.hovered_idx.is_some() {
                            this.hovered_idx = None;
                            cx.notify();
                        }
                    });
                }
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
                if dimmed { 0.38_f32 } else { 1.0_f32 }
            } else {
                transition(
                    TransitionId::from(SharedString::from(format!("ci-dbar-op-{idx}"))),
                    if dimmed { 0.38_f32 } else { 1.0_f32 },
                    Transition::new(motion::FAST).ease(motion::ease_out()),
                    window,
                    cx,
                )
                .clamp(0.38, 1.0)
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
            let e_hov = entity.clone();

            let mut slot = div()
                .id(SharedString::from(format!("ci-trend-bar-{idx}")))
                .relative()
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                .items_center()
                .opacity(col_op)
                .on_hover(move |active, _, cx| {
                    if *active {
                        e_hov.update(cx, |this, cx| {
                            if this.hovered_idx != Some(idx) {
                                this.hovered_idx = Some(idx);
                                cx.notify();
                            }
                        });
                    }
                });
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
                ),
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

        // X 轴日期刻度留在横滚直接子节点内，与柱列等宽对齐；悬停时隐藏静态刻度并由外层视口对齐读数覆盖
        let mut x_ticks = div()
            .w_full()
            .px(px(8.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .justify_between()
            .font_features(tabular.clone())
            .opacity(if has_bar_hover { 0.0 } else { 1.0 });
        for &i in &self.x_indices {
            if let Some(b) = buckets.get(i) {
                let is_peak_t = self.peak_idx == Some(i) && n > 1;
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
                    .child(SharedString::from(fmt_md(&b.date))),
                );
            }
        }

        let hover_x_overlay = self.hovered_idx.and_then(|idx| buckets.get(idx)).map(|b| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .px(px(8.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_between()
                .font_features(tabular.clone())
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .text_color(palette.text_primary)
                        .child(SharedString::from(format!(
                            "{} · {} 个会话",
                            b.date.replace('-', "/"),
                            b.sessions
                        ))),
                )
                .children(self.range_span.clone().map(|span| {
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_muted)
                        .opacity(0.45)
                        .child(span)
                }))
        });

        let mut scroll_inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(bars)
            .child(x_ticks);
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
            .gap(space::MD)
            .child(y_col)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("ci-trend-scroll")
                            .test_support()
                            .w_full()
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&self.scroll_handle)
                            .child(scroll_inner),
                    )
                    .children(hover_x_overlay),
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
            .min_w(px(864.0))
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
            let grid_w = (38.0 + self.week_cols as f32 * 32.0).max(864.0);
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
                    .px(space::SM)
                    .py(space::XS)
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(palette.flat_popover_shadows())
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

/// 会话上下文演进柱状图独立实体（悬停仅重绘本图表，长会话支持虚拟化与真实横滚）。
pub(super) struct EvolutionChartView {
    detail: Option<Arc<ContextInsightsSessionDto>>,
    data_version: u64,
    mode: EvoMode,
    max_tot: f64,
    max_pos_delta: u64,
    max_neg_delta: u64,
    y_ticks: [SharedString; 3],
    tick_idxs: Vec<usize>,
    hovered_idx: Option<usize>,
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
            y_ticks: [
                SharedString::from("0"),
                SharedString::from("0"),
                SharedString::from("0"),
            ],
            tick_idxs: Vec::new(),
            hovered_idx: None,
            scroll_handle: ScrollHandle::new(),
        }
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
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
            self.hovered_idx = None;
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
        self.y_ticks = if mode == EvoMode::Total {
            [
                SharedString::from(fmt_tokens(self.max_tot.round() as u64)),
                SharedString::from(fmt_tokens((self.max_tot / 2.0).round() as u64)),
                SharedString::from("0"),
            ]
        } else {
            [
                SharedString::from(if self.max_pos_delta > 0 {
                    format!("+{}", fmt_tokens(self.max_pos_delta))
                } else {
                    "0".to_owned()
                }),
                SharedString::from("0"),
                SharedString::from(if self.max_neg_delta > 0 {
                    format!("-{}", fmt_tokens(self.max_neg_delta))
                } else {
                    "0".to_owned()
                }),
            ]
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

        let e_leave = entity.clone();
        let mut bars_box = div()
            .id("ci-evo-bars-stage")
            .relative()
            .w_full()
            .h(px(145.0))
            .pt(px(24.0))
            .px(px(4.0))
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_end()
            .gap(px(bar_gap_px))
            .on_hover(move |active, _, cx| {
                if !*active {
                    e_leave.update(cx, |this, cx| {
                        if this.hovered_idx.is_some() {
                            this.hovered_idx = None;
                            cx.notify();
                        }
                    });
                }
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(84.5))
                    .h(px(1.0))
                    .bg(palette.border_strong)
                    .opacity(zero_line_op),
            );

        if virtualized && start_idx > 0 {
            bars_box = bars_box.child(
                div()
                    .w(px(start_idx as f32 * VIRTUAL_SLOT_PX))
                    .h(px(121.0))
                    .flex_shrink_0(),
            );
        }

        for (idx, step) in evo.iter().enumerate().take(end_idx).skip(start_idx) {
            let is_last = idx == evo_len - 1;
            let is_hov = self.hovered_idx == Some(idx);
            let dimmed = has_evo_hov && !is_hov;
            let col_op = if virtualized {
                if dimmed { 0.38_f32 } else { 1.0_f32 }
            } else {
                transition(
                    TransitionId::from(SharedString::from(format!("ci-evo-op-{idx}"))),
                    if dimmed { 0.38_f32 } else { 1.0_f32 },
                    Transition::new(motion::FAST).ease(motion::ease_out()),
                    window,
                    cx,
                )
                .clamp(0.38, 1.0)
            };

            let (target_top, target_h, bar_col, val_lbl, is_danger) = if !is_delta {
                let h = if step.tokens_after > 0 {
                    ((step.tokens_after as f64 / self.max_tot) * 116.0).max(4.0) as f32
                } else {
                    0.0
                };
                let col = if step.is_compaction {
                    palette.status_danger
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
                let h = ((step.delta_tokens.unsigned_abs() as f64 / denom) * 56.0).max(4.0) as f32;
                (
                    60.5,
                    h,
                    palette.status_danger,
                    fmt_delta_tokens(Some(step.delta_tokens)),
                    true,
                )
            } else if step.delta_tokens > 0 {
                let denom = self.max_pos_delta.max(1) as f64;
                let h = ((step.delta_tokens as f64 / denom) * 56.0).max(4.0) as f32;
                let col = if is_last || is_hov {
                    palette.accent_solid
                } else {
                    colors.bar[2]
                };
                (
                    60.5 - h,
                    h,
                    col,
                    fmt_delta_tokens(Some(step.delta_tokens)),
                    false,
                )
            } else {
                (60.5, 0.0, colors.bar[2], "0".to_owned(), false)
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
                    .clamp(0.0, 121.0),
                    transition(
                        TransitionId::from(SharedString::from(format!("ci-evo-h-{idx}"))),
                        target_h,
                        Transition::new(motion::NORMAL).ease(motion::ease_out()),
                        window,
                        cx,
                    )
                    .clamp(0.0, 121.0),
                )
            };
            let val_top = (anim_top - 22.0).max(-22.0);
            let e_hov = entity.clone();

            let mut bar_el = div()
                .w_full()
                .max_w(px(44.0))
                .h(px(motion::snap_device_px(anim_h, scale_factor)))
                .bg(bar_col);
            bar_el = if is_delta && step.delta_tokens < 0 {
                bar_el.rounded_b(px(2.0))
            } else {
                bar_el.rounded_t(px(2.0))
            };

            let mut slot = div()
                .id(SharedString::from(format!("ci-evo-bar-{idx}")))
                .relative()
                .h(px(121.0))
                .opacity(col_op)
                .on_hover(move |active, _, cx| {
                    if *active {
                        e_hov.update(cx, |this, cx| {
                            if this.hovered_idx != Some(idx) {
                                this.hovered_idx = Some(idx);
                                cx.notify();
                            }
                        });
                    }
                });
            slot = if virtualized {
                slot.w(px(VIRTUAL_SLOT_PX)).px(px(1.0)).flex_shrink_0()
            } else {
                slot.flex_1().min_w(px(4.0))
            };

            bars_box = bars_box.child(
                slot.children(is_hov.then(|| {
                    apply_scale(div(), scale::UI)
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(motion::snap_device_px(val_top, scale_factor)))
                        .flex()
                        .justify_center()
                        .whitespace_nowrap()
                        .font_features(tabular.clone())
                        .text_color(if is_danger {
                            palette.status_danger
                        } else {
                            palette.accent_ink
                        })
                        .child(SharedString::from(val_lbl))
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
                ),
            );
        }

        if virtualized && end_idx < evo_len {
            bars_box = bars_box.child(
                div()
                    .w(px((evo_len - end_idx) as f32 * VIRTUAL_SLOT_PX))
                    .h(px(121.0))
                    .flex_shrink_0(),
            );
        }

        let mut evo_x_ticks = div()
            .w_full()
            .px(px(4.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .justify_between()
            .font_features(tabular.clone())
            .opacity(if has_evo_hov { 0.0 } else { 1.0 });
        for &i in &self.tick_idxs {
            if let Some(st) = evo.get(i) {
                let lbl = format!(
                    "第 {} 轮",
                    if st.turn_number > 0 {
                        st.turn_number
                    } else {
                        st.step_index
                    }
                );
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
                        palette.status_danger
                    } else {
                        palette.text_muted
                    })
                    .child(SharedString::from(lbl)),
                );
            }
        }

        let hover_x_overlay = self.hovered_idx.and_then(|idx| evo.get(idx)).map(|st| {
            let d_txt = if st.delta_tokens == 0 {
                "0".to_owned()
            } else {
                fmt_delta_tokens(Some(st.delta_tokens))
            };
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .px(px(4.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_between()
                .font_features(tabular.clone())
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .text_color(if st.is_compaction {
                            palette.status_danger
                        } else {
                            palette.text_primary
                        })
                        .child(SharedString::from(format!(
                            "步 #{} · {} ({})",
                            st.step_index,
                            fmt_tokens(st.tokens_after),
                            d_txt
                        ))),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_muted)
                        .opacity(0.45)
                        .child(SharedString::from(format!("共 {evo_len} 步"))),
                )
        });

        let mut scroll_inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(bars_box)
            .child(evo_x_ticks);
        if let Some(mw) = evo_min_w {
            scroll_inner = scroll_inner.min_w(mw);
        }

        let y_evo = div()
            .w(px(48.0))
            .h(px(126.0))
            .mt(px(24.0))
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
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("ci-evo-scroll")
                            .test_support()
                            .w_full()
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&self.scroll_handle)
                            .child(scroll_inner),
                    )
                    .children(hover_x_overlay),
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
            seg_x_centers: Rc::new(RefCell::new(HashMap::new())),
            bar_origin_x: Rc::new(RefCell::new(0.0)),
            bar_width: Rc::new(RefCell::new(864.0)),
            scroll_handle: ScrollHandle::new(),
            on_hover_idx: Rc::new(on_hover_idx),
        }
    }

    pub(super) fn clear_hover(&mut self, cx: &mut Context<Self>) {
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
                    "#{} {} · {}{}",
                    seg.index,
                    seg.label,
                    if seg.estimated { "≈" } else { "" },
                    fmt_tokens(seg.tokens)
                );
                div()
                    .id("ci-dna-floating-tip")
                    .absolute()
                    .left(px(motion::snap_device_px(anim_x, scale_factor)))
                    .top(px(-30.0))
                    .px(space::SM)
                    .py(space::XS)
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(palette.flat_popover_shadows())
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
                        if !*active {
                            e_leave.update(cx, |this, cx| this.clear_hover(cx));
                        }
                    })
                    .on_scroll(move |_, _, cx| {
                        e_scr.update(cx, |this, cx| this.clear_hover(cx));
                    })
                    .child(dna_bar),
            )
            .children(tip_overlay)
    }
}

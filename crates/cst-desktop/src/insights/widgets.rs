use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, App, FocusHandle, Task, Window, relative};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, TransitionId, transition};
use gpui_kit::component::Icon;
use gpui_kit::{
    Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, div, px,
};

use super::format::{DEFAULT_LIST_FOLD_LIMIT, InsightsTopic};
use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::{DesktopTooltipExt as _, IconPressExt as _, PointerFlag};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, motion, radius, scale, space,
};

pub(super) type UiAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub(super) type HoverKeyAction = Rc<dyn Fn(Option<String>, &mut App)>;

const HOVER_BRIDGE_MS: u64 = 48;

pub(super) struct SegHoverBridge {
    generation: u64,
    leave_task: Option<Task<()>>,
    strip_hot: Option<String>,
    legend_hot: Option<String>,
}

pub(super) fn seg_hover_bridge(
    strip_id: &str,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Entity<SegHoverBridge> {
    window.use_keyed_state(
        SharedString::from(format!("ci-seg-bridge-{strip_id}")),
        cx,
        |_, _| SegHoverBridge {
            generation: 0,
            leave_task: None,
            strip_hot: None,
            legend_hot: None,
        },
    )
}

pub(super) fn handle_seg_legend_hover(
    bridge: &gpui::Entity<SegHoverBridge>,
    key: &str,
    active: bool,
    cx: &mut App,
    apply: impl FnOnce(Option<String>, &mut App),
) {
    let next = bridge.update(cx, |st, _| {
        if active {
            st.generation = st.generation.wrapping_add(1);
            st.leave_task = None;
            st.legend_hot = Some(key.to_owned());
            Some(Some(key.to_owned()))
        } else if st.legend_hot.as_deref() == Some(key) {
            st.legend_hot = None;
            Some(st.strip_hot.clone())
        } else {
            None
        }
    });
    if let Some(next_key) = next {
        apply(next_key, cx);
    }
}

/// 轻块分段切换按钮（`FsRN4 / iElXu` · 无双层底槽，`150ms ease_out` 颜色插值 + `120ms` 按压反馈）。
#[allow(clippy::too_many_arguments)]
pub(super) fn seg_opt_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    tight: bool,
    palette: &DesktopPalette,
    focus: &FocusHandle,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let key: SharedString = id.into();
    let lbl: SharedString = label.into();
    let handler: UiAction = Rc::new(on_click);
    let (hovered, hover_state) =
        PointerFlag::keyed(SharedString::from(format!("ci-seg-hov-{key}")), window, cx);
    let (pressed, press_state) = motion::icon_press_state(key.as_ref(), window, cx);
    let active_t = motion::animated_state_progress(format!("ci-seg-act-{key}"), active, window, cx);
    let hover_t =
        motion::animated_state_progress(format!("ci-seg-hv-{key}"), hovered && !active, window, cx);
    let press_t = motion::animated_press_progress(format!("ci-seg-pr-{key}"), pressed, window, cx);

    let rest_bg = motion::lerp_hsla(gpui::transparent_black(), palette.bg_item_hover, hover_t);
    let bg = motion::lerp_hsla(
        motion::lerp_hsla(rest_bg, palette.bg_surface, active_t),
        palette.bg_active_press,
        press_t * 0.45,
    );
    let border = motion::lerp_hsla(gpui::transparent_black(), palette.border_subtle, active_t);
    let rest_fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hover_t);
    let fg = motion::lerp_hsla(rest_fg, palette.text_primary, active_t);

    apply_scale(div(), if active { scale::UI_MEDIUM } else { scale::UI })
        .id(key.clone())
        .track_focus(focus)
        .test_support()
        .a11y_button(key, lbl.clone())
        .h(height::COMPACT)
        .px(if tight { px(7.0) } else { px(10.0) })
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .on_hover(move |h, w, cx| {
            if *h {
                PointerFlag::enter(&hover_state, w, cx);
            } else {
                PointerFlag::set(&hover_state, false, cx);
            }
        })
        .on_icon_press(press_state)
        .on_click(move |_, w, cx| handler(w, cx))
        .child(cjk_inline_label(lbl))
}

/// 展开全部 / 收起全部按钮（对齐 `storybook.html` `.ci-expand-all`）。
#[allow(clippy::too_many_arguments)]
pub(super) fn expand_all_btn(
    id: impl Into<SharedString>,
    all_open: bool,
    palette: &DesktopPalette,
    focus: &FocusHandle,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let key: SharedString = id.into();
    let handler: UiAction = Rc::new(on_click);
    let (hovered, hover_state) =
        PointerFlag::keyed(SharedString::from(format!("ci-exp-hov-{key}")), window, cx);
    let (pressed, press_state) = motion::icon_press_state(key.as_ref(), window, cx);
    let hover_t = motion::animated_state_progress(format!("ci-exp-hv-{key}"), hovered, window, cx);
    let bg = motion::lerp_hsla(gpui::transparent_black(), palette.bg_item_hover, hover_t);
    let fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hover_t);
    let ico_fg = motion::lerp_hsla(palette.text_muted, palette.text_primary, hover_t);

    let btn_label = if all_open {
        "收起全部"
    } else {
        "展开全部"
    };
    apply_scale(div(), scale::UI)
        .id(key.clone())
        .track_focus(focus)
        .test_support()
        .a11y_button(key.clone(), btn_label)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(radius::CONTROL)
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .gap(space::TIGHT)
        .on_hover(move |h, w, cx| {
            if *h {
                PointerFlag::enter(&hover_state, w, cx);
            } else {
                PointerFlag::set(&hover_state, false, cx);
            }
        })
        .on_icon_press(press_state)
        .on_click(move |_, w, cx| handler(w, cx))
        .child(motion::animated_icon_press(
            key,
            pressed,
            Icon::new(if all_open {
                IconName::ChevronsDownUp
            } else {
                IconName::ChevronsUpDown
            })
            .size(px(12.0))
            .text_color(ico_fg),
            window,
            cx,
        ))
        .child(cjk_inline_label(if all_open {
            "收起全部"
        } else {
            "展开全部"
        }))
}

/// 分段占比条（支持 4px/6px/8px/10px 高度、可选透明空段、悬浮提示与悬停双向联动 `150ms` 淡化）。
pub(super) struct SegStripPart {
    pub(super) key: Option<String>,
    pub(super) weight: f64,
    pub(super) color: Hsla,
    pub(super) tooltip: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn segmented_strip(
    strip_id: &str,
    height_px: Pixels,
    parts: &[SegStripPart],
    hot_key: Option<&str>,
    on_hover_key: Option<HoverKeyAction>,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    let total: f64 = parts
        .iter()
        .filter(|p| p.weight > 0.0)
        .map(|p| p.weight)
        .sum();
    let mut bar = div()
        .w_full()
        .h(height_px)
        .rounded(radius::FULL)
        .bg(palette.bg_surface)
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(2.0));
    if total <= 0.0 {
        return bar;
    }
    let bridge_state = on_hover_key
        .is_some()
        .then(|| seg_hover_bridge(strip_id, window, cx));
    for (idx, part) in parts.iter().enumerate() {
        if part.weight <= 0.0 {
            continue;
        }
        let frac = (part.weight / total).clamp(0.0, 1.0) as f32;
        let dimmed =
            hot_key.is_some() && part.key.as_deref().is_some() && part.key.as_deref() != hot_key;
        let op = transition(
            TransitionId::from(SharedString::from(format!("ci-seg-{strip_id}-{idx}"))),
            if dimmed { 0.35_f32 } else { 1.0_f32 },
            Transition::new(motion::FAST).ease(motion::ease_out()),
            window,
            cx,
        )
        .clamp(0.35, 1.0);
        let seg_el_id = SharedString::from(format!("ci-seg-el-{strip_id}-{idx}"));
        let mut seg = div()
            .id(seg_el_id.clone())
            .h_full()
            .w(relative(frac))
            .bg(part.color)
            .opacity(op);
        let hover_cb: Option<motion::TooltipHoverCallback> =
            match (part.key.clone(), on_hover_key.clone(), bridge_state.clone()) {
                (Some(k), Some(cb), Some(bridge)) => Some(Box::new(move |active, _, cx| {
                    if active {
                        let eff = bridge.update(cx, |st, _| {
                            st.generation = st.generation.wrapping_add(1);
                            st.leave_task = None;
                            st.strip_hot = Some(k.clone());
                            st.legend_hot.clone().or_else(|| st.strip_hot.clone())
                        });
                        cb(eff, cx);
                    } else {
                        let expected_gen = bridge.update(cx, |st, _| {
                            st.generation = st.generation.wrapping_add(1);
                            st.generation
                        });
                        let weak_bridge = bridge.downgrade();
                        let cb_clear = Rc::clone(&cb);
                        let task = cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(HOVER_BRIDGE_MS))
                                .await;
                            cx.update(|cx| {
                                if let Some(state) = weak_bridge.upgrade() {
                                    let next_key = state.update(cx, |st, _| {
                                        if st.generation == expected_gen {
                                            st.leave_task = None;
                                            st.strip_hot = None;
                                            Some(st.legend_hot.clone())
                                        } else {
                                            None
                                        }
                                    });
                                    if let Some(next_key) = next_key {
                                        cb_clear(next_key, cx);
                                    }
                                }
                            });
                        });
                        bridge.update(cx, |st, _| {
                            if st.generation == expected_gen {
                                st.leave_task = Some(task);
                            }
                        });
                    }
                })),
                _ => None,
            };
        if let Some(tip) = part.tooltip.clone() {
            seg = seg.desktop_tooltip_with_hover_cb(
                SharedString::from(format!("tooltip-{seg_el_id}")),
                SharedString::from(tip),
                false,
                None,
                hover_cb,
            );
        } else if let Some(cb) = hover_cb {
            seg = seg.on_hover(move |active, w, cx| cb(*active, w, cx));
        }
        bar = bar.child(seg);
    }
    bar
}

/// 动画化细长蓝色占比条（`196px` / `204px` / `88px` × `3px`，`240ms ease_out` 宽度过渡）。
pub(super) fn mini_ratio_bar(
    id: impl Into<SharedString>,
    track_width: Pixels,
    ratio: f32,
    fill_color: Hsla,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    let anim = motion::animated_progress_ratio(id, ratio.clamp(0.0, 1.0), window, cx);
    div()
        .w_full()
        .max_w(track_width)
        .h(px(3.0))
        .rounded(px(2.0))
        .bg(palette.bg_surface)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(anim))
                .rounded(px(2.0))
                .bg(fill_color),
        )
}

/// 悬停联动行平滑透明度（`150ms ease_out`，被其他项点亮时降至 `0.35`）。
pub(super) fn linked_row_opacity(
    id: impl Into<SharedString>,
    dimmed: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    transition(
        TransitionId::from(SharedString::from(format!("ci-lnk-{}", id.into()))),
        if dimmed { 0.35_f32 } else { 1.0_f32 },
        Transition::new(motion::FAST).ease(motion::ease_out()),
        window,
        cx,
    )
    .clamp(0.35, 1.0)
}

/// L 型导轨快关慢开折叠手风琴容器（对齐 `storybook.html` `.ci-acc-item` + `DESIGN.md` 无框细线流）：
/// - 左侧 `12px` 导轨列：旋转箭头（0° ↔ 90°）+ 展开时 `1px $border-strong` 竖向导轨线
/// - 右侧主行 + `animated_collapse_with_exit`（240ms 开 / 150ms 关）
/// - 底部 `div-x6` 缩进 `5.5px` 细线（末行通宽）：收起态悬停 `150ms` 过渡至 `$accent-solid`，绝不铺灰底！
#[allow(clippy::too_many_arguments)]
pub(super) fn accordion_rail_item(
    key: &str,
    can_expand: bool,
    is_open: bool,
    is_last: bool,
    strong_last_div: bool,
    hide_last_div: bool,
    chevron_top_pad: Pixels,
    palette: &DesktopPalette,
    on_toggle: Option<UiAction>,
    header: AnyElement,
    overlay_slot: Option<AnyElement>,
    body: Option<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let (hovered, hover_state) = motion::hairline_hover_state(format!("ci-acc-{key}"), window, cx);
    let rest_line = if is_open {
        palette.border_strong
    } else {
        palette.border_subtle
    };
    let line_color = if !is_open && can_expand {
        motion::hairline_hover_color(
            format!("ci-acc-ln-{key}"),
            hovered,
            rest_line,
            palette.accent_solid,
            window,
            cx,
        )
    } else if is_last && strong_last_div {
        palette.border_strong
    } else {
        rest_line
    };

    let rail_v_op = transition(
        TransitionId::from(SharedString::from(format!("ci-rail-v-{key}"))),
        if is_open && can_expand {
            1.0_f32
        } else {
            0.0_f32
        },
        Transition::new(if is_open {
            motion::NORMAL
        } else {
            motion::SURFACE_CLOSE
        })
        .ease(motion::ease_out()),
        window,
        cx,
    )
    .clamp(0.0, 1.0);

    let chev_color = motion::lerp_hsla(
        palette.text_muted,
        palette.text_primary,
        if is_open {
            1.0
        } else {
            motion::animated_state_progress(format!("ci-acc-ch-{key}"), hovered, window, cx)
        },
    );

    let mut rail_col = div()
        .id(SharedString::from(format!("ci-rail-{key}")))
        .w(px(12.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_start()
        .child(div().h(chevron_top_pad).flex_shrink_0());

    if can_expand {
        rail_col = rail_col
            .child(motion::animated_chevron(
                format!("ci-acc-{key}"),
                is_open,
                false,
                px(12.0),
                chev_color,
                window,
                cx,
            ))
            .child(
                div()
                    .w(px(1.0))
                    .ml(px(5.5))
                    .flex_1()
                    .bg(palette.border_strong)
                    .opacity(rail_v_op),
            );
        if let Some(tog) = on_toggle {
            rail_col = rail_col.on_click(move |_, w, cx| tog(w, cx));
        }
    } else {
        rail_col = rail_col.child(div().w(px(12.0)).h(px(12.0)));
    }

    let mut right_col = div()
        .relative()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(header);
    if let Some(ov) = overlay_slot {
        right_col = right_col.child(ov);
    }
    if let Some(b) = body {
        right_col = right_col.child(b);
    }

    let div_el = if is_last && hide_last_div {
        None
    } else if is_last {
        Some(div().w_full().h(px(1.0)).bg(line_color))
    } else {
        Some(
            div()
                .w_full()
                .pl(px(5.5))
                .child(div().w_full().h(px(1.0)).bg(line_color)),
        )
    };

    div()
        .id(SharedString::from(format!("ci-acc-wrap-{key}")))
        .w_full()
        .flex()
        .flex_col()
        .on_hover(move |h, w, cx| {
            if *h {
                PointerFlag::enter(&hover_state, w, cx);
            } else {
                PointerFlag::set(&hover_state, false, cx);
            }
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_stretch()
                .child(rail_col)
                .child(right_col),
        )
        .children(div_el)
}

/// 章节标题带 + `border_strong` 底线（会话明细「上下文 / 时间」板块）。
pub(super) fn chapter_head(title: &'static str, palette: &DesktopPalette) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(space::INLINE)
        .child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title),
        )
        .child(div().w_full().h(px(1.0)).bg(palette.border_strong))
}

/// 胶囊徽标（提供商、状态信号等，统一 `$font-ui` 400 字重）。
pub(super) fn badge_pill(
    text: impl Into<SharedString>,
    bg: Hsla,
    fg: Hsla,
    mono: Option<&SharedString>,
) -> gpui::Div {
    let mut el = apply_scale(div(), scale::UI)
        .px(px(6.0))
        .py(px(2.0))
        .rounded(radius::CONTROL)
        .bg(bg)
        .text_color(fg)
        .whitespace_nowrap()
        .flex_shrink_0();
    if let Some(m) = mono {
        el = el.font_family(m.clone());
    }
    el.child(text.into())
}

/// KPI 竖分隔线。
pub(super) fn kpi_vdiv(h: Pixels, palette: &DesktopPalette) -> gpui::Div {
    div()
        .w(px(1.0))
        .h(h)
        .bg(palette.border_subtle)
        .flex_shrink_0()
}

/// 长列表 20 项默认折叠展开/收起行（无框细线流，悬停底线/顶线变 `$accent-solid`）。
#[allow(clippy::too_many_arguments)]
pub(super) fn fold_toggle_row(
    id: impl Into<SharedString>,
    expanded: bool,
    total: usize,
    palette: &DesktopPalette,
    focus: &FocusHandle,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let key: SharedString = id.into();
    let handler: UiAction = Rc::new(on_click);
    let (hovered, hover_state) = motion::hairline_hover_state(format!("ci-fold-{key}"), window, cx);
    let hover_t = motion::hairline_hover_progress(format!("ci-fold-p-{key}"), hovered, window, cx);
    let line_col = motion::lerp_hsla(palette.border_subtle, palette.accent_solid, hover_t);
    let text_col = motion::lerp_hsla(palette.text_secondary, palette.accent_ink, hover_t);
    let remain = total.saturating_sub(DEFAULT_LIST_FOLD_LIMIT);
    let label = if expanded {
        format!("收起至前 {DEFAULT_LIST_FOLD_LIMIT} 条")
    } else {
        format!("展开其余 {remain} 条（共 {total} 条）")
    };

    apply_scale(div(), scale::UI)
        .id(key.clone())
        .track_focus(focus)
        .test_support()
        .a11y_button(key, label.clone())
        .w_full()
        .h(px(36.0))
        .border_t_1()
        .border_color(line_col)
        .text_color(text_col)
        .font_features(motion::tabular_nums_features())
        .flex()
        .items_center()
        .justify_center()
        .gap(space::TIGHT)
        .on_hover(move |h, w, cx| {
            if *h {
                PointerFlag::enter(&hover_state, w, cx);
            } else {
                PointerFlag::set(&hover_state, false, cx);
            }
        })
        .on_click(move |_, w, cx| handler(w, cx))
        .child(cjk_inline_label(label))
}

const STAGGER_DELAYS_MS: [u64; 6] = [0, 35, 65, 90, 115, 135];
const STAGGER_ITEM_MS: f32 = 240.0;
const STAGGER_REDUCE_MS: f32 = 160.0;

/// 为数据就绪后的主区板块附加非均匀错峰入场动效（`0 / 35 / 65 / 90 / 115 / 135ms`，
/// `240ms ease_out`，`translateY(8px) → 0` + `opacity 0.01 → 1.0`；减少动态下仅 160ms 轻量淡入）。
pub(super) fn stagger_band(
    el: impl IntoElement,
    band_idx: usize,
    started_at: Option<Instant>,
    window: &mut Window,
    cx: &App,
) -> gpui::Div {
    let Some(start) = started_at else {
        return div().w_full().child(el);
    };
    let reduce = cx.reduce_motion();
    let elapsed_ms = cx
        .background_executor()
        .now()
        .saturating_duration_since(start)
        .as_secs_f32()
        * 1000.0;
    if reduce {
        let t = (elapsed_ms / STAGGER_REDUCE_MS).clamp(0.0, 1.0);
        if t < 1.0 && window.is_window_active() && window.is_visible() {
            window.request_animation_frame();
        }
        let op = 0.01 + 0.99 * motion::ease_out()(t);
        return div().w_full().opacity(op).child(el);
    }
    let delay = STAGGER_DELAYS_MS[band_idx.min(STAGGER_DELAYS_MS.len() - 1)] as f32;
    let total_end = delay + STAGGER_ITEM_MS;
    if elapsed_ms < total_end && window.is_window_active() && window.is_visible() {
        window.request_animation_frame();
    }
    let raw_t = ((elapsed_ms - delay) / STAGGER_ITEM_MS).clamp(0.0, 1.0);
    let eased = motion::ease_out()(raw_t);
    let op = 0.01 + 0.99 * eased;
    let dy = motion::snap_device_px(8.0 * (1.0 - eased), window.scale_factor());
    div().relative().top(px(dy)).opacity(op).w_full().child(el)
}

/// 切日加载无框骨架块（1200ms 线性呼吸脉冲，减少动态或窗口失焦时保持静态 0 FPS）。
fn skel_box(
    w: Option<Pixels>,
    h: Pixels,
    full_radius: bool,
    pulse_t: f32,
    palette: &DesktopPalette,
) -> gpui::Div {
    let bg = motion::lerp_hsla(palette.bg_surface, palette.bg_item_hover, pulse_t);
    let mut d = div()
        .h(h)
        .rounded(if full_radius {
            radius::FULL
        } else {
            radius::CONTROL
        })
        .bg(bg);
    if let Some(width) = w {
        d = d.w(width);
    } else {
        d = d.w_full();
    }
    d
}

/// 816px 对应几何的切日过渡骨架加载态（对齐 `storybook.html` `.ci-skel-view`）。
pub(super) fn render_insights_skeleton(
    topic: InsightsTopic,
    started_at: Instant,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let reduce = cx.reduce_motion();
    let should_anim = !reduce && window.is_window_active() && window.is_visible();
    let pulse_t = if should_anim {
        let elapsed_ms = cx
            .background_executor()
            .now()
            .saturating_duration_since(started_at)
            .as_millis() as f32;
        let phase = (elapsed_ms % 1200.0) / 1200.0;
        window.request_animation_frame();
        // 平滑三角呼吸波 0 -> 0.65 -> 0（避免硬跳）
        let tri = 1.0 - (2.0 * phase - 1.0).abs();
        tri * 0.65
    } else {
        0.0
    };

    let fade_op = {
        let elapsed = cx
            .background_executor()
            .now()
            .saturating_duration_since(started_at)
            .as_secs_f32()
            * 1000.0;
        if reduce {
            1.0
        } else {
            let t = (elapsed / 120.0).clamp(0.0, 1.0);
            if t < 1.0 && window.is_window_active() && window.is_visible() {
                window.request_animation_frame();
            }
            0.01 + 0.99 * motion::ease_out()(t)
        }
    };

    let mut root = div()
        .id("insights-loading-skeleton")
        .test_support()
        .w_full()
        .opacity(fade_op)
        .flex()
        .flex_col()
        .gap(px(40.0));

    match topic {
        InsightsTopic::Overview => {
            // 4-col KPI skeleton
            let mut kpi_row = div().w_full().flex().items_start();
            for i in 0..4 {
                if i > 0 {
                    kpi_row = kpi_row.child(kpi_vdiv(px(58.0), palette));
                }
                let mut cell = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(skel_box(Some(px(72.0)), px(14.0), false, pulse_t, palette))
                    .child(skel_box(Some(px(96.0)), px(30.0), false, pulse_t, palette));
                cell = if i == 0 {
                    cell.pr(px(18.0))
                } else if i == 3 {
                    cell.pl(px(22.0))
                } else {
                    cell.pl(px(22.0)).pr(px(18.0))
                };
                kpi_row = kpi_row.child(cell);
            }
            // Daily bars skeleton
            let bar_hs = [
                24.0, 36.0, 28.0, 50.0, 42.0, 20.0, 34.0, 30.0, 52.0, 82.0, 44.0, 96.0, 64.0, 112.0,
            ];
            let mut bars = div()
                .w_full()
                .h(px(139.0))
                .pl(px(52.0))
                .pr(px(6.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_end()
                .gap(px(12.0));
            for h in bar_hs {
                bars = bars.child(
                    div().flex_1().min_w_0().flex().justify_center().child(
                        skel_box(None, px(h), false, pulse_t, palette)
                            .max_w(px(32.0))
                            .rounded_t(px(3.0)),
                    ),
                );
            }
            let trend = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(space::SECTION)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(skel_box(Some(px(92.0)), px(24.0), false, pulse_t, palette))
                        .child(skel_box(Some(px(148.0)), px(28.0), false, pulse_t, palette)),
                )
                .child(bars);

            let mut mod_list = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(skel_box(Some(px(112.0)), px(24.0), false, pulse_t, palette))
                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle));
            for _ in 0..4 {
                mod_list = mod_list.child(
                    div()
                        .h(px(42.0))
                        .w_full()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(skel_box(Some(px(220.0)), px(16.0), false, pulse_t, palette))
                        .child(skel_box(Some(px(320.0)), px(14.0), false, pulse_t, palette)),
                );
            }
            root = root.child(kpi_row).child(trend).child(mod_list);
        }
        InsightsTopic::Composition => {
            let make_col = || {
                let mut col = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    .child(skel_box(Some(px(112.0)), px(22.0), false, pulse_t, palette))
                    .child(skel_box(None, px(8.0), true, pulse_t, palette));
                for _ in 0..5 {
                    col = col.child(
                        div()
                            .h(px(28.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(skel_box(Some(px(96.0)), px(14.0), false, pulse_t, palette))
                            .child(skel_box(Some(px(120.0)), px(14.0), false, pulse_t, palette)),
                    );
                }
                col
            };
            let dual = div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(36.0))
                .child(make_col())
                .child(make_col());
            let mut tbl = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(skel_box(Some(px(140.0)), px(22.0), false, pulse_t, palette))
                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle));
            for _ in 0..5 {
                tbl = tbl.child(
                    div()
                        .h(px(38.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(skel_box(Some(px(196.0)), px(16.0), false, pulse_t, palette))
                        .child(skel_box(Some(px(320.0)), px(14.0), false, pulse_t, palette)),
                );
            }
            root = root.child(dual).child(tbl);
        }
        InsightsTopic::Session => {
            let mut kpi5 = div().w_full().pt(px(10.0)).flex().items_start();
            for i in 0..5 {
                if i > 0 {
                    kpi5 = kpi5.child(kpi_vdiv(px(44.0), palette));
                }
                let mut c = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(skel_box(Some(px(64.0)), px(14.0), false, pulse_t, palette))
                    .child(skel_box(Some(px(76.0)), px(24.0), false, pulse_t, palette));
                c = if i == 0 {
                    c.pr(px(14.0))
                } else if i == 4 {
                    c.pl(px(18.0))
                } else {
                    c.pl(px(18.0)).pr(px(14.0))
                };
                kpi5 = kpi5.child(c);
            }
            let head = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .child(skel_box(Some(px(180.0)), px(32.0), false, pulse_t, palette))
                .child(skel_box(None, px(10.0), true, pulse_t, palette))
                .child(kpi5);
            let evo_hs = [
                28.0, 44.0, 36.0, 64.0, 52.0, 78.0, 66.0, 92.0, 42.0, 58.0, 72.0, 86.0,
            ];
            let mut evo = div()
                .w_full()
                .h(px(124.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_end()
                .gap(px(8.0));
            for h in evo_hs {
                evo = evo.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(skel_box(None, px(h), false, pulse_t, palette).rounded_t(px(3.0))),
                );
            }
            root = root.child(head).child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    .child(skel_box(Some(px(120.0)), px(22.0), false, pulse_t, palette))
                    .child(evo),
            );
        }
    }
    root
}

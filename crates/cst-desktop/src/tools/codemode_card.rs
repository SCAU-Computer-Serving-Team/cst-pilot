use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use cst_client::tool_presenter::{CodemodeNestedCallView, SpecialStatus};
use gpui::{
    ClipboardItem, HighlightStyle, Image, ImageSource, ObjectFit, StyledImage as _, StyledText,
    img, linear_color_stop, linear_gradient,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, TransitionId, transition};
use gpui_kit::component::{ElementExt as _, Icon};
use gpui_kit::{
    App, Context, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::{DesktopTooltipExt as _, IconPressExt as _};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, motion, radius, scale, space,
};
use crate::tools::{render_selectable_tool_notice_line, selectable_tool_text};
use crate::workbench::markdown_view::highlight_code_block;

pub type ToggleNestedFn = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type StepCodemodePageFn = Rc<dyn Fn(isize, &mut Window, &mut App)>;
pub type OpenCodemodeImageFn = Rc<dyn Fn(SharedString, Arc<Image>, &mut Window, &mut App)>;

pub struct CodemodeCardProps<'a> {
    pub group_key: &'a str,
    pub call_id: &'a str,
    pub status: SpecialStatus,
    pub title: &'a str,
    pub summary: &'a str,
    pub raw: &'a str,
    pub code: &'a str,
    pub line_count: usize,
    pub calls: &'a [CodemodeNestedCallView],
    pub errors: &'a [String],
    pub elapsed_ms: Option<u64>,
    pub streaming_code: bool,
    pub images: &'a [Option<Arc<Image>>],
    pub script_index: usize,
    pub script_total: usize,
    pub source_expanded: bool,
    pub expanded_nested: &'a BTreeSet<(String, String)>,
    pub running_light_allowed: bool,
    pub slide_opacity: f32,
    pub slide_dx: Pixels,
}

#[derive(Default)]
struct CodeViewportMeasure {
    natural_height: f32,
}

#[derive(Default)]
struct StreamLineRevealState {
    seen_lines: usize,
    line_started_at: Vec<Option<Instant>>,
}

fn format_elapsed_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", (ms as f64) / 1000.0)
    }
}

type HighlightedLine<'a> = (&'a str, Vec<(Range<usize>, HighlightStyle)>);

/// Projects full-document syntax highlight byte spans onto individual lines so multiline comments
/// and template literals retain exact 3-tone coloring while newly streamed lines fade in cleanly.
fn slice_line_highlights<'a>(
    code: &'a str,
    highlights: &[(Range<usize>, HighlightStyle)],
) -> Vec<HighlightedLine<'a>> {
    let mut lines = Vec::new();
    let bytes = code.as_bytes();
    let mut line_start = 0usize;
    let mut hl_cursor = 0usize;

    let mut push_line = |start: usize, end: usize| {
        let mut text_end = end;
        if text_end > start && bytes[text_end - 1] == b'\r' {
            text_end -= 1;
        }
        while hl_cursor < highlights.len() && highlights[hl_cursor].0.end <= start {
            hl_cursor += 1;
        }
        let mut line_hls = Vec::new();
        let mut idx = hl_cursor;
        while idx < highlights.len() {
            let (ref range, style) = highlights[idx];
            if range.start >= text_end {
                break;
            }
            let clamped_start = range.start.max(start);
            let clamped_end = range.end.min(text_end);
            if clamped_start < clamped_end {
                line_hls.push(((clamped_start - start)..(clamped_end - start), style));
            }
            idx += 1;
        }
        lines.push((&code[start..text_end], line_hls));
    };

    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            push_line(line_start, i);
            line_start = i + 1;
        }
    }
    push_line(line_start, bytes.len());
    lines
}

/// Renders a `24×24` copy icon button with `150ms` hover tint, `120ms` press feedback,
/// `tooltipGroup` hover hint, and dual-layer spring `Copy <-> Check` icon crossfade (`iconSwap`).
#[allow(clippy::too_many_arguments)]
fn render_cm_copy_button<V: 'static>(
    copy_id: SharedString,
    a11y_label: impl Into<SharedString>,
    copied: bool,
    with_surface_frame: bool,
    icon_size: Pixels,
    text_to_copy: String,
    palette: &DesktopPalette,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let label: SharedString = a11y_label.into();
    let tooltip_text: SharedString = if copied {
        SharedString::from("已复制")
    } else {
        label.clone()
    };
    let (pressed, press_state) = motion::icon_press_state(copy_id.as_ref(), window, cx);
    let (hovered, hover_state) = motion::PointerFlag::keyed(
        gpui_kit::ElementId::Name(SharedString::from(format!("hover-{copy_id}"))),
        window,
        cx,
    );
    let hover_t = motion::animated_state_progress(copy_id.clone(), hovered, window, cx);
    let press_t = motion::animated_press_progress(copy_id.clone(), pressed, window, cx);
    let base_bg = if with_surface_frame {
        palette.bg_surface
    } else {
        gpui_kit::transparent_black()
    };
    let bg = motion::lerp_hsla(
        motion::lerp_hsla(base_bg, palette.bg_item_hover, hover_t),
        palette.bg_active_press,
        press_t,
    );
    let idle_fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hover_t);
    let icon_el = motion::animated_icon_swap(
        copy_id.clone(),
        copied,
        IconName::Copy,
        IconName::Check,
        icon_size,
        idle_fg,
        palette.status_success,
        window,
        cx,
    );
    let cid_click = copy_id.clone();
    let mut btn = div()
        .id(copy_id.clone())
        .test_support()
        .a11y_button(copy_id.clone(), label)
        .desktop_tooltip_with_hover(
            SharedString::from(format!("tooltip-{copy_id}")),
            tooltip_text,
            false,
            Some(hover_state),
        )
        .w(height::INLINE)
        .h(height::INLINE)
        .flex_shrink_0()
        .rounded(radius::CONTROL)
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .on_icon_press(press_state)
        .on_click(cx.listener(move |view, _, w, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text_to_copy.clone()));
            on_mark_copied(view, cid_click.clone(), w, cx);
        }))
        .child(icon_el);

    if with_surface_frame {
        btn = btn.border_1().border_color(palette.border_subtle);
    }
    btn.into_any_element()
}

/// Renders a `24×24` pager icon button (`←` / `→`) with `150ms` hover, `120ms` press scale & tint,
/// and `tooltipGroup` tooltip, using the native arrow cursor per `DESIGN.md`.
#[allow(clippy::too_many_arguments)]
fn render_cm_pager_button(
    btn_id: SharedString,
    label: &'static str,
    icon_name: IconName,
    enabled: bool,
    palette: &DesktopPalette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    if !enabled {
        return div()
            .id(btn_id.clone())
            .test_support()
            .a11y_button(btn_id, label)
            .w(height::INLINE)
            .h(height::INLINE)
            .rounded(radius::CONTROL)
            .opacity(0.4)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(icon_name)
                    .size(px(14.0))
                    .text_color(palette.text_muted),
            )
            .into_any_element();
    }

    let (pressed, press_state) = motion::icon_press_state(btn_id.as_ref(), window, cx);
    let (hovered, hover_state) = motion::PointerFlag::keyed(
        gpui_kit::ElementId::Name(SharedString::from(format!("hover-{btn_id}"))),
        window,
        cx,
    );
    let hover_t = motion::animated_state_progress(btn_id.clone(), hovered, window, cx);
    let press_t = motion::animated_press_progress(btn_id.clone(), pressed, window, cx);
    let bg = motion::lerp_hsla(
        motion::lerp_hsla(
            gpui_kit::transparent_black(),
            palette.bg_item_hover,
            hover_t,
        ),
        palette.bg_active_press,
        press_t,
    );
    let fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hover_t);
    let icon = motion::animated_icon_press(
        btn_id.clone(),
        pressed,
        Icon::new(icon_name).size(px(14.0)).text_color(fg),
        window,
        cx,
    );

    div()
        .id(btn_id.clone())
        .test_support()
        .a11y_button(btn_id.clone(), label)
        .desktop_tooltip_with_hover(
            SharedString::from(format!("tooltip-{btn_id}")),
            label.into(),
            false,
            Some(hover_state),
        )
        .w(height::INLINE)
        .h(height::INLINE)
        .rounded(radius::CONTROL)
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .on_icon_press(press_state)
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            on_click(w, cx);
        })
        .child(icon)
        .into_any_element()
}

/// Renders a `208×96` image thumbnail with `150ms` hover border interpolation and Lightbox click.
#[allow(clippy::too_many_arguments)]
fn render_cm_image_thumb(
    thumb_id: SharedString,
    img_idx: usize,
    img_arc: Arc<Image>,
    interactive: bool,
    palette: &DesktopPalette,
    on_open_image: &OpenCodemodeImageFn,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let base = div()
        .w(px(208.0))
        .h(px(96.0))
        .rounded(radius::CONTROL)
        .border_1()
        .bg(palette.bg_surface)
        .overflow_hidden()
        .child(
            img(ImageSource::Image(Arc::clone(&img_arc)))
                .size_full()
                .rounded(radius::CONTROL)
                .object_fit(ObjectFit::Cover),
        );

    if !interactive {
        return base.border_color(palette.border_subtle).into_any_element();
    }

    let (hovered, hover_state) = motion::PointerFlag::keyed(
        gpui_kit::ElementId::Name(SharedString::from(format!("hover-{thumb_id}"))),
        window,
        cx,
    );
    let hover_t = motion::animated_state_progress(thumb_id.clone(), hovered, window, cx);
    let border_col = motion::lerp_hsla(palette.border_subtle, palette.border_strong, hover_t);
    let open_cb = on_open_image.clone();
    let title_open = SharedString::from(format!("脚本附图 {}", img_idx + 1));

    base.id(thumb_id.clone())
        .test_support()
        .a11y_button(thumb_id, format!("预览脚本附图 {}", img_idx + 1))
        .border_color(border_col)
        .on_hover(move |active, w, cx| {
            if *active {
                motion::PointerFlag::enter(&hover_state, w, cx);
            } else {
                motion::PointerFlag::set(&hover_state, false, cx);
            }
        })
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            open_cb(title_open.clone(), Arc::clone(&img_arc), w, cx);
        })
        .into_any_element()
}

/// Renders the standalone `codemode` sandbox special card (`cst-pilot-desktop.pen` `UEf7g` &
/// `storybook.html` `@story:codemode-card`): unified full-width `$bg-special` card with upper
/// feathered streaming JS viewport, lower backend-parsed nested tool rows (click to expand with
/// `2px` guide rail + optional `208×96` lightbox thumbnails), and bottom same-turn pager.
#[allow(clippy::too_many_arguments)]
pub fn render_codemode_card<V: 'static>(
    props: CodemodeCardProps<'_>,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle_source: crate::tools::ToggleDetailsFn,
    on_toggle_nested: ToggleNestedFn,
    on_step_page: StepCodemodePageFn,
    on_open_image: OpenCodemodeImageFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let (status_icon, status_color, default_summary) = match props.status {
        SpecialStatus::Pending => (IconName::LoaderCircle, palette.accent_ink, "生成中"),
        SpecialStatus::Running => (IconName::LoaderCircle, palette.accent_ink, "运行中"),
        SpecialStatus::Degraded => (IconName::CircleAlert, palette.status_warning, "部分失败"),
        SpecialStatus::Error => (IconName::CircleX, palette.status_danger, "执行失败"),
        SpecialStatus::Interrupted | SpecialStatus::Cancelled => {
            (IconName::Clock3, palette.text_secondary, "已中止")
        }
        _ => (IconName::CircleCheck, palette.status_success, "已完成"),
    };
    let status_text = if props.summary.trim().is_empty() {
        default_summary
    } else {
        props.summary
    };
    let card_title = if props.title.trim().is_empty() {
        "脚本沙箱"
    } else {
        props.title
    };
    let is_active = matches!(
        props.status,
        SpecialStatus::Running | SpecialStatus::Pending
    );
    let reduce_motion = cx.reduce_motion();
    let now = cx.background_executor().now();
    let scale_factor = window.scale_factor();

    let stable_started_at = *window
        .use_keyed_state(
            SharedString::from(format!("codemode-start-{}", props.call_id)),
            cx,
            |_, cx| cx.background_executor().now(),
        )
        .read(cx);

    let mut page_body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(space::SECTION)
        // 1. `28px` Header (`UEf7g`): `18px` CodeXml + title | right status icon + RunningLight label
        .child(
            div()
                .h(height::COMPACT)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .min_w_0()
                        .child(
                            Icon::new(IconName::CodeXml)
                                .size(px(18.0))
                                .text_color(palette.text_primary),
                        )
                        .child(
                            apply_scale(div(), scale::BODY_MEDIUM)
                                .truncate()
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label(card_title)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::TIGHT)
                        .flex_shrink_0()
                        .child(if status_icon == IconName::LoaderCircle {
                            motion::animated_spinner(
                                format!("codemode-spin-{}", props.call_id),
                                px(12.0),
                                status_color,
                                props.running_light_allowed,
                                window,
                                cx,
                            )
                        } else {
                            Icon::new(status_icon)
                                .size(px(12.0))
                                .text_color(status_color)
                                .into_any_element()
                        })
                        .child(motion::animated_status_label(
                            format!("codemode-status-{}", props.call_id),
                            status_text,
                            is_active && props.running_light_allowed,
                            stable_started_at,
                            if is_active {
                                palette.accent_ink
                            } else {
                                palette.text_secondary
                            },
                            palette.text_primary,
                            scale::CAPTION,
                            window,
                            cx,
                        )),
                ),
        );

    // 2. Upper band · Streaming JS code viewport (`$bg-surface`, 3-tone JS highlight, smooth height
    //    `240ms` open / `150ms` close, top/bottom linear feather opacity transition, streaming tail follow)
    let display_code = if !props.code.is_empty() {
        props.code
    } else if props.streaming_code {
        "// 正在生成脚本…"
    } else {
        ""
    };
    if !display_code.is_empty() {
        let collapsed_h = ((props.line_count.max(1) as f32) * 21.0 + 16.0).clamp(48.0, 168.0);
        let highlights = highlight_code_block(display_code, Some("javascript"), palette);

        let code_element = if props.streaming_code && !reduce_motion {
            let line_items = slice_line_highlights(display_code, &highlights);
            let reveal_state = window.use_keyed_state(
                SharedString::from(format!("cm-stream-lines-{}", props.call_id)),
                cx,
                |_, _| StreamLineRevealState::default(),
            );
            let line_alphas: Vec<f32> = reveal_state.update(cx, |st, _| {
                if line_items.len() > st.seen_lines {
                    let is_initial = st.seen_lines == 0;
                    for _ in st.seen_lines..line_items.len() {
                        st.line_started_at
                            .push(if is_initial { None } else { Some(now) });
                    }
                    st.seen_lines = line_items.len();
                } else if line_items.len() < st.seen_lines {
                    st.line_started_at.truncate(line_items.len());
                    st.seen_lines = line_items.len();
                }
                let mut needs_frame = false;
                let alphas = st
                    .line_started_at
                    .iter_mut()
                    .map(|slot| {
                        let Some(started) = *slot else {
                            return 1.0_f32;
                        };
                        let elapsed = now.saturating_duration_since(started);
                        if elapsed >= motion::NORMAL {
                            *slot = None;
                            1.0
                        } else {
                            needs_frame = true;
                            let raw = (elapsed.as_secs_f32() / motion::NORMAL.as_secs_f32())
                                .clamp(0.0, 1.0);
                            0.01 + 0.99 * motion::ease_out()(raw)
                        }
                    })
                    .collect();
                if needs_frame {
                    window.request_animation_frame();
                }
                alphas
            });

            let mut lines_col = div()
                .w_full()
                .flex()
                .flex_col()
                .font_family(mono_family.clone())
                .text_size(px(13.0))
                .line_height(px(21.0))
                .text_color(palette.text_primary);
            for ((line_str, line_hls), alpha) in line_items.into_iter().zip(line_alphas) {
                let mut line_div = div().w_full().min_h(px(21.0));
                if alpha < 0.999 {
                    line_div = line_div.opacity(alpha);
                }
                if line_str.is_empty() {
                    line_div = line_div.child(" ");
                } else if line_hls.is_empty() {
                    line_div = line_div.child(SharedString::from(line_str.to_owned()));
                } else {
                    line_div = line_div.child(
                        StyledText::new(SharedString::from(line_str.to_owned()))
                            .with_highlights(line_hls),
                    );
                }
                lines_col = lines_col.child(line_div);
            }
            lines_col.into_any_element()
        } else if highlights.is_empty() {
            div()
                .font_family(mono_family.clone())
                .text_size(px(13.0))
                .line_height(px(21.0))
                .text_color(palette.text_primary)
                .child(SharedString::from(display_code.to_owned()))
                .into_any_element()
        } else {
            div()
                .font_family(mono_family.clone())
                .text_size(px(13.0))
                .line_height(px(21.0))
                .text_color(palette.text_primary)
                .child(
                    StyledText::new(SharedString::from(display_code.to_owned()))
                        .with_highlights(highlights),
                )
                .into_any_element()
        };

        let vp_measure = window.use_keyed_state(
            SharedString::from(format!("cm-vp-measure-{}", props.call_id)),
            cx,
            |_, _| CodeViewportMeasure::default(),
        );
        let measured_h = vp_measure.read(cx).natural_height;
        let est_full_h = (props.line_count.max(1) as f32) * 21.0 + 16.0;
        let natural_h = if measured_h > 1.0 {
            measured_h
        } else {
            est_full_h
        };
        let show_feather =
            !props.source_expanded && (natural_h > collapsed_h + 2.0 || props.streaming_code);
        let target_vp_h = if props.source_expanded {
            natural_h.clamp(collapsed_h, 460.0)
        } else {
            collapsed_h.min(natural_h.max(48.0))
        };
        let vp_dur = if props.source_expanded || props.streaming_code {
            motion::NORMAL
        } else {
            motion::SURFACE_CLOSE
        };
        let cur_vp_h = transition(
            TransitionId::from(SharedString::from(format!("cm-vp-h-{}", props.group_key))),
            target_vp_h,
            Transition::new(vp_dur).ease(motion::ease_out()),
            window,
            cx,
        )
        .clamp(48.0, 460.0);
        let vp_settled = (cur_vp_h - target_vp_h).abs() <= 0.6;

        let feather_alpha = transition(
            TransitionId::from(SharedString::from(format!("cm-feather-{}", props.call_id))),
            if show_feather { 1.0_f32 } else { 0.0_f32 },
            Transition::new(motion::FAST).ease(motion::ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);

        let copy_vis = motion::surface_presence(
            SharedString::from(format!("cm-src-copy-vis-{}", props.call_id)),
            props.source_expanded && !props.code.is_empty(),
            motion::FAST,
            window,
            cx,
        );

        let anchor_bottom =
            props.streaming_code && !props.source_expanded && natural_h > cur_vp_h + 1.0;

        let measure_handle = vp_measure.clone();
        let measured_inner = div()
            .w_full()
            .flex_shrink_0()
            .px(px(14.0))
            .py(space::INLINE)
            .on_prepaint(move |bounds, window, cx| {
                let h = f32::from(bounds.size.height);
                if (measure_handle.read(cx).natural_height - h).abs() > 0.5 {
                    measure_handle.update(cx, |m, _| m.natural_height = h);
                    window.request_animation_frame();
                }
            })
            .child(code_element);

        let mut viewport = div()
            .id(SharedString::from(format!(
                "codemode-code-vp-{}",
                props.call_id
            )))
            .relative()
            .w_full()
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_surface)
            .flex()
            .flex_col();

        let vp_scrollable = props.source_expanded && vp_settled;
        let (vp_scroll, vp_smooth) = crate::theme::smooth_scroll::keyed_smooth_scroll_pair(
            format!("codemode-code-vp-{}", props.call_id),
            window,
            cx,
        );
        if vp_scrollable {
            viewport = viewport
                .max_h(px(460.0))
                .overflow_y_scroll()
                .track_scroll(&vp_scroll);
        } else {
            viewport = viewport.h(px(cur_vp_h)).overflow_hidden();
            if anchor_bottom {
                viewport = viewport.justify_end();
            }
        }

        viewport = viewport.child(measured_inner);

        if copy_vis > 0.005 && !props.code.is_empty() {
            let copy_id = SharedString::from(format!("codemode-src-copy-{}", props.call_id));
            let copied = is_copied_fn(copy_id.as_ref());
            let mut copy_wrap = div()
                .absolute()
                .top(space::INLINE)
                .right(space::INLINE)
                .opacity(0.01 + 0.99 * copy_vis);
            if props.source_expanded {
                copy_wrap = copy_wrap.child(render_cm_copy_button(
                    copy_id,
                    "复制脚本源码",
                    copied,
                    true,
                    px(14.0),
                    props.code.to_owned(),
                    palette,
                    on_mark_copied.clone(),
                    window,
                    cx,
                ));
            } else {
                copy_wrap = copy_wrap.child(
                    div()
                        .w(height::INLINE)
                        .h(height::INLINE)
                        .rounded(radius::CONTROL)
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Copy)
                                .size(px(14.0))
                                .text_color(palette.text_secondary),
                        ),
                );
            }
            viewport = viewport.child(copy_wrap);
        }

        if feather_alpha > 0.005 {
            let mut edge_solid = palette.bg_surface;
            edge_solid.a *= feather_alpha;
            let mut transparent = palette.bg_surface;
            transparent.a = 0.0;
            viewport =
                viewport
                    .child(div().absolute().top_0().left_0().right_0().h(px(28.0)).bg(
                        linear_gradient(
                            180.0,
                            linear_color_stop(edge_solid, 0.0),
                            linear_color_stop(transparent, 1.0),
                        ),
                    ))
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(28.0))
                            .bg(linear_gradient(
                                0.0,
                                linear_color_stop(edge_solid, 0.0),
                                linear_color_stop(transparent, 1.0),
                            )),
                    );
        }

        page_body = page_body.child(if vp_scrollable {
            crate::theme::smooth_scroll::smooth_wheel_scroll(
                &vp_scroll,
                &vp_smooth,
                cx.reduce_motion(),
                viewport,
            )
            .into_any_element()
        } else {
            viewport.into_any_element()
        });
    }

    // 3. Lower band · Backend-parsed real nested tool rows (zero inline error when collapsed;
    //    `150ms` hover + `120ms` press + `240ms` chevron rotation + `240ms/150ms` interruptible
    //    collapse with `2px` guide rail + one-shot live row entrance)
    let mut claimed_images: HashSet<usize> = HashSet::new();
    if !props.calls.is_empty() {
        let mut call_list = div().w_full().flex().flex_col().gap(space::TIGHT);
        for item in props.calls {
            for &img_idx in &item.image_indices {
                claimed_images.insert(img_idx);
            }
            let is_row_running = item.status == "running";
            let can_expand = !is_row_running;
            let is_open = can_expand
                && props
                    .expanded_nested
                    .contains(&(props.call_id.to_owned(), item.id.clone()));
            let nested_id_for_click = item.id.clone();
            let on_toggle_row = on_toggle_nested.clone();

            let icon_el: gpui_kit::AnyElement = match item.status.as_str() {
                "running" => motion::animated_spinner(
                    format!("cm-nest-spin-{}-{}", props.call_id, item.id),
                    px(14.0),
                    palette.accent_ink,
                    props.running_light_allowed,
                    window,
                    cx,
                ),
                "error" => Icon::new(IconName::CircleX)
                    .size(px(14.0))
                    .text_color(palette.status_danger)
                    .into_any_element(),
                "cancelled" => Icon::new(IconName::Clock3)
                    .size(px(14.0))
                    .text_color(palette.text_muted)
                    .into_any_element(),
                _ => Icon::new(IconName::CircleCheck)
                    .size(px(14.0))
                    .text_color(palette.status_success)
                    .into_any_element(),
            };

            let row_id = SharedString::from(format!("cm-call-{}-{}", props.call_id, item.id));
            let (row_hover_t, row_press_t, row_hover_state, row_press_state) = if can_expand {
                let (pressed, ps) = motion::icon_press_state(row_id.as_ref(), window, cx);
                let (hovered, hs) = motion::PointerFlag::keyed(
                    gpui_kit::ElementId::Name(SharedString::from(format!("hover-{row_id}"))),
                    window,
                    cx,
                );
                let ht = motion::animated_state_progress(row_id.clone(), hovered, window, cx);
                let pt = motion::animated_press_progress(row_id.clone(), pressed, window, cx);
                (ht, pt, Some(hs), Some(ps))
            } else {
                (0.0, 0.0, None, None)
            };

            let row_bg = motion::lerp_hsla(
                motion::lerp_hsla(
                    gpui_kit::transparent_black(),
                    palette.bg_item_hover,
                    row_hover_t,
                ),
                palette.bg_active_press,
                row_press_t,
            );
            let args_fg = motion::lerp_hsla(
                palette.text_secondary,
                palette.text_primary,
                if is_open { 0.45 } else { row_hover_t * 0.45 },
            );
            let chev_fg = if is_open {
                palette.text_primary
            } else {
                motion::lerp_hsla(palette.text_muted, palette.text_secondary, row_hover_t)
            };

            let dur_el: gpui_kit::AnyElement = if is_row_running {
                let row_started_at = *window
                    .use_keyed_state(
                        SharedString::from(format!("cm-nest-start-{}-{}", props.call_id, item.id)),
                        cx,
                        |_, cx| cx.background_executor().now(),
                    )
                    .read(cx);
                motion::animated_status_label(
                    format!("cm-nest-status-{}-{}", props.call_id, item.id),
                    "运行中",
                    props.running_light_allowed,
                    row_started_at,
                    palette.text_secondary,
                    palette.text_primary,
                    scale::CAPTION,
                    window,
                    cx,
                )
            } else {
                let dur_label = match item.duration_ms {
                    Some(ms) => format_elapsed_ms(ms),
                    None => "—".to_owned(),
                };
                apply_scale(div(), scale::CAPTION)
                    .font_features(motion::tabular_nums_features())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(dur_label))
                    .into_any_element()
            };

            let mut row = div()
                .id(row_id.clone())
                .test_support()
                .w_full()
                .h(height::INLINE)
                .rounded(radius::CONTROL)
                .bg(row_bg)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon_el),
                        )
                        .child(
                            div()
                                .w(px(84.0))
                                .flex_shrink_0()
                                .truncate()
                                .font_family(mono_family.clone())
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .child(SharedString::from(item.name.clone())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_family.clone())
                                .text_size(px(12.0))
                                .text_color(args_fg)
                                .child(SharedString::from(item.args_preview.clone())),
                        ),
                )
                .child({
                    let mut right = div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .flex_shrink_0()
                        .child(dur_el);
                    if can_expand {
                        right = right.child(motion::animated_chevron(
                            format!("cm-call-chev-{}-{}", props.call_id, item.id),
                            is_open,
                            false,
                            px(12.0),
                            chev_fg,
                            window,
                            cx,
                        ));
                    }
                    right
                });

            if can_expand {
                row =
                    row.a11y_toggle_button(row_id, format!("{} 嵌套工具详情", item.name), is_open);
                if let Some(hs) = row_hover_state {
                    row = row.on_hover(move |active, w, cx| {
                        if *active {
                            motion::PointerFlag::enter(&hs, w, cx);
                        } else {
                            motion::PointerFlag::set(&hs, false, cx);
                        }
                    });
                }
                if let Some(ps) = row_press_state {
                    row = row.on_icon_press(ps);
                }
                row = row.on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    on_toggle_row(nested_id_for_click.clone(), w, cx);
                });
            }

            let mut item_col = div().w_full().flex().flex_col().child(row);

            if can_expand {
                let resolved_imgs: Vec<(usize, Arc<Image>)> = item
                    .image_indices
                    .iter()
                    .filter_map(|&img_idx| {
                        props
                            .images
                            .get(img_idx)
                            .and_then(|opt| opt.as_ref())
                            .map(|arc| (img_idx, Arc::clone(arc)))
                    })
                    .collect();
                let item_id = item.id.clone();
                let item_name = item.name.clone();
                let item_detail_owned = item.detail.clone().unwrap_or_default();
                let call_id_owned = props.call_id.to_owned();
                let mono_for_detail = mono_family.clone();
                let palette_copy = *palette;
                let on_open_img_cb = on_open_image.clone();
                let on_mark_cb = on_mark_copied.clone();

                if let Some(animated_detail) = motion::animated_collapse_with_exit(
                    format!("cm-nested-body-{}-{}", props.call_id, item.id),
                    is_open,
                    window,
                    cx,
                    |interactive, window, cx| {
                        let mut detail_stack = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::INLINE);

                        if !resolved_imgs.is_empty() {
                            let mut img_row = div().w_full().flex().flex_wrap().gap(space::INLINE);
                            for (img_idx, img_arc) in &resolved_imgs {
                                let thumb_id = SharedString::from(format!(
                                    "cm-thumb-{}-{}-{}",
                                    call_id_owned, item_id, img_idx
                                ));
                                img_row = img_row.child(render_cm_image_thumb(
                                    thumb_id,
                                    *img_idx,
                                    Arc::clone(img_arc),
                                    interactive,
                                    &palette_copy,
                                    &on_open_img_cb,
                                    window,
                                    cx,
                                ));
                            }
                            detail_stack = detail_stack.child(img_row);
                        }

                        if !item_detail_owned.is_empty() || resolved_imgs.is_empty() {
                            let detail_text = if item_detail_owned.is_empty() {
                                "已返回空结果"
                            } else {
                                item_detail_owned.as_str()
                            };
                            let text_el = div()
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_for_detail.clone())
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(palette_copy.text_secondary);
                            let mut detail_box = div()
                                .w_full()
                                .pl(space::COMPONENT)
                                .pr(space::INLINE)
                                .py(space::INLINE)
                                .rounded(radius::CONTROL)
                                .border_1()
                                .border_color(palette_copy.border_subtle)
                                .bg(palette_copy.bg_surface)
                                .flex()
                                .items_start()
                                .justify_between()
                                .gap(space::COMPONENT)
                                .child(if interactive {
                                    text_el.cursor_text().child(selectable_tool_text(
                                        format!("cm-detail-txt-{}-{}", call_id_owned, item_id),
                                        detail_text.to_owned(),
                                        &palette_copy,
                                    ))
                                } else {
                                    text_el.child(SharedString::from(detail_text.to_owned()))
                                });

                            if interactive && !item_detail_owned.is_empty() {
                                let copy_id = SharedString::from(format!(
                                    "cm-detail-copy-{}-{}",
                                    call_id_owned, item_id
                                ));
                                let copied = is_copied_fn(copy_id.as_ref());
                                detail_box = detail_box.child(render_cm_copy_button(
                                    copy_id,
                                    format!("复制 {} 返回详情", item_name),
                                    copied,
                                    false,
                                    px(12.0),
                                    item_detail_owned.clone(),
                                    &palette_copy,
                                    on_mark_cb.clone(),
                                    window,
                                    cx,
                                ));
                            }
                            detail_stack = detail_stack.child(detail_box);
                        }

                        // `2px` `$border-subtle` vertical guide rail centered directly under the `14px` status icon
                        div()
                            .w_full()
                            .pt(space::TIGHT)
                            .pb(space::INLINE)
                            .flex()
                            .items_stretch()
                            .gap(space::INLINE)
                            .child(
                                div()
                                    .w(px(14.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_center()
                                    .child(
                                        div()
                                            .w(px(2.0))
                                            .h_full()
                                            .min_h(px(24.0))
                                            .rounded(px(1.0))
                                            .bg(palette_copy.border_subtle),
                                    ),
                            )
                            .child(detail_stack)
                            .into_any_element()
                    },
                ) {
                    item_col = item_col.child(animated_detail);
                }
            }

            // One-shot `150ms ease_out` `+4px -> 0` entrance for nested rows pushed live during execution
            let row_enter_state = window.use_keyed_state(
                SharedString::from(format!("cm-row-enter-{}-{}", props.call_id, item.id)),
                cx,
                |_, _| {
                    if is_active && !reduce_motion {
                        Some(now)
                    } else {
                        None
                    }
                },
            );
            let row_el = if reduce_motion {
                row_enter_state.update(cx, |s, _| *s = None);
                item_col.into_any_element()
            } else if let Some(started) = *row_enter_state.read(cx) {
                let elapsed = now.saturating_duration_since(started);
                if elapsed >= motion::FAST {
                    row_enter_state.update(cx, |s, _| *s = None);
                    item_col.into_any_element()
                } else {
                    window.request_animation_frame();
                    let raw = (elapsed.as_secs_f32() / motion::FAST.as_secs_f32()).clamp(0.0, 1.0);
                    let t = motion::ease_out()(raw);
                    let dy = motion::snap_device_px(4.0 * (1.0 - t), scale_factor);
                    item_col
                        .relative()
                        .top(px(dy))
                        .opacity(0.01 + 0.99 * t)
                        .into_any_element()
                }
            } else {
                item_col.into_any_element()
            };

            call_list = call_list.child(row_el);
        }
        page_body = page_body.child(call_list);
    }

    // 4. Orphan images (returned via `image()` without a matched nested `read` index)
    let orphan_imgs: Vec<(usize, Arc<Image>)> = props
        .images
        .iter()
        .enumerate()
        .filter(|(idx, _)| !claimed_images.contains(idx))
        .filter_map(|(idx, opt)| opt.as_ref().map(|arc| (idx, Arc::clone(arc))))
        .collect();
    if !orphan_imgs.is_empty() {
        let mut img_row = div().w_full().flex().flex_wrap().gap(space::INLINE);
        for (img_idx, img_arc) in orphan_imgs {
            let thumb_id =
                SharedString::from(format!("cm-orphan-thumb-{}-{}", props.call_id, img_idx));
            img_row = img_row.child(render_cm_image_thumb(
                thumb_id,
                img_idx,
                img_arc,
                true,
                palette,
                &on_open_image,
                window,
                cx,
            ));
        }
        page_body = page_body.child(img_row);
    }

    // 5. Collapsible script return output (hidden by default; revealed together with full source via `展开`)
    let has_return_output =
        !is_active && props.status != SpecialStatus::Error && !props.raw.trim().is_empty();
    if has_return_output {
        let call_id_owned = props.call_id.to_owned();
        let raw_owned = props.raw.to_owned();
        let mono_for_out = mono_family;
        let palette_copy = *palette;
        let on_mark_cb = on_mark_copied;
        if let Some(animated_output) = motion::animated_collapse_with_exit(
            format!("cm-ret-body-{}", props.call_id),
            props.source_expanded,
            window,
            cx,
            |interactive, window, cx| {
                let text_el = div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono_for_out.clone())
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(palette_copy.text_secondary);
                let (out_scroll, out_smooth) =
                    crate::theme::smooth_scroll::keyed_smooth_scroll_pair(
                        format!("cm-out-box-{call_id_owned}"),
                        window,
                        cx,
                    );
                let mut out_box = div()
                    .id(SharedString::from(format!("cm-out-box-{call_id_owned}")))
                    .w_full()
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    .track_scroll(&out_scroll)
                    .px(space::COMPONENT)
                    .py(px(10.0))
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette_copy.border_subtle)
                    .bg(palette_copy.bg_surface)
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(space::COMPONENT)
                    .child(if interactive {
                        text_el.cursor_text().child(selectable_tool_text(
                            format!("cm-out-txt-{call_id_owned}"),
                            raw_owned.clone(),
                            &palette_copy,
                        ))
                    } else {
                        text_el.child(SharedString::from(raw_owned.clone()))
                    });
                if interactive {
                    let copy_id = SharedString::from(format!("cm-out-copy-{call_id_owned}"));
                    let copied = is_copied_fn(copy_id.as_ref());
                    out_box = out_box.child(render_cm_copy_button(
                        copy_id,
                        "复制返回内容",
                        copied,
                        false,
                        px(14.0),
                        raw_owned.clone(),
                        &palette_copy,
                        on_mark_cb.clone(),
                        window,
                        cx,
                    ));
                }
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::TIGHT)
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette_copy.text_muted)
                            .child(cjk_inline_label("返回内容")),
                    )
                    .child(crate::theme::smooth_scroll::smooth_wheel_scroll(
                        &out_scroll,
                        &out_smooth,
                        cx.reduce_motion(),
                        out_box,
                    ))
                    .into_any_element()
            },
        ) {
            page_body = page_body.child(animated_output);
        }
    }

    // 6. Top-level script error line (only when script itself failed; caught nested tool errors stay inside their rows)
    if props.status == SpecialStatus::Error
        && let Some(first_err) = props.errors.first()
    {
        page_body = page_body.child(render_selectable_tool_notice_line(
            format!("cm-err-{}", props.call_id),
            IconName::CircleAlert,
            palette.status_danger,
            first_err.clone(),
            palette,
        ));
    }

    let is_sliding = props.slide_opacity < 0.999 || f32::from(props.slide_dx).abs() > 0.05;
    let body_el = if is_sliding {
        div()
            .w_full()
            .overflow_hidden()
            .child(
                page_body
                    .relative()
                    .left(props.slide_dx)
                    .opacity(props.slide_opacity),
            )
            .into_any_element()
    } else {
        page_body.into_any_element()
    };

    // 7. Footer (`1px $border-subtle` top divider, left digit-rolling script meta, right `展开 ⌄ | ← →`)
    let mut meta_parts: Vec<String> = Vec::new();
    if props.script_total > 1 {
        meta_parts.push(format!(
            "脚本 {} / {}",
            props.script_index + 1,
            props.script_total
        ));
    }
    if props.streaming_code {
        meta_parts.push("javascript".to_owned());
        meta_parts.push(format!("{} 行", props.line_count));
    } else {
        if let Some(ms) = props.elapsed_ms {
            meta_parts.push(format!("已执行 {}", format_elapsed_ms(ms)));
        } else if is_active {
            meta_parts.push("执行中".to_owned());
        }
        if !props.calls.is_empty() {
            meta_parts.push(format!("{} 次调用", props.calls.len()));
        } else if props.line_count > 0 {
            meta_parts.push(format!("{} 行", props.line_count));
        }
    }

    let mut right_controls = div()
        .flex()
        .items_center()
        .gap(space::INLINE)
        .flex_shrink_0();
    if !props.code.is_empty() || has_return_output {
        let toggle_id = SharedString::from(format!("cm-src-toggle-{}", props.call_id));
        let (toggle_pressed, toggle_ps) = motion::icon_press_state(toggle_id.as_ref(), window, cx);
        let (toggle_hovered, toggle_hs) = motion::PointerFlag::keyed(
            gpui_kit::ElementId::Name(SharedString::from(format!("hover-{toggle_id}"))),
            window,
            cx,
        );
        let toggle_hover_t =
            motion::animated_state_progress(toggle_id.clone(), toggle_hovered, window, cx);
        let toggle_press_t =
            motion::animated_press_progress(toggle_id.clone(), toggle_pressed, window, cx);
        let toggle_fg = motion::lerp_hsla(
            palette.text_secondary,
            palette.text_primary,
            toggle_hover_t.max(toggle_press_t),
        );
        let toggle_bg = motion::lerp_hsla(
            gpui_kit::transparent_black(),
            palette.bg_active_press,
            toggle_press_t,
        );
        let toggle_cb = on_toggle_source;
        right_controls = right_controls.child(
            apply_scale(div(), scale::CAPTION)
                .id(toggle_id.clone())
                .test_support()
                .a11y_toggle_button(
                    toggle_id.clone(),
                    if props.source_expanded {
                        "收起源码与返回内容"
                    } else {
                        "展开源码与返回内容"
                    },
                    props.source_expanded,
                )
                .h(height::INLINE)
                .px(space::TIGHT)
                .rounded(radius::CONTROL)
                .bg(toggle_bg)
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .text_color(toggle_fg)
                .on_hover(move |active, w, cx| {
                    if *active {
                        motion::PointerFlag::enter(&toggle_hs, w, cx);
                    } else {
                        motion::PointerFlag::set(&toggle_hs, false, cx);
                    }
                })
                .on_icon_press(toggle_ps)
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    toggle_cb(w, cx);
                })
                .child(cjk_inline_label(if props.source_expanded {
                    "收起"
                } else {
                    "展开"
                }))
                .child(motion::animated_chevron(
                    format!("cm-src-chev-{}", props.group_key),
                    props.source_expanded,
                    false,
                    px(12.0),
                    toggle_fg,
                    window,
                    cx,
                )),
        );
    }

    if props.script_total > 1 {
        let can_prev = props.script_index > 0;
        let can_next = props.script_index + 1 < props.script_total;
        let prev_cb = on_step_page.clone();
        let next_cb = on_step_page;
        let prev_id = SharedString::from(format!("cm-prev-{}", props.group_key));
        let next_id = SharedString::from(format!("cm-next-{}", props.group_key));

        let prev_btn = render_cm_pager_button(
            prev_id,
            "上一条脚本",
            IconName::ArrowLeft,
            can_prev,
            palette,
            move |w, cx| prev_cb(-1, w, cx),
            window,
            cx,
        );
        let next_btn = render_cm_pager_button(
            next_id,
            "下一条脚本",
            IconName::ArrowRight,
            can_next,
            palette,
            move |w, cx| next_cb(1, w, cx),
            window,
            cx,
        );

        right_controls = right_controls
            .child(div().w(px(1.0)).h(px(12.0)).bg(palette.border_subtle))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(prev_btn)
                    .child(next_btn),
            );
    }

    let meta_text = meta_parts.join(" · ");
    let footer_icon = if props.streaming_code {
        IconName::Braces
    } else {
        IconName::Clock3
    };
    let mut footer_meta_el = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(space::DETAIL);
    if !meta_text.is_empty() {
        footer_meta_el = footer_meta_el
            .child(
                Icon::new(footer_icon)
                    .size(px(12.0))
                    .text_color(palette.text_secondary),
            )
            .child(motion::animated_status_label(
                format!("cm-meta-{}", props.group_key),
                meta_text,
                false,
                stable_started_at,
                palette.text_secondary,
                palette.text_primary,
                scale::CAPTION,
                window,
                cx,
            ));
    }

    div()
        .id(SharedString::from(format!(
            "special-codemode-{}",
            props.call_id
        )))
        .test_support()
        .a11y_region(
            SharedString::from(format!("codemode-card-{}", props.call_id)),
            card_title,
        )
        .w_full()
        .p(space::SECTION)
        .rounded(radius::SPECIAL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_special)
        .flex()
        .flex_col()
        .gap(space::SECTION)
        .child(body_el)
        .child(
            div()
                .w_full()
                .pt(space::COMPONENT)
                .border_t_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .child(footer_meta_el)
                .child(right_controls),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_line_highlights_splits_multiline_spans_accurately() {
        let code = "/* line 1\nline 2 */\nconst x = 1;";
        let palette = DesktopPalette::light();
        let highlights = highlight_code_block(code, Some("javascript"), &palette);
        let lines = slice_line_highlights(code, &highlights);

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].0, "/* line 1");
        assert_eq!(lines[1].0, "line 2 */");
        assert_eq!(lines[2].0, "const x = 1;");

        // Multiline block comment highlights both line 0 and line 1 within valid local byte bounds.
        assert!(!lines[0].1.is_empty());
        assert!(!lines[1].1.is_empty());
        assert!(!lines[2].1.is_empty());
        for (text, hls) in &lines {
            for (range, _) in hls {
                assert!(range.start < range.end);
                assert!(range.end <= text.len());
                assert!(text.is_char_boundary(range.start));
                assert!(text.is_char_boundary(range.end));
            }
        }
    }
}

use std::rc::Rc;
use std::time::Instant;

use cst_client::tool_presenter::{FieldRow, SpecialStatus};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::DesktopTooltipExt as _;
use crate::theme::{DesktopPalette, apply_scale, height, motion, radius, scale, space};

pub struct WebSearchBarProps<'a> {
    pub call_id: &'a str,
    pub status: SpecialStatus,
    pub title: &'a str,
    pub summary: &'a str,
    pub queries: &'a [String],
    pub successful: Option<i64>,
    pub fields: &'a [FieldRow],
    pub errors: &'a [String],
    pub expanded: bool,
    pub warning_hovered: bool,
    pub running_light_allowed: bool,
    pub started_at: Option<Instant>,
}

/// Renders the standalone Web Search persistent bar (`web_search`, `cst-pilot-desktop.pen` `JQMQZ`).
#[allow(clippy::too_many_arguments)]
pub fn render_web_search_bar(
    props: WebSearchBarProps<'_>,
    palette: &DesktopPalette,
    _transparency_enabled: bool,
    _scale_factor: f32,
    on_toggle_expand: crate::tools::ToggleDetailsFn,
    on_hover_warning: crate::tools::HoverWarningFn,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let is_running = matches!(
        props.status,
        SpecialStatus::Pending | SpecialStatus::Running
    );
    let is_error = props.status == SpecialStatus::Error;
    let has_hover_issue = !is_running
        && (is_error || !props.errors.is_empty() || props.status == SpecialStatus::Degraded);
    let has_details = !props.queries.is_empty() || !props.fields.is_empty();
    let expanded = has_details && props.expanded;

    let warn_key = format!("web-search-warn-{}", props.call_id);

    let has_summary_count =
        props.queries.is_empty() && !is_running && !props.summary.trim().is_empty();
    let count_text = if !props.queries.is_empty() {
        format!("{} 个关键词", props.queries.len())
    } else if is_running {
        "正在检索".to_owned()
    } else if has_summary_count {
        props.summary.replace(['\r', '\n'], " ")
    } else if let Some(ok_cnt) = props.successful {
        format!("{ok_cnt} 个关键词")
    } else {
        "0 个关键词".to_owned()
    };

    let display_title = match props.title.trim() {
        "" | "联网检索" if is_running => "正在联网检索",
        "" | "联网检索" if props.status == SpecialStatus::Success => "已联网检索",
        "" => "联网检索",
        title => title,
    };

    let stable_started_at = props.started_at.unwrap_or_else(|| {
        let start_state = window.use_keyed_state(
            SharedString::from(format!("web-search-start-{}", props.call_id)),
            cx,
            |_, cx| cx.background_executor().now(),
        );
        *start_state.read(cx)
    });
    let title_el = motion::animated_status_label(
        format!("web-search-title-{}", props.call_id),
        display_title,
        is_running && props.running_light_allowed,
        stable_started_at,
        if is_running {
            palette.text_secondary
        } else {
            palette.text_primary
        },
        palette.text_primary,
        scale::BODY_MEDIUM,
        window,
        cx,
    );

    let globe_color = if is_error {
        palette.status_danger
    } else if has_hover_issue {
        palette.status_warning
    } else {
        palette.text_primary
    };
    let mut left_row = div()
        .flex()
        .items_center()
        .gap(space::INLINE)
        .min_w_0()
        .child(
            Icon::new(IconName::Globe)
                .size(px(14.0))
                .text_color(globe_color),
        )
        .child(title_el);

    if has_details {
        left_row = left_row.child(motion::animated_chevron(
            format!("web-search-{}", props.call_id),
            expanded,
            false,
            px(12.0),
            palette.text_secondary,
            window,
            cx,
        ));
    }

    let warn_reason_text = if has_hover_issue {
        Some(if props.errors.is_empty() {
            if is_error {
                "联网检索失败。".to_owned()
            } else {
                "部分检索词未能返回完整网页摘要。".to_owned()
            }
        } else {
            props.errors.join("；")
        })
    } else {
        None
    };
    let has_shared_tooltip_overlay = motion::window_tooltip_overlay(window, cx).is_some();

    let hdr_id = SharedString::from(format!("web-search-bar-hdr-{}", props.call_id));
    let hdr_label = SharedString::from(format!("{display_title}（{count_text}）"));
    let count_label = apply_scale(div(), scale::CAPTION)
        .min_w_0()
        .truncate()
        .text_color(palette.text_secondary)
        .child(SharedString::from(count_text));
    let count_label = if has_summary_count {
        count_label
    } else {
        count_label.flex_shrink_0()
    };

    let mut right_row = div()
        .flex()
        .items_center()
        .gap(space::TIGHT)
        .when(!has_summary_count, |el| el.flex_shrink_0())
        .when(has_summary_count, |el| el.min_w_0());

    if is_running {
        right_row = right_row.child(motion::animated_spinner(
            format!("web-search-spin-{}", props.call_id),
            px(14.0),
            palette.text_secondary,
            props.running_light_allowed,
            window,
            cx,
        ));
    } else if has_hover_issue {
        let wk_hover = warn_key;
        let hover_cb = Rc::clone(&on_hover_warning);
        let (badge_icon, badge_color) = if is_error {
            (IconName::CircleX, palette.status_danger)
        } else {
            (IconName::TriangleAlert, palette.status_warning)
        };
        let tooltip_elem_id =
            SharedString::from(format!("web-search-warn-tooltip-{}", props.call_id));
        let tooltip_text = SharedString::from(warn_reason_text.clone().unwrap_or_default());
        let warn_icon = div()
            .id(SharedString::from(format!(
                "web-search-warn-icon-{}",
                props.call_id
            )))
            .test_support()
            .w(px(16.0))
            .h(px(16.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(badge_icon).size(px(14.0)).text_color(badge_color));
        let warn_icon = if has_shared_tooltip_overlay {
            warn_icon.desktop_tooltip_with_hover(tooltip_elem_id, tooltip_text, true, None)
        } else {
            warn_icon.on_hover(move |hovered, w, cx| {
                (hover_cb)(wk_hover.clone(), *hovered, w, cx);
            })
        };
        right_row = right_row.child(warn_icon);
    } else if props.status == SpecialStatus::Success {
        right_row = right_row.child(
            Icon::new(IconName::CircleCheck)
                .size(px(14.0))
                .text_color(palette.status_success),
        );
    }
    right_row = right_row.child(count_label);

    let header_bar = div()
        .id(hdr_id.clone())
        .test_support()
        .w_full()
        .h(height::COMPACT)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::COMPONENT)
        .child(left_row)
        .child(right_row);
    let header_bar = if has_details {
        header_bar
            .a11y_toggle_button(hdr_id, hdr_label, expanded)
            .on_click(move |_, w, cx| (on_toggle_expand)(w, cx))
    } else {
        header_bar.a11y_region(hdr_id, hdr_label)
    };

    let mut card = div()
        .id(SharedString::from(format!(
            "special-web-search-{}",
            props.call_id
        )))
        .test_support()
        .a11y_region(
            SharedString::from(format!("web-search-card-{}", props.call_id)),
            display_title,
        )
        .relative()
        .w_full()
        .px(space::SECTION)
        .py(space::COMPONENT)
        .rounded(radius::SPECIAL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_special)
        .flex()
        .flex_col()
        .gap(space::COMPONENT)
        .child(header_bar);

    if has_details
        && let Some(animated_details) = motion::animated_collapse_with_exit(
            format!("web-search-details-{}", props.call_id),
            expanded,
            window,
            cx,
            |interactive, _, _| {
                let mut details = div()
                    .w_full()
                    .pt(space::TIGHT)
                    .flex()
                    .flex_col()
                    .gap(space::INLINE);

                for (q_idx, q) in props.queries.iter().enumerate() {
                    let q_div = apply_scale(div(), scale::CAPTION)
                        .w_full()
                        .text_color(palette.text_primary);
                    details = details.child(if interactive {
                        q_div.cursor_text().child(super::selectable_tool_text(
                            format!("web-search-q-{}-{q_idx}", props.call_id),
                            q.clone(),
                            palette,
                        ))
                    } else {
                        q_div.child(SharedString::from(q.clone()))
                    });
                }

                for (f_idx, row) in props.fields.iter().enumerate() {
                    let k_div =
                        apply_scale(div(), scale::CAPTION).text_color(palette.text_secondary);
                    let v_div = apply_scale(div(), scale::CAPTION)
                        .flex_1()
                        .min_w_0()
                        .text_color(palette.text_primary);
                    details = details.child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(space::COMPONENT)
                            .child(if interactive {
                                k_div.cursor_text().child(super::selectable_tool_text(
                                    format!("web-search-fk-{}-{f_idx}", props.call_id),
                                    row.label.clone(),
                                    palette,
                                ))
                            } else {
                                k_div.child(SharedString::from(row.label.clone()))
                            })
                            .child(if interactive {
                                v_div.cursor_text().child(super::selectable_tool_text(
                                    format!("web-search-fv-{}-{f_idx}", props.call_id),
                                    row.value.clone(),
                                    palette,
                                ))
                            } else {
                                v_div.child(SharedString::from(row.value.clone()))
                            }),
                    );
                }

                details.into_any_element()
            },
        )
    {
        card = card.child(animated_details);
    }

    let show_fallback_tooltip =
        has_hover_issue && props.warning_hovered && !has_shared_tooltip_overlay;
    let tooltip_p = motion::surface_presence(
        format!("web-search-warn-tooltip-p-{}", props.call_id),
        show_fallback_tooltip,
        motion::FAST,
        window,
        cx,
    );
    if show_fallback_tooltip || tooltip_p > 0.001 {
        let reason_text = warn_reason_text.unwrap_or_default();
        let tooltip_box = div()
            .id(SharedString::from(if show_fallback_tooltip {
                format!("web-search-warn-tooltip-{}", props.call_id)
            } else {
                format!("web-search-warn-tooltip-{}-exit", props.call_id)
            }))
            .max_w(px(320.0))
            .px(space::INLINE)
            .py(space::TIGHT)
            .rounded(radius::CONTROL)
            .bg(palette.bg_elevated)
            .border_1()
            .border_color(palette.border_subtle)
            .shadow(motion::scale_shadows(
                palette.craft_lift_shadows(),
                tooltip_p * tooltip_p,
            ))
            .opacity(0.01 + 0.99 * tooltip_p)
            .mt(px(motion::snap_device_px(
                4.0 * (1.0 - tooltip_p),
                window.scale_factor(),
            )))
            .child(
                apply_scale(div(), scale::CAPTION)
                    .relative()
                    .text_color(palette.text_primary)
                    .child(SharedString::from(reason_text)),
            );
        card = card.child(
            div()
                .absolute()
                .left(space::SECTION)
                .bottom_full()
                .pb(space::TIGHT)
                .child(if show_fallback_tooltip {
                    tooltip_box.test_support().into_any_element()
                } else {
                    tooltip_box.into_any_element()
                }),
        );
    }

    card.into_any_element()
}

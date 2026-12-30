use std::collections::hash_map::DefaultHasher;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use cst_client::{KeyboardFocusStyleDto, ModelChoiceDto, ModelsSnapshot};
use gpui::{Font, FontWeight, Hsla, MouseMoveEvent, Pixels, TextRun};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::Icon;
use gpui_kit::{
    App, FocusHandle, InteractiveElement, IntoElement, ParentElement, PathBuilder, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, canvas, div, point, px, relative,
    rgba,
};
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, render_gliding_dynamic_indicator,
};
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, motion,
    radius, scale, space,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPickerPage {
    Main,
    Models,
    Thinking,
}

/// Preserves user-defined `enabled` scoped model ordering (`scoped-models.ts` parity).
pub fn resolve_scoped_models(snapshot: &ModelsSnapshot) -> Vec<ModelChoiceDto> {
    let Some(ref enabled) = snapshot.enabled else {
        return snapshot.models.clone();
    };
    let mut out = Vec::with_capacity(enabled.len());
    for pattern in enabled {
        if let Some(found) = snapshot
            .models
            .iter()
            .find(|m| format!("{}/{}", m.provider, m.id) == *pattern)
        {
            out.push(found.clone());
        }
    }
    out
}

pub fn effective_thinking_levels(thinking_levels: &[String]) -> Vec<String> {
    if thinking_levels.is_empty() {
        vec![
            "low".to_owned(),
            "medium".to_owned(),
            "high".to_owned(),
            "max".to_owned(),
        ]
    } else {
        thinking_levels.to_vec()
    }
}

pub fn thinking_level_label(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "off" => "Off",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" | "max" => "Max",
        _ => "Medium",
    }
}

pub fn is_quota_provider(provider: &str) -> bool {
    matches!(provider, "cstoa" | "deepseek" | "opencode-go")
}

/// Formats integer with thousands commas (`10,000`).
pub fn format_thousands_u64(n: u64) -> String {
    let raw = n.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (idx, ch) in raw.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Formats `ProviderQuota` balance identically to `quota-format.ts`.
pub fn format_quota_balance(quota: &Value) -> Option<String> {
    if !quota
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let balance = quota.get("balance").and_then(Value::as_f64)?;
    if !balance.is_finite() {
        return None;
    }
    let provider = quota.get("provider").and_then(Value::as_str).unwrap_or("");
    match provider {
        "cstoa" => {
            if quota.get("unit").and_then(Value::as_str) != Some("credit") || balance < 0.0 {
                return None;
            }
            let credits = balance.round() as u64;
            Some(format!("{} 积分", format_thousands_u64(credits)))
        }
        "deepseek" => {
            let currency = quota.get("currency").and_then(Value::as_str).unwrap_or("");
            match currency {
                "USD" => Some(format!("US$ {balance:.2}")),
                "CNY" => Some(format!("¥ {balance:.2}")),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Formats token counts in compact units (`68.4k`, `256k`, `1.20M`), matching `insights/format.rs::fmt_tokens`.
pub fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 100_000 {
        format!("{}k", (n as f64 / 1_000.0).round() as u64)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Context breakdown category palette aligned with `design/cst-pilot-desktop.pen` `Idn2E`
/// and `insights/format.rs::InsightColors`, reusing `DesktopPalette` tokens where identical.
#[derive(Clone, Copy)]
struct ContextCategoryColors {
    system: Hsla,
    tool_definitions: Hsla,
    skills: Hsla,
    hooks: Hsla,
    summary: Hsla,
    messages: Hsla,
    thinking: Hsla,
    tool_calls: Hsla,
    tool_results: Hsla,
}

impl ContextCategoryColors {
    fn for_palette(palette: &DesktopPalette) -> Self {
        let hex = |c: u32| -> Hsla { rgba((c << 8) | 0xFF).into() };
        if palette.mode == crate::theme::ResolvedTheme::Dark {
            Self {
                system: hex(0xAAB3B7),
                tool_definitions: hex(0x7F888C),
                skills: hex(0x3CB264),
                hooks: hex(0x9776E5),
                summary: palette.status_warning,
                messages: hex(0x77B4FF),
                thinking: hex(0x7785DE),
                tool_calls: hex(0x3493FB),
                tool_results: palette.accent_solid,
            }
        } else {
            Self {
                system: hex(0x5F676C),
                tool_definitions: hex(0x7F888C),
                skills: hex(0x20A655),
                hooks: hex(0x9776E5),
                summary: hex(0xDF9520),
                messages: hex(0x688FF8),
                thinking: hex(0x7785DE),
                tool_calls: hex(0x3493FB),
                tool_results: palette.accent_solid,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ContextBreakdownSegment {
    #[cfg_attr(not(test), allow(dead_code))]
    key: &'static str,
    label: &'static str,
    tokens: u64,
    percent: u64,
    color: Hsla,
}

/// Maps every non-zero field in `ContextBreakdown` (`contextUsage.breakdown`) to its exact
/// semantic insight color without fabricating missing segments or miscoloring system tokens.
fn collect_context_breakdown_segments(
    breakdown: Option<&Value>,
    palette: &DesktopPalette,
) -> (Vec<ContextBreakdownSegment>, u64) {
    let bd_u64 = |key: &str| {
        breakdown
            .and_then(|b| b.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let colors = ContextCategoryColors::for_palette(palette);
    let raw: [(&'static str, &'static str, u64, Hsla); 10] = [
        ("system", "系统提示词", bd_u64("system"), colors.system),
        (
            "toolDefinitions",
            "工具定义",
            bd_u64("toolDefinitions"),
            colors.tool_definitions,
        ),
        ("skills", "技能注入", bd_u64("skills"), colors.skills),
        ("hooks", "Hooks 注入", bd_u64("hooks"), colors.hooks),
        (
            "compactionSummary",
            "压缩摘要",
            bd_u64("compactionSummary"),
            colors.summary,
        ),
        (
            "branchSummary",
            "分支摘要",
            bd_u64("branchSummary"),
            colors.summary,
        ),
        ("messages", "对话消息", bd_u64("messages"), colors.messages),
        ("thinking", "模型思考", bd_u64("thinking"), colors.thinking),
        (
            "toolCalls",
            "工具调用",
            bd_u64("toolCalls"),
            colors.tool_calls,
        ),
        (
            "toolResults",
            "工具结果",
            bd_u64("toolResults"),
            colors.tool_results,
        ),
    ];
    let total: u64 = raw.iter().map(|(_, _, v, _)| *v).sum();
    if total == 0 {
        return (Vec::new(), 0);
    }
    let segments = raw
        .into_iter()
        .filter(|(_, _, tokens, _)| *tokens > 0)
        .map(|(key, label, tokens, color)| {
            let percent = ((tokens as f64 / total as f64) * 100.0).round() as u64;
            ContextBreakdownSegment {
                key,
                label,
                tokens,
                percent,
                color,
            }
        })
        .collect();
    (segments, total)
}

/// Renders the `14×14px` context capacity ring icon (`cst-pilot-desktop.pen` 「01 · 工作台」 `r7fqB` / `HAYbb`).
#[allow(clippy::too_many_arguments)]
pub fn render_context_ring_button(
    session_scope: &str,
    percent_opt: Option<f64>,
    is_open: bool,
    trigger_focus: &FocusHandle,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let clamped_pct = percent_opt.map(|p| p.clamp(0.0, 100.0));
    let raw_pct = clamped_pct.unwrap_or(0.0);
    let pct = motion::animated_spring_f64(
        "composer-context-ring",
        session_scope,
        clamped_pct,
        motion::CONTEXT_SPRING_OMEGA,
        0.02,
        0.5,
        window,
        cx,
    )
    .unwrap_or(0.0)
    .clamp(0.0, 100.0);
    let track_color = palette.border_strong;
    let warn_t =
        motion::animated_state_progress("composer-context-ring-warn", pct >= 85.0, window, cx);
    let arc_color = motion::lerp_hsla(palette.accent_solid, palette.status_warning, warn_t);

    let hover_bg = if is_open {
        palette.bg_surface
    } else {
        palette.bg_item_hover
    };

    div()
        .id("composer-context-ring-btn")
        .test_support()
        .a11y_button(
            "composer-context-ring-btn",
            format!("上下文容量与额度（{raw_pct:.0}%）"),
        )
        .track_focus(trigger_focus)
        .tab_index(0)
        .w(height::COMPACT)
        .h(height::COMPACT)
        .pt(space::MICRO)
        .rounded(radius::CONTROL)
        .bg(if is_open {
            palette.bg_surface
        } else {
            gpui_kit::transparent_black()
        })
        .border_1()
        .border_color(if is_open {
            palette.border_subtle
        } else {
            gpui_kit::transparent_black()
        })
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(hover_bg))
        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, w, cx| on_toggle(w, cx))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _cx| {
                    let cx_f = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy_f = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    let r = 5.5_f32;
                    let start_angle = -FRAC_PI_2;

                    let mut track_pts = Vec::with_capacity(48);
                    for i in 0..48 {
                        let theta = start_angle + TAU * (i as f32 / 48.0);
                        track_pts.push(point(
                            px(cx_f + r * theta.cos()),
                            px(cy_f + r * theta.sin()),
                        ));
                    }
                    let mut track_builder = PathBuilder::stroke(px(2.0));
                    track_builder.add_polygon(&track_pts, true);
                    if let Ok(path) = track_builder.build() {
                        window.paint_path(path, track_color);
                    }

                    if pct > 0.2 {
                        if pct >= 99.8 {
                            let mut full_builder = PathBuilder::stroke(px(2.0));
                            full_builder.add_polygon(&track_pts, true);
                            if let Ok(path) = full_builder.build() {
                                window.paint_path(path, arc_color);
                            }
                        } else {
                            let sweep = TAU * (pct as f32 / 100.0);
                            let steps = ((sweep * 12.0).ceil() as usize).max(2);
                            let mut arc_builder = PathBuilder::stroke(px(2.0));
                            for i in 0..=steps {
                                let theta = start_angle + sweep * (i as f32 / steps as f32);
                                let pt =
                                    point(px(cx_f + r * theta.cos()), px(cy_f + r * theta.sin()));
                                if i == 0 {
                                    arc_builder.move_to(pt);
                                } else {
                                    arc_builder.line_to(pt);
                                }
                            }
                            if let Ok(path) = arc_builder.build() {
                                window.paint_path(path, arc_color);
                            }
                        }
                    }
                },
            )
            .w(px(14.0))
            .h(px(14.0)),
        )
}

pub type SimpleUiFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// Renders the `336px` context capacity & session insights popover (`cst-pilot-desktop.pen` 「01 · 工作台」 `h5jG6d` / `CwuSQ`).
#[allow(clippy::too_many_arguments)]
pub fn render_context_quota_popover(
    interactive: bool,
    metric_scope: &str,
    progress: f32,
    context_usage: Option<&Value>,
    usage_stats: Option<&Value>,
    _mono_family: SharedString,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    open_insights_focus: &FocusHandle,
    on_open_insights: SimpleUiFn,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let tokens_opt = context_usage
        .and_then(|u| u.get("tokens"))
        .and_then(Value::as_u64);
    let window_tokens = context_usage
        .and_then(|u| u.get("contextWindow"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let percent_opt = context_usage
        .and_then(|u| u.get("percent"))
        .and_then(Value::as_f64)
        .map(|p| p.clamp(0.0, 100.0));
    let estimated = context_usage
        .and_then(|u| u.get("source"))
        .and_then(Value::as_str)
        == Some("estimated");
    let session_totals = usage_stats.and_then(|u| u.get("sessionTotals"));
    let cache_hit_opt = session_totals
        .and_then(|t| t.get("cacheHitRate"))
        .and_then(Value::as_f64)
        .map(|r| (r * 100.0).clamp(0.0, 100.0));

    let anim_tokens = motion::animated_spring_f64(
        "h5jg6d-tokens",
        metric_scope,
        tokens_opt.map(|v| v as f64),
        motion::CONTEXT_SPRING_OMEGA,
        0.45,
        10.0,
        window,
        cx,
    );
    let anim_percent = motion::animated_spring_f64(
        "h5jg6d-percent",
        metric_scope,
        percent_opt,
        motion::CONTEXT_SPRING_OMEGA,
        0.02,
        0.5,
        window,
        cx,
    );
    let anim_cache_pct = motion::animated_spring_f64(
        "h5jg6d-cache-hit",
        metric_scope,
        cache_hit_opt,
        motion::CONTEXT_SPRING_OMEGA,
        0.02,
        0.5,
        window,
        cx,
    );

    let prefix = if estimated { "~" } else { "" };
    let capacity_str = match anim_tokens {
        None => "用量未知".to_owned(),
        Some(toks) => {
            let shown_tokens = toks.max(0.0).round() as u64;
            let pct_part = match anim_percent {
                Some(p) => format!("{prefix}{:.1}%", p.clamp(0.0, 100.0)),
                None => "占比未知".to_owned(),
            };
            format!(
                "{prefix}{} / {}（{pct_part}）",
                format_compact_tokens(shown_tokens),
                format_compact_tokens(window_tokens)
            )
        }
    };

    let cache_str = if session_totals.is_none() {
        "—".to_owned()
    } else {
        match anim_cache_pct {
            Some(pct) => format!("{:.1}%", pct.clamp(0.0, 100.0)),
            None => "暂无缓存数据".to_owned(),
        }
    };

    let breakdown = context_usage.and_then(|u| u.get("breakdown"));
    let (cat_segments, cat_sum) = collect_context_breakdown_segments(breakdown, palette);

    let api_cost_str = if let Some(totals) = session_totals {
        let cost = totals.get("apiCost");
        let cny = cost
            .and_then(|c| c.get("cny"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let usd = cost
            .and_then(|c| c.get("usd"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        match (cny > 0.0, usd > 0.0) {
            (true, true) => format!("¥{cny:.2} · ${usd:.2}"),
            (true, false) => format!("¥{cny:.2}"),
            (false, true) => format!("${usd:.2}"),
            (false, false) => "¥0.00".to_owned(),
        }
    } else {
        "—".to_owned()
    };
    let cstoa_used = session_totals
        .and_then(|t| t.get("cstoaUsed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cstoa_points = session_totals
        .and_then(|t| t.get("cstoaPoints"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let bar_ratio = (anim_percent.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0) as f32;
    let bar_warn_t =
        motion::animated_state_progress("h5jg6d-bar-warn", bar_ratio >= 0.85, window, cx);
    let bar_color = motion::lerp_hsla(palette.accent_solid, palette.status_warning, bar_warn_t);
    let tabular = motion::tabular_nums_features();

    let mut card = motion::apply_popover_motion(
        render_frosted_surface(
            if interactive {
                "composer-context-popover-h5jg6d"
            } else {
                "composer-context-popover-h5jg6d-exit"
            },
            FrostedGlassSpec::popover(palette).with_opacity(progress),
            palette.bg_glass,
            transparency_enabled,
            scale_factor,
        )
        .w(px(336.0))
        .p(px(14.0))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_hairline)
        .flex()
        .flex_col()
        .gap(px(10.0)),
        progress,
        6.0,
        scale_factor,
        Vec::new(),
    )
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_secondary)
                    .child("上下文容量"),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .font_features(tabular.clone())
                    .whitespace_nowrap()
                    .text_color(palette.text_primary)
                    .child(SharedString::from(capacity_str)),
            ),
    );

    if cat_sum > 0 && !cat_segments.is_empty() {
        let mut stacked_fill = div()
            .w(relative(bar_ratio))
            .h_full()
            .rounded(radius::FULL)
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(1.0));
        for seg in &cat_segments {
            let ratio = (seg.tokens as f32 / cat_sum as f32).clamp(0.0, 1.0);
            stacked_fill = stacked_fill.child(div().w(relative(ratio)).h_full().bg(seg.color));
        }
        let stacked_bar = div()
            .relative()
            .w_full()
            .h(px(7.0))
            .rounded(radius::FULL)
            .bg(palette.bg_surface)
            .overflow_hidden()
            .child(stacked_fill);
        let render_cat_item = |seg: &ContextBreakdownSegment| {
            let pct_label = if seg.percent == 0 {
                format!("{} <1%", seg.label)
            } else {
                format!("{} {}%", seg.label, seg.percent)
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .flex_shrink_0()
                        .rounded(px(2.0))
                        .bg(seg.color),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .min_w_0()
                        .truncate()
                        .font_features(tabular.clone())
                        .text_color(palette.text_muted)
                        .child(SharedString::from(pct_label)),
                )
        };
        let mut cats_row = div().relative().w_full().flex().flex_col().gap(px(6.0));
        for pair in cat_segments.chunks(2) {
            let mut row = div().w_full().flex().items_center().gap(px(16.0));
            for seg in pair {
                row = row.child(render_cat_item(seg));
            }
            if pair.len() == 1 {
                row = row.child(div().flex_1().min_w_0());
            }
            cats_row = cats_row.child(row);
        }
        card = card.child(stacked_bar).child(cats_row);
    } else {
        card = card.child(
            div()
                .relative()
                .w_full()
                .h(px(7.0))
                .rounded(radius::FULL)
                .bg(palette.bg_surface)
                .overflow_hidden()
                .child(
                    div()
                        .w(relative(bar_ratio))
                        .h_full()
                        .rounded(radius::FULL)
                        .bg(bar_color),
                ),
        );
    }

    card = card
        .child(
            div()
                .relative()
                .w_full()
                .h(px(1.0))
                .bg(palette.border_subtle),
        )
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child("API 计费"),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .font_features(tabular.clone())
                        .whitespace_nowrap()
                        .text_color(palette.text_primary)
                        .child(SharedString::from(api_cost_str)),
                ),
        );

    if cstoa_used {
        card = card.child(
            div()
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child("CSTOA 积分"),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .font_features(tabular.clone())
                        .whitespace_nowrap()
                        .text_color(palette.accent_ink)
                        .child(SharedString::from(format_thousands_u64(cstoa_points))),
                ),
        );
    }

    let cache_color = if cache_hit_opt.is_some() {
        palette.status_success
    } else {
        palette.text_muted
    };
    card = card.child(
        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_secondary)
                    .child("平均缓存命中率"),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .font_features(tabular.clone())
                    .whitespace_nowrap()
                    .text_color(cache_color)
                    .child(SharedString::from(cache_str)),
            ),
    );

    let open_btn = div()
        .id(if interactive {
            "context-popover-open-insights-btn"
        } else {
            "context-popover-open-insights-btn-exit"
        })
        .relative()
        .rounded(radius::CONTROL)
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            apply_scale(div(), scale::UI_MEDIUM)
                .text_color(palette.accent_ink)
                .child(cjk_inline_label("更多")),
        )
        .child(
            Icon::new(IconName::ChevronRight)
                .size(px(12.0))
                .text_color(palette.accent_ink),
        );
    let open_btn = if interactive {
        let on_open_key = Rc::clone(&on_open_insights);
        open_btn
            .track_focus(open_insights_focus)
            .test_support()
            .a11y_button("context-popover-open-insights-btn", "更多")
            .hover(|s| s.opacity(0.8))
            .on_click(move |_, w, cx| (on_open_insights)(w, cx))
            .on_key_down(move |ev, w, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    (on_open_key)(w, cx);
                }
            })
            .into_any_element()
    } else {
        open_btn.into_any_element()
    };

    card = card
        .child(
            div()
                .relative()
                .w_full()
                .h(px(1.0))
                .bg(palette.border_subtle),
        )
        .child(
            div()
                .relative()
                .w_full()
                .flex()
                .items_center()
                .justify_end()
                .child(open_btn),
        );

    if interactive {
        card.test_support()
            .occlude()
            .a11y_dialog("composer-context-popover-h5jg6d", "上下文容量与会话洞察")
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .into_any_element()
    } else {
        card.into_any_element()
    }
}

pub type SelectModelFn = Rc<dyn Fn(String, String, &mut Window, &mut App)>;
pub type SelectThinkingFn = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type ChangePickerPageFn = Rc<dyn Fn(ModelPickerPage, &mut Window, &mut App)>;
pub type PickerPointerMoveFn = Rc<dyn Fn(&MouseMoveEvent, &mut Window, &mut App)>;

const PICKER_MIN_WIDTH: f32 = 224.0;
const PICKER_MAX_WIDTH: f32 = 320.0;
const PICKER_ROW_HEIGHT: f32 = 32.0;
const PICKER_BACK_HEIGHT: f32 = 28.0;
const PICKER_ROW_GAP: f32 = 2.0;
const PICKER_CARD_CHROME_H: f32 = 10.0; // space::TIGHT (4px) * 2 + 1px border * 2
const PICKER_CARD_CHROME_V: f32 = 10.0; // space::TIGHT (4px) * 2 + 1px border * 2
const PICKER_ROW_PADDING_H: f32 = 16.0; // space::INLINE (8px) * 2

fn shape_text_width(
    text: &str,
    font_size: Pixels,
    weight: FontWeight,
    family: &SharedString,
    window: &Window,
) -> f32 {
    // Custom model metadata may contain line breaks; shape_line only accepts one line.
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let run = TextRun {
                len: line.len(),
                font: Font {
                    family: family.clone(),
                    weight,
                    ..Default::default()
                },
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(
                window
                    .text_system()
                    .shape_line(line.to_owned().into(), font_size, &[run], None)
                    .width,
            )
            .ceil()
        })
        .fold(0.0, f32::max)
}

fn compute_picker_height(
    page: ModelPickerPage,
    model_count: usize,
    thinking_count: usize,
    viewport_height: f32,
) -> f32 {
    let max_height = 440.0_f32.min((viewport_height * 0.6).max(120.0));
    let raw_height = match page {
        ModelPickerPage::Main => 2.0 * PICKER_ROW_HEIGHT + PICKER_ROW_GAP + PICKER_CARD_CHROME_V,
        ModelPickerPage::Models => {
            let rows = model_count.max(1) as f32;
            PICKER_BACK_HEIGHT
                + PICKER_ROW_GAP
                + 1.0
                + PICKER_ROW_GAP
                + rows * PICKER_ROW_HEIGHT
                + (rows - 1.0).max(0.0) * PICKER_ROW_GAP
                + PICKER_CARD_CHROME_V
        }
        ModelPickerPage::Thinking => {
            let rows = thinking_count.max(1) as f32;
            PICKER_BACK_HEIGHT
                + PICKER_ROW_GAP
                + 1.0
                + PICKER_ROW_GAP
                + rows * PICKER_ROW_HEIGHT
                + (rows - 1.0).max(0.0) * PICKER_ROW_GAP
                + PICKER_CARD_CHROME_V
        }
    };
    raw_height.min(max_height).ceil()
}

#[allow(clippy::too_many_arguments)]
fn measure_model_picker_dimensions(
    page: ModelPickerPage,
    scoped_models: &[ModelChoiceDto],
    current_model_label: &str,
    thinking_levels: &[String],
    current_thinking: &str,
    viewport_width: f32,
    viewport_height: f32,
    window: &Window,
    cx: &App,
) -> (f32, f32) {
    let ui_family = DesktopThemeGlobal::current(cx).ui_font_family;
    let max_width = (viewport_width - 32.0).max(180.0);
    let effective_thinking_count = if thinking_levels.is_empty() {
        4
    } else {
        thinking_levels.len()
    };

    let raw_width = match page {
        ModelPickerPage::Main => {
            let model_key_w = shape_text_width(
                "模型",
                scale::CAPTION_MEDIUM.font_size,
                scale::CAPTION_MEDIUM.weight,
                &ui_family,
                window,
            );
            let model_val_w = shape_text_width(
                current_model_label,
                scale::CAPTION_MEDIUM.font_size,
                scale::CAPTION_MEDIUM.weight,
                &ui_family,
                window,
            )
            .min(180.0);
            let think_key_w = shape_text_width(
                "思考强度",
                scale::CAPTION_MEDIUM.font_size,
                scale::CAPTION_MEDIUM.weight,
                &ui_family,
                window,
            );
            let think_val_w = shape_text_width(
                thinking_level_label(current_thinking),
                scale::CAPTION_MEDIUM.font_size,
                scale::CAPTION_MEDIUM.weight,
                &ui_family,
                window,
            );
            // Row chrome: left/right padding (16) + min gap (12) + xs gap (4) + 13px chevron + card chrome (10)
            let row_chrome = PICKER_ROW_PADDING_H + 12.0 + 4.0 + 13.0 + PICKER_CARD_CHROME_H + 4.0;
            let needed = (model_key_w + model_val_w).max(think_key_w + think_val_w) + row_chrome;
            needed.clamp(PICKER_MIN_WIDTH, PICKER_MAX_WIDTH)
        }
        ModelPickerPage::Models => {
            let back_w = PICKER_ROW_PADDING_H
                + 13.0
                + 4.0
                + shape_text_width(
                    "返回",
                    scale::CAPTION_MEDIUM.font_size,
                    scale::CAPTION_MEDIUM.weight,
                    &ui_family,
                    window,
                )
                + PICKER_CARD_CHROME_H;
            let rows_w = if scoped_models.is_empty() {
                shape_text_width(
                    "暂无已就绪模型",
                    scale::CAPTION.font_size,
                    scale::CAPTION.weight,
                    &ui_family,
                    window,
                ) + PICKER_ROW_PADDING_H
                    + PICKER_CARD_CHROME_H
            } else {
                scoped_models
                    .iter()
                    .map(|m| {
                        let label = if m.name.trim().is_empty() {
                            m.id.as_str()
                        } else {
                            m.name.as_str()
                        };
                        let label_w = shape_text_width(
                            label,
                            scale::CAPTION_MEDIUM.font_size,
                            scale::CAPTION_MEDIUM.weight,
                            &ui_family,
                            window,
                        );
                        let provider_w = shape_text_width(
                            &m.provider,
                            scale::CAPTION.font_size,
                            scale::CAPTION.weight,
                            &ui_family,
                            window,
                        );
                        // Row chrome: row px (16) + between gap (12) + xs gap (4) + 13px check slot + card chrome (10) + safety (4)
                        label_w
                            + provider_w
                            + PICKER_ROW_PADDING_H
                            + 12.0
                            + 4.0
                            + 13.0
                            + PICKER_CARD_CHROME_H
                            + 4.0
                    })
                    .fold(0.0_f32, f32::max)
            };
            rows_w.max(back_w).clamp(PICKER_MIN_WIDTH, PICKER_MAX_WIDTH)
        }
        ModelPickerPage::Thinking => {
            let fallback = ["low", "medium", "high", "max"];
            let rows_w = if thinking_levels.is_empty() {
                fallback
                    .iter()
                    .map(|lv| {
                        shape_text_width(
                            thinking_level_label(lv),
                            scale::CAPTION_MEDIUM.font_size,
                            scale::CAPTION_MEDIUM.weight,
                            &ui_family,
                            window,
                        )
                    })
                    .fold(0.0_f32, f32::max)
            } else {
                thinking_levels
                    .iter()
                    .map(|lv| {
                        shape_text_width(
                            thinking_level_label(lv),
                            scale::CAPTION_MEDIUM.font_size,
                            scale::CAPTION_MEDIUM.weight,
                            &ui_family,
                            window,
                        )
                    })
                    .fold(0.0_f32, f32::max)
            };
            (rows_w + PICKER_ROW_PADDING_H + 12.0 + 13.0 + PICKER_CARD_CHROME_H + 4.0)
                .clamp(PICKER_MIN_WIDTH, PICKER_MAX_WIDTH)
        }
    };

    let height = compute_picker_height(
        page,
        scoped_models.len(),
        effective_thinking_count,
        viewport_height,
    );
    (raw_width.min(max_width).ceil(), height)
}

/// Deterministic fallback formula used in pure unit tests without a GPUI text system.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compute_model_picker_dimensions(
    page: ModelPickerPage,
    scoped_models: &[ModelChoiceDto],
    thinking_count: usize,
    viewport_width: f32,
    viewport_height: f32,
) -> (f32, f32) {
    let max_width = (viewport_width - 32.0).max(180.0);
    let raw_width = match page {
        ModelPickerPage::Main | ModelPickerPage::Thinking => PICKER_MIN_WIDTH,
        ModelPickerPage::Models => {
            let longest_px = scoped_models
                .iter()
                .map(|m| {
                    let label = if m.name.trim().is_empty() {
                        m.id.as_str()
                    } else {
                        m.name.as_str()
                    };
                    let label_w = label.chars().fold(0.0_f32, |acc, ch| {
                        acc + if ch.is_ascii() { 7.2 } else { 12.5 }
                    });
                    let provider_w = m.provider.chars().fold(0.0_f32, |acc, ch| {
                        acc + if ch.is_ascii() { 6.2 } else { 11.0 }
                    });
                    label_w
                        + provider_w
                        + PICKER_ROW_PADDING_H
                        + 12.0
                        + 4.0
                        + 13.0
                        + PICKER_CARD_CHROME_H
                        + 4.0
                })
                .fold(0.0_f32, f32::max);
            longest_px.clamp(PICKER_MIN_WIDTH, PICKER_MAX_WIDTH)
        }
    };

    let height = compute_picker_height(page, scoped_models.len(), thinking_count, viewport_height);
    (raw_width.min(max_width).ceil(), height)
}

#[allow(clippy::too_many_arguments)]
fn measure_model_picker_dimensions_cached(
    page: ModelPickerPage,
    scoped_models: &[ModelChoiceDto],
    current_model_label: &str,
    thinking_levels: &[String],
    current_thinking: &str,
    viewport_width: f32,
    viewport_height: f32,
    window: &mut Window,
    cx: &mut App,
) -> (f32, f32) {
    let ui_family = DesktopThemeGlobal::current(cx).ui_font_family;
    let mut hasher = DefaultHasher::new();
    match page {
        ModelPickerPage::Main => 0u8,
        ModelPickerPage::Models => 1u8,
        ModelPickerPage::Thinking => 2u8,
    }
    .hash(&mut hasher);
    ui_family.as_ref().hash(&mut hasher);
    window.scale_factor().to_bits().hash(&mut hasher);
    viewport_width.round().to_bits().hash(&mut hasher);
    viewport_height.round().to_bits().hash(&mut hasher);
    match page {
        ModelPickerPage::Main => {
            current_model_label.hash(&mut hasher);
            current_thinking.hash(&mut hasher);
        }
        ModelPickerPage::Models => {
            scoped_models.len().hash(&mut hasher);
            for m in scoped_models {
                m.provider.hash(&mut hasher);
                m.id.hash(&mut hasher);
                m.name.hash(&mut hasher);
            }
        }
        ModelPickerPage::Thinking => {
            thinking_levels.hash(&mut hasher);
        }
    }
    let key_hash = hasher.finish();

    #[derive(Clone, Default)]
    struct DimCache {
        last_hash: std::cell::Cell<u64>,
        last_dims: std::cell::Cell<(f32, f32)>,
        valid: std::cell::Cell<bool>,
    }
    let cache_id = gpui_kit::ElementId::NamedChild(
        std::sync::Arc::new(gpui_kit::ElementId::View(window.current_view())),
        "model-picker-dim-cache".into(),
    );
    let cache = window.use_keyed_state(cache_id, cx, |_, _| DimCache::default());
    let state = cache.read(cx);
    if state.valid.get() && state.last_hash.get() == key_hash {
        return state.last_dims.get();
    }
    let dims = measure_model_picker_dimensions(
        page,
        scoped_models,
        current_model_label,
        thinking_levels,
        current_thinking,
        viewport_width,
        viewport_height,
        window,
        cx,
    );
    state.last_hash.set(key_hash);
    state.last_dims.set(dims);
    state.valid.set(true);
    dims
}

/// Renders the compact two-level model & thinking strength popover (`cst-pilot-desktop.pen` 「01 · 工作台」
/// `Av2qG` / `d8zzg` + secondary thinking strength list `L7GWjV`, highest level `Max`).
#[allow(clippy::too_many_arguments)]
pub fn render_model_picker_popover(
    interactive: bool,
    progress: f32,
    open_epoch: u64,
    page: ModelPickerPage,
    highlighted_idx: usize,
    kbd_style: KeyboardFocusStyleDto,
    kbd_active: bool,
    kbd_tracker: KbdDynamicBoundsTracker,
    scroll_handle: &gpui_kit::ScrollHandle,
    smooth_scroll: &SmoothWheelController,
    thinking_scroll_handle: &gpui_kit::ScrollHandle,
    thinking_smooth_scroll: &SmoothWheelController,
    scoped_models: &[ModelChoiceDto],
    current_provider: &str,
    current_model_id: &str,
    current_model_label: &str,
    thinking_levels: &[String],
    current_thinking: &str,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    on_goto_page: ChangePickerPageFn,
    on_select_model: SelectModelFn,
    on_select_thinking: SelectThinkingFn,
    on_mouse_move: PickerPointerMoveFn,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    kbd_tracker.clear();
    let viewport = window.viewport_size();
    let (target_width, target_height) = measure_model_picker_dimensions_cached(
        page,
        scoped_models,
        current_model_label,
        thinking_levels,
        current_thinking,
        f32::from(viewport.width).max(360.0),
        f32::from(viewport.height).max(360.0),
        window,
        cx,
    );
    let anim_width = motion::snap_device_px(
        transition(
            SharedString::from(format!("model-picker-resize-w-{open_epoch}")),
            target_width,
            Transition::new(motion::RESIZE).ease(motion::ease_out()),
            window,
            cx,
        ),
        scale_factor,
    );
    let anim_height = motion::snap_device_px(
        transition(
            SharedString::from(format!("model-picker-resize-h-{open_epoch}")),
            target_height,
            Transition::new(motion::RESIZE).ease(motion::ease_out()),
            window,
            cx,
        ),
        scale_factor,
    );

    struct PickerSlideState {
        last_epoch: u64,
        last_page: ModelPickerPage,
        slide: motion::PageSlide,
    }
    let slide_key = gpui_kit::ElementId::NamedChild(
        std::sync::Arc::new(gpui_kit::ElementId::View(window.current_view())),
        "model-picker-page-slide".into(),
    );
    let slide_state = window.use_keyed_state(slide_key, cx, |_, _| PickerSlideState {
        last_epoch: open_epoch,
        last_page: page,
        slide: motion::PageSlide::default(),
    });
    let (slide_opacity, slide_dx) = slide_state.update(cx, |st, cx| {
        if st.last_epoch != open_epoch {
            st.last_epoch = open_epoch;
            st.last_page = page;
            st.slide = motion::PageSlide::default();
        } else if st.last_page != page {
            let dir = if page == ModelPickerPage::Main {
                -1.0
            } else {
                1.0
            };
            st.last_page = page;
            st.slide.start(dir, cx);
        }
        st.slide.sample(window, cx)
    });

    let card = motion::apply_popover_motion(
        render_frosted_surface(
            if interactive {
                "composer-model-picker-d8zzg"
            } else {
                "composer-model-picker-d8zzg-exit"
            },
            FrostedGlassSpec::popover(palette).with_opacity(progress),
            palette.bg_glass,
            transparency_enabled,
            scale_factor,
        )
        .w(px(anim_width))
        .h(px(anim_height))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_hairline),
        progress,
        6.0,
        scale_factor,
        Vec::new(),
    );

    // Anchor inner content to the fixed bottom-right corner at its target dimensions so only the
    // outer border/background resizes between pages while content glides cleanly with `PageSlide`.
    let inner_w = (target_width - PICKER_CARD_CHROME_H).max(1.0);
    let inner_h = (target_height - PICKER_CARD_CHROME_V).max(1.0);
    let mut page_body = div()
        .absolute()
        .right(space::TIGHT - slide_dx)
        .bottom(space::TIGHT)
        .opacity(slide_opacity)
        .w(px(inner_w))
        .h(px(inner_h))
        .flex()
        .flex_col()
        .gap(space::MICRO);

    let active_kbd_spec = if interactive && kbd_active {
        match page {
            ModelPickerPage::Main => Some(KbdDynamicSpec::row(format!(
                "main-{}",
                highlighted_idx.min(1)
            ))),
            ModelPickerPage::Models if !scoped_models.is_empty() => Some(KbdDynamicSpec::row(
                format!("model-{}", highlighted_idx.min(scoped_models.len() - 1)),
            )),
            ModelPickerPage::Thinking => {
                let len = effective_thinking_levels(thinking_levels).len();
                (len > 0).then(|| {
                    KbdDynamicSpec::row(format!("thinking-{}", highlighted_idx.min(len - 1)))
                })
            }
            _ => None,
        }
    } else {
        None
    };

    match page {
        ModelPickerPage::Main => {
            let goto_m = Rc::clone(&on_goto_page);
            let goto_t = Rc::clone(&on_goto_page);
            let tr_m = kbd_tracker.clone();
            let tr_t = kbd_tracker.clone();
            let models_row = apply_scale(div(), scale::CAPTION_MEDIUM)
                .id(if interactive {
                    "model-picker-goto-models"
                } else {
                    "model-picker-goto-models-exit"
                })
                .relative()
                .h(height::CONTROL)
                .px(space::INLINE)
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .child(
                    div()
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("模型")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::TIGHT)
                        .min_w_0()
                        .child(
                            div()
                                .max_w(px(180.0))
                                .truncate()
                                .text_color(palette.text_secondary)
                                .child(SharedString::from(current_model_label.to_owned())),
                        )
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(icon::SM)
                                .text_color(palette.text_muted),
                        ),
                );
            let thinking_row = apply_scale(div(), scale::CAPTION_MEDIUM)
                .id(if interactive {
                    "model-picker-goto-thinking"
                } else {
                    "model-picker-goto-thinking-exit"
                })
                .relative()
                .h(height::CONTROL)
                .px(space::INLINE)
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .child(
                    div()
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("思考强度")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::TIGHT)
                        .child(
                            div()
                                .text_color(palette.text_secondary)
                                .child(thinking_level_label(current_thinking)),
                        )
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(icon::SM)
                                .text_color(palette.text_muted),
                        ),
                );
            page_body = page_body
                .child(if interactive {
                    models_row
                        .test_support()
                        .a11y_menuitem(
                            "model-picker-goto-models",
                            format!("模型：{current_model_label}"),
                        )
                        .hover(move |s| {
                            if kbd_active {
                                s
                            } else {
                                s.bg(palette.bg_item_hover)
                            }
                        })
                        .on_click(move |_, w, cx| (goto_m)(ModelPickerPage::Models, w, cx))
                        .on_prepaint(move |bounds, _, _| tr_m.set("main-0", bounds))
                        .into_any_element()
                } else {
                    models_row.into_any_element()
                })
                .child(if interactive {
                    thinking_row
                        .test_support()
                        .a11y_menuitem(
                            "model-picker-goto-thinking",
                            format!("思考强度：{}", thinking_level_label(current_thinking)),
                        )
                        .hover(move |s| {
                            if kbd_active {
                                s
                            } else {
                                s.bg(palette.bg_item_hover)
                            }
                        })
                        .on_click(move |_, w, cx| (goto_t)(ModelPickerPage::Thinking, w, cx))
                        .on_prepaint(move |bounds, _, _| tr_t.set("main-1", bounds))
                        .into_any_element()
                } else {
                    thinking_row.into_any_element()
                });
        }
        ModelPickerPage::Models => {
            let back = Rc::clone(&on_goto_page);
            let back_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
                .id(if interactive {
                    "model-picker-back-btn"
                } else {
                    "model-picker-back-btn-exit"
                })
                .relative()
                .h(height::COMPACT)
                .px(space::INLINE)
                .text_color(palette.text_secondary)
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .child(Icon::new(IconName::ChevronLeft).size(icon::SM))
                .child(cjk_inline_label("返回"));
            page_body = page_body
                .child(if interactive {
                    back_btn
                        .test_support()
                        .a11y_button("model-picker-back-btn", "返回上级菜单")
                        .hover(|s| s.text_color(palette.text_primary))
                        .on_click(move |_, w, cx| (back)(ModelPickerPage::Main, w, cx))
                        .into_any_element()
                } else {
                    back_btn.into_any_element()
                })
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .flex_shrink_0()
                        .bg(palette.border_subtle),
                );

            let mut scroll = div()
                .id(if interactive {
                    "model-picker-models-scroll"
                } else {
                    "model-picker-models-scroll-exit"
                })
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(space::MICRO);
            if interactive {
                scroll = scroll.track_scroll(scroll_handle).overflow_y_scroll();
            } else {
                scroll = scroll.track_scroll(scroll_handle).overflow_hidden();
            }

            if scoped_models.is_empty() {
                scroll = scroll.child(
                    apply_scale(div(), scale::CAPTION)
                        .px(space::INLINE)
                        .py(space::INLINE)
                        .text_color(palette.text_muted)
                        .child("暂无已就绪模型"),
                );
            } else {
                for (idx, m) in scoped_models.iter().enumerate() {
                    let is_cur = m.provider == current_provider && m.id == current_model_id;
                    let prov = m.provider.clone();
                    let prov_display = SharedString::from(m.provider.clone());
                    let mid = m.id.clone();
                    let sel_fn = Rc::clone(&on_select_model);
                    let tr_row = kbd_tracker.clone();
                    let key_row = SharedString::from(format!("model-{idx}"));
                    let label = if m.name.trim().is_empty() {
                        m.id.clone()
                    } else {
                        m.name.clone()
                    };
                    let opt_id = SharedString::from(format!("model-option-{prov}-{mid}"));
                    let row = apply_scale(div(), scale::CAPTION_MEDIUM)
                        .id(if interactive {
                            opt_id.clone()
                        } else {
                            SharedString::from(format!("model-option-{prov}-{mid}-exit"))
                        })
                        .h(height::CONTROL)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .bg(if is_cur {
                            palette.bg_item_active
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .text_color(palette.text_primary)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::INLINE)
                        .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::TIGHT)
                                .flex_shrink_0()
                                .child(
                                    apply_scale(div(), scale::CAPTION)
                                        .text_color(palette.text_muted)
                                        .child(prov_display),
                                )
                                .children(is_cur.then(|| {
                                    Icon::new(IconName::Check)
                                        .size(icon::SM)
                                        .text_color(palette.accent_ink)
                                })),
                        );
                    scroll = scroll.child(if interactive {
                        let hover_bg = if is_cur {
                            palette.bg_item_active
                        } else {
                            palette.bg_item_hover
                        };
                        row.test_support()
                            .a11y_listitem(opt_id, format!("{prov} · {label}"), is_cur)
                            .hover(move |s| if kbd_active { s } else { s.bg(hover_bg) })
                            .on_click(move |_, w, cx| {
                                (sel_fn)(prov.clone(), mid.clone(), w, cx);
                            })
                            .on_prepaint(move |bounds, _, _| tr_row.set(key_row.clone(), bounds))
                            .into_any_element()
                    } else {
                        row.into_any_element()
                    });
                }
            }
            page_body = page_body.child(if interactive {
                smooth_wheel_scroll(scroll_handle, smooth_scroll, cx.reduce_motion(), scroll)
                    .into_any_element()
            } else {
                scroll.into_any_element()
            });
        }
        ModelPickerPage::Thinking => {
            let back = Rc::clone(&on_goto_page);
            let back_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
                .id(if interactive {
                    "thinking-picker-back-btn"
                } else {
                    "thinking-picker-back-btn-exit"
                })
                .relative()
                .h(height::COMPACT)
                .px(space::INLINE)
                .text_color(palette.text_secondary)
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .child(Icon::new(IconName::ChevronLeft).size(icon::SM))
                .child(cjk_inline_label("返回"));
            page_body = page_body
                .child(if interactive {
                    back_btn
                        .test_support()
                        .a11y_button("thinking-picker-back-btn", "返回上级菜单")
                        .hover(|s| s.text_color(palette.text_primary))
                        .on_click(move |_, w, cx| (back)(ModelPickerPage::Main, w, cx))
                        .into_any_element()
                } else {
                    back_btn.into_any_element()
                })
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .flex_shrink_0()
                        .bg(palette.border_subtle),
                );

            let levels = effective_thinking_levels(thinking_levels);
            let mut list = div()
                .id(if interactive {
                    "thinking-picker-list-l7gwjv"
                } else {
                    "thinking-picker-list-l7gwjv-exit"
                })
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(space::MICRO);
            if interactive {
                list = list
                    .track_scroll(thinking_scroll_handle)
                    .overflow_y_scroll();
            } else {
                list = list.track_scroll(thinking_scroll_handle).overflow_hidden();
            }

            for (idx, lv) in levels.iter().enumerate() {
                let is_cur = lv.eq_ignore_ascii_case(current_thinking);
                let lv_owned = lv.clone();
                let sel_fn = Rc::clone(&on_select_thinking);
                let tr_row = kbd_tracker.clone();
                let key_row = SharedString::from(format!("thinking-{idx}"));
                let opt_id =
                    SharedString::from(format!("thinking-option-{}", lv.to_ascii_lowercase()));
                let lv_label = thinking_level_label(lv);
                let mut row = apply_scale(div(), scale::CAPTION_MEDIUM)
                    .id(if interactive {
                        opt_id.clone()
                    } else {
                        SharedString::from(format!(
                            "thinking-option-{}-exit",
                            lv.to_ascii_lowercase()
                        ))
                    })
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .bg(if is_cur {
                        palette.bg_item_active
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(thinking_level_label(lv));
                if is_cur {
                    row = row.child(
                        Icon::new(IconName::Check)
                            .size(icon::SM)
                            .text_color(palette.accent_ink),
                    );
                }
                let hover_bg = if is_cur {
                    palette.bg_item_active
                } else {
                    palette.bg_item_hover
                };
                list = list.child(if interactive {
                    row.test_support()
                        .a11y_listitem(opt_id, lv_label, is_cur)
                        .hover(move |s| if kbd_active { s } else { s.bg(hover_bg) })
                        .on_click(move |_, w, cx| {
                            (sel_fn)(lv_owned.clone(), w, cx);
                        })
                        .on_prepaint(move |bounds, _, _| tr_row.set(key_row.clone(), bounds))
                        .into_any_element()
                } else {
                    row.into_any_element()
                });
            }
            page_body = page_body.child(if interactive {
                smooth_wheel_scroll(
                    thinking_scroll_handle,
                    thinking_smooth_scroll,
                    cx.reduce_motion(),
                    list.test_support(),
                )
                .into_any_element()
            } else {
                list.into_any_element()
            });
        }
    }

    if interactive {
        page_body = page_body.child(render_gliding_dynamic_indicator(
            "composer-model-picker",
            kbd_style,
            active_kbd_spec,
            kbd_tracker,
            palette,
            window,
            cx,
        ));
    }

    let card = card.child(
        div()
            .relative()
            .size_full()
            .rounded(radius::ROW)
            .overflow_hidden()
            .child(page_body),
    );
    if interactive {
        card.test_support()
            .occlude()
            .a11y_dialog("composer-model-picker-d8zzg", "模型与思考强度选择")
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(move |ev, w, cx| (on_mouse_move)(ev, w, cx))
            .on_click(|_, _, cx| cx.stop_propagation())
            .into_any_element()
    } else {
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model(id: &str, name: &str) -> ModelChoiceDto {
        serde_json::from_value(serde_json::json!({
            "provider": "cstoa",
            "id": id,
            "name": name,
            "reasoning": true,
            "thinkingLevels": ["low", "medium", "high"],
            "contextWindow": 128000,
            "catalogPresent": true,
            "credentialReady": true
        }))
        .expect("valid sample ModelChoiceDto")
    }

    #[test]
    fn model_picker_dimensions_match_web_height_cap_and_stable_width() {
        let short_models = vec![sample_model("m1", "Mini"), sample_model("m2", "Flash")];
        let (mw, mh) =
            compute_model_picker_dimensions(ModelPickerPage::Main, &short_models, 4, 1280.0, 800.0);
        let (tw, th) = compute_model_picker_dimensions(
            ModelPickerPage::Thinking,
            &short_models,
            4,
            1280.0,
            800.0,
        );
        assert_eq!(mw, 224.0);
        assert_eq!(tw, 224.0);
        assert_eq!(mh, 76.0);
        assert!(th > mh);

        let many_models: Vec<ModelChoiceDto> = (0..25)
            .map(|i| sample_model(&format!("m{i}"), "DeepSeek V4.1 Long Display Name"))
            .collect();
        let (lw, lh) = compute_model_picker_dimensions(
            ModelPickerPage::Models,
            &many_models,
            4,
            1280.0,
            600.0,
        );
        assert!((224.0..=320.0).contains(&lw));
        // Capped at min(440, 60vh) = 360px when viewport height is 600px
        assert_eq!(lh, 360.0);
    }

    #[test]
    fn compact_tokens_and_real_context_breakdown_segments_match_insights_spec() {
        assert_eq!(format_compact_tokens(850), "850");
        assert_eq!(format_compact_tokens(10_320), "10.3k");
        assert_eq!(format_compact_tokens(68_400), "68.4k");
        assert_eq!(format_compact_tokens(256_000), "256k");
        assert_eq!(format_compact_tokens(1_250_000), "1.25M");

        let light = DesktopPalette::light();
        let bd = serde_json::json!({
            "system": 2000,
            "toolDefinitions": 3000,
            "skills": 1500,
            "hooks": 0,
            "compactionSummary": 0,
            "branchSummary": 500,
            "messages": 8000,
            "thinking": 1000,
            "toolCalls": 500,
            "toolResults": 3500
        });
        let (segs, total) = collect_context_breakdown_segments(Some(&bd), &light);
        assert_eq!(total, 20_000);
        let keys: Vec<&str> = segs.iter().map(|s| s.key).collect();
        assert_eq!(
            keys,
            vec![
                "system",
                "toolDefinitions",
                "skills",
                "branchSummary",
                "messages",
                "thinking",
                "toolCalls",
                "toolResults",
            ]
        );
        let colors = ContextCategoryColors::for_palette(&light);
        assert_eq!(segs[0].color, colors.system);
        assert_ne!(segs[0].color, colors.hooks);
        assert_eq!(segs[2].color, colors.skills);
        assert_eq!(segs.last().unwrap().color, light.accent_solid);
    }
}

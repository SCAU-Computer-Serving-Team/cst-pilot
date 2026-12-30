use std::rc::Rc;

use cst_client::{ChannelModeDto, KeyboardFocusStyleDto, TitleGenerationFailedEventDto};
use gpui::{KeyDownEvent, MouseMoveEvent};
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{ElementExt as _, Icon};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::shell::modal_view::{ModalShell, ModalWidth};
use crate::theme::kbd_focus::{
    KbdBoundsTracker, KbdControlSpec, KbdRailPlacement, KbdTone, pointer_moved_past_threshold,
    render_gliding_control_indicator,
};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, icon, motion, radius, scale, space,
};

pub(crate) const AI_RENAME_BATCH_CONCURRENCY: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TitleFailureItem {
    pub session_id: String,
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleFailureKind {
    #[allow(dead_code)]
    Automatic,
    ManualSingle,
    ManualBatch {
        succeeded: usize,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct TitleFailureModalState {
    pub kind: TitleFailureKind,
    pub items: Vec<TitleFailureItem>,
    pub prior_focus: Option<FocusHandle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TitleFailureDialogCopy {
    pub heading: String,
    pub lead: String,
    pub rows: Vec<(String, String)>,
}

fn sanitize_failure_text(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim().replace('！', "。");
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed
    }
}

fn normalize_session_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "新对话".to_owned()
    } else {
        trimmed.to_owned()
    }
}

impl TitleFailureModalState {
    #[allow(dead_code)]
    pub(crate) fn from_automatic_events(
        events: &[TitleGenerationFailedEventDto],
        prior_focus: Option<FocusHandle>,
    ) -> Option<Self> {
        if events.is_empty() {
            return None;
        }
        let items = events
            .iter()
            .map(|ev| TitleFailureItem {
                session_id: ev.session_id.clone(),
                title: normalize_session_title(&ev.title),
                reason: sanitize_failure_text(&ev.reason, "自动生成会话标题失败，请稍后重试。"),
            })
            .collect();
        Some(Self {
            kind: TitleFailureKind::Automatic,
            items,
            prior_focus,
        })
    }

    pub(crate) fn manual_single(
        session_id: String,
        title: String,
        reason: String,
        prior_focus: Option<FocusHandle>,
    ) -> Self {
        Self {
            kind: TitleFailureKind::ManualSingle,
            items: vec![TitleFailureItem {
                session_id,
                title: normalize_session_title(&title),
                reason: sanitize_failure_text(&reason, "生成会话标题失败，请稍后重试。"),
            }],
            prior_focus,
        }
    }

    pub(crate) fn manual_batch(
        total: usize,
        items: Vec<TitleFailureItem>,
        prior_focus: Option<FocusHandle>,
    ) -> Self {
        let normalized: Vec<TitleFailureItem> = items
            .into_iter()
            .map(|item| TitleFailureItem {
                session_id: item.session_id,
                title: normalize_session_title(&item.title),
                reason: sanitize_failure_text(&item.reason, "生成会话标题失败，请稍后重试。"),
            })
            .collect();
        let succeeded = total.saturating_sub(normalized.len());
        Self {
            kind: TitleFailureKind::ManualBatch { succeeded },
            items: normalized,
            prior_focus,
        }
    }

    pub(crate) fn merge_from(&mut self, incoming: Self) {
        for item in incoming.items {
            let duplicate = self.items.iter().any(|existing| {
                if !item.session_id.is_empty() && !existing.session_id.is_empty() {
                    existing.session_id == item.session_id && existing.reason == item.reason
                } else {
                    existing.title == item.title && existing.reason == item.reason
                }
            });
            if !duplicate {
                self.items.push(item);
            }
        }
        self.kind = match (self.kind, incoming.kind) {
            (TitleFailureKind::Automatic, TitleFailureKind::Automatic) => {
                TitleFailureKind::Automatic
            }
            (
                TitleFailureKind::ManualBatch { succeeded: a },
                TitleFailureKind::ManualBatch { succeeded: b },
            ) => TitleFailureKind::ManualBatch {
                succeeded: a.saturating_add(b),
            },
            (TitleFailureKind::ManualBatch { succeeded }, _)
            | (_, TitleFailureKind::ManualBatch { succeeded }) => {
                TitleFailureKind::ManualBatch { succeeded }
            }
            (TitleFailureKind::ManualSingle, TitleFailureKind::ManualSingle)
            | (TitleFailureKind::ManualSingle, TitleFailureKind::Automatic)
            | (TitleFailureKind::Automatic, TitleFailureKind::ManualSingle) => {
                if self.items.len() > 1 {
                    TitleFailureKind::ManualBatch { succeeded: 0 }
                } else {
                    TitleFailureKind::ManualSingle
                }
            }
        };
    }
}

/// Builds calm, direct Chinese dialog copy for single or batch title generation failures
/// following `DESIGN.md` (no exclamation marks, no raw codes).
pub(crate) fn format_title_failure_dialog_copy(
    kind: TitleFailureKind,
    items: &[TitleFailureItem],
) -> TitleFailureDialogCopy {
    match kind {
        TitleFailureKind::Automatic => {
            if items.len() <= 1 {
                let item = items.first();
                let title = item.map(|i| i.title.as_str()).unwrap_or("新对话");
                let reason = item
                    .map(|i| i.reason.as_str())
                    .unwrap_or("自动生成会话标题失败，请稍后重试。");
                TitleFailureDialogCopy {
                    heading: "自动命名失败".to_owned(),
                    lead: format!("会话「{title}」未能自动生成标题：{reason}"),
                    rows: Vec::new(),
                }
            } else {
                TitleFailureDialogCopy {
                    heading: "自动命名失败".to_owned(),
                    lead: format!("以下 {} 个会话未能自动生成标题：", items.len()),
                    rows: items
                        .iter()
                        .map(|i| (i.title.clone(), i.reason.clone()))
                        .collect(),
                }
            }
        }
        TitleFailureKind::ManualSingle => {
            if items.len() > 1 {
                return TitleFailureDialogCopy {
                    heading: "AI 重命名失败".to_owned(),
                    lead: format!("以下 {} 个会话未能生成标题：", items.len()),
                    rows: items
                        .iter()
                        .map(|i| (i.title.clone(), i.reason.clone()))
                        .collect(),
                };
            }
            let item = items.first();
            let title = item.map(|i| i.title.as_str()).unwrap_or("新对话");
            let reason = item
                .map(|i| i.reason.as_str())
                .unwrap_or("生成会话标题失败，请稍后重试。");
            TitleFailureDialogCopy {
                heading: "AI 重命名失败".to_owned(),
                lead: format!("未能为会话「{title}」生成标题：{reason}"),
                rows: Vec::new(),
            }
        }
        TitleFailureKind::ManualBatch { succeeded } => {
            let failed = items.len();
            if failed == 1 && succeeded == 0 {
                let item = &items[0];
                return TitleFailureDialogCopy {
                    heading: "AI 重命名失败".to_owned(),
                    lead: format!("未能为会话「{}」生成标题：{}", item.title, item.reason),
                    rows: Vec::new(),
                };
            }
            let heading = if succeeded > 0 {
                "部分会话 AI 重命名失败".to_owned()
            } else {
                "AI 重命名失败".to_owned()
            };
            let lead = if succeeded > 0 {
                format!("已完成 {succeeded} 个会话，以下 {failed} 个会话未能生成标题：")
            } else {
                format!("以下 {failed} 个会话未能生成标题：")
            };
            TitleFailureDialogCopy {
                heading,
                lead,
                rows: items
                    .iter()
                    .map(|i| (i.title.clone(), i.reason.clone()))
                    .collect(),
            }
        }
    }
}

/// Advances the consumed sequence cursor for background `title_generation_failed` SSE events.
/// While `ChannelModeDto::WebActive` is active, advances the cursor silently so returning to
/// desktop never replays stale errors handled on the web client.
pub(crate) fn consume_pending_title_failures(
    channel_mode: ChannelModeDto,
    last_seq: &mut u64,
    revision: u64,
    events: &[TitleGenerationFailedEventDto],
) -> Vec<TitleGenerationFailedEventDto> {
    if revision == *last_seq {
        return Vec::new();
    }
    let prev_seq = *last_seq;
    *last_seq = revision;
    if channel_mode == ChannelModeDto::WebActive {
        return Vec::new();
    }
    events
        .iter()
        .filter(|ev| ev.seq > prev_seq && ev.automatic)
        .cloned()
        .collect()
}

/// Formats a concise single-line top notice for background automatic title-generation failures
/// so background errors never interrupt typing with a fullscreen modal.
pub(crate) fn format_automatic_title_failure_notice(
    events: &[TitleGenerationFailedEventDto],
) -> Option<String> {
    let first = events.first()?;
    let reason = sanitize_failure_text(&first.reason, "自动生成会话标题失败，请稍后重试。");
    if events.len() == 1 {
        let title = normalize_session_title(&first.title);
        Some(format!("自动命名失败（{title}）：{reason}"))
    } else {
        Some(format!("{} 个会话自动命名失败：{reason}", events.len()))
    }
}

/// Renders the centered `384px` `K3x72` frosted-glass failure modal for manual/batch `AI 重命名`
/// errors, matching `render_missing_key_dialog`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_title_failure_dialog(
    state: &TitleFailureModalState,
    scrim_progress: f32,
    kbd_style: KeyboardFocusStyleDto,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    trap_focus: &FocusHandle,
    ok_focus: &FocusHandle,
    list_scroll: &gpui::ScrollHandle,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let copy = format_title_failure_dialog_copy(state.kind, &state.items);
    let on_dismiss = Rc::new(on_dismiss);

    let kbd_state = window.use_keyed_state("title-failure-kbd-state", cx, |_, _| {
        (true, None::<gpui::Point<gpui::Pixels>>)
    });
    let (kbd_active, _) = *kbd_state.read(cx);
    let tracker = KbdBoundsTracker::<1>::new();
    let tracker_ok = tracker.clone();
    let kbd_move = kbd_state.clone();
    let kbd_key = kbd_state.clone();
    let kbd_click = kbd_state.clone();

    let key_dismiss = Rc::clone(&on_dismiss);
    let click_dismiss = Rc::clone(&on_dismiss);

    let kbd_overlay = render_gliding_control_indicator(
        "title-failure-dialog",
        kbd_style,
        (kbd_active && ok_focus.is_focused(window)).then_some(KbdControlSpec {
            slot: 0,
            corner_radius: 4.0,
            tone: KbdTone::Accent,
            rail: KbdRailPlacement::BottomCenter,
        }),
        tracker,
        palette,
        window,
        cx,
    );

    let title_text = SharedString::from(copy.heading);
    let lead_text = SharedString::from(copy.lead);

    let mut body = div().relative().flex().flex_col().gap(space::INLINE).child(
        apply_scale(div(), scale::UI)
            .text_color(palette.text_secondary)
            .child(lead_text),
    );

    if !copy.rows.is_empty() {
        let mut list = div()
            .id("title-failure-summary-list")
            .max_h(px(200.0))
            .overflow_y_scroll()
            .track_scroll(list_scroll)
            .flex()
            .flex_col()
            .gap(space::DETAIL);
        for (sess_title, reason) in &copy.rows {
            list = list.child(
                div()
                    .w_full()
                    .px(space::INLINE)
                    .py(space::DETAIL)
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .flex_col()
                    .gap(space::MICRO)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .truncate()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(sess_title.clone())),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_secondary)
                            .child(SharedString::from(reason.clone())),
                    ),
            );
        }
        body = body.child(list);
    }

    ModalShell::scrim(
        "title-failure-scrim",
        scrim_progress,
        palette,
        transparency_enabled,
        scale_factor,
    )
    .test_support()
    .occlude()
    .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
        let moved = kbd_move.update(cx, |inner, _| {
            if inner.0 && pointer_moved_past_threshold(&mut inner.1, ev.position) {
                inner.0 = false;
                true
            } else {
                false
            }
        });
        if moved {
            window.refresh();
        }
    })
    .child(
        div()
            .tab_stop(false)
            .focus_trap("title-failure-focus-trap", trap_focus)
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                if ev.is_held || ev.keystroke.modifiers != gpui::Modifiers::default() {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "enter" | "space" | "escape" => {
                        let mouse = window.mouse_position();
                        kbd_key.update(cx, |inner, _| {
                            inner.0 = true;
                            inner.1 = Some(mouse);
                        });
                        cx.stop_propagation();
                        key_dismiss(window, cx);
                    }
                    "tab" => {
                        let mouse = window.mouse_position();
                        kbd_key.update(cx, |inner, _| {
                            inner.0 = true;
                            inner.1 = Some(mouse);
                        });
                        window.refresh();
                    }
                    _ => {}
                }
            })
            .child(motion::apply_modal_motion(
                ModalShell::surface(
                    "title-failure-dialog-k3x72",
                    ModalWidth::Standard,
                    scrim_progress,
                    palette,
                    transparency_enabled,
                    scale_factor,
                )
                .test_support()
                .a11y_dialog("title-failure-dialog", title_text.clone())
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .size(icon::MD)
                                .text_color(palette.status_danger),
                        )
                        .child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .min_w_0()
                                .truncate()
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label(title_text)),
                        ),
                )
                .child(body)
                .child(
                    div()
                        .relative()
                        .flex()
                        .justify_end()
                        .gap(space::INLINE)
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .id("title-failure-ok-btn")
                                .test_support()
                                .tab_index(0)
                                .track_focus(ok_focus)
                                .a11y_button("title-failure-ok-btn", "知道了")
                                .h(height::CONTROL)
                                .px(space::SECTION)
                                .rounded(radius::CONTROL)
                                .bg(palette.accent_solid)
                                .text_color(palette.text_on_accent)
                                .flex()
                                .items_center()
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                                .on_click(move |_, w, cx| {
                                    kbd_click.update(cx, |inner, _| inner.0 = false);
                                    click_dismiss(w, cx);
                                })
                                .child(cjk_inline_label("知道了"))
                                .on_prepaint(move |bounds, _, _| tracker_ok.set(0, bounds)),
                        )
                        .child(kbd_overlay),
                ),
                scrim_progress,
                scale_factor,
                Vec::new(),
            )),
    )
}

/// Visual-only inert exit snapshot for [`render_title_failure_dialog`] during `150ms` close fade-out.
pub(crate) fn render_title_failure_dialog_inert(
    state: &TitleFailureModalState,
    scrim_progress: f32,
    scroll_offset_y: gpui::Pixels,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
) -> impl IntoElement {
    let copy = format_title_failure_dialog_copy(state.kind, &state.items);
    let mut body = div().relative().flex().flex_col().gap(space::INLINE).child(
        apply_scale(div(), scale::UI)
            .text_color(palette.text_secondary)
            .child(SharedString::from(copy.lead)),
    );
    if !copy.rows.is_empty() {
        let mut inner = div()
            .mt(scroll_offset_y)
            .flex()
            .flex_col()
            .gap(space::DETAIL);
        for (sess_title, reason) in &copy.rows {
            inner = inner.child(
                div()
                    .w_full()
                    .px(space::INLINE)
                    .py(space::DETAIL)
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .flex_col()
                    .gap(space::MICRO)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .truncate()
                            .text_color(palette.text_primary)
                            .child(SharedString::from(sess_title.clone())),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_secondary)
                            .child(SharedString::from(reason.clone())),
                    ),
            );
        }
        body = body.child(div().max_h(px(200.0)).overflow_hidden().child(inner));
    }

    let card = ModalShell::surface(
        "title-failure-dialog-k3x72-exit",
        ModalWidth::Standard,
        scrim_progress,
        palette,
        transparency_enabled,
        scale_factor,
    )
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .gap(space::INLINE)
            .child(
                Icon::new(IconName::CircleAlert)
                    .size(icon::MD)
                    .text_color(palette.status_danger),
            )
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label(SharedString::from(copy.heading))),
            ),
    )
    .child(body)
    .child(
        div().relative().flex().justify_end().child(
            apply_scale(div(), scale::UI_MEDIUM)
                .h(height::CONTROL)
                .px(space::SECTION)
                .rounded(radius::CONTROL)
                .bg(palette.accent_solid)
                .text_color(palette.text_on_accent)
                .flex()
                .items_center()
                .child(cjk_inline_label("知道了")),
        ),
    );

    ModalShell::scrim(
        "title-failure-scrim-exit",
        scrim_progress,
        palette,
        transparency_enabled,
        scale_factor,
    )
    .child(motion::apply_modal_motion(
        card,
        scrim_progress,
        scale_factor,
        Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_title_failure_notice_formats_without_exclamations() {
        let single = TitleGenerationFailedEventDto {
            seq: 1,
            session_id: "s-1".into(),
            title: "".into(),
            reason: format!("请求超时{}", '\u{FF01}'),
            automatic: true,
        };
        let notice = format_automatic_title_failure_notice(std::slice::from_ref(&single)).unwrap();
        assert!(notice.contains("自动命名失败（新对话）"));
        assert!(notice.contains("请求超时。"));
        assert!(!notice.contains('！'));

        let multi = format_automatic_title_failure_notice(&[
            single,
            TitleGenerationFailedEventDto {
                seq: 2,
                session_id: "s-2".into(),
                title: "排查日志".into(),
                reason: "限流".into(),
                automatic: true,
            },
        ])
        .unwrap();
        assert!(multi.starts_with("2 个会话自动命名失败："));
    }

    #[test]
    fn formats_single_automatic_and_manual_failure_without_exclamations() {
        let auto = TitleFailureModalState::from_automatic_events(
            &[TitleGenerationFailedEventDto {
                seq: 1,
                session_id: "s-1".into(),
                title: "".into(),
                reason: "DeepSeek 凭据无效或已过期，请在「设置 · 提供商」更新后重试。".into(),
                automatic: true,
            }],
            None,
        )
        .unwrap();
        let copy = format_title_failure_dialog_copy(auto.kind, &auto.items);
        assert_eq!(copy.heading, "自动命名失败");
        assert!(copy.lead.contains("新对话"));
        assert!(copy.lead.contains("DeepSeek 凭据无效或已过期"));
        assert!(!copy.lead.contains('！'));
        assert!(copy.rows.is_empty());

        let raw_with_bang = format!("模型未返回有效标题，请稍后重试{}", '\u{FF01}');
        let manual = TitleFailureModalState::manual_single(
            "s-m1".into(),
            "排查校园网代理".into(),
            raw_with_bang,
            None,
        );
        let manual_copy = format_title_failure_dialog_copy(manual.kind, &manual.items);
        assert_eq!(manual_copy.heading, "AI 重命名失败");
        assert!(manual_copy.lead.contains("排查校园网代理"));
        assert!(!manual_copy.lead.contains('\u{FF01}'));
        assert!(manual_copy.rows.is_empty());
    }

    #[test]
    fn merging_consecutive_single_failures_preserves_all_items_and_dedups() {
        let mut first = TitleFailureModalState::manual_single(
            "s-1".into(),
            "会话一".into(),
            "模型响应超时，请稍后重试。".into(),
            None,
        );
        let second = TitleFailureModalState::manual_single(
            "s-2".into(),
            "会话二".into(),
            "模型请求过于频繁，请稍后重试。".into(),
            None,
        );
        let dup = TitleFailureModalState::manual_single(
            "s-2".into(),
            "会话二".into(),
            "模型请求过于频繁，请稍后重试。".into(),
            None,
        );
        first.merge_from(second);
        first.merge_from(dup);
        let copy = format_title_failure_dialog_copy(first.kind, &first.items);
        assert_eq!(copy.heading, "AI 重命名失败");
        assert_eq!(copy.lead, "以下 2 个会话未能生成标题：");
        assert_eq!(copy.rows.len(), 2);
        assert_eq!(copy.rows[0].0, "会话一");
        assert_eq!(copy.rows[1].0, "会话二");
    }

    #[test]
    fn formats_batch_failure_summary_with_partial_and_full_failure_counts() {
        let partial = TitleFailureModalState::manual_batch(
            5,
            vec![
                TitleFailureItem {
                    session_id: "s-1".into(),
                    title: "网络排障".into(),
                    reason: "请求过于频繁，请稍后重试。".into(),
                },
                TitleFailureItem {
                    session_id: "s-2".into(),
                    title: "".into(),
                    reason: "当前会话暂无可用对话内容，无法生成标题。".into(),
                },
            ],
            None,
        );
        let copy = format_title_failure_dialog_copy(partial.kind, &partial.items);
        assert_eq!(copy.heading, "部分会话 AI 重命名失败");
        assert_eq!(copy.lead, "已完成 3 个会话，以下 2 个会话未能生成标题：");
        assert_eq!(copy.rows.len(), 2);
        assert_eq!(copy.rows[0].0, "网络排障");
        assert_eq!(copy.rows[1].0, "新对话");

        let all_failed = TitleFailureModalState::manual_batch(
            2,
            vec![
                TitleFailureItem {
                    session_id: "s-a".into(),
                    title: "A".into(),
                    reason: "超时".into(),
                },
                TitleFailureItem {
                    session_id: "s-b".into(),
                    title: "B".into(),
                    reason: "限流".into(),
                },
            ],
            None,
        );
        let all_copy = format_title_failure_dialog_copy(all_failed.kind, &all_failed.items);
        assert_eq!(all_copy.heading, "AI 重命名失败");
        assert_eq!(all_copy.lead, "以下 2 个会话未能生成标题：");
        assert_eq!(all_copy.rows.len(), 2);
    }

    #[test]
    fn title_failure_cursor_suppresses_events_during_web_active_without_replaying() {
        let ev1 = TitleGenerationFailedEventDto {
            seq: 1,
            session_id: "s-1".into(),
            title: "A".into(),
            reason: "超时".into(),
            automatic: true,
        };
        let ev2 = TitleGenerationFailedEventDto {
            seq: 2,
            session_id: "s-2".into(),
            title: "B".into(),
            reason: "限流".into(),
            automatic: true,
        };
        let mut cursor = 0;

        // While WebActive, cursor advances silently and returns empty.
        let while_web = consume_pending_title_failures(
            ChannelModeDto::WebActive,
            &mut cursor,
            1,
            std::slice::from_ref(&ev1),
        );
        assert!(while_web.is_empty());
        assert_eq!(cursor, 1);

        // Returning to AppActive without new failures does not replay ev1.
        let after_return = consume_pending_title_failures(
            ChannelModeDto::AppActive,
            &mut cursor,
            1,
            std::slice::from_ref(&ev1),
        );
        assert!(after_return.is_empty());

        // Subsequent failure in AppActive only yields ev2.
        let next = consume_pending_title_failures(
            ChannelModeDto::AppActive,
            &mut cursor,
            2,
            &[ev1, ev2.clone()],
        );
        assert_eq!(next, vec![ev2]);
        assert_eq!(cursor, 2);
    }
}

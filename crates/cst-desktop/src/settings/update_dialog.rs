use std::rc::Rc;

use cst_client::{KeyboardFocusStyleDto, UpdatePhaseDto, UpdateStateDto};
use gpui::{KeyDownEvent, MouseMoveEvent};
use gpui_kit::assets::IconName;
use gpui_kit::base::text::TextViewState;
use gpui_kit::base::{ElementExt as _, FocusTrapElement as _};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px, relative,
};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_scrim, render_frosted_surface};
use crate::theme::kbd_focus::{DialogActionNav, KbdTone};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, layout, motion, radius, scale, space,
};
use crate::workbench::markdown_view::{
    build_compact_markdown_style, build_compact_markdown_style_inert, render_compact_markdown,
    render_compact_markdown_inert,
};

pub fn effective_release_notes(update_state: Option<&UpdateStateDto>) -> &str {
    update_state
        .and_then(|u| u.status.release_notes.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("包含稳定性改进与诊断能力更新。")
}

#[derive(Debug, Clone)]
pub struct UpdateDialogInertSnapshot {
    pub handoff_locked: bool,
    pub phase: UpdatePhaseDto,
    pub target_version: String,
    pub archive_bytes: Option<u64>,
    pub downloaded_bytes: Option<u64>,
    pub progress_ratio: f32,
    pub notes_markdown: Entity<TextViewState>,
    pub busy_error: Option<SharedString>,
}

impl UpdateDialogInertSnapshot {
    pub fn capture(
        dialog: &UpdateDialogState,
        update_state: Option<&UpdateStateDto>,
        notes_markdown: Entity<TextViewState>,
    ) -> Self {
        let phase = update_state
            .map(|u| u.status.phase)
            .unwrap_or(UpdatePhaseDto::Available);
        let target_version = update_state
            .and_then(|u| u.status.version.as_deref())
            .unwrap_or("新版本")
            .to_owned();
        let archive_bytes = update_state.and_then(|u| u.status.archive_bytes);
        let downloaded_bytes = update_state.and_then(|u| u.status.downloaded_bytes);
        let progress_ratio = if phase == UpdatePhaseDto::Checking {
            0.35
        } else {
            compute_update_progress_ratio(update_state).unwrap_or(0.5)
        };
        Self {
            handoff_locked: dialog.handoff_locked
                || dialog.launch_pending
                || matches!(
                    phase,
                    UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired
                ),
            phase,
            target_version,
            archive_bytes,
            downloaded_bytes,
            progress_ratio,
            notes_markdown,
            busy_error: dialog.busy_error.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UpdateDialogState {
    pub open: bool,
    pub auto_launch_when_ready: bool,
    pub handoff_locked: bool,
    pub prepare_pending: bool,
    pub cancel_pending: bool,
    pub launch_pending: bool,
    pub busy_error: Option<SharedString>,
    pub prior_focus: Option<FocusHandle>,
}

pub fn format_megabytes(bytes: u64) -> String {
    format!("{:.1} MB", (bytes as f64) / (1024.0 * 1024.0))
}

fn format_version_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "新版本" {
        "新版本".to_owned()
    } else if trimmed.starts_with('v') || trimmed.starts_with('V') {
        trimmed.to_owned()
    } else {
        format!("v{trimmed}")
    }
}

fn format_update_header_badge(
    is_preparing: bool,
    downloaded_bytes: Option<u64>,
    archive_bytes: Option<u64>,
) -> Option<String> {
    if is_preparing {
        match (downloaded_bytes, archive_bytes) {
            (Some(dl), Some(tot)) => Some(format!(
                "{:.1} / {}",
                (dl as f64) / (1024.0 * 1024.0),
                format_megabytes(tot)
            )),
            (None, Some(tot)) => Some(format_megabytes(tot)),
            _ => None,
        }
    } else {
        archive_bytes.map(format_megabytes)
    }
}

fn compute_download_pct(
    downloaded_bytes: Option<u64>,
    archive_bytes: Option<u64>,
    fallback_ratio: f32,
) -> u32 {
    match (downloaded_bytes, archive_bytes) {
        (Some(dl), Some(tot)) if tot > 0 => {
            ((dl as f64 / tot as f64) * 100.0).round().clamp(0.0, 99.0) as u32
        }
        _ => (fallback_ratio * 100.0).round().clamp(0.0, 99.0) as u32,
    }
}

pub fn compute_update_progress_ratio(update_state: Option<&UpdateStateDto>) -> Option<f32> {
    let st = &update_state?.status;
    match st.phase {
        UpdatePhaseDto::Checking => Some(0.18),
        UpdatePhaseDto::Preparing => {
            if let (Some(dl), Some(total)) = (st.downloaded_bytes, st.archive_bytes)
                && total > 0
            {
                Some(((dl as f64) / (total as f64)).clamp(0.05, 0.99) as f32)
            } else {
                Some(0.55)
            }
        }
        UpdatePhaseDto::Ready | UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired => {
            Some(1.0)
        }
        _ => None,
    }
}

/// Renders the `384px` Software Update confirm / download-cancel / restart-handoff modal (`r: 8px` `K3x72`):
/// - `Phase::Available` (`Pvhss` -> `kOm7J`): `16px` `$accent-ink` upgrade icon, target version, monospace archive MB, Markdown `releaseNotes`, `"稍后"` + `"更新并重启"`
/// - `Phase::Preparing` (`IHkDa` -> `TqiZo`): `6px` `$bg-surface` progress track, downloaded MB, `"稍后"` (background) + neutral outline `"取消"` (`s2CZVU`)
/// - `Phase::Ready` / `handoff_locked`: `"立即重启更新"`, `409 session_busy_for_update` warning, or `"正在重启完成更新…"` lock screen.
#[allow(clippy::too_many_arguments)]
pub fn render_update_dialog(
    scrim_progress: f32,
    dialog: &UpdateDialogState,
    update_state: Option<&UpdateStateDto>,
    notes_markdown: &Entity<TextViewState>,
    _mono_family: SharedString,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    kbd_style: KeyboardFocusStyleDto,
    nav: DialogActionNav,
    trap_focus: &FocusHandle,
    dismiss_focus: &FocusHandle,
    on_dismiss_later: impl Fn(&mut Window, &mut App) + 'static,
    on_start_prepare: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel_prepare: impl Fn(&mut Window, &mut App) + 'static,
    on_launch_restart: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let phase = update_state
        .map(|u| u.status.phase)
        .unwrap_or(UpdatePhaseDto::Available);
    let target_ver = update_state
        .and_then(|u| u.status.version.as_deref())
        .unwrap_or("新版本");
    let archive_bytes = update_state.and_then(|u| u.status.archive_bytes);
    let downloaded_bytes = update_state.and_then(|u| u.status.downloaded_bytes);

    if dialog.handoff_locked
        || dialog.launch_pending
        || matches!(
            phase,
            UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired
        )
    {
        let card = render_frosted_surface(
            "update-handoff-lock-card",
            FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
            palette.bg_modal,
            transparency_enabled,
            scale_factor,
        )
        .test_support()
        .a11y_dialog("update-handoff-lock-card", "正在重启完成更新")
        .w(layout::MODAL_STANDARD_WIDTH)
        .p(px(20.0))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col()
        .gap(space::COMPONENT)
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .gap(space::INLINE)
                .child(
                    Icon::new(IconName::CircleArrowUp)
                        .size(px(16.0))
                        .text_color(palette.accent_ink),
                )
                .child(
                    apply_scale(div(), scale::BODY_SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("正在重启完成更新…")),
                ),
        )
        .child(
            apply_scale(div(), scale::UI)
                .relative()
                .text_color(palette.text_secondary)
                .child("正在交接独立升级程序校验并替换组件，窗口即将自动重启。"),
        );

        return render_frosted_scrim(
            "update-handoff-lock-scrim",
            FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
            palette.bg_scrim,
            transparency_enabled,
            scale_factor,
        )
        .test_support()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .child(
            div()
                .tab_stop(false)
                .focus_trap("update-handoff-focus-trap", trap_focus)
                .child(motion::apply_modal_motion(
                    card,
                    scrim_progress,
                    scale_factor,
                    Vec::new(),
                )),
        )
        .into_any_element();
    }

    let is_checking = phase == UpdatePhaseDto::Checking;
    let is_preparing = phase == UpdatePhaseDto::Preparing;
    let is_busy_progress = is_checking || is_preparing;
    let is_ready = phase == UpdatePhaseDto::Ready;
    let scrim_id = if is_busy_progress {
        "update-preparing-scrim-ihkda"
    } else {
        "update-available-scrim-pvhss"
    };
    let card_id = if is_busy_progress {
        "update-preparing-dialog-tqizo"
    } else {
        "update-available-dialog-kom7j"
    };

    let ver_display = format_version_display(target_ver);
    let header_title = if is_checking {
        "正在检查更新…".to_owned()
    } else if is_preparing {
        format!("正在更新至 {ver_display}")
    } else {
        format!("更新至 {ver_display}")
    };
    let right_size_badge =
        format_update_header_badge(is_preparing, downloaded_bytes, archive_bytes);
    let tabular = motion::tabular_nums_features();

    let mut card = render_frosted_surface(
        card_id,
        FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
        palette.bg_modal,
        transparency_enabled,
        scale_factor,
    )
    .test_support()
    .a11y_dialog("update-dialog-card", header_title.clone())
    .w(layout::MODAL_STANDARD_WIDTH)
    .p(px(20.0))
    .rounded(radius::ROW)
    .border_1()
    .border_color(palette.border_subtle)
    .flex()
    .flex_col()
    .gap(space::COMPONENT)
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .min_w_0()
                    .child(
                        Icon::new(IconName::CircleArrowUp)
                            .size(px(16.0))
                            .text_color(palette.accent_ink),
                    )
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .min_w_0()
                            .truncate()
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(header_title)),
                    ),
            )
            .children(right_size_badge.map(|sz| {
                apply_scale(div(), scale::CAPTION)
                    .font_features(tabular.clone())
                    .text_color(palette.text_muted)
                    .flex_shrink_0()
                    .child(SharedString::from(sz))
            })),
    );

    let preparing_ratio = if is_checking {
        0.35
    } else {
        compute_update_progress_ratio(update_state).unwrap_or(0.5)
    };
    let download_pct = compute_download_pct(downloaded_bytes, archive_bytes, preparing_ratio);

    if is_busy_progress {
        let ratio = motion::animated_progress_ratio("update-dialog", preparing_ratio, window, cx);
        let dl_label = if is_checking {
            "正在检查官方更新清单…"
        } else {
            "正在下载更新包并校验签名，完成后将提示重启。"
        };

        card = card.child(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(space::INLINE)
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded(radius::FULL)
                        .bg(palette.bg_surface)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(ratio))
                                .rounded(radius::FULL)
                                .bg(palette.accent_solid),
                        ),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child(dl_label),
                ),
        );
    } else {
        let notes_style = build_compact_markdown_style(palette);
        let (notes_scroll, notes_smooth) = crate::theme::smooth_scroll::keyed_smooth_scroll_pair(
            "update-dialog-notes-scroll",
            window,
            cx,
        );
        card = card.child(crate::theme::smooth_scroll::smooth_wheel_scroll(
            &notes_scroll,
            &notes_smooth,
            cx.reduce_motion(),
            div()
                .id("update-dialog-notes-scroll")
                .test_support()
                .relative()
                .w_full()
                .min_w_0()
                .max_h(px(240.0))
                .overflow_y_scroll()
                .track_scroll(&notes_scroll)
                .child(render_compact_markdown(
                    notes_markdown,
                    palette,
                    notes_style,
                )),
        ));
    }

    if let Some(ref busy_err) = dialog.busy_error {
        card = card.child(
            apply_scale(div(), scale::CAPTION)
                .id("update-dialog-busy-error")
                .test_support()
                .relative()
                .text_color(palette.status_danger)
                .child(busy_err.clone()),
        );
    }

    let on_dismiss_later: crate::theme::kbd_focus::DialogActionCallback = Rc::new(on_dismiss_later);
    let on_start_prepare: crate::theme::kbd_focus::DialogActionCallback = Rc::new(on_start_prepare);
    let on_cancel_prepare: crate::theme::kbd_focus::DialogActionCallback =
        Rc::new(on_cancel_prepare);
    let on_launch_restart: crate::theme::kbd_focus::DialogActionCallback =
        Rc::new(on_launch_restart);

    let secondary_focus = nav.fallback_focus(1, cx);
    let focuses = if is_checking || is_preparing {
        [dismiss_focus.clone(), dismiss_focus.clone()]
    } else {
        [dismiss_focus.clone(), secondary_focus.clone()]
    };
    nav.clear_tracker(cx);
    let kbd_active = nav.is_keyboard_active(cx);
    let tracker_left = nav.tracker(cx);
    let tracker_right = nav.tracker(cx);
    let (tones, on_left, on_right): (
        [KbdTone; 2],
        crate::theme::kbd_focus::DialogActionCallback,
        crate::theme::kbd_focus::DialogActionCallback,
    ) = if is_checking {
        (
            [KbdTone::Neutral, KbdTone::Neutral],
            Rc::clone(&on_dismiss_later),
            Rc::clone(&on_dismiss_later),
        )
    } else if is_preparing {
        (
            [KbdTone::Neutral, KbdTone::Neutral],
            Rc::clone(&on_cancel_prepare),
            Rc::clone(&on_cancel_prepare),
        )
    } else if is_ready {
        (
            [KbdTone::Neutral, KbdTone::Accent],
            Rc::clone(&on_dismiss_later),
            Rc::clone(&on_launch_restart),
        )
    } else {
        (
            [KbdTone::Neutral, KbdTone::Accent],
            Rc::clone(&on_dismiss_later),
            Rc::clone(&on_start_prepare),
        )
    };
    let kbd_overlay = nav.render_overlay(kbd_style, &focuses, tones, false, palette, window, cx);
    let nav_move = nav.clone();
    let nav_key = nav.clone();
    let nav_click_left = nav.clone();
    let nav_click_right = nav.clone();
    let click_left = Rc::clone(&on_left);
    let click_right = Rc::clone(&on_right);
    let key_left = Rc::clone(&on_left);
    let key_right = Rc::clone(&on_right);

    let footer = if is_checking {
        div()
            .relative()
            .flex()
            .justify_end()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("update-dialog-background-btn")
                    .test_support()
                    .tab_index(0)
                    .track_focus(dismiss_focus)
                    .a11y_button("update-dialog-background-btn", "稍后")
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_hover)))
                    .on_click(move |_, w, cx| {
                        nav_click_left.clear_keyboard(w, cx);
                        click_left(w, cx);
                    })
                    .child(cjk_inline_label("稍后"))
                    .on_prepaint(move |bounds, _, _| {
                        tracker_left.set(0, bounds);
                        tracker_right.set(1, bounds);
                    }),
            )
            .child(kbd_overlay)
    } else if is_preparing {
        let _ = (nav_click_right, click_right);
        div()
            .relative()
            .flex()
            .justify_end()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI)
                    .id("update-dialog-cancel-prepare-btn")
                    .test_support()
                    .track_focus(dismiss_focus)
                    .tab_index(0)
                    .a11y_button("update-dialog-cancel-prepare-btn", "取消")
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_surface)))
                    .on_click(move |_, w, cx| {
                        nav_click_left.clear_keyboard(w, cx);
                        click_left(w, cx);
                    })
                    .child(cjk_inline_label("取消"))
                    .on_prepaint(move |bounds, _, _| {
                        tracker_left.set(0, bounds);
                        tracker_right.set(1, bounds);
                    }),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("update-dialog-downloading-btn")
                    .test_support()
                    .font_features(tabular.clone())
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .opacity(0.5)
                    .flex()
                    .items_center()
                    .child(cjk_inline_label(format!("下载中 · {download_pct}%"))),
            )
            .child(kbd_overlay)
    } else if is_ready {
        div()
            .relative()
            .flex()
            .justify_end()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("update-dialog-later-btn")
                    .test_support()
                    .track_focus(dismiss_focus)
                    .tab_index(0)
                    .a11y_button("update-dialog-later-btn", "稍后")
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_hover)))
                    .on_click(move |_, w, cx| {
                        nav_click_left.clear_keyboard(w, cx);
                        click_left(w, cx);
                    })
                    .child(cjk_inline_label("稍后"))
                    .on_prepaint(move |bounds, _, _| tracker_left.set(0, bounds)),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("update-dialog-launch-btn")
                    .test_support()
                    .track_focus(&secondary_focus)
                    .tab_index(0)
                    .a11y_button("update-dialog-launch-btn", "立即重启更新")
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                    .on_click(move |_, w, cx| {
                        nav_click_right.clear_keyboard(w, cx);
                        click_right(w, cx);
                    })
                    .child(cjk_inline_label("立即重启更新"))
                    .on_prepaint(move |bounds, _, _| tracker_right.set(1, bounds)),
            )
            .child(kbd_overlay)
    } else {
        div()
            .relative()
            .flex()
            .justify_end()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("update-dialog-later-btn")
                    .test_support()
                    .track_focus(dismiss_focus)
                    .tab_index(0)
                    .a11y_button("update-dialog-later-btn", "稍后")
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_hover)))
                    .on_click(move |_, w, cx| {
                        nav_click_left.clear_keyboard(w, cx);
                        click_left(w, cx);
                    })
                    .child(cjk_inline_label("稍后"))
                    .on_prepaint(move |bounds, _, _| tracker_left.set(0, bounds)),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("update-dialog-confirm-restart-btn")
                    .test_support()
                    .track_focus(&secondary_focus)
                    .tab_index(0)
                    .a11y_button("update-dialog-confirm-restart-btn", "更新并重启")
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                    .on_click(move |_, w, cx| {
                        nav_click_right.clear_keyboard(w, cx);
                        click_right(w, cx);
                    })
                    .child(cjk_inline_label("更新并重启"))
                    .on_prepaint(move |bounds, _, _| tracker_right.set(1, bounds)),
            )
            .child(kbd_overlay)
    };

    render_frosted_scrim(
        scrim_id,
        FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
        palette.bg_scrim,
        transparency_enabled,
        scale_factor,
    )
    .test_support()
    .absolute()
    .top_0()
    .left_0()
    .right_0()
    .bottom_0()
    .flex()
    .items_center()
    .justify_center()
    .occlude()
    .on_mouse_move(move |ev: &MouseMoveEvent, w, cx| {
        nav_move.handle_mouse_move(ev, w, cx);
    })
    .child(
        div()
            .tab_stop(false)
            .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                if nav_key.handle_key_down(
                    ev,
                    &focuses,
                    false,
                    key_left.as_ref(),
                    key_right.as_ref(),
                    w,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            })
            .focus_trap("update-dialog-focus-trap", trap_focus)
            .child(motion::apply_modal_motion(
                card.child(footer),
                scrim_progress,
                scale_factor,
                Vec::new(),
            )),
    )
    .into_any_element()
}

/// Visual-only inert exit snapshot for [`render_update_dialog`] during `150ms` close fade-out.
pub fn render_update_dialog_inert(
    snapshot: &UpdateDialogInertSnapshot,
    scrim_progress: f32,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
) -> impl IntoElement {
    if snapshot.handoff_locked {
        let card = render_frosted_surface(
            "update-handoff-lock-card-exit",
            FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
            palette.bg_modal,
            transparency_enabled,
            scale_factor,
        )
        .w(layout::MODAL_STANDARD_WIDTH)
        .p(px(20.0))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col()
        .gap(space::COMPONENT)
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .gap(space::INLINE)
                .child(
                    Icon::new(IconName::CircleArrowUp)
                        .size(px(16.0))
                        .text_color(palette.accent_ink),
                )
                .child(
                    apply_scale(div(), scale::BODY_SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("正在重启完成更新…")),
                ),
        )
        .child(
            apply_scale(div(), scale::UI)
                .relative()
                .text_color(palette.text_secondary)
                .child("正在交接独立升级程序校验并替换组件，窗口即将自动重启。"),
        );

        return render_frosted_scrim(
            "update-handoff-lock-scrim-exit",
            FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
            palette.bg_scrim,
            transparency_enabled,
            scale_factor,
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .child(motion::apply_modal_motion(
            card,
            scrim_progress,
            scale_factor,
            Vec::new(),
        ))
        .into_any_element();
    }

    let is_checking = snapshot.phase == UpdatePhaseDto::Checking;
    let is_preparing = snapshot.phase == UpdatePhaseDto::Preparing;
    let is_busy_progress = is_checking || is_preparing;
    let is_ready = snapshot.phase == UpdatePhaseDto::Ready;
    let target_ver = format_version_display(snapshot.target_version.as_str());
    let header_title = if is_checking {
        "正在检查更新…".to_owned()
    } else if is_preparing {
        format!("正在更新至 {target_ver}")
    } else {
        format!("更新至 {target_ver}")
    };
    let right_size_badge = format_update_header_badge(
        is_preparing,
        snapshot.downloaded_bytes,
        snapshot.archive_bytes,
    );
    let download_pct = compute_download_pct(
        snapshot.downloaded_bytes,
        snapshot.archive_bytes,
        snapshot.progress_ratio,
    );
    let tabular = motion::tabular_nums_features();

    let mut card = render_frosted_surface(
        "update-dialog-card-exit",
        FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
        palette.bg_modal,
        transparency_enabled,
        scale_factor,
    )
    .w(layout::MODAL_STANDARD_WIDTH)
    .p(px(20.0))
    .rounded(radius::ROW)
    .border_1()
    .border_color(palette.border_subtle)
    .flex()
    .flex_col()
    .gap(space::COMPONENT)
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .min_w_0()
                    .child(
                        Icon::new(IconName::CircleArrowUp)
                            .size(px(16.0))
                            .text_color(palette.accent_ink),
                    )
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .min_w_0()
                            .truncate()
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(header_title)),
                    ),
            )
            .children(right_size_badge.map(|sz| {
                apply_scale(div(), scale::CAPTION)
                    .font_features(tabular.clone())
                    .text_color(palette.text_muted)
                    .flex_shrink_0()
                    .child(SharedString::from(sz))
            })),
    );

    if is_busy_progress {
        let dl_label = if is_checking {
            "正在检查官方更新清单…"
        } else {
            "正在下载更新包并校验签名，完成后将提示重启。"
        };
        card = card.child(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(space::INLINE)
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded(radius::FULL)
                        .bg(palette.bg_surface)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(snapshot.progress_ratio.clamp(0.0, 1.0)))
                                .rounded(radius::FULL)
                                .bg(palette.accent_solid),
                        ),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child(dl_label),
                ),
        );
    } else {
        let notes_style = build_compact_markdown_style_inert(palette);
        card = card.child(
            div()
                .relative()
                .w_full()
                .min_w_0()
                .max_h(px(240.0))
                .overflow_hidden()
                .child(render_compact_markdown_inert(
                    &snapshot.notes_markdown,
                    palette,
                    notes_style,
                )),
        );
    }

    if let Some(ref busy_err) = snapshot.busy_error {
        card = card.child(
            apply_scale(div(), scale::CAPTION)
                .relative()
                .text_color(palette.status_danger)
                .child(busy_err.clone()),
        );
    }

    let footer = if is_preparing {
        div()
            .relative()
            .flex()
            .justify_end()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI)
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .child(cjk_inline_label("取消")),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .font_features(tabular)
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .opacity(0.5)
                    .flex()
                    .items_center()
                    .child(cjk_inline_label(format!("下载中 · {download_pct}%"))),
            )
    } else {
        let primary_label = if is_checking {
            None
        } else if is_ready {
            Some("立即重启更新")
        } else {
            Some("更新并重启")
        };
        div()
            .relative()
            .flex()
            .justify_end()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::UI)
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .child(cjk_inline_label("稍后")),
            )
            .children(primary_label.map(|text| {
                apply_scale(div(), scale::UI_MEDIUM)
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .child(cjk_inline_label(text))
            }))
    };

    render_frosted_scrim(
        "update-dialog-scrim-exit",
        FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
        palette.bg_scrim,
        transparency_enabled,
        scale_factor,
    )
    .absolute()
    .top_0()
    .left_0()
    .right_0()
    .bottom_0()
    .flex()
    .items_center()
    .justify_center()
    .child(motion::apply_modal_motion(
        card.child(footer),
        scrim_progress,
        scale_factor,
        Vec::new(),
    ))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cst_client::{UpdateChannelDto, UpdateStatusDto};
    use gpui_kit::test::TestWindowExt;

    use crate::workbench::markdown_view::MarkdownStreamStore;

    struct UpdateDialogFixture {
        inert: bool,
        dialog: UpdateDialogState,
        update_state: UpdateStateDto,
        notes_markdown: Entity<TextViewState>,
        trap_focus: FocusHandle,
        dismiss_focus: FocusHandle,
    }

    impl gpui::Render for UpdateDialogFixture {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let palette = DesktopPalette::light();
            if self.inert {
                let snapshot = UpdateDialogInertSnapshot::capture(
                    &self.dialog,
                    Some(&self.update_state),
                    self.notes_markdown.clone(),
                );
                return div().size_full().child(render_update_dialog_inert(
                    &snapshot, 1.0, &palette, false, 1.0,
                ));
            }
            let nav = crate::theme::kbd_focus::use_dialog_action_nav(
                "update-dialog-test",
                true,
                0,
                window,
                cx,
            );
            div().size_full().child(render_update_dialog(
                1.0,
                &self.dialog,
                Some(&self.update_state),
                &self.notes_markdown,
                SharedString::from("Consolas"),
                &palette,
                false,
                1.0,
                KeyboardFocusStyleDto::Brackets,
                nav,
                &self.trap_focus,
                &self.dismiss_focus,
                |_, _| {},
                |_, _| {},
                |_, _| {},
                |_, _| {},
                window,
                cx,
            ))
        }
    }

    #[gpui_kit::test]
    async fn update_dialog_renders_release_notes_with_desktop_markdown_pipeline(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui::AppContext as _;
        cx.update(gpui_kit::init);

        let markdown_notes = concat!(
            "# CST-Pilot v0.7.0\n\n",
            "- **相比 `v0.7.0-beta.2` 补充改进**：支持运行期切换通道。\n\n",
            "```powershell\n",
            "Get-Date\n",
            "```\n",
        );
        let update_state = UpdateStateDto {
            current_version: "v0.7.0-beta.2".into(),
            status: UpdateStatusDto {
                phase: UpdatePhaseDto::Ready,
                channel: UpdateChannelDto::Stable,
                version: Some("v0.7.0".into()),
                archive_bytes: Some(50_096_669),
                downloaded_bytes: Some(50_096_669),
                release_notes: Some(markdown_notes.into()),
                operation_id: None,
                message: String::new(),
                error_kind: None,
                launch: None,
            },
            last_report: None,
        };

        let mut store = MarkdownStreamStore::default();
        let notes_state = cx.update(|cx| {
            store.sync_entry(
                "update-dialog-notes",
                effective_release_notes(Some(&update_state)),
                cx,
            )
        });
        let code_block_start = markdown_notes.find("```powershell").unwrap();
        let expected_code_block_id =
            SharedString::from(format!("md-code-block-{code_block_start}"));
        let expected_code_copy_id = SharedString::from(format!("md-code-copy-{code_block_start}"));

        let dialog_state = UpdateDialogState {
            open: true,
            ..Default::default()
        };
        let state_for_live = notes_state.clone();
        let update_for_live = update_state.clone();
        let dialog_for_live = dialog_state.clone();
        let live_window = cx
            .add_window(move |_, cx| UpdateDialogFixture {
                inert: false,
                dialog: dialog_for_live,
                update_state: update_for_live,
                notes_markdown: state_for_live,
                trap_focus: cx.focus_handle(),
                dismiss_focus: cx.focus_handle(),
            })
            .into();
        cx.update_window(live_window, |_, window, cx| window.render_frame(cx))
            .unwrap();

        cx.update_window(live_window, |_, window, cx| {
            assert!(window.try_find("update-dialog-notes-scroll").is_some());
            assert!(
                window.try_find(expected_code_block_id.clone()).is_some(),
                "expected desktop Markdown code block `{expected_code_block_id}` in update dialog"
            );
            assert!(window.try_find(expected_code_copy_id.clone()).is_some());

            let rendered = notes_state.read(cx).rendered_text();
            assert!(
                rendered.as_str().contains("相比 v0.7.0-beta.2 补充改进"),
                "expected Markdown bold and inline code to render cleanly: {}",
                rendered.as_str()
            );
            assert!(
                !rendered.as_str().contains("**相比"),
                "raw Markdown delimiters should not leak into rendered text: {}",
                rendered.as_str()
            );
        })
        .unwrap();

        let state_for_inert = notes_state.clone();
        let inert_window = cx
            .add_window(move |_, cx| UpdateDialogFixture {
                inert: true,
                dialog: dialog_state,
                update_state,
                notes_markdown: state_for_inert,
                trap_focus: cx.focus_handle(),
                dismiss_focus: cx.focus_handle(),
            })
            .into();
        cx.update_window(inert_window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(inert_window, |_, window, _| {
            assert!(window.try_find(expected_code_copy_id.clone()).is_none());
        })
        .unwrap();
    }
}

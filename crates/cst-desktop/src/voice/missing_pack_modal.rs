use std::rc::Rc;

use cst_client::KeyboardFocusStyleDto;
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{ElementExt as _, Icon};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_scrim, render_frosted_surface};
use crate::theme::kbd_focus::{DialogActionNav, KbdTone};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, motion, radius, scale, space,
};

#[derive(Debug, Clone)]
pub struct MissingVoicePackModalState {
    pub prior_focus: Option<FocusHandle>,
}

/// Renders the `440px` Missing Voice Pack guidance modal (`cst-pilot-desktop.pen` 「01 · 工作台」 `bmY2O`).
/// Preserves the current composer draft and offers direct navigation to `设置 · 语音输入`.
#[allow(clippy::too_many_arguments)]
pub fn render_missing_voice_pack_dialog(
    scrim_progress: f32,
    kbd_style: KeyboardFocusStyleDto,
    nav: DialogActionNav,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    trap_focus: &FocusHandle,
    cancel_focus: &FocusHandle,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    on_open_settings: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let on_cancel = Rc::new(on_cancel);
    let on_open_settings = Rc::new(on_open_settings);
    let settings_focus = nav.fallback_focus(1, cx);
    let focuses = [cancel_focus.clone(), settings_focus.clone()];
    let kbd_active = nav.is_keyboard_active(cx);
    nav.clear_tracker(cx);
    let tracker_cancel = nav.tracker(cx);
    let tracker_go = nav.tracker(cx);
    let nav_move = nav.clone();
    let nav_key = nav.clone();
    let nav_click_cancel = nav.clone();
    let nav_click_go = nav.clone();
    let kbd_overlay = nav.render_overlay(
        kbd_style,
        &focuses,
        [KbdTone::Neutral, KbdTone::Accent],
        false,
        palette,
        window,
        cx,
    );

    let title_text = SharedString::from("未安装语音输入包");
    let body_text = SharedString::from(
        "离线语音识别需要先下载语音输入包（约 140 MB），下载并安全校验通过后即可本地使用。当前输入框内的草稿内容已保留。",
    );

    let click_cancel = Rc::clone(&on_cancel);
    let click_go = Rc::clone(&on_open_settings);

    render_frosted_scrim(
        "missing-voice-pack-scrim",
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
    .on_mouse_move(move |ev, window, cx| nav_move.handle_mouse_move(ev, window, cx))
    .child(
        div()
            .tab_stop(false)
            .focus_trap("missing-voice-pack-focus-trap", trap_focus)
            .on_key_down(move |ev, window, cx| {
                if nav_key.handle_key_down(
                    ev,
                    &focuses,
                    false,
                    &*on_cancel,
                    &*on_open_settings,
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            })
            .child(motion::apply_modal_motion(
                render_frosted_surface(
                    "missing-voice-pack-dialog-bmy2o",
                    FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
                    palette.bg_modal,
                    transparency_enabled,
                    scale_factor,
                )
                .test_support()
                .a11y_dialog("missing-voice-pack-dialog", title_text.clone())
                .w(px(440.0))
                .p(px(20.0))
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette.border_subtle)
                .flex()
                .flex_col()
                .gap(space::MD)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::SM)
                        .child(
                            Icon::new(IconName::Mic)
                                .size(px(16.0))
                                .text_color(palette.status_warning),
                        )
                        .child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .min_w_0()
                                .flex_1()
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label(title_text)),
                        ),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .relative()
                        .text_color(palette.text_secondary)
                        .child(body_text),
                )
                .child(
                    div()
                        .relative()
                        .pt(space::XS)
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(space::SM)
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .id("missing-voice-pack-cancel-btn")
                                .test_support()
                                .a11y_button("missing-voice-pack-cancel-btn", "取消")
                                .track_focus(cancel_focus)
                                .tab_index(0)
                                .h(height::CONTROL)
                                .px(space::MD)
                                .rounded(radius::CONTROL)
                                .border_1()
                                .border_color(palette.border_strong)
                                .bg(palette.bg_workspace)
                                .text_color(palette.text_primary)
                                .flex()
                                .items_center()
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_hover)))
                                .active(|s| s.bg(palette.bg_active_press))
                                .on_prepaint(move |bounds, _, _| {
                                    tracker_cancel.set(0, bounds);
                                })
                                .on_click(move |_, w, cx| {
                                    nav_click_cancel.clear_keyboard(w, cx);
                                    click_cancel(w, cx);
                                })
                                .child(cjk_inline_label("取消")),
                        )
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .id("missing-voice-pack-go-settings-btn")
                                .test_support()
                                .a11y_button("missing-voice-pack-go-settings-btn", "前往设置")
                                .track_focus(&settings_focus)
                                .tab_index(0)
                                .h(height::CONTROL)
                                .px(space::LG)
                                .rounded(radius::CONTROL)
                                .bg(palette.accent_solid)
                                .text_color(palette.text_on_accent)
                                .flex()
                                .items_center()
                                .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                                .on_prepaint(move |bounds, _, _| {
                                    tracker_go.set(1, bounds);
                                })
                                .on_click(move |_, w, cx| {
                                    nav_click_go.clear_keyboard(w, cx);
                                    click_go(w, cx);
                                })
                                .child(cjk_inline_label("前往设置")),
                        )
                        .child(kbd_overlay),
                ),
                scrim_progress,
                scale_factor,
                Vec::new(),
            )),
    )
}

pub fn render_missing_voice_pack_dialog_inert(
    scrim_progress: f32,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
) -> impl IntoElement {
    let card = render_frosted_surface(
        "missing-voice-pack-dialog-inert",
        FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
        palette.bg_modal,
        transparency_enabled,
        scale_factor,
    )
    .w(px(440.0))
    .p(px(20.0))
    .rounded(radius::ROW)
    .border_1()
    .border_color(palette.border_subtle)
    .flex()
    .flex_col()
    .gap(space::MD)
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .gap(space::SM)
            .child(
                Icon::new(IconName::Mic)
                    .size(px(16.0))
                    .text_color(palette.status_warning),
            )
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("未安装语音输入包")),
            ),
    )
    .child(
        apply_scale(div(), scale::UI)
            .relative()
            .text_color(palette.text_secondary)
            .child("离线语音识别需要先下载语音输入包（约 140 MB），下载并安全校验通过后即可本地使用。当前输入框内的草稿内容已保留。"),
    )
    .child(
        div()
            .relative()
            .pt(space::XS)
            .flex()
            .items_center()
            .justify_end()
            .gap(space::SM)
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .h(height::CONTROL)
                    .px(space::MD)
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
                    .h(height::CONTROL)
                    .px(space::LG)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .child(cjk_inline_label("前往设置")),
            ),
    );

    render_frosted_scrim(
        "missing-voice-pack-scrim-inert",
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
}

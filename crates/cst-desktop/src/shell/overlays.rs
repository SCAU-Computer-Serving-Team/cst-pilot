use std::rc::Rc;
use std::time::{Duration, Instant};

use cst_client::KeyboardFocusStyleDto;
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement;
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
    DesktopPalette, apply_scale, cjk_inline_label, height, layout, motion, radius, scale, space,
};

/// Hover- and focus-pausable countdown state for transient top banners (`toast` `2600ms` + `pauseOnHover` / `pauseOnFocus`).
#[derive(Debug, Clone)]
pub struct BannerCountdownState {
    generation: u64,
    timer_epoch: u64,
    remaining: Duration,
    hovered: bool,
    focused: bool,
    deadline: Option<Instant>,
}

impl Default for BannerCountdownState {
    fn default() -> Self {
        Self::new()
    }
}

impl BannerCountdownState {
    pub fn new() -> Self {
        Self {
            generation: 0,
            timer_epoch: 0,
            remaining: Duration::ZERO,
            hovered: false,
            focused: false,
            deadline: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn is_paused(&self) -> bool {
        self.hovered || self.focused
    }

    pub fn remaining(&self) -> Duration {
        self.remaining
    }

    /// A fresh banner has its own hover/focus hitbox and full countdown.
    pub fn start(&mut self, now: Instant) -> BannerDeadline {
        self.start_with_duration(now, motion::BANNER_AUTO_DISMISS)
    }

    /// Starts a fresh banner countdown with an explicit auto-dismiss duration.
    pub fn start_with_duration(&mut self, now: Instant, duration: Duration) -> BannerDeadline {
        self.generation = self.generation.wrapping_add(1);
        self.remaining = duration;
        self.hovered = false;
        self.focused = false;
        self.resume(now)
    }

    fn resume(&mut self, now: Instant) -> BannerDeadline {
        let at = now + self.remaining;
        self.deadline = Some(at);
        self.timer_epoch = self.timer_epoch.wrapping_add(1);
        BannerDeadline {
            timer_epoch: self.timer_epoch,
            at,
        }
    }

    fn update_pause_transition(
        &mut self,
        was_paused: bool,
        now: Instant,
    ) -> Option<BannerDeadline> {
        let now_paused = self.is_paused();
        if !was_paused && now_paused {
            if let Some(deadline) = self.deadline.take() {
                self.remaining = deadline.saturating_duration_since(now);
            }
            None
        } else if was_paused && !now_paused {
            Some(self.resume(now))
        } else {
            None
        }
    }

    /// Call only for the currently displayed banner. A pause invalidates the
    /// current deadline; a resume starts a new timer for the unspent time once
    /// neither hovered nor keyboard-focused.
    pub fn set_hovered(&mut self, hovered: bool, now: Instant) -> Option<BannerDeadline> {
        if self.hovered == hovered || (self.deadline.is_none() && !self.is_paused()) {
            return None;
        }
        let was_paused = self.is_paused();
        self.hovered = hovered;
        self.update_pause_transition(was_paused, now)
    }

    /// Pauses the active banner countdown while keyboard focus is inside the
    /// banner (e.g. an action button), and resumes the unspent time on blur.
    pub fn set_focused(&mut self, focused: bool, now: Instant) -> Option<BannerDeadline> {
        if self.focused == focused || (self.deadline.is_none() && !self.is_paused()) {
            return None;
        }
        let was_paused = self.is_paused();
        self.focused = focused;
        self.update_pause_transition(was_paused, now)
    }

    pub fn expire(&mut self, deadline: BannerDeadline, now: Instant) -> bool {
        if self.is_paused()
            || self.timer_epoch != deadline.timer_epoch
            || self.deadline != Some(deadline.at)
            || now < deadline.at
        {
            return false;
        }
        self.deadline = None;
        self.remaining = Duration::ZERO;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BannerDeadline {
    timer_epoch: u64,
    at: Instant,
}

impl BannerDeadline {
    pub fn remaining_at(self, now: Instant) -> Duration {
        self.at.saturating_duration_since(now)
    }
}

/// `WebActive` takeover lock overlay (`cst-pilot-desktop.pen` 「01 · 工作台」 frame `sYHwZ`, card `WO6NQ`, `384px` wide).
#[allow(clippy::too_many_arguments)]
pub fn render_web_active_lock_overlay(
    scrim_progress: f32,
    kbd_style: KeyboardFocusStyleDto,
    nav: DialogActionNav,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    trap_focus: &FocusHandle,
    switch_back_focus: &FocusHandle,
    on_open_browser: impl Fn(&mut Window, &mut App) + 'static,
    on_switch_back: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let on_open_browser = Rc::new(on_open_browser);
    let on_switch_back = Rc::new(on_switch_back);
    let open_focus = nav.fallback_focus(0, cx);
    let focuses = [open_focus.clone(), switch_back_focus.clone()];
    let kbd_active = nav.is_keyboard_active(cx);
    nav.clear_tracker(cx);
    let tracker_open = nav.tracker(cx);
    let tracker_back = nav.tracker(cx);
    let nav_move = nav.clone();
    let nav_key = nav.clone();
    let nav_click_open = nav.clone();
    let nav_click_back = nav.clone();
    let kbd_overlay = nav.render_overlay(
        kbd_style,
        &focuses,
        [KbdTone::Neutral, KbdTone::Accent],
        false,
        palette,
        window,
        cx,
    );

    let scrim = render_frosted_scrim(
        "web-active-scrim",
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
    .on_mouse_move(move |ev, window, cx| nav_move.handle_mouse_move(ev, window, cx));

    let card = render_frosted_surface(
        "web-active-card-wo6nq",
        FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
        palette.bg_modal,
        transparency_enabled,
        scale_factor,
    )
    .test_support()
    .a11y_dialog("web-active-lock-overlay", "网页端使用中")
    .w(layout::MODAL_STANDARD_WIDTH)
    .rounded(radius::ROW)
    .border_1()
    .border_color(palette.border_subtle)
    .p(px(20.0))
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
                Icon::new(IconName::Globe)
                    .size(px(16.0))
                    .text_color(palette.accent_ink),
            )
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("网页端使用中")),
            ),
    )
    .child(
        apply_scale(div(), scale::UI)
            .relative()
            .text_color(palette.text_secondary)
            .child("桌面端操作已暂停，切回即可继续。"),
    )
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .justify_end()
            .gap(space::INLINE)
            .child({
                let cb = Rc::clone(&on_open_browser);
                apply_scale(div(), scale::UI)
                    .id("web-active-open-browser-btn")
                    .test_support()
                    .a11y_button("web-active-open-browser-btn", "打开网页")
                    .track_focus(&open_focus)
                    .tab_index(0)
                    .h(height::CONTROL)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_surface)))
                    .on_click(move |_, window, cx| {
                        nav_click_open.clear_keyboard(window, cx);
                        cb(window, cx);
                    })
                    .child(cjk_inline_label("打开网页"))
                    .on_prepaint(move |bounds, _, _| tracker_open.set(0, bounds))
            })
            .child({
                let cb = Rc::clone(&on_switch_back);
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("web-active-switch-back-btn")
                    .test_support()
                    .a11y_button("web-active-switch-back-btn", "切回桌面端")
                    .track_focus(switch_back_focus)
                    .tab_index(0)
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                    .on_click(move |_, window, cx| {
                        nav_click_back.clear_keyboard(window, cx);
                        cb(window, cx);
                    })
                    .child(cjk_inline_label("切回桌面端"))
                    .on_prepaint(move |bounds, _, _| tracker_back.set(1, bounds))
            })
            .child(kbd_overlay),
    );

    scrim.child(
        div()
            .tab_stop(false)
            .on_key_down(move |ev, window, cx| {
                if nav_key.handle_key_down(
                    ev,
                    &focuses,
                    false,
                    &*on_open_browser,
                    &*on_switch_back,
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            })
            .child(motion::apply_modal_motion(
                card,
                scrim_progress,
                scale_factor,
                Vec::new(),
            ))
            .focus_trap("web-active-focus-trap", trap_focus),
    )
}

/// Visual-only inert exit snapshot for [`render_web_active_lock_overlay`] during `150ms` close fade-out.
pub fn render_web_active_lock_overlay_inert(
    scrim_progress: f32,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
) -> impl IntoElement {
    let card = render_frosted_surface(
        "web-active-card-wo6nq-exit",
        FrostedGlassSpec::modal(palette, 8.0).with_opacity(scrim_progress),
        palette.bg_modal,
        transparency_enabled,
        scale_factor,
    )
    .w(layout::MODAL_STANDARD_WIDTH)
    .rounded(radius::ROW)
    .border_1()
    .border_color(palette.border_subtle)
    .p(px(20.0))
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
                Icon::new(IconName::Globe)
                    .size(px(16.0))
                    .text_color(palette.accent_ink),
            )
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("网页端使用中")),
            ),
    )
    .child(
        apply_scale(div(), scale::UI)
            .relative()
            .text_color(palette.text_secondary)
            .child("桌面端操作已暂停，切回即可继续。"),
    )
    .child(
        div()
            .relative()
            .flex()
            .items_center()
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
                    .justify_center()
                    .child(cjk_inline_label("打开网页")),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .h(height::CONTROL)
                    .px(space::SECTION)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(cjk_inline_label("切回桌面端")),
            ),
    );

    render_frosted_scrim(
        "web-active-scrim-exit",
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

/// Workspace top-center `40px` rectangular error bar (`X2gAh`:
/// `top(20px)`, `h(40px)`, `px(16px)`, `rounded(8px)`, `CircleAlert` `16px` `$status-danger` + single-line reason, `H2p2z` frosted glass).
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_error_bar(
    interactive: bool,
    progress: f32,
    message: SharedString,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    banner_focus: Option<&FocusHandle>,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = single_line_banner_label(&message);
    let card = render_frosted_surface(
        if interactive {
            "workspace-top-error-bar"
        } else {
            "workspace-top-error-bar-exit"
        },
        FrostedGlassSpec::popover(palette).with_opacity(progress),
        palette.bg_elevated,
        transparency_enabled,
        scale_factor,
    )
    .opacity(0.01 + 0.99 * progress)
    .relative()
    .top(px(motion::snap_device_px(
        -8.0 * (1.0 - progress),
        scale_factor,
    )))
    .h(height::FIELD)
    .max_w(px(640.0))
    .px(space::SECTION)
    .rounded(radius::ROW)
    .border_1()
    .border_color(palette.border_subtle)
    .flex()
    .items_center()
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .gap(space::INLINE)
            .min_w_0()
            .child(
                Icon::new(IconName::CircleAlert)
                    .size(px(16.0))
                    .text_color(palette.status_danger),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.text_primary)
                    .min_w_0()
                    .truncate()
                    .child(cjk_inline_label(label)),
            ),
    )
    .map(|el| {
        if interactive {
            el.test_support()
                .when_some(banner_focus, |el, fh| el.track_focus(fh))
                .a11y_status("workspace-top-error-bar", format!("错误：{message}"))
                .on_hover(on_hover)
                .into_any_element()
        } else {
            el.into_any_element()
        }
    });
    div()
        .absolute()
        .top(px(20.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(card)
}

pub type NoticeActionFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// Top completion toast copy for quick screenshot with environment context (`08 > TwR0k`).
pub const QUICK_CAPTURE_ENV_NOTICE: &str = "已快速截图并附带环境信息，粘贴至当前对话";

fn is_quick_capture_notice(message: &str) -> bool {
    message.starts_with("已快速截图")
}

/// Non-blocking top notice banner (`h1BufF` / quick-capture variant `TwR0k`).
#[allow(clippy::too_many_arguments)]
pub fn render_top_notice_banner(
    interactive: bool,
    is_warning: bool,
    progress: f32,
    message: SharedString,
    actions: Vec<(SharedString, Option<NoticeActionFn>, Option<FocusHandle>)>,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    banner_focus: Option<&FocusHandle>,
    window: &Window,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = single_line_banner_label(&message);
    let action_count = actions.len();
    let action_els: Vec<gpui::AnyElement> = actions
        .into_iter()
        .enumerate()
        .map(|(idx, (act_text, cb, action_focus))| {
            let btn_id: SharedString = if idx == 0 {
                "top-notice-action-btn".into()
            } else {
                format!("top-notice-action-btn-{idx}").into()
            };
            match (interactive, cb) {
                (true, Some(cb)) => {
                    let cb_key = Rc::clone(&cb);
                    let is_focused = action_focus
                        .as_ref()
                        .is_some_and(|fh| fh.is_focused(window));
                    apply_scale(div(), scale::UI_MEDIUM)
                        .id(btn_id.clone())
                        .test_support()
                        .a11y_button(btn_id, act_text.clone())
                        .when_some(action_focus.as_ref(), |el, fh| {
                            el.track_focus(fh).tab_index(0)
                        })
                        .h(height::INLINE)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(if is_focused {
                            palette.border_focus
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .when(is_focused, |el| el.bg(palette.accent_subtle))
                        .text_color(palette.accent_ink)
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .hover(|s| s.bg(palette.accent_subtle))
                        .on_key_down(move |ev: &gpui::KeyDownEvent, w, cx| {
                            if matches!(ev.keystroke.key.as_str(), "enter" | "space")
                                && !ev.is_held
                                && ev.keystroke.modifiers == gpui::Modifiers::default()
                            {
                                (cb_key)(w, cx);
                                cx.stop_propagation();
                            }
                        })
                        .on_click(move |_, w, cx| {
                            (cb)(w, cx);
                            cx.stop_propagation();
                        })
                        .child(cjk_inline_label(act_text))
                        .into_any_element()
                }
                _ => apply_scale(div(), scale::UI_MEDIUM)
                    .h(height::INLINE)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .text_color(palette.accent_ink)
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .child(cjk_inline_label(act_text))
                    .into_any_element(),
            }
        })
        .collect();
    let is_quick_capture = !is_warning && action_count == 0 && is_quick_capture_notice(&message);
    let (icon_name, icon_size, icon_color) = if is_warning {
        (IconName::CircleAlert, px(16.0), palette.status_warning)
    } else if is_quick_capture {
        (IconName::Layers, px(15.0), palette.accent_ink)
    } else {
        (IconName::CircleCheck, px(16.0), palette.status_success)
    };
    let card = render_frosted_surface(
        if interactive {
            "top-notice-banner"
        } else {
            "top-notice-banner-exit"
        },
        FrostedGlassSpec::popover(palette).with_opacity(progress),
        if is_quick_capture {
            palette.bg_modal
        } else {
            palette.bg_elevated
        },
        transparency_enabled,
        scale_factor,
    )
    .opacity(0.01 + 0.99 * progress)
    .relative()
    .top(px(motion::snap_device_px(
        -8.0 * (1.0 - progress),
        scale_factor,
    )))
    .h(height::FIELD)
    .max_w(px(if action_count > 1 { 660.0 } else { 520.0 }))
    .px(space::SECTION)
    .rounded(radius::ROW)
    .border_1()
    .border_color(if is_quick_capture {
        palette.border_subtle
    } else {
        palette.border_hairline
    })
    .flex()
    .items_center()
    .child(
        div()
            .relative()
            .flex()
            .items_center()
            .gap(if is_quick_capture {
                space::INLINE
            } else {
                space::COMPONENT
            })
            .min_w_0()
            .child(Icon::new(icon_name).size(icon_size).text_color(icon_color))
            .child(
                apply_scale(
                    div(),
                    if is_quick_capture {
                        scale::CAPTION_MEDIUM
                    } else {
                        scale::UI
                    },
                )
                .text_color(palette.text_primary)
                .min_w_0()
                .truncate()
                .child(cjk_inline_label(label)),
            )
            .children(action_els),
    )
    .map(|el| {
        if interactive {
            el.test_support()
                .when_some(banner_focus, |el, fh| el.track_focus(fh))
                .a11y_status("top-notice-banner", format!("提示：{message}"))
                .on_hover(on_hover)
                .into_any_element()
        } else {
            el.into_any_element()
        }
    });
    div()
        .absolute()
        .top(px(20.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(card)
}

fn single_line_banner_label(message: &SharedString) -> SharedString {
    if message.contains(['\r', '\n']) {
        message.replace(['\r', '\n'], " ").into()
    } else {
        message.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_countdown_pauses_on_keyboard_focus_and_resumes_on_blur() {
        let mut timer = BannerCountdownState::new();
        let t0 = Instant::now();
        let d0 = timer.start(t0);
        assert!(!timer.is_paused());

        // Focus after 1.0s pauses with ~1.6s remaining; stale deadline must not expire.
        let t1 = t0 + Duration::from_millis(1000);
        assert_eq!(timer.set_focused(true, t1), None);
        assert!(timer.is_focused());
        assert!(timer.is_paused());
        assert_eq!(timer.remaining(), Duration::from_millis(1600));
        assert!(!timer.expire(d0, t0 + Duration::from_millis(5000)));

        // Blur after 4.0s resumes with the remaining 1.6s.
        let t2 = t0 + Duration::from_millis(4000);
        let d1 = timer.set_focused(false, t2).expect("blur resumes timer");
        assert!(!timer.is_paused());
        assert_eq!(d1.remaining_at(t2), Duration::from_millis(1600));
        assert!(!timer.expire(d1, t2 + Duration::from_millis(1599)));
        assert!(timer.expire(d1, t2 + Duration::from_millis(1600)));
    }

    #[test]
    fn banner_countdown_stays_paused_while_either_hovered_or_focused() {
        let mut timer = BannerCountdownState::new();
        let t0 = Instant::now();
        let _d0 = timer.start(t0);

        let t1 = t0 + Duration::from_millis(600);
        assert_eq!(timer.set_hovered(true, t1), None);
        assert_eq!(timer.remaining(), Duration::from_millis(2000));

        // Focus while already hovered keeps the remaining time untouched.
        let t2 = t0 + Duration::from_millis(1200);
        assert_eq!(timer.set_focused(true, t2), None);
        assert_eq!(timer.remaining(), Duration::from_millis(2000));

        // Unhovering while still focused must NOT resume the countdown.
        let t3 = t0 + Duration::from_millis(1800);
        assert_eq!(timer.set_hovered(false, t3), None);
        assert!(timer.is_paused());

        // Blurring finally resumes for the remaining 2.0s.
        let t4 = t0 + Duration::from_millis(2500);
        let d1 = timer.set_focused(false, t4).expect("final blur resumes");
        assert_eq!(d1.remaining_at(t4), Duration::from_millis(2000));
        assert!(timer.expire(d1, t4 + Duration::from_millis(2000)));
    }

    #[test]
    fn quick_capture_notice_detection_matches_only_quick_capture_toasts() {
        assert!(is_quick_capture_notice(QUICK_CAPTURE_ENV_NOTICE));
        assert!(!is_quick_capture_notice("已添加截图至输入框"));
        assert!(!is_quick_capture_notice("配置已保存"));
    }
}

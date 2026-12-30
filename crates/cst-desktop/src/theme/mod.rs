pub mod generated_tokens;
pub mod kbd_focus;
pub mod smooth_scroll;
pub mod typography;

use cst_client::ThemeModeDto;
use gpui_kit::{
    App, BoxShadow, Global, Hsla, SharedString, Window, WindowAppearance, point, px, rgba,
};

pub use typography::{
    CJK_INLINE_OPTICAL_OFFSET_PX, FontLoadReport, PreloadedBundledFonts, TypographyScale,
    apply_scale, cjk_inline_label, has_valid_sfnt_magic, load_bundled_fonts,
    preload_bundled_fonts_bytes, register_preloaded_fonts, scale,
};

/// Seven-step spacing ladder (`2 / 4 / 6 / 8 / 12 / 16 / 24px`) generated from `design/tokens.json`.
pub mod space {
    use super::generated_tokens::numbers;
    use gpui_kit::Pixels;

    pub const MICRO: Pixels = numbers::SPACE_MICRO;
    pub const TIGHT: Pixels = numbers::SPACE_TIGHT;
    pub const DETAIL: Pixels = numbers::SPACE_DETAIL;
    pub const INLINE: Pixels = numbers::SPACE_INLINE;
    pub const COMPONENT: Pixels = numbers::SPACE_COMPONENT;
    pub const SECTION: Pixels = numbers::SPACE_SECTION;
    pub const GROUP: Pixels = numbers::SPACE_GROUP;
}

/// Four border-radius tokens generated from `design/tokens.json`.
pub mod radius {
    use super::generated_tokens::numbers;
    use gpui_kit::Pixels;

    pub const CONTROL: Pixels = numbers::RADIUS_CONTROL;
    pub const ROW: Pixels = numbers::RADIUS_ROW;
    pub const SPECIAL: Pixels = numbers::RADIUS_SPECIAL;
    pub const FULL: Pixels = numbers::RADIUS_FULL;
}

/// Five fixed box heights (`24 / 28 / 32 / 40 / 44px`) generated from `design/tokens.json`.
pub mod height {
    use super::generated_tokens::numbers;
    use gpui_kit::Pixels;

    pub const INLINE: Pixels = numbers::H_INLINE;
    pub const COMPACT: Pixels = numbers::H_COMPACT;
    pub const CONTROL: Pixels = numbers::H_CONTROL;
    pub const FIELD: Pixels = numbers::H_FIELD;
    pub const HEADER: Pixels = numbers::H_HEADER;
}

/// Four icon size tiers (`12 / 14 / 16 / 18px`) generated from `design/tokens.json`.
pub mod icon {
    use super::generated_tokens::numbers;
    use gpui_kit::Pixels;

    pub const XS: Pixels = numbers::ICON_XS;
    pub const SM: Pixels = numbers::ICON_SM;
    pub const MD: Pixels = numbers::ICON_MD;
    pub const LG: Pixels = numbers::ICON_LG;
}

/// Layout dimension constants generated from `design/tokens.json`.
pub mod layout {
    use super::generated_tokens::layout_const;
    use gpui_kit::{Pixels, px};

    pub const DEFAULT_WINDOW_WIDTH: f32 = 1280.0;
    pub const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;
    pub const MIN_WINDOW_WIDTH: f32 = 1024.0;
    pub const MIN_WINDOW_HEIGHT: f32 = 640.0;
    pub const COMPACT_SIDEBAR_BREAKPOINT_WIDTH: f32 = 1120.0;

    pub const SIDEBAR_WIDTH: Pixels = layout_const::SIDEBAR_WIDTH;
    pub const TOPBAR_HEIGHT: Pixels = px(40.0);
    pub const SHELL_FRAME_INSET: Pixels = px(8.0);
    pub const CENTER_COLUMN_MAX_WIDTH: Pixels = layout_const::SPINE_WIDTH;
    pub const SUBPAGE_HORIZONTAL_INSET: Pixels = px(64.0);
    pub const MODAL_STANDARD_WIDTH: Pixels = layout_const::MODAL_WIDTH_COMPACT;
    pub const MODAL_WIDE_WIDTH: Pixels = layout_const::MODAL_WIDTH_WIDE;
    pub const MODAL_PADDING: Pixels = layout_const::MODAL_PADDING;
    pub const MODAL_GAP: Pixels = layout_const::MODAL_GAP;
    pub const TOAST_TOP_WITH_HEADER: Pixels = layout_const::TOAST_TOP_WITH_HEADER;
    pub const TOAST_TOP_FRAMELESS: Pixels = layout_const::TOAST_TOP_FRAMELESS;
    pub const SETTINGS_TOP_PADDING: Pixels = layout_const::SETTINGS_TOP_PADDING;
    pub const SETTINGS_GROUP_GAP: Pixels = layout_const::SETTINGS_GROUP_GAP;
    pub const SETTINGS_ROW_SINGLE: Pixels = layout_const::SETTINGS_ROW_SINGLE;
    pub const SETTINGS_ROW_DOUBLE: Pixels = layout_const::SETTINGS_ROW_DOUBLE;
    pub const SETTINGS_TABLE_ROW: Pixels = layout_const::SETTINGS_TABLE_ROW;
    pub const LOGIN_RIGHT_PANEL_MIN_WIDTH: f32 = layout_const::LOGIN_RIGHT_PANEL_MIN_WIDTH;
    pub const LOGIN_RIGHT_PANEL_RATIO: f32 = layout_const::LOGIN_RIGHT_PANEL_RATIO;
    pub const LOGIN_FORM_WIDTH: Pixels = layout_const::LOGIN_FORM_WIDTH;
    pub const LOGIN_TOP_BASELINE: Pixels = layout_const::LOGIN_TOP_BASELINE;
    pub const PALETTE_MODAL_WIDTH: Pixels = px(540.0);
    pub const LOGIN_SHADER_WIDTH: Pixels = px(864.0);
}

mod tooltip;

/// Motion curves & durations strictly aligned with `design/storybook.html`.
pub mod motion {
    use std::ops::Range;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use gpui::{
        Animation, AnimationExt as _, AnyElement, ElementId, Entity, FontFeatures, HighlightStyle,
        InteractiveElement as _, MouseButton, ParentElement as _, PathBuilder, Rgba,
        StatefulInteractiveElement, StyledText, Subscription, TextRun, Transformation, canvas, div,
    };
    use gpui_kit::assets::IconName;
    use gpui_kit::base::motion::{Transition, TransitionId, transition};
    use gpui_kit::component::Icon;
    use gpui_kit::{
        App, BoxShadow, Hsla, IntoElement, Pixels, SharedString, Styled, Window, percentage, point,
        px, size,
    };

    pub const INSTANT: Duration = Duration::ZERO;
    pub const PRESS: Duration = Duration::from_millis(120);
    pub const FAST: Duration = Duration::from_millis(150);
    pub const POPOVER_OPEN: Duration = Duration::from_millis(220);
    pub const WELCOME_ITEM: Duration = Duration::from_millis(220);
    pub const MODAL_OPEN: Duration = Duration::from_millis(240);
    pub const NORMAL: Duration = Duration::from_millis(240);
    pub const SURFACE_CLOSE: Duration = Duration::from_millis(150);
    pub const FLIP_ENTER: Duration = Duration::from_millis(180);
    pub const FLIP_MOVE: Duration = Duration::from_millis(250);
    pub const RESIZE: Duration = Duration::from_millis(300);
    pub const WELCOME_MAX_TOTAL: Duration = Duration::from_millis(300);
    pub const WELCOME_STAGGER_STEP: Duration = Duration::from_millis(40);
    pub const SLOW: Duration = Duration::from_millis(340);
    pub const STREAM_RISE: Duration = Duration::from_millis(500);
    pub const WORKING_STAGGER: Duration = Duration::from_millis(60);
    pub const USER_ACTIONS_STAGGER: Duration = Duration::from_millis(90);
    pub const USER_ACTIONS_ENTER: Duration = Duration::from_millis(160);
    pub const ICON_SWAP_RESTORE: Duration = Duration::from_millis(1600);
    pub const RUNNING_LIGHT_CYCLE: Duration = Duration::from_millis(2000);
    pub const SPINNER_CYCLE: Duration = Duration::from_millis(850);
    pub const BANNER_AUTO_DISMISS: Duration = Duration::from_millis(2600);
    pub const TOOLTIP_INITIAL_DELAY: Duration = Duration::from_millis(400);
    pub const TOOLTIP_COOLDOWN: Duration = Duration::from_millis(300);

    pub fn cubic_bezier(
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    ) -> impl Fn(f32) -> f32 + Copy + 'static {
        let (cx, cy) = (3.0 * x1, 3.0 * y1);
        let (bx, by) = (3.0 * (x2 - x1) - cx, 3.0 * (y2 - y1) - cy);
        let (ax, ay) = (1.0 - cx - bx, 1.0 - cy - by);
        let bounded = (0.0..=1.0).contains(&y1) && (0.0..=1.0).contains(&y2);
        move |t: f32| {
            let t = t.clamp(0.0, 1.0);
            if t == 0.0 || t == 1.0 {
                return t;
            }
            let sample_x = |s: f32| ((ax * s + bx) * s + cx) * s;
            let sample_y = |s: f32| ((ay * s + by) * s + cy) * s;
            let slope_x = |s: f32| (3.0 * ax * s + 2.0 * bx) * s + cx;
            let mut s = t;
            let mut converged = false;
            for _ in 0..8 {
                let err = sample_x(s) - t;
                if err.abs() < 1e-6 {
                    converged = true;
                    break;
                }
                let sl = slope_x(s);
                if sl.abs() < 1e-6 {
                    break;
                }
                s = (s - err / sl).clamp(0.0, 1.0);
            }
            if !converged {
                let (mut lo, mut hi) = (0.0, 1.0);
                s = t;
                for _ in 0..24 {
                    let x = sample_x(s);
                    if (x - t).abs() < 1e-6 {
                        break;
                    }
                    if x < t {
                        lo = s;
                    } else {
                        hi = s;
                    }
                    s = (lo + hi) * 0.5;
                }
            }
            let y = sample_y(s);
            if bounded { y.clamp(0.0, 1.0) } else { y }
        }
    }

    pub fn ease_out() -> impl Fn(f32) -> f32 + Copy + 'static {
        cubic_bezier(0.22, 1.0, 0.36, 1.0)
    }

    pub fn ease_in_out() -> impl Fn(f32) -> f32 + Copy + 'static {
        cubic_bezier(0.45, 0.0, 0.55, 1.0)
    }

    pub fn ease_spring() -> impl Fn(f32) -> f32 + Copy + 'static {
        cubic_bezier(0.22, 1.12, 0.36, 1.0)
    }

    /// Kubai 030 stream reveal ease-out (`cubic-bezier(0, 0, 0.2, 1)`).
    pub fn ease_stream_out() -> impl Fn(f32) -> f32 + Copy + 'static {
        cubic_bezier(0.0, 0.0, 0.2, 1.0)
    }

    /// Scales box shadow alpha cubically (`d^3`) during fade-in so GPUI drop shadows never bleed through translucent panels.
    pub fn scale_shadows(mut shadows: Vec<BoxShadow>, factor: f32) -> Vec<BoxShadow> {
        let f = factor.clamp(0.0, 1.0);
        for s in &mut shadows {
            s.color.a *= f;
        }
        shadows
    }

    /// Snaps a logical pixel offset to the nearest physical device pixel at the window's scale factor
    /// (`125%`, `150%`, `200%`, etc.) so ClearType glyph stems stay crisp across heterogeneous DPI monitors (`ADR-008`).
    pub fn snap_device_px(logical_px: f32, scale_factor: f32) -> f32 {
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        (logical_px * scale).round() / scale
    }

    /// Applies single-signal interruptible modal motion driven by [`surface_presence`] (`0.0 <-> 1.0`).
    /// Uses physical-pixel-snapped relative offset (`ADR-008` ClearType boundary) and cubic `p^3` effective shadow ramp
    /// (`p^2` shadow alpha × container `opacity(p)`).
    pub fn apply_modal_motion<E: Styled>(
        el: E,
        progress: f32,
        scale_factor: f32,
        shadows: Vec<BoxShadow>,
    ) -> E {
        let p = progress.clamp(0.0, 1.0);
        let dy = snap_device_px(6.0 * (1.0 - p), scale_factor);
        let el = el.relative().top(px(dy)).opacity(0.01 + 0.99 * p);
        if shadows.is_empty() {
            el
        } else {
            el.shadow(scale_shadows(shadows, p * p))
        }
    }

    /// Applies single-signal interruptible popover motion driven by [`surface_presence`] (`0.0 <-> 1.0`).
    /// Uses physical-pixel-snapped relative offset (`ADR-008` ClearType boundary) and cubic `p^3` effective shadow ramp.
    pub fn apply_popover_motion<E: Styled>(
        el: E,
        progress: f32,
        slide_y_px: f32,
        scale_factor: f32,
        shadows: Vec<BoxShadow>,
    ) -> E {
        let p = progress.clamp(0.0, 1.0);
        let dy = snap_device_px(slide_y_px * (1.0 - p), scale_factor);
        let el = el.relative().top(px(dy)).opacity(0.01 + 0.99 * p);
        if shadows.is_empty() {
            el
        } else {
            el.shadow(scale_shadows(shadows, p * p))
        }
    }

    /// Animates a modal dialog card (`240ms` `ease_out`, fade + `6px` lift, shadow alpha ramp `d^3`, `0ms` in `reduce_motion`).
    pub fn animate_modal_enter<E: IntoElement + Styled + 'static>(
        id: impl Into<gpui::ElementId>,
        el: E,
        shadows: Vec<BoxShadow>,
    ) -> impl IntoElement {
        el.with_animation(
            id,
            Animation::new(MODAL_OPEN).with_easing(ease_out()),
            move |el, d| {
                let raw = d.clamp(0.0, 1.0);
                let fade = 0.01 + 0.99 * raw;
                let animated = el.opacity(fade).mt(px(6.0 * (1.0 - raw)));
                if shadows.is_empty() {
                    animated
                } else {
                    animated.shadow(scale_shadows(shadows.clone(), raw * raw * raw))
                }
            },
        )
    }

    /// Animates a top banner / toast (`240ms` `ease_out`, `-8px -> 0` top slide + fade + shadow alpha ramp `d^3`, `0ms` in `reduce_motion`).
    pub fn animate_toast_enter<E: IntoElement + Styled + 'static>(
        id: impl Into<gpui::ElementId>,
        el: E,
        shadows: Vec<BoxShadow>,
    ) -> impl IntoElement {
        el.with_animation(
            id,
            Animation::new(NORMAL).with_easing(ease_out()),
            move |el, d| {
                let raw = d.clamp(0.0, 1.0);
                let fade = 0.01 + 0.99 * raw;
                let animated = el.opacity(fade).mt(px(-8.0 * (1.0 - raw)));
                if shadows.is_empty() {
                    animated
                } else {
                    animated.shadow(scale_shadows(shadows.clone(), raw * raw * raw))
                }
            },
        )
    }

    /// One-shot upward glide (`240ms` `ease_out`, `+14px -> 0` + fade `0.01 -> 1.0`) for newly
    /// mounted special diagnostic cards. Keyed via `window.use_keyed_state` so subsequent
    /// streaming updates never restart the entrance; `0ms` when `reduce_motion` or `!animate`.
    pub fn animate_card_enter(
        id: impl Into<SharedString>,
        el: AnyElement,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        animate_delayed_glide_enter(
            format!("special-card-enter-{}", id.into()),
            el,
            animate,
            Duration::ZERO,
            NORMAL,
            14.0,
            ease_out(),
            window,
            cx,
        )
    }

    /// One-shot first/live user bubble entrance (`240ms` `ease_out`, `+14px -> 0` + fade).
    pub fn animate_user_bubble_enter(
        id: impl Into<SharedString>,
        el: AnyElement,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        animate_delayed_glide_enter(
            format!("user-bubble-enter-{}", id.into()),
            el,
            animate,
            Duration::ZERO,
            NORMAL,
            14.0,
            ease_out(),
            window,
            cx,
        )
    }

    /// One-shot staggered user action bar entrance (`+90ms` delay, `160ms` `ease_out`, `+4px -> 0`).
    pub fn animate_user_actions_enter(
        id: impl Into<SharedString>,
        el: AnyElement,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        animate_delayed_glide_enter(
            format!("user-actions-enter-{}", id.into()),
            el,
            animate,
            USER_ACTIONS_STAGGER,
            USER_ACTIONS_ENTER,
            4.0,
            ease_out(),
            window,
            cx,
        )
    }

    /// One-shot `"工作中"` status row entrance (`+60ms` stagger, `220ms` `ease_out`, `+8px -> 0`).
    pub fn animate_working_row_enter(
        id: impl Into<SharedString>,
        el: AnyElement,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        animate_delayed_glide_enter(
            format!("working-row-enter-{}", id.into()),
            el,
            animate,
            WORKING_STAGGER,
            POPOVER_OPEN,
            8.0,
            ease_out(),
            window,
            cx,
        )
    }

    /// One-shot subtle rise entrance (`500ms` `cubic-bezier(0, 0, 0.2, 1)`, `+2px -> 0`) for newly
    /// mounted live streaming assistant text blocks, complementing per-word fade.
    pub fn animate_stream_rise_enter(
        id: impl Into<SharedString>,
        el: AnyElement,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        animate_delayed_glide_enter(
            format!("stream-rise-enter-{}", id.into()),
            el,
            animate,
            Duration::ZERO,
            STREAM_RISE,
            2.0,
            ease_stream_out(),
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn animate_delayed_glide_enter(
        state_key: String,
        el: AnyElement,
        animate: bool,
        delay: Duration,
        duration: Duration,
        start_dy_px: f32,
        curve: impl Fn(f32) -> f32,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let reduce_motion = cx.reduce_motion();
        let now = cx.background_executor().now();
        let state = window.use_keyed_state(SharedString::from(state_key), cx, |_, _| {
            if animate && !reduce_motion {
                Some(now)
            } else {
                None
            }
        });
        if reduce_motion {
            state.update(cx, |started, _| *started = None);
            return el;
        }
        let Some(started) = *state.read(cx) else {
            return el;
        };
        let elapsed = now.saturating_duration_since(started);
        let total = delay.saturating_add(duration);
        if elapsed >= total || duration.is_zero() {
            state.update(cx, |s, _| *s = None);
            return el;
        }
        window.request_animation_frame();
        let t = if elapsed <= delay {
            0.0
        } else {
            let local = elapsed.saturating_sub(delay);
            let raw = (local.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
            curve(raw).clamp(0.0, 1.0)
        };
        let dy = snap_device_px(start_dy_px * (1.0 - t), window.scale_factor());
        div()
            .w_full()
            .relative()
            .top(px(dy))
            .opacity(0.01 + 0.99 * t)
            .child(el)
            .into_any_element()
    }

    /// Returns an interruptible `Icon` rotated cleanly (`base_down`: `0->180deg` dropdown; `!base_down`: `0->90deg` disclosure).
    pub fn animated_chevron(
        id: impl Into<SharedString>,
        expanded: bool,
        base_down: bool,
        size_px: Pixels,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> Icon {
        let tid: TransitionId = SharedString::from(format!("chev-{}", id.into())).into();
        let target = if expanded {
            if base_down { 0.5 } else { 0.25 }
        } else {
            0.0
        };
        let duration = if expanded { NORMAL } else { SURFACE_CLOSE };
        let turns = transition(
            tid,
            target,
            Transition::new(duration).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        Icon::new(if base_down {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(size_px)
        .text_color(color)
        .rotate(percentage(turns))
    }

    /// Continuous `850ms` linear rotation for any SVG icon (e.g. `LoaderCircle`, `RefreshCw`).
    /// Freezes at `0 FPS` when `!animate_allowed`, `reduce_motion`, unfocused, minimized, or scrolled offscreen.
    pub fn animated_spin_icon(
        id: impl Into<SharedString>,
        icon: IconName,
        size_px: Pixels,
        color: Hsla,
        animate_allowed: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let vp = window.viewport_size();
        let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
        let should_spin = animate_allowed
            && !cx.reduce_motion()
            && window.is_window_active()
            && window.is_visible()
            && !minimized;
        if !should_spin {
            return Icon::new(icon)
                .size(size_px)
                .text_color(color)
                .into_any_element();
        }
        let state_id = SharedString::from(format!("spinner-start-{}", id.into()));
        let started_at =
            window.use_keyed_state(state_id, cx, |_, cx| cx.background_executor().now());
        let elapsed_ms = cx
            .background_executor()
            .now()
            .saturating_duration_since(*started_at.read(cx))
            .as_millis();
        let cycle_ms = SPINNER_CYCLE.as_millis();
        let turns = ((elapsed_ms % cycle_ms) as f32 / cycle_ms as f32).clamp(0.0, 1.0);
        div()
            .relative()
            .size(size_px)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                canvas(
                    |bounds, window, _| {
                        if bounds.intersects(&window.content_mask().bounds) {
                            window.request_animation_frame();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                Icon::new(icon)
                    .size(size_px)
                    .text_color(color)
                    .rotate(percentage(turns)),
            )
            .into_any_element()
    }

    /// Continuous `850ms` linear spinner (`storybook.html` `.spin-icon`) using GPU SVG rotation.
    /// Freezes at `0 FPS` when `!animate_allowed`, `reduce_motion`, unfocused, minimized, or scrolled offscreen.
    pub fn animated_spinner(
        id: impl Into<SharedString>,
        size_px: Pixels,
        color: Hsla,
        animate_allowed: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        animated_spin_icon(
            id,
            IconName::LoaderCircle,
            size_px,
            color,
            animate_allowed,
            window,
            cx,
        )
    }

    /// Theme-aligned `14×14px` track + `108°` accent arc spinner (`DY3zB` / `storybook.html` `.cmp-mic-loader`).
    /// Supports entrance scale & rotation offset for spring icon morphing, and freezes at `0 FPS` when unfocused/minimized/reduced-motion.
    #[allow(clippy::too_many_arguments)]
    pub fn animated_accent_ring_spinner(
        id: impl Into<SharedString>,
        size_px: Pixels,
        track_color: Hsla,
        arc_color: Hsla,
        scale_ratio: f32,
        extra_angle_rad: f32,
        opacity: f32,
        animate_allowed: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let vp = window.viewport_size();
        let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
        let should_spin = animate_allowed
            && !cx.reduce_motion()
            && window.is_window_active()
            && window.is_visible()
            && !minimized;
        let state_id = SharedString::from(format!("accent-ring-spin-{}", id.into()));
        let started_at =
            window.use_keyed_state(state_id, cx, |_, cx| cx.background_executor().now());
        let turns = if should_spin {
            let elapsed_ms = cx
                .background_executor()
                .now()
                .saturating_duration_since(*started_at.read(cx))
                .as_millis();
            let cycle_ms = SPINNER_CYCLE.as_millis();
            (elapsed_ms % cycle_ms) as f32 / cycle_ms as f32
        } else {
            0.0
        };
        let alpha = opacity.clamp(0.0, 1.0);
        let eff_scale = scale_ratio.clamp(0.5, 1.2);
        let track_col = track_color.opacity(alpha);
        let arc_col = arc_color.opacity(alpha);
        canvas(
            move |bounds, window, _| {
                if should_spin && bounds.intersects(&window.content_mask().bounds) {
                    window.request_animation_frame();
                }
            },
            move |bounds, (), window, _| {
                use std::f32::consts::{FRAC_PI_2, TAU};
                let cx_f = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy_f = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let base_r =
                    (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.5 - 1.5)
                        .max(2.0);
                let r = base_r * eff_scale;
                let stroke_w = (2.0 * eff_scale).clamp(1.2, 2.2);

                let mut track_pts = Vec::with_capacity(48);
                for i in 0..48 {
                    let theta = -FRAC_PI_2 + TAU * (i as f32 / 48.0);
                    track_pts.push(point(
                        px(cx_f + r * theta.cos()),
                        px(cy_f + r * theta.sin()),
                    ));
                }
                let mut track_builder = PathBuilder::stroke(px(stroke_w));
                track_builder.add_polygon(&track_pts, true);
                if let Ok(path) = track_builder.build() {
                    window.paint_path(path, track_col);
                }

                let start_angle = -FRAC_PI_2 + extra_angle_rad + turns * TAU;
                let sweep = TAU * 0.30; // 108 deg matching DY3zB / storybook.html
                let steps = 20usize;
                let mut arc_builder = PathBuilder::stroke(px(stroke_w));
                for i in 0..=steps {
                    let theta = start_angle + sweep * (i as f32 / steps as f32);
                    let pt = point(px(cx_f + r * theta.cos()), px(cy_f + r * theta.sin()));
                    if i == 0 {
                        arc_builder.move_to(pt);
                    } else {
                        arc_builder.line_to(pt);
                    }
                }
                if let Ok(path) = arc_builder.build() {
                    window.paint_path(path, arc_col);
                }
            },
        )
        .size(size_px)
        .flex_shrink_0()
        .into_any_element()
    }

    /// Dual-layer spring icon crossfade (`240ms ease_spring` to `active_icon`, `150ms ease_out` back to `idle_icon`,
    /// `scale(0.65 -> 1.0)`, zero blur, zero layout shift; `0ms` in `reduce_motion`).
    #[allow(clippy::too_many_arguments)]
    pub fn animated_icon_swap(
        id: impl Into<SharedString>,
        active: bool,
        idle_icon: IconName,
        active_icon: IconName,
        size_px: Pixels,
        idle_color: Hsla,
        active_color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        if cx.reduce_motion() {
            return Icon::new(if active { active_icon } else { idle_icon })
                .size(size_px)
                .text_color(if active { active_color } else { idle_color })
                .into_any_element();
        }
        let tid: TransitionId = SharedString::from(format!("icon-swap-{}", id.into())).into();
        let target = if active { 1.0_f32 } else { 0.0_f32 };
        let tr = if active {
            Transition::new(NORMAL).ease(ease_spring())
        } else {
            Transition::new(SURFACE_CLOSE).ease(ease_out())
        };
        let p = transition(tid, target, tr, window, cx);
        let op = p.clamp(0.0, 1.0);
        if op <= 0.005 {
            return Icon::new(idle_icon)
                .size(size_px)
                .text_color(idle_color)
                .into_any_element();
        }
        if op >= 0.995 && (p - 1.0).abs() < 0.005 {
            return Icon::new(active_icon)
                .size(size_px)
                .text_color(active_color)
                .into_any_element();
        }
        let idle_s = (0.65 + 0.35 * (1.0 - op)).clamp(0.65, 1.0);
        let active_s = (0.65 + 0.35 * p).clamp(0.65, 1.15);
        div()
            .relative()
            .size(size_px)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(1.0 - op)
                    .child(
                        Icon::new(idle_icon)
                            .size(size_px)
                            .text_color(idle_color)
                            .transform(Transformation::scale(size(idle_s, idle_s))),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(op)
                    .child(
                        Icon::new(active_icon)
                            .size(size_px)
                            .text_color(active_color)
                            .transform(Transformation::scale(size(active_s, active_s))),
                    ),
            )
            .into_any_element()
    }

    /// Returns an asymmetric spring-scaled copy/check icon (`240ms ease_spring` enter / `150ms ease_out` restore, zero blur).
    pub fn animated_copy_icon(
        id: impl Into<SharedString>,
        copied: bool,
        size_px: Pixels,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> Icon {
        let tid: TransitionId = SharedString::from(format!("copy-{}", id.into())).into();
        let target = if copied { 1.0 } else { 0.0 };
        let tr = if copied {
            Transition::new(NORMAL).ease(ease_spring())
        } else {
            Transition::new(SURFACE_CLOSE).ease(ease_out())
        };
        let prog = transition(tid, target, tr, window, cx);
        let s = if copied {
            (0.65 + 0.35 * prog).clamp(0.65, 1.12)
        } else {
            (0.65 + 0.35 * (1.0 - prog.clamp(0.0, 1.0))).clamp(0.65, 1.0)
        };
        Icon::new(if copied {
            IconName::Check
        } else {
            IconName::Copy
        })
        .size(size_px)
        .text_color(color)
        .transform(Transformation::scale(size(s, s)))
    }

    /// Interruptible `240ms ease_out` progress ratio (`0.0..=1.0`) for meters, rings, and progress bars.
    pub fn animated_progress_ratio(
        id: impl Into<SharedString>,
        ratio: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> f32 {
        let clamped = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let tid: TransitionId = SharedString::from(format!("progress-{}", id.into())).into();
        transition(
            tid,
            clamped,
            Transition::new(NORMAL).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0)
    }

    /// Angular frequency (`rad/s`) for synchronized critically-damped context capacity & metric springs.
    pub const CONTEXT_SPRING_OMEGA: f64 = 14.0;

    /// Exact closed-form step for a critically-damped scalar spring (zero overshoot, C1 continuous).
    pub fn step_critically_damped_spring_f64(
        pos: f64,
        vel: f64,
        target: f64,
        dt_sec: f64,
        omega: f64,
        pos_eps: f64,
        vel_eps: f64,
    ) -> (f64, f64, bool) {
        if !target.is_finite() {
            return (0.0, 0.0, true);
        }
        if !pos.is_finite() || !vel.is_finite() {
            return (target, 0.0, true);
        }
        let dt = dt_sec.clamp(0.0, 0.05);
        let x0 = pos - target;
        if x0.abs() <= pos_eps && vel.abs() <= vel_eps {
            return (target, 0.0, true);
        }
        if dt == 0.0 {
            return (pos, vel, false);
        }
        let c1 = x0;
        let c2 = vel + omega * x0;
        let decay = (-omega * dt).exp();
        let next_pos = target + (c1 + c2 * dt) * decay;
        let next_vel = (c2 - omega * (c1 + c2 * dt)) * decay;
        if (next_pos - target).abs() <= pos_eps && next_vel.abs() <= vel_eps {
            (target, 0.0, true)
        } else {
            (next_pos, next_vel, false)
        }
    }

    /// Scoped, interruptible critically-damped scalar spring for live metrics (tokens, percent, cache rate).
    ///
    /// Snaps immediately when `scope_key` changes (session switch / popover reopen), on first non-null
    /// reading, or when `reduce_motion` is active; smoothly retargets with preserved velocity during live updates.
    #[allow(clippy::too_many_arguments)]
    pub fn animated_spring_f64(
        id: impl Into<SharedString>,
        scope_key: &str,
        target: Option<f64>,
        omega: f64,
        pos_eps: f64,
        vel_eps: f64,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<f64> {
        #[derive(Clone)]
        struct SpringScalarState {
            scope_key: String,
            pos: f64,
            vel: f64,
            last_tick: Instant,
            initialized: bool,
        }

        let state_id = SharedString::from(format!("spring-f64-{}", id.into()));
        let now = cx.background_executor().now();
        let initial_scope = scope_key.to_owned();
        let state = window.use_keyed_state(state_id, cx, |_, _| SpringScalarState {
            scope_key: initial_scope,
            pos: 0.0,
            vel: 0.0,
            last_tick: now,
            initialized: false,
        });
        let reduce_motion = cx.reduce_motion();
        let vp = window.viewport_size();
        let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
        let window_live = window.is_visible() && !minimized;

        let (result, keep_running) = state.update(cx, |st, _| {
            let Some(t) = target.filter(|v| v.is_finite()) else {
                st.initialized = false;
                st.vel = 0.0;
                st.last_tick = now;
                return (None, false);
            };
            let scope_changed = st.scope_key != scope_key;
            if reduce_motion || !st.initialized || scope_changed {
                st.scope_key.clear();
                st.scope_key.push_str(scope_key);
                st.pos = t;
                st.vel = 0.0;
                st.last_tick = now;
                st.initialized = true;
                return (Some(t), false);
            }
            let dt = now.saturating_duration_since(st.last_tick).as_secs_f64();
            st.last_tick = now;
            let (next_pos, next_vel, settled) =
                step_critically_damped_spring_f64(st.pos, st.vel, t, dt, omega, pos_eps, vel_eps);
            st.pos = next_pos;
            st.vel = next_vel;
            (Some(next_pos), !settled)
        });

        if keep_running && window_live {
            window.request_animation_frame();
        }
        result
    }

    /// Interruptible `150ms ease_out` checkbox container fill & border interpolation (`bg_workspace <-> accent_solid`).
    pub fn animated_checkbox_colors(
        id: impl Into<SharedString>,
        checked: bool,
        hovered: bool,
        palette: &super::DesktopPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> (Hsla, Hsla) {
        let key = id.into();
        let checked_t = transition(
            TransitionId::from(SharedString::from(format!("chk-bg-{key}"))),
            if checked { 1.0_f32 } else { 0.0_f32 },
            Transition::new(FAST).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let hover_t = transition(
            TransitionId::from(SharedString::from(format!("chk-hov-{key}"))),
            if hovered && !checked {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(FAST).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let rest_border = lerp_hsla(palette.border_strong, palette.border_focus, hover_t);
        let bg = lerp_hsla(palette.bg_workspace, palette.accent_solid, checked_t);
        let border = lerp_hsla(rest_border, palette.accent_solid, checked_t);
        (bg, border)
    }

    /// Animates a modal backdrop scrim fade-in (`240ms` `ease_out`, `0ms` in `reduce_motion`).
    pub fn animate_scrim_enter<E: IntoElement + Styled + 'static>(
        id: impl Into<gpui::ElementId>,
        el: E,
    ) -> impl IntoElement {
        el.with_animation(
            id,
            Animation::new(MODAL_OPEN).with_easing(ease_out()),
            move |el, d| {
                let raw = d.clamp(0.0, 1.0);
                el.opacity(0.01 + 0.99 * raw)
            },
        )
    }

    /// Samples an interruptible `0.0 <-> 1.0` surface presence transition (`open_dur` open / `SURFACE_CLOSE` close).
    pub fn surface_presence(
        id: impl Into<TransitionId>,
        open: bool,
        open_dur: Duration,
        window: &mut Window,
        cx: &mut App,
    ) -> f32 {
        surface_presence_with_motion(id, open, open_dur, true, window, cx)
    }

    pub fn surface_presence_with_motion(
        id: impl Into<TransitionId>,
        open: bool,
        open_dur: Duration,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> f32 {
        let duration = match (animate, open) {
            (false, _) => Duration::ZERO,
            (true, true) => open_dur,
            (true, false) => SURFACE_CLOSE,
        };
        transition(
            id,
            if open { 1.0_f32 } else { 0.0 },
            Transition::new(duration).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0)
    }

    /// Keyed `120ms ease_out` press progress (`0.0 <-> 1.0`) for button press tint feedback.
    pub fn animated_press_progress(
        id: impl Into<SharedString>,
        pressed: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> f32 {
        let tid: TransitionId = SharedString::from(format!("press-bg-{}", id.into())).into();
        transition(
            tid,
            if pressed { 1.0_f32 } else { 0.0 },
            Transition::new(PRESS).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0)
    }

    /// Renders an interruptible vector `checkStroke` path animation (`340ms ease_spring` check / `150ms ease_out` uncheck) via GPUI `canvas` + `PathBuilder::stroke`.
    pub fn animated_checkbox_mark(
        id: impl Into<SharedString>,
        checked: bool,
        size_px: Pixels,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let tid: TransitionId = SharedString::from(format!("chk-{}", id.into())).into();
        let dur = if checked { SLOW } else { SURFACE_CLOSE };
        let t = if checked {
            Transition::new(dur).ease(ease_spring())
        } else {
            Transition::new(dur).ease(ease_out())
        };
        let p = transition(tid, if checked { 1.0 } else { 0.0 }, t, window, cx).clamp(0.0, 1.0);
        (p > 0.01).then(|| {
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    if w <= 0.0 || h <= 0.0 {
                        return;
                    }
                    let p0 = point(
                        bounds.origin.x + px(w * 0.16),
                        bounds.origin.y + px(h * 0.54),
                    );
                    let p1 = point(
                        bounds.origin.x + px(w * 0.41),
                        bounds.origin.y + px(h * 0.78),
                    );
                    let p2 = point(
                        bounds.origin.x + px(w * 0.85),
                        bounds.origin.y + px(h * 0.24),
                    );
                    let split = 0.34_f32;
                    let stroke_w = px((w * 0.16).clamp(1.4, 2.2));
                    let mut builder = PathBuilder::stroke(stroke_w);
                    builder.move_to(p0);
                    if p <= split {
                        let t = (p / split).clamp(0.0, 1.0);
                        let mid = point(p0.x + (p1.x - p0.x) * t, p0.y + (p1.y - p0.y) * t);
                        builder.line_to(mid);
                    } else {
                        let t = ((p - split) / (1.0 - split)).clamp(0.0, 1.0);
                        let end = point(p1.x + (p2.x - p1.x) * t, p1.y + (p2.y - p1.y) * t);
                        builder.line_to(p1);
                        builder.line_to(end);
                    }
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .size(size_px)
            .into_any_element()
        })
    }

    static COLLAPSE_LAYOUT_EPOCH: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    /// Monotonic epoch bumped while any `animated_collapse*` transition is actively changing
    /// height (and once on settle) so GPUI virtual `ListState` re-measures expanding/collapsing
    /// rows without polling or burning frames at rest.
    pub fn collapse_layout_epoch() -> u64 {
        COLLAPSE_LAYOUT_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn bump_collapse_layout_epoch() {
        COLLAPSE_LAYOUT_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    struct CollapseState {
        height: Pixels,
        body_focus: gpui::FocusHandle,
        was_animating: bool,
    }

    /// Context adapter allowing `animated_collapse*` to accept either `&mut App` or `&mut Context<T>`.
    pub trait CollapseAppCx {
        fn as_app(&self) -> &App;
        fn as_app_mut(&mut self) -> &mut App;
    }

    impl CollapseAppCx for App {
        fn as_app(&self) -> &App {
            self
        }

        fn as_app_mut(&mut self) -> &mut App {
            self
        }
    }

    impl<T: 'static> CollapseAppCx for gpui::Context<'_, T> {
        fn as_app(&self) -> &App {
            self
        }

        fn as_app_mut(&mut self) -> &mut App {
            self
        }
    }

    /// Measures the unconstrained body even at rest, so nested and streaming
    /// content can resize. Only the measured space remains during the exit.
    pub fn animated_collapse<C: CollapseAppCx>(
        id: impl Into<SharedString>,
        open: bool,
        window: &mut Window,
        cx: &mut C,
        build_content: impl FnOnce(&mut Window, &mut C) -> AnyElement,
    ) -> Option<AnyElement> {
        animated_collapse_impl(id, open, false, window, cx, |_, window, cx| {
            build_content(window, cx)
        })
    }

    /// Interruptible collapse (`240ms` open / `150ms` close) that preserves a visual-only
    /// (`interactive = false`) snapshot of the content while closing so collapsed panels
    /// clip and fade smoothly instead of flashing a blank gap.
    pub fn animated_collapse_with_exit<C: CollapseAppCx>(
        id: impl Into<SharedString>,
        open: bool,
        window: &mut Window,
        cx: &mut C,
        build_content: impl FnOnce(bool, &mut Window, &mut C) -> AnyElement,
    ) -> Option<AnyElement> {
        animated_collapse_impl(id, open, true, window, cx, build_content)
    }

    fn animated_collapse_impl<C: CollapseAppCx>(
        id: impl Into<SharedString>,
        open: bool,
        render_inert_on_exit: bool,
        window: &mut Window,
        cx: &mut C,
        build_content: impl FnOnce(bool, &mut Window, &mut C) -> AnyElement,
    ) -> Option<AnyElement> {
        use gpui_kit::component::ElementExt as _;

        let key = id.into();
        let state_id = SharedString::from(format!("collapse-measure-{key}"));
        let state = window.use_keyed_state(state_id, cx.as_app_mut(), |_, cx| CollapseState {
            height: px(0.0),
            body_focus: cx.focus_handle(),
            was_animating: false,
        });
        let height = state.read(cx.as_app()).height;
        let body_focus = state.read(cx.as_app()).body_focus.clone();
        let duration = if open { NORMAL } else { SURFACE_CLOSE };
        let progress = transition(
            SharedString::from(format!("collapse-{key}")),
            if open { 1.0_f32 } else { 0.0 },
            Transition::new(duration).ease(ease_out()),
            window,
            cx.as_app_mut(),
        )
        .clamp(0.0, 1.0);

        let is_animating = if open {
            progress < 0.999
        } else {
            progress > 0.001 && height > px(0.0)
        };
        let prev_animating = state.read(cx.as_app()).was_animating;
        if is_animating || prev_animating {
            bump_collapse_layout_epoch();
            if prev_animating != is_animating {
                state.update(cx.as_app_mut(), |s, _| s.was_animating = is_animating);
            }
        }

        if !open {
            if body_focus.contains_focused(window, cx.as_app()) {
                window.blur(cx.as_app_mut());
            }
            if progress <= 0.001 || height <= px(0.0) {
                return None;
            }
            if render_inert_on_exit {
                let inert_content = build_content(false, window, cx);
                return Some(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .h(height * progress)
                        .overflow_hidden()
                        .opacity(0.01 + 0.99 * progress)
                        .child(div().w_full().flex_shrink_0().child(inert_content))
                        .into_any_element(),
                );
            }
            return Some(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .h(height * progress)
                    .into_any_element(),
            );
        }

        let settled = progress >= 0.999;
        let reveal = progress.max(0.01);
        let content = build_content(true, window, cx);
        let body = div()
            .id(key)
            .track_focus(&body_focus)
            .w_full()
            .flex_shrink_0()
            .on_prepaint(move |bounds, window, cx| {
                if state.read(cx).height != bounds.size.height {
                    state.update(cx, |state, _| state.height = bounds.size.height);
                    bump_collapse_layout_epoch();
                    if !settled {
                        window.request_animation_frame();
                    }
                }
            })
            .child(content);
        let wrapper = div().w_full().flex().flex_col().flex_shrink_0().child(body);
        Some(if settled {
            wrapper.into_any_element()
        } else {
            let clip_h = if height > px(0.0) {
                (height * reveal).max(px(1.0))
            } else {
                px(1.0)
            };
            wrapper
                .max_h(clip_h)
                .overflow_hidden()
                .opacity(0.01 + 0.99 * progress)
                .into_any_element()
        })
    }

    pub struct PointerFlag {
        active: bool,
        _activation: Subscription,
    }

    impl PointerFlag {
        pub(crate) fn keyed(
            id: impl Into<ElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (bool, Entity<Self>) {
            let state =
                window.use_keyed_state(id, cx, |window, cx: &mut gpui::Context<Self>| Self {
                    active: false,
                    _activation: cx.observe_window_activation(window, |this, window, cx| {
                        if !window.is_window_active() && this.active {
                            this.active = false;
                            cx.notify();
                        }
                    }),
                });
            if !window.is_window_active() || !window.is_window_hovered() {
                Self::set(&state, false, cx);
            }
            (state.read(cx).active, state)
        }

        pub(crate) fn set(state: &Entity<Self>, active: bool, cx: &mut App) {
            if state.read(cx).active != active {
                state.update(cx, |this, cx| {
                    this.active = active;
                    cx.notify();
                });
            }
        }

        pub(crate) fn enter(state: &Entity<Self>, window: &Window, cx: &mut App) {
            Self::set(
                state,
                window.is_window_active() && window.is_window_hovered(),
                cx,
            );
        }
    }

    /// Keyed hover flag for hairline list rows. Automatically clears when the window deactivates
    /// without blocking background `WM_MOUSEMOVE` hit-testing.
    pub(crate) fn hairline_hover_state(
        id: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Entity<PointerFlag>) {
        let state_id = SharedString::from(format!("hairline-hover-flag-{}", id.into()));
        let state = window.use_keyed_state(
            state_id,
            cx,
            |window, cx: &mut gpui::Context<PointerFlag>| PointerFlag {
                active: false,
                _activation: cx.observe_window_activation(window, |this, window, cx| {
                    if !window.is_window_active() && this.active {
                        this.active = false;
                        cx.notify();
                    }
                }),
            },
        );
        (state.read(cx).active, state)
    }

    /// Interruptible `150ms ease_out` hover progress (`0.0..=1.0`) shared by a hairline row's
    /// bottom accent border and its paired jump/expand action text & chevron (`0ms` under `reduce_motion`).
    pub fn hairline_hover_progress(
        id: impl Into<SharedString>,
        hovered: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> f32 {
        let tid: TransitionId = SharedString::from(format!("hairline-hover-{}", id.into())).into();
        transition(
            tid,
            if hovered { 1.0_f32 } else { 0.0 },
            Transition::new(FAST).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0)
    }

    /// Interruptible `150ms ease_out` hairline bottom-border accent color (`$border-subtle` <-> `$accent-solid`).
    /// Snaps in `0ms` when `reduce_motion` is enabled and requests zero idle frames once settled.
    pub fn hairline_hover_color(
        id: impl Into<SharedString>,
        hovered: bool,
        rest_color: Hsla,
        hover_color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> Hsla {
        let prog = hairline_hover_progress(id, hovered, window, cx);
        lerp_hsla(rest_color, hover_color, prog)
    }

    pub(crate) fn icon_press_state(
        id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Entity<PointerFlag>) {
        PointerFlag::keyed(
            SharedString::from(format!("icon-press-state-{id}")),
            window,
            cx,
        )
    }

    pub(crate) trait IconPressExt: StatefulInteractiveElement {
        fn on_icon_press(self, state: Entity<PointerFlag>) -> Self {
            let down = state.clone();
            let up = state.clone();
            let motion = state.clone();
            self.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                PointerFlag::enter(&down, window, cx);
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                PointerFlag::set(&up, false, cx)
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                PointerFlag::set(&state, false, cx)
            })
            .on_mouse_move(move |event, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    PointerFlag::set(&motion, false, cx);
                }
            })
        }
    }

    impl<E: StatefulInteractiveElement> IconPressExt for E {}

    #[cfg(all(test, windows))]
    #[gpui::test]
    fn icon_press_clears_on_native_pointer_leave_and_deactivation(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, Context, InputEvent as _, MouseDownEvent, Render};
        use gpui_kit::test::TestWindowExt as _;
        use std::{cell::Cell, rc::Rc};

        struct Probe(Rc<Cell<bool>>);
        impl Render for Probe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let (pressed, state) = icon_press_state("press-probe", window, cx);
                self.0.set(pressed);
                div()
                    .size_full()
                    .child(div().id("press-probe").size(px(40.0)).on_icon_press(state))
            }
        }

        let pressed = Rc::new(Cell::new(false));
        let win = cx.add_window(|_, _| Probe(pressed.clone()));
        let draw = |cx: &mut gpui::TestAppContext| {
            cx.update_window(*win, |_, window, cx| window.render_frame(cx))
                .unwrap();
        };
        let down = |cx: &mut gpui::TestAppContext| {
            cx.update_window(*win, |_, window, cx| {
                window.render_frame(cx);
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(20.0), px(20.0)),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            })
            .unwrap();
            draw(cx);
            assert!(pressed.get());
        };
        cx.simulate_window_pointer_state(*win, true, true);
        down(cx);
        cx.simulate_window_pointer_state(*win, true, false);
        draw(cx);
        assert!(!pressed.get());

        cx.simulate_window_pointer_state(*win, true, true);
        down(cx);
        cx.simulate_window_pointer_state(*win, false, false);
        // Reactivate before a redraw; the activation observer must still reset the flag.
        cx.simulate_window_pointer_state(*win, true, true);
        draw(cx);
        assert!(!pressed.get());
    }

    /// Applies `120ms ease_out` `scale(1.0 -> 0.92)` directly to an SVG `Icon` on press (`0ms` in `reduce_motion`).
    pub fn animated_icon_press(
        id: impl Into<SharedString>,
        pressed: bool,
        icon: Icon,
        window: &mut Window,
        cx: &mut App,
    ) -> Icon {
        let tid: TransitionId = SharedString::from(format!("icon-press-{}", id.into())).into();
        let p = transition(
            tid,
            if pressed { 1.0_f32 } else { 0.0 },
            Transition::new(PRESS).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        if p <= 0.001 {
            icon
        } else {
            let s = 1.0 - 0.08 * p;
            icon.transform(Transformation::scale(size(s, s)))
        }
    }

    /// Keyed `150ms ease_out` state progress (`0.0 <-> 1.0`) for hover/focus color and shadow interpolation.
    pub fn animated_state_progress(
        id: impl Into<SharedString>,
        active: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> f32 {
        let tid: TransitionId = SharedString::from(format!("state-{}", id.into())).into();
        transition(
            tid,
            if active { 1.0_f32 } else { 0.0 },
            Transition::new(FAST).ease(ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0)
    }

    /// Linearly interpolates two `Hsla` colors in premultiplied RGBA space so blending opaque dark
    /// surfaces with low-alpha light overlays (e.g. `bg_item_active` <-> `bg_active_press`) never flashes white.
    pub fn lerp_hsla(from: Hsla, to: Hsla, t: f32) -> Hsla {
        let t = t.clamp(0.0, 1.0);
        if t <= 0.0 {
            return from;
        }
        if t >= 1.0 {
            return to;
        }
        let a = Rgba::from(from);
        let b = Rgba::from(to);
        let out_a = a.a + (b.a - a.a) * t;
        if out_a <= 1e-5 {
            return gpui_kit::transparent_black();
        }
        let pr = a.r * a.a + (b.r * b.a - a.r * a.a) * t;
        let pg = a.g * a.a + (b.g * b.a - a.g * a.a) * t;
        let pb = a.b * a.a + (b.b * b.a - a.b * a.a) * t;
        Hsla::from(Rgba {
            r: (pr / out_a).clamp(0.0, 1.0),
            g: (pg / out_a).clamp(0.0, 1.0),
            b: (pb / out_a).clamp(0.0, 1.0),
            a: out_a.clamp(0.0, 1.0),
        })
    }

    /// Interpolates focus/elevation shadow lists smoothly over `t in [0, 1]`.
    pub fn lerp_shadows(from: &[BoxShadow], to: &[BoxShadow], t: f32) -> Vec<BoxShadow> {
        let t = t.clamp(0.0, 1.0);
        if t <= 0.0 {
            return from.to_vec();
        }
        if t >= 1.0 {
            return to.to_vec();
        }
        if from.is_empty() {
            return scale_shadows(to.to_vec(), t);
        }
        if to.is_empty() {
            return scale_shadows(from.to_vec(), 1.0 - t);
        }
        let len = from.len().max(to.len());
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            match (from.get(i), to.get(i)) {
                (Some(a), Some(b)) => out.push(BoxShadow {
                    color: lerp_hsla(a.color, b.color, t),
                    offset: point(
                        a.offset.x + (b.offset.x - a.offset.x) * t,
                        a.offset.y + (b.offset.y - a.offset.y) * t,
                    ),
                    blur_radius: a.blur_radius + (b.blur_radius - a.blur_radius) * t,
                    spread_radius: a.spread_radius + (b.spread_radius - a.spread_radius) * t,
                    inset: a.inset,
                }),
                (Some(a), None) => {
                    let mut s = a.clone();
                    s.color.a *= 1.0 - t;
                    out.push(s);
                }
                (None, Some(b)) => {
                    let mut s = b.clone();
                    s.color.a *= t;
                    out.push(s);
                }
                (None, None) => {}
            }
        }
        out
    }

    struct FlipRowState {
        scope: SharedString,
        y: Pixels,
        anim: Option<(Instant, Pixels)>,
    }

    /// FLIP for fixed-stride rows. Use the unanimated list-local position so
    /// scrolling, geometry and the previous transform cannot enter the delta.
    /// A filter or session change establishes a new baseline.
    pub fn flip_row_offset_y(
        list_id: &'static str,
        item_key: &str,
        scope: &SharedString,
        y: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        flip_row_offset_y_with_duration(list_id, item_key, scope, y, FLIP_MOVE, window, cx)
    }

    pub fn flip_row_offset_y_with_duration(
        list_id: &'static str,
        item_key: &str,
        scope: &SharedString,
        y: Pixels,
        duration: Duration,
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        let state = window.with_element_namespace(list_id, |window| {
            window.use_keyed_state(SharedString::from(item_key.to_owned()), cx, |_, _| {
                FlipRowState {
                    scope: scope.clone(),
                    y,
                    anim: None,
                }
            })
        });
        let now = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let dur_secs = duration.as_secs_f32().max(0.001);
        let fast_curve = duration <= FAST;
        let offset = state.update(cx, |state, _| {
            let mut offset = state.anim.map_or(px(0.0), |(start, delta)| {
                let elapsed = now.saturating_duration_since(start);
                let progress = (elapsed.as_secs_f32() / dur_secs).min(1.0);
                let eased = if fast_curve {
                    ease_out()(progress)
                } else {
                    ease_in_out()(progress)
                };
                delta * (1.0 - eased)
            });
            if reduce_motion || state.scope != *scope {
                offset = px(0.0);
                state.anim = None;
            } else if state.y != y {
                let delta = state.y + offset - y;
                state.anim =
                    (delta.abs() >= px(1.0) && delta.abs() <= px(480.0)).then_some((now, delta));
                offset = state.anim.map_or(px(0.0), |(_, delta)| delta);
            } else if offset.abs() < px(0.01) {
                offset = px(0.0);
                state.anim = None;
            }
            state.scope = scope.clone();
            state.y = y;
            offset
        });
        if offset != px(0.0) {
            window.request_animation_frame();
        }
        offset
    }

    pub use super::tooltip::{
        DesktopTooltipExt, DesktopTooltips, TooltipHoverCallback, window_tooltip_overlay,
    };

    /// Segment of an inline status label partitioned into stationary text vs contiguous ASCII digits.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LabelSegment<'a> {
        Static(&'a str),
        Digits(&'a str),
    }

    /// Partitions `text` into alternating `Static` and contiguous ASCII `Digits` (`0..=9`) segments.
    pub fn split_label_digits(text: &str) -> Vec<LabelSegment<'_>> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut idx = 0usize;
        while idx < bytes.len() {
            let start = idx;
            let is_digit = bytes[idx].is_ascii_digit();
            idx += 1;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() == is_digit {
                idx += 1;
            }
            let slice = &text[start..idx];
            if is_digit {
                out.push(LabelSegment::Digits(slice));
            } else {
                out.push(LabelSegment::Static(slice));
            }
        }
        out
    }

    /// Minimal transition plan between two inline status labels.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum DigitDiffPlan {
        /// Strings are identical; zero motion.
        Unchanged,
        /// Non-digit static skeleton changed (e.g. `工作中 52s` -> `已工作 52.3s`); cross-slide whole label.
        FullSwap,
        /// Static skeleton is identical; only changed decimal places roll independently.
        /// Each tuple is `(digit_run_idx, right_place_idx, prev_digit, next_digit, roll_up)`.
        DigitsOnly(Vec<(usize, usize, Option<char>, char, bool)>),
    }

    /// Computes the minimal rolling diff between `prev` and `next`.
    ///
    /// Algorithm specification:
    /// 1. Split both strings into alternating `Static` and `Digits` runs via [`split_label_digits`].
    /// 2. If run count, run kinds, or any `Static` slice differs, return [`DigitDiffPlan::FullSwap`].
    /// 3. For each `Digits` run, compare right-to-left by decimal place value (`place = 0` is ones,
    ///    `place = 1` is tens, ...). Unchanged places stay stationary.
    /// 4. Roll direction is upward (`roll_up = true`) when numeric value increases or digit count grows,
    ///    and downward (`roll_up = false`) when numeric value decreases.
    pub fn plan_label_digit_diff(prev: &str, next: &str) -> DigitDiffPlan {
        if prev == next {
            return DigitDiffPlan::Unchanged;
        }
        let prev_segs = split_label_digits(prev);
        let next_segs = split_label_digits(next);
        if prev_segs.len() != next_segs.len() {
            return DigitDiffPlan::FullSwap;
        }
        let mut digit_run_idx = 0usize;
        let mut changes = Vec::new();
        for (p, n) in prev_segs.iter().zip(next_segs.iter()) {
            match (p, n) {
                (LabelSegment::Static(ps), LabelSegment::Static(ns)) => {
                    if ps != ns {
                        return DigitDiffPlan::FullSwap;
                    }
                }
                (LabelSegment::Digits(pd), LabelSegment::Digits(nd)) => {
                    if pd != nd {
                        let roll_up = match nd.len().cmp(&pd.len()) {
                            std::cmp::Ordering::Greater => true,
                            std::cmp::Ordering::Less => false,
                            std::cmp::Ordering::Equal => nd >= pd,
                        };
                        let p_bytes = pd.as_bytes();
                        let n_bytes = nd.as_bytes();
                        for (pos, &nb) in n_bytes.iter().enumerate() {
                            let place = n_bytes.len() - 1 - pos;
                            let prev_digit = p_bytes
                                .len()
                                .checked_sub(1 + place)
                                .map(|idx| p_bytes[idx] as char);
                            let next_digit = nb as char;
                            if prev_digit != Some(next_digit) {
                                changes.push((
                                    digit_run_idx,
                                    place,
                                    prev_digit,
                                    next_digit,
                                    roll_up,
                                ));
                            }
                        }
                    }
                    digit_run_idx += 1;
                }
                _ => return DigitDiffPlan::FullSwap,
            }
        }
        if changes.is_empty() {
            DigitDiffPlan::FullSwap
        } else {
            DigitDiffPlan::DigitsOnly(changes)
        }
    }

    #[derive(Clone, Copy)]
    struct DigitSlotSwap {
        prev: Option<char>,
        roll_up: bool,
        started_at: Instant,
    }

    struct StatusLabelState {
        current: SharedString,
        full_swap: Option<(SharedString, Instant)>,
        digit_swaps: std::collections::BTreeMap<(usize, usize), DigitSlotSwap>,
    }

    #[derive(Clone, Copy)]
    struct ActiveDigitSwap {
        prev: Option<char>,
        progress: f32,
        dir: f32,
    }

    type ActiveDigitSwaps = std::collections::BTreeMap<(usize, usize), ActiveDigitSwap>;

    /// OpenType tabular numerals (`tnum=1`) so numeric counters maintain uniform glyph width.
    pub fn tabular_nums_features() -> FontFeatures {
        FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
    }

    /// Measures the maximum logical advance width of ASCII digits `0..=9` under `typography`
    /// with `tnum=1`, snapped up to a full device pixel so every digit slot stays horizontally
    /// pinned regardless of proportional font fallbacks or rolling-digit transitions.
    fn measure_tabular_digit_width(typography: super::TypographyScale, window: &Window) -> f32 {
        let mut font = window.text_style().font();
        font.weight = typography.weight;
        font.features = tabular_nums_features();
        let mut max_w = 0.0_f32;
        for ch in '0'..='9' {
            let s = SharedString::from(ch.to_string());
            let run = TextRun {
                len: 1,
                font: font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let w = f32::from(
                window
                    .text_system()
                    .shape_line(s, typography.font_size, &[run], None)
                    .width,
            );
            max_w = max_w.max(w);
        }
        let scale = window.scale_factor().max(1.0);
        (max_w * scale).ceil() / scale
    }

    /// Digit-aware inline status label with `RunningLight` per-grapheme highlight sweep.
    ///
    /// Static text segments are ALWAYS shaped as single DirectWrite runs (via `StyledText` color
    /// highlights during sweep) and numeric digits occupy measured tabular-width slots so
    /// sweeping, rolling, and settled states share identical horizontal kerning with zero jitter.
    #[allow(clippy::too_many_arguments)]
    pub fn animated_status_label(
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        sweep_allowed: bool,
        sweep_started_at: Instant,
        base_color: Hsla,
        highlight_color: Hsla,
        typography: super::TypographyScale,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let key = id.into();
        let next_text = text.into();
        let state_id = SharedString::from(format!("status-label-swap-{key}"));
        let initial_text = next_text.clone();
        let state = window.use_keyed_state(state_id, cx, |_, _| StatusLabelState {
            current: initial_text,
            full_swap: None,
            digit_swaps: std::collections::BTreeMap::new(),
        });
        let now = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let swap_duration = FLIP_ENTER;

        let (active_full_swap, active_digits): (Option<(SharedString, f32)>, ActiveDigitSwaps) =
            state.update(cx, |st, _| {
                if st.current != next_text {
                    if reduce_motion {
                        st.current = next_text.clone();
                        st.full_swap = None;
                        st.digit_swaps.clear();
                    } else {
                        match plan_label_digit_diff(st.current.as_ref(), next_text.as_ref()) {
                            DigitDiffPlan::Unchanged => {}
                            DigitDiffPlan::FullSwap => {
                                let prev = std::mem::replace(&mut st.current, next_text.clone());
                                st.full_swap = Some((prev, now));
                                st.digit_swaps.clear();
                            }
                            DigitDiffPlan::DigitsOnly(changes) => {
                                st.current = next_text.clone();
                                st.full_swap = None;
                                for (run_idx, place, prev_digit, _next_digit, roll_up) in changes {
                                    st.digit_swaps.insert(
                                        (run_idx, place),
                                        DigitSlotSwap {
                                            prev: prev_digit,
                                            roll_up,
                                            started_at: now,
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
                if reduce_motion {
                    st.full_swap = None;
                    st.digit_swaps.clear();
                    return (None, ActiveDigitSwaps::new());
                }

                let full = if let Some((prev, started)) = st.full_swap.clone() {
                    let elapsed = now.saturating_duration_since(started);
                    if elapsed < swap_duration {
                        let raw =
                            (elapsed.as_secs_f32() / swap_duration.as_secs_f32()).clamp(0.0, 1.0);
                        Some((prev, ease_out()(raw)))
                    } else {
                        st.full_swap = None;
                        None
                    }
                } else {
                    None
                };

                let mut digits = ActiveDigitSwaps::new();
                st.digit_swaps.retain(|&(run_idx, place), swap| {
                    let elapsed = now.saturating_duration_since(swap.started_at);
                    if elapsed < swap_duration {
                        let raw =
                            (elapsed.as_secs_f32() / swap_duration.as_secs_f32()).clamp(0.0, 1.0);
                        let dir = if swap.roll_up { 1.0 } else { -1.0 };
                        digits.insert(
                            (run_idx, place),
                            ActiveDigitSwap {
                                prev: swap.prev,
                                progress: ease_out()(raw),
                                dir,
                            },
                        );
                        true
                    } else {
                        false
                    }
                });

                (full, digits)
            });

        let vp = window.viewport_size();
        let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
        let window_live = window.is_window_active() && window.is_visible() && !minimized;
        let should_sweep = sweep_allowed && !reduce_motion && window_live;
        let scale_factor = window.scale_factor();
        let tabular = tabular_nums_features();
        let has_any_digits = next_text.bytes().any(|b| b.is_ascii_digit())
            || active_full_swap
                .as_ref()
                .is_some_and(|(prev, _)| prev.bytes().any(|b| b.is_ascii_digit()));
        let digit_w = if has_any_digits {
            measure_tabular_digit_width(typography, window)
        } else {
            0.0
        };
        let phase = if should_sweep {
            let cycle_ms = RUNNING_LIGHT_CYCLE.as_millis();
            (now.saturating_duration_since(sweep_started_at).as_millis() % cycle_ms) as f32
                / cycle_ms as f32
        } else {
            0.0
        };

        let render_line = |line_text: &str,
                           enable_sweep: bool,
                           digit_anims: &ActiveDigitSwaps|
         -> AnyElement {
            let total_glyphs = crate::workbench::turn_segments::light_glyphs(line_text).len();
            let mut row = super::apply_scale(div(), typography)
                .font_features(tabular.clone())
                .pb(super::space::MICRO)
                .relative()
                .flex()
                .items_center()
                .text_color(base_color);

            if enable_sweep {
                row = row.child(
                    canvas(
                        |bounds, window, _| {
                            if bounds.intersects(&window.content_mask().bounds) {
                                #[cfg(feature = "test-support")]
                                crate::ux_probe::record_running_light_frame();
                                window.request_animation_frame();
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
            }

            let mut glyph_idx = 0usize;
            let mut digit_run_idx = 0usize;
            for seg in split_label_digits(line_text) {
                match seg {
                    LabelSegment::Static(text_part) => {
                        let ranges = crate::workbench::turn_segments::light_glyph_ranges(text_part);
                        let part_glyphs = ranges.len();
                        if enable_sweep {
                            let highlights: Vec<(Range<usize>, HighlightStyle)> = ranges
                                .into_iter()
                                .enumerate()
                                .map(|(local_i, range)| {
                                    let col = crate::workbench::turn_segments::glyph_blend_color(
                                        base_color,
                                        highlight_color,
                                        glyph_idx + local_i,
                                        total_glyphs,
                                        phase,
                                    );
                                    (
                                        range,
                                        HighlightStyle {
                                            color: Some(col),
                                            ..Default::default()
                                        },
                                    )
                                })
                                .collect();
                            row = row.child(
                                StyledText::new(SharedString::from(text_part.to_owned()))
                                    .with_highlights(highlights),
                            );
                        } else {
                            row = row.child(SharedString::from(text_part.to_owned()));
                        }
                        glyph_idx += part_glyphs;
                    }
                    LabelSegment::Digits(digits_str) => {
                        let d_bytes = digits_str.as_bytes();
                        for (pos, &b) in d_bytes.iter().enumerate() {
                            let ch = b as char;
                            let place = d_bytes.len() - 1 - pos;
                            let col = if enable_sweep {
                                crate::workbench::turn_segments::glyph_blend_color(
                                    base_color,
                                    highlight_color,
                                    glyph_idx,
                                    total_glyphs,
                                    phase,
                                )
                            } else {
                                base_color
                            };
                            if let Some(&ActiveDigitSwap {
                                prev: prev_opt,
                                progress,
                                dir,
                            }) = digit_anims.get(&(digit_run_idx, place))
                            {
                                let mut slot = div()
                                    .w(px(digit_w))
                                    .flex_shrink_0()
                                    .relative()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .relative()
                                            .top(px(snap_device_px(
                                                6.0 * dir * (1.0 - progress),
                                                scale_factor,
                                            )))
                                            .opacity(0.01 + 0.99 * progress)
                                            .text_color(col)
                                            .child(SharedString::from(ch.to_string())),
                                    );
                                if let Some(prev_ch) = prev_opt {
                                    let exit_op = (1.0 - progress * 1.5).clamp(0.0, 1.0);
                                    if exit_op > 0.01 {
                                        slot = slot.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top(px(snap_device_px(
                                                    -6.0 * dir * progress,
                                                    scale_factor,
                                                )))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .opacity(exit_op)
                                                .text_color(col)
                                                .child(SharedString::from(prev_ch.to_string())),
                                        );
                                    }
                                }
                                row = row.child(slot);
                            } else {
                                row = row.child(
                                    div()
                                        .w(px(digit_w))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(col)
                                        .child(SharedString::from(ch.to_string())),
                                );
                            }
                            glyph_idx += 1;
                        }
                        digit_run_idx += 1;
                    }
                }
            }
            row.into_any_element()
        };

        if window_live && (!active_digits.is_empty() || active_full_swap.is_some()) {
            window.request_animation_frame();
        }

        let current_el = render_line(next_text.as_ref(), should_sweep, &active_digits);
        let Some((prev_text, progress)) = active_full_swap else {
            return current_el;
        };

        let empty_digits = std::collections::BTreeMap::new();
        let prev_el = render_line(prev_text.as_ref(), false, &empty_digits);
        let exit_op = (1.0 - progress * 1.5).clamp(0.0, 1.0);
        let mut wrap = div()
            .relative()
            .overflow_hidden()
            .flex()
            .items_center()
            .child(
                div()
                    .relative()
                    .top(px(snap_device_px(6.0 * (1.0 - progress), scale_factor)))
                    .opacity(0.01 + 0.99 * progress)
                    .child(current_el),
            );
        if exit_op > 0.01 {
            wrap = wrap.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(snap_device_px(-6.0 * progress, scale_factor)))
                    .opacity(exit_op)
                    .whitespace_nowrap()
                    .child(prev_el),
            );
        }
        wrap.into_any_element()
    }

    /// Interruptible horizontal page slide (`240ms ease_out`, `±8px`, `0ms` in `reduce_motion`).
    /// Rapid consecutive triggers restart smoothly from the current opacity floor without flashing to zero.
    #[derive(Default)]
    pub(crate) struct PageSlide(Option<(Instant, f32, f32)>);

    impl PageSlide {
        pub(crate) fn start(&mut self, direction: f32, cx: &App) {
            if cx.reduce_motion() {
                self.0 = None;
                return;
            }
            let now = cx.background_executor().now();
            let (start_x, start_opacity) = match self.0 {
                Some((prev_start, prev_x, prev_floor))
                    if now.saturating_duration_since(prev_start) < NORMAL =>
                {
                    let elapsed = now.saturating_duration_since(prev_start);
                    let t =
                        ease_out()((elapsed.as_secs_f32() / NORMAL.as_secs_f32()).clamp(0.0, 1.0));
                    (prev_x * (1.0 - t), prev_floor + (1.0 - prev_floor) * t)
                }
                _ => (8.0 * direction, 0.01),
            };
            self.0 = Some((now, start_x, start_opacity));
        }

        pub(crate) fn sample(&mut self, window: &Window, cx: &App) -> (f32, Pixels) {
            if let Some((start, start_x, floor)) = self.0
                && !cx.reduce_motion()
            {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(start);
                if elapsed < NORMAL {
                    window.request_animation_frame();
                    let t =
                        ease_out()((elapsed.as_secs_f32() / NORMAL.as_secs_f32()).clamp(0.0, 1.0));
                    let dx = snap_device_px(start_x * (1.0 - t), window.scale_factor());
                    return (floor + (1.0 - floor) * t, px(dx));
                }
            }
            self.0 = None;
            (1.0, px(0.0))
        }
    }

    /// Interruptible gentle content reveal (e.g. Session A -> B message surface, header title glide, export preview).
    #[derive(Default)]
    pub(crate) struct SurfaceReveal(Option<(Instant, Duration, f32, f32)>);

    impl SurfaceReveal {
        pub(crate) fn start(&mut self, duration: Duration, dy_px: f32, floor: f32, cx: &App) {
            if cx.reduce_motion() || duration.is_zero() {
                self.0 = None;
                return;
            }
            let now = cx.background_executor().now();
            let base_floor = floor.clamp(0.01, 0.99);
            let ceiling = base_floor.max(0.72);
            let next_floor = match self.0 {
                Some((prev_start, prev_dur, _, prev_floor))
                    if now.saturating_duration_since(prev_start) < prev_dur =>
                {
                    let elapsed = now.saturating_duration_since(prev_start);
                    let t = ease_out()(
                        (elapsed.as_secs_f32() / prev_dur.as_secs_f32()).clamp(0.0, 1.0),
                    );
                    let current = prev_floor + (1.0 - prev_floor) * t;
                    (current * 0.65).clamp(base_floor, ceiling)
                }
                _ => base_floor,
            };
            self.0 = Some((now, duration, dy_px, next_floor));
        }

        pub(crate) fn clear(&mut self) {
            self.0 = None;
        }

        pub(crate) fn sample(&mut self, window: &Window, cx: &App) -> (f32, Pixels) {
            if let Some((start, dur, dy_px, floor)) = self.0
                && !cx.reduce_motion()
            {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(start);
                if elapsed < dur {
                    window.request_animation_frame();
                    let t = ease_out()((elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0));
                    let dy = snap_device_px(dy_px * (1.0 - t), window.scale_factor());
                    return (floor + (1.0 - floor) * t, px(dy));
                }
            }
            self.0 = None;
            (1.0, px(0.0))
        }
    }

    fn eased_window(
        elapsed: Duration,
        delay: Duration,
        duration: Duration,
        curve: impl Fn(f32) -> f32,
    ) -> f32 {
        if elapsed <= delay {
            return 0.0;
        }
        let local = elapsed.saturating_sub(delay);
        if local >= duration || duration.is_zero() {
            return 1.0;
        }
        curve((local.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)).clamp(0.0, 1.0)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum RouteTransitionKind {
        /// Home composer submit -> newly created Session (`storybook.html` `motion-first-turn`):
        /// Welcome sky & title fade out behind the live chat while the composer FLIP-docks
        /// from centered `600px` to bottom `816px` (`250ms ease-in-out`).
        HomeFirstTurn,
        /// Home -> Workspace (existing `Session` / `Settings` / `Account` / `AllSessions` / `Insights`):
        /// Sky curtain fades out smoothly on top (`0..240ms`), destination reveals underneath
        /// without FLIP-dropping the composer from the center of the screen.
        HomeToWorkspace,
        /// Workspace -> Home:
        /// Sky sweeps DOWN (`0..240ms`), BrandArcs/Greeting/Composer settle in (`50..300ms`).
        WorkspaceToHome,
        /// Hierarchical drill-in (`Chat -> Tree`, `Chat -> Export`): `240ms ease_out`, `+8px -> 0`.
        SlideForward,
        /// Hierarchical return (`Tree -> Chat`, `Export -> Chat`): `240ms ease_out`, `-8px -> 0`.
        SlideBackward,
        /// Sibling workspace pages (`Chat <-> Settings/Account/AllSessions`, `Any <-> Login`): `220ms ease_out`, `+6px -> 0`.
        CrossFade,
    }

    #[derive(Debug, Clone, Copy)]
    pub(crate) struct HomeExitCurtainSample {
        pub(crate) sky_progress: f32,
        pub(crate) mark_opacity: f32,
        pub(crate) mark_dy: Pixels,
        pub(crate) greeting_opacity: f32,
        pub(crate) greeting_dy: Pixels,
        pub(crate) footer_opacity: f32,
        pub(crate) footer_dy: Pixels,
        pub(crate) frozen_sky_time: f32,
        /// `true` for `HomeFirstTurn` (curtain behind live FLIP composer + rising bubble);
        /// `false` for `HomeToWorkspace` (curtain dissolves cleanly over entering existing page).
        pub(crate) behind_body: bool,
    }

    #[derive(Debug, Clone, Copy)]
    pub(crate) struct HomeEnterSample {
        pub(crate) sky_progress: f32,
        pub(crate) arcs_opacity: f32,
        pub(crate) arcs_dy: f32,
        pub(crate) title_opacity: f32,
        pub(crate) title_dy: f32,
        pub(crate) composer_opacity: f32,
        pub(crate) composer_dy: f32,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) enum ChatComposerEnter {
        /// `0.0` at Home centered `600px` composer rect -> `1.0` at bottom `816px` Chat dock (`250ms ease-in-out`).
        FirstTurnFlip(f32),
        /// Standard Home -> existing Session composer entrance (`+12px -> 0` vertical settle at full chat width).
        SlideUp { opacity: f32, dy: Pixels },
    }

    #[derive(Debug, Clone, Copy)]
    pub(crate) struct ChatEnterSample {
        pub(crate) header_opacity: f32,
        pub(crate) header_dy: Pixels,
        pub(crate) messages_opacity: f32,
        pub(crate) messages_dy: Pixels,
        pub(crate) composer: ChatComposerEnter,
    }

    #[derive(Debug, Clone, Copy)]
    pub(crate) struct RouteTransitionSample {
        pub(crate) container_opacity: f32,
        pub(crate) container_dx: Pixels,
        pub(crate) container_dy: Pixels,
        pub(crate) home_exit_curtain: Option<HomeExitCurtainSample>,
        pub(crate) home_enter: Option<HomeEnterSample>,
        pub(crate) chat_enter: Option<ChatEnterSample>,
    }

    impl Default for RouteTransitionSample {
        fn default() -> Self {
            Self {
                container_opacity: 1.0,
                container_dx: px(0.0),
                container_dy: px(0.0),
                home_exit_curtain: None,
                home_enter: None,
                chat_enter: None,
            }
        }
    }

    #[derive(Clone, Copy)]
    struct ActiveRouteTransition {
        started: Instant,
        kind: RouteTransitionKind,
        floor_opacity: f32,
        frozen_sky_time: f32,
    }

    /// Choreographed workspace route transition aligned with web's full-coverage transitions
    /// and desktop `storybook.html` tokens (`FAST=150ms`, `OPEN=220ms`, `NORMAL=240ms`, `RESIZE=300ms`,
    /// `ease_out`/`ease_in_out`, interruptible, `0ms` in `reduce_motion`).
    #[derive(Default)]
    pub(crate) struct RouteTransition(Option<ActiveRouteTransition>);

    impl RouteTransition {
        pub(crate) fn clear(&mut self) {
            self.0 = None;
        }

        pub(crate) fn start(&mut self, kind: RouteTransitionKind, frozen_sky_time: f32, cx: &App) {
            if cx.reduce_motion() {
                self.0 = None;
                return;
            }
            let now = cx.background_executor().now();
            let floor_opacity = match self.0 {
                Some(prev)
                    if now.saturating_duration_since(prev.started)
                        < Self::duration_for(prev.kind) =>
                {
                    let prev_dur = Self::duration_for(prev.kind);
                    let elapsed = now.saturating_duration_since(prev.started);
                    let t = ease_out()(
                        (elapsed.as_secs_f32() / prev_dur.as_secs_f32()).clamp(0.0, 1.0),
                    );
                    let current = prev.floor_opacity + (1.0 - prev.floor_opacity) * t;
                    current.clamp(0.25, 0.72)
                }
                _ => 0.01,
            };
            self.0 = Some(ActiveRouteTransition {
                started: now,
                kind,
                floor_opacity,
                frozen_sky_time,
            });
        }

        fn duration_for(kind: RouteTransitionKind) -> Duration {
            match kind {
                RouteTransitionKind::HomeFirstTurn
                | RouteTransitionKind::HomeToWorkspace
                | RouteTransitionKind::WorkspaceToHome => Duration::from_millis(300),
                RouteTransitionKind::SlideForward | RouteTransitionKind::SlideBackward => NORMAL,
                RouteTransitionKind::CrossFade => POPOVER_OPEN,
            }
        }

        pub(crate) fn sample(
            &mut self,
            dest_is_chat: bool,
            window: &Window,
            cx: &App,
        ) -> RouteTransitionSample {
            let Some(active) = self.0 else {
                return RouteTransitionSample::default();
            };
            if cx.reduce_motion() {
                self.0 = None;
                return RouteTransitionSample::default();
            }
            let total = Self::duration_for(active.kind);
            let elapsed = cx
                .background_executor()
                .now()
                .saturating_duration_since(active.started);
            if elapsed >= total {
                self.0 = None;
                return RouteTransitionSample::default();
            }
            window.request_animation_frame();
            Self::sample_active(active, elapsed, dest_is_chat, window.scale_factor())
        }

        fn sample_active(
            active: ActiveRouteTransition,
            elapsed: Duration,
            dest_is_chat: bool,
            sf: f32,
        ) -> RouteTransitionSample {
            match active.kind {
                RouteTransitionKind::HomeFirstTurn => {
                    let sky_p = eased_window(elapsed, Duration::ZERO, NORMAL, ease_out());
                    let mark_p = eased_window(elapsed, Duration::ZERO, FAST, ease_out());
                    let foot_p = eased_window(elapsed, Duration::ZERO, FAST, ease_out());
                    let home_exit_curtain = (elapsed < NORMAL).then_some(HomeExitCurtainSample {
                        sky_progress: sky_p,
                        mark_opacity: (1.0 - mark_p).clamp(0.0, 1.0),
                        mark_dy: px(snap_device_px(-10.0 * mark_p, sf)),
                        greeting_opacity: (1.0 - mark_p).clamp(0.0, 1.0),
                        greeting_dy: px(snap_device_px(-10.0 * mark_p, sf)),
                        footer_opacity: (1.0 - foot_p).clamp(0.0, 1.0),
                        footer_dy: px(snap_device_px(10.0 * foot_p, sf)),
                        frozen_sky_time: active.frozen_sky_time,
                        behind_body: true,
                    });

                    if dest_is_chat {
                        let hdr_t = eased_window(
                            elapsed,
                            Duration::from_millis(40),
                            POPOVER_OPEN,
                            ease_out(),
                        );
                        let cmp_t = eased_window(elapsed, Duration::ZERO, FLIP_MOVE, ease_in_out());
                        RouteTransitionSample {
                            container_opacity: 1.0,
                            container_dx: px(0.0),
                            container_dy: px(0.0),
                            home_exit_curtain,
                            home_enter: None,
                            chat_enter: Some(ChatEnterSample {
                                header_opacity: 0.01 + 0.99 * hdr_t,
                                header_dy: px(snap_device_px(-8.0 * (1.0 - hdr_t), sf)),
                                messages_opacity: 1.0,
                                messages_dy: px(0.0),
                                composer: ChatComposerEnter::FirstTurnFlip(cmp_t),
                            }),
                        }
                    } else {
                        let body_t = eased_window(
                            elapsed,
                            Duration::from_millis(80),
                            POPOVER_OPEN,
                            ease_out(),
                        );
                        RouteTransitionSample {
                            container_opacity: 0.01 + 0.99 * body_t,
                            container_dx: px(0.0),
                            container_dy: px(snap_device_px(8.0 * (1.0 - body_t), sf)),
                            home_exit_curtain,
                            home_enter: None,
                            chat_enter: None,
                        }
                    }
                }
                RouteTransitionKind::HomeToWorkspace => {
                    let sky_p = eased_window(elapsed, Duration::ZERO, NORMAL, ease_in_out());
                    let mark_p = eased_window(
                        elapsed,
                        Duration::ZERO,
                        Duration::from_millis(180),
                        ease_in_out(),
                    );
                    let foot_p = eased_window(elapsed, Duration::ZERO, FAST, ease_in_out());
                    let home_exit_curtain = (elapsed < NORMAL).then_some(HomeExitCurtainSample {
                        sky_progress: sky_p,
                        mark_opacity: (1.0 - mark_p).clamp(0.0, 1.0),
                        mark_dy: px(snap_device_px(-24.0 * mark_p, sf)),
                        greeting_opacity: (1.0 - mark_p).clamp(0.0, 1.0),
                        greeting_dy: px(snap_device_px(-12.0 * mark_p, sf)),
                        footer_opacity: (1.0 - foot_p).clamp(0.0, 1.0),
                        footer_dy: px(snap_device_px(12.0 * foot_p, sf)),
                        frozen_sky_time: active.frozen_sky_time,
                        behind_body: false,
                    });

                    if dest_is_chat {
                        let hdr_t = eased_window(
                            elapsed,
                            Duration::from_millis(60),
                            POPOVER_OPEN,
                            ease_out(),
                        );
                        let msg_t = eased_window(
                            elapsed,
                            Duration::from_millis(90),
                            Duration::from_millis(190),
                            ease_out(),
                        );
                        let cmp_t =
                            eased_window(elapsed, Duration::from_millis(60), NORMAL, ease_out());
                        RouteTransitionSample {
                            container_opacity: 1.0,
                            container_dx: px(0.0),
                            container_dy: px(0.0),
                            home_exit_curtain,
                            home_enter: None,
                            chat_enter: Some(ChatEnterSample {
                                header_opacity: 0.01 + 0.99 * hdr_t,
                                header_dy: px(snap_device_px(-8.0 * (1.0 - hdr_t), sf)),
                                messages_opacity: 0.01 + 0.99 * msg_t,
                                messages_dy: px(snap_device_px(6.0 * (1.0 - msg_t), sf)),
                                composer: ChatComposerEnter::SlideUp {
                                    opacity: 0.01 + 0.99 * cmp_t,
                                    dy: px(snap_device_px(12.0 * (1.0 - cmp_t), sf)),
                                },
                            }),
                        }
                    } else {
                        let body_t = eased_window(
                            elapsed,
                            Duration::from_millis(80),
                            POPOVER_OPEN,
                            ease_out(),
                        );
                        RouteTransitionSample {
                            container_opacity: 0.01 + 0.99 * body_t,
                            container_dx: px(0.0),
                            container_dy: px(snap_device_px(8.0 * (1.0 - body_t), sf)),
                            home_exit_curtain,
                            home_enter: None,
                            chat_enter: None,
                        }
                    }
                }
                RouteTransitionKind::WorkspaceToHome => {
                    let sky_p = eased_window(elapsed, Duration::ZERO, NORMAL, ease_out());
                    let arcs_t =
                        eased_window(elapsed, Duration::from_millis(50), NORMAL, ease_out());
                    let title_t = eased_window(
                        elapsed,
                        Duration::from_millis(65),
                        Duration::from_millis(230),
                        ease_out(),
                    );
                    let comp_t =
                        eased_window(elapsed, Duration::from_millis(80), POPOVER_OPEN, ease_out());
                    RouteTransitionSample {
                        container_opacity: 1.0,
                        container_dx: px(0.0),
                        container_dy: px(0.0),
                        home_exit_curtain: None,
                        home_enter: Some(HomeEnterSample {
                            sky_progress: sky_p,
                            arcs_opacity: 0.01 + 0.99 * arcs_t,
                            arcs_dy: snap_device_px(-24.0 * (1.0 - arcs_t), sf),
                            title_opacity: 0.01 + 0.99 * title_t,
                            title_dy: snap_device_px(-12.0 * (1.0 - title_t), sf),
                            composer_opacity: 0.01 + 0.99 * comp_t,
                            composer_dy: snap_device_px(12.0 * (1.0 - comp_t), sf),
                        }),
                        chat_enter: None,
                    }
                }
                RouteTransitionKind::SlideForward | RouteTransitionKind::SlideBackward => {
                    let dir = if active.kind == RouteTransitionKind::SlideForward {
                        1.0
                    } else {
                        -1.0
                    };
                    let t = eased_window(elapsed, Duration::ZERO, NORMAL, ease_out());
                    RouteTransitionSample {
                        container_opacity: active.floor_opacity + (1.0 - active.floor_opacity) * t,
                        container_dx: px(snap_device_px(8.0 * dir * (1.0 - t), sf)),
                        container_dy: px(0.0),
                        home_exit_curtain: None,
                        home_enter: None,
                        chat_enter: None,
                    }
                }
                RouteTransitionKind::CrossFade => {
                    let t = eased_window(elapsed, Duration::ZERO, POPOVER_OPEN, ease_out());
                    RouteTransitionSample {
                        container_opacity: active.floor_opacity + (1.0 - active.floor_opacity) * t,
                        container_dx: px(0.0),
                        container_dy: px(snap_device_px(6.0 * (1.0 - t), sf)),
                        home_exit_curtain: None,
                        home_enter: None,
                        chat_enter: None,
                    }
                }
            }
        }

        #[cfg(test)]
        pub(crate) fn sample_kind_at_for_test(
            kind: RouteTransitionKind,
            elapsed: Duration,
            dest_is_chat: bool,
        ) -> RouteTransitionSample {
            let active = ActiveRouteTransition {
                started: Instant::now(),
                kind,
                floor_opacity: 0.01,
                frozen_sky_time: 1.0,
            };
            Self::sample_active(active, elapsed, dest_is_chat, 1.0)
        }
    }

    /// Computes `(opacity, translate_y_px)` for one-shot welcome stagger (`40ms` step, `220ms` item, `<=300ms` total).
    pub fn welcome_stagger_progress(
        index: usize,
        elapsed: Duration,
        reduce_motion: bool,
    ) -> (f32, f32) {
        if reduce_motion {
            return (1.0, 0.0);
        }
        let max_delay = WELCOME_MAX_TOTAL.saturating_sub(WELCOME_ITEM);
        let raw_delay = WELCOME_STAGGER_STEP.saturating_mul(index as u32);
        let delay = raw_delay.min(max_delay);
        if elapsed <= delay {
            return (0.01, 10.0);
        }
        let item_elapsed = elapsed.saturating_sub(delay);
        let raw_t = (item_elapsed.as_secs_f32() / WELCOME_ITEM.as_secs_f32()).clamp(0.0, 1.0);
        let eased = ease_out()(raw_t).clamp(0.0, 1.0);
        (0.01 + 0.99 * eased, 10.0 * (1.0 - eased))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedTheme {
    Light,
    Dark,
}

impl ResolvedTheme {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// Complete 29-token semantic palette strictly matching `design/cst-pilot-desktop.pen` (`Y5ga8O`)
/// and `src/test/pen-color-subset.test.mjs`.
#[derive(Debug, Clone, Copy)]
pub struct DesktopPalette {
    pub mode: ResolvedTheme,
    // Surfaces
    pub bg_shell: Hsla,
    pub bg_workspace: Hsla,
    pub bg_elevated: Hsla,
    pub bg_glass: Hsla,
    pub bg_glass_rgb: [f32; 3],
    pub bg_scrim: Hsla,
    pub bg_scrim_rgb: [f32; 3],
    pub bg_scrim_opacity: f32,
    pub bg_modal: Hsla,
    pub bg_modal_rgb: [f32; 3],
    pub bg_surface: Hsla,
    pub bg_special: Hsla,
    pub bg_item_hover: Hsla,
    pub bg_active_press: Hsla,
    pub bg_item_active: Hsla,
    pub bg_track_recess: Hsla,
    // Borders, highlights & shadows
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub border_focus: Hsla,
    pub border_hairline: Hsla,
    pub highlight_top: Hsla,
    pub shadow_panel_sm: Hsla,
    pub shadow_panel_lg: Hsla,
    // Text
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_welcome: Hsla,
    pub text_on_accent: Hsla,
    // Accent & semantic status
    pub accent_solid: Hsla,
    pub accent_hover: Hsla,
    pub accent_ink: Hsla,
    pub accent_subtle: Hsla,
    pub status_success: Hsla,
    pub status_success_subtle: Hsla,
    pub status_warning: Hsla,
    pub status_warning_subtle: Hsla,
    pub status_danger: Hsla,
    pub status_danger_solid: Hsla,
    pub status_danger_hover: Hsla,
    pub status_danger_subtle: Hsla,
}

fn c(hex_rgba: u32) -> Hsla {
    rgba(hex_rgba).into()
}

impl DesktopPalette {
    pub fn light() -> Self {
        use generated_tokens::light_colors as lc;
        Self {
            mode: ResolvedTheme::Light,
            bg_shell: c(lc::BG_SHELL),
            bg_workspace: c(lc::BG_WORKSPACE),
            bg_elevated: c(lc::BG_ELEVATED),
            bg_glass: c(lc::BG_GLASS),
            bg_glass_rgb: lc::BG_GLASS_RGB,
            bg_scrim: c(0x1111_142E),
            bg_scrim_rgb: lc::BG_SCRIM_RGB,
            bg_scrim_opacity: 0.18,
            bg_modal: c(lc::BG_MODAL),
            bg_modal_rgb: lc::BG_MODAL_RGB,
            bg_surface: c(lc::BG_SURFACE),
            bg_special: c(lc::BG_SPECIAL),
            bg_item_hover: c(0x1111_110C),
            bg_active_press: c(0x1111_1114),
            bg_item_active: c(lc::BG_ITEM_ACTIVE),
            bg_track_recess: c(lc::BG_TRACK_RECESS),
            border_subtle: c(lc::BORDER_SUBTLE),
            border_strong: c(lc::BORDER_STRONG),
            border_focus: c(0xC2C2_C8FF),
            border_hairline: c(lc::BORDER_HAIRLINE),
            highlight_top: c(lc::HIGHLIGHT_TOP),
            shadow_panel_sm: c(lc::SHADOW_PANEL_SM),
            shadow_panel_lg: c(lc::SHADOW_PANEL_LG),
            text_primary: c(lc::TEXT_PRIMARY),
            text_secondary: c(lc::TEXT_SECONDARY),
            text_muted: c(lc::TEXT_MUTED),
            text_welcome: c(lc::TEXT_WELCOME),
            text_on_accent: c(lc::TEXT_ON_ACCENT),
            accent_solid: c(lc::ACCENT_SOLID),
            accent_hover: c(0x1640_C2FF),
            accent_ink: c(lc::ACCENT_INK),
            accent_subtle: c(lc::ACCENT_TINT),
            status_success: c(lc::STATUS_SUCCESS),
            status_success_subtle: c(0x1580_3D1F),
            status_warning: c(lc::STATUS_WARNING),
            status_warning_subtle: c(0x8C5A_001F),
            status_danger: c(lc::STATUS_DANGER),
            status_danger_solid: c(lc::STATUS_DANGER_SOLID),
            status_danger_hover: c(0xB91C_1CFF),
            status_danger_subtle: c(0xDC26_2624),
        }
    }

    pub fn dark() -> Self {
        use generated_tokens::dark_colors as dc;
        Self {
            mode: ResolvedTheme::Dark,
            bg_shell: c(dc::BG_SHELL),
            bg_workspace: c(dc::BG_WORKSPACE),
            bg_elevated: c(dc::BG_ELEVATED),
            bg_glass: c(dc::BG_GLASS),
            bg_glass_rgb: dc::BG_GLASS_RGB,
            bg_scrim: c(0x0909_0D6B),
            bg_scrim_rgb: dc::BG_SCRIM_RGB,
            bg_scrim_opacity: 0.42,
            bg_modal: c(dc::BG_MODAL),
            bg_modal_rgb: dc::BG_MODAL_RGB,
            bg_surface: c(dc::BG_SURFACE),
            bg_special: c(dc::BG_SPECIAL),
            bg_item_hover: c(0xF2F2_F60F),
            bg_active_press: c(0xF2F2_F61A),
            bg_item_active: c(dc::BG_ITEM_ACTIVE),
            bg_track_recess: c(dc::BG_TRACK_RECESS),
            border_subtle: c(dc::BORDER_SUBTLE),
            border_strong: c(dc::BORDER_STRONG),
            border_focus: c(0x5050_64FF),
            border_hairline: c(dc::BORDER_HAIRLINE),
            highlight_top: c(dc::HIGHLIGHT_TOP),
            shadow_panel_sm: c(dc::SHADOW_PANEL_SM),
            shadow_panel_lg: c(dc::SHADOW_PANEL_LG),
            text_primary: c(dc::TEXT_PRIMARY),
            text_secondary: c(dc::TEXT_SECONDARY),
            text_muted: c(dc::TEXT_MUTED),
            text_welcome: c(dc::TEXT_WELCOME),
            text_on_accent: c(dc::TEXT_ON_ACCENT),
            accent_solid: c(dc::ACCENT_SOLID),
            accent_hover: c(0x4E7A_F7FF),
            accent_ink: c(dc::ACCENT_INK),
            accent_subtle: c(dc::ACCENT_TINT),
            status_success: c(dc::STATUS_SUCCESS),
            status_success_subtle: c(0x22C5_5E29),
            status_warning: c(dc::STATUS_WARNING),
            status_warning_subtle: c(0xE4A2_4729),
            status_danger: c(dc::STATUS_DANGER),
            status_danger_solid: c(dc::STATUS_DANGER_SOLID),
            status_danger_hover: c(0xCF36_3BFF),
            status_danger_subtle: c(0xE548_4D38),
        }
    }

    pub fn for_mode(mode: ResolvedTheme) -> Self {
        match mode {
            ResolvedTheme::Light => Self::light(),
            ResolvedTheme::Dark => Self::dark(),
        }
    }

    /// Dual-layer outer shadow for the workspace container (`d7oLH`).
    /// Dark mode uses the Eigengrau `#16161D` `$bg-workspace` + `1px $border-subtle` ring without a
    /// heavy dark outer blur that causes 8-bit banding on `#101016` `$bg-shell`.
    pub fn workspace_shadows(&self) -> Vec<BoxShadow> {
        if self.mode == ResolvedTheme::Dark {
            return Vec::new();
        }
        vec![
            BoxShadow {
                color: self.shadow_panel_sm,
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: self.shadow_panel_lg,
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(24.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Compact elevation (`--craft-lift`) for pills, buttons, and compact special cards.
    pub fn craft_lift_shadows(&self) -> Vec<BoxShadow> {
        let (contact, mid) = match self.mode {
            ResolvedTheme::Light => (self.shadow_panel_sm, self.shadow_panel_sm),
            ResolvedTheme::Dark => (c(0x0000_0038), c(0x0000_0047)),
        };
        vec![
            BoxShadow {
                color: self.highlight_top,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: contact,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: mid,
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(12.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Three-layer stacked elevation (`--craft-stack` + top highlight) for `ZWAs1` composer, `H2p2z` popovers, `K3x72` modals, and special cards.
    pub fn craft_stack_shadows(&self) -> Vec<BoxShadow> {
        match self.mode {
            ResolvedTheme::Light => vec![
                BoxShadow {
                    color: self.highlight_top,
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: self.shadow_panel_sm,
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: self.shadow_panel_sm,
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(14.0),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: self.shadow_panel_lg,
                    offset: point(px(0.0), px(18.0)),
                    blur_radius: px(36.0),
                    spread_radius: px(-6.0),
                    inset: false,
                },
            ],
            // Dark mode uses a monotonic alpha ramp across overlapping blurs to avoid a hard
            // contact-shadow collar step over bright shader/surface regions.
            ResolvedTheme::Dark => vec![
                BoxShadow {
                    color: self.highlight_top,
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: c(0x0000_003D),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: c(0x0000_0047),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(14.0),
                    spread_radius: px(-1.0),
                    inset: false,
                },
                BoxShadow {
                    color: c(0x0000_0061),
                    offset: point(px(0.0), px(16.0)),
                    blur_radius: px(34.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
            ],
        }
    }

    /// Composer elevation aligned with `ZTzRO` / `ZWAs1` and `storybook.html` `--focus-shadow`:
    /// subtle grounding shadow at rest, gently lifting with a feathered neutral halo on focus.
    pub fn composer_shadows(&self, focused: bool) -> Vec<BoxShadow> {
        let mut shadows = match self.mode {
            ResolvedTheme::Light => vec![
                BoxShadow {
                    color: self.shadow_panel_sm,
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: self.shadow_panel_lg,
                    offset: point(px(0.0), px(8.0)),
                    blur_radius: px(20.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
            ],
            ResolvedTheme::Dark => vec![
                BoxShadow {
                    color: c(0x0000_0030),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: c(0x0000_004A),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(22.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
            ],
        };
        if focused {
            let focus_halo = match self.mode {
                ResolvedTheme::Light => c(0x1111_140E),
                ResolvedTheme::Dark => c(0xF2F2_F60E),
            };
            shadows.push(BoxShadow {
                color: focus_halo,
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(9.0),
                spread_radius: px(1.0),
                inset: false,
            });
        }
        shadows
    }

    /// Subtle top edge light + soft neutral focus halo for inline-edited user bubbles (`sZwTX`),
    /// scaled with `focus_t` so entering and exiting edit mode transitions smoothly.
    pub fn inline_edit_shadows(&self, focus_t: f32) -> Vec<BoxShadow> {
        if focus_t <= 0.001 {
            return Vec::new();
        }
        let halo = match self.mode {
            ResolvedTheme::Light => c(0x1111_140E),
            ResolvedTheme::Dark => c(0xF2F2_F60E),
        };
        motion::scale_shadows(
            vec![
                BoxShadow {
                    color: self.highlight_top,
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: halo,
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(9.0),
                    spread_radius: px(1.0),
                    inset: false,
                },
            ],
            focus_t,
        )
    }
}

pub fn resolve_theme_mode(pref: ThemeModeDto, appearance: WindowAppearance) -> ResolvedTheme {
    match pref {
        ThemeModeDto::Light => ResolvedTheme::Light,
        ThemeModeDto::Dark => ResolvedTheme::Dark,
        ThemeModeDto::System => match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ResolvedTheme::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => ResolvedTheme::Light,
        },
    }
}

/// Global desktop theme state stored on `gpui::App`.
#[derive(Clone)]
pub struct DesktopThemeGlobal {
    pub preference: ThemeModeDto,
    pub palette: DesktopPalette,
    pub ui_font_family: SharedString,
    pub mono_font_family: SharedString,
    pub transparency_enabled: bool,
}

impl Global for DesktopThemeGlobal {}

impl DesktopThemeGlobal {
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_else(|| Self {
            preference: ThemeModeDto::Light,
            palette: DesktopPalette::light(),
            ui_font_family: SharedString::from(typography::FALLBACK_UI_FONT_FAMILY),
            mono_font_family: SharedString::from(typography::FALLBACK_MONO_FONT_FAMILY),
            transparency_enabled: true,
        })
    }
}

/// Checks Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\EnableTransparency`.
/// Defaults to `true` unless the user explicitly turned off Windows transparency effects (`0`).
pub fn query_system_transparency_enabled() -> bool {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
        use windows::core::PCWSTR;

        let subkey: Vec<u16> =
            OsStr::new(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
                .encode_wide()
                .chain([0])
                .collect();
        let value_name: Vec<u16> = OsStr::new("EnableTransparency")
            .encode_wide()
            .chain([0])
            .collect();
        let mut val: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: The key and value names are terminated, and the four-byte DWORD output is writable.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value_name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut val as *mut u32).cast()),
                Some(&mut size),
            )
        };
        if status.is_ok() {
            return val != 0;
        }
        true
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Synchronizes CST Pilot's semantic palette and font families into both `DesktopThemeGlobal`
/// and `gpui_kit::component::theme::Theme`.
pub fn apply_desktop_theme(
    pref: ThemeModeDto,
    window: Option<&mut Window>,
    fonts: Option<&FontLoadReport>,
    cx: &mut App,
) -> DesktopPalette {
    let appearance = window
        .as_ref()
        .map(|w| w.appearance())
        .unwrap_or(WindowAppearance::Light);
    let resolved = resolve_theme_mode(pref, appearance);
    let palette = DesktopPalette::for_mode(resolved);

    let prev = cx.try_global::<DesktopThemeGlobal>().cloned();
    let ui_font = fonts
        .map(|f| SharedString::from(f.ui_family()))
        .or_else(|| prev.as_ref().map(|p| p.ui_font_family.clone()))
        .unwrap_or_else(|| SharedString::from(typography::FALLBACK_UI_FONT_FAMILY));
    let mono_font = fonts
        .map(|f| SharedString::from(f.mono_family()))
        .or_else(|| prev.as_ref().map(|p| p.mono_font_family.clone()))
        .unwrap_or_else(|| SharedString::from(typography::FALLBACK_MONO_FONT_FAMILY));
    let transparency_enabled = query_system_transparency_enabled();

    let kit_mode = match resolved {
        ResolvedTheme::Light => gpui_kit::component::theme::ThemeMode::Light,
        ResolvedTheme::Dark => gpui_kit::component::theme::ThemeMode::Dark,
    };
    gpui_kit::component::theme::Theme::change(kit_mode, window, cx);

    {
        let kit_theme = gpui_kit::component::theme::Theme::global_mut(cx);
        kit_theme.font_family = ui_font.clone();
        kit_theme.mono_font_family = mono_font.clone();
        kit_theme.font_size = px(14.0);
        kit_theme.mono_font_size = px(12.0);
        kit_theme.radius = radius::CONTROL;
        kit_theme.radius_lg = radius::ROW;
        kit_theme.colors.background = palette.bg_workspace;
        kit_theme.colors.foreground = palette.text_primary;
        kit_theme.colors.muted_foreground = palette.text_secondary;
        kit_theme.colors.border = palette.border_subtle;
        kit_theme.colors.input = palette.border_strong;
        kit_theme.colors.primary = palette.accent_solid;
        kit_theme.colors.primary_hover = palette.accent_hover;
        kit_theme.colors.primary_foreground = palette.text_on_accent;
        kit_theme.colors.popover = palette.bg_glass;
        kit_theme.colors.popover_foreground = palette.text_primary;
        kit_theme.colors.danger = palette.status_danger;
        kit_theme.colors.danger_foreground = palette.text_on_accent;
    }

    {
        let base_theme = gpui_kit::base::Theme::global_mut(cx);
        base_theme.appearance = match resolved {
            ResolvedTheme::Light => gpui_kit::base::ThemeAppearance::Light,
            ResolvedTheme::Dark => gpui_kit::base::ThemeAppearance::Dark,
        };
        base_theme.tokens.typography.sans = ui_font.clone();
        base_theme.tokens.typography.mono = mono_font.clone();
        base_theme.tokens.colors.background = palette.bg_workspace;
        base_theme.tokens.colors.surface = palette.bg_workspace;
        base_theme.tokens.colors.foreground = palette.text_primary;
        base_theme.tokens.colors.muted_foreground = palette.text_secondary;
        base_theme.tokens.colors.border = palette.border_subtle;
        base_theme.tokens.colors.primary = palette.accent_solid;
        base_theme.tokens.colors.primary_foreground = palette.text_on_accent;
        base_theme.tokens.colors.selection = palette.accent_solid.opacity(0.32);
    }

    cx.set_global(DesktopThemeGlobal {
        preference: pref,
        palette,
        ui_font_family: ui_font,
        mono_font_family: mono_font,
        transparency_enabled,
    });

    palette
}

pub type SubpageBackFn = std::rc::Rc<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App)>;

/// Renders the shared full-width `44px` subpage header master `xWJOf` (`cst-pilot-desktop.pen` 「00A · 窗口与导航」):
/// - Center track (`max_w: 816px`, `px: 64px` outer inset): `deTmS` (`16px` icon + `12px` gap + `16/24 @ 600` title),
///   strictly aligned with the `816px` centered page content column below (e.g., `常规` tab in `q8TgB`) at every window width.
/// - Left back button (`28×28`, `arrow-left`) anchors at `left: 24px` without perturbing center track symmetry.
/// - Optional `trailing` control anchors at `right: 16px`.
#[allow(clippy::too_many_arguments)]
pub fn render_subpage_header_xwjof(
    id: impl Into<gpui_kit::ElementId>,
    icon: gpui_kit::assets::IconName,
    title: impl Into<SharedString>,
    trailing: Option<gpui_kit::AnyElement>,
    on_back: Option<SubpageBackFn>,
    palette: &DesktopPalette,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> impl gpui_kit::IntoElement {
    render_subpage_header_xwjof_optional_icon(
        id,
        Some(icon),
        title,
        trailing,
        on_back,
        palette,
        window,
        cx,
    )
}

/// Variant of [`render_subpage_header_xwjof`] where the leading page icon is optional
/// (e.g. `CNsUt` / `jKpVy` Account subpage header renders title text without a user icon).
#[allow(clippy::too_many_arguments)]
pub fn render_subpage_header_xwjof_optional_icon(
    id: impl Into<gpui_kit::ElementId>,
    icon: Option<gpui_kit::assets::IconName>,
    title: impl Into<SharedString>,
    trailing: Option<gpui_kit::AnyElement>,
    on_back: Option<SubpageBackFn>,
    palette: &DesktopPalette,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> impl gpui_kit::IntoElement {
    use crate::accessibility::A11yElementExt as _;
    use crate::theme::motion::{DesktopTooltipExt as _, IconPressExt as _};
    use gpui_kit::{
        InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
        TestSupportExt as _,
    };

    let header_id: gpui_kit::ElementId = id.into();
    let back_id_str = SharedString::from(format!("{header_id}-back-btn"));
    let track_id_str = SharedString::from(format!("{header_id}-title-track"));

    let back_slot = if let Some(back_cb) = on_back {
        let back_focus = window.use_keyed_state(
            SharedString::from(format!("{back_id_str}-focus")),
            cx,
            |_, cx| cx.focus_handle().tab_stop(true),
        );
        let (pressed, press_state) = motion::icon_press_state(back_id_str.as_ref(), window, cx);
        let (hovered, hs) = motion::PointerFlag::keyed(format!("hover-{back_id_str}"), window, cx);
        let hover_t = motion::animated_state_progress(back_id_str.clone(), hovered, window, cx);
        let press_t = motion::animated_press_progress(back_id_str.clone(), pressed, window, cx);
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
        Some(
            gpui_kit::div()
                .id(back_id_str.clone())
                .test_support()
                .a11y_button(back_id_str.clone(), "返回")
                .desktop_tooltip_with_hover(
                    SharedString::from(format!("tooltip-{back_id_str}")),
                    "返回".into(),
                    false,
                    Some(hs),
                )
                .track_focus(back_focus.read(cx))
                .w(height::COMPACT)
                .h(height::COMPACT)
                .rounded(radius::CONTROL)
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .on_icon_press(press_state)
                .on_click(move |_, w, cx| (back_cb)(w, cx))
                .child(motion::animated_icon_press(
                    back_id_str,
                    pressed,
                    gpui_kit::component::Icon::new(gpui_kit::assets::IconName::ArrowLeft)
                        .size(px(16.0))
                        .text_color(fg),
                    window,
                    cx,
                )),
        )
    } else {
        None
    };

    let mut bar = gpui_kit::div()
        .id(header_id)
        .test_support()
        .relative()
        .w_full()
        .h(height::HEADER)
        .flex_shrink_0()
        .px(layout::SUBPAGE_HORIZONTAL_INSET)
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui_kit::div()
                .id(track_id_str)
                .test_support()
                .w_full()
                .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .child(
                    gpui_kit::div()
                        .flex()
                        .items_center()
                        .gap(space::COMPONENT)
                        .min_w_0()
                        .children(icon.map(|icon_name| {
                            gpui_kit::component::Icon::new(icon_name)
                                .size(px(16.0))
                                .text_color(palette.text_secondary)
                        }))
                        .child(
                            apply_scale(gpui_kit::div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(cjk_inline_label(title)),
                        ),
                ),
        );

    if let Some(back_el) = back_slot {
        bar = bar.child(
            gpui_kit::div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(space::GROUP)
                .flex()
                .items_center()
                .child(back_el),
        );
    }

    if let Some(right_el) = trailing {
        bar = bar.child(
            gpui_kit::div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(space::SECTION)
                .flex()
                .items_center()
                .child(right_el),
        );
    }
    bar
}

/// Renders the `28px` keyboard shortcut badge master `ZCGS3` (`cst-pilot-desktop.pen` 「00B · 按钮与输入」):
/// `h: 28px, px: 8px, r: 4px`, `$bg-surface` fill + `1px $border-subtle`, `12/16 @ 500` `Source Han Sans CN` `$text-primary`.
pub fn render_kbd_zcgs3(
    keys: impl Into<SharedString>,
    _mono_family: SharedString,
    palette: &DesktopPalette,
) -> gpui_kit::Div {
    use gpui_kit::{ParentElement as _, Styled as _};
    apply_scale(gpui_kit::div(), scale::CAPTION_MEDIUM)
        .h(height::COMPACT)
        .px(space::INLINE)
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_surface)
        .text_color(palette.text_primary)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(keys.into())
}

#[cfg(test)]
mod tests {
    use super::DesktopPalette;

    #[test]
    fn popover_surface_keeps_contrast_against_menu_row_hover_in_both_themes() {
        for palette in [DesktopPalette::light(), DesktopPalette::dark()] {
            assert_ne!(palette.bg_glass, palette.bg_item_active);
            assert_ne!(palette.bg_glass, palette.status_danger_subtle);
        }
    }

    #[test]
    fn context_spring_converges_without_overshoot_on_rise_and_compaction_drop() {
        let mut pos = 12_000.0;
        let mut vel = 0.0;
        let target = 30_000.0;
        for _ in 0..60 {
            let (np, nv, settled) = super::motion::step_critically_damped_spring_f64(
                pos,
                vel,
                target,
                1.0 / 60.0,
                super::motion::CONTEXT_SPRING_OMEGA,
                0.45,
                10.0,
            );
            assert!(np >= pos - 1e-6);
            assert!(np <= target + 1e-6);
            pos = np;
            vel = nv;
            if settled {
                break;
            }
        }
        assert_eq!(pos, target);

        let compacted = 1_800.0;
        for _ in 0..60 {
            let (np, nv, settled) = super::motion::step_critically_damped_spring_f64(
                pos,
                vel,
                compacted,
                1.0 / 60.0,
                super::motion::CONTEXT_SPRING_OMEGA,
                0.45,
                10.0,
            );
            assert!(np <= pos + 1e-6);
            assert!(np >= compacted - 1e-6);
            pos = np;
            vel = nv;
            if settled {
                break;
            }
        }
        assert_eq!(pos, compacted);
    }

    #[test]
    fn bounded_cubic_bezier_never_overshoots_unit_interval_in_f32() {
        let ease_out = super::motion::ease_out();
        let ease_in_out = super::motion::ease_in_out();
        let ease_stream = super::motion::ease_stream_out();
        for i in 0..=10_000 {
            let t = i as f32 / 10_000.0;
            for y in [ease_out(t), ease_in_out(t), ease_stream(t)] {
                assert!(
                    (0.0..=1.0).contains(&y),
                    "bounded bezier overshot at t={t}: {y}"
                );
            }
        }
        assert!((1..100).any(|i| super::motion::ease_spring()(i as f32 / 100.0) > 1.0));
    }

    #[test]
    fn home_first_turn_flips_composer_behind_body_while_existing_session_uses_slide_up_curtain() {
        use super::motion::{ChatComposerEnter, RouteTransition, RouteTransitionKind};
        use std::time::Duration;

        let first_turn = RouteTransition::sample_kind_at_for_test(
            RouteTransitionKind::HomeFirstTurn,
            Duration::from_millis(100),
            true,
        );
        let ft_curtain = first_turn.home_exit_curtain.expect("first-turn curtain");
        assert!(ft_curtain.behind_body);
        let ft_chat = first_turn.chat_enter.expect("first-turn chat enter");
        assert_eq!(ft_chat.messages_opacity, 1.0);
        match ft_chat.composer {
            ChatComposerEnter::FirstTurnFlip(p) => assert!(p > 0.0 && p < 1.0),
            other => panic!("expected FirstTurnFlip for HomeFirstTurn, got {other:?}"),
        }

        let existing = RouteTransition::sample_kind_at_for_test(
            RouteTransitionKind::HomeToWorkspace,
            Duration::from_millis(100),
            true,
        );
        let ex_curtain = existing
            .home_exit_curtain
            .expect("existing session curtain");
        assert!(!ex_curtain.behind_body);
        let ex_chat = existing.chat_enter.expect("existing session chat enter");
        assert!(ex_chat.messages_opacity < 1.0);
        match ex_chat.composer {
            ChatComposerEnter::SlideUp { opacity, dy } => {
                assert!(opacity > 0.0 && opacity < 1.0);
                assert!(f32::from(dy) > 0.0);
            }
            other => panic!("expected SlideUp for HomeToWorkspace, got {other:?}"),
        }
    }
}

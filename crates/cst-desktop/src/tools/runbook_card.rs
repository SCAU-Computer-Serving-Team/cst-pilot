use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI};
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use cst_client::tool_presenter::{
    CommandItem, FieldRow, RunbookDeliveryView, RunbookStepPolicyView, SpecialStatus,
};
use cst_client::{KeyboardFocusStyleDto, RunbookExecutionDto};
use gpui::{
    CursorStyle, FocusHandle, Hsla, KeyDownEvent, Modifiers, MouseMoveEvent, PathBuilder, Point,
    Transformation, canvas, point, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::Icon;
use gpui_kit::{
    App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, Pixels,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdRailPlacement, KbdScrollTarget, KbdTone,
    pointer_moved_past_threshold, render_gliding_dynamic_indicator,
    scroll_dynamic_target_into_view,
};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, icon, motion, radius, scale, space,
};
use crate::tools::{
    DetailsToggleKbd, render_selectable_tool_notice_line, render_special_details_section_with_kbd,
    selectable_tool_text,
};

pub type OpenRunbookFn = Rc<dyn Fn(String, String, &mut Window, &mut App)>;
pub type ExportRunbookFn = Rc<dyn Fn(String, String, &mut Window, &mut App)>;
pub type OpenPwshShellFn = Rc<dyn Fn(&mut Window, &mut App)>;
pub type RunRunbookStepFn = Rc<dyn Fn(String, String, usize, bool, &mut Window, &mut App)>;
pub type CancelRunbookRunFn = Rc<dyn Fn(String, &mut Window, &mut App)>;
/// `(call_id, step_index, open, restore_focus, window, cx)`
pub type ToggleRunbookConfirmFn = Rc<dyn Fn(String, usize, bool, bool, &mut Window, &mut App)>;
pub type ToggleRunbookOutputFn = Rc<dyn Fn(String, usize, bool, &mut Window, &mut App)>;

#[derive(Clone, Default)]
pub struct RunbookStepUi<'a> {
    pub policy: Option<&'a RunbookStepPolicyView>,
    pub execution: Option<&'a RunbookExecutionDto>,
    pub confirming: bool,
    pub pending: bool,
    pub output_expanded: bool,
    pub play_focus: Option<FocusHandle>,
}

pub struct RunbookCardProps<'a> {
    pub call_id: &'a str,
    pub entry_id: &'a str,
    pub status: SpecialStatus,
    pub title: &'a str,
    pub summary: &'a str,
    pub raw: &'a str,
    pub fields: &'a [FieldRow],
    pub commands: &'a [CommandItem],
    pub step_states: &'a [RunbookStepUi<'a>],
    pub level: &'a str,
    pub machine_matched: bool,
    pub exec_available: bool,
    pub exec_disabled: bool,
    pub elevated: Option<bool>,
    pub legacy_engine: bool,
    pub delivery: Option<&'a RunbookDeliveryView>,
    pub errors: &'a [String],
    pub details_expanded: bool,
    pub running_light_allowed: bool,
    pub export_mode: bool,
    pub kbd_focus_style: KeyboardFocusStyleDto,
    pub scroll_handle: Option<KbdScrollTarget>,
    pub deprecated: bool,
    pub deprecated_reason: Option<&'a str>,
}

#[derive(Default)]
struct RunbookCardKbdState {
    tracker: KbdDynamicBoundsTracker,
    kbd_active: bool,
    last_pointer: Option<Point<Pixels>>,
    last_scrolled_key: Option<SharedString>,
    focuses: HashMap<String, FocusHandle>,
}

pub struct RunbookCardCallbacks {
    pub on_toggle_details: crate::tools::ToggleDetailsFn,
    pub on_open_runbook: OpenRunbookFn,
    pub on_export_runbook: ExportRunbookFn,
    pub on_open_pwsh_shell: OpenPwshShellFn,
    pub on_run_step: RunRunbookStepFn,
    pub on_cancel_run: CancelRunbookRunFn,
    pub on_toggle_confirm: ToggleRunbookConfirmFn,
    pub on_toggle_output: ToggleRunbookOutputFn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepVisualState {
    Idle,
    Confirming,
    Running,
    Succeeded,
    Failed,
    Blocked,
}

fn risk_tier_plain_label(level: &str) -> &'static str {
    match level.trim().to_ascii_lowercase().as_str() {
        "safe" | "安全" => "安全",
        "low" | "低风险" | "较安全" => "较安全",
        "confirm" | "需确认" | "需人工确认" => "需确认",
        _ => "安全",
    }
}

fn format_shell_plain(shell: &str, legacy: bool) -> &'static str {
    match shell.trim().to_ascii_lowercase().as_str() {
        "powershell" | "pwsh" if legacy => "Windows PowerShell 5.1",
        "powershell" | "pwsh" => "内置 Pwsh 7",
        "cmd" => "cmd",
        _ => "环境未知",
    }
}

fn step_visual_state(status: Option<&str>, blocked: bool, confirming: bool) -> StepVisualState {
    match status {
        Some("running") => StepVisualState::Running,
        Some("blocked") => StepVisualState::Blocked,
        None if blocked => StepVisualState::Blocked,
        _ if confirming => StepVisualState::Confirming,
        Some("succeeded") => StepVisualState::Succeeded,
        Some("failed" | "timed_out" | "cancelled") => StepVisualState::Failed,
        _ => StepVisualState::Idle,
    }
}

#[test]
fn runbook_state_preserves_cancellation_and_legacy_shell_identity() {
    assert_eq!(
        format_shell_plain("powershell", true),
        "Windows PowerShell 5.1"
    );
    assert_eq!(format_shell_plain("powershell", false), "内置 Pwsh 7");
    assert_eq!(format_shell_plain("cmd", true), "cmd");
    assert!(matches!(
        step_visual_state(Some("running"), true, true),
        StepVisualState::Running
    ));
    assert!(matches!(
        step_visual_state(None, true, true),
        StepVisualState::Blocked
    ));
    assert!(matches!(
        step_visual_state(Some("failed"), false, false),
        StepVisualState::Failed
    ));
}

fn is_powershell_shell(shell: &str) -> bool {
    matches!(
        shell.trim().to_ascii_lowercase().as_str(),
        "powershell" | "pwsh"
    )
}

fn format_duration_short(duration_ms: u64, started_at: &str, is_running: bool) -> String {
    let ms = if is_running && !started_at.is_empty() {
        DateTime::parse_from_rfc3339(started_at)
            .ok()
            .map(|dt| {
                let elapsed = chrono::Utc::now().signed_duration_since(dt.to_utc());
                elapsed.num_milliseconds().max(0) as u64
            })
            .unwrap_or(duration_ms)
    } else {
        duration_ms
    };
    if ms < 1000 {
        format!("{:.1}s", (ms as f64 / 1000.0).max(0.1))
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn format_local_time(iso: &str) -> String {
    if iso.trim().is_empty() {
        return "—".to_owned();
    }
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%Y/%m/%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| iso.to_owned())
}

/// Emits exact corner-aware points along a rounded rectangle's centerline perimeter for `s in [s0, s1]`
/// (where `s0 <= s1`, `s1 - s0 <= total`, and wrap-around beyond `total` is handled seamlessly).
/// Straight edges emit only endpoints; every corner arc gets up to 8 angular subdivisions so
/// rounded corners never collapse into diagonal chords at any aspect ratio.
fn collect_rounded_rect_arc_points(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r_in: f32,
    s0: f32,
    s1: f32,
) -> Vec<(f32, f32)> {
    let r = r_in.min(w * 0.5).min(h * 0.5).max(0.0);
    let top_len = (w - 2.0 * r).max(0.0);
    let side_len = (h - 2.0 * r).max(0.0);
    let arc_len = FRAC_PI_2 * r;
    let total = 2.0 * top_len + 2.0 * side_len + 4.0 * arc_len;
    if total <= 0.001 || s1 <= s0 {
        return Vec::new();
    }

    let span = (s1 - s0).min(total);
    let a0 = s0.rem_euclid(total);
    let a1 = a0 + span;

    #[derive(Clone, Copy)]
    enum Piece {
        Line {
            len: f32,
            p0: (f32, f32),
            p1: (f32, f32),
        },
        Arc {
            len: f32,
            cx: f32,
            cy: f32,
            start_a: f32,
        },
    }

    let pieces = [
        Piece::Line {
            len: top_len,
            p0: (x + r, y),
            p1: (x + w - r, y),
        },
        Piece::Arc {
            len: arc_len,
            cx: x + w - r,
            cy: y + r,
            start_a: -FRAC_PI_2,
        },
        Piece::Line {
            len: side_len,
            p0: (x + w, y + r),
            p1: (x + w, y + h - r),
        },
        Piece::Arc {
            len: arc_len,
            cx: x + w - r,
            cy: y + h - r,
            start_a: 0.0,
        },
        Piece::Line {
            len: top_len,
            p0: (x + w - r, y + h),
            p1: (x + r, y + h),
        },
        Piece::Arc {
            len: arc_len,
            cx: x + r,
            cy: y + h - r,
            start_a: FRAC_PI_2,
        },
        Piece::Line {
            len: side_len,
            p0: (x, y + h - r),
            p1: (x, y + r),
        },
        Piece::Arc {
            len: arc_len,
            cx: x + r,
            cy: y + r,
            start_a: std::f32::consts::PI,
        },
    ];

    let mut pts = Vec::with_capacity(24);
    let push_pt = |pts: &mut Vec<(f32, f32)>, pt: (f32, f32)| {
        if let Some(last) = pts.last()
            && (last.0 - pt.0).abs() < 1e-3
            && (last.1 - pt.1).abs() < 1e-3
        {
            return;
        }
        pts.push(pt);
    };

    let mut append_range = |lo: f32, hi: f32| {
        let mut cursor = 0.0_f32;
        for piece in pieces {
            let len = match piece {
                Piece::Line { len, .. } | Piece::Arc { len, .. } => len,
            };
            let p_start = cursor;
            let p_end = cursor + len;
            cursor = p_end;
            if len <= 1e-4 || hi <= p_start || lo >= p_end {
                continue;
            }
            let u0 = ((lo.max(p_start) - p_start) / len).clamp(0.0, 1.0);
            let u1 = ((hi.min(p_end) - p_start) / len).clamp(0.0, 1.0);
            if u1 <= u0 + 1e-5 {
                continue;
            }
            match piece {
                Piece::Line { p0, p1, .. } => {
                    push_pt(
                        &mut pts,
                        (p0.0 + (p1.0 - p0.0) * u0, p0.1 + (p1.1 - p0.1) * u0),
                    );
                    push_pt(
                        &mut pts,
                        (p0.0 + (p1.0 - p0.0) * u1, p0.1 + (p1.1 - p0.1) * u1),
                    );
                }
                Piece::Arc {
                    cx, cy, start_a, ..
                } => {
                    let steps = (((u1 - u0) * 8.0).ceil() as usize).max(2);
                    for i in 0..=steps {
                        let u = u0 + (u1 - u0) * (i as f32 / steps as f32);
                        let a = start_a + FRAC_PI_2 * u;
                        push_pt(&mut pts, (cx + r * a.cos(), cy + r * a.sin()));
                    }
                }
            }
        }
    };

    if a1 <= total {
        append_range(a0, a1);
    } else {
        append_range(a0, total);
        append_range(0.0, a1 - total);
    }
    pts
}

/// Interruptible `180ms --ease-out` border-color transition for command rows (`0ms` in `reduce_motion`).
fn animated_border_color(
    id: impl Into<SharedString>,
    target: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> Hsla {
    const DUR: Duration = Duration::from_millis(180);
    let state_id = SharedString::from(format!("rb-border-{}", id.into()));
    let state = window.use_keyed_state(state_id, cx, |_, _| (target, target, None::<Instant>));
    if cx.reduce_motion() {
        state.update(cx, |s, _| *s = (target, target, None));
        return target;
    }
    let now = cx.background_executor().now();
    let (mut from, mut to, mut started) = *state.read(cx);
    if to != target {
        let cur = if let Some(st) = started {
            let raw = (now.saturating_duration_since(st).as_secs_f32() / DUR.as_secs_f32())
                .clamp(0.0, 1.0);
            motion::lerp_hsla(from, to, motion::ease_out()(raw))
        } else {
            to
        };
        from = cur;
        to = target;
        started = Some(now);
        state.update(cx, |s, _| *s = (from, to, started));
    }
    let Some(st) = started else {
        return to;
    };
    let elapsed = now.saturating_duration_since(st);
    if elapsed >= DUR {
        state.update(cx, |s, _| *s = (to, to, None));
        return to;
    }
    let vp = window.viewport_size();
    if window.is_window_active()
        && window.is_visible()
        && f32::from(vp.width) > 1.0
        && f32::from(vp.height) > 1.0
    {
        window.request_animation_frame();
    }
    let t = motion::ease_out()((elapsed.as_secs_f32() / DUR.as_secs_f32()).clamp(0.0, 1.0));
    motion::lerp_hsla(from, to, t)
}

/// Multi-state `160ms --ease-out` icon crossfade (`scale(0.65 -> 1.0)` + opacity, zero blur, `0ms` in `reduce_motion`).
fn animated_step_icon(
    id: impl Into<SharedString>,
    target_icon: IconName,
    target_color: Hsla,
    size_px: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    const DUR: Duration = Duration::from_millis(160);
    let state_id = SharedString::from(format!("rb-ico-{}", id.into()));
    let state = window.use_keyed_state(state_id, cx, |_, _| {
        (
            target_icon,
            target_color,
            target_icon,
            target_color,
            None::<Instant>,
        )
    });
    if cx.reduce_motion() {
        state.update(cx, |s, _| {
            *s = (target_icon, target_color, target_icon, target_color, None)
        });
        return Icon::new(target_icon)
            .size(size_px)
            .text_color(target_color)
            .into_any_element();
    }
    let now = cx.background_executor().now();
    let (mut prev_icon, mut prev_color, mut curr_icon, mut curr_color, mut started) =
        *state.read(cx);
    if curr_icon != target_icon {
        prev_icon = curr_icon;
        prev_color = curr_color;
        curr_icon = target_icon;
        curr_color = target_color;
        started = Some(now);
        state.update(cx, |s, _| {
            *s = (prev_icon, prev_color, curr_icon, curr_color, started)
        });
    } else if curr_color != target_color {
        curr_color = target_color;
        state.update(cx, |s, _| s.3 = target_color);
    }
    let Some(st) = started else {
        return Icon::new(curr_icon)
            .size(size_px)
            .text_color(curr_color)
            .into_any_element();
    };
    let elapsed = now.saturating_duration_since(st);
    if elapsed >= DUR {
        state.update(cx, |s, _| {
            *s = (curr_icon, curr_color, curr_icon, curr_color, None)
        });
        return Icon::new(curr_icon)
            .size(size_px)
            .text_color(curr_color)
            .into_any_element();
    }
    let vp = window.viewport_size();
    if window.is_window_active()
        && window.is_visible()
        && f32::from(vp.width) > 1.0
        && f32::from(vp.height) > 1.0
    {
        window.request_animation_frame();
    }
    let t = motion::ease_out()((elapsed.as_secs_f32() / DUR.as_secs_f32()).clamp(0.0, 1.0));
    let out_scale = (0.65 + 0.35 * (1.0 - t)).clamp(0.65, 1.0);
    let in_scale = (0.65 + 0.35 * t).clamp(0.65, 1.0);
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
                .opacity(1.0 - t)
                .child(
                    Icon::new(prev_icon)
                        .size(size_px)
                        .text_color(prev_color)
                        .transform(Transformation::scale(size(out_scale, out_scale))),
                ),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(t)
                .child(
                    Icon::new(curr_icon)
                        .size(size_px)
                        .text_color(curr_color)
                        .transform(Transformation::scale(size(in_scale, in_scale))),
                ),
        )
        .into_any_element()
}

struct OrbitAnimState {
    phase: f32,
    last_tick: Option<Instant>,
    blur_tick_task: Option<gpui::Task<()>>,
    _visibility: gpui::Subscription,
}

/// Evaluates the dual-phase Fluent orbit curve (`head` lead + `tail` follow, `0.13..=0.28` span).
fn fluent_orbit_window(phase: f32) -> (f32, f32) {
    let p = phase.rem_euclid(1.0);
    let smoothstep = |t: f32| {
        let u = t.clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    };
    let head_lead = p + 0.14 * (2.0 * PI * p).sin() + 0.08 * smoothstep(p) - 0.08 * p;
    let tail_follow = p - 0.14 - 0.06 * (2.0 * PI * p).cos();
    let span = (head_lead - tail_follow).clamp(0.13, 0.28);
    (head_lead.rem_euclid(1.0), span)
}

/// Renders a uniform-width corner-accurate perimeter comet highlight (`1.25px` tail fade + subtle
/// neutral leading-tip glow) following the dual-phase Fluent curve. Full VSync when focused; throttles
/// only frame rate to `~12 FPS` (`80ms`) when visible+unfocused without changing visual appearance.
fn render_running_border_overlay(
    id: impl Into<SharedString>,
    color: Hsla,
    running_light_allowed: bool,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    const CYCLE_SECS: f32 = 1.45;
    const BLUR_TICK_MS: u64 = 80;
    const SLICES: usize = 18;

    let vp = window.viewport_size();
    let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
    let window_active = window.is_window_active();
    let should_animate =
        running_light_allowed && !cx.reduce_motion() && window.is_visible() && !minimized;

    let state_id = SharedString::from(format!("rb-orbit-{}", id.into()));
    let state = window.use_keyed_state(state_id, cx, |window, cx| {
        let visibility =
            cx.observe_window_visibility(window, |st: &mut OrbitAnimState, _, window, _| {
                st.last_tick = None;
                st.blur_tick_task = None;
                if window.is_visible() {
                    window.refresh();
                }
            });
        OrbitAnimState {
            phase: 0.0,
            last_tick: None,
            blur_tick_task: None,
            _visibility: visibility,
        }
    });
    let base_border_r = f32::from(radius::CONTROL);
    canvas(
        move |bounds, window, cx| {
            if !should_animate || !bounds.intersects(&window.content_mask().bounds) {
                state.update(cx, |st, _| {
                    st.last_tick = None;
                    st.blur_tick_task = None;
                });
                return None;
            }
            let now = cx.background_executor().now();
            let interval = Duration::from_millis(BLUR_TICK_MS);
            let phase = state.update(cx, |st, cx| {
                let elapsed = st.last_tick.map(|last| now.saturating_duration_since(last));
                if window_active || elapsed.is_none_or(|dt| dt >= interval) {
                    if let Some(dt) = elapsed {
                        st.phase = (st.phase + dt.as_secs_f32() / CYCLE_SECS).rem_euclid(1.0);
                    }
                    st.last_tick = Some(now);
                }
                if window_active {
                    st.blur_tick_task = None;
                } else if st.blur_tick_task.is_none() {
                    let delay = interval
                        .saturating_sub(now.saturating_duration_since(st.last_tick.unwrap_or(now)));
                    st.blur_tick_task = Some(cx.spawn_in(window, async move |weak, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = weak.update_in(cx, |st, window, _| {
                            st.blur_tick_task = None;
                            if window.is_visible() {
                                window.refresh();
                            }
                        });
                    }));
                }
                st.phase
            });
            if window_active {
                window.request_animation_frame();
            }
            Some(phase)
        },
        move |bounds, phase, window, _| {
            let Some(phase) = phase else { return };
            let x = f32::from(bounds.origin.x) + 0.5;
            let y = f32::from(bounds.origin.y) + 0.5;
            let w = (f32::from(bounds.size.width) - 1.0).max(0.0);
            let h = (f32::from(bounds.size.height) - 1.0).max(0.0);
            if w < 4.0 || h < 4.0 {
                return;
            }
            let r = (base_border_r - 0.5).min(w * 0.5).min(h * 0.5).max(0.0);
            let top_len = (w - 2.0 * r).max(0.0);
            let side_len = (h - 2.0 * r).max(0.0);
            let perimeter = 2.0 * top_len + 2.0 * side_len + 4.0 * FRAC_PI_2 * r;
            if perimeter <= 1.0 {
                return;
            }

            let (head_phase, span) = fluent_orbit_window(phase);
            let arc_span = (perimeter * span).clamp(48.0, 260.0).min(perimeter * 0.45);
            let head = top_len * 0.5 + head_phase * perimeter;
            let tail = head - arc_span;

            // Subtle neutral halo along the leading 22% tip (`3px` + `5px` soft translucent passes).
            for (glow_width, glow_alpha) in [(5.0_f32, 0.08_f32), (3.0_f32, 0.18_f32)] {
                let gs0 = tail + 0.78 * arc_span;
                let gpts = collect_rounded_rect_arc_points(x, y, w, h, r, gs0, head);
                if gpts.len() >= 2 {
                    let mut gb = PathBuilder::stroke(px(glow_width));
                    for (i, &(px_x, px_y)) in gpts.iter().enumerate() {
                        if i == 0 {
                            gb.move_to(point(px(px_x), px(px_y)));
                        } else {
                            gb.line_to(point(px(px_x), px(px_y)));
                        }
                    }
                    if let Ok(path) = gb.build() {
                        let glow_color =
                            motion::lerp_hsla(gpui_kit::transparent_black(), color, glow_alpha);
                        window.paint_path(path, glow_color);
                    }
                }
            }

            // Uniform-width 1.25px trailing comet with smooth power-law opacity falloff.
            for slice in 0..SLICES {
                let t0 = slice as f32 / SLICES as f32;
                let t1 = (slice + 1) as f32 / SLICES as f32;
                let t_mid = (t0 + t1) * 0.5;
                let slice_alpha = (t_mid.powf(1.8) * 0.92).clamp(0.0, 1.0);
                if slice_alpha <= 0.02 {
                    continue;
                }
                let s0 = tail + t0 * arc_span;
                let s1 = tail + t1 * arc_span;
                let pts = collect_rounded_rect_arc_points(x, y, w, h, r, s0, s1);
                if pts.len() < 2 {
                    continue;
                }
                let mut builder = PathBuilder::stroke(px(1.25));
                for (i, &(px_x, px_y)) in pts.iter().enumerate() {
                    if i == 0 {
                        builder.move_to(point(px(px_x), px(px_y)));
                    } else {
                        builder.line_to(point(px(px_x), px(px_y)));
                    }
                }
                if let Ok(path) = builder.build() {
                    let slice_color =
                        motion::lerp_hsla(gpui_kit::transparent_black(), color, slice_alpha);
                    window.paint_path(path, slice_color);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Renders the interactive Command Plan & Runbook card (`cst-pilot-desktop.pen` `s3WzY` & `aT4ai`).
#[allow(clippy::too_many_arguments)]
pub fn render_runbook_card<V: 'static>(
    props: RunbookCardProps<'_>,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    callbacks: RunbookCardCallbacks,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let tier_label = risk_tier_plain_label(props.level);

    // Compute dynamic header status from step execution states (including static guard blocks).
    let mut running_count = 0usize;
    let mut executed_count = 0usize;
    let mut failed_count = 0usize;
    let mut blocked_count = 0usize;
    for st in props.step_states {
        if let Some(exec) = st.execution {
            match exec.status.as_str() {
                "running" => running_count += 1,
                "succeeded" => executed_count += 1,
                "failed" | "timed_out" | "cancelled" => {
                    executed_count += 1;
                    failed_count += 1;
                }
                "blocked" => blocked_count += 1,
                _ => {}
            }
        } else if st
            .policy
            .and_then(|p| p.blocked_reason.as_deref())
            .is_some_and(|s| !s.is_empty())
        {
            blocked_count += 1;
        }
    }

    let deprecated = props.deprecated;
    let (status_icon, status_color, status_text): (IconName, Hsla, String) = if deprecated {
        (IconName::Archive, palette.text_muted, "已废弃".to_owned())
    } else if props.status == SpecialStatus::Error {
        (
            IconName::ShieldAlert,
            palette.status_danger,
            "已安全拦截".to_owned(),
        )
    } else if matches!(
        props.status,
        SpecialStatus::Running | SpecialStatus::Pending
    ) {
        (
            IconName::LoaderCircle,
            palette.accent_ink,
            "生成中".to_owned(),
        )
    } else if props.status != SpecialStatus::Success {
        let label = if props.summary.trim().is_empty() {
            match props.status {
                SpecialStatus::Degraded => "部分状态缺失",
                SpecialStatus::Interrupted => "已中断",
                SpecialStatus::Cancelled => "已取消",
                _ => "状态未确认",
            }
            .to_owned()
        } else {
            props.summary.to_owned()
        };
        let (ico, col) = match props.status {
            SpecialStatus::Interrupted | SpecialStatus::Cancelled => {
                (IconName::Clock3, palette.text_secondary)
            }
            _ => (IconName::CircleAlert, palette.status_warning),
        };
        (ico, col, label)
    } else if running_count > 0 {
        let label = if executed_count > 0 {
            format!("已执行 {executed_count} / {}", props.commands.len())
        } else {
            "运行中".to_owned()
        };
        (IconName::LoaderCircle, palette.text_primary, label)
    } else if blocked_count > 0 && executed_count == 0 {
        (
            IconName::ShieldAlert,
            palette.status_danger,
            format!("{blocked_count} 拦截"),
        )
    } else if executed_count > 0 || blocked_count > 0 {
        let mut parts = Vec::new();
        if failed_count > 0 && executed_count == failed_count {
            parts.push(format!("{failed_count} 失败"));
        } else if executed_count > 0 {
            parts.push(format!(
                "已执行 {executed_count} / {}",
                props.commands.len()
            ));
            if failed_count > 0 {
                parts.push(format!("{failed_count} 失败"));
            }
        }
        if blocked_count > 0 {
            parts.push(format!("{blocked_count} 拦截"));
        }
        let (ico, col) = if failed_count > 0 {
            (IconName::CircleX, palette.status_danger)
        } else if blocked_count > 0 {
            (IconName::ShieldAlert, palette.status_danger)
        } else {
            (IconName::CircleCheck, palette.status_success)
        };
        (ico, col, parts.join(" · "))
    } else {
        (
            IconName::CircleCheck,
            palette.status_success,
            "已生成".to_owned(),
        )
    };

    let mode_text = if props.export_mode || deprecated {
        None
    } else if props.exec_disabled {
        Some("已禁用本机运行 · 仅支持复制")
    } else if props.legacy_engine {
        Some("历史 5.1 清单 · 请重新生成后运行")
    } else if !props.exec_available {
        Some("内置 Pwsh 7 运行时不可用 · 仅支持复制")
    } else if !props.machine_matched {
        Some("历史设备清单 · 仅支持复制")
    } else {
        match props.elevated {
            Some(true) => Some("点击右侧图标运行 · 内置 Pwsh 7 · 管理员"),
            Some(false) => Some("点击右侧图标运行 · 内置 Pwsh 7 · 普通权限"),
            None => Some("点击右侧图标运行 · 内置 Pwsh 7"),
        }
    };

    let card_title = if props.title.trim().is_empty() {
        "修复命令清单"
    } else {
        props.title
    };

    let kbd_state = (!props.export_mode).then(|| {
        window.use_keyed_state(
            SharedString::from(format!("rb-kbd-state-{}-{}", props.entry_id, props.call_id)),
            cx,
            |_, _| RunbookCardKbdState::default(),
        )
    });
    let (kbd_tracker, kbd_active) = if let Some(ref st) = kbd_state {
        let tracker = st.read(cx).tracker.clone();
        tracker.clear();
        (Some(tracker), st.read(cx).kbd_active)
    } else {
        (None, false)
    };
    let get_kbd_focus = |key: &str, cx: &mut Context<V>| -> Option<FocusHandle> {
        let st = kbd_state.as_ref()?;
        Some(st.update(cx, |s, cx| {
            s.focuses
                .entry(key.to_owned())
                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone()
        }))
    };
    let mut active_kbd_spec: Option<KbdDynamicSpec> = None;

    let card_bg = palette.bg_special;
    let card_border = palette.border_subtle;
    let mut card = div()
        .id(SharedString::from(format!(
            "special-runbook-card-{}",
            props.call_id
        )))
        .test_support()
        .relative()
        .a11y_region(
            SharedString::from(format!("runbook-card-{}", props.call_id)),
            card_title,
        )
        .w_full()
        .p(space::SECTION)
        .rounded(radius::SPECIAL)
        .border_1()
        .border_color(card_border)
        .bg(card_bg)
        .flex()
        .flex_col()
        .gap(space::SECTION);

    if let Some(ref st) = kbd_state {
        let st_move = st.clone();
        let st_key = st.clone();
        card = card
            .on_mouse_move(move |ev: &MouseMoveEvent, w, cx| {
                let cleared = st_move.update(cx, |s, _| {
                    if pointer_moved_past_threshold(&mut s.last_pointer, ev.position)
                        && s.kbd_active
                    {
                        s.kbd_active = false;
                        true
                    } else {
                        false
                    }
                });
                if cleared {
                    w.refresh();
                }
            })
            .capture_key_down(move |ev: &KeyDownEvent, w, cx| {
                if !ev.is_held
                    && matches!(
                        ev.keystroke.key.as_str(),
                        "tab" | "enter" | "space" | "left" | "right" | "escape"
                    )
                {
                    let activated = st_key.update(cx, |s, _| {
                        if !s.kbd_active {
                            s.kbd_active = true;
                            true
                        } else {
                            false
                        }
                    });
                    if activated {
                        w.refresh();
                    }
                }
            });
    }

    card = card
        // 1. 28px Header (`YmsaO`)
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
                        .child(Icon::new(IconName::FileTerminal).size(icon::LG).text_color(
                            if deprecated {
                                palette.text_secondary
                            } else {
                                palette.text_primary
                            },
                        ))
                        .child(
                            apply_scale(div(), scale::BODY_MEDIUM)
                                .min_w_0()
                                .overflow_x_hidden()
                                .whitespace_nowrap()
                                .cursor_text()
                                .text_color(palette.text_primary)
                                .child(selectable_tool_text(
                                    format!("runbook-title-{}", props.call_id),
                                    card_title.replace(['\r', '\n'], " "),
                                    palette,
                                )),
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
                                format!("runbook-spin-{}", props.call_id),
                                icon::XS,
                                status_color,
                                props.running_light_allowed,
                                window,
                                cx,
                            )
                        } else {
                            Icon::new(status_icon)
                                .size(icon::XS)
                                .text_color(status_color)
                                .into_any_element()
                        })
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .text_color(palette.text_secondary)
                                .child(cjk_inline_label(status_text.clone())),
                        ),
                ),
        );

    // 2. 20px Plain-text attributes bar (`hUcJu` — only once card succeeded, no colored capsules)
    if props.status == SpecialStatus::Success {
        let mut meta_bar = apply_scale(div(), scale::CAPTION)
            .min_h(px(20.0))
            .flex()
            .items_center()
            .flex_wrap()
            .gap(space::COMPONENT)
            .text_color(palette.text_secondary)
            .child(SharedString::from(tier_label))
            .child(SharedString::from(format!(
                "{} 条命令",
                props.commands.len()
            )));
        if let Some(mt) = mode_text {
            meta_bar = meta_bar.child(SharedString::from(mt));
        }
        card = card.child(meta_bar);
    }

    // 3. Command entries (`ngV3U`)
    if !props.commands.is_empty() {
        let mut cmd_col = div().w_full().flex().flex_col().gap(space::COMPONENT);
        for (idx, item) in props.commands.iter().enumerate() {
            let default_step = RunbookStepUi::default();
            let step_ui = props.step_states.get(idx).unwrap_or(&default_step);
            let is_ps = is_powershell_shell(&item.shell);
            let env_label = format_shell_plain(&item.shell, props.legacy_engine);
            let exec = step_ui.execution;
            let static_blocked_reason = step_ui
                .policy
                .and_then(|p| p.blocked_reason.as_deref())
                .filter(|s| !s.is_empty());

            let can_execute = is_ps
                && props.status == SpecialStatus::Success
                && !props.export_mode
                && !deprecated
                && !props.exec_disabled
                && !props.legacy_engine
                && props.exec_available
                && props.machine_matched
                && !props.entry_id.is_empty()
                && static_blocked_reason.is_none()
                && step_ui.policy.is_some_and(|p| p.executable);
            let visual_state = step_visual_state(
                exec.map(|ex| ex.status.as_str()),
                static_blocked_reason.is_some(),
                can_execute && step_ui.confirming,
            );

            let requires_confirm =
                step_ui
                    .policy
                    .map(|p| p.requires_confirm)
                    .unwrap_or_else(|| {
                        props.level.eq_ignore_ascii_case("confirm") || props.level == "需确认"
                    });
            let copy_id = SharedString::from(format!("runbook-cmd-copy-{}-{}", props.call_id, idx));
            let copied = is_copied_fn(copy_id.as_ref());
            let desc_str = if item.summary.trim().is_empty() {
                format!("步骤 {}", idx + 1)
            } else {
                item.summary.clone()
            };

            let target_border = if deprecated {
                palette.border_subtle
            } else {
                match visual_state {
                    StepVisualState::Confirming => palette.border_strong,
                    StepVisualState::Running => {
                        if props.running_light_allowed && !cx.reduce_motion() {
                            palette.border_subtle
                        } else {
                            palette.text_primary
                        }
                    }
                    StepVisualState::Succeeded
                    | StepVisualState::Failed
                    | StepVisualState::Blocked
                    | StepVisualState::Idle => palette.border_subtle,
                }
            };
            let current_border = if props.export_mode {
                target_border
            } else {
                animated_border_color(
                    format!("{}-{idx}", props.call_id),
                    target_border,
                    window,
                    cx,
                )
            };

            let is_confirming =
                !props.export_mode && !deprecated && visual_state == StepVisualState::Confirming;
            let is_running = !deprecated && visual_state == StepVisualState::Running;
            let is_blocked = visual_state == StepVisualState::Blocked;

            // Build right 32x32 pure-icon actions (`AxUEZ`), omitted in export mode.
            // Deprecated cards remove all run/confirm/stop buttons and retain only copy.
            let mut action_row = div()
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .flex_shrink_0();

            if !props.export_mode {
                let left_bounds_key = SharedString::from(format!("left-{idx}"));
                let right_bounds_key = SharedString::from(format!("right-{idx}"));
                let left_fh = get_kbd_focus(left_bounds_key.as_ref(), cx);
                let right_fh = if is_ps && !deprecated {
                    step_ui
                        .play_focus
                        .clone()
                        .or_else(|| get_kbd_focus(right_bounds_key.as_ref(), cx))
                } else {
                    None
                };

                // Left action button: `[copy]` normally, morphs smoothly to `[x]` during Confirming
                let cmd_str = item.command.clone();
                let cid_click = copy_id.clone();
                let mark_cb = on_mark_copied.clone();
                let cancel_confirm_cb = Rc::clone(&callbacks.on_toggle_confirm);
                let call_id_own = props.call_id.to_owned();
                let left_btn_id = if is_confirming {
                    SharedString::from(format!(
                        "runbook-cmd-cancel-confirm-{}-{idx}",
                        props.call_id
                    ))
                } else {
                    copy_id.clone()
                };
                let left_a11y = if is_confirming {
                    SharedString::from("取消确认")
                } else if is_ps && !props.legacy_engine {
                    SharedString::from(format!("复制命令（仅兼容内置 Pwsh 7）：{desc_str}"))
                } else {
                    SharedString::from(format!("复制命令：{desc_str}"))
                };
                let (left_ico_name, left_ico_color) = if copied {
                    (IconName::Check, palette.status_success)
                } else {
                    (IconName::Copy, palette.text_secondary)
                };
                let left_icon = animated_step_icon(
                    format!("rb-left-ico-{}-{idx}", props.call_id),
                    left_ico_name,
                    left_ico_color,
                    icon::MD,
                    window,
                    cx,
                );
                let mut left_btn = if is_confirming {
                    apply_scale(div(), scale::CAPTION)
                        .id(left_btn_id.clone())
                        .test_support()
                        .a11y_button(left_btn_id, left_a11y)
                        .h(height::COMPACT)
                        .px(space::DETAIL)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_workspace)
                        .text_color(palette.text_primary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(move |s| {
                            if kbd_active {
                                s
                            } else {
                                s.bg(palette.bg_surface)
                            }
                        })
                        .child(cjk_inline_label("取消"))
                } else {
                    div()
                        .id(left_btn_id.clone())
                        .test_support()
                        .a11y_button(left_btn_id, left_a11y)
                        .w(height::CONTROL)
                        .h(height::CONTROL)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(move |s| {
                            if kbd_active {
                                s
                            } else {
                                s.bg(palette.bg_item_hover)
                            }
                        })
                        .child(left_icon)
                };
                if let Some(ref fh) = left_fh {
                    left_btn = left_btn.track_focus(fh).tab_index(0);
                    if kbd_active && fh.is_focused(window) {
                        active_kbd_spec = Some(if is_confirming {
                            KbdDynamicSpec::row(left_bounds_key.clone()).with_radius(4.0)
                        } else {
                            KbdDynamicSpec::control(
                                left_bounds_key.clone(),
                                KbdRailPlacement::BottomCenter,
                            )
                        });
                    }
                }
                if let Some(ref tr) = kbd_tracker {
                    let tr_l = tr.clone();
                    let k_l = left_bounds_key.clone();
                    left_btn = left_btn.on_prepaint(move |b, _, _| tr_l.set(k_l.clone(), b));
                }
                if is_confirming {
                    let cancel_click = Rc::clone(&cancel_confirm_cb);
                    let cancel_key = Rc::clone(&cancel_confirm_cb);
                    let call_click = call_id_own.clone();
                    let call_key = call_id_own.clone();
                    let st_click = kbd_state.clone();
                    let st_key = kbd_state.clone();
                    let right_fh_nav = right_fh.clone();
                    left_btn = left_btn
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            if let Some(ref st) = st_click {
                                st.update(cx, |s, _| s.kbd_active = false);
                            }
                            (cancel_click)(call_click.clone(), idx, false, true, w, cx);
                        })
                        .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                            if ev.keystroke.modifiers != Modifiers::default() || ev.is_held {
                                return;
                            }
                            match ev.keystroke.key.as_str() {
                                "enter" | "space" => {
                                    cx.stop_propagation();
                                    if let Some(ref st) = st_key {
                                        st.update(cx, |s, _| s.kbd_active = true);
                                    }
                                    (cancel_key)(call_key.clone(), idx, false, true, w, cx);
                                }
                                "right" => {
                                    if let Some(ref rfh) = right_fh_nav {
                                        cx.stop_propagation();
                                        if let Some(ref st) = st_key {
                                            st.update(cx, |s, _| s.kbd_active = true);
                                        }
                                        rfh.focus(w, cx);
                                        w.refresh();
                                    }
                                }
                                _ => {}
                            }
                        });
                } else {
                    let cmd_key = cmd_str.clone();
                    let cid_key = cid_click.clone();
                    let mark_key = mark_cb.clone();
                    let st_click = kbd_state.clone();
                    let st_key = kbd_state.clone();
                    left_btn = left_btn
                        .on_click(cx.listener(move |view, _, w, cx| {
                            cx.stop_propagation();
                            if let Some(ref st) = st_click {
                                st.update(cx, |s, _| s.kbd_active = false);
                            }
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd_str.clone()));
                            mark_cb(view, cid_click.clone(), w, cx);
                        }))
                        .on_key_down(cx.listener(move |view, ev: &KeyDownEvent, w, cx| {
                            if ev.keystroke.modifiers == Modifiers::default()
                                && !ev.is_held
                                && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                            {
                                cx.stop_propagation();
                                if let Some(ref st) = st_key {
                                    st.update(cx, |s, _| s.kbd_active = true);
                                }
                                cx.write_to_clipboard(ClipboardItem::new_string(cmd_key.clone()));
                                mark_key(view, cid_key.clone(), w, cx);
                            }
                        }));
                }
                action_row = action_row.child(left_btn);

                // Right action button (PowerShell only under Option A; omitted on deprecated cards):
                // `[play]` -> `"确认运行"` (Confirming) -> `[square]` (Running) / disabled `[play]` (Blocked / cross-machine)
                if is_ps && !deprecated {
                    let run_btn_id = if is_confirming {
                        SharedString::from(format!("runbook-cmd-confirm-{}-{idx}", props.call_id))
                    } else if is_running {
                        SharedString::from(format!("runbook-cmd-stop-{}-{idx}", props.call_id))
                    } else {
                        SharedString::from(format!("runbook-cmd-play-{}-{idx}", props.call_id))
                    };
                    let run_a11y = if is_confirming {
                        "确认运行此命令"
                    } else if is_running {
                        "中止运行中的命令"
                    } else if is_blocked {
                        "未通过安全审查，已禁止运行"
                    } else if props.exec_disabled {
                        "已通过配置禁用命令清单运行"
                    } else if props.legacy_engine {
                        "历史 5.1 清单，请重新生成后再运行"
                    } else if !can_execute {
                        "当前不可在本机运行"
                    } else {
                        "运行"
                    };

                    let enabled = !step_ui.pending && (is_running || (can_execute && !is_blocked));
                    let mut right_btn = if is_confirming {
                        apply_scale(div(), scale::CAPTION_MEDIUM)
                            .id(run_btn_id.clone())
                            .test_support()
                            .a11y_button(run_btn_id, run_a11y)
                            .h(height::COMPACT)
                            .px(space::DETAIL)
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .bg(palette.status_danger_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("确认运行"))
                    } else {
                        let (right_ico_name, right_ico_color, right_ico_size) = if is_running {
                            (IconName::Square, palette.text_primary, icon::SM)
                        } else {
                            (
                                IconName::Play,
                                if can_execute {
                                    palette.text_primary
                                } else {
                                    palette.text_muted
                                },
                                icon::MD,
                            )
                        };
                        let right_icon = animated_step_icon(
                            format!("rb-right-ico-{}-{idx}", props.call_id),
                            right_ico_name,
                            right_ico_color,
                            right_ico_size,
                            window,
                            cx,
                        );
                        div()
                            .id(run_btn_id.clone())
                            .test_support()
                            .a11y_button(run_btn_id, run_a11y)
                            .w(height::CONTROL)
                            .h(height::CONTROL)
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(right_icon)
                    };

                    if let Some(ref fh) = right_fh {
                        let focus = fh.clone().tab_stop(enabled);
                        right_btn = right_btn.track_focus(&focus);
                        if enabled && kbd_active && fh.is_focused(window) {
                            let spec = if is_confirming {
                                KbdDynamicSpec::row(right_bounds_key.clone()).with_radius(4.0)
                            } else {
                                KbdDynamicSpec::control(
                                    right_bounds_key.clone(),
                                    KbdRailPlacement::BottomCenter,
                                )
                            };
                            active_kbd_spec = Some(if is_confirming {
                                spec.with_tone(KbdTone::Accent)
                            } else {
                                spec
                            });
                        }
                    }
                    if let Some(ref tr) = kbd_tracker {
                        let tr_r = tr.clone();
                        let k_r = right_bounds_key.clone();
                        right_btn = right_btn.on_prepaint(move |b, _, _| tr_r.set(k_r.clone(), b));
                    }

                    if enabled {
                        let run_cb = Rc::clone(&callbacks.on_run_step);
                        let cancel_run_cb = Rc::clone(&callbacks.on_cancel_run);
                        let toggle_confirm_cb = Rc::clone(&callbacks.on_toggle_confirm);
                        let eid = props.entry_id.to_owned();
                        let cid = props.call_id.to_owned();
                        let active_run_id = exec.map(|e| e.run_id.clone()).unwrap_or_default();
                        let trigger_right = Rc::new(move |w: &mut Window, cx: &mut App| {
                            if is_running {
                                if !active_run_id.is_empty() {
                                    (cancel_run_cb)(active_run_id.clone(), w, cx);
                                }
                            } else if is_confirming {
                                (toggle_confirm_cb)(cid.clone(), idx, false, false, w, cx);
                                (run_cb)(eid.clone(), cid.clone(), idx, true, w, cx);
                            } else if requires_confirm {
                                (toggle_confirm_cb)(cid.clone(), idx, true, false, w, cx);
                            } else {
                                (run_cb)(eid.clone(), cid.clone(), idx, false, w, cx);
                            }
                        });
                        let trigger_click = Rc::clone(&trigger_right);
                        let trigger_key = Rc::clone(&trigger_right);
                        let st_click = kbd_state.clone();
                        let st_key = kbd_state.clone();
                        let left_fh_nav = left_fh.clone();
                        right_btn = right_btn
                            .hover(move |s| {
                                if kbd_active {
                                    s
                                } else if is_confirming {
                                    s.bg(palette.status_danger_hover)
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                if let Some(ref st) = st_click {
                                    st.update(cx, |s, _| s.kbd_active = false);
                                }
                                (trigger_click)(w, cx);
                            })
                            .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                                if ev.keystroke.modifiers != Modifiers::default() || ev.is_held {
                                    return;
                                }
                                match ev.keystroke.key.as_str() {
                                    "enter" | "space" => {
                                        cx.stop_propagation();
                                        if let Some(ref st) = st_key {
                                            st.update(cx, |s, _| s.kbd_active = true);
                                        }
                                        (trigger_key)(w, cx);
                                    }
                                    "left" if is_confirming => {
                                        if let Some(ref lfh) = left_fh_nav {
                                            cx.stop_propagation();
                                            if let Some(ref st) = st_key {
                                                st.update(cx, |s, _| s.kbd_active = true);
                                            }
                                            lfh.focus(w, cx);
                                            w.refresh();
                                        }
                                    }
                                    _ => {}
                                }
                            });
                    } else {
                        right_btn = right_btn.opacity(0.4);
                    }

                    action_row = action_row.child(right_btn);
                }
            }

            // Command box (`DXEuq`) with animated border + rotating border overlay when running
            let cmd_box_id = SharedString::from(format!("runbook-cmd-box-{}-{idx}", props.call_id));
            let mut cmd_box = div()
                .id(cmd_box_id)
                .test_support()
                .relative()
                .w_full()
                .min_h(height::FIELD)
                .pl(space::COMPONENT)
                .pr(if props.export_mode {
                    space::COMPONENT
                } else {
                    space::TIGHT
                })
                .py(space::TIGHT)
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(current_border)
                .bg(palette.bg_surface)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .flex_1()
                        .min_w_0()
                        .cursor_text()
                        .font_family(mono_family.clone())
                        .text_color(palette.text_primary)
                        .child(selectable_tool_text(
                            format!("runbook-cmd-text-{}-{idx}", props.call_id),
                            item.command.clone(),
                            palette,
                        )),
                );
            if !props.export_mode {
                cmd_box = cmd_box.child(action_row);
            }

            if is_running && !props.export_mode {
                cmd_box = cmd_box.child(render_running_border_overlay(
                    format!("{}-{}-{idx}", props.entry_id, props.call_id),
                    palette.text_primary,
                    props.running_light_allowed,
                    window,
                    cx,
                ));
            }

            let mut step_container = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(space::TIGHT)
                .child(
                    div()
                        .min_h(height::INLINE)
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(space::COMPONENT)
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .flex_1()
                                .min_w_0()
                                .cursor_text()
                                .text_color(palette.text_primary)
                                .child(selectable_tool_text(
                                    format!("runbook-desc-{}-{idx}", props.call_id),
                                    desc_str,
                                    palette,
                                )),
                        )
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .flex_shrink_0()
                                .pt(px(2.0))
                                .text_color(palette.text_secondary)
                                .child(cjk_inline_label(env_label)),
                        ),
                )
                .child(cmd_box);

            if is_confirming {
                let esc_cb = Rc::clone(&callbacks.on_toggle_confirm);
                let cid_esc = props.call_id.to_owned();
                step_container = step_container.on_key_down(move |ev, w, cx| {
                    if ev.keystroke.key == "escape"
                        && ev.keystroke.modifiers == Modifiers::default()
                        && !ev.is_held
                    {
                        cx.stop_propagation();
                        (esc_cb)(cid_esc.clone(), idx, false, true, w, cx);
                    }
                });
            }

            let has_exec_block = exec.is_some() || static_blocked_reason.is_some();

            // Below-command slot: inline confirmation row (animated collapse `200ms`/`150ms`).
            // When transitioning straight from confirming to running (`has_exec_block`), skip the
            // exiting confirm row so the 24px running row morphs in-place with zero vertical jump.
            if !props.export_mode
                && !deprecated
                && (is_confirming || !has_exec_block)
                && let Some(confirm_panel) = motion::animated_collapse_with_exit(
                    format!("runbook-confirm-row-{}-{idx}", props.call_id),
                    is_confirming,
                    window,
                    cx,
                    |_interactive, _w, _cx| {
                        div()
                            .id(SharedString::from(format!(
                                "runbook-confirm-notice-{}-{idx}",
                                props.call_id
                            )))
                            .test_support()
                            .w_full()
                            .h(height::INLINE)
                            .pt(px(2.0))
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .child(
                                Icon::new(IconName::CircleQuestionMark)
                                    .size(px(14.0))
                                    .text_color(palette.status_warning),
                            )
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label(
                                        "此命令有不可逆的影响，请确认是否选择运行",
                                    )),
                            )
                            .into_any_element()
                    },
                )
            {
                step_container = step_container.child(confirm_panel);
            }

            // Below-command slot: Execution / Blocked result block (`VwO1J` / `RvBpL` / `e8YYp`)
            if !is_confirming && has_exec_block {
                let out_bounds_key = SharedString::from(format!("out-{idx}"));
                let out_fh = get_kbd_focus(out_bounds_key.as_ref(), cx);
                if kbd_active && out_fh.as_ref().is_some_and(|fh| fh.is_focused(window)) {
                    active_kbd_spec =
                        Some(KbdDynamicSpec::row(out_bounds_key.clone()).with_radius(4.0));
                }
                let out_kbd = out_fh.zip(kbd_tracker.clone()).map(|(fh, tr)| {
                    let st_c = kbd_state.clone();
                    let st_k = kbd_state.clone();
                    DetailsToggleKbd {
                        focus: fh,
                        tracker: tr,
                        bounds_key: out_bounds_key,
                        on_kbd_activate: Rc::new(move |w, cx| {
                            if let Some(ref st) = st_k {
                                st.update(cx, |s, _| s.kbd_active = true);
                                w.refresh();
                            }
                        }),
                        on_mouse_click: Rc::new(move |w, cx| {
                            if let Some(ref st) = st_c {
                                st.update(cx, |s, _| s.kbd_active = false);
                                w.refresh();
                            }
                        }),
                    }
                });
                let result_block = render_step_execution_block(
                    props.call_id,
                    idx,
                    exec,
                    static_blocked_reason,
                    step_ui.output_expanded || props.export_mode,
                    props.export_mode,
                    deprecated,
                    props.running_light_allowed && !deprecated,
                    mono_family.clone(),
                    palette,
                    is_copied_fn,
                    Rc::clone(&callbacks.on_toggle_output),
                    on_mark_copied.clone(),
                    out_kbd,
                    window,
                    cx,
                );
                step_container = step_container.child(result_block);
            }

            cmd_col = cmd_col.child(step_container);
        }
        card = card.child(cmd_col);
    }

    let (err_icon, err_color) = if props.status == SpecialStatus::Error {
        (IconName::ShieldAlert, palette.status_danger)
    } else {
        (IconName::TriangleAlert, palette.status_warning)
    };
    for (err_idx, err) in props.errors.iter().enumerate() {
        card = card.child(render_selectable_tool_notice_line(
            format!("runbook-err-{}-{err_idx}", props.call_id),
            err_icon,
            err_color,
            err.clone(),
            palette,
        ));
    }

    // 4. Unified single-row footer (`QjDDd`): left frameless `导出 .txt` / `<filename>.txt`, right `详情 >`
    let footer_file_key = SharedString::from("footer-file");
    let footer_file_fh = if deprecated {
        None
    } else {
        get_kbd_focus(footer_file_key.as_ref(), cx)
    };

    let left_footer: Option<gpui_kit::AnyElement> = if deprecated {
        let reason_text = props
            .deprecated_reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("该清单已废弃");
        Some(
            div()
                .id(SharedString::from(format!(
                    "runbook-deprecated-reason-{}",
                    props.call_id
                )))
                .test_support()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .text_color(palette.text_secondary)
                .child(
                    Icon::new(IconName::Archive)
                        .size(icon::SM)
                        .text_color(palette.text_secondary),
                )
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .min_w_0()
                        .truncate()
                        .overflow_hidden()
                        .child(cjk_inline_label(reason_text.replace(['\r', '\n'], " "))),
                )
                .into_any_element(),
        )
    } else if props.export_mode {
        None
    } else if props.status != SpecialStatus::Error
        && let Some(deliv) = props.delivery
        && !deliv.file.trim().is_empty()
    {
        if kbd_active
            && footer_file_fh
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window))
        {
            active_kbd_spec = Some(
                KbdDynamicSpec::row(footer_file_key.clone())
                    .with_radius(4.0)
                    .with_tone(KbdTone::Accent),
            );
        }
        let eid = props.entry_id.to_owned();
        let cid = props.call_id.to_owned();
        let open_fn = Rc::clone(&callbacks.on_open_runbook);
        let open_key_fn = Rc::clone(&callbacks.on_open_runbook);
        let eid_k = eid.clone();
        let cid_k = cid.clone();
        let st_c = kbd_state.clone();
        let st_k = kbd_state.clone();
        let file_label = if deliv.name.trim().is_empty() {
            deliv
                .file
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(deliv.file.as_str())
                .to_owned()
        } else {
            deliv.name.clone()
        };
        let open_btn_id = SharedString::from(format!("runbook-open-file-btn-{}", props.call_id));
        let mut btn = apply_scale(div(), scale::CAPTION)
            .id(open_btn_id.clone())
            .test_support()
            .a11y_button(open_btn_id, format!("打开 {file_label}"))
            .h(height::INLINE)
            .min_w_0()
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(space::TIGHT)
            .text_color(palette.accent_ink)
            .hover(|s| s.text_color(palette.accent_hover))
            .on_click(move |_, w, cx| {
                if let Some(ref st) = st_c {
                    st.update(cx, |s, _| s.kbd_active = false);
                }
                (open_fn)(eid.clone(), cid.clone(), w, cx);
            })
            .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.modifiers == Modifiers::default()
                    && !ev.is_held
                    && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                {
                    cx.stop_propagation();
                    if let Some(ref st) = st_k {
                        st.update(cx, |s, _| s.kbd_active = true);
                    }
                    (open_key_fn)(eid_k.clone(), cid_k.clone(), w, cx);
                }
            });
        if let Some(ref fh) = footer_file_fh {
            btn = btn.track_focus(fh).tab_index(0);
        }
        if let Some(ref tr) = kbd_tracker {
            let tr_f = tr.clone();
            let k_f = footer_file_key.clone();
            btn = btn.on_prepaint(move |b, _, _| tr_f.set(k_f.clone(), b));
        }
        let file_btn = btn
            .child(
                Icon::new(IconName::FileText)
                    .size(px(14.0))
                    .text_color(palette.text_secondary),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .overflow_hidden()
                    .child(cjk_inline_label(file_label.replace(['\r', '\n'], " "))),
            )
            .child(
                Icon::new(IconName::ExternalLink)
                    .size(px(12.0))
                    .text_color(palette.accent_ink),
            );
        Some(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(file_btn)
                .into_any_element(),
        )
    } else if props.status == SpecialStatus::Success {
        if kbd_active
            && footer_file_fh
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window))
        {
            active_kbd_spec = Some(
                KbdDynamicSpec::row(footer_file_key.clone())
                    .with_radius(4.0)
                    .with_tone(KbdTone::Accent),
            );
        }
        let eid = props.entry_id.to_owned();
        let cid = props.call_id.to_owned();
        let export_fn = Rc::clone(&callbacks.on_export_runbook);
        let export_key_fn = Rc::clone(&callbacks.on_export_runbook);
        let eid_k = eid.clone();
        let cid_k = cid.clone();
        let st_c = kbd_state.clone();
        let st_k = kbd_state.clone();
        let export_btn_id =
            SharedString::from(format!("runbook-export-file-btn-{}", props.call_id));
        let mut btn = apply_scale(div(), scale::CAPTION)
            .id(export_btn_id.clone())
            .test_support()
            .a11y_button(export_btn_id, "导出 .txt")
            .h(height::INLINE)
            .flex()
            .items_center()
            .gap(space::TIGHT)
            .text_color(palette.accent_ink)
            .hover(|s| s.text_color(palette.accent_hover))
            .on_click(move |_, w, cx| {
                if let Some(ref st) = st_c {
                    st.update(cx, |s, _| s.kbd_active = false);
                }
                (export_fn)(eid.clone(), cid.clone(), w, cx);
            })
            .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.modifiers == Modifiers::default()
                    && !ev.is_held
                    && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                {
                    cx.stop_propagation();
                    if let Some(ref st) = st_k {
                        st.update(cx, |s, _| s.kbd_active = true);
                    }
                    (export_key_fn)(eid_k.clone(), cid_k.clone(), w, cx);
                }
            });
        if let Some(ref fh) = footer_file_fh {
            btn = btn.track_focus(fh).tab_index(0);
        }
        if let Some(ref tr) = kbd_tracker {
            let tr_f = tr.clone();
            let k_f = footer_file_key.clone();
            btn = btn.on_prepaint(move |b, _, _| tr_f.set(k_f.clone(), b));
        }
        let export_btn = btn
            .child(
                Icon::new(IconName::FileText)
                    .size(px(14.0))
                    .text_color(palette.text_secondary),
            )
            .child(cjk_inline_label("导出 .txt"))
            .child(
                Icon::new(IconName::ExternalLink)
                    .size(px(12.0))
                    .text_color(palette.accent_ink),
            );
        Some(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(export_btn)
                .into_any_element(),
        )
    } else {
        None
    };

    let footer_details_key = SharedString::from("footer-details");
    let footer_details_fh = get_kbd_focus(footer_details_key.as_ref(), cx);
    if kbd_active
        && footer_details_fh
            .as_ref()
            .is_some_and(|fh| fh.is_focused(window))
    {
        active_kbd_spec = Some(KbdDynamicSpec::row(footer_details_key.clone()).with_radius(4.0));
    }
    let details_kbd = footer_details_fh.zip(kbd_tracker.clone()).map(|(fh, tr)| {
        let st_c = kbd_state.clone();
        let st_k = kbd_state.clone();
        DetailsToggleKbd {
            focus: fh,
            tracker: tr,
            bounds_key: footer_details_key,
            on_kbd_activate: Rc::new(move |w, cx| {
                if let Some(ref st) = st_k {
                    st.update(cx, |s, _| s.kbd_active = true);
                    w.refresh();
                }
            }),
            on_mouse_click: Rc::new(move |w, cx| {
                if let Some(ref st) = st_c {
                    st.update(cx, |s, _| s.kbd_active = false);
                    w.refresh();
                }
            }),
        }
    });

    if let Some(details_section) = render_special_details_section_with_kbd(
        SharedString::from(format!("runbook-detail-toggle-{}", props.call_id)),
        "命令清单详情",
        props.details_expanded,
        None,
        props.fields,
        &[],
        false,
        SharedString::from(format!("runbook-raw-{}", props.call_id)),
        props.raw,
        left_footer,
        details_kbd,
        mono_family,
        palette,
        is_copied_fn,
        callbacks.on_toggle_details,
        on_mark_copied,
        window,
        cx,
    ) {
        card = card.child(details_section);
    }

    if let (Some(st), Some(tracker)) = (kbd_state, kbd_tracker) {
        if let (Some(scroll), Some(spec)) = (props.scroll_handle, active_kbd_spec.as_ref()) {
            let key = spec.key.clone();
            let should_scroll = st.update(cx, |s, _| {
                if s.last_scrolled_key.as_ref() != Some(&key) {
                    s.last_scrolled_key = Some(key.clone());
                    true
                } else {
                    false
                }
            });
            if should_scroll {
                scroll_dynamic_target_into_view(scroll.clone(), &tracker, key, 24.0, window);
            }
        } else if active_kbd_spec.is_none() {
            st.update(cx, |s, _| s.last_scrolled_key = None);
        }
        card = card.child(render_gliding_dynamic_indicator(
            format!("runbook-{}", props.call_id),
            props.kbd_focus_style,
            active_kbd_spec,
            tracker,
            palette,
            window,
            cx,
        ));
    }

    card.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_step_execution_block<V: 'static>(
    call_id: &str,
    step_index: usize,
    exec: Option<&RunbookExecutionDto>,
    static_blocked_reason: Option<&str>,
    expanded: bool,
    export_mode: bool,
    deprecated: bool,
    running_light_allowed: bool,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle_output: ToggleRunbookOutputFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    toggle_kbd: Option<DetailsToggleKbd>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let status = exec.map(|e| e.status.as_str()).unwrap_or("blocked");
    let is_running = status == "running";
    let is_blocked = status == "blocked";

    let (status_icon, icon_color, collapsed_title, expanded_title, right_meta) = match status {
        "running" => (
            IconName::LoaderCircle,
            palette.text_primary,
            "运行中".to_owned(),
            "运行中".to_owned(),
            exec.map(|e| format_duration_short(e.duration_ms, &e.started_at, true))
                .unwrap_or_else(|| "0.1s".to_owned()),
        ),
        "succeeded" => (
            IconName::CircleCheck,
            palette.status_success,
            "已完成".to_owned(),
            "已完成".to_owned(),
            exec.map(|e| format_duration_short(e.duration_ms, &e.started_at, false))
                .unwrap_or_default(),
        ),
        "blocked" => (
            IconName::ShieldAlert,
            palette.status_danger,
            "未通过安全审查".to_owned(),
            "未通过安全审查".to_owned(),
            "已拦截".to_owned(),
        ),
        "timed_out" => (
            IconName::CircleX,
            palette.status_danger,
            "执行超时".to_owned(),
            "执行超时".to_owned(),
            exec.map(|e| format_duration_short(e.duration_ms, &e.started_at, false))
                .unwrap_or_default(),
        ),
        "cancelled" => (
            IconName::CircleX,
            palette.status_danger,
            "已中止".to_owned(),
            "已中止".to_owned(),
            exec.map(|e| format_duration_short(e.duration_ms, &e.started_at, false))
                .unwrap_or_default(),
        ),
        _ => {
            let code_suffix = exec
                .and_then(|e| e.exit_code)
                .map(|c| format!(" · 退出码 {c}"))
                .unwrap_or_default();
            (
                IconName::CircleX,
                palette.status_danger,
                format!("执行失败{code_suffix}"),
                "执行失败".to_owned(),
                exec.map(|e| format_duration_short(e.duration_ms, &e.started_at, false))
                    .unwrap_or_default(),
            )
        }
    };

    let icon_color = if deprecated {
        palette.text_secondary
    } else {
        icon_color
    };
    let step_title_color = palette.text_secondary;
    let step_chev_color = palette.text_secondary;

    let toggle_id =
        SharedString::from(format!("runbook-step-output-toggle-{call_id}-{step_index}"));
    let cid_toggle = call_id.to_owned();
    let toggle_cb_hdr = Rc::clone(&on_toggle_output);

    // Header row stays visually invariant (`24px` height, `14px` icon, `12px` caption) across collapse/expand.
    let build_details_body = |interactive: bool, window: &mut Window, cx: &mut Context<V>| {
        let mut body_col = div().w_full().flex().flex_col().gap(space::INLINE);

        // Scalar key-value fields (56px fixed key column); omit completely while running non-blocked
        let time_display = exec
            .map(|e| {
                let t = if e.finished_at.is_empty() {
                    &e.started_at
                } else {
                    &e.finished_at
                };
                format_local_time(t)
            })
            .unwrap_or_else(|| "—".to_owned());

        if is_blocked {
            body_col = body_col.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::TIGHT)
                    .child(scalar_row(
                        "状态",
                        "已拦截（未执行）".to_owned(),
                        if deprecated {
                            palette.text_secondary
                        } else {
                            palette.status_danger
                        },
                        palette,
                    ))
                    .child(scalar_row(
                        "时间",
                        time_display,
                        palette.text_secondary,
                        palette,
                    )),
            );
        } else if !is_running {
            let mut fields_col = div().w_full().flex().flex_col().gap(space::TIGHT);
            if let Some(code) = exec.and_then(|e| e.exit_code) {
                let code_color = if deprecated {
                    palette.text_secondary
                } else if status == "succeeded" {
                    palette.text_primary
                } else {
                    palette.status_danger
                };
                fields_col =
                    fields_col.child(scalar_row("退出码", code.to_string(), code_color, palette));
            }
            fields_col = fields_col.child(scalar_row(
                "时间",
                time_display,
                palette.text_secondary,
                palette,
            ));
            body_col = body_col.child(fields_col);
        }

        // Error / blocked reason / status note line
        let reason_text = exec
            .and_then(|e| e.error_summary.as_deref())
            .or(static_blocked_reason)
            .filter(|s| !s.is_empty());
        if let Some(reason) = reason_text {
            let alert_icon = if is_blocked {
                IconName::ShieldAlert
            } else {
                IconName::CircleX
            };
            let alert_color = if deprecated {
                palette.text_muted
            } else {
                palette.status_danger
            };
            body_col = body_col.child(
                div()
                    .id(SharedString::from(format!(
                        "runbook-step-reason-box-{call_id}-{step_index}"
                    )))
                    .test_support()
                    .w_full()
                    .child(render_selectable_tool_notice_line(
                        format!("runbook-step-reason-{call_id}-{step_index}"),
                        alert_icon,
                        alert_color,
                        reason.to_owned(),
                        palette,
                    )),
            );
        }
        if let Some(note) = exec
            .and_then(|e| e.status_note.as_deref())
            .filter(|s| !s.is_empty())
        {
            body_col = body_col.child(render_selectable_tool_notice_line(
                format!("runbook-step-note-{call_id}-{step_index}"),
                IconName::Info,
                palette.text_secondary,
                note.to_owned(),
                palette,
            ));
        }

        // Raw output block (never rendered for blocked steps since command was not spawned).
        // Frameless inside the 2px left guide rail to avoid 3rd-layer rounded box nesting.
        if !is_blocked
            && let Some(output) = exec.map(|e| e.output.as_str()).filter(|s| !s.is_empty())
        {
            if export_mode || !interactive {
                body_col = body_col.child(
                    apply_scale(div(), scale::CAPTION)
                        .w_full()
                        .min_w_0()
                        .py(space::MICRO)
                        .font_family(mono_family.clone())
                        .text_color(palette.text_secondary)
                        .child(SharedString::from(output.to_owned())),
                );
            } else {
                let out_copy_id =
                    SharedString::from(format!("runbook-step-out-copy-{call_id}-{step_index}"));
                let out_copied = is_copied_fn(out_copy_id.as_ref());
                let out_copy_btn_id = SharedString::from(format!("{out_copy_id}-copy-btn"));
                let out_text_sel_id = SharedString::from(format!("{out_copy_id}-selectable-text"));
                let out_for_copy = output.to_owned();
                let cid_for_cb = out_copy_id.clone();
                let mark_cb = on_mark_copied.clone();
                body_col = body_col.child(
                    div()
                        .id(out_copy_id)
                        .relative()
                        .w_full()
                        .min_w_0()
                        .min_h(height::COMPACT)
                        .pr(px(36.0))
                        .py(space::MICRO)
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .w_full()
                                .min_w_0()
                                .cursor_text()
                                .font_family(mono_family.clone())
                                .text_color(palette.text_secondary)
                                .child(selectable_tool_text(
                                    out_text_sel_id,
                                    output.to_owned(),
                                    palette,
                                )),
                        )
                        .child(
                            div()
                                .id(out_copy_btn_id.clone())
                                .test_support()
                                .a11y_button(out_copy_btn_id.clone(), "复制命令输出")
                                .absolute()
                                .top_0()
                                .right_0()
                                .w(height::COMPACT)
                                .h(height::COMPACT)
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(palette.bg_item_hover))
                                .on_click(cx.listener(move |view, _, w, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        out_for_copy.clone(),
                                    ));
                                    mark_cb(view, cid_for_cb.clone(), w, cx);
                                }))
                                .child(motion::animated_copy_icon(
                                    out_copy_btn_id,
                                    out_copied,
                                    icon::SM,
                                    if out_copied {
                                        palette.status_success
                                    } else {
                                        palette.text_secondary
                                    },
                                    window,
                                    cx,
                                )),
                        ),
                );
            }
        } else if !is_blocked && is_running {
            body_col = body_col.child(
                apply_scale(div(), scale::CAPTION)
                    .w_full()
                    .min_w_0()
                    .py(space::MICRO)
                    .font_family(mono_family.clone())
                    .text_color(palette.text_secondary)
                    .child("等待终端输出…"),
            );
        }

        // Context sync hint line: ONLY when an actual execution/attempt record was written (`exec.is_some()`).
        if !is_running && exec.is_some() {
            let hint = if is_blocked {
                "拦截结果已写入下次对话上下文（不触发模型调用）。"
            } else {
                "结果已写入下次对话上下文（不触发模型调用）。"
            };
            body_col = body_col.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::Info)
                            .size(px(14.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label(hint)),
                    ),
            );
        }

        body_col.into_any_element()
    };

    let collapsible_body = if export_mode {
        expanded.then(|| build_details_body(false, window, cx))
    } else {
        motion::animated_collapse_with_exit(
            format!("runbook-step-body-{call_id}-{step_index}"),
            expanded,
            window,
            cx,
            |interactive, w, cx| build_details_body(interactive, w, cx),
        )
    };

    let show_rail = collapsible_body.is_some();
    let icon_size = px(14.0);
    let left_icon_el = if is_running && !export_mode {
        motion::animated_spinner(
            format!("rb-step-spin-{call_id}-{step_index}"),
            icon_size,
            icon_color,
            running_light_allowed,
            window,
            cx,
        )
    } else {
        Icon::new(status_icon)
            .size(icon_size)
            .text_color(icon_color)
            .into_any_element()
    };

    let header_title = if show_rail {
        expanded_title
    } else {
        collapsed_title
    };
    // Under DirectWrite 12/16 (`scale::CAPTION`), ASCII digits sit ~1px lower than CJK ideographs
    // relative to 14px Lucide icons; 2px (`space::MICRO`) on ASCII and 1px on CJK align both to icon center.
    let meta_pb = if right_meta.is_ascii() {
        space::MICRO
    } else {
        px(1.0)
    };
    let mut header_right = div()
        .flex()
        .items_center()
        .gap(space::INLINE)
        .flex_shrink_0()
        .child(
            apply_scale(div(), scale::CAPTION)
                .pb(meta_pb)
                .text_color(palette.text_muted)
                .child(SharedString::from(right_meta)),
        );
    if !export_mode {
        header_right = header_right.child(motion::animated_chevron(
            format!("rb-step-chev-{call_id}-{step_index}"),
            expanded,
            false,
            px(14.0),
            step_chev_color,
            window,
            cx,
        ));
    }

    let mut header_row = div()
        .id(toggle_id.clone())
        .test_support()
        .w_full()
        .h(height::INLINE)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::INLINE);
    if !export_mode {
        header_row = header_row.a11y_toggle_button(toggle_id, header_title.clone(), expanded);
        if let Some(kbd) = toggle_kbd {
            let tr = kbd.tracker;
            let key = kbd.bounds_key;
            let on_kbd = kbd.on_kbd_activate;
            let on_mouse = kbd.on_mouse_click;
            let cid_k = cid_toggle.clone();
            let toggle_cb_k = Rc::clone(&toggle_cb_hdr);
            header_row = header_row
                .track_focus(&kbd.focus)
                .tab_index(0)
                .on_prepaint(move |b, _, _| tr.set(key.clone(), b))
                .on_click(move |_, w, cx| {
                    (on_mouse)(w, cx);
                    (toggle_cb_hdr)(cid_toggle.clone(), step_index, !expanded, w, cx);
                })
                .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                    if ev.keystroke.modifiers == Modifiers::default()
                        && !ev.is_held
                        && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        (on_kbd)(w, cx);
                        (toggle_cb_k)(cid_k.clone(), step_index, !expanded, w, cx);
                    }
                });
        } else {
            header_row = header_row.on_click(move |_, w, cx| {
                (toggle_cb_hdr)(cid_toggle.clone(), step_index, !expanded, w, cx)
            });
        }
    }

    if !show_rail {
        return header_row
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .min_w_0()
                    .child(left_icon_el)
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .pb(px(1.0))
                            .truncate()
                            .text_color(step_title_color)
                            .child(SharedString::from(header_title)),
                    ),
            )
            .child(header_right)
            .into_any_element();
    }

    let mut right_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(space::INLINE)
        .child(
            header_row
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .pb(px(1.0))
                        .truncate()
                        .text_color(step_title_color)
                        .child(SharedString::from(header_title)),
                )
                .child(header_right),
        );
    if let Some(body) = collapsible_body {
        right_col = right_col.child(body);
    }

    div()
        .w_full()
        .flex()
        .items_stretch()
        .gap(space::INLINE)
        .child(
            div()
                .w(px(14.0))
                .flex_shrink_0()
                .pt(px(5.0))
                .pb(px(2.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(space::TIGHT)
                .child(left_icon_el)
                .child(
                    div()
                        .w(px(2.0))
                        .flex_1()
                        .rounded(radius::FULL)
                        .bg(palette.border_subtle),
                ),
        )
        .child(right_col)
        .into_any_element()
}

fn scalar_row(
    key: &'static str,
    val: String,
    val_color: Hsla,
    palette: &DesktopPalette,
) -> gpui_kit::Div {
    div()
        .w_full()
        .min_h(px(20.0))
        .flex()
        .items_center()
        .gap(space::COMPONENT)
        .child(
            apply_scale(div(), scale::CAPTION)
                .w(px(56.0))
                .flex_shrink_0()
                .text_color(palette.text_secondary)
                .child(SharedString::from(key)),
        )
        .child(
            apply_scale(div(), scale::CAPTION_MEDIUM)
                .font_features(motion::tabular_nums_features())
                .text_color(val_color)
                .child(SharedString::from(val)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_arc_points_subdivide_corners_and_wrap() {
        let (x, y, w, h, r) = (0.5_f32, 0.5_f32, 700.0_f32, 43.0_f32, 3.5_f32);
        let top_len = w - 2.0 * r;
        let side_len = h - 2.0 * r;
        let arc_len = FRAC_PI_2 * r;
        let total = 2.0 * top_len + 2.0 * side_len + 4.0 * arc_len;

        // Span across the top-right corner.
        let pts = collect_rounded_rect_arc_points(
            x,
            y,
            w,
            h,
            r,
            top_len - 10.0,
            top_len + arc_len + 10.0,
        );
        assert!(
            pts.len() >= 10,
            "corner must be subdivided smoothly: {pts:?}"
        );
        let cx = x + w - r;
        let cy = y + r;
        let corner_pts: Vec<_> = pts
            .iter()
            .filter(|&&(px, py)| px >= cx && py <= cy)
            .collect();
        assert!(
            corner_pts.len() >= 7,
            "expected dense corner points, got {corner_pts:?}"
        );
        for &&(px, py) in &corner_pts {
            let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            assert!(
                (dist - r).abs() < 0.01,
                "point ({px}, {py}) deviates from corner radius {r}: {dist}"
            );
        }

        // Span wrapping past `total` across the top-left corner.
        let wrap_pts =
            collect_rounded_rect_arc_points(x, y, w, h, r, total - arc_len - 8.0, total + 12.0);
        assert!(
            wrap_pts.len() >= 10,
            "wrapped corner must stay subdivided: {wrap_pts:?}"
        );
        let tl_cx = x + r;
        let tl_cy = y + r;
        assert!(
            wrap_pts.iter().any(|&(px, py)| px < tl_cx
                && py < tl_cy
                && (((px - tl_cx).powi(2) + (py - tl_cy).powi(2)).sqrt() - r).abs() < 0.01),
            "wrapped slice missed top-left corner arc: {wrap_pts:?}"
        );
    }
}

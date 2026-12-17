use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, ListOffset, ListState,
    MouseDownEvent, Pixels, Point, ScrollDelta, ScrollEvent, ScrollHandle, SharedString, Size,
    Window, div, point, px,
};
use gpui_kit::base::ScrollbarHandle;
use gpui_kit::base::input::{EditorScrollbarContext, EditorScrollbarRenderer};

/// Virtual coordinate origin used for relative-delta spring integration on variable-height
/// virtualized lists (`ListState`), keeping spring state strictly away from the `0.0` clamp
/// regardless of scroll direction or lazy above-viewport item measurement.
const RELATIVE_ORIGIN: f64 = 1_000_000_000.0;

/// Returns the display's native frame interval in seconds (clamped to `[4ms, 16.67ms]`,
/// i.e. 60Hz–250Hz) with an `8ms` (125Hz) fallback when the platform does not report one.
pub(crate) fn frame_dt0_secs(window: &Window, cx: &App) -> f64 {
    window
        .refresh_interval(cx)
        .map(|d| d.as_secs_f64().clamp(0.004, 1.0 / 60.0))
        .unwrap_or(0.008)
}

/// Detects high-resolution / free-spin mouse wheels (e.g. Logitech SmartShift, Bluetooth smooth
/// wheels) that emit sub-notch `ScrollDelta::Lines` pulses (`|lines| < 1.25`) at high cadence.
pub(crate) fn is_high_res_line_pulse(lines_y: f32, wheel_dt_secs: f64) -> bool {
    let abs_lines = lines_y.abs();
    abs_lines > 1e-6 && abs_lines < 1.25 && wheel_dt_secs < 0.06
}

/// Unit-agnostic critically damped spring with bounded rapid-flick wheel acceleration,
/// high-resolution wheel adaptation, and instant direction reversal.
///
/// Shared across Desktop (`ScrollHandle` & `ListState`, in pixels) and built-in TUI (in visual rows).
#[derive(Debug, Clone)]
pub struct SmoothScrollPhysics {
    pub active: bool,
    pub current: f64,
    pub target: f64,
    pub velocity: f64,
    pub last_tick: Instant,
    pub last_wheel_at: Option<Instant>,
    pub last_wheel_dir: i8,
    pub wheel_streak: f64,
    pub just_stepped: bool,
    /// Simulated frame-0 lead time already integrated during the input event; prevents both
    /// double-stepping on fast prepaints and frame-1 freezes when frames exceed `dt0`.
    pre_stepped_dt: f64,
    /// Active angular frequency (`SPRING_OMEGA` for discrete clicks, `HIGH_RES_OMEGA` for smooth wheels).
    omega: f64,
}

impl SmoothScrollPhysics {
    /// Critically damped spring angular frequency (`omega = 22.0`, zero overshoot).
    pub const SPRING_OMEGA: f64 = 22.0;
    /// Tighter tracking angular frequency for high-resolution free-spin mouse wheels.
    pub const HIGH_RES_OMEGA: f64 = 36.0;
    /// Rapid same-direction burst window (`160ms`).
    pub const BURST_WINDOW_SECS: f64 = 0.16;
    /// Incremental acceleration per consecutive rapid wheel notch (`1.0x -> 3.2x`).
    pub const ACCEL_STEP: f64 = 0.28;
    /// Maximum bounded acceleration multiplier for rapid wheel flicks.
    pub const MAX_ACCEL_GAIN: f64 = 3.2;
    /// Reading-speed velocity deadzone (`|vy| <= 1400 px/s` applies `0px` blur so single
    /// notches and calm browsing stay razor-sharp with zero GPU post-pass).
    pub const BLUR_DEADZONE_PX_S: f32 = 1400.0;
    /// Velocity ramp span above deadzone reaching `MAX_DIRECTIONAL_BLUR_Y_PX` (at `4800 px/s`).
    pub const BLUR_RAMP_SPAN_PX_S: f32 = 3400.0;
    /// Maximum pure vertical directional motion blur radius (`<= 0.85px`, quadratic onset).
    pub const MAX_DIRECTIONAL_BLUR_Y_PX: f32 = 0.85;
    /// Initial velocity ratio `k` in `v0 = k * omega * dist`.
    /// Setting `k >= 0.5` ensures peak velocity occurs at `t = 0` (pure ease-out with zero ramp-up
    /// lag) while `k <= 1.0` guarantees strict monotonicity and zero overshoot.
    const INITIAL_VELOCITY_RATIO: f64 = 0.62;
    const ANIMATE_TO_VELOCITY_RATIO: f64 = 0.65;

    pub fn new() -> Self {
        Self {
            active: false,
            current: 0.0,
            target: 0.0,
            velocity: 0.0,
            last_tick: Instant::now(),
            last_wheel_at: None,
            last_wheel_dir: 0,
            wheel_streak: 0.0,
            just_stepped: false,
            pre_stepped_dt: 0.0,
            omega: Self::SPRING_OMEGA,
        }
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.velocity = 0.0;
        self.wheel_streak = 0.0;
        self.last_wheel_dir = 0;
        self.last_wheel_at = None;
        self.just_stepped = false;
        self.pre_stepped_dt = 0.0;
        self.omega = Self::SPRING_OMEGA;
    }

    #[inline]
    fn step_spring(cur: f64, target: f64, vel: f64, omega: f64, dt: f64) -> (f64, f64) {
        let x0 = cur - target;
        let e = (-omega * dt).exp();
        let a = vel + omega * x0;
        let next = target + (x0 + a * dt) * e;
        let next_v = (vel - a * omega * dt) * e;
        (next, next_v)
    }

    /// Integrates one discrete mouse-wheel notch into the critically damped spring target.
    ///
    /// - Single notches stay 1:1 precise (`accel = 1.0`).
    /// - Rapid same-direction flicks (`dt < 0.22s`) smoothly accelerate up to `2.6x`.
    /// - Reversing direction immediately cancels prior momentum with zero lag.
    /// - Velocity is clamped to `[0, omega * |dist|]` so the spring settles with zero overshoot.
    pub fn on_wheel_delta_at(
        &mut self,
        now: Instant,
        delta: f64,
        current_pos: f64,
        max_pos: f64,
        max_lead: f64,
        eps: f64,
    ) -> f64 {
        self.on_wheel_delta_configured_at(
            now,
            delta,
            current_pos,
            max_pos,
            max_lead,
            eps,
            0.008,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_wheel_delta_configured_at(
        &mut self,
        now: Instant,
        delta: f64,
        current_pos: f64,
        max_pos: f64,
        max_lead: f64,
        eps: f64,
        dt0: f64,
        high_res_wheel: bool,
    ) -> f64 {
        let max_pos = max_pos.max(0.0);
        let dir = if delta > 0.0 { 1i8 } else { -1i8 };
        let cur = if self.active {
            self.current.clamp(0.0, max_pos)
        } else {
            current_pos.clamp(0.0, max_pos)
        };
        let reversing = (self.active && (self.target - cur) * delta < -1e-6)
            || (self.last_wheel_dir != 0 && self.last_wheel_dir != dir);
        let was_active = self.active && !reversing;
        if reversing {
            self.velocity = 0.0;
            self.wheel_streak = 0.0;
        }

        let wheel_dt = self
            .last_wheel_at
            .map_or(1.0, |t| now.saturating_duration_since(t).as_secs_f64());
        if high_res_wheel {
            self.wheel_streak = 1.0;
            self.omega = Self::HIGH_RES_OMEGA;
        } else {
            if !reversing && self.last_wheel_dir == dir && wheel_dt <= Self::BURST_WINDOW_SECS {
                self.wheel_streak = (self.wheel_streak + 1.0).min(12.0);
            } else {
                self.wheel_streak = 1.0;
            }
            self.omega = Self::SPRING_OMEGA;
        }
        self.last_wheel_at = Some(now);
        self.last_wheel_dir = dir;

        let accel = if high_res_wheel || self.wheel_streak <= 1.05 {
            1.0
        } else {
            (1.0 + Self::ACCEL_STEP * (self.wheel_streak - 1.0)).min(Self::MAX_ACCEL_GAIN)
        };

        let base_target = if was_active {
            self.target.clamp(0.0, max_pos)
        } else {
            cur
        };
        let target = (base_target + delta * accel)
            .clamp((cur - max_lead).max(0.0), (cur + max_lead).min(max_pos))
            .clamp(0.0, max_pos);

        let dist = target - cur;
        if dist.abs() <= eps {
            self.active = false;
            self.current = target;
            self.target = target;
            self.velocity = 0.0;
            self.just_stepped = false;
            self.pre_stepped_dt = 0.0;
            return target;
        }

        let omega = self.omega;
        let max_v = omega * dist.abs();
        if !was_active {
            self.velocity = dist * omega * Self::INITIAL_VELOCITY_RATIO;
        } else if dist > 0.0 {
            self.velocity = self.velocity.clamp(dist * omega * 0.35, max_v);
        } else {
            self.velocity = self.velocity.clamp(-max_v, dist * omega * 0.35);
        }

        self.active = true;
        self.target = target;
        if !was_active {
            let dt0 = dt0.clamp(0.003, 1.0 / 60.0);
            self.last_tick = now;
            let (raw_next, next_v) = Self::step_spring(cur, target, self.velocity, omega, dt0);
            let next = raw_next.clamp(0.0, max_pos);
            self.current = next;
            self.velocity = next_v;
            self.just_stepped = true;
            self.pre_stepped_dt = dt0;
            next
        } else {
            self.current = cur;
            self.just_stepped = false;
            self.pre_stepped_dt = 0.0;
            cur
        }
    }

    /// Advances the critically damped spring by one display vsync interval.
    /// Returns `Some((next_pos, request_another_frame))` when active.
    pub fn advance_frame_at(
        &mut self,
        now: Instant,
        max_pos: f64,
        eps: f64,
        vel_eps: f64,
    ) -> Option<(f64, bool)> {
        if !self.active {
            return None;
        }
        let max_pos = max_pos.max(0.0);
        self.target = self.target.clamp(0.0, max_pos);
        self.current = self.current.clamp(0.0, max_pos);
        let raw_elapsed = now.saturating_duration_since(self.last_tick).as_secs_f64();
        if self.just_stepped {
            self.just_stepped = false;
            let pre = self.pre_stepped_dt;
            self.pre_stepped_dt = 0.0;
            self.last_tick = now;
            // If prepaint arrives within the pre-stepped frame-0 interval, keep the immediate
            // frame-0 displacement without double-stepping; if a frame ran late (> dt0), advance
            // the excess elapsed time immediately so there is never a frame-1 freeze.
            let remainder = raw_elapsed - pre;
            if remainder < 0.001 {
                return Some((self.current, true));
            }
            return self.integrate_step(remainder.clamp(0.001, 0.05), max_pos, eps, vel_eps);
        }
        let dt = raw_elapsed.clamp(0.001, 0.05);
        self.last_tick = now;
        self.integrate_step(dt, max_pos, eps, vel_eps)
    }

    fn integrate_step(
        &mut self,
        dt: f64,
        max_pos: f64,
        eps: f64,
        vel_eps: f64,
    ) -> Option<(f64, bool)> {
        let (raw_next, next_v) =
            Self::step_spring(self.current, self.target, self.velocity, self.omega, dt);
        let next = raw_next.clamp(0.0, max_pos);
        let hit_edge =
            (next <= 0.0 && self.target <= 0.0) || (next >= max_pos && self.target >= max_pos);

        if hit_edge || ((self.target - next).abs() <= eps && next_v.abs() <= vel_eps) {
            let target = self.target;
            self.current = target;
            self.velocity = 0.0;
            self.active = false;
            self.pre_stepped_dt = 0.0;
            Some((target, false))
        } else {
            self.current = next;
            self.velocity = next_v;
            Some((next, true))
        }
    }

    /// Launches a critically damped spring directly toward `target_pos` (e.g. click "scroll to bottom")
    /// with zero overshoot and instant cancellation if the user scrolls mid-flight.
    pub fn animate_to_at(
        &mut self,
        now: Instant,
        current_pos: f64,
        target_pos: f64,
        max_pos: f64,
        eps: f64,
    ) -> Option<f64> {
        self.animate_to_configured_at(now, current_pos, target_pos, max_pos, eps, 0.008)
    }

    pub fn animate_to_configured_at(
        &mut self,
        now: Instant,
        current_pos: f64,
        target_pos: f64,
        max_pos: f64,
        eps: f64,
        dt0: f64,
    ) -> Option<f64> {
        let max_pos = max_pos.max(0.0);
        let cur = if self.active {
            self.current.clamp(0.0, max_pos)
        } else {
            current_pos.clamp(0.0, max_pos)
        };
        let target = target_pos.clamp(0.0, max_pos);
        let dist = target - cur;
        if dist.abs() <= eps {
            self.cancel();
            self.current = target;
            self.target = target;
            return None;
        }
        self.active = true;
        self.omega = Self::SPRING_OMEGA;
        self.target = target;
        self.velocity = dist * self.omega * Self::ANIMATE_TO_VELOCITY_RATIO;
        self.wheel_streak = 0.0;
        self.last_wheel_dir = if dist > 0.0 { 1 } else { -1 };
        self.last_wheel_at = None;
        self.last_tick = now;
        let dt0 = dt0.clamp(0.003, 1.0 / 60.0);
        let (raw_next, next_v) = Self::step_spring(cur, target, self.velocity, self.omega, dt0);
        let next = raw_next.clamp(0.0, max_pos);
        self.current = next;
        self.velocity = next_v;
        self.just_stepped = true;
        self.pre_stepped_dt = dt0;
        Some(next)
    }

    /// Relative-delta wheel integration for virtualized variable-height lists (`gpui::ListState`):
    /// returns the immediate frame-0 relative displacement (`> 0` scrolls down, `< 0` scrolls up).
    pub fn on_wheel_relative_at(
        &mut self,
        now: Instant,
        delta: f64,
        max_lead: f64,
        eps: f64,
        dt0: f64,
        high_res_wheel: bool,
    ) -> f64 {
        let base = if self.active {
            self.current
        } else {
            self.current = RELATIVE_ORIGIN;
            self.target = RELATIVE_ORIGIN;
            RELATIVE_ORIGIN
        };
        let next = self.on_wheel_delta_configured_at(
            now,
            delta,
            base,
            RELATIVE_ORIGIN * 2.0,
            max_lead,
            eps,
            dt0,
            high_res_wheel,
        );
        next - base
    }

    /// Advances a relative-delta spring by one display vsync interval, returning
    /// `Some((relative_step_px, request_another_frame))`.
    pub fn advance_relative_at(
        &mut self,
        now: Instant,
        eps: f64,
        vel_eps: f64,
    ) -> Option<(f64, bool)> {
        if !self.active {
            return None;
        }
        let prev = self.current;
        let (next, keep) = self.advance_frame_at(now, RELATIVE_ORIGIN * 2.0, eps, vel_eps)?;
        Some((next - prev, keep))
    }

    /// Launches a relative-delta spring animation by `delta` units, returning frame-0 displacement.
    pub fn animate_relative_at(
        &mut self,
        now: Instant,
        delta: f64,
        eps: f64,
        dt0: f64,
    ) -> Option<f64> {
        let base = if self.active {
            self.current
        } else {
            self.current = RELATIVE_ORIGIN;
            self.target = RELATIVE_ORIGIN;
            RELATIVE_ORIGIN
        };
        let next = self.animate_to_configured_at(
            now,
            base,
            base + delta,
            RELATIVE_ORIGIN * 2.0,
            eps,
            dt0,
        )?;
        Some(next - base)
    }

    /// Remaining displacement toward the active spring target (signed).
    pub fn remaining(&self) -> f64 {
        if self.active {
            self.target - self.current
        } else {
            0.0
        }
    }

    /// Velocity-gated pure vertical motion blur radius in logical pixels (`0.0` at rest,
    /// reading speed `|vy| <= 1400 px/s`, or when `reduce_motion` is enabled). Uses a quadratic
    /// ramp (`t^2 * 0.85`) so blur enters imperceptibly during fast flicks and never pops on.
    pub fn directional_blur_y_px(&self, reduce_motion: bool) -> f32 {
        if reduce_motion || !self.active {
            return 0.0;
        }
        let abs_vy = self.velocity.abs() as f32;
        if abs_vy <= Self::BLUR_DEADZONE_PX_S {
            return 0.0;
        }
        let t = ((abs_vy - Self::BLUR_DEADZONE_PX_S) / Self::BLUR_RAMP_SPAN_PX_S).clamp(0.0, 1.0);
        t * t * Self::MAX_DIRECTIONAL_BLUR_Y_PX
    }
}

impl Default for SmoothScrollPhysics {
    fn default() -> Self {
        Self::new()
    }
}

/// Summary passed to optional `on_wheel` listeners on [`SmoothWheelScroll`] / [`SmoothWheelList`].
#[derive(Debug, Clone, Copy)]
pub struct SmoothWheelEvent {
    /// Positive scrolls down toward bottom; negative scrolls up toward top.
    pub delta_down_px: f32,
    pub current_top_px: f32,
    pub target_top_px: f32,
    pub max_scroll_px: f32,
    pub animating: bool,
}

/// Info delivered to `on_settle` when spring inertia reaches rest.
#[derive(Debug, Clone, Copy)]
pub struct SmoothWheelSettle {
    pub settled_top_px: f32,
    pub max_scroll_px: f32,
    /// Last discrete wheel direction (`> 0` = down toward bottom, `< 0` = up toward top).
    pub last_delta_down_px: f32,
}

#[derive(Default)]
struct SmoothWheelControllerState {
    physics: SmoothScrollPhysics,
    last_applied_y: Option<f32>,
    last_line_h: f32,
    last_delta_down_px: f32,
    /// When animating a virtualized `ListState` toward bottom (e.g. "回到底部" pill),
    /// snap `scroll_to_end()` cleanly when the spring settles or reaches the end.
    snap_list_end_on_settle: bool,
}

/// Lightweight handle controlling smooth mouse-wheel inertia for a GPUI scrollable container
/// or virtualized [`gpui::ListState`].
///
/// Hold alongside a [`gpui::ScrollHandle`], [`gpui_kit::base::VirtualListScrollHandle`], or
/// [`gpui::ListState`], and call [`Self::cancel`] before programmatic jumps.
#[derive(Clone, Default)]
pub struct SmoothWheelController(Rc<RefCell<SmoothWheelControllerState>>);

impl SmoothWheelController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let mut st = self.0.borrow_mut();
        st.physics.cancel();
        st.last_applied_y = None;
        st.last_delta_down_px = 0.0;
        st.snap_list_end_on_settle = false;
    }

    pub fn is_active(&self) -> bool {
        self.0.borrow().physics.active
    }

    pub fn directional_blur_y_px(&self, reduce_motion: bool) -> f32 {
        self.0.borrow().physics.directional_blur_y_px(reduce_motion)
    }

    /// Launches an interruptible critically damped spring scroll toward `target_top_px`.
    /// Returns `true` when animating, or `false` when snapped immediately (e.g. `reduce_motion`).
    pub fn animate_to_y<H: ScrollbarHandle>(
        &self,
        handle: &H,
        target_top_px: f32,
        window: &mut Window,
        cx: &App,
    ) -> bool {
        let max_scroll = max_scroll_y(handle);
        let target = target_top_px.clamp(0.0, max_scroll);
        let cur_offset = handle.offset();
        let actual_top = (-f32::from(cur_offset.y)).clamp(0.0, max_scroll);
        let dist = target - actual_top;
        if cx.reduce_motion() || max_scroll <= 0.5 || dist.abs() <= 1.0 {
            self.cancel();
            handle.set_offset(point(cur_offset.x, px(-target)));
            return false;
        }
        let dt0 = frame_dt0_secs(window, cx);
        let mut st = self.0.borrow_mut();
        st.last_line_h = f32::from(window.line_height()).max(24.0);
        st.last_delta_down_px = dist;
        st.snap_list_end_on_settle = false;
        if let Some(next) = st.physics.animate_to_configured_at(
            cx.background_executor().now(),
            f64::from(actual_top),
            f64::from(target),
            f64::from(max_scroll),
            0.5,
            dt0,
        ) {
            let next_f32 = next as f32;
            handle.set_offset(point(cur_offset.x, px(-next_f32)));
            st.last_applied_y = Some(next_f32);
            // `animate_to_y` runs from click/event handlers outside `render`/`prepaint`, where
            // `window.request_animation_frame()` panics on an empty `rendered_entity_stack`.
            // Mark the window dirty so `SmoothWheelScroll::prepaint` drives subsequent frames.
            window.refresh();
            true
        } else {
            st.last_applied_y = None;
            st.last_delta_down_px = 0.0;
            handle.set_offset(point(cur_offset.x, px(-target)));
            false
        }
    }

    /// Launches an interruptible critically damped spring on a virtualized [`ListState`]
    /// gliding cleanly into `scroll_to_end()`.
    ///
    /// When the tail is still unmeasured far below or beyond `2.5 × viewport_height`, snaps to
    /// `scroll_to_end()` directly (or pre-positions onto a measured runway) so ultra-long jumps
    /// never force measuring hundreds of skipped turns.
    pub fn animate_list_to_bottom(
        &self,
        list_state: &ListState,
        window: &mut Window,
        cx: &App,
    ) -> bool {
        let viewport_h = f32::from(list_state.viewport_bounds().size.height).max(240.0);
        let Some(raw_dist) = list_remaining_below_px(list_state) else {
            // Tail item is not even within trailing overdraw yet: snap straight to the end
            // so we avoid measuring hundreds of intermediate offscreen rows.
            self.cancel();
            list_state.scroll_to_end();
            return false;
        };

        if cx.reduce_motion() || raw_dist <= 1.0 {
            self.cancel();
            list_state.scroll_to_end();
            return false;
        }

        // For ultra-long jumps (>2.5 viewports), pre-position to a crisp 1.6-viewport runway
        // before gliding smoothly into `scroll_to_end()`.
        let runway_cap = (viewport_h * 2.5).max(960.0);
        let dist = if raw_dist > runway_cap {
            let runway = (viewport_h * 1.6).max(480.0).min(raw_dist);
            list_state.scroll_by(px(raw_dist - runway));
            runway
        } else {
            raw_dist
        };

        let dt0 = frame_dt0_secs(window, cx);
        let mut st = self.0.borrow_mut();
        st.physics.cancel();
        st.last_line_h = f32::from(window.line_height()).max(24.0);
        st.last_delta_down_px = dist;
        st.last_applied_y = None;
        st.snap_list_end_on_settle = true;
        if let Some(step) = st.physics.animate_relative_at(
            cx.background_executor().now(),
            f64::from(dist),
            0.5,
            dt0,
        ) {
            list_state.scroll_by(px(step as f32));
            window.refresh();
            true
        } else {
            st.snap_list_end_on_settle = false;
            st.last_delta_down_px = 0.0;
            list_state.scroll_to_end();
            false
        }
    }
}

type WheelCallback = Rc<dyn Fn(SmoothWheelEvent, &mut Window, &mut App)>;
type SettleCallback = Rc<dyn Fn(SmoothWheelSettle, &mut Window, &mut App)>;

/// Transparent layout wrapper that upgrades discrete vertical mouse-wheel scrolling
/// (`ScrollDelta::Lines`) on an inner `overflow_y_scroll` element to a critically damped spring
/// with rapid-flick acceleration, while passing precision touchpads (`ScrollDelta::Pixels`),
/// horizontal wheels, nested scroll children, and reduced-motion straight through untouched.
/// Captures a `gpui-kit` `TextareaState` / `EditorState`'s live [`EditorScrollbarContext`]
/// through `set_scrollbar_renderer`, adapting the editor's native scroll range to [`SmoothWheelScroll`]
/// without rendering a visible scrollbar chrome.
#[derive(Clone, Default)]
pub struct EditorSmoothScrollHandle(Rc<RefCell<Option<EditorScrollbarContext>>>);

impl EditorSmoothScrollHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn capture_renderer(&self) -> EditorScrollbarRenderer {
        let slot = self.0.clone();
        Rc::new(move |ctx, _, _| {
            *slot.borrow_mut() = Some(ctx);
            div().into_any_element()
        })
    }
}

impl ScrollbarHandle for EditorSmoothScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0
            .borrow()
            .as_ref()
            .map(ScrollbarHandle::viewport_bounds)
            .unwrap_or_default()
    }

    fn content_size(&self) -> Size<Pixels> {
        self.0
            .borrow()
            .as_ref()
            .map(ScrollbarHandle::content_size)
            .unwrap_or_default()
    }

    fn offset(&self) -> Point<Pixels> {
        self.0
            .borrow()
            .as_ref()
            .map(ScrollbarHandle::offset)
            .unwrap_or_default()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        if let Some(ctx) = self.0.borrow().as_ref() {
            ctx.set_offset(offset);
        }
    }
}

/// Returns a window-keyed `(ScrollHandle, SmoothWheelController)` pair for stateless render helpers
/// that own an `overflow_y_scroll` container.
pub fn keyed_smooth_scroll_pair(
    key: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> (ScrollHandle, SmoothWheelController) {
    let state = window.use_keyed_state(
        SharedString::from(format!("smooth-scroll-pair-{}", key.into())),
        cx,
        |_, _| (ScrollHandle::new(), SmoothWheelController::new()),
    );
    state.read(cx).clone()
}

pub struct SmoothWheelScroll<H: ScrollbarHandle + Clone> {
    handle: H,
    controller: SmoothWheelController,
    child: AnyElement,
    reduce_motion: bool,
    intercept_capture_lines: bool,
    on_wheel: Option<WheelCallback>,
    on_settle: Option<SettleCallback>,
}

/// Wraps an `overflow_y_scroll` child with TUI-parity critically damped wheel inertia & acceleration.
pub fn smooth_wheel_scroll<H: ScrollbarHandle + Clone>(
    handle: &H,
    controller: &SmoothWheelController,
    reduce_motion: bool,
    child: impl IntoElement,
) -> SmoothWheelScroll<H> {
    SmoothWheelScroll {
        handle: handle.clone(),
        controller: controller.clone(),
        child: child.into_any_element(),
        reduce_motion,
        intercept_capture_lines: false,
        on_wheel: None,
        on_settle: None,
    }
}

impl<H: ScrollbarHandle + Clone> SmoothWheelScroll<H> {
    /// Intercepts discrete `ScrollDelta::Lines` during `DispatchPhase::Capture` before a leaf
    /// scrollable child (such as `gpui-kit`'s `Textarea`) consumes and stops propagation in bubble.
    pub fn intercept_capture_lines(mut self, enabled: bool) -> Self {
        self.intercept_capture_lines = enabled;
        self
    }

    pub fn on_wheel(
        mut self,
        cb: impl Fn(SmoothWheelEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_wheel = Some(Rc::new(cb));
        self
    }

    pub fn on_settle(
        mut self,
        cb: impl Fn(SmoothWheelSettle, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_settle = Some(Rc::new(cb));
        self
    }
}

fn max_scroll_y<H: ScrollbarHandle>(handle: &H) -> f32 {
    (f32::from(handle.content_size().height) - f32::from(handle.viewport_bounds().size.height))
        .max(0.0)
}

impl<H: ScrollbarHandle + Clone> IntoElement for SmoothWheelScroll<H> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl<H: ScrollbarHandle + Clone> Element for SmoothWheelScroll<H> {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let max_scroll = max_scroll_y(&self.handle);
        let scale_factor = f64::from(window.scale_factor().max(1.0));
        let pos_eps = (0.5 / scale_factor).clamp(0.2, 0.5);
        let mut settled: Option<SmoothWheelSettle> = None;
        {
            let mut st = self.controller.0.borrow_mut();
            if st.physics.active {
                let actual_top = (-f32::from(self.handle.offset().y)).clamp(0.0, max_scroll);
                let externally_moved = st
                    .last_applied_y
                    .is_some_and(|prev| (actual_top - prev.clamp(0.0, max_scroll)).abs() > 1.5);
                if externally_moved {
                    st.physics.cancel();
                    st.last_applied_y = None;
                    st.last_delta_down_px = 0.0;
                } else if self.reduce_motion || max_scroll <= 0.5 {
                    let target = st.physics.target.clamp(0.0, f64::from(max_scroll)) as f32;
                    let last_delta_down_px = st.last_delta_down_px;
                    st.physics.cancel();
                    st.last_applied_y = None;
                    st.last_delta_down_px = 0.0;
                    let cur = self.handle.offset();
                    self.handle.set_offset(point(cur.x, px(-target)));
                    settled = Some(SmoothWheelSettle {
                        settled_top_px: target,
                        max_scroll_px: max_scroll,
                        last_delta_down_px,
                    });
                } else {
                    let line_h = f64::from(st.last_line_h.max(24.0));
                    let vel_eps = (0.55 * line_h).max(10.0);
                    if let Some((next, request_next)) = st.physics.advance_frame_at(
                        cx.background_executor().now(),
                        f64::from(max_scroll),
                        pos_eps,
                        vel_eps,
                    ) {
                        let next_f32 = next as f32;
                        let cur = self.handle.offset();
                        self.handle.set_offset(point(cur.x, px(-next_f32)));
                        if request_next {
                            st.last_applied_y = Some(next_f32);
                            window.request_animation_frame();
                        } else {
                            let last_delta_down_px = st.last_delta_down_px;
                            st.last_applied_y = None;
                            st.last_delta_down_px = 0.0;
                            settled = Some(SmoothWheelSettle {
                                settled_top_px: next_f32,
                                max_scroll_px: max_scroll,
                                last_delta_down_px,
                            });
                        }
                    }
                }
            }
        }
        if let Some(info) = settled
            && let Some(ref on_settle) = self.on_settle
        {
            on_settle(info, window, cx);
        }

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = hitbox.clone();
        let handle = self.handle.clone();
        let controller = self.controller.clone();
        let reduce_motion = self.reduce_motion;
        let intercept_capture_lines = self.intercept_capture_lines;
        let on_wheel = self.on_wheel.clone();
        let current_view = window.current_view();
        let line_h_px = f32::from(window.line_height()).max(24.0);
        let dt0 = frame_dt0_secs(window, cx);
        let pos_eps = (0.5 / f64::from(window.scale_factor().max(1.0))).clamp(0.2, 0.5);
        let offset_before: Rc<Cell<Option<Point<Pixels>>>> = Rc::new(Cell::new(None));

        let hit_down = hitbox.clone();
        let ctrl_down = controller.clone();
        window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && hit_down.is_hovered(window)
                && ctrl_down.is_active()
            {
                ctrl_down.cancel();
                cx.notify(current_view);
            }
        });

        // Register BEFORE painting child:
        // - Capture runs before child/descendants and records `offset_before` (or intercepts
        //   discrete lines early when `intercept_capture_lines` is set for leaf `Textarea`s).
        // - Bubble runs after descendants and after child's built-in `paint_scroll_listener`,
        //   letting nested scrollables (inline edit textarea, popovers) take precedence while
        //   replacing the child's discrete raw wheel jump with the critically damped spring.
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if !hitbox.should_handle_scroll(window) {
                if phase == DispatchPhase::Capture {
                    offset_before.set(None);
                }
                return;
            }
            if phase == DispatchPhase::Capture {
                let before = handle.offset();
                offset_before.set(Some(before));
                if intercept_capture_lines
                    && !reduce_motion
                    && let ScrollDelta::Lines(pt) = event.delta
                    && pt.y.abs() > 1e-6
                {
                    let max_scroll = max_scroll_y(&handle);
                    if max_scroll > 0.5 {
                        let viewport_h = f32::from(handle.viewport_bounds().size.height).max(1.0);
                        let delta_down_px = -pt.y * line_h_px;
                        let cur_top = (-f32::from(before.y)).clamp(0.0, max_scroll);
                        let max_lead =
                            (f64::from(viewport_h) * 1.8).max(24.0 * f64::from(line_h_px));
                        let now = cx.background_executor().now();
                        let (next_top, target_top, animating) = {
                            let mut st = controller.0.borrow_mut();
                            st.last_line_h = line_h_px;
                            st.last_delta_down_px = delta_down_px;
                            let wheel_dt = st
                                .physics
                                .last_wheel_at
                                .map_or(1.0, |t| now.saturating_duration_since(t).as_secs_f64());
                            let high_res = is_high_res_line_pulse(pt.y, wheel_dt);
                            if st.physics.active
                                && st.last_applied_y.is_some_and(|prev| {
                                    (cur_top - prev.clamp(0.0, max_scroll)).abs() > 1.5
                                })
                            {
                                st.physics.cancel();
                            }
                            let next = st.physics.on_wheel_delta_configured_at(
                                now,
                                f64::from(delta_down_px),
                                f64::from(cur_top),
                                f64::from(max_scroll),
                                max_lead,
                                pos_eps,
                                dt0,
                                high_res,
                            );
                            let active = st.physics.active;
                            let target = st.physics.target;
                            st.last_applied_y = active.then_some(next as f32);
                            (next as f32, target as f32, active)
                        };
                        handle.set_offset(point(before.x, px(-next_top)));
                        cx.notify(current_view);
                        if let Some(ref cb) = on_wheel {
                            cb(
                                SmoothWheelEvent {
                                    delta_down_px,
                                    current_top_px: next_top,
                                    target_top_px: target_top,
                                    max_scroll_px: max_scroll,
                                    animating,
                                },
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    }
                }
                return;
            }
            let before = offset_before.take().unwrap_or_else(|| handle.offset());
            let max_scroll = max_scroll_y(&handle);
            let viewport_h = f32::from(handle.viewport_bounds().size.height).max(1.0);

            match event.delta {
                ScrollDelta::Lines(pt) if pt.y.abs() > 1e-6 => {
                    if max_scroll <= 0.5 {
                        let cur = handle.offset();
                        handle.set_offset(point(cur.x, px(0.0)));
                        controller.cancel();
                        return;
                    }
                    let delta_down_px = -pt.y * line_h_px;
                    if !reduce_motion {
                        let cur_top = (-f32::from(before.y)).clamp(0.0, max_scroll);
                        let max_lead =
                            (f64::from(viewport_h) * 1.8).max(24.0 * f64::from(line_h_px));
                        let now = cx.background_executor().now();
                        let (next_top, target_top, animating) = {
                            let mut st = controller.0.borrow_mut();
                            st.last_line_h = line_h_px;
                            st.last_delta_down_px = delta_down_px;
                            let wheel_dt = st
                                .physics
                                .last_wheel_at
                                .map_or(1.0, |t| now.saturating_duration_since(t).as_secs_f64());
                            let high_res = is_high_res_line_pulse(pt.y, wheel_dt);
                            // If external code moved the scroll handle while a previous spring was
                            // active, reset the spring anchor before integrating this notch.
                            if st.physics.active
                                && st.last_applied_y.is_some_and(|prev| {
                                    (cur_top - prev.clamp(0.0, max_scroll)).abs() > 1.5
                                })
                            {
                                st.physics.cancel();
                            }
                            let next = st.physics.on_wheel_delta_configured_at(
                                now,
                                f64::from(delta_down_px),
                                f64::from(cur_top),
                                f64::from(max_scroll),
                                max_lead,
                                pos_eps,
                                dt0,
                                high_res,
                            );
                            let active = st.physics.active;
                            let target = st.physics.target;
                            st.last_applied_y = active.then_some(next as f32);
                            (next as f32, target as f32, active)
                        };
                        let cur = handle.offset();
                        handle.set_offset(point(cur.x, px(-next_top)));
                        cx.notify(current_view);
                        if let Some(ref cb) = on_wheel {
                            cb(
                                SmoothWheelEvent {
                                    delta_down_px,
                                    current_top_px: next_top,
                                    target_top_px: target_top,
                                    max_scroll_px: max_scroll,
                                    animating,
                                },
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    } else {
                        controller.cancel();
                        let cur = handle.offset();
                        let cur_top = (-f32::from(cur.y)).clamp(0.0, max_scroll);
                        handle.set_offset(point(cur.x, px(-cur_top)));
                        if let Some(ref cb) = on_wheel {
                            cb(
                                SmoothWheelEvent {
                                    delta_down_px,
                                    current_top_px: cur_top,
                                    target_top_px: cur_top,
                                    max_scroll_px: max_scroll,
                                    animating: false,
                                },
                                window,
                                cx,
                            );
                        }
                    }
                }
                ScrollDelta::Pixels(pt) => {
                    controller.cancel();
                    if f32::from(pt.y).abs() > 1e-6
                        && let Some(ref cb) = on_wheel
                    {
                        let cur_top = (-f32::from(handle.offset().y)).clamp(0.0, max_scroll);
                        cb(
                            SmoothWheelEvent {
                                delta_down_px: -f32::from(pt.y),
                                current_top_px: cur_top,
                                target_top_px: cur_top,
                                max_scroll_px: max_scroll,
                                animating: false,
                            },
                            window,
                            cx,
                        );
                    }
                }
                ScrollDelta::Lines(_) => {}
            }
        });

        self.child.paint(window, cx);

        #[cfg(windows)]
        {
            let blur_y = self.controller.directional_blur_y_px(self.reduce_motion);
            if blur_y >= 0.08
                && crate::background::d3d_sm50_supported()
                && !crate::background::d3d_is_software_adapter()
            {
                let renderer: std::sync::Arc<dyn gpui::WindowsSurfaceRenderer> =
                    std::sync::Arc::new(crate::background::D3d11ScrollBlurSurface {
                        blur_y_px: blur_y,
                        scale_factor: window.scale_factor(),
                    });
                window.paint_surface(bounds, renderer);
            }
        }
    }
}

/// Relative-delta smooth-wheel wrapper tailored for GPUI's virtualized variable-height
/// [`gpui::List`] (`ListState`).
///
/// Unlike absolute-coordinate wrappers, this element drives `ListState::scroll_by(px(step))`
/// in relative deltas, so lazy measurement of unmeasured offscreen items above the viewport
/// never jumps the viewport or falsely cancels the spring.
pub struct SmoothWheelList {
    list_state: ListState,
    controller: SmoothWheelController,
    child: AnyElement,
    reduce_motion: bool,
    on_wheel: Option<WheelCallback>,
    on_settle: Option<SettleCallback>,
}

/// Wraps a `gpui::list(list_state, ...)` element with relative-delta critically damped wheel physics.
pub fn smooth_wheel_list(
    list_state: &ListState,
    controller: &SmoothWheelController,
    reduce_motion: bool,
    child: impl IntoElement,
) -> SmoothWheelList {
    SmoothWheelList {
        list_state: list_state.clone(),
        controller: controller.clone(),
        child: child.into_any_element(),
        reduce_motion,
        on_wheel: None,
        on_settle: None,
    }
}

impl SmoothWheelList {
    pub fn on_wheel(
        mut self,
        cb: impl Fn(SmoothWheelEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_wheel = Some(Rc::new(cb));
        self
    }

    pub fn on_settle(
        mut self,
        cb: impl Fn(SmoothWheelSettle, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_settle = Some(Rc::new(cb));
        self
    }
}

impl IntoElement for SmoothWheelList {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Exact remaining vertical pixels below the viewport bottom when the final list item is
/// measured. Returns `None` when the tail item has not yet been measured below the viewport.
pub(crate) fn list_remaining_below_px(list_state: &ListState) -> Option<f32> {
    let count = list_state.item_count();
    if count == 0 {
        return Some(0.0);
    }
    let top = list_state.logical_scroll_top();
    if top.item_ix >= count {
        return Some(0.0);
    }
    let vp = list_state.viewport_bounds();
    if f32::from(vp.size.height) <= 1.0 {
        return None;
    }
    let last_bounds = list_state.bounds_for_item(count - 1)?;
    Some((f32::from(last_bounds.bottom()) - f32::from(vp.bottom())).max(0.0))
}

fn list_metrics(list_state: &ListState) -> (f32, f32) {
    let raw_max = f32::from(list_state.max_offset_for_scrollbar().y).max(0.0);
    let cur_top = (-f32::from(list_state.scroll_px_offset_for_scrollbar().y)).max(0.0);
    let viewport_h = f32::from(list_state.viewport_bounds().size.height).max(240.0);
    let effective_max = match list_remaining_below_px(list_state) {
        Some(rem) => (cur_top + rem).max(raw_max),
        None => raw_max.max(cur_top + viewport_h.max(640.0)),
    };
    (cur_top.min(effective_max), effective_max)
}

fn list_at_top(list_state: &ListState) -> bool {
    let top = list_state.logical_scroll_top();
    top.item_ix == 0 && f32::from(top.offset_in_item) <= 0.5
}

fn list_at_bottom(list_state: &ListState) -> bool {
    list_remaining_below_px(list_state).is_some_and(|rem| rem <= 1.0)
}

impl Element for SmoothWheelList {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let scale_factor = f64::from(window.scale_factor().max(1.0));
        let pos_eps = (0.5 / scale_factor).clamp(0.2, 0.5);
        let mut settled: Option<SmoothWheelSettle> = None;
        {
            let mut st = self.controller.0.borrow_mut();
            if st.physics.active {
                if self.list_state.is_scrollbar_dragging() {
                    st.physics.cancel();
                    st.last_delta_down_px = 0.0;
                    st.snap_list_end_on_settle = false;
                } else if self.reduce_motion {
                    let remaining = st.physics.remaining() as f32;
                    let last_delta_down_px = st.last_delta_down_px;
                    let snap_end = st.snap_list_end_on_settle;
                    st.physics.cancel();
                    st.last_delta_down_px = 0.0;
                    st.snap_list_end_on_settle = false;
                    if snap_end {
                        self.list_state.scroll_to_end();
                    } else if remaining.abs() > 0.1 {
                        self.list_state.scroll_by(px(remaining));
                    }
                    let (cur_top, max_scroll) = list_metrics(&self.list_state);
                    settled = Some(SmoothWheelSettle {
                        settled_top_px: if snap_end { max_scroll } else { cur_top },
                        max_scroll_px: max_scroll,
                        last_delta_down_px,
                    });
                } else {
                    let line_h = f64::from(st.last_line_h.max(24.0));
                    let vel_eps = (0.55 * line_h).max(10.0);
                    if let Some((step, request_next)) = st.physics.advance_relative_at(
                        cx.background_executor().now(),
                        pos_eps,
                        vel_eps,
                    ) {
                        let step_f32 = step as f32;
                        let mut hit_boundary = false;
                        if step_f32.abs() > 1e-4 {
                            if step_f32 < 0.0 {
                                if list_at_top(&self.list_state) {
                                    hit_boundary = true;
                                } else {
                                    self.list_state.scroll_by(px(step_f32));
                                    if list_at_top(&self.list_state) {
                                        hit_boundary = true;
                                    }
                                }
                            } else {
                                match list_remaining_below_px(&self.list_state) {
                                    Some(rem) if rem <= 0.5 => {
                                        hit_boundary = true;
                                    }
                                    Some(rem) => {
                                        let applied = step_f32.min(rem);
                                        self.list_state.scroll_by(px(applied));
                                        if rem - applied <= 0.5 {
                                            hit_boundary = true;
                                        }
                                    }
                                    None => {
                                        self.list_state.scroll_by(px(step_f32));
                                    }
                                }
                            }
                        }

                        if request_next && !hit_boundary {
                            window.request_animation_frame();
                        } else {
                            let last_delta_down_px = st.last_delta_down_px;
                            let snap_end = st.snap_list_end_on_settle;
                            st.physics.cancel();
                            st.last_delta_down_px = 0.0;
                            st.snap_list_end_on_settle = false;
                            if snap_end {
                                self.list_state.scroll_to_end();
                            }
                            let (cur_top, max_scroll) = list_metrics(&self.list_state);
                            settled = Some(SmoothWheelSettle {
                                settled_top_px: if snap_end { max_scroll } else { cur_top },
                                max_scroll_px: max_scroll,
                                last_delta_down_px,
                            });
                        }
                    }
                }
            }
        }
        if let Some(info) = settled
            && let Some(ref on_settle) = self.on_settle
        {
            on_settle(info, window, cx);
        }

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = hitbox.clone();
        let list_state = self.list_state.clone();
        let controller = self.controller.clone();
        let reduce_motion = self.reduce_motion;
        let on_wheel = self.on_wheel.clone();
        let current_view = window.current_view();
        let line_h_px = f32::from(window.line_height()).max(24.0);
        let dt0 = frame_dt0_secs(window, cx);
        let pos_eps = (0.5 / f64::from(window.scale_factor().max(1.0))).clamp(0.2, 0.5);
        let before_anchor: Rc<Cell<Option<ListOffset>>> = Rc::new(Cell::new(None));

        let hit_down = hitbox.clone();
        let ctrl_down = controller.clone();
        window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && hit_down.is_hovered(window)
                && ctrl_down.is_active()
            {
                ctrl_down.cancel();
                cx.notify(current_view);
            }
        });

        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if !hitbox.should_handle_scroll(window) {
                if phase == DispatchPhase::Capture {
                    before_anchor.set(None);
                }
                return;
            }
            if phase == DispatchPhase::Capture {
                before_anchor.set(Some(list_state.logical_scroll_top()));
                return;
            }
            let prev_anchor = before_anchor
                .take()
                .unwrap_or_else(|| list_state.logical_scroll_top());
            let after_child_anchor = list_state.logical_scroll_top();
            let viewport_h = f32::from(list_state.viewport_bounds().size.height).max(1.0);

            match event.delta {
                ScrollDelta::Lines(pt) if pt.y.abs() > 1e-6 => {
                    let delta_down_px = -pt.y * line_h_px;
                    // If GPUI `List` itself could not move further in this direction, we are at a
                    // hard edge (top or bottom): stop inertia immediately without spinning frames.
                    let at_edge = after_child_anchor == prev_anchor
                        && ((delta_down_px < 0.0 && list_at_top(&list_state))
                            || (delta_down_px > 0.0 && list_at_bottom(&list_state)));
                    if at_edge {
                        controller.cancel();
                        let (cur_top, max_scroll) = list_metrics(&list_state);
                        if let Some(ref cb) = on_wheel {
                            cb(
                                SmoothWheelEvent {
                                    delta_down_px,
                                    current_top_px: cur_top,
                                    target_top_px: cur_top,
                                    max_scroll_px: max_scroll,
                                    animating: false,
                                },
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                        return;
                    }

                    if !reduce_motion {
                        // Undo `List`'s discrete raw wheel jump before applying frame-0 spring step.
                        list_state.scroll_to(prev_anchor);
                        let max_lead =
                            (f64::from(viewport_h) * 2.0).max(24.0 * f64::from(line_h_px));
                        let now = cx.background_executor().now();
                        let (step_px, remaining_px, animating) = {
                            let mut st = controller.0.borrow_mut();
                            st.last_line_h = line_h_px;
                            st.last_delta_down_px = delta_down_px;
                            st.snap_list_end_on_settle = false;
                            let wheel_dt = st
                                .physics
                                .last_wheel_at
                                .map_or(1.0, |t| now.saturating_duration_since(t).as_secs_f64());
                            let high_res = is_high_res_line_pulse(pt.y, wheel_dt);
                            let step = st.physics.on_wheel_relative_at(
                                now,
                                f64::from(delta_down_px),
                                max_lead,
                                pos_eps,
                                dt0,
                                high_res,
                            );
                            (
                                step as f32,
                                st.physics.remaining() as f32,
                                st.physics.active,
                            )
                        };
                        if step_px.abs() > 1e-4 {
                            let applied = if step_px > 0.0 {
                                match list_remaining_below_px(&list_state) {
                                    Some(rem) => step_px.min(rem),
                                    None => step_px,
                                }
                            } else {
                                step_px
                            };
                            if applied.abs() > 1e-4 {
                                list_state.scroll_by(px(applied));
                            }
                        }
                        cx.notify(current_view);
                        let (cur_top, max_scroll) = list_metrics(&list_state);
                        if let Some(ref cb) = on_wheel {
                            cb(
                                SmoothWheelEvent {
                                    delta_down_px,
                                    current_top_px: cur_top,
                                    target_top_px: (cur_top + remaining_px).clamp(0.0, max_scroll),
                                    max_scroll_px: max_scroll,
                                    animating,
                                },
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    } else {
                        controller.cancel();
                        let (cur_top, max_scroll) = list_metrics(&list_state);
                        if let Some(ref cb) = on_wheel {
                            cb(
                                SmoothWheelEvent {
                                    delta_down_px,
                                    current_top_px: cur_top,
                                    target_top_px: cur_top,
                                    max_scroll_px: max_scroll,
                                    animating: false,
                                },
                                window,
                                cx,
                            );
                        }
                    }
                }
                ScrollDelta::Pixels(pt) => {
                    controller.cancel();
                    if f32::from(pt.y).abs() > 1e-6
                        && let Some(ref cb) = on_wheel
                    {
                        let (cur_top, max_scroll) = list_metrics(&list_state);
                        cb(
                            SmoothWheelEvent {
                                delta_down_px: -f32::from(pt.y),
                                current_top_px: cur_top,
                                target_top_px: cur_top,
                                max_scroll_px: max_scroll,
                                animating: false,
                            },
                            window,
                            cx,
                        );
                    }
                }
                ScrollDelta::Lines(_) => {}
            }
        });

        self.child.paint(window, cx);

        #[cfg(windows)]
        {
            let blur_y = self.controller.directional_blur_y_px(self.reduce_motion);
            if blur_y >= 0.08
                && crate::background::d3d_sm50_supported()
                && !crate::background::d3d_is_software_adapter()
            {
                let renderer: std::sync::Arc<dyn gpui::WindowsSurfaceRenderer> =
                    std::sync::Arc::new(crate::background::D3d11ScrollBlurSurface {
                        blur_y_px: blur_y,
                        scale_factor: window.scale_factor(),
                    });
                window.paint_surface(bounds, renderer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn smooth_scroll_physics_single_notch_settles_precisely_without_overshoot() {
        let mut p = SmoothScrollPhysics::new();
        let t0 = Instant::now();
        let pos0 = p.on_wheel_delta_at(t0, -72.0, 2400.0, 4800.0, 1200.0, 0.35);
        assert!(p.active);
        assert!((p.target - 2328.0).abs() < 1e-6);
        assert!(pos0 < 2400.0 && pos0 > 2328.0);

        // Prepaint within pre-stepped `dt0` (8ms) keeps frame-0 displacement without double-stepping.
        let (first, more) = p
            .advance_frame_at(t0 + Duration::from_millis(4), 4800.0, 0.35, 13.0)
            .expect("spring active");
        assert!((first - pos0).abs() < 1e-9);
        assert!(more);

        let mut cur_t = t0 + Duration::from_millis(4);
        let mut last = first;
        let mut frames = 0usize;
        for _ in 0..80 {
            cur_t += Duration::from_millis(6); // ~166Hz
            frames += 1;
            if let Some((next, keep)) = p.advance_frame_at(cur_t, 4800.0, 0.35, 13.0) {
                assert!(next <= last + 1e-6, "must stay monotonic toward target");
                assert!(next >= 2328.0 - 1e-6, "must never overshoot target");
                last = next;
                if !keep {
                    break;
                }
            }
        }
        assert!(!p.active);
        assert!((last - 2328.0).abs() < 1e-6);
        assert!(
            frames <= 55,
            "single notch should settle crisply within ~330ms at 166Hz (omega=22), took {frames} frames"
        );
    }

    #[test]
    fn smooth_scroll_physics_advances_immediately_when_frame1_exceeds_dt0() {
        let mut p = SmoothScrollPhysics::new();
        let t0 = Instant::now();
        let pos0 = p.on_wheel_delta_at(t0, -72.0, 2400.0, 4800.0, 1200.0, 0.35);
        // Frame 1 arrives 24ms late (> 8ms dt0): must advance remainder (16ms) instead of freezing!
        let (next, more) = p
            .advance_frame_at(t0 + Duration::from_millis(24), 4800.0, 0.35, 13.0)
            .expect("spring active");
        assert!(
            next < pos0 - 5.0,
            "late frame-1 must advance remaining elapsed time instead of stalling: pos0={pos0} next={next}"
        );
        assert!(more);
    }

    #[test]
    fn smooth_scroll_physics_accelerates_rapid_flicks_and_reverses_immediately() {
        let mut p = SmoothScrollPhysics::new();
        let mut t = Instant::now();
        let _ = p.on_wheel_delta_at(t, 72.0, 1000.0, 10000.0, 2000.0, 0.35);
        assert!((p.target - 1072.0).abs() < 1e-6);

        let mut prev_target = p.target;
        let mut max_step = 0.0_f64;
        for _ in 0..6 {
            t += Duration::from_millis(45);
            let _ = p.on_wheel_delta_at(t, 72.0, p.current, 10000.0, 2000.0, 0.35);
            max_step = max_step.max(p.target - prev_target);
            prev_target = p.target;
        }
        assert!(
            max_step > 72.0 * 1.6 && max_step <= 72.0 * 3.2 + 1e-6,
            "rapid flick should accelerate up to 3.2x, got {max_step}"
        );

        let cur_before_reverse = p.current;
        t += Duration::from_millis(30);
        let _ = p.on_wheel_delta_at(t, -72.0, cur_before_reverse, 10000.0, 2000.0, 0.35);
        assert!(
            p.target < cur_before_reverse,
            "reversing wheel direction must immediately cancel prior momentum"
        );
        assert!(p.velocity <= 0.0);
    }

    #[test]
    fn directional_blur_respects_deadzone_cap_and_reduce_motion() {
        let mut p = SmoothScrollPhysics::new();
        assert_eq!(p.directional_blur_y_px(false), 0.0);
        p.active = true;
        p.velocity = 980.0;
        assert_eq!(p.directional_blur_y_px(false), 0.0);
        p.velocity = 1400.0;
        assert_eq!(p.directional_blur_y_px(false), 0.0);
        p.velocity = -3100.0; // t = 0.5 -> t^2 * 0.85 = 0.2125
        let mid = p.directional_blur_y_px(false);
        assert!(
            (mid - 0.2125).abs() < 0.01,
            "expected ~0.2125px quadratic blur at 3100 px/s, got {mid}"
        );
        assert_eq!(p.directional_blur_y_px(true), 0.0);
        p.velocity = 9000.0;
        assert!((p.directional_blur_y_px(false) - 0.85).abs() < 1e-5);
    }

    #[test]
    fn high_res_wheel_pulses_disable_streak_boost_for_1_to_1_precision() {
        let mut p = SmoothScrollPhysics::new();
        let mut t = Instant::now();
        let mut total_delta = 0.0;
        for _ in 0..10 {
            let delta = 9.0; // sub-notch 0.375 lines * 24px
            let _ = p.on_wheel_delta_configured_at(
                t, delta, p.current, 10000.0, 2000.0, 0.35, 0.006, true,
            );
            total_delta += delta;
            t += Duration::from_millis(12);
        }
        assert!(
            (p.target - total_delta).abs() < 1e-6,
            "high-res free-spin wheel must stay 1:1 without streak boost: target={} expected={total_delta}",
            p.target
        );
    }

    #[test]
    fn relative_spring_integrates_exact_total_displacement_both_directions() {
        let mut p = SmoothScrollPhysics::new();
        let mut t = Instant::now();
        let step0 = p.on_wheel_relative_at(t, -72.0, 1200.0, 0.35, 0.006, false);
        assert!(step0 < 0.0 && step0 > -30.0);
        let mut sum = step0;
        for _ in 0..80 {
            t += Duration::from_millis(6);
            if let Some((step, keep)) = p.advance_relative_at(t, 0.35, 13.0) {
                assert!(step <= 1e-9, "upward relative steps must be non-positive");
                sum += step;
                if !keep {
                    break;
                }
            }
        }
        assert!(!p.active);
        assert!(
            (sum - (-72.0)).abs() < 1e-6,
            "relative steps must sum exactly to -72px, got {sum}"
        );
    }

    #[gpui_kit::test]
    async fn smooth_wheel_scroll_element_eases_lines_and_passes_pixels_and_reduce_motion(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui::{
            AppContext as _, Context, InteractiveElement as _, ParentElement as _, Render,
            ScrollHandle, ScrollSource, StatefulInteractiveElement as _, Styled as _, TouchPhase,
            div,
        };
        use gpui_kit::test::TestWindowExt as _;

        struct ScrollFixture {
            handle: ScrollHandle,
            smooth: SmoothWheelController,
            reduce_motion: bool,
        }

        impl Render for ScrollFixture {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let mut inner = div()
                    .id("smooth-scroll-fixture-inner")
                    .w(px(400.0))
                    .h(px(300.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .flex()
                    .flex_col();
                for _ in 0..80 {
                    inner = inner.child(div().w_full().h(px(40.0)).flex_shrink_0());
                }
                div().size_full().child(smooth_wheel_scroll(
                    &self.handle,
                    &self.smooth,
                    self.reduce_motion,
                    inner,
                ))
            }
        }

        cx.update(gpui_kit::init);
        let handle = ScrollHandle::new();
        let smooth = SmoothWheelController::new();
        let h_view = handle.clone();
        let s_view = smooth.clone();
        let window = cx.add_window(move |_, _| ScrollFixture {
            handle: h_view,
            smooth: s_view,
            reduce_motion: false,
        });
        let win_handle: gpui::AnyWindowHandle = window.into();
        let mut vcx = gpui::VisualTestContext::from_window(win_handle, cx);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        let wheel_event = |delta: ScrollDelta| ScrollEvent {
            position: point(px(120.0), px(120.0)),
            delta,
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };

        // 1. Discrete wheel notch (`Lines(0, -3)`): frame-0 moves partially and starts spring
        // instead of snapping by the full raw delta (`72px`).
        vcx.simulate_event(wheel_event(ScrollDelta::Lines(point(0.0, -3.0))));
        let frame0_top = -f32::from(handle.offset().y);
        assert!(
            smooth.is_active(),
            "discrete wheel notch must engage smooth spring"
        );
        assert!(
            frame0_top > 0.5 && frame0_top < 70.0,
            "frame-0 should displace partially, got {frame0_top}"
        );
        // Next rendered frame keeps `prepaint` animation frame alive without panicking.
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        assert!(smooth.is_active());

        // 2. Rapid consecutive wheel notches accelerate target beyond 1:1 (up to 2.6x).
        for _ in 0..4 {
            vcx.simulate_event(wheel_event(ScrollDelta::Lines(point(0.0, -3.0))));
        }
        let target_after_flick = smooth.0.borrow().physics.target;
        assert!(
            target_after_flick > 5.0 * 72.0 + 10.0,
            "rapid flicks must accelerate target beyond linear sum, got {target_after_flick}"
        );

        // 3. Opposite-direction wheel notch immediately reverses spring target.
        let cur_before_rev = -f32::from(handle.offset().y);
        vcx.simulate_event(wheel_event(ScrollDelta::Lines(point(0.0, 3.0))));
        assert!(
            smooth.0.borrow().physics.target < f64::from(cur_before_rev),
            "opposite wheel must cancel prior momentum immediately"
        );

        // 4. Precision touchpad (`Pixels`) cancels spring and tracks 1:1.
        vcx.simulate_event(wheel_event(ScrollDelta::Pixels(point(px(0.0), px(-30.0)))));
        assert!(
            !smooth.is_active(),
            "precision pixel scroll must cancel mouse-wheel spring"
        );

        // 5. Reduced motion jumps immediately without starting spring animation.
        vcx.update_window(win_handle, |root, window, cx| {
            let view = root.downcast::<ScrollFixture>().unwrap();
            view.update(cx, |v, cx| {
                v.reduce_motion = true;
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        let before_rm = -f32::from(handle.offset().y);
        vcx.simulate_event(wheel_event(ScrollDelta::Lines(point(0.0, -3.0))));
        assert!(!smooth.is_active());
        assert!(-f32::from(handle.offset().y) > before_rm + 40.0);

        // 6. P2-02: Controller preserves last wheel direction so settling near bottom after an
        // upward wheel notch reports `last_delta_down_px < 0.0` (preventing false auto-follow).
        vcx.update_window(win_handle, |root, window, cx| {
            let view = root.downcast::<ScrollFixture>().unwrap();
            view.update(cx, |v, cx| {
                v.reduce_motion = false;
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        vcx.simulate_event(wheel_event(ScrollDelta::Lines(point(0.0, 1.0))));
        assert!(
            smooth.0.borrow().last_delta_down_px < -1.0,
            "upward wheel notch must record negative delta_down_px"
        );
    }

    #[gpui_kit::test]
    async fn smooth_wheel_list_drives_virtualized_list_in_relative_deltas(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui::{
            AppContext as _, Context, ListAlignment, ParentElement as _, Render, ScrollSource,
            Styled as _, TouchPhase, div, list,
        };
        use gpui_kit::test::TestWindowExt as _;

        struct ListFixture {
            list_state: ListState,
            smooth: SmoothWheelController,
        }

        impl Render for ListFixture {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let inner = list(self.list_state.clone(), |ix, _, _| {
                    div()
                        .w_full()
                        .h(px(60.0 + (ix % 5) as f32 * 20.0))
                        .into_any_element()
                })
                .size_full();
                div().w(px(400.0)).h(px(300.0)).child(smooth_wheel_list(
                    &self.list_state,
                    &self.smooth,
                    false,
                    inner,
                ))
            }
        }

        cx.update(gpui_kit::init);
        let list_state = ListState::new(120, ListAlignment::Top, px(240.0));
        list_state.scroll_to_end();
        let smooth = SmoothWheelController::new();
        let ls_view = list_state.clone();
        let sm_view = smooth.clone();
        let window = cx.add_window(move |_, _| ListFixture {
            list_state: ls_view,
            smooth: sm_view,
        });
        let win_handle: gpui::AnyWindowHandle = window.into();
        let mut vcx = gpui::VisualTestContext::from_window(win_handle, cx);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        let anchor_at_bottom = list_state.logical_scroll_top();
        assert!(
            anchor_at_bottom.item_ix > 90,
            "scroll_to_end under ListAlignment::Top should resolve near end, got {anchor_at_bottom:?}"
        );

        // Upward discrete notch engages relative spring and moves smoothly upward
        vcx.simulate_event(ScrollEvent {
            position: point(px(120.0), px(120.0)),
            delta: ScrollDelta::Lines(point(0.0, 3.0)),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        assert!(
            smooth.is_active(),
            "upward notch must engage ListState spring"
        );
        let after_notch = list_state.logical_scroll_top();
        assert!(
            after_notch.item_ix < anchor_at_bottom.item_ix
                || after_notch.offset_in_item < anchor_at_bottom.offset_in_item,
            "frame-0 must move upward immediately: before={anchor_at_bottom:?} after={after_notch:?}"
        );
    }
}

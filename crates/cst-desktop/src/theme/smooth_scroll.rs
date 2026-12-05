use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, Pixels, Point, ScrollDelta,
    ScrollEvent, Window, point, px,
};
use gpui_kit::base::ScrollbarHandle;

/// Unit-agnostic critically damped spring with bounded rapid-flick wheel acceleration
/// and instant direction reversal. Shared between TUI (in visual rows) and Desktop (in pixels).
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
}

impl SmoothScrollPhysics {
    pub const SPRING_OMEGA: f64 = 22.0;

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
        }
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.velocity = 0.0;
        self.wheel_streak = 0.0;
        self.last_wheel_dir = 0;
        self.last_wheel_at = None;
        self.just_stepped = false;
    }

    /// Integrates one discrete mouse-wheel notch into the critically damped spring target.
    ///
    /// - Single notches stay 1:1 precise (`accel = 1.0`).
    /// - Rapid same-direction flicks (`dt < 0.22s`) smoothly accelerate up to `2.6x`.
    /// - Reversing direction immediately cancels prior momentum with zero lag.
    /// - Velocity is clamped to `[0, SPRING_OMEGA * |dist|]` so the spring settles with zero overshoot.
    #[allow(clippy::too_many_arguments)]
    pub fn on_wheel_delta_at(
        &mut self,
        now: Instant,
        delta: f64,
        current_pos: f64,
        max_pos: f64,
        max_lead: f64,
        eps: f64,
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
        if !reversing && self.last_wheel_dir == dir && wheel_dt < 0.22 {
            self.wheel_streak = (self.wheel_streak * (-wheel_dt / 0.14).exp() + 1.0).min(7.0);
        } else {
            self.wheel_streak = 1.0;
        }
        self.last_wheel_at = Some(now);
        self.last_wheel_dir = dir;

        let accel = if self.wheel_streak <= 1.05 {
            1.0
        } else {
            (1.0 + 0.26 * (self.wheel_streak - 1.0).powf(1.1)).min(2.6)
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
            return target;
        }

        let max_v = Self::SPRING_OMEGA * dist.abs();
        if !was_active {
            self.velocity = dist * Self::SPRING_OMEGA * 0.38;
        } else if dist > 0.0 {
            self.velocity = self.velocity.clamp(dist * Self::SPRING_OMEGA * 0.25, max_v);
        } else {
            self.velocity = self
                .velocity
                .clamp(-max_v, dist * Self::SPRING_OMEGA * 0.25);
        }

        self.active = true;
        self.target = target;
        if !was_active {
            self.last_tick = now;
            // Crisp immediate frame-0 displacement; `just_stepped` prevents double-stepping in prepaint.
            let dt0 = 0.008_f64;
            let x0 = cur - target;
            let e = (-Self::SPRING_OMEGA * dt0).exp();
            let a = self.velocity + Self::SPRING_OMEGA * x0;
            let next = (target + (x0 + a * dt0) * e).clamp(0.0, max_pos);
            let next_v = (self.velocity - a * Self::SPRING_OMEGA * dt0) * e;
            self.current = next;
            self.velocity = next_v;
            self.just_stepped = true;
            next
        } else {
            self.current = cur;
            self.just_stepped = false;
            cur
        }
    }

    pub fn on_wheel_delta(
        &mut self,
        delta: f64,
        current_pos: f64,
        max_pos: f64,
        max_lead: f64,
        eps: f64,
    ) -> f64 {
        self.on_wheel_delta_at(Instant::now(), delta, current_pos, max_pos, max_lead, eps)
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
        if self.just_stepped {
            self.just_stepped = false;
            self.last_tick = now;
            return Some((self.current, true));
        }
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f64()
            .clamp(0.001, 0.05);
        self.last_tick = now;

        let x0 = self.current - self.target;
        let e = (-Self::SPRING_OMEGA * dt).exp();
        let a = self.velocity + Self::SPRING_OMEGA * x0;
        let raw_next = self.target + (x0 + a * dt) * e;
        let next = raw_next.clamp(0.0, max_pos);
        let next_v = (self.velocity - a * Self::SPRING_OMEGA * dt) * e;
        let hit_edge =
            (next <= 0.0 && self.target <= 0.0) || (next >= max_pos && self.target >= max_pos);

        if hit_edge || ((self.target - next).abs() <= eps && next_v.abs() <= vel_eps) {
            let target = self.target;
            self.current = target;
            self.velocity = 0.0;
            self.active = false;
            Some((target, false))
        } else {
            self.current = next;
            self.velocity = next_v;
            Some((next, true))
        }
    }

    pub fn advance_frame(&mut self, max_pos: f64, eps: f64, vel_eps: f64) -> Option<(f64, bool)> {
        self.advance_frame_at(Instant::now(), max_pos, eps, vel_eps)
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
        self.target = target;
        self.velocity = dist * Self::SPRING_OMEGA * 0.45;
        self.wheel_streak = 0.0;
        self.last_wheel_dir = if dist > 0.0 { 1 } else { -1 };
        self.last_wheel_at = None;
        self.last_tick = now;
        let dt0 = 0.008_f64;
        let x0 = cur - target;
        let e = (-Self::SPRING_OMEGA * dt0).exp();
        let a = self.velocity + Self::SPRING_OMEGA * x0;
        let next = (target + (x0 + a * dt0) * e).clamp(0.0, max_pos);
        let next_v = (self.velocity - a * Self::SPRING_OMEGA * dt0) * e;
        self.current = next;
        self.velocity = next_v;
        self.just_stepped = true;
        Some(next)
    }
}

impl Default for SmoothScrollPhysics {
    fn default() -> Self {
        Self::new()
    }
}

/// Summary passed to optional `on_wheel` listeners on [`SmoothWheelScroll`].
#[derive(Debug, Clone, Copy)]
pub struct SmoothWheelEvent {
    /// Positive scrolls down toward bottom; negative scrolls up toward top.
    pub delta_down_px: f32,
    pub current_top_px: f32,
    pub target_top_px: f32,
    pub max_scroll_px: f32,
    pub animating: bool,
}

/// Info delivered to [`SmoothWheelScroll::on_settle`] when spring inertia reaches rest.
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
}

/// Lightweight handle controlling smooth mouse-wheel inertia for a GPUI scrollable container.
///
/// Hold alongside a [`gpui::ScrollHandle`] (or [`gpui_kit::base::VirtualListScrollHandle`]) and
/// call [`Self::cancel`] before programmatic jumps (`scroll_to_bottom`, `scroll_to_top`, etc.).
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
    }

    pub fn is_active(&self) -> bool {
        self.0.borrow().physics.active
    }

    /// Launches an interruptible critically damped spring scroll toward `target_top_px`.
    /// Returns `true` when animating, or `false` when snapped immediately (e.g. `reduce_motion`).
    pub fn animate_to_y<H: ScrollbarHandle>(
        &self,
        handle: &H,
        target_top_px: f32,
        reduce_motion: bool,
        window: &mut Window,
    ) -> bool {
        let max_scroll = max_scroll_y(handle);
        let target = target_top_px.clamp(0.0, max_scroll);
        let cur_offset = handle.offset();
        let actual_top = (-f32::from(cur_offset.y)).clamp(0.0, max_scroll);
        let dist = target - actual_top;
        if reduce_motion || max_scroll <= 0.5 || dist.abs() <= 1.0 {
            self.cancel();
            handle.set_offset(point(cur_offset.x, px(-target)));
            return false;
        }
        let mut st = self.0.borrow_mut();
        st.last_line_h = f32::from(window.line_height()).max(24.0);
        st.last_delta_down_px = dist;
        if let Some(next) = st.physics.animate_to_at(
            Instant::now(),
            f64::from(actual_top),
            f64::from(target),
            f64::from(max_scroll),
            0.5,
        ) {
            let next_f32 = next as f32;
            handle.set_offset(point(cur_offset.x, px(-next_f32)));
            st.last_applied_y = Some(next_f32);
            window.request_animation_frame();
            true
        } else {
            st.last_applied_y = None;
            st.last_delta_down_px = 0.0;
            handle.set_offset(point(cur_offset.x, px(-target)));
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
pub struct SmoothWheelScroll<H: ScrollbarHandle + Clone> {
    handle: H,
    controller: SmoothWheelController,
    child: AnyElement,
    reduce_motion: bool,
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
        on_wheel: None,
        on_settle: None,
    }
}

impl<H: ScrollbarHandle + Clone> SmoothWheelScroll<H> {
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
                    let vel_eps = (0.35 * line_h).max(4.0);
                    if let Some((next, request_next)) =
                        st.physics
                            .advance_frame(f64::from(max_scroll), 0.35, vel_eps)
                    {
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
        _: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = hitbox.clone();
        let handle = self.handle.clone();
        let controller = self.controller.clone();
        let reduce_motion = self.reduce_motion;
        let on_wheel = self.on_wheel.clone();
        let current_view = window.current_view();
        let line_h_px = f32::from(window.line_height()).max(24.0);
        let offset_before: Rc<Cell<Option<Point<Pixels>>>> = Rc::new(Cell::new(None));

        // Register BEFORE painting child:
        // - Capture runs before child/descendants and records `offset_before`.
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
                offset_before.set(Some(handle.offset()));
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
                        let (next_top, target_top, animating) = {
                            let mut st = controller.0.borrow_mut();
                            st.last_line_h = line_h_px;
                            st.last_delta_down_px = delta_down_px;
                            // If external code moved the scroll handle while a previous spring was
                            // active, reset the spring anchor before integrating this notch.
                            if st.physics.active
                                && st.last_applied_y.is_some_and(|prev| {
                                    (cur_top - prev.clamp(0.0, max_scroll)).abs() > 1.5
                                })
                            {
                                st.physics.cancel();
                            }
                            let next = st.physics.on_wheel_delta(
                                f64::from(delta_down_px),
                                f64::from(cur_top),
                                f64::from(max_scroll),
                                max_lead,
                                0.35,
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

        // First advance after just_stepped keeps frame-0 displacement without double-stepping.
        let (first, more) = p
            .advance_frame_at(t0 + Duration::from_millis(16), 4800.0, 0.35, 8.4)
            .expect("spring active");
        assert!((first - pos0).abs() < 1e-9);
        assert!(more);

        let mut cur_t = t0 + Duration::from_millis(16);
        let mut last = first;
        for _ in 0..80 {
            cur_t += Duration::from_millis(16);
            if let Some((next, keep)) = p.advance_frame_at(cur_t, 4800.0, 0.35, 8.4) {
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
            max_step > 72.0 * 1.6 && max_step <= 72.0 * 2.6 + 1e-6,
            "rapid flick should accelerate up to 2.6x, got {max_step}"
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
}

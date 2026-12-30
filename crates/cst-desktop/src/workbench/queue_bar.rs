use std::collections::BTreeSet;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::time::{Duration, Instant};

use cst_client::{ClientError, ClientHandle, KeyboardFocusStyleDto};
use gpui::{FocusHandle, Hsla, KeyDownEvent, MouseMoveEvent, Transformation, size};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{Transition, TransitionId, transition};
use gpui_kit::component::Icon;
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, PathBuilder, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, canvas, div, point, px,
};
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdRailPlacement, KbdTone,
    render_gliding_dynamic_indicator,
};
use crate::theme::motion::DesktopTooltipExt as _;
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, icon, motion, radius, scale, space,
};
use crate::workbench::turn_segments::render_running_light_label_with_scale;

pub use cst_client::queue::{ParsedQueueSnapshot, VisibleQueueItem};

const STEER_RING_PERIOD_MS: u128 = 850;
const STEER_RING_ARC_RAD: f32 = TAU * (108.0 / 360.0);

pub(super) enum QueueMutation {
    Steer(String),
    Delete(String),
    Reorder(Vec<String>),
}

impl QueueMutation {
    pub(super) async fn send(
        self,
        client: ClientHandle,
        sid: String,
        version: u64,
    ) -> Result<Value, ClientError> {
        match self {
            Self::Steer(id) => client.steer_queue_item(sid, id, version).await,
            Self::Delete(id) => client.delete_queue_item(sid, id, version).await,
            Self::Reorder(ids) => client.reorder_queue(sid, version, ids).await,
        }
    }

    pub(super) fn project(&self, mut queue: ParsedQueueSnapshot) -> ParsedQueueSnapshot {
        match self {
            Self::Reorder(ids) => {
                let reordered: Vec<_> = ids
                    .iter()
                    .filter_map(|id| queue.items.iter().find(|item| &item.id == id).cloned())
                    .collect();
                for (slot, item) in queue
                    .items
                    .iter_mut()
                    .filter(|i| i.status == "pending" && i.delivery == "queue")
                    .zip(reordered)
                {
                    *slot = item;
                }
            }
            Self::Delete(id) => queue.items.retain(|item| &item.id != id),
            Self::Steer(id) => {
                if let Some(item) = queue.items.iter_mut().find(|item| &item.id == id) {
                    item.delivery = "steer".to_owned();
                    item.status = "delivering".to_owned();
                }
                queue
                    .items
                    .sort_by_key(|item| if item.is_steering() { 0u8 } else { 1u8 });
            }
        }
        queue
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueRowAction {
    MoveUp,
    MoveDown,
    Steer,
    Edit,
    Delete,
}

/// Returns the ordered inline action buttons visible for a queue row.
pub fn queue_item_action_slots(
    item: &VisibleQueueItem,
    queued_ids: &[String],
) -> Vec<QueueRowAction> {
    if item.is_steering() {
        return Vec::new();
    }
    let mut slots = Vec::with_capacity(5);
    let can_reorder = item.status == "pending" && item.delivery == "queue";
    if can_reorder
        && queued_ids.len() > 1
        && let Some(pos) = queued_ids.iter().position(|id| id == &item.id)
    {
        if pos > 0 {
            slots.push(QueueRowAction::MoveUp);
        }
        if pos + 1 < queued_ids.len() {
            slots.push(QueueRowAction::MoveDown);
        }
    }
    if item.status == "pending" {
        slots.push(QueueRowAction::Steer);
    }
    if matches!(item.status.as_str(), "pending" | "failed") {
        slots.push(QueueRowAction::Edit);
        slots.push(QueueRowAction::Delete);
    }
    slots
}

pub type QueueItemActionFn = Rc<dyn Fn(String, u64, &mut Window, &mut App)>;
pub type QueueReorderFn = Rc<dyn Fn(u64, Vec<String>, &mut Window, &mut App)>;
pub type QueueEditFn = Rc<dyn Fn(VisibleQueueItem, u64, &mut Window, &mut App)>;
pub type QueueKeyDownFn = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;
pub type QueueMouseMoveFn = Rc<dyn Fn(&MouseMoveEvent, &mut Window, &mut App)>;

pub struct QueueBarKbdProps {
    pub kbd_style: KeyboardFocusStyleDto,
    pub kbd_active: bool,
    pub selected_id: Option<String>,
    pub action: Option<QueueRowAction>,
    pub tracker: KbdDynamicBoundsTracker,
    pub focus_handle: FocusHandle,
    pub on_key_down: QueueKeyDownFn,
    pub on_mouse_move: QueueMouseMoveFn,
}

pub struct QueueBarCallbacks {
    pub on_steer: QueueItemActionFn,
    pub on_delete: QueueItemActionFn,
    pub on_reorder: QueueReorderFn,
    pub on_edit: QueueEditFn,
}

pub struct QueueBarMotionProps<'a> {
    pub exiting: bool,
    pub newly_added_ids: &'a BTreeSet<String>,
}

/// Exact outer height (px) of the queue container + its `space::COMPONENT` bottom spacer
/// inside the composer reveal slot (`24px` header + `32px * n` rows + `1px` border + `12px` spacer).
pub fn expected_queue_slot_height(item_count: usize) -> f32 {
    if item_count == 0 {
        0.0
    } else {
        f32::from(height::INLINE)
            + f32::from(height::CONTROL) * item_count as f32
            + 1.0
            + f32::from(space::COMPONENT)
    }
}

#[derive(Clone, Copy)]
struct SteerPhaseAnchor {
    active: bool,
    started_at: Instant,
}

#[derive(Clone, Copy)]
struct QueueRowEnterAnim {
    started_at: Instant,
    animate: bool,
}

fn delayed_spring(delay_ms: f32, active_ms: f32) -> impl Fn(f32) -> f32 + 'static {
    let total = delay_ms + active_ms;
    let split = (delay_ms / total).clamp(0.0, 0.99);
    let spring = motion::ease_spring();
    move |t: f32| {
        if t <= split {
            0.0
        } else {
            spring(((t - split) / (1.0 - split)).clamp(0.0, 1.0))
        }
    }
}

fn stagger_progress(raw_t: f32, delay_ms: f32, dur_ms: f32, total_ms: f32) -> f32 {
    let elapsed_ms = raw_t.clamp(0.0, 1.0) * total_ms;
    let local = ((elapsed_ms - delay_ms) / dur_ms).clamp(0.0, 1.0);
    motion::ease_out()(local)
}

fn scale_alpha(color: Hsla, factor: f32) -> Hsla {
    Hsla {
        a: (color.a * factor.clamp(0.0, 1.0)).clamp(0.0, 1.0),
        ..color
    }
}

/// Renders Lucide `corner-down-right` (`14×14px` viewBox `0 0 24 24`) via GPUI vector stroke.
fn render_corner_down_right_icon(size_px: f32, color: Hsla, scale_t: f32) -> impl IntoElement {
    let s = scale_t.clamp(0.6, 1.15);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 0.0 || h <= 0.0 || color.a <= 0.005 {
                return;
            }
            let map = |vx: f32, vy: f32| {
                let nx = 12.0 + (vx - 12.0) * s;
                let ny = 12.0 + (vy - 12.0) * s;
                point(
                    bounds.origin.x + px((nx / 24.0) * w),
                    bounds.origin.y + px((ny / 24.0) * h),
                )
            };
            let stroke_w = px(((1.85 / 24.0) * w * s).clamp(1.1, 2.0));

            let mut stem = PathBuilder::stroke(stroke_w);
            stem.move_to(map(4.0, 4.0));
            stem.line_to(map(4.0, 11.0));
            stem.line_to(map(4.35, 12.55));
            stem.line_to(map(5.17, 13.83));
            stem.line_to(map(6.45, 14.65));
            stem.line_to(map(8.0, 15.0));
            stem.line_to(map(20.0, 15.0));
            if let Ok(path) = stem.build() {
                window.paint_path(path, color);
            }

            let mut head = PathBuilder::stroke(stroke_w);
            head.move_to(map(15.0, 10.0));
            head.line_to(map(20.0, 15.0));
            head.line_to(map(15.0, 20.0));
            if let Ok(path) = head.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size_px))
    .h(px(size_px))
}

/// Renders the `14×14px` context-ring-style steering loader (`cst-pilot-desktop.pen` `RlV6T`):
/// `$border-strong` full track + `$accent-solid` `108°` arc spinning at `850ms linear` (`0 FPS` when unfocused/minimized/reduced-motion).
#[allow(clippy::too_many_arguments)]
fn render_steer_ring_loader(
    id: SharedString,
    enter_t: f32,
    is_steering: bool,
    started_at: Instant,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let vp = window.viewport_size();
    let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
    let should_spin = is_steering
        && !cx.reduce_motion()
        && window.is_window_active()
        && window.is_visible()
        && !minimized;

    let elapsed_ms = cx
        .background_executor()
        .now()
        .saturating_duration_since(started_at)
        .as_millis();
    let spin_angle = if should_spin {
        TAU * ((elapsed_ms % STEER_RING_PERIOD_MS) as f32 / STEER_RING_PERIOD_MS as f32)
    } else {
        0.0
    };
    let enter_clamped = enter_t.clamp(0.0, 1.0);
    let enter_scale = (0.78 + 0.22 * enter_t).clamp(0.78, 1.08);
    let enter_rot = (-32.0_f32).to_radians() * (1.0 - enter_clamped);
    let track_color = scale_alpha(palette.border_strong, enter_clamped);
    let arc_color = scale_alpha(palette.accent_solid, enter_clamped);

    div()
        .id(id.clone())
        .test_support()
        .a11y_region(id.clone(), "待工具完成后切入")
        .desktop_tooltip(id, "待工具完成后切入")
        .w(height::INLINE)
        .h(height::INLINE)
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                move |bounds, window, _| {
                    if should_spin && bounds.intersects(&window.content_mask().bounds) {
                        window.request_animation_frame();
                    }
                },
                move |bounds, (), window, _| {
                    if enter_clamped <= 0.01 {
                        return;
                    }
                    let cx_f = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy_f = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    let r = 5.5_f32 * enter_scale;
                    let stroke_w = px((2.0_f32 * enter_scale).clamp(1.5, 2.2));
                    let start_angle = -FRAC_PI_2 + enter_rot + spin_angle;

                    let mut track_pts = Vec::with_capacity(48);
                    for i in 0..48 {
                        let theta = -FRAC_PI_2 + TAU * (i as f32 / 48.0);
                        track_pts.push(point(
                            px(cx_f + r * theta.cos()),
                            px(cy_f + r * theta.sin()),
                        ));
                    }
                    let mut track_builder = PathBuilder::stroke(stroke_w);
                    track_builder.add_polygon(&track_pts, true);
                    if let Ok(path) = track_builder.build() {
                        window.paint_path(path, track_color);
                    }

                    let steps = 20usize;
                    let mut arc_builder = PathBuilder::stroke(stroke_w);
                    for i in 0..=steps {
                        let theta = start_angle + STEER_RING_ARC_RAD * (i as f32 / steps as f32);
                        let pt = point(px(cx_f + r * theta.cos()), px(cy_f + r * theta.sin()));
                        if i == 0 {
                            arc_builder.move_to(pt);
                        } else {
                            arc_builder.line_to(pt);
                        }
                    }
                    if let Ok(path) = arc_builder.build() {
                        window.paint_path(path, arc_color);
                    }
                },
            )
            .w(px(14.0))
            .h(px(14.0)),
        )
}

/// Renders the temporary pending-message `QueueBar` (`cst-pilot-desktop.pen` 「01 · 工作台」 `m8vsf` / `rnehA`)
/// inside the top of the composer container, supporting reorder (`version`), borderless `arrow-up` steer,
/// `QuWTe` header status roll (`消息队列` <-> shimmering `打断中`), `RlV6T` steering morph loader,
/// delete-then-backfill edit, and delete.
#[allow(clippy::too_many_arguments)]
pub fn render_queue_bar(
    queue: &ParsedQueueSnapshot,
    session_id: &str,
    palette: &DesktopPalette,
    kbd: QueueBarKbdProps,
    motion_props: QueueBarMotionProps<'_>,
    window: &mut Window,
    cx: &mut App,
    cb: QueueBarCallbacks,
) -> Option<gpui_kit::AnyElement> {
    if queue.items.is_empty() {
        return None;
    }

    let exiting = motion_props.exiting;
    if !exiting {
        kbd.tracker.clear();
    }

    let queued_ids = queue.reorderable_ids();
    let version = queue.version;
    let has_steering = queue.has_steering();
    let reduce_motion = cx.reduce_motion();
    let scale_factor = window.scale_factor();
    let now = cx.background_executor().now();

    let hdr_anchor_state = window.use_keyed_state(
        SharedString::from(format!("queue-hdr-anchor-{session_id}")),
        cx,
        |_, _| SteerPhaseAnchor {
            active: has_steering,
            started_at: now,
        },
    );
    let hdr_started_at = hdr_anchor_state.update(cx, |st, _| {
        if has_steering && !st.active {
            st.started_at = now;
        }
        st.active = has_steering;
        st.started_at
    });

    let header_text = if queue.paused {
        format!("排队已暂停（{} 条）· 发送新消息后继续", queue.items.len())
    } else {
        format!("排队 · {}", queue.items.len())
    };

    let header_color = if queue.paused {
        palette.status_warning
    } else {
        palette.text_secondary
    };

    let on_key = kbd.on_key_down;
    let on_move = kbd.on_mouse_move;
    let kbd_active = !exiting && kbd.kbd_active;
    let mut list = div()
        .id("composer-queue-bar-rneha")
        .test_support()
        .a11y_region("composer-queue-bar-rneha", "排队消息栏")
        .relative()
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col();
    if !exiting {
        list = list
            .track_focus(&kbd.focus_handle)
            .tab_index(0)
            .on_key_down(move |ev, w, cx| (on_key)(ev, w, cx))
            .on_mouse_move(move |ev, w, cx| (on_move)(ev, w, cx));
    }

    let mut header_row = apply_scale(div(), scale::CAPTION_MEDIUM)
        .h(height::INLINE)
        .px(space::TIGHT)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::INLINE)
        .text_color(header_color)
        .child(SharedString::from(header_text));

    if !queue.paused {
        let hdr_p = transition(
            TransitionId::from(SharedString::from(format!("queue-hdr-steer-{session_id}"))),
            if has_steering { 1.0_f32 } else { 0.0_f32 },
            Transition::new(if reduce_motion {
                Duration::ZERO
            } else {
                Duration::from_millis(200)
            })
            .ease(motion::ease_out()),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let idle_op = (1.0 - hdr_p * 1.35).clamp(0.0, 1.0);
        let idle_y = px(motion::snap_device_px(-6.0 * hdr_p, scale_factor));
        let steer_op = ((hdr_p - 0.18) / 0.82).clamp(0.0, 1.0);
        let steer_y = px(motion::snap_device_px(6.0 * (1.0 - hdr_p), scale_factor));

        let mut status_slot = div()
            .id(SharedString::from(format!(
                "queue-status-quwte-{session_id}"
            )))
            .test_support()
            .relative()
            .h(px(16.0))
            .min_w(px(56.0))
            .overflow_hidden()
            .flex_shrink_0();

        if idle_op > 0.01 {
            status_slot = status_slot.child(
                apply_scale(div(), scale::CAPTION)
                    .absolute()
                    .right_0()
                    .top(idle_y)
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .whitespace_nowrap()
                    .opacity(idle_op)
                    .text_color(palette.text_secondary)
                    .child(cjk_inline_label("消息队列")),
            );
        }

        if steer_op > 0.01 {
            status_slot = status_slot.child(
                div()
                    .absolute()
                    .right_0()
                    .top(steer_y)
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .whitespace_nowrap()
                    .opacity(steer_op)
                    .child(render_running_light_label_with_scale(
                        "打断中",
                        has_steering && !reduce_motion && !exiting,
                        hdr_started_at,
                        palette.text_secondary,
                        palette.text_primary,
                        scale::CAPTION_MEDIUM,
                        window,
                        cx,
                    )),
            );
        }

        header_row = header_row.child(status_slot);
    }

    list = list.child(header_row);

    let flip_scope = SharedString::from(session_id.to_owned());
    let mut active_spec: Option<KbdDynamicSpec> = None;

    for (index, item) in queue.items.iter().enumerate() {
        let iid = item.id.clone();
        let is_steering = item.is_steering();
        let is_failed = item.status == "failed";

        let preview = if item.text.trim().is_empty() {
            "图片消息"
        } else {
            &item.text
        };
        let display_label = if is_failed {
            SharedString::from(format!("投递失败 · {preview}"))
        } else {
            SharedString::from(preview.to_owned())
        };

        let row_anchor = window.use_keyed_state(
            SharedString::from(format!("queue-row-anchor-{iid}")),
            cx,
            |_, _| SteerPhaseAnchor {
                active: is_steering,
                started_at: now,
            },
        );
        let row_started_at = row_anchor.update(cx, |st, _| {
            if is_steering && !st.active {
                st.started_at = now;
            }
            st.active = is_steering;
            st.started_at
        });

        let morph_raw = transition(
            TransitionId::from(SharedString::from(format!("queue-row-morph-{iid}"))),
            if is_steering { 1.0_f32 } else { 0.0_f32 },
            Transition::new(if reduce_motion {
                Duration::ZERO
            } else {
                Duration::from_millis(192)
            }),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let morph_eased = motion::ease_out()(morph_raw);

        let loader_tr = if reduce_motion {
            Transition::new(Duration::ZERO)
        } else if is_steering {
            Transition::new(Duration::from_millis(285)).ease(delayed_spring(45.0, 240.0))
        } else {
            Transition::new(Duration::from_millis(160)).ease(motion::ease_out())
        };
        let loader_t = transition(
            TransitionId::from(SharedString::from(format!("queue-row-loader-{iid}"))),
            if is_steering { 1.0_f32 } else { 0.0_f32 },
            loader_tr,
            window,
            cx,
        );

        let can_reorder = !is_steering && item.status == "pending" && item.delivery == "queue";
        let pos_in_queue = queued_ids.iter().position(|x| x == &iid);
        let slots = queue_item_action_slots(item, &queued_ids);
        let is_selected_row = kbd_active && kbd.selected_id.as_deref() == Some(iid.as_str());
        if is_selected_row {
            if let Some(act) = kbd.action.filter(|a| slots.contains(a)) {
                let tone = if act == QueueRowAction::Delete {
                    KbdTone::Danger
                } else {
                    KbdTone::Neutral
                };
                active_spec = Some(
                    KbdDynamicSpec::control(
                        format!("act-{iid}-{act:?}"),
                        KbdRailPlacement::BottomCenter,
                    )
                    .with_tone(tone),
                );
            } else {
                active_spec = Some(KbdDynamicSpec::row(format!("row-{iid}")).with_radius(4.0));
            }
        }

        let mut actions_wrap = div()
            .relative()
            .h(height::INLINE)
            .flex()
            .items_center()
            .justify_end()
            .flex_shrink_0();

        let show_buttons = is_failed || morph_raw < 0.99;
        if show_buttons {
            let mut actions = div()
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .flex_shrink_0();

            if can_reorder
                && queued_ids.len() > 1
                && let Some(pos) = pos_in_queue
            {
                let reorder_op = (1.0 - morph_eased).clamp(0.0, 1.0);
                if pos > 0 {
                    let reorder_up = Rc::clone(&cb.on_reorder);
                    let mut next_ids = queued_ids.clone();
                    next_ids.swap(pos, pos - 1);
                    let up_id = SharedString::from(format!("queue-move-up-{iid}"));
                    let tr = kbd.tracker.clone();
                    let key = SharedString::from(format!("act-{iid}-{:?}", QueueRowAction::MoveUp));
                    actions = actions.child(
                        div()
                            .id(up_id.clone())
                            .test_support()
                            .a11y_button(up_id.clone(), "上移排队消息")
                            .desktop_tooltip(up_id, "上移")
                            .tab_index(0)
                            .opacity(reorder_op)
                            .w(height::INLINE)
                            .h(height::INLINE)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| {
                                if kbd_active || is_steering {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                if !is_steering && !exiting {
                                    (reorder_up)(version, next_ids.clone(), w, cx);
                                }
                            })
                            .on_prepaint(move |bounds, _, _| {
                                if !exiting {
                                    tr.set(key.clone(), bounds);
                                }
                            })
                            .child(
                                Icon::new(IconName::ChevronUp)
                                    .size(icon::SM)
                                    .text_color(palette.text_muted),
                            ),
                    );
                }
                if pos + 1 < queued_ids.len() {
                    let reorder_down = Rc::clone(&cb.on_reorder);
                    let mut next_ids = queued_ids.clone();
                    next_ids.swap(pos, pos + 1);
                    let down_id = SharedString::from(format!("queue-move-down-{iid}"));
                    let tr = kbd.tracker.clone();
                    let key =
                        SharedString::from(format!("act-{iid}-{:?}", QueueRowAction::MoveDown));
                    actions = actions.child(
                        div()
                            .id(down_id.clone())
                            .test_support()
                            .a11y_button(down_id.clone(), "下移排队消息")
                            .desktop_tooltip(down_id, "下移")
                            .tab_index(0)
                            .opacity(reorder_op)
                            .w(height::INLINE)
                            .h(height::INLINE)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| {
                                if kbd_active || is_steering {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                if !is_steering && !exiting {
                                    (reorder_down)(version, next_ids.clone(), w, cx);
                                }
                            })
                            .on_prepaint(move |bounds, _, _| {
                                if !exiting {
                                    tr.set(key.clone(), bounds);
                                }
                            })
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size(icon::SM)
                                    .text_color(palette.text_muted),
                            ),
                    );
                }
            }

            if is_failed || item.status == "pending" || is_steering {
                let p0 = if is_failed {
                    0.0
                } else {
                    stagger_progress(morph_raw, 0.0, 160.0, 192.0)
                };
                let p1 = if is_failed {
                    0.0
                } else {
                    stagger_progress(morph_raw, 18.0, 160.0, 192.0)
                };
                let p2 = if is_failed {
                    0.0
                } else {
                    stagger_progress(morph_raw, 32.0, 160.0, 192.0)
                };

                let action_fn = Rc::clone(&cb.on_steer);
                let iid_act = iid.clone();
                let item_for_edit = item.clone();
                let edit_fn = Rc::clone(&cb.on_edit);
                let iid_del = iid.clone();
                let del_fn = Rc::clone(&cb.on_delete);
                let pri_id = SharedString::from(format!("queue-steer-btn-{iid}"));
                let pri_tip = "立即发送";
                let edit_id = SharedString::from(format!("queue-edit-btn-{iid}"));
                let del_id = SharedString::from(format!("queue-delete-btn-{iid}"));

                let tr_pri = kbd.tracker.clone();
                let key_pri = SharedString::from(format!("act-{iid}-{:?}", QueueRowAction::Steer));
                let tr_edit = kbd.tracker.clone();
                let key_edit = SharedString::from(format!("act-{iid}-{:?}", QueueRowAction::Edit));
                let tr_del = kbd.tracker.clone();
                let key_del = SharedString::from(format!("act-{iid}-{:?}", QueueRowAction::Delete));

                if !is_failed {
                    let s0 = (1.0 - 0.26 * p0).clamp(0.74, 1.0);
                    let dx0 = px(motion::snap_device_px(20.0 * p0, scale_factor));
                    actions = actions.child(
                        div()
                            .id(pri_id.clone())
                            .test_support()
                            .a11y_button(pri_id.clone(), pri_tip)
                            .desktop_tooltip(pri_id, pri_tip)
                            .tab_index(0)
                            .relative()
                            .left(dx0)
                            .opacity((1.0 - p0).clamp(0.0, 1.0))
                            .w(height::INLINE)
                            .h(height::INLINE)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| {
                                if kbd_active || is_steering {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                if !is_steering && !exiting {
                                    (action_fn)(iid_act.clone(), version, w, cx);
                                }
                            })
                            .on_prepaint(move |bounds, _, _| {
                                if !is_steering && !exiting {
                                    tr_pri.set(key_pri.clone(), bounds);
                                }
                            })
                            .child(
                                Icon::new(IconName::ArrowUp)
                                    .size(px(18.0))
                                    .text_color(palette.text_secondary)
                                    .transform(Transformation::scale(size(s0, s0))),
                            ),
                    );
                }

                let s1 = (1.0 - 0.26 * p1).clamp(0.74, 1.0);
                let dx1 = px(motion::snap_device_px(12.0 * p1, scale_factor));
                let s2 = (1.0 - 0.26 * p2).clamp(0.74, 1.0);
                actions = actions
                    .child(
                        div()
                            .id(edit_id.clone())
                            .test_support()
                            .a11y_button(edit_id.clone(), "编辑排队消息")
                            .desktop_tooltip(edit_id, "编辑")
                            .tab_index(0)
                            .relative()
                            .left(dx1)
                            .opacity((1.0 - p1).clamp(0.0, 1.0))
                            .w(height::INLINE)
                            .h(height::INLINE)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| {
                                if kbd_active || is_steering {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                if !is_steering && !exiting {
                                    (edit_fn)(item_for_edit.clone(), version, w, cx);
                                }
                            })
                            .on_prepaint(move |bounds, _, _| {
                                if !is_steering && !exiting {
                                    tr_edit.set(key_edit.clone(), bounds);
                                }
                            })
                            .child(
                                Icon::new(IconName::Pencil)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary)
                                    .transform(Transformation::scale(size(s1, s1))),
                            ),
                    )
                    .child(
                        div()
                            .id(del_id.clone())
                            .test_support()
                            .a11y_button(del_id.clone(), "删除排队消息")
                            .desktop_tooltip(del_id, "删除")
                            .tab_index(0)
                            .opacity((1.0 - p2).clamp(0.0, 1.0))
                            .w(height::INLINE)
                            .h(height::INLINE)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| {
                                if kbd_active || is_steering {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                if !is_steering && !exiting {
                                    (del_fn)(iid_del.clone(), version, w, cx);
                                }
                            })
                            .on_prepaint(move |bounds, _, _| {
                                if !is_steering && !exiting {
                                    tr_del.set(key_del.clone(), bounds);
                                }
                            })
                            .child(
                                Icon::new(IconName::Trash)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary)
                                    .transform(Transformation::scale(size(s2, s2))),
                            ),
                    );
            }

            actions_wrap = actions_wrap.child(actions);
        }

        if !is_failed && loader_t > 0.01 {
            let loader_el = render_steer_ring_loader(
                SharedString::from(format!("queue-steer-loader-{iid}")),
                loader_t,
                is_steering && !exiting,
                row_started_at,
                palette,
                window,
                cx,
            );
            if show_buttons {
                actions_wrap = actions_wrap.child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .w(height::INLINE)
                        .h(height::INLINE)
                        .child(loader_el),
                );
            } else {
                actions_wrap = actions_wrap.child(loader_el);
            }
        }

        let lead_slot = if is_failed {
            div()
                .w(px(14.0))
                .h(px(14.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::GripVertical)
                        .size(px(14.0))
                        .text_color(palette.text_muted),
                )
        } else {
            let grip_op = (1.0 - morph_eased * 1.35).clamp(0.0, 1.0);
            let grip_s = (1.0 - 0.28 * morph_eased).clamp(0.72, 1.0);
            let arrow_op = ((morph_eased - 0.15) / 0.85).clamp(0.0, 1.0);
            let arrow_s = (0.72 + 0.28 * morph_eased).clamp(0.72, 1.0);
            let mut slot = div().relative().w(px(14.0)).h(px(14.0)).flex_shrink_0();
            if grip_op > 0.01 {
                slot = slot.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(grip_op)
                        .child(
                            Icon::new(IconName::GripVertical)
                                .size(px(14.0))
                                .text_color(palette.text_muted)
                                .transform(Transformation::scale(size(grip_s, grip_s))),
                        ),
                );
            }
            if arrow_op > 0.01 {
                slot = slot.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(arrow_op)
                        .child(render_corner_down_right_icon(
                            14.0,
                            palette.accent_ink,
                            arrow_s,
                        )),
                );
            }
            slot
        };

        let is_newly_added =
            !exiting && !reduce_motion && motion_props.newly_added_ids.contains(&iid);
        let row_enter_state = window.use_keyed_state(
            SharedString::from(format!("queue-row-enter-{session_id}-{iid}")),
            cx,
            |_, _| QueueRowEnterAnim {
                started_at: now,
                animate: is_newly_added,
            },
        );
        let (row_opacity, enter_dy) = if reduce_motion {
            (1.0_f32, px(0.0))
        } else {
            let anim = *row_enter_state.read(cx);
            if !anim.animate {
                (1.0_f32, px(0.0))
            } else {
                let dur = motion::FLIP_ENTER.as_secs_f32().max(0.001);
                let elapsed = now.saturating_duration_since(anim.started_at).as_secs_f32();
                let raw = (elapsed / dur).clamp(0.0, 1.0);
                if raw < 1.0 {
                    window.request_animation_frame();
                } else {
                    row_enter_state.update(cx, |st, _| st.animate = false);
                }
                let eased = motion::ease_out()(raw);
                (
                    eased,
                    px(motion::snap_device_px(6.0 * (1.0 - eased), scale_factor)),
                )
            }
        };

        let flip_y = if exiting {
            px(0.0)
        } else {
            px(motion::snap_device_px(
                f32::from(motion::flip_row_offset_y(
                    "composer-queue",
                    &iid,
                    &flip_scope,
                    height::CONTROL * index as f32,
                    window,
                    cx,
                )),
                scale_factor,
            ))
        };
        let tr_row = kbd.tracker.clone();
        let row_key = SharedString::from(format!("row-{iid}"));
        list = list.child(
            div()
                .id(SharedString::from(format!("queue-item-row-{iid}")))
                .test_support()
                .relative()
                .top(flip_y + enter_dy)
                .opacity(row_opacity)
                .h(height::CONTROL)
                .pl(space::TIGHT)
                .pr(space::MICRO)
                .border_t_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .on_prepaint(move |bounds, _, _| {
                    if !exiting {
                        tr_row.set(row_key.clone(), bounds);
                    }
                })
                .child(
                    apply_scale(div(), scale::UI)
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(space::DETAIL)
                        .child(lead_slot)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label(display_label)),
                        ),
                )
                .child(actions_wrap),
        );
    }

    if !exiting {
        list = list.child(render_gliding_dynamic_indicator(
            "composer-queue",
            kbd.kbd_style,
            active_spec,
            kbd.tracker,
            palette,
            window,
            cx,
        ));
    }

    Some(list.into_any_element())
}

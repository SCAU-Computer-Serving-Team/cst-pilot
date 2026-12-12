use std::cell::RefCell;
use std::panic::Location;
use std::rc::Rc;

use cst_client::{ClientHandle, DraftKey, OutboxItem, OutboxItemState};
use cst_tui::{CellBuffer, CellColor as Color, CellModifier as Modifier, RowRenderMeta, TuiPopup};
use cst_tui::{
    MIN_TUI_COLS, MIN_TUI_ROWS, ResolvedTuiTheme, Rgb, TuiEngine, TuiPalette, TuiRenderContext,
};
use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, FocusHandle,
    FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    IntoElement, LayoutId, Pixels, Point, SharedString, Size, Style, TextAlign, TextRun, Window,
    bounds, fill, point, px, rgb, size,
};
use unicode_width::UnicodeWidthStr;

use crate::theme::smooth_scroll::{SmoothScrollPhysics, is_high_res_line_pulse};
use crate::tui::TuiView;
use crate::tui::metrics::{
    CellDrawClass, CellMetrics, build_cjk_font, build_mono_font, classify_cell_symbol,
};

use super::shape_cache::{RowRunKey, ShapeEnvironment, ViewportShapeCache};

#[derive(Clone, Debug, PartialEq, Eq)]
struct FrameKey {
    grid: (u16, u16),
    draft_key: DraftKey,
    draft_revision: u64,
    snapshot_revision: u64,
    interaction_revision: u64,
    appearance: ResolvedTuiTheme,
    size: u16,
    focused: bool,
    blink: bool,
    animations_frozen: bool,
    copied_feedback_active: bool,
    brand_frame: Option<u128>,
}

/// Interruptible vsync-driven smooth scroll state using the shared critically damped spring
/// with instant direction reversal and bounded rapid-flick wheel acceleration.
pub struct SmoothScrollState {
    pub active: bool,
    pub current_rows: f64,
    pub target_rows: f64,
    pub velocity_rows: f64,
    pub popup_accum: f32,
    physics: SmoothScrollPhysics,
}

impl SmoothScrollState {
    pub fn new() -> Self {
        Self {
            active: false,
            current_rows: 0.0,
            target_rows: 0.0,
            velocity_rows: 0.0,
            popup_accum: 0.0,
            physics: SmoothScrollPhysics::new(),
        }
    }

    fn sync_from_physics(&mut self) {
        self.active = self.physics.active;
        self.current_rows = self.physics.current;
        self.target_rows = self.physics.target;
        self.velocity_rows = self.physics.velocity;
    }

    pub fn cancel(&mut self) {
        self.physics.cancel();
        self.sync_from_physics();
    }

    /// Integrates one discrete mouse-wheel notch into the critically damped spring target.
    /// Single notches stay 1:1 precise; rapid same-direction flicks smoothly accelerate up to 2.6x;
    /// high-resolution free-spin wheels keep 1:1 precision without streak boost;
    /// reversing direction immediately cancels prior momentum with zero lag.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_wheel_lines(
        &mut self,
        now: std::time::Instant,
        delta_rows: f64,
        engine_visual_rows: f64,
        max_visual_rows: f64,
        viewport_rows: usize,
        cell_h: f32,
    ) -> f64 {
        self.on_wheel_lines_configured(
            now,
            delta_rows,
            engine_visual_rows,
            max_visual_rows,
            viewport_rows,
            cell_h,
            1.0,
            1.0 / 120.0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_wheel_lines_configured(
        &mut self,
        now: std::time::Instant,
        delta_rows: f64,
        engine_visual_rows: f64,
        max_visual_rows: f64,
        viewport_rows: usize,
        cell_h: f32,
        scale_factor: f32,
        dt0: f64,
    ) -> f64 {
        let max_lead = (viewport_rows as f64 * 1.8).max(24.0);
        let eps = (0.5 / (f64::from(cell_h.max(1.0)) * f64::from(scale_factor.max(1.0))))
            .clamp(0.004, 0.015);
        let wheel_dt = self
            .physics
            .last_wheel_at
            .map_or(1.0, |t| now.saturating_duration_since(t).as_secs_f64());
        let high_res = is_high_res_line_pulse(-(delta_rows as f32), wheel_dt);
        let next = self.physics.on_wheel_delta_configured_at(
            now,
            delta_rows,
            engine_visual_rows,
            max_visual_rows,
            max_lead,
            eps,
            dt0,
            high_res,
        );
        self.sync_from_physics();
        next
    }

    /// Advances the spring by one display vsync interval.
    /// Returns `Some((next_visual_rows, request_another_frame))` when active.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn advance_frame(
        &mut self,
        now: std::time::Instant,
        max_visual_rows: f64,
        cell_h: f32,
    ) -> Option<(f64, bool)> {
        self.advance_frame_scaled(now, max_visual_rows, cell_h, 1.0)
    }

    pub fn advance_frame_scaled(
        &mut self,
        now: std::time::Instant,
        max_visual_rows: f64,
        cell_h: f32,
        scale_factor: f32,
    ) -> Option<(f64, bool)> {
        let eps = (0.5 / (f64::from(cell_h.max(1.0)) * f64::from(scale_factor.max(1.0))))
            .clamp(0.004, 0.015);
        let res = self
            .physics
            .advance_frame_at(now, max_visual_rows, eps, 0.55);
        self.sync_from_physics();
        res
    }

    /// Launches a critically damped spring directly toward `target_rows` (e.g. clicking the
    /// scroll-to-bottom badge), interruptible immediately by user wheel/key/drag input.
    #[allow(clippy::too_many_arguments)]
    pub fn animate_to_rows(
        &mut self,
        now: std::time::Instant,
        current_rows: f64,
        target_rows: f64,
        max_visual_rows: f64,
        cell_h: f32,
        scale_factor: f32,
        dt0: f64,
    ) -> Option<f64> {
        let eps = (0.5 / (f64::from(cell_h.max(1.0)) * f64::from(scale_factor.max(1.0))))
            .clamp(0.004, 0.015);
        let next = self.physics.animate_to_configured_at(
            now,
            current_rows,
            target_rows,
            max_visual_rows,
            eps,
            dt0,
        );
        self.sync_from_physics();
        next
    }
}

impl Default for SmoothScrollState {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared mutable cache owned by `TuiView` and borrowed synchronously by `TuiViewportElement`
/// during `prepaint` and `paint` without ever re-entering GPUI `Entity::update` or `cx.notify`.
pub struct TuiRenderCache {
    pub engine: TuiEngine,
    pub smooth_scroll: SmoothScrollState,
    pub draft_key: Option<DraftKey>,
    pub metrics: Option<CellMetrics>,
    metrics_font: Option<(SharedString, usize)>,
    frame_key: Option<FrameKey>,
    shape_cache: RefCell<ViewportShapeCache>,
    conv_row_spans: RefCell<Vec<(usize, f32, f32)>>,
    scroll_badge_bounds: RefCell<Option<Bounds<Pixels>>>,
    pub last_bounds: Bounds<Pixels>,
    pub grid_origin: Point<Pixels>,
    pub cols: u16,
    pub rows: u16,
    pub resolved_theme: ResolvedTuiTheme,
    pub font_size_px: f32,
}

impl TuiRenderCache {
    pub fn new() -> Self {
        Self {
            engine: TuiEngine::new(80, 24),
            smooth_scroll: SmoothScrollState::new(),
            draft_key: None,
            metrics: None,
            metrics_font: None,
            frame_key: None,
            shape_cache: RefCell::default(),
            conv_row_spans: RefCell::default(),
            scroll_badge_bounds: RefCell::default(),
            last_bounds: Bounds::default(),
            grid_origin: point(px(0.0), px(0.0)),
            cols: 80,
            rows: 24,
            resolved_theme: ResolvedTuiTheme::Dark,
            font_size_px: f32::from(cst_client::DEFAULT_TUI_FONT_SIZE),
        }
    }

    pub fn sync_draft(&mut self, key: DraftKey, draft: &cst_client::ComposerDraft, revision: u64) {
        if self.draft_key.as_ref() != Some(&key) {
            let promoted_from_home_send = matches!(self.draft_key, Some(DraftKey::NewSession))
                && matches!(key, DraftKey::Session(_))
                && self.engine.has_pending_optimistic_send();
            self.smooth_scroll.cancel();
            if !promoted_from_home_send {
                self.engine.reset_session_surface();
                if matches!(key, DraftKey::NewSession) {
                    self.engine.reset_branding_clock();
                }
            }
            self.draft_key = Some(key);
            self.engine.editor.sync_from_draft(draft, revision);
        } else if self.engine.editor.last_synced_edit_rev != revision {
            self.engine.editor.sync_from_draft(draft, revision);
        }
    }

    fn has_modal_popup(&self) -> bool {
        self.engine.popup.as_ref().is_some_and(|p| {
            !matches!(
                p,
                TuiPopup::SlashCompletion { .. } | TuiPopup::FileCompletion { .. }
            )
        })
    }

    pub fn hit_scroll_badge(&self, pos: Point<Pixels>) -> bool {
        self.scroll_badge_bounds
            .borrow()
            .is_some_and(|rect| rect.contains(&pos))
    }

    /// Maps a point inside the conversation viewport to `(col, cached_conv_line_idx)` using
    /// the exact pixel spans painted for `conv_visible_rows`.
    pub fn point_to_conv_line(&self, pos: Point<Pixels>) -> Option<(u16, usize)> {
        if self.engine.popup.is_some() || !self.last_bounds.contains(&pos) {
            return None;
        }
        let m = self.metrics?;
        let cw = f32::from(m.cell_w);
        let ch = f32::from(m.cell_h);
        if cw <= 0.0 || ch <= 0.0 {
            return None;
        }
        let rel_x = f32::from(pos.x - self.grid_origin.x);
        let rel_y = f32::from(pos.y - self.grid_origin.y);
        if rel_x < 0.0 || rel_y < 0.0 {
            return None;
        }
        let conv = self.engine.conv_rect();
        if conv.height == 0 {
            return None;
        }
        let conv_top_px = f32::from(conv.y) * ch;
        let conv_bot_px = f32::from(conv.bottom()) * ch;
        if rel_y < conv_top_px || rel_y >= conv_bot_px {
            return None;
        }
        let col = (rel_x / cw).floor() as u16;
        if col >= self.cols {
            return None;
        }
        let spans = self.conv_row_spans.borrow();
        let line_idx = spans
            .iter()
            .find(|&&(_, top, bot)| rel_y >= top && rel_y < bot)
            .map(|&(idx, _, _)| idx)
            .or_else(|| {
                spans
                    .first()
                    .filter(|&&(_, top, _)| rel_y < top)
                    .map(|&(idx, _, _)| idx)
            })
            .or_else(|| spans.last().map(|&(idx, _, _)| idx))?;
        Some((col, line_idx))
    }

    /// Clamped version of `point_to_conv_line` used while drag-selecting text so moving the
    /// cursor slightly above or below the conversation pane extends selection smoothly.
    pub fn point_to_conv_line_clamped(&self, pos: Point<Pixels>) -> Option<(u16, usize)> {
        if self.has_modal_popup() {
            return None;
        }
        let m = self.metrics?;
        let cw = f32::from(m.cell_w);
        if cw <= 0.0 {
            return None;
        }
        let rel_x = f32::from(pos.x - self.grid_origin.x).max(0.0);
        let rel_y = f32::from(pos.y - self.grid_origin.y);
        let col = ((rel_x / cw).floor() as u16).min(self.cols.saturating_sub(1));
        let spans = self.conv_row_spans.borrow();
        let line_idx = spans
            .iter()
            .find(|&&(_, top, bot)| rel_y >= top && rel_y < bot)
            .map(|&(idx, _, _)| idx)
            .or_else(|| {
                spans
                    .first()
                    .filter(|&&(_, top, _)| rel_y < top)
                    .map(|&(idx, _, _)| idx)
            })
            .or_else(|| spans.last().map(|&(idx, _, _)| idx))?;
        Some((col, line_idx))
    }

    /// Maps window logical coordinates to `(col, row)` inside the rendered Ratatui buffer,
    /// accounting for vertically centered composer lines and the 6px completion offset.
    pub fn point_to_cell(&self, pos: Point<Pixels>) -> Option<(u16, u16)> {
        if !self.last_bounds.contains(&pos) {
            return None;
        }
        let m = self.metrics?;
        let cw = f32::from(m.cell_w);
        let ch = f32::from(m.cell_h);
        if cw <= 0.0 || ch <= 0.0 {
            return None;
        }
        let rel_x = f32::from(pos.x - self.grid_origin.x);
        let rel_y = f32::from(pos.y - self.grid_origin.y);
        if rel_x < 0.0 || rel_y < 0.0 {
            return None;
        }
        let col = (rel_x / cw).floor() as u16;
        let conv = self.engine.conv_rect();
        let ed = self.engine.editor_rect();
        let comp = self.engine.completion_rect();
        let scale = m.scale_factor;
        let snap = |v: f32| (v * scale).round() / scale;
        let comp_offset_px = if comp.height > 0 {
            snap(6.0).min(ch * 0.35)
        } else {
            0.0
        };
        let conv_top_px = f32::from(conv.y) * ch;
        let conv_bot_px = f32::from(conv.bottom()) * ch;
        let ed_top_px = f32::from(ed.y) * ch;
        let ed_bot_px = f32::from(ed.bottom()) * ch;
        let comp_top_px = f32::from(comp.y) * ch + comp_offset_px;
        let comp_bot_px = f32::from(comp.bottom()) * ch + comp_offset_px;

        let row = if !self.has_modal_popup()
            && conv.height > 0
            && rel_y >= conv_top_px
            && rel_y < conv_bot_px
        {
            let sub_px = snap(self.engine.scroll_sub_row() * ch);
            let mapped = ((rel_y + sub_px) / ch).floor() as u16;
            mapped.min(conv.bottom().saturating_sub(1))
        } else if ed.height > 0 && rel_y >= ed_top_px && rel_y < ed_bot_px {
            let half_ch = snap(ch * 0.5);
            let inner_rows = ed.height.saturating_sub(1).max(1);
            let local_y = (rel_y - ed_top_px - half_ch).max(0.0);
            ed.y + ((local_y / ch).floor() as u16).min(inner_rows.saturating_sub(1))
        } else if comp.height > 0 && rel_y >= comp_top_px && rel_y < comp_bot_px {
            let local_y = (rel_y - comp_top_px).max(0.0);
            comp.y + ((local_y / ch).floor() as u16).min(comp.height.saturating_sub(1))
        } else {
            (rel_y / ch).floor() as u16
        };
        if col < self.cols && row < self.rows {
            Some((col, row))
        } else {
            None
        }
    }

    /// Projects a virtual text offset onto the active input target in the current frame.
    pub fn ime_window_bounds(&self, offset: usize) -> Option<Bounds<Pixels>> {
        let m = self.metrics?;
        if matches!(
            self.engine.tree_panel.as_ref().map(|p| &p.modal),
            Some(cst_tui::TreeModalState::CustomSummaryInput { .. })
        ) {
            let cx = f32::from(self.last_bounds.origin.x)
                + f32::from(self.last_bounds.size.width) * 0.5
                - 180.0;
            let cy = f32::from(self.last_bounds.origin.y)
                + f32::from(self.last_bounds.size.height) * 0.5;
            return Some(bounds(point(px(cx), px(cy)), size(m.cell_w, m.cell_h)));
        }
        let pos = self.engine.ime_position(offset)?;
        let ch = f32::from(m.cell_h);
        let ed = self.engine.editor_rect();
        let half_shift = if !self.has_modal_popup() && pos.y >= ed.y && pos.y < ed.bottom() {
            (ch * 0.5 * m.scale_factor).round() / m.scale_factor
        } else {
            0.0
        };
        let x = self.grid_origin.x + px(f32::from(m.cell_w) * f32::from(pos.x));
        let y = self.grid_origin.y + px(ch * f32::from(pos.y) + half_shift);
        Some(bounds(point(x, y), size(m.cell_w, m.cell_h)))
    }
}

impl Default for TuiRenderCache {
    fn default() -> Self {
        Self::new()
    }
}

pub struct TuiViewportElement {
    pub view: Entity<TuiView>,
    pub focus_handle: FocusHandle,
    pub cache: Rc<RefCell<TuiRenderCache>>,
    pub client: ClientHandle,
    pub mono_family: SharedString,
    pub ui_family: SharedString,
    pub resolved_theme: ResolvedTuiTheme,
    pub font_size_u16: u16,
    pub animations_frozen: bool,
    pub cursor_blink_on: bool,
}

pub struct TuiPrepaintState {
    hitbox: Hitbox,
    metrics: CellMetrics,
    grid_origin: Point<Pixels>,
    palette: TuiPalette,
    focused: bool,
}

impl IntoElement for TuiViewportElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TuiViewportElement {
    type RequestLayoutState = ();
    type PrepaintState = TuiPrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("tui-viewport-canvas".into()))
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: Size::full(),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        element_bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(element_bounds, HitboxBehavior::Normal);
        let focused = self.focus_handle.is_focused(window);
        let scale = window.scale_factor().max(1.0);
        let font_size_px = f32::from(self.font_size_u16);

        let palette = TuiPalette::for_mode(self.resolved_theme);
        let mut cache = self.cache.borrow_mut();

        let font_key = (
            self.mono_family.clone(),
            window.text_system().font_generation(),
        );
        let metrics = match cache.metrics {
            Some(m)
                if m.matches(font_size_px, scale)
                    && cache.metrics_font.as_ref() == Some(&font_key) =>
            {
                m
            }
            _ => {
                let measured = CellMetrics::measure(font_size_px, &self.mono_family, window);
                cache.metrics = Some(measured);
                cache.metrics_font = Some(font_key);
                measured
            }
        };

        let pad_base_x = 16.0_f32;
        let pad_base_y = 16.0_f32;
        let avail_w = (f32::from(element_bounds.size.width) - pad_base_x * 2.0).max(0.0);
        let avail_h = (f32::from(element_bounds.size.height) - pad_base_y * 2.0).max(0.0);
        let cw = f32::from(metrics.cell_w).max(1.0);
        let ch = f32::from(metrics.cell_h).max(1.0);
        let cols = ((avail_w / cw).floor() as u16).max(MIN_TUI_COLS);
        let rows = ((avail_h / ch).floor() as u16).max(MIN_TUI_ROWS);

        let leftover_x = (f32::from(element_bounds.size.width) - f32::from(cols) * cw).max(0.0);
        let leftover_y = (f32::from(element_bounds.size.height) - f32::from(rows) * ch).max(0.0);
        // Snap grid origin to physical pixel boundary
        let origin_x =
            ((f32::from(element_bounds.origin.x) + leftover_x * 0.5) * scale).round() / scale;
        let origin_y =
            ((f32::from(element_bounds.origin.y) + leftover_y * 0.5) * scale).round() / scale;
        let grid_origin = point(px(origin_x), px(origin_y));

        let grid_changed = cache.cols != cols || cache.rows != rows;
        cache.last_bounds = element_bounds;
        cache.grid_origin = grid_origin;
        cache.cols = cols;
        cache.rows = rows;
        cache.resolved_theme = self.resolved_theme;
        cache.font_size_px = font_size_px;
        if grid_changed && let Some(hub) = self.client.collection_hub() {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                cst_collect::SeverityLevel::Debug,
                "tui.viewport_resized",
                format!("内置终端字符网格调整为 {cols}x{rows}") => |d| d.with_attributes(
                    cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                        columns: Some(cols),
                        rows: Some(rows),
                        ..Default::default()
                    })
                )
            );
        }

        // Read client snapshot + active session + draft + outbox (all lock-free / fast mutex reads)
        let snapshot = self.client.snapshot();
        let (active_sid, draft_key, draft, edit_rev) = self.client.with_workspace(|ws| {
            let sid = ws.active_session_id().map(str::to_owned);
            let key = sid
                .as_ref()
                .map(|id| DraftKey::Session(id.clone()))
                .unwrap_or(DraftKey::NewSession);
            let draft = ws.draft(&key).cloned().unwrap_or_default();
            let rev = ws.draft_edit_revision(&key);
            (sid, key, draft, rev)
        });
        cache.sync_draft(draft_key.clone(), &draft, edit_rev);

        // Advance critically damped smooth scroll spring at native display refresh rate
        if cache.smooth_scroll.active {
            let max_f = cache.engine.conv_max_visual_top_rows();
            if self.animations_frozen || grid_changed {
                let target = cache.smooth_scroll.target_rows.clamp(0.0, max_f);
                cache.smooth_scroll.cancel();
                cache.smooth_scroll.current_rows = target;
                cache.smooth_scroll.target_rows = target;
                cache.engine.set_scroll_visual_pos_rows(target);
            } else if let Some((next, request_next)) = cache.smooth_scroll.advance_frame_scaled(
                cx.background_executor().now(),
                max_f,
                ch,
                scale,
            ) {
                cache.engine.set_scroll_visual_pos_rows(next);
                if request_next {
                    window.request_animation_frame();
                }
            }
        }

        let active_session = active_sid
            .as_deref()
            .and_then(|sid| snapshot.loaded_sessions.get(sid))
            .map(|arc| arc.as_ref());

        let (has_outbox_items, has_sending_outbox) = self.client.with_outbox(|ob| {
            let items: Vec<OutboxItem> = if let Some(ref sid) = active_sid {
                ob.session_items(sid).to_vec()
            } else {
                ob.home_item().cloned().into_iter().collect()
            };
            let any_sending = items.iter().any(|item| {
                matches!(
                    item.state,
                    OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending
                )
            });
            (!items.is_empty(), any_sending)
        });
        let has_optimistic = cache.engine.has_pending_optimistic_send();
        let tree_spinning = cache
            .engine
            .tree_panel
            .as_ref()
            .is_some_and(|p| p.loading || p.is_navigating());
        let has_messages = has_outbox_items
            || has_optimistic
            || active_session.is_some_and(|s| {
                !s.entries.is_empty()
                    || !s.messages.is_empty()
                    || s.streaming_assistant.is_some()
                    || !s.active_tools.is_empty()
                    || s.compacting
            });
        let is_running = has_sending_outbox
            || has_optimistic
            || tree_spinning
            || active_session
                .is_some_and(|s| s.running || s.compacting || !s.active_tools.is_empty());
        let mut key = FrameKey {
            grid: (cols, rows),
            draft_key,
            draft_revision: edit_rev,
            snapshot_revision: snapshot.revision,
            interaction_revision: cache.engine.local_state_rev,
            appearance: self.resolved_theme,
            size: self.font_size_u16,
            focused,
            blink: self.cursor_blink_on,
            animations_frozen: self.animations_frozen,
            copied_feedback_active: cache.engine.active_copied_key().is_some(),
            brand_frame: cache.engine.branding_frame_key(
                has_messages,
                is_running,
                self.animations_frozen,
            ),
        };
        if cache.frame_key.as_ref() == Some(&key) {
            return TuiPrepaintState {
                hitbox,
                metrics,
                grid_origin,
                palette,
                focused,
            };
        }

        let outbox_items: Vec<OutboxItem> = self.client.with_outbox(|ob| {
            if let Some(ref sid) = active_sid {
                ob.session_items(sid).to_vec()
            } else {
                ob.home_item().cloned().into_iter().collect()
            }
        });

        let cwd = active_session
            .and_then(|session| session.cwd.as_deref())
            .map_or_else(
                || self.client.kit_root().to_string_lossy().into_owned(),
                str::to_owned,
            );
        let render_ctx = TuiRenderContext {
            snapshot: snapshot.as_ref(),
            active_session,
            active_session_id: active_sid.as_deref(),
            draft: &draft,
            outbox_items: &outbox_items,
            cwd: &cwd,
            resolved_theme: self.resolved_theme,
            font_size: self.font_size_u16,
            animations_frozen: self.animations_frozen,
            focused,
            cursor_blink_on: self.cursor_blink_on,
        };

        // Synchronous same-frame Ratatui resize & layout!
        let layout_started = std::time::Instant::now();
        cache.engine.resize_and_render(cols, rows, &render_ctx);
        let layout_ms = layout_started.elapsed().as_millis() as u64;
        if layout_ms >= 25
            && let Some(hub) = self.client.collection_hub()
        {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                cst_collect::SeverityLevel::Warn,
                "tui.layout_stall",
                format!("内置终端单帧排版超过阈值：{layout_ms}ms") => |d| d
                    .with_duration_ms(Some(layout_ms))
                    .with_attributes(cst_collect::CollectedPayload::desktop(
                        cst_collect::DesktopAttributes {
                            columns: Some(cols),
                            rows: Some(rows),
                            frame_duration_ms: Some(layout_ms),
                            ..Default::default()
                        },
                    ))
            );
        }
        key.interaction_revision = cache.engine.local_state_rev;
        cache.frame_key = Some(key);

        TuiPrepaintState {
            hitbox,
            metrics,
            grid_origin,
            palette,
            focused,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        element_bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _ = &prepaint.hitbox;
        // Register Windows IME input handler anchored to `element_bounds` (must run in `paint`)
        window.handle_input(
            &self.focus_handle,
            ElementInputHandler::new(element_bounds, self.view.clone()),
            cx,
        );
        let palette = prepaint.palette;
        let m = prepaint.metrics;
        let origin = prepaint.grid_origin;
        let cw = f32::from(m.cell_w);
        let ch = f32::from(m.cell_h);
        let font_size = px(m.font_size_px);

        // 1. Solid workspace background fill (0px internal corners)
        window.paint_quad(fill(element_bounds, rgb_to_hsla(palette.bg_workspace)));

        let cache = self.cache.borrow();
        let buf = cache.engine.buffer();
        let mut shapes = cache.shape_cache.borrow_mut();
        shapes.update_environment(ShapeEnvironment {
            mono: self.mono_family.clone(),
            cjk: self.ui_family.clone(),
            generation: window.text_system().font_generation(),
            scale_bits: m.scale_factor.to_bits(),
            size_bits: m.font_size_px.to_bits(),
            cell_width_bits: cw.to_bits(),
        });
        let cols = buf.area.width;
        let rows = buf.area.height;
        let conv_rect = cache.engine.conv_rect();
        let editor_rect = cache.engine.editor_rect();
        let comp_rect = cache.engine.completion_rect();
        let is_modal_popup = cache.has_modal_popup();
        let snap = |v: f32| (v * m.scale_factor).round() / m.scale_factor;
        let half_ch = snap(ch * 0.5);
        let pad_v = snap(4.0).min(ch * 0.25);
        let comp_offset_px = if comp_rect.height > 0 {
            snap(6.0).min(ch * 0.35)
        } else {
            0.0
        };

        let conv_start_y = conv_rect.y.min(rows);
        let conv_end_y = conv_rect.bottom().min(rows);

        // 2. Conversation layer clipped to `conv_rect`
        if conv_end_y > conv_start_y {
            if is_modal_popup {
                cache.conv_row_spans.borrow_mut().clear();
                *cache.scroll_badge_bounds.borrow_mut() = None;
                for y in conv_start_y..conv_end_y {
                    let row_y = origin.y + px(f32::from(y) * ch);
                    let prev_row_bg = |col: u16| -> Option<Rgb> {
                        (y > conv_start_y).then(|| resolve_bg_color(buf[(col, y - 1)].bg, palette))
                    };
                    let next_row_bg = |col: u16| -> Option<Rgb> {
                        (y + 1 < conv_end_y)
                            .then(|| resolve_bg_color(buf[(col, y + 1)].bg, palette))
                    };
                    paint_row_bg(
                        buf,
                        y,
                        cols,
                        origin.x,
                        row_y,
                        cw,
                        ch,
                        ch,
                        pad_v,
                        false,
                        element_bounds,
                        palette,
                        &prev_row_bg,
                        &next_row_bg,
                        window,
                    );
                }
                for y in conv_start_y..conv_end_y {
                    let row_y = origin.y + px(f32::from(y) * ch);
                    let meta = cache.engine.row_meta(y);
                    paint_row_content(
                        buf,
                        y,
                        cols,
                        row_y,
                        origin.x,
                        cw,
                        ch,
                        m,
                        meta,
                        palette,
                        &self.mono_family,
                        &self.ui_family,
                        &mut shapes,
                        window,
                        cx,
                    );
                    paint_row_decorations(origin.x, row_y, cw, ch, cols, m, meta, window);
                }
            } else {
                let vis_rows = cache.engine.conv_visible_rows();
                let conv_top_rel = f32::from(conv_start_y) * ch;
                let mut conv_spans: Vec<(usize, f32, f32)> = Vec::with_capacity(vis_rows.len());
                for row in vis_rows {
                    let top_rel = snap(conv_top_rel + row.y_units_rel * (ch * 0.5));
                    let bot_rel = snap(
                        conv_top_rel + (row.y_units_rel + f32::from(row.height_units)) * (ch * 0.5),
                    );
                    conv_spans.push((row.line_idx, top_rel, bot_rel));
                }
                *cache.conv_row_spans.borrow_mut() = conv_spans.clone();

                let top_clipped = vis_rows
                    .first()
                    .is_some_and(|r| r.y_units_rel < -0.01 || r.line_idx > 0);
                let clip_top = if top_clipped {
                    f32::from(origin.y) + f32::from(conv_start_y) * ch
                } else {
                    (f32::from(origin.y) + f32::from(conv_start_y) * ch - pad_v)
                        .max(f32::from(element_bounds.origin.y))
                };
                let clip_bot = f32::from(origin.y) + f32::from(conv_end_y) * ch;
                let conv_clip = bounds(
                    point(element_bounds.origin.x, px(clip_top)),
                    size(
                        element_bounds.size.width,
                        px((clip_bot - clip_top).max(0.0)),
                    ),
                );
                window.with_content_mask(Some(ContentMask { bounds: conv_clip }), |window| {
                    // 2a-1. Card interior fills (`$bg-special`) painted first so vertical padding
                    //       of nested command slots (`$bg-surface`) is never overwritten by neighbors.
                    for (i, row) in vis_rows.iter().enumerate() {
                        if let Some(cb) = row.meta.card_border {
                            let (_, top_rel, bot_rel) = conv_spans[i];
                            let row_y = origin.y + px(top_rel);
                            let rh = (bot_rel - top_rel).max(1.0);
                            let lx = origin.x + px(f32::from(cb.left_col.min(cols)) * cw);
                            let rx = origin.x + px(f32::from(cb.right_col.min(cols)) * cw);
                            let rw = rx - lx;
                            if f32::from(rw) > 0.0 {
                                window.paint_quad(fill(
                                    bounds(point(lx, row_y), size(rw, px(rh))),
                                    rgb_to_hsla(palette.bg_special),
                                ));
                            }
                        }
                    }

                    // 2a-2. Conversation cell background quads (user bands, command slots, selection)
                    for (i, row) in vis_rows.iter().enumerate() {
                        let (_, top_rel, bot_rel) = conv_spans[i];
                        let row_y = origin.y + px(top_rel);
                        let rh = (bot_rel - top_rel).max(1.0);
                        let in_card = row.meta.card_border.is_some();
                        let prev_row_bg = |col: u16| -> Option<Rgb> {
                            (i > 0 && col < vis_rows[i - 1].buffer.area.width).then(|| {
                                resolve_bg_color(vis_rows[i - 1].buffer[(col, 0)].bg, palette)
                            })
                        };
                        let next_row_bg = |col: u16| -> Option<Rgb> {
                            (i + 1 < vis_rows.len() && col < vis_rows[i + 1].buffer.area.width)
                                .then(|| {
                                    resolve_bg_color(vis_rows[i + 1].buffer[(col, 0)].bg, palette)
                                })
                        };
                        paint_row_bg(
                            &row.buffer,
                            0,
                            row.buffer.area.width.min(cols),
                            origin.x,
                            row_y,
                            cw,
                            rh,
                            ch,
                            pad_v,
                            in_card,
                            element_bounds,
                            palette,
                            &prev_row_bg,
                            &next_row_bg,
                            window,
                        );
                    }

                    // 2b. Conversation glyphs, headings, unstretched logo art, rails & card borders
                    let cmd_top_inset = snap(3.0);
                    let row_is_card_cmd = |idx: usize| -> bool {
                        let r = &vis_rows[idx];
                        if r.meta.card_border.is_none() || r.meta.compact_spacer {
                            return false;
                        }
                        let w = r.buffer.area.width.min(cols);
                        (0..w).any(|c| {
                            resolve_bg_color(r.buffer[(c, 0)].bg, palette) == palette.bg_surface
                        })
                    };
                    for (i, row) in vis_rows.iter().enumerate() {
                        let (_, top_rel, bot_rel) = conv_spans[i];
                        let row_y = origin.y + px(top_rel);
                        let rh = (bot_rel - top_rel).max(1.0);
                        if !row.meta.compact_spacer {
                            let text_y = if rh > ch + 2.0 && row_is_card_cmd(i) {
                                if i + 1 < vis_rows.len() && row_is_card_cmd(i + 1) {
                                    // Multi-line command first row: bottom-aligned so line-to-line
                                    // spacing matches `ch` while preserving ~8px top padding inside slot.
                                    row_y + px(snap(rh - ch))
                                } else {
                                    // Single-line command slot: vertically centered inside inset box.
                                    row_y
                                        + px(snap(
                                            cmd_top_inset
                                                + ((rh - cmd_top_inset) - ch).max(0.0) * 0.5,
                                        ))
                                }
                            } else {
                                row_y + px(snap((rh - ch).max(0.0) * 0.5))
                            };
                            paint_row_content(
                                &row.buffer,
                                0,
                                row.buffer.area.width.min(cols),
                                text_y,
                                origin.x,
                                cw,
                                ch,
                                m,
                                row.meta,
                                palette,
                                &self.mono_family,
                                &self.ui_family,
                                &mut shapes,
                                window,
                                cx,
                            );
                        }
                        paint_row_decorations(origin.x, row_y, cw, rh, cols, m, row.meta, window);
                    }
                });

                // 2c. Fixed-position scroll-to-bottom badge anchored to bottom-right of `conv_rect`
                //     (painted outside scrolling rows so smooth scrolling & compact spacers never
                //     jitter or blink the badge).
                if let Some(badge) = cache.engine.scroll_to_bottom_badge() {
                    let label = format!(" ↓ 回到底部 ({} 行) ", badge.below_lines);
                    let badge_cols = label.width() as u16;
                    if badge_cols + 2 <= conv_rect.width {
                        let badge_x = origin.x
                            + px(f32::from(
                                conv_rect.x + conv_rect.width.saturating_sub(badge_cols + 1),
                            ) * cw);
                        let badge_gap = snap(4.0).min(ch * 0.25);
                        let badge_y = origin.y + px(f32::from(conv_end_y) * ch - ch - badge_gap);
                        let badge_w = px(f32::from(badge_cols) * cw);
                        let badge_rect = bounds(point(badge_x, badge_y), size(badge_w, m.cell_h));
                        *cache.scroll_badge_bounds.borrow_mut() = Some(badge_rect);

                        let bg = rgb_to_hsla(palette.bg_surface);
                        let border = rgb_to_hsla(palette.border_subtle);
                        let stroke = m.pixel_stroke();
                        window.paint_quad(fill(badge_rect, bg));
                        window.paint_quad(fill(
                            bounds(badge_rect.origin, size(badge_w, stroke)),
                            border,
                        ));
                        window.paint_quad(fill(
                            bounds(
                                point(badge_x, badge_y + m.cell_h - stroke),
                                size(badge_w, stroke),
                            ),
                            border,
                        ));
                        window.paint_quad(fill(
                            bounds(badge_rect.origin, size(stroke, m.cell_h)),
                            border,
                        ));
                        window.paint_quad(fill(
                            bounds(
                                point(badge_x + badge_w - stroke, badge_y),
                                size(stroke, m.cell_h),
                            ),
                            border,
                        ));

                        paint_fixed_badge_text(
                            &label,
                            badge_x,
                            badge_y,
                            cw,
                            m,
                            palette.accent_ink,
                            &self.mono_family,
                            &self.ui_family,
                            &mut shapes,
                            window,
                            cx,
                        );
                    } else {
                        *cache.scroll_badge_bounds.borrow_mut() = None;
                    }
                } else {
                    *cache.scroll_badge_bounds.borrow_mut() = None;
                }
            }
        } else {
            cache.conv_row_spans.borrow_mut().clear();
            *cache.scroll_badge_bounds.borrow_mut() = None;
        }

        // 3. Fixed dock (queue + vertically centered composer), completion slot & status bar
        for y in 0..rows {
            if y >= conv_start_y && y < conv_end_y {
                continue;
            }
            let in_comp = comp_rect.height > 0 && y >= comp_rect.y && y < comp_rect.bottom();
            let row_y =
                origin.y + px(f32::from(y) * ch + if in_comp { comp_offset_px } else { 0.0 });
            let prev_row_bg = |col: u16| -> Option<Rgb> {
                (y > 0).then(|| resolve_bg_color(buf[(col, y - 1)].bg, palette))
            };
            let next_row_bg = |col: u16| -> Option<Rgb> {
                (y + 1 < rows).then(|| resolve_bg_color(buf[(col, y + 1)].bg, palette))
            };
            paint_row_bg(
                buf,
                y,
                cols,
                origin.x,
                row_y,
                cw,
                ch,
                ch,
                pad_v,
                false,
                element_bounds,
                palette,
                &prev_row_bg,
                &next_row_bg,
                window,
            );
        }
        for y in 0..rows {
            if y >= conv_start_y && y < conv_end_y {
                continue;
            }
            let in_editor =
                editor_rect.height > 0 && y >= editor_rect.y && y < editor_rect.bottom();
            let in_comp = comp_rect.height > 0 && y >= comp_rect.y && y < comp_rect.bottom();
            let y_shift = if in_editor {
                half_ch
            } else if in_comp {
                comp_offset_px
            } else {
                0.0
            };
            let row_y = origin.y + px(f32::from(y) * ch + y_shift);
            let meta = cache.engine.row_meta(y);
            paint_row_content(
                buf,
                y,
                cols,
                row_y,
                origin.x,
                cw,
                ch,
                m,
                meta,
                palette,
                &self.mono_family,
                &self.ui_family,
                &mut shapes,
                window,
                cx,
            );
            paint_row_decorations(origin.x, row_y, cw, ch, cols, m, meta, window);
        }

        // 4. Outer composite borders & interior dividers (0px corners, 1px physical stroke)
        let stroke_px = f32::from(m.pixel_stroke());
        for ob in cache.engine.outer_boxes() {
            let bx = f32::from(origin.x) + f32::from(ob.x) * cw;
            let by = f32::from(origin.y) + f32::from(ob.y) * ch;
            let bw = f32::from(ob.w) * cw;
            let bh = f32::from(ob.h) * ch;
            let bcolor = rgb_to_hsla(ob.border_color);
            if bw > 0.0 && bh > 0.0 {
                window.paint_quad(fill(
                    bounds(point(px(bx), px(by)), size(px(bw), px(stroke_px))),
                    bcolor,
                ));
                window.paint_quad(fill(
                    bounds(
                        point(px(bx), px(by + bh - stroke_px)),
                        size(px(bw), px(stroke_px)),
                    ),
                    bcolor,
                ));
                window.paint_quad(fill(
                    bounds(point(px(bx), px(by)), size(px(stroke_px), px(bh))),
                    bcolor,
                ));
                window.paint_quad(fill(
                    bounds(
                        point(px(bx + bw - stroke_px), px(by)),
                        size(px(stroke_px), px(bh)),
                    ),
                    bcolor,
                ));
                if let (Some(div_row), Some(div_color)) = (ob.divider_y, ob.divider_color) {
                    let dy = f32::from(origin.y) + f32::from(div_row) * ch;
                    window.paint_quad(fill(
                        bounds(
                            point(px(bx + stroke_px), px(dy)),
                            size(px((bw - stroke_px * 2.0).max(0.0)), px(stroke_px)),
                        ),
                        rgb_to_hsla(div_color),
                    ));
                }
            }
        }

        // 5. Active left selection rails (3px $accent-ink bar on selected queue or completion rows)
        let active_rail_w = px((3.0 * m.scale_factor).round().max(2.0) / m.scale_factor);
        for &(col_x, row_idx, color) in cache.engine.left_rails() {
            if col_x < cols && row_idx < rows {
                let in_comp =
                    comp_rect.height > 0 && row_idx >= comp_rect.y && row_idx < comp_rect.bottom();
                let rx = origin.x + px(f32::from(col_x) * cw);
                let ry = origin.y
                    + px(f32::from(row_idx) * ch + if in_comp { comp_offset_px } else { 0.0 });
                window.paint_quad(fill(
                    bounds(point(rx, ry), size(active_rail_w, m.cell_h)),
                    rgb_to_hsla(color),
                ));
            }
        }

        // 6. Two-state cursor separated from 1.5x line height:
        //    empty placeholder or trailing space -> 2px x glyph-slot vertical bar (`U6Hz0`/`vbENu`/`J1a96`);
        //    positioned over an existing character -> centered inverse block (`a3oCUs`)
        if cache.engine.cursor_visible() && prepaint.focused {
            let pos = cache.engine.cursor_position();
            if pos.x < cols && pos.y < rows {
                let in_editor = !is_modal_popup
                    && editor_rect.height > 0
                    && pos.y >= editor_rect.y
                    && pos.y < editor_rect.bottom();
                let cx_px = origin.x + px(f32::from(pos.x) * cw);
                let cy_row =
                    origin.y + px(f32::from(pos.y) * ch + if in_editor { half_ch } else { 0.0 });
                let cursor_h = snap((cw * 2.0).clamp(m.font_size_px, ch - 2.0));
                let cursor_y = px(snap(f32::from(cy_row) + (ch - cursor_h) * 0.5));
                let symbol = buf[(pos.x, pos.y)].symbol();
                let is_empty_placeholder = cache.engine.cursor_hint().thin_bar;
                if is_empty_placeholder || symbol.trim().is_empty() {
                    let bar_w = px(snap(2.0).max(1.0));
                    let left_nudge = if is_empty_placeholder { 2.0 } else { 0.0 };
                    let bar_x = px(snap(f32::from(cx_px) - left_nudge));
                    window.paint_quad(fill(
                        bounds(point(bar_x, cursor_y), size(bar_w, px(cursor_h))),
                        rgb_to_hsla(palette.text_primary),
                    ));
                } else {
                    let width = symbol.width().clamp(1, 2) as f32;
                    let rect = bounds(point(cx_px, cursor_y), size(px(cw * width), px(cursor_h)));
                    window.paint_quad(fill(rect, rgb_to_hsla(palette.text_primary)));
                    let family = if width > 1.0 {
                        build_cjk_font(
                            self.ui_family.clone(),
                            FontWeight::NORMAL,
                            FontStyle::Normal,
                        )
                    } else {
                        build_mono_font(
                            self.mono_family.clone(),
                            FontWeight::NORMAL,
                            FontStyle::Normal,
                        )
                    };
                    let run = TextRun {
                        len: symbol.len(),
                        font: family,
                        color: rgb_to_hsla(palette.bg_workspace),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = window.text_system().shape_line(
                        symbol.to_owned().into(),
                        font_size,
                        &[run],
                        None,
                    );
                    let dx = ((cw * width - f32::from(shaped.width())) / 2.0).max(0.0);
                    let _ = shaped.paint(
                        point(cx_px + px(dx), cy_row),
                        m.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_fixed_badge_text(
    label: &str,
    origin_x: Pixels,
    row_y: Pixels,
    cw: f32,
    m: CellMetrics,
    fg: Rgb,
    mono_family: &SharedString,
    ui_family: &SharedString,
    shapes: &mut ViewportShapeCache,
    window: &mut Window,
    cx: &mut App,
) {
    let fg_hsla = rgb_to_hsla(fg);
    let font_size = px(m.font_size_px);
    let mut col_x = 0u16;
    let mut chars = label.chars().peekable();
    while let Some(ch) = chars.next() {
        let mut sym_buf = [0u8; 4];
        let sym = ch.encode_utf8(&mut sym_buf);
        let w = sym.width().max(1) as u16;
        if ch == ' ' {
            col_x = col_x.saturating_add(1);
            continue;
        }
        if w >= 2 {
            let run = TextRun {
                len: sym.len(),
                font: build_cjk_font(ui_family.clone(), FontWeight::MEDIUM, FontStyle::Normal),
                color: fg_hsla,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = shapes.shape(
                RowRunKey {
                    text: SharedString::from(sym.to_owned()),
                    foreground: fg,
                    modifiers: Modifier::BOLD.bits(),
                    columns: 2,
                    wide: true,
                    monospaced: false,
                    font_size_bits: m.font_size_px.to_bits(),
                },
                font_size,
                m.cell_w,
                run,
                window,
            );
            let slot_w = cw * 2.0;
            let dx = ((slot_w - f32::from(shaped.width())) * 0.5).max(0.0);
            let draw_pos = point(origin_x + px(f32::from(col_x) * cw + dx), row_y);
            let _ = shaped.paint(draw_pos, m.line_height, TextAlign::Left, None, window, cx);
            col_x = col_x.saturating_add(w);
        } else {
            let start_col = col_x;
            let mut seg = String::new();
            seg.push(ch);
            col_x = col_x.saturating_add(1);
            while let Some(&next_ch) = chars.peek() {
                let mut nb = [0u8; 4];
                let ns = next_ch.encode_utf8(&mut nb);
                if ns.width().max(1) >= 2 {
                    break;
                }
                seg.push(next_ch);
                chars.next();
                col_x = col_x.saturating_add(1);
            }
            let trimmed = seg.trim_end_matches(' ');
            if !trimmed.is_empty() {
                let run = TextRun {
                    len: trimmed.len(),
                    font: build_mono_font(
                        mono_family.clone(),
                        FontWeight::MEDIUM,
                        FontStyle::Normal,
                    ),
                    color: fg_hsla,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = shapes.shape(
                    RowRunKey {
                        text: SharedString::from(trimmed.to_owned()),
                        foreground: fg,
                        modifiers: Modifier::BOLD.bits(),
                        columns: trimmed.width() as u16,
                        wide: false,
                        monospaced: true,
                        font_size_bits: m.font_size_px.to_bits(),
                    },
                    font_size,
                    m.cell_w,
                    run,
                    window,
                );
                let draw_pos = point(origin_x + px(f32::from(start_col) * cw), row_y);
                let _ = shaped.paint(draw_pos, m.line_height, TextAlign::Left, None, window, cx);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_row_bg(
    buf: &CellBuffer,
    y: u16,
    cols: u16,
    origin_x: Pixels,
    row_y: Pixels,
    cw: f32,
    row_h: f32,
    base_ch: f32,
    pad_v: f32,
    in_card: bool,
    element_bounds: Bounds<Pixels>,
    palette: TuiPalette,
    prev_row_bg: &dyn Fn(u16) -> Option<Rgb>,
    next_row_bg: &dyn Fn(u16) -> Option<Rgb>,
    window: &mut Window,
) {
    let mut x = 0u16;
    while x < cols {
        let bg = resolve_bg_color(buf[(x, y)].bg, palette);
        if bg == palette.bg_workspace || (in_card && bg == palette.bg_special) {
            x += 1;
            continue;
        }
        let start_x = x;
        while x < cols && resolve_bg_color(buf[(x, y)].bg, palette) == bg {
            x += 1;
        }
        let rx = origin_x + px(f32::from(start_x) * cw);
        let rw = px(f32::from(x - start_x) * cw);
        let (qy, qh) = if bg == palette.user_msg_bg {
            let prev_same = prev_row_bg(start_x) == Some(bg);
            let next_same = next_row_bg(start_x) == Some(bg);
            let top_ext = if !prev_same { pad_v } else { 0.0 };
            let bot_ext = if !next_same { pad_v } else { 0.0 };
            let top_clamped = (f32::from(row_y) - top_ext).max(f32::from(element_bounds.origin.y));
            let bot_clamped =
                (f32::from(row_y) + row_h + bot_ext).min(f32::from(element_bounds.bottom()));
            (px(top_clamped), px((bot_clamped - top_clamped).max(row_h)))
        } else if in_card && bg == palette.bg_surface {
            let prev_same = prev_row_bg(start_x) == Some(bg);
            let next_same = next_row_bg(start_x) == Some(bg);
            if !prev_same && row_h > base_ch + 2.0 {
                // First row of command slot (`height_units = 3`): inset top by 3px for crisp
                // breathing gap below `PowerShell` / `cmd · 管理员`, keeping symmetric ~8px padding.
                let top_inset = 3.0f32;
                let top_clamped =
                    (f32::from(row_y) + top_inset).max(f32::from(element_bounds.origin.y));
                let bot_clamped =
                    (f32::from(row_y) + row_h).min(f32::from(element_bounds.bottom()));
                (px(top_clamped), px((bot_clamped - top_clamped).max(1.0)))
            } else {
                let bot_ext = if !next_same { pad_v } else { 0.0 };
                let top_clamped = f32::from(row_y).max(f32::from(element_bounds.origin.y));
                let bot_clamped =
                    (f32::from(row_y) + row_h + bot_ext).min(f32::from(element_bounds.bottom()));
                (px(top_clamped), px((bot_clamped - top_clamped).max(1.0)))
            }
        } else {
            (row_y, px(row_h))
        };
        window.paint_quad(fill(bounds(point(rx, qy), size(rw, qh)), rgb_to_hsla(bg)));
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_row_content(
    buf: &CellBuffer,
    y: u16,
    cols: u16,
    row_y: Pixels,
    origin_x: Pixels,
    cw: f32,
    ch: f32,
    m: CellMetrics,
    row_meta: RowRenderMeta,
    palette: TuiPalette,
    mono_family: &SharedString,
    ui_family: &SharedString,
    shapes: &mut ViewportShapeCache,
    window: &mut Window,
    cx: &mut App,
) {
    let row_font_size_px = match row_meta.heading_level {
        Some(1) => m.font_size_px + 8.0,
        Some(2) => m.font_size_px + 4.0,
        Some(3) => m.font_size_px + 2.0,
        Some(6) => (m.font_size_px - 2.0).max(12.0),
        _ if row_meta.compact_text => (m.font_size_px - 2.0).max(11.0),
        _ => m.font_size_px,
    };
    let row_font_size = px(row_font_size_px);
    let snap = |v: f32| (v * m.scale_factor).round() / m.scale_factor;

    // Compact 2:1 cell height for ANSI-Shadow logo art band so block letters never stretch across 1.5x line height
    let art_geom = row_meta.branding_art.map(|art| {
        let art_ch = snap((cw * 2.0).min(ch));
        let band_top = f32::from(row_y) - f32::from(art.index) * ch
            + (f32::from(art.total) * (ch - art_ch)) * 0.5;
        let art_y = px(snap(band_top + f32::from(art.index) * art_ch));
        let next_art_y = px(snap(band_top + f32::from(art.index + 1) * art_ch));
        let art_h = px((f32::from(next_art_y) - f32::from(art_y)).max(1.0));
        (art.col_start, art.col_end, art_y, art_h)
    });

    if matches!(row_meta.heading_level, Some(1..=3)) {
        paint_scaled_heading_row(
            buf,
            y,
            cols,
            row_y,
            origin_x,
            cw,
            m,
            row_font_size_px,
            palette,
            mono_family,
            ui_family,
            shapes,
            window,
            cx,
        );
    } else {
        let mut x = 0u16;
        while x < cols {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            if sym.is_empty() || sym == " " {
                x += 1;
                continue;
            }

            let in_art = art_geom.and_then(|(s, e, ay, ah)| (x >= s && x < e).then_some((ay, ah)));
            let cell_y = in_art.map_or(row_y, |(ay, _)| ay);
            let cell_h = in_art.map_or(m.cell_h, |(_, ah)| ah);
            let cell_lh = in_art.map_or(m.line_height, |(_, ah)| ah);

            let fg = resolve_fg_color(cell.fg, palette);
            let fg_hsla = rgb_to_hsla(fg);
            let modifier = cell.modifier;
            let weight = if matches!(row_meta.heading_level, Some(4 | 5)) {
                FontWeight::SEMIBOLD
            } else if modifier.contains(Modifier::BOLD) {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            };
            let style = if modifier.contains(Modifier::ITALIC) {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            };
            let underline = modifier
                .contains(Modifier::UNDERLINED)
                .then(|| gpui::UnderlineStyle {
                    color: Some(fg_hsla),
                    thickness: m.pixel_stroke(),
                    wavy: false,
                });
            let strikethrough =
                modifier
                    .contains(Modifier::CROSSED_OUT)
                    .then(|| gpui::StrikethroughStyle {
                        color: Some(fg_hsla),
                        thickness: m.pixel_stroke(),
                    });

            match classify_cell_symbol(sym) {
                CellDrawClass::QuadBoxOrBlock(box_ch) => {
                    let cell_rect = bounds(
                        point(origin_x + px(f32::from(x) * cw), cell_y),
                        size(m.cell_w, cell_h),
                    );
                    paint_box_or_block_quad(box_ch, cell_rect, m, fg_hsla, window);
                    x += 1;
                }
                CellDrawClass::AnchoredMonoSymbol => {
                    let run = TextRun {
                        len: sym.len(),
                        font: build_mono_font(mono_family.clone(), weight, style),
                        color: fg_hsla,
                        background_color: None,
                        underline,
                        strikethrough,
                    };
                    let shaped = shapes.shape(
                        RowRunKey {
                            text: SharedString::from(sym.to_owned()),
                            foreground: fg,
                            modifiers: modifier.bits(),
                            columns: 1,
                            wide: false,
                            monospaced: false,
                            font_size_bits: row_font_size_px.to_bits(),
                        },
                        row_font_size,
                        m.cell_w,
                        run,
                        window,
                    );
                    let dx = ((cw - f32::from(shaped.width())) * 0.5).max(0.0);
                    let draw_pos = point(origin_x + px(f32::from(x) * cw + dx), cell_y);
                    let _ = shaped.paint(draw_pos, cell_lh, TextAlign::Left, None, window, cx);
                    x += 1;
                }
                CellDrawClass::WideChar => {
                    let run = TextRun {
                        len: sym.len(),
                        font: build_cjk_font(ui_family.clone(), weight, style),
                        color: fg_hsla,
                        background_color: None,
                        underline,
                        strikethrough,
                    };
                    let shaped = shapes.shape(
                        RowRunKey {
                            text: SharedString::from(sym.to_owned()),
                            foreground: fg,
                            modifiers: modifier.bits(),
                            columns: 2,
                            wide: true,
                            monospaced: false,
                            font_size_bits: row_font_size_px.to_bits(),
                        },
                        row_font_size,
                        m.cell_w,
                        run,
                        window,
                    );
                    let slot_w = cw * 2.0;
                    let dx = ((slot_w - f32::from(shaped.width())) * 0.5).max(0.0);
                    let draw_pos = point(origin_x + px(f32::from(x) * cw + dx), cell_y);
                    let _ = shaped.paint(draw_pos, cell_lh, TextAlign::Left, None, window, cx);
                    x = x.saturating_add(sym.width().max(2) as u16);
                }
                CellDrawClass::SingleWidthRun => {
                    let start_x = x;
                    let run_limit = match art_geom {
                        Some((s, e, _, _)) if start_x >= s && start_x < e => e.min(cols),
                        Some((s, _, _, _)) if start_x < s => s.min(cols),
                        _ => cols,
                    };
                    let mut text_buf = String::new();
                    while x < run_limit {
                        let c = &buf[(x, y)];
                        let s = c.symbol();
                        if s.is_empty() {
                            break;
                        }
                        if s != " "
                            && (resolve_fg_color(c.fg, palette) != fg
                                || c.modifier != modifier
                                || !matches!(
                                    classify_cell_symbol(s),
                                    CellDrawClass::SingleWidthRun
                                ))
                        {
                            break;
                        }
                        text_buf.push_str(s);
                        x += 1;
                    }
                    let trimmed_end = text_buf.trim_end_matches(' ');
                    if !trimmed_end.is_empty() {
                        let run = TextRun {
                            len: trimmed_end.len(),
                            font: build_mono_font(mono_family.clone(), weight, style),
                            color: fg_hsla,
                            background_color: None,
                            underline,
                            strikethrough,
                        };
                        let shaped = shapes.shape(
                            RowRunKey {
                                text: SharedString::from(trimmed_end.to_owned()),
                                foreground: fg,
                                modifiers: modifier.bits(),
                                columns: trimmed_end.width() as u16,
                                wide: false,
                                monospaced: true,
                                font_size_bits: row_font_size_px.to_bits(),
                            },
                            row_font_size,
                            m.cell_w,
                            run,
                            window,
                        );
                        let draw_pos = point(origin_x + px(f32::from(start_x) * cw), cell_y);
                        let _ = shaped.paint(draw_pos, cell_lh, TextAlign::Left, None, window, cx);
                    }
                }
            }
        }
    }

    // Continuous 2px blockquote left rail (seamless across 1.5x rows)
    if let Some(qcol) = row_meta.quote_rail_col
        && qcol < cols
    {
        let rail_w = px((2.0 * m.scale_factor).round().max(1.0) / m.scale_factor);
        let rail_x = origin_x + px(f32::from(qcol) * cw);
        window.paint_quad(fill(
            bounds(point(rail_x, row_y), size(rail_w, m.cell_h)),
            rgb_to_hsla(palette.text_muted),
        ));
    }

    // Continuous 1px process-body left guide rail (`$border-subtle`, `jYuqn` / `W9FAp` / `Ld6j9`)
    if let Some(gcol) = row_meta.guide_rail_col
        && gcol < cols
    {
        let rail_x = origin_x + px(f32::from(gcol) * cw);
        window.paint_quad(fill(
            bounds(point(rail_x, row_y), size(m.pixel_stroke(), m.cell_h)),
            rgb_to_hsla(palette.border_subtle),
        ));
    }
}

/// Paints full-row physical `1px` decorations (section hairlines and card outer borders)
/// anchored strictly to the row's exact vertical span `(row_y, rh)` across scrolling and spacers.
#[allow(clippy::too_many_arguments)]
fn paint_row_decorations(
    origin_x: Pixels,
    row_y: Pixels,
    cw: f32,
    rh: f32,
    cols: u16,
    m: CellMetrics,
    row_meta: RowRenderMeta,
    window: &mut Window,
) {
    let stroke = m.pixel_stroke();
    let stroke_f = f32::from(stroke);

    // Crisp 1px bottom hairline for Process headers, queue rows, completion footers, and card dividers
    if let Some((start_col, end_col, rule_color)) = row_meta.bottom_rule
        && start_col < end_col
        && start_col < cols
    {
        let clamped_end = end_col.min(cols);
        let inset_stroke = if row_meta.card_border.is_some() {
            stroke_f
        } else {
            0.0
        };
        let rx = f32::from(origin_x) + f32::from(start_col) * cw + inset_stroke;
        let rw = (f32::from(clamped_end - start_col) * cw - inset_stroke * 2.0).max(0.0);
        let ry = row_y + px(rh) - stroke;
        if rw > 0.0 {
            window.paint_quad(fill(
                bounds(point(px(rx), ry), size(px(rw), stroke)),
                rgb_to_hsla(rule_color),
            ));
        }
    }

    // Crisp 1px outer card border (left, right, optional top/bottom) aligned to exact row bounds
    if let Some(cb) = row_meta.card_border
        && cb.left_col < cb.right_col
        && cb.left_col < cols
    {
        let clamped_right = cb.right_col.min(cols);
        let lx = f32::from(origin_x) + f32::from(cb.left_col) * cw;
        let rw = f32::from(clamped_right - cb.left_col) * cw;
        let bcolor = rgb_to_hsla(cb.color);
        if rw > 0.0 && rh > 0.0 {
            window.paint_quad(fill(
                bounds(point(px(lx), row_y), size(stroke, px(rh))),
                bcolor,
            ));
            window.paint_quad(fill(
                bounds(point(px(lx + rw - stroke_f), row_y), size(stroke, px(rh))),
                bcolor,
            ));
            if cb.top {
                window.paint_quad(fill(
                    bounds(point(px(lx), row_y), size(px(rw), stroke)),
                    bcolor,
                ));
            }
            if cb.bottom {
                window.paint_quad(fill(
                    bounds(point(px(lx), row_y + px(rh) - stroke), size(px(rw), stroke)),
                    bcolor,
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_scaled_heading_row(
    buf: &CellBuffer,
    y: u16,
    cols: u16,
    row_y: Pixels,
    origin_x: Pixels,
    cw: f32,
    m: CellMetrics,
    font_size_px: f32,
    palette: TuiPalette,
    mono_family: &SharedString,
    ui_family: &SharedString,
    shapes: &mut ViewportShapeCache,
    window: &mut Window,
    cx: &mut App,
) {
    let font_size = px(font_size_px);
    let mut x = 0u16;
    while x < cols && buf[(x, y)].symbol() == " " {
        x += 1;
    }
    if x >= cols {
        return;
    }
    let mut pen_x = f32::from(origin_x) + f32::from(x) * cw;
    while x < cols {
        let cell = &buf[(x, y)];
        let sym = cell.symbol();
        if sym.is_empty() {
            x += 1;
            continue;
        }
        let fg = resolve_fg_color(cell.fg, palette);
        let modifier = cell.modifier;
        let is_wide = sym.width() >= 2;
        let mut run_text = String::new();
        while x < cols {
            let c = &buf[(x, y)];
            let s = c.symbol();
            if s.is_empty() {
                break;
            }
            if resolve_fg_color(c.fg, palette) != fg
                || c.modifier != modifier
                || (s.width() >= 2) != is_wide
            {
                break;
            }
            run_text.push_str(s);
            x = x.saturating_add(s.width().max(1) as u16);
        }
        let trimmed = if x >= cols {
            run_text.trim_end_matches(' ')
        } else {
            run_text.as_str()
        };
        if trimmed.is_empty() {
            continue;
        }
        let fg_hsla = rgb_to_hsla(fg);
        let weight = if modifier.contains(Modifier::BOLD) {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };
        let style = if modifier.contains(Modifier::ITALIC) {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        let underline = modifier
            .contains(Modifier::UNDERLINED)
            .then(|| gpui::UnderlineStyle {
                color: Some(fg_hsla),
                thickness: m.pixel_stroke(),
                wavy: false,
            });
        let font = if is_wide {
            build_cjk_font(ui_family.clone(), weight, style)
        } else {
            build_mono_font(mono_family.clone(), weight, style)
        };
        let run = TextRun {
            len: trimmed.len(),
            font,
            color: fg_hsla,
            background_color: None,
            underline,
            strikethrough: None,
        };
        let shaped = shapes.shape(
            RowRunKey {
                text: SharedString::from(trimmed.to_owned()),
                foreground: fg,
                modifiers: modifier.bits(),
                columns: trimmed.width() as u16,
                wide: is_wide,
                monospaced: false,
                font_size_bits: font_size_px.to_bits(),
            },
            font_size,
            m.cell_w,
            run,
            window,
        );
        let _ = shaped.paint(
            point(px(pen_x), row_y),
            m.line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        pen_x += f32::from(shaped.width());
    }
}

/// Direct physical-pixel `paint_quad` rasterization for straight box-drawing & solid/half blocks.
fn paint_box_or_block_quad(
    ch: char,
    rect: Bounds<Pixels>,
    m: CellMetrics,
    color: Hsla,
    window: &mut Window,
) {
    let x = f32::from(rect.origin.x);
    let y = f32::from(rect.origin.y);
    let w = f32::from(rect.size.width);
    let h = f32::from(rect.size.height);
    let t = f32::from(m.pixel_stroke());
    let scale = m.scale_factor;
    let snap = |v: f32| (v * scale).round() / scale;

    let mx = snap(x + (w - t) * 0.5);
    let my = snap(y + (h - t) * 0.5);
    let d_off = snap((t * 2.0).max(2.0 / scale));

    let mut q = |qx: f32, qy: f32, qw: f32, qh: f32| {
        if qw > 0.0 && qh > 0.0 {
            window.paint_quad(fill(
                bounds(point(px(qx), px(qy)), size(px(qw), px(qh))),
                color,
            ));
        }
    };

    match ch {
        '█' => q(x, y, w, h),
        '▀' => q(x, y, w, snap(h * 0.5)),
        '▄' => {
            let half = snap(h * 0.5);
            q(x, y + half, w, h - half);
        }
        '▌' => q(x, y, snap(w * 0.5), h),
        '▐' => {
            let half = snap(w * 0.5);
            q(x + half, y, w - half, h);
        }
        '─' => q(x, my, w, t),
        '━' => {
            let th = snap((t * 2.0).max(2.0 / scale));
            let my_h = snap(y + (h - th) * 0.5);
            q(x, my_h, w, th);
        }
        '│' => q(mx, y, t, h),
        '┌' => {
            q(mx, my, (x + w) - mx, t);
            q(mx, my, t, (y + h) - my);
        }
        '┐' => {
            q(x, my, (mx + t) - x, t);
            q(mx, my, t, (y + h) - my);
        }
        '└' => {
            q(mx, my, (x + w) - mx, t);
            q(mx, y, t, (my + t) - y);
        }
        '┘' => {
            q(x, my, (mx + t) - x, t);
            q(mx, y, t, (my + t) - y);
        }
        '├' => {
            q(mx, y, t, h);
            q(mx, my, (x + w) - mx, t);
        }
        '┤' => {
            q(mx, y, t, h);
            q(x, my, (mx + t) - x, t);
        }
        '┬' => {
            q(x, my, w, t);
            q(mx, my, t, (y + h) - my);
        }
        '┴' => {
            q(x, my, w, t);
            q(mx, y, t, (my + t) - y);
        }
        '┼' => {
            q(x, my, w, t);
            q(mx, y, t, h);
        }
        '═' => {
            q(x, snap(my - d_off * 0.5), w, t);
            q(x, snap(my + d_off * 0.5), w, t);
        }
        '║' => {
            q(snap(mx - d_off * 0.5), y, t, h);
            q(snap(mx + d_off * 0.5), y, t, h);
        }
        '╔' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x1, y1, (x + w) - x1, t);
            q(x2, y2, (x + w) - x2, t);
            q(x1, y1, t, (y + h) - y1);
            q(x2, y2, t, (y + h) - y2);
        }
        '╗' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x, y1, (x2 + t) - x, t);
            q(x, y2, (x1 + t) - x, t);
            q(x2, y1, t, (y + h) - y1);
            q(x1, y2, t, (y + h) - y2);
        }
        '╚' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x1, y2, (x + w) - x1, t);
            q(x2, y1, (x + w) - x2, t);
            q(x1, y, t, (y2 + t) - y);
            q(x2, y, t, (y1 + t) - y);
        }
        '╝' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x, y2, (x2 + t) - x, t);
            q(x, y1, (x1 + t) - x, t);
            q(x2, y, t, (y2 + t) - y);
            q(x1, y, t, (y1 + t) - y);
        }
        '╦' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x, y1, w, t);
            q(x, y2, (x1 + t) - x, t);
            q(x2, y2, (x + w) - x2, t);
            q(x1, y2, t, (y + h) - y2);
            q(x2, y2, t, (y + h) - y2);
        }
        '╩' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x, y2, w, t);
            q(x, y1, (x1 + t) - x, t);
            q(x2, y1, (x + w) - x2, t);
            q(x1, y, t, (y1 + t) - y);
            q(x2, y, t, (y1 + t) - y);
        }
        '╠' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x1, y, t, h);
            q(x2, y, t, (y1 + t) - y);
            q(x2, y2, t, (y + h) - y2);
            q(x2, y1, (x + w) - x2, t);
            q(x2, y2, (x + w) - x2, t);
        }
        '╣' => {
            let x1 = snap(mx - d_off * 0.5);
            let x2 = snap(mx + d_off * 0.5);
            let y1 = snap(my - d_off * 0.5);
            let y2 = snap(my + d_off * 0.5);
            q(x2, y, t, h);
            q(x1, y, t, (y1 + t) - y);
            q(x1, y2, t, (y + h) - y2);
            q(x, y1, (x1 + t) - x, t);
            q(x, y2, (x1 + t) - x, t);
        }
        '⊟' | '⊞' => {
            // Pixel-crisp fold glyph seamlessly connected to the incoming horizontal connector
            let side = snap((w * 0.92).min(h * 0.52).max(t * 5.0));
            let bx = snap(x + (w - side) * 0.5);
            let by = snap(my + t * 0.5 - side * 0.5);
            // Incoming left stub connecting `├`/`└` horizontal stroke directly to the box edge
            if bx > x {
                q(x, my, bx - x, t);
            }
            // Box outline (top, bottom, left, right)
            q(bx, by, side, t);
            q(bx, snap(by + side - t), side, t);
            q(bx, by, t, side);
            q(snap(bx + side - t), by, t, side);
            // Centered minus (and vertical bar for plus)
            let pad = snap((t * 2.0).min(side * 0.28));
            let bar_len = (side - pad * 2.0).max(t);
            q(snap(bx + pad), my, bar_len, t);
            if ch == '⊞' {
                q(mx, snap(by + pad), t, bar_len);
            }
        }
        _ => q(x, y, w, h),
    }
}

fn resolve_fg_color(color: Color, palette: TuiPalette) -> Rgb {
    match color {
        Color::Rgb(r, g, b) => Rgb::new(r, g, b),
        Color::Reset => palette.text_primary,
        _ => palette.text_primary,
    }
}

fn resolve_bg_color(color: Color, palette: TuiPalette) -> Rgb {
    match color {
        Color::Rgb(r, g, b) => Rgb::new(r, g, b),
        Color::Reset => palette.bg_workspace,
        _ => palette.bg_workspace,
    }
}

fn rgb_to_hsla(c: Rgb) -> Hsla {
    let packed = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
    Hsla::from(rgb(packed))
}

#[cfg(test)]
mod tests {
    use super::SmoothScrollState;
    use std::time::{Duration, Instant};

    #[test]
    fn smooth_scroll_single_notch_is_precise_without_overshoot() {
        let mut s = SmoothScrollState::new();
        let mut now = Instant::now();
        let pos0 = s.on_wheel_lines(now, -3.0, 100.0, 200.0, 30, 24.0);
        assert!(s.active);
        assert!((s.target_rows - 97.0).abs() < 1e-6);
        assert!(
            pos0 < 100.0 && pos0 > 97.0,
            "frame 0 should move immediately"
        );

        // Next prepaint clears `just_stepped` without double-stepping
        let (same_pos, req) = s.advance_frame(now, 200.0, 24.0).expect("still active");
        assert_eq!(same_pos, pos0);
        assert!(req);

        // Simulate 16ms frames until settled: must decrease monotonically and never overshoot 97.0
        let mut prev = pos0;
        for _ in 0..40 {
            if !s.active {
                break;
            }
            now += Duration::from_millis(16);
            if let Some((next, _)) = s.advance_frame(now, 200.0, 24.0) {
                assert!(next <= prev + 1e-9, "must be monotonic: {next} > {prev}");
                assert!(next >= 97.0 - 1e-9, "must never overshoot target: {next}");
                prev = next;
            }
        }
        assert!(!s.active, "spring must settle cleanly");
        assert!((s.current_rows - 97.0).abs() < 1e-6);
    }

    #[test]
    fn smooth_scroll_accelerates_rapid_flicks_and_reverses_immediately() {
        let mut s = SmoothScrollState::new();
        let mut now = Instant::now();
        let _ = s.on_wheel_lines(now, -3.0, 150.0, 200.0, 30, 24.0);
        let first_delta = 150.0 - s.target_rows;
        assert!((first_delta - 3.0).abs() < 1e-6);

        // Rapid consecutive notches in the same direction build bounded acceleration
        for _ in 0..4 {
            let prev_target = s.target_rows;
            now += Duration::from_millis(16);
            let _ = s.on_wheel_lines(now, -3.0, s.current_rows, 200.0, 30, 24.0);
            let step = prev_target - s.target_rows;
            assert!(step > 3.0 && step <= 3.0 * 2.6 + 1e-6, "step={step}");
        }
        let target_up = s.target_rows;
        assert!(target_up < s.current_rows - 10.0);

        // Reversing direction by 1 notch must immediately cancel prior upward target
        let cur_before_reverse = s.current_rows;
        let _ = s.on_wheel_lines(now, 3.0, cur_before_reverse, 200.0, 30, 24.0);
        assert!(
            s.target_rows > cur_before_reverse,
            "reversal must move target downward immediately: target={} cur={}",
            s.target_rows,
            cur_before_reverse
        );
    }
}

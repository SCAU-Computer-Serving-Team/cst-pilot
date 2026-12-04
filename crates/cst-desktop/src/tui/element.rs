use std::cell::RefCell;
use std::panic::Location;
use std::rc::Rc;
use std::time::Instant;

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
    brand_frame: Option<u128>,
}

/// Interruptible vsync-driven smooth scroll state for mouse wheel interpolation
/// and fractional popup wheel accumulation.
pub struct SmoothScrollState {
    pub active: bool,
    pub current_rows: f64,
    pub target_rows: f64,
    pub last_tick: Instant,
    pub popup_accum: f32,
}

impl SmoothScrollState {
    pub fn new() -> Self {
        Self {
            active: false,
            current_rows: 0.0,
            target_rows: 0.0,
            last_tick: Instant::now(),
            popup_accum: 0.0,
        }
    }

    pub fn cancel(&mut self) {
        self.active = false;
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
            self.smooth_scroll.cancel();
            self.engine.reset_session_surface();
            self.engine.reset_branding_clock();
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

    /// Maps window logical coordinates to `(col, row)` inside the rendered Ratatui buffer,
    /// accounting for sub-row conversation pixel scroll and vertically centered composer lines.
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
        let scale = m.scale_factor;
        let snap = |v: f32| (v * scale).round() / scale;
        let conv_top_px = f32::from(conv.y) * ch;
        let conv_bot_px = f32::from(conv.bottom()) * ch;
        let ed_top_px = f32::from(ed.y) * ch;
        let ed_bot_px = f32::from(ed.bottom()) * ch;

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
        _cx: &mut App,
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

        // Advance smooth wheel interpolation at native display refresh rate
        if cache.smooth_scroll.active {
            let max_f = cache.engine.conv_max_top() as f64;
            cache.smooth_scroll.target_rows = cache.smooth_scroll.target_rows.clamp(0.0, max_f);
            cache.smooth_scroll.current_rows = cache.smooth_scroll.current_rows.clamp(0.0, max_f);
            if self.animations_frozen || grid_changed {
                let target = cache.smooth_scroll.target_rows;
                cache.smooth_scroll.current_rows = target;
                cache.smooth_scroll.active = false;
                cache.engine.set_scroll_pos_rows(target);
            } else {
                let now = Instant::now();
                let dt = now
                    .duration_since(cache.smooth_scroll.last_tick)
                    .as_secs_f64()
                    .clamp(0.001, 0.05);
                cache.smooth_scroll.last_tick = now;
                let alpha = 1.0 - (-dt / 0.045).exp();
                let next = cache.smooth_scroll.current_rows
                    + (cache.smooth_scroll.target_rows - cache.smooth_scroll.current_rows) * alpha;
                let eps = (0.35 / f64::from(ch)).max(0.008);
                if (cache.smooth_scroll.target_rows - next).abs() <= eps {
                    let target = cache.smooth_scroll.target_rows;
                    cache.smooth_scroll.current_rows = target;
                    cache.smooth_scroll.active = false;
                    cache.engine.set_scroll_pos_rows(target);
                } else {
                    cache.smooth_scroll.current_rows = next;
                    cache.engine.set_scroll_pos_rows(next);
                    window.request_animation_frame();
                }
            }
        }

        let active_session = active_sid
            .as_deref()
            .and_then(|sid| snapshot.loaded_sessions.get(sid))
            .map(|arc| arc.as_ref());

        let has_sending_outbox = self.client.with_outbox(|ob| {
            let items: Vec<OutboxItem> = if let Some(ref sid) = active_sid {
                ob.session_items(sid).to_vec()
            } else {
                ob.home_item().cloned().into_iter().collect()
            };
            items.iter().any(|item| {
                matches!(
                    item.state,
                    OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending
                )
            })
        });
        let has_messages = active_session.is_some_and(|s| {
            !s.entries.is_empty()
                || !s.messages.is_empty()
                || s.streaming_assistant.is_some()
                || !s.active_tools.is_empty()
                || s.compacting
        });
        let is_running = has_sending_outbox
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
        let is_modal_popup = cache.has_modal_popup();
        let snap = |v: f32| (v * m.scale_factor).round() / m.scale_factor;
        let sub_row_px = if is_modal_popup {
            0.0
        } else {
            snap(cache.engine.scroll_sub_row() * ch)
        };
        let half_ch = snap(ch * 0.5);
        let pad_v = snap(4.0).min(ch * 0.25);

        let conv_start_y = conv_rect.y.min(rows);
        let conv_end_y = conv_rect.bottom().min(rows);
        let overflow_row = if !is_modal_popup && sub_row_px > 0.0 {
            cache.engine.conv_overflow_row()
        } else {
            None
        };

        // 2. Conversation layer clipped to `conv_rect` with sub-row pixel translation
        if conv_end_y > conv_start_y {
            let clip_top = if sub_row_px > 0.0 {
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
                // 2a. Conversation background quads
                for y in conv_start_y..conv_end_y {
                    let row_y = origin.y + px(f32::from(y) * ch - sub_row_px);
                    let next_row_bg = |col: u16| -> Option<Rgb> {
                        if y + 1 < conv_end_y {
                            Some(resolve_bg_color(buf[(col, y + 1)].bg, palette))
                        } else if let Some((obuf, _)) = overflow_row
                            && col < obuf.area.width
                        {
                            Some(resolve_bg_color(obuf[(col, 0)].bg, palette))
                        } else {
                            None
                        }
                    };
                    let prev_row_bg = |col: u16| -> Option<Rgb> {
                        (y > conv_start_y).then(|| resolve_bg_color(buf[(col, y - 1)].bg, palette))
                    };
                    paint_row_bg(
                        buf,
                        y,
                        cols,
                        origin.x,
                        row_y,
                        cw,
                        ch,
                        pad_v,
                        element_bounds,
                        palette,
                        &prev_row_bg,
                        &next_row_bg,
                        window,
                    );
                }
                if let Some((obuf, _)) = overflow_row {
                    let row_y = origin.y + px(f32::from(conv_end_y) * ch - sub_row_px);
                    let prev_row_bg = |col: u16| -> Option<Rgb> {
                        (conv_end_y > conv_start_y && col < cols)
                            .then(|| resolve_bg_color(buf[(col, conv_end_y - 1)].bg, palette))
                    };
                    let next_row_bg = |_col: u16| -> Option<Rgb> { None };
                    paint_row_bg(
                        obuf,
                        0,
                        obuf.area.width.min(cols),
                        origin.x,
                        row_y,
                        cw,
                        ch,
                        pad_v,
                        element_bounds,
                        palette,
                        &prev_row_bg,
                        &next_row_bg,
                        window,
                    );
                }

                // 2b. Conversation glyphs, headings, unstretched logo art & rails
                for y in conv_start_y..conv_end_y {
                    let row_y = origin.y + px(f32::from(y) * ch - sub_row_px);
                    paint_row_content(
                        buf,
                        y,
                        cols,
                        row_y,
                        origin.x,
                        cw,
                        ch,
                        m,
                        cache.engine.row_meta(y),
                        palette,
                        &self.mono_family,
                        &self.ui_family,
                        &mut shapes,
                        window,
                        cx,
                    );
                }
                if let Some((obuf, ometa)) = overflow_row {
                    let row_y = origin.y + px(f32::from(conv_end_y) * ch - sub_row_px);
                    paint_row_content(
                        obuf,
                        0,
                        obuf.area.width.min(cols),
                        row_y,
                        origin.x,
                        cw,
                        ch,
                        m,
                        ometa,
                        palette,
                        &self.mono_family,
                        &self.ui_family,
                        &mut shapes,
                        window,
                        cx,
                    );
                }
            });
        }

        // 3. Fixed dock (queue + vertically centered composer), completion slot & status bar
        for y in 0..rows {
            if y >= conv_start_y && y < conv_end_y {
                continue;
            }
            let row_y = origin.y + px(f32::from(y) * ch);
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
                pad_v,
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
            let row_y = origin.y + px(f32::from(y) * ch + if in_editor { half_ch } else { 0.0 });
            paint_row_content(
                buf,
                y,
                cols,
                row_y,
                origin.x,
                cw,
                ch,
                m,
                cache.engine.row_meta(y),
                palette,
                &self.mono_family,
                &self.ui_family,
                &mut shapes,
                window,
                cx,
            );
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
                let rx = origin.x + px(f32::from(col_x) * cw);
                let ry = origin.y + px(f32::from(row_idx) * ch);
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
fn paint_row_bg(
    buf: &CellBuffer,
    y: u16,
    cols: u16,
    origin_x: Pixels,
    row_y: Pixels,
    cw: f32,
    ch: f32,
    pad_v: f32,
    element_bounds: Bounds<Pixels>,
    palette: TuiPalette,
    prev_row_bg: &dyn Fn(u16) -> Option<Rgb>,
    next_row_bg: &dyn Fn(u16) -> Option<Rgb>,
    window: &mut Window,
) {
    let mut x = 0u16;
    while x < cols {
        let bg = resolve_bg_color(buf[(x, y)].bg, palette);
        if bg == palette.bg_workspace {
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
                (f32::from(row_y) + ch + bot_ext).min(f32::from(element_bounds.bottom()));
            (px(top_clamped), px((bot_clamped - top_clamped).max(ch)))
        } else {
            (row_y, px(ch))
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

    // Crisp 1px bottom hairline for Process headers, queue rows, and completion footers
    if let Some((start_col, end_col, rule_color)) = row_meta.bottom_rule
        && start_col < end_col
        && start_col < cols
    {
        let clamped_end = end_col.min(cols);
        let rx = origin_x + px(f32::from(start_col) * cw);
        let rw = px(f32::from(clamped_end - start_col) * cw);
        let stroke = m.pixel_stroke();
        let ry = row_y + m.cell_h - stroke;
        window.paint_quad(fill(
            bounds(point(rx, ry), size(rw, stroke)),
            rgb_to_hsla(rule_color),
        ));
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

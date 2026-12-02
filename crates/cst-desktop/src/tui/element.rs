use std::cell::RefCell;
use std::panic::Location;
use std::rc::Rc;

use cst_client::{ClientHandle, DraftKey, OutboxItem};
use cst_tui::{CellColor as Color, CellModifier as Modifier};
use cst_tui::{
    MIN_TUI_COLS, MIN_TUI_ROWS, ResolvedTuiTheme, Rgb, TuiEngine, TuiPalette, TuiRenderContext,
};
use gpui::{
    App, Bounds, Element, ElementId, ElementInputHandler, Entity, FocusHandle, FontStyle,
    FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement,
    LayoutId, Pixels, Point, SharedString, Size, Style, TextAlign, TextRun, Window, bounds, fill,
    point, px, rgb, size,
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

/// Shared mutable cache owned by `TuiView` and borrowed synchronously by `TuiViewportElement`
/// during `prepaint` and `paint` without ever re-entering GPUI `Entity::update` or `cx.notify`.
pub struct TuiRenderCache {
    pub engine: TuiEngine,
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
            font_size_px: 14.0,
        }
    }

    pub fn sync_draft(&mut self, key: DraftKey, draft: &cst_client::ComposerDraft, revision: u64) {
        if self.draft_key.as_ref() != Some(&key) {
            self.engine.reset_session_surface();
            self.engine.reset_branding_clock();
            self.draft_key = Some(key);
            self.engine.editor.sync_from_draft(draft, revision);
        } else if self.engine.editor.last_synced_edit_rev != revision {
            self.engine.editor.sync_from_draft(draft, revision);
        }
    }

    /// Maps window logical coordinates to `(col, row)` inside the rendered Ratatui buffer.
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
        let row = (rel_y / ch).floor() as u16;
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
        let x = self.grid_origin.x + px(f32::from(m.cell_w) * f32::from(pos.x));
        let y = self.grid_origin.y + px(f32::from(m.cell_h) * f32::from(pos.y));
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
        if grid_changed
            && let Some(hub) = self.client.collection_hub()
        {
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

        let active_session = active_sid
            .as_deref()
            .and_then(|sid| snapshot.loaded_sessions.get(sid))
            .map(|arc| arc.as_ref());

        let has_messages = active_session.is_some_and(|s| {
            !s.messages.is_empty() || s.streaming_assistant.is_some() || !s.active_tools.is_empty()
        });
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
            brand_frame: cache
                .engine
                .branding_frame_key(has_messages, self.animations_frozen),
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

        // 1. Solid workspace background fill
        window.paint_quad(gpui::quad(
            element_bounds,
            px(8.0),
            rgb_to_hsla(palette.bg_workspace),
            px(1.0),
            rgb_to_hsla(palette.border_subtle),
            gpui::BorderStyle::Solid,
        ));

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

        // 2. Row-merged cell background quads (reduces GPU draw calls dramatically)
        for y in 0..rows {
            let row_y = origin.y + px(f32::from(y) * ch);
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
                let rx = origin.x + px(f32::from(start_x) * cw);
                let rw = px(f32::from(x - start_x) * cw);
                window.paint_quad(fill(
                    bounds(point(rx, row_y), size(rw, m.cell_h)),
                    rgb_to_hsla(bg),
                ));
            }
        }

        // 3. Four-way cell glyph & geometric box/block painting
        for y in 0..rows {
            let row_y = origin.y + px(f32::from(y) * ch);
            let mut x = 0u16;
            while x < cols {
                let cell = &buf[(x, y)];
                let sym = cell.symbol();
                if sym.is_empty() || sym == " " {
                    x += 1;
                    continue;
                }

                let fg = resolve_fg_color(cell.fg, palette);
                let fg_hsla = rgb_to_hsla(fg);
                let modifier = cell.modifier;
                let weight = if modifier.contains(Modifier::BOLD) {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                };
                let style = if modifier.contains(Modifier::ITALIC) {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                };
                let underline =
                    modifier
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
                            point(origin.x + px(f32::from(x) * cw), row_y),
                            size(m.cell_w, m.cell_h),
                        );
                        paint_box_or_block_quad(box_ch, cell_rect, m, fg_hsla, window);
                        x += 1;
                    }
                    CellDrawClass::AnchoredMonoSymbol => {
                        let run = TextRun {
                            len: sym.len(),
                            font: build_mono_font(self.mono_family.clone(), weight, style),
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
                            },
                            font_size,
                            m.cell_w,
                            run,
                            window,
                        );
                        let dx = ((cw - f32::from(shaped.width())) * 0.5).max(0.0);
                        let draw_pos = point(origin.x + px(f32::from(x) * cw + dx), row_y);
                        let _ = shaped.paint(
                            draw_pos,
                            m.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        x += 1;
                    }
                    CellDrawClass::WideChar => {
                        let run = TextRun {
                            len: sym.len(),
                            font: build_cjk_font(self.ui_family.clone(), weight, style),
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
                            },
                            font_size,
                            m.cell_w,
                            run,
                            window,
                        );
                        let slot_w = cw * 2.0;
                        let dx = ((slot_w - f32::from(shaped.width())) * 0.5).max(0.0);
                        let draw_pos = point(origin.x + px(f32::from(x) * cw + dx), row_y);
                        let _ = shaped.paint(
                            draw_pos,
                            m.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        x = x.saturating_add(sym.width().max(2) as u16);
                    }
                    CellDrawClass::SingleWidthRun => {
                        // Merge contiguous single-width cells sharing the exact same fg & modifier
                        let start_x = x;
                        let mut text_buf = String::new();
                        while x < cols {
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
                                font: build_mono_font(self.mono_family.clone(), weight, style),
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
                                },
                                font_size,
                                m.cell_w,
                                run,
                                window,
                            );
                            let draw_pos = point(origin.x + px(f32::from(start_x) * cw), row_y);
                            let _ = shaped.paint(
                                draw_pos,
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

        // 4. Block cursor (solid when focused & blink on; outline when unfocused)
        if cache.engine.cursor_visible() && prepaint.focused {
            let pos = cache.engine.cursor_position();
            if pos.x < cols && pos.y < rows {
                let cx_px = origin.x + px(f32::from(pos.x) * cw);
                let cy_px = origin.y + px(f32::from(pos.y) * ch);
                let symbol = buf[(pos.x, pos.y)].symbol();
                let width = symbol.width().clamp(1, 2) as f32;
                let rect = bounds(point(cx_px, cy_px), size(px(cw * width), m.cell_h));
                window.paint_quad(fill(rect, rgb_to_hsla(palette.text_primary)));
                if !symbol.trim().is_empty() {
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
                        point(cx_px + px(dx), cy_px),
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

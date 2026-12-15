use crate::sdf2d::{PixelOrder, Surface, smooth_brush_points};

/// Six semantic annotation palette colors matching `cst-pilot-desktop.pen` (`vCThi`).
pub const PALETTE_COLORS: [[u8; 4]; 6] = [
    [220, 38, 38, 255],   // Red #DC2626
    [217, 119, 6, 255],   // Amber #D97706
    [22, 163, 74, 255],   // Green #16A34A
    [37, 99, 235, 255],   // Blue #2563EB
    [17, 24, 39, 255],    // Ink #111827
    [255, 255, 255, 255], // White #FFFFFF
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    None,
    Shape,
    Arrow,
    Brush,
    Mosaic,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeStyle {
    Rect,
    Ellipse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowStyle {
    Solid,
    Thin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrushStyle {
    Pen,
    Highlighter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosaicStyle {
    Pixelate,
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosaicShape {
    Box,
    Brush,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextBoxStyle {
    Boxed,
    Plain,
}

/// Active tool options persisted during an F1 session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolOptions {
    pub tool: ToolKind,
    pub shape_style: ShapeStyle,
    pub arrow_style: ArrowStyle,
    pub brush_style: BrushStyle,
    pub mosaic_style: MosaicStyle,
    pub mosaic_shape: MosaicShape,
    pub mosaic_strength: u8, // 1=small(8px), 2=medium(14px), 3=large(22px)
    pub stroke_width: u8,    // 2, 4, 6
    pub text_size: u8,       // 14, 18, 24
    pub text_box: TextBoxStyle,
    pub color_index: usize,
}

impl Default for ToolOptions {
    fn default() -> Self {
        Self {
            tool: ToolKind::None,
            shape_style: ShapeStyle::Rect,
            arrow_style: ArrowStyle::Solid,
            brush_style: BrushStyle::Pen,
            mosaic_style: MosaicStyle::Pixelate,
            mosaic_shape: MosaicShape::Box,
            mosaic_strength: 2,
            stroke_width: 4,
            text_size: 18,
            text_box: TextBoxStyle::Boxed,
            color_index: 0, // Red default for highlighting bugs
        }
    }
}

impl ToolOptions {
    pub fn color(&self) -> [u8; 4] {
        PALETTE_COLORS[self.color_index % PALETTE_COLORS.len()]
    }
}

/// A committed annotation element in virtual-frame coordinates (relative to full frozen desktop).
#[derive(Debug, Clone, PartialEq)]
pub enum Annotation {
    Shape {
        style: ShapeStyle,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        width: u8,
        color: [u8; 4],
    },
    Arrow {
        style: ArrowStyle,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        width: u8,
        color: [u8; 4],
    },
    Brush {
        style: BrushStyle,
        points: Vec<(i32, i32)>,
        width: u8,
        color: [u8; 4],
    },
    MosaicBox {
        style: MosaicStyle,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        strength: u8,
    },
    MosaicStroke {
        style: MosaicStyle,
        points: Vec<(i32, i32)>,
        strength: u8,
    },
    Text {
        x: i32,
        y: i32,
        text: String,
        size: u8,
        box_style: TextBoxStyle,
        color: [u8; 4],
    },
}

/// Undo/Redo history stack for F1 annotations.
#[derive(Debug, Default, Clone)]
pub struct AnnotationStack {
    items: Vec<Annotation>,
    redo: Vec<Annotation>,
    revision: u64,
}

impl AnnotationStack {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
    pub fn push(&mut self, ann: Annotation) {
        self.revision += 1;
        self.items.push(ann);
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        if let Some(last) = self.items.pop() {
            self.revision += 1;
            self.redo.push(last);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo.pop() {
            self.revision += 1;
            self.items.push(next);
            true
        } else {
            false
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.items.clear();
        self.redo.clear();
    }
}

struct Canvas<'a> {
    rgba: &'a mut [u8],
    width: u32,
    height: u32,
}

/// Composites a single non-text vector/mosaic annotation onto an RGBA8 buffer cropped at `(crop_x, crop_y)`.
pub fn composite_single_annotation_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    crop_x: i32,
    crop_y: i32,
    ann: &Annotation,
) {
    let mut canvas = Canvas {
        rgba,
        width,
        height,
    };
    composite_one(&mut canvas, crop_x, crop_y, ann);
}

/// Composites all non-text vector/mosaic annotations onto an RGBA8 buffer cropped at `(crop_x, crop_y)`.
/// Text annotations are rendered either via native ClearType GDI with bundled `Source Han Sans CN`
/// (on Windows overlay) or clean fallback rasterization.
pub fn composite_annotations_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    crop_x: i32,
    crop_y: i32,
    annotations: &[Annotation],
) {
    let mut canvas = Canvas {
        rgba,
        width,
        height,
    };
    for ann in annotations {
        composite_one(&mut canvas, crop_x, crop_y, ann);
    }
}

fn composite_one(canvas: &mut Canvas<'_>, crop_x: i32, crop_y: i32, ann: &Annotation) {
    match ann {
        Annotation::Shape {
            style,
            x0,
            y0,
            x1,
            y1,
            width: sw,
            color,
        } => {
            let left = (x0.min(x1) - crop_x) as f32;
            let right = (x0.max(x1) - crop_x) as f32;
            let top = (y0.min(y1) - crop_y) as f32;
            let bottom = (y0.max(y1) - crop_y) as f32;
            let stroke = f32::from((*sw).max(1));
            let mut surf = Surface::new(canvas.rgba, canvas.width, canvas.height, PixelOrder::Rgba);
            match style {
                ShapeStyle::Rect => {
                    let corner_r = (stroke * 0.45).clamp(1.2, 3.5);
                    surf.stroke_rounded_rect(left, top, right, bottom, corner_r, stroke, *color);
                }
                ShapeStyle::Ellipse => {
                    surf.stroke_ellipse(left, top, right, bottom, stroke, *color);
                }
            }
        }
        Annotation::Arrow {
            style,
            x0,
            y0,
            x1,
            y1,
            width: sw,
            color,
        } => {
            let p0 = ((x0 - crop_x) as f32 + 0.5, (y0 - crop_y) as f32 + 0.5);
            let p1 = ((x1 - crop_x) as f32 + 0.5, (y1 - crop_y) as f32 + 0.5);
            let mut surf = Surface::new(canvas.rgba, canvas.width, canvas.height, PixelOrder::Rgba);
            surf.draw_arrow_aa(
                p0,
                p1,
                f32::from((*sw).max(1)),
                *style == ArrowStyle::Solid,
                *color,
            );
        }
        Annotation::Brush {
            style,
            points,
            width: sw,
            color,
        } => {
            let mut draw_color = *color;
            let radius = match style {
                BrushStyle::Pen => (f32::from((*sw).max(1)) * 0.65).max(1.0),
                BrushStyle::Highlighter => {
                    draw_color[3] = 105;
                    (f32::from((*sw).max(1)) * 2.4).max(4.0)
                }
            };
            let local_raw: Vec<(i32, i32)> = points
                .iter()
                .map(|&(px, py)| (px - crop_x, py - crop_y))
                .collect();
            let smoothed = smooth_brush_points(&local_raw);
            let mut surf = Surface::new(canvas.rgba, canvas.width, canvas.height, PixelOrder::Rgba);
            surf.stroke_polyline_union(&smoothed, radius, draw_color);
        }
        Annotation::MosaicBox {
            style,
            x0,
            y0,
            x1,
            y1,
            strength,
        } => {
            let lx0 = (x0.min(x1) - crop_x).max(0) as u32;
            let ly0 = (y0.min(y1) - crop_y).max(0) as u32;
            let lx1 = (x0.max(x1) - crop_x).clamp(0, canvas.width as i32) as u32;
            let ly1 = (y0.max(y1) - crop_y).clamp(0, canvas.height as i32) as u32;
            apply_mosaic_rect(canvas, (lx0, ly0, lx1, ly1), *style, *strength);
        }
        Annotation::MosaicStroke {
            style,
            points,
            strength,
        } => {
            let radius = match strength {
                1 => 10,
                3 => 24,
                _ => 16,
            };
            let stamp = |canvas: &mut Canvas<'_>, cx: i32, cy: i32| {
                let lx0 = (cx - radius).max(0) as u32;
                let ly0 = (cy - radius).max(0) as u32;
                let lx1 = (cx + radius).clamp(0, canvas.width as i32) as u32;
                let ly1 = (cy + radius).clamp(0, canvas.height as i32) as u32;
                apply_mosaic_rect(canvas, (lx0, ly0, lx1, ly1), *style, *strength);
            };
            if points.len() == 1 {
                let (px, py) = points[0];
                stamp(canvas, px - crop_x, py - crop_y);
            } else {
                // Interpolate along stroke segments so rapid pointer drags never leave unmasked gaps.
                let step = f64::from((radius / 2).max(3));
                for pair in points.windows(2) {
                    let (ax, ay) = (pair[0].0 - crop_x, pair[0].1 - crop_y);
                    let (bx, by) = (pair[1].0 - crop_x, pair[1].1 - crop_y);
                    let dx = f64::from(bx - ax);
                    let dy = f64::from(by - ay);
                    let dist = (dx * dx + dy * dy).sqrt();
                    let steps = (dist / step).ceil().max(1.0) as i32;
                    for i in 0..=steps {
                        let t = f64::from(i) / f64::from(steps);
                        let cx = (f64::from(ax) + dx * t).round() as i32;
                        let cy = (f64::from(ay) + dy * t).round() as i32;
                        stamp(canvas, cx, cy);
                    }
                }
            }
        }
        Annotation::Text { .. } => {
            // Text is rendered in exact stack order via native GDI ClearType in `overlay.rs`.
        }
    }
}

fn apply_mosaic_rect(
    canvas: &mut Canvas<'_>,
    rect: (u32, u32, u32, u32),
    style: MosaicStyle,
    strength: u8,
) {
    let (x0, y0, x1, y1) = rect;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let width = canvas.width;
    let block = match strength {
        1 => 8u32,
        3 => 20u32,
        _ => 13u32,
    };

    match style {
        MosaicStyle::Pixelate => {
            let mut by = y0;
            while by < y1 {
                let by_end = (by + block).min(y1);
                let mut bx = x0;
                while bx < x1 {
                    let bx_end = (bx + block).min(x1);
                    let mut sum_r = 0u64;
                    let mut sum_g = 0u64;
                    let mut sum_b = 0u64;
                    let mut count = 0u64;
                    for y in by..by_end {
                        for x in bx..bx_end {
                            let idx = ((y * width + x) * 4) as usize;
                            sum_r += u64::from(canvas.rgba[idx]);
                            sum_g += u64::from(canvas.rgba[idx + 1]);
                            sum_b += u64::from(canvas.rgba[idx + 2]);
                            count += 1;
                        }
                    }
                    if let (Some(r), Some(g), Some(b)) = (
                        sum_r.checked_div(count),
                        sum_g.checked_div(count),
                        sum_b.checked_div(count),
                    ) {
                        let (r, g, b) = (r as u8, g as u8, b as u8);
                        for y in by..by_end {
                            for x in bx..bx_end {
                                let idx = ((y * width + x) * 4) as usize;
                                canvas.rgba[idx] = r;
                                canvas.rgba[idx + 1] = g;
                                canvas.rgba[idx + 2] = b;
                            }
                        }
                    }
                    bx = bx_end;
                }
                by = by_end;
            }
        }
        MosaicStyle::Blur => {
            let radius = (block / 2).max(3) as i32;
            let rw = (x1 - x0) as usize;
            let rh = (y1 - y0) as usize;
            let mut temp = vec![0u8; rw * rh * 3];

            for row in 0..rh {
                let y = y0 + row as u32;
                for col in 0..rw {
                    let cx = (x0 + col as u32) as i32;
                    let mut sr = 0u32;
                    let mut sg = 0u32;
                    let mut sb = 0u32;
                    let mut cnt = 0u32;
                    let lx0 = (cx - radius).max(x0 as i32);
                    let lx1 = (cx + radius).min(x1 as i32 - 1);
                    for sx in lx0..=lx1 {
                        let idx = ((y * width + sx as u32) * 4) as usize;
                        sr += u32::from(canvas.rgba[idx]);
                        sg += u32::from(canvas.rgba[idx + 1]);
                        sb += u32::from(canvas.rgba[idx + 2]);
                        cnt += 1;
                    }
                    let dst = (row * rw + col) * 3;
                    temp[dst] = (sr / cnt.max(1)) as u8;
                    temp[dst + 1] = (sg / cnt.max(1)) as u8;
                    temp[dst + 2] = (sb / cnt.max(1)) as u8;
                }
            }
            for row in 0..rh {
                let cy = row as i32;
                let ly0 = (cy - radius).max(0) as usize;
                let ly1 = (cy + radius).min(rh as i32 - 1) as usize;
                for col in 0..rw {
                    let mut sr = 0u32;
                    let mut sg = 0u32;
                    let mut sb = 0u32;
                    let mut cnt = 0u32;
                    for sy in ly0..=ly1 {
                        let src = (sy * rw + col) * 3;
                        sr += u32::from(temp[src]);
                        sg += u32::from(temp[src + 1]);
                        sb += u32::from(temp[src + 2]);
                        cnt += 1;
                    }
                    let dst = (((y0 + row as u32) * width + (x0 + col as u32)) * 4) as usize;
                    canvas.rgba[dst] = (sr / cnt.max(1)) as u8;
                    canvas.rgba[dst + 1] = (sg / cnt.max(1)) as u8;
                    canvas.rgba[dst + 2] = (sb / cnt.max(1)) as u8;
                }
            }
        }
    }
}

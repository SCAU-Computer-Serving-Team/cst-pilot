#![cfg_attr(not(windows), allow(dead_code))]

//! Zero-dependency analytical SDF 2D anti-aliased software rasterizer shared by
//! `annotate.rs` (RGBA8 output buffer) and `overlay.rs` (BGRA8 Win32 DIB surface).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PixelOrder {
    Rgba,
    Bgra,
}

pub(crate) struct Surface<'a> {
    pub(crate) buf: &'a mut [u8],
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) order: PixelOrder,
}

impl<'a> Surface<'a> {
    #[inline]
    pub(crate) fn new(buf: &'a mut [u8], width: u32, height: u32, order: PixelOrder) -> Self {
        Self {
            buf,
            width,
            height,
            order,
        }
    }

    #[inline]
    pub(crate) fn blend_pixel_cov(&mut self, x: i32, y: i32, color: [u8; 4], cov: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || cov <= 0.0 {
            return;
        }
        let a = ((f32::from(color[3]) * cov.min(1.0)) + 0.5) as u16;
        if a == 0 {
            return;
        }
        let idx = ((y as u32 * self.width + x as u32) * 4) as usize;
        if idx + 3 >= self.buf.len() {
            return;
        }
        let (c0, c1, c2) = match self.order {
            PixelOrder::Rgba => (color[0], color[1], color[2]),
            PixelOrder::Bgra => (color[2], color[1], color[0]),
        };
        if a >= 255 {
            self.buf[idx] = c0;
            self.buf[idx + 1] = c1;
            self.buf[idx + 2] = c2;
            self.buf[idx + 3] = 255;
        } else {
            let inv = 255 - a;
            self.buf[idx] =
                ((u16::from(c0) * a + u16::from(self.buf[idx]) * inv + 127) / 255) as u8;
            self.buf[idx + 1] =
                ((u16::from(c1) * a + u16::from(self.buf[idx + 1]) * inv + 127) / 255) as u8;
            self.buf[idx + 2] =
                ((u16::from(c2) * a + u16::from(self.buf[idx + 2]) * inv + 127) / 255) as u8;
            self.buf[idx + 3] = 255;
        }
    }

    #[inline]
    pub(crate) fn blend_pixel_alpha(&mut self, x: i32, y: i32, color: [u8; 4], alpha_u8: u8) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || alpha_u8 == 0 {
            return;
        }
        let a = (u16::from(color[3]) * u16::from(alpha_u8) + 127) / 255;
        if a == 0 {
            return;
        }
        let idx = ((y as u32 * self.width + x as u32) * 4) as usize;
        if idx + 3 >= self.buf.len() {
            return;
        }
        let (c0, c1, c2) = match self.order {
            PixelOrder::Rgba => (color[0], color[1], color[2]),
            PixelOrder::Bgra => (color[2], color[1], color[0]),
        };
        if a >= 255 {
            self.buf[idx] = c0;
            self.buf[idx + 1] = c1;
            self.buf[idx + 2] = c2;
            self.buf[idx + 3] = 255;
        } else {
            let inv = 255 - a;
            self.buf[idx] =
                ((u16::from(c0) * a + u16::from(self.buf[idx]) * inv + 127) / 255) as u8;
            self.buf[idx + 1] =
                ((u16::from(c1) * a + u16::from(self.buf[idx + 1]) * inv + 127) / 255) as u8;
            self.buf[idx + 2] =
                ((u16::from(c2) * a + u16::from(self.buf[idx + 2]) * inv + 127) / 255) as u8;
            self.buf[idx + 3] = 255;
        }
    }

    pub(crate) fn fill_rect(
        &mut self,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        color: [u8; 4],
    ) {
        let x0 = left.max(0);
        let y0 = top.max(0);
        let x1 = right.min(self.width as i32);
        let y1 = bottom.min(self.height as i32);
        if x1 <= x0 || y1 <= y0 || color[3] == 0 {
            return;
        }
        if color[3] == 255 {
            let px = match self.order {
                PixelOrder::Rgba => [color[0], color[1], color[2], 255],
                PixelOrder::Bgra => [color[2], color[1], color[0], 255],
            };
            let stride = self.width as usize * 4;
            let row_start = x0 as usize * 4;
            let row_end = x1 as usize * 4;
            for y in y0 as usize..y1 as usize {
                let off = y * stride;
                if off + row_end > self.buf.len() {
                    break;
                }
                for dst in self.buf[off + row_start..off + row_end]
                    .as_chunks_mut::<4>()
                    .0
                {
                    *dst = px;
                }
            }
            return;
        }
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_pixel_alpha(x, y, color, 255);
            }
        }
    }

    /// Subtle soft elevation shadow beneath floating rounded UI surfaces.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fill_rounded_shadow(
        &mut self,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        radius: f32,
        blur: f32,
        offset_y: f32,
        alpha: u8,
    ) {
        if blur <= 0.5 || alpha == 0 {
            return;
        }
        let cx = (left + right) * 0.5;
        let cy = (top + bottom) * 0.5 + offset_y;
        let hx = ((right - left) * 0.5).max(0.5);
        let hy = ((bottom - top) * 0.5).max(0.5);
        let r = radius.clamp(0.0, hx.min(hy));
        let pad = blur.ceil() as i32 + 1;
        let x0 = ((left.floor() as i32) - pad).max(0);
        let y0 = (((top + offset_y).floor() as i32) - pad).max(0);
        let x1 = ((right.ceil() as i32) + pad).min(self.width as i32);
        let y1 = (((bottom + offset_y).ceil() as i32) + pad).min(self.height as i32);
        let inv_blur = 1.0 / blur;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let sd = sd_rounded_box(px - cx, py - cy, hx, hy, r);
                if sd >= blur {
                    continue;
                }
                let t = (1.0 - (sd.max(0.0) * inv_blur)).clamp(0.0, 1.0);
                // Smooth quadratic falloff mimics Gaussian elevation shadow cheaply.
                let cov = t * t;
                if cov > 0.004 {
                    self.blend_pixel_cov(x, y, [0, 0, 0, alpha], cov);
                }
            }
        }
    }

    /// Anti-aliased filled rounded rectangle with optional crisp inner border.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fill_rounded_rect(
        &mut self,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        radius: f32,
        fill: [u8; 4],
        border: Option<([u8; 4], f32)>,
    ) {
        if right <= left || bottom <= top {
            return;
        }
        let cx = (left + right) * 0.5;
        let cy = (top + bottom) * 0.5;
        let hx = (right - left) * 0.5;
        let hy = (bottom - top) * 0.5;
        let r = radius.clamp(0.0, hx.min(hy));
        let x0 = (left.floor() as i32 - 1).max(0);
        let y0 = (top.floor() as i32 - 1).max(0);
        let x1 = (right.ceil() as i32 + 1).min(self.width as i32);
        let y1 = (bottom.ceil() as i32 + 1).min(self.height as i32);

        let (border_color, border_w) = border.unwrap_or(([0, 0, 0, 0], 0.0));
        let has_border = border_w > 0.0 && border_color[3] > 0;

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let sd = sd_rounded_box(px - cx, py - cy, hx, hy, r);
                let outer_cov = (0.5 - sd).clamp(0.0, 1.0);
                if outer_cov <= 0.0 {
                    continue;
                }
                if !has_border {
                    self.blend_pixel_cov(x, y, fill, outer_cov);
                } else {
                    let inner_cov = (0.5 - (sd + border_w)).clamp(0.0, 1.0);
                    if inner_cov >= 1.0 {
                        self.blend_pixel_cov(x, y, fill, 1.0);
                    } else if inner_cov <= 0.0 {
                        self.blend_pixel_cov(x, y, border_color, outer_cov);
                    } else {
                        // Mix fill and border smoothly across the 1px inner transition,
                        // then composite with `outer_cov` for crisp subpixel outer edge.
                        let b_t = 1.0 - inner_cov;
                        let mixed = [
                            (f32::from(fill[0]) * inner_cov
                                + f32::from(border_color[0]) * b_t
                                + 0.5) as u8,
                            (f32::from(fill[1]) * inner_cov
                                + f32::from(border_color[1]) * b_t
                                + 0.5) as u8,
                            (f32::from(fill[2]) * inner_cov
                                + f32::from(border_color[2]) * b_t
                                + 0.5) as u8,
                            (f32::from(fill[3]) * inner_cov
                                + f32::from(border_color[3]) * b_t
                                + 0.5) as u8,
                        ];
                        self.blend_pixel_cov(x, y, mixed, outer_cov);
                    }
                }
            }
        }
    }

    /// Anti-aliased rounded-rectangle outline centered along the given box inset by half-stroke.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stroke_rounded_rect(
        &mut self,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        radius: f32,
        stroke_w: f32,
        color: [u8; 4],
    ) {
        if right <= left || bottom <= top || stroke_w <= 0.0 {
            return;
        }
        let half_s = stroke_w * 0.5;
        let cx = (left + right) * 0.5;
        let cy = (top + bottom) * 0.5;
        let hx = ((right - left) * 0.5 - half_s).max(0.0);
        let hy = ((bottom - top) * 0.5 - half_s).max(0.0);
        let r = (radius - half_s).clamp(0.0, hx.min(hy));
        let pad = half_s.ceil() as i32 + 2;
        let x0 = (left.floor() as i32 - pad).max(0);
        let y0 = (top.floor() as i32 - pad).max(0);
        let x1 = (right.ceil() as i32 + pad).min(self.width as i32);
        let y1 = (bottom.ceil() as i32 + pad).min(self.height as i32);

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let d = sd_rounded_box(px - cx, py - cy, hx, hy, r).abs() - half_s;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel_cov(x, y, color, cov);
                }
            }
        }
    }

    /// Anti-aliased filled circle with optional crisp inner border.
    pub(crate) fn fill_circle(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        fill: [u8; 4],
        border: Option<([u8; 4], f32)>,
    ) {
        if radius <= 0.0 {
            return;
        }
        let pad = radius.ceil() as i32 + 2;
        let x0 = (cx.floor() as i32 - pad).max(0);
        let y0 = (cy.floor() as i32 - pad).max(0);
        let x1 = (cx.ceil() as i32 + pad).min(self.width as i32);
        let y1 = (cy.ceil() as i32 + pad).min(self.height as i32);
        let (border_color, border_w) = border.unwrap_or(([0, 0, 0, 0], 0.0));
        let has_border = border_w > 0.0 && border_color[3] > 0;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let sd = dx.hypot(dy) - radius;
                let outer_cov = (0.5 - sd).clamp(0.0, 1.0);
                if outer_cov <= 0.0 {
                    continue;
                }
                if !has_border {
                    self.blend_pixel_cov(x, y, fill, outer_cov);
                } else {
                    let inner_cov = (0.5 - (sd + border_w)).clamp(0.0, 1.0);
                    if inner_cov >= 1.0 {
                        self.blend_pixel_cov(x, y, fill, 1.0);
                    } else if inner_cov <= 0.0 {
                        self.blend_pixel_cov(x, y, border_color, outer_cov);
                    } else {
                        let b_t = 1.0 - inner_cov;
                        let mixed = [
                            (f32::from(fill[0]) * inner_cov
                                + f32::from(border_color[0]) * b_t
                                + 0.5) as u8,
                            (f32::from(fill[1]) * inner_cov
                                + f32::from(border_color[1]) * b_t
                                + 0.5) as u8,
                            (f32::from(fill[2]) * inner_cov
                                + f32::from(border_color[2]) * b_t
                                + 0.5) as u8,
                            (f32::from(fill[3]) * inner_cov
                                + f32::from(border_color[3]) * b_t
                                + 0.5) as u8,
                        ];
                        self.blend_pixel_cov(x, y, mixed, outer_cov);
                    }
                }
            }
        }
    }

    /// Anti-aliased circle stroke centered at `(cx, cy)` with radius `radius` and thickness `stroke_w`.
    pub(crate) fn stroke_circle(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        color: [u8; 4],
    ) {
        if radius <= 0.0 || stroke_w <= 0.0 {
            return;
        }
        let half_s = stroke_w * 0.5;
        let pad = (radius + half_s).ceil() as i32 + 2;
        let x0 = (cx.floor() as i32 - pad).max(0);
        let y0 = (cy.floor() as i32 - pad).max(0);
        let x1 = (cx.ceil() as i32 + pad).min(self.width as i32);
        let y1 = (cy.ceil() as i32 + pad).min(self.height as i32);

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let d = (dx.hypot(dy) - radius).abs() - half_s;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel_cov(x, y, color, cov);
                }
            }
        }
    }

    /// Anti-aliased ellipse outline with analytical gradient-normalized distance.
    pub(crate) fn stroke_ellipse(
        &mut self,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        stroke_w: f32,
        color: [u8; 4],
    ) {
        let half_s = (stroke_w * 0.5).max(0.5);
        let rx = ((right - left) * 0.5 - half_s).max(0.5);
        let ry = ((bottom - top) * 0.5 - half_s).max(0.5);
        if (right - left) < 2.0 || (bottom - top) < 2.0 {
            return;
        }
        let cx = (left + right) * 0.5;
        let cy = (top + bottom) * 0.5;
        let pad = half_s.ceil() as i32 + 2;
        let x0 = (left.floor() as i32 - pad).max(0);
        let y0 = (top.floor() as i32 - pad).max(0);
        let x1 = (right.ceil() as i32 + pad).min(self.width as i32);
        let y1 = (bottom.ceil() as i32 + pad).min(self.height as i32);
        let inv_rx = 1.0 / rx;
        let inv_ry = 1.0 / ry;
        let inv_rx2 = inv_rx * inv_rx;
        let inv_ry2 = inv_ry * inv_ry;

        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - cx;
                let k0 = (dx * inv_rx).hypot(dy * inv_ry);
                let k1 = (dx * inv_rx2).hypot(dy * inv_ry2);
                let sd = if k1 < 1e-6 {
                    -rx.min(ry)
                } else {
                    k0 * (k0 - 1.0) / k1
                };
                let d = sd.abs() - half_s;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel_cov(x, y, color, cov);
                }
            }
        }
    }

    /// Renders a multi-segment polyline with unified SDF coverage (`max` per pixel),
    /// preventing joint double-blending on semi-transparent highlighters and providing silky AA.
    pub(crate) fn stroke_polyline_union(
        &mut self,
        points: &[(f32, f32)],
        radius: f32,
        color: [u8; 4],
    ) {
        if points.is_empty() || radius <= 0.0 {
            return;
        }
        if points.len() == 1 {
            self.fill_circle(points[0].0, points[0].1, radius, color, None);
            return;
        }

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(px, py) in points {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        let pad = radius.ceil() as i32 + 2;
        let bx0 = (min_x.floor() as i32 - pad).max(0);
        let by0 = (min_y.floor() as i32 - pad).max(0);
        let bx1 = (max_x.ceil() as i32 + pad).min(self.width as i32);
        let by1 = (max_y.ceil() as i32 + pad).min(self.height as i32);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let bw = (bx1 - bx0) as usize;
        let bh = (by1 - by0) as usize;
        let mut cov_buf = vec![0u8; bw * bh];

        for pair in points.windows(2) {
            stamp_capsule_coverage(&mut cov_buf, bx0, by0, bw, bh, pair[0], pair[1], radius);
        }

        for row in 0..bh {
            let y = by0 + row as i32;
            let row_off = row * bw;
            for col in 0..bw {
                let c = cov_buf[row_off + col];
                if c > 0 {
                    self.blend_pixel_alpha(bx0 + col as i32, y, color, c);
                }
            }
        }
    }

    /// Unified anti-aliased arrow (both `Solid` filled head and `Thin` open chevron).
    pub(crate) fn draw_arrow_aa(
        &mut self,
        p0: (f32, f32),
        p1: (f32, f32),
        stroke: f32,
        solid: bool,
        color: [u8; 4],
    ) {
        let dx = p1.0 - p0.0;
        let dy = p1.1 - p0.1;
        let len = dx.hypot(dy);
        if len < 2.0 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let head_len = (stroke * 4.4).clamp(13.0, 32.0).min(len * 0.65);
        let head_half_w = head_len * 0.44;

        let bx = p1.0 - ux * head_len;
        let by = p1.1 - uy * head_len;
        let nx = -uy;
        let ny = ux;
        let left_pt = (bx + nx * head_half_w, by + ny * head_half_w);
        let right_pt = (bx - nx * head_half_w, by - ny * head_half_w);

        let radius = if solid {
            (stroke * 0.55).max(1.2)
        } else {
            (stroke * 0.44).max(1.0)
        };
        let shaft_end = if solid {
            (p1.0 - ux * (head_len * 0.72), p1.1 - uy * (head_len * 0.72))
        } else {
            (p1.0 - ux * (radius * 0.4), p1.1 - uy * (radius * 0.4))
        };

        let min_x = p0.0.min(p1.0).min(left_pt.0).min(right_pt.0);
        let min_y = p0.1.min(p1.1).min(left_pt.1).min(right_pt.1);
        let max_x = p0.0.max(p1.0).max(left_pt.0).max(right_pt.0);
        let max_y = p0.1.max(p1.1).max(left_pt.1).max(right_pt.1);
        let pad = radius.ceil() as i32 + 2;
        let bx0 = (min_x.floor() as i32 - pad).max(0);
        let by0 = (min_y.floor() as i32 - pad).max(0);
        let bx1 = (max_x.ceil() as i32 + pad).min(self.width as i32);
        let by1 = (max_y.ceil() as i32 + pad).min(self.height as i32);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let bw = (bx1 - bx0) as usize;
        let bh = (by1 - by0) as usize;
        let mut cov_buf = vec![0u8; bw * bh];

        stamp_capsule_coverage(&mut cov_buf, bx0, by0, bw, bh, p0, shaft_end, radius);
        if solid {
            stamp_triangle_coverage(&mut cov_buf, bx0, by0, bw, bh, p1, left_pt, right_pt);
        } else {
            stamp_capsule_coverage(&mut cov_buf, bx0, by0, bw, bh, p1, left_pt, radius);
            stamp_capsule_coverage(&mut cov_buf, bx0, by0, bw, bh, p1, right_pt, radius);
        }

        for row in 0..bh {
            let y = by0 + row as i32;
            let row_off = row * bw;
            for col in 0..bw {
                let c = cov_buf[row_off + col];
                if c > 0 {
                    self.blend_pixel_alpha(bx0 + col as i32, y, color, c);
                }
            }
        }
    }
}

/// Smooths a raw pointer polyline via jitter filtering + quadratic Bezier midpoint subdivision.
pub(crate) fn smooth_brush_points(raw: &[(i32, i32)]) -> Vec<(f32, f32)> {
    if raw.is_empty() {
        return Vec::new();
    }
    if raw.len() == 1 {
        return vec![(raw[0].0 as f32 + 0.5, raw[0].1 as f32 + 0.5)];
    }

    // 1. Filter high-frequency micro-jitter (< 2.5px) while preserving endpoints.
    let mut filtered: Vec<(f32, f32)> = Vec::with_capacity(raw.len());
    filtered.push((raw[0].0 as f32 + 0.5, raw[0].1 as f32 + 0.5));
    for &(x, y) in &raw[1..raw.len() - 1] {
        let fx = x as f32 + 0.5;
        let fy = y as f32 + 0.5;
        let last = *filtered.last().unwrap();
        if (fx - last.0).hypot(fy - last.1) >= 2.5 {
            filtered.push((fx, fy));
        }
    }
    let last_raw = raw[raw.len() - 1];
    let last_pt = (last_raw.0 as f32 + 0.5, last_raw.1 as f32 + 0.5);
    if filtered.last().copied() != Some(last_pt) {
        filtered.push(last_pt);
    }

    if filtered.len() <= 2 {
        return filtered;
    }

    // 2. Quadratic Bezier midpoint subdivision for C1-continuous silky hand-drawn curves.
    let mut out = Vec::with_capacity(filtered.len() * 4);
    out.push(filtered[0]);
    for i in 1..filtered.len() - 1 {
        let prev = filtered[i - 1];
        let ctrl = filtered[i];
        let next = filtered[i + 1];
        let start = if i == 1 {
            prev
        } else {
            ((prev.0 + ctrl.0) * 0.5, (prev.1 + ctrl.1) * 0.5)
        };
        let end = if i + 1 == filtered.len() - 1 {
            next
        } else {
            ((ctrl.0 + next.0) * 0.5, (ctrl.1 + next.1) * 0.5)
        };
        let approx_len =
            (ctrl.0 - start.0).hypot(ctrl.1 - start.1) + (end.0 - ctrl.0).hypot(end.1 - ctrl.1);
        let steps = ((approx_len / 3.0).ceil() as usize).clamp(2, 14);
        for s in 1..=steps {
            let t = s as f32 / steps as f32;
            let inv = 1.0 - t;
            let qx = inv * inv * start.0 + 2.0 * inv * t * ctrl.0 + t * t * end.0;
            let qy = inv * inv * start.1 + 2.0 * inv * t * ctrl.1 + t * t * end.1;
            out.push((qx, qy));
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum GlyphKind {
    Square,
    Circle,
    ArrowUpRight,
    Pencil,
    MosaicGrid,
    TypeT,
    Undo,
    Redo,
    CancelX,
    Check,
}

/// Renders crisp subpixel anti-aliased Lucide-calibrated 24x24 toolbar icons into a `Surface`.
pub(crate) fn draw_toolbar_glyph(
    surface: &mut Surface<'_>,
    rect: (i32, i32, i32, i32),
    glyph: GlyphKind,
    color: [u8; 4],
    scale: f32,
) {
    let (rl, rt, rr, rb) = rect;
    let cx = (rl + rr) as f32 * 0.5;
    let cy = (rt + rb) as f32 * 0.5;
    // Map Lucide 24x24 viewBox onto 18dp physical square centered in button rect.
    let unit = (18.0 * scale) / 24.0;
    let half_w = (0.9 * scale).max(0.75); // ~1.8dp crisp stroke width
    let pt =
        |gx: f32, gy: f32| -> (f32, f32) { (cx + (gx - 12.0) * unit, cy + (gy - 12.0) * unit) };

    let bx0 = (rl - 2).max(0);
    let by0 = (rt - 2).max(0);
    let bx1 = (rr + 2).min(surface.width as i32);
    let by1 = (rb + 2).min(surface.height as i32);
    if bx1 <= bx0 || by1 <= by0 {
        return;
    }
    let bw = (bx1 - bx0) as usize;
    let bh = (by1 - by0) as usize;
    let mut cov_buf = vec![0u8; bw * bh];

    let seg = |buf: &mut [u8], a: (f32, f32), b: (f32, f32)| {
        stamp_capsule_coverage(buf, bx0, by0, bw, bh, a, b, half_w);
    };

    match glyph {
        GlyphKind::Square => {
            stamp_rounded_rect_stroke_coverage(
                &mut cov_buf,
                bx0,
                by0,
                bw,
                bh,
                cx,
                cy,
                7.2 * unit,
                7.2 * unit,
                2.5 * unit,
                half_w,
            );
        }
        GlyphKind::Circle => {
            stamp_circle_stroke_coverage(
                &mut cov_buf,
                bx0,
                by0,
                bw,
                bh,
                cx,
                cy,
                7.6 * unit,
                half_w,
            );
        }
        GlyphKind::ArrowUpRight => {
            seg(&mut cov_buf, pt(7.0, 17.0), pt(17.0, 7.0));
            seg(&mut cov_buf, pt(9.0, 7.0), pt(17.0, 7.0));
            seg(&mut cov_buf, pt(17.0, 7.0), pt(17.0, 15.0));
        }
        GlyphKind::Pencil => {
            // Lucide pencil: smooth rounded cap + tilted shaft + sharp nib + ferrule line.
            let p_tip = pt(4.4, 19.6);
            let p_bl = pt(5.5, 14.7);
            let p_br = pt(9.3, 18.5);
            let p_tl = pt(15.0, 5.2);
            let p_tr = pt(18.8, 9.0);
            let p_cap_l = pt(16.2, 4.0);
            let p_cap_t = pt(18.0, 4.4);
            let p_cap_r = pt(19.6, 6.0);
            let p_cap_b = pt(20.0, 7.8);
            seg(&mut cov_buf, p_tip, p_bl);
            seg(&mut cov_buf, p_bl, p_tl);
            seg(&mut cov_buf, p_tl, p_cap_l);
            seg(&mut cov_buf, p_cap_l, p_cap_t);
            seg(&mut cov_buf, p_cap_t, p_cap_r);
            seg(&mut cov_buf, p_cap_r, p_cap_b);
            seg(&mut cov_buf, p_cap_b, p_tr);
            seg(&mut cov_buf, p_tr, p_br);
            seg(&mut cov_buf, p_br, p_tip);
            // Ferrule line separating eraser cap from body
            seg(&mut cov_buf, pt(13.4, 6.8), pt(17.2, 10.6));
        }
        GlyphKind::MosaicGrid => {
            stamp_rounded_rect_stroke_coverage(
                &mut cov_buf,
                bx0,
                by0,
                bw,
                bh,
                cx,
                cy,
                7.2 * unit,
                7.2 * unit,
                2.5 * unit,
                half_w,
            );
            seg(&mut cov_buf, pt(12.0, 4.8), pt(12.0, 19.2));
            seg(&mut cov_buf, pt(4.8, 12.0), pt(19.2, 12.0));
        }
        GlyphKind::TypeT => {
            seg(&mut cov_buf, pt(5.5, 8.2), pt(5.5, 6.0));
            seg(&mut cov_buf, pt(5.5, 6.0), pt(18.5, 6.0));
            seg(&mut cov_buf, pt(18.5, 6.0), pt(18.5, 8.2));
            seg(&mut cov_buf, pt(12.0, 6.0), pt(12.0, 18.5));
            seg(&mut cov_buf, pt(8.8, 18.5), pt(15.2, 18.5));
        }
        GlyphKind::Undo => {
            // Arrow head pointing left at (6.0, 9.2)
            seg(&mut cov_buf, pt(9.6, 5.6), pt(6.0, 9.2));
            seg(&mut cov_buf, pt(6.0, 9.2), pt(9.6, 12.8));
            // Top bar into smooth right circular arc returning along bottom
            seg(&mut cov_buf, pt(6.0, 9.2), pt(14.0, 9.2));
            let arc_cx = 14.0;
            let arc_cy = 13.6;
            let arc_r = 4.4;
            let steps = 12;
            let mut prev = pt(arc_cx, arc_cy - arc_r);
            for i in 1..=steps {
                let ang =
                    -std::f32::consts::FRAC_PI_2 + (i as f32 / steps as f32) * std::f32::consts::PI;
                let cur = pt(arc_cx + arc_r * ang.cos(), arc_cy + arc_r * ang.sin());
                seg(&mut cov_buf, prev, cur);
                prev = cur;
            }
            seg(&mut cov_buf, pt(14.0, 18.0), pt(10.0, 18.0));
        }
        GlyphKind::Redo => {
            // Horizontal mirror of Undo
            seg(&mut cov_buf, pt(14.4, 5.6), pt(18.0, 9.2));
            seg(&mut cov_buf, pt(18.0, 9.2), pt(14.4, 12.8));
            seg(&mut cov_buf, pt(18.0, 9.2), pt(10.0, 9.2));
            let arc_cx = 10.0;
            let arc_cy = 13.6;
            let arc_r = 4.4;
            let steps = 12;
            let mut prev = pt(arc_cx, arc_cy - arc_r);
            for i in 1..=steps {
                let ang =
                    -std::f32::consts::FRAC_PI_2 - (i as f32 / steps as f32) * std::f32::consts::PI;
                let cur = pt(arc_cx + arc_r * ang.cos(), arc_cy + arc_r * ang.sin());
                seg(&mut cov_buf, prev, cur);
                prev = cur;
            }
            seg(&mut cov_buf, pt(10.0, 18.0), pt(14.0, 18.0));
        }
        GlyphKind::CancelX => {
            seg(&mut cov_buf, pt(7.0, 7.0), pt(17.0, 17.0));
            seg(&mut cov_buf, pt(17.0, 7.0), pt(7.0, 17.0));
        }
        GlyphKind::Check => {
            seg(&mut cov_buf, pt(5.5, 12.6), pt(9.8, 17.0));
            seg(&mut cov_buf, pt(9.8, 17.0), pt(18.5, 7.5));
        }
    }

    for row in 0..bh {
        let y = by0 + row as i32;
        let row_off = row * bw;
        for col in 0..bw {
            let c = cov_buf[row_off + col];
            if c > 0 {
                surface.blend_pixel_alpha(bx0 + col as i32, y, color, c);
            }
        }
    }
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = px.abs() - (hx - r);
    let qy = py.abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom <= 1e-8 {
        0.0
    } else {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    };
    (pax - bax * h).hypot(pay - bay * h)
}

#[inline]
fn sd_triangle(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);

    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);

    let dot2 = |a: (f32, f32), b: (f32, f32)| a.0 * b.0 + a.1 * b.1;
    let pq0 = {
        let t = (dot2(v0, e0) / dot2(e0, e0).max(1e-8)).clamp(0.0, 1.0);
        (v0.0 - e0.0 * t, v0.1 - e0.1 * t)
    };
    let pq1 = {
        let t = (dot2(v1, e1) / dot2(e1, e1).max(1e-8)).clamp(0.0, 1.0);
        (v1.0 - e1.0 * t, v1.1 - e1.1 * t)
    };
    let pq2 = {
        let t = (dot2(v2, e2) / dot2(e2, e2).max(1e-8)).clamp(0.0, 1.0);
        (v2.0 - e2.0 * t, v2.1 - e2.1 * t)
    };

    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let d0 = (dot2(pq0, pq0), s * (v0.0 * e0.1 - v0.1 * e0.0));
    let d1 = (dot2(pq1, pq1), s * (v1.0 * e1.1 - v1.1 * e1.0));
    let d2 = (dot2(pq2, pq2), s * (v2.0 * e2.1 - v2.1 * e2.0));

    let min_d2 = d0.0.min(d1.0).min(d2.0);
    let min_s = d0.1.min(d1.1).min(d2.1);
    -min_d2.sqrt() * min_s.signum()
}

#[allow(clippy::too_many_arguments)]
fn stamp_capsule_coverage(
    cov_buf: &mut [u8],
    bx0: i32,
    by0: i32,
    bw: usize,
    bh: usize,
    a: (f32, f32),
    b: (f32, f32),
    radius: f32,
) {
    let pad = radius.ceil() as i32 + 2;
    let x0 = (a.0.min(b.0).floor() as i32 - pad).max(bx0);
    let y0 = (a.1.min(b.1).floor() as i32 - pad).max(by0);
    let x1 = (a.0.max(b.0).ceil() as i32 + pad).min(bx0 + bw as i32);
    let y1 = (a.1.max(b.1).ceil() as i32 + pad).min(by0 + bh as i32);
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row_off = (y - by0) as usize * bw;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = sd_segment(px, py, a.0, a.1, b.0, b.1) - radius;
            let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            if cov > 0 {
                let idx = row_off + (x - bx0) as usize;
                if cov > cov_buf[idx] {
                    cov_buf[idx] = cov;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_triangle_coverage(
    cov_buf: &mut [u8],
    bx0: i32,
    by0: i32,
    bw: usize,
    bh: usize,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
) {
    let x0 = (p0.0.min(p1.0).min(p2.0).floor() as i32 - 2).max(bx0);
    let y0 = (p0.1.min(p1.1).min(p2.1).floor() as i32 - 2).max(by0);
    let x1 = (p0.0.max(p1.0).max(p2.0).ceil() as i32 + 2).min(bx0 + bw as i32);
    let y1 = (p0.1.max(p1.1).max(p2.1).ceil() as i32 + 2).min(by0 + bh as i32);
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row_off = (y - by0) as usize * bw;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = sd_triangle(px, py, p0, p1, p2);
            let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            if cov > 0 {
                let idx = row_off + (x - bx0) as usize;
                if cov > cov_buf[idx] {
                    cov_buf[idx] = cov;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_rounded_rect_stroke_coverage(
    cov_buf: &mut [u8],
    bx0: i32,
    by0: i32,
    bw: usize,
    bh: usize,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
    half_w: f32,
) {
    let pad = half_w.ceil() as i32 + 2;
    let x0 = ((cx - hx).floor() as i32 - pad).max(bx0);
    let y0 = ((cy - hy).floor() as i32 - pad).max(by0);
    let x1 = ((cx + hx).ceil() as i32 + pad).min(bx0 + bw as i32);
    let y1 = ((cy + hy).ceil() as i32 + pad).min(by0 + bh as i32);
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row_off = (y - by0) as usize * bw;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = sd_rounded_box(px - cx, py - cy, hx, hy, r).abs() - half_w;
            let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            if cov > 0 {
                let idx = row_off + (x - bx0) as usize;
                if cov > cov_buf[idx] {
                    cov_buf[idx] = cov;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_circle_stroke_coverage(
    cov_buf: &mut [u8],
    bx0: i32,
    by0: i32,
    bw: usize,
    bh: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    half_w: f32,
) {
    let pad = (radius + half_w).ceil() as i32 + 2;
    let x0 = (cx.floor() as i32 - pad).max(bx0);
    let y0 = (cy.floor() as i32 - pad).max(by0);
    let x1 = (cx.ceil() as i32 + pad).min(bx0 + bw as i32);
    let y1 = (cy.ceil() as i32 + pad).min(by0 + bh as i32);
    for y in y0..y1 {
        let dy = (y as f32 + 0.5) - cy;
        let row_off = (y - by0) as usize * bw;
        for x in x0..x1 {
            let dx = (x as f32 + 0.5) - cx;
            let d = (dx.hypot(dy) - radius).abs() - half_w;
            let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            if cov > 0 {
                let idx = row_off + (x - bx0) as usize;
                if cov > cov_buf[idx] {
                    cov_buf[idx] = cov;
                }
            }
        }
    }
}

/// Computes high-contrast text foreground, fill, and optional border for text box annotations.
pub(crate) fn text_box_colors(
    chosen: [u8; 4],
    boxed: bool,
) -> ([u8; 4], Option<[u8; 4]>, Option<[u8; 4]>) {
    if !boxed {
        return (chosen, None, None);
    }
    let luma = u32::from(chosen[0]) * 299 + u32::from(chosen[1]) * 587 + u32::from(chosen[2]) * 114;
    if luma >= 186_000 {
        ([17, 24, 39, 255], Some(chosen), Some([212, 212, 216, 255]))
    } else {
        ([255, 255, 255, 255], Some(chosen), None)
    }
}

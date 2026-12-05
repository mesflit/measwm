//! A small anti-aliased 2D rasterizer for the bar, the app menu and the sky.
//!
//! Pixels are premultiplied ARGB8888 (bytes B, G, R, A), what the renderer
//! uploads as is. Coordinates are logical; the canvas multiplies by its scale,
//! so HiDPI outputs get sharp shapes and text. Everything here runs only when
//! the content changes, never per frame.

use crate::config::Rgba;

#[derive(Debug, Clone)]
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub scale: f32,
    pub px: Vec<u8>,
}

#[inline]
fn coverage(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

/// Signed distance from (px, py) to a rounded box centred at the origin.
#[inline]
fn sd_round_box(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = px.abs() - hw + r;
    let qy = py.abs() - hh + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

impl Canvas {
    /// `w` and `h` are logical; the pixel size is rounded up.
    pub fn new(w: f32, h: f32, scale: f32) -> Self {
        let pw = (w * scale).ceil().max(1.0) as i32;
        let ph = (h * scale).ceil().max(1.0) as i32;
        Self {
            w: pw,
            h: ph,
            scale,
            px: vec![0; (pw * ph * 4) as usize],
        }
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.px.fill(0);
    }

    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, c: [f32; 4], cov: f32) {
        if cov <= 0.0 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let i = ((y * self.w + x) * 4) as usize;
        if cov >= 1.0 && (c[3] >= 1.0 || self.px[i + 3] == 0) {
            let q = |v: f32| (v * 255.0).round() as u8;
            self.px[i..i + 4].copy_from_slice(&[q(c[2]), q(c[1]), q(c[0]), q(c[3])]);
            return;
        }
        let a = c[3] * cov;
        let inv = 1.0 - a;
        let p = &mut self.px[i..i + 4];
        p[0] = (c[2] * cov * 255.0 + p[0] as f32 * inv).round().min(255.0) as u8;
        p[1] = (c[1] * cov * 255.0 + p[1] as f32 * inv).round().min(255.0) as u8;
        p[2] = (c[0] * cov * 255.0 + p[2] as f32 * inv).round().min(255.0) as u8;
        p[3] = (a * 255.0 + p[3] as f32 * inv).round().min(255.0) as u8;
    }

    /// Runs `f(px, py) -> coverage` over the pixel box covering a logical rect.
    fn shade(&mut self, x: f32, y: f32, w: f32, h: f32, pad: f32, color: Rgba, f: impl Fn(f32, f32) -> f32) {
        let s = self.scale;
        let c = color.premultiplied();
        let x0 = ((x - pad) * s).floor().max(0.0) as i32;
        let y0 = ((y - pad) * s).floor().max(0.0) as i32;
        let x1 = (((x + w + pad) * s).ceil() as i32).min(self.w);
        let y1 = (((y + h + pad) * s).ceil() as i32).min(self.h);
        for py in y0..y1 {
            for px in x0..x1 {
                let cov = f(px as f32 + 0.5, py as f32 + 0.5);
                self.blend_px(px, py, c, cov);
            }
        }
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        self.fill_round_rect(x, y, w, h, 0.0, color);
    }

    /// Blends a solid colour over pixels [x0, x1) of row y; integer math.
    fn span(&mut self, y: i32, x0: i32, x1: i32, c8: [u8; 4]) {
        let (x0, x1) = (x0.max(0), x1.min(self.w));
        if y < 0 || y >= self.h || x0 >= x1 {
            return;
        }
        let row = &mut self.px[((y * self.w + x0) * 4) as usize..((y * self.w + x1) * 4) as usize];
        let inv = 255 - c8[3] as u32;
        if inv == 0 {
            for p in row.chunks_exact_mut(4) {
                p.copy_from_slice(&c8);
            }
            return;
        }
        for p in row.chunks_exact_mut(4) {
            if p[3] == 0 {
                p.copy_from_slice(&c8);
                continue;
            }
            for k in 0..4 {
                p[k] = (c8[k] as u32 + (p[k] as u32 * inv + 127) / 255) as u8;
            }
        }
    }

    pub fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba) {
        let s = self.scale;
        let (cx, cy) = ((x + w / 2.0) * s, (y + h / 2.0) * s);
        let (hw, hh) = (w * s / 2.0, h * s / 2.0);
        let r = (r * s).min(hw).min(hh);
        let c = color.premultiplied();
        let c8 = [c[2], c[1], c[0], c[3]].map(|v| (v * 255.0).round() as u8);
        let y0 = (cy - hh - 1.0).floor().max(0.0) as i32;
        let y1 = ((cy + hh + 1.0).ceil() as i32).min(self.h);
        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs();
            if dy >= hh + 0.5 {
                continue;
            }
            // |dx| up to `inner` is fully covered, up to `outer` partly.
            let (inner, outer) = if dy > hh - 0.5 {
                (-1.0, hw + 0.5)
            } else if dy <= hh - r {
                (hw - 0.5, hw + 0.5)
            } else {
                let k = dy - (hh - r);
                let o = (hw - r) + ((r + 0.5).powi(2) - k * k).max(0.0).sqrt();
                let i = if k < r - 0.5 { (hw - r) + ((r - 0.5).powi(2) - k * k).sqrt() } else { -1.0 };
                (i, o)
            };
            let full0 = (cx - inner - 0.5).ceil() as i32;
            let full1 = (cx + inner - 0.5).floor() as i32 + 1;
            let edge0 = (cx - outer - 0.5).floor() as i32;
            let edge1 = (cx + outer - 0.5).ceil() as i32 + 1;
            let edge = |this: &mut Self, from: i32, to: i32| {
                for px in from.max(0)..to.min(this.w) {
                    let dx = (px as f32 + 0.5 - cx).abs();
                    this.blend_px(px, py, c, coverage(sd_round_box(dx, dy, hw, hh, r)));
                }
            };
            if full0 < full1 {
                edge(self, edge0, full0);
                self.span(py, full0, full1, c8);
                edge(self, full1, edge1);
            } else {
                edge(self, edge0, edge1);
            }
        }
    }

    /// A line of `width` along the inside of a rounded rect.
    pub fn stroke_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, color: Rgba) {
        let s = self.scale;
        let (cx, cy) = ((x + w / 2.0) * s, (y + h / 2.0) * s);
        let (hw, hh) = (w * s / 2.0, h * s / 2.0);
        let r = (r * s).min(hw).min(hh);
        let lw = (width * s).max(1.0);
        let (ix, iy) = (hw - r - lw - 1.0, hh - r - lw - 1.0);
        self.shade(x, y, w, h, 1.0, color, |px, py| {
            let (dx, dy) = ((px - cx).abs(), (py - cy).abs());
            if (dx <= ix && dy <= hh - lw - 1.0) || (dy <= iy && dx <= hw - lw - 1.0) {
                return 0.0;
            }
            let d = sd_round_box(dx, dy, hw, hh, r);
            coverage(d) * coverage(-d - lw)
        });
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba) {
        self.fill_round_rect(cx - r, cy - r, 2.0 * r, 2.0 * r, r, color);
    }

    /// A soft radial glow that fades out to nothing at `r`.
    pub fn glow(&mut self, cx: f32, cy: f32, r: f32, color: Rgba) {
        let s = self.scale;
        let (pcx, pcy, pr) = (cx * s, cy * s, r * s);
        self.shade(cx - r, cy - r, 2.0 * r, 2.0 * r, 0.0, color, |px, py| {
            let d = ((px - pcx).powi(2) + (py - pcy).powi(2)).sqrt() / pr;
            let t = (1.0 - d).clamp(0.0, 1.0);
            t * t
        });
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Rgba) {
        let s = self.scale;
        let (ax, ay, bx, by) = (x0 * s, y0 * s, x1 * s, y1 * s);
        let hw = (width * s).max(1.0) / 2.0;
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let (lx, ly) = (x0.min(x1), y0.min(y1));
        self.shade(lx, ly, (x1 - x0).abs(), (y1 - y0).abs(), width + 1.0, color, |px, py| {
            let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
            let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
            coverage((qx * qx + qy * qy).sqrt() - hw)
        });
    }

    /// Mesale's four-pointed star, `r` from centre to tip.
    pub fn star(&mut self, cx: f32, cy: f32, r: f32, color: Rgba) {
        // Same shape as the logo: tips at r, waist at 0.26 r, rotated 0°.
        let w = 0.26 * r;
        let pts = [
            (0.0, -r),
            (w, -w),
            (r, 0.0),
            (w, w),
            (0.0, r),
            (-w, w),
            (-r, 0.0),
            (-w, -w),
        ];
        let poly: Vec<(f32, f32)> = pts.iter().map(|(x, y)| (cx + x, cy + y)).collect();
        self.fill_polygon(&poly, color);
    }

    /// Fills a simple polygon with 4×4 supersampling. For small icons only.
    pub fn fill_polygon(&mut self, pts: &[(f32, f32)], color: Rgba) {
        let s = self.scale;
        let p: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x * s, y * s)).collect();
        let (minx, maxx) = pts.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (miny, maxy) = pts.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        let inside = |x: f32, y: f32| {
            let mut c = false;
            let mut j = p.len() - 1;
            for i in 0..p.len() {
                let (xi, yi) = p[i];
                let (xj, yj) = p[j];
                if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                    c = !c;
                }
                j = i;
            }
            c
        };
        self.shade(minx, miny, maxx - minx, maxy - miny, 1.0, color, |px, py| {
            let mut n = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    if inside(px - 0.5 + (sx as f32 + 0.5) / 4.0, py - 0.5 + (sy as f32 + 0.5) / 4.0) {
                        n += 1;
                    }
                }
            }
            n as f32 / 16.0
        });
    }

    /// Paints an 8-bit coverage mask (a glyph) at pixel position (x, y).
    pub fn mask(&mut self, x: i32, y: i32, w: usize, h: usize, mask: &[u8], color: Rgba) {
        let c = color.premultiplied();
        for row in 0..h {
            for col in 0..w {
                let m = mask[row * w + col];
                if m != 0 {
                    self.blend_px(x + col as i32, y + row as i32, c, m as f32 / 255.0);
                }
            }
        }
    }

    /// Composites a premultiplied BGRA image at logical position (x, y).
    pub fn image(&mut self, x: f32, y: f32, img: &super::icons::Image) {
        let (x, y) = ((x * self.scale).round() as i32, (y * self.scale).round() as i32);
        for iy in 0..img.h {
            let ty = y + iy;
            if ty < 0 || ty >= self.h {
                continue;
            }
            for ix in 0..img.w {
                let tx = x + ix;
                if tx < 0 || tx >= self.w {
                    continue;
                }
                let si = ((iy * img.w + ix) * 4) as usize;
                let sa = img.px[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let di = ((ty * self.w + tx) * 4) as usize;
                for k in 0..4 {
                    let d = self.px[di + k] as u32;
                    self.px[di + k] = (img.px[si + k] as u32 + (d * (255 - sa) + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    /// Composites another canvas over this one at pixel position (x, y).
    pub fn draw_canvas(&mut self, o: &Canvas, x: i32, y: i32) {
        for oy in 0..o.h {
            let ty = y + oy;
            if ty < 0 || ty >= self.h {
                continue;
            }
            for ox in 0..o.w {
                let tx = x + ox;
                if tx < 0 || tx >= self.w {
                    continue;
                }
                let si = ((oy * o.w + ox) * 4) as usize;
                let sa = o.px[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let di = ((ty * self.w + tx) * 4) as usize;
                for k in 0..4 {
                    let d = self.px[di + k] as u32;
                    self.px[di + k] = (o.px[si + k] as u32 + (d * (255 - sa) + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    /// Writes PNG-free raw RGBA for tests and screenshots.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len());
        for p in self.px.chunks_exact(4) {
            let a = p[3];
            let un = |v: u8| if a == 0 { 0 } else { ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
            out.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), a]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * c.w + x) * 4) as usize;
        [c.px[i], c.px[i + 1], c.px[i + 2], c.px[i + 3]]
    }

    #[test]
    fn round_rect_is_solid_inside_and_soft_at_corners() {
        let mut c = Canvas::new(40.0, 20.0, 1.0);
        c.fill_round_rect(0.0, 0.0, 40.0, 20.0, 10.0, Rgba::hex(0xffffff));
        assert_eq!(px(&c, 20, 10), [255, 255, 255, 255]);
        assert_eq!(px(&c, 0, 0)[3], 0);
        let edge = px(&c, 20, 0)[3];
        assert!(edge > 100, "{edge}");
    }

    #[test]
    fn premultiplied_blending() {
        let mut c = Canvas::new(1.0, 1.0, 1.0);
        c.fill_rect(0.0, 0.0, 1.0, 1.0, Rgba::hex(0xff0000).with_alpha(0.5));
        assert_eq!(px(&c, 0, 0), [0, 0, 128, 128]);
        c.fill_rect(0.0, 0.0, 1.0, 1.0, Rgba::hex(0x0000ff).with_alpha(0.5));
        assert_eq!(px(&c, 0, 0), [128, 0, 64, 192]);
    }

    #[test]
    fn scale_doubles_pixels() {
        let mut c = Canvas::new(10.0, 10.0, 2.0);
        assert_eq!((c.w, c.h), (20, 20));
        c.fill_rect(5.0, 5.0, 5.0, 5.0, Rgba::hex(0xffffff));
        assert_eq!(px(&c, 9, 9)[3], 0);
        assert_eq!(px(&c, 10, 10)[3], 255);
    }

    #[test]
    fn star_and_line_and_stroke_draw_something() {
        let mut c = Canvas::new(32.0, 32.0, 1.0);
        c.star(16.0, 16.0, 12.0, Rgba::hex(0xffffff));
        assert_eq!(px(&c, 16, 16)[3], 255);
        assert_eq!(px(&c, 26, 26)[3], 0);
        c.clear();
        c.line(2.0, 2.0, 30.0, 30.0, 1.0, Rgba::hex(0xffffff));
        assert!(px(&c, 16, 16)[3] > 200);
        c.clear();
        c.stroke_round_rect(0.0, 0.0, 32.0, 32.0, 4.0, 1.0, Rgba::hex(0xffffff));
        assert!(px(&c, 16, 0)[3] > 200);
        assert_eq!(px(&c, 16, 16)[3], 0);
    }
}

//! The horizon theme's built-in background: the cobalt sky with a few stars.
//! Drawn once per output size; a wallpaper client (swaybg and the like) on the
//! background layer covers it.

use super::{canvas::Canvas, theme::Theme};
use crate::config::Rgba;

fn smooth(stops: &[(f32, Rgba)], t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let (a, ca) = w[0];
        let (b, cb) = w[1];
        if t <= b {
            let k = if b > a { (t - a) / (b - a) } else { 0.0 };
            let k = k * k * (3.0 - 2.0 * k);
            return Rgba {
                r: ca.r + (cb.r - ca.r) * k,
                g: ca.g + (cb.g - ca.g) * k,
                b: ca.b + (cb.b - ca.b) * k,
                a: 1.0,
            };
        }
    }
    stops.last().map(|s| s.1).unwrap_or(Rgba::hex(0))
}

/// Physical pixel size; returns an opaque canvas.
pub fn draw(t: &Theme, pw: i32, ph: i32) -> Canvas {
    let mut c = Canvas::new(pw as f32, ph as f32, 1.0);
    let glow = Rgba {
        r: t.sky_glow.r * 0.6 + t.accent.r * 0.4,
        g: t.sky_glow.g * 0.6 + t.accent.g * 0.4,
        b: t.sky_glow.b * 0.6 + t.accent.b * 0.4,
        a: 1.0,
    };
    let stops = [(0.0, glow), (0.38, t.sky_mid), (0.72, t.sky_top), (1.0, t.sky_top)];
    // An ellipse centred below the bottom edge, as in the mock-up.
    let (cx, cy) = (pw as f32 * 0.5, ph as f32 * 1.15);
    let (rx, ry) = (pw as f32 * 1.2, ph as f32 * 0.7 * 1.6);
    let w = pw as usize;
    for y in 0..ph as usize {
        let dy = (y as f32 + 0.5 - cy) / ry;
        let row = &mut c.px[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let dx = (x as f32 + 0.5 - cx) / rx;
            let col = smooth(&stops, (dx * dx + dy * dy).sqrt());
            // Ordered dither against banding in the dark gradient.
            let d = ((((x ^ y) * 0x9E37) >> 5) & 3) as f32 / 4.0 - 0.375;
            let q = |v: f32| (v * 255.0 + d).round().clamp(0.0, 255.0) as u8;
            let p = &mut row[x * 4..x * 4 + 4];
            p[0] = q(col.b);
            p[1] = q(col.g);
            p[2] = q(col.r);
            p[3] = 255;
        }
    }
    // A few stars, placed the same way on every boot.
    let mut seed = 0x2545F491u32 ^ (pw as u32).wrapping_mul(31) ^ ph as u32;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let count = (pw * ph / 60_000).clamp(12, 90);
    let s = (pw.max(ph) as f32 / 1920.0).max(1.0);
    for _ in 0..count {
        let x = rnd() * pw as f32;
        let y = rnd() * ph as f32 * 0.7;
        let r = (0.6 + rnd() * 0.9) * s;
        let warm = rnd() > 0.85;
        let col = if warm { t.peach } else { Rgba::hex(0xffffff) };
        c.fill_circle(x, y, r, col.with_alpha(0.35 + rnd() * 0.5));
    }
    c
}

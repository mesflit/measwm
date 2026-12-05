//! The level of volume or brightness after a key, for a moment above the bar.

use super::{
    canvas::Canvas,
    text::{Face, Fonts},
    theme::Theme,
};
use crate::{
    config::Rgba,
    media::{Osd, OsdKind},
};

pub const W: f32 = 300.0;
pub const H: f32 = 52.0;

fn speaker(c: &mut Canvas, x: f32, cy: f32, color: Rgba, waves: u32, muted: bool) {
    c.fill_polygon(
        &[(x, cy - 4.0), (x + 5.0, cy - 4.0), (x + 11.0, cy - 9.0), (x + 11.0, cy + 9.0), (x + 5.0, cy + 4.0), (x, cy + 4.0)],
        color,
    );
    if muted {
        c.line(x + 15.0, cy - 5.0, x + 23.0, cy + 5.0, 1.8, color);
        c.line(x + 23.0, cy - 5.0, x + 15.0, cy + 5.0, 1.8, color);
        return;
    }
    for i in 0..waves {
        let r = 5.0 + i as f32 * 4.5;
        // A short arc as three segments.
        let pts: Vec<(f32, f32)> = (0..=6)
            .map(|k| {
                let a = -0.9 + 1.8 * k as f32 / 6.0;
                (x + 11.0 + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        for p in pts.windows(2) {
            c.line(p[0].0, p[0].1, p[1].0, p[1].1, 1.6, color);
        }
    }
}

fn microphone(c: &mut Canvas, x: f32, cy: f32, color: Rgba, muted: bool) {
    c.fill_round_rect(x + 6.0, cy - 10.0, 8.0, 13.0, 4.0, color);
    c.line(x + 10.0, cy + 6.0, x + 10.0, cy + 10.0, 1.6, color);
    c.line(x + 6.0, cy + 10.0, x + 14.0, cy + 10.0, 1.6, color);
    c.stroke_round_rect(x + 3.0, cy - 4.0, 14.0, 10.0, 5.0, 1.4, color);
    if muted {
        c.line(x + 2.0, cy - 10.0, x + 19.0, cy + 10.0, 2.0, color);
    }
}

fn sun(c: &mut Canvas, x: f32, cy: f32, color: Rgba, rays: bool) {
    let cx = x + 11.0;
    c.fill_circle(cx, cy, 5.0, color);
    if rays {
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::PI / 4.0;
            c.line(cx + 7.5 * a.cos(), cy + 7.5 * a.sin(), cx + 10.5 * a.cos(), cy + 10.5 * a.sin(), 1.6, color);
        }
    }
}

fn keyboard(c: &mut Canvas, x: f32, cy: f32, color: Rgba) {
    c.stroke_round_rect(x, cy - 7.0, 22.0, 14.0, 3.0, 1.5, color);
    for row in 0..2 {
        for k in 0..4 {
            c.fill_rect(x + 3.5 + k as f32 * 4.3, cy - 3.5 + row as f32 * 4.0, 2.4, 2.0, color);
        }
    }
}

pub fn draw(o: &Osd, t: &Theme, f: &Fonts, scale: f32) -> Canvas {
    let mut c = Canvas::new(W, H, scale);
    let cy = H / 2.0;
    if t.horizon() {
        c.fill_round_rect(0.0, 0.0, W, H, H / 2.0, t.panel_bg);
        c.stroke_round_rect(0.0, 0.0, W, H, H / 2.0, 1.0, t.edge);
    } else {
        c.fill_rect(0.0, 0.0, W, H, t.bar_bg);
        c.stroke_round_rect(0.0, 0.0, W, H, 0.0, 1.0, t.edge);
    }
    let fg = if o.muted { t.muted } else { t.fg };
    let ix = 20.0;
    match o.kind {
        OsdKind::Volume => speaker(&mut c, ix, cy, fg, if o.level == 0 { 0 } else if o.level < 50 { 1 } else { 2 }, o.muted),
        OsdKind::Microphone => microphone(&mut c, ix, cy, fg, o.muted),
        OsdKind::Brightness => sun(&mut c, ix, cy, fg, o.level > 30),
        OsdKind::KeyboardLight => keyboard(&mut c, ix, cy, fg),
    }
    let text = if o.muted { "Muted".to_owned() } else { format!("{}%", o.level) };
    let tw = f.measure(Face::Medium, 14.0, 0.0, "100%");
    let tx = W - 22.0 - tw;
    f.draw(&mut c, Face::Medium, 14.0, 0.0, tx, cy + f.cap_height(Face::Medium, 14.0) / 2.0, &text, fg);
    // The level as a track.
    let (bx, bw) = (58.0, tx - 58.0 - 16.0);
    let r = if t.horizon() { 3.0 } else { 0.0 };
    c.fill_round_rect(bx, cy - 3.0, bw, 6.0, r, Rgba::hex(0xffffff).with_alpha(0.14));
    let fill = bw * (o.level.min(100) as f32 / 100.0);
    if fill > 0.5 {
        let color = if o.muted { t.dim } else if t.horizon() { t.border_active } else { t.peach };
        c.fill_round_rect(bx, cy - 3.0, fill.max(6.0), 6.0, r, color);
    }
    c
}

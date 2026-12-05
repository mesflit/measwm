//! A tray icon's menu, drawn by measwm above the bar.

use super::{
    canvas::Canvas,
    text::{Face, Fonts},
    theme::Theme,
};
use crate::{config::Rgba, tray::MenuEntry};

const ROW: f32 = 30.0;
const SEP: f32 = 9.0;
const PAD: f32 = 6.0;

pub struct TrayMenuImage {
    pub canvas: Canvas,
    pub w: f32,
    pub h: f32,
    /// (top, bottom, entry index), relative to the menu.
    pub rows: Vec<(f32, f32, usize)>,
}

pub fn size(entries: &[MenuEntry], f: &Fonts) -> (f32, f32) {
    let widest = entries
        .iter()
        .filter(|e| !e.separator)
        .map(|e| f.measure(Face::Sans, 13.0, 0.0, &e.label) + e.depth as f32 * 14.0)
        .fold(0.0f32, f32::max);
    let w = (widest + 64.0).clamp(180.0, 380.0);
    let h = entries.iter().map(|e| if e.separator { SEP } else { ROW }).sum::<f32>() + PAD * 2.0;
    (w, h)
}

pub fn draw(entries: &[MenuEntry], hover: Option<usize>, t: &Theme, f: &Fonts, scale: f32) -> TrayMenuImage {
    let (w, h) = size(entries, f);
    let mut c = Canvas::new(w, h, scale);
    let r = if t.horizon() { 12.0 } else { 0.0 };
    c.fill_round_rect(0.0, 0.0, w, h, r, t.panel_bg);
    c.stroke_round_rect(0.0, 0.0, w, h, r, 1.0, t.edge);
    let mut rows = Vec::new();
    let mut y = PAD;
    for (i, e) in entries.iter().enumerate() {
        if e.separator {
            c.fill_rect(10.0, y + SEP / 2.0, w - 20.0, 1.0, Rgba::hex(0xffffff).with_alpha(0.10));
            y += SEP;
            continue;
        }
        if hover == Some(i) && e.enabled {
            c.fill_round_rect(4.0, y, w - 8.0, ROW, if t.horizon() { 7.0 } else { 0.0 }, t.row_selected);
        }
        let color = if e.enabled { t.fg } else { t.dim };
        let x = 30.0 + e.depth as f32 * 14.0;
        if e.check == Some(true) {
            // A check mark.
            c.line(12.0, y + 15.0, 16.0, y + 19.0, 1.8, color);
            c.line(16.0, y + 19.0, 23.0, y + 11.0, 1.8, color);
        }
        let label = f.ellipsize(Face::Sans, 13.0, 0.0, &e.label, w - x - 12.0);
        f.draw(&mut c, Face::Sans, 13.0, 0.0, x, y + ROW / 2.0 + f.cap_height(Face::Sans, 13.0) / 2.0, &label, color);
        rows.push((y, y + ROW, i));
        y += ROW;
    }
    TrayMenuImage { canvas: c, w, h, rows }
}

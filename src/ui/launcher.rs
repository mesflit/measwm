//! The app menu: "Zenith" rises from the bar in the horizon theme; the tiles
//! theme shows a full-screen start screen of live tiles.

use super::{
    canvas::Canvas,
    icons::Icons,
    text::{Face, Fonts},
    theme::{mix, Theme},
};
use crate::{
    config::Rgba,
    menu::{Filter, Item, ItemAction, Menu},
};

pub struct LauncherModel<'a> {
    pub menu: &'a Menu,
    pub clock: &'a str,
    pub date: &'a str,
    pub status: &'a [String],
    pub cpu_history: &'a [u8],
    pub user: &'a str,
    pub workspace: usize,
    pub windows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuHit {
    Item(usize),
    Filter(Filter),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl HitRect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as f32, y as f32);
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

pub struct LauncherImage {
    pub canvas: Canvas,
    /// Position on the output, logical.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Relative to the output.
    pub hits: Vec<(HitRect, MenuHit)>,
}

/// How many rows the horizon menu lists.
pub const HORIZON_ROWS: usize = 7;

/// `out_w`/`out_h` is the output's logical size; `bar_top` where the bar starts.
#[allow(clippy::too_many_arguments)]
pub fn draw(m: &LauncherModel, t: &Theme, f: &Fonts, icons: &Icons, scale: f32, out_w: f32, out_h: f32, bar_top: f32) -> LauncherImage {
    if t.horizon() {
        zenith(m, t, f, icons, scale, out_w, bar_top)
    } else {
        start_screen(m, t, f, icons, scale, out_w, out_h, bar_top)
    }
}

fn initial(s: &str) -> String {
    s.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// A magnifying glass, `r` its lens radius.
fn magnifier(c: &mut Canvas, x: f32, y: f32, r: f32, color: Rgba) {
    c.stroke_round_rect(x - r, y - r, r * 2.0, r * 2.0, r, 1.8, color);
    let d = r * 0.72;
    c.line(x + d, y + d, x + d + r * 0.75, y + d + r * 0.75, 2.0, color);
}

fn zenith(m: &LauncherModel, t: &Theme, f: &Fonts, icons: &Icons, scale: f32, out_w: f32, bar_top: f32) -> LauncherImage {
    let menu = m.menu;
    let w = 680.0f32.min(out_w - 32.0);
    let rows = menu.items.len().min(HORIZON_ROWS);
    let pad = 14.0;
    let row_h = 52.0;
    let field_h = 48.0;
    let chips_h = 30.0;
    let head = pad + field_h + 12.0 + chips_h + 10.0;
    let body = if rows == 0 { 64.0 } else { rows as f32 * row_h + 8.0 };
    let foot = 36.0;
    let h = head + body + foot;
    let x = ((out_w - w) / 2.0).round();
    let y = (bar_top - 16.0 - h).round().max(8.0);

    let mut c = Canvas::new(w, h, scale);
    let r = 20.0;
    c.fill_round_rect(0.0, 0.0, w, h, r, t.panel_bg);
    c.stroke_round_rect(0.0, 0.0, w, h, r, 1.0, t.edge);
    let hair = Rgba::hex(0xffffff).with_alpha(0.08);

    // The search field.
    let (fx, fy, fw) = (pad, pad, w - pad * 2.0);
    c.fill_round_rect(fx, fy, fw, field_h, 12.0, Rgba::hex(0xffffff).with_alpha(0.07));
    c.stroke_round_rect(fx, fy, fw, field_h, 12.0, 1.0, t.accent.with_alpha(0.65));
    magnifier(&mut c, fx + 24.0, fy + field_h / 2.0 - 1.5, 6.5, t.muted);
    let qx = fx + 46.0;
    let base = fy + field_h / 2.0 + f.cap_height(Face::Sans, 17.0) / 2.0;
    if menu.query.is_empty() {
        c.fill_rect(qx, fy + 14.0, 1.5, field_h - 28.0, t.fg);
        f.draw(&mut c, Face::Sans, 17.0, 0.0, qx + 6.0, base, "Search apps, windows and commands", t.dim);
    } else {
        let q = tail_fit(f, Face::Sans, 17.0, &menu.query, fw - 70.0);
        let qw = f.draw(&mut c, Face::Sans, 17.0, 0.0, qx, base, &q, t.fg);
        c.fill_rect(qx + qw + 2.0, fy + 14.0, 1.5, field_h - 28.0, t.fg);
    }

    // Filters, as chips in a row.
    let mut hits = Vec::new();
    let mut cx = pad;
    let cy = fy + field_h + 12.0;
    for fl in Filter::ALL {
        let label = fl.label();
        let cw = f.measure(Face::Sans, 13.0, 0.0, label) + 26.0;
        let on = fl == menu.filter;
        if on {
            c.fill_round_rect(cx, cy, cw, chips_h, chips_h / 2.0, t.accent);
        } else {
            c.fill_round_rect(cx, cy, cw, chips_h, chips_h / 2.0, Rgba::hex(0xffffff).with_alpha(0.06));
        }
        let col = if on { Rgba::hex(0xffffff) } else { t.soft };
        f.draw(&mut c, Face::Sans, 13.0, 0.0, cx + 13.0, cy + chips_h / 2.0 + f.cap_height(Face::Sans, 13.0) / 2.0, label, col);
        hits.push((HitRect { x: x + cx, y: y + cy, w: cw, h: chips_h }, MenuHit::Filter(fl)));
        cx += cw + 6.0;
    }
    c.fill_rect(0.0, head - 1.0, w, 1.0, hair);

    // Results; the list scrolls to keep the selection in view.
    let first = menu.selected.saturating_sub(rows.saturating_sub(1));
    let lx = 8.0;
    let lw = w - 16.0;
    let mut ry = head + 4.0;
    for (i, item) in menu.items.iter().enumerate().skip(first).take(rows) {
        let sel = i == menu.selected;
        if sel {
            c.fill_round_rect(lx, ry, lw, row_h, 10.0, t.row_selected);
        }
        icon(&mut c, t, f, icons, item, lx + 12.0, ry + 10.0, 32.0, 8.0);
        let tx = lx + 58.0;
        let hint_w = if item.hint.is_empty() { 0.0 } else { f.measure(Face::Sans, 12.0, 0.0, &item.hint) + 20.0 };
        let text_max = lw - 58.0 - hint_w - 18.0;
        let (face, size) = if item.mono_title { (Face::Mono, 14.5) } else { (Face::Medium, 14.5) };
        let title = f.ellipsize(face, size, 0.0, &item.title, text_max);
        f.draw(&mut c, face, size, 0.0, tx, ry + 23.0, &title, t.fg);
        let sub = f.ellipsize(Face::Sans, 12.5, 0.0, &item.subtitle, text_max);
        f.draw(&mut c, Face::Sans, 12.5, 0.0, tx, ry + 40.0, &sub, t.muted);
        if !item.hint.is_empty() {
            let hx = lx + lw - hint_w - 10.0;
            let hy = ry + (row_h - 22.0) / 2.0;
            c.fill_round_rect(hx, hy, hint_w, 22.0, 6.0, Rgba::hex(0xffffff).with_alpha(if sel { 0.12 } else { 0.06 }));
            f.draw(&mut c, Face::Sans, 12.0, 0.0, hx + 10.0, hy + 11.0 + f.cap_height(Face::Sans, 12.0) / 2.0, &item.hint, t.soft);
        }
        hits.push((HitRect { x: x + lx, y: y + ry, w: lw, h: row_h }, MenuHit::Item(i)));
        ry += row_h;
    }
    if menu.items.is_empty() {
        let msg = if menu.query.is_empty() { "No apps found" } else { "No results" };
        let mw = f.measure(Face::Sans, 15.0, 0.0, msg);
        f.draw(&mut c, Face::Sans, 15.0, 0.0, (w - mw) / 2.0, head + 38.0, msg, t.muted);
    }

    // Footer.
    let fy = h - foot;
    c.fill_rect(0.0, fy, w, 1.0, hair);
    let base = fy + foot / 2.0 + f.cap_height(Face::Sans, 12.0) / 2.0;
    f.draw(&mut c, Face::Sans, 12.0, 0.0, pad + 4.0, base, "↑↓ Move    Enter Open    Tab Filter    Esc Close", t.dim);
    let n = menu.items.len();
    let stats = if n == 1 { "1 result".to_owned() } else { format!("{n} results") };
    let sw = f.measure(Face::Sans, 12.0, 0.0, &stats);
    f.draw(&mut c, Face::Sans, 12.0, 0.0, w - pad - 4.0 - sw, base, &stats, t.dim);

    LauncherImage { canvas: c, x, y, w, h, hits }
}

/// Keeps the end of a long query visible.
fn tail_fit(f: &Fonts, face: Face, size: f32, s: &str, max: f32) -> String {
    if f.measure(face, size, 0.0, s) <= max {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    for start in 0..chars.len() {
        let t: String = std::iter::once('…').chain(chars[start..].iter().copied()).collect();
        if f.measure(face, size, 0.0, &t) <= max {
            return t;
        }
    }
    String::new()
}

/// The app's own icon when the theme has it; otherwise its initial on a colour.
#[allow(clippy::too_many_arguments)]
fn icon(c: &mut Canvas, t: &Theme, f: &Fonts, icons: &Icons, item: &Item, x: f32, y: f32, size: f32, r: f32) {
    let glyph = match &item.action {
        ItemAction::Run(_) => Some(">_"),
        ItemAction::Copy(_) => Some("="),
        _ => None,
    };
    if let Some(g) = glyph {
        c.fill_round_rect(x, y, size, size, r, Rgba::hex(0xffffff).with_alpha(0.08));
        let s = size * 0.42;
        let gw = f.measure(Face::Mono, s, 0.0, g);
        f.draw(c, Face::Mono, s, 0.0, x + (size - gw) / 2.0, y + size / 2.0 + f.cap_height(Face::Mono, s) / 2.0, g, t.soft);
        return;
    }
    let px = (size * c.scale).round() as u32;
    if let Some(img) = icons.get(&item.icon, px) {
        c.image(x, y, &img);
        return;
    }
    let bg = if t.horizon() { mix(t.tile(item.seed), t.accent, 0.25) } else { t.tile(item.seed) };
    c.fill_round_rect(x, y, size, size, r, bg);
    let l = initial(&item.title);
    let s = size * 0.46;
    let lw = f.measure(Face::Medium, s, 0.0, &l);
    f.draw(c, Face::Medium, s, 0.0, x + (size - lw) / 2.0, y + size / 2.0 + f.cap_height(Face::Medium, s) / 2.0, &l, Rgba::hex(0xffffff));
}

const U: f32 = 120.0;
const GAP: f32 = 8.0;
const GROUP_GAP: f32 = 64.0;

/// Places tiles of (w, h) cells into a 4-column grid, first free spot first.
fn pack(sizes: &[(usize, usize)], rows: usize) -> Vec<Option<(usize, usize)>> {
    let mut grid = vec![[false; 4]; rows];
    sizes
        .iter()
        .map(|&(w, h)| {
            for r in 0..rows.saturating_sub(h - 1) {
                for col in 0..=(4 - w) {
                    let free = (r..r + h).all(|rr| (col..col + w).all(|cc| !grid[rr][cc]));
                    if free {
                        for row in grid.iter_mut().skip(r).take(h) {
                            row[col..col + w].fill(true);
                        }
                        return Some((col, r));
                    }
                }
            }
            None
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn start_screen(m: &LauncherModel, t: &Theme, f: &Fonts, icons: &Icons, scale: f32, out_w: f32, _out_h: f32, bar_top: f32) -> LauncherImage {
    let menu = m.menu;
    let h = (bar_top - 16.0).max(200.0);
    let w = out_w;
    let mut c = Canvas::new(w, h, scale);
    let mut hits = Vec::new();
    let left = if out_w < 900.0 { 24.0 } else { 72.0 };

    // Heading: "Start", replaced by the query while typing.
    let typing = !menu.query.is_empty();
    let head = if typing { menu.query.clone() } else { "Start".to_owned() };
    let head = tail_fit(f, Face::Light, 56.0, &head, w - left * 2.0 - 300.0);
    let hw = f.draw(&mut c, Face::Light, 56.0, 0.0, left, 104.0, &head, t.fg);
    if typing {
        c.fill_rect(left + hw + 6.0, 62.0, 2.0, 50.0, t.peach);
    }
    // Who and where, top right.
    let rx = w - left;
    c.fill_rect(rx - 44.0, 64.0, 44.0, 44.0, t.accent);
    let ui = initial(m.user);
    let iw = f.measure(Face::Medium, 20.0, 0.0, &ui);
    f.draw(&mut c, Face::Medium, 20.0, 0.0, rx - 22.0 - iw / 2.0, 86.0 + f.cap_height(Face::Medium, 20.0) / 2.0, &ui, Rgba::hex(0xffffff));
    let uw = f.measure(Face::Medium, 16.0, 0.0, m.user);
    f.draw(&mut c, Face::Medium, 16.0, 0.0, rx - 58.0 - uw, 83.0, m.user, t.fg);
    let plural = if m.windows == 1 { "window" } else { "windows" };
    let ws = format!("Workspace {} · {} {plural}", m.workspace + 1, m.windows);
    let wsw = f.measure(Face::Sans, 12.5, 0.0, &ws);
    f.draw(&mut c, Face::Sans, 12.5, 0.0, rx - 58.0 - wsw, 102.0, &ws, t.muted);

    let top = 176.0;
    let rows = (((h - top - 40.0 - 38.0) + GAP) / (U + GAP)).floor().max(1.0) as usize;
    let group_w = 4.0 * U + 3.0 * GAP;
    let mut gx = left;

    let label = |c: &mut Canvas, x: f32, s: &str| {
        f.draw(c, Face::Medium, 17.0, 0.0, x, top + 22.0, s, t.fg);
    };

    // "today": live tiles, only on the empty start screen.
    if menu.query.is_empty() && rows >= 2 && gx + group_w <= w {
        label(&mut c, gx, "Today");
        let y0 = top + 38.0;
        let big = 2.0 * U + GAP;
        // Clock.
        c.fill_rect(gx, y0, big, big, t.accent);
        f.draw(&mut c, Face::Light, 64.0, 0.0, gx + 18.0, y0 + 86.0, m.clock, Rgba::hex(0xffffff));
        f.draw(&mut c, Face::Sans, 14.0, 0.0, gx + 18.0, y0 + big - 18.0, m.date, Rgba::hex(0xffffff));
        // System.
        let sx = gx + big + GAP;
        c.fill_rect(sx, y0, big, big, Rgba::hex(0x1d1580));
        f.draw(&mut c, Face::Medium, 13.0, 0.0, sx + 16.0, y0 + 28.0, "System", Rgba::hex(0xffffff));
        let hist = m.cpu_history;
        let n = hist.len().clamp(1, 12);
        let bw = (big - 32.0 - (n as f32 - 1.0) * 4.0) / n as f32;
        for (i, &v) in hist.iter().rev().take(n).rev().enumerate() {
            let bh = (v as f32 / 100.0 * 90.0).max(3.0);
            let last = i == n - 1;
            c.fill_rect(sx + 16.0 + i as f32 * (bw + 4.0), y0 + 140.0 - bh, bw, bh, if last { t.peach } else { Rgba::hex(0x8f86ff) });
        }
        let line = m.status.join("    ");
        f.draw(&mut c, Face::Sans, 14.0, 0.0, sx + 16.0, y0 + big - 18.0, &line, Rgba::hex(0xffffff));
        if rows >= 3 {
            // A wide tile that opens the terminal is more useful than decoration.
            let ty = y0 + big + GAP;
            c.fill_rect(gx, ty, group_w, U, Rgba::hex(0x2a2260));
            magnifier(&mut c, gx + 26.0, ty + 26.0, 7.0, t.soft);
            f.draw(&mut c, Face::Medium, 13.0, 0.0, gx + 44.0, ty + 31.0, "Search", Rgba::hex(0xffffff));
            f.draw(&mut c, Face::Sans, 16.0, 0.0, gx + 18.0, ty + U - 22.0, "Just type: apps, windows, = sums, > commands", t.soft);
        }
        gx += group_w + GROUP_GAP;
    }

    // Results: the best match big, then wide, then small tiles.
    let mut idx = 0;
    let groups = if menu.query.is_empty() { ["Apps", "More", "More"] } else { ["Results", "More", "More"] };
    for name in groups {
        if idx >= menu.items.len() || gx + U > w {
            break;
        }
        label(&mut c, gx, name);
        let y0 = top + 38.0;
        let remaining = menu.items.len() - idx;
        let sizes: Vec<(usize, usize)> = (0..remaining.min(rows * 4))
            .map(|k| match (idx + k, rows) {
                (0, r) if r >= 2 => (2, 2),
                (1 | 2, _) => (2, 1),
                _ => (1, 1),
            })
            .collect();
        let placed = pack(&sizes, rows);
        let mut used = 0;
        for (k, (pos, &(cw, ch))) in placed.iter().zip(&sizes).enumerate() {
            let Some((col, row)) = *pos else { break };
            let i = idx + k;
            let item = &menu.items[i];
            let tx = gx + col as f32 * (U + GAP);
            let ty = y0 + row as f32 * (U + GAP);
            let tw = cw as f32 * U + (cw - 1) as f32 * GAP;
            let th = ch as f32 * U + (ch - 1) as f32 * GAP;
            if tx + tw > w {
                continue;
            }
            tile(&mut c, t, f, icons, item, tx, ty, tw, th, i == menu.selected);
            hits.push((HitRect { x: tx, y: ty, w: tw, h: th }, MenuHit::Item(i)));
            used = k + 1;
        }
        if used == 0 {
            break;
        }
        idx += used;
        gx += group_w + GROUP_GAP;
    }
    if menu.items.is_empty() && !menu.query.is_empty() {
        f.draw(&mut c, Face::Sans, 18.0, 0.0, left, top + 70.0, "No results", t.muted);
    }

    let hint = format!("Enter Open    Tab {}    Esc Close", menu.filter.label());
    f.draw(&mut c, Face::Sans, 12.0, 0.0, left, h - 12.0, &hint, t.dim);

    LauncherImage { canvas: c, x: 0.0, y: 0.0, w, h, hits }
}

#[allow(clippy::too_many_arguments)]
fn tile(c: &mut Canvas, t: &Theme, f: &Fonts, icons: &Icons, item: &Item, x: f32, y: f32, w: f32, h: f32, selected: bool) {
    let (bg, fg) = match item.action {
        ItemAction::Copy(_) => (t.peach, Rgba::hex(0x1a1240)),
        ItemAction::Run(_) => (Rgba::hex(0x0f0d33), t.fg),
        _ => (t.tile(item.seed), Rgba::hex(0xffffff)),
    };
    c.fill_rect(x, y, w, h, bg);
    if matches!(item.action, ItemAction::Run(_)) {
        c.stroke_round_rect(x, y, w, h, 0.0, 1.0, Rgba::hex(0xffffff).with_alpha(0.14));
    }
    if selected {
        c.stroke_round_rect(x, y, w, h, 0.0, 3.0, t.peach);
    }
    let big = h > U;
    let pad = 12.0;
    let max = w - pad * 2.0;
    // The icon, centred above the name.
    let size = if big { 72.0 } else { 44.0 };
    let ix = x + (w - size) / 2.0;
    let iy = y + (h - 26.0 - size) / 2.0;
    let px = (size * c.scale).round() as u32;
    let plain = matches!(item.action, ItemAction::Launch(_) | ItemAction::Focus(_));
    match icons.get(&item.icon, px).filter(|_| plain) {
        Some(img) => c.image(ix, iy, &img),
        None => {
            let glyph = match item.action {
                ItemAction::Run(_) => ">_".to_owned(),
                ItemAction::Copy(_) => "=".to_owned(),
                _ => initial(&item.title),
            };
            let gs = size * 0.62;
            let gw = f.measure(Face::Light, gs, 0.0, &glyph);
            f.draw(c, Face::Light, gs, 0.0, x + (w - gw) / 2.0, iy + size / 2.0 + f.cap_height(Face::Light, gs) / 2.0, &glyph, fg);
        }
    }
    let size = if big { 15.0 } else { 13.0 };
    let title = f.ellipsize(Face::Sans, size, 0.0, &item.title, max);
    f.draw(c, Face::Sans, size, 0.0, x + pad, y + h - 12.0, &title, fg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_fills_left_to_right_top_to_bottom() {
        let p = pack(&[(2, 2), (2, 1), (2, 1), (1, 1), (1, 1), (1, 1)], 3);
        assert_eq!(p[0], Some((0, 0)));
        assert_eq!(p[1], Some((2, 0)));
        assert_eq!(p[2], Some((2, 1)));
        assert_eq!(p[3], Some((0, 2)));
        assert_eq!(p[5], Some((2, 2)));
        let full = pack(&[(2, 2), (2, 2), (2, 2)], 2);
        assert_eq!(full[2], None);
    }
}

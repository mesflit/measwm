//! The app menu: "Zenith" rises from the bar in the horizon theme; the tiles
//! theme shows a full-screen start screen of live tiles.

use super::{
    canvas::Canvas,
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
pub fn draw(m: &LauncherModel, t: &Theme, f: &Fonts, scale: f32, out_w: f32, out_h: f32, bar_top: f32) -> LauncherImage {
    if t.horizon() {
        zenith(m, t, f, scale, out_w, bar_top)
    } else {
        start_screen(m, t, f, scale, out_w, out_h, bar_top)
    }
}

fn initial(s: &str) -> String {
    s.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

fn zenith(m: &LauncherModel, t: &Theme, f: &Fonts, scale: f32, out_w: f32, bar_top: f32) -> LauncherImage {
    let menu = m.menu;
    let w = 760.0f32.min(out_w - 32.0);
    let rows = menu.items.len().min(HORIZON_ROWS);
    let row_h = 58.0;
    let head = 86.0;
    let filters_h = Filter::ALL.len() as f32 * 36.0 + 28.0;
    let body = (rows as f32 * (row_h + 2.0) + 24.0).max(filters_h);
    let foot = 38.0;
    let h = head + body + foot;
    let x = ((out_w - w) / 2.0).round();
    let y = (bar_top - 22.0 - h).round().max(8.0);

    let mut c = Canvas::new(w, h, scale);
    let r = 22.0;
    c.fill_round_rect(0.0, 0.0, w, h, r, t.panel_bg);
    c.stroke_round_rect(0.0, 0.0, w, h, r, 1.0, t.edge);
    let hair = Rgba::hex(0xffffff).with_alpha(0.10);

    // Header: label and the query.
    f.draw(&mut c, Face::Mono, 11.0, 2.0, 30.0, 52.0, "ZENITH", t.muted);
    let qx = 30.0 + f.measure(Face::Mono, 11.0, 2.0, "ZENITH") + 16.0;
    let qmax = w - qx - 30.0;
    if menu.query.is_empty() {
        f.draw(&mut c, Face::Serif, 32.0, 0.0, qx, 54.0, "Type to search", t.dim);
        c.fill_rect(qx - 4.0, 24.0, 2.0, 38.0, t.border_active);
    } else {
        let q = tail_fit(f, Face::Serif, 32.0, &menu.query, qmax - 8.0);
        let qw = f.draw(&mut c, Face::Serif, 32.0, 0.0, qx, 54.0, &q, t.fg);
        c.fill_rect(qx + qw + 4.0, 24.0, 2.0, 38.0, t.border_active);
    }
    c.fill_rect(0.0, head - 1.0, w, 1.0, hair);

    let mut hits = Vec::new();
    // Filters.
    let fx = 12.0;
    let mut fy = head + 14.0;
    for fl in Filter::ALL {
        if fl == menu.filter {
            c.fill_round_rect(fx, fy, 126.0, 34.0, 10.0, t.accent.with_alpha(0.55));
        }
        let col = if fl == menu.filter { t.fg } else { t.soft };
        f.draw(&mut c, Face::Mono, 11.0, 1.5, fx + 12.0, fy + 21.0, fl.label(), col);
        hits.push((HitRect { x: x + fx, y: y + fy, w: 126.0, h: 34.0 }, MenuHit::Filter(fl)));
        fy += 36.0;
    }
    c.fill_rect(150.0, head, 1.0, body, Rgba::hex(0xffffff).with_alpha(0.08));

    // Results; the list scrolls to keep the selection in view.
    let first = menu.selected.saturating_sub(rows.saturating_sub(1));
    let lx = 162.0;
    let lw = w - lx - 12.0;
    let mut ry = head + 12.0;
    for (i, item) in menu.items.iter().enumerate().skip(first).take(rows) {
        let sel = i == menu.selected;
        if sel {
            c.fill_round_rect(lx, ry, lw, row_h, 12.0, t.row_selected);
            c.stroke_round_rect(lx, ry, lw, row_h, 12.0, 1.0, t.border_active.with_alpha(0.7));
        }
        icon(&mut c, t, f, item, lx + 14.0, ry + 12.0, 34.0, 10.0);
        let tx = lx + 62.0;
        let hint_w = if item.hint.is_empty() { 0.0 } else { f.measure(Face::Mono, 11.0, 0.0, &item.hint) + 24.0 };
        let text_max = lw - 62.0 - hint_w - 10.0;
        if item.mono_title {
            let s = f.ellipsize(Face::Mono, 15.0, 0.0, &item.title, text_max);
            f.draw(&mut c, Face::Mono, 15.0, 0.0, tx, ry + 27.0, &s, t.fg);
        } else {
            let s = f.ellipsize(Face::Serif, 18.0, 0.0, &item.title, text_max);
            f.draw(&mut c, Face::Serif, 18.0, 0.0, tx, ry + 27.0, &s, t.fg);
        }
        let sub = f.ellipsize(Face::Sans, 12.0, 0.0, &item.subtitle, text_max);
        f.draw(&mut c, Face::Sans, 12.0, 0.0, tx, ry + 45.0, &sub, t.muted);
        if !item.hint.is_empty() {
            let hc = if sel { t.soft } else { t.muted };
            f.draw(&mut c, Face::Mono, 11.0, 0.0, lx + lw - hint_w + 10.0, ry + 34.0, &item.hint, hc);
        }
        hits.push((HitRect { x: x + lx, y: y + ry, w: lw, h: row_h }, MenuHit::Item(i)));
        ry += row_h + 2.0;
    }
    if menu.items.is_empty() {
        let msg = if menu.query.is_empty() { "No applications found" } else { "Nothing matches" };
        f.draw(&mut c, Face::Serif, 18.0, 0.0, lx + 14.0, head + 44.0, msg, t.muted);
    }

    // Footer.
    let fy = h - foot;
    c.fill_rect(0.0, fy, w, 1.0, Rgba::hex(0xffffff).with_alpha(0.08));
    f.draw(&mut c, Face::Mono, 10.0, 1.5, 30.0, fy + 24.0, "↑↓ MOVE · TAB FILTER · ESC CLOSE", t.muted);
    let stats = format!("{} RESULTS · {:.2} MS", menu.items.len(), menu.search_us as f32 / 1000.0);
    let sw = f.measure(Face::Mono, 10.0, 1.5, &stats);
    f.draw(&mut c, Face::Mono, 10.0, 1.5, w - 30.0 - sw, fy + 24.0, &stats, t.muted);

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

fn icon(c: &mut Canvas, t: &Theme, f: &Fonts, item: &Item, x: f32, y: f32, size: f32, r: f32) {
    let glyph = match &item.action {
        ItemAction::Run(_) => Some("›_"),
        ItemAction::Copy(_) => Some("="),
        _ => None,
    };
    match glyph {
        Some(g) => {
            c.stroke_round_rect(x, y, size, size, r, 1.0, Rgba::hex(0xffffff).with_alpha(0.25));
            let gw = f.measure(Face::Mono, 14.0, 0.0, g);
            f.draw(c, Face::Mono, 14.0, 0.0, x + (size - gw) / 2.0, y + size / 2.0 + 5.0, g, t.soft);
        }
        None => {
            let bg = if t.horizon() { mix(t.tile(item.seed), t.accent, 0.25) } else { t.tile(item.seed) };
            c.fill_round_rect(x, y, size, size, r, bg);
            let l = initial(&item.title);
            let s = size * 0.47;
            let lw = f.measure(Face::Sans, s, 0.0, &l);
            f.draw(c, Face::Sans, s, 0.0, x + (size - lw) / 2.0, y + size / 2.0 + f.cap_height(Face::Sans, s) / 2.0, &l, Rgba::hex(0xffffff));
        }
    }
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
fn start_screen(m: &LauncherModel, t: &Theme, f: &Fonts, scale: f32, out_w: f32, _out_h: f32, bar_top: f32) -> LauncherImage {
    let menu = m.menu;
    let h = (bar_top - 16.0).max(200.0);
    let w = out_w;
    let mut c = Canvas::new(w, h, scale);
    let mut hits = Vec::new();
    let left = if out_w < 900.0 { 24.0 } else { 72.0 };

    // Heading: "start", replaced by the query while typing.
    let (head, head_color) = if menu.query.is_empty() { ("start".to_owned(), t.fg) } else { (menu.query.clone(), t.fg) };
    let head = tail_fit(f, Face::Light, 76.0, &head, w - left * 2.0 - 260.0);
    let hw = f.draw(&mut c, Face::Light, 76.0, -2.0, left, 112.0, &head, head_color);
    if !menu.query.is_empty() || menu.open {
        c.fill_rect(left + hw + 8.0, 52.0, 3.0, 66.0, t.peach.with_alpha(if menu.query.is_empty() { 0.0 } else { 1.0 }));
    }
    // Who and where, top right.
    let rx = w - left;
    c.fill_rect(rx - 44.0, 64.0, 44.0, 44.0, t.accent);
    let uw = f.measure(Face::Light, 20.0, 0.0, m.user);
    f.draw(&mut c, Face::Light, 20.0, 0.0, rx - 60.0 - uw, 84.0, m.user, t.fg);
    let plural = if m.windows == 1 { "WINDOW" } else { "WINDOWS" };
    let ws = format!("WORKSPACE {} · {} {plural}", m.workspace + 1, m.windows);
    let wsw = f.measure(Face::Mono, 11.0, 1.5, &ws);
    f.draw(&mut c, Face::Mono, 11.0, 1.5, rx - 60.0 - wsw, 102.0, &ws, t.muted);

    let top = 176.0;
    let rows = (((h - top - 40.0 - 38.0) + GAP) / (U + GAP)).floor().max(1.0) as usize;
    let group_w = 4.0 * U + 3.0 * GAP;
    let mut gx = left;

    let label = |c: &mut Canvas, x: f32, s: &str| {
        f.draw(c, Face::Serif, 24.0, 0.0, x, top + 24.0, s, t.fg);
    };

    // "today": live tiles, only on the empty start screen.
    if menu.query.is_empty() && rows >= 2 && gx + group_w <= w {
        label(&mut c, gx, "today");
        let y0 = top + 38.0;
        let big = 2.0 * U + GAP;
        // Clock.
        c.fill_rect(gx, y0, big, big, t.accent);
        f.draw(&mut c, Face::Light, 72.0, -2.0, gx + 16.0, y0 + 88.0, m.clock, Rgba::hex(0xffffff));
        f.draw(&mut c, Face::Sans, 15.0, 0.0, gx + 16.0, y0 + big - 18.0, &m.date.to_lowercase(), Rgba::hex(0xffffff));
        // System.
        let sx = gx + big + GAP;
        c.fill_rect(sx, y0, big, big, Rgba::hex(0x1d1580));
        f.draw(&mut c, Face::Mono, 11.0, 1.5, sx + 16.0, y0 + 26.0, "SYSTEM · LIVE", t.soft);
        let hist = m.cpu_history;
        let n = hist.len().clamp(1, 12);
        let bw = (big - 32.0 - (n as f32 - 1.0) * 4.0) / n as f32;
        for (i, &v) in hist.iter().rev().take(n).rev().enumerate() {
            let bh = (v as f32 / 100.0 * 90.0).max(3.0);
            let last = i == n - 1;
            c.fill_rect(sx + 16.0 + i as f32 * (bw + 4.0), y0 + 140.0 - bh, bw, bh, if last { t.peach } else { Rgba::hex(0x8f86ff) });
        }
        let line = m.status.join("   ").to_lowercase();
        f.draw(&mut c, Face::Sans, 15.0, 0.0, sx + 16.0, y0 + big - 18.0, &line, Rgba::hex(0xffffff));
        if rows >= 3 {
            // A wide tile that opens the terminal is more useful than decoration.
            let ty = y0 + big + GAP;
            c.fill_rect(gx, ty, group_w, U, Rgba::hex(0x2a2260));
            f.draw(&mut c, Face::Mono, 11.0, 1.5, gx + 16.0, ty + 26.0, "TYPE TO SEARCH", t.soft);
            f.draw(&mut c, Face::Light, 22.0, 0.0, gx + 16.0, ty + U - 22.0, "apps, windows, = sums, > commands", t.fg);
        }
        gx += group_w + GROUP_GAP;
    }

    // Results: the best match big, then wide, then small tiles.
    let mut idx = 0;
    let groups = if menu.query.is_empty() { ["apps", "more", "more"] } else { ["results", "more", "more"] };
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
            tile(&mut c, t, f, item, tx, ty, tw, th, i == menu.selected);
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
        f.draw(&mut c, Face::Light, 26.0, 0.0, left, top + 80.0, "nothing matches", t.muted);
    }

    let hint = format!("ENTER OPEN · TAB {} · ESC CLOSE", menu.filter.label());
    f.draw(&mut c, Face::Mono, 10.0, 1.5, left, h - 12.0, &hint, t.muted);

    LauncherImage { canvas: c, x: 0.0, y: 0.0, w, h, hits }
}

#[allow(clippy::too_many_arguments)]
fn tile(c: &mut Canvas, t: &Theme, f: &Fonts, item: &Item, x: f32, y: f32, w: f32, h: f32, selected: bool) {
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
    let wide = w > U;
    // The initial as a large, light glyph: the tile's icon.
    let glyph = match item.action {
        ItemAction::Run(_) => "›_".to_owned(),
        ItemAction::Copy(_) => "=".to_owned(),
        _ => initial(&item.title),
    };
    let gs = if big { 64.0 } else { 34.0 };
    f.draw(c, Face::Light, gs, 0.0, x + 14.0, y + 14.0 + f.cap_height(Face::Light, gs), &glyph, fg);
    let pad = 14.0;
    let max = w - pad * 2.0;
    if big || wide {
        let title_size = if big { 26.0 } else { 20.0 };
        let title = f.ellipsize(Face::Light, title_size, 0.0, &item.title.to_lowercase(), max);
        let sub = f.ellipsize(Face::Sans, 13.0, 0.0, &item.subtitle, max);
        f.draw(c, Face::Light, title_size, 0.0, x + pad, y + h - 34.0, &title, fg);
        f.draw(c, Face::Sans, 13.0, 0.0, x + pad, y + h - 14.0, &sub, fg.with_alpha(0.8));
    } else {
        let title = f.ellipsize(Face::Sans, 13.0, 0.0, &item.title.to_lowercase(), max);
        f.draw(c, Face::Sans, 13.0, 0.0, x + pad, y + h - 14.0, &title, fg);
    }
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

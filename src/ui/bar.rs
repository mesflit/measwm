//! The bar: drawn by measwm itself, redrawn only when what it shows changes.

use super::{
    canvas::Canvas,
    icons::Icons,
    text::{Face, Fonts},
    theme::Theme,
};
use crate::config::Rgba;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BarModel {
    /// One entry per workspace shown: (is active, window count).
    pub workspaces: Vec<(bool, usize)>,
    pub title: String,
    pub subtitle: String,
    pub status: Vec<String>,
    pub clock: String,
    pub date: String,
    pub launcher_open: bool,
    pub notice: Option<String>,
    pub max_width: i32,
    /// The tray's icons: names or paths.
    pub tray: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarHit {
    Launcher,
    Workspace(usize),
    Tray(usize),
}

/// Width each tray icon takes.
const TRAY_SLOT: f32 = 28.0;
const TRAY_ICON: f32 = 18.0;

/// Draws the tray's icons from `x`; returns the width used.
fn tray(c: &mut Canvas, t: &Theme, f: &Fonts, icons: &Icons, m: &BarModel, x: f32, hits: &mut Vec<(f32, f32, BarHit)>) -> f32 {
    let cy = t.bar_height / 2.0;
    for (i, name) in m.tray.iter().enumerate() {
        let sx = x + i as f32 * TRAY_SLOT;
        let ix = sx + (TRAY_SLOT - TRAY_ICON) / 2.0;
        let px = (TRAY_ICON * c.scale).round() as u32;
        match icons.get(name, px) {
            Some(img) => c.image(ix, cy - TRAY_ICON / 2.0, &img),
            None => {
                // Something rather than nothing: a dot with the name's initial.
                c.fill_circle(sx + TRAY_SLOT / 2.0, cy, TRAY_ICON / 2.0, t.soft.with_alpha(0.25));
                let l: String = name.rsplit('/').next().unwrap_or("").chars().take(1).flat_map(char::to_uppercase).collect();
                let lw = f.measure(Face::Medium, 10.0, 0.0, &l);
                f.draw(c, Face::Medium, 10.0, 0.0, sx + (TRAY_SLOT - lw) / 2.0, cy + f.cap_height(Face::Medium, 10.0) / 2.0, &l, t.fg);
            }
        }
        hits.push((sx, sx + TRAY_SLOT, BarHit::Tray(i)));
    }
    m.tray.len() as f32 * TRAY_SLOT
}

pub struct BarImage {
    pub canvas: Canvas,
    pub width: f32,
    pub height: f32,
    /// Clickable spans, x from the bar's left edge.
    pub hits: Vec<(f32, f32, BarHit)>,
}

/// How many workspaces to show: at least `min`, and always the busy and active ones.
pub fn visible_workspaces(busy: &[usize], active: usize, min: usize) -> usize {
    let last_busy = busy.iter().rposition(|&n| n > 0).map(|i| i + 1).unwrap_or(0);
    min.max(last_busy).max(active + 1).min(busy.len())
}

pub fn draw(m: &BarModel, theme: &Theme, fonts: &Fonts, icons: &Icons, scale: f32) -> BarImage {
    if theme.horizon() { horizon(m, theme, fonts, icons, scale) } else { tiles(m, theme, fonts, icons, scale) }
}

fn horizon(m: &BarModel, t: &Theme, f: &Fonts, icons: &Icons, scale: f32) -> BarImage {
    let h = t.bar_height;
    let cy = h / 2.0;
    let pad = 6.0;
    let n = m.workspaces.len().max(1);
    // Workspaces: the active one is a wide pill, the others dots.
    let (step, active_w) = (16.0, 24.0);
    let ws_w = step * (n as f32 - 1.0) + active_w;

    let (title, subtitle, title_color) = match &m.notice {
        Some(n) => (n.clone(), "Configuration error".to_owned(), t.peach),
        None => (m.title.clone(), m.subtitle.clone(), t.fg),
    };
    let max_title = if m.notice.is_some() { 420.0 } else { 300.0 };
    let title = f.ellipsize(Face::Medium, 13.5, 0.0, &title, max_title);
    let sub = f.ellipsize(Face::Sans, 11.5, 0.0, &subtitle, max_title);
    let title_w = f.measure(Face::Medium, 13.5, 0.0, &title).max(f.measure(Face::Sans, 11.5, 0.0, &sub)).max(140.0);
    let status_w: f32 = m.status.iter().map(|s| f.measure(Face::Sans, 12.5, 0.0, s) + 16.0).sum::<f32>();
    let clock_w = f.measure(Face::Medium, 15.0, 0.0, &m.clock).max(f.measure(Face::Sans, 11.5, 0.0, &m.date));

    let tray_w = if m.tray.is_empty() { 0.0 } else { m.tray.len() as f32 * TRAY_SLOT + 8.0 };
    let mut w = pad + 36.0 + 16.0 + ws_w + 16.0 + 1.0 + 16.0 + title_w + 16.0 + 1.0 + 16.0 + status_w + tray_w + clock_w + 20.0;
    w = w.min(m.max_width as f32).max(200.0);

    let mut c = Canvas::new(w, h, scale);
    c.fill_round_rect(0.0, 0.0, w, h, h / 2.0, t.bar_bg);
    c.stroke_round_rect(0.0, 0.0, w, h, h / 2.0, 1.0, t.edge);

    let mut hits = Vec::new();
    // The star: opens the app menu.
    let bx = pad + 18.0;
    if m.launcher_open {
        c.fill_circle(bx, cy, 18.0, Rgba::hex(0xffffff));
        c.star(bx, cy, 8.5, t.accent);
    } else {
        c.glow(bx, cy, 24.0, t.accent.with_alpha(0.35));
        c.fill_circle(bx, cy, 18.0, t.accent);
        c.star(bx, cy, 8.5, Rgba::hex(0xffffff));
    }
    hits.push((0.0, pad + 40.0, BarHit::Launcher));

    let mut x = pad + 36.0 + 16.0;
    for (i, &(active, count)) in m.workspaces.iter().enumerate() {
        let (ww, col) = if active {
            (active_w, t.fg)
        } else if count > 0 {
            (6.0, t.soft.with_alpha(0.9))
        } else {
            (6.0, t.dim.with_alpha(0.55))
        };
        c.fill_round_rect(x, cy - 3.0, ww, 6.0, 3.0, col);
        hits.push((x - 5.0, x + ww + 5.0, BarHit::Workspace(i)));
        x += ww + step - 6.0;
    }

    x = pad + 36.0 + 16.0 + ws_w + 16.0;
    let sep = |c: &mut Canvas, x: f32| c.fill_rect(x, cy - 10.0, 1.0, 20.0, Rgba::hex(0xffffff).with_alpha(0.12));
    sep(&mut c, x);
    x += 17.0;
    f.draw(&mut c, Face::Medium, 13.5, 0.0, x, 22.0, &title, title_color);
    f.draw(&mut c, Face::Sans, 11.5, 0.0, x, 37.0, &sub, t.muted);
    x += title_w + 16.0;
    if !m.status.is_empty() {
        sep(&mut c, x);
    }
    x += 17.0;
    let base = cy + f.cap_height(Face::Sans, 12.5) / 2.0;
    for s in &m.status {
        x += f.draw(&mut c, Face::Sans, 12.5, 0.0, x, base, s, t.soft) + 16.0;
    }
    let right = w - 20.0;
    if !m.tray.is_empty() {
        tray(&mut c, t, f, icons, m, right - clock_w - 8.0 - m.tray.len() as f32 * TRAY_SLOT, &mut hits);
    }
    let cw = f.measure(Face::Medium, 15.0, 0.0, &m.clock);
    f.draw(&mut c, Face::Medium, 15.0, 0.0, right - cw, 23.0, &m.clock, t.fg);
    let dw = f.measure(Face::Sans, 11.5, 0.0, &m.date);
    f.draw(&mut c, Face::Sans, 11.5, 0.0, right - dw, 37.0, &m.date, t.muted);

    BarImage {
        canvas: c,
        width: w,
        height: h,
        hits,
    }
}

fn tiles(m: &BarModel, t: &Theme, f: &Fonts, icons: &Icons, scale: f32) -> BarImage {
    let h = t.bar_height;
    let cy = h / 2.0;
    let n = m.workspaces.len().max(1);
    let status_w: f32 = m.status.iter().map(|s| f.measure(Face::Sans, 12.5, 0.0, s) + 18.0).sum::<f32>();
    let clock_w = f.measure(Face::Medium, 16.0, 0.0, &m.clock) + 36.0;
    let tray_w = m.tray.len() as f32 * TRAY_SLOT;
    let fixed = 56.0 + 40.0 * n as f32 + 36.0 + status_w + tray_w + 16.0 + clock_w;
    let w = (fixed + 380.0).max(880.0).min(m.max_width as f32).max(fixed.min(m.max_width as f32));

    let mut c = Canvas::new(w, h, scale);
    c.fill_rect(0.0, 0.0, w, h, t.bar_bg);
    c.stroke_round_rect(0.0, 0.0, w, h, 0.0, 1.0, t.edge);

    let mut hits = Vec::new();
    c.fill_rect(0.0, 0.0, 56.0, h, t.accent);
    c.star(28.0, cy, 9.0, Rgba::hex(0xffffff));
    if m.launcher_open {
        c.fill_rect(0.0, h - 3.0, 56.0, 3.0, t.peach);
    }
    hits.push((0.0, 56.0, BarHit::Launcher));

    let mut x = 56.0;
    let base = |size: f32| cy + f.cap_height(Face::Sans, size) / 2.0;
    for (i, &(active, count)) in m.workspaces.iter().enumerate() {
        let color = if active {
            c.fill_rect(x, 0.0, 40.0, h, Rgba::hex(0x2a2260));
            c.fill_rect(x, h - 3.0, 40.0, 3.0, t.peach);
            t.fg
        } else if count > 0 {
            t.soft
        } else {
            Rgba::hex(0x6c6f9e)
        };
        let label = (i + 1).to_string();
        let face = if active { Face::Medium } else { Face::Sans };
        let lw = f.measure(face, 13.0, 0.0, &label);
        f.draw(&mut c, face, 13.0, 0.0, x + 20.0 - lw / 2.0, base(13.0), &label, color);
        hits.push((x, x + 40.0, BarHit::Workspace(i)));
        x += 40.0;
    }

    x += 18.0;
    let title_max = w - x - status_w - tray_w - clock_w - 24.0;
    let (title, color) = match &m.notice {
        Some(n) => (n.clone(), t.peach),
        None => (m.title.clone(), t.fg),
    };
    let title = f.ellipsize(Face::Medium, 13.5, 0.0, &title, title_max.max(0.0));
    f.draw(&mut c, Face::Medium, 13.5, 0.0, x, base(13.5), &title, color);

    let clock_x = w - clock_w;
    c.fill_rect(clock_x, 0.0, clock_w, h, Rgba::hex(0x1d1580));
    f.draw(&mut c, Face::Medium, 16.0, 0.0, clock_x + 18.0, cy + f.cap_height(Face::Medium, 16.0) / 2.0, &m.clock, t.fg);

    if !m.tray.is_empty() {
        tray(&mut c, t, f, icons, m, clock_x - tray_w - 4.0, &mut hits);
    }
    let mut sx = clock_x - tray_w - status_w - 4.0;
    for s in &m.status {
        sx += f.draw(&mut c, Face::Sans, 12.5, 0.0, sx, base(12.5), s, t.soft) + 18.0;
    }

    BarImage {
        canvas: c,
        width: w,
        height: h,
        hits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeName;

    #[test]
    fn workspace_count() {
        assert_eq!(visible_workspaces(&[0; 9], 0, 5), 5);
        assert_eq!(visible_workspaces(&[0, 0, 0, 0, 0, 0, 2, 0, 0], 0, 5), 7);
        assert_eq!(visible_workspaces(&[0; 9], 8, 5), 9);
    }

    #[test]
    fn hits_cover_star_and_each_workspace() {
        let fonts = Fonts::empty();
        let m = BarModel {
            workspaces: vec![(true, 1), (false, 0), (false, 2)],
            title: "vulkan.rs".into(),
            clock: "14:32".into(),
            max_width: 1400,
            ..Default::default()
        };
        for name in [ThemeName::Horizon, ThemeName::Tiles] {
            let t = Theme::new(name, Rgba::hex(0x3b2cff));
            let img = draw(&m, &t, &fonts, &Icons::new("none"), 2.0);
            assert_eq!(img.canvas.h, 96);
            assert_eq!(img.hits[0].2, BarHit::Launcher);
            assert_eq!(img.hits.len(), 4);
            assert!(img.width <= 1400.0);
        }
    }
}

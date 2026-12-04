//! The bar: drawn by measwm itself, redrawn only when what it shows changes.

use super::{
    canvas::Canvas,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarHit {
    Launcher,
    Workspace(usize),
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

pub fn draw(m: &BarModel, theme: &Theme, fonts: &Fonts, scale: f32) -> BarImage {
    if theme.horizon() { horizon(m, theme, fonts, scale) } else { tiles(m, theme, fonts, scale) }
}

const DOT_Y: [f32; 9] = [4.0, -6.0, 2.0, -8.0, 6.0, -3.0, 5.0, -7.0, 1.0];

fn horizon(m: &BarModel, t: &Theme, f: &Fonts, scale: f32) -> BarImage {
    let h = t.bar_height;
    let cy = h / 2.0;
    let pad = 8.0;
    let n = m.workspaces.len().max(1);
    let dots_w = 30.0 * (n as f32 - 1.0) + 24.0;

    let (title, subtitle, title_color) = match &m.notice {
        Some(n) => (n.clone(), "CONFIGURATION".to_owned(), t.peach),
        None => (m.title.clone(), m.subtitle.clone(), t.fg),
    };
    let max_title = if m.notice.is_some() { 420.0 } else { 280.0 };
    let title = f.ellipsize(Face::Serif, 15.0, 0.0, &title, max_title);
    let sub = f.ellipsize(Face::Mono, 10.0, 1.5, &subtitle, max_title);
    let title_w = f.measure(Face::Serif, 15.0, 0.0, &title).max(f.measure(Face::Mono, 10.0, 1.5, &sub)).max(150.0);
    let status_w: f32 = m.status.iter().map(|s| f.measure(Face::Mono, 11.0, 0.0, s) + 14.0).sum::<f32>();
    let clock_w = f.measure(Face::Serif, 17.0, 0.0, &m.clock).max(f.measure(Face::Mono, 10.0, 1.5, &m.date));

    let mut w = pad + 36.0 + 10.0 + dots_w + 10.0 + 1.0 + 28.0 + title_w + 1.0 + 12.0 + status_w + 6.0 + clock_w + 14.0;
    w = w.min(m.max_width as f32).max(200.0);

    let mut c = Canvas::new(w, h, scale);
    c.fill_round_rect(0.0, 0.0, w, h, h / 2.0, t.bar_bg);
    c.stroke_round_rect(0.0, 0.0, w, h, h / 2.0, 1.0, t.edge);

    let mut hits = Vec::new();
    // The star: opens the app menu.
    let bx = pad + 18.0;
    if m.launcher_open {
        c.glow(bx, cy, 30.0, t.accent.with_alpha(0.9));
        c.fill_circle(bx, cy, 18.0, Rgba::hex(0xffffff));
        c.star(bx, cy, 9.0, t.accent);
    } else {
        c.glow(bx, cy, 28.0, t.accent.with_alpha(0.55));
        c.fill_circle(bx, cy, 18.0, t.accent);
        c.star(bx, cy, 9.0, Rgba::hex(0xffffff));
    }
    hits.push((0.0, pad + 40.0, BarHit::Launcher));

    // Workspaces as a constellation.
    let x0 = pad + 36.0 + 10.0 + 12.0;
    let pts: Vec<(f32, f32)> = (0..n).map(|i| (x0 + 30.0 * i as f32, cy + DOT_Y[i % 9])).collect();
    for p in pts.windows(2) {
        c.line(p[0].0, p[0].1, p[1].0, p[1].1, 1.0, Rgba::hex(0xb9b4ff).with_alpha(0.35));
    }
    for (i, (&(x, y), &(active, count))) in pts.iter().zip(&m.workspaces).enumerate() {
        if active {
            c.fill_circle(x, y, 9.0, t.accent.with_alpha(0.45));
            c.fill_circle(x, y, 5.0, Rgba::hex(0xffffff));
        } else if count > 0 {
            let r = (2.8 + count as f32 * 0.5).min(4.5);
            c.fill_circle(x, y, r, Rgba::hex(0xb9b4ff));
        } else {
            c.fill_circle(x, y, 2.0, t.dim);
        }
        hits.push((x - 15.0, x + 15.0, BarHit::Workspace(i)));
    }

    let mut x = x0 + dots_w - 12.0 + 10.0;
    let sep = |c: &mut Canvas, x: f32| c.fill_rect(x, cy - 11.0, 1.0, 22.0, Rgba::hex(0xffffff).with_alpha(0.14));
    sep(&mut c, x);
    x += 15.0;
    f.draw(&mut c, Face::Serif, 15.0, 0.0, x, 22.5, &title, title_color);
    f.draw(&mut c, Face::Mono, 10.0, 1.5, x, 36.0, &sub, t.muted);
    x += title_w + 14.0;
    sep(&mut c, x);
    x += 13.0;
    for s in &m.status {
        x += f.draw(&mut c, Face::Mono, 11.0, 0.0, x, cy + 4.0, s, t.soft) + 14.0;
    }
    let right = w - 14.0;
    let cw = f.measure(Face::Serif, 17.0, 0.0, &m.clock);
    f.draw(&mut c, Face::Serif, 17.0, 0.0, right - cw, 23.0, &m.clock, t.fg);
    let dw = f.measure(Face::Mono, 10.0, 1.5, &m.date);
    f.draw(&mut c, Face::Mono, 10.0, 1.5, right - dw, 37.0, &m.date, t.muted);

    BarImage {
        canvas: c,
        width: w,
        height: h,
        hits,
    }
}

fn tiles(m: &BarModel, t: &Theme, f: &Fonts, scale: f32) -> BarImage {
    let h = t.bar_height;
    let cy = h / 2.0;
    let n = m.workspaces.len().max(1);
    let status_w: f32 = m.status.iter().map(|s| f.measure(Face::Mono, 11.0, 0.0, s) + 16.0).sum::<f32>();
    let clock_w = f.measure(Face::Light, 18.0, 0.0, &m.clock) + 36.0;
    let fixed = 56.0 + 40.0 * n as f32 + 36.0 + status_w + 16.0 + clock_w;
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
        let lw = f.measure(Face::Mono, 12.0, 0.0, &label);
        f.draw(&mut c, Face::Mono, 12.0, 0.0, x + 20.0 - lw / 2.0, cy + 4.5, &label, color);
        hits.push((x, x + 40.0, BarHit::Workspace(i)));
        x += 40.0;
    }

    x += 18.0;
    let title_max = w - x - status_w - clock_w - 24.0;
    let (title, color) = match &m.notice {
        Some(n) => (n.clone(), t.peach),
        None => (m.title.to_lowercase(), t.fg),
    };
    let title = f.ellipsize(Face::Light, 15.0, 0.0, &title, title_max.max(0.0));
    f.draw(&mut c, Face::Light, 15.0, 0.0, x, cy + 5.0, &title, color);

    let clock_x = w - clock_w;
    c.fill_rect(clock_x, 0.0, clock_w, h, Rgba::hex(0x1d1580));
    f.draw(&mut c, Face::Light, 18.0, 0.0, clock_x + 18.0, cy + 6.0, &m.clock, t.fg);

    let mut sx = clock_x - status_w;
    for s in &m.status {
        sx += f.draw(&mut c, Face::Mono, 11.0, 0.0, sx, cy + 4.0, s, t.soft) + 16.0;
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
            let img = draw(&m, &t, &fonts, 2.0);
            assert_eq!(img.canvas.h, 96);
            assert_eq!(img.hits[0].2, BarHit::Launcher);
            assert_eq!(img.hits.len(), 4);
            assert!(img.width <= 1400.0);
        }
    }
}

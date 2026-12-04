//! The window layout: monitors hold nine workspaces; a workspace is a strip of
//! columns that scrolls sideways, plus floating windows and one optional
//! fullscreen window. Columns hold one or more windows stacked vertically.
//!
//! This module knows nothing about Wayland: windows (`W`) and outputs (`O`)
//! are opaque, so all of it is unit-tested.

use crate::config::{CenterFocus, Layout as LayoutConfig};

pub const WORKSPACES: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tiled,
    Floating,
    Fullscreen,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placement<W> {
    pub window: W,
    /// Output-local logical coordinates.
    pub rect: Rect,
    pub kind: Kind,
    pub focused: bool,
}

#[derive(Debug, Clone)]
pub struct Column<W> {
    pub windows: Vec<W>,
    pub focus: usize,
    pub width: f64,
    pub restore_width: Option<f64>,
}

impl<W> Column<W> {
    fn new(w: W, width: f64) -> Self {
        Self {
            windows: vec![w],
            focus: 0,
            width,
            restore_width: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Floating<W> {
    pub window: W,
    /// Relative to the work area.
    pub rect: Rect,
}

#[derive(Debug, Clone, Copy, Default)]
struct ViewAnim {
    from: f64,
    to: f64,
    start_ms: u64,
    duration_ms: u64,
}

impl ViewAnim {
    fn value(&self, now_ms: u64) -> f64 {
        if self.duration_ms == 0 || now_ms >= self.start_ms + self.duration_ms {
            return self.to;
        }
        let t = (now_ms.saturating_sub(self.start_ms)) as f64 / self.duration_ms as f64;
        // Ease out cubic: quick to respond, soft to land.
        let e = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * e
    }

    fn done(&self, now_ms: u64) -> bool {
        now_ms >= self.start_ms + self.duration_ms
    }
}

#[derive(Debug, Clone)]
pub struct Workspace<W> {
    pub columns: Vec<Column<W>>,
    pub active: usize,
    pub floating: Vec<Floating<W>>,
    pub floating_focused: bool,
    pub fullscreen: Option<W>,
    view: ViewAnim,
}

impl<W> Default for Workspace<W> {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            active: 0,
            floating: Vec::new(),
            floating_focused: false,
            fullscreen: None,
            view: ViewAnim::default(),
        }
    }
}

/// Column positions in strip coordinates, gaps included.
fn column_spans<W>(cols: &[Column<W>], area_w: i32, gaps: i32) -> Vec<(i32, i32)> {
    let usable = (area_w - gaps).max(1) as f64;
    let mut x = gaps;
    cols.iter()
        .map(|c| {
            let w = ((c.width * usable).round() as i32 - gaps).max(1);
            let span = (x, w);
            x += w + gaps;
            span
        })
        .collect()
}

impl<W: Clone + PartialEq> Workspace<W> {
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty() && self.floating.is_empty()
    }

    pub fn window_count(&self) -> usize {
        self.columns.iter().map(|c| c.windows.len()).sum::<usize>() + self.floating.len()
    }

    pub fn windows(&self) -> impl Iterator<Item = &W> {
        self.columns.iter().flat_map(|c| c.windows.iter()).chain(self.floating.iter().map(|f| &f.window))
    }

    pub fn contains(&self, w: &W) -> bool {
        self.windows().any(|x| x == w)
    }

    pub fn focused(&self) -> Option<&W> {
        if let Some(f) = &self.fullscreen {
            return Some(f);
        }
        if self.floating_focused {
            if let Some(f) = self.floating.last() {
                return Some(&f.window);
            }
        }
        self.columns.get(self.active).and_then(|c| c.windows.get(c.focus))
    }

    pub fn is_floating(&self, w: &W) -> bool {
        self.floating.iter().any(|f| &f.window == w)
    }

    pub fn add_tiled(&mut self, w: W, width: f64) {
        let at = if self.columns.is_empty() { 0 } else { self.active + 1 };
        self.columns.insert(at, Column::new(w, width));
        self.active = at;
        self.floating_focused = false;
    }

    /// `size` is the window's own wish; it is centred in the area.
    pub fn add_floating(&mut self, w: W, size: (i32, i32), area: Rect) {
        let sw = size.0.clamp(64, area.w.max(64));
        let sh = size.1.clamp(64, area.h.max(64));
        let rect = Rect::new((area.w - sw) / 2, (area.h - sh) / 2, sw, sh);
        self.floating.push(Floating { window: w, rect });
        self.floating_focused = true;
    }

    pub fn remove(&mut self, w: &W) -> bool {
        if self.fullscreen.as_ref() == Some(w) {
            self.fullscreen = None;
        }
        if let Some(i) = self.floating.iter().position(|f| &f.window == w) {
            self.floating.remove(i);
            if self.floating.is_empty() {
                self.floating_focused = false;
            }
            return true;
        }
        for ci in 0..self.columns.len() {
            if let Some(wi) = self.columns[ci].windows.iter().position(|x| x == w) {
                let col = &mut self.columns[ci];
                col.windows.remove(wi);
                if col.focus >= col.windows.len() && col.focus > 0 {
                    col.focus -= 1;
                }
                if col.windows.is_empty() {
                    self.columns.remove(ci);
                    if self.active > ci || self.active >= self.columns.len() {
                        self.active = self.active.saturating_sub(1);
                    }
                }
                return true;
            }
        }
        false
    }

    pub fn focus_window(&mut self, w: &W) -> bool {
        if let Some(i) = self.floating.iter().position(|f| &f.window == w) {
            let f = self.floating.remove(i);
            self.floating.push(f);
            self.floating_focused = true;
            return true;
        }
        for (ci, c) in self.columns.iter_mut().enumerate() {
            if let Some(wi) = c.windows.iter().position(|x| x == w) {
                c.focus = wi;
                self.active = ci;
                self.floating_focused = false;
                return true;
            }
        }
        false
    }

    pub fn focus_column(&mut self, delta: isize) {
        if self.floating_focused && !self.columns.is_empty() {
            self.floating_focused = false;
            return;
        }
        if self.columns.is_empty() {
            return;
        }
        let n = self.columns.len() as isize;
        self.active = (self.active as isize + delta).clamp(0, n - 1) as usize;
    }

    pub fn focus_in_column(&mut self, delta: isize) {
        if self.floating_focused {
            // Cycle through floating windows instead.
            if self.floating.len() > 1 {
                if delta > 0 {
                    self.floating.rotate_left(1);
                } else {
                    self.floating.rotate_right(1);
                }
            }
            return;
        }
        if let Some(c) = self.columns.get_mut(self.active) {
            let n = c.windows.len() as isize;
            c.focus = (c.focus as isize + delta).clamp(0, n - 1) as usize;
        }
    }

    pub fn move_column(&mut self, delta: isize) {
        if self.floating_focused || self.columns.len() < 2 {
            return;
        }
        let n = self.columns.len() as isize;
        let to = (self.active as isize + delta).clamp(0, n - 1) as usize;
        let col = self.columns.remove(self.active);
        self.columns.insert(to, col);
        self.active = to;
    }

    pub fn move_in_column(&mut self, delta: isize) {
        if self.floating_focused {
            return;
        }
        if let Some(c) = self.columns.get_mut(self.active) {
            let n = c.windows.len() as isize;
            let to = (c.focus as isize + delta).clamp(0, n - 1) as usize;
            let w = c.windows.remove(c.focus);
            c.windows.insert(to, w);
            c.focus = to;
        }
    }

    /// Pulls the first window of the next column into the focused one.
    pub fn consume(&mut self) {
        if self.floating_focused || self.active + 1 >= self.columns.len() {
            return;
        }
        let next = &mut self.columns[self.active + 1];
        let w = next.windows.remove(0);
        if next.windows.is_empty() {
            self.columns.remove(self.active + 1);
        } else {
            next.focus = next.focus.saturating_sub(1).min(next.windows.len() - 1);
        }
        let c = &mut self.columns[self.active];
        c.windows.push(w);
        c.focus = c.windows.len() - 1;
    }

    /// Moves the focused window out into a column of its own on the right.
    pub fn expel(&mut self) {
        if self.floating_focused {
            return;
        }
        let Some(c) = self.columns.get_mut(self.active) else { return };
        if c.windows.len() < 2 {
            return;
        }
        let w = c.windows.remove(c.focus);
        c.focus = c.focus.min(c.windows.len() - 1);
        let width = c.width;
        self.columns.insert(self.active + 1, Column::new(w, width));
        self.active += 1;
    }

    pub fn cycle_width(&mut self, presets: &[f64]) {
        if self.floating_focused {
            return;
        }
        let Some(c) = self.columns.get_mut(self.active) else { return };
        c.restore_width = None;
        let next = presets.iter().copied().find(|&p| p > c.width + 0.01).unwrap_or(presets[0]);
        c.width = next;
    }

    pub fn toggle_maximize(&mut self) {
        let Some(c) = self.columns.get_mut(self.active) else { return };
        match c.restore_width.take() {
            Some(w) => c.width = w,
            None => {
                c.restore_width = Some(c.width);
                c.width = 1.0;
            }
        }
    }

    pub fn toggle_fullscreen(&mut self, w: &W) {
        if self.fullscreen.as_ref() == Some(w) {
            self.fullscreen = None;
        } else if self.contains(w) {
            self.fullscreen = Some(w.clone());
        }
    }

    pub fn set_fullscreen(&mut self, w: &W, on: bool) {
        if on && self.contains(w) {
            self.fullscreen = Some(w.clone());
        } else if !on && self.fullscreen.as_ref() == Some(w) {
            self.fullscreen = None;
        }
    }

    pub fn toggle_floating(&mut self, w: &W, area: Rect, width: f64, size: (i32, i32)) {
        if self.is_floating(w) {
            self.remove(w);
            self.add_tiled(w.clone(), width);
        } else if self.contains(w) {
            self.remove(w);
            self.add_floating(w.clone(), size, area);
        }
    }

    pub fn move_floating(&mut self, w: &W, x: i32, y: i32) {
        if let Some(f) = self.floating.iter_mut().find(|f| &f.window == w) {
            f.rect.x = x;
            f.rect.y = y;
        }
    }

    fn target_view(&self, area_w: i32, cfg: &LayoutConfig, center: bool) -> f64 {
        let gaps = cfg.gaps;
        let spans = column_spans(&self.columns, area_w, gaps);
        let Some(&(x, w)) = spans.get(self.active) else { return 0.0 };
        let total = spans.last().map(|&(x, w)| x + w + gaps).unwrap_or(0);
        if total <= area_w {
            // Everything fits: centre the whole strip.
            return -((area_w - total) as f64) / 2.0;
        }
        let current = self.view.to;
        let centred = (x + w / 2) as f64 - area_w as f64 / 2.0;
        let mode = if center { CenterFocus::Always } else { cfg.center_focused_column };
        let mut v = match mode {
            CenterFocus::Always => centred,
            CenterFocus::Never => current,
            CenterFocus::OnOverflow => {
                let prev = if self.active > 0 { spans[self.active - 1].1 + gaps } else { 0 };
                if w + prev + 2 * gaps > area_w { centred } else { current }
            }
        };
        if !matches!(mode, CenterFocus::Always) {
            if (x - gaps) as f64 <= v {
                v = (x - gaps) as f64;
            }
            if (x + w + gaps) as f64 >= v + area_w as f64 {
                v = (x + w + gaps - area_w) as f64;
            }
            if mode == CenterFocus::OnOverflow && v == centred {
                return v;
            }
        }
        // Do not scroll past the ends of the strip.
        v.clamp(0.0, (total - area_w) as f64)
    }

    /// Recomputes where the view should go and starts an animation towards it.
    pub fn update_view(&mut self, area_w: i32, cfg: &LayoutConfig, now_ms: u64, duration_ms: u64, center: bool) {
        let target = self.target_view(area_w, cfg, center);
        if (target - self.view.to).abs() < 0.5 {
            return;
        }
        let from = self.view.value(now_ms);
        self.view = ViewAnim {
            from,
            to: target,
            start_ms: now_ms,
            duration_ms,
        };
    }

    pub fn animating(&self, now_ms: u64) -> bool {
        !self.view.done(now_ms)
    }

    pub fn arrange(&self, out: Rect, area: Rect, cfg: &LayoutConfig, now_ms: u64) -> Vec<Placement<W>> {
        let focused = self.focused().cloned();
        let mut v = Vec::new();
        if let Some(f) = &self.fullscreen {
            v.push(Placement {
                window: f.clone(),
                rect: out,
                kind: Kind::Fullscreen,
                focused: true,
            });
            return v;
        }
        let gaps = cfg.gaps;
        let view = self.view.value(now_ms).round() as i32;
        for (c, (x, w)) in self.columns.iter().zip(column_spans(&self.columns, area.w, gaps)) {
            let n = c.windows.len() as i32;
            let h_total = area.h - gaps * (n + 1);
            let mut y = area.y + gaps;
            for (i, win) in c.windows.iter().enumerate() {
                // Spread rounding so the column fills the height exactly.
                let h = h_total * (i as i32 + 1) / n - h_total * i as i32 / n;
                v.push(Placement {
                    window: win.clone(),
                    rect: Rect::new(area.x + x - view, y, w, h.max(1)),
                    kind: Kind::Tiled,
                    focused: focused.as_ref() == Some(win),
                });
                y += h + gaps;
            }
        }
        for f in &self.floating {
            v.push(Placement {
                window: f.window.clone(),
                rect: Rect::new(area.x + f.rect.x, area.y + f.rect.y, f.rect.w, f.rect.h),
                kind: Kind::Floating,
                focused: focused.as_ref() == Some(&f.window),
            });
        }
        v
    }
}

#[derive(Debug, Clone)]
pub struct Monitor<W, O> {
    pub output: O,
    pub workspaces: Vec<Workspace<W>>,
    pub active: usize,
}

impl<W: Clone + PartialEq, O> Monitor<W, O> {
    pub fn new(output: O) -> Self {
        Self {
            output,
            workspaces: (0..WORKSPACES).map(|_| Workspace::default()).collect(),
            active: 0,
        }
    }

    pub fn ws(&self) -> &Workspace<W> {
        &self.workspaces[self.active]
    }

    pub fn ws_mut(&mut self) -> &mut Workspace<W> {
        &mut self.workspaces[self.active]
    }

    pub fn find(&self, w: &W) -> Option<usize> {
        self.workspaces.iter().position(|ws| ws.contains(w))
    }
}

/// All monitors, and which one has focus.
#[derive(Debug, Clone)]
pub struct Layout<W, O> {
    pub monitors: Vec<Monitor<W, O>>,
    pub active: usize,
    /// Windows of unplugged monitors wait here until one appears.
    orphans: Vec<Workspace<W>>,
}

impl<W, O> Default for Layout<W, O> {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
            active: 0,
            orphans: Vec::new(),
        }
    }
}

impl<W: Clone + PartialEq, O: Clone + PartialEq> Layout<W, O> {
    pub fn add_output(&mut self, o: O) {
        if self.monitors.iter().any(|m| m.output == o) {
            return;
        }
        let mut m = Monitor::new(o);
        for (i, ws) in std::mem::take(&mut self.orphans).into_iter().enumerate().take(WORKSPACES) {
            m.workspaces[i] = ws;
        }
        self.monitors.push(m);
    }

    pub fn remove_output(&mut self, o: &O) {
        let Some(i) = self.monitors.iter().position(|m| &m.output == o) else { return };
        let m = self.monitors.remove(i);
        let busy = m.workspaces.into_iter().filter(|ws| !ws.is_empty());
        if let Some(target) = self.monitors.first_mut() {
            // Merge each workspace into the same-numbered one of the remaining monitor.
            for (n, ws) in busy.enumerate() {
                let dst = &mut target.workspaces[n.min(WORKSPACES - 1)];
                dst.columns.extend(ws.columns);
                dst.floating.extend(ws.floating);
            }
        } else {
            self.orphans = busy.collect();
        }
        if self.active >= self.monitors.len() {
            self.active = 0;
        }
    }

    pub fn monitor(&self) -> Option<&Monitor<W, O>> {
        self.monitors.get(self.active)
    }

    pub fn monitor_mut(&mut self) -> Option<&mut Monitor<W, O>> {
        self.monitors.get_mut(self.active)
    }

    pub fn monitor_for(&self, o: &O) -> Option<&Monitor<W, O>> {
        self.monitors.iter().find(|m| &m.output == o)
    }

    pub fn monitor_for_mut(&mut self, o: &O) -> Option<&mut Monitor<W, O>> {
        self.monitors.iter_mut().find(|m| &m.output == o)
    }

    pub fn active_output(&self) -> Option<&O> {
        self.monitor().map(|m| &m.output)
    }

    pub fn focus_output(&mut self, o: &O) {
        if let Some(i) = self.monitors.iter().position(|m| &m.output == o) {
            self.active = i;
        }
    }

    pub fn focused(&self) -> Option<&W> {
        self.monitor().and_then(|m| m.ws().focused())
    }

    /// The monitor and workspace index that hold `w`.
    pub fn find(&self, w: &W) -> Option<(usize, usize)> {
        self.monitors.iter().enumerate().find_map(|(mi, m)| m.find(w).map(|wi| (mi, wi)))
    }

    pub fn all_windows(&self) -> impl Iterator<Item = &W> {
        self.monitors.iter().flat_map(|m| m.workspaces.iter().flat_map(|ws| ws.windows()))
    }

    pub fn remove(&mut self, w: &W) -> bool {
        match self.find(w) {
            Some((mi, wi)) => self.monitors[mi].workspaces[wi].remove(w),
            None => false,
        }
    }

    /// Focuses `w`, switching monitor and workspace if needed.
    pub fn activate(&mut self, w: &W) -> bool {
        let Some((mi, wi)) = self.find(w) else { return false };
        self.active = mi;
        self.monitors[mi].active = wi;
        self.monitors[mi].workspaces[wi].focus_window(w)
    }

    pub fn switch_workspace(&mut self, n: usize) {
        if let Some(m) = self.monitor_mut() {
            m.active = n.min(WORKSPACES - 1);
        }
    }

    pub fn move_to_workspace(&mut self, n: usize, area: Rect, width: f64) {
        let Some(m) = self.monitor_mut() else { return };
        let n = n.min(WORKSPACES - 1);
        if n == m.active {
            return;
        }
        let Some(w) = m.ws().focused().cloned() else { return };
        let floating = m.ws().floating.iter().find(|f| f.window == w).map(|f| f.rect);
        m.ws_mut().remove(&w);
        let dst = &mut m.workspaces[n];
        match floating {
            Some(r) => dst.add_floating(w, (r.w, r.h), area),
            None => dst.add_tiled(w, width),
        }
    }

    pub fn focus_next_monitor(&mut self) {
        if !self.monitors.is_empty() {
            self.active = (self.active + 1) % self.monitors.len();
        }
    }

    pub fn move_to_next_monitor(&mut self, area: Rect, width: f64) {
        if self.monitors.len() < 2 {
            return;
        }
        let from = self.active;
        let to = (from + 1) % self.monitors.len();
        let Some(w) = self.monitors[from].ws().focused().cloned() else { return };
        let floating = self.monitors[from].ws().is_floating(&w);
        self.monitors[from].ws_mut().remove(&w);
        let dst = self.monitors[to].ws_mut();
        if floating {
            dst.add_floating(w, (area.w / 2, area.h / 2), area);
        } else {
            dst.add_tiled(w, width);
        }
        self.active = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn cfg() -> LayoutConfig {
        Config::default().layout
    }

    const OUT: Rect = Rect::new(0, 0, 1000, 800);
    const AREA: Rect = Rect::new(0, 0, 1000, 700);

    fn ws_with(n: usize, width: f64) -> Workspace<u32> {
        let mut ws = Workspace::default();
        for i in 0..n {
            ws.add_tiled(i as u32, width);
        }
        ws
    }

    #[test]
    fn new_windows_open_right_of_focus_and_take_focus() {
        let mut ws = ws_with(3, 0.5);
        assert_eq!(ws.focused(), Some(&2));
        ws.focus_column(-2);
        ws.add_tiled(9, 0.5);
        let order: Vec<u32> = ws.columns.iter().map(|c| c.windows[0]).collect();
        assert_eq!(order, vec![0, 9, 1, 2]);
        assert_eq!(ws.focused(), Some(&9));
    }

    #[test]
    fn half_columns_fill_the_area_exactly() {
        let c = cfg();
        let mut ws = ws_with(2, 0.5);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let p = ws.arrange(OUT, AREA, &c, 0);
        // Two half columns and three gaps make exactly the area width.
        assert_eq!(p[0].rect.x, 12);
        assert_eq!(p[1].rect.x + p[1].rect.w + 12, 1000);
        assert_eq!(p[0].rect.y, 12);
        assert_eq!(p[0].rect.h, 700 - 24);
        assert!(p[1].focused && !p[0].focused);
    }

    #[test]
    fn a_narrow_strip_is_centred() {
        let c = cfg();
        let mut ws = ws_with(1, 0.5);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let p = ws.arrange(OUT, AREA, &c, 0);
        let left = p[0].rect.x;
        let right = 1000 - (p[0].rect.x + p[0].rect.w);
        assert!((left - right).abs() <= 1, "{left} {right}");
    }

    #[test]
    fn the_view_scrolls_just_enough_to_show_focus() {
        let c = cfg();
        let mut ws = ws_with(4, 0.5);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let p = ws.arrange(OUT, AREA, &c, 0);
        let last = p.iter().find(|p| p.window == 3).unwrap();
        assert_eq!(last.rect.x + last.rect.w + 12, 1000);
        // Going back one column needs no scroll: it is already visible.
        ws.focus_column(-1);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let p2 = ws.arrange(OUT, AREA, &c, 0);
        assert_eq!(p, p2.into_iter().map(|mut x| { x.focused = x.window == 3; x }).collect::<Vec<_>>());
        // Going to the first scrolls back to the start.
        ws.focus_column(-5);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let first = ws.arrange(OUT, AREA, &c, 0).into_iter().find(|p| p.window == 0).unwrap();
        assert_eq!(first.rect.x, 12);
    }

    #[test]
    fn the_view_animates_and_settles() {
        let c = cfg();
        let mut ws = ws_with(4, 0.5);
        ws.update_view(AREA.w, &c, 0, 0, false);
        ws.focus_column(-3);
        ws.update_view(AREA.w, &c, 1000, 200, false);
        let x = |t| ws.arrange(OUT, AREA, &c, t).into_iter().find(|p| p.window == 0).unwrap().rect.x;
        let (start, mid, end) = (x(1000), x(1100), x(1200));
        assert!(start < mid && mid < end, "{start} {mid} {end}");
        assert_eq!(end, 12);
        assert!(ws.animating(1100) && !ws.animating(1200));
    }

    #[test]
    fn always_centre_keeps_focus_in_the_middle() {
        let mut c = cfg();
        c.center_focused_column = CenterFocus::Always;
        let mut ws = ws_with(5, 0.333);
        ws.focus_column(-2);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let f = ws.arrange(OUT, AREA, &c, 0).into_iter().find(|p| p.focused).unwrap();
        let centre = f.rect.x + f.rect.w / 2;
        assert!((centre - 500).abs() <= 1, "{centre}");
    }

    #[test]
    fn stacked_windows_share_the_height() {
        let c = cfg();
        let mut ws = ws_with(3, 0.5);
        ws.focus_column(-1);
        ws.consume();
        assert_eq!(ws.columns.len(), 2);
        assert_eq!(ws.columns[1].windows, vec![1, 2]);
        ws.update_view(AREA.w, &c, 0, 0, false);
        let p = ws.arrange(OUT, AREA, &c, 0);
        let a = p.iter().find(|p| p.window == 1).unwrap().rect;
        let b = p.iter().find(|p| p.window == 2).unwrap().rect;
        assert_eq!(a.x, b.x);
        assert_eq!(a.y + a.h + 12, b.y);
        assert_eq!(b.y + b.h + 12, 700);
        ws.expel();
        assert_eq!(ws.columns.len(), 3);
        assert_eq!(ws.focused(), Some(&2));
    }

    #[test]
    fn removing_keeps_a_sensible_focus() {
        let mut ws = ws_with(3, 0.5);
        ws.remove(&2);
        assert_eq!(ws.focused(), Some(&1));
        ws.focus_column(-1);
        ws.remove(&0);
        assert_eq!(ws.focused(), Some(&1));
        ws.remove(&1);
        assert_eq!(ws.focused(), None);
        assert!(ws.is_empty());
    }

    #[test]
    fn width_cycles_and_maximize_restores() {
        let presets = cfg().column_widths;
        let mut ws = ws_with(1, 0.5);
        ws.cycle_width(&presets);
        assert!((ws.columns[0].width - 0.667).abs() < 1e-9);
        ws.cycle_width(&presets);
        ws.cycle_width(&presets);
        assert!((ws.columns[0].width - 0.333).abs() < 1e-9);
        ws.toggle_maximize();
        assert_eq!(ws.columns[0].width, 1.0);
        ws.toggle_maximize();
        assert!((ws.columns[0].width - 0.333).abs() < 1e-9);
    }

    #[test]
    fn floating_and_fullscreen() {
        let c = cfg();
        let mut ws = ws_with(2, 0.5);
        ws.add_floating(7, (400, 300), AREA);
        assert_eq!(ws.focused(), Some(&7));
        let p = ws.arrange(OUT, AREA, &c, 0);
        let f = p.iter().find(|p| p.window == 7).unwrap();
        assert_eq!((f.rect.x, f.rect.y, f.kind), (300, 200, Kind::Floating));
        ws.toggle_floating(&7, AREA, 0.5, (400, 300));
        assert!(!ws.is_floating(&7));
        assert_eq!(ws.columns.len(), 3);
        ws.toggle_fullscreen(&7);
        let p = ws.arrange(OUT, AREA, &c, 0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].rect, OUT);
        ws.remove(&7);
        assert!(ws.fullscreen.is_none());
    }

    #[test]
    fn workspaces_and_monitors() {
        let mut l: Layout<u32, &str> = Layout::default();
        l.add_output("a");
        l.add_output("b");
        l.monitor_mut().unwrap().ws_mut().add_tiled(1, 0.5);
        l.monitor_mut().unwrap().ws_mut().add_tiled(2, 0.5);
        l.move_to_workspace(3, AREA, 0.5);
        assert_eq!(l.find(&2), Some((0, 3)));
        assert_eq!(l.focused(), Some(&1));
        assert!(l.activate(&2));
        assert_eq!(l.monitor().unwrap().active, 3);
        l.move_to_next_monitor(AREA, 0.5);
        assert_eq!(l.find(&2), Some((1, 0)));
        assert_eq!(l.active, 1);
        // Unplugging a monitor keeps its windows.
        l.remove_output(&"b");
        assert_eq!(l.find(&2).map(|(m, _)| m), Some(0));
        l.remove_output(&"a");
        assert!(l.monitors.is_empty());
        l.add_output("c");
        assert_eq!(l.all_windows().count(), 2);
    }
}

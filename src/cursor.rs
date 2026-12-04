//! The pointer image: the user's xcursor theme, or a drawn arrow if there is none.
//! Only the first frame of animated cursors is used, so a busy cursor costs no
//! repaints.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    input::pointer::CursorIcon,
    utils::{Logical, Point, Transform},
};
use tracing::info;

use crate::{
    config::Rgba,
    ui::canvas::Canvas,
};

pub struct CursorImage {
    pub buffer: MemoryRenderBuffer,
    /// In logical pixels.
    pub hotspot: Point<i32, Logical>,
}

pub struct Cursors {
    theme: Option<xcursor::CursorTheme>,
    size: u32,
    cache: RefCell<HashMap<(CursorIcon, i32), Rc<CursorImage>>>,
}

impl Cursors {
    pub fn load() -> Self {
        let name = std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into());
        let size = std::env::var("XCURSOR_SIZE").ok().and_then(|s| s.parse().ok()).unwrap_or(24);
        let theme = xcursor::CursorTheme::load(&name);
        let found = theme.load_icon("default").or_else(|| theme.load_icon("left_ptr")).is_some();
        info!(theme = name, size, found, "cursor theme");
        Self {
            theme: found.then_some(theme),
            size,
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// The image for `icon` at an integer buffer scale.
    pub fn get(&self, icon: CursorIcon, scale: i32) -> Rc<CursorImage> {
        let scale = scale.max(1);
        if let Some(c) = self.cache.borrow().get(&(icon, scale)) {
            return c.clone();
        }
        let img = Rc::new(
            self.load_icon(icon, scale)
                .or_else(|| self.load_icon(CursorIcon::Default, scale))
                .unwrap_or_else(|| arrow(self.size as i32, scale)),
        );
        self.cache.borrow_mut().insert((icon, scale), img.clone());
        img
    }

    fn load_icon(&self, icon: CursorIcon, scale: i32) -> Option<CursorImage> {
        let theme = self.theme.as_ref()?;
        let path = std::iter::once(icon.name())
            .chain(icon.alt_names().iter().copied())
            .chain((icon == CursorIcon::Default).then_some("left_ptr"))
            .find_map(|n| theme.load_icon(n))?;
        let bytes = std::fs::read(path).ok()?;
        let images = xcursor::parser::parse_xcursor(&bytes)?;
        let want = self.size * scale as u32;
        // The nearest size; ties go to the larger one, which scales down better.
        let best = images.iter().min_by_key(|i| (i.size as i64 - want as i64).abs() * 2 - (i.size >= want) as i64)?;
        let nominal = best.size.max(1) as f64;
        // Its buffer scale is how many pixels per logical one it carries.
        let buf_scale = ((nominal / self.size as f64).round() as i32).max(1);
        let buffer = MemoryRenderBuffer::from_slice(
            &best.pixels_rgba,
            Fourcc::Argb8888,
            (best.width as i32, best.height as i32),
            buf_scale,
            Transform::Normal,
            None,
        );
        Some(CursorImage {
            buffer,
            hotspot: ((best.xhot as i32) / buf_scale, (best.yhot as i32) / buf_scale).into(),
        })
    }
}

/// A plain arrow in the bar's colours, for systems without a cursor theme.
fn arrow(size: i32, scale: i32) -> CursorImage {
    let s = size as f32 / 24.0;
    let mut c = Canvas::new(size as f32, size as f32, scale as f32);
    let pts = |k: f32| -> Vec<(f32, f32)> {
        [(1.0, 1.0), (1.0, 18.0), (5.5, 14.0), (8.5, 21.0), (11.5, 19.5), (8.5, 13.0), (14.5, 13.0)]
            .iter()
            .map(|(x, y)| (x * s + k, y * s + k))
            .collect()
    };
    let outline: Vec<(f32, f32)> = {
        // A slightly larger dark shape behind the light one gives the edge.
        let p = pts(0.0);
        let (cx, cy) = (6.0 * s, 12.0 * s);
        p.iter().map(|(x, y)| (cx + (x - cx) * 1.14, cy + (y - cy) * 1.1)).collect()
    };
    c.fill_polygon(&outline, Rgba::hex(0x120f40));
    c.fill_polygon(&pts(0.0), Rgba::hex(0xf6f6ff));
    let buffer = MemoryRenderBuffer::from_slice(&c.px, Fourcc::Argb8888, (c.w, c.h), scale, Transform::Normal, None);
    CursorImage {
        buffer,
        hotspot: ((1.0 * s) as i32, (1.0 * s) as i32).into(),
    }
}

//! Text: the four faces the design uses, found through fontconfig once at
//! start, rasterized with fontdue and cached per glyph.

use std::{cell::RefCell, collections::HashMap, process::Command};

use fontdue::{Font, FontSettings, Metrics};
use tracing::{info, warn};

use super::canvas::Canvas;
use crate::config::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    /// Interface text.
    Sans,
    /// Large, thin headings (the tiles theme).
    Light,
    /// Titles, the query and the clock: the same family, heavier.
    Medium,
    /// Calculator results and commands.
    Mono,
}

const FACES: [(Face, &[&str]); 4] = [
    (Face::Sans, &["Inter", "Noto Sans", "DejaVu Sans", "sans-serif"]),
    (Face::Light, &["Inter:light", "Noto Sans:light", "sans-serif:light"]),
    (Face::Medium, &["Inter:semibold", "Noto Sans:semibold", "DejaVu Sans:bold", "sans-serif:semibold"]),
    (Face::Mono, &["JetBrains Mono", "Cascadia Code", "DejaVu Sans Mono", "monospace"]),
];

type GlyphKey = (Face, char, u32);

pub struct Fonts {
    faces: HashMap<Face, Font>,
    cache: RefCell<HashMap<GlyphKey, (Metrics, Vec<u8>)>>,
}

fn fc_match(pattern: &str) -> Option<String> {
    let out = Command::new("fc-match").args(["-f", "%{file}", pattern]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    (!path.is_empty()).then_some(path)
}

fn load(path: &str) -> Option<Font> {
    let bytes = std::fs::read(path).ok()?;
    Font::from_bytes(bytes, FontSettings::default()).ok()
}

impl Fonts {
    pub fn load_system() -> Self {
        let mut faces = HashMap::new();
        let mut loaded: HashMap<String, Font> = HashMap::new();
        for (face, patterns) in FACES {
            let found = patterns.iter().find_map(|p| fc_match(p)).or_else(|| fallback_file(face));
            match found {
                Some(path) => {
                    let font = match loaded.get(&path) {
                        Some(f) => Some(f.clone()),
                        None => load(&path),
                    };
                    if let Some(f) = font {
                        info!(?face, path, "font");
                        loaded.insert(path, f.clone());
                        faces.insert(face, f);
                    } else {
                        warn!(?face, path, "could not read font");
                    }
                }
                None => warn!(?face, "no font found; text in this face is skipped"),
            }
        }
        // A missing face borrows the sans one, so text never disappears entirely.
        if let Some(sans) = faces.get(&Face::Sans).cloned() {
            for (face, _) in FACES {
                faces.entry(face).or_insert_with(|| sans.clone());
            }
        }
        Self {
            faces,
            cache: RefCell::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            faces: HashMap::new(),
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// Width in logical pixels of `text` at `size`, with `tracking` between letters.
    pub fn measure(&self, face: Face, size: f32, tracking: f32, text: &str) -> f32 {
        let Some(font) = self.faces.get(&face) else {
            return text.chars().count() as f32 * size * 0.55;
        };
        let mut w = 0.0;
        let mut prev = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                w += font.horizontal_kern(p, ch, size).unwrap_or(0.0);
            }
            w += font.metrics(ch, size).advance_width + tracking;
            prev = Some(ch);
        }
        (w - if text.is_empty() { 0.0 } else { tracking }).max(0.0)
    }

    /// Shortens `text` with an ellipsis so it fits in `max` logical pixels.
    pub fn ellipsize(&self, face: Face, size: f32, tracking: f32, text: &str, max: f32) -> String {
        if self.measure(face, size, tracking, text) <= max {
            return text.to_owned();
        }
        let mut chars: Vec<char> = text.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let s: String = chars.iter().collect::<String>().trim_end().to_owned() + "…";
            if self.measure(face, size, tracking, &s) <= max {
                return s;
            }
        }
        String::new()
    }

    /// Draws `text` with its baseline at `y`. Returns the logical width drawn.
    pub fn draw(&self, c: &mut Canvas, face: Face, size: f32, tracking: f32, x: f32, y: f32, text: &str, color: Rgba) -> f32 {
        let Some(font) = self.faces.get(&face) else { return 0.0 };
        let s = c.scale;
        let px_size = size * s;
        let key_size = (px_size * 4.0).round() as u32;
        let mut pen = x * s;
        let base = (y * s).round();
        let mut prev = None;
        let mut cache = self.cache.borrow_mut();
        for ch in text.chars() {
            if let Some(p) = prev {
                pen += font.horizontal_kern(p, ch, px_size).unwrap_or(0.0);
            }
            let (m, bitmap) = cache
                .entry((face, ch, key_size))
                .or_insert_with(|| font.rasterize(ch, px_size));
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (base - m.height as f32 - m.ymin as f32) as i32;
            c.mask(gx, gy, m.width, m.height, bitmap, color);
            pen += m.advance_width + tracking * s;
            prev = Some(ch);
        }
        if cache.len() > 4096 {
            cache.clear();
        }
        pen / s - x
    }

    /// Ascent of capitals, for vertical centring.
    pub fn cap_height(&self, face: Face, size: f32) -> f32 {
        match self.faces.get(&face) {
            Some(f) => {
                let m = f.metrics('H', size);
                m.height as f32 + m.ymin as f32
            }
            None => size * 0.7,
        }
    }
}

fn fallback_file(face: Face) -> Option<String> {
    let candidates: &[&str] = match face {
        Face::Sans | Face::Light => &[
            "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ],
        Face::Medium => &[
            "/usr/share/fonts/opentype/inter/Inter-SemiBold.otf",
            "/usr/share/fonts/truetype/noto/NotoSans-SemiBold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ],
        Face::Mono => &[
            "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ],
    };
    candidates.iter().find(|p| std::path::Path::new(p).exists()).map(|s| s.to_string())
}

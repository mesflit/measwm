//! App icons from the icon theme (freedesktop layout), PNG or SVG, drawn at
//! the size the menu needs and cached.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use resvg::{tiny_skia, usvg};

/// Premultiplied BGRA, the canvas' own order.
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
}

/// A drawn icon, or the knowledge that there is none.
type Cached = Option<Rc<Image>>;

#[derive(Clone)]
struct Found {
    path: PathBuf,
    /// Lower is better.
    rank: (usize, u32),
}

pub struct Icons {
    theme: String,
    index: RefCell<Option<HashMap<String, Found>>>,
    cache: RefCell<HashMap<(String, u32), Cached>>,
}

/// Raster icons are picked nearest this size, larger first.
const WANT: u32 = 96;

fn icon_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(h) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(&h).join(".icons"));
    }
    match std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(p) => dirs.push(p.join("icons")),
        None => {
            if let Some(h) = std::env::var_os("HOME") {
                dirs.push(PathBuf::from(h).join(".local/share/icons"));
            }
        }
    }
    let sys = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(sys.split(':').filter(|s| s.starts_with('/')).map(|s| PathBuf::from(s).join("icons")));
    dirs
}

/// The theme GTK uses, when nothing names one.
fn gtk_theme() -> Option<String> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    for f in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
        let Ok(text) = std::fs::read_to_string(config.join(f)) else { continue };
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "gtk-icon-theme-name" && !v.trim().is_empty() {
                    return Some(v.trim().to_owned());
                }
            }
        }
    }
    None
}

struct Dir {
    name: String,
    size: u32,
    scalable: bool,
    scale: u32,
}

/// The directories an `index.theme` lists, and the themes it inherits.
fn parse_index(text: &str) -> (Vec<Dir>, Vec<String>) {
    let mut listed = Vec::new();
    let mut inherits = Vec::new();
    let mut dirs: HashMap<String, Dir> = HashMap::new();
    let mut section = String::new();
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.to_owned();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if section == "Icon Theme" {
            match k {
                "Directories" | "ScaledDirectories" => listed.extend(v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from)),
                "Inherits" => inherits.extend(v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from)),
                _ => {}
            }
            continue;
        }
        let d = dirs.entry(section.clone()).or_insert_with(|| Dir { name: section.clone(), size: 0, scalable: false, scale: 1 });
        match k {
            "Size" => d.size = v.parse().unwrap_or(0),
            "Type" => d.scalable = v == "Scalable",
            "Scale" => d.scale = v.parse().unwrap_or(1),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for name in listed {
        if let Some(d) = dirs.remove(&name) {
            out.push(d);
        }
    }
    (out, inherits)
}

impl Icons {
    pub fn new(theme: &str) -> Self {
        let theme = if theme.is_empty() { gtk_theme().unwrap_or_else(|| "Adwaita".into()) } else { theme.to_owned() };
        Self { theme, index: RefCell::new(None), cache: RefCell::new(HashMap::new()) }
    }

    /// Forget what was found: after the theme or the installed apps change.
    pub fn set_theme(&mut self, theme: &str) {
        *self = Self::new(theme);
    }

    pub fn clear(&self) {
        *self.index.borrow_mut() = None;
        self.cache.borrow_mut().clear();
    }

    /// Every icon file of the theme and those it inherits, best first.
    fn build_index(&self) -> HashMap<String, Found> {
        let bases = icon_dirs();
        let mut themes = vec![self.theme.clone()];
        let mut map: HashMap<String, Found> = HashMap::new();
        let mut i = 0;
        while i < themes.len() && i < 8 {
            let theme = themes[i].clone();
            for base in &bases {
                let root = base.join(&theme);
                let Ok(text) = std::fs::read_to_string(root.join("index.theme")) else { continue };
                let (dirs, inherits) = parse_index(&text);
                for t in inherits {
                    if !themes.contains(&t) {
                        themes.push(t);
                    }
                }
                for d in dirs {
                    // Only app-like contexts; the rest are many and never asked for.
                    let lower = d.name.to_ascii_lowercase();
                    if !(lower.contains("app") || lower.contains("categor")) {
                        continue;
                    }
                    let Ok(rd) = std::fs::read_dir(root.join(&d.name)) else { continue };
                    let fit = if d.scalable { 0 } else {
                        let px = d.size * d.scale.max(1);
                        if px >= WANT { px - WANT } else { 1000 + WANT - px }
                    };
                    for e in rd.flatten() {
                        let p = e.path();
                        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                        if ext != "png" && ext != "svg" {
                            continue;
                        }
                        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
                        let rank = (i, fit);
                        match map.get(stem) {
                            Some(f) if f.rank <= rank => {}
                            _ => {
                                map.insert(stem.to_owned(), Found { path: p.clone(), rank });
                            }
                        }
                    }
                }
            }
            if i == themes.len() - 1 && !themes.iter().any(|t| t == "hicolor") {
                themes.push("hicolor".into());
            }
            i += 1;
        }
        map
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Path::new(name).exists().then(|| PathBuf::from(name));
        }
        let mut index = self.index.borrow_mut();
        let index = index.get_or_insert_with(|| self.build_index());
        let name = name.strip_suffix(".png").or_else(|| name.strip_suffix(".svg")).unwrap_or(name);
        if let Some(f) = index.get(name) {
            return Some(f.path.clone());
        }
        ["png", "svg"]
            .iter()
            .map(|ext| PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}")))
            .find(|p| p.exists())
    }

    /// The icon called `name`, `px` pixels square.
    pub fn get(&self, name: &str, px: u32) -> Option<Rc<Image>> {
        if name.is_empty() || px == 0 {
            return None;
        }
        let key = (name.to_owned(), px);
        if let Some(v) = self.cache.borrow().get(&key) {
            return v.clone();
        }
        let img = self.find(name).and_then(|p| render(&p, px)).map(Rc::new);
        let mut cache = self.cache.borrow_mut();
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(key, img.clone());
        img
    }
}

fn render(path: &Path, px: u32) -> Option<Image> {
    let data = std::fs::read(path).ok()?;
    let mut out = tiny_skia::Pixmap::new(px, px)?;
    if path.extension().is_some_and(|e| e == "svg") {
        let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).ok()?;
        let size = tree.size();
        let s = px as f32 / size.width().max(size.height());
        let dx = (px as f32 - size.width() * s) / 2.0;
        let dy = (px as f32 - size.height() * s) / 2.0;
        resvg::render(&tree, tiny_skia::Transform::from_row(s, 0.0, 0.0, s, dx, dy), &mut out.as_mut());
    } else {
        let src = tiny_skia::Pixmap::decode_png(&data).ok()?;
        let s = px as f32 / src.width().max(src.height()) as f32;
        let dx = (px as f32 - src.width() as f32 * s) / 2.0;
        let dy = (px as f32 - src.height() as f32 * s) / 2.0;
        let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
        out.draw_pixmap(0, 0, src.as_ref(), &paint, tiny_skia::Transform::from_row(s, 0.0, 0.0, s, dx, dy), None);
    }
    let mut bgra = out.take();
    for p in bgra.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(Image { w: px as i32, h: px as i32, px: bgra })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_theme() {
        let text = "[Icon Theme]\nName=X\nInherits=hicolor\nDirectories=48x48/apps,scalable/apps\n\n[48x48/apps]\nSize=48\nType=Fixed\n\n[scalable/apps]\nSize=128\nType=Scalable\n";
        let (dirs, inherits) = parse_index(text);
        assert_eq!(inherits, ["hicolor"]);
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs[0].size, 48);
        assert!(dirs[1].scalable);
    }

    #[test]
    fn svg_renders() {
        let dir = std::env::temp_dir().join(format!("measwm-icon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.svg");
        std::fs::write(&p, r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#ff0000"/></svg>"##).unwrap();
        let img = render(&p, 32).unwrap();
        assert_eq!(img.w, 32);
        // Red in BGRA.
        assert_eq!(&img.px[0..4], &[0, 0, 255, 255]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

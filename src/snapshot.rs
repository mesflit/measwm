//! `measwm --snapshot DIR`: draws the bar, the app menu and the sky into PNG
//! files without a display. Used for the README pictures and to check the
//! drawing code by eye.

use std::{io::Write, path::Path};

use crate::{
    apps::{App, Counts},
    config::{Rgba, ThemeName},
    menu::{Menu, WindowInfo},
    ui::{bar, canvas::Canvas, launcher, sky, icons::Icons, text::Fonts, theme::Theme},
};

pub fn run(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let fonts = Fonts::load_system();
    let icons = Icons::new("");
    let apps = sample_apps();
    let windows = vec![WindowInfo { id: 1, title: "Firefox · docs".into(), app_id: "firefox".into(), workspace: 1 }];
    for name in [ThemeName::Horizon, ThemeName::Tiles] {
        let theme = Theme::new(name, Rgba::hex(0x3b2cff));
        for (suffix, query) in [("desktop", None), ("menu", Some("")), ("search", Some("fi"))] {
            let (w, h, scale) = (1440.0, 900.0, 1.0);
            let mut screen = if theme.horizon() {
                sky::draw(&theme, w as i32, h as i32)
            } else {
                let mut c = Canvas::new(w, h, scale);
                c.fill_rect(0.0, 0.0, w, h, Rgba::hex(0x07061c));
                c
            };
            // Stand-ins for windows: a strip of three columns.
            let gaps = 12.0;
            let area_h = h - theme.bar_reserve() as f32;
            for (i, (x, cw)) in [(gaps, 540.0), (gaps * 2.0 + 540.0, 760.0), (gaps * 3.0 + 1300.0, 420.0)].iter().enumerate() {
                let r = theme.radius.min(14.0);
                screen.fill_round_rect(*x, gaps, *cw, area_h - 2.0 * gaps, r, Rgba::hex(0x0a0926).with_alpha(0.92));
                let edge = if i == 1 { theme.border_active } else { theme.border_inactive };
                screen.stroke_round_rect(*x - 2.0, gaps - 2.0, cw + 4.0, area_h - 2.0 * gaps + 4.0, r + 2.0, 2.0, edge);
            }
            let mut menu = Menu::default();
            if let Some(q) = query {
                menu.open();
                menu.query = q.into();
                let limit = if theme.horizon() { 32 } else { 48 };
                menu.update(&apps, &windows, &Counts::default(), limit);
            }
            let model = bar::BarModel {
                workspaces: vec![(false, 1), (true, 3), (false, 1), (false, 0), (false, 0)],
                title: "vulkan.rs".into(),
                subtitle: "Helix · 3 windows".into(),
                status: vec!["CPU 3%".into(), "Battery 82%".into()],
                clock: "14:32".into(),
                date: "Fri 4 Dec".into(),
                launcher_open: menu.open,
                notice: None,
                max_width: (w - 40.0) as i32,
                tray: vec!["nm-applet".into(), "steam".into(), "discord".into()],
            };
            let t0 = std::time::Instant::now();
            let b = bar::draw(&model, &theme, &fonts, &icons, scale);
            let bar_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let bx = ((w - b.width) / 2.0).round();
            let by = h - theme.bar_margin - b.height;
            if theme.horizon() {
                let mut line = Canvas::new(w, 1.0, scale);
                for x in 0..line.w {
                    let t = x as f32 / line.w as f32;
                    let a = 0.45 * (1.0 - ((t - 0.5).abs() * 2.0).powf(2.5)).max(0.0);
                    line.blend_px(x, 0, Rgba::hex(0xb9b4ff).with_alpha(a).premultiplied(), 1.0);
                }
                screen.draw_canvas(&line, 0, (by + b.height / 2.0) as i32);
            }
            let mut menu_ms = 0.0;
            if menu.open {
                if theme.horizon() {
                    let mut dim = Canvas::new(w, h, scale);
                    dim.fill_rect(0.0, 0.0, w, h, Rgba::hex(0x000000).with_alpha(0.35));
                    screen.draw_canvas(&dim, 0, 0);
                } else {
                    let mut back = Canvas::new(w, h, scale);
                    back.fill_rect(0.0, 0.0, w, h, theme.panel_bg);
                    screen.draw_canvas(&back, 0, 0);
                }
                let lm = launcher::LauncherModel {
                    menu: &menu,
                    clock: "14:32",
                    date: "Friday 4 December",
                    status: &["CPU 3%".into(), "Battery 82%".into()],
                    cpu_history: &[18, 32, 12, 54, 22, 9, 40, 14, 6, 11],
                    user: "mesale",
                    workspace: 1,
                    windows: 3,
                };
                let _warm = launcher::draw(&lm, &theme, &fonts, &icons, scale, w, h, by);
                let t0 = std::time::Instant::now();
                let l = launcher::draw(&lm, &theme, &fonts, &icons, scale, w, h, by);
                menu_ms = t0.elapsed().as_secs_f64() * 1000.0;
                screen.draw_canvas(&l.canvas, l.x as i32, l.y as i32);
            }
            screen.draw_canvas(&b.canvas, bx as i32, by as i32);
            if query.is_none() {
                let o = crate::media::Osd { kind: crate::media::OsdKind::Volume, level: 45, muted: false };
                let c = crate::ui::osd::draw(&o, &theme, &fonts, scale);
                let ox = ((w - crate::ui::osd::W) / 2.0).round();
                screen.draw_canvas(&c, ox as i32, (by - 14.0 - crate::ui::osd::H) as i32);
            }
            let name = format!("{}-{suffix}.png", if theme.horizon() { "horizon" } else { "tiles" });
            write_png(&dir.join(&name), screen.w as u32, screen.h as u32, &screen.to_rgba())?;
            println!("{name}: bar {bar_ms:.2} ms, menu {menu_ms:.2} ms");
        }
    }
    Ok(())
}

fn sample_apps() -> Vec<App> {
    let a = |id: &str, name: &str, generic: &str| App {
        id: id.into(),
        name: name.into(),
        generic: generic.into(),
        comment: String::new(),
        keywords: vec![],
        exec: vec![id.into()],
        terminal: false,
        path: None,
        icon: id.into(),
    };
    let mut v = vec![
        a("firefox", "Firefox", "Web Browser"),
        a("files", "Files", "File Manager"),
        a("foot", "Foot", "Terminal"),
        a("helix", "Helix", "Text Editor"),
        a("mesale-center", "Mesale Center", "Settings"),
        a("mesale-play", "Mesale Play", "Game Library"),
        a("steam", "Steam", "Games"),
        a("gimp", "GIMP", "Image Editor"),
        a("blender", "Blender", "3D Creation"),
        a("thunderbird", "Thunderbird", "Mail"),
        a("vlc", "VLC", "Media Player"),
        a("calculator", "Calculator", "Calculator"),
        a("obs", "OBS Studio", "Screen Recorder"),
        a("libreoffice-writer", "LibreOffice Writer", "Word Processor"),
        a("discord", "Discord", "Chat"),
        a("spotify", "Spotify", "Music"),
    ];
    v.sort_by(|x, y| x.name.to_lowercase().cmp(&y.name.to_lowercase()));
    v
}

/// A minimal PNG encoder: RGBA8, zlib "stored" blocks, no compression.
pub fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity(((w * 4 + 1) * h) as usize);
    for row in rgba.chunks_exact((w * 4) as usize) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        let len = c.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    std::fs::File::create(path)?.write_all(&out)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &byte in &out[start..] {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

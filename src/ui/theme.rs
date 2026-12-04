//! Colours and sizes for the two looks.

use crate::config::{Rgba, ThemeName};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub name: ThemeName,
    pub accent: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub soft: Rgba,
    pub dim: Rgba,
    pub peach: Rgba,
    pub sky_top: Rgba,
    pub sky_mid: Rgba,
    pub sky_glow: Rgba,
    pub bar_bg: Rgba,
    pub panel_bg: Rgba,
    pub edge: Rgba,
    pub row_selected: Rgba,
    pub border_active: Rgba,
    pub border_inactive: Rgba,
    pub bar_height: f32,
    pub bar_margin: f32,
    pub radius: f32,
}

impl Theme {
    pub fn new(name: ThemeName, accent: Rgba) -> Self {
        let base = Theme {
            name,
            accent,
            fg: Rgba::hex(0xf6f6ff),
            muted: Rgba::hex(0x9da2d6),
            soft: Rgba::hex(0xc8c4ff),
            dim: Rgba::hex(0x7c80b8),
            peach: Rgba::hex(0xffd2a0),
            sky_top: Rgba::hex(0x05041a),
            sky_mid: Rgba::hex(0x120c6e),
            sky_glow: Rgba::hex(0x2b1dd6),
            // Without blur behind it the glass needs more body to stay readable.
            bar_bg: Rgba::hex(0x120f40).with_alpha(0.82),
            panel_bg: Rgba::hex(0x120f40).with_alpha(0.90),
            edge: Rgba::hex(0xffffff).with_alpha(0.12),
            row_selected: Rgba::hex(0xffffff).with_alpha(0.08),
            border_active: lighten(accent, 0.25),
            border_inactive: Rgba::hex(0xffffff).with_alpha(0.06),
            bar_height: 48.0,
            bar_margin: 22.0,
            radius: 14.0,
        };
        match name {
            ThemeName::Horizon => base,
            ThemeName::Tiles => Theme {
                bar_bg: Rgba::hex(0x0f0d33),
                panel_bg: Rgba::hex(0x07061c).with_alpha(0.97),
                edge: Rgba::hex(0xffffff).with_alpha(0.12),
                row_selected: Rgba::hex(0x2a2260),
                border_active: Rgba::hex(0xffd2a0),
                border_inactive: Rgba::hex(0xffffff).with_alpha(0.0),
                radius: 0.0,
                ..base
            },
        }
    }

    pub fn horizon(&self) -> bool {
        self.name == ThemeName::Horizon
    }

    /// Space at the bottom of each output that windows leave free for the bar.
    pub fn bar_reserve(&self) -> i32 {
        (self.bar_height + self.bar_margin * 2.0 - 12.0).round() as i32
    }

    /// Tile colours of the tiles theme; text on all of them is white.
    pub fn tile(&self, seed: u32) -> Rgba {
        const T: [u32; 5] = [0x1d1580, 0x2a2260, 0x4a3a78, 0x7d4f78, 0x23306e];
        if seed % 6 == 0 {
            return self.accent;
        }
        Rgba::hex(T[(seed as usize / 7) % T.len()])
    }

    pub fn clear_color(&self) -> [f32; 4] {
        match self.name {
            ThemeName::Horizon => [self.sky_top.r, self.sky_top.g, self.sky_top.b, 1.0],
            ThemeName::Tiles => {
                let c = Rgba::hex(0x07061c);
                [c.r, c.g, c.b, 1.0]
            }
        }
    }
}

pub fn lighten(c: Rgba, t: f32) -> Rgba {
    Rgba {
        r: c.r + (1.0 - c.r) * t,
        g: c.g + (1.0 - c.g) * t,
        b: c.b + (1.0 - c.b) * t,
        a: c.a,
    }
}

pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

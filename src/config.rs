//! Configuration: parsed from `config.kdl`, with every value defaulted.

use std::path::{Path, PathBuf};

use crate::kdl::{self, Node, Value};

pub const DEFAULT_CONFIG: &str = include_str!("../resources/default-config.kdl");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeName {
    Horizon,
    Tiles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CenterFocus {
    Never,
    Always,
    OnOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn hex(v: u32) -> Self {
        Self {
            r: ((v >> 16) & 0xff) as f32 / 255.0,
            g: ((v >> 8) & 0xff) as f32 / 255.0,
            b: (v & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let h = s.strip_prefix('#')?;
        let v = u32::from_str_radix(h, 16).ok()?;
        match h.len() {
            6 => Some(Self::hex(v)),
            8 => Some(Self::hex(v >> 8).with_alpha((v & 0xff) as f32 / 255.0)),
            _ => None,
        }
    }

    /// 0xRRGGBBAA, for use as a key.
    pub fn to_u32(self) -> u32 {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        c(self.r) << 24 | c(self.g) << 16 | c(self.b) << 8 | c(self.a)
    }

    pub fn premultiplied(self) -> [f32; 4] {
        [self.r * self.a, self.g * self.a, self.b * self.a, self.a]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub gaps: i32,
    pub column_widths: Vec<f64>,
    pub default_column_width: f64,
    pub center_focused_column: CenterFocus,
    pub border_width: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Animations {
    pub enabled: bool,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub enabled: bool,
    pub clock: String,
    pub date: String,
    pub status_interval_ms: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Launcher {
    pub max_results: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Keyboard {
    pub layout: String,
    pub variant: String,
    pub options: String,
    pub model: String,
    pub repeat_delay: i32,
    pub repeat_rate: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Touchpad {
    pub tap: bool,
    pub natural_scroll: bool,
    pub disable_while_typing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mouse {
    pub flat_accel: bool,
    pub accel_speed: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub keyboard: Keyboard,
    pub touchpad: Touchpad,
    pub mouse: Mouse,
    pub focus_follows_mouse: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OutputConfig {
    pub name: String,
    pub off: bool,
    pub scale: Option<f64>,
    pub mode: Option<(i32, i32, Option<f64>)>,
    pub position: Option<(i32, i32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Spawn(Vec<String>),
    SpawnSh(String),
    SpawnTerminal,
    Launcher,
    CloseWindow,
    Quit,
    ReloadConfig,
    SwitchTheme,
    FocusColumnLeft,
    FocusColumnRight,
    FocusWindowUp,
    FocusWindowDown,
    MoveColumnLeft,
    MoveColumnRight,
    MoveWindowUp,
    MoveWindowDown,
    ConsumeIntoColumn,
    ExpelFromColumn,
    CycleColumnWidth,
    MaximizeColumn,
    CenterColumn,
    Fullscreen,
    ToggleFloating,
    Workspace(usize),
    MoveToWorkspace(usize),
    WorkspaceUp,
    WorkspaceDown,
    FocusMonitorNext,
    MoveToMonitorNext,
    Media(crate::media::Media),
    Power(Power),
}

/// Leaving the session or the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Lock,
    Logout,
    Suspend,
    Reboot,
    PowerOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Mods {
    pub logo: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub mods: Mods,
    /// Lower-case keysym name, e.g. "return", "q", "xf86audiomute".
    pub key: String,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub theme: ThemeName,
    pub accent: Rgba,
    pub terminals: Vec<String>,
    pub layout: Layout,
    pub animations: Animations,
    pub bar: Bar,
    pub launcher: Launcher,
    pub input: Input,
    pub outputs: Vec<OutputConfig>,
    pub xwayland: bool,
    /// The desktop behind the menu is blurred.
    pub blur: bool,
    /// Icon theme for the menu; empty follows GTK's.
    pub icon_theme: String,
    pub spawn_at_startup: Vec<Vec<String>>,
    pub environment: Vec<(String, String)>,
    pub binds: Vec<Bind>,
    /// Files `include` read, or tried to: a change to any reloads.
    pub includes: Vec<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self::parse(DEFAULT_CONFIG).expect("the built-in configuration parses")
    }
}

impl Config {
    fn base() -> Self {
        Config {
            theme: ThemeName::Horizon,
            accent: Rgba::hex(0x3b2cff),
            terminals: vec!["foot".into(), "xterm".into()],
            layout: Layout {
                gaps: 12,
                column_widths: vec![1.0 / 3.0, 0.5, 2.0 / 3.0, 1.0],
                default_column_width: 0.5,
                center_focused_column: CenterFocus::Never,
                border_width: 2,
            },
            animations: Animations {
                enabled: true,
                duration_ms: 180,
            },
            bar: Bar {
                enabled: true,
                clock: "%H:%M".into(),
                date: "%a %d %b".into(),
                status_interval_ms: 2000,
            },
            launcher: Launcher { max_results: 7 },
            input: Input {
                keyboard: Keyboard {
                    repeat_delay: 300,
                    repeat_rate: 30,
                    ..Default::default()
                },
                touchpad: Touchpad {
                    tap: true,
                    natural_scroll: true,
                    disable_while_typing: true,
                },
                mouse: Mouse {
                    flat_accel: true,
                    accel_speed: 0.0,
                },
                focus_follows_mouse: false,
            },
            outputs: Vec::new(),
            xwayland: true,
            blur: true,
            icon_theme: String::new(),
            spawn_at_startup: Vec::new(),
            environment: Vec::new(),
            binds: Vec::new(),
            includes: Vec::new(),
        }
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("MEASWM_CONFIG") {
            return PathBuf::from(p);
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/etc/xdg"));
        base.join("measwm/config.kdl")
    }

    /// Loads the user's file, or the built-in default when there is none.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                for system in ["/etc/measwm/config.kdl", "/usr/share/measwm/config.kdl"] {
                    if let Ok(text) = std::fs::read_to_string(system) {
                        return Self::parse(&text).map_err(|e| format!("{system}: {e}"));
                    }
                }
                Ok(Self::default())
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let nodes = kdl::parse(text).map_err(|e| e.to_string())?;
        let mut c = Self::base();
        c.apply_all(&nodes, 0)?;
        if c.binds.is_empty() && !nodes.iter().any(|n| n.name == "binds") {
            c.binds = Self::parse(DEFAULT_CONFIG)?.binds;
        }
        Ok(c)
    }

    fn apply_all(&mut self, nodes: &[Node], depth: u32) -> Result<(), String> {
        for n in nodes {
            if n.name == "include" {
                self.include(n, depth).map_err(|e| format!("line {}: {e}", n.line))?;
            } else {
                self.apply(n).map_err(|e| format!("line {}: {e}", n.line))?;
            }
        }
        Ok(())
    }

    /// `include "~/.config/mesale/measwm.kdl"`: the file's settings apply on
    /// top of what came before. A file that does not exist is skipped, so
    /// settings apps can write theirs only when something was changed.
    fn include(&mut self, n: &Node, depth: u32) -> Result<(), String> {
        if depth >= 4 {
            return Err("include nests too deep".into());
        }
        let raw = str_arg(n)?;
        let path = match raw.strip_prefix("~/") {
            Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
            None => PathBuf::from(raw),
        };
        self.includes.push(path.clone());
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let nodes = kdl::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        self.apply_all(&nodes, depth + 1).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Modification times of the configuration and what it includes.
    pub fn stamp(path: &Path, includes: &[PathBuf]) -> Vec<Option<std::time::SystemTime>> {
        std::iter::once(path)
            .chain(includes.iter().map(PathBuf::as_path))
            .map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            .collect()
    }

    fn apply(&mut self, n: &Node) -> Result<(), String> {
        match n.name.as_str() {
            "theme" => {
                self.theme = match str_arg(n)? {
                    "horizon" => ThemeName::Horizon,
                    "tiles" => ThemeName::Tiles,
                    other => return Err(format!("unknown theme {other:?}; use \"horizon\" or \"tiles\"")),
                }
            }
            "accent" => self.accent = color_arg(n)?,
            "terminal" => {
                self.terminals = strings(n)?;
                if self.terminals.is_empty() {
                    return Err("terminal needs at least one program".into());
                }
            }
            "layout" => {
                for c in &n.children {
                    let l = &mut self.layout;
                    match c.name.as_str() {
                        "gaps" => l.gaps = int_arg(c, 0, 200)? as i32,
                        "column-widths" => {
                            let mut v = Vec::new();
                            for a in &c.args {
                                let f = a.as_f64().ok_or_else(|| at(c, "column-widths takes numbers"))?;
                                if !(0.05..=1.0).contains(&f) {
                                    return Err(at(c, "column widths are between 0.05 and 1.0"));
                                }
                                v.push(f);
                            }
                            if v.is_empty() {
                                return Err(at(c, "column-widths needs at least one width"));
                            }
                            l.column_widths = v;
                        }
                        "default-column-width" => {
                            let f = float_arg(c)?;
                            if !(0.05..=1.0).contains(&f) {
                                return Err(at(c, "the width is between 0.05 and 1.0"));
                            }
                            l.default_column_width = f;
                        }
                        "center-focused-column" => {
                            l.center_focused_column = match str_arg(c)? {
                                "never" => CenterFocus::Never,
                                "always" => CenterFocus::Always,
                                "on-overflow" => CenterFocus::OnOverflow,
                                o => return Err(at(c, &format!("unknown value {o:?}"))),
                            }
                        }
                        "border" => {
                            if let Some(w) = c.prop("width") {
                                let w = w.as_i64().ok_or_else(|| at(c, "width is a whole number"))?;
                                l.border_width = w.clamp(0, 32) as i32;
                            }
                        }
                        other => return Err(unknown(c, other)),
                    }
                }
            }
            "animations" => {
                for c in &n.children {
                    match c.name.as_str() {
                        "enabled" => self.animations.enabled = bool_arg(c)?,
                        "duration-ms" => self.animations.duration_ms = int_arg(c, 0, 2000)? as u32,
                        other => return Err(unknown(c, other)),
                    }
                }
            }
            "bar" => {
                for c in &n.children {
                    match c.name.as_str() {
                        "enabled" => self.bar.enabled = bool_arg(c)?,
                        "clock" => self.bar.clock = str_arg(c)?.to_owned(),
                        "date" => self.bar.date = str_arg(c)?.to_owned(),
                        "status-interval-ms" => self.bar.status_interval_ms = int_arg(c, 250, 60_000)? as u32,
                        other => return Err(unknown(c, other)),
                    }
                }
            }
            "launcher" => {
                for c in &n.children {
                    match c.name.as_str() {
                        "max-results" => self.launcher.max_results = int_arg(c, 1, 20)? as usize,
                        other => return Err(unknown(c, other)),
                    }
                }
            }
            "input" => self.apply_input(n)?,
            "output" => {
                let mut o = OutputConfig {
                    name: str_arg(n)?.to_owned(),
                    ..Default::default()
                };
                for c in &n.children {
                    match c.name.as_str() {
                        "off" => o.off = c.arg(0).and_then(Value::as_bool).unwrap_or(true),
                        "scale" => {
                            let s = float_arg(c)?;
                            if !(0.5..=4.0).contains(&s) {
                                return Err(at(c, "scale is between 0.5 and 4"));
                            }
                            o.scale = Some(s);
                        }
                        "mode" => o.mode = Some(parse_mode(str_arg(c)?).ok_or_else(|| at(c, "mode looks like \"1920x1080@60\""))?),
                        "position" => {
                            let x = c.prop("x").and_then(Value::as_i64).ok_or_else(|| at(c, "position needs x="))?;
                            let y = c.prop("y").and_then(Value::as_i64).ok_or_else(|| at(c, "position needs y="))?;
                            o.position = Some((x as i32, y as i32));
                        }
                        other => return Err(unknown(c, other)),
                    }
                }
                self.outputs.retain(|e| e.name != o.name);
                self.outputs.push(o);
            }
            "xwayland" => self.xwayland = bool_arg(n)?,
            "blur" => self.blur = bool_arg(n)?,
            "icon-theme" => self.icon_theme = str_arg(n)?.to_owned(),
            "spawn-at-startup" => {
                let cmd = strings(n)?;
                if cmd.is_empty() {
                    return Err("spawn-at-startup needs a program".into());
                }
                self.spawn_at_startup.push(cmd);
            }
            "environment" => {
                for c in &n.children {
                    let value = match c.arg(0) {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Null) | None => String::new(),
                        Some(v) => value_to_string(v),
                    };
                    self.environment.push((c.name.clone(), value));
                }
            }
            "binds" => {
                self.binds.clear();
                for c in &n.children {
                    let (mods, key) = parse_key(&c.name).ok_or_else(|| at(c, &format!("cannot read the key {:?}", c.name)))?;
                    let a = c.children.first().ok_or_else(|| at(c, "a bind needs an action, e.g. { launcher; }"))?;
                    let action = parse_action(a).map_err(|e| at(a, &e))?;
                    self.binds.retain(|b| !(b.mods == mods && b.key == key));
                    self.binds.push(Bind { mods, key, action });
                }
            }
            other => return Err(format!("unknown setting {other:?}")),
        }
        Ok(())
    }

    fn apply_input(&mut self, n: &Node) -> Result<(), String> {
        for c in &n.children {
            match c.name.as_str() {
                "keyboard" => {
                    for k in &c.children {
                        let kb = &mut self.input.keyboard;
                        match k.name.as_str() {
                            "layout" => kb.layout = str_arg(k)?.to_owned(),
                            "variant" => kb.variant = str_arg(k)?.to_owned(),
                            "options" => kb.options = str_arg(k)?.to_owned(),
                            "model" => kb.model = str_arg(k)?.to_owned(),
                            "repeat-delay" => kb.repeat_delay = int_arg(k, 50, 5000)? as i32,
                            "repeat-rate" => kb.repeat_rate = int_arg(k, 0, 200)? as i32,
                            other => return Err(unknown(k, other)),
                        }
                    }
                }
                "touchpad" => {
                    for k in &c.children {
                        let t = &mut self.input.touchpad;
                        match k.name.as_str() {
                            "tap" => t.tap = bool_arg(k)?,
                            "natural-scroll" => t.natural_scroll = bool_arg(k)?,
                            "disable-while-typing" => t.disable_while_typing = bool_arg(k)?,
                            other => return Err(unknown(k, other)),
                        }
                    }
                }
                "mouse" => {
                    for k in &c.children {
                        let m = &mut self.input.mouse;
                        match k.name.as_str() {
                            "accel-profile" => {
                                m.flat_accel = match str_arg(k)? {
                                    "flat" => true,
                                    "adaptive" => false,
                                    o => return Err(at(k, &format!("unknown profile {o:?}"))),
                                }
                            }
                            "accel-speed" => m.accel_speed = float_arg(k)?.clamp(-1.0, 1.0),
                            other => return Err(unknown(k, other)),
                        }
                    }
                }
                "focus-follows-mouse" => self.input.focus_follows_mouse = bool_arg(c)?,
                other => return Err(unknown(c, other)),
            }
        }
        Ok(())
    }

    pub fn output(&self, name: &str) -> Option<&OutputConfig> {
        self.outputs.iter().find(|o| o.name == name)
    }
}

fn at(n: &Node, msg: &str) -> String {
    format!("{} (line {})", msg, n.line)
}

fn unknown(n: &Node, name: &str) -> String {
    at(n, &format!("unknown setting {name:?}"))
}

fn str_arg(n: &Node) -> Result<&str, String> {
    n.arg(0).and_then(Value::as_str).ok_or_else(|| at(n, &format!("{} needs a text value", n.name)))
}

fn strings(n: &Node) -> Result<Vec<String>, String> {
    n.args
        .iter()
        .map(|a| a.as_str().map(str::to_owned).ok_or_else(|| at(n, "expected text in quotes")))
        .collect()
}

fn bool_arg(n: &Node) -> Result<bool, String> {
    match n.arg(0) {
        None => Ok(true),
        Some(v) => v.as_bool().ok_or_else(|| at(n, &format!("{} is #true or #false", n.name))),
    }
}

fn int_arg(n: &Node, min: i64, max: i64) -> Result<i64, String> {
    let v = n.arg(0).and_then(Value::as_i64).ok_or_else(|| at(n, &format!("{} needs a whole number", n.name)))?;
    if !(min..=max).contains(&v) {
        return Err(at(n, &format!("{} is between {min} and {max}", n.name)));
    }
    Ok(v)
}

fn float_arg(n: &Node) -> Result<f64, String> {
    n.arg(0).and_then(Value::as_f64).ok_or_else(|| at(n, &format!("{} needs a number", n.name)))
}

fn color_arg(n: &Node) -> Result<Rgba, String> {
    Rgba::parse(str_arg(n)?).ok_or_else(|| at(n, "colours look like \"#3b2cff\""))
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
    }
}

/// "2560x1440@165" or "1920x1080".
pub fn parse_mode(s: &str) -> Option<(i32, i32, Option<f64>)> {
    let (size, rate) = match s.split_once('@') {
        Some((a, b)) => (a, Some(b.trim_end_matches("Hz").parse::<f64>().ok()?)),
        None => (s, None),
    };
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?, rate))
}

/// "Super+Shift+Return" → (mods, "return").
pub fn parse_key(spec: &str) -> Option<(Mods, String)> {
    let mut mods = Mods::default();
    let parts: Vec<&str> = spec.split('+').collect();
    let (key, modifiers) = parts.split_last()?;
    for m in modifiers {
        match m.to_ascii_lowercase().as_str() {
            "super" | "mod4" | "logo" | "win" | "meta" => mods.logo = true,
            "shift" => mods.shift = true,
            "ctrl" | "control" => mods.ctrl = true,
            "alt" | "mod1" => mods.alt = true,
            _ => return None,
        }
    }
    if key.is_empty() {
        return None;
    }
    Some((mods, key.to_ascii_lowercase()))
}

fn parse_action(n: &Node) -> Result<Action, String> {
    let ws = |n: &Node| -> Result<usize, String> {
        let v = n.arg(0).and_then(Value::as_i64).ok_or("needs a workspace number")?;
        if !(1..=9).contains(&v) {
            return Err("workspaces are numbered 1 to 9".into());
        }
        Ok(v as usize - 1)
    };
    Ok(match n.name.as_str() {
        "spawn" => {
            let cmd = strings(n)?;
            if cmd.is_empty() {
                return Err("spawn needs a program".into());
            }
            Action::Spawn(cmd)
        }
        "spawn-sh" => Action::SpawnSh(str_arg(n)?.to_owned()),
        "spawn-terminal" => Action::SpawnTerminal,
        "launcher" => Action::Launcher,
        "close-window" => Action::CloseWindow,
        "quit" => Action::Quit,
        "reload-config" => Action::ReloadConfig,
        "switch-theme" => Action::SwitchTheme,
        "focus-column-left" => Action::FocusColumnLeft,
        "focus-column-right" => Action::FocusColumnRight,
        "focus-window-up" => Action::FocusWindowUp,
        "focus-window-down" => Action::FocusWindowDown,
        "move-column-left" => Action::MoveColumnLeft,
        "move-column-right" => Action::MoveColumnRight,
        "move-window-up" => Action::MoveWindowUp,
        "move-window-down" => Action::MoveWindowDown,
        "consume-into-column" => Action::ConsumeIntoColumn,
        "expel-from-column" => Action::ExpelFromColumn,
        "cycle-column-width" => Action::CycleColumnWidth,
        "maximize-column" => Action::MaximizeColumn,
        "center-column" => Action::CenterColumn,
        "fullscreen" => Action::Fullscreen,
        "toggle-floating" => Action::ToggleFloating,
        "workspace" => Action::Workspace(ws(n)?),
        "move-to-workspace" => Action::MoveToWorkspace(ws(n)?),
        "workspace-up" => Action::WorkspaceUp,
        "workspace-down" => Action::WorkspaceDown,
        "focus-monitor-next" => Action::FocusMonitorNext,
        "move-to-monitor-next" => Action::MoveToMonitorNext,
        "lock" => Action::Power(Power::Lock),
        "suspend" => Action::Power(Power::Suspend),
        "reboot" => Action::Power(Power::Reboot),
        "power-off" => Action::Power(Power::PowerOff),
        other => match crate::media::Media::parse(other, n.arg(0).and_then(Value::as_i64)) {
            Some(m) => Action::Media(m),
            None => return Err(format!("unknown action {other:?}")),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses_and_has_binds() {
        let c = Config::default();
        assert_eq!(c.theme, ThemeName::Horizon);
        assert!(c.binds.len() > 40);
        let launcher = c.binds.iter().find(|b| b.key == "space").unwrap();
        assert!(launcher.mods.logo && !launcher.mods.shift);
        assert_eq!(launcher.action, Action::Launcher);
        let ws = c.binds.iter().find(|b| b.key == "3" && b.mods.shift).unwrap();
        assert_eq!(ws.action, Action::MoveToWorkspace(2));
    }

    #[test]
    fn user_values_override_defaults() {
        let c = Config::parse(
            r##"
            theme "tiles"
            accent "#ff8800"
            layout { gaps 4; default-column-width 0.667; center-focused-column "always"; }
            output "eDP-1" { scale 1.5; mode "2560x1600@165"; position x=0 y=0; }
            output "HDMI-A-1" { off; }
            environment { QT_QPA_PLATFORM "wayland"; }
            "##,
        )
        .unwrap();
        assert_eq!(c.theme, ThemeName::Tiles);
        assert!((c.accent.r - 1.0).abs() < 1e-6);
        assert_eq!(c.layout.gaps, 4);
        assert_eq!(c.layout.center_focused_column, CenterFocus::Always);
        let o = c.output("eDP-1").unwrap();
        assert_eq!(o.scale, Some(1.5));
        assert_eq!(o.mode, Some((2560, 1600, Some(165.0))));
        assert!(c.output("HDMI-A-1").unwrap().off);
        assert_eq!(c.environment, vec![("QT_QPA_PLATFORM".into(), "wayland".into())]);
        // No binds section: the defaults stay.
        assert!(!c.binds.is_empty());
    }

    #[test]
    fn mistakes_are_reported_with_lines() {
        let e = Config::parse("theme \"neon\"").unwrap_err();
        assert!(e.contains("line 1") && e.contains("neon"), "{e}");
        let e = Config::parse("layout {\n gaps 999\n}").unwrap_err();
        assert!(e.contains("line 2"), "{e}");
        let e = Config::parse("binds { Hyper+X { quit; } }").unwrap_err();
        assert!(e.contains("Hyper+X"), "{e}");
        let e = Config::parse("binds { Super+X { fly; } }").unwrap_err();
        assert!(e.contains("fly"), "{e}");
    }

    #[test]
    fn include_overlays_and_may_be_missing() {
        let dir = std::env::temp_dir().join(format!("measwm-include-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("center.kdl");
        std::fs::write(&file, "theme \"tiles\"\nlayout { gaps 4; }\n").unwrap();
        let c = Config::parse(&format!("layout {{ gaps 20; }}\ninclude {:?}\n", file.display().to_string())).unwrap();
        assert_eq!(c.theme, ThemeName::Tiles);
        assert_eq!(c.layout.gaps, 4);
        assert_eq!(c.includes, vec![file.clone()]);
        let c = Config::parse("include \"/nonexistent/measwm.kdl\"").unwrap();
        assert_eq!(c.layout.gaps, 12);
        std::fs::write(&file, "layout { gaps \"wide\"; }").unwrap();
        assert!(Config::parse(&format!("include {:?}", file.display().to_string())).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_and_modes() {
        let (m, k) = parse_key("Super+Shift+Return").unwrap();
        assert!(m.logo && m.shift && !m.ctrl && !m.alt);
        assert_eq!(k, "return");
        assert_eq!(parse_key("Ctrl+Alt+Delete").unwrap().1, "delete");
        assert!(parse_key("Super+").is_none());
        assert_eq!(parse_mode("1920x1080"), Some((1920, 1080, None)));
        assert_eq!(parse_mode("1920x1080@59.94Hz"), Some((1920, 1080, Some(59.94))));
        assert_eq!(Rgba::parse("#3b2cff80").unwrap().a, 128.0 / 255.0);
    }
}

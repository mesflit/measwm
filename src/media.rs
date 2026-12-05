//! Volume, brightness and media keys, done by measwm itself so they work with
//! nothing set up: PipeWire through `wpctl` (or PulseAudio's `pactl`), the
//! backlight through sysfs or logind (no permissions needed), players through
//! `playerctl`. The work runs on a thread; the level comes back for the OSD.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

use smithay::reexports::calloop::channel::{self, Channel};
use tracing::warn;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Media {
    /// Percent up (positive) or down.
    Volume(i32),
    Mute,
    MicMute,
    Brightness(i32),
    KeyboardLight(i32),
    PlayPause,
    Next,
    Previous,
    Stop,
}

impl Media {
    pub fn parse(n: &str, arg: Option<i64>) -> Option<Self> {
        let step = arg.unwrap_or(5).clamp(-100, 100) as i32;
        Some(match n {
            "volume-up" => Media::Volume(step.abs()),
            "volume-down" => Media::Volume(-step.abs()),
            "volume-mute" => Media::Mute,
            "mic-mute" => Media::MicMute,
            "brightness-up" => Media::Brightness(step.abs()),
            "brightness-down" => Media::Brightness(-step.abs()),
            "keyboard-light-up" => Media::KeyboardLight(step.abs().max(1)),
            "keyboard-light-down" => Media::KeyboardLight(-step.abs().max(1)),
            "play-pause" => Media::PlayPause,
            "next-track" => Media::Next,
            "previous-track" => Media::Previous,
            "stop-media" => Media::Stop,
            _ => return None,
        })
    }

    /// Held down, these repeat.
    pub fn repeats(self) -> bool {
        matches!(self, Media::Volume(_) | Media::Brightness(_) | Media::KeyboardLight(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OsdKind {
    Volume,
    Microphone,
    Brightness,
    KeyboardLight,
}

/// What the on-screen display shows after a key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Osd {
    pub kind: OsdKind,
    /// 0 to 100.
    pub level: u32,
    pub muted: bool,
}

pub struct Worker {
    tx: mpsc::Sender<Media>,
}

impl Worker {
    /// The thread, and the channel its results arrive on.
    pub fn start() -> (Self, Channel<Osd>) {
        let (tx, rx) = mpsc::channel::<Media>();
        let (osd_tx, osd_rx) = channel::channel::<Osd>();
        std::thread::Builder::new()
            .name("media".into())
            .spawn(move || {
                while let Ok(mut m) = rx.recv() {
                    // Keys held down queue up faster than wpctl runs: sum them.
                    while let Ok(next) = rx.try_recv() {
                        m = match (m, next) {
                            (Media::Volume(a), Media::Volume(b)) => Media::Volume(a + b),
                            (Media::Brightness(a), Media::Brightness(b)) => Media::Brightness(a + b),
                            (_, n) => {
                                if let Some(o) = handle(m) {
                                    let _ = osd_tx.send(o);
                                }
                                n
                            }
                        };
                    }
                    if let Some(o) = handle(m) {
                        let _ = osd_tx.send(o);
                    }
                }
            })
            .expect("media thread");
        (Self { tx }, osd_rx)
    }

    pub fn send(&self, m: Media) {
        let _ = self.tx.send(m);
    }
}

fn in_path(p: &str) -> bool {
    crate::apps::in_path(p)
}

/// Runs a command and returns what it printed. measwm ignores SIGCHLD, so
/// children are reaped by the kernel: read to the end, never wait.
fn output(argv: &[&str]) -> Option<String> {
    let mut child = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut s = String::new();
    child.stdout.take()?.read_to_string(&mut s).ok()?;
    Some(s)
}

fn handle(m: Media) -> Option<Osd> {
    match m {
        Media::Volume(d) => volume(Some(d), false, false),
        Media::Mute => volume(None, true, false),
        Media::MicMute => volume(None, true, true),
        Media::Brightness(d) => brightness("backlight", d).map(|level| Osd { kind: OsdKind::Brightness, level, muted: false }),
        Media::KeyboardLight(d) => brightness("leds", d).map(|level| Osd { kind: OsdKind::KeyboardLight, level, muted: false }),
        Media::PlayPause => player("play-pause"),
        Media::Next => player("next"),
        Media::Previous => player("previous"),
        Media::Stop => player("stop"),
    }
}

fn player(cmd: &str) -> Option<Osd> {
    if in_path("playerctl") {
        output(&["playerctl", cmd]);
    } else {
        warn!("playerctl is not installed: media keys do nothing");
    }
    None
}

fn volume(delta: Option<i32>, toggle: bool, mic: bool) -> Option<Osd> {
    let kind = if mic { OsdKind::Microphone } else { OsdKind::Volume };
    if in_path("wpctl") {
        let dev = if mic { "@DEFAULT_AUDIO_SOURCE@" } else { "@DEFAULT_AUDIO_SINK@" };
        if toggle {
            output(&["wpctl", "set-mute", dev, "toggle"]);
        }
        if let Some(d) = delta {
            let step = format!("{}%{}", d.abs(), if d >= 0 { "+" } else { "-" });
            // Turning it up unmutes, as people expect.
            output(&["wpctl", "set-mute", dev, "0"]);
            output(&["wpctl", "set-volume", "-l", "1.0", dev, &step]);
        }
        let (level, muted) = parse_wpctl(&output(&["wpctl", "get-volume", dev])?)?;
        return Some(Osd { kind, level, muted });
    }
    if in_path("pactl") {
        let (what, dev) = if mic { ("source", "@DEFAULT_SOURCE@") } else { ("sink", "@DEFAULT_SINK@") };
        if toggle {
            output(&["pactl", &format!("set-{what}-mute"), dev, "toggle"]);
        }
        if let Some(d) = delta {
            output(&["pactl", &format!("set-{what}-mute"), dev, "0"]);
            let now = parse_pactl_volume(&output(&["pactl", &format!("get-{what}-volume"), dev])?).unwrap_or(0) as i32;
            let to = (now + d).clamp(0, 100);
            output(&["pactl", &format!("set-{what}-volume"), dev, &format!("{to}%")]);
        }
        let level = parse_pactl_volume(&output(&["pactl", &format!("get-{what}-volume"), dev])?)?;
        let muted = output(&["pactl", &format!("get-{what}-mute"), dev]).is_some_and(|s| s.contains("yes"));
        return Some(Osd { kind, level, muted });
    }
    warn!("neither wpctl nor pactl is installed: volume keys do nothing");
    None
}

/// "Volume: 0.45 [MUTED]" → (45, true).
fn parse_wpctl(s: &str) -> Option<(u32, bool)> {
    let v: f32 = s.split_whitespace().nth(1)?.parse().ok()?;
    Some(((v * 100.0).round() as u32, s.contains("MUTED")))
}

/// "Volume: front-left: 29491 /  45% / ..." → 45.
fn parse_pactl_volume(s: &str) -> Option<u32> {
    s.split('/').nth(1)?.trim().trim_end_matches('%').parse().ok()
}

/// The device to change: the firmware's interface first, as GNOME does.
fn backlight_device(class: &str) -> Option<PathBuf> {
    let dir = Path::new("/sys/class").join(class);
    let mut found: Vec<(u8, PathBuf)> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| class != "leds" || p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains("kbd_backlight")))
        .map(|p| {
            let t = std::fs::read_to_string(p.join("type")).unwrap_or_default();
            let rank = match t.trim() {
                "firmware" => 0,
                "platform" => 1,
                "raw" => 2,
                _ => 3,
            };
            (rank, p)
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, p)| p)
}

fn read_num(p: &Path) -> Option<u32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// Changes a backlight by `delta` percent; returns the new percentage.
fn brightness(class: &str, delta: i32) -> Option<u32> {
    let Some(dev) = backlight_device(class) else {
        warn!("no {class} device to change");
        return None;
    };
    let max = read_num(&dev.join("max_brightness"))?.max(1);
    let now = read_num(&dev.join("brightness")).or_else(|| read_num(&dev.join("actual_brightness")))?;
    let next = if class == "leds" && max <= 10 {
        // Keyboard lights have a few steps: one at a time.
        (now as i32 + delta.signum()).clamp(0, max as i32) as u32
    } else {
        let step = (max as f32 * delta as f32 / 100.0).round() as i32;
        let step = if step == 0 { delta.signum() } else { step };
        // The screen never goes fully dark from a key.
        (now as i32 + step).clamp(if class == "backlight" { (max / 100).max(1) as i32 } else { 0 }, max as i32) as u32
    };
    if std::fs::write(dev.join("brightness"), next.to_string()).is_err() {
        // No write access: logind lets the active session change it.
        let name = dev.file_name()?.to_str()?;
        output(&[
            "busctl",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
            "SetBrightness",
            "ssu",
            class,
            name,
            &next.to_string(),
        ]);
    }
    Some(((next as f32 / max as f32) * 100.0).round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_levels() {
        assert_eq!(parse_wpctl("Volume: 0.45\n"), Some((45, false)));
        assert_eq!(parse_wpctl("Volume: 1.00 [MUTED]\n"), Some((100, true)));
        assert_eq!(parse_pactl_volume("Volume: front-left: 29491 /  45% / -20.81 dB,   front-right: 29491 /  45% / -20.81 dB"), Some(45));
        assert_eq!(Media::parse("volume-down", Some(10)), Some(Media::Volume(-10)));
        assert_eq!(Media::parse("brightness-up", None), Some(Media::Brightness(5)));
    }
}

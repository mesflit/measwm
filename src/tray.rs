//! The tray: apps' status icons in the bar (StatusNotifierItem). The D-Bus
//! side is a small helper, `measwm-tray`, that measwm starts and talks to in
//! JSON lines; measwm draws the icons and their menus itself.

use std::{
    io::{BufRead, BufReader, Write},
    process::{ChildStdin, Command, Stdio},
};

use smithay::reexports::calloop::channel::{self, Channel};
use tracing::{info, warn};

use crate::json::{self, Json};

#[derive(Debug, Clone, PartialEq)]
pub struct TrayItem {
    pub key: String,
    /// Icon name or absolute path.
    pub icon: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuEntry {
    pub id: i64,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub check: Option<bool>,
    pub depth: u32,
}

pub enum TrayEvent {
    Items(Vec<TrayItem>),
    Menu(String, Vec<MenuEntry>),
}

/// Where packages put the helper; `MEASWM_TRAY` overrides it.
const HELPER: &str = "/usr/lib/measwm/measwm-tray";

pub struct Tray {
    stdin: Option<ChildStdin>,
}

impl Tray {
    pub fn none() -> Self {
        Self { stdin: None }
    }

    /// Starts the helper, if there is one, and the channel its news arrive on.
    pub fn start() -> (Self, Option<Channel<TrayEvent>>) {
        let path = std::env::var("MEASWM_TRAY").unwrap_or_else(|_| HELPER.into());
        // Not executable: std would wait for the failed exec, and with SIGCHLD
        // ignored that wait panics.
        if path.is_empty() || !crate::apps::in_path(&path) {
            return (Self::none(), None);
        }
        let child = Command::new(&path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                warn!("tray helper {path}: {e}");
                return (Self::none(), None);
            }
        };
        info!("tray helper started");
        let (tx, rx) = channel::channel();
        let out = child.stdout.take();
        let stdin = child.stdin.take();
        // measwm ignores SIGCHLD: the child is reaped without waiting.
        drop(child);
        if let Some(out) = out {
            std::thread::Builder::new()
                .name("tray".into())
                .spawn(move || {
                    for line in BufReader::new(out).lines() {
                        let Ok(line) = line else { break };
                        if let Some(ev) = parse_line(&line) {
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                    }
                })
                .expect("tray thread");
        }
        (Self { stdin }, Some(rx))
    }

    pub fn send(&mut self, line: &str) {
        if let Some(s) = &mut self.stdin {
            if writeln!(s, "{line}").and_then(|_| s.flush()).is_err() {
                warn!("tray helper is gone");
                self.stdin = None;
            }
        }
    }
}

fn parse_line(line: &str) -> Option<TrayEvent> {
    let v = json::parse(line).ok()?;
    if let Some(items) = v.get("items").and_then(Json::as_array) {
        let items = items
            .iter()
            .filter_map(|i| {
                Some(TrayItem {
                    key: i.get("key")?.as_str()?.to_owned(),
                    icon: i.get("icon").and_then(Json::as_str).unwrap_or("").to_owned(),
                    title: i.get("title").and_then(Json::as_str).unwrap_or("").to_owned(),
                })
            })
            .collect();
        return Some(TrayEvent::Items(items));
    }
    let m = v.get("menu")?;
    let key = m.get("key")?.as_str()?.to_owned();
    let entries = m
        .get("entries")
        .and_then(Json::as_array)
        .map(|es| {
            es.iter()
                .filter_map(|e| {
                    Some(MenuEntry {
                        id: e.get("id")?.as_f64()? as i64,
                        label: e.get("label").and_then(Json::as_str).unwrap_or("").to_owned(),
                        enabled: e.get("enabled").and_then(Json::as_bool).unwrap_or(true),
                        separator: e.get("separator").and_then(Json::as_bool).unwrap_or(false),
                        check: e.get("check").and_then(Json::as_bool),
                        depth: e.get("depth").and_then(Json::as_f64).unwrap_or(0.0) as u32,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(TrayEvent::Menu(key, entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_helper_lines() {
        match parse_line(r#"{"items": [{"key": ":1.5/StatusNotifierItem", "icon": "steam", "title": "Steam", "menu": true}]}"#) {
            Some(TrayEvent::Items(i)) => assert_eq!(i[0].icon, "steam"),
            _ => panic!(),
        }
        match parse_line(r#"{"menu": {"key": "k", "entries": [{"id": 3, "label": "Quit", "enabled": true, "separator": false, "check": null, "depth": 0}]}}"#) {
            Some(TrayEvent::Menu(k, e)) => {
                assert_eq!(k, "k");
                assert_eq!(e[0].id, 3);
                assert_eq!(e[0].check, None);
            }
            _ => panic!(),
        }
    }
}

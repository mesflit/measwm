//! What the bar shows on the right: clock, CPU load and battery. Read from
//! /proc and /sys directly; no daemons, no D-Bus.

use std::{ffi::CString, fs};

#[derive(Debug, Default)]
pub struct Status {
    prev_cpu: Option<(u64, u64)>,
    pub cpu: Option<u8>,
    pub battery: Option<Battery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

impl Status {
    pub fn refresh(&mut self) {
        if let Some((busy, total)) = read_cpu() {
            if let Some((pb, pt)) = self.prev_cpu {
                let dt = total.saturating_sub(pt);
                if dt > 0 {
                    self.cpu = Some((busy.saturating_sub(pb) * 100 / dt).min(100) as u8);
                }
            }
            self.prev_cpu = Some((busy, total));
        }
        self.battery = read_battery();
    }

    pub fn labels(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(c) = self.cpu {
            v.push(format!("CPU {c}%"));
        }
        if let Some(b) = self.battery {
            v.push(format!("{} {}%", if b.charging { "Charging" } else { "Battery" }, b.percent));
        }
        v
    }
}

/// (busy, total) jiffies from the first line of /proc/stat.
fn read_cpu() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    parse_cpu(text.lines().next()?)
}

fn parse_cpu(line: &str) -> Option<(u64, u64)> {
    let mut it = line.split_whitespace();
    if it.next()? != "cpu" {
        return None;
    }
    let v: Vec<u64> = it.filter_map(|x| x.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    let total: u64 = v.iter().take(8).sum();
    // idle + iowait
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total - idle, total))
}

fn read_battery() -> Option<Battery> {
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    let mut now = 0u64;
    let mut full = 0u64;
    let mut charging = false;
    let mut any = false;
    for e in dir.flatten() {
        let p = e.path();
        if fs::read_to_string(p.join("type")).ok()?.trim() != "Battery" {
            continue;
        }
        if fs::read_to_string(p.join("scope")).is_ok_and(|s| s.trim() == "Device") {
            continue; // a mouse or headset, not the laptop
        }
        let read = |n: &str| fs::read_to_string(p.join(n)).ok().and_then(|s| s.trim().parse::<u64>().ok());
        let (n, f) = match (read("energy_now"), read("energy_full")) {
            (Some(n), Some(f)) => (n, f),
            _ => match (read("charge_now"), read("charge_full")) {
                (Some(n), Some(f)) => (n, f),
                _ => match read("capacity") {
                    Some(c) => (c, 100),
                    None => continue,
                },
            },
        };
        now += n;
        full += f;
        any = true;
        let st = fs::read_to_string(p.join("status")).unwrap_or_default();
        charging |= matches!(st.trim(), "Charging" | "Full" | "Not charging");
    }
    (any && full > 0).then(|| Battery {
        percent: (now * 100 / full).min(100) as u8,
        charging,
    })
}

/// Local time formatted with strftime.
pub fn strftime(fmt: &str) -> String {
    let Ok(cfmt) = CString::new(fmt) else { return String::new() };
    // SAFETY: plain libc calls with valid pointers and a sized buffer.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return String::new();
        }
        let mut buf = [0u8; 128];
        let n = libc::strftime(buf.as_mut_ptr().cast(), buf.len(), cfmt.as_ptr(), &tm);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

/// Milliseconds until the wall clock reaches the next minute.
pub fn ms_to_next_minute() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    60_000 - (now.as_millis() % 60_000) as u64 + 5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_line() {
        let (busy, total) = parse_cpu("cpu  100 0 50 800 50 0 0 0 0 0").unwrap();
        assert_eq!(total, 1000);
        assert_eq!(busy, 150);
        assert!(parse_cpu("cpu0 1 2 3 4").is_none());
    }

    #[test]
    fn clock_formats() {
        let s = strftime("%H:%M");
        assert_eq!(s.len(), 5);
        assert_eq!(&s[2..3], ":");
        assert!(ms_to_next_minute() <= 60_005);
    }
}

//! The app menu's model: query, filter, ranked results. Drawing is in
//! `ui::launcher`; this part is plain data so it is tested on its own.

use std::time::Instant;

use crate::{
    apps::{fold, App, Counts},
    calc,
    config::Power,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Apps,
    Windows,
    Run,
    Calc,
}

impl Filter {
    pub const ALL: [Filter; 5] = [Filter::All, Filter::Apps, Filter::Windows, Filter::Run, Filter::Calc];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Apps => "Apps",
            Filter::Windows => "Windows",
            Filter::Run => "Run",
            Filter::Calc => "Calculator",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemAction {
    Launch(usize),
    Focus(u64),
    Run(String),
    Copy(String),
    Power(Power),
}

/// The power choices: title, what it does, words that find it.
const POWER: [(&str, &str, &str, Power); 5] = [
    ("Lock", "Lock the screen", "lock screen away", Power::Lock),
    ("Log out", "Leave the session", "logout log out sign out exit quit session", Power::Logout),
    ("Sleep", "Suspend the computer", "sleep suspend", Power::Suspend),
    ("Restart", "Restart the computer", "restart reboot", Power::Reboot),
    ("Shut down", "Turn the computer off", "shut down shutdown power off poweroff turn off", Power::PowerOff),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
    pub hint: String,
    pub action: ItemAction,
    /// Stable per item, picks the tile colour.
    pub seed: u32,
    pub mono_title: bool,
    /// Icon name, or empty.
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub workspace: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    pub open: bool,
    pub query: String,
    pub filter: Filter,
    pub items: Vec<Item>,
    pub selected: usize,
    pub search_us: u64,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            filter: Filter::All,
            items: Vec::new(),
            selected: 0,
            search_us: 0,
        }
    }
}

/// The icon of the app a window belongs to: its desktop file, else its app id.
fn window_icon(apps: &[crate::apps::App], app_id: &str) -> String {
    if app_id.is_empty() {
        return String::new();
    }
    let short = app_id.rsplit('.').next().unwrap_or(app_id);
    apps.iter()
        .find(|a| a.id.eq_ignore_ascii_case(app_id))
        .or_else(|| apps.iter().find(|a| a.id.eq_ignore_ascii_case(short) || a.exec.first().is_some_and(|e| e.rsplit('/').next() == Some(app_id))))
        .map(|a| a.icon.clone())
        .unwrap_or_else(|| app_id.to_owned())
}

fn seed(s: &str) -> u32 {
    s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

/// How well `q` matches `text`; both already folded. Higher is better.
pub fn score(q: &str, text: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    if text == q {
        return Some(1000);
    }
    if text.starts_with(q) {
        return Some(850 - (text.len() as i32 - q.len() as i32).min(100));
    }
    if let Some(pos) = text.find(q) {
        let word_start = pos == 0 || !text[..pos].chars().last().is_some_and(char::is_alphanumeric);
        return Some(if word_start { 700 } else { 500 } - (pos as i32).min(100));
    }
    // Initials: "vsc" → "Visual Studio Code".
    let initials: String = text
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .collect();
    if initials.starts_with(q) && q.chars().count() > 1 {
        return Some(600);
    }
    // Letters in order, rewarding runs.
    let mut ti = text.chars().peekable();
    let mut s = 300;
    let mut run = 0;
    for qc in q.chars() {
        let mut gap = 0;
        loop {
            match ti.next() {
                Some(tc) if tc == qc => break,
                Some(_) => {
                    gap += 1;
                    run = 0;
                }
                None => return None,
            }
        }
        run += 1;
        s += run * 4 - gap.min(8);
    }
    Some(s.clamp(1, 499))
}

impl Menu {
    pub fn open(&mut self) {
        *self = Menu {
            open: true,
            ..Default::default()
        };
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.items.clear();
    }

    pub fn cycle_filter(&mut self, back: bool) {
        let i = Filter::ALL.iter().position(|f| *f == self.filter).unwrap_or(0);
        let n = Filter::ALL.len();
        self.filter = Filter::ALL[if back { (i + n - 1) % n } else { (i + 1) % n }];
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            self.selected = 0;
            return;
        }
        let n = self.items.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
    }

    /// Recomputes the results. `limit` caps how many are kept.
    pub fn update(&mut self, apps: &[App], windows: &[WindowInfo], counts: &Counts, limit: usize) {
        let t0 = Instant::now();
        let raw = self.query.trim();
        let mut filter = self.filter;
        let mut q = raw;
        // Prefixes pick a filter while typing: "=" calc, ">" run.
        if let Some(rest) = raw.strip_prefix('=') {
            filter = Filter::Calc;
            q = rest.trim();
        } else if let Some(rest) = raw.strip_prefix('>') {
            filter = Filter::Run;
            q = rest.trim();
        }
        let fq = fold(q);
        let mut scored: Vec<(i32, Item)> = Vec::new();

        if matches!(filter, Filter::All | Filter::Calc) && !q.is_empty() {
            if let Some(v) = calc::eval(q) {
                // A bare number is not worth a calculator row.
                let trivial = q.trim().parse::<f64>().is_ok();
                if !trivial || filter == Filter::Calc {
                    let r = calc::format(v);
                    scored.push((
                        2000,
                        Item {
                            title: format!("= {r}"),
                            subtitle: format!("{q} · Enter copies it"),
                            hint: "Copy".into(),
                            action: ItemAction::Copy(r),
                            seed: 7,
                            mono_title: true,
                            icon: String::new(),
                        },
                    ));
                }
            }
        }

        if matches!(filter, Filter::All | Filter::Apps) {
            for (i, a) in apps.iter().enumerate() {
                let name = score(&fq, &fold(&a.name));
                let other = [&a.generic, &a.comment]
                    .into_iter()
                    .chain(a.keywords.iter())
                    .chain(a.exec.first())
                    .filter_map(|t| score(&fq, &fold(t)))
                    .max()
                    .map(|s| s * 6 / 10);
                let Some(s) = name.max(other) else { continue };
                let count = counts.get(&a.id);
                let bonus = (count as i32 * 12).min(160);
                let subtitle = [a.generic.as_str(), a.comment.as_str()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or("Application")
                    .to_owned();
                scored.push((
                    s + bonus,
                    Item {
                        title: a.name.clone(),
                        subtitle,
                        hint: String::new(),
                        action: ItemAction::Launch(i),
                        seed: seed(&a.id),
                        mono_title: false,
                        icon: a.icon.clone(),
                    },
                ));
            }
        }

        if filter == Filter::All && !q.is_empty() {
            for (title, subtitle, words, p) in POWER {
                let s = score(&fq, &fold(title)).max(words.split(' ').filter_map(|w| score(&fq, &fold(w))).max());
                let Some(s) = s else { continue };
                scored.push((
                    s - 40,
                    Item {
                        title: title.into(),
                        subtitle: subtitle.into(),
                        hint: String::new(),
                        action: ItemAction::Power(p),
                        seed: 11,
                        mono_title: false,
                        icon: match p {
                            Power::Lock => "system-lock-screen",
                            Power::Logout => "system-log-out",
                            Power::Suspend => "system-suspend",
                            Power::Reboot => "system-reboot",
                            Power::PowerOff => "system-shutdown",
                        }
                        .into(),
                    },
                ));
            }
        }

        if matches!(filter, Filter::All | Filter::Windows) && (!q.is_empty() || filter == Filter::Windows) {
            for w in windows {
                let s = score(&fq, &fold(&w.title)).max(score(&fq, &fold(&w.app_id)));
                let Some(s) = s else { continue };
                scored.push((
                    s - 20,
                    Item {
                        title: if w.title.is_empty() { w.app_id.clone() } else { w.title.clone() },
                        subtitle: format!("Open on workspace {}", w.workspace + 1),
                        hint: "Window".into(),
                        action: ItemAction::Focus(w.id),
                        seed: seed(&w.app_id),
                        mono_title: false,
                        icon: window_icon(apps, &w.app_id),
                    },
                ));
            }
        }

        if matches!(filter, Filter::All | Filter::Run) && !q.is_empty() && !matches!(filter, Filter::Calc) {
            scored.push((
                if filter == Filter::Run { 3000 } else { -1 },
                Item {
                    title: q.to_owned(),
                    subtitle: "Run as a command".into(),
                    hint: if filter == Filter::Run { "Enter".into() } else { "Shift+Enter".into() },
                    action: ItemAction::Run(q.to_owned()),
                    seed: 3,
                    mono_title: true,
                    icon: String::new(),
                },
            ));
        }

        // Highest score first; ties keep alphabetical order from the app list.
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        self.items = scored.into_iter().take(limit).map(|(_, i)| i).collect();
        if let Some(first) = self.items.first_mut() {
            if first.hint.is_empty() {
                first.hint = "Enter".into();
            }
        }
        self.selected = 0;
        self.search_us = t0.elapsed().as_micros() as u64;
    }

    /// The command-line form of the query, for Shift+Enter.
    pub fn run_query(&self) -> Option<String> {
        let q = self.query.trim().trim_start_matches(['>', '=']).trim();
        (!q.is_empty()).then(|| q.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, generic: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            generic: generic.into(),
            comment: String::new(),
            keywords: vec![],
            exec: vec![id.into()],
            terminal: false,
            path: None,
            icon: String::new(),
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app("files", "Files", "File Manager"),
            app("firefox", "Firefox", "Web Browser"),
            app("code", "Visual Studio Code", "Code Editor"),
            app("foot", "Foot", "Terminal"),
            app("gimp", "GNU Image Manipulation Program", "Görsel Düzenleyici"),
        ]
    }

    fn titles(m: &Menu) -> Vec<&str> {
        m.items.iter().map(|i| i.title.as_str()).collect()
    }

    #[test]
    fn power_choices_are_found() {
        let mut m = Menu::default();
        m.open();
        m.query = "shut".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert!(m.items.iter().any(|i| i.action == ItemAction::Power(Power::PowerOff)));
        m.query = "".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert!(!m.items.iter().any(|i| matches!(i.action, ItemAction::Power(_))));
    }

    #[test]
    fn prefix_beats_substring_beats_scatter() {
        assert!(score("fi", "files").unwrap() > score("fi", "wifi tool").unwrap());
        assert!(score("fox", "firefox").unwrap() > score("fx", "firefox").unwrap());
        assert_eq!(score("vsc", "visual studio code"), Some(600));
        assert_eq!(score("zz", "firefox"), None);
    }

    #[test]
    fn searching_apps_and_windows() {
        let mut m = Menu::default();
        m.open();
        m.query = "fi".into();
        let wins = vec![WindowInfo {
            id: 9,
            title: "Firefox · docs".into(),
            app_id: "firefox".into(),
            workspace: 1,
        }];
        m.update(&apps(), &wins, &Counts::default(), 10);
        let t = titles(&m);
        assert_eq!(&t[..2], &["Files", "Firefox"]);
        assert!(t.contains(&"Firefox · docs"));
        assert_eq!(m.items.last().unwrap().action, ItemAction::Run("fi".into()));
        assert_eq!(m.items[0].hint, "Enter");
    }

    #[test]
    fn generic_names_and_turkish_folding() {
        let mut m = Menu::default();
        m.query = "gorsel".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert_eq!(titles(&m)[0], "GNU Image Manipulation Program");
        m.query = "browser".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert_eq!(titles(&m)[0], "Firefox");
    }

    #[test]
    fn calculator_and_run_prefixes() {
        let mut m = Menu::default();
        m.query = "2^10/4".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert_eq!(m.items[0].action, ItemAction::Copy("256".into()));
        m.query = "> htop -d 5".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert_eq!(m.items[0].action, ItemAction::Run("htop -d 5".into()));
        assert_eq!(m.items.len(), 1);
        m.query = "42".into();
        m.update(&apps(), &[], &Counts::default(), 10);
        assert!(m.items.iter().all(|i| !matches!(i.action, ItemAction::Copy(_))));
    }

    #[test]
    fn filters_cycle_and_restrict() {
        let mut m = Menu::default();
        m.cycle_filter(false);
        assert_eq!(m.filter, Filter::Apps);
        m.cycle_filter(true);
        m.cycle_filter(true);
        assert_eq!(m.filter, Filter::Calc);
        m.filter = Filter::Windows;
        let wins = vec![WindowInfo { id: 1, title: "a".into(), app_id: "b".into(), workspace: 0 }];
        m.update(&apps(), &wins, &Counts::default(), 10);
        assert_eq!(m.items.len(), 1);
        m.move_selection(-1);
        assert_eq!(m.selected, 0);
    }

    #[test]
    fn empty_query_lists_apps_alphabetically() {
        let mut m = Menu::default();
        let mut a = apps();
        a.sort_by(|x, y| fold(&x.name).cmp(&fold(&y.name)));
        m.update(&a, &[], &Counts::default(), 3);
        assert_eq!(titles(&m), vec!["Files", "Firefox", "Foot"]);
    }
}

//! Installed applications, read from `.desktop` files, and how often each was
//! launched from the menu.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// Desktop file id, e.g. "org.mozilla.firefox".
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub keywords: Vec<String>,
    pub exec: Vec<String>,
    pub terminal: bool,
    pub path: Option<String>,
    /// Icon name or absolute path, from `Icon=`.
    pub icon: String,
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    match std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(p) => dirs.push(p),
        None => {
            if let Some(h) = std::env::var_os("HOME") {
                dirs.push(PathBuf::from(h).join(".local/share"));
            }
        }
    }
    let sys = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(sys.split(':').filter(|s| s.starts_with('/')).map(PathBuf::from));
    dirs
}

/// All visible applications, the user's own overriding system ones.
pub fn scan() -> Vec<App> {
    let locale = Locale::from_env();
    let mut seen: HashMap<String, Option<App>> = HashMap::new();
    for dir in data_dirs() {
        let root = dir.join("applications");
        let mut files = Vec::new();
        collect(&root, &root, &mut files, 0);
        for (id, path) in files {
            if seen.contains_key(&id) {
                continue;
            }
            let app = fs::read_to_string(&path).ok().and_then(|t| parse(&id, &t, &locale));
            seen.insert(id, app);
        }
    }
    let mut apps: Vec<App> = seen.into_values().flatten().collect();
    apps.sort_by(|a, b| fold(&a.name).cmp(&fold(&b.name)));
    apps
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && depth < 3 {
            collect(root, &p, out, depth + 1);
        } else if p.extension().is_some_and(|x| x == "desktop") {
            let rel = p.strip_prefix(root).unwrap_or(&p).with_extension("");
            let id = rel.to_string_lossy().replace('/', "-");
            out.push((id, p));
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Locale {
    /// Most specific first: "tr_TR", "tr".
    keys: Vec<String>,
}

impl Locale {
    pub fn from_env() -> Self {
        let raw = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .unwrap_or_default();
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Self {
        let base = raw.split(['.', '@']).next().unwrap_or("");
        let mut keys = Vec::new();
        if base.is_empty() || base == "C" || base == "POSIX" {
            return Self { keys };
        }
        keys.push(base.to_owned());
        if let Some((lang, _)) = base.split_once('_') {
            keys.push(lang.to_owned());
        }
        Self { keys }
    }
}

pub fn parse(id: &str, text: &str, locale: &Locale) -> Option<App> {
    let mut in_entry = false;
    let mut kv: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            kv.entry(k.trim()).or_insert(v.trim());
        }
    }
    let get = |k: &str| kv.get(k).copied().unwrap_or("");
    let localized = |k: &str| {
        locale
            .keys
            .iter()
            .find_map(|l| kv.get(format!("{k}[{l}]").as_str()).copied())
            .unwrap_or_else(|| get(k))
    };
    if get("Type") != "Application" || get("NoDisplay") == "true" || get("Hidden") == "true" {
        return None;
    }
    let desktop = "measwm";
    let list = |k: &str| get(k).split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let only = list("OnlyShowIn");
    if !only.is_empty() && !only.iter().any(|d| d.eq_ignore_ascii_case(desktop)) {
        return None;
    }
    if list("NotShowIn").iter().any(|d| d.eq_ignore_ascii_case(desktop)) {
        return None;
    }
    let try_exec = get("TryExec");
    if !try_exec.is_empty() && !in_path(try_exec) {
        return None;
    }
    let name = unescape(localized("Name"));
    let exec = parse_exec(get("Exec"), &name, id)?;
    if exec.is_empty() || name.is_empty() {
        return None;
    }
    Some(App {
        id: id.to_owned(),
        name,
        generic: unescape(localized("GenericName")),
        comment: unescape(localized("Comment")),
        keywords: localized("Keywords")
            .split(';')
            .filter(|s| !s.is_empty())
            .map(unescape)
            .collect(),
        exec,
        terminal: get("Terminal") == "true",
        path: Some(get("Path")).filter(|p| !p.is_empty()).map(str::to_owned),
        icon: get("Icon").trim().to_owned(),
    })
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Splits an Exec line into arguments and drops the field codes, following the
/// desktop entry specification.
pub fn parse_exec(exec: &str, name: &str, id: &str) -> Option<Vec<String>> {
    let exec = unescape_exec_level(exec);
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quoted = false;
    let mut it = exec.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => {
                quoted = !quoted;
                has = true;
            }
            '\\' if quoted => {
                if let Some(n) = it.next() {
                    cur.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if has {
                    args.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            '%' => match it.next() {
                Some('%') => {
                    cur.push('%');
                    has = true;
                }
                Some('c') => {
                    cur.push_str(name);
                    has = true;
                }
                Some('k') => {
                    cur.push_str(id);
                    has = true;
                }
                // %f %F %u %U %i %d %D %n %N %v %m: nothing to pass from a menu.
                Some(_) | None => {}
            },
            _ => {
                cur.push(c);
                has = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if has {
        args.push(cur);
    }
    Some(args)
}

/// Exec values are first unescaped as a string value: only `\\` and `\s` etc.
fn unescape_exec_level(s: &str) -> String {
    s.replace("\\\\", "\u{0}").replace("\\s", " ").replace('\u{0}', "\\")
}

pub fn in_path(prog: &str) -> bool {
    if prog.contains('/') {
        return is_executable(Path::new(prog));
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| is_executable(&d.join(prog))))
        .unwrap_or(false)
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Lower-case and folds Turkish and common accented letters to ASCII, so
/// "gorsel" finds "Görsel" and "IŞIK" finds "ışık".
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            'ı' | 'İ' | 'I' | 'í' | 'ì' | 'î' | 'ï' => Some('i'),
            'ğ' | 'Ğ' => Some('g'),
            'ü' | 'Ü' | 'ú' | 'ù' | 'û' => Some('u'),
            'ş' | 'Ş' => Some('s'),
            'ö' | 'Ö' | 'ó' | 'ò' | 'ô' | 'õ' => Some('o'),
            'ç' | 'Ç' => Some('c'),
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'Ä' | 'Á' => Some('a'),
            'é' | 'è' | 'ê' | 'ë' | 'É' => Some('e'),
            'ñ' => Some('n'),
            _ => None,
        }
        .map(|f| vec![f])
        .unwrap_or_else(|| c.to_lowercase().collect()))
        .collect()
}

/// How many times each app was launched from the menu.
#[derive(Debug, Default)]
pub struct Counts {
    map: HashMap<String, u32>,
    path: Option<PathBuf>,
}

impl Counts {
    pub fn load() -> Self {
        let path = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .map(|d| d.join("measwm/launches"));
        let mut map = HashMap::new();
        if let Some(text) = path.as_ref().and_then(|p| fs::read_to_string(p).ok()) {
            for line in text.lines() {
                if let Some((n, id)) = line.split_once(' ') {
                    if let Ok(n) = n.parse() {
                        map.insert(id.to_owned(), n);
                    }
                }
            }
        }
        Self { map, path }
    }

    pub fn get(&self, id: &str) -> u32 {
        self.map.get(id).copied().unwrap_or(0)
    }

    pub fn bump(&mut self, id: &str) {
        *self.map.entry(id.to_owned()).or_default() += 1;
        if let Some(p) = &self.path {
            let mut v: Vec<_> = self.map.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            let text: String = v.iter().take(200).map(|(id, n)| format!("{n} {id}\n")).collect();
            if let Some(dir) = p.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let tmp = p.with_extension("tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(tmp, p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_field_codes_and_quotes() {
        assert_eq!(parse_exec("firefox %u", "Firefox", "firefox").unwrap(), vec!["firefox"]);
        assert_eq!(
            parse_exec(r#"sh -c "echo \"hi there\"" %F"#, "x", "x").unwrap(),
            vec!["sh", "-c", "echo \"hi there\""]
        );
        assert_eq!(parse_exec("app --name=%c 100%%", "My App", "a").unwrap(), vec!["app", "--name=My App", "100%"]);
        assert!(parse_exec("broken \"quote", "x", "x").is_none());
    }

    #[test]
    fn desktop_entry_with_locale() {
        let text = "[Desktop Entry]\nType=Application\nName=Files\nName[tr]=Dosyalar\nGenericName=File Manager\n\
                    Comment=Browse files\nKeywords=folder;explorer;\nExec=nautilus --new-window %U\nTerminal=false\n\
                    [Desktop Action new]\nName=Ignored\nExec=ignored\n";
        let app = parse("org.gnome.Nautilus", text, &Locale::parse("tr_TR.UTF-8")).unwrap();
        assert_eq!(app.name, "Dosyalar");
        assert_eq!(app.exec, vec!["nautilus", "--new-window"]);
        assert_eq!(app.keywords, vec!["folder", "explorer"]);
        let en = parse("x", text, &Locale::parse("C")).unwrap();
        assert_eq!(en.name, "Files");
    }

    #[test]
    fn hidden_and_foreign_entries_are_skipped() {
        let l = Locale::default();
        assert!(parse("a", "[Desktop Entry]\nType=Application\nName=A\nExec=a\nNoDisplay=true", &l).is_none());
        assert!(parse("a", "[Desktop Entry]\nType=Application\nName=A\nExec=a\nOnlyShowIn=GNOME;", &l).is_none());
        assert!(parse("a", "[Desktop Entry]\nType=Link\nName=A\nURL=x", &l).is_none());
        assert!(parse("a", "[Desktop Entry]\nType=Application\nName=A\nExec=a\nTryExec=surely-not-installed-xyz", &l).is_none());
        assert!(parse("a", "[Desktop Entry]\nType=Application\nName=A\nExec=a\nOnlyShowIn=measwm;", &l).is_some());
    }

    #[test]
    fn folding() {
        assert_eq!(fold("Görsel IŞIK Çay"), "gorsel isik cay");
        assert_eq!(fold("ŞEKER"), "seker");
    }
}

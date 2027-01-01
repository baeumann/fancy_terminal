//! Small platform helpers: environment, paths, argument splitting, program lookup.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Environment handed to child processes. Names are case-insensitive on Windows.
#[derive(Clone, Default)]
pub struct Env {
    map: BTreeMap<String, (String, String)>,
}

fn key(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.to_string()
    }
}

impl Env {
    pub fn from_process() -> Self {
        let mut env = Env::default();
        for (k, v) in std::env::vars_os() {
            env.set(&k.to_string_lossy(), &v.to_string_lossy());
        }
        env
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(&key(name)).map(|(_, v)| v.as_str())
    }
    pub fn set(&mut self, name: &str, value: &str) {
        let k = key(name);
        match self.map.get_mut(&k) {
            Some(e) => e.1 = value.to_string(),
            None => {
                self.map.insert(k, (name.to_string(), value.to_string()));
            }
        }
    }
    pub fn set_default(&mut self, name: &str, value: &str) {
        if self.get(name).is_none() {
            self.set(name, value);
        }
    }
    pub fn remove(&mut self, name: &str) {
        self.map.remove(&key(name));
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.map.values().map(|(k, v)| (k.as_str(), v.as_str()))
    }
    pub fn apply(&self, cmd: &mut Command) {
        cmd.env_clear();
        // Windows keeps hidden "=C:" entries that may not be passed back
        cmd.envs(self.iter().filter(|(k, _)| !k.is_empty() && !k.starts_with('=')));
    }
    pub fn path_dirs(&self) -> Vec<PathBuf> {
        self.get("PATH")
            .map(|p| std::env::split_paths(p).collect())
            .unwrap_or_default()
    }
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `~/.fancy_terminal`
pub fn data_dir() -> PathBuf {
    home_dir().join(".fancy_terminal")
}

pub fn user_name() -> String {
    ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "user".into())
}

pub fn host_name() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(windows))]
    let name = sysinfo::System::host_name().ok();
    name.filter(|s| !s.is_empty()).unwrap_or_else(|| "localhost".into())
}

/// Lexical `..` / `.` removal, like Python's `os.path.normpath`.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// A path as typed by the user, relative to `base`.
pub fn resolve_path(base: &Path, target: &str) -> PathBuf {
    let mut t = target.trim();
    if t.len() >= 2 {
        let (a, b) = (t.as_bytes()[0], t.as_bytes()[t.len() - 1]);
        if a == b && (a == b'"' || a == b'\'') {
            t = &t[1..t.len() - 1];
        }
    }
    if t.is_empty() || t == "~" {
        return home_dir();
    }
    let mut p = match t
        .strip_prefix("~/")
        .or_else(|| t.strip_prefix(&format!("~{}", std::path::MAIN_SEPARATOR)))
    {
        Some(rest) => home_dir().join(rest).to_string_lossy().into_owned(),
        None => t.to_string(),
    };
    if cfg!(windows) {
        p = p.replace('/', "\\");
        if p.len() == 2 && p.ends_with(':') {
            p.push('\\'); // "D:" means the drive's root here
        }
    }
    normalize(&base.join(p))
}

/// Split on spaces, honouring single and double quotes.
pub fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut quoted = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                quoted = true;
            }
            None if c == ' ' || c == '\t' => {
                if !cur.is_empty() || quoted {
                    args.push(std::mem::take(&mut cur));
                }
                quoted = false;
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() || quoted {
        args.push(cur);
    }
    args
}

/// Does the line use pipes, redirection or command chaining (outside quotes)?
pub fn has_shell_operators(text: &str) -> bool {
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if matches!(c, '|' | '<' | '>' | '&' | ';') => return true,
            None => {}
        }
    }
    false
}

/// `*`, `?` and `[...]` expansion relative to `cwd`; unmatched patterns stay as typed.
pub fn expand_globs(cwd: &Path, args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for a in args {
        if a.starts_with('-') || !a.contains(['*', '?', '[']) {
            out.push(a.clone());
            continue;
        }
        let pattern = if Path::new(a).is_absolute() {
            a.clone()
        } else {
            format!(
                "{}{}{}",
                glob::Pattern::escape(&cwd.to_string_lossy()),
                std::path::MAIN_SEPARATOR,
                a
            )
        };
        let options = glob::MatchOptions {
            case_sensitive: !cfg!(windows),
            require_literal_separator: true,
            require_literal_leading_dot: true,
        };
        let mut found: Vec<String> = match glob::glob_with(&pattern, options) {
            Ok(paths) => paths
                .filter_map(Result::ok)
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        };
        found.sort();
        if found.is_empty() {
            out.push(a.clone());
        } else {
            out.extend(found);
        }
    }
    out
}

/// `512B`, `3K`, `1M`, ...
pub fn human_size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "K", "M", "G", "T"] {
        if v < 1024.0 {
            return format!("{v:.0}{unit}");
        }
        v /= 1024.0;
    }
    format!("{v:.0}P")
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

fn windows_extensions(env: &Env) -> Vec<String> {
    env.get("PATHEXT")
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| e.to_ascii_lowercase())
        .collect()
}

/// Where a program is found on `PATH`.
pub fn which(name: &str, env: &Env) -> Option<PathBuf> {
    let exts = if cfg!(windows) {
        windows_extensions(env)
    } else {
        Vec::new()
    };
    let try_file = |p: PathBuf| -> Option<PathBuf> {
        if cfg!(windows) {
            let lower = p.to_string_lossy().to_ascii_lowercase();
            if exts.iter().any(|e| lower.ends_with(e)) && p.is_file() {
                return Some(p);
            }
            exts.iter().find_map(|e| {
                let mut s = p.clone().into_os_string();
                s.push(e);
                let c = PathBuf::from(s);
                c.is_file().then_some(c)
            })
        } else {
            is_executable(&p).then_some(p)
        }
    };
    if name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        return try_file(PathBuf::from(name));
    }
    env.path_dirs()
        .into_iter()
        .filter(|d| !d.as_os_str().is_empty())
        .find_map(|d| try_file(d.join(name)))
}

/// Every program name on `PATH` (for Tab completion).
pub fn path_programs(env: &Env) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    for dir in env.path_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if cfg!(windows) {
                if let Some((base, ext)) = name.rsplit_once('.') {
                    if ["exe", "bat", "cmd", "com"].iter().any(|x| ext.eq_ignore_ascii_case(x)) {
                        out.insert(base.to_string());
                    }
                }
            } else {
                out.insert(name);
            }
        }
    }
    out.into_iter().collect()
}

/// Don't flash a console window when a GUI process starts a helper.
pub fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_and_operators() {
        assert_eq!(split_args(r#"grep "a b"  'c' "" d"#), ["grep", "a b", "c", "", "d"]);
        assert!(has_shell_operators("ls | wc"));
        assert!(has_shell_operators("a && b"));
        assert!(!has_shell_operators("grep 'a|b' f"));
    }

    #[test]
    fn paths() {
        assert_eq!(normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(Path::new("/..")), PathBuf::from("/"));
        assert_eq!(resolve_path(Path::new("/x/y"), "\"..\""), PathBuf::from("/x"));
        assert_eq!(human_size(2048), "2K");
    }
}

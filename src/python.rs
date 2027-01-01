//! `python`, `python3` and `py` inside the terminal.
//!
//! The machine's Python is used when there is one. The "built-in" Python is a portable
//! CPython (python-build-standalone): either shipped in a `python` folder next to the
//! program, or downloaded once into `~/.fancy_terminal` and verified against the
//! SHA-256 pinned below.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::sys::{self, Env};

pub const VERSION: &str = "3.13.18";
const BUILD: &str = "20261215";

fn archive() -> Option<(&'static str, &'static str)> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => (
            "x86_64-pc-windows-msvc",
            "8eeb270d51cc9cd544cb6c314719f170b251859b61016ec7915494d016ef5932",
        ),
        ("windows", "aarch64") => (
            "aarch64-pc-windows-msvc",
            "5c4f730b340221d5513ca9f6490d85e987b7ea295287534bd03a5b4712e0b6db",
        ),
        ("linux", "x86_64") => (
            "x86_64-unknown-linux-gnu",
            "ff74eb4cbfedf13968cb04545b4626bbcd1c05bf976f7dbaa625cb5143ef44b7",
        ),
        ("linux", "aarch64") => (
            "aarch64-unknown-linux-gnu",
            "6ba18019c976442543df14609e3c8d32943a85dff417900cea3fc9290a61748d",
        ),
        ("macos", "x86_64") => (
            "x86_64-apple-darwin",
            "f42a1c210e73a27dcbecb5bafc0ef6733b5d9f2606c73fc714ecef3e3428cfc0",
        ),
        ("macos", "aarch64") => (
            "aarch64-apple-darwin",
            "d48c41b0e03bb060c3a87e18b00e4b1947671fb0286fa6c9066e1637f40c82c8",
        ),
        _ => return None,
    })
}

pub type Ver = (u32, u32, u32);

pub fn show(v: Ver) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

pub fn parse_version(s: &str) -> Option<Ver> {
    let mut it = s.trim().split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Auto,
    Host,
    Builtin,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Mode::Auto),
            "host" => Some(Mode::Host),
            "builtin" => Some(Mode::Builtin),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Host => "host",
            Mode::Builtin => "builtin",
        }
    }
}

pub fn names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["python", "python3", "pythonw", "py"]
    } else {
        &["python", "python3"]
    }
}

/// What the machine has.
#[derive(Clone, Default, Debug)]
pub struct Probe {
    /// (name, path, version) of every Python found on PATH
    pub host: Vec<(&'static str, PathBuf, Ver)>,
    /// the portable runtime, if it is already on disk
    pub builtin: Option<(PathBuf, Ver)>,
    pub has_pip: (bool, bool),
}

impl Probe {
    fn host_of(&self, name: &str) -> Option<(&Path, Ver)> {
        let name = if name == "pythonw" { "python" } else { name };
        self.host.iter().find(|h| h.0 == name).map(|h| (h.1.as_path(), h.2))
    }
    /// The first real Python on the machine.
    pub fn reference(&self) -> Option<Ver> {
        ["python", "python3", "py"]
            .iter()
            .find_map(|n| self.host_of(n).map(|h| h.1))
    }
}

/// Run `<python> -c ...` to learn its version; gives up after four seconds.
pub fn version_of(path: &Path, env: &Env) -> Option<Ver> {
    // the Windows Store "python.exe" is only a stub that opens the Store
    if path.to_string_lossy().contains("WindowsApps") {
        return None;
    }
    let mut cmd = Command::new(path);
    cmd.args(["-c", "import sys; print('%d.%d.%d' % sys.version_info[:3])"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    env.apply(&mut cmd);
    let mut child = sys::hide_window(&mut cmd).spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if start.elapsed() > Duration::from_secs(4) => {
                let _ = child.kill();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    parse_version(&out)
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

pub fn python_in(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("python.exe")
    } else {
        dir.join("bin").join("python3")
    }
}

fn download_dir() -> PathBuf {
    sys::data_dir().join(format!("python-{VERSION}"))
}

/// The portable runtime that is on disk: next to the program, or downloaded earlier.
pub fn installed() -> Option<PathBuf> {
    exe_dir()
        .map(|d| d.join("python"))
        .into_iter()
        .chain([download_dir()])
        .map(|d| python_in(&d))
        .find(|p| p.is_file())
}

pub fn probe(env: &Env) -> Probe {
    // several interpreters are asked at the same time
    let found: Vec<(&'static str, PathBuf)> = names()
        .iter()
        .filter(|n| **n != "pythonw")
        .filter_map(|n| sys::which(n, env).map(|p| (*n, p)))
        .collect();
    let host = std::thread::scope(|s| {
        let handles: Vec<_> = found
            .iter()
            .map(|(n, p)| (*n, p, s.spawn(move || version_of(p, env))))
            .collect();
        handles
            .into_iter()
            .filter_map(|(n, p, h)| h.join().ok().flatten().map(|v| (n, p.clone(), v)))
            .collect()
    });
    let has_pip = (sys::which("pip", env).is_some(), sys::which("pip3", env).is_some());
    let builtin = installed().and_then(|p| version_of(&p, env).map(|v| (p, v)));
    Probe { host, builtin, has_pip }
}

/// Which names the terminal has to provide itself.
#[derive(Debug, Default)]
pub struct Plan {
    /// names that run the portable Python
    pub builtin: Vec<&'static str>,
    /// names that run a particular interpreter of the machine
    pub host_alias: Vec<(&'static str, PathBuf)>,
    pub pips: Vec<&'static str>,
    /// text for the start banner
    pub label: String,
}

pub fn decide(mode: Mode, probe: &Probe) -> Plan {
    let present = probe.builtin.as_ref().map(|b| b.1);
    let mine = present.or_else(|| parse_version(VERSION)).unwrap_or((3, 13, 0));
    let reference = probe.reference();
    let mut plan = Plan::default();
    for &n in names() {
        let host = probe.host_of(n);
        let use_builtin = match mode {
            Mode::Builtin => true,
            Mode::Host => host.is_none(),
            // a runtime that is already here wins unless the machine's one is newer;
            // nothing is downloaded while the machine has a Python
            Mode::Auto => match host {
                None => true,
                Some((_, v)) => present.is_some() && v <= mine,
            },
        };
        if use_builtin {
            // "python3 is missing, python is there": use the machine's one, not a download
            let other = if n == "python3" {
                "python"
            } else if n == "python" {
                "python3"
            } else {
                "python"
            };
            match probe.host_of(other).or_else(|| probe.host_of("python3")) {
                Some((p, v))
                    if host.is_none()
                        && (mode == Mode::Host || (mode == Mode::Auto && present.is_none()))
                        && v.0 == 3 =>
                {
                    plan.host_alias.push((n, p.to_path_buf()))
                }
                _ => plan.builtin.push(n),
            }
        }
    }
    let ref_is_builtin = ["python", "python3", "py"]
        .iter()
        .find(|n| probe.host_of(n).is_some())
        .is_none_or(|n| plan.builtin.contains(n));
    if mode == Mode::Builtin || (mode == Mode::Auto && ref_is_builtin) {
        for (name, has) in [("pip", probe.has_pip.0), ("pip3", probe.has_pip.1)] {
            if mode == Mode::Builtin || !has {
                plan.pips.push(name);
            }
        }
    }
    let m = show(mine);
    plan.label = match (present, reference) {
        (Some(_), None) => format!("{m} · built-in"),
        (Some(_), Some(h)) => match mode {
            Mode::Builtin => format!("{m} · built-in (forced; host has {})", show(h)),
            Mode::Host => format!("{} · host (forced; built-in is {m})", show(h)),
            Mode::Auto if !ref_is_builtin => format!("{} · host (newer than built-in {m})", show(h)),
            Mode::Auto => format!("{m} · built-in (host has {})", show(h)),
        },
        (None, None) => format!("{m} · downloads on first use (no Python on this machine)"),
        (None, Some(h)) => match mode {
            Mode::Builtin => format!("{m} · built-in, downloads on first use (forced; host has {})", show(h)),
            _ => format!("{} · host", show(h)),
        },
    };
    plan
}

#[cfg(windows)]
fn write_shim(dir: &Path, name: &str, program: &Path, args: &[&str]) -> std::io::Result<()> {
    let program = program.to_string_lossy().replace('%', "%%");
    let args: String = args.iter().map(|a| format!(" {a}")).collect();
    std::fs::write(
        dir.join(format!("{name}.cmd")),
        format!("@echo off\r\n\"{program}\"{args} %*\r\nexit /b %errorlevel%\r\n"),
    )
}

#[cfg(not(windows))]
fn write_shim(dir: &Path, name: &str, program: &Path, args: &[&str]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let program = program.to_string_lossy().replace('\'', "'\\''");
    let args: String = args.iter().map(|a| format!(" {a}")).collect();
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\nexec '{program}'{args} \"$@\"\n"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// A temporary folder of helper commands that goes on the terminal's PATH.
pub struct Shims(pub PathBuf);

impl Shims {
    /// `tools`: built-in Linux tools that the shell should find as programs (Windows).
    pub fn create(plan: &Plan, exe: &Path, tools: &[&str]) -> std::io::Result<Option<Shims>> {
        if plan.builtin.is_empty() && plan.host_alias.is_empty() && plan.pips.is_empty() && tools.is_empty() {
            return Ok(None);
        }
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("fancy_term_bin_{}_{unique}", std::process::id()));
        std::fs::create_dir(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let shims = Shims(dir);
        for &n in &plan.builtin {
            let args: &[&str] = if n == "py" {
                &["--fancy-py", "--launcher"]
            } else {
                &["--fancy-py"]
            };
            write_shim(&shims.0, n, exe, args)?;
        }
        for (n, path) in &plan.host_alias {
            if *n == "py" {
                // `py -3 x.py` must keep working: drop the selector, then run that interpreter
                let quoted = format!("\"{}\"", path.to_string_lossy().replace('%', "%%"));
                write_shim(&shims.0, n, exe, &["--fancy-py", "--using", &quoted, "--launcher"])?;
            } else {
                write_shim(&shims.0, n, path, &[])?;
            }
        }
        for &n in &plan.pips {
            write_shim(&shims.0, n, exe, &["--fancy-py", "-m", "pip"])?;
        }
        for &t in tools {
            write_shim(&shims.0, t, exe, &["--fancy-tool", t])?;
        }
        Ok(Some(shims))
    }
}

impl Drop for Shims {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn system_tool(name: &str) -> PathBuf {
    if cfg!(windows) {
        // the ones that ship with Windows; another tar on PATH may not understand C: paths
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let p = Path::new(&root).join("System32").join(format!("{name}.exe"));
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Download the portable Python into `dest`. Progress goes to stderr.
pub fn fetch(dest: &Path) -> Result<PathBuf, String> {
    if python_in(dest).is_file() {
        return Ok(python_in(dest));
    }
    let (target, sha) = archive().ok_or("there is no portable Python for this platform")?;
    let name = format!("cpython-{VERSION}+{BUILD}-{target}-install_only_stripped.tar.gz");
    let base = std::env::var("FANCY_PYTHON_MIRROR")
        .unwrap_or_else(|_| "https://github.com/astral-sh/python-build-standalone/releases/download".into());
    let url = format!("{}/{BUILD}/{}", base.trim_end_matches('/'), name.replace('+', "%2B"));
    let parent = dest.parent().ok_or("bad destination")?;
    let tmp = parent.join(format!(".python-download-{}", std::process::id()));
    let io = |e: std::io::Error| format!("{}: {e}", tmp.display());
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(io)?;

    let result = (|| {
        eprintln!("fancy: downloading a portable CPython {VERSION} (about 30 MB, only once)\n       {url}");
        let file = tmp.join("python.tar.gz");
        let ok = Command::new(system_tool("curl"))
            .args(["-fL", "--retry", "3", "--proto", "=https,file", "--progress-bar", "-o"])
            .arg(&file)
            .arg(&url)
            .status()
            .map_err(|e| format!("can't run curl: {e}"))?
            .success();
        if !ok {
            return Err("the download failed".to_string());
        }
        if sha256_file(&file).map_err(io)? != sha {
            return Err("checksum mismatch: the downloaded file is not the expected one".to_string());
        }
        eprintln!("fancy: checksum ok, unpacking");
        let ok = Command::new(system_tool("tar"))
            .arg("-xzf")
            .arg(&file)
            .arg("-C")
            .arg(&tmp)
            .status()
            .map_err(|e| format!("can't run tar: {e}"))?
            .success();
        if !ok {
            return Err("unpacking failed".to_string());
        }
        // another window may have finished first
        if let Err(e) = std::fs::rename(tmp.join("python"), dest) {
            if !python_in(dest).is_file() {
                return Err(format!("{}: {e}", dest.display()));
            }
        }
        Ok(python_in(dest))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// Offers to install modules a script imports but nobody provides.
const SITECUSTOMIZE: &str = include_str!("sitecustomize.py");

fn hook_dir() -> std::io::Result<PathBuf> {
    let dir = sys::data_dir().join("hook");
    let file = dir.join("sitecustomize.py");
    if std::fs::read_to_string(&file).map_or(true, |s| s != SITECUSTOMIZE) {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&file, SITECUSTOMIZE)?;
    }
    Ok(dir)
}

/// `-3`, `-3.12`, `-V:3.12`: the version selector of the Windows `py` launcher.
pub fn is_launcher_selector(a: &str) -> bool {
    if a.starts_with("-V:") {
        return true;
    }
    let Some(rest) = a.strip_prefix('-') else { return false };
    let rest = rest.split('-').next().unwrap_or("");
    !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
        && rest.starts_with(|c: char| c.is_ascii_digit())
}

/// `fancy_terminal --fancy-py args...` behaves like `python args...`.
pub fn run_cli(mut args: Vec<std::ffi::OsString>) -> i32 {
    let mut using = None;
    if args.len() >= 2 && args[0] == "--using" {
        using = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    if args.first().is_some_and(|a| a == "--launcher") {
        args.remove(0);
        while args.first().and_then(|a| a.to_str()).is_some_and(is_launcher_selector) {
            args.remove(0);
        }
    }
    if let Some(python) = using {
        return Command::new(&python)
            .args(&args)
            .status()
            .map_or(1, |s| s.code().unwrap_or(1));
    }
    let python = match installed() {
        Some(p) => p,
        None => match fetch(&download_dir()) {
            Ok(p) => p,
            Err(e) => {
                eprintln!(
                    "fancy: could not set up Python: {e}\n       Install Python and run 'pyruntime host' instead."
                );
                return 1;
            }
        },
    };
    let mut cmd = Command::new(&python);
    cmd.args(&args).env_remove("PYTHONHOME");

    let mut path: Vec<PathBuf> = hook_dir().into_iter().collect();
    path.extend(std::env::var_os("PYTHONPATH").iter().flat_map(std::env::split_paths));
    let pylibs = exe_dir()
        .into_iter()
        .map(|d| d.join("pylibs"))
        .chain([sys::data_dir().join("pylibs")]);
    path.extend(pylibs.filter(|d| d.is_dir()));
    if let Ok(joined) = std::env::join_paths(&path) {
        cmd.env("PYTHONPATH", joined);
    }
    let home = if cfg!(windows) {
        python.parent()
    } else {
        python.parent().and_then(Path::parent)
    };
    if let Some(home) = home {
        cmd.env("FANCY_PY_HOME", home);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = cmd.exec();
        eprintln!("fancy: can't start {}: {e}", python.display());
        1
    }
    #[cfg(not(unix))]
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fancy: can't start {}: {e}", python.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(host: &[(&'static str, Ver)], builtin: Option<Ver>) -> Probe {
        Probe {
            host: host
                .iter()
                .map(|&(n, v)| (n, PathBuf::from(format!("/usr/bin/{n}")), v))
                .collect(),
            builtin: builtin.map(|v| (PathBuf::from("/opt/py"), v)),
            has_pip: (false, false),
        }
    }

    #[test]
    fn nothing_on_the_machine() {
        let p = decide(Mode::Auto, &probe(&[], None));
        assert_eq!(p.builtin, names());
        assert!(p.pips.contains(&"pip"));
        assert!(p.label.contains("downloads on first use"), "{}", p.label);
    }

    #[test]
    fn host_python_is_used_without_downloading() {
        let p = decide(Mode::Auto, &probe(&[("python3", (3, 9, 0))], None));
        assert!(!p.builtin.contains(&"python3") && !p.builtin.contains(&"python"));
        assert_eq!(p.host_alias[0].0, "python");
        assert!(p.pips.is_empty());
        assert_eq!(p.label, "3.9.0 · host");
    }

    #[test]
    fn runtime_on_disk_wins_unless_the_host_is_newer() {
        let older = decide(Mode::Auto, &probe(&[("python", (3, 9, 0))], Some((3, 13, 1))));
        assert!(older.builtin.contains(&"python"));
        assert!(older.label.contains("built-in (host has 3.9.0)"));
        let newer = decide(Mode::Auto, &probe(&[("python", (3, 14, 0))], Some((3, 13, 1))));
        assert!(!newer.builtin.contains(&"python"));
        assert!(newer.label.contains("newer than built-in"));
    }

    #[test]
    fn forced_modes() {
        let has = probe(&[("python", (3, 9, 0)), ("python3", (3, 9, 0))], Some((3, 13, 1)));
        assert_eq!(decide(Mode::Builtin, &has).builtin, names());
        let host = decide(Mode::Host, &has);
        assert!(!host.builtin.contains(&"python") && host.pips.is_empty());
    }

    #[test]
    fn selectors() {
        for a in ["-3", "-3.12", "-3.12-64", "-V:3.12"] {
            assert!(is_launcher_selector(a), "{a}");
        }
        for a in ["-c", "-m", "-u", "x.py", "-"] {
            assert!(!is_launcher_selector(a), "{a}");
        }
    }
}

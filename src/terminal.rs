//! The terminal itself: commands, history, completion, key handling and timers.
//! It knows nothing about windows, so tests can drive it directly.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::ansi::{self, AnsiStream, Style};
use crate::buffer::{Buffer, Pos, Typewriter};
use crate::input::LineEdit;
use crate::python::{self, Mode, Plan, Probe, Shims};
use crate::shell::{self, Event, Job, Waker};
use crate::stats::{self, Stats};
use crate::sys::{self, Env};
use crate::tools::{self, LINUX_CMDS};

pub const KNOWN_CMDS: [&str; 12] = [
    "help",
    "clear",
    "exit",
    "demo",
    "cd",
    "pwd",
    "history",
    "echo",
    "alias",
    "export",
    "unset",
    "pyruntime",
];
const WIN_CMDS: [&str; 20] = [
    "dir", "copy", "del", "cls", "ren", "rename", "md", "rd", "set", "start", "ver", "vol", "move", "title", "color",
    "path", "pushd", "popd", "mklink", "assoc",
];
/// Names `cmd.exe` answers itself; no helper program is needed (or wanted) for them.
const CMD_BUILTINS: [&str; 4] = ["mkdir", "rmdir", "date", "type"];
const HISTORY_MAX: usize = 2000;
pub const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
pub const FONT_DEFAULT: i32 = 11;

pub const LOGO: [&str; 3] = [
    "  ╔═╗╔═╗╔╗╔╔═╗╦ ╦ ╔╦╗╔═╗╦═╗╔╦╗╦╔╗╔╔═╗╦",
    "  ╠╣ ╠═╣║║║║  ╚╦╝  ║ ║╣ ╠╦╝║║║║║║║╠═╣║",
    "  ╚  ╩ ╩╝╚╝╚═╝ ╩   ╩ ╚═╝╩╚═╩ ╩╩╝╚╝╩ ╩╩═╝",
];

const HELP: &str = "Builtins:
  cd [dir]  ·  pwd  ·  history  ·  alias [k=v]  ·  export K=V  ·  unset K
  echo  ·  clear  ·  exit  ·  demo (progress bars)

Shortcuts:  ..  ...  ~  -     (e.g. just type '..' to go up one level)
Aliases:    ll='ls -la'   la='ls -a'   l='ls'

Linux tools (auto on Windows):
  ls [-a|-l]  cat  touch  mkdir  rmdir  rm [-r]  cp  mv
  which/type  whoami  uname [-a]  env  date  df  du
  head [-n N]  tail [-n N]  wc [-l]  grep [-i|-v|-n] PATTERN FILE...
  find [DIR] PATTERN  ·  tree [-L N] [DIR]
Wildcards:   ls *.py   cat *.txt
Pipes:       cat log.txt | grep -i error | tail -n 5

Python:  python script.py [args]  ·  python -c CODE  ·  python -m MOD  ·  python (prompt)
         py / python3 work too, and a bare 'script.py' runs it. Without Python on the machine a
         portable CPython is used (with pip); packages a script misses are offered from PyPI
         pyruntime [auto|host|builtin|download] picks the interpreter

Keys:  Tab / → accept suggestion · Tab completes names (Shift+Tab always) · ↑↓ history (matches what you typed)
       Ctrl+R search · Ctrl+C copy / stop · Ctrl+D EOF / exit · Ctrl+L clear
       Ctrl+U W K edit · Ctrl+V paste · PgUp PgDn scroll · Ctrl + − 0 zoom · Esc clear line
While a command runs, Enter sends a line to it.

";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// A letter or sign used in a shortcut (lower case).
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Insert,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Escape,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: &str);
}

/// A clipboard that only lives in this program (tests, or no system clipboard).
#[derive(Default)]
pub struct LocalClipboard(pub String);
impl Clipboard for LocalClipboard {
    fn get(&mut self) -> Option<String> {
        Some(self.0.clone())
    }
    fn set(&mut self, text: &str) {
        self.0 = text.to_string();
    }
}

/// The window decides where the wave starts from.
#[derive(Clone, PartialEq, Debug)]
pub enum Ripple {
    /// under the last word of this input line
    Submit(String),
    /// a command failed
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prompt {
    Ok,
    Failed,
}

pub struct Bar {
    pub name: String,
    pub value: f32,
    pub target: f32,
}

enum Timed {
    Progress(f32),
    DemoDone,
}

pub struct Options {
    pub cwd: PathBuf,
    /// `None`: keep the history in memory only.
    pub history: Option<PathBuf>,
    /// Look for Python and set up the helper commands.
    pub python: bool,
    /// Measure CPU / GPU / RAM for the banner.
    pub stats: bool,
    pub waker: Waker,
    pub clipboard: Box<dyn Clipboard>,
}

impl Options {
    pub fn headless(cwd: impl Into<PathBuf>) -> Options {
        Options {
            cwd: cwd.into(),
            history: None,
            python: false,
            stats: false,
            waker: Arc::new(|| {}),
            clipboard: Box::new(LocalClipboard::default()),
        }
    }
}

pub struct Terminal {
    pub buf: Buffer,
    pub tw: Typewriter,
    ansi: AnsiStream,
    pub input: LineEdit,
    pub cwd: PathBuf,
    prev_cwd: Option<PathBuf>,
    aliases: BTreeMap<String, String>,
    pub env: Env,
    waker: Waker,
    pub clipboard: Box<dyn Clipboard>,

    history: Vec<String>,
    history_file: Option<PathBuf>,
    hist_idx: usize,
    hist_prefix: Option<String>,
    search: Option<(Vec<String>, usize)>,
    /// false right after Up/Down or Ctrl+R filled the line: no suggestion then
    suggest: bool,

    job: Option<Job>,
    job_started: Instant,
    killed_at: Option<Instant>,
    out_tail: String,

    py_mode: Mode,
    probe: Option<Probe>,
    probe_rx: Option<Receiver<Probe>>,
    py_label: String,
    builtin_answers: bool,
    shims: Option<Shims>,
    base_path: String,

    stats: Option<Stats>,
    stats_rx: Option<Receiver<Stats>>,
    /// banner lines that are filled in when the answers arrive
    python_line: Option<u64>,
    bar_line: Option<u64>,

    programs: Arc<OnceLock<Vec<String>>>,
    programs_stale: Vec<String>,
    which_cache: HashMap<String, bool>,

    pub bars: Vec<Bar>,
    timed: Vec<(Instant, Timed)>,

    /// first visible row as (line, row in it); `None` follows new output
    scroll: Option<(u64, usize)>,
    pub view_rows: usize,
    pub selection: Option<(Pos, Pos)>,

    pub prompt: Prompt,
    pub font_size: i32,
    pub ripples: Vec<Ripple>,
    pub quit: bool,

    last_type: Instant,
    last_anim: Instant,
}

const TYPE_STEP: Duration = Duration::from_millis(8);
const ANIM_STEP: Duration = Duration::from_millis(16);

fn tilde(path: &Path) -> String {
    let home = sys::home_dir();
    let shown = match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    };
    shown.replace(std::path::MAIN_SEPARATOR, "/")
}

pub fn format_elapsed(s: f64) -> String {
    if s < 60.0 {
        format!("{s:.1}s")
    } else {
        format!("{}m {:.0}s", (s / 60.0) as u64, s % 60.0)
    }
}

/// Fish-style inline suggestion: the rest of the newest entry that starts with `text`.
pub fn suggest_from_history(history: &[String], text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    history
        .iter()
        .rev()
        .find_map(|c| c.strip_prefix(text).filter(|r| !r.is_empty()))
        .unwrap_or("")
        .to_string()
}

fn load_history(path: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let mut lines: Vec<String> = String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    if lines.len() > HISTORY_MAX {
        lines.drain(..lines.len() - HISTORY_MAX);
    }
    lines
}

fn common_prefix_ci(words: &[String]) -> usize {
    let Some(first) = words.first() else { return 0 };
    let mut n = first.chars().count();
    for w in &words[1..] {
        n = first
            .chars()
            .zip(w.chars())
            .take(n)
            .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            .count();
    }
    n
}

/// Where the word under the cursor starts, and the word without its quotes.
fn last_word(before: &str) -> (usize, String) {
    let mut start = 0;
    let mut quote = None;
    for (i, c) in before.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ' ' => start = i + 1,
            None => {}
        }
    }
    let word = before[start..].chars().filter(|&c| c != '"' && c != '\'').collect();
    (start, word)
}

impl Terminal {
    pub fn new(opts: Options) -> Terminal {
        let mut env = Env::from_process();
        let py_mode = env.get("FANCY_PYTHON").and_then(Mode::parse).unwrap_or(Mode::Auto);
        // children are piped, not a tty: ask them to flush at once, speak UTF-8 and keep colours
        for (k, v) in [
            ("PYTHONUNBUFFERED", "1"),
            ("PYTHONUTF8", "1"),
            ("PYTHONIOENCODING", "utf-8"),
            ("FORCE_COLOR", "1"),
            ("CLICOLOR_FORCE", "1"),
            ("PY_COLORS", "1"),
        ] {
            env.set_default(k, v);
        }
        let history = opts.history.as_deref().map(load_history).unwrap_or_default();
        let base_path = env.get("PATH").unwrap_or("").to_string();
        let now = Instant::now();
        let mut t = Terminal {
            buf: Buffer::new(80),
            tw: Typewriter::default(),
            ansi: AnsiStream::new(ansi::TEXT),
            input: LineEdit::default(),
            cwd: opts.cwd,
            prev_cwd: None,
            aliases: [("ll", "ls -la"), ("la", "ls -a"), ("l", "ls")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            env,
            waker: opts.waker,
            clipboard: opts.clipboard,
            hist_idx: history.len(),
            history,
            history_file: opts.history,
            hist_prefix: None,
            search: None,
            suggest: true,
            job: None,
            job_started: now,
            killed_at: None,
            out_tail: String::new(),
            py_mode,
            probe: None,
            probe_rx: None,
            py_label: String::new(),
            builtin_answers: false,
            shims: None,
            base_path,
            stats: None,
            stats_rx: None,
            python_line: None,
            bar_line: None,
            programs: Arc::new(OnceLock::new()),
            programs_stale: Vec::new(),
            which_cache: HashMap::new(),
            bars: Vec::new(),
            timed: Vec::new(),
            scroll: None,
            view_rows: 24,
            selection: None,
            prompt: Prompt::Ok,
            font_size: FONT_DEFAULT,
            ripples: Vec::new(),
            quit: false,
            last_type: now,
            last_anim: now,
        };
        if opts.python {
            let (tx, rx) = mpsc::channel();
            let (env, waker) = (t.env.clone(), t.waker.clone());
            std::thread::spawn(move || {
                let _ = tx.send(python::probe(&env));
                waker();
            });
            t.probe_rx = Some(rx);
        }
        if opts.stats {
            let (tx, rx) = mpsc::channel();
            let (env, waker) = (t.env.clone(), t.waker.clone());
            std::thread::spawn(move || {
                let _ = tx.send(stats::gather(&env));
                waker();
            });
            t.stats_rx = Some(rx);
        }
        t.scan_programs();
        t.banner();
        t
    }

    fn scan_programs(&mut self) {
        let slot = Arc::new(OnceLock::new());
        let (out, env) = (slot.clone(), self.env.clone());
        std::thread::spawn(move || {
            let _ = out.set(sys::path_programs(&env));
        });
        if let Some(old) = self.programs.get() {
            self.programs_stale = old.clone();
        }
        self.programs = slot;
    }

    fn programs(&self) -> &[String] {
        self.programs.get().map_or(&self.programs_stale, |v| v.as_slice())
    }

    pub fn short_cwd(&self) -> String {
        tilde(&self.cwd)
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn history(&self) -> &[String] {
        &self.history
    }

    fn say(&mut self, text: impl Into<String>, color: ansi::Color) {
        self.tw.push(text, Style::new(color));
    }
    fn out(&mut self, text: impl Into<String>) {
        self.tw.push(text, Style::default());
    }

    // ── banner ───────────────────────────────────────────────

    fn logo(&mut self) {
        let width = LOGO.iter().map(|l| l.chars().count()).max().unwrap_or(1);
        for (li, line) in LOGO.iter().enumerate() {
            for (ci, ch) in line.chars().enumerate() {
                let t = (ci as f32 / (width.max(2) - 1) as f32 * 0.9 + li as f32 * 0.05).min(1.0);
                let color = ansi::mix(ansi::TEAL, ansi::VIOLET, t);
                self.buf.write(ch.encode_utf8(&mut [0; 4]), Style::new(color));
            }
            self.buf.write("\n", Style::default());
        }
        self.buf.write("\n", Style::default());
    }

    fn banner(&mut self) {
        self.logo();
        let hour: u32 = chrono::Local::now().format("%H").to_string().parse().unwrap_or(12);
        let greeting = match hour {
            5..=11 => "Good morning",
            12..=17 => "Good afternoon",
            18..=22 => "Good evening",
            _ => "Working late",
        };
        let first = self.buf.last_line();
        self.say(format!("{greeting}, {}.\n\n", sys::user_name()), ansi::TEAL);
        let row = |k: &str, v: String| format!("  {k:<9} {v}\n");
        let system = format!("{} · {}", stats::system_name(), std::env::consts::ARCH);
        self.say(row("system", system), ansi::MUTED);
        self.python_line = Some(first + 3);
        let py = if self.probe_rx.is_some() {
            "…".into()
        } else {
            "not checked".into()
        };
        self.say(row("python", py), ansi::MUTED);
        self.say(row("host", sys::host_name()), ansi::MUTED);
        self.say(row("cwd", self.short_cwd()), ansi::MUTED);
        self.say("\n", ansi::DIM);
        self.bar_line = Some(first + 7);
        for name in ["cpu", "gpu", "ram"] {
            let text = if self.stats_rx.is_some() { "…" } else { "n/a" };
            self.say(row(name, text.into()), ansi::MUTED);
        }
        let now = chrono::Local::now().format("%A, %B %d %Y · %H:%M");
        self.say(format!("\n  {now}\n\n"), ansi::DIM);
        self.say(
            "Type 'help' for commands · Tab or → accepts the grey suggestion, else Tab completes.\n\n",
            ansi::DIM,
        );
    }

    fn fill_banner(&mut self) -> bool {
        if !self.tw.is_idle() {
            return false;
        }
        let mut changed = false;
        if let (Some(line), false) = (self.python_line, self.py_label.is_empty()) {
            let text = format!("  {:<9} {}", "python", self.py_label);
            self.buf.replace_line(line, &[(&text, Style::new(ansi::MUTED))]);
            self.python_line = None;
            changed = true;
        }
        if let (Some(line), Some(s)) = (self.bar_line, self.stats) {
            for (i, (name, value)) in [("cpu", s.cpu), ("gpu", s.gpu), ("ram", s.ram)].into_iter().enumerate() {
                const W: usize = 14;
                let label = format!("  {name:<9} ");
                let dim = Style::new(0x3a4450);
                let muted = Style::new(ansi::MUTED);
                match value {
                    Some(v) => {
                        let p = v.clamp(0.0, 100.0);
                        let filled = (W as f32 * p / 100.0).round() as usize;
                        let color = if p < 60.0 {
                            ansi::TEAL
                        } else if p < 85.0 {
                            0xe0b050
                        } else {
                            ansi::RED
                        };
                        let (full, rest) = ("█".repeat(filled), "░".repeat(W - filled));
                        let pct = format!(" {p:5.1}%");
                        let runs = [
                            (label.as_str(), muted),
                            ("[", dim),
                            (&full, Style::new(color)),
                            (&rest, dim),
                            ("]", dim),
                            (&pct, muted),
                        ];
                        self.buf.replace_line(line + i as u64, &runs);
                    }
                    None => {
                        let empty = format!("[{}]   n/a", "·".repeat(W));
                        self.buf
                            .replace_line(line + i as u64, &[(&label, muted), (&empty, dim)]);
                    }
                }
            }
            self.bar_line = None;
            changed = true;
        }
        changed
    }

    // ── Python ───────────────────────────────────────────────

    /// Write the helper commands for the current mode and put them on PATH.
    fn apply_python(&mut self) {
        let Some(probe) = self.probe.as_mut() else { return };
        if probe.builtin.is_none() {
            // it may have been downloaded since the start
            probe.builtin = python::installed().and_then(|p| python::version_of(&p, &self.env).map(|v| (p, v)));
        }
        let plan: Plan = python::decide(self.py_mode, probe);
        self.shims = None;
        let mut search = self.env.clone();
        search.set("PATH", &self.base_path);
        let tools: Vec<&str> = if cfg!(windows) {
            LINUX_CMDS
                .iter()
                .copied()
                .filter(|t| tools::is_tool(t) && !CMD_BUILTINS.contains(t) && sys::which(t, &search).is_none())
                .collect()
        } else {
            Vec::new()
        };
        let mut path = self.base_path.clone();
        if let Ok(exe) = std::env::current_exe() {
            match Shims::create(&plan, &exe, &tools) {
                Ok(Some(shims)) => {
                    let dirs = std::iter::once(shims.0.clone()).chain(std::env::split_paths(&self.base_path));
                    if let Ok(joined) = std::env::join_paths(dirs) {
                        path = joined.to_string_lossy().into_owned();
                        self.shims = Some(shims);
                    }
                }
                Ok(None) => {}
                Err(e) => self.say(format!("could not write the python helpers: {e}\n"), ansi::RED),
            }
        }
        self.env.set("PATH", &path);
        self.py_label = plan.label;
        self.builtin_answers = !plan.builtin.is_empty();
        self.which_cache.clear();
        self.scan_programs();
    }

    fn poll_probe(&mut self, wait: Option<Duration>) -> bool {
        let Some(rx) = &self.probe_rx else { return false };
        let got = match wait {
            Some(t) => rx.recv_timeout(t).ok(),
            None => rx.try_recv().ok(),
        };
        match got {
            Some(p) => {
                self.probe = Some(p);
                self.probe_rx = None;
                self.apply_python();
                true
            }
            None => false,
        }
    }

    fn pyruntime(&mut self, arg: &str) {
        let arg = arg.trim().to_ascii_lowercase();
        if arg == "download" {
            if let Ok(exe) = std::env::current_exe() {
                self.shell(&format!("\"{}\" --fancy-py --version", exe.display()));
            }
            return;
        }
        if !arg.is_empty() {
            let Some(mode) = Mode::parse(&arg) else {
                self.say("  usage: pyruntime [auto|host|builtin|download]\n\n", ansi::RED);
                return;
            };
            self.py_mode = mode;
        }
        self.apply_python();
        let label = if self.py_label.is_empty() {
            "not checked".to_string()
        } else {
            self.py_label.clone()
        };
        self.say(format!("  python    {label}\n"), ansi::MUTED);
        self.say(
            format!("  mode      {}   (auto · host · builtin)\n", self.py_mode.name()),
            ansi::DIM,
        );
        let mut lines = Vec::new();
        for (_, path, v) in self.probe.iter().flat_map(|p| &p.host) {
            let line = format!("  host      {}  {}\n", python::show(*v), path.display());
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        if lines.is_empty() {
            lines.push("  host      no Python found on PATH\n".into());
        }
        for l in lines {
            self.say(l, ansi::DIM);
        }
        if arg.is_empty() {
            self.say(
                "  host = this machine's Python and packages · builtin = the portable one · download = fetch it now\n",
                ansi::DIM,
            );
        }
        self.out("\n");
    }

    /// `script.py args` -> `python script.py args` (no file association or exec bit needed).
    fn script_command(&self, text: String) -> String {
        match sys::split_args(&text).first() {
            Some(a) => {
                let l = a.to_ascii_lowercase();
                if (l.ends_with(".py") || l.ends_with(".pyw")) && sys::resolve_path(&self.cwd, a).is_file() {
                    format!("python {text}")
                } else {
                    text
                }
            }
            None => text,
        }
    }

    // ── history and suggestions ──────────────────────────────

    fn remember(&mut self, cmd: &str) {
        if self.history.last().map(String::as_str) != Some(cmd) {
            self.history.push(cmd.to_string());
            if let Some(path) = &self.history_file {
                let _ = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(path)
                    .and_then(|mut f| writeln!(f, "{cmd}"));
            }
        }
        self.hist_idx = self.history.len();
        self.hist_prefix = None;
    }

    /// Up / Down: walk the entries that start with what was typed.
    fn history_step(&mut self, up: bool) {
        if self.history.is_empty() {
            return;
        }
        if self.hist_prefix.is_none() {
            self.hist_prefix = Some(self.input.text());
            self.hist_idx = self.history.len();
        }
        let prefix = self.hist_prefix.clone().unwrap_or_default();
        let current = self.input.text();
        let fits = |c: &String| c.starts_with(&prefix) && *c != current;
        let found = if up {
            self.history[..self.hist_idx].iter().rposition(fits)
        } else {
            if self.hist_idx >= self.history.len() {
                return;
            }
            let from = self.hist_idx + 1;
            Some(
                self.history[from..]
                    .iter()
                    .position(fits)
                    .map_or(self.history.len(), |i| i + from),
            )
        };
        let Some(i) = found else { return };
        self.hist_idx = i;
        let text = self.history.get(i).cloned().unwrap_or(prefix);
        self.input.set_text(&text);
        // back at what was typed: offer the suggestion again
        self.suggest = i >= self.history.len();
    }

    fn reverse_search(&mut self) {
        match &mut self.search {
            Some((matches, i)) => *i = (*i + matches.len() - 1) % matches.len(),
            None => {
                let q = self.input.text().trim().to_lowercase();
                if q.is_empty() {
                    return;
                }
                let matches: Vec<String> = self
                    .history
                    .iter()
                    .filter(|c| c.to_lowercase().contains(&q))
                    .cloned()
                    .collect();
                if matches.is_empty() {
                    return;
                }
                let last = matches.len() - 1;
                self.search = Some((matches, last));
            }
        }
        if let Some((matches, i)) = &self.search {
            let text = matches[*i].clone();
            self.input.set_text(&text);
            self.suggest = false;
        }
    }

    /// The grey text after the cursor.
    pub fn ghost(&self) -> String {
        if self.suggest && self.input.at_end() && self.input.selection().is_none() && !self.busy() {
            suggest_from_history(&self.history, &self.input.text())
        } else {
            String::new()
        }
    }

    /// Is the first word something that will not be found? (The input turns red.)
    pub fn command_unknown(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        let text = self.input.text();
        let t = text.trim_start();
        let Some(first) = t.split_whitespace().next() else {
            return false;
        };
        // paths, environment variables, history expansion, ...
        if first.starts_with(['!', '-'])
            || first.contains(['/', '\\', ':', '.', '~', '"', '\'', '=', '$', '%', '|', '&', '(', '{'])
        {
            return false;
        }
        let lower = first.to_lowercase();
        if !t.contains(' ') {
            // still typing the first word: a prefix is enough
            let starts = |c: &str| c.to_lowercase().starts_with(&lower);
            return !(KNOWN_CMDS.iter().chain(&LINUX_CMDS).any(|c| starts(c))
                || self.aliases.keys().any(|a| starts(a))
                || (cfg!(windows) && WIN_CMDS.iter().any(|c| starts(c)))
                || self.programs().iter().any(|p| starts(p))
                || self.programs.get().is_none());
        }
        !self.command_exists(first)
    }

    fn command_exists(&mut self, name: &str) -> bool {
        let lower = name.to_lowercase();
        if KNOWN_CMDS.contains(&lower.as_str())
            || self.aliases.contains_key(name)
            || LINUX_CMDS.contains(&lower.as_str())
            || (cfg!(windows) && WIN_CMDS.contains(&lower.as_str()))
        {
            return true;
        }
        if let Some(&known) = self.which_cache.get(name) {
            return known;
        }
        // shell keywords are commands too
        let keyword = [
            "for", "if", "while", "case", "exec", "source", "test", "true", "false", "set", "read", "[", "time",
            "command", "eval", "wait", "kill", "umask", "ulimit",
        ]
        .contains(&name);
        let found = keyword || sys::which(name, &self.env).is_some();
        self.which_cache.insert(name.to_string(), found);
        found
    }

    // ── completion ───────────────────────────────────────────

    pub fn complete_command(&self, prefix: &str) -> Vec<String> {
        let lower = prefix.to_lowercase();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        let starts = |c: &str| c.to_lowercase().starts_with(&lower);
        let mut add = |c: &str| {
            if starts(c) && seen.insert(c.to_lowercase()) {
                out.push(c.to_string());
            }
        };
        KNOWN_CMDS.iter().for_each(|c| add(c));
        if !prefix.is_empty() {
            if cfg!(windows) {
                LINUX_CMDS.iter().filter(|c| tools::is_tool(c)).for_each(|c| add(c));
            }
            self.aliases.keys().for_each(|c| add(c));
            self.programs().iter().for_each(|c| add(c));
        }
        out.sort_by_cached_key(|s| s.to_lowercase());
        out
    }

    pub fn complete_path(&self, prefix: &str) -> Vec<String> {
        // the part up to the last separator stays as typed
        let cut = prefix.rfind(['/', std::path::MAIN_SEPARATOR]).map_or(0, |i| i + 1);
        let (dir_part, base) = prefix.split_at(cut);
        let dir = if dir_part.is_empty() {
            self.cwd.clone()
        } else {
            sys::resolve_path(&self.cwd, dir_part)
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let base_lower = base.to_lowercase();
        let hidden = base.starts_with('.');
        let mut out: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.to_lowercase().starts_with(&base_lower) || (name.starts_with('.') && !hidden) {
                    return None;
                }
                let slash = if dir.join(&name).is_dir() { "/" } else { "" };
                Some(format!("{dir_part}{name}{slash}"))
            })
            .collect();
        out.sort_by_cached_key(|s| s.to_lowercase());
        out
    }

    fn accept_suggestion(&mut self) {
        let text = self.input.text() + &self.ghost();
        self.input.set_text(&text);
    }

    fn tab_complete(&mut self) {
        let before = self.input.before_cursor();
        if before.is_empty() {
            return;
        }
        let after = self.input.after_cursor();
        let (start, current) = last_word(&before);
        let first = before[..start].trim().is_empty();
        let mut candidates = if first && !current.contains(['/', '\\']) {
            self.complete_command(&current)
        } else {
            self.complete_path(&current)
        };
        let command = before.split_whitespace().next().unwrap_or("").to_lowercase();
        if !first && matches!(command.as_str(), "cd" | "rmdir") {
            candidates.retain(|c| c.ends_with('/'));
        }
        if candidates.is_empty() {
            return;
        }
        let replacement = if candidates.len() == 1 {
            let mut c = candidates[0].clone();
            if c.contains(' ') {
                c = format!("\"{c}\"");
            }
            if first && c == current {
                c.push(' ');
            }
            c
        } else {
            let n = common_prefix_ci(&candidates);
            if n > current.chars().count() {
                let tail: String = candidates[0].chars().take(n).skip(current.chars().count()).collect();
                let c = format!("{current}{tail}");
                if c.contains(' ') {
                    format!("\"{c}") // still open: more to type
                } else {
                    c
                }
            } else {
                let items: Vec<_> = candidates.into_iter().take(400).map(|c| (c, ansi::VIOLET)).collect();
                let mut sink = TwSink {
                    tw: &mut self.tw,
                    cols: self.buf.cols(),
                };
                tools::write_columns(&mut sink, &items, 2);
                self.follow();
                return;
            }
        };
        let text = format!("{}{replacement}", &before[..start]);
        let cursor = text.chars().count();
        self.input.set(&format!("{text}{after}"), cursor);
    }

    // ── scrolling and selection ──────────────────────────────

    pub fn follow(&mut self) {
        self.scroll = None;
    }

    /// First visible row, counted from the top of the scrollback.
    pub fn scroll_top(&self) -> usize {
        let max = self.buf.total_rows().saturating_sub(self.view_rows);
        match self.scroll {
            Some((line, sub)) => self.buf.row_of(line, sub).min(max),
            None => max,
        }
    }

    pub fn scroll_to(&mut self, row: usize) {
        let max = self.buf.total_rows().saturating_sub(self.view_rows);
        self.scroll = if row >= max { None } else { Some(self.buf.locate(row)) };
    }

    pub fn scroll_by(&mut self, rows: i64) {
        let top = self.scroll_top() as i64 + rows;
        self.scroll_to(top.max(0) as usize);
    }

    pub fn selected_output(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let s = self.buf.text_between(a, b);
        (!s.is_empty()).then_some(s)
    }

    fn clear_screen(&mut self) {
        self.tw.discard();
        self.buf.clear();
        self.selection = None;
        self.python_line = None;
        self.bar_line = None;
        self.follow();
    }

    // ── keys ─────────────────────────────────────────────────

    /// Text typed (or committed by an input method).
    pub fn text_input(&mut self, s: &str) {
        self.search = None;
        self.input.insert(s);
        self.edited();
    }

    fn edited(&mut self) {
        self.hist_prefix = None;
        self.hist_idx = self.history.len();
        self.suggest = true;
    }

    pub fn paste(&mut self) {
        if let Some(t) = self.clipboard.get() {
            let t = t.trim_end_matches(['\r', '\n']).to_string();
            self.text_input(&t);
        }
    }

    pub fn copy(&mut self) -> bool {
        if let Some(s) = self.selected_output() {
            self.clipboard.set(&s);
            self.selection = None;
            true
        } else if let Some(s) = self.input.selected_text() {
            self.clipboard.set(&s);
            true
        } else {
            false
        }
    }

    pub fn key(&mut self, key: Key, m: Mods) {
        if m.ctrl && key == Key::Char('r') {
            return self.reverse_search();
        }
        self.search = None;
        let before = self.input.text();
        let changes_history_position = !matches!(key, Key::Up | Key::Down);
        self.handle_key(key, m);
        if changes_history_position && self.input.text() != before {
            self.edited();
        }
    }

    fn handle_key(&mut self, key: Key, m: Mods) {
        let plain = !m.ctrl && !m.alt && !m.shift;
        if m.ctrl {
            match key {
                Key::Char('c') => {
                    if self.copy() || m.shift {
                        return;
                    }
                    if let Some(job) = &mut self.job {
                        job.kill();
                        self.killed_at.get_or_insert_with(Instant::now);
                        self.say("^C\n", ansi::RED);
                    } else if !self.input.is_empty() {
                        let line = format!("{} λ {}^C\n", self.short_cwd(), self.input.text());
                        self.say(line, ansi::DIM);
                        self.input.clear();
                    }
                    return;
                }
                Key::Char('v') => return self.paste(),
                Key::Char('x') => {
                    if let Some(s) = self.input.selected_text() {
                        self.clipboard.set(&s);
                        self.input.cut();
                    }
                    return;
                }
                Key::Insert => {
                    self.copy();
                    return;
                }
                Key::Char('a') => return self.input.select_all(),
                Key::Char('z') => return if m.shift { self.input.redo() } else { self.input.undo() },
                Key::Char('y') => return self.input.redo(),
                Key::Char('l') => return self.clear_screen(),
                Key::Char('u') => return self.input.clear(),
                Key::Char('w') => return self.input.delete_word_back(),
                Key::Char('k') => return self.input.kill_to_end(),
                Key::Char('d') => {
                    if self.input.is_empty() {
                        match &mut self.job {
                            Some(job) => job.close_stdin(), // EOF
                            None => self.quit = true,
                        }
                    }
                    return;
                }
                Key::Char('+' | '=') => return self.font_size = (self.font_size + 1).min(24),
                Key::Char('-' | '_') => return self.font_size = (self.font_size - 1).max(8),
                Key::Char('0') => return self.font_size = FONT_DEFAULT,
                _ => {}
            }
        }
        match key {
            Key::Enter => self.submit(),
            Key::Escape if plain => self.input.clear(),
            Key::Insert if m.shift => self.paste(),
            Key::PageUp => self.scroll_by(-(self.view_rows.max(2) as i64 - 1)),
            Key::PageDown => self.scroll_by(self.view_rows.max(2) as i64 - 1),
            // accept the grey suggestion; Shift+Tab completes file names instead
            Key::Right | Key::End if plain && !self.ghost().is_empty() => self.accept_suggestion(),
            Key::Tab if !m.shift && !self.ghost().is_empty() => self.accept_suggestion(),
            Key::Up => self.history_step(true),
            Key::Down => self.history_step(false),
            Key::Tab => self.tab_complete(),
            Key::Left => self.input.left(m.ctrl || m.alt, m.shift),
            Key::Right => self.input.right(m.ctrl || m.alt, m.shift),
            Key::Home => self.input.home(m.shift),
            Key::End => self.input.end(m.shift),
            Key::Backspace => self.input.backspace(m.ctrl || m.alt),
            Key::Delete => self.input.delete(m.ctrl),
            _ => {}
        }
    }

    // ── running commands ─────────────────────────────────────

    fn expand_history(&self, text: &str) -> String {
        let n = self.history.len();
        let entry = if text == "!!" {
            self.history.last()
        } else if let Some(k) = text.strip_prefix("!-").and_then(|d| d.parse::<usize>().ok()) {
            (1..=n).contains(&k).then(|| &self.history[n - k])
        } else if let Some(k) = text.strip_prefix('!').and_then(|d| d.parse::<usize>().ok()) {
            (1..=n).contains(&k).then(|| &self.history[k - 1])
        } else {
            None
        };
        entry.cloned().unwrap_or_else(|| text.to_string())
    }

    pub fn submit(&mut self) {
        let raw = self.input.text();
        // a command is running: Enter feeds its stdin
        if let Some(job) = &self.job {
            if job.external {
                job.send_line(&raw);
                self.input.reset();
                self.follow();
                self.say(format!("{raw}\n"), ansi::MUTED);
            }
            return;
        }
        if raw.trim().is_empty() {
            self.input.reset();
            return;
        }
        self.ripples.push(Ripple::Submit(raw.clone()));

        let command = self.expand_history(raw.trim());
        let mut text = command.clone();
        let first = text.split_whitespace().next().unwrap_or("").to_string();
        if !KNOWN_CMDS.contains(&first.as_str()) {
            if let Some(a) = self.aliases.get(&first) {
                text = format!("{a}{}", &text[first.len()..]);
            }
        }
        let text = self.script_command(text);

        self.input.reset();
        self.edited();
        self.remember(&command);
        self.follow();
        self.selection = None;
        let cwd = format!("{} ", self.short_cwd());
        self.say(cwd, ansi::FAINT);
        self.say("λ ", ansi::TEAL);
        self.say(format!("{command}\n"), 0xe4eef5);
        self.execute(&text);
    }

    fn execute(&mut self, text: &str) {
        let (word, rest) = match text.split_once(char::is_whitespace) {
            Some((w, r)) => (w, r.trim()),
            None => (text, ""),
        };
        // pipes, redirects and `&&` are the shell's business (cd and friends stay here)
        let piped = sys::has_shell_operators(text);
        match word {
            "help" | "?" if rest.is_empty() => self.say(HELP, ansi::DIM),
            "clear" if rest.is_empty() => self.clear_screen(),
            "exit" if rest.is_empty() => self.quit = true,
            "pwd" if rest.is_empty() => self.out(format!("{}\n\n", self.cwd.display())),
            "history" if rest.is_empty() => {
                if self.history.is_empty() {
                    self.say("  (empty)\n\n", ansi::DIM);
                } else {
                    let all: String = self
                        .history
                        .iter()
                        .enumerate()
                        .map(|(i, c)| format!("  {:4}  {c}\n", i + 1))
                        .collect();
                    self.out(all + "\n");
                }
            }
            "pyruntime" => self.pyruntime(rest),
            "alias" if rest.is_empty() => {
                if self.aliases.is_empty() {
                    self.say("  (none)\n\n", ansi::DIM);
                } else {
                    let all: String = self.aliases.iter().map(|(k, v)| format!("  {k}='{v}'\n")).collect();
                    self.out(all + "\n");
                }
            }
            "alias" => match rest.split_once('=') {
                Some((k, v)) => {
                    let (k, v) = (k.trim().to_string(), v.trim().trim_matches(['"', '\'']).to_string());
                    self.say(format!("  alias {k}={v}\n\n"), ansi::DIM);
                    self.aliases.insert(k, v);
                }
                None => self.say("  usage: alias name=value\n\n", ansi::RED),
            },
            "export" if !rest.is_empty() => match rest.split_once('=') {
                Some((k, v)) if !k.trim().is_empty() => {
                    let (k, v) = (k.trim().to_string(), v.trim().trim_matches(['"', '\'']).to_string());
                    self.env.set(&k, &v);
                    if k.eq_ignore_ascii_case("PATH") {
                        self.base_path = v.clone();
                        self.apply_python();
                        self.which_cache.clear();
                        self.scan_programs();
                    }
                    self.say(format!("  export {k}={v}\n\n"), ansi::DIM);
                }
                _ => self.say("  usage: export KEY=VALUE\n\n", ansi::RED),
            },
            "unset" if !rest.is_empty() => {
                self.env.remove(rest);
                self.say(format!("  unset {rest}\n\n"), ansi::DIM);
            }
            ".." | "..." | "~" | "-" if rest.is_empty() => self.change_dir(word),
            _ if word.eq_ignore_ascii_case("cd") && !piped => {
                self.change_dir(if rest.is_empty() { "~" } else { rest });
            }
            "demo" if rest.is_empty() => self.demo(),
            "echo" if !piped => self.out(format!("{}\n\n", text.get(5..).unwrap_or(""))),
            _ => {
                if piped || !self.try_tool(text) {
                    self.shell(text);
                }
            }
        }
    }

    fn change_dir(&mut self, target: &str) {
        let new = match target {
            "-" => match &self.prev_cwd {
                Some(p) if p.is_dir() => {
                    let p = p.clone();
                    self.out(format!("{}\n\n", p.display()));
                    p
                }
                _ => return self.say("cd: OLDPWD not set\n\n", ansi::RED),
            },
            "..." => sys::resolve_path(&self.cwd, "../.."),
            _ => sys::resolve_path(&self.cwd, target),
        };
        if new.is_dir() {
            if new != self.cwd {
                self.prev_cwd = Some(std::mem::replace(&mut self.cwd, new));
            }
        } else {
            self.say(format!("cd: no such directory: {target}\n\n"), ansi::RED);
        }
    }

    /// Run a built-in Linux tool, unless the system has its own.
    fn try_tool(&mut self, text: &str) -> bool {
        let args = sys::split_args(text);
        let Some(name) = args.first().map(String::as_str) else {
            return false;
        };
        if !tools::is_tool(name) {
            return false;
        }
        // our own helper commands do not count as "the system has one"
        let mut search = self.env.clone();
        search.set("PATH", &self.base_path);
        let system = sys::which(name, &search).is_some();
        if system {
            // `find` and `tree` mean the friendly versions here (Windows has different tools
            // under these names), unless options are used that only the real ones know
            let simple = match name {
                "find" => args[1..].iter().all(|a| !a.starts_with('-') || a == "-name"),
                "tree" => args[1..].iter().all(|a| !a.starts_with('-') || a.starts_with("-L")),
                _ => false,
            };
            if !simple {
                return false;
            }
        }
        self.job = Some(shell::spawn_tool(
            args,
            &self.cwd,
            &self.env,
            self.buf.cols(),
            self.waker.clone(),
        ));
        self.job_started = Instant::now();
        self.killed_at = None;
        true
    }

    fn shell(&mut self, line: &str) {
        // the helper commands must exist first
        self.poll_probe(Some(Duration::from_secs(6)));
        self.ansi.reset();
        self.out_tail.clear();
        match shell::spawn(line, &self.cwd, &self.env, self.waker.clone()) {
            Ok(job) => {
                self.job = Some(job);
                self.job_started = Instant::now();
                self.killed_at = None;
            }
            Err(e) => {
                self.say(format!("[error] {e}\n\n"), ansi::RED);
                self.prompt = Prompt::Failed;
            }
        }
    }

    fn job_done(&mut self, code: i32) {
        let Some(job) = self.job.take() else { return };
        self.killed_at = None;
        let killed = job.was_killed() || code == 130;
        if !job.external {
            if killed {
                self.out("\n");
            }
            return;
        }
        let elapsed = self.job_started.elapsed().as_secs_f64();
        self.prompt = if code == 0 { Prompt::Ok } else { Prompt::Failed };
        self.tw.ensure_newline();
        if code == 0 {
            if elapsed >= 1.0 {
                self.say(format!("✓ {}\n", format_elapsed(elapsed)), 0x2f9d8f);
            }
        } else {
            let label = if killed {
                "✗ interrupted".to_string()
            } else {
                format!("✗ exit {code}")
            };
            self.say(format!("{label} · {}\n", format_elapsed(elapsed)), ansi::RED);
            if !killed {
                self.ripples.push(Ripple::Error);
                self.python_hint();
            }
        }
        self.out("\n");
    }

    fn python_hint(&mut self) {
        let has_host = self.probe.as_ref().is_some_and(|p| !p.host.is_empty());
        if self.builtin_answers
            && has_host
            && self.py_mode != Mode::Host
            && (self.out_tail.contains("No module named") || self.out_tail.contains("ModuleNotFoundError"))
        {
            self.say(
                "hint: the built-in Python lacks that module · 'pyruntime host' switches python / py \
                 to the Python installed on this machine\n",
                ansi::MUTED,
            );
        }
    }

    fn demo(&mut self) {
        self.say("Running demo…\n", ansi::VIOLET);
        let now = Instant::now();
        for (v, ms) in [(10., 0), (25., 300), (45., 600), (70., 900), (90., 1200), (100., 1500)] {
            self.timed.push((now + Duration::from_millis(ms), Timed::Progress(v)));
        }
        self.timed.push((now + Duration::from_millis(1900), Timed::DemoDone));
    }

    // ── time ─────────────────────────────────────────────────

    fn accept(&mut self, event: Event) {
        match event {
            Event::Raw(text) => {
                let mut cut = self.out_tail.len().saturating_sub(3000);
                while !self.out_tail.is_char_boundary(cut) {
                    cut += 1;
                }
                self.out_tail.drain(..cut);
                self.out_tail.push_str(&text);
                for (t, s) in self.ansi.feed(&text) {
                    self.tw.push(t, s);
                }
            }
            Event::Styled(parts) => {
                for (t, s) in parts {
                    self.tw.push(t, s);
                }
            }
            Event::Done(code) => self.job_done(code),
        }
    }

    /// Move everything forward to `now`. Returns true if the screen changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.poll_probe(None);

        // output of the running command, for at most a few milliseconds per round
        let start = Instant::now();
        while let Some(event) = self.job.as_ref().and_then(Job::try_recv) {
            self.accept(event);
            changed = true;
            if self.tw.pending() > 4000 {
                self.tw.flush(&mut self.buf);
            }
            if start.elapsed() > Duration::from_millis(8) {
                (self.waker)(); // there is more: come back after drawing
                break;
            }
        }
        // a process that escaped the kill must not leave the prompt stuck
        if self.killed_at.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            self.job_done(130);
            changed = true;
        }

        if let Some(s) = self.stats_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.stats = Some(s);
            self.stats_rx = None;
        }

        if self.tw.is_idle() {
            self.last_type = now;
        } else {
            let steps = (now.saturating_duration_since(self.last_type).as_micros() / TYPE_STEP.as_micros()).min(8);
            if steps > 0 {
                for _ in 0..steps {
                    self.tw.tick(&mut self.buf);
                }
                self.last_type = now;
                changed = true;
            }
        }
        changed |= self.fill_banner();

        // demo and progress bars
        let mut i = 0;
        while i < self.timed.len() {
            if self.timed[i].0 > now {
                i += 1;
                continue;
            }
            match self.timed.remove(i).1 {
                Timed::Progress(v) => match self.bars.iter_mut().find(|b| b.name == "progress") {
                    Some(b) => b.target = v,
                    None => self.bars.push(Bar {
                        name: "progress".into(),
                        value: 0.0,
                        target: v,
                    }),
                },
                Timed::DemoDone => self.say("✓ demo complete\n\n", ansi::TEAL),
            }
            changed = true;
        }
        if self.bars.iter().any(|b| b.value != b.target) {
            if now.saturating_duration_since(self.last_anim) >= ANIM_STEP {
                for b in &mut self.bars {
                    let d = b.target - b.value;
                    if d.abs() <= 0.15 {
                        b.value = b.target;
                    } else {
                        b.value += d * 0.18;
                    }
                }
                self.last_anim = now;
                changed = true;
            }
        } else {
            self.last_anim = now;
        }
        changed
    }

    /// When `tick` wants to be called again (job output wakes the loop by itself).
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut at = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        if !self.tw.is_idle() {
            at(now + TYPE_STEP);
        }
        if self.bars.iter().any(|b| b.value != b.target) {
            at(now + ANIM_STEP);
        }
        for (t, _) in &self.timed {
            at(*t);
        }
        if self.killed_at.is_some() {
            at(now + Duration::from_millis(100));
        }
        next
    }

    /// Stop whatever is running (the window is closing).
    pub fn shutdown(&mut self) {
        if let Some(job) = &mut self.job {
            job.kill();
        }
        self.shims = None; // removes the helper folder
    }
}

/// Columns written straight into the typewriter queue.
struct TwSink<'a> {
    tw: &'a mut Typewriter,
    cols: usize,
}
impl tools::Sink for TwSink<'_> {
    fn write(&mut self, text: &str, style: Style) {
        self.tw.push(text, style);
    }
    fn cols(&self) -> usize {
        self.cols
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(dir: &Path) -> Terminal {
        let mut t = Terminal::new(Options::headless(dir));
        t.buf.set_cols(100);
        settle(&mut t);
        t
    }

    fn settle(t: &mut Terminal) {
        let start = Instant::now();
        while t.busy() || !t.tw.is_idle() {
            t.tick(Instant::now());
            t.tw.flush(&mut t.buf);
            std::thread::sleep(Duration::from_millis(2));
            assert!(start.elapsed() < Duration::from_secs(20), "never settled");
        }
    }

    fn run(t: &mut Terminal, line: &str) -> String {
        t.buf.clear();
        t.input.set_text(line);
        t.submit();
        settle(t);
        t.buf.dump()
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ft-term-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Sub Dir")).unwrap();
        std::fs::write(d.join("alpha.txt"), "hello\nworld\n").unwrap();
        d.canonicalize().unwrap()
    }

    #[test]
    fn banner() {
        let d = scratch("banner");
        let t = term(&d);
        let text = t.buf.dump();
        assert!(text.contains("╔═╗"));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[7].starts_with("  python"), "{lines:#?}");
        assert!(lines[11].starts_with("  cpu"), "{lines:#?}");
    }

    #[test]
    fn builtins() {
        let d = scratch("builtins");
        let mut t = term(&d);
        assert!(run(&mut t, "echo hi  there").contains("\nhi  there\n"));
        assert!(run(&mut t, "cd 'Sub Dir'").contains("λ cd"));
        assert_eq!(t.cwd, d.join("Sub Dir"));
        run(&mut t, "..");
        assert_eq!(t.cwd, d);
        run(&mut t, "-");
        assert_eq!(t.cwd, d.join("Sub Dir"));
        run(&mut t, "cd ..");
        run(&mut t, "alias greet=echo yo");
        assert!(run(&mut t, "greet").contains("\nyo\n"));
        run(&mut t, "export FANCY_X='a b'");
        assert_eq!(t.env.get("FANCY_X"), Some("a b"));
        run(&mut t, "unset FANCY_X");
        assert_eq!(t.env.get("FANCY_X"), None);
        assert!(run(&mut t, "nothing_here_xyz").contains("✗ exit"));
        assert_eq!(t.prompt, Prompt::Failed);
        assert_eq!(t.ripples.last(), Some(&Ripple::Error));
        run(&mut t, "history");
        assert!(t.history().contains(&"greet".to_string()));
        assert!(run(&mut t, "cd nope").contains("no such directory"));
        assert!(run(&mut t, "help").contains("Ctrl+R search"));
    }

    #[cfg(unix)]
    #[test]
    fn shell_commands_and_pipes() {
        let d = scratch("shell");
        let mut t = term(&d);
        assert!(run(&mut t, "cat alpha.txt | tr a-z A-Z").contains("HELLO\nWORLD\n"));
        assert!(run(&mut t, "echo x > out.file").contains("λ echo"));
        assert_eq!(std::fs::read_to_string(d.join("out.file")).unwrap(), "x\n");
        assert!(run(&mut t, "printf '\\033[31mred\\033[0m'").contains("\nred\n"));
    }

    #[test]
    fn tab_takes_the_suggestion() {
        let d = scratch("tab_suggestion");
        std::fs::create_dir(d.join("music")).unwrap();
        std::fs::write(d.join("my_file.txt"), "").unwrap();
        let mut t = term(&d);
        let tab = Mods::default();
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        t.history = vec!["cd movies".into()];

        t.text_input("cd m");
        assert_eq!(t.ghost(), "ovies");
        t.key(Key::Tab, tab);
        assert_eq!(t.input.text(), "cd movies");

        // Shift+Tab leaves the suggestion and completes; after `cd` only folders count
        t.input.clear();
        t.text_input("cd m");
        t.key(Key::Tab, shift);
        assert_eq!(t.input.text(), "cd music/");

        // without a suggestion Tab completes as before
        t.history.clear();
        t.input.clear();
        t.text_input("cat my");
        t.key(Key::Tab, tab);
        assert_eq!(t.input.text(), "cat my_file.txt");
    }

    #[test]
    fn history_navigation_search_and_suggestion() {
        let d = scratch("history");
        let mut t = term(&d);
        for c in ["echo one", "pwd", "echo two"] {
            run(&mut t, c);
        }
        let k = |t: &mut Terminal, key| t.key(key, Mods::default());
        t.text_input("echo");
        assert_eq!(t.ghost(), " two");
        k(&mut t, Key::Up);
        assert_eq!(t.input.text(), "echo two");
        k(&mut t, Key::Up);
        assert_eq!(t.input.text(), "echo one");
        k(&mut t, Key::Up);
        assert_eq!(t.input.text(), "echo one");
        k(&mut t, Key::Down);
        k(&mut t, Key::Down);
        assert_eq!(t.input.text(), "echo");
        k(&mut t, Key::Right);
        assert_eq!(t.input.text(), "echo two");
        t.input.set_text("o");
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        t.key(Key::Char('r'), ctrl);
        assert_eq!(t.input.text(), "echo two");
        t.key(Key::Char('r'), ctrl);
        assert_eq!(t.input.text(), "echo one");
        assert!(run(&mut t, "!1").contains("λ echo one"));
        assert!(run(&mut t, "!!").contains("λ echo one"));
    }

    #[test]
    fn completion() {
        let d = scratch("completion");
        let mut t = term(&d);
        let tab = |t: &mut Terminal, s: &str| {
            t.input.set_text(s);
            t.key(Key::Tab, Mods::default());
            t.input.text()
        };
        assert_eq!(tab(&mut t, "cat al"), "cat alpha.txt");
        assert_eq!(tab(&mut t, "cd su"), "cd \"Sub Dir/\"");
        assert_eq!(tab(&mut t, "pyrun"), "pyruntime");
        assert_eq!(tab(&mut t, "pyruntime"), "pyruntime ");
    }

    #[test]
    fn red_input_for_unknown_commands() {
        let d = scratch("unknown");
        let mut t = term(&d);
        while t.programs.get().is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        t.input.set_text("qqqqzz arg");
        assert!(t.command_unknown());
        t.input.set_text("pwd ");
        assert!(!t.command_unknown());
        t.input.set_text("./script");
        assert!(!t.command_unknown());
    }

    #[cfg(unix)]
    #[test]
    fn interrupt_and_stdin() {
        let d = scratch("interrupt");
        let mut t = term(&d);
        t.input.set_text("cat");
        t.submit();
        t.text_input("typed line");
        t.submit();
        t.key(
            Key::Char('d'),
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        );
        settle(&mut t);
        assert_eq!(t.buf.dump().matches("typed line").count(), 2);
        t.input.set_text("sleep 30");
        t.submit();
        assert!(t.busy());
        t.key(
            Key::Char('c'),
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        );
        settle(&mut t);
        assert!(t.buf.dump().contains("✗ interrupted"));
    }
}

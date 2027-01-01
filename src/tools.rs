//! The Linux-style tools (`ls`, `cat`, `grep`, ...). They write into a `Sink`, so the
//! same code serves the terminal window and, on Windows, pipelines such as `ls | findstr x`.

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local};

use crate::ansi::{self, Style};
use crate::buffer::str_cells;
use crate::sys::{self, Env};

pub const LINUX_CMDS: [&str; 24] = [
    "ls",
    "cat",
    "touch",
    "mkdir",
    "rmdir",
    "rm",
    "cp",
    "mv",
    "which",
    "type",
    "whoami",
    "uname",
    "env",
    "date",
    "df",
    "du",
    "head",
    "tail",
    "wc",
    "grep",
    "find",
    "tree",
    "sleep",
    "clear-host",
];

pub fn is_tool(name: &str) -> bool {
    name != "clear-host" && name != "sleep" && LINUX_CMDS.contains(&name)
}

pub trait Sink {
    fn write(&mut self, text: &str, style: Style);
    /// Width available for column layout.
    fn cols(&self) -> usize;
    /// Ctrl+C was pressed.
    fn cancelled(&self) -> bool {
        false
    }
}

pub struct Ctx<'a> {
    pub cwd: PathBuf,
    pub env: &'a Env,
    pub out: &'a mut dyn Sink,
    /// Piped input, when the tool runs inside a pipeline.
    pub stdin: Option<Box<dyn Read + 'a>>,
    /// Running as a program in a pipeline: plain output without the spacing for the window.
    pub pipe: bool,
}

impl Ctx<'_> {
    fn text(&mut self, s: &str) {
        self.out.write(s, Style::default());
    }
    fn color(&mut self, s: &str, c: ansi::Color) {
        self.out.write(s, Style::new(c));
    }
    fn err(&mut self, s: &str) {
        self.color(s, ansi::RED);
    }
    fn resolve(&self, p: &str) -> PathBuf {
        sys::resolve_path(&self.cwd, p)
    }
    fn usage(&mut self, s: &str) -> i32 {
        self.err(&format!("usage: {s}\n\n"));
        2
    }
    /// The blank line after a command's output in the window.
    fn gap(&mut self) {
        if !self.pipe {
            self.text("\n");
        }
    }
    fn finish(&mut self, failed: bool) -> i32 {
        self.gap();
        i32::from(failed)
    }
}

/// Run a tool. Returns the exit status.
pub fn run(name: &str, args: &[String], ctx: &mut Ctx) -> i32 {
    match name {
        "ls" => ls(args, ctx),
        "cat" => cat(args, ctx),
        "touch" => touch(args, ctx),
        "mkdir" => mkdir(args, ctx),
        "rmdir" => rmdir(args, ctx),
        "rm" => rm(args, ctx),
        "cp" => cp(args, ctx),
        "mv" => mv(args, ctx),
        "which" | "type" => which(args, ctx),
        "whoami" => {
            ctx.text(&format!("{}\n", sys::user_name()));
            ctx.finish(false)
        }
        "uname" => uname(args, ctx),
        "env" => {
            let lines: String = ctx.env.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            ctx.text(&lines);
            ctx.finish(false)
        }
        "date" => {
            ctx.text(&format!("{}\n", Local::now().format("%a %b %d %H:%M:%S %Y")));
            ctx.finish(false)
        }
        "df" => df(ctx),
        "du" => du(args, ctx),
        "head" => head_tail(args, ctx, false),
        "tail" => head_tail(args, ctx, true),
        "wc" => wc(args, ctx),
        "grep" => grep(args, ctx),
        "find" => find(args, ctx),
        "tree" => tree(args, ctx),
        _ => {
            ctx.err(&format!("{name}: unknown tool\n"));
            127
        }
    }
}

// ── columns ──────────────────────────────────────────────────

/// Column-major layout like `ls`: (number of rows, column widths).
pub fn layout_columns(widths: &[usize], term_cols: usize, gap: usize) -> (usize, Vec<usize>) {
    let n = widths.len();
    if n == 0 {
        return (0, Vec::new());
    }
    let min = widths.iter().copied().min().unwrap_or(1);
    let upper = n.min((term_cols / (min + gap) + 1).max(1));
    for ncols in (1..=upper).rev() {
        let nrows = n.div_ceil(ncols);
        let colw: Vec<usize> = widths
            .chunks(nrows)
            .map(|c| c.iter().copied().max().unwrap_or(0))
            .collect();
        if ncols == 1 || colw.iter().sum::<usize>() + gap * (colw.len() - 1) <= term_cols {
            return (nrows, colw);
        }
    }
    (n, vec![widths.iter().copied().max().unwrap_or(0)])
}

pub fn write_columns(out: &mut dyn Sink, items: &[(String, ansi::Color)], indent: usize) {
    if items.is_empty() {
        return;
    }
    let gap = 2;
    let widths: Vec<usize> = items.iter().map(|(l, _)| str_cells(l)).collect();
    let (nrows, colw) = layout_columns(&widths, out.cols().saturating_sub(indent), gap);
    for r in 0..nrows {
        out.write(&" ".repeat(indent), Style::default());
        for (c, width) in colw.iter().enumerate() {
            let i = c * nrows + r;
            if i >= items.len() {
                break;
            }
            let (label, color) = &items[i];
            let last = c + 1 == colw.len() || i + nrows >= items.len();
            if last {
                out.write(label, Style::new(*color));
            } else {
                let pad = width + gap - widths[i];
                out.write(&format!("{label}{}", " ".repeat(pad)), Style::new(*color));
            }
        }
        out.write("\n", Style::default());
    }
}

// ── ls ───────────────────────────────────────────────────────

const ARCHIVE: [&str; 9] = ["zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "zst"];
const MEDIA: [&str; 16] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "mp3", "wav", "flac", "ogg", "mp4", "mkv", "mov", "avi",
];
const EXEC: [&str; 7] = ["exe", "bat", "cmd", "ps1", "com", "msi", "sh"];

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

#[cfg(unix)]
fn unix_mode(m: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode()
}

fn ls_item(name: &str, full: &Path, meta: Option<&fs::Metadata>) -> (String, ansi::Color) {
    let Some(m) = meta else {
        return (name.to_string(), ansi::TEXT);
    };
    if m.file_type().is_symlink() {
        let mark = if full.is_dir() { '/' } else { '@' };
        return (format!("{name}{mark}"), ansi::TEAL);
    }
    if m.is_dir() {
        return (format!("{name}/"), 0x5a9fd0);
    }
    let ext = extension(name);
    #[cfg(unix)]
    let runnable = unix_mode(m) & 0o111 != 0;
    #[cfg(not(unix))]
    let runnable = false;
    let color = if name.starts_with('.') {
        ansi::DIM
    } else if ARCHIVE.contains(&ext.as_str()) {
        0xe0b050
    } else if MEDIA.contains(&ext.as_str()) || ext == "webm" {
        0xb08cf0
    } else if EXEC.contains(&ext.as_str()) || runnable {
        0x6fd68f
    } else {
        ansi::TEXT
    };
    (name.to_string(), color)
}

#[cfg(unix)]
fn file_mode(m: &fs::Metadata, _name: &str) -> String {
    let mode = unix_mode(m);
    let ft = m.file_type();
    let kind = if ft.is_symlink() {
        'l'
    } else if ft.is_dir() {
        'd'
    } else {
        '-'
    };
    let mut s = String::from(kind);
    for (shift, special, ch) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = mode >> shift;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        let x = bits & 1 != 0;
        s.push(match (mode & special != 0, x) {
            (true, true) => ch,
            (true, false) => ch.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    s
}

#[cfg(not(unix))]
fn file_mode(m: &fs::Metadata, name: &str) -> String {
    let kind = if m.file_type().is_symlink() {
        'l'
    } else if m.is_dir() {
        'd'
    } else {
        '-'
    };
    let w = if m.permissions().readonly() { '-' } else { 'w' };
    let x = if m.is_dir() || ["exe", "bat", "cmd", "com"].contains(&extension(name).as_str()) {
        'x'
    } else {
        '-'
    };
    let one = format!("r{w}{x}");
    format!("{kind}{one}{one}{one}")
}

/// Directory entries sorted case-insensitively.
fn sorted_entries(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by_cached_key(|n| n.to_lowercase());
    Ok(names)
}

fn relative(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(r) if r.as_os_str().is_empty() => ".".into(),
        Ok(r) => r.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn ls(args: &[String], ctx: &mut Ctx) -> i32 {
    let args = sys::expand_globs(&ctx.cwd, args);
    let flags: String = args
        .iter()
        .filter(|a| a.starts_with('-') && !a.starts_with("--"))
        .map(|a| &a[1..])
        .collect();
    let all = flags.contains('a') || flags.contains('A');
    let long = flags.contains('l');
    let one = flags.contains('1') || ctx.pipe;
    let mut targets: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    if targets.is_empty() {
        targets.push(".".into());
    }
    let mut failed = false;
    for (i, t) in targets.iter().enumerate() {
        if ctx.out.cancelled() {
            break;
        }
        let path = ctx.resolve(t);
        if path.is_file() {
            let shown = relative(&path, &ctx.cwd);
            ctx.text(&format!("{shown}\n"));
            continue;
        }
        if !path.is_dir() {
            ctx.err(&format!("ls: {t}: no such file or directory\n"));
            failed = true;
            continue;
        }
        let entries = match sorted_entries(&path) {
            Ok(e) => e,
            Err(e) => {
                ctx.err(&format!("ls: {t}: {e}\n"));
                failed = true;
                continue;
            }
        };
        if targets.len() > 1 {
            if i > 0 {
                ctx.text("\n");
            }
            ctx.color(&format!("{t}:\n"), ansi::MUTED);
        }
        let names = entries.into_iter().filter(|e| all || !e.starts_with('.'));
        if long {
            ls_long(&path, names, ctx);
        } else {
            let items: Vec<_> = names
                .map(|e| {
                    let full = path.join(&e);
                    ls_item(&e, &full, fs::symlink_metadata(&full).ok().as_ref())
                })
                .collect();
            if one {
                for (label, color) in items {
                    ctx.color(&format!("{label}\n"), color);
                }
            } else {
                write_columns(ctx.out, &items, 0);
            }
        }
    }
    ctx.finish(failed)
}

fn ls_long(dir: &Path, names: impl Iterator<Item = String>, ctx: &mut Ctx) {
    let now = SystemTime::now();
    for name in names {
        if ctx.out.cancelled() {
            return;
        }
        let full = dir.join(&name);
        let Ok(m) = fs::symlink_metadata(&full) else { continue };
        let (mut label, color) = ls_item(&name, &full, Some(&m));
        let link = m.file_type().is_symlink();
        if link && label.ends_with('@') {
            label.pop(); // the arrow says it already
        }
        let size = if m.is_dir() {
            "-".into()
        } else {
            sys::human_size(m.len())
        };
        let when = match m.modified() {
            Ok(t) => {
                let recent = now.duration_since(t).map_or(true, |d| d.as_secs() < 15_552_000);
                DateTime::<Local>::from(t)
                    .format(if recent { "%b %d %H:%M" } else { "%b %d  %Y" })
                    .to_string()
            }
            Err(_) => "?".into(),
        };
        let arrow = match fs::read_link(&full) {
            Ok(to) if link => format!(" -> {}", to.display()),
            _ => String::new(),
        };
        ctx.color(&format!("{}  ", file_mode(&m, &name)), ansi::FAINT);
        ctx.color(&format!("{size:>6}  "), ansi::MUTED);
        ctx.color(&format!("{when:<12}  "), ansi::DIM);
        ctx.color(&format!("{label}{arrow}\n"), color);
    }
}

// ── file contents ────────────────────────────────────────────

/// Decode a byte stream as UTF-8 in pieces, replacing what is not UTF-8.
fn stream_text(mut r: impl Read, mut emit: impl FnMut(&str) -> bool) -> std::io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut have = 0;
    loop {
        let n = r.read(&mut buf[have..])?;
        let end = have + n;
        let mut cut = end;
        if n > 0 {
            // keep an incomplete character for the next round
            let mut i = end;
            while i > 0 && end - i < 4 {
                i -= 1;
                let b = buf[i];
                if b & 0xc0 != 0x80 {
                    let need = match b {
                        0xf0..=0xff => 4,
                        0xe0..=0xef => 3,
                        0xc0..=0xdf => 2,
                        _ => 1,
                    };
                    if i + need > end {
                        cut = i;
                    }
                    break;
                }
            }
            // never split "\r\n"
            if cut > 0 && buf[cut - 1] == b'\r' {
                cut -= 1;
            }
        }
        if cut > 0 && !emit(&String::from_utf8_lossy(&buf[..cut]).replace("\r\n", "\n")) {
            return Ok(());
        }
        if n == 0 {
            return Ok(());
        }
        buf.copy_within(cut..end, 0);
        have = end - cut;
    }
}

fn cat(args: &[String], ctx: &mut Ctx) -> i32 {
    let files = sys::expand_globs(&ctx.cwd, args);
    if files.is_empty() {
        let Some(input) = ctx.stdin.take() else {
            return ctx.usage("cat FILE...");
        };
        let out = &mut *ctx.out;
        let _ = stream_text(input, |s| {
            out.write(s, Style::default());
            !out.cancelled()
        });
        return 0;
    }
    let mut failed = false;
    for f in &files {
        let path = ctx.resolve(f);
        if !path.is_file() {
            ctx.err(&format!("cat: {f}: no such file\n"));
            failed = true;
            continue;
        }
        let mut last = '\n';
        let out = &mut *ctx.out;
        let result = fs::File::open(&path).and_then(|file| {
            stream_text(file, |s| {
                out.write(s, Style::default());
                last = s.chars().last().unwrap_or(last);
                !out.cancelled()
            })
        });
        if let Err(e) = result {
            ctx.err(&format!("cat: {f}: {e}\n"));
            failed = true;
        } else if last != '\n' {
            ctx.text("\n");
        }
    }
    ctx.finish(failed)
}

/// Call `f` for every line (with its line ending, `\r\n` turned into `\n`).
fn for_lines(r: impl Read, mut f: impl FnMut(&str) -> bool) -> std::io::Result<()> {
    let mut r = BufReader::new(r);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if r.by_ref().take(1 << 20).read_until(b'\n', &mut raw)? == 0 {
            return Ok(());
        }
        if raw.ends_with(b"\r\n") {
            raw.truncate(raw.len() - 2);
            raw.push(b'\n');
        }
        if !f(&String::from_utf8_lossy(&raw)) {
            return Ok(());
        }
    }
}

/// (name, reader) for every file argument, or the pipe when there is none.
fn inputs<'a>(files: &[String], ctx: &mut Ctx<'a>) -> Vec<(String, std::io::Result<Box<dyn Read + 'a>>)> {
    if files.is_empty() {
        return ctx
            .stdin
            .take()
            .map(|r| vec![(String::new(), Ok(r))])
            .unwrap_or_default();
    }
    files
        .iter()
        .map(|f| {
            let r = fs::File::open(ctx.resolve(f)).map(|x| Box::new(x) as Box<dyn Read>);
            (f.clone(), r)
        })
        .collect()
}

fn head_tail(args: &[String], ctx: &mut Ctx, tail: bool) -> i32 {
    let name = if tail { "tail" } else { "head" };
    let mut n = 10usize;
    let mut files = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-n" && i + 1 < args.len() {
            if let Ok(v) = args[i + 1].parse() {
                n = v;
                i += 2;
                continue;
            }
        }
        match a.strip_prefix('-').map(|d| d.parse::<usize>()) {
            Some(Ok(v)) => n = v,
            _ if a != "-n" => files.push(a.clone()),
            _ => {}
        }
        i += 1;
    }
    let files = sys::expand_globs(&ctx.cwd, &files);
    let sources = inputs(&files, ctx);
    if sources.is_empty() {
        return ctx.usage(&format!("{name} [-n N] FILE..."));
    }
    let mut failed = false;
    for (file, source) in sources {
        let out = &mut *ctx.out;
        let result = source.and_then(|r| {
            if tail {
                let mut last = VecDeque::new();
                for_lines(r, |line| {
                    if last.len() == n {
                        last.pop_front();
                    }
                    if n > 0 {
                        last.push_back(line.to_string());
                    }
                    !out.cancelled()
                })?;
                for line in last {
                    out.write(&line, Style::default());
                }
                Ok(())
            } else {
                let mut left = n;
                if left == 0 {
                    return Ok(());
                }
                for_lines(r, |line| {
                    out.write(line, Style::default());
                    left -= 1;
                    left > 0 && !out.cancelled()
                })
            }
        });
        if let Err(e) = result {
            ctx.err(&format!("{name}: {file}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

fn wc(args: &[String], ctx: &mut Ctx) -> i32 {
    let lines_only = args.iter().any(|a| a == "-l");
    let files: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    let files = sys::expand_globs(&ctx.cwd, &files);
    let sources = inputs(&files, ctx);
    if sources.is_empty() {
        return ctx.usage("wc [-l] FILE...");
    }
    let mut failed = false;
    for (file, source) in sources {
        let (mut lines, mut words, mut chars, mut in_word) = (0u64, 0u64, 0u64, false);
        let out = &mut *ctx.out;
        let result = source.and_then(|r| {
            stream_text(r, |s| {
                for c in s.chars() {
                    chars += 1;
                    lines += u64::from(c == '\n');
                    if c.is_whitespace() {
                        in_word = false;
                    } else if !in_word {
                        in_word = true;
                        words += 1;
                    }
                }
                !out.cancelled()
            })
        });
        let label = if file.is_empty() {
            String::new()
        } else {
            format!(" {file}")
        };
        match result {
            Ok(()) if lines_only => ctx.text(&format!("{lines:>8}{label}\n")),
            Ok(()) => ctx.text(&format!("{lines:>8} {words:>8} {chars:>8}{label}\n")),
            Err(e) => {
                ctx.err(&format!("wc: {file}: {e}\n"));
                failed = true;
            }
        }
    }
    ctx.finish(failed)
}

fn grep(args: &[String], ctx: &mut Ctx) -> i32 {
    let (mut ignore_case, mut invert, mut number) = (false, false, false);
    let mut rest = args;
    while let Some(a) = rest.first() {
        let Some(flags) = a
            .strip_prefix('-')
            .filter(|f| !f.is_empty() && f.chars().all(|c| "ivnE".contains(c)))
        else {
            break;
        };
        ignore_case |= flags.contains('i');
        invert |= flags.contains('v');
        number |= flags.contains('n');
        rest = &rest[1..];
    }
    let usage = "grep [-i] [-v] [-n] PATTERN FILE...";
    let Some((pattern, files)) = rest.split_first() else {
        return ctx.usage(usage);
    };
    let files = sys::expand_globs(&ctx.cwd, files);
    let piped = files.is_empty() && ctx.stdin.is_some();
    let sources = inputs(&files, ctx);
    if sources.is_empty() {
        return ctx.usage(usage);
    }
    let build = |p: &str| regex::RegexBuilder::new(p).case_insensitive(ignore_case).build();
    // a pattern that is not a valid expression is searched for literally
    let Ok(rx) = build(pattern).or_else(|_| build(&regex::escape(pattern))) else {
        return ctx.usage(usage);
    };
    let (mut found, mut failed) = (false, false);
    for (file, source) in sources {
        let mut i = 0u64;
        let out = &mut *ctx.out;
        let result = source.and_then(|r| {
            for_lines(r, |line| {
                i += 1;
                if rx.is_match(line.strip_suffix('\n').unwrap_or(line)) != invert {
                    found = true;
                    let end = if line.ends_with('\n') { "" } else { "\n" };
                    let prefix = match (piped, number) {
                        (false, _) => format!("{file}:{i}:"),
                        (true, true) => format!("{i}:"),
                        (true, false) => String::new(),
                    };
                    out.write(&format!("{prefix}{line}{end}"), Style::default());
                }
                !out.cancelled()
            })
        });
        if let Err(e) = result {
            ctx.err(&format!("grep: {file}: {e}\n"));
            failed = true;
        }
    }
    ctx.gap();
    if failed {
        2
    } else {
        i32::from(!found)
    }
}

// ── changing files ───────────────────────────────────────────

fn touch(args: &[String], ctx: &mut Ctx) -> i32 {
    if args.is_empty() {
        return ctx.usage("touch FILE...");
    }
    let mut failed = false;
    for f in args {
        let path = ctx.resolve(f);
        let result = if path.is_dir() {
            Ok(())
        } else {
            fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)
                .and_then(|file| file.set_modified(SystemTime::now()))
        };
        if let Err(e) = result {
            ctx.err(&format!("touch: {f}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

fn mkdir(args: &[String], ctx: &mut Ctx) -> i32 {
    let parents = args.iter().any(|a| a == "-p");
    let dirs: Vec<&String> = args.iter().filter(|a| *a != "-p").collect();
    if dirs.is_empty() {
        return ctx.usage("mkdir [-p] DIR...");
    }
    let mut failed = false;
    for d in dirs {
        let path = ctx.resolve(d);
        if !parents && path.exists() {
            ctx.err(&format!("mkdir: {d}: already exists\n"));
            failed = true;
        } else if let Err(e) = fs::create_dir_all(&path) {
            ctx.err(&format!("mkdir: {d}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

fn rmdir(args: &[String], ctx: &mut Ctx) -> i32 {
    if args.is_empty() {
        return ctx.usage("rmdir DIR...");
    }
    let mut failed = false;
    for d in args {
        if let Err(e) = fs::remove_dir(ctx.resolve(d)) {
            ctx.err(&format!("rmdir: {d}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

fn rm(args: &[String], ctx: &mut Ctx) -> i32 {
    let is_flag = |a: &&String| a.starts_with('-') && a.len() > 1;
    let recursive = args.iter().filter(is_flag).any(|a| a.contains(['r', 'R']));
    let force = args.iter().filter(is_flag).any(|a| a.contains('f'));
    let files: Vec<String> = args.iter().filter(|a| !is_flag(a)).cloned().collect();
    if files.is_empty() {
        return ctx.usage("rm [-r] FILE...");
    }
    let mut failed = false;
    for f in &sys::expand_globs(&ctx.cwd, &files) {
        let path = ctx.resolve(f);
        let result = match fs::symlink_metadata(&path) {
            Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(m) if m.is_dir() => {
                // deleting the folder you are in, or one above it, is never meant
                if ctx.cwd.starts_with(&path) {
                    Err(std::io::Error::other(
                        "refusing to remove the current directory or a parent of it",
                    ))
                } else if recursive {
                    fs::remove_dir_all(&path)
                } else {
                    Err(std::io::Error::other("use -r for directories"))
                }
            }
            // a link to a directory is removed, not what it points to
            Ok(_) => fs::remove_file(&path).or_else(|e| fs::remove_dir(&path).map_err(|_| e)),
        };
        if let Err(e) = result {
            ctx.err(&format!("rm: {f}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

/// Sources and destination for `cp` / `mv`.
fn source_dest(args: &[String], ctx: &Ctx) -> Option<(Vec<String>, PathBuf)> {
    let files: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    let (dst, src) = files.split_last()?;
    if src.is_empty() {
        return None;
    }
    let src = sys::expand_globs(&ctx.cwd, src);
    Some((src, ctx.resolve(dst)))
}

fn into(dst: &Path, src: &Path) -> PathBuf {
    match src.file_name() {
        Some(n) if dst.is_dir() => dst.join(n),
        _ => dst.to_path_buf(),
    }
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        if dst.starts_with(src) {
            return Err(std::io::Error::other("cannot copy a directory into itself"));
        }
        fs::create_dir_all(dst)?;
        for e in fs::read_dir(src)? {
            let e = e?;
            copy_tree(&e.path(), &dst.join(e.file_name()))?;
        }
        return Ok(());
    }
    if let (Ok(a), Ok(b)) = (src.canonicalize(), dst.canonicalize()) {
        if a == b {
            return Err(std::io::Error::other("source and destination are the same file"));
        }
    }
    fs::copy(src, dst)?;
    if let Ok(t) = fs::metadata(src).and_then(|m| m.modified()) {
        let _ = fs::OpenOptions::new()
            .write(true)
            .open(dst)
            .and_then(|f| f.set_modified(t));
    }
    Ok(())
}

fn cp(args: &[String], ctx: &mut Ctx) -> i32 {
    let recursive = args.iter().any(|a| a.starts_with('-') && a.contains(['r', 'R', 'a']));
    let Some((sources, dst)) = source_dest(args, ctx) else {
        return ctx.usage("cp [-r] SRC... DST");
    };
    if sources.len() > 1 && !dst.is_dir() {
        ctx.err("cp: the destination of several files must be a directory\n");
        return ctx.finish(true);
    }
    let mut failed = false;
    for s in &sources {
        let src = ctx.resolve(s);
        let result = if src.is_dir() && !recursive {
            Err(std::io::Error::other("use -r for directories"))
        } else {
            copy_tree(&src, &into(&dst, &src))
        };
        if let Err(e) = result {
            ctx.err(&format!("cp: {s}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

fn mv(args: &[String], ctx: &mut Ctx) -> i32 {
    let Some((sources, dst)) = source_dest(args, ctx) else {
        return ctx.usage("mv SRC... DST");
    };
    if sources.len() > 1 && !dst.is_dir() {
        ctx.err("mv: the destination of several files must be a directory\n");
        return ctx.finish(true);
    }
    let mut failed = false;
    for s in &sources {
        let src = ctx.resolve(s);
        let target = into(&dst, &src);
        let result = fs::rename(&src, &target).or_else(|e| {
            if e.kind() != std::io::ErrorKind::CrossesDevices {
                return Err(e);
            }
            copy_tree(&src, &target)?;
            if src.is_dir() {
                fs::remove_dir_all(&src)
            } else {
                fs::remove_file(&src)
            }
        });
        if let Err(e) = result {
            ctx.err(&format!("mv: {s}: {e}\n"));
            failed = true;
        }
    }
    ctx.finish(failed)
}

// ── information ──────────────────────────────────────────────

fn which(args: &[String], ctx: &mut Ctx) -> i32 {
    if args.is_empty() {
        return ctx.usage("which CMD...");
    }
    let mut failed = false;
    for name in args {
        match sys::which(name, ctx.env) {
            Some(p) => ctx.text(&format!("{}\n", p.display())),
            None => {
                ctx.err(&format!("which: {name}: not found\n"));
                failed = true;
            }
        }
    }
    ctx.finish(failed)
}

pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "Darwin",
        other => other,
    }
}

fn uname(args: &[String], ctx: &mut Ctx) -> i32 {
    if args.iter().any(|a| a == "-a") {
        let release = crate::stats::kernel_version();
        ctx.text(&format!(
            "{} {} {release} {}\n",
            os_name(),
            sys::host_name(),
            std::env::consts::ARCH
        ));
    } else {
        ctx.text(&format!("{}\n", os_name()));
    }
    ctx.finish(false)
}

/// (total, used, free) of the file system holding `path`.
#[cfg(unix)]
fn disk_usage(path: &Path) -> std::io::Result<(u64, u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid C string and out pointer
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[allow(clippy::unnecessary_cast)]
    let (unit, blocks, free, avail) = (
        s.f_frsize as u64,
        s.f_blocks as u64,
        s.f_bfree as u64,
        s.f_bavail as u64,
    );
    Ok((blocks * unit, (blocks - free) * unit, avail * unit))
}

#[cfg(windows)]
fn disk_usage(path: &Path) -> std::io::Result<(u64, u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: valid NUL-terminated string and out pointers
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free)
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((total, total - free, avail))
}

fn df(ctx: &mut Ctx) -> i32 {
    match disk_usage(&ctx.cwd) {
        Ok((total, used, free)) => {
            let pct = if total > 0 {
                (used as f64 / total as f64 * 100.0) as u64
            } else {
                0
            };
            let drive = match ctx.cwd.components().next() {
                Some(std::path::Component::Prefix(p)) => p.as_os_str().to_string_lossy().into_owned(),
                _ => "/".into(),
            };
            ctx.text("Filesystem      Size      Used     Avail  Use%  Mounted on\n");
            let h = sys::human_size;
            let line = format!(
                "{drive:<10} {:>8}  {:>8}  {:>8}  {pct:>3}%  {}\n",
                h(total),
                h(used),
                h(free),
                ctx.cwd.display()
            );
            ctx.text(&line);
            ctx.finish(false)
        }
        Err(e) => {
            ctx.err(&format!("df: {e}\n\n"));
            1
        }
    }
}

fn dir_size(path: &Path, out: &dyn Sink) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    let mut total = 0;
    for e in entries.flatten() {
        if out.cancelled() {
            break;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => total += dir_size(&e.path(), out),
            Ok(t) if !t.is_symlink() => total += e.metadata().map_or(0, |m| m.len()),
            _ => {}
        }
    }
    total
}

fn du(args: &[String], ctx: &mut Ctx) -> i32 {
    let mut targets: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    if targets.is_empty() {
        targets.push(".".into());
    }
    let mut failed = false;
    for t in sys::expand_globs(&ctx.cwd, &targets) {
        let path = ctx.resolve(&t);
        if !path.exists() {
            ctx.err(&format!("du: {t}: no such file or directory\n"));
            failed = true;
            continue;
        }
        let total = if path.is_file() {
            fs::metadata(&path).map_or(0, |m| m.len())
        } else {
            dir_size(&path, ctx.out)
        };
        ctx.text(&format!("{:>8}\t{t}\n", sys::human_size(total)));
    }
    ctx.finish(failed)
}

// ── find / tree ──────────────────────────────────────────────

struct Found {
    shown: usize,
    total: usize,
}

fn walk_find(dir: &Path, pattern: &glob::Pattern, found: &mut Found, ctx: &mut Ctx) {
    let Ok(entries) = sorted_entries(dir) else { return };
    let mut dirs = Vec::new();
    for name in entries {
        if ctx.out.cancelled() {
            return;
        }
        if name.starts_with('.') {
            continue;
        }
        let full = dir.join(&name);
        let is_dir = fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir());
        if is_dir {
            dirs.push(full);
        } else if pattern.matches(&name.to_lowercase()) {
            found.total += 1;
            if found.shown < 500 {
                found.shown += 1;
                let rel = relative(&full, &ctx.cwd);
                ctx.text(&format!("{rel}\n"));
            }
        }
    }
    for d in dirs {
        walk_find(&d, pattern, found, ctx);
    }
}

fn find(args: &[String], ctx: &mut Ctx) -> i32 {
    let Some(first) = args.first() else {
        return ctx.usage("find [DIR] PATTERN");
    };
    let mut root = ctx.cwd.clone();
    let mut pattern = first.clone();
    if args.len() >= 2 && ctx.resolve(first).is_dir() {
        root = ctx.resolve(first);
        pattern = if args[1] == "-name" && args.len() > 2 {
            args[2].clone()
        } else {
            args[1].clone()
        };
    }
    let lower = pattern.to_lowercase();
    let pattern = glob::Pattern::new(&lower).or_else(|_| glob::Pattern::new(&glob::Pattern::escape(&lower)));
    let Ok(pattern) = pattern else {
        return ctx.usage("find [DIR] PATTERN");
    };
    let mut found = Found { shown: 0, total: 0 };
    walk_find(&root, &pattern, &mut found, ctx);
    if ctx.pipe {
        // only the matches
    } else if found.total == 0 {
        ctx.color("  (no matches)\n", ansi::DIM);
    } else if found.total > found.shown {
        ctx.color(&format!("  … {} more\n", found.total - found.shown), ansi::DIM);
    } else {
        ctx.color(&format!("\n{} match(es)\n", found.total), ansi::DIM);
    }
    ctx.finish(found.total == 0)
}

fn walk_tree(dir: &Path, prefix: &str, level: usize, max: usize, count: &mut (u64, u64), ctx: &mut Ctx) {
    if level > max {
        return;
    }
    let Ok(mut entries) = sorted_entries(dir) else { return };
    entries.retain(|e| !e.starts_with('.'));
    for (i, name) in entries.iter().enumerate() {
        if ctx.out.cancelled() {
            return;
        }
        let last = i + 1 == entries.len();
        let full = dir.join(name);
        // links are listed but not followed, so a loop cannot run for ever
        let is_dir = fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir());
        if is_dir {
            count.0 += 1;
        } else {
            count.1 += 1;
        }
        let branch = if last { "└── " } else { "├── " };
        let slash = if is_dir { "/" } else { "" };
        ctx.color(
            &format!("{prefix}{branch}{name}{slash}\n"),
            if is_dir { 0x5a9fd0 } else { ansi::TEXT },
        );
        if is_dir {
            let next = format!("{prefix}{}", if last { "    " } else { "│   " });
            walk_tree(&full, &next, level + 1, max, count, ctx);
        }
    }
}

fn tree(args: &[String], ctx: &mut Ctx) -> i32 {
    let mut depth = 3;
    let mut root = ctx.cwd.clone();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-L" {
            if let Some(v) = args.get(i + 1).and_then(|s| s.parse().ok()) {
                depth = v;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(Ok(v)) = a.strip_prefix("-L").map(str::parse) {
            depth = v;
        } else {
            root = ctx.resolve(a);
        }
        i += 1;
    }
    if !root.is_dir() {
        ctx.err(&format!("tree: {}: not a directory\n\n", root.display()));
        return 1;
    }
    let shown = relative(&root, &ctx.cwd);
    ctx.text(&format!("{shown}\n"));
    let mut count = (0, 0);
    walk_tree(&root, "", 1, depth, &mut count, ctx);
    ctx.color(&format!("\n{} directories, {} files\n", count.0, count.1), ansi::DIM);
    ctx.gap();
    0
}

/// Sink for pipelines: plain text to stdout.
pub struct StdoutSink {
    pub cols: usize,
    pub failed: bool,
}

impl Sink for StdoutSink {
    fn write(&mut self, text: &str, style: Style) {
        use std::io::Write;
        let r = if style.color == ansi::RED {
            std::io::stderr().write_all(text.as_bytes())
        } else {
            std::io::stdout().write_all(text.as_bytes())
        };
        self.failed |= r.is_err(); // e.g. `| head` closed the pipe
    }
    fn cols(&self) -> usize {
        self.cols
    }
    fn cancelled(&self) -> bool {
        self.failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Text(String);
    impl Sink for Text {
        fn write(&mut self, t: &str, _: Style) {
            self.0.push_str(t);
        }
        fn cols(&self) -> usize {
            80
        }
    }

    pub fn tool(dir: &Path, line: &str) -> (String, i32) {
        let env = Env::from_process();
        let mut out = Text(String::new());
        let args = sys::split_args(line);
        let code = run(
            &args[0],
            &args[1..],
            &mut Ctx {
                cwd: dir.into(),
                env: &env,
                out: &mut out,
                stdin: None,
                pipe: false,
            },
        );
        (out.0, code)
    }

    fn piped(line: &str, input: &str) -> (String, i32) {
        let env = Env::from_process();
        let mut out = Text(String::new());
        let args = sys::split_args(line);
        let stdin: Option<Box<dyn Read>> = Some(Box::new(input.as_bytes()));
        let mut ctx = Ctx {
            cwd: ".".into(),
            env: &env,
            out: &mut out,
            stdin,
            pipe: true,
        };
        let code = run(&args[0], &args[1..], &mut ctx);
        drop(ctx);
        (out.0, code)
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ft-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn file_tools() {
        let d = scratch("tools");
        assert_eq!(tool(&d, "mkdir sub").1, 0);
        fs::write(d.join("a.txt"), "one\r\ntwo\nthree λ\n").unwrap();
        assert_eq!(tool(&d, "cat a.txt").0, "one\ntwo\nthree λ\n\n");
        assert_eq!(tool(&d, "head -n 1 a.txt").0, "one\n\n");
        assert_eq!(tool(&d, "tail -1 a.txt").0, "three λ\n\n");
        assert!(tool(&d, "wc a.txt").0.starts_with("       3        4       16 a.txt"));
        assert_eq!(tool(&d, "grep t.o a.txt").0, "a.txt:2:two\n\n");
        assert_eq!(tool(&d, "grep zzz a.txt").1, 1);
        assert_eq!(tool(&d, "cp a.txt sub").1, 0);
        assert_eq!(tool(&d, "mv sub/a.txt sub/b.txt").1, 0);
        assert!(tool(&d, "find *.TXT").0.contains("2 match(es)"));
        assert!(tool(&d, "tree").0.contains("└── b.txt"));
        assert!(tool(&d, "ls -l").0.contains("sub/"));
        assert!(tool(&d, "ls *.txt").0.contains("a.txt"));
        assert_eq!(tool(&d, "rm sub").1, 1);
        assert_eq!(tool(&d, "rm -rf sub").1, 0);
        assert_eq!(tool(&d, "rm -rf sub").1, 0);
        assert_eq!(tool(&d.join(".."), "rm a.txt").1, 1);
        assert_eq!(tool(&d, "rm -r .").1, 1, "must not delete the current directory");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn pipes() {
        assert_eq!(piped("grep -i B", "a\nb\nc\n").0, "b\n");
        assert_eq!(piped("wc -l", "a\nb\n").0, "       2\n");
        assert_eq!(piped("head -n 2", "a\nb\nc\n").0, "a\nb\n");
        assert_eq!(piped("tail -n 2", "a\nb\nc\n").0, "b\nc\n");
        assert_eq!(piped("cat", "x\n").0, "x\n");
    }

    #[test]
    fn columns() {
        assert_eq!(layout_columns(&[3, 3, 3, 3], 8, 2), (2, vec![3, 3]));
        assert_eq!(layout_columns(&[30], 8, 2), (1, vec![30]));
    }
}

//! Running commands without blocking the window: a shell process whose stdout and stderr
//! are streamed in raw chunks (so prompts without newline and `\r` progress bars work),
//! stdin that can be fed while it runs, and a kill that takes the whole process tree.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ansi::Style;
use crate::sys::{self, Env};
use crate::tools;

pub enum Event {
    /// Raw process output, may contain ANSI sequences.
    Raw(String),
    /// Output of a built-in tool.
    Styled(Vec<(String, Style)>),
    Done(i32),
}

/// Wakes the window's event loop.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Job {
    rx: Receiver<Event>,
    stdin: Option<Sender<Vec<u8>>>,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    tree: Option<Tree>,
    kills: u32,
    /// A real process (gets the exit status footer), not a built-in tool.
    pub external: bool,
}

impl Job {
    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
    pub fn recv_timeout(&self, t: Duration) -> Option<Event> {
        self.rx.recv_timeout(t).ok()
    }
    pub fn send_line(&self, line: &str) {
        if let Some(tx) = &self.stdin {
            let _ = tx.send(format!("{line}\n").into_bytes());
        }
    }
    /// End of input (Ctrl+D).
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }
    /// Stop the job. A second call is more forceful.
    pub fn kill(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if !self.finished.load(Ordering::SeqCst) {
            if let Some(t) = &self.tree {
                t.kill(self.kills > 0);
            }
        }
        self.kills += 1;
    }
    pub fn was_killed(&self) -> bool {
        self.kills > 0
    }
}

#[cfg(unix)]
struct Tree(i32);

#[cfg(unix)]
impl Tree {
    fn new(child: &Child) -> Option<Tree> {
        Some(Tree(child.id() as i32))
    }
    fn kill(&self, hard: bool) {
        // SAFETY: signalling the process group we created
        unsafe {
            libc::killpg(self.0, if hard { libc::SIGKILL } else { libc::SIGTERM });
        }
    }
}

#[cfg(windows)]
struct Tree(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Tree {
    fn new(child: &Child) -> Option<Tree> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: plain Win32 calls; the handle is closed in Drop
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let t = Tree(job);
            (AssignProcessToJobObject(job, child.as_raw_handle() as _) != 0).then_some(t)
        }
    }
    fn kill(&self, _hard: bool) {
        // SAFETY: valid job handle
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: handle owned by this value
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Text that is not UTF-8 comes from `cmd.exe` and friends, which use the OEM code page.
#[cfg(windows)]
fn legacy_decode(data: &[u8]) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    const CP_OEMCP: u32 = 1;
    let mut wide = vec![0u16; data.len()];
    // SAFETY: both buffers are valid for the given lengths
    let n = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            0,
            data.as_ptr(),
            data.len() as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    String::from_utf16_lossy(&wide[..n.max(0) as usize])
}

#[cfg(not(windows))]
fn legacy_decode(data: &[u8]) -> String {
    data.iter().map(|&b| b as char).collect() // Latin-1
}

#[derive(Default)]
pub struct Decoder {
    carry: Vec<u8>,
}

impl Decoder {
    pub fn decode(&mut self, data: &[u8]) -> String {
        let mut all = std::mem::take(&mut self.carry);
        all.extend_from_slice(data);
        match std::str::from_utf8(&all) {
            Ok(_) => String::from_utf8(all).unwrap_or_default(),
            Err(e) if e.error_len().is_none() => {
                self.carry = all.split_off(e.valid_up_to());
                String::from_utf8(all).unwrap_or_default()
            }
            Err(_) => legacy_decode(&all),
        }
    }
    pub fn finish(&mut self) -> String {
        if self.carry.is_empty() {
            String::new()
        } else {
            legacy_decode(&std::mem::take(&mut self.carry))
        }
    }
}

fn shell_command(line: &str, env: &Env) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(env.get("COMSPEC").unwrap_or("cmd.exe"));
        c.raw_arg(format!("/s /c \"{line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let _ = env;
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(line);
        c
    }
}

/// Run a command line in the system shell.
pub fn spawn(line: &str, cwd: &Path, env: &Env, waker: Waker) -> std::io::Result<Job> {
    let (mut reader, writer) = std::io::pipe()?;
    let mut child = {
        // the Command keeps the write ends open, so it must be gone before reading
        let mut cmd = shell_command(line, env);
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        env.apply(&mut cmd);
        sys::hide_window(&mut cmd);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0); // own group, so Ctrl+C reaches the children too
        }
        cmd.spawn()?
    };
    let tree = Tree::new(&child);
    let cancel = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));

    let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            // ends (and closes the pipe) when the sender is dropped
            for data in in_rx {
                if stdin.write_all(&data).and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        });
    }

    let (tx, rx) = mpsc::sync_channel(32);
    let (c, f) = (cancel.clone(), finished.clone());
    std::thread::spawn(move || {
        let send = |tx: &SyncSender<Event>, ev| {
            let ok = tx.send(ev).is_ok();
            waker();
            ok
        };
        let mut buf = vec![0u8; 64 * 1024];
        let mut decoder = Decoder::default();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if c.load(Ordering::Relaxed) {
                        continue; // drain without showing
                    }
                    let text = decoder.decode(&buf[..n]);
                    if !text.is_empty() && !send(&tx, Event::Raw(text)) {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let status = child.wait();
        f.store(true, Ordering::SeqCst);
        let rest = decoder.finish();
        if !rest.is_empty() {
            send(&tx, Event::Raw(rest));
        }
        let code = if c.load(Ordering::SeqCst) {
            130
        } else {
            status.map_or(1, exit_code)
        };
        send(&tx, Event::Done(code));
    });

    Ok(Job {
        rx,
        stdin: Some(in_tx),
        cancel,
        finished,
        tree,
        kills: 0,
        external: true,
    })
}

pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    status.code().unwrap_or(1)
}

/// Collects a tool's output and sends it in batches.
struct ChannelSink {
    tx: SyncSender<Event>,
    waker: Waker,
    batch: Vec<(String, Style)>,
    size: usize,
    sent: Instant,
    cols: usize,
    cancel: Arc<AtomicBool>,
}

impl ChannelSink {
    fn flush(&mut self) {
        if !self.batch.is_empty() {
            self.size = 0;
            self.sent = Instant::now();
            if self.tx.send(Event::Styled(std::mem::take(&mut self.batch))).is_err() {
                self.cancel.store(true, Ordering::SeqCst);
            }
            (self.waker)();
        }
    }
}

impl tools::Sink for ChannelSink {
    fn write(&mut self, text: &str, style: Style) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        // file contents can carry anything; keep only what a terminal shows
        let clean: String = text
            .chars()
            .filter(|&c| !c.is_control() || matches!(c, '\n' | '\t' | '\r'))
            .collect();
        self.size += clean.len();
        match self.batch.last_mut() {
            Some(last) if last.1 == style && last.0.len() < 16 * 1024 => last.0.push_str(&clean),
            _ => self.batch.push((clean, style)),
        }
        if self.size > 32 * 1024 || self.sent.elapsed() > Duration::from_millis(30) {
            self.flush();
        }
    }
    fn cols(&self) -> usize {
        self.cols
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Run a built-in tool on its own thread.
pub fn spawn_tool(args: Vec<String>, cwd: &Path, env: &Env, cols: usize, waker: Waker) -> Job {
    let (tx, rx) = mpsc::sync_channel(32);
    let cancel = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (c, f, cwd, env) = (cancel.clone(), finished.clone(), cwd.to_path_buf(), env.clone());
    std::thread::spawn(move || {
        let mut sink = ChannelSink {
            tx: tx.clone(),
            waker: waker.clone(),
            batch: Vec::new(),
            size: 0,
            sent: Instant::now(),
            cols,
            cancel: c.clone(),
        };
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut ctx = tools::Ctx {
                cwd,
                env: &env,
                out: &mut sink,
                stdin: None,
                pipe: false,
            };
            tools::run(&args[0], &args[1..], &mut ctx)
        }))
        .unwrap_or(1);
        sink.flush();
        f.store(true, Ordering::SeqCst);
        let _ = tx.send(Event::Done(if c.load(Ordering::SeqCst) { 130 } else { code }));
        waker();
    });
    Job {
        rx,
        stdin: None,
        cancel,
        finished,
        tree: None,
        kills: 0,
        external: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(job: &Job) -> (String, i32) {
        let mut out = String::new();
        loop {
            match job.recv_timeout(Duration::from_secs(20)).expect("job hangs") {
                Event::Raw(t) => out.push_str(&t),
                Event::Styled(v) => v.iter().for_each(|(t, _)| out.push_str(t)),
                Event::Done(c) => return (out, c),
            }
        }
    }

    fn run(line: &str) -> Job {
        spawn(line, Path::new("."), &Env::from_process(), Arc::new(|| {})).unwrap()
    }

    #[test]
    fn output_status_and_stderr() {
        let (out, code) = collect(&run("echo out && echo err 1>&2 && exit 3"));
        assert!(out.contains("out") && out.contains("err"), "{out:?}");
        assert_eq!(code, 3);
    }

    #[cfg(unix)]
    #[test]
    fn stdin_and_eof() {
        let mut job = run("cat");
        job.send_line("hello");
        job.close_stdin();
        assert_eq!(collect(&job), ("hello\n".into(), 0));
    }

    #[cfg(unix)]
    #[test]
    fn kill_takes_the_whole_tree() {
        let mut job = run("sleep 30 | sleep 30; echo no");
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        job.kill();
        assert_eq!(collect(&job), (String::new(), 130));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn decoder_keeps_split_characters() {
        let mut d = Decoder::default();
        let bytes = "λ✓".as_bytes();
        let mut s = d.decode(&bytes[..1]);
        s += &d.decode(&bytes[1..4]);
        s += &d.decode(&bytes[4..]);
        assert_eq!(s, "λ✓");
    }
}

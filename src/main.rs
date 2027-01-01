#![cfg_attr(windows, windows_subsystem = "windows")]

mod present;
mod window;

use std::ffi::OsString;
use std::path::Path;

use fancy_terminal::sys::Env;
use fancy_terminal::tools::{self, StdoutSink};
use fancy_terminal::{python, sys};

const USAGE: &str = "Fancy Terminal
  fancy_terminal                      open the terminal
  fancy_terminal --version
  fancy_terminal --fancy-py ARGS...   run Python (downloads a portable one if there is none)
  fancy_terminal --fancy-py-fetch DIR put a portable Python into DIR
  fancy_terminal --fancy-tool NAME ARGS...";

/// This is a windowed program on Windows: join the console we were started from, if any.
/// Pipes and redirections we were given stay as they are (attaching would replace them,
/// and a tool in a pipeline would then read from the console and wait forever).
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE,
    };
    // SAFETY: only handle values are passed around; failure means there is no console to join.
    unsafe {
        let given = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|id| (id, GetStdHandle(id)));
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            for (id, handle) in given {
                if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                    SetStdHandle(id, handle);
                }
            }
        }
    }
}
#[cfg(not(windows))]
fn attach_console() {}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let first = args.first().and_then(|a| a.to_str()).unwrap_or("");
    if first.starts_with('-') {
        attach_console();
    }
    let code = match first {
        "--fancy-py" => python::run_cli(args[1..].to_vec()),
        "--fancy-tool" => tool(&args[1..]),
        "--fancy-py-fetch" => match args.get(1) {
            Some(dir) => match python::fetch(Path::new(dir)) {
                Ok(p) => {
                    println!("{}", p.display());
                    0
                }
                Err(e) => {
                    eprintln!("fancy: {e}");
                    1
                }
            },
            None => {
                eprintln!("{USAGE}");
                2
            }
        },
        "--version" | "-V" => {
            println!("fancy_terminal {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "--help" | "-h" => {
            println!("{USAGE}");
            0
        }
        _ => match window::run() {
            Ok(()) => 0,
            Err(e) => {
                window::report_fatal(&e);
                1
            }
        },
    };
    std::process::exit(code);
}

/// One of the built-in Linux tools, run as a program inside a pipeline.
fn tool(args: &[OsString]) -> i32 {
    let args: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let Some((name, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let env = Env::from_process();
    let cwd = std::env::current_dir().unwrap_or_else(|_| sys::home_dir());
    let mut sink = StdoutSink {
        cols: 80,
        failed: false,
    };
    let mut ctx = tools::Ctx {
        cwd,
        env: &env,
        out: &mut sink,
        stdin: Some(Box::new(std::io::stdin())),
        pipe: true,
    };
    tools::run(name, rest, &mut ctx)
}

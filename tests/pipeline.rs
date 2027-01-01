//! The built-in tools as real programs: helper commands on PATH, run by the system shell.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fancy_terminal::python::{Plan, Shims};
use fancy_terminal::shell::{self, Event};
use fancy_terminal::sys::Env;

fn run(line: &str, cwd: &Path, env: &Env) -> (String, i32) {
    let mut job = shell::spawn(line, cwd, env, Arc::new(|| {})).expect("shell");
    let (mut out, start) = (String::new(), Instant::now());
    while start.elapsed() < Duration::from_secs(30) {
        match job.recv_timeout(Duration::from_millis(100)) {
            Some(Event::Raw(s)) => out.push_str(&s),
            Some(Event::Styled(parts)) => parts.iter().for_each(|(s, _)| out.push_str(s)),
            Some(Event::Done(code)) => return (out.replace('\r', ""), code),
            None => {}
        }
    }
    job.kill();
    panic!("'{line}' did not finish; output so far: {out:?}");
}

#[test]
fn tool_shims_work_in_pipelines() {
    let exe = std::path::absolute(env!("CARGO_BIN_EXE_fancy_terminal")).unwrap();
    let exe = exe.as_path();
    let dir = std::env::temp_dir().join(format!("fancy_pipeline_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("log.txt"), "ok\nerror one\nok\nerror two\n").unwrap();

    let shims = Shims::create(&Plan::default(), exe, &["cat", "grep", "wc", "tail"])
        .unwrap()
        .expect("shims");
    let mut env = Env::from_process();
    let mut path = vec![shims.0.clone()];
    path.extend(env.path_dirs());
    let joined = std::env::join_paths(path).unwrap();
    env.set("PATH", &joined.to_string_lossy());

    let (out, code) = run("cat log.txt | grep error | tail -n 1", &dir, &env);
    assert_eq!((out.trim(), code), ("error two", 0), "{out:?}");
    let (out, _) = run("echo hello| grep -n hel", &dir, &env);
    assert_eq!(out.trim(), "1:hello");
    let (out, _) = run("echo hello | grep -n hel | wc -l", &dir, &env);
    assert_eq!(out.trim(), "1");

    drop(shims);
    std::fs::remove_dir_all(dir).unwrap();
}

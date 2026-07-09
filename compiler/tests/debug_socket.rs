// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0016: where a `--debug` program serves its socket, and when it waits for a debugger.
//!
//! The path is `SOND_DEBUG_SOCK` when set, else `<prog>.dbg.sock` in the working directory when
//! that directory is private (mode 0700), else the same name under `$XDG_RUNTIME_DIR`. The program
//! waits for a client only with `SOND_DEBUG_WAIT=1`; otherwise it runs, and a client that connects
//! later is served from the next statement on. Every case builds a real binary and runs it.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a debugged program may take before it counts as hung (it is a three-line program).
const DEADLINE: Duration = Duration::from_secs(10);

const PROGRAM: &str = "fn main() -> i64 {\n    let x = 40\n    let y = x + 2\n    y\n}\n";

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("debug-socket-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn set_mode(dir: &Path, mode: u32) {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))
        .expect("the scratch directory's mode must be settable");
}

/// Builds `PROGRAM` with `--debug` into `dir/prog` (no extension, so `<prog>` is `prog`).
fn build(dir: &Path) -> PathBuf {
    let src = dir.join("prog.snd");
    std::fs::write(&src, PROGRAM).expect("the source must be writable");
    let bin = dir.join("prog");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&src)
        .arg("--debug")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    assert!(
        out.status.success(),
        "the debug build must compile: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    bin
}

/// A child that is killed if the test ends without waiting for it, so a program blocked on its
/// socket never outlives a failed assertion.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(bin: &Path, cwd: &Path, env: &[(&str, &Path)], wait: bool) -> Running {
    let mut cmd = Command::new(bin);
    cmd.current_dir(cwd)
        .env_remove("SOND_DEBUG_SOCK")
        .env_remove("SOND_DEBUG_WAIT")
        .env_remove("XDG_RUNTIME_DIR")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    if wait {
        cmd.env("SOND_DEBUG_WAIT", "1");
    }
    Running(cmd.spawn().expect("the debug build must run"))
}

/// The exit code, or `None` when the program is still running at the deadline.
fn finish(run: &mut Running) -> Option<i32> {
    let started = Instant::now();
    loop {
        if let Some(status) = run.0.try_wait().expect("waiting on the program must work") {
            return status.code();
        }
        if started.elapsed() >= DEADLINE {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn connect(path: &Path) -> Option<UnixStream> {
    let started = Instant::now();
    while started.elapsed() < DEADLINE {
        if let Ok(s) = UnixStream::connect(path) {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// Reads one `\n`-terminated reply from the agent.
fn reply(s: &mut UnixStream) -> String {
    s.set_read_timeout(Some(DEADLINE)).expect("a read timeout must be settable");
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while s.read(&mut b).unwrap_or(0) == 1 {
        if b[0] == b'\n' {
            break;
        }
        out.push(b[0]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn without_the_wait_variable_the_program_runs_to_its_end() {
    let dir = case_dir("no-wait");
    set_mode(&dir, 0o700);
    let bin = build(&dir);
    let mut run = start(&bin, &dir, &[], false);
    assert_eq!(
        finish(&mut run),
        Some(42),
        "a --debug program must not block waiting for a debugger unless SOND_DEBUG_WAIT=1"
    );
}

#[test]
fn a_private_working_directory_holds_the_socket_named_after_the_program() {
    let dir = case_dir("private-cwd");
    set_mode(&dir, 0o700);
    let bin = build(&dir);
    let mut run = start(&bin, &dir, &[], false);
    assert_eq!(finish(&mut run), Some(42), "the program must run to its end");
    assert!(
        dir.join("prog.dbg.sock").exists(),
        "the socket must be `prog.dbg.sock` in the private working directory"
    );
}

#[test]
fn a_shared_working_directory_sends_the_socket_to_the_runtime_directory() {
    let dir = case_dir("shared-cwd");
    set_mode(&dir, 0o755);
    let runtime = dir.join("runtime");
    std::fs::create_dir_all(&runtime).expect("the runtime directory must be creatable");
    set_mode(&runtime, 0o700);
    let bin = build(&dir);
    let mut run = start(&bin, &dir, &[("XDG_RUNTIME_DIR", &runtime)], false);
    assert_eq!(finish(&mut run), Some(42), "the program must run to its end");
    assert!(
        runtime.join("prog.dbg.sock").exists(),
        "with a working directory others can enter, the socket goes under $XDG_RUNTIME_DIR"
    );
    assert!(
        !dir.join("prog.dbg.sock").exists(),
        "no socket may be left in a working directory others can enter"
    );
}

#[test]
fn the_socket_variable_names_the_path_and_the_wait_variable_catches_main() {
    let dir = case_dir("named-wait");
    set_mode(&dir, 0o700);
    let bin = build(&dir);
    let sock = dir.join("custom.sock");
    let mut run = start(&bin, &dir, &[("SOND_DEBUG_SOCK", &sock)], true);
    let mut s = connect(&sock).expect("the program must listen on the path SOND_DEBUG_SOCK names");
    let first = reply(&mut s);
    assert!(
        first.starts_with('L'),
        "with SOND_DEBUG_WAIT=1 the program stops at its first statement: {first:?}"
    );
    s.write_all(b"c").expect("the continue command must be writable");
    assert_eq!(finish(&mut run), Some(42), "after `c` the program runs to its end");
}

#[test]
fn without_the_wait_variable_a_client_that_connects_later_is_served() {
    // A program that loops long enough for a client to connect while it runs.
    let dir = case_dir("late-client");
    set_mode(&dir, 0o700);
    let src = dir.join("prog.snd");
    std::fs::write(
        &src,
        "fn main() -> i64 {\n    let mut i = 0\n    for i < 50000000 {\n        i = i + 1\n    }\n    42\n}\n",
    )
    .expect("the source must be writable");
    let bin = dir.join("prog");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&src)
        .arg("--debug")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sock = dir.join("late.sock");
    let mut run = start(&bin, &dir, &[("SOND_DEBUG_SOCK", &sock)], false);
    let mut s = connect(&sock).expect("the running program must listen on its socket");
    let stop = reply(&mut s);
    assert!(stop.starts_with('L'), "a client that attaches is told where the program stopped: {stop:?}");
    s.write_all(b"q").expect("the detach command must be writable");
    drop(s);
    let _ = finish(&mut run);
}

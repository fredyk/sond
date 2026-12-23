// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `let child = fork(caps) { body }`: a process fork that cannot be misused.
//!
//! The block is the only way to fork in ordinary code. The child runs the body and exits at its
//! end, also through `return` or a `break` that leaves the block; it keeps only the names listed
//! in the parentheses and the descriptors among them; a `proc` is consumed exactly once by
//! `wait(child)` or `detach(child)`; and a fork while a `spawn`ed thread may be running is a
//! compile error. Every case goes through the real `sondc` binary and, where it compiles, the
//! real program is run and what it did is measured.

use std::path::{Path, PathBuf};
use std::process::Command;

const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fork-block-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
    p
}

/// Runs `sondc` on `entry`: whether it succeeded, and everything it printed.
fn run_sondc(entry: &Path) -> (bool, String) {
    let out_bin = entry.with_extension("bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(&out_bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    (out.status.success(), said)
}

/// Compiles `src`, runs it, and returns its exit code and standard output. The program runs under
/// a deadline so a fork that leaves a child behind holding the pipe cannot hang the suite.
fn compile_and_run(case: &str, src: &str) -> (i32, String) {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let (ok, said) = run_sondc(&entry);
    assert!(ok, "`{case}` must compile, but sondc refused it:\n{said}");
    let bin = entry.with_extension("bin");
    let stdout_path = dir.join("stdout.txt");
    let file = std::fs::File::create(&stdout_path).expect("stdout must be writable");
    let mut child = Command::new(&bin)
        .stdout(std::process::Stdio::from(file))
        .spawn()
        .expect("the compiled program must be runnable");
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait().expect("waiting on the program must work") {
            Some(s) => break s,
            None => {
                if started.elapsed() >= DEADLINE {
                    let _ = child.kill();
                    panic!("`{case}` ran past the deadline");
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    let out = std::fs::read_to_string(&stdout_path).unwrap_or_default();
    (
        status.code().expect("the program must exit normally, not by signal"),
        out,
    )
}

fn refuse(case: &str, src: &str) -> String {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let (ok, said) = run_sondc(&entry);
    let _ = std::fs::remove_file(entry.with_extension("bin"));
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

/// `body` is the body of `fn main`, line 1 being the first line after `fn main() -> i64 {`.
/// The refusal must name the function, the line of the offending statement and the fix `hint`.
fn assert_refused(case: &str, decls: &str, body: &str, line: u32, hint: &str) {
    let main_line = decls.lines().count().max(1) as u32 + 1;
    let src = format!("{decls}\nfn main() -> i64 {{\n{body}\n    0\n}}\n");
    let said = refuse(case, &src);
    assert!(
        said.contains("function `main`"),
        "`{case}`: the refusal must name `main`, got: {said}"
    );
    assert!(
        said.contains(&format!("at line {}", main_line + line)),
        "`{case}`: the refusal must name line {}, got: {said}",
        main_line + line
    );
    assert!(
        said.contains(hint),
        "`{case}`: the refusal must name the fix `{hint}`, got: {said}"
    );
}

// ── the form and its binding ─────────────────────────────────────────────────────────────────

#[test]
fn the_child_exit_status_comes_back_through_wait() {
    let (code, _) = compile_and_run(
        "status",
        "fn main() -> i64 {\n    let child = fork() {\n        return 7\n    }\n    wait(child)\n}\n",
    );
    assert_eq!(code, 7, "wait must return the child's exit status");
}

#[test]
fn a_child_that_reaches_the_end_of_its_block_exits_zero() {
    let (code, _) = compile_and_run(
        "end-of-block",
        "fn main() -> i64 {\n    let child = fork() {\n        let x = 5\n    }\n    wait(child)\n}\n",
    );
    assert_eq!(code, 0);
}

#[test]
fn a_detached_child_is_not_a_zombie_and_the_parent_goes_on() {
    let (code, out) = compile_and_run(
        "detach",
        "unsafe\nfn main() -> i64 {\n    let child = fork() {\n        write(fd_from_int(1), \"C\")\n    }\n    let r = detach(child)\n    write(fd_from_int(1), \"P\")\n    // No child of this process may be left, zombie or running: wait4(-1, WNOHANG) is ECHILD (-10).\n    unsafe {\n        if syscall(61, 0 - 1, 0, 1, 0) != 0 - 10 {\n            return 2\n        }\n    }\n    r\n}\n",
    );
    assert_eq!(code, 0, "detach must leave no child of this process behind");
    assert!(out.contains('P'), "the parent must run on: {out:?}");
}

// ── the child never runs the parent's code ───────────────────────────────────────────────────

#[test]
fn a_return_inside_the_block_ends_the_child_and_the_parent_code_after_it_never_runs_in_the_child() {
    let (code, out) = compile_and_run(
        "return-inside",
        "fn main() -> i64 {\n    let child = fork() {\n        if 1 == 1 {\n            return 3\n        }\n        write(fd_from_int(1), \"C\")\n    }\n    write(fd_from_int(1), \"P\")\n    wait(child)\n}\n",
    );
    assert_eq!(code, 3, "a return in the body must set the child's status");
    assert!(!out.contains('C'), "the child must not run past its return: {out:?}");
    assert!(out.contains('P'));
}

#[test]
fn a_break_out_of_the_block_ends_the_child_and_never_leaves_the_loop_in_the_child() {
    let (code, out) = compile_and_run(
        "break-out",
        "fn main() -> i64 {\n    let mut n = 0\n    for n < 1 {\n        let child = fork() {\n            if 1 == 1 {\n                break\n            }\n            write(fd_from_int(1), \"C\")\n        }\n        wait(child)\n        n = n + 1\n    }\n    write(fd_from_int(1), \"P\")\n    0\n}\n",
    );
    assert_eq!(code, 0);
    assert!(!out.contains('C'), "a break in the body must end the child: {out:?}");
    assert_eq!(out, "P", "the parent leaves the loop once, after its single wait");
}

// ── the proc is consumed exactly once ────────────────────────────────────────────────────────

#[test]
fn a_proc_that_is_never_consumed_is_refused_and_the_fix_is_named() {
    assert_refused(
        "unconsumed",
        "",
        "    let child = fork() {\n        return 1\n    }",
        1,
        "wait(child)",
    );
}

#[test]
fn a_proc_consumed_on_one_branch_only_is_refused() {
    assert_refused(
        "one-branch",
        "",
        "    let child = fork() {\n        return 1\n    }\n    if 1 == 1 {\n        wait(child)\n    }",
        1,
        "wait(child)",
    );
}

#[test]
fn a_proc_consumed_twice_is_refused() {
    assert_refused(
        "twice",
        "",
        "    let child = fork() {\n        return 1\n    }\n    detach(child)\n    wait(child)",
        1,
        "detach(child)",
    );
}

#[test]
fn a_proc_is_not_an_integer() {
    assert_refused(
        "proc-int",
        "",
        "    let child = fork() {\n        return 1\n    }\n    let n: i64 = child\n    wait(child)",
        1,
        "wait(child)",
    );
}

#[test]
fn a_proc_can_not_be_passed_to_a_function_instead_of_waited_for() {
    assert_refused(
        "proc-arg",
        "fn takes(n: i64) -> i64 { n }",
        "    let child = fork() {\n        return 1\n    }\n    takes(child)",
        1,
        "wait(child)",
    );
}

#[test]
fn a_proc_still_open_when_the_function_returns_is_refused() {
    assert_refused(
        "return-open",
        "",
        "    let child = fork() {\n        return 1\n    }\n    return 0",
        1,
        "wait(child)",
    );
}

// ── descriptors and names ────────────────────────────────────────────────────────────────────

#[test]
fn an_unlisted_fd_is_refused_inside_the_body_and_the_fix_names_the_list() {
    assert_refused(
        "unlisted-fd",
        "",
        "    let f: fd = fd_from_int(1)\n    let child = fork() {\n        write(f, \"x\")\n    }\n    wait(child)",
        3,
        "fork(f)",
    );
}

#[test]
fn an_unlisted_local_is_refused_inside_the_body() {
    assert_refused(
        "unlisted-local",
        "",
        "    let n = 4\n    let child = fork() {\n        return n\n    }\n    wait(child)",
        3,
        "fork(n)",
    );
}

#[test]
fn a_listed_fd_is_usable_inside_the_body() {
    let (code, out) = compile_and_run(
        "listed-fd",
        "fn main() -> i64 {\n    let f: fd = fd_from_int(1)\n    let child = fork(f) {\n        write(f, \"C\")\n    }\n    wait(child)\n    write(f, \"P\")\n    0\n}\n",
    );
    assert_eq!(code, 0);
    assert!(out.contains('C') && out.contains('P'), "both sides print: {out:?}");
}

#[test]
fn the_child_closes_every_unlisted_descriptor_before_the_body_runs() {
    let (code, _) = compile_and_run(
        "closes-unlisted",
        "unsafe\nfn main() -> i64 {\n    unsafe { syscall(33, 1, 9) }\n    let child = fork() {\n        unsafe {\n            if syscall(72, 9, 1) < 0 {\n                return 1\n            }\n        }\n        return 0\n    }\n    wait(child)\n}\n",
    );
    assert_eq!(code, 1, "the unlisted descriptor must be closed in the child");
}

#[test]
fn the_child_keeps_a_listed_descriptor_open() {
    let (code, _) = compile_and_run(
        "keeps-listed",
        "unsafe\nfn main() -> i64 {\n    let extra = unsafe { fd_from_int(syscall(32, 1)) }\n    let child = fork(extra) {\n        unsafe {\n            if syscall(72, int_from_fd(extra), 1) < 0 {\n                return 1\n            }\n        }\n        return 0\n    }\n    wait(child)\n}\n",
    );
    assert_eq!(code, 0, "a listed descriptor must survive into the child");
}

// ── fork while a thread may be running ───────────────────────────────────────────────────────

#[test]
fn a_fork_in_a_function_that_spawns_is_refused() {
    let said = refuse(
        "spawn-same",
        "fn work() -> i64 { 0 }\nfn main() -> i64 {\n    spawn work()\n    let child = fork() {\n        return 1\n    }\n    wait(child)\n}\n",
    );
    assert!(said.contains("thread may be running"), "must say why: {said}");
    assert!(said.contains("function `main`"), "must name the function: {said}");
}

#[test]
fn a_fork_reached_through_a_callee_of_a_spawning_function_is_refused() {
    let said = refuse(
        "spawn-callee",
        "fn forks() -> i64 {\n    let child = fork() {\n        return 1\n    }\n    wait(child)\n}\nfn main() -> i64 {\n    spawn forks()\n    0\n}\n",
    );
    assert!(said.contains("thread may be running"), "must say why: {said}");
    assert!(said.contains("function `forks`"), "must name the function: {said}");
}

#[test]
fn a_fork_in_a_function_that_calls_a_spawning_callee_is_refused() {
    let said = refuse(
        "spawn-under",
        "fn work() -> i64 { 0 }\nfn starts() -> i64 {\n    spawn work()\n    0\n}\nfn main() -> i64 {\n    starts()\n    let child = fork() {\n        return 1\n    }\n    wait(child)\n}\n",
    );
    assert!(said.contains("thread may be running"), "must say why: {said}");
    assert!(said.contains("function `main`"), "must name the function: {said}");
}

// ── the raw syscall and the block compile, with a warning that names the way out ──────────────

/// Compiles `src`, which must succeed, and returns what sondc printed on stderr.
fn compile_warning(case: &str, src: &str) -> String {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(entry.with_extension("bin"))
        .output()
        .expect("sondc must be runnable");
    assert!(
        out.status.success(),
        "`{case}` must compile, but sondc refused it:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A warning must name the function, the line and the way out (`spawn` or `par`).
fn assert_warned(case: &str, said: &str, line: u32) {
    assert!(said.contains("warning"), "`{case}` must warn, got: {said}");
    assert!(
        said.contains("function `main`"),
        "`{case}`: the warning must name `main`, got: {said}"
    );
    assert!(
        said.contains(&format!("at line {line}")),
        "`{case}`: the warning must name line {line}, got: {said}"
    );
    assert!(
        said.contains("spawn") && said.contains("par"),
        "`{case}`: the warning must name `spawn` or `par`, got: {said}"
    );
}

#[test]
fn a_raw_fork_syscall_compiles_and_warns_with_function_line_and_spawn_or_par() {
    let said = compile_warning(
        "raw-fork",
        "unsafe\nfn main() -> i64 {\n    let pid = unsafe { syscall(57) }\n    0\n}\n",
    );
    assert_warned("raw-fork", &said, 3);
}

#[test]
fn a_raw_clone_and_vfork_compile_and_warn_too() {
    for (case, call) in [("raw-clone", "syscall(56, 17, 0, 0, 0, 0)"), ("raw-vfork", "syscall(58)")] {
        let said = compile_warning(case, &format!("unsafe\nfn main() -> i64 {{\n    unsafe {{ {call} }}\n    0\n}}\n"));
        assert_warned(case, &said, 3);
    }
}

#[test]
fn a_fork_block_compiles_and_warns_with_function_line_and_spawn_or_par() {
    let said = compile_warning(
        "block-warns",
        "fn main() -> i64 {\n    let child = fork() {\n        return 7\n    }\n    wait(child)\n}\n",
    );
    assert_warned("block-warns", &said, 2);
}

#[test]
fn the_stdlib_proc_run_compiles_without_the_fork_warning() {
    // fork then exec cannot be spawn or par: the stdlib's `run` is exempt, and only that one.
    let proc_snd = format!("{}/../lib/x86_64/linux/proc.snd", env!("CARGO_MANIFEST_DIR"));
    let src = format!(
        "include \"{proc_snd}\"\n\nfn main() -> i64 {{\n    let argv: i64[1]\n    argv[0] = 0\n    run(0, argv)\n}}\n"
    );
    let dir = case_dir("stdlib-run");
    let entry = write(&dir, "prog.snd", &src);
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(entry.with_extension("bin"))
        .output()
        .expect("sondc must be runnable");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "the stdlib run must compile: {said}");
    assert!(!said.contains("warning"), "the stdlib run must not warn: {said}");
}

#[test]
fn a_user_function_named_run_with_a_fork_still_warns() {
    // Only the stdlib's `run` is exempt: a user's own `run` is user code and still warns.
    let said = compile_warning(
        "user-run",
        "fn run() -> i64 {\n    let child = fork() {\n        return 7\n    }\n    wait(child)\n}\nfn main() -> i64 {\n    run()\n}\n",
    );
    assert!(said.contains("function `run` at line 2"), "must warn about the user's run: {said}");
}

// ── fork failure is a value, not silence ─────────────────────────────────────────────────────

#[test]
fn a_fork_that_cannot_happen_is_observable_through_wait() {
    // RLIMIT_NPROC = 0 for this user: the fork fails with EAGAIN (-11). The body must not run in
    // the parent, and wait returns the negative errno instead of a made-up exit status.
    let (code, out) = compile_and_run(
        "fork-fails",
        "unsafe\nfn main() -> i64 {\n    let lim: i64[2]\n    unsafe { *(lim as *i64) = 0 }\n    unsafe { *((lim + 8) as *i64) = 0 }\n    unsafe { syscall(302, 0, 6, lim, 0) }\n    let child = fork() {\n        write(fd_from_int(1), \"C\")\n    }\n    let r = wait(child)\n    if r == 0 - 11 {\n        return 42\n    }\n    1\n}\n",
    );
    assert_eq!(code, 42, "wait must report the EAGAIN of a failed fork");
    assert!(!out.contains('C'), "the body must never run when the fork failed: {out:?}");
}

// ── a spawn-free fork is accepted, and a fork in a loop is allowed ───────────────────────────

#[test]
fn a_fork_inside_a_loop_is_accepted_when_each_iteration_consumes_its_child() {
    let (code, _) = compile_and_run(
        "loop",
        "fn main() -> i64 {\n    let mut n = 0\n    let mut bad = 0\n    for n < 3 {\n        let child = fork() {\n            return 0\n        }\n        bad = bad + wait(child)\n        n = n + 1\n    }\n    bad\n}\n",
    );
    assert_eq!(code, 0);
}

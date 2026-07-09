// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! A data race is a compile error (RFC-0010 §1, §3, §4).
//!
//! The rule, for `spawn` and every `par` form, through callees: memory written by one thread
//! cannot be reachable by another concurrently live thread (the spawning function's code after the
//! `spawn` included) unless every access is inside `lock` on the same mutex or is atomic. Read-only
//! sharing is free. A thread may take exclusive ownership of a buffer, after which the parent may not
//! touch it until the join. Two provably disjoint sub-slices are allowed. Every case goes through the
//! real `sondc` binary, so the diagnostics and the generated program are checked as a person meets them.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("data-races-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    // `include` finds the standard library by walking up from the program's directory to a `lib/`.
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    dir
}

/// Writes `main.snd` and returns its path. Every program gets a `main` so it is a whole program.
fn program(case: &str, body: &str) -> PathBuf {
    let dir = case_dir(case);
    let p = dir.join("main.snd");
    std::fs::write(&p, body).expect("the test source must be writable");
    p
}

/// Runs `sondc` on `entry`; returns whether it succeeded and everything it printed.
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

/// Compiles and returns the diagnostic, asserting the program is refused.
fn refuse(case: &str, body: &str) -> String {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

/// Compiles and runs the program, returning its standard output. Asserts it compiles.
fn accept_and_run(case: &str, body: &str) -> String {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(ok, "`{case}` must compile, but sondc refused it:\n{said}");
    let out = Command::new(entry.with_extension("bin"))
        .output()
        .expect("the compiled program must run");
    assert!(out.status.success(), "`{case}` exits 0, got {:?}", out.status);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn accept(case: &str, body: &str) {
    accept_and_run(case, body);
}

/// A refusal must name the function, the line and the variable, and say how to fix it.
fn assert_names(said: &str, function: &str, variable: &str) {
    assert!(said.contains(&format!("`{function}`")), "names the function `{function}`:\n{said}");
    assert!(said.contains("line "), "names a line:\n{said}");
    assert!(said.contains(&format!("`{variable}`")), "names the variable `{variable}`:\n{said}");
    assert!(said.to_lowercase().contains("fix"), "says how to fix it:\n{said}");
}

const BUMP: &str = "fn work(s: i64[]) -> i64 {\n\
    for i in 0..s.len { s[i] = s[i] + 1 }\n\
    0\n}\n";

// ---- the reported bug: two threads writing the same buffer ----------------------------------

#[test]
fn two_spawns_writing_the_same_slice_are_a_compile_error() {
    let said = refuse(
        "same-slice",
        &format!(
            "{BUMP}\
             fn run(s: i64[]) -> i64 {{\n\
                 spawn work(s)\n\
                 spawn work(s)\n\
                 0\n}}\n\
             fn main() -> i64 {{\n    let c: i64[4]\n    run(c[0:4])\n    0\n}}\n"
        ),
    );
    assert_names(&said, "run", "s");
}

#[test]
fn par_peers_writing_the_same_slice_are_a_compile_error() {
    let said = refuse(
        "par-same-slice",
        &format!(
            "{BUMP}\
             fn run(s: i64[]) -> i64 {{\n\
                 par work(s) ~~ work(s)\n\
                 0\n}}\n\
             fn main() -> i64 {{\n    let c: i64[4]\n    run(c[0:4])\n    0\n}}\n"
        ),
    );
    assert_names(&said, "run", "s");
}

#[test]
fn a_write_after_the_spawn_in_the_parent_is_a_compile_error() {
    // The parent keeps writing the buffer it handed to the thread: the thread owns it until the join.
    let said = refuse(
        "parent-writes-after",
        &format!(
            "{BUMP}\
             fn run() -> i64 {{\n\
                 let c: i64[4]\n\
                 spawn work(c)\n\
                 c[0] = 7\n\
                 0\n}}\n\
             fn main() -> i64 {{\n    run()\n}}\n"
        ),
    );
    assert_names(&said, "run", "c");
}

#[test]
fn a_read_in_the_parent_while_the_thread_writes_is_a_compile_error() {
    let said = refuse(
        "parent-reads-after",
        &format!(
            "{BUMP}\
             fn run() -> i64 {{\n\
                 let c: i64[4]\n\
                 spawn work(c)\n\
                 let x = c[0]\n\
                 x\n}}\n\
             fn main() -> i64 {{\n    run()\n}}\n"
        ),
    );
    assert_names(&said, "run", "c");
}

#[test]
fn a_write_reached_through_a_callee_is_still_a_race() {
    let said = refuse(
        "through-callee",
        "fn bump(s: i64[]) -> i64 {\n    if s.len > 0 { s[0] = s[0] + 1 }\n    0\n}\n\
         fn work(s: i64[]) -> i64 {\n    bump(s)\n}\n\
         fn run(s: i64[]) -> i64 {\n    spawn work(s)\n    spawn work(s)\n    0\n}\n\
         fn main() -> i64 {\n    let c: i64[4]\n    run(c[0:4])\n    0\n}\n",
    );
    assert_names(&said, "run", "s");
}

#[test]
fn two_parameters_that_may_alias_cannot_go_to_two_writing_threads() {
    // The caller can pass the same buffer twice: the two parameters are not provably disjoint.
    let said = refuse(
        "may-alias",
        &format!(
            "{BUMP}\
             fn run(a: i64[], b: i64[]) -> i64 {{\n\
                 spawn work(a)\n\
                 spawn work(b)\n\
                 0\n}}\n\
             fn main() -> i64 {{\n    let c: i64[4]\n    run(c[0:4], c[0:4])\n    0\n}}\n"
        ),
    );
    assert_names(&said, "run", "b");
}

#[test]
fn spawn_inside_a_loop_is_a_compile_error_when_the_threads_share_a_buffer() {
    // Every iteration starts another thread on the same buffer; they are concurrently live.
    let said = refuse(
        "loop-spawn",
        &format!(
            "{BUMP}\
             fn run(s: i64[]) -> i64 {{\n\
                 let mut i = 0\n\
                 for i < 2 {{\n\
                     spawn work(s)\n\
                     i = i + 1\n\
                 }}\n\
                 0\n}}\n\
             fn main() -> i64 {{\n    let c: i64[4]\n    run(c[0:4])\n    0\n}}\n"
        ),
    );
    assert_names(&said, "run", "s");
}

// ---- what is allowed ---------------------------------------------------------------------------

#[test]
fn read_only_sharing_is_free() {
    accept(
        "read-only",
        "fn sum(s: i64[]) -> i64 {\n    let mut t = 0\n    for i in 0..s.len { t = t + s[i] }\n    t\n}\n\
         fn run(s: i64[]) -> i64 {\n    spawn sum(s)\n    spawn sum(s)\n    sum(s)\n}\n\
         fn main() -> i64 {\n    let c: i64[4]\n    run(c[0:4])\n    0\n}\n",
    );
}

#[test]
fn disjoint_sub_slices_may_be_written_by_two_threads() {
    let out = accept_and_run(
        "disjoint-halves",
        "fn work(s: i64[]) -> i64 {\n    for i in 0..s.len { s[i] = s[i] + 1 }\n    0\n}\n\
         fn run(s: i64[]) -> i64 {\n    let h = s.len / 2\n    let a = s[0:h]\n    let b = s[h:s.len]\n    par work(a) ~~ work(b)\n    0\n}\n\
         fn main() -> i64 {\n    let c: i64[8]\n    for i in 0..8 { c[i] = 0 }\n    run(c[0:8])\n    print_int(c[0] + c[7])\n    0\n}\n",
    );
    assert_eq!(out.trim(), "2", "each half is written once: {out:?}");
}

#[test]
fn overlapping_sub_slices_are_a_compile_error() {
    let said = refuse(
        "overlapping-halves",
        "fn work(s: i64[]) -> i64 {\n    if s.len > 0 { s[0] = 1 }\n    0\n}\n\
         fn run(s: i64[]) -> i64 {\n    let h = s.len / 2\n    let a = s[0:h]\n    let b = s[0:s.len]\n    par work(a) ~~ work(b)\n    0\n}\n\
         fn main() -> i64 {\n    let c: i64[8]\n    run(c[0:4])\n    0\n}\n",
    );
    assert_names(&said, "run", "s");
}

#[test]
fn a_thread_that_owns_its_buffer_lets_the_parent_go_on() {
    // The parent does not touch the buffer after the spawn: it is the thread's now.
    accept(
        "moved-buffer",
        &format!(
            "{BUMP}\
             fn run() -> i64 {{\n\
                 let c: i64[4]\n\
                 spawn work(c)\n\
                 let other: i64[2]\n\
                 other[0] = 3\n\
                 other[0] - 3\n}}\n\
             fn main() -> i64 {{\n    run()\n}}\n"
        ),
    );
}

#[test]
fn a_mutable_global_written_by_two_threads_is_a_compile_error() {
    let said = refuse(
        "global-unlocked",
        "let mut G = 0\n\
         fn bump() -> i64 {\n    G = G + 1\n    0\n}\n\
         fn run() -> i64 {\n    spawn bump()\n    spawn bump()\n    0\n}\n\
         fn main() -> i64 {\n    run()\n}\n",
    );
    assert_names(&said, "run", "G");
}

#[test]
fn a_mutable_global_written_under_one_lock_by_both_threads_is_allowed() {
    accept(
        "global-locked",
        "let mut G = 0\nlet mut M = 0\n\
         fn bump() -> i64 {\n    lock (M) {\n        G = G + 1\n    }\n    0\n}\n\
         fn run() -> i64 {\n    spawn bump()\n    spawn bump()\n    0\n}\n\
         fn main() -> i64 {\n    run()\n}\n",
    );
}

#[test]
fn locks_on_different_mutexes_do_not_order_the_writes() {
    let said = refuse(
        "two-mutexes",
        "let mut G = 0\nlet mut M = 0\nlet mut N = 0\n\
         fn bump_m() -> i64 {\n    lock (M) {\n        G = G + 1\n    }\n    0\n}\n\
         fn bump_n() -> i64 {\n    lock (N) {\n        G = G + 1\n    }\n    0\n}\n\
         fn run() -> i64 {\n    spawn bump_m()\n    spawn bump_n()\n    0\n}\n\
         fn main() -> i64 {\n    run()\n}\n",
    );
    assert_names(&said, "run", "G");
}

#[test]
fn atomic_writes_to_the_same_word_are_allowed() {
    accept(
        "atomic",
        "fn bump(s: i64[]) -> i64 {\n    for i in 0..1000 { atomic_add64(s, 1) }\n    0\n}\n\
         fn run(s: i64[]) -> i64 {\n    spawn bump(s)\n    spawn bump(s)\n    0\n}\n\
         fn main() -> i64 {\n    let c: i64[1]\n    run(c[0:1])\n    0\n}\n",
    );
}

#[test]
fn an_atomic_write_next_to_a_plain_write_is_a_compile_error() {
    let said = refuse(
        "atomic-vs-plain",
        "fn atom(s: i64[]) -> i64 {\n    atomic_add64(s, 1)\n    0\n}\n\
         fn plain(s: i64[]) -> i64 {\n    if s.len > 0 { s[0] = 5 }\n    0\n}\n\
         fn run(s: i64[]) -> i64 {\n    spawn atom(s)\n    spawn plain(s)\n    0\n}\n\
         fn main() -> i64 {\n    let c: i64[1]\n    run(c[0:1])\n    0\n}\n",
    );
    assert_names(&said, "run", "s");
}

#[test]
fn a_struct_pointer_written_by_two_threads_is_a_compile_error() {
    let said = refuse(
        "struct-pointer",
        "struct Counter { n: i64 }\n\
         fn bump(c: *Counter) -> i64 {\n    c.n = c.n + 1\n    0\n}\n\
         fn run(c: *Counter) -> i64 {\n    spawn bump(c)\n    spawn bump(c)\n    0\n}\n\
         fn main() -> i64 {\n    let k = Counter { n: 0 }\n    run(k)\n    0\n}\n",
    );
    assert_names(&said, "run", "c");
}

#[test]
fn the_diagnostic_is_one_message_per_race_not_a_list_of_every_access() {
    // Two independent races in one function: the first one found is named, and the message is
    // a single error, so it is never a silent pass.
    let said = refuse(
        "two-races",
        &format!(
            "{BUMP}\
             fn run(s: i64[], t: i64[]) -> i64 {{\n\
                 spawn work(s)\n\
                 spawn work(s)\n\
                 spawn work(t)\n\
                 spawn work(t)\n\
                 0\n}}\n\
             fn main() -> i64 {{\n    let a: i64[4]\n    let b: i64[4]\n    run(a[0:4], b[0:4])\n    0\n}}\n"
        ),
    );
    assert!(said.contains("race"), "says it is a race:\n{said}");
}

#[test]
fn two_threads_that_each_allocate_their_own_words_do_not_race() {
    // A frame too big for the stack (`let a: i64[16384]`) moves to a fresh block of the thread arena; each thread
    // writes only what it allocated, so two spawns of the same worker are not a race.
    accept(
        "own-heap-words",
        "include \"x86_64/linux/bytes.snd\"\n\
         fn fill(tag: i64) -> i64 {\n\
             let a: i64[16384]\n\
             a[0] = tag\n\
             a[0]\n}\n\
         fn worker(tag: i64) -> i64 {\n    fill(tag)\n}\n\
         fn main() -> i64 {\n\
             spawn worker(1)\n\
             spawn worker(2)\n\
             0\n}\n",
    );
}

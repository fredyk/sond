// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0010, "Both forms of spawn, and what the block captures": both `spawn f(args)` and
//! `spawn { block }` are written. The block captures by value what it uses from the enclosing
//! function: each captured variable is copied at the `spawn`, a captured struct travels by value
//! like any struct argument, and a captured pointer is shared, so the race checker treats it as it
//! treats a pointer passed to `spawn f(p)`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("spawn-block-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    dir
}

fn program(case: &str, body: &str) -> PathBuf {
    let p = case_dir(case).join("main.snd");
    std::fs::write(&p, body).expect("the test source must be writable");
    p
}

fn run_sondc(entry: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(entry.with_extension("bin"))
        .output()
        .expect("sondc must be runnable");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    (out.status.success(), said)
}

fn refuse(case: &str, body: &str) -> String {
    let (ok, said) = run_sondc(&program(case, body));
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

fn run(case: &str, body: &str) -> String {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(ok, "`{case}` must compile, but sondc refused it:\n{said}");
    let out = Command::new(entry.with_extension("bin")).output().expect("the compiled program must run");
    assert!(out.status.success(), "`{case}` exits 0, got {:?}", out.status);
    // `print_int` may end each number with a newline; the tests compare the digits only.
    String::from_utf8_lossy(&out.stdout).split_whitespace().collect()
}

#[test]
fn a_spawn_block_runs_on_a_thread_and_is_joined() {
    let out = run(
        "runs",
        "fn go_on() -> i64 {\n    spawn {\n        print_int(41 + 1)\n    }\n    0\n}\n\
         fn main() -> i64 {\n    go_on()\n    print_int(7)\n    0\n}\n",
    );
    assert_eq!(out, "427", "the block ran, and was joined before the caller went on: {out:?}");
}

#[test]
fn the_call_form_still_compiles_and_runs() {
    let out = run(
        "call-form",
        "fn show(n: i64) -> i64 {\n    print_int(n)\n    0\n}\n\
         fn go_on() -> i64 {\n    spawn show(5)\n    0\n}\n\
         fn main() -> i64 {\n    go_on()\n    0\n}\n",
    );
    assert_eq!(out, "5");
}

#[test]
fn a_captured_variable_is_copied_at_the_spawn() {
    // The parent changes `n` after the spawn; the thread got its own copy at the spawn.
    let out = run(
        "copied",
        "fn go_on() -> i64 {\n    let mut n: i64 = 3\n    spawn {\n        print_int(n)\n    }\n    n = 9\n    n - 9\n}\n\
         fn main() -> i64 {\n    go_on()\n    0\n}\n",
    );
    assert_eq!(out, "3", "the thread saw the value `n` had at the spawn: {out:?}");
}

#[test]
fn a_captured_struct_travels_by_value() {
    let out = run(
        "struct",
        "struct Point { x: i64, y: i64 }\n\
         fn go_on() -> i64 {\n    let p: Point = Point { x: 2, y: 5 }\n    spawn {\n        print_int(p.x * 10 + p.y)\n    }\n    0\n}\n\
         fn main() -> i64 {\n    go_on()\n    0\n}\n",
    );
    assert_eq!(out, "25");
}

#[test]
fn a_spawn_block_cannot_assign_to_what_it_captured() {
    let said = refuse(
        "assign-capture",
        "fn go_on() -> i64 {\n    let n: i64 = 3\n    spawn {\n        n = 4\n    }\n    0\n}\n\
         fn main() -> i64 {\n    go_on()\n}\n",
    );
    assert!(said.contains("E3002"), "{said}");
    assert!(said.contains("spawn"), "the message speaks of the spawn block, not of a lambda: {said}");
}

#[test]
fn a_race_on_a_captured_pointer_is_the_same_compile_error_as_with_the_call_form() {
    let body = |spawns: &str| {
        format!(
            "struct Counter {{ n: i64 }}\n\
             fn bump(c: *Counter) -> i64 {{\n    c.n = c.n + 1\n    0\n}}\n\
             fn run(c: *Counter) -> i64 {{\n{spawns}    0\n}}\n\
             fn main() -> i64 {{\n    let k = Counter {{ n: 0 }}\n    run(k)\n    0\n}}\n"
        )
    };
    let by_call = refuse("race-call", &body("    spawn bump(c)\n    spawn bump(c)\n"));
    let by_block = refuse(
        "race-block",
        &body("    spawn {\n        bump(c)\n    }\n    spawn {\n        bump(c)\n    }\n"),
    );
    for said in [&by_call, &by_block] {
        assert!(said.contains("`run`"), "names the function `run`:\n{said}");
        assert!(said.contains("`c`"), "names the variable `c`:\n{said}");
        assert!(said.contains("line "), "names a line:\n{said}");
    }
    assert!(by_call.contains("data race") && by_block.contains("data race"), "{by_call}\n---\n{by_block}");
    assert!(by_block.contains("the spawn block"), "the block is named as such, not by its lifted name:\n{by_block}");
}

#[test]
fn exit_inside_a_spawn_block_is_refused_like_in_a_spawned_function() {
    let said = refuse(
        "exit",
        "fn go_on() -> i64 {\n    spawn {\n        exit(1)\n    }\n    0\n}\n\
         fn main() -> i64 {\n    go_on()\n}\n",
    );
    assert!(said.to_lowercase().contains("spawn"), "{said}");
}

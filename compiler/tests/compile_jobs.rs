// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `sondc -j N` (and `SONDC_JOBS`) only chooses how many threads emit the functions. The binary is
//! the same for every N, and a job count below one is refused.

use std::path::Path;
use std::process::Command;

/// A program of 40 functions, each with a string literal, and a `main` calling the last of them.
fn write_program(dir: &Path) -> std::path::PathBuf {
    let src = dir.join("prog.snd");
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!(
            "fn f{i}(x: i64) -> i64 {{\n    let s: string = \"text {i}\"\n    x + {i}\n}}\n"
        ));
    }
    text.push_str("fn main() -> i64 {\n    f39(1)\n}\n");
    std::fs::write(&src, text).unwrap();
    src
}

/// Compiles `src` with `args`, in a home of its own so the build cache cannot answer.
fn compile(dir: &Path, src: &Path, name: &str, args: &[&str]) -> std::process::Output {
    let home = dir.join(format!("home-{name}"));
    std::fs::create_dir_all(&home).unwrap();
    Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(src)
        .args(args)
        .arg("-o")
        .arg(dir.join("prog"))
        .env("HOME", &home)
        .output()
        .expect("sondc must be runnable")
}

#[test]
fn a_job_count_below_one_is_refused() {
    let dir = sondc::scratch::Scratch::new("sondc-jobs-refused");
    let src = write_program(dir.path());
    let out = compile(dir.path(), &src, "zero.bin", &["-j", "0"]);
    assert!(!out.status.success(), "`-j 0` must be refused");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("job count"), "the refusal must name the job count: {err}");
}

#[test]
fn the_binary_does_not_depend_on_the_job_count() {
    // Both builds write the same output path: the object's text can carry its own name.
    let dir = sondc::scratch::Scratch::new("sondc-jobs-same");
    let src = write_program(dir.path());
    let out = dir.path().join("prog");
    let one = compile(dir.path(), &src, "one", &["-j", "1"]);
    assert!(one.status.success(), "{}", String::from_utf8_lossy(&one.stderr));
    let one_bytes = std::fs::read(&out).unwrap();
    let eight = compile(dir.path(), &src, "eight", &["-j", "8"]);
    assert!(eight.status.success(), "{}", String::from_utf8_lossy(&eight.stderr));
    assert!(one_bytes == std::fs::read(&out).unwrap(), "-j 1 and -j 8 binaries differ");
}

#[test]
fn a_serial_build_is_the_same_on_every_run() {
    // Diagnostic for the job-count test: two `-j 1` builds of one program must agree, or the
    // difference between job counts is not what is being measured.
    let dir = sondc::scratch::Scratch::new("sondc-jobs-serial");
    let src = write_program(dir.path());
    let out = dir.path().join("prog");
    let first = compile(dir.path(), &src, "first", &["-j", "1"]);
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let first_bytes = std::fs::read(&out).unwrap();
    let second = compile(dir.path(), &src, "second", &["-j", "1"]);
    assert!(second.status.success(), "{}", String::from_utf8_lossy(&second.stderr));
    assert!(first_bytes == std::fs::read(&out).unwrap(), "two -j 1 builds differ");
}

/// A program whose functions from `f5` on call a builtin the hosted x86-64 backend does not emit,
/// so codegen panics in many functions at once.
fn write_failing_program(dir: &Path) -> std::path::PathBuf {
    let src = dir.join("failing.snd");
    let mut text = String::new();
    for i in 0..40 {
        if i >= 5 {
            text.push_str(&format!("fn f{i}(x: i64) -> i64 {{\n    serial_int(x)\n    x + {i}\n}}\n"));
        } else {
            text.push_str(&format!("fn f{i}(x: i64) -> i64 {{\n    x + {i}\n}}\n"));
        }
    }
    text.push_str("fn main() -> i64 {\n    f39(1)\n}\n");
    std::fs::write(&src, text).unwrap();
    src
}

#[test]
fn a_codegen_failure_reads_the_same_for_every_job_count() {
    // Workers that panic must not each print their own report: the diagnostics of `-j 8` are the
    // ones `-j 1` prints, the failure of the first function in source order, reported once.
    let dir = sondc::scratch::Scratch::new("sondc-jobs-failure");
    let src = write_failing_program(dir.path());
    let one = compile(dir.path(), &src, "fail-one", &["-j", "1"]);
    assert!(!one.status.success(), "the program must be refused");
    let eight = compile(dir.path(), &src, "fail-eight", &["-j", "8"]);
    assert!(!eight.status.success(), "the program must be refused");
    let one_err = String::from_utf8_lossy(&one.stderr);
    let eight_err = String::from_utf8_lossy(&eight.stderr);
    assert_eq!(eight_err.matches("[E3110]").count(), 1, "one report, not one per worker: {eight_err}");
    assert!(
        eight_err.contains("function `f5` at line 17"),
        "the report names the first function in source order and its line: {eight_err}"
    );
    assert!(
        !eight_err.contains("internal compiler error"),
        "a construct the back end does not emit is a refusal, not a crash: {eight_err}"
    );
    assert_eq!(one_err, eight_err, "-j 1 and -j 8 diagnostics differ");
}

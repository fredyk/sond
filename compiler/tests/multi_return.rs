// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0027: a function returns several values: `-> (T1, T2)`, `return a, b`, `let q, r = f()`.


use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("unsafe-files-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
    p
}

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
    let _ = std::fs::remove_file(&out_bin);
    (out.status.success(), said)
}

fn refuse(entry: &Path) -> String {
    let (ok, said) = run_sondc(entry);
    assert!(!ok, "`{}` must NOT compile, but sondc accepted it:\n{said}", entry.display());
    said
}

fn accept(entry: &Path) {
    let (ok, said) = run_sondc(entry);
    assert!(ok, "`{}` must compile, but sondc refused it:\n{said}", entry.display());
}


fn refused_alone(case: &str, src: &str) -> String {
    let dir = case_dir(case);
    refuse(&write(&dir, "prog.snd", src))
}

/// Compiles `src`, runs it and returns its exit status.
fn exit_of(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    assert!(
        out.status.success(),
        "`{case}` must compile, but sondc said:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    Command::new(&bin).status().expect("the program must run").code().expect("an exit code")
}


#[test]
fn a_function_returns_two_values_and_the_caller_binds_both() {
    let src = "fn pair(a: i64) -> (i64, i64) {\n    return a + 1, a * 2\n}\nfn main() -> i64 {\n    let x, y = pair(20)\n    x + y - 19\n}\n";
    assert_eq!(exit_of("two", src), 42);
}

#[test]
fn three_values_and_an_underscore_that_skips_one() {
    let src = "fn trio(a: i64) -> (i64, i64, i64) {\n    return a, a + 1, a + 2\n}\nfn main() -> i64 {\n    let p, _, r = trio(20)\n    p + r\n}\n";
    assert_eq!(exit_of("three", src), 42);
}

#[test]
fn a_return_of_several_values_needs_a_signature_that_declares_them() {
    let said = refused_alone(
        "undeclared",
        "fn one(a: i64) -> i64 {\n    return a, a\n}\nfn main() -> i64 { one(1) }\n",
    );
    assert!(said.contains("E2701"), "{said}");
}

#[test]
fn a_return_with_the_wrong_number_of_values_is_refused() {
    let said = refused_alone(
        "arity",
        "fn two(a: i64) -> (i64, i64) {\n    return a, a, a\n}\nfn main() -> i64 { 0 }\n",
    );
    assert!(said.contains("E2702"), "{said}");
}

#[test]
fn more_than_eight_values_are_refused() {
    let said = refused_alone(
        "nine-values",
        "fn nine(a: i64) -> (i64, i64, i64, i64, i64, i64, i64, i64, i64) {\n    return a, a, a, a, a, a, a, a, a\n}\nfn main() -> i64 { 0 }\n",
    );
    assert!(said.contains("E2704"), "{said}");
    assert!(said.contains("9"), "the refusal names how many values were declared: {said}");
}

#[test]
fn eight_values_are_still_accepted() {
    let src = "fn eight(a: i64) -> (i64, i64, i64, i64, i64, i64, i64, i64) {\n    return a, a, a, a, a, a, a, a + 1\n}\nfn main() -> i64 {\n    let _, _, _, _, _, _, _, h = eight(41)\n    h\n}\n";
    assert_eq!(exit_of("eight-values", src), 42);
}

#[test]
fn a_let_with_more_targets_than_results_is_refused() {
    let said = refused_alone(
        "let-more-targets",
        "fn pair(a: i64) -> (i64, i64) {\n    return a, a\n}\nfn main() -> i64 {\n    let x, y, z = pair(1)\n    x\n}\n",
    );
    assert!(said.contains("E2703"), "{said}");
    assert!(
        said.contains("3") && said.contains("2"),
        "the refusal names both counts: {said}"
    );
}

#[test]
fn a_let_with_fewer_targets_than_results_is_refused_when_the_callee_comes_later() {
    let said = refused_alone(
        "let-fewer-targets-later",
        "fn main() -> i64 {\n    let x, y = trio(1)\n    x\n}\nfn trio(a: i64) -> (i64, i64, i64) {\n    return a, a, a\n}\n",
    );
    assert!(said.contains("E2703"), "{said}");
}

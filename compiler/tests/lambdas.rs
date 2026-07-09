// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0030: lambdas are lifted to `lmbd_anon_<n>` functions at compile time.


use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lambdas-{}-{}", std::process::id(), case));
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
fn a_lambda_bound_to_a_name_is_called_like_a_function() {
    let src = "fn main() -> i64 {\n    let double = fn(x: i64) => x * 2\n    double(21)\n}\n";
    assert_eq!(exit_of("bound", src), 42);
}

#[test]
fn a_lambda_keeps_the_value_it_captured() {
    let src = "fn main() -> i64 {\n    let k = 40\n    let add = fn(x: i64) => x + k\n    add(2)\n}\n";
    assert_eq!(exit_of("capture", src), 42);
}

#[test]
fn a_lambda_is_passed_where_a_function_type_is_expected() {
    let src = "fn apply(f: fn(i64) -> i64, v: i64) -> i64 {\n    f(v)\n}\nfn main() -> i64 {\n    apply(fn(x) => x + 1, 41)\n}\n";
    assert_eq!(exit_of("argument", src), 42);
}

#[test]
fn a_capturing_lambda_and_a_named_function_both_go_through_the_same_parameter() {
    let src = "fn apply(f: fn(i64) -> i64, v: i64) -> i64 {\n    f(v)\n}\nfn inc(x: i64) -> i64 {\n    x + 1\n}\nfn main() -> i64 {\n    let k = 20\n    apply(fn(x) => x + k, 1) + apply(inc, 20)\n}\n";
    assert_eq!(exit_of("both", src), 42);
}

#[test]
fn a_block_lambda_runs_its_statements() {
    let src = "fn main() -> i64 {\n    let f = fn(x: i64) -> i64 {\n        let y = x + 1\n        return y * 2\n    }\n    f(20)\n}\n";
    assert_eq!(exit_of("block", src), 42);
}

#[test]
fn a_lambda_cannot_be_returned() {
    let said = refused_alone("returned", "fn mk() -> i64 {\n    return fn(x: i64) => x\n}\nfn main() -> i64 { 0 }\n");
    assert!(said.contains("E3003"), "{said}");
}

#[test]
fn a_lambda_cannot_assign_to_what_it_captured() {
    let said = refused_alone(
        "assigns",
        "fn main() -> i64 {\n    let n = 1\n    let g = fn() -> i64 {\n        n = 2\n        return n\n    }\n    g()\n}\n",
    );
    assert!(said.contains("E3002"), "{said}");
}

#[test]
fn a_captured_mutable_that_changes_later_is_refused() {
    let said = refused_alone(
        "mutable",
        "fn main() -> i64 {\n    let mut n = 1\n    let g = fn() => n\n    n = 2\n    g()\n}\n",
    );
    assert!(said.contains("E3001"), "{said}");
}

#[test]
fn a_parameter_type_that_cannot_be_inferred_is_refused() {
    let said = refused_alone("untyped", "fn main() -> i64 {\n    let g = fn(x) => x\n    g(1)\n}\n");
    assert!(said.contains("E3004"), "{said}");
}

#[test]
fn a_lambda_written_in_an_unsafe_file_may_do_what_that_file_may_do() {
    let dir = case_dir("lambda-in-unsafe-file");
    let entry = write(
        &dir,
        "prog.snd",
        "unsafe\nfn main() -> i64 {\n    let get = fn() -> i64 {\n        let w: i64[1]\n        unsafe {\n            *(w as *i64) = 7\n            *(w as *i64)\n        }\n    }\n    get()\n}\n",
    );
    accept(&entry);
}

#[test]
fn a_lambda_that_calls_itself_is_refused() {
    let said = refused_alone(
        "lambda-recursion",
        "fn main() -> i64 {\n    let down = fn(n: i64) -> i64 => if n == 0 { 0 } else { down(n - 1) }\n    down(3)\n}\n",
    );
    assert!(said.contains("E3005") && said.contains("named function"), "{said}");
}

#[test]
fn a_lambda_can_be_called_where_it_is_written() {
    let src = "fn main() -> i64 {\n    let k = 2\n    (fn(x: i64) => x * k + 1)(20)\n}\n";
    assert_eq!(exit_of("direct-call", src), 41);
}

#[test]
fn a_lambda_written_inside_a_provider_method_is_lifted() {
    let src = "port Bump {\n    fn bump(x: i64) -> i64\n}\nimpl Bump for host {\n    fn bump(x: i64) -> i64 {\n        let k = 5\n        let add = fn(y: i64) => y + k\n        add(x)\n    }\n}\nuse Bump\nfn main() -> i64 {\n    bump(37)\n}\n";
    assert_eq!(exit_of("provider-lambda", src), 42);
}

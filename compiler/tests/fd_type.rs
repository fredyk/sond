// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! A file descriptor is its own type: `fd`. No integer converts to it or from it in a call
//! argument, a return, a `let`, an assignment, a struct field or a global, there is no arithmetic
//! on it, and only `==` / `!=` against another `fd` compare it. The bridges are the explicit
//! `fd_from_int` / `int_from_fd`, for raw syscall boundaries only. Every case goes through the real
//! `sondc` binary, so the parser position and the semantic pass are checked as a person meets them.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fd-type-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
    p
}

/// Runs `sondc` on `entry` and returns whether it succeeded together with everything it printed.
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
    assert!(
        !ok,
        "`{}` must NOT compile, but sondc accepted it:\n{said}",
        entry.display()
    );
    said
}

fn accept(entry: &Path) {
    let (ok, said) = run_sondc(entry);
    assert!(
        ok,
        "`{}` must compile, but sondc refused it:\n{said}",
        entry.display()
    );
}

/// Writes `body` as `fn main` of a program, refuses it, and checks that the refusal names the
/// function and the line of the offending statement and offers the rewrite `hint`. `line` counts
/// the body's own lines from 1, so the test does not depend on how many declarations precede it.
fn assert_refused(kind: &str, decls: &str, body: &str, line: u32, hint: &str) {
    let dir = case_dir(kind);
    let src = format!("{decls}\nfn main() -> i64 {{\n{body}\n    0\n}}\n");
    let entry = write(&dir, "prog.snd", &src);
    let said = refuse(&entry);
    let main_line = decls.lines().count().max(1) as u32 + 1;
    assert!(
        said.contains("function `"),
        "`{kind}`: the refusal must name the function, got: {said}"
    );
    assert!(
        said.contains(&format!("at line {}", main_line + line)),
        "`{kind}`: the refusal must name line {}, got: {said}",
        main_line + line
    );
    assert!(
        said.contains(hint),
        "`{kind}`: the refusal must name the rewrite `{hint}`, got: {said}"
    );
}

#[test]
fn an_integer_argument_is_refused_where_an_fd_is_expected() {
    assert_refused(
        "int-arg",
        "fn close_it(f: fd) -> i64 { 0 }",
        "    let n: i64 = 3\n    close_it(n)",
        2,
        "fd_from_int",
    );
}

#[test]
fn an_fd_argument_is_refused_where_an_integer_is_expected() {
    assert_refused(
        "fd-arg",
        "fn takes_int(n: i64) -> i64 { n }",
        "    let f: fd = fd_from_int(3)\n    takes_int(f)",
        2,
        "int_from_fd",
    );
}

#[test]
fn an_integer_is_refused_as_the_return_of_an_fd_function() {
    let dir = case_dir("int-return");
    let entry = write(
        &dir,
        "prog.snd",
        "fn open_it() -> fd {\n    let n: i64 = 3\n    n\n}\nfn main() -> i64 { 0 }\n",
    );
    let said = refuse(&entry);
    assert!(said.contains("at line 3"), "must name the return line: {said}");
    assert!(said.contains("fd_from_int"), "must name the rewrite: {said}");
}

#[test]
fn a_bare_zero_is_not_an_fd() {
    assert_refused("zero-let", "", "    let f: fd = 0", 1, "fd_from_int");
}

#[test]
fn an_fd_is_refused_in_an_integer_let() {
    assert_refused(
        "fd-let",
        "",
        "    let f: fd = fd_from_int(3)\n    let n: i64 = f",
        2,
        "int_from_fd",
    );
}

#[test]
fn an_fd_assigned_to_an_integer_is_refused() {
    assert_refused(
        "fd-assign",
        "",
        "    let f: fd = fd_from_int(3)\n    let mut n: i64 = 0\n    n = f",
        3,
        "int_from_fd",
    );
}

#[test]
fn an_integer_in_an_fd_struct_field_is_refused() {
    assert_refused(
        "field",
        "struct Conn {\n    fd: fd,\n}",
        "    let n: i64 = 3\n    let c = Conn { fd: n }",
        2,
        "fd_from_int",
    );
}

#[test]
fn an_integer_in_an_fd_global_is_refused() {
    let dir = case_dir("global");
    let entry = write(&dir, "prog.snd", "let STDOUT_FD: fd = 1\nfn main() -> i64 { 0 }\n");
    let said = refuse(&entry);
    assert!(said.contains("fd_from_int"), "must name the rewrite: {said}");
}

#[test]
fn arithmetic_on_an_fd_is_refused() {
    assert_refused(
        "arith",
        "",
        "    let f: fd = fd_from_int(3)\n    let g = f + 1",
        2,
        "int_from_fd",
    );
}

#[test]
fn comparing_an_fd_with_an_integer_is_refused() {
    assert_refused(
        "cmp-int",
        "",
        "    let f: fd = fd_from_int(3)\n    let b = f == 3",
        2,
        "fd_is_valid",
    );
}

#[test]
fn ordering_an_fd_is_refused() {
    assert_refused(
        "ordering",
        "",
        "    let f: fd = fd_from_int(3)\n    let g: fd = fd_from_int(4)\n    let b = f < g",
        3,
        "fd_is_valid",
    );
}

#[test]
fn an_integer_cast_of_an_fd_is_refused() {
    assert_refused(
        "cast",
        "",
        "    let f: fd = fd_from_int(3)\n    let n = f as i64",
        2,
        "int_from_fd",
    );
}

#[test]
fn a_raw_syscall_with_an_fd_argument_is_refused() {
    assert_refused(
        "syscall",
        "unsafe",
        "    let f: fd = fd_from_int(3)\n    unsafe { syscall(1, f, 0, 0) }",
        2,
        "int_from_fd",
    );
}

#[test]
fn write_refuses_an_integer_descriptor() {
    assert_refused("write-int", "", "    write(1, \"hi\")", 1, "fd_from_int");
}

#[test]
fn the_fd_bridges_and_comparisons_compile() {
    let dir = case_dir("accepted");
    let src = "fn same(a: fd, b: fd) -> bool { a == b }\n\
               fn valid(f: fd) -> bool { fd_is_valid(f) }\n\
               fn raw(f: fd) -> i64 { int_from_fd(f) }\n\
               fn make(n: i64) -> fd { fd_from_int(n) }\n\
               struct Conn {\n    fd: fd,\n}\n\
               fn main() -> i64 {\n\
                   let f = fd_from_int(3)\n\
                   let g: fd = make(4)\n\
                   let c = Conn { fd: f }\n\
                   let mut h: fd = f\n\
                   h = g\n\
                   if same(f, f) != same(f, g) && valid(h) && c.fd != h {\n\
                       write(fd_from_int(1), \"ok\")\n\
                   }\n\
                   raw(f) + 0\n\
               }\n";
    let entry = write(&dir, "prog.snd", src);
    accept(&entry);
}

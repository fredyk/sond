// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! An array is declared with its element type: `let w: i64[N]`, with its contents in braces,
//! `let w: i64[N] = {a, b, c}`. The untyped `let w[N]` and `let w[N] = [..]` are refused and name
//! the typed form. Every case goes through the real `sondc` binary and RUNS what it built.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("typed-arrays-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

/// Compiles `src` with sondc. Returns the binary when it was accepted, and what sondc printed.
fn build(case: &str, src: &str) -> (Option<PathBuf>, String) {
    let dir = case_dir(case);
    let entry: PathBuf = dir.join("prog.snd");
    std::fs::write(&entry, src).expect("the test source must be writable");
    let bin = entry.with_extension("bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    if out.status.success() {
        (Some(bin), said)
    } else {
        (None, said)
    }
}

fn run(case: &str, src: &str) -> i32 {
    let (bin, said) = build(case, src);
    let bin: &Path = bin
        .as_deref()
        .unwrap_or_else(|| panic!("`{case}` must compile, but sondc refused it:\n{said}"));
    let status = Command::new(bin).status().expect("the program must run");
    let _ = std::fs::remove_file(bin);
    status.code().unwrap_or(-1)
}

fn refuse(case: &str, src: &str) -> String {
    let (bin, said) = build(case, src);
    if let Some(bin) = bin {
        let _ = std::fs::remove_file(&bin);
        panic!("`{case}` must NOT compile, but sondc accepted it");
    }
    said
}

#[test]
fn an_untyped_local_array_is_refused_and_names_the_typed_form() {
    let said = refuse("untyped-local", "fn main() -> i64 { let w[4]\n w[1] }\n");
    assert!(
        said.contains("let w: i64[4]"),
        "the refusal must write the typed form, got: {said}"
    );
}

#[test]
fn an_untyped_mutable_array_is_refused_and_names_the_typed_form() {
    let said = refuse("untyped-mut", "fn main() -> i64 { let mut buf[64]\n buf[1] }\n");
    assert!(
        said.contains("let mut buf: i64[64]"),
        "the refusal must write the typed mutable form, got: {said}"
    );
}

#[test]
fn an_untyped_array_with_a_list_is_refused_and_names_the_braces() {
    let said = refuse("untyped-list", "fn main() -> i64 { let a[4] = [1, 2, 3, 4]\n a[2] }\n");
    assert!(
        said.contains("let a: i64[4] = {"),
        "the refusal must write the typed form with braces, got: {said}"
    );
}

#[test]
fn an_untyped_module_table_is_refused_and_names_the_typed_form() {
    let said = refuse(
        "untyped-module",
        "let T[4] = [1, 2, 3, 4]\nfn main() -> i64 { T[2] }\n",
    );
    assert!(
        said.contains("let T: i64[4] = {"),
        "the refusal must write the typed module table, got: {said}"
    );
}

#[test]
fn a_typed_local_table_holds_its_contents() {
    assert_eq!(
        run(
            "typed-local-table",
            "fn main() -> i64 { let w: i64[4] = {1, 2, 3, 4}\n w[2] }\n"
        ),
        3
    );
}

#[test]
fn a_typed_module_table_is_emitted_with_its_contents() {
    // A module-level table is constant data: the element read is the element written in source.
    assert_eq!(
        run(
            "typed-module-table",
            "let T: i64[4] = {1, 2, 3, 4}\nfn main() -> i64 { T[2] }\n"
        ),
        3
    );
}

#[test]
fn a_typed_module_table_with_brackets_is_refused_not_zeroed() {
    // Brackets are the untyped array literal: under a typed declaration they would be silently
    // dropped, so the table must be refused and told to use braces.
    let said = refuse(
        "typed-module-brackets",
        "let T: i64[4] = [1, 2, 3, 4]\nfn main() -> i64 { T[2] }\n",
    );
    assert!(
        said.contains("= {"),
        "the refusal must say to write braces, got: {said}"
    );
}

#[test]
fn a_typed_table_spans_lines_without_a_comma_before_the_newline() {
    // A table written one row per line, the last element of each row not followed by a comma:
    // the newline ends the statement for the parser, so a brace list must skip it.
    assert_eq!(
        run(
            "typed-local-multiline",
            "fn main() -> i64 {\n    let w: i64[4] = {\n        1, 2,\n        3, 4\n    }\n    w[2]\n}\n"
        ),
        3
    );
}

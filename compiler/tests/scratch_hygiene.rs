// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Test scratch directories have to disappear when the test ends.
//!
//! `env::temp_dir()` is often tmpfs, so what a test leaves there is memory that does not come
//! back. Tests that create a directory per case and delete none pile up silently while the suite
//! stays green.
//!
//! So the rule is not "remember to clean up". It is that a test cannot name a scratch path
//! without getting the cleanup with it, and this guard is what keeps the door shut.
use std::path::{Path, PathBuf};

fn compiler() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every Rust source under the compiler, with the file that implements scratch itself left out.
fn sources() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let mut stack = vec![compiler().join("src"), compiler().join("tests")];
    while let Some(d) = stack.pop() {
        let Ok(e) = std::fs::read_dir(&d) else { continue };
        for x in e.flatten() {
            let p = x.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|s| s == "rs")
                && p.file_name().is_some_and(|n| n != "scratch.rs")
            {
                v.push(p);
            }
        }
    }
    v.sort();
    assert!(v.len() > 10, "the compiler has more sources than this: {}", v.len());
    v
}

/// The lines of `file` that belong to test code: everything in a `tests/` file, and everything
/// after a `mod tests {` in a source file.
fn test_lines(file: &Path, body: &str) -> Vec<(usize, String)> {
    // A file called `tests.rs` IS the test module: it holds no `mod tests` line to look for, and
    // the first version of this guard walked straight past codegen/tests.rs because of it.
    let in_tests_dir = file.components().any(|c| c.as_os_str() == "tests")
        || file.file_name().is_some_and(|n| n == "tests.rs");
    let mut inside = in_tests_dir;
    let mut v = Vec::new();
    for (i, l) in body.lines().enumerate() {
        if l.trim_start().starts_with("mod tests") {
            inside = true;
        }
        if inside {
            v.push((i + 1, l.to_string()));
        }
    }
    v
}

/// Does this line CALL `temp_dir()`?
///
/// Two things that mention it are not calls, and a guard that counts them makes passing depend on
/// not writing them: the guard's own source, which has to hold the pattern it hunts, and a test
/// named after the thing it checks (`..._not_in_the_system_temp_dir`). So: outside string
/// literals, and not the tail of a longer identifier.
fn names_the_system_temp(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            _ if !in_string && bytes[i..].starts_with(b"temp_dir()") => {
                let before = bytes[..i].last().copied().unwrap_or(b' ');
                if !before.is_ascii_alphanumeric() && before != b'_' {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

#[test]
fn the_guard_counts_calls_and_not_the_words_that_name_them() {
    assert!(names_the_system_temp("    let d = std::env::temp_dir().join(x);"));
    assert!(names_the_system_temp("let d = env::temp_dir();"));
    assert!(
        !names_the_system_temp("            if t.contains(\"temp_dir()\") {"),
        "the guard's own source names the pattern it hunts"
    );
    assert!(
        !names_the_system_temp("fn the_new_tree_is_staged_not_in_the_system_temp_dir() {"),
        "a test named after the thing it checks is not a call"
    );
}

#[test]
fn no_test_names_a_scratch_path_without_getting_the_cleanup_with_it() {
    let mut culprits = Vec::new();
    for f in sources() {
        let body = std::fs::read_to_string(&f).unwrap();
        for (n, l) in test_lines(&f, &body) {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            if names_the_system_temp(t) {
                culprits.push(format!("{}:{n}", f.display()));
            }
        }
    }
    assert!(
        culprits.is_empty(),
        "these test lines build a scratch path by hand, so nothing deletes it when the test ends: \
         use sondc::scratch::Scratch, which removes its directory on drop: {culprits:#?}"
    );
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! An installed toolchain finds its standard library beside itself: `<prefix>/bin/sondc` reads
//! `<prefix>/lib/sond`. A package manager installs into a prefix of its own (Homebrew's Cellar,
//! reached through a symlink in `bin/`), and the user's `~/.local/lib/sond` is not that prefix:
//! with only the HOME root, such a compiler cannot see the library it was shipped with.
use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("beside-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A prefix with `bin/sondc` (a copy of the compiler under test) and a one-file library under
/// `lib/sond/any/`, plus an empty HOME and a program outside both that includes the library file.
fn installed(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let prefix = dir.join("prefix");
    std::fs::create_dir_all(prefix.join("bin")).unwrap();
    std::fs::create_dir_all(prefix.join("lib/sond/any")).unwrap();
    let sondc = prefix.join("bin/sondc");
    std::fs::copy(env!("CARGO_BIN_EXE_sondc"), &sondc).unwrap();
    std::fs::write(prefix.join("lib/sond/any/beside_lib.snd"), "fn beside_answer() -> i64 { 42 }\n").unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(
        work.join("main.snd"),
        "include \"any/beside_lib.snd\"\nfn main() -> i64 { beside_answer() }\n",
    )
    .unwrap();
    (sondc, home, work)
}

fn compiles(sondc: &Path, home: &Path, work: &Path) -> bool {
    let out = Command::new(sondc)
        .args(["main.snd", "-o", "main"])
        .current_dir(work)
        .env("HOME", home)
        .output()
        .unwrap();
    if !out.status.success() {
        eprintln!("{}", String::from_utf8_lossy(&out.stderr));
        return false;
    }
    Command::new(work.join("main")).status().unwrap().code() == Some(42)
}

#[test]
fn a_compiler_in_a_prefix_reads_the_library_of_that_prefix() {
    let dir = scratch("prefix");
    let (sondc, home, work) = installed(&dir);
    assert!(compiles(&sondc, &home, &work), "prefix/bin/sondc must read prefix/lib/sond");
}

#[test]
fn a_compiler_reached_through_a_symlink_reads_the_library_of_its_real_prefix() {
    // Homebrew links /opt/homebrew/bin/sondc to the Cellar; the library is in the Cellar.
    let dir = scratch("symlink");
    let (sondc, home, work) = installed(&dir);
    let linked = dir.join("linkbin");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&sondc, linked.join("sondc")).unwrap();
    assert!(compiles(&linked.join("sondc"), &home, &work), "the symlink's target prefix holds the library");
}

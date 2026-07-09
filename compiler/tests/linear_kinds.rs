// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Linear kinds (RFC-0013 step 1): `linear type Name` makes `Name` an owned kind, and a value of
//! it is consumed EXACTLY once on every path. The standard library declares `File` (io.snd) and
//! `Sock` (net.snd), and `close_fd` is the consuming use, so a descriptor bound with `let f: File
//! = fd` that some path never closes, or closes twice, is a compile error. Every case goes through
//! the real `sondc` binary and the real library, as a person meets them.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("linear-kinds-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    // `include` finds the standard library by walking up from the program's directory to a `lib/`.
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    dir
}

fn program(case: &str, body: &str) -> PathBuf {
    let dir = case_dir(case);
    let p = dir.join("main.snd");
    std::fs::write(&p, body).expect("the test source must be writable");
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
    (out.status.success(), said)
}

/// Compiles and runs the program. Asserts it compiles, and returns its exit status code.
fn exit_code(case: &str, body: &str) -> i32 {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(ok, "`{case}` must compile, but sondc refused it:\n{said}");
    let out = Command::new(entry.with_extension("bin"))
        .output()
        .expect("the compiled program must run");
    out.status.code().expect("the program must exit normally")
}

/// Compiles and returns the diagnostic, asserting the program is refused.
fn refused(case: &str, body: &str) -> String {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

#[test]
fn a_linear_kind_is_a_machine_word_at_run_time() {
    // The kind adds an obligation, not a representation: the value travels through a linear
    // parameter and back out of the settle primitive unchanged.
    let body = "\
linear type Ticket

fn close_fd(t: Ticket) -> i64 { t }

fn hand_over(t: Ticket) -> i64 { close_fd(t) }

fn main() -> i64 {
    let t: Ticket = 42
    hand_over(t)
}
";
    assert_eq!(exit_code("word", body), 42);
}

#[test]
fn a_file_from_the_library_closed_once_compiles_and_runs() {
    let body = "\
include \"x86_64/linux/io.snd\"

fn main() -> i64 {
    let fd = open_file_str(\"/dev/null\", O_RDONLY, 0)
    if fd < 0 { return 1 }
    let f: File = fd
    let buf: u8[8]
    let n = read_buf(f, buf, 8)
    close_fd(f)
    n
}
";
    assert_eq!(exit_code("file_ok", body), 0, "/dev/null reads 0 bytes and the file is closed once");
}

#[test]
fn a_library_file_left_open_on_one_path_is_refused() {
    let body = "\
include \"x86_64/linux/io.snd\"

fn read_one(c: bool) -> i64 {
    let fd = open_file_str(\"/dev/null\", O_RDONLY, 0)
    if fd < 0 { return 1 }
    let f: File = fd
    if c {
        close_fd(f)
    }
    0
}

fn main() -> i64 { read_one(true) }
";
    let said = refused("file_leak", body);
    assert!(said.contains("`read_one`"), "names the function:\n{said}");
    assert!(said.contains("`f` is never closed"), "names the variable:\n{said}");
    assert!(said.contains("call `close_fd(f)` on every path"), "says what to write:\n{said}");
    assert!(said.contains("line 6"), "names the line of the binding:\n{said}");
}

#[test]
fn a_library_file_closed_twice_is_a_use_after_close() {
    let body = "\
include \"x86_64/linux/io.snd\"

fn main() -> i64 {
    let fd = open_file_str(\"/dev/null\", O_RDONLY, 0)
    if fd < 0 { return 1 }
    let f: File = fd
    close_fd(f)
    close_fd(f)
    0
}
";
    let said = refused("file_twice", body);
    assert!(
        said.contains("`f` was already consumed at line 7 and is used again at line 8"),
        "names both uses:\n{said}"
    );
    assert!(said.contains("use-after-close"), "names the failure:\n{said}");
}

#[test]
fn a_library_socket_abandoned_by_an_early_return_is_refused() {
    let body = "\
include \"x86_64/linux/io.snd\"
include \"x86_64/linux/net.snd\"

fn main() -> i64 {
    let fd = sock(AF_INET, SOCK_DGRAM, 0)
    if fd < 0 { return 1 }
    let s: Sock = fd
    if set_nonblock(s) < 0 { return 1 }
    close_fd(s)
    0
}
";
    let said = refused("sock_return", body);
    assert!(
        said.contains("the `return` at line 8 abandons `s`"),
        "names the return and the socket:\n{said}"
    );
}

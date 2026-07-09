// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Words the language no longer has, and the one that replaced them.
//!
//! `and`, `or` and `not` are gone: the operators are `&&`, `||` and `!`, and each old word is
//! refused with an error that names its replacement. The interface keyword is `port` (RFC-0014);
//! `iface` is refused with an error that names `port`. `port` is a keyword only where a
//! declaration starts (`port Name {` at the top level), so a variable, a parameter or a field
//! called `port` keeps working. Every case goes through the real `sondc` binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("retired-words-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn compile(case: &str, src: &str) -> (bool, String, PathBuf) {
    let dir = case_dir(case);
    let entry = dir.join("prog.snd");
    std::fs::write(&entry, src).expect("the test source must be writable");
    let bin = dir.join("prog.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    (out.status.success(), said, bin)
}

fn refused(case: &str, src: &str) -> String {
    let (ok, said, _) = compile(case, src);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

fn exit_of(case: &str, src: &str) -> i32 {
    let (ok, said, bin) = compile(case, src);
    assert!(ok, "`{case}` must compile, but sondc said:\n{said}");
    Command::new(&bin).status().expect("the program must run").code().expect("an exit code")
}

#[test]
fn the_word_and_is_refused_and_the_error_says_to_use_double_ampersand() {
    let said = refused(
        "and-word",
        "fn main() -> i64 {\n    let a = true\n    let b = true\n    if a and b { return 1 }\n    0\n}\n",
    );
    assert!(said.contains("`and`") && said.contains("`&&`"), "{said}");
}

#[test]
fn the_word_or_is_refused_and_the_error_says_to_use_double_bar() {
    let said = refused(
        "or-word",
        "fn main() -> i64 {\n    let a = false\n    let b = true\n    if a or b { return 1 }\n    0\n}\n",
    );
    assert!(said.contains("`or`") && said.contains("`||`"), "{said}");
}

#[test]
fn the_word_and_is_refused_in_a_contract_too() {
    let said = refused(
        "and-in-requires",
        "fn f(x: i64) -> i64 requires { x > 0 and x < 10 } { x }\nfn main() -> i64 { f(3) }\n",
    );
    assert!(said.contains("`&&`"), "{said}");
}

#[test]
fn double_ampersand_and_double_bar_still_combine_conditions() {
    let src = "fn main() -> i64 {\n    let a = true\n    let b = false\n    let mut r = 0\n    if a && !b { r = r + 1 }\n    if b || a { r = r + 2 }\n    if a && b { r = r + 4 }\n    r\n}\n";
    assert_eq!(exit_of("amp-bar", src), 3);
}

#[test]
fn and_and_or_are_free_names_now() {
    let src = "fn main() -> i64 {\n    let and = 2\n    let or = 5\n    and * or\n}\n";
    assert_eq!(exit_of("and-or-names", src), 10);
}

const CLAMP_PORT: &str = "port Clamp {\n    fn clamp(x: i64, lo: i64, hi: i64) -> (r: i64)\n        requires { lo <= hi }\n        ensures  { r >= lo; r <= hi }\n}\n\nimpl Clamp for host {\n    fn clamp(x: i64, lo: i64, hi: i64) -> i64 {\n        if x < lo { lo } else { if x > hi { hi } else { x } }\n    }\n}\n\nuse Clamp\n";

#[test]
fn a_port_declares_an_interface_that_an_impl_provides() {
    let src = format!("{CLAMP_PORT}\nfn main() -> i64 {{\n    clamp(300, 0, 255)\n}}\n");
    assert_eq!(exit_of("port-decl", &src), 255);
}

#[test]
fn a_public_port_declares_an_interface_too() {
    let src = "pub port Twice {\n    fn twice(x: i64) -> i64\n}\nimpl Twice for host {\n    fn twice(x: i64) -> i64 { x + x }\n}\nuse Twice\nfn main() -> i64 { twice(21) }\n";
    assert_eq!(exit_of("pub-port-decl", src), 42);
}

#[test]
fn the_word_iface_is_refused_and_the_error_says_to_write_port() {
    let said = refused(
        "iface-word",
        "iface Twice {\n    fn twice(x: i64) -> i64\n}\nimpl Twice for host {\n    fn twice(x: i64) -> i64 { x + x }\n}\nuse Twice\nfn main() -> i64 { twice(21) }\n",
    );
    assert!(said.contains("`iface`") && said.contains("`port Twice {`"), "{said}");
}

#[test]
fn port_stays_a_free_name_for_variables_parameters_fields_and_functions() {
    // A network port is the commonest `port` in a program: it must keep its name.
    let src = format!(
        "{CLAMP_PORT}\nstruct Endpoint {{ host: i64, port: i64 }}\n\
         let port_base = 8000\n\
         fn port(e: Endpoint) -> i64 {{ e.port }}\n\
         fn shift(port: i64) -> i64 {{\n    let port = port - port_base\n    port\n}}\n\
         fn main() -> i64 {{\n    let mut e = Endpoint {{ host: 1, port: 8080 }}\n    e.port = e.port + 2\n    let port = shift(port(e))\n    clamp(port, 0, 255)\n}}\n"
    );
    assert_eq!(exit_of("port-free-name", &src), 82);
}

#[test]
fn a_global_named_port_keeps_working() {
    let src = "let port = 40\nfn main() -> i64 { port + 2 }\n";
    assert_eq!(exit_of("port-global", src), 42);
}

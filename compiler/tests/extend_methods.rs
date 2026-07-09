// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0031 section 4: a file can add methods to a `pub` struct written in another file, and a
//! method of the same name written there replaces the original, unless the struct or the method
//! was closed with `const`. Every case goes through the real `sondc` binary.

use std::path::PathBuf;
use std::process::Command;

fn build(case: &str, files: &[(&str, &str)]) -> (bool, String, PathBuf) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("extend-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    for (name, body) in files {
        std::fs::write(dir.join(name), body).expect("the test source must be writable");
    }
    let bin = dir.join("main.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(dir.join("main.snd"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must run");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    (out.status.success(), said, bin)
}

fn exit_code(case: &str, files: &[(&str, &str)]) -> i32 {
    let (ok, said, bin) = build(case, files);
    assert!(ok, "`{case}` must compile, but sondc said:\n{said}");
    Command::new(&bin).output().expect("the program must run").status.code().expect("normal exit")
}

fn refusal(case: &str, files: &[(&str, &str)]) -> String {
    let (ok, said, _) = build(case, files);
    assert!(!ok, "`{case}` must NOT compile");
    said
}

const SHAPE: &str = "pub struct Shape { id: i64 }\n\
impl Shape {\n    pub fn describe(self: *Shape) -> i64 {\n        self.id\n    }\n}\n\
pub fn describe_it(s: *Shape) -> i64 {\n    s.describe()\n}\n";

#[test]
fn another_file_adds_a_method_to_a_pub_struct() {
    let main = "include \"shape.snd\"\n\
impl Shape {\n    pub fn twice(self: *Shape) -> i64 {\n        self.id * 2\n    }\n}\n\
fn main() -> i64 {\n    let s = Shape { id: 21 }\n    if s.twice() == 42 && s.describe() == 21 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("add", &[("shape.snd", SHAPE), ("main.snd", main)]), 0);
}

#[test]
fn a_method_of_the_same_name_in_another_file_replaces_the_original_for_everyone() {
    // `describe_it` lives in the library and calls `describe`: it reaches the replacement too.
    let main = "include \"shape.snd\"\n\
impl Shape {\n    pub fn describe(self: *Shape) -> i64 {\n        self.id + 1000\n    }\n}\n\
fn main() -> i64 {\n    let s = Shape { id: 5 }\n    if s.describe() == 1005 && describe_it(s) == 1005 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("replace", &[("shape.snd", SHAPE), ("main.snd", main)]), 0);
}

#[test]
fn a_struct_that_is_not_pub_cannot_be_extended_from_another_file() {
    let shape = "struct Hidden { id: i64 }\n";
    let main = "include \"shape.snd\"\n\
impl Hidden {\n    pub fn peek(self: *Hidden) -> i64 {\n        self.id\n    }\n}\n\
fn main() -> i64 {\n    0\n}\n";
    let said = refusal("private", &[("shape.snd", shape), ("main.snd", main)]);
    assert!(said.contains("Hidden") && said.contains("pub") && said.contains("shape.snd"), "names the struct, `pub` and its file:\n{said}");
}

#[test]
fn a_const_struct_is_closed_to_other_files_but_not_to_its_own() {
    let shape = "pub const struct Sealed { id: i64 }\n\
impl Sealed {\n    pub fn own(self: *Sealed) -> i64 {\n        self.id\n    }\n}\n";
    let main = "include \"shape.snd\"\n\
impl Sealed {\n    pub fn more(self: *Sealed) -> i64 {\n        self.id\n    }\n}\n\
fn main() -> i64 {\n    0\n}\n";
    let said = refusal("const_struct", &[("shape.snd", shape), ("main.snd", main)]);
    assert!(said.contains("Sealed") && said.contains("const") && said.contains("more"), "names the struct, const and the method:\n{said}");
    let own = "include \"shape.snd\"\nfn main() -> i64 {\n    let s = Sealed { id: 7 }\n    if s.own() == 7 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("const_struct_own", &[("shape.snd", shape), ("main.snd", own)]), 0);
}

#[test]
fn a_const_method_cannot_be_replaced_from_another_file() {
    let shape = "pub struct Shape { id: i64 }\n\
impl Shape {\n    pub const fn describe(self: *Shape) -> i64 {\n        self.id\n    }\n}\n";
    let main = "include \"shape.snd\"\n\
impl Shape {\n    pub fn describe(self: *Shape) -> i64 {\n        0\n    }\n}\n\
fn main() -> i64 {\n    0\n}\n";
    let said = refusal("const_method", &[("shape.snd", shape), ("main.snd", main)]);
    assert!(said.contains("Shape_describe") && said.contains("const"), "names the method and const:\n{said}");
}

#[test]
fn two_other_files_cannot_both_replace_the_same_method() {
    let a = "include \"shape.snd\"\npub fn from_a() -> i64 {\n    1\n}\n\
impl Shape {\n    pub fn describe(self: *Shape) -> i64 {\n        1\n    }\n}\n";
    let b = "include \"shape.snd\"\npub fn from_b() -> i64 {\n    2\n}\n\
impl Shape {\n    pub fn describe(self: *Shape) -> i64 {\n        2\n    }\n}\n";
    let main = "include \"a.snd\"\ninclude \"b.snd\"\nfn main() -> i64 {\n    0\n}\n";
    let said = refusal("two_replace", &[("shape.snd", SHAPE), ("a.snd", a), ("b.snd", b), ("main.snd", main)]);
    assert!(said.contains("a.snd") && said.contains("b.snd") && said.contains("describe"), "names both files and the method:\n{said}");
}

// A global of one file must not capture a parameter of the same name in a function of another.
fn fill_case(case: &str, global: &str) -> i32 {
    let a = "pub fn fill(h: i64[] where h.len >= 2) {\n    h[0] = 7\n    h[1] = 9\n}\n";
    let b = format!("{global}\npub fn read_h() -> i64 {{\n    h[0]\n}}\n");
    let main = "include \"a.snd\"\ninclude \"b.snd\"\nfn main() -> i64 {\n    let mut buf: i64[4]\n    buf[0] = 1\n    fill(buf)\n    if buf[0] == 7 && buf[1] == 9 && read_h() == 3 { 0 } else { 1 }\n}\n";
    exit_code(case, &[("a.snd", a), ("b.snd", &b), ("main.snd", main)])
}

#[test]
fn a_global_array_named_like_a_view_parameter_in_another_file_does_not_capture_it() {
    assert_eq!(fill_case("global_view", "let mut h: i64[4] = {3, 0, 0, 0}"), 0);
}

#[test]
fn a_global_of_the_entry_named_like_a_view_parameter_in_an_included_file_does_not_capture_it() {
    let a = "pub fn fill(h: i64[] where h.len >= 2) {\n    h[0] = 7\n    h[1] = 9\n}\n";
    let main = "include \"a.snd\"\nlet mut h: i64[4] = {3, 0, 0, 0}\nfn main() -> i64 {\n    let mut buf: i64[4]\n    buf[0] = 1\n    fill(buf)\n    if buf[0] == 7 && buf[1] == 9 && h[0] == 3 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("entry_global_view", &[("a.snd", a), ("main.snd", main)]), 0);
}

#[test]
fn a_global_of_the_entry_named_like_a_scalar_parameter_in_an_included_file_does_not_capture_it() {
    let a = "pub fn bump(k: i64) -> i64 {\n    k + 1\n}\n";
    let main = "include \"a.snd\"\nlet mut k = 7\nfn main() -> i64 {\n    if bump(10) == 11 && k == 7 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("entry_global_scalar", &[("a.snd", a), ("main.snd", main)]), 0);
}

#[test]
fn a_where_clause_on_a_parameter_means_the_parameter_not_a_global_of_the_same_name() {
    // The global `h` has 4 words; the parameter `h` is asked to have 10, and the caller's buffer has 16.
    let a = "pub fn fill(h: i64[] where h.len >= 10) {\n    h[9] = 7\n}\n";
    let main = "include \"a.snd\"\nlet mut h: i64[4] = {3, 0, 0, 0}\nfn main() -> i64 {\n    let mut buf: i64[16]\n    fill(buf)\n    if buf[9] == 7 && h[0] == 3 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("where_global", &[("a.snd", a), ("main.snd", main)]), 0);
}

#[test]
fn a_byte_global_named_like_a_word_view_parameter_does_not_change_the_parameters_width() {
    // The parameter `h` is a view of 64-bit words; the global `h` of the entry is bytes. The write of
    // 300 only survives if `h[9]` in `fill` is a word access.
    let a = "pub fn fill(h: i64[] where h.len >= 10) {\n    h[9] = 300\n}\n";
    let main = "include \"a.snd\"\nlet mut h: u8[32]\nfn main() -> i64 {\n    let mut buf: i64[16]\n    fill(buf)\n    if buf[9] == 300 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("byte_global_word_param", &[("a.snd", a), ("main.snd", main)]), 0);
}

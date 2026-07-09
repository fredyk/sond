// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Nested structs: a field whose type is another struct holds that struct's words inline, so
//! `l.b.x` reads the `x` of the `Point` stored inside `l`, and `l.b = p` copies a whole `Point`.
//! Every case goes through the real `sondc` binary.

use std::path::PathBuf;
use std::process::Command;

fn exit_code(case: &str, body: &str) -> i32 {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("nested-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    let src = dir.join("main.snd");
    std::fs::write(&src, body).expect("the test source must be writable");
    let bin = dir.join("main.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc")).arg(&src).arg("-o").arg(&bin).output().expect("sondc must run");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    assert!(out.status.success(), "`{case}` must compile, but sondc said:\n{said}");
    Command::new(&bin).output().expect("the program must run").status.code().expect("normal exit")
}

fn refusal(case: &str, body: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("nested-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    let src = dir.join("main.snd");
    std::fs::write(&src, body).expect("the test source must be writable");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc")).arg(&src).arg("-o").arg(dir.join("main.bin")).output().expect("sondc must run");
    assert!(!out.status.success(), "`{case}` must NOT compile");
    format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout))
}

const POINTS: &str = "struct Point { x: i64, y: i64 }\nstruct Line { a: Point, b: Point, w: i64 }\n";

#[test]
fn a_nested_field_is_read_through_the_outer_struct() {
    let body = format!(
        "{POINTS}\
fn len2(l: Line) -> i64 {{\n\
    let dx = l.b.x - l.a.x\n\
    let dy = l.b.y - l.a.y\n\
    dx * dx + dy * dy\n}}\n\
fn main() -> i64 {{\n\
    let l = Line {{ a: Point {{ x: 1, y: 2 }}, b: Point {{ x: 4, y: 6 }}, w: 7 }}\n\
    if len2(l) == 25 && l.w == 7 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("read", &body), 0);
}

#[test]
fn a_nested_field_is_written_in_place() {
    let body = format!(
        "{POINTS}\
fn main() -> i64 {{\n\
    let mut l = Line {{ a: Point {{ x: 1, y: 2 }}, b: Point {{ x: 4, y: 6 }}, w: 7 }}\n\
    l.b.y = 9\n\
    l.a.x = l.a.x + 10\n\
    if l.b.y == 9 && l.a.x == 11 && l.a.y == 2 && l.b.x == 4 && l.w == 7 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("write", &body), 0);
}

#[test]
fn a_callee_mutating_a_nested_field_is_seen_by_the_caller() {
    let body = format!(
        "{POINTS}\
fn bump(l: *Line) {{\n    l.b.x = l.b.x + 1\n}}\n\
fn main() -> i64 {{\n\
    let mut l = Line {{ a: Point {{ x: 0, y: 0 }}, b: Point {{ x: 4, y: 6 }}, w: 7 }}\n\
    bump(l)\n\
    if l.b.x == 5 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("callee", &body), 0);
}

#[test]
fn a_whole_nested_struct_is_assigned_by_value() {
    let body = format!(
        "{POINTS}\
fn main() -> i64 {{\n\
    let mut l = Line {{ a: Point {{ x: 1, y: 2 }}, b: Point {{ x: 4, y: 6 }}, w: 7 }}\n\
    let p = Point {{ x: 40, y: 60 }}\n\
    l.b = p\n\
    l.a = Point {{ x: 8, y: 9 }}\n\
    if l.b.x == 40 && l.b.y == 60 && l.a.x == 8 && l.a.y == 9 && l.w == 7 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("assign", &body), 0);
}

#[test]
fn nesting_goes_as_deep_as_the_declarations() {
    let body = "struct A { v: i64 }\nstruct B { a: A, k: i64 }\nstruct C { b: B, z: i64 }\n\
fn main() -> i64 {\n\
    let mut c = C { b: B { a: A { v: 3 }, k: 5 }, z: 7 }\n\
    c.b.a.v = c.b.a.v + c.b.k\n\
    if c.b.a.v == 8 && c.z == 7 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("deep", body), 0);
}

#[test]
fn a_nested_struct_makes_the_outer_one_bigger() {
    // Two Points inline plus one word: a field after them lands past both, not on top of them.
    let body = format!(
        "{POINTS}\
fn main() -> i64 {{\n\
    let l = Line {{ a: Point {{ x: 1, y: 2 }}, b: Point {{ x: 3, y: 4 }}, w: 99 }}\n\
    if l.w == 99 && l.b.y == 4 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("layout", &body), 0);
}

// ── inheritance (RFC-0031 section 3) ────────────────────────────────────────────────────────

const SHAPES: &str = "struct Shape { id: i64 }\n\
impl Shape {\n    fn describe(self: *Shape) -> i64 {\n        self.id\n    }\n}\n\
struct Circle: Shape { r: i64 }\n";

#[test]
fn a_child_reads_and_writes_the_fields_of_its_parent_directly() {
    let body = format!(
        "{SHAPES}\
fn main() -> i64 {{\n\
    let mut c = Circle {{ id: 5, r: 2 }}\n\
    c.id = c.id + 4\n\
    if c.id == 9 && c.r == 2 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("inherit_fields", &body), 0);
}

#[test]
fn a_child_has_the_methods_of_its_parent() {
    let body = format!(
        "{SHAPES}\
fn main() -> i64 {{\n\
    let c = Circle {{ id: 5, r: 2 }}\n\
    if c.describe() == 5 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("inherit_methods", &body), 0);
}

#[test]
fn a_method_of_the_child_wins_for_the_child_and_not_for_the_parent() {
    let body = format!(
        "{SHAPES}\
impl Circle {{\n    fn describe(self: *Circle) -> i64 {{\n        self.id + 100\n    }}\n}}\n\
fn main() -> i64 {{\n\
    let c = Circle {{ id: 5, r: 2 }}\n\
    let s = Shape {{ id: 7 }}\n\
    if c.describe() == 105 && s.describe() == 7 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("inherit_override", &body), 0);
}

#[test]
fn inheritance_chains_pass_fields_and_methods_down_every_level() {
    let body = format!(
        "{SHAPES}\
struct Dot: Circle {{ k: i64 }}\n\
fn main() -> i64 {{\n\
    let d = Dot {{ id: 3, r: 4, k: 5 }}\n\
    if d.id == 3 && d.r == 4 && d.k == 5 && d.describe() == 3 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("inherit_chain", &body), 0);
}

#[test]
fn a_child_is_accepted_where_a_pointer_to_its_parent_is_expected() {
    let body = format!(
        "{SHAPES}\
fn id_of(s: *Shape) -> i64 {{\n    s.id\n}}\n\
fn main() -> i64 {{\n\
    let c = Circle {{ id: 5, r: 2 }}\n\
    if id_of(c) == 5 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("inherit_upcast", &body), 0);
}

// ── several parents ─────────────────────────────────────────────────────────────────────────

const DUCK: &str = "struct Walker { legs: i64 }\n\
impl Walker {\n    fn walk(self: *Walker) -> i64 {\n        self.legs\n    }\n}\n\
struct Swimmer { fins: i64 }\n\
impl Swimmer {\n    fn swim(self: *Swimmer) -> i64 {\n        self.fins * 10\n    }\n}\n\
struct Duck: Walker, Swimmer { name: i64 }\n";

#[test]
fn a_child_inherits_fields_and_methods_from_several_parents() {
    let body = format!(
        "{DUCK}\
fn main() -> i64 {{\n\
    let mut d = Duck {{ legs: 2, fins: 3, name: 7 }}\n\
    d.fins = d.fins + 1\n\
    if d.walk() == 2 && d.swim() == 40 && d.name == 7 && d.legs == 2 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("multi_ok", &body), 0);
}

#[test]
fn the_second_parent_is_reached_at_its_own_address() {
    // `Swimmer` sits after `Walker` inside a `Duck`, so a `Duck` passed as a `*Swimmer` must carry
    // the address of that part, not of the whole value.
    let body = format!(
        "{DUCK}\
fn fins_of(s: *Swimmer) -> i64 {{\n    s.fins\n}}\n\
fn main() -> i64 {{\n\
    let d = Duck {{ legs: 2, fins: 3, name: 7 }}\n\
    if fins_of(d) == 3 {{ 0 }} else {{ 1 }}\n}}\n"
    );
    assert_eq!(exit_code("multi_upcast", &body), 0);
}

#[test]
fn two_parents_with_the_same_method_are_a_compile_error() {
    let said = refusal(
        "multi_conflict",
        "struct A { x: i64 }\nimpl A {\n    fn go(self: *A) -> i64 {\n        1\n    }\n}\n\
struct B { y: i64 }\nimpl B {\n    fn go(self: *B) -> i64 {\n        2\n    }\n}\n\
struct C: A, B { z: i64 }\n\
fn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("`C`") && said.contains("`go`") && said.contains("`A`") && said.contains("`B`"), "names the child, the method and both parents:\n{said}");
}

#[test]
fn the_child_settles_a_conflict_by_defining_the_method() {
    let body = "struct A { x: i64 }\nimpl A {\n    fn go(self: *A) -> i64 {\n        1\n    }\n}\n\
struct B { y: i64 }\nimpl B {\n    fn go(self: *B) -> i64 {\n        2\n    }\n}\n\
struct C: A, B { z: i64 }\n\
impl C {\n    fn go(self: *C) -> i64 {\n        3\n    }\n}\n\
fn main() -> i64 {\n    let c = C { x: 1, y: 2, z: 3 }\n    if c.go() == 3 { 0 } else { 1 }\n}\n";
    assert_eq!(exit_code("multi_settled", body), 0);
}

#[test]
fn a_field_name_used_by_two_ancestors_is_a_compile_error() {
    let said = refusal(
        "multi_field",
        "struct A { x: i64 }\nstruct B { x: i64 }\nstruct C: A, B { z: i64 }\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("`x`") && said.contains("`C`"), "names the field and the child:\n{said}");
}

#[test]
fn reaching_one_ancestor_through_two_parents_is_a_compile_error() {
    let said = refusal(
        "multi_diamond",
        "struct Base { id: i64 }\nstruct L: Base { l: i64 }\nstruct R: Base { r: i64 }\nstruct D: L, R { d: i64 }\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("`D`") && said.contains("`Base`"), "names the child and the repeated ancestor:\n{said}");
}

#[test]
fn a_field_named_like_its_own_type_is_a_field_and_not_a_parent() {
    let code = exit_code(
        "field_named_like_type",
        "struct Conn { fd: fd }\nfn main() -> i64 {\n    let f = fd_from_int(3)\n    let c = Conn { fd: f }\n    int_from_fd(c.fd)\n}\n",
    );
    assert_eq!(code, 3);
}

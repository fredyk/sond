// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The left side of `=`: every shape the parser accepts there either compiles and stores where it
//! says, or is refused with a coded diagnostic that names the function and the line. None of them
//! reaches a back end it would crash. Each case goes through the real `sondc`, for x86-64 and for
//! AArch64 (the AArch64 build writes assembly, so it is checked to compile, not run).

use std::path::PathBuf;
use std::process::{Command, Output};

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("assign-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    dir
}

fn sondc(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sondc"))
        .args(args)
        .current_dir(dir)
        .env_remove("SONDC_AARCH64_CC")
        .output()
        .expect("sondc must run")
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout))
}

/// The same program as a library for AArch64: its `main` becomes an exported function.
fn as_library(src: &str) -> String {
    src.replace("fn main() -> i64", "pub fn entry() -> i64")
}

/// Compiles `src` for x86-64, runs it and returns its exit status; the AArch64 build must compile.
fn exit_of(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    std::fs::write(dir.join("main.snd"), src).unwrap();
    let out = sondc(&dir, &["main.snd", "-o", "main.bin"]);
    assert!(out.status.success(), "`{case}` must compile for x86-64:\n{}", said(&out));
    std::fs::write(dir.join("lib_a64.snd"), as_library(src)).unwrap();
    let a64 = sondc(&dir, &["lib_a64.snd", "--shared", "--target", "aarch64", "-o", "a64"]);
    assert!(a64.status.success(), "`{case}` must compile for aarch64:\n{}", said(&a64));
    Command::new(dir.join("main.bin")).status().expect("the program must run").code().expect("an exit code")
}

/// Compiles `src` for x86-64, runs it and returns its exit status. The AArch64 back end does not
/// yet receive a struct a call returns by value, which is how several returned values travel: it
/// must refuse the program with E3110, naming the function, and never crash.
fn exit_of_returning_several_values(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    std::fs::write(dir.join("main.snd"), src).unwrap();
    let out = sondc(&dir, &["main.snd", "-o", "main.bin"]);
    assert!(out.status.success(), "`{case}` must compile for x86-64:\n{}", said(&out));
    std::fs::write(dir.join("lib_a64.snd"), as_library(src)).unwrap();
    let a64 = sondc(&dir, &["lib_a64.snd", "--shared", "--target", "aarch64", "-o", "a64"]);
    let text = said(&a64);
    if !a64.status.success() {
        assert!(
            text.contains("[E3110]") && text.contains("function `entry`") && !text.contains("internal compiler error"),
            "`{case}` on aarch64: a refusal naming the function, not a crash:\n{text}"
        );
    }
    Command::new(dir.join("main.bin")).status().expect("the program must run").code().expect("an exit code")
}

/// Compiles `src` for both targets; both must refuse it with `code`, naming the function and the
/// line, and neither may report a crash of the compiler.
fn refused(case: &str, src: &str, code: &str, function: &str, line: u32) -> String {
    let dir = case_dir(case);
    std::fs::write(dir.join("main.snd"), src).unwrap();
    std::fs::write(dir.join("lib_a64.snd"), as_library(src)).unwrap();
    let x86 = sondc(&dir, &["main.snd", "-o", "main.bin"]);
    let a64 = sondc(&dir, &["lib_a64.snd", "--shared", "--target", "aarch64", "-o", "a64"]);
    let mut first = String::new();
    for (target, out, name) in [("x86-64", &x86, function.to_string()), ("aarch64", &a64, function.replace("main", "entry"))] {
        let text = said(out);
        assert!(!out.status.success(), "`{case}` must be refused for {target}, but it compiled:\n{text}");
        assert!(!text.contains("internal compiler error"), "`{case}` crashed the compiler for {target}:\n{text}");
        assert!(text.contains(&format!("[{code}]")), "`{case}` must be refused with {code} for {target}:\n{text}");
        assert!(text.contains(&format!("function `{name}`")), "`{case}` must name `{name}` for {target}:\n{text}");
        assert!(text.contains(&format!("line {line}")), "`{case}` must name line {line} for {target}:\n{text}");
        if first.is_empty() {
            first = text;
        }
    }
    first
}

const POINT: &str = "struct Point { x: i64, y: i64 }\n";

// ── places that compile and store where they say ────────────────────────────────────────────

#[test]
fn several_values_are_assigned_to_places_that_already_exist() {
    let src = "fn divmod(a: i64, b: i64) -> (i64, i64) {\n    return a / b, a % b\n}\n\
fn main() -> i64 {\n    let mut q = 17\n    let mut r = 5\n    q, r = divmod(q, r)\n    q * 10 + r\n}\n";
    assert_eq!(exit_of_returning_several_values("multi", src), 32);
}

#[test]
fn an_underscore_skips_a_value_in_an_assignment() {
    let src = "fn divmod(a: i64, b: i64) -> (i64, i64) {\n    return a / b, a % b\n}\n\
fn main() -> i64 {\n    let mut q = 0\n    q, _ = divmod(17, 5)\n    q\n}\n";
    assert_eq!(exit_of_returning_several_values("multi-skip", src), 3);
}

#[test]
fn several_values_are_assigned_to_fields() {
    let src = format!(
        "{POINT}fn divmod(a: i64, b: i64) -> (i64, i64) {{\n    return a / b, a % b\n}}\n\
fn main() -> i64 {{\n    let mut p = Point {{ x: 0, y: 0 }}\n    p.x, p.y = divmod(17, 5)\n    p.x * 10 + p.y\n}}\n"
    );
    assert_eq!(exit_of_returning_several_values("multi-fields", &src), 32);
}

#[test]
fn fields_of_locals_pointers_and_nested_structs_are_stored_into() {
    let src = "struct In { v: i64 }\nstruct Out { a: In, b: i64 }\n\
fn set(o: *Out) {\n    o.a.v = 6\n    o.b = o.b + 1\n}\n\
fn main() -> i64 {\n    let mut o = Out { a: In { v: 1 }, b: 2 }\n    set(o)\n    o.a.v * 10 + o.b\n}\n";
    assert_eq!(exit_of("fields", src), 63);
}

#[test]
fn a_store_through_a_pointer_after_an_if_on_the_same_line_is_written_inside_unsafe() {
    // Machine-written code puts a guard, the store and the result on one line.
    let src = "unsafe\n\
fn set_x(out: *i64, cap: i64, v: i64) -> i64 { if cap < 16 { return 1 } unsafe { *(out + 1) = v } 0 }\n\
fn main() -> i64 {\n    let buf: i64[4]\n    unsafe { let p: *i64 = ptr_of(buf) }\n    let r = set_x(p, 20, 42)\n    buf[1] + r\n}\n";
    assert_eq!(exit_of("oneline-unsafe", src), 42);
    // The guard inside the block, the store right after its `}` on the same line.
    let src = "unsafe\n\
fn set_x(out: *i64, cap: i64, v: i64) -> i64 { unsafe { if cap < 16 { return 1 } *(out + 1) = v } 0 }\n\
fn main() -> i64 {\n    let buf: i64[4]\n    unsafe { let p: *i64 = ptr_of(buf) }\n    let r = set_x(p, 20, 42)\n    buf[1] + r\n}\n";
    assert_eq!(exit_of("oneline-in-unsafe", src), 42);
}

#[test]
fn a_whole_struct_assigned_to_a_struct_value_is_copied() {
    // `p = q` copies, as `let p: Point = q` does: a later write to `q` leaves `p` alone.
    let src = format!(
        "{POINT}fn main() -> i64 {{\n    let mut p = Point {{ x: 1, y: 2 }}\n    let mut q = Point {{ x: 5, y: 6 }}\n    p = q\n    q.x = 9\n    p.x * 10 + p.y\n}}\n"
    );
    assert_eq!(exit_of("whole-local", &src), 56);
}

#[test]
fn a_whole_struct_assigned_to_a_global_is_copied_into_the_global() {
    let src = format!(
        "{POINT}let mut G: Point\nfn main() -> i64 {{\n    let p = Point {{ x: 1, y: 2 }}\n    G = p\n    G.x * 10 + G.y\n}}\n"
    );
    assert_eq!(exit_of("whole-global", &src), 12);
}

#[test]
fn a_struct_literal_assigned_to_a_struct_value_fills_it() {
    let src = format!("{POINT}fn main() -> i64 {{\n    let mut p = Point {{ x: 1, y: 2 }}\n    p = Point {{ x: 4, y: 5 }}\n    p.x * 10 + p.y\n}}\n");
    assert_eq!(exit_of("whole-literal", &src), 45);
}

#[test]
fn a_pointer_parameter_assigned_a_struct_moves_the_pointer() {
    let src = format!(
        "{POINT}fn put(p: *Point, q: *Point) -> i64 {{\n    p = q\n    p.x\n}}\n\
fn main() -> i64 {{\n    let mut a = Point {{ x: 1, y: 2 }}\n    let mut b = Point {{ x: 7, y: 8 }}\n    put(a, b) * 10 + a.x\n}}\n"
    );
    assert_eq!(exit_of("pointer-param", &src), 71);
}

#[test]
fn the_generated_one_line_setter_stores_through_its_pointer_inside_unsafe() {
    // Machine-written: a guard, a store through a cast address and the result, on one line. The
    // `if` ends at its `}`, so the `*` after it reads the pointer.
    let src = "unsafe\n\
fn set_x(out: i64, cap: i64, v: i64) -> i64 { unsafe { if cap < 16 { return 1 } *((out + 8) as *i64) = v } 0 }\n\
fn main() -> i64 {\n    set_x(0, 8, 42)\n}\n";
    // The guard answers before the store: the run checks the shape compiles and the `if` is a
    // statement of its own (the store through a real buffer is the test above).
    assert_eq!(exit_of("generated-setter", src), 1);
}

#[test]
fn the_generated_one_line_setter_outside_an_unsafe_block_is_refused_by_the_unsafe_rule() {
    let src = "unsafe\n\
fn set_x(out: i64, cap: i64, v: i64) -> i64 { if cap < 16 { return 1 } *((out + 8) as *i64) = v 0 }\n\
fn main() -> i64 {\n    0\n}\n";
    refused("generated-setter-no-block", src, "E2515", "set_x", 2);
}

// ── shapes that hold no storage: E3101 ──────────────────────────────────────────────────────

#[test]
fn a_literal_a_call_or_an_operator_on_the_left_of_eq_is_refused_with_its_line() {
    let cases: [(&str, &str); 8] = [
        ("literal", "    1 = 2"),
        ("string", "    \"x\" = \"y\""),
        ("call", "    f(1) = 3"),
        ("binary", "    a + 1 = 2"),
        ("negation", "    -a = 2"),
        ("cast", "    a as i64 = 0"),
        ("if", "    if a > 0 { a } else { b } = 0"),
        ("list", "    [a, b] = [0, 0]"),
    ];
    for (case, line) in cases {
        let src = format!(
            "fn f(a: i64) -> i64 {{ a }}\nfn main() -> i64 {{\n    let mut a = 1\n    let mut b = 2\n{line}\n    a + b\n}}\n"
        );
        refused(&format!("place-{case}"), &src, "E3101", "main", 5);
    }
}

// ── fields the struct layout cannot reach: E3102 ────────────────────────────────────────────

#[test]
fn a_field_of_a_number_is_refused() {
    let src = "fn main() -> i64 {\n    let mut n = 3\n    n.x = 1\n    n\n}\n";
    refused("field-of-int", src, "E3102", "main", 3);
}

#[test]
fn a_field_the_struct_does_not_have_is_refused() {
    let src = format!("{POINT}fn main() -> i64 {{\n    let mut p = Point {{ x: 1, y: 2 }}\n    p.z = 1\n    p.x\n}}\n");
    let text = refused("unknown-field", &src, "E3102", "main", 4);
    assert!(text.contains("no field `z`"), "{text}");
}

#[test]
fn an_inherited_field_is_a_field_of_the_child() {
    let src = "struct Shape { id: i64 }\nstruct Circle: Shape { r: i64 }\n\
fn main() -> i64 {\n    let mut c = Circle { id: 1, r: 2 }\n    c.id = 5\n    c.id * 10 + c.r\n}\n";
    assert_eq!(exit_of("inherited", src), 52);
}

#[test]
fn a_field_of_an_array_element_is_stored_in_that_element() {
    let src = format!("{POINT}fn main() -> i64 {{\n    let a: Point[2]\n    a[1].x = 7\n    a[1].x + a[0].x + a[1].y\n}}\n");
    assert_eq!(exit_of("array-elem-field", &src), 7);
}

#[test]
fn indexing_a_struct_pointer_in_a_normal_file_is_refused_and_the_slice_is_named() {
    let src = format!("{POINT}fn clear(ps: *Point, i: i64) {{\n    ps[i].x = 0\n}}\nfn main() -> i64 {{\n    0\n}}\n");
    let text = refused("ptr-elem-field", &src, "E2501", "clear", 3);
    assert!(text.contains("Point[]"), "the refusal must name the slice that replaces the pointer:\n{text}");
}

#[test]
fn a_field_of_an_element_through_a_struct_pointer_is_stored_in_an_unsafe_file() {
    let src = format!(
        "unsafe\n{POINT}fn clear(ps: *Point, i: i64) {{\n    unsafe {{ ps[i].x = 0 }}\n}}\nfn main() -> i64 {{\n    let a: Point[3]\n    a[1].x = 5\n    a[2].x = 6\n    clear(a, 1)\n    a[1].x + a[2].x\n}}\n"
    );
    assert_eq!(exit_of("ptr-elem-field-unsafe", &src), 6);
}

#[test]
fn a_field_is_stored_through_the_pointer_a_method_returns() {
    let src = format!(
        "{POINT}impl Point {{\n    fn me(self: *Point) -> *Point {{\n        self\n    }}\n}}\n\
fn main() -> i64 {{\n    let mut p = Point {{ x: 1, y: 2 }}\n    p.me().x = 4\n    let r = p.me()\n    r.y = 5\n    p.x * 10 + p.y\n}}\n"
    );
    assert_eq!(exit_of("method-result-field", &src), 45);
}

#[test]
fn a_field_is_stored_through_the_pointer_a_function_returns() {
    let src = format!(
        "{POINT}fn same(p: *Point) -> *Point {{\n    p\n}}\n\
fn main() -> i64 {{\n    let mut p = Point {{ x: 1, y: 2 }}\n    same(p).x = 3\n    p.x\n}}\n"
    );
    assert_eq!(exit_of("call-result-field", &src), 3);
}

// ── a function is not a variable: E3103 ─────────────────────────────────────────────────────

#[test]
fn assigning_to_a_function_name_is_refused() {
    let src = "fn f() -> i64 { 1 }\nfn main() -> i64 {\n    f = 3\n    0\n}\n";
    refused("fn-name", src, "E3103", "main", 3);
}

#[test]
fn a_local_named_like_a_function_is_a_variable() {
    let src = "fn f() -> i64 { 1 }\nfn main() -> i64 {\n    let mut f = 0\n    f = 3\n    f\n}\n";
    assert_eq!(exit_of("fn-name-shadowed", src), 3);
}

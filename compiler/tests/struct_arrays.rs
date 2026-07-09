// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Arrays of structs: element `i` of an array of `S` starts `i` times the size of `S` bytes after element 0,
//! so `a[i].x` reads and writes the field `x` of that element in place, for a fixed array on the
//! stack, a module-level array, a slice `S[]` (also over memory from the heap) and, in a file
//! declared `unsafe`, a pointer `*S`. A normal file indexes no `*S`: it has no length to check.
//!
//! Every program goes through the real `sondc`. It runs on x86-64 and, where an AArch64 C compiler
//! and qemu are configured (`SONDC_AARCH64_CC`, `SONDC_AARCH64_RUN`), on AArch64 as well, with the
//! same answer. `SOND_REQUIRE_AARCH64=1` makes a missing AArch64 tool a failure.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("struct-arrays-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn sondc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sondc")).args(args).current_dir(dir).output().expect("sondc must run")
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout))
}

fn heap_prelude() -> String {
    format!("include \"{}/../lib/x86_64/linux/heap.snd\"\n", env!("CARGO_MANIFEST_DIR"))
}

/// The AArch64 tool named by `var`, or None when it is not configured (a failure under
/// `SOND_REQUIRE_AARCH64=1`).
fn aarch64_tool(var: &str) -> Option<String> {
    let v = std::env::var(var).ok().filter(|v| !v.is_empty());
    if v.is_none() && std::env::var("SOND_REQUIRE_AARCH64").is_ok_and(|r| r == "1") {
        panic!("{var} is not set and SOND_REQUIRE_AARCH64=1");
    }
    v
}

/// Compiles `src` for x86-64, runs it and returns its exit status.
fn x86_exit(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    std::fs::write(dir.join("main.snd"), src).unwrap();
    let out = sondc(&dir, &["main.snd", "-o", "main.bin"]);
    assert!(out.status.success(), "`{case}` must compile for x86-64:\n{}", said(&out));
    let run = Command::new(dir.join("main.bin")).output().expect("the program must run");
    run.status.code().unwrap_or_else(|| panic!("`{case}` must exit normally on x86-64: {:?}", run.status))
}

/// Builds `src` for AArch64 with its `main` as the exported `entry`, links it with a C `main` that
/// prints what `entry` returns, runs it under qemu and returns that value. None when the AArch64
/// tools are not configured.
fn aarch64_value(case: &str, src: &str) -> Option<i64> {
    let cc = aarch64_tool("SONDC_AARCH64_CC")?;
    let qemu = aarch64_tool("SONDC_AARCH64_RUN")?;
    let dir = case_dir(&format!("{case}-a64"));
    std::fs::write(dir.join("lib.snd"), src.replace("fn main() -> i64", "pub fn entry() -> i64")).unwrap();
    let out = sondc(&dir, &["lib.snd", "--object", "--target", "aarch64", "-o", "arm.o"]);
    assert!(out.status.success(), "`{case}` must compile for aarch64:\n{}", said(&out));
    std::fs::write(dir.join("m.c"), "#include <stdio.h>\nlong entry(void);\nint main(void){printf(\"%ld\\n\",entry());return 0;}\n")
        .unwrap();
    let link = Command::new(&cc).current_dir(&dir).args(["-static", "m.c", "arm.o", "-o", "t"]).output().unwrap();
    assert!(link.status.success(), "linking `{case}` for aarch64:\n{}", said(&link));
    let run = Command::new(&qemu).arg(dir.join("t")).output().unwrap();
    assert!(run.status.success(), "`{case}` crashed on aarch64: {:?}\n{}", run.status, said(&run));
    Some(String::from_utf8(run.stdout).unwrap().trim().parse().expect("entry prints one integer"))
}

/// `src` gives `want` on x86-64 and, where it can run, on AArch64.
fn gives(case: &str, src: &str, want: i64) {
    assert_eq!(i64::from(x86_exit(case, src)), want, "`{case}` on x86-64");
    if let Some(got) = aarch64_value(case, src) {
        assert_eq!(got, want, "`{case}` on aarch64");
    }
}

/// `src` must be refused by `sondc`, with a diagnostic that is not a crash; returns what it said.
fn refused(case: &str, src: &str) -> String {
    let dir = case_dir(case);
    std::fs::write(dir.join("main.snd"), src).unwrap();
    let out = sondc(&dir, &["main.snd", "-o", "main.bin"]);
    let text = said(&out);
    assert!(!out.status.success(), "`{case}` must be refused, but it compiled:\n{text}");
    assert!(!text.contains("internal compiler error") && !text.contains("panicked"), "`{case}` crashed:\n{text}");
    text
}

const POINT: &str = "struct Point { x: i64, y: i64 }\n";

#[test]
fn a_field_of_a_stack_array_element_is_read_and_written_in_place() {
    let src = format!(
        "{POINT}fn main() -> i64 {{\n    let a: Point[3]\n    a[0].x = 1\n    a[1].x = 7\n    a[1].y = 9\n    a[2].y = 20\n\
    if a[2].x != 0 || a[0].y != 0 {{\n        return 1\n    }}\n    a[0].x + a[1].x * 2 + a[1].y + a[2].y\n}}\n"
    );
    gives("stack", &src, 44);
}

#[test]
fn a_loop_fills_every_element_and_sums_them_back() {
    let src = "struct Pair { k: i64, v: i64 }\nfn main() -> i64 {\n    let a: Pair[8]\n    for i in 0..a.len {\n        a[i].k = i\n        a[i].v = i * 3\n    }\n\
    let mut s = 0\n    for i in 0..8 {\n        s = s + a[i].k + a[i].v\n    }\n    s\n}\n";
    gives("loop", src, 112);
}

#[test]
fn fields_of_every_width_keep_their_own_values_side_by_side() {
    let src = "struct Mixed { a: i8, b: i16, c: i32, d: i64, e: f64, f: bool }\nfn main() -> i64 {\n    let m: Mixed[3]\n\
    m[1].a = -5\n    m[1].b = -300\n    m[1].c = 70000\n    m[1].d = 5000000000\n    m[1].e = 2.5\n    m[1].f = true\n    m[0].d = 1\n    m[2].a = 3\n\
    let mut r = 0\n    if m[1].a == -5 {\n        r = r + 1\n    }\n    if m[1].b == -300 {\n        r = r + 2\n    }\n    if m[1].c == 70000 {\n        r = r + 4\n    }\n\
    if m[1].d == 5000000000 {\n        r = r + 8\n    }\n    if m[1].e == 2.5 {\n        r = r + 16\n    }\n    if m[1].f {\n        r = r + 32\n    }\n\
    if m[0].d == 1 && m[0].a == 0 && m[0].f == false && m[2].a == 3 && m[2].d == 0 {\n        r = r + 64\n    }\n    r\n}\n";
    gives("mixed", src, 127);
}

#[test]
fn a_struct_nested_in_an_element_is_reached_through_it() {
    let src = format!(
        "{POINT}struct Seg {{ a: Point, b: Point, w: i64 }}\nfn main() -> i64 {{\n    let s: Seg[2]\n    s[1].b.y = 9\n    s[1].a.x = 4\n    s[0].w = 3\n    s[1].w = 5\n\
    s[1].b = Point {{ x: 2, y: s[1].b.y + 1 }}\n    if s[0].b.y != 0 || s[0].a.x != 0 {{\n        return 1\n    }}\n\
    s[0].w + s[1].w + s[1].a.x + s[1].b.x + s[1].b.y\n}}\n"
    );
    gives("nested", &src, 24);
}

#[test]
fn a_slice_field_of_an_element_is_indexed_through_it() {
    let src = "struct Bag { n: i64, items: i64[] }\nfn main() -> i64 {\n    let buf: i64[4]\n    let bags: Bag[2]\n    bags[1].items = buf[0:4]\n    bags[1].n = 4\n\
    let mut j = 0\n    for j < bags[1].items.len {\n        bags[1].items[j] = j * 2\n        j = j + 1\n    }\n\
    let mut r = 0\n    if bags[1].items.len > 3 {\n        r = bags[1].items[3]\n    }\n    r + buf[2] + bags[1].n + bags[0].n\n}\n";
    gives("slice-field", src, 14);
}

#[test]
fn a_slice_of_structs_is_read_and_written_by_the_function_it_is_passed_to() {
    let src = format!(
        "{POINT}fn total(ps: Point[]) -> i64 {{\n    let mut s = 0\n    for i in 0..ps.len {{\n        s = s + ps[i].x * ps[i].y\n    }}\n    s\n}}\n\
fn scale(ps: Point[], k: i64) {{\n    for i in 0..ps.len {{\n        ps[i].x = ps[i].x * k\n    }}\n}}\n\
fn count(ps: Point[]) -> i64 {{\n    ps.len\n}}\n\
fn main() -> i64 {{\n    let a: Point[3]\n    a[0].x = 1\n    a[0].y = 2\n    a[1].x = 3\n    a[1].y = 4\n    a[2].x = 5\n    a[2].y = 6\n\
    scale(a[0:3], 2)\n    total(a) + count(a[1:3])\n}}\n"
    );
    gives("slice", &src, 90);
}

#[test]
fn a_module_level_array_of_structs_keeps_its_elements() {
    let src = format!(
        "{POINT}let mut PTS: Point[4]\nfn put(i: i64, v: i64) requires {{ i >= 0 && i < 4 }} {{\n    PTS[i].x = v\n    PTS[i].y = v * 2\n}}\n\
fn main() -> i64 {{\n    put(1, 5)\n    put(3, 7)\n    PTS[1].x + PTS[1].y + PTS[3].y + PTS[0].x + PTS[2].y\n}}\n"
    );
    gives("global", &src, 29);
}

#[test]
fn an_element_is_passed_by_pointer_and_copied_by_value() {
    let src = format!(
        "{POINT}fn bump(p: *Point) {{\n    p.x = p.x + 1\n}}\nfn get(p: Point) -> i64 {{\n    p.x * 10 + p.y\n}}\n\
fn main() -> i64 {{\n    let a: Point[3]\n    a[2].y = 4\n    bump(a[2])\n    bump(a[2])\n    bump(a[0])\n    let e: *Point = a[1]\n    e.y = 6\n\
    let mut t = a[2]\n    t.x = 100\n    get(a[2]) + a[1].y + a[0].x + t.x\n}}\n"
    );
    gives("by-pointer", &src, 131);
}

#[test]
fn a_whole_element_is_assigned_from_a_struct_and_from_a_literal() {
    let src = format!(
        "{POINT}fn main() -> i64 {{\n    let a: Point[3]\n    let mut p = Point {{ x: 3, y: 4 }}\n    a[1] = p\n    a[2] = Point {{ x: 5, y: 6 }}\n\
    p.x = 9\n    a[1].x * 30 + a[1].y + a[2].x * 20 + a[2].y + a[0].x + p.x\n}}\n"
    );
    gives("whole-element", &src, 209);
}

/// The shape a fixed table of records takes in real code: the caller owns the storage, a struct
/// keeps a slice of it, and every function indexes that slice field within its length.
const TABLE: &str = "struct Slot { used: i64, key: i64, expires: i64 }\nstruct Table { slots: Slot[], count: i64 }\n\
fn table_init(t: *Table, slots: Slot[]) {\n    t.slots = slots\n    t.count = 0\n    let mut i = 0\n    while i < slots.len {\n        slots[i].used = 0\n        i = i + 1\n    }\n}\n\
fn table_put(t: *Table, key: i64, now: i64) -> i64 {\n    let mut i = 0\n    while i < t.slots.len {\n        if t.slots[i].used == 0 {\n\
            t.slots[i].used = 1\n            t.slots[i].key = key\n            t.slots[i].expires = now + 10\n            t.count = t.count + 1\n            return i\n        }\n        i = i + 1\n    }\n    -2\n}\n\
fn table_expire(t: *Table, now: i64) -> i64 {\n    let mut dropped = 0\n    let mut i = 0\n    while i < t.slots.len {\n        if t.slots[i].used == 1 && t.slots[i].expires <= now {\n\
            t.slots[i].used = 0\n            t.count = t.count - 1\n            dropped = dropped + 1\n        }\n        i = i + 1\n    }\n    dropped\n}\n\
fn table_run(tb: *Table) -> i64 {\n    let a = table_put(tb, 7, 100)\n    let b = table_put(tb, 8, 105)\n    let dropped = table_expire(tb, 112)\n    let c = table_put(tb, 9, 120)\n\
    if tb.slots.len > 2 {\n        if tb.slots[0].key != 9 || tb.slots[1].key != 8 || tb.slots[2].used != 0 {\n            return 1\n        }\n    }\n    a + b * 2 + c * 4 + dropped * 8 + tb.count * 16\n}\n";

#[test]
fn a_table_reached_through_a_slice_field_is_indexed_in_place() {
    let src = format!(
        "{TABLE}fn main() -> i64 {{\n    let store: Slot[4]\n    store[2].used = 9\n    let tb: Table\n    table_init(tb, store)\n    table_run(tb)\n}}\n"
    );
    gives("table-stack", &src, 42);
}

#[test]
fn a_table_on_the_heap_is_indexed_through_its_slice() {
    let src = format!(
        "{}{TABLE}fn main() -> i64 {{\n    let store: Slot[] = heap_alloc(4 * 24)\n    let tb: Table\n    table_init(tb, store)\n    table_run(tb) + store.len * 100\n}}\n",
        heap_prelude()
    );
    assert_eq!(x86_exit("table-heap", &src), 442 % 256);
}

#[test]
fn indexing_a_struct_pointer_field_in_a_normal_file_is_refused_and_the_slice_is_named() {
    let text = refused(
        "ptr-field-index",
        "struct Slot { used: i64 }\nstruct Table { slots: *Slot }\nfn first(t: Table) -> i64 {\n    t.slots[0].used\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(text.contains("[E2501]") && text.contains("Slot[]"), "the refusal must name the slice:\n{text}");
}

#[test]
fn a_struct_pointer_is_indexed_by_element_in_an_unsafe_file() {
    let src = format!(
        "unsafe\n{POINT}fn fill(ps: *Point, n: i64) {{\n    let mut i = 0\n    while i < n {{\n        unsafe {{ ps[i].x = i + 1 }}\n        unsafe {{ ps[i].y = 10 }}\n        i = i + 1\n    }}\n}}\n\
fn main() -> i64 {{\n    let a: Point[3]\n    fill(a, 3)\n    a[0].x + a[1].x * 10 + a[2].x * 30 + a[2].y\n}}\n"
    );
    gives("ptr-index-unsafe", &src, 121);
}

#[test]
fn a_slice_of_structs_from_the_heap_counts_elements() {
    let src = format!(
        "{}{POINT}fn main() -> i64 {{\n    let ps: Point[] = heap_alloc(64)\n    for i in 0..ps.len {{\n        ps[i].x = i + 1\n        ps[i].y = 10\n    }}\n\
    let mut r = 0\n    if ps.len > 3 {{\n        r = ps[3].y + ps[0].x + ps[1].x\n    }}\n    ps.len + r\n}}\n",
        heap_prelude()
    );
    assert_eq!(x86_exit("heap-slice", &src), 17);
}

#[test]
fn a_constant_index_past_a_stack_array_of_structs_is_refused() {
    let text = refused(
        "oob-const",
        &format!("{POINT}fn main() -> i64 {{\n    let a: Point[2]\n    a[2].x = 1\n    a[0].x\n}}\n"),
    );
    assert!(text.contains("bounds"), "{text}");
}

#[test]
fn an_unproven_index_into_a_stack_array_of_structs_is_refused() {
    let text = refused(
        "oob-var",
        &format!("{POINT}fn get(i: i64) -> i64 {{\n    let a: Point[2]\n    a[i].y\n}}\nfn main() -> i64 {{\n    get(0)\n}}\n"),
    );
    assert!(text.contains("cannot prove") && text.contains("`a`"), "{text}");
}

#[test]
fn an_unproven_index_into_a_slice_of_structs_is_refused() {
    let text = refused(
        "oob-slice",
        &format!("{POINT}fn get(ps: Point[], i: i64) -> i64 {{\n    ps[i].x\n}}\nfn main() -> i64 {{\n    let a: Point[2]\n    get(a, 1)\n}}\n"),
    );
    assert!(text.contains("cannot prove") && text.contains("`ps`"), "{text}");
}

#[test]
fn an_unproven_index_into_a_slice_field_of_an_element_is_refused() {
    let text = refused(
        "oob-elem-slice-field",
        "struct Bag { items: i64[] }\nfn main() -> i64 {\n    let buf: i64[4]\n    let bags: Bag[2]\n    bags[0].items = buf[0:4]\n    bags[0].items[5] = 1\n    0\n}\n",
    );
    assert!(text.contains("cannot prove"), "{text}");
}

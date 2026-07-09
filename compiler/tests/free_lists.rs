// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0026 section 10, points 1 and 5: the memory behind
//! `let p: *T` with no value is given back with an explicit `free(p)`, and the compiler holds that
//! pointer to the rules of a linear owner (RFC-0013): freed exactly once or handed on (returned,
//! stored, sent, given to a function that keeps it) on every path. `free` puts the block in a list per
//! size class of the calling thread's arena, and `heap_alloc` takes from that list, zeroed, before it
//! advances the bump pointer. Every case goes through the real `sondc` binary and the real library.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("free-lists-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn heap() -> String {
    format!("include \"{}/../lib/x86_64/linux/heap.snd\"\n", env!("CARGO_MANIFEST_DIR"))
}

fn sondc(entry: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(entry.with_extension("bin"))
        .output()
        .expect("sondc must be runnable");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    (out.status.success(), said)
}

fn source(case: &str, body: &str) -> PathBuf {
    let p = case_dir(case).join("prog.snd");
    // `unsafe` is the file's first word, before the include.
    let text = match body.strip_prefix("unsafe\n") {
        Some(rest) => format!("unsafe\n{}{rest}", heap()),
        None => format!("{}{body}", heap()),
    };
    std::fs::write(&p, text).expect("the test source must be writable");
    p
}

/// Compiles and runs the program, returning its exit status.
fn exit_of(case: &str, body: &str) -> i32 {
    let entry = source(case, body);
    let (ok, said) = sondc(&entry);
    assert!(ok, "`{case}` must compile, but sondc said:\n{said}");
    Command::new(entry.with_extension("bin"))
        .status()
        .expect("the program must run")
        .code()
        .expect("the program must exit normally")
}

fn refused(case: &str, body: &str) -> String {
    let entry = source(case, body);
    let (ok, said) = sondc(&entry);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

const SHAPES: &str = "struct Point { x: i64, y: i64 }\nstruct Point3 { x: i64, y: i64, z: i64 }\nstruct Holder { p: *Point }\n";

#[test]
fn a_freed_block_is_handed_out_again_for_the_same_size_and_comes_back_zeroed() {
    let body = format!(
        "{SHAPES}fn make() -> *Point {{\n    let p: *Point\n    p.x = 5\n    p\n}}\n\
         fn main() -> i64 {{\n    let a: *Point = make()\n    a.y = 9\n    let used = heap_used()\n    free(a)\n\
         \x20   let b: *Point = make()\n    if heap_used() != used {{ return 1 }}\n    if b.y != 0 {{ return 2 }}\n    b.x\n}}\n"
    );
    assert_eq!(exit_of("reuse", &body), 5);
}

#[test]
fn a_freed_block_waits_for_its_own_size_class() {
    let body = format!(
        "{SHAPES}fn point() -> *Point {{\n    let p: *Point\n    p\n}}\n\
         fn point3() -> *Point3 {{\n    let p: *Point3\n    p\n}}\n\
         fn main() -> i64 {{\n    let a: *Point = point()\n    let used = heap_used()\n    free(a)\n\
         \x20   let c: *Point3 = point3()\n    if heap_used() != used + 32 {{ return 1 }}\n\
         \x20   let d: *Point = point()\n    if heap_used() != used + 32 {{ return 2 }}\n    7\n}}\n"
    );
    assert_eq!(exit_of("classes", &body), 7);
}

#[test]
fn freed_on_one_path_and_stored_on_the_other_compiles_and_runs() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder, c: bool) {{\n    let p: *Point\n    p.x = 4\n    if c {{\n        h.p = p\n    }} else {{\n        free(p)\n    }}\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h, false)\n    keep(h, true)\n    h.p.x\n}}\n"
    );
    assert_eq!(exit_of("free-or-store", &body), 4);
}

#[test]
fn a_pointer_handed_to_a_function_that_keeps_it_is_not_a_leak() {
    let body = format!(
        "{SHAPES}fn adopt(h: *Holder, p: *Point) {{\n    h.p = p\n}}\n\
         fn fill(h: *Holder) {{\n    let p: *Point\n    p.x = 3\n    adopt(h, p)\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    fill(h)\n    h.p.x\n}}\n"
    );
    assert_eq!(exit_of("adopt", &body), 3);
}

#[test]
fn a_pointer_neither_freed_nor_handed_on_along_one_path_is_a_leak() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder, c: bool) {{\n    let p: *Point\n    if c {{\n        h.p = p\n    }}\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h, true)\n    0\n}}\n"
    );
    let said = refused("leak", &body);
    assert!(said.contains("E2511") && said.contains("`p`") && said.contains("free(p)") && said.contains("`keep`"), "{said}");
}

#[test]
fn a_return_that_abandons_the_pointer_is_a_leak() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder, c: bool) -> i64 {{\n    let p: *Point\n    if c {{\n        return 1\n    }}\n    h.p = p\n    0\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h, false)\n}}\n"
    );
    let said = refused("leak-return", &body);
    assert!(said.contains("E2511") && said.contains("`p`"), "{said}");
}

#[test]
fn freeing_twice_is_refused() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder, c: bool) {{\n    let p: *Point\n    if c {{\n        h.p = p\n        return\n    }}\n    free(p)\n    free(p)\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h, true)\n    0\n}}\n"
    );
    let said = refused("double-free", &body);
    assert!(said.contains("E2512") && said.contains("`p`"), "{said}");
}

#[test]
fn freeing_what_was_handed_on_is_refused() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder) {{\n    let p: *Point\n    h.p = p\n    free(p)\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h)\n    0\n}}\n"
    );
    let said = refused("free-after-move", &body);
    assert!(said.contains("E2512") && said.contains("`p`"), "{said}");
}

#[test]
fn using_a_freed_pointer_is_refused() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder, c: bool) -> i64 {{\n    let p: *Point\n    if c {{\n        h.p = p\n        return 0\n    }}\n    free(p)\n    p.x\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h, true)\n}}\n"
    );
    let said = refused("use-after-free", &body);
    assert!(said.contains("E2513") && said.contains("`p`"), "{said}");
}

#[test]
fn a_pointer_freed_inside_a_loop_it_was_declared_outside_of_is_refused() {
    let body = format!(
        "{SHAPES}fn keep(h: *Holder, n: i64) {{\n    let p: *Point\n    if n == 0 {{\n        h.p = p\n        return\n    }}\n    for i in 0..n {{\n        free(p)\n    }}\n}}\n\
         fn main() -> i64 {{\n    let h: *Holder = heap_alloc(8) as *Holder\n    keep(h, 0)\n    0\n}}\n"
    );
    let said = refused("free-in-loop", &body);
    assert!(said.contains("E2512") && said.contains("`p`"), "{said}");
}

#[test]
fn pointers_from_heap_alloc_and_parameters_are_outside_the_rule_and_may_be_freed() {
    let body = format!(
        "{SHAPES}fn drop_it(p: *Point) {{\n    p.x = 0\n    free(p)\n}}\n\
         fn main() -> i64 {{\n    let a: *Point = heap_alloc(16) as *Point\n    let b: *Point = heap_alloc(16) as *Point\n    a.x = 6\n    drop_it(b)\n    a.x\n}}\n"
    );
    assert_eq!(exit_of("outside-the-rule", &body), 6);
}

#[test]
fn a_spawned_thread_frees_into_its_own_arena_and_gets_the_block_back() {
    // 17 words: 136 bytes, size class 8, whose list head lies well past the first words of the
    // thread's control block.
    let fields: Vec<String> = (0..17).map(|i| format!("f{i}: i64")).collect();
    let body = format!(
        "struct Big {{ {} }}\n\
         fn worker(k: i64) -> i64 {{\n    let a: *Big = heap_alloc(136) as *Big\n    a.f16 = k\n    let used = heap_used()\n    free(a)\n\
         \x20   let b: *Big = heap_alloc(136) as *Big\n    let mut ok = 0\n    if heap_used() == used && b.f16 == 0 {{ ok = 1 }}\n    free(b)\n    ok\n}}\n\
         fn main() -> i64 {{\n    let r ~~ s = par worker(5) ~~ worker(6)\n    r + s\n}}\n",
        fields.join(", ")
    );
    assert_eq!(exit_of("thread-arena", &body), 2);
}

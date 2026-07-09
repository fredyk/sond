// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0001 §4.16: `a ++ b` on values known only at run time. The joined slice is new memory from
//! the current arena: the innermost open `arena` block, or the thread's heap outside every arena.
//! Memory from an arena does not outlive it, so a join made inside one stays inside it.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("concat-{}-{}", std::process::id(), case));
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
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    (out.status.success(), said, bin)
}

fn exit_of(case: &str, src: &str) -> i32 {
    let (ok, said, bin) = compile(case, src);
    assert!(ok, "`{case}` must compile, but sondc said:\n{said}");
    run(&bin)
}

fn run(bin: &Path) -> i32 {
    Command::new(bin)
        .status()
        .expect("the program must run")
        .code()
        .expect("the program must exit with a code")
}

fn refused(case: &str, src: &str) -> String {
    let (ok, said, _) = compile(case, src);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it");
    said
}

#[test]
fn two_slices_of_words_are_joined_on_the_heap() {
    let src = "include \"x86_64/linux/heap.snd\"\n\
fn join(a: i64[], b: i64[]) -> i64[] {\n    a ++ b\n}\n\
fn main() -> i64 {\n    let a: i64[3] = {1, 2, 3}\n    let b: i64[2] = {30, 6}\n    let c = join(a[0:3], b[0:2])\n    if c.len == 5 { return c[0] + c[3] + c[4] + 5 }\n    1\n}\n";
    assert_eq!(exit_of("words-heap", src), 42);
}

#[test]
fn two_texts_are_joined_byte_by_byte() {
    let src = "include \"x86_64/linux/heap.snd\"\n\
fn main() -> i64 {\n    let a: u8[2] = {104, 105}\n    let b: u8[1] = {33}\n    let x: u8[] = a[0:2]\n    let y: u8[] = b[0:1]\n    let t = x ++ y\n    if t.len == 3 { return t[0] - 62 + t[1] - 105 + t[2] - 33 }\n    1\n}\n";
    assert_eq!(exit_of("text-heap", src), 42);
}

#[test]
fn a_chain_of_joins_reads_left_to_right() {
    let src = "include \"x86_64/linux/heap.snd\"\n\
fn main() -> i64 {\n    let a: u8[1] = {4}\n    let b: u8[1] = {2}\n    let x: u8[] = a[0:1]\n    let y: u8[] = b[0:1]\n    let t = x ++ y ++ x\n    if t.len == 3 { return t[0] * 10 + t[1] + t[2] - 4 }\n    1\n}\n";
    assert_eq!(exit_of("chain", src), 42);
}

#[test]
fn inside_an_arena_the_join_takes_the_arena_memory() {
    // No heap is included: the memory comes from the open arena.
    let src = "fn main() -> i64 {\n    let a: i64[2] = {40, 1}\n    let b: i64[1] = {1}\n    let x: i64[] = a[0:2]\n    let y: i64[] = b[0:1]\n    let mut r = 0\n    arena m {\n        let t = x ++ y\n        if t.len == 3 { r = t[0] + t[1] + t[2] }\n    }\n    r\n}\n";
    assert_eq!(exit_of("arena", src), 42);
}

#[test]
fn a_join_made_in_an_arena_does_not_leave_it() {
    let said = refused(
        "arena-escape",
        "fn main() -> i64 {\n    let a: i64[1] = {1}\n    let x: i64[] = a[0:1]\n    let mut keep: i64[] = x\n    arena m {\n        keep = x ++ x\n    }\n    keep.len\n}\n",
    );
    assert!(
        said.contains("`keep`") && said.contains("arena `m`"),
        "the join is memory of arena `m`, so `keep` outside it cannot hold it: {said}"
    );
}

#[test]
fn outside_every_arena_the_join_needs_the_heap() {
    let said = refused(
        "no-heap",
        "fn main() -> i64 {\n    let a: i64[1] = {1}\n    let x: i64[] = a[0:1]\n    let t = x ++ x\n    t.len\n}\n",
    );
    assert!(
        said.contains("x86_64/linux/heap.snd") && said.contains("arena"),
        "the refusal names the two places the memory can come from: {said}"
    );
}

#[test]
fn slices_of_different_element_types_are_not_joined() {
    let said = refused(
        "mixed",
        "include \"x86_64/linux/heap.snd\"\nfn main() -> i64 {\n    let a: i64[1] = {1}\n    let b: u8[1] = {1}\n    let x: i64[] = a[0:1]\n    let y: u8[] = b[0:1]\n    let t = x ++ y\n    t.len\n}\n",
    );
    assert!(said.contains("`++`") && said.contains("u8"), "{said}");
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0026: `*p` and `*p = v` read and write through a pointer, in a file declared `unsafe`.
//!
//! The width of every access is the width of the pointee. Every case goes through the real
//! `sondc` binary, and the programs that run are executed and judged by their exit status.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("unsafe-files-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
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
    let _ = std::fs::remove_file(&out_bin);
    (out.status.success(), said)
}

fn refuse(entry: &Path) -> String {
    let (ok, said) = run_sondc(entry);
    assert!(!ok, "`{}` must NOT compile, but sondc accepted it:\n{said}", entry.display());
    said
}

fn accept(entry: &Path) {
    let (ok, said) = run_sondc(entry);
    assert!(ok, "`{}` must compile, but sondc refused it:\n{said}", entry.display());
}


fn refused_alone(case: &str, src: &str) -> String {
    let dir = case_dir(case);
    refuse(&write(&dir, "prog.snd", src))
}

/// Compiles `src`, runs it and returns its exit status.
fn exit_of(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    assert!(
        out.status.success(),
        "`{case}` must compile, but sondc said:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    Command::new(&bin).status().expect("the program must run").code().expect("an exit code")
}

#[test]
fn a_byte_pointer_stores_and_loads_through_the_star() {
    let src = "unsafe\nfn main() -> i64 {\n    let buf: u8[16]\n    unsafe { let p: *u8 = ptr_of(buf) }\n    unsafe { *p = 7 }\n    unsafe { let q: *u8 = p + 1 }\n    unsafe { *q = 35 }\n    unsafe { *p + *q }\n}\n";
    assert_eq!(exit_of("bytes", src), 42);
}

#[test]
fn the_width_of_a_store_is_the_width_of_the_pointee() {
    // A 32-bit store through `*u32` writes 4 bytes, little endian: the first byte is 0x04.
    let src = "unsafe\nfn main() -> i64 {\n    let buf: u8[16]\n    unsafe { let w: *u32 = ptr_of(buf) }\n    unsafe { *w = 0x01020304 }\n    unsafe { let b: *u8 = ptr_of(buf) }\n    unsafe { *b * 10 + *(b + 3) }\n}\n";
    assert_eq!(exit_of("width", src), 41);
}

#[test]
fn a_signed_pointee_sign_extends_on_load() {
    let src = "unsafe\nfn main() -> i64 {\n    let buf: u8[16]\n    unsafe { let p: *i8 = ptr_of(buf) }\n    unsafe { *p = -1 }\n    unsafe { *p + 43 }\n}\n";
    assert_eq!(exit_of("signed", src), 42);
}

#[test]
fn a_literal_that_does_not_fit_the_pointee_is_refused() {
    let said = refused_alone(
        "literal",
        "unsafe\nfn main() -> i64 {\n    let buf: u8[16]\n    unsafe { let p: *u8 = ptr_of(buf) }\n    unsafe { *p = 300 }\n    0\n}\n",
    );
    assert!(said.contains("E2506"), "{said}");
}

#[test]
fn a_dereference_in_a_normal_file_is_refused_and_says_where_it_may_be_used() {
    let said = refused_alone(
        "normal",
        "fn main(p: *Point) -> i64 {\n    p.x = 1\n    *p\n}\nstruct Point { x: i64 }\n",
    );
    assert!(said.contains("E2501"), "{said}");
}

#[test]
fn a_pointer_to_a_number_is_not_a_type_in_a_normal_file() {
    let said = refused_alone("scalar-type", "fn f(p: *i64) -> i64 {\n    0\n}\nfn main() -> i64 {\n    0\n}\n");
    assert!(said.contains("i64[]"), "{said}");
}

#[test]
fn peek_and_poke_no_longer_exist_even_in_an_unsafe_file() {
    let said = refused_alone(
        "peek-gone",
        "unsafe\nfn main() -> i64 {\n    let buf: u8[16]\n    unsafe { let p: *u8 = ptr_of(buf) }\n    peek8(p)\n}\n",
    );
    assert!(said.contains("E2505") && said.contains("*p"), "{said}");
}

#[test]
fn an_unsafe_file_may_address_memory_by_an_integer_cast() {
    let src = "unsafe\nfn main() -> i64 {\n    let w: i64[2]\n    let a: i64 = 0\n    unsafe { *((w + a) as *i64) = 40 }\n    unsafe { *((w + 8) as *i64) = 2 }\n    unsafe { *(w as *i64) + *((w + 8) as *i64) }\n}\n";
    assert_eq!(exit_of("int-cast", src), 42);
}

#[test]
fn a_constant_register_address_written_with_ptr_from_int_reaches_pic16_as_a_literal() {
    let dir = case_dir("pic16-const-addr");
    let entry = write(
        &dir,
        "prog.snd",
        "unsafe\nfn main() {\n    unsafe { *(ptr_from_int(0x85) as *u8) = 0x3E }\n    unsafe { let v = *(ptr_from_int(0x05) as *u8) }\n}\n",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg("--pic16")
        .arg(&entry)
        .arg("-o")
        .arg(entry.with_extension("hex"))
        .output()
        .expect("sondc must be runnable");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    // The assembler may be absent; what matters is that code generation got past the address.
    assert!(!said.contains("literal register address"), "{said}");
}

#[test]
fn the_word_not_is_gone_and_the_error_says_to_use_a_bang() {
    let said = refused_alone(
        "not-word",
        "fn main() -> i64 {\n    let ready = true\n    if not ready { return 1 }\n    0\n}\n",
    );
    assert!(said.contains('!'), "{said}");
}

#[test]
fn a_bang_negates() {
    let src = "fn main() -> i64 {\n    let ready = false\n    if !ready { return 7 }\n    0\n}\n";
    assert_eq!(exit_of("bang", src), 7);
}

fn heap_prelude() -> String {
    format!("include \"{}/../lib/x86_64/linux/heap.snd\"\n", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn a_pointer_declared_without_a_value_that_escapes_holds_zeroed_heap_memory() {
    let src = format!(
        "{}struct Point {{ x: i64, y: i64 }}\nfn make() -> *Point {{\n    let p: *Point\n    p.x = 5\n    p\n}}\nfn main() -> i64 {{\n    let q = make()\n    q.x * 10 + q.y\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("uninit-ptr-escapes", &src), 50);
}

#[test]
fn a_pointer_declared_without_a_value_that_never_leaves_the_frame_is_refused() {
    let src = format!(
        "{}struct Point {{ x: i64, y: i64 }}\nfn main() -> i64 {{\n    let p: *Point\n    p.x = 5\n    p.x\n}}\n",
        heap_prelude()
    );
    let said = refused_alone("uninit-ptr-local", &src);
    assert!(said.contains("E2509") && said.contains("let p: Point") && said.contains("ignore this error"), "{said}");
}

#[test]
fn a_syscall_takes_a_buffer_a_pointer_and_a_slice_without_an_integer_bridge() {
    let src = format!(
        "unsafe\n{}struct Point {{ x: i64, y: i64 }}\nfn emit(msg: u8[], n: i64) -> i64 {{\n    unsafe {{ syscall(1, 1, msg, n) }}\n}}\nfn relay(buf: u8[]) -> i64 {{\n    unsafe {{ syscall(1, 1, buf, 3) }}\n}}\nfn main() -> i64 {{\n    let a: u8[8]\n    a[0] = 104\n    a[1] = 105\n    a[2] = 10\n    let local: u8[8]\n    local[0] = 111\n    local[1] = 107\n    local[2] = 10\n    let s = local[0:3]\n    let first = emit(a, 3) + relay(local[0:3]) - 3\n    unsafe {{ let second = syscall(1, 1, local, 3) }}\n    unsafe {{ let third = syscall(1, 1, s, 3) }}\n    first + second + third\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("syscall-takes-buffers", &src), 9);
}

#[test]
fn a_scalar_pointer_declared_without_a_value_points_at_one_zeroed_element() {
    let src = format!(
        "unsafe\n{}fn make() -> *i64 {{\n    unsafe {{ let p: *i64 }}\n    p\n}}\nfn main() -> i64 {{\n    unsafe {{ let q: *i64 = make() }}\n    unsafe {{ *q + 3 }}\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("uninit-scalar-ptr", &src), 3);
}

#[test]
fn a_view_too_big_for_the_frame_moves_to_the_heap_without_losing_its_length() {
    let src = format!(
        "{}fn main() -> i64 {{\n    let big: u8[16777216]\n    big[0] = 7\n    big[16777215] = 5\n    big[0] + big[16777215]\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("big-local", &src), 12);
}

#[test]
fn a_syscall_given_a_range_of_a_buffer_hands_over_the_address_of_that_range() {
    // Writes bytes 2..5 of "ABCDEFGH" into a pipe and reads them back: the first byte read is
    // 'C' (67) only if the address was the range's, not the buffer's.
    let src = format!(
        "unsafe\n{}fn main() -> i64 {{\n    let a: u8[8]\n    for i in 0..8 {{ a[i] = 65 + i }}\n    let fds: i32[2]\n    unsafe {{ syscall(22, fds) }}\n    let r = fds[0]\n    let w = fds[1]\n    unsafe {{ syscall(1, w, a[2:5], 3) }}\n    let c: u8[8]\n    unsafe {{ syscall(0, r, c, 3) }}\n    c[0]\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("syscall-range", &src), 67);
}

#[test]
fn a_slice_of_words_taken_from_the_heap_counts_words_and_not_bytes() {
    let src = format!(
        "{}fn main() -> i64 {{\n    let w: i64[] = heap_alloc(64)\n    if w.len > 7 {{ w[7] = 5 }}\n    let mut r = 0\n    if w.len > 7 {{ r = w[7] }}\n    w.len * 10 + r\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("heap-words", &src), 85);
}

// RFC-0026 section 9 and section 10, point 3: the rule covers parameters. A `*T` parameter is kept only
// when the function writes through it, stores it, returns it, sends it, or hands it to a callee that
// does; a parameter that is only read is taken by value.

#[test]
fn a_pointer_parameter_that_is_only_read_is_refused_and_asks_for_the_value() {
    let src = "struct Point { x: i64, y: i64 }\nfn sum(p: *Point) -> i64 {\n    p.x + p.y\n}\nfn main() -> i64 {\n    let a: Point\n    a.x = 3\n    a.y = 4\n    sum(a)\n}\n";
    let said = refused_alone("ptr-param-read-only", src);
    assert!(said.contains("E2510") && said.contains("p: Point") && said.contains("`sum`"), "{said}");
}

#[test]
fn a_pointer_parameter_written_through_is_accepted() {
    let src = "struct Point { x: i64, y: i64 }\nfn bump(p: *Point) {\n    p.x = p.x + 1\n}\nfn main() -> i64 {\n    let a: Point\n    a.x = 3\n    bump(a)\n    a.x\n}\n";
    assert_eq!(exit_of("ptr-param-written", src), 4);
}

#[test]
fn a_pointer_parameter_handed_to_a_callee_that_writes_it_is_accepted() {
    let src = "struct Point { x: i64, y: i64 }\nfn bump(p: *Point) {\n    p.x = p.x + 1\n}\nfn twice(p: *Point) {\n    bump(p)\n    bump(p)\n}\nfn main() -> i64 {\n    let a: Point\n    a.x = 3\n    twice(a)\n    a.x\n}\n";
    assert_eq!(exit_of("ptr-param-passed-on", src), 5);
}

#[test]
fn a_pointer_parameter_handed_only_to_a_reader_is_still_refused() {
    let src = "struct Point { x: i64, y: i64 }\nfn read(p: Point) -> i64 {\n    p.x\n}\nfn relay(p: *Point) -> i64 {\n    read(p)\n}\nfn main() -> i64 {\n    let a: Point\n    a.x = 3\n    relay(a)\n}\n";
    let said = refused_alone("ptr-param-relay-reader", src);
    assert!(said.contains("E2510") && said.contains("`relay`"), "{said}");
}

#[test]
fn a_pointer_parameter_that_is_returned_is_accepted() {
    let src = format!(
        "{}struct Point {{ x: i64, y: i64 }}\nfn same(p: *Point) -> *Point {{\n    p\n}}\nfn main() -> i64 {{\n    let a: *Point = heap_alloc(16) as *Point\n    a.x = 6\n    let b = same(a)\n    b.x\n}}\n",
        heap_prelude()
    );
    assert_eq!(exit_of("ptr-param-returned", &src), 6);
}

#[test]
fn the_implicit_self_of_a_method_is_not_asked_to_become_a_value() {
    let src = "struct Point { x: i64, y: i64 }\nimpl Point {\n    fn sum(self) -> i64 {\n        self.x + self.y\n    }\n}\nfn main() -> i64 {\n    let a: Point\n    a.x = 3\n    a.y = 4\n    a.sum()\n}\n";
    assert_eq!(exit_of("ptr-param-self", src), 7);
}

#[test]
fn a_read_only_pointer_parameter_of_a_struct_with_pointer_methods_has_no_value_form_to_ask_for() {
    let src = "struct Shape { id: i64 }\nimpl Shape {\n    fn bump(self: *Shape) {\n        self.id = self.id + 1\n    }\n}\nfn show(s: *Shape) -> i64 {\n    s.id\n}\nfn main() -> i64 {\n    let a: *Shape = heap_alloc(8) as *Shape\n    a.id = 5\n    show(a)\n}\n";
    let src = format!("{}{src}", heap_prelude());
    assert_eq!(exit_of("ptr-param-pointer-kind", &src), 5);
}

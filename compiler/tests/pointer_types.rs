// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! A pointer is its own type: no integer in either direction, and the old prefix `[T]` slices are
//! gone. Every case goes through the real `sondc` binary, so the parser position and the
//! semantic pass are checked as a person meets them.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("ptr-types-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
    p
}

/// Runs `sondc` on `entry` and returns whether it succeeded together with everything it printed.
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
    assert!(
        !ok,
        "`{}` must NOT compile, but sondc accepted it:\n{said}",
        entry.display()
    );
    said
}

fn accept(entry: &Path) {
    let (ok, said) = run_sondc(entry);
    assert!(
        ok,
        "`{}` must compile, but sondc refused it:\n{said}",
        entry.display()
    );
}

/// The `(file, line, column)` of `sondc: parse error in {file}:{line}:{col}: {message}`.
fn parse_error_location(msg: &str) -> Option<(String, u32, u32)> {
    let tail = msg.strip_prefix("sondc: parse error in ")?;
    let sep = tail.find(": ")?;
    let loc = &tail[..sep];
    let parts: Vec<&str> = loc.rsplitn(3, ':').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[2].to_string(),
        parts[1].parse().ok()?,
        parts[0].parse().ok()?,
    ))
}

/// The four old prefix-array spellings are compile errors that name the postfix rewrite.
fn assert_prefix_is_rejected(kind: &str, ty: &str) {
    let dir = case_dir(kind);
    let src = format!("fn f(p: {ty}) -> i64 {{ 0 }}");
    let entry = write(&dir, "prog.snd", &src);
    let col = src.find('[').unwrap() + 1; // 1-based column of the `[`

    let said = refuse(&entry);
    let (file, line, column) = parse_error_location(&said)
        .unwrap_or_else(|| panic!("`{ty}` must be a positioned parse error, got: {said}"));
    assert!(
        file.ends_with("/prog.snd"),
        "`{ty}` must be blamed on the file it was written in, got: {file}"
    );
    assert_eq!(line, 1, "`{ty}` sits on line 1, got: {said}");
    assert_eq!(column as usize, col, "`{ty}` must name the column of `[`, got: {said}");
    assert!(
        said.contains("u8[]"),
        "`{ty}` must name the postfix rewrite `u8[]`, got: {said}"
    );
}

#[test]
fn a_prefix_u8_array_is_not_a_type_any_more() {
    assert_prefix_is_rejected("prefix-u8", "[u8]");
}

#[test]
fn a_prefix_i64_array_is_not_a_type_any_more() {
    assert_prefix_is_rejected("prefix-i64", "[i64]");
}

#[test]
fn a_bare_prefix_slice_is_not_a_type_any_more() {
    assert_prefix_is_rejected("prefix-empty", "[]");
}

#[test]
fn a_prefix_slice_with_an_element_is_not_a_type_any_more() {
    assert_prefix_is_rejected("prefix-slice", "[]u8");
}

#[test]
fn the_postfix_slice_and_the_pointer_still_compile() {
    let dir = case_dir("postfix");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         fn takes_view(p: u8[]) -> i64 { 0 }\n\
         fn takes_ptr(p: *P) -> i64 { p.x = 1  0 }\n\
         fn main() -> i64 { 0 }\n",
    );
    accept(&entry);
}

/// A pointer to bytes or to a number is written `T[]`: a design decision. `*T` is kept for a
/// struct only, so every primitive pointee is refused, and the message names the slice to write.
#[test]
fn a_pointer_to_a_primitive_is_refused_and_says_to_write_a_slice() {
    for ty in ["u8", "i8", "u16", "i16", "u32", "i32", "u64", "i64", "f32", "f64"] {
        let dir = case_dir(&format!("prim-ptr-{ty}"));
        let entry = write(
            &dir,
            "prog.snd",
            &format!("fn f(p: *{ty}) -> i64 {{ 0 }}\nfn main() -> i64 {{ 0 }}\n"),
        );
        let said = refuse(&entry);
        assert!(
            said.contains(&format!("{ty}[]")),
            "`*{ty}` must be refused and name `{ty}[]`, got: {said}"
        );
    }
}

/// `ptr_from_int` yields a slice when the destination is `T[]`, and a slice needs its length, so
/// the bridge takes `(addr, len)` there. Without the length the slice has none to carry.
#[test]
fn ptr_from_int_with_a_length_fills_a_slice() {
    let dir = case_dir("ptr-from-int-slice");
    let entry = write(
        &dir,
        "prog.snd",
        "unsafe\nfn view(addr: i64, n: i64) -> u8[] { unsafe { ptr_from_int(addr, n) } }\n\
         fn main() -> i64 { 0 }\n",
    );
    accept(&entry);
}

#[test]
fn ptr_from_int_into_a_slice_without_a_length_is_refused() {
    let dir = case_dir("ptr-from-int-slice-no-len");
    let entry = write(
        &dir,
        "prog.snd",
        "unsafe\nfn view(addr: i64) -> u8[] { unsafe { ptr_from_int(addr) } }\n\
         fn main() -> i64 { 0 }\n",
    );
    refuse(&entry);
}

/// The `set(16)` case: an integer where a `*P` belongs.
#[test]
fn an_integer_argument_where_a_pointer_belongs_is_refused() {
    let dir = case_dir("arg");
    let src = "struct P { x: i64 }\n\
               fn set(p: *P) { p.x = 1 }\n\
               fn main() -> i64 { set(16) 0 }\n";
    let entry = write(&dir, "prog.snd", src);
    let said = refuse(&entry);
    assert!(
        said.contains("function `set`"),
        "the refusal must name the function, got: {said}"
    );
    assert!(
        said.contains("line 3"),
        "the refusal must name the call line, got: {said}"
    );
    assert!(
        said.contains("ptr_from_int(16)"),
        "the refusal must name the way out, got: {said}"
    );
    assert!(
        said.contains("`*P`"),
        "the refusal must name the parameter's type, got: {said}"
    );
}

#[test]
fn an_integer_return_where_a_pointer_belongs_is_refused() {
    let dir = case_dir("return");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         fn make() -> *P { 5 }\n\
         fn main() -> i64 { 0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("function `make`") && said.contains("line 2") && said.contains("ptr_from_int(5)"),
        "an integer return must be refused with function, line and rewrite, got: {said}"
    );
}

#[test]
fn an_integer_let_where_a_pointer_annotation_belongs_is_refused() {
    let dir = case_dir("let");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         fn f() -> i64 { let p: *P = 4\n0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("function `f`") && said.contains("line 2") && said.contains("ptr_from_int(4)"),
        "an integer `let` of a pointer must be refused with function, line and rewrite, got: {said}"
    );
}

#[test]
fn an_integer_assignment_to_a_pointer_is_refused() {
    let dir = case_dir("assign");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         fn f(p: *P) { p = 3 }\n\
         fn main() -> i64 { 0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("function `f`") && said.contains("line 2") && said.contains("ptr_from_int(3)"),
        "an integer assignment to a pointer must be refused with function, line and rewrite, got: {said}"
    );
}

#[test]
fn an_integer_struct_field_where_a_pointer_belongs_is_refused() {
    let dir = case_dir("field");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         struct Q { p: *P }\n\
         fn f() -> i64 { let q = Q { p: 4 }\n0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("field `p`") && said.contains("line 3") && said.contains("ptr_from_int(4)"),
        "an integer struct field must be refused with field, line and rewrite, got: {said}"
    );
}

#[test]
fn an_integer_global_initializer_where_a_pointer_belongs_is_refused() {
    let dir = case_dir("global");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         let g: *P = 5\n\
         fn main() -> i64 { 0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("global `g`") && said.contains("ptr_from_int(5)"),
        "an integer global initializer must be refused with the global name and rewrite, got: {said}"
    );
}

#[test]
fn two_pointers_with_different_pointees_need_an_explicit_retype() {
    let dir = case_dir("pointee");
    let entry = write(
        &dir,
        "prog.snd",
        "struct A { x: i64 }\n\
         struct B { y: i64 }\n\
         fn f(p: *A, q: *B) { p = q }\n\
         fn main() -> i64 { 0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("function `f`") && said.contains("as *A"),
        "a pointee mismatch must point at the explicit `as *A` retype, got: {said}"
    );
}

#[test]
fn an_integer_cannot_become_a_pointer_with_as() {
    let dir = case_dir("cast");
    let entry = write(
        &dir,
        "prog.snd",
        "struct P { x: i64 }\n\
         fn f() -> i64 { let a = 5 as *P\n0 }\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("as *P") && said.contains("pointer"),
        "`as *P` on an integer must be refused as the back door, got: {said}"
    );
}

#[test]
fn raw_peek_on_an_integer_value_is_refused() {
    let dir = case_dir("peek-int");
    let entry = write(&dir, "prog.snd", "unsafe\nfn f(p: i64) -> i64 { unsafe { *p } }\n");
    let said = refuse(&entry);
    assert!(
        said.contains("*p"),
        "raw peek on an integer must be refused naming the accessor, got: {said}"
    );
}

#[test]
fn indexing_an_integer_value_is_refused() {
    let dir = case_dir("index-int");
    let entry = write(&dir, "prog.snd", "fn f(x: i64) -> i64 { x[0] }\n");
    let said = refuse(&entry);
    assert!(
        said.contains("x[0]") || said.contains("`x`"),
        "indexing an integer must be refused naming the value, got: {said}"
    );
}

/// Compiles `src` with sondc, runs the binary and returns its exit status. A program that does not
/// compile fails the test with sondc's own words.
fn run_exit(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let bin = entry.with_extension("bin");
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
    assert!(out.status.success(), "`{case}` must compile, but sondc refused it: {said}");
    let status = Command::new(&bin).status().expect("the compiled program must run");
    let _ = std::fs::remove_file(&bin);
    status.code().unwrap_or(-1)
}

#[test]
fn a_pointer_local_bound_from_the_bridge_reads_its_fields() {
    // `let p: *N = ptr_from_int(..)` must hold the address, not a stack region of N's words.
    assert_eq!(
        run_exit(
            "ptr-local-field",
            "unsafe\ninclude \"x86_64/linux/heap.snd\"\nstruct N { x: i64 }\n\
             fn main() -> i64 {\n  let raw, at = heap_alloc_ret_addr(8)\n  unsafe { let p: *N = ptr_from_int(at.addr) }\n  p.x = 7\n  p.x\n}\n",
        ),
        7
    );
}

#[test]
fn a_pointer_struct_field_is_read_through_a_second_field() {
    // `q.p.x`: the field `p` is a pointer, and `.x` reads the struct it points to.
    assert_eq!(
        run_exit(
            "nested-field",
            "unsafe\ninclude \"x86_64/linux/heap.snd\"\nstruct N { x: i64 }\n\
             struct P { p: *N }\n\
             fn main() -> i64 {\n  let raw, at = heap_alloc_ret_addr(8)\n  unsafe { let q = P { p: ptr_from_int(at.addr) } }\n  q.p.x = 7\n  q.p.x\n}\n",
        ),
        7
    );
}

#[test]
fn a_slice_typed_struct_field_takes_the_bridge_with_its_length() {
    assert_eq!(
        run_exit(
            "slice-field-bridge",
            "unsafe\ninclude \"x86_64/linux/heap.snd\"\nstruct W { s: u8[] }\n\
             fn main() -> i64 {\n  let raw, at = heap_alloc_ret_addr(8)\n  unsafe { let v: u8[] = ptr_from_int(at.addr, 8) }\n  v[0] = 42\n  unsafe { let w = W { s: ptr_from_int(at.addr, 8) } }\n  let mut r = 0\n  if w.s.len > 0 { r = w.s[0] }\n  w.s.len + r\n}\n",
        ),
        50
    );
}

#[test]
fn a_slice_typed_struct_field_takes_a_range_over_a_view() {
    assert_eq!(
        run_exit(
            "slice-field-range",
            "struct W { s: u8[] }\n\
             fn main() -> i64 {\n  let b: u8[8]\n  b[0] = 42\n  let w = W { s: b[0:8] }\n  let mut r = 0\n  if w.s.len > 0 { r = w.s[0] }\n  w.s.len + r\n}\n",
        ),
        50
    );
}

#[test]
fn an_unproven_index_into_a_slice_field_is_refused() {
    // `w.s` has a run-time length: `w.s[9]` must be proven in bounds like any slice index.
    let dir = case_dir("slice-field-oob");
    let entry = write(
        &dir,
        "prog.snd",
        "struct W { s: u8[] }\n\
         fn main() -> i64 {\n  let b: u8[8]\n  let w = W { s: b[0:8] }\n  w.s[9]\n}\n",
    );
    let said = refuse(&entry);
    assert!(
        said.contains("`w.s`") && said.contains("in bounds"),
        "an unproven slice-field index must be refused, got: {said}"
    );
}

#[test]
fn int_from_ptr_no_longer_exists_outside_the_function_that_hands_the_address_back() {
    let dir = case_dir("int-from-ptr-gone");
    let entry = write(&dir, "prog.snd", "unsafe\ninclude \"x86_64/linux/heap.snd\"\nstruct N { x: i64 }\nfn main() -> i64 {\n  unsafe { let n: *N = heap_alloc(8) as *N }\n  int_from_ptr(n) * 0\n}\n");
    let (ok, said) = run_sondc(&entry);
    assert!(!ok && said.contains("E2508"), "{said}");
}

/// Every message that meets a pointer where an integer was expected sends the reader to the road
/// that exists (RFC-0028), never to `int_from_ptr`, which is gone (E2508).
fn pointer_as_integer_refusal(case: &str, body: &str) -> String {
    let dir = case_dir(case);
    let src = format!(
        "unsafe\ninclude \"x86_64/linux/heap.snd\"\nstruct N {{ x: i64 }}\nfn takes(v: i64) -> i64 {{ v }}\nfn main() -> i64 {{\n  let n: *N = heap_alloc(8) as *N\n{body}\n}}\n"
    );
    let said = refuse(&write(&dir, "prog.snd", &src));
    assert!(
        !said.contains("int_from_ptr") && said.contains("heap_alloc_ret_addr"),
        "{case}: the refusal must point to `heap_alloc_ret_addr`, not to the retired `int_from_ptr`: {said}"
    );
    said
}

#[test]
fn ptr_from_int_on_a_pointer_points_to_heap_alloc_ret_addr() {
    let said = pointer_as_integer_refusal("ptr-from-int-on-ptr", "  let q = ptr_from_int(n) as *N\n  q.x");
    assert!(said.contains("`ptr_from_int` takes an integer"), "{said}");
}

#[test]
fn a_pointer_passed_for_an_integer_points_to_heap_alloc_ret_addr() {
    pointer_as_integer_refusal("ptr-for-int-arg", "  takes(n)");
}

#[test]
fn as_i64_on_a_pointer_points_to_heap_alloc_ret_addr() {
    pointer_as_integer_refusal("as-i64-on-ptr", "  n as i64");
}

/// Runs `sondc` on `entry` with extra flags (a target) and returns whether it succeeded and what
/// it printed.
fn run_sondc_with(entry: &Path, flags: &[&str]) -> (bool, String) {
    let out_bin = entry.with_extension("bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .args(flags)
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

#[test]
fn pointer_is_a_type_a_parameter_can_be_declared_with() {
    // RFC-0028 section 7: the address `heap_alloc_ret_addr` hands back is a `Pointer`, a type of
    // its own with one field, `.addr`.
    assert_eq!(
        run_exit(
            "pointer-param",
            "include \"x86_64/linux/heap.snd\"\n\
             fn number(a: Pointer) -> i64 { a.addr }\n\
             fn main() -> i64 {\n  let p, at = heap_alloc_ret_addr(16)\n  if number(at) == at.addr && at.addr != 0 { 42 } else { 1 }\n}\n",
        ),
        42
    );
}

#[test]
fn arithmetic_on_a_pointer_is_refused() {
    let dir = case_dir("pointer-arith");
    let said = refuse(&write(
        &dir,
        "prog.snd",
        "include \"x86_64/linux/heap.snd\"\nfn main() -> i64 {\n  let p, at = heap_alloc_ret_addr(16)\n  let q = at + 8\n  0\n}\n",
    ));
    assert!(
        said.contains("`Pointer`") && said.contains(".addr"),
        "arithmetic on a `Pointer` is refused, naming `.addr` as the way to its number: {said}"
    );
}

#[test]
fn a_pointer_is_not_dereferenced() {
    let dir = case_dir("pointer-deref");
    let said = refuse(&write(
        &dir,
        "prog.snd",
        "unsafe\ninclude \"x86_64/linux/heap.snd\"\nfn main() -> i64 {\n  let p, at = heap_alloc_ret_addr(16)\n  unsafe { let v = *at }\n  0\n}\n",
    ));
    assert!(
        said.contains("E2507") && said.contains("`Pointer`"),
        "`*at` on a `Pointer` is E2507 and says what `at` is: {said}"
    );
}

#[test]
fn the_destination_types_the_pointer_heap_alloc_ret_addr_hands_back() {
    assert_eq!(
        run_exit(
            "typed-destination",
            "include \"x86_64/linux/heap.snd\"\nstruct Point { x: i64, y: i64 }\n\
             fn main() -> i64 {\n  let p: *Point, at = heap_alloc_ret_addr(16)\n  p.x = 40\n  p.y = 2\n  if at.addr == 0 { return 1 }\n  p.x + p.y\n}\n",
        ),
        42
    );
}

#[test]
fn int_from_ptr_is_refused_in_every_function_whatever_its_name() {
    // No body may take a pointer's number, not even one that borrows the allocator's name.
    let dir = case_dir("int-from-ptr-any-name");
    let entry = write(
        &dir,
        "prog.snd",
        "unsafe\nstruct N { x: i64 }\nfn heap_alloc_ret_addr(n: *N) -> i64 {\n  int_from_ptr(n)\n}\nfn main() -> i64 { 0 }\n",
    );
    let (ok, said) = run_sondc(&entry);
    assert!(!ok && said.contains("E2508"), "{said}");
}

#[test]
fn heap_alloc_ret_addr_is_refused_by_name_on_a_target_without_a_heap() {
    // A pic16 has no heap. The check runs before the assembler, so no toolchain is needed.
    let dir = case_dir("no-heap-target");
    let entry = write(
        &dir,
        "prog.snd",
        "fn heap_alloc_ret_addr(n: i64) -> i64 { n }\nfn main() {\n  let x = heap_alloc_ret_addr(1)\n}\n",
    );
    let (ok, said) = run_sondc_with(&entry, &["--pic16"]);
    assert!(
        !ok && said.contains("`heap_alloc_ret_addr`") && said.contains("has no heap"),
        "a pic16 build refuses `heap_alloc_ret_addr` by name: {said}"
    );
}

#[test]
fn a_freestanding_build_keeps_the_heap() {
    // A freestanding build is a static Linux binary without libc: `heap.snd` runs on its system
    // calls, so the allocator is not refused there.
    let dir = case_dir("freestanding-heap");
    let entry = write(
        &dir,
        "prog.snd",
        "include \"x86_64/linux/heap.snd\"\nfn main() -> i64 {\n  let p, at = heap_alloc_ret_addr(16)\n  0\n}\n",
    );
    let (_, said) = run_sondc_with(&entry, &["--freestanding"]);
    assert!(
        !said.contains("has no heap"),
        "a freestanding build does not refuse `heap_alloc_ret_addr`: {said}"
    );
}

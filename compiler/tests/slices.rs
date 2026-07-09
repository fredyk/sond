// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `T[]` is a slice: a pointer plus a length known at run time, and `b[lo:hi]` over a fixed view
//! of ANY element type gives one that shares the bytes of `b`. Every case goes through the real
//! `sondc` binary and RUNS the program it produced: compiling is not enough, because a wrong
//! stride or a wrong length compiles cleanly and only the exit status shows it.

use std::path::PathBuf;
use std::process::Command;

/// Compiles `src` with the binary this `cargo test` just built. Returns whether sondc accepted it
/// together with everything it printed.
fn build(case: &str, src: &str) -> (Option<PathBuf>, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let stem = format!("slices-{}-{}", std::process::id(), case);
    let snd = dir.join(format!("{stem}.snd"));
    let bin = dir.join(format!("{stem}.bin"));
    std::fs::write(&snd, src).expect("the test source must be writable");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&snd)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&snd);
    if out.status.success() {
        (Some(bin), said)
    } else {
        (None, said)
    }
}

/// Compiles `src` and runs it; returns the exit status. A program that must compile and run is
/// checked through this: the status is one byte, so every expected value below stays under 256.
fn run(case: &str, src: &str) -> i32 {
    let (bin, said) = build(case, src);
    let bin = bin.unwrap_or_else(|| panic!("`{case}` must compile, but sondc refused it:\n{said}"));
    let status = Command::new(&bin)
        .status()
        .expect("the compiled program must be runnable");
    let _ = std::fs::remove_file(&bin);
    status.code().unwrap_or(-1)
}

/// Compiles `src`, which must be refused; returns what sondc printed.
fn refuse(case: &str, src: &str) -> String {
    let (bin, said) = build(case, src);
    if let Some(bin) = bin {
        let _ = std::fs::remove_file(&bin);
        panic!("`{case}` must NOT compile, but sondc accepted it");
    }
    said
}

#[test]
fn a_fixed_view_slice_has_a_run_time_length() {
    assert_eq!(
        run(
            "fixed-len",
            "fn main() -> i64 {\n  let b: u8[8]\n  let s = b[1:4]\n  s.len\n}\n"
        ),
        3
    );
}

#[test]
fn a_u8_slice_reads_the_bytes_of_its_view() {
    assert_eq!(
        run(
            "u8-bytes",
            "fn main() -> i64 {\n  let b: u8[8]\n  b[0] = 1\n  b[1] = 2\n  b[2] = 3\n  b[3] = 4\n  let s = b[1:4]\n  s[0] + s[1] + s[2]\n}\n"
        ),
        9
    );
}

#[test]
fn a_u32_slice_steps_by_the_element_width_not_by_a_word() {
    // With a word stride `s[0]` would be the bytes 4..12 of b, split across two elements.
    assert_eq!(
        run(
            "u32-stride",
            "fn main() -> i64 {\n  let b: u32[4]\n  b[0] = 100\n  b[1] = 200\n  b[2] = 300\n  b[3] = 400\n  let s = b[1:4]\n  if s[0] == 200 {\n    if s[2] == 400 { 7 } else { 1 }\n  } else { 2 }\n}\n"
        ),
        7
    );
}

#[test]
fn a_slice_of_an_i64_view_indexes_whole_words() {
    assert_eq!(
        run(
            "i64-words",
            "fn main() -> i64 {\n  let b: i64[3]\n  b[0] = 5\n  b[1] = 6\n  b[2] = 7\n  let s = b[1:3]\n  s[0] * 10 + s[1]\n}\n"
        ),
        67
    );
}

#[test]
fn open_bounds_default_to_the_start_and_the_end_of_the_view() {
    assert_eq!(
        run(
            "open-bounds",
            "fn main() -> i64 {\n  let b: u8[8]\n  let a = b[:4]\n  let c = b[2:]\n  a.len * 10 + c.len\n}\n"
        ),
        46
    );
}

#[test]
fn a_write_through_a_slice_lands_in_the_view() {
    assert_eq!(
        run(
            "write-through",
            "fn main() -> i64 {\n  let b: u8[8]\n  let s = b[2:5]\n  s[1] = 7\n  b[3]\n}\n"
        ),
        7
    );
}

#[test]
fn a_slice_argument_keeps_its_length_and_bytes_across_a_call() {
    // The callee's loop is bounded by `s.len`, so the length must survive the call for the
    // proof to hold; the bytes come from the view the slice was taken from.
    assert_eq!(
        run(
            "slice-arg",
            "fn sum(s: u8[]) -> i64 {\n  let mut i = 0\n  let mut acc = 0\n  for i < s.len { acc = acc + s[i]  i = i + 1 }\n  acc\n}\n\
             fn main() -> i64 {\n  let b: u8[8]\n  b[1] = 2\n  b[2] = 3\n  b[3] = 40\n  let s = b[1:3]\n  sum(s)\n}\n"
        ),
        5
    );
}

#[test]
fn a_slice_of_a_view_argument_is_passed_straight_to_a_function() {
    assert_eq!(
        run(
            "slice-of-view-arg",
            "fn sum(s: u8[]) -> i64 {\n  let mut i = 0\n  let mut acc = 0\n  for i < s.len { acc = acc + s[i]  i = i + 1 }\n  acc\n}\n\
             fn main() -> i64 {\n  let b: u8[8]\n  b[1] = 2\n  b[2] = 3\n  sum(b[1:3])\n}\n"
        ),
        5
    );
}

#[test]
fn the_length_of_a_slice_parameter_is_read_at_run_time() {
    assert_eq!(
        run(
            "param-len",
            "fn n(s: u8[]) -> i64 { s.len }\n\
             fn main() -> i64 {\n  let b: u8[8]\n  n(b[1:6])\n}\n"
        ),
        5
    );
}

#[test]
fn a_provable_index_into_a_slice_parameter_compiles() {
    // The index is proven by the parameter's own `where`. The call site is not part of this
    // case: a caller's proof of `i < s.len` on a slice argument is a separate, existing limit.
    let (bin, said) = build(
        "provable-index",
        "fn g(s: u8[], i: i64 where 0 <= i && i < s.len) -> i64 { s[i] }\n\
         fn main() -> i64 { 0 }\n",
    );
    let bin = bin.unwrap_or_else(|| panic!("the proven index must compile, sondc said:\n{said}"));
    let _ = std::fs::remove_file(&bin);
}

#[test]
fn an_unprovable_index_into_a_slice_parameter_is_refused() {
    refuse(
        "unprovable-index",
        "fn f(s: u8[], i: i64) -> i64 { s[i] }\nfn main() -> i64 { 0 }\n",
    );
}

#[test]
fn a_slice_of_a_slice_composes() {
    assert_eq!(
        run(
            "compose",
            "fn main() -> i64 {\n  let b: u8[8]\n  b[2] = 4\n  let s = b[1:6]\n  let t = s[1:3]\n  t.len * 10 + t[0]\n}\n"
        ),
        24
    );
}

#[test]
fn a_fixed_view_parameter_can_be_sliced() {
    assert_eq!(
        run(
            "view-param",
            "fn tail(b: u8[8]) -> i64 {\n  let s = b[6:8]\n  s.len\n}\n\
             fn main() -> i64 { let b: u8[8]\n tail(b) }\n"
        ),
        2
    );
}

#[test]
fn a_constant_range_past_the_end_of_a_fixed_view_is_refused_with_its_line() {
    let said = refuse(
        "range-past-end",
        "fn main() -> i64 {\n  let b: u8[8]\n  let s = b[1:9]\n  s.len\n}\n",
    );
    assert!(said.contains("line 3"), "the refusal must name line 3: {said}");
}

#[test]
fn a_constant_range_that_runs_backwards_is_refused_with_its_line() {
    let said = refuse(
        "range-backwards",
        "fn main() -> i64 {\n  let b: u8[8]\n  let s = b[4:2]\n  s.len\n}\n",
    );
    assert!(said.contains("line 3"), "the refusal must name line 3: {said}");
}

#[test]
fn a_pointer_bridge_round_trips_the_address_of_a_view() {
    assert_eq!(
        run(
            "bridge",
            "unsafe\ninclude \"x86_64/linux/heap.snd\"\nfn sum(s: u8[]) -> i64 {\n  let mut i = 0\n  let mut acc = 0\n  for i < s.len { acc = acc + s[i]  i = i + 1 }\n  acc\n}\n\
             fn main() -> i64 {\n  let raw, at = heap_alloc_ret_addr(8)\n  unsafe { let w: u8[] = ptr_from_int(at.addr, 8) }\n  w[0] = 42\n  unsafe { let v: u8[] = ptr_from_int(at.addr, 8) }\n  sum(v)\n}\n"
        ),
        42
    );
}

#[test]
fn a_caller_proves_a_slice_precondition_from_its_own_where_clause() {
    // The callee's `s.len` IS the caller's `t.len` for the argument it is given.
    assert_eq!(
        run(
            "caller-where",
            "fn first(s: u8[] where s.len > 0) -> i64 {\n  s[0]\n}\n\
             fn go(t: u8[] where t.len > 2) -> i64 {\n  first(t)\n}\n\
             fn main() -> i64 {\n  let b: u8[8]\n  b[0] = 42\n  go(b[0:8])\n}\n"
        ),
        42
    );
}

#[test]
fn a_caller_proves_a_slice_precondition_from_a_range_it_built() {
    // A slice built from a range over a fixed view has the range's length, known at compile time.
    assert_eq!(
        run(
            "caller-range",
            "fn first(s: u8[] where s.len > 0) -> i64 {\n  s[0]\n}\n\
             fn main() -> i64 {\n  let b: u8[8]\n  b[0] = 42\n  let v: u8[] = b[0:8]\n  first(v)\n}\n"
        ),
        42
    );
}

#[test]
fn a_caller_that_cannot_prove_the_slice_precondition_is_still_refused() {
    // Nothing tells the caller that `t` is non-empty, so the call must not be accepted.
    let said = refuse(
        "caller-unproven",
        "fn first(s: u8[] where s.len > 0) -> i64 {\n  s[0]\n}\n\
         fn go(t: u8[]) -> i64 {\n  first(t)\n}\n\
         fn main() -> i64 {\n  let b: u8[8]\n  go(b[0:8])\n}\n",
    );
    assert!(
        said.contains("required when calling `first`") && said.contains("counterexample"),
        "the unproven precondition must be refused with its counterexample, got: {said}"
    );
}

#[test]
fn an_empty_range_does_not_satisfy_a_nonempty_precondition() {
    // A range of length zero must fail the callee's `s.len > 0`, not pass it.
    let said = refuse(
        "caller-empty-range",
        "fn first(s: u8[] where s.len > 0) -> i64 {\n  s[0]\n}\n\
         fn main() -> i64 {\n  let b: u8[8]\n  first(b[3:3])\n}\n",
    );
    assert!(
        said.contains("required when calling `first`"),
        "an empty range must be refused for the precondition, got: {said}"
    );
}

#[test]
fn a_slice_returned_through_a_call_keeps_its_length() {
    // `bump` returns a sub-slice of a view made from a pointer and a length (the shape
    // `heap_alloc` has); `mk` passes it on, and `lenof` reads its length. The answer is 5.
    assert_eq!(
        run(
            "returned_slice_len",
            "unsafe\nfn bump(n: i64) -> u8[] {\n  unsafe { let taken: u8[] = ptr_from_int(4096, 16) }\n  let out: u8[] = taken[0:n]\n  out\n}\n\
             fn mk(n: i64) -> u8[] { bump(n) }\n\
             fn lenof(s: u8[]) -> i64 { s.len }\n\
             fn main() -> i64 { lenof(mk(5)) }\n",
        ),
        5
    );
}

#[test]
fn a_write_through_a_u8_slice_parameter_reaches_the_stack_array() {
    // A stack array passed as a slice is a view of the caller's bytes: the callee's write is
    // the caller's. Copying it here would leave `x[0]` at 0.
    assert_eq!(
        run(
            "slice_param_u8_write",
            "fn f(a: u8[], k: i64) -> i64 requires { k >= 0 } {\n  if k < a.len { a[k] = 9 }\n  0\n}\n\
             fn main() -> i64 {\n  let x: u8[16]\n  let r = f(x, 0)\n  x[0]\n}\n",
        ),
        9
    );
}

#[test]
fn a_write_through_an_i64_slice_parameter_reaches_the_stack_array() {
    assert_eq!(
        run(
            "slice_param_i64_write",
            "fn f(a: i64[], k: i64) -> i64 requires { k >= 0 } {\n  if k < a.len { a[k] = 9 }\n  0\n}\n\
             fn main() -> i64 {\n  let x: i64[4]\n  let r = f(x, 1)\n  x[1]\n}\n",
        ),
        9
    );
}

#[test]
fn a_write_through_a_sub_slice_argument_lands_in_the_caller_at_its_offset() {
    // `x[2:6]` is elements 2..6 of `x`; the callee's index 0 is `x[2]`.
    assert_eq!(
        run(
            "sub_slice_arg_write",
            "fn f(a: u8[], k: i64) -> i64 requires { k >= 0 } {\n  if k < a.len { a[k] = 9 }\n  0\n}\n\
             fn main() -> i64 {\n  let x: u8[8]\n  let r = f(x[2:6], 0)\n  x[2]\n}\n",
        ),
        9
    );
}

#[test]
fn a_write_through_a_slice_held_in_a_struct_field_reaches_the_array() {
    assert_eq!(
        run(
            "slice_in_struct_write",
            "struct H { s: u8[] }\n\
             fn main() -> i64 {\n  let x: u8[4]\n  let h = H { s: x }\n  if 0 < h.s.len { h.s[0] = 9 }\n  x[0]\n}\n",
        ),
        9
    );
}

#[test]
fn a_write_through_a_slice_returned_from_a_function_reaches_the_array() {
    assert_eq!(
        run(
            "slice_returned_write",
            "fn view(x: u8[]) -> u8[] {\n  x[1:3]\n}\n\
             fn main() -> i64 {\n  let x: u8[8]\n  let v = view(x)\n  if 0 < v.len { v[0] = 9 }\n  x[1]\n}\n",
        ),
        9
    );
}


#[test]
fn a_slice_returned_by_a_return_statement_from_a_call_keeps_its_length() {
    assert_eq!(
        run(
            "returned_by_return_len",
            "unsafe\nfn bump(n: i64) -> u8[] {\n  unsafe { let taken: u8[] = ptr_from_int(4096, 16) }\n  let out: u8[] = taken[0:n]\n  out\n}\n\
             fn mk(n: i64) -> u8[] { return bump(n) }\n\
             fn lenof(s: u8[]) -> i64 { s.len }\n\
             fn main() -> i64 { lenof(mk(5)) }\n",
        ),
        5
    );
}


/// A sub-slice given to a view parameter (`u8[4]`, `u8[n]`) is that slice's bytes: the callee
/// reads and writes the caller's buffer, not the two words describing the sub-slice.
#[test]
fn a_sub_slice_given_to_a_view_parameter_is_its_bytes() {
    assert_eq!(
        run(
            "subslice_to_view",
            "fn first(a: u8[4]) -> i64 { a[1] = a[0] + 1\n a[0] }\n\
             fn main() -> i64 {\n  let p: u8[16]\n  p[8] = 5\n  let got = first(p[8:12])\n  got * 10 + p[9]\n}\n",
        ),
        56
    );
}

/// The same for a call that returns a slice.
#[test]
fn a_returned_slice_given_to_a_view_parameter_is_its_bytes() {
    assert_eq!(
        run(
            "returned_slice_to_view",
            "fn tail(a: u8[]) -> u8[] { a[a.len - 4:a.len] }\n\
             fn first(a: u8[4]) -> i64 { a[0] }\n\
             fn main() -> i64 {\n  let p: u8[16]\n  p[12] = 7\n  first(tail(p))\n}\n",
        ),
        7
    );
}

/// A slice-returning call passed straight to a slice parameter arrives whole wherever the outer
/// call stands: an `if` condition, a returned value, an assignment, an operand.
#[test]
fn a_returned_slice_passed_on_is_whole_in_any_position() {
    assert_eq!(
        run(
            "returned_slice_any_position",
            "let mut g: u8[8]\n\
             fn get(i: i64) -> u8[] { let v: u8[] = g\n v[i:8] }\n\
             fn hm(c: u8[], n: i64, host: u8[]) -> i64 { c.len * 100 + n * 10 + host.len }\n\
             fn in_if(h: u8[]) -> i64 { if hm(get(0), 3, h) != 838 { return 0 }\n 1 }\n\
             fn in_return(h: u8[]) -> i64 { return hm(get(1), 3, h) }\n\
             fn in_assign(h: u8[]) -> i64 { let mut r = 0\n r = hm(get(2), 3, h)\n r }\n\
             fn in_operand(h: u8[]) -> i64 { let r = 1 + hm(get(3), 3, h)\n r }\n\
             fn main() -> i64 {\n  let mut ok = in_if(g)\n  if in_return(g) == 738 { ok = ok + 2 }\n  if in_assign(g) == 638 { ok = ok + 4 }\n  if in_operand(g) == 539 { ok = ok + 8 }\n  ok\n}\n",
        ),
        15
    );
}

/// The same on the right of `&&` and `||`, which still runs only when the left side asks for it
/// (`get(99)` would be out of range).
#[test]
fn a_returned_slice_passed_on_is_whole_on_the_right_of_a_short_circuit() {
    assert_eq!(
        run(
            "returned_slice_short_circuit",
            "let mut g: u8[8]\n\
             fn get(i: i64) -> u8[] { let v: u8[] = g\n v[i:8] }\n\
             fn hm(c: u8[], n: i64, host: u8[]) -> i64 { c.len * 100 + n * 10 + host.len }\n\
             fn both(h: u8[], i: i64) -> i64 { if i < 8 && hm(get(i), 3, h) == 738 { return 1 }\n 0 }\n\
             fn either(h: u8[], i: i64) -> i64 { if i > 8 || hm(get(i), 3, h) == 638 { return 1 }\n 0 }\n\
             fn main() -> i64 {\n  let mut ok = 0\n  if both(g, 1) == 1 { ok = ok + 1 }\n  if both(g, 99) == 0 { ok = ok + 2 }\n  if either(g, 2) == 1 { ok = ok + 4 }\n  if either(g, 99) == 1 { ok = ok + 8 }\n  ok\n}\n",
        ),
        15
    );
}

/// A raw `i64` (such as `t.utf8`, the address of a string's bytes) is not a byte slice: handing it to a `u8[]`
/// parameter must be refused when compiling, not crash when the program runs.
#[test]
fn a_raw_i64_is_refused_for_a_u8_slice_parameter() {
    let said = refuse(
        "i64_to_slice_param",
        "fn len_of(s: u8[]) -> i64 { s.len }\n\
         fn main() -> i64 {\n  let t: string = \"abc\"\n  len_of(t.utf8)\n}\n",
    );
    assert!(said.contains("line 4"), "the refusal must name line 4: {said}");
}

/// `let t = f()` inside an `if` used as a value keeps the slice type of `f`'s result.
#[test]
fn a_slice_bound_inside_an_if_value_keeps_its_slice_type() {
    assert_eq!(
        run(
            "slice_let_in_if_value",
            "let mut g: u8[8]\n\
             fn f() -> u8[] { let v: u8[] = g\n v[2:8] }\n\
             fn main() -> i64 {\n  let c = 1\n  let r = if c == 1 {\n    let t = f()\n    t.len\n  } else {\n    0\n  }\n  r\n}\n",
        ),
        6
    );
}

/// A slice-returning call passed to another call in a loop condition is bound whole.
#[test]
fn a_returned_slice_passed_on_is_whole_in_a_loop_condition() {
    assert_eq!(
        run(
            "slice_call_in_loop_condition",
            "let mut g: u8[8]\n\
             fn get(i: i64) -> u8[] { let v: u8[] = g\n v[i:8] }\n\
             fn hm(c: u8[], n: i64, host: u8[]) -> i64 { c.len * 100 + n * 10 + host.len }\n\
             fn main() -> i64 {\n  let mut i = 0\n  for hm(get(i), 3, g) > 300 {\n    i = i + 1\n  }\n  i\n}\n",
        ),
        6
    );
}

/// A sub-slice returned from a function typed with a fixed view is those bytes.
#[test]
fn a_sub_slice_returned_as_a_fixed_view_holds_its_bytes() {
    assert_eq!(
        run(
            "sub_slice_as_fixed_return",
            "let mut g: i64[32]\n\
             fn sub(a: i64[]) -> i64[4] { a[2:6] }\n\
             fn main() -> i64 {\n  g[2] = 5\n  g[3] = 6\n  let w: i64[] = g\n  let s = sub(w)\n  s[0] + s[1]\n}\n",
        ),
        11
    );
}

/// A slice that is provably shorter than a fixed view parameter is refused.
#[test]
fn a_slice_shorter_than_a_fixed_view_parameter_is_refused() {
    let said = refuse(
        "short_slice_to_view",
        "fn first(a: u8[4]) -> i64 { a[3] }\n\
         fn main() -> i64 {\n  let b: u8[8]\n  let s = b[0:2]\n  first(s)\n}\n",
    );
    assert!(said.contains("line 4") || said.contains("line 5") || said.contains("line 6"), "the refusal must name the line: {said}");
}

/// Reassigning a mutable slice variable replaces the whole slice, pointer and length.
#[test]
fn a_mutable_slice_variable_can_be_reassigned() {
    assert_eq!(
        run(
            "slice_reassign",
            "let mut g: u8[8]\n\
             fn a() -> u8[] { let v: u8[] = g\n v[0:3] }\n\
             fn b() -> u8[] { let v: u8[] = g\n v[4:8] }\n\
             fn main() -> i64 {\n  g[0] = 1\n  g[4] = 9\n  let mut x: u8[] = a()\n  x = b()\n  x.len * 10 + x[0]\n}\n",
        ),
        49
    );
}

/// Indexing the result of a slice-returning call reads one element, not a word.
#[test]
fn indexing_a_returned_slice_reads_one_byte() {
    assert_eq!(
        run(
            "index_returned_slice",
            "let mut g: u8[16]\n\
             fn get() -> u8[] { let v: u8[] = g\n v }\n\
             fn main() -> i64 {\n  g[0] = 7\n  g[1] = 1\n  get()[0]\n}\n",
        ),
        7
    );
}

/// A fixed global array assigned to a slice field keeps its length.
#[test]
fn a_fixed_global_assigned_to_a_slice_field_keeps_its_length() {
    assert_eq!(
        run(
            "global_to_slice_field",
            "struct H { out: u8[] }\n\
             let mut buf: u8[20]\n\
             fn main() -> i64 {\n  let mut h: H\n  h.out = buf\n  h.out.len\n}\n",
        ),
        20
    );
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Callbacks: a function handed to another function, in every form the language has.
//!
//! The matrix: (1) a lambda written in the argument, (2) a lambda bound to a local, (3) a named
//! function used as a value, (4) a function returned by a function, (5) a lambda returned by a
//! function. On the callee side a parameter of function type is called as `cb(x)`, stored in a
//! struct field or an array, and passed on again. Signatures are checked (E3006), a lambda that
//! escapes may not capture (E3007), and the analyses (free, races, effects) see through the call.

use std::path::PathBuf;
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("callbacks-{}-{}", std::process::id(), case));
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

/// Compiles `src`, runs it and returns its exit status.
fn exit_of(case: &str, src: &str) -> i32 {
    let (ok, said, bin) = compile(case, src);
    assert!(ok, "`{case}` must compile, but sondc said:\n{said}");
    Command::new(&bin).status().expect("the program must run").code().expect("an exit code")
}

fn refused(case: &str, src: &str) -> String {
    let (ok, said, _) = compile(case, src);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

/// What every program of the matrix shares: a callee that maps a slice through its callback and
/// two named functions of the callback's type.
const LIB: &str = "fn apply(xs: i32[], f: fn(i32) -> i32) -> i32 {\n    let mut s: i32 = 0\n    for x in xs {\n        s = s + f(x)\n    }\n    s\n}\nfn double(x: i32) -> i32 {\n    x * 2\n}\nfn inc(x: i32) -> i32 {\n    x + 1\n}\nfn pick(twice: bool) -> fn(i32) -> i32 {\n    if twice {\n        return double\n    }\n    return inc\n}\n";

fn with_lib(main: &str) -> String {
    format!("{LIB}fn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n{main}}}\n")
}

// ---- (1) a lambda written in the argument ----------------------------------------------------

#[test]
fn form1_a_lambda_written_in_the_argument_is_the_callback() {
    let src = with_lib("    let r = apply(a[0:3], fn(x: i32) -> i32 { x * 2 })\n    r as i64\n");
    assert_eq!(exit_of("form1", &src), 12);
}

#[test]
fn form1_an_inline_lambda_may_read_what_the_caller_has() {
    let src = with_lib("    let k: i32 = 10\n    let r = apply(a[0:3], fn(x: i32) -> i32 => x + k)\n    r as i64\n");
    assert_eq!(exit_of("form1-capture", &src), 36);
}

// ---- (2) a lambda bound to a local -----------------------------------------------------------

#[test]
fn form2_a_lambda_bound_to_a_local_is_passed_by_its_name() {
    let src = with_lib("    let f = fn(x: i32) -> i32 => x + 10\n    let r = apply(a[0:3], f)\n    r as i64\n");
    assert_eq!(exit_of("form2", &src), 36);
}

#[test]
fn form2_a_bound_lambda_that_captures_is_passed_down() {
    let src = with_lib("    let k: i32 = 5\n    let f = fn(x: i32) -> i32 => x * k\n    let r = apply(a[0:3], f)\n    r as i64\n");
    assert_eq!(exit_of("form2-capture", &src), 30);
}

// ---- (3) a named function used as a value ----------------------------------------------------

#[test]
fn form3_a_named_function_is_the_callback() {
    let src = with_lib("    let r = apply(a[0:3], double)\n    r as i64\n");
    assert_eq!(exit_of("form3", &src), 12);
}

// ---- (4) a function returned by a function ---------------------------------------------------

#[test]
fn form4_a_returned_function_is_called_and_passed_on() {
    let src = with_lib(
        "    let f = pick(true)\n    let g = pick(false)\n    let r = apply(a[0:3], f) + apply(a[0:3], g) + f(20)\n    r as i64\n",
    );
    assert_eq!(exit_of("form4", &src), 12 + 9 + 40);
}

// ---- (5) a lambda returned by a function -----------------------------------------------------

#[test]
fn form5_a_lambda_that_captures_nothing_is_returned() {
    let src = format!(
        "{LIB}fn tripler() -> fn(i32) -> i32 {{\n    return fn(x: i32) -> i32 => x * 3\n}}\nfn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n    let t = tripler()\n    let r = t(10) + apply(a[0:3], t)\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("form5", &src), 30 + 18);
}

#[test]
fn form5_a_returned_lambda_that_captures_is_refused_with_the_name() {
    let said = refused(
        "form5-capture",
        &format!(
            "{LIB}fn adder(k: i32) -> fn(i32) -> i32 {{\n    return fn(x: i32) -> i32 => x + k\n}}\nfn main() -> i64 {{\n    let f = adder(2)\n    let r = f(40)\n    r as i64\n}}\n"
        ),
    );
    assert!(said.contains("E3007") && said.contains("escapes") && said.contains("`k`"), "{said}");
}

// ---- callee side: struct fields, arrays, passing on ------------------------------------------

#[test]
fn a_callback_is_stored_in_a_struct_field_and_called_from_it() {
    let src = format!(
        "{LIB}struct Op {{ f: fn(i32) -> i32, k: i32 }}\nfn run(o: Op) -> i32 {{\n    o.f(o.k)\n}}\nfn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n    let o = Op {{ f: double, k: 4 }}\n    let x = o.f(o.k)\n    o.f = inc\n    let y = run(o)\n    let z = apply(a[0:3], o.f)\n    let r = x + y + z\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("field", &src), 8 + 5 + 9);
}

#[test]
fn callbacks_are_stored_in_an_array_and_called_by_index() {
    let src = format!(
        "{LIB}type Unary = fn(i32) -> i32\nfn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n    let ops: Unary[2] = {{double, inc}}\n    let mut s: i32 = 0\n    for i in 0..2 {{\n        s = s + apply(a[0:3], ops[i])\n    }}\n    let r = s + ops[0](5) + ops[1](5)\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("array", &src), 12 + 9 + 10 + 6);
}

#[test]
fn a_callback_parameter_is_passed_on_to_another_function() {
    let src = format!(
        "{LIB}fn once(f: fn(i32) -> i32, v: i32) -> i32 {{\n    f(v)\n}}\nfn twice(f: fn(i32) -> i32, v: i32) -> i32 {{\n    once(f, once(f, v))\n}}\nfn main() -> i64 {{\n    let k: i32 = 1\n    let s = twice(fn(x: i32) -> i32 => x + k, 40)\n    let d = twice(pick(true), 3)\n    let r = s + d\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("pass-on", &src), 42 + 12);
}

// ---- a slot is proven set before it is called (E3008) --------------------------------------

#[test]
fn an_array_slot_never_set_is_refused_at_compile_time() {
    let said = refused(
        "unset",
        &format!("{LIB}type Unary = fn(i32) -> i32\nfn main() -> i64 {{\n    let ops: Unary[2]\n    let r = ops[1](5)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`ops[1]`"), "{said}");
}

#[test]
fn array_slots_assigned_before_the_first_use_compile() {
    let src = format!(
        "{LIB}type Unary = fn(i32) -> i32\nfn main() -> i64 {{\n    let ops: Unary[2]\n    ops[0] = double\n    ops[1] = inc\n    let r = ops[0](5) + ops[1](5)\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("set-slots", &src), 10 + 6);
}

#[test]
fn a_slot_set_only_on_one_branch_is_not_set() {
    let said = refused(
        "branch-slot",
        &format!("{LIB}type Unary = fn(i32) -> i32\nfn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n    let ops: Unary[2]\n    ops[0] = double\n    if a[0] == 1 {{\n        ops[1] = inc\n    }}\n    let r = ops[1](5)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`ops[1]`"), "{said}");
}

#[test]
fn a_struct_literal_without_its_function_field_is_refused() {
    let said = refused(
        "lit-without-fn",
        &format!("{LIB}struct Op {{ f: fn(i32) -> i32, k: i32 }}\nfn main() -> i64 {{\n    let o = Op {{ k: 4 }}\n    let r = o.f(1)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`o.f`"), "{said}");
}

#[test]
fn a_struct_field_assigned_before_the_first_use_compiles() {
    let src = format!(
        "{LIB}struct Op {{ f: fn(i32) -> i32, k: i32 }}\nfn main() -> i64 {{\n    let o: Op\n    o.f = inc\n    o.k = 4\n    let r = o.f(o.k)\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("set-field", &src), 5);
}

#[test]
fn a_struct_passed_on_before_its_function_field_is_set_is_refused() {
    let said = refused(
        "pass-unset",
        &format!("{LIB}struct Op {{ f: fn(i32) -> i32, k: i32 }}\nfn run(o: Op) -> i32 {{\n    o.f(o.k)\n}}\nfn main() -> i64 {{\n    let o: Op\n    o.k = 4\n    let r = run(o)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`o.f`"), "{said}");
}

#[test]
fn a_local_function_value_declared_without_one_is_refused() {
    let said = refused(
        "local-unset",
        &format!("{LIB}type Unary = fn(i32) -> i32\nfn main() -> i64 {{\n    let h: Unary\n    let r = h(1)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`h`"), "{said}");
}

// ---- module-level function values ------------------------------------------------------------

#[test]
fn a_module_level_function_value_holds_a_function_or_a_lambda() {
    let src = format!(
        "{LIB}let TWICE: fn(i32) -> i32 = double\nlet THRICE: fn(i32) -> i32 = fn(x: i32) -> i32 => x * 3\nfn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n    let r = TWICE(5) + THRICE(5) + apply(a[0:3], TWICE)\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("global", &src), 10 + 15 + 12);
}

#[test]
fn a_module_level_table_of_functions_is_called_by_index() {
    let src = format!(
        "{LIB}type Unary = fn(i32) -> i32\nlet OPS: Unary[2] = {{double, inc}}\nfn main() -> i64 {{\n    let mut s: i32 = 0\n    for i in 0..2 {{\n        s = s + OPS[i](10)\n    }}\n    s as i64\n}}\n"
    );
    assert_eq!(exit_of("global-table", &src), 20 + 11);
}

#[test]
fn a_mutable_module_level_function_value_can_be_given_another_function() {
    let src = format!(
        "{LIB}let mut CUR: fn(i32) -> i32 = double\nfn main() -> i64 {{\n    let x = CUR(5)\n    CUR = inc\n    let y = CUR(5)\n    let r = x + y\n    r as i64\n}}\n"
    );
    assert_eq!(exit_of("global-mut", &src), 10 + 6);
}

#[test]
fn a_module_level_function_value_without_a_function_is_refused() {
    let said = refused(
        "global-unset",
        &format!("{LIB}let H: fn(i32) -> i32\nfn main() -> i64 {{\n    let r = H(1)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`H`"), "{said}");
}

#[test]
fn a_module_level_table_given_fewer_functions_than_slots_is_refused() {
    let said = refused(
        "global-table-short",
        &format!("{LIB}type Unary = fn(i32) -> i32\nlet OPS: Unary[3] = {{double, inc}}\nfn main() -> i64 {{\n    let r = OPS[2](1)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3008") && said.contains("`OPS[2]`"), "{said}");
}

#[test]
fn a_module_level_function_value_computed_by_a_call_is_refused() {
    let said = refused(
        "global-call",
        &format!("{LIB}let H: fn(i32) -> i32 = pick(true)\nfn main() -> i64 {{\n    let r = H(1)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3003") && said.contains("`H`"), "{said}");
}

// ---- signatures ------------------------------------------------------------------------------

#[test]
fn a_lambda_of_another_signature_is_refused_showing_both() {
    let said = refused("sig-lambda", &with_lib("    let r = apply(a[0:3], fn(x: i64) -> i64 => x)\n    r as i64\n"));
    assert!(said.contains("E3006") && said.contains("fn(i64) -> i64") && said.contains("fn(i32) -> i32"), "{said}");
}

#[test]
fn a_named_function_of_another_arity_is_refused_showing_both() {
    let said = refused(
        "sig-arity",
        &format!("{LIB}fn add(x: i32, y: i32) -> i32 {{\n    x + y\n}}\nfn main() -> i64 {{\n    let a: i32[3] = {{1, 2, 3}}\n    let r = apply(a[0:3], add)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3006") && said.contains("fn(i32, i32) -> i32") && said.contains("fn(i32) -> i32"), "{said}");
}

#[test]
fn a_struct_field_of_function_type_refuses_another_signature() {
    let said = refused(
        "sig-field",
        &format!("{LIB}fn add(x: i32, y: i32) -> i32 {{\n    x + y\n}}\nstruct Op {{ f: fn(i32) -> i32, k: i32 }}\nfn main() -> i64 {{\n    let o = Op {{ f: add, k: 4 }}\n    let r = o.f(1)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3006") && said.contains("fn(i32, i32) -> i32"), "{said}");
}

#[test]
fn a_function_value_is_not_a_number() {
    let said = refused("not-a-number", &with_lib("    let f = pick(true)\n    let n = f + 1\n    n as i64\n"));
    assert!(said.contains("E3006") && said.contains("`f`"), "{said}");
}

// ---- the analyses see through the callback ---------------------------------------------------

fn heap() -> String {
    format!("include \"{}/../lib/x86_64/linux/heap.snd\"\n", env!("CARGO_MANIFEST_DIR"))
}

const POINT: &str = "struct Point { x: i64, y: i64 }\nfn with(p: *Point, f: fn(*Point) -> i64) -> i64 {\n    f(p)\n}\n";

#[test]
fn a_callback_that_frees_what_it_was_given_is_no_leak_for_the_caller() {
    let src = format!(
        "{}{POINT}fn main() -> i64 {{\n    let p: *Point\n    p.x = 7\n    with(p, fn(q: *Point) -> i64 {{\n        let v = q.x\n        free(q)\n        v\n    }})\n}}\n",
        heap()
    );
    assert_eq!(exit_of("free-in-callback", &src), 7);
}

#[test]
fn a_callback_that_only_reads_leaves_the_free_to_the_caller() {
    let src = format!(
        "{}{POINT}fn make() -> *Point {{\n    let p: *Point\n    p.x = 7\n    p\n}}\nfn main() -> i64 {{\n    let p: *Point = make()\n    let r = with(p, fn(q: *Point) -> i64 => q.x)\n    free(p)\n    r\n}}\n",
        heap()
    );
    assert_eq!(exit_of("read-in-callback", &src), 7);
}

const TICKET: &str = "linear type Ticket\nfn close_fd(t: Ticket) -> i64 {\n    t\n}\nfn settle_with(t: Ticket, f: fn(Ticket) -> i64) -> i64 {\n    f(t)\n}\n";

#[test]
fn a_linear_value_handed_to_a_callback_is_settled_by_the_callback() {
    let src = format!("{TICKET}fn main() -> i64 {{\n    let t: Ticket = 42\n    settle_with(t, fn(u: Ticket) -> i64 => close_fd(u))\n}}\n");
    assert_eq!(exit_of("linear-settled", &src), 42);
}

#[test]
fn a_callback_that_drops_a_linear_value_is_refused() {
    let said = refused(
        "linear-dropped",
        &format!("{TICKET}fn main() -> i64 {{\n    let t: Ticket = 42\n    settle_with(t, fn(u: Ticket) -> i64 => 0)\n}}\n"),
    );
    assert!(said.contains("`u`"), "{said}");
}

#[test]
fn a_linear_value_used_again_after_the_callback_took_it_is_refused() {
    let said = refused(
        "linear-twice",
        &format!("{TICKET}fn main() -> i64 {{\n    let t: Ticket = 42\n    let r = settle_with(t, fn(u: Ticket) -> i64 => close_fd(u))\n    close_fd(t) + r\n}}\n"),
    );
    assert!(said.contains("`t`"), "{said}");
}

#[test]
fn two_threads_writing_through_callbacks_are_a_race() {
    let said = refused(
        "race",
        "fn call(f: fn(i64[]) -> i64, s: i64[]) -> i64 {\n    f(s)\n}\nfn run(s: i64[]) -> i64 {\n    spawn call(fn(t: i64[]) -> i64 {\n        t[0] = 1\n        0\n    }, s)\n    spawn call(fn(t: i64[]) -> i64 {\n        t[0] = 2\n        0\n    }, s)\n    0\n}\nfn main() -> i64 {\n    let c: i64[4]\n    run(c[0:4])\n    0\n}\n",
    );
    assert!(said.contains("`s`") && said.contains("`run`"), "{said}");
}

#[test]
fn the_effects_of_a_callback_reach_the_function_that_calls_it() {
    let said = refused(
        "effects-static",
        "unsafe\nfn run(f: fn() -> i64) -> i64 effects [] {\n    f()\n}\nfn main() -> i64 {\n    run(fn() -> i64 { syscall(39) })\n}\n",
    );
    assert!(said.contains("E2601"), "{said}");
}

#[test]
fn a_callback_known_only_at_run_time_carries_every_effect_it_might_have() {
    let said = refused(
        "effects-dynamic",
        "unsafe\nfn noisy() -> i64 {\n    syscall(39)\n}\nfn calm() -> i64 {\n    1\n}\nfn choose(b: bool) -> fn() -> i64 {\n    if b {\n        return calm\n    }\n    return noisy\n}\nfn run(f: fn() -> i64) -> i64 effects [] {\n    f()\n}\nfn main() -> i64 {\n    run(choose(true))\n}\n",
    );
    assert!(said.contains("E2601"), "{said}");
}

#[test]
fn a_module_level_table_of_functions_is_not_handed_on_whole() {
    let said = refused(
        "global-table-whole",
        &format!("{LIB}type Unary = fn(i32) -> i32\nlet OPS: Unary[2] = {{double, inc}}\nfn first(t: Unary[]) -> i32 {{\n    t[0](1)\n}}\nfn main() -> i64 {{\n    let r = first(OPS)\n    r as i64\n}}\n"),
    );
    assert!(said.contains("E3003") && said.contains("`OPS`"), "{said}");
}

// ---- AArch64 parity --------------------------------------------------------------------------

const PARITY_LIB: &str = "fn apply(xs: i32[], f: fn(i32) -> i32) -> i32 {\n    let mut s: i32 = 0\n    for x in xs {\n        s = s + f(x)\n    }\n    s\n}\nfn double(x: i32) -> i32 {\n    x * 2\n}\nfn inc(x: i32) -> i32 {\n    x + 1\n}\nfn pick(twice: bool) -> fn(i32) -> i32 {\n    if twice {\n        return double\n    }\n    return inc\n}\nfn tripler() -> fn(i32) -> i32 {\n    return fn(x: i32) -> i32 => x * 3\n}\nstruct Op { f: fn(i32) -> i32, k: i32 }\ntype Unary = fn(i32) -> i32\npub fn form1() -> i64 {\n    let a: i32[3] = {1, 2, 3}\n    let r = apply(a[0:3], fn(x: i32) -> i32 { x * 2 })\n    r as i64\n}\npub fn form2() -> i64 {\n    let a: i32[3] = {1, 2, 3}\n    let k: i32 = 5\n    let f = fn(x: i32) -> i32 => x * k\n    let r = apply(a[0:3], f)\n    r as i64\n}\npub fn form3() -> i64 {\n    let a: i32[3] = {1, 2, 3}\n    let r = apply(a[0:3], double)\n    r as i64\n}\npub fn form4() -> i64 {\n    let a: i32[3] = {1, 2, 3}\n    let f = pick(false)\n    let r = apply(a[0:3], f) + f(1)\n    r as i64\n}\npub fn form5() -> i64 {\n    let t = tripler()\n    let r = t(14)\n    r as i64\n}\npub fn stored() -> i64 {\n    let o = Op { f: double, k: 4 }\n    let ops: Unary[2] = {double, inc}\n    let r = o.f(o.k) + ops[1](5)\n    r as i64\n}\nlet TWICE: Unary = double\nlet OPS: Unary[2] = {double, inc}\npub fn globals() -> i64 {\n    let r = TWICE(5) + OPS[1](10)\n    r as i64\n}\n";

const PARITY_HOST: &str = "#include <stdio.h>\ntypedef long long i64;\ni64 form1(void), form2(void), form3(void), form4(void), form5(void), stored(void), globals(void);\nint main(void) {\n  printf(\"%lld %lld %lld %lld %lld %lld %lld\\n\", form1(), form2(), form3(), form4(), form5(), stored(), globals());\n  return 0;\n}\n";

fn ok(c: &mut Command) -> String {
    let r = c.output().unwrap_or_else(|e| panic!("{c:?}: {e}"));
    assert!(r.status.success(), "{c:?}: {}{}", String::from_utf8_lossy(&r.stderr), String::from_utf8_lossy(&r.stdout));
    String::from_utf8(r.stdout).unwrap()
}

#[test]
#[ignore = "needs an AArch64 cc and qemu-user"]
fn every_form_gives_the_same_answers_on_both_architectures() {
    let dir = case_dir("a64-parity");
    std::fs::write(dir.join("lib.snd"), PARITY_LIB).unwrap();
    std::fs::write(dir.join("host.c"), PARITY_HOST).unwrap();
    let sondc = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sondc"));
        c.current_dir(&dir).env("SONDC_AARCH64_CC", "aarch64-linux-gnu-gcc");
        c
    };
    ok(sondc().args(["lib.snd", "--object", "-o", "x86.o"]));
    ok(sondc().args(["lib.snd", "--object", "--target", "aarch64", "-o", "arm.o"]));
    ok(Command::new("cc").current_dir(&dir).args(["host.c", "x86.o", "-o", "x86"]));
    ok(Command::new("aarch64-linux-gnu-gcc").current_dir(&dir).args(["-static", "host.c", "arm.o", "-o", "arm"]));
    let x86 = ok(&mut Command::new(dir.join("x86")));
    assert_eq!(x86, "12 30 12 11 42 14 21\n");
    let arm = ok(Command::new("qemu-aarch64-static").current_dir(&dir).arg("./arm"));
    assert_eq!(arm, x86);
}

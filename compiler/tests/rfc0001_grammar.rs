// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0001: the grammar items beyond the first implemented surface, each through the real driver.

use std::path::PathBuf;
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("rfc0001-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

/// Compiles `src`; on success returns the binary path, on failure what sondc said.
fn compile(case: &str, src: &str) -> Result<PathBuf, String> {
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
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    if out.status.success() { Ok(bin) } else { Err(said) }
}

/// Compiles and runs `src`: its exit status and its standard output.
fn run(case: &str, src: &str) -> (i32, String) {
    let bin = compile(case, src).unwrap_or_else(|said| panic!("`{case}` must compile, but sondc said:\n{said}"));
    let out = Command::new(&bin).output().expect("the program must run");
    (out.status.code().expect("an exit code"), String::from_utf8_lossy(&out.stdout).into_owned())
}

fn refused(case: &str, src: &str) -> String {
    match compile(case, src) {
        Ok(_) => panic!("`{case}` must NOT compile, but sondc accepted it"),
        Err(said) => said,
    }
}

// ── §3.2 block comments ────────────────────────────────────────────────────────────────────────

#[test]
fn block_comments_sit_where_a_space_may_and_span_lines() {
    let src = "/* A program\n   with a header comment. */\nfn main() -> i64 {\n    let x = 40 /* forty */ + 2\n    /* a line\n       of its own */\n    x\n}\n";
    assert_eq!(run("block-comment", src).0, 42);
}

#[test]
fn an_unterminated_block_comment_names_its_line() {
    let said = refused("block-comment-open", "fn main() -> i64 {\n    0\n}\n/* the end\n");
    assert!(said.contains("unterminated block comment"), "{said}");
    assert!(said.contains("line 4") || said.contains(":4:"), "the line it opens on: {said}");
}

// ── §3.5 triple-quoted strings ─────────────────────────────────────────────────────────────────

#[test]
fn a_triple_quoted_string_keeps_its_lines_and_quotes() {
    let src = "fn main() -> i64 {\n    print(\"\"\"one \"two\"\nthree\n\"\"\")\n    0\n}\n";
    let (code, out) = run("triple", src);
    assert_eq!(code, 0);
    assert_eq!(out, "one \"two\"\nthree\n");
}

// ── §3.5 the unit value `()` ───────────────────────────────────────────────────────────────────

#[test]
fn unit_is_a_return_type_a_return_value_and_a_last_line() {
    let src = "fn say() -> () {\n    print(\"a\")\n    ()\n}\nfn early(x: i64) -> () {\n    if x > 0 { return () }\n    print(\"b\")\n}\nfn main() -> i64 {\n    say()\n    early(1)\n    early(0)\n    7\n}\n";
    let (code, out) = run("unit", src);
    assert_eq!((code, out.as_str()), (7, "ab"));
}

#[test]
fn unit_cannot_be_bound_to_a_name() {
    let said = refused("unit-let", "fn main() -> i64 {\n    let u = ()\n    0\n}\n");
    assert!(said.contains("`()` is the unit value"), "{said}");
}

// ── §4.16 `++` ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn plus_plus_joins_string_literals_across_lines() {
    let src = "fn main() -> i64 {\n    print(\"ab\" ++\n          \"cd\" ++ \"\\n\")\n    0\n}\n";
    assert_eq!(run("concat-str", src).1, "abcd\n");
}

#[test]
fn plus_plus_joins_list_literals_of_a_table() {
    let src = "let T: i64[3] = {1, 2} ++\n    {39}\nfn main() -> i64 {\n    T[0] + T[1] + T[2]\n}\n";
    assert_eq!(run("concat-list", src).0, 42);
}

#[test]
fn plus_plus_on_runtime_values_is_refused() {
    let said = refused("concat-var", "fn f(a: i64, b: i64) -> i64 {\n    a ++ b\n}\nfn main() -> i64 { f(1, 2) }\n");
    assert!(said.contains("`++` joins two string literals or two list literals"), "{said}");
}

#[test]
fn the_three_part_for_still_steps_with_plus_plus() {
    let src = "fn main() -> i64 {\n    let mut s = 0\n    for let mut i = 0; i < 5; i++ { s = s + i }\n    s\n}\n";
    assert_eq!(run("for-step", src).0, 10);
}

// ── §4.8 type aliases with an invariant ────────────────────────────────────────────────────────

const PERCENT: &str = "type Percent = i64 where self >= 0 && self <= 100\n";

#[test]
fn an_alias_without_a_predicate_is_the_type_it_names() {
    let src = "fn twice(x: Id) -> Id {\n    x * 2\n}\ntype Id = i64\nfn main() -> i64 {\n    let a: Id = 21\n    twice(a)\n}\n";
    assert_eq!(run("alias-plain", src).0, 42);
}

#[test]
fn a_refined_parameter_holds_inside_and_is_owed_by_the_caller() {
    let ok = format!("{PERCENT}fn half(p: Percent) -> i64 {{\n    p / 2\n}}\nfn main() -> i64 {{\n    half(84)\n}}\n");
    assert_eq!(run("alias-param", &ok).0, 42);
    let bad = format!("{PERCENT}fn half(p: Percent) -> i64 {{\n    p / 2\n}}\nfn main() -> i64 {{\n    half(200)\n}}\n");
    let said = refused("alias-param-bad", &bad);
    assert!(said.contains("half"), "the call that breaks the invariant: {said}");
}

#[test]
fn a_refined_let_must_prove_its_value() {
    let ok = format!("{PERCENT}fn main() -> i64 {{\n    let p: Percent = 42\n    p\n}}\n");
    assert_eq!(run("alias-let", &ok).0, 42);
    let bad = format!("{PERCENT}fn main() -> i64 {{\n    let p: Percent = 150\n    p\n}}\n");
    let said = refused("alias-let-bad", &bad);
    assert!(said.contains("refinement"), "{said}");
}

#[test]
fn a_refined_result_is_a_postcondition() {
    let ok = format!(
        "{PERCENT}fn clamp(x: i64) -> Percent {{\n    if x > 100 {{ 100 }} else if x < 0 {{ 0 }} else {{ x }}\n}}\nfn main() -> i64 {{\n    clamp(500) - 58\n}}\n"
    );
    assert_eq!(run("alias-ret", &ok).0, 42);
    let bad = format!("{PERCENT}fn id(x: i64) -> Percent {{\n    x\n}}\nfn main() -> i64 {{\n    id(4)\n}}\n");
    let said = refused("alias-ret-bad", &bad);
    assert!(said.contains("`id`") && said.contains("postcondition"), "{said}");
}

#[test]
fn an_alias_of_an_alias_carries_both_predicates() {
    let src = format!("type Small = Percent where self < 50\n{PERCENT}fn main() -> i64 {{\n    let s: Small = 70\n    s\n}}\n");
    let said = refused("alias-chain", &src);
    assert!(said.contains("refinement"), "{said}");
    let src = format!("type Small = Percent where self < 50\n{PERCENT}fn main() -> i64 {{\n    let s: Small = -1\n    s\n}}\n");
    refused("alias-chain-lower", &src);
}

#[test]
fn a_refined_alias_where_no_value_carries_it_is_refused() {
    let said = refused("alias-in-ptr", &format!("{PERCENT}fn f(p: *Percent) -> i64 {{\n    0\n}}\nfn main() -> i64 {{\n    0\n}}\n"));
    assert!(said.contains("Percent"), "{said}");
    let said = refused("alias-in-field", &format!("{PERCENT}struct S {{\n    p: Percent\n}}\nfn main() -> i64 {{\n    0\n}}\n"));
    assert!(said.contains("Percent"), "{said}");
}

#[test]
fn an_alias_that_names_itself_is_refused() {
    let said = refused("alias-cycle", "type A = B\ntype B = A\nfn main() -> i64 {\n    0\n}\n");
    assert!(said.contains("names itself"), "{said}");
}

// ── §4.18 `old(e)` in a postcondition ──────────────────────────────────────────────────────────

const BUMP: &str = "fn bump(x: i64) -> (r: i64)\n    ensures { r == old(x) + 1 } {\n    x = x + 1\n    x\n}\n";

#[test]
fn old_is_the_value_a_parameter_came_in_with() {
    let src = format!("{BUMP}fn main() -> i64 {{\n    bump(41)\n}}\n");
    assert_eq!(run("old-param", &src).0, 42);
}

#[test]
fn a_postcondition_that_confuses_old_and_new_is_refused() {
    let src = "fn bump(x: i64) -> (r: i64)\n    ensures { r == old(x) } {\n    x = x + 1\n    x\n}\nfn main() -> i64 {\n    bump(1)\n}\n";
    let said = refused("old-wrong", src);
    assert!(said.contains("bump") && said.contains("postcondition"), "{said}");
}

#[test]
fn a_caller_knows_what_old_promised() {
    // `twice_bumped` is proven only if each call to `bump` says its result is ITS argument plus one.
    let src = format!(
        "{BUMP}fn twice_bumped(y: i64) -> (r: i64)\n    ensures {{ r == y + 2 }} {{\n    let a = bump(y)\n    bump(a)\n}}\nfn main() -> i64 {{\n    twice_bumped(40)\n}}\n"
    );
    assert_eq!(run("old-caller", &src).0, 42);
}

#[test]
fn old_belongs_to_ensures_and_takes_no_call() {
    let said = refused("old-requires", "fn f(x: i64) -> i64\n    requires { old(x) > 0 } {\n    x\n}\nfn main() -> i64 {\n    f(1)\n}\n");
    assert!(said.contains("`old(..)` is written in an `ensures`"), "{said}");
    let said = refused(
        "old-call",
        "fn g(x: i64) -> i64 {\n    x\n}\nfn f(x: i64) -> (r: i64)\n    ensures { r == old(g(x)) } {\n    x\n}\nfn main() -> i64 {\n    f(1)\n}\n",
    );
    assert!(said.contains("cannot hold a call"), "{said}");
}

// ── §4.5 quantifiers over a range known when the program is read ──────────────────────────────

#[test]
fn forall_holds_for_every_value_of_its_range() {
    let src = "let N = 3\nfn above(k: i64) -> (r: i64)\n    requires { k < 1000 }\n    ensures { forall(i in 0..N): r > k + i } {\n    k + 3\n}\nfn main() -> i64 {\n    above(39)\n}\n";
    assert_eq!(run("forall", src).0, 42);
    let bad = "fn above(k: i64) -> (r: i64)\n    requires { k < 1000 }\n    ensures { forall(i in 0..4): r > k + i } {\n    k + 3\n}\nfn main() -> i64 {\n    above(39)\n}\n";
    let said = refused("forall-bad", bad);
    assert!(said.contains("above") && said.contains("postcondition"), "{said}");
}

#[test]
fn exists_holds_when_one_value_of_its_range_does() {
    let src = "fn near(k: i64) -> (r: i64)\n    ensures { exists(i in 0..5): r == k + i } {\n    k + 3\n}\nfn main() -> i64 {\n    near(39)\n}\n";
    assert_eq!(run("exists", src).0, 42);
    let bad = "fn near(k: i64) -> (r: i64)\n    ensures { exists(i in 0..3): r == k + i } {\n    k + 3\n}\nfn main() -> i64 {\n    near(39)\n}\n";
    let said = refused("exists-bad", bad);
    assert!(said.contains("near") && said.contains("alternative"), "{said}");
}

#[test]
fn a_forall_precondition_is_owed_by_every_caller() {
    let def = "fn f(a: i64) -> (r: i64)\n    requires { forall(i in 0..2): a > i }\n    ensures { r > 1 } {\n    a\n}\n";
    assert_eq!(run("forall-req", &format!("{def}fn main() -> i64 {{\n    f(42)\n}}\n")).0, 42);
    let said = refused("forall-req-bad", &format!("{def}fn main() -> i64 {{\n    f(1)\n}}\n"));
    assert!(said.contains("precondition"), "{said}");
}

#[test]
fn a_quantifier_over_a_run_time_range_is_refused() {
    let src = "fn f(k: i64) -> (r: i64)\n    ensures { forall(i in 0..k): r > i } {\n    k\n}\nfn main() -> i64 {\n    f(1)\n}\n";
    let said = refused("forall-runtime", src);
    assert!(said.contains("known when the program is read"), "{said}");
}

#[test]
fn a_function_named_exists_is_still_called() {
    let src = "fn exists(x: i64) -> i64 {\n    x + 1\n}\nfn main() -> i64 {\n    exists(41)\n}\n";
    assert_eq!(run("exists-fn", src).0, 42);
}

// ── §4.11 lemmas ───────────────────────────────────────────────────────────────────────────────

const LEMMA: &str = "lemma above_both(a: i64, b: i64, m: i64)\n    requires { m >= a; m >= b; a > 0 }\n    ensures { m > 0 }\n";

#[test]
fn a_lemma_is_proven_once_and_called_for_its_fact() {
    let src = format!(
        "{LEMMA}fn biggest(a: i64, b: i64) -> (r: i64)\n    requires {{ a > 0 }}\n    ensures {{ r > 0 }} {{\n    let m = if a > b {{ a }} else {{ b }}\n    above_both(a, b, m)\n    m\n}}\nfn main() -> i64 {{\n    biggest(42, 7)\n}}\n"
    );
    assert_eq!(run("lemma", &src).0, 42);
}

#[test]
fn a_lemma_that_does_not_follow_is_refused() {
    let src = "lemma wrong(a: i64)\n    requires { a > 0 }\n    ensures { a > 1 }\nfn main() -> i64 {\n    0\n}\n";
    let said = refused("lemma-wrong", src);
    assert!(said.contains("`wrong`") && said.contains("postcondition"), "{said}");
}

#[test]
fn a_lemma_owes_its_requires_where_it_is_called() {
    let src = format!("{LEMMA}fn main() -> i64 {{\n    above_both(0, 0, 0)\n    0\n}}\n");
    let said = refused("lemma-call-bad", &src);
    assert!(said.contains("above_both") && said.contains("precondition"), "{said}");
}

#[test]
fn a_lemma_returns_nothing_and_states_something() {
    let said = refused("lemma-ret", "lemma l(a: i64) -> i64\n    ensures { a == a }\nfn main() -> i64 {\n    0\n}\n");
    assert!(said.contains("returns nothing"), "{said}");
    let said = refused("lemma-empty", "lemma l(a: i64) {\n}\nfn main() -> i64 {\n    0\n}\n");
    assert!(said.contains("needs an `ensures`"), "{said}");
}

// ── §4.17 `Result` and `?` ─────────────────────────────────────────────────────────────────────

const RESULT: &str = "enum Result<T, E> { Ok(T), Err(E) }\nfn half(n: i64) -> Result<i64, i64> {\n    if n % 2 == 0 { Ok(n / 2) } else { Err(n) }\n}\n";

#[test]
fn question_mark_takes_the_ok_value_and_passes_the_error_up() {
    let src = format!(
        "{RESULT}fn quarter(n: i64) -> Result<i64, i64> {{\n    let h = half(n)?\n    let q = half(h)?\n    Ok(q)\n}}\nfn main() -> i64 {{\n    let a: i64 = match quarter(168) {{ Ok(v) => v, Err(e) => 0 - e }}\n    let b: i64 = match quarter(6) {{ Ok(v) => 100, Err(e) => e }}\n    a + b\n}}\n"
    );
    // quarter(168) = 42; quarter(6): half(6) = 3, half(3) fails with 3.
    assert_eq!(run("question", &src).0, 45);
}

#[test]
fn question_mark_outside_a_function_returning_result_is_refused() {
    let src = format!("{RESULT}fn main() -> i64 {{\n    let h = half(4)?\n    h\n}}\n");
    let said = refused("question-not-result", &src);
    assert!(said.contains("must return a `Result<T, E>`"), "{said}");
}

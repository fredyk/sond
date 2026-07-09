// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0022 phase 1: `money<C>` is a type of its own. The currency is part of the type, the value
//! is an integer of the currency's minor units, and a literal is written `12.34 EUR` with exactly
//! as many fraction digits as ISO 4217 gives the currency (0 for JPY, 2 for EUR, 3 for KWD, 4 for
//! CLF).
//!
//! Allowed: `+`, `-` and the six comparisons between two amounts of the SAME currency, `*` by an
//! integer, unary `-`. Refused, each with its RFC-0022 code: mixing currencies (E2201), mixing an
//! amount with a plain number (E2202), dividing without a rounding mode (E2203), an operation an
//! amount has no meaning for (E2204), any implicit conversion between an amount and a number
//! (E2205), `as money<C>` (E2206), a literal whose digits do not match the currency (E2207), an
//! unknown currency (E2208), a literal out of range (E2209) and `money_from_minor` with no
//! `money<C>` destination (E2210). The bridges are the explicit `money_minor(m)` and
//! `money_from_minor(n)`.
//!
//! Every case goes through the real `sondc` binary, and the accepted ones are RUN: the exit code
//! proves the arithmetic happened on minor units.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("money-type-{}-{}", std::process::id(), case));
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
fn run_sondc(entry: &Path, out_bin: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(out_bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    (out.status.success(), said)
}

/// Compiles `src`, which must be accepted, runs it and returns its exit code.
fn exit_code_of(kind: &str, src: &str) -> i32 {
    let dir = case_dir(kind);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let (ok, said) = run_sondc(&entry, &bin);
    assert!(ok, "`{kind}` must compile, but sondc refused it:\n{said}\n--- source:\n{src}");
    let out = Command::new(&bin).output().expect("the compiled program must run");
    out.status.code().expect("the program must exit, not die on a signal")
}

/// Compiles `src`, which must be refused, and checks that the refusal carries `code` and every
/// string in `hints`.
fn assert_refused(kind: &str, src: &str, code: &str, hints: &[&str]) {
    let dir = case_dir(kind);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let (ok, said) = run_sondc(&entry, &bin);
    assert!(!ok, "`{kind}` must NOT compile, but sondc accepted it\n--- source:\n{src}");
    assert!(said.contains(code), "`{kind}`: the refusal must carry {code}, got: {said}");
    for h in hints {
        assert!(said.contains(h), "`{kind}`: the refusal must mention `{h}`, got: {said}");
    }
}

/// `body` as the body of `fn main() -> i64`, after `decls`.
fn prog(decls: &str, body: &str) -> String {
    format!("{decls}\nfn main() -> i64 {{\n{body}\n}}\n")
}

// ── accepted, and run ────────────────────────────────────────────────────────────────────────

#[test]
fn same_currency_addition_works_on_minor_units() {
    let src = prog(
        "",
        "    let a = 12.34 EUR\n    let b = 0.66 EUR\n    money_minor(a + b) - 1258",
    );
    assert_eq!(exit_code_of("add", &src), 42);
}

#[test]
fn same_currency_subtraction_and_the_six_comparisons_work() {
    let src = prog(
        "",
        "    let a = 10.00 EUR\n    let b = 2.50 EUR\n    let c = a - b\n    if c > b && a >= a && b < a && b <= c && a != b && a == 10.00 EUR && money_minor(c) == 750 { 42 } else { 1 }",
    );
    assert_eq!(exit_code_of("sub-cmp", &src), 42);
}

#[test]
fn each_currency_takes_its_own_number_of_minor_digits() {
    // JPY 0, KWD 3, CLF 4, and an integer EUR literal is whole euros.
    let src = prog(
        "",
        "    let total = money_minor(500 JPY) + money_minor(1.234 KWD) + money_minor(1.2345 CLF) + money_minor(12 EUR)\n    if total == 15279 { 42 } else { 1 }",
    );
    assert_eq!(exit_code_of("exponents", &src), 42);
}

#[test]
fn an_amount_times_an_integer_is_an_amount_on_either_side() {
    let src = prog(
        "",
        "    let p = 2.50 EUR\n    let a = p * 3\n    let b = 3 * p\n    if a == b && money_minor(a) == 750 { 42 } else { 1 }",
    );
    assert_eq!(exit_code_of("mul-int", &src), 42);
}

#[test]
fn amounts_cross_parameters_returns_and_struct_fields_of_their_currency() {
    let src = prog(
        "struct Line { price: money<EUR>, qty: i64 }\nfn line_total(l: Line) -> money<EUR> { l.price * l.qty }\nfn add(a: money<EUR>, b: money<EUR>) -> money<EUR> { a + b }",
        "    let l = Line { price: 1.25 EUR, qty: 4 }\n    let t = add(line_total(l), 0.10 EUR)\n    if money_minor(t) == 510 { 42 } else { 1 }",
    );
    assert_eq!(exit_code_of("params-fields", &src), 42);
}

#[test]
fn money_from_minor_takes_its_currency_from_the_destination() {
    let src = prog(
        "fn price() -> money<USD> { money_from_minor(1999) }",
        "    let m: money<USD> = money_from_minor(1999)\n    if m == 19.99 USD && price() == m { 42 } else { 1 }",
    );
    assert_eq!(exit_code_of("from-minor", &src), 42);
}

#[test]
fn a_negative_literal_is_a_negative_amount() {
    let src = prog(
        "",
        "    let m = -3.50 EUR\n    if money_minor(m) == -350 && m < 0.00 EUR { 42 } else { 1 }",
    );
    assert_eq!(exit_code_of("negative", &src), 42);
}

#[test]
fn a_currency_code_is_not_reserved_outside_a_literal() {
    // `EUR` after a number is a literal only when the code is in the ISO table; any other name
    // there keeps its old meaning, and an identifier spelled like a code is still a name.
    let src = prog("", "    let EUR = 40\n    EUR + 2");
    assert_eq!(exit_code_of("code-as-name", &src), 42);
}

// ── refused ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn adding_two_currencies_is_refused() {
    assert_refused(
        "mix-add",
        &prog("", "    let a = 1.00 EUR\n    let b = 1.00 USD\n    let c = a + b\n    0"),
        "E2201",
        &["money<EUR>", "money<USD>", "convert"],
    );
}

#[test]
fn comparing_two_currencies_is_refused() {
    assert_refused(
        "mix-cmp",
        &prog("", "    if 1.00 EUR == 1.00 USD { 1 } else { 0 }"),
        "E2201",
        &["money<EUR>", "money<USD>"],
    );
}

#[test]
fn an_amount_of_another_currency_is_refused_as_an_argument_and_as_a_return() {
    assert_refused(
        "mix-arg",
        &prog("fn pay(a: money<EUR>) -> i64 { 0 }", "    pay(5.00 USD)"),
        "E2201",
        &["pay", "money<USD>"],
    );
    assert_refused(
        "mix-ret",
        &prog("fn fee() -> money<EUR> { 1.00 GBP }", "    0"),
        "E2201",
        &["fee", "money<GBP>"],
    );
}

#[test]
fn adding_an_integer_or_a_decimal_to_an_amount_is_refused() {
    assert_refused(
        "plus-int",
        &prog("", "    let c = 1.00 EUR + 1\n    0"),
        "E2202",
        &["1.00 EUR"],
    );
    assert_refused(
        "plus-dec",
        &prog("", "    let c = 1.00 EUR + 1.5\n    0"),
        "E2202",
        &[],
    );
}

#[test]
fn comparing_an_amount_with_a_bare_number_is_refused() {
    assert_refused(
        "cmp-int",
        &prog("", "    if 1.00 EUR > 0 { 1 } else { 0 }"),
        "E2202",
        &["0.00 EUR"],
    );
}

#[test]
fn dividing_an_amount_without_a_rounding_mode_is_refused() {
    assert_refused(
        "div",
        &prog("", "    let c = 10.00 EUR / 3\n    0"),
        "E2203",
        &["rounding", "money_allocate"],
    );
    assert_refused(
        "mod",
        &prog("", "    let c = 10.00 EUR % 3\n    0"),
        "E2203",
        &[],
    );
}

#[test]
fn an_amount_times_an_amount_is_refused() {
    assert_refused(
        "mul-money",
        &prog("", "    let c = 2.00 EUR * 3.00 EUR\n    0"),
        "E2204",
        &[],
    );
}

#[test]
fn no_implicit_conversion_between_an_amount_and_an_integer() {
    assert_refused(
        "money-to-int",
        &prog("", "    let n: i64 = 1.00 EUR\n    0"),
        "E2205",
        &["money_minor"],
    );
    assert_refused(
        "int-to-money",
        &prog("", "    let m: money<EUR> = 100\n    0"),
        "E2205",
        &["money_from_minor", "1.00 EUR"],
    );
    assert_refused(
        "money-as-int",
        &prog("", "    let m = 1.00 EUR\n    m as i64"),
        "E2205",
        &["money_minor"],
    );
}

#[test]
fn as_money_is_refused() {
    assert_refused(
        "as-money",
        &prog("", "    let m = 5 as money<EUR>\n    0"),
        "E2206",
        &["money_from_minor"],
    );
}

#[test]
fn a_literal_must_have_exactly_the_currency_s_minor_digits() {
    assert_refused("one-digit", &prog("", "    let m = 12.3 EUR\n    0"), "E2207", &["EUR", "2"]);
    assert_refused("three-digits", &prog("", "    let m = 12.345 EUR\n    0"), "E2207", &["EUR"]);
    assert_refused("yen-fraction", &prog("", "    let m = 5.0 JPY\n    0"), "E2207", &["JPY", "0"]);
}

#[test]
fn an_unknown_currency_is_refused_in_a_type() {
    assert_refused(
        "unknown-type",
        &prog("fn f(a: money<XYZ>) -> i64 { 0 }", "    0"),
        "E2208",
        &["XYZ", "ISO 4217"],
    );
}

#[test]
fn a_literal_past_the_range_of_minor_units_is_refused() {
    assert_refused(
        "overflow",
        &prog("", "    let m = 92233720368547758.08 EUR\n    0"),
        "E2209",
        &["EUR"],
    );
}

#[test]
fn money_from_minor_needs_a_money_destination() {
    assert_refused(
        "from-minor-untyped",
        &prog("", "    let m = money_from_minor(5)\n    0"),
        "E2210",
        &["money<"],
    );
    assert_refused(
        "from-minor-into-int",
        &prog("", "    let n: i64 = money_from_minor(5)\n    0"),
        "E2210",
        &[],
    );
}

// ── phase A1b: `+ - *` and unary `-` on an amount trap on overflow, never wrap ─────────────

/// Compiles `src`, which must be accepted, runs it and checks that it was stopped by the trap
/// (SIGILL from `ud2` on x86-64) instead of exiting with a wrapped value.
fn assert_traps(kind: &str, src: &str) {
    use std::os::unix::process::ExitStatusExt;
    let dir = case_dir(kind);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let (ok, said) = run_sondc(&entry, &bin);
    assert!(ok, "`{kind}` must compile, but sondc refused it:\n{said}\n--- source:\n{src}");
    let out = Command::new(&bin).output().expect("the compiled program must run");
    assert_eq!(
        out.status.signal(),
        Some(4),
        "`{kind}` must be stopped by the overflow trap (SIGILL), but it ended with {:?}\n--- source:\n{src}",
        out.status
    );
}

const MONEY_MAX: &str = "money_from_minor(9223372036854775807)";
const MONEY_MIN: &str = "money_from_minor(0 - 9223372036854775807 - 1)";

#[test]
fn an_addition_past_the_largest_amount_traps() {
    let src = prog(
        "fn add(a: money<EUR>, b: money<EUR>) -> money<EUR> { a + b }",
        &format!("    let m: money<EUR> = {MONEY_MAX}\n    let s = add(m, 0.01 EUR)\n    if s < m {{ 1 }} else {{ 2 }}"),
    );
    assert_traps("add-overflow", &src);
}

#[test]
fn a_subtraction_past_the_smallest_amount_traps() {
    let src = prog(
        "fn sub(a: money<EUR>, b: money<EUR>) -> money<EUR> { a - b }",
        &format!("    let m: money<EUR> = {MONEY_MIN}\n    let s = sub(m, 0.01 EUR)\n    if s > m {{ 1 }} else {{ 2 }}"),
    );
    assert_traps("sub-overflow", &src);
}

#[test]
fn a_multiplication_past_the_largest_amount_traps() {
    let src = prog(
        "fn times(a: money<EUR>, k: i64) -> money<EUR> { a * k }",
        "    let m: money<EUR> = money_from_minor(4611686018427387904)\n    let s = times(m, 2)\n    if s < m { 1 } else { 2 }",
    );
    assert_traps("mul-overflow", &src);
}

#[test]
fn negating_the_smallest_amount_traps() {
    let src = prog(
        "fn neg(a: money<EUR>) -> money<EUR> { -a }",
        &format!("    let m: money<EUR> = {MONEY_MIN}\n    let s = neg(m)\n    if s < 0.00 EUR {{ 1 }} else {{ 2 }}"),
    );
    assert_traps("neg-overflow", &src);
}

#[test]
fn a_wrapping_function_does_not_make_money_wrap() {
    let src = prog(
        "wrapping fn add(a: money<EUR>, b: money<EUR>) -> money<EUR> { a + b }",
        &format!("    let m: money<EUR> = {MONEY_MAX}\n    let s = add(m, 0.01 EUR)\n    if s < m {{ 1 }} else {{ 2 }}"),
    );
    assert_traps("wrapping-add-overflow", &src);
}

#[test]
fn arithmetic_up_to_the_edges_does_not_trap() {
    let src = prog(
        "fn add(a: money<EUR>, b: money<EUR>) -> money<EUR> { a + b }\nfn sub(a: money<EUR>, b: money<EUR>) -> money<EUR> { a - b }\nfn times(a: money<EUR>, k: i64) -> money<EUR> { a * k }",
        &format!(
            "    let hi: money<EUR> = {MONEY_MAX}\n    let lo: money<EUR> = {MONEY_MIN}\n    let a = add(sub(hi, 0.01 EUR), 0.01 EUR)\n    let b = sub(add(lo, 0.01 EUR), 0.01 EUR)\n    let c = times(money_from_minor(4611686018427387903), 2)\n    let d = times(money_from_minor(-4611686018427387904), 2)\n    if a == hi && b == lo && money_minor(c) == 9223372036854775806 && d == lo && money_minor(add(1.00 EUR, -(0.58 EUR))) == 42 {{ 42 }} else {{ 1 }}"
        ),
    );
    assert_eq!(exit_code_of("edges", &src), 42);
}

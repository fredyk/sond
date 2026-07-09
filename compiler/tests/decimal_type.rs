// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0023 phase 2: `decimal<P,S>`, the exact fixed-point type. A value of `decimal<P,S>` holds at
//! most P digits, S of them after the point (1 <= P <= 18, 0 <= S <= P), and is stored as an i64
//! count of units of 10^-S. Arithmetic never loses a digit on its own: a sum of two
//! `decimal<P,S>` is a `decimal<P+1,S>`, so the only place a value can stop fitting is a NARROWING,
//! and a narrowing must be written, with its rounding mode. Mixed scales, `/` without a result
//! scale and a rounding mode, and a literal with more decimals than the type are compile errors,
//! each with its RFC-0023 code (E2301..E2306, after RFC-0022's E2201..E2210 for money<C>). The
//! bridges to and from plain integers are the explicit `decimal_units(d)` and
//! `decimal_from_units(n)`, as `money_minor` / `money_from_minor` are for money. Every case goes
//! through the real `sondc` binary, and the accepted one is run.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("decimal-type-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
    p
}

/// Runs `sondc` on `entry`; returns whether it succeeded, what it printed, and the binary path.
fn run_sondc(entry: &Path) -> (bool, String, PathBuf) {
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
    (out.status.success(), said, out_bin)
}

fn refuse(entry: &Path) -> String {
    let (ok, said, _) = run_sondc(entry);
    assert!(
        !ok,
        "`{}` must NOT compile, but sondc accepted it:\n{said}",
        entry.display()
    );
    said
}

/// Compiles `entry`, runs the binary and returns its standard output.
fn compile_and_run(entry: &Path) -> String {
    let (ok, said, bin) = run_sondc(entry);
    assert!(
        ok,
        "`{}` must compile, but sondc refused it:\n{said}",
        entry.display()
    );
    let out = Command::new(&bin).output().expect("the built program must run");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_same_scale_sum_widens_by_one_digit_and_is_exact() {
    let d = case_dir("sum");
    let p = write(
        &d,
        "sum.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 12.50\n\
         \x20   let b: decimal<9,2> = 2.75\n\
         \x20   let c: decimal<10,2> = a + b\n\
         \x20   print_int(decimal_units(c))\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(compile_and_run(&p), "1525");
}

#[test]
fn a_sum_stored_back_into_the_narrower_type_needs_an_explicit_narrowing() {
    let d = case_dir("narrow");
    let p = write(
        &d,
        "narrow.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 12.50\n\
         \x20   let b: decimal<9,2> = 2.75\n\
         \x20   let c: decimal<9,2> = a + b\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2302") && said.contains("narrow"), "the refusal must carry E2302 and name `narrow`:\n{said}");
}

#[test]
fn adding_two_scales_is_refused_and_names_rescale() {
    let d = case_dir("mixed");
    let p = write(
        &d,
        "mixed.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 12.50\n\
         \x20   let b: decimal<9,3> = 2.750\n\
         \x20   let c: decimal<10,3> = a + b\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2301") && said.contains("rescale"), "the refusal must carry E2301 and name `rescale`:\n{said}");
}

#[test]
fn the_slash_operator_on_decimals_is_refused_and_names_div_with_a_rounding_mode() {
    let d = case_dir("slash");
    let p = write(
        &d,
        "slash.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 10.00\n\
         \x20   let b: decimal<9,2> = 3.00\n\
         \x20   let c = a / b\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2303") && said.contains("div"), "the refusal must carry E2303 and name `div`:\n{said}");
    assert!(said.contains("Round"), "the refusal must name a rounding mode:\n{said}");
}

#[test]
fn a_literal_with_more_decimals_than_the_type_is_refused_not_rounded() {
    let d = case_dir("literal");
    let p = write(
        &d,
        "literal.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 12.505\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2304") && said.contains("12.505"), "the refusal must carry E2304 and quote the literal:\n{said}");
}

#[test]
fn a_literal_with_more_digits_than_the_precision_is_refused() {
    let d = case_dir("digits");
    let p = write(
        &d,
        "digits.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<5,2> = 1234.00\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2304") && said.contains("precision"), "the refusal must carry E2304 and say the precision is exceeded:\n{said}");
}

#[test]
fn a_precision_above_eighteen_is_refused_in_v1() {
    let d = case_dir("p19");
    let p = write(
        &d,
        "p19.snd",
        "fn f(a: decimal<19,2>) -> i64 { 0 }\nfn main() -> i64 { 0 }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2305") && said.contains("18"), "the refusal must carry E2305 and state the limit 18:\n{said}");
}

#[test]
fn a_decimal_does_not_flow_into_an_integer_or_a_float_implicitly() {
    let d = case_dir("flow");
    let p = write(
        &d,
        "flow.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 12.50\n\
         \x20   let n: i64 = a\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&p);
    assert!(said.contains("E2306") && said.contains("decimal_units"), "the refusal must carry E2306 and name the explicit bridge `decimal_units`:\n{said}");
    let q = write(
        &d,
        "flow_f64.snd",
        "fn main() -> i64 {\n\
         \x20   let a: decimal<9,2> = 12.50\n\
         \x20   let x: f64 = a\n\
         \x20   0\n\
         }\n",
    );
    let said = refuse(&q);
    assert!(said.contains("E2306") && said.contains("decimal_units"), "the refusal must carry E2306 and name the explicit bridge `decimal_units`:\n{said}");
}

fn prelude() -> String {
    format!("include \"{}/../lib/any/decimal_field.snd\"\n", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn narrow_rounds_with_its_mode_and_a_size_error_runs_the_handler() {
    let d = case_dir("narrow-ok");
    let p = write(
        &d,
        "n.snd",
        &format!(
            "{}fn main() -> i64 {{\n\
             \x20   let line: decimal<12,3> = 12.345\n\
             \x20   let total: decimal<4,2> = narrow(line, RoundHalfEven) else size_error {{ return 8 }}\n\
             \x20   print_int(decimal_units(total))\n\
             \x20   let big: decimal<12,3> = 123.456\n\
             \x20   let t2: decimal<4,2> = narrow(big, RoundHalfEven) else size_error {{ return 9 }}\n\
             \x20   0\n\
             }}\n",
            prelude()
        ),
    );
    let (ok, said, bin) = run_sondc(&p);
    assert!(ok, "{said}");
    let out = Command::new(&bin).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1234");
    assert_eq!(out.status.code(), Some(9));
}

#[test]
fn rescale_and_div_are_exact_forms_with_their_scale_and_mode() {
    let d = case_dir("div");
    let p = write(
        &d,
        "d.snd",
        &format!(
            "{}fn main() -> i64 {{\n\
             \x20   let total: decimal<9,2> = 100.00\n\
             \x20   let vat = div(total, 21.00, scale: 2, round: RoundHalfUp) else size_error {{ return 8 }}\n\
             \x20   print_int(decimal_units(vat))\n\
             \x20   let r = rescale(total, 3, RoundHalfEven) else size_error {{ return 7 }}\n\
             \x20   print_int(decimal_units(r))\n\
             \x20   0\n\
             }}\n",
            prelude()
        ),
    );
    assert_eq!(compile_and_run(&p), "476100000");
}

#[test]
fn a_narrowing_without_its_size_error_does_not_compile() {
    let d = case_dir("no-handler");
    let p = write(
        &d,
        "h.snd",
        &format!(
            "{}fn main() -> i64 {{\n\
             \x20   let line: decimal<12,3> = 12.345\n\
             \x20   let total: decimal<4,2> = narrow(line, RoundHalfEven)\n\
             \x20   0\n\
             }}\n",
            prelude()
        ),
    );
    assert!(refuse(&p).contains("E2307"));
}

#[test]
fn round_exact_accepts_an_exact_narrowing_and_sends_an_inexact_one_to_the_handler() {
    let d = case_dir("narrow-exact");
    let p = write(
        &d,
        "e.snd",
        &format!(
            "{}fn main() -> i64 {{\n\
             \x20   let a: decimal<12,3> = 12.340\n\
             \x20   let x: decimal<6,2> = narrow(a, RoundExact) else size_error {{ return 8 }}\n\
             \x20   print_int(decimal_units(x))\n\
             \x20   let b: decimal<12,3> = 12.345\n\
             \x20   let y: decimal<6,2> = narrow(b, RoundExact) else size_error {{ return 9 }}\n\
             \x20   0\n\
             }}\n",
            prelude()
        ),
    );
    let (ok, said, bin) = run_sondc(&p);
    assert!(ok, "{said}");
    let out = Command::new(&bin).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1234");
    assert_eq!(out.status.code(), Some(9));
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The vector type rules (`check_vector_types`) and the bounds of vector loads and stores, run
//! through the same `lower_program` pipeline `sondc` uses.

use crate::lexer::tokenize;
use crate::parser::Parser;

fn lower(src: &str) -> Result<(), String> {
    let mut p = Parser::new(tokenize(src));
    let mut funcs = p.parse_program();
    let mut globals = p.take_globals();
    let mut structs = p.take_structs();
    let enums = p.take_enums();
    let externs = p.take_externs();
    crate::lower_program(&mut funcs, &mut globals, &mut structs, &enums, &externs, &[], &[], "host").map(|_| ())
}

fn accepts(src: &str) {
    if let Err(e) = lower(src) {
        panic!("rejected: {e}\n{src}");
    }
}

fn rejects(src: &str, needle: &str) {
    match lower(src) {
        Ok(()) => panic!("accepted, but should be refused with `{needle}`:\n{src}"),
        Err(e) => assert!(e.contains(needle), "refused with `{e}`, expected `{needle}`"),
    }
}

#[test]
fn the_type_table_names_every_type_once() {
    let names: Vec<String> = super::VECTOR_TYPES.iter().map(|v| v.name()).collect();
    for (i, n) in names.iter().enumerate() {
        assert!(!names[i + 1..].contains(n), "{n} twice");
        assert_eq!(super::VTy::from_name(n).map(|v| v.name()), Some(n.clone()));
    }
    for v in super::VECTOR_TYPES {
        assert!(v.bits() == 128 || v.bits() == 256, "{}", v.name());
    }
}

#[test]
fn lane_wise_operators_on_one_type_are_accepted() {
    accepts(
        "fn f(a: u32x4, b: u32x4) -> u32x4 {\n\
         let c = a + b - (a ^ b) & ~a | b\n\
         let d = (c << 7) >> 3\n\
         d * c\n}\n\
         fn main() -> i64 { 0 }",
    );
}

#[test]
fn mixing_vector_types_in_an_operator_is_refused() {
    rejects(
        "fn f(a: u32x4, b: u64x2) -> u32x4 { a + b }\nfn main() -> i64 { 0 }",
        "same vector type",
    );
    rejects("fn f(a: u32x4) -> u32x4 { a + 1 }\nfn main() -> i64 { 0 }", "same vector type");
}

#[test]
fn a_vector_is_neither_a_condition_nor_an_index_nor_compared() {
    rejects("fn f(a: u32x4) -> i64 { if a { 1 } else { 0 } }\nfn main() -> i64 { 0 }", "condition");
    rejects(
        "fn f(a: u32x4, t: u32[4]) -> i64 { t[a] }\nfn main() -> i64 { 0 }",
        "an index",
    );
    rejects("fn f(a: u32x4) -> i64 { a[0] }\nfn main() -> i64 { 0 }", "vlane");
    rejects(
        "fn f(a: u32x4, b: u32x4) -> i64 { if a == b { 1 } else { 0 } }\nfn main() -> i64 { 0 }",
        "vcmpeq",
    );
}

#[test]
fn constant_arguments_are_literals_in_range() {
    rejects("fn f(a: u32x4) -> i64 { vlane(a, 4) }\nfn main() -> i64 { 0 }", "outside 0..4");
    rejects(
        "fn f(a: u32x4, k: i64) -> i64 { vlane(a, k) }\nfn main() -> i64 { 0 }",
        "integer literal",
    );
    rejects("fn f(a: u32x4) -> u32x4 { a << 32 }\nfn main() -> i64 { 0 }", "0..32");
    accepts("fn f(a: u32x4, n: i64) -> u32x4 { a << n }\nfn main() -> i64 { 0 }");
    rejects(
        "fn f(a: u32x4) -> u32x4 { vshuffle(a, [0, 1, 2]) }\nfn main() -> i64 { 0 }",
        "has 3 entries",
    );
    rejects(
        "fn f(a: u32x4) -> u32x4 { vshuffle(a, [0, 1, 2, 4]) }\nfn main() -> i64 { 0 }",
        "outside 0..4",
    );
    rejects(
        "fn f(a: u32x4, b: u32x4) -> u32x4 { valignr(a, b, 5) }\nfn main() -> i64 { 0 }",
        "outside 0..5",
    );
}

#[test]
fn operations_without_an_instruction_are_refused() {
    rejects("fn f(a: u64x2) -> u64x2 { a * a }\nfn main() -> i64 { 0 }", "16- and 32-bit");
    rejects("fn f(a: u8x16) -> u8x16 { a << 1 }\nfn main() -> i64 { 0 }", "no shifts");
    rejects("fn f(a: u32x4) -> u32x4 { vmulhi(a, a) }\nfn main() -> i64 { 0 }", "16-bit lanes");
    rejects("fn f(a: u8x16) -> u8x16 { vrotl(a, 1) }\nfn main() -> i64 { 0 }", "rotates exist");
    accepts("fn f(a: u32x4) -> u64x2 { vmul_even(a, a) }\nfn main() -> i64 { 0 }");
    rejects("fn f(a: u16x8) -> u64x2 { vmul_even(a, a) }\nfn main() -> i64 { 0 }", "u32 lanes");
}

#[test]
fn a_vector_lives_in_locals_and_parameters_only() {
    rejects("struct S { v: u32x4 }\nfn main() -> i64 { 0 }", "field `v`");
    rejects("fn f(t: u32x4[4]) -> i64 { 0 }\nfn main() -> i64 { 0 }", "view of `u32x4`");
    rejects(
        "fn f(a: u32x4, t: u32[4]) -> i64 { t[0] = a\n0 }\nfn main() -> i64 { 0 }",
        "vstore",
    );
}

#[test]
fn a_vector_signature_takes_its_integers_in_registers() {
    let six: Vec<String> = (0..6).map(|i| format!("x{i}: i64")).collect();
    let seven: Vec<String> = (0..7).map(|i| format!("x{i}: i64")).collect();
    accepts(&format!("fn f({}) -> u32x4 {{ u32x4_splat(x5) }}\nfn main() -> i64 {{ 0 }}", six.join(", ")));
    rejects(
        &format!("fn f({}) -> u32x4 {{ u32x4_splat(x6) }}\nfn main() -> i64 {{ 0 }}", seven.join(", ")),
        "more than 6 integer parameters",
    );
    rejects(
        &format!("fn f(v: u32x4, {}) -> i64 {{ x6 }}\nfn main() -> i64 {{ 0 }}", seven.join(", ")),
        "more than 6 integer parameters",
    );
    accepts(&format!("fn f({}) -> i64 {{ x6 }}\nfn main() -> i64 {{ 0 }}", seven.join(", ")));
}

#[test]
fn casts_reinterpret_only_between_equal_widths() {
    accepts("fn f(a: u32x4) -> u8x16 { a as u8x16 }\nfn main() -> i64 { 0 }");
    rejects("fn f(a: u32x4) -> i64 { a as i64 }\nfn main() -> i64 { 0 }", "vlane");
    rejects("fn f(a: i64) -> u32x4 { a as u32x4 }\nfn main() -> i64 { 0 }", "_splat");
}

#[test]
fn calls_check_vector_arguments_and_results() {
    rejects(
        "fn g(a: u32x4) -> u32x4 { a }\nfn f(a: u64x2) -> u32x4 { g(a) }\nfn main() -> i64 { 0 }",
        "argument 1 of `g`",
    );
    rejects(
        "fn g(a: u32x4) -> u32x4 { a }\nfn f(a: u32x4) -> i64 { print_int(a)\n0 }\nfn main() -> i64 { 0 }",
        "argument 1 of `print_int`",
    );
    rejects("fn f(a: u32x4) -> u64x2 { a }\nfn main() -> i64 { 0 }", "function's value");
}

#[test]
fn wide_types_need_avx2_and_avx2_calls_need_the_cpu_check() {
    rejects("fn f(a: u32x8) -> u32x8 { a }\nfn main() -> i64 { 0 }", "#[target_feature(avx2)]");
    let lib = "#[target_feature(avx2)]\nfn f(a: u32x8) -> u32x8 { a + a }\n\
               #[target_feature(avx2)]\nfn g(x: i64) -> i64 { vlane(f(u32x8_splat(x)), 0) }\n";
    rejects(&format!("{lib}fn main() -> i64 {{ g(1) }}"), "cpu_has_avx2");
    accepts(&format!("{lib}fn main() -> i64 {{ if cpu_has_avx2() {{ g(1) }} else {{ 2 }} }}"));
    accepts(&format!("{lib}fn main() -> i64 {{ if 1 == 1 && cpu_has_avx2() {{ g(1) }} else {{ 2 }} }}"));
    rejects(
        &format!("{lib}fn main() -> i64 {{ if cpu_has_avx2() {{ 2 }} else {{ g(1) }} }}"),
        "cpu_has_avx2",
    );
}

#[test]
fn a_wide_vector_and_f64_do_not_share_a_function() {
    rejects(
        "#[target_feature(avx2)]\nfn f(a: u32x8) -> f64 { let x = 1.5\nx }\nfn main() -> i64 { 0 }",
        "f64",
    );
}

#[test]
fn the_target_feature_attribute_is_checked() {
    let r = std::panic::catch_unwind(|| lower("#[target_feature(avx9)]\nfn f() -> i64 { 0 }\nfn main() -> i64 { 0 }"));
    assert!(r.is_err(), "an unknown target feature must be refused");
    let mut p = Parser::new(tokenize("#[target_feature(avx2)]\nfn f() -> i64 { 0 }"));
    let funcs = p.parse_program();
    assert_eq!(funcs[0].target_features, vec!["avx2".to_string()]);
}

#[test]
fn vector_builtin_names_are_reserved() {
    rejects("fn vlane(a: i64) -> i64 { a }\nfn main() -> i64 { 0 }", "intrinsic");
    rejects("fn u32x4_splat(a: i64) -> i64 { a }\nfn main() -> i64 { 0 }", "intrinsic");
}

#[test]
fn a_vector_load_is_proven_in_bounds_for_all_its_lanes() {
    accepts(
        "fn f(t: u32[n], n: i64) -> u32x4 requires { n >= 8 } { u32x4_load(t, 4) }\nfn main() -> i64 { 0 }",
    );
    rejects(
        "fn f(t: u32[n], n: i64) -> u32x4 requires { n >= 7 } { u32x4_load(t, 4) }\nfn main() -> i64 { 0 }",
        "in bounds",
    );
    // A byte view: 16 bytes from `i`.
    accepts(
        "fn f(m: u8[n], n: i64, i: i64) -> u32x4 requires { i >= 0 && i + 16 <= n } { u32x4_load(m, i) }\n\
         fn main() -> i64 { 0 }",
    );
    rejects(
        "fn f(m: u8[n], n: i64, i: i64) -> u32x4 requires { i >= 0 && i + 15 <= n } { u32x4_load(m, i) }\n\
         fn main() -> i64 { 0 }",
        "in bounds",
    );
    rejects(
        "fn f(m: u8[n], n: i64, i: i64, v: u32x4) -> i64 requires { i >= 0 && i + 8 <= n } { vstore(m, i, v)\n0 }\n\
         fn main() -> i64 { 0 }",
        "in bounds",
    );
    accepts(
        "fn f(m: u64[4], v: u64x2) -> i64 { vstore(m, 2, v)\n0 }\nfn main() -> i64 { 0 }",
    );
    rejects(
        "fn f(m: u64[4], v: u64x2) -> i64 { vstore(m, 3, v)\n0 }\nfn main() -> i64 { 0 }",
        "in bounds",
    );
}

#[test]
fn a_load_reads_a_view_only() {
    rejects(
        "fn f(p: i64) -> u32x4 { u32x4_load(p, 0) }\nfn main() -> i64 { 0 }",
        "not a view",
    );
}

#[test]
fn the_target_feature_flag_marks_every_function() {
    let args: Vec<String> = ["sondc", "x.snd", "--target-feature=avx2"].iter().map(|s| s.to_string()).collect();
    assert_eq!(super::target_features_from_args(&args), Ok(vec!["avx2".to_string()]));
    let bad: Vec<String> = ["sondc", "--target-feature=avx512"].iter().map(|s| s.to_string()).collect();
    assert!(super::target_features_from_args(&bad).unwrap_err().contains("avx512"));
    let mut p = Parser::new(tokenize("fn f(a: u32x8) -> u32x8 { a }\nfn main() -> i64 { vlane(f(u32x8_splat(1)), 0) }"));
    let mut funcs = p.parse_program();
    super::apply_target_features(&mut funcs, &["avx2".to_string()]);
    assert!(funcs.iter().all(|f| f.target_features == vec!["avx2".to_string()]));
    let r = crate::lower_program(&mut funcs, &mut vec![], &mut vec![], &[], &[], &[], &[], "host");
    assert!(r.is_ok(), "{r:?}");
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The arithmetic intrinsics (`crate::intrinsics`): each lowers to its one x86-64 instruction
//! (the codegen tests) and computes what Rust's own integer methods compute on the edge values
//! of every argument (the run tests). The expected values come from Rust, not from a hand-written
//! table, so the oracle cannot share a mistake with the code under test.

use super::testutil::compile_and_run;
use super::*;
use crate::lexer::tokenize;
use crate::parser::Parser;

/// The edge values every argument is tried with: zero, one, all ones, the sign bit alone, the
/// largest positive value, and two irregular patterns.
const EDGES: [u64; 8] = [
    0,
    1,
    u64::MAX,
    1 << 63,
    i64::MAX as u64,
    0x0123_4567_89AB_CDEF,
    0xF0E1_D2C3_B4A5_9687,
    0xFFFF_FFFF, // all ones in the low 32 bits only
];

/// Rotate/shift amounts, including the ones that wrap (64, 65, a negative one).
const AMOUNTS: [i64; 10] = [0, 1, 7, 31, 32, 33, 63, 64, 65, -1];

fn emit(src: &str) -> String {
    let funcs = Parser::new(tokenize(src)).parse_program();
    emit_program_g(&[], &[], &funcs)
}

fn lit(v: u64) -> String {
    format!("0x{v:X}")
}

fn bit(c: i64) -> u64 {
    (c != 0) as u64
}

/// Builds a program that calls `name` through a wrapper function (arguments arrive as
/// parameters) and inline (constant arguments) for every case, and returns the 1-based index of
/// the first wrong case, or 0. Cases are chunked to stay inside an exit code.
fn check_cases(name: &str, params: &str, cases: &[(Vec<String>, u64)]) {
    for (chunk_i, chunk) in cases.chunks(120).enumerate() {
        let argc = chunk[0].0.len();
        let names: Vec<String> = (0..argc).map(|i| format!("a{i}")).collect();
        let mut src = format!(
            "fn wrap({params}) -> i64 {{ {name}({}) }}\nfn main() -> i64 {{\n",
            names.join(", ")
        );
        for (i, (args, want)) in chunk.iter().enumerate() {
            let a = args.join(", ");
            let w = lit(*want);
            src.push_str(&format!("    if wrap({a}) != {w} {{ return {} }}\n", 2 * i + 1));
            src.push_str(&format!("    if {name}({a}) != {w} {{ return {} }}\n", 2 * i + 2));
        }
        src.push_str("    0\n}\n");
        let code = compile_and_run(&src);
        if code != 0 {
            let idx = (code as usize - 1) / 2;
            let (args, want) = &chunk[idx];
            let how = if code % 2 == 1 { "through a call" } else { "inline" };
            panic!(
                "{name}({}) {how} != {want:#x} (chunk {chunk_i}, case {idx})",
                args.join(", ")
            );
        }
    }
}

fn unary_cases(f: impl Fn(u64) -> u64) -> Vec<(Vec<String>, u64)> {
    EDGES.iter().map(|&x| (vec![lit(x)], f(x))).collect()
}

fn binary_cases(f: impl Fn(u64, u64) -> u64) -> Vec<(Vec<String>, u64)> {
    let mut v = Vec::new();
    for &a in &EDGES {
        for &b in &EDGES {
            v.push((vec![lit(a), lit(b)], f(a, b)));
        }
    }
    v
}

fn rotate_cases(f: impl Fn(u64, i64) -> u64) -> Vec<(Vec<String>, u64)> {
    let mut v = Vec::new();
    for &x in &EDGES {
        for &n in &AMOUNTS {
            v.push((vec![lit(x), n.to_string()], f(x, n)));
        }
    }
    v
}

fn carry_cases(f: impl Fn(u64, u64, i64) -> u64) -> Vec<(Vec<String>, u64)> {
    let mut v = Vec::new();
    for &a in &EDGES {
        for &b in &EDGES {
            for c in [0i64, 1, 5] {
                v.push((vec![lit(a), lit(b), c.to_string()], f(a, b, c)));
            }
        }
    }
    v
}

// ---- semantics: edge values against Rust's integer methods ----

#[test]
fn mulhi_u64_is_the_high_half_of_the_unsigned_product() {
    let cases = binary_cases(|a, b| ((a as u128 * b as u128) >> 64) as u64);
    check_cases("mulhi_u64", "a0: u64, a1: u64", &cases);
}

#[test]
fn mulhi_i64_is_the_high_half_of_the_signed_product() {
    let cases =
        binary_cases(|a, b| (((a as i64 as i128) * (b as i64 as i128)) >> 64) as u64);
    check_cases("mulhi_i64", "a0: i64, a1: i64", &cases);
}

#[test]
fn mullo_is_the_low_half_of_the_product() {
    let cases = binary_cases(|a, b| a.wrapping_mul(b));
    check_cases("mullo_u64", "a0: u64, a1: u64", &cases);
    check_cases("mullo_i64", "a0: i64, a1: i64", &cases);
}

#[test]
fn rotl64_and_rotr64_rotate_by_the_amount_mod_64() {
    let l = rotate_cases(|x, n| x.rotate_left((n & 63) as u32));
    check_cases("rotl64", "a0: i64, a1: i64", &l);
    let r = rotate_cases(|x, n| x.rotate_right((n & 63) as u32));
    check_cases("rotr64", "a0: i64, a1: i64", &r);
}

#[test]
fn rotl32_and_rotr32_rotate_the_low_word_by_the_amount_mod_32() {
    let l = rotate_cases(|x, n| (x as u32).rotate_left((n & 31) as u32) as u64);
    check_cases("rotl32", "a0: i64, a1: i64", &l);
    let r = rotate_cases(|x, n| (x as u32).rotate_right((n & 31) as u32) as u64);
    check_cases("rotr32", "a0: i64, a1: i64", &r);
}

#[test]
fn bswap_reverses_the_bytes() {
    check_cases("bswap64", "a0: i64", &unary_cases(|x| x.swap_bytes()));
    check_cases("bswap32", "a0: i64", &unary_cases(|x| (x as u32).swap_bytes() as u64));
    check_cases("bswap16", "a0: i64", &unary_cases(|x| (x as u16).swap_bytes() as u64));
}

#[test]
fn clz_ctz_popcount_count_bits_and_zero_has_64_zeros() {
    check_cases("clz64", "a0: i64", &unary_cases(|x| x.leading_zeros() as u64));
    check_cases("ctz64", "a0: i64", &unary_cases(|x| x.trailing_zeros() as u64));
    check_cases("popcount64", "a0: i64", &unary_cases(|x| x.count_ones() as u64));
}

#[test]
fn addc_u64_is_the_carry_out_of_a_plus_b_plus_carry_in() {
    let cases = carry_cases(|a, b, c| ((a as u128 + b as u128 + bit(c) as u128) >> 64) as u64);
    check_cases("addc_u64", "a0: i64, a1: i64, a2: i64", &cases);
}

#[test]
fn subb_u64_is_the_borrow_out_of_a_minus_b_minus_borrow_in() {
    let cases = carry_cases(|a, b, c| ((a as u128) < (b as u128 + bit(c) as u128)) as u64);
    check_cases("subb_u64", "a0: i64, a1: i64, a2: i64", &cases);
}

// ---- codegen: each intrinsic is its instruction ----

fn assert_lowers_to(call: &str, params: &str, insns: &[&str]) {
    let asm = emit(&format!("fn f({params}) -> i64 {{ {call} }}"));
    for i in insns {
        assert!(asm.contains(i), "`{call}` must lower to `{i}`:\n{asm}");
    }
    // The only call is the C `main` entering the program.
    let calls = asm.lines().filter(|l| l.contains("call ") && !l.contains("sond_start")).count();
    assert_eq!(calls, 0, "`{call}` must not be a call:\n{asm}");
}

#[test]
fn each_intrinsic_is_one_instruction() {
    assert_lowers_to("mulhi_u64(a, b)", "a: u64, b: u64", &["mulq "]);
    assert_lowers_to("mulhi_i64(a, b)", "a: i64, b: i64", &["imulq %r"]);
    assert_lowers_to("mullo_u64(a, b)", "a: u64, b: u64", &["imulq "]);
    assert_lowers_to("mullo_i64(a, b)", "a: i64, b: i64", &["imulq "]);
    assert_lowers_to("rotl64(a, b)", "a: i64, b: i64", &["rolq %cl, %rax"]);
    assert_lowers_to("rotr64(a, b)", "a: i64, b: i64", &["rorq %cl, %rax"]);
    assert_lowers_to("rotl32(a, b)", "a: i64, b: i64", &["roll %cl, %eax"]);
    assert_lowers_to("rotr32(a, b)", "a: i64, b: i64", &["rorl %cl, %eax"]);
    assert_lowers_to("bswap64(a)", "a: i64", &["bswapq %rax"]);
    assert_lowers_to("bswap32(a)", "a: i64", &["bswapl %eax"]);
    assert_lowers_to("bswap16(a)", "a: i64", &["rolw $8, %ax"]);
    // clz/ctz are `bsr`/`bsf` with a branch-free fix-up for zero: see the test below.
    assert_lowers_to("clz64(a)", "a: i64", &["bsrq %rax, %rax", "cmovzq ", "xorq $63, %rax"]);
    assert_lowers_to("ctz64(a)", "a: i64", &["bsfq %rax, %rax", "cmovzq "]);
    assert_lowers_to("popcount64(a)", "a: i64", &["popcntq "]);
    assert_lowers_to("addc_u64(a, b, c)", "a: i64, b: i64, c: i64", &["adcq ", "setc %al"]);
    assert_lowers_to("subb_u64(a, b, c)", "a: i64, b: i64, c: i64", &["sbbq ", "setc %al"]);
}

#[test]
fn no_intrinsic_needs_an_instruction_set_extension_beyond_popcnt() {
    // `lzcnt`/`tzcnt` (ABM/BMI1) decode as `bsr`/`bsf` on a CPU without them and return a
    // different number, silently: a CPU without ABM/BMI1 runs them and gets clz64(1) == 0. `popcnt`
    // is part of x86-64-v2, which every CPU of the last fifteen years implements.
    for call in ["clz64(a)", "ctz64(a)"] {
        let asm = emit(&format!("fn f(a: i64) -> i64 {{ {call} }}"));
        assert!(!asm.contains("lzcnt") && !asm.contains("tzcnt"), "{call}:\n{asm}");
    }
}

#[test]
fn a_constant_rotate_is_an_immediate_rotate() {
    // The rotate amount of every hash and cipher round is a constant: it belongs in the
    // instruction, not in %cl.
    let asm = emit("fn f(a: i64) -> i64 { rotl64(a, 13) }");
    assert!(asm.contains("rolq $13, %rax"), "{asm}");
    let asm = emit("fn f(a: i64) -> i64 { rotl32(a, 7) }");
    assert!(asm.contains("roll $7, %eax"), "{asm}");
}

#[test]
fn a_u64_rotate_stays_unsigned() {
    // The result kind of a rotate follows its operand: shifting the rotated `u64` right must
    // stay a logical shift.
    let src = "fn f(a: u64) -> u64 { rotl64(a, 1) >> 1 }\nfn main() -> i64 { if f(0x4000000000000000) == 0x4000000000000000 { 0 } else { 1 } }";
    assert_eq!(compile_and_run(src), 0);
}

// ---- aarch64: the same intrinsics, the same one instruction ----
// These tests do not assemble or run aarch64 code, so they assert the emitted instruction;
// the semantics are the x86-64 run tests' (both lower the same table).

fn assert_aarch64_lowers_to(call: &str, params: &str, insns: &[&str]) {
    let funcs = Parser::new(tokenize(&format!("pub fn f({params}) -> i64 {{ {call} }}")))
        .parse_program();
    let asm = super::emit_shared_aarch64_g(&[], &funcs);
    for i in insns {
        assert!(asm.contains(i), "aarch64 `{call}` must lower to `{i}`:\n{asm}");
    }
    assert!(!asm.contains("\n    bl "), "aarch64 `{call}` must not be a call:\n{asm}");
}

#[test]
fn each_intrinsic_is_one_aarch64_instruction() {
    assert_aarch64_lowers_to("mulhi_u64(a, b)", "a: i64, b: i64", &["umulh x0, x0, x1"]);
    assert_aarch64_lowers_to("mulhi_i64(a, b)", "a: i64, b: i64", &["smulh x0, x0, x1"]);
    assert_aarch64_lowers_to("mullo_u64(a, b)", "a: i64, b: i64", &["mul x0, x0, x1"]);
    assert_aarch64_lowers_to("mullo_i64(a, b)", "a: i64, b: i64", &["mul x0, x0, x1"]);
    assert_aarch64_lowers_to("rotr64(a, b)", "a: i64, b: i64", &["ror x0, x0, x1"]);
    // aarch64 has no rotate-left: rotating left by n is rotating right by -n (mod 64).
    assert_aarch64_lowers_to("rotl64(a, b)", "a: i64, b: i64", &["neg x1, x1", "ror x0, x0, x1"]);
    assert_aarch64_lowers_to("rotr32(a, b)", "a: i64, b: i64", &["ror w0, w0, w1"]);
    assert_aarch64_lowers_to("rotl32(a, b)", "a: i64, b: i64", &["neg w1, w1", "ror w0, w0, w1"]);
    assert_aarch64_lowers_to("rotl64(a, 13)", "a: i64", &["ror x0, x0, #51"]);
    assert_aarch64_lowers_to("rotr32(a, 7)", "a: i64", &["ror w0, w0, #7"]);
    assert_aarch64_lowers_to("bswap64(a)", "a: i64", &["rev x0, x0"]);
    assert_aarch64_lowers_to("bswap32(a)", "a: i64", &["rev w0, w0"]);
    assert_aarch64_lowers_to("bswap16(a)", "a: i64", &["rev16 w0, w0", "and w0, w0, #0xffff"]);
    assert_aarch64_lowers_to("clz64(a)", "a: i64", &["clz x0, x0"]);
    assert_aarch64_lowers_to("ctz64(a)", "a: i64", &["rbit x0, x0", "clz x0, x0"]);
    assert_aarch64_lowers_to("popcount64(a)", "a: i64", &["cnt v0.8b, v0.8b", "addv b0, v0.8b"]);
    assert_aarch64_lowers_to("addc_u64(a, b, c)", "a: i64, b: i64, c: i64", &["adcs x0, x0, x1", "cset x0, cs"]);
    assert_aarch64_lowers_to("subb_u64(a, b, c)", "a: i64, b: i64, c: i64", &["sbcs x0, x0, x1", "cset x0, cc"]);
}

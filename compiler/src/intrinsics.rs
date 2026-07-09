// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The arithmetic intrinsics: operations every CPU has as one instruction and Sond had no way to
//! say. A 64x64->128 product, a rotate, a byte swap, a bit count, a carry. Written out by hand
//! they cost a dozen instructions each (a 128-bit product through 32-bit halves, a rotate through
//! two shifts and an or), and integer- and crypto-heavy code is made of little else.
//!
//! This table is the one place an intrinsic is declared. The checker reads its arity, the
//! prover its result range, the codegen its result kind; each backend lowers the name to its
//! instruction. Every one is TOTAL: there is no input for which an intrinsic is undefined, so
//! none of them adds a proof obligation.
//!
//! - `mulhi_u64(a, b)` / `mulhi_i64(a, b)`: the high 64 bits of the 128-bit product, unsigned
//!   (`mulq`, `umulh`) or signed (`imulq`, `smulh`).
//! - `mullo_u64(a, b)` / `mullo_i64(a, b)`: the low 64 bits, the same bits for both signs
//!   (`imulq`, `mul`); the result kind is what differs.
//! - `rotl64(x, n)` / `rotr64(x, n)`: rotate by `n mod 64` (`rolq`/`rorq`, `ror`).
//! - `rotl32(x, n)` / `rotr32(x, n)`: rotate the low 32 bits of `x` by `n mod 32`; the result is
//!   zero-extended, in `[0, 2^32)` (`roll`/`rorl`, `ror w`).
//! - `bswap64(x)`, `bswap32(x)`, `bswap16(x)`: reverse the bytes of the low 64/32/16 bits; the
//!   narrow results are zero-extended (`bswapq`/`bswapl`/`rolw $8`, `rev`/`rev16`).
//! - `clz64(x)`, `ctz64(x)`: leading/trailing zero bits, 64 for `x == 0` (`lzcntq`/`tzcntq`,
//!   `clz`/`rbit`+`clz`).
//! - `popcount64(x)`: the number of set bits (`popcntq`, `cnt`).
//! - `addc_u64(a, b, c)`: the carry out of `a + b + c'`, where `c'` is 1 when `c != 0` and 0
//!   otherwise, as 0 or 1 (`negq`+`adcq`+`setc`, `cmp`+`adcs`+`cset`). The sum itself is
//!   `a + b + c'`, which wraps.
//! - `subb_u64(a, b, c)`: the borrow out of `a - b - c'`, as 0 or 1 (`negq`+`sbbq`+`setc`).
//! - `__money_add(a, b)`, `__money_sub(a, b)`, `__money_mul(a, b)`, `__money_neg(a)`: signed
//!   `a + b`, `a - b`, `a * b`, `-a` that TRAP when the result does not fit in an i64 (`jno` over
//!   a `ud2`, `b.vc` over a `brk`). The compiler writes them for `+ - *` and unary `-` on
//!   `money<C>` (RFC-0022 §3.4), whose minor units must never wrap; the trap is their defined
//!   behaviour, so they too add no proof obligation.

/// What the codegen types a call's result as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    /// A signed 64-bit integer.
    I64,
    /// An unsigned 64-bit integer (shifts, divides and comparisons on it are unsigned).
    U64,
    /// The kind of the first argument (a rotate or byte swap of a `u64` is a `u64`).
    FirstArg,
}

/// One intrinsic: its name, how many arguments it takes, the kind of its result, and the
/// inclusive range its result always lies in when that is narrower than all of `i64`.
#[derive(Clone, Copy, Debug)]
pub struct Intrinsic {
    pub name: &'static str,
    pub arity: usize,
    pub result: ResultKind,
    pub range: Option<(i64, i64)>,
}

const U32_RANGE: Option<(i64, i64)> = Some((0, 0xFFFF_FFFF));

pub const INTRINSICS: &[Intrinsic] = &[
    Intrinsic { name: "mulhi_u64", arity: 2, result: ResultKind::U64, range: None },
    Intrinsic { name: "mulhi_i64", arity: 2, result: ResultKind::I64, range: None },
    Intrinsic { name: "mullo_u64", arity: 2, result: ResultKind::U64, range: None },
    Intrinsic { name: "mullo_i64", arity: 2, result: ResultKind::I64, range: None },
    Intrinsic { name: "rotl64", arity: 2, result: ResultKind::FirstArg, range: None },
    Intrinsic { name: "rotr64", arity: 2, result: ResultKind::FirstArg, range: None },
    Intrinsic { name: "rotl32", arity: 2, result: ResultKind::I64, range: U32_RANGE },
    Intrinsic { name: "rotr32", arity: 2, result: ResultKind::I64, range: U32_RANGE },
    Intrinsic { name: "bswap64", arity: 1, result: ResultKind::FirstArg, range: None },
    Intrinsic { name: "bswap32", arity: 1, result: ResultKind::I64, range: U32_RANGE },
    Intrinsic { name: "bswap16", arity: 1, result: ResultKind::I64, range: Some((0, 0xFFFF)) },
    Intrinsic { name: "clz64", arity: 1, result: ResultKind::I64, range: Some((0, 64)) },
    Intrinsic { name: "ctz64", arity: 1, result: ResultKind::I64, range: Some((0, 64)) },
    Intrinsic { name: "popcount64", arity: 1, result: ResultKind::I64, range: Some((0, 64)) },
    Intrinsic { name: "addc_u64", arity: 3, result: ResultKind::I64, range: Some((0, 1)) },
    Intrinsic { name: "subb_u64", arity: 3, result: ResultKind::I64, range: Some((0, 1)) },
    Intrinsic { name: "__money_add", arity: 2, result: ResultKind::I64, range: None },
    Intrinsic { name: "__money_sub", arity: 2, result: ResultKind::I64, range: None },
    Intrinsic { name: "__money_mul", arity: 2, result: ResultKind::I64, range: None },
    Intrinsic { name: "__money_neg", arity: 1, result: ResultKind::I64, range: None },
];

/// The intrinsic of that name, if there is one.
pub fn lookup(name: &str) -> Option<&'static Intrinsic> {
    INTRINSICS.iter().find(|i| i.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique() {
        for (i, a) in INTRINSICS.iter().enumerate() {
            for b in &INTRINSICS[i + 1..] {
                assert_ne!(a.name, b.name, "intrinsic declared twice");
            }
        }
    }

    fn parse(src: &str) -> (Vec<crate::ast::Function>, Vec<crate::ast::Global>) {
        let (toks, lines, _cols) = crate::lexer::tokenize_located(src);
        let mut p = crate::parser::Parser::with_lines(toks, lines);
        let funcs = p.parse_program();
        let globals = p.take_globals();
        (funcs, globals)
    }

    fn verify(src: &str) -> Result<(), String> {
        let (funcs, _) = parse(src);
        crate::verify::verify(&funcs).map_err(|e| e.message)
    }

    #[test]
    fn an_intrinsic_resolves_and_its_arity_is_checked() {
        let (funcs, _) = parse("fn f(a: i64) -> i64 { rotl64(a, 3) }");
        assert!(crate::check::check_calls_resolve(&funcs, &[], &[], &[]).is_ok());
        assert!(crate::check::check_call_arity(&funcs).is_ok());
        let (funcs, _) = parse("fn f(a: i64) -> i64 { rotl64(a) }");
        let err = crate::check::check_call_arity(&funcs).expect_err("rotl64 takes two");
        assert!(err.contains("rotl64") && err.contains('2'), "{err}");
    }

    #[test]
    fn a_function_cannot_take_an_intrinsic_name() {
        // A user `popcount64` would be called where the prover assumes the intrinsic's range:
        // one name, one meaning.
        let (funcs, _) = parse("fn popcount64(x: i64) -> i64 { 99 }\nfn f() -> i64 { 0 }");
        let err = crate::check::check_no_duplicate_functions(&funcs).expect_err("reserved name");
        assert!(err.contains("popcount64") && err.contains("intrinsic"), "{err}");
    }

    #[test]
    fn a_bit_count_divisor_still_has_to_be_proven_nonzero() {
        // popcount64 can be 0: the nonzero-divisor obligation must still fire on it.
        let err = verify("fn f(x: i64) -> i64 { 100 / popcount64(x) }").expect_err("may be 0");
        assert!(err.contains("divisor"), "{err}");
        // ... and its range is what proves `popcount64(x) + 1` nonzero.
        assert!(verify("fn f(x: i64) -> i64 { 100 / (popcount64(x) + 1) }").is_ok());
        assert!(verify("fn f(x: i64) -> i64 { 100 / (65 - clz64(x)) }").is_ok());
        assert!(verify("fn f(x: i64) -> i64 { 100 / (2 - addc_u64(x, x, 1)) }").is_ok());
    }

    #[test]
    fn an_intrinsic_range_proves_a_postcondition() {
        assert!(verify(
            "fn f(x: i64) -> (r: i64) ensures { r >= 0; r <= 64 } { ctz64(x) }"
        )
        .is_ok());
        assert!(verify(
            "fn f(x: i64) -> (r: i64) ensures { r <= 4294967295 } { rotl32(x, 5) }"
        )
        .is_ok());
        let err = verify("fn f(x: i64) -> (r: i64) ensures { r <= 63 } { clz64(x) }")
            .expect_err("clz64(0) is 64");
        assert!(err.contains("r <= 63") || err.contains("prove"), "{err}");
    }

    #[test]
    fn an_intrinsic_range_proves_an_index_in_bounds() {
        let (funcs, globals) = parse(
            "fn f(x: i64) -> i64 {\n let t: i64[65]\n t[popcount64(x)]\n}",
        );
        assert!(crate::check::check_constant_bounds(&funcs, &globals).is_ok());
        let (funcs, globals) = parse(
            "fn f(x: i64) -> i64 {\n let t: i64[64]\n t[clz64(x)]\n}",
        );
        let err = crate::check::check_constant_bounds(&funcs, &globals)
            .expect_err("clz64 can be 64, one past the end");
        assert!(err.contains("bounds"), "{err}");
    }

    #[test]
    fn every_range_is_ordered() {
        for i in INTRINSICS {
            if let Some((lo, hi)) = i.range {
                assert!(lo <= hi, "{}: range [{lo}, {hi}] is empty", i.name);
            }
        }
    }
}

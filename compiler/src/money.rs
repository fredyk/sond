// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `money<C>`: an amount of one currency (RFC-0022 part A, phase 1).
//!
//! An amount is an integer count of the currency's MINOR units (cents for EUR, yen for JPY, fils
//! for KWD), held in one i64. The currency is part of the TYPE, never a run-time value, so two
//! currencies cannot meet in an operation without the compiler seeing it. There is no float
//! anywhere on this path.
//!
//! What lives here:
//! - the ISO 4217 exponent table (how many minor digits each currency has);
//! - the literal rule: `12.34 EUR` must carry exactly the currency's minor digits, and it becomes
//!   the minor-unit integer 1234 at parse time;
//! - `lower_money`, the pass that runs after every check has passed and erases what the checks
//!   needed: a literal becomes its integer, and the two bridges `money_minor(m)` and
//!   `money_from_minor(n)` become their argument. The declared types stay `money<C>`, which the
//!   backend lays out as one i64 word, so a header still shows the currency of a public function.
//!   `+ - *` and unary `-` on an amount become the trapping intrinsics `__money_add`,
//!   `__money_sub`, `__money_mul` and `__money_neg` (RFC-0022 §3.4): an amount never wraps, not
//!   even inside a `wrapping fn`.
//!
//! The typing rules themselves are in `ptrcheck.rs` (`KT::Money`), next to the other "a value of
//! this kind is not an integer" rules (`fd`, pointers).

use crate::ast::{Arg, BinOp, Block, Expr, Function, Global, Stmt, Type, UnOp};
use crate::ptrcheck::{KT, Typer};
use std::collections::HashMap;

type Env = HashMap<String, KT>;

/// The two explicit bridges between an amount and its minor-unit integer.
pub const BRIDGES: &[&str] = &["money_minor", "money_from_minor"];

/// The `money<C>` type name the parser stores for currency `code`.
pub fn type_name(code: &str) -> String {
    format!("money<{code}>")
}

/// The currency of a `money<C>` type name, or `None` for any other type name.
pub fn currency_of(type_name: &str) -> Option<&str> {
    type_name.strip_prefix("money<")?.strip_suffix('>')
}

/// The number of minor-unit digits ISO 4217 gives `code`, or `None` when the code is not in the
/// table. The table holds the currencies in current use whose exponent differs from 2, plus the
/// common 2-digit ones; a code missing here is refused rather than guessed, because a wrong
/// exponent multiplies every amount by a power of ten.
pub fn exponent(code: &str) -> Option<u32> {
    match code {
        // 0 minor digits.
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => Some(0),
        // 3 minor digits.
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => Some(3),
        // 4 minor digits (units of account).
        "CLF" | "UYW" => Some(4),
        // 2 minor digits.
        "EUR" | "USD" | "GBP" | "CHF" | "CAD" | "AUD" | "NZD" | "SEK" | "NOK" | "DKK" | "PLN"
        | "CZK" | "HUF" | "RON" | "BGN" | "MXN" | "BRL" | "ARS" | "COP" | "PEN" | "CNY" | "HKD"
        | "SGD" | "INR" | "ZAR" | "TRY" | "ILS" | "AED" | "SAR" | "QAR" | "UAH" | "THB" | "MYR"
        | "IDR" | "PHP" | "TWD" | "EGP" | "MAD" | "NGN" | "KES" | "GHS" | "DOP" | "UYU"
        | "BOB" | "CRC" | "GTQ" | "PKR" | "BDT" | "LKR" | "RSD" | "MGA" | "MRU" => Some(2),
        _ => None,
    }
}

/// Converts the digits of a literal written before `code` (`"12.34"`, `"500"`) into the amount's
/// minor units. `Err` carries the refusal, with its RFC-0022 code.
pub fn literal_minor(digits: &str, code: &str) -> Result<i64, String> {
    let exp = exponent(code)
        .ok_or_else(|| unknown_currency(code))? as usize;
    let (whole, frac) = match digits.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (digits, None),
    };
    let frac_digits = match frac {
        // A whole number is whole units: `12 EUR` is 12.00 EUR.
        None => "0".repeat(exp),
        Some(f) if f.len() == exp => f.to_string(),
        Some(f) => {
            return Err(format!(
                "`{digits} {code}` has {} fraction digit(s), and {code} has {exp} minor digit(s): \
                 write exactly {exp} (or a whole number of units), so the literal says the amount \
                 it is [E2207]",
                f.len()
            ));
        }
    };
    let all = format!("{whole}{frac_digits}");
    let mut v: i64 = 0;
    for c in all.chars() {
        let d = c.to_digit(10).ok_or_else(|| {
            format!("`{digits} {code}` is not a decimal number [E2207]")
        })? as i64;
        v = v
            .checked_mul(10)
            .and_then(|x| x.checked_add(d))
            .ok_or_else(|| {
                format!(
                    "`{digits} {code}` does not fit: an amount is at most 9223372036854775807 \
                     minor units of {code} [E2209]"
                )
            })?;
    }
    Ok(v)
}

/// The refusal for a currency code outside the table.
pub fn unknown_currency(code: &str) -> String {
    format!(
        "`{code}` is not a currency this compiler knows: `money<C>` takes an ISO 4217 code with a \
         known number of minor digits (EUR, USD, JPY, KWD, CLF, ...) [E2208]"
    )
}

/// How a literal amount is written back in a diagnostic: `1234` of EUR is `12.34 EUR`.
pub fn literal_text(minor: i64, code: &str) -> String {
    let exp = exponent(code).unwrap_or(2) as usize;
    let neg = minor < 0;
    let digits = minor.unsigned_abs().to_string();
    let body = if exp == 0 {
        digits
    } else {
        let padded = format!("{:0>width$}", digits, width = exp + 1);
        let (w, f) = padded.split_at(padded.len() - exp);
        format!("{w}.{f}")
    };
    format!("{}{body} {code}", if neg { "-" } else { "" })
}

/// A zero of currency `code`, as a literal: `0.00 EUR`, `0 JPY`.
pub fn zero_literal(code: &str) -> String {
    literal_text(0, code)
}

/// Erases the money surface once every check has passed: a literal becomes its minor-unit integer,
/// each bridge call becomes its argument, and amount arithmetic becomes its trapping intrinsic.
/// Types are left as written. `typer` says which operations are on amounts; it reads the tree as
/// written, so each node is classified before anything below it is rewritten.
pub fn lower_money(funcs: &mut [Function], globals: &mut [Global], typer: &Typer) {
    for f in funcs.iter_mut() {
        // Contracts are propositions for the prover, not run-time arithmetic: only erased.
        let mut none = Env::new();
        for e in f.requires.iter_mut().chain(f.ensures.iter_mut()) {
            lower_expr(e, None, &mut none);
        }
        let mut env = typer.function_env(f);
        lower_block(&mut f.body, Some(typer), &mut env);
    }
    for g in globals.iter_mut() {
        let mut env = typer.global_env();
        lower_expr(&mut g.init, Some(typer), &mut env);
    }
}

/// A block sees its enclosing scope; what it binds stays inside it.
fn lower_block(b: &mut Block, t: Option<&Typer>, env: &mut Env) {
    let mut inner = env.clone();
    for s in b.stmts.iter_mut() {
        lower_stmt(s, t, &mut inner);
    }
    if let Some(tail) = b.tail.as_deref_mut() {
        lower_expr(tail, t, &mut inner);
    }
}

fn lower_stmt(s: &mut Stmt, t: Option<&Typer>, env: &mut Env) {
    match s {
        Stmt::Let {
            name,
            ty,
            value,
            array_len,
            refinement,
            ..
        } => {
            let kind = match (ty.as_ref(), array_len, t) {
                (Some(ty), _, _) => KT::from(ty),
                (None, Some(n), _) => KT::Arr(Box::new(KT::Unknown), *n),
                (None, None, Some(t)) => t.infer(value, env),
                (None, None, None) => KT::Unknown,
            };
            lower_expr(value, t, env);
            // A refinement is a proposition for the prover, like a contract: only erased.
            for r in refinement.iter_mut() {
                lower_expr(r, None, env);
            }
            env.insert(name.clone(), kind);
        }
        Stmt::Assign { target, value } => {
            lower_expr(target, t, env);
            lower_expr(value, t, env);
        }
        Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => lower_expr(e, t, env),
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
        Stmt::For {
            cond,
            invariant,
            body,
            ..
        } => {
            if let Some(c) = cond {
                lower_expr(c, t, env);
            }
            for i in invariant.iter_mut() {
                lower_expr(i, t, env);
            }
            lower_block(body, t, env);
        }
        Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            for p in peers.iter_mut() {
                lower_expr(p, t, env);
            }
        }
        Stmt::GraphLet {
            nodes, yield_expr, ..
        } => {
            for (_, e) in nodes.iter_mut() {
                lower_expr(e, t, env);
            }
            lower_expr(yield_expr, t, env);
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => lower_block(body, t, env),
        Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

fn is_bridge_call(e: &Expr) -> bool {
    matches!(e, Expr::Call(callee, args)
        if args.len() == 1
            && matches!(callee.as_ref(), Expr::Var(n) if BRIDGES.contains(&n.as_str())))
}

fn is_literal(e: &Expr) -> bool {
    matches!(e, Expr::Cast(_, Type::Named(n)) if currency_of(n).is_some())
}

/// The trapping intrinsic that replaces `e`, when `e` is `+ - *` or unary `-` on an amount.
/// The negation of a literal is a literal (it cannot overflow), so it stays a plain `-`.
fn trapping_intrinsic(e: &Expr, t: &Typer, env: &Env) -> Option<&'static str> {
    let name = match e {
        Expr::Binary(BinOp::Add, ..) => "__money_add",
        Expr::Binary(BinOp::Sub, ..) => "__money_sub",
        Expr::Binary(BinOp::Mul, ..) => "__money_mul",
        Expr::Unary(UnOp::Neg, inner) if !is_literal(inner) => "__money_neg",
        _ => return None,
    };
    matches!(t.infer(e, env), KT::Money(_)).then_some(name)
}

fn lower_expr(e: &mut Expr, t: Option<&Typer>, env: &mut Env) {
    let trap = t.and_then(|t| trapping_intrinsic(e, t, env));
    match e {
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
        Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => lower_expr(b, t, env),
        Expr::Call(callee, args) => {
            lower_expr(callee, t, env);
            for a in args.iter_mut() {
                lower_expr(&mut a.value, t, env);
            }
        }
        Expr::List(items) => {
            for i in items.iter_mut() {
                lower_expr(i, t, env);
            }
        }
        Expr::Index(a, b) | Expr::Binary(_, a, b) => {
            lower_expr(a, t, env);
            lower_expr(b, t, env);
        }
        Expr::SliceRange(a, lo, hi) => {
            lower_expr(a, t, env);
            if let Some(lo) = lo {
                lower_expr(lo, t, env);
            }
            if let Some(hi) = hi {
                lower_expr(hi, t, env);
            }
        }
        Expr::StructLit(_, fields) => {
            for (_, v) in fields.iter_mut() {
                lower_expr(v, t, env);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            lower_expr(cond, t, env);
            lower_block(then_branch, t, env);
            if let Some(b) = else_branch {
                lower_block(b, t, env);
            }
        }
        Expr::Match { scrutinee, arms } => {
            lower_expr(scrutinee, t, env);
            for a in arms.iter_mut() {
                lower_block(&mut a.body, t, env);
            }
        }
        Expr::Fork { body, .. } => lower_block(body, t, env),
        Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
    if let Some(name) = trap {
        let operands = match std::mem::replace(e, Expr::Int(0)) {
            Expr::Binary(_, l, r) => vec![*l, *r],
            Expr::Unary(_, inner) => vec![*inner],
            _ => unreachable!("only a binary or a unary operation traps"),
        };
        let args = operands.into_iter().map(|value| Arg { name: None, value }).collect();
        *e = Expr::Call(Box::new(Expr::Var(name.to_string())), args);
    } else if is_literal(e) {
        if let Expr::Cast(inner, _) = e {
            let inner = std::mem::replace(inner.as_mut(), Expr::Int(0));
            *e = inner;
        }
    } else if is_bridge_call(e) {
        if let Expr::Call(_, args) = e {
            let arg = std::mem::replace(&mut args[0].value, Expr::Int(0));
            *e = arg;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exponent_table_has_the_four_widths() {
        assert_eq!(exponent("JPY"), Some(0));
        assert_eq!(exponent("EUR"), Some(2));
        assert_eq!(exponent("KWD"), Some(3));
        assert_eq!(exponent("CLF"), Some(4));
        assert_eq!(exponent("XYZ"), None);
    }

    #[test]
    fn a_literal_becomes_minor_units_only_with_the_exact_digits() {
        assert_eq!(literal_minor("12.34", "EUR"), Ok(1234));
        assert_eq!(literal_minor("12", "EUR"), Ok(1200));
        assert_eq!(literal_minor("500", "JPY"), Ok(500));
        assert_eq!(literal_minor("1.234", "KWD"), Ok(1234));
        assert!(literal_minor("12.3", "EUR").unwrap_err().contains("E2207"));
        assert!(literal_minor("5.0", "JPY").unwrap_err().contains("E2207"));
        assert!(literal_minor("92233720368547758.08", "EUR").unwrap_err().contains("E2209"));
        assert_eq!(literal_minor("92233720368547758.07", "EUR"), Ok(i64::MAX));
    }

    #[test]
    fn a_literal_is_written_back_as_the_author_would() {
        assert_eq!(literal_text(1234, "EUR"), "12.34 EUR");
        assert_eq!(literal_text(-5, "EUR"), "-0.05 EUR");
        assert_eq!(literal_text(500, "JPY"), "500 JPY");
        assert_eq!(zero_literal("KWD"), "0.000 KWD");
    }
}

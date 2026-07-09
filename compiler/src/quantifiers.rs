// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0001 §4.5: the quantifiers of a contract, `forall(i in lo..hi): P` and `exists(i in lo..hi): P`.
//!
//! The range is half-open (`lo..hi` holds `lo` up to `hi - 1`) and its bounds must be known when
//! the program is read: integer literals, module-level constants bound to one, and `+ - *` of
//! those. Over such a range a quantifier is a finite statement, so it is written out: `forall`
//! becomes one proposition per value of the binder (each proven, and checked at run time, on its
//! own), `exists` becomes their `||`. A range known only at run time is refused: proving it needs
//! induction, which the prover does not do.

use crate::ast::{Arg, BinOp, Expr, Function, Global};
use std::collections::HashMap;

/// The callee name the parser gives a `forall` proposition.
pub const FORALL: &str = "__forall";
/// The callee name the parser gives an `exists` proposition.
pub const EXISTS: &str = "__exists";
/// The most values a quantifier may range over.
pub const MAX_INSTANCES: i64 = 256;

pub fn lower(funcs: &mut [Function], globals: &[Global]) -> Result<(), String> {
    let consts: HashMap<&str, i64> = globals
        .iter()
        .filter(|g| !g.mutable && g.array_len.is_none())
        .filter_map(|g| match g.init {
            Expr::Int(v) => Some((g.name.as_str(), v)),
            _ => None,
        })
        .collect();
    for f in funcs.iter_mut() {
        let name = f.name.clone();
        f.requires = expand_all(std::mem::take(&mut f.requires), &consts, &name)?;
        f.ensures = expand_all(std::mem::take(&mut f.ensures), &consts, &name)?;
    }
    Ok(())
}

fn expand_all(props: Vec<Expr>, consts: &HashMap<&str, i64>, fname: &str) -> Result<Vec<Expr>, String> {
    let mut out = Vec::new();
    for p in props {
        match quantifier(&p) {
            Some((kind, binder, lo, hi, body)) => {
                let (lo, hi) = (bound(lo, consts, fname)?, bound(hi, consts, fname)?);
                let n = hi.saturating_sub(lo).max(0);
                if n > MAX_INSTANCES {
                    return Err(format!(
                        "function `{fname}`: the range {lo}..{hi} holds {n} values; a quantifier is written \
                         out value by value, and at most {MAX_INSTANCES} are"
                    ));
                }
                let instances = (lo..hi).map(|k| subst(body, binder, k));
                if kind == FORALL {
                    out.extend(instances);
                } else {
                    // Nothing in an empty range: no value makes the proposition true.
                    let any = instances
                        .reduce(|a, b| Expr::Binary(BinOp::Or, Box::new(a), Box::new(b)))
                        .unwrap_or(Expr::Bool(false));
                    out.push(any);
                }
            }
            None => {
                if mentions_quantifier(&p) {
                    return Err(format!(
                        "function `{fname}`: `forall`/`exists` stand as a proposition of their own in \
                         `requires`/`ensures`, not inside another expression"
                    ));
                }
                out.push(p);
            }
        }
    }
    Ok(out)
}

/// The parts of a quantifier proposition: kind, binder, bounds and body.
fn quantifier(e: &Expr) -> Option<(&'static str, &str, &Expr, &Expr, &Expr)> {
    let Expr::Call(c, args) = e else { return None };
    let Expr::Var(n) = c.as_ref() else { return None };
    let kind = if n == FORALL {
        FORALL
    } else if n == EXISTS {
        EXISTS
    } else {
        return None;
    };
    let [b, lo, hi, body] = args.as_slice() else { return None };
    let Expr::Var(binder) = &b.value else { return None };
    Some((kind, binder, &lo.value, &hi.value, &body.value))
}

fn mentions_quantifier(e: &Expr) -> bool {
    match e {
        Expr::Call(c, args) => {
            matches!(c.as_ref(), Expr::Var(n) if n == FORALL || n == EXISTS)
                || mentions_quantifier(c)
                || args.iter().any(|a| mentions_quantifier(&a.value))
        }
        Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => mentions_quantifier(x),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => mentions_quantifier(a) || mentions_quantifier(b),
        Expr::List(xs) => xs.iter().any(mentions_quantifier),
        _ => false,
    }
}

/// The value of a range bound, which must be known when the program is read.
fn bound(e: &Expr, consts: &HashMap<&str, i64>, fname: &str) -> Result<i64, String> {
    fn eval(e: &Expr, consts: &HashMap<&str, i64>) -> Option<i64> {
        match e {
            Expr::Int(v) => Some(*v),
            Expr::Var(n) => consts.get(n.as_str()).copied(),
            Expr::Unary(crate::ast::UnOp::Neg, x) => eval(x, consts)?.checked_neg(),
            Expr::Binary(op, a, b) => {
                let (a, b) = (eval(a, consts)?, eval(b, consts)?);
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    eval(e, consts).ok_or_else(|| {
        format!(
            "function `{fname}`: a quantifier's range must be known when the program is read (integer \
             literals and module-level constants); over a range known only at run time it would need a \
             proof by induction, which Sond does not do yet"
        )
    })
}

/// `e` with the binder replaced by the value `k`.
fn subst(e: &Expr, binder: &str, k: i64) -> Expr {
    let s = |x: &Expr| Box::new(subst(x, binder, k));
    match e {
        Expr::Var(v) if v == binder => Expr::Int(k),
        Expr::Field(x, f) => Expr::Field(s(x), f.clone()),
        Expr::Call(c, args) => Expr::Call(
            s(c),
            args.iter().map(|a| Arg { name: a.name.clone(), value: subst(&a.value, binder, k) }).collect(),
        ),
        Expr::List(xs) => Expr::List(xs.iter().map(|x| subst(x, binder, k)).collect()),
        Expr::Index(a, b) => Expr::Index(s(a), s(b)),
        Expr::Unary(op, x) => Expr::Unary(op.clone(), s(x)),
        Expr::Binary(op, a, b) => Expr::Binary(op.clone(), s(a), s(b)),
        Expr::Cast(x, t) => Expr::Cast(s(x), t.clone()),
        other => other.clone(),
    }
}

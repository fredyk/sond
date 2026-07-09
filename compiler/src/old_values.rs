// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0001 §4.18: `old(e)` in a postcondition is the value `e` had when the function was entered.
//!
//! Each `old(e)` of an `ensures` becomes a snapshot: `let __old_N = e` as the first statement of the
//! body, and the postcondition reads `__old_N`. The snapshot is an ordinary local, so the prover sees
//! it evaluated in the entry state (where the parameters are still their own symbols) and the
//! run-time contract guard reads the copy taken on entry, after the body has changed the original.
//!
//! What `old` may hold: names, fields, indexing, arithmetic and comparisons. A call is refused (a
//! snapshot taken on entry must not run anything the caller can see), and so is `old` anywhere but
//! an `ensures` (a precondition is already about the entry state).

use crate::ast::{Block, Expr, Function, Stmt};

/// The prefix of the snapshot locals this pass introduces.
pub const SNAPSHOT_PREFIX: &str = "__old_";

/// Whether `name` is a snapshot local made for an `old(..)`.
pub fn is_snapshot(name: &str) -> bool {
    name.starts_with(SNAPSHOT_PREFIX)
}

/// The snapshots a function takes on entry: each `__old_N` and the expression it copies.
pub fn snapshots(f: &Function) -> Vec<(&str, &Expr)> {
    f.body
        .stmts
        .iter()
        .map_while(|s| match s {
            Stmt::Let { name, value, .. } if is_snapshot(name) => Some((name.as_str(), value)),
            _ => None,
        })
        .collect()
}

pub fn lower(funcs: &mut [Function]) -> Result<(), String> {
    for f in funcs.iter_mut() {
        for r in &f.requires {
            if mentions_old(r) {
                return Err(format!(
                    "function `{}`: `old(..)` is written in an `ensures`; a `requires` is already about \
                     the values the function is entered with",
                    f.name
                ));
            }
        }
        let mut snaps: Vec<(String, Expr)> = Vec::new();
        for e in f.ensures.iter_mut() {
            replace_old(e, &mut snaps, &f.name)?;
        }
        if snaps.is_empty() {
            continue;
        }
        prepend(&mut f.body, snaps);
    }
    Ok(())
}

fn prepend(body: &mut Block, snaps: Vec<(String, Expr)>) {
    let line = body.stmt_lines.first().copied().unwrap_or(0);
    let n = snaps.len();
    let lets = snaps.into_iter().map(|(name, value)| Stmt::Let {
        mutable: false,
        name,
        ty: None,
        value,
        array_len: None,
        refinement: Vec::new(),
    });
    body.stmts.splice(0..0, lets);
    if !body.stmt_lines.is_empty() {
        body.stmt_lines.splice(0..0, std::iter::repeat_n(line, n));
    }
}

fn is_old_call(e: &Expr) -> bool {
    matches!(e, Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(n) if n == "old"))
}

fn mentions_old(e: &Expr) -> bool {
    let mut found = false;
    visit(e, &mut |x| found |= is_old_call(x));
    found
}

fn visit(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match e {
        Expr::Call(c, args) => {
            visit(c, f);
            for a in args {
                visit(&a.value, f);
            }
        }
        Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => visit(x, f),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            visit(a, f);
            visit(b, f);
        }
        Expr::List(xs) => xs.iter().for_each(|x| visit(x, f)),
        _ => {}
    }
}

fn replace_old(e: &mut Expr, snaps: &mut Vec<(String, Expr)>, fname: &str) -> Result<(), String> {
    if is_old_call(e) {
        let Expr::Call(_, args) = e else { unreachable!() };
        if args.len() != 1 || args[0].name.is_some() {
            return Err(format!("function `{fname}`: `old` takes one expression: `old(x)`, `old(acc.balance)`"));
        }
        let inner = args[0].value.clone();
        let mut bad: Option<String> = None;
        visit(&inner, &mut |x| {
            if bad.is_none() {
                if is_old_call(x) {
                    bad = Some("`old` inside `old`: the inner one is already the entry value".to_string());
                } else if let Expr::Call(c, _) = x {
                    let callee = match c.as_ref() {
                        Expr::Var(n) => n.clone(),
                        _ => "a method".to_string(),
                    };
                    bad = Some(format!(
                        "`old` cannot hold a call (`{callee}`): the copy taken on entry must not run \
                         anything; bind the call's value to a name and name it"
                    ));
                }
            }
        });
        if let Some(why) = bad {
            return Err(format!("function `{fname}`: {why}"));
        }
        // The same expression twice is one snapshot.
        let name = match snaps.iter().find(|(_, v)| *v == inner) {
            Some((n, _)) => n.clone(),
            None => {
                let n = format!("{SNAPSHOT_PREFIX}{}", snaps.len() + 1);
                snaps.push((n.clone(), inner));
                n
            }
        };
        *e = Expr::Var(name);
        return Ok(());
    }
    match e {
        Expr::Call(c, args) => {
            replace_old(c, snaps, fname)?;
            for a in args {
                replace_old(&mut a.value, snaps, fname)?;
            }
        }
        Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => replace_old(x, snaps, fname)?,
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            replace_old(a, snaps, fname)?;
            replace_old(b, snaps, fname)?;
        }
        Expr::List(xs) => {
            for x in xs {
                replace_old(x, snaps, fname)?;
            }
        }
        _ => {}
    }
    Ok(())
}

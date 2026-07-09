// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `sondc --explain=<topic>`: what a reviewer reads instead of the whole program.
//!
//! `decimal` (RFC-0023 section 8): every narrowing with its rounding mode and its size-error handler.
//! `frontier` (RFC-0004 rule 1): every `unsafe` function and every `extern` with its contract and
//! capability. Both read the tree as parsed, before any pass rewrites it.

use crate::ast::*;
use crate::fork::{visit_block, Visit};

const SIZE_FORMS: [&str; 4] = ["narrow", "rescale", "div", "mul"];

fn size_call(e: &Expr) -> Option<(&str, &Vec<Arg>)> {
    if let Expr::If { cond, else_branch: None, .. } = e {
        if let Expr::Call(c, args) = cond.as_ref() {
            if let Expr::Var(n) = c.as_ref() {
                if SIZE_FORMS.contains(&n.as_str()) {
                    return Some((n.as_str(), args));
                }
            }
        }
    }
    None
}

fn show(e: &Expr) -> String {
    match e {
        Expr::Var(v) => v.clone(),
        Expr::Int(n) => n.to_string(),
        _ => "expression".to_string(),
    }
}

/// The rounding mode of a size form: the argument named `round`, else the last positional one.
fn mode_of(op: &str, args: &[Arg]) -> String {
    if let Some(a) = args.iter().find(|a| a.name.as_deref() == Some("round")) {
        return show(&a.value);
    }
    let positional: Vec<&Arg> = args.iter().filter(|a| a.name.is_none()).collect();
    let wants = match op {
        "narrow" => 2,
        "rescale" => 3,
        _ => 99,
    };
    if positional.len() == wants {
        return show(&positional[wants - 1].value);
    }
    "none".to_string()
}

pub fn decimal(funcs: &[Function]) -> String {
    struct V {
        rows: Vec<String>,
        who: String,
    }
    impl Visit for V {
        fn expr(&mut self, e: &Expr, line: u32) {
            if let Some((op, args)) = size_call(e) {
                let Expr::If { then_branch, .. } = e else { return };
                let handler = if then_branch.stmts.is_empty() && then_branch.tail.is_none() { "empty" } else { "present" };
                self.rows.push(format!(
                    "{}:{line}: {op} rounding={} size_error handler={handler}",
                    self.who,
                    mode_of(op, args)
                ));
            }
        }
    }
    let mut out = String::new();
    for f in funcs.iter().filter(|f| !f.is_test) {
        let mut v = V { rows: Vec::new(), who: f.name.clone() };
        visit_block(&f.body, &mut v);
        for r in v.rows {
            out.push_str(&r);
            out.push('\n');
        }
    }
    if out.is_empty() {
        out.push_str("no narrowing in this program\n");
    }
    out
}

pub fn frontier(funcs: &[Function], externs: &[Signature]) -> String {
    let mut out = String::new();
    for f in funcs.iter().filter(|f| f.is_unsafe && !f.is_test) {
        out.push_str(&format!("unsafe fn {}\n", f.name));
    }
    for x in externs {
        let cap = if x.effects.is_empty() { "none".to_string() } else { x.effects.join(", ") };
        out.push_str(&format!(
            "extern fn {}: requires={} ensures={} capability={cap}\n",
            x.name,
            x.requires.len(),
            x.ensures.len()
        ));
    }
    if out.is_empty() {
        out.push_str("the program has no unsafe function and no extern: all of it is inside the frontier\n");
    }
    out
}

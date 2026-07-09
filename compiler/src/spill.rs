// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0026 section 9: when what a function declares on the stack does not
//! fit, the compiler moves some of it to the heap itself, so the author never writes `*T` for that.
//!
//! The largest fixed view of a function whose frame is over the limit becomes
//! `let raw: T[] = heap_alloc(bytes)` and `let v: T[N] = raw[0:N]`: the view keeps its literal
//! length, so every bound the prover knew about it still holds. Views are spilled largest first
//! until the frame fits. The memory comes from the active arena, or from the heap for the life of
//! the program, like any `heap_alloc`.

use crate::ast::*;
use crate::uninit_ptr::scalar_size;

/// The frame cap of `check_stack_views`.
const FRAME_LIMIT: i64 = 65_536;

struct Cand {
    bytes: i64,
    name: String,
}

fn view_of(s: &Stmt) -> Option<(String, Type, i64)> {
    if let Stmt::Let { name, ty: Some(Type::View(inner, Some(len))), value: Expr::Int(0), array_len: None, .. } = s {
        let n: i64 = len.parse().ok()?;
        let Type::Named(el) = inner.as_ref() else { return None };
        let size = scalar_size(el)?;
        return Some((name.clone(), Type::View(inner.clone(), Some(len.clone())), n * size));
    }
    None
}

fn candidates(b: &Block, out: &mut Vec<Cand>) {
    for s in &b.stmts {
        if let Some((name, _, bytes)) = view_of(s) {
            out.push(Cand { bytes, name });
        }
        match s {
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => candidates(body, out),
            _ => {}
        }
    }
}

fn spill_in(b: &mut Block, target: &str) -> bool {
    let mut at = None;
    for (i, s) in b.stmts.iter().enumerate() {
        if let Some((name, _, _)) = view_of(s) {
            if name == target {
                at = Some(i);
                break;
            }
        }
    }
    if let Some(i) = at {
        let (name, ty, bytes) = view_of(&b.stmts[i]).unwrap();
        let Type::View(inner, Some(len)) = ty.clone() else { return false };
        let raw = format!("__spill_{name}");
        let alloc = Expr::Call(
            Box::new(Expr::Var("heap_alloc".to_string())),
            vec![Arg { name: None, value: Expr::Int(bytes) }],
        );
        let raw_let = Stmt::Let {
            mutable: false,
            name: raw.clone(),
            ty: Some(Type::View(inner.clone(), None)),
            value: alloc,
            array_len: None,
            refinement: Vec::new(),
        };
        let n: i64 = len.parse().unwrap_or(0);
        let ranged = Expr::SliceRange(Box::new(Expr::Var(raw)), Some(Box::new(Expr::Int(0))), Some(Box::new(Expr::Int(n))));
        let line = b.stmt_lines.get(i).copied().unwrap_or(0);
        if let Stmt::Let { value, .. } = &mut b.stmts[i] {
            *value = ranged;
        }
        b.insert_stmt(i, raw_let, line);
        return true;
    }
    for s in b.stmts.iter_mut() {
        match s {
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
                if spill_in(body, target) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

pub fn lower(funcs: &mut [Function]) {
    // Only a program that has a heap to move things to.
    if !funcs.iter().any(|f| f.name == "heap_alloc") {
        return;
    }
    for f in funcs.iter_mut() {
        loop {
            if i64::from(crate::codegen::frame_layout(f).frame) <= FRAME_LIMIT {
                break;
            }
            let mut cs = Vec::new();
            candidates(&f.body, &mut cs);
            let Some(big) = cs.into_iter().max_by_key(|c| c.bytes) else { break };
            if !spill_in(&mut f.body, &big.name) {
                break;
            }
        }
    }
}

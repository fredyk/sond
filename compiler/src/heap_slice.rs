// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `let w: i64[] = heap_alloc(64)` must give a slice of 8 words, not of 64: the allocator counts
//! bytes and a slice counts elements. For an element wider than a byte the binding becomes
//! `let __heap_w: u8[] = heap_alloc(64)` and `let w: i64[] = ptr_from_int(__heap_w.ptr, 64 / 8)`, so
//! the length the prover and the bounds checks see is the number of elements. A slice of structs
//! (`Point[]`) counts elements of the struct's size the same way.
//! Runs after the pointer pass (the rewrite names `ptr_from_int`, which a normal file may not).

use crate::ast::*;
use crate::uninit_ptr::scalar_size;

fn rewrite(b: &mut Block) {
    let mut i = 0;
    while i < b.stmts.len() {
        let hit = match &b.stmts[i] {
            Stmt::Let { name, ty: Some(Type::View(inner, None)), value: Expr::Call(c, args), .. }
                if matches!(c.as_ref(), Expr::Var(f) if f == "heap_alloc") && args.len() == 1 =>
            {
                match inner.as_ref() {
                    Type::Named(el) => scalar_size(el)
                        .or_else(|| crate::desugar::struct_elem_bytes(el))
                        .filter(|s| *s > 1)
                        .map(|s| (name.clone(), s, args[0].value.clone())),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((name, size, bytes)) = hit {
            let raw = format!("__heap_{name}");
            let line = b.stmt_lines.get(i).copied().unwrap_or(0);
            let raw_let = Stmt::Let {
                mutable: false,
                name: raw.clone(),
                ty: Some(Type::View(Box::new(Type::Named("u8".to_string())), None)),
                value: Expr::Call(Box::new(Expr::Var("heap_alloc".to_string())), vec![Arg { name: None, value: bytes.clone() }]),
                array_len: None,
                refinement: Vec::new(),
            };
            let count = Expr::Binary(BinOp::Div, Box::new(bytes), Box::new(Expr::Int(size)));
            let addr = Expr::Field(Box::new(Expr::Var(raw)), "ptr".to_string());
            let view = Expr::Call(
                Box::new(Expr::Var("ptr_from_int".to_string())),
                vec![Arg { name: None, value: addr }, Arg { name: None, value: count }],
            );
            if let Stmt::Let { value, .. } = &mut b.stmts[i] {
                *value = view;
            }
            b.insert_stmt(i, raw_let, line);
            i += 1;
        }
        match &mut b.stmts[i] {
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => rewrite(body),
            _ => {}
        }
        i += 1;
    }
}

pub fn lower(funcs: &mut [Function]) {
    if !funcs.iter().any(|f| f.name == "heap_alloc") {
        return;
    }
    for f in funcs.iter_mut() {
        rewrite(&mut f.body);
    }
}

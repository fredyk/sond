// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0026 sections 8 and 9: `let p: *Point` with no initializer.
//!
//! Section 9 is the gate: the declaration is legal only when `p` escapes the current frame, shown
//! by the USE of `p` in the function (returned, stored through a field, an index or a dereference,
//! handed to `spawn`/`par`, or sent on a channel); otherwise E2509 asks for `let p: Point`.
//! Section 8 is what a legal declaration means: `p` points at a zeroed heap allocation of the
//! struct, written `heap_alloc(size) as *Point`. The parser leaves the marker call
//! `__uninit_ptr(Point)`; this pass replaces it.

use crate::ast::*;
use crate::fork::{visit_block, Visit};
use std::collections::HashMap;

pub const MARKER: &str = "__uninit_ptr";

/// RFC-0026 section 8: a scalar pointer without a value gets one zeroed element.
pub fn scalar_size(n: &str) -> Option<i64> {
    match n {
        "i64" | "u64" => Some(8),
        "i32" | "u32" => Some(4),
        "i16" | "u16" => Some(2),
        "i8" | "u8" | "bool" => Some(1),
        _ => None,
    }
}

pub fn lower(funcs: &mut [Function], structs: &[StructDef]) -> Result<(), String> {
    let words = crate::desugar::struct_words(structs);
    let owners = crate::free::owning_params(funcs);
    let mut errors = Vec::new();
    for f in funcs.iter_mut() {
        let mut found = Vec::new();
        collect(&f.body, &mut found);
        if found.is_empty() {
            continue;
        }
        let who = f.name.clone();
        let params: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
        let mut bad = Vec::new();
        for (name, sname) in &found {
            // Passing it to a function that keeps it is leaving too (RFC-0026 section 10).
            if !escapes(&f.body, name, &params) && !crate::free::passed_to_owner(&f.body, name, &owners) {
                bad.push(format!(
                    "function `{who}`: `{name}` is declared as a pointer (`*{sname}`) but never leaves this function, and it fits on the stack. Declare it as a value instead: `let {name}: {sname}` [E2509]\nIf you have not finished implementing this function yet, ignore this error until you complete it."
                ));
            }
        }
        if !bad.is_empty() {
            errors.extend(bad);
            continue;
        }
        // RFC-0026 section 10: the pointer owns its memory, linearly (`free.rs`).
        if let Err(e) = crate::free::check_function(f, &found, &owners) {
            errors.push(e);
            continue;
        }
        rewrite(&mut f.body, &words);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// RFC-0026 section 9 applied to parameters (section 10, point 3): a `*T` parameter is kept only
/// when the function needs a pointer, that is, writes through it, stores it, returns it, sends it, or
/// hands it to a callee that does. A parameter that is only read is taken by value (`p: T`), which
/// is passed by address too but cannot be written. E2510.
pub fn check_params(funcs: &[Function], structs: &[StructDef]) -> Result<(), String> {
    let known: std::collections::HashSet<&str> = structs.iter().map(|s| s.name.as_str()).collect();
    // Which parameter positions of each function take a struct by value (a callee that only reads).
    let by_value: HashMap<&str, Vec<bool>> = funcs
        .iter()
        .map(|f| {
            (
                f.name.as_str(),
                f.params.iter().map(|p| matches!(&p.ty, Type::Named(n) if known.contains(n.as_str()))).collect(),
            )
        })
        .collect();
    // A struct whose methods take `self: *S` is a pointer type by its own declaration: it cannot be
    // written by value, so a read-only `*S` parameter of it has no value form to ask for.
    let kinds = crate::check::receiver_kind_map(funcs);
    let mut errors = Vec::new();
    for f in funcs {
        // Lifted lambdas receive their captures as parameters the author never wrote.
        if crate::lambda::is_lifted(&f.name) || f.body.stmts.is_empty() && f.body.tail.is_none() {
            continue;
        }
        for p in &f.params {
            // `self` is the implicit receiver of an `impl` method: the author wrote no type to change.
            if p.name == "self" {
                continue;
            }
            let Type::Ptr(inner) = &p.ty else { continue };
            let Type::Named(sname) = inner.as_ref() else { continue };
            if !known.contains(sname.as_str()) || kinds.get(sname.as_str()) == Some(&true) {
                continue;
            }
            if !needs_pointer(&f.body, &p.name, &by_value) {
                errors.push(format!(
                    "function `{}`: parameter `{}` is a pointer (`*{sname}`) but the function only reads it. Take it by value instead: `{}: {sname}` [E2510]",
                    f.name, p.name, p.name
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn strip_cast(e: &Expr) -> &Expr {
    match e {
        Expr::Cast(x, _) => strip_cast(x),
        _ => e,
    }
}

fn needs_pointer(body: &Block, p: &str, by_value: &HashMap<&str, Vec<bool>>) -> bool {
    if escapes(body, p, &[]) {
        return true;
    }
    struct N<'a> {
        p: &'a str,
        by_value: &'a HashMap<&'a str, Vec<bool>>,
        hit: bool,
    }
    impl Visit for N<'_> {
        fn stmt(&mut self, s: &Stmt, _line: u32) {
            if let Stmt::Assign { target, .. } = s {
                if crate::check::mutated_base(target) == Some(self.p) {
                    self.hit = true;
                }
            }
        }
        fn expr(&mut self, e: &Expr, _line: u32) {
            if let Expr::Call(c, args) = e {
                let callee = match c.as_ref() {
                    Expr::Var(n) => Some(n.as_str()),
                    _ => None,
                };
                for (i, a) in args.iter().enumerate() {
                    // Only the pointer itself changes hands: `bump(p)`, not `show(p.x)`.
                    if !matches!(strip_cast(&a.value), Expr::Var(v) if v == self.p) {
                        continue;
                    }
                    let reads_only = callee.and_then(|n| self.by_value.get(n)).map_or(false, |v| v.get(i) == Some(&true));
                    if !reads_only {
                        self.hit = true;
                    }
                }
            }
        }
    }
    let mut v = N { p, by_value, hit: false };
    visit_block(body, &mut v);
    v.hit
}

/// `e` is the marker the parser leaves for a pointer declared without a value.
pub(crate) fn is_marker(e: &Expr) -> bool {
    marker_struct(e).is_some()
}

fn marker_struct(e: &Expr) -> Option<String> {
    if let Expr::Call(c, args) = e {
        if matches!(c.as_ref(), Expr::Var(n) if n == MARKER) {
            if let Some(Arg { value: Expr::Var(s), .. }) = args.first() {
                return Some(s.clone());
            }
        }
    }
    None
}

fn collect(b: &Block, out: &mut Vec<(String, String)>) {
    struct C<'a>(&'a mut Vec<(String, String)>);
    impl Visit for C<'_> {
        fn stmt(&mut self, s: &Stmt, _line: u32) {
            if let Stmt::Let { name, value, .. } = s {
                if let Some(sn) = marker_struct(value) {
                    self.0.push((name.clone(), sn));
                }
            }
        }
    }
    visit_block(b, &mut C(out));
}

/// `e` hands the pointer on as itself: `p`, `p as T`, or a struct literal field holding it.
fn direct(e: &Expr, p: &str) -> bool {
    match e {
        Expr::Var(v) => v == p,
        Expr::Cast(x, _) => direct(x, p),
        Expr::StructLit(_, fs) => fs.iter().any(|(_, v)| direct(v, p)),
        Expr::List(xs) => xs.iter().any(|x| direct(x, p)),
        _ => false,
    }
}

pub(crate) fn mentions(e: &Expr, p: &str) -> bool {
    match e {
        Expr::Var(v) => v == p,
        Expr::Binary(_, a, b) | Expr::Index(a, b) => mentions(a, p) || mentions(b, p),
        Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => mentions(x, p),
        Expr::Call(c, args) => mentions(c, p) || args.iter().any(|a| mentions(&a.value, p)),
        Expr::StructLit(_, fs) => fs.iter().any(|(_, v)| mentions(v, p)),
        Expr::List(xs) => xs.iter().any(|x| mentions(x, p)),
        _ => false,
    }
}

pub(crate) fn escapes(body: &Block, p: &str, params: &[String]) -> bool {
    struct E<'a> {
        p: &'a str,
        locals: Vec<String>,
        hit: bool,
        params: &'a [String],
    }
    impl Visit for E<'_> {
        fn stmt(&mut self, s: &Stmt, _line: u32) {
            match s {
                Stmt::Let { name, .. } => self.locals.push(name.clone()),
                Stmt::Return(Some(e)) if direct(e, self.p) => self.hit = true,
                Stmt::Assign { target, value } if direct(value, self.p) => {
                    let stored = match target {
                        Expr::Var(v) => !self.locals.contains(v) && !self.params.contains(v),
                        _ => true,
                    };
                    if stored {
                        self.hit = true;
                    }
                }
                Stmt::Spawn(e) if mentions(e, self.p) => self.hit = true,
                Stmt::Par(es) if es.iter().any(|e| mentions(e, self.p)) => self.hit = true,
                Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } if peers.iter().any(|e| mentions(e, self.p)) => self.hit = true,
                _ => {}
            }
        }
        fn expr(&mut self, e: &Expr, _line: u32) {
            if let Expr::Call(c, args) = e {
                if matches!(c.as_ref(), Expr::Var(n) if matches!(n.as_str(), "send" | "chan_send" | "channel_send"))
                    && args.iter().any(|a| direct(&a.value, self.p))
                {
                    self.hit = true;
                }
            }
        }
    }
    let mut v = E { p, locals: Vec::new(), hit: false, params };
    visit_block(body, &mut v);
    if let Some(t) = &body.tail {
        if direct(t, p) {
            v.hit = true;
        }
    }
    v.hit
}

fn rewrite(b: &mut Block, words: &HashMap<String, i64>) {
    for s in b.stmts.iter_mut() {
        match s {
            Stmt::Let { value, .. } => {
                if let Some(sn) = marker_struct(value) {
                    let bytes = scalar_size(&sn).unwrap_or_else(|| words.get(&sn).copied().unwrap_or(1) * 8);
                    let alloc = Expr::Call(
                        Box::new(Expr::Var("heap_alloc".to_string())),
                        vec![Arg { name: None, value: Expr::Int(bytes) }],
                    );
                    *value = Expr::Cast(Box::new(alloc), Type::Ptr(Box::new(Type::Named(sn))));
                }
            }
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => rewrite(body, words),
            Stmt::Expr(Expr::If { then_branch, else_branch, .. }) => {
                rewrite(then_branch, words);
                if let Some(eb) = else_branch {
                    rewrite(eb, words);
                }
            }
            _ => {}
        }
    }
}

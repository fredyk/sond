// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0026: `*p` and `*p = v` through a pointer to a number, in a file declared `unsafe`.
//!
//! The pointer pass has already accepted the program (a normal file never gets this far with a
//! dereference in it). This pass gives each access its width, which the pointee type decides, and
//! lowers it to the sized load and store the back ends already emit. Pointer arithmetic is in units
//! of the pointee, so `p + 1` on a `*u32` advances 4 bytes, and `ptr_of(b)` is the address of a
//! view's or slice's first element.

use crate::ast::{Arg, BinOp, Block, Expr, Function, Global, Param, Stmt, StructDef, Type, UnOp};
use std::collections::HashMap;

type Env = HashMap<String, Type>;

const SCALARS: [&str; 10] = ["i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "f32", "f64"];

/// How many bytes a scalar pointee takes.
fn width(name: &str) -> i64 {
    match name {
        "i8" | "u8" => 1,
        "i16" | "u16" => 2,
        "i32" | "u32" | "f32" => 4,
        _ => 8,
    }
}

fn scalar_pointee(ty: &Type) -> Option<&str> {
    match ty {
        Type::Ptr(inner) => match inner.as_ref() {
            Type::Named(n) if SCALARS.contains(&n.as_str()) => Some(n.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// A constant address spelled `ptr_from_int(0x8F)` (possibly cast) is the literal itself: targets
/// that need a literal register address (PIC16) read it from the lowered `peekN`/`pokeN`.
fn fold_constant_address(e: Expr) -> Expr {
    match e {
        Expr::Cast(inner, ty) => match fold_constant_address(*inner) {
            lit @ Expr::Int(_) => lit,
            other => Expr::Cast(Box::new(other), ty),
        },
        Expr::Call(callee, mut args)
            if matches!(callee.as_ref(), Expr::Var(n) if n == "ptr_from_int")
                && args.len() == 1
                && matches!(args[0].value, Expr::Int(_)) =>
        {
            args.remove(0).value
        }
        other => other,
    }
}

fn call(name: &str, mut args: Vec<Expr>) -> Expr {
    if (name.starts_with("peek") || name.starts_with("poke")) && !args.is_empty() {
        let first = std::mem::replace(&mut args[0], Expr::Int(0));
        args[0] = fold_constant_address(first);
    }
    Expr::Call(
        Box::new(Expr::Var(name.to_string())),
        args.into_iter().map(|value| Arg { name: None, value }).collect(),
    )
}

fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
    Expr::Binary(op, Box::new(l), Box::new(r))
}

struct Lowerer<'a> {
    structs: &'a [StructDef],
    fname: String,
}

pub fn lower_deref(
    funcs: &mut [Function],
    globals: &[Global],
    structs: &[StructDef],
) -> Result<(), String> {
    let mut genv = Env::new();
    for g in globals {
        if let Some(t) = &g.ty {
            genv.insert(g.name.clone(), t.clone());
        }
    }
    let mut errors = Vec::new();
    for f in funcs.iter_mut() {
        let mut env = genv.clone();
        for Param { name, ty } in &f.params {
            env.insert(name.clone(), ty.clone());
        }
        let mut lw = Lowerer { structs, fname: f.name.clone() };
        if let Err(e) = lw.block(&mut f.body, &env) {
            errors.push(e);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

impl Lowerer<'_> {
    fn field_type(&self, strukt: &str, field: &str) -> Option<Type> {
        self.structs
            .iter()
            .find(|s| s.name == strukt)
            .and_then(|s| s.fields.iter().find(|p| p.name == field))
            .map(|p| p.ty.clone())
    }

    /// The type of `e` where it is knowable from declarations alone.
    fn ptype(&self, e: &Expr, env: &Env) -> Option<Type> {
        match e {
            Expr::Var(n) => env.get(n).cloned(),
            Expr::Cast(_, t) => Some(t.clone()),
            Expr::Binary(BinOp::Add, l, r) => match (self.ptype(l, env), self.ptype(r, env)) {
                (Some(t @ Type::Ptr(_)), _) | (_, Some(t @ Type::Ptr(_))) => Some(t),
                _ => None,
            },
            Expr::Binary(BinOp::Sub, l, r) => match (self.ptype(l, env), self.ptype(r, env)) {
                (Some(t @ Type::Ptr(_)), Some(Type::Ptr(_))) => {
                    let _ = t;
                    None
                }
                (Some(t @ Type::Ptr(_)), _) => Some(t),
                _ => None,
            },
            Expr::Field(base, f) => match self.ptype(base, env)? {
                Type::Named(s) => self.field_type(&s, f),
                Type::Ptr(inner) => match *inner {
                    Type::Named(s) => self.field_type(&s, f),
                    _ => None,
                },
                _ => None,
            },
            Expr::Call(callee, args) if args.len() == 1 => match callee.as_ref() {
                Expr::Var(n) if n == "ptr_of" => match self.ptype(&args[0].value, env)? {
                    Type::View(elem, _) => Some(Type::Ptr(elem)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn who(&self) -> String {
        format!("function `{}`", self.fname)
    }

    fn block(&mut self, b: &mut Block, env: &Env) -> Result<(), String> {
        let mut inner = env.clone();
        for s in b.stmts.iter_mut() {
            self.stmt(s, &mut inner)?;
        }
        if let Some(tail) = b.tail.as_deref_mut() {
            self.expr(tail, &inner)?;
        }
        Ok(())
    }

    fn stmt(&mut self, s: &mut Stmt, env: &mut Env) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, value, array_len, refinement, .. } => {
                let known = self.ptype(value, env);
                self.expr(value, env)?;
                for r in refinement.iter_mut() {
                    self.expr(r, env)?;
                }
                let t = match (ty.as_ref(), array_len) {
                    (Some(t), _) => Some(t.clone()),
                    (None, Some(n)) => Some(Type::View(
                        Box::new(Type::Named("i64".to_string())),
                        Some(n.to_string()),
                    )),
                    (None, None) => known,
                };
                match t {
                    Some(t) => {
                        env.insert(name.clone(), t);
                    }
                    None => {
                        env.remove(name.as_str());
                    }
                }
                Ok(())
            }
            Stmt::Assign { target, value } => {
                if let Expr::Unary(UnOp::Deref, ptr) = target {
                    let pt = self.ptype(ptr, env);
                    let Some(pointee) = pt.as_ref().and_then(scalar_pointee).map(str::to_string)
                    else {
                        return Err(self.not_scalar(ptr));
                    };
                    self.expr(ptr, env)?;
                    self.expr(value, env)?;
                    check_literal_fits(&self.who(), &pointee, value)?;
                    let store = match pointee.as_str() {
                        "f32" => "pokef32",
                        "f64" => "pokef64",
                        "i8" | "u8" => "poke8",
                        "i16" | "u16" => "poke16",
                        "i32" | "u32" => "poke32",
                        _ => "poke64",
                    };
                    let p = std::mem::replace(ptr.as_mut(), Expr::Int(0));
                    let v = std::mem::replace(value, Expr::Int(0));
                    *s = Stmt::Expr(call(store, vec![p, v]));
                    return Ok(());
                }
                self.expr(target, env)?;
                self.expr(value, env)
            }
            Stmt::Return(v) => match v {
                Some(v) => self.expr(v, env),
                None => Ok(()),
            },
            Stmt::For { cond, invariant, body, .. } => {
                if let Some(c) = cond {
                    self.expr(c, env)?;
                }
                for i in invariant.iter_mut() {
                    self.expr(i, env)?;
                }
                self.block(body, env)
            }
            Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e, env),
            Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                for p in peers.iter_mut() {
                    self.expr(p, env)?;
                }
                Ok(())
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, n) in nodes.iter_mut() {
                    self.expr(n, env)?;
                }
                self.expr(yield_expr, env)
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body, env),
            Stmt::Break | Stmt::Continue => Ok(()),
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    fn not_scalar(&self, ptr: &Expr) -> String {
        format!(
            "{}: `*{}` needs a pointer to a number or to bytes (`*u8`, `*i32`, `*f64`...) whose \
             type is declared; a `*Struct` is reached with `p.field` [E2507]",
            self.who(),
            crate::ptrcheck::expr_as_written(ptr)
        )
    }

    fn expr(&mut self, e: &mut Expr, env: &Env) -> Result<(), String> {
        // What the expression IS comes from the shape it has now: decide before rewriting children.
        match e {
            Expr::Unary(UnOp::Deref, ptr) => {
                let pt = self.ptype(ptr, env);
                let Some(pointee) = pt.as_ref().and_then(scalar_pointee).map(str::to_string)
                else {
                    return Err(self.not_scalar(ptr));
                };
                self.expr(ptr, env)?;
                let p = std::mem::replace(ptr.as_mut(), Expr::Int(0));
                *e = load(&pointee, p);
                Ok(())
            }
            Expr::Binary(op @ (BinOp::Add | BinOp::Sub), l, r) => {
                let lt = self.ptype(l, env);
                let rt = self.ptype(r, env);
                self.expr(l, env)?;
                self.expr(r, env)?;
                let lw = lt.as_ref().and_then(scalar_pointee).map(width);
                let rw = rt.as_ref().and_then(scalar_pointee).map(width);
                match (lw, rw, &*op) {
                    // `p - q`: the distance in elements.
                    (Some(w), Some(_), BinOp::Sub) if w > 1 => {
                        let l2 = std::mem::replace(l.as_mut(), Expr::Int(0));
                        let r2 = std::mem::replace(r.as_mut(), Expr::Int(0));
                        *e = bin(BinOp::Div, bin(BinOp::Sub, l2, r2), Expr::Int(w));
                    }
                    (Some(w), None, _) if w > 1 => {
                        let scaled = bin(BinOp::Mul, std::mem::replace(r.as_mut(), Expr::Int(0)), Expr::Int(w));
                        **r = scaled;
                    }
                    (None, Some(w), BinOp::Add) if w > 1 => {
                        let scaled = bin(BinOp::Mul, std::mem::replace(l.as_mut(), Expr::Int(0)), Expr::Int(w));
                        **l = scaled;
                    }
                    _ => {}
                }
                Ok(())
            }
            Expr::Call(callee, args) if matches!(callee.as_ref(), Expr::Var(n) if n == "ptr_of") => {
                if args.len() != 1 {
                    return Err(format!("{}: `ptr_of` takes one view or slice", self.who()));
                }
                let t = self.ptype(&args[0].value, env);
                self.expr(&mut args[0].value, env)?;
                let a = std::mem::replace(&mut args[0].value, Expr::Int(0));
                *e = match t {
                    Some(Type::View(_, Some(_))) => a,
                    Some(Type::View(_, None)) => Expr::Field(Box::new(a), "ptr".to_string()),
                    _ => {
                        return Err(format!(
                            "{}: `ptr_of({})` needs a view `T[n]` or a slice `T[]` whose type is declared",
                            self.who(),
                            crate::ptrcheck::expr_as_written(&a)
                        ))
                    }
                };
                Ok(())
            }
            Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => self.expr(b, env),
            Expr::Call(c, args) => {
                self.expr(c, env)?;
                for a in args.iter_mut() {
                    self.expr(&mut a.value, env)?;
                }
                Ok(())
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.expr(x, env)?;
                }
                Ok(())
            }
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                self.expr(a, env)?;
                self.expr(b, env)
            }
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b, env)?;
                if let Some(x) = lo {
                    self.expr(x, env)?;
                }
                if let Some(x) = hi {
                    self.expr(x, env)?;
                }
                Ok(())
            }
            Expr::StructLit(_, fields) => {
                for (_, v) in fields.iter_mut() {
                    self.expr(v, env)?;
                }
                Ok(())
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond, env)?;
                self.block(then_branch, env)?;
                if let Some(b) = else_branch {
                    self.block(b, env)?;
                }
                Ok(())
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, env)?;
                for arm in arms.iter_mut() {
                    self.block(&mut arm.body, env)?;
                }
                Ok(())
            }
            Expr::Fork { body, .. } => self.block(body, env),
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => Ok(()),
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
}

/// The sized load for a pointee. A signed narrow pointee sign-extends: the zero-extending load
/// has its sign bit flipped and the bias taken off.
fn load(pointee: &str, p: Expr) -> Expr {
    let (name, bias) = match pointee {
        "u8" => ("peek8", 0),
        "i8" => ("peek8", 0x80),
        "u16" => ("peek16", 0),
        "i16" => ("peek16", 0x8000),
        "u32" => ("peek32", 0),
        "i32" => ("peek32", 0x8000_0000),
        "f32" => ("peekf32", 0),
        "f64" => ("peekf64", 0),
        _ => ("peek64", 0),
    };
    let raw = call(name, vec![p]);
    if bias == 0 {
        raw
    } else {
        bin(BinOp::Sub, bin(BinOp::BitXor, raw, Expr::Int(bias)), Expr::Int(bias))
    }
}

/// A literal stored through a pointer must fit the pointee (E2506).
fn check_literal_fits(who: &str, pointee: &str, value: &Expr) -> Result<(), String> {
    let n = match value {
        Expr::Int(n) => *n,
        Expr::Unary(UnOp::Neg, inner) => match inner.as_ref() {
            Expr::Int(n) => n.wrapping_neg(),
            _ => return Ok(()),
        },
        _ => return Ok(()),
    };
    let (lo, hi): (i128, i128) = match pointee {
        "u8" => (0, 255),
        "i8" => (-128, 127),
        "u16" => (0, 65_535),
        "i16" => (-32_768, 32_767),
        "u32" => (0, 4_294_967_295),
        "i32" => (-2_147_483_648, 2_147_483_647),
        _ => return Ok(()),
    };
    if (lo..=hi).contains(&(n as i128)) {
        Ok(())
    } else {
        Err(format!(
            "{who}: the literal {n} does not fit `*{pointee}` ({lo}..{hi}) [E2506]"
        ))
    }
}

/// RFC-0026 (E2505): the sized memory builtins `peekN`, `pokeN`, `peekf32/64` and `pokef32/64`
/// are not part of the language a person writes any more; `*p` replaces them. This scans the text
/// of the program a person wrote (never what the compiler appends itself) and returns the line and
/// the name of every call to one, comments and strings excluded because it works on tokens.
pub fn forbidden_memory_calls(src: &str) -> Vec<(u32, String)> {
    use crate::lexer::tokenize_located;
    use crate::token::Token;
    let (toks, lines, _cols) = tokenize_located(src);
    let mut out = Vec::new();
    for i in 0..toks.len().saturating_sub(1) {
        if let (Token::Ident(n), Token::LParen) = (&toks[i], &toks[i + 1]) {
            let sized = n
                .strip_prefix("peek")
                .or_else(|| n.strip_prefix("poke"))
                .is_some_and(|w| matches!(w, "8" | "16" | "32" | "64" | "f32" | "f64"));
            if sized {
                out.push((lines[i], n.clone()));
            }
        }
    }
    out
}

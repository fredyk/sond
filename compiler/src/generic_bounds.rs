// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0029 section 4, E2903: the body of a generic function may use a value of a type parameter
//! only as its constraints allow.
//!
//! Monomorphization checks each copy with its concrete types, so a body that compares two `T`s
//! under `where T: Equatable` used to fail only when some call made a copy for a type without `>`,
//! and then with an error about that copy. This pass types the body once against the constraint
//! set, before any copy is made, and whether or not anything instantiates it.
//!
//! A bare `T` may be moved: bound, passed to a parameter of type `T`, returned, stored. Every
//! other use needs a constraint that grants it:
//!
//! | use                                   | granted by                                |
//! |---------------------------------------|-------------------------------------------|
//! | `+ -`, unary `-`                      | Number, Integer, Float, Amount            |
//! | `*`                                   | Number, Integer, Float; Amount by a number|
//! | `/`                                   | Number, Integer, Float                    |
//! | `%`, `& | ^ << >> >>>`, `~`           | Integer                                   |
//! | `== !=`                               | Equatable and every set below it          |
//! | `< <= > >=`                           | Ordered, Number, Integer, Float, Amount   |
//! | `x as N` to a number type             | Number, Integer, Float                    |
//! | a call to a generic whose constraint  | a constraint of the caller that implies it|
//! | is on that parameter                  |                                           |
//!
//! Nothing grants a field, an index, a method, a condition (`if x`), `&& || not` or passing a `T`
//! where a concrete scalar type is declared. A constraint the language does not know (an author
//! `port`) grants no operator: a call that needs that same constraint is the one use it allows.
//!
//! The types come from declarations alone (parameters, annotated and inferred `let`s, struct
//! fields, return types); an expression whose type this pass cannot tell is not checked here, and
//! its copies are still checked one by one after monomorphization.

use crate::ast::*;
use crate::generics::{parse_text, split_applied, subst, type_text, GenericFn, GenericImpl, GenericStruct, TParam};
use std::collections::HashMap;

const NUMERIC: &[&str] = &["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64"];
const SCALAR: &[&str] = &["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "bool"];

/// The constraints of the language that a constraint implies (itself included). An author's
/// constraint implies only itself.
fn implied(bound: &str) -> Vec<&str> {
    match bound {
        "Integer" => vec!["Integer", "Number", "Ordered", "Equatable", "Copy"],
        "Float" => vec!["Float", "Number", "Ordered", "Equatable", "Copy"],
        "Number" => vec!["Number", "Ordered", "Equatable", "Copy"],
        "Ordered" => vec!["Ordered", "Equatable", "Copy"],
        "Equatable" => vec!["Equatable", "Copy"],
        "Amount" => vec!["Amount", "Copy"],
        other => vec![other],
    }
}

/// An operation on a value of a type parameter: what it is called in a message, and the
/// constraints that grant it (the first one is the one the message suggests).
struct Use {
    what: String,
    granted_by: &'static [&'static str],
}

fn binop_use(op: &BinOp, other_is_param: bool) -> (&'static str, &'static [&'static str]) {
    match op {
        BinOp::Add => ("+", &["Number", "Integer", "Float", "Amount"]),
        BinOp::Sub => ("-", &["Number", "Integer", "Float", "Amount"]),
        BinOp::Mul if other_is_param => ("*", &["Number", "Integer", "Float"]),
        BinOp::Mul => ("*", &["Number", "Integer", "Float", "Amount"]),
        BinOp::Div => ("/", &["Number", "Integer", "Float"]),
        BinOp::Mod => ("%", &["Integer"]),
        BinOp::BitAnd => ("&", &["Integer"]),
        BinOp::BitOr => ("|", &["Integer"]),
        BinOp::BitXor => ("^", &["Integer"]),
        BinOp::Shl => ("<<", &["Integer"]),
        BinOp::Shr => (">>", &["Integer"]),
        BinOp::LShr => (">>>", &["Integer"]),
        BinOp::Eq => ("==", &["Equatable", "Ordered", "Number", "Integer", "Float", "Amount"]),
        BinOp::Ne => ("!=", &["Equatable", "Ordered", "Number", "Integer", "Float", "Amount"]),
        BinOp::Lt => ("<", &["Ordered", "Number", "Integer", "Float", "Amount"]),
        BinOp::Gt => (">", &["Ordered", "Number", "Integer", "Float", "Amount"]),
        BinOp::Le => ("<=", &["Ordered", "Number", "Integer", "Float", "Amount"]),
        BinOp::Ge => (">=", &["Ordered", "Number", "Integer", "Float", "Amount"]),
        BinOp::And => ("&&", &[]),
        BinOp::Or => ("||", &[]),
        BinOp::Implies => ("==>", &[]),
        BinOp::In => ("in", &[]),
    }
}

/// What a generic function's checker knows about the program.
struct World<'a> {
    gfns: HashMap<&'a str, &'a GenericFn>,
    gstructs: HashMap<&'a str, &'a GenericStruct>,
    structs: HashMap<&'a str, &'a StructDef>,
    funcs: HashMap<&'a str, &'a Function>,
}

struct Body<'w, 'a> {
    world: &'w World<'a>,
    fname: String,
    /// The type parameters in scope and their constraints.
    params: HashMap<String, Vec<String>>,
    types: HashMap<String, Type>,
}

/// Checks every generic function and every method of a generic `impl` against the constraints of
/// its type parameters. All the refusals are reported together.
pub fn check(
    gfns: &[GenericFn],
    gstructs: &[GenericStruct],
    impls: &[GenericImpl],
    structs: &[StructDef],
    funcs: &[Function],
) -> Result<(), String> {
    let world = World {
        gfns: gfns.iter().map(|g| (g.func.name.as_str(), g)).collect(),
        gstructs: gstructs.iter().map(|g| (g.def.name.as_str(), g)).collect(),
        structs: structs.iter().map(|s| (s.name.as_str(), s)).collect(),
        funcs: funcs.iter().map(|f| (f.name.as_str(), f)).collect(),
    };
    let mut errors = Vec::new();
    for g in gfns {
        let params = g.tparams.iter().map(|p| (p.name.clone(), p.bounds.clone())).collect();
        errors.extend(Body::new(&world, &g.func, params).run(&g.func.body));
    }
    for i in impls {
        // The struct's parameters are named in the `impl` header; their constraints are the ones
        // the `impl<..>` list gives the same names.
        let params: HashMap<String, Vec<String>> = i
            .header_args
            .iter()
            .map(|a| {
                let bounds = i.tparams.iter().find(|p| &p.name == a).map(|p| p.bounds.clone()).unwrap_or_default();
                (a.clone(), bounds)
            })
            .collect();
        for m in &i.methods {
            errors.extend(Body::new(&world, m, params.clone()).run(&m.body));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

impl<'w, 'a> Body<'w, 'a> {
    fn new(world: &'w World<'a>, f: &Function, params: HashMap<String, Vec<String>>) -> Self {
        let types = f.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect();
        Body { world, fname: f.name.clone(), params, types }
    }

    fn run(mut self, body: &Block) -> Vec<String> {
        let mut errs = Vec::new();
        self.block(body, &mut errs);
        errs
    }

    /// The type parameter a type is, if it is one.
    fn param_of<'t>(&self, t: &'t Type) -> Option<&'t str> {
        match t {
            Type::Named(n) if self.params.contains_key(n) => Some(n.as_str()),
            _ => None,
        }
    }

    fn describe(&self, p: &str) -> String {
        let b = &self.params[p];
        if b.is_empty() {
            format!("`{p}` has no constraint, and a bare type parameter may only be moved (bound, passed, returned, stored)")
        } else {
            format!("`{p}: {}` does not grant it", b.join(" + "))
        }
    }

    fn refuse_use(&self, p: &str, at: &Expr, u: Use, errs: &mut Vec<String>) {
        let suggest = match u.granted_by.first() {
            Some(b) => format!("; it needs `{p}: {b}`"),
            None => String::from("; no constraint grants it"),
        };
        errs.push(format!(
            "function `{}`: `{}` {} a `{p}`, and {}{suggest} [E2903]",
            self.fname,
            crate::ptrcheck::expr_as_written(at),
            u.what,
            self.describe(p),
        ));
    }

    fn grants(&self, p: &str, by: &[&str]) -> bool {
        self.params[p].iter().any(|b| implied(b).iter().any(|x| by.contains(x)))
    }

    fn block(&mut self, b: &Block, errs: &mut Vec<String>) {
        for s in &b.stmts {
            self.stmt(s, errs);
        }
        if let Some(t) = &b.tail {
            self.expr(t, errs);
        }
    }

    fn stmt(&mut self, s: &Stmt, errs: &mut Vec<String>) {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                self.expr(value, errs);
                match ty.clone().or_else(|| self.type_of(value)) {
                    Some(t) => {
                        self.types.insert(name.clone(), t);
                    }
                    None => {
                        self.types.remove(name);
                    }
                }
            }
            Stmt::Assign { target, value } => {
                self.expr(target, errs);
                self.expr(value, errs);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e, errs),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    self.condition(c, errs);
                    self.expr(c, errs);
                }
                self.block(body, errs);
            }
            Stmt::Par(v) | Stmt::ParLet { peers: v, .. } | Stmt::ParReduce { peers: v, .. } => {
                v.iter().for_each(|e| self.expr(e, errs))
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                nodes.iter().for_each(|(_, e)| self.expr(e, errs));
                self.expr(yield_expr, errs);
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body, errs),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue | Stmt::Tx(_) => {}
        }
    }

    /// A value read as a truth value.
    fn condition(&self, c: &Expr, errs: &mut Vec<String>) {
        if let Some(t) = self.type_of(c)
            && let Some(p) = self.param_of(&t)
        {
            self.refuse_use(p, c, Use { what: "is read as a condition, which needs `bool`, not".into(), granted_by: &[] }, errs);
        }
    }

    fn expr(&mut self, e: &Expr, errs: &mut Vec<String>) {
        match e {
            Expr::Binary(op, l, r) => {
                self.expr(l, errs);
                self.expr(r, errs);
                let (lt, rt) = (self.type_of(l), self.type_of(r));
                let lp = lt.as_ref().and_then(|t| self.param_of(t)).map(str::to_string);
                let rp = rt.as_ref().and_then(|t| self.param_of(t)).map(str::to_string);
                if matches!(op, BinOp::And | BinOp::Or | BinOp::Implies) {
                    for (side, p) in [(l, &lp), (r, &rp)] {
                        if let Some(p) = p {
                            let (sym, _) = binop_use(op, false);
                            self.refuse_use(p, side, Use { what: format!("is an operand of `{sym}`, which needs `bool`, not"), granted_by: &[] }, errs);
                        }
                    }
                    return;
                }
                if let Some(p) = lp.clone().or(rp.clone()) {
                    let both = lp.is_some() && rp.is_some();
                    let (sym, by) = binop_use(op, both);
                    if !self.grants(&p, by) {
                        self.refuse_use(&p, e, Use { what: format!("applies `{sym}` to"), granted_by: by }, errs);
                    }
                }
            }
            Expr::Unary(op, x) => {
                self.expr(x, errs);
                if let Some(t) = self.type_of(x)
                    && let Some(p) = self.param_of(&t)
                {
                    let (what, by): (&str, &'static [&'static str]) = match op {
                        UnOp::Neg => ("negates", &["Number", "Integer", "Float", "Amount"]),
                        UnOp::BitNot => ("applies `~` to", &["Integer"]),
                        UnOp::Not => ("applies `not` to", &[]),
                        UnOp::Deref => ("dereferences", &[]),
                    };
                    if !self.grants(p, by) {
                        self.refuse_use(p, e, Use { what: what.into(), granted_by: by }, errs);
                    }
                }
            }
            Expr::Cast(x, to) => {
                self.expr(x, errs);
                if let Some(t) = self.type_of(x)
                    && let Some(p) = self.param_of(&t)
                    && self.param_of(to).is_none()
                {
                    let numeric = matches!(to, Type::Named(n) if NUMERIC.contains(&n.as_str()));
                    let by: &'static [&'static str] = if numeric { &["Number", "Integer", "Float"] } else { &[] };
                    if !self.grants(p, by) {
                        self.refuse_use(p, e, Use { what: format!("converts to `{}`", type_text(to)) + " from", granted_by: by }, errs);
                    }
                }
            }
            Expr::Field(b, f) => {
                self.expr(b, errs);
                if let Some(p) = self.type_of(b).and_then(|t| self.deref_param(&t)) {
                    self.refuse_use(&p, e, Use { what: format!("reads the field `{f}` of"), granted_by: &[] }, errs);
                }
            }
            Expr::Index(b, i) => {
                self.expr(b, errs);
                self.expr(i, errs);
                if let Some(p) = self.type_of(b).and_then(|t| self.deref_param(&t)) {
                    self.refuse_use(&p, e, Use { what: "indexes".into(), granted_by: &[] }, errs);
                }
            }
            Expr::Call(callee, args) => {
                for a in args {
                    self.expr(&a.value, errs);
                }
                match callee.as_ref() {
                    Expr::Var(name) => self.call(name, args, e, errs),
                    Expr::Field(b, m) => {
                        self.expr(b, errs);
                        if let Some(p) = self.type_of(b).and_then(|t| self.deref_param(&t)) {
                            self.refuse_use(&p, e, Use { what: format!("calls the method `{m}` of"), granted_by: &[] }, errs);
                        }
                    }
                    other => self.expr(other, errs),
                }
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.condition(cond, errs);
                self.expr(cond, errs);
                self.block(then_branch, errs);
                if let Some(b) = else_branch {
                    self.block(b, errs);
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, errs);
                for a in arms {
                    if let Some(b) = &a.binding {
                        self.types.remove(b);
                    }
                    self.block(&a.body, errs);
                }
            }
            Expr::List(xs) => xs.iter().for_each(|x| self.expr(x, errs)),
            Expr::StructLit(_, fields) => fields.iter().for_each(|(_, x)| self.expr(x, errs)),
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b, errs);
                for x in [lo, hi].into_iter().flatten() {
                    self.expr(x, errs);
                }
            }
            Expr::Fork { body, .. } => self.block(body, errs),
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) | Expr::Tx(_) => {}
        }
    }

    /// A type parameter reached directly or through one pointer (`T`, `*T`).
    fn deref_param(&self, t: &Type) -> Option<String> {
        match t {
            Type::Ptr(i) => self.param_of(i).map(str::to_string),
            other => self.param_of(other).map(str::to_string),
        }
    }

    fn call(&mut self, name: &str, args: &[Arg], at: &Expr, errs: &mut Vec<String>) {
        let base = split_applied(name).map(|(b, _)| b).unwrap_or_else(|| name.to_string());
        if let Some(g) = self.world.gfns.get(base.as_str()) {
            // Which of the callee's parameters each of ours stands for.
            let mut map: HashMap<String, Type> = HashMap::new();
            if let Some((_, explicit)) = split_applied(name) {
                for (tp, a) in g.tparams.iter().zip(explicit.iter()) {
                    map.insert(tp.name.clone(), parse_text(a));
                }
            }
            for (p, a) in g.func.params.iter().zip(args.iter()) {
                if let Some(at) = self.type_of(&a.value) {
                    unify(&p.ty, &at, &g.tparams, &mut map);
                }
            }
            for tp in &g.tparams {
                let Some(t) = map.get(&tp.name) else { continue };
                let Some(ours) = self.param_of(t).map(str::to_string) else { continue };
                for need in &tp.bounds {
                    let has = self.params[&ours].iter().any(|b| implied(b).contains(&need.as_str()));
                    if !has {
                        errs.push(format!(
                            "function `{}`: `{}` calls `{base}`, which requires `{}: {need}`, with a `{ours}`, and {}; it needs `{ours}: {need}` [E2903]",
                            self.fname,
                            crate::ptrcheck::expr_as_written(at),
                            tp.name,
                            self.describe(&ours),
                        ));
                    }
                }
            }
            return;
        }
        if let Some(f) = self.world.funcs.get(name) {
            for (p, a) in f.params.iter().zip(args.iter()) {
                let Type::Named(pt) = &p.ty else { continue };
                if !SCALAR.contains(&pt.as_str()) {
                    continue;
                }
                if let Some(t) = self.type_of(&a.value)
                    && let Some(ours) = self.param_of(&t)
                {
                    let ours = ours.to_string();
                    self.refuse_use(
                        &ours,
                        &a.value,
                        Use { what: format!("is passed to `{name}` as its `{pt}` parameter `{}`, which is", p.name), granted_by: &[] },
                        errs,
                    );
                }
            }
        }
    }

    fn field_type(&self, strukt: &str, field: &str) -> Option<Type> {
        if let Some((b, args)) = split_applied(strukt) {
            let gs = self.world.gstructs.get(b.as_str())?;
            let map: HashMap<String, Type> =
                gs.tparams.iter().zip(args.iter()).map(|(p, a)| (p.name.clone(), parse_text(a))).collect();
            let f = gs.def.fields.iter().find(|f| f.name == field)?;
            return Some(subst(&f.ty, &map));
        }
        self.world.structs.get(strukt)?.fields.iter().find(|f| f.name == field).map(|f| f.ty.clone())
    }

    /// The type of an expression where the declarations alone give it.
    fn type_of(&self, e: &Expr) -> Option<Type> {
        match e {
            Expr::Int(_) => Some(Type::Named("i64".into())),
            Expr::Bool(_) => Some(Type::Named("bool".into())),
            Expr::Str(_) => Some(Type::Named("string".into())),
            Expr::Var(n) => self.types.get(n).cloned(),
            Expr::Cast(_, t) => Some(t.clone()),
            Expr::Field(b, f) => {
                let bt = self.type_of(b)?;
                if f == "len" && matches!(bt, Type::View(..)) {
                    return Some(Type::Named("i64".into()));
                }
                let s = match bt {
                    Type::Named(s) => s,
                    Type::Ptr(i) => match *i {
                        Type::Named(s) => s,
                        _ => return None,
                    },
                    _ => return None,
                };
                if self.params.contains_key(&s) {
                    return None;
                }
                self.field_type(&s, f)
            }
            Expr::Index(b, _) => match self.type_of(b)? {
                Type::View(inner, _) => Some(*inner),
                _ => None,
            },
            Expr::Binary(op, l, r) => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or
                | BinOp::Implies | BinOp::In => Some(Type::Named("bool".into())),
                _ => {
                    let lt = self.type_of(l);
                    if lt.as_ref().is_some_and(|t| self.param_of(t).is_some()) {
                        return lt;
                    }
                    let rt = self.type_of(r);
                    if rt.as_ref().is_some_and(|t| self.param_of(t).is_some()) {
                        return rt;
                    }
                    lt
                }
            },
            Expr::Unary(UnOp::Not, _) => Some(Type::Named("bool".into())),
            Expr::Unary(UnOp::Deref, x) => match self.type_of(x)? {
                Type::Ptr(i) => Some(*i),
                _ => None,
            },
            Expr::Unary(_, x) => self.type_of(x),
            Expr::Call(c, args) => {
                let Expr::Var(n) = c.as_ref() else { return None };
                let base = split_applied(n).map(|(b, _)| b).unwrap_or_else(|| n.clone());
                if base == "size_of" {
                    return Some(Type::Named("i64".into()));
                }
                if let Some(g) = self.world.gfns.get(base.as_str()) {
                    let mut map = HashMap::new();
                    if let Some((_, explicit)) = split_applied(n) {
                        for (tp, a) in g.tparams.iter().zip(explicit.iter()) {
                            map.insert(tp.name.clone(), parse_text(a));
                        }
                    }
                    for (p, a) in g.func.params.iter().zip(args.iter()) {
                        if let Some(at) = self.type_of(&a.value) {
                            unify(&p.ty, &at, &g.tparams, &mut map);
                        }
                    }
                    let r = g.func.ret.as_ref()?;
                    // A result whose type parameter nothing determined is not known here.
                    if g.tparams.iter().any(|tp| !map.contains_key(&tp.name) && type_text(r).contains(&tp.name)) {
                        return None;
                    }
                    return Some(subst(r, &map));
                }
                self.world.funcs.get(n.as_str()).and_then(|f| f.ret.clone())
            }
            Expr::If { then_branch, .. } => then_branch.tail.as_deref().and_then(|t| self.type_of(t)),
            _ => None,
        }
    }
}

/// Binds the callee's type parameters to the caller's types, as `generics` does for inference.
fn unify(param: &Type, arg: &Type, tp: &[TParam], map: &mut HashMap<String, Type>) {
    match (param, arg) {
        (Type::Named(p), _) if tp.iter().any(|t| &t.name == p) => {
            map.entry(p.clone()).or_insert_with(|| arg.clone());
        }
        (Type::Named(p), Type::Named(a)) => {
            if let (Some((pb, pa)), Some((ab, aa))) = (split_applied(p), split_applied(a))
                && pb == ab
                && pa.len() == aa.len()
            {
                for (x, y) in pa.iter().zip(aa.iter()) {
                    unify(&parse_text(x), &parse_text(y), tp, map);
                }
            }
        }
        (Type::Ptr(p), Type::Ptr(a)) | (Type::View(p, _), Type::View(a, _)) => unify(p, a, tp, map),
        (Type::Named(_), Type::Ptr(a)) => unify(param, a, tp, map),
        (Type::Ptr(p), Type::Named(_)) => unify(p, arg, tp, map),
        _ => {}
    }
}

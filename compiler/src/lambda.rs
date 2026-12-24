// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0030: lambdas, lifted to named functions at compile time.
//!
//! The parser leaves a lambda as a marker call `__lambda_N()` and records its definition; a
//! function type `fn(A, B) -> R` is the named type `__fnty_N`. This pass, run once over the whole
//! program, turns every lambda into a top-level function `lmbd_anon_<counter>` whose first
//! parameters are the values it captured (by value), and every function that takes a function
//! as a parameter into one specialization per lambda it is called with. After it, no later pass
//! sees a lambda or a function type: only ordinary functions and direct calls.
//!
//! A function that is not known where it is used (returned by a call, read from a struct field or
//! an array element) is a FUNCTION VALUE. It is defunctionalized: the value is a `u32` tag, `0` for
//! "no function", `1..` for the functions of its signature that the program ever makes a value, and
//! calling it calls `__fncall_<sig>(tag, args..)`, a generated function that compares the tag and
//! makes the direct call. The whole program is known here, so the set of candidates is closed:
//! there is still no code pointer and no indirect call, every analysis sees ordinary direct calls
//! (the dispatcher calls each candidate, so what it may do is the union of what they do), and an
//! unset value stops the program (`__fn_unset`) instead of jumping anywhere. A lambda that becomes
//! a value may not capture anything (E3007): its captured values would have nowhere to live.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

pub const LAMBDA_PREFIX: &str = "__lambda_";
pub const FNTY_PREFIX: &str = "__fnty_";
/// The prefix of the function a `spawn { block }` becomes (RFC-0010): a lambda the parser wrote
/// for the block, lifted like any other, under a name that says where it came from.
pub const SPAWN_BLOCK_PREFIX: &str = "spawn_blk_";

/// Whether `name` is a function this pass made (a lambda or a spawn block), whose leading
/// parameters are captures nobody wrote.
pub fn is_lifted(name: &str) -> bool {
    name.starts_with("lmbd_anon_") || name.starts_with(SPAWN_BLOCK_PREFIX)
}

/// The generated dispatcher of the function values of one signature.
pub const FNCALL_PREFIX: &str = "__fncall_";
/// The builtin a dispatcher calls for a value that holds no function: it stops the program.
pub const FN_UNSET: &str = "__fn_unset";
/// What a function value is at run time: the tag of the function it holds.
const FN_VALUE_REPR: &str = "u32";

thread_local! {
    /// For each lifted lambda, the function it was written in (itself possibly a lifted lambda).
    /// Coverage names the functions a test file answers for, and a lifted lambda has a name nobody
    /// wrote, so it counts for whatever function holds it.
    static LIFTED_FROM: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
}

/// The function written in the source that `name` belongs to: `name` itself unless it is a lifted
/// lambda, then the function around the lambda, however deep it was nested.
pub fn written_in(name: &str) -> String {
    LIFTED_FROM.with(|m| {
        let m = m.borrow();
        let mut cur = name.to_string();
        while let Some(parent) = m.get(&cur) {
            cur = parent.clone();
        }
        cur
    })
}

/// A lambda as the parser read it.
#[derive(Debug, Clone)]
pub struct LambdaDef {
    pub params: Vec<(String, Option<Type>)>,
    pub ret: Option<Type>,
    pub body: Block,
    /// `fn(x) => expr`: the body is one expression (kept as the block's tail).
    pub expr_body: bool,
    pub line: u32,
    /// The body of a `spawn { block }`: it runs where it is written, so every capture is copied at
    /// the spawn and a `let mut` assigned later in the parent is no ambiguity (no E3001).
    pub spawned: bool,
}

/// A function type `fn(A, B) -> R`.
#[derive(Debug, Clone)]
pub struct FnType {
    pub params: Vec<Type>,
    pub ret: Option<Type>,
}

/// What a name that holds a lambda stands for: a function to call, with the captured values it
/// takes as its leading arguments.
#[derive(Clone)]
struct Bound {
    target: String,
    caps: Vec<Expr>,
    cap_types: Vec<Type>,
    /// The names it captured, as written (for E3007).
    cap_names: Vec<String>,
}

struct Lifter {
    lambdas: Vec<Option<LambdaDef>>,
    fn_types: Vec<FnType>,
    counter: usize,
    /// Functions made by this pass, appended to the program.
    made: Vec<Function>,
    /// Bindings a specialization starts with (its function-typed parameters).
    seeds: HashMap<String, HashMap<String, Bound>>,
    /// (callee, targets) -> the specialization's name.
    specs: HashMap<String, String>,
    templates: HashMap<String, Function>,
    funcs_by_name: HashSet<String>,
    /// `is_unsafe` and `is_harness` of the function being lifted: a lambda is written inside it, so it
    /// has the same standing.
    host: (bool, bool),
    /// The `unsafe { .. }` lines of the function being lifted: a lambda written inside one of them
    /// may use raw operations there, as the code around it may.
    host_blocks: Option<Vec<(u32, u32)>>,
    /// The name the `let` being lifted gives its lambda (E3005).
    binding: Option<String>,
    /// The signature of every function that can be made a value (not the templates).
    sigs: HashMap<String, FnType>,
    /// The result type of every function, templates and specializations included.
    rets: HashMap<String, Option<Type>>,
    /// The fields of every struct, by struct name.
    fields: HashMap<String, Vec<Param>>,
    /// One dispatcher per signature: the signature and the functions made values of it, in tag
    /// order (tag = position + 1).
    dispatch: Vec<(FnType, Vec<String>)>,
    /// Signature (as written) -> its index in `dispatch`.
    dispatch_ix: HashMap<String, usize>,
    /// The dispatchers some call goes through.
    dispatch_used: HashSet<usize>,
    /// The module-level bindings of a function type (or a table of them), by name.
    gtypes: HashMap<String, Type>,
}

struct Env {
    types: HashMap<String, Option<Type>>,
    bound: HashMap<String, Bound>,
    assigned: HashSet<String>,
    mutable: HashSet<String>,
    fname: String,
    /// The result of the function being lifted, when it is a function type (its index).
    ret_fn: Option<usize>,
}

fn is_fnty(t: &Type) -> bool {
    matches!(t, Type::Named(n) if n.starts_with(FNTY_PREFIX))
}

fn fnty_index(t: &Type) -> Option<usize> {
    match t {
        Type::Named(n) => n.strip_prefix(FNTY_PREFIX)?.parse().ok(),
        _ => None,
    }
}

fn marker_index(e: &Expr) -> Option<usize> {
    if let Expr::Call(c, args) = e {
        if let Expr::Var(n) = c.as_ref() {
            if args.is_empty() {
                return n.strip_prefix(LAMBDA_PREFIX)?.parse().ok();
            }
        }
    }
    None
}

/// The type a `let` without an annotation can be given from its value alone.
fn guess_type(value: &Expr) -> Option<Type> {
    match value {
        Expr::Int(_) => Some(Type::Named("i64".into())),
        Expr::Bool(_) => Some(Type::Named("bool".into())),
        Expr::Str(_) => Some(Type::Named("string".into())),
        Expr::StructLit(n, _) => Some(Type::Named(n.clone())),
        Expr::Binary(op, _, _) => match op {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or => {
                Some(Type::Named("bool".into()))
            }
            _ => Some(Type::Named("i64".into())),
        },
        _ => None,
    }
}

pub fn lift(
    funcs: &mut Vec<Function>,
    structs: &mut [StructDef],
    globals: &mut [Global],
    lambdas: Vec<LambdaDef>,
    fn_types: Vec<FnType>,
) -> Result<(), String> {
    if lambdas.is_empty() && fn_types.is_empty() {
        return refuse_value_calls(funcs);
    }
    LIFTED_FROM.with(|m| m.borrow_mut().clear());
    let mut lf = Lifter {
        lambdas: lambdas.into_iter().map(Some).collect(),
        fn_types,
        counter: 0,
        made: Vec::new(),
        seeds: HashMap::new(),
        specs: HashMap::new(),
        templates: HashMap::new(),
        funcs_by_name: funcs.iter().map(|f| f.name.clone()).collect(),
        host: (false, false),
        host_blocks: None,
        binding: None,
        sigs: HashMap::new(),
        rets: HashMap::new(),
        fields: structs.iter().map(|s| (s.name.clone(), s.fields.clone())).collect(),
        dispatch: Vec::new(),
        dispatch_ix: HashMap::new(),
        dispatch_used: HashSet::new(),
        gtypes: HashMap::new(),
    };
    for f in funcs.iter() {
        lf.rets.insert(f.name.clone(), f.ret.clone());
        if !f.params.iter().any(|p| is_fnty(&p.ty)) {
            lf.sigs.insert(f.name.clone(), FnType { params: f.params.iter().map(|p| p.ty.clone()).collect(), ret: f.ret.clone() });
        }
    }
    // A function that takes a function is a template: it is compiled only as the specializations
    // its callers ask for.
    let mut keep = Vec::new();
    for f in funcs.drain(..) {
        if f.params.iter().any(|p| is_fnty(&p.ty)) {
            lf.templates.insert(f.name.clone(), f);
        } else {
            keep.push(f);
        }
    }
    *funcs = keep;
    // A module-level function value: the name of a function or a lambda that captures nothing
    // (at module level there is nothing to capture), becoming its tag in `.data`.
    for g in globals.iter_mut() {
        lf.global(g)?;
    }
    let mut i = 0;
    let mut errors = Vec::new();
    loop {
        if i >= funcs.len() {
            if lf.made.is_empty() {
                break;
            }
            funcs.append(&mut lf.made);
            continue;
        }
        let mut f = funcs[i].clone();
        if let Err(e) = lf.function(&mut f) {
            errors.push(e);
        }
        funcs[i] = f;
        i += 1;
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    lf.make_dispatchers(funcs)?;
    // A module-level table of functions is a table of words (the one constant table every
    // backend writes); an element read from it is given back its tag type.
    let mut tables = HashSet::new();
    for g in globals.iter_mut() {
        if let Some(Type::View(_, Some(len))) = &g.ty
            && let Some(n) = lf.gtypes.get(&g.name).and_then(|_| len.parse::<i64>().ok())
        {
            tables.insert(g.name.clone());
            g.ty = None;
            g.array_len = Some(n);
        }
    }
    tables_are_indexed(funcs, &tables)?;
    // Past this pass a function type is what it is at run time: the tag.
    for f in funcs.iter_mut() {
        erase_function(f, &tables);
    }
    for s in structs.iter_mut() {
        for p in &mut s.fields {
            erase(&mut p.ty);
        }
    }
    for g in globals.iter_mut() {
        if let Some(t) = &mut g.ty {
            erase(t);
        }
    }
    Ok(())
}

/// A module-level table of functions is only indexed: handing it on whole would give its words
/// where tags are expected.
fn tables_are_indexed(funcs: &[Function], tables: &HashSet<String>) -> Result<(), String> {
    if tables.is_empty() {
        return Ok(());
    }
    for f in funcs {
        let (mut named, mut indexed) = (HashMap::new(), HashMap::new());
        walk_block(&f.body, &mut |x: &Expr| match x {
            Expr::Var(n) if tables.contains(n) => *named.entry(n.clone()).or_insert(0) += 1,
            Expr::Index(b, _) => {
                if let Expr::Var(n) = b.as_ref()
                    && tables.contains(n)
                {
                    *indexed.entry(n.clone()).or_insert(0) += 1;
                }
            }
            _ => {}
        });
        let mut names: Vec<_> = named.keys().cloned().collect();
        names.sort();
        for n in names {
            if named[&n] != indexed.get(&n).copied().unwrap_or(0) {
                return Err(format!(
                    "function `{}`: the module-level table of functions `{n}` is used whole: such a table is indexed (`{n}[i](x)`, `{n}[i] = f`); copy the functions you need into a local table to hand them on [E3003]",
                    f.name
                ));
            }
        }
    }
    Ok(())
}

/// With no function type in the program, nothing but a name can be called.
fn refuse_value_calls(funcs: &[Function]) -> Result<(), String> {
    for f in funcs {
        let mut found = None;
        walk_block(&f.body, &mut |x: &Expr| {
            if found.is_none()
                && let Expr::Call(c, _) = x
                && matches!(c.as_ref(), Expr::Index(..) | Expr::Call(..))
            {
                found = Some(crate::ptrcheck::expr_as_written(c));
            }
        });
        if let Some(w) = found {
            return Err(format!(
                "function `{}`: `{w}` is called, and it is not a function: only a function name or a value of function type (`fn(A) -> R`) can be called [E3006]",
                f.name
            ));
        }
    }
    Ok(())
}

/// Calls `on` for every expression of `b`, nested ones included (not inside lambdas).
fn walk_block(b: &Block, on: &mut dyn FnMut(&Expr)) {
    for s in &b.stmts {
        match s {
            Stmt::Let { value, .. } => walk_expr(value, on),
            Stmt::Assign { target, value } => {
                walk_expr(target, on);
                walk_expr(value, on);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => walk_expr(e, on),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    walk_expr(c, on);
                }
                walk_block(body, on);
            }
            Stmt::Par(v) => v.iter().for_each(|e| walk_expr(e, on)),
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => peers.iter().for_each(|e| walk_expr(e, on)),
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                nodes.iter().for_each(|(_, e)| walk_expr(e, on));
                walk_expr(yield_expr, on);
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => walk_block(body, on),
            _ => {}
        }
    }
    if let Some(t) = b.tail.as_deref() {
        walk_expr(t, on);
    }
}

fn walk_expr(e: &Expr, on: &mut dyn FnMut(&Expr)) {
    on(e);
    match e {
        Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => walk_expr(b, on),
        Expr::Call(c, args) => {
            walk_expr(c, on);
            args.iter().for_each(|a| walk_expr(&a.value, on));
        }
        Expr::List(xs) => xs.iter().for_each(|x| walk_expr(x, on)),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => {
            walk_expr(a, on);
            walk_expr(b, on);
        }
        Expr::SliceRange(b, lo, hi) => {
            walk_expr(b, on);
            if let Some(x) = lo {
                walk_expr(x, on);
            }
            if let Some(x) = hi {
                walk_expr(x, on);
            }
        }
        Expr::StructLit(_, fs) => fs.iter().for_each(|(_, v)| walk_expr(v, on)),
        Expr::If { cond, then_branch, else_branch } => {
            walk_expr(cond, on);
            walk_block(then_branch, on);
            if let Some(eb) = else_branch {
                walk_block(eb, on);
            }
        }
        Expr::Match { scrutinee, arms } => {
            walk_expr(scrutinee, on);
            arms.iter().for_each(|a| walk_block(&a.body, on));
        }
        Expr::Fork { body, .. } => walk_block(body, on),
        _ => {}
    }
}

/// `*S` and `**S` reach the fields of `S` with a dot, as `S` does.
fn strip_ptr(t: Type) -> Type {
    match t {
        Type::Ptr(i) => strip_ptr(*i),
        other => other,
    }
}

fn has_fnty(t: &Type) -> bool {
    match t {
        Type::Named(n) => n.starts_with(FNTY_PREFIX),
        Type::Ptr(i) | Type::View(i, _) => has_fnty(i),
    }
}

/// A function type becomes the tag that represents it at run time.
fn erase(t: &mut Type) {
    match t {
        Type::Named(n) if n.starts_with(FNTY_PREFIX) => *n = FN_VALUE_REPR.to_string(),
        Type::Named(_) => {}
        Type::Ptr(i) | Type::View(i, _) => erase(i),
    }
}

fn erase_function(f: &mut Function, tables: &HashSet<String>) {
    for p in &mut f.params {
        erase(&mut p.ty);
    }
    if let Some(r) = &mut f.ret {
        erase(r);
    }
    erase_block(&mut f.body, tables);
}

fn erase_block(b: &mut Block, tables: &HashSet<String>) {
    for s in &mut b.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    erase(t);
                }
                erase_expr(value, tables);
            }
            Stmt::Assign { target, value } => {
                match target {
                    Expr::Index(base, i) if matches!(base.as_ref(), Expr::Var(n) if tables.contains(n)) => {
                        erase_expr(i, tables)
                    }
                    _ => erase_expr(target, tables),
                }
                erase_expr(value, tables);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => erase_expr(e, tables),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    erase_expr(c, tables);
                }
                erase_block(body, tables);
            }
            Stmt::Par(v) => v.iter_mut().for_each(|x| erase_expr(x, tables)),
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => peers.iter_mut().for_each(|x| erase_expr(x, tables)),
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                nodes.iter_mut().for_each(|(_, e)| erase_expr(e, tables));
                erase_expr(yield_expr, tables);
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => erase_block(body, tables),
            _ => {}
        }
    }
    if let Some(t) = b.tail.as_deref_mut() {
        erase_expr(t, tables);
    }
}

fn erase_expr(e: &mut Expr, tables: &HashSet<String>) {
    // An element read from a module-level table of functions: the table is words, the value a tag.
    if let Expr::Index(base, i) = e
        && matches!(base.as_ref(), Expr::Var(n) if tables.contains(n))
    {
        erase_expr(i, tables);
        let read = std::mem::replace(e, Expr::Int(0));
        *e = Expr::Cast(Box::new(read), Type::Named(FN_VALUE_REPR.into()));
        return;
    }
    match e {
        Expr::Cast(b, t) => {
            erase(t);
            erase_expr(b, tables);
        }
        Expr::Field(b, _) | Expr::Unary(_, b) => erase_expr(b, tables),
        Expr::Call(c, args) => {
            erase_expr(c, tables);
            args.iter_mut().for_each(|a| erase_expr(&mut a.value, tables));
        }
        Expr::List(xs) => xs.iter_mut().for_each(|x| erase_expr(x, tables)),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => {
            erase_expr(a, tables);
            erase_expr(b, tables);
        }
        Expr::SliceRange(b, lo, hi) => {
            erase_expr(b, tables);
            if let Some(x) = lo {
                erase_expr(x, tables);
            }
            if let Some(x) = hi {
                erase_expr(x, tables);
            }
        }
        Expr::StructLit(_, fs) => fs.iter_mut().for_each(|(_, v)| erase_expr(v, tables)),
        Expr::If { cond, then_branch, else_branch } => {
            erase_expr(cond, tables);
            erase_block(then_branch, tables);
            if let Some(eb) = else_branch {
                erase_block(eb, tables);
            }
        }
        Expr::Match { scrutinee, arms } => {
            erase_expr(scrutinee, tables);
            arms.iter_mut().for_each(|a| erase_block(&mut a.body, tables));
        }
        Expr::Fork { body, .. } => erase_block(body, tables),
        _ => {}
    }
}

impl Lifter {
    /// A module-level binding: when it has a function type (or is a table of them), its value is
    /// the name of a function or a lambda, and it becomes the tag.
    fn global(&mut self, g: &mut Global) -> Result<(), String> {
        let Some(t) = g.ty.clone() else { return Ok(()) };
        if !has_fnty(&t) {
            return Ok(());
        }
        let k = match &t {
            Type::View(inner, _) => fnty_index(inner),
            other => fnty_index(other),
        };
        let Some(k) = k else {
            return Err(format!(
                "the module-level `{}` has a type built on a function type that is not a function type or a table of one [E3003]",
                g.name
            ));
        };
        let mut env = Env {
            types: HashMap::new(),
            bound: HashMap::new(),
            assigned: HashSet::new(),
            mutable: HashSet::new(),
            fname: g.name.clone(),
            ret_fn: None,
        };
        let name = g.name.clone();
        match (&t, &mut g.init) {
            (Type::View(_, len), Expr::List(xs)) => {
                if let Some(n) = len.as_deref().and_then(|l| l.parse::<usize>().ok())
                    && xs.len() < n
                {
                    return Err(format!(
                        "the module-level table `{name}` has {n} slots and is given {} functions: `{name}[{}]` could be called before it holds one. Give every slot where it is declared: `let {name}: .. = {{f, g, ..}}` [E3008]",
                        xs.len(),
                        xs.len()
                    ));
                }
                for (i, x) in xs.iter_mut().enumerate() {
                    self.global_value(x, k, &format!("`{name}[{i}]`"), &mut env)?;
                }
            }
            (Type::View(..), _) => {
                return Err(format!(
                    "the module-level table `{name}` holds functions and is given none: a slot of a function type must hold a function before it can be called. Give them where it is declared: `let {name}: .. = {{f, g}}` [E3008]"
                ));
            }
            (_, Expr::Int(0)) => {
                return Err(format!(
                    "the module-level `{name}` has a function type and is given no function: it could be called before it holds one. Give it one where it is declared: `let {name}: .. = f` [E3008]"
                ));
            }
            (_, init) => self.global_value(init, k, &format!("`{name}`"), &mut env)?,
        }
        self.gtypes.insert(name, t);
        Ok(())
    }

    /// The value of a module-level function binding: a function's name or a lambda, nothing
    /// computed (there is no code to run before `main`).
    fn global_value(&mut self, e: &mut Expr, k: usize, what: &str, env: &mut Env) -> Result<(), String> {
        let plain = marker_index(e).is_some()
            || matches!(&*e, Expr::Var(n) if self.sigs.contains_key(n.as_str()) || self.templates.contains_key(n.as_str()));
        if !plain {
            return Err(format!(
                "{what} is a module-level function value, and its value is `{}`: at module level a function value is the name of a function or a lambda that captures nothing, never something computed [E3003]",
                crate::ptrcheck::expr_as_written(e)
            ));
        }
        self.value(e, k, what, env)
    }

    /// The function-typed fields of the struct `t` (or of the struct `*t` points to).
    fn fn_fields(&self, t: &Type) -> Vec<String> {
        let Type::Named(sn) = strip_ptr(t.clone()) else { return Vec::new() };
        self.fields
            .get(&sn)
            .map(|fs| fs.iter().filter(|p| is_fnty(&p.ty)).map(|p| p.name.clone()).collect())
            .unwrap_or_default()
    }

    /// The slots of a function type a `let` leaves without a function: an array of a function
    /// type declared without its contents (or with fewer than its length), a struct declared
    /// without a value, or a struct literal that does not give a function field.
    fn unset_slots(&self, ty: Option<&Type>, value: &Expr) -> std::collections::BTreeSet<Slot> {
        let mut out = std::collections::BTreeSet::new();
        if let Expr::StructLit(sn, given) = value {
            for f in self.fn_fields(&Type::Named(sn.clone())) {
                if !given.iter().any(|(g, _)| g == &f) {
                    out.insert(Slot::Field(f));
                }
            }
            return out;
        }
        let Some(t) = ty else { return out };
        // Declared with no value: the parser gives `0`, or the zeroed allocation of a `*S`.
        let no_value = matches!(value, Expr::Int(0))
            || matches!(value, Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(n) if n == "__uninit_ptr"));
        match t {
            Type::View(inner, len) if is_fnty(inner) => {
                let given = match value {
                    Expr::List(xs) => xs.len() as i64,
                    _ => 0,
                };
                match len.as_deref().map(str::parse::<i64>) {
                    Some(Ok(n)) => (given..n).for_each(|i| {
                        out.insert(Slot::Elem(i));
                    }),
                    _ if given == 0 => {
                        out.insert(Slot::Every);
                    }
                    _ => {}
                }
            }
            _ if no_value && is_fnty(t) => {
                out.insert(Slot::Whole);
            }
            _ if no_value => {
                for f in self.fn_fields(t) {
                    out.insert(Slot::Field(f));
                }
            }
            _ => {}
        }
        out
    }

    /// E3008: no slot that holds a function is read before it is given one. A slot left without a
    /// function by its `let` must be assigned by a statement of the same block (`x.f = g`,
    /// `x[0] = g`) before anything reads it or takes `x` whole; an assignment inside a branch or a
    /// loop does not count, because it may not run.
    fn slots_are_set(&self, b: &Block, env: &Env) -> Result<(), String> {
        for (i, s) in b.stmts.iter().enumerate() {
            let Stmt::Let { name, ty, value, .. } = s else { continue };
            let mut pending = self.unset_slots(ty.as_ref(), value);
            if pending.is_empty() {
                continue;
            }
            let x = name.as_str();
            let fail = |slot: &Slot| {
                let shown = show_slot(x, slot);
                let fix = match slot {
                    Slot::Field(f) => format!("assign it (`{x}.{f} = some_function`) before `{x}` is used, or give it in the literal"),
                    Slot::Whole => format!("give it a function where it is declared (`let {x}: .. = some_function`) or assign one before it is used"),
                    _ => format!("assign it (`{shown} = some_function`) before `{x}` is used, or give the functions where `{x}` is declared (`= {{f, g}}`)"),
                };
                Err(format!(
                    "function `{}`: `{shown}` holds a function and may be called before it is given one: {fix}. An assignment inside an `if` or a loop does not count [E3008]",
                    env.fname
                ))
            };
            let rest = b.stmts[i + 1..].iter().map(Some).chain(std::iter::once(None));
            for next in rest {
                if pending.is_empty() {
                    break;
                }
                let mut bad = None;
                let mut check = |e: &Expr| {
                    if bad.is_none() {
                        bad = reads_unset(e, x, &pending);
                    }
                };
                match next {
                    Some(Stmt::Assign { target, value }) => {
                        check(value);
                        let set = match target {
                            Expr::Field(o, f) if matches!(o.as_ref(), Expr::Var(n) if n == x) => {
                                Some(Slot::Field(f.clone()))
                            }
                            Expr::Index(o, k) if matches!(o.as_ref(), Expr::Var(n) if n == x) => match k.as_ref() {
                                Expr::Int(k) => Some(Slot::Elem(*k)),
                                other => {
                                    check(other);
                                    None
                                }
                            },
                            Expr::Var(n) if n == x => {
                                if let Some(sl) = bad {
                                    return fail(&sl);
                                }
                                // The whole of `x` given again: what the new value leaves out.
                                pending = self.unset_slots(None, value);
                                continue;
                            }
                            other => {
                                check(other);
                                None
                            }
                        };
                        if let Some(sl) = bad {
                            return fail(&sl);
                        }
                        if let Some(sl) = set {
                            pending.remove(&sl);
                        }
                    }
                    // A new binding of the same name: what follows reads that one.
                    Some(Stmt::Let { name: again, value, .. }) if again == name => {
                        check(value);
                        if let Some(sl) = bad {
                            return fail(&sl);
                        }
                        break;
                    }
                    Some(other) => {
                        stmt_exprs(other, &mut check);
                        if let Some(sl) = bad {
                            return fail(&sl);
                        }
                    }
                    None => {
                        if let Some(t) = b.tail.as_deref() {
                            check(t);
                        }
                        if let Some(sl) = bad {
                            return fail(&sl);
                        }
                    }
                }
            }
        }
        // A struct literal that leaves a function field out anywhere but as the whole value of a
        // `let` or an assignment can never have it assigned.
        let mut exempt: HashSet<*const Expr> = HashSet::new();
        exempt_lits(b, &mut exempt);
        let mut missing = None;
        let mut look = |e: &Expr| {
            walk_expr(e, &mut |x: &Expr| {
                if missing.is_none()
                    && !exempt.contains(&(x as *const Expr))
                    && let Expr::StructLit(sn, given) = x
                    && let Some(f) = self.fn_fields(&Type::Named(sn.clone())).into_iter().find(|f| !given.iter().any(|(g, _)| g == f))
                {
                    missing = Some((sn.clone(), f));
                }
            });
        };
        for s in &b.stmts {
            stmt_exprs(s, &mut look);
        }
        if let Some(t) = b.tail.as_deref() {
            look(t);
        }
        if let Some((sn, f)) = missing {
            return Err(format!(
                "function `{}`: a `{sn}` literal leaves out `{f}`, which holds a function, and nothing can give it one before it is used: give it in the literal (`{sn} {{ {f}: some_function, .. }}`) [E3008]",
                env.fname
            ));
        }
        Ok(())
    }

    /// The type of the name `n`: a local or parameter, else a module-level function value.
    fn var_type(&self, n: &str, env: &Env) -> Option<Type> {
        match env.types.get(n) {
            Some(t) => t.clone(),
            None => self.gtypes.get(n).cloned(),
        }
    }

    /// Whether `n` names a value (a local, a parameter or a module-level function value) rather
    /// than a function.
    fn is_value_name(&self, n: &str, env: &Env) -> bool {
        env.types.contains_key(n) || self.gtypes.contains_key(n)
    }

    fn function(&mut self, f: &mut Function) -> Result<(), String> {
        self.host = (f.is_unsafe, f.is_harness);
        self.host_blocks = f.unsafe_blocks.clone();
        let mut env = Env {
            types: HashMap::new(),
            bound: self.seeds.remove(&f.name).unwrap_or_default(),
            assigned: HashSet::new(),
            mutable: HashSet::new(),
            fname: f.name.clone(),
            ret_fn: f.ret.as_ref().and_then(fnty_index),
        };
        for p in &f.params {
            env.types.insert(p.name.clone(), Some(p.ty.clone()));
        }
        declare_block(&f.body, &mut env);
        let mut body = std::mem::take(&mut f.body);
        let r = match env.ret_fn {
            // The tail is the result: a function value of the declared type.
            Some(k) => {
                let what = format!("the result of `{}`", f.name);
                self.value_block(&mut body, k, &what, &mut env)
            }
            None => self.block(&mut body, &mut env),
        };
        f.body = body;
        r
    }

    fn block(&mut self, b: &mut Block, env: &mut Env) -> Result<(), String> {
        self.stmts_of(b, env)?;
        if let Some(t) = b.tail.as_deref_mut() {
            self.expr(t, env)?;
        }
        Ok(())
    }

    /// A block whose tail is a function value of the type `k`.
    fn value_block(&mut self, b: &mut Block, k: usize, what: &str, env: &mut Env) -> Result<(), String> {
        self.stmts_of(b, env)?;
        if let Some(t) = b.tail.as_deref_mut() {
            self.value(t, k, what, env)?;
        }
        Ok(())
    }

    fn stmts_of(&mut self, b: &mut Block, env: &mut Env) -> Result<(), String> {
        self.slots_are_set(b, env)?;
        let stmts = std::mem::take(&mut b.stmts);
        let lines = std::mem::take(&mut b.stmt_lines);
        // A block with a tail keeps the tail's line after the statements' (ast::Block): it must
        // survive the statements this pass drops, or the tail would be reported on another line.
        let tail_line = if b.tail.is_some() { lines.get(stmts.len()).copied() } else { None };
        let mut out_stmts = Vec::with_capacity(stmts.len());
        let mut out_lines = Vec::new();
        for (k, mut s) in stmts.into_iter().enumerate() {
            let line = lines.get(k).copied().unwrap_or(0);
            // `let g = fn(...) => ...` or `let g = other_lambda_name`: a name for a lambda. A
            // `let mut` of a function type holds a value instead: it may be assigned another one.
            if let Stmt::Let { name, value, ty, mutable, .. } = &mut s
                && !*mutable
            {
                let annotated = ty.as_ref().and_then(fnty_index);
                self.binding = Some(name.clone());
                let expected = annotated.map(|k| self.fn_types[k].clone());
                let bound = self.as_bound(value, env, expected.as_ref());
                self.binding = None;
                if let Some(bd) = bound? {
                    if let Some(k) = annotated {
                        let what = format!("`{name}`");
                        self.same_sig(&self.bound_sig(&bd), k, &bd.target, &what, env)?;
                    }
                    env.bound.insert(name.clone(), bd);
                    continue;
                }
            }
            self.stmt(&mut s, env)?;
            out_stmts.push(s);
            out_lines.push(line);
        }
        b.stmts = out_stmts;
        out_lines.extend(tail_line);
        b.stmt_lines = if lines.is_empty() { Vec::new() } else { out_lines };
        Ok(())
    }

    fn stmt(&mut self, s: &mut Stmt, env: &mut Env) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                // `let f: fn(A) -> R = e`, and `let ops: Op[2] = {f, g}`.
                match ty.as_ref() {
                    Some(t) if fnty_index(t).is_some() => {
                        let k = fnty_index(t).expect("a function type");
                        let what = format!("`{name}`");
                        self.value(value, k, &what, env)?;
                        env.types.insert(name.clone(), Some(t.clone()));
                        return Ok(());
                    }
                    Some(Type::View(inner, _)) if fnty_index(inner).is_some() => {
                        let k = fnty_index(inner).expect("a function type");
                        if let Expr::List(xs) = value {
                            for (i, x) in xs.iter_mut().enumerate() {
                                let what = format!("`{name}[{i}]`");
                                self.value(x, k, &what, env)?;
                            }
                            return Ok(());
                        }
                        return self.expr(value, env);
                    }
                    _ => {}
                }
                // `let f = pick(true)`, `let g = f`: the binding holds a function value.
                if ty.is_none()
                    && let Some(t) = self.type_of(value, env).filter(|t| fnty_index(t).is_some())
                {
                    let k = fnty_index(&t).expect("a function type");
                    let what = format!("`{name}`");
                    self.value(value, k, &what, env)?;
                    env.types.insert(name.clone(), Some(t.clone()));
                    *ty = Some(t);
                    return Ok(());
                }
                self.expr(value, env)
            }
            Stmt::Assign { target, value } => {
                let tt = self.type_of(target, env);
                if !matches!(target, Expr::Var(_)) {
                    self.expr(target, env)?;
                }
                match tt.as_ref().and_then(fnty_index) {
                    Some(k) => {
                        let what = format!("`{}`", crate::ptrcheck::expr_as_written(target));
                        self.value(value, k, &what, env)
                    }
                    None => {
                        if let Expr::Var(_) = target {
                            self.expr(target, env)?;
                        }
                        self.expr(value, env)
                    }
                }
            }
            Stmt::Return(Some(e)) => match env.ret_fn {
                Some(k) => {
                    let what = format!("the result of `{}`", env.fname);
                    self.value(e, k, &what, env)
                }
                None => self.expr(e, env),
            },
            Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e, env),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    self.expr(c, env)?;
                }
                self.block(body, env)
            }
            Stmt::Par(v) => v.iter_mut().try_for_each(|e| self.expr(e, env)),
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                peers.iter_mut().try_for_each(|e| self.expr(e, env))
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes.iter_mut() {
                    self.expr(e, env)?;
                }
                self.expr(yield_expr, env)
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body, env),
            Stmt::Tx(tx) => {
                let (es, bs) = tx.parts_mut();
                es.into_iter().try_for_each(|e| self.expr(e, env))?;
                bs.into_iter().try_for_each(|b| self.block(b, env))
            }
            _ => Ok(()),
        }
    }

    fn expr(&mut self, e: &mut Expr, env: &mut Env) -> Result<(), String> {
        if marker_index(e).is_some() {
            return Err(format!(
                "function `{}`: a lambda is only valid as the value of a `let`, as an argument for a parameter of function type, or where a function type is expected (a result, a field, an array element); here no function type is expected [E3003]",
                env.fname
            ));
        }
        // A name that holds a function value is called, passed, returned or stored, and nothing else.
        if let Expr::Var(n) = e {
            if let Some(k) = self.var_type(n, env).as_ref().and_then(fnty_index) {
                return Err(format!(
                    "function `{}`: `{n}` is a function value of type `{}`; it can be called, passed where that type is expected, returned or stored, and it is not a number or any other value [E3006]",
                    env.fname,
                    self.show_ft(&self.fn_types[k].clone())
                ));
            }
            if env.bound.contains_key(n) {
                return Err(format!(
                    "function `{}`: `{n}` is a lambda; it can be called or passed where a function type is expected, and it is not a value of any other type [E3006]",
                    env.fname
                ));
            }
        }
        // `(fn(x) => x + 1)(3)`: the lambda is called where it is written, so it is lifted and the
        // call goes straight to the function it became.
        if let Expr::Call(callee, args) = e {
            if marker_index(callee).is_some() {
                if let Some(bd) = self.as_bound(callee, env, None)? {
                    for a in args.iter_mut() {
                        self.expr(&mut a.value, env)?;
                    }
                    let mut new_args: Vec<Arg> =
                        bd.caps.iter().map(|c| Arg { name: None, value: c.clone() }).collect();
                    new_args.append(args);
                    *e = Expr::Call(Box::new(Expr::Var(bd.target)), new_args);
                    return Ok(());
                }
            }
        }
        // A call to a name that holds a lambda, or to a function that takes functions.
        if let Expr::Call(callee, args) = e {
            if let Expr::Var(name) = callee.as_ref() {
                let name = name.clone();
                if let Some(bd) = env.bound.get(&name).cloned() {
                    let sig = self.bound_sig(&bd);
                    self.args_for(args, &sig, &name, env)?;
                    let mut new_args: Vec<Arg> =
                        bd.caps.iter().map(|c| Arg { name: None, value: c.clone() }).collect();
                    new_args.append(args);
                    *e = Expr::Call(Box::new(Expr::Var(bd.target)), new_args);
                    return Ok(());
                }
                if self.templates.contains_key(&name) {
                    return self.specialize_call(e, &name, env);
                }
            }
        }
        // A call of a function value: through the dispatcher of its signature.
        if let Expr::Call(callee, _) = e {
            let direct = matches!(callee.as_ref(), Expr::Var(n) if !self.is_value_name(n, env));
            if !direct
                && let Some(k) = self.type_of(callee, env).as_ref().and_then(fnty_index)
            {
                return self.call_value(e, k, env);
            }
            if matches!(callee.as_ref(), Expr::Index(..) | Expr::Call(..)) {
                return Err(format!(
                    "function `{}`: `{}` is called, and it is not a function: only a function name or a value of function type can be called [E3006]",
                    env.fname,
                    crate::ptrcheck::expr_as_written(callee)
                ));
            }
        }
        match e {
            Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => self.expr(b, env),
            Expr::Call(c, args) => {
                if !matches!(c.as_ref(), Expr::Var(_)) {
                    self.expr(c, env)?;
                }
                args.iter_mut().try_for_each(|a| self.expr(&mut a.value, env))
            }
            Expr::List(xs) => xs.iter_mut().try_for_each(|x| self.expr(x, env)),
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
            Expr::StructLit(sname, fields) => {
                let decl = self.fields.get(sname.as_str()).cloned().unwrap_or_default();
                for (fname, v) in fields.iter_mut() {
                    match decl.iter().find(|p| &p.name == fname).and_then(|p| fnty_index(&p.ty)) {
                        Some(k) => {
                            let what = format!("the field `{sname}.{fname}`");
                            self.value(v, k, &what, env)?;
                        }
                        None => self.expr(v, env)?,
                    }
                }
                Ok(())
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond, env)?;
                self.block(then_branch, env)?;
                if let Some(eb) = else_branch {
                    self.block(eb, env)?;
                }
                Ok(())
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, env)?;
                arms.iter_mut().try_for_each(|a| self.block(&mut a.body, env))
            }
            Expr::Fork { body, .. } => self.block(body, env),
            Expr::Tx(tx) => {
                let (es, bs) = tx.parts_mut();
                es.into_iter().try_for_each(|e| self.expr(e, env))?;
                bs.into_iter().try_for_each(|b| self.block(b, env))
            }
            _ => Ok(()),
        }
    }

    /// The arguments of a call whose callee has the signature `sig`: an argument for a parameter
    /// of function type is a function value of that type.
    fn args_for(&mut self, args: &mut [Arg], sig: &FnType, callee: &str, env: &mut Env) -> Result<(), String> {
        for (i, a) in args.iter_mut().enumerate() {
            match sig.params.get(i).and_then(fnty_index) {
                Some(k) => {
                    let what = format!("argument {} of `{callee}`", i + 1);
                    self.value(&mut a.value, k, &what, env)?;
                }
                None => self.expr(&mut a.value, env)?,
            }
        }
        Ok(())
    }

    /// `f(args)` where `f` is a function value of the type `k`: `__fncall_<d>(f, args)`.
    fn call_value(&mut self, e: &mut Expr, k: usize, env: &mut Env) -> Result<(), String> {
        let Expr::Call(callee, args) = e else { return Ok(()) };
        let ft = self.fn_types[k].clone();
        let shown = crate::ptrcheck::expr_as_written(callee);
        if args.len() != ft.params.len() {
            return Err(format!(
                "function `{}`: `{shown}` is a `{}`, which takes {} arguments, and the call gives {} [E3006]",
                env.fname,
                self.show_ft(&ft),
                ft.params.len(),
                args.len()
            ));
        }
        if !matches!(callee.as_ref(), Expr::Var(_)) {
            self.expr(callee, env)?;
        }
        self.args_for(args, &ft, &shown, env)?;
        let d = self.dispatcher(k);
        self.dispatch_used.insert(d);
        let mut new_args = vec![Arg { name: None, value: std::mem::replace(callee.as_mut(), Expr::Int(0)) }];
        new_args.append(args);
        *e = Expr::Call(Box::new(Expr::Var(format!("{FNCALL_PREFIX}{d}"))), new_args);
        Ok(())
    }

    /// `e` where a function value of the type `k` is expected (`what` says where, for the
    /// message): a function name or a lambda becomes its tag; any other expression must already
    /// be a function value of the same signature.
    fn value(&mut self, e: &mut Expr, k: usize, what: &str, env: &mut Env) -> Result<(), String> {
        let expected = self.fn_types[k].clone();
        if marker_index(e).is_some() {
            let bd = self.as_bound(e, env, Some(&expected))?.expect("a lambda is bound");
            self.no_captures(&bd, what, env)?;
            *e = self.tag_of(&bd.target, k, what, env)?;
            return Ok(());
        }
        if let Expr::Var(n) = e {
            let n = n.clone();
            if let Some(bd) = env.bound.get(&n).cloned() {
                self.no_captures(&bd, what, env)?;
                let sig = self.bound_sig(&bd);
                self.same_sig(&sig, k, &n, what, env)?;
                *e = self.tag_of(&bd.target, k, what, env)?;
                return Ok(());
            }
            let known = if self.is_value_name(&n, env) { Some(self.var_type(&n, env)) } else { None };
            match known {
                Some(t) => {
                    return match t.as_ref().and_then(fnty_index) {
                        Some(j) => {
                            let sig = self.fn_types[j].clone();
                            self.same_sig(&sig, k, &n, what, env)
                        }
                        None => Err(format!(
                            "function `{}`: {what} is a `{}`, and `{n}` is not a function [E3006]",
                            env.fname,
                            self.show_ft(&expected)
                        )),
                    };
                }
                None => {
                    if self.sigs.contains_key(&n) || self.templates.contains_key(&n) {
                        *e = self.tag_of(&n, k, what, env)?;
                        return Ok(());
                    }
                }
            }
        }
        if let Expr::If { cond, then_branch, else_branch } = e {
            self.expr(cond, env)?;
            self.value_block(then_branch, k, what, env)?;
            if let Some(eb) = else_branch {
                self.value_block(eb, k, what, env)?;
            }
            return Ok(());
        }
        self.expr(e, env)?;
        match self.type_of(e, env).as_ref().and_then(fnty_index) {
            Some(j) => {
                let sig = self.fn_types[j].clone();
                let shown = crate::ptrcheck::expr_as_written(e);
                self.same_sig(&sig, k, &shown, what, env)
            }
            None => Err(format!(
                "function `{}`: {what} is a `{}`, and `{}` is not a function [E3006]",
                env.fname,
                self.show_ft(&expected),
                crate::ptrcheck::expr_as_written(e)
            )),
        }
    }

    /// A lambda that becomes a value leaves the place it was written: it may not capture.
    fn no_captures(&self, bd: &Bound, what: &str, env: &Env) -> Result<(), String> {
        match bd.cap_names.first() {
            None => Ok(()),
            Some(c) => Err(format!(
                "function `{}`: the lambda escapes (it becomes {what}) and captures `{c}`: a lambda that leaves the call it is written in cannot capture, because its captured values would have nowhere to live. Pass `{c}` as a parameter of the lambda, or use the lambda only where it is written [E3007]",
                env.fname
            )),
        }
    }

    /// The signature of what a bound name calls, without its captured values.
    fn bound_sig(&self, bd: &Bound) -> FnType {
        match self.sigs.get(&bd.target) {
            Some(s) => FnType { params: s.params[bd.caps.len().min(s.params.len())..].to_vec(), ret: s.ret.clone() },
            None => FnType { params: vec![], ret: None },
        }
    }

    fn same_sig(&self, got: &FnType, k: usize, name: &str, what: &str, env: &Env) -> Result<(), String> {
        let want = self.show_ft(&self.fn_types[k]);
        let have = self.show_ft(got);
        if want == have {
            return Ok(());
        }
        let who = if name.starts_with("lmbd_anon_") { "the lambda".to_string() } else { format!("`{name}`") };
        Err(format!(
            "function `{}`: {what} is a `{want}`, and {who} is a `{have}` [E3006]",
            env.fname
        ))
    }

    /// The tag of `target` among the function values of the type `k`.
    fn tag_of(&mut self, target: &str, k: usize, what: &str, env: &Env) -> Result<Expr, String> {
        let Some(sig) = self.sigs.get(target).cloned() else {
            return Err(format!(
                "function `{}`: `{target}` takes a function as a parameter, so it is compiled once per callback and has no single value to be {what}; wrap the call in a lambda that passes the callback [E3006]",
                env.fname
            ));
        };
        self.same_sig(&sig, k, target, what, env)?;
        let d = self.dispatcher(k);
        let cands = &mut self.dispatch[d].1;
        let pos = match cands.iter().position(|c| c == target) {
            Some(p) => p,
            None => {
                cands.push(target.to_string());
                cands.len() - 1
            }
        };
        Ok(Expr::Int(pos as i64 + 1))
    }

    /// The dispatcher of the signature of the type `k`.
    fn dispatcher(&mut self, k: usize) -> usize {
        let ft = self.fn_types[k].clone();
        let key = self.show_ft(&ft);
        if let Some(&d) = self.dispatch_ix.get(&key) {
            return d;
        }
        self.dispatch.push((ft, Vec::new()));
        self.dispatch_ix.insert(key, self.dispatch.len() - 1);
        self.dispatch.len() - 1
    }

    /// One `__fncall_<d>(f: u32, a0, a1, ..) -> R` per signature some call goes through: a chain of
    /// tag comparisons ending in a direct call each, and `__fn_unset()` for a value set to nothing.
    fn make_dispatchers(&mut self, funcs: &mut Vec<Function>) -> Result<(), String> {
        let mut used: Vec<usize> = self.dispatch_used.iter().copied().collect();
        used.sort();
        for d in used {
            let (ft, cands) = self.dispatch[d].clone();
            if cands.is_empty() {
                return Err(format!(
                    "a function value of type `{}` is called, and no function of that type is ever made a value: the call could only stop the program [E3006]",
                    self.show_ft(&ft)
                ));
            }
            let mut params = vec![Param { name: "__fv".into(), ty: Type::Named(FN_VALUE_REPR.into()) }];
            for (i, t) in ft.params.iter().enumerate() {
                params.push(Param { name: format!("__a{i}"), ty: t.clone() });
            }
            let call_of = |c: &str| {
                Expr::Call(
                    Box::new(Expr::Var(c.to_string())),
                    (0..ft.params.len()).map(|i| Arg { name: None, value: Expr::Var(format!("__a{i}")) }).collect(),
                )
            };
            let unit = ft.ret.is_none();
            let leaf = |call: Expr| -> Block {
                if unit {
                    Block { stmts: vec![Stmt::Expr(call)], tail: None, stmt_lines: vec![] }
                } else {
                    Block { stmts: vec![], tail: Some(Box::new(call)), stmt_lines: vec![] }
                }
            };
            // Nothing set: stop. The call after it is never reached; it gives the block its type.
            let last = cands.last().expect("a candidate").clone();
            let mut chain = {
                let mut b = leaf(call_of(&last));
                b.insert_stmt(0, Stmt::Expr(Expr::Call(Box::new(Expr::Var(FN_UNSET.into())), vec![])), 0);
                b
            };
            for (i, c) in cands.iter().enumerate().rev() {
                let cond = Expr::Binary(BinOp::Eq, Box::new(Expr::Var("__fv".into())), Box::new(Expr::Int(i as i64 + 1)));
                let e = Expr::If { cond: Box::new(cond), then_branch: Box::new(leaf(call_of(c))), else_branch: Some(Box::new(chain)) };
                chain = if unit {
                    Block { stmts: vec![Stmt::Expr(e)], tail: None, stmt_lines: vec![] }
                } else {
                    Block { stmts: vec![], tail: Some(Box::new(e)), stmt_lines: vec![] }
                };
            }
            funcs.push(Function {
                vis: Visibility::Priv,
                name: format!("{FNCALL_PREFIX}{d}"),
                params,
                ret_name: None,
                ret: ft.ret.clone(),
                requires: vec![],
                ensures: vec![],
                effects: vec![],
                declares_effects: false,
                is_interrupt: false,
                is_wrapping: false,
                is_test: false,
                test_name: None,
                is_harness: false,
                is_unsafe: false,
                unsafe_blocks: None,
                target_features: vec![],
                attrs: vec![],
                body: chain,
                origin: Origin::default(),
            });
        }
        Ok(())
    }

    /// A type as it is written: `fn(i32, i32) -> i32`, `*Point`, `u8[]`.
    fn show(&self, t: &Type) -> String {
        match t {
            Type::Named(n) => match fnty_index(t) {
                Some(k) => self.show_ft(&self.fn_types[k]),
                None => n.clone(),
            },
            Type::Ptr(i) => format!("*{}", self.show(i)),
            Type::View(i, None) => format!("{}[]", self.show(i)),
            Type::View(i, Some(n)) => format!("{}[{n}]", self.show(i)),
        }
    }

    fn show_ft(&self, ft: &FnType) -> String {
        let ps: Vec<String> = ft.params.iter().map(|p| self.show(p)).collect();
        match &ft.ret {
            Some(r) => format!("fn({}) -> {}", ps.join(", "), self.show(r)),
            None => format!("fn({})", ps.join(", ")),
        }
    }

    /// The type of `e` as far as this pass needs it: enough to tell a function value and its
    /// signature (a local or parameter, a call's result, a struct field, an array element).
    fn type_of(&self, e: &Expr, env: &Env) -> Option<Type> {
        match e {
            Expr::Var(n) => self.var_type(n, env),
            Expr::Call(c, _) => match c.as_ref() {
                Expr::Var(n) if !self.is_value_name(n, env) => self.rets.get(n).cloned().flatten(),
                other => {
                    let k = fnty_index(&self.type_of(other, env)?)?;
                    self.fn_types[k].ret.clone()
                }
            },
            Expr::Field(b, f) => {
                let Type::Named(sn) = strip_ptr(self.type_of(b, env)?) else { return None };
                self.fields.get(&sn)?.iter().find(|p| &p.name == f).map(|p| p.ty.clone())
            }
            Expr::Index(b, _) => match self.type_of(b, env)? {
                Type::View(i, _) => Some(*i),
                _ => None,
            },
            _ => None,
        }
    }

    /// `callee(args)` where `callee` takes functions: one specialization per set of lambdas.
    fn specialize_call(&mut self, e: &mut Expr, callee: &str, env: &mut Env) -> Result<(), String> {
        let Expr::Call(_, args) = e else { return Ok(()) };
        let tpl = self.templates.get(callee).cloned().expect("a template");
        if args.len() != tpl.params.len() {
            return Err(format!(
                "function `{}`: `{callee}` takes {} arguments and the call gives {}",
                env.fname,
                tpl.params.len(),
                args.len()
            ));
        }
        let mut new_args: Vec<Arg> = Vec::new();
        let mut extra: Vec<Arg> = Vec::new();
        let mut key = String::from(callee);
        let mut seed: HashMap<String, Bound> = HashMap::new();
        let mut new_params: Vec<Param> = Vec::new();
        let mut cap_params: Vec<Param> = Vec::new();
        for (k, p) in tpl.params.iter().enumerate() {
            if let Some(ix) = fnty_index(&p.ty) {
                let expected = self.fn_types[ix].clone();
                let bd = match self.as_bound(&mut args[k].value, env, Some(&expected))? {
                    Some(b) => b,
                    None => {
                        // Not known here: a function value, passed on as one.
                        let what = format!("argument {} of `{callee}` (the parameter `{}`)", k + 1, p.name);
                        let mut a = args[k].clone();
                        self.value(&mut a.value, ix, &what, env)?;
                        key.push_str("__dyn");
                        new_args.push(a);
                        new_params.push(p.clone());
                        continue;
                    }
                };
                let what = format!("argument {} of `{callee}` (the parameter `{}`)", k + 1, p.name);
                let got = self.bound_sig(&bd);
                self.same_sig(&got, ix, &bd.target, &what, env)?;
                key.push_str(&format!("__{}", bd.target));
                // The captured values travel as extra parameters of the specialization.
                let mut local_caps = Vec::new();
                for (c, (cexpr, cty)) in bd.caps.iter().zip(bd.cap_types.iter()).enumerate() {
                    let pname = format!("__cap_{}_{}", p.name, c);
                    cap_params.push(Param { name: pname.clone(), ty: cty.clone() });
                    local_caps.push(Expr::Var(pname));
                    extra.push(Arg { name: None, value: cexpr.clone() });
                }
                seed.insert(
                    p.name.clone(),
                    Bound {
                        target: bd.target.clone(),
                        caps: local_caps,
                        cap_types: bd.cap_types.clone(),
                        cap_names: bd.cap_names.clone(),
                    },
                );
            } else {
                let mut a = args[k].clone();
                self.expr(&mut a.value, env)?;
                new_args.push(a);
                new_params.push(p.clone());
            }
        }
        new_args.extend(extra);
        new_params.extend(cap_params);
        let spec_name = key.clone();
        if !self.specs.contains_key(&key) {
            let mut f = tpl.clone();
            f.name = spec_name.clone();
            f.params = new_params;
            self.seeds.insert(spec_name.clone(), seed);
            self.specs.insert(key.clone(), spec_name.clone());
            self.funcs_by_name.insert(spec_name.clone());
            self.rets.insert(spec_name.clone(), f.ret.clone());
            self.made.push(f);
        }
        *e = Expr::Call(Box::new(Expr::Var(spec_name)), new_args);
        Ok(())
    }

    /// If `e` is a lambda, or the name of one, or the name of a function: what to call.
    fn as_bound(
        &mut self,
        e: &mut Expr,
        env: &mut Env,
        expected: Option<&FnType>,
    ) -> Result<Option<Bound>, String> {
        if let Some(n) = marker_index(e) {
            return self.lift_lambda(n, env, expected).map(Some);
        }
        if let Expr::Var(name) = e {
            if let Some(b) = env.bound.get(name) {
                return Ok(Some(b.clone()));
            }
            if !self.is_value_name(name, env) && self.funcs_by_name.contains(name) {
                return Ok(Some(Bound { target: name.clone(), caps: vec![], cap_types: vec![], cap_names: vec![] }));
            }
        }
        Ok(None)
    }

    fn lift_lambda(&mut self, n: usize, env: &mut Env, expected: Option<&FnType>) -> Result<Bound, String> {
        let def = self.lambdas[n].take().ok_or_else(|| {
            format!("function `{}`: a lambda is used twice, and each is written where it is used [E3003]", env.fname)
        })?;
        // Names declared by the lambda itself.
        let mut locals: HashSet<String> = def.params.iter().map(|(p, _)| p.clone()).collect();
        let mut inner = Env {
            types: HashMap::new(),
            bound: HashMap::new(),
            assigned: HashSet::new(),
            mutable: HashSet::new(),
            fname: env.fname.clone(),
            ret_fn: None,
        };
        declare_block(&def.body, &mut inner);
        locals.extend(inner.types.keys().cloned());
        // What it mentions from the function around it, in order of first use.
        let mut used: Vec<String> = Vec::new();
        let mut assigned_inside: HashSet<String> = HashSet::new();
        self.collect_uses(&def.body, &mut used, &mut assigned_inside);
        if let Some(me) = self.binding.take() {
            if used.contains(&me) && !locals.contains(&me) {
                return Err(format!(
                    "function `{}`: the lambda `{me}` calls itself; a lambda has no name inside its own body, so write a named function for a recursion [E3005]",
                    env.fname
                ));
            }
        }
        let what = if def.spawned { "the spawn block" } else { "the lambda" };
        let mut caps: Vec<String> = Vec::new();
        for u in used {
            if !locals.contains(&u) && env.types.contains_key(&u) && !caps.contains(&u) {
                caps.push(u);
            }
        }
        let mut cap_params = Vec::new();
        let mut cap_exprs = Vec::new();
        let mut cap_types = Vec::new();
        for c in &caps {
            if assigned_inside.contains(c) {
                return Err(format!(
                    "function `{}`: {what} assigns to `{c}`, which it captured by value; assign through a pointer or return the value instead [E3002]",
                    env.fname
                ));
            }
            if !def.spawned && env.mutable.contains(c) && env.assigned.contains(c) {
                return Err(format!(
                    "function `{}`: the lambda captures `{c}`, a `let mut` that is assigned later; the lambda would keep the value it had when it was written. Bind a copy with `let` first [E3001]",
                    env.fname
                ));
            }
            let Some(Some(ty)) = env.types.get(c).cloned() else {
                return Err(format!(
                    "function `{}`: {what} captures `{c}` and its type is not written; annotate it: `let {c}: T = ...` [E3004]",
                    env.fname
                ));
            };
            cap_params.push(Param { name: c.clone(), ty: ty.clone() });
            cap_exprs.push(Expr::Var(c.clone()));
            cap_types.push(ty);
        }
        // Parameter and result types: written, or given by the function type it is passed for.
        let mut params = cap_params;
        for (k, (pn, pt)) in def.params.iter().enumerate() {
            let ty = pt
                .clone()
                .or_else(|| expected.and_then(|x| x.params.get(k).cloned()))
                .ok_or_else(|| {
                    format!(
                        "function `{}`: the type of the lambda parameter `{pn}` cannot be inferred; write `{pn}: T` [E3004]",
                        env.fname
                    )
                })?;
            params.push(Param { name: pn.clone(), ty });
        }
        let ret = match (&def.ret, expected) {
            (Some(r), _) => Some(r.clone()),
            (None, Some(x)) => x.ret.clone(),
            (None, None) => {
                if def.expr_body {
                    def.body.tail.as_deref().and_then(guess_type)
                } else {
                    None
                }
            }
        };
        let name = if def.spawned {
            format!("{SPAWN_BLOCK_PREFIX}{}", self.counter)
        } else {
            format!("lmbd_anon_{}", self.counter)
        };
        self.counter += 1;
        let f = Function {
            vis: Visibility::Priv,
            name: name.clone(),
            params,
            ret_name: None,
            ret,
            requires: vec![],
            ensures: vec![],
            effects: vec![],
            declares_effects: false,
            is_interrupt: false,
            is_wrapping: false,
            is_test: false,
            test_name: None,
            is_harness: self.host.1,
            is_unsafe: self.host.0,
            unsafe_blocks: self.host_blocks.clone(),
            target_features: vec![],
            attrs: vec![],
            body: def.body,
            origin: Origin::default(),
        };
        self.funcs_by_name.insert(name.clone());
        self.rets.insert(name.clone(), f.ret.clone());
        self.sigs.insert(name.clone(), FnType { params: f.params.iter().map(|p| p.ty.clone()).collect(), ret: f.ret.clone() });
        LIFTED_FROM.with(|m| m.borrow_mut().insert(name.clone(), env.fname.clone()));
        self.made.push(f);
        let _ = def.line;
        Ok(Bound { target: name, caps: cap_exprs, cap_types, cap_names: caps })
    }

    /// Every variable a block names (in order) and every variable it assigns to, nested lambdas
    /// included.
    fn collect_uses(&self, b: &Block, used: &mut Vec<String>, assigned: &mut HashSet<String>) {
        fn expr(me: &Lifter, e: &Expr, used: &mut Vec<String>, assigned: &mut HashSet<String>) {
            if let Some(n) = marker_index(e) {
                if let Some(Some(d)) = me.lambdas.get(n) {
                    me.collect_uses(&d.body, used, assigned);
                }
                return;
            }
            match e {
                Expr::Var(n) => used.push(n.clone()),
                Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => expr(me, b, used, assigned),
                Expr::Call(c, args) => {
                    expr(me, c, used, assigned);
                    for a in args {
                        expr(me, &a.value, used, assigned);
                    }
                }
                Expr::List(xs) => xs.iter().for_each(|x| expr(me, x, used, assigned)),
                Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                    expr(me, a, used, assigned);
                    expr(me, b, used, assigned);
                }
                Expr::SliceRange(b, lo, hi) => {
                    expr(me, b, used, assigned);
                    if let Some(x) = lo {
                        expr(me, x, used, assigned);
                    }
                    if let Some(x) = hi {
                        expr(me, x, used, assigned);
                    }
                }
                Expr::StructLit(_, fs) => fs.iter().for_each(|(_, v)| expr(me, v, used, assigned)),
                Expr::If { cond, then_branch, else_branch } => {
                    expr(me, cond, used, assigned);
                    me.collect_uses(then_branch, used, assigned);
                    if let Some(eb) = else_branch {
                        me.collect_uses(eb, used, assigned);
                    }
                }
                Expr::Match { scrutinee, arms } => {
                    expr(me, scrutinee, used, assigned);
                    arms.iter().for_each(|a| me.collect_uses(&a.body, used, assigned));
                }
                Expr::Fork { body, .. } => me.collect_uses(body, used, assigned),
                Expr::Tx(tx) => {
                    let (es, bs) = tx.parts();
                    es.into_iter().for_each(|e| expr(me, e, used, assigned));
                    bs.into_iter().for_each(|b| me.collect_uses(b, used, assigned));
                }
                _ => {}
            }
        }
        for s in &b.stmts {
            match s {
                Stmt::Let { value, .. } => expr(self, value, used, assigned),
                Stmt::Assign { target, value } => {
                    if let Expr::Var(n) = target {
                        assigned.insert(n.clone());
                    }
                    expr(self, target, used, assigned);
                    expr(self, value, used, assigned);
                }
                Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => expr(self, e, used, assigned),
                Stmt::For { cond, body, .. } => {
                    if let Some(c) = cond {
                        expr(self, c, used, assigned);
                    }
                    self.collect_uses(body, used, assigned);
                }
                Stmt::Par(v) => v.iter().for_each(|e| expr(self, e, used, assigned)),
                Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                    peers.iter().for_each(|e| expr(self, e, used, assigned))
                }
                Stmt::GraphLet { nodes, yield_expr, .. } => {
                    nodes.iter().for_each(|(_, e)| expr(self, e, used, assigned));
                    expr(self, yield_expr, used, assigned);
                }
                Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.collect_uses(body, used, assigned),
                Stmt::Tx(tx) => {
                    let (es, bs) = tx.parts();
                    es.into_iter().for_each(|e| expr(self, e, used, assigned));
                    bs.into_iter().for_each(|b| self.collect_uses(b, used, assigned));
                }
                _ => {}
            }
        }
        if let Some(t) = b.tail.as_deref() {
            expr(self, t, used, assigned);
        }
    }
}

/// A slot that holds a function: the binding itself, a field of a struct, an element of an
/// array, or every element of an array whose length is a name.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Whole,
    Field(String),
    Elem(i64),
    Every,
}

fn show_slot(x: &str, s: &Slot) -> String {
    match s {
        Slot::Whole => x.to_string(),
        Slot::Field(f) => format!("{x}.{f}"),
        Slot::Elem(i) => format!("{x}[{i}]"),
        Slot::Every => format!("{x}[..]"),
    }
}

/// The first slot of `x` still in `pending` that `e` may read: a call through it, a read of it,
/// or `x` handed on whole (to a function, a return, another binding). `None` when `e` only reads
/// slots that are set.
fn reads_unset(e: &Expr, x: &str, pending: &std::collections::BTreeSet<Slot>) -> Option<Slot> {
    let first = || pending.iter().next().cloned();
    match e {
        Expr::Var(n) if n == x => first(),
        Expr::Field(b, f) if matches!(b.as_ref(), Expr::Var(n) if n == x) => {
            pending.get(&Slot::Field(f.clone())).cloned()
        }
        Expr::Index(b, i) if matches!(b.as_ref(), Expr::Var(n) if n == x) => match i.as_ref() {
            Expr::Int(k) if !pending.contains(&Slot::Elem(*k)) && !pending.contains(&Slot::Every) => None,
            Expr::Int(k) if pending.contains(&Slot::Elem(*k)) => Some(Slot::Elem(*k)),
            other => reads_unset(other, x, pending).or_else(first),
        },
        _ => {
            let mut found = None;
            walk_children(e, &mut |c: &Expr| {
                if found.is_none() {
                    found = reads_unset(c, x, pending);
                }
            });
            found
        }
    }
}

/// Calls `on` for each expression directly inside `e`, and for each expression of the blocks it
/// holds (their statements and tails, nested blocks included).
fn walk_children(e: &Expr, on: &mut dyn FnMut(&Expr)) {
    fn block(b: &Block, on: &mut dyn FnMut(&Expr)) {
        for s in &b.stmts {
            stmt_exprs(s, on);
        }
        if let Some(t) = b.tail.as_deref() {
            on(t);
        }
    }
    match e {
        Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => on(&**b),
        Expr::Call(c, args) => {
            on(&**c);
            args.iter().for_each(|a| on(&a.value));
        }
        Expr::List(xs) => xs.iter().for_each(|x| on(x)),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => {
            on(&**a);
            on(&**b);
        }
        Expr::SliceRange(b, lo, hi) => {
            on(&**b);
            if let Some(x) = lo {
                on(&**x);
            }
            if let Some(x) = hi {
                on(&**x);
            }
        }
        Expr::StructLit(_, fs) => fs.iter().for_each(|(_, v)| on(&**v)),
        Expr::If { cond, then_branch, else_branch } => {
            on(&**cond);
            block(then_branch, on);
            if let Some(eb) = else_branch {
                block(eb, on);
            }
        }
        Expr::Match { scrutinee, arms } => {
            on(&**scrutinee);
            arms.iter().for_each(|a| block(&a.body, on));
        }
        Expr::Fork { body, .. } => block(body, on),
        _ => {}
    }
}

/// Calls `on` for each expression a statement holds, those of the blocks inside it included.
fn stmt_exprs(s: &Stmt, on: &mut dyn FnMut(&Expr)) {
    fn block(b: &Block, on: &mut dyn FnMut(&Expr)) {
        for s in &b.stmts {
            stmt_exprs(s, on);
        }
        if let Some(t) = b.tail.as_deref() {
            on(t);
        }
    }
    match s {
        Stmt::Let { value, .. } => on(value),
        Stmt::Assign { target, value } => {
            on(target);
            on(value);
        }
        Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => on(e),
        Stmt::For { cond, body, .. } => {
            if let Some(c) = cond {
                on(c);
            }
            block(body, on);
        }
        Stmt::Par(v) => v.iter().for_each(|e| on(e)),
        Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => peers.iter().for_each(|e| on(e)),
        Stmt::GraphLet { nodes, yield_expr, .. } => {
            nodes.iter().for_each(|(_, e)| on(e));
            on(yield_expr);
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => block(body, on),
        _ => {}
    }
}

/// The struct literals of `b` (nested blocks included) that are the whole value of a `let` or an
/// assignment: E3008 follows what such a binding leaves unset statement by statement.
fn exempt_lits(b: &Block, out: &mut HashSet<*const Expr>) {
    for s in &b.stmts {
        match s {
            Stmt::Let { value, .. } | Stmt::Assign { value, .. } if matches!(value, Expr::StructLit(..)) => {
                out.insert(value as *const Expr);
            }
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => exempt_lits(body, out),
            _ => {}
        }
        stmt_exprs(s, &mut |e: &Expr| {
            walk_expr(e, &mut |x: &Expr| match x {
                Expr::If { then_branch, else_branch, .. } => {
                    exempt_lits(then_branch, out);
                    if let Some(eb) = else_branch {
                        exempt_lits(eb, out);
                    }
                }
                Expr::Match { arms, .. } => arms.iter().for_each(|a| exempt_lits(&a.body, out)),
                Expr::Fork { body, .. } => exempt_lits(body, out),
                _ => {}
            })
        });
    }
}

/// Records the names a block declares (with a type when one can be known), which of them are
/// `mut`, and which are assigned anywhere in it.
fn declare_block(b: &Block, env: &mut Env) {
    for s in &b.stmts {
        match s {
            Stmt::Let { name, ty, value, mutable, .. } => {
                let t = ty.clone().or_else(|| guess_type(value));
                env.types.insert(name.clone(), t);
                if *mutable {
                    env.mutable.insert(name.clone());
                }
                declare_expr(value, env);
            }
            Stmt::Assign { target, value } => {
                if let Expr::Var(n) = target {
                    env.assigned.insert(n.clone());
                }
                declare_expr(value, env);
            }
            Stmt::For { body, cond, .. } => {
                if let Some(c) = cond {
                    declare_expr(c, env);
                }
                declare_block(body, env);
            }
            Stmt::ParLet { names, .. } => {
                for n in names {
                    env.types.insert(n.clone(), None);
                }
            }
            Stmt::ParReduce { name, .. } | Stmt::GraphLet { name, .. } => {
                env.types.insert(name.clone(), None);
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => declare_block(body, env),
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => declare_expr(e, env),
            Stmt::Tx(tx) => {
                let (es, bs) = tx.parts();
                es.into_iter().for_each(|e| declare_expr(e, env));
                bs.into_iter().for_each(|b| declare_block(b, env));
            }
            _ => {}
        }
    }
    if let Some(t) = b.tail.as_deref() {
        declare_expr(t, env);
    }
}

fn declare_expr(e: &Expr, env: &mut Env) {
    match e {
        Expr::If { then_branch, else_branch, cond } => {
            declare_expr(cond, env);
            declare_block(then_branch, env);
            if let Some(eb) = else_branch {
                declare_block(eb, env);
            }
        }
        Expr::Match { arms, .. } => {
            for a in arms {
                if let Some(bn) = &a.binding {
                    env.types.insert(bn.clone(), None);
                }
                declare_block(&a.body, env);
            }
        }
        Expr::Fork { body, .. } => declare_block(body, env),
        Expr::Tx(tx) => {
            // A transaction's name holds the driver's handle, an `i64`.
            if let crate::ast::TxExpr::Transaction(t) = tx.as_ref() {
                env.types.insert(t.name.clone(), Some(Type::Named("i64".into())));
            }
            let (es, bs) = tx.parts();
            es.into_iter().for_each(|e| declare_expr(e, env));
            bs.into_iter().for_each(|b| declare_block(b, env));
        }
        Expr::Call(c, args) => {
            declare_expr(c, env);
            args.iter().for_each(|a| declare_expr(&a.value, env));
        }
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            declare_expr(a, env);
            declare_expr(b, env);
        }
        Expr::Unary(_, a) | Expr::Field(a, _) | Expr::Cast(a, _) => declare_expr(a, env),
        _ => {}
    }
}

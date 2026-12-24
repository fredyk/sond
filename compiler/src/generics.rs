// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0029: generics by monomorphization.
//!
//! The parser keeps generic functions and structs aside, and writes a type applied to arguments
//! as the text `Name<arg,arg>` inside `Type::Named`. This pass makes one concrete copy per set
//! of type arguments (`push__i64`, `Vec__u8`) and hands the program on as if it had been written
//! by hand: no later pass sees a type parameter.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub struct TParam {
    pub name: String,
    pub bounds: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GenericFn {
    pub func: Function,
    pub tparams: Vec<TParam>,
}

/// `impl<T> Vec<T> { fn push(self: *Vec<T>, x: T) .. }`: its methods are made for each instance of
/// the struct, named `Vec__i64_push` so that `v.push(x)` finds them as it does for a plain `impl`.
#[derive(Debug, Clone)]
pub struct GenericImpl {
    pub base: String,
    /// the names written in the impl's own `Vec<U>` header, one per type argument of the struct
    pub header_args: Vec<String>,
    /// the impl's own `impl<U: Bound>` list: the constraints its methods are checked against
    pub tparams: Vec<TParam>,
    pub methods: Vec<Function>,
}

#[derive(Debug, Clone)]
pub struct GenericEnum {
    pub def: EnumDef,
    pub tparams: Vec<TParam>,
}

#[derive(Debug, Clone)]
pub struct GenericStruct {
    pub def: StructDef,
    pub tparams: Vec<TParam>,
}

// ── type text: `Vec<i64>`, `*Point`, `u8[]`, `T[4]` ────────────────────────────────────────────

/// RFC-0001 section 4.16: a run-time `a ++ b` outside every arena, as the parser leaves it. This
/// pass knows the operand types, so it checks them and names the helper that joins them.
pub const CONCAT: &str = "__concat";
/// The same join inside an open arena: `__concat_in(__arena_cb(r), a, b)`.
pub const CONCAT_IN_ARENA: &str = "__concat_in";
/// The helpers the driver appends when a program has a `++` (`CONCAT_SOURCE`): generic over the
/// element type, so each element type gets its own copy.
pub const CONCAT_HEAP_HELPER: &str = "__sond_concat_heap";
pub const CONCAT_ARENA_HELPER: &str = "__sond_concat_arena";

/// The Sond the driver appends to a program that uses `++`. The arena helper is always there; the
/// heap one only when the program has the heap (`x86_64/linux/heap.snd`) to call.
pub const CONCAT_ARENA_SOURCE: &str = r#"
fn __sond_concat_arena<T>(cb: i64, a: T[], b: T[]) -> T[] {
    let n = a.len + b.len
    let at = __arena_alloc(cb, n * size_of<T>())
    let out: T[] = ptr_from_int(at, n)
    __sond_concat_fill(out, a, b)
}
"#;
pub const CONCAT_HEAP_SOURCE: &str = r#"
fn __sond_concat_heap<T>(a: T[], b: T[]) -> T[] {
    let n = a.len + b.len
    let _, at = heap_alloc_ret_addr(n * size_of<T>())
    let out: T[] = ptr_from_int(at.addr, n)
    __sond_concat_fill(out, a, b)
}
"#;
pub const CONCAT_FILL_SOURCE: &str = r#"
fn __sond_concat_fill<T>(out: T[], a: T[], b: T[]) -> T[] {
    for i in 0..a.len {
        if i >= 0 && i < out.len && i < a.len { out[i] = a[i] }
    }
    for i in 0..b.len {
        let j = a.len + i
        if i >= 0 && i < b.len && j >= 0 && j < out.len { out[j] = b[i] }
    }
    out
}
"#;

pub fn type_text(t: &Type) -> String {
    match t {
        Type::Named(n) => n.clone(),
        Type::Ptr(i) => format!("*{}", type_text(i)),
        Type::View(i, None) => format!("{}[]", type_text(i)),
        Type::View(i, Some(n)) => format!("{}[{n}]", type_text(i)),
    }
}

/// Splits `a,b<c,d>,e` at the commas that are not inside angle brackets.
fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= s.len() && !s.is_empty() {
        out.push(&s[start..]);
    }
    out
}

pub fn parse_text(s: &str) -> Type {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('*') {
        return Type::Ptr(Box::new(parse_text(rest)));
    }
    if let Some(inner) = s.strip_suffix("[]") {
        return Type::View(Box::new(parse_text(inner)), None);
    }
    if s.ends_with(']') {
        if let Some(open) = s.rfind('[') {
            let n = s[open + 1..s.len() - 1].to_string();
            return Type::View(Box::new(parse_text(&s[..open])), Some(n));
        }
    }
    Type::Named(s.to_string())
}

/// `Vec<i64>` -> ("Vec", ["i64"]).
pub(crate) fn split_applied(name: &str) -> Option<(String, Vec<String>)> {
    let open = name.find('<')?;
    if !name.ends_with('>') {
        return None;
    }
    let args = split_top(&name[open + 1..name.len() - 1]).into_iter().map(str::to_string).collect();
    Some((name[..open].to_string(), args))
}

fn mangle_text(t: &Type) -> String {
    match t {
        Type::Named(n) => match split_applied(n) {
            Some((b, args)) => {
                let a: Vec<String> = args.iter().map(|x| mangle_text(&parse_text(x))).collect();
                format!("{b}__{}", a.join("_"))
            }
            None => n.clone(),
        },
        Type::Ptr(i) => format!("ptr_{}", mangle_text(i)),
        Type::View(i, None) => format!("{}_slice", mangle_text(i)),
        Type::View(i, Some(n)) => format!("{}_view{n}", mangle_text(i)),
    }
}

pub(crate) fn subst(t: &Type, map: &HashMap<String, Type>) -> Type {
    match t {
        Type::Named(n) => {
            if let Some(r) = map.get(n) {
                return r.clone();
            }
            if let Some((b, args)) = split_applied(n) {
                let a: Vec<String> =
                    args.iter().map(|x| type_text(&subst(&parse_text(x), map))).collect();
                return Type::Named(format!("{b}<{}>", a.join(",")));
            }
            t.clone()
        }
        Type::Ptr(i) => Type::Ptr(Box::new(subst(i, map))),
        Type::View(i, l) => Type::View(Box::new(subst(i, map)), l.clone()),
    }
}

fn satisfies(bound: &str, t: &Type) -> bool {
    let name = match t {
        Type::Named(n) => n.as_str(),
        Type::Ptr(_) => "*",
        Type::View(..) => "[]",
    };
    let int = matches!(name, "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64");
    let float = matches!(name, "f32" | "f64");
    let money = name.starts_with("money");
    match bound {
        "Number" => int || float,
        "Integer" => int,
        "Float" => float,
        "Ordered" => int || float,
        "Equatable" => int || float || name == "bool" || name == "*",
        "Copy" => int || float || name == "bool" || name == "*" || money,
        "Amount" => money,
        // A `port` the author declared: checked where it is implemented, not here.
        _ => true,
    }
}

// ── the pass ──────────────────────────────────────────────────────────────────────────────────

struct G {
    gfns: HashMap<String, GenericFn>,
    gstructs: HashMap<String, GenericStruct>,
    genums: HashMap<String, GenericEnum>,
    impls: Vec<GenericImpl>,
    pending_methods: Vec<Function>,
    /// variant name -> the generic enum that declares it
    gvariants: HashMap<String, String>,
    enum_done: HashSet<String>,
    new_enums: Vec<EnumDef>,
    done: HashMap<String, usize>,
    made: Vec<Function>,
    depth: HashMap<String, usize>,
    struct_done: HashSet<String>,
    new_structs: Vec<StructDef>,
    structs: Vec<StructDef>,
    returns: HashMap<String, Option<Type>>,
}

struct Env {
    types: HashMap<String, Type>,
    ret: Option<Type>,
    fname: String,
}

pub fn instantiate(
    funcs: &mut Vec<Function>,
    structs: &mut Vec<StructDef>,
    gfns: Vec<GenericFn>,
    gstructs: Vec<GenericStruct>,
    genums: Vec<GenericEnum>,
    impls: Vec<GenericImpl>,
    enums: &mut Vec<EnumDef>,
) -> Result<(), String> {
    if gfns.is_empty() && gstructs.is_empty() && genums.is_empty() && impls.is_empty()
        && !crate::check::calls_function(funcs, CONCAT)
        && !crate::check::calls_function(funcs, CONCAT_IN_ARENA)
    {
        return Ok(());
    }
    // E2903: every generic body is typed against its constraints before any copy is made.
    crate::generic_bounds::check(&gfns, &gstructs, &impls, structs, funcs)?;
    let generic_names: HashSet<String> = gfns.iter().map(|g| g.func.name.clone()).collect();
    funcs.retain(|f| !generic_names.contains(&f.name));
    let mut g = G {
        gfns: gfns.into_iter().map(|x| (x.func.name.clone(), x)).collect(),
        gstructs: gstructs.into_iter().map(|x| (x.def.name.clone(), x)).collect(),
        gvariants: genums
            .iter()
            .flat_map(|e| e.def.variants.iter().map(move |v| (v.name.clone(), e.def.name.clone())))
            .collect(),
        genums: genums.into_iter().map(|x| (x.def.name.clone(), x)).collect(),
        impls,
        pending_methods: Vec::new(),
        enum_done: HashSet::new(),
        new_enums: Vec::new(),
        done: HashMap::new(),
        made: Vec::new(),
        depth: HashMap::new(),
        struct_done: HashSet::new(),
        new_structs: Vec::new(),
        structs: structs.clone(),
        returns: funcs.iter().map(|f| (f.name.clone(), f.ret.clone())).collect(),
    };
    let mut errors = Vec::new();
    let mut i = 0;
    loop {
        if i >= funcs.len() {
            if g.made.is_empty() {
                break;
            }
            funcs.append(&mut g.made);
            continue;
        }
        let mut f = funcs[i].clone();
        if let Err(e) = g.function(&mut f) {
            errors.push(e);
        }
        funcs[i] = f;
        i += 1;
    }
    // Every `Name<args>` still written as text becomes a struct of its own.
    for f in funcs.iter_mut() {
        if let Err(e) = g.finalize_function(f) {
            errors.push(e);
        }
    }
    // The methods of every generic `impl`, made for each struct instance that came to exist; making
    // one can bring more instances, so this runs until nothing is pending.
    while !g.pending_methods.is_empty() {
        let batch = std::mem::take(&mut g.pending_methods);
        for mut f in batch {
            if let Err(e) = g.function(&mut f) {
                errors.push(e);
            }
            while !g.made.is_empty() {
                funcs.append(&mut g.made);
            }
            if let Err(e) = g.finalize_function(&mut f) {
                errors.push(e);
            }
            funcs.push(f);
        }
    }
    let mut k = 0;
    while k < structs.len() + g.new_structs.len() {
        let mut def = if k < structs.len() { structs[k].clone() } else { g.new_structs[k - structs.len()].clone() };
        for fld in def.fields.iter_mut() {
            if let Err(e) = g.finalize_type(&mut fld.ty, "a struct field") {
                errors.push(e);
            }
        }
        if k < structs.len() {
            structs[k] = def;
        } else {
            g.new_structs[k - structs.len()] = def;
        }
        k += 1;
        // finalizing a field can have added structs
        if k == structs.len() + g.new_structs.len() && !g.new_structs.is_empty() {
            // nothing more to look at: loop ends
        }
    }
    structs.append(&mut g.new_structs);
    enums.append(&mut g.new_enums);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

impl G {
    /// The concrete enum `Base__A_B` for `Base<A,B>`, made once. Its variants are renamed
    /// `Base__A_B__Variant`, so two instances never share a constructor name.
    fn enum_instance(&mut self, base: &str, args: &[String], who: &str) -> Result<String, String> {
        let ge = self.genums[base].clone();
        if args.len() != ge.tparams.len() {
            return Err(format!(
                "{who}: `{base}` takes {} type argument(s) and {} are given [E2904]",
                ge.tparams.len(),
                args.len()
            ));
        }
        let mut targs = Vec::new();
        for a in args {
            let mut at = parse_text(a);
            self.finalize_type(&mut at, who)?;
            targs.push(at);
        }
        let name = format!("{base}__{}", targs.iter().map(mangle_text).collect::<Vec<_>>().join("_"));
        if self.enum_done.insert(name.clone()) {
            let map: HashMap<String, Type> =
                ge.tparams.iter().map(|p| p.name.clone()).zip(targs.into_iter()).collect();
            let mut def = ge.def.clone();
            def.name = name.clone();
            for v in def.variants.iter_mut() {
                if let Some(p) = v.payload.as_mut() {
                    *p = subst(p, &map);
                    self.finalize_type(p, who)?;
                }
                v.name = format!("{name}__{}", v.name);
            }
            self.new_enums.push(def);
        }
        Ok(name)
    }

    /// The type arguments of the enum a bare variant belongs to, from where the value goes
    /// (`want`) or from the payload it carries.
    fn variant_targs(
        &self,
        enum_name: &str,
        variant: &str,
        payload: Option<&Expr>,
        want: Option<&Type>,
        env: &Env,
    ) -> Result<Vec<String>, String> {
        if let Some(Type::Named(w)) = want {
            if let Some((b, a)) = split_applied(w) {
                if b == enum_name {
                    return Ok(a);
                }
            }
        }
        let ge = &self.genums[enum_name];
        if let (Some(pe), Some(v)) = (payload, ge.def.variants.iter().find(|v| v.name == variant)) {
            if let Some(Type::Named(pn)) = &v.payload {
                if let Some(at) = self.type_of(pe, env) {
                    let args: Vec<String> = ge
                        .tparams
                        .iter()
                        .map(|tp| if &tp.name == pn { Some(type_text(&at)) } else { None })
                        .collect::<Option<Vec<_>>>()
                        .unwrap_or_default();
                    if args.len() == ge.tparams.len() {
                        return Ok(args);
                    }
                }
            }
        }
        Err(format!(
            "function `{}`: the variant `{variant}` of the generic enum `{enum_name}` has no type arguments to take from here [E2906]; write the type it goes into: `let v: {enum_name}<i64> = {variant}(..)`",
            env.fname
        ))
    }

    fn function(&mut self, f: &mut Function) -> Result<(), String> {
        let mut env = Env { types: HashMap::new(), ret: f.ret.clone(), fname: f.name.clone() };
        for p in &f.params {
            env.types.insert(p.name.clone(), p.ty.clone());
        }
        let mut body = std::mem::take(&mut f.body);
        let r = self.block(&mut body, &mut env);
        f.body = body;
        r
    }

    fn block(&mut self, b: &mut Block, env: &mut Env) -> Result<(), String> {
        for s in b.stmts.iter_mut() {
            self.stmt(s, env)?;
        }
        if let Some(t) = b.tail.as_deref_mut() {
            let want = env.ret.clone();
            self.expr(t, env, want.as_ref())?;
        }
        Ok(())
    }

    fn stmt(&mut self, s: &mut Stmt, env: &mut Env) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                self.expr(value, env, ty.as_ref())?;
                let t = ty.clone().or_else(|| self.type_of(value, env));
                if let Some(t) = t {
                    env.types.insert(name.clone(), t);
                }
                Ok(())
            }
            Stmt::Assign { target, value } => {
                self.expr(target, env, None)?;
                let want = self.type_of(target, env);
                self.expr(value, env, want.as_ref())
            }
            Stmt::Return(Some(e)) => {
                let want = env.ret.clone();
                self.expr(e, env, want.as_ref())
            }
            Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e, env, None),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    self.expr(c, env, None)?;
                }
                self.block(body, env)
            }
            Stmt::Par(v) => v.iter_mut().try_for_each(|e| self.expr(e, env, None)),
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                peers.iter_mut().try_for_each(|e| self.expr(e, env, None))
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes.iter_mut() {
                    self.expr(e, env, None)?;
                }
                self.expr(yield_expr, env, None)
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body, env),
            Stmt::Tx(tx) => {
                let (es, bs) = tx.parts_mut();
                es.into_iter().try_for_each(|e| self.expr(e, env, None))?;
                bs.into_iter().try_for_each(|b| self.block(b, env))
            }
            _ => Ok(()),
        }
    }

    fn expr(&mut self, e: &mut Expr, env: &mut Env, want: Option<&Type>) -> Result<(), String> {
        // `size_of<T>()`: the bytes one element of T takes (a number, an address, or a pointer).
        if let Expr::Call(c, a) = &*e
            && a.is_empty()
            && let Expr::Var(n) = c.as_ref()
            && let Some((b, targs)) = split_applied(n)
            && b == "size_of"
            && targs.len() == 1
        {
            let size = match parse_text(&targs[0]) {
                Type::Named(t) => crate::uninit_ptr::scalar_size(&t).unwrap_or(8),
                _ => 8,
            };
            *e = Expr::Int(size);
            return Ok(());
        }
        match e {
            Expr::Call(callee, args) => {
                for a in args.iter_mut() {
                    self.expr(&mut a.value, env, None)?;
                }
                if let Expr::Var(vn) = callee.as_ref()
                    && (vn == CONCAT || vn == CONCAT_IN_ARENA)
                {
                    let helper = self.concat_helper(vn == CONCAT_IN_ARENA, args, env)?;
                    **callee = Expr::Var(helper.to_string());
                }
                if let Expr::Var(vn) = callee.as_ref() {
                    if let Some(en) = self.gvariants.get(vn).cloned() {
                        let payload = args.first().map(|a| &a.value);
                        let targs = self.variant_targs(&en, vn, payload, want, env)?;
                        let who = format!("function `{}`", env.fname);
                        let inst = self.enum_instance(&en, &targs, &who)?;
                        **callee = Expr::Var(format!("{inst}__{vn}"));
                        return Ok(());
                    }
                }
                if let Expr::Var(name) = callee.as_ref() {
                    let name = name.clone();
                    let (base, explicit) = match split_applied(&name) {
                        Some((b, a)) => (b, Some(a)),
                        None => (name.clone(), None),
                    };
                    if self.gfns.contains_key(&base) {
                        let targs = self.resolve_targs(&base, explicit, args, want, env)?;
                        let inst = self.instantiate_fn(&base, targs, env)?;
                        **callee = Expr::Var(inst);
                    }
                }
                self.expr(callee, env, None)
            }
            Expr::StructLit(name, fields) => {
                if self.gstructs.contains_key(name.as_str()) {
                    match want {
                        Some(Type::Named(w)) if split_applied(w).is_some_and(|(b, _)| &b == name) => {
                            *name = w.clone();
                        }
                        _ => {
                            return Err(format!(
                                "function `{}`: the struct literal `{name} {{ .. }}` is generic and nothing says its type arguments [E2901]; write the type: `let v: {name}<i64> = ...`",
                                env.fname
                            ))
                        }
                    }
                }
                for (_, v) in fields.iter_mut() {
                    self.expr(v, env, None)?;
                }
                Ok(())
            }
            Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => self.expr(b, env, None),
            Expr::List(xs) => xs.iter_mut().try_for_each(|x| self.expr(x, env, None)),
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                self.expr(a, env, None)?;
                self.expr(b, env, None)
            }
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b, env, None)?;
                if let Some(x) = lo {
                    self.expr(x, env, None)?;
                }
                if let Some(x) = hi {
                    self.expr(x, env, None)?;
                }
                Ok(())
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond, env, None)?;
                self.block(then_branch, env)?;
                if let Some(eb) = else_branch {
                    self.block(eb, env)?;
                }
                Ok(())
            }
            Expr::Var(vn) if self.gvariants.contains_key(vn.as_str()) => {
                let en = self.gvariants[vn.as_str()].clone();
                let targs = self.variant_targs(&en, vn, None, want, env)?;
                let who = format!("function `{}`", env.fname);
                let inst = self.enum_instance(&en, &targs, &who)?;
                *vn = format!("{inst}__{vn}");
                Ok(())
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, env, None)?;
                let st = self.type_of(scrutinee, env);
                let applied = match &st {
                    Some(Type::Named(n)) => split_applied(n).filter(|(b, _)| self.genums.contains_key(b)),
                    _ => None,
                };
                for a in arms.iter_mut() {
                    if let Some((b, args)) = &applied {
                        let who = format!("function `{}`", env.fname);
                        let inst = self.enum_instance(b, args, &who)?;
                        let payload = self.genums[b].def.variants.iter().find(|v| v.name == a.variant).and_then(|v| v.payload.clone());
                        let tp: HashMap<String, Type> =
                            self.genums[b].tparams.iter().map(|p| p.name.clone()).zip(args.iter().map(|x| parse_text(x))).collect();
                        a.variant = format!("{inst}__{}", a.variant);
                        if let (Some(bn), Some(pt)) = (a.binding.clone(), payload) {
                            env.types.insert(bn, subst(&pt, &tp));
                        }
                    }
                    self.block(&mut a.body, env)?;
                }
                Ok(())
            }
            Expr::Fork { body, .. } => self.block(body, env),
            Expr::Tx(tx) => {
                let (es, bs) = tx.parts_mut();
                es.into_iter().try_for_each(|e| self.expr(e, env, None))?;
                bs.into_iter().try_for_each(|b| self.block(b, env))
            }
            _ => Ok(()),
        }
    }

    fn field_type(&self, strukt: &str, field: &str) -> Option<Type> {
        if let Some((b, args)) = split_applied(strukt) {
            let gs = self.gstructs.get(&b)?;
            let map: HashMap<String, Type> = gs
                .tparams
                .iter()
                .zip(args.iter())
                .map(|(p, a)| (p.name.clone(), parse_text(a)))
                .collect();
            let f = gs.def.fields.iter().find(|f| f.name == field)?;
            return Some(subst(&f.ty, &map));
        }
        self.structs.iter().find(|s| s.name == strukt)?.fields.iter().find(|f| f.name == field).map(|f| f.ty.clone())
    }

    /// The type of an expression where declarations alone give it.
    fn type_of(&self, e: &Expr, env: &Env) -> Option<Type> {
        match e {
            Expr::Int(_) => Some(Type::Named("i64".into())),
            Expr::Bool(_) => Some(Type::Named("bool".into())),
            Expr::Str(_) => Some(Type::Named("string".into())),
            Expr::Var(n) => env.types.get(n).cloned(),
            Expr::Cast(_, t) => Some(t.clone()),
            Expr::StructLit(n, _) => Some(Type::Named(n.clone())),
            Expr::Field(b, f) => {
                let s = match self.type_of(b, env)? {
                    Type::Named(s) => s,
                    Type::Ptr(i) => match *i {
                        Type::Named(s) => s,
                        _ => return None,
                    },
                    _ => return None,
                };
                self.field_type(&s, f)
            }
            Expr::Index(b, _) => match self.type_of(b, env)? {
                Type::View(inner, _) => Some(*inner),
                _ => None,
            },
            Expr::Binary(op, l, _) => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or => {
                    Some(Type::Named("bool".into()))
                }
                _ => self.type_of(l, env),
            },
            Expr::Unary(UnOp::Not, _) => Some(Type::Named("bool".into())),
            Expr::Unary(_, x) => self.type_of(x, env),
            Expr::Call(c, _) => match c.as_ref() {
                Expr::Var(n) => self.returns.get(n).cloned().flatten(),
                _ => None,
            },
            _ => None,
        }
    }

    /// A run-time `a ++ b` (the parser's `CONCAT` / `CONCAT_IN_ARENA` marker): both sides must be
    /// slices of one element type, and the memory must have a place to come from. Returns the
    /// helper that joins them; its type argument is then inferred like any generic call's.
    fn concat_helper(&self, in_arena: bool, args: &[Arg], env: &Env) -> Result<&'static str, String> {
        let (l, r) = match (in_arena, args) {
            (true, [_, l, r]) | (false, [l, r]) => (&l.value, &r.value),
            _ => return Err(format!("function `{}`: a malformed `++`", env.fname)),
        };
        let lt = self.type_of(l, env);
        let rt = self.type_of(r, env);
        let same_slices = matches!((&lt, &rt), (Some(Type::View(a, _)), Some(Type::View(b, _))) if a == b);
        if !same_slices {
            let show = |t: &Option<Type>| match t {
                Some(t) => format!("`{}`", type_text(t)),
                None => "of a type not known here".to_string(),
            };
            return Err(format!(
                "function `{}`: `{} ++ {}`: `++` joins two string literals or two list literals while the \
                 program is read, and two slices of one element type at run time; here the left side is {} \
                 and the right side is {}",
                env.fname,
                crate::ptrcheck::expr_as_written(l),
                crate::ptrcheck::expr_as_written(r),
                show(&lt),
                show(&rt)
            ));
        }
        let helper = if in_arena { CONCAT_ARENA_HELPER } else { CONCAT_HEAP_HELPER };
        if !self.gfns.contains_key(helper) {
            return Err(format!(
                "function `{}`: `{} ++ {}` makes new memory, and outside every arena it comes from the heap: \
                 include \"x86_64/linux/heap.snd\", or join inside an `arena` block",
                env.fname,
                crate::ptrcheck::expr_as_written(l),
                crate::ptrcheck::expr_as_written(r)
            ));
        }
        Ok(helper)
    }

    fn unify(&self, param: &Type, arg: &Type, tp: &[TParam], map: &mut HashMap<String, Type>) -> Result<(), String> {
        match (param, arg) {
            (Type::Named(p), _) if tp.iter().any(|t| &t.name == p) => {
                if let Some(prev) = map.get(p) {
                    if prev != arg {
                        return Err(format!(
                            "`{p}` is `{}` in one argument and `{}` in another",
                            type_text(prev),
                            type_text(arg)
                        ));
                    }
                } else {
                    map.insert(p.clone(), arg.clone());
                }
                Ok(())
            }
            (Type::Named(p), Type::Named(a)) => {
                if let (Some((pb, pa)), Some((ab, aa))) = (split_applied(p), split_applied(a)) {
                    if pb == ab && pa.len() == aa.len() {
                        for (x, y) in pa.iter().zip(aa.iter()) {
                            self.unify(&parse_text(x), &parse_text(y), tp, map)?;
                        }
                    }
                }
                Ok(())
            }
            (Type::Ptr(p), Type::Ptr(a)) => self.unify(p, a, tp, map),
            // A pointer is accepted where a struct is read, and a struct value where a pointer is
            // written, so either way the type argument comes from the struct they share.
            (Type::Named(_), Type::Ptr(a)) => self.unify(param, a, tp, map),
            (Type::Ptr(p), Type::Named(_)) => self.unify(p, arg, tp, map),
            (Type::View(p, _), Type::View(a, _)) => self.unify(p, a, tp, map),
            _ => Ok(()),
        }
    }

    fn resolve_targs(
        &self,
        base: &str,
        explicit: Option<Vec<String>>,
        args: &[Arg],
        want: Option<&Type>,
        env: &Env,
    ) -> Result<Vec<Type>, String> {
        let gf = &self.gfns[base];
        let tp = &gf.tparams;
        let mut map: HashMap<String, Type> = HashMap::new();
        if let Some(ex) = explicit {
            if ex.len() != tp.len() {
                return Err(format!(
                    "function `{}`: `{base}` takes {} type argument(s) and the call gives {} [E2904]",
                    env.fname,
                    tp.len(),
                    ex.len()
                ));
            }
            for (p, a) in tp.iter().zip(ex.iter()) {
                map.insert(p.name.clone(), parse_text(a));
            }
        } else {
            for (p, a) in gf.func.params.iter().zip(args.iter()) {
                if let Some(at) = self.type_of(&a.value, env) {
                    self.unify(&p.ty, &at, tp, &mut map).map_err(|m| {
                        format!("function `{}`: the call to `{base}`: {m} [E2901]", env.fname)
                    })?;
                }
            }
            if let (Some(w), Some(r)) = (want, gf.func.ret.as_ref()) {
                let _ = self.unify(r, w, tp, &mut map);
            }
        }
        let mut out = Vec::new();
        for p in tp {
            match map.get(&p.name) {
                Some(t) => out.push(t.clone()),
                None => {
                    return Err(format!(
                        "function `{}`: the type argument `{}` of `{base}` cannot be inferred; write it: `{base}<...>(...)` [E2901]",
                        env.fname, p.name
                    ))
                }
            }
        }
        Ok(out)
    }

    fn instantiate_fn(&mut self, base: &str, targs: Vec<Type>, env: &Env) -> Result<String, String> {
        let gf = self.gfns[base].clone();
        for (p, t) in gf.tparams.iter().zip(targs.iter()) {
            for b in &p.bounds {
                if !satisfies(b, t) {
                    return Err(format!(
                        "function `{}`: `{}` is not `{b}`, which `{base}` requires of `{}` [E2902]",
                        env.fname,
                        type_text(t),
                        p.name
                    ));
                }
            }
        }
        let mangled: Vec<String> = targs.iter().map(mangle_text).collect();
        let name = format!("{base}__{}", mangled.join("_"));
        if self.done.contains_key(&name) {
            return Ok(name);
        }
        let depth = self.depth.get(&env.fname).copied().unwrap_or(0) + 1;
        if depth > MAX_DEPTH {
            return Err(format!(
                "function `{}`: the generic `{base}` instantiates itself without end ({MAX_DEPTH} levels), the last copy being `{name}` [E2905]",
                env.fname
            ));
        }
        self.done.insert(name.clone(), depth);
        self.depth.insert(name.clone(), depth);
        let map: HashMap<String, Type> =
            gf.tparams.iter().map(|p| p.name.clone()).zip(targs.into_iter()).collect();
        let mut f = gf.func.clone();
        f.name = name.clone();
        for p in f.params.iter_mut() {
            p.ty = subst(&p.ty, &map);
        }
        f.ret = f.ret.as_ref().map(|r| subst(r, &map));
        self.returns.insert(name.clone(), f.ret.clone());
        subst_block(&mut f.body, &map);
        self.made.push(f);
        Ok(name)
    }

    // ── making the text forms into structs ──────────────────────────────────────────────────

    fn finalize_function(&mut self, f: &mut Function) -> Result<(), String> {
        let who = format!("function `{}`", f.name);
        for p in f.params.iter_mut() {
            self.finalize_type(&mut p.ty, &who)?;
        }
        if let Some(r) = f.ret.as_mut() {
            self.finalize_type(r, &who)?;
        }
        let mut body = std::mem::take(&mut f.body);
        let r = self.finalize_block(&mut body, &who);
        f.body = body;
        r
    }

    fn finalize_block(&mut self, b: &mut Block, who: &str) -> Result<(), String> {
        for s in b.stmts.iter_mut() {
            match s {
                Stmt::Let { ty, value, .. } => {
                    if let Some(t) = ty.as_mut() {
                        self.finalize_type(t, who)?;
                    }
                    self.finalize_expr(value, who)?;
                }
                Stmt::Assign { target, value } => {
                    self.finalize_expr(target, who)?;
                    self.finalize_expr(value, who)?;
                }
                Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => self.finalize_expr(e, who)?,
                Stmt::For { cond, body, .. } => {
                    if let Some(c) = cond {
                        self.finalize_expr(c, who)?;
                    }
                    self.finalize_block(body, who)?;
                }
                Stmt::Par(v) => {
                    for e in v.iter_mut() {
                        self.finalize_expr(e, who)?;
                    }
                }
                Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                    for e in peers.iter_mut() {
                        self.finalize_expr(e, who)?;
                    }
                }
                Stmt::GraphLet { nodes, yield_expr, .. } => {
                    for (_, e) in nodes.iter_mut() {
                        self.finalize_expr(e, who)?;
                    }
                    self.finalize_expr(yield_expr, who)?;
                }
                Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.finalize_block(body, who)?,
                Stmt::Tx(tx) => {
                    let (es, bs) = tx.parts_mut();
                    es.into_iter().try_for_each(|e| self.finalize_expr(e, who))?;
                    bs.into_iter().try_for_each(|b| self.finalize_block(b, who))?;
                }
                _ => {}
            }
        }
        if let Some(t) = b.tail.as_deref_mut() {
            self.finalize_expr(t, who)?;
        }
        Ok(())
    }

    fn finalize_expr(&mut self, e: &mut Expr, who: &str) -> Result<(), String> {
        match e {
            Expr::Cast(b, t) => {
                self.finalize_type(t, who)?;
                self.finalize_expr(b, who)
            }
            Expr::StructLit(name, fields) => {
                let mut t = Type::Named(name.clone());
                self.finalize_type(&mut t, who)?;
                if let Type::Named(n) = t {
                    *name = n;
                }
                for (_, v) in fields.iter_mut() {
                    self.finalize_expr(v, who)?;
                }
                Ok(())
            }
            Expr::Field(b, _) | Expr::Unary(_, b) => self.finalize_expr(b, who),
            Expr::Call(c, args) => {
                self.finalize_expr(c, who)?;
                for a in args.iter_mut() {
                    self.finalize_expr(&mut a.value, who)?;
                }
                Ok(())
            }
            Expr::List(xs) => xs.iter_mut().try_for_each(|x| self.finalize_expr(x, who)),
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                self.finalize_expr(a, who)?;
                self.finalize_expr(b, who)
            }
            Expr::SliceRange(b, lo, hi) => {
                self.finalize_expr(b, who)?;
                if let Some(x) = lo {
                    self.finalize_expr(x, who)?;
                }
                if let Some(x) = hi {
                    self.finalize_expr(x, who)?;
                }
                Ok(())
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.finalize_expr(cond, who)?;
                self.finalize_block(then_branch, who)?;
                if let Some(eb) = else_branch {
                    self.finalize_block(eb, who)?;
                }
                Ok(())
            }
            Expr::Match { scrutinee, arms } => {
                self.finalize_expr(scrutinee, who)?;
                arms.iter_mut().try_for_each(|a| self.finalize_block(&mut a.body, who))
            }
            Expr::Fork { body, .. } => self.finalize_block(body, who),
            Expr::Tx(tx) => {
                let (es, bs) = tx.parts_mut();
                es.into_iter().try_for_each(|e| self.finalize_expr(e, who))?;
                bs.into_iter().try_for_each(|b| self.finalize_block(b, who))
            }
            _ => Ok(()),
        }
    }

    fn finalize_type(&mut self, t: &mut Type, who: &str) -> Result<(), String> {
        match t {
            Type::Ptr(i) | Type::View(i, _) => self.finalize_type(i, who),
            Type::Named(n) => {
                let Some((base, args)) = split_applied(n) else { return Ok(()) };
                if self.genums.contains_key(&base) {
                    let name = self.enum_instance(&base, &args, who)?;
                    *n = name;
                    return Ok(());
                }
                if !self.gstructs.contains_key(&base) {
                    return Ok(());
                }
                let gs = self.gstructs[&base].clone();
                if args.len() != gs.tparams.len() {
                    return Err(format!(
                        "{who}: `{base}` takes {} type argument(s) and `{n}` gives {} [E2904]",
                        gs.tparams.len(),
                        args.len()
                    ));
                }
                let mut targs = Vec::new();
                for a in &args {
                    let mut at = parse_text(a);
                    self.finalize_type(&mut at, who)?;
                    targs.push(at);
                }
                for (p, t) in gs.tparams.iter().zip(targs.iter()) {
                    for b in &p.bounds {
                        if !satisfies(b, t) {
                            return Err(format!(
                                "{who}: `{}` is not `{b}`, which `{base}` requires of `{}` [E2902]",
                                type_text(t),
                                p.name
                            ));
                        }
                    }
                }
                let name = format!("{base}__{}", targs.iter().map(mangle_text).collect::<Vec<_>>().join("_"));
                if self.struct_done.insert(name.clone()) {
                    let map: HashMap<String, Type> =
                        gs.tparams.iter().map(|p| p.name.clone()).zip(targs.into_iter()).collect();
                    let mut def = gs.def.clone();
                    def.name = name.clone();
                    for f in def.fields.iter_mut() {
                        f.ty = subst(&f.ty, &map);
                    }
                    self.new_structs.push(def);
                    // the methods of its `impl<..>` blocks
                    let hits: Vec<(Vec<String>, Vec<Function>)> = self
                        .impls
                        .iter()
                        .filter(|i| i.base == base)
                        .map(|i| (i.header_args.clone(), i.methods.clone()))
                        .collect();
                    for (names, methods) in hits {
                        let tmap: HashMap<String, Type> = names
                            .iter()
                            .cloned()
                            .zip(args.iter().map(|a| parse_text(a)))
                            .collect();
                        for mut m in methods {
                            for p in m.params.iter_mut() {
                                p.ty = subst(&p.ty, &tmap);
                            }
                            if let Some(r) = m.ret.as_mut() {
                                *r = subst(r, &tmap);
                            }
                            subst_block(&mut m.body, &tmap);
                            m.name = format!("{name}_{}", m.name);
                            self.pending_methods.push(m);
                        }
                    }
                }
                *n = name;
                Ok(())
            }
        }
    }
}


fn subst_block(b: &mut Block, map: &HashMap<String, Type>) {
    for s in b.stmts.iter_mut() {
        match s {
            Stmt::Let { ty, value, array_len, .. } => {
                let was_param = matches!(ty, Some(Type::Named(n)) if map.contains_key(n));
                if let Some(t) = ty.as_mut() {
                    *t = subst(t, map);
                }
                subst_expr(value, map);
                // `let z: T` with no value became `0`; where T is a pointer to a struct it is a
                // pointer declared without a value (RFC-0026 section 8), not an integer.
                if was_param && array_len.is_none() && matches!(value, Expr::Int(0)) {
                    if let Some(Type::Ptr(inner)) = ty {
                        if let Type::Named(n) = inner.as_ref() {
                            if n.chars().next().is_some_and(|c| c.is_uppercase()) && !n.contains('<') {
                                *value = Expr::Call(
                                    Box::new(Expr::Var("__uninit_ptr".to_string())),
                                    vec![Arg { name: None, value: Expr::Var(n.clone()) }],
                                );
                            }
                        }
                    }
                }
            }
            Stmt::Assign { target, value } => {
                subst_expr(target, map);
                subst_expr(value, map);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => subst_expr(e, map),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    subst_expr(c, map);
                }
                subst_block(body, map);
            }
            Stmt::Par(v) => v.iter_mut().for_each(|e| subst_expr(e, map)),
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                peers.iter_mut().for_each(|e| subst_expr(e, map))
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                nodes.iter_mut().for_each(|(_, e)| subst_expr(e, map));
                subst_expr(yield_expr, map);
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => subst_block(body, map),
            Stmt::Tx(tx) => {
                let (es, bs) = tx.parts_mut();
                es.into_iter().for_each(|e| subst_expr(e, map));
                bs.into_iter().for_each(|b| subst_block(b, map));
            }
            _ => {}
        }
    }
    if let Some(t) = b.tail.as_deref_mut() {
        subst_expr(t, map);
    }
}

fn subst_expr(e: &mut Expr, map: &HashMap<String, Type>) {
    match e {
        Expr::Cast(b, t) => {
            *t = subst(t, map);
            subst_expr(b, map);
        }
        Expr::Var(n) => {
            // An explicit call `f<T>(..)` written inside a generic: its type arguments follow.
            if let Some((b, args)) = split_applied(n) {
                let a: Vec<String> = args.iter().map(|x| type_text(&subst(&parse_text(x), map))).collect();
                *n = format!("{b}<{}>", a.join(","));
            }
        }
        Expr::StructLit(name, fields) => {
            if let Type::Named(n) = subst(&Type::Named(name.clone()), map) {
                *name = n;
            }
            fields.iter_mut().for_each(|(_, v)| subst_expr(v, map));
        }
        Expr::Field(b, _) | Expr::Unary(_, b) => subst_expr(b, map),
        Expr::Call(c, args) => {
            subst_expr(c, map);
            args.iter_mut().for_each(|a| subst_expr(&mut a.value, map));
        }
        Expr::List(xs) => xs.iter_mut().for_each(|x| subst_expr(x, map)),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => {
            subst_expr(a, map);
            subst_expr(b, map);
        }
        Expr::SliceRange(b, lo, hi) => {
            subst_expr(b, map);
            if let Some(x) = lo {
                subst_expr(x, map);
            }
            if let Some(x) = hi {
                subst_expr(x, map);
            }
        }
        Expr::If { cond, then_branch, else_branch } => {
            subst_expr(cond, map);
            subst_block(then_branch, map);
            if let Some(eb) = else_branch {
                subst_block(eb, map);
            }
        }
        Expr::Match { scrutinee, arms } => {
            subst_expr(scrutinee, map);
            arms.iter_mut().for_each(|a| subst_block(&mut a.body, map));
        }
        Expr::Fork { body, .. } => subst_block(body, map),
        Expr::Tx(tx) => {
            let (es, bs) = tx.parts_mut();
            es.into_iter().for_each(|e| subst_expr(e, map));
            bs.into_iter().for_each(|b| subst_block(b, map));
        }
        _ => {}
    }
}

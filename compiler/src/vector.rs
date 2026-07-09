// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! SIMD vector types: the language side (names, the operation table and the type rules).
//!
//! A vector is a VALUE of a fixed number of integer lanes that lives in one vector register:
//! 128-bit `u8x16 u16x8 i16x8 u32x4 u64x2` (SSE4.1 on x86-64, NEON on AArch64) and 256-bit
//! `u8x32 u16x16 i16x16 u32x8 u64x4` (AVX2). It is held in a local, passed to and returned from
//! functions, and moved to and from memory only through a typed view with a load or store whose
//! bounds are PROVEN like an index (`crate::check`). It never lives in a struct, a global or a
//! view element, so there is no layout or alignment for a program to get wrong.
//!
//! Operators work lane by lane (`+ - * & | ^ ~ << >> >>>`, wrapping like the scalar ones), and
//! everything else is an intrinsic below, generic over the type of its vector argument. Every
//! lowering is a fixed instruction sequence with no branch on a lane's value: constant time.
//!
//! 256-bit types exist only inside a function marked `#[target_feature(avx2)]` (or in every
//! function under `--target-feature=avx2`). Such a function may be called from an unmarked one
//! only inside `if cpu_has_avx2() { .. }`, so a program ships an SSE path and an AVX2 path and
//! the compiler proves the AVX2 one never runs on a CPU without it.

use crate::ast::{Arg, BinOp, Block, Expr, Function, Global, Signature, Stmt, StructDef, Type, UnOp};
use std::collections::HashMap;

/// The CPU features a function may be compiled for (`#[target_feature(NAME)]`).
pub const TARGET_FEATURES: &[&str] = &["avx2"];

/// The builtin that asks the CPU (and the OS) whether AVX2 can run: 1 or 0.
pub const CPU_HAS_AVX2: &str = "cpu_has_avx2";

/// A lane's integer type.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Lane {
    U8,
    U16,
    I16,
    U32,
    U64,
}

impl Lane {
    pub fn bits(self) -> u32 {
        match self {
            Lane::U8 => 8,
            Lane::U16 | Lane::I16 => 16,
            Lane::U32 => 32,
            Lane::U64 => 64,
        }
    }
    pub fn signed(self) -> bool {
        self == Lane::I16
    }
    pub fn name(self) -> &'static str {
        match self {
            Lane::U8 => "u8",
            Lane::U16 => "u16",
            Lane::I16 => "i16",
            Lane::U32 => "u32",
            Lane::U64 => "u64",
        }
    }
}

/// A vector type: its lane type and lane count (128 or 256 bits in all).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct VTy {
    pub lane: Lane,
    pub lanes: u32,
}

/// Every vector type, 128-bit first.
pub const VECTOR_TYPES: [VTy; 10] = [
    VTy { lane: Lane::U8, lanes: 16 },
    VTy { lane: Lane::U16, lanes: 8 },
    VTy { lane: Lane::I16, lanes: 8 },
    VTy { lane: Lane::U32, lanes: 4 },
    VTy { lane: Lane::U64, lanes: 2 },
    VTy { lane: Lane::U8, lanes: 32 },
    VTy { lane: Lane::U16, lanes: 16 },
    VTy { lane: Lane::I16, lanes: 16 },
    VTy { lane: Lane::U32, lanes: 8 },
    VTy { lane: Lane::U64, lanes: 4 },
];

impl VTy {
    pub fn bits(self) -> u32 {
        self.lane.bits() * self.lanes
    }
    pub fn bytes(self) -> u32 {
        self.bits() / 8
    }
    /// A 256-bit (AVX2) type.
    pub fn is_wide(self) -> bool {
        self.bits() == 256
    }
    pub fn name(self) -> String {
        format!("{}x{}", self.lane.name(), self.lanes)
    }
    /// The type of one 128-bit half of a 256-bit type (itself for a 128-bit one).
    pub fn half(self) -> VTy {
        VTy { lane: self.lane, lanes: 128 / self.lane.bits() }
    }
    /// The 256-bit type made of two of this 128-bit one.
    pub fn double(self) -> VTy {
        VTy { lane: self.lane, lanes: 256 / self.lane.bits() }
    }
    /// Lanes per 128-bit half.
    pub fn half_lanes(self) -> u32 {
        128 / self.lane.bits()
    }
    pub fn from_name(n: &str) -> Option<VTy> {
        VECTOR_TYPES.iter().copied().find(|v| v.name() == n)
    }
}

/// The vector type a declared type names, if any.
pub fn vty_of_type(t: &Type) -> Option<VTy> {
    match t {
        Type::Named(n) => VTy::from_name(n),
        _ => None,
    }
}

/// The intrinsics generic over their vector argument, with their arity.
pub const OPS: &[(&str, usize)] = &[
    ("vstore", 3),
    ("vlane", 2),
    ("vwith_lane", 3),
    ("vrotl", 2),
    ("vrotr", 2),
    ("vshuffle", 2),
    ("vunpacklo", 2),
    ("vunpackhi", 2),
    ("valignr", 3),
    ("vperm128", 4),
    ("vlo128", 1),
    ("vhi128", 1),
    ("vcombine", 2),
    ("vandnot", 2),
    ("vmulhi", 2),
    ("vmul_even", 2),
    ("vcmpeq", 2),
    ("vcmpgt", 2),
    ("vselect", 3),
];

/// What a call name means when it is a vector builtin.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Builtin {
    /// `u32x4(a, b, c, d)`: one scalar per lane.
    Construct(VTy),
    /// `u32x4_splat(x)`: every lane `x`.
    Splat(VTy),
    /// `u32x4_load(view, i)`: the vector at element `i` of a view.
    Load(VTy),
    /// `u32x4_store(view, i, v)`: what `vstore(view, i, v)` becomes once its type is known.
    Store(VTy),
    /// A generic operation (`OPS`).
    Op(&'static str),
    /// `cpu_has_avx2()`.
    CpuHasAvx2,
}

/// The vector builtin a call name denotes.
pub fn builtin(name: &str) -> Option<Builtin> {
    if name == CPU_HAS_AVX2 {
        return Some(Builtin::CpuHasAvx2);
    }
    if let Some(&(op, _)) = OPS.iter().find(|(n, _)| *n == name) {
        return Some(Builtin::Op(op));
    }
    if let Some(v) = VTy::from_name(name) {
        return Some(Builtin::Construct(v));
    }
    if let Some(t) = name.strip_suffix("_splat").and_then(VTy::from_name) {
        return Some(Builtin::Splat(t));
    }
    if let Some(t) = name.strip_suffix("_load").and_then(VTy::from_name) {
        return Some(Builtin::Load(t));
    }
    if let Some(t) = name.strip_suffix("_store").and_then(VTy::from_name) {
        return Some(Builtin::Store(t));
    }
    None
}

/// The arity of a vector builtin.
pub fn arity(b: Builtin) -> usize {
    match b {
        Builtin::Construct(v) => v.lanes as usize,
        Builtin::Splat(_) => 1,
        Builtin::Load(_) => 2,
        Builtin::Store(_) => 3,
        Builtin::Op(op) => OPS.iter().find(|(n, _)| *n == op).map_or(0, |(_, a)| *a),
        Builtin::CpuHasAvx2 => 0,
    }
}

/// Every vector builtin name (reserved: no function may take one).
pub fn all_names() -> Vec<String> {
    let mut v: Vec<String> = OPS.iter().map(|(n, _)| n.to_string()).collect();
    v.push(CPU_HAS_AVX2.to_string());
    for t in VECTOR_TYPES {
        v.push(t.name());
        v.push(format!("{}_splat", t.name()));
        v.push(format!("{}_load", t.name()));
        v.push(format!("{}_store", t.name()));
    }
    v
}

/// A constant integer argument (a literal, possibly negated).
pub fn const_arg(e: &Expr) -> Option<i64> {
    match e {
        Expr::Int(n) => Some(*n),
        Expr::Unary(UnOp::Neg, x) => const_arg(x).map(|n| n.wrapping_neg()),
        _ => None,
    }
}

/// The value kinds the vector rules distinguish.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum T {
    /// Any integer-class value (an integer, a bool, a pointer, a view's address).
    Scalar,
    /// An `f64`.
    Float,
    Vec(VTy),
}

fn t_of_type(t: &Type) -> T {
    if let Some(v) = vty_of_type(t) {
        return T::Vec(v);
    }
    match t {
        Type::Named(n) if n == "f64" || n == "f32" => T::Float,
        _ => T::Scalar,
    }
}

fn show(t: T) -> String {
    match t {
        T::Scalar => "an integer".to_string(),
        T::Float => "an f64".to_string(),
        T::Vec(v) => v.name(),
    }
}

struct FnSig {
    params: Vec<T>,
    ret: T,
    avx2: bool,
}

struct Cx<'a> {
    fname: &'a str,
    sigs: &'a HashMap<String, FnSig>,
    env: HashMap<String, T>,
    /// The element type of each view in scope (parameters, locals, module-level views).
    views: HashMap<String, Type>,
    /// The function is compiled for AVX2.
    avx2: bool,
    /// Inside the `then` branch of `if cpu_has_avx2() { .. }`.
    guarded: bool,
    /// What the function returns.
    ret: T,
    uses_wide: bool,
    uses_float: bool,
    /// Every `vstore` call met, by address, with the type of the vector it stores.
    stores: HashMap<*const Expr, VTy>,
}

/// The type rules of the vector values, over the whole program (run before any desugaring):
/// operands of one operation have one vector type, a vector is never an index, a condition, a
/// struct field, a global or a view element, constant arguments are literals in range, 256-bit
/// types appear only in AVX2 functions, and an AVX2 function is called only from another one or
/// under `if cpu_has_avx2()`.
pub fn check_vector_types(
    funcs: &mut [Function],
    structs: &[StructDef],
    globals: &[Global],
    externs: &[Signature],
) -> Result<(), String> {
    for s in structs {
        for f in &s.fields {
            if let Some(v) = vty_of_type(&f.ty) {
                return Err(format!(
                    "struct `{}`: field `{}` has the vector type `{}`; a vector lives in a local \
                     or a parameter, and goes to memory through a view with `vstore`",
                    s.name,
                    f.name,
                    v.name()
                ));
            }
        }
    }
    let mut module_views: HashMap<String, Type> = HashMap::new();
    for g in globals {
        if let Some(t) = &g.ty {
            if let Some(v) = vty_of_type(t) {
                return Err(format!(
                    "global `{}` has the vector type `{}`; build the vector in the function that \
                     uses it (`{}_splat`, `{}(..)` or a load from a view)",
                    g.name,
                    v.name(),
                    v.name(),
                    v.name()
                ));
            }
            check_view_elem(t, &g.name, "global")?;
            if let Type::View(elem, _) = t {
                module_views.insert(g.name.clone(), elem.as_ref().clone());
            }
        }
    }
    for e in externs {
        let vec_ty = e.params.iter().map(|p| &p.ty).chain(e.ret.iter()).find_map(vty_of_type);
        if let Some(v) = vec_ty {
            return Err(format!(
                "extern fn `{}` takes or returns the vector type `{}`; vectors do not cross the \
                 C ABI boundary yet",
                e.name,
                v.name()
            ));
        }
    }
    let mut sigs: HashMap<String, FnSig> = HashMap::new();
    for f in funcs.iter() {
        sigs.insert(
            f.name.clone(),
            FnSig {
                params: f.params.iter().map(|p| t_of_type(&p.ty)).collect(),
                ret: f.ret.as_ref().map_or(T::Scalar, t_of_type),
                avx2: f.target_features.iter().any(|t| t == "avx2"),
            },
        );
    }
    for f in funcs.iter_mut() {
        let stores = check_function(f, &sigs, &module_views)?;
        if !stores.is_empty() {
            type_stores(&mut f.body, &stores);
        }
    }
    Ok(())
}

/// Renames each `vstore(view, i, v)` to the typed `<ty>_store(view, i, v)` the checker found
/// for it, so later passes (the bounds check, codegen) know the width without a type pass.
fn type_stores(b: &mut Block, stores: &HashMap<*const Expr, VTy>) {
    fn ex(e: &mut Expr, stores: &HashMap<*const Expr, VTy>) {
        let key = e as *const Expr;
        if let Some(v) = stores.get(&key)
            && let Expr::Call(callee, _) = e
        {
            **callee = Expr::Var(format!("{}_store", v.name()));
        }
        match e {
            Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => ex(x, stores),
            Expr::Binary(_, a, c) | Expr::Index(a, c) => {
                ex(a, stores);
                ex(c, stores);
            }
            Expr::Call(c, args) => {
                ex(c, stores);
                for a in args {
                    ex(&mut a.value, stores);
                }
            }
            Expr::If { cond, then_branch, else_branch } => {
                ex(cond, stores);
                type_stores(then_branch, stores);
                if let Some(e2) = else_branch {
                    type_stores(e2, stores);
                }
            }
            Expr::Match { arms, .. } => arms.iter_mut().for_each(|a| type_stores(&mut a.body, stores)),
            _ => {}
        }
    }
    for s in &mut b.stmts {
        match s {
            Stmt::Let { value, .. } => ex(value, stores),
            Stmt::Assign { target, value } => {
                ex(target, stores);
                ex(value, stores);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) => ex(e, stores),
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
                type_stores(body, stores)
            }
            _ => {}
        }
    }
    if let Some(t) = &mut b.tail {
        ex(t, stores);
    }
}

fn check_view_elem(t: &Type, name: &str, what: &str) -> Result<(), String> {
    if let Type::View(elem, _) = t
        && let Some(v) = vty_of_type(elem)
    {
        return Err(format!(
            "{what} `{name}` is a view of `{}`; a view holds scalars, and a vector is loaded from \
             one (`{}_load`) and stored to one (`vstore`)",
            v.name(),
            v.name()
        ));
    }
    Ok(())
}

fn check_function(
    f: &Function,
    sigs: &HashMap<String, FnSig>,
    module_views: &HashMap<String, Type>,
) -> Result<HashMap<*const Expr, VTy>, String> {
    let sig = &sigs[&f.name];
    let mut cx = Cx {
        fname: &f.name,
        sigs,
        env: HashMap::new(),
        views: module_views.clone(),
        avx2: sig.avx2,
        guarded: false,
        ret: sig.ret,
        uses_wide: false,
        uses_float: false,
        stores: HashMap::new(),
    };
    let mut sse_regs = 0;
    let mut int_regs = 0;
    for (p, t) in f.params.iter().zip(&sig.params) {
        check_view_elem(&p.ty, &p.name, "parameter")?;
        if let Type::View(elem, _) = &p.ty {
            cx.views.insert(p.name.clone(), elem.as_ref().clone());
        }
        cx.note(*t)?;
        if matches!(t, T::Vec(_) | T::Float) {
            sse_regs += 1;
        } else {
            int_regs += 1;
        }
        cx.env.insert(p.name.clone(), *t);
    }
    let vector_sig = matches!(sig.ret, T::Vec(_)) || sig.params.iter().any(|t| matches!(t, T::Vec(_)));
    if int_regs > 6 && vector_sig {
        return Err(format!(
            "function `{}` has a vector in its signature and more than 6 integer parameters; \
             they travel in the 6 integer argument registers (pass a view instead)",
            f.name
        ));
    }
    if sse_regs > 8 && f.params.iter().any(|p| vty_of_type(&p.ty).is_some()) {
        return Err(format!(
            "function `{}` takes more than 8 vector and f64 parameters; they travel in the 8 \
             vector argument registers",
            f.name
        ));
    }
    cx.note(sig.ret)?;
    for c in f.requires.iter().chain(&f.ensures) {
        if let Some(n) = mentions_vector(c, &cx.env) {
            return Err(format!(
                "function `{}`: the contract mentions the vector `{n}`; contracts are about \
                 integers (state the property of a lane with `vlane` in the body instead)",
                f.name
            ));
        }
    }
    if let (Some(rn), T::Vec(_)) = (&f.ret_name, sig.ret)
        && !f.ensures.is_empty()
    {
        return Err(format!(
            "function `{}`: `ensures` on the vector result `{rn}`; contracts are about integers",
            f.name
        ));
    }
    let body_t = cx.block(&f.body)?;
    if f.ret.is_some()
        && let Some(_tail) = &f.body.tail
    {
        cx.expect(body_t, sig.ret, "the function's value")?;
    }
    if cx.uses_wide && cx.uses_float {
        return Err(format!(
            "function `{}` uses both a 256-bit vector and f64; the f64 instructions are SSE \
             encoded and would stall on the dirty upper halves. Put the f64 work in another \
             function",
            f.name
        ));
    }
    Ok(cx.stores)
}

fn mentions_vector(e: &Expr, env: &HashMap<String, T>) -> Option<String> {
    let mut found = None;
    walk_vars(e, &mut |v| {
        if found.is_none() && matches!(env.get(v), Some(T::Vec(_))) {
            found = Some(v.to_string());
        }
    });
    found
}

fn walk_vars(e: &Expr, f: &mut dyn FnMut(&str)) {
    match e {
        Expr::Var(v) => f(v),
        Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => walk_vars(x, f),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            walk_vars(a, f);
            walk_vars(b, f);
        }
        Expr::Call(c, args) => {
            walk_vars(c, f);
            for a in args {
                walk_vars(&a.value, f);
            }
        }
        Expr::List(xs) => xs.iter().for_each(|x| walk_vars(x, f)),
        _ => {}
    }
}

impl Cx<'_> {
    fn err<R>(&self, msg: String) -> Result<R, String> {
        Err(format!("function `{}`: {msg}", self.fname))
    }

    /// Records the use of a type (a 256-bit one needs AVX2).
    fn note(&mut self, t: T) -> Result<(), String> {
        match t {
            T::Vec(v) if v.is_wide() => {
                if !self.avx2 {
                    return self.err(format!(
                        "`{}` is a 256-bit (AVX2) type; mark the function \
                         `#[target_feature(avx2)]` and call it under `if cpu_has_avx2() {{ .. }}`, \
                         or build with `--target-feature=avx2`",
                        v.name()
                    ));
                }
                self.uses_wide = true;
            }
            T::Float => self.uses_float = true,
            _ => {}
        }
        Ok(())
    }

    fn expect(&self, got: T, want: T, what: &str) -> Result<(), String> {
        let vector_involved = matches!(got, T::Vec(_)) || matches!(want, T::Vec(_));
        if vector_involved && got != want {
            return self.err(format!("{what} is {} where {} is expected", show(got), show(want)));
        }
        Ok(())
    }

    fn block(&mut self, b: &Block) -> Result<T, String> {
        for s in &b.stmts {
            self.stmt(s)?;
        }
        match &b.tail {
            Some(t) => self.expr(t),
            None => Ok(T::Scalar),
        }
    }

    fn scalar(&mut self, e: &Expr, what: &str) -> Result<(), String> {
        let t = self.expr(e)?;
        if let T::Vec(v) = t {
            return self.err(format!("{what} is the vector `{}`, not an integer", v.name()));
        }
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, value, array_len, .. } => {
                if let Some(t) = ty {
                    check_view_elem(t, name, "local")?;
                    if let Type::View(elem, _) = t {
                        self.views.insert(name.clone(), elem.as_ref().clone());
                    }
                }
                let declared = ty.as_ref().map(t_of_type);
                if let (Some(T::Vec(v)), Some(_)) = (declared, array_len) {
                    return self.err(format!("`let {name}[..]` of `{}`: arrays hold words", v.name()));
                }
                let vt = if let (Some(T::Vec(v)), Expr::Int(0)) = (declared, value) {
                    // `let mut v: u32x4` with no initializer: the zero vector.
                    T::Vec(v)
                } else {
                    self.expr(value)?
                };
                let t = match declared {
                    Some(d @ T::Vec(_)) => {
                        self.expect(vt, d, &format!("the value of `{name}`"))?;
                        d
                    }
                    Some(d) => {
                        self.expect(vt, d, &format!("the value of `{name}`"))?;
                        d
                    }
                    None => vt,
                };
                self.note(t)?;
                self.env.insert(name.clone(), t);
                Ok(())
            }
            Stmt::Assign { target, value } => {
                let vt = self.expr(value)?;
                match target {
                    Expr::Var(n) => {
                        let tt = self.env.get(n).copied().unwrap_or(T::Scalar);
                        self.expect(vt, tt, &format!("the value assigned to `{n}`"))
                    }
                    other => {
                        if let T::Vec(v) = vt {
                            return self.err(format!(
                                "a `{}` is stored with `vstore(view, index, value)`, not by \
                                 assigning to an element or a field",
                                v.name()
                            ));
                        }
                        self.expr(other).map(|_| ())
                    }
                }
            }
            Stmt::Return(Some(e)) => {
                let t = self.expr(e)?;
                self.expect(t, self.ret, "the returned value")
            }
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => Ok(()),
            Stmt::For { cond, invariant, body, .. } => {
                if let Some(c) = cond {
                    self.scalar(c, "a loop condition")?;
                }
                for i in invariant {
                    if let Some(n) = mentions_vector(i, &self.env) {
                        return self.err(format!("a loop invariant mentions the vector `{n}`"));
                    }
                }
                self.block(body).map(|_| ())
            }
            Stmt::Expr(e) => self.expr(e).map(|_| ()),
            Stmt::Spawn(_) | Stmt::Par(_) | Stmt::ParLet { .. } | Stmt::ParReduce { .. } => {
                let peers: Vec<&Expr> = match s {
                    Stmt::Spawn(e) => vec![e],
                    Stmt::Par(p) | Stmt::ParLet { peers: p, .. } | Stmt::ParReduce { peers: p, .. } => {
                        p.iter().collect()
                    }
                    _ => unreachable!(),
                };
                for p in peers {
                    if let Expr::Call(_, args) = p {
                        for a in args {
                            if let T::Vec(v) = self.expr(&a.value)? {
                                return self.err(format!(
                                    "a `{}` is passed to a thread; threads take integer arguments",
                                    v.name()
                                ));
                            }
                        }
                    }
                    if let T::Vec(v) = self.expr(p)? {
                        return self.err(format!("a thread's result is the vector `{}`", v.name()));
                    }
                }
                Ok(())
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes {
                    self.scalar(e, "a graph node")?;
                }
                self.scalar(yield_expr, "a graph's value")
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body).map(|_| ()),
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    fn expr(&mut self, e: &Expr) -> Result<T, String> {
        match e {
            Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
            Expr::Int(_) | Expr::Bool(_) | Expr::Str(_) => Ok(T::Scalar),
            Expr::Decimal(_) => {
                self.uses_float = true;
                Ok(T::Float)
            }
            Expr::Var(n) => Ok(self.env.get(n).copied().unwrap_or(T::Scalar)),
            Expr::Field(x, _) => {
                if let T::Vec(v) = self.expr(x)? {
                    return self.err(format!("a `{}` has no fields; read a lane with `vlane`", v.name()));
                }
                Ok(T::Scalar)
            }
            Expr::Index(b, i) => {
                if let T::Vec(v) = self.expr(b)? {
                    return self.err(format!(
                        "a `{}` is not indexed; read lane k with `vlane(v, k)`",
                        v.name()
                    ));
                }
                self.scalar(i, "an index")?;
                Ok(T::Scalar)
            }
            Expr::SliceRange(b, lo, hi) => {
                self.scalar(b, "a sliced value")?;
                for x in lo.iter().chain(hi.iter()) {
                    self.scalar(x, "a slice bound")?;
                }
                Ok(T::Scalar)
            }
            Expr::List(xs) => {
                for x in xs {
                    self.scalar(x, "a list element")?;
                }
                Ok(T::Scalar)
            }
            Expr::StructLit(_, fields) => {
                for (_, v) in fields {
                    self.scalar(v, "a struct field")?;
                }
                Ok(T::Scalar)
            }
            Expr::Unary(op, x) => {
                let t = self.expr(x)?;
                match (op, t) {
                    (UnOp::Not, T::Vec(v)) => self.err(format!(
                        "`not` is boolean; the lane-wise complement of a `{}` is `~`",
                        v.name()
                    )),
                    (UnOp::Neg | UnOp::BitNot, T::Vec(v)) => Ok(T::Vec(v)),
                    (_, t) => Ok(t),
                }
            }
            Expr::Binary(op, l, r) => self.binary(op, l, r),
            Expr::If { cond, then_branch, else_branch } => {
                self.scalar(cond, "a condition")?;
                let saved = self.guarded;
                if conjuncts_have_cpu_check(cond) {
                    self.guarded = true;
                }
                let tt = self.block(then_branch)?;
                self.guarded = saved;
                let et = match else_branch {
                    Some(b) => self.block(b)?,
                    None => T::Scalar,
                };
                if matches!(tt, T::Vec(_)) || matches!(et, T::Vec(_)) {
                    if else_branch.is_none() {
                        return self.err("an `if` whose value is a vector needs an `else`".to_string());
                    }
                    self.expect(et, tt, "the `else` branch")?;
                }
                Ok(tt)
            }
            Expr::Match { scrutinee, arms } => {
                self.scalar(scrutinee, "a match scrutinee")?;
                let mut out = T::Scalar;
                for a in arms {
                    out = self.block(&a.body)?;
                    if let T::Vec(v) = out {
                        return self.err(format!("a `match` arm's value is the vector `{}`; use `if`", v.name()));
                    }
                }
                Ok(out)
            }
            Expr::Cast(x, ty) => {
                let from = self.expr(x)?;
                let to = t_of_type(ty);
                match (from, to) {
                    (T::Vec(a), T::Vec(b)) => {
                        if a.bits() != b.bits() {
                            return self.err(format!(
                                "`{} as {}` reinterprets the bits, so both must be {}-bit",
                                a.name(),
                                b.name(),
                                a.bits()
                            ));
                        }
                        self.note(to)?;
                        Ok(to)
                    }
                    (T::Vec(a), _) => self.err(format!(
                        "a `{}` cannot be cast to a scalar; read a lane with `vlane`",
                        a.name()
                    )),
                    (_, T::Vec(b)) => self.err(format!(
                        "a scalar cannot be cast to `{}`; use `{}_splat(x)` or `{}(..)`",
                        b.name(),
                        b.name(),
                        b.name()
                    )),
                    (_, t) => {
                        if t == T::Float {
                            self.uses_float = true;
                        }
                        Ok(t)
                    }
                }
            }
            Expr::Call(callee, args) => self.call(e, callee, args),
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    fn binary(&mut self, op: &BinOp, l: &Expr, r: &Expr) -> Result<T, String> {
        let lt = self.expr(l)?;
        let rt = self.expr(r)?;
        let (lv, rv) = (matches!(lt, T::Vec(_)), matches!(rt, T::Vec(_)));
        if !lv && !rv {
            return Ok(if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
                && (lt == T::Float || rt == T::Float)
            {
                T::Float
            } else {
                T::Scalar
            });
        }
        let sym = op_text(op);
        match op {
            BinOp::Shl | BinOp::Shr | BinOp::LShr => {
                let T::Vec(v) = lt else {
                    return self.err(format!("`{sym}` shifts a vector by an integer, not the other way"));
                };
                if rv {
                    return self.err(format!(
                        "the shift count of a `{}` is one integer for every lane",
                        v.name()
                    ));
                }
                if v.lane == Lane::U8 {
                    return self.err(format!("`{}` has no shifts (no 8-bit lane shift instruction)", v.name()));
                }
                if let Some(n) = const_arg(r)
                    && !(0..v.lane.bits() as i64).contains(&n)
                {
                    return self.err(format!(
                        "shift of a `{}` by {n}: a constant count must be in 0..{}",
                        v.name(),
                        v.lane.bits()
                    ));
                }
                Ok(lt)
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                if lt != rt {
                    return self.err(format!(
                        "`{sym}` between {} and {}: both operands must have the same vector type",
                        show(lt),
                        show(rt)
                    ));
                }
                let T::Vec(v) = lt else { unreachable!() };
                if *op == BinOp::Mul && !matches!(v.lane.bits(), 16 | 32) {
                    return self.err(format!(
                        "`*` on `{}`: lane multiplication exists for 16- and 32-bit lanes \
                         (for 32x32->64 use `vmul_even` on u32 lanes)",
                        v.name()
                    ));
                }
                Ok(lt)
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => self.err(format!(
                "`{sym}` on vectors: compare lane by lane with `vcmpeq`/`vcmpgt`, which give a mask \
                 for `vselect`"
            )),
            _ => self.err(format!("`{sym}` is not defined on vectors")),
        }
    }

    fn vec_arg(&mut self, name: &str, args: &[Arg], i: usize) -> Result<VTy, String> {
        match self.expr(&args[i].value)? {
            T::Vec(v) => Ok(v),
            t => self.err(format!("argument {} of `{name}` is {}, not a vector", i + 1, show(t))),
        }
    }

    fn lit_arg(&self, name: &str, args: &[Arg], i: usize, range: std::ops::Range<i64>) -> Result<i64, String> {
        let Some(n) = const_arg(&args[i].value) else {
            return self.err(format!("argument {} of `{name}` must be an integer literal", i + 1));
        };
        if !range.contains(&n) {
            return self.err(format!(
                "argument {} of `{name}` is {n}, outside {}..{}",
                i + 1,
                range.start,
                range.end
            ));
        }
        Ok(n)
    }

    fn same(&self, name: &str, a: VTy, b: VTy) -> Result<(), String> {
        if a != b {
            return self.err(format!("`{name}` of `{}` and `{}`: both must have the same type", a.name(), b.name()));
        }
        Ok(())
    }

    fn view_arg(&mut self, name: &str, args: &[Arg], vbytes: u32) -> Result<(), String> {
        let Expr::Var(view) = &args[0].value else {
            return self.err(format!("the first argument of `{name}` must name a view (`u8[n]`, `u32[n]`, ..)"));
        };
        let Some(elem) = self.views.get(view).cloned() else {
            return self.err(format!(
                "`{name}` reads `{view}`, which is not a view; declare it `u8[n]`, `u32[n]` or \
                 another typed view so its length is known"
            ));
        };
        let eb = crate::codegen::kind_of_type(&elem).bits().max(8) / 8;
        if vbytes % eb != 0 {
            return self.err(format!("`{name}` on a view of {eb}-byte elements"));
        }
        self.scalar(&args[1].value, "an index")
    }

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Arg]) -> Result<T, String> {
        let Expr::Var(name) = callee else {
            for a in args {
                self.scalar(&a.value, "an argument")?;
            }
            return Ok(T::Scalar);
        };
        if let Some(b) = builtin(name) {
            if args.len() != arity(b) {
                return self.err(format!("`{name}` takes {} argument(s), not {}", arity(b), args.len()));
            }
            let t = self.vector_builtin(name, b, args)?;
            if b == Builtin::Op("vstore") {
                let v = self.vec_arg(name, args, 2)?;
                self.stores.insert(e as *const Expr, v);
            }
            self.note(t)?;
            return Ok(t);
        }
        if let Some(sig) = self.sigs.get(name) {
            if sig.avx2 && !self.avx2 && !self.guarded {
                return self.err(format!(
                    "`{name}` is compiled for AVX2 (`#[target_feature(avx2)]`); call it inside \
                     `if cpu_has_avx2() {{ .. }}` so it never runs on a CPU without AVX2"
                ));
            }
            for (i, a) in args.iter().enumerate() {
                let at = self.expr(&a.value)?;
                if let Some(&pt) = sig.params.get(i) {
                    self.expect(at, pt, &format!("argument {} of `{name}`", i + 1))?;
                }
            }
            return Ok(sig.ret);
        }
        for (i, a) in args.iter().enumerate() {
            if let T::Vec(v) = self.expr(&a.value)? {
                return self.err(format!("argument {} of `{name}` is the vector `{}`", i + 1, v.name()));
            }
        }
        Ok(if name == "peekf64" || name == "peekf32" {
            self.uses_float = true;
            T::Float
        } else {
            T::Scalar
        })
    }

    fn vector_builtin(&mut self, name: &str, b: Builtin, args: &[Arg]) -> Result<T, String> {
        match b {
            Builtin::CpuHasAvx2 => Ok(T::Scalar),
            Builtin::Construct(v) | Builtin::Splat(v) => {
                for a in args {
                    self.scalar(&a.value, &format!("a lane of `{}`", v.name()))?;
                }
                Ok(T::Vec(v))
            }
            Builtin::Load(v) => {
                self.view_arg(name, args, v.bytes())?;
                Ok(T::Vec(v))
            }
            Builtin::Store(v) => {
                let got = self.vec_arg(name, args, 2)?;
                self.same(name, v, got)?;
                self.view_arg(name, args, v.bytes())?;
                Ok(T::Scalar)
            }
            Builtin::Op(op) => self.generic_op(op, args),
        }
    }

    fn generic_op(&mut self, op: &str, args: &[Arg]) -> Result<T, String> {
        match op {
            "vstore" => {
                let v = self.vec_arg(op, args, 2)?;
                self.view_arg(op, args, v.bytes())?;
                Ok(T::Scalar)
            }
            "vlane" => {
                let v = self.vec_arg(op, args, 0)?;
                self.lit_arg(op, args, 1, 0..v.lanes as i64)?;
                Ok(T::Scalar)
            }
            "vwith_lane" => {
                let v = self.vec_arg(op, args, 0)?;
                self.lit_arg(op, args, 1, 0..v.lanes as i64)?;
                self.scalar(&args[2].value, "the new lane")?;
                Ok(T::Vec(v))
            }
            "vrotl" | "vrotr" => {
                let v = self.vec_arg(op, args, 0)?;
                if v.lane == Lane::U8 {
                    return self.err(format!("`{op}` on `{}`: rotates exist for 16-, 32- and 64-bit lanes", v.name()));
                }
                self.lit_arg(op, args, 1, i64::MIN..i64::MAX)?;
                Ok(T::Vec(v))
            }
            "vshuffle" => {
                let v = self.vec_arg(op, args, 0)?;
                let Expr::List(items) = &args[1].value else {
                    return self.err(format!(
                        "the pattern of `vshuffle` is a list of {} lane indexes, like `[3, 2, 1, 0]`",
                        v.lanes
                    ));
                };
                if items.len() != v.lanes as usize {
                    return self.err(format!(
                        "the pattern of `vshuffle` on `{}` has {} entries, not {}",
                        v.name(),
                        items.len(),
                        v.lanes
                    ));
                }
                let in_lane = v.is_wide() && v.lane.bits() <= 16;
                for (i, it) in items.iter().enumerate() {
                    let Some(p) = const_arg(it) else {
                        return self.err("a `vshuffle` pattern entry must be an integer literal".to_string());
                    };
                    if !(0..v.lanes as i64).contains(&p) {
                        return self.err(format!("`vshuffle` pattern entry {p} is outside 0..{}", v.lanes));
                    }
                    let h = v.half_lanes() as i64;
                    if in_lane && p / h != i as i64 / h {
                        return self.err(format!(
                            "`vshuffle` on `{}` moves a lane across the 128-bit halves (entry {i} is \
                             {p}); AVX2 shuffles {}-bit lanes within each half only. Use \
                             `vperm128` to move halves",
                            v.name(),
                            v.lane.bits()
                        ));
                    }
                }
                Ok(T::Vec(v))
            }
            "vunpacklo" | "vunpackhi" | "vandnot" | "vcmpeq" | "vcmpgt" => {
                let a = self.vec_arg(op, args, 0)?;
                let b = self.vec_arg(op, args, 1)?;
                self.same(op, a, b)?;
                Ok(T::Vec(a))
            }
            "valignr" => {
                let a = self.vec_arg(op, args, 0)?;
                let b = self.vec_arg(op, args, 1)?;
                self.same(op, a, b)?;
                self.lit_arg(op, args, 2, 0..a.half_lanes() as i64 + 1)?;
                Ok(T::Vec(a))
            }
            "vperm128" => {
                let a = self.vec_arg(op, args, 0)?;
                let b = self.vec_arg(op, args, 1)?;
                self.same(op, a, b)?;
                if !a.is_wide() {
                    return self.err(format!("`vperm128` moves the halves of a 256-bit vector, not a `{}`", a.name()));
                }
                self.lit_arg(op, args, 2, 0..4)?;
                self.lit_arg(op, args, 3, 0..4)?;
                Ok(T::Vec(a))
            }
            "vlo128" | "vhi128" => {
                let a = self.vec_arg(op, args, 0)?;
                if !a.is_wide() {
                    return self.err(format!("`{op}` takes a half of a 256-bit vector, not of a `{}`", a.name()));
                }
                Ok(T::Vec(a.half()))
            }
            "vcombine" => {
                let a = self.vec_arg(op, args, 0)?;
                let b = self.vec_arg(op, args, 1)?;
                self.same(op, a, b)?;
                if a.is_wide() {
                    return self.err(format!("`vcombine` joins two 128-bit halves, not two `{}`", a.name()));
                }
                Ok(T::Vec(a.double()))
            }
            "vmulhi" => {
                let a = self.vec_arg(op, args, 0)?;
                let b = self.vec_arg(op, args, 1)?;
                self.same(op, a, b)?;
                if a.lane.bits() != 16 {
                    return self.err(format!("`vmulhi` exists for 16-bit lanes, not `{}`", a.name()));
                }
                Ok(T::Vec(a))
            }
            "vmul_even" => {
                let a = self.vec_arg(op, args, 0)?;
                let b = self.vec_arg(op, args, 1)?;
                self.same(op, a, b)?;
                if a.lane != Lane::U32 {
                    return self.err(format!("`vmul_even` multiplies u32 lanes into u64 ones, not `{}`", a.name()));
                }
                Ok(T::Vec(VTy { lane: Lane::U64, lanes: a.lanes / 2 }))
            }
            "vselect" => {
                let m = self.vec_arg(op, args, 0)?;
                let a = self.vec_arg(op, args, 1)?;
                let b = self.vec_arg(op, args, 2)?;
                self.same(op, m, a)?;
                self.same(op, a, b)?;
                Ok(T::Vec(a))
            }
            _ => unreachable!("an op in OPS without rules: {op}"),
        }
    }
}

fn op_text(op: &BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::LShr => ">>>",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::Le => "<=",
        BinOp::Ge => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Implies => "implies",
        BinOp::In => "in",
    }
}

/// Whether a condition is `cpu_has_avx2()` or a `&&` chain with it as one conjunct.
fn conjuncts_have_cpu_check(c: &Expr) -> bool {
    match c {
        Expr::Call(callee, args) => {
            args.is_empty() && matches!(callee.as_ref(), Expr::Var(n) if n == CPU_HAS_AVX2)
        }
        Expr::Binary(BinOp::And, a, b) => conjuncts_have_cpu_check(a) || conjuncts_have_cpu_check(b),
        _ => false,
    }
}

/// Every `--target-feature=NAME` on the command line, each one checked against
/// [`TARGET_FEATURES`].
pub fn target_features_from_args(args: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in args {
        if let Some(f) = a.strip_prefix("--target-feature=") {
            if !TARGET_FEATURES.contains(&f) {
                return Err(format!(
                    "unknown target feature `{f}` in `{a}`; the target features are: {}",
                    TARGET_FEATURES.join(", ")
                ));
            }
            out.push(f.to_string());
        }
    }
    Ok(out)
}

/// `--target-feature=avx2` compiles the whole program for the feature: every function is marked
/// as if it carried `#[target_feature(avx2)]` (the binary then needs that CPU to run at all).
pub fn apply_target_features(funcs: &mut [Function], features: &[String]) {
    for f in funcs {
        for t in features {
            if !f.target_features.contains(t) {
                f.target_features.push(t.clone());
            }
        }
    }
}

/// The number of view elements a vector load or store at one index covers, given the view's
/// element width in bytes.
pub fn elements_covered(v: VTy, elem_bytes: u32) -> u32 {
    v.bytes() / elem_bytes.max(1)
}

/// The vector type of an already-checked expression, `None` for a scalar one, given the vector
/// type of each variable in scope (`var`) and, for a user function, its vector result (`ret`:
/// `None` for an unknown name, `Some(None)` for a function with a scalar result). Shared by the
/// backends, which type their expressions the same way.
pub fn expr_vty(
    e: &Expr,
    var: &dyn Fn(&str) -> Option<VTy>,
    ret: &dyn Fn(&str) -> Option<Option<VTy>>,
) -> Option<VTy> {
    let rec = |x: &Expr| expr_vty(x, var, ret);
    match e {
        Expr::Var(n) => var(n),
        Expr::Binary(op, l, _) => match op {
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::LShr => rec(l),
            _ => None,
        },
        Expr::Unary(UnOp::Neg | UnOp::BitNot, x) => rec(x),
        Expr::Cast(_, ty) => vty_of_type(ty),
        Expr::If { then_branch, .. } => then_branch.tail.as_ref().and_then(|t| rec(t)),
        Expr::Call(callee, args) => {
            let Expr::Var(name) = callee.as_ref() else { return None };
            if let Some(r) = ret(name) {
                return r;
            }
            match builtin(name)? {
                Builtin::Construct(v) | Builtin::Splat(v) | Builtin::Load(v) => Some(v),
                Builtin::Store(_) | Builtin::CpuHasAvx2 => None,
                Builtin::Op(op) => {
                    let a0 = args.first().and_then(|a| rec(&a.value));
                    match op {
                        "vstore" | "vlane" => None,
                        "vlo128" | "vhi128" => a0.map(VTy::half),
                        "vcombine" => a0.map(VTy::double),
                        "vmul_even" => a0.map(|v| VTy { lane: Lane::U64, lanes: v.lanes / 2 }),
                        "vselect" => args.get(1).and_then(|a| rec(&a.value)),
                        _ => a0,
                    }
                }
            }
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "vector_tests.rs"]
mod tests;

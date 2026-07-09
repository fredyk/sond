// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Struct lowering.
//!
//! A struct value is laid out as a fixed-size word array, one 8-byte word per
//! field, in declaration order. So `let p: Point` lowers to `let p[N]` (N = field
//! count) and `p.field` lowers to `p[field_index]`. This reuses the existing
//! word-array codegen: no new codegen is needed, structs are pure front-end sugar.
//!
//! Methods (`impl Point { fn m(self, ..) { .. } }`) are parsed into free functions
//! named `Point_m` with a `self` receiver typed as the struct. Here we lower a
//! method CALL `p.m(a)` to `Point_m(p, a)`: a minimal OOP over the flat namespace,
//! again with no new codegen.
//!
//! First slices (grown by TDD): field access on struct-typed locals and params,
//! struct literals, and method calls. Nested structs and value/pointer mutability
//! rules are follow-ups.

use crate::ast::{
    Arg, BinOp, Block, EnumDef, Expr, Function, Global, MatchArm, Param, Stmt, StructDef, Type,
    UnOp,
};
use std::collections::{HashMap, HashSet};

/// What the desugarer knows about one enum variant: which enum it belongs to, its
/// integer tag (declaration order), whether its enum carries ANY payload (so the whole
/// enum uses the 2-word struct representation), and whether THIS variant carries one.
struct VariantInfo {
    enum_name: String,
    tag: i64,
    /// The owning enum has ≥1 payloaded variant → `{__tag, __payload}` struct form.
    enum_payloaded: bool,
    /// This specific variant carries a value (`Some(i64)` vs `None`).
    has_payload: bool,
}

/// Field indices of the synthetic 2-word struct that backs a payloaded enum.
const TAG: &str = "__tag";
const PAYLOAD: &str = "__payload";

/// Lowers sum types to forms the codegen already understands, and RETURNS the synthetic
/// struct definitions that payloaded enums need (the caller feeds them into
/// `desugar_structs`). Two representations, chosen per enum:
///
/// * **Payload-free** (`enum Shape { Circle, Square }`) → each variant becomes its
///   integer tag, and `match` becomes an if/else-if chain over integer equality. One
///   word, returnable by value, unchanged from before.
/// * **Payloaded** (`enum Opt { Some(i64), None }`) → a 2-word struct `{__tag, __payload}`.
///   A constructor `Some(v)` becomes the struct literal `Opt { __tag: 0, __payload: v }`;
///   a bare `None` becomes `Opt { __tag: 1, __payload: 0 }`; and `match` reads `.__tag`,
///   binding `.__payload` inside a `Some(x) => ..` arm. This reuses the struct word-array
///   codegen entirely (no new backend), and is the `Option`/`Result` (nil-safety) base.
///
/// The last arm of a `match` is the unconditional `else` (sound because exhaustiveness
/// was checked beforehand).
pub fn desugar_enums(funcs: &mut [Function], enums: &[EnumDef]) -> Vec<StructDef> {
    let mut info: HashMap<String, VariantInfo> = HashMap::new();
    let mut synth: Vec<StructDef> = Vec::new();
    for e in enums {
        let payloaded = e.variants.iter().any(|v| v.payload.is_some());
        for (i, v) in e.variants.iter().enumerate() {
            info.insert(
                v.name.clone(),
                VariantInfo {
                    enum_name: e.name.clone(),
                    tag: i as i64,
                    enum_payloaded: payloaded,
                    has_payload: v.payload.is_some(),
                },
            );
        }
        // A payloaded enum is backed by a 2-word record: the tag then the payload.
        if payloaded {
            synth.push(StructDef {
                vis: e.vis,
                origin: crate::ast::Origin::default(),
                name: e.name.clone(),
                fields: vec![
                    Param {
                        name: TAG.to_string(),
                        ty: Type::Named("i64".to_string()),
                    },
                    Param {
                        name: PAYLOAD.to_string(),
                        ty: Type::Named("i64".to_string()),
                    },
                ],
            });
        }
    }
    for f in funcs {
        lower_enum_block(&mut f.body, &info);
    }
    synth
}

fn lower_enum_block(b: &mut Block, info: &HashMap<String, VariantInfo>) {
    for s in &mut b.stmts {
        match s {
            Stmt::Let { value, .. } | Stmt::Return(Some(value)) | Stmt::Expr(value) => {
                lower_enum_expr(value, info)
            }
            Stmt::Assign { target, value } => {
                lower_enum_expr(target, info);
                lower_enum_expr(value, info);
            }
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    lower_enum_expr(c, info);
                }
                lower_enum_block(body, info);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut b.tail {
        lower_enum_expr(t, info);
    }
}

/// The struct literal for a variant used as a VALUE, either a bare variant (`None`,
/// no payload → payload word 0) or a constructor (`Some(v)` → payload word = `v`).
fn variant_struct_lit(vi: &VariantInfo, payload: Expr) -> Expr {
    Expr::StructLit(
        vi.enum_name.clone(),
        vec![
            (TAG.to_string(), Box::new(Expr::Int(vi.tag))),
            (PAYLOAD.to_string(), Box::new(payload)),
        ],
    )
}

fn lower_enum_expr(e: &mut Expr, info: &HashMap<String, VariantInfo>) {
    match e {
        // A bare variant name (`Red`, `None`). Payload-free enum → its integer tag;
        // payloaded enum → the 2-word struct literal with an unused (0) payload.
        Expr::Var(n) => {
            if let Some(vi) = info.get(n) {
                *e = if vi.enum_payloaded {
                    variant_struct_lit(vi, Expr::Int(0))
                } else {
                    Expr::Int(vi.tag)
                };
            }
        }
        // A constructor call `Some(v)`: a payloaded variant applied to its payload.
        // Becomes the 2-word struct literal carrying `v`. (Non-constructor calls fall
        // through to the normal recursion.)
        Expr::Call(callee, args) => {
            let ctor = if let Expr::Var(n) = callee.as_ref() {
                info.get(n).filter(|vi| vi.has_payload).map(|vi| vi.tag)
            } else {
                None
            };
            if let (Some(_), Expr::Var(n)) = (ctor, callee.as_ref()) {
                let vi = &info[n];
                // Lower the payload expression first (it may itself be a variant).
                let mut payload = args
                    .first()
                    .map(|a| a.value.clone())
                    .unwrap_or(Expr::Int(0));
                lower_enum_expr(&mut payload, info);
                *e = variant_struct_lit(vi, payload);
            } else {
                lower_enum_expr(callee, info);
                for a in args.iter_mut() {
                    lower_enum_expr(&mut a.value, info);
                }
            }
        }
        Expr::Match { scrutinee, arms } => {
            lower_enum_expr(scrutinee, info);
            for a in arms.iter_mut() {
                lower_enum_block(&mut a.body, info);
            }
            // The enum these arms belong to decides the representation.
            let payloaded = arms
                .first()
                .and_then(|a| info.get(&a.variant))
                .map(|vi| vi.enum_payloaded)
                .unwrap_or(false);
            *e = if payloaded {
                lower_match_payload(scrutinee, arms, info)
            } else {
                lower_match_int(scrutinee, arms, info)
            };
        }
        Expr::Binary(_, l, r) => {
            lower_enum_expr(l, info);
            lower_enum_expr(r, info);
        }
        Expr::Unary(_, x) => lower_enum_expr(x, info),
        Expr::Index(b, i) => {
            lower_enum_expr(b, info);
            lower_enum_expr(i, info);
        }
        Expr::Field(b, _) => lower_enum_expr(b, info),
        Expr::List(items) => items.iter_mut().for_each(|it| lower_enum_expr(it, info)),
        Expr::StructLit(_, fl) => fl.iter_mut().for_each(|(_, v)| lower_enum_expr(v, info)),
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            lower_enum_expr(cond, info);
            lower_enum_block(then_branch, info);
            if let Some(eb) = else_branch {
                lower_enum_block(eb, info);
            }
        }
        Expr::Cast(inner, _) => lower_enum_expr(inner, info),
        _ => {}
    }
}

/// If/else-if chain for a PAYLOAD-FREE match: the scrutinee is an integer tag, so each
/// arm tests `scrutinee == tag`. Scrutinee and bodies are already lowered.
fn lower_match_int(
    scrutinee: &Expr,
    arms: &[MatchArm],
    info: &HashMap<String, VariantInfo>,
) -> Expr {
    let n = arms.len();
    let mut acc = arms[n - 1].body.clone(); // final else = the last arm
    for i in (0..n - 1).rev() {
        let tag = info.get(&arms[i].variant).map(|vi| vi.tag).unwrap_or(0);
        let cond = Expr::Binary(
            BinOp::Eq,
            Box::new(scrutinee.clone()),
            Box::new(Expr::Int(tag)),
        );
        let if_expr = Expr::If {
            cond: Box::new(cond),
            then_branch: Box::new(arms[i].body.clone()),
            else_branch: Some(Box::new(acc)),
        };
        acc = Block {
            stmts: Vec::new(),
            tail: Some(Box::new(if_expr)),
            stmt_lines: Vec::new(),
        };
    }
    match acc.tail {
        Some(t) => *t,
        None => Expr::Int(0),
    }
}

/// If/else-if chain for a PAYLOADED match: the scrutinee is a 2-word struct, so each arm
/// tests `scrutinee.__tag == tag` and, when it binds (`Some(x) => ..`), prepends
/// `let x = scrutinee.__payload` to the arm body. Scrutinee and bodies are already lowered.
fn lower_match_payload(
    scrutinee: &Expr,
    arms: &[MatchArm],
    info: &HashMap<String, VariantInfo>,
) -> Expr {
    let n = arms.len();
    let mut acc = arm_block(scrutinee, &arms[n - 1]); // final else = the last arm
    for i in (0..n - 1).rev() {
        let tag = info.get(&arms[i].variant).map(|vi| vi.tag).unwrap_or(0);
        let cond = Expr::Binary(
            BinOp::Eq,
            Box::new(Expr::Field(Box::new(scrutinee.clone()), TAG.to_string())),
            Box::new(Expr::Int(tag)),
        );
        let if_expr = Expr::If {
            cond: Box::new(cond),
            then_branch: Box::new(arm_block(scrutinee, &arms[i])),
            else_branch: Some(Box::new(acc)),
        };
        acc = Block {
            stmts: Vec::new(),
            tail: Some(Box::new(if_expr)),
            stmt_lines: Vec::new(),
        };
    }
    match acc.tail {
        Some(t) => *t,
        None => Expr::Int(0),
    }
}

/// The block a payloaded arm runs: its body, with `let binding = scrutinee.__payload`
/// prepended when the arm binds the carried value (`Some(x) => ..`).
fn arm_block(scrutinee: &Expr, arm: &MatchArm) -> Block {
    let mut b = arm.body.clone();
    if let Some(bind) = &arm.binding {
        // Through `insert_stmt`, so the arm's own lines do not shift under the binding. This one
        // is not reporting wrong lines today only because name resolution runs before this pass;
        // left as a plain `stmts.insert` it is the same trap as the `for` desugaring, armed and
        // waiting for the day the order of the phases changes.
        let line = b.stmt_lines.first().copied().unwrap_or(0);
        b.insert_stmt(
            0,
            Stmt::Let {
                mutable: false,
                name: bind.clone(),
                ty: None,
                value: Expr::Field(Box::new(scrutinee.clone()), PAYLOAD.to_string()),
                array_len: None,
                refinement: Vec::new(),
            },
            line,
        );
    }
    b
}

/// Hoists every struct literal that appears in an EXPRESSION position, a call
/// argument, an operand, a branch tail: anywhere except the direct initializer of a
/// `let`: into a preceding `let __litN = <lit>`, replacing the literal with `__litN`.
/// After this pass a struct literal exists ONLY as a `let` initializer, which the struct
/// pass already lowers to an allocated word-array, so a constructor works in any
/// position: `f(Some(42))`, `return Some(x)`, `if c { None } else { Some(y) }`. Runs
/// AFTER enum desugaring (which turns constructors into struct literals) and BEFORE
/// struct desugaring. This is the prerequisite for passing/returning enum values by
/// value without a special case in the backend.
pub fn hoist_struct_literals(funcs: &mut [Function]) {
    for f in funcs {
        let mut counter = 0usize;
        hoist_block(&mut f.body, &mut counter);
    }
}

fn hoist_block(b: &mut Block, counter: &mut usize) {
    let mut out: Vec<Stmt> = Vec::with_capacity(b.stmts.len());
    for mut stmt in std::mem::take(&mut b.stmts) {
        let mut hoists: Vec<Stmt> = Vec::new();
        match &mut stmt {
            // A direct `let p = StructLit` stays (the struct pass lowers it); only hoist
            // literals nested inside a non-literal initializer.
            Stmt::Let { value, .. } => {
                if !matches!(value, Expr::StructLit(..)) {
                    hoist_in_expr(value, &mut hoists, counter);
                }
            }
            Stmt::Assign { target, value } => {
                hoist_in_expr(target, &mut hoists, counter);
                hoist_in_expr(value, &mut hoists, counter);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) => hoist_in_expr(e, &mut hoists, counter),
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    hoist_in_expr(c, &mut hoists, counter);
                }
                hoist_block(body, counter);
            }
            _ => {}
        }
        out.extend(hoists); // the temps precede the statement that uses them
        out.push(stmt);
    }
    b.stmts = out;
    // The block's tail: hoist nested literals into appended temps (evaluated after the
    // statements, before the tail). If the tail IS a literal, it becomes that temp's var,
    // so a struct-literal branch tail turns into a struct address a backend can return.
    if let Some(tail) = &mut b.tail {
        let mut hoists: Vec<Stmt> = Vec::new();
        hoist_in_expr(tail, &mut hoists, counter);
        b.stmts.extend(hoists);
    }
}

fn hoist_in_expr(e: &mut Expr, hoists: &mut Vec<Stmt>, counter: &mut usize) {
    match e {
        Expr::StructLit(_, fields) => {
            // Hoist any literals nested in the field values first (inner temps precede).
            for (_, v) in fields.iter_mut() {
                hoist_in_expr(v, hoists, counter);
            }
            let name = format!("__lit{}", *counter);
            *counter += 1;
            let lit = std::mem::replace(e, Expr::Var(name.clone()));
            hoists.push(Stmt::Let {
                mutable: false,
                name,
                ty: None,
                value: lit,
                array_len: None,
                refinement: Vec::new(),
            });
        }
        Expr::Call(c, args) => {
            hoist_in_expr(c, hoists, counter);
            for a in args.iter_mut() {
                hoist_in_expr(&mut a.value, hoists, counter);
            }
        }
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            hoist_in_expr(l, hoists, counter);
            hoist_in_expr(r, hoists, counter);
        }
        // `f(x).field`: the struct a call returns has no name to read a field from, so the call
        // is bound to a temp first, as a struct literal is, and the field reads that temp.
        Expr::Field(x, _) if matches!(x.as_ref(), Expr::Call(..)) => {
            hoist_in_expr(x, hoists, counter);
            let name = format!("__call{}", *counter);
            *counter += 1;
            let call = std::mem::replace(x.as_mut(), Expr::Var(name.clone()));
            hoists.push(Stmt::Let {
                mutable: false,
                name,
                ty: None,
                value: call,
                array_len: None,
                refinement: Vec::new(),
            });
        }
        Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => {
            hoist_in_expr(x, hoists, counter)
        }
        Expr::List(items) => items
            .iter_mut()
            .for_each(|it| hoist_in_expr(it, hoists, counter)),
        // An `if` owns its branch blocks: hoist within THEM at their own level (a branch's
        // struct-literal tail becomes a local in that branch), never across the boundary.
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            hoist_in_expr(cond, hoists, counter);
            hoist_block(then_branch, counter);
            if let Some(eb) = else_branch {
                hoist_block(eb, counter);
            }
        }
        _ => {}
    }
}

/// One struct field: its word offset in the struct, whether it is declared `f64`, the struct its
/// value names (a pointer's pointee, or the slice struct of a slice field), and whether it is a
/// slice field, which takes two words (`ptr` then `len`) inline in the struct.
#[derive(Clone)]
struct FieldInfo {
    off: i64,
    is_f64: bool,
    of: Option<String>,
    is_slice: bool,
    /// A field whose type is another struct: that struct's words sit inline in this one, and the
    /// field's value is the address of the first of them.
    is_inline: bool,
}
/// struct name -> (field name -> its layout)
type FieldMap = HashMap<String, HashMap<String, FieldInfo>>;
/// struct name -> size in words
type SizeMap = HashMap<String, i64>;

/// The slice struct a field of type `ty` is, when it is a slice (`u8[]`, `Point[]` when `Point` is
/// one of `names`, or its lowered struct).
fn slice_field_struct(ty: &Type, names: &dyn Fn(&str) -> bool) -> Option<String> {
    match ty {
        Type::View(elem, None) => match elem.as_ref() {
            Type::Named(n) if names(n) => Some(slice_struct_name(n)),
            _ => scalar_elem(elem).map(|e| slice_struct_name(&e)),
        },
        Type::Named(n) if is_slice_struct(n) => Some(n.clone()),
        _ => None,
    }
}

/// Lays out every struct: each field's word offset (a slice field takes two words) and each
/// struct's size in words.
fn layout_structs(structs: &[StructDef]) -> (FieldMap, SizeMap) {
    let defs: HashMap<&str, &StructDef> = structs.iter().map(|s| (s.name.as_str(), s)).collect();
    let names: HashSet<String> = structs.iter().map(|s| s.name.clone()).collect();
    let mut fields: FieldMap = HashMap::new();
    let mut sizes: SizeMap = HashMap::new();
    for s in structs {
        let mut fm = HashMap::new();
        let mut off = 0i64;
        for f in &s.fields {
            let info = match slice_field_struct(&f.ty, &|n| names.contains(n)) {
                Some(sn) => {
                    let info = FieldInfo { off, is_f64: false, of: Some(sn), is_slice: true, is_inline: false };
                    off += 2;
                    info
                }
                None => {
                    // A field typed with another struct by value is stored inline.
                    let inline = match &f.ty {
                        Type::Named(n) if names.contains(n) => Some(n.clone()),
                        _ => None,
                    };
                    if let Some(n) = inline {
                        let info = FieldInfo { off, is_f64: false, of: Some(n.clone()), is_slice: false, is_inline: true };
                        off += inline_words(&n, &defs, &mut Vec::new());
                        fm.insert(f.name.clone(), info);
                        continue;
                    }
                    let of = match &f.ty {
                        Type::Ptr(inner) => base_struct(inner).filter(|n| names.contains(*n)).map(str::to_string),
                        _ => None,
                    };
                    let info = FieldInfo { off, is_f64: is_f64_field(&f.ty), of, is_slice: false, is_inline: false };
                    off += 1;
                    info
                }
            };
            fm.insert(f.name.clone(), info);
        }
        sizes.insert(s.name.clone(), off);
        fields.insert(s.name.clone(), fm);
    }
    (fields, sizes)
}

/// The size in words of struct `name`, counting the structs it holds inline. A struct that holds
/// itself by value has no finite size: its inline field counts as one word, so layout terminates.
fn inline_words(name: &str, defs: &HashMap<&str, &StructDef>, visiting: &mut Vec<String>) -> i64 {
    let Some(def) = defs.get(name) else {
        return 1;
    };
    if visiting.iter().any(|v| v == name) {
        return 1;
    }
    visiting.push(name.to_string());
    let mut words = 0;
    for f in &def.fields {
        words += match slice_field_struct(&f.ty, &|n| defs.contains_key(n)) {
            Some(_) => 2,
            None => match &f.ty {
                Type::Named(n) if defs.contains_key(n.as_str()) => inline_words(n, defs, visiting),
                _ => 1,
            },
        };
    }
    visiting.pop();
    words
}

/// The struct an expression names, when it is a struct-typed local or a field whose value is one
/// (a pointer field's pointee, or a slice field's slice struct): `q.p` is `N` when `p` is `*N`.
fn struct_of(e: &Expr, locals: &HashMap<String, String>, fields: &FieldMap) -> Option<String> {
    match e {
        Expr::Var(n) => locals.get(n).cloned(),
        Expr::Field(b, f) => {
            let owner = struct_of(b, locals, fields)?;
            fields.get(&owner)?.get(f)?.of.clone()
        }
        // `a[i]` of an array of structs is element `i`, a struct of the array's element type.
        Expr::Index(b, _) => elem_struct_of(b, locals, fields).map(|(s, _, _)| s),
        _ => None,
    }
}

/// The struct `b`'s elements are, when `b[i]` is element `i` of an array of structs, with the
/// address of element 0: a stack or module-level `S[n]` and a `*S` (their own address), a slice
/// `S[]` (its `ptr` word), or a pointer field `q.f` with `f: *S` (the word it holds).
fn elem_struct_of(b: &Expr, locals: &HashMap<String, String>, fields: &FieldMap) -> Option<(String, Expr, bool)> {
    let slice_data = |sname: &str| {
        let elem = slice_elem(sname)?;
        fields.contains_key(&elem).then(|| (elem, Expr::Field(Box::new(b.clone()), "ptr".to_string()), true))
    };
    match b {
        Expr::Var(n) => {
            if let Some(s) = ELEM_STRUCTS.with(|m| m.borrow().get(n).cloned()) {
                return Some((s, b.clone(), false));
            }
            slice_data(locals.get(n)?)
        }
        Expr::Field(base, f) => {
            let outer = struct_of(base, locals, fields)?;
            let info = fields.get(&outer)?.get(f)?;
            let of = info.of.clone()?;
            if info.is_slice {
                slice_data(&of)
            } else if info.is_inline {
                None
            } else {
                Some((of, b.clone(), false))
            }
        }
        _ => None,
    }
}

/// `data + i * (bytes of one S)`: the address of element `i` of an array of `sname`.
fn elem_addr(data: Expr, idx: Expr, sname: &str, sizes: &SizeMap) -> Expr {
    let bytes = sizes.get(sname).copied().unwrap_or(1) * 8;
    match idx {
        Expr::Int(0) => data,
        Expr::Int(k) => Expr::Binary(BinOp::Add, Box::new(data), Box::new(Expr::Int(k * bytes))),
        other => Expr::Binary(BinOp::Add, Box::new(data), Box::new(scaled(other, bytes))),
    }
}

/// Every free function by name, with its declared return type: the mangled names (`Type_method`)
/// spot method calls, and the return type of a method gives a `let` of its call its type.
type MethodSet = HashMap<String, Option<Type>>;

/// Whether a struct field is declared `f64`. Its word holds IEEE double bits, so it is
/// read with `peekf64` and written with `pokef64` (the SSE class), never as an integer word.
fn is_f64_field(ty: &Type) -> bool {
    matches!(ty, Type::Named(n) if n == "f64")
}

/// `base + idx * 8`, the address of word `idx` of a struct.
fn field_addr(base: Expr, idx: i64) -> Expr {
    Expr::Binary(BinOp::Add, Box::new(base), Box::new(Expr::Int(idx * 8)))
}

/// `peekf64(addr)`: the read of an `f64` field.
fn peekf64_call(addr: Expr) -> Expr {
    Expr::Call(
        Box::new(Expr::Var("peekf64".to_string())),
        vec![Arg { name: None, value: addr }],
    )
}

/// An assignment to an already lowered `f64` field (`peekf64(addr) = v`) becomes the store
/// `pokef64(addr, v)`; any other assignment is returned unchanged.
fn lower_f64_field_store(target: Expr, value: Expr) -> Stmt {
    if let Expr::Call(callee, args) = &target
        && matches!(callee.as_ref(), Expr::Var(n) if n == "peekf64")
        && args.len() == 1
    {
        let addr = args[0].value.clone();
        return Stmt::Expr(Expr::Call(
            Box::new(Expr::Var("pokef64".to_string())),
            vec![Arg { name: None, value: addr }, Arg { name: None, value }],
        ));
    }
    Stmt::Assign { target, value }
}

/// The base, word offset and slice struct of `e` when it is a slice field read (`w.s`).
/// Counts the temporaries that bind a call's slice before it is stored in a slice field, so each
/// has a name of its own.
static SLICE_STORE_TEMPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
use std::sync::atomic::Ordering;

fn slice_field_of(e: &Expr, locals: &HashMap<String, String>, fields: &FieldMap) -> Option<(Expr, i64, String)> {
    let Expr::Field(base, f) = e else {
        return None;
    };
    let owner = struct_of(base, locals, fields)?;
    let info = fields.get(&owner)?.get(f)?;
    if !info.is_slice {
        return None;
    }
    Some(((**base).clone(), info.off, info.of.clone()?))
}

/// The parents of struct `sname` (RFC-0031): its inline fields named after their own type, in
/// declaration order. Empty for a struct that extends nothing.
fn parents_of(sname: &str, fields: &FieldMap) -> Vec<String> {
    let Some(fm) = fields.get(sname) else {
        return Vec::new();
    };
    let mut found: Vec<(i64, String)> = fm
        .iter()
        .filter(|(n, i)| i.is_inline && i.of.as_deref() == Some(n.as_str()))
        .map(|(n, i)| (i.off, n.clone()))
        .collect();
    found.sort();
    found.into_iter().map(|(_, n)| n).collect()
}

/// The names of the parent fields to go through to reach `field`, when `sname` does not declare it
/// itself but an ancestor does: `["Circle", "Shape"]` for `d.id` on a `Dot: Circle` (`Circle: Shape`).
fn parent_path(sname: &str, field: &str, fields: &FieldMap) -> Option<Vec<String>> {
    if fields.get(sname)?.contains_key(field) {
        return Some(Vec::new());
    }
    for parent in parents_of(sname, fields) {
        if let Some(mut path) = parent_path(&parent, field, fields) {
            path.insert(0, parent);
            return Some(path);
        }
    }
    None
}

/// The declared return type of the method `value` calls, when `value` is `recv.m(..)` on a local
/// whose struct (or a parent of it) has the method `m`.
fn method_call_return(
    value: &Expr,
    locals: &HashMap<String, String>,
    methods: &MethodSet,
    fields: &FieldMap,
) -> Option<Type> {
    let Expr::Call(c, _) = value else { return None };
    let Expr::Field(base, method) = c.as_ref() else { return None };
    let Expr::Var(recv) = base.as_ref() else { return None };
    let sname = locals.get(recv)?;
    let (mangled, _) = find_method(sname, method, methods, fields)?;
    methods.get(&mangled)?.clone()
}

/// The method `method` of `sname`: its own, or the one of the nearest ancestor that has it (the
/// check has refused two parents that disagree), with the parent fields to go through to reach the
/// receiver it takes.
fn find_method(sname: &str, method: &str, methods: &MethodSet, fields: &FieldMap) -> Option<(String, Vec<String>)> {
    let mangled = format!("{sname}_{method}");
    if methods.contains_key(&mangled) {
        return Some((mangled, Vec::new()));
    }
    for parent in parents_of(sname, fields) {
        if let Some((m, mut path)) = find_method(&parent, method, methods, fields) {
            path.insert(0, parent);
            return Some((m, path));
        }
    }
    None
}

thread_local! {
    /// The names of the function being lowered that hold a struct VALUE with words of their own: a
    /// struct global, a `let p = S { .. }` and a `let p: S`. Assigning a whole struct to one of them
    /// copies the words (`p = q`), as `let p: S = q` does; a name that is a pointer anywhere in
    /// the function is left out, so `p = q` on it moves the pointer.
    static VALUE_STRUCTS: std::cell::RefCell<HashSet<String>> = std::cell::RefCell::new(HashSet::new());
    /// The struct type each parameter of each function takes (by value or through `*T`), so a call can
    /// pass a child where a parent is expected (RFC-0031).
    static PARAM_STRUCTS: std::cell::RefCell<HashMap<String, Vec<Option<String>>>> = std::cell::RefCell::new(HashMap::new());
    /// The names of the function being lowered whose `[i]` is element `i` of an array of structs,
    /// with the struct: a stack or module-level `S[n]`, and a `*S` parameter or local.
    static ELEM_STRUCTS: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
}

/// Records that `name[i]` is element `i` of an array of `sname`.
fn note_elem_struct(name: &str, sname: &str) {
    ELEM_STRUCTS.with(|m| m.borrow_mut().insert(name.to_string(), sname.to_string()));
}

/// The names in `f` that hold a struct value with words of their own (see `VALUE_STRUCTS`).
fn value_struct_names<'a>(
    f: &Function,
    globals: impl Iterator<Item = &'a String>,
    sizes: &SizeMap,
) -> HashSet<String> {
    fn walk(b: &Block, sizes: &SizeMap, values: &mut HashSet<String>, pointers: &mut HashSet<String>) {
        for s in &b.stmts {
            if let Stmt::Let { name, ty, value, .. } = s {
                let by_value = match (ty, value) {
                    (Some(Type::Named(t)), _) => sizes.contains_key(t.as_str()),
                    (None, Expr::StructLit(t, _)) => sizes.contains_key(t.as_str()),
                    _ => false,
                };
                if by_value {
                    values.insert(name.clone());
                } else {
                    pointers.insert(name.clone());
                }
            }
            let mut inner = Vec::new();
            match s {
                Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => inner.push(body),
                Stmt::Let { value: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr(e) | Stmt::Return(Some(e)) => {
                    crate::check::nested_blocks(e, &mut inner)
                }
                _ => {}
            }
            for b in inner {
                walk(b, sizes, values, pointers);
            }
        }
        if let Some(t) = &b.tail {
            let mut inner = Vec::new();
            crate::check::nested_blocks(t, &mut inner);
            for b in inner {
                walk(b, sizes, values, pointers);
            }
        }
    }
    let mut values: HashSet<String> = globals.cloned().collect();
    let mut pointers: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
    walk(&f.body, sizes, &mut values, &mut pointers);
    values.retain(|n| !pointers.contains(n));
    values
}

/// The parent fields to go through to get from `from` to its ancestor `to`; empty when they are the
/// same struct, `None` when `to` is not an ancestor.
fn ancestor_path(from: &str, to: &str, fields: &FieldMap) -> Option<Vec<String>> {
    if from == to {
        return Some(Vec::new());
    }
    for parent in parents_of(from, fields) {
        if let Some(mut path) = ancestor_path(&parent, to, fields) {
            path.insert(0, parent);
            return Some(path);
        }
    }
    None
}

/// A struct literal that names inherited fields (`Circle { id: 5, r: 2 }`): those entries move into a
/// literal of the parent that declares them, stored under the parent's own field.
fn regroup_literal(sname: &str, lit: Vec<(String, Box<Expr>)>, fields: &FieldMap) -> Vec<(String, Box<Expr>)> {
    let parents = parents_of(sname, fields);
    if parents.is_empty() {
        return lit;
    }
    let own = &fields[sname];
    let (mut mine, mut inherited): (Vec<_>, Vec<_>) = lit.into_iter().partition(|(n, _)| own.contains_key(n));
    let mut out = Vec::new();
    for parent in parents {
        let (theirs, rest): (Vec<_>, Vec<_>) =
            inherited.into_iter().partition(|(n, _)| parent_path(&parent, n, fields).is_some());
        inherited = rest;
        if theirs.is_empty() || mine.iter().any(|(n, _)| *n == parent) {
            continue;
        }
        let inner = regroup_literal(&parent, theirs, fields);
        out.push((parent.clone(), Box::new(Expr::StructLit(parent, inner))));
    }
    out.append(&mut mine);
    out.append(&mut inherited);
    out
}

/// The base, word offset and struct of an expression that names a struct stored inline in another
/// (`l.b` where `b: Point`), when it is one.
fn inline_field_of(e: &Expr, locals: &HashMap<String, String>, fields: &FieldMap) -> Option<(Expr, i64, String)> {
    // Element `i` of an array of structs is a struct stored in place too, at its own address.
    if let Expr::Index(b, _) = e
        && let Some((s, _, _)) = elem_struct_of(b, locals, fields)
    {
        return Some((e.clone(), 0, s));
    }
    let Expr::Field(base, f) = e else {
        return None;
    };
    let owner = struct_of(base, locals, fields)?;
    let info = fields.get(&owner)?.get(f)?;
    if !info.is_inline {
        return None;
    }
    Some(((**base).clone(), info.off, info.of.clone()?))
}

/// The stores that fill the struct `sname` stored inline at word `off` of `dst` from `value`: a
/// struct literal (field by field, nested literals recursively) or any other struct value, whose
/// words are copied.
fn inline_stores(
    dst: &Expr,
    off: i64,
    sname: &str,
    value: Expr,
    fields: &FieldMap,
    sizes: &SizeMap,
    locals: &mut HashMap<String, String>,
    methods: &MethodSet,
) -> Vec<Stmt> {
    let mut out = Vec::new();
    match value {
        Expr::StructLit(n, lit) if n == sname => {
            for (fname, fval) in regroup_literal(sname, lit, fields) {
                let info = fields[sname][&fname].clone();
                let at = off + info.off;
                let mut v = *fval;
                if info.is_inline {
                    let inner = info.of.clone().expect("an inline field names its struct");
                    out.extend(inline_stores(dst, at, &inner, v, fields, sizes, locals, methods));
                    continue;
                }
                desugar_expr(&mut v, fields, sizes, locals, methods);
                if info.is_slice {
                    out.extend(slice_field_stores(dst.clone(), at, v));
                    continue;
                }
                let target = if info.is_f64 {
                    peekf64_call(field_addr(dst.clone(), at))
                } else {
                    Expr::Index(Box::new(dst.clone()), Box::new(Expr::Int(at)))
                };
                out.push(lower_f64_field_store(target, v));
            }
        }
        mut other => {
            desugar_expr(&mut other, fields, sizes, locals, methods);
            for k in 0..sizes[sname] {
                out.push(Stmt::Assign {
                    target: Expr::Index(Box::new(dst.clone()), Box::new(Expr::Int(off + k))),
                    value: Expr::Index(Box::new(other.clone()), Box::new(Expr::Int(k))),
                });
            }
        }
    }
    out
}

/// The stores that build the slice field at word `off` of `dst` from `value`: a slice literal, a
/// `ptr_from_int(addr, len)`, or the two words of a slice variable or field (its address). The
/// `ptr` word comes first, then `len`.
fn slice_field_stores(dst: Expr, off: i64, value: Expr) -> Vec<Stmt> {
    let word = |k: i64, v: Expr| {
        lower_f64_field_store(
            Expr::Index(Box::new(dst.clone()), Box::new(Expr::Int(off + k))),
            v,
        )
    };
    match value {
        Expr::StructLit(sname, lit) if is_slice_struct(&sname) => {
            let take = |name: &str| {
                lit.iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| (**v).clone())
                    .unwrap_or_else(|| panic!("a slice literal of `{sname}` needs `{name}`"))
            };
            vec![word(0, take("ptr")), word(1, take("len"))]
        }
        Expr::Call(callee, args)
            if matches!(callee.as_ref(), Expr::Var(n) if n == "ptr_from_int") && args.len() == 2 =>
        {
            vec![word(0, args[0].value.clone()), word(1, args[1].value.clone())]
        }
        // A slice variable, or a slice field's address: its two words are copied.
        Expr::Var(_) | Expr::Binary(BinOp::Add, _, _) => vec![
            word(0, Expr::Index(Box::new(value.clone()), Box::new(Expr::Int(0)))),
            word(1, Expr::Index(Box::new(value), Box::new(Expr::Int(1)))),
        ],
        other => panic!(
            "a slice field takes a slice literal, `ptr_from_int(addr, len)`, or a slice variable \
             or field, not {other:?}"
        ),
    }
}

/// The underlying struct name of a type, whether written as a value (`Point`) or
/// a pointer (`*Point`). Both lower to the same base-address representation, so
/// they resolve field access identically. Returns None for non-named types.
/// `let q: S = p` where `p` is a struct local or global of the same value struct `S`:
/// returns (q, S, p). Structs with a slice field are left to their own path.
fn struct_value_copy(
    s: &Stmt,
    locals: &HashMap<String, String>,
    sizes: &SizeMap,
    fields: &FieldMap,
) -> Option<(String, String, String)> {
    let Stmt::Let { name, ty: Some(Type::Named(sname)), value: Expr::Var(src), array_len: None, .. } = s
    else {
        return None;
    };
    if !sizes.contains_key(sname) || locals.get(src) != Some(sname) {
        return None;
    }
    if fields.get(sname)?.values().any(|f| f.is_slice) {
        return None;
    }
    Some((name.clone(), sname.clone(), src.clone()))
}

fn base_struct(ty: &Type) -> Option<&str> {
    match ty {
        Type::Named(n) => Some(n),
        Type::Ptr(inner) => base_struct(inner),
        // A view is a base address of ELEMENTS, never a struct value.
        Type::View(..) => None,
    }
}

/// Lowers all struct declarations, `let`s, field accesses and method calls in
/// `funcs` to the word-array + free-function forms the codegen already understands.
/// A module-level struct (RFC-0019 section 3.1 needs one to watch): `let mut g: S` is storage of its
/// own, S's words in `.data`, and `g` names its base address, as a struct parameter does. Returns
/// each struct global with its struct name. A `S { .. }` initializer becomes field assignments at the
/// top of `main`, since a global initializer must be a constant.
pub fn lower_struct_globals(
    funcs: &mut [Function],
    globals: &mut [Global],
    structs: &[StructDef],
) -> Result<Vec<StructGlobal>, String> {
    let (_, sizes) = layout_structs(structs);
    let mut out = Vec::new();
    for g in globals.iter_mut() {
        // `let mut G: S[n]`: n elements of S's words each, zeroed in `.data`; `G[i]` is element `i`.
        if let Some(Type::View(elem, Some(len))) = &g.ty
            && let Type::Named(s) = elem.as_ref()
            && let Some(&words) = sizes.get(s.as_str())
        {
            let Ok(n) = len.parse::<i64>() else {
                return Err(format!("`{}`: a module-level array of structs needs a literal length", g.name));
            };
            let s = s.clone();
            g.ty = None;
            g.array_len = Some(n * words);
            g.init = Expr::List(vec![Expr::Int(0); (n * words) as usize]);
            out.push(StructGlobal { name: g.name.clone(), strukt: s, array: true });
            continue;
        }
        // A struct global is typed (`let mut g: S`) or is built by its literal (`let mut g = S { .. }`).
        let s = match (&g.ty, &g.init) {
            (Some(Type::Named(s)), _) => s.clone(),
            (None, Expr::StructLit(s, _)) => s.clone(),
            _ => continue,
        };
        let Some(&words) = sizes.get(&s) else {
            continue;
        };
        let init = std::mem::replace(&mut g.init, Expr::Int(0));
        g.ty = None;
        g.array_len = Some(words);
        g.init = Expr::List(vec![Expr::Int(0); words as usize]);
        if let Expr::StructLit(_, values) = init {
            if !values.is_empty() {
                let Some(main) = funcs.iter_mut().find(|f| f.name == "main") else {
                    return Err(format!(
                        "`{}`: a struct global with an initializer needs a `main` to assign it",
                        g.name
                    ));
                };
                for (i, (field, value)) in values.into_iter().enumerate() {
                    let target = Expr::Field(Box::new(Expr::Var(g.name.clone())), field);
                    main.body.insert_stmt(i, Stmt::Assign { target, value: *value }, 0);
                }
            }
        }
        out.push(StructGlobal { name: g.name.clone(), strukt: s, array: false });
    }
    Ok(out)
}

/// A module-level struct value or array of structs, as `lower_struct_globals` leaves it.
pub struct StructGlobal {
    pub name: String,
    /// The struct it holds, or the struct of its elements.
    pub strukt: String,
    /// Whether it is an array of structs (`let mut G: S[n]`) rather than one struct.
    pub array: bool,
}

pub fn desugar_structs(funcs: &mut [Function], structs: &[StructDef]) {
    desugar_structs_with_globals(funcs, structs, &[]);
}

/// `desugar_structs`, given the module-level struct globals (`lower_struct_globals`): inside every
/// function each one is a struct-typed name, as a struct local is.
pub fn desugar_structs_with_globals(funcs: &mut [Function], structs: &[StructDef], struct_globals: &[StructGlobal]) {
    let (fields, sizes) = layout_structs(structs);
    PARAM_STRUCTS.with(|m| {
        *m.borrow_mut() = funcs
            .iter()
            .map(|f| (f.name.clone(), f.params.iter().map(|p| base_struct(&p.ty).filter(|n| sizes.contains_key(*n)).map(str::to_string)).collect()))
            .collect();
    });
    // Before the lowering below, so the temporaries it introduces are lowered like any struct let.
    sret_rewrite(funcs, &sizes);
    // A `let r = f(..)` whose callee returns a struct/enum: annotate it with that return
    // type (`let r: Ret = f(..)`), so the existing type-annotation path below reserves r's
    // region and registers it as a struct local. The value stays a call; the backend
    // receives it by value (RAX:RDX). Done before lowering so `r.field`/`match r` resolve.
    // Only a struct BY VALUE is a struct return. A `-> *S` function returns one word, the address
    // of its struct, so it must not be annotated or read back as the struct itself.
    let fn_ret_struct: HashMap<String, String> = funcs
        .iter()
        .filter_map(|f| match &f.ret {
            Some(Type::Named(tn)) if sizes.contains_key(tn.as_str()) => Some((f.name.clone(), tn.clone())),
            _ => None,
        })
        .collect();
    // The full return type of each function that returns a struct or a pointer to one: a call
    // bound by `let` takes that type (`*S` keeps its pointer form).
    let fn_ret_ty: HashMap<String, Type> = funcs
        .iter()
        .filter_map(|f| match &f.ret {
            Some(t) if base_struct(t).is_some_and(|tn| sizes.contains_key(tn)) => Some((f.name.clone(), t.clone())),
            _ => None,
        })
        .collect();
    for f in funcs.iter_mut() {
        if let Some(Type::Named(tn)) = &f.ret
            && sizes.contains_key(tn.as_str())
        {
            let tn = tn.clone();
            let mut n = 0;
            bind_struct_call_returns(&mut f.body, &tn, &fn_ret_struct, &mut n);
        }
        annotate_struct_returns_block(&mut f.body, &fn_ret_ty);
    }
    // Every function name is a potential method target (`Type_method`); a call
    // `p.method(..)` on a struct-typed `p` is rewritten to `Type_method(p, ..)`.
    let methods: MethodSet = funcs.iter().map(|f| (f.name.clone(), f.ret.clone())).collect();
    for f in funcs.iter_mut() {
        // Struct-typed locals are function-scoped, matching the array frame model.
        let mut locals: HashMap<String, String> = HashMap::new();
        for g in struct_globals {
            locals.insert(g.name.clone(), g.strukt.clone());
        }
        // A module-level array of structs is indexed by element, not used as one struct.
        ELEM_STRUCTS.with(|m| m.borrow_mut().clear());
        for g in struct_globals {
            if g.array {
                locals.remove(&g.name);
                note_elem_struct(&g.name, &g.strukt);
            }
        }
        // A struct parameter is passed by reference (its base address), so field
        // access inside the body resolves just like a struct local.
        for p in &f.params {
            // Both a value struct (`p: Point`) and a pointer struct (`p: *Point`)
            // are received as a base address, so field access resolves the same.
            if let Some(tn) = base_struct(&p.ty).filter(|t| sizes.contains_key(*t)) {
                locals.insert(p.name.clone(), tn.to_string());
                if matches!(p.ty, Type::Ptr(_)) {
                    note_elem_struct(&p.name, tn);
                }
            }
        }
        let values = value_struct_names(f, struct_globals.iter().filter(|g| !g.array).map(|g| &g.name), &sizes);
        VALUE_STRUCTS.with(|v| *v.borrow_mut() = values);
        desugar_block(&mut f.body, &fields, &sizes, &mut locals, &methods);
        VALUE_STRUCTS.with(|v| v.borrow_mut().clear());
    }
}

/// Lowers struct-field access inside the contract propositions (`requires`/`ensures`), run
/// AFTER the prover, so the prover sees the source-level `s.len` (readable diagnostics and a
/// name it reasons about), while codegen still receives the lowered slot read for the runtime
/// guard. Without this a contract reading a field reaches codegen as a raw `Field` and fails to
/// compile its guard.
pub fn desugar_contracts(funcs: &mut [Function], structs: &[StructDef]) {
    let (fields, sizes) = layout_structs(structs);
    let methods: MethodSet = funcs.iter().map(|f| (f.name.clone(), f.ret.clone())).collect();
    for f in funcs.iter_mut() {
        let mut locals: HashMap<String, String> = HashMap::new();
        ELEM_STRUCTS.with(|m| m.borrow_mut().clear());
        for p in &f.params {
            if let Some(tn) = base_struct(&p.ty).filter(|t| sizes.contains_key(*t)) {
                locals.insert(p.name.clone(), tn.to_string());
                if matches!(p.ty, Type::Ptr(_)) {
                    note_elem_struct(&p.name, tn);
                }
            }
        }
        // A struct-typed named return is in scope in `ensures` (`ensures { r.x >= 0 }`).
        if let (Some(rn), Some(rt)) = (&f.ret_name, &f.ret)
            && let Some(tn) = base_struct(rt).filter(|t| sizes.contains_key(*t))
        {
            locals.insert(rn.clone(), tn.to_string());
        }
        for e in f.requires.iter_mut().chain(f.ensures.iter_mut()) {
            desugar_expr(e, &fields, &sizes, &mut locals, &methods);
        }
    }
}

/// Annotates each `let r = f(..)` whose callee `f` returns a struct/enum with that
/// return type (`let r: Ret = f(..)`), recursing into nested loop and `if` blocks. Idempotent
/// and only touches un-annotated lets bound directly to a call of a struct-returning fn.
fn annotate_struct_returns_block(b: &mut Block, fn_ret_ty: &HashMap<String, Type>) {
    for s in &mut b.stmts {
        match s {
            Stmt::Let {
                ty: ty @ None,
                value: Expr::Call(callee, _),
                array_len: None,
                ..
            } => {
                if let Expr::Var(fname) = callee.as_ref()
                    && let Some(t) = fn_ret_ty.get(fname)
                {
                    *ty = Some(t.clone());
                }
            }
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
                annotate_struct_returns_block(body, fn_ret_ty)
            }
            // An `if` statement's branches are blocks of their own: a let inside one is annotated
            // the same way (the branch's lets are where a node is usually built).
            Stmt::Expr(e) => annotate_struct_returns_expr(e, fn_ret_ty),
            // An `if` used as a value (`let r = if c { let t = f() .. } else { .. }`) holds the
            // same blocks, so a let inside its branches is annotated too.
            Stmt::Let { value: e @ Expr::If { .. }, .. }
            | Stmt::Assign { value: e @ Expr::If { .. }, .. }
            | Stmt::Return(Some(e @ Expr::If { .. })) => annotate_struct_returns_expr(e, fn_ret_ty),
            _ => {}
        }
    }
    if let Some(tail) = &mut b.tail {
        annotate_struct_returns_expr(tail, fn_ret_ty);
    }
}

/// A function returning a struct by value gets its words from `%rax` (the struct's base address)
/// and `%rdx` (its second word). A call that is its result, `return f(..)` or a tail `f(..)`, leaves
/// the words in the registers and not at an address, so the return would read the wrong word
/// one. Such a call is bound to a typed `let` first, and the variable is returned: that is the
/// form a struct local already takes, which the return path reads correctly.
fn bind_struct_call_returns(b: &mut Block, ret: &str, fn_ret_struct: &HashMap<String, String>, n: &mut usize) {
    let is_struct_call = |e: &Expr| {
        matches!(e, Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(f) if fn_ret_struct.get(f).is_some_and(|t| t == ret)))
    };
    let bind = |e: &mut Expr, stmts: &mut Vec<Stmt>, n: &mut usize| {
        let name = format!("__ret_struct{}", *n);
        *n += 1;
        let call = std::mem::replace(e, Expr::Var(name.clone()));
        stmts.push(Stmt::Let {
            mutable: false,
            name,
            ty: Some(Type::Named(ret.to_string())),
            value: call,
            array_len: None,
            refinement: Vec::new(),
        });
    };
    let old_lines = std::mem::take(&mut b.stmt_lines);
    // The line a tail keeps after the statements' (ast::Block) survives the rebuild.
    let parked: Vec<u32> = old_lines.get(b.stmts.len()..).map(<[u32]>::to_vec).unwrap_or_default();
    let mut out = Vec::with_capacity(b.stmts.len());
    let mut lines = Vec::with_capacity(b.stmts.len());
    for (i, mut s) in std::mem::take(&mut b.stmts).into_iter().enumerate() {
        let line = old_lines.get(i).copied().unwrap_or(0);
        let before = out.len();
        match &mut s {
            Stmt::Return(Some(e)) if is_struct_call(e) => bind(e, &mut out, n),
            Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
                bind_struct_call_returns(body, ret, fn_ret_struct, n)
            }
            Stmt::Expr(Expr::If { then_branch, else_branch, .. }) => {
                bind_struct_call_returns(then_branch.as_mut(), ret, fn_ret_struct, n);
                if let Some(eb) = else_branch {
                    bind_struct_call_returns(eb.as_mut(), ret, fn_ret_struct, n);
                }
            }
            _ => {}
        }
        // Each inserted `let` takes the line of the statement it binds for.
        lines.extend(std::iter::repeat_n(line, out.len() - before));
        out.push(s);
        lines.push(line);
    }
    b.stmts = out;
    lines.extend(parked);
    b.stmt_lines = lines;
    let mut stmts = Vec::new();
    if let Some(t) = b.tail.as_deref_mut() {
        if is_struct_call(t) {
            bind(t, &mut stmts, n);
        } else if let Expr::If { then_branch, else_branch, .. } = t {
            bind_struct_call_returns(then_branch.as_mut(), ret, fn_ret_struct, n);
            if let Some(eb) = else_branch {
                bind_struct_call_returns(eb.as_mut(), ret, fn_ret_struct, n);
            }
        }
    }
    for st in stmts {
        b.push_stmt(st, 0);
    }
}

/// The word count of each struct, as the desugar lays it out: the sizes a by-value return is judged by.
pub fn struct_words(structs: &[StructDef]) -> HashMap<String, i64> {
    layout_structs(structs).1
}

/// The hidden first parameter of a function that returns a struct of three or more words. It is
/// the address of the caller's temporary, where the callee writes its result. This is the System
/// V convention for a large aggregate: the buffer comes in `%rdi`, and its address goes back in
/// `%rax`.
pub const SRET_PARAM: &str = "__sret_buf";

/// Rewrites the struct-returning calls the registers cannot carry. Every such call that is not
/// already the initializer of a `let` is hoisted into a fresh typed `let __sretN: T = f(..)`
/// placed before its statement, so each call has a named destination. A struct of three or more
/// words is written into that destination: the call receives the temporary's address as its first
/// argument, and each function with such a return takes it as [`SRET_PARAM`].
fn sret_rewrite(funcs: &mut [Function], sizes: &SizeMap) {
    // A slice is a built-in two-word struct too, but a call that returns one is not a struct the
    // caller builds up: its word 0 is the address a cast or an index reads. Hoisting it would hand
    // `heap_alloc(n) as *Vec` the temporary's address instead of the heap's.
    let by_value: HashMap<String, String> = funcs
        .iter()
        .filter_map(|f| match &f.ret {
            Some(Type::Named(tn)) if sizes.contains_key(tn.as_str()) && !is_slice_struct(tn) => {
                Some((f.name.clone(), tn.clone()))
            }
            _ => None,
        })
        .collect();
    if by_value.is_empty() {
        return;
    }
    let wide: HashSet<String> = by_value
        .iter()
        .filter(|(_, tn)| sizes[tn.as_str()] >= 3)
        .map(|(f, _)| f.clone())
        .collect();
    for f in funcs.iter_mut() {
        let mut rw = SretRewrite {
            by_value: &by_value,
            wide: &wide,
            n: 0,
        };
        rw.block(&mut f.body);
        if wide.contains(&f.name) {
            f.params.insert(
                0,
                Param {
                    name: SRET_PARAM.to_string(),
                    ty: Type::Named("i64".to_string()),
                },
            );
        }
    }
}

/// The state of [`sret_rewrite`] for one function: `by_value` names each function that returns a
/// struct by value and the struct, `wide` the ones that take a buffer, and `n` numbers the
/// temporaries.
struct SretRewrite<'a> {
    by_value: &'a HashMap<String, String>,
    wide: &'a HashSet<String>,
    n: usize,
}

impl SretRewrite<'_> {
    /// The struct a call returns by value, when the callee is one of those functions.
    fn returns(&self, callee: &Expr) -> Option<String> {
        match callee {
            Expr::Var(f) => self.by_value.get(f).cloned(),
            _ => None,
        }
    }

    /// Passes `buf` as the buffer of a call to a wide function; a narrow call is left as it is.
    fn with_buffer(&self, call: &mut Expr, buf: &str) {
        if let Expr::Call(callee, args) = call
            && matches!(callee.as_ref(), Expr::Var(f) if self.wide.contains(f))
        {
            args.insert(0, Arg { name: None, value: Expr::Var(buf.to_string()) });
        }
    }

    fn block(&mut self, b: &mut Block) {
        let stmts = std::mem::take(&mut b.stmts);
        let lines = std::mem::take(&mut b.stmt_lines);
        // The line a tail keeps after the statements' (ast::Block) survives the rebuild.
        let parked: Vec<u32> = lines.get(stmts.len()..).map(<[u32]>::to_vec).unwrap_or_default();
        let mut out = Vec::with_capacity(stmts.len());
        let mut out_lines = Vec::with_capacity(stmts.len());
        for (i, mut s) in stmts.into_iter().enumerate() {
            let line = lines.get(i).copied().unwrap_or(0);
            let mut pre = Vec::new();
            self.stmt(&mut s, &mut pre);
            out_lines.extend(std::iter::repeat_n(line, pre.len()));
            out.extend(pre);
            out.push(s);
            out_lines.push(line);
        }
        b.stmts = out;
        out_lines.extend(parked);
        b.stmt_lines = out_lines;
        let mut pre = Vec::new();
        if let Some(t) = b.tail.as_deref_mut() {
            self.expr(t, &mut pre);
        }
        for st in pre {
            b.push_stmt(st, 0);
        }
    }

    fn stmt(&mut self, s: &mut Stmt, pre: &mut Vec<Stmt>) {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let direct = match value {
                    Expr::Call(callee, _) => self.returns(callee),
                    _ => None,
                };
                match direct {
                    // The call is already a let's initializer: it writes into that let.
                    Some(tn) => {
                        if let Expr::Call(_, args) = value {
                            for a in args.iter_mut() {
                                self.expr(&mut a.value, pre);
                            }
                        }
                        if ty.is_none() {
                            *ty = Some(Type::Named(tn));
                        }
                        self.with_buffer(value, name.as_str());
                    }
                    None => self.expr(value, pre),
                }
            }
            Stmt::Assign { target, value } => {
                self.expr(target, pre);
                self.expr(value, pre);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e, pre),
            Stmt::Par(es) => {
                for e in es {
                    self.expr(e, pre);
                }
            }
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                for e in peers {
                    self.expr(e, pre);
                }
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes {
                    self.expr(e, pre);
                }
                self.expr(yield_expr, pre);
            }
            Stmt::For { body, .. } => self.block(body),
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    /// Hoists each struct-returning call in `e` (inner calls first, so an argument's value exists
    /// before the call that takes it) into `pre`, and rewrites the blocks an expression holds.
    /// The right operand of `&&`/`||` is conditional, so its calls stay where they are.
    fn expr(&mut self, e: &mut Expr, pre: &mut Vec<Stmt>) {
        match e {
            Expr::Call(callee, args) => {
                for a in args.iter_mut() {
                    self.expr(&mut a.value, pre);
                }
                if let Some(tn) = self.returns(callee) {
                    let name = format!("__sret{}", self.n);
                    self.n += 1;
                    let mut call = std::mem::replace(e, Expr::Var(name.clone()));
                    self.with_buffer(&mut call, &name);
                    pre.push(Stmt::Let {
                        mutable: false,
                        name,
                        ty: Some(Type::Named(tn)),
                        value: call,
                        array_len: None,
                        refinement: Vec::new(),
                    });
                }
            }
            Expr::Binary(op, a, b) => {
                self.expr(a, pre);
                if !matches!(op, BinOp::And | BinOp::Or) {
                    self.expr(b, pre);
                }
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond, pre);
                self.block(then_branch);
                if let Some(eb) = else_branch {
                    self.block(eb);
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, pre);
                for arm in arms {
                    self.block(&mut arm.body);
                }
            }
            Expr::Fork { body, .. } => self.block(body),
            Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => self.expr(b, pre),
            Expr::Index(a, b) => {
                self.expr(a, pre);
                self.expr(b, pre);
            }
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b, pre);
                for x in lo.iter_mut().chain(hi.iter_mut()) {
                    self.expr(x.as_mut(), pre);
                }
            }
            Expr::List(xs) => {
                for x in xs {
                    self.expr(x, pre);
                }
            }
            Expr::StructLit(_, fields) => {
                for (_, v) in fields {
                    self.expr(v.as_mut(), pre);
                }
            }
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
}

/// Recurses into `if` branch blocks within an expression tail (where a `let`-annotation
/// site can hide), applying [`annotate_struct_returns_block`] to each branch.
fn annotate_struct_returns_expr(e: &mut Expr, fn_ret_ty: &HashMap<String, Type>) {
    if let Expr::If {
        then_branch,
        else_branch,
        ..
    } = e
    {
        annotate_struct_returns_block(then_branch, fn_ret_ty);
        if let Some(eb) = else_branch {
            annotate_struct_returns_block(eb, fn_ret_ty);
        }
    }
}

fn desugar_block(
    b: &mut Block,
    fields: &FieldMap,
    sizes: &SizeMap,
    locals: &mut HashMap<String, String>,
    methods: &MethodSet,
) {
    let mut out: Vec<Stmt> = Vec::with_capacity(b.stmts.len());
    for mut stmt in std::mem::take(&mut b.stmts) {
        // `let p = Name { .. }`: allocate the array, then one assignment per field.
        let is_lit = matches!(
            &stmt,
            Stmt::Let { value: Expr::StructLit(sname, _), .. } if sizes.contains_key(sname)
        );
        if is_lit {
            let (pname, sname, lit) = match &mut stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    array_len,
                    ..
                } => {
                    let Expr::StructLit(sname, lit) = value else {
                        unreachable!()
                    };
                    *array_len = Some(sizes[sname]);
                    // A slice literal keeps its slice type, so the prover knows the local is a
                    // slice and reads its length word; the annotated `let v: T[] = ..` form has
                    // the same type already.
                    if is_slice_struct(sname) {
                        *ty = Some(Type::Named(sname.clone()));
                    }
                    let taken = (name.clone(), sname.clone(), std::mem::take(lit));
                    *value = Expr::Int(0);
                    taken
                }
                _ => unreachable!(),
            };
            locals.insert(pname.clone(), sname.clone());
            out.push(stmt);
            for (fname, fval) in regroup_literal(&sname, lit, fields) {
                let info = fields[&sname][&fname].clone();
                let mut v = *fval;
                if info.is_inline {
                    let inner = info.of.clone().expect("an inline field names its struct");
                    out.extend(inline_stores(&Expr::Var(pname.clone()), info.off, &inner, v, fields, sizes, locals, methods));
                    continue;
                }
                desugar_expr(&mut v, fields, sizes, locals, methods);
                if info.is_slice {
                    out.extend(slice_field_stores(Expr::Var(pname.clone()), info.off, v));
                    continue;
                }
                let target = if info.is_f64 {
                    peekf64_call(field_addr(Expr::Var(pname.clone()), info.off))
                } else {
                    Expr::Index(Box::new(Expr::Var(pname.clone())), Box::new(Expr::Int(info.off)))
                };
                out.push(lower_f64_field_store(target, v));
            }
        } else if let Stmt::Assign { target: Expr::Var(dst), value } = &mut stmt
            && VALUE_STRUCTS.with(|v| v.borrow().contains(dst.as_str()))
            && let Some(sname) = locals.get(dst.as_str()).cloned()
            && matches!(value, Expr::Var(_) | Expr::Field(..))
            && struct_of(value, locals, fields).as_deref() == Some(sname.as_str())
        {
            // `p = q` on a struct value copies q's words into p's own, as `let p: S = q` does:
            // later writes to q leave p alone, and a global keeps its storage.
            let dst = Expr::Var(dst.clone());
            let v = std::mem::replace(value, Expr::Int(0));
            out.extend(inline_stores(&dst, 0, &sname, v, fields, sizes, locals, methods));
        } else if let Stmt::Assign { target, value } = &mut stmt
            && let Some((base, off, sname)) = inline_field_of(target, locals, fields)
        {
            // `l.b = p` copies the words of `p` (or of a literal) into the struct stored inline.
            let mut base = base;
            desugar_expr(&mut base, fields, sizes, locals, methods);
            let v = std::mem::replace(value, Expr::Int(0));
            out.extend(inline_stores(&base, off, &sname, v, fields, sizes, locals, methods));
        } else if let Stmt::Let { name, ty, value, array_len, .. } = &mut stmt
            && !(matches!(value, Expr::Index(..)) && matches!(ty, Some(Type::Ptr(_))))
            && let Some((base, off, sname)) = inline_field_of(value, locals, fields)
        {
            // `let t = l.b` copies the inline struct into a local of its own, and `let t = a[i]`
            // the element; `let e: *S = a[i]` points at the element instead (below).
            locals.insert(name.clone(), sname.clone());
            *ty = Some(Type::Named(sname.clone()));
            *array_len = Some(sizes[&sname]);
            let mut base = base;
            desugar_expr(&mut base, fields, sizes, locals, methods);
            let pname = name.clone();
            *value = Expr::Int(0);
            out.push(stmt);
            out.extend(inline_stores(&Expr::Var(pname), 0, &sname, field_addr(base, off), fields, sizes, locals, methods));
        } else if let Stmt::Assign { target, value } = &mut stmt
            && let Some((base, off, sname)) = slice_field_of(target, locals, fields)
        {
            // `w.s = v` writes the two words of the slice field `s` of `w`.
            let mut base = base;
            desugar_expr(&mut base, fields, sizes, locals, methods);
            let mut v = std::mem::replace(value, Expr::Int(0));
            let v = if matches!(v, Expr::Call(..)) {
                // A call hands back its two slice words in registers, which the field copy cannot
                // read, so the call is bound to a typed slice local first: the form `let s: T[] = f()`
                // takes. The local is desugared as a `let`, which lowers the call.
                let name = format!("__slice_store{}", SLICE_STORE_TEMPS.fetch_add(1, Ordering::Relaxed));
                let mut tmp = Stmt::Let {
                    mutable: false,
                    name: name.clone(),
                    ty: Some(Type::Named(sname)),
                    value: v,
                    array_len: None,
                    refinement: Vec::new(),
                };
                desugar_stmt(&mut tmp, fields, sizes, locals, methods);
                out.push(tmp);
                Expr::Var(name)
            } else {
                desugar_expr(&mut v, fields, sizes, locals, methods);
                v
            };
            out.extend(slice_field_stores(base, off, v));
        } else if let Some((pname, sname, src)) = struct_value_copy(&stmt, locals, sizes, fields) {
            // `let q: S = p` copies a struct value: q gets its own words, then each field of p is
            // stored into q, so later writes to p leave q alone.
            locals.insert(pname.clone(), sname.clone());
            if let Stmt::Let { array_len, value, .. } = &mut stmt {
                *array_len = Some(sizes[&sname]);
                *value = Expr::Int(0);
            }
            out.push(stmt);
            let mut names: Vec<String> = fields[&sname].keys().cloned().collect();
            names.sort();
            for fname in names {
                let mut copy = Stmt::Assign {
                    target: Expr::Field(Box::new(Expr::Var(pname.clone())), fname.clone()),
                    value: Expr::Field(Box::new(Expr::Var(src.clone())), fname),
                };
                desugar_stmt(&mut copy, fields, sizes, locals, methods);
                if let Stmt::Assign { target, value } = copy {
                    out.push(lower_f64_field_store(target, value));
                } else {
                    out.push(copy);
                }
            }
        } else if let Stmt::Let { name, ty, value, array_len, .. } = &mut stmt
            && let Some((base, off, sname)) = slice_field_of(value, locals, fields)
        {
            // `let t = w.s` copies the two words of the field into a slice local of its own.
            locals.insert(name.clone(), sname.clone());
            *ty = Some(Type::Named(sname));
            *array_len = Some(2);
            let mut base = base;
            desugar_expr(&mut base, fields, sizes, locals, methods);
            let pname = name.clone();
            *value = Expr::Int(0);
            out.push(stmt);
            out.extend(slice_field_stores(Expr::Var(pname), 0, field_addr(base, off)));
        } else {
            desugar_stmt(&mut stmt, fields, sizes, locals, methods);
            if let Stmt::Assign { target, value } = stmt {
                out.push(lower_f64_field_store(target, value));
            } else {
                out.push(stmt);
            }
        }
    }
    b.stmts = out;
    if let Some(t) = &mut b.tail {
        desugar_expr(t, fields, sizes, locals, methods);
    }
}

fn desugar_stmt(
    s: &mut Stmt,
    fields: &FieldMap,
    sizes: &SizeMap,
    locals: &mut HashMap<String, String>,
    methods: &MethodSet,
) {
    match s {
        Stmt::Let {
            name,
            ty,
            array_len,
            value,
            ..
        } => {
            // `let p = addr as *StructName` is the same local as `let p: *StructName = ..`: a
            // pointer cast names the struct the pointer points at, so its fields resolve.
            if ty.is_none()
                && array_len.is_none()
                && let Expr::Cast(_, t) = &*value
                && matches!(t, Type::Ptr(_))
            {
                *ty = Some(t.clone());
            }
            // `let e = node.first` with `first: *Node` is the same local as `let e: *Node = ..`: the
            // field names the struct it points at, so `e.next` resolves (json.snd walks a list so).
            if ty.is_none()
                && array_len.is_none()
                && let Expr::Field(base, f) = &*value
                && let Expr::Var(bv) = base.as_ref()
                && let Some(sn) = locals.get(bv.as_str())
                && let Some(of) = fields.get(sn).and_then(|m| m.get(f.as_str())).and_then(|i| i.of.clone())
            {
                *ty = Some(Type::Ptr(Box::new(Type::Named(of))));
            }
            // `let r = p.m(..)` where the method returns `*S`: `r` points at an `S`, as a `let` of a
            // free function's call is typed before lowering (`annotate_struct_returns_block`). The
            // method is only known here, once `p`'s struct is. This is also how `p.m().f = v`
            // resolves: the call is bound to a temp first (`hoist_in_expr`).
            if ty.is_none()
                && array_len.is_none()
                && let Some(ret @ Type::Ptr(_)) = method_call_return(value, locals, methods, fields)
                && base_struct(&ret).is_some_and(|tn| sizes.contains_key(tn))
            {
                *ty = Some(ret);
            }
            // `let a: S[n]` reserves n elements of S's words each, zeroed, in the frame, and
            // `a[i]` is element `i`. The length is a literal by now (`check_stack_views`).
            if array_len.is_none()
                && let Some(Type::View(elem, Some(len))) = ty.as_ref()
                && let Type::Named(sname) = elem.as_ref()
                && let Some(&words) = sizes.get(sname.as_str())
                && let Ok(n) = len.parse::<i64>()
            {
                note_elem_struct(name, sname);
                *array_len = Some(n * words);
                *ty = None;
            }
            // `let e: *S = ..`: `e[i]` is element `i` of the structs `e` points at.
            if let Some(Type::Ptr(inner)) = ty.as_ref()
                && let Type::Named(sname) = inner.as_ref()
                && sizes.contains_key(sname.as_str())
            {
                note_elem_struct(name, sname);
            }
            // `let p: StructName` or `let p: *StructName` (no explicit array)
            // allocates one word per field; the pointer form is stored the same.
            let struct_ty = match (&array_len, ty.as_ref().and_then(|t| base_struct(t))) {
                (None, Some(tn)) => sizes.get(tn).map(|n| (tn.to_string(), *n)),
                _ => None,
            };
            if let Some((tn, n)) = struct_ty {
                locals.insert(name.clone(), tn);
                // A pointer holds an address: it names its struct but reserves no words of its own.
                if !matches!(ty, Some(Type::Ptr(_))) {
                    *array_len = Some(n);
                }
            }
            desugar_expr(value, fields, sizes, locals, methods);
        }
        Stmt::Assign { target, value } => {
            // `s[i] = v` on a narrow-element slice is a store at the element's width.
            let narrow = match &*target {
                Expr::Index(b, _) => struct_of(b.as_ref(), locals, fields)
                    .and_then(|s| slice_elem_of(&s))
                    .filter(|elem| *elem != "i64")
                    .map(|elem| ((**b).clone(), elem)),
                _ => None,
            };
            if let Some((base, elem)) = narrow {
                let Expr::Index(_, idx) = std::mem::replace(target, Expr::Int(0)) else {
                    unreachable!("the target was matched as an index above")
                };
                let mut idx = *idx;
                normalize_negative_index(&base, &mut idx);
                let mut v = std::mem::replace(value, Expr::Int(0));
                desugar_expr(&mut v, fields, sizes, locals, methods);
                let mut addr = slice_elem_addr(base, elem, idx);
                desugar_expr(&mut addr, fields, sizes, locals, methods);
                *s = slice_write(elem, addr, v);
                return;
            }
            desugar_expr(target, fields, sizes, locals, methods);
            desugar_expr(value, fields, sizes, locals, methods);
        }
        Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => {
            desugar_expr(e, fields, sizes, locals, methods)
        }
        Stmt::Par(peers) => {
            for p in peers {
                desugar_expr(p, fields, sizes, locals, methods);
            }
        }
        Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            for p in peers {
                desugar_expr(p, fields, sizes, locals, methods);
            }
        }
        Stmt::GraphLet {
            nodes, yield_expr, ..
        } => {
            for (_, e) in nodes {
                desugar_expr(e, fields, sizes, locals, methods);
            }
            desugar_expr(yield_expr, fields, sizes, locals, methods);
        }
        Stmt::For { cond, body, .. } => {
            if let Some(c) = cond {
                desugar_expr(c, fields, sizes, locals, methods);
            }
            desugar_block(body, fields, sizes, locals, methods);
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
            desugar_block(body, fields, sizes, locals, methods);
        }
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
        Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

fn desugar_expr(
    e: &mut Expr,
    fields: &FieldMap,
    sizes: &SizeMap,
    locals: &mut HashMap<String, String>,
    methods: &MethodSet,
) {
    match e {
        Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
        // `local.field` where `local` is a known struct becomes `local[index]`.
        Expr::Field(base, field) => {
            // A field an ancestor declares is reached through the parent fields (`d.id` is
            // `d.Circle.Shape.id`).
            if let Some(o) = struct_of(base, locals, fields)
                && let Some(path) = parent_path(&o, field, fields)
            {
                for step in path {
                    let b = std::mem::replace(base.as_mut(), Expr::Int(0));
                    **base = Expr::Field(Box::new(b), step);
                }
            }
            // The owner is found BEFORE the base is lowered (`q.p.x` needs `q.p`'s struct).
            let owner = struct_of(base, locals, fields);
            desugar_expr(base, fields, sizes, locals, methods);
            let info = owner.and_then(|o| fields.get(&o)).and_then(|fm| fm.get(field)).cloned();
            if let Some(info) = info {
                let b = std::mem::replace(base.as_mut(), Expr::Int(0));
                *e = if info.is_slice || info.is_inline {
                    // A slice field, or a struct stored inline, is its region's address: its words
                    // are read through it.
                    field_addr(b, info.off)
                } else if info.is_f64 {
                    peekf64_call(field_addr(b, info.off))
                } else {
                    Expr::Index(Box::new(b), Box::new(Expr::Int(info.off)))
                };
            }
        }
        Expr::Binary(_, l, r) => {
            desugar_expr(l, fields, sizes, locals, methods);
            desugar_expr(r, fields, sizes, locals, methods);
        }
        Expr::Index(b, i) => {
            // Element `i` of an array of structs is the address of its words, as a struct local
            // is: `a[i].x` reads a word of it, `f(a[i])` passes it, `let e: *S = a[i]` points at it.
            if let Some((sname, data, slice)) = elem_struct_of(b.as_ref(), locals, fields) {
                let mut idx = std::mem::replace(&mut **i, Expr::Int(0));
                if slice {
                    normalize_negative_index(b.as_ref(), &mut idx);
                }
                let mut addr = elem_addr(data, idx, &sname, sizes);
                desugar_expr(&mut addr, fields, sizes, locals, methods);
                *e = addr;
                return;
            }
            // Slice indexing: `s[i]` on a `Slice`-typed value reads element i through its
            // `.ptr` field (one word per element), unlike a bare array where the name IS the
            // base address. Rewriting the base to `s.ptr` reuses the array-index codegen.
            let slice = struct_of(b.as_ref(), locals, fields).and_then(|s| slice_elem_of(&s));
            if let Some(elem) = slice {
                let base = (**b).clone();
                // A constant NEGATIVE index counts from the end: `s[-k]` becomes `s[s.len - k]`.
                // Only constant negatives are normalized; a variable index pays no runtime branch.
                normalize_negative_index(&base, i);
                if elem != "i64" {
                    // A narrower element is read at its own width: `peekN(s.ptr + i * sizeof(T))`.
                    let idx = std::mem::replace(&mut **i, Expr::Int(0));
                    let mut read = slice_read(elem, slice_elem_addr(base, elem, idx));
                    desugar_expr(&mut read, fields, sizes, locals, methods);
                    *e = read;
                    return;
                }
                // A word element: `s[i]` reads word `i` of the slice's `.ptr` (`i * 8` by codegen).
                let base = std::mem::replace(&mut **b, Expr::Int(0));
                **b = Expr::Field(Box::new(base), "ptr".to_string());
            }
            desugar_expr(b, fields, sizes, locals, methods);
            desugar_expr(i, fields, sizes, locals, methods);
        }
        Expr::Call(c, args) => {
            // Method call: `p.m(a..)` where `p` is a struct-typed local/param and a
            // free function `Type_m` exists -> `Type_m(p, a..)`. The receiver is
            // passed first, by reference (its base address), like any struct arg.
            let rewrite = if let Expr::Field(base, method) = c.as_ref() {
                if let Expr::Var(name) = base.as_ref() {
                    locals.get(name).and_then(|sname| {
                        // The nearest definition up the chain of parents wins (RFC-0031); the
                        // receiver is the parent's part of the value, which is its address.
                        find_method(sname, method, methods, fields).map(|(mangled, path)| {
                            let mut recv = (**base).clone();
                            for step in path {
                                recv = Expr::Field(Box::new(recv), step);
                            }
                            (mangled, recv)
                        })
                    })
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((mangled, recv)) = rewrite {
                **c = Expr::Var(mangled);
                let rest = std::mem::take(args);
                args.push(Arg {
                    name: None,
                    value: recv,
                });
                args.extend(rest);
            }
            // A child passed where a parent is expected: the callee gets the address of the parent's
            // part, which for any parent but the first is not the address of the whole value.
            if let Expr::Var(fname) = c.as_ref() {
                let wanted = PARAM_STRUCTS.with(|m| m.borrow().get(fname).cloned());
                if let Some(wanted) = wanted {
                    for (a, want) in args.iter_mut().zip(wanted) {
                        let (Some(want), Expr::Var(v)) = (want, &a.value) else { continue };
                        let Some(have) = locals.get(v) else { continue };
                        if let Some(path) = ancestor_path(have, &want, fields) {
                            for step in path {
                                a.value = Expr::Field(Box::new(std::mem::replace(&mut a.value, Expr::Int(0))), step);
                            }
                        }
                    }
                }
            }
            desugar_expr(c, fields, sizes, locals, methods);
            for a in args.iter_mut() {
                desugar_expr(&mut a.value, fields, sizes, locals, methods);
            }
        }
        Expr::Unary(_, x) => desugar_expr(x, fields, sizes, locals, methods),
        Expr::List(items) => {
            for it in items.iter_mut() {
                desugar_expr(it, fields, sizes, locals, methods);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            desugar_expr(cond, fields, sizes, locals, methods);
            desugar_block(then_branch, fields, sizes, locals, methods);
            if let Some(eb) = else_branch {
                desugar_block(eb, fields, sizes, locals, methods);
            }
        }
        Expr::Match { scrutinee, arms } => {
            desugar_expr(scrutinee, fields, sizes, locals, methods);
            for arm in arms.iter_mut() {
                desugar_block(&mut arm.body, fields, sizes, locals, methods);
            }
        }
        // A struct literal outside a `let` initializer is not lowered here (codegen
        // rejects it); still desugar its field values for safety.
        Expr::StructLit(_, flit) => {
            for (_, v) in flit.iter_mut() {
                desugar_expr(v, fields, sizes, locals, methods);
            }
        }
        Expr::Cast(inner, _) => desugar_expr(inner, fields, sizes, locals, methods),
        // A `SliceRange` is lowered to a `Slice { .. }` literal by `lower_slice_ranges` (which
        // runs earlier), so it should not reach here; recurse defensively if it does.
        Expr::SliceRange(base, lo, hi) => {
            desugar_expr(base, fields, sizes, locals, methods);
            if let Some(l) = lo {
                desugar_expr(l, fields, sizes, locals, methods);
            }
            if let Some(h) = hi {
                desugar_expr(h, fields, sizes, locals, methods);
            }
        }
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
        Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

/// RFC-0028 section 7: the built-in `Pointer { addr: i64 }`, injected like `Slice` but before the
/// checks, so the pointer pass and every later pass see a struct of one word. Only a program that
/// names the type (a signature, a struct field, or the allocator that hands one back) gets it, so
/// every other program is left exactly as it was. A user definition of `Pointer` is left untouched.
pub fn inject_pointer_struct(funcs: &[Function], structs: &mut Vec<StructDef>) {
    let name = crate::ast::POINTER_TYPE;
    if structs.iter().any(|s| s.name == name) {
        return;
    }
    fn names(t: &Type, name: &str) -> bool {
        match t {
            Type::Named(n) => n == name,
            Type::Ptr(inner) | Type::View(inner, _) => names(inner, name),
        }
    }
    let used = funcs.iter().any(|f| {
        f.name == "heap_alloc_ret_addr"
            || f.params.iter().any(|p| names(&p.ty, name))
            || f.ret.as_ref().is_some_and(|t| names(t, name))
    }) || structs.iter().any(|s| s.fields.iter().any(|p| names(&p.ty, name)));
    if !used {
        return;
    }
    structs.push(StructDef {
        vis: crate::ast::Visibility::Pub,
        origin: crate::ast::Origin::default(),
        name: name.to_string(),
        fields: vec![Param {
            name: "addr".to_string(),
            ty: Type::Named("i64".to_string()),
        }],
    });
}

/// The built-in `Slice { ptr, len }` fat pointer, a data pointer plus a runtime length, the
/// length-carrying array (RFC-0012 §6). Injected before struct lowering so `s: Slice` params,
/// `s.ptr`/`s.len` field access, and slice indexing `s[i]` all resolve through the existing
/// struct machinery (a 2-word block passed by reference / returned in RAX:RDX). A user
/// definition of `Slice`, if present, is left untouched.
pub fn inject_builtin_structs(structs: &mut Vec<StructDef>) {
    if structs.iter().any(|s| s.name == SLICE_TYPE) {
        return;
    }
    ensure_slice_struct(structs, "i64");
}

/// The name of the built-in fat-pointer type. Indexing `s[i]` on a value of this type reads
/// through its `.ptr` field (element i is word i), unlike a bare array where the
/// name itself is the base address.
const SLICE_TYPE: &str = "Slice";

/// Lowers `a.len` on a fixed-size array `let a[N]` (or a module-level `let K[N] = ..`) to the
/// compile-time constant `N`. An array's length is statically known (arrays are fixed-size
/// frame/`.data` regions), so `.len` is pure front-end sugar, resolved here (before every check
/// and codegen) exactly like struct field access. This gives refactor-safe iteration
/// (`for i < a.len`) and lets the constant-bounds check fold `a[a.len - 1]`. A future
/// length-carrying slice type would make `.len` a runtime field; for these fixed arrays it is
/// the known constant. A struct with a field literally named `len` is unaffected: only names
/// known to be arrays are rewritten.
/// Replaces every `name.len` in the body (where `name` is a known fixed-size
/// array in the current scope) with a constant `i64` literal equal to the
/// array's length. Scopes: variables declared inside an `if`/`else` body don't
/// leak out, so `m.len` at outer scope resolves to the outer `m`, not the inner one.
pub fn lower_array_len(funcs: &mut [Function], globals: &[Global]) {
    let mut global_map: HashMap<String, i64> = HashMap::new();
    for g in globals {
        if let Some(n) = g.array_len {
            global_map.insert(g.name.clone(), n);
        }
    }
    for f in funcs {
        let mut sizes: Vec<HashMap<String, i64>> = vec![global_map.clone()];
        walk_sizes_block(&mut f.body, &mut sizes);
    }
}

fn walk_sizes_block(b: &mut Block, sizes: &mut Vec<HashMap<String, i64>>) {
    for s in &mut b.stmts {
        // Insert any array declaration into the current scope before processing
        // the value expression.
        insert_array_into_scope(s, sizes);
        // Process the value/init of any statement.
        walk_sizes_in_expr_for_stmt(s, sizes);
    }
    if let Some(t) = &mut b.tail {
        walk_sizes_in_expr(t, sizes);
    }
}

fn insert_array_into_scope(s: &mut Stmt, sizes: &mut [HashMap<String, i64>]) {
    if let Stmt::Let { name, array_len: Some(arr_n), .. } = s {
        sizes.last_mut().unwrap().insert(name.clone(), *arr_n);
    } else if let Stmt::Let { name, ty: Some(Type::View(_, Some(len_str))), .. } = s
        && len_str.parse::<i64>().is_ok()
    {
        sizes.last_mut().unwrap().insert(name.clone(), len_str.parse().unwrap());
    }
}

fn walk_sizes_in_expr_for_stmt(s: &mut Stmt, sizes: &mut Vec<HashMap<String, i64>>) {
    match s {
        Stmt::Let { value, .. } => walk_sizes_in_expr(value, sizes),
        Stmt::Return(Some(v)) | Stmt::Expr(v) => walk_sizes_in_expr(v, sizes),
        Stmt::Assign { target, value } => {
            walk_sizes_in_expr(target, sizes);
            walk_sizes_in_expr(value, sizes);
        }
        Stmt::For { cond, invariant, body, .. } => {
            if let Some(c) = cond {
                walk_sizes_in_expr(c, sizes);
            }
            for inv in invariant.iter_mut() {
                walk_sizes_in_expr(inv, sizes);
            }
            walk_sizes_block(body, sizes);
        }
        _ => {}
    }
}

fn walk_sizes_in_expr(e: &mut Expr, sizes: &mut Vec<HashMap<String, i64>>) {
    // Replace `name.len` if `name` is a known array in the current scope.
    if let Expr::Field(base, field) = e
        && field == "len"
        && let Expr::Var(name) = base.as_ref()
        && sizes.iter().rev().flat_map(|m| m.get(name)).copied().next().is_some()
    {
        let Expr::Var(name) = base.as_ref() else {
            return;
        };
        if let Some(n) = sizes.iter().rev().flat_map(|m| m.get(name)).copied().next() {
            *e = Expr::Int(n);
            return;
        }
    }
    match e {
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            walk_sizes_in_expr(cond, sizes);
            sizes.push(HashMap::new());
            walk_sizes_block(then_branch, sizes);
            sizes.pop();
            if let Some(eb) = else_branch {
                sizes.push(HashMap::new());
                walk_sizes_block(eb, sizes);
                sizes.pop();
            }
        }
        Expr::Match { scrutinee, arms } => {
            walk_sizes_in_expr(scrutinee, sizes);
            for a in arms.iter_mut() {
                sizes.push(HashMap::new());
                walk_sizes_block(&mut a.body, sizes);
                sizes.pop();
            }
        }
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            walk_sizes_in_expr(l, sizes);
            walk_sizes_in_expr(r, sizes);
        }
        Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => {
            walk_sizes_in_expr(x, sizes)
        }
        Expr::Call(c, args) => {
            walk_sizes_in_expr(c, sizes);
            for a in args.iter_mut() {
                walk_sizes_in_expr(&mut a.value, sizes);
            }
        }
        Expr::List(items) => items.iter_mut().for_each(|it| walk_sizes_in_expr(it, sizes)),
        Expr::StructLit(_, fields) => {
            fields.iter_mut().for_each(|(_, v)| walk_sizes_in_expr(v, sizes))
        }
        _ => {}
    }
}
/// The scalar element types a slice can carry. A slice of floats is not part of this step.
const SLICE_ELEMS: [&str; 8] = ["i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64"];

/// Bytes one element of the scalar type `elem` occupies, or None when `elem` is not a slice element.
pub fn scalar_bytes(elem: &str) -> Option<i64> {
    match elem {
        "i8" | "u8" => Some(1),
        "i16" | "u16" => Some(2),
        "i32" | "u32" => Some(4),
        "i64" | "u64" => Some(8),
        _ => None,
    }
}

/// The built-in struct a slice of `elem` is: `Slice` for i64 (`i64[]` and `Slice` are the same
/// concept, so the original name stays), `Slice_<elem>` for every other element type.
pub fn slice_struct_name(elem: &str) -> String {
    if elem == "i64" {
        SLICE_TYPE.to_string()
    } else {
        format!("{SLICE_TYPE}_{elem}")
    }
}

/// The SCALAR element type of the slice struct called `name`, or None when `name` is not a slice
/// struct or its elements are structs (see `slice_elem`).
pub fn slice_elem_of(name: &str) -> Option<&'static str> {
    SLICE_ELEMS.into_iter().find(|e| slice_struct_name(e) == name)
}

/// The element type of the slice struct called `name`, a scalar or a struct (`Point` for
/// `Slice_Point`), or None when `name` is not a slice struct.
pub fn slice_elem(name: &str) -> Option<String> {
    if let Some(e) = slice_elem_of(name) {
        return Some(e.to_string());
    }
    let elem = name.strip_prefix(SLICE_TYPE)?.strip_prefix('_')?;
    struct_elem_bytes(elem).map(|_| elem.to_string())
}

/// Whether `name` is one of the built-in slice structs (`Slice`, `Slice_u8`, `Slice_Point`, ...).
pub fn is_slice_struct(name: &str) -> bool {
    slice_elem(name).is_some()
}

thread_local! {
    /// The bytes one element of each struct of the program being lowered takes in an array of
    /// structs, `S[n]`, `S[]` or `*S` indexed: the struct's own size, one word per field (a slice
    /// field two, a struct held inline its own words). Element `i` starts `i * size` bytes after
    /// element 0, with no padding between elements.
    static STRUCT_ELEM_BYTES: std::cell::RefCell<HashMap<String, i64>> = std::cell::RefCell::new(HashMap::new());
    /// Each field name of the program's structs, and whether every struct that declares it
    /// declares it as a pointer to a struct (`f: *S`).
    static STRUCT_POINTER_FIELDS: std::cell::RefCell<HashMap<String, bool>> = std::cell::RefCell::new(HashMap::new());
}

/// Records the element size of every struct in `structs`, for the passes that lay out arrays of
/// them, and which field names are pointers to a struct. Called again whenever the set of structs
/// may have grown.
pub fn register_struct_elems(structs: &[StructDef]) {
    let (_, sizes) = layout_structs(structs);
    let mut pointer_fields: HashMap<String, bool> = HashMap::new();
    for s in structs {
        for f in &s.fields {
            let to_struct = matches!(&f.ty, Type::Ptr(inner)
                if matches!(inner.as_ref(), Type::Named(n) if sizes.contains_key(n.as_str())));
            *pointer_fields.entry(f.name.clone()).or_insert(true) &= to_struct;
        }
    }
    STRUCT_ELEM_BYTES.with(|m| {
        *m.borrow_mut() = sizes.into_iter().map(|(n, w)| (n, w * 8)).collect();
    });
    STRUCT_POINTER_FIELDS.with(|m| *m.borrow_mut() = pointer_fields);
}

/// Whether a field called `name` is a pointer to a struct in every struct that declares one: then
/// `q.name[i]` is element `i` of the structs it points at, which carry no length to check against.
pub fn is_struct_pointer_field(name: &str) -> bool {
    STRUCT_POINTER_FIELDS.with(|m| m.borrow().get(name).copied().unwrap_or(false))
}

/// Bytes one element of the struct `name` takes in an array of structs, when `name` is a struct.
pub fn struct_elem_bytes(name: &str) -> Option<i64> {
    STRUCT_ELEM_BYTES.with(|m| m.borrow().get(name).copied())
}

/// Bytes one element of `elem` takes in a view or slice: a scalar's width, or a struct's size.
pub fn elem_bytes(elem: &str) -> Option<i64> {
    scalar_bytes(elem).or_else(|| struct_elem_bytes(elem))
}

/// Registers the slice struct for elements of `elem` unless the program already declares it: two
/// words, `ptr` (a pointer to the first element) and `len` (the length, known at run time).
fn ensure_slice_struct(structs: &mut Vec<StructDef>, elem: &str) {
    let name = slice_struct_name(elem);
    if structs.iter().any(|s| s.name == name) {
        return;
    }
    structs.push(StructDef {
        vis: crate::ast::Visibility::Pub,
        origin: crate::ast::Origin::default(),
        name,
        fields: vec![
            Param {
                name: "ptr".to_string(),
                ty: Type::Ptr(Box::new(Type::Named(elem.to_string()))),
            },
            Param {
                name: "len".to_string(),
                ty: Type::Named("i64".to_string()),
            },
        ],
    });
}

/// The element name of a view type, when it is one of `SLICE_ELEMS` or a struct (an array of
/// structs, laid out by `struct_elem_bytes`).
fn scalar_elem(ty: &Type) -> Option<String> {
    match ty {
        Type::Named(n) if elem_bytes(n).is_some() => Some(n.clone()),
        // RFC-0028 (pointers in containers): a slice of pointers is a slice of words, each word
        // the address a `*S` holds. Every check that tells a pointer from an integer ran on the
        // source tree already; from here on the element is the word it is stored as.
        Type::Ptr(_) => Some("i64".to_string()),
        _ => None,
    }
}

/// `e * sizeof(elem)` as an expression, leaving a byte-sized element's index untouched.
fn scaled(e: Expr, bytes: i64) -> Expr {
    if bytes == 1 {
        e
    } else {
        Expr::Binary(BinOp::Mul, Box::new(e), Box::new(Expr::Int(bytes)))
    }
}

/// The value of a compile-time integer expression: a literal, a negated literal, or a sum or
/// difference of those. None when any part is only known at run time.
fn const_of(e: &Expr) -> Option<i64> {
    const_in(e, &HashMap::new())
}

/// The value of `e` when it is a literal, `+`/`-` of constants, or a name in `consts`.
fn const_in(e: &Expr, consts: &HashMap<String, i64>) -> Option<i64> {
    match e {
        Expr::Int(n) => Some(*n),
        Expr::Var(name) => consts.get(name).copied(),
        Expr::Unary(UnOp::Neg, x) => const_in(x, consts).map(|v| -v),
        Expr::Binary(BinOp::Add, l, r) => Some(const_in(l, consts)? + const_in(r, consts)?),
        Expr::Binary(BinOp::Sub, l, r) => Some(const_in(l, consts)? - const_in(r, consts)?),
        _ => None,
    }
}

/// What a name is known to be inside one function, for lowering slice ranges.
#[derive(Clone)]
enum Known {
    /// A fixed view `T[n]` (or a fixed array, which is a view of words): the address of its first
    /// element, and its length, a literal or the name of the parameter that carries it.
    View { elem: String, len: Expr },
    /// A slice struct: `ptr` and `len` fields.
    Slice { elem: String },
}

/// Where a slice range takes its elements from: the address of the first element, the number of
/// elements, and the element type.
struct RangeBase {
    ptr: Expr,
    len: Expr,
    elem: String,
}

/// Lowers every slice type and slice range (`s[lo:hi]`) in `funcs`, in one scoped walk.
///
/// `T[]` (a `Type::View` with no length) becomes the slice struct of `T`, so it carries a run-time
/// length. A range over a fixed view, a fixed array or a slice becomes a slice struct literal over
/// the SAME bytes: `ptr` is the base address plus `lo * sizeof(T)`, and `len` is `hi - lo`. Omitted
/// bounds default to `0` and the base length; negative bounds count from its end. A constant range
/// that falls outside a fixed view is a compile error, reported with its function and line.
pub fn lower_slice_ranges(
    funcs: &mut [Function],
    globals: &[Global],
    structs: &mut Vec<StructDef>,
) -> Result<(), String> {
    register_struct_elems(structs);
    // A slice-typed struct field is `T[]` too: it becomes its slice struct, registered here so the
    // field's two words can be laid out.
    for si in 0..structs.len() {
        for fi in 0..structs[si].fields.len() {
            if let Type::View(elem, None) = &structs[si].fields[fi].ty
                && let Some(e) = scalar_elem(elem)
            {
                ensure_slice_struct(structs, &e);
                structs[si].fields[fi].ty = Type::Named(slice_struct_name(&e));
            }
        }
    }
    let mut global_known: HashMap<String, Known> = HashMap::new();
    for g in globals {
        if let Some(n) = g.array_len {
            global_known.insert(
                g.name.clone(),
                Known::View { elem: "i64".to_string(), len: Expr::Int(n) },
            );
        } else if let Some(Type::View(elem, Some(l))) = &g.ty
            && let Some(e) = scalar_elem(elem)
        {
            global_known.insert(g.name.clone(), Known::View { elem: e, len: view_len(l) });
        }
    }
    // The slice struct each parameter takes, by function name, so a `ptr_from_int(addr, len)`
    // passed there can be built as that slice.
    let sigs: HashMap<String, Vec<Option<String>>> = funcs
        .iter()
        .map(|f| {
            let slots = f
                .params
                .iter()
                .map(|p| match &p.ty {
                    Type::View(elem, None) => scalar_elem(elem).map(|e| slice_struct_name(&e)),
                    Type::Named(n) if is_slice_struct(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            (f.name.clone(), slots)
        })
        .collect();
    let slice_rets: HashSet<String> = funcs
        .iter()
        .filter(|f| match &f.ret {
            Some(Type::View(_, None)) => true,
            Some(Type::Named(n)) => is_slice_struct(n),
            _ => false,
        })
        .map(|f| f.name.clone())
        .collect();
    // Which parameters are fixed views `T[n]`: they take the address of the elements, so a slice
    // passed to one must hand over its data word (see `view_arg`).
    let views: HashMap<String, Vec<bool>> = funcs
        .iter()
        .map(|f| {
            (
                f.name.clone(),
                f.params.iter().map(|p| matches!(&p.ty, Type::View(_, Some(_)))).collect(),
            )
        })
        .collect();
    // The element count each fixed view parameter needs, when it is a literal (`u8[4]`).
    let view_lens: HashMap<String, Vec<Option<i64>>> = funcs
        .iter()
        .map(|f| {
            (
                f.name.clone(),
                f.params
                    .iter()
                    .map(|p| match &p.ty {
                        Type::View(_, Some(l)) => l.parse::<i64>().ok(),
                        _ => None,
                    })
                    .collect(),
            )
        })
        .collect();
    let (layout, _) = layout_structs(structs.as_slice());
    let slice_ret_elem: HashMap<String, String> = funcs
        .iter()
        .filter_map(|f| match &f.ret {
            Some(Type::View(elem, None)) => scalar_elem(elem).map(|e| (f.name.clone(), e)),
            Some(Type::Named(n)) if is_slice_struct(n) => slice_elem(n).map(|e| (f.name.clone(), e)),
            _ => None,
        })
        .collect();
    let ret_struct: HashMap<String, String> = funcs
        .iter()
        .filter_map(|f| {
            let t = f.ret.as_ref()?;
            let tn = base_struct(t).filter(|n| layout.contains_key(*n))?;
            matches!(t, Type::Ptr(_)).then(|| (f.name.clone(), tn.to_string()))
        })
        .collect();
    let consts: HashMap<String, i64> = globals
        .iter()
        .filter(|g| !g.mutable && g.array_len.is_none())
        .filter_map(|g| const_of(&g.init).map(|v| (g.name.clone(), v)))
        .collect();
    let mut walk = SliceLowering {
        consts,
        structs,
        known: HashMap::new(),
        func: String::new(),
        ret: None,
        sigs,
        views,
        view_lens,
        slice_lens: HashMap::new(),
        layout,
        slice_ret_elem,
        ret_struct,
        structs_of: HashMap::new(),
        line: 0,
        error: None,
        assume: Vec::new(),
        params: Vec::new(),
        slice_rets,
        ret_view: false,
        temps: 0,
    };
    for f in funcs.iter_mut() {
        walk.func = f.name.clone();
        walk.known = global_known.clone();
        walk.slice_lens.clear();
        walk.assume = f.requires.clone();
        walk.params = f.params.clone();
        walk.structs_of = HashMap::new();
        for p in f.params.iter() {
            if let Some(tn) = base_struct(&p.ty).filter(|n| walk.layout.contains_key(*n)) {
                walk.structs_of.insert(p.name.clone(), tn.to_string());
            }
        }
        for p in f.params.iter_mut() {
            walk.bind(&p.name, Some(&mut p.ty), None, None);
        }
        if let Some(r) = f.ret.as_mut() {
            walk.lower_type(r);
        }
        walk.ret = match &f.ret {
            Some(Type::Named(n)) if is_slice_struct(n) => Some(n.clone()),
            _ => None,
        };
        // A fixed view result (`-> T[n]`) is the address of the elements, so a slice returned
        // there gives its data word.
        walk.ret_view = matches!(&f.ret, Some(Type::View(_, Some(_))));
        walk.block(&mut f.body);
        if walk.ret_view
            && let Some(tail) = f.body.tail.as_mut()
        {
            walk.view_arg(tail);
        }
        if let (Some(sname), Some(tail)) = (walk.ret.clone(), f.body.tail.as_mut()) {
            walk.bridge_to_slice(tail, &sname);
        }
    }
    match walk.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// The length of a fixed view: its literal, or the name of the parameter that carries it.
fn view_len(l: &str) -> Expr {
    match l.parse::<i64>() {
        Ok(n) => Expr::Int(n),
        Err(_) => Expr::Var(l.to_string()),
    }
}

struct SliceLowering<'a> {
    structs: &'a mut Vec<StructDef>,
    known: HashMap<String, Known>,
    func: String,
    /// The slice struct the current function returns, if it returns a slice.
    ret: Option<String>,
    /// Whether the current function returns a fixed view `T[n]`: the address of its elements.
    ret_view: bool,
    /// The slice struct each parameter of each function takes, by function name.
    sigs: HashMap<String, Vec<Option<String>>>,
    /// Which parameters of each function are fixed views `T[n]`, by function name.
    views: HashMap<String, Vec<bool>>,
    /// The literal element count of each fixed view parameter, by function name.
    view_lens: HashMap<String, Vec<Option<i64>>>,
    /// The constant length of each slice local bound from a range with constant ends.
    slice_lens: HashMap<String, i64>,
    /// The word layout of every struct: a slice field's offset, read through a parameter.
    layout: FieldMap,
    line: u32,
    error: Option<String>,
    /// What is known at the point being lowered: the current function's `requires`, and the
    /// condition of each `if` whose then-branch encloses it. A variable sub-slice end must be
    /// proven from these, or it is refused.
    assume: Vec<Expr>,
    /// The parameters of the current function, which the prover needs to read their types.
    params: Vec<Param>,
    /// The element type of each function's slice result, by function name.
    slice_ret_elem: HashMap<String, String>,
    /// The struct a function's pointer result points at, by function name.
    ret_struct: HashMap<String, String>,
    /// The module-level immutable scalars whose value is a constant (`let RB_N = 64`): a sub-slice
    /// end may name one, as it may name a literal.
    consts: HashMap<String, i64>,
    /// The struct each variable in scope points at or holds, when it is known: a struct pointer
    /// parameter, a typed or cast local, or a pointer field read through one of these.
    structs_of: HashMap<String, String>,
    /// The functions whose result is a slice, so `int_from_ptr(f(..))` knows its argument is one.
    slice_rets: HashSet<String>,
    /// Counts the temps made for slice-returning call arguments, so their names are unique.
    temps: usize,
}

impl SliceLowering<'_> {
    /// `ptr_from_int(addr, len)` where a slice of struct `sname` belongs is that slice's literal,
    /// `Slice_T { ptr: addr, len: len }`. Any other value is left as it is.
    /// An argument for a fixed view parameter `T[n]`, which takes the ADDRESS of the elements. A slice
    /// variable gives its data word (`.ptr`), and a slice field of a struct parameter gives the word
    /// that holds its data address. Passing the slice itself would hand over the address of its two
    /// words, and the callee would read those words as elements.
    fn view_arg(&self, value: &mut Expr) {
        match value {
            Expr::Var(n) if matches!(self.known.get(n.as_str()), Some(Known::Slice { .. })) => {
                let v = std::mem::replace(value, Expr::Int(0));
                *value = Expr::Field(Box::new(v), "ptr".to_string());
            }
            // A sub-slice (`p[8:12]`) is its data word too.
            Expr::StructLit(sn, _) if is_slice_struct(sn) => {
                let v = std::mem::replace(value, Expr::Int(0));
                *value = Expr::Field(Box::new(v), "ptr".to_string());
            }
            Expr::Field(base, f) => {
                let Some(sn) = self.struct_of_expr(base) else {
                    return;
                };
                let Some(info) = self.layout.get(&sn).and_then(|m| m.get(f.as_str())) else {
                    return;
                };
                if !info.is_slice {
                    return;
                }
                // The slice field's own data word: `base.f.ptr`, the same form as a slice variable's.
                let whole = std::mem::replace(value, Expr::Int(0));
                *value = Expr::Field(Box::new(whole), "ptr".to_string());
            }
            _ => {}
        }
    }

    /// The element type of the slice a field expression reads, when it is a slice field.
    fn slice_field_elem(&self, e: &Expr) -> Option<String> {
        let Expr::Field(base, f) = e else { return None };
        let sn = self.struct_of_expr(base)?;
        let def = self.structs.iter().find(|d| d.name == sn)?;
        let fdef = def.fields.iter().find(|x| x.name == *f)?;
        match &fdef.ty {
            Type::Named(n) if is_slice_struct(n) => slice_elem(n),
            _ => None,
        }
    }

    /// The struct a variable's pointer (or value) names, read from the variables in scope: a
    /// variable, or a pointer field of a struct reached through one.
    fn struct_of_expr(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Var(v) => self.structs_of.get(v.as_str()).cloned(),
            Expr::Field(b, f) => {
                let sn = self.struct_of_expr(b)?;
                self.layout.get(&sn)?.get(f.as_str())?.of.clone()
            }
            // Element `i` of an array or slice of structs, or of the structs a `*S` points at.
            Expr::Index(b, _) => {
                let elem = match b.as_ref() {
                    Expr::Var(v) => match self.known.get(v.as_str()) {
                        Some(Known::View { elem, .. } | Known::Slice { elem }) => Some(elem.clone()),
                        None => None,
                    },
                    _ => None,
                };
                elem.or_else(|| self.struct_of_expr(b)).filter(|n| self.layout.contains_key(n) && !is_slice_struct(n))
            }
            _ => None,
        }
    }

    /// The struct a `let` without an annotation holds, from its initializer.
    fn struct_of_init(&self, value: &Expr) -> Option<String> {
        match value {
            Expr::Cast(_, t) => base_struct(t).filter(|n| self.layout.contains_key(*n)).map(str::to_string),
            Expr::Var(_) | Expr::Field(..) => self.struct_of_expr(value),
            Expr::Call(c, _) => match c.as_ref() {
                Expr::Var(f) => self.ret_struct.get(f.as_str()).cloned(),
                _ => None,
            },
            _ => None,
        }
    }

    fn bridge_to_slice(&mut self, value: &mut Expr, sname: &str) {
        // A fixed view passed where a slice belongs is a slice of ALL its elements, in place:
        // `{ptr: v, len: N}` names the caller's bytes, so the callee's writes reach them. Left as
        // the bare view, codegen would copy it into the slice's two words and lose the aliasing.
        if let Expr::Var(name) = value
            && let Some(Known::View { len, .. }) = self.known.get(name.as_str()).cloned()
        {
            ensure_slice_struct(self.structs, &slice_elem(sname).unwrap_or_else(|| "i64".to_string()));
            let ptr = Expr::Var(name.clone());
            *value = Expr::StructLit(
                sname.to_string(),
                vec![
                    ("ptr".to_string(), Box::new(ptr)),
                    ("len".to_string(), Box::new(len)),
                ],
            );
            return;
        }
        let Expr::Call(callee, args) = value else {
            return;
        };
        if !matches!(callee.as_ref(), Expr::Var(n) if n == "ptr_from_int") || args.len() != 2 {
            return;
        }
        ensure_slice_struct(self.structs, &slice_elem(sname).unwrap_or_else(|| "i64".to_string()));
        let addr = args[0].value.clone();
        let len = args[1].value.clone();
        *value = Expr::StructLit(
            sname.to_string(),
            vec![
                ("ptr".to_string(), Box::new(addr)),
                ("len".to_string(), Box::new(len)),
            ],
        );
    }

    /// Rewrites `T[]` to its slice struct in place, registering that struct; returns the element.
    fn lower_type(&mut self, ty: &mut Type) -> Option<String> {
        let Type::View(elem, None) = ty else {
            return None;
        };
        let e = scalar_elem(elem)?;
        ensure_slice_struct(self.structs, &e);
        *ty = Type::Named(slice_struct_name(&e));
        Some(e)
    }

    /// Records what `name` is, from its declared type (after `T[]` is lowered), its fixed length
    /// (`let a[n]`), or the slice literal that initializes it. A name that is none of those forgets
    /// any earlier meaning it had.
    fn bind(&mut self, name: &str, ty: Option<&mut Type>, array_len: Option<i64>, value: Option<&Expr>) {
        let known = match ty {
            Some(t) => {
                if let Some(e) = self.lower_type(t) {
                    Some(Known::Slice { elem: e })
                } else if let Type::View(elem, Some(l)) = t {
                    scalar_elem(elem).map(|e| Known::View { elem: e, len: view_len(l) })
                } else if let Type::Named(n) = t {
                    slice_elem(n).map(|elem| Known::Slice { elem })
                } else {
                    None
                }
            }
            None => match (array_len, value) {
                (Some(n), _) => Some(Known::View { elem: "i64".to_string(), len: Expr::Int(n) }),
                // An untyped `let x = f(..)` where f returns a slice: x is that slice.
                (None, Some(Expr::Call(c, _))) => match c.as_ref() {
                    Expr::Var(f) => self.slice_ret_elem.get(f.as_str()).map(|e| Known::Slice { elem: e.clone() }),
                    _ => None,
                },
                (None, Some(Expr::StructLit(sname, _))) => {
                    slice_elem(sname).map(|elem| Known::Slice { elem })
                }
                // An untyped `let x = p.f` where the field f of the struct p names is a slice.
                (None, Some(e @ Expr::Field(..))) => self.slice_field_elem(e).map(|elem| Known::Slice { elem }),
                _ => None,
            },
        };
        match value {
            Some(Expr::StructLit(sname, fields)) if is_slice_struct(sname) => {
                match fields.iter().find(|(n, _)| n == "len").map(|(_, v)| v.as_ref()) {
                    Some(Expr::Int(n)) => {
                        self.slice_lens.insert(name.to_string(), *n);
                    }
                    _ => {
                        self.slice_lens.remove(name);
                    }
                }
            }
            _ => {
                self.slice_lens.remove(name);
            }
        }
        match known {
            Some(k) => {
                self.known.insert(name.to_string(), k);
            }
            None => {
                self.known.remove(name);
            }
        }
    }

    fn block(&mut self, b: &mut Block) {
        self.bind_slice_call_args(b);
        let lines = b.stmt_lines.clone();
        for (i, s) in b.stmts.iter_mut().enumerate() {
            let outer = self.line;
            self.line = lines.get(i).copied().unwrap_or(outer);
            self.stmt(s);
            self.line = outer;
        }
        if let Some(t) = &mut b.tail {
            // The tail carries no line of its own: it is reported at the last statement's.
            let outer = self.line;
            if let Some(last) = lines.last() {
                self.line = *last;
            }
            self.expr(t);
            self.line = outer;
        }
    }

    /// A slice-returning call that is an argument of a call is bound to a `let` first, the way
    /// `let s = f(..)` then `g(s)` is. Passed straight in, its two words were read from the wrong
    /// registers and the callee saw a length of -1. The temp takes the statement's line, so
    /// `stmt_lines` stays aligned with the statements.
    fn bind_slice_call_args(&mut self, b: &mut Block) {
        let old_lines = b.stmt_lines.clone();
        // The line a tail keeps after the statements' (ast::Block) survives the rebuild.
        let parked: Vec<u32> = old_lines.get(b.stmts.len()..).map(<[u32]>::to_vec).unwrap_or_default();
        let mut stmts = Vec::with_capacity(b.stmts.len());
        let mut lines = Vec::with_capacity(b.stmts.len());
        for (i, mut s) in std::mem::take(&mut b.stmts).into_iter().enumerate() {
            let line = old_lines.get(i).copied().unwrap_or(self.line);
            let mut temps = Vec::new();
            match &mut s {
                Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Return(Some(value)) => {
                    self.slice_call_temps(value, &mut temps);
                }
                Stmt::Assign { target, value } => {
                    self.slice_call_temps(target, &mut temps);
                    self.slice_call_temps(value, &mut temps);
                    // `x = f(..)` with `f` returning a slice: the call's two words come back in
                    // registers, which a copy into `x` cannot read, so the call is bound to a
                    // local first and `x` takes that local's two words.
                    if matches!(&*target, Expr::Var(_))
                        && matches!(&*value, Expr::Call(cc, _)
                            if matches!(cc.as_ref(), Expr::Var(f) if self.slice_rets.contains(f)))
                    {
                        let name = format!("__slice_arg{}", self.temps);
                        self.temps += 1;
                        let call = std::mem::replace(value, Expr::Var(name.clone()));
                        temps.push(Stmt::Let {
                            mutable: false,
                            name,
                            ty: None,
                            value: call,
                            array_len: None,
                            refinement: Vec::new(),
                        });
                    }
                }
                // A loop condition runs on every turn: a temp before the loop would freeze it. The
                // loop becomes `for { temps; if !cond { break }; body }`, so the temps are bound
                // again on each turn, in the loop's own block.
                Stmt::For { cond, body, .. }
                    if cond.as_ref().is_some_and(|c| self.passes_a_slice_call(c)) =>
                {
                    let mut c = cond.take().expect("checked above");
                    let mut loop_temps = Vec::new();
                    self.slice_call_temps(&mut c, &mut loop_temps);
                    let mut head = loop_temps;
                    head.push(Stmt::Expr(Expr::If {
                        cond: Box::new(Expr::Unary(UnOp::Not, Box::new(c))),
                        then_branch: Box::new(Block {
                            stmts: vec![Stmt::Break],
                            tail: None,
                            stmt_lines: Vec::new(),
                        }),
                        else_branch: None,
                    }));
                    let n = head.len();
                    let mut stmts = head;
                    stmts.append(&mut body.stmts);
                    let mut lines = vec![line; n];
                    let old = std::mem::take(&mut body.stmt_lines);
                    lines.extend((0..stmts.len() - n).map(|j| old.get(j).copied().unwrap_or(line)));
                    body.stmts = stmts;
                    body.stmt_lines = lines;
                }
                _ => {}
            }
            for t in temps {
                stmts.push(t);
                lines.push(line);
            }
            stmts.push(s);
            lines.push(line);
        }
        b.stmts = stmts;
        lines.extend(parked);
        b.stmt_lines = lines;
        let mut temps = Vec::new();
        if let Some(tail) = b.tail.as_deref_mut() {
            self.slice_call_temps(tail, &mut temps);
        }
        let line = self.line;
        for t in temps {
            b.push_stmt(t, line);
        }
    }

    /// Whether evaluating `e` passes the result of a slice-returning call to another call.
    fn passes_a_slice_call(&self, e: &Expr) -> bool {
        match e {
            Expr::Call(_, args) => args.iter().any(|a| {
                matches!(&a.value, Expr::Call(cc, _)
                    if matches!(cc.as_ref(), Expr::Var(f) if self.slice_rets.contains(f)))
                    || self.passes_a_slice_call(&a.value)
            }),
            Expr::Binary(_, l, r) | Expr::Index(l, r) => {
                self.passes_a_slice_call(l) || self.passes_a_slice_call(r)
            }
            Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => self.passes_a_slice_call(x),
            _ => false,
        }
    }

    /// Moves each slice-returning call that is an argument of `value` (a call), at any depth of
    /// calls, into a fresh `let` in `temps`, leaving its name in the argument's place. An inner
    /// call is bound first, so `assert_eq(f(heap_alloc(2)), 4)` binds `heap_alloc(2)` before the
    /// statement, the same as `f(heap_alloc(2))` on its own. Only what the statement always
    /// evaluates is walked: not the right side of `&&`/`||`, and of an `if` only its condition
    /// (each branch is a block of its own).
    fn slice_call_temps(&mut self, value: &mut Expr, temps: &mut Vec<Stmt>) {
        let (callee, args) = match value {
            Expr::Call(callee, args) => (callee, args),
            Expr::Binary(op, l, r) => {
                self.slice_call_temps(l, temps);
                if !matches!(op, BinOp::And | BinOp::Or | BinOp::Implies) {
                    self.slice_call_temps(r, temps);
                } else if matches!(op, BinOp::And | BinOp::Or) && self.passes_a_slice_call(r) {
                    // `a && b` as `let mut t = a` then `if t { t = b }` (`||`: `if !t`): `b` gets
                    // a block of its own, where its temps are bound only when it runs.
                    let and = matches!(op, BinOp::And);
                    let name = format!("__short{}", self.temps);
                    self.temps += 1;
                    let first = std::mem::replace(l.as_mut(), Expr::Bool(false));
                    let rest = std::mem::replace(r.as_mut(), Expr::Bool(false));
                    temps.push(Stmt::Let {
                        mutable: true,
                        name: name.clone(),
                        ty: None,
                        value: first,
                        array_len: None,
                        refinement: Vec::new(),
                    });
                    let var = Expr::Var(name.clone());
                    let cond = if and { var.clone() } else { Expr::Unary(UnOp::Not, Box::new(var.clone())) };
                    temps.push(Stmt::Expr(Expr::If {
                        cond: Box::new(cond),
                        then_branch: Box::new(Block {
                            stmts: vec![Stmt::Assign { target: var.clone(), value: rest }],
                            tail: None,
                            stmt_lines: Vec::new(),
                        }),
                        else_branch: None,
                    }));
                    *value = var;
                }
                return;
            }
            Expr::Index(l, r) => {
                self.slice_call_temps(l, temps);
                self.slice_call_temps(r, temps);
                return;
            }
            Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => {
                return self.slice_call_temps(x, temps);
            }
            Expr::If { cond, .. } => return self.slice_call_temps(cond, temps),
            _ => return,
        };
        // `int_from_ptr(f(..))` takes the data address of the slice `f` returns, by reading its
        // `ptr` word where the call is; binding the slice to a name would lose that reading.
        let direct_is_kept = matches!(callee.as_ref(), Expr::Var(f) if f == "int_from_ptr");
        for a in args.iter_mut() {
            self.slice_call_temps(&mut a.value, temps);
            let is_slice_call = !direct_is_kept && matches!(&a.value, Expr::Call(cc, _)
                if matches!(cc.as_ref(), Expr::Var(f) if self.slice_rets.contains(f)));
            if is_slice_call {
                let name = format!("__slice_arg{}", self.temps);
                self.temps += 1;
                let call = std::mem::replace(&mut a.value, Expr::Var(name.clone()));
                temps.push(Stmt::Let {
                    mutable: false,
                    name,
                    ty: None,
                    value: call,
                    array_len: None,
                    refinement: Vec::new(),
                });
            }
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let {
                name,
                ty,
                array_len,
                value,
                mutable,
                ..
            } => {
                self.expr(value);
                let (name, array_len, mutable) = (name.clone(), *array_len, *mutable);
                let init_struct = ty
                    .as_ref()
                    .and_then(|t| base_struct(t))
                    .filter(|n| self.layout.contains_key(*n))
                    .map(str::to_string)
                    .or_else(|| self.struct_of_init(value));
                match init_struct {
                    Some(sn) => {
                        self.structs_of.insert(name.clone(), sn);
                    }
                    None => {
                        self.structs_of.remove(&name);
                    }
                }
                self.bind(&name, ty.as_mut(), array_len, Some(&*value));
                if mutable {
                    // A mutable slice can be reassigned to any length: only a fixed one is tracked.
                    self.slice_lens.remove(&name);
                }
                if let Some(Type::Named(n)) = ty.as_ref()
                    && is_slice_struct(n)
                {
                    let n = n.clone();
                    self.bridge_to_slice(value, &n);
                }
            }
            Stmt::Return(Some(v)) => {
                self.expr(v);
                if let Some(sname) = self.ret.clone() {
                    self.bridge_to_slice(v, &sname);
                }
                if self.ret_view {
                    self.view_arg(v);
                }
            }
            Stmt::Expr(v) => self.expr(v),
            Stmt::Assign { target, value } => {
                self.expr(target);
                self.expr(value);
                if let Expr::Var(name) = &*target
                    && let Some(Known::Slice { elem }) = self.known.get(name)
                {
                    let sname = slice_struct_name(elem);
                    self.bridge_to_slice(value, &sname);
                } else if matches!(&*target, Expr::Field(..))
                    && let Some(elem) = self.slice_field_elem(target)
                {
                    // `w.s = buf`: a fixed view assigned to a slice field is a slice of all its
                    // elements, with the length it has, not the bare address.
                    let sname = slice_struct_name(&elem);
                    self.bridge_to_slice(value, &sname);
                }
            }
            Stmt::For {
                cond,
                invariant,
                body,
                ..
            } => {
                if let Some(c) = cond {
                    self.expr(c);
                }
                for inv in invariant.iter_mut() {
                    self.expr(inv);
                }
                self.block(body);
            }
            _ => {}
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::SliceRange(base, lo, hi) => {
                // Lower the children first (bottom-up), so `s[a:b][c:d]` composes.
                self.expr(base);
                if let Some(l) = lo {
                    self.expr(l);
                }
                if let Some(h) = hi {
                    self.expr(h);
                }
                let base_e = std::mem::replace(base.as_mut(), Expr::Int(0));
                let lowered = self.range(base_e, lo.take(), hi.take());
                *e = lowered;
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                // The then-branch runs only when `cond` holds: it is an assumption there.
                let mark = self.assume.len();
                self.assume.push(cond.as_ref().clone());
                self.block(then_branch);
                self.assume.truncate(mark);
                if let Some(eb) = else_branch {
                    self.block(eb);
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for a in arms.iter_mut() {
                    self.block(&mut a.body);
                }
            }
            Expr::Binary(_, l, r) | Expr::Index(l, r) => {
                self.expr(l);
                self.expr(r);
            }
            Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => self.expr(x),
            Expr::Call(c, args) => {
                self.expr(c);
                for a in args.iter_mut() {
                    self.expr(&mut a.value);
                }
                // `int_from_ptr` of a slice is the address of its DATA, which is the slice's
                // `ptr` field: the slice itself is the address of its two words.
                if matches!(c.as_ref(), Expr::Var(f) if f == "int_from_ptr") && args.len() == 1 {
                    let is_slice = match &args[0].value {
                        Expr::Var(n) => matches!(self.known.get(n.as_str()), Some(Known::Slice { .. })),
                        Expr::Call(cc, _) => matches!(cc.as_ref(), Expr::Var(f) if self.slice_rets.contains(f)),
                        _ => false,
                    };
                    if is_slice {
                        let v = std::mem::replace(&mut args[0].value, Expr::Int(0));
                        args[0].value = Expr::Field(Box::new(v), "ptr".to_string());
                    }
                }
                // A raw syscall takes the buffer itself, and a slice hands over the address of its
                // DATA, as `int_from_ptr` did.
                if matches!(c.as_ref(), Expr::Var(f) if f == "syscall") {
                    for a in args.iter_mut() {
                        let is_slice = match &a.value {
                            Expr::Var(n) => matches!(self.known.get(n.as_str()), Some(Known::Slice { .. })),
                            Expr::Call(cc, _) => matches!(cc.as_ref(), Expr::Var(f) if self.slice_rets.contains(f)),
                            Expr::StructLit(sn, _) => is_slice_struct(sn),
                            _ => false,
                        };
                        if is_slice {
                            let v = std::mem::replace(&mut a.value, Expr::Int(0));
                            a.value = Expr::Field(Box::new(v), "ptr".to_string());
                        }
                    }
                }
                if let Expr::Var(callee) = c.as_ref()
                    && let Some(slots) = self.sigs.get(callee).cloned()
                {
                    for (a, slot) in args.iter_mut().zip(slots) {
                        if let Some(sname) = slot {
                            self.bridge_to_slice(&mut a.value, &sname);
                        }
                    }
                }
                if let Expr::Var(callee) = c.as_ref()
                    && let Some(lens) = self.view_lens.get(callee).cloned()
                {
                    for (a, need) in args.iter().zip(lens) {
                        let have = match &a.value {
                            Expr::Var(n) => self.slice_lens.get(n.as_str()).copied(),
                            Expr::StructLit(sn, fs) if is_slice_struct(sn) => fs
                                .iter()
                                .find(|(n, _)| n == "len")
                                .and_then(|(_, v)| const_of(v)),
                            _ => None,
                        };
                        if let (Some(have), Some(need)) = (have, need)
                            && have < need
                        {
                            let msg = format!(
                                "function `{}` at line {}: a slice of {have} elements is passed to `{callee}`, whose parameter is a view of {need}",
                                self.func, self.line
                            );
                            self.error.get_or_insert(msg);
                        }
                    }
                }
                if let Expr::Var(callee) = c.as_ref()
                    && let Some(views) = self.views.get(callee).cloned()
                {
                    for (a, is_view) in args.iter_mut().zip(views) {
                        if is_view {
                            self.view_arg(&mut a.value);
                        }
                    }
                }
            }
            Expr::List(items) => items.iter_mut().for_each(|it| self.expr(it)),
            Expr::StructLit(sname, fields) => {
                // A field declared as a slice takes a fixed view the same way a parameter does.
                let slice_fields: Vec<(String, String)> = self
                    .structs
                    .iter()
                    .find(|s| s.name == *sname)
                    .map(|s| {
                        s.fields
                            .iter()
                            .filter_map(|f| match &f.ty {
                                Type::Named(n) if is_slice_struct(n) => Some((f.name.clone(), n.clone())),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (fname, v) in fields.iter_mut() {
                    self.expr(v);
                    if let Some((_, sn)) = slice_fields.iter().find(|(n, _)| n.as_str() == fname.as_str()) {
                        let sn = sn.clone();
                        self.bridge_to_slice(v, &sn);
                    }
                }
            }
            _ => {}
        }
    }

    /// The elements a range is taken from, by what the base is.
    fn range_base(&self, base: Expr) -> RangeBase {
        match base {
            Expr::Var(name) => match self.known.get(&name).cloned() {
                Some(Known::View { elem, len }) => RangeBase {
                    ptr: Expr::Var(name),
                    len,
                    elem,
                },
                Some(Known::Slice { elem }) => slice_parts(Expr::Var(name), &elem),
                None => slice_parts(Expr::Var(name), "i64"),
            },
            Expr::StructLit(sname, fields) if is_slice_struct(&sname) => {
                let field = |k: &str| {
                    fields
                        .iter()
                        .find(|(n, _)| n == k)
                        .map(|(_, v)| (**v).clone())
                };
                let elem = slice_elem(&sname).unwrap_or_else(|| "i64".to_string());
                match (field("ptr"), field("len")) {
                    (Some(ptr), Some(len)) => RangeBase { ptr, len, elem },
                    _ => slice_parts(Expr::StructLit(sname, fields), &elem),
                }
            }
            other => slice_parts(other, "i64"),
        }
    }

    /// Builds the slice struct literal for `base[lo:hi]`, checking constant bounds on a fixed view.
    fn range(&mut self, base: Expr, lo: Option<Box<Expr>>, hi: Option<Box<Expr>>) -> Expr {
        let RangeBase { ptr, len, elem } = self.range_base(base);
        ensure_slice_struct(self.structs, &elem);
        let lo_e = lo.map_or(Expr::Int(0), |b| end_relative(*b, &len));
        let hi_e = hi.map_or_else(|| len.clone(), |b| end_relative(*b, &len));
        // A name the function binds itself (a parameter, or a local slice or view) is not the
        // global constant of that name.
        let consts: HashMap<String, i64> = self
            .consts
            .iter()
            .filter(|(k, _)| !self.known.contains_key(*k) && !self.params.iter().any(|p| &p.name == *k))
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let (lo_c, hi_c) = (const_in(&lo_e, &consts), const_in(&hi_e, &consts));
        // A VARIABLE end of a sub-slice of a fixed view `v[lo:hi]` (length N) must be proven in
        // `0..=N` from the requires clause or an enclosing `if`, as an index is; an end that is
        // not proven is refused. A slice's length is a run-time value and is not checked here.
        if !matches!(len, Expr::Field(_, _)) {
            let asm = self.assume.clone();
            let cap = Expr::Binary(BinOp::Add, Box::new(len.clone()), Box::new(Expr::Int(1)));
            for (end, c, which) in [(&lo_e, lo_c, "lower"), (&hi_e, hi_c, "upper")] {
                if c.is_none()
                    && !crate::verify::index_proven_in_bounds(end, &cap, &asm, &self.params)
                {
                    let msg = format!(
                        "function `{}` at line {}: the {which} end of a sub-slice of a fixed view is not \
                         proven to lie within it; bound it with a `requires` clause or an `if` guard \
                         to 0..=the view's length",
                        self.func, self.line
                    );
                    self.error.get_or_insert(msg);
                }
            }
        }
        if let Some(n) = const_of(&len) {
            let bad = [lo_c, hi_c].iter().flatten().any(|v| *v < 0 || *v > n)
                || matches!((lo_c, hi_c), (Some(a), Some(b)) if a > b);
            if bad {
                let show = |c: Option<i64>| c.map_or("?".to_string(), |v| v.to_string());
                let msg = format!(
                    "function `{}` at line {}: slice range [{}:{}] is outside the view of {n} elements",
                    self.func,
                    self.line,
                    show(lo_c),
                    show(hi_c)
                );
                self.error.get_or_insert(msg);
            }
        }
        let bytes = elem_bytes(&elem).unwrap_or(8);
        let ptr_e = if lo_c == Some(0) {
            ptr
        } else {
            Expr::Binary(BinOp::Add, Box::new(ptr), Box::new(scaled(lo_e.clone(), bytes)))
        };
        let len_e = match (lo_c, hi_c) {
            (Some(a), Some(b)) => Expr::Int(b - a),
            _ => Expr::Binary(BinOp::Sub, Box::new(hi_e), Box::new(lo_e)),
        };
        Expr::StructLit(
            slice_struct_name(&elem),
            vec![
                ("ptr".to_string(), Box::new(ptr_e)),
                ("len".to_string(), Box::new(len_e)),
            ],
        )
    }
}

/// The range base of a slice held in `base`: its `ptr` and `len` fields.
fn slice_parts(base: Expr, elem: &str) -> RangeBase {
    RangeBase {
        ptr: Expr::Field(Box::new(base.clone()), "ptr".to_string()),
        len: Expr::Field(Box::new(base), "len".to_string()),
        elem: elem.to_string(),
    }
}

/// True if `e` is a compile-time-constant NEGATIVE integer, `-1` (parsed as `Unary(Neg, 1)`)
/// or a literal `Int(n<0)`. Such an index/bound counts from the end of the slice.
fn is_negative_const(e: &Expr) -> bool {
    match e {
        Expr::Int(n) => *n < 0,
        Expr::Unary(UnOp::Neg, x) => matches!(x.as_ref(), Expr::Int(n) if *n > 0),
        _ => false,
    }
}

/// A range bound counted from the end when negative: `-k` becomes `len + (-k)`, that is `len - k`.
fn end_relative(bound: Expr, len: &Expr) -> Expr {
    if is_negative_const(&bound) {
        Expr::Binary(BinOp::Add, Box::new(len.clone()), Box::new(bound))
    } else {
        bound
    }
}

/// The address of element `idx` of the slice variable `var` of element type `elem`:
/// `var.ptr + idx * sizeof(elem)`.
fn slice_elem_addr(base: Expr, elem: &str, idx: Expr) -> Expr {
    let ptr = Expr::Field(Box::new(base), "ptr".to_string());
    Expr::Binary(
        BinOp::Add,
        Box::new(ptr),
        Box::new(scaled(idx, scalar_bytes(elem).unwrap_or(8))),
    )
}

/// `s[idx]` of a non-word slice, read at its element width. The raw loads zero-extend, so a signed
/// element is sign-extended arithmetically: `((v ^ sign) - sign)`.
fn slice_read(elem: &str, addr: Expr) -> Expr {
    let bytes = scalar_bytes(elem).unwrap_or(8);
    let read = Expr::Call(
        Box::new(Expr::Var(format!("peek{}", bytes * 8))),
        vec![Arg { name: None, value: addr }],
    );
    if !matches!(elem, "i8" | "i16" | "i32") {
        return read;
    }
    let sign = 1i64 << (bytes * 8 - 1);
    Expr::Binary(
        BinOp::Sub,
        Box::new(Expr::Binary(
            BinOp::BitXor,
            Box::new(read),
            Box::new(Expr::Int(sign)),
        )),
        Box::new(Expr::Int(sign)),
    )
}

/// `s[idx] = value` of a non-word slice: `poke<bits>(addr, value)`.
fn slice_write(elem: &str, addr: Expr, value: Expr) -> Stmt {
    let bytes = scalar_bytes(elem).unwrap_or(8);
    Stmt::Expr(Expr::Call(
        Box::new(Expr::Var(format!("poke{}", bytes * 8))),
        vec![Arg { name: None, value: addr }, Arg { name: None, value }],
    ))
}

/// A slice index with a constant NEGATIVE value counts from the end: `s[-k]` becomes `s[s.len - k]`.
fn normalize_negative_index(base: &Expr, idx: &mut Expr) {
    if is_negative_const(idx) {
        let k = std::mem::replace(idx, Expr::Int(0));
        *idx = Expr::Binary(
            BinOp::Add,
            Box::new(Expr::Field(Box::new(base.clone()), "len".to_string())),
            Box::new(k),
        );
    }
}

/// A single pre-codegen pass that gives every shadowing local declaration a binding
/// of its own, so the backend's name-keyed frame cannot confuse two variables that
/// happen to share a name.
///
/// The x64 codegen reserves one frame slot per local NAME across the whole function
/// (`frame_layout::collect_locals` keys by name and dedupes), so two `let n` in
/// different scopes collapse into one stack slot and the inner one writes over the
/// outer one's value, which then survives the block, and even overwrites a
/// parameter of the same name. The scope checker (`check::check_undeclared_variables`)
/// already knows these are two different variables; the frame is what does not.
/// Giving each declaration a unique name here, and rewriting every reference that
/// resolves to it, makes the name-keyed frame (and every name-keyed metadata map in
/// codegen) agree with what the checker already understood, with no change to the
/// frame machinery itself.
///
/// The rewrite mirrors the checker's scope structure exactly: an `if`/`else` branch,
/// a `for` body, and a `match` arm each open a scope that closes when the block ends,
/// so a name declared there stops existing at the closing brace. Only shadowed
/// declarations are renamed; references use the innermost binding in scope at their
/// point in the walk. Runs on `func.body` only (parameters keep their names and are
/// the outermost scope); contract propositions are not touched.
pub fn disambiguate_shadows(funcs: &mut [Function]) {
    for f in funcs {
        let mut scopes: Vec<HashMap<String, String>> = Vec::new();
        let mut top: HashMap<String, String> = HashMap::new();
        // Parameters are in scope for the whole body and never renamed.
        for p in &f.params {
            top.insert(p.name.clone(), p.name.clone());
        }
        scopes.push(top);
        let mut r = ShadowRenamer { counter: 0 };
        rename_block(&mut f.body, &mut scopes, &mut r);
    }
}

/// Node-counters for synthesizing fresh binding names. A `#` cannot appear in a Sond
/// identifier (the lexer accepts only alphanumerics and `_`), so a generated name can
/// never collide with a source-spelled one.
struct ShadowRenamer {
    counter: u32,
}

impl ShadowRenamer {
    fn fresh(&mut self, name: &str) -> String {
        self.counter += 1;
        format!("{name}#{}", self.counter)
    }
}

/// The scope stack: each frame maps the source name to the binding name it currently
/// denotes (the binding name is the source name unless the declaration shadows an
/// enclosing one). Innermost scope is last, mirroring the checker.
type ShadowScopes = Vec<HashMap<String, String>>;

/// Resolves a source name to its current binding, innermost scope first. `None` when
/// the name is not a local at all (a global, a module-level constant, a function name).
fn shadow_resolve<'a>(scopes: &'a ShadowScopes, name: &str) -> Option<&'a str> {
    for s in scopes.iter().rev() {
        if let Some(b) = s.get(name) {
            return Some(b.as_str());
        }
    }
    None
}

fn rename_block(b: &mut Block, scopes: &mut ShadowScopes, r: &mut ShadowRenamer) {
    for s in &mut b.stmts {
        rename_stmt(s, scopes, r);
    }
    if let Some(t) = &mut b.tail {
        rename_expr(t, scopes, r);
    }
}

fn rename_stmt(s: &mut Stmt, scopes: &mut ShadowScopes, r: &mut ShadowRenamer) {
    match s {
        Stmt::Let { name, value, .. } => {
            // The initializer resolves against the OLD binding (`let n = n + 1` reads the
            // outer `n`), so the value is renamed before the new declaration binds.
            rename_expr(value, scopes, r);
            shadow_bind(scopes, r, name);
        }
        Stmt::Assign { target, value } => {
            rename_expr(target, scopes, r);
            rename_expr(value, scopes, r);
        }
        Stmt::Return(Some(e)) => rename_expr(e, scopes, r),
        Stmt::Return(None) => {}
        Stmt::Expr(e) | Stmt::Spawn(e) => rename_expr(e, scopes, r),
        Stmt::Par(peers) => {
            for p in peers {
                rename_expr(p, scopes, r);
            }
        }
        Stmt::ParLet { names, peers, .. } => {
            // The peers resolve against the OLD scope; the names bind afterwards.
            for p in peers {
                rename_expr(p, scopes, r);
            }
            for n in names.iter_mut() {
                shadow_bind(scopes, r, n);
            }
        }
        Stmt::ParReduce { name, peers, .. } => {
            for p in peers {
                rename_expr(p, scopes, r);
            }
            shadow_bind(scopes, r, name);
        }
        Stmt::GraphLet {
            name,
            nodes,
            yield_expr,
            ..
        } => {
            // A node can depend on an earlier node's binding, so each binds as it is
            // walked (mirroring the checker).
            for (n, e) in nodes.iter_mut() {
                rename_expr(e, scopes, r);
                shadow_bind(scopes, r, n);
            }
            rename_expr(yield_expr, scopes, r);
            shadow_bind(scopes, r, name);
        }
        Stmt::For { cond, body, .. } => {
            if let Some(c) = cond {
                rename_expr(c, scopes, r);
            }
            scopes.push(HashMap::new());
            rename_block(body, scopes, r);
            scopes.pop();
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
            scopes.push(HashMap::new());
            rename_block(body, scopes, r);
            scopes.pop();
        }
        Stmt::Break | Stmt::Continue => {}
        Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

fn rename_expr(e: &mut Expr, scopes: &mut ShadowScopes, r: &mut ShadowRenamer) {
    match e {
        Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
        Expr::Var(name) => {
            if let Some(b) = shadow_resolve(scopes, name) {
                *name = b.to_string();
            }
        }
        Expr::Field(base, _) => rename_expr(base, scopes, r),
        Expr::Call(callee, args) => {
            rename_expr(callee, scopes, r);
            for a in args.iter_mut() {
                rename_expr(&mut a.value, scopes, r);
            }
        }
        Expr::Index(base, index) => {
            rename_expr(base, scopes, r);
            rename_expr(index, scopes, r);
        }
        Expr::Unary(_, inner) => rename_expr(inner, scopes, r),
        Expr::Binary(_, l, rr) => {
            rename_expr(l, scopes, r);
            rename_expr(rr, scopes, r);
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            rename_expr(cond, scopes, r);
            scopes.push(HashMap::new());
            rename_block(then_branch, scopes, r);
            scopes.pop();
            if let Some(eb) = else_branch {
                scopes.push(HashMap::new());
                rename_block(eb, scopes, r);
                scopes.pop();
            }
        }
        Expr::Match { scrutinee, arms } => {
            rename_expr(scrutinee, scopes, r);
            for arm in arms.iter_mut() {
                scopes.push(HashMap::new());
                if let Some(binding) = &mut arm.binding {
                    shadow_bind(scopes, r, binding);
                }
                rename_block(&mut arm.body, scopes, r);
                scopes.pop();
            }
        }
        Expr::Cast(inner, _) => rename_expr(inner, scopes, r),
        Expr::List(items) => {
            for it in items.iter_mut() {
                rename_expr(it, scopes, r);
            }
        }
        Expr::SliceRange(base, lo, hi) => {
            rename_expr(base, scopes, r);
            if let Some(l) = lo {
                rename_expr(l, scopes, r);
            }
            if let Some(h) = hi {
                rename_expr(h, scopes, r);
            }
        }
        Expr::StructLit(_, fields) => {
            for (_, v) in fields.iter_mut() {
                rename_expr(v, scopes, r);
            }
        }
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) => {}
        Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

/// Registers a declaration's binding in the top scope, renaming the declaration when it
/// shadows any enclosing binding (so the frame gives it a slot of its own). The source
/// name in `name` is replaced by the binding name that references must use from here on.
fn shadow_bind(scopes: &mut ShadowScopes, r: &mut ShadowRenamer, name: &mut String) {
    let fresh = if scopes.iter().any(|s| s.contains_key(name.as_str())) {
        r.fresh(name)
    } else {
        name.clone()
    };
    scopes.last_mut().unwrap().insert(name.clone(), fresh.clone());
    *name = fresh;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::emit_program_g;
    use crate::lexer::tokenize;
    use crate::parser::Parser;

    fn compile_and_capture(src: &str) -> String {
        use std::process::Command;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let mut p = Parser::new(tokenize(src));
        let mut funcs = p.parse_program();
        let mut structs = p.take_structs();
        let enums = p.take_enums();
        inject_builtin_structs(&mut structs);
        // `a.len` on a fixed-size array lowers to its constant size (before the other passes).
        lower_array_len(&mut funcs, &[]);
        lower_slice_ranges(&mut funcs, &[], &mut structs).unwrap();
        // Payloaded enums synthesize `{__tag, __payload}` structs; lower enums first,
        // then feed those structs into the struct pass, exactly the driver's order.
        let synth = desugar_enums(&mut funcs, &enums);
        structs.extend(synth);
        hoist_struct_literals(&mut funcs);
        desugar_structs(&mut funcs, &structs);
        // Contracts lower after the prover in the real driver; here (no prover) just before codegen.
        desugar_contracts(&mut funcs, &structs);
        // Pass structs to codegen too, so a function returning a small struct/enum
        // returns it by value (RAX:RDX), the driver does the same.
        let asm = emit_program_g(&[], &structs, &funcs);
        // The scratch dir goes even if the assert below panics: a `remove_file` on the happy
        // path leaves the failing run's files behind for good, and this temp dir is RAM.
        let _ = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = crate::scratch::Scratch::new("sondc_desugar");
        let asm_path = dir.join("prog.s");
        let bin_path = dir.join("prog");
        std::fs::write(&asm_path, asm).unwrap();
        assert!(
            Command::new("cc")
                .arg(&asm_path)
                .arg("-o")
                .arg(&bin_path)
                .status()
                .unwrap()
                .success(),
            "compile failed"
        );
        let out = Command::new(&bin_path).output().unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    #[test]
    fn array_len_lowers_to_the_constant_size() {
        // `a.len` on `let a: i64[8]` is the compile-time constant 8.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[8]\n\
             print_int(a.len)\n\
             0\n\
             }",
        );
        assert_eq!(out, "8");
    }

    #[test]
    fn array_len_drives_a_refactor_safe_loop() {
        // The idiomatic use: iterate to `a.len` rather than a hardcoded size.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[4]\n\
             let mut i = 0\n\
             for i < a.len { a[i] = i * 10  i = i + 1 }\n\
             let mut s = 0\n\
             i = 0\n\
             for i < a.len { s = s + a[i]  i = i + 1 }\n\
             print_int(s)\n\
             0\n\
             }",
        );
        assert_eq!(out, "60");
    }

    #[test]
    fn builtin_slice_carries_length_across_a_call_and_indexes_through_ptr() {
        // No `struct Slice` is declared, it is built in. The length travels IN the slice,
        // and `s[i]` reads element i through `.ptr` (not the struct block itself).
        let out = compile_and_capture(
            "fn sum(s: Slice) -> i64 {\n\
             let mut i = 0\n\
             let mut acc = 0\n\
             for i < s.len { acc = acc + s[i]  i = i + 1 }\n\
             acc\n\
             }\n\
             fn main() -> i64 {\n\
             let a: i64[4]\n\
             a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40\n\
             let s = Slice { ptr: a, len: a.len }\n\
             print_int(sum(s))\n\
             0\n\
             }",
        );
        assert_eq!(out, "100");
    }

    #[test]
    fn foreach_over_a_slice_iterates_its_elements() {
        // `for x in s { .. }` binds x to each element in turn.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[4]\n\
             a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40\n\
             let s = Slice { ptr: a, len: a.len }\n\
             let mut acc = 0\n\
             for x in s { acc = acc + x }\n\
             print_int(acc)\n\
             0\n\
             }",
        );
        assert_eq!(out, "100");
    }

    #[test]
    fn foreach_over_an_array_iterates_its_elements() {
        // Works on a bare fixed array too (its `.len` is the constant size).
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[3]\n\
             a[0] = 5  a[1] = 6  a[2] = 7\n\
             let mut acc = 0\n\
             for x in a { acc = acc + x }\n\
             print_int(acc)\n\
             0\n\
             }",
        );
        assert_eq!(out, "18");
    }

    #[test]
    fn foreach_over_a_sub_slice_range() {
        // Iterate a bound sub-slice, composes with ranges.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[5]\n\
             a[0] = 1  a[1] = 2  a[2] = 3  a[3] = 4  a[4] = 5\n\
             let s = Slice { ptr: a, len: a.len }\n\
             let mid = s[1:4]\n\
             let mut acc = 0\n\
             for x in mid { acc = acc + x }\n\
             print_int(acc)\n\
             0\n\
             }",
        );
        assert_eq!(out, "9"); // 2+3+4
    }

    #[test]
    fn for_range_is_half_open_and_increments_after_the_body() {
        // `for i in 0..3` visits 0,1,2, the counter increment must run AFTER the body's tail,
        // not before it (a prior bug printed 1,2,3).
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             for i in 0..3 { print_int(i) }\n\
             0\n\
             }",
        );
        assert_eq!(out, "012");
    }

    #[test]
    fn negative_slice_index_counts_from_the_end() {
        // `s[-1]` is the last element, `s[-2]` the second-to-last.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[5]\n\
             a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40  a[4] = 50\n\
             let s = Slice { ptr: a, len: a.len }\n\
             print_int(s[-1] + s[-2])\n\
             0\n\
             }",
        );
        assert_eq!(out, "90"); // 50 + 40
    }

    #[test]
    fn negative_range_bounds_count_from_the_end() {
        // `s[:-1]` = all but last (10+20+30+40=100); `s[-2:]` = last two (40+50=90).
        let base = "fn sum(s: Slice) -> i64 {\n\
             let mut i = 0\n\
             let mut acc = 0\n\
             for i < s.len { acc = acc + s[i]  i = i + 1 }\n\
             acc\n\
             }\n";
        let mk = |range: &str| {
            format!(
                "{base}fn main() -> i64 {{\n\
                 let a: i64[5]\n\
                 a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40  a[4] = 50\n\
                 let s = Slice {{ ptr: a, len: a.len }}\n\
                 print_int(sum({range}))\n\
                 0\n\
                 }}"
            )
        };
        assert_eq!(compile_and_capture(&mk("s[:-1]")), "100");
        assert_eq!(compile_and_capture(&mk("s[-2:]")), "90");
    }

    #[test]
    fn slice_range_is_a_view_over_the_backing_store() {
        // `s[1:4]` is a sub-slice view: elements 20,30,40, summed = 90. No copy, it points
        // into the same array.
        let out = compile_and_capture(
            "fn sum(s: Slice) -> i64 {\n\
             let mut i = 0\n\
             let mut acc = 0\n\
             for i < s.len { acc = acc + s[i]  i = i + 1 }\n\
             acc\n\
             }\n\
             fn main() -> i64 {\n\
             let a: i64[5]\n\
             a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40  a[4] = 50\n\
             let s = Slice { ptr: a, len: a.len }\n\
             let mid = s[1:4]\n\
             print_int(sum(mid))\n\
             0\n\
             }",
        );
        assert_eq!(out, "90");
    }

    #[test]
    fn slice_range_default_bounds() {
        // `s[:2]` (lo=0), `s[2:]` (hi=len), `s[:]` (whole). Sums: 10+20=30, 30+40+50=120, all=150.
        let base = "fn sum(s: Slice) -> i64 {\n\
             let mut i = 0\n\
             let mut acc = 0\n\
             for i < s.len { acc = acc + s[i]  i = i + 1 }\n\
             acc\n\
             }\n";
        let mk = |range: &str| {
            format!(
                "{base}fn main() -> i64 {{\n\
                 let a: i64[5]\n\
                 a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40  a[4] = 50\n\
                 let s = Slice {{ ptr: a, len: a.len }}\n\
                 print_int(sum({range}))\n\
                 0\n\
                 }}"
            )
        };
        assert_eq!(compile_and_capture(&mk("s[:2]")), "30");
        assert_eq!(compile_and_capture(&mk("s[2:]")), "120");
        assert_eq!(compile_and_capture(&mk("s[:]")), "150");
    }

    #[test]
    fn slice_of_a_slice_composes() {
        // `s[1:5][1:3]`: a view of a view. s[1:5]=20,30,40,50; then [1:3]=30,40; sum=70.
        let out = compile_and_capture(
            "fn sum(s: Slice) -> i64 {\n\
             let mut i = 0\n\
             let mut acc = 0\n\
             for i < s.len { acc = acc + s[i]  i = i + 1 }\n\
             acc\n\
             }\n\
             fn main() -> i64 {\n\
             let a: i64[6]\n\
             a[0] = 10  a[1] = 20  a[2] = 30  a[3] = 40  a[4] = 50  a[5] = 60\n\
             let s = Slice { ptr: a, len: a.len }\n\
             let inner = s[1:5]\n\
             let inner2 = inner[1:3]\n\
             print_int(sum(inner2))\n\
             0\n\
             }",
        );
        assert_eq!(out, "70");
    }

    #[test]
    fn slice_element_write_goes_through_ptr() {
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: i64[3]\n\
             let s = Slice { ptr: a, len: a.len }\n\
             let mut i = 0\n\
             for i < s.len { s[i] = i + 1  i = i + 1 }\n\
             print_int(a[0] + a[1] + a[2])\n\
             0\n\
             }",
        );
        assert_eq!(out, "6");
    }

    #[test]
    fn array_len_lowers_inside_a_struct_literal() {
        // `a.len` used as a struct-literal field value must lower too (the fat-pointer idiom
        // `Slice { ptr: a, len: a.len }`).
        let out = compile_and_capture(
            "struct Slice { ptr: i64, len: i64 }\n\
             fn main() -> i64 {\n\
             let a: i64[7]\n\
             let s = Slice { ptr: a, len: a.len }\n\
             print_int(s.len)\n\
             0\n\
             }",
        );
        assert_eq!(out, "7");
    }

    #[test]
    fn a_contract_reading_a_struct_field_lowers_its_runtime_guard() {
        // `requires { s.len > 0 }` reads a Slice field in the runtime guard. It must lower like a
        // body field access, reaching codegen as a raw `Field` used to crash the guard emit.
        let out = compile_and_capture(
            "fn first(s: Slice) -> i64 requires { s.len > 0 } { s[0] }\n\
             fn main() -> i64 {\n\
             let a: i64[3]\n\
             a[0] = 42\n\
             let s = Slice { ptr: a, len: a.len }\n\
             print_int(first(s))\n\
             0\n\
             }",
        );
        assert_eq!(out, "42");
    }

    #[test]
    fn struct_field_access_lowers_to_word_slots() {
        // A struct is a word array; `p.x`/`p.y` are slots 0 and 1.
        let out = compile_and_capture(
            "struct Point { x: i64, y: i64 }\n\
             fn main() -> i64 {\n\
             let p: Point\n\
             p.x = 7\n\
             p.y = 35\n\
             print_int(p.x + p.y)\n\
             0\n\
             }",
        );
        assert_eq!(out, "42");
    }

    #[test]
    fn struct_literal_lowers_to_array_plus_field_assignments() {
        // `let p = Point { x: 40, y: 2 }` allocates and initialises the fields.
        let out = compile_and_capture(
            "struct Point { x: i64, y: i64 }\n\
             fn main() -> i64 {\n\
             let p = Point { x: 40, y: 2 }\n\
             print_int(p.x + p.y)\n\
             0\n\
             }",
        );
        assert_eq!(out, "42");
    }

    #[test]
    fn struct_param_is_passed_by_reference() {
        // A struct arg passes its base address; the callee's `p.x` reads slot 0.
        let out = compile_and_capture(
            "struct Point { x: i64, y: i64 }\n\
             fn sum(p: Point) -> i64 { p.x + p.y }\n\
             fn main() -> i64 {\n\
             let q: Point\n\
             q.x = 30\n\
             q.y = 12\n\
             print_int(sum(q))\n\
             0\n\
             }",
        );
        assert_eq!(out, "42");
    }

    #[test]
    fn pointer_struct_type_lowers_like_a_value_struct() {
        // `let c: *Point` and `fn f(c: *Point)` parse and run: same base-address
        // representation as the value form (the value/pointer difference is a
        // separate static mutability rule, not a codegen difference).
        let out = compile_and_capture(
            "struct Point { x: i64, y: i64 }\n\
             fn bump(c: *Point) -> i64 { c.x + c.y }\n\
             fn main() -> i64 {\n\
             let c: *Point = Point { x: 40, y: 2 }\n\
             print_int(bump(c))\n\
             0\n\
             }",
        );
        assert_eq!(out, "42");
    }

    #[test]
    fn payloaded_enum_constructs_and_matches_with_binding() {
        // `Option`: a payloaded variant `Some(i64)` and a bare `None`. Constructing
        // each, then a `match` that binds the carried value, the nil-safety core.
        let out = compile_and_capture(
            "enum Opt { Some(i64), None }\n\
             fn main() -> i64 {\n\
             let a = Some(42)\n\
             let b = None\n\
             print_int(match a { Some(x) => x, None => 0 })\n\
             print_int(match b { Some(x) => x, None => 7 })\n\
             0\n\
             }",
        );
        // 42 from the `Some(42)` arm, 7 from the `None` fallback.
        assert_eq!(out, "427");
    }

    #[test]
    fn print_int_prints_a_signed_value_with_its_sign() {
        // `print_int` of a signed (`i64`) negative must show `-`, not its huge unsigned
        // two's-complement reading. An unsigned value still prints unsigned (see below).
        let out = compile_and_capture("fn main() -> i64 { print_int(0 - 5)  print_int(42)  0 }");
        assert_eq!(out, "-542");
    }

    #[test]
    fn print_int_of_a_u64_still_prints_unsigned() {
        // A `u64` whose high bit is set is a large positive number, not a negative, the
        // signed path must NOT be taken for unsigned types.
        let out = compile_and_capture("fn main() -> i64 { let h: u64 = 0 - 1  print_int(h)  0 }");
        assert_eq!(out, "18446744073709551615");
    }

    #[test]
    fn enum_returned_by_value_from_a_function() {
        // `safe_div` RETURNS an `Opt` by value, the most common use of Option/Result.
        // The struct is returned in registers (RAX:RDX) and received into `r`'s region.
        let out = compile_and_capture(
            "enum Opt { Some(i64), None }\n\
             fn safe_div(a: i64, b: i64) -> Opt { if b == 0 { None } else { Some(a / b) } }\n\
             fn main() -> i64 {\n\
             let r = safe_div(84, 2)\n\
             print_int(match r { Some(x) => x, None => 0 })\n\
             let z = safe_div(1, 0)\n\
             print_int(match z { Some(x) => x, None => 999 })\n\
             0\n\
             }",
        );
        // safe_div(84,2) = Some(42) -> 42 ; safe_div(1,0) = None -> 999
        assert_eq!(out, "42999");
    }

    #[test]
    fn constructor_in_argument_position_is_hoisted() {
        // A constructor `Some(40)` used directly as a call ARGUMENT (not first bound to
        // a `let`) is materialized into a temp, so it passes by reference like any struct.
        let out = compile_and_capture(
            "enum Opt { Some(i64), None }\n\
             fn unwrap_or(o: Opt, d: i64) -> i64 { match o { Some(x) => x, None => d } }\n\
             fn main() -> i64 {\n\
             print_int(unwrap_or(Some(40), 0) + 2)\n\
             print_int(unwrap_or(None, 7))\n\
             0\n\
             }",
        );
        assert_eq!(out, "427");
    }

    #[test]
    fn payloaded_enum_passes_through_a_function_parameter() {
        // A payloaded enum value passes by reference like any struct; the callee's
        // `match o { .. }` reads the tag and binds the payload. This is `unwrap_or`.
        let out = compile_and_capture(
            "enum Opt { Some(i64), None }\n\
             fn unwrap_or(o: Opt, d: i64) -> i64 { match o { Some(x) => x, None => d } }\n\
             fn main() -> i64 {\n\
             let a = Some(40)\n\
             let b = None\n\
             print_int(unwrap_or(a, 0) + 2)\n\
             print_int(unwrap_or(b, 7))\n\
             0\n\
             }",
        );
        // unwrap_or(Some(40),0)+2 = 42 ; unwrap_or(None,7) = 7
        assert_eq!(out, "427");
    }

    #[test]
    fn method_call_lowers_to_free_function_with_self_receiver() {
        // `impl Point { fn sum(self) {..} }` + `p.sum()` -> `Point_sum(p)`.
        let out = compile_and_capture(
            "struct Point { x: i64, y: i64 }\n\
             impl Point {\n\
             fn sum(self) -> i64 { self.x + self.y }\n\
             }\n\
             fn main() -> i64 {\n\
             let p = Point { x: 40, y: 2 }\n\
             print_int(p.sum())\n\
             0\n\
             }",
        );
        assert_eq!(out, "42");
    }

    // Shadowing of `.len` across nested scopes: the fix ensures that a `let m` inside
    // an `if` block does not shadow the outer `m` for `.len` resolution at the outer level.
    // These tests go through `lower_array_len` (the full desugar pipeline via compile_and_capture),
    // so they exercise the scope-aware walk.

    #[test]
    fn array_len_shadowing_in_if_block_resolves_outer_scope() {
        // The outer `m: string = "halo"` has length 4. The inner `m: string = "0123456789"` has
        // length 10 but is in a nested scope, so `m.len` at outer scope must resolve to 4.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let m: string = \"halo\"\n\
             if 1 == 1 { let m: string = \"0123456789\" }\n\
             print_int(m.len)\n\
             0\n\
             }",
        );
        assert_eq!(out, "4");
    }

    #[test]
    fn array_len_shadowing_in_dead_branch_does_not_affect_outer() {
        // Even when the branch is dead (always false), the outer scope must still resolve correctly.
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let m: string = \"halo\"\n\
             if 1 == 0 { let m: string = \"0123456789\" }\n\
             print_int(m.len)\n\
             0\n\
             }",
        );
        assert_eq!(out, "4");
    }

    #[test]
    fn array_len_earlier_use_not_affected_by_later_shadowing() {
        // `a.len` is evaluated BEFORE the inner `a` shadows it, so it must resolve to the outer `a` (5).
        let out = compile_and_capture(
            "fn main() -> i64 {\n\
             let a: string = \"12345\"\n\
             let r = a.len\n\
             if 1 == 1 { let a: string = \"xy\" }\n\
             print_int(r)\n\
             0\n\
             }",
        );
        assert_eq!(out, "5");
    }
}

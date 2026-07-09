// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0011 steps 1 and 2: the effect set of a function, inferred over the call graph, and the check
//! that a function which declares `effects [..]` performs nothing outside what it declares.
//!
//! Primitive effects: `peek*`/`poke*` are `Mem`, `syscall` is `Kernel`. A call brings the callee's
//! effects: the declared ones when it wrote an `effects` clause, else the ones inferred for it. A
//! function with no clause is not constrained (the clause is how a function opts into the check, so
//! the corpus that predates it keeps compiling); `effects []` declares it pure.

use crate::ast::*;
use crate::fork::{visit_block, Visit};
use std::collections::{BTreeSet, HashMap};

type Set = BTreeSet<String>;

fn primitive(name: &str) -> Option<&'static str> {
    if name.starts_with("peek") || name.starts_with("poke") {
        Some("Mem")
    } else if name == "syscall" {
        Some("Kernel")
    } else {
        None
    }
}

struct Calls {
    prim: Set,
    callees: Vec<String>,
}
impl Visit for Calls {
    fn expr(&mut self, e: &Expr, _line: u32) {
        if let Expr::Call(c, _) = e {
            if let Expr::Var(n) = c.as_ref() {
                match primitive(n) {
                    Some(p) => {
                        self.prim.insert(p.to_string());
                    }
                    None => self.callees.push(n.clone()),
                }
            }
        }
    }
}


/// The conflict lattice (RFC-0011 step 6): two effects conflict when they share a class and either
/// is on the whole class or both name the same resource. `Db(users)` and `Db(orders)` do not.
/// Effects without a resource label (`Log`, `Kernel`) are never compared: they keep the meaning
/// they had before resources existed, so the corpus that predates them compiles unchanged.
pub fn effects_conflict(a: &str, b: &str) -> bool {
    // (class, resource label without its mode, read-only?)
    let split = |e: &str| match e.split_once('(') {
        Some((c, r)) => {
            let r = r.trim_end_matches(')');
            match r.strip_suffix(":ro") {
                Some(base) => (c.to_string(), Some(base.to_string()), true),
                None => (c.to_string(), Some(r.to_string()), false),
            }
        }
        None => (e.to_string(), None, false),
    };
    let ((ca, ra, roa), (cb, rb, rob)) = (split(a), split(b));
    if ca != cb || (ra.is_none() && rb.is_none()) {
        return false;
    }
    // Two readers never conflict.
    if roa && rob {
        return false;
    }
    match (ra, rb) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

fn callee_of(e: &Expr) -> Option<String> {
    match e {
        Expr::Call(c, _) => match c.as_ref() {
            Expr::Var(n) => Some(n.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The threads that are live at the same time in one function: the peers of each `par`, and every
/// `spawn` of the function (a spawned thread lives until the function ends).
struct Peers {
    groups: Vec<Vec<String>>,
    spawns: Vec<String>,
}
impl Visit for Peers {
    fn stmt(&mut self, s: &Stmt, _line: u32) {
        match s {
            Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                self.groups.push(peers.iter().filter_map(callee_of).collect())
            }
            Stmt::Spawn(e) => self.spawns.extend(callee_of(e)),
            _ => {}
        }
    }
}

/// RFC-0011 step 4, attenuation: `let u = scope(c, "users")` narrows a capability to one resource. It
/// becomes `Cap__Class__users { token: c.token }`; `ptrcheck` then checks that `c` is a capability of
/// that class that is whole-class or already for that resource (E2606 otherwise). Handled where the
/// call is a `let`'s value, in the function body and in the bodies of `for`, `lock` and `arena`;
/// `split` is two `scope`s with different labels, which the lattice knows are disjoint.
pub fn lower_scopes(funcs: &mut [Function], structs: &mut Vec<StructDef>) -> Result<(), String> {
    fn block(b: &mut Block, env: &mut HashMap<String, String>, who: &str, made: &mut Vec<String>) -> Result<(), String> {
        for s in b.stmts.iter_mut() {
            match s {
                Stmt::Let { name, ty, value, .. } => {
                    let Expr::Call(callee, args) = value else { continue };
                    if matches!(callee.as_ref(), Expr::Var(n) if n == "readonly") {
                        let (1, Some(Expr::Var(src))) = (args.len(), args.first().map(|a| &a.value)) else {
                            return Err(format!("function `{who}`: `readonly` takes one capability variable: `readonly(c)` [E2605]"));
                        };
                        let Some(have) = env.get(src) else {
                            return Err(format!("function `{who}`: `readonly({src})` needs `{src}` to be a capability parameter or a `let` made by `scope` or `readonly` [E2605]"));
                        };
                        if have[5..].matches("__").count() == 0 {
                            return Err(format!("function `{who}`: `readonly({src})` needs a capability for one resource: narrow it first with `scope` [E2605]"));
                        }
                        let dest = if have.ends_with("__ro") { have.clone() } else { format!("{have}__ro") };
                        let src = src.clone();
                        *value = Expr::StructLit(dest.clone(), vec![("token".to_string(), Box::new(Expr::Field(Box::new(Expr::Var(src)), "token".to_string())))]);
                        *ty = Some(Type::Named(dest.clone()));
                        env.insert(name.clone(), dest.clone());
                        made.push(dest);
                        continue;
                    }
                    if !matches!(callee.as_ref(), Expr::Var(n) if n == "scope") {
                        continue;
                    }
                    let (Some(Expr::Var(src)), Some(Expr::Str(label))) =
                        (args.first().map(|a| &a.value), args.get(1).map(|a| &a.value))
                    else {
                        return Err(format!("function `{who}`: `scope` takes a capability variable and a resource name in quotes: `scope(c, \"users\")` [E2605]"));
                    };
                    if args.len() != 2 {
                        return Err(format!("function `{who}`: `scope` takes a capability variable and a resource name in quotes: `scope(c, \"users\")` [E2605]"));
                    }
                    let Some(have) = env.get(src) else {
                        return Err(format!("function `{who}`: `scope({src}, ..)` needs `{src}` to be a capability parameter or a `let` made by `scope` [E2605]"));
                    };
                    if label.is_empty() || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        return Err(format!("function `{who}`: a resource name is letters, digits and `_`: `scope({src}, \"users\")` [E2605]"));
                    }
                    let class = have[5..].split("__").next().unwrap_or("").to_string();
                    let dest = format!("Cap__{class}__{label}");
                    let src = src.clone();
                    *value = Expr::StructLit(dest.clone(), vec![("token".to_string(), Box::new(Expr::Field(Box::new(Expr::Var(src)), "token".to_string())))]);
                    *ty = Some(Type::Named(dest.clone()));
                    env.insert(name.clone(), dest.clone());
                    made.push(dest);
                }
                Stmt::For { body, .. } | Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => block(body, &mut env.clone(), who, made)?,
                _ => {}
            }
        }
        Ok(())
    }
    let mut made = Vec::new();
    for f in funcs.iter_mut() {
        let mut env: HashMap<String, String> = f
            .params
            .iter()
            .filter_map(|p| match &p.ty {
                Type::Named(n) if n.starts_with("Cap__") => Some((p.name.clone(), n.clone())),
                _ => None,
            })
            .collect();
        let who = f.name.clone();
        block(&mut f.body, &mut env, &who, &mut made)?;
    }
    for name in made {
        if !structs.iter().any(|d| d.name == name) {
            structs.push(StructDef {
                vis: Visibility::Pub,
                origin: crate::ast::Origin::default(),
                name,
                fields: vec![Param { name: "token".to_string(), ty: Type::Named("i64".to_string()) }],
            });
        }
    }
    Ok(())
}

/// What every function performs: the primitives in its body and the effects of everything it calls,
/// a callee's written `effects` clause standing for it, to a fixpoint over the call graph. A
/// function's own clause is not part of its entry; this is what its body does.
pub fn performed_effects(funcs: &[Function], externs: &[Signature]) -> HashMap<String, BTreeSet<String>> {
    infer(funcs, externs)
        .1
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

/// The written clauses (functions and externs) and the inferred sets of every function.
#[allow(clippy::type_complexity)]
fn infer<'a>(
    funcs: &'a [Function],
    externs: &'a [Signature],
) -> (HashMap<&'a str, &'a Vec<String>>, HashMap<&'a str, Set>) {
    let mut direct: HashMap<&str, Calls> = HashMap::new();
    for f in funcs {
        let mut c = Calls { prim: Set::new(), callees: Vec::new() };
        visit_block(&f.body, &mut c);
        direct.insert(f.name.as_str(), c);
    }
    let declared: HashMap<&str, &Vec<String>> = funcs
        .iter()
        .filter(|f| f.declares_effects)
        .map(|f| (f.name.as_str(), &f.effects))
        .chain(externs.iter().filter(|x| x.declares_effects).map(|x| (x.name.as_str(), &x.effects)))
        .collect();
    // Inferred sets, to a fixpoint (the lattice is finite: only names that appear get added).
    let mut inferred: HashMap<&str, Set> = direct.iter().map(|(k, v)| (*k, v.prim.clone())).collect();
    loop {
        let mut changed = false;
        for (name, c) in &direct {
            let mut add = Set::new();
            for callee in &c.callees {
                if let Some(d) = declared.get(callee.as_str()) {
                    add.extend(d.iter().cloned());
                } else if let Some(i) = inferred.get(callee.as_str()) {
                    add.extend(i.iter().cloned());
                }
            }
            let mine = inferred.get_mut(name).unwrap();
            for a in add {
                changed |= mine.insert(a);
            }
        }
        if !changed {
            break;
        }
    }
    (declared, inferred)
}

pub fn check_declared_effects(funcs: &[Function], externs: &[Signature]) -> Result<(), String> {
    let (declared, inferred) = infer(funcs, externs);
    let mut errors = Vec::new();
    for f in funcs.iter().filter(|f| f.declares_effects && !f.is_test) {
        let out: Vec<&String> = inferred[f.name.as_str()].iter().filter(|e| !f.effects.contains(e)).collect();
        if !out.is_empty() {
            let names: Vec<&str> = out.iter().map(|s| s.as_str()).collect();
            let shown = if f.effects.is_empty() { "`effects []` (pure)".to_string() } else { format!("`effects [{}]`", f.effects.join(", ")) };
            errors.push(format!(
                "function `{}` declares {shown} but performs {}: add them to its `effects` clause, or take the call out [E2601]",
                f.name,
                names.join(", ")
            ));
        }
    }
    // Step 3: the effect a function declares is an authority it must hold. `effects [Kernel]`
    // needs a `Cap[Kernel]` parameter: no capability in scope, no effect.
    for f in funcs.iter().filter(|f| f.declares_effects && !f.is_test && f.name != "main") {
        for e in &f.effects {
            // `Class(resource)` is held by `Cap[Class:resource]` or by the whole-class `Cap[Class]`;
            // `Class(resource:ro)` is also held by the writer's `Cap[Class:resource]`.
            let (class, want) = match e.split_once('(') {
                Some((c, r)) => (c, format!("{c}:{}", r.trim_end_matches(')'))),
                None => (e.as_str(), e.clone()),
            };
            let held = f.params.iter().any(|p| match &p.ty {
                Type::Named(n) => match n.strip_prefix("Cap__") {
                    Some(c) => {
                        let have = c.replace("__", ":");
                        c == class || have == want || want.strip_suffix(":ro") == Some(have.as_str())
                    }
                    None => false,
                },
                _ => false,
            });
            if !held {
                errors.push(format!(
                    "function `{}` declares `effects [{e}]` but holds no `Cap[{want}]`: take one as a parameter, \
                     `fn {}(.., cap: Cap[{want}])` [E2602]",
                    f.name, f.name
                ));
            }
        }
    }
    // Step 6: threads that are live together must not conflict on a resource.
    let effects_of = |n: &str| -> Set {
        match declared.get(n) {
            Some(d) => d.iter().cloned().collect(),
            None => inferred.get(n).cloned().unwrap_or_default(),
        }
    };
    for f in funcs.iter().filter(|f| !f.is_test) {
        let mut p = Peers { groups: Vec::new(), spawns: Vec::new() };
        visit_block(&f.body, &mut p);
        let mut live: Vec<Vec<String>> = p.groups;
        live.push(p.spawns);
        for group in &live {
            for i in 0..group.len() {
                for j in (i + 1)..group.len() {
                    let (ea, eb) = (effects_of(&group[i]), effects_of(&group[j]));
                    for x in &ea {
                        for y in &eb {
                            if effects_conflict(x, y) {
                                errors.push(format!(
                                    "function `{}` runs `{}` and `{}` at the same time, and they conflict on `{x}` / `{y}`: \
                                     give them capabilities for different resources, or run them one after the other [E2604]",
                                    f.name, group[i], group[j]
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

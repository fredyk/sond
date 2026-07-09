// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Reactivity (RFC-0019): `on change NAME(old, new) { .. }` and `on write NAME(old, new) { .. }`.
//!
//! The pass runs before every other check. Each watcher becomes an ordinary function of the program,
//! and each write to a watched variable becomes the write followed by a guarded call to those
//! functions, so codegen never sees a watch. A variable nobody watches is not touched.
//!
//! The rules of RFC-0019 section 4 are checked on the same walk. Refused: a write reachable from a
//! block of its own variable (directly, through calls, or through a cycle of variables); a mutable
//! pointer, view or slice of a watched variable (writes through it would not notify); an atomic on
//! one; a block that takes a lock its own write holds. Calls are followed by name, and a method call
//! `p.m()` is followed to every impl method named `m`: that may follow too much, never too little.

use crate::ast::{
    Arg, BinOp, Block, EnumDef, Expr, Function, Global, MatchArm, Param, Signature, Stmt,
    StructDef, Type, UnOp, Visibility, WatchKind, Watcher,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// What a watched variable is: a primitive (one word) or a struct, which is watched as a whole.
#[derive(Debug, Clone, PartialEq)]
enum Shape {
    Primitive,
    Struct(String),
}

/// The name of the function a watcher becomes. The `__` prefix keeps it out of the way of any
/// name a program writes; the index keeps two blocks on one variable apart.
fn watcher_fn_name(index: usize, var: &str) -> String {
    format!("__watch_{index}_{var}")
}

fn kind_word(kind: WatchKind) -> &'static str {
    match kind {
        WatchKind::Change => "change",
        WatchKind::Write => "write",
    }
}

/// The shape of a watched global, or why it cannot be watched (RFC-0019 section 2).
fn shape_of(g: &Global, structs: &[StructDef], enums: &[EnumDef], line: u32) -> Result<Shape, String> {
    let classify = |n: &str| -> Result<Shape, String> {
        if structs.iter().any(|s| s.name == n) {
            Ok(Shape::Struct(n.to_string()))
        } else if enums.iter().any(|e| e.name == n) {
            Err(format!(
                "at line {line}: `{}` is an enum: only a primitive or a struct can be watched",
                g.name
            ))
        } else {
            Ok(Shape::Primitive)
        }
    };
    if !g.mutable {
        return Err(format!(
            "at line {line}: `{}` is not a module-level `let mut`: only a mutable variable can be watched",
            g.name
        ));
    }
    if g.array_len.is_some() {
        return Err(format!(
            "at line {line}: `{}` is an array: only a primitive or a struct can be watched",
            g.name
        ));
    }
    match (&g.ty, &g.init) {
        (Some(Type::Named(n)), _) => classify(n.as_str()),
        (Some(_), _) => Err(format!(
            "at line {line}: `{}` is a pointer or a view: only a primitive or a struct can be watched",
            g.name
        )),
        (None, Expr::StructLit(n, _)) => classify(n.as_str()),
        (None, Expr::Int(_) | Expr::Bool(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Unary(..) | Expr::Binary(..) | Expr::Cast(..)) => {
            Ok(Shape::Primitive)
        }
        (None, _) => Err(format!(
            "at line {line}: give `{}` a type to watch it: `let mut {}: T = ...`",
            g.name, g.name
        )),
    }
}

/// The type a watcher's `old` and `new` have.
fn value_type(shape: &Shape) -> Type {
    match shape {
        Shape::Primitive => Type::Named("i64".to_string()),
        Shape::Struct(s) => Type::Named(s.clone()),
    }
}

/// The facts the walk gathers about one function.
#[derive(Debug, Default)]
struct FnFacts {
    /// Writes to watched variables, with the locks held lexically at each one.
    writes: Vec<(String, BTreeSet<String>)>,
    /// Calls to program functions, with the locks held lexically at each one.
    calls: Vec<(String, BTreeSet<String>)>,
    /// Locks this function takes itself.
    locks: BTreeSet<String>,
}

/// The walk over every function. It records the facts the rules need, and rewrites each write to a
/// watched variable into the write plus its guarded calls.
struct Walk<'a> {
    watchers: &'a [Watcher],
    shapes: &'a HashMap<String, Shape>,
    /// Watched variable -> the indices of its watchers, in source order.
    watched_by: &'a HashMap<String, Vec<usize>>,
    /// Parameter types by function name, for every program function and extern.
    sigs: &'a HashMap<String, Vec<Type>>,
    /// Impl method name -> the full names of every impl method with that name.
    methods: &'a HashMap<String, Vec<String>>,
    fn_names: &'a HashSet<String>,
    cur: String,
    /// The source line of the statement being walked, for the errors it reports.
    line: u32,
    held: Vec<String>,
    /// Names bound in the current function so far, innermost last. A local or a parameter shadows
    /// a global of the same name, so it is not the watched variable.
    locals: Vec<String>,
    /// Names the current function may not assign: `old` and `new` in a watcher's block.
    readonly: Vec<String>,
    counter: usize,
    facts: BTreeMap<String, FnFacts>,
    errors: Vec<String>,
}

impl Walk<'_> {
    fn refuse(&mut self, msg: String) {
        self.errors.push(format!("at line {}: {msg}", self.line));
    }

    fn is_watched(&self, name: &str) -> bool {
        self.watched_by.contains_key(name) && !self.locals.iter().any(|l| l == name)
    }

    fn held_now(&self) -> BTreeSet<String> {
        self.held.iter().cloned().collect()
    }

    fn fact(&mut self) -> &mut FnFacts {
        let cur = self.cur.clone();
        self.facts.entry(cur).or_default()
    }

    fn check_readonly(&mut self, target: &Expr) {
        if let Some(root) = root_var(target).map(str::to_string)
            && self.readonly.iter().any(|r| *r == root)
        {
            self.refuse(format!(
                "`{root}` is read-only in its on change / on write block: the block sees the old and the new value and cannot change them"
            ));
        }
    }

    /// A watched variable handed out as a mutable pointer or a view, to a parameter that takes one,
    /// would be written behind the watch.
    fn check_hazard(&mut self, param: Option<&Type>, arg: &Expr) {
        if let (Some(Type::Ptr(_) | Type::View(..)), Expr::Var(v)) = (param, arg)
            && self.is_watched(v)
        {
            let v = v.clone();
            self.refuse(format!(
                "`{v}` is passed as a mutable pointer or view: a write through it would not notify its on change / on write blocks"
            ));
        }
    }

    fn fn_body(&mut self, f: &mut Function, readonly: Vec<String>) {
        self.cur = f.name.clone();
        self.held.clear();
        self.locals = f.params.iter().map(|p| p.name.clone()).collect();
        self.readonly = readonly;
        self.fact();
        self.block(&mut f.body);
    }

    fn block(&mut self, b: &mut Block) {
        let mark = self.locals.len();
        let stmts = std::mem::take(&mut b.stmts);
        let lines = std::mem::take(&mut b.stmt_lines);
        let n = stmts.len();
        let mut out = Vec::with_capacity(n);
        let mut out_lines = Vec::with_capacity(n);
        for (i, s) in stmts.into_iter().enumerate() {
            let line = lines.get(i).copied().unwrap_or(0);
            self.line = line;
            match s {
                Stmt::Assign { mut target, mut value } => {
                    self.check_readonly(&target);
                    match root_var(&target).map(str::to_string) {
                        Some(var) if self.is_watched(&var) => {
                            for st in self.watched_assign(target, value, &var, line) {
                                out.push(st);
                                out_lines.push(line);
                            }
                        }
                        _ => {
                            self.expr(&mut target);
                            self.expr(&mut value);
                            out.push(Stmt::Assign { target, value });
                            out_lines.push(line);
                        }
                    }
                }
                mut other => {
                    self.stmt(&mut other);
                    out.push(other);
                    out_lines.push(line);
                }
            }
        }
        // A block with a tail parks one line for the tail: keep it, as it was.
        if lines.len() > n {
            out_lines.extend_from_slice(&lines[n..]);
        }
        b.stmts = out;
        b.stmt_lines = out_lines;
        if let Some(t) = b.tail.as_deref_mut() {
            self.expr(t);
        }
        self.locals.truncate(mark);
    }

    /// The write `target = value` to a watched variable, as the statements that replace it: the old
    /// value is copied, then the write happens, then each watcher's call follows in source order.
    fn watched_assign(&mut self, mut target: Expr, mut value: Expr, var: &str, line: u32) -> Vec<Stmt> {
        self.expr(&mut value);
        self.expr(&mut target);
        let held = self.held_now();
        self.fact().writes.push((var.to_string(), held));

        let shape = self.shapes.get(var).cloned().unwrap_or(Shape::Primitive);
        let k = self.counter;
        self.counter += 1;
        let old = format!("__watch_old_{k}");
        let mut out = vec![Stmt::Let {
            mutable: false,
            name: old.clone(),
            ty: match &shape {
                Shape::Primitive => None,
                Shape::Struct(s) => Some(Type::Named(s.clone())),
            },
            value: Expr::Var(var.to_string()),
            array_len: None,
            refinement: Vec::new(),
        }];
        out.push(Stmt::Assign { target, value });

        let indices = self.watched_by.get(var).cloned().unwrap_or_default();
        for i in indices {
            let w = &self.watchers[i];
            let call = Expr::Call(
                Box::new(Expr::Var(watcher_fn_name(i, var))),
                vec![arg(Expr::Var(old.clone())), arg(Expr::Var(var.to_string()))],
            );
            match w.kind {
                WatchKind::Write => out.push(Stmt::Expr(call)),
                WatchKind::Change => {
                    let guard = match &shape {
                        Shape::Primitive => Expr::Binary(
                            BinOp::Ne,
                            Box::new(Expr::Var(old.clone())),
                            Box::new(Expr::Var(var.to_string())),
                        ),
                        Shape::Struct(s) => Expr::Unary(
                            UnOp::Not,
                            Box::new(Expr::Call(
                                Box::new(Expr::Var(format!("{s}_equals"))),
                                vec![arg(Expr::Var(var.to_string())), arg(Expr::Var(old.clone()))],
                            )),
                        ),
                    };
                    out.push(Stmt::Expr(Expr::If {
                        cond: Box::new(guard),
                        then_branch: Box::new(Block {
                            stmts: vec![Stmt::Expr(call)],
                            tail: None,
                            stmt_lines: vec![line],
                        }),
                        else_branch: None,
                    }));
                }
            }
        }
        out
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.expr(value);
                self.locals.push(name.clone());
            }
            // Assignments never reach here: `Walk::block` takes them.
            Stmt::Assign { .. } => {}
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expr(e);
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
                for i in invariant.iter_mut() {
                    self.expr(i);
                }
                self.block(body);
            }
            Stmt::Break | Stmt::Continue => {}
            Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e),
            Stmt::Par(peers) => {
                for p in peers.iter_mut() {
                    self.expr(p);
                }
            }
            Stmt::ParLet { names, peers, .. } => {
                for p in peers.iter_mut() {
                    self.expr(p);
                }
                self.locals.extend(names.iter().cloned());
            }
            Stmt::ParReduce { name, peers, .. } => {
                for p in peers.iter_mut() {
                    self.expr(p);
                }
                self.locals.push(name.clone());
            }
            Stmt::GraphLet {
                name,
                nodes,
                yield_expr,
                ..
            } => {
                for (n, e) in nodes.iter_mut() {
                    self.expr(e);
                    self.locals.push(n.clone());
                }
                self.expr(yield_expr);
                self.locals.push(name.clone());
            }
            Stmt::Lock { name, body } => {
                let name = name.clone();
                self.fact().locks.insert(name.clone());
                self.held.push(name);
                self.block(body);
                self.held.pop();
            }
            Stmt::Arena { name, body } => {
                let mark = self.locals.len();
                self.locals.push(name.clone());
                self.block(body);
                self.locals.truncate(mark);
            }
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
            Expr::Call(callee, args) => {
                match callee.as_mut() {
                    Expr::Var(name) => {
                        let name = name.clone();
                        if name == "atomic_add64" || name == "atomic_cas64" {
                            let watched: Vec<String> = args
                                .iter()
                                .filter_map(|a| match &a.value {
                                    Expr::Var(v) if self.is_watched(v) => Some(v.clone()),
                                    _ => None,
                                })
                                .collect();
                            for v in watched {
                                self.refuse(format!(
                                    "`{name}` on the watched `{v}` is refused: its old and new values could not be reported"
                                ));
                            }
                        }
                        if name == "addr_of"
                            && let Some(Arg { value: Expr::Var(v), .. }) = args.first()
                            && self.is_watched(v)
                        {
                            let v = v.clone();
                            self.refuse(format!(
                                "`addr_of({v})` takes the address of a watched variable: a write through it would not notify"
                            ));
                        }
                        if self.fn_names.contains(&name) {
                            let held = self.held_now();
                            self.fact().calls.push((name.clone(), held));
                        }
                        if let Some(ps) = self.sigs.get(&name).cloned() {
                            for (i, a) in args.iter().enumerate() {
                                self.check_hazard(ps.get(i), &a.value);
                            }
                        }
                    }
                    Expr::Field(recv, m) => {
                        self.expr(recv);
                        let m = m.clone();
                        let candidates = self.methods.get(&m).cloned().unwrap_or_default();
                        let held = self.held_now();
                        for full in candidates {
                            self.fact().calls.push((full.clone(), held.clone()));
                            if let Some(ps) = self.sigs.get(&full).cloned() {
                                self.check_hazard(ps.first(), &**recv);
                                for (i, a) in args.iter().enumerate() {
                                    self.check_hazard(ps.get(i + 1), &a.value);
                                }
                            }
                        }
                    }
                    other => self.expr(other),
                }
                for a in args.iter_mut() {
                    self.expr(&mut a.value);
                }
            }
            Expr::Field(inner, _) | Expr::Unary(_, inner) | Expr::Cast(inner, _) => self.expr(inner),
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::SliceRange(base, lo, hi) => {
                if let Expr::Var(v) = base.as_ref()
                    && self.is_watched(v)
                {
                    let v = v.clone();
                    self.refuse(format!(
                        "a slice of the watched `{v}` is refused: a write through it would not notify"
                    ));
                }
                self.expr(base);
                if let Some(l) = lo {
                    self.expr(l);
                }
                if let Some(h) = hi {
                    self.expr(h);
                }
            }
            Expr::List(items) => {
                for i in items.iter_mut() {
                    self.expr(i);
                }
            }
            Expr::StructLit(_, fields) => {
                for (_, v) in fields.iter_mut() {
                    self.expr(v);
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(b) = else_branch {
                    self.block(b);
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for MatchArm { binding, body, .. } in arms.iter_mut() {
                    let mark = self.locals.len();
                    if let Some(b) = binding {
                        self.locals.push(b.clone());
                    }
                    self.block(body);
                    self.locals.truncate(mark);
                }
            }
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
}

/// The variable at the root of an assignment target: `x` for `x`, and for `x.f.g` too.
fn root_var(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(v) => Some(v),
        Expr::Field(inner, _) => root_var(inner),
        _ => None,
    }
}

fn arg(value: Expr) -> Arg {
    Arg { name: None, value }
}

/// Impl method name -> the full names of the program's impl methods with that name. An impl method
/// is a function whose first parameter is `self`, named `Type_m` by the parser.
fn method_table(funcs: &[Function]) -> HashMap<String, Vec<String>> {
    let mut table: HashMap<String, Vec<String>> = HashMap::new();
    for f in funcs {
        let Some(first) = f.params.first().filter(|p| p.name == "self") else {
            continue;
        };
        let ty = match &first.ty {
            Type::Named(t) => t.as_str(),
            Type::Ptr(inner) => match inner.as_ref() {
                Type::Named(t) => t.as_str(),
                _ => continue,
            },
            _ => continue,
        };
        if let Some(m) = f.name.strip_prefix(&format!("{ty}_")) {
            table.entry(m.to_string()).or_default().push(f.name.clone());
        }
    }
    table
}

/// Every function reachable from `start` through calls, `start` included.
fn reach(facts: &BTreeMap<String, FnFacts>, start: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start.to_string()];
    while let Some(f) = stack.pop() {
        if !seen.insert(f.clone()) {
            continue;
        }
        if let Some(ff) = facts.get(&f) {
            stack.extend(ff.calls.iter().map(|(c, _)| c.clone()));
        }
    }
    seen
}

/// The locks a function may run under: those held at each call of it, and, through its callers,
/// those their callers held. A fixed point over the call graph.
fn entry_locks(facts: &BTreeMap<String, FnFacts>) -> BTreeMap<String, BTreeSet<String>> {
    let mut entry: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    loop {
        let mut changed = false;
        for (caller, ff) in facts {
            let inherited = entry.get(caller).cloned().unwrap_or_default();
            for (callee, held) in &ff.calls {
                let slot = entry.entry(callee.clone()).or_default();
                let before = slot.len();
                slot.extend(held.iter().chain(inherited.iter()).cloned());
                changed |= slot.len() != before;
            }
        }
        if !changed {
            return entry;
        }
    }
}

/// A cycle among the watched variables that notify each other, as the path that closes it.
fn find_cycle(
    v: &str,
    edges: &BTreeMap<String, BTreeSet<String>>,
    path: &mut Vec<String>,
    done: &mut BTreeSet<String>,
) -> Option<Vec<String>> {
    if let Some(pos) = path.iter().position(|p| p == v) {
        let mut cycle = path[pos..].to_vec();
        cycle.push(v.to_string());
        return Some(cycle);
    }
    if done.contains(v) {
        return None;
    }
    path.push(v.to_string());
    for next in edges.get(v).into_iter().flatten() {
        if let Some(c) = find_cycle(next, edges, path, done) {
            return Some(c);
        }
    }
    path.pop();
    done.insert(v.to_string());
    None
}

/// Lowers the watchers of a program (RFC-0019). Does nothing when there are none. Otherwise each
/// watcher becomes a function of the program and each write to a watched variable calls them; a
/// program that breaks section 4 is refused.
pub fn lower_watchers(
    funcs: &mut Vec<Function>,
    globals: &[Global],
    structs: &[StructDef],
    enums: &[EnumDef],
    externs: &[Signature],
    watchers: &[Watcher],
) -> Result<(), String> {
    if watchers.is_empty() {
        return Ok(());
    }
    let mut shapes: HashMap<String, Shape> = HashMap::new();
    let mut watched_by: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, w) in watchers.iter().enumerate() {
        let kind = kind_word(w.kind);
        let Some(g) = globals.iter().find(|g| g.name == w.name) else {
            return Err(format!(
                "at line {}: on {kind} `{}`: no module-level variable has that name",
                w.line, w.name
            ));
        };
        let shape = shape_of(g, structs, enums, w.line)?;
        if w.old == w.new {
            return Err(format!(
                "at line {}: on {kind} `{}` names its old and its new value alike (`{}`)",
                w.line, w.name, w.old
            ));
        }
        if let (WatchKind::Change, Shape::Struct(s)) = (w.kind, &shape) {
            let has_equals = funcs.iter().any(|f| {
                f.name == format!("{s}_equals")
                    && f.params.len() == 2
                    && f.params[0].name == "self"
            });
            if !has_equals {
                return Err(format!(
                    "at line {}: on change `{}` needs `equals` in `impl {s}`, the method that says what changed: `fn equals(self, other: {s}) -> bool`",
                    w.line, w.name
                ));
            }
        }
        shapes.insert(w.name.clone(), shape);
        watched_by.entry(w.name.clone()).or_default().push(i);
    }

    // Each watcher becomes a function: its parameters are `old` and `new`, its body the block.
    let n_orig = funcs.len();
    let mut generated: Vec<Function> = watchers
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let ty = value_type(&shapes[&w.name]);
            Function {
                vis: Visibility::Priv,
                name: watcher_fn_name(i, &w.name),
                params: vec![
                    Param {
                        name: w.old.clone(),
                        ty: ty.clone(),
                    },
                    Param {
                        name: w.new.clone(),
                        ty,
                    },
                ],
                body: w.body.clone(),
                ..Default::default()
            }
        })
        .collect();
    funcs.append(&mut generated);

    let mut sigs: HashMap<String, Vec<Type>> = HashMap::new();
    for f in funcs.iter() {
        sigs.insert(f.name.clone(), f.params.iter().map(|p| p.ty.clone()).collect());
    }
    for e in externs {
        sigs.insert(e.name.clone(), e.params.iter().map(|p| p.ty.clone()).collect());
    }
    let fn_names: HashSet<String> = funcs.iter().map(|f| f.name.clone()).collect();
    let methods = method_table(funcs);

    let mut walk = Walk {
        watchers,
        shapes: &shapes,
        watched_by: &watched_by,
        sigs: &sigs,
        methods: &methods,
        fn_names: &fn_names,
        cur: String::new(),
        line: 0,
        held: Vec::new(),
        locals: Vec::new(),
        readonly: Vec::new(),
        counter: 0,
        facts: BTreeMap::new(),
        errors: Vec::new(),
    };
    for (idx, f) in funcs.iter_mut().enumerate() {
        let readonly = match idx.checked_sub(n_orig) {
            Some(w) => vec![watchers[w].old.clone(), watchers[w].new.clone()],
            None => Vec::new(),
        };
        walk.fn_body(f, readonly);
    }
    if let Some(e) = walk.errors.first() {
        return Err(e.clone());
    }
    let facts = walk.facts;
    let entry = entry_locks(&facts);

    // Section 4, rules 1 and 3, per watcher: what its block reaches, and the locks it takes.
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut line_of: HashMap<&str, u32> = HashMap::new();
    for (i, w) in watchers.iter().enumerate() {
        line_of.entry(w.name.as_str()).or_insert(w.line);
        let block = watcher_fn_name(i, &w.name);
        let kind = kind_word(w.kind);
        let mut writes: BTreeSet<String> = BTreeSet::new();
        let mut taken: BTreeSet<String> = BTreeSet::new();
        for g in reach(&facts, &block) {
            if let Some(ff) = facts.get(&g) {
                writes.extend(ff.writes.iter().map(|(v, _)| v.clone()));
                taken.extend(ff.locks.iter().cloned());
            }
        }
        if writes.contains(&w.name) {
            return Err(format!(
                "at line {}: the block of on {kind} `{}` writes `{}`, the variable it watches, directly or through a call: it would notify itself",
                w.line, w.name, w.name
            ));
        }
        edges
            .entry(w.name.clone())
            .or_default()
            .extend(writes.into_iter().filter(|v| watched_by.contains_key(v)));

        let mut held_at_write: BTreeSet<String> = BTreeSet::new();
        for (g, ff) in &facts {
            for (v, held) in &ff.writes {
                if *v == w.name {
                    held_at_write.extend(held.iter().cloned());
                    held_at_write.extend(entry.get(g).into_iter().flatten().cloned());
                }
            }
        }
        if let Some(lock) = taken.intersection(&held_at_write).next() {
            return Err(format!(
                "at line {}: the block of on {kind} `{}` takes lock `{lock}`, which is held when `{}` is written: the block runs under that lock, so it would deadlock",
                w.line, w.name, w.name
            ));
        }
    }

    // Rule 1 across variables: a cycle of watched variables that notify each other.
    let mut done = BTreeSet::new();
    for v in edges.keys() {
        if let Some(cycle) = find_cycle(v, &edges, &mut Vec::new(), &mut done) {
            let line = line_of.get(cycle[0].as_str()).copied().unwrap_or(0);
            return Err(format!(
                "at line {line}: watched variables notify each other in a cycle: {}",
                cycle.join(" -> ")
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    /// Runs the whole pipeline `sondc` runs, on `src`.
    fn pipeline(src: &str) -> Result<(), String> {
        let (toks, lines, _) = crate::lexer::tokenize_located(src);
        let mut p = Parser::with_lines(toks, lines);
        let mut funcs = p.parse_program();
        let mut globals = p.take_globals();
        let mut structs = p.take_structs();
        let enums = p.take_enums();
        let externs = p.take_externs();
        let watchers = p.take_watchers();
        let linear_kinds = p.take_linear_kinds();
        crate::lower_program(
            &mut funcs,
            &mut globals,
            &mut structs,
            &enums,
            &externs,
            &watchers,
            &linear_kinds,
            "host",
        )
        .map(|_| ())
    }

    fn accepted(src: &str) {
        if let Err(e) = pipeline(src) {
            panic!("this must compile, but it was refused with `{e}`:\n{src}");
        }
    }

    fn rejected(src: &str) -> String {
        match pipeline(src) {
            Ok(()) => panic!("this must be a compile error, but it passed:\n{src}"),
            Err(e) => e,
        }
    }

    #[test]
    fn watch_on_change_of_a_primitive_compiles() {
        accepted(
            "let mut stock = 10\n\
             on change stock(old, new) { print_int(new) }\n\
             fn main() -> i64 { stock = stock - 7\n 0 }",
        );
    }

    #[test]
    fn watch_a_program_without_watchers_is_untouched() {
        accepted("let mut x = 1\nfn main() -> i64 { x = 2\n x }");
    }

    #[test]
    fn watch_names_a_variable_that_is_not_declared_is_refused() {
        let e = rejected("on change nope(old, new) { }\nfn main() -> i64 { 0 }");
        assert!(e.contains("nope"), "the error must name the variable: {e}");
    }

    #[test]
    fn watch_an_immutable_global_is_refused() {
        let e = rejected("let stock = 10\non change stock(old, new) { }\nfn main() -> i64 { 0 }");
        assert!(e.contains("stock"), "{e}");
    }

    #[test]
    fn watch_old_and_new_are_read_only() {
        let e = rejected(
            "let mut stock = 10\non change stock(old, new) { old = 3 }\nfn main() -> i64 { stock = 1\n 0 }",
        );
        assert!(e.contains("old"), "{e}");
    }

    #[test]
    fn watch_a_direct_self_trigger_is_refused() {
        let e = rejected(
            "let mut stock = 10\non change stock(old, new) { stock = stock + 1 }\nfn main() -> i64 { stock = 1\n 0 }",
        );
        assert!(e.contains("stock"), "{e}");
    }

    #[test]
    fn watch_a_self_trigger_through_a_call_is_refused() {
        let e = rejected(
            "let mut stock = 10\n\
             fn bump() -> i64 { stock = stock + 1\n 0 }\n\
             on change stock(old, new) { bump() }\n\
             fn main() -> i64 { stock = 1\n 0 }",
        );
        assert!(e.contains("stock"), "{e}");
    }

    #[test]
    fn watch_a_cycle_across_two_variables_is_refused() {
        let e = rejected(
            "let mut a = 0\nlet mut b = 0\n\
             on change a(old, new) { b = new }\n\
             on change b(old, new) { a = new }\n\
             fn main() -> i64 { a = 1\n 0 }",
        );
        assert!(e.contains("a") && e.contains("b"), "{e}");
    }

    #[test]
    fn watch_a_chain_across_two_variables_without_a_cycle_compiles() {
        accepted(
            "let mut a = 0\nlet mut b = 0\n\
             on change a(old, new) { b = new }\n\
             fn main() -> i64 { a = 1\n 0 }",
        );
    }

    #[test]
    fn watch_a_local_that_shadows_the_variable_does_not_trigger() {
        accepted(
            "let mut stock = 10\n\
             fn g() -> i64 { let mut stock = 1\n stock = 2\n 0 }\n\
             on change stock(old, new) { g() }\n\
             fn main() -> i64 { stock = 1\n 0 }",
        );
    }

    #[test]
    fn watch_taking_the_lock_the_write_holds_is_refused() {
        let e = rejected(
            "let mut stock = 10\nlet mut m = 0\n\
             on change stock(old, new) { lock (m) { print_int(new) } }\n\
             fn main() -> i64 { lock (m) { stock = 2 }\n 0 }",
        );
        assert!(e.contains("lock"), "{e}");
    }

    #[test]
    fn watch_taking_another_lock_compiles() {
        accepted(
            "let mut stock = 10\nlet mut m = 0\nlet mut other = 0\n\
             on change stock(old, new) { lock (other) { print_int(new) } }\n\
             fn main() -> i64 { lock (m) { stock = 2 }\n 0 }",
        );
    }

    #[test]
    fn watch_an_atomic_on_a_watched_variable_is_refused() {
        let e = rejected(
            "let mut stock = 10\non change stock(old, new) { }\n\
             fn main() -> i64 { atomic_add64(stock, 1)\n 0 }",
        );
        assert!(e.contains("atomic"), "{e}");
    }

    #[test]
    fn watch_a_mutable_pointer_to_a_watched_struct_is_refused() {
        let e = rejected(
            "struct Order { id: i64 }\n\
             let mut order = Order { id: 1 }\n\
             fn touch(o: *Order) -> i64 { o.id = 2\n 0 }\n\
             on write order(old, new) { }\n\
             fn main() -> i64 { touch(order) }",
        );
        assert!(e.contains("pointer"), "{e}");
    }

    #[test]
    fn watch_on_change_of_a_struct_without_equals_is_refused() {
        let e = rejected(
            "struct Order { id: i64, status: i64 }\n\
             let mut order = Order { id: 1, status: 0 }\n\
             on change order(old, new) { }\n\
             fn main() -> i64 { order.status = 2\n 0 }",
        );
        assert!(e.contains("equals"), "{e}");
    }

    #[test]
    fn watch_on_change_of_a_struct_with_equals_compiles() {
        accepted(
            "struct Order { id: i64, status: i64, seen_at: i64 }\n\
             impl Order {\n    fn equals(self, other: Order) -> bool {\n        self.id == other.id && self.status == other.status\n    }\n}\n\
             let mut order = Order { id: 1, status: 0, seen_at: 0 }\n\
             on change order(old, new) { print_int(new.status) }\n\
             fn main() -> i64 { order.seen_at = 99\n order.status = 2\n 0 }",
        );
    }

    #[test]
    fn watch_on_write_of_a_struct_needs_no_equals() {
        accepted(
            "struct Order { id: i64, status: i64 }\n\
             let mut order = Order { id: 1, status: 0 }\n\
             on write order(old, new) { print_int(new.status) }\n\
             fn main() -> i64 { order.status = 2\n 0 }",
        );
    }
}

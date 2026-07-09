// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0026 section 10, point 1: `free(p)`.
//!
//! The memory behind `let p: *T` with no value (the implicit allocation of section 8) is given back
//! with an explicit `free(p)`, and that pointer is a LINEAR owner in the sense of RFC-0013: on every
//! path it is either freed exactly once or handed on (returned, stored in a field, an index or a
//! global, sent, handed to `spawn`/`par`, or passed to a function that keeps it). Leaving its block
//! without either is a leak (E2511), a second `free` or a `free` of what was handed on is E2512, and
//! any use after the `free` is E2513. The rule binds only that form: a pointer from an explicit
//! `heap_alloc`, a parameter or a field may be freed, and is not counted.
//!
//! What the walk counts, per tracked pointer, is the SET of states it can be in at a point
//! (owned, freed, handed on): branches join by union, a loop body is walked twice from its entry so
//! the second turn sees what the first left, and `break`/`continue` carry their state to where they
//! go. Field reads and writes through the pointer, and passing it to a function that only uses it,
//! are uses, not transfers.
//!
//! `free(p)` itself is lowered here to `heap_free(p as *FreeBlock, size)` (`lib/x86_64/linux/heap.snd`)
//! with the size of the type `p` points at, so a freed block needs no header.

use crate::ast::*;
use crate::fork::{visit_block, Visit};
use crate::uninit_ptr::{escapes, scalar_size};
use std::collections::HashMap;

const LIVE: u8 = 1;
const FREED: u8 = 2;
const MOVED: u8 = 4;

/// The builtins that move a buffer or pointer into a channel.
const SENDS: [&str; 3] = ["send", "chan_send", "channel_send"];

/// For each function, which parameter positions take OWNERSHIP of the pointer passed there: the
/// function stores it, returns it, sends it, hands it to `spawn`/`par`, frees it, or passes it on to a
/// position that does (to a fixpoint).
pub fn owning_params(funcs: &[Function]) -> HashMap<String, Vec<bool>> {
    let mut own: HashMap<String, Vec<bool>> = funcs
        .iter()
        .map(|f| {
            let names: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
            let v = f
                .params
                .iter()
                .map(|p| matches!(p.ty, Type::Ptr(_)) && (escapes(&f.body, &p.name, &names) || frees(&f.body, &p.name)))
                .collect();
            (f.name.clone(), v)
        })
        .collect();
    loop {
        let mut changed = false;
        for f in funcs {
            for (i, p) in f.params.iter().enumerate() {
                if !matches!(p.ty, Type::Ptr(_)) || own[&f.name][i] {
                    continue;
                }
                if passed_to_owner(&f.body, &p.name, &own) {
                    own.get_mut(&f.name).unwrap()[i] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            return own;
        }
    }
}

fn bare(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(v) => Some(v),
        Expr::Cast(x, _) => bare(x),
        _ => None,
    }
}

fn is_free_of(e: &Expr, p: &str) -> bool {
    matches!(e, Expr::Call(c, args) if matches!(c.as_ref(), Expr::Var(n) if n == "free")
        && args.len() == 1 && bare(&args[0].value) == Some(p))
}

fn frees(body: &Block, p: &str) -> bool {
    struct F<'a>(&'a str, bool);
    impl Visit for F<'_> {
        fn expr(&mut self, e: &Expr, _line: u32) {
            if is_free_of(e, self.0) {
                self.1 = true;
            }
        }
    }
    let mut v = F(p, false);
    visit_block(body, &mut v);
    v.1
}

/// Whether `p` is passed, as itself, to a parameter position that takes ownership.
pub fn passed_to_owner(body: &Block, p: &str, own: &HashMap<String, Vec<bool>>) -> bool {
    struct O<'a> {
        p: &'a str,
        own: &'a HashMap<String, Vec<bool>>,
        hit: bool,
    }
    impl Visit for O<'_> {
        fn expr(&mut self, e: &Expr, _line: u32) {
            if let Expr::Call(c, args) = e
                && let Expr::Var(n) = c.as_ref()
                && let Some(pos) = self.own.get(n)
            {
                for (i, a) in args.iter().enumerate() {
                    if bare(&a.value) == Some(self.p) && pos.get(i) == Some(&true) {
                        self.hit = true;
                    }
                }
            }
        }
    }
    let mut v = O { p, own, hit: false };
    visit_block(body, &mut v);
    v.hit
}

#[derive(Clone, Copy)]
struct Own {
    mask: u8,
    bound: u32,
    freed: u32,
    moved: u32,
}

type State = HashMap<String, Own>;
type Flow = Option<State>;

fn join(a: Flow, b: Flow) -> Flow {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(mut a), Some(b)) => {
            for (k, v) in b {
                a.entry(k)
                    .and_modify(|o| {
                        o.mask |= v.mask;
                        o.freed = o.freed.max(v.freed);
                        o.moved = o.moved.max(v.moved);
                    })
                    .or_insert(v);
            }
            Some(a)
        }
    }
}

struct LoopCtx {
    depth: usize,
    breaks: Vec<Flow>,
    conts: Vec<Flow>,
}

struct Walk<'a> {
    fname: &'a str,
    own: &'a HashMap<String, Vec<bool>>,
    /// The pointee written at each tracked declaration, for the messages.
    ty: HashMap<String, String>,
    /// Tracked names declared in each open block, innermost last.
    scopes: Vec<Vec<String>>,
    loops: Vec<LoopCtx>,
}

/// Checks the pointers `found` (name, pointee) declared without a value in `f`.
pub fn check_function(f: &Function, found: &[(String, String)], own: &HashMap<String, Vec<bool>>) -> Result<(), String> {
    let mut w = Walk {
        fname: &f.name,
        own,
        ty: found.iter().cloned().collect(),
        scopes: Vec::new(),
        loops: Vec::new(),
    };
    w.block(&f.body, Some(State::new()))?;
    Ok(())
}

impl Walk<'_> {
    fn what(&self, name: &str) -> String {
        match self.ty.get(name) {
            Some(t) => format!("`let {name}: *{t}`"),
            None => format!("`{name}`"),
        }
    }

    fn leak(&self, name: &str, o: &Own, at: &str) -> String {
        format!(
            "function `{}`: `{name}` (bound at line {} by {}) owns heap memory that {at} without being freed or handed on: call `free({name})` when it is no longer needed, or hand it on (return it, store it in a field, send it, or pass it to a function that keeps it) on every path [E2511]",
            self.fname,
            o.bound,
            self.what(name)
        )
    }

    fn check_leaks<'n>(&self, names: impl Iterator<Item = &'n String>, st: &State, at: &str) -> Result<(), String> {
        for n in names {
            if let Some(o) = st.get(n)
                && o.mask & LIVE != 0
            {
                return Err(self.leak(n, o, at));
            }
        }
        Ok(())
    }

    fn tracked(&self, st: &State, e: &Expr) -> Option<String> {
        bare(e).filter(|v| st.contains_key(*v)).map(str::to_string)
    }

    fn use_of(&self, name: &str, line: u32, st: &State) -> Result<(), String> {
        let o = &st[name];
        if o.mask & FREED != 0 {
            return Err(format!(
                "function `{}`: `{name}` is used at line {line} after `free({name})` at line {}: its memory may already belong to another allocation; use it before the free, or free it later [E2513]",
                self.fname, o.freed
            ));
        }
        Ok(())
    }

    fn hand_on(&self, name: &str, line: u32, st: &mut State) -> Result<(), String> {
        self.use_of(name, line, st)?;
        let o = st.get_mut(name).unwrap();
        o.mask = MOVED;
        o.moved = line;
        Ok(())
    }

    fn free(&self, name: &str, line: u32, st: &mut State) -> Result<(), String> {
        let o = st[name];
        if o.mask & FREED != 0 {
            return Err(format!(
                "function `{}`: `{name}` is freed at line {line} and was already freed at line {}: a pointer from {} is freed exactly once [E2512]",
                self.fname,
                o.freed,
                self.what(name)
            ));
        }
        if o.mask & MOVED != 0 {
            return Err(format!(
                "function `{}`: `{name}` is freed at line {line} but was handed on at line {}: whoever received it owns it now; free it there, or do not hand it on [E2512]",
                self.fname, o.moved
            ));
        }
        let o = st.get_mut(name).unwrap();
        o.mask = FREED;
        o.freed = line;
        Ok(())
    }

    fn block(&mut self, b: &Block, mut st: Flow) -> Result<Flow, String> {
        self.scopes.push(Vec::new());
        for (i, s) in b.stmts.iter().enumerate() {
            if st.is_none() {
                break;
            }
            let line = b.stmt_lines.get(i).copied().unwrap_or(0);
            st = self.stmt(s, line, st)?;
        }
        if let (Some(t), Some(_)) = (&b.tail, &st) {
            let line = b.stmt_lines.last().copied().unwrap_or(0);
            st = self.handed_or_used(t, line, st)?;
        }
        let names = self.scopes.pop().unwrap();
        if let Some(s) = &mut st {
            self.check_leaks(names.iter(), s, "reaches the end of its block")?;
            for n in &names {
                s.remove(n);
            }
        }
        Ok(st)
    }

    /// `e` is a value that leaves where it stands (a returned value, a stored one, a block's tail):
    /// every tracked pointer it holds as itself is handed on; anything else in it is a use.
    fn handed_or_used(&mut self, e: &Expr, line: u32, st: Flow) -> Result<Flow, String> {
        let Some(mut s) = st else { return Ok(None) };
        match e {
            Expr::StructLit(_, fs) => {
                let mut st = Some(s);
                for (_, v) in fs {
                    st = self.handed_or_used(v, line, st)?;
                }
                Ok(st)
            }
            Expr::List(xs) => {
                let mut st = Some(s);
                for x in xs {
                    st = self.handed_or_used(x, line, st)?;
                }
                Ok(st)
            }
            _ => match self.tracked(&s, e) {
                Some(v) => {
                    self.hand_on(&v, line, &mut s)?;
                    Ok(Some(s))
                }
                None => self.expr(e, line, Some(s)),
            },
        }
    }

    fn stmt(&mut self, s: &Stmt, line: u32, st: Flow) -> Result<Flow, String> {
        match s {
            Stmt::Let { name, value, array_len, .. } => {
                let mut st = if array_len.is_some() || crate::uninit_ptr::is_marker(value) {
                    st
                } else if let Some(src) = st.as_ref().and_then(|s| self.tracked(s, value)) {
                    // `let q = p`: the new name owns the memory; `p` has handed it on.
                    let mut s = st.unwrap();
                    self.use_of(&src, line, &s)?;
                    let o = s[&src];
                    self.hand_on(&src, line, &mut s)?;
                    self.rebind(name, line, &mut s)?;
                    s.insert(name.clone(), Own { bound: line, ..o });
                    if let Some(t) = self.ty.get(&src).cloned() {
                        self.ty.insert(name.clone(), t);
                    }
                    self.scopes.last_mut().unwrap().push(name.clone());
                    return Ok(Some(s));
                } else {
                    self.handed_or_used(value, line, st)?
                };
                if let Some(s) = &mut st {
                    self.rebind(name, line, s)?;
                    if crate::uninit_ptr::is_marker(value) && self.ty.contains_key(name) {
                        s.insert(name.clone(), Own { mask: LIVE, bound: line, freed: 0, moved: 0 });
                        self.scopes.last_mut().unwrap().push(name.clone());
                    }
                }
                Ok(st)
            }
            Stmt::Assign { target, value } => {
                let Some(s0) = st else { return Ok(None) };
                if let Some(src) = self.tracked(&s0, value) {
                    let mut st = self.expr_target(target, line, Some(s0))?;
                    let Some(s) = &mut st else { return Ok(None) };
                    let o = s[&src];
                    self.hand_on(&src, line, s)?;
                    if let Expr::Var(v) = target
                        && s.contains_key(v)
                    {
                        // A tracked name takes over the memory it is given.
                        self.rebind(v, line, s)?;
                        s.insert(v.clone(), o);
                        if let Some(t) = self.ty.get(&src).cloned() {
                            self.ty.insert(v.clone(), t);
                        }
                    }
                    return Ok(st);
                }
                let st = self.handed_or_used(value, line, Some(s0))?;
                let mut st = self.expr_target(target, line, st)?;
                if let (Expr::Var(v), Some(s)) = (target, &mut st)
                    && s.contains_key(v)
                {
                    // The name now holds something else: what it owned is lost unless it was settled.
                    self.rebind(v, line, s)?;
                }
                Ok(st)
            }
            Stmt::Return(value) => {
                let st = match value {
                    Some(e) => self.handed_or_used(e, line, st)?,
                    None => st,
                };
                if let Some(s) = &st {
                    self.check_leaks(s.keys(), s, &format!("abandons at the `return` of line {line}"))?;
                }
                Ok(None)
            }
            Stmt::Expr(e) => self.expr(e, line, st),
            Stmt::Spawn(e) => self.peers(std::slice::from_ref(e), line, st),
            Stmt::Par(es) | Stmt::ParLet { peers: es, .. } | Stmt::ParReduce { peers: es, .. } => self.peers(es, line, st),
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                let mut st = st;
                for (_, e) in nodes {
                    st = self.expr(e, line, st)?;
                }
                self.expr(yield_expr, line, st)
            }
            Stmt::For { cond, body, .. } => self.for_loop(cond.as_ref(), body, line, st),
            Stmt::Break | Stmt::Continue => {
                let Some(mut out) = st else { return Ok(None) };
                let Some(depth) = self.loops.last().map(|l| l.depth) else { return Ok(None) };
                let inner: Vec<String> = self.scopes[depth..].iter().flatten().cloned().collect();
                self.check_leaks(inner.iter(), &out, &format!("leaves its loop at line {line}"))?;
                for n in &inner {
                    out.remove(n);
                }
                let ctx = self.loops.last_mut().unwrap();
                if matches!(s, Stmt::Break) {
                    ctx.breaks.push(Some(out));
                } else {
                    ctx.conts.push(Some(out));
                }
                Ok(None)
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body, st),
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    /// `name` is bound or assigned anew: what it owned until now must have been settled.
    fn rebind(&self, name: &str, line: u32, st: &mut State) -> Result<(), String> {
        if let Some(o) = st.get(name)
            && o.mask & LIVE != 0
        {
            return Err(self.leak(name, o, &format!("loses when `{name}` is given another value at line {line}")));
        }
        st.remove(name);
        Ok(())
    }

    /// The target of an assignment: `p.x = ..` and `p[i] = ..` use `p`; a bare name is not read.
    fn expr_target(&mut self, target: &Expr, line: u32, st: Flow) -> Result<Flow, String> {
        match target {
            Expr::Var(_) => Ok(st),
            _ => self.expr(target, line, st),
        }
    }

    /// The peers of `spawn`/`par`: a tracked pointer named in them is handed to the other thread.
    fn peers(&mut self, es: &[Expr], line: u32, st: Flow) -> Result<Flow, String> {
        let Some(mut s) = st else { return Ok(None) };
        let names: Vec<String> = s.keys().cloned().collect();
        for n in names {
            if es.iter().any(|e| crate::uninit_ptr::mentions(e, &n)) {
                self.hand_on(&n, line, &mut s)?;
            }
        }
        Ok(Some(s))
    }

    fn for_loop(&mut self, cond: Option<&Expr>, body: &Block, line: u32, st: Flow) -> Result<Flow, String> {
        let depth = self.scopes.len();
        let mut entry = st;
        let mut exits: Flow = None;
        // Two turns: the second starts from everything the first can leave behind, so a `free` of an
        // outer pointer inside the body meets the pointer it already freed.
        for _ in 0..2 {
            let mut s = entry.clone();
            if let Some(c) = cond {
                s = self.expr(c, line, s)?;
                exits = join(exits, s.clone());
            }
            self.loops.push(LoopCtx { depth, breaks: Vec::new(), conts: Vec::new() });
            let out = self.block(body, s);
            let ctx = self.loops.pop().unwrap();
            let out = out?;
            for b in ctx.breaks {
                exits = join(exits, b);
            }
            entry = join(entry, out);
            for c in ctx.conts {
                entry = join(entry, c);
            }
        }
        Ok(exits)
    }

    fn expr(&mut self, e: &Expr, line: u32, st: Flow) -> Result<Flow, String> {
        let Some(mut s) = st else { return Ok(None) };
        match e {
            Expr::Var(v) => {
                if s.contains_key(v) {
                    self.use_of(v, line, &s)?;
                }
                Ok(Some(s))
            }
            Expr::Call(callee, args) => {
                if let Expr::Var(n) = callee.as_ref() {
                    if n == "free" && args.len() == 1
                        && let Some(v) = self.tracked(&s, &args[0].value)
                    {
                        self.free(&v, line, &mut s)?;
                        return Ok(Some(s));
                    }
                    let own = self.own;
                    let pos = own.get(n);
                    let sends = SENDS.contains(&n.as_str());
                    let mut st = Some(s);
                    for (i, a) in args.iter().enumerate() {
                        let Some(mut s) = st else { return Ok(None) };
                        let takes = sends || pos.is_some_and(|p| p.get(i) == Some(&true));
                        match self.tracked(&s, &a.value) {
                            Some(v) if takes => {
                                self.hand_on(&v, line, &mut s)?;
                                st = Some(s);
                            }
                            _ => st = self.expr(&a.value, line, Some(s))?,
                        }
                    }
                    return Ok(st);
                }
                let mut st = self.expr(callee, line, Some(s))?;
                for a in args {
                    st = self.expr(&a.value, line, st)?;
                }
                Ok(st)
            }
            Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => self.expr(x, line, Some(s)),
            Expr::Binary(_, a, b) | Expr::Index(a, b) => {
                let st = self.expr(a, line, Some(s))?;
                self.expr(b, line, st)
            }
            Expr::List(xs) => {
                let mut st = Some(s);
                for x in xs {
                    st = self.expr(x, line, st)?;
                }
                Ok(st)
            }
            Expr::StructLit(_, fs) => {
                let mut st = Some(s);
                for (_, x) in fs {
                    st = self.expr(x, line, st)?;
                }
                Ok(st)
            }
            Expr::SliceRange(b, lo, hi) => {
                let mut st = self.expr(b, line, Some(s))?;
                for x in lo.iter().chain(hi.iter()) {
                    st = self.expr(x, line, st)?;
                }
                Ok(st)
            }
            Expr::If { cond, then_branch, else_branch } => {
                let st = self.expr(cond, line, Some(s))?;
                let t = self.block(then_branch, st.clone())?;
                let e = match else_branch {
                    Some(b) => self.block(b, st)?,
                    None => st,
                };
                Ok(join(t, e))
            }
            Expr::Match { scrutinee, arms } => {
                let st = self.expr(scrutinee, line, Some(s))?;
                if arms.is_empty() {
                    return Ok(st);
                }
                let mut out = None;
                for a in arms {
                    let r = self.block(&a.body, st.clone())?;
                    out = join(out, r);
                }
                Ok(out)
            }
            Expr::Fork { body, .. } => {
                // The child runs the body in its own copy of the memory and exits at its end; the
                // parent goes on with the state it had.
                self.block(body, Some(s.clone()))?;
                Ok(Some(s))
            }
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) => Ok(Some(s)),
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
}

// -- lowering `free(p)` ------------------------------------------------------------------------

fn pointee(t: &Type) -> Option<String> {
    match t {
        Type::Ptr(inner) => match inner.as_ref() {
            Type::Named(n) => Some(n.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn let_types(b: &Block, out: &mut HashMap<String, String>) {
    struct L<'a>(&'a mut HashMap<String, String>);
    impl Visit for L<'_> {
        fn stmt(&mut self, s: &Stmt, _line: u32) {
            if let Stmt::Let { name, ty, value, .. } = s {
                let t = ty.as_ref().and_then(pointee).or_else(|| match value {
                    Expr::Cast(_, t) => pointee(t),
                    _ => None,
                });
                if let Some(t) = t {
                    self.0.insert(name.clone(), t);
                }
            }
        }
    }
    visit_block(b, &mut L(out));
}

fn map_block(b: &mut Block, f: &mut dyn FnMut(&mut Expr) -> Result<(), String>) -> Result<(), String> {
    for s in b.stmts.iter_mut() {
        match s {
            Stmt::Let { value, .. } => map_expr(value, f)?,
            Stmt::Assign { target, value } => {
                map_expr(target, f)?;
                map_expr(value, f)?;
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => map_expr(e, f)?,
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
            Stmt::Par(es) | Stmt::ParLet { peers: es, .. } | Stmt::ParReduce { peers: es, .. } => {
                for e in es {
                    map_expr(e, f)?;
                }
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes {
                    map_expr(e, f)?;
                }
                map_expr(yield_expr, f)?;
            }
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    map_expr(c, f)?;
                }
                map_block(body, f)?;
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => map_block(body, f)?,
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
    if let Some(t) = &mut b.tail {
        map_expr(t, f)?;
    }
    Ok(())
}

fn map_expr(e: &mut Expr, f: &mut dyn FnMut(&mut Expr) -> Result<(), String>) -> Result<(), String> {
    match e {
        Expr::Call(c, args) => {
            map_expr(c, f)?;
            for a in args {
                map_expr(&mut a.value, f)?;
            }
        }
        Expr::Field(x, _) | Expr::Unary(_, x) | Expr::Cast(x, _) => map_expr(x, f)?,
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            map_expr(a, f)?;
            map_expr(b, f)?;
        }
        Expr::List(xs) => {
            for x in xs {
                map_expr(x, f)?;
            }
        }
        Expr::StructLit(_, fs) => {
            for (_, x) in fs {
                map_expr(x, f)?;
            }
        }
        Expr::SliceRange(b, lo, hi) => {
            map_expr(b, f)?;
            if let Some(x) = lo {
                map_expr(x, f)?;
            }
            if let Some(x) = hi {
                map_expr(x, f)?;
            }
        }
        Expr::If { cond, then_branch, else_branch } => {
            map_expr(cond, f)?;
            map_block(then_branch, f)?;
            if let Some(b) = else_branch {
                map_block(b, f)?;
            }
        }
        Expr::Match { scrutinee, arms } => {
            map_expr(scrutinee, f)?;
            for a in arms {
                map_block(&mut a.body, f)?;
            }
        }
        Expr::Fork { body, .. } => map_block(body, f)?,
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
        Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
    f(e)
}

/// Lowers every `free(x)` to `heap_free(x as *FreeBlock, size)`, where `size` is the size of the type
/// `x` points at, known from its declaration (`*T` parameter, `let x: *T`, or `let x = .. as *T`). A
/// program that declares its own `free` (a C binding, say) keeps it.
pub fn lower_free(funcs: &mut [Function], structs: &[StructDef], externs: &[Signature]) -> Result<(), String> {
    if funcs.iter().any(|f| f.name == "free") || externs.iter().any(|s| s.name == "free") {
        return Ok(());
    }
    let words = crate::desugar::struct_words(structs);
    let mut errors = Vec::new();
    for func in funcs.iter_mut() {
        let mut types: HashMap<String, String> = func
            .params
            .iter()
            .filter_map(|p| pointee(&p.ty).map(|t| (p.name.clone(), t)))
            .collect();
        let_types(&func.body, &mut types);
        let fname = func.name.clone();
        let mut rewrite = |e: &mut Expr| -> Result<(), String> {
            let Expr::Call(c, args) = e else { return Ok(()) };
            if !matches!(c.as_ref(), Expr::Var(n) if n == "free") {
                return Ok(());
            }
            let x = match args.as_slice() {
                [a] => bare(&a.value).map(str::to_string),
                _ => None,
            };
            let size = x.as_ref().and_then(|x| types.get(x)).and_then(|t| {
                scalar_size(t).or_else(|| words.get(t).map(|w| w * 8))
            });
            let (Some(x), Some(size)) = (x, size) else {
                return Err(format!(
                    "function `{fname}`: `free` takes one pointer whose type is declared where it is bound (`let x: *T`, a `*T` parameter, or `.. as *T`), so the size it gives back is known [E2514]"
                ));
            };
            *e = Expr::Call(
                Box::new(Expr::Var("heap_free".to_string())),
                vec![
                    Arg {
                        name: None,
                        value: Expr::Cast(Box::new(Expr::Var(x)), Type::Ptr(Box::new(Type::Named("FreeBlock".to_string())))),
                    },
                    Arg { name: None, value: Expr::Int(size) },
                ],
            );
            Ok(())
        };
        if let Err(m) = map_block(&mut func.body, &mut rewrite) {
            errors.push(m);
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

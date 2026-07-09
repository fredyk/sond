// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `let child = fork(caps) { body }`: the one way to fork in ordinary Sond code.
//!
//! The rules, each one a compile error when broken:
//!
//! 1. The proc. `child` is a `proc`, not an integer. Every proc is consumed exactly once on every
//!    path, by `wait(child)` (which returns the child's exit status) or by `detach(child)` (which
//!    leaves no zombie). Using it any other way, or leaving it open at a `return`, a `break`, a
//!    `continue` or the end of the function, is refused. Both consumers cannot be mixed for one
//!    fork: the fork is lowered differently for each.
//! 2. The child ends with its block. A `return` or a `break`/`continue` that leaves the block
//!    becomes an exit of the child, so the child never runs the parent's code after the block.
//! 3. Names. The child keeps only the names listed in the parentheses: a local of the function
//!    that the body mentions and the list does not name is refused. A listed descriptor (and every
//!    listed value in the usable descriptor range) stays open; every other descriptor from 3 up is
//!    closed in the child before the body runs.
//! 4. Threads. A fork in a function that may run while a `spawn`ed (or `par`) thread may be
//!    running, directly or through a callee, is refused.
//! 5. Failure. A fork that cannot start gives a `proc` whose `wait` returns the negative errno
//!    (the body never runs). `detach` returns it too.
//! 6. The raw `syscall(SYS_fork / SYS_vfork / SYS_clone)` and a fork block compile with a
//!    warning that names the function, the line and `spawn` or `par`. The compiler-injected
//!    `sond test` harness is marked `is_harness`: it neither warns nor is checked.
//!
//! The checks run on the source tree. The lowering then rewrites every fork into ordinary Sond
//! (`__fork_start`, `__fork_exit`, `__fork_wait`, `__fork_detach`, which are injected once, and
//! inline `syscall`s for the descriptor sweep), so the later passes and the backends see no new
//! construct. The lowering is x86_64 Linux only.

use crate::ast::{Arg, BinOp, Block, Expr, Function, Stmt, Type};
use crate::parser::Parser;
use crate::lexer::tokenize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// x86_64 Linux syscall numbers the lowering names.
const SYS_CLONE: i64 = 56;
const SYS_FORK: i64 = 57;
const SYS_VFORK: i64 = 58;
/// Descriptors at or above this are not swept one by one; they are a hole, documented in the
/// language surface.

/// The helpers the lowered code calls. Plain Sond, parsed and injected once per program that forks.
/// `__fork_sweep(keep, n)` closes every descriptor from 3 up to the highest kept one (or 3 when none
/// is kept) except the `n` kept values at `keep`; it also closes at most the first 65536 values.
const HELPERS: &str = "\
unsafe
fn __fork_start() -> i64 {
    return syscall(57)
}
fn __fork_exit(code: i64) -> i64 {
    return syscall(60, code)
}
fn __fork_wait(pid: i64) -> i64 {
    if pid < 0 {
        return pid
    }
    let st: i64[1]
    let r = syscall(61, pid, st, 0, 0)
    if r < 0 {
        return r
    }
    let s = peek32(st)
    if (s & 127) == 0 {
        return (s >>> 8) & 255
    }
    return 0 - (s & 127)
}
fn __fork_detach(pid: i64) -> i64 {
    let r = __fork_wait(pid)
    if r > 0 {
        return 0 - r
    }
    return r
}
fn __fork_sweep(keep: i64, n: i64) -> i64 {
    let mut top = 3
    let mut j = 0
    for j < n {
        let k = peek64(keep + j * 8)
        if k >= 3 {
            if k < 65536 {
                if k + 1 > top {
                    top = k + 1
                }
            }
        }
        j = j + 1
    }
    let mut i = 3
    for i < top {
        let mut kept = 0
        let mut m = 0
        for m < n {
            if peek64(keep + m * 8) == i {
                kept = 1
            }
            m = m + 1
        }
        if kept == 0 {
            syscall(3, i)
        }
        i = i + 1
    }
    syscall(436, top, 4294967295, 0)
    return 0
}
";

// ── read-only walk over the tree ──────────────────────────────────────────────────────────────

/// Sees every statement (with its source line) and every expression, depth first.
pub(crate) trait Visit {
    fn stmt(&mut self, _s: &Stmt, _line: u32) {}
    fn expr(&mut self, _e: &Expr, _line: u32) {}
}

fn children(e: &Expr) -> (Vec<&Expr>, Vec<&Block>) {
    match e {
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {
            (vec![], vec![])
        }
        Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => (vec![b.as_ref()], vec![]),
        Expr::Call(c, args) => {
            let mut v = vec![c.as_ref()];
            v.extend(args.iter().map(|a| &a.value));
            (v, vec![])
        }
        Expr::List(xs) => (xs.iter().collect(), vec![]),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => (vec![a.as_ref(), b.as_ref()], vec![]),
        Expr::SliceRange(b, lo, hi) => {
            let mut v = vec![b.as_ref()];
            v.extend(lo.iter().map(|x| x.as_ref()));
            v.extend(hi.iter().map(|x| x.as_ref()));
            (v, vec![])
        }
        Expr::StructLit(_, fields) => (fields.iter().map(|(_, v)| v.as_ref()).collect(), vec![]),
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            let mut bl = vec![then_branch.as_ref()];
            bl.extend(else_branch.iter().map(|b| b.as_ref()));
            (vec![cond.as_ref()], bl)
        }
        Expr::Match { scrutinee, arms } => (
            vec![scrutinee.as_ref()],
            arms.iter().map(|a| &a.body).collect(),
        ),
        Expr::Fork { body, .. } => (vec![], vec![body.as_ref()]),
        Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

fn stmt_parts(s: &Stmt) -> (Vec<&Expr>, Vec<&Block>) {
    match s {
        Stmt::Let { value, .. } => (vec![value], vec![]),
        Stmt::Assign { target, value } => (vec![target, value], vec![]),
        Stmt::Return(e) => (e.iter().collect(), vec![]),
        Stmt::For { cond, body, .. } => (cond.iter().collect(), vec![body]),
        Stmt::Break | Stmt::Continue => (vec![], vec![]),
        Stmt::Expr(e) | Stmt::Spawn(e) => (vec![e], vec![]),
        Stmt::Par(v) => (v.iter().collect(), vec![]),
        Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => (peers.iter().collect(), vec![]),
        Stmt::GraphLet {
            nodes, yield_expr, ..
        } => (
            nodes
                .iter()
                .map(|(_, e)| e)
                .chain(std::iter::once(yield_expr))
                .collect(),
            vec![],
        ),
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => (vec![], vec![body]),
        Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

pub(crate) fn visit_block(b: &Block, v: &mut dyn Visit) {
    for (i, s) in b.stmts.iter().enumerate() {
        visit_stmt(s, b.stmt_lines.get(i).copied().unwrap_or(0), v);
    }
    if let Some(t) = &b.tail {
        visit_expr(t, b.stmt_lines.last().copied().unwrap_or(0), v);
    }
}

fn visit_stmt(s: &Stmt, line: u32, v: &mut dyn Visit) {
    v.stmt(s, line);
    if let Stmt::Let {
        value: Expr::Fork { body, .. },
        ..
    } = s
    {
        // The fork node of a `let` is the statement's own form, not a stray expression: visit only
        // what it contains.
        visit_block(body, v);
        return;
    }
    let (es, bs) = stmt_parts(s);
    for e in es {
        visit_expr(e, line, v);
    }
    for b in bs {
        visit_block(b, v);
    }
}

fn visit_expr(e: &Expr, line: u32, v: &mut dyn Visit) {
    v.expr(e, line);
    let (es, bs) = children(e);
    for c in es {
        visit_expr(c, line, v);
    }
    for b in bs {
        visit_block(b, v);
    }
}

/// Every name a `let` of this block (at any depth) binds.
#[derive(Default)]
struct LetNames(BTreeSet<String>);
impl Visit for LetNames {
    fn stmt(&mut self, s: &Stmt, _line: u32) {
        if let Stmt::Let { name, .. } = s {
            self.0.insert(name.clone());
        }
    }
}

fn let_names(b: &Block) -> BTreeSet<String> {
    let mut v = LetNames::default();
    visit_block(b, &mut v);
    v.0
}

// ── small constructors ────────────────────────────────────────────────────────────────────────

fn var(n: &str) -> Expr {
    Expr::Var(n.to_string())
}

fn call(callee: &str, args: Vec<Expr>) -> Expr {
    Expr::Call(
        Box::new(var(callee)),
        args.into_iter()
            .map(|value| Arg { name: None, value })
            .collect(),
    )
}

fn bin(op: BinOp, a: Expr, b: Expr) -> Expr {
    Expr::Binary(op, Box::new(a), Box::new(b))
}

fn let_(name: &str, mutable: bool, value: Expr) -> Stmt {
    Stmt::Let {
        mutable,
        name: name.to_string(),
        ty: None,
        value,
        array_len: None,
        refinement: vec![],
    }
}

fn if_(cond: Expr, then: Block) -> Stmt {
    Stmt::Expr(Expr::If {
        cond: Box::new(cond),
        then_branch: Box::new(then),
        else_branch: None,
    })
}

fn exit_stmt(code: Expr) -> Stmt {
    Stmt::Expr(call("__fork_exit", vec![code]))
}

fn block_of(stmts: Vec<Stmt>) -> Block {
    let mut b = Block::default();
    for s in stmts {
        b.push_stmt(s, 0);
    }
    b
}

// ── the checks ────────────────────────────────────────────────────────────────────────────────

/// The first error of the whole program, named by function and line, with the rewrite that fixes it.
fn fail(func: &str, line: u32, what: &str, fix: &str) -> String {
    format!("function `{func}` at line {line}: {what} Fix: {fix}")
}

/// A hand-made fork, reported as a warning: the function, the line in the spliced text (as the
/// errors number them) and the text to print.
#[derive(Debug, Clone)]
pub struct ForkWarning {
    pub func: String,
    pub line: u32,
    pub message: String,
}

/// The compile-time warning for a hand-made fork: it names the function, the line and the way out.
fn way_out_warning(func: &str, line: u32, what: &str) -> ForkWarning {
    ForkWarning {
        func: func.to_string(),
        line,
        message: format!(
            "warning: function `{func}` at line {line}: {what} \
             Fix: use `spawn` or `par` instead of a fork."
        ),
    }
}

/// The first `let` that binds a fork block, by line.
#[derive(Default)]
struct ForkLets {
    first: Option<u32>,
}

impl Visit for ForkLets {
    fn stmt(&mut self, s: &Stmt, line: u32) {
        if self.first.is_none() && matches!(s, Stmt::Let { value: Expr::Fork { .. }, .. }) {
            self.first = Some(line);
        }
    }
}

/// Raw fork syscalls and forks that do not bind a `proc`.
struct RawAndPlacement<'a> {
    func: &'a str,
    raw: Option<(u32, String)>,
    stray: Option<u32>,
}

impl Visit for RawAndPlacement<'_> {
    fn expr(&mut self, e: &Expr, line: u32) {
        if self.raw.is_none() {
            if let Expr::Call(callee, args) = e {
                if matches!(callee.as_ref(), Expr::Var(n) if n == "syscall") {
                    let number = args.first().map(|a| &a.value);
                    let is_fork = match number {
                        Some(Expr::Int(n)) => [SYS_CLONE, SYS_FORK, SYS_VFORK].contains(n),
                        Some(Expr::Var(n)) => {
                            ["SYS_fork", "SYS_vfork", "SYS_clone"].contains(&n.as_str())
                        }
                        _ => false,
                    };
                    if is_fork {
                        self.raw = Some((line, self.func.to_string()));
                    }
                }
            }
        }
        if self.stray.is_none() && matches!(e, Expr::Fork { .. }) {
            self.stray = Some(line);
        }
    }
}

#[derive(Default)]
struct SpawnFacts {
    spawns: bool,
    fork_line: Option<u32>,
    callees: BTreeSet<String>,
}
impl Visit for SpawnFacts {
    fn stmt(&mut self, s: &Stmt, line: u32) {
        match s {
            Stmt::Spawn(_) | Stmt::Par(_) | Stmt::ParLet { .. } | Stmt::ParReduce { .. } => {
                self.spawns = true
            }
            Stmt::Let {
                value: Expr::Fork { .. },
                ..
            } if self.fork_line.is_none() => self.fork_line = Some(line),
            _ => {}
        }
    }
    fn expr(&mut self, e: &Expr, _line: u32) {
        if let Expr::Call(callee, _) = e {
            if let Expr::Var(n) = callee.as_ref() {
                self.callees.insert(n.clone());
            }
        }
    }
}

/// Every function `f` may reach, `f` included.
fn reach(start: &str, facts: &HashMap<String, SpawnFacts>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![start.to_string()];
    while let Some(n) = todo.pop() {
        if !seen.insert(n.clone()) {
            continue;
        }
        if let Some(f) = facts.get(&n) {
            todo.extend(f.callees.iter().cloned());
        }
    }
    seen
}

/// Refuses a fork while a spawned or `par` thread may be running: in the function itself, in a
/// callee it reaches, or in a function a spawning function reaches.
fn check_thread_free(funcs: &[Function]) -> Result<(), String> {
    let mut facts: HashMap<String, SpawnFacts> = HashMap::new();
    for f in funcs.iter().filter(|f| !f.is_harness) {
        let mut sf = SpawnFacts::default();
        visit_block(&f.body, &mut sf);
        facts.insert(f.name.clone(), sf);
    }
    let spawners: BTreeSet<String> = facts
        .iter()
        .filter(|(_, f)| f.spawns)
        .map(|(n, _)| n.clone())
        .collect();
    for f in funcs.iter().filter(|f| !f.is_harness) {
        let Some(line) = facts.get(&f.name).and_then(|x| x.fork_line) else {
            continue;
        };
        // A spawner the fork reaches, or a spawner that reaches the fork.
        let below = reach(&f.name, &facts).into_iter().find(|n| spawners.contains(n));
        let above = spawners
            .iter()
            .find(|s| reach(s, &facts).contains(&f.name))
            .cloned();
        if let Some(s) = below.or(above) {
            return Err(fail(
                &f.name,
                line,
                &format!(
                    "a fork may run while a spawned thread may be running: `{s}` starts a thread \
                     (spawn or par) that can reach this fork, directly or through a callee."
                ),
                "fork before any spawn or par in the program's startup, or move the fork into a \
                 function no spawned thread reaches.",
            ));
        }
    }
    Ok(())
}

/// The state of the proc flow at one point: open procs, with the line they were opened on and their
/// fork site.
type OpenProcs = BTreeMap<String, (u32, usize)>;

/// Walks one function's body with the proc state, assigning each fork its site and recording
/// whether its proc is consumed by `detach` (true) or `wait` (false).
struct Flow<'a> {
    func: &'a str,
    fn_locals: BTreeSet<String>,
    /// Every proc name bound in the function so far, with its declaration line and site.
    procs: HashMap<String, (u32, usize)>,
    /// The open set at the entry of each enclosing loop, innermost last. Empty inside a fork body.
    loops: Vec<OpenProcs>,
    /// The consumer of each fork site, once known.
    kinds: HashMap<usize, bool>,
    next_site: &'a mut usize,
    detach_of: &'a mut HashMap<usize, bool>,
}

/// Whether a block (or branch) leaves the flow; the open state is meaningful only if it does not.
type Div = bool;

impl Flow<'_> {
    fn new_site(&mut self) -> usize {
        let s = *self.next_site;
        *self.next_site += 1;
        s
    }

    fn require_empty(&self, st: &OpenProcs, line: u32, at: &str) -> Result<(), String> {
        if let Some((name, (decl, _))) = st.iter().next() {
            return Err(fail(
                self.func,
                *decl,
                &format!(
                    "proc `{name}` is still open at the {at} at line {line}, so the function would \
                     leave it unconsumed."
                ),
                &format!("consume it with `wait({name})` or `detach({name})` before the {at}."),
            ));
        }
        Ok(())
    }

    fn merge(&self, line: u32, branches: Vec<(Div, OpenProcs)>) -> Result<(Div, OpenProcs), String> {
        let live: Vec<OpenProcs> = branches
            .iter()
            .filter(|(d, _)| !d)
            .map(|(_, s)| s.clone())
            .collect();
        let Some(first) = live.first().cloned() else {
            let any = branches.into_iter().next().map(|(_, s)| s).unwrap_or_default();
            return Ok((true, any));
        };
        for other in &live[1..] {
            if other != &first {
                let differing = first
                    .keys()
                    .chain(other.keys())
                    .find(|k| first.get(*k) != other.get(*k))
                    .cloned()
                    .unwrap_or_default();
                let decl = first
                    .get(&differing)
                    .or_else(|| other.get(&differing))
                    .map(|(d, _)| *d)
                    .unwrap_or(line);
                return Err(fail(
                    self.func,
                    decl,
                    &format!(
                        "proc `{differing}` is consumed on one path only: the paths that meet at \
                         line {line} do not agree on it."
                    ),
                    &format!("consume `{differing}` with wait({differing}) or detach({differing}) on every path."),
                ));
            }
        }
        Ok((false, first))
    }

    fn consume(&mut self, name: &str, detach: bool, line: u32, st: &mut OpenProcs) -> Result<(), String> {
        let (decl, site) = self.procs[name];
        if st.remove(name).is_none() {
            return Err(fail(
                self.func,
                decl,
                &format!(
                    "proc `{name}` (opened at line {decl}) is consumed a second time at line {line}."
                ),
                &format!("keep exactly one of wait({name}) or detach({name}) on each path."),
            ));
        }
        if let Some(prev) = self.kinds.get(&site) {
            if *prev != detach {
                return Err(fail(
                    self.func,
                    decl,
                    &format!(
                        "proc `{name}` is consumed by {} on one path and by {} on another; a fork \
                         is lowered for one of them, so the choice must be the same everywhere.",
                        if *prev { "detach" } else { "wait" },
                        if detach { "detach" } else { "wait" }
                    ),
                    &format!("use the same consumer on every path: wait({name}) or detach({name})."),
                ));
            }
        }
        self.kinds.insert(site, detach);
        self.detach_of.insert(site, detach);
        Ok(())
    }

    fn block(&mut self, b: &mut Block, st: &mut OpenProcs) -> Result<Div, String> {
        let lines = b.stmt_lines.clone();
        let tail_line = lines.last().copied().unwrap_or(0);
        for (i, s) in b.stmts.iter_mut().enumerate() {
            let line = lines.get(i).copied().unwrap_or(0);
            if self.stmt(s, line, st)? {
                return Ok(true);
            }
        }
        if let Some(t) = b.tail.as_mut() {
            return self.expr(t, tail_line, st);
        }
        Ok(false)
    }

    fn stmt(&mut self, s: &mut Stmt, line: u32, st: &mut OpenProcs) -> Result<Div, String> {
        match s {
            Stmt::Let {
                name,
                mutable,
                value: Expr::Fork {
                    captures,
                    body,
                    site,
                },
                ..
            } => {
                if *mutable {
                    return Err(fail(
                        self.func,
                        line,
                        &format!("`let mut {name} = fork(...)`: a proc is not a mutable variable."),
                        &format!("write `let {name} = fork(...) {{ ... }}`."),
                    ));
                }
                for c in captures.iter() {
                    if self.procs.contains_key(c) {
                        return Err(fail(
                            self.func,
                            line,
                            &format!("`{c}` is a proc and is listed in fork(...)."),
                            "list the values the child needs, not a proc: the child cannot wait for its siblings.",
                        ));
                    }
                    if !self.fn_locals.contains(c) {
                        return Err(fail(
                            self.func,
                            line,
                            &format!("`{c}` in fork(...) is not a local of this function."),
                            &format!("list only the locals the child uses: remove `{c}`."),
                        ));
                    }
                }
                check_listed(self.func, &self.fn_locals, body, captures)?;
                let id = self.new_site();
                *site = id;
                let saved = std::mem::take(&mut self.loops);
                let mut child = OpenProcs::new();
                let div = self.block(body, &mut child);
                self.loops = saved;
                let div = div?;
                if !div {
                    if let Some((n, (decl, _))) = child.iter().next() {
                        return Err(fail(
                            self.func,
                            *decl,
                            &format!(
                                "proc `{n}` is opened inside a fork body and not consumed before \
                                 the child exits at the end of its block."
                            ),
                            &format!("add `wait({n})` or `detach({n})` inside the block, before it ends."),
                        ));
                    }
                }
                self.procs.insert(name.clone(), (line, id));
                st.insert(name.clone(), (line, id));
                Ok(false)
            }
            Stmt::Let { name, value, .. } => {
                if let Some((decl, _)) = st.get(name.as_str()) {
                    return Err(fail(
                        self.func,
                        *decl,
                        &format!("proc `{name}` is shadowed at line {line} while still open."),
                        &format!("consume `{name}` with wait({name}) or detach({name}) before reusing the name."),
                    ));
                }
                self.procs.remove(name.as_str());
                self.expr(value, line, st)
            }
            Stmt::Assign { target, value } => {
                self.expr(target, line, st)?;
                self.expr(value, line, st)
            }
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expr(e, line, st)?;
                }
                self.require_empty(st, line, "return")?;
                Ok(true)
            }
            Stmt::Break | Stmt::Continue => {
                match self.loops.last().cloned() {
                    Some(entry) => {
                        if &entry != st {
                            let differing = entry
                                .keys()
                                .chain(st.keys())
                                .find(|k| entry.get(*k) != st.get(*k))
                                .cloned()
                                .unwrap_or_default();
                            let decl = st
                                .get(&differing)
                                .or_else(|| entry.get(&differing))
                                .map(|(d, _)| *d)
                                .unwrap_or(line);
                            return Err(fail(
                                self.func,
                                decl,
                                &format!(
                                    "proc `{differing}` does not match the loop at this {} at line {line}: \
                                     a loop body must consume each proc it opens before it jumps.",
                                    if matches!(s, Stmt::Break) { "break" } else { "continue" }
                                ),
                                &format!("consume `{differing}` with wait({differing}) or detach({differing}) before the jump."),
                            ));
                        }
                    }
                    // No loop of this function encloses the jump: it leaves the fork body, and the
                    // child exits there.
                    None => self.require_empty(st, line, "exit of the child")?,
                }
                Ok(true)
            }
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    self.expr(c, line, st)?;
                }
                let entry = st.clone();
                self.loops.push(entry.clone());
                let mut inner = st.clone();
                let div = self.block(body, &mut inner);
                self.loops.pop();
                let div = div?;
                if !div && inner != entry {
                    let differing = entry
                        .keys()
                        .chain(inner.keys())
                        .find(|k| entry.get(*k) != inner.get(*k))
                        .cloned()
                        .unwrap_or_default();
                    let decl = inner
                        .get(&differing)
                        .or_else(|| entry.get(&differing))
                        .map(|(d, _)| *d)
                        .unwrap_or(line);
                    return Err(fail(
                        self.func,
                        decl,
                        &format!(
                            "proc `{differing}` is not the same at the end of the loop body at line {line} as at its start."
                        ),
                        &format!("a loop must consume every proc it opens, in the same iteration: consume `{differing}` there."),
                    ));
                }
                Ok(false)
            }
            Stmt::Expr(e) | Stmt::Spawn(e) => self.expr(e, line, st),
            Stmt::Par(v) => {
                for e in v.iter_mut() {
                    self.expr(e, line, st)?;
                }
                Ok(false)
            }
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                for e in peers.iter_mut() {
                    self.expr(e, line, st)?;
                }
                Ok(false)
            }
            Stmt::GraphLet {
                nodes, yield_expr, ..
            } => {
                for (_, e) in nodes.iter_mut() {
                    self.expr(e, line, st)?;
                }
                self.expr(yield_expr, line, st)
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body, st),
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    fn expr(&mut self, e: &mut Expr, line: u32, st: &mut OpenProcs) -> Result<Div, String> {
        match e {
            Expr::Var(n) => {
                if let Some((decl, _)) = self.procs.get(n.as_str()).copied() {
                    let fix = format!("consume it with wait({n}) or detach({n}), and use the result.");
                    return Err(if st.contains_key(n.as_str()) {
                        fail(
                            self.func,
                            decl,
                            &format!(
                                "proc `{n}` (opened at line {decl}) is used as a value at line {line}: \
                                 a proc is not an integer."
                            ),
                            &fix,
                        )
                    } else {
                        fail(
                            self.func,
                            decl,
                            &format!(
                                "proc `{n}` (opened at line {decl}) is used at line {line} after it was consumed."
                            ),
                            &format!("keep exactly one of wait({n}) or detach({n}) per path."),
                        )
                    });
                }
                Ok(false)
            }
            Expr::Call(callee, args) => {
                if let Expr::Var(f) = callee.as_ref() {
                    if (f == "wait" || f == "detach") && args.len() == 1 && args[0].name.is_none() {
                        if let Expr::Var(p) = &args[0].value {
                            if self.procs.contains_key(p.as_str()) {
                                let p = p.clone();
                                self.consume(&p, f == "detach", line, st)?;
                                return Ok(false);
                            }
                        }
                    }
                }
                self.expr(callee, line, st)?;
                for a in args.iter_mut() {
                    self.expr(&mut a.value, line, st)?;
                }
                Ok(false)
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond, line, st)?;
                let mut a = st.clone();
                let da = self.block(then_branch, &mut a)?;
                let mut b = st.clone();
                let db = match else_branch {
                    Some(eb) => self.block(eb, &mut b)?,
                    None => false,
                };
                let (div, merged) = self.merge(line, vec![(da, a), (db, b)])?;
                *st = merged;
                Ok(div)
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, line, st)?;
                let mut branches = Vec::new();
                for arm in arms.iter_mut() {
                    let mut a = st.clone();
                    let d = self.block(&mut arm.body, &mut a)?;
                    branches.push((d, a));
                }
                let (div, merged) = self.merge(line, branches)?;
                *st = merged;
                Ok(div)
            }
            Expr::Fork { .. } => Err(fail(
                self.func,
                line,
                "a fork(...) { ... } is not the value of a `let`, so no proc is bound to consume.",
                "write `let child = fork(...) { ... }` and consume `child` with wait(child) or detach(child).",
            )),
            other => {
                for c in children_mut(other) {
                    self.expr(c, line, st)?;
                }
                Ok(false)
            }
        }
    }
}

/// The direct sub-expressions of `e` that hold no block (blocks are walked by the caller).
fn children_mut(e: &mut Expr) -> Vec<&mut Expr> {
    match e {
        Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => vec![b.as_mut()],
        Expr::Call(c, args) => {
            let mut v = vec![c.as_mut()];
            v.extend(args.iter_mut().map(|a| &mut a.value));
            v
        }
        Expr::List(xs) => xs.iter_mut().collect(),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => vec![a.as_mut(), b.as_mut()],
        Expr::SliceRange(b, lo, hi) => {
            let mut v = vec![b.as_mut()];
            v.extend(lo.iter_mut().map(|x| x.as_mut()));
            v.extend(hi.iter_mut().map(|x| x.as_mut()));
            v
        }
        Expr::StructLit(_, fields) => fields.iter_mut().map(|(_, v)| v.as_mut()).collect(),
        _ => vec![],
    }
}

/// A fork body may name only what it declares itself and what the list gives it.
fn check_listed(
    func: &str,
    fn_locals: &BTreeSet<String>,
    body: &Block,
    captures: &[String],
) -> Result<(), String> {
    struct Refs<'a> {
        fn_locals: &'a BTreeSet<String>,
        declared: BTreeSet<String>,
        captures: &'a [String],
        found: Option<(u32, String)>,
    }
    impl Visit for Refs<'_> {
        fn expr(&mut self, e: &Expr, line: u32) {
            if self.found.is_some() {
                return;
            }
            if let Expr::Var(n) = e {
                if self.fn_locals.contains(n)
                    && !self.declared.contains(n)
                    && !self.captures.contains(n)
                {
                    self.found = Some((line, n.clone()));
                }
            }
        }
    }
    let mut refs = Refs {
        fn_locals,
        declared: let_names(body),
        captures,
        found: None,
    };
    visit_block(body, &mut refs);
    if let Some((line, n)) = refs.found {
        return Err(fail(
            func,
            line,
            &format!("`{n}` is a local of this function and the fork body uses it, but fork(...) does not list it: the child inherits only what is listed."),
            &format!("list it in the parentheses: fork({n})."),
        ));
    }
    Ok(())
}

/// The descriptor-typed locals of a function: parameters and `let`s typed `fd`, or built from one
/// (`fd_from_int`, a function that returns `fd`, or another such local).
fn fd_locals(f: &Function, fd_fns: &HashSet<String>) -> BTreeSet<String> {
    struct Fd<'a> {
        fd_fns: &'a HashSet<String>,
        set: BTreeSet<String>,
    }
    impl Visit for Fd<'_> {
        fn stmt(&mut self, s: &Stmt, _line: u32) {
            let Stmt::Let {
                name, ty, value, ..
            } = s
            else {
                return;
            };
            let typed = matches!(ty, Some(Type::Named(t)) if t == "fd");
            let built = match value {
                Expr::Call(c, _) => match c.as_ref() {
                    Expr::Var(g) => g == "fd_from_int" || self.fd_fns.contains(g),
                    _ => false,
                },
                Expr::Var(n) => self.set.contains(n),
                _ => false,
            };
            if typed || built {
                self.set.insert(name.clone());
            }
        }
    }
    let mut v = Fd {
        fd_fns,
        set: f
            .params
            .iter()
            .filter(|p| matches!(&p.ty, Type::Named(t) if t == "fd"))
            .map(|p| p.name.clone())
            .collect(),
    };
    visit_block(&f.body, &mut v);
    v.set
}

/// Every name bound by a fork `let` in the function, with its fork site.
#[derive(Default)]
struct ProcNames(BTreeSet<String>);
impl Visit for ProcNames {
    fn stmt(&mut self, s: &Stmt, _line: u32) {
        if let Stmt::Let {
            name,
            value: Expr::Fork { .. },
            ..
        } = s
        {
            self.0.insert(name.clone());
        }
    }
}

// ── the lowering ──────────────────────────────────────────────────────────────────────────────

struct Cx<'a> {
    fd_locals: &'a BTreeSet<String>,
    proc_names: &'a BTreeSet<String>,
    detach_of: &'a HashMap<usize, bool>,
}

/// Turns `return`, and a `break` or `continue` that leaves the body, into an exit of the child.
fn exitify(b: &mut Block, depth: usize) {
    for s in b.stmts.iter_mut() {
        let replace = match s {
            Stmt::Return(v) => Some(exit_stmt(v.take().unwrap_or(Expr::Int(0)))),
            Stmt::Break | Stmt::Continue if depth == 0 => Some(exit_stmt(Expr::Int(0))),
            Stmt::For { body, .. } => {
                exitify(body, depth + 1);
                None
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => {
                exitify(body, depth);
                None
            }
            Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Spawn(value) => {
                exitify_expr(value, depth);
                None
            }
            Stmt::Assign { target, value } => {
                exitify_expr(target, depth);
                exitify_expr(value, depth);
                None
            }
            _ => None,
        };
        if let Some(r) = replace {
            *s = r;
        }
    }
    if let Some(t) = b.tail.as_mut() {
        exitify_expr(t, depth);
    }
}

fn exitify_expr(e: &mut Expr, depth: usize) {
    match e {
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            exitify_expr(cond, depth);
            exitify(then_branch, depth);
            if let Some(b) = else_branch {
                exitify(b, depth);
            }
        }
        Expr::Match { scrutinee, arms } => {
            exitify_expr(scrutinee, depth);
            for a in arms.iter_mut() {
                exitify(&mut a.body, depth);
            }
        }
        Expr::Fork { .. } => {}
        other => {
            for c in children_mut(other) {
                exitify_expr(c, depth);
            }
        }
    }
}

/// The descriptor sweep of a child: every descriptor from 3 up, except the listed ones, is closed.
/// Listed descriptors are kept by value; a descriptor-typed one is read with `int_from_fd`.
fn sweep(site: usize, captures: &[String], cx: &Cx) -> Vec<Stmt> {
    let keep = format!("__fork{site}_keep");
    let n = captures.len() as i64;
    if n == 0 {
        return vec![Stmt::Expr(call("__fork_sweep", vec![Expr::Int(0), Expr::Int(0)]))];
    }
    // The kept descriptors, in a local array the helper reads: one straight-line statement each,
    // so the child's body stays one block for the coverage gate.
    let mut out = vec![Stmt::Let {
        mutable: false,
        name: keep.clone(),
        ty: None,
        value: Expr::Int(0),
        array_len: Some(n),
        refinement: vec![],
    }];
    for (j, c) in captures.iter().enumerate() {
        let value = if cx.fd_locals.contains(c) {
            call("int_from_fd", vec![var(c)])
        } else {
            var(c)
        };
        // A typed store into the local array: this lands in the author's own function, which may
        // live in a normal file where `poke64` and pointer arithmetic are refused (RFC-0025).
        out.push(Stmt::Assign {
            target: Expr::Index(Box::new(var(&keep)), Box::new(Expr::Int(j as i64))),
            value,
        });
    }
    out.push(Stmt::Expr(call(
        "__fork_sweep",
        vec![var(&keep), Expr::Int(n)],
    )));
    out
}

/// The statements that replace `let name = fork(captures) { body }`.
fn build_fork(
    name: &str,
    captures: &[String],
    body: Block,
    site: usize,
    line: u32,
    cx: &Cx,
) -> Vec<(Stmt, u32)> {
    let detach = cx.detach_of.get(&site).copied().unwrap_or(false);
    let mut child = block_of(sweep(site, captures, cx));
    let body_lines = body.stmt_lines.clone();
    for (i, s) in body.stmts.into_iter().enumerate() {
        let l = body_lines.get(i).copied().unwrap_or(line);
        child.push_stmt(s, l);
    }
    if let Some(t) = body.tail {
        child.push_stmt(Stmt::Expr(*t), line);
    }
    let mut out = vec![(let_(name, false, call("__fork_start", vec![])), line)];
    let block = if detach {
        // The proc's child forks once more and exits; the grandchild runs the body and is orphaned
        // to init, so nothing of it is left as a zombie for the parent.
        let gc = format!("__fork{site}_gc");
        let mut grand = block_of(vec![]);
        grand.push_stmt(let_(&gc, false, call("__fork_start", vec![])), line);
        grand.push_stmt(
            if_(bin(BinOp::Eq, var(&gc), Expr::Int(0)), child),
            line,
        );
        grand.push_stmt(
            if_(
                bin(BinOp::Lt, var(&gc), Expr::Int(0)),
                block_of(vec![exit_stmt(bin(BinOp::Sub, Expr::Int(0), var(&gc)))]),
            ),
            line,
        );
        grand.push_stmt(exit_stmt(Expr::Int(0)), line);
        grand
    } else {
        child.push_stmt(exit_stmt(Expr::Int(0)), line);
        child
    };
    out.push((
        if_(bin(BinOp::Eq, var(name), Expr::Int(0)), block),
        line,
    ));
    out
}

fn lower_block(b: &mut Block, cx: &Cx) -> Result<(), String> {
    let stmts = std::mem::take(&mut b.stmts);
    let lines = std::mem::take(&mut b.stmt_lines);
    // The line a tail keeps after the statements' (ast::Block) survives the rebuild.
    let parked: Vec<u32> = lines.get(stmts.len()..).map(<[u32]>::to_vec).unwrap_or_default();
    let mut out: Vec<(Stmt, u32)> = Vec::new();
    for (i, s) in stmts.into_iter().enumerate() {
        let line = lines.get(i).copied().unwrap_or(0);
        match s {
            Stmt::Let {
                name,
                value: Expr::Fork {
                    captures,
                    mut body,
                    site,
                },
                ..
            } => {
                lower_block(&mut body, cx)?;
                exitify(&mut body, 0);
                out.extend(build_fork(&name, &captures, *body, site, line, cx));
            }
            mut other => {
                lower_stmt(&mut other, cx)?;
                out.push((other, line));
            }
        }
    }
    b.stmts = Vec::new();
    b.stmt_lines = Vec::new();
    for (s, l) in out {
        b.push_stmt(s, l);
    }
    b.stmt_lines.extend(parked);
    if let Some(t) = b.tail.as_mut() {
        lower_expr(t, cx)?;
    }
    Ok(())
}

fn lower_stmt(s: &mut Stmt, cx: &Cx) -> Result<(), String> {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Spawn(value) => lower_expr(value, cx),
        Stmt::Assign { target, value } => {
            lower_expr(target, cx)?;
            lower_expr(value, cx)
        }
        Stmt::Return(Some(e)) => lower_expr(e, cx),
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => Ok(()),
        Stmt::For { cond, body, .. } => {
            if let Some(c) = cond {
                lower_expr(c, cx)?;
            }
            lower_block(body, cx)
        }
        Stmt::Par(v) => v.iter_mut().try_for_each(|e| lower_expr(e, cx)),
        Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            peers.iter_mut().try_for_each(|e| lower_expr(e, cx))
        }
        Stmt::GraphLet {
            nodes, yield_expr, ..
        } => {
            for (_, e) in nodes.iter_mut() {
                lower_expr(e, cx)?;
            }
            lower_expr(yield_expr, cx)
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => lower_block(body, cx),
        Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

fn lower_expr(e: &mut Expr, cx: &Cx) -> Result<(), String> {
    match e {
        Expr::Fork { .. } => Err("internal: a fork block reached the lowering outside a let".to_string()),
        Expr::Call(callee, args) => {
            if let Expr::Var(f) = callee.as_ref() {
                if (f == "wait" || f == "detach")
                    && args.len() == 1
                    && matches!(&args[0].value, Expr::Var(p) if cx.proc_names.contains(p))
                {
                    let target = if f == "wait" { "__fork_wait" } else { "__fork_detach" };
                    **callee = var(target);
                }
            }
            lower_expr(callee, cx)?;
            for a in args.iter_mut() {
                lower_expr(&mut a.value, cx)?;
            }
            Ok(())
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            lower_expr(cond, cx)?;
            lower_block(then_branch, cx)?;
            if let Some(b) = else_branch {
                lower_block(b, cx)?;
            }
            Ok(())
        }
        Expr::Match { scrutinee, arms } => {
            lower_expr(scrutinee, cx)?;
            for a in arms.iter_mut() {
                lower_block(&mut a.body, cx)?;
            }
            Ok(())
        }
        other => {
            for c in children_mut(other) {
                lower_expr(c, cx)?;
            }
            Ok(())
        }
    }
}

/// Checks every fork of the program and lowers it to ordinary Sond. Returns `Ok` and leaves the
/// program untouched when it uses no fork.
pub fn lower_forks(funcs: &mut Vec<Function>, target: &str) -> Result<Vec<ForkWarning>, String> {
    let uses_fork = funcs.iter().any(|f| {
        struct Any(bool);
        impl Visit for Any {
            fn stmt(&mut self, s: &Stmt, _line: u32) {
                if matches!(s, Stmt::Let { value: Expr::Fork { .. }, .. }) {
                    self.0 = true;
                }
            }
            fn expr(&mut self, e: &Expr, _line: u32) {
                if let Expr::Call(c, _) = e {
                    if matches!(c.as_ref(), Expr::Var(n) if n == "wait" || n == "detach") {
                        self.0 = true;
                    }
                }
            }
        }
        let mut a = Any(false);
        visit_block(&f.body, &mut a);
        a.0
    });

    // Raw fork syscalls and placement, on the source tree.
    let mut warnings: Vec<ForkWarning> = Vec::new();
    for f in funcs.iter().filter(|f| !f.is_harness) {
        let mut v = RawAndPlacement {
            func: &f.name,
            raw: None,
            stray: None,
        };
        visit_block(&f.body, &mut v);
        if let Some((line, func)) = v.raw {
            warnings.push(way_out_warning(
                &func,
                line,
                "a raw `syscall` with SYS_fork, SYS_vfork or SYS_clone bypasses the proc rules: \
                 the child has no body to exit from and no proc to consume.",
            ));
        }
        let mut lets = ForkLets::default();
        visit_block(&f.body, &mut lets);
        if let Some(line) = lets.first {
            warnings.push(way_out_warning(
                &f.name,
                line,
                "a fork(...) { ... } block is compiled, but it is a hand-written process.",
            ));
        }
        if let Some(line) = v.stray {
            return Err(fail(
                &f.name,
                line,
                "a fork(...) { ... } is not the value of a `let`, so no proc is bound to consume.",
                "write `let child = fork(...) { ... }` and consume `child` with wait(child) or detach(child).",
            ));
        }
    }

    if !uses_fork {
        return Ok(warnings);
    }
    if target != "host" && target != "host-debug" {
        return Err(
            "fork(...) { ... } is supported on the x86_64 Linux host target only: this target has \
             no fork lowering. Fix: build this program for the host, or move the fork out of it."
                .to_string(),
        );
    }

    check_thread_free(funcs)?;

    // The flow: assigns every fork its site and decides each proc's consumer.
    let mut next_site = 0usize;
    let mut detach_of: HashMap<usize, bool> = HashMap::new();
    for f in funcs.iter_mut().filter(|f| !f.is_harness) {
        let mut params: BTreeSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
        params.extend(let_names(&f.body));
        let name = f.name.clone();
        let mut flow = Flow {
            func: &name,
            fn_locals: params,
            procs: HashMap::new(),
            loops: Vec::new(),
            kinds: HashMap::new(),
            next_site: &mut next_site,
            detach_of: &mut detach_of,
        };
        let mut st = OpenProcs::new();
        let div = flow.block(&mut f.body, &mut st)?;
        if !div {
            if let Some((n, (decl, _))) = st.iter().next() {
                return Err(fail(
                    &name,
                    *decl,
                    &format!("proc `{n}` is never consumed before `{name}` returns."),
                    &format!("add `wait({n})` or `detach({n})` on every path."),
                ));
            }
        }
    }

    // The lowering.
    let fd_fns: HashSet<String> = funcs
        .iter()
        .filter(|f| matches!(&f.ret, Some(Type::Named(t)) if t == "fd"))
        .map(|f| f.name.clone())
        .collect();
    for f in funcs.iter_mut().filter(|f| !f.is_harness) {
        let fds = fd_locals(f, &fd_fns);
        let mut procs = ProcNames::default();
        visit_block(&f.body, &mut procs);
        let cx = Cx {
            fd_locals: &fds,
            proc_names: &procs.0,
            detach_of: &detach_of,
        };
        lower_block(&mut f.body, &cx)?;
    }

    for helper in parse_helpers() {
        if !funcs.iter().any(|f| f.name == helper.name) {
            funcs.push(helper);
        }
    }
    Ok(warnings)
}

fn parse_helpers() -> Vec<Function> {
    Parser::new(tokenize(HELPERS)).parse_program()
}

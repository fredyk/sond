// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Data races through `spawn` and `par` (RFC-0010 §3 and §4).
//!
//! The rule: memory written by one thread cannot be reachable by another thread that is
//! concurrently live. A thread is live from its `spawn` until the join, which is the end of the
//! spawning function (a `par` group is live only for its own join). The spawning function's own
//! statements after the `spawn` run concurrently with the thread, so they are checked too. Two
//! accesses conflict when at least one writes, they are not both atomic, they do not hold a common
//! `lock`, and the memory they touch may overlap. Read-only sharing is therefore free, and a thread
//! that owns its buffer excludes the parent until the join.
//!
//! How the analysis sees memory:
//! - A pointer-typed parameter (`*T`, `T[n]`, `T[]`) is a region of its own: two different
//!   parameters may alias, so they conflict; the same parameter conflicts with itself.
//! - A local array (`let a[N]`) is a region owned by its function; a scalar never is memory.
//! - A mutable global, or a module buffer, is a region named by the global.
//! - A pointer whose origin is unknown (`ptr_from_int`, a call that returns a pointer) overlaps
//!   everything that is not thread-owned. It is the honest answer when the analysis cannot see.
//! - The thread-local arena (`arena_tcb`) and any other fresh value overlap nothing.
//! - Sub-slices `s[lo:hi]` of one object are disjoint when the bounds prove it (`hi` of one is the
//!   `lo` of the other, or constant bounds order them). A bound that a `let mut` can change is not
//!   proof.
//!
//! Each function gets a summary of its accesses to its parameters and to the tracked globals, with
//! the locks held at each access. A call expands that summary into the caller's regions. A `spawn`
//! or `par` peer expands the callee's summary into the spawning function's regions. Summaries are
//! computed to a fixpoint, so recursion converges.

use std::collections::{BTreeSet, HashMap};

use crate::ast::{Arg, BinOp, Block, Expr, Function, Global, Stmt, Type, UnOp};

/// What a region is. The name of a `Param`, `Local` or `Global` lives in `Region::name`.
#[derive(Clone, Debug, PartialEq)]
enum Root {
    /// The memory a pointer-typed parameter of the function points at.
    Param(usize),
    /// A local array, owned by the function that declared it.
    Local,
    /// A mutable global or a module buffer.
    Global,
    /// Memory no other thread can reach: a thread-local arena, a literal, a scalar.
    Fresh,
    /// A pointer of unknown origin, which may alias any shared memory.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
struct Region {
    root: Root,
    /// The source name of the object, as the spawning function sees it (for diagnostics).
    name: String,
    /// The bounds of a sub-slice `s[lo:hi]`; `None` for the whole object.
    range: Option<(Option<Expr>, Option<Expr>)>,
    /// Whether the value is a memory handle (a pointer, slice, view or array) rather than a plain
    /// integer. A `syscall` writes the buffers it is handed, so only handles count there; a
    /// `peek`/`poke` always accesses memory, whatever the type says.
    mem: bool,
}

impl Region {
    fn fresh() -> Region {
        Region { root: Root::Fresh, name: String::new(), range: None, mem: false }
    }
    fn unknown(mem: bool) -> Region {
        Region { root: Root::Unknown, name: String::new(), range: None, mem }
    }
    fn named(root: Root, name: &str, mem: bool) -> Region {
        Region { root, name: name.to_string(), range: None, mem }
    }
}

/// One memory access, in the terms of the function that performs it or, once mapped, of the
/// function that spawned it.
#[derive(Clone, Debug, PartialEq)]
struct Access {
    region: Region,
    write: bool,
    atomic: bool,
    /// The mutexes held, by key. Only a global mutex has a key, so two threads can share a lock
    /// only when they name the same global.
    locks: BTreeSet<String>,
    line: u32,
}

/// A thread started by `spawn` or a `par` peer: its accesses, mapped into the spawning function.
#[derive(Clone, Debug)]
struct Thread {
    what: String,
    line: u32,
    accesses: Vec<Access>,
}

/// The walk over one function at a time. `summary_mode` collects the function's own accesses for
/// its summary; otherwise each access is checked against the threads that are live at that point.
struct Walk<'a> {
    funcs: HashMap<&'a str, &'a Function>,
    globals: HashMap<&'a str, &'a Global>,
    summaries: HashMap<String, Vec<Access>>,

    fname: String,
    /// Every parameter: name to (index, whether it is a memory handle).
    params: HashMap<String, (usize, bool)>,
    /// Locals and aliases, by name, that shadow parameters and globals.
    env: HashMap<String, Region>,
    /// Every name assigned so far in this function. A bound that changes is not proof of disjointness.
    assigned: std::collections::HashSet<String>,
    locks: BTreeSet<String>,
    line: u32,
    live: Vec<Thread>,
    /// When non-empty, accesses are collected here instead of being emitted.
    collect: Vec<Vec<Access>>,
    summary_mode: bool,
    sum_out: Vec<Access>,
}

/// Calls of the channel library (`lib/x86_64/linux/channel.snd`); see `call_effects`.
const CHANNEL_OPS: [&str; 4] = ["send", "recv", "chan_new", "chan_close"];

fn is_pointer_ty(ty: &Option<Type>) -> bool {
    matches!(ty, Some(Type::Ptr(_)) | Some(Type::View(_, _)))
}

/// Whether a declared parameter type is a memory handle (a pointer, a view or a slice).
fn is_handle_ty(ty: &Type) -> bool {
    matches!(ty, Type::Ptr(_) | Type::View(_, _))
}

/// The positional or keyword argument that binds parameter `j` of `f`.
fn arg_for_param<'e>(f: &Function, args: &'e [Arg], j: usize) -> Option<&'e Expr> {
    let name = &f.params.get(j)?.name;
    if let Some(a) = args.iter().find(|a| a.name.as_deref() == Some(name.as_str())) {
        return Some(&a.value);
    }
    args.get(j).filter(|a| a.name.is_none()).map(|a| &a.value)
}

fn const_val(e: &Expr) -> Option<i64> {
    match e {
        Expr::Int(n) => Some(*n),
        Expr::Binary(op, a, b) => {
            let (x, y) = (const_val(a)?, const_val(b)?);
            match op {
                BinOp::Add => x.checked_add(y),
                BinOp::Sub => x.checked_sub(y),
                BinOp::Mul => x.checked_mul(y),
                _ => None,
            }
        }
        _ => None,
    }
}

impl<'a> Walk<'a> {
    fn new(funcs: &'a [Function], globals: &'a [Global]) -> Walk<'a> {
        Walk {
            funcs: funcs.iter().map(|f| (f.name.as_str(), f)).collect(),
            globals: globals.iter().map(|g| (g.name.as_str(), g)).collect(),
            summaries: HashMap::new(),
            fname: String::new(),
            params: HashMap::new(),
            env: HashMap::new(),
            assigned: Default::default(),
            locks: BTreeSet::new(),
            line: 0,
            live: Vec::new(),
            collect: Vec::new(),
            summary_mode: false,
            sum_out: Vec::new(),
        }
    }

    /// A global that holds shared state: a mutable one, or a module buffer.
    fn tracked_global(&self, name: &str) -> bool {
        self.globals
            .get(name)
            .is_some_and(|g| g.mutable || g.array_len.is_some() || matches!(g.ty, Some(Type::View(_, _))))
    }

    fn shadowed(&self, name: &str) -> bool {
        self.env.contains_key(name) || self.params.contains_key(name)
    }

    fn setup(&mut self, f: &Function, summary_mode: bool) {
        self.fname = f.name.clone();
        // Every parameter can carry an address (a raw `i64` included), so every one is a region.
        self.params = f
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), (i, is_handle_ty(&p.ty))))
            .collect();
        self.env.clear();
        self.assigned.clear();
        self.locks.clear();
        self.live.clear();
        self.collect.clear();
        self.summary_mode = summary_mode;
        self.sum_out.clear();
        self.line = 0;
    }

    /// The region a name denotes when it is used as an address.
    fn name_region(&self, name: &str) -> Region {
        if let Some(r) = self.env.get(name) {
            return r.clone();
        }
        if let Some(&(i, mem)) = self.params.get(name) {
            return Region::named(Root::Param(i), name, mem);
        }
        if self.tracked_global(name) {
            return Region::named(Root::Global, name, self.global_is_buffer(name));
        }
        Region::fresh()
    }

    /// A module buffer: an array (`let mut b[N]`) or a typed view (`let b: u8[32]`).
    fn global_is_buffer(&self, name: &str) -> bool {
        self.globals
            .get(name)
            .is_some_and(|g| g.array_len.is_some() || matches!(g.ty, Some(Type::View(_, _))))
    }

    /// The memory an expression denotes when it is used as an address (the base of an index,
    /// a field, a `peek`/`poke`, a `spawn` argument, the initialiser of a `let`).
    fn addr(&self, e: &Expr) -> Region {
        match e {
            Expr::Var(n) => self.name_region(n),
            Expr::SliceRange(b, lo, hi) => {
                let mut r = self.addr(b);
                if r.root != Root::Fresh {
                    r.range = Some((lo.as_deref().cloned(), hi.as_deref().cloned()));
                    r.mem = true;
                }
                r
            }
            Expr::Cast(x, _) => self.addr(x),
            // The length of a slice is in its header, not in the memory it describes.
            Expr::Field(_, f) if f == "len" => Region::fresh(),
            // A field or element holds a pointer of its own, whose pointee is not the object it was
            // read from: the origin is not known.
            Expr::Field(_, _) | Expr::Index(_, _) => Region::unknown(false),
            // Address arithmetic stays within the object it starts from.
            Expr::Binary(_, l, r) => {
                let a = self.addr(l);
                if a.root != Root::Fresh {
                    return Region { range: None, ..a };
                }
                Region { range: None, ..self.addr(r) }
            }
            Expr::Call(callee, args) => match callee.as_ref() {
                Expr::Var(f) if f == "addr_of" => match args.first() {
                    Some(a) => {
                        let r = self.addr(&a.value);
                        if r.root == Root::Fresh { r } else { Region { mem: true, ..r } }
                    }
                    None => Region::fresh(),
                },
                // `ptr_from_int(raw.ptr, n)` over a block the thread allocated itself (the view a
                // `let w: i64[] = heap_alloc(..)` lowers to) is that same fresh, thread-owned block.
                Expr::Var(f) if f == "ptr_from_int" && self.is_own_block_view(args) => {
                    Region { mem: true, ..Region::fresh() }
                }
                Expr::Var(f) if f == "ptr_from_int" => Region::unknown(true),
                // The thread-local arena (`arena_tcb`, and `heap_alloc` which carves from it) is
                // owned by the calling thread, so it is never shared.
                Expr::Var(f) if f == "arena_tcb" => Region::fresh(),
                Expr::Var(f) if f == "heap_alloc" => Region { mem: true, ..Region::fresh() },
                Expr::Var(f) => match self.funcs.get(f.as_str()) {
                    Some(fun) if is_pointer_ty(&fun.ret) => Region::unknown(true),
                    // A raw integer returned by a function: its address is of unknown origin.
                    Some(_) => Region::unknown(false),
                    None => Region::fresh(),
                },
                _ => Region::unknown(false),
            },
            Expr::Int(_) | Expr::Bool(_) | Expr::Decimal(_) | Expr::Str(_) => Region::fresh(),
            _ => Region::unknown(false),
        }
    }

    /// Whether the arguments of a `ptr_from_int` are `(raw.ptr, n)` for a `raw` that is a fresh
    /// block of this thread's arena.
    fn is_own_block_view(&self, args: &[Arg]) -> bool {
        match args {
            [first, _] => match &first.value {
                Expr::Field(base, f) if f == "ptr" => match base.as_ref() {
                    Expr::Var(n) => self.env.get(n.as_str()).is_some_and(|r| r.root == Root::Fresh),
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
    }

    fn lock_key(&self, name: &str) -> Option<String> {
        if !self.shadowed(name) && self.tracked_global(name) {
            Some(format!("global:{name}"))
        } else {
            None
        }
    }

    /// Sends one access to its destination: the collector, the summary, or the live threads.
    fn emit(&mut self, acc: Access) -> Result<(), String> {
        if let Some(buf) = self.collect.last_mut() {
            buf.push(acc);
            return Ok(());
        }
        if self.summary_mode {
            if matches!(acc.region.root, Root::Local | Root::Fresh) {
                return Ok(());
            }
            if !self.sum_out.contains(&acc) {
                self.sum_out.push(acc);
            }
            return Ok(());
        }
        let live = std::mem::take(&mut self.live);
        let mut result = Ok(());
        'outer: for t in &live {
            for b in &t.accesses {
                if self.conflicts(&acc, b) {
                    result = Err(self.parent_message(&acc, t, b));
                    break 'outer;
                }
            }
        }
        self.live = live;
        result
    }

    fn access_at(&mut self, e: &Expr, write: bool, atomic: bool) -> Result<(), String> {
        let region = self.addr(e);
        if region.root == Root::Fresh {
            return Ok(());
        }
        let acc = Access { region, write, atomic, locks: self.locks.clone(), line: self.line };
        self.emit(acc)
    }

    /// The accesses a call makes, mapped into this function's regions.
    fn expand(&self, f: &Function, args: &[Arg], inherit_locks: bool) -> Vec<Access> {
        let Some(sum) = self.summaries.get(&f.name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for acc in sum {
            let mut a = acc.clone();
            if let Root::Param(j) = acc.region.root {
                let Some(arg) = arg_for_param(f, args, j) else { continue };
                let r = self.addr(arg);
                if r.root == Root::Fresh {
                    continue;
                }
                a.region = r;
            }
            a.line = self.line;
            if inherit_locks {
                a.locks.extend(self.locks.iter().cloned());
            }
            out.push(a);
        }
        out
    }

    fn expr(&mut self, e: &Expr) -> Result<(), String> {
        match e {
            Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) => Ok(()),
            Expr::Var(n) => {
                // A mutable scalar global is read by name. A buffer is an address, not a read.
                if !self.shadowed(n) && self.tracked_global(n) && !self.global_is_buffer(n) {
                    let acc = Access {
                        region: Region::named(Root::Global, n, self.global_is_buffer(n)),
                        write: false,
                        atomic: false,
                        locks: self.locks.clone(),
                        line: self.line,
                    };
                    self.emit(acc)?;
                }
                Ok(())
            }
            Expr::Field(b, field) => {
                self.expr(b)?;
                // The slice length is in the header, not in the memory it describes.
                if field == "len" {
                    return Ok(());
                }
                self.access_at(b, false, false)
            }
            Expr::Index(b, i) => {
                self.expr(b)?;
                self.expr(i)?;
                self.access_at(b, false, false)
            }
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b)?;
                if let Some(l) = lo {
                    self.expr(l)?;
                }
                if let Some(h) = hi {
                    self.expr(h)?;
                }
                Ok(())
            }
            Expr::Unary(_, x) | Expr::Cast(x, _) => self.expr(x),
            Expr::Binary(_, l, r) => {
                self.expr(l)?;
                self.expr(r)
            }
            Expr::List(xs) => xs.iter().try_for_each(|x| self.expr(x)),
            Expr::StructLit(_, fields) => fields.iter().try_for_each(|(_, v)| self.expr(v)),
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond)?;
                self.block(then_branch)?;
                match else_branch {
                    Some(eb) => self.block(eb),
                    None => Ok(()),
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee)?;
                arms.iter().try_for_each(|arm| self.block(&arm.body))
            }
            Expr::Call(callee, args) => {
                args.iter().try_for_each(|a| self.expr(&a.value))?;
                self.call_effects(callee, args)
            }
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    /// The memory a call touches itself (its arguments were already walked). A user function
    /// expands its summary; the builtins that take an address are listed here.
    fn call_effects(&mut self, callee: &Expr, args: &[Arg]) -> Result<(), String> {
        let Expr::Var(name) = callee else {
            return self.expr(callee);
        };
        // The channel library (RFC-0010 §4) is synchronisation, not a data race: its header and
        // slots are reached only through these calls, which serialise on the channel's own lock. The
        // message buffer is the one memory they touch on the caller's side: `send` copies it out (a
        // read), `recv` copies into it (a write). The names are reserved for the channel library.
        if CHANNEL_OPS.contains(&name.as_str()) {
            match (name.as_str(), args.get(1)) {
                ("send", Some(msg)) => self.access_at(&msg.value, false, false)?,
                ("recv", Some(msg)) => self.access_at(&msg.value, true, false)?,
                _ => {}
            }
            return Ok(());
        }
        // The allocator carves from the calling thread's own arena, which no other thread reaches:
        // its body (the arena register and the bump pointer) is not an access to shared memory.
        if name == "heap_alloc" {
            for a in args {
                self.expr(&a.value)?;
            }
            return Ok(());
        }
        // Giving a block back (what `free(p)` lowers to) writes the block's first word, the link of
        // the calling thread's free list; the list itself, like the bump pointer, is the thread's own.
        if name == "heap_free" {
            if let Some(block) = args.first() {
                self.access_at(&block.value, true, false)?;
            }
            for a in args.iter().skip(1) {
                self.expr(&a.value)?;
            }
            return Ok(());
        }
        if let Some(f) = self.funcs.get(name.as_str()).copied() {
            for acc in self.expand(f, args, true) {
                self.emit(acc)?;
            }
            return Ok(());
        }
        let first = |args: &[Arg]| args.first().map(|a| a.value.clone());
        if name.starts_with("peek") {
            if let Some(a) = first(args) {
                return self.access_at(&a, false, false);
            }
        } else if name.starts_with("poke") {
            if let Some(a) = first(args) {
                return self.access_at(&a, true, false);
            }
        } else if name == "atomic_add64" || name == "atomic_cas64" {
            if let Some(a) = first(args) {
                return self.access_at(&a, true, true);
            }
        } else if name == "syscall" {
            // The kernel writes the buffers it fills, so every pointer argument is a write, except
            // for `write`, which only reads its buffer.
            let reads = matches!(args.first().map(|a| &a.value), Some(Expr::Var(n)) if n == "SYS_write")
                || matches!(args.first().map(|a| &a.value), Some(Expr::Int(1)));
            for a in args.iter().skip(1) {
                if self.addr(&a.value).mem {
                    self.access_at(&a.value, !reads, false)?;
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, b: &Block) -> Result<(), String> {
        for (i, s) in b.stmts.iter().enumerate() {
            if let Some(&l) = b.stmt_lines.get(i) {
                self.line = l;
            }
            self.stmt(s)?;
        }
        match &b.tail {
            Some(t) => self.expr(t),
            None => Ok(()),
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Let { name, value, array_len, .. } => {
                if array_len.is_some() {
                    self.env.insert(name.clone(), Region::named(Root::Local, name, true));
                    return Ok(());
                }
                self.expr(value)?;
                let region = self.addr(value);
                self.env.insert(name.clone(), region);
                Ok(())
            }
            Stmt::Assign { target, value } => {
                self.expr(value)?;
                match target {
                    Expr::Var(n) => {
                        self.assigned.insert(n.clone());
                        if !self.shadowed(n) && self.tracked_global(n) {
                            let acc = Access {
                                region: Region::named(Root::Global, n, self.global_is_buffer(n)),
                                write: true,
                                atomic: false,
                                locks: self.locks.clone(),
                                line: self.line,
                            };
                            self.emit(acc)?;
                        }
                        Ok(())
                    }
                    Expr::Index(b, i) => {
                        self.expr(i)?;
                        self.access_at(b, true, false)
                    }
                    Expr::Field(b, field) => {
                        if field == "len" {
                            return Ok(());
                        }
                        self.access_at(b, true, false)
                    }
                    other => self.expr(other),
                }
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) => self.expr(e),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => Ok(()),
            Stmt::For { cond, body, .. } => {
                // The body runs again after itself, so a `spawn` in the body is concurrent with the
                // thread the previous pass started: the second pass checks that against the first.
                for _ in 0..2 {
                    if let Some(c) = cond {
                        self.expr(c)?;
                    }
                    self.block(body)?;
                }
                Ok(())
            }
            Stmt::Lock { name, body } => {
                // Taking the lock is an atomic write of the lock word. Inside, the mutex is held.
                let region = self.name_region(name);
                if region.root != Root::Fresh {
                    let acc = Access {
                        region,
                        write: true,
                        atomic: true,
                        locks: self.locks.clone(),
                        line: self.line,
                    };
                    self.emit(acc)?;
                }
                let key = self.lock_key(name);
                let added = key.clone().map(|k| self.locks.insert(k)).unwrap_or(false);
                let r = self.block(body);
                if let (Some(k), true) = (key, added) {
                    self.locks.remove(&k);
                }
                r
            }
            Stmt::Arena { body, .. } => self.block(body),
            Stmt::Spawn(e) => self.spawn(e),
            Stmt::Par(peers) => self.par(peers),
            Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => self.par(peers),
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes {
                    self.expr(e)?;
                }
                self.expr(yield_expr)
            }
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    /// Builds one thread from a call: its accesses, mapped into this function's regions, with the
    /// caller's locks NOT inherited (a thread does not hold its spawner's mutex).
    fn instantiate(&mut self, callee: &Expr, args: &[Arg], what: &str) -> Result<Thread, String> {
        let (name, accesses) = match callee {
            Expr::Var(name) if self.funcs.contains_key(name.as_str()) => {
                let f = self.funcs[name.as_str()];
                (name.clone(), self.expand(f, args, false))
            }
            _ => {
                let saved = std::mem::take(&mut self.locks);
                self.collect.push(Vec::new());
                let r = match callee {
                    Expr::Var(_) => self.call_effects(callee, args),
                    other => self.expr(other),
                };
                let acc = self.collect.pop().unwrap_or_default();
                self.locks = saved;
                r?;
                let name = match callee {
                    Expr::Var(n) => n.clone(),
                    _ => "a call".to_string(),
                };
                (name, acc)
            }
        };
        let what = if name.starts_with(crate::lambda::SPAWN_BLOCK_PREFIX) {
            format!("the {what} block")
        } else {
            format!("{what} `{name}`")
        };
        Ok(Thread { what, line: self.line, accesses })
    }

    fn spawn(&mut self, e: &Expr) -> Result<(), String> {
        let Expr::Call(callee, args) = e else {
            return self.expr(e);
        };
        // The arguments are evaluated by the spawning function, before the thread starts.
        args.iter().try_for_each(|a| self.expr(&a.value))?;
        let thread = self.instantiate(callee, args, "spawn")?;
        if self.summary_mode {
            for acc in thread.accesses {
                self.emit(acc)?;
            }
            return Ok(());
        }
        let live = std::mem::take(&mut self.live);
        let checked = self.check_pair_lists(&thread, live.iter().collect());
        self.live = live;
        checked?;
        self.live.push(thread);
        Ok(())
    }

    fn par(&mut self, peers: &[Expr]) -> Result<(), String> {
        let mut threads = Vec::new();
        for p in peers {
            let t = match p {
                Expr::Call(callee, args) => {
                    args.iter().try_for_each(|a| self.expr(&a.value))?;
                    self.instantiate(callee, args, "`par` peer")?
                }
                other => {
                    self.collect.push(Vec::new());
                    let r = self.expr(other);
                    let acc = self.collect.pop().unwrap_or_default();
                    r?;
                    Thread { what: "a `par` peer".to_string(), line: self.line, accesses: acc }
                }
            };
            threads.push(t);
        }
        if self.summary_mode {
            for t in threads {
                for acc in t.accesses {
                    self.emit(acc)?;
                }
            }
            return Ok(());
        }
        // The peers are concurrent with each other, and with the threads already live.
        for i in 0..threads.len() {
            let earlier: Vec<&Thread> = threads[..i].iter().collect();
            self.check_pair_lists(&threads[i], earlier)?;
        }
        let live = std::mem::take(&mut self.live);
        let checked = threads
            .iter()
            .try_for_each(|t| self.check_pair_lists(t, live.iter().collect()));
        self.live = live;
        checked
    }

    /// Checks one thread against each of `others`.
    fn check_pair_lists(&self, thread: &Thread, others: Vec<&Thread>) -> Result<(), String> {
        for other in others {
            for a in &thread.accesses {
                for b in &other.accesses {
                    if self.conflicts(a, b) {
                        return Err(self.thread_message(thread, a, other, b));
                    }
                }
            }
        }
        Ok(())
    }

    fn conflicts(&self, a: &Access, b: &Access) -> bool {
        if !a.write && !b.write {
            return false;
        }
        if a.atomic && b.atomic {
            return false;
        }
        if !a.locks.is_disjoint(&b.locks) {
            return false;
        }
        self.overlap(&a.region, &b.region)
    }

    fn overlap(&self, r1: &Region, r2: &Region) -> bool {
        match (&r1.root, &r2.root) {
            (Root::Fresh, _) | (_, Root::Fresh) => false,
            (Root::Unknown, _) | (_, Root::Unknown) => true,
            // Two different pointer parameters may be handed the same object by the caller.
            (Root::Param(i), Root::Param(j)) => i != j || self.ranges_may_overlap(r1, r2),
            (Root::Param(_), Root::Global) | (Root::Global, Root::Param(_)) => true,
            (Root::Local, Root::Local) | (Root::Global, Root::Global) => {
                r1.name == r2.name && self.ranges_may_overlap(r1, r2)
            }
            // A local array is its own object: no parameter or global can point into it.
            _ => false,
        }
    }

    fn ranges_may_overlap(&self, r1: &Region, r2: &Region) -> bool {
        match (&r1.range, &r2.range) {
            (Some((lo1, hi1)), Some((lo2, hi2))) => {
                !(self.at_most(hi1, lo2) || self.at_most(hi2, lo1))
            }
            _ => true,
        }
    }

    /// Whether `hi` (an end bound) is provably at or below `lo` (a start bound). A missing start is
    /// 0; a missing end is the end of the object and never proven below anything.
    fn at_most(&self, hi: &Option<Expr>, lo: &Option<Expr>) -> bool {
        let Some(x) = hi else { return false };
        let y = lo.clone().unwrap_or(Expr::Int(0));
        if let (Some(cx), Some(cy)) = (const_val(x), const_val(&y)) {
            return cx <= cy;
        }
        *x == y && self.stable(x)
    }

    /// Whether a bound can be relied on across the two spawns: no name in it is reassigned.
    fn stable(&self, e: &Expr) -> bool {
        match e {
            Expr::Int(_) => true,
            Expr::Var(n) => !self.assigned.contains(n),
            Expr::Field(b, f) if f == "len" => self.stable(b),
            Expr::Binary(op, a, b) if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) => {
                self.stable(a) && self.stable(b)
            }
            Expr::Unary(UnOp::Neg, x) => self.stable(x),
            _ => false,
        }
    }

    fn label(&self, r: &Region) -> String {
        match r.root {
            Root::Unknown => "a pointer of unknown origin".to_string(),
            _ => format!("`{}`", r.name),
        }
    }

    fn var_label(&self, a: &Access, b: &Access) -> String {
        if a.region.name == b.region.name {
            self.label(&a.region)
        } else {
            format!("{} and {}", self.label(&a.region), self.label(&b.region))
        }
    }

    fn fix_for(&self, a: &Access, b: &Access) -> &'static str {
        if a.region.root == Root::Unknown || b.region.root == Root::Unknown {
            "pass a typed slice or struct pointer instead of a raw address"
        } else if a.region.root == Root::Global || b.region.root == Root::Global {
            "guard every access with `lock (M)` on the same mutex, or make both accesses atomic"
        } else {
            "give each thread its own buffer, or disjoint sub-slices (bind `let lo = s[0:h]` and \
             `let hi = s[h:s.len]`, then pass `lo` and `hi`), or guard both with `lock (M)`"
        }
    }

    fn thread_message(&self, ta: &Thread, a: &Access, tb: &Thread, b: &Access) -> String {
        format!(
            "function `{}` at line {}: data race: {} at line {} and {} at line {} can reach {} at the \
             same time, and at least one of them writes it without a common `lock` or an atomic. \
             Fix: {}.",
            self.fname,
            ta.line.max(tb.line),
            ta.what,
            ta.line,
            tb.what,
            tb.line,
            self.var_label(a, b),
            self.fix_for(a, b)
        )
    }

    fn parent_message(&self, acc: &Access, t: &Thread, b: &Access) -> String {
        let still = if b.write { "writes" } else { "reads" };
        format!(
            "function `{}` at line {}: data race: {} is used here while {} (line {}) still {still} it, \
             because the thread runs until the join at the end of `{}`. Fix: do not touch {} after \
             the spawn, give the thread its own buffer, or guard both with `lock (M)`.",
            self.fname,
            acc.line,
            self.label(&acc.region),
            t.what,
            t.line,
            self.fname,
            self.label(&acc.region),
        )
    }
}

/// Two accesses have the same summary when they touch the same things the same way.
fn same_summary(a: &[Access], b: &[Access]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.contains(x))
}

/// Rejects every data race through `spawn` and `par` (RFC-0010). Summaries are computed to a
/// fixpoint over the whole program first; then each function is checked in order.
pub fn check_threads(funcs: &[Function], globals: &[Global]) -> Result<(), String> {
    let mut w = Walk::new(funcs, globals);
    for _ in 0..64 {
        let mut changed = false;
        for f in funcs {
            w.setup(f, true);
            w.block(&f.body)?;
            let fresh = std::mem::take(&mut w.sum_out);
            let old = w.summaries.get(&f.name).cloned().unwrap_or_default();
            if !same_summary(&fresh, &old) {
                changed = true;
                w.summaries.insert(f.name.clone(), fresh);
            }
        }
        if !changed {
            break;
        }
    }
    for f in funcs {
        w.setup(f, false);
        w.block(&f.body)?;
    }
    Ok(())
}

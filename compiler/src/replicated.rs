// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
// compiler/src/replicated.rs: the compile-time rules of replicated mode (RFC-0018).
//
// Public API:
//   parse_replica_list(s) -> Result<Vec<ReplicaAddr>, String>   the --replicas host:port list
//   strip_unreplicated(src) -> (String, Vec<String>)            the `unreplicated` modifier
//   check_replicated(src) -> Result<(), String>                 every rule, on one source
//   check_replicated_with_trusted(src, trusted) -> Result<(), String>
//   check_program(funcs, globals, unrep, trusted) -> Result<(), String>
//   uses_tx(src) -> bool, wrap_tx_driver(spliced)                transactions (RFC-0022 section 7.7)
//
// The rules, each refused with a message that names the function and the variable:
//   1. No spawn, par or fork: the MVP runs single-threaded programs.
//   2. No raw input or output reachable from the entry point, except through a function the
//      runtime marks trusted. A syscall, print or write that the program reaches directly is an
//      input the MVP does not intercept, and it is an error, never a silent pass-through. A port
//      provider the program uses is followed like any function; the `Tx` driver is reached only
//      through the runtime, which needs `TxLog` beside it.
//   3. No flow from an `unreplicated` value into replicated state: not by assignment, not by
//      control flow (a write under an unreplicated condition, or after an early exit guarded by
//      one), not through a local, and not through a call whose callee writes replicated state.
//      The reverse direction (replicated into unreplicated) is allowed.
//
// What is conservative here (see the RFC for the full list): taint is tracked by NAME, so a
// local that shares a name with an unreplicated variable is treated as unreplicated. Calls
// through a method or a computed callee are treated as possibly reaching every function.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use crate::ast::{Block, Expr, Function, Global, Stmt};
use crate::lexer::tokenize;
use crate::parser::Parser;

/// The source spelling of the modifier, one space per byte in the rewritten source.
const MODIFIER: &str = "unreplicated ";

/// Builtins that read or write outside the program. Replicated mode lets them run only inside a
/// trusted function of the runtime.
const IO_BUILTINS: &[&str] = &["syscall", "print", "print_int", "print_char", "write", "serial_print"];

/// One replica of the cluster: a host name or address, and a TCP port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaAddr {
    pub host: String,
    pub port: u16,
}

/// Parses `--replicas host:port,host:port`. Host names (`localhost`, `node-b.example`) and
/// dotted addresses are both accepted, and they are resolved when the program runs, not here.
pub fn parse_replica_list(s: &str) -> Result<Vec<ReplicaAddr>, String> {
    if s.trim().is_empty() {
        return Err("the replica list is empty: give host:port entries separated by commas".into());
    }
    let mut out = Vec::new();
    for entry in s.split(',') {
        let entry = entry.trim();
        let (host, port) = entry
            .rsplit_once(':')
            .ok_or_else(|| format!("replica `{entry}` has no port: write host:port"))?;
        if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
            return Err(format!("replica `{entry}` has an invalid host name"));
        }
        let port: u32 = port
            .parse()
            .map_err(|_| format!("replica `{entry}` has an invalid port"))?;
        if port == 0 || port > 65535 {
            return Err(format!("replica `{entry}`: the port must be between 1 and 65535"));
        }
        out.push(ReplicaAddr { host: host.to_string(), port: port as u16 });
    }
    Ok(out)
}

/// Removes the `unreplicated` modifier from every declaration, so the parser sees plain `let`s.
/// Each removed word is replaced by spaces, so every line keeps its length and every column keeps
/// its position. Returns the rewritten source and the names declared unreplicated.
pub fn strip_unreplicated(src: &str) -> (String, Vec<String>) {
    let mut names = Vec::new();
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        let indent_len = line.len() - line.trim_start().len();
        let (indent, rest) = line.split_at(indent_len);
        match rest.strip_prefix(MODIFIER) {
            Some(after) => {
                let decl = after.strip_prefix("let ").unwrap_or(after);
                let decl = decl.strip_prefix("mut ").unwrap_or(decl);
                let ident: String = decl.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !ident.is_empty() {
                    names.push(ident);
                }
                out.push_str(indent);
                out.push_str(&" ".repeat(MODIFIER.len()));
                out.push_str(after);
            }
            None => out.push_str(line),
        }
    }
    (out, names)
}

/// Runs every replicated-mode rule on one source, with no trusted runtime functions.
pub fn check_replicated(src: &str) -> Result<(), String> {
    check_replicated_with_trusted(src, &[])
}

/// Runs every replicated-mode rule on one source. The functions named in `trusted` are the
/// runtime's own interceptors: they may reach raw input and output, and the rules do not look
/// inside them.
///
/// The program is checked as it will run: its transactions rewritten into the calls they become,
/// and the functions of every port provider it `use`s included, so a provider that reaches the
/// kernel directly is an input that is not intercepted like any other function. The exception is
/// the `Tx` driver: in replicated mode its calls go through the runtime (`TX_RUNTIME_SOURCE`),
/// which runs them on the leader and replays them from the log on the followers.
pub fn check_replicated_with_trusted(src: &str, trusted: &[&str]) -> Result<(), String> {
    let (stripped, unrep) = strip_unreplicated(src);
    let mut parser = Parser::new(tokenize(&stripped));
    let mut funcs = parser.parse_program();
    let globals = parser.take_globals();
    let enums = parser.take_enums();
    let providers = parser.take_providers();
    let uses: Vec<String> = parser.take_uses().into_iter().map(|u| u.port).collect();
    // A transaction that cannot be rewritten is refused later, with its own code; the rules here
    // then have nothing more to say about it.
    if crate::transaction::lower(&mut funcs, &enums, &globals).is_err() {
        return Ok(());
    }
    let uses_tx = uses.iter().any(|u| u == "Tx");
    if uses_tx && !uses.iter().any(|u| u == "TxLog") {
        return Err("replicated mode: the program uses `Tx` but not `TxLog`; a replicated transaction \
                    records its id in the database through `TxLog` (lib/any/db/tx_log.snd), so a new \
                    leader can learn whether it committed (RFC-0022 section 7.7)"
            .into());
    }
    for p in providers.iter().filter(|p| uses.contains(&p.port)) {
        funcs.extend(p.methods.iter().cloned());
    }
    let mut trusted: Vec<&str> = trusted.to_vec();
    if uses_tx {
        trusted.extend_from_slice(TX_PORT_FUNCTIONS);
    }
    check_program(&funcs, &globals, &unrep, &trusted)
}

/// The rules over an already parsed program. `unrep` names the `unreplicated` declarations.
pub fn check_program(
    funcs: &[Function],
    globals: &[Global],
    unrep: &[String],
    trusted: &[&str],
) -> Result<(), String> {
    check_no_spawn(funcs)?;
    let by_name: HashMap<&str, &Function> = funcs.iter().map(|f| (f.name.as_str(), f)).collect();
    let trusted: HashSet<&str> = trusted.iter().copied().collect();
    let live = reachable(funcs, &by_name, &trusted);
    check_no_raw_io(&live)?;
    check_flow(funcs, &live, globals, unrep)
}

/// Rule 1: spawn, par and fork are refused. The check covers every function, live or not.
fn check_no_spawn(funcs: &[Function]) -> Result<(), String> {
    for f in funcs {
        let found: Cell<Option<&str>> = Cell::new(None);
        walk_block(
            &f.body,
            &mut |s| match s {
                Stmt::Spawn(_) => found.set(found.get().or(Some("spawn"))),
                Stmt::Par(_) | Stmt::ParLet { .. } | Stmt::ParReduce { .. } => {
                    found.set(found.get().or(Some("par")))
                }
                _ => {}
            },
            &mut |e| {
                if let Expr::Call(c, _) = e
                    && let Expr::Var(n) = c.as_ref()
                    && n == "fork"
                {
                    found.set(found.get().or(Some("fork")));
                }
            },
        );
        if let Some(kw) = found.get() {
            return Err(format!(
                "`{kw}` in `{}` is refused in replicated mode: the MVP runs single-threaded programs, \
                 so spawn, par and fork are not allowed (RFC-0018)",
                f.name
            ));
        }
    }
    Ok(())
}

/// The functions that can run when the program starts: `main`, or every non-trusted function
/// when there is no `main`. Calls are followed by name; a trusted function is not entered.
fn reachable<'a>(
    funcs: &'a [Function],
    by_name: &HashMap<&str, &'a Function>,
    trusted: &HashSet<&str>,
) -> Vec<&'a Function> {
    let roots: Vec<String> = if by_name.contains_key("main") {
        vec!["main".to_string()]
    } else {
        funcs.iter().filter(|f| !trusted.contains(f.name.as_str())).map(|f| f.name.clone()).collect()
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut order: Vec<&'a Function> = Vec::new();
    let mut stack = roots;
    while let Some(name) = stack.pop() {
        if trusted.contains(name.as_str()) || !seen.insert(name.clone()) {
            continue;
        }
        let Some(&f) = by_name.get(name.as_str()) else {
            continue;
        };
        order.push(f);
        let callees: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let computed = Cell::new(false);
        walk_block(
            &f.body,
            &mut |_| {},
            &mut |e| {
                if let Expr::Call(c, _) = e {
                    match c.as_ref() {
                        Expr::Var(n) => callees.borrow_mut().push(n.clone()),
                        _ => computed.set(true),
                    }
                }
            },
        );
        if computed.get() {
            // A method or a computed callee: it may be any function, so every one is reachable.
            stack.extend(by_name.keys().filter(|k| !trusted.contains(*k)).map(|k| k.to_string()));
        }
        stack.extend(callees.into_inner());
    }
    order
}

/// Rule 2: no live function reaches a raw input or output builtin directly.
fn check_no_raw_io(live: &[&Function]) -> Result<(), String> {
    for f in live {
        let hit: Cell<Option<&str>> = Cell::new(None);
        walk_block(
            &f.body,
            &mut |_| {},
            &mut |e| {
                if let Expr::Call(c, _) = e
                    && let Expr::Var(n) = c.as_ref()
                    && let Some(b) = IO_BUILTINS.iter().copied().find(|b| *b == n.as_str())
                {
                    hit.set(hit.get().or(Some(b)));
                }
            },
        );
        if let Some(b) = hit.get() {
            return Err(format!(
                "`{}` calls `{b}`, an input or output that is not intercepted: replicated mode lets a \
                 program reach the outside world only through the rep_* interceptors (RFC-0018)",
                f.name
            ));
        }
    }
    Ok(())
}

/// The state the flow rule reasons over, computed once per program.
struct Ctx {
    /// Mutable globals that are replicated: every mutable global not declared `unreplicated`.
    repl_globals: HashSet<String>,
    /// The names declared `unreplicated`, as globals or locals.
    unrep: HashSet<String>,
    /// Functions that write replicated state, directly or through a call.
    writes: HashSet<String>,
    /// Functions whose result can depend on an unreplicated name, directly or through a call.
    tainted_fns: HashSet<String>,
}

/// Rule 3: no flow from an unreplicated value into replicated state.
fn check_flow(funcs: &[Function], live: &[&Function], globals: &[Global], unrep: &[String]) -> Result<(), String> {
    let unrep_set: HashSet<String> = unrep.iter().cloned().collect();
    let repl_globals: HashSet<String> = globals
        .iter()
        .filter(|g| g.mutable && !unrep_set.contains(&g.name))
        .map(|g| g.name.clone())
        .collect();

    // Fixed points over every function, live or not: a trusted runtime function that writes
    // replicated state must be seen by the calls that reach it.
    let mut writes: HashSet<String> = HashSet::new();
    grow_until_stable(funcs, &mut writes, |f, set| {
        let hit = Cell::new(false);
        walk_block(
            &f.body,
            &mut |s| {
                if let Stmt::Assign { target, .. } = s
                    && let Some(b) = base_name(target)
                    && repl_globals.contains(b)
                {
                    hit.set(true);
                }
            },
            &mut |e| {
                if let Expr::Call(c, _) = e
                    && let Expr::Var(n) = c.as_ref()
                    && set.contains(n)
                {
                    hit.set(true);
                }
            },
        );
        hit.get()
    });

    let mut tainted_fns: HashSet<String> = HashSet::new();
    grow_until_stable(funcs, &mut tainted_fns, |f, set| {
        let hit = Cell::new(false);
        walk_block(
            &f.body,
            &mut |_| {},
            &mut |e| match e {
                Expr::Var(n) if unrep_set.contains(n) => hit.set(true),
                Expr::Call(c, _) => {
                    if let Expr::Var(n) = c.as_ref()
                        && set.contains(n)
                    {
                        hit.set(true);
                    }
                }
                _ => {}
            },
        );
        hit.get()
    });

    let ctx = Ctx { repl_globals, unrep: unrep_set, writes, tainted_fns };
    for f in live {
        let mut tainted = ctx.unrep.clone();
        flow_block(&ctx, &f.name, &f.body, false, &mut tainted)?;
    }
    Ok(())
}

/// Adds to `set` every function for which `grows` holds, until nothing changes.
fn grow_until_stable(
    funcs: &[Function],
    set: &mut HashSet<String>,
    grows: impl Fn(&Function, &HashSet<String>) -> bool,
) {
    loop {
        let before = set.len();
        for f in funcs {
            if !set.contains(&f.name) && grows(f, set) {
                set.insert(f.name.clone());
            }
        }
        if set.len() == before {
            return;
        }
    }
}

/// The variable at the root of an assignment target: `x`, `x[i]`, `x.field`.
fn base_name(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(n) => Some(n),
        Expr::Index(a, _) | Expr::Field(a, _) => base_name(a),
        _ => None,
    }
}

/// True when `e` reads an unreplicated name, or calls a function whose result can.
fn is_tainted(ctx: &Ctx, e: &Expr, tainted: &HashSet<String>) -> bool {
    let hit = Cell::new(false);
    walk_expr(
        e,
        &mut |_| {},
        &mut |x| match x {
            Expr::Var(n) if tainted.contains(n) => hit.set(true),
            Expr::Call(c, _) => {
                if let Expr::Var(n) = c.as_ref()
                    && ctx.tainted_fns.contains(n)
                {
                    hit.set(true);
                }
            }
            _ => {}
        },
    );
    hit.get()
}

/// True when `b` contains a `return`, `break` or `continue` anywhere, at any depth.
fn block_has_exit(b: &Block) -> bool {
    let hit = Cell::new(false);
    walk_block(
        b,
        &mut |s| {
            if matches!(s, Stmt::Return(_) | Stmt::Break | Stmt::Continue) {
                hit.set(true);
            }
        },
        &mut |_| {},
    );
    hit.get()
}

/// True when `e` holds an `if` on a tainted condition whose branch can leave the block early.
/// Everything after such a statement runs only if the branch did not leave, so it depends on the
/// unreplicated value as much as a write inside the branch does (an implicit flow).
fn tainted_exit(ctx: &Ctx, e: &Expr, tainted: &HashSet<String>) -> bool {
    let hit = Cell::new(false);
    walk_expr(
        e,
        &mut |_| {},
        &mut |x| {
            if let Expr::If { cond, then_branch, else_branch } = x
                && is_tainted(ctx, cond, tainted)
                && (block_has_exit(then_branch) || else_branch.as_deref().is_some_and(block_has_exit))
            {
                hit.set(true);
            }
        },
    );
    hit.get()
}

/// Walks a block with the taint set of the names currently holding an unreplicated influence.
/// `ctl` is true when the whole block runs only because of an unreplicated condition.
fn flow_block(ctx: &Ctx, fname: &str, b: &Block, ctl: bool, tainted: &mut HashSet<String>) -> Result<(), String> {
    let mut ctl = ctl;
    for s in &b.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                flow_expr(ctx, fname, value, ctl, tainted)?;
                if ctl || is_tainted(ctx, value, tainted) {
                    tainted.insert(name.clone());
                }
                ctl = ctl || tainted_exit(ctx, value, tainted);
            }
            Stmt::Assign { target, value } => {
                flow_expr(ctx, fname, value, ctl, tainted)?;
                let tgt = base_name(target).unwrap_or("");
                let influenced = ctl || is_tainted(ctx, value, tainted);
                if influenced && ctx.repl_globals.contains(tgt) {
                    return Err(format!(
                        "replicated mode: `{fname}` writes replicated state `{tgt}` from a value that depends \
                         on an unreplicated variable (RFC-0018 no-flow rule)"
                    ));
                }
                if influenced {
                    tainted.insert(tgt.to_string());
                }
                ctl = ctl || tainted_exit(ctx, value, tainted);
            }
            Stmt::Expr(e) => {
                flow_expr(ctx, fname, e, ctl, tainted)?;
                ctl = ctl || tainted_exit(ctx, e, tainted);
            }
            Stmt::Return(Some(e)) => flow_expr(ctx, fname, e, ctl, tainted)?,
            Stmt::For { cond, body, .. } => {
                let inner = match cond {
                    Some(e) => {
                        flow_expr(ctx, fname, e, ctl, tainted)?;
                        ctl || is_tainted(ctx, e, tainted)
                    }
                    None => ctl,
                };
                flow_block(ctx, fname, body, inner, tainted)?;
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => flow_block(ctx, fname, body, ctl, tainted)?,
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        flow_expr(ctx, fname, t, ctl, tainted)?;
    }
    Ok(())
}

/// Checks the calls and the nested blocks inside one expression.
fn flow_expr(ctx: &Ctx, fname: &str, e: &Expr, ctl: bool, tainted: &mut HashSet<String>) -> Result<(), String> {
    match e {
        Expr::If { cond, then_branch, else_branch } => {
            flow_expr(ctx, fname, cond, ctl, tainted)?;
            let inner = ctl || is_tainted(ctx, cond, tainted);
            flow_block(ctx, fname, then_branch, inner, tainted)?;
            if let Some(b) = else_branch {
                flow_block(ctx, fname, b, inner, tainted)?;
            }
            Ok(())
        }
        Expr::Match { scrutinee, arms } => {
            flow_expr(ctx, fname, scrutinee, ctl, tainted)?;
            let inner = ctl || is_tainted(ctx, scrutinee, tainted);
            for arm in arms {
                flow_block(ctx, fname, &arm.body, inner, tainted)?;
            }
            Ok(())
        }
        Expr::Call(callee, args) => {
            if let Expr::Var(n) = callee.as_ref()
                && ctx.writes.contains(n)
            {
                let arg_taint = args.iter().any(|a| is_tainted(ctx, &a.value, tainted));
                if ctl || arg_taint {
                    return Err(format!(
                        "replicated mode: `{fname}` passes an unreplicated value to `{n}`, which writes \
                         replicated state (RFC-0018 no-flow rule)"
                    ));
                }
            }
            for a in args {
                flow_expr(ctx, fname, &a.value, ctl, tainted)?;
            }
            Ok(())
        }
        other => {
            for child in direct_children(other) {
                flow_expr(ctx, fname, child, ctl, tainted)?;
            }
            Ok(())
        }
    }
}

/// The sub-expressions of an expression that holds no block.
fn direct_children(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Field(a, _) | Expr::Unary(_, a) | Expr::Cast(a, _) => vec![a.as_ref()],
        Expr::Index(a, b) | Expr::Binary(_, a, b) => vec![a.as_ref(), b.as_ref()],
        Expr::SliceRange(a, lo, hi) => {
            let mut v = vec![a.as_ref()];
            if let Some(x) = lo {
                v.push(x.as_ref());
            }
            if let Some(x) = hi {
                v.push(x.as_ref());
            }
            v
        }
        Expr::List(xs) => xs.iter().collect(),
        Expr::StructLit(_, fields) => fields.iter().map(|(_, v)| v.as_ref()).collect(),
        _ => Vec::new(),
    }
}

/// Visits every statement of a block, at any depth, and every expression inside it.
fn walk_block(b: &Block, on_stmt: &mut dyn FnMut(&Stmt), on_expr: &mut dyn FnMut(&Expr)) {
    for s in &b.stmts {
        on_stmt(s);
        match s {
            Stmt::Let { value, refinement, .. } => {
                walk_expr(value, on_stmt, on_expr);
                for r in refinement {
                    walk_expr(r, on_stmt, on_expr);
                }
            }
            Stmt::Assign { target, value } => {
                walk_expr(target, on_stmt, on_expr);
                walk_expr(value, on_stmt, on_expr);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => walk_expr(e, on_stmt, on_expr),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
            Stmt::For { cond, invariant, body, .. } => {
                if let Some(c) = cond {
                    walk_expr(c, on_stmt, on_expr);
                }
                for i in invariant {
                    walk_expr(i, on_stmt, on_expr);
                }
                walk_block(body, on_stmt, on_expr);
            }
            Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
                for p in peers {
                    walk_expr(p, on_stmt, on_expr);
                }
            }
            Stmt::GraphLet { nodes, yield_expr, .. } => {
                for (_, e) in nodes {
                    walk_expr(e, on_stmt, on_expr);
                }
                walk_expr(yield_expr, on_stmt, on_expr);
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => walk_block(body, on_stmt, on_expr),
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
    if let Some(t) = &b.tail {
        walk_expr(t, on_stmt, on_expr);
    }
}

/// Visits an expression, every expression under it, and every statement in its nested blocks.
fn walk_expr(e: &Expr, on_stmt: &mut dyn FnMut(&Stmt), on_expr: &mut dyn FnMut(&Expr)) {
    on_expr(e);
    match e {
        Expr::If { cond, then_branch, else_branch } => {
            walk_expr(cond, on_stmt, on_expr);
            walk_block(then_branch, on_stmt, on_expr);
            if let Some(b) = else_branch {
                walk_block(b, on_stmt, on_expr);
            }
        }
        Expr::Match { scrutinee, arms } => {
            walk_expr(scrutinee, on_stmt, on_expr);
            for arm in arms {
                walk_block(&arm.body, on_stmt, on_expr);
            }
        }
        Expr::Call(callee, args) => {
            walk_expr(callee, on_stmt, on_expr);
            for a in args {
                walk_expr(&a.value, on_stmt, on_expr);
            }
        }
        other => {
            for child in direct_children(other) {
                walk_expr(child, on_stmt, on_expr);
            }
        }
    }
}

/// The runtime injected into every replicated build (RFC-0018 section 6 onwards). It is appended
/// after the rule checks, so its own syscalls are not seen by them.
pub const RUNTIME_SOURCE: &str = include_str!("replicated_runtime.snd");

/// The interceptors of the runtime: the only functions a replicated program may use for network
/// input and output. The rules do not enter them.
pub const TRUSTED_RUNTIME: &[&str] = &[
    "rep_listen",
    "rep_accept",
    "rep_read",
    "rep_write",
    "rep_close",
    "rep_buf",
    "rep_bytes",
    "rep_time_ns",
    "rep_random",
    "rep_read_file",
];

/// The functions of the `Tx` port (`lib/any/db/tx.snd`). In replicated mode the runtime defines
/// each of them, and the driver's own are renamed by `wrap_tx_driver`.
pub const TX_PORT_FUNCTIONS: &[&str] = &[
    "tx_begin",
    "tx_commit",
    "tx_rollback",
    "tx_savepoint",
    "tx_release",
    "tx_rollback_to",
    "tx_lock_row",
    "tx_exec",
    "tx_query",
    "tx_sleep_ms",
];

/// The prefix a `Tx` driver's functions take in a replicated build.
pub const TX_DRIVER_PREFIX: &str = "rep_drv_";

/// The transactions of a replicated program (RFC-0022 section 7.7), appended after the runtime when
/// the program uses `Tx`.
pub const TX_RUNTIME_SOURCE: &str = include_str!("replicated_tx_runtime.snd");

/// Whether the program has a `use Tx` line, which makes a replicated build append
/// `TX_RUNTIME_SOURCE`.
pub fn uses_tx(src: &str) -> bool {
    src.lines().any(|l| {
        let l = l.trim();
        l == "use Tx" || l == "use Tx;" || l.starts_with("use Tx //")
    })
}

/// Renames the functions of the `Tx` driver spliced in by `use Tx`, so the runtime's functions of the
/// same names are the ones the program calls; the runtime calls the driver under the new names.
pub fn wrap_tx_driver(spliced: &mut [Function]) {
    for f in spliced.iter_mut().filter(|f| TX_PORT_FUNCTIONS.contains(&f.name.as_str())) {
        f.name = format!("{TX_DRIVER_PREFIX}{}", f.name);
    }
}

/// The `--replicas` value of a command line: `--replicas LIST` or `--replicas=LIST`.
pub fn replicas_from_args(args: &[String]) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        if let Some(v) = a.strip_prefix("--replicas=") {
            return Some(v.to_string());
        }
        if a == "--replicas" {
            return args.get(i + 1).cloned();
        }
    }
    None
}

/// The runtime source for a build with the replica list `list`: the runtime itself, and
/// `rep_list_text()`, which hands the list to the runtime as a NUL-terminated string.
pub fn runtime_for(list: &str) -> String {
    format!("{RUNTIME_SOURCE}\nfn rep_list_text() -> i64 {{ \"{list}\" }}\n")
}

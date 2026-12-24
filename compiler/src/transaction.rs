// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0022 part B: transactions as control flow.
//!
//! `transaction NAME in CONN [isolation L] [retry N] [ensures { P }] { BODY }` is checked and
//! rewritten here into ordinary Sond, before any other pass sees the program: a loop of attempts
//! around `BODY`, with the driver's calls at its edges. Every later pass sees loops, `if`s,
//! assignments and calls, and nothing of part B.
//!
//! The driver is the interface `Tx` of `lib/any/db/tx.snd`, whose provider the program selects
//! with `use Tx`; the outcome is that file's `TxOutcome`, built by its `tx_outcome(tag, code)`.
//! For a transaction on a connection the rewrite is:
//!
//! ```text
//! let mut TAG = 3   let mut CODE = 0   let mut TRY = 0   let mut RB = 0   let mut H = 0
//! for {
//!     H = tx_begin(CONN, LEVEL)
//!     if H < 0 { CODE = 0 - H; break }                      -- Failed(-H)
//!     let NAME = H
//!     let mut AC_k = 0                                      -- one per `after commit`
//!     BODY        -- `rollback c` is `CODE = c; RB = 1; break`; `after commit {..}` is `AC_k = 1`
//!     if !(P) { tx_rollback(NAME); CODE = 2230; break }     -- `ensures`, E2230
//!     let R = tx_commit(NAME)
//!     if R == 0 { TAG = 0; if AC_k != 0 { .. } ...; break }  -- Committed, then the hooks
//!     if tx_retryable(R) && TRY < N { TRY = TRY + 1; tx_sleep_ms(tx_backoff_ms(TRY)); continue }
//!     if tx_retryable(R) { TAG = 2 } else { CODE = R }      -- Exhausted or Failed(R)
//!     break
//! }
//! if RB != 0 { tx_rollback(H); TAG = 1 }                    -- RolledBack(c)
//! ... tx_outcome(TAG, CODE)
//! ```
//!
//! A transaction opened on the name of an enclosing one is a nested transaction: an anonymous
//! savepoint, released when its body ends and rolled back to on its `rollback`. A `savepoint
//! NAME { .. }` is the same shape with a name of the author's. A `break` that a `rollback` or a
//! `rollback to` makes inside a loop of the body is carried out of every loop it crosses by a
//! guard after that loop.
//!
//! The checks, each with its RFC-0022 code: a transaction whose outcome is not used (E2220);
//! `return`, `break` or `continue` that leave a transaction body, a savepoint or an `after commit`
//! block (E2221); `rollback to` outside its savepoint (E2222); `retry` on a nested transaction
//! (E2223); an assignment in the body to a name declared outside it (E2224); `spawn`, `par`,
//! `graph` or `fork` in the body (E2226); a query literal that already locks (E2228). `retry`
//! without a literal bound (E2231) is refused by the parser.
//!
//! The checks of RFC-0022 §7.1 and §7.3: a call in the body that reaches an effect no rollback
//! undoes (E2225, `crate::transaction_effects`); a row lock that escapes its transaction, through
//! an `after commit` block, the code of a `rollback`, or a variable declared outside the nested
//! transaction that took it (E2227); and two locks taken in an order known to be wrong (E2229):
//! on one query, a literal key after a larger one or `k + a` after `k + b` with `a < b`; across
//! queries, a query constant of a lower `#[lock_rank(N)]` after one of a higher rank. Locks whose
//! order cannot be read compile, and a deadlock between them is left to the retry.

use crate::ast::{
    Arg, BinOp, Block, EnumDef, Expr, Function, Global, Isolation, LockMode, Stmt, Transaction,
    TxExpr, TxStmt, UnOp,
};
use crate::transaction_effects::Effects;
use std::collections::{HashMap, HashSet};

/// What a pass that runs after this one says if it ever meets a node of part B.
pub const LOWERED: &str = "RFC-0022 part B is rewritten by `transaction::lower` before this pass";

/// The enum a transaction evaluates to, declared in `lib/any/db/tx.snd`.
pub const OUTCOME: &str = "TxOutcome";
/// The library file that declares the driver interface and the outcome.
pub const LIBRARY: &str = "any/db/tx.snd";
/// The code of `Failed` when the `ensures` clause is false at commit.
pub const ENSURES_FAILED: i64 = 2230;

/// The tags `tx_outcome` reads: the order of `TxOutcome`'s variants.
const COMMITTED: i64 = 0;
const ROLLED_BACK: i64 = 1;
const EXHAUSTED: i64 = 2;
const FAILED: i64 = 3;

/// Checks and rewrites every transaction, savepoint, rollback, `after commit` and `for update`
/// of the program. A function with none is left exactly as it is.
pub fn lower(funcs: &mut [Function], enums: &[EnumDef], globals: &[Global]) -> Result<(), String> {
    if !funcs.iter().any(|f| block_has_part_b(&f.body)) {
        return Ok(());
    }
    let mut lw = Lowerer {
        has_outcome: enums.iter().any(|e| e.name == OUTCOME),
        effects: Some(Effects::of(funcs, globals)),
        ranks: globals.iter().filter_map(|g| g.lock_rank.map(|r| (g.name.clone(), r))).collect(),
        ..Lowerer::default()
    };
    let mut errors = Vec::new();
    for f in funcs.iter_mut().filter(|f| block_has_part_b(&f.body)) {
        lw.func = f.name.clone();
        lw.pairs.clear();
        let mut cx = Cx::default();
        if let Err(e) = lw.block(&mut f.body, &mut cx, 0) {
            errors.push(e);
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

/// An open transaction, while its body is rewritten.
struct Frame {
    /// The name the body knows the transaction by.
    name: String,
    /// The prefix of the generated names of this transaction.
    id: String,
    nested: bool,
    /// The savepoints open inside this transaction, innermost last: (name, flag).
    savepoints: Vec<(String, String)>,
    /// The `after commit` blocks, rewritten, with the flag each one raises.
    hooks: Vec<(String, Block)>,
    /// The names bound to a row this transaction locked (E2227).
    locks: HashSet<String>,
    /// How many sets of `Cx::locals` enclose the body: the sets from here on are its own.
    locals_from: usize,
    /// The row locks taken so far, in the order written (E2229). Only the outermost frame keeps
    /// them: a nested transaction's locks are held by the same connection.
    taken: Vec<Taken>,
}

/// A row lock already taken in the transaction, as the lock-order check reads it.
struct Taken {
    /// The query: its text, or the name of the constant that holds it.
    query: String,
    /// `#[lock_rank(N)]` of that constant.
    rank: Option<i64>,
    key: Key,
}

/// A lock's key, as far as its order can be read.
#[derive(Clone, PartialEq)]
enum Key {
    Literal(i64),
    /// `name + offset` (`name` alone is offset 0).
    Offset(String, i64),
    Unknown,
}

fn key_of(e: &Expr) -> Key {
    match e {
        Expr::Int(n) => Key::Literal(*n),
        Expr::Var(n) => Key::Offset(n.clone(), 0),
        Expr::Binary(BinOp::Add, l, r) => match (l.as_ref(), r.as_ref()) {
            (Expr::Var(n), Expr::Int(k)) | (Expr::Int(k), Expr::Var(n)) => Key::Offset(n.clone(), *k),
            _ => Key::Unknown,
        },
        Expr::Binary(BinOp::Sub, l, r) => match (l.as_ref(), r.as_ref()) {
            (Expr::Var(n), Expr::Int(k)) => Key::Offset(n.clone(), -*k),
            _ => Key::Unknown,
        },
        _ => Key::Unknown,
    }
}

fn key_text(k: &Key) -> String {
    match k {
        Key::Literal(n) => n.to_string(),
        Key::Offset(n, 0) => n.clone(),
        Key::Offset(n, d) if *d > 0 => format!("{n} + {d}"),
        Key::Offset(n, d) => format!("{n} - {}", -d),
        Key::Unknown => "?".to_string(),
    }
}

/// What encloses the statement being rewritten.
#[derive(Default)]
struct Cx {
    frames: Vec<Frame>,
    /// Loops of the author's since the innermost boundary: a transaction or savepoint body, or an
    /// `after commit` block. A `break` or `continue` at 0 would leave that boundary.
    loops: usize,
    /// What the innermost boundary is, for the refusal of a `break` that leaves it.
    boundary: Option<&'static str>,
    /// Savepoints and loops of the author's since the innermost transaction body: an `after
    /// commit` may not sit in either.
    nesting: usize,
    /// The names declared inside the outermost transaction body, one set per block.
    locals: Vec<HashSet<String>>,
    /// The flags a `break` raised inside the loop being rewritten: the loop's guards read them.
    raised: Vec<String>,
}

impl Cx {
    fn in_tx(&self) -> bool {
        !self.frames.is_empty()
    }

    fn declare(&mut self, name: &str) {
        if let Some(s) = self.locals.last_mut() {
            s.insert(name.to_string());
        }
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().any(|s| s.contains(name))
    }

    /// A name bound to a row a transaction that encloses this place locked.
    fn lock_in(&self, stmts: &[Stmt], tail: Option<&Expr>) -> Option<String> {
        let mut names: Vec<&String> = self.frames.iter().flat_map(|f| f.locks.iter()).collect();
        names.sort();
        names.into_iter().find(|n| mentions(stmts, tail, n)).cloned()
    }

    fn is_lock(&self, name: &str) -> bool {
        self.frames.iter().any(|f| f.locks.contains(name))
    }

    fn raise(&mut self, flag: &str) {
        if !self.raised.iter().any(|f| f == flag) {
            self.raised.push(flag.to_string());
        }
    }
}

#[derive(Default)]
struct Lowerer {
    func: String,
    next: usize,
    /// The program declares `TxOutcome`.
    has_outcome: bool,
    /// The irreversible effect each function reaches (E2225).
    effects: Option<Effects>,
    /// The `#[lock_rank(N)]` of each query constant (E2229).
    ranks: HashMap<String, i64>,
    /// In the function being rewritten, the pairs of variables whose rows were locked through one
    /// query, in the order they were taken: (query, first, second) (E2229).
    pairs: Vec<(String, String, String)>,
}

// ── builders ─────────────────────────────────────────────────────────────────────────────────

fn var(n: &str) -> Expr {
    Expr::Var(n.to_string())
}

fn call(f: &str, args: Vec<Expr>) -> Expr {
    Expr::Call(
        Box::new(var(f)),
        args.into_iter().map(|value| Arg { name: None, value }).collect(),
    )
}

fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
    Expr::Binary(op, Box::new(l), Box::new(r))
}

fn set(n: &str, e: Expr) -> Stmt {
    Stmt::Assign { target: var(n), value: e }
}

fn let_(mutable: bool, n: &str, e: Expr) -> Stmt {
    Stmt::Let { mutable, name: n.to_string(), ty: None, value: e, array_len: None, refinement: Vec::new() }
}

fn block(stmts: Vec<Stmt>, line: u32) -> Block {
    let mut b = Block::default();
    for s in stmts {
        b.push_stmt(s, line);
    }
    b
}

fn when(cond: Expr, then: Vec<Stmt>, line: u32) -> Stmt {
    Stmt::Expr(Expr::If { cond: Box::new(cond), then_branch: Box::new(block(then, line)), else_branch: None })
}

fn when_else(cond: Expr, then: Vec<Stmt>, other: Vec<Stmt>, line: u32) -> Stmt {
    Stmt::Expr(Expr::If {
        cond: Box::new(cond),
        then_branch: Box::new(block(then, line)),
        else_branch: Some(Box::new(block(other, line))),
    })
}

fn forever(body: Block) -> Stmt {
    Stmt::For { cond: None, invariant: Vec::new(), body, is_range_for: false }
}

fn is_set(flag: &str) -> Expr {
    bin(BinOp::Ne, var(flag), Expr::Int(0))
}

fn level(i: Isolation) -> i64 {
    match i {
        Isolation::Default => 0,
        Isolation::ReadCommitted => 1,
        Isolation::RepeatableRead => 2,
        Isolation::Serializable => 3,
    }
}

fn lock_mode(m: LockMode) -> i64 {
    match m {
        LockMode::Wait => 0,
        LockMode::NoWait => 1,
        LockMode::SkipLocked => 2,
    }
}

/// The name a write lands in: `x`, `x.f`, `x[i]` and `*x` all write through `x`.
fn written_root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(n) => Some(n),
        Expr::Field(b, _) | Expr::Index(b, _) | Expr::Unary(UnOp::Deref, b) => written_root(b),
        _ => None,
    }
}

fn mentions(stmts: &[Stmt], tail: Option<&Expr>, name: &str) -> bool {
    let needle = format!("Var({name:?})");
    stmts.iter().any(|s| format!("{s:?}").contains(&needle))
        || tail.is_some_and(|t| format!("{t:?}").contains(&needle))
}

impl Lowerer {
    fn fresh(&mut self, kind: &str) -> String {
        self.next += 1;
        format!("__{kind}{}", self.next)
    }

    fn refuse(&self, line: u32, msg: String) -> String {
        format!("`{}` at line {line}: {msg}", self.func)
    }

    /// Rewrites a block in place. `line` stands in for statements that carry none.
    fn block(&mut self, b: &mut Block, cx: &mut Cx, line: u32) -> Result<(), String> {
        let stmts = std::mem::take(&mut b.stmts);
        let lines = std::mem::take(&mut b.stmt_lines);
        let tail_line = lines.get(stmts.len()).copied().unwrap_or(line);
        if cx.in_tx() {
            cx.locals.push(HashSet::new());
        }
        let mut out = Block::default();
        let n = stmts.len();
        let mut rest: Vec<Stmt> = stmts;
        let mut i = 0;
        while i < n {
            let s = std::mem::replace(&mut rest[i], Stmt::Break);
            let at = lines.get(i).copied().unwrap_or(line);
            let later = &rest[i + 1..];
            let res = self.stmt(s, cx, at, later, b.tail.as_deref());
            match res {
                Ok(v) => {
                    for s in v {
                        out.push_stmt(s, at);
                    }
                }
                Err(e) => {
                    if cx.in_tx() {
                        cx.locals.pop();
                    }
                    return Err(e);
                }
            }
            i += 1;
        }
        let mut tail = b.tail.take();
        if let Some(t) = tail.as_mut() {
            let is_tx = matches!(t.as_ref(), Expr::Tx(x) if matches!(x.as_ref(), TxExpr::Transaction(_)));
            let r = if is_tx {
                let Expr::Tx(x) = std::mem::replace(t.as_mut(), Expr::Int(0)) else { unreachable!() };
                let TxExpr::Transaction(tr) = *x else { unreachable!() };
                self.transaction(tr, cx).map(|(pre, outcome)| {
                    for s in pre {
                        out.push_stmt(s, tail_line);
                    }
                    **t = outcome;
                })
            } else {
                self.expr(t, cx, tail_line)
            };
            if let Err(e) = r {
                if cx.in_tx() {
                    cx.locals.pop();
                }
                return Err(e);
            }
        }
        if cx.in_tx() {
            cx.locals.pop();
        }
        if tail.is_some() {
            out.stmt_lines.push(tail_line);
        }
        out.tail = tail;
        *b = out;
        Ok(())
    }

    /// Rewrites one statement into the statements that replace it.
    fn stmt(
        &mut self,
        s: Stmt,
        cx: &mut Cx,
        at: u32,
        later: &[Stmt],
        tail: Option<&Expr>,
    ) -> Result<Vec<Stmt>, String> {
        let in_tx = cx.in_tx();
        match s {
            Stmt::Let { mutable, name, ty, mut value, array_len, refinement } => {
                let mut pre = Vec::new();
                if let Expr::Tx(x) = &value
                    && matches!(x.as_ref(), TxExpr::Transaction(_))
                {
                    let Expr::Tx(x) = value else { unreachable!() };
                    let TxExpr::Transaction(tr) = *x else { unreachable!() };
                    let tline = tr.line;
                    if !mentions(later, tail, &name) {
                        return Err(self.refuse(
                            tline,
                            format!(
                                "the outcome of the transaction bound to `{name}` is never read: a \
                                 transaction may roll back or fail, so its `{OUTCOME}` must be \
                                 looked at [E2220]"
                            ),
                        ));
                    }
                    let (p, outcome) = self.transaction(tr, cx)?;
                    pre = p;
                    value = outcome;
                } else {
                    let locks = matches!(&value, Expr::Tx(x) if matches!(x.as_ref(), TxExpr::ForUpdate { .. }))
                        || matches!(&value, Expr::Var(v) if cx.is_lock(v));
                    self.expr(&mut value, cx, at)?;
                    if locks && let Some(f) = cx.frames.last_mut() {
                        f.locks.insert(name.clone());
                    }
                }
                cx.declare(&name);
                pre.push(Stmt::Let { mutable, name, ty, value, array_len, refinement });
                Ok(pre)
            }
            Stmt::Return(v) => {
                if let Some(why) = cx.boundary {
                    return Err(self.refuse(
                        at,
                        format!(
                            "`return` would leave {why}: a transaction ends by reaching the end of \
                             its body (commit) or by `rollback` [E2221]"
                        ),
                    ));
                }
                match v {
                    Some(Expr::Tx(x)) if matches!(x.as_ref(), TxExpr::Transaction(_)) => {
                        let TxExpr::Transaction(tr) = *x else { unreachable!() };
                        let (mut pre, outcome) = self.transaction(tr, cx)?;
                        pre.push(Stmt::Return(Some(outcome)));
                        Ok(pre)
                    }
                    Some(mut e) => {
                        self.expr(&mut e, cx, at)?;
                        Ok(vec![Stmt::Return(Some(e))])
                    }
                    None => Ok(vec![Stmt::Return(None)]),
                }
            }
            Stmt::Break | Stmt::Continue => {
                if cx.loops == 0
                    && let Some(why) = cx.boundary
                {
                    let word = if matches!(s, Stmt::Break) { "break" } else { "continue" };
                    return Err(self.refuse(
                        at,
                        format!("`{word}` would leave {why}: no exit crosses its edge [E2221]"),
                    ));
                }
                Ok(vec![s])
            }
            Stmt::Expr(Expr::Tx(x)) if matches!(x.as_ref(), TxExpr::Transaction(_)) => {
                let TxExpr::Transaction(tr) = *x else { unreachable!() };
                Err(self.refuse(
                    tr.line,
                    format!(
                        "the outcome of this transaction is dropped: bind it (`let o = transaction \
                         ..`) and look at it, since it may roll back or fail [E2220]"
                    ),
                ))
            }
            Stmt::Expr(mut e) => {
                self.expr(&mut e, cx, at)?;
                Ok(vec![Stmt::Expr(e)])
            }
            Stmt::Assign { mut target, mut value } => {
                if in_tx
                    && let Some(root) = written_root(&target)
                    && !cx.is_local(root)
                {
                    return Err(self.refuse(
                        at,
                        format!(
                            "the transaction body assigns `{root}`, which is declared outside it: \
                             a retried attempt must start from the same state, so values leave a \
                             transaction through its outcome or an `after commit` block [E2224]"
                        ),
                    ));
                }
                if let Some(f) = cx.frames.last()
                    && f.nested
                    && let Some(root) = written_root(&target)
                    && !cx.locals[f.locals_from.min(cx.locals.len())..].iter().any(|s| s.contains(root))
                    && let Some(lock) =
                        f.locks.iter().find(|n| mentions(&[], Some(&value), n)).cloned()
                {
                    return Err(self.refuse(
                        at,
                        format!(
                            "`{root}` is declared outside the nested transaction, and the value \
                             stored in it holds `{lock}`, a row this nested transaction locked: \
                             the lock ends with the transaction that took it, so its value does \
                             not leave it [E2227]"
                        ),
                    ));
                }
                self.expr(&mut target, cx, at)?;
                self.expr(&mut value, cx, at)?;
                Ok(vec![Stmt::Assign { target, value }])
            }
            Stmt::For { mut cond, invariant, mut body, is_range_for } => {
                if let Some(c) = cond.as_mut() {
                    self.expr(c, cx, at)?;
                }
                let saved = std::mem::take(&mut cx.raised);
                cx.loops += 1;
                cx.nesting += 1;
                let r = self.block(&mut body, cx, at);
                cx.loops -= 1;
                cx.nesting -= 1;
                let raised = std::mem::replace(&mut cx.raised, saved);
                r?;
                let mut v = vec![Stmt::For { cond, invariant, body, is_range_for }];
                // A `break` a rollback made inside this loop left only this loop: carry it on.
                for flag in raised {
                    v.push(when(is_set(&flag), vec![Stmt::Break], at));
                    cx.raise(&flag);
                }
                Ok(v)
            }
            Stmt::Lock { name, mut body } => {
                self.block(&mut body, cx, at)?;
                Ok(vec![Stmt::Lock { name, body }])
            }
            Stmt::Arena { name, mut body } => {
                self.block(&mut body, cx, at)?;
                Ok(vec![Stmt::Arena { name, body }])
            }
            Stmt::Spawn(_) | Stmt::Par(_) | Stmt::ParLet { .. } | Stmt::ParReduce { .. } | Stmt::GraphLet { .. }
                if in_tx =>
            {
                Err(self.refuse(
                    at,
                    "a transaction body runs on one thread: a thread started inside it could act \
                     after its outcome is decided, and the connection is not shared [E2226]"
                        .to_string(),
                ))
            }
            Stmt::ParLet { mutable, names, mut peers } => {
                for p in peers.iter_mut() {
                    self.expr(p, cx, at)?;
                }
                Ok(vec![Stmt::ParLet { mutable, names, peers }])
            }
            s @ (Stmt::Spawn(_) | Stmt::Par(_) | Stmt::ParReduce { .. } | Stmt::GraphLet { .. }) => {
                if format!("{s:?}").contains("Tx(") {
                    return Err(self.refuse(
                        at,
                        "a transaction or a row lock is not an operand of `spawn`, `par` or `graph`"
                            .to_string(),
                    ));
                }
                Ok(vec![s])
            }
            Stmt::Tx(t) => self.tx_stmt(t, cx, at),
        }
    }

    fn tx_stmt(&mut self, t: TxStmt, cx: &mut Cx, at: u32) -> Result<Vec<Stmt>, String> {
        let Some(frame) = cx.frames.last() else {
            let (word, line) = match &t {
                TxStmt::Savepoint { line, .. } => ("savepoint", *line),
                TxStmt::Rollback(_, line) => ("rollback", *line),
                TxStmt::RollbackTo(_, line) => ("rollback to", *line),
                TxStmt::AfterCommit(_, line) => ("after commit", *line),
            };
            let where_ = if cx.boundary.is_some() { "an `after commit` block" } else { "this place" };
            return Err(self.refuse(
                line.max(at),
                format!("`{word}` belongs to a transaction body, and {where_} is not one"),
            ));
        };
        let tx = frame.name.clone();
        let id = frame.id.clone();
        match t {
            TxStmt::Rollback(code, line) => {
                if let Some(c) = &code
                    && let Some(lock) = cx.lock_in(&[], Some(c))
                {
                    return Err(self.refuse(
                        line.max(at),
                        format!(
                            "the code of this `rollback` holds `{lock}`, a row locked by `for \
                             update`: the code leaves the transaction in its outcome, and the \
                             lock does not outlive the transaction [E2227]"
                        ),
                    ));
                }
                let code = match code {
                    Some(mut c) => {
                        self.expr(&mut c, cx, at)?;
                        c
                    }
                    None => Expr::Int(0),
                };
                let rb = format!("{id}_rb");
                cx.raise(&rb);
                Ok(vec![set(&format!("{id}_code"), code), set(&rb, Expr::Int(1)), Stmt::Break])
            }
            TxStmt::RollbackTo(name, line) => {
                let Some((_, flag)) = frame.savepoints.iter().rev().find(|(n, _)| *n == name) else {
                    return Err(self.refuse(
                        line,
                        format!(
                            "`rollback to {name}` names no savepoint that encloses it in this \
                             transaction: it is written inside `savepoint {name} {{ .. }}` [E2222]"
                        ),
                    ));
                };
                let flag = flag.clone();
                cx.raise(&flag);
                Ok(vec![set(&flag, Expr::Int(1)), Stmt::Break])
            }
            TxStmt::Savepoint { name, mut body, line } => {
                let flag = self.fresh("sp");
                cx.frames.last_mut().unwrap().savepoints.push((name.clone(), flag.clone()));
                let (loops, boundary) = (cx.loops, cx.boundary);
                let saved = std::mem::take(&mut cx.raised);
                cx.loops = 0;
                cx.boundary = Some("a savepoint block");
                cx.nesting += 1;
                let r = self.block(&mut body, cx, line);
                cx.nesting -= 1;
                cx.loops = loops;
                cx.boundary = boundary;
                let raised = std::mem::replace(&mut cx.raised, saved);
                cx.frames.last_mut().unwrap().savepoints.pop();
                r?;
                sink(&mut body, line);
                let label = Expr::Str(name);
                let mut v = vec![
                    Stmt::Expr(call("tx_savepoint", vec![var(&tx), label.clone()])),
                    let_(true, &flag, Expr::Int(0)),
                    forever(close_once(body, line)),
                ];
                for f in raised.into_iter().filter(|f| *f != flag) {
                    v.push(when(is_set(&f), vec![Stmt::Break], line));
                    cx.raise(&f);
                }
                v.push(when(
                    is_set(&flag),
                    vec![Stmt::Expr(call("tx_rollback_to", vec![var(&tx), label.clone()]))],
                    line,
                ));
                v.push(Stmt::Expr(call("tx_release", vec![var(&tx), label])));
                Ok(v)
            }
            TxStmt::AfterCommit(mut body, line) => {
                if frame.nested {
                    return Err(self.refuse(
                        line,
                        "`after commit` in a nested transaction: a nested transaction commits only \
                         with the one around it, so write the block in that one"
                            .to_string(),
                    ));
                }
                if cx.nesting > 0 {
                    return Err(self.refuse(
                        line,
                        "`after commit` inside a loop or a savepoint: it is queued at most once, \
                         at the top level of the transaction body or under an `if`"
                            .to_string(),
                    ));
                }
                if let Some(lock) = cx.lock_in(&body.stmts, body.tail.as_deref()) {
                    return Err(self.refuse(
                        line,
                        format!(
                            "the `after commit` block reads `{lock}`, a row locked by `for update`: \
                             the block runs after the commit, when the lock is gone, so it may \
                             not capture it; copy what it needs into a value that is not the \
                             lock's [E2227]"
                        ),
                    ));
                }
                // The block runs after the commit: no transaction encloses it any more, and only
                // here may it write outward.
                let mut inner = Cx {
                    boundary: Some("an `after commit` block"),
                    ..Cx::default()
                };
                self.block(&mut body, &mut inner, line)?;
                sink(&mut body, line);
                let flag = format!("{id}_ac{}", cx.frames.last().unwrap().hooks.len());
                cx.frames.last_mut().unwrap().hooks.push((flag.clone(), body));
                Ok(vec![set(&flag, Expr::Int(1))])
            }
        }
    }

    /// Rewrites the transactions and row locks inside an expression. A transaction is the value of
    /// a `let`, of a `return` or of a block, and those are handled before this is reached.
    fn expr(&mut self, e: &mut Expr, cx: &mut Cx, at: u32) -> Result<(), String> {
        match e {
            Expr::Tx(x) => match x.as_mut() {
                TxExpr::Transaction(t) => Err(self.refuse(
                    t.line,
                    "a transaction is written as the value of a `let`, of a `return` or of a \
                     block, where its outcome is bound"
                        .to_string(),
                )),
                TxExpr::ForUpdate { call: c, mode, line } => {
                    let line = *line;
                    if !cx.in_tx() {
                        return Err(self.refuse(
                            line,
                            "`for update` locks a row until the transaction ends, and no \
                             transaction encloses it"
                                .to_string(),
                        ));
                    }
                    let Expr::Call(callee, args) = c else {
                        return Err(self.refuse(line, "`for update` takes a call: `for update tx_row(tx, QUERY, key)`".to_string()));
                    };
                    if !matches!(callee.as_ref(), Expr::Var(f) if f == "tx_row")
                        || args.len() != 3
                        || args.iter().any(|a| a.name.is_some())
                    {
                        return Err(self.refuse(
                            line,
                            "`for update` locks the row a `tx_row(tx, QUERY, key)` reads: write \
                             `for update tx_row(tx, QUERY, key)`"
                                .to_string(),
                        ));
                    }
                    if let Expr::Str(q) = &args[1].value {
                        let q = q.to_ascii_lowercase();
                        if ["for update", "for no key update", "for share", "for key share"]
                            .iter()
                            .any(|w| q.contains(w))
                        {
                            return Err(self.refuse(
                                line,
                                "the query already locks: the driver appends the locking clause \
                                 of `for update` itself, so the query text has none [E2228]"
                                    .to_string(),
                            ));
                        }
                    }
                    self.lock_order(cx, &args[1].value, &args[2].value, line)?;
                    let mut a: Vec<Expr> = args.iter().map(|a| a.value.clone()).collect();
                    for x in a.iter_mut() {
                        self.expr(x, cx, line)?;
                    }
                    a.push(Expr::Int(lock_mode(*mode)));
                    *e = call("tx_lock_row", a);
                    Ok(())
                }
            },
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond, cx, at)?;
                self.block(then_branch, cx, at)?;
                if let Some(b) = else_branch {
                    self.block(b, cx, at)?;
                }
                Ok(())
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, cx, at)?;
                for arm in arms.iter_mut() {
                    if cx.in_tx() {
                        cx.locals.push(HashSet::new());
                        if let Some(b) = &arm.binding {
                            cx.declare(b);
                        }
                    }
                    let r = self.block(&mut arm.body, cx, at);
                    if cx.in_tx() {
                        cx.locals.pop();
                    }
                    r?;
                }
                Ok(())
            }
            Expr::Fork { body, .. } => {
                if cx.in_tx() {
                    return Err(self.refuse(
                        at,
                        "a transaction body runs in one process: a fork inside it could act after \
                         its outcome is decided, and the connection is not shared [E2226]"
                            .to_string(),
                    ));
                }
                let mut inner = Cx::default();
                self.block(body, &mut inner, at)
            }
            Expr::Call(callee, args) => {
                if cx.in_tx()
                    && let Expr::Var(name) = callee.as_ref()
                    && let Some(fx) = &self.effects
                {
                    let values: Vec<Expr> = args.iter().map(|a| a.value.clone()).collect();
                    if let Some(path) = fx.of_call(name, &values) {
                        return Err(self.refuse(at, irreversible(&path)));
                    }
                }
                self.expr(callee, cx, at)?;
                for a in args.iter_mut() {
                    self.expr(&mut a.value, cx, at)?;
                }
                Ok(())
            }
            Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => self.expr(b, cx, at),
            Expr::Binary(_, l, r) | Expr::Index(l, r) => {
                self.expr(l, cx, at)?;
                self.expr(r, cx, at)
            }
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b, cx, at)?;
                if let Some(x) = lo {
                    self.expr(x, cx, at)?;
                }
                if let Some(x) = hi {
                    self.expr(x, cx, at)?;
                }
                Ok(())
            }
            Expr::List(items) => items.iter_mut().try_for_each(|x| self.expr(x, cx, at)),
            Expr::StructLit(_, fields) => fields.iter_mut().try_for_each(|(_, x)| self.expr(x, cx, at)),
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => Ok(()),
        }
    }

    /// E2229: refuses the lock of `key` through `query` when a lock already taken in this
    /// transaction makes the order known to be wrong, and records it.
    fn lock_order(&mut self, cx: &mut Cx, query: &Expr, key: &Expr, line: u32) -> Result<(), String> {
        let (query, rank) = match query {
            Expr::Str(q) => (q.clone(), None),
            Expr::Var(n) => (n.clone(), self.ranks.get(n).copied()),
            _ => return Ok(()),
        };
        let key = key_of(key);
        let Some(outer) = cx.frames.first_mut() else { return Ok(()) };
        for t in &outer.taken {
            if let (Some(before), Some(now)) = (t.rank, rank)
                && before > now
            {
                let why = format!(
                    "`{query}` has lock rank {now}, and a row of `{}`, of rank {before}, is \
                     already locked: rows are locked in increasing rank, so that two \
                     transactions never wait on each other in a cycle [E2229]",
                    t.query
                );
                return Err(format!("`{}` at line {line}: {why}", self.func));
            }
            if t.query != query {
                continue;
            }
            if let (Key::Offset(x, 0), Key::Offset(y, 0)) = (&t.key, &key)
                && x != y
            {
                if self.pairs.iter().any(|(q, a, b)| *q == query && a == y && b == x) {
                    let why = format!(
                        "the row of `{y}` is locked after the row of `{x}` through `{query}`, and \
                         this function also locks them the other way round: two transactions \
                         that take the same rows in opposite orders wait on each other; lock \
                         them in one order everywhere, or with `tx_rows_ordered` [E2229]"
                    );
                    return Err(format!("`{}` at line {line}: {why}", self.func));
                }
                self.pairs.push((query.clone(), x.clone(), y.clone()));
            }
            let backwards = match (&t.key, &key) {
                (Key::Literal(a), Key::Literal(b)) => a > b,
                (Key::Offset(x, a), Key::Offset(y, b)) => x == y && a > b,
                _ => false,
            };
            if backwards {
                let why = format!(
                    "the row of key {} is locked after the row of key {} through the same query: \
                     rows of one query are locked in ascending key order, so that two \
                     transactions never wait on each other in a cycle; swap the two locks, or \
                     lock a set of keys with `tx_rows_ordered` [E2229]",
                    key_text(&key),
                    key_text(&t.key)
                );
                return Err(format!("`{}` at line {line}: {why}", self.func));
            }
        }
        outer.taken.push(Taken { query, rank, key });
        Ok(())
    }

    /// Rewrites a transaction into the statements that run it and the expression of its outcome.
    fn transaction(&mut self, t: Transaction, cx: &mut Cx) -> Result<(Vec<Stmt>, Expr), String> {
        let Transaction { name, conn, isolation, retry, ensures, mut body, line } = t;
        let nested_in = match &conn {
            Expr::Var(c) => cx.frames.iter().rev().find(|f| f.name == *c).map(|f| f.name.clone()),
            _ => None,
        };
        if nested_in.is_none() && cx.in_tx() {
            return Err(self.refuse(
                line,
                "inside a transaction, `transaction .. in` opens a nested transaction of an \
                 enclosing one: write `in` and the name of that transaction"
                    .to_string(),
            ));
        }
        if !self.has_outcome {
            return Err(self.refuse(
                line,
                format!(
                    "a transaction evaluates to a `{OUTCOME}`, which is not declared: include \
                     \"{LIBRARY}\", and select its driver with `use Tx`"
                ),
            ));
        }
        if nested_in.is_some() && retry > 0 {
            return Err(self.refuse(
                line,
                format!(
                    "`retry {retry}` on a nested transaction: a serialization failure always ends \
                     the whole transaction, so only the outermost one retries [E2223]"
                ),
            ));
        }
        if nested_in.is_some() && isolation != Isolation::Default {
            return Err(self.refuse(
                line,
                "a nested transaction runs at the isolation level of the one around it: leave \
                 out its `isolation` clause"
                    .to_string(),
            ));
        }
        let id = self.fresh("tx");
        let tag = format!("{id}_tag");
        let code = format!("{id}_code");
        let rb = format!("{id}_rb");

        // The body, inside its frame.
        let mut conn = conn;
        self.expr(&mut conn, cx, line)?;
        let outer_locals = if cx.in_tx() { None } else { Some(std::mem::take(&mut cx.locals)) };
        cx.frames.push(Frame {
            name: name.clone(),
            id: id.clone(),
            nested: nested_in.is_some(),
            savepoints: Vec::new(),
            hooks: Vec::new(),
            locks: HashSet::new(),
            locals_from: cx.locals.len(),
            taken: Vec::new(),
        });
        let (loops, boundary, nesting) = (cx.loops, cx.boundary, cx.nesting);
        let saved = std::mem::take(&mut cx.raised);
        cx.loops = 0;
        cx.nesting = 0;
        cx.boundary = Some("the transaction body");
        cx.locals.push(HashSet::from([name.clone()]));
        let mut ens = ensures;
        let mut r = self.block(&mut body, cx, line);
        if r.is_ok() {
            r = ens.iter_mut().try_for_each(|p| self.expr(p, cx, line));
        }
        cx.locals.pop();
        cx.loops = loops;
        cx.nesting = nesting;
        cx.boundary = boundary;
        let raised = std::mem::replace(&mut cx.raised, saved);
        let frame = cx.frames.pop().unwrap();
        if let Some(l) = outer_locals {
            cx.locals = l;
        }
        r?;
        // Every flag a `break` of this body raised belongs to this transaction.
        debug_assert!(raised.iter().all(|f| f.starts_with(&id)));

        sink(&mut body, line);
        let ends_in_rollback = matches!(body.stmts.last(), Some(Stmt::Break));
        let not_ensured = ens
            .into_iter()
            .map(|p| Expr::Unary(UnOp::Not, Box::new(p)))
            .reduce(|a, b| bin(BinOp::Or, a, b));

        let mut pre = vec![
            let_(true, &tag, Expr::Int(FAILED)),
            let_(true, &code, Expr::Int(0)),
            let_(true, &rb, Expr::Int(0)),
        ];
        match nested_in {
            Some(outer) => {
                let label = Expr::Str(id.clone());
                let opened = format!("{id}_sp");
                pre.push(let_(false, &opened, call("tx_savepoint", vec![var(&outer), label.clone()])));
                let mut attempt = vec![
                    when(is_set(&opened), vec![set(&code, var(&opened)), Stmt::Break], line),
                    let_(false, &name, var(&outer)),
                ];
                attempt.extend(body.stmts);
                if !ends_in_rollback {
                    if let Some(c) = not_ensured {
                        attempt.push(when(
                            c,
                            vec![set(&code, Expr::Int(ENSURES_FAILED)), set(&rb, Expr::Int(2)), Stmt::Break],
                            line,
                        ));
                    }
                    attempt.push(set(&code, call("tx_release", vec![var(&name), label.clone()])));
                    attempt.push(when(
                        bin(BinOp::Eq, var(&code), Expr::Int(0)),
                        vec![set(&tag, Expr::Int(COMMITTED))],
                        line,
                    ));
                    attempt.push(Stmt::Break);
                }
                pre.push(forever(block(attempt, line)));
                pre.push(when(
                    is_set(&rb),
                    vec![
                        Stmt::Expr(call("tx_rollback_to", vec![var(&outer), label.clone()])),
                        Stmt::Expr(call("tx_release", vec![var(&outer), label])),
                        when(
                            bin(BinOp::Eq, var(&rb), Expr::Int(1)),
                            vec![set(&tag, Expr::Int(ROLLED_BACK))],
                            line,
                        ),
                    ],
                    line,
                ));
            }
            None => {
                let tries = format!("{id}_try");
                let handle = format!("{id}_h");
                let result = format!("{id}_r");
                pre.push(let_(true, &tries, Expr::Int(0)));
                pre.push(let_(true, &handle, Expr::Int(0)));
                let mut attempt = vec![
                    set(&handle, call("tx_begin", vec![conn, Expr::Int(level(isolation))])),
                    when(
                        bin(BinOp::Lt, var(&handle), Expr::Int(0)),
                        vec![set(&code, bin(BinOp::Sub, Expr::Int(0), var(&handle))), Stmt::Break],
                        line,
                    ),
                    let_(false, &name, var(&handle)),
                ];
                for (flag, _) in &frame.hooks {
                    attempt.push(let_(true, flag, Expr::Int(0)));
                }
                attempt.extend(body.stmts);
                if !ends_in_rollback {
                    if let Some(c) = not_ensured {
                        attempt.push(when(
                            c,
                            vec![
                                Stmt::Expr(call("tx_rollback", vec![var(&name)])),
                                set(&code, Expr::Int(ENSURES_FAILED)),
                                Stmt::Break,
                            ],
                            line,
                        ));
                    }
                    attempt.push(let_(false, &result, call("tx_commit", vec![var(&name)])));
                    let mut committed = vec![set(&tag, Expr::Int(COMMITTED))];
                    for (flag, hook) in frame.hooks {
                        committed.push(Stmt::Expr(Expr::If {
                            cond: Box::new(is_set(&flag)),
                            then_branch: Box::new(hook),
                            else_branch: None,
                        }));
                    }
                    committed.push(Stmt::Break);
                    attempt.push(when(bin(BinOp::Eq, var(&result), Expr::Int(0)), committed, line));
                    let retryable = call("tx_retryable", vec![var(&result)]);
                    if retry > 0 {
                        attempt.push(when(
                            bin(
                                BinOp::And,
                                retryable.clone(),
                                bin(BinOp::Lt, var(&tries), Expr::Int(retry as i64)),
                            ),
                            vec![
                                set(&tries, bin(BinOp::Add, var(&tries), Expr::Int(1))),
                                Stmt::Expr(call("tx_sleep_ms", vec![call("tx_backoff_ms", vec![var(&tries)])])),
                                Stmt::Continue,
                            ],
                            line,
                        ));
                    }
                    attempt.push(when_else(
                        retryable,
                        vec![set(&tag, Expr::Int(EXHAUSTED))],
                        vec![set(&code, var(&result))],
                        line,
                    ));
                    attempt.push(Stmt::Break);
                }
                pre.push(forever(block(attempt, line)));
                pre.push(when(
                    is_set(&rb),
                    vec![
                        Stmt::Expr(call("tx_rollback", vec![var(&handle)])),
                        set(&tag, Expr::Int(ROLLED_BACK)),
                    ],
                    line,
                ));
            }
        }
        Ok((pre, call("tx_outcome", vec![var(&tag), var(&code)])))
    }
}

/// The refusal of a call that reaches an irreversible effect, naming the way to it.
fn irreversible(path: &[String]) -> String {
    let mut way = format!("the transaction body calls {}", path[0]);
    for step in &path[1..] {
        way.push_str(&format!(", which calls {step}"));
    }
    format!(
        "{way}: an effect outside the database that a rollback or a retry cannot undo. Move it \
         into an `after commit` block, or mark the function that does it `#[idempotent]` when \
         running it again is harmless, or `#[effect(reversible)]` when it acts through the \
         transaction's own connection [E2225]"
    )
}

/// A body's tail becomes its last statement: the value of a transaction or savepoint body is not
/// used.
fn sink(b: &mut Block, line: u32) {
    if let Some(t) = b.tail.take() {
        let at = b.stmt_lines.get(b.stmts.len()).copied().unwrap_or(line);
        b.stmt_lines.truncate(b.stmts.len());
        b.push_stmt(Stmt::Expr(*t), at);
    }
}

/// The body of a loop that runs once: the body, then a `break` unless it already ends in one.
fn close_once(mut b: Block, line: u32) -> Block {
    if !matches!(b.stmts.last(), Some(Stmt::Break)) {
        b.push_stmt(Stmt::Break, line);
    }
    b
}

// ── finding part B ───────────────────────────────────────────────────────────────────────────

/// Whether a block holds any construct of part B, at any depth.
fn block_has_part_b(b: &Block) -> bool {
    b.stmts.iter().any(stmt_has_part_b) || b.tail.as_deref().is_some_and(expr_has_part_b)
}

fn stmt_has_part_b(s: &Stmt) -> bool {
    match s {
        Stmt::Tx(_) => true,
        Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Spawn(value) => expr_has_part_b(value),
        Stmt::Return(v) => v.as_ref().is_some_and(expr_has_part_b),
        Stmt::Assign { target, value } => expr_has_part_b(target) || expr_has_part_b(value),
        Stmt::For { cond, invariant, body, .. } => {
            cond.as_ref().is_some_and(expr_has_part_b)
                || invariant.iter().any(expr_has_part_b)
                || block_has_part_b(body)
        }
        Stmt::Break | Stmt::Continue => false,
        Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            peers.iter().any(expr_has_part_b)
        }
        Stmt::GraphLet { nodes, yield_expr, .. } => {
            nodes.iter().any(|(_, e)| expr_has_part_b(e)) || expr_has_part_b(yield_expr)
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => block_has_part_b(body),
    }
}

fn expr_has_part_b(e: &Expr) -> bool {
    match e {
        Expr::Tx(_) => true,
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => false,
        Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => expr_has_part_b(b),
        Expr::Binary(_, l, r) | Expr::Index(l, r) => expr_has_part_b(l) || expr_has_part_b(r),
        Expr::Call(c, args) => expr_has_part_b(c) || args.iter().any(|a| expr_has_part_b(&a.value)),
        Expr::List(items) => items.iter().any(expr_has_part_b),
        Expr::SliceRange(b, lo, hi) => {
            expr_has_part_b(b)
                || lo.as_deref().is_some_and(expr_has_part_b)
                || hi.as_deref().is_some_and(expr_has_part_b)
        }
        Expr::StructLit(_, fields) => fields.iter().any(|(_, v)| expr_has_part_b(v)),
        Expr::If { cond, then_branch, else_branch } => {
            expr_has_part_b(cond)
                || block_has_part_b(then_branch)
                || else_branch.as_deref().is_some_and(block_has_part_b)
        }
        Expr::Match { scrutinee, arms } => {
            expr_has_part_b(scrutinee) || arms.iter().any(|a| block_has_part_b(&a.body))
        }
        Expr::Fork { body, .. } => block_has_part_b(body),
    }
}

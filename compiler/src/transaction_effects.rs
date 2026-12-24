// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0022 §7.1: which functions reach an effect that a rolled-back or retried transaction cannot
//! undo (E2225).
//!
//! A function is irreversible when its body, or a function it calls, does one of: a `syscall` that
//! acts outside the process, `print`/`print_int`/`print_char`/`write`/`serial_print`, `spawn`,
//! `par`, `graph`, `fork`, or a channel `send`. A `syscall` acts outside the process unless it is
//! one of a short list that only reads or touches the process's own state (memory, clocks, its own
//! identity, waiting, `read`), named by its `SYS_*` constant or, written as a bare number, by its
//! x86-64 Linux number. Every other `syscall`, a number the compiler cannot read included, is
//! irreversible.
//!
//! The search stops at a function marked `#[effect(reversible)]` (it acts through the transaction's
//! own connection, so it is undone with it) or `#[idempotent]` (running it again is harmless), and
//! at the methods of the driver interface `Tx`, which are the transaction's own connection.
//! A call through a method or a function value is not followed.

use crate::ast::{Block, Expr, Function, Global, Stmt, TxExpr, TxStmt};
use std::collections::HashMap;

/// The builtins that write outside the program.
const OUTPUT_BUILTINS: &[&str] = &["print", "print_int", "print_char", "print_int_signed", "write", "serial_print"];

/// The channel operation that hands a message to another thread (`lib/x86_64/linux/channel.snd`).
const CHANNEL_SEND: &str = "send";

/// The methods of the driver interface `Tx` (`lib/any/db/tx.snd`).
pub const TX_PORT: &[&str] = &[
    "tx_begin",
    "tx_commit",
    "tx_rollback",
    "tx_savepoint",
    "tx_release",
    "tx_rollback_to",
    "tx_lock_row",
    "tx_exec",
    "tx_query",
    "tx_rows_ordered",
    "tx_sleep_ms",
];

/// The attributes that stop the search.
pub const EXEMPTING: &[&str] = &["effect(reversible)", "idempotent"];

/// The system calls that act only inside the process, by their `SYS_*` name.
const LOCAL_SYSCALLS: &[&str] = &[
    "read", "pread64", "readv", "mmap", "mprotect", "munmap", "brk", "mremap", "madvise",
    "rt_sigaction", "rt_sigprocmask", "rt_sigreturn", "sigaltstack", "nanosleep", "clock_nanosleep",
    "clock_gettime", "clock_getres", "gettimeofday", "time", "getpid", "getppid", "gettid", "getuid",
    "geteuid", "getgid", "getegid", "getcwd", "uname", "getrusage", "getrlimit", "prlimit64",
    "sched_yield", "sched_getaffinity", "futex", "set_tid_address", "arch_prctl", "fstat", "stat",
    "lstat", "newfstatat", "statx", "lseek", "access", "faccessat", "readlink", "getdents64",
    "getrandom", "poll", "ppoll", "select", "epoll_wait", "exit", "exit_group",
];

/// The same system calls by their x86-64 Linux number, for a `syscall` written with a bare number.
const LOCAL_SYSCALL_NUMBERS: &[i64] = &[
    0, 17, 19, 9, 10, 11, 12, 25, 28, 13, 14, 15, 131, 35, 230, 228, 229, 96, 201, 39, 110, 186,
    102, 107, 104, 108, 79, 63, 98, 97, 302, 24, 204, 202, 218, 158, 5, 4, 6, 262, 332, 8, 21, 269,
    89, 217, 318, 7, 271, 23, 232, 60, 231,
];

/// What a call reaches: the functions on the way, then the effect, as it reads in a message.
pub type Path = Vec<String>;

/// The irreversible effect each function of the program reaches, worked out once.
pub struct Effects {
    bodies: HashMap<String, Option<Block>>,
    numbers: HashMap<String, i64>,
    memo: std::cell::RefCell<HashMap<String, Option<Path>>>,
}

impl Effects {
    pub fn of(funcs: &[Function], globals: &[Global]) -> Effects {
        let mut bodies = HashMap::new();
        for f in funcs {
            let exempt = f.attrs.iter().any(|a| EXEMPTING.contains(&a.as_str())) || TX_PORT.contains(&f.name.as_str());
            bodies.insert(f.name.clone(), if exempt { None } else { Some(f.body.clone()) });
        }
        let numbers = globals
            .iter()
            .filter_map(|g| match (&g.init, g.mutable) {
                (Expr::Int(n), false) => Some((g.name.clone(), *n)),
                _ => None,
            })
            .collect();
        Effects { bodies, numbers, memo: Default::default() }
    }

    /// The path from a call of `callee` with `args` to an irreversible effect, if there is one.
    pub fn of_call(&self, callee: &str, args: &[Expr]) -> Option<Path> {
        let name = callee.split('<').next().unwrap_or(callee);
        if let Some(effect) = self.builtin(name, args) {
            return Some(vec![effect]);
        }
        let mut seen = Vec::new();
        self.reach(name, &mut seen).map(|mut p| {
            p.insert(0, format!("`{name}`"));
            p
        })
    }

    /// What a call of a name that is not a function of the program does, when it is irreversible.
    fn builtin(&self, name: &str, args: &[Expr]) -> Option<String> {
        if self.bodies.contains_key(name) {
            return None;
        }
        if OUTPUT_BUILTINS.contains(&name) || name == CHANNEL_SEND {
            return Some(format!("`{name}`"));
        }
        if name != "syscall" {
            return None;
        }
        match args.first() {
            Some(Expr::Var(n)) => {
                if let Some(sys) = n.strip_prefix("SYS_") {
                    (!LOCAL_SYSCALLS.contains(&sys)).then(|| format!("`syscall({n}, ..)`"))
                } else {
                    match self.numbers.get(n) {
                        Some(k) if LOCAL_SYSCALL_NUMBERS.contains(k) => None,
                        _ => Some(format!("`syscall({n}, ..)`")),
                    }
                }
            }
            Some(Expr::Int(k)) => (!LOCAL_SYSCALL_NUMBERS.contains(k)).then(|| format!("`syscall({k}, ..)`")),
            _ => Some("a `syscall` whose number the compiler cannot read".to_string()),
        }
    }

    /// The rest of the path from inside the function `name`. A function already on the way is
    /// not entered again: a cycle adds nothing a first visit did not find.
    fn reach(&self, name: &str, seen: &mut Vec<String>) -> Option<Path> {
        if let Some(known) = self.memo.borrow().get(name) {
            return known.clone();
        }
        let Some(Some(body)) = self.bodies.get(name) else { return None };
        if seen.iter().any(|s| s == name) {
            return None;
        }
        seen.push(name.to_string());
        let mut scan = Scan::default();
        scan.block(body);
        let mut found = None;
        for step in scan.steps {
            match step {
                Step::Effect(e) => found = Some(vec![e]),
                Step::Call(c, args) => {
                    let c = c.split('<').next().unwrap_or(&c).to_string();
                    if let Some(e) = self.builtin(&c, &args) {
                        found = Some(vec![e]);
                    } else if let Some(mut p) = self.reach(&c, seen) {
                        p.insert(0, format!("`{c}`"));
                        found = Some(p);
                    }
                }
            }
            if found.is_some() {
                break;
            }
        }
        seen.pop();
        self.memo.borrow_mut().insert(name.to_string(), found.clone());
        found
    }
}

enum Step {
    Effect(String),
    Call(String, Vec<Expr>),
}

/// The calls and the direct effects of a body, in the order they are written.
#[derive(Default)]
struct Scan {
    steps: Vec<Step>,
}

impl Scan {
    fn block(&mut self, b: &Block) {
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = b.tail.as_deref() {
            self.expr(t);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { value, .. } | Stmt::Expr(value) => self.expr(value),
            Stmt::Return(v) => {
                if let Some(v) = v {
                    self.expr(v);
                }
            }
            Stmt::Assign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.block(body);
            }
            Stmt::Break | Stmt::Continue => {}
            Stmt::Spawn(_) => self.steps.push(Step::Effect("`spawn`".to_string())),
            Stmt::Par(_) | Stmt::ParLet { .. } | Stmt::ParReduce { .. } => {
                self.steps.push(Step::Effect("`par`".to_string()))
            }
            Stmt::GraphLet { .. } => self.steps.push(Step::Effect("`graph`".to_string())),
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body),
            Stmt::Tx(t) => match t {
                TxStmt::Savepoint { body, .. } | TxStmt::AfterCommit(body, _) => self.block(body),
                TxStmt::Rollback(Some(c), _) => self.expr(c),
                TxStmt::Rollback(None, _) | TxStmt::RollbackTo(..) => {}
            },
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
            Expr::Field(b, _) | Expr::Unary(_, b) | Expr::Cast(b, _) => self.expr(b),
            Expr::Binary(_, l, r) | Expr::Index(l, r) => {
                self.expr(l);
                self.expr(r);
            }
            Expr::Call(callee, args) => {
                for a in args {
                    self.expr(&a.value);
                }
                match callee.as_ref() {
                    Expr::Var(n) => {
                        self.steps.push(Step::Call(n.clone(), args.iter().map(|a| a.value.clone()).collect()))
                    }
                    other => self.expr(other),
                }
            }
            Expr::List(items) => items.iter().for_each(|x| self.expr(x)),
            Expr::SliceRange(b, lo, hi) => {
                self.expr(b);
                if let Some(x) = lo {
                    self.expr(x);
                }
                if let Some(x) = hi {
                    self.expr(x);
                }
            }
            Expr::StructLit(_, fields) => fields.iter().for_each(|(_, x)| self.expr(x)),
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(b) = else_branch {
                    self.block(b);
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                arms.iter().for_each(|a| self.block(&a.body));
            }
            Expr::Fork { .. } => self.steps.push(Step::Effect("`fork`".to_string())),
            Expr::Tx(x) => match x.as_ref() {
                TxExpr::Transaction(t) => {
                    self.expr(&t.conn);
                    self.block(&t.body);
                }
                TxExpr::ForUpdate { call, .. } => self.expr(call),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::Parser;

    fn effects(src: &str) -> Effects {
        let mut p = Parser::new(tokenize(src));
        let funcs = p.parse_program();
        let globals = p.take_globals();
        Effects::of(&funcs, &globals)
    }

    #[test]
    fn the_path_runs_from_the_call_to_the_effect() {
        let fx = effects("fn a() -> i64 { b() }\nfn b() -> i64 {\n    print_int(1)\n    0\n}\nfn c() -> i64 { 1 }\n");
        assert_eq!(fx.of_call("a", &[]), Some(vec!["`a`".into(), "`b`".into(), "`print_int`".into()]));
        assert_eq!(fx.of_call("c", &[]), None);
    }

    #[test]
    fn a_cycle_ends_the_search_and_an_attribute_stops_it() {
        let fx = effects(
            "fn a(n: i64) -> i64 { if n > 0 { b(n - 1) } else { 0 } }\nfn b(n: i64) -> i64 { a(n) }\n\
             #[idempotent]\nfn d() -> i64 {\n    print_int(1)\n    0\n}\nfn e() -> i64 { d() }\n",
        );
        assert_eq!(fx.of_call("a", &[]), None);
        assert_eq!(fx.of_call("e", &[]), None);
    }

    #[test]
    fn a_syscall_is_local_only_when_it_is_on_the_list() {
        let fx = effects("let SYS_getpid = 39\nlet MY_WRITE = 1\nfn f() -> i64 { 0 }\n");
        assert_eq!(fx.of_call("syscall", &[Expr::Var("SYS_getpid".into())]), None);
        assert_eq!(fx.of_call("syscall", &[Expr::Int(39)]), None);
        assert!(fx.of_call("syscall", &[Expr::Var("SYS_write".into())]).is_some());
        assert!(fx.of_call("syscall", &[Expr::Var("MY_WRITE".into())]).is_some());
        assert!(fx.of_call("syscall", &[Expr::Int(62)]).is_some());
    }
}

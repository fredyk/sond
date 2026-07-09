// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Canonical dumps of the Rust front end, for the self-hosting differential (RFC-0020 §6).
//!
//! Test support only: nothing here is reachable from `sondc` itself. The Sond ports of the
//! lexer and the parser print the same text from the same input, and a test compares the two
//! byte for byte. The formats are specified in docs/rfc-0020-self-hosting.md; any change here
//! is a change to that specification.

#![allow(dead_code)]

use sondc::ast::*;
use sondc::lexer::{tokenize_located, LexPanic};
use sondc::token::Token;
use std::fmt::Write;

/// A byte string the way both dumps print it: printable ASCII as itself except `"` and `\`,
/// every other byte as `\xHH` (lower-case hex), between double quotes.
pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for &b in s.as_bytes() {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\x{b:02x}");
        }
    }
    out.push('"');
    out
}

/// The kind name of a token: its `Token` variant name.
pub fn kind_name(t: &Token) -> String {
    match t {
        Token::Int(_) => "Int".into(),
        Token::Decimal(_) => "Decimal".into(),
        Token::Str(_) => "Str".into(),
        Token::Bool(_) => "Bool".into(),
        Token::Ident(_) => "Ident".into(),
        other => format!("{other:?}"),
    }
}

/// The token dump of `src`: one line `LINE:COL Kind[ payload]` per token, then `end N`. A
/// refused character prints `error LINE:COL` alone; any other lexer panic `error panic`.
pub fn token_dump(src: &str) -> String {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let r = std::panic::catch_unwind(|| tokenize_located(src));
    std::panic::set_hook(prev);
    let (toks, lines, cols) = match r {
        Ok(v) => v,
        Err(e) => {
            return match e.downcast_ref::<LexPanic>() {
                Some(p) => format!("error {}:{}\n", p.line, p.col),
                None => "error panic\n".into(),
            };
        }
    };
    let mut out = String::new();
    for (i, t) in toks.iter().enumerate() {
        let _ = write!(out, "{}:{} {}", lines[i], cols[i], kind_name(t));
        match t {
            Token::Int(v) => {
                let _ = write!(out, " {v}");
            }
            Token::Decimal(s) => {
                let _ = write!(out, " {s}");
            }
            Token::Str(s) => {
                let _ = write!(out, " {}", quote(s));
            }
            Token::Bool(b) => {
                let _ = write!(out, " {b}");
            }
            Token::Ident(s) => {
                let _ = write!(out, " {s}");
            }
            _ => {}
        }
        out.push('\n');
    }
    let _ = writeln!(out, "end {}", toks.len());
    out
}

/// Everything `parse_program` produces, in the order the driver takes it.
pub struct Parsed {
    pub funcs: Vec<Function>,
    pub globals: Vec<Global>,
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    pub externs: Vec<Signature>,
    pub ports: Vec<PortDef>,
    pub providers: Vec<ProviderDef>,
    pub uses: Vec<UseDecl>,
}

/// Parses `src` as the driver does after include resolution (no features turned on). `Err` is
/// the canonical error line: `error LINE:COL` for a positioned refusal, `error panic` otherwise.
pub fn parse(src: &str) -> Result<Parsed, String> {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let owned = src.to_string();
    let r = std::panic::catch_unwind(move || {
        let (toks, lines, cols) = tokenize_located(&owned);
        let mut p = sondc::parser::Parser::with_positions(toks, lines, cols);
        let funcs = p.parse_program();
        Parsed {
            funcs,
            globals: p.take_globals(),
            structs: p.take_structs(),
            enums: p.take_enums(),
            externs: p.take_externs(),
            ports: p.take_ports(),
            providers: p.take_providers(),
            uses: p.take_uses(),
        }
    });
    std::panic::set_hook(prev);
    r.map_err(|e| {
        if let Some(p) = e.downcast_ref::<sondc::parser::ParsePanic>() {
            format!("error {}:{}", p.line, p.col)
        } else if let Some(p) = e.downcast_ref::<LexPanic>() {
            format!("error {}:{}", p.line, p.col)
        } else {
            "error panic".into()
        }
    })
}

/// The AST dump of `src`: the S-expression of RFC-0020 §6.2, one top-level item per line.
pub fn ast_dump(src: &str) -> String {
    match parse(src) {
        Ok(p) => dump_parsed(&p),
        Err(e) => format!("{e}\n"),
    }
}

pub fn dump_parsed(p: &Parsed) -> String {
    let mut out = String::new();
    for f in &p.funcs {
        let _ = writeln!(out, "{}", function(f));
    }
    for g in &p.globals {
        let _ = writeln!(
            out,
            "(global {} {} {} {} {} {})",
            vis(g.vis),
            mutability(g.mutable),
            g.name,
            opt_int(g.array_len),
            opt_ty(&g.ty),
            expr(&g.init)
        );
    }
    for s in &p.structs {
        let _ = writeln!(out, "(struct {} {}{})", vis(s.vis), s.name, params_tail(&s.fields));
    }
    for e in &p.enums {
        let mut v = String::new();
        for var in &e.variants {
            let _ = write!(v, " (variant {} {})", var.name, opt_ty(&var.payload));
        }
        let _ = writeln!(out, "(enum {} {}{})", vis(e.vis), e.name, v);
    }
    for s in &p.externs {
        let _ = writeln!(out, "(extern {})", signature(s));
    }
    for port in &p.ports {
        let mut m = String::new();
        for s in &port.methods {
            let _ = write!(m, " (sig {})", signature(s));
        }
        let _ = writeln!(out, "(port {} {}{})", vis(port.vis), port.name, m);
    }
    for pr in &p.providers {
        let mut m = String::new();
        for f in &pr.methods {
            let _ = write!(m, " {}", function(f));
        }
        let _ = writeln!(out, "(impl-for {} {}{})", pr.port, pr.target, m);
    }
    for u in &p.uses {
        let _ = writeln!(out, "(use {})", u.port);
    }
    out
}

fn vis(v: Visibility) -> &'static str {
    match v {
        Visibility::Pub => "pub",
        Visibility::Priv => "priv",
    }
}

fn mutability(m: bool) -> &'static str {
    if m { "mut" } else { "const" }
}

fn opt_int(v: Option<i64>) -> String {
    v.map_or("nil".into(), |n| n.to_string())
}

fn opt_name(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| "nil".into())
}

fn ty(t: &Type) -> String {
    match t {
        Type::Named(n) => format!("(named {n})"),
        Type::Ptr(inner) => format!("(ptr {})", ty(inner)),
        Type::View(inner, len) => format!("(view {} {})", ty(inner), opt_name(len)),
    }
}

fn opt_ty(t: &Option<Type>) -> String {
    t.as_ref().map_or("nil".into(), ty)
}

fn params_tail(ps: &[Param]) -> String {
    let mut s = String::new();
    for p in ps {
        let _ = write!(s, " ({} {})", p.name, ty(&p.ty));
    }
    s
}

fn exprs(tag: &str, es: &[Expr]) -> String {
    let mut s = format!("({tag}");
    for e in es {
        s.push(' ');
        s.push_str(&expr(e));
    }
    s.push(')');
    s
}

fn names(tag: &str, ns: &[String]) -> String {
    let mut s = format!("({tag}");
    for n in ns {
        s.push(' ');
        s.push_str(n);
    }
    s.push(')');
    s
}

fn signature(s: &Signature) -> String {
    format!(
        "{} {} (params{}) (ret {} {}) {} {} {}",
        vis(s.vis),
        s.name,
        params_tail(&s.params),
        opt_name(&s.ret_name),
        opt_ty(&s.ret),
        exprs("requires", &s.requires),
        exprs("ensures", &s.ensures),
        names("effects", &s.effects)
    )
}

fn function(f: &Function) -> String {
    let mut flags = Vec::new();
    if f.is_interrupt {
        flags.push("interrupt");
    }
    if f.is_wrapping {
        flags.push("wrapping");
    }
    if f.is_test {
        flags.push("test");
    }
    if f.is_harness {
        flags.push("harness");
    }
    format!(
        "(fn {} {} (flags{}) (test-name {}) (params{}) (ret {} {}) {} {} {} {} {})",
        vis(f.vis),
        f.name,
        flags.iter().map(|x| format!(" {x}")).collect::<String>(),
        f.test_name.as_deref().map_or("nil".into(), quote),
        params_tail(&f.params),
        opt_name(&f.ret_name),
        opt_ty(&f.ret),
        exprs("requires", &f.requires),
        exprs("ensures", &f.ensures),
        names("effects", &f.effects),
        names("target-features", &f.target_features),
        block(&f.body)
    )
}

fn block(b: &Block) -> String {
    let mut s = String::from("(block (lines");
    for l in &b.stmt_lines {
        let _ = write!(s, " {l}");
    }
    s.push(')');
    for st in &b.stmts {
        s.push(' ');
        s.push_str(&stmt(st));
    }
    let _ = write!(
        s,
        " (tail {}))",
        b.tail.as_ref().map_or("nil".into(), |e| expr(e))
    );
    s
}

fn binop(op: &BinOp) -> &'static str {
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
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::Implies => "implies",
        BinOp::In => "in",
    }
}

fn stmt(s: &Stmt) -> String {
    match s {
        Stmt::Let {
            mutable,
            name,
            ty: t,
            value,
            array_len,
            refinement,
        } => format!(
            "(let {} {} {} {} {} {})",
            mutability(*mutable),
            name,
            opt_ty(t),
            opt_int(*array_len),
            expr(value),
            exprs("where", refinement)
        ),
        Stmt::Assign { target, value } => format!("(assign {} {})", expr(target), expr(value)),
        Stmt::Return(e) => format!("(return {})", e.as_ref().map_or("nil".into(), expr)),
        Stmt::For {
            cond,
            invariant,
            body,
            is_range_for,
        } => format!(
            "(for {} {} {} {})",
            if *is_range_for { "range" } else { "plain" },
            cond.as_ref().map_or("nil".into(), expr),
            exprs("invariant", invariant),
            block(body)
        ),
        Stmt::Break => "(break)".into(),
        Stmt::Continue => "(continue)".into(),
        Stmt::Expr(e) => format!("(expr {})", expr(e)),
        Stmt::Spawn(e) => format!("(spawn {})", expr(e)),
        Stmt::Par(peers) => exprs("par", peers),
        Stmt::ParLet {
            mutable,
            names: ns,
            peers,
        } => format!(
            "(par-let {} {} {})",
            mutability(*mutable),
            names("names", ns),
            exprs("peers", peers)
        ),
        Stmt::ParReduce {
            mutable,
            name,
            op,
            peers,
        } => format!(
            "(par-reduce {} {} {} {})",
            mutability(*mutable),
            name,
            binop(op),
            exprs("peers", peers)
        ),
        Stmt::GraphLet {
            mutable,
            name,
            nodes,
            yield_expr,
        } => {
            let mut s = format!("(graph-let {} {}", mutability(*mutable), name);
            for (n, e) in nodes {
                let _ = write!(s, " (node {} {})", n, expr(e));
            }
            let _ = write!(s, " (yield {}))", expr(yield_expr));
            s
        }
        Stmt::Lock { name, body } => format!("(lock {} {})", name, block(body)),
        Stmt::Arena { name, body } => format!("(arena {} {})", name, block(body)),
        Stmt::Tx(TxStmt::Savepoint { name, body, .. }) => format!("(savepoint {} {})", name, block(body)),
        Stmt::Tx(TxStmt::Rollback(code, _)) => {
            format!("(rollback {})", code.as_ref().map_or("nil".into(), expr))
        }
        Stmt::Tx(TxStmt::RollbackTo(name, _)) => format!("(rollback-to {name})"),
        Stmt::Tx(TxStmt::AfterCommit(body, _)) => format!("(after-commit {})", block(body)),
    }
}

fn expr(e: &Expr) -> String {
    match e {
        Expr::Int(v) => format!("(int {v})"),
        Expr::Decimal(s) => format!("(decimal {s})"),
        Expr::Str(s) => format!("(str {})", quote(s)),
        Expr::Bool(b) => format!("(bool {b})"),
        Expr::Var(n) => format!("(var {n})"),
        Expr::Field(b, f) => format!("(field {} {})", expr(b), f),
        Expr::Call(callee, args) => {
            let mut s = format!("(call {}", expr(callee));
            for a in args {
                let _ = write!(s, " (arg {} {})", opt_name(&a.name), expr(&a.value));
            }
            s.push(')');
            s
        }
        Expr::List(items) => exprs("list", items),
        Expr::Index(b, i) => format!("(index {} {})", expr(b), expr(i)),
        Expr::SliceRange(b, lo, hi) => format!(
            "(slice {} {} {})",
            expr(b),
            lo.as_ref().map_or("nil".into(), |x| expr(x)),
            hi.as_ref().map_or("nil".into(), |x| expr(x))
        ),
        Expr::StructLit(name, fields) => {
            let mut s = format!("(struct-lit {name}");
            for (f, v) in fields {
                let _ = write!(s, " ({} {})", f, expr(v));
            }
            s.push(')');
            s
        }
        Expr::Unary(op, x) => {
            let o = match op {
                UnOp::Not => "not",
                UnOp::Neg => "neg",
                UnOp::BitNot => "bitnot",
                UnOp::Deref => "deref",
            };
            format!("(unary {o} {})", expr(x))
        }
        Expr::Binary(op, l, r) => format!("(binary {} {} {})", binop(op), expr(l), expr(r)),
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => format!(
            "(if {} {} {})",
            expr(cond),
            block(then_branch),
            else_branch.as_ref().map_or("nil".into(), |b| block(b))
        ),
        Expr::Match { scrutinee, arms } => {
            let mut s = format!("(match {}", expr(scrutinee));
            for a in arms {
                let _ = write!(
                    s,
                    " (arm {} {} {})",
                    a.variant,
                    opt_name(&a.binding),
                    block(&a.body)
                );
            }
            s.push(')');
            s
        }
        Expr::Fork {
            captures,
            body,
            site,
        } => format!("(fork ({}) {} {site})", captures.join(" "), block(body)),
        Expr::Cast(x, t) => format!("(cast {} {})", expr(x), ty(t)),
        Expr::Tx(x) => match x.as_ref() {
            TxExpr::Transaction(t) => format!(
                "(transaction {} {} {:?} {} {} {})",
                t.name,
                expr(&t.conn),
                t.isolation,
                t.retry,
                exprs("ensures", &t.ensures),
                block(&t.body)
            ),
            TxExpr::ForUpdate { call, mode, .. } => format!("(for-update {} {:?})", expr(call), mode),
        },
    }
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0006 section 8, point 1: the CONTRACT hash of a module.
//!
//! A package has two hashes. The implementation hash is taken over the bytes of every `.snd` file
//! (`deps::canonical_hash`); the contract hash is taken over the module's public interface only, so
//! a change to a body, a comment, a private helper or the order of declarations leaves it alone,
//! and a change to anything a caller relies on moves it.
//!
//! The canonical text (version 1) is the line `sond-iface/1` followed by one block per `pub fn`
//! and `pub struct`, the blocks sorted by (name, kind, text) bytewise, `fn` before `struct`:
//!
//! ```text
//! fn NAME(P1: T1, P2: T2) -> T        `-> (R: T)` for a named return, nothing for unit
//! requires E                          one line per proposition, in the written order
//! ensures E                           one line per proposition, in the written order
//! effects [A, B]                      only when a clause is written; names sorted, deduplicated
//! struct NAME { F1: T1, F2: T2 }      fields in declaration order (`struct NAME {}` when empty)
//! ```
//!
//! Every line ends in `\n`. A type is written as the source spells it after parsing (`i64`, `*T`,
//! `T[n]`, `T[]`; a capability `Cap[X]` is `Cap__X`). An expression E is written fully
//! parenthesised, so two contracts render alike only when they parse alike: a binary operation is
//! `(L op R)`, a unary one `(op E)` (`not ` for logical negation), a cast `(E as T)`, a call
//! `F(A, k=B)`, a field `E.f`, an index `E[I]`, a range `E[L:H]`, a list `[A, B]`, a struct
//! literal `N { f: E }`, an `if` `(if C {T} else {F})` and a `match`
//! `(match S {V(x) => {B}, W => {B}})`. Integers are decimal, decimals keep their lexeme, and a
//! string is quoted with `\\`, `\"`, `\n`, `\r`, `\t` escaped and every other control character
//! written `\u{HEX}`. A branch inside a contract is an expression: a statement there has no
//! canonical form and is refused.
//!
//! The contract hash is SHA-256 of that text, in lowercase hex.
//!
//! A module is a directory: every `.snd` file under it except the `_test.snd` ones, read in the
//! byte order of their relative paths, the way the implementation hash reads them. Lines that only
//! wire files together (`include`, `import`, the `unsafe` declaration and a `#[feature(..)]` gate
//! on one of those) are blanked before parsing; items gated on a feature are read with no feature
//! active, which is the default build.

use crate::ast::{BinOp, Block, Expr, Function, StructDef, Type, UnOp, Visibility};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The first line of every canonical interface text. A later version of the form changes it.
pub const FORM: &str = "sond-iface/1\n";

/// The canonical interface text of a set of parsed declarations.
pub fn interface_text(funcs: &[Function], structs: &[StructDef]) -> Result<String, String> {
    let mut items: Vec<(String, u8, String)> = Vec::new();
    for f in funcs
        .iter()
        .filter(|f| f.vis == Visibility::Pub && !f.is_test && !f.is_harness)
    {
        items.push((f.name.clone(), 0, fn_block(f)?));
    }
    for s in structs.iter().filter(|s| s.vis == Visibility::Pub) {
        items.push((s.name.clone(), 1, struct_block(s)));
    }
    items.sort();
    let mut out = String::from(FORM);
    for (_, _, block) in items {
        out.push_str(&block);
    }
    Ok(out)
}

/// The contract hash of a set of parsed declarations: SHA-256 of [`interface_text`], in hex.
pub fn interface_hash(funcs: &[Function], structs: &[StructDef]) -> Result<String, String> {
    let text = interface_text(funcs, structs)?;
    Ok(crate::sha256::hex(&crate::sha256::sha256(text.as_bytes())))
}

/// The canonical interface text of the module at `path` (a directory, or a single file).
pub fn module_text(path: &Path) -> Result<String, String> {
    let (funcs, structs) = module_items(path)?;
    interface_text(&funcs, &structs)
}

/// The contract hash of the module at `path` (a directory, or a single file).
pub fn module_hash(path: &Path) -> Result<String, String> {
    let text = module_text(path)?;
    Ok(crate::sha256::hex(&crate::sha256::sha256(text.as_bytes())))
}

/// The files a module is made of, in the order they are read.
fn module_files(path: &Path) -> Result<Vec<PathBuf>, String> {
    if !path.is_dir() {
        return Ok(vec![path.to_path_buf()]);
    }
    let rel = crate::deps::collect_snd_files(path)
        .map_err(|e| format!("cannot read module directory {}: {e}", path.display()))?;
    Ok(rel
        .into_iter()
        .filter(|r| !r.rsplit('/').next().unwrap_or(r).ends_with("_test.snd"))
        .map(|r| path.join(r))
        .collect())
}

/// Parses every file of the module as one text and returns its functions and structs.
fn module_items(path: &Path) -> Result<(Vec<Function>, Vec<StructDef>), String> {
    let files = module_files(path)?;
    let mut text = String::new();
    // (first line of the file in `text`, the file), for naming the file a parse error is in.
    let mut starts: Vec<(u32, PathBuf)> = Vec::new();
    let mut next_line: u32 = 1;
    for f in &files {
        let src = std::fs::read_to_string(f)
            .map_err(|e| format!("cannot read {}: {e}", f.display()))?;
        let mut chunk = blank_wiring(&src);
        if !chunk.ends_with('\n') {
            chunk.push('\n');
        }
        starts.push((next_line, f.clone()));
        next_line += chunk.matches('\n').count() as u32;
        text.push_str(&chunk);
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (toks, lines, cols) = crate::lexer::tokenize_located(&text);
        let mut p = crate::parser::Parser::with_positions(toks, lines, cols);
        let funcs = p.parse_program();
        let structs = p.take_structs();
        (funcs, structs)
    }));
    std::panic::set_hook(prev);
    parsed.map_err(|e| {
        let (line, msg) = if let Some(pp) = e.downcast_ref::<crate::parser::ParsePanic>() {
            (pp.line, pp.message.clone())
        } else if let Some(lp) = e.downcast_ref::<crate::lexer::LexPanic>() {
            (lp.line, lp.message())
        } else if let Some(s) = e.downcast_ref::<String>() {
            (0, s.clone())
        } else if let Some(s) = e.downcast_ref::<&str>() {
            (0, s.to_string())
        } else {
            (0, "the parser refused it".to_string())
        };
        match starts.iter().rev().find(|(first, _)| line >= *first && line > 0) {
            Some((first, file)) => format!(
                "cannot read the interface of {}: line {}: {msg}",
                file.display(),
                line - first + 1
            ),
            None => format!("cannot read the interface of {}: {msg}", path.display()),
        }
    })
}

/// The source with every line that only wires files together blanked: blanked, not removed, so
/// every other line keeps its number.
fn blank_wiring(src: &str) -> String {
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let gate_of_wiring = t.starts_with("#[")
            && match t.find(']') {
                Some(k) => {
                    let rest = t[k + 1..].trim();
                    if rest.is_empty() {
                        lines.get(i + 1).is_some_and(|n| is_wiring(n.trim()))
                    } else {
                        is_wiring(rest)
                    }
                }
                None => false,
            };
        if t == "unsafe" || t == "unsafe;" || is_wiring(t) || gate_of_wiring {
            out.push("");
        } else {
            out.push(line);
        }
    }
    out.join("\n")
}

/// An `include "..."` or `import name` line.
fn is_wiring(t: &str) -> bool {
    if let Some(rest) = t.strip_prefix("include") {
        return rest.trim_start().starts_with('"');
    }
    if let Some(rest) = t.strip_prefix("import") {
        return rest.starts_with(|c: char| c.is_whitespace()) && !rest.trim().is_empty();
    }
    false
}

fn fn_block(f: &Function) -> Result<String, String> {
    let params = f
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, type_text(&p.ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let mut s = format!("fn {}({params})", f.name);
    match (&f.ret_name, &f.ret) {
        (Some(n), Some(t)) => s.push_str(&format!(" -> ({n}: {})", type_text(t))),
        (None, Some(t)) => s.push_str(&format!(" -> {}", type_text(t))),
        _ => {}
    }
    s.push('\n');
    let in_fn = |m: String| format!("the contract of `{}`: {m}", f.name);
    for e in &f.requires {
        s.push_str(&format!("requires {}\n", expr_text(e).map_err(in_fn)?));
    }
    for e in &f.ensures {
        s.push_str(&format!("ensures {}\n", expr_text(e).map_err(in_fn)?));
    }
    if f.declares_effects {
        let names: BTreeSet<&str> = f.effects.iter().map(String::as_str).collect();
        s.push_str(&format!(
            "effects [{}]\n",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(s)
}

fn struct_block(s: &StructDef) -> String {
    if s.fields.is_empty() {
        return format!("struct {} {{}}\n", s.name);
    }
    let fields = s
        .fields
        .iter()
        .map(|f| format!("{}: {}", f.name, type_text(&f.ty)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("struct {} {{ {fields} }}\n", s.name)
}

fn type_text(t: &Type) -> String {
    match t {
        Type::Named(s) => s.clone(),
        Type::Ptr(inner) => format!("*{}", type_text(inner)),
        Type::View(inner, Some(n)) => format!("{}[{n}]", type_text(inner)),
        Type::View(inner, None) => format!("{}[]", type_text(inner)),
    }
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn list(items: &[Expr]) -> Result<String, String> {
    Ok(items
        .iter()
        .map(expr_text)
        .collect::<Result<Vec<_>, _>>()?
        .join(", "))
}

fn block_text(b: &Block) -> Result<String, String> {
    if !b.stmts.is_empty() {
        return Err(
            "a statement inside a contract has no canonical form; write the branch as an expression"
                .to_string(),
        );
    }
    match &b.tail {
        Some(e) => Ok(format!("{{{}}}", expr_text(e)?)),
        None => Ok("{}".to_string()),
    }
}

fn expr_text(e: &Expr) -> Result<String, String> {
    Ok(match e {
        Expr::Int(n) => n.to_string(),
        Expr::Decimal(s) => s.clone(),
        Expr::Str(s) => quoted(s),
        Expr::Bool(b) => b.to_string(),
        Expr::Var(n) => n.clone(),
        Expr::Field(base, name) => format!("{}.{name}", expr_text(base)?),
        Expr::Call(callee, args) => {
            let a = args
                .iter()
                .map(|arg| -> Result<String, String> {
                    let v = expr_text(&arg.value)?;
                    Ok(match &arg.name {
                        Some(n) => format!("{n}={v}"),
                        None => v,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?
                .join(", ");
            format!("{}({a})", expr_text(callee)?)
        }
        Expr::List(items) => format!("[{}]", list(items)?),
        Expr::Index(base, idx) => format!("{}[{}]", expr_text(base)?, expr_text(idx)?),
        Expr::SliceRange(base, lo, hi) => {
            let side = |o: &Option<Box<Expr>>| -> Result<String, String> { match o {
                Some(x) => expr_text(x),
                None => Ok(String::new()),
            } };
            format!("{}[{}:{}]", expr_text(base)?, side(lo)?, side(hi)?)
        }
        Expr::StructLit(name, fields) => {
            let inner = fields
                .iter()
                .map(|(f, v)| -> Result<String, String> { Ok(format!("{f}: {}", expr_text(v)?)) })
                .collect::<Result<Vec<_>, String>>()?
                .join(", ");
            format!("{name} {{ {inner} }}")
        }
        Expr::Unary(op, x) => {
            let sym = match op {
                UnOp::Not => "not ",
                UnOp::Neg => "-",
                UnOp::BitNot => "~",
                UnOp::Deref => "*",
            };
            format!("({sym}{})", expr_text(x)?)
        }
        Expr::Binary(op, l, r) => {
            format!("({} {} {})", expr_text(l)?, binop(op), expr_text(r)?)
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => match else_branch {
            Some(els) => format!(
                "(if {} {} else {})",
                expr_text(cond)?,
                block_text(then_branch)?,
                block_text(els)?
            ),
            None => format!("(if {} {})", expr_text(cond)?, block_text(then_branch)?),
        },
        Expr::Match { scrutinee, arms } => {
            let arms = arms
                .iter()
                .map(|a| -> Result<String, String> {
                    let pat = match &a.binding {
                        Some(b) => format!("{}({b})", a.variant),
                        None => a.variant.clone(),
                    };
                    Ok(format!("{pat} => {}", block_text(&a.body)?))
                })
                .collect::<Result<Vec<_>, String>>()?
                .join(", ");
            format!("(match {} {{{arms}}})", expr_text(scrutinee)?)
        }
        Expr::Cast(inner, t) => format!("({} as {})", expr_text(inner)?, type_text(t)),
        Expr::Tx(_) => {
            return Err("a transaction inside a contract has no canonical form".to_string());
        }
        Expr::Fork { .. } => {
            return Err("a fork block inside a contract has no canonical form".to_string());
        }
    })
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
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Implies => "implies",
        BinOp::In => "in",
    }
}

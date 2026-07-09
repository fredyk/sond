// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! A pointer is its own type.
//!
//! `*T` is a pointer to one `T`. It is not an integer, and an integer is not a pointer: neither
//! direction converts implicitly in a call argument, a return, a `let`, an assignment, a struct
//! field or a global initializer. The only bridge is explicit and greppable: `ptr_from_int` for
//! an address that really is one (MMIO, a fixed hardware address, an ABI boundary). The other
//! direction does not exist: a pointer's address is learned where the memory is made,
//! `let p, at = heap_alloc_ret_addr(n)` (RFC-0028; `int_from_ptr` is removed, E2508). Re-typing a pointer over the same value is still
//! possible, but only with the existing `as`: `p as *i64`, `s as *u8`.
//!
//! A literal `0` is the one integer accepted against a pointer, and only in `==` / `!=` (the null
//! test). It is NOT accepted in an assignment or an argument.
//!
//! `peek*` / `poke*` and `x[i]` read memory through a pointer, an array, a view or a slice. A bare
//! integer value there is refused: an integer address is exactly the thing this type exists to
//! stop carrying around. The one exception kept is `string`, which is still the
//! address of text and is not migrated here.
//!
//! `Unknown` is "not known" and never produces an error. The compiler has no full inference, and
//! this pass must not guess: a false refusal is worse than a missed one.

use crate::ast::{
    Arg, BinOp, Block, Expr, Function, Global, Signature, Stmt, StructDef, Type, UnOp,
};
use std::collections::HashMap;

/// The checker's notion of a type. Integer widths are one `Int`: this pass decides pointer vs
/// integer, not width.
#[derive(Debug, Clone, PartialEq)]
pub enum KT {
    Int,
    Bool,
    Dec,
    Str,
    Unit,
    Struct(String),
    Ptr(Box<KT>),
    /// A file descriptor (`fd`): a kernel handle, its own type. It is not an integer.
    Fd,
    /// An amount of one currency (`money<EUR>`, RFC-0022): an integer of minor units whose
    /// currency is part of the type. It is not an integer, and two currencies never meet.
    Money(String),
    /// A sized/fixed view. `Some` is the length: a literal or the name of the local/parameter
    /// carrying it.
    View(Box<KT>, Option<String>),
    /// A slice: a pointer plus a runtime length.
    Slice(Box<KT>),
    /// A fixed-size array whose element type may not be known.
    Arr(Box<KT>, i64),
    Unknown,
}

impl From<&Type> for KT {
    fn from(ty: &Type) -> KT {
        match ty {
            Type::Named(name) if crate::money::currency_of(name).is_some() => {
                KT::Money(crate::money::currency_of(name).unwrap_or_default().to_string())
            }
            Type::Named(name) => match name.as_str() {
                "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "usize"
                | "isize" => KT::Int,
                "f32" | "f64" | "Money" | "Percent" => KT::Dec,
                "fd" => KT::Fd,
                "bool" => KT::Bool,
                "String" | "string" => KT::Str,
                other => KT::Struct(other.to_string()),
            },
            Type::Ptr(inner) => KT::Ptr(Box::new(KT::from(inner.as_ref()))),
            // The AST keeps both memory forms in `View`. With no length it is the slice `T[]`;
            // with a length (or the name of a length) it is the sized view `T[n]`.
            Type::View(inner, None) => KT::Slice(Box::new(KT::from(inner.as_ref()))),
            Type::View(inner, Some(len)) => {
                KT::View(Box::new(KT::from(inner.as_ref())), Some(len.clone()))
            }
        }
    }
}

fn is_ptr_like(t: &KT) -> bool {
    matches!(t, KT::Ptr(_) | KT::View(..) | KT::Slice(_))
}

/// The built-in `Pointer` of RFC-0028: a value holding an address, not a pointer.
fn is_pointer_value(t: &KT) -> bool {
    matches!(t, KT::Struct(n) if n == crate::ast::POINTER_TYPE)
}

fn is_integer(t: &KT) -> bool {
    matches!(t, KT::Int)
}

fn is_fd(t: &KT) -> bool {
    matches!(t, KT::Fd)
}

/// The source spelling of a type for a diagnostic. Struct names survive; integer widths become
/// `i64`, because the checker models them as one integer type.
fn type_name(t: &KT) -> String {
    match t {
        KT::Int => "i64".to_string(),
        KT::Bool => "bool".to_string(),
        KT::Dec => "f64".to_string(),
        KT::Str => "string".to_string(),
        KT::Unit => "()".to_string(),
        KT::Struct(name) => name.clone(),
        KT::Ptr(inner) => format!("*{}", type_name(inner)),
        KT::Fd => "fd".to_string(),
        KT::Money(code) => crate::money::type_name(code),
        KT::View(inner, Some(len)) => format!("{}[{}]", type_name(inner), len),
        KT::View(inner, None) | KT::Slice(inner) => format!("{}[]", type_name(inner)),
        KT::Arr(inner, n) => format!("{}[{}]", type_name(inner), n),
        KT::Unknown => "an unknown type".to_string(),
    }
}

/// How an expression was written, for a diagnostic that points at the caller's own text.
pub(crate) fn expr_as_written(e: &Expr) -> String {
    match e {
        Expr::Int(n) => n.to_string(),
        Expr::Decimal(s) => s.clone(),
        Expr::Str(_) => "the literal".to_string(),
        Expr::Bool(b) => b.to_string(),
        Expr::Var(name) => name.clone(),
        Expr::Field(base, field) => format!("{}.{}", expr_as_written(base), field),
        Expr::Index(base, idx) => {
            format!("{}[{}]", expr_as_written(base), expr_as_written(idx))
        }
        Expr::Unary(UnOp::Neg, inner) => format!("-{}", expr_as_written(inner)),
        Expr::Unary(UnOp::Not, inner) => format!("not {}", expr_as_written(inner)),
        Expr::Unary(UnOp::BitNot, inner) => format!("~{}", expr_as_written(inner)),
        Expr::Unary(UnOp::Deref, inner) if matches!(inner.as_ref(), Expr::Cast(..)) => {
            format!("*({})", expr_as_written(inner))
        }
        Expr::Unary(UnOp::Deref, inner) => format!("*{}", expr_as_written(inner)),
        Expr::Binary(op, l, r) => {
            let sym = match op {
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
            };
            format!("{} {} {}", expr_as_written(l), sym, expr_as_written(r))
        }
        Expr::Call(callee, _) => format!("{}()", expr_as_written(callee)),
        Expr::Cast(inner, Type::Named(n)) if crate::money::currency_of(n).is_some() => {
            match inner.as_ref() {
                Expr::Int(minor) => crate::money::literal_text(
                    *minor,
                    crate::money::currency_of(n).unwrap_or_default(),
                ),
                _ => "that amount".to_string(),
            }
        }
        Expr::Cast(inner, ty) => {
            let inner = match inner.as_ref() {
                Expr::Binary(..) => format!("({})", expr_as_written(inner)),
                _ => expr_as_written(inner),
            };
            format!("{inner} as {}", crate::generics::type_text(ty))
        }
        Expr::If { cond, .. } => format!("if {} {{ .. }}", expr_as_written(cond)),
        Expr::List(items) => {
            let shown: Vec<String> = items.iter().map(expr_as_written).collect();
            format!("[{}]", shown.join(", "))
        }
        _ => "that value".to_string(),
    }
}

/// The refusal of an assignment whose left side holds no storage (E3101).
fn not_a_place(who: &str, written: &str, target: &Expr) -> String {
    let what = match target {
        Expr::Int(_) | Expr::Decimal(_) | Expr::Bool(_) | Expr::Str(_) => "a literal",
        Expr::Call(..) => "a call",
        Expr::Binary(..) => "the result of an operator",
        Expr::Unary(..) => "the result of an operator",
        Expr::Cast(..) => "a conversion with `as`",
        Expr::If { .. } | Expr::Match { .. } => "the value of an `if` or a `match`",
        Expr::List(_) => "a list",
        Expr::StructLit(..) => "a struct literal",
        Expr::SliceRange(..) => "a range of a slice",
        _ => "a value",
    };
    format!(
        "{who}: the left side of `=` is {what} (`{written}`), which holds no storage, so nothing can be \
         assigned to it. An assignment stores into a variable, an element `a[i]`, a field `s.f` or, in \
         an `unsafe` file, `*p`. [E3101]"
    )
}

fn is_money(t: &KT) -> bool {
    matches!(t, KT::Money(_))
}

/// A plain number: what an amount must never silently become or come from.
fn is_number(t: &KT) -> bool {
    matches!(t, KT::Int | KT::Dec)
}

fn is_money_from_minor(e: &Expr) -> bool {
    matches!(e, Expr::Call(callee, _) if matches!(callee.as_ref(), Expr::Var(n) if n == "money_from_minor"))
}

/// `money_from_minor(n)` takes its currency from where its value goes, so that place must be a
/// `money<C>`. `dest` is `None` where there is no declared type at all.
fn check_money_destination(value: &Expr, dest: Option<&KT>, who: &str) -> Result<(), String> {
    if !is_money_from_minor(value) {
        return Ok(());
    }
    match dest {
        Some(KT::Money(_)) | Some(KT::Unknown) => Ok(()),
        Some(other) => Err(format!(
            "{who}: `money_from_minor(...)` makes an amount, and it goes into a `{}`. Its currency              comes from its destination: bind it to a `money<C>` (a `let` with a `money<C>`              annotation, a parameter, a field or a return value) [E2210]",
            type_name(other)
        )),
        None => Err(format!(
            "{who}: `money_from_minor(...)` needs a `money<C>` destination to take its currency              from: write `let m: money<EUR> = money_from_minor(n)` [E2210]"
        )),
    }
}

fn is_ptr_from_int(e: &Expr) -> bool {
    matches!(e, Expr::Call(callee, _) if matches!(callee.as_ref(), Expr::Var(n) if n == "ptr_from_int"))
}

/// A plain integer value is a variable/literal/field/negation. An address computation
/// (`base + off`) is deliberately not "plain": the compiler cannot tell pointer arithmetic from
/// integer arithmetic today, and refusing the computation would reject the raw-address idiom the
/// standard library still uses while catching none of the plain mistakes.
fn is_plain_value(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Int(_) | Expr::Var(_) | Expr::Field(..) | Expr::Unary(..)
    )
}

fn tail_line(block: &Block) -> u32 {
    block
        .stmt_lines
        .get(block.stmts.len())
        .copied()
        .or_else(|| block.stmt_lines.last().copied())
        .unwrap_or(0)
}

/// `*i64`, `*u8`, `*f32`...: a pointer to a number. Only a file declared `unsafe` may name one.
fn scalar_pointee(ty: &Type) -> Option<&str> {
    match ty {
        Type::Ptr(inner) => match inner.as_ref() {
            Type::Named(n)
                if matches!(
                    n.as_str(),
                    "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "f32" | "f64"
                ) =>
            {
                Some(n.as_str())
            }
            other => scalar_pointee(other),
        },
        _ => None,
    }
}

fn scalar_pointer_refusal(who: &str, n: &str) -> String {
    format!(
        "{who}: `*{n}` is not a type in a normal file: a pointer to a number or to bytes is \
         written `{n}[]` (a slice: pointer plus run-time length); `*T` is for a struct. Only a \
         file declared `unsafe` names `*{n}` [E2501]"
    )
}

fn is_raw_access(name: &str) -> bool {
    matches!(
        name,
        "peek8"
            | "peek16"
            | "peek32"
            | "peek64"
            | "poke8"
            | "poke16"
            | "poke32"
            | "poke64"
            | "peekf32"
            | "peekf64"
            | "pokef32"
            | "pokef64"
    )
}

type Fields = HashMap<String, KT>;
type Sig = (Vec<(String, KT)>, Option<KT>);

struct Checker<'a> {
    fname: &'a str,
    ret: Option<KT>,
    /// RFC-0025: the function is written in a normal (not `unsafe`) file, so raw memory access,
    /// pointer arithmetic, `ptr_from_int`, `asm` and `syscall` are refused in it.
    safe: bool,
    /// RFC-0025 section 6: the function is written in a file declared `unsafe`, so
    /// its raw operations must sit on these `unsafe { .. }` lines. `None`: no such limit (a normal
    /// file, refused by `safe`, or the compiler's own low-level text).
    blocks: Option<&'a [(u32, u32)]>,
    /// The lines of raw operations found outside every `unsafe { .. }` block, reported together
    /// once the whole function is walked.
    outside: std::cell::RefCell<std::collections::BTreeSet<u32>>,
    structs: &'a HashMap<String, Fields>,
    sigs: &'a HashMap<String, Sig>,
}

impl<'a> Checker<'a> {
    /// A raw operation at `line` in a file declared `unsafe`: remembered when it is outside every
    /// `unsafe { .. }` block. A line the parser did not stamp (0) is compiler-made and never counted.
    fn note_raw(&self, line: u32) {
        if let Some(blocks) = self.blocks {
            if line > 0 && !blocks.iter().any(|&(a, b)| a <= line && line <= b) {
                self.outside.borrow_mut().insert(line);
            }
        }
    }

    /// The refusal for the raw operations of a function found outside its `unsafe { .. }` blocks.
    fn outside_refusal(&self) -> Option<String> {
        let lines = self.outside.borrow();
        if lines.is_empty() {
            return None;
        }
        let at: Vec<String> = lines.iter().map(|l| format!("at line {l}")).collect();
        Some(format!(
            "function `{}`: raw operations outside an `unsafe {{ .. }}` block {}. In a file declared \
             `unsafe`, `*p`, pointer arithmetic, `as *T` of a number, `ptr_from_int`, `ptr_of`, `asm` \
             and `syscall` are written inside `unsafe {{ .. }}` blocks of at most {} lines. Fix: wrap \
             those lines in `unsafe {{ .. }}` [E2515]",
            self.fname,
            at.join(", "),
            crate::parser::UNSAFE_BLOCK_MAX_LINES
        ))
    }

    fn who(&self, line: u32) -> String {
        if self.fname.is_empty() {
            "a global initializer".to_string()
        } else if line > 0 {
            format!("function `{}` at line {}", self.fname, line)
        } else {
            format!("function `{}`", self.fname)
        }
    }

    /// Whether struct `s` has `field`, its own or one a parent declares (a parent is stored as an
    /// inline field named after its type).
    fn struct_has_field(&self, s: &str, field: &str, depth: usize) -> bool {
        let Some(fields) = self.structs.get(s) else {
            return true;
        };
        if fields.contains_key(field) {
            return true;
        }
        depth < 16
            && fields.iter().any(|(name, ty)| {
                matches!(ty, KT::Struct(parent) if parent == name)
                    && self.struct_has_field(name, field, depth + 1)
            })
    }

    /// A `*S` carries no length, so `p[i]` on it cannot be checked: a normal file takes an `S[]`,
    /// whose every index is proven against its `.len`, and an `unsafe` file indexes the pointer
    /// inside its `unsafe { .. }` blocks.
    fn check_struct_pointer_index(&self, base: &Expr, idx: &Expr, env: &HashMap<String, KT>, line: u32) -> Result<(), String> {
        let KT::Ptr(pointee) = self.infer(base, env) else {
            return Ok(());
        };
        let KT::Struct(s) = *pointee else {
            return Ok(());
        };
        if !self.safe {
            self.note_raw(line);
            return Ok(());
        }
        Err(format!(
            "{}: `{}[{}]` indexes `{}`, a `*{s}`, which carries no length, so the index cannot be \
             checked. Take a `{s}[]` instead (a slice: every index is proven against its `.len`), \
             or index the pointer in a file declared `unsafe` [E2501]",
            self.who(line),
            expr_as_written(base),
            expr_as_written(idx),
            expr_as_written(base)
        ))
    }

    /// The left side of `=` names a place a value can be stored into: a variable, an element
    /// `a[i]`, a field `s.f` of a struct the program names, or `*p`. Anything else (a literal, a
    /// call, arithmetic, a cast, an `if`) holds no storage; it is refused here with its line,
    /// before any later pass or back end has to decide what storing into it would mean.
    fn check_place(&self, target: &Expr, env: &HashMap<String, KT>, line: u32) -> Result<(), String> {
        let written = expr_as_written(target);
        match target {
            // A name is checked against its scope by `check_undeclared_variables` (a function's
            // name there is E3103).
            Expr::Var(_) => Ok(()),
            Expr::Index(base, idx) => {
                if matches!(
                    base.as_ref(),
                    Expr::Int(_) | Expr::Decimal(_) | Expr::Bool(_) | Expr::Str(_)
                ) {
                    return Err(not_a_place(&self.who(line), &written, target));
                }
                self.check_struct_pointer_index(base, idx, env, line)
            }
            Expr::Unary(UnOp::Deref, _) => Ok(()),
            Expr::Field(base, field) => self.check_field_place(base, field, &written, env, line),
            _ => Err(not_a_place(&self.who(line), &written, target)),
        }
    }

    /// `base.field = v`: the base must be a struct the program can name (a variable, a parameter,
    /// a global, or a field of one), and the struct must have the field.
    fn check_field_place(
        &self,
        base: &Expr,
        field: &str,
        written: &str,
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        let who = self.who(line);
        let base_written = expr_as_written(base);
        match base {
            Expr::Var(_) => {}
            Expr::Field(inner, inner_field) => {
                self.check_field_place(inner, inner_field, &base_written, env, line)?;
            }
            // `a[i].x = v`: element `i` of an array of structs is a place, `i` struct sizes
            // after element 0.
            Expr::Index(arr, idx) => self.check_struct_pointer_index(arr, idx, env, line)?,
            // `f(p).x = v` stores through the pointer `f` returns. A struct returned BY VALUE is a
            // copy that nothing reads after the statement: storing into it is refused.
            Expr::Call(..) => {
                if let KT::Struct(s) = self.infer(base, env) {
                    return Err(format!(
                        "{who}: `{written}` stores into a field of the `{s}` that `{base_written}` returns \
                         by value, a copy that nothing reads after this line. Bind it first \
                         (`let mut r = {base_written}`) and write `r.{field} = v` [E3102]"
                    ));
                }
            }
            _ => return Err(not_a_place(&who, written, base)),
        }
        let base_ty = self.infer(base, env);
        let struct_name = match &base_ty {
            KT::Struct(s) => Some(s.clone()),
            KT::Ptr(inner) => match inner.as_ref() {
                KT::Struct(s) => Some(s.clone()),
                KT::Unknown => None,
                other => {
                    return Err(format!(
                        "{who}: `{written}`: `{base_written}` is a `*{}`, a pointer to a number, not to a \
                         struct, so it has no field `{field}`. Store through it with `*{base_written} = v` \
                         [E3102]",
                        type_name(other)
                    ));
                }
            },
            // `s.ptr` and `s.len` of a slice are its two words, and they may be set.
            KT::Slice(_) if field == "ptr" || field == "len" => None,
            KT::Unknown => None,
            other => {
                let what = match other {
                    KT::View(..) | KT::Arr(..) | KT::Slice(_) | KT::Str if field == "len" => {
                        format!(
                            "the length of `{base_written}` is part of its type (`{}`) and cannot be set",
                            type_name(other)
                        )
                    }
                    _ => format!(
                        "`{base_written}` is a `{}`, not a struct, so it has no field `{field}` to store into",
                        type_name(other)
                    ),
                };
                return Err(format!("{who}: `{written}`: {what} [E3102]"));
            }
        };
        if let Some(s) = struct_name
            && !self.struct_has_field(&s, field, 0)
        {
            return Err(format!(
                "{who}: `{written}`: struct `{s}` has no field `{field}` [E3102]"
            ));
        }
        Ok(())
    }

    fn field_type(&self, struct_name: &str, field: &str) -> Option<KT> {
        self.structs
            .get(struct_name)
            .and_then(|fields| fields.get(field))
            .cloned()
    }

    /// Infers what an expression holds. Anything this pass cannot see through is `Unknown`, which
    /// never produces an error.
    fn infer(&self, e: &Expr, env: &HashMap<String, KT>) -> KT {
        match e {
            Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
            Expr::Int(_) => KT::Int,
            Expr::Decimal(_) => KT::Dec,
            Expr::Bool(_) => KT::Bool,
            // A string literal is an address to the integer world; at the type level it stays
            // text, and `string` is the kept exception.
            Expr::Str(_) => KT::Str,
            Expr::Var(name) => env.get(name).cloned().unwrap_or(KT::Unknown),
            Expr::Field(base, field) => {
                if field == "len" {
                    return KT::Int;
                }
                let bt = self.infer(base, env);
                match &bt {
                    // `.utf8` hands over the address of the bytes, a buffer with no declared
                    // length: the boundary raw peek/poke exist for.
                    KT::Str if field == "utf8" => KT::Unknown,
                    KT::Struct(name) => self.field_type(name, field).unwrap_or(KT::Unknown),
                    KT::Ptr(inner) | KT::View(inner, _) | KT::Slice(inner) => {
                        if let KT::Struct(name) = inner.as_ref() {
                            self.field_type(name, field).unwrap_or(KT::Unknown)
                        } else {
                            KT::Unknown
                        }
                    }
                    KT::Arr(inner, _) => {
                        if let KT::Struct(name) = inner.as_ref() {
                            self.field_type(name, field).unwrap_or(KT::Unknown)
                        } else {
                            KT::Unknown
                        }
                    }
                    _ => KT::Unknown,
                }
            }
            Expr::Call(callee, args) => match callee.as_ref() {
                Expr::Var(name) => match name.as_str() {
                    // `ptr_from_int` takes the destination type from the context, so its own
                    // value is unknown; `int_from_ptr` is exactly an integer.
                    "ptr_from_int" => KT::Unknown,
                    "ptr_of" => match args.first().map(|a| self.infer(&a.value, env)) {
                        Some(KT::View(inner, _) | KT::Slice(inner) | KT::Arr(inner, _)) => KT::Ptr(inner),
                        _ => KT::Unknown,
                    },
                    "int_from_ptr" => KT::Int,
                    "fd_from_int" => KT::Fd,
                    "int_from_fd" => KT::Int,
                    "fd_is_valid" => KT::Bool,
                    "money_minor" => KT::Int,
                    "money_from_minor" => KT::Unknown,
                    n if is_raw_access(n) => {
                        if n.starts_with("poke") {
                            KT::Unit
                        } else {
                            KT::Int
                        }
                    }
                    n => self
                        .sigs
                        .get(n)
                        .and_then(|(_, ret)| ret.clone())
                        .unwrap_or(KT::Unknown),
                },
                _ => KT::Unknown,
            },
            Expr::List(_) => KT::Unknown,
            Expr::Index(base, _) => match self.infer(base, env) {
                KT::Arr(elem, _) | KT::View(elem, _) | KT::Slice(elem) | KT::Ptr(elem) => {
                    *elem
                }
                _ => KT::Unknown,
            },
            Expr::SliceRange(..) => KT::Unknown,
            Expr::StructLit(name, _) => KT::Struct(name.clone()),
            Expr::Unary(op, inner) => match op {
                UnOp::Not => KT::Bool,
                UnOp::Neg | UnOp::BitNot => self.infer(inner, env),
                UnOp::Deref => match self.infer(inner, env) {
                    KT::Ptr(pointee) => *pointee,
                    _ => KT::Unknown,
                },
            },
            Expr::Binary(op, l, r) => match op {
                BinOp::And
                | BinOp::Or
                | BinOp::Implies
                | BinOp::In
                | BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Gt
                | BinOp::Le
                | BinOp::Ge => KT::Bool,
                _ => {
                    let lt = self.infer(l, env);
                    let rt = self.infer(r, env);
                    match (&lt, &rt) {
                        (KT::Int, KT::Int) => KT::Int,
                        (KT::Dec, KT::Dec) => KT::Dec,
                        (KT::Money(a), KT::Money(b))
                            if a == b && matches!(op, BinOp::Add | BinOp::Sub) =>
                        {
                            lt.clone()
                        }
                        (KT::Money(_), KT::Int) | (KT::Int, KT::Money(_))
                            if matches!(op, BinOp::Mul) =>
                        {
                            if is_money(&lt) { lt.clone() } else { rt.clone() }
                        }
                        _ => KT::Unknown,
                    }
                }
            },
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                let then_ty = then_branch
                    .tail
                    .as_deref()
                    .map(|t| self.infer(t, env))
                    .unwrap_or(KT::Unit);
                match else_branch {
                    Some(eb) => {
                        let else_ty = eb
                            .tail
                            .as_deref()
                            .map(|t| self.infer(t, env))
                            .unwrap_or(KT::Unit);
                        if then_ty == else_ty {
                            then_ty
                        } else {
                            KT::Unknown
                        }
                    }
                    None => KT::Unit,
                }
            }
            Expr::Match { arms, .. } => {
                let mut found: Option<KT> = None;
                for arm in arms {
                    let t = arm
                        .body
                        .tail
                        .as_deref()
                        .map(|t| self.infer(t, env))
                        .unwrap_or(KT::Unit);
                    match &found {
                        None => found = Some(t),
                        Some(prev) if *prev == t => {}
                        Some(_) => return KT::Unknown,
                    }
                }
                found.unwrap_or(KT::Unit)
            }
            Expr::Cast(_, ty) => KT::from(ty),
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    /// Checks that `actual` may be used where `decl` is expected. Only the pointer rules are
    /// enforced here; the other type roles (text vs number, widths) belong to their own passes.
    fn check_assignable(
        &self,
        who: &str,
        context: &str,
        what: &str,
        decl: &KT,
        actual: &KT,
        value: &Expr,
    ) -> Result<(), String> {
        let written = expr_as_written(value);
        // `s.utf8` is the bare address of a string's bytes: a slice needs the length too, so
        // handing it to a slice is the same mistake as handing over any raw integer.
        if matches!(decl, KT::Slice(_)) && matches!(value, Expr::Field(_, f) if f == "utf8") {
            return Err(format!(
                "{who}: {context} is `{}` and {what} is an integer (`{written}`).\n\
                 A slice is a pointer and a length: `{written}` is only the address of the bytes. \
                 Pass the text as a slice, or write `ptr_from_int({written}, n)` with its length.",
                type_name(decl)
            ));
        }
        if matches!(decl, KT::Unknown) || matches!(actual, KT::Unknown) {
            return Ok(());
        }

        // A view/slice DECLARATION with no initializer is the parser's `Int(0)` placeholder: the
        // binding reserves its own storage, it is not converting an integer to a pointer.
        if matches!(decl, KT::View(..) | KT::Slice(_))
            && matches!(actual, KT::Int)
            && matches!(value, Expr::Int(0))
        {
            return Ok(());
        }

        if let (KT::Money(d), KT::Money(a)) = (decl, actual)
            && d != a
        {
            return Err(format!(
                "{who}: {context} is `money<{d}>` and {what} is `money<{a}>` (`{written}`).\n\
                 Two currencies never meet: convert explicitly with `money_convert` at a stated \
                 rate and rounding [E2201]"
            ));
        }
        if is_money(decl) && is_number(actual) {
            let code = match decl {
                KT::Money(c) => c.clone(),
                _ => String::new(),
            };
            return Err(format!(
                "{who}: {context} is `money<{code}>` and {what} is a plain number (`{written}`).\n\
                 A number is not an amount: write a literal of the currency, such as `{}`, or \
                 `money_from_minor({written})` if it really is a count of minor units [E2205]",
                crate::money::literal_text(
                    10i64.pow(crate::money::exponent(&code).unwrap_or(2)),
                    &code
                )
            ));
        }
        if is_number(decl) && is_money(actual) {
            return Err(format!(
                "{who}: {context} is `{}` and {what} is `{}` (`{written}`).\n\
                 An amount is not a number: write `money_minor({written})` for its count of \
                 minor units [E2205]",
                type_name(decl),
                type_name(actual)
            ));
        }
        if is_fd(decl) && is_integer(actual) {
            return Err(format!(
                "{who}: {context} is `fd` and {what} is an integer (`{written}`).\n\
                 A descriptor is not an integer: pass an `fd`. If you really have a raw \
                 descriptor number (a syscall result), write `fd_from_int({written})`."
            ));
        }
        if is_integer(decl) && is_fd(actual) {
            return Err(format!(
                "{who}: {context} is `{}` and {what} is an `fd` (`{written}`).\n\
                 A descriptor is not an integer: write `int_from_fd({written})`, and only at a \
                 raw syscall boundary.",
                type_name(decl)
            ));
        }
        if (is_fd(decl) && is_ptr_like(actual)) || (is_ptr_like(decl) && is_fd(actual)) {
            return Err(format!(
                "{who}: {context} is `{}` and {what} is `{}` (`{written}`).\n\
                 A descriptor is not a pointer: the two never convert, not even through an \
                 integer. Pass the value of the right type.",
                type_name(decl),
                type_name(actual)
            ));
        }
        if is_ptr_like(decl) && is_integer(actual) {
            return Err(format!(
                "{who}: {context} is `{}` and {what} is an integer (`{written}`).\n\
                 A pointer is not an integer: pass a `{}`. If you really have a raw address \
                 (MMIO or an ABI boundary), write `ptr_from_int({written})`.",
                type_name(decl),
                type_name(decl)
            ));
        }
        if is_integer(decl) && is_ptr_like(actual) {
            return Err(format!(
                "{who}: {context} is `{}` and {what} is a pointer (`{}`).\n\
                 A pointer is not an integer and has no number to take: pass a pointer there, or ask \
                 for the address where the memory is made, `let p, at = heap_alloc_ret_addr(n)`, \
                 and use `at` (RFC-0028).",
                type_name(decl),
                type_name(actual)
            ));
        }

        match (decl, actual) {
            // A pointer and a view/slice over the same element are the same address; a pointer
            // does not invent a length.
            (KT::Ptr(d), KT::View(a, _)) | (KT::Ptr(d), KT::Slice(a)) => {
                if !pointees_match(d, a) {
                    return Err(retype_error(who, context, what, decl, actual, value));
                }
            }
            // The other way round WOULD invent a length, so it is refused.
            (KT::View(..) | KT::Slice(_), KT::Ptr(_)) => {
                return Err(format!(
                    "{who}: {context} is `{}` and {what} is `{}`.\n\
                     A pointer has no length, so turning it into `{}` would invent one: pass a \
                     `{}` that carries its length, or index the pointer directly.",
                    type_name(decl),
                    type_name(actual),
                    type_name(decl),
                    type_name(decl)
                ));
            }
            // Fresh bytes from the allocator hold no values yet: a slice of structs is laid over
            // them, as a slice of numbers is, and counts elements of the struct's size.
            (KT::Slice(d), KT::Slice(a))
                if matches!(d.as_ref(), KT::Struct(_))
                    && matches!(a.as_ref(), KT::Int)
                    && matches!(value, Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(f) if f == "heap_alloc")) => {}
            // Two typed pointers must agree on their pointee.
            (KT::Ptr(d), KT::Ptr(a)) | (KT::View(d, _), KT::View(a, _))
            | (KT::Slice(d), KT::Slice(a))
            | (KT::View(d, _), KT::Slice(a))
            | (KT::Slice(d), KT::View(a, _)) => {
                if !pointees_match(d, a) {
                    return Err(retype_error(who, context, what, decl, actual, value));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The refusal for arithmetic on a descriptor. A descriptor is a handle, not a number.
    fn no_arithmetic(&self, line: u32, written: &str) -> String {
        format!(
            "{}: `{written}` is an `fd`, and a descriptor has no arithmetic. Compare two \
             descriptors with `==` / `!=`, ask `fd_is_valid({written})`, or for a raw syscall \
             boundary only write `int_from_fd({written})`.",
            self.who(line)
        )
    }

    /// The descriptor rules of the builtins and of the raw syscall boundary: `write` takes an
    /// `fd` first, `fd_from_int` takes an integer, `int_from_fd` and `fd_is_valid` take an `fd`,
    /// and `syscall` takes no descriptor at all (its arguments are integers; the raw boundary is
    /// `int_from_fd`).
    fn check_descriptor_call(
        &self,
        name: &str,
        args: &[Arg],
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        let Some(first) = args.first() else {
            return Ok(());
        };
        // The refusal names the function that makes the call, as every other site does.
        let who = self.who(line);
        let actual = self.infer(&first.value, env);
        match name {
            "write" => self.check_assignable(
                &who,
                "the descriptor parameter of `write`",
                "the argument",
                &KT::Fd,
                &actual,
                &first.value,
            ),
            "fd_from_int" => self.check_assignable(
                &who,
                "the integer parameter of `fd_from_int`",
                "the argument",
                &KT::Int,
                &actual,
                &first.value,
            ),
            "int_from_fd" | "fd_is_valid" => self.check_assignable(
                &who,
                &format!("the descriptor parameter of `{name}`"),
                "the argument",
                &KT::Fd,
                &actual,
                &first.value,
            ),
            "syscall" => {
                for arg in args {
                    if is_fd(&self.infer(&arg.value, env)) {
                        return Err(format!(
                            "{who}: `{}` is an `fd` passed to a raw syscall. A syscall takes \
                             integers: write `int_from_fd({})` at this boundary.",
                            expr_as_written(&arg.value),
                            expr_as_written(&arg.value)
                        ));
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// RFC-0025: in a normal file, the raw way to memory and to the machine is refused, and the
    /// refusal names the typed form that replaces it.
    fn check_unsafe_call(&self, name: &str, line: u32) -> Result<(), String> {
        if !self.safe {
            if is_raw_access(name) || matches!(name, "ptr_from_int" | "ptr_of" | "asm" | "syscall") {
                self.note_raw(line);
            }
            return Ok(());
        }
        if is_raw_access(name) {
            return Err(format!(
                "{}: `{name}` reaches raw memory, which only a file declared `unsafe` may do. \
                 Use the typed form instead: `b[i]` and `b[lo:hi]` on a `u8[]` or `T[n]`, \
                 `p.field` through a `*Struct`, and `read`/`write` on an `fd` [E2501]",
                self.who(line)
            ));
        }
        if matches!(name, "ptr_from_int" | "ptr_of" | "asm" | "syscall") {
            return Err(format!(
                "{}: `{name}` is allowed only in a file declared `unsafe` (the line `unsafe` as \
                 the file's first item). Call the typed wrapper the standard library gives for \
                 it, or move this code into an `unsafe` file of its own [E2503]",
                self.who(line)
            ));
        }
        Ok(())
    }

    /// RFC-0025: `+` / `-` with an address on either side is pointer arithmetic, refused in a
    /// normal file. An address is a pointer, a view, a slice, a fixed array, a `string` or the
    /// `.utf8` of one. A side this pass cannot see (`Unknown`) is never refused.
    fn check_pointer_arithmetic(
        &self,
        op: &BinOp,
        l: &Expr,
        r: &Expr,
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        if !matches!(op, BinOp::Add | BinOp::Sub) {
            return Ok(());
        }
        let is_address = |e: &Expr| -> bool {
            if let Expr::Field(base, field) = e
                && field == "utf8"
                && self.infer(base, env) == KT::Str
            {
                return true;
            }
            matches!(
                self.infer(e, env),
                KT::Ptr(_) | KT::View(..) | KT::Slice(_) | KT::Arr(..) | KT::Str
            )
        };
        if !is_address(l) && !is_address(r) {
            return Ok(());
        }
        if !self.safe {
            self.note_raw(line);
            return Ok(());
        }
        let written =
            expr_as_written(&Expr::Binary(op.clone(), Box::new(l.clone()), Box::new(r.clone())));
        Err(format!(
            "{}: `{written}` is pointer arithmetic, which only a file declared `unsafe` may do. \
             Take a sub-view `b[lo:hi]` of a `u8[]` or `T[n]`, index it with `b[i]`, or reach a \
             field with `p.field` through a `*Struct` [E2502]",
            self.who(line)
        ))
    }

    /// RFC-0028 section 7: a `Pointer` is an address with a name, so no operator applies to it;
    /// only `.addr` gives its number, and what is done with that number is the author's.
    fn check_pointer_value_binary(
        &self,
        op: &BinOp,
        l: &Expr,
        r: &Expr,
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        let side = [l, r].into_iter().find(|e| is_pointer_value(&self.infer(e, env)));
        let Some(side) = side else {
            return Ok(());
        };
        let written = expr_as_written(&Expr::Binary(op.clone(), Box::new(l.clone()), Box::new(r.clone())));
        Err(format!(
            "{}: `{written}`: `{}` is a `Pointer`, an address with a name; no arithmetic or \
             comparison applies to it. Its number is `{}.addr`",
            self.who(line),
            expr_as_written(side),
            expr_as_written(side)
        ))
    }

    /// Arithmetic and ordering on a descriptor are refused. `==` / `!=` are allowed only between
    /// two descriptors (or against a value this pass cannot see); an integer on the other side is
    /// refused, because a descriptor is compared with another descriptor, not with a number.
    fn check_descriptor_binary(
        &self,
        op: &BinOp,
        l: &Expr,
        r: &Expr,
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        let lt = self.infer(l, env);
        let rt = self.infer(r, env);
        if !is_fd(&lt) && !is_fd(&rt) {
            return Ok(());
        }
        match *op {
            BinOp::Eq | BinOp::Ne => {
                let other = if is_fd(&lt) { &rt } else { &lt };
                if is_integer(other) || is_ptr_like(other) {
                    let (fd_side, other_side) = if is_fd(&lt) { (l, r) } else { (r, l) };
                    return Err(format!(
                        "{}: `{}` compares an `fd` with `{}`, which is not a descriptor. Compare \
                         it with another `fd`, or ask `fd_is_valid({})`; a raw number goes \
                         through `fd_from_int({})`.",
                        self.who(line),
                        expr_as_written(fd_side),
                        expr_as_written(other_side),
                        expr_as_written(fd_side),
                        expr_as_written(other_side)
                    ));
                }
                Ok(())
            }
            BinOp::And | BinOp::Or | BinOp::Implies | BinOp::In => Ok(()),
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => Err(format!(
                "{}: `{} {} {}` orders descriptors, and a descriptor has no order. Ask \
                 `fd_is_valid(...)` for the check that matters, or compare with `==`.",
                self.who(line),
                expr_as_written(l),
                match *op {
                    BinOp::Lt => "<",
                    BinOp::Gt => ">",
                    BinOp::Le => "<=",
                    _ => ">=",
                },
                expr_as_written(r)
            )),
            _ => {
                let written = if is_fd(&lt) { l } else { r };
                Err(self.no_arithmetic(line, &expr_as_written(written)))
            }
        }
    }

    /// The money rules of RFC-0022 on an infix operation. Two amounts of one currency add,
    /// subtract and compare; an amount times an integer is an amount; everything else that
    /// touches an amount is refused with the code that names why. A side this pass cannot see
    /// (`Unknown`) is never refused.
    fn check_money_binary(
        &self,
        op: &BinOp,
        l: &Expr,
        r: &Expr,
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        let lt = self.infer(l, env);
        let rt = self.infer(r, env);
        if !is_money(&lt) && !is_money(&rt) {
            return Ok(());
        }
        let who = self.who(line);
        let written = expr_as_written(&Expr::Binary(op.clone(), Box::new(l.clone()), Box::new(r.clone())));
        let (money_ty, other_ty) = if is_money(&lt) { (&lt, &rt) } else { (&rt, &lt) };
        let code = match money_ty {
            KT::Money(c) => c.clone(),
            _ => String::new(),
        };
        let known_other = !matches!(other_ty, KT::Unknown);
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le
            | BinOp::Ge => match (&lt, &rt) {
                (KT::Money(a), KT::Money(b)) if a != b => Err(format!(
                    "{who}: `{written}` mixes `money<{a}>` and `money<{b}>`. Two currencies \
                     never meet: convert one explicitly with `money_convert` at a stated rate and \
                     rounding [E2201]"
                )),
                (KT::Money(_), KT::Money(_)) => Ok(()),
                _ if known_other => Err(format!(
                    "{who}: `{written}` mixes an amount of `money<{code}>` with `{}`, which is \
                     not an amount. Write the other side as an amount of the same currency, such \
                     as `{}` [E2202]",
                    type_name(other_ty),
                    crate::money::zero_literal(&code)
                )),
                _ => Ok(()),
            },
            BinOp::Mul => match other_ty {
                KT::Money(_) => Err(format!(
                    "{who}: `{written}` multiplies two amounts, and an amount times an amount is \
                     not an amount. Multiply an amount by an integer, or by a ratio with \
                     `money_mul_ratio` and a rounding mode [E2204]"
                )),
                KT::Int | KT::Unknown => Ok(()),
                _ => Err(format!(
                    "{who}: `{written}` multiplies an amount of `money<{code}>` by `{}`. An \
                     amount is multiplied by an integer; a fraction goes through \
                     `money_mul_ratio(amount, num, den, mode)` with a rounding mode [E2202]",
                    type_name(other_ty)
                )),
            },
            BinOp::Div | BinOp::Mod => Err(format!(
                "{who}: `{written}` divides an amount, and a division of money loses a remainder \
                 that someone must own. Say what happens to it: `money_allocate` splits the amount \
                 into shares that add up to it exactly, and `money_mul_ratio(amount, 1, n, mode)` \
                 divides with an explicit rounding mode such as `RoundHalfEven` [E2203]"
            )),
            BinOp::In => Ok(()),
            _ => Err(format!(
                "{who}: `{written}` applies an operator that has no meaning for an amount of \
                 `money<{code}>`. An amount is added, subtracted, compared, negated or multiplied \
                 by an integer [E2204]"
            )),
        }
    }

    /// The two bridges take what they convert from: `money_minor` an amount, `money_from_minor`
    /// a number.
    fn check_money_call(
        &self,
        name: &str,
        args: &[Arg],
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        let Some(first) = args.first() else {
            return Ok(());
        };
        let actual = self.infer(&first.value, env);
        let written = expr_as_written(&first.value);
        match name {
            "money_minor" if !is_money(&actual) && !matches!(actual, KT::Unknown) => Err(format!(
                "{}: `money_minor` takes an amount, and `{written}` is `{}` [E2205]",
                self.who(line),
                type_name(&actual)
            )),
            "money_from_minor" if !is_integer(&actual) && !matches!(actual, KT::Unknown) => {
                Err(format!(
                    "{}: `money_from_minor` takes an integer count of minor units, and \
                     `{written}` is `{}` [E2205]",
                    self.who(line),
                    type_name(&actual)
                ))
            }
            _ => Ok(()),
        }
    }

    fn walk_block(
        &self,
        block: &Block,
        mut env: HashMap<String, KT>,
    ) -> Result<(), String> {
        for (i, stmt) in block.stmts.iter().enumerate() {
            let line = block.stmt_lines.get(i).copied().unwrap_or(0);
            self.walk_stmt(stmt, &mut env, line)?;
        }
        if let Some(tail) = &block.tail {
            let line = tail_line(block);
            self.walk_expr(tail, &env, line)?;
        }
        Ok(())
    }

    /// The function body: like a block, but its tail is the function's return value and must
    /// match `self.ret`. The accumulated environment is used, so a `let` above the tail is known.
    fn walk_function_body(
        &self,
        block: &Block,
        mut env: HashMap<String, KT>,
    ) -> Result<(), String> {
        for (i, stmt) in block.stmts.iter().enumerate() {
            let line = block.stmt_lines.get(i).copied().unwrap_or(0);
            self.walk_stmt(stmt, &mut env, line)?;
        }
        if let Some(tail) = &block.tail {
            let line = tail_line(block);
            self.walk_expr(tail, &env, line)?;
            check_money_destination(tail, self.ret.as_ref(), &self.who(line))?;
            if let Some(ret) = self.ret.clone() {
                let actual = self.infer(tail, &env);
                if is_ptr_from_int(tail) && !is_ptr_like(&ret) {
                    return Err(no_destination_error(&self.who(line)));
                }
                if is_ptr_from_int(tail) {
                    check_bridge_arity(tail, &ret, &self.who(line))?;
                }
                self.check_assignable(
                    &self.who(line),
                    "the return value",
                    "the returned value",
                    &ret,
                    &actual,
                    tail,
                )?;
            }
        }
        Ok(())
    }

    fn walk_stmt(
        &self,
        stmt: &Stmt,
        env: &mut HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                array_len,
                ..
            } => {
                if self.safe
                    && let Some(n) = ty.as_ref().and_then(scalar_pointee)
                {
                    return Err(scalar_pointer_refusal(&self.who(line), n));
                }
                self.walk_expr(value, env, line)?;
                let declared = match ty {
                    Some(t) => Some(KT::from(t)),
                    None => array_len.map(|n| KT::Arr(Box::new(KT::Unknown), n)),
                };
                match declared {
                    Some(decl) => {
                        let actual = self.infer(value, env);
                        check_money_destination(value, Some(&decl), &self.who(line))?;
                        if is_ptr_from_int(value) && !is_ptr_like(&decl) {
                            return Err(no_destination_error(&self.who(line)));
                        }
                        if is_ptr_from_int(value) {
                            check_bridge_arity(value, &decl, &self.who(line))?;
                        }
                        self.check_assignable(
                            &self.who(line),
                            &format!("`{name}`"),
                            "the initializer",
                            &decl,
                            &actual,
                            value,
                        )?;
                        env.insert(name.clone(), decl);
                    }
                    None => {
                        check_money_destination(value, None, &self.who(line))?;
                        if is_ptr_from_int(value) {
                            return Err(no_destination_error(&self.who(line)));
                        }
                        let actual = self.infer(value, env);
                        env.insert(name.clone(), actual);
                    }
                }
                Ok(())
            }
            Stmt::Assign { target, value } => {
                self.check_place(target, env, line)?;
                self.walk_expr(target, env, line)?;
                self.walk_expr(value, env, line)?;
                let decl = self.infer(target, env);
                let actual = self.infer(value, env);
                check_money_destination(value, Some(&decl), &self.who(line))?;
                if is_ptr_from_int(value) && !is_ptr_like(&decl) {
                    return Err(no_destination_error(&self.who(line)));
                }
                if is_ptr_from_int(value) {
                    check_bridge_arity(value, &decl, &self.who(line))?;
                }
                self.check_assignable(
                    &self.who(line),
                    &format!("the target `{}`", expr_as_written(target)),
                    "the assigned value",
                    &decl,
                    &actual,
                    value,
                )
            }
            Stmt::Return(Some(value)) => {
                self.walk_expr(value, env, line)?;
                check_money_destination(value, self.ret.as_ref(), &self.who(line))?;
                if let Some(ret) = self.ret.clone() {
                    let actual = self.infer(value, env);
                    if is_ptr_from_int(value) && !is_ptr_like(&ret) {
                        return Err(no_destination_error(&self.who(line)));
                    }
                    if is_ptr_from_int(value) {
                        check_bridge_arity(value, &ret, &self.who(line))?;
                    }
                    self.check_assignable(
                        &self.who(line),
                        "the return value",
                        "the returned value",
                        &ret,
                        &actual,
                        value,
                    )?;
                }
                Ok(())
            }
            Stmt::Return(None) => Ok(()),
            Stmt::Expr(e) => {
                check_money_destination(e, None, &self.who(line))?;
                // A bridge call with nowhere to put its result has no destination type.
                if is_ptr_from_int(e) {
                    return Err(no_destination_error(&self.who(line)));
                }
                self.walk_expr(e, env, line)
            }
            Stmt::Spawn(e) => self.walk_expr(e, env, line),
            Stmt::Par(peers)
            | Stmt::ParLet { peers, .. }
            | Stmt::ParReduce { peers, .. } => {
                for peer in peers {
                    self.walk_expr(peer, env, line)?;
                }
                Ok(())
            }
            Stmt::GraphLet {
                nodes, yield_expr, ..
            } => {
                for (_, e) in nodes {
                    self.walk_expr(e, env, line)?;
                }
                self.walk_expr(yield_expr, env, line)
            }
            Stmt::For { cond, body, .. } => {
                if let Some(cond) = cond {
                    self.walk_expr(cond, env, line)?;
                }
                self.walk_block(body, env.clone())
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.walk_block(body, env.clone()),
            Stmt::Break | Stmt::Continue => Ok(()),
            Stmt::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }

    fn walk_expr(
        &self,
        e: &Expr,
        env: &HashMap<String, KT>,
        line: u32,
    ) -> Result<(), String> {
        match e {
            Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
            Expr::Call(callee, args) => {
                if let Expr::Var(name) = callee.as_ref() {
                    self.check_unsafe_call(name, line)?;
                    self.check_descriptor_call(name, args, env, line)?;
                    self.check_money_call(name, args, env, line)?;
                    if name == "ptr_from_int" {
                        if let Some(first) = args.first() {
                            let arg_ty = self.infer(&first.value, env);
                            if is_ptr_like(&arg_ty) {
                                return Err(format!(
                                    "{}: `ptr_from_int` takes an integer, and `{}` is `{}`. \
                                     Pass the pointer itself; a pointer has no number to take, and \
                                     the address is asked for where the memory is made: \
                                     `let p, at = heap_alloc_ret_addr(n)` (RFC-0028).",
                                    self.who(line),
                                    expr_as_written(&first.value),
                                    type_name(&arg_ty)
                                ));
                            }
                        }
                    } else if name == "int_from_ptr" {
                        // RFC-0028: a pointer's number is learned where the pointer is made
                        // (`let p, at = heap_alloc_ret_addr(n)`), and never taken from a pointer
                        // that already exists, in any body: the allocator hands it out from its own
                        // bookkeeping.
                        return Err(format!(
                            "{}: `int_from_ptr` no longer exists: a pointer has no number to take. Ask for it where \
                             the memory is made, `let p, at = heap_alloc_ret_addr(n)`, and use `at.addr`; a container of \
                             pointers is a `Vec<*T>`, which keeps the pointers themselves [E2508]",
                            self.who(line)
                        ));
                    } else if is_raw_access(name) {
                        if let Some(first) = args.first() {
                            let arg_ty = self.infer(&first.value, env);
                            if is_integer(&arg_ty) && is_plain_value(&first.value) {
                                return Err(format!(
                                    "{}: `{name}` reads memory, and `{}` is an integer (`{}`).\n\
                                     A pointer is not an integer: pass a `*T`, an array, a view or \
                                     a slice. If you really have a raw address (MMIO or an ABI \
                                     boundary), write `ptr_from_int({})` and pass that pointer.",
                                    self.who(line),
                                    expr_as_written(&first.value),
                                    type_name(&arg_ty),
                                    expr_as_written(&first.value)
                                ));
                            }
                        }
                    } else if let Some((params, _)) = self.sigs.get(name) {
                        // The parameter belongs to the CALLEE, so the refusal names the callee
                        // and the line of the call:
                        // `function `set` at line 3: parameter `p` ...`.
                        let call_who = if line > 0 {
                            format!("function `{name}` at line {line}")
                        } else {
                            format!("function `{name}`")
                        };
                        for (i, arg) in args.iter().enumerate() {
                            let Some((param_name, param_ty)) = params.get(i) else {
                                continue;
                            };
                            let actual = self.infer(&arg.value, env);
                            check_money_destination(&arg.value, Some(param_ty), &call_who)?;
                            if is_ptr_from_int(&arg.value) && !is_ptr_like(param_ty) {
                                return Err(no_destination_error(&call_who));
                            }
                            if is_ptr_from_int(&arg.value) {
                                check_bridge_arity(&arg.value, param_ty, &call_who)?;
                            }
                            self.check_assignable(
                                &call_who,
                                &format!("parameter `{param_name}`"),
                                "the argument",
                                param_ty,
                                &actual,
                                &arg.value,
                            )?;
                        }
                    }
                }
                self.walk_expr(callee, env, line)?;
                for arg in args {
                    self.walk_expr(&arg.value, env, line)?;
                }
                Ok(())
            }
            Expr::Cast(inner, ty) => {
                let src = self.infer(inner, env);
                let target = KT::from(ty);
                if !self.safe
                    && matches!(target, KT::Ptr(_))
                    && !is_ptr_like(&src)
                    && !matches!(src, KT::Unknown)
                {
                    self.note_raw(line);
                }
                if self.safe
                    && matches!(target, KT::Ptr(_))
                    && !is_ptr_like(&src)
                    && !matches!(src, KT::Unknown)
                {
                    return Err(format!(
                        "{}: `as {}` re-types a pointer, and `{}` is `{}`. Only a pointer, a view \
                         or a slice can become a pointer; a raw address goes through \
                         `ptr_from_int(...)`.",
                        self.who(line),
                        type_name(&target),
                        expr_as_written(inner),
                        type_name(&src)
                    ));
                }
                if is_money(&src) && !is_money(&target) {
                    return Err(format!(
                        "{}: `as {}` on an amount (`{}`). An amount is not a number: write \
                         `money_minor({})` for its count of minor units [E2205]",
                        self.who(line),
                        type_name(&target),
                        expr_as_written(inner),
                        expr_as_written(inner)
                    ));
                }
                if is_fd(&src) && matches!(target, KT::Int) {
                    return Err(format!(
                        "{}: `as i64` on a descriptor is the other door. Write `int_from_fd({})` \
                         at a raw syscall boundary.",
                        self.who(line),
                        expr_as_written(inner)
                    ));
                }
                if is_integer(&src) && matches!(target, KT::Fd) {
                    return Err(format!(
                        "{}: `as fd` on an integer (`{}`). Write `fd_from_int({})` for a raw \
                         descriptor number.",
                        self.who(line),
                        expr_as_written(inner),
                        expr_as_written(inner)
                    ));
                }
                if is_ptr_like(&src) && matches!(target, KT::Int) {
                    return Err(format!(
                        "{}: `as i64` on a pointer (`{}`): a pointer has no number to take. Ask \
                         for the address where the memory is made, `let p, at = \
                         heap_alloc_ret_addr(n)`, and use `at` (RFC-0028).",
                        self.who(line),
                        expr_as_written(inner)
                    ));
                }
                self.walk_expr(inner, env, line)
            }
            Expr::Index(base, idx) => {
                let base_ty = self.infer(base, env);
                if is_integer(&base_ty) {
                    return Err(format!(
                        "{}: `{}[{}]` indexes an integer (`{}` is `{}`): indexing needs a \
                         pointer, an array, a view or a slice. If `{}` is a raw address, make it \
                         a pointer first with `ptr_from_int({})`.",
                        self.who(line),
                        expr_as_written(base),
                        expr_as_written(idx),
                        expr_as_written(base),
                        type_name(&base_ty),
                        expr_as_written(base),
                        expr_as_written(base)
                    ));
                }
                self.check_struct_pointer_index(base, idx, env, line)?;
                self.walk_expr(base, env, line)?;
                self.walk_expr(idx, env, line)
            }
            Expr::SliceRange(base, lo, hi) => {
                self.walk_expr(base, env, line)?;
                if let Some(lo) = lo {
                    self.walk_expr(lo, env, line)?;
                }
                if let Some(hi) = hi {
                    self.walk_expr(hi, env, line)?;
                }
                Ok(())
            }
            Expr::StructLit(name, fields) => {
                // RFC-0011 step 4: `scope(c, "res")` is `Cap__C__res { token: c.token }`. A normal file may
                // build a capability only from one it holds, and only a narrower one.
                let attenuated = match fields.as_slice() {
                    [(f, v)] if f == "token" => match v.as_ref() {
                        Expr::Field(base, tf) if tf == "token" => match self.infer(base, env) {
                            KT::Struct(src) => Some(src),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                };
                if self.safe && name.starts_with("Cap__") {
                    if let Some(src) = &attenuated {
                        if src.starts_with("Cap__") {
                            let class = |s: &str| s[5..].split("__").next().unwrap_or("").to_string();
                            if class(src) == class(name) {
                                if src.matches("__").count() > 1 && src != name && *name != format!("{src}__ro") {
                                    return Err(format!(
                                        "{}: `{}` cannot be widened into `{}`: `scope` only narrows a whole-class capability, \
                                         or keeps the resource it already has [E2606]",
                                        self.who(line), &src[5..], &name[5..]
                                    ));
                                }
                                for (_, value) in fields {
                                    self.walk_expr(value, env, line)?;
                                }
                                return Ok(());
                            }
                        }
                    }
                    return Err(format!(
                        "{}: `Cap[{}]` is an authority and a normal file cannot make one: it is received as a parameter, \
                         or minted in a file declared `unsafe` [E2603]",
                        self.who(line),
                        &name[5..]
                    ));
                }
                for (field, value) in fields {
                    self.walk_expr(value, env, line)?;
                    if let Some(declared) = self.field_type(name, field) {
                        let actual = self.infer(value, env);
                        check_money_destination(value, Some(&declared), &self.who(line))?;
                        if is_ptr_from_int(value) && !is_ptr_like(&declared) {
                            return Err(no_destination_error(&self.who(line)));
                        }
                        if is_ptr_from_int(value) {
                            check_bridge_arity(value, &declared, &self.who(line))?;
                        }
                        self.check_assignable(
                            &self.who(line),
                            &format!("field `{field}` of `{name}`"),
                            "the value",
                            &declared,
                            &actual,
                            value,
                        )?;
                    }
                }
                Ok(())
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.walk_expr(cond, env, line)?;
                self.walk_block(then_branch, env.clone())?;
                if let Some(eb) = else_branch {
                    self.walk_block(eb, env.clone())?;
                }
                Ok(())
            }
            Expr::Match { scrutinee, arms } => {
                self.walk_expr(scrutinee, env, line)?;
                for arm in arms {
                    self.walk_block(&arm.body, env.clone())?;
                }
                Ok(())
            }
            Expr::List(items) => {
                for item in items {
                    self.walk_expr(item, env, line)?;
                }
                Ok(())
            }
            Expr::Field(base, _) => self.walk_expr(base, env, line),
            Expr::Unary(op, base) => {
                if matches!(op, UnOp::Deref) && is_pointer_value(&self.infer(base, env)) {
                    return Err(format!(
                        "{}: `*{}`: `{}` is a `Pointer`, an address with a name, not a pointer: it is \
                         not dereferenced. Its number is `{}.addr` [E2507]",
                        self.who(line),
                        expr_as_written(base),
                        expr_as_written(base),
                        expr_as_written(base)
                    ));
                }
                if matches!(op, UnOp::Deref) && !self.safe {
                    self.note_raw(line);
                }
                if matches!(op, UnOp::Deref) && self.safe {
                    return Err(format!(
                        "{}: `*{}` reads through a pointer, which only a file declared `unsafe` \
                         may do. Index a slice or view with `b[i]`, or reach a field with \
                         `p.field` through a `*Struct` [E2501]",
                        self.who(line),
                        expr_as_written(base)
                    ));
                }
                self.walk_expr(base, env, line)?;
                if matches!(op, UnOp::Neg | UnOp::BitNot) && is_fd(&self.infer(base, env)) {
                    return Err(self.no_arithmetic(line, &expr_as_written(base)));
                }
                if matches!(op, UnOp::Not | UnOp::BitNot) && is_money(&self.infer(base, env)) {
                    return Err(format!(
                        "{}: `{}` is an amount, and `{}` has no meaning for one; only `-` \
                         negates an amount [E2204]",
                        self.who(line),
                        expr_as_written(base),
                        if matches!(op, UnOp::Not) { "not" } else { "~" }
                    ));
                }
                Ok(())
            }
            Expr::Binary(op, l, r) => {
                self.walk_expr(l, env, line)?;
                self.walk_expr(r, env, line)?;
                self.check_pointer_value_binary(op, l, r, env, line)?;
                self.check_pointer_arithmetic(op, l, r, env, line)?;
                self.check_money_binary(op, l, r, env, line)?;
                self.check_descriptor_binary(op, l, r, env, line)
            }
            Expr::Int(_)
            | Expr::Decimal(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Var(_) => Ok(()),
            Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
        }
    }
}

fn pointees_match(a: &KT, b: &KT) -> bool {
    if matches!(a, KT::Unknown) || matches!(b, KT::Unknown) {
        return true;
    }
    a == b
}

fn retype_error(
    who: &str,
    context: &str,
    what: &str,
    decl: &KT,
    actual: &KT,
    value: &Expr,
) -> String {
    format!(
        "{who}: {context} is `{}` and {what} is `{}`.\n\
         A pointer keeps its pointee type: re-type it explicitly with `{} as {}` if that is what \
         you mean.",
        type_name(decl),
        type_name(actual),
        expr_as_written(value),
        type_name(decl)
    )
}

/// The arity of a bridge call follows its destination. A `*T` (a struct pointer) takes the address
/// alone; a `T[]` slice takes the address and its length, because a slice carries one.
fn check_bridge_arity(value: &Expr, dest: &KT, who: &str) -> Result<(), String> {
    let Expr::Call(_, args) = value else {
        return Ok(());
    };
    match dest {
        KT::Slice(_) if args.len() != 2 => Err(format!(
            "{who}: `ptr_from_int` into `{}` takes the address and the length, \
             `ptr_from_int(addr, len)`: a slice carries its length.",
            type_name(dest)
        )),
        KT::Ptr(_) if args.len() != 1 => Err(format!(
            "{who}: `ptr_from_int` into `{}` takes the address alone, `ptr_from_int(addr)`.",
            type_name(dest)
        )),
        _ => Ok(()),
    }
}

fn no_destination_error(who: &str) -> String {
    format!(
        "{who}: `ptr_from_int(...)` needs a typed pointer destination: bind it to a `*T` (a `let` \
         with a `*T` annotation, a `*T` parameter, a `*T` field or a `*T` return value)."
    )
}

fn build_structs(structs: &[StructDef]) -> HashMap<String, Fields> {
    let mut out = HashMap::new();
    for def in structs {
        let mut fields = HashMap::new();
        for field in &def.fields {
            fields.insert(field.name.clone(), KT::from(&field.ty));
        }
        out.insert(def.name.clone(), fields);
    }
    out
}

fn build_sigs(funcs: &[Function], externs: &[Signature]) -> HashMap<String, Sig> {
    let mut out = HashMap::new();
    for f in funcs {
        let params = f
            .params
            .iter()
            .map(|p| (p.name.clone(), KT::from(&p.ty)))
            .collect();
        out.insert(f.name.clone(), (params, f.ret.as_ref().map(KT::from)));
    }
    for e in externs {
        let params = e
            .params
            .iter()
            .map(|p| (p.name.clone(), KT::from(&p.ty)))
            .collect();
        out.insert(e.name.clone(), (params, e.ret.as_ref().map(KT::from)));
    }
    out
}

/// Builds the module-level environment, checking each global initializer against its declared
/// type on the way.
fn build_globals(
    globals: &[Global],
    structs: &HashMap<String, Fields>,
    sigs: &HashMap<String, Sig>,
    unsafe_rule: bool,
) -> Result<HashMap<String, KT>, String> {
    let mut env: HashMap<String, KT> = HashMap::new();
    for g in globals {
        let base = Checker {
            safe: unsafe_rule && !g.is_unsafe,
            blocks: None,
            outside: Default::default(),
            fname: "",
            ret: None,
            structs,
            sigs,
        };
        base.walk_expr(&g.init, &env, 0)?;
        let declared = match &g.ty {
            Some(t) => Some(KT::from(t)),
            None => g.array_len.map(|n| KT::Arr(Box::new(KT::Unknown), n)),
        };
        match declared {
            Some(decl) => {
                let actual = base.infer(&g.init, &env);
                let who = format!("global `{}`", g.name);
                check_money_destination(&g.init, Some(&decl), &who)?;
                if is_ptr_from_int(&g.init) && !is_ptr_like(&decl) {
                    return Err(no_destination_error(&who));
                }
                if is_ptr_from_int(&g.init) {
                    check_bridge_arity(&g.init, &decl, &who)?;
                }
                base.check_assignable(&who, &format!("`{}`", g.name), "the initializer", &decl, &actual, &g.init)?;
                env.insert(g.name.clone(), decl);
            }
            None => {
                check_money_destination(&g.init, None, &format!("global `{}`", g.name))?;
                if is_ptr_from_int(&g.init) {
                    return Err(no_destination_error(&format!("global `{}`", g.name)));
                }
                let actual = base.infer(&g.init, &env);
                env.insert(g.name.clone(), actual);
            }
        }
    }
    Ok(env)
}

/// The pass: six conversion sites, `peek`/`poke`, `x[i]` and the `as *T` rule.
pub fn check_pointer_types(
    funcs: &[Function],
    globals: &[Global],
    externs: &[Signature],
    structs: &[StructDef],
) -> Result<(), String> {
    check_pointer_types_in(funcs, globals, externs, structs, false)
}

/// [`check_pointer_types`] plus the RFC-0025 rule: a function written in a file that is not
/// declared `unsafe` may not use `peek*` / `poke*`, pointer arithmetic, `ptr_from_int`, `asm` or
/// `syscall`. What the compiler synthesizes itself (the `sond test` harness) is exempt.
pub fn check_pointer_types_and_unsafe_ops(
    funcs: &[Function],
    globals: &[Global],
    externs: &[Signature],
    structs: &[StructDef],
) -> Result<(), String> {
    check_pointer_types_in(funcs, globals, externs, structs, true)
}

fn check_pointer_types_in(
    funcs: &[Function],
    globals: &[Global],
    externs: &[Signature],
    structs: &[StructDef],
    unsafe_rule: bool,
) -> Result<(), String> {
    let structs = build_structs(structs);
    let sigs = build_sigs(funcs, externs);
    let global_env = build_globals(globals, &structs, &sigs, unsafe_rule)?;

    // Every function is walked, and each one that breaks the rule reports its own error.
    let mut errors = Vec::new();
    for f in funcs {
        let mut env = global_env.clone();
        for p in &f.params {
            env.insert(p.name.clone(), KT::from(&p.ty));
        }
        let checker = Checker {
            fname: &f.name,
            ret: f.ret.as_ref().map(KT::from),
            safe: unsafe_rule && !f.is_unsafe && !f.is_harness,
            blocks: if unsafe_rule && f.is_unsafe && !f.is_harness { f.unsafe_blocks.as_deref() } else { None },
            outside: Default::default(),
            structs: &structs,
            sigs: &sigs,
        };
        if checker.safe {
            let bad = f
                .params
                .iter()
                .find_map(|p| scalar_pointee(&p.ty))
                .or_else(|| f.ret.as_ref().and_then(scalar_pointee));
            if let Some(n) = bad {
                errors.push(scalar_pointer_refusal(&checker.who(0), n));
                continue;
            }
        }
        if let Err(e) = checker.walk_function_body(&f.body, env) {
            errors.push(e);
        }
        if let Some(e) = checker.outside_refusal() {
            errors.push(e);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// What `money::lower_money` asks of this pass once it has accepted the program: the kind of an
/// expression, through the same inference the checks above use, so "this `+` adds two amounts"
/// is decided in one place.
pub struct Typer {
    structs: HashMap<String, Fields>,
    sigs: HashMap<String, Sig>,
    globals: HashMap<String, KT>,
}

impl Typer {
    pub fn new(
        funcs: &[Function],
        globals: &[Global],
        externs: &[Signature],
        structs: &[StructDef],
    ) -> Typer {
        let structs = build_structs(structs);
        let sigs = build_sigs(funcs, externs);
        // The program has passed `check_pointer_types`, so the globals build without error.
        let globals = build_globals(globals, &structs, &sigs, false).unwrap_or_default();
        Typer { structs, sigs, globals }
    }

    /// The environment a function body starts with: the globals, then its parameters.
    pub fn function_env(&self, f: &Function) -> HashMap<String, KT> {
        let mut env = self.globals.clone();
        for p in &f.params {
            env.insert(p.name.clone(), KT::from(&p.ty));
        }
        env
    }

    /// The environment a global initializer is read in.
    pub fn global_env(&self) -> HashMap<String, KT> {
        self.globals.clone()
    }

    pub fn infer(&self, e: &Expr, env: &HashMap<String, KT>) -> KT {
        let checker = Checker {
            safe: false,
            blocks: None,
            outside: Default::default(),
            fname: "",
            ret: None,
            structs: &self.structs,
            sigs: &self.sigs,
        };
        checker.infer(e, env)
    }
}

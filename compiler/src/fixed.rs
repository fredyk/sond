// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0023 phase 2: `decimal<P,S>`, the exact fixed-point type.
//!
//! A value holds at most P digits, S of them after the point (1 <= P <= 18, 0 <= S <= P), stored
//! as an i64 count of units of 10^-S. This pass checks the decimal rules on the source AST, turns
//! every decimal literal into its unit count, and then ERASES the type (every `decimal<P,S>`
//! becomes `i64`), so no later pass or back end sees it. The rules:
//!
//! - `a + b`, `a - b`, comparisons: the same scale, else E2301 (names `rescale`); the sum is a
//!   `decimal<max(Pa,Pb)+1, S>`, exact within 18 digits;
//! - `a * b` is a `decimal<Pa+Pb, Sa+Sb>`;
//! - storing a wider value in a narrower type is E2302 (names `narrow`);
//! - `a / b` does not exist: E2303 names `div` and a rounding mode;
//! - a literal with more decimals or digits than the type is E2304, never rounded;
//! - a precision above 18 is E2305 (raised by the parser);
//! - a decimal does not flow into an integer or a float: E2306 names `decimal_units`.

use crate::ast::*;
use std::collections::HashMap;

pub const MAX_PRECISION: u32 = 18;
pub const BRIDGES: &[&str] = &["decimal_units", "decimal_from_units"];

pub fn type_name(p: u32, s: u32) -> String {
    format!("decimal<{p},{s}>")
}

/// `(P, S)` of a `decimal<P,S>` type name.
pub fn parts(name: &str) -> Option<(u32, u32)> {
    let inner = name.strip_prefix("decimal<")?.strip_suffix('>')?;
    let (p, s) = inner.split_once(',')?;
    Some((p.trim().parse().ok()?, s.trim().parse().ok()?))
}

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Dec(u32, u32),
    /// A decimal literal not yet given a type: its text.
    Lit(String),
    /// An integer literal.
    IntLit(i64),
    Int,
    Other,
}

/// The unit count of the literal `text` at scale `s` within precision `p`.
fn literal_units(text: &str, p: u32, s: u32) -> Result<i64, String> {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let frac_trim = frac.trim_end_matches('0');
    if frac_trim.len() as u32 > s {
        return Err(format!(
            "the literal `{text}` has more decimals than `decimal<{p},{s}>` holds ({s}); it is never rounded: write fewer decimals or a wider scale [E2304]"
        ));
    }
    let mut digits = String::from(whole.trim_start_matches('0'));
    digits.push_str(&format!("{frac:0<width$}", width = s as usize)[..s as usize]);
    let digits = digits.trim_start_matches('0');
    if digits.len() as u32 > p {
        return Err(format!(
            "the literal `{text}` has more digits than the precision {p} of `decimal<{p},{s}>` allows; widen the precision [E2304]"
        ));
    }
    Ok(if digits.is_empty() { 0 } else { digits.parse::<i64>().map_err(|e| e.to_string())? })
}

pub fn lower(funcs: &mut [Function], structs: &mut [StructDef]) -> Result<(), String> {
    let mut errors = Vec::new();
    let sigs: HashMap<String, (Vec<Type>, Option<Type>)> = funcs
        .iter()
        .map(|f| (f.name.clone(), (f.params.iter().map(|p| p.ty.clone()).collect(), f.ret.clone())))
        .collect();
    for f in funcs.iter_mut() {
        let mut cx = Cx { env: HashMap::new(), ret: f.ret.as_ref().and_then(dec_of), who: f.name.clone(), sigs: &sigs, tmp: 0 };
        for p in &f.params {
            if let Some((a, b)) = dec_of(&p.ty) {
                cx.env.insert(p.name.clone(), Ty::Dec(a, b));
            }
        }
        if let Err(e) = cx.block(&mut f.body) {
            errors.push(e);
        }
        for p in f.params.iter_mut() {
            erase(&mut p.ty);
        }
        if let Some(r) = f.ret.as_mut() {
            erase(r);
        }
    }
    for s in structs.iter_mut() {
        for fld in s.fields.iter_mut() {
            erase(&mut fld.ty);
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

fn dec_of(t: &Type) -> Option<(u32, u32)> {
    match t {
        Type::Named(n) => parts(n),
        _ => None,
    }
}

fn erase(t: &mut Type) {
    match t {
        Type::Named(n) if parts(n).is_some() => *n = "i64".to_string(),
        Type::Ptr(i) | Type::View(i, _) => erase(i),
        _ => {}
    }
}

struct Cx<'a> {
    env: HashMap<String, Ty>,
    ret: Option<(u32, u32)>,
    who: String,
    sigs: &'a HashMap<String, (Vec<Type>, Option<Type>)>,
    tmp: usize,
}

impl Cx<'_> {
    fn err(&self, msg: String) -> String {
        format!("function `{}`: {msg}", self.who)
    }

    fn block(&mut self, b: &mut Block) -> Result<(), String> {
        for s in b.stmts.iter_mut() {
            self.stmt(s)?;
        }
        if let Some(t) = b.tail.as_deref_mut() {
            let want = self.ret.map(|(p, s)| Ty::Dec(p, s));
            self.expr_to(t, want)?;
        }
        Ok(())
    }

    fn stmt(&mut self, s: &mut Stmt) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let want = ty.as_ref().and_then(dec_of).map(|(p, s)| Ty::Dec(p, s));
                let given = self.expr_to(value, want.clone())?;
                if want.is_none() {
                    if let Some(t) = ty.as_ref() {
                        // `let n: i64 = a` / `let x: f64 = a`
                        if matches!(given, Ty::Dec(..)) && matches!(t, Type::Named(n) if matches!(n.as_str(), "i64"|"i32"|"i16"|"i8"|"u8"|"u16"|"u32"|"u64"|"f32"|"f64")) {
                            return Err(self.err(self.flow_msg(name)));
                        }
                    }
                }
                let known = match (&want, given) {
                    (Some(w), _) => w.clone(),
                    (None, Ty::Dec(p, s)) => Ty::Dec(p, s),
                    _ => Ty::Other,
                };
                self.env.insert(name.clone(), known);
                if let Some(t) = ty.as_mut() {
                    erase(t);
                }
                Ok(())
            }
            Stmt::Assign { target, value } => {
                let want = match target {
                    Expr::Var(n) => self.env.get(n).cloned(),
                    _ => None,
                };
                self.expr_to(value, want)?;
                Ok(())
            }
            Stmt::Return(Some(e)) => {
                let want = self.ret.map(|(p, s)| Ty::Dec(p, s));
                self.expr_to(e, want)?;
                Ok(())
            }
            Stmt::Expr(e) | Stmt::Spawn(e) => {
                self.expr_to(e, None)?;
                Ok(())
            }
            Stmt::For { cond, body, .. } => {
                if let Some(c) = cond {
                    self.expr_to(c, None)?;
                }
                self.block(body)
            }
            Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => self.block(body),
            _ => Ok(()),
        }
    }

    /// `narrow(x, M) else size_error { .. }`, `rescale`, `div` and `mul` (RFC-0023 section 5.1):
    /// lowered to the `decimal_field.snd` call, whose `DecResult` is checked in place. A size error
    /// runs the handler; otherwise the expression is the value.
    fn size_form(&mut self, e: &mut Expr, want: Option<Ty>) -> Result<Ty, String> {
        let Expr::If { cond, then_branch, .. } = std::mem::replace(e, Expr::Int(0)) else { unreachable!() };
        let Expr::Call(callee, args) = *cond else { unreachable!() };
        let Expr::Var(name) = *callee else { unreachable!() };
        let mut pos: Vec<Expr> = Vec::new();
        let mut scale: Option<Expr> = None;
        let mut round: Option<Expr> = None;
        for a in args {
            match a.name.as_deref() {
                Some("scale") => scale = Some(a.value),
                Some("round") => round = Some(a.value),
                Some(other) => return Err(self.err(format!("`{name}` has no argument named `{other}`"))),
                None => pos.push(a.value),
            }
        }
        let int_of = |x: &Option<Expr>| match x {
            Some(Expr::Int(n)) if (0..=18).contains(n) => Some(*n),
            _ => None,
        };
        let (call_name, call_args, result): (&str, Vec<Expr>, (u32, u32));
        match name.as_str() {
            "narrow" => {
                let [mut x, m]: [Expr; 2] = pos.try_into().map_err(|_| self.err("`narrow(x, mode)` takes a decimal and a rounding mode".to_string()))?;
                let Some(Ty::Dec(p2, s2)) = want else {
                    return Err(self.err("`narrow` needs the decimal type it narrows into: write `let x: decimal<P,S> = narrow(..) else size_error { .. }` [E2302]".to_string()));
                };
                let Ty::Dec(_, sx) = self.expr(&mut x, None)? else {
                    return Err(self.err("`narrow` takes a decimal [E2306]".to_string()));
                };
                call_name = "dec_narrow";
                call_args = vec![x, Expr::Int(sx as i64), Expr::Int(s2 as i64), Expr::Int(p2 as i64), m];
                result = (p2, s2);
            }
            "rescale" => {
                let [mut x, to, m]: [Expr; 3] = pos.try_into().map_err(|_| self.err("`rescale(x, scale, mode)` takes a decimal, a scale and a rounding mode".to_string()))?;
                let Expr::Int(s2) = to else {
                    return Err(self.err("the scale of `rescale` is a literal between 0 and 18 [E2301]".to_string()));
                };
                let Ty::Dec(px, sx) = self.expr(&mut x, None)? else {
                    return Err(self.err("`rescale` takes a decimal [E2306]".to_string()));
                };
                let p = px as i64 - sx as i64 + s2;
                if !(1..=MAX_PRECISION as i64).contains(&p) || !(0..=p).contains(&s2) {
                    return Err(self.err(format!("rescaling to scale {s2} would need {p} digits, past the {MAX_PRECISION} of v1: narrow first with `narrow` [E2302]")));
                }
                call_name = "dec_rescale";
                call_args = vec![x, Expr::Int(sx as i64), Expr::Int(s2), m];
                result = (p as u32, s2 as u32);
            }
            "div" | "mul" => {
                let [mut a, mut b]: [Expr; 2] = pos.try_into().map_err(|_| self.err(format!("`{name}(a, b, scale: S, round: M)` takes two decimals")))?;
                let (Some(sc), Some(m)) = (int_of(&scale), round) else {
                    return Err(self.err(format!("`{name}` needs `scale: S` (a literal 0..18) and `round: Mode`")));
                };
                let ta0 = self.expr(&mut a, None)?;
                let tb0 = self.expr(&mut b, None)?;
                let lit_ty = match (&ta0, &tb0) {
                    (Ty::Dec(p, s), _) | (_, Ty::Dec(p, s)) => Ty::Dec(*p, *s),
                    _ => return Err(self.err(format!("`{name}` takes decimals [E2306]"))),
                };
                let Ty::Dec(pa, sa) = self.expr_to(&mut a, Some(lit_ty.clone()))? else { return Err(self.err(format!("`{name}` takes decimals [E2306]"))) };
                let Ty::Dec(pb, sb) = self.expr_to(&mut b, Some(lit_ty))? else { return Err(self.err(format!("`{name}` takes decimals [E2306]"))) };
                let _ = (pa, pb);
                let p = match want {
                    Some(Ty::Dec(p, s)) if s as i64 == sc => p,
                    _ => MAX_PRECISION,
                };
                call_name = if name == "div" { "dec_div_p" } else { "dec_mul_p" };
                call_args = vec![a, Expr::Int(sa as i64), b, Expr::Int(sb as i64), Expr::Int(sc), Expr::Int(p as i64), m];
                result = (p, sc as u32);
            }
            _ => unreachable!(),
        }
        self.tmp += 1;
        let tmp = format!("__size_{}", self.tmp);
        let mut handler = *then_branch;
        self.block(&mut handler)?;
        let call = Expr::Call(
            Box::new(Expr::Var(call_name.to_string())),
            call_args.into_iter().map(|value| Arg { name: None, value }).collect(),
        );
        let field = |f: &str| Expr::Field(Box::new(Expr::Var(tmp.clone())), f.to_string());
        let ok_branch = Block { stmts: vec![], tail: Some(Box::new(field("value"))), stmt_lines: vec![] };
        let check = Expr::If {
            cond: Box::new(Expr::Binary(BinOp::Ne, Box::new(field("err")), Box::new(Expr::Int(0)))),
            then_branch: Box::new(handler),
            else_branch: Some(Box::new(ok_branch)),
        };
        let mut outer = Block::default();
        outer.push_stmt(
            Stmt::Let { mutable: false, name: tmp.clone(), ty: None, value: call, array_len: None, refinement: vec![] },
            0,
        );
        outer.tail = Some(Box::new(check));
        *e = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(outer),
            else_branch: Some(Box::new(Block { stmts: vec![], tail: Some(Box::new(Expr::Int(0))), stmt_lines: vec![] })),
        };
        Ok(Ty::Dec(result.0, result.1))
    }

    fn flow_msg(&self, name: &str) -> String {
        format!(
            "`{name}` takes a decimal, and a decimal does not flow into an integer or a float implicitly: write `decimal_units(..)` to take its unit count [E2306]"
        )
    }

    /// Checks `e`, converting a literal to units where `want` is a decimal; returns its type.
    fn expr_to(&mut self, e: &mut Expr, want: Option<Ty>) -> Result<Ty, String> {
        let got = self.expr(e, want.clone())?;
        match (&want, &got) {
            (Some(Ty::Dec(p, s)), Ty::Lit(text)) => {
                let u = literal_units(text, *p, *s).map_err(|m| self.err(m))?;
                *e = Expr::Int(u);
                Ok(Ty::Dec(*p, *s))
            }
            (Some(Ty::Dec(p, s)), Ty::IntLit(n)) => {
                let u = literal_units(&n.to_string(), *p, *s).map_err(|m| self.err(m))?;
                *e = Expr::Int(u);
                Ok(Ty::Dec(*p, *s))
            }
            (Some(Ty::Dec(p, s)), Ty::Dec(gp, gs)) => {
                if gs != s {
                    return Err(self.err(format!(
                        "`decimal<{gp},{gs}>` and `decimal<{p},{s}>` have different scales: convert one with `rescale(.., {s}, <rounding mode>)` [E2301]"
                    )));
                }
                if gp > p {
                    return Err(self.err(format!(
                        "a `decimal<{gp},{gs}>` does not fit a `decimal<{p},{s}>`: a narrowing is written, with its rounding mode: `narrow(x, RoundHalfEven)` [E2302]"
                    )));
                }
                Ok(got)
            }
            _ => Ok(got),
        }
    }

    fn expr(&mut self, e: &mut Expr, want: Option<Ty>) -> Result<Ty, String> {
        match e {
            Expr::Decimal(t) => Ok(Ty::Lit(t.clone())),
            Expr::Int(n) => Ok(Ty::IntLit(*n)),
            Expr::Var(n) => Ok(self.env.get(n).cloned().unwrap_or(Ty::Other)),
            Expr::Binary(op, a, b) => {
                let op = op.clone();
                let is_arith = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div);
                let is_cmp = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge);
                let ta0 = self.expr(a, None)?;
                let tb0 = self.expr(b, None)?;
                if !(is_arith || is_cmp) || !(matches!(ta0, Ty::Dec(..)) || matches!(tb0, Ty::Dec(..))) {
                    // not decimal arithmetic: literals keep their meaning
                    return Ok(if matches!(ta0, Ty::Int) || matches!(tb0, Ty::Int) { Ty::Int } else { Ty::Other });
                }
                if op == BinOp::Div {
                    return Err(self.err(
                        "the operator `/` does not exist on decimals: write `div(a, b, scale: S, RoundHalfEven)` with a result scale and a rounding mode [E2303]".to_string(),
                    ));
                }
                // The literal side takes the decimal side's type.
                let dec = match (&ta0, &tb0) {
                    (Ty::Dec(p, s), _) | (_, Ty::Dec(p, s)) => (*p, *s),
                    _ => unreachable!(),
                };
                let ta = self.expr_to(a, Some(Ty::Dec(dec.0, dec.1)))?;
                let tb = self.expr_to(b, Some(Ty::Dec(dec.0, dec.1)))?;
                let (Ty::Dec(pa, sa), Ty::Dec(pb, sb)) = (ta, tb) else {
                    return Err(self.err(
                        "a decimal and a plain number do not mix: use `decimal_from_units(n)` or a literal [E2306]".to_string(),
                    ));
                };
                if is_cmp {
                    if sa != sb {
                        return Err(self.err(format!(
                            "scales {sa} and {sb} cannot be compared: convert one with `rescale` [E2301]"
                        )));
                    }
                    return Ok(Ty::Other);
                }
                if matches!(op, BinOp::Add | BinOp::Sub) {
                    if sa != sb {
                        return Err(self.err(format!(
                            "`decimal<{pa},{sa}>` and `decimal<{pb},{sb}>` have different scales: convert one with `rescale(.., {}, <rounding mode>)` [E2301]",
                            sa.max(sb)
                        )));
                    }
                    let p = pa.max(pb) + 1;
                    if p > MAX_PRECISION {
                        return Err(self.err(format!(
                            "the sum would hold {p} digits, past the {MAX_PRECISION} of v1: narrow an operand first with `narrow` [E2302]"
                        )));
                    }
                    return Ok(Ty::Dec(p, sa));
                }
                // Mul
                let (p, s) = (pa + pb, sa + sb);
                if p > MAX_PRECISION {
                    return Err(self.err(format!(
                        "the product would hold {p} digits, past the {MAX_PRECISION} of v1: narrow an operand first with `narrow` [E2302]"
                    )));
                }
                Ok(Ty::Dec(p, s))
            }
            Expr::Call(callee, _) if matches!(callee.as_ref(), Expr::Var(n) if matches!(n.as_str(), "narrow" | "rescale" | "div" | "mul")) && self.sigs.get(match callee.as_ref() { Expr::Var(n) => n.as_str(), _ => "" }).is_none() => {
                Err(self.err("a narrowing can fail, and leaving its failure out does not compile: write `else size_error { .. }` after it [E2307]".to_string()))
            }
            Expr::Call(callee, args) => {
                let name = match callee.as_ref() {
                    Expr::Var(n) => n.clone(),
                    _ => String::new(),
                };
                if name == "decimal_units" && args.len() == 1 {
                    let t = self.expr(&mut args[0].value, None)?;
                    let inner = std::mem::replace(&mut args[0].value, Expr::Int(0));
                    *e = inner;
                    let _ = t;
                    return Ok(Ty::Int);
                }
                if name == "decimal_from_units" && args.len() == 1 {
                    self.expr(&mut args[0].value, None)?;
                    let inner = std::mem::replace(&mut args[0].value, Expr::Int(0));
                    *e = inner;
                    return Ok(match want {
                        Some(Ty::Dec(p, s)) => Ty::Dec(p, s),
                        _ => Ty::Other,
                    });
                }
                let ptys = self.sigs.get(&name).map(|(p, _)| p.clone());
                for (i, a) in args.iter_mut().enumerate() {
                    let w = ptys.as_ref().and_then(|p| p.get(i)).and_then(dec_of).map(|(p, s)| Ty::Dec(p, s));
                    self.expr_to(&mut a.value, w)?;
                }
                if let Some((_, Some(r))) = self.sigs.get(&name) {
                    if let Some((p, s)) = dec_of(r) {
                        return Ok(Ty::Dec(p, s));
                    }
                }
                Ok(Ty::Other)
            }
            Expr::Cast(b, t) => {
                self.expr(b, None)?;
                erase(t);
                Ok(Ty::Other)
            }
            Expr::Unary(_, b) => self.expr(b, None),
            Expr::Field(b, _) => {
                self.expr(b, None)?;
                Ok(Ty::Other)
            }
            Expr::Index(a, b) => {
                self.expr(a, None)?;
                self.expr(b, None)?;
                Ok(Ty::Other)
            }
            Expr::If { cond, then_branch, else_branch: None }
                if matches!(cond.as_ref(), Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(n) if matches!(n.as_str(), "narrow" | "rescale" | "div" | "mul"))) =>
            {
                let ty = self.size_form(e, want)?;
                Ok(ty)
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.expr(cond, None)?;
                self.block(then_branch)?;
                if let Some(eb) = else_branch {
                    self.block(eb)?;
                }
                Ok(Ty::Other)
            }
            _ => Ok(Ty::Other),
        }
    }
}

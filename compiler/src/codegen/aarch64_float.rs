// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Floating point for the AArch64 backend: `f64` and `f32` values, their arithmetic (`%` is C's
//! `fmod`), comparisons and conversions, float parameters and results (AAPCS64), float views and the float memory
//! builtins.
//!
//! A float expression leaves its value in `d0` as a double, the way an integer one leaves it in
//! `x0`. An `f32` value is held there widened: every `f32` operation narrows its operands to `s0`
//! and `s1`, runs in single precision and widens the result back, so `f32` arithmetic rounds as a
//! single does. A float local or parameter takes one 8-byte frame slot holding the double. At the
//! edges the width is the declared one: an `f32` parameter or result travels in `s0..s7` (past the
//! eighth, in the low 4 bytes of an 8-byte stack slot), an `f32` view element or `peekf32`/`pokef32` cell is 4 bytes.
//!
//! A float literal has no width of its own: next to an `f32` it is an `f32`, otherwise an `f64`.
//! `peekf32` yields an `f64` (the single, widened), as on x86-64.

use super::A64;
use crate::ast::{Arg, BinOp, Block, Expr, Type, UnOp};

/// The float kind of a value. `Lit` is an unsuffixed literal, which takes the kind of what it
/// meets and is an `f64` on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Fk {
    F32,
    F64,
    Lit,
}

impl Fk {
    /// The kind a value of this kind is stored and computed as.
    pub(super) fn resolved(self) -> Fk {
        if self == Fk::F32 { Fk::F32 } else { Fk::F64 }
    }
}

/// The float kind a declared type names.
pub(super) fn float_kind_of_type(ty: &Type) -> Option<Fk> {
    match ty {
        Type::Named(n) if n == "f64" => Some(Fk::F64),
        Type::Named(n) if n == "f32" => Some(Fk::F32),
        _ => None,
    }
}

/// The kind of an arithmetic result: `f64` wins, then `f32`; two literals stay a literal.
fn combine(a: Option<Fk>, b: Option<Fk>) -> Option<Fk> {
    match (a, b) {
        (None, None) => None,
        (Some(Fk::F64), _) | (_, Some(Fk::F64)) => Some(Fk::F64),
        (Some(Fk::F32), _) | (_, Some(Fk::F32)) => Some(Fk::F32),
        _ => Some(Fk::Lit),
    }
}

/// The float signature of a function: the kind of each parameter, and of the result.
#[derive(Clone, Default)]
pub(super) struct FloatSig {
    pub(super) params: Vec<Option<Fk>>,
    pub(super) ret: Option<Fk>,
}

impl A64 {
    /// The float kind of an expression, or `None` for an integer-class one.
    pub(super) fn fty(&self, e: &Expr) -> Option<Fk> {
        match e {
            Expr::Decimal(_) => Some(Fk::Lit),
            Expr::Var(n) => {
                if self.locals.contains_key(n) {
                    self.ftypes.get(n).copied()
                } else {
                    self.global_ftypes.get(n).copied()
                }
            }
            Expr::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod, l, r) => {
                combine(self.fty(l), self.fty(r))
            }
            Expr::Call(callee, _) => match callee.as_ref() {
                Expr::Var(n) if n == "peekf64" || n == "peekf32" => Some(Fk::F64),
                Expr::Var(n) => self.fsigs.get(n).and_then(|s| s.ret),
                _ => None,
            },
            Expr::Index(base, _) => self.fview_of(base),
            Expr::Unary(UnOp::Neg, inner) => self.fty(inner),
            Expr::Cast(_, ty) => float_kind_of_type(ty),
            Expr::If { then_branch, .. } => then_branch.tail.as_ref().and_then(|t| self.fty(t)),
            _ => None,
        }
    }

    /// The element kind of a float view named by `base`.
    pub(super) fn fview_of(&self, base: &Expr) -> Option<Fk> {
        match base {
            Expr::Var(n) => self.fview.get(n).copied(),
            _ => None,
        }
    }

    /// d0 <- d0 rounded to the nearest single.
    fn round_to_single(&mut self) {
        self.line("    fcvt s0, d0");
        self.line("    fcvt d0, s0");
    }

    /// Evaluates a float expression of kind `k` (its own) into `d0`.
    pub(super) fn fexpr(&mut self, e: &Expr, k: Fk) {
        let k = k.resolved();
        match e {
            Expr::Decimal(s) => {
                let v: f64 = s.parse().unwrap_or(0.0);
                self.load_imm(v.to_bits() as i64);
                self.line("    fmov d0, x0");
            }
            Expr::Var(name) => {
                if self.locals.contains_key(name) {
                    let off = self.slot(name);
                    self.load_frame("d0", off);
                } else {
                    let sym = super::msym(name);
                    self.line(&format!("    adrp x0, {sym}"));
                    self.line(&format!("    ldr d0, [x0, #:lo12:{sym}]"));
                }
            }
            Expr::Binary(op, l, r) => {
                self.foperand(l, k);
                self.line("    str d0, [sp, #-16]!"); // push left
                self.foperand(r, k);
                self.line("    fmov d1, d0"); // right -> d1
                self.line("    ldr d0, [sp], #16"); // pop left -> d0
                let insn = match op {
                    BinOp::Add => "fadd",
                    BinOp::Sub => "fsub",
                    BinOp::Mul => "fmul",
                    BinOp::Div => "fdiv",
                    // The remainder of two singles is a single, so the double one is exact for both.
                    BinOp::Mod => {
                        self.uses_fmod = true;
                        self.line("    bl sond_fmod");
                        return;
                    }
                    other => unreachable!("fty: {other:?} is not a float operator"),
                };
                if k == Fk::F32 {
                    self.line("    fcvt s0, d0");
                    self.line("    fcvt s1, d1");
                    self.line(&format!("    {insn} s0, s0, s1"));
                    self.line("    fcvt d0, s0");
                } else {
                    self.line(&format!("    {insn} d0, d0, d1"));
                }
            }
            Expr::Call(callee, args) => self.call(callee, args),
            Expr::Unary(UnOp::Neg, inner) => {
                self.foperand(inner, k);
                self.line("    fneg d0, d0");
            }
            Expr::Cast(inner, _) => self.foperand(inner, k),
            Expr::If { cond, then_branch, else_branch } => {
                let else_l = self.fresh_label("felse");
                let end_l = self.fresh_label("fend");
                self.expr(cond);
                self.line(&format!("    cbz x0, {else_l}"));
                self.fblock(then_branch, k);
                self.line(&format!("    b {end_l}"));
                self.line(&format!("{else_l}:"));
                match else_branch {
                    Some(eb) => self.fblock(eb, k),
                    None => self.line("    movi d0, #0"),
                }
                self.line(&format!("{end_l}:"));
            }
            Expr::Index(base, index) => {
                let ek = self.fview_of(base).expect("checked: a float view");
                self.float_element_address(base, index, ek);
                self.line("    mov x0, x1");
                self.load_float_at_x0(ek);
            }
            other => super::super::unsupported(super::super::AARCH64, format!("the float expression `{}`", crate::ptrcheck::expr_as_written(other))),
        }
    }

    /// Evaluates `e` into `d0` as a value of kind `k`: an integer is converted, a double headed
    /// for an `f32` is rounded to a single.
    pub(super) fn foperand(&mut self, e: &Expr, k: Fk) {
        let k = k.resolved();
        match self.fty(e) {
            Some(ek) => {
                self.fexpr(e, ek);
                if k == Fk::F32 && ek.resolved() != Fk::F32 {
                    self.round_to_single();
                }
            }
            None => {
                self.expr(e);
                if k == Fk::F32 {
                    self.line("    scvtf s0, x0");
                    self.line("    fcvt d0, s0");
                } else {
                    self.line("    scvtf d0, x0");
                }
            }
        }
    }

    /// A block whose value is a float of kind `k`, left in `d0`.
    pub(super) fn fblock(&mut self, block: &Block, k: Fk) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.foperand(tail, k);
        }
    }

    /// A comparison with a float operand: `fcmp`, then the condition that is false when either
    /// side is NaN (`mi`/`ls` for less, `gt`/`ge` for greater), leaving 0/1 in `x0`.
    pub(super) fn fcompare(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        let k = combine(self.fty(l), self.fty(r)).unwrap_or(Fk::F64).resolved();
        self.foperand(l, k);
        self.line("    str d0, [sp, #-16]!");
        self.foperand(r, k);
        self.line("    fmov d1, d0");
        self.line("    ldr d0, [sp], #16");
        self.line("    fcmp d0, d1");
        let cond = match op {
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "mi",
            BinOp::Le => "ls",
            BinOp::Gt => "gt",
            BinOp::Ge => "ge",
            _ => unreachable!("fcompare only handles comparisons"),
        };
        self.line(&format!("    cset x0, {cond}"));
    }

    /// `x as T` to an integer or pointer type: a float source truncates toward zero; the result
    /// is narrowed to T's width and signedness.
    pub(super) fn cast_to_integer(&mut self, inner: &Expr, ty: &Type) {
        match self.fty(inner) {
            Some(k) => {
                self.fexpr(inner, k);
                self.line("    fcvtzs x0, d0");
            }
            None => self.expr(inner),
        }
        self.canon(super::super::kind_of_type(ty));
    }

    /// x1 <- the address of `base[index]` in a float view of kind `ek`.
    fn float_element_address(&mut self, base: &Expr, index: &Expr, ek: Fk) {
        self.expr(base);
        self.line("    str x0, [sp, #-16]!"); // push base
        self.expr(index);
        let shift = if ek == Fk::F32 { 2 } else { 3 };
        self.line(&format!("    lsl x0, x0, #{shift}"));
        self.line("    ldr x1, [sp], #16");
        self.line("    add x1, x1, x0");
    }

    /// d0 <- the float of kind `ek` at [x0].
    fn load_float_at_x0(&mut self, ek: Fk) {
        if ek == Fk::F32 {
            self.line("    ldr s0, [x0]");
            self.line("    fcvt d0, s0");
        } else {
            self.line("    ldr d0, [x0]");
        }
    }

    /// [x1] <- d0 as a float of kind `ek`.
    fn store_float_at_x1(&mut self, ek: Fk) {
        if ek == Fk::F32 {
            self.line("    fcvt s0, d0");
            self.line("    str s0, [x1]");
        } else {
            self.line("    str d0, [x1]");
        }
    }

    /// `v[i] = value` on a float view.
    pub(super) fn float_index_assign(&mut self, base: &Expr, index: &Expr, value: &Expr, ek: Fk) {
        self.float_element_address(base, index, ek);
        self.line("    str x1, [sp, #-16]!"); // push the address
        self.foperand(value, ek);
        self.line("    ldr x1, [sp], #16");
        self.store_float_at_x1(ek);
    }

    /// `let name: T = value` / `let name = value` for a float `T`, kind `k`.
    pub(super) fn float_let(&mut self, name: &str, value: &Expr, k: Fk) {
        let k = k.resolved();
        self.foperand(value, k);
        let off = self.slot(name);
        self.store_frame("d0", off);
        self.ftypes.insert(name.to_string(), k);
    }

    /// `name = value` for a float variable (a local or a module-level one) of kind `k`.
    pub(super) fn float_assign(&mut self, name: &str, value: &Expr, k: Fk) {
        self.foperand(value, k);
        if self.locals.contains_key(name) {
            let off = self.slot(name);
            self.store_frame("d0", off);
        } else {
            let sym = super::msym(name);
            self.line(&format!("    adrp x1, {sym}"));
            self.line(&format!("    str d0, [x1, #:lo12:{sym}]"));
        }
    }

    /// The elements of `let v: f64[n] = {..}` (or `f32`), stored through the base in slot `off`.
    pub(super) fn float_view_items(&mut self, off: i32, items: &[Expr], ek: Fk) {
        let width = if ek == Fk::F32 { 4 } else { 8 };
        for (i, item) in items.iter().enumerate() {
            self.foperand(item, ek);
            self.load_frame("x1", off);
            let byte = i * width;
            self.line(&format!("    movz x2, #{}", byte & 0xffff));
            if byte > 0xffff {
                self.line(&format!("    movk x2, #{}, lsl #16", byte >> 16));
            }
            self.line("    add x1, x1, x2");
            self.store_float_at_x1(ek);
        }
    }

    /// The float memory builtins; false when `name` is none of them.
    pub(super) fn float_builtin(&mut self, name: &str, args: &[Arg]) -> bool {
        match name {
            "peekf64" | "peekf32" => {
                assert_eq!(args.len(), 1, "{name} expects (ptr)");
                self.expr(&args[0].value);
                self.load_float_at_x0(if name == "peekf32" { Fk::F32 } else { Fk::F64 });
            }
            "pokef64" | "pokef32" => {
                assert_eq!(args.len(), 2, "{name} expects (ptr, val)");
                self.expr(&args[0].value);
                self.line("    str x0, [sp, #-16]!"); // push ptr
                self.foperand(&args[1].value, Fk::F64);
                self.line("    ldr x1, [sp], #16");
                self.store_float_at_x1(if name == "pokef32" { Fk::F32 } else { Fk::F64 });
                self.line("    mov x0, #0"); // the poke yields unit
            }
            _ => return false,
        }
        true
    }

    /// `sond_fmod`: d0 <- fmod(d0, d1), C's `fmod`: exact, with the sign of the dividend. The
    /// quotient is never formed (`a - trunc(a / b) * b` rounds `a / b` and can answer even a
    /// negative remainder for positive operands); instead the significands are reduced by binary
    /// long division, as musl's `fmod` does. Clobbers x2..x8 and d1.
    pub(super) fn emit_fmod_helper(&mut self) {
        if !self.uses_fmod {
            return;
        }
        for line in [
            ".text",
            ".p2align 2",
            "sond_fmod:",
            "    fmov x2, d0",
            "    fmov x3, d1",
            "    ubfx x4, x2, #52, #11", // ex
            "    ubfx x5, x3, #52, #11", // ey
            "    lsr x6, x2, #63",       // the sign of x, which the result keeps
            "    lsl x7, x3, #1",
            "    cbz x7, .Lfm_nan", // y = 0
            "    fcmp d1, d1",
            "    b.vs .Lfm_nan", // y is NaN
            "    cmp x4, #0x7ff",
            "    b.eq .Lfm_nan", // x is infinite or NaN
            "    lsl x8, x2, #1",
            "    cmp x8, x7",
            "    b.eq .Lfm_zero", // |x| = |y|
            "    b.hi .Lfm_xnorm",
            "    ret", // |x| < |y| (y may be infinite): x itself
            // x and y as an integer significand with its top bit at 52, and an exponent.
            ".Lfm_xnorm:",
            "    cbnz x4, .Lfm_xn",
            "    lsl x7, x2, #12", // subnormal x
            "    clz x7, x7",
            "    neg x4, x7",
            "    add x7, x7, #1",
            "    lsl x2, x2, x7",
            "    b .Lfm_ynorm",
            ".Lfm_xn:",
            "    and x2, x2, #0xfffffffffffff",
            "    orr x2, x2, #0x10000000000000",
            ".Lfm_ynorm:",
            "    cbnz x5, .Lfm_yn",
            "    lsl x7, x3, #12", // subnormal y
            "    clz x7, x7",
            "    neg x5, x7",
            "    add x7, x7, #1",
            "    lsl x3, x3, x7",
            "    b .Lfm_loop",
            ".Lfm_yn:",
            "    and x3, x3, #0xfffffffffffff",
            "    orr x3, x3, #0x10000000000000",
            // One bit of the quotient per step: subtract y where it fits, then shift.
            ".Lfm_loop:",
            "    cmp x4, x5",
            "    b.le .Lfm_last",
            "    subs x7, x2, x3",
            "    b.mi .Lfm_shift",
            "    b.eq .Lfm_zero",
            "    mov x2, x7",
            ".Lfm_shift:",
            "    lsl x2, x2, #1",
            "    sub x4, x4, #1",
            "    b .Lfm_loop",
            ".Lfm_last:",
            "    subs x7, x2, x3",
            "    b.mi .Lfm_norm",
            "    b.eq .Lfm_zero",
            "    mov x2, x7",
            ".Lfm_norm:", // bring the top bit back to 52
            "    lsr x7, x2, #52",
            "    cbnz x7, .Lfm_scale",
            "    lsl x2, x2, #1",
            "    sub x4, x4, #1",
            "    b .Lfm_norm",
            ".Lfm_scale:",
            "    cmp x4, #0",
            "    b.le .Lfm_sub",
            "    and x2, x2, #0xfffffffffffff", // a normal result: drop the implicit bit
            "    orr x2, x2, x4, lsl #52",
            "    b .Lfm_sign",
            ".Lfm_sub:", // a subnormal result
            "    neg x7, x4",
            "    add x7, x7, #1",
            "    lsr x2, x2, x7",
            ".Lfm_sign:",
            "    orr x2, x2, x6, lsl #63",
            "    fmov d0, x2",
            "    ret",
            ".Lfm_zero:", // a zero with the sign of x
            "    movi d1, #0",
            "    fmul d0, d0, d1",
            "    ret",
            ".Lfm_nan:",
            "    fmul d0, d0, d1",
            "    fdiv d0, d0, d0",
            "    ret",
        ] {
            self.line(line);
        }
    }
}

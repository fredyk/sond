// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The integer kinds on AArch64: `u8 i8 u16 i16 u32 i32 i64 u64`, with the x86-64 backend's
//! semantics (`codegen/expr.rs`). A value is held in `x0` CANONICAL: sign-extended (signed) or
//! zero-extended (unsigned) from its width. Parameters are canonicalized on entry, a narrow `let`
//! and a cast on their way in, and an arithmetic result after each operation; a comparison, a
//! division and a `>>` are unsigned when an operand (the left one, for `>>`) is unsigned.

use super::super::{Ty, combine_kind, kind_of_type};
use super::A64;
use crate::ast::{BinOp, Expr, UnOp};
use crate::intrinsics::ResultKind;
use crate::vector::{Builtin, Lane, builtin};

impl A64 {
    /// The integer kind of an expression, as the x86-64 backend types it (`ty_of`): it decides
    /// the signedness of compare/divide/shift and the width a result is canonicalized to.
    pub(super) fn ity(&self, e: &Expr) -> Ty {
        match e {
            Expr::Var(n) => self
                .var_types
                .get(n)
                .or_else(|| self.global_types.get(n))
                .copied()
                .unwrap_or(Ty::I64),
            Expr::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, l, r) => {
                combine_kind(self.ity(l), self.ity(r))
            }
            Expr::Call(callee, args) => {
                let Expr::Var(name) = callee.as_ref() else { return Ty::I64 };
                match builtin(name) {
                    Some(Builtin::CpuHasAvx2 | Builtin::Store(_)) => return Ty::I64,
                    Some(Builtin::Op("vlane")) => {
                        if let Some(v) = args.first().and_then(|a| self.neon_vty(&a.value)) {
                            return match v.lane {
                                Lane::U8 => Ty::U8,
                                Lane::U16 => Ty::U16,
                                Lane::I16 => Ty::I16,
                                Lane::U32 => Ty::U32,
                                Lane::U64 => Ty::U64,
                            };
                        }
                    }
                    _ => {}
                }
                if let Some(k) = self.fn_rets.get(name) {
                    return *k;
                }
                match crate::intrinsics::lookup(name).map(|i| i.result) {
                    Some(ResultKind::U64) => Ty::U64,
                    Some(ResultKind::FirstArg)
                        if args.first().is_some_and(|a| self.ity(&a.value).is_unsigned()) =>
                    {
                        Ty::U64
                    }
                    _ => Ty::I64,
                }
            }
            Expr::Index(base, _) => match base.as_ref() {
                Expr::Var(n) => self.view_elem.get(n).copied().unwrap_or(Ty::I64),
                _ => Ty::I64,
            },
            Expr::Unary(UnOp::Neg, inner) => self.ity(inner),
            Expr::Cast(_, ty) => kind_of_type(ty),
            Expr::If { then_branch, .. } => {
                then_branch.tail.as_ref().map_or(Ty::I64, |t| self.ity(t))
            }
            _ => Ty::I64,
        }
    }

    /// x0 <- x0 canonical at `ty`: sign- or zero-extended from its width (writing a `w` register
    /// zero-extends into the `x` one). Nothing for a 64-bit kind.
    pub(super) fn canon(&mut self, ty: Ty) {
        let insn = match (ty.bits(), ty.is_unsigned()) {
            (8, true) => "uxtb w0, w0",
            (8, false) => "sxtb x0, w0",
            (16, true) => "uxth w0, w0",
            (16, false) => "sxth x0, w0",
            (32, true) => "mov w0, w0",
            (32, false) => "sxtw x0, w0",
            _ => return,
        };
        self.line(&format!("    {insn}"));
    }

    /// x0 <- x0's low `bits` zero-extended: what `>>>` shifts for a narrow signed operand, held
    /// sign-extended, so the sign bits above its width are not dragged down into the result.
    fn zero_extend_low(&mut self, bits: u32) {
        self.line(match bits {
            8 => "    uxtb w0, w0",
            16 => "    uxth w0, w0",
            _ => "    mov w0, w0",
        });
    }

    /// `l op r` for an integer operator other than `&&`/`||`, with the left operand in x0 and
    /// the right in x1; the result is left in x0.
    pub(super) fn int_binary_op(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        let (lt, rt) = (self.ity(l), self.ity(r));
        let usig = lt.is_unsigned() || rt.is_unsigned();
        let res = combine_kind(lt, rt);
        match op {
            BinOp::Add => self.line("    add x0, x0, x1"),
            BinOp::Sub => self.line("    sub x0, x0, x1"),
            BinOp::Mul => self.line("    mul x0, x0, x1"),
            BinOp::Div | BinOp::Mod => {
                let div = if usig { "udiv" } else { "sdiv" };
                self.guard_division(!usig);
                if matches!(op, BinOp::Div) {
                    self.line(&format!("    {div} x0, x0, x1"));
                } else {
                    self.line(&format!("    {div} x2, x0, x1"));
                    self.line("    msub x0, x2, x1, x0"); // x0 = x0 - x2*x1
                }
            }
            BinOp::BitAnd => self.line("    and x0, x0, x1"),
            BinOp::BitOr => self.line("    orr x0, x0, x1"),
            BinOp::BitXor => self.line("    eor x0, x0, x1"),
            // The register forms take the amount mod 64, as x86-64's `%cl` count does.
            BinOp::Shl => self.line("    lsl x0, x0, x1"),
            // `>>` follows the LEFT operand: logical for an unsigned one, arithmetic otherwise.
            BinOp::Shr if lt.is_unsigned() => self.line("    lsr x0, x0, x1"),
            BinOp::Shr => self.line("    asr x0, x0, x1"),
            BinOp::LShr => {
                if lt.bits() < 64 && !lt.is_unsigned() {
                    self.zero_extend_low(lt.bits());
                }
                self.line("    lsr x0, x0, x1");
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                let cond = match (op, usig) {
                    (BinOp::Eq, _) => "eq",
                    (BinOp::Ne, _) => "ne",
                    (BinOp::Lt, false) => "lt",
                    (BinOp::Lt, true) => "lo",
                    (BinOp::Gt, false) => "gt",
                    (BinOp::Gt, true) => "hi",
                    (BinOp::Le, false) => "le",
                    (BinOp::Le, true) => "ls",
                    (BinOp::Ge, false) => "ge",
                    _ => "hs",
                };
                self.line("    cmp x0, x1");
                self.line(&format!("    cset x0, {cond}"));
                return; // a 0/1 bool is canonical
            }
            other => super::super::unsupported(super::super::AARCH64, format!("the operator {other:?}")),
        }
        if res.bits() < 64 && !self.bitwise_keeps_canonical(op, l, r, res) {
            self.canon(res);
        }
    }

    /// Whether `l op r` is already canonical at `res`'s width: `&`, `|` and `^` of two values
    /// each canonical at that same width (zero- or sign-extended alike) give one again. The x86-64
    /// backend skips the canonicalization exactly there, so this one does too.
    fn bitwise_keeps_canonical(&self, op: &BinOp, l: &Expr, r: &Expr, res: Ty) -> bool {
        if !matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) {
            return false;
        }
        let canonical = |e: &Expr| match e {
            Expr::Int(v) => {
                let bits = res.bits();
                if res.is_unsigned() {
                    *v >= 0 && (*v as u64) >> bits == 0
                } else {
                    let lim = 1i64 << (bits - 1);
                    (-lim..lim).contains(v)
                }
            }
            _ => {
                let t = self.ity(e);
                t.bits() == res.bits() && t.is_unsigned() == res.is_unsigned() && !t.is_float()
            }
        };
        canonical(l) && canonical(r)
    }
}

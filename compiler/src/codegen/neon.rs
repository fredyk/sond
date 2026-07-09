// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The 128-bit SIMD vector types (`crate::vector`) on AArch64, lowered to NEON (Advanced SIMD,
//! part of every ARMv8-A core, so no feature test is needed).
//!
//! The scheme is the integer one of this backend with a vector accumulator: every vector
//! expression leaves its value in `q0`; a binary operation pushes the left operand (16 bytes,
//! keeping `sp` aligned) while the right one is computed. A vector local or parameter lives in a
//! 16-byte frame slot below the integer locals. The 256-bit (AVX2) types are x86-only: a
//! function marked `#[target_feature(avx2)]` becomes a trap here and `cpu_has_avx2()` is 0, so
//! the guarded call that is its only way in never runs it.
//!
//! As on x86-64, no lowering branches on a lane: every operation is a fixed instruction
//! sequence, so constant-time kernels stay constant-time.

use super::A64;
use crate::ast::{Arg, BinOp, Expr, Stmt, UnOp};
use crate::vector::{Builtin, Lane, VTy, builtin, const_arg, vty_of_type};

/// A function's vector signature on AArch64.
#[derive(Clone, Default)]
pub(super) struct NeonSig {
    pub(super) params: Vec<Option<VTy>>,
    pub(super) ret: Option<VTy>,
    pub(super) avx2: bool,
}

impl NeonSig {
    pub(super) fn has_vectors(&self) -> bool {
        self.ret.is_some() || self.params.iter().any(Option::is_some)
    }
}

/// The arrangement specifier of a whole register of these lanes (`4s`).
fn arr(l: Lane) -> &'static str {
    match l.bits() {
        8 => "16b",
        16 => "8h",
        32 => "4s",
        _ => "2d",
    }
}

/// The element specifier of one lane (`s`).
fn elt(l: Lane) -> &'static str {
    match l.bits() {
        8 => "b",
        16 => "h",
        32 => "s",
        _ => "d",
    }
}

/// The general register a lane moves through: `w0` for up to 32 bits, `x0` for 64.
fn gpr(l: Lane, n: u32) -> String {
    if l.bits() == 64 { format!("x{n}") } else { format!("w{n}") }
}

fn lane_bytes(v: VTy, vals: &[i64]) -> Vec<u8> {
    let lb = (v.lane.bits() / 8) as usize;
    vals.iter().flat_map(|&x| (x as u64).to_le_bytes()[..lb].to_vec()).collect()
}

impl A64 {
    /// The vector type of an expression in the function being emitted.
    pub(super) fn neon_vty(&self, e: &Expr) -> Option<VTy> {
        crate::vector::expr_vty(
            e,
            &|n| self.vvars.get(n).map(|(v, _)| *v),
            &|f| self.vsigs.get(f).map(|s| s.ret),
        )
    }

    /// The frame offset of the next 16-byte vector slot (below the integer locals).
    fn neon_slot(&mut self) -> i32 {
        self.vslots += 1;
        -(self.vbase + 16 * self.vslots)
    }

    fn push_q0(&mut self) {
        self.line("    str q0, [sp, #-16]!");
    }

    fn pop_q(&mut self, n: u32) {
        self.line(&format!("    ldr q{n}, [sp], #16"));
    }

    /// `let`/assignment of a vector local; false when `stmt` is not one.
    pub(super) fn neon_stmt(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Let { name, ty, value, array_len: None, .. } => {
                let declared = ty.as_ref().and_then(vty_of_type);
                let Some(v) = declared.or_else(|| self.neon_vty(value)) else { return false };
                if declared.is_some() && matches!(value, Expr::Int(0)) {
                    self.line("    movi v0.16b, #0");
                } else {
                    self.neon_expr(value);
                }
                let off = self.neon_slot();
                self.store_frame("q0", off);
                self.vvars.insert(name.clone(), (v, off));
                true
            }
            Stmt::Assign { target: Expr::Var(name), value } => {
                let Some(&(_, off)) = self.vvars.get(name) else { return false };
                self.neon_expr(value);
                self.store_frame("q0", off);
                true
            }
            _ => false,
        }
    }

    /// Stores the vector parameter held in `reg` (a `q` register) into a fresh slot.
    pub(super) fn neon_param(&mut self, name: &str, v: VTy, reg: &str) {
        let off = self.neon_slot();
        self.store_frame(reg, off);
        self.vvars.insert(name.to_string(), (v, off));
    }

    /// Evaluates a vector expression into `q0`; returns its type.
    pub(super) fn neon_expr(&mut self, e: &Expr) -> VTy {
        match e {
            Expr::Var(n) => {
                let (v, off) = *self.vvars.get(n).unwrap_or_else(|| panic!("aarch64 codegen: unknown vector `{n}`"));
                self.load_frame("q0", off);
                v
            }
            Expr::Cast(x, ty) => {
                self.neon_expr(x);
                vty_of_type(ty).expect("checked: a vector cast")
            }
            Expr::Unary(op, x) => {
                let v = self.neon_expr(x);
                match op {
                    UnOp::Neg => self.line(&format!("    neg v0.{a}, v0.{a}", a = arr(v.lane))),
                    _ => self.line("    mvn v0.16b, v0.16b"),
                }
                v
            }
            Expr::Binary(op, l, r) => self.neon_binary(op, l, r),
            Expr::If { cond, then_branch, else_branch } => {
                let v = self.neon_vty(e).expect("checked: a vector `if`");
                self.if_else(cond, then_branch, else_branch.as_deref());
                v
            }
            Expr::Call(callee, args) => {
                let Expr::Var(name) = callee.as_ref() else { unreachable!("checked: a named call") };
                if self.vsigs.get(name).is_some_and(NeonSig::has_vectors) {
                    self.call_user(name, args);
                    return self.vsigs[name].ret.expect("checked: returns a vector");
                }
                let b = builtin(name).unwrap_or_else(|| panic!("aarch64 codegen: `{name}` is not a vector builtin"));
                self.neon_builtin(b, args)
            }
            other => panic!("aarch64 codegen: not a vector expression: {other:?}"),
        }
    }

    /// `l` into `q0` and `r` into `q1`.
    fn neon_operands(&mut self, l: &Expr, r: &Expr) -> VTy {
        let v = self.neon_expr(l);
        self.push_q0();
        self.neon_expr(r);
        self.line("    mov v1.16b, v0.16b");
        self.pop_q(0);
        v
    }

    fn neon_binary(&mut self, op: &BinOp, l: &Expr, r: &Expr) -> VTy {
        if matches!(op, BinOp::Shl | BinOp::Shr | BinOp::LShr) {
            let v = self.neon_vty(l).expect("checked: a vector shift");
            let a = arr(v.lane);
            let bits = v.lane.bits() as i64;
            let signed_right = *op == BinOp::Shr && v.lane.signed();
            if let Some(n) = const_arg(r) {
                self.neon_expr(l);
                if n != 0 {
                    let mn = match op {
                        BinOp::Shl => "shl",
                        _ if signed_right => "sshr",
                        _ => "ushr",
                    };
                    self.line(&format!("    {mn} v0.{a}, v0.{a}, #{n}"));
                }
                return v;
            }
            // A variable count is taken modulo the lane width, like the scalar shifts; NEON
            // shifts right by a negative left count.
            self.neon_expr(l);
            self.push_q0();
            self.expr(r);
            self.line(&format!("    and x0, x0, #{}", bits - 1));
            if *op != BinOp::Shl {
                self.line("    neg x0, x0");
            }
            self.line(&format!("    dup v1.{a}, {}", gpr(v.lane, 0)));
            self.pop_q(0);
            let mn = if signed_right { "sshl" } else { "ushl" };
            self.line(&format!("    {mn} v0.{a}, v0.{a}, v1.{a}"));
            return v;
        }
        let v = self.neon_operands(l, r);
        let a = arr(v.lane);
        let line = match op {
            BinOp::Add => format!("add v0.{a}, v0.{a}, v1.{a}"),
            BinOp::Sub => format!("sub v0.{a}, v0.{a}, v1.{a}"),
            BinOp::Mul => format!("mul v0.{a}, v0.{a}, v1.{a}"),
            BinOp::BitAnd => "and v0.16b, v0.16b, v1.16b".to_string(),
            BinOp::BitOr => "orr v0.16b, v0.16b, v1.16b".to_string(),
            BinOp::BitXor => "eor v0.16b, v0.16b, v1.16b".to_string(),
            other => panic!("aarch64 codegen: `{other:?}` on vectors (refused by the checker)"),
        };
        self.line(&format!("    {line}"));
        v
    }

    /// `q{n}` <- a constant in `.rodata`.
    fn neon_const(&mut self, n: u32, bytes: Vec<u8>) {
        let label = match self.vconsts.iter().find(|(_, b)| *b == bytes) {
            Some((l, _)) => l.clone(),
            None => {
                let l = format!(".Lvconst{}", self.vconsts.len());
                self.vconsts.push((l.clone(), bytes));
                l
            }
        };
        self.line(&format!("    adrp x9, {label}"));
        self.line(&format!("    ldr q{n}, [x9, #:lo12:{label}]"));
    }

    /// x0 <- the address of element `index` of the view `view`.
    fn neon_element_address(&mut self, view: &Expr, index: &Expr) {
        let Expr::Var(name) = view else { unreachable!("checked: a view") };
        let bytes = self.view_elem.get(name).map_or(8, |t| t.bits() / 8);
        self.expr(view);
        self.line("    str x0, [sp, #-16]!");
        self.expr(index);
        match bytes {
            1 => {}
            2 => self.line("    lsl x0, x0, #1"),
            4 => self.line("    lsl x0, x0, #2"),
            _ => self.line("    lsl x0, x0, #3"),
        }
        self.line("    ldr x1, [sp], #16");
        self.line("    add x0, x1, x0");
    }

    fn neon_builtin(&mut self, b: Builtin, args: &[Arg]) -> VTy {
        let arg = |i: usize| &args[i].value;
        match b {
            Builtin::Construct(v) => {
                let consts: Option<Vec<i64>> = args.iter().map(|a| const_arg(&a.value)).collect();
                if let Some(vals) = consts {
                    self.neon_const(0, lane_bytes(v, &vals));
                    return v;
                }
                // Each lane is computed first (it may use q0 itself), then inserted.
                for a in args {
                    self.expr(&a.value);
                    self.line("    str x0, [sp, #-16]!");
                }
                for i in (0..args.len()).rev() {
                    self.line("    ldr x0, [sp], #16");
                    self.line(&format!("    mov v0.{}[{i}], {}", elt(v.lane), gpr(v.lane, 0)));
                }
                v
            }
            Builtin::Splat(v) => {
                if let Some(x) = const_arg(arg(0)) {
                    self.neon_const(0, lane_bytes(v, &vec![x; v.lanes as usize]));
                    return v;
                }
                self.expr(arg(0));
                self.line(&format!("    dup v0.{}, {}", arr(v.lane), gpr(v.lane, 0)));
                v
            }
            Builtin::Load(v) => {
                self.neon_element_address(arg(0), arg(1));
                self.line("    ldr q0, [x0]");
                v
            }
            Builtin::Store(_) | Builtin::CpuHasAvx2 => unreachable!("scalar builtins: `neon_call`"),
            Builtin::Op(op) => self.neon_op(op, args),
        }
    }

    fn neon_op(&mut self, op: &str, args: &[Arg]) -> VTy {
        let arg = |i: usize| &args[i].value;
        let lit = |i: usize| const_arg(&args[i].value).expect("checked: a literal");
        match op {
            "vwith_lane" => {
                let v = self.neon_expr(arg(0));
                self.push_q0();
                self.expr(arg(2));
                self.pop_q(0);
                self.line(&format!("    mov v0.{}[{}], {}", elt(v.lane), lit(1), gpr(v.lane, 0)));
                v
            }
            "vrotl" | "vrotr" => {
                let v = self.neon_expr(arg(0));
                let bits = v.lane.bits() as i64;
                let mut n = lit(1).rem_euclid(bits);
                if op == "vrotr" {
                    n = (bits - n) % bits;
                }
                let a = arr(v.lane);
                match (bits, n) {
                    (_, 0) => {}
                    // Half-lane rotations are element reversals: one instruction.
                    (16, 8) => self.line("    rev16 v0.16b, v0.16b"),
                    (32, 16) => self.line("    rev32 v0.8h, v0.8h"),
                    (64, 32) => self.line("    rev64 v0.4s, v0.4s"),
                    _ => {
                        // Left part by a shift, right part shifted in by SRI: two instructions.
                        self.line(&format!("    shl v1.{a}, v0.{a}, #{n}"));
                        self.line(&format!("    sri v1.{a}, v0.{a}, #{}", bits - n));
                        self.line("    mov v0.16b, v1.16b");
                    }
                }
                v
            }
            "vshuffle" => {
                let v = self.neon_expr(arg(0));
                let Expr::List(items) = arg(1) else { unreachable!("checked: a list") };
                let lb = (v.lane.bits() / 8) as i64;
                let mut idx = Vec::with_capacity(16);
                for x in items {
                    let x = const_arg(x).expect("checked");
                    for j in 0..lb {
                        idx.push((x * lb + j) as u8);
                    }
                }
                self.neon_const(1, idx);
                self.line("    tbl v0.16b, {v0.16b}, v1.16b");
                v
            }
            "vunpacklo" | "vunpackhi" => {
                let v = self.neon_operands(arg(0), arg(1));
                let mn = if op == "vunpacklo" { "zip1" } else { "zip2" };
                self.line(&format!("    {mn} v0.{a}, v0.{a}, v1.{a}", a = arr(v.lane)));
                v
            }
            "valignr" => {
                let v = self.neon_operands(arg(0), arg(1));
                let bytes = lit(2) * (v.lane.bits() / 8) as i64;
                // (a:b) >> bytes, b the low half: EXT takes its first source as the low half.
                if bytes < 16 {
                    self.line(&format!("    ext v0.16b, v1.16b, v0.16b, #{bytes}"));
                }
                v
            }
            "vandnot" => {
                let v = self.neon_operands(arg(0), arg(1));
                self.line("    bic v0.16b, v1.16b, v0.16b");
                v
            }
            "vmulhi" => {
                let v = self.neon_operands(arg(0), arg(1));
                let p = if v.lane.signed() { "s" } else { "u" };
                self.line(&format!("    {p}mull v2.4s, v0.4h, v1.4h"));
                self.line(&format!("    {p}mull2 v3.4s, v0.8h, v1.8h"));
                self.line("    uzp2 v0.8h, v2.8h, v3.8h");
                v
            }
            "vmul_even" => {
                let v = self.neon_operands(arg(0), arg(1));
                // The even lanes are the low halves of the 64-bit lanes: XTN gathers them.
                self.line("    xtn v2.2s, v0.2d");
                self.line("    xtn v3.2s, v1.2d");
                self.line("    umull v0.2d, v2.2s, v3.2s");
                VTy { lane: Lane::U64, lanes: v.lanes / 2 }
            }
            "vcmpeq" | "vcmpgt" => {
                let v = self.neon_operands(arg(0), arg(1));
                let mn = match op {
                    "vcmpeq" => "cmeq",
                    _ if v.lane.signed() => "cmgt",
                    _ => "cmhi",
                };
                self.line(&format!("    {mn} v0.{a}, v0.{a}, v1.{a}", a = arr(v.lane)));
                v
            }
            "vselect" => {
                self.neon_expr(arg(0));
                self.push_q0();
                let v = self.neon_expr(arg(1));
                self.push_q0();
                self.neon_expr(arg(2));
                self.line("    mov v2.16b, v0.16b");
                self.pop_q(1);
                self.pop_q(0);
                self.line("    bsl v0.16b, v1.16b, v2.16b");
                v
            }
            other => panic!("aarch64 codegen: `{other}` is x86-only or does not return a vector"),
        }
    }

    /// A vector builtin with a scalar result (`vlane`, a store, `cpu_has_avx2`), or a call to a
    /// user function with vectors in its signature, emitted with its result in `x0`/`q0`. False
    /// when `name` is none of them.
    pub(super) fn neon_call(&mut self, name: &str, args: &[Arg]) -> bool {
        if self.vsigs.get(name).is_some_and(NeonSig::has_vectors) {
            self.call_user(name, args);
            return true;
        }
        let arg = |i: usize| &args[i].value;
        match builtin(name) {
            Some(Builtin::CpuHasAvx2) => {
                self.line("    mov x0, #0");
                true
            }
            Some(Builtin::Store(_)) => {
                self.neon_element_address(arg(0), arg(1));
                self.line("    str x0, [sp, #-16]!");
                self.neon_expr(arg(2));
                self.line("    ldr x1, [sp], #16");
                self.line("    str q0, [x1]");
                self.line("    mov x0, #0");
                true
            }
            Some(Builtin::Op("vlane")) => {
                let v = self.neon_expr(arg(0));
                let k = const_arg(arg(1)).expect("checked: a literal");
                let line = match v.lane {
                    Lane::I16 => format!("smov x0, v0.h[{k}]"),
                    Lane::U64 => format!("umov x0, v0.d[{k}]"),
                    l => format!("umov w0, v0.{}[{k}]", elt(l)),
                };
                self.line(&format!("    {line}"));
                true
            }
            _ => false,
        }
    }

    /// The vector constants, 16-byte aligned (an `ldr q` with a `:lo12:` offset needs it).
    pub(super) fn emit_neon_rodata(&mut self) {
        if self.vconsts.is_empty() {
            return;
        }
        let consts = std::mem::take(&mut self.vconsts);
        self.line(".section .rodata");
        for (label, bytes) in &consts {
            self.line(".p2align 4");
            self.line(&format!("{label}:"));
            let b: Vec<String> = bytes.iter().map(|x| x.to_string()).collect();
            self.line(&format!("    .byte {}", b.join(", ")));
        }
    }
}

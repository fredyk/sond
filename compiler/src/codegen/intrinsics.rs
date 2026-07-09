// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! x86-64 lowering of the arithmetic intrinsics (`crate::intrinsics`): each is its one
//! instruction, plus the moves that put its operands where the instruction wants them.

use super::{Codegen, Ty};
use crate::ast::{Arg, Expr};
use crate::intrinsics::{ResultKind, lookup};

impl Codegen {
    /// The value kind of a call to intrinsic `name`, or `None` when `name` is not one.
    pub(crate) fn intrinsic_kind(&self, name: &str, args: &[Arg]) -> Option<Ty> {
        let i = lookup(name)?;
        Some(match i.result {
            ResultKind::I64 => Ty::I64,
            ResultKind::U64 => Ty::U64,
            ResultKind::FirstArg => match args.first() {
                Some(a) if self.ty_of(&a.value).is_unsigned() => Ty::U64,
                _ => Ty::I64,
            },
        })
    }

    /// Emits intrinsic `name`, leaving its result in `%rax`. The checker has already matched the
    /// arity against the table.
    pub(crate) fn intrinsic(&mut self, name: &str, args: &[Arg]) {
        let arg = |i: usize| &args[i].value;
        match name {
            "mulhi_u64" | "mulhi_i64" => {
                let src = self.operands_rax_src(arg(0), arg(1));
                let src = self.not_immediate(src);
                // One-operand multiply: %rdx:%rax = %rax * src, the high half lands in %rdx.
                let insn = if name == "mulhi_u64" { "mulq" } else { "imulq" };
                self.line(&format!("    {insn} {src}"));
                self.line("    movq %rdx, %rax");
            }
            "__money_add" | "__money_sub" | "__money_mul" => {
                let src = self.operands_rax_src(arg(0), arg(1));
                let insn = match name {
                    "__money_add" => "addq",
                    "__money_sub" => "subq",
                    _ => "imulq",
                };
                self.line(&format!("    {insn} {src}, %rax"));
                self.money_overflow_trap();
            }
            "__money_neg" => {
                self.expr(arg(0));
                self.line("    negq %rax");
                self.money_overflow_trap();
            }
            "mullo_u64" | "mullo_i64" => {
                let src = self.operands_rax_src(arg(0), arg(1));
                self.line(&format!("    imulq {src}, %rax"));
            }
            "rotl64" | "rotr64" | "rotl32" | "rotr32" => {
                let wide = name.ends_with("64");
                let insn = match (name.starts_with("rotl"), wide) {
                    (true, true) => "rolq",
                    (false, true) => "rorq",
                    (true, false) => "roll",
                    (false, false) => "rorl",
                };
                let reg = if wide { "%rax" } else { "%eax" };
                let mask = if wide { 63 } else { 31 };
                if let Expr::Int(n) = arg(1) {
                    self.expr(arg(0));
                    if !wide && n & mask == 0 {
                        // A 32-bit rotate by a nonzero count writes %eax, which zero-extends; by
                        // zero it writes nothing, and the result must still be zero-extended.
                        self.line("    movl %eax, %eax");
                    }
                    self.line(&format!("    {insn} ${}, {reg}", n & mask));
                } else {
                    let src = self.operands_rax_src(arg(0), arg(1));
                    self.to_rcx(&src);
                    if !wide {
                        self.line("    movl %eax, %eax");
                    }
                    self.line(&format!("    {insn} %cl, {reg}"));
                }
            }
            "bswap64" => {
                self.expr(arg(0));
                self.line("    bswapq %rax");
            }
            "bswap32" => {
                self.expr(arg(0));
                self.line("    bswapl %eax"); // a 32-bit write zero-extends into %rax
            }
            "bswap16" => {
                self.expr(arg(0));
                self.line("    rolw $8, %ax");
                self.line("    movzwq %ax, %rax");
            }
            // `bsr`/`bsf` plus a branch-free fix-up for a zero input (ZF set, destination
            // undefined): not `lzcnt`/`tzcnt`, which a CPU without ABM/BMI1 decodes as
            // `bsr`/`bsf` and so returns a different number without any fault.
            "clz64" => {
                self.expr(arg(0));
                self.line("    movl $127, %ecx"); // zero: 127 ^ 63 = 64
                self.line("    bsrq %rax, %rax"); // index of the top set bit
                self.line("    cmovzq %rcx, %rax");
                self.line("    xorq $63, %rax"); // 63 - index
            }
            "ctz64" => {
                self.expr(arg(0));
                self.line("    movl $64, %ecx");
                self.line("    bsfq %rax, %rax");
                self.line("    cmovzq %rcx, %rax");
            }
            "popcount64" => {
                self.expr(arg(0));
                self.line("    popcntq %rax, %rax");
            }
            "addc_u64" | "subb_u64" => {
                // c into a temporary, then a -> %rax and b as an operand.
                self.expr(arg(2));
                let carry = self.hold_rax();
                let src = self.operands_rax_src(arg(0), arg(1));
                let c = match carry.0 {
                    Some(t) => t,
                    None => {
                        // Outside a function: b is in %rcx, the carry goes to %rdx.
                        self.release(carry, "%rdx");
                        "%rdx".to_string()
                    }
                };
                // `neg` sets CF exactly when its operand is nonzero: the carry (borrow) in.
                // Only moves sit between it and the `adc`, and a move leaves the flags alone.
                self.line(&format!("    negq {c}"));
                let insn = if name == "addc_u64" { "adcq" } else { "sbbq" };
                self.line(&format!("    {insn} {src}, %rax"));
                self.line("    setc %al");
                self.line("    movzbq %al, %rax");
            }
            other => unreachable!("`{other}` is not an intrinsic"),
        }
    }

    /// After a signed add, sub, multiply or negate: an amount that does not fit stops the program
    /// (`ud2`, SIGILL) instead of wrapping. OF is set by all four exactly on signed overflow.
    fn money_overflow_trap(&mut self) {
        let ok = self.fresh_label("money_ok");
        self.line(&format!("    jno {ok}"));
        self.line("    ud2");
        self.line(&format!("{ok}:"));
    }
}

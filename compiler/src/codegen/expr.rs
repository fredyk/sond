// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Codegen for expression and statement-body lowering: the expression evaluator,
//! binary/logical operators and `if/else`.

use super::{Codegen, Ty, combine_kind, kind_of_type};
use crate::ast::{BinOp, Block, Expr, UnOp};

/// A value set aside by `Codegen::hold_rax`: a virtual temporary, or (outside a function) the
/// top of the stack.
#[must_use]
pub(crate) struct Held(pub(crate) Option<String>);

impl Codegen {
    /// The value kind of an expression (a width+signedness, or `F64`). Drives the
    /// integer-vs-SSE path, the signedness of shift/divide/compare, and the width to
    /// canonicalize to. Arithmetic combines via `combine_kind` (float wins; else the
    /// wider width; else unsigned over signed).
    pub(crate) fn ty_of(&self, e: &Expr) -> Ty {
        match e {
            Expr::Decimal(_) => Ty::F64,
            Expr::Var(n) => self
                .var_types
                .get(n)
                .or_else(|| self.global_scalar_types.get(n))
                .copied()
                .unwrap_or(Ty::I64),
            // Arithmetic carries the kind; comparisons/bitwise/logic are i64 (bool) and
            // fall through to the default below.
            Expr::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, l, r) => {
                combine_kind(self.ty_of(l), self.ty_of(r))
            }
            Expr::Call(callee, args) => {
                if let Expr::Var(name) = callee.as_ref() {
                    // Float-returning builtins: a value read from memory as a double or a
                    // single, delivered in %xmm0 (the SSE path). They are not user functions,
                    // so they are not in `fn_ret_types`.
                    if name == "peekf64" || name == "peekf32" {
                        return Ty::F64;
                    }
                    if let Some(k) = self.vector_scalar_kind(name, args) {
                        return k;
                    }
                    self.fn_ret_types
                        .get(name)
                        .copied()
                        .or_else(|| self.intrinsic_kind(name, args))
                        .unwrap_or(Ty::I64)
                } else {
                    Ty::I64
                }
            }
            // Indexing a view yields its ELEMENT type; indexing anything else is a 64-bit word.
            Expr::Index(base, _) => match base.as_ref() {
                Expr::Var(n) => self.view_elem.get(n).copied().unwrap_or(Ty::I64),
                _ => Ty::I64,
            },
            Expr::Unary(UnOp::Neg, inner) => self.ty_of(inner),
            Expr::Cast(_, ty) => kind_of_type(ty),
            Expr::If { then_branch, .. } => {
                then_branch.tail.as_ref().map_or(Ty::I64, |t| self.ty_of(t))
            }
            _ => Ty::I64,
        }
    }

    pub(crate) fn expr(&mut self, expr: &Expr) {
        let key = expr as *const Expr as usize;
        if self.fused_sum == Some(key) {
            self.fused_sum = None;
            self.sum_and_carry(expr);
            return;
        }
        if let Some((k, t)) = &self.fused_carry
            && *k == key
            && !t.is_empty()
        {
            let t = t.clone();
            self.fused_carry = None;
            self.line(&format!("    movq {t}, %rax"));
            return;
        }
        // A vector value goes to %xmm0 / %ymm0 (a block's value, a returned value).
        if self.vty_of(expr).is_some() {
            self.vector_to_xmm0(expr);
            return;
        }
        // Float-typed expressions use the SSE path and leave their result in %xmm0.
        if self.ty_of(expr).is_float() {
            self.fexpr(expr);
            return;
        }
        match expr {
            Expr::Int(n) => self.line(&format!("    movq ${n}, %rax")),
            Expr::Bool(b) => self.line(&format!("    movq ${}, %rax", *b as i64)),
            Expr::Var(name) => {
                if let Some(&off) = self.locals.get(name) {
                    self.line(&format!("    movq {off}(%rbp), %rax"));
                } else if self.global_arrays.contains(name) {
                    // An array global resolves to its base ADDRESS (so `K[i]` indexes).
                    self.line(&format!("    leaq {name}(%rip), %rax"));
                } else if self.global_names.contains(name) {
                    self.line(&format!("    movq {name}(%rip), %rax"));
                } else {
                    panic!("codegen: unknown variable `{name}`");
                }
            }
            Expr::Str(s) => {
                let label = self.intern_string(s);
                self.line(&format!("    leaq {label}(%rip), %rax"));
            }
            Expr::Binary(op, l, r) => self.binary(op, l, r),
            Expr::Call(callee, args) => self.call(callee, args),
            // `base[index]`: an 8-byte word by default, or the view's element width when the
            // base is a typed view. The element width is the whole point of a view: two adjacent
            // u32 slots must be independent, which an 8-byte load would not give.
            Expr::Index(base, index) => {
                let elem = match base.as_ref() {
                    Expr::Var(n) => self.view_elem.get(n).copied(),
                    _ => None,
                };
                let mem = self.element_address(base, index, elem.map(|e| e.bits()));
                match elem {
                    // Load exactly the element's bytes, extending by its signedness: an unsigned
                    // element must arrive zero-extended or every later shift and comparison is
                    // wrong for values with the top bit set (an opaque pixel is one).
                    Some(e) => match (e.bits(), e.is_unsigned()) {
                        (8, true) => self.line(&format!("    movzbq {mem}, %rax")),
                        (8, false) => self.line(&format!("    movsbq {mem}, %rax")),
                        (16, true) => self.line(&format!("    movzwq {mem}, %rax")),
                        (16, false) => self.line(&format!("    movswq {mem}, %rax")),
                        (32, true) => self.line(&format!("    movl {mem}, %eax")), // zero-extends to rax
                        (32, false) => self.line(&format!("    movslq {mem}, %rax")),
                        _ => self.line(&format!("    movq {mem}, %rax")),
                    },
                    None => self.line(&format!("    movq {mem}, %rax")),
                }
            }
            Expr::Unary(op, e) => {
                self.expr(e);
                match op {
                    UnOp::Neg => self.line("    negq %rax"),
                    UnOp::BitNot => self.line("    notq %rax"),
                    UnOp::Deref => panic!("a dereference reached code generation: the pointer pass must lower `*p` first"),
                    UnOp::Not => {
                        // logical not of a 0/1 bool
                        self.line("    cmpq $0, %rax");
                        self.line("    sete %al");
                        self.line("    movzbq %al, %rax");
                    }
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => self.if_else(cond, then_branch, else_branch.as_deref()),
            // `expr as IntType`: a float source is truncated toward zero (cvttsd2si),
            // then the integer result is canonicalized to the target width/sign.
            Expr::Cast(inner, ty) => {
                let target = kind_of_type(ty);
                if self.ty_of(inner).is_float() {
                    self.fexpr(inner); // value in %xmm0
                    self.line("    cvttsd2si %xmm0, %rax");
                } else {
                    self.expr(inner); // value in %rax
                }
                self.canon(target);
            }
            // `s.utf8`: the literal's own bytes, at their address in `.rodata`.
            Expr::Field(inner, field)
                if field == "utf8" && matches!(inner.as_ref(), Expr::Str(_)) =>
            {
                self.expr(inner)
            }
            // `.utf8` on a variable: for string locals with a rodata label, load that label;
            // for string parameters, the variable's stack slot already holds the bytes pointer
            // (string params carry the interned UTF-8 address), so fall through.
            Expr::Field(base, field)
                if field == "utf8" && matches!(base.as_ref(), Expr::Var(_)) =>
            {
                match base.as_ref() {
                    Expr::Var(var_name) if self.string_rodata_cur.contains_key(var_name) => {
                        let label = self.string_rodata_cur[var_name].clone();
                        self.line(&format!("    leaq {label}(%rip), %rax"));
                    }
                    // A string that was given a literal, but whose literal HERE depends on the
                    // path taken (a branch, an earlier iteration): its slot holds code points,
                    // not bytes, and no single literal is right. The same refusal as passing it.
                    Expr::Var(var_name)
                        if self.string_vars.contains(var_name)
                            && self.string_assignments.contains_key(var_name) =>
                    {
                        panic!("{}", self.string_unknown_error(var_name));
                    }
                    _ => {
                        // Untracked string param or other source: load from the stack slot.
                        // This is already the bytes pointer.
                        self.expr(base);
                    }
                }
            }
            // `s.len` on a view whose length is written down (a `string`, or `u32[16]`) is that
            // constant: the compiler counted it, so nothing has to be walked to find out.
            Expr::Field(base, field)
                if field == "len"
                    && matches!(base.as_ref(), Expr::Var(n) if self.view_len.contains_key(n)) =>
            {
                let Expr::Var(name) = base.as_ref() else {
                    unreachable!("guarded above")
                };
                let n = self.view_len[name];
                self.line(&format!("    movq ${n}, %rax"));
            }
            other => super::unsupported(super::X64, format!("the expression `{}`", crate::ptrcheck::expr_as_written(other))),
        }
    }

    /// Float (SSE) codegen: emits an `f64` expression leaving its result in `%xmm0`.
    /// The counterpart to `expr` for the SSE class (System V AMD64).
    pub(crate) fn fexpr(&mut self, e: &Expr) {
        match e {
            Expr::Decimal(s) => {
                let bits = s.parse::<f64>().unwrap_or(0.0).to_bits();
                let label = self.intern_float(bits);
                self.line(&format!("    movsd {label}(%rip), %xmm0"));
            }
            Expr::Var(name) => {
                if let Some(&off) = self.locals.get(name) {
                    self.line(&format!("    movsd {off}(%rbp), %xmm0"));
                } else if self.global_names.contains(name) {
                    self.line(&format!("    movsd {name}(%rip), %xmm0"));
                } else {
                    panic!("codegen: unknown float variable `{name}`");
                }
            }
            Expr::Binary(op, l, r) => {
                self.fexpr_operand(l); // left -> %xmm0
                self.line("    subq $16, %rsp");
                self.line("    movsd %xmm0, (%rsp)"); // save left
                self.fexpr_operand(r); // right -> %xmm0
                self.line("    movsd %xmm0, %xmm1"); // right -> %xmm1
                self.line("    movsd (%rsp), %xmm0"); // restore left -> %xmm0
                self.line("    addq $16, %rsp");
                match op {
                    BinOp::Add => self.line("    addsd %xmm1, %xmm0"),
                    BinOp::Sub => self.line("    subsd %xmm1, %xmm0"),
                    BinOp::Mul => self.line("    mulsd %xmm1, %xmm0"),
                    BinOp::Div => self.line("    divsd %xmm1, %xmm0"),
                    other => super::unsupported(super::X64, format!("the operator {other:?} on a float")),
                }
            }
            Expr::Call(callee, args) => {
                // A float-returning call: the SSE result is already in %xmm0.
                self.call(callee, args);
            }
            Expr::Unary(UnOp::Neg, inner) => {
                self.fexpr_operand(inner);
                self.line("    movsd %xmm0, %xmm1");
                self.line("    xorpd %xmm0, %xmm0");
                self.line("    subsd %xmm1, %xmm0"); // 0.0 - x
            }
            // `expr as f64`: promote an integer source with cvtsi2sd; a float source
            // is already an f64. (fexpr_operand does exactly this promotion.)
            Expr::Cast(inner, _) => self.fexpr_operand(inner),
            // A float-valued `if`: the condition is integer/bool, each arm's block
            // leaves its float tail in %xmm0 (block() dispatches a float tail to fexpr).
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let else_l = self.fresh_label("felse");
                let end_l = self.fresh_label("fend");
                self.expr(cond); // condition -> %rax (bool)
                self.line("    cmpq $0, %rax");
                self.line(&format!("    je {else_l}"));
                let decided = self.branch_decided(cond);
                // then -> %xmm0
                if decided == Some(false) { self.unreachable_block(then_branch) } else { self.block(then_branch) }
                self.line(&format!("    jmp {end_l}"));
                self.line(&format!("{else_l}:"));
                match else_branch {
                    Some(eb) if decided == Some(true) => self.unreachable_block(eb),
                    Some(eb) => self.block(eb),
                    None => self.line("    xorpd %xmm0, %xmm0"), // no else -> 0.0
                }
                self.line(&format!("{end_l}:"));
            }
            other => super::unsupported(super::X64, format!("the float expression `{}`", crate::ptrcheck::expr_as_written(other))),
        }
    }

    /// Evaluates an operand to a float in `%xmm0`, promoting an integer operand with
    /// `cvtsi2sd` (so `2.0 * n` works with `n: i64`).
    pub(crate) fn fexpr_operand(&mut self, e: &Expr) {
        if self.ty_of(e).is_float() {
            self.fexpr(e);
        } else {
            self.expr(e); // integer -> %rax
            self.line("    cvtsi2sdq %rax, %xmm0");
        }
    }

    /// Compares two `f64` operands with `ucomisd`, leaving a 0/1 bool in `%rax`.
    /// Uses the unsigned condition codes ucomisd sets (CF/ZF). (NaN is unordered,
    /// `<`/`>` on a NaN read as this simple mapping; full NaN semantics come with the
    /// type checker.)
    fn fcompare(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        self.fexpr_operand(l); // left -> %xmm0
        self.line("    subq $16, %rsp");
        self.line("    movsd %xmm0, (%rsp)");
        self.fexpr_operand(r); // right -> %xmm0
        self.line("    movsd %xmm0, %xmm1"); // right -> %xmm1
        self.line("    movsd (%rsp), %xmm0"); // restore left -> %xmm0
        self.line("    addq $16, %rsp");
        self.line("    ucomisd %xmm1, %xmm0"); // flags: %xmm0 (left) vs %xmm1 (right)
        let setcc = match op {
            BinOp::Lt => "setb",
            BinOp::Gt => "seta",
            BinOp::Le => "setbe",
            BinOp::Ge => "setae",
            BinOp::Eq => "sete",
            BinOp::Ne => "setne",
            _ => unreachable!("fcompare only handles comparisons"),
        };
        self.line(&format!("    {setcc} %al"));
        self.line("    movzbq %al, %rax");
    }

    /// Canonicalizes a narrow integer in `%rax` to its 64-bit form: sign-extend
    /// (signed) or zero-extend (unsigned) from the type's width, so `u32`/`i32` values
    /// wrap at 32 bits and are always held sign/zero-extended. A no-op for 64-bit.
    pub(crate) fn canon(&mut self, ty: Ty) {
        match (ty.bits(), ty.is_unsigned()) {
            (8, true) => self.line("    movzbq %al, %rax"),
            (8, false) => self.line("    movsbq %al, %rax"),
            (16, true) => self.line("    movzwq %ax, %rax"),
            (16, false) => self.line("    movswq %ax, %rax"),
            (32, true) => self.line("    movl %eax, %eax"), // zero-extend low 32 -> 64
            (32, false) => self.line("    movslq %eax, %rax"), // sign-extend low 32 -> 64
            _ => {}                                         // 64-bit: already canonical
        }
    }

    /// Interns an `f64` literal by its bit pattern, returning its `.rodata` label.
    pub(crate) fn intern_float(&mut self, bits: u64) -> String {
        if let Some((label, _)) = self.float_consts.iter().find(|(_, b)| *b == bits) {
            return label.clone();
        }
        let label = format!(".Lflt{}", self.label_base + self.float_consts.len());
        self.float_consts.push((label.clone(), bits));
        label
    }

    /// Interns a string literal, returning its `.rodata` label. Equal contents share one label,
    /// which is what "intern" means and what callers assume: `S.utf8` used twice has to be the
    /// same address, or an equality against it is false while looking true.
    ///
    /// Merging is safe precisely because these live in `.rodata`: a program that writes through
    /// the pointer already faults today, so aliasing two literals cannot turn a working mutation
    /// into a silently shared one. On UEFI the same table becomes UTF-16 data, equally constant.
    pub(crate) fn intern_string(&mut self, s: &str) -> String {
        if let Some((label, _)) = self.strings.iter().find(|(_, t)| t == s) {
            return label.clone();
        }
        let label = format!(".Lstr{}", self.label_base + self.strings.len());
        self.strings.push((label.clone(), s.to_string()));
        label
    }

    pub(crate) fn binary(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        if self.binary_in_place(op, l, r) {
            return;
        }
        // Logical `&&`/`||` short-circuit: the right side is not evaluated when the
        // left already decides the result.
        if matches!(op, BinOp::And | BinOp::Or) {
            self.logical(op, l, r);
            return;
        }
        // A comparison of `f64` operands compares in SSE (ucomisd), the result is
        // still an integer 0/1 bool, so this path stays in the integer world.
        if matches!(
            op,
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne
        ) && (self.ty_of(l).is_float() || self.ty_of(r).is_float())
        {
            self.fcompare(op, l, r);
            return;
        }
        let src = self.operands_rax_src(l, r);
        // Signedness selects the right divide/shift/compare instruction, a `u64`
        // operand makes the operation unsigned. This is what retires the `>>`/`>>>`
        // footgun (the shift follows the type) and fixes unsigned divide/compare.
        let usig = self.ty_of(l).is_unsigned() || self.ty_of(r).is_unsigned();
        let ushift = self.ty_of(l).is_unsigned();
        let res = combine_kind(self.ty_of(l), self.ty_of(r));
        // The LEFT operand's own type: a shift follows it, not the combined result type.
        let lty = self.ty_of(l);
        match op {
            BinOp::Add => self.line(&format!("    addq {src}, %rax")),
            BinOp::Sub => self.line(&format!("    subq {src}, %rax")),
            BinOp::Mul => self.line(&format!("    imulq {src}, %rax")),
            // Division/remainder. Signed: sign-extend (cqto) + idivq. Unsigned:
            // zero-extend (xor %rdx) + divq, correct for a u64 that would be
            // "negative" as i64. The divisor is a register or memory operand, never an
            // immediate.
            BinOp::Div | BinOp::Mod => {
                let d = self.not_immediate(src);
                if usig {
                    self.line("    xorq %rdx, %rdx");
                    self.line(&format!("    divq {d}"));
                } else {
                    self.line("    cqto");
                    self.line(&format!("    idivq {d}"));
                }
                if matches!(op, BinOp::Mod) {
                    self.line("    movq %rdx, %rax");
                }
            }
            BinOp::BitAnd => self.line(&format!("    andq {src}, %rax")),
            BinOp::BitOr => self.line(&format!("    orq {src}, %rax")),
            BinOp::BitXor => self.line(&format!("    xorq {src}, %rax")),
            // Shift count is in %cl. `>>` follows the LEFT operand's type: arithmetic
            // (`sar`) for a signed i64, logical (`shr`) for an unsigned u64, so it is
            // correct by construction. `>>>` stays an explicit logical shift.
            BinOp::Shl | BinOp::Shr | BinOp::LShr => {
                self.to_rcx(&src);
                match op {
                    BinOp::Shl => self.line("    shlq %cl, %rax"),
                    BinOp::Shr if ushift => self.line("    shrq %cl, %rax"),
                    BinOp::Shr => self.line("    sarq %cl, %rax"),
                    // `>>>` shifts the VALUE and brings in zeros, so for a narrow type it must
                    // shift the narrow value: a signed i8/i16/i32 is held sign-extended in the
                    // 64-bit register, and shifting all 64 bits drags those sign bits down into
                    // the result. Zero the bits above the type's width first. An unsigned narrow
                    // operand is already zero-extended, so this is a no-op for it, and a 64-bit
                    // operand has nothing above its width to clear.
                    _ => {
                        if lty.bits() < 64 && !lty.is_unsigned() {
                            match lty.bits() {
                                8 => self.line("    movzbq %al, %rax"),
                                16 => self.line("    movzwq %ax, %rax"),
                                _ => self.line("    movl %eax, %eax"),
                            }
                        }
                        self.line("    shrq %cl, %rax")
                    }
                }
            }
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne => {
                // <,>,<=,>= use different condition codes when unsigned; ==,!= do not.
                let setcc = match (op, usig) {
                    (BinOp::Lt, false) => "setl",
                    (BinOp::Lt, true) => "setb",
                    (BinOp::Gt, false) => "setg",
                    (BinOp::Gt, true) => "seta",
                    (BinOp::Le, false) => "setle",
                    (BinOp::Le, true) => "setbe",
                    (BinOp::Ge, false) => "setge",
                    (BinOp::Ge, true) => "setae",
                    (BinOp::Eq, _) => "sete",
                    (BinOp::Ne, _) => "setne",
                    _ => unreachable!(),
                };
                self.line(&format!("    cmpq {src}, %rax"));
                self.line(&format!("    {setcc} %al"));
                self.line("    movzbq %al, %rax");
            }
            other => super::unsupported(super::X64, format!("the operator {other:?}")),
        }
        // A narrow integer result (i32/u32) wraps at its width, re-canonicalize. Skip
        // comparisons (their result is an i64 bool, already canonical).
        if res.bits() < 64
            && !matches!(
                op,
                BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne
            )
            && !self.bitwise_keeps_canonical(op, l, r, res)
        {
            self.canon(res);
        }
    }

    /// Evaluates `base` into `%rax` and returns the memory operand of element `index` of
    /// `bits`-wide elements (8-byte words when `None`): a displacement for a constant index
    /// (`24(%rax)`), a scaled index otherwise (`(%rax,%rcx,8)`, the index in `%rcx`).
    pub(crate) fn element_address(&mut self, base: &Expr, index: &Expr, bits: Option<u32>) -> String {
        let scale = Self::scale_of(bits);
        if let Some(disp) = Self::constant_displacement(index, scale) {
            self.expr(base);
            return format!("{disp}(%rax)");
        }
        match self.leaf_operand(index) {
            Some(src) => {
                self.expr(base);
                self.line(&format!("    movq {src}, %rcx"));
            }
            None => {
                self.expr(base);
                let held = self.hold_rax();
                self.expr(index);
                self.line("    movq %rax, %rcx");
                self.release(held, "%rax");
            }
        }
        format!("(%rax,%rcx,{scale})")
    }

    /// Stores `value` into element `index` of `base` (`bits`-wide elements, 8-byte words when
    /// `None`). The base and index are evaluated before the value, as written.
    pub(crate) fn store_element(&mut self, base: &Expr, index: &Expr, value: &Expr, bits: Option<u32>) {
        let scale = Self::scale_of(bits);
        self.expr(base);
        let held_base = self.hold_rax();
        let mem = if let Some(disp) = Self::constant_displacement(index, scale) {
            self.expr(value);
            self.release(held_base, "%rcx");
            format!("{disp}(%rcx)")
        } else {
            // A leaf index is read after the value only when the value cannot assign it (only a
            // block inside an `if`/`match` can assign a local).
            let leaf = self.leaf_operand(index).filter(|_| !may_assign_locals(value));
            match leaf {
                Some(src) => {
                    self.expr(value);
                    self.release(held_base, "%rcx");
                    self.line(&format!("    movq {src}, %rdx"));
                }
                None => {
                    self.expr(index);
                    let held_index = self.hold_rax();
                    self.expr(value);
                    self.release(held_index, "%rdx");
                    self.release(held_base, "%rcx");
                }
            }
            format!("(%rcx,%rdx,{scale})")
        };
        self.store_rax(bits, &mem);
    }

    /// Stores the low `bits` of `%rax` (all 64 when `None`) at `mem`.
    pub(crate) fn store_rax(&mut self, bits: Option<u32>, mem: &str) {
        match bits {
            Some(8) => self.line(&format!("    movb %al, {mem}")),
            Some(16) => self.line(&format!("    movw %ax, {mem}")),
            Some(32) => self.line(&format!("    movl %eax, {mem}")),
            _ => self.line(&format!("    movq %rax, {mem}")),
        }
    }

    fn scale_of(bits: Option<u32>) -> i64 {
        match bits {
            Some(8) => 1,
            Some(16) => 2,
            Some(32) => 4,
            _ => 8,
        }
    }

    /// The byte displacement of a constant index, when it fits an instruction's 32 bits.
    fn constant_displacement(index: &Expr, scale: i64) -> Option<i64> {
        let Expr::Int(k) = index else { return None };
        k.checked_mul(scale).filter(|d| i32::try_from(*d).is_ok())
    }

    /// A two-operand integer instruction whose right operand is read in place (`addq $3, %rax`,
    /// `xorq -16(%rbp), %rax`, `shlq $7, %rax`): no trip of the right value through `%rcx`.
    /// Returns false, emitting nothing, when the shape does not apply.
    fn binary_in_place(&mut self, op: &BinOp, l: &Expr, r: &Expr) -> bool {
        let (lt, rt) = (self.ty_of(l), self.ty_of(r));
        if lt.is_float() || rt.is_float() {
            return false;
        }
        let Some(src) = self.leaf_operand(r) else {
            return false;
        };
        let res = combine_kind(lt, rt);
        let imm = src.starts_with('$');
        let mnem = match op {
            BinOp::Add => "addq",
            BinOp::Sub => "subq",
            BinOp::Mul => "imulq",
            BinOp::BitAnd => "andq",
            BinOp::BitOr => "orq",
            BinOp::BitXor => "xorq",
            // A constant shift is an immediate; the CPU masks a %cl count to 6 bits, and so
            // does this, so both give the same result for any amount.
            BinOp::Shl | BinOp::Shr | BinOp::LShr if imm => match op {
                BinOp::Shl => "shlq",
                BinOp::Shr if lt.is_unsigned() => "shrq",
                BinOp::Shr => "sarq",
                _ => "shrq",
            },
            _ => return false,
        };
        self.expr(l);
        let src = if mnem.starts_with("sh") || mnem == "sarq" {
            let Expr::Int(n) = r else { unreachable!("an immediate shift has an Int amount") };
            if matches!(op, BinOp::LShr) && lt.bits() < 64 && !lt.is_unsigned() {
                match lt.bits() {
                    8 => self.line("    movzbq %al, %rax"),
                    16 => self.line("    movzwq %ax, %rax"),
                    _ => self.line("    movl %eax, %eax"),
                }
            }
            format!("${}", n & 63)
        } else {
            src
        };
        self.line(&format!("    {mnem} {src}, %rax"));
        if res.bits() < 64 && !self.bitwise_keeps_canonical(op, l, r, res) {
            self.canon(res);
        }
        true
    }

    /// Whether `l op r` is already canonical at `res`'s width: `&`, `|` and `^` of two values
    /// each canonical at that same width (zero- or sign-extended alike) give one again.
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
                let t = self.ty_of(e);
                t.bits() == res.bits() && t.is_unsigned() == res.is_unsigned() && !t.is_float()
            }
        };
        canonical(l) && canonical(r)
    }

    /// Evaluates two integer operands, leaving the left in `%rax`, and returns the operand one
    /// instruction can read the right from: a leaf in place (a 32-bit immediate or a local's
    /// slot), or else a fresh temporary the register allocator places. Outside a function
    /// (no temporaries) the right goes to `%rcx`.
    pub(crate) fn operands_rax_src(&mut self, l: &Expr, r: &Expr) -> String {
        if self.vt_next.is_none() {
            self.operands_rax_rcx(l, r);
            return "%rcx".to_string();
        }
        if let Some(src) = self.leaf_operand(r) {
            self.expr(l);
            return src;
        }
        if self.leaf_operand(l).is_some() && is_pure_arith(r) {
            // A leaf left operand needs no holding: nothing in `r` can change it, so the right
            // goes first and the left is read straight into %rax afterwards.
            self.expr(r);
            let right = self.hold_rax();
            self.expr(l);
            return right.0.expect("a temporary inside a function");
        }
        self.expr(l);
        let held = self.hold_rax();
        self.expr(r);
        let right = self.hold_rax();
        self.release(held, "%rax");
        right.0.expect("a temporary inside a function")
    }

    /// `src` as an operand an instruction without an immediate form can read (`div`, `mul`):
    /// an immediate goes to a temporary (or `%rcx` outside a function).
    pub(crate) fn not_immediate(&mut self, src: String) -> String {
        if !src.starts_with('$') {
            return src;
        }
        match self.vt_next.as_mut() {
            Some(n) => {
                let t = format!("%vt{n}");
                *n += 1;
                self.line(&format!("    movq {src}, {t}"));
                t
            }
            None => {
                self.line(&format!("    movq {src}, %rcx"));
                "%rcx".to_string()
            }
        }
    }

    /// Puts a shift or rotate count in `%rcx`, where the instruction reads it as `%cl`.
    pub(crate) fn to_rcx(&mut self, src: &str) {
        if src != "%rcx" {
            self.line(&format!("    movq {src}, %rcx"));
        }
    }

    /// Evaluates two integer operands, leaving the left in `%rax` and the right in `%rcx`: the
    /// shape every two-operand instruction is emitted from.
    pub(crate) fn operands_rax_rcx(&mut self, l: &Expr, r: &Expr) {
        match self.leaf_operand(r) {
            Some(src) => {
                self.expr(l);
                self.line(&format!("    movq {src}, %rcx"));
            }
            None => {
                self.expr(l);
                let held = self.hold_rax();
                self.expr(r);
                self.line("    movq %rax, %rcx");
                self.release(held, "%rax");
            }
        }
    }

    /// The operand an integer expression can be read from in place, without evaluating it into
    /// `%rax`: a literal that fits an instruction's 32-bit immediate, or a local's frame slot
    /// (which the register allocator may turn into a register).
    pub(crate) fn leaf_operand(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Int(v) if i32::try_from(*v).is_ok() => Some(format!("${v}")),
            Expr::Bool(b) => Some(format!("${}", *b as i64)),
            Expr::Var(name) if !self.ty_of(e).is_float() => {
                self.locals.get(name).map(|off| format!("{off}(%rbp)"))
            }
            _ => None,
        }
    }

    /// Keeps `%rax` aside while another expression is evaluated: in a virtual temporary inside
    /// a function (the register allocator gives it a register or a slot), on the stack outside.
    /// Pair each with one `release`, innermost first.
    pub(crate) fn hold_rax(&mut self) -> Held {
        match self.vt_next.as_mut() {
            Some(n) => {
                let t = format!("%vt{n}");
                *n += 1;
                self.line(&format!("    movq %rax, {t}"));
                Held(Some(t))
            }
            None => {
                self.line("    pushq %rax");
                Held(None)
            }
        }
    }

    /// Moves a value kept by `hold_rax` into `reg`.
    pub(crate) fn release(&mut self, held: Held, reg: &str) {
        match held.0 {
            Some(t) => self.line(&format!("    movq {t}, {reg}")),
            None => self.line(&format!("    popq {reg}")),
        }
    }

    /// Emits a short-circuiting logical `&&`/`||`, leaving a 0/1 result in `%rax`.
    pub(crate) fn logical(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        let short = self.fresh_label("sc");
        let end = self.fresh_label("scend");
        self.expr(l);
        self.line("    cmpq $0, %rax");
        match op {
            // `&&`: if the left is false (0), the result is 0, skip the right.
            BinOp::And => self.line(&format!("    je {short}")),
            // `||`: if the left is true (nonzero), the result is 1, skip the right.
            BinOp::Or => self.line(&format!("    jne {short}")),
            _ => unreachable!(),
        }
        // Otherwise the result is whether the right side is nonzero.
        self.expr(r);
        self.line("    cmpq $0, %rax");
        self.line("    setne %al");
        self.line("    movzbq %al, %rax");
        self.line(&format!("    jmp {end}"));
        self.line(&format!("{short}:"));
        match op {
            BinOp::And => self.line("    movq $0, %rax"),
            BinOp::Or => self.line("    movq $1, %rax"),
            _ => unreachable!(),
        }
        self.line(&format!("{end}:"));
    }

    pub(crate) fn if_else(&mut self, cond: &Expr, then_b: &Block, else_b: Option<&Block>) {
        let else_l = self.fresh_label("else");
        let end_l = self.fresh_label("end");
        self.expr(cond);
        self.line("    cmpq $0, %rax");
        self.line(&format!("    je {else_l}"));

        // Save string-literal state before either branch runs.
        let pre_if = self.save_string_state();
        let decided = self.branch_decided(cond);

        if decided == Some(false) { self.unreachable_block(then_b) } else { self.block(then_b) }
        // State after then branch is now in self.*
        let post_then = self.save_string_state();

        self.line(&format!("    jmp {end_l}"));
        self.line(&format!("{else_l}:"));
        match else_b {
            Some(eb) => {
                if decided == Some(true) { self.unreachable_block(eb) } else { self.block(eb) }
                // State after else branch is in self.*
                let post_else = self.save_string_state();
                self.merge_string_branches(
                    &pre_if.0,
                    &pre_if.1,
                    &post_then.0,
                    &post_then.1,
                    &post_else.0,
                    &post_else.1,
                );
            }
            None => {
                // No else branch: the "else" state is pre-if
                // (the variable value was just preserved).
                self.merge_string_branches(
                    &pre_if.0,
                    &pre_if.1,
                    &post_then.0,
                    &post_then.1,
                    &pre_if.0,
                    &pre_if.1,
                );
            }
        }

        self.line(&format!("{end_l}:"));
    }
}

impl Codegen {
    /// Whether the sum of a `carry_pair` is plain 64-bit integer arithmetic, so one `add`/`adc`
    /// (`sub`/`sbb`) computes it exactly.
    pub(crate) fn sum_fits_one_add(&self, sum: &Expr) -> bool {
        let Expr::Binary(_, l, r) = sum else { return false };
        let wide = |e: &Expr| {
            let t = self.ty_of(e);
            t.bits() == 64 && !t.is_float()
        };
        let operands_wide = match l.as_ref() {
            Expr::Binary(_, a, b) => wide(a) && wide(b),
            other => wide(other),
        };
        wide(sum) && operands_wide && wide(r)
    }

    /// Lowers the sum of a `carry_pair` as one add-with-carry: the carry in becomes the carry
    /// flag, the sum is left in `%rax`, and the carry out in a temporary the pair's carry
    /// expression then reads.
    fn sum_and_carry(&mut self, sum: &Expr) {
        let Expr::Binary(op, l, r) = sum else { unreachable!("a carry pair's sum is a binary") };
        let (a, b, c) = match l.as_ref() {
            Expr::Binary(o, a, b) if o == op => (a.as_ref(), b.as_ref(), Some(r.as_ref())),
            _ => (l.as_ref(), r.as_ref(), None),
        };
        let sub = *op == BinOp::Sub;
        let carry_in = match c {
            None | Some(Expr::Int(0)) => None,
            Some(c) => {
                self.expr(c);
                self.hold_rax().0
            }
        };
        let src = self.operands_rax_src(a, b);
        let insn = match (sub, &carry_in) {
            (false, None) => "addq",
            (false, Some(_)) => "adcq",
            (true, None) => "subq",
            (true, Some(_)) => "sbbq",
        };
        if let Some(t) = &carry_in {
            // `neg` sets CF exactly when the carry in is nonzero; only moves follow it.
            self.line(&format!("    negq {t}"));
        }
        self.line(&format!("    {insn} {src}, %rax"));
        let total = self.hold_rax();
        self.line("    setc %al");
        self.line("    movzbq %al, %rax");
        let carry = self.hold_rax().0.expect("a carry pair is fused only inside a function");
        if let Some((_, t)) = self.fused_carry.as_mut() {
            *t = carry;
        }
        self.release(total, "%rax");
    }
}

/// Whether `e` is arithmetic over locals, literals, memory reads and intrinsics only: nothing in
/// it writes memory, assigns a local or calls a function, so evaluating it earlier or later
/// gives the same value and leaves every local as it was.
pub(crate) fn is_pure_arith(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Bool(_) | Expr::Var(_) => true,
        Expr::Binary(_, l, r) | Expr::Index(l, r) => is_pure_arith(l) && is_pure_arith(r),
        Expr::Unary(_, x) | Expr::Cast(x, _) => is_pure_arith(x),
        Expr::Call(c, args) => {
            matches!(c.as_ref(), Expr::Var(n) if crate::intrinsics::lookup(n).is_some())
                && args.iter().all(|a| is_pure_arith(&a.value))
        }
        _ => false,
    }
}

/// Whether evaluating `e` can assign a local: only a statement can, and statements appear in an
/// expression only inside the blocks of an `if` or a `match`.
pub(crate) fn may_assign_locals(e: &Expr) -> bool {
    match e {
        Expr::Fork { .. } => unreachable!("fork::lower_forks rewrites every fork block before this pass"),
        Expr::If { .. } | Expr::Match { .. } => true,
        Expr::Binary(_, l, r) | Expr::Index(l, r) => may_assign_locals(l) || may_assign_locals(r),
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Field(x, _) => may_assign_locals(x),
        Expr::Call(c, args) => may_assign_locals(c) || args.iter().any(|a| may_assign_locals(&a.value)),
        Expr::List(xs) => xs.iter().any(may_assign_locals),
        Expr::StructLit(_, fs) => fs.iter().any(|(_, x)| may_assign_locals(x)),
        Expr::SliceRange(b, lo, hi) => {
            may_assign_locals(b)
                || lo.as_deref().is_some_and(may_assign_locals)
                || hi.as_deref().is_some_and(may_assign_locals)
        }
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => false,
        Expr::Tx(_) => unreachable!("{}", crate::transaction::LOWERED),
    }
}

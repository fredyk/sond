// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Codegen for the SIMD vector types (`crate::vector`) on x86-64.
//!
//! A vector value is a virtual register, `%vxN` (128-bit) or `%vyN` (256-bit), that `vecalloc`
//! places in `%xmm0..15` / `%ymm0..15` after the general-register allocator has run. Every
//! operation writes a FRESH virtual register, so a value, once computed, never changes; a
//! mutable vector local is the one exception, rewritten by a copy on assignment.
//!
//! A function marked `#[target_feature(avx2)]` is VEX-encoded throughout (three-operand forms,
//! no SSE/AVX transition) and runs `vzeroupper` before it returns and before it calls anything
//! not compiled for AVX2. An unmarked function uses legacy SSE up to SSE4.2 (x86-64-v2: the
//! same floor as the `popcnt` intrinsic), which every x86-64 server since 2009 has.
//!
//! No lowering branches: every operation is a fixed sequence of instructions whatever the
//! lanes hold, which is what lets a constant-time kernel be written with them.

use super::Codegen;
use crate::ast::{Arg, BinOp, Block, Expr, UnOp};
use crate::vector::{Builtin, Lane, VTy, builtin, const_arg, vty_of_type};
use std::collections::{HashMap, HashSet};

/// A function's vector signature.
#[derive(Clone)]
pub(crate) struct FnVSig {
    pub(crate) params: Vec<Option<VTy>>,
    pub(crate) param_float: Vec<bool>,
    pub(crate) ret: Option<VTy>,
}

impl FnVSig {
    fn has_vectors(&self) -> bool {
        self.ret.is_some() || self.params.iter().any(Option::is_some)
    }
}

/// The vector state of the codegen.
#[derive(Default, Clone)]
pub(crate) struct VecState {
    /// The next virtual vector register.
    next: u32,
    /// Vector locals and parameters of the function being emitted: type and register.
    vars: HashMap<String, (VTy, u32)>,
    /// Every function's vector signature.
    pub(crate) sigs: std::sync::Arc<HashMap<String, FnVSig>>,
    /// The functions compiled for AVX2.
    pub(crate) avx2_fns: std::sync::Arc<HashSet<String>>,
    /// The function being emitted is VEX-encoded.
    pub(crate) vex: bool,
    /// The function being emitted returns this vector type, kept here across the epilogue.
    pub(crate) ret: Option<(VTy, u32)>,
    /// Vector constants in `.rodata`: label and bytes.
    pub(crate) consts: Vec<(String, Vec<u8>)>,
    /// `cpu_has_avx2()` is called somewhere: emit its helper.
    uses_cpuid: bool,
}

fn suffix(l: Lane) -> &'static str {
    match l.bits() {
        8 => "b",
        16 => "w",
        32 => "d",
        _ => "q",
    }
}

/// The bytes of a vector whose lanes are `vals` (little-endian, each truncated to its lane).
fn lane_bytes(v: VTy, vals: &[i64]) -> Vec<u8> {
    let lb = (v.lane.bits() / 8) as usize;
    let mut out = Vec::with_capacity(v.bytes() as usize);
    for &x in vals {
        out.extend_from_slice(&(x as u64).to_le_bytes()[..lb]);
    }
    out
}

impl VecState {
    /// Empties what a function adds to the whole program, returning the vector constants it
    /// appended and whether it calls `cpu_has_avx2()`.
    ///
    /// Every field is named, so a new one does not compile until it is placed: either it is part
    /// of what a function adds to the program, and is returned here, or it is per function or
    /// fixed before the first function.
    pub(crate) fn take_fn_output(&mut self) -> (Vec<(String, Vec<u8>)>, bool) {
        let VecState {
            consts,
            uses_cpuid,
            // Per function.
            next: _,
            vars: _,
            vex: _,
            ret: _,
            // Fixed before the first function.
            sigs: _,
            avx2_fns: _,
        } = self;
        (std::mem::take(consts), *uses_cpuid)
    }

    /// Appends one function's vector constants, in source order, and its call of `cpu_has_avx2()`.
    pub(crate) fn absorb(&mut self, consts: Vec<(String, Vec<u8>)>, uses_cpuid: bool) {
        self.consts.extend(consts);
        self.uses_cpuid |= uses_cpuid;
    }
}

impl Codegen {
    /// Records every function's vector signature (before any function is emitted).
    pub(crate) fn set_vector_sigs(&mut self, funcs: &[crate::ast::Function]) {
        let mut avx2_fns = HashSet::new();
        let mut sigs = HashMap::new();
        for f in funcs {
            if f.target_features.iter().any(|t| t == "avx2") {
                avx2_fns.insert(f.name.clone());
            }
            sigs.insert(
                f.name.clone(),
                FnVSig {
                    params: f.params.iter().map(|p| vty_of_type(&p.ty)).collect(),
                    param_float: f.params.iter().map(|p| super::is_float_type(&p.ty)).collect(),
                    ret: f.ret.as_ref().and_then(vty_of_type),
                },
            );
        }
        // Shared, not copied: every function is emitted from a copy of this state.
        self.vec.avx2_fns = std::sync::Arc::new(avx2_fns);
        self.vec.sigs = std::sync::Arc::new(sigs);
    }

    /// Resets the vector state for a function and binds its vector parameters, which arrive in
    /// `%xmm0..7` (`%ymm`), numbered together with the `f64` ones. Returns whether the function
    /// has any vector parameter (the prologue skips those slots).
    pub(crate) fn vector_prologue(&mut self, func: &crate::ast::Function) {
        self.vec.vars.clear();
        self.vec.ret = None;
        self.vec.vex = func.target_features.iter().any(|t| t == "avx2");
        if self.vec.vex {
            self.line("# sond:vex");
        }
        let mut sse = 0usize;
        for p in &func.params {
            if let Some(v) = vty_of_type(&p.ty) {
                let id = self.vfresh();
                let phys = self.phys(v, sse);
                let dst = self.vreg(v, id);
                self.vmov_raw(v, &phys, &dst);
                self.vec.vars.insert(p.name.clone(), (v, id));
                sse += 1;
            } else if super::is_float_type(&p.ty) {
                sse += 1;
            }
        }
    }

    /// Whether a parameter is passed in a vector register (for the prologue's class count).
    pub(crate) fn is_vector_param(ty: &crate::ast::Type) -> bool {
        vty_of_type(ty).is_some()
    }

    /// At the return label of a function returning a vector: keep the value (in `%xmm0`/`%ymm0`)
    /// out of the way of whatever the epilogue calls.
    pub(crate) fn vector_ret_save(&mut self, func: &crate::ast::Function) {
        if let Some(v) = func.ret.as_ref().and_then(vty_of_type) {
            let id = self.vfresh();
            let phys = self.phys(v, 0);
            let dst = self.vreg(v, id);
            self.vmov_raw(v, &phys, &dst);
            self.vec.ret = Some((v, id));
        }
    }

    /// Right before the frame is torn down: the vector result back in `%xmm0`/`%ymm0`.
    pub(crate) fn vector_ret_restore(&mut self) {
        if let Some((v, id)) = self.vec.ret {
            let src = self.vreg(v, id);
            let phys = self.phys(v, 0);
            self.vmov_raw(v, &src, &phys);
        }
    }

    /// After allocation of the general registers: `vzeroupper` where an AVX2 function hands
    /// control to code that may run legacy SSE, then the vector registers.
    pub(crate) fn vector_finish(&self, text: String, func: &crate::ast::Function) -> String {
        let mut text = text;
        if self.vec.vex {
            let ret_wide = func.ret.as_ref().and_then(vty_of_type).is_some_and(|v| v.is_wide());
            let mut out = String::with_capacity(text.len() + 64);
            for l in text.lines() {
                let t = l.trim();
                let before = if let Some(target) = t.strip_prefix("call ") {
                    !self.vec.avx2_fns.contains(target.trim())
                } else {
                    t == "ret" && !ret_wide
                };
                if before {
                    out.push_str("    vzeroupper\n");
                }
                out.push_str(l);
                out.push('\n');
            }
            text = out;
        }
        super::vecalloc::allocate(&text, self.vec.vex)
    }

    fn vfresh(&mut self) -> u32 {
        let id = self.vec.next;
        self.vec.next += 1;
        id
    }

    pub(crate) fn vreg(&self, v: VTy, id: u32) -> String {
        if v.is_wide() { format!("%vy{id}") } else { format!("%vx{id}") }
    }

    fn phys(&self, v: VTy, k: usize) -> String {
        if v.is_wide() { format!("%ymm{k}") } else { format!("%xmm{k}") }
    }

    fn vmov_raw(&mut self, _v: VTy, src: &str, dst: &str) {
        let m = if self.vec.vex { "vmovdqa" } else { "movdqa" };
        self.line(&format!("    {m} {src}, {dst}"));
    }

    fn copy_to_fresh(&mut self, v: VTy, id: u32) -> u32 {
        let d = self.vfresh();
        let (s, dd) = (self.vreg(v, id), self.vreg(v, d));
        self.vmov_raw(v, &s, &dd);
        d
    }

    /// The vector type of an expression, `None` for a scalar one.
    pub(crate) fn vty_of(&self, e: &Expr) -> Option<VTy> {
        crate::vector::expr_vty(
            e,
            &|n| self.vec.vars.get(n).map(|(v, _)| *v),
            &|f| self.vec.sigs.get(f).map(|s| s.ret),
        )
    }

    /// The scalar kind of a vector builtin that returns a scalar (`vlane`, `cpu_has_avx2`).
    pub(crate) fn vector_scalar_kind(&self, name: &str, args: &[Arg]) -> Option<super::Ty> {
        use super::Ty;
        match builtin(name)? {
            Builtin::CpuHasAvx2 | Builtin::Store(_) => Some(Ty::I64),
            Builtin::Op("vlane") => {
                let v = self.vty_of(&args.first()?.value)?;
                Some(match v.lane {
                    Lane::U8 => Ty::U8,
                    Lane::U16 => Ty::U16,
                    Lane::I16 => Ty::I16,
                    Lane::U32 => Ty::U32,
                    Lane::U64 => Ty::U64,
                })
            }
            _ => None,
        }
    }

    /// A vector statement (`let`/assignment of a vector local); false when `stmt` is not one.
    pub(crate) fn vector_stmt(&mut self, stmt: &crate::ast::Stmt) -> bool {
        use crate::ast::Stmt;
        match stmt {
            Stmt::Let { name, ty, value, array_len: None, .. } => {
                let declared = ty.as_ref().and_then(vty_of_type);
                let Some(v) = declared.or_else(|| self.vty_of(value)) else { return false };
                let id = if declared.is_some() && matches!(value, Expr::Int(0)) {
                    self.vzero(v)
                } else {
                    let (_, id, fresh) = self.vexpr(value);
                    if fresh { id } else { self.copy_to_fresh(v, id) }
                };
                self.vec.vars.insert(name.clone(), (v, id));
                true
            }
            Stmt::Assign { target: Expr::Var(name), value } => {
                let Some(&(v, dst)) = self.vec.vars.get(name) else { return false };
                let (_, id, _) = self.vexpr(value);
                let (s, d) = (self.vreg(v, id), self.vreg(v, dst));
                self.vmov_raw(v, &s, &d);
                true
            }
            _ => false,
        }
    }

    /// A vector expression evaluated for its value in `%xmm0`/`%ymm0` (a block's value, a
    /// returned value).
    pub(crate) fn vector_to_xmm0(&mut self, e: &Expr) {
        let (v, id, _) = self.vexpr(e);
        let (s, p) = (self.vreg(v, id), self.phys(v, 0));
        self.vmov_raw(v, &s, &p);
    }

    /// Evaluates a vector expression: its type, the register holding it, and whether that
    /// register is fresh (nothing else names it, so a `let` may take it over).
    pub(crate) fn vexpr(&mut self, e: &Expr) -> (VTy, u32, bool) {
        match e {
            Expr::Var(n) => {
                let (v, id) = *self.vec.vars.get(n).unwrap_or_else(|| panic!("codegen: unknown vector `{n}`"));
                (v, id, false)
            }
            Expr::Cast(x, ty) => {
                let to = vty_of_type(ty).expect("checked: a vector cast");
                let (_, id, fresh) = self.vexpr(x);
                (to, id, fresh)
            }
            Expr::Unary(op, x) => {
                let (v, a, _) = self.vexpr(x);
                let d = match op {
                    UnOp::Neg => {
                        let z = self.vzero(v);
                        self.bin(&format!("psub{}", suffix(v.lane)), v, z, a)
                    }
                    _ => {
                        let o = self.vones(v);
                        self.bin("pxor", v, a, o)
                    }
                };
                (v, d, true)
            }
            Expr::Binary(op, l, r) => self.vbinary(op, l, r),
            Expr::If { cond, then_branch, else_branch } => {
                let v = self.vty_of(e).expect("checked: a vector `if`");
                let d = self.vfresh();
                let else_l = self.fresh_label("velse");
                let end = self.fresh_label("vend");
                self.expr(cond);
                self.line("    cmpq $0, %rax");
                self.line(&format!("    je {else_l}"));
                self.vblock_into(then_branch, v, d);
                self.line(&format!("    jmp {end}"));
                self.line(&format!("{else_l}:"));
                let eb = else_branch.as_ref().expect("checked: a vector `if` has an `else`");
                self.vblock_into(eb, v, d);
                self.line(&format!("{end}:"));
                (v, d, true)
            }
            Expr::Call(callee, args) => {
                let Expr::Var(name) = callee.as_ref() else { unreachable!("checked: a named call") };
                if self.vec.sigs.get(name).is_some_and(FnVSig::has_vectors) {
                    let (v, id) = self.vcall_user(name, args).expect("checked: returns a vector");
                    return (v, id, true);
                }
                let b = builtin(name).unwrap_or_else(|| panic!("codegen: `{name}` is not a vector builtin"));
                let (v, id) = self.vbuiltin(name, b, args);
                (v, id, true)
            }
            other => panic!("codegen: not a vector expression: {other:?}"),
        }
    }

    fn vblock_into(&mut self, b: &Block, v: VTy, d: u32) {
        let stmts = Block { stmts: b.stmts.clone(), tail: None, stmt_lines: b.stmt_lines.clone() };
        self.block(&stmts);
        let tail = b.tail.as_ref().expect("checked: a vector branch has a value");
        let (_, id, _) = self.vexpr(tail);
        let (s, dd) = (self.vreg(v, id), self.vreg(v, d));
        self.vmov_raw(v, &s, &dd);
    }

    /// `D = A op B`, op a two-operand SSE mnemonic (`paddd`, `pandn`, `pshufb`, ...).
    fn bin(&mut self, mn: &str, v: VTy, a: u32, b: u32) -> u32 {
        let d = self.vfresh();
        let (ra, rb, rd) = (self.vreg(v, a), self.vreg(v, b), self.vreg(v, d));
        if self.vec.vex {
            self.line(&format!("    v{mn} {rb}, {ra}, {rd}"));
        } else {
            self.line(&format!("    movdqa {ra}, {rd}"));
            self.line(&format!("    {mn} {rb}, {rd}"));
        }
        d
    }

    /// `D = A op mem`: the right operand a constant in `.rodata`.
    fn bin_mem(&mut self, mn: &str, v: VTy, a: u32, mem: &str) -> u32 {
        let d = self.vfresh();
        let (ra, rd) = (self.vreg(v, a), self.vreg(v, d));
        if self.vec.vex {
            self.line(&format!("    v{mn} {mem}, {ra}, {rd}"));
        } else {
            self.line(&format!("    movdqa {ra}, {rd}"));
            self.line(&format!("    {mn} {mem}, {rd}"));
        }
        d
    }

    /// `D = op(imm, A)` for the non-destructive immediate forms (`pshufd`, `vpermq`).
    fn imm_op(&mut self, mn: &str, imm: i64, v: VTy, a: u32) -> u32 {
        let d = self.vfresh();
        let (ra, rd) = (self.vreg(v, a), self.vreg(v, d));
        let p = if self.vec.vex && !mn.starts_with('v') { "v" } else { "" };
        self.line(&format!("    {p}{mn} ${imm}, {ra}, {rd}"));
        d
    }

    /// `D = A shifted by imm` (`psrld $7`), or by the count in vector register `cnt`.
    fn shift(&mut self, mn: &str, v: VTy, a: u32, count: &str) -> u32 {
        let d = self.vfresh();
        let (ra, rd) = (self.vreg(v, a), self.vreg(v, d));
        if self.vec.vex {
            self.line(&format!("    v{mn} {count}, {ra}, {rd}"));
        } else {
            self.line(&format!("    movdqa {ra}, {rd}"));
            self.line(&format!("    {mn} {count}, {rd}"));
        }
        d
    }

    fn vzero(&mut self, v: VTy) -> u32 {
        let d = self.vfresh();
        let r = self.vreg(v, d);
        if self.vec.vex {
            self.line(&format!("    vpxor {r}, {r}, {r}"));
        } else {
            self.line(&format!("    pxor {r}, {r}"));
        }
        d
    }

    fn vones(&mut self, v: VTy) -> u32 {
        let d = self.vfresh();
        let r = self.vreg(v, d);
        if self.vec.vex {
            self.line(&format!("    vpcmpeqd {r}, {r}, {r}"));
        } else {
            self.line(&format!("    pcmpeqd {r}, {r}"));
        }
        d
    }

    /// A vector constant in `.rodata`; returns its label.
    fn vconst_label(&mut self, bytes: Vec<u8>) -> String {
        if let Some((l, _)) = self.vec.consts.iter().find(|(_, b)| *b == bytes) {
            return l.clone();
        }
        let l = format!(".Lvconst{}", self.label_base + self.vec.consts.len());
        self.vec.consts.push((l.clone(), bytes));
        l
    }

    fn vconst(&mut self, v: VTy, vals: &[i64]) -> u32 {
        let label = self.vconst_label(lane_bytes(v, vals));
        let d = self.vfresh();
        let rd = self.vreg(v, d);
        let m = if self.vec.vex { "vmovdqa" } else { "movdqa" };
        self.line(&format!("    {m} {label}(%rip), {rd}"));
        d
    }

    fn vbinary(&mut self, op: &BinOp, l: &Expr, r: &Expr) -> (VTy, u32, bool) {
        let (v, a, a_fresh) = self.vexpr(l);
        let sfx = suffix(v.lane);
        if matches!(op, BinOp::Shl | BinOp::Shr | BinOp::LShr) {
            let mn = match op {
                BinOp::Shl => format!("psll{sfx}"),
                BinOp::Shr if v.lane.signed() => format!("psra{sfx}"),
                _ => format!("psrl{sfx}"),
            };
            if let Some(n) = const_arg(r) {
                if n == 0 {
                    return (v, a, a_fresh);
                }
                let d = self.shift(&mn, v, a, &format!("${n}"));
                return (v, d, true);
            }
            // A variable count is taken modulo the lane width, like the scalar shifts.
            self.expr(r);
            self.line(&format!("    andq ${}, %rax", v.lane.bits() - 1));
            let c = self.vfresh();
            let rc = format!("%vx{c}");
            let mv = if self.vec.vex { "vmovq" } else { "movq" };
            self.line(&format!("    {mv} %rax, {rc}"));
            let d = self.shift(&mn, v, a, &rc);
            return (v, d, true);
        }
        let (_, b, _) = self.vexpr(r);
        let mn = match op {
            BinOp::Add => format!("padd{sfx}"),
            BinOp::Sub => format!("psub{sfx}"),
            BinOp::Mul => {
                if v.lane.bits() == 16 {
                    "pmullw".to_string()
                } else {
                    "pmulld".to_string()
                }
            }
            BinOp::BitAnd => "pand".to_string(),
            BinOp::BitOr => "por".to_string(),
            BinOp::BitXor => "pxor".to_string(),
            other => panic!("codegen: `{other:?}` on vectors (refused by the checker)"),
        };
        let d = self.bin(&mn, v, a, b);
        (v, d, true)
    }

    /// Evaluates a scalar into `%rax`, the source register of a lane insert.
    fn lane_reg(v: VTy) -> &'static str {
        if v.lane == Lane::U64 { "%rax" } else { "%eax" }
    }

    fn vbuiltin(&mut self, _name: &str, b: Builtin, args: &[Arg]) -> (VTy, u32) {
        let arg = |i: usize| &args[i].value;
        match b {
            Builtin::Construct(v) => {
                let consts: Option<Vec<i64>> = args.iter().map(|a| const_arg(&a.value)).collect();
                if let Some(vals) = consts {
                    return (v, self.vconst(v, &vals));
                }
                if v.is_wide() {
                    let h = v.half();
                    let n = h.lanes as usize;
                    let lo = self.construct128(h, &args[..n]);
                    let hi = self.construct128(h, &args[n..]);
                    let d = self.vfresh();
                    let (rl, rh, rd) = (format!("%vy{lo}"), format!("%vx{hi}"), format!("%vy{d}"));
                    self.line(&format!("    vinserti128 $1, {rh}, {rl}, {rd}"));
                    return (v, d);
                }
                (v, self.construct128(v, args))
            }
            Builtin::Splat(v) => {
                if let Some(x) = const_arg(arg(0)) {
                    let vals = vec![x; v.lanes as usize];
                    return (v, self.vconst(v, &vals));
                }
                self.expr(arg(0));
                let t = self.vfresh();
                let rt = format!("%vx{t}");
                if self.vec.vex {
                    let mv = if v.lane == Lane::U64 { "vmovq %rax" } else { "vmovd %eax" };
                    self.line(&format!("    {mv}, {rt}"));
                    let d = self.vfresh();
                    let rd = self.vreg(v, d);
                    self.line(&format!("    vpbroadcast{} {rt}, {rd}", suffix(v.lane)));
                    return (v, d);
                }
                let mv = if v.lane == Lane::U64 { "movq %rax" } else { "movd %eax" };
                self.line(&format!("    {mv}, {rt}"));
                let d = match v.lane.bits() {
                    64 => self.imm_op("pshufd", 0x44, v, t),
                    32 => self.imm_op("pshufd", 0, v, t),
                    16 => {
                        let lo = self.imm_op("pshuflw", 0, v, t);
                        self.imm_op("pshufd", 0, v, lo)
                    }
                    _ => {
                        let z = self.vzero(v);
                        self.bin("pshufb", v, t, z)
                    }
                };
                (v, d)
            }
            Builtin::Load(v) => {
                let Expr::Var(view) = arg(0) else { unreachable!("checked: a view") };
                let bits = self.view_elem.get(view).map(|t| t.bits());
                let mem = self.element_address(arg(0), arg(1), bits);
                let d = self.vfresh();
                let rd = self.vreg(v, d);
                let m = if self.vec.vex { "vmovdqu" } else { "movdqu" };
                self.line(&format!("    {m} {mem}, {rd}"));
                (v, d)
            }
            Builtin::Store(_) | Builtin::CpuHasAvx2 => unreachable!("scalar builtins: `vector_call`"),
            Builtin::Op(op) => self.vop(op, args),
        }
    }

    /// Builds a 128-bit vector lane by lane: the first lane by a move (which defines the whole
    /// register), the rest by inserts.
    fn construct128(&mut self, v: VTy, lanes: &[Arg]) -> u32 {
        let reg = Self::lane_reg(v);
        let sfx = suffix(v.lane);
        let mut cur: Option<u32> = None;
        for (i, a) in lanes.iter().enumerate() {
            self.expr(&a.value);
            let d = self.vfresh();
            let rd = format!("%vx{d}");
            match cur {
                None => {
                    let mv = match (self.vec.vex, v.lane == Lane::U64) {
                        (true, true) => "vmovq",
                        (true, false) => "vmovd",
                        (false, true) => "movq",
                        (false, false) => "movd",
                    };
                    self.line(&format!("    {mv} {reg}, {rd}"));
                }
                Some(c) => {
                    let rc = format!("%vx{c}");
                    if self.vec.vex {
                        self.line(&format!("    vpinsr{sfx} ${i}, {reg}, {rc}, {rd}"));
                    } else {
                        self.line(&format!("    movdqa {rc}, {rd}"));
                        self.line(&format!("    pinsr{sfx} ${i}, {reg}, {rd}"));
                    }
                }
            }
            cur = Some(d);
        }
        cur.expect("a vector has lanes")
    }

    fn vop(&mut self, op: &str, args: &[Arg]) -> (VTy, u32) {
        let arg = |i: usize| &args[i].value;
        let lit = |i: usize| const_arg(&args[i].value).expect("checked: a literal");
        match op {
            "vwith_lane" => {
                let (v, a, _) = self.vexpr(arg(0));
                let k = lit(1) as u32;
                self.expr(arg(2));
                let reg = Self::lane_reg(v);
                let sfx = suffix(v.lane);
                if !v.is_wide() {
                    let d = self.vfresh();
                    let (ra, rd) = (self.vreg(v, a), self.vreg(v, d));
                    if self.vec.vex {
                        self.line(&format!("    vpinsr{sfx} ${k}, {reg}, {ra}, {rd}"));
                    } else {
                        self.line(&format!("    movdqa {ra}, {rd}"));
                        self.line(&format!("    pinsr{sfx} ${k}, {reg}, {rd}"));
                    }
                    return (v, d);
                }
                let hl = v.half_lanes();
                let half = k / hl;
                let t = self.vfresh();
                if half == 1 {
                    self.line(&format!("    vextracti128 $1, %vy{a}, %vx{t}"));
                } else {
                    self.line(&format!("    vmovdqa %vx{a}, %vx{t}"));
                }
                let t2 = self.vfresh();
                self.line(&format!("    vpinsr{sfx} ${}, {reg}, %vx{t}, %vx{t2}", k % hl));
                let d = self.vfresh();
                self.line(&format!("    vinserti128 ${half}, %vx{t2}, %vy{a}, %vy{d}"));
                (v, d)
            }
            "vrotl" | "vrotr" => {
                let (v, a, _) = self.vexpr(arg(0));
                let bits = v.lane.bits() as i64;
                let mut n = lit(1).rem_euclid(bits);
                if op == "vrotr" {
                    n = (bits - n) % bits;
                }
                if n == 0 {
                    return (v, self.copy_to_fresh(v, a));
                }
                if v.lane.bits() == 64 && n == 32 {
                    return (v, self.imm_op("pshufd", 0xB1, v, a));
                }
                if n % 8 == 0 {
                    // A byte rotation within each lane: one `pshufb`.
                    let lb = (bits / 8) as usize;
                    let sh = (n / 8) as usize;
                    let mut mask = Vec::with_capacity(v.bytes() as usize);
                    for lane in 0..v.lanes as usize {
                        for i in 0..lb {
                            mask.push((lane * lb + (i + lb - sh) % lb) as u8);
                        }
                    }
                    let label = self.vconst_label(mask);
                    return (v, self.bin_mem("pshufb", v, a, &format!("{label}(%rip)")));
                }
                let sfx = suffix(v.lane);
                let l = self.shift(&format!("psll{sfx}"), v, a, &format!("${n}"));
                let r = self.shift(&format!("psrl{sfx}"), v, a, &format!("${}", bits - n));
                (v, self.bin("por", v, l, r))
            }
            "vshuffle" => {
                let (v, a, _) = self.vexpr(arg(0));
                let Expr::List(items) = arg(1) else { unreachable!("checked: a list") };
                let p: Vec<i64> = items.iter().map(|x| const_arg(x).expect("checked")).collect();
                (v, self.shuffle(v, a, &p))
            }
            "vunpacklo" | "vunpackhi" => {
                let (v, a, _) = self.vexpr(arg(0));
                let (_, b, _) = self.vexpr(arg(1));
                let hl = if op == "vunpacklo" { "l" } else { "h" };
                let mn = match v.lane.bits() {
                    8 => format!("punpck{hl}bw"),
                    16 => format!("punpck{hl}wd"),
                    32 => format!("punpck{hl}dq"),
                    _ => format!("punpck{hl}qdq"),
                };
                (v, self.bin(&mn, v, a, b))
            }
            "valignr" => {
                let (v, a, _) = self.vexpr(arg(0));
                let (_, b, _) = self.vexpr(arg(1));
                let bytes = lit(2) * (v.lane.bits() / 8) as i64;
                let d = self.vfresh();
                let (ra, rb, rd) = (self.vreg(v, a), self.vreg(v, b), self.vreg(v, d));
                if self.vec.vex {
                    self.line(&format!("    vpalignr ${bytes}, {rb}, {ra}, {rd}"));
                } else {
                    self.line(&format!("    movdqa {ra}, {rd}"));
                    self.line(&format!("    palignr ${bytes}, {rb}, {rd}"));
                }
                (v, d)
            }
            "vperm128" => {
                let (v, a, _) = self.vexpr(arg(0));
                let (_, b, _) = self.vexpr(arg(1));
                let imm = lit(2) | (lit(3) << 4);
                let d = self.vfresh();
                self.line(&format!("    vperm2i128 ${imm}, %vy{b}, %vy{a}, %vy{d}"));
                (v, d)
            }
            "vlo128" => {
                let (v, a, _) = self.vexpr(arg(0));
                let d = self.vfresh();
                self.line(&format!("    vmovdqa %vx{a}, %vx{d}"));
                (v.half(), d)
            }
            "vhi128" => {
                let (v, a, _) = self.vexpr(arg(0));
                let d = self.vfresh();
                self.line(&format!("    vextracti128 $1, %vy{a}, %vx{d}"));
                (v.half(), d)
            }
            "vcombine" => {
                let (v, lo, _) = self.vexpr(arg(0));
                let (_, hi, _) = self.vexpr(arg(1));
                let d = self.vfresh();
                self.line(&format!("    vinserti128 $1, %vx{hi}, %vy{lo}, %vy{d}"));
                (v.double(), d)
            }
            "vandnot" | "vmulhi" | "vmul_even" | "vcmpeq" => {
                let (v, a, _) = self.vexpr(arg(0));
                let (_, b, _) = self.vexpr(arg(1));
                let (mn, out) = match op {
                    "vandnot" => ("pandn".to_string(), v),
                    "vmulhi" if v.lane.signed() => ("pmulhw".to_string(), v),
                    "vmulhi" => ("pmulhuw".to_string(), v),
                    "vmul_even" => ("pmuludq".to_string(), VTy { lane: Lane::U64, lanes: v.lanes / 2 }),
                    _ => (format!("pcmpeq{}", suffix(v.lane)), v),
                };
                let d = self.bin(&mn, v, a, b);
                (out, d)
            }
            "vcmpgt" => {
                let (v, a, _) = self.vexpr(arg(0));
                let (_, b, _) = self.vexpr(arg(1));
                let mn = format!("pcmpgt{}", suffix(v.lane));
                if v.lane.signed() {
                    return (v, self.bin(&mn, v, a, b));
                }
                // Unsigned: flip the sign bit of both, then compare signed.
                let bias = 1i64.wrapping_shl(v.lane.bits() - 1);
                let label = self.vconst_label(lane_bytes(v, &vec![bias; v.lanes as usize]));
                let mem = format!("{label}(%rip)");
                let a2 = self.bin_mem("pxor", v, a, &mem);
                let b2 = self.bin_mem("pxor", v, b, &mem);
                (v, self.bin(&mn, v, a2, b2))
            }
            "vselect" => {
                let (v, m, _) = self.vexpr(arg(0));
                let (_, a, _) = self.vexpr(arg(1));
                let (_, b, _) = self.vexpr(arg(2));
                let t1 = self.bin("pand", v, a, m);
                let t2 = self.bin("pandn", v, m, b);
                (v, self.bin("por", v, t1, t2))
            }
            other => panic!("codegen: `{other}` does not return a vector"),
        }
    }

    fn shuffle(&mut self, v: VTy, a: u32, p: &[i64]) -> u32 {
        let imm4 = |p: &[i64]| p.iter().enumerate().fold(0i64, |acc, (i, &x)| acc | (x << (2 * i)));
        match (v.lane.bits(), v.lanes) {
            (32, 4) => self.imm_op("pshufd", imm4(p), v, a),
            (64, 2) => {
                let dw: Vec<i64> = p.iter().flat_map(|&x| [2 * x, 2 * x + 1]).collect();
                self.imm_op("pshufd", imm4(&dw), v, a)
            }
            (64, 4) => self.imm_op("vpermq", imm4(p), v, a),
            (32, 8) => {
                let in_lane = (0..4).all(|i| p[i] < 4 && p[i + 4] == p[i] + 4);
                if in_lane {
                    return self.imm_op("pshufd", imm4(&p[..4]), v, a);
                }
                let idx = self.vconst(v, p);
                let d = self.vfresh();
                self.line(&format!("    vpermd %vy{a}, %vy{idx}, %vy{d}"));
                d
            }
            _ => {
                // Bytes: one `pshufb`, the indexes relative to each 128-bit half.
                let lb = (v.lane.bits() / 8) as i64;
                let hl = v.half_lanes() as i64;
                let mut mask = Vec::with_capacity(v.bytes() as usize);
                for &x in p {
                    for j in 0..lb {
                        mask.push(((x % hl) * lb + j) as u8);
                    }
                }
                let label = self.vconst_label(mask);
                self.bin_mem("pshufb", v, a, &format!("{label}(%rip)"))
            }
        }
    }

    /// A vector builtin that returns a scalar or nothing (`vlane`, a store, `cpu_has_avx2`), or
    /// a call to a user function with vector parameters: emitted, result in `%rax`. False when
    /// `name` is none of them.
    pub(crate) fn vector_call(&mut self, name: &str, args: &[Arg]) -> bool {
        if self.vec.sigs.get(name).is_some_and(FnVSig::has_vectors) {
            self.vcall_user(name, args);
            return true;
        }
        let arg = |i: usize| &args[i].value;
        match builtin(name) {
            Some(Builtin::CpuHasAvx2) => {
                self.vec.uses_cpuid = true;
                self.line("    call sond_cpu_has_avx2");
                true
            }
            Some(Builtin::Store(v)) => {
                let (_, src, _) = self.vexpr(arg(2));
                let Expr::Var(view) = arg(0) else { unreachable!("checked: a view") };
                let bits = self.view_elem.get(view).map(|t| t.bits());
                let mem = self.element_address(arg(0), arg(1), bits);
                let rs = self.vreg(v, src);
                let m = if self.vec.vex { "vmovdqu" } else { "movdqu" };
                self.line(&format!("    {m} {rs}, {mem}"));
                self.line("    xorl %eax, %eax");
                true
            }
            Some(Builtin::Op("vlane")) => {
                let (v, a, _) = self.vexpr(arg(0));
                let k = const_arg(arg(1)).expect("checked: a literal") as u32;
                let hl = v.half_lanes();
                let (src, k) = if v.is_wide() && k >= hl {
                    let t = self.vfresh();
                    self.line(&format!("    vextracti128 $1, %vy{a}, %vx{t}"));
                    (format!("%vx{t}"), k - hl)
                } else {
                    (format!("%vx{a}"), k)
                };
                let p = if self.vec.vex { "v" } else { "" };
                match (v.lane, k) {
                    (Lane::U64, 0) => self.line(&format!("    {p}movq {src}, %rax")),
                    (Lane::U64, _) => self.line(&format!("    {p}pextrq ${k}, {src}, %rax")),
                    (Lane::U32, 0) => self.line(&format!("    {p}movd {src}, %eax")),
                    (Lane::U32, _) => self.line(&format!("    {p}pextrd ${k}, {src}, %eax")),
                    (Lane::U16 | Lane::I16, _) => self.line(&format!("    {p}pextrw ${k}, {src}, %eax")),
                    (Lane::U8, _) => self.line(&format!("    {p}pextrb ${k}, {src}, %eax")),
                }
                if v.lane == Lane::I16 {
                    self.line("    movswq %ax, %rax");
                }
                true
            }
            _ => false,
        }
    }

    /// A call to a user function with vector parameters or a vector result (System V: vector
    /// and `f64` arguments share `%xmm0..7` in order; a vector comes back in `%xmm0`/`%ymm0`).
    fn vcall_user(&mut self, name: &str, args: &[Arg]) -> Option<(VTy, u32)> {
        let sig = self.vec.sigs[name].clone();
        let mut int_i = 0usize;
        let mut sse_i = 0usize;
        // Integer and f64 arguments are staged on the stack in order; vector arguments are kept
        // in their registers and moved into place last.
        let mut staged: Vec<(bool, usize)> = Vec::new();
        let mut vecs: Vec<(VTy, u32, usize)> = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if let Some(v) = sig.params.get(i).copied().flatten() {
                let (_, id, _) = self.vexpr(&a.value);
                vecs.push((v, id, sse_i));
                sse_i += 1;
            } else if sig.param_float.get(i).copied().unwrap_or(false) {
                assert!(sse_i < 8, "checked: at most 8 vector and f64 parameters");
                self.expr(&a.value);
                self.line("    subq $8, %rsp");
                self.line("    movsd %xmm0, (%rsp)");
                staged.push((true, sse_i));
                sse_i += 1;
            } else {
                assert!(int_i < super::ARG_REGS.len(), "a function with vector parameters takes at most 6 integer ones");
                self.expr(&a.value);
                self.line("    pushq %rax");
                staged.push((false, int_i));
                int_i += 1;
            }
        }
        for &(is_f, r) in staged.iter().rev() {
            if is_f {
                self.line(&format!("    movsd (%rsp), {}", super::SSE_ARG_REGS[r]));
                self.line("    addq $8, %rsp");
            } else {
                self.line(&format!("    popq {}", super::ARG_REGS[r]));
            }
        }
        for (v, id, k) in vecs {
            let (s, p) = (self.vreg(v, id), self.phys(v, k));
            self.vmov_raw(v, &s, &p);
        }
        self.line(&format!("    call {name}"));
        let v = sig.ret?;
        let d = self.vfresh();
        let (p, rd) = (self.phys(v, 0), self.vreg(v, d));
        self.vmov_raw(v, &p, &rd);
        Some((v, d))
    }

    /// The vector constants and the `cpu_has_avx2` helper.
    pub(crate) fn emit_vector_runtime(&mut self) {
        if !self.vec.consts.is_empty() {
            let consts = std::mem::take(&mut self.vec.consts);
            self.line(".section .rodata");
            for (label, bytes) in &consts {
                self.line(&format!(".p2align {}", if bytes.len() > 16 { 5 } else { 4 }));
                self.line(&format!("{label}:"));
                let b: Vec<String> = bytes.iter().map(|x| x.to_string()).collect();
                self.line(&format!("    .byte {}", b.join(", ")));
            }
        }
        if self.vec.uses_cpuid {
            self.vec.uses_cpuid = false;
            // cpu_has_avx2: the CPU has AVX2 (CPUID leaf 7, EBX bit 5) AND the OS saves the
            // upper halves on a context switch (CPUID leaf 1: OSXSAVE and AVX; XCR0 bits 1-2).
            // The answer is cached: CPUID traps to the hypervisor in a VM.
            for l in [
                ".data",
                ".p2align 3",
                "sond_avx2_cache: .quad -1",
                ".text",
                "sond_cpu_has_avx2:",
                "    movq sond_avx2_cache(%rip), %rax",
                "    testq %rax, %rax",
                "    jns .Lavx2_done",
                "    pushq %rbx",
                "    xorl %eax, %eax",
                "    cpuid",
                "    cmpl $7, %eax",
                "    jb .Lavx2_no",
                "    movl $1, %eax",
                "    cpuid",
                "    andl $0x18000000, %ecx",
                "    cmpl $0x18000000, %ecx",
                "    jne .Lavx2_no",
                "    xorl %ecx, %ecx",
                "    xgetbv",
                "    andl $6, %eax",
                "    cmpl $6, %eax",
                "    jne .Lavx2_no",
                "    movl $7, %eax",
                "    xorl %ecx, %ecx",
                "    cpuid",
                "    movl %ebx, %eax",
                "    shrl $5, %eax",
                "    andl $1, %eax",
                "    jmp .Lavx2_store",
                ".Lavx2_no:",
                "    xorl %eax, %eax",
                ".Lavx2_store:",
                "    popq %rbx",
                "    movq %rax, sond_avx2_cache(%rip)",
                ".Lavx2_done:",
                "    ret",
            ] {
                self.line(l);
            }
        }
    }
}

